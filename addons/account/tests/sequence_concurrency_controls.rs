// SPDX-License-Identifier: MIT OR Apache-2.0
//! Journal sequence under concurrent posting: two real connections that post at the same time
//! take consecutive numbers from one chain, with no gap and no duplicate.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "tests"
)]

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use erp_sdk::Command;
use erp_sdk::prelude::*;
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

async fn company(tx: &mut Transaction, name: &str) -> i64 {
    let rows = tx
        .query("SELECT id::int8 FROM res_currency ORDER BY id LIMIT 1", &[])
        .await
        .unwrap();
    let currency = match rows.first() {
        Some(row) => row.get(0),
        None => erp_testkit::fixtures::seed_currency_in(tx).await.unwrap(),
    };
    tx.env()
        .records("res.company")
        .unwrap()
        .create(
            tx,
            vec![
                RawVals::new()
                    .set_cell("name", text(name))
                    .set_cell("currency_id", Cell::Id(currency)),
            ],
        )
        .await
        .unwrap()
        .ids()[0]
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

async fn journal(tx: &mut Transaction, company: i64, code: &str, default_account: i64) -> i64 {
    tx.query(
        "INSERT INTO account_journal (name, code, active, type, company_id, sequence, \
         refund_sequence, payment_sequence, sequence_reset, sequence_padding, color, \
         show_on_dashboard, default_account_id) \
         VALUES (jsonb_build_object('en_US', $2::text), $2::text, true, 'general', $1, 10, \
         false, false, 'month', 4, 0, true, $3) RETURNING id::int8",
        &[&company, &code, &default_account],
    )
    .await
    .unwrap()[0]
        .get(0)
}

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

/// The backends each poster's transactions ran on, as observed. A retried poster may reuse a
/// pooled backend, so the set records observed backend ids, not attempt counts.
#[derive(Debug, Default)]
struct PosterLog {
    pids: BTreeMap<&'static str, BTreeSet<i32>>,
    /// One `pg_stat_activity` sample in which every poster had a backend of its own blocked on a
    /// lock: two distinct backend ids, one per worker, seen waiting together.
    simultaneous: Option<BTreeMap<&'static str, i32>>,
}

/// The posting step of one unit of work; `Orm::run` retries it on a serialization failure.
async fn post_one(
    tx: &mut Transaction,
    id: i64,
    log: &Mutex<PosterLog>,
    worker: &'static str,
) -> Result<()> {
    let pid: i32 = tx.query("SELECT pg_backend_pid()::int4", &[]).await?[0].get(0);
    {
        let mut log = log.lock().unwrap();
        log.pids.entry(worker).or_default().insert(pid);
    }
    tx.env()
        .records("account.move")?
        .browse([id])?
        .call::<(), ()>(tx, "action_post", ())
        .await
}

/// Wait for one `pg_stat_activity` sample in which each poster has a backend of its own blocked
/// on a lock, the two backend ids distinct. The wait only shows a queued backend per worker; a
/// lock wait alone names neither the blocking row nor a retry. The held chain row is the intended
/// contention mechanism; the committed numbering asserted below is the evidence of the outcome.
async fn until_both_posters_wait(h: &Harness, log: &Mutex<PosterLog>) {
    let client = h.db().client().await.unwrap();
    let started = Instant::now();
    loop {
        let by_worker: BTreeMap<&'static str, BTreeSet<i32>> = {
            let log = log.lock().unwrap();
            log.pids.clone()
        };
        if by_worker.len() == 2 {
            let pids: Vec<i32> = by_worker.values().flatten().copied().collect();
            let rows = client
                .query(
                    "SELECT DISTINCT pid FROM pg_stat_activity \
                     WHERE pid = ANY($1::int4[]) AND wait_event_type = 'Lock'",
                    &[&pids],
                )
                .await
                .unwrap();
            let blocked: BTreeSet<i32> = rows.iter().map(|row| row.get(0)).collect();
            let sample: BTreeMap<&'static str, i32> = by_worker
                .iter()
                .filter_map(|(worker, children)| {
                    children
                        .iter()
                        .find(|pid| blocked.contains(*pid))
                        .map(|pid| (*worker, *pid))
                })
                .collect();
            if sample.len() == 2 {
                let distinct: BTreeSet<i32> = sample.values().copied().collect();
                if distinct.len() == 2 {
                    log.lock().unwrap().simultaneous = Some(sample);
                    return;
                }
            }
        }
        assert!(
            started.elapsed() < Duration::from_secs(20),
            "no sample showed both posters waiting on a lock at the same time"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

#[tokio::test]
async fn concurrent_postings_take_consecutive_numbers_without_gaps_or_duplicates() {
    let h = harness().await;
    let mut tx = h.begin().await.unwrap();
    posting_groups::seed(&mut tx, false).await;
    let company = company(&mut tx, "Concurrent books").await;
    let cash = account(&mut tx, company, "1010", "asset_cash").await;
    let capital = account(&mut tx, company, "3010", "equity").await;
    let journal = journal(&mut tx, company, "GEN", cash).await;
    let first = draft(&mut tx, company, journal, cash, capital, d(2024, 3, 1)).await;
    first
        .call::<(), ()>(&mut tx, "action_post", ())
        .await
        .unwrap();
    let one = draft(&mut tx, company, journal, cash, capital, d(2024, 3, 2)).await;
    let two = draft(&mut tx, company, journal, cash, capital, d(2024, 3, 3)).await;
    let (first_draft, second_draft) = (one.ids()[0], two.ids()[0]);
    tx.commit().await.unwrap();
    drop(tx);

    // Hold the chain row from a third connection, so both posters queue on it before the release.
    let blocker = h.db().client().await.unwrap();
    let chain = blocker
        .query_one(
            "SELECT journal_id, kind, period_key FROM account_sequence_chain \
             ORDER BY id LIMIT 1",
            &[],
        )
        .await
        .unwrap();
    let (chain_journal, chain_kind, chain_period): (i32, String, String) =
        (chain.get(0), chain.get(1), chain.get(2));
    blocker.batch_execute("BEGIN").await.unwrap();
    let locked = blocker
        .query(
            "SELECT 1 FROM account_sequence_chain WHERE journal_id = $1 AND kind = $2 \
             AND period_key = $3 FOR UPDATE",
            &[&chain_journal, &chain_kind, &chain_period],
        )
        .await
        .unwrap();
    assert_eq!(locked.len(), 1, "the chain row is held for the race");
    let harness = &h;
    let log = Arc::new(Mutex::new(PosterLog::default()));
    let first_log = Arc::clone(&log);
    let second_log = Arc::clone(&log);
    let release = async {
        until_both_posters_wait(harness, log.as_ref()).await;
        blocker.batch_execute("COMMIT").await.unwrap();
    };
    let (one, two, ()) = tokio::join!(
        harness.run(async move |tx| post_one(tx, first_draft, &first_log, "first").await),
        harness.run(async move |tx| post_one(tx, second_draft, &second_log, "second").await),
        release,
    );
    one.unwrap();
    two.unwrap();
    drop(blocker);
    {
        let log = log.lock().unwrap();
        for worker in ["first", "second"] {
            assert!(
                log.pids.get(worker).is_some_and(|pids| !pids.is_empty()),
                "{worker} never opened a posting transaction: {log:?}"
            );
        }
        let sample = log
            .simultaneous
            .as_ref()
            .expect("both posters were never seen waiting in one sample");
        assert_eq!(sample.len(), 2, "{sample:?}");
        let backends: BTreeSet<i32> = sample.values().copied().collect();
        assert_eq!(
            backends.len(),
            2,
            "each poster waits on a distinct backend: {sample:?}"
        );
    }

    let client = h.db().client().await.unwrap();
    let names: Vec<String> = client
        .query(
            "SELECT name FROM account_move WHERE journal_id = $1::bigint AND name IS NOT NULL \
             ORDER BY name",
            &[&journal],
        )
        .await
        .unwrap()
        .iter()
        .map(|row| row.get(0))
        .collect();
    let suffixes: BTreeSet<String> = names
        .iter()
        .map(|name| name.rsplit('/').next().unwrap().to_owned())
        .collect();
    assert_eq!(
        suffixes,
        BTreeSet::from(["0001".to_owned(), "0002".to_owned(), "0003".to_owned()]),
        "three postings take three consecutive numbers: {names:?}"
    );
    assert_eq!(names.len(), 3, "no duplicate number: {names:?}");

    let row = client
        .query_one(
            "SELECT next_number, last_name FROM account_sequence_chain WHERE journal_id = $1",
            &[&chain_journal],
        )
        .await
        .unwrap();
    assert_eq!(
        row.get::<_, i32>(0),
        4,
        "the chain hands out the next number"
    );
    assert_eq!(
        row.get::<_, Option<String>>(1).as_deref(),
        names.last().map(String::as_str)
    );

    let states: Vec<String> = client
        .query(
            "SELECT state FROM account_move WHERE journal_id = $1::bigint ORDER BY id",
            &[&journal],
        )
        .await
        .unwrap()
        .iter()
        .map(|row| row.get(0))
        .collect();
    assert_eq!(states, ["posted", "posted", "posted"]);
    h.cleanup().await.unwrap();
}
