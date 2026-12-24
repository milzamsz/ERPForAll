// SPDX-License-Identifier: MIT OR Apache-2.0
//! Realised exchange differences: a receivable or payable settled in its currency at another rate
//! than it was booked at closes in both currencies, and the difference is posted.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "tests"
)]

use erp_addon_account::fiscal::calendar::FiscalYearEnd;
use erp_addon_account::fiscal::ensure_periods_with;
use erp_addon_account::fiscal::settings::FiscalCalendar;
use erp_addon_account::fiscal::status::{
    LockOutcome, PeriodSet, hard_lock_begin, hard_lock_complete,
};
use erp_addon_account::locking::{LockField, LockPatch, change_lock_dates};
use erp_addon_account::reconcile::{reconcile_lines, unreconcile_partials};
use erp_sdk::prelude::*;
use erp_sdk::{BeginOptions, Command, ErrorKind, Isolation, OperationIdentity, SUPERUSER_ID};
use erp_testkit::Harness;

#[path = "support/external_ids.rs"]
mod external_ids;
#[path = "support/posting_groups.rs"]
mod posting_groups;

fn text(value: &str) -> Cell {
    Cell::Str(value.into())
}

fn dec(value: &str) -> Decimal {
    value.parse().unwrap()
}

fn d(m: u32, day: u32) -> Date {
    Date::from_ymd(2024, m, day).unwrap()
}

struct Books {
    company: i64,
    home: i64,
    foreign: i64,
    journal: i64,
    receivable: i64,
    payable: i64,
    bank: i64,
    gain: i64,
    loss: i64,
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
                    .set_cell("account_type", text(kind))
                    .set_cell(
                        "reconcile",
                        Cell::Bool(matches!(kind, "asset_receivable" | "liability_payable")),
                    ),
            ],
        )
        .await
        .unwrap()
        .ids()[0]
}

/// A rupiah company that also trades in dollars.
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
    let receivable = account(tx, company, "1100", "asset_receivable").await;
    let payable = account(tx, company, "2100", "liability_payable").await;
    let bank = account(tx, company, "1010", "asset_cash").await;
    let gain = account(tx, company, "7100", "income_other").await;
    let loss = account(tx, company, "7200", "expense").await;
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
        receivable,
        payable,
        bank,
        gain,
        loss,
    };
    configure(tx, &b, true).await;
    b
}

async fn configure(tx: &mut Transaction, b: &Books, set: bool) {
    let cell = |id: i64| if set { Cell::Id(id) } else { Cell::Null };
    tx.env()
        .records("res.company")
        .unwrap()
        .browse([b.company])
        .unwrap()
        .write(
            tx,
            RawVals::new()
                .set_cell("currency_exchange_journal_id", cell(b.journal))
                .set_cell("income_currency_exchange_account_id", cell(b.gain))
                .set_cell("expense_currency_exchange_account_id", cell(b.loss)),
        )
        .await
        .unwrap();
    tx.flush().await.unwrap();
}

/// Posts `usd` for exactly `balance` in the company currency.
async fn item_at(
    tx: &mut Transaction,
    b: &Books,
    (company, control, partner): (i64, i64, Option<i64>),
    date: Date,
    usd: &str,
    balance: &str,
) -> Records {
    entry_item(
        tx,
        b,
        (company, control, partner),
        date,
        Some(dec(usd)),
        dec(balance),
    )
    .await
}

/// Posts `usd` at `rate` on `control` against the bank and returns the control item. A positive
/// amount is a debit.
async fn item(
    tx: &mut Transaction,
    b: &Books,
    control: i64,
    date: Date,
    usd: &str,
    rate: &str,
) -> Records {
    let (usd, balance) = (dec(usd), dec(usd) * dec(rate));
    entry_item(tx, b, (b.company, control, None), date, Some(usd), balance).await
}

/// A posted two-item entry; without `usd` it is in the company currency.
async fn entry_item(
    tx: &mut Transaction,
    b: &Books,
    (company, control, partner): (i64, i64, Option<i64>),
    date: Date,
    usd: Option<Decimal>,
    balance: Decimal,
) -> Records {
    let env = tx.env().with_company(company).unwrap();
    let currency = if usd.is_some() { b.foreign } else { b.home };
    let usd = usd.unwrap_or(balance);
    let line = |account: i64, sign: Decimal| {
        Command::create(
            RawVals::new()
                .set_cell("account_id", Cell::Id(account))
                .set_cell("name", text("Trade"))
                .set_cell("partner_id", partner.map_or(Cell::Null, Cell::Id))
                .set_cell("currency_id", Cell::Id(currency))
                .set_cell("balance", Cell::Decimal(balance * sign))
                .set_cell("amount_currency", Cell::Decimal(usd * sign)),
        )
    };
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
                    .set_cell("currency_id", Cell::Id(currency))
                    .set_cell("date", Cell::Date(date))
                    .set_commands(
                        "line_ids",
                        vec![line(control, Decimal::ONE), line(b.bank, -Decimal::ONE)],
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

async fn settle(tx: &mut Transaction, one: &Records, other: &Records) -> Result<()> {
    let both = one.browse([one.ids()[0], other.ids()[0]])?;
    reconcile_lines(tx, &both).await
}

/// What stays open on `item`, in the company currency and in dollars.
async fn open(tx: &mut Transaction, item: &Records) -> (Decimal, Decimal) {
    let mut out = Vec::new();
    for field in ["amount_residual", "amount_residual_currency"] {
        match item.cell(tx, field).await.unwrap() {
            Cell::Decimal(value) => out.push(value.normalize()),
            other => panic!("{field}: {other:?}"),
        }
    }
    (out[0], out[1])
}

/// The posted balance of `account` in the company currency.
async fn balance(tx: &mut Transaction, account: i64) -> Decimal {
    tx.query(
        "SELECT COALESCE(SUM(balance), 0)::text FROM account_move_line \
         WHERE account_id = $1 AND parent_state = 'posted'",
        &[&account],
    )
    .await
    .unwrap()[0]
        .get::<_, String>(0)
        .parse::<Decimal>()
        .unwrap()
        .normalize()
}

/// Posted exchange entries linked to a match: (id, date).
async fn differences(tx: &mut Transaction) -> Vec<(i64, Date)> {
    tx.query(
        "SELECT m.id::int8, m.date FROM account_partial_reconcile p \
         JOIN account_move m ON m.id = p.exchange_move_id WHERE m.state = 'posted' ORDER BY m.id",
        &[],
    )
    .await
    .unwrap()
    .iter()
    .map(|row| (row.get(0), row.get(1)))
    .collect()
}

/// The upgrade flags only the foreign matches whose two sides gave up different foreign amounts.
#[tokio::test]
async fn the_upgrade_flags_earlier_matches_at_two_rates() {
    let h = harness().await;
    let mut tx = begin(&h).await;
    let b = books(&mut tx).await;
    let mut partials = Vec::new();
    for paid in ["16000", "16500"] {
        let invoice = item(&mut tx, &b, b.receivable, d(1, 10), "100", "16000").await;
        let payment = item(&mut tx, &b, b.receivable, d(1, 20), "-100", paid).await;
        settle(&mut tx, &invoice, &payment).await.unwrap();
        let id: i64 = tx
            .query(
                "SELECT id::int8 FROM account_partial_reconcile WHERE debit_move_id = $1 \
                 ORDER BY id LIMIT 1",
                &[&invoice.ids()[0]],
            )
            .await
            .unwrap()[0]
            .get(0);
        partials.push(id);
    }
    // What the earlier matching left behind for the second pair.
    tx.execute(
        "UPDATE account_partial_reconcile SET credit_amount_currency = 96.97, \
         exchange_move_id = NULL WHERE id = $1",
        &[&partials[1]],
    )
    .await
    .unwrap();
    for _ in 0..2 {
        tx.execute(
            include_str!("../migrations/1.49/post-flag_unposted_exchange_differences.sql"),
            &[],
        )
        .await
        .unwrap();
        let flagged: Vec<i64> = tx
            .query(
                "SELECT id::int8 FROM account_partial_reconcile WHERE unposted_difference",
                &[],
            )
            .await
            .unwrap()
            .iter()
            .map(|row| row.get(0))
            .collect();
        assert_eq!(flagged, [partials[1]]);
    }
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}

const CLOSED: (Decimal, Decimal) = (Decimal::ZERO, Decimal::ZERO);

#[tokio::test]
async fn a_full_settlement_at_another_rate_closes_both_items_and_posts_the_difference() {
    let h = harness().await;
    // (receivable?, booked rate, paid rate, gain or loss balance)
    for (receivable, paid, gain, loss) in [
        (true, "16500", "-50000", "0"),
        (true, "15500", "0", "50000"),
        (false, "16500", "0", "50000"),
        (false, "15500", "-50000", "0"),
    ] {
        let mut tx = begin(&h).await;
        let b = books(&mut tx).await;
        let (control, document, payment) = if receivable {
            (b.receivable, "100", "-100")
        } else {
            (b.payable, "-100", "100")
        };
        let document = item(&mut tx, &b, control, d(1, 10), document, "16000").await;
        let payment = item(&mut tx, &b, control, d(2, 20), payment, paid).await;
        settle(&mut tx, &document, &payment).await.unwrap();
        assert_eq!(open(&mut tx, &document).await, CLOSED);
        assert_eq!(open(&mut tx, &payment).await, CLOSED);
        assert_eq!(balance(&mut tx, control).await, Decimal::ZERO);
        assert_eq!(balance(&mut tx, b.gain).await, dec(gain));
        assert_eq!(balance(&mut tx, b.loss).await, dec(loss));
        let posted = differences(&mut tx).await;
        assert_eq!(posted.len(), 1);
        assert_eq!(posted[0].1, d(2, 20), "the later of the two dates");
        assert_eq!(
            document.cell(&mut tx, "full_reconcile_id").await.unwrap(),
            payment.cell(&mut tx, "full_reconcile_id").await.unwrap()
        );
        assert!(
            settle(&mut tx, &document, &payment).await.is_err(),
            "a repeated match is refused"
        );
        tx.rollback().await.unwrap();
    }
    h.cleanup().await.unwrap();
}

#[tokio::test]
async fn partial_payments_keep_the_open_amount_in_the_document_currency() {
    let h = harness().await;
    let mut tx = begin(&h).await;
    let b = books(&mut tx).await;
    let invoice = item(&mut tx, &b, b.receivable, d(1, 10), "100", "16000").await;
    let first = item(&mut tx, &b, b.receivable, d(1, 20), "-40", "16500").await;
    settle(&mut tx, &invoice, &first).await.unwrap();
    assert_eq!(open(&mut tx, &first).await, CLOSED);
    assert_eq!(open(&mut tx, &invoice).await, (dec("960000"), dec("60")));
    assert_eq!(balance(&mut tx, b.gain).await, dec("-20000"));

    // Later at the booked rate: no difference, no entry.
    let second = item(&mut tx, &b, b.receivable, d(1, 25), "-10", "16000").await;
    settle(&mut tx, &invoice, &second).await.unwrap();
    assert_eq!(open(&mut tx, &invoice).await, (dec("800000"), dec("50")));
    assert_eq!(differences(&mut tx).await.len(), 1);

    let last = item(&mut tx, &b, b.receivable, d(1, 30), "-50", "15000").await;
    settle(&mut tx, &invoice, &last).await.unwrap();
    assert_eq!(open(&mut tx, &invoice).await, CLOSED);
    assert_eq!(open(&mut tx, &last).await, CLOSED);
    assert_eq!(balance(&mut tx, b.receivable).await, Decimal::ZERO);
    assert_eq!(balance(&mut tx, b.loss).await, dec("50000"));
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}

#[tokio::test]
async fn removing_a_match_reverses_its_difference_and_a_new_match_posts_it_again() {
    let h = harness().await;
    for named in [0_usize, 1] {
        let mut tx = begin(&h).await;
        let b = books(&mut tx).await;
        let invoice = item(&mut tx, &b, b.receivable, d(1, 10), "100", "16000").await;
        let payment = item(&mut tx, &b, b.receivable, d(1, 20), "-100", "16500").await;
        settle(&mut tx, &invoice, &payment).await.unwrap();
        let entry = differences(&mut tx).await[0].0;
        let partials: Vec<i64> = tx
            .query(
                "SELECT id::int8 FROM account_partial_reconcile ORDER BY id",
                &[],
            )
            .await
            .unwrap()
            .iter()
            .map(|row| row.get(0))
            .collect();
        assert_eq!(partials.len(), 2, "the settlement and its difference");
        // Naming either of the two removes both.
        let named = tx
            .env()
            .with_company(b.company)
            .unwrap()
            .records("account.partial.reconcile")
            .unwrap()
            .browse([partials[named]])
            .unwrap();
        unreconcile_partials(&mut tx, &named).await.unwrap();
        assert_eq!(open(&mut tx, &invoice).await, (dec("1600000"), dec("100")));
        assert_eq!(
            open(&mut tx, &payment).await,
            (dec("-1650000"), dec("-100"))
        );
        assert!(differences(&mut tx).await.is_empty());
        assert_eq!(balance(&mut tx, b.gain).await, Decimal::ZERO);
        let kept: String = tx
            .query(
                "SELECT state::text FROM account_move WHERE id = $1",
                &[&entry],
            )
            .await
            .unwrap()[0]
            .get(0);
        assert_eq!(kept, "posted", "the entry is reversed, not deleted");

        settle(&mut tx, &invoice, &payment).await.unwrap();
        assert_eq!(open(&mut tx, &invoice).await, CLOSED);
        assert_eq!(open(&mut tx, &payment).await, CLOSED);
        assert_eq!(balance(&mut tx, b.gain).await, dec("-50000"));
        assert_eq!(balance(&mut tx, b.receivable).await, Decimal::ZERO);
        tx.rollback().await.unwrap();
    }
    h.cleanup().await.unwrap();
}

#[tokio::test]
async fn a_difference_without_its_settings_is_refused_and_an_equal_rate_needs_none() {
    let h = harness().await;
    let mut tx = begin(&h).await;
    let b = books(&mut tx).await;
    configure(&mut tx, &b, false).await;
    let invoice = item(&mut tx, &b, b.receivable, d(1, 10), "100", "16000").await;
    let payment = item(&mut tx, &b, b.receivable, d(1, 20), "-100", "16500").await;
    let error = tx
        .savepoint(async |tx| settle(tx, &invoice, &payment).await)
        .await
        .unwrap_err();
    assert_eq!(error.kind(), ErrorKind::UserError, "{error}");
    assert!(
        error.to_string().contains("exchange difference journal"),
        "{error}"
    );
    assert_eq!(open(&mut tx, &invoice).await, (dec("1600000"), dec("100")));
    let same = item(&mut tx, &b, b.receivable, d(1, 20), "-100", "16000").await;
    settle(&mut tx, &invoice, &same).await.unwrap();
    assert_eq!(open(&mut tx, &invoice).await, CLOSED);
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}

#[tokio::test]
async fn a_lock_date_moves_the_difference_to_the_first_open_month() {
    let h = harness().await;
    let mut tx = begin(&h).await;
    let b = books(&mut tx).await;
    let invoice = item(&mut tx, &b, b.receivable, d(1, 10), "100", "16000").await;
    let payment = item(&mut tx, &b, b.receivable, d(1, 20), "-100", "16500").await;
    change_lock_dates(
        &mut tx,
        b.company,
        &LockPatch::new().set(LockField::Hard, Some(d(1, 31))),
    )
    .await
    .unwrap();
    settle(&mut tx, &invoice, &payment).await.unwrap();
    assert_eq!(open(&mut tx, &payment).await, CLOSED);
    assert_eq!(differences(&mut tx).await[0].1, d(2, 29));
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}

async fn settle_all(tx: &mut Transaction, items: &[&Records]) -> Result<()> {
    let all = items[0].browse(items.iter().map(|item| item.ids()[0]))?;
    reconcile_lines(tx, &all).await
}

#[tokio::test]
async fn a_company_currency_item_in_the_selection_does_not_hide_the_difference() {
    let h = harness().await;
    let mut tx = begin(&h).await;
    let b = books(&mut tx).await;
    let invoice = item(&mut tx, &b, b.receivable, d(1, 10), "100", "16000").await;
    let payment = item(&mut tx, &b, b.receivable, d(1, 20), "-100", "16500").await;
    let trade = (b.company, b.receivable, None);
    let credit = entry_item(&mut tx, &b, trade, d(1, 25), None, dec("-10000")).await;
    let debit = entry_item(&mut tx, &b, trade, d(1, 26), None, dec("4000")).await;
    settle_all(&mut tx, &[&invoice, &payment, &credit, &debit])
        .await
        .unwrap();
    assert_eq!(open(&mut tx, &invoice).await, CLOSED);
    assert_eq!(open(&mut tx, &payment).await, CLOSED);
    assert_eq!(open(&mut tx, &debit).await, CLOSED);
    assert_eq!(open(&mut tx, &credit).await, (dec("-6000"), dec("-6000")));
    assert_eq!(balance(&mut tx, b.gain).await, dec("-50000"));
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}

#[tokio::test]
async fn several_payable_items_settle_in_their_currency() {
    let h = harness().await;
    let mut tx = begin(&h).await;
    let b = books(&mut tx).await;
    let mut partners = Vec::new();
    for name in ["First vendor", "Second vendor"] {
        let id: i64 = tx
            .env()
            .records("res.partner")
            .unwrap()
            .create(&mut tx, vec![RawVals::new().set_cell("name", text(name))])
            .await
            .unwrap()
            .ids()[0];
        partners.push(id);
    }
    let mut open_items = Vec::new();
    for (partner, usd, value) in [
        (0, "-100", "-1600000"),
        (1, "-50", "-800000"),
        (0, "40", "660000"),
        (0, "20", "310000"),
        (1, "50", "790000"),
    ] {
        let trade = (b.company, b.payable, Some(partners[partner]));
        open_items.push(item_at(&mut tx, &b, trade, d(1, 10), usd, value).await);
    }
    for vendor in [&[0, 2, 3][..], &[1, 4]] {
        let selection: Vec<&Records> = vendor.iter().map(|&i: &usize| &open_items[i]).collect();
        settle_all(&mut tx, &selection).await.unwrap();
    }
    // First vendor: 40 at 16,500 (loss 20,000) and 20 at 15,500 (gain 10,000) of 100 at 16,000.
    assert_eq!(
        open(&mut tx, &open_items[0]).await,
        (dec("-640000"), dec("-40"))
    );
    for settled in &open_items[1..] {
        assert_eq!(open(&mut tx, settled).await, CLOSED);
    }
    assert_eq!(balance(&mut tx, b.loss).await, dec("20000"));
    assert_eq!(balance(&mut tx, b.gain).await, dec("-20000"));
    assert_eq!(balance(&mut tx, b.payable).await, dec("-640000"));
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}

#[tokio::test]
async fn the_rounding_of_a_part_is_not_an_exchange_difference() {
    let h = harness().await;
    let mut tx = begin(&h).await;
    let b = books(&mut tx).await;
    configure(&mut tx, &b, false).await;
    // One rate, 0.92345: 100 is 92.35 and 50 is 46.17, half of 92.35 rounds to 46.18.
    let trade = (b.company, b.receivable, None);
    let invoice = item_at(&mut tx, &b, trade, d(1, 10), "100", "92.35").await;
    let payment = item_at(&mut tx, &b, trade, d(1, 20), "-50", "-46.17").await;
    settle(&mut tx, &invoice, &payment).await.unwrap();
    assert_eq!(open(&mut tx, &payment).await, CLOSED);
    assert_eq!(open(&mut tx, &invoice).await, (dec("46.18"), dec("50")));
    assert!(differences(&mut tx).await.is_empty());
    // Ten payments at the invoice's rate, 1.004: none of them realises a difference on the way.
    let invoice = item_at(&mut tx, &b, trade, d(1, 10), "10", "10.04").await;
    for paid in 1..10 {
        let payment = item_at(&mut tx, &b, trade, d(1, 20), "-1", "-1").await;
        settle(&mut tx, &invoice, &payment).await.unwrap();
        assert_eq!(
            open(&mut tx, &invoice).await,
            (
                (dec("10.04") - Decimal::from(paid)).normalize(),
                Decimal::from(10 - paid)
            )
        );
    }
    assert!(differences(&mut tx).await.is_empty());
    // Half of 100.00 is 50.00 without rounding: 50.01 is another rate and is posted.
    configure(&mut tx, &b, true).await;
    let invoice = item_at(&mut tx, &b, trade, d(1, 10), "100", "100").await;
    let payment = item_at(&mut tx, &b, trade, d(1, 20), "-50", "-50.01").await;
    settle(&mut tx, &invoice, &payment).await.unwrap();
    assert_eq!(open(&mut tx, &payment).await, CLOSED);
    assert_eq!(open(&mut tx, &invoice).await, (dec("50"), dec("50")));
    assert_eq!(balance(&mut tx, b.gain).await, dec("-0.01"));
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}

/// A foreign unit worth less than the company's smallest one can stay open alone. It still counts
/// as open and is settled by the next payment.
#[tokio::test]
async fn a_foreign_remainder_without_company_value_stays_open_until_it_is_paid() {
    let h = harness().await;
    let mut tx = begin(&h).await;
    let b = books(&mut tx).await;
    let trade = (b.company, b.receivable, None);
    let invoice = item_at(&mut tx, &b, trade, d(1, 10), "150000", "10").await;
    let first = item_at(&mut tx, &b, trade, d(1, 20), "-149990", "-10").await;
    settle(&mut tx, &invoice, &first).await.unwrap();
    assert_eq!(open(&mut tx, &invoice).await, (Decimal::ZERO, dec("10")));
    let last = item_at(&mut tx, &b, trade, d(1, 25), "-10", "0").await;
    settle(&mut tx, &invoice, &last).await.unwrap();
    assert_eq!(open(&mut tx, &invoice).await, CLOSED);
    assert_eq!(open(&mut tx, &last).await, CLOSED);
    assert!(differences(&mut tx).await.is_empty());
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}

#[tokio::test]
async fn a_branch_posts_with_the_settings_of_its_parent() {
    let h = harness().await;
    let mut tx = begin(&h).await;
    let b = books(&mut tx).await;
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
    let trade = (branch, b.receivable, None);
    let invoice = item_at(&mut tx, &b, trade, d(1, 10), "100", "1600000").await;
    let payment = item_at(&mut tx, &b, trade, d(1, 20), "-100", "-1650000").await;
    settle(&mut tx, &invoice, &payment).await.unwrap();
    assert_eq!(open(&mut tx, &payment).await, CLOSED);
    let company: i64 = tx
        .query(
            "SELECT m.company_id::int8 FROM account_partial_reconcile p \
             JOIN account_move m ON m.id = p.exchange_move_id",
            &[],
        )
        .await
        .unwrap()[0]
        .get(0);
    assert_eq!(company, branch, "the difference belongs to the branch");
    assert_eq!(balance(&mut tx, b.gain).await, dec("-50000"));
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}

#[tokio::test]
async fn a_hard_locked_period_moves_the_difference_and_its_reversal() {
    let h = harness().await;
    let mut tx = begin(&h).await;
    let b = books(&mut tx).await;
    tx.commit().await.unwrap();
    drop(tx);
    ensure_periods_with(
        h.orm(),
        BeginOptions::new(SUPERUSER_ID),
        &FiscalCalendar::new(FiscalYearEnd::new(31, 12).unwrap(), 12).unwrap(),
        b.company,
        d(1, 1),
        d(3, 31),
    )
    .await
    .unwrap();
    let mut tx = begin(&h).await;
    let mut pairs = Vec::new();
    for _ in 0..2 {
        let invoice = item(&mut tx, &b, b.receivable, d(1, 10), "100", "16000").await;
        let payment = item(&mut tx, &b, b.receivable, d(1, 20), "-100", "16500").await;
        pairs.push([invoice.ids()[0], payment.ids()[0]]);
    }
    // One pair is matched before the lock, the other after it.
    let lines = |tx: &Transaction, ids: [i64; 2]| {
        tx.env()
            .with_company(b.company)
            .unwrap()
            .records("account.move.line")
            .unwrap()
            .browse(ids)
            .unwrap()
    };
    let early = lines(&tx, pairs[0]);
    reconcile_lines(&mut tx, &early).await.unwrap();
    change_lock_dates(
        &mut tx,
        b.company,
        &LockPatch::new().set(LockField::FiscalYear, Some(d(1, 31))),
    )
    .await
    .unwrap();
    let january: i64 = tx
        .query(
            "SELECT id::int8 FROM account_fiscal_period WHERE company_id = $1 AND date_from = $2",
            &[&b.company, &d(1, 1)],
        )
        .await
        .unwrap()[0]
        .get(0);
    let set = PeriodSet::of(&mut tx, january).await.unwrap();
    let run = hard_lock_begin(&mut tx, &set).await.unwrap();
    tx.commit().await.unwrap();
    drop(tx);
    let mut tx = h
        .orm()
        .begin_opts(
            BeginOptions::new(SUPERUSER_ID)
                .isolation(Isolation::ReadCommitted)
                .operation_identity(OperationIdentity::generate().unwrap()),
        )
        .await
        .unwrap();
    assert_eq!(
        hard_lock_complete(&mut tx, &run).await.unwrap(),
        LockOutcome::Applied
    );
    tx.commit().await.unwrap();
    drop(tx);

    let mut tx = begin(&h).await;
    let late = lines(&tx, pairs[1]);
    reconcile_lines(&mut tx, &late).await.unwrap();
    let posted = differences(&mut tx).await;
    assert_eq!(posted.len(), 2);
    assert_eq!(
        [posted[0].1, posted[1].1],
        [d(1, 20), d(2, 29)],
        "only the entry posted after the lock moves"
    );
    let early = lines(&tx, pairs[0]);
    early
        .call::<(), ()>(&mut tx, "remove_move_reconcile", ())
        .await
        .unwrap();
    assert_eq!(
        balance(&mut tx, b.gain).await,
        dec("-50000"),
        "one of the two gains is reversed"
    );
    let reversed_on: Date = tx
        .query(
            "SELECT max(m.date) FROM account_move m JOIN account_move_line l ON l.move_id = m.id \
             WHERE l.account_id = $1 AND l.balance > 0 AND m.state = 'posted'",
            &[&b.gain],
        )
        .await
        .unwrap()[0]
        .get(0);
    assert_eq!(reversed_on, d(2, 29), "in the first open month");
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}

#[tokio::test]
async fn an_exchange_entry_is_not_reversed_by_hand() {
    let h = harness().await;
    let mut tx = begin(&h).await;
    let b = books(&mut tx).await;
    let invoice = item(&mut tx, &b, b.receivable, d(1, 10), "100", "16000").await;
    let payment = item(&mut tx, &b, b.receivable, d(1, 20), "-100", "16500").await;
    settle(&mut tx, &invoice, &payment).await.unwrap();
    let entry = differences(&mut tx).await[0].0;
    let wizard = tx
        .env()
        .with_company(b.company)
        .unwrap()
        .records("account.move.reversal")
        .unwrap()
        .create(
            &mut tx,
            vec![RawVals::new().set_cell("move_id", Cell::Id(entry))],
        )
        .await
        .unwrap();
    let error = wizard
        .call::<(), Value>(&mut tx, "reverse_moves", ())
        .await
        .unwrap_err();
    assert!(error.to_string().contains("Remove the match"), "{error}");
    // the button on the journal entry goes the same way
    let entry = tx
        .env()
        .with_company(b.company)
        .unwrap()
        .records("account.move")
        .unwrap()
        .browse([entry])
        .unwrap();
    let error = entry
        .call::<(), Value>(&mut tx, "action_reverse", ())
        .await
        .unwrap_err();
    assert!(error.to_string().contains("Remove the match"), "{error}");
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}

#[tokio::test]
async fn two_sessions_match_the_same_items_once() {
    let h = harness().await;
    let mut tx = begin(&h).await;
    let b = books(&mut tx).await;
    let invoice = item(&mut tx, &b, b.receivable, d(1, 10), "100", "16000").await;
    let payment = item(&mut tx, &b, b.receivable, d(1, 20), "-100", "16500").await;
    let ids = [invoice.ids()[0], payment.ids()[0]];
    tx.commit().await.unwrap();
    drop(tx);
    let mut first = begin(&h).await;
    let mut second = begin(&h).await;
    for tx in [&mut first, &mut second] {
        // both sessions see the items open
        tx.query("SELECT count(*) FROM account_partial_reconcile", &[])
            .await
            .unwrap();
    }
    let lines = |tx: &Transaction| {
        tx.env()
            .with_company(b.company)
            .unwrap()
            .records("account.move.line")
            .unwrap()
            .browse(ids)
            .unwrap()
    };
    let mine = lines(&first);
    reconcile_lines(&mut first, &mine).await.unwrap();
    // The second match starts while the first is still open and waits for its locks.
    let theirs = lines(&second);
    let (committed, refused) = tokio::join!(
        async {
            tokio::time::sleep(std::time::Duration::from_millis(500)).await;
            first.commit().await
        },
        reconcile_lines(&mut second, &theirs)
    );
    committed.unwrap();
    let refused = refused.unwrap_err();
    assert_eq!(refused.kind(), ErrorKind::Concurrency, "{refused}");
    second.rollback().await.unwrap();
    // The retry reads the committed match and posts nothing.
    let mut tx = begin(&h).await;
    let again = lines(&tx);
    let refused = tx
        .savepoint(async |tx| reconcile_lines(tx, &again).await)
        .await
        .unwrap_err();
    assert!(refused.to_string().contains("already"), "{refused}");
    assert_eq!(differences(&mut tx).await.len(), 1);
    assert_eq!(balance(&mut tx, b.gain).await, dec("-50000"));
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}
