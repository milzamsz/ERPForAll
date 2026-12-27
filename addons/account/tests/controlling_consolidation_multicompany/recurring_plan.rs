// SPDX-License-Identifier: MIT OR Apache-2.0
//! A schedule that is created, started and posted by hand: its periods are planned when it
//! starts, each posted period keeps its journal, and the plan does not move with a lock date.
use super::*;
use erp_addon_account::locking::{LockField, LockPatch, change_lock_dates};

struct Books {
    company: i64,
    journal: i64,
    prepaid: i64,
    expense: i64,
}

async fn books(tx: &mut Transaction, name: &str) -> Books {
    seed_security_groups(tx).await;
    let usd = ensure_currency(tx, "USD", "$").await;
    let company = make_company(tx, name, usd).await;
    Books {
        company,
        journal: make_journal(tx, company, "Recognition", "DEF").await,
        prepaid: make_account(tx, company, "Prepaid", "1412", "asset_current").await,
        expense: make_account(tx, company, "Expense", "5910", "expense").await,
    }
}

fn terms(b: &Books, periods: i32, total: &str) -> RawVals {
    RawVals::new()
        .set_cell("name", Cell::Str("Office rent".into()))
        .set_cell("entry_kind", Cell::Str("deferred_expense".into()))
        .set_cell("company_id", Cell::Id(b.company))
        .set_cell("journal_id", Cell::Id(b.journal))
        .set_cell("debit_account_id", Cell::Id(b.expense))
        .set_cell("credit_account_id", Cell::Id(b.prepaid))
        .set_cell("start_date", Cell::Date(d(2024, 1, 31)))
        .set_cell("total_periods", Cell::Int(periods))
        .set_cell("total_amount", Cell::Decimal(dec(total)))
}

async fn schedule(tx: &mut Transaction, b: &Books, vals: RawVals) -> Records {
    co_env(tx, b.company)
        .records("account.recurring.entry")
        .unwrap()
        .create(tx, vec![vals])
        .await
        .unwrap()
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

/// `(state, posted periods, next date, last journal)` of the schedule.
async fn progress(
    tx: &mut Transaction,
    schedule: &Records,
) -> (String, i32, Option<Date>, Option<i64>) {
    let row = &tx
        .query(
            "SELECT state::text, posted_periods, next_date, last_move_id::int8 \
             FROM account_recurring_entry WHERE id = $1",
            &[&schedule.ids()[0]],
        )
        .await
        .unwrap()[0];
    (row.get(0), row.get(1), row.get(2), row.get(3))
}

#[tokio::test]
async fn a_plain_schedule_plans_its_periods_and_posts_them_in_order() {
    let h = harness().await;
    let mut tx = h.begin().await.unwrap();
    let b = books(&mut tx, "Plain schedule").await;
    let schedule = schedule(&mut tx, &b, terms(&b, 3, "100")).await;
    assert!(periods(&mut tx, &schedule).await.is_empty());

    schedule
        .call::<_, ()>(&mut tx, "action_start", ())
        .await
        .unwrap();
    let planned = periods(&mut tx, &schedule).await;
    assert_eq!(
        planned,
        vec![
            (1, d(2024, 1, 31), dec("33.33"), "planned".to_owned(), None),
            (2, d(2024, 2, 29), dec("33.33"), "planned".to_owned(), None),
            (3, d(2024, 3, 31), dec("33.34"), "planned".to_owned(), None),
        ]
    );
    assert_eq!(
        progress(&mut tx, &schedule).await,
        ("running".to_owned(), 0, Some(d(2024, 1, 31)), None)
    );

    schedule
        .call::<_, ()>(&mut tx, "action_post_next_entry", ())
        .await
        .unwrap();
    let after = periods(&mut tx, &schedule).await;
    let first = after[0].4.expect("the posted period keeps its journal");
    assert_eq!(after[0].3, "posted");
    assert_eq!(after[1].3, "planned");
    assert_eq!(
        progress(&mut tx, &schedule).await,
        ("running".to_owned(), 1, Some(d(2024, 2, 29)), Some(first))
    );
    let entry = &tx
        .query(
            "SELECT m.state::text, m.date, \
                    (SELECT balance FROM account_move_line WHERE move_id = m.id AND account_id = $2), \
                    (SELECT balance FROM account_move_line WHERE move_id = m.id AND account_id = $3) \
             FROM account_move m WHERE m.id = $1",
            &[&first, &b.expense, &b.prepaid],
        )
        .await
        .unwrap()[0];
    assert_eq!(entry.get::<_, String>(0), "posted");
    assert_eq!(entry.get::<_, Date>(1), d(2024, 1, 31));
    assert_eq!(entry.get::<_, Decimal>(2), dec("33.33"));
    assert_eq!(entry.get::<_, Decimal>(3), dec("-33.33"));

    // the journal of a posted period belongs to the schedule
    let journal_entry = co_env(&tx, b.company)
        .records("account.move")
        .unwrap()
        .browse([first])
        .unwrap();
    assert!(
        journal_entry
            .call::<_, ()>(&mut tx, "button_draft", ())
            .await
            .is_err()
    );
    assert!(
        journal_entry
            .call::<(), Value>(&mut tx, "action_reverse", ())
            .await
            .is_err()
    );
    // and a schedule that posted cannot go back to draft
    assert!(
        schedule
            .call::<_, ()>(&mut tx, "action_reset_draft", ())
            .await
            .is_err()
    );

    for _ in 0..2 {
        schedule
            .call::<_, ()>(&mut tx, "action_post_next_entry", ())
            .await
            .unwrap();
    }
    let done = periods(&mut tx, &schedule).await;
    assert!(done.iter().all(|p| p.3 == "posted" && p.4.is_some()));
    let (state, posted, next, last) = progress(&mut tx, &schedule).await;
    assert_eq!((state.as_str(), posted, next), ("done", 3, None));
    assert_eq!(last, done[2].4);
    let recognised: Decimal = tx
        .query(
            "SELECT COALESCE(sum(l.balance), 0) FROM account_move_line l \
             JOIN account_move m ON m.id = l.move_id \
             WHERE m.state = 'posted' AND l.account_id = $1",
            &[&b.expense],
        )
        .await
        .unwrap()[0]
        .get(0);
    assert_eq!(recognised, dec("100"));
    assert!(
        schedule
            .call::<_, ()>(&mut tx, "action_post_next_entry", ())
            .await
            .is_err()
    );
    tx.rollback().await.unwrap();
    drop(tx);
    h.cleanup().await.unwrap();
}

#[tokio::test]
async fn resetting_a_started_schedule_drops_its_plan() {
    let h = harness().await;
    let mut tx = h.begin().await.unwrap();
    let b = books(&mut tx, "Reset schedule").await;
    let schedule = schedule(&mut tx, &b, terms(&b, 2, "50")).await;
    schedule
        .call::<_, ()>(&mut tx, "action_start", ())
        .await
        .unwrap();
    assert_eq!(periods(&mut tx, &schedule).await.len(), 2);

    schedule
        .call::<_, ()>(&mut tx, "action_reset_draft", ())
        .await
        .unwrap();
    assert!(periods(&mut tx, &schedule).await.is_empty());
    assert_eq!(
        progress(&mut tx, &schedule).await,
        ("draft".to_owned(), 0, None, None)
    );

    // the plan follows the terms the schedule has when it starts again
    schedule
        .write(
            &mut tx,
            RawVals::new()
                .set_cell("start_date", Cell::Date(d(2024, 6, 15)))
                .set_cell("period_months", Cell::Int(3)),
        )
        .await
        .unwrap();
    schedule
        .call::<_, ()>(&mut tx, "action_start", ())
        .await
        .unwrap();
    let dates: Vec<Date> = periods(&mut tx, &schedule)
        .await
        .iter()
        .map(|p| p.1)
        .collect();
    assert_eq!(dates, [d(2024, 6, 15), d(2024, 9, 15)]);

    // a period is planned by its schedule only
    let period = co_env(&tx, b.company)
        .records("account.recurring.period")
        .unwrap();
    assert!(
        period
            .create(
                &mut tx,
                vec![
                    RawVals::new()
                        .set_cell("entry_id", Cell::Id(schedule.ids()[0]))
                        .set_cell("sequence", Cell::Int(9))
                        .set_cell("date", Cell::Date(d(2024, 12, 1)))
                        .set_cell("amount", Cell::Decimal(dec("1"))),
                ],
            )
            .await
            .is_err()
    );
    tx.rollback().await.unwrap();
    drop(tx);
    h.cleanup().await.unwrap();
}

#[tokio::test]
async fn a_locked_period_posts_later_and_the_plan_keeps_its_dates() {
    let h = harness().await;
    let mut tx = h.begin().await.unwrap();
    let b = books(&mut tx, "Locked schedule").await;
    let schedule = schedule(&mut tx, &b, terms(&b, 3, "90")).await;
    schedule
        .call::<_, ()>(&mut tx, "action_start", ())
        .await
        .unwrap();
    change_lock_dates(
        &mut tx,
        b.company,
        &LockPatch::new().set(LockField::FiscalYear, Some(d(2024, 2, 15))),
    )
    .await
    .unwrap();

    schedule
        .call::<_, ()>(&mut tx, "action_post_next_entry", ())
        .await
        .unwrap();
    let after = periods(&mut tx, &schedule).await;
    assert_eq!(
        (after[0].1, after[0].3.as_str()),
        (d(2024, 1, 31), "posted")
    );
    let posted_on: Date = tx
        .query(
            "SELECT date FROM account_move WHERE id = $1",
            &[&after[0].4.unwrap()],
        )
        .await
        .unwrap()[0]
        .get(0);
    assert!(
        posted_on > d(2024, 2, 15),
        "the journal is dated after the lock, got {posted_on}"
    );
    // the next period is still the planned one, not one interval after the moved journal
    assert_eq!(progress(&mut tx, &schedule).await.2, Some(d(2024, 2, 29)));
    assert_eq!(after[1].1, d(2024, 2, 29));
    tx.rollback().await.unwrap();
    drop(tx);
    h.cleanup().await.unwrap();
}

fn daily_terms(b: &Books, start: Date, end: Date, total: &str) -> RawVals {
    terms(b, 12, total)
        .set_cell("allocation_method", Cell::Str("daily".into()))
        .set_cell("start_date", Cell::Date(start))
        .set_cell("end_date", Cell::Date(end))
}

#[tokio::test]
async fn a_daily_schedule_plans_the_fiscal_periods_between_its_dates() {
    let h = harness().await;
    let mut tx = h.begin().await.unwrap();
    let b = books(&mut tx, "Daily schedule").await;
    let vals = daily_terms(&b, d(2024, 1, 15), d(2024, 4, 14), "910");
    let schedule = schedule(&mut tx, &b, vals).await;
    schedule
        .call::<_, ()>(&mut tx, "action_start", ())
        .await
        .unwrap();
    // 17 + 29 + 31 + 14 days, each period dated on its last day of service
    assert_eq!(
        periods(&mut tx, &schedule).await,
        vec![
            (1, d(2024, 1, 31), dec("170"), "planned".to_owned(), None),
            (2, d(2024, 2, 29), dec("290"), "planned".to_owned(), None),
            (3, d(2024, 3, 31), dec("310"), "planned".to_owned(), None),
            (4, d(2024, 4, 14), dec("140"), "planned".to_owned(), None),
        ]
    );
    assert_eq!(
        progress(&mut tx, &schedule).await,
        ("running".to_owned(), 0, Some(d(2024, 1, 31)), None)
    );
    let counted: i32 = tx
        .query(
            "SELECT total_periods FROM account_recurring_entry WHERE id = $1",
            &[&schedule.ids()[0]],
        )
        .await
        .unwrap()[0]
        .get(0);
    assert_eq!(counted, 4);
    for _ in 0..4 {
        schedule
            .call::<_, ()>(&mut tx, "action_post_next_entry", ())
            .await
            .unwrap();
    }
    assert_eq!(progress(&mut tx, &schedule).await.0, "done");

    let model = co_env(&tx, b.company)
        .records("account.recurring.entry")
        .unwrap();
    for bad in [
        daily_terms(&b, d(2024, 1, 15), d(2024, 1, 14), "910"),
        terms(&b, 12, "910").set_cell("allocation_method", Cell::Str("daily".into())),
    ] {
        let refused = model.create(&mut tx, vec![bad]).await.unwrap_err();
        assert_eq!(refused.kind(), ErrorKind::Validation, "{refused}");
    }
    // eleven years of months are more than the administrator's bound (120 unless changed)
    let vals = daily_terms(&b, d(2024, 1, 1), d(2034, 12, 31), "1320");
    let long = self::schedule(&mut tx, &b, vals).await;
    let refused = long
        .call::<_, ()>(&mut tx, "action_start", ())
        .await
        .unwrap_err();
    assert!(
        refused.to_string().contains("account.deferral_max_periods")
            && refused.to_string().contains("132"),
        "{refused}"
    );
    assert!(periods(&mut tx, &long).await.is_empty());
    tx.rollback().await.unwrap();
    drop(tx);
    h.cleanup().await.unwrap();
}

#[tokio::test]
async fn terms_a_schedule_cannot_run_with_are_refused() {
    let h = harness().await;
    let mut tx = h.begin().await.unwrap();
    let b = books(&mut tx, "Refused schedule").await;
    let model = co_env(&tx, b.company)
        .records("account.recurring.entry")
        .unwrap();
    for bad in [
        terms(&b, 3, "100").set_cell("credit_account_id", Cell::Id(b.expense)),
        terms(&b, 0, "100"),
        terms(&b, 3, "100").set_cell("period_months", Cell::Int(0)),
        terms(&b, 3, "-1"),
    ] {
        let refused = model.create(&mut tx, vec![bad]).await.unwrap_err();
        assert_eq!(refused.kind(), ErrorKind::Validation, "{refused}");
    }

    // a draft may still be without an amount; starting it may not
    let empty = schedule(&mut tx, &b, terms(&b, 3, "0")).await;
    assert!(
        empty
            .call::<_, ()>(&mut tx, "action_start", ())
            .await
            .is_err()
    );
    // more periods than the administrator's bound (120 unless changed)
    let long = schedule(&mut tx, &b, terms(&b, 121, "1210")).await;
    let refused = long
        .call::<_, ()>(&mut tx, "action_start", ())
        .await
        .unwrap_err();
    assert!(
        refused.to_string().contains("account.deferral_max_periods"),
        "{refused}"
    );
    assert!(periods(&mut tx, &long).await.is_empty());
    tx.rollback().await.unwrap();
    drop(tx);
    h.cleanup().await.unwrap();
}

async fn call(tx: &mut Transaction, schedule: &Records, action: &'static str) -> Result<()> {
    let schedule = schedule.clone();
    tx.savepoint(async move |tx| schedule.call::<_, ()>(tx, action, ()).await)
        .await
}

/// The reason why `action` is refused on the schedule.
async fn refusal(tx: &mut Transaction, schedule: &Records, action: &'static str) -> String {
    call(tx, schedule, action)
        .await
        .unwrap_err()
        .message()
        .to_owned()
}

async fn balance(tx: &mut Transaction, account: i64) -> Decimal {
    tx.query(
        "SELECT COALESCE(SUM(l.balance), 0) FROM account_move_line l \
         JOIN account_move m ON m.id = l.move_id WHERE m.state = 'posted' AND l.account_id = $1",
        &[&account],
    )
    .await
    .unwrap()[0]
        .get(0)
}

#[tokio::test]
async fn a_stopped_recurring_entry_posts_nothing_more() {
    let h = harness().await;
    let mut tx = h.begin().await.unwrap();
    let b = books(&mut tx, "Ended lease").await;
    let lease = terms(&b, 24, "240000000").set_cell("entry_kind", Cell::Str("recurring".into()));
    let schedule = schedule(&mut tx, &b, lease).await;
    assert!(call(&mut tx, &schedule, "action_stop").await.is_err());
    call(&mut tx, &schedule, "action_start").await.unwrap();
    // nothing is posted yet, so the schedule can still be corrected
    let refused = refusal(&mut tx, &schedule, "action_stop").await;
    assert!(refused.contains("Reset it to draft"), "{refused}");
    for _ in 0..6 {
        call(&mut tx, &schedule, "action_post_next_entry")
            .await
            .unwrap();
    }
    let last = progress(&mut tx, &schedule).await.3;
    let refused = refusal(&mut tx, &schedule, "action_reset_draft").await;
    assert!(refused.contains("Stop it"), "{refused}");

    call(&mut tx, &schedule, "action_stop").await.unwrap();
    assert_eq!(
        progress(&mut tx, &schedule).await,
        ("disabled".to_owned(), 6, None, last)
    );
    let kept = periods(&mut tx, &schedule).await;
    assert_eq!(kept.len(), 6);
    assert!(kept.iter().all(|p| p.3 == "posted" && p.4.is_some()));
    assert_eq!(balance(&mut tx, b.expense).await, dec("60000000"));
    for action in [
        "action_post_next_entry",
        "action_stop",
        "action_reset_draft",
    ] {
        assert!(call(&mut tx, &schedule, action).await.is_err(), "{action}");
    }
    tx.rollback().await.unwrap();
    drop(tx);
    h.cleanup().await.unwrap();
}

#[tokio::test]
async fn a_stopped_deferral_recognizes_the_rest_in_one_last_period() {
    let h = harness().await;
    let mut tx = h.begin().await.unwrap();
    let b = books(&mut tx, "Ended cover").await;
    let schedule = schedule(&mut tx, &b, terms(&b, 3, "100")).await;
    call(&mut tx, &schedule, "action_start").await.unwrap();
    call(&mut tx, &schedule, "action_post_next_entry")
        .await
        .unwrap();

    call(&mut tx, &schedule, "action_stop").await.unwrap();
    let kept = periods(&mut tx, &schedule).await;
    assert_eq!(kept.len(), 2);
    assert_eq!(kept[0].3, "posted");
    let (sequence, date, amount, state, journal) = kept[1].clone();
    assert_eq!(
        (sequence, amount, state.as_str(), journal),
        (2, dec("66.67"), "planned", None)
    );
    assert!(date > d(2024, 3, 31), "the last period is dated today");
    let (state, posted, next, _) = progress(&mut tx, &schedule).await;
    assert_eq!((state.as_str(), posted, next), ("running", 1, Some(date)));

    // a second click has nothing left to shorten
    let refused = refusal(&mut tx, &schedule, "action_stop").await;
    assert!(refused.contains("already due"), "{refused}");
    call(&mut tx, &schedule, "action_post_next_entry")
        .await
        .unwrap();
    let (state, posted, next, _) = progress(&mut tx, &schedule).await;
    assert_eq!((state.as_str(), posted, next), ("done", 2, None));
    assert_eq!(balance(&mut tx, b.expense).await, dec("100"));
    assert_eq!(balance(&mut tx, b.prepaid).await, dec("-100"));
    let refused = refusal(&mut tx, &schedule, "action_stop").await;
    assert!(refused.contains("Only a running schedule"), "{refused}");
    tx.rollback().await.unwrap();
    drop(tx);
    h.cleanup().await.unwrap();
}

/// Two schedules with the same landlord and rent account, each for its own branch.
#[tokio::test]
async fn each_schedule_posts_to_its_own_cost_center() {
    let h = harness().await;
    let mut tx = h.begin().await.unwrap();
    let b = books(&mut tx, "Two branches").await;
    let env = co_env(&tx, b.company);
    env.records("account.account")
        .unwrap()
        .browse([b.expense])
        .unwrap()
        .write(
            &mut tx,
            RawVals::new().set_cell("cost_center_policy", Cell::Str("mandatory".into())),
        )
        .await
        .unwrap();
    let landlord = env
        .records("res.partner")
        .unwrap()
        .create(
            &mut tx,
            vec![RawVals::new().set_cell("name", Cell::Str("Landlord".into()))],
        )
        .await
        .unwrap()
        .ids()[0];
    let plan = make_plan(&mut tx, "Cost Center").await;
    let mut centers = Vec::new();
    for name in ["North", "South"] {
        let center = RawVals::new()
            .set_cell("name", Cell::Str(name.into()))
            .set_cell("company_id", Cell::Id(b.company))
            .set_cell("plan_id", Cell::Id(plan));
        centers.push(
            env.records("account.analytic.account")
                .unwrap()
                .create(&mut tx, vec![center])
                .await
                .unwrap()
                .ids()[0],
        );
    }

    // the account asks for a cost center: known before the schedule runs, not at its first period
    let without = schedule(&mut tx, &b, terms(&b, 12, "120000000")).await;
    let refused = refusal(&mut tx, &without, "action_start").await;
    assert!(
        refused.contains("5910") && refused.contains("on the schedule"),
        "{refused}"
    );
    assert_eq!(progress(&mut tx, &without).await.0, "draft");

    let split =
        erp_sdk::serde_json::json!({ centers[0].to_string(): 40, centers[1].to_string(): 60 });
    for (total, entered, expected) in [
        (
            "120000000",
            RawVals::new().set_cell("analytic_account_id", Cell::Id(centers[0])),
            vec![(centers[0], dec("-10000000"))],
        ),
        (
            "180000000",
            RawVals::new().set_cell("analytic_account_id", Cell::Id(centers[1])),
            vec![(centers[1], dec("-15000000"))],
        ),
        (
            "120000000",
            RawVals::new().set_cell("analytic_distribution", Cell::Json(Arc::new(split))),
            vec![(centers[0], dec("-4000000")), (centers[1], dec("-6000000"))],
        ),
    ] {
        let rent = schedule(
            &mut tx,
            &b,
            terms(&b, 12, total).set_cell("partner_id", Cell::Id(landlord)),
        )
        .await;
        rent.write(&mut tx, entered).await.unwrap();
        call(&mut tx, &rent, "action_start").await.unwrap();
        call(&mut tx, &rent, "action_post_next_entry")
            .await
            .unwrap();
        let journal = progress(&mut tx, &rent).await.3.unwrap();
        let booked: Vec<(i64, Decimal)> = tx
            .query(
                "SELECT a.account_id::int8, a.amount FROM account_analytic_line a \
                 JOIN account_move_line l ON l.id = a.move_line_id \
                 WHERE l.move_id = $1 AND l.account_id = $2 ORDER BY a.account_id",
                &[&journal, &b.expense],
            )
            .await
            .unwrap()
            .iter()
            .map(|r| (r.get(0), r.get(1)))
            .collect();
        assert_eq!(booked, expected);
        let prepaid = tx
            .query(
                "SELECT analytic_account_id IS NULL AND analytic_distribution IS NULL \
                 FROM account_move_line WHERE move_id = $1 AND account_id = $2",
                &[&journal, &b.prepaid],
            )
            .await
            .unwrap();
        assert_eq!(prepaid.len(), 1);
        assert!(
            prepaid[0].get::<_, bool>(0),
            "the prepaid item has no center"
        );
    }

    // a cost center that no account of the schedule would carry is refused too
    let bank = make_account(&mut tx, b.company, "Bank", "1010", "asset_current").await;
    let transfer = terms(&b, 12, "120")
        .set_cell("debit_account_id", Cell::Id(bank))
        .set_cell("analytic_account_id", Cell::Id(centers[0]));
    let transfer = schedule(&mut tx, &b, transfer).await;
    let refused = refusal(&mut tx, &transfer, "action_start").await;
    assert!(refused.contains("Clear the cost center"), "{refused}");
    tx.rollback().await.unwrap();
    drop(tx);
    h.cleanup().await.unwrap();
}

#[path = "deferral_run.rs"]
mod deferral_run;
