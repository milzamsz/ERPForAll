// SPDX-License-Identifier: MIT OR Apache-2.0
//! Deferral schedules with exact numbers: 1,200 over 12 months, leap-year dates, a hard lock
//! date, a caller without access, and one effect for a retried or concurrent post.
use super::*;
use erp_addon_account::locking::{LockField, LockPatch, change_lock_dates};
use erp_testkit::{backend_pid, wait_until_blocked};
use std::time::Duration;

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

struct Books {
    company: i64,
    journal: i64,
    prepaid: i64,
    expense: i64,
}

async fn books(tx: &mut Transaction, name: &str) -> Books {
    seed_once(tx).await;
    let usd = ensure_currency(tx, "USD", "$").await;
    let company = make_company(tx, name, usd).await;
    Books {
        company,
        journal: make_journal(tx, company, "Recognition", "DEF").await,
        prepaid: make_account(tx, company, "Prepaid", "1412", "asset_current").await,
        expense: make_account(tx, company, "Expense", "5910", "expense").await,
    }
}

/// Equal installments of `total` over `periods` months, the first one dated `start`.
fn terms(b: &Books, periods: i32, total: &str, start: Date) -> RawVals {
    RawVals::new()
        .set_cell("name", Cell::Str("Annual prepayment".into()))
        .set_cell("entry_kind", Cell::Str("deferred_expense".into()))
        .set_cell("allocation_method", Cell::Str("equal".into()))
        .set_cell("company_id", Cell::Id(b.company))
        .set_cell("journal_id", Cell::Id(b.journal))
        .set_cell("debit_account_id", Cell::Id(b.expense))
        .set_cell("credit_account_id", Cell::Id(b.prepaid))
        .set_cell("start_date", Cell::Date(start))
        .set_cell("total_periods", Cell::Int(periods))
        .set_cell("total_amount", Cell::Decimal(dec(total)))
}

async fn started(tx: &mut Transaction, b: &Books, vals: RawVals) -> Records {
    let entry = co_env(tx, b.company)
        .records("account.recurring.entry")
        .unwrap()
        .create(tx, vec![vals])
        .await
        .unwrap();
    entry.call::<_, ()>(tx, "action_start", ()).await.unwrap();
    entry
}

/// `(sequence, date, amount, state, move)` of every period of the schedule.
async fn periods(
    tx: &mut Transaction,
    schedule: &Records,
) -> Vec<(i32, Date, Decimal, String, Option<i64>)> {
    tx.query(
        "SELECT sequence, date, amount, state::text, move_id::int8 \
         FROM account_recurring_period WHERE entry_id = $1 ORDER BY sequence",
        &[&schedule.ids()[0]],
    )
    .await
    .unwrap()
    .iter()
    .map(|r| (r.get(0), r.get(1), r.get(2), r.get(3), r.get(4)))
    .collect()
}

/// Sum of the posted journal items of `account`.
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

async fn journals(tx: &mut Transaction, journal: i64) -> i64 {
    tx.query(
        "SELECT count(*)::int8 FROM account_move WHERE journal_id = $1",
        &[&journal],
    )
    .await
    .unwrap()[0]
        .get(0)
}

async fn post_next(tx: &mut Transaction, schedule: &Records) -> Result<()> {
    let schedule = schedule.clone();
    tx.savepoint(async move |tx| {
        schedule
            .call::<_, ()>(tx, "action_post_next_entry", ())
            .await
    })
    .await
}

#[tokio::test]
async fn twelve_months_of_100_recognize_1200_exactly_and_a_retry_posts_nothing_more() {
    let h = harness().await;
    let mut tx = h.begin().await.unwrap();
    let b = books(&mut tx, "twelve months").await;
    let schedule = started(&mut tx, &b, terms(&b, 12, "1200", d(2024, 1, 31))).await;

    let plan = periods(&mut tx, &schedule).await;
    assert_eq!(plan.len(), 12);
    assert!(
        plan.iter()
            .all(|p| p.2 == dec("100") && p.3 == "planned" && p.4.is_none()),
        "{plan:?}"
    );
    assert_eq!(plan.iter().map(|p| p.2).sum::<Decimal>(), dec("1200"));

    for k in 1..=12_i64 {
        post_next(&mut tx, &schedule).await.unwrap();
        let now = periods(&mut tx, &schedule).await;
        let recognized: Decimal = now.iter().filter(|p| p.3 == "posted").map(|p| p.2).sum();
        let remaining: Decimal = now.iter().filter(|p| p.3 == "planned").map(|p| p.2).sum();
        assert_eq!(recognized, Decimal::from(100 * k), "after period {k}");
        assert_eq!(recognized + remaining, dec("1200"), "after period {k}");
        // the general ledger follows the schedule period by period
        assert_eq!(ledger(&mut tx, b.expense).await, Decimal::from(100 * k));
        assert_eq!(ledger(&mut tx, b.prepaid).await, Decimal::from(-100 * k));
    }

    // every recognition journal is two items that balance to zero
    let shapes = tx
        .query(
            "SELECT m.id::int8, count(l.id)::int8, COALESCE(sum(l.balance), 0) \
             FROM account_move m JOIN account_move_line l ON l.move_id = m.id \
             WHERE m.id IN (SELECT move_id FROM account_recurring_period WHERE entry_id = $1) \
             GROUP BY m.id",
            &[&schedule.ids()[0]],
        )
        .await
        .unwrap();
    assert_eq!(shapes.len(), 12);
    for row in &shapes {
        assert_eq!(row.get::<_, i64>(1), 2);
        assert_eq!(row.get::<_, Decimal>(2), Decimal::ZERO);
    }

    // a retried post after the last period is refused and adds nothing
    let before = journals(&mut tx, b.journal).await;
    assert_eq!(before, 12);
    for _ in 0..2 {
        assert!(post_next(&mut tx, &schedule).await.is_err());
    }
    assert_eq!(journals(&mut tx, b.journal).await, before);
    assert_eq!(ledger(&mut tx, b.expense).await, dec("1200"));
    assert_eq!(ledger(&mut tx, b.prepaid).await, dec("-1200"));
    let state: String = tx
        .query(
            "SELECT state::text FROM account_recurring_entry WHERE id = $1",
            &[&schedule.ids()[0]],
        )
        .await
        .unwrap()[0]
        .get(0);
    assert_eq!(state, "done");
    tx.rollback().await.unwrap();
    drop(tx);
    h.cleanup().await.unwrap();
}

#[tokio::test]
async fn a_leap_february_keeps_the_month_end_and_the_daily_method_weights_29_days() {
    let h = harness().await;
    let mut tx = h.begin().await.unwrap();
    let leap = books(&mut tx, "leap").await;
    let plain = books(&mut tx, "non-leap").await;

    let in_leap = started(&mut tx, &leap, terms(&leap, 12, "1200", d(2024, 1, 31))).await;
    let in_plain = started(&mut tx, &plain, terms(&plain, 12, "1200", d(2023, 1, 31))).await;
    let dates =
        |p: &[(i32, Date, Decimal, String, Option<i64>)]| p.iter().map(|r| r.1).collect::<Vec<_>>();
    assert_eq!(
        dates(&periods(&mut tx, &in_leap).await),
        [
            d(2024, 1, 31),
            d(2024, 2, 29),
            d(2024, 3, 31),
            d(2024, 4, 30),
            d(2024, 5, 31),
            d(2024, 6, 30),
            d(2024, 7, 31),
            d(2024, 8, 31),
            d(2024, 9, 30),
            d(2024, 10, 31),
            d(2024, 11, 30),
            d(2024, 12, 31),
        ]
    );
    assert_eq!(dates(&periods(&mut tx, &in_plain).await)[1], d(2023, 2, 28));
    // the leap-day period posts on 29 February with its full 100
    for _ in 0..2 {
        post_next(&mut tx, &in_leap).await.unwrap();
    }
    let second = periods(&mut tx, &in_leap).await[1].4.unwrap();
    let (on, amount): (Date, Decimal) = {
        let row = &tx
            .query(
                "SELECT m.date, l.balance FROM account_move m \
                 JOIN account_move_line l ON l.move_id = m.id AND l.account_id = $2 \
                 WHERE m.id = $1",
                &[&second, &leap.expense],
            )
            .await
            .unwrap()[0];
        (row.get(0), row.get(1))
    };
    assert_eq!((on, amount), (d(2024, 2, 29), dec("100")));

    // the daily method weighs the fiscal periods by their days: 10 a day over a leap year
    let daily = |b: &Books, from: Date, to: Date, total: &str| {
        terms(b, 12, total, from)
            .set_cell("allocation_method", Cell::Str("daily".into()))
            .set_cell("end_date", Cell::Date(to))
    };
    let leap_daily = started(
        &mut tx,
        &leap,
        daily(&leap, d(2024, 1, 1), d(2024, 12, 31), "3660"),
    )
    .await;
    let plain_daily = started(
        &mut tx,
        &plain,
        daily(&plain, d(2023, 1, 1), d(2023, 12, 31), "3650"),
    )
    .await;
    let leap_amounts: Vec<Decimal> = periods(&mut tx, &leap_daily)
        .await
        .iter()
        .map(|p| p.2)
        .collect();
    let plain_amounts: Vec<Decimal> = periods(&mut tx, &plain_daily)
        .await
        .iter()
        .map(|p| p.2)
        .collect();
    assert_eq!(leap_amounts[1], dec("290"), "{leap_amounts:?}");
    assert_eq!(plain_amounts[1], dec("280"), "{plain_amounts:?}");
    assert_eq!(leap_amounts.iter().copied().sum::<Decimal>(), dec("3660"));
    assert_eq!(plain_amounts.iter().copied().sum::<Decimal>(), dec("3650"));
    tx.rollback().await.unwrap();
    drop(tx);
    h.cleanup().await.unwrap();
}

/// Nobody chose the date of a scheduled journal, so a hard lock date moves it to the first open
/// month instead of blocking the schedule for good (P2-R2). Each period still posts once.
#[tokio::test]
async fn a_hard_lock_date_moves_the_period_to_the_first_open_month() {
    let h = harness().await;
    let mut tx = h.begin().await.unwrap();
    let b = books(&mut tx, "hard lock").await;
    let schedule = started(&mut tx, &b, terms(&b, 12, "1200", d(2024, 1, 31))).await;
    change_lock_dates(
        &mut tx,
        b.company,
        &LockPatch::new().set(LockField::Hard, Some(d(2024, 2, 29))),
    )
    .await
    .unwrap();
    for (posted, expense) in [(1_i64, "100"), (2, "200")] {
        post_next(&mut tx, &schedule).await.unwrap();
        let plan = periods(&mut tx, &schedule).await;
        assert_eq!(
            plan.iter().filter(|p| p.3 == "posted").count() as i64,
            posted,
            "{plan:?}"
        );
        assert_eq!(journals(&mut tx, b.journal).await, posted);
        assert_eq!(ledger(&mut tx, b.expense).await, dec(expense));
        assert_eq!(ledger(&mut tx, b.prepaid).await, -dec(expense));
    }
    let dates: Vec<Date> = tx
        .query(
            "SELECT date FROM account_move WHERE journal_id = $1 ORDER BY id",
            &[&b.journal],
        )
        .await
        .unwrap()
        .iter()
        .map(|row| row.get(0))
        .collect();
    assert_eq!(
        dates,
        [d(2024, 3, 31); 2],
        "January and February post in March"
    );
    tx.rollback().await.unwrap();
    drop(tx);
    h.cleanup().await.unwrap();
}

#[tokio::test]
async fn a_caller_without_accounting_access_cannot_post_a_period() {
    let h = harness().await;
    let mut tx = h.begin().await.unwrap();
    let b = books(&mut tx, "no access").await;
    let schedule = started(&mut tx, &b, terms(&b, 12, "1200", d(2024, 1, 31))).await;
    let low = schedule.with_env(co_env(&tx, b.company).with_user(90211).sudo(false));
    assert!(post_next(&mut tx, &low).await.is_err());
    assert!(
        periods(&mut tx, &schedule)
            .await
            .iter()
            .all(|p| p.3 == "planned" && p.4.is_none())
    );
    assert_eq!(journals(&mut tx, b.journal).await, 0);
    // the schedule still posts for a caller that has access
    post_next(&mut tx, &schedule).await.unwrap();
    assert_eq!(journals(&mut tx, b.journal).await, 1);
    tx.rollback().await.unwrap();
    drop(tx);
    h.cleanup().await.unwrap();
}

#[tokio::test]
async fn two_connections_posting_the_same_period_record_one_journal() {
    let h = harness().await;
    let mut setup = h.begin().await.unwrap();
    let b = books(&mut setup, "concurrent").await;
    let schedule = started(&mut setup, &b, terms(&b, 12, "1200", d(2024, 1, 31))).await;
    let id = schedule.ids()[0];
    setup.commit().await.unwrap();
    drop(setup);

    let handle = |tx: &Transaction| {
        co_env(tx, b.company)
            .records("account.recurring.entry")
            .unwrap()
            .browse([id])
            .unwrap()
    };
    let (mut first, mut second) = h.begin_pair().await.unwrap();
    let (on_first, on_second) = (handle(&first), handle(&second));
    // the second connection's snapshot still shows period 1 as planned
    let pid = backend_pid(&mut second).await.unwrap();
    on_first
        .call::<_, ()>(&mut first, "action_post_next_entry", ())
        .await
        .unwrap();
    let waiting = tokio::spawn(async move {
        let result = on_second
            .call::<_, ()>(&mut second, "action_post_next_entry", ())
            .await;
        (result, second)
    });
    // The second connection normally queues behind the first one's row lock; either way the
    // outcome below must hold.
    let _ = wait_until_blocked(&h, pid, Duration::from_secs(10)).await;
    first.commit().await.unwrap();
    drop(first);
    let (late, mut second) = waiting.await.unwrap();
    assert!(
        late.is_err(),
        "the late connection must not post period 1 a second time"
    );
    second.rollback().await.unwrap();
    drop(second);

    let mut check = h.begin().await.unwrap();
    let on_check = handle(&check);
    let after_one = periods(&mut check, &on_check).await;
    assert_eq!(
        after_one.iter().filter(|p| p.3 == "posted").count(),
        1,
        "{after_one:?}"
    );
    assert_eq!(journals(&mut check, b.journal).await, 1);
    assert_eq!(ledger(&mut check, b.expense).await, dec("100"));
    check.rollback().await.unwrap();
    drop(check);

    // the retry sees the first result and posts the next period, once
    let mut retry = h.begin().await.unwrap();
    let on_retry = handle(&retry);
    on_retry
        .call::<_, ()>(&mut retry, "action_post_next_entry", ())
        .await
        .unwrap();
    retry.commit().await.unwrap();
    drop(retry);
    let mut done = h.begin().await.unwrap();
    let on_done = handle(&done);
    let after_two = periods(&mut done, &on_done).await;
    let posted: Vec<_> = after_two.iter().filter(|p| p.3 == "posted").collect();
    assert_eq!(
        posted.iter().map(|p| p.0).collect::<Vec<_>>(),
        [1, 2],
        "{after_two:?}"
    );
    assert_ne!(posted[0].4, posted[1].4);
    assert_eq!(journals(&mut done, b.journal).await, 2);
    assert_eq!(ledger(&mut done, b.expense).await, dec("200"));
    assert_eq!(ledger(&mut done, b.prepaid).await, dec("-200"));
    done.rollback().await.unwrap();
    drop(done);
    h.cleanup().await.unwrap();
}
