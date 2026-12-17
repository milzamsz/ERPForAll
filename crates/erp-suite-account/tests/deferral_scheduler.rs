// SPDX-License-Identifier: MIT OR Apache-2.0
//! The Deferral Scheduler addon on a full install: the user it ships, the hourly job run as that
//! user under the installed access rules, the company switch that keeps the scheduler's companies
//! in step, and a refused schedule that does not hold the others back.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "tests"
)]

mod installed;
use erp_sdk::jobs::{StepArgs, StepOutcome};
use erp_sdk::prelude::*;
use erp_sdk::serde_json::Value as Json;
use erp_sdk::{Orm, SUPERUSER_ID};
use erp_testkit::TestDb;
use installed::{account, big_stack, company, journal, periods, policy_orm, text, xml_id};

const KIND: &str = "account_deferral_scheduler.post_due";

async fn install() -> (TestDb, Orm) {
    assert_eq!(erp_addon_account_deferral_scheduler::job_kinds().len(), 1);
    installed::install("account_deferral_scheduler").await
}

struct Books {
    company: i64,
    journal: i64,
    prepaid: i64,
    expense: i64,
}

async fn books(tx: &mut Transaction, company: i64) -> Books {
    Books {
        company,
        journal: journal(tx, company, "DEF").await,
        prepaid: account(tx, company, "141200", "asset_current").await,
        expense: account(tx, company, "600000", "expense").await,
    }
}

/// A started schedule of three periods of 100 in total, the first one due at `start`.
async fn running(tx: &mut Transaction, b: &Books, journal: i64, start: Date) -> Records {
    let created = tx
        .env()
        .with_company(b.company)
        .unwrap()
        .records("account.recurring.entry")
        .unwrap()
        .create(
            tx,
            vec![
                RawVals::new()
                    .set_cell("name", text("Prepaid rent"))
                    .set_cell("entry_kind", text("deferred_expense"))
                    .set_cell("company_id", Cell::Id(b.company))
                    .set_cell("journal_id", Cell::Id(journal))
                    .set_cell("debit_account_id", Cell::Id(b.expense))
                    .set_cell("credit_account_id", Cell::Id(b.prepaid))
                    .set_cell("start_date", Cell::Date(start))
                    .set_cell("total_periods", Cell::Int(3))
                    .set_cell("total_amount", Cell::Decimal("100".parse().unwrap())),
            ],
        )
        .await
        .unwrap();
    created.call::<_, ()>(tx, "action_start", ()).await.unwrap();
    created
}

async fn auto_post(tx: &mut Transaction, company: i64, on: bool) {
    tx.env()
        .records("res.company")
        .unwrap()
        .browse([company])
        .unwrap()
        .write(
            tx,
            RawVals::new().set_cell("deferral_auto_post", Cell::Bool(on)),
        )
        .await
        .unwrap();
}

async fn member(tx: &mut Transaction, user: i64, company: i64) -> bool {
    !tx.query(
        "SELECT 1 FROM res_company_users_rel WHERE user_id = $1 AND cid = $2",
        &[&user, &company],
    )
    .await
    .unwrap()
    .is_empty()
}

/// `(state, posted periods, reason of the last refusal)` of the schedule.
async fn progress(tx: &mut Transaction, schedule: &Records) -> (String, i32, Option<String>) {
    let rows = tx
        .query(
            "SELECT state::text, COALESCE(posted_periods, 0), post_error \
             FROM account_recurring_entry WHERE id = $1",
            &[&schedule.ids()[0]],
        )
        .await
        .unwrap();
    (rows[0].get(0), rows[0].get(1), rows[0].get(2))
}

/// One step of the job as `worker`, continuing from `progress`.
async fn step(tx: &mut Transaction, progress: Option<Json>) -> StepOutcome {
    let args = StepArgs {
        payload: Json::Null,
        progress,
        attempt: 1,
    };
    tx.env()
        .records("account.recurring.entry")
        .unwrap()
        .call(tx, "_post_due", (args,))
        .await
        .unwrap()
}

fn counts(outcome: &StepOutcome) -> (u64, Option<i64>, Option<i64>) {
    (
        outcome.processed,
        outcome.progress["posted"].as_i64(),
        outcome.progress["failed"].as_i64(),
    )
}

async fn set_journal_active(tx: &mut Transaction, journal: i64, active: bool) {
    tx.execute(
        "UPDATE account_journal SET active = $2 WHERE id = $1",
        &[&journal, &active],
    )
    .await
    .unwrap();
}

async fn as_worker(db: &TestDb, orm: &Orm, worker: i64) -> Transaction {
    policy_orm(db, orm)
        .await
        .begin(erp_orm::UserId::new(worker).unwrap())
        .await
        .unwrap()
}

#[test]
fn the_shipped_scheduler_posts_the_due_periods_of_the_companies_that_opted_in() {
    big_stack(opted_in_body);
}

async fn opted_in_body() {
    let (db, orm) = install().await;
    let mut tx = orm.begin(SUPERUSER_ID).await.unwrap();
    let main = xml_id(&mut tx, "base", "main_company").await;
    let worker = xml_id(&mut tx, "account_deferral_scheduler", "user_scheduler").await;
    // installing the addon gave the hourly job its one row, to run as the shipped user
    let scheduled = tx
        .query("SELECT 1 FROM erp_job WHERE kind = $1", &[&KIND])
        .await
        .unwrap();
    assert_eq!(scheduled.len(), 1);
    let on = company(&mut tx, main, "Posts by itself").await;
    let off = company(&mut tx, main, "Posts by hand").await;
    tx.commit().await.unwrap();
    periods(&orm, on).await;
    periods(&orm, off).await;

    let mut tx = orm.begin(SUPERUSER_ID).await.unwrap();
    // opting in makes the company one of the scheduler's, opting out takes it back
    assert!(!member(&mut tx, worker, on).await);
    auto_post(&mut tx, on, true).await;
    assert!(member(&mut tx, worker, on).await);
    auto_post(&mut tx, on, false).await;
    assert!(!member(&mut tx, worker, on).await);
    auto_post(&mut tx, on, true).await;
    // the scheduler's own company stays its own
    auto_post(&mut tx, main, true).await;
    auto_post(&mut tx, main, false).await;
    assert!(member(&mut tx, worker, main).await);

    let (on, off) = (books(&mut tx, on).await, books(&mut tx, off).await);
    let start = Date::from_ymd(2024, 1, 31).unwrap();
    let due = running(&mut tx, &on, on.journal, start).await;
    let later = running(
        &mut tx,
        &on,
        on.journal,
        Date::from_ymd(2099, 1, 31).unwrap(),
    )
    .await;
    let spare = journal(&mut tx, on.company, "OLD").await;
    let stuck = running(&mut tx, &on, spare, start).await;
    set_journal_active(&mut tx, spare, false).await;
    let by_hand = running(&mut tx, &off, off.journal, start).await;
    tx.install_audit_schema().await.unwrap();
    tx.commit().await.unwrap();

    let mut job = as_worker(&db, &orm, worker).await;
    // three periods of `due`, and one attempt on `stuck` that keeps its reason
    let first = step(&mut job, None).await;
    assert!(first.finished);
    assert_eq!(
        counts(&first),
        (4, Some(3), Some(1)),
        "{:?}",
        progress(&mut job, &stuck).await
    );
    assert_eq!(progress(&mut job, &due).await, ("done".to_owned(), 3, None));
    for untouched in [&later, &by_hand] {
        assert_eq!(
            progress(&mut job, untouched).await,
            ("running".to_owned(), 0, None)
        );
    }
    let (state, posted, reason) = progress(&mut job, &stuck).await;
    assert_eq!((state.as_str(), posted), ("running", 0));
    assert!(reason.is_some_and(|reason| !reason.is_empty()));

    // the reason is the job's: an accountant cannot write it
    let forged = job
        .savepoint(async |tx| {
            stuck
                .with_env(tx.env())
                .write(tx, RawVals::new().set_cell("post_error", text("fine")))
                .await
        })
        .await
        .unwrap_err();
    assert!(forged.message().contains("posting job"), "{forged:?}");

    // nothing else is due: the next run only meets the refusal again
    assert_eq!(counts(&step(&mut job, None).await), (1, Some(0), Some(1)));

    // with its cause gone, the next run posts the schedule and clears the reason
    set_journal_active(&mut job, spare, true).await;
    assert_eq!(counts(&step(&mut job, None).await), (3, Some(3), Some(0)));
    assert_eq!(
        progress(&mut job, &stuck).await,
        ("done".to_owned(), 3, None)
    );
    job.rollback().await.unwrap();
}

#[test]
fn a_step_posts_at_most_its_batch_and_the_next_one_continues() {
    big_stack(batch_body);
}

async fn batch_body() {
    let (db, orm) = install().await;
    let mut tx = orm.begin(SUPERUSER_ID).await.unwrap();
    let main = xml_id(&mut tx, "base", "main_company").await;
    let worker = xml_id(&mut tx, "account_deferral_scheduler", "user_scheduler").await;
    tx.commit().await.unwrap();
    periods(&orm, main).await;

    let mut tx = orm.begin(SUPERUSER_ID).await.unwrap();
    auto_post(&mut tx, main, true).await;
    let changed = tx
        .execute(
            "UPDATE ir_config_parameter SET value = '2' \
             WHERE key = 'account_deferral_scheduler.post_batch'",
            &[],
        )
        .await
        .unwrap();
    assert_eq!(changed, 1, "the install creates the parameter's row");
    let b = books(&mut tx, main).await;
    let started = running(&mut tx, &b, b.journal, Date::from_ymd(2024, 1, 31).unwrap()).await;
    tx.install_audit_schema().await.unwrap();
    tx.commit().await.unwrap();

    let mut job = as_worker(&db, &orm, worker).await;
    let first = step(&mut job, None).await;
    assert!(!first.finished);
    assert_eq!(counts(&first), (2, Some(2), Some(0)));
    assert_eq!(progress(&mut job, &started).await.1, 2);

    let second = step(&mut job, Some(first.progress)).await;
    assert!(second.finished);
    assert_eq!(counts(&second), (1, Some(3), Some(0)));
    assert_eq!(
        progress(&mut job, &started).await,
        ("done".to_owned(), 3, None)
    );
    job.rollback().await.unwrap();
}
