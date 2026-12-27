// SPDX-License-Identifier: MIT OR Apache-2.0
//! Period-end revaluation: open foreign balances are restated at the closing rate on the period
//! end and the entry is reversed on the next day.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "tests"
)]

use erp_addon_account::locking::{LockField, LockPatch, change_lock_dates};
use erp_addon_account::reconcile::reconcile_lines;
use erp_sdk::prelude::*;
use erp_sdk::{BeginOptions, Command, ErrorKind, OperationIdentity, SUPERUSER_ID};
use erp_testkit::Harness;

#[path = "support/external_ids.rs"]
mod external_ids;
#[path = "support/posting_groups.rs"]
mod posting_groups;

const SETTINGS: [&str; 5] = [
    "unrealised_exchange_gain_account_id",
    "unrealised_exchange_loss_account_id",
    "receivable_revaluation_account_id",
    "payable_revaluation_account_id",
    "bank_revaluation_account_id",
];

fn text(value: &str) -> Cell {
    Cell::Str(value.into())
}

fn dec(value: &str) -> Decimal {
    value.parse().unwrap()
}

fn ymd(y: i32, m: u32, day: u32) -> Date {
    Date::from_ymd(y, m, day).unwrap()
}

/// 31 December 2023, the period end of most tests.
fn year_end() -> Date {
    ymd(2023, 12, 31)
}

struct Books {
    company: i64,
    home: i64,
    foreign: i64,
    journal: i64,
    receivable: i64,
    payable: i64,
    bank: i64,
    sales: i64,
    fx_gain: i64,
    unrealised_gain: i64,
    unrealised_loss: i64,
    receivable_reval: i64,
    payable_reval: i64,
    bank_reval: i64,
}

async fn harness() -> Harness {
    Harness::builder([
        &erp_addon_base::ADDON,
        &erp_addon_web::ADDON,
        &erp_addon_uom::ADDON,
        &erp_addon_product::ADDON,
        &erp_addon_analytic::ADDON,
        &erp_addon_account::ADDON,
        &external_ids::ADDON,
    ])
    .require_sql_objects([&erp_addon_account::reconcile::history_guard::MANIFEST])
    .schema_sync_options(erp_testkit::SchemaSyncOptions::inline().lifecycle(true))
    .build()
    .await
    .unwrap()
}

async fn begin(h: &Harness) -> Transaction {
    h.orm()
        .begin_opts(
            BeginOptions::new(SUPERUSER_ID)
                .operation_identity(OperationIdentity::generate().unwrap()),
        )
        .await
        .unwrap()
}

async fn account(tx: &mut Transaction, company: i64, code: &str, kind: &str) -> i64 {
    tx.env()
        .with_company(company)
        .unwrap()
        .records("account.account")
        .unwrap()
        .create(
            tx,
            vec![
                RawVals::new()
                    .set_cell("name", text(code))
                    .set_cell("code", text(code))
                    .set_cell("account_type", text(kind)),
            ],
        )
        .await
        .unwrap()
        .ids()[0]
}

/// Enters the closing rate of `date`: `idr` rupiah for one dollar.
async fn rate(tx: &mut Transaction, b: &Books, date: Date, idr: &str) {
    let id: i64 = tx
        .query(
            "SELECT id::int8 FROM res_currency_rate_type WHERE code = 'closing'",
            &[],
        )
        .await
        .unwrap()[0]
        .get(0);
    for (currency, value) in [(b.home, dec(idr)), (b.foreign, Decimal::ONE)] {
        tx.execute(
            "INSERT INTO res_currency_rate (name, currency_id, company_id, rate, rate_type_id) \
             VALUES ($1, $2, $3, $4, $5)",
            &[&date, &currency, &b.company, &value, &id],
        )
        .await
        .unwrap();
    }
}

/// A rupiah company that also trades in dollars, with every revaluation setting.
async fn books(tx: &mut Transaction) -> Books {
    posting_groups::seed(tx, false).await;
    let home: i64 = tx
        .query(
            "INSERT INTO res_currency (name, symbol, rounding, active) \
             VALUES ('IDR', 'Rp', 0.01, true) RETURNING id::int8",
            &[],
        )
        .await
        .unwrap()[0]
        .get(0);
    let foreign = erp_testkit::fixtures::seed_currency_in(tx).await.unwrap();
    tx.execute("UPDATE res_currency SET decimal_places = 2", &[])
        .await
        .unwrap();
    tx.execute(
        "INSERT INTO res_currency_rate_type (code, name, date_rule, later_fallback, active) \
         SELECT 'closing', jsonb_build_object('en_US', 'Closing'), 'on_or_before', false, true \
         WHERE NOT EXISTS (SELECT 1 FROM res_currency_rate_type WHERE code = 'closing')",
        &[],
    )
    .await
    .unwrap();
    let company = tx
        .env()
        .records("res.company")
        .unwrap()
        .create(
            tx,
            vec![
                RawVals::new()
                    .set_cell("name", text("Rupiah books"))
                    .set_cell("currency_id", Cell::Id(home)),
            ],
        )
        .await
        .unwrap()
        .ids()[0];
    let bank = account(tx, company, "1010", "asset_cash").await;
    let journal: i64 = tx
        .query(
            "INSERT INTO account_journal (name, code, active, type, company_id, sequence, \
             refund_sequence, payment_sequence, sequence_reset, sequence_padding, color, \
             show_on_dashboard, default_account_id) \
             VALUES (jsonb_build_object('en_US', 'Exchange'), 'EXC', true, 'general', $1, 10, \
             false, false, 'month', 4, 0, true, $2) RETURNING id::int8",
            &[&company, &bank],
        )
        .await
        .unwrap()[0]
        .get(0);
    let b = Books {
        company,
        home,
        foreign,
        journal,
        bank,
        receivable: account(tx, company, "1100", "asset_receivable").await,
        payable: account(tx, company, "2100", "liability_payable").await,
        sales: account(tx, company, "4000", "income").await,
        fx_gain: account(tx, company, "7100", "income_other").await,
        unrealised_gain: account(tx, company, "7110", "income_other").await,
        unrealised_loss: account(tx, company, "7210", "expense").await,
        receivable_reval: account(tx, company, "1190", "asset_current").await,
        payable_reval: account(tx, company, "2190", "liability_current").await,
        bank_reval: account(tx, company, "1090", "asset_current").await,
    };
    let mut vals = RawVals::new()
        .set_cell("currency_exchange_journal_id", Cell::Id(journal))
        .set_cell("income_currency_exchange_account_id", Cell::Id(b.fx_gain));
    for (field, id) in SETTINGS.into_iter().zip([
        b.unrealised_gain,
        b.unrealised_loss,
        b.receivable_reval,
        b.payable_reval,
        b.bank_reval,
    ]) {
        vals = vals.set_cell(field, Cell::Id(id));
    }
    company_write(tx, &b, vals).await;
    b
}

async fn company_write(tx: &mut Transaction, b: &Books, vals: RawVals) {
    tx.env()
        .records("res.company")
        .unwrap()
        .browse([b.company])
        .unwrap()
        .write(tx, vals)
        .await
        .unwrap();
    tx.flush().await.unwrap();
}

/// Posts `usd` at `rate` on `control` against sales; returns the control item.
async fn item(
    tx: &mut Transaction,
    b: &Books,
    (company, control): (i64, i64),
    date: Date,
    usd: &str,
    rate: &str,
) -> Records {
    entry(tx, b, (company, control, b.sales), date, usd, rate).await
}

/// [`item`] against a rupiah bank balance, so it is a payment.
async fn payment(
    tx: &mut Transaction,
    b: &Books,
    (company, control): (i64, i64),
    date: Date,
    usd: &str,
    rate: &str,
) -> Records {
    entry(tx, b, (company, control, b.bank), date, usd, rate).await
}

/// The other side stays in the company currency, so only `control` holds a foreign balance.
async fn entry(
    tx: &mut Transaction,
    b: &Books,
    (company, control, other): (i64, i64, i64),
    date: Date,
    usd: &str,
    rate: &str,
) -> Records {
    let (usd, balance) = (dec(usd), dec(usd) * dec(rate));
    let line = |account: i64, currency: i64, balance: Decimal, amount: Decimal| {
        Command::create(
            RawVals::new()
                .set_cell("account_id", Cell::Id(account))
                .set_cell("name", text("Trade"))
                .set_cell("currency_id", Cell::Id(currency))
                .set_cell("balance", Cell::Decimal(balance))
                .set_cell("amount_currency", Cell::Decimal(amount)),
        )
    };
    let env = tx.env().with_company(company).unwrap();
    let entry = env
        .records("account.move")
        .unwrap()
        .create(
            tx,
            vec![
                RawVals::new()
                    .set_cell("move_type", text("entry"))
                    .set_cell("company_id", Cell::Id(company))
                    .set_cell("journal_id", Cell::Id(b.journal))
                    .set_cell("currency_id", Cell::Id(b.home))
                    .set_cell("date", Cell::Date(date))
                    .set_commands(
                        "line_ids",
                        vec![
                            line(control, b.foreign, balance, usd),
                            line(other, b.home, -balance, -balance),
                        ],
                    ),
            ],
        )
        .await
        .unwrap();
    entry.call::<(), ()>(tx, "action_post", ()).await.unwrap();
    let id: i64 = tx
        .query(
            "SELECT id::int8 FROM account_move_line WHERE move_id = $1 AND account_id = $2",
            &[&entry.ids()[0], &control],
        )
        .await
        .unwrap()[0]
        .get(0);
    env.records("account.move.line")
        .unwrap()
        .browse([id])
        .unwrap()
}

async fn settle(tx: &mut Transaction, one: &Records, other: &Records) {
    let both = one.browse([one.ids()[0], other.ids()[0]]).unwrap();
    reconcile_lines(tx, &both).await.unwrap();
}

async fn draft(tx: &mut Transaction, company: i64, date: Date) -> Records {
    tx.env()
        .with_company(company)
        .unwrap()
        .records("account.currency.revaluation")
        .unwrap()
        .create(
            tx,
            vec![
                RawVals::new()
                    .set_cell("company_id", Cell::Id(company))
                    .set_cell("date", Cell::Date(date)),
            ],
        )
        .await
        .unwrap()
}

async fn act(tx: &mut Transaction, run: &Records, action: &'static str) -> Result<()> {
    let run = run.clone();
    tx.savepoint(async |tx| run.call::<(), ()>(tx, action, ()).await)
        .await
}

async fn posted(tx: &mut Transaction, b: &Books, date: Date) -> Records {
    let run = draft(tx, b.company, date).await;
    act(tx, &run, "action_compute").await.unwrap();
    act(tx, &run, "action_post").await.unwrap();
    run
}

/// The posted balance of `account` from `from` to `to`.
async fn between(tx: &mut Transaction, account: i64, from: Date, to: Date) -> Decimal {
    tx.query(
        "SELECT COALESCE(SUM(balance), 0) FROM account_move_line \
         WHERE account_id = $1 AND parent_state = 'posted' AND date BETWEEN $2 AND $3",
        &[&account, &from, &to],
    )
    .await
    .unwrap()[0]
        .get::<_, Decimal>(0)
        .normalize()
}

async fn in_month(tx: &mut Transaction, account: i64, first: Date) -> Decimal {
    let last = Date::from_days(first.days() + 27);
    let last = [31, 30, 29, 28]
        .into_iter()
        .find_map(|day| Date::from_ymd(first.ymd().0, first.ymd().1, day))
        .unwrap_or(last);
    between(tx, account, first, last).await
}

async fn balance(tx: &mut Transaction, account: i64) -> Decimal {
    between(tx, account, ymd(2000, 1, 1), ymd(2099, 12, 31)).await
}

/// The lines of a run: (foreign, booked, closing, difference, included, is a payment).
async fn lines(
    tx: &mut Transaction,
    run: &Records,
) -> Vec<(Decimal, Decimal, Decimal, Decimal, bool, bool)> {
    tx.flush().await.unwrap();
    tx.query(
        "SELECT foreign_balance, booked_value, closing_value, difference, included, \
                payment_item_id IS NOT NULL \
         FROM account_currency_revaluation_line WHERE run_id = $1 \
         ORDER BY account_id, payment_item_id NULLS FIRST",
        &[&run.ids()[0]],
    )
    .await
    .unwrap()
    .iter()
    .map(|row| {
        let amount = |i: usize| row.get::<_, Decimal>(i).normalize();
        (
            amount(0),
            amount(1),
            amount(2),
            amount(3),
            row.get(4),
            row.get(5),
        )
    })
    .collect()
}

async fn outdated(tx: &mut Transaction, run: &Records) -> bool {
    tx.invalidate_records(run, None).await.unwrap();
    matches!(run.cell(tx, "outdated").await.unwrap(), Cell::Bool(true))
}

/// Case A of the RFC: the result of both periods together is the realised difference.
#[tokio::test]
async fn a_receivable_is_restated_and_the_next_period_carries_only_the_rest() {
    let h = harness().await;
    let mut tx = begin(&h).await;
    let b = books(&mut tx).await;
    rate(&mut tx, &b, year_end(), "16500").await;
    let trade = (b.company, b.receivable);
    let invoice = item(&mut tx, &b, trade, ymd(2023, 12, 5), "100", "16000").await;
    let run = draft(&mut tx, b.company, year_end()).await;
    act(&mut tx, &run, "action_compute").await.unwrap();
    assert_eq!(
        lines(&mut tx, &run).await,
        vec![(
            dec("100"),
            dec("1600000"),
            dec("1650000"),
            dec("50000"),
            true,
            false
        )]
    );
    assert_eq!(
        balance(&mut tx, b.unrealised_gain).await,
        Decimal::ZERO,
        "a preview posts nothing"
    );
    act(&mut tx, &run, "action_post").await.unwrap();
    let (december, january) = (ymd(2023, 12, 1), ymd(2024, 1, 1));
    assert_eq!(
        in_month(&mut tx, b.unrealised_gain, december).await,
        dec("-50000")
    );
    assert_eq!(
        in_month(&mut tx, b.receivable_reval, december).await,
        dec("50000")
    );
    assert_eq!(
        balance(&mut tx, b.receivable).await,
        dec("1600000"),
        "the control account keeps the booked value"
    );
    // ageing and partner statements read partner items of receivable and payable accounts
    let touched: i64 = tx
        .query(
            "SELECT count(*)::int8 FROM account_currency_revaluation r \
             JOIN account_move_line l ON l.move_id IN (r.move_id, r.reversal_move_id) \
             JOIN account_account a ON a.id = l.account_id \
             WHERE l.partner_id IS NOT NULL \
                OR a.account_type IN ('asset_receivable', 'liability_payable')",
            &[],
        )
        .await
        .unwrap()[0]
        .get(0);
    assert_eq!(touched, 0);
    let payment = item(&mut tx, &b, trade, ymd(2024, 1, 20), "-100", "16300").await;
    settle(&mut tx, &invoice, &payment).await;
    assert_eq!(
        in_month(&mut tx, b.unrealised_gain, january).await,
        dec("50000")
    );
    assert_eq!(
        in_month(&mut tx, b.fx_gain, january).await,
        dec("-30000"),
        "the realised difference is the one of the match"
    );
    assert_eq!(balance(&mut tx, b.receivable_reval).await, Decimal::ZERO);
    assert_eq!(balance(&mut tx, b.receivable).await, Decimal::ZERO);
    assert!(
        !outdated(&mut tx, &run).await,
        "a payment of the next period does not change the period end"
    );
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}

/// Case B: a foreign bank balance is never matched, so every period restates it.
#[tokio::test]
async fn a_bank_balance_is_restated_every_period() {
    let h = harness().await;
    let mut tx = begin(&h).await;
    let b = books(&mut tx).await;
    rate(&mut tx, &b, year_end(), "16500").await;
    rate(&mut tx, &b, ymd(2024, 1, 31), "16400").await;
    let bank = (b.company, b.bank);
    item(&mut tx, &b, bank, ymd(2023, 12, 5), "1000", "16000").await;
    posted(&mut tx, &b, year_end()).await;
    posted(&mut tx, &b, ymd(2024, 1, 31)).await;
    assert_eq!(
        in_month(&mut tx, b.unrealised_gain, ymd(2023, 12, 1)).await,
        dec("-500000")
    );
    assert_eq!(
        in_month(&mut tx, b.unrealised_gain, ymd(2024, 1, 1)).await,
        dec("100000"),
        "the reversal of December and the result of January"
    );
    assert_eq!(balance(&mut tx, b.bank).await, dec("16000000"));
    assert_eq!(
        between(&mut tx, b.bank_reval, year_end(), ymd(2024, 1, 31)).await,
        dec("400000")
    );
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}

/// Case C: a payable that costs more is a loss, on its own accounts.
#[tokio::test]
async fn a_payable_that_costs_more_is_an_unrealised_loss() {
    let h = harness().await;
    let mut tx = begin(&h).await;
    let b = books(&mut tx).await;
    rate(&mut tx, &b, year_end(), "16500").await;
    let bill = (b.company, b.payable);
    item(&mut tx, &b, bill, ymd(2023, 12, 5), "-100", "16000").await;
    posted(&mut tx, &b, year_end()).await;
    let december = ymd(2023, 12, 1);
    assert_eq!(
        in_month(&mut tx, b.unrealised_loss, december).await,
        dec("50000")
    );
    assert_eq!(
        in_month(&mut tx, b.payable_reval, december).await,
        dec("-50000")
    );
    assert_eq!(balance(&mut tx, b.unrealised_gain).await, Decimal::ZERO);
    assert_eq!(balance(&mut tx, b.unrealised_loss).await, Decimal::ZERO);
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}

/// A match counts from the later date of its two items.
#[tokio::test]
async fn only_matches_up_to_the_period_end_reduce_the_balance() {
    let h = harness().await;
    let mut tx = begin(&h).await;
    let b = books(&mut tx).await;
    rate(&mut tx, &b, year_end(), "16500").await;
    let trade = (b.company, b.receivable);
    let invoice = item(&mut tx, &b, trade, ymd(2023, 12, 5), "100", "16000").await;
    let early = item(&mut tx, &b, trade, ymd(2023, 12, 20), "-40", "16000").await;
    settle(&mut tx, &invoice, &early).await;
    let late = item(&mut tx, &b, trade, ymd(2024, 1, 5), "-10", "16000").await;
    settle(&mut tx, &invoice, &late).await;
    let run = posted(&mut tx, &b, year_end()).await;
    assert_eq!(
        lines(&mut tx, &run).await,
        vec![(
            dec("60"),
            dec("960000"),
            dec("990000"),
            dec("30000"),
            true,
            false
        )]
    );
    assert!(!outdated(&mut tx, &run).await);
    let back_dated = item(&mut tx, &b, trade, ymd(2023, 12, 28), "-50", "16000").await;
    settle(&mut tx, &invoice, &back_dated).await;
    assert!(
        outdated(&mut tx, &run).await,
        "a back-dated payment marks the run"
    );
    assert_eq!(
        in_month(&mut tx, b.unrealised_gain, ymd(2023, 12, 1)).await,
        dec("-30000"),
        "and does not change it"
    );
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}

/// An unmatched payment may be an advance: it is listed and left out until the accountant
/// includes it.
#[tokio::test]
async fn an_unmatched_payment_is_revalued_only_when_included() {
    let h = harness().await;
    let mut tx = begin(&h).await;
    let b = books(&mut tx).await;
    rate(&mut tx, &b, year_end(), "16500").await;
    let trade = (b.company, b.receivable);
    item(&mut tx, &b, trade, ymd(2023, 12, 5), "100", "16000").await;
    payment(&mut tx, &b, trade, ymd(2023, 12, 6), "-30", "16000").await;
    let run = draft(&mut tx, b.company, year_end()).await;
    act(&mut tx, &run, "action_compute").await.unwrap();
    let listed = lines(&mut tx, &run).await;
    assert_eq!(
        listed.iter().map(|l| (l.3, l.4, l.5)).collect::<Vec<_>>(),
        vec![(dec("50000"), true, false), (dec("-15000"), false, true)]
    );
    tx.invalidate_records(&run, None).await.unwrap();
    let balances = run.related(&mut tx, "line_ids").await.unwrap();
    let mut paid = None;
    let mut invoice = None;
    for line in balances.iter() {
        match line.cell(&mut tx, "payment_item_id").await.unwrap() {
            Cell::Id(_) => paid = Some(line),
            _ => invoice = Some(line),
        }
    }
    let include = |value: bool| RawVals::new().set_cell("included", Cell::Bool(value));
    let invoice = invoice.unwrap();
    let refused = tx
        .savepoint(async |tx| invoice.write(tx, include(false)).await)
        .await
        .unwrap_err();
    assert!(
        refused.to_string().contains("unmatched payment"),
        "{refused}"
    );
    let paid = paid.unwrap();
    let refused = tx
        .savepoint(async |tx| {
            paid.write(
                tx,
                RawVals::new().set_cell("closing_value", Cell::Decimal(Decimal::ZERO)),
            )
            .await
        })
        .await
        .unwrap_err();
    assert!(
        refused.to_string().contains("come from the books"),
        "{refused}"
    );
    paid.write(&mut tx, include(true)).await.unwrap();
    // computing again keeps the choice
    act(&mut tx, &run, "action_compute").await.unwrap();
    assert!(lines(&mut tx, &run).await.iter().all(|line| line.4));
    act(&mut tx, &run, "action_post").await.unwrap();
    let december = ymd(2023, 12, 1);
    assert_eq!(
        in_month(&mut tx, b.receivable_reval, december).await,
        dec("35000")
    );
    assert_eq!(
        in_month(&mut tx, b.unrealised_loss, december).await,
        dec("15000")
    );
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}

#[tokio::test]
async fn a_missing_closing_rate_or_account_is_refused() {
    let h = harness().await;
    let mut tx = begin(&h).await;
    let b = books(&mut tx).await;
    // a later closing rate never stands in, whatever the rate type allows
    rate(&mut tx, &b, ymd(2024, 1, 2), "16500").await;
    let trade = (b.company, b.receivable);
    item(&mut tx, &b, trade, ymd(2023, 12, 5), "100", "16000").await;
    let run = draft(&mut tx, b.company, year_end()).await;
    let refused = act(&mut tx, &run, "action_compute").await.unwrap_err();
    assert!(refused.to_string().contains("closing"), "{refused}");
    tx.execute(
        "UPDATE res_currency_rate_type SET later_fallback = true WHERE code = 'closing'",
        &[],
    )
    .await
    .unwrap();
    let refused = act(&mut tx, &run, "action_compute").await.unwrap_err();
    assert!(refused.to_string().contains("dated after"), "{refused}");
    // nor on one side of the pair only
    tx.execute(
        "UPDATE res_currency_rate SET name = $1 WHERE currency_id = $2",
        &[&ymd(2023, 12, 30), &b.foreign],
    )
    .await
    .unwrap();
    let refused = act(&mut tx, &run, "action_compute").await.unwrap_err();
    assert!(refused.to_string().contains("dated after"), "{refused}");
    rate(&mut tx, &b, year_end(), "16500").await;
    act(&mut tx, &run, "action_compute").await.unwrap();
    for (field, value) in [
        ("unrealised_exchange_gain_account_id", b.unrealised_gain),
        // needed before the first run, also when this one has no loss
        ("unrealised_exchange_loss_account_id", b.unrealised_loss),
        ("receivable_revaluation_account_id", b.receivable_reval),
        ("currency_exchange_journal_id", b.journal),
    ] {
        company_write(&mut tx, &b, RawVals::new().set_cell(field, Cell::Null)).await;
        let refused = act(&mut tx, &run, "action_post").await.unwrap_err();
        assert!(
            refused.to_string().contains("Set the"),
            "{field}: {refused}"
        );
        company_write(&mut tx, &b, RawVals::new().set_cell(field, Cell::Id(value))).await;
    }
    let same = RawVals::new().set_cell(
        "unrealised_exchange_loss_account_id",
        Cell::Id(b.unrealised_gain),
    );
    company_write(&mut tx, &b, same).await;
    let refused = act(&mut tx, &run, "action_post").await.unwrap_err();
    assert!(refused.to_string().contains("two different"), "{refused}");
    let apart = RawVals::new().set_cell(
        "unrealised_exchange_loss_account_id",
        Cell::Id(b.unrealised_loss),
    );
    company_write(&mut tx, &b, apart).await;
    // the control account itself would change the ageing
    let own = RawVals::new().set_cell("receivable_revaluation_account_id", Cell::Id(b.receivable));
    company_write(&mut tx, &b, own).await;
    let refused = act(&mut tx, &run, "action_post").await.unwrap_err();
    assert!(
        refused.to_string().contains("cannot be a revaluation"),
        "{refused}"
    );
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}

#[tokio::test]
async fn a_changed_preview_and_a_second_run_are_refused() {
    let h = harness().await;
    let mut tx = begin(&h).await;
    let b = books(&mut tx).await;
    rate(&mut tx, &b, year_end(), "16500").await;
    let trade = (b.company, b.receivable);
    item(&mut tx, &b, trade, ymd(2023, 12, 5), "100", "16000").await;
    let run = draft(&mut tx, b.company, year_end()).await;
    let second = draft(&mut tx, b.company, year_end()).await;
    act(&mut tx, &run, "action_compute").await.unwrap();
    item(&mut tx, &b, trade, ymd(2023, 12, 6), "50", "16000").await;
    assert!(outdated(&mut tx, &run).await);
    let refused = act(&mut tx, &run, "action_post").await.unwrap_err();
    assert!(
        refused.to_string().contains("Compute the balances again"),
        "{refused}"
    );
    for run in [&run, &second] {
        act(&mut tx, run, "action_compute").await.unwrap();
    }
    act(&mut tx, &run, "action_post").await.unwrap();
    let refused = act(&mut tx, &second, "action_post").await.unwrap_err();
    assert!(
        refused.to_string().contains("already has a posted"),
        "{refused}"
    );
    assert_eq!(
        in_month(&mut tx, b.unrealised_gain, ymd(2023, 12, 1)).await,
        dec("-75000")
    );
    let refused = act(&mut tx, &run, "action_compute").await.unwrap_err();
    assert!(refused.to_string().contains("Only a draft"), "{refused}");
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}

#[tokio::test]
async fn cancelling_reverses_both_entries_and_frees_the_date() {
    let h = harness().await;
    let mut tx = begin(&h).await;
    let b = books(&mut tx).await;
    rate(&mut tx, &b, year_end(), "16500").await;
    let trade = (b.company, b.receivable);
    item(&mut tx, &b, trade, ymd(2023, 12, 5), "100", "16000").await;
    let run = posted(&mut tx, &b, year_end()).await;
    for field in ["move_id", "reversal_move_id"] {
        let entry = run.related(&mut tx, field).await.unwrap();
        let refused = tx
            .savepoint(async |tx| entry.call::<(), Value>(tx, "action_reverse", ()).await)
            .await
            .unwrap_err();
        assert!(
            refused.to_string().contains("Cancel a posted revaluation"),
            "{refused}"
        );
    }
    act(&mut tx, &run, "action_cancel").await.unwrap();
    for month in [ymd(2023, 12, 1), ymd(2024, 1, 1)] {
        for account in [b.unrealised_gain, b.receivable_reval] {
            assert_eq!(
                in_month(&mut tx, account, month).await,
                Decimal::ZERO,
                "{month}"
            );
        }
    }
    for field in ["move_id", "cancel_move_id", "cancel_reversal_move_id"] {
        tx.invalidate_records(&run, None).await.unwrap();
        let entry = run.related(&mut tx, field).await.unwrap();
        assert_eq!(entry.len(), 1, "{field}");
        let refused = tx
            .savepoint(async |tx| entry.call::<(), Value>(tx, "action_reverse", ()).await)
            .await
            .unwrap_err();
        assert!(
            refused.to_string().contains("currency revaluation"),
            "the cancelled result must not come back: {refused}"
        );
    }
    posted(&mut tx, &b, year_end()).await;
    assert_eq!(
        in_month(&mut tx, b.unrealised_gain, ymd(2023, 12, 1)).await,
        dec("-50000")
    );
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}

/// The accountant chose the period end, so a lock refuses it.
#[tokio::test]
async fn a_locked_period_end_is_refused_for_posting_and_cancelling() {
    let h = harness().await;
    let mut tx = begin(&h).await;
    let b = books(&mut tx).await;
    rate(&mut tx, &b, year_end(), "16500").await;
    rate(&mut tx, &b, ymd(2024, 1, 31), "16400").await;
    let trade = (b.company, b.receivable);
    item(&mut tx, &b, trade, ymd(2023, 12, 5), "100", "16000").await;
    let run = posted(&mut tx, &b, year_end()).await;
    let january = draft(&mut tx, b.company, ymd(2024, 1, 31)).await;
    act(&mut tx, &january, "action_compute").await.unwrap();
    change_lock_dates(
        &mut tx,
        b.company,
        &LockPatch::new().set(LockField::FiscalYear, Some(ymd(2024, 1, 31))),
    )
    .await
    .unwrap();
    let refused = act(&mut tx, &january, "action_post").await.unwrap_err();
    assert!(refused.to_string().contains("locked"), "{refused}");
    let refused = act(&mut tx, &run, "action_cancel").await.unwrap_err();
    assert!(refused.to_string().contains("locked"), "{refused}");
    assert!(matches!(
        run.cell(&mut tx, "state").await.unwrap(),
        Cell::Str(state) if state.as_ref() == "posted"
    ));
    assert_eq!(
        in_month(&mut tx, b.unrealised_gain, ymd(2023, 12, 1)).await,
        dec("-50000")
    );
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}

/// The reversal has no chosen date: it goes to the first open one. Until then the difference
/// stands, so a period end in between would count it twice.
#[tokio::test]
async fn a_locked_next_period_moves_the_reversal_and_blocks_the_periods_it_skips() {
    let h = harness().await;
    let mut tx = begin(&h).await;
    let b = books(&mut tx).await;
    rate(&mut tx, &b, year_end(), "16500").await;
    let trade = (b.company, b.receivable);
    item(&mut tx, &b, trade, ymd(2023, 12, 5), "100", "16000").await;
    // January exists and is locked while December stays open
    item(&mut tx, &b, trade, ymd(2024, 1, 5), "1", "16500").await;
    let locked = tx
        .execute(
            "UPDATE account_fiscal_period SET status = 'hard_locked', closed_at = now(), \
                    hard_locked_at = now(), stock_lock_status = 'stock_locked' \
             WHERE company_id = $1 AND date_from = $2",
            &[&b.company, &ymd(2024, 1, 1)],
        )
        .await
        .unwrap();
    assert_eq!(locked, 1);
    let run = posted(&mut tx, &b, year_end()).await;
    let reversal = run.related(&mut tx, "reversal_move_id").await.unwrap();
    assert_eq!(
        reversal.cell(&mut tx, "date").await.unwrap(),
        Cell::Date(ymd(2024, 2, 1))
    );
    let january = draft(&mut tx, b.company, ymd(2024, 1, 31)).await;
    act(&mut tx, &january, "action_compute").await.unwrap();
    let refused = act(&mut tx, &january, "action_post").await.unwrap_err();
    assert!(refused.to_string().contains("count twice"), "{refused}");
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}

/// Only the periods that are locked in a row are skipped, not every one up to the latest lock.
#[tokio::test]
async fn a_later_locked_period_does_not_move_the_reversal_past_an_open_one() {
    let h = harness().await;
    let mut tx = begin(&h).await;
    let b = books(&mut tx).await;
    rate(&mut tx, &b, year_end(), "16500").await;
    let trade = (b.company, b.receivable);
    item(&mut tx, &b, trade, ymd(2023, 12, 5), "100", "16000").await;
    for month in [1, 2, 3] {
        item(&mut tx, &b, trade, ymd(2024, month, 5), "1", "16500").await;
    }
    for month in [1, 3] {
        let locked = tx
            .execute(
                "UPDATE account_fiscal_period SET status = 'hard_locked', closed_at = now(), \
                        hard_locked_at = now(), stock_lock_status = 'stock_locked' \
                 WHERE company_id = $1 AND date_from = $2",
                &[&b.company, &ymd(2024, month, 1)],
            )
            .await
            .unwrap();
        assert_eq!(locked, 1);
    }
    let run = posted(&mut tx, &b, year_end()).await;
    let reversal = run.related(&mut tx, "reversal_move_id").await.unwrap();
    assert_eq!(
        reversal.cell(&mut tx, "date").await.unwrap(),
        Cell::Date(ymd(2024, 2, 1))
    );
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}

/// The same value from another day is another rate: the preview has to be computed again.
#[tokio::test]
async fn a_closing_rate_of_a_later_day_outdates_the_preview() {
    let h = harness().await;
    let mut tx = begin(&h).await;
    let b = books(&mut tx).await;
    rate(&mut tx, &b, ymd(2023, 12, 30), "16500").await;
    let trade = (b.company, b.receivable);
    item(&mut tx, &b, trade, ymd(2023, 12, 5), "100", "16000").await;
    let run = draft(&mut tx, b.company, year_end()).await;
    act(&mut tx, &run, "action_compute").await.unwrap();
    rate(&mut tx, &b, year_end(), "16500").await;
    assert!(act(&mut tx, &run, "action_post").await.is_err());
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}

/// A correction below the six places that are shown still outdates the preview.
#[tokio::test]
async fn a_small_correction_of_the_closing_rate_outdates_the_preview() {
    let h = harness().await;
    let mut tx = begin(&h).await;
    let b = books(&mut tx).await;
    rate(&mut tx, &b, year_end(), "16500").await;
    let trade = (b.company, b.receivable);
    item(&mut tx, &b, trade, ymd(2023, 12, 5), "100", "16000").await;
    let run = draft(&mut tx, b.company, year_end()).await;
    act(&mut tx, &run, "action_compute").await.unwrap();
    tx.flush().await.unwrap();
    let changed = tx
        .execute(
            "UPDATE res_currency_rate SET rate = rate * 1.0000000001 WHERE name = $1",
            &[&year_end()],
        )
        .await
        .unwrap();
    assert!(changed > 0);
    tx.invalidate_model("res.currency.rate", None)
        .await
        .unwrap();
    assert!(act(&mut tx, &run, "action_post").await.is_err());
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}

/// Money returned to a customer or by a vendor is a payment too, on the other side.
#[tokio::test]
async fn an_unmatched_refund_payment_is_left_out() {
    let h = harness().await;
    let mut tx = begin(&h).await;
    let b = books(&mut tx).await;
    rate(&mut tx, &b, year_end(), "16500").await;
    for (control, usd) in [(b.receivable, "100"), (b.payable, "-100")] {
        payment(
            &mut tx,
            &b,
            (b.company, control),
            ymd(2023, 12, 5),
            usd,
            "16000",
        )
        .await;
    }
    let run = draft(&mut tx, b.company, year_end()).await;
    act(&mut tx, &run, "action_compute").await.unwrap();
    let listed = lines(&mut tx, &run).await;
    assert_eq!(listed.len(), 2);
    assert!(listed.iter().all(|line| !line.4 && line.5), "{listed:?}");
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}

/// The reversal of a payment that went through an outstanding account moves no bank balance, but
/// it stays with the payment it undoes.
#[tokio::test]
async fn a_reversed_payment_leaves_no_result() {
    let h = harness().await;
    let mut tx = begin(&h).await;
    let b = books(&mut tx).await;
    rate(&mut tx, &b, year_end(), "16500").await;
    let trade = (b.company, b.receivable);
    let paid = item(&mut tx, &b, trade, ymd(2023, 12, 5), "-100", "16000").await;
    tx.flush().await.unwrap();
    tx.execute(
        "WITH made AS (INSERT INTO account_payment (date, journal_id, company_id, state, \
             payment_type, partner_type, currency_id, amount) \
             VALUES ($1, $2, $3, 'paid', 'inbound', 'customer', $4, 100) RETURNING id) \
         UPDATE account_move m SET origin_payment_id = made.id FROM made, account_move_line l \
         WHERE l.id = $5 AND m.id = l.move_id",
        &[
            &ymd(2023, 12, 5),
            &b.journal,
            &b.company,
            &b.foreign,
            &paid.ids()[0],
        ],
    )
    .await
    .unwrap();
    tx.invalidate_model("account.move", None).await.unwrap();
    let mut entry = paid.related(&mut tx, "move_id").await.unwrap();
    // undone, and done again
    for listed in [0, 1] {
        entry
            .call::<(), Value>(&mut tx, "action_reverse", ())
            .await
            .unwrap();
        tx.flush().await.unwrap();
        let id: i64 = tx
            .query("SELECT max(id)::int8 FROM account_move", &[])
            .await
            .unwrap()[0]
            .get(0);
        entry = entry.browse([id]).unwrap();
        entry
            .write(
                &mut tx,
                RawVals::new().set_cell("date", Cell::Date(ymd(2023, 12, 6))),
            )
            .await
            .unwrap();
        entry
            .call::<(), ()>(&mut tx, "action_post", ())
            .await
            .unwrap();
        let run = draft(&mut tx, b.company, year_end()).await;
        act(&mut tx, &run, "action_compute").await.unwrap();
        let found = lines(&mut tx, &run).await;
        // the payment and its reversals are one balance, which an undone payment empties
        assert_eq!(found.len(), listed);
        assert!(found.iter().all(|line| !line.4 && line.5), "{found:?}");
    }
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}

/// Balances of one company or date are never shown for another.
#[tokio::test]
async fn a_moved_draft_drops_its_balances() {
    let h = harness().await;
    let mut tx = begin(&h).await;
    let b = books(&mut tx).await;
    rate(&mut tx, &b, year_end(), "16500").await;
    let trade = (b.company, b.receivable);
    item(&mut tx, &b, trade, ymd(2023, 12, 5), "100", "16000").await;
    let run = draft(&mut tx, b.company, year_end()).await;
    act(&mut tx, &run, "action_compute").await.unwrap();
    assert_eq!(lines(&mut tx, &run).await.len(), 1);
    run.write(
        &mut tx,
        RawVals::new().set_cell("date", Cell::Date(ymd(2023, 11, 30))),
    )
    .await
    .unwrap();
    assert!(lines(&mut tx, &run).await.is_empty());
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}

/// An entry and its reversal cancel out, matched or not: a reversal is not a payment.
#[tokio::test]
async fn a_reversed_entry_leaves_nothing_to_revalue() {
    let h = harness().await;
    let mut tx = begin(&h).await;
    let b = books(&mut tx).await;
    rate(&mut tx, &b, year_end(), "16500").await;
    let trade = (b.company, b.receivable);
    item(&mut tx, &b, trade, ymd(2023, 12, 5), "100", "16000").await;
    item(&mut tx, &b, trade, ymd(2023, 12, 6), "-100", "16000").await;
    let run = draft(&mut tx, b.company, year_end()).await;
    act(&mut tx, &run, "action_compute").await.unwrap();
    assert!(lines(&mut tx, &run).await.is_empty());
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}

/// A removed match counts as never made, so the run on record no longer agrees with the books.
#[tokio::test]
async fn removing_a_match_marks_the_run() {
    let h = harness().await;
    let mut tx = begin(&h).await;
    let b = books(&mut tx).await;
    rate(&mut tx, &b, year_end(), "16500").await;
    let trade = (b.company, b.receivable);
    let invoice = item(&mut tx, &b, trade, ymd(2023, 12, 5), "100", "16000").await;
    let paid = payment(&mut tx, &b, trade, ymd(2023, 12, 20), "-40", "16000").await;
    settle(&mut tx, &invoice, &paid).await;
    let run = posted(&mut tx, &b, year_end()).await;
    assert!(!outdated(&mut tx, &run).await);
    invoice
        .call::<(), ()>(&mut tx, "remove_move_reconcile", ())
        .await
        .unwrap();
    assert!(outdated(&mut tx, &run).await);
    let again = draft(&mut tx, b.company, year_end()).await;
    act(&mut tx, &again, "action_compute").await.unwrap();
    assert_eq!(
        lines(&mut tx, &again)
            .await
            .iter()
            .map(|l| (l.0, l.4, l.5))
            .collect::<Vec<_>>(),
        vec![(dec("100"), true, false), (dec("-40"), false, true)]
    );
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}

#[tokio::test]
async fn accounts_that_are_never_monetary_take_no_revaluation_account() {
    let h = harness().await;
    let mut tx = begin(&h).await;
    let b = books(&mut tx).await;
    for (code, kind) in [
        ("1500", "asset_fixed"),
        ("1300", "asset_prepayments"),
        ("3000", "equity"),
    ] {
        let id = account(&mut tx, b.company, code, kind).await;
        let refused = tx
            .savepoint(async |tx| {
                tx.env()
                    .with_company(b.company)?
                    .records("account.account")?
                    .browse([id])?
                    .write(
                        tx,
                        RawVals::new()
                            .set_cell("revaluation_account_id", Cell::Id(b.receivable_reval)),
                    )
                    .await?;
                tx.flush().await
            })
            .await
            .unwrap_err();
        assert!(refused.to_string().contains("never revalued"), "{refused}");
    }
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}

/// Only an account with a revaluation account of its own joins the receivables, payables and
/// banks; it posts there and not on the company's default.
#[tokio::test]
async fn a_foreign_loan_is_revalued_only_with_its_own_account() {
    let h = harness().await;
    let mut tx = begin(&h).await;
    let b = books(&mut tx).await;
    rate(&mut tx, &b, year_end(), "16500").await;
    let loan = account(&mut tx, b.company, "2500", "liability_non_current").await;
    let target = account(&mut tx, b.company, "2590", "liability_non_current").await;
    let borrowed = (b.company, loan);
    item(&mut tx, &b, borrowed, ymd(2023, 12, 5), "-1000", "16000").await;
    let run = draft(&mut tx, b.company, year_end()).await;
    act(&mut tx, &run, "action_compute").await.unwrap();
    assert!(lines(&mut tx, &run).await.is_empty());
    tx.env()
        .with_company(b.company)
        .unwrap()
        .records("account.account")
        .unwrap()
        .browse([loan])
        .unwrap()
        .write(
            &mut tx,
            RawVals::new().set_cell("revaluation_account_id", Cell::Id(target)),
        )
        .await
        .unwrap();
    act(&mut tx, &run, "action_compute").await.unwrap();
    act(&mut tx, &run, "action_post").await.unwrap();
    assert_eq!(
        in_month(&mut tx, target, ymd(2023, 12, 1)).await,
        dec("-500000")
    );
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}

/// A branch has its own run with the settings of its parent, and the parent's run leaves the
/// items of the branch alone.
#[tokio::test]
async fn a_branch_is_revalued_apart_from_its_parent() {
    let h = harness().await;
    let mut tx = begin(&h).await;
    let b = books(&mut tx).await;
    rate(&mut tx, &b, year_end(), "16500").await;
    let branch = tx
        .env()
        .records("res.company")
        .unwrap()
        .create(
            &mut tx,
            vec![
                RawVals::new()
                    .set_cell("name", text("Rupiah branch"))
                    .set_cell("currency_id", Cell::Id(b.home))
                    .set_cell("parent_id", Cell::Id(b.company)),
            ],
        )
        .await
        .unwrap()
        .ids()[0];
    item(
        &mut tx,
        &b,
        (branch, b.receivable),
        ymd(2023, 12, 5),
        "100",
        "16000",
    )
    .await;
    let parent = draft(&mut tx, b.company, year_end()).await;
    act(&mut tx, &parent, "action_compute").await.unwrap();
    assert!(lines(&mut tx, &parent).await.is_empty());
    let run = draft(&mut tx, branch, year_end()).await;
    act(&mut tx, &run, "action_compute").await.unwrap();
    act(&mut tx, &run, "action_post").await.unwrap();
    let company: i64 = tx
        .query(
            "SELECT m.company_id::int8 FROM account_currency_revaluation r \
             JOIN account_move m ON m.id = r.move_id",
            &[],
        )
        .await
        .unwrap()[0]
        .get(0);
    assert_eq!(company, branch);
    assert_eq!(
        in_month(&mut tx, b.unrealised_gain, ymd(2023, 12, 1)).await,
        dec("-50000")
    );
    // the parent pays another item of the branch: neither company holds it any more
    act(&mut tx, &run, "action_cancel").await.unwrap();
    for (usd, paid) in [("70", "-70"), ("-70", "70")] {
        let theirs = item(
            &mut tx,
            &b,
            (branch, b.receivable),
            ymd(2023, 12, 6),
            usd,
            "16000",
        )
        .await;
        let ours = payment(
            &mut tx,
            &b,
            (b.company, b.receivable),
            ymd(2023, 12, 7),
            paid,
            "16000",
        )
        .await;
        settle(&mut tx, &theirs, &ours).await;
    }
    for (company, open) in [(b.company, vec![]), (branch, vec![dec("100")])] {
        let run = draft(&mut tx, company, year_end()).await;
        act(&mut tx, &run, "action_compute").await.unwrap();
        assert_eq!(
            lines(&mut tx, &run)
                .await
                .iter()
                .map(|l| l.0)
                .collect::<Vec<_>>(),
            open,
            "company {company}"
        );
    }
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}

/// A choice on a payment and a posting at the same time: one of them reads the other's result.
#[tokio::test]
async fn a_choice_made_during_the_posting_is_not_lost() {
    let h = harness().await;
    let mut tx = begin(&h).await;
    let b = books(&mut tx).await;
    rate(&mut tx, &b, year_end(), "16500").await;
    let trade = (b.company, b.receivable);
    item(&mut tx, &b, trade, ymd(2023, 12, 5), "100", "16000").await;
    payment(&mut tx, &b, trade, ymd(2023, 12, 6), "-30", "16000").await;
    let run = draft(&mut tx, b.company, year_end()).await;
    act(&mut tx, &run, "action_compute").await.unwrap();
    let id = run.ids()[0];
    tx.commit().await.unwrap();
    drop(tx);
    let mut choosing = begin(&h).await;
    let mut posting = begin(&h).await;
    let line: i64 = posting
        .query(
            "SELECT id::int8 FROM account_currency_revaluation_line \
             WHERE payment_item_id IS NOT NULL",
            &[],
        )
        .await
        .unwrap()[0]
        .get(0);
    let line = choosing
        .env()
        .with_company(b.company)
        .unwrap()
        .records("account.currency.revaluation.line")
        .unwrap()
        .browse([line])
        .unwrap();
    line.write(
        &mut choosing,
        RawVals::new().set_cell("included", Cell::Bool(true)),
    )
    .await
    .unwrap();
    choosing.commit().await.unwrap();
    let run = posting
        .env()
        .with_company(b.company)
        .unwrap()
        .records("account.currency.revaluation")
        .unwrap()
        .browse([id])
        .unwrap();
    let refused = run
        .call::<(), ()>(&mut posting, "action_post", ())
        .await
        .unwrap_err();
    assert_eq!(refused.kind(), ErrorKind::Concurrency, "{refused}");
    posting.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}

#[tokio::test]
async fn two_sessions_post_one_revaluation() {
    let h = harness().await;
    let mut tx = begin(&h).await;
    let b = books(&mut tx).await;
    rate(&mut tx, &b, year_end(), "16500").await;
    let trade = (b.company, b.receivable);
    item(&mut tx, &b, trade, ymd(2023, 12, 5), "100", "16000").await;
    let mut runs = Vec::new();
    for _ in 0..2 {
        let run = draft(&mut tx, b.company, year_end()).await;
        act(&mut tx, &run, "action_compute").await.unwrap();
        runs.push(run.ids()[0]);
    }
    tx.commit().await.unwrap();
    drop(tx);
    let mut first = begin(&h).await;
    let mut second = begin(&h).await;
    for tx in [&mut first, &mut second] {
        // both sessions see two drafts
        tx.query("SELECT count(*) FROM account_currency_revaluation", &[])
            .await
            .unwrap();
    }
    let run = |tx: &Transaction, id: i64| {
        tx.env()
            .with_company(b.company)
            .unwrap()
            .records("account.currency.revaluation")
            .unwrap()
            .browse([id])
            .unwrap()
    };
    let mine = run(&first, runs[0]);
    mine.call::<(), ()>(&mut first, "action_post", ())
        .await
        .unwrap();
    let theirs = run(&second, runs[1]);
    let (committed, refused) = tokio::join!(
        async {
            tokio::time::sleep(std::time::Duration::from_millis(500)).await;
            first.commit().await
        },
        theirs.call::<(), ()>(&mut second, "action_post", ())
    );
    committed.unwrap();
    let refused = refused.unwrap_err();
    assert_eq!(refused.kind(), ErrorKind::Concurrency, "{refused}");
    second.rollback().await.unwrap();
    let mut tx = begin(&h).await;
    assert_eq!(
        in_month(&mut tx, b.unrealised_gain, ymd(2023, 12, 1)).await,
        dec("-50000")
    );
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}
