// SPDX-License-Identifier: MIT OR Apache-2.0
//! Lock dates at posting, account side. A soft lock date re-dates a draft past the locked range; a
//! hard-locked period and a hard lock date refuse the posting. Automatic schedules are re-dated by
//! both kinds of lock date.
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

fn amount(value: &str) -> Cell {
    Cell::Decimal(value.parse().unwrap())
}

fn dec(value: &str) -> Decimal {
    value.parse().unwrap()
}

fn cell_decimal(value: Cell) -> Decimal {
    match value {
        Cell::Decimal(value) => value,
        other => panic!("expected a decimal cell, got {other:?}"),
    }
}

fn d(y: i32, m: u32, day: u32) -> Date {
    Date::from_ymd(y, m, day).unwrap()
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

/// A superuser transaction with the operation identity the audited lock-date setter needs.
async fn begin(h: &Harness) -> Transaction {
    h.orm()
        .begin_opts(
            BeginOptions::new(SUPERUSER_ID)
                .operation_identity(OperationIdentity::generate().unwrap()),
        )
        .await
        .unwrap()
}

fn calendar() -> FiscalCalendar {
    FiscalCalendar::new(FiscalYearEnd::new(31, 12).unwrap(), 12).unwrap()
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

/// A company with a cash and an equity account and one general journal, committed.
async fn books(h: &Harness) -> (i64, i64, i64, i64) {
    let mut tx = h.begin().await.unwrap();
    posting_groups::seed(&mut tx, false).await;
    let rows = tx
        .query("SELECT id::int8 FROM res_currency ORDER BY id LIMIT 1", &[])
        .await
        .unwrap();
    let currency = match rows.first() {
        Some(row) => row.get(0),
        None => erp_testkit::fixtures::seed_currency_in(&mut tx)
            .await
            .unwrap(),
    };
    let company = tx
        .env()
        .records("res.company")
        .unwrap()
        .create(
            &mut tx,
            vec![
                RawVals::new()
                    .set_cell("name", text("Controlled entity"))
                    .set_cell("currency_id", Cell::Id(currency)),
            ],
        )
        .await
        .unwrap()
        .ids()[0];
    let cash = account(&mut tx, company, "1010", "asset_cash").await;
    let capital = account(&mut tx, company, "3010", "equity").await;
    let journal: i64 = tx
        .query(
            "INSERT INTO account_journal (name, code, active, type, company_id, sequence, \
             refund_sequence, payment_sequence, sequence_reset, sequence_padding, color, \
             show_on_dashboard, default_account_id) \
             VALUES (jsonb_build_object('en_US', $2::text), $2::text, true, 'general', $1, 10, \
             false, false, 'month', 4, 0, true, $3) RETURNING id::int8",
            &[&company, &"GEN", &cash],
        )
        .await
        .unwrap()[0]
        .get(0);
    tx.commit().await.unwrap();
    drop(tx);
    (company, cash, capital, journal)
}

async fn periods(h: &Harness, company: i64) {
    ensure_periods_with(
        h.orm(),
        BeginOptions::new(SUPERUSER_ID),
        &calendar(),
        company,
        d(2024, 1, 1),
        d(2024, 3, 31),
    )
    .await
    .unwrap();
}

async fn period_id(tx: &mut Transaction, company: i64, from: Date) -> i64 {
    tx.query(
        "SELECT id::int8 FROM account_fiscal_period WHERE company_id = $1 AND date_from = $2",
        &[&company, &from],
    )
    .await
    .unwrap()[0]
        .get(0)
}

/// A balanced two-line draft dated `date`.
async fn draft(
    tx: &mut Transaction,
    company: i64,
    journal: i64,
    cash: i64,
    capital: i64,
    date: Date,
) -> Records {
    let env = tx.env().with_company(company).unwrap();
    env.records("account.move")
        .unwrap()
        .create(
            tx,
            vec![
                RawVals::new()
                    .set_cell("move_type", text("entry"))
                    .set_cell("journal_id", Cell::Id(journal))
                    .set_cell("date", Cell::Date(date))
                    .set_commands(
                        "line_ids",
                        vec![
                            Command::create(
                                RawVals::new()
                                    .set_cell("account_id", Cell::Id(cash))
                                    .set_cell("name", text("Cash received"))
                                    .set_cell("debit", amount("100.00"))
                                    .set_cell("credit", amount("0")),
                            ),
                            Command::create(
                                RawVals::new()
                                    .set_cell("account_id", Cell::Id(capital))
                                    .set_cell("name", text("Capital"))
                                    .set_cell("debit", amount("0"))
                                    .set_cell("credit", amount("100.00")),
                            ),
                        ],
                    ),
            ],
        )
        .await
        .unwrap()
}

/// Close January and hard lock the period with its two-step run, committed.
async fn hard_lock_january(h: &Harness, company: i64) {
    let mut tx = begin(h).await;
    change_lock_dates(
        &mut tx,
        company,
        &LockPatch::new().set(LockField::FiscalYear, Some(d(2024, 1, 31))),
    )
    .await
    .unwrap();
    let january = period_id(&mut tx, company, d(2024, 1, 1)).await;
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
}

/// A soft lock date re-dates the posting past the latest violated lock; it does not refuse it.
/// Native behaviour.
#[tokio::test]
async fn a_soft_lock_date_redates_a_posting_instead_of_refusing_it() {
    let h = harness().await;
    let (company, cash, capital, journal) = books(&h).await;
    periods(&h, company).await;
    let mut tx = begin(&h).await;
    change_lock_dates(
        &mut tx,
        company,
        &LockPatch::new().set(LockField::FiscalYear, Some(d(2024, 1, 31))),
    )
    .await
    .unwrap();
    let mv = draft(&mut tx, company, journal, cash, capital, d(2024, 1, 20)).await;
    mv.call::<(), ()>(&mut tx, "action_post", ()).await.unwrap();
    assert_eq!(
        mv.cell(&mut tx, "state").await.unwrap(),
        text("posted"),
        "a soft lock re-dates the entry, it does not refuse it"
    );
    // Native `shifted_date`: the entry moves into the first open month and, because that month is
    // in the past, lands on the month's last day.
    assert_eq!(
        mv.cell(&mut tx, "date").await.unwrap(),
        Cell::Date(d(2024, 2, 29)),
        "the last day of the first open month"
    );
    tx.rollback().await.unwrap();
    drop(tx);
    h.cleanup().await.unwrap();
}

/// A hard-locked period refuses the posting; the lock truly binds.
#[tokio::test]
async fn a_hard_locked_period_refuses_the_posting() {
    let h = harness().await;
    let (company, cash, capital, journal) = books(&h).await;
    periods(&h, company).await;

    hard_lock_january(&h, company).await;

    let mut tx = begin(&h).await;
    let mv = draft(&mut tx, company, journal, cash, capital, d(2024, 1, 20)).await;
    let error = mv
        .call::<(), ()>(&mut tx, "action_post", ())
        .await
        .unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Validation, "{error}");
    assert!(
        error.to_string().contains("hard lock"),
        "the refusal names the hard lock: {error}"
    );
    tx.rollback().await.unwrap();
    drop(tx);
    h.cleanup().await.unwrap();
}

#[tokio::test]
async fn locked_postings_keep_their_statement_classification() {
    let h = harness().await;
    let (company, cash, _, journal) = books(&h).await;
    periods(&h, company).await;
    let mut tx = begin(&h).await;
    let used = account(&mut tx, company, "61101", "expense").await;
    let unused = account(&mut tx, company, "61102", "expense").await;
    let entry = draft(&mut tx, company, journal, used, cash, d(2024, 1, 20)).await;
    entry
        .call::<_, ()>(&mut tx, "action_post", ())
        .await
        .unwrap();
    change_lock_dates(
        &mut tx,
        company,
        &LockPatch::new().set(LockField::FiscalYear, Some(d(2024, 1, 31))),
    )
    .await
    .unwrap();
    let accounts = tx
        .env()
        .with_company(company)
        .unwrap()
        .records("account.account")
        .unwrap();
    let classify = |kind| RawVals::new().set_cell("account_type", text(kind));
    let expense = accounts.browse([used]).unwrap();
    let err = expense
        .write(&mut tx, classify("asset_current"))
        .await
        .unwrap_err();
    assert!(
        err.message().contains("Cannot change the account type"),
        "{err}"
    );
    assert_eq!(
        expense.cell(&mut tx, "account_type").await.unwrap(),
        text("expense")
    );
    expense.write(&mut tx, classify("expense")).await.unwrap();
    accounts
        .browse([unused])
        .unwrap()
        .write(&mut tx, classify("asset_current"))
        .await
        .unwrap();
    tx.rollback().await.unwrap();
    drop(tx);
    h.cleanup().await.unwrap();
}

/// A posting on or before the hard lock date is refused and leaves the whole batch a draft. The day
/// after the lock posts on its own date.
#[tokio::test]
async fn a_hard_lock_date_set_through_the_lock_setter_refuses_the_posting() {
    let h = harness().await;
    let (company, cash, capital, journal) = books(&h).await;
    periods(&h, company).await;
    let mut tx = begin(&h).await;
    // No draft exists on or before the date, so the hard activation is accepted.
    change_lock_dates(
        &mut tx,
        company,
        &LockPatch::new().set(LockField::Hard, Some(d(2024, 1, 31))),
    )
    .await
    .unwrap();
    let open = draft(&mut tx, company, journal, cash, capital, d(2024, 2, 1)).await;
    for day in [20, 31] {
        let locked = draft(&mut tx, company, journal, cash, capital, d(2024, 1, day)).await;
        let batch = tx
            .env()
            .with_company(company)
            .unwrap()
            .records("account.move")
            .unwrap()
            .browse([locked.ids()[0], open.ids()[0]])
            .unwrap();
        let error = tx
            .savepoint(async |tx| batch.call::<(), ()>(tx, "action_post", ()).await)
            .await
            .unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Validation, "{error}");
        assert!(
            error.to_string().contains("hard lock date 2024-01-31"),
            "the refusal names the hard lock: {error}"
        );
        for entry in [&locked, &open] {
            assert_eq!(entry.cell(&mut tx, "state").await.unwrap(), text("draft"));
        }
        assert_eq!(
            locked.cell(&mut tx, "date").await.unwrap(),
            Cell::Date(d(2024, 1, day))
        );
    }
    open.call::<(), ()>(&mut tx, "action_post", ())
        .await
        .unwrap();
    assert_eq!(
        open.cell(&mut tx, "date").await.unwrap(),
        Cell::Date(d(2024, 2, 1))
    );
    tx.rollback().await.unwrap();
    drop(tx);
    h.cleanup().await.unwrap();
}

/// The fixed-asset feature group is declared by the settings fixture; the feature gate also reads
/// the internal-user link, which a harness without data files does not install.
async fn allow_fixed_assets(tx: &mut Transaction) {
    let rows = tx
        .query(
            "SELECT res_id::int8 FROM ir_model_data \
             WHERE (module = 'base' AND name = 'group_user') \
                OR (module = 'account' AND name = 'group_asset_cip') \
             ORDER BY module DESC, name",
            &[],
        )
        .await
        .unwrap();
    assert_eq!(rows.len(), 2, "the settings fixture declares both groups");
    let user = rows[0].get::<_, i64>(0);
    let asset = rows[1].get::<_, i64>(0);
    tx.execute(
        "INSERT INTO res_groups_implied_rel (gid, hid) VALUES ($1, $2) \
         ON CONFLICT DO NOTHING",
        &[&user, &asset],
    )
    .await
    .unwrap();
}

/// Native asset depreciation under a hard lock date: the schedule keeps its own date, while the
/// posted entry is re-dated out of the hard range and books the scheduled amount.
#[tokio::test]
async fn asset_depreciation_under_a_hard_lock_date_posts_outside_the_locked_range() {
    depreciation_under_a_hard_lock(false).await;
}

#[tokio::test]
async fn asset_depreciation_of_a_hard_locked_period_posts_in_the_next_open_one() {
    depreciation_under_a_hard_lock(true).await;
}

async fn depreciation_under_a_hard_lock(period: bool) {
    let h = harness().await;
    let (company, _cash, _capital, journal) = books(&h).await;
    periods(&h, company).await;
    let mut tx = begin(&h).await;
    allow_fixed_assets(&mut tx).await;
    // The raw currency fixture writes no computed `decimal_places`; the asset schedule reads it.
    tx.execute(
        "UPDATE res_currency SET decimal_places = 2 \
         WHERE id = (SELECT currency_id FROM res_company WHERE id = $1)",
        &[&company],
    )
    .await
    .unwrap();

    let fixed = account(&mut tx, company, "1510", "asset_fixed").await;
    let accumulated = account(&mut tx, company, "1519", "asset_non_current").await;
    let expense = account(&mut tx, company, "6810", "expense_depreciation").await;
    let asset = tx
        .env()
        .with_company(company)
        .unwrap()
        .records("account.asset")
        .unwrap()
        .create(
            &mut tx,
            vec![
                RawVals::new()
                    .set_cell("name", text("Depreciable press"))
                    .set_cell("company_id", Cell::Id(company))
                    .set_cell("journal_id", Cell::Id(journal))
                    .set_cell("account_asset_id", Cell::Id(fixed))
                    .set_cell("account_depreciation_id", Cell::Id(accumulated))
                    .set_cell("account_depreciation_expense_id", Cell::Id(expense))
                    .set_cell("acquisition_date", Cell::Date(d(2024, 1, 1)))
                    .set_cell("original_value", amount("1200.00"))
                    .set_cell("salvage_value", amount("0"))
                    .set_cell("method_number", Cell::Int(3))
                    .set_cell("method_period", Cell::Int(1)),
            ],
        )
        .await
        .unwrap();
    asset
        .call::<(), ()>(&mut tx, "action_validate", ())
        .await
        .unwrap();
    let asset_id = asset.ids()[0];
    let schedule = tx
        .query(
            "SELECT id::int8, depreciation_date, amount::text, state::text \
             FROM account_asset_depreciation_line WHERE asset_id = $1 ORDER BY sequence",
            &[&asset_id],
        )
        .await
        .unwrap();
    assert_eq!(schedule.len(), 3);
    assert_eq!(schedule[0].get::<_, Date>(1), d(2024, 1, 1));
    assert_eq!(
        schedule[0].get::<_, String>(2).parse::<Decimal>().unwrap(),
        dec("400")
    );
    assert_eq!(schedule[0].get::<_, String>(3), "draft");
    let line_id = schedule[0].get::<_, i64>(0);

    if period {
        // the whole period is hard locked by its two-step run, not only the company date
        tx.commit().await.unwrap();
        drop(tx);
        hard_lock_january(&h, company).await;
        tx = begin(&h).await;
    } else {
        change_lock_dates(
            &mut tx,
            company,
            &LockPatch::new().set(LockField::Hard, Some(d(2024, 1, 31))),
        )
        .await
        .unwrap();
    }
    let asset = tx
        .env()
        .with_company(company)
        .unwrap()
        .records("account.asset")
        .unwrap()
        .browse([asset_id])
        .unwrap();
    asset
        .call::<(), ()>(&mut tx, "action_post_next_depreciation", ())
        .await
        .unwrap();

    // The schedule keeps the depreciation date it was computed for; the posted entry is re-dated
    // to the last day of the first open month, like any scheduled entry.
    let posted = tx
        .query(
            "SELECT l.state::text, l.depreciation_date, m.id::int8, m.date, m.name::text, \
                    m.state::text \
             FROM account_asset_depreciation_line l \
             JOIN account_move m ON m.id = l.move_id WHERE l.id = $1",
            &[&line_id],
        )
        .await
        .unwrap();
    assert_eq!(posted.len(), 1);
    let row = &posted[0];
    let schedule_state: String = row.get(0);
    let move_state: String = row.get(5);
    assert_eq!(schedule_state, "posted", "the schedule line is posted");
    assert_eq!(
        move_state, "posted",
        "the depreciation entry itself is posted"
    );
    assert_eq!(row.get::<_, Date>(1), d(2024, 1, 1));
    assert_eq!(
        row.get::<_, Date>(3),
        d(2024, 2, 29),
        "re-dated by the hard lock"
    );
    let move_id = row.get::<_, i64>(2);
    assert!(
        row.get::<_, Option<String>>(4)
            .is_some_and(|name| !name.trim().is_empty()),
        "the posted entry is numbered"
    );

    let lines = tx
        .query(
            "SELECT account_id::int8, balance::text FROM account_move_line \
             WHERE move_id = $1 ORDER BY account_id",
            &[&move_id],
        )
        .await
        .unwrap();
    let balances: Vec<(i64, Decimal)> = lines
        .iter()
        .map(|line| (line.get(0), line.get::<_, String>(1).parse().unwrap()))
        .collect();
    let mut expected = vec![(expense, dec("400")), (accumulated, dec("-400"))];
    expected.sort();
    assert_eq!(balances, expected, "the scheduled amount is booked in full");
    assert_eq!(
        cell_decimal(asset.cell(&mut tx, "value_residual").await.unwrap()),
        dec("800")
    );
    assert_eq!(
        asset.cell(&mut tx, "state").await.unwrap(),
        text("open"),
        "two installments remain"
    );

    // the entry is only taken back from its asset, on its own day or in the first open month
    for method in ["refund", "cancel"] {
        let wizard = tx
            .env()
            .with_company(company)
            .unwrap()
            .records("account.move.reversal")
            .unwrap()
            .create(
                &mut tx,
                vec![
                    RawVals::new()
                        .set_cell("move_id", Cell::Id(move_id))
                        .set_cell("date", Cell::Date(d(2024, 2, 29)))
                        .set_cell("refund_method", text(method)),
                ],
            )
            .await
            .unwrap();
        let error = tx
            .savepoint(async |tx| wizard.call::<_, Value>(tx, "reverse_moves", ()).await)
            .await
            .unwrap_err();
        assert!(
            error.message().contains("Undo Last Depreciation"),
            "{error}"
        );
    }
    let mut expected = d(2024, 2, 29);
    if !period {
        change_lock_dates(
            &mut tx,
            company,
            &LockPatch::new().set(LockField::Hard, Some(expected)),
        )
        .await
        .unwrap();
        expected = d(2024, 3, 31);
    }
    asset
        .call::<(), ()>(&mut tx, "action_undo_last_depreciation", ())
        .await
        .unwrap();
    assert_eq!(
        cell_decimal(asset.cell(&mut tx, "value_residual").await.unwrap()),
        dec("1200")
    );
    let reversal: Date = tx
        .query(
            "SELECT DISTINCT r.date FROM account_move_line r \
             JOIN account_move_line o ON o.id = r.analytic_reversal_line_id \
             WHERE o.move_id = $1 AND r.parent_state = 'posted'",
            &[&move_id],
        )
        .await
        .unwrap()[0]
        .get(0);
    assert_eq!(reversal, expected);
    tx.rollback().await.unwrap();
    drop(tx);
    h.cleanup().await.unwrap();
}
