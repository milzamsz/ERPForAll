// SPDX-License-Identifier: MIT OR Apache-2.0
//! Customer down payments: held as a liability at their own rate until an invoice releases them.

use erp_fields::Date;

use super::*;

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
    let lines = prices.iter().map(|price| {
        Command::create(
            RawVals::new()
                .set_cell("product_id", Cell::Id(t.f.desk))
                .set_cell("product_uom_qty", Cell::Decimal(Decimal::ONE))
                .set_cell("price_unit", Cell::Decimal(dec(price)))
                .set_commands("tax_ids", [Command::set([])]),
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
        let deduction = {
            let mut found = None;
            for line in last.related(tx, "invoice_line_ids").await.unwrap().iter() {
                if matches!(line.cell(tx, "advance_item_id").await.unwrap(), Cell::Id(_)) {
                    found = Some(line);
                }
            }
            found.unwrap()
        };
        let price = |value: &str| RawVals::new().set_cell("price_unit", Cell::Decimal(dec(value)));
        deduction.write(tx, price("31")).await.unwrap();
        let refused = post(tx, &last, FINAL_DAY).await.unwrap_err();
        assert!(
            refused.to_string().contains("more than is left"),
            "{refused}"
        );
        // a part of it leaves the rest for the next invoice
        deduction.write(tx, price("10")).await.unwrap();
        post(tx, &last, FINAL_DAY).await.unwrap();
        assert_eq!(balance(tx, account).await, dec("-320000"));
        assert_eq!(balance(tx, t.revenue).await, dec("-1645000"));
    });
}

/// Today's behaviour, kept for an order whose down payment is already on revenue.
#[test]
fn an_order_with_its_down_payment_on_revenue_finishes_as_it_began() {
    traded(async |tx, t| {
        let account = advance_account(tx, t).await;
        let order = order(tx, t, true, &["100"]).await;
        let advance = invoice(tx, t, &order, "fixed", "30").await.unwrap();
        // as an earlier release invoiced it
        tx.flush().await.unwrap();
        tx.execute(
            "UPDATE account_move_line SET is_advance = false, account_id = $2 \
             WHERE move_id = $1 AND is_advance",
            &[&advance.ids()[0], &t.revenue],
        )
        .await
        .unwrap();
        tx.invalidate_model("account.move.line", None)
            .await
            .unwrap();
        post(tx, &advance, ADVANCE_DAY).await.unwrap();
        tx.flush().await.unwrap();
        tx.execute(
            include_str!(
                "../../../../addons/sale/migrations/1.23/post-flag_revenue_down_payments.sql"
            ),
            &[],
        )
        .await
        .unwrap();
        tx.invalidate_model("account.move.line", None)
            .await
            .unwrap();
        let listed = env_of(tx, t.f.company)
            .records("account.move.line")
            .unwrap();
        let domain = erp_sdk::Domain::from_json(&erp_sdk::serde_json::json!([
            ["revenue_advance", "=", true],
            ["parent_state", "=", "posted"],
            ["advance_release_ids", "=", false]
        ]))
        .unwrap();
        assert_eq!(listed.search(tx, &domain).await.unwrap().len(), 1);
        let last = invoice(tx, t, &order, "delivered", "0").await.unwrap();
        post(tx, &last, FINAL_DAY).await.unwrap();
        assert_eq!(balance(tx, account).await, Decimal::ZERO);
        // 480,000 in January, then 100 less 30 at the February rate
        assert_eq!(balance(tx, t.revenue).await, dec("-1635000"));
        assert!(listed.search(tx, &domain).await.unwrap().is_empty());
    });
}
