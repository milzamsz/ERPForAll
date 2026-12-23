// SPDX-License-Identifier: MIT OR Apache-2.0
//! Customer down payments: held as a liability at their own rate until an invoice releases them.

use erp_fields::Date;

use super::*;

#[path = "vendor_advances.rs"]
mod vendor;

const ADVANCE_DAY: (i32, u32, u32) = (2024, 1, 10);
const FINAL_DAY: (i32, u32, u32) = (2024, 2, 10);

fn day((y, m, d): (i32, u32, u32)) -> Date {
    Date::from_ymd(y, m, d).unwrap()
}

fn dec(value: &str) -> Decimal {
    value.parse().unwrap()
}

struct Trade {
    f: Fixture,
    pricelist: i64,
    revenue: i64,
    /// Realised exchange differences, gains and losses.
    exchange: i64,
}

/// A company that sells at 16,000 of its currency per foreign unit in January and 16,500 in
/// February.
async fn trade(tx: &mut Transaction, f: Fixture) -> Trade {
    let company = f.company;
    let home: i64 = tx
        .query(
            "SELECT currency_id::int8 FROM res_company WHERE id = $1",
            &[&company],
        )
        .await
        .unwrap()[0]
        .get(0);
    let foreign: i64 = tx
        .query(
            "SELECT id::int8 FROM res_currency WHERE id <> $1 AND rounding = 0.01 \
             ORDER BY active DESC, id LIMIT 1",
            &[&home],
        )
        .await
        .unwrap()[0]
        .get(0);
    tx.execute(
        "UPDATE res_currency SET active = true WHERE id = $1",
        &[&foreign],
    )
    .await
    .unwrap();
    let spot = xmlid(tx, "base", "rate_type_spot").await;
    for (date, rate) in [
        ((2024, 1, 1), "16000"),
        ((2024, 2, 1), "16500"),
        ((2024, 3, 1), "16300"),
    ] {
        for (currency, value) in [(home, dec(rate)), (foreign, Decimal::ONE)] {
            tx.execute(
                "INSERT INTO res_currency_rate (name, currency_id, company_id, rate, rate_type_id) \
                 VALUES ($1, $2, $3, $4, $5)",
                &[&day(date), &currency, &company, &value, &spot],
            )
            .await
            .unwrap();
        }
    }
    let pricelist = create(
        tx,
        company,
        "product.pricelist",
        RawVals::new()
            .set_cell("name", text("Export"))
            .set_cell("currency_id", Cell::Id(foreign))
            .set_cell("company_id", Cell::Id(company)),
    )
    .await;
    let revenue: i64 = tx
        .query(
            "SELECT default_account_id::int8 FROM account_journal WHERE code = 'ISPS'",
            &[],
        )
        .await
        .unwrap()[0]
        .get(0);
    let exchange = create(
        tx,
        company,
        "account.account",
        RawVals::new()
            .set_cell("code", text("ISP710"))
            .set_cell("name", text("Exchange differences"))
            .set_cell("account_type", text("income_other")),
    )
    .await;
    let journal = create(
        tx,
        company,
        "account.journal",
        RawVals::new()
            .set_cell("name", text("Exchange"))
            .set_cell("code", text("ISPX"))
            .set_cell("type", text("general"))
            .set_cell("company_id", Cell::Id(company)),
    )
    .await;
    env_of(tx, company)
        .records("res.company")
        .unwrap()
        .browse([company])
        .unwrap()
        .write(
            tx,
            RawVals::new()
                .set_cell("currency_exchange_journal_id", Cell::Id(journal))
                .set_cell("income_currency_exchange_account_id", Cell::Id(exchange))
                .set_cell("expense_currency_exchange_account_id", Cell::Id(exchange)),
        )
        .await
        .unwrap();
    Trade {
        f,
        pricelist,
        revenue,
        exchange,
    }
}

/// A confirmed order of one unit per price.
async fn order(tx: &mut Transaction, t: &Trade, foreign: bool, prices: &[&str]) -> Records {
    taxed_order(tx, t, foreign, prices, &[]).await
}

async fn taxed_order(
    tx: &mut Transaction,
    t: &Trade,
    foreign: bool,
    prices: &[&str],
    taxes: &[i64],
) -> Records {
    let lines = prices.iter().map(|price| {
        Command::create(
            RawVals::new()
                .set_cell("product_id", Cell::Id(t.f.desk))
                .set_cell("product_uom_qty", Cell::Decimal(Decimal::ONE))
                .set_cell("price_unit", Cell::Decimal(dec(price)))
                .set_commands("tax_ids", [Command::set(taxes.iter().map(|tax| id(*tax)))]),
        )
    });
    let mut vals = RawVals::new()
        .set_cell("partner_id", Cell::Id(t.f.customer))
        .set_cell("company_id", Cell::Id(t.f.company))
        .set_cell("user_id", Cell::Id(t.f.seller))
        .set_commands("order_line", lines.collect::<Vec<_>>());
    if foreign {
        vals.insert("pricelist_id".into(), Cell::Id(t.pricelist));
    }
    let id = create(tx, t.f.company, "sale.order", vals).await;
    let order = env_of(tx, t.f.company)
        .records("sale.order")
        .unwrap()
        .browse([id])
        .unwrap();
    order
        .call::<(), ()>(tx, "action_confirm", ())
        .await
        .unwrap();
    order
}

/// The draft invoice of the wizard.
async fn invoice(
    tx: &mut Transaction,
    t: &Trade,
    order: &Records,
    method: &str,
    amount: &str,
) -> erp_fields::Result<Records> {
    let field = if method == "fixed" {
        "fixed_amount"
    } else {
        "amount"
    };
    let env = env_of(tx, t.f.company);
    let wizard = env
        .records("sale.advance.payment.inv")?
        .create(
            tx,
            vec![
                RawVals::new()
                    .set_cell("sale_order_id", Cell::Id(order.ids()[0]))
                    .set_cell("advance_payment_method", text(method))
                    .set_cell(field, Cell::Decimal(dec(amount))),
            ],
        )
        .await?;
    let action: Value = tx
        .savepoint(async |tx| wizard.call(tx, "action_create_invoices", ()).await)
        .await?;
    Ok(opened(&env, action, "account.move"))
}

async fn post(
    tx: &mut Transaction,
    invoice: &Records,
    date: (i32, u32, u32),
) -> erp_fields::Result<()> {
    let invoice = invoice.clone();
    tx.savepoint(async |tx| {
        invoice
            .write(
                tx,
                RawVals::new()
                    .set_cell("invoice_date", Cell::Date(day(date)))
                    .set_cell("date", Cell::Date(day(date))),
            )
            .await?;
        invoice.call::<(), ()>(tx, "action_post", ()).await
    })
    .await
}

/// The posted balance of `account`.
async fn balance(tx: &mut Transaction, account: i64) -> Decimal {
    tx.query(
        "SELECT COALESCE(SUM(balance), 0) FROM account_move_line \
         WHERE account_id = $1 AND parent_state = 'posted'",
        &[&account],
    )
    .await
    .unwrap()[0]
        .get::<_, Decimal>(0)
        .normalize()
}

/// Starts a body with its trade on one audited transaction.
fn traded(body: impl AsyncFnOnce(&mut Transaction, &Trade) + Send + 'static) {
    std::thread::Builder::new()
        .stack_size(16 * 1024 * 1024)
        .spawn(move || {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap()
                .block_on(async {
                    let f = setup().await;
                    let installed = f.installed.clone();
                    let mut tx = erp_testkit::begin_audited_fixture(&installed, SUPERUSER_ID)
                        .await
                        .unwrap();
                    let t = trade(&mut tx, f).await;
                    body(&mut tx, &t).await;
                    tx.rollback().await.unwrap();
                });
        })
        .unwrap()
        .join()
        .unwrap();
}

/// An advance account that the company uses for its down payments.
async fn advance_account(tx: &mut Transaction, t: &Trade) -> i64 {
    let id = create(
        tx,
        t.f.company,
        "account.account",
        RawVals::new()
            .set_cell("code", text("ISP230"))
            .set_cell("name", text("Customer advances"))
            .set_cell("account_type", text("liability_current")),
    )
    .await;
    env_of(tx, t.f.company)
        .records("res.company")
        .unwrap()
        .browse([t.f.company])
        .unwrap()
        .write(
            tx,
            RawVals::new().set_cell("customer_advance_account_id", Cell::Id(id)),
        )
        .await
        .unwrap();
    id
}

/// The company value of the receivable of `invoice`.
async fn receivable(tx: &mut Transaction, invoice: &Records) -> Decimal {
    tx.query(
        "SELECT SUM(balance) FROM account_move_line \
         WHERE move_id = $1 AND display_type = 'payment_term'",
        &[&invoice.ids()[0]],
    )
    .await
    .unwrap()[0]
        .get::<_, Decimal>(0)
        .normalize()
}

/// A full credit note, posted on `date`.
async fn credit(tx: &mut Transaction, t: &Trade, invoice: &Records, date: (i32, u32, u32)) {
    let wizard = env_of(tx, t.f.company)
        .records("account.move.reversal")
        .unwrap()
        .create(
            tx,
            vec![
                RawVals::new()
                    .set_cell("move_id", Cell::Id(invoice.ids()[0]))
                    .set_cell("refund_method", text("cancel"))
                    .set_cell("date", Cell::Date(day(date))),
            ],
        )
        .await
        .unwrap();
    let _: Value = wizard.call(tx, "reverse_moves", ()).await.unwrap();
}

/// The table of the RFC: revenue on delivery only, the covered part at the rate of the advance.
#[test]
fn a_foreign_down_payment_is_released_at_its_own_value() {
    traded(async |tx, t| {
        let account = advance_account(tx, t).await;
        let order = order(tx, t, true, &["60", "40"]).await;
        let advance = invoice(tx, t, &order, "fixed", "30").await.unwrap();
        post(tx, &advance, ADVANCE_DAY).await.unwrap();
        assert_eq!(balance(tx, t.revenue).await, Decimal::ZERO, "not delivered");
        assert_eq!(balance(tx, account).await, dec("-480000"));
        let last = invoice(tx, t, &order, "delivered", "0").await.unwrap();
        post(tx, &last, FINAL_DAY).await.unwrap();
        assert_eq!(balance(tx, t.revenue).await, dec("-1635000"));
        assert_eq!(balance(tx, account).await, Decimal::ZERO);
        assert_eq!(receivable(tx, &last).await, dec("1155000"));
        // the credit note gives the advance back at its own value
        credit(tx, t, &last, (2024, 3, 5)).await;
        assert_eq!(balance(tx, account).await, dec("-480000"));
        assert_eq!(
            balance(tx, t.revenue).await,
            dec("-14000"),
            "only the 70 outside the advance follow the rate of the credit note"
        );
        assert_eq!(
            balance(tx, t.exchange).await,
            dec("14000"),
            "and their difference is realised, so nothing is earned on a cancelled sale"
        );
        // and a new invoice releases it again
        let again = invoice(tx, t, &order, "delivered", "0").await.unwrap();
        post(tx, &again, (2024, 3, 6)).await.unwrap();
        assert_eq!(balance(tx, account).await, Decimal::ZERO);
    });
}

#[test]
fn a_down_payment_in_the_company_currency_is_a_liability_until_the_invoice() {
    traded(async |tx, t| {
        let account = advance_account(tx, t).await;
        let order = order(tx, t, false, &["100"]).await;
        let advance = invoice(tx, t, &order, "percentage", "30").await.unwrap();
        post(tx, &advance, ADVANCE_DAY).await.unwrap();
        assert_eq!(balance(tx, t.revenue).await, Decimal::ZERO);
        assert_eq!(balance(tx, account).await, dec("-30"));
        let last = invoice(tx, t, &order, "delivered", "0").await.unwrap();
        post(tx, &last, FINAL_DAY).await.unwrap();
        assert_eq!(balance(tx, t.revenue).await, dec("-100"));
        assert_eq!(balance(tx, account).await, Decimal::ZERO);
        assert_eq!(receivable(tx, &last).await, dec("70"));
    });
}

#[test]
fn several_down_payments_keep_their_own_rates() {
    traded(async |tx, t| {
        let account = advance_account(tx, t).await;
        let order = order(tx, t, true, &["100"]).await;
        for (amount, date) in [("30", ADVANCE_DAY), ("20", (2024, 2, 5))] {
            let advance = invoice(tx, t, &order, "fixed", amount).await.unwrap();
            post(tx, &advance, date).await.unwrap();
        }
        assert_eq!(balance(tx, account).await, dec("-810000"));
        let last = invoice(tx, t, &order, "delivered", "0").await.unwrap();
        post(tx, &last, (2024, 3, 5)).await.unwrap();
        // 30 at 16,000, 20 at 16,500 and 50 at 16,300
        assert_eq!(balance(tx, t.revenue).await, dec("-1625000"));
        assert_eq!(balance(tx, account).await, Decimal::ZERO);
        assert_eq!(receivable(tx, &last).await, dec("815000"));
    });
}

/// A down payment that is paid back leaves at its own value; the rate of the repayment is then a
/// realised difference of the receivable.
#[test]
fn a_down_payment_that_is_paid_back_leaves_at_its_own_value() {
    traded(async |tx, t| {
        let account = advance_account(tx, t).await;
        let order = order(tx, t, true, &["100"]).await;
        let advance = invoice(tx, t, &order, "fixed", "30").await.unwrap();
        post(tx, &advance, ADVANCE_DAY).await.unwrap();
        credit(tx, t, &advance, (2024, 3, 5)).await;
        assert_eq!(balance(tx, account).await, Decimal::ZERO);
        assert_eq!(balance(tx, t.revenue).await, Decimal::ZERO);
        let open: Decimal = tx
            .query(
                "SELECT COALESCE(SUM(l.balance), 0) FROM account_move_line l \
                 JOIN account_account a ON a.id = l.account_id \
                 WHERE a.account_type = 'asset_receivable' AND l.parent_state = 'posted'",
                &[],
            )
            .await
            .unwrap()[0]
            .get(0);
        assert_eq!(open.normalize(), Decimal::ZERO);
    });
}

#[test]
fn a_down_payment_without_its_account_is_refused() {
    traded(async |tx, t| {
        let order = order(tx, t, false, &["100"]).await;
        let refused = invoice(tx, t, &order, "fixed", "30").await.unwrap_err();
        assert!(
            refused.to_string().contains("customer advance account"),
            "{refused}"
        );
        // an ordinary invoice needs no advance account
        let whole = invoice(tx, t, &order, "delivered", "0").await.unwrap();
        post(tx, &whole, FINAL_DAY).await.unwrap();
        assert_eq!(balance(tx, t.revenue).await, dec("-100"));
    });
}

#[test]
fn a_deduction_needs_the_posted_down_payment_and_no_more_than_it() {
    traded(async |tx, t| {
        let account = advance_account(tx, t).await;
        let order = order(tx, t, true, &["100"]).await;
        let advance = invoice(tx, t, &order, "fixed", "30").await.unwrap();
        let last = invoice(tx, t, &order, "delivered", "0").await.unwrap();
        let refused = post(tx, &last, FINAL_DAY).await.unwrap_err();
        assert!(
            refused.to_string().contains("Post the down payment"),
            "{refused}"
        );
        post(tx, &advance, ADVANCE_DAY).await.unwrap();
        let deduction = deduction(tx, &last).await;
        let set = |field: &'static str, value: &str| {
            RawVals::new().set_cell(field, Cell::Decimal(dec(value)))
        };
        deduction.write(tx, set("quantity", "-1.5")).await.unwrap();
        let refused = post(tx, &last, FINAL_DAY).await.unwrap_err();
        assert!(
            refused.to_string().contains("more than is left"),
            "{refused}"
        );
        // another price would hide the rest from the order
        deduction.write(tx, set("quantity", "-1")).await.unwrap();
        deduction.write(tx, set("price_unit", "10")).await.unwrap();
        let refused = post(tx, &last, FINAL_DAY).await.unwrap_err();
        assert!(refused.to_string().contains("exact part"), "{refused}");
        deduction.write(tx, set("price_unit", "30")).await.unwrap();
        // a part of it leaves the rest for the next invoice
        deduction.write(tx, set("quantity", "-0.5")).await.unwrap();
        post(tx, &last, FINAL_DAY).await.unwrap();
        assert_eq!(balance(tx, account).await, dec("-240000"));
        assert_eq!(balance(tx, t.revenue).await, dec("-1642500"));
        // only the rest of the down payment is open: it goes back to the customer
        let rest = invoice(tx, t, &order, "delivered", "0").await.unwrap();
        post(tx, &rest, (2024, 3, 5)).await.unwrap();
        assert_eq!(balance(tx, account).await, Decimal::ZERO);
        assert_eq!(receivable(tx, &rest).await, dec("-240000"));
    });
}

/// The line of `invoice` that takes from a down payment.
async fn deduction(tx: &mut Transaction, invoice: &Records) -> Records {
    for line in invoice
        .related(tx, "invoice_line_ids")
        .await
        .unwrap()
        .iter()
    {
        if matches!(line.cell(tx, "advance_item_id").await.unwrap(), Cell::Id(_)) {
            return line;
        }
    }
    panic!("the invoice deducts no down payment");
}

/// A part that rounds, or another tax, would leave an amount that no quantity can release.
#[test]
fn a_deduction_is_an_exact_part_of_its_down_payment() {
    traded(async |tx, t| {
        let account = advance_account(tx, t).await;
        let kind = create(
            tx,
            t.f.company,
            "account.tax.group",
            RawVals::new()
                .set_cell("name", text("ISP taxes"))
                .set_cell("company_id", Cell::Id(t.f.company)),
        )
        .await;
        let country: i64 = tx
            .query("SELECT min(id)::int8 FROM res_country", &[])
            .await
            .unwrap()[0]
            .get(0);
        let included = create(
            tx,
            t.f.company,
            "account.tax",
            RawVals::new()
                .set_cell("name", text("ISP 10% included"))
                .set_cell("type_tax_use", text("sale"))
                .set_cell("country_id", Cell::Id(country))
                .set_cell("tax_group_id", Cell::Id(kind))
                .set_cell("amount_type", text("percent"))
                .set_cell("amount", Cell::Decimal(Decimal::TEN))
                .set_cell("price_include_override", text("tax_included"))
                .set_cell("company_id", Cell::Id(t.f.company)),
        )
        .await;
        let order = order(tx, t, true, &["100"]).await;
        let advance = invoice(tx, t, &order, "fixed", "30.01").await.unwrap();
        post(tx, &advance, ADVANCE_DAY).await.unwrap();
        let last = invoice(tx, t, &order, "delivered", "0").await.unwrap();
        let line = deduction(tx, &last).await;
        let whole = RawVals::new().set_cell("quantity", Cell::Decimal(-Decimal::ONE));
        line.write(
            tx,
            RawVals::new().set_cell("quantity", Cell::Decimal(dec("-0.5"))),
        )
        .await
        .unwrap();
        let refused = post(tx, &last, FINAL_DAY).await.unwrap_err();
        assert!(refused.to_string().contains("exact part"), "{refused}");
        line.write(
            tx,
            whole.set_commands("tax_ids", [Command::set([id(included)])]),
        )
        .await
        .unwrap();
        let refused = post(tx, &last, FINAL_DAY).await.unwrap_err();
        assert!(refused.to_string().contains("exact part"), "{refused}");
        line.write(
            tx,
            RawVals::new().set_commands("tax_ids", [Command::set([])]),
        )
        .await
        .unwrap();
        post(tx, &last, FINAL_DAY).await.unwrap();
        assert_eq!(balance(tx, account).await, Decimal::ZERO);
    });
}

/// Without its deduction an invoice is at its own rate again.
#[test]
fn removing_the_deduction_returns_the_invoice_to_its_rate() {
    traded(async |tx, t| {
        advance_account(tx, t).await;
        let order = order(tx, t, true, &["100"]).await;
        let advance = invoice(tx, t, &order, "fixed", "30").await.unwrap();
        post(tx, &advance, ADVANCE_DAY).await.unwrap();
        let last = invoice(tx, t, &order, "delivered", "0").await.unwrap();
        last.write(
            tx,
            RawVals::new()
                .set_cell("invoice_date", Cell::Date(day(FINAL_DAY)))
                .set_cell("date", Cell::Date(day(FINAL_DAY))),
        )
        .await
        .unwrap();
        let line = deduction(tx, &last).await.rec_ids()[0];
        last.write(
            tx,
            RawVals::new().set_commands("invoice_line_ids", [Command::delete(line)]),
        )
        .await
        .unwrap();
        post(tx, &last, FINAL_DAY).await.unwrap();
        assert_eq!(balance(tx, t.revenue).await, dec("-1650000"));
        assert_eq!(receivable(tx, &last).await, dec("1650000"));
    });
}

/// The marks decide which rule and rate a line follows, so nobody sets them by hand.
#[test]
fn down_payment_marks_cannot_be_written() {
    traded(async |tx, t| {
        let account = advance_account(tx, t).await;
        let order = order(tx, t, true, &["100"]).await;
        let advance = invoice(tx, t, &order, "fixed", "30").await.unwrap();
        let line = advance.related(tx, "invoice_line_ids").await.unwrap();
        for (field, value) in [
            ("is_advance", Cell::Bool(false)),
            ("advance_item_id", Cell::Id(line.ids()[0])),
            ("revenue_advance", Cell::Bool(true)),
            ("revenue_advance_left", Cell::Decimal(Decimal::ONE)),
        ] {
            let refused = tx
                .savepoint(async |tx| line.write(tx, RawVals::new().set_cell(field, value)).await)
                .await
                .unwrap_err();
            assert_eq!(refused.kind(), ErrorKind::Access, "{field}: {refused}");
        }
        line.write(
            tx,
            RawVals::new().set_cell("account_id", Cell::Id(t.revenue)),
        )
        .await
        .unwrap();
        let refused = post(tx, &advance, ADVANCE_DAY).await.unwrap_err();
        assert!(
            refused.to_string().contains("current liability"),
            "{refused}"
        );
        // nor is the account drained by a line that names no down payment
        let env = env_of(tx, t.f.company);
        let loose = manual_invoice(
            &t.f,
            &env,
            tx,
            RawVals::new().set_cell("company_id", Cell::Id(t.f.company)),
        )
        .await;
        loose
            .write(
                tx,
                RawVals::new().set_commands(
                    "invoice_line_ids",
                    [Command::create(
                        RawVals::new()
                            .set_cell("name", text("Less advance"))
                            .set_cell("account_id", Cell::Id(account))
                            .set_cell("quantity", Cell::Decimal(-Decimal::ONE))
                            .set_cell("price_unit", Cell::Decimal(Decimal::TEN)),
                    )],
                ),
            )
            .await
            .unwrap();
        let refused = post(tx, &loose, FINAL_DAY).await.unwrap_err();
        assert!(refused.to_string().contains("without naming"), "{refused}");
    });
}

/// A credit note that gave a down payment back stays posted while another invoice uses it.
#[test]
fn a_restored_down_payment_is_not_released_twice_by_a_reset() {
    traded(async |tx, t| {
        let account = advance_account(tx, t).await;
        env_of(tx, t.f.company)
            .records("res.company")
            .unwrap()
            .browse([t.f.company])
            .unwrap()
            .write(
                tx,
                RawVals::new().set_cell("allow_posted_reset", Cell::Bool(true)),
            )
            .await
            .unwrap();
        let order = order(tx, t, true, &["100"]).await;
        let advance = invoice(tx, t, &order, "fixed", "30").await.unwrap();
        post(tx, &advance, ADVANCE_DAY).await.unwrap();
        let first = invoice(tx, t, &order, "delivered", "0").await.unwrap();
        post(tx, &first, FINAL_DAY).await.unwrap();
        // a draft credit note that is posted without matching it
        let note: Value = first.call(tx, "action_reverse", ()).await.unwrap();
        let note = opened(&env_of(tx, t.f.company), note, "account.move");
        post(tx, &note, (2024, 2, 12)).await.unwrap();
        assert_eq!(balance(tx, account).await, dec("-480000"));
        let second = invoice(tx, t, &order, "delivered", "0").await.unwrap();
        post(tx, &second, (2024, 2, 13)).await.unwrap();
        assert_eq!(balance(tx, account).await, Decimal::ZERO);
        let refused = tx
            .savepoint(async |tx| note.call::<(), ()>(tx, "button_draft", ()).await)
            .await
            .unwrap_err();
        assert!(refused.to_string().contains("down payment"), "{refused}");
    });
}

/// Puts the down payment `invoice` where an earlier release left it.
async fn before_the_upgrade(tx: &mut Transaction, t: &Trade, invoice: &Records) {
    tx.flush().await.unwrap();
    tx.execute(
        "UPDATE account_move_line SET is_advance = false, account_id = $2 \
         WHERE move_id = $1 AND is_advance",
        &[&invoice.ids()[0], &t.revenue],
    )
    .await
    .unwrap();
    tx.invalidate_model("account.move.line", None)
        .await
        .unwrap();
}

async fn upgrade(tx: &mut Transaction) {
    tx.flush().await.unwrap();
    for statement in
        include_str!("../../../../addons/sale/migrations/1.23/post-flag_revenue_down_payments.sql")
            .split_inclusive(";\n")
    {
        tx.execute(statement, &[]).await.unwrap();
    }
    tx.invalidate_model("account.move.line", None)
        .await
        .unwrap();
}

/// The down payments of the report and what is left of each.
async fn on_revenue(tx: &mut Transaction, t: &Trade) -> Vec<Decimal> {
    let domain = erp_sdk::Domain::from_json(&erp_sdk::serde_json::json!([
        ["revenue_advance", "=", true],
        ["parent_state", "=", "posted"],
        ["revenue_advance_left", "!=", 0]
    ]))
    .unwrap();
    let found = env_of(tx, t.f.company)
        .records("account.move.line")
        .unwrap()
        .search(tx, &domain)
        .await
        .unwrap();
    found
        .cells(tx, "revenue_advance_left")
        .await
        .unwrap()
        .into_iter()
        .map(|cell| match cell {
            Cell::Decimal(value) => value.normalize(),
            other => panic!("{other:?}"),
        })
        .collect()
}

/// Today's behaviour, kept for an order whose down payment is already on revenue.
#[test]
fn an_order_with_its_down_payment_on_revenue_finishes_as_it_began() {
    traded(async |tx, t| {
        let account = advance_account(tx, t).await;
        let order = order(tx, t, true, &["100"]).await;
        let advance = invoice(tx, t, &order, "fixed", "30").await.unwrap();
        post(tx, &advance, ADVANCE_DAY).await.unwrap();
        before_the_upgrade(tx, t, &advance).await;
        for _ in 0..2 {
            upgrade(tx).await;
            assert_eq!(on_revenue(tx, t).await, [dec("30")]);
        }
        // another down payment of the same order stays with the first
        let more = invoice(tx, t, &order, "fixed", "20").await.unwrap();
        post(tx, &more, ADVANCE_DAY).await.unwrap();
        assert_eq!(balance(tx, account).await, Decimal::ZERO);
        assert_eq!(balance(tx, t.revenue).await, dec("-800000"));
        assert_eq!(on_revenue(tx, t).await.len(), 2);
        let last = invoice(tx, t, &order, "delivered", "0").await.unwrap();
        assert_eq!(on_revenue(tx, t).await.len(), 2, "a draft deducts nothing");
        for line in last.related(tx, "invoice_line_ids").await.unwrap().iter() {
            if line.cell(tx, "price_unit").await.unwrap() == Cell::Decimal(dec("30")) {
                line.write(
                    tx,
                    RawVals::new().set_cell("quantity", Cell::Decimal(dec("-0.5"))),
                )
                .await
                .unwrap();
            }
        }
        post(tx, &last, FINAL_DAY).await.unwrap();
        assert_eq!(on_revenue(tx, t).await, [dec("15")]);
        assert_eq!(balance(tx, account).await, Decimal::ZERO);
        // 50 in January, then 100 less 35 at the February rate
        assert_eq!(balance(tx, t.revenue).await, dec("-1872500"));
    });
}

/// A down payment that was still a draft at the upgrade is no revenue yet.
#[test]
fn a_draft_from_before_the_upgrade_is_held_when_it_is_posted() {
    traded(async |tx, t| {
        let account = advance_account(tx, t).await;
        let order = order(tx, t, true, &["100"]).await;
        let advance = invoice(tx, t, &order, "fixed", "30").await.unwrap();
        before_the_upgrade(tx, t, &advance).await;
        let last = invoice(tx, t, &order, "delivered", "0").await.unwrap();
        upgrade(tx).await;
        assert!(on_revenue(tx, t).await.is_empty());
        post(tx, &advance, ADVANCE_DAY).await.unwrap();
        assert_eq!(balance(tx, t.revenue).await, Decimal::ZERO);
        assert_eq!(balance(tx, account).await, dec("-480000"));
        // its deduction was drafted against the revenue account
        post(tx, &last, FINAL_DAY).await.unwrap();
        assert_eq!(balance(tx, account).await, Decimal::ZERO);
        assert_eq!(balance(tx, t.revenue).await, dec("-1635000"));
    });
}

/// Taxes keep the rule of the invoice: the tax of the part already invoiced is taken back at the
/// rate of the last invoice, and the net amounts follow the down payment.
#[test]
fn a_taxed_down_payment_changes_no_tax() {
    traded(async |tx, t| {
        let account = advance_account(tx, t).await;
        let country: i64 = tx
            .query("SELECT min(id)::int8 FROM res_country", &[])
            .await
            .unwrap()[0]
            .get(0);
        let kind = create(
            tx,
            t.f.company,
            "account.tax.group",
            RawVals::new()
                .set_cell("name", text("ISP taxes"))
                .set_cell("company_id", Cell::Id(t.f.company)),
        )
        .await;
        let tax = create(
            tx,
            t.f.company,
            "account.tax",
            RawVals::new()
                .set_cell("name", text("ISP 10%"))
                .set_cell("type_tax_use", text("sale"))
                .set_cell("country_id", Cell::Id(country))
                .set_cell("tax_group_id", Cell::Id(kind))
                .set_cell("amount_type", text("percent"))
                .set_cell("amount", Cell::Decimal(Decimal::TEN))
                .set_cell("company_id", Cell::Id(t.f.company)),
        )
        .await;
        let owed = create(
            tx,
            t.f.company,
            "account.account",
            RawVals::new()
                .set_cell("code", text("ISP240"))
                .set_cell("name", text("Tax payable"))
                .set_cell("account_type", text("liability_current")),
        )
        .await;
        tx.flush().await.unwrap();
        tx.execute(
            "UPDATE account_tax_repartition_line SET account_id = $2 \
             WHERE tax_id = $1 AND repartition_type = 'tax'",
            &[&tax, &owed],
        )
        .await
        .unwrap();
        tx.invalidate_model("account.tax.repartition.line", None)
            .await
            .unwrap();
        let order = taxed_order(tx, t, true, &["100"], &[tax]).await;
        let advance = invoice(tx, t, &order, "fixed", "30").await.unwrap();
        post(tx, &advance, ADVANCE_DAY).await.unwrap();
        assert_eq!(balance(tx, account).await, dec("-480000"));
        let last = invoice(tx, t, &order, "delivered", "0").await.unwrap();
        post(tx, &last, FINAL_DAY).await.unwrap();
        assert_eq!(balance(tx, account).await, Decimal::ZERO);
        let taxes: Vec<Decimal> = tx
            .query(
                "SELECT balance FROM account_move_line WHERE display_type = 'tax' \
                 AND move_id = ANY($1) ORDER BY move_id",
                &[&vec![advance.ids()[0], last.ids()[0]]],
            )
            .await
            .unwrap()
            .iter()
            .map(|row| row.get::<_, Decimal>(0).normalize())
            .collect();
        assert_eq!(taxes, [dec("-48000"), dec("-115500")]);
        assert_eq!(receivable(tx, &last).await, dec("1270500"));
    });
}
