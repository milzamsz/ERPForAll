// SPDX-License-Identifier: MIT OR Apache-2.0
//! Monthly document storage requires an offline owner migration.
#![allow(clippy::unwrap_used, clippy::panic, reason = "integration assertions")]
#[path = "../../erp-cli/tests/support/accounting.rs"]
mod accounting;

use erp_sdk::SUPERUSER_ID;

// Deliberately invalid declarations local to this test binary.
erp_sdk::monthly_table!("account.account", "name");
erp_sdk::monthly_table!("res.company", "create_date");
erp_sdk::monthly_table!("res.company", "write_date");

#[test]
fn ordinary_sync_preserves_public_keys_and_adopts_only_migrated_tables() {
    accounting::big_stack(check_storage);
}

async fn check_storage() {
    let (db, orm) = accounting::install().await;
    let client = db.client().await.unwrap();
    let registry = orm.registry();
    assert!(erp_orm::monthly_migration_sql(registry, "missing.model").is_err());
    assert!(erp_orm::monthly_migration_sql(registry, "res.partner").is_err());
    assert!(
        erp_orm::monthly_migration_sql(registry, "account.account")
            .unwrap_err()
            .message()
            .contains("Invalid monthly storage fields")
    );
    assert!(
        erp_orm::monthly_migration_sql(registry, "res.company")
            .unwrap_err()
            .message()
            .contains("Conflicting partition")
    );
    let migration = erp_orm::monthly_migration_sql(registry, "account.move").unwrap();
    let models =
        ["account.move", "account.move.line"].map(|name| orm.registry().model(name).unwrap().id);
    let mut tx = orm.begin(SUPERUSER_ID).await.unwrap();
    assert_point_plans(&mut tx, "auto").await;
    tx.init_models(&models).await.unwrap();
    tx.commit().await.unwrap();
    let keys = client
        .query(
            "SELECT FROM pg_constraint WHERE conrelid IN ('public.account_move'::regclass,
                 'public.account_move_line'::regclass) AND contype='p'
                 AND pg_get_constraintdef(oid)='PRIMARY KEY (id)'",
            &[],
        )
        .await
        .unwrap();
    assert_eq!(keys.len(), 2);
    client
        .batch_execute(include_str!("../../erp-orm/src/partition/monthly.sql"))
        .await
        .unwrap();
    // Convert only the document. Force sync to rebuild its line reference.
    client.batch_execute(&migration).await.unwrap();
    client
        .batch_execute(
            "DO $$ DECLARE fk name;
             BEGIN
                 SELECT c.conname INTO STRICT fk FROM pg_constraint c
                 JOIN pg_attribute a ON a.attrelid=c.conrelid AND a.attnum=c.conkey[1]
                 WHERE c.conrelid='public.account_move_line'::regclass AND a.attname='move_id'
                   AND c.contype='f' AND c.confrelid='erp_keys.account_move'::regclass;
                 EXECUTE format('ALTER TABLE public.account_move_line DROP CONSTRAINT %I',fk);
             END $$;",
        )
        .await
        .unwrap();
    for _ in 0..2 {
        let mut tx = orm.begin(SUPERUSER_ID).await.unwrap();
        assert_point_plans(&mut tx, "force_generic_plan").await;
        tx.init_models(&models).await.unwrap();
        tx.commit().await.unwrap();
        client
            .query_one(
                "SELECT c.oid FROM pg_constraint c
                 JOIN pg_attribute a ON a.attrelid=c.conrelid AND a.attnum=c.conkey[1]
                 WHERE c.conrelid='public.account_move_line'::regclass AND a.attname='move_id'
                   AND c.contype='f' AND c.confrelid='erp_keys.account_move'::regclass
                   AND c.convalidated AND pg_get_partkeydef(c.conrelid) IS NULL",
                &[],
            )
            .await
            .unwrap();
    }
    drop(tx);
    drop(client);
    drop(orm);
    db.cleanup().await.unwrap();
}

#[test]
fn point_reads_prune_by_cached_date_and_retry_after_a_move() {
    accounting::big_stack(check_point_reads);
}

async fn check_point_reads() {
    use accounting::{books, d, main_company, moves, periods, posted_entry};
    let (db, orm) = accounting::install().await;
    let mut tx = orm.begin(SUPERUSER_ID).await.unwrap();
    let company = main_company(&mut tx).await;
    tx.commit().await.unwrap();
    periods(&orm, company).await;
    let mut tx = erp_testkit::begin_audited_fixture(&orm, SUPERUSER_ID)
        .await
        .unwrap();
    let b = books(&mut tx, company).await;
    let admin = accounting::xml_id(&mut tx, "base", "group_system").await;
    accounting::user(&mut tx, "monthly.admin", company, &[admin]).await;
    let group = accounting::xml_id(&mut tx, "account", "group_account_user").await;
    let actor = accounting::user(&mut tx, "monthly.writer", company, &[group]).await;
    let other = accounting::other_company(&mut tx, company).await;
    let outsider = accounting::user(&mut tx, "monthly.other", other, &[group]).await;
    let mut ids = Vec::new();
    tx.capture_statements(true);
    for month in [1, 2] {
        ids.push(
            posted_entry(
                &mut tx,
                &b,
                b.bank,
                b.income,
                None,
                "100",
                d(2024, month, 10),
            )
            .await
            .ids()[0],
        );
    }
    // A single entry needs no self-join for locking or for its debit total.
    for prefix in [
        "UPDATE account_move m SET write_date = m.write_date WHERE m.id = $1",
        "UPDATE account_move SET name = $1 WHERE id = $2 AND date = $3",
    ] {
        assert!(
            tx.captured().iter().any(|s| s.starts_with(prefix)),
            "{prefix}"
        );
    }
    // The currency expression can change. The scalar aggregate must still
    // limit both the items and the update to this ID without rereading the header.
    let total_update = "UPDATE account_move m SET amount_total = ";
    assert!(tx.captured().iter().any(|sql| {
        sql.starts_with(total_update)
            && sql.contains("SUM(l.balance)")
            && sql.contains("FROM account_move_line l WHERE l.move_id = $1)")
            && sql.contains("AND m.id = $1 ")
            && sql.matches("account_move ").count() == 1
            && !sql.contains("GROUP BY")
    }));
    assert!(!tx.captured().iter().any(|s| {
        s.contains("COALESCE(l.name,m.name,'Journal Item')") || s.contains("'CIP Cost'")
    }));
    assert!(
        !tx.captured()
            .iter()
            .any(|sql| sql.contains("p.journal_id = "))
    );
    tx.capture_statements(false);
    let rows = tx.query("SELECT id FROM account_move WHERE id=ANY($1::int8[]) AND amount_total=100 AND state='posted'", &[&ids])
        .await.unwrap();
    assert_eq!(rows.len(), 2);
    // Multi-entry operations still need an ordered lock and explicit target
    // predicates on both UPDATEs, even under a generic plan.
    use erp_sdk::prelude::{Cell, RawVals};
    let line = |account, value| {
        erp_sdk::Command::create(
            RawVals::new()
                .set_cell("account_id", Cell::Id(account))
                .set_cell("balance", Cell::Decimal(accounting::num(value))),
        )
    };
    let drafts = [3, 4]
        .into_iter()
        .map(|month| {
            RawVals::new()
                .set_cell("date", Cell::Date(d(2024, month, 10)))
                .set_commands(
                    "line_ids",
                    vec![line(b.bank, "100"), line(b.income, "-100")],
                )
        })
        .collect();
    tx.capture_statements(true);
    let batch = moves(&tx, company).create(&mut tx, drafts).await.unwrap();
    let items = accounting::items_on(&mut tx, &[&batch], b.bank).await;
    items
        .write(
            &mut tx,
            RawVals::new().set_cell("account_id", Cell::Id(b.bank)),
        )
        .await
        .unwrap();
    batch
        .call::<(), ()>(&mut tx, "action_post", ())
        .await
        .unwrap();
    assert!(tx.captured().iter().any(|sql| {
        sql.starts_with("WITH held AS (SELECT id FROM account_move WHERE id = ANY($1::int8[])")
            && sql.contains("ORDER BY id FOR NO KEY UPDATE")
            && sql.contains("AND m.id = ANY($1::int8[])")
    }));
    assert!(tx.captured().iter().any(|sql| {
        sql.starts_with(total_update)
            && sql.contains("AND l.move_id = ANY($1::int8[])")
            && sql.contains("AND e.id = ANY($1::int8[]) GROUP BY e.id")
            && sql.contains("AND m.id = ANY($1::int8[])")
    }));
    tx.capture_statements(false);
    tx.commit().await.unwrap();
    let client = db.client().await.unwrap();
    client
        .batch_execute(include_str!("../../erp-orm/src/partition/monthly.sql"))
        .await
        .unwrap();
    client
        .batch_execute(&erp_orm::monthly_migration_sql(orm.registry(), "account.move").unwrap())
        .await
        .unwrap();
    let mut tx = orm.begin(SUPERUSER_ID).await.unwrap();
    let all = moves(&tx, company).browse(ids.iter().copied()).unwrap();
    let first = all.browse([ids[0]]).unwrap();
    let hinted = |sql: &String| sql.contains(r#"AND "account_move"."date" = $2"#);
    all.fetch(&mut tx, Some(&["date"])).await.unwrap();
    tx.capture_statements(true);
    all.fetch(&mut tx, Some(&["state"])).await.unwrap();
    assert!(!tx.captured().iter().any(hinted), "different months");
    tx.capture_statements(true);
    first.fetch(&mut tx, Some(&["name"])).await.unwrap();
    assert!(tx.captured().iter().any(hinted));
    // Stand in for an addon that used SQL and hasn't invalidated the old date yet.
    tx.execute(
        "UPDATE account_move SET date='2024-02-15' WHERE id=$1",
        &[&ids[0]],
    )
    .await
    .unwrap();
    tx.capture_statements(true);
    first.fetch(&mut tx, Some(&["journal_id"])).await.unwrap();
    assert!(tx.captured().iter().any(hinted));
    assert!(
        tx.captured()
            .iter()
            .any(|s| s.contains(r#"FROM "account_move" WHERE"#) && !hinted(s))
    );
    assert!(tx.is_cached(&first, "journal_id").unwrap());
    tx.rollback().await.unwrap();
    drop(client);

    // Two different months and IDs share the statement, including the company
    // rule. Neither the date nor the record identity may stick to the plan.
    let secured = accounting::policy_orm(&db, &orm).await;
    let mut tx = secured.begin(SUPERUSER_ID).await.unwrap();
    let model = tx.env().records("account.move").unwrap();
    let mut names = Vec::new();
    for id in &ids {
        let one = model.with_user(actor).browse([*id]).unwrap();
        one.fetch(&mut tx, Some(&["date"])).await.unwrap();
        one.check_access(&mut tx, erp_sdk::Operation::Write)
            .await
            .unwrap();
        one.fetch(&mut tx, Some(&["name"])).await.unwrap();
        names.push(accounting::string(&one, &mut tx, "name").await);
    }
    assert_ne!(names[0], names[1]);
    // Rebind the company rule on the same connection, document and cached date.
    tx.capture_statements(true);
    let denied = model
        .with_user(outsider)
        .browse([ids[0]])
        .unwrap()
        .check_access(&mut tx, erp_sdk::Operation::Write)
        .await
        .unwrap_err();
    assert_eq!(denied.kind(), erp_sdk::ErrorKind::Access);
    assert!(tx.captured().iter().any(|sql| {
        sql.contains(r#""account_move"."company_id" = ANY($1::int8[])"#)
            && sql.contains(r#"AND "account_move"."date" = $3"#)
    }));
    let reused = tx
        .query(
            r#"SELECT FROM pg_prepared_statements
           WHERE statement LIKE 'SELECT "account_move"."id" FROM "account_move" WHERE %'
             AND statement LIKE '%"account_move"."company_id" = ANY($1::int8[])%'
             AND statement LIKE '%"account_move"."date" = $3'
             AND generic_plans + custom_plans >= 3"#,
            &[],
        )
        .await
        .unwrap();
    assert_eq!(reused.len(), 1);
    tx.rollback().await.unwrap();
    drop(secured);
    drop(orm);
    db.cleanup().await.unwrap();
}

#[test]
fn locked_dates_consult_posted_history_only_when_shifting() {
    accounting::big_stack(check_shifted_dates);
}

async fn check_shifted_dates() {
    use accounting::{books, d, main_company, periods, posted_entry};
    let (db, orm) = accounting::install().await;
    let client = db.client().await.unwrap();
    client
        .batch_execute(include_str!("../../erp-orm/src/partition/monthly.sql"))
        .await
        .unwrap();
    for model in ["account.move", "account.move.line"] {
        client
            .batch_execute(&erp_orm::monthly_migration_sql(orm.registry(), model).unwrap())
            .await
            .unwrap();
    }
    client
        .batch_execute(
            "SELECT erp_keys.ensure_months('account_move','2024-01-01','2024-02-01');
         SELECT erp_keys.ensure_months('account_move_line','2024-01-01','2024-02-01')",
        )
        .await
        .unwrap();
    drop(client);
    let mut tx = orm.begin(SUPERUSER_ID).await.unwrap();
    let company = main_company(&mut tx).await;
    tx.commit().await.unwrap();
    periods(&orm, company).await;
    let mut tx = erp_testkit::begin_audited_fixture(&orm, SUPERUSER_ID)
        .await
        .unwrap();
    let b = books(&mut tx, company).await;
    tx.execute(
        "UPDATE account_journal SET sequence_reset='year' WHERE company_id=$1 AND type='general'",
        &[&company],
    )
    .await
    .unwrap();
    tx.execute(
        "UPDATE res_company SET fiscalyear_lock_date=$2 WHERE id=$1",
        &[&company, &d(2024, 1, 31)],
    )
    .await
    .unwrap();
    // The first posted entry still takes month end. On the same journal an
    // existing annual sequence shifts the next entry to year end.
    for expected in [d(2024, 2, 29), d(2024, 12, 31)] {
        let entry = posted_entry(&mut tx, &b, b.bank, b.income, None, "100", d(2024, 1, 15)).await;
        let row = tx
            .query(
                "SELECT count(*) FROM account_move m JOIN account_move_line l ON m.id=l.move_id \
                 WHERE m.id=$1 AND m.date=$2 AND m.name IS NOT NULL AND l.date=m.date AND l.parent_state='posted'",
                &[&entry.ids()[0], &expected],
            )
            .await
            .unwrap();
        assert_eq!(row[0].get::<_, i64>(0), 2);
    }
    tx.rollback().await.unwrap();
    drop(tx);
    drop(orm);
    db.cleanup().await.unwrap();
}

async fn mode(tx: &mut erp_sdk::Transaction) -> String {
    tx.query("SELECT current_setting('plan_cache_mode')", &[])
        .await
        .unwrap()[0]
        .get(0)
}

async fn assert_point_plans(tx: &mut erp_sdk::Transaction, expected: &str) {
    let models = ["account.move", "account.move.line"];
    tx.with_monthly_point_plans(&models, 2, async |tx| {
        assert_eq!(mode(tx).await, "auto");
        Ok(())
    })
    .await
    .unwrap();
    let err = tx
        .with_monthly_point_plans(&models, 1, async |tx| {
            assert_eq!(mode(tx).await, expected);
            Err::<(), _>(erp_sdk::Error::validation("refuse"))
        })
        .await
        .unwrap_err();
    assert_eq!(err.message(), "refuse");
    assert_eq!(mode(tx).await, "auto");
    tx.batch("SET LOCAL plan_cache_mode=force_custom_plan")
        .await
        .unwrap();
    tx.with_monthly_point_plans(&models, 1, async |tx| {
        assert_eq!(mode(tx).await, "force_custom_plan");
        Ok(())
    })
    .await
    .unwrap();
    assert_eq!(mode(tx).await, "force_custom_plan");
    tx.batch("SET LOCAL plan_cache_mode=auto").await.unwrap();
}
