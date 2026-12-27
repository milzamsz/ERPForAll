// SPDX-License-Identifier: MIT OR Apache-2.0
//! Upgrading `account` from the release before recognition plans (1.41.1) onto a database that
//! holds schedules: a running schedule that release started has no period records, and the
//! periods of an adopted schedule have no status. The earlier release is presented the way
//! `account_payments_upgrade.rs` does it: the current install with the new columns dropped, the
//! version marker rewound and the installed receipt given a digest no addon folder has.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "tests"
)]

#[path = "support/accounting.rs"]
mod accounting;

use accounting::*;
use erp_modules::ModuleName;
use erp_sdk::prelude::*;
use erp_sdk::{Context, SUPERUSER_ID};

/// A digest no addon folder has: the receipt of the release before recognition plans.
const EARLIER_ACCOUNT: &str =
    "addon-v1:0000000000000000000000000000000000000000000000000000000000000042";

async fn schedule(
    tx: &mut Transaction,
    company: i64,
    journal: i64,
    (debit, credit): (i64, i64),
    start: Date,
    periods: i32,
    total: &str,
) -> Records {
    let created = tx
        .env()
        .with_company(company)
        .unwrap()
        .records("account.recurring.entry")
        .unwrap()
        .create(
            tx,
            vec![
                RawVals::new()
                    .set_cell("name", text("Prepaid rent"))
                    .set_cell("entry_kind", text("deferred_expense"))
                    .set_cell("company_id", Cell::Id(company))
                    .set_cell("journal_id", Cell::Id(journal))
                    .set_cell("debit_account_id", Cell::Id(debit))
                    .set_cell("credit_account_id", Cell::Id(credit))
                    .set_cell("start_date", Cell::Date(start))
                    .set_cell("total_periods", Cell::Int(periods))
                    .set_cell("total_amount", Cell::Decimal(num(total))),
            ],
        )
        .await
        .unwrap();
    for action in ["action_start", "action_post_next_entry"] {
        created.call::<_, ()>(tx, action, ()).await.unwrap();
    }
    created
}

/// `(sequence, date, amount, state, kind, has a journal)` of every period of the schedule.
async fn periods_of(
    tx: &mut Transaction,
    schedule: i64,
) -> Vec<(i32, Date, Decimal, String, Option<String>, bool)> {
    tx.query(
        "SELECT sequence, date, amount, state::text, entry_kind::text, move_id IS NOT NULL \
         FROM account_recurring_period WHERE entry_id = $1 ORDER BY sequence",
        &[&schedule],
    )
    .await
    .unwrap()
    .iter()
    .map(|r| (r.get(0), r.get(1), r.get(2), r.get(3), r.get(4), r.get(5)))
    .collect()
}

/// Turns the database back into the release before recognition plans and upgrades `account`.
async fn rewind_and_upgrade(db: &erp_testkit::TestDb, plain: i64, adopted: i64) -> erp_sdk::Orm {
    let client = db.client().await.unwrap();
    // That release wrote no period for a schedule it posted itself; its only periods were the
    // reserved journals of adopted schedules, which `adopted` stands for.
    client
        .execute(
            "DELETE FROM account_recurring_period WHERE entry_id = $1",
            &[&plain],
        )
        .await
        .unwrap();
    client
        .execute(
            "UPDATE account_recurring_entry SET issued_schedule = '{\"schedule\": \"t.adopted\"}' \
             WHERE id = $1",
            &[&adopted],
        )
        .await
        .unwrap();
    client
        .batch_execute(
            "ALTER TABLE account_recurring_period DROP COLUMN state, DROP COLUMN entry_kind, \
                 DROP COLUMN net_amount; \
             UPDATE ir_module_module SET latest_version = '1.41.1' WHERE name = 'account'",
        )
        .await
        .unwrap();
    let changed = client
        .execute(
            "UPDATE installed_addon_identity SET content_hash = $1 WHERE name = 'account'",
            &[&EARLIER_ACCOUNT],
        )
        .await
        .unwrap();
    assert_eq!(changed, 1);
    let mut previous = identities();
    previous.insert(
        ModuleName::new("account").unwrap(),
        EARLIER_ACCOUNT.to_owned(),
    );

    let system = system(db, Some(previous));
    let outcome = Box::pin(system.button_immediate_upgrade(
        &system.system_env(Context::new()),
        &[ModuleName::new("account").unwrap()],
    ))
    .await
    .unwrap();
    assert!(outcome.post_commit.is_clean(), "{:?}", outcome.post_commit);
    outcome.orm
}

#[test]
fn an_upgrade_plans_the_remaining_periods_of_running_schedules() {
    big_stack(upgrade_body);
}

async fn upgrade_body() {
    let (db, orm) = install().await;
    let mut tx = orm.begin(SUPERUSER_ID).await.unwrap();
    let company = main_company(&mut tx).await;
    tx.commit().await.unwrap();
    periods(&orm, company).await;
    let mut tx = orm.begin(SUPERUSER_ID).await.unwrap();
    let b = books(&mut tx, company).await;
    let prepaid = account(&mut tx, company, "141200", "asset_current").await;
    let general = journal(&mut tx, company, "DEF1", "general", None).await;
    let plain = schedule(
        &mut tx,
        company,
        general,
        (b.expense, prepaid),
        d(2024, 1, 31),
        3,
        "100",
    )
    .await
    .ids()[0];
    let adopted = schedule(
        &mut tx,
        company,
        general,
        // the other way round, as the schedule of a credit note
        (prepaid, b.expense),
        d(2024, 2, 10),
        2,
        "60",
    )
    .await
    .ids()[0];
    tx.commit().await.unwrap();
    drop(tx);
    drop(orm);

    let orm = rewind_and_upgrade(&db, plain, adopted).await;

    let mut tx = orm.begin(SUPERUSER_ID).await.unwrap();
    let kind = Some("deferred_expense".to_owned());
    // the periods not yet posted, with the amounts of the whole schedule, dated on from the
    // schedule's next date; the posted one is not rebuilt
    let planned = vec![
        (
            2,
            d(2024, 2, 29),
            num("33.33"),
            "planned".to_owned(),
            kind.clone(),
            false,
        ),
        (
            3,
            d(2024, 3, 29),
            num("33.34"),
            "planned".to_owned(),
            kind.clone(),
            false,
        ),
    ];
    assert_eq!(periods_of(&mut tx, plain).await, planned);
    // the periods that were there get their status from the schedule's counter
    let reserved = vec![
        (
            1,
            d(2024, 2, 10),
            num("30"),
            "posted".to_owned(),
            kind.clone(),
            true,
        ),
        (
            2,
            d(2024, 3, 10),
            num("30"),
            "planned".to_owned(),
            kind.clone(),
            false,
        ),
    ];
    assert_eq!(periods_of(&mut tx, adopted).await, reserved);

    // and the periods that were there count for the analysis on the side of their schedule
    let net: Vec<Decimal> = tx
        .query(
            "SELECT net_amount FROM account_recurring_period WHERE entry_id = ANY($1) \
             ORDER BY entry_id, sequence",
            &[&vec![plain, adopted]],
        )
        .await
        .unwrap()
        .iter()
        .map(|r| r.get(0))
        .collect();
    assert_eq!(net, ["33.33", "33.34", "-30", "-30"].map(num));

    // a second run changes nothing
    erp_addon_account::recurring::upgrade::backfill_recognition_plan(
        &mut tx,
        &erp_sdk::migrations::SemverVersion::new(1, 41, 1),
    )
    .await
    .unwrap();
    assert_eq!(periods_of(&mut tx, plain).await, planned);
    assert_eq!(periods_of(&mut tx, adopted).await, reserved);

    // and the upgraded schedule posts its next period from the plan
    let records = tx
        .env()
        .with_company(company)
        .unwrap()
        .records("account.recurring.entry")
        .unwrap()
        .browse([plain])
        .unwrap();
    records
        .call::<_, ()>(&mut tx, "action_post_next_entry", ())
        .await
        .unwrap();
    let after = periods_of(&mut tx, plain).await;
    assert_eq!((after[0].3.as_str(), after[0].5), ("posted", true));
    let row = &tx
        .query(
            "SELECT posted_periods, next_date FROM account_recurring_entry WHERE id = $1",
            &[&plain],
        )
        .await
        .unwrap()[0];
    assert_eq!(row.get::<_, i32>(0), 2);
    assert_eq!(row.get::<_, Option<Date>>(1), Some(d(2024, 3, 29)));
    tx.rollback().await.unwrap();
}
