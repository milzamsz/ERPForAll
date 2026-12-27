// SPDX-License-Identifier: MIT OR Apache-2.0
//! Deferred end-to-end verification of stocked, invoiced POS sales and partial returns.
#![allow(clippy::unwrap_used, clippy::panic, reason = "integration assertions")]
mod support;

use erp_addon_stock::{QuantChange, QuantKey, apply_quant_changes};
use erp_fields::{Cell, Decimal, Value};
use erp_orm::{Command, Context, RawVals, Records, SUPERUSER_ID, Transaction, UserId};
use erp_sdk::prelude::{Domain, Operator};
use serde_json::{Value as Json, json};

const CLOSING_TAX: &str =
    include_str!("../../../addons/point_of_sale/migrations/1.9/post-closing-tax.sql");

async fn call(rec: &Records, tx: &mut Transaction, method: &'static str, args: &Json) -> Json {
    let Value::Json(value) = rec
        .call::<_, Value>(tx, method, (args.to_string(),))
        .await
        .unwrap()
    else {
        panic!("Expected JSON result")
    };
    (*value).clone()
}

fn run(body: impl std::future::Future<Output = ()> + Send + 'static) {
    std::thread::Builder::new()
        .stack_size(16 * 1024 * 1024)
        .spawn(move || {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap()
                .block_on(body);
        })
        .unwrap()
        .join()
        .unwrap();
}

#[test]
fn stocked_invoice_and_partial_credit_follow_original_move_and_settle_once() {
    run(scenario());
}

#[test]
fn till_tax_reaches_the_report_and_invoices_and_returns_match_the_cash() {
    run(till_tax());
}

#[test]
fn a_paid_receipt_gets_its_invoice_while_the_shift_is_open() {
    run(late_invoice());
}

#[test]
fn a_shift_over_midnight_posts_each_business_day_by_itself() {
    run(night_shift());
}

#[test]
fn goods_on_a_shelf_below_the_register_are_sold_from_that_shelf() {
    run(shelf_stock());
}

fn money(value: &Json) -> Decimal {
    value.as_str().unwrap().parse().unwrap()
}

async fn value(rec: &Records, tx: &mut Transaction, field: &str) -> Decimal {
    let Cell::Decimal(value) = rec.cell(tx, field).await.unwrap() else {
        panic!("Missing {field}")
    };
    value
}

/// Quote a cart, pay exactly the quoted total in cash and return the receipt.
async fn sell(shift: &Records, tx: &mut Transaction, cash: i64, mut cart: Json) -> Records {
    cart["payments"] = json!([]);
    let quoted = call(shift, tx, "quote_v1", &cart).await;
    cart["payments"] = json!([{"method_id":cash,"amount":quoted["total"]}]);
    let paid = call(shift, tx, "submit_v1", &cart).await;
    assert_eq!(paid["total"], quoted["total"]);
    shift
        .env()
        .records("pos.order")
        .unwrap()
        .browse([paid["order_id"].as_i64().unwrap()])
        .unwrap()
}

/// Return one unit for cash; the refund is what left the drawer.
async fn return_one(
    receipt: &Records,
    tx: &mut Transaction,
    shift: i64,
    cash: i64,
    key: &str,
) -> (Records, Decimal) {
    let line = receipt.related(tx, "line_ids").await.unwrap();
    let refunded = call(
        receipt,
        tx,
        "refund_v1",
        &json!({"key":key,"session_id":shift,"reason":"Changed plans",
            "lines":[{"line_id":line.int().unwrap(),"qty":"1"}],"refund_method_id":cash,"payments":[]}),
    )
    .await;
    let refund = receipt
        .browse([refunded["order_id"].as_i64().unwrap()])
        .unwrap();
    (refund, -money(&refunded["total"]))
}

/// A shift over a month end: two receipts and a cash drop before midnight, a sale, a return and the
/// count after it.
async fn night_shift() {
    let (db, orm) = support::demo().await;
    let store = support::xid(&db, "point_of_sale", "demo_register").await;
    let service = support::xid(&db, "point_of_sale", "demo_service").await;
    let demo_tax = support::xid(&db, "point_of_sale", "demo_tax").await;
    let party = support::xid(&db, "membership", "demo_customer").await;
    let cash = support::xid(&db, "point_of_sale", "demo_cash").await;
    let company = support::xid(&db, "membership", "demo_operator").await;
    let shift_id = support::shift(&orm, store).await;
    let mut tx = orm.begin(SUPERUSER_ID).await.unwrap();
    let env = tx.env().with_company(company).unwrap();
    let one = |model: &str, id: i64| env.records(model).unwrap().browse([id]).unwrap();
    let text = |value: &str| Cell::Str(value.into());
    one("res.company", company)
        .write(&mut tx, RawVals::new().set_cell("tz", text("Asia/Jakarta")))
        .await
        .unwrap();
    one("account.tax", demo_tax)
        .write(
            &mut tx,
            RawVals::new()
                .set_cell("amount", Cell::Decimal(Decimal::from(11)))
                .set_cell("price_include_override", text("tax_included")),
        )
        .await
        .unwrap();
    let shift = one("pos.session", shift_id);
    let cart = |key: &str, qty: &str| json!({"key":key,"lines":[{"key":"class","product_id":service,"qty":qty}]});
    let evening = sell(&shift, &mut tx, cash, cart("evening", "2")).await;
    let mut invoiced = cart("invoiced", "1");
    invoiced["invoice"] = json!(true);
    invoiced["partner_id"] = json!(party);
    let invoiced = sell(&shift, &mut tx, cash, invoiced).await;
    let to_safe: i64 = shift
        .call(
            &mut tx,
            "cash_movement_v1",
            ("Safe".to_owned(), "-5000".to_owned()),
        )
        .await
        .unwrap();
    let night = sell(&shift, &mut tx, cash, cart("night", "1")).await;
    let (back, paid_back) = return_one(&evening, &mut tx, shift_id, cash, "back").await;
    tx.flush().await.unwrap();
    tx.execute(
        "UPDATE pos_order SET business_date=date_trunc('month', business_date)::date - 1 WHERE id = ANY($1::int8[])",
        &[&vec![evening.int().unwrap(), invoiced.int().unwrap()]],
    )
    .await
    .unwrap();
    // Half past midnight in Jakarta on that last day of the month.
    tx.execute(
        "UPDATE pos_cash_event SET create_date=(SELECT business_date FROM pos_order WHERE id=$2) - interval '6 hours 30 minutes' WHERE id=$1",
        &[&to_safe, &evening.int().unwrap()],
    )
    .await
    .unwrap();
    tx.invalidate_all().await.unwrap();

    let sold = value(&evening, &mut tx, "total").await + value(&invoiced, &mut tx, "total").await;
    let late = value(&night, &mut tx, "total").await - paid_back;
    let counted = sold + late - Decimal::from(5100);
    shift
        .call::<_, ()>(
            &mut tx,
            "close_v1",
            (counted.to_string(), "Coins short".to_owned()),
        )
        .await
        .unwrap();
    let drawer = shift
        .related(&mut tx, "config_id")
        .await
        .unwrap()
        .cell(&mut tx, "cash_account_id")
        .await
        .unwrap();
    let before = shift.related(&mut tx, "earlier_entry_ids").await.unwrap();
    let after = shift.related(&mut tx, "move_id").await.unwrap();
    for (entry, dated, kept, receipts) in [
        (
            &before,
            &evening,
            sold - Decimal::from(5000),
            vec![&evening],
        ),
        (
            &after,
            &night,
            late - Decimal::from(100),
            vec![&night, &back],
        ),
    ] {
        assert_eq!(entry.len(), 1);
        assert_eq!(
            entry.cell(&mut tx, "date").await.unwrap(),
            dated.cell(&mut tx, "business_date").await.unwrap()
        );
        assert_eq!(
            entry.cell(&mut tx, "state").await.unwrap(),
            Cell::Str("posted".into())
        );
        let (mut balance, mut in_drawer, mut tax) = (Decimal::ZERO, Decimal::ZERO, Decimal::ZERO);
        for line in entry.related(&mut tx, "line_ids").await.unwrap().iter() {
            let n = value(&line, &mut tx, "balance").await;
            balance += n;
            if line.cell(&mut tx, "account_id").await.unwrap() == drawer {
                in_drawer += n;
            }
            if !line.cell(&mut tx, "tax_line_id").await.unwrap().is_null() {
                tax -= n;
            }
        }
        let mut due = Decimal::ZERO;
        for receipt in receipts {
            due += value(receipt, &mut tx, "tax").await;
        }
        assert_eq!((balance, in_drawer, tax), (Decimal::ZERO, kept, due));
    }
    let document = invoiced.related(&mut tx, "invoice_id").await.unwrap();
    assert_eq!(
        value(&document, &mut tx, "amount_residual").await,
        Decimal::ZERO
    );
    tx.commit().await.unwrap();
    drop(tx);

    // A cashier without accounting rights reads the closed shift, but not its entries.
    let cashier = support::xid(&db, "point_of_sale", "demo_cashier").await;
    support::role(&db, &orm, cashier, "group_cashier").await;
    let application = support::application(&db, &orm).await;
    let mut tx = application
        .begin(UserId::new(cashier).unwrap())
        .await
        .unwrap();
    let own = tx
        .env()
        .with_company(company)
        .unwrap()
        .records("pos.session")
        .unwrap()
        .browse([shift_id])
        .unwrap();
    let hidden = own.related(&mut tx, "earlier_entry_ids").await.unwrap();
    assert!(hidden.is_empty());
    assert_eq!(
        own.cell(&mut tx, "closing_journal_id").await.unwrap(),
        Cell::Null
    );
    tx.rollback().await.unwrap();
    drop(tx);
    db.cleanup().await.unwrap();
}

/// Quantity of a product in exactly this location.
async fn on_hand(tx: &mut Transaction, product: i64, location: i64) -> Decimal {
    tx.query(
        "SELECT COALESCE(sum(quantity),0) FROM stock_quant WHERE product_id=$1 AND location_id=$2",
        &[&product, &location],
    )
    .await
    .unwrap()[0]
        .try_get(0)
        .unwrap()
}

/// Bring a product to these quantities in these locations.
async fn put(tx: &mut Transaction, company: i64, product: i64, wanted: &[(i64, i64)]) {
    let mut changes = Vec::new();
    for &(location, qty) in wanted {
        let change = Decimal::from(qty) - on_hand(tx, product, location).await;
        if !change.is_zero() {
            changes.push(QuantChange::new(
                QuantKey::new(company, product, location),
                change,
                Decimal::ZERO,
            ));
        }
    }
    apply_quant_changes(tx, &changes).await.unwrap();
    tx.invalidate_all().await.unwrap();
}

/// The register delivers from a location whose goods lie in a shelf below it.
async fn shelf_stock() {
    let (db, orm) = support::demo().await;
    let store = support::xid(&db, "point_of_sale", "demo_register").await;
    let coffee = support::xid(&db, "point_of_sale", "demo_coffee").await;
    let office = support::xid(&db, "point_of_sale", "demo_bundle_office").await;
    let keyboard = support::xid(&db, "point_of_sale", "demo_bundle_keyboard").await;
    let mouse = support::xid(&db, "point_of_sale", "demo_bundle_mouse").await;
    let cash = support::xid(&db, "point_of_sale", "demo_cash").await;
    let company = support::xid(&db, "membership", "demo_operator").await;
    let shift_id = support::shift(&orm, store).await;
    let mut tx = orm.begin(SUPERUSER_ID).await.unwrap();
    let env = tx.env().with_company(company).unwrap();
    let shift = env
        .records("pos.session")
        .unwrap()
        .browse([shift_id])
        .unwrap();
    let source = env
        .records("pos.config")
        .unwrap()
        .browse([store])
        .unwrap()
        .related(&mut tx, "picking_type_id")
        .await
        .unwrap()
        .related(&mut tx, "default_location_src_id")
        .await
        .unwrap()
        .int()
        .unwrap();
    let shelf = env
        .records("stock.location")
        .unwrap()
        .create(
            &mut tx,
            vec![
                RawVals::new()
                    .set_cell("name", Cell::Str("Shelf A".into()))
                    .set_cell("usage", Cell::Str("internal".into()))
                    .set_cell("location_id", Cell::Id(source))
                    .set_cell("company_id", Cell::Id(company)),
            ],
        )
        .await
        .unwrap()
        .int()
        .unwrap();
    let cart = |key: &str, qty: &str| json!({"key":key,"lines":[{"key":"drink","product_id":coffee,"qty":qty}]});

    put(&mut tx, company, coffee, &[(source, 0), (shelf, 100)]).await;
    sell(&shift, &mut tx, cash, cart("shelf", "10")).await;
    assert_eq!(on_hand(&mut tx, coffee, source).await, Decimal::ZERO);
    assert_eq!(on_hand(&mut tx, coffee, shelf).await, Decimal::from(90));

    // The register's own location comes first; the shelf supplies the rest.
    put(&mut tx, company, coffee, &[(source, 4)]).await;
    let mixed = sell(&shift, &mut tx, cash, cart("mixed", "6")).await;
    assert_eq!(on_hand(&mut tx, coffee, source).await, Decimal::ZERO);
    assert_eq!(on_hand(&mut tx, coffee, shelf).await, Decimal::from(88));
    let delivered = mixed
        .related(&mut tx, "line_ids")
        .await
        .unwrap()
        .related(&mut tx, "stock_move_id")
        .await
        .unwrap();
    assert_eq!(
        value(&delivered, &mut tx, "quantity").await,
        Decimal::from(6)
    );

    // A location that forbids negative stock sells what its shelves hold, and nothing more.
    let forbid = "UPDATE stock_location_policy SET forbid_negative=$2 WHERE location_id=$1";
    assert_eq!(tx.execute(forbid, &[&source, &true]).await.unwrap(), 1);
    sell(&shift, &mut tx, cash, cart("allowed", "8")).await;
    assert_eq!(on_hand(&mut tx, coffee, shelf).await, Decimal::from(80));
    let mut too_many = cart("refused", "95");
    too_many["payments"] = json!([]);
    let quoted = call(&shift, &mut tx, "quote_v1", &too_many).await;
    too_many["payments"] = json!([{"method_id":cash,"amount":quoted["total"]}]);
    let refusal = tx
        .savepoint(async |tx| {
            shift
                .call::<_, Value>(tx, "submit_v1", (too_many.to_string(),))
                .await
        })
        .await
        .unwrap_err();
    assert!(
        refusal
            .to_string()
            .contains("does not allow negative stock"),
        "{refusal}"
    );
    assert_eq!(on_hand(&mut tx, coffee, shelf).await, Decimal::from(80));
    tx.execute(forbid, &[&source, &false]).await.unwrap();

    // Where negative stock is allowed the shelf is emptied before the location goes below zero.
    put(&mut tx, company, coffee, &[(shelf, 5)]).await;
    sell(&shift, &mut tx, cash, cart("short", "8")).await;
    assert_eq!(on_hand(&mut tx, coffee, shelf).await, Decimal::ZERO);
    assert_eq!(on_hand(&mut tx, coffee, source).await, Decimal::from(-3));

    // The parts of a bundle are found on the shelf as well, when it is offered and when it is sold.
    put(&mut tx, company, keyboard, &[(source, 0), (shelf, 1)]).await;
    put(&mut tx, company, mouse, &[(source, 0), (shelf, 2)]).await;
    let catalog: Value = shift
        .call(&mut tx, "catalog_v2", (None::<i64>,))
        .await
        .unwrap();
    let Value::Json(catalog) = catalog else {
        panic!("Expected JSON result")
    };
    let bundle = catalog["products"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["product_id"] == office)
        .unwrap();
    let slots: Vec<_> = bundle["bundle"]["slots"]
        .as_array()
        .unwrap()
        .iter()
        .map(|slot| json!({"slot_id":slot["id"],"product_id":slot["default_product_id"]}))
        .collect();
    let pack = |key: &str| json!({"key":key,"lines":[{"key":"pack","product_id":office,"qty":"1","bundle":{"version":1,"slots":slots}}]});
    sell(&shift, &mut tx, cash, pack("pack")).await;
    for part in [keyboard, mouse] {
        assert_eq!(on_hand(&mut tx, part, source).await, Decimal::ZERO);
        assert_eq!(on_hand(&mut tx, part, shelf).await, Decimal::ZERO);
    }
    let mut empty = pack("empty");
    empty["payments"] = json!([]);
    let refusal = tx
        .savepoint(async |tx| {
            shift
                .call::<_, Value>(tx, "quote_v1", (empty.to_string(),))
                .await
        })
        .await
        .unwrap_err();
    assert!(
        refusal
            .to_string()
            .contains("stock available for this bundle is 0"),
        "{refusal}"
    );
    tx.rollback().await.unwrap();
    drop(tx);
    db.cleanup().await.unwrap();
}

async fn till_tax() {
    let (db, orm) = support::demo().await;
    let store = support::xid(&db, "point_of_sale", "demo_register").await;
    let service = support::xid(&db, "point_of_sale", "demo_service").await;
    let price = support::xid(&db, "point_of_sale", "demo_price_service").await;
    let campaign = support::xid(&db, "point_of_sale", "demo_campaign").await;
    let party = support::xid(&db, "membership", "demo_customer").await;
    let cash = support::xid(&db, "point_of_sale", "demo_cash").await;
    let company = support::xid(&db, "membership", "demo_operator").await;
    let shift_id = support::shift(&orm, store).await;
    let mut tx = orm.begin(SUPERUSER_ID).await.unwrap();
    let env = tx.env().with_company(company).unwrap();
    let one = |model: &str, id: i64| env.records(model).unwrap().browse([id]).unwrap();
    let text = |value: &str| Cell::Str(value.into());

    // A price of 5,000 that includes 11 percent, and an offer of at most 500 for the whole line.
    let demo_tax = support::xid(&db, "point_of_sale", "demo_tax").await;
    let vat = one("account.tax", demo_tax)
        .copy(&mut tx, None)
        .await
        .unwrap();
    vat.write(
        &mut tx,
        RawVals::new()
            .set_cell("name", text("VAT 11%"))
            .set_cell("amount", Cell::Decimal(Decimal::from(11)))
            .set_cell("price_include_override", text("tax_included")),
    )
    .await
    .unwrap();
    let template = one("product.product", service)
        .related(&mut tx, "product_tmpl_id")
        .await
        .unwrap();
    let taxed_with = |tax: &Records| {
        RawVals::new().set_commands("taxes_id", [Command::set(tax.rec_ids().iter().copied())])
    };
    template.write(&mut tx, taxed_with(&vat)).await.unwrap();
    one("product.pricelist.item", price)
        .write(
            &mut tx,
            RawVals::new().set_cell("fixed_price", Cell::Decimal(Decimal::from(5000))),
        )
        .await
        .unwrap();
    env.records("promotion.rule")
        .unwrap()
        .create(
            &mut tx,
            vec![
                RawVals::new()
                    .set_cell("name", text("At most 500 off"))
                    .set_cell("campaign_id", Cell::Id(campaign))
                    .set_cell("kind", text("percent"))
                    .set_cell("scope", text("all"))
                    .set_cell("percent", Cell::Decimal(Decimal::from(10)))
                    .set_cell("max_discount", Cell::Decimal(Decimal::from(500)))
                    .set_cell("code", text("CAPPED")),
            ],
        )
        .await
        .unwrap();
    let shift = one("pos.session", shift_id);
    let cart = |key: &str, qty: &str| json!({"key":key,"lines":[{"key":"class","product_id":service,"qty":qty}]});
    let mut drawer = Decimal::ZERO;

    // Without an invoice each return pays back what the unit cost; together they are the sale.
    let plain = sell(&shift, &mut tx, cash, cart("plain", "2")).await;
    let mut left = value(&plain, &mut tx, "total").await;
    let mut left_tax = value(&plain, &mut tx, "tax").await;
    assert_eq!(left_tax, Decimal::new(99_099, 2));
    for key in ["plain-1", "plain-2"] {
        let (refund, paid_back) = return_one(&plain, &mut tx, shift_id, cash, key).await;
        assert_eq!(paid_back, Decimal::from(5000));
        left -= paid_back;
        left_tax += value(&refund, &mut tx, "tax").await;
    }
    assert_eq!((left, left_tax), (Decimal::ZERO, Decimal::ZERO));
    let kept = sell(&shift, &mut tx, cash, cart("kept", "1")).await;
    drawer += value(&kept, &mut tx, "total").await;
    let report = -value(&kept, &mut tx, "tax").await;

    // An invoiced receipt can be returned unit by unit, each with a credit note of its own.
    let mut invoiced = cart("invoiced", "3");
    invoiced["invoice"] = json!(true);
    invoiced["partner_id"] = json!(party);
    let sale = sell(&shift, &mut tx, cash, invoiced.clone()).await;
    drawer += value(&sale, &mut tx, "total").await;
    let mut documents = vec![sale.clone()];
    for key in ["back-1", "back-2", "back-3"] {
        let (refund, paid_back) = return_one(&sale, &mut tx, shift_id, cash, key).await;
        assert_eq!(paid_back, Decimal::from(5000));
        drawer -= paid_back;
        documents.push(refund);
    }

    // 14,500 does not divide by 3 units: the invoice states the amount and names the quantity.
    invoiced["key"] = json!("uneven");
    invoiced["code"] = json!("CAPPED");
    let uneven = sell(&shift, &mut tx, cash, invoiced.clone()).await;
    assert_eq!(
        value(&uneven, &mut tx, "total").await,
        Decimal::from(14_500)
    );
    drawer += Decimal::from(14_500);
    let item = uneven
        .related(&mut tx, "invoice_id")
        .await
        .unwrap()
        .related(&mut tx, "invoice_line_ids")
        .await
        .unwrap();
    assert_eq!(value(&item, &mut tx, "quantity").await, Decimal::ONE);
    assert_eq!(
        value(&item, &mut tx, "price_unit").await,
        Decimal::from(14_500)
    );
    let Cell::Str(described) = item.cell(&mut tx, "name").await.unwrap() else {
        panic!("Missing description")
    };
    assert!(described.contains("(3 "), "{described}");
    let (refund, paid_back) = return_one(&uneven, &mut tx, shift_id, cash, "uneven-1").await;
    assert_eq!(paid_back, Decimal::new(483_333, 2));
    drawer -= paid_back;
    documents.extend([uneven, refund]);
    for receipt in &documents {
        let document = receipt.related(&mut tx, "invoice_id").await.unwrap();
        assert_eq!(
            value(&document, &mut tx, "amount_total").await,
            value(receipt, &mut tx, "total").await.abs()
        );
    }

    // A tax per unit needs the quantity on the invoice, so the till refuses it before payment.
    let levy = one("account.tax", demo_tax)
        .copy(&mut tx, None)
        .await
        .unwrap();
    levy.write(
        &mut tx,
        RawVals::new()
            .set_cell("name", text("Levy per unit"))
            .set_cell("amount_type", text("fixed")),
    )
    .await
    .unwrap();
    template.write(&mut tx, taxed_with(&levy)).await.unwrap();
    invoiced["key"] = json!("levy");
    invoiced["payments"] = json!([]);
    let refusal = tx
        .savepoint(async |tx| {
            shift
                .call::<_, Value>(tx, "quote_v1", (invoiced.to_string(),))
                .await
        })
        .await
        .unwrap_err();
    assert!(refusal.to_string().contains("tax per unit"), "{refusal}");
    invoiced["invoice"] = json!(false);
    call(&shift, &mut tx, "quote_v1", &invoiced).await;

    shift
        .call::<_, ()>(&mut tx, "close_v1", (drawer.to_string(), String::new()))
        .await
        .unwrap();
    assert_eq!(
        value(&shift, &mut tx, "cash_difference").await,
        Decimal::ZERO
    );
    for receipt in &documents {
        let document = receipt.related(&mut tx, "invoice_id").await.unwrap();
        assert_eq!(
            value(&document, &mut tx, "amount_residual").await,
            Decimal::ZERO
        );
    }
    // The tax report reads the items that name a sales tax.
    assert!(
        shift
            .related(&mut tx, "earlier_entry_ids")
            .await
            .unwrap()
            .is_empty()
    );
    let closing = shift.related(&mut tx, "move_id").await.unwrap();
    let reported = env
        .records("account.move.line")
        .unwrap()
        .search(
            &mut tx,
            &(Domain::condition("move_id", Operator::Eq, closing.int().unwrap()).unwrap()
                & Domain::condition("parent_state", Operator::Eq, "posted").unwrap()
                & Domain::condition("tax_line_id.type_tax_use", Operator::Eq, "sale").unwrap()),
        )
        .await
        .unwrap();
    assert_eq!(
        reported.cell(&mut tx, "tax_line_id").await.unwrap(),
        Cell::Id(vat.int().unwrap())
    );
    assert_eq!(value(&reported, &mut tx, "balance").await, report);
    assert_eq!(report, Decimal::new(-49_550, 2));

    // The upgrade names the tax on earlier closing entries, except in a period locked for taxes.
    let company = closing
        .related(&mut tx, "company_id")
        .await
        .unwrap()
        .int()
        .unwrap();
    let link = reported
        .cell(&mut tx, "tax_repartition_line_id")
        .await
        .unwrap();
    let item = reported.int().unwrap();
    tx.flush().await.unwrap();
    tx.execute(
        "UPDATE account_move_line SET tax_repartition_line_id=NULL, tax_line_id=NULL WHERE id=$1",
        &[&item],
    )
    .await
    .unwrap();
    // The entry that takes a closing back does not name the tax either, so both stay out of the report.
    let undone = tx
        .savepoint(async |tx| {
            closing.call::<_, Value>(tx, "action_reverse", ()).await?;
            tx.flush().await?;
            assert_eq!(tx.execute(CLOSING_TAX, &[]).await?, 0);
            Err::<(), _>(erp_fields::Error::user("undo the reversal"))
        })
        .await
        .unwrap_err();
    assert!(undone.to_string().contains("undo the reversal"), "{undone}");
    for (lock, expected) in [("9999-12-31", Cell::Null), ("2000-01-01", link)] {
        tx.execute(
            &format!("UPDATE res_company SET tax_lock_date='{lock}' WHERE id=$1"),
            &[&company],
        )
        .await
        .unwrap();
        tx.execute(CLOSING_TAX, &[]).await.unwrap();
        tx.invalidate_all().await.unwrap();
        assert_eq!(
            reported
                .cell(&mut tx, "tax_repartition_line_id")
                .await
                .unwrap(),
            expected
        );
    }
    assert_eq!(
        reported.cell(&mut tx, "tax_line_id").await.unwrap(),
        Cell::Id(vat.int().unwrap())
    );
    assert_eq!(tx.execute(CLOSING_TAX, &[]).await.unwrap(), 0);
    tx.rollback().await.unwrap();
    drop(tx);
    db.cleanup().await.unwrap();
}

async fn scenario() {
    let (db, orm) = support::demo().await;
    let store = support::xid(&db, "point_of_sale", "demo_register").await;
    let coffee = support::xid(&db, "point_of_sale", "demo_coffee").await;
    let party = support::xid(&db, "membership", "demo_customer").await;
    let cash = support::xid(&db, "point_of_sale", "demo_cash").await;
    let shift_id = support::shift(&orm, store).await;
    let mut tx = orm.begin(SUPERUSER_ID).await.unwrap();
    let shift = tx
        .env()
        .records("pos.session")
        .unwrap()
        .browse([shift_id])
        .unwrap();
    let mut payload = json!({
        "key":"shop-physical","invoice":true,"partner_id":party,
        "lines":[{"key":"drink","product_id":coffee,"qty":"2"}],"payments":[]
    });
    let quoted = call(&shift, &mut tx, "quote_v1", &payload).await;
    let total = quoted["total"]
        .as_str()
        .unwrap()
        .parse::<Decimal>()
        .unwrap();
    payload["payments"] = json!([{"method_id":cash,"amount":total.to_string()}]);
    let result = call(&shift, &mut tx, "submit_v1", &payload).await;
    let receipts = tx.env().records("pos.order").unwrap();
    let sale = receipts
        .browse([result["order_id"].as_i64().unwrap()])
        .unwrap();
    let sale_line = sale.related(&mut tx, "line_ids").await.unwrap();
    let original_move = sale_line.related(&mut tx, "stock_move_id").await.unwrap();
    let original_pick = sale.related(&mut tx, "picking_id").await.unwrap();
    assert_eq!(
        original_move.cell(&mut tx, "picking_id").await.unwrap(),
        Cell::Id(original_pick.int().unwrap())
    );
    assert_eq!(
        original_move.cell(&mut tx, "quantity").await.unwrap(),
        Cell::Decimal(Decimal::TWO)
    );

    let partial = json!({"key":"return-coffee", "session_id":shift_id, "reason":"One damaged package",
        "lines":[{"line_id":sale_line.int().unwrap(),"qty":"1"}],"refund_method_id":cash,"payments":[]});
    let refunded = call(&sale, &mut tx, "refund_v1", &partial).await;
    let reversal = receipts
        .browse([refunded["order_id"].as_i64().unwrap()])
        .unwrap();
    let returned_pick = reversal.related(&mut tx, "picking_id").await.unwrap();
    assert_eq!(
        returned_pick.cell(&mut tx, "return_id").await.unwrap(),
        Cell::Id(original_pick.int().unwrap())
    );
    let returned_move = reversal
        .related(&mut tx, "line_ids")
        .await
        .unwrap()
        .related(&mut tx, "stock_move_id")
        .await
        .unwrap();
    assert_eq!(
        returned_move
            .cell(&mut tx, "origin_returned_move_id")
            .await
            .unwrap(),
        Cell::Id(original_move.int().unwrap())
    );
    assert_eq!(
        returned_move.cell(&mut tx, "quantity").await.unwrap(),
        Cell::Decimal(Decimal::ONE)
    );
    assert_eq!(
        returned_move.cell(&mut tx, "state").await.unwrap(),
        Cell::Str("done".into())
    );

    let net = total
        + refunded["total"]
            .as_str()
            .unwrap()
            .parse::<Decimal>()
            .unwrap();
    // A sale and the closing of its shift carry the business day. A hard lock on that day moves
    // their entries past it.
    let undone = tx
        .savepoint(async |tx| {
            let day = sale.cell(tx, "business_date").await?;
            let Cell::Date(day) = day else {
                panic!("Missing business date")
            };
            let company = shift.related(tx, "company_id").await?.int()?;
            tx.execute(
                "UPDATE res_company SET hard_lock_date=$2 WHERE id=$1",
                &[&company, &day],
            )
            .await?;
            tx.invalidate_all().await?;
            let mut late = payload.clone();
            late["key"] = json!("shop-locked");
            let late = call(&shift, tx, "submit_v1", &late).await;
            let late = receipts.browse([late["order_id"].as_i64().unwrap()])?;
            shift
                .call::<_, ()>(tx, "close_v1", ((net + total).to_string(), String::new()))
                .await?;
            for entry in [
                shift.related(tx, "move_id").await?,
                late.related(tx, "invoice_id").await?,
            ] {
                assert_eq!(entry.cell(tx, "state").await?, Cell::Str("posted".into()));
                assert!(matches!(entry.cell(tx, "date").await?, Cell::Date(date) if date > day));
            }
            Err::<(), _>(erp_fields::Error::user("undo the locked closing"))
        })
        .await
        .unwrap_err();
    assert!(
        undone.to_string().contains("undo the locked closing"),
        "{undone}"
    );
    shift
        .call::<_, ()>(&mut tx, "close_v1", (net.to_string(), String::new()))
        .await
        .unwrap();
    for receipt in [sale, reversal] {
        let invoice = receipt.related(&mut tx, "invoice_id").await.unwrap();
        assert_eq!(
            invoice.cell(&mut tx, "state").await.unwrap(),
            Cell::Str("posted".into())
        );
        assert_eq!(
            invoice.cell(&mut tx, "invoice_origin").await.unwrap(),
            receipt.cell(&mut tx, "name").await.unwrap()
        );
        assert_eq!(
            invoice.cell(&mut tx, "amount_residual").await.unwrap(),
            Cell::Decimal(Decimal::ZERO)
        );
    }
    let closing = shift.related(&mut tx, "move_id").await.unwrap();
    assert_eq!(
        closing.cell(&mut tx, "state").await.unwrap(),
        Cell::Str("posted".into())
    );
    let mut balance = Decimal::ZERO;
    for line in closing.related(&mut tx, "line_ids").await.unwrap().iter() {
        let Cell::Decimal(value) = line.cell(&mut tx, "balance").await.unwrap() else {
            panic!("Missing balance")
        };
        balance += value;
    }
    assert!(balance.is_zero());
    tx.commit().await.unwrap();
}

/// An invoice request is refused with a message that contains `reason`.
async fn no_invoice(receipt: &Records, tx: &mut Transaction, partner: i64, reason: &str) {
    let refusal = tx
        .savepoint(async |tx| {
            receipt
                .call::<_, Value>(tx, "create_invoice_v1", (partner,))
                .await
        })
        .await
        .unwrap_err();
    assert!(refusal.to_string().contains(reason), "{refusal}");
}

async fn too_fine(record: &Records, tx: &mut Transaction, method: &'static str, payload: &Json) {
    let refusal = tx
        .savepoint(async |tx| {
            record
                .call::<_, Value>(tx, method, (payload.to_string(),))
                .await
        })
        .await
        .unwrap_err();
    assert!(
        refusal.to_string().contains("at most 2 decimals"),
        "{refusal}"
    );
}

async fn late_invoice() {
    let (db, orm) = support::demo().await;
    let application = support::application(&db, &orm).await;
    let store = support::xid(&db, "point_of_sale", "demo_register").await;
    let coffee = support::xid(&db, "point_of_sale", "demo_coffee").await;
    let cash = support::xid(&db, "point_of_sale", "demo_cash").await;
    let cashier = support::xid(&db, "point_of_sale", "demo_cashier").await;
    let company = support::xid(&db, "membership", "demo_operator").await;
    let party = support::xid(&db, "membership", "demo_customer").await;
    let shift_id = support::shift(&orm, store).await;
    let mut tx = application
        .begin(UserId::new(cashier).unwrap())
        .await
        .unwrap();
    let env = tx
        .env()
        .with_context_replaced(Context::new().with_company_id(company));
    let shift = env
        .records("pos.session")
        .unwrap()
        .browse([shift_id])
        .unwrap();
    let cart = |key: &str, qty: &str| json!({"key":key,"lines":[{"key":"beans","product_id":coffee,"qty":qty}]});
    let mut drawer = Decimal::ZERO;

    // The unit keeps two decimals. The terminal learns it, and the preview refuses a third one.
    let Value::Json(catalog) = shift
        .call::<_, Value>(&mut tx, "catalog_v2", (None::<i64>,))
        .await
        .unwrap()
    else {
        panic!("Expected a catalog")
    };
    assert_eq!(catalog["products"][0]["qty_decimals"], 2);
    let mut fine = cart("fine", "0.255");
    fine["payments"] = json!([]);
    too_fine(&shift, &mut tx, "quote_v1", &fine).await;

    // The customer asks for an invoice after paying.
    let receipt = sell(&shift, &mut tx, cash, cart("later", "2")).await;
    drawer += value(&receipt, &mut tx, "total").await;
    let dialog = receipt
        .call::<_, Value>(&mut tx, "action_invoice_wizard", ())
        .await
        .unwrap();
    let Value::Json(dialog) = dialog else {
        panic!("Expected a dialog")
    };
    assert_eq!(
        dialog["context"]["default_order_id"],
        receipt.int().unwrap()
    );
    let wizard = env
        .records("pos.invoice.wizard")
        .unwrap()
        .create(
            &mut tx,
            vec![
                RawVals::new()
                    .set_cell("order_id", Cell::Id(receipt.int().unwrap()))
                    .set_cell("partner_id", Cell::Id(party)),
            ],
        )
        .await
        .unwrap();
    wizard
        .call::<_, Value>(&mut tx, "action_confirm", ())
        .await
        .unwrap();
    let invoice = receipt
        .sudo(true)
        .related(&mut tx, "invoice_id")
        .await
        .unwrap();
    assert_eq!(
        invoice.cell(&mut tx, "state").await.unwrap(),
        Cell::Str("posted".into())
    );
    assert_eq!(
        invoice.cell(&mut tx, "partner_id").await.unwrap(),
        Cell::Id(party)
    );
    assert_eq!(value(&invoice, &mut tx, "amount_total").await, drawer);
    no_invoice(&receipt, &mut tx, party, "already has").await;

    // A return of it is a credit note for the same customer.
    let line = receipt.related(&mut tx, "line_ids").await.unwrap();
    let fraction = json!({"key":"fraction","session_id":shift_id,"reason":"Changed plans",
        "lines":[{"line_id":line.int().unwrap(),"qty":"0.255"}],"refund_method_id":cash,"payments":[]});
    too_fine(&receipt, &mut tx, "refund_v1", &fraction).await;
    let (refund, paid_back) = return_one(&receipt, &mut tx, shift_id, cash, "later-1").await;
    drawer -= paid_back;
    let credit = refund
        .sudo(true)
        .related(&mut tx, "invoice_id")
        .await
        .unwrap();
    assert_eq!(value(&credit, &mut tx, "amount_total").await, paid_back);
    assert_eq!(
        credit.cell(&mut tx, "partner_id").await.unwrap(),
        Cell::Id(party)
    );

    let returned = sell(&shift, &mut tx, cash, cart("returned", "2")).await;
    drawer += value(&returned, &mut tx, "total").await;
    let (back, paid_back) = return_one(&returned, &mut tx, shift_id, cash, "returned-1").await;
    drawer -= paid_back;
    no_invoice(&returned, &mut tx, party, "were returned").await;
    let plain = sell(&shift, &mut tx, cash, cart("plain", "1")).await;
    drawer += value(&plain, &mut tx, "total").await;

    shift
        .call::<_, ()>(&mut tx, "close_v1", (drawer.to_string(), String::new()))
        .await
        .unwrap();
    no_invoice(&plain, &mut tx, party, "closed").await;
    for document in [invoice, credit] {
        assert_eq!(
            value(&document, &mut tx, "amount_residual").await,
            Decimal::ZERO
        );
    }
    // The closing entry books only the revenue that no invoice booked.
    let mut revenue = Decimal::ZERO;
    for receipt in [returned, back, plain] {
        revenue += value(&receipt, &mut tx, "total").await - value(&receipt, &mut tx, "tax").await;
    }
    let service = shift.sudo(true);
    let closing = service.related(&mut tx, "move_id").await.unwrap();
    let register = service.related(&mut tx, "config_id").await.unwrap();
    let income = register
        .related(&mut tx, "income_account_id")
        .await
        .unwrap();
    let booked = service
        .env()
        .records("account.move.line")
        .unwrap()
        .search(
            &mut tx,
            &(Domain::condition("move_id", Operator::Eq, closing.int().unwrap()).unwrap()
                & Domain::condition("account_id", Operator::Eq, income.int().unwrap()).unwrap()),
        )
        .await
        .unwrap();
    assert_eq!(value(&booked, &mut tx, "balance").await, -revenue);
    tx.rollback().await.unwrap();
    drop(tx);
    db.cleanup().await.unwrap();
}

#[test]
fn cash_rounding_settles_the_original_invoice_and_reverses_the_actual_cash() {
    run(async {
        let (db, orm) = support::demo().await;
        let store = support::xid(&db, "point_of_sale", "demo_register").await;
        let service = support::xid(&db, "point_of_sale", "demo_service").await;
        let price = support::xid(&db, "point_of_sale", "demo_price_service").await;
        let tax = support::xid(&db, "point_of_sale", "demo_tax").await;
        let cash = support::xid(&db, "point_of_sale", "demo_cash").await;
        let bank = support::xid(&db, "point_of_sale", "demo_bank").await;
        let profit = support::xid(&db, "point_of_sale", "demo_sales_income").await;
        let loss = support::xid(&db, "point_of_sale", "demo_variance").await;
        let company = support::xid(&db, "membership", "demo_operator").await;
        let party = support::xid(&db, "membership", "demo_customer").await;
        let mut tx = orm.begin(SUPERUSER_ID).await.unwrap();
        let env = tx.env().with_company(company).unwrap();
        let one = |model: &str, id: i64| env.records(model).unwrap().browse([id]).unwrap();
        let n = Decimal::from;
        let vat = one("account.tax", tax).copy(&mut tx, None).await.unwrap();
        vat.write(
            &mut tx,
            RawVals::new()
                .set_cell("name", Cell::Str("VAT 11%".into()))
                .set_cell("amount", Cell::Decimal(n(11))),
        )
        .await
        .unwrap();
        one("product.product", service)
            .related(&mut tx, "product_tmpl_id")
            .await
            .unwrap()
            .write(
                &mut tx,
                RawVals::new()
                    .set_commands("taxes_id", [Command::set(vat.rec_ids().iter().copied())]),
            )
            .await
            .unwrap();
        one("product.pricelist.item", price)
            .write(
                &mut tx,
                RawVals::new().set_cell("fixed_price", Cell::Decimal(n(12345))),
            )
            .await
            .unwrap();
        one("res.company", company)
            .write(
                &mut tx,
                RawVals::new().set_cell("account_cash_rounding_enabled", Cell::Bool(true)),
            )
            .await
            .unwrap();
        let rule = env
            .records("account.cash.rounding")
            .unwrap()
            .create(
                &mut tx,
                vec![
                    RawVals::new()
                        .set_cell("name", Cell::Str("Nearest 100".into()))
                        .set_cell("company_id", Cell::Id(company))
                        .set_cell("rounding", Cell::Decimal(n(100)))
                        .set_cell("profit_account_id", Cell::Id(profit))
                        .set_cell("loss_account_id", Cell::Id(loss)),
                ],
            )
            .await
            .unwrap();
        let rule_id = rule.int().unwrap();
        one("pos.config", store)
            .write(
                &mut tx,
                RawVals::new().set_cell("cash_rounding_id", Cell::Id(rule_id)),
            )
            .await
            .unwrap();
        tx.commit().await.unwrap();
        drop(tx);

        let shift_id = support::shift(&orm, store).await;
        let mut tx = orm.begin(SUPERUSER_ID).await.unwrap();
        let env = tx.env().with_company(company).unwrap();
        let one = |model: &str, id: i64| env.records(model).unwrap().browse([id]).unwrap();
        let shift = one("pos.session", shift_id);
        let mut cart = json!({"key":"invoice","invoice":true,"partner_id":party,
            "lines":[{"key":"class","product_id":service,"qty":"1"}],
            "payments":[{"method_id":cash,"amount":"14000"}]});
        let nominal: Decimal = "13702.95".parse().unwrap();
        let loss_amount = nominal - n(13700);
        let quote = call(&shift, &mut tx, "quote_v1", &cart).await;
        assert_eq!(money(&quote["total"]), nominal);
        assert_eq!(money(&quote["cash_rounding"]), -loss_amount);
        assert_eq!(quote["cash_rule"].as_object().unwrap().len(), 2);
        cart["expected_cash_rounding"] = quote["cash_rounding"].clone();
        let paid = call(&shift, &mut tx, "submit_v1", &cart).await;
        assert_eq!(call(&shift, &mut tx, "submit_v1", &cart).await, paid);
        assert_eq!(money(&paid["change"]), n(300));
        let sale = one("pos.order", paid["order_id"].as_i64().unwrap());
        assert_eq!(value(&sale, &mut tx, "cash_rounding").await, -loss_amount);
        let invoice = sale.related(&mut tx, "invoice_id").await.unwrap();
        assert_eq!(value(&invoice, &mut tx, "amount_total").await, nominal);
        let mixed = json!({"key":"mixed","lines":cart["lines"],"payments":[
            {"method_id":cash,"amount":"10000"},{"method_id":bank,"amount":"3702.95"}]});
        let exact = call(&shift, &mut tx, "submit_v1", &mixed).await;
        assert!(exact.get("cash_rounding").is_none());
        assert_eq!(money(&exact["change"]), Decimal::ZERO);

        // Four small items come to 133.20. Returning three pays back the entire 100,
        // and the last item can still be returned. Both adjustments reverse one loss.
        one("product.pricelist.item", price)
            .write(
                &mut tx,
                RawVals::new().set_cell("fixed_price", Cell::Decimal(n(30))),
            )
            .await
            .unwrap();
        let small = json!({"key":"small","lines":[{"key":"small","product_id":service,"qty":"4"}],
            "payments":[{"method_id":cash,"amount":"100"}]});
        let paid_small = call(&shift, &mut tx, "submit_v1", &small).await;
        let receipt = one("pos.order", paid_small["order_id"].as_i64().unwrap());
        let line = receipt
            .related(&mut tx, "line_ids")
            .await
            .unwrap()
            .int()
            .unwrap();
        for (qty, returned) in [("3", -100), ("1", 0)] {
            let refund = json!({"key":format!("back-{qty}"), "session_id":shift_id,
                "reason":"Changed plans","lines":[{"line_id":line,"qty":qty}],"refund_method_id":cash,"payments":[]});
            let credit = call(&receipt, &mut tx, "refund_v1", &refund).await;
            assert_eq!(
                money(&credit["total"]) + money(&credit["cash_rounding"]),
                n(returned)
            );
            assert_eq!(credit, call(&receipt, &mut tx, "refund_v1", &refund).await);
        }
        one("product.pricelist.item", price)
            .write(
                &mut tx,
                RawVals::new().set_cell("fixed_price", Cell::Decimal(n(12345))),
            )
            .await
            .unwrap();

        let Value::Json(catalog) = shift
            .call::<_, Value>(&mut tx, "catalog_v1", ())
            .await
            .unwrap()
        else {
            panic!("Missing catalog")
        };
        assert_eq!(catalog["cash_rule"], quote["cash_rule"]);
        one("account.cash.rounding", rule_id)
            .write(
                &mut tx,
                RawVals::new().set_cell("rounding_method", Cell::Str("UP".into())),
            )
            .await
            .unwrap();
        cart["key"] = json!("offline");
        cart["invoice"] = json!(false);
        // A stale online quote must be refreshed, while the issued offline rule remains binding.
        assert!(
            shift
                .call::<_, Value>(&mut tx, "submit_v1", (cart.to_string(),))
                .await
                .is_err()
        );
        cart["catalog_id"] = catalog["catalog_id"].clone();
        cart["expected_total"] = quote["total"].clone();
        let offline = call(&shift, &mut tx, "submit_v1", &cart).await;
        assert_eq!(money(&offline["change"]), n(300));
        let receipt = one("pos.order", offline["order_id"].as_i64().unwrap());
        let Value::Json(reprint) = receipt
            .call::<_, Value>(&mut tx, "receipt_v1", ())
            .await
            .unwrap()
        else {
            panic!("Missing receipt")
        };
        assert_eq!(money(&reprint["cash_rounding"]), -loss_amount);
        let line = receipt
            .related(&mut tx, "line_ids")
            .await
            .unwrap()
            .int()
            .unwrap();
        let mut refund = json!({"key":"return","session_id":shift_id,"reason":"Changed plans",
            "lines":[{"line_id":line,"qty":"1"}],"refund_method_id":bank,"payments":[]});
        assert!(
            receipt
                .call::<_, Value>(&mut tx, "refund_v1", (refund.to_string(),))
                .await
                .is_err()
        );
        refund["refund_method_id"] = json!(cash);
        let credit = call(&receipt, &mut tx, "refund_v1", &refund).await;
        assert_eq!(credit, call(&receipt, &mut tx, "refund_v1", &refund).await);
        assert_eq!(money(&credit["cash_rounding"]), loss_amount);

        shift
            .call::<_, ()>(&mut tx, "close_v1", ("23700".to_owned(), String::new()))
            .await
            .unwrap();
        assert_eq!(
            value(&shift, &mut tx, "cash_difference").await,
            Decimal::ZERO
        );
        assert_eq!(
            value(&invoice, &mut tx, "amount_residual").await,
            Decimal::ZERO
        );
        let entry = shift.related(&mut tx, "move_id").await.unwrap();
        let mut balance = Decimal::ZERO;
        let mut losses = Decimal::ZERO;
        for item in entry.related(&mut tx, "line_ids").await.unwrap().iter() {
            let booked = value(&item, &mut tx, "balance").await;
            balance += booked;
            if item.cell(&mut tx, "account_id").await.unwrap() == Cell::Id(loss) {
                losses += booked;
            }
        }
        assert_eq!((balance, losses), (Decimal::ZERO, loss_amount));
        // A rerun of the migration cannot zero a real adjustment.
        tx.flush().await.unwrap();
        let migration =
            include_str!("../../../addons/point_of_sale/migrations/1.9/post-cash-rounding.sql");
        tx.execute(migration, &[]).await.unwrap();
        assert_eq!(tx.execute(migration, &[]).await.unwrap(), 0);
        tx.invalidate_all().await.unwrap();
        assert_eq!(value(&sale, &mut tx, "cash_rounding").await, -loss_amount);
        tx.rollback().await.unwrap();
        drop(tx);
        db.cleanup().await.unwrap();
    });
}
