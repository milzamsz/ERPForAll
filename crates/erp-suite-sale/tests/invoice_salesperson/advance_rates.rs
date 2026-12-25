// SPDX-License-Identifier: MIT OR Apache-2.0
//! The rate of an advance: the revenue or cost it covers takes the value the advance was booked at.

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
    /// Realised exchange gains and losses.
    exchange: [i64; 2],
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
    let mut exchange = [0; 2];
    for (slot, (code, kind)) in exchange
        .iter_mut()
        .zip([("ISP710", "income_other"), ("ISP720", "expense")])
    {
        *slot = create(
            tx,
            company,
            "account.account",
            RawVals::new()
                .set_cell("code", text(code))
                .set_cell("name", text("Exchange differences"))
                .set_cell("account_type", text(kind)),
        )
        .await;
    }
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
                .set_cell("income_currency_exchange_account_id", Cell::Id(exchange[0]))
                .set_cell(
                    "expense_currency_exchange_account_id",
                    Cell::Id(exchange[1]),
                ),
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

/// The realised exchange result; a loss is positive.
async fn realised(tx: &mut Transaction, t: &Trade) -> Decimal {
    balance(tx, t.exchange[0]).await + balance(tx, t.exchange[1]).await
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

/// The account that holds the advances of the company.
async fn holder(tx: &mut Transaction, t: &Trade, field: &str) -> i64 {
    tx.query(
        &format!("SELECT {field}::int8 FROM res_company WHERE id = $1"),
        &[&t.f.company],
    )
    .await
    .unwrap()[0]
        .get(0)
}

/// The company value of the receivable or payable of `invoice`.
async fn settlement(tx: &mut Transaction, invoice: &Records) -> Decimal {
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

/// The table of the RFC: the covered part at the rate of the advance, and nothing as exchange.
#[test]
fn a_foreign_customer_advance_is_released_at_its_own_value() {
    traded(async |tx, t| {
        let account = holder(tx, t, "customer_deposit_account_id").await;
        let order = order(tx, t, true, &["60", "40"]).await;
        let advance = invoice(tx, t, &order, "fixed", "30").await.unwrap();
        post(tx, &advance, ADVANCE_DAY).await.unwrap();
        assert_eq!(balance(tx, account).await, dec("-480000"));
        let last = invoice(tx, t, &order, "delivered", "0").await.unwrap();
        post(tx, &last, FINAL_DAY).await.unwrap();
        let sold: Vec<Decimal> = tx
            .query(
                "SELECT balance FROM account_move_line WHERE move_id = $1 AND account_id = $2 \
                 ORDER BY balance",
                &[&last.ids()[0], &t.revenue],
            )
            .await
            .unwrap()
            .iter()
            .map(|row| row.get::<_, Decimal>(0).normalize())
            .collect();
        assert_eq!(sold, [dec("-981000"), dec("-654000")], "by untaxed amount");
        assert_eq!(balance(tx, account).await, Decimal::ZERO);
        assert_eq!(realised(tx, t).await, Decimal::ZERO);
        assert_eq!(settlement(tx, &last).await, dec("1155000"));
        // the credit note gives the advance back at its own value; only the other 70 follow its rate
        credit(tx, t, &last, (2024, 3, 5)).await;
        assert_eq!(balance(tx, account).await, dec("-480000"));
        assert_eq!(balance(tx, t.revenue).await, dec("-14000"));
        assert_eq!(
            realised(tx, t).await,
            dec("14000"),
            "the difference of the receivable is realised"
        );
        // and a new invoice releases it again
        let again = invoice(tx, t, &order, "delivered", "0").await.unwrap();
        post(tx, &again, (2024, 3, 6)).await.unwrap();
        assert_eq!(balance(tx, account).await, Decimal::ZERO);
    });
}

/// 30 at 16,000 and 30 at 16,500: each deduction releases the average, and the last one the rest.
#[test]
fn several_advances_are_released_at_their_average() {
    traded(async |tx, t| {
        let account = holder(tx, t, "customer_deposit_account_id").await;
        let order = order(tx, t, true, &["100"]).await;
        for date in [ADVANCE_DAY, (2024, 2, 5)] {
            let advance = invoice(tx, t, &order, "fixed", "30").await.unwrap();
            post(tx, &advance, date).await.unwrap();
        }
        assert_eq!(balance(tx, account).await, dec("-975000"));
        let env = env_of(tx, t.f.company);
        let wizard = env
            .records("sale.advance.payment.inv")
            .unwrap()
            .create(
                tx,
                vec![
                    RawVals::new()
                        .set_cell("sale_order_id", Cell::Id(order.ids()[0]))
                        .set_cell("advance_payment_method", text("delivered"))
                        .set_cell("override_deduction", Cell::Bool(true))
                        .set_cell("deduction", Cell::Decimal(dec("30"))),
                ],
            )
            .await
            .unwrap();
        let action: Value = wizard.call(tx, "action_create_invoices", ()).await.unwrap();
        let part = opened(&env, action, "account.move");
        post(tx, &part, (2024, 3, 5)).await.unwrap();
        assert_eq!(balance(tx, account).await, dec("-487500"));
        // 30 at the average of 16,250 and 70 at 16,300
        assert_eq!(balance(tx, t.revenue).await, dec("-1628500"));
        assert_eq!(realised(tx, t).await, Decimal::ZERO);
    });
}

/// An item that was added to the invoice by hand belongs to no order, so no advance covers it.
#[test]
fn an_item_outside_the_order_keeps_the_rate_of_the_invoice() {
    traded(async |tx, t| {
        let order = order(tx, t, true, &["100"]).await;
        let advance = invoice(tx, t, &order, "fixed", "30").await.unwrap();
        post(tx, &advance, ADVANCE_DAY).await.unwrap();
        let last = invoice(tx, t, &order, "delivered", "0").await.unwrap();
        last.write(
            tx,
            RawVals::new().set_commands(
                "invoice_line_ids",
                [Command::create(
                    RawVals::new()
                        .set_cell("name", text("Freight"))
                        .set_cell("account_id", Cell::Id(t.revenue))
                        .set_cell("quantity", Cell::Decimal(Decimal::ONE))
                        .set_cell("price_unit", Cell::Decimal(dec("100"))),
                )],
            ),
        )
        .await
        .unwrap();
        post(tx, &last, FINAL_DAY).await.unwrap();
        let sold: Vec<Decimal> = tx
            .query(
                "SELECT balance FROM account_move_line WHERE move_id = $1 AND account_id = $2 \
                 ORDER BY balance",
                &[&last.ids()[0], &t.revenue],
            )
            .await
            .unwrap()
            .iter()
            .map(|row| row.get::<_, Decimal>(0).normalize())
            .collect();
        assert_eq!(sold, [dec("-1650000"), dec("-1635000")]);
    });
}

/// A draft credit note for one half of `last`.
async fn half(tx: &mut Transaction, t: &Trade, last: &Records) -> Records {
    let env = env_of(tx, t.f.company);
    let wizard = env
        .records("account.move.reversal")
        .unwrap()
        .create(
            tx,
            vec![
                RawVals::new()
                    .set_cell("move_id", Cell::Id(last.ids()[0]))
                    .set_cell("refund_method", text("refund"))
                    .set_cell("date", Cell::Date(day((2024, 3, 5)))),
            ],
        )
        .await
        .unwrap();
    let action: Value = wizard.call(tx, "reverse_moves", ()).await.unwrap();
    let note = opened(&env, action, "account.move");
    let lines = note.related(tx, "invoice_line_ids").await.unwrap();
    for line in lines.iter() {
        let part = match line.cell(tx, "price_total").await.unwrap() {
            Cell::Decimal(total) if total.is_sign_negative() => "-0.5",
            _ => "0.5",
        };
        line.write(
            tx,
            RawVals::new().set_cell("quantity", Cell::Decimal(dec(part))),
        )
        .await
        .unwrap();
    }
    note
}

/// Two credit notes of one half each give the advance back in two halves, one after the other or
/// posted together. The advance is worth an odd cent, which only one of the halves can take.
#[test]
fn partial_credit_notes_restore_the_advance_in_proportion() {
    for together in [false, true] {
        traded(async move |tx, t| {
            let account = holder(tx, t, "customer_deposit_account_id").await;
            let spot = xmlid(tx, "base", "rate_type_spot").await;
            tx.execute(
                "INSERT INTO res_currency_rate (name, currency_id, company_id, rate, rate_type_id) \
                 SELECT $2, currency_id, id, 16000.000333, $3 FROM res_company WHERE id = $1",
                &[&t.f.company, &day((2024, 1, 5)), &spot],
            )
            .await
            .unwrap();
            let order = order(tx, t, true, &["100"]).await;
            let advance = invoice(tx, t, &order, "fixed", "30").await.unwrap();
            post(tx, &advance, ADVANCE_DAY).await.unwrap();
            assert_eq!(balance(tx, account).await, dec("-480000.01"));
            let last = invoice(tx, t, &order, "delivered", "0").await.unwrap();
            post(tx, &last, FINAL_DAY).await.unwrap();
            let first = half(tx, t, &last).await;
            if together {
                let second = half(tx, t, &last).await;
                first
                    .browse([first.ids()[0], second.ids()[0]])
                    .unwrap()
                    .call::<(), ()>(tx, "action_post", ())
                    .await
                    .unwrap();
            } else {
                post(tx, &first, (2024, 3, 5)).await.unwrap();
                assert_eq!(balance(tx, account).await, dec("-240000.01"));
                let second = half(tx, t, &last).await;
                post(tx, &second, (2024, 3, 5)).await.unwrap();
            }
            assert_eq!(balance(tx, account).await, dec("-480000.01"));
        });
    }
}

/// Nothing is delivered for an advance that is paid back, so its difference is realised.
#[test]
fn a_refunded_advance_realises_its_difference() {
    traded(async |tx, t| {
        let account = holder(tx, t, "customer_deposit_account_id").await;
        let order = order(tx, t, true, &["100"]).await;
        let advance = invoice(tx, t, &order, "fixed", "30").await.unwrap();
        post(tx, &advance, ADVANCE_DAY).await.unwrap();
        credit(tx, t, &advance, (2024, 3, 5)).await;
        assert_eq!(balance(tx, account).await, Decimal::ZERO);
        assert_eq!(balance(tx, t.revenue).await, Decimal::ZERO);
    });
}

#[test]
fn an_advance_in_the_company_currency_changes_no_value() {
    traded(async |tx, t| {
        let account = holder(tx, t, "customer_deposit_account_id").await;
        let order = order(tx, t, false, &["100"]).await;
        let advance = invoice(tx, t, &order, "percentage", "30").await.unwrap();
        post(tx, &advance, ADVANCE_DAY).await.unwrap();
        assert_eq!(balance(tx, account).await, dec("-30"));
        let last = invoice(tx, t, &order, "delivered", "0").await.unwrap();
        post(tx, &last, FINAL_DAY).await.unwrap();
        assert_eq!(balance(tx, t.revenue).await, dec("-100"));
        assert_eq!(balance(tx, account).await, Decimal::ZERO);
        assert_eq!(settlement(tx, &last).await, dec("70"));
    });
}

/// A sales tax of 10% on an account of its own.
async fn vat(tx: &mut Transaction, t: &Trade) -> (i64, i64) {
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
    (tax, owed)
}

/// Taxes keep the rule of the invoice: the tax of the part already invoiced is taken back at the
/// rate of the last invoice, and the net amounts follow the down payment.
#[test]
fn a_taxed_down_payment_changes_no_tax() {
    traded(async |tx, t| {
        let account = holder(tx, t, "customer_deposit_account_id").await;
        let (tax, _) = vat(tx, t).await;
        let order = taxed_order(tx, t, true, &["100"], &[tax]).await;
        let advance = invoice(tx, t, &order, "fixed", "33").await.unwrap();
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
        assert_eq!(settlement(tx, &last).await, dec("1270500"));
    });
}

/// The account of the advances may be revalued for other balances. The advance itself is not a
/// balance in money and stays out, before and after a part of it is deducted.
#[test]
fn the_revaluation_leaves_an_advance_out_and_takes_the_rest_of_its_account() {
    traded(async |tx, t| {
        let account = holder(tx, t, "customer_deposit_account_id").await;
        let foreign: i64 = tx
            .query(
                "SELECT currency_id::int8 FROM product_pricelist WHERE id = $1",
                &[&t.pricelist],
            )
            .await
            .unwrap()[0]
            .get(0);
        let mut targets = Vec::new();
        for (code, kind) in [
            ("ISP239", "liability_current"),
            ("ISP119", "asset_current"),
            ("ISP711", "income_other"),
            ("ISP721", "expense"),
        ] {
            targets.push(
                create(
                    tx,
                    t.f.company,
                    "account.account",
                    RawVals::new()
                        .set_cell("code", text(code))
                        .set_cell("name", text(code))
                        .set_cell("account_type", text(kind)),
                )
                .await,
            );
        }
        let env = env_of(tx, t.f.company);
        env.records("account.account")
            .unwrap()
            .browse([account])
            .unwrap()
            .write(
                tx,
                RawVals::new().set_cell("revaluation_account_id", Cell::Id(targets[0])),
            )
            .await
            .unwrap();
        env.records("res.company")
            .unwrap()
            .browse([t.f.company])
            .unwrap()
            .write(
                tx,
                RawVals::new()
                    .set_cell("receivable_revaluation_account_id", Cell::Id(targets[1]))
                    .set_cell("unrealised_exchange_gain_account_id", Cell::Id(targets[2]))
                    .set_cell("unrealised_exchange_loss_account_id", Cell::Id(targets[3])),
            )
            .await
            .unwrap();
        let closing = xmlid(tx, "base", "rate_type_closing").await;
        tx.execute(
            "INSERT INTO res_currency_rate (name, currency_id, company_id, rate, rate_type_id) \
             SELECT $2, c.id, $1, CASE WHEN c.id = $3 THEN 1 ELSE 16400 END, $4 \
             FROM res_currency c WHERE c.id = $3 \
                OR c.id = (SELECT currency_id FROM res_company WHERE id = $1)",
            &[&t.f.company, &day((2024, 1, 31)), &foreign, &closing],
        )
        .await
        .unwrap();
        let order = order(tx, t, true, &["100"]).await;
        let advance = invoice(tx, t, &order, "fixed", "30").await.unwrap();
        post(tx, &advance, ADVANCE_DAY).await.unwrap();
        // an ordinary debt of 50 on the same account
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
                    .set_cell("name", text("Deposit received"))
                    .set_cell("currency_id", Cell::Id(foreign))
                    .set_cell("amount_currency", Cell::Decimal(sign * dec("50")))
                    .set_cell("balance", Cell::Decimal(sign * dec("800000"))),
            )
        };
        let entry = create(
            tx,
            t.f.company,
            "account.move",
            RawVals::new()
                .set_cell("move_type", text("entry"))
                .set_cell("journal_id", Cell::Id(journal))
                .set_cell("date", Cell::Date(day(ADVANCE_DAY)))
                .set_commands(
                    "line_ids",
                    [
                        line(account, -Decimal::ONE),
                        line(t.exchange[0], Decimal::ONE),
                    ],
                ),
        )
        .await;
        env.records("account.move")
            .unwrap()
            .browse([entry])
            .unwrap()
            .call::<(), ()>(tx, "action_post", ())
            .await
            .unwrap();
        let run = create(
            tx,
            t.f.company,
            "account.currency.revaluation",
            RawVals::new()
                .set_cell("company_id", Cell::Id(t.f.company))
                .set_cell("date", Cell::Date(day((2024, 1, 31)))),
        )
        .await;
        env.records("account.currency.revaluation")
            .unwrap()
            .browse([run])
            .unwrap()
            .call::<(), ()>(tx, "action_compute", ())
            .await
            .unwrap();
        tx.flush().await.unwrap();
        let held: Vec<Decimal> = tx
            .query(
                "SELECT foreign_balance FROM account_currency_revaluation_line \
                 WHERE run_id = $1 AND account_id = $2",
                &[&run, &account],
            )
            .await
            .unwrap()
            .iter()
            .map(|row| row.get::<_, Decimal>(0).normalize())
            .collect();
        assert_eq!(held, [dec("-50")], "the debt without the advance of 30");
    });
}

/// The upgrade to Accounting 1.49 stops when an advance was posted before it, and only then.
#[test]
fn the_upgrade_stops_for_an_advance_that_is_already_posted() {
    const STOP: &str = include_str!(
        "../../../../addons/account/migrations/1.49/pre-refuse_posted_order_advances.sql"
    );
    traded(async |tx, t| {
        let order = order(tx, t, true, &["100"]).await;
        let advance = invoice(tx, t, &order, "fixed", "30").await.unwrap();
        tx.flush().await.unwrap();
        tx.execute(STOP, &[]).await.unwrap();
        post(tx, &advance, ADVANCE_DAY).await.unwrap();
        let stopped = tx
            .savepoint(async |tx| tx.execute(STOP, &[]).await)
            .await
            .unwrap_err();
        assert!(format!("{stopped:?}").contains("P0001"), "{stopped:?}");
    });
}

/// Each document takes the tax rate of its own week, and the advance keeps the rate of its own day:
/// the two rules do not touch each other. A credit note gives both back.
#[test]
fn a_tax_with_its_own_rate_does_not_touch_the_rate_of_the_advance() {
    traded(async |tx, t| {
        let account = holder(tx, t, "customer_deposit_account_id").await;
        let (tax, owed) = vat(tx, t).await;
        tx.execute(
            "UPDATE account_tax SET exchange_rate = 'tax' WHERE id = $1",
            &[&tax],
        )
        .await
        .unwrap();
        tx.invalidate_model("account.tax", None).await.unwrap();
        let kind = xmlid(tx, "base", "rate_type_tax").await;
        let foreign: i64 = tx
            .query(
                "SELECT currency_id::int8 FROM product_pricelist WHERE id = $1",
                &[&t.pricelist],
            )
            .await
            .unwrap()[0]
            .get(0);
        let home: i64 = tx
            .query(
                "SELECT currency_id::int8 FROM res_company WHERE id = $1",
                &[&t.f.company],
            )
            .await
            .unwrap()[0]
            .get(0);
        for (date, rate) in [((2024, 1, 8), "15800"), ((2024, 2, 5), "16200")] {
            for (currency, value) in [(home, dec(rate)), (foreign, Decimal::ONE)] {
                tx.execute(
                    "INSERT INTO res_currency_rate \
                         (name, currency_id, company_id, rate, rate_type_id) \
                     VALUES ($1, $2, $3, $4, $5)",
                    &[&day(date), &currency, &t.f.company, &value, &kind],
                )
                .await
                .unwrap();
            }
        }
        let order = taxed_order(tx, t, true, &["100"], &[tax]).await;
        let advance = invoice(tx, t, &order, "fixed", "33").await.unwrap();
        post(tx, &advance, ADVANCE_DAY).await.unwrap();
        assert_eq!(balance(tx, account).await, dec("-480000"));
        assert_eq!(balance(tx, owed).await, dec("-47400"));
        assert_eq!(settlement(tx, &advance).await, dec("528000"));

        let last = invoice(tx, t, &order, "delivered", "0").await.unwrap();
        post(tx, &last, FINAL_DAY).await.unwrap();
        assert_eq!(balance(tx, account).await, Decimal::ZERO);
        assert_eq!(balance(tx, t.revenue).await, dec("-1635000"));
        // tax on the remaining 70 dollars only, at the rate of February
        assert_eq!(balance(tx, owed).await, dec("-160800"));
        assert_eq!(settlement(tx, &last).await, dec("1270500"));
        assert_eq!(realised(tx, t).await, dec("-2700"));

        credit(tx, t, &last, (2024, 3, 10)).await;
        assert_eq!(balance(tx, owed).await, dec("-47400"));
        assert_eq!(balance(tx, account).await, dec("-480000"));
    });
}
