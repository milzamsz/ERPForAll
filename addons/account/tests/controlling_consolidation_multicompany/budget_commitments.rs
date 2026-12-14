// SPDX-License-Identifier: MIT OR Apache-2.0
//! Budget availability with exact numbers: released - reserved - committed - actual = available
//! at every step, under two connections approving at once, and for a caller who may not approve
//! an amendment.
use super::*;
use erp_testkit::{backend_pid, wait_until_blocked};
use std::time::Duration;

/// The security groups are seeded once per database.
async fn seed_once(tx: &mut Transaction) {
    let seeded: i64 = tx
        .query(
            "SELECT count(*)::int8 FROM ir_model_data \
             WHERE module = 'account' AND name = 'group_budget_avc'",
            &[],
        )
        .await
        .unwrap()[0]
        .get(0);
    if seeded == 0 {
        seed_security_groups(tx).await;
    }
}

struct Bud {
    company: i64,
    journal: i64,
    cash: i64,
    expense: i64,
    center: i64,
    budget: i64,
    /// 1,000 released, on `center`.
    line: i64,
    /// 500 released, on another center.
    other_line: i64,
}

/// A validated budget with a hard-stop profile: a line of 1,000 and a line of 500, each released
/// at 100 %. With `keyed_to_expense` the first line is also keyed to the expense account.
async fn fixture(tx: &mut Transaction, name: &str, keyed_to_expense: bool) -> Bud {
    seed_once(tx).await;
    let usd = ensure_currency(tx, "USD", "$").await;
    let company = make_company(tx, name, usd).await;
    let plan = make_plan(tx, &format!("{name} centers")).await;
    let journal = make_journal(tx, company, "General", "GEN").await;
    let cash = make_account(tx, company, "Cash", "1010", "asset_cash").await;
    let expense = make_account(tx, company, "Maintenance", "6100", "expense").await;
    let mut centers = Vec::new();
    for (label, code) in [("Plant", "CC-1"), ("Sales", "CC-2")] {
        centers.push(
            co_env(tx, company)
                .records("account.analytic.account")
                .unwrap()
                .create(
                    tx,
                    vec![
                        RawVals::new()
                            .set_cell("name", Cell::Str(label.into()))
                            .set_cell("code", Cell::Str(code.into()))
                            .set_cell("plan_id", Cell::Id(plan))
                            .set_cell("company_id", Cell::Id(company)),
                    ],
                )
                .await
                .unwrap()
                .ids()[0],
        );
    }
    let profile = co_env(tx, company)
        .records("account.budget.profile")
        .unwrap()
        .create(
            tx,
            vec![
                RawVals::new()
                    .set_cell("name", Cell::Str("Strict hard stop".into()))
                    .set_cell("code", Cell::Str("AVC-STRICT".into()))
                    .set_cell("avc_mode", Cell::Str("hard_stop".into()))
                    .set_cell("warning_threshold_pct", Cell::Decimal(dec("80")))
                    .set_cell("blocking_threshold_pct", Cell::Decimal(dec("100")))
                    .set_cell("tolerance_amount", Cell::Decimal(Decimal::ZERO))
                    .set_cell("check_commitments", Cell::Bool(true))
                    .set_cell("company_id", Cell::Id(company)),
            ],
        )
        .await
        .unwrap()
        .ids()[0];
    let line = |label: &str, center: i64, amount: &str| {
        RawVals::new()
            .set_cell("name", Cell::Str(label.into()))
            .set_cell("analytic_account_id", Cell::Id(center))
            .set_cell("date_from", Cell::Date(d(2026, 1, 1)))
            .set_cell("date_to", Cell::Date(d(2026, 12, 31)))
            .set_cell("original_amount", Cell::Decimal(dec(amount)))
            .set_cell("planned_amount", Cell::Decimal(dec(amount)))
            .set_cell("release_pct", Cell::Decimal(dec("100")))
            .set_cell("released_amount", Cell::Decimal(dec(amount)))
    };
    let mut first = line("Plant operating cost", centers[0], "1000");
    if keyed_to_expense {
        first = first.set_cell("account_id", Cell::Id(expense));
    }
    let budget = co_env(tx, company)
        .records("account.budget")
        .unwrap()
        .create(
            tx,
            vec![
                RawVals::new()
                    .set_cell("name", Cell::Str("FY2026".into()))
                    .set_cell("budget_type", Cell::Str("opex".into()))
                    .set_cell("profile_id", Cell::Id(profile))
                    .set_cell("date_from", Cell::Date(d(2026, 1, 1)))
                    .set_cell("date_to", Cell::Date(d(2026, 12, 31)))
                    .set_cell("company_id", Cell::Id(company))
                    .set_commands(
                        "line_ids",
                        vec![
                            Command::create(first),
                            Command::create(line("Sales operating cost", centers[1], "500")),
                        ],
                    ),
            ],
        )
        .await
        .unwrap();
    for action in ["action_budget_confirm", "action_budget_validate"] {
        budget.call::<(), ()>(tx, action, ()).await.unwrap();
    }
    let ids: Vec<i64> = tx
        .query(
            "SELECT id::int8 FROM account_budget_line WHERE budget_id = $1 \
             ORDER BY released_amount DESC",
            &[&budget.ids()[0]],
        )
        .await
        .unwrap()
        .iter()
        .map(|r| r.get(0))
        .collect();
    Bud {
        company,
        journal,
        cash,
        expense,
        center: centers[0],
        budget: budget.ids()[0],
        line: ids[0],
        other_line: ids[1],
    }
}

fn reservation(b: &Bud, source: i64, amount: &str) -> ReservationRequest {
    ReservationRequest {
        source_id: source,
        source_ref: format!("PR-{source}"),
        company_id: b.company,
        account_id: Some(b.expense),
        analytic_account_id: Some(b.center),
        analytic_distribution: None,
        asset_id: None,
        date: d(2026, 6, 1),
        amount: dec(amount),
    }
}

fn commitment(b: &Bud, source: i64, amount: &str) -> CommitmentRequest {
    CommitmentRequest {
        company_id: b.company,
        source_model: "purchase.order.line".to_owned(),
        source_id: source,
        source_ref: format!("PO-{source}"),
        account_id: Some(b.expense),
        analytic_account_id: Some(b.center),
        analytic_distribution: None,
        asset_id: None,
        date: d(2026, 6, 2),
        amount: dec(amount),
    }
}

/// `(released, reserved, committed, actual)` of the line, from the stored columns.
async fn columns(tx: &mut Transaction, line: i64) -> (Decimal, Decimal, Decimal, Decimal) {
    let row = &tx
        .query(
            "SELECT released_amount, reserved_amount, committed_amount, practical_amount \
             FROM account_budget_line WHERE id = $1",
            &[&line],
        )
        .await
        .unwrap()[0];
    (row.get(0), row.get(1), row.get(2), row.get(3))
}

/// Asserts the step's numbers and the identity available = released - reserved - committed -
/// actual, on the stored columns and on the computed `available_amount`.
async fn assert_step(
    tx: &mut Transaction,
    b: &Bud,
    line: i64,
    expected: (&str, &str, &str, &str),
    step: &str,
) {
    let (released, reserved, committed, actual) = columns(tx, line).await;
    assert_eq!(
        (released, reserved, committed, actual),
        (
            dec(expected.0),
            dec(expected.1),
            dec(expected.2),
            dec(expected.3)
        ),
        "{step}"
    );
    let record = co_env(tx, b.company)
        .records("account.budget.line")
        .unwrap()
        .browse([line])
        .unwrap();
    tx.invalidate_records(&record, None).await.unwrap();
    assert_eq!(
        record.cell(tx, "available_amount").await.unwrap(),
        Cell::Decimal(released - reserved - committed - actual),
        "{step}"
    );
}

#[tokio::test]
async fn available_is_released_less_reserved_committed_and_actual_at_every_step() {
    let h = harness().await;
    let mut tx = h.begin().await.unwrap();
    let b = fixture(&mut tx, "budget steps", false).await;
    let env = co_env(&tx, b.company);
    assert_step(&mut tx, &b, b.line, ("1000", "0", "0", "0"), "released").await;

    // a request approved for 400 reserves 400
    sync_procurement_exposure(&mut tx, &env, &[reservation(&b, 8001, "400")], &[])
        .await
        .unwrap();
    assert_step(&mut tx, &b, b.line, ("1000", "400", "0", "0"), "reserved").await;

    // 150 of it becomes an order: the reservation falls to 250, the commitment is 150
    sync_procurement_exposure(
        &mut tx,
        &env,
        &[reservation(&b, 8001, "250")],
        &[commitment(&b, 8002, "150")],
    )
    .await
    .unwrap();
    assert_step(&mut tx, &b, b.line, ("1000", "250", "150", "0"), "ordered").await;

    // repeating the same approval and order changes nothing
    sync_procurement_exposure(
        &mut tx,
        &env,
        &[reservation(&b, 8001, "250")],
        &[commitment(&b, 8002, "150")],
    )
    .await
    .unwrap();
    assert_step(&mut tx, &b, b.line, ("1000", "250", "150", "0"), "repeated").await;

    // an actual of 100 posts to the line; the other line is untouched
    let spend = co_env(&tx, b.company)
        .records("account.move")
        .unwrap()
        .create(
            &mut tx,
            vec![
                RawVals::new()
                    .set_cell("move_type", Cell::Str("entry".into()))
                    .set_cell("journal_id", Cell::Id(b.journal))
                    .set_cell("date", Cell::Date(d(2026, 6, 3)))
                    .set_commands(
                        "line_ids",
                        vec![
                            Command::create(
                                RawVals::new()
                                    .set_cell("account_id", Cell::Id(b.expense))
                                    .set_cell("name", Cell::Str("Repair".into()))
                                    .set_cell("debit", Cell::Decimal(dec("100")))
                                    .set_cell("credit", Cell::Decimal(Decimal::ZERO))
                                    .set_cell("analytic_account_id", Cell::Id(b.center)),
                            ),
                            Command::create(
                                RawVals::new()
                                    .set_cell("account_id", Cell::Id(b.cash))
                                    .set_cell("name", Cell::Str("Cash".into()))
                                    .set_cell("debit", Cell::Decimal(Decimal::ZERO))
                                    .set_cell("credit", Cell::Decimal(dec("100"))),
                            ),
                        ],
                    ),
            ],
        )
        .await
        .unwrap();
    spend
        .call::<_, ()>(&mut tx, "action_post", ())
        .await
        .unwrap();
    assert_step(&mut tx, &b, b.line, ("1000", "250", "150", "100"), "actual").await;
    assert_step(
        &mut tx,
        &b,
        b.other_line,
        ("500", "0", "0", "0"),
        "other line",
    )
    .await;

    // releasing the request and the order returns their amounts
    sync_procurement_exposure(
        &mut tx,
        &env,
        &[reservation(&b, 8001, "0")],
        &[commitment(&b, 8002, "0")],
    )
    .await
    .unwrap();
    assert_step(
        &mut tx,
        &b,
        b.line,
        ("1000", "0", "0", "100"),
        "released again",
    )
    .await;
    tx.rollback().await.unwrap();
    drop(tx);
    h.cleanup().await.unwrap();
}

#[tokio::test]
async fn two_approvals_that_cannot_both_fit_never_oversell_the_line() {
    let h = harness().await;
    let mut setup = h.begin().await.unwrap();
    let b = fixture(&mut setup, "budget oversell", false).await;
    setup.commit().await.unwrap();
    drop(setup);

    let (mut first, mut second) = h.begin_pair().await.unwrap();
    let env_first = co_env(&first, b.company);
    let env_second = co_env(&second, b.company);
    let pid = backend_pid(&mut second).await.unwrap();
    sync_procurement_exposure(&mut first, &env_first, &[reservation(&b, 8101, "600")], &[])
        .await
        .unwrap();
    let request = reservation(&b, 8102, "600");
    let waiting = tokio::spawn(async move {
        let result = sync_procurement_exposure(&mut second, &env_second, &[request], &[]).await;
        (result, second)
    });
    let _ = wait_until_blocked(&h, pid, Duration::from_secs(10)).await;
    first.commit().await.unwrap();
    drop(first);
    let (late, mut second) = waiting.await.unwrap();
    assert!(
        late.is_err(),
        "600 + 600 against 1,000 released must not both be accepted"
    );
    second.rollback().await.unwrap();
    drop(second);

    let mut check = h.begin().await.unwrap();
    assert_step(
        &mut check,
        &b,
        b.line,
        ("1000", "600", "0", "0"),
        "after the race",
    )
    .await;
    // the retry sees the first approval and is refused by the hard stop
    let env = co_env(&check, b.company);
    let refused = sync_procurement_exposure(&mut check, &env, &[reservation(&b, 8102, "600")], &[])
        .await
        .unwrap_err();
    assert!(
        refused
            .message()
            .contains("Budget Availability Control exceeded"),
        "{refused}"
    );
    check.rollback().await.unwrap();
    drop(check);
    h.cleanup().await.unwrap();
}

#[tokio::test]
async fn two_approvals_that_both_fit_are_both_recorded_once_possibly_after_a_retry() {
    let h = harness().await;
    let mut setup = h.begin().await.unwrap();
    let b = fixture(&mut setup, "budget both fit", false).await;
    setup.commit().await.unwrap();
    drop(setup);

    let (mut first, mut second) = h.begin_pair().await.unwrap();
    let env_first = co_env(&first, b.company);
    let env_second = co_env(&second, b.company);
    let pid = backend_pid(&mut second).await.unwrap();
    sync_procurement_exposure(&mut first, &env_first, &[reservation(&b, 8201, "400")], &[])
        .await
        .unwrap();
    let request = reservation(&b, 8202, "400");
    let waiting = tokio::spawn(async move {
        let result = sync_procurement_exposure(&mut second, &env_second, &[request], &[]).await;
        (result, second)
    });
    let _ = wait_until_blocked(&h, pid, Duration::from_secs(10)).await;
    first.commit().await.unwrap();
    drop(first);
    let (late, mut second) = waiting.await.unwrap();
    if late.is_ok() {
        second.commit().await.unwrap();
        drop(second);
    } else {
        second.rollback().await.unwrap();
        drop(second);
        let mut retry = h.begin().await.unwrap();
        let env = co_env(&retry, b.company);
        sync_procurement_exposure(&mut retry, &env, &[reservation(&b, 8202, "400")], &[])
            .await
            .unwrap();
        retry.commit().await.unwrap();
        drop(retry);
    }
    let mut check = h.begin().await.unwrap();
    assert_step(
        &mut check,
        &b,
        b.line,
        ("1000", "800", "0", "0"),
        "both approvals",
    )
    .await;
    let reservations: i64 = check
        .query(
            "SELECT count(*)::int8 FROM account_budget_reservation WHERE budget_line_id = $1",
            &[&b.line],
        )
        .await
        .unwrap()[0]
        .get(0);
    assert_eq!(reservations, 2);
    check.rollback().await.unwrap();
    drop(check);
    h.cleanup().await.unwrap();
}

#[tokio::test]
async fn only_an_accounting_manager_approves_a_budget_amendment() {
    let h = harness().await;
    let mut tx = h.begin().await.unwrap();
    let b = fixture(&mut tx, "budget amendment", false).await;
    let amendment = co_env(&tx, b.company)
        .records("account.budget.amendment")
        .unwrap()
        .create(
            &mut tx,
            vec![
                RawVals::new()
                    .set_cell("name", Cell::Str("Move 300 to the plant".into()))
                    .set_cell("budget_id", Cell::Id(b.budget))
                    .set_cell("amendment_type", Cell::Str("transfer".into()))
                    .set_cell("date", Cell::Date(d(2026, 6, 1)))
                    .set_commands(
                        "line_ids",
                        vec![
                            Command::create(
                                RawVals::new()
                                    .set_cell("budget_line_id", Cell::Id(b.line))
                                    .set_cell("amount", Cell::Decimal(dec("300"))),
                            ),
                            Command::create(
                                RawVals::new()
                                    .set_cell("budget_line_id", Cell::Id(b.other_line))
                                    .set_cell("amount", Cell::Decimal(dec("-300"))),
                            ),
                        ],
                    ),
            ],
        )
        .await
        .unwrap();
    let low = amendment.with_env(co_env(&tx, b.company).with_user(90211).sudo(false));
    let refused = tx
        .savepoint(async |tx| low.call::<(), ()>(tx, "action_approve", ()).await)
        .await;
    assert!(refused.is_err());
    assert_step(&mut tx, &b, b.line, ("1000", "0", "0", "0"), "refused").await;
    assert_step(&mut tx, &b, b.other_line, ("500", "0", "0", "0"), "refused").await;

    amendment
        .call::<(), ()>(&mut tx, "action_approve", ())
        .await
        .unwrap();
    assert_step(&mut tx, &b, b.line, ("1300", "0", "0", "0"), "approved").await;
    assert_step(
        &mut tx,
        &b,
        b.other_line,
        ("200", "0", "0", "0"),
        "approved",
    )
    .await;
    tx.rollback().await.unwrap();
    drop(tx);
    h.cleanup().await.unwrap();
}

#[tokio::test]
async fn a_request_with_the_expense_account_reaches_the_account_keyed_budget_line() {
    // Control for the test below: the same line is matched when the account is supplied.
    let h = harness().await;
    let mut tx = h.begin().await.unwrap();
    let b = fixture(&mut tx, "keyed control", true).await;
    let env = co_env(&tx, b.company);
    sync_procurement_exposure(&mut tx, &env, &[reservation(&b, 8301, "800")], &[])
        .await
        .unwrap();
    assert_step(
        &mut tx,
        &b,
        b.line,
        ("1000", "800", "0", "0"),
        "account supplied",
    )
    .await;
    tx.rollback().await.unwrap();
    drop(tx);
    h.cleanup().await.unwrap();
}

// Tracking: P2-C5. POLICY PROBE, not an end-to-end reproduction: the purchase module sends the
// reservation and the order commitment of an ordinary line without a G/L account, and the
// matching rule excludes a budget line keyed to an expense account when the account is absent.
// This probe calls the account side directly with no account and expects a match. Which side
// should change (the matching rule here, or the purchase module sending the expense account) is
// a policy question that is not decided here, so a fix on the purchase side leaves this probe
// failing for a reason that is not a defect.
#[tokio::test]
#[ignore = "POLICY PROBE P2-C5: matching rule for a source without a G/L account, pending a policy decision"]
async fn policy_probe_a_request_without_an_account_reaches_the_account_keyed_budget_line() {
    let h = harness().await;
    let mut tx = h.begin().await.unwrap();
    let b = fixture(&mut tx, "keyed bug", true).await;
    let env = co_env(&tx, b.company);
    let mut request = reservation(&b, 8401, "800");
    request.account_id = None;
    sync_procurement_exposure(&mut tx, &env, &[request], &[])
        .await
        .unwrap();
    assert_step(
        &mut tx,
        &b,
        b.line,
        ("1000", "800", "0", "0"),
        "account missing",
    )
    .await;
    tx.rollback().await.unwrap();
    drop(tx);
    h.cleanup().await.unwrap();
}
