// SPDX-License-Identifier: MIT OR Apache-2.0
//! Discount, coupon and hand-typed lines of a quotation: their price, their taxes, their currency
//! and their way onto the invoice.

use erp_fields::Decimal;
use erp_sdk::ValueMap;
use erp_sdk::web::{Spec, SpecItem};

use super::prices::{company_country, dec, foreign_pricelist, tax};
use super::*;

/// Users and settings are only changed with the audit store ready.
async fn audited(orm: &Orm) -> Transaction {
    erp_testkit::begin_audited_fixture(orm, SUPERUSER_ID)
        .await
        .unwrap()
}

async fn create(tx: &mut Transaction, model: &str, vals: RawVals) -> Records {
    let company = xmlid(tx, "base", "main_company").await;
    tx.env()
        .with_company(company)
        .unwrap()
        .records(model)
        .unwrap()
        .create(tx, vec![vals])
        .await
        .unwrap()
}

/// A line at a typed price; `vals` gives its product or description.
async fn line(
    tx: &mut Transaction,
    order: &Records,
    quantity: i32,
    price: &str,
    taxes: &[i64],
    vals: RawVals,
) -> Records {
    create(
        tx,
        "sale.order.line",
        vals.set_cell("order_id", Cell::Id(order.ids()[0]))
            .set_cell("product_uom_qty", Cell::Decimal(Decimal::from(quantity)))
            .set_cell("price_unit", Cell::Decimal(dec(price)))
            .set_commands(
                "tax_ids",
                [Command::set(
                    taxes.iter().map(|tax| id(*tax)).collect::<Vec<_>>(),
                )],
            ),
    )
    .await
}

fn of(product: i64) -> RawVals {
    RawVals::new().set_cell("product_id", Cell::Id(product))
}

pub(super) async fn amount(tx: &mut Transaction, record: &Records, field: &str) -> Decimal {
    match record.cell(tx, field).await.unwrap() {
        Cell::Decimal(value) => value,
        other => panic!("{field} is {other:?}"),
    }
}

/// Untaxed amount, tax and total.
async fn totals(tx: &mut Transaction, record: &Records) -> [Decimal; 3] {
    [
        amount(tx, record, "amount_untaxed").await,
        amount(tx, record, "amount_tax").await,
        amount(tx, record, "amount_total").await,
    ]
}

async fn press(
    tx: &mut Transaction,
    record: &Records,
    button: &'static str,
) -> erp_fields::Result<Value> {
    let record = record.clone();
    tx.savepoint(async move |tx| record.call::<(), Value>(tx, button, ()).await)
        .await
}

/// The Discount dialog: a percentage on the order or a fixed amount.
async fn discount(tx: &mut Transaction, order: &Records, kind: &str, value: &str) {
    let field = match kind {
        "amount" => "discount_amount",
        _ => "discount_percentage",
    };
    let dialog = create(
        tx,
        "sale.order.discount",
        RawVals::new()
            .set_cell("sale_order_id", Cell::Id(order.ids()[0]))
            .set_cell("discount_type", Cell::Str(kind.into()))
            .set_cell(field, Cell::Decimal(dec(value))),
    )
    .await;
    press(tx, &dialog, "action_apply_discount").await.unwrap();
}

/// A promotion of the main company behind the code `code`.
pub(super) async fn promotion(
    tx: &mut Transaction,
    code: &str,
    mode: &str,
    value: &str,
    minimum: &str,
) {
    let company = xmlid(tx, "base", "main_company").await;
    let program = create(
        tx,
        "loyalty.program",
        RawVals::new()
            .set_cell("name", Cell::Str(code.into()))
            .set_cell("company_id", Cell::Id(company)),
    )
    .await
    .ids()[0];
    create(
        tx,
        "loyalty.rule",
        RawVals::new()
            .set_cell("program_id", Cell::Id(program))
            .set_cell("code", Cell::Str(code.into()))
            .set_cell("minimum_amount", Cell::Decimal(dec(minimum))),
    )
    .await;
    create(
        tx,
        "loyalty.reward",
        RawVals::new()
            .set_cell("program_id", Cell::Id(program))
            .set_cell("description", Cell::Str(code.into()))
            .set_cell("discount_mode", Cell::Str(mode.into()))
            .set_cell("discount", Cell::Decimal(dec(value))),
    )
    .await;
    create(
        tx,
        "loyalty.card",
        RawVals::new()
            .set_cell("program_id", Cell::Id(program))
            .set_cell("code", Cell::Str(format!("CARD-{code}").into())),
    )
    .await;
}

pub(super) async fn redeem(
    tx: &mut Transaction,
    order: &Records,
    code: &str,
) -> erp_fields::Result<()> {
    let dialog = create(
        tx,
        "sale.loyalty.coupon.wizard",
        RawVals::new()
            .set_cell("order_id", Cell::Id(order.ids()[0]))
            .set_cell("coupon_code", Cell::Str(code.into())),
    )
    .await;
    press(tx, &dialog, "action_apply").await.map(|_| ())
}

/// The lines of `order` that lower its price.
async fn reductions(tx: &mut Transaction, order: &Records) -> Vec<Records> {
    tx.flush().await.unwrap();
    let rows = tx
        .query(
            "SELECT id::int8 FROM sale_order_line WHERE order_id = $1 AND price_unit < 0 ORDER BY id",
            &[&order.ids()[0]],
        )
        .await
        .unwrap();
    let lines = order.env().records("sale.order.line").unwrap();
    rows.iter()
        .map(|row| lines.browse([row.get::<_, i64>(0)]).unwrap())
        .collect()
}

async fn taxes_of(tx: &mut Transaction, line: &Records) -> Vec<i64> {
    line.related(tx, "tax_ids").await.unwrap().ids()
}

/// The draft the Create Invoice button opens.
pub(super) async fn bill(tx: &mut Transaction, order: &Records) -> Records {
    let Value::Map(action) = press(tx, order, "action_create_draft_invoice")
        .await
        .unwrap()
    else {
        panic!("a window action opens the draft")
    };
    let Some(Value::Int(document)) = action.get("res_id") else {
        panic!("{action:?}")
    };
    order
        .env()
        .records("account.move")
        .unwrap()
        .browse([*document])
        .unwrap()
}

/// The draft made by the confirmation.
async fn automatic_bill(tx: &mut Transaction, order: &Records) -> Records {
    let rows = tx
        .query(
            "SELECT DISTINCT i.move_id::int8 FROM sale_invoice_item k
             JOIN account_move_line i ON i.id = k.invoice_item_id
             JOIN sale_order_line l ON l.id = k.sale_line_id WHERE l.order_id = $1",
            &[&order.ids()[0]],
        )
        .await
        .unwrap();
    let documents = order.env().records("account.move").unwrap();
    documents
        .browse(rows.iter().map(|row| row.get::<_, i64>(0)))
        .unwrap()
}

pub(super) async fn nothing_to_bill(tx: &mut Transaction, order: &Records) {
    refused(
        press(tx, order, "action_create_draft_invoice")
            .await
            .map(|_| ()),
        ErrorKind::UserError,
        "no remaining quantities to invoice",
    );
}

/// The main company set up to invoice; its environment comes back.
async fn billing(tx: &mut Transaction, world: &World) -> erp_sdk::Env {
    let env = tx.env().with_company(world.company).unwrap();
    super::lines::invoice_chart(tx, &env, world.company).await;
    admin(tx).await;
    company_country(tx, world.company).await;
    env
}

#[test]
fn automatic_draft_for_an_own_order_does_not_grant_manual_invoicing() {
    run(async {
        let (db, installed) = cloned_sale().await;
        let mut tx = audited(&installed).await;
        let world = world(&mut tx).await;
        billing(&mut tx, &world).await;
        let seller = user(&mut tx, "automatic-draft-seller", "group_sale_salesman").await;
        let service = super::lines::product(&mut tx, "Installation", "service", "order").await;
        let quote = async |tx: &mut Transaction| {
            let order = order(
                tx,
                &world,
                RawVals::new().set_cell("user_id", Cell::Id(seller)),
            )
            .await;
            line(tx, &order, 2, "1000000", &[], of(service)).await;
            order
        };
        let manual = quote(&mut tx).await;
        act(&mut tx, &manual, "action_confirm").await.unwrap();
        let automatic = quote(&mut tx).await;
        set_setting(&mut tx, "sale.automatic_invoice", Value::Bool(true)).await;
        tx.commit().await.unwrap();
        let orm = policy_orm(&db, &installed).await;
        let mut tx = orm.begin(SUPERUSER_ID).await.unwrap();
        let env = tx.env().with_company(world.company).unwrap();
        let orders = env.records("sale.order").unwrap();
        let seller_env = env.with_user(seller).with_company(world.company).unwrap();
        let order = orders.browse(automatic.ids()).unwrap();
        let own = order.with_env(seller_env.clone());
        act(&mut tx, &own, "action_confirm").await.unwrap();
        assert_eq!(text(&mut tx, &own, "state").await, "sale");
        assert!(act(&mut tx, &own, "action_confirm").await.is_err());
        let draft = automatic_bill(&mut tx, &order).await;
        assert_eq!(draft.len(), 1);
        assert_eq!(text(&mut tx, &draft, "move_type").await, "out_invoice");
        assert_eq!(text(&mut tx, &draft, "state").await, "draft");
        assert_eq!(
            amount(&mut tx, &draft, "amount_total").await,
            dec("2000000")
        );
        assert_eq!(
            many2one(&mut tx, &draft, "invoice_user_id").await,
            Some(seller)
        );

        let manual = orders.browse(manual.ids()).unwrap();
        let denied = press(
            &mut tx,
            &manual.with_env(seller_env),
            "action_create_draft_invoice",
        )
        .await
        .unwrap_err();
        assert_eq!(denied.kind(), ErrorKind::Access, "{denied}");
        assert!(automatic_bill(&mut tx, &manual).await.is_empty());
        tx.rollback().await.unwrap();
    });
}

#[test]
fn every_kind_of_discount_reaches_the_invoice() {
    run(async {
        let (_db, orm) = cloned_sale().await;
        let mut tx = audited(&orm).await;
        let world = world(&mut tx).await;
        let env = billing(&mut tx, &world).await;
        let vat = tax(&mut tx, world.company, "Billing VAT", "11").await;
        let desk = super::lines::product(&mut tx, "Desk", "consu", "order").await;
        promotion(&mut tx, "TEN", "percent", "10", "0").await;
        for (kind, total) in [
            ("so_discount", "9990000"),
            // a fixed amount carries no tax
            ("amount", "10100000"),
            ("coupon", "9990000"),
            ("typed", "10100000"),
        ] {
            let order = new_order(&mut tx, &world).await.with_env(env.clone());
            line(&mut tx, &order, 10, "1000000", &[vat], of(desk)).await;
            match kind {
                "coupon" => redeem(&mut tx, &order, "TEN").await.unwrap(),
                "typed" => {
                    let unit = xmlid(&mut tx, "uom", "product_uom_unit").await;
                    let words = |name: &str| {
                        RawVals::new()
                            .set_cell("name", Cell::Str(name.into()))
                            .set_cell("product_uom_id", Cell::Id(unit))
                    };
                    line(&mut tx, &order, 1, "250000", &[], words("Packing")).await;
                    line(&mut tx, &order, 1, "-1250000", &[], words("Goodwill")).await;
                }
                _ => {
                    let value = if kind == "amount" { "1000000" } else { "10" };
                    discount(&mut tx, &order, kind, value).await;
                }
            }
            // the last one is billed by the confirmation itself
            let automatic = kind == "typed";
            set_setting(&mut tx, "sale.automatic_invoice", Value::Bool(automatic)).await;
            act(&mut tx, &order, "action_confirm").await.unwrap();
            assert_eq!(amount(&mut tx, &order, "amount_total").await, dec(total));
            let invoice = if automatic {
                automatic_bill(&mut tx, &order).await
            } else {
                assert_eq!(
                    text(&mut tx, &order, "invoice_status").await,
                    "to invoice",
                    "{kind}"
                );
                bill(&mut tx, &order).await
            };
            assert_eq!(text(&mut tx, &invoice, "move_type").await, "out_invoice");
            assert_eq!(
                amount(&mut tx, &invoice, "amount_total").await,
                dec(total),
                "{kind}"
            );
            for reduction in reductions(&mut tx, &order).await {
                assert_eq!(
                    amount(&mut tx, &reduction, "qty_invoiced").await,
                    Decimal::ONE,
                    "{kind}"
                );
            }
            assert_eq!(text(&mut tx, &order, "invoice_status").await, "invoiced");
            nothing_to_bill(&mut tx, &order).await;
        }
        // a discount given after everything was billed comes on a credit note of its own
        set_setting(&mut tx, "sale.automatic_invoice", Value::Bool(false)).await;
        let order = new_order(&mut tx, &world).await.with_env(env.clone());
        line(&mut tx, &order, 1, "1000", &[vat], of(desk)).await;
        act(&mut tx, &order, "action_confirm").await.unwrap();
        bill(&mut tx, &order).await;
        let unit = xmlid(&mut tx, "uom", "product_uom_unit").await;
        let rebate = RawVals::new()
            .set_cell("name", Cell::Str("Rebate".into()))
            .set_cell("product_uom_id", Cell::Id(unit));
        line(&mut tx, &order, 1, "-100", &[vat], rebate).await;
        assert_eq!(text(&mut tx, &order, "invoice_status").await, "to invoice");
        let credit = bill(&mut tx, &order).await;
        assert_eq!(text(&mut tx, &credit, "move_type").await, "out_refund");
        assert_eq!(
            totals(&mut tx, &credit).await,
            ["100", "11", "111"].map(dec)
        );
        assert_eq!(text(&mut tx, &order, "invoice_status").await, "invoiced");
        tx.rollback().await.unwrap();
    });
}

#[test]
fn a_discount_is_billed_and_credited_with_delivered_goods() {
    run(async {
        let (_db, orm) = cloned_sale().await;
        let mut tx = audited(&orm).await;
        let world = world(&mut tx).await;
        let env = billing(&mut tx, &world).await;
        let desk = super::lines::product(&mut tx, "Desk", "consu", "delivery").await;
        let packing = super::lines::product(&mut tx, "Packing", "service", "order").await;
        promotion(&mut tx, "OFF150", "per_order", "150", "0").await;
        set_setting(&mut tx, "sale.automatic_invoice", Value::Bool(true)).await;
        let company = env
            .records("res.company")
            .unwrap()
            .browse([world.company])
            .unwrap();
        for (policy, fee, steps) in [
            (
                "order",
                false,
                [
                    // one desk of ten takes a tenth of the coupon
                    (1, "out_invoice", "85", "0.1", "no"),
                    (10, "out_invoice", "765", "1", "invoiced"),
                    (7, "out_refund", "255", "0.7", "no"),
                    (0, "out_refund", "595", "0", "no"),
                    (10, "out_invoice", "850", "1", "invoiced"),
                ],
            ),
            (
                "delivery",
                false,
                [
                    (2, "out_invoice", "170", "0.2", "no"),
                    (10, "out_invoice", "680", "1", "invoiced"),
                    // the customer keeps one desk at the price less its part of the coupon
                    (1, "out_refund", "765", "0.1", "no"),
                    (0, "out_refund", "85", "0", "no"),
                    (10, "out_invoice", "850", "1", "invoiced"),
                ],
            ),
            (
                "order",
                true,
                [
                    // the fee was billed with 50 / 1,050 of the coupon, in hundredths
                    (10, "out_invoice", "856", "1", "invoiced"),
                    (0, "out_refund", "856", "0.04", "no"),
                    (3, "out_invoice", "256.5", "0.33", "no"),
                    (1, "out_refund", "171.5", "0.14", "no"),
                    (0, "out_refund", "85", "0.04", "no"),
                ],
            ),
        ] {
            write(
                &mut tx,
                &company,
                RawVals::new().set_cell("sale_invoice_policy", Cell::Str(policy.into())),
            )
            .await
            .unwrap();
            let order = new_order(&mut tx, &world).await.with_env(env.clone());
            let goods = line(&mut tx, &order, 10, "100", &[], of(desk)).await;
            if fee {
                line(&mut tx, &order, 1, "50", &[], of(packing)).await;
            }
            redeem(&mut tx, &order, "OFF150").await.unwrap();
            let coupon = reductions(&mut tx, &order).await.remove(0);
            // neither the confirmation nor the button bills the part of goods that still wait
            act(&mut tx, &order, "action_confirm").await.unwrap();
            if fee {
                let document = automatic_bill(&mut tx, &order).await;
                assert_eq!(
                    amount(&mut tx, &document, "amount_untaxed").await,
                    dec("44")
                );
            }
            assert_eq!(text(&mut tx, &order, "invoice_status").await, "no");
            nothing_to_bill(&mut tx, &order).await;

            let deliver = async |tx: &mut Transaction, quantity: i32| {
                write(
                    tx,
                    &goods,
                    RawVals::new()
                        .set_cell("qty_delivered", Cell::Decimal(Decimal::from(quantity))),
                )
                .await
                .unwrap();
            };
            for (delivered, kind, untaxed, billed, status) in steps {
                deliver(&mut tx, delivered).await;
                assert_eq!(text(&mut tx, &order, "invoice_status").await, "to invoice");
                let document = bill(&mut tx, &order).await;
                assert_eq!(text(&mut tx, &document, "move_type").await, kind);
                assert_eq!(
                    amount(&mut tx, &document, "amount_untaxed").await,
                    dec(untaxed),
                    "{policy} {delivered}"
                );
                assert_eq!(
                    amount(&mut tx, &coupon, "qty_invoiced").await,
                    dec(billed),
                    "{policy} {delivered}"
                );
                assert_eq!(
                    text(&mut tx, &order, "invoice_status").await,
                    status,
                    "{policy} {delivered}"
                );
                if fee && delivered == 0 {
                    act(&mut tx, &document, "action_post").await.unwrap();
                }
            }
        }

        // undelivered orders confirmed before the upgrade asked to bill the discount alone; where
        // the company bills delivered quantities, they kept it back
        let mut stored = Vec::new();
        for _ in 0..2 {
            let order = new_order(&mut tx, &world).await.with_env(env.clone());
            line(&mut tx, &order, 10, "100", &[], of(desk)).await;
            redeem(&mut tx, &order, "OFF150").await.unwrap();
            act(&mut tx, &order, "action_confirm").await.unwrap();
            let coupon = reductions(&mut tx, &order).await[0].ids()[0];
            stored.push((order.ids()[0], coupon));
        }
        tx.commit().await.unwrap();
        let mut tx = orm.begin(SUPERUSER_ID).await.unwrap();
        tx.execute(
            "UPDATE sale_order SET invoice_status = 'to invoice' WHERE id = $1",
            &[&stored[0].0],
        )
        .await
        .unwrap();
        tx.execute(
            "UPDATE sale_order_line SET qty_to_invoice = 0, invoice_status = 'no' WHERE id = $1",
            &[&stored[1].1],
        )
        .await
        .unwrap();
        let upgrade = erp_modules::MIGRATIONS
            .iter()
            .find(|step| step.addon() == "sale" && step.name() == "bill_discounts_with_goods")
            .unwrap();
        let from = erp_modules::migrations::parse_migration_folder_version("1.23.2").unwrap();
        for _ in 0..2 {
            (upgrade.run())(&mut tx, &from).await.unwrap();
            for (order, coupon) in &stored {
                let line = tx.env().records("sale.order.line").unwrap();
                let line = line.browse([*coupon]).unwrap();
                assert_eq!(amount(&mut tx, &line, "qty_to_invoice").await, Decimal::ONE);
                let orders = tx.env().records("sale.order").unwrap();
                let kept = orders.browse([*order]).unwrap();
                assert_eq!(text(&mut tx, &kept, "invoice_status").await, "no");
            }
        }
        tx.rollback().await.unwrap();
    });
}

#[test]
fn a_return_takes_back_the_discount_of_its_own_goods() {
    run(async {
        let (_db, orm) = cloned_sale().await;
        let mut tx = audited(&orm).await;
        let world = world(&mut tx).await;
        let env = billing(&mut tx, &world).await;
        let vat = tax(&mut tx, world.company, "VAT", "10").await;
        let desk = super::lines::product(&mut tx, "Desk", "consu", "delivery").await;
        let book = super::lines::product(&mut tx, "Book", "consu", "delivery").await;
        let order = new_order(&mut tx, &world).await.with_env(env);
        let desks = line(&mut tx, &order, 10, "100", &[vat], of(desk)).await;
        let books = line(&mut tx, &order, 10, "100", &[], of(book)).await;
        discount(&mut tx, &order, "so_discount", "10").await;
        act(&mut tx, &order, "action_confirm").await.unwrap();
        for (goods, delivered, kind, expected) in [
            // half of the desks: no discount of the books, which are without tax
            (&desks, "5", "out_invoice", ["450", "45", "495"]),
            (&desks, "10", "out_invoice", ["450", "45", "495"]),
            (&books, "10", "out_invoice", ["900", "0", "900"]),
            (&books, "0", "out_refund", ["900", "0", "900"]),
            (&desks, "1", "out_refund", ["810", "81", "891"]),
        ] {
            let vals = RawVals::new().set_cell("qty_delivered", Cell::Decimal(dec(delivered)));
            write(&mut tx, goods, vals).await.unwrap();
            let document = bill(&mut tx, &order).await;
            assert_eq!(text(&mut tx, &document, "move_type").await, kind);
            assert_eq!(totals(&mut tx, &document).await, expected.map(dec));
        }
        tx.rollback().await.unwrap();
    });
}

#[test]
fn a_percentage_comes_off_the_price_the_customer_sees() {
    run(async {
        let (_db, orm) = cloned_sale().await;
        let mut tx = audited(&orm).await;
        let world = world(&mut tx).await;
        billing(&mut tx, &world).await;
        let excluded = tax(&mut tx, world.company, "VAT on top", "11").await;
        let included = tax(&mut tx, world.company, "VAT in the price", "11").await;
        let taxes = tx.env().records("account.tax").unwrap();
        write(
            &mut tx,
            &taxes.browse([included]).unwrap(),
            RawVals::new().set_cell("price_include_override", Cell::Str("tax_included".into())),
        )
        .await
        .unwrap();
        let desk = super::lines::product(&mut tx, "Desk", "consu", "order").await;
        promotion(&mut tx, "TEN", "percent", "10", "0").await;
        promotion(&mut tx, "GIFT", "per_order", "11100", "0").await;
        for (price, vat, expected) in [
            ("111000", included, ["90000", "9900", "99900"]),
            ("100000", excluded, ["90000", "9900", "99900"]),
        ] {
            for code in [None, Some("TEN")] {
                let order = new_order(&mut tx, &world).await;
                line(&mut tx, &order, 1, price, &[vat], of(desk)).await;
                match code {
                    Some(code) => redeem(&mut tx, &order, code).await.unwrap(),
                    None => discount(&mut tx, &order, "so_discount", "10").await,
                }
                assert_eq!(
                    totals(&mut tx, &order).await,
                    expected.map(dec),
                    "{price} {code:?}"
                );
            }
        }
        // a fixed coupon is an amount of the same price; the line discount is already off it
        let order = new_order(&mut tx, &world).await;
        let vals = of(desk).set_cell("discount", Cell::Decimal(dec("50")));
        line(&mut tx, &order, 2, "111000", &[included], vals).await;
        redeem(&mut tx, &order, "GIFT").await.unwrap();
        assert_eq!(
            totals(&mut tx, &order).await,
            ["90000", "9900", "99900"].map(dec)
        );
        tx.rollback().await.unwrap();
    });
}

#[test]
fn a_coupon_takes_the_taxes_of_the_goods() {
    run(async {
        let (_db, orm) = cloned_sale().await;
        let mut tx = audited(&orm).await;
        let world = world(&mut tx).await;
        let env = billing(&mut tx, &world).await;
        let vat = tax(&mut tx, world.company, "Default VAT", "10").await;
        let other = tax(&mut tx, world.company, "Other VAT", "10").await;
        let levy = tax(&mut tx, world.company, "Levy per piece", "5").await;
        write(
            &mut tx,
            &env.records("account.tax").unwrap().browse([levy]).unwrap(),
            RawVals::new().set_cell("amount_type", Cell::Str("fixed".into())),
        )
        .await
        .unwrap();
        let company = env.records("res.company").unwrap();
        write(
            &mut tx,
            &company.browse([world.company]).unwrap(),
            RawVals::new().set_cell("account_sale_tax_id", Cell::Id(vat)),
        )
        .await
        .unwrap();
        let desk = super::lines::product(&mut tx, "Desk", "consu", "order").await;
        promotion(&mut tx, "TEN", "percent", "10", "0").await;
        let ten = dec("-10");
        // a package of three equal parts for 900, each with its own taxes
        let package = create(
            &mut tx,
            "product.product",
            RawVals::new()
                .set_cell("name", Cell::Str("Package".into()))
                .set_cell("type", Cell::Str("combo".into()))
                .set_cell("list_price", Cell::Decimal(dec("900"))),
        )
        .await;
        let template = package.related(&mut tx, "product_tmpl_id").await.unwrap();
        for (name, taxes) in [
            ("Lamp", vec![vat, levy]),
            ("Book", vec![other]),
            ("Bread", vec![]),
        ] {
            let part = super::prices::product(&mut tx, name, "1", &taxes).await;
            create(
                &mut tx,
                "product.bundle.slot",
                RawVals::new()
                    .set_cell("name", Cell::Str(name.into()))
                    .set_cell("product_tmpl_id", Cell::Id(template.ids()[0]))
                    .set_cell("default_product_id", Cell::Id(part))
                    .set_cell("allocation_weight", Cell::Decimal(Decimal::ONE)),
            )
            .await;
        }
        for (goods, coupons, expected) in [
            (
                vec![("1000", vec![])],
                vec![(dec("-100"), vec![])],
                ["900", "0", "900"],
            ),
            (
                vec![("100", vec![]), ("100", vec![vat])],
                vec![(ten, vec![]), (ten, vec![vat])],
                ["180", "9", "189"],
            ),
            // an untaxed discount lowers the price the coupon counts on, not the taxed shares
            (
                vec![
                    ("-20", vec![]),
                    ("33.35", vec![vat]),
                    ("33.35", vec![other]),
                ],
                vec![(dec("-2.34"), vec![vat]), (dec("-2.33"), vec![other])],
                ["42.03", "6.22", "48.25"],
            ),
            // a lower price does not lower a tax per piece
            (
                vec![("100", vec![vat, levy])],
                vec![(ten, vec![vat])],
                ["90", "14", "104"],
            ),
            // no goods but the package
            (
                vec![],
                vec![
                    (dec("-30"), vec![]),
                    (dec("-30"), vec![vat]),
                    (dec("-30"), vec![other]),
                ],
                ["810", "59", "869"],
            ),
        ] {
            let order = new_order(&mut tx, &world).await;
            if goods.is_empty() {
                super::lines::product_line(&mut tx, &order, package.ids()[0], 1).await;
            }
            for (price, taxes) in &goods {
                line(&mut tx, &order, 1, price, taxes, of(desk)).await;
            }
            let earlier = reductions(&mut tx, &order).await.len();
            redeem(&mut tx, &order, "TEN").await.unwrap();
            let mut lines = Vec::new();
            for reduction in reductions(&mut tx, &order).await.split_off(earlier) {
                lines.push((
                    amount(&mut tx, &reduction, "price_unit").await,
                    taxes_of(&mut tx, &reduction).await,
                ));
            }
            assert_eq!(lines, coupons);
            assert_eq!(totals(&mut tx, &order).await, expected.map(dec));
        }
        tx.rollback().await.unwrap();
    });
}

#[test]
fn a_coupon_in_company_currency_is_converted_for_a_foreign_order() {
    run(async {
        let (_db, orm) = cloned_sale().await;
        let mut tx = audited(&orm).await;
        let world = world(&mut tx).await;
        billing(&mut tx, &world).await;
        let (_, _, pricelist) = foreign_pricelist(&mut tx, &world).await;
        let desk = super::lines::product(&mut tx, "Desk", "consu", "order").await;
        // 10 off from 100, in the company currency; the order currency is at 0.9
        promotion(&mut tx, "TENNER", "per_order", "10", "100").await;
        for code in ["TENNER", "CARD-TENNER"] {
            for (price, enough) in [("89.99", false), ("90", true)] {
                let order = order(
                    &mut tx,
                    &world,
                    RawVals::new().set_cell("pricelist_id", Cell::Id(pricelist)),
                )
                .await;
                line(&mut tx, &order, 1, price, &[], of(desk)).await;
                let result = redeem(&mut tx, &order, code).await;
                if !enough {
                    refused(result, ErrorKind::UserError, "90");
                    continue;
                }
                result.unwrap();
                let coupon = reductions(&mut tx, &order).await.remove(0);
                assert_eq!(amount(&mut tx, &coupon, "price_unit").await, dec("-9"));
                assert_eq!(amount(&mut tx, &order, "amount_untaxed").await, dec("81"));
            }
        }
        tx.rollback().await.unwrap();
    });
}

const DESK: &str = "100";

/// A desk at a list price of 100, so that a new quantity keeps the price of its line.
async fn desk(tx: &mut Transaction) -> i64 {
    super::prices::product(tx, "Desk", DESK, &[]).await
}

/// The points of the card behind `code`, and whether it can be used.
async fn card(tx: &mut Transaction, code: &str) -> (Decimal, bool) {
    tx.flush().await.unwrap();
    let row = &tx
        .query(
            "SELECT points, active FROM loyalty_card WHERE code = $1::text",
            &[&code],
        )
        .await
        .unwrap()[0];
    (row.get(0), row.get(1))
}

fn quantity(value: i32) -> RawVals {
    RawVals::new().set_cell("product_uom_qty", Cell::Decimal(Decimal::from(value)))
}

const ON_IT: &str = "This promotion is already on the quotation";

#[test]
fn a_coupon_is_free_again_when_its_discount_leaves_the_order() {
    run(async {
        let (db, installed) = cloned_sale().await;
        let mut tx = audited(&installed).await;
        let world = world(&mut tx).await;
        let env = billing(&mut tx, &world).await;
        let seller = user(&mut tx, "coupon-seller", "group_sale_salesman").await;
        let vat = tax(&mut tx, world.company, "Coupon VAT", "11").await;
        let desk = desk(&mut tx).await;
        promotion(&mut tx, "TEN", "percent", "10", "0").await;
        let (spent, free) = ((Decimal::ZERO, false), (Decimal::ONE, true));
        let quote = async |tx: &mut Transaction| {
            let vals = RawVals::new().set_cell("user_id", Cell::Id(seller));
            let order = order(tx, &world, vals).await;
            // two sets of taxes: the coupon takes two lines
            for taxes in [vec![], vec![vat]] {
                line(tx, &order, 1, DESK, &taxes, of(desk)).await;
            }
            order
        };

        // the points come back with the last line of the coupon, once
        let first = quote(&mut tx).await;
        redeem(&mut tx, &first, "CARD-TEN").await.unwrap();
        assert_eq!(card(&mut tx, "CARD-TEN").await, spent);
        let lines = reductions(&mut tx, &first).await;
        assert_eq!(lines.len(), 2);
        lines[0].unlink(&mut tx).await.unwrap();
        assert_eq!(card(&mut tx, "CARD-TEN").await, spent);
        refused(
            redeem(&mut tx, &first, "CARD-TEN").await,
            ErrorKind::UserError,
            ON_IT,
        );
        lines[1].unlink(&mut tx).await.unwrap();
        assert_eq!(card(&mut tx, "CARD-TEN").await, free);
        assert_eq!(amount(&mut tx, &first, "amount_untaxed").await, dec("200"));

        // a deleted quotation
        redeem(&mut tx, &first, "CARD-TEN").await.unwrap();
        assert_eq!(card(&mut tx, "CARD-TEN").await, spent);
        first.unlink(&mut tx).await.unwrap();
        assert_eq!(card(&mut tx, "CARD-TEN").await, free);

        // a confirmed order keeps its lines: their quantity goes to zero, and not back
        let confirmed = quote(&mut tx).await;
        redeem(&mut tx, &confirmed, "CARD-TEN").await.unwrap();
        act(&mut tx, &confirmed, "action_confirm").await.unwrap();
        for (line, left) in reductions(&mut tx, &confirmed)
            .await
            .iter()
            .zip([spent, free])
        {
            write(&mut tx, line, quantity(0)).await.unwrap();
            assert_eq!(card(&mut tx, "CARD-TEN").await, left);
            for value in [1, 2] {
                refused(
                    write(&mut tx, line, quantity(value)).await,
                    ErrorKind::UserError,
                    "can only be set to 0",
                );
            }
        }
        act(&mut tx, &confirmed, "action_cancel").await.unwrap();
        assert_eq!(card(&mut tx, "CARD-TEN").await, free);

        // a cancelled invoice keeps the lines of the coupon, without a quantity; a delivered
        // quantity typed on them does not keep the order cancelled
        for (billed, left) in [(false, 0), (true, 2)] {
            let order = quote(&mut tx).await.with_env(env.clone());
            redeem(&mut tx, &order, "CARD-TEN").await.unwrap();
            act(&mut tx, &order, "action_confirm").await.unwrap();
            if billed {
                bill(&mut tx, &order).await;
            }
            for line in reductions(&mut tx, &order).await {
                let delivered = RawVals::new().set_cell("qty_delivered", Cell::Decimal(dec("1")));
                write(&mut tx, &line, delivered).await.unwrap();
            }
            act(&mut tx, &order, "action_cancel").await.unwrap();
            assert_eq!(card(&mut tx, "CARD-TEN").await, free);
            act(&mut tx, &order, "action_draft").await.unwrap();
            assert_eq!(text(&mut tx, &order, "state").await, "draft");
            let lines = reductions(&mut tx, &order).await;
            assert_eq!(lines.len(), left);
            for line in lines {
                assert_eq!(amount(&mut tx, &line, "product_uom_qty").await, dec("0"));
                assert_eq!(amount(&mut tx, &line, "qty_delivered").await, dec("0"));
            }
            assert_eq!(amount(&mut tx, &order, "amount_untaxed").await, dec("200"));
        }

        let (first, second) = (quote(&mut tx).await.ids()[0], quote(&mut tx).await.ids()[0]);
        tx.commit().await.unwrap();

        // a salesperson, who may not change a card, gets it back by cancelling
        let orm = policy_orm(&db, &installed).await;
        let mut tx = orm
            .begin(erp_orm::UserId::new(seller).unwrap())
            .await
            .unwrap();
        let orders = tx
            .env()
            .with_company(world.company)
            .unwrap()
            .records("sale.order")
            .unwrap();
        let (first, second) = (
            orders.browse([first]).unwrap(),
            orders.browse([second]).unwrap(),
        );
        redeem(&mut tx, &first, "CARD-TEN").await.unwrap();
        refused(
            redeem(&mut tx, &second, "CARD-TEN").await,
            ErrorKind::UserError,
            "was already used",
        );
        for _ in 0..2 {
            act(&mut tx, &first, "action_cancel").await.unwrap();
            assert_eq!(card(&mut tx, "CARD-TEN").await, free);
        }
        redeem(&mut tx, &second, "CARD-TEN").await.unwrap();
        // the reopened quotation has lost the coupon that the other one uses now
        act(&mut tx, &first, "action_draft").await.unwrap();
        assert!(reductions(&mut tx, &first).await.is_empty());
        assert_eq!(amount(&mut tx, &first, "amount_untaxed").await, dec("200"));
        assert_eq!(card(&mut tx, "CARD-TEN").await, spent);
        for line in reductions(&mut tx, &second).await {
            line.unlink(&mut tx).await.unwrap();
        }
        redeem(&mut tx, &first, "CARD-TEN").await.unwrap();
        assert_eq!(amount(&mut tx, &first, "amount_untaxed").await, dec("180"));
        assert_eq!(card(&mut tx, "CARD-TEN").await, spent);
        tx.rollback().await.unwrap();
    });
}

#[test]
fn a_promotion_counts_once_on_an_order_and_not_on_its_copy() {
    run(async {
        let (_db, orm) = cloned_sale().await;
        let mut tx = audited(&orm).await;
        let world = world(&mut tx).await;
        let desk = desk(&mut tx).await;
        promotion(&mut tx, "PROMO100", "per_order", "100", "0").await;
        for code in ["PROMO100", "CARD-PROMO100"] {
            let order = new_order(&mut tx, &world).await;
            line(&mut tx, &order, 10, DESK, &[], of(desk)).await;
            redeem(&mut tx, &order, code).await.unwrap();
            for again in [code.to_owned(), code.to_lowercase()] {
                refused(
                    redeem(&mut tx, &order, &again).await,
                    ErrorKind::UserError,
                    ON_IT,
                );
            }
            assert_eq!(amount(&mut tx, &order, "amount_untaxed").await, dec("900"));

            let copy = order.copy(&mut tx, None).await.unwrap();
            let lines = copy.related(&mut tx, "order_line").await.unwrap();
            assert_eq!(lines.len(), 1, "{code}");
            assert_eq!(amount(&mut tx, &copy, "amount_untaxed").await, dec("1000"));

            // nobody writes the link to the coupon
            let discount = reductions(&mut tx, &order).await.remove(0);
            refused(
                write(
                    &mut tx,
                    &discount,
                    RawVals::new().set_cell("loyalty_points", Cell::Decimal(dec("5"))),
                )
                .await,
                ErrorKind::Validation,
                "is set from its order and its operations",
            );
            discount.unlink(&mut tx).await.unwrap();
            redeem(&mut tx, &order, code).await.unwrap();
            assert_eq!(amount(&mut tx, &order, "amount_untaxed").await, dec("900"));
        }
        tx.rollback().await.unwrap();
    });
}

#[test]
fn a_changed_quotation_is_confirmed_only_while_it_earns_its_coupon() {
    run(async {
        let (_db, orm) = cloned_sale().await;
        let mut tx = audited(&orm).await;
        let world = world(&mut tx).await;
        billing(&mut tx, &world).await;
        let vat = tax(&mut tx, world.company, "Coupon VAT", "11").await;
        let desk = desk(&mut tx).await;
        promotion(&mut tx, "BIG", "per_order", "100", "500").await;
        promotion(&mut tx, "GIFT", "per_order", "300", "0").await;
        promotion(&mut tx, "TEN", "percent", "10", "0").await;

        // the coupon itself does not take the order below the minimum
        let exact = new_order(&mut tx, &world).await;
        line(&mut tx, &exact, 5, DESK, &[], of(desk)).await;
        redeem(&mut tx, &exact, "BIG").await.unwrap();
        act(&mut tx, &exact, "action_confirm").await.unwrap();
        assert_eq!(amount(&mut tx, &exact, "amount_untaxed").await, dec("400"));

        // code, desks then, desks too few and why, desks enough, untaxed amount
        for (code, before, few, why, enough, untaxed) in [
            (
                "BIG",
                10,
                1,
                "The minimum purchase for 'BIG' is 500",
                10,
                "900",
            ),
            ("GIFT", 3, 2, "larger than the price of the goods", 3, "0"),
            ("TEN", 10, 2, "but 10% of the goods is 20 now", 20, "1900"),
        ] {
            let order = new_order(&mut tx, &world).await;
            let goods = line(&mut tx, &order, before, DESK, &[], of(desk)).await;
            redeem(&mut tx, &order, code).await.unwrap();
            write(&mut tx, &goods, quantity(few)).await.unwrap();
            refused(
                act(&mut tx, &order, "action_confirm").await,
                ErrorKind::Validation,
                why,
            );
            assert_eq!(text(&mut tx, &order, "state").await, "draft");
            write(&mut tx, &goods, quantity(enough)).await.unwrap();
            act(&mut tx, &order, "action_confirm").await.unwrap();
            assert_eq!(
                amount(&mut tx, &order, "amount_untaxed").await,
                dec(untaxed),
                "{code}"
            );
        }

        // a discount on all lines, the coupon included, leaves only rounding between the coupon
        // and its percentage of the goods
        promotion(&mut tx, "FIVE", "percent", "5", "0").await;
        for (code, prices, percent, given, untaxed) in [
            ("FIVE", &["99900"][..], "12.25", "-4383.11", "83279.14"),
            ("TEN", &["333.33"], "15", "-28.33", "255.00"),
            // 10% of the goods is 17.01 now
            ("TEN", &["100.08", "100.08"], "15", "-17.02", "153.12"),
        ] {
            let order = new_order(&mut tx, &world).await;
            for price in prices {
                line(&mut tx, &order, 1, price, &[], of(desk)).await;
            }
            redeem(&mut tx, &order, code).await.unwrap();
            discount(&mut tx, &order, "sol_discount", percent).await;
            let coupon = reductions(&mut tx, &order).await.remove(0);
            assert_eq!(amount(&mut tx, &coupon, "price_subtotal").await, dec(given));
            act(&mut tx, &order, "action_confirm").await.unwrap();
            assert_eq!(
                amount(&mut tx, &order, "amount_untaxed").await,
                dec(untaxed)
            );
        }
        // more than rounding
        let order = new_order(&mut tx, &world).await;
        let goods = line(&mut tx, &order, 1, DESK, &[], of(desk)).await;
        redeem(&mut tx, &order, "TEN").await.unwrap();
        let cheaper = RawVals::new().set_cell("price_unit", Cell::Decimal(dec("99.5")));
        write(&mut tx, &goods, cheaper).await.unwrap();
        refused(
            act(&mut tx, &order, "action_confirm").await,
            ErrorKind::Validation,
            "is 10, but 10% of the goods is 9.95 now",
        );

        // the part of the coupon for taxed goods does not lower the tax of an order without them
        let order = new_order(&mut tx, &world).await;
        let plain = line(&mut tx, &order, 1, DESK, &[], of(desk)).await;
        let taxed = line(&mut tx, &order, 1, DESK, &[vat], of(desk)).await;
        redeem(&mut tx, &order, "TEN").await.unwrap();
        taxed.unlink(&mut tx).await.unwrap();
        write(&mut tx, &plain, quantity(2)).await.unwrap();
        refused(
            act(&mut tx, &order, "action_confirm").await,
            ErrorKind::Validation,
            "larger than the price of the goods with the same taxes",
        );
        for line in reductions(&mut tx, &order).await {
            line.unlink(&mut tx).await.unwrap();
        }
        redeem(&mut tx, &order, "TEN").await.unwrap();
        act(&mut tx, &order, "action_confirm").await.unwrap();
        assert_eq!(totals(&mut tx, &order).await, ["180", "0", "180"].map(dec));

        // a personal coupon stays with its customer
        let other = partner(
            &mut tx,
            RawVals::new().set_cell("name", Cell::Str("Other".into())),
        )
        .await;
        let cards = tx.env().records("loyalty.card").unwrap();
        let personal = cards
            .search(
                &mut tx,
                &erp_sdk::Domain::condition("code", erp_sdk::Operator::Eq, "CARD-TEN").unwrap(),
            )
            .await
            .unwrap();
        let owner = |partner: i64| RawVals::new().set_cell("partner_id", Cell::Id(partner));
        write(&mut tx, &personal, owner(world.customer))
            .await
            .unwrap();
        let order = new_order(&mut tx, &world).await;
        line(&mut tx, &order, 1, DESK, &[], of(desk)).await;
        redeem(&mut tx, &order, "CARD-TEN").await.unwrap();
        write(&mut tx, &order, owner(other)).await.unwrap();
        refused(
            act(&mut tx, &order, "action_confirm").await,
            ErrorKind::Validation,
            "belongs to a different customer",
        );
        write(&mut tx, &order, owner(world.customer)).await.unwrap();
        act(&mut tx, &order, "action_confirm").await.unwrap();
        tx.rollback().await.unwrap();
    });
}

#[test]
fn a_minimum_quantity_counts_products_in_their_own_unit() {
    run(async {
        let (_db, orm) = cloned_sale().await;
        let mut tx = audited(&orm).await;
        let world = world(&mut tx).await;
        admin(&mut tx).await;
        let dozen = xmlid(&mut tx, "uom", "product_uom_dozen").await;
        let desk = desk(&mut tx).await;
        allow_packaging(&mut tx, desk, dozen).await;
        promotion(&mut tx, "BULK", "percent", "5", "0").await;
        let rules = tx.env().records("loyalty.rule").unwrap();
        let rule = rules
            .search(
                &mut tx,
                &erp_sdk::Domain::condition("code", erp_sdk::Operator::Eq, "BULK").unwrap(),
            )
            .await
            .unwrap();
        write(
            &mut tx,
            &rule,
            RawVals::new().set_cell("minimum_qty", Cell::Decimal(dec("10"))),
        )
        .await
        .unwrap();

        for code in ["BULK", "CARD-BULK"] {
            // nine desks and a discount line of quantity one are nine products
            let few = new_order(&mut tx, &world).await;
            line(&mut tx, &few, 9, DESK, &[], of(desk)).await;
            discount(&mut tx, &few, "so_discount", "10").await;
            refused(
                redeem(&mut tx, &few, code).await,
                ErrorKind::UserError,
                "the products on this order come to 9.",
            );
            let dozens = new_order(&mut tx, &world).await;
            let vals = of(desk).set_cell("product_uom_id", Cell::Id(dozen));
            line(&mut tx, &dozens, 2, "1200", &[], vals).await;
            redeem(&mut tx, &dozens, code).await.unwrap();
            assert_eq!(
                amount(&mut tx, &dozens, "amount_untaxed").await,
                dec("2280")
            );
        }
        tx.rollback().await.unwrap();
    });
}

#[test]
fn a_promotion_never_claims_to_apply_by_itself() {
    run(async {
        let (_db, orm) = cloned_sale().await;
        let mut tx = audited(&orm).await;
        let company = xmlid(&mut tx, "base", "main_company").await;
        let program = |trigger: &str| {
            RawVals::new()
                .set_cell("name", Cell::Str("Weekend".into()))
                .set_cell("company_id", Cell::Id(company))
                .set_cell("trigger", Cell::Str(trigger.into()))
        };
        let kept = create(&mut tx, "loyalty.program", program("with_code")).await;
        let automatic = "Automatic promotions are not available for sales orders.";
        let vals = program("auto");
        let made = tx
            .savepoint(async |tx| {
                let programs = tx.env().records("loyalty.program")?;
                programs.create(tx, vec![vals.clone()]).await.map(|_| ())
            })
            .await;
        refused(made, ErrorKind::Validation, automatic);
        let auto = RawVals::new().set_cell("trigger", Cell::Str("auto".into()));
        refused(
            write(&mut tx, &kept, auto).await,
            ErrorKind::Validation,
            automatic,
        );
        assert_eq!(text(&mut tx, &kept, "trigger").await, "with_code");

        // a program stored by an earlier version stays editable, and so does its copy
        tx.execute(
            "UPDATE loyalty_program SET trigger = 'auto' WHERE id = $1",
            &[&kept.ids()[0]],
        )
        .await
        .unwrap();
        tx.invalidate_all().await.unwrap();
        let named = RawVals::new().set_cell("name", Cell::Str("Weekend 10%".into()));
        write(&mut tx, &kept, named).await.unwrap();
        let copy = kept.copy(&mut tx, None).await.unwrap();
        assert_eq!(text(&mut tx, &copy, "trigger").await, "with_code");
        tx.rollback().await.unwrap();
    });
}

/// What the form of `order` shows after choosing `pricelist`: the new price of `line`, if it
/// changes, and the total. `prices` are the unit and technical price the form had for the line.
async fn preview(
    tx: &mut Transaction,
    order: &Records,
    line: &Records,
    pricelist: i64,
    prices: Option<(&str, &str)>,
) -> (Option<Decimal>, Decimal) {
    let id = line.ids()[0];
    let mut values = ValueMap::from([
        ("pricelist_id".into(), Value::Int(pricelist)),
        // a total the form cannot have, so that the answer always carries it
        ("amount_total".into(), Value::Int(-1)),
    ]);
    if let Some((price, technical)) = prices {
        let edited = ValueMap::from([
            ("price_unit".into(), Value::Decimal(dec(price))),
            (
                "technical_price_unit".into(),
                Value::Decimal(dec(technical)),
            ),
        ]);
        let command = [Value::Int(1), Value::Int(id), Value::Map(edited.into())];
        values.insert("order_line".into(), Value::list([Value::list(command)]));
    }
    let fields = Spec::new()
        .field("price_unit")
        .field("technical_price_unit");
    let answer = order
        .onchange(
            tx,
            values,
            vec!["pricelist_id".into()],
            Spec::new()
                .field("pricelist_id")
                .field("amount_total")
                .with("order_line", SpecItem::fields(fields)),
        )
        .await
        .unwrap();
    let answer = erp_fields::convert::value_to_json(&answer).unwrap();
    let number = |value: &erp_sdk::serde_json::Value| {
        dec(&value
            .as_str()
            .map_or_else(|| value.to_string(), str::to_owned))
    };
    let shown = answer["value"]["order_line"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|command| command[0] == 1 && command[1] == id)
        .map(|command| &command[2]["price_unit"])
        .filter(|price| !price.is_null())
        .map(number);
    (shown, number(&answer["value"]["amount_total"]))
}

#[test]
fn a_quotation_in_another_currency_converts_its_discounts_and_options() {
    run(async {
        let (_db, orm) = cloned_sale().await;
        let mut tx = audited(&orm).await;
        let world = world(&mut tx).await;
        billing(&mut tx, &world).await;
        let (home, _, abroad) = foreign_pricelist(&mut tx, &world).await;
        let local = create(
            &mut tx,
            "product.pricelist",
            RawVals::new()
                .set_cell("name", Cell::Str("Local".into()))
                .set_cell("currency_id", Cell::Id(home)),
        )
        .await
        .ids()[0];
        let desk = super::prices::product(&mut tx, "Desk", "100", &[]).await;
        let order = new_order(&mut tx, &world).await;
        line(&mut tx, &order, 1, "100", &[], of(desk)).await;
        discount(&mut tx, &order, "amount", "20").await;
        let reduction = reductions(&mut tx, &order).await.remove(0);
        let option = create(
            &mut tx,
            "sale.order.option",
            of(desk)
                .set_cell("order_id", Cell::Id(order.ids()[0]))
                .set_cell("price_unit", Cell::Decimal(dec("50"))),
        )
        .await;
        let to = |pricelist: i64| RawVals::new().set_cell("pricelist_id", Cell::Id(pricelist));
        // the form shows the converted discount before Save, also after a second choice, and keeps
        // a price typed on it; -20 is what the form already has
        for (pricelist, prices, discount, total) in [
            (abroad, None, Some("-18"), "72"),
            (local, Some(("-18", "-18")), Some("-20"), "80"),
            (abroad, Some(("-5", "-20")), None, "85"),
        ] {
            assert_eq!(
                preview(&mut tx, &order, &reduction, pricelist, prices).await,
                (discount.map(dec), dec(total))
            );
        }
        for (pricelist, discount, extra, total) in
            [(abroad, "-18", "45", "72"), (local, "-20", "50", "80")]
        {
            write(&mut tx, &order, to(pricelist)).await.unwrap();
            assert_eq!(
                amount(&mut tx, &reduction, "price_unit").await,
                dec(discount)
            );
            assert_eq!(amount(&mut tx, &option, "price_unit").await, dec(extra));
            assert_eq!(amount(&mut tx, &order, "amount_total").await, dec(total));
        }
        // a price given with the change is already in the new currency, also the same number
        for (pricelist, discount, total) in [
            (abroad, "-20", "70"),
            (local, "-20", "80"),
            (abroad, "-5", "85"),
        ] {
            let price =
                |value: &str| RawVals::new().set_cell("price_unit", Cell::Decimal(dec(value)));
            write(
                &mut tx,
                &order,
                to(pricelist)
                    .set_commands(
                        "order_line",
                        [Command::update(id(reduction.ids()[0]), price(discount))],
                    )
                    .set_commands(
                        "sale_order_option_ids",
                        [Command::update(id(option.ids()[0]), price("50"))],
                    ),
            )
            .await
            .unwrap();
            assert_eq!(amount(&mut tx, &order, "amount_total").await, dec(total));
            assert_eq!(amount(&mut tx, &option, "price_unit").await, dec("50"));
        }
        // and a line removed with it stays away
        write(
            &mut tx,
            &order,
            to(local).set_commands("order_line", [Command::delete(id(reduction.ids()[0]))]),
        )
        .await
        .unwrap();
        assert_eq!(amount(&mut tx, &order, "amount_total").await, dec("100"));
        tx.rollback().await.unwrap();
    });
}

#[test]
fn only_cancelled_or_fully_reversed_bills_release_the_invoice_address() {
    run(async {
        let (db, installed) = cloned_sale().await;
        let mut tx = audited(&installed).await;
        let world = world(&mut tx).await;
        let env = billing(&mut tx, &world).await;
        let next = partner(
            &mut tx,
            RawVals::new().set_cell("name", Cell::Str("Contoh Billing".into())),
        )
        .await;
        let service = super::lines::product(&mut tx, "Installation", "service", "order").await;
        for posted in [false, true] {
            let order = order(&mut tx, &world, RawVals::new())
                .await
                .with_env(env.clone());
            line(&mut tx, &order, 2, "100", &[], of(service)).await;
            act(&mut tx, &order, "action_confirm").await.unwrap();
            let original = bill(&mut tx, &order).await;
            let change = || RawVals::new().set_cell("partner_invoice_id", Cell::Id(next));
            assert!(write(&mut tx, &order, change()).await.is_err());
            if posted {
                act(&mut tx, &original, "action_post").await.unwrap();
                assert!(write(&mut tx, &order, change()).await.is_err());
                let wizard = env
                    .records("account.move.reversal")
                    .unwrap()
                    .create(
                        &mut tx,
                        vec![
                            RawVals::new()
                                .set_cell("move_id", Cell::Id(original.ids()[0]))
                                .set_cell("refund_method", Cell::Str("cancel".into()))
                                .set_cell("reason", Cell::Str("Correct invoice address".into())),
                        ],
                    )
                    .await
                    .unwrap();
                let _: Value = wizard.call(&mut tx, "reverse_moves", ()).await.unwrap();
            } else {
                act(&mut tx, &original, "button_cancel").await.unwrap();
            }
            write(&mut tx, &order, change()).await.unwrap();
            let replacement = bill(&mut tx, &order).await;
            assert_eq!(
                many2one(&mut tx, &replacement, "partner_id").await,
                Some(next)
            );
            assert_eq!(
                many2one(&mut tx, &original, "partner_id").await,
                Some(world.customer)
            );
            act(&mut tx, &replacement, "action_post").await.unwrap();
            nothing_to_bill(&mut tx, &order).await;
        }
        tx.rollback().await.unwrap();
        db.cleanup().await.unwrap();
    });
}
