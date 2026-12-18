// SPDX-License-Identifier: MIT OR Apache-2.0
//! Depreciation and CIP settlement with exact numbers: every posting ties to the ledger accounts
//! of the asset, a lock date refuses it, a caller without access cannot do it, and a retry is one
//! effect.
use super::*;
use erp_addon_account::locking::{LockField, LockPatch, change_lock_dates};

/// The security groups are seeded once per database; a test may build several companies.
async fn seed_once(tx: &mut Transaction) {
    let seeded: i64 = tx
        .query(
            "SELECT count(*)::int8 FROM ir_model_data \
             WHERE module = 'account' AND name = 'group_asset_cip'",
            &[],
        )
        .await
        .unwrap()[0]
        .get(0);
    if seeded == 0 {
        seed_security_groups(tx).await;
    }
}

struct Fa {
    company: i64,
    journal: i64,
    bank: i64,
    fixed: i64,
    cip: i64,
    accum: i64,
    expense: i64,
    cip_class: i64,
    building: i64,
}

async fn fa_books(tx: &mut Transaction, name: &str) -> Fa {
    seed_once(tx).await;
    let usd = ensure_currency(tx, "USD", "$").await;
    let company = make_company(tx, name, usd).await;
    let journal = make_journal(tx, company, "Assets", "FA").await;
    let bank = make_account(tx, company, "Bank", "1010", "asset_cash").await;
    let fixed = make_account(tx, company, "Fixed assets", "1510", "asset_fixed").await;
    let cip = make_account(tx, company, "CIP clearing", "1590", "asset_non_current").await;
    let accum = make_account(
        tx,
        company,
        "Accumulated depreciation",
        "1519",
        "asset_non_current",
    )
    .await;
    let expense = make_account(tx, company, "Depreciation", "6810", "expense_depreciation").await;
    let loss = make_account(tx, company, "Disposal result", "6100", "expense").await;
    let cip_class = co_env(tx, company)
        .records("account.asset.category")
        .unwrap()
        .create(
            tx,
            vec![
                RawVals::new()
                    .set_cell("name", Cell::Str("CIP projects".into()))
                    .set_cell("code", Cell::Str("CLS-CIP".into()))
                    .set_cell("asset_type", Cell::Str("cip".into()))
                    .set_cell("journal_id", Cell::Id(journal))
                    .set_cell("account_asset_id", Cell::Id(cip))
                    .set_cell("company_id", Cell::Id(company)),
            ],
        )
        .await
        .unwrap()
        .ids()[0];
    let building = co_env(tx, company)
        .records("account.asset.category")
        .unwrap()
        .create(
            tx,
            vec![
                RawVals::new()
                    .set_cell("name", Cell::Str("Buildings".into()))
                    .set_cell("code", Cell::Str("CLS-BLDG".into()))
                    .set_cell("asset_type", Cell::Str("normal".into()))
                    .set_cell("method", Cell::Str("linear".into()))
                    .set_cell("method_number", Cell::Int(20))
                    .set_cell("method_period", Cell::Int(12))
                    .set_cell("journal_id", Cell::Id(journal))
                    .set_cell("account_asset_id", Cell::Id(fixed))
                    .set_cell("account_depreciation_id", Cell::Id(accum))
                    .set_cell("account_depreciation_expense_id", Cell::Id(expense))
                    .set_cell("account_disposal_gain_loss_id", Cell::Id(loss))
                    .set_cell("company_id", Cell::Id(company)),
            ],
        )
        .await
        .unwrap()
        .ids()[0];
    Fa {
        company,
        journal,
        bank,
        fixed,
        cip,
        accum,
        expense,
        cip_class,
        building,
    }
}

/// A balanced journal entry: `debit` account debited and `credit` account credited by `amount`;
/// the debit item is tagged with `asset` when given. Posted.
async fn post_entry(
    tx: &mut Transaction,
    f: &Fa,
    date: Date,
    debit: i64,
    credit: i64,
    amount: &str,
    asset: Option<i64>,
) {
    let mut debit_item = RawVals::new()
        .set_cell("account_id", Cell::Id(debit))
        .set_cell("name", Cell::Str("Capitalized cost".into()))
        .set_cell("debit", Cell::Decimal(dec(amount)))
        .set_cell("credit", Cell::Decimal(Decimal::ZERO));
    if let Some(asset) = asset {
        debit_item = debit_item.set_cell("asset_id", Cell::Id(asset));
    }
    let entry = co_env(tx, f.company)
        .records("account.move")
        .unwrap()
        .create(
            tx,
            vec![
                RawVals::new()
                    .set_cell("move_type", Cell::Str("entry".into()))
                    .set_cell("journal_id", Cell::Id(f.journal))
                    .set_cell("date", Cell::Date(date))
                    .set_commands(
                        "line_ids",
                        vec![
                            Command::create(debit_item),
                            Command::create(
                                RawVals::new()
                                    .set_cell("account_id", Cell::Id(credit))
                                    .set_cell("name", Cell::Str("Funding".into()))
                                    .set_cell("debit", Cell::Decimal(Decimal::ZERO))
                                    .set_cell("credit", Cell::Decimal(dec(amount))),
                            ),
                        ],
                    ),
            ],
        )
        .await
        .unwrap();
    entry.call::<_, ()>(tx, "action_post", ()).await.unwrap();
}

fn straight_line(f: &Fa, name: &str, value: &str, start: Date, months: i32) -> RawVals {
    RawVals::new()
        .set_cell("name", Cell::Str(name.into()))
        .set_cell("company_id", Cell::Id(f.company))
        .set_cell("journal_id", Cell::Id(f.journal))
        .set_cell("account_asset_id", Cell::Id(f.fixed))
        .set_cell("account_depreciation_id", Cell::Id(f.accum))
        .set_cell("account_depreciation_expense_id", Cell::Id(f.expense))
        .set_cell("acquisition_date", Cell::Date(start))
        .set_cell("original_value", Cell::Decimal(dec(value)))
        .set_cell("salvage_value", Cell::Decimal(Decimal::ZERO))
        .set_cell("method", Cell::Str("linear".into()))
        .set_cell("method_number", Cell::Int(months))
        .set_cell("method_period", Cell::Int(1))
}

/// A confirmed straight-line asset with its board, and its acquisition booked in the ledger.
async fn running_asset(tx: &mut Transaction, f: &Fa, value: &str, start: Date) -> Records {
    let asset = co_env(tx, f.company)
        .records("account.asset")
        .unwrap()
        .create(tx, vec![straight_line(f, "Press line", value, start, 12)])
        .await
        .unwrap();
    asset
        .call::<_, ()>(tx, "action_validate", ())
        .await
        .unwrap();
    post_entry(tx, f, start, f.fixed, f.bank, value, None).await;
    asset
}

async fn ledger(tx: &mut Transaction, account: i64) -> Decimal {
    tx.query(
        "SELECT COALESCE(sum(l.balance), 0) FROM account_move_line l \
         JOIN account_move m ON m.id = l.move_id \
         WHERE m.state = 'posted' AND l.account_id = $1",
        &[&account],
    )
    .await
    .unwrap()[0]
        .get(0)
}

async fn amount(tx: &mut Transaction, record: &Records, field: &str) -> Decimal {
    match record.cell(tx, field).await.unwrap() {
        Cell::Decimal(value) => value,
        other => panic!("{field} is {other:?}"),
    }
}

/// `(date, amount, state, move)` of every depreciation line of the asset.
async fn board(tx: &mut Transaction, asset: &Records) -> Vec<(Date, Decimal, String, Option<i64>)> {
    tx.query(
        "SELECT depreciation_date, amount, state::text, move_id::int8 \
         FROM account_asset_depreciation_line WHERE asset_id = $1 ORDER BY sequence",
        &[&asset.ids()[0]],
    )
    .await
    .unwrap()
    .iter()
    .map(|r| (r.get(0), r.get(1), r.get(2), r.get(3)))
    .collect()
}

async fn try_call(tx: &mut Transaction, record: &Records, method: &'static str) -> Result<()> {
    let record = record.clone();
    tx.savepoint(async move |tx| record.call::<_, ()>(tx, method, ()).await)
        .await
}

#[tokio::test]
async fn twelve_depreciations_of_100_tie_to_the_ledger_after_every_posting() {
    let h = harness().await;
    let mut tx = h.begin().await.unwrap();
    let f = fa_books(&mut tx, "depreciation").await;
    let asset = running_asset(&mut tx, &f, "1200", d(2024, 1, 31)).await;

    let plan = board(&mut tx, &asset).await;
    assert_eq!(plan.len(), 12);
    assert!(plan.iter().all(|l| l.1 == dec("100") && l.2 == "draft"));
    assert_eq!(plan.iter().map(|l| l.1).sum::<Decimal>(), dec("1200"));
    assert_eq!(ledger(&mut tx, f.fixed).await, dec("1200"));

    for k in 1..=12_i64 {
        try_call(&mut tx, &asset, "action_post_next_depreciation")
            .await
            .unwrap();
        let posted: Decimal = tx
            .query(
                "SELECT COALESCE(sum(amount), 0) FROM account_asset_depreciation_line \
                 WHERE asset_id = $1 AND state = 'posted'",
                &[&asset.ids()[0]],
            )
            .await
            .unwrap()[0]
            .get(0);
        assert_eq!(posted, Decimal::from(100 * k), "after line {k}");
        // register inputs tie to the ledger: cost, accumulated depreciation, expense
        assert_eq!(ledger(&mut tx, f.fixed).await, dec("1200"));
        assert_eq!(ledger(&mut tx, f.accum).await, -posted);
        assert_eq!(ledger(&mut tx, f.expense).await, posted);
        assert_eq!(
            amount(&mut tx, &asset, "value_residual").await,
            dec("1200") - posted
        );
    }
    let done = board(&mut tx, &asset).await;
    assert!(done.iter().all(|l| l.2 == "posted" && l.3.is_some()));
    let moves: std::collections::BTreeSet<i64> = done.iter().filter_map(|l| l.3).collect();
    assert_eq!(moves.len(), 12);
    // net book value (cost + accumulated depreciation) is nil at the end of the board
    assert_eq!(
        ledger(&mut tx, f.fixed).await + ledger(&mut tx, f.accum).await,
        Decimal::ZERO
    );
    assert_eq!(
        asset.cell(&mut tx, "state").await.unwrap(),
        Cell::Str("close".into())
    );
    // a retried post once the board is complete adds nothing
    for _ in 0..2 {
        assert!(
            try_call(&mut tx, &asset, "action_post_next_depreciation")
                .await
                .is_err()
        );
    }
    assert_eq!(ledger(&mut tx, f.accum).await, dec("-1200"));
    assert_eq!(ledger(&mut tx, f.expense).await, dec("1200"));
    tx.rollback().await.unwrap();
    drop(tx);
    h.cleanup().await.unwrap();
}

#[tokio::test]
async fn a_leap_february_installment_is_dated_the_29th_and_a_plain_one_the_28th() {
    let h = harness().await;
    let mut tx = h.begin().await.unwrap();
    let f = fa_books(&mut tx, "asset leap").await;
    let leap = running_asset(&mut tx, &f, "1200", d(2024, 1, 31)).await;
    let plain = running_asset(&mut tx, &f, "1200", d(2023, 1, 31)).await;
    let leap_dates: Vec<Date> = board(&mut tx, &leap).await.iter().map(|l| l.0).collect();
    let plain_dates: Vec<Date> = board(&mut tx, &plain).await.iter().map(|l| l.0).collect();
    assert_eq!(
        leap_dates[..3],
        [d(2024, 1, 31), d(2024, 2, 29), d(2024, 3, 31)]
    );
    assert_eq!(
        plain_dates[..3],
        [d(2023, 1, 31), d(2023, 2, 28), d(2023, 3, 31)]
    );
    for _ in 0..2 {
        try_call(&mut tx, &leap, "action_post_next_depreciation")
            .await
            .unwrap();
    }
    let second = board(&mut tx, &leap).await[1].3.unwrap();
    let on: Date = tx
        .query("SELECT date FROM account_move WHERE id = $1", &[&second])
        .await
        .unwrap()[0]
        .get(0);
    assert_eq!(on, d(2024, 2, 29));
    tx.rollback().await.unwrap();
    drop(tx);
    h.cleanup().await.unwrap();
}

#[tokio::test]
async fn depreciation_never_posts_inside_a_hard_lock_and_a_soft_lock_moves_the_journal() {
    let h = harness().await;
    let mut tx = h.begin().await.unwrap();
    let hard = fa_books(&mut tx, "asset hard lock").await;
    let asset = running_asset(&mut tx, &hard, "1200", d(2024, 1, 31)).await;
    change_lock_dates(
        &mut tx,
        hard.company,
        &LockPatch::new().set(LockField::Hard, Some(d(2024, 2, 29))),
    )
    .await
    .unwrap();
    // Observed behaviour: a posting dated inside a hard lock is moved to the first open date,
    // like under a soft lock (a policy question that is not decided here). Either way nothing
    // may be posted on or before the lock date, and the board line keeps its own date.
    let outcome = try_call(&mut tx, &asset, "action_post_next_depreciation").await;
    let first = board(&mut tx, &asset).await.remove(0);
    match outcome {
        Err(refused) => {
            assert!(
                refused.message().to_lowercase().contains("lock"),
                "{refused}"
            );
            assert!(first.2 == "draft" && first.3.is_none());
            assert_eq!(ledger(&mut tx, hard.accum).await, Decimal::ZERO);
        }
        Ok(()) => {
            assert_eq!((first.0, first.2.as_str()), (d(2024, 1, 31), "posted"));
            let on: Date = tx
                .query(
                    "SELECT date FROM account_move WHERE id = $1",
                    &[&first.3.unwrap()],
                )
                .await
                .unwrap()[0]
                .get(0);
            assert!(
                on > d(2024, 2, 29),
                "journal dated {on} inside the hard lock"
            );
            assert_eq!(ledger(&mut tx, hard.accum).await, dec("-100"));
        }
    }
    let locked: i64 = tx
        .query(
            "SELECT count(*)::int8 FROM account_move WHERE company_id = $1 \
             AND state = 'posted' AND date > $2 AND date <= $3",
            &[&hard.company, &d(2024, 1, 31), &d(2024, 2, 29)],
        )
        .await
        .unwrap()[0]
        .get(0);
    assert_eq!(locked, 0, "no journal is posted inside the hard lock");

    let soft = fa_books(&mut tx, "asset soft lock").await;
    let late = running_asset(&mut tx, &soft, "1200", d(2024, 1, 31)).await;
    change_lock_dates(
        &mut tx,
        soft.company,
        &LockPatch::new().set(LockField::FiscalYear, Some(d(2024, 2, 15))),
    )
    .await
    .unwrap();
    try_call(&mut tx, &late, "action_post_next_depreciation")
        .await
        .unwrap();
    let first = board(&mut tx, &late).await.remove(0);
    assert_eq!((first.0, first.2.as_str()), (d(2024, 1, 31), "posted"));
    let on: Date = tx
        .query(
            "SELECT date FROM account_move WHERE id = $1",
            &[&first.3.unwrap()],
        )
        .await
        .unwrap()[0]
        .get(0);
    assert!(
        on > d(2024, 2, 15),
        "the journal is dated after the lock, got {on}"
    );
    assert_eq!(ledger(&mut tx, soft.accum).await, dec("-100"));
    assert_eq!(ledger(&mut tx, soft.expense).await, dec("100"));
    tx.rollback().await.unwrap();
    drop(tx);
    h.cleanup().await.unwrap();
}

#[tokio::test]
async fn a_caller_without_accounting_access_cannot_post_depreciation() {
    let h = harness().await;
    let mut tx = h.begin().await.unwrap();
    let f = fa_books(&mut tx, "asset no access").await;
    let asset = running_asset(&mut tx, &f, "1200", d(2024, 1, 31)).await;
    let low = asset.with_env(co_env(&tx, f.company).with_user(90211).sudo(false));
    assert!(
        try_call(&mut tx, &low, "action_post_next_depreciation")
            .await
            .is_err()
    );
    assert!(
        board(&mut tx, &asset)
            .await
            .iter()
            .all(|l| l.2 == "draft" && l.3.is_none())
    );
    assert_eq!(ledger(&mut tx, f.accum).await, Decimal::ZERO);
    try_call(&mut tx, &asset, "action_post_next_depreciation")
        .await
        .unwrap();
    assert_eq!(ledger(&mut tx, f.accum).await, dec("-100"));
    tx.rollback().await.unwrap();
    drop(tx);
    h.cleanup().await.unwrap();
}

/// A CIP asset with 30,000 accumulated by a posted journal on 2026-03-10 and one rule that
/// capitalizes everything into a new building asset.
async fn cip_with_30000(tx: &mut Transaction, f: &Fa) -> Records {
    let cip = co_env(tx, f.company)
        .records("account.asset")
        .unwrap()
        .create(
            tx,
            vec![
                RawVals::new()
                    .set_cell("name", Cell::Str("Wing B (CIP)".into()))
                    .set_cell("code", Cell::Str("CIP-001".into()))
                    .set_cell("asset_type", Cell::Str("cip".into()))
                    .set_cell("category_id", Cell::Id(f.cip_class))
                    .set_cell("acquisition_date", Cell::Date(d(2026, 2, 1)))
                    .set_cell("journal_id", Cell::Id(f.journal))
                    .set_cell("account_asset_id", Cell::Id(f.cip))
                    .set_cell("company_id", Cell::Id(f.company)),
            ],
        )
        .await
        .unwrap();
    cip.call::<_, ()>(tx, "action_validate", ()).await.unwrap();
    post_entry(
        tx,
        f,
        d(2026, 3, 10),
        f.cip,
        f.bank,
        "30000",
        Some(cip.ids()[0]),
    )
    .await;
    co_env(tx, f.company)
        .records("account.asset.settlement.rule")
        .unwrap()
        .create(
            tx,
            vec![
                RawVals::new()
                    .set_cell("asset_id", Cell::Id(cip.ids()[0]))
                    .set_cell("sequence", Cell::Int(10))
                    .set_cell("name", Cell::Str("Wing B structure".into()))
                    .set_cell("receiver_type", Cell::Str("new_asset".into()))
                    .set_cell("percentage", Cell::Decimal(dec("100")))
                    .set_cell("target_category_id", Cell::Id(f.building))
                    .set_cell("auto_confirm_asset", Cell::Bool(true)),
            ],
        )
        .await
        .unwrap();
    cip
}

async fn settlement(
    tx: &mut Transaction,
    f: &Fa,
    cip: &Records,
    date: Date,
    partial: Option<&str>,
) -> Records {
    let mut vals = RawVals::new()
        .set_cell("name", Cell::Str("Capitalization".into()))
        .set_cell("cip_asset_id", Cell::Id(cip.ids()[0]))
        .set_cell("settlement_date", Cell::Date(date))
        .set_cell(
            "settlement_mode",
            Cell::Str(if partial.is_some() { "partial" } else { "full" }.into()),
        );
    if let Some(partial) = partial {
        vals = vals.set_cell("partial_amount", Cell::Decimal(dec(partial)));
    }
    co_env(tx, f.company)
        .records("account.asset.settlement")
        .unwrap()
        .create(tx, vec![vals])
        .await
        .unwrap()
}

/// `(count, sum of original value)` of the assets capitalized out of the CIP asset.
async fn capitalized(tx: &mut Transaction, cip: &Records) -> (i64, Decimal) {
    let row = &tx
        .query(
            "SELECT count(*)::int8, COALESCE(sum(original_value), 0) \
             FROM account_asset WHERE source_cip_id = $1",
            &[&cip.ids()[0]],
        )
        .await
        .unwrap()[0];
    (row.get(0), row.get(1))
}

#[tokio::test]
async fn cip_settlement_ties_to_the_ledger_for_a_partial_then_the_full_balance() {
    let h = harness().await;
    let mut tx = h.begin().await.unwrap();
    let f = fa_books(&mut tx, "cip settlement").await;
    let cip = cip_with_30000(&mut tx, &f).await;
    assert_eq!(
        amount(&mut tx, &cip, "cip_accumulated_amount").await,
        dec("30000")
    );
    assert_eq!(ledger(&mut tx, f.cip).await, dec("30000"));

    let partial = settlement(&mut tx, &f, &cip, d(2026, 4, 1), Some("10000")).await;
    try_call(&mut tx, &partial, "action_post_settlement")
        .await
        .unwrap();
    // unsettled CIP cost = CIP ledger balance; capitalized cost = fixed-asset ledger balance
    assert_eq!(
        amount(&mut tx, &cip, "cip_unsettled_amount").await,
        dec("20000")
    );
    assert_eq!(ledger(&mut tx, f.cip).await, dec("20000"));
    assert_eq!(ledger(&mut tx, f.fixed).await, dec("10000"));
    assert_eq!(capitalized(&mut tx, &cip).await, (1, dec("10000")));
    let journal = partial
        .related(&mut tx, "move_id")
        .await
        .unwrap()
        .int()
        .unwrap();
    let net: Decimal = tx
        .query(
            "SELECT COALESCE(sum(balance), 0) FROM account_move_line WHERE move_id = $1",
            &[&journal],
        )
        .await
        .unwrap()[0]
        .get(0);
    assert_eq!(net, Decimal::ZERO, "the settlement journal balances");

    // a retried post of the same settlement is refused and changes nothing
    assert!(
        try_call(&mut tx, &partial, "action_post_settlement")
            .await
            .is_err()
    );
    assert_eq!(ledger(&mut tx, f.cip).await, dec("20000"));
    assert_eq!(ledger(&mut tx, f.fixed).await, dec("10000"));
    assert_eq!(capitalized(&mut tx, &cip).await, (1, dec("10000")));

    let rest = settlement(&mut tx, &f, &cip, d(2026, 4, 2), None).await;
    try_call(&mut tx, &rest, "action_post_settlement")
        .await
        .unwrap();
    assert_eq!(
        amount(&mut tx, &cip, "cip_unsettled_amount").await,
        Decimal::ZERO
    );
    assert_eq!(ledger(&mut tx, f.cip).await, Decimal::ZERO);
    assert_eq!(ledger(&mut tx, f.fixed).await, dec("30000"));
    assert_eq!(capitalized(&mut tx, &cip).await, (2, dec("30000")));
    assert_eq!(
        cip.cell(&mut tx, "state").await.unwrap(),
        Cell::Str("settled".into())
    );
    let settled: Decimal = tx
        .query(
            "SELECT COALESCE(sum(settled_amount), 0) FROM account_asset_cip_line WHERE asset_id = $1",
            &[&cip.ids()[0]],
        )
        .await
        .unwrap()[0]
        .get(0);
    assert_eq!(settled, dec("30000"));
    tx.rollback().await.unwrap();
    drop(tx);
    h.cleanup().await.unwrap();
}

#[tokio::test]
async fn cip_settlement_is_refused_in_a_hard_locked_period_and_for_a_caller_without_access() {
    let h = harness().await;
    let mut tx = h.begin().await.unwrap();
    let f = fa_books(&mut tx, "cip lock").await;
    let cip = cip_with_30000(&mut tx, &f).await;
    let doc = settlement(&mut tx, &f, &cip, d(2026, 4, 1), None).await;

    let low = doc.with_env(co_env(&tx, f.company).with_user(90211).sudo(false));
    assert!(
        try_call(&mut tx, &low, "action_post_settlement")
            .await
            .is_err()
    );
    assert_eq!(capitalized(&mut tx, &cip).await.0, 0);

    change_lock_dates(
        &mut tx,
        f.company,
        &LockPatch::new().set(LockField::Hard, Some(d(2026, 4, 30))),
    )
    .await
    .unwrap();
    for attempt in 1..=2 {
        let refused = try_call(&mut tx, &doc, "action_post_settlement")
            .await
            .unwrap_err();
        assert!(
            refused.message().to_lowercase().contains("lock"),
            "attempt {attempt}: {refused}"
        );
        assert_eq!(
            cip.cell(&mut tx, "state").await.unwrap(),
            Cell::Str("cip".into())
        );
        assert_eq!(
            amount(&mut tx, &cip, "cip_unsettled_amount").await,
            dec("30000")
        );
        assert_eq!(capitalized(&mut tx, &cip).await, (0, Decimal::ZERO));
        assert_eq!(ledger(&mut tx, f.cip).await, dec("30000"));
        assert_eq!(ledger(&mut tx, f.fixed).await, Decimal::ZERO);
    }
    tx.rollback().await.unwrap();
    drop(tx);
    h.cleanup().await.unwrap();
}
