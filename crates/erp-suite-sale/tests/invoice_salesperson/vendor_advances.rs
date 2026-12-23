// SPDX-License-Identifier: MIT OR Apache-2.0
//! Down payments to vendors: a prepayment at its own rate until the final bill releases it, and the
//! rate of a payment that came before its document.

use super::*;

struct Purchase {
    prepaid: i64,
    expense: i64,
    payable: i64,
    foreign: i64,
}

async fn purchase(tx: &mut Transaction, t: &Trade) -> Purchase {
    let account = |code: &'static str| {
        (
            "SELECT id::int8 FROM account_account WHERE name->>'en_US' = $1",
            code,
        )
    };
    let mut known = Vec::new();
    for (sql, code) in [account("ISP600"), account("ISP211")] {
        known.push(tx.query(sql, &[&code]).await.unwrap()[0].get::<_, i64>(0));
    }
    let prepaid = create(
        tx,
        t.f.company,
        "account.account",
        RawVals::new()
            .set_cell("code", text("ISP140"))
            .set_cell("name", text("Vendor advances"))
            .set_cell("account_type", text("asset_prepayments")),
    )
    .await;
    set_account(tx, t, "vendor_advance_account_id", prepaid)
        .await
        .unwrap();
    let foreign: i64 = tx
        .query(
            "SELECT currency_id::int8 FROM product_pricelist WHERE id = $1",
            &[&t.pricelist],
        )
        .await
        .unwrap()[0]
        .get(0);
    Purchase {
        prepaid,
        expense: known[0],
        payable: known[1],
        foreign,
    }
}

async fn set_account(
    tx: &mut Transaction,
    t: &Trade,
    field: &'static str,
    account: i64,
) -> erp_fields::Result<()> {
    env_of(tx, t.f.company)
        .records("res.company")?
        .browse([t.f.company])?
        .write(tx, RawVals::new().set_cell(field, Cell::Id(account)))
        .await
}

/// A confirmed order for services, one unit per price.
async fn bought(
    tx: &mut Transaction,
    t: &Trade,
    p: &Purchase,
    foreign: bool,
    prices: &[&str],
    product: i64,
) -> Records {
    let lines = prices.iter().map(|price| {
        Command::create(
            RawVals::new()
                .set_cell("product_id", Cell::Id(product))
                .set_cell("name", text("Maintenance"))
                .set_cell("product_qty", Cell::Decimal(Decimal::ONE))
                .set_cell("price_unit", Cell::Decimal(dec(price)))
                .set_commands("tax_ids", [Command::set([])]),
        )
    });
    let mut vals = RawVals::new()
        .set_cell("partner_id", Cell::Id(t.f.vendor))
        .set_cell("company_id", Cell::Id(t.f.company))
        .set_commands("order_line", lines.collect::<Vec<_>>());
    if foreign {
        vals.insert("currency_id".into(), Cell::Id(p.foreign));
    }
    let id = create(tx, t.f.company, "purchase.order", vals).await;
    let order = env_of(tx, t.f.company)
        .records("purchase.order")
        .unwrap()
        .browse([id])
        .unwrap();
    order
        .call::<(), ()>(tx, "button_confirm", ())
        .await
        .unwrap();
    order
}

/// The draft down payment bill of `amount` before tax.
async fn advance(
    tx: &mut Transaction,
    t: &Trade,
    order: &Records,
    amount: &str,
    payment: Option<i64>,
) -> erp_fields::Result<Records> {
    let env = env_of(tx, t.f.company);
    let mut vals = RawVals::new()
        .set_cell("purchase_order_id", Cell::Id(order.ids()[0]))
        .set_cell("method", text("fixed"))
        .set_cell("fixed_amount", Cell::Decimal(dec(amount)));
    if let Some(payment) = payment {
        vals.insert("payment_item_id".into(), Cell::Id(payment));
    }
    let wizard = env
        .records("purchase.advance.payment.bill")?
        .create(tx, vec![vals])
        .await?;
    let action: Value = tx
        .savepoint(async |tx| wizard.call(tx, "action_create_bill", ()).await)
        .await?;
    Ok(opened(&env, action, "account.move"))
}

/// The draft bill of what is left of the order.
async fn bill(tx: &mut Transaction, t: &Trade, order: &Records) -> erp_fields::Result<Records> {
    let order = order.clone();
    let action: Value = tx
        .savepoint(async |tx| order.call(tx, "action_bill_remaining", ()).await)
        .await?;
    Ok(opened(&env_of(tx, t.f.company), action, "account.move"))
}

/// The item on `account` of a posted payment of `amount` at `value`.
async fn payment(
    tx: &mut Transaction,
    t: &Trade,
    (partner, account, currency): (i64, i64, i64),
    amount: &str,
    value: &str,
) -> i64 {
    let journal: i64 = tx
        .query(
            "SELECT id::int8 FROM account_journal WHERE code = 'ISPX'",
            &[],
        )
        .await
        .unwrap()[0]
        .get(0);
    let line = |on: i64, sign: Decimal| {
        Command::create(
            RawVals::new()
                .set_cell("account_id", Cell::Id(on))
                .set_cell("partner_id", Cell::Id(partner))
                .set_cell("currency_id", Cell::Id(currency))
                .set_cell("amount_currency", Cell::Decimal(sign * dec(amount)))
                .set_cell("balance", Cell::Decimal(sign * dec(value))),
        )
    };
    let entry = create(
        tx,
        t.f.company,
        "account.move",
        RawVals::new()
            .set_cell("move_type", text("entry"))
            .set_cell("journal_id", Cell::Id(journal))
            .set_cell("partner_id", Cell::Id(partner))
            .set_cell("date", Cell::Date(day(ADVANCE_DAY)))
            .set_commands(
                "line_ids",
                [line(account, Decimal::ONE), line(t.exchange, -Decimal::ONE)],
            ),
    )
    .await;
    let entry = env_of(tx, t.f.company)
        .records("account.move")
        .unwrap()
        .browse([entry])
        .unwrap();
    entry.call::<(), ()>(tx, "action_post", ()).await.unwrap();
    let (kind, side) = if dec(amount).is_sign_negative() {
        ("inbound", "customer")
    } else {
        ("outbound", "supplier")
    };
    tx.execute(
        "WITH made AS (INSERT INTO account_payment (date, journal_id, company_id, state, \
             payment_type, partner_type, currency_id, amount) \
             VALUES ($1, $2, $3, 'paid', $7, $8, $4, $5) RETURNING id) \
         UPDATE account_move m SET origin_payment_id = made.id FROM made WHERE m.id = $6",
        &[
            &day(ADVANCE_DAY),
            &journal,
            &t.f.company,
            &currency,
            &dec(amount).abs(),
            &entry.ids()[0],
            &kind,
            &side,
        ],
    )
    .await
    .unwrap();
    tx.invalidate_model("account.move", None).await.unwrap();
    tx.query(
        "SELECT id::int8 FROM account_move_line WHERE move_id = $1 AND account_id = $2",
        &[&entry.ids()[0], &account],
    )
    .await
    .unwrap()[0]
        .get(0)
}

/// The table of the RFC: the covered part of the cost at the rate of the advance, no exchange
/// result, and the order as it was.
#[test]
fn a_foreign_vendor_advance_is_released_at_its_own_value() {
    traded(async |tx, t| {
        let p = purchase(tx, t).await;
        let order = bought(tx, t, &p, true, &["60", "40"], t.f.service).await;
        let total = order.cell(tx, "amount_total").await.unwrap();
        let paid = advance(tx, t, &order, "30", None).await.unwrap();
        assert!(
            bill(tx, t, &order).await.is_err(),
            "its down payment is a draft"
        );
        post(tx, &paid, ADVANCE_DAY).await.unwrap();
        assert_eq!(balance(tx, p.prepaid).await, dec("480000"));
        assert_eq!(balance(tx, p.expense).await, Decimal::ZERO);
        assert_eq!(receivable(tx, &paid).await, dec("-480000"));
        assert_eq!(order.cell(tx, "amount_total").await.unwrap(), total);
        assert_eq!(
            order.cell(tx, "invoice_status").await.unwrap(),
            text("to invoice")
        );
        assert_eq!(order.cell(tx, "invoice_count").await.unwrap(), Cell::Int(1));
        let last = bill(tx, t, &order).await.unwrap();
        post(tx, &last, FINAL_DAY).await.unwrap();
        assert_eq!(balance(tx, p.expense).await, dec("1635000"));
        assert_eq!(balance(tx, p.prepaid).await, Decimal::ZERO);
        assert_eq!(receivable(tx, &last).await, dec("-1155000"));
        assert_eq!(balance(tx, t.exchange).await, Decimal::ZERO);
        assert_eq!(
            order.cell(tx, "invoice_status").await.unwrap(),
            text("invoiced")
        );
        // the credit note gives the advance back at its own value
        credit(tx, t, &last, (2024, 3, 5)).await;
        assert_eq!(balance(tx, p.prepaid).await, dec("480000"));
    });
}

#[test]
fn several_vendor_advances_keep_their_own_rates() {
    traded(async |tx, t| {
        let p = purchase(tx, t).await;
        let order = bought(tx, t, &p, true, &["100"], t.f.service).await;
        for (amount, date) in [("30", ADVANCE_DAY), ("33.33", (2024, 2, 5))] {
            let paid = advance(tx, t, &order, amount, None).await.unwrap();
            post(tx, &paid, date).await.unwrap();
        }
        let first = bill(tx, t, &order).await.unwrap();
        let deducted: Vec<Decimal> = tx
            .query(
                "SELECT quantity FROM account_move_line WHERE move_id = $1 \
                   AND advance_item_id IS NOT NULL ORDER BY id",
                &[&first.ids()[0]],
            )
            .await
            .unwrap()
            .iter()
            .map(|row| row.get::<_, Decimal>(0).normalize())
            .collect();
        assert_eq!(deducted, [dec("-30"), dec("-33.33")]);
        post(tx, &first, (2024, 3, 5)).await.unwrap();
        // 30 at 16,000, 33.33 at 16,500 and 36.67 at 16,300
        assert_eq!(balance(tx, p.expense).await, dec("1627666"));
        assert_eq!(balance(tx, p.prepaid).await, Decimal::ZERO);
    });
}

/// Paid at 16,000, documented at 16,500: the advance keeps the value of the payment.
#[test]
fn a_payment_before_the_document_gives_the_advance_its_value() {
    traded(async |tx, t| {
        let p = purchase(tx, t).await;
        let order = bought(tx, t, &p, true, &["100"], t.f.service).await;
        let small = payment(tx, t, (t.f.vendor, p.payable, p.foreign), "10", "160000").await;
        let refused = advance(tx, t, &order, "30", Some(small)).await.unwrap_err();
        assert!(refused.to_string().contains("smaller"), "{refused}");
        let item = payment(tx, t, (t.f.vendor, p.payable, p.foreign), "30", "480000").await;
        let before = balance(tx, t.exchange).await;
        let paid = advance(tx, t, &order, "30", Some(item)).await.unwrap();
        post(tx, &paid, FINAL_DAY).await.unwrap();
        assert_eq!(balance(tx, p.prepaid).await, dec("480000"));
        assert_eq!(balance(tx, t.exchange).await, before, "no exchange result");
        assert_eq!(
            paid.cell(tx, "payment_state").await.unwrap(),
            text("paid"),
            "posting matched the payment"
        );
        let again = advance(tx, t, &order, "30", Some(item)).await.unwrap_err();
        assert!(again.to_string().contains("open payment"), "{again}");
        let last = bill(tx, t, &order).await.unwrap();
        post(tx, &last, (2024, 2, 12)).await.unwrap();
        assert_eq!(balance(tx, p.expense).await, dec("1635000"));
        assert_eq!(balance(tx, p.prepaid).await, Decimal::ZERO);
    });
}

#[test]
fn a_vendor_advance_that_does_not_fit_is_refused() {
    traded(async |tx, t| {
        let p = purchase(tx, t).await;
        let order = bought(tx, t, &p, false, &["100"], t.f.service).await;
        let refused = advance(tx, t, &order, "100.01", None).await.unwrap_err();
        assert!(refused.to_string().contains("100.00"), "{refused}");
        let home: i64 = tx
            .query(
                "SELECT currency_id::int8 FROM res_company WHERE id = $1",
                &[&t.f.company],
            )
            .await
            .unwrap()[0]
            .get(0);
        let small = payment(tx, t, (t.f.vendor, p.payable, home), "10", "10").await;
        let refused = advance(tx, t, &order, "30", Some(small)).await.unwrap_err();
        assert!(refused.to_string().contains("smaller"), "{refused}");
        let paid = advance(tx, t, &order, "30", None).await.unwrap();
        post(tx, &paid, ADVANCE_DAY).await.unwrap();
        let refused = advance(tx, t, &order, "70.01", None).await.unwrap_err();
        assert!(refused.to_string().contains("70.00"), "{refused}");
        // an open advance holds its order; one that was paid back does not
        let cancel = order.clone();
        let refused = tx
            .savepoint(async |tx| cancel.call::<(), ()>(tx, "button_cancel", ()).await)
            .await
            .unwrap_err();
        assert!(refused.to_string().contains("posted"), "{refused}");
        credit(tx, t, &paid, FINAL_DAY).await;
        assert_eq!(balance(tx, p.prepaid).await, Decimal::ZERO);
        order.call::<(), ()>(tx, "button_cancel", ()).await.unwrap();

        // stocked goods wait for their own rules
        tx.execute(
            "UPDATE product_template SET is_storable = true WHERE id = ( \
                 SELECT product_tmpl_id FROM product_product WHERE id = $1)",
            &[&t.f.desk],
        )
        .await
        .unwrap();
        tx.invalidate_model("product.template", None).await.unwrap();
        let stocked = bought(tx, t, &p, false, &["100"], t.f.desk).await;
        let refused = advance(tx, t, &stocked, "30", None).await.unwrap_err();
        assert!(refused.to_string().contains("stocked"), "{refused}");

        // a line on the account that names no down payment, and the wrong kind of account
        let other = bought(tx, t, &p, false, &["100"], t.f.service).await;
        let manual = bill(tx, t, &other).await.unwrap();
        manual
            .write(
                tx,
                RawVals::new().set_commands(
                    "invoice_line_ids",
                    [Command::create(
                        RawVals::new()
                            .set_cell("name", text("By hand"))
                            .set_cell("account_id", Cell::Id(p.prepaid))
                            .set_cell("quantity", Cell::Decimal(-Decimal::ONE))
                            .set_cell("price_unit", Cell::Decimal(dec("30"))),
                    )],
                ),
            )
            .await
            .unwrap();
        let refused = post(tx, &manual, FINAL_DAY).await.unwrap_err();
        assert!(refused.to_string().contains("without naming"), "{refused}");
        set_account(tx, t, "vendor_advance_account_id", p.expense)
            .await
            .unwrap();
        let third = bought(tx, t, &p, false, &["100"], t.f.service).await;
        let refused = advance(tx, t, &third, "30", None).await.unwrap_err();
        assert!(refused.to_string().contains("prepayments"), "{refused}");
    });
}

/// The customer side of the same rule: money received at 16,000, invoiced at 16,500.
#[test]
fn a_receipt_before_the_invoice_gives_the_customer_advance_its_value() {
    traded(async |tx, t| {
        let account = advance_account(tx, t).await;
        let p = purchase(tx, t).await;
        let order = order(tx, t, true, &["100"]).await;
        let receivable: i64 = tx
            .query(
                "SELECT id::int8 FROM account_account WHERE name->>'en_US' = 'ISP121'",
                &[],
            )
            .await
            .unwrap()[0]
            .get(0);
        let paid_by = (t.f.customer, receivable, p.foreign);
        let item = payment(tx, t, paid_by, "-30", "-480000").await;
        let env = env_of(tx, t.f.company);
        let wizard = env
            .records("sale.advance.payment.inv")
            .unwrap()
            .create(
                tx,
                vec![
                    RawVals::new()
                        .set_cell("sale_order_id", Cell::Id(order.ids()[0]))
                        .set_cell("advance_payment_method", text("fixed"))
                        .set_cell("fixed_amount", Cell::Decimal(dec("30")))
                        .set_cell("payment_item_id", Cell::Id(item)),
                ],
            )
            .await
            .unwrap();
        let action: Value = wizard.call(tx, "action_create_invoices", ()).await.unwrap();
        let paid = opened(&env, action, "account.move");
        post(tx, &paid, FINAL_DAY).await.unwrap();
        assert_eq!(balance(tx, account).await, dec("-480000"));
        assert_eq!(paid.cell(tx, "payment_state").await.unwrap(), text("paid"));
    });
}

/// A 10% purchase tax added to the price or included in it, with or without an account of its own.
async fn tax(tx: &mut Transaction, t: &Trade, name: &str, own: Option<i64>, included: bool) -> i64 {
    let kind = create(
        tx,
        t.f.company,
        "account.tax.group",
        RawVals::new()
            .set_cell("name", text(name))
            .set_cell("company_id", Cell::Id(t.f.company)),
    )
    .await;
    let country: i64 = tx
        .query("SELECT min(id)::int8 FROM res_country", &[])
        .await
        .unwrap()[0]
        .get(0);
    let mut vals = RawVals::new()
        .set_cell("name", text(name))
        .set_cell("type_tax_use", text("purchase"))
        .set_cell("country_id", Cell::Id(country))
        .set_cell("tax_group_id", Cell::Id(kind))
        .set_cell("amount_type", text("percent"))
        .set_cell("amount", Cell::Decimal(Decimal::TEN))
        .set_cell("company_id", Cell::Id(t.f.company));
    if included {
        vals.insert("price_include_override".into(), text("tax_included"));
    }
    let tax = create(tx, t.f.company, "account.tax", vals).await;
    if let Some(own) = own {
        tx.flush().await.unwrap();
        tx.execute(
            "UPDATE account_tax_repartition_line SET account_id = $2 \
             WHERE tax_id = $1 AND repartition_type = 'tax'",
            &[&tax, &own],
        )
        .await
        .unwrap();
        tx.invalidate_model("account.tax.repartition.line", None)
            .await
            .unwrap();
    }
    tax
}

#[test]
fn a_taxed_vendor_advance_leaves_nothing_behind() {
    traded(async |tx, t| {
        let p = purchase(tx, t).await;
        let input = create(
            tx,
            t.f.company,
            "account.account",
            RawVals::new()
                .set_cell("code", text("ISP150"))
                .set_cell("name", text("Input tax"))
                .set_cell("account_type", text("asset_current")),
        )
        .await;
        let good = tax(tx, t, "ISP purchase 10%", Some(input), false).await;
        let bare = tax(tx, t, "ISP purchase 10% bare", None, false).await;
        let within = tax(tx, t, "ISP purchase 10% within", Some(input), true).await;
        let mut order = Vec::new();
        for kind in [good, bare, within] {
            let one = bought(tx, t, &p, true, &["100"], t.f.service).await;
            // the tax of the order line, as an approved order holds it
            tx.execute(
                "INSERT INTO account_tax_purchase_order_line_rel \
                     (purchase_order_line_id, account_tax_id) \
                 SELECT id, $2 FROM purchase_order_line WHERE order_id = $1",
                &[&one.ids()[0], &kind],
            )
            .await
            .unwrap();
            tx.invalidate_model("purchase.order.line", None)
                .await
                .unwrap();
            order.push(one);
        }
        // paid 33 with tax at 16,000 before the document at 16,500
        let item = payment(tx, t, (t.f.vendor, p.payable, p.foreign), "33", "528000").await;
        let before = balance(tx, t.exchange).await;
        let paid = advance(tx, t, &order[0], "30", Some(item)).await.unwrap();
        post(tx, &paid, FINAL_DAY).await.unwrap();
        assert_eq!(balance(tx, p.prepaid).await, dec("480000"));
        assert_eq!(balance(tx, input).await, dec("49500"), "3 at 16,500");
        assert_eq!(
            balance(tx, t.exchange).await - before,
            dec("-1500"),
            "only the tax, which keeps the rate of its document"
        );
        let last = bill(tx, t, &order[0]).await.unwrap();
        post(tx, &last, (2024, 3, 5)).await.unwrap();
        assert_eq!(balance(tx, p.prepaid).await, Decimal::ZERO);
        // 30 at 16,000 and 70 at 16,300
        assert_eq!(balance(tx, p.expense).await, dec("1621000"));

        let paid = advance(tx, t, &order[1], "30", None).await.unwrap();
        let refused = post(tx, &paid, ADVANCE_DAY).await.unwrap_err();
        assert!(
            refused.to_string().contains("account of its own"),
            "{refused}"
        );
        let refused = advance(tx, t, &order[2], "30", None).await.unwrap_err();
        assert!(refused.to_string().contains("included"), "{refused}");
    });
}

/// What the form checked is checked again at posting, and drafts free nothing.
#[test]
fn an_edited_vendor_advance_cannot_pass_its_order() {
    traded(async |tx, t| {
        let p = purchase(tx, t).await;
        let order = bought(tx, t, &p, true, &["100"], t.f.service).await;
        let edit = async |tx: &mut Transaction, bill: &Records, vals: RawVals| {
            let line = bill.related(tx, "invoice_line_ids").await.unwrap();
            line.write(tx, vals).await.unwrap();
        };
        let paid = advance(tx, t, &order, "30", None).await.unwrap();
        for (vals, reason) in [
            (
                RawVals::new().set_cell("quantity", Cell::Decimal(dec("150"))),
                "not billed yet",
            ),
            (
                RawVals::new()
                    .set_cell("quantity", Cell::Decimal(dec("30")))
                    .set_cell("price_unit", Cell::Decimal(dec("5"))),
                "price of 1",
            ),
            (
                RawVals::new()
                    .set_cell("price_unit", Cell::Decimal(Decimal::ONE))
                    .set_cell("discount", Cell::Decimal(Decimal::TEN)),
                "without a discount",
            ),
        ] {
            edit(tx, &paid, vals).await;
            let refused = post(tx, &paid, ADVANCE_DAY).await.unwrap_err();
            assert!(refused.to_string().contains(reason), "{refused}");
        }
        edit(
            tx,
            &paid,
            RawVals::new()
                .set_cell("quantity", Cell::Decimal(dec("100")))
                .set_cell("discount", Cell::Decimal(Decimal::ZERO)),
        )
        .await;
        post(tx, &paid, ADVANCE_DAY).await.unwrap();
        // the order cannot shrink below its advance, and a draft refund frees no room
        let lines = order.related(tx, "order_line").await.unwrap();
        let refused = tx
            .savepoint(async |tx| {
                lines
                    .write(
                        tx,
                        RawVals::new().set_cell("price_unit", Cell::Decimal(dec("90"))),
                    )
                    .await
            })
            .await
            .unwrap_err();
        assert!(refused.to_string().contains("not billed yet"), "{refused}");
        let wizard = env_of(tx, t.f.company)
            .records("account.move.reversal")
            .unwrap()
            .create(
                tx,
                vec![
                    RawVals::new()
                        .set_cell("move_id", Cell::Id(paid.ids()[0]))
                        .set_cell("refund_method", text("refund"))
                        .set_cell("date", Cell::Date(day(FINAL_DAY))),
                ],
            )
            .await
            .unwrap();
        let _: Value = wizard.call(tx, "reverse_moves", ()).await.unwrap();
        assert!(advance(tx, t, &order, "1", None).await.is_err());
        // and a bill does not deduct what that draft gives back
        let last = bill(tx, t, &order).await.unwrap();
        let deducted: i64 = tx
            .query(
                "SELECT count(*)::int8 FROM account_move_line \
                 WHERE move_id = $1 AND advance_item_id IS NOT NULL",
                &[&last.ids()[0]],
            )
            .await
            .unwrap()[0]
            .get(0);
        assert_eq!(deducted, 0);
    });
}

/// One payment of 100 cannot give its rate to two documents of 60.
#[test]
fn a_payment_is_used_once() {
    traded(async |tx, t| {
        let p = purchase(tx, t).await;
        let item = payment(tx, t, (t.f.vendor, p.payable, p.foreign), "100", "1600000").await;
        let mut paid = Vec::new();
        for _ in 0..2 {
            let order = bought(tx, t, &p, true, &["100"], t.f.service).await;
            paid.push(advance(tx, t, &order, "60", Some(item)).await.unwrap());
        }
        let both = paid[0]
            .browse([paid[0].ids()[0], paid[1].ids()[0]])
            .unwrap();
        for document in &paid {
            document
                .write(
                    tx,
                    RawVals::new()
                        .set_cell("invoice_date", Cell::Date(day(FINAL_DAY)))
                        .set_cell("date", Cell::Date(day(FINAL_DAY))),
                )
                .await
                .unwrap();
        }
        let refused = tx
            .savepoint(async |tx| both.call::<(), ()>(tx, "action_post", ()).await)
            .await
            .unwrap_err();
        assert!(refused.to_string().contains("smaller"), "{refused}");
        post(tx, &paid[0], FINAL_DAY).await.unwrap();
        let refused = post(tx, &paid[1], FINAL_DAY).await.unwrap_err();
        assert!(refused.to_string().contains("smaller"), "{refused}");
        // a payment made after the document has no rate to give
        let order = bought(tx, t, &p, true, &["100"], t.f.service).await;
        let early = advance(tx, t, &order, "40", Some(item)).await.unwrap();
        let refused = post(tx, &early, (2024, 1, 5)).await.unwrap_err();
        assert!(refused.to_string().contains("later than"), "{refused}");
        post(tx, &early, FINAL_DAY).await.unwrap();
    });
}

/// Another prepayments account would keep the advance out of the deduction.
#[test]
fn a_vendor_advance_keeps_the_account_of_the_company() {
    traded(async |tx, t| {
        let p = purchase(tx, t).await;
        let order = bought(tx, t, &p, false, &["100"], t.f.service).await;
        let other = create(
            tx,
            t.f.company,
            "account.account",
            RawVals::new()
                .set_cell("code", text("ISP141"))
                .set_cell("name", text("Other prepayments"))
                .set_cell("account_type", text("asset_prepayments")),
        )
        .await;
        let paid = advance(tx, t, &order, "30", None).await.unwrap();
        paid.related(tx, "invoice_line_ids")
            .await
            .unwrap()
            .write(tx, RawVals::new().set_cell("account_id", Cell::Id(other)))
            .await
            .unwrap();
        let refused = post(tx, &paid, ADVANCE_DAY).await.unwrap_err();
        assert!(
            refused.to_string().contains("vendor advance account"),
            "{refused}"
        );
    });
}

/// Only a user who may create vendor bills makes a down payment.
#[test]
fn a_buyer_without_accounting_makes_no_vendor_advance() {
    run(async {
        let f = setup().await;
        let mut tx = erp_testkit::begin_audited_fixture(&f.installed, SUPERUSER_ID)
            .await
            .unwrap();
        let internal = xmlid(&mut tx, "base", "group_user").await;
        let buying = xmlid(&mut tx, "purchase", "group_purchase_user").await;
        let buyer = user(&mut tx, f.company, "advance-buyer", &[internal, buying]).await;
        tx.commit().await.unwrap();
        let secured = policy_orm(&f.db, &f.installed).await;
        let mut tx = secured.begin(UserId::new(buyer).unwrap()).await.unwrap();
        let refused = env_of(&tx, f.company)
            .records("purchase.advance.payment.bill")
            .unwrap()
            .create(
                &mut tx,
                vec![RawVals::new().set_cell("method", text("fixed"))],
            )
            .await
            .unwrap_err();
        assert_eq!(refused.kind(), ErrorKind::Access, "{refused}");
        tx.rollback().await.unwrap();
    });
}

/// A final bill that bills the whole order has to take the whole down payment.
#[test]
fn a_lowered_deduction_cannot_strand_a_vendor_advance() {
    traded(async |tx, t| {
        let p = purchase(tx, t).await;
        let order = bought(tx, t, &p, true, &["100"], t.f.service).await;
        let paid = advance(tx, t, &order, "60", None).await.unwrap();
        post(tx, &paid, ADVANCE_DAY).await.unwrap();
        let last = bill(tx, t, &order).await.unwrap();
        let line = deduction(tx, &last).await;
        let part =
            |quantity: &str| RawVals::new().set_cell("quantity", Cell::Decimal(dec(quantity)));
        line.write(tx, part("-30")).await.unwrap();
        let refused = post(tx, &last, FINAL_DAY).await.unwrap_err();
        assert!(refused.to_string().contains("not billed yet"), "{refused}");
        line.write(tx, part("-60")).await.unwrap();
        post(tx, &last, FINAL_DAY).await.unwrap();
        assert_eq!(balance(tx, p.prepaid).await, Decimal::ZERO);
    });
}

/// Paid in advance as a whole: the final bill has nothing left to pay.
#[test]
fn a_whole_order_can_be_paid_in_advance() {
    traded(async |tx, t| {
        let p = purchase(tx, t).await;
        let order = bought(tx, t, &p, true, &["100"], t.f.service).await;
        let paid = advance(tx, t, &order, "100", None).await.unwrap();
        post(tx, &paid, ADVANCE_DAY).await.unwrap();
        let last = bill(tx, t, &order).await.unwrap();
        post(tx, &last, FINAL_DAY).await.unwrap();
        assert_eq!(balance(tx, p.expense).await, dec("1600000"));
        assert_eq!(balance(tx, p.prepaid).await, Decimal::ZERO);
        assert_eq!(last.cell(tx, "payment_state").await.unwrap(), text("paid"));
        credit(tx, t, &last, (2024, 3, 5)).await;
        assert_eq!(balance(tx, p.prepaid).await, dec("1600000"));
    });
}
