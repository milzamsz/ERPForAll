// SPDX-License-Identifier: MIT OR Apache-2.0
//! Exercise the execution queue through an ordinary salesperson's installed access rules.
use super::*;
use erp_fields::{Date, Decimal, convert::value_to_json};
use erp_orm::UserId;
use serde_json::Value as Json;

#[path = "agent.rs"]
mod agent;

async fn open_queue(tx: &mut Transaction) -> erp_fields::Result<Json> {
    let result = tx
        .env()
        .records("erx.execution")?
        .call::<_, Value>(tx, "preview", ())
        .await?;
    Ok(value_to_json(&result).unwrap())
}

async fn overview(tx: &mut Transaction) -> erp_fields::Result<Json> {
    let value = tx
        .env()
        .records("erx.work")?
        .call::<_, Value>(tx, "erp_erx_work", ())
        .await?;
    value_to_json(&value)
}

async fn open_source(tx: &mut Transaction, key: &str) -> erp_fields::Result<Json> {
    let args = (key.to_owned(),);
    let value = tx
        .savepoint(async move |tx| {
            tx.env()
                .records("erx.work")?
                .call::<_, Value>(tx, "erp_erx_work_action", args)
                .await
        })
        .await?;
    value_to_json(&value)
}

async fn schedule(tx: &mut Transaction, order: i64, revision: &str) -> erp_fields::Result<Json> {
    let args = (order, revision.to_owned());
    let result = tx
        .savepoint(async move |tx| {
            tx.env()
                .records("erx.execution")?
                .call::<_, Value>(tx, "action_schedule", args)
                .await
        })
        .await?;
    Ok(value_to_json(&result).unwrap())
}

async fn quote(tx: &mut Transaction, w: &World, owner: i64, days: i32, sent: bool) -> i64 {
    let today = Date::context_today("UTC").unwrap();
    let vals = RawVals::new()
        .set_cell("user_id", Cell::Id(owner))
        .set_cell(
            "validity_date",
            Cell::Date(Date::from_days(today.days() + days)),
        );
    let r = order(tx, w, vals).await;
    if sent {
        act(tx, &r, "action_quotation_sent").await.unwrap();
    }
    r.ids()[0]
}

#[test]
fn erx_rechecks_quotation_scope_and_records_one_internal_follow_up_per_cycle() {
    run(async {
        let (db, system, base) = cloned_sale_system().await;
        assert!(base.registry().model("erx.execution").is_none());
        let loaded = Box::pin(system.button_immediate_install(
            &system.system_env(Context::new()),
            &[ModuleName::new("erx").unwrap()],
        ))
        .await
        .unwrap();
        assert!(loaded.post_commit.is_clean());
        let installed = loaded.orm;
        let mut setup = erp_testkit::begin_audited_fixture(&installed, SUPERUSER_ID)
            .await
            .unwrap();
        let w = world(&mut setup).await;
        admin(&mut setup).await;
        let seller = user(&mut setup, "erx-seller", "group_sale_salesman").await;
        let peer = user(&mut setup, "erx-peer", "group_sale_salesman").await;
        let outside = user(&mut setup, "sales-only", "group_sale_salesman").await;
        let no_access = user(&mut setup, "no-erx", "group_sale_salesman").await;
        let work = xmlid(&mut setup, "erx", "group_work").await;
        setup
            .env()
            .records("res.users")
            .unwrap()
            .browse([outside])
            .unwrap()
            .write(
                &mut setup,
                RawVals::new().set_commands("group_ids", [Command::link(id(work))]),
            )
            .await
            .unwrap();
        let role = xmlid(&mut setup, "erx", "group_user").await;
        setup
            .env()
            .records("res.users")
            .unwrap()
            .browse([seller, peer])
            .unwrap()
            .write(
                &mut setup,
                RawVals::new().set_commands("group_ids", [Command::link(id(role))]),
            )
            .await
            .unwrap();
        let delegate = xmlid(&mut setup, "erx", "group_delegate").await;
        setup
            .env()
            .records("res.users")
            .unwrap()
            .browse([seller])
            .unwrap()
            .write(
                &mut setup,
                RawVals::new().set_commands("group_ids", [Command::link(id(delegate))]),
            )
            .await
            .unwrap();
        // Insert the later expiry first and tie two rows on today's date.
        let later = quote(&mut setup, &w, seller, 6, true).await;
        let due = quote(&mut setup, &w, seller, 0, true).await;
        let tied = quote(&mut setup, &w, seller, 0, true).await;
        for (days, sent) in [(7, true), (-1, true), (0, false)] {
            quote(&mut setup, &w, seller, days, sent).await;
        }
        let peer_quote = RawVals::new()
            .set_cell("partner_id", Cell::Id(w.customer))
            .set_cell("company_id", Cell::Id(w.company))
            .set_cell("user_id", Cell::Id(peer))
            .set_cell(
                "validity_date",
                Cell::Date(Date::context_today("UTC").unwrap()),
            );
        let batch = setup
            .env()
            .records("sale.order")
            .unwrap()
            .create(&mut setup, vec![peer_quote; 103])
            .await
            .unwrap();
        act(&mut setup, &batch, "action_quotation_sent")
            .await
            .unwrap();
        drop(batch);
        setup.commit().await.unwrap();
        drop(setup);
        let orm = policy_orm(&db, &installed).await;
        // The peer can work on sales and ERX quotations, but cannot delegate.
        agent::verify(&orm, seller, peer).await;
        let mut unauthorized = orm.begin(UserId::new(no_access).unwrap()).await.unwrap();
        assert_eq!(
            overview(&mut unauthorized).await.unwrap_err().kind(),
            ErrorKind::Access
        );
        unauthorized.rollback().await.unwrap();
        drop(unauthorized);
        let mut denied = orm.begin(UserId::new(outside).unwrap()).await.unwrap();
        assert!(
            denied
                .has_group(&denied.env(), "erx.group_work")
                .await
                .unwrap()
        );
        let standalone = overview(&mut denied).await.unwrap();
        assert_eq!(standalone["groups"], serde_json::json!([]));
        assert_eq!(
            open_queue(&mut denied).await.unwrap_err().kind(),
            ErrorKind::Access
        );
        denied.rollback().await.unwrap();
        drop(denied);

        let uid = UserId::new(seller).unwrap();
        let mut tx = orm.begin(uid).await.unwrap();
        let view = overview(&mut tx).await.unwrap();
        let groups = view["groups"].as_array().unwrap();
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0]["key"], "sale_expiring");
        assert_eq!(groups[0]["count"], 2);
        assert_eq!(groups[0]["document_count"], 2);
        assert_eq!(groups[0]["priority_rank"], 1);
        assert!(groups[0].get("ids").is_none());
        let source = open_source(&mut tx, "sale_expiring").await.unwrap();
        assert_eq!(source["res_model"], "sale.order");
        assert_eq!(
            source["domain"][0],
            serde_json::json!(["id", "in", [due, tied]])
        );
        for invalid in ["res.users", "stock_ready", "sale.order.action_confirm"] {
            assert_eq!(
                open_source(&mut tx, invalid).await.unwrap_err().kind(),
                ErrorKind::Validation
            );
        }
        let queue = open_queue(&mut tx).await.unwrap();
        assert_eq!(queue["document_count"], 3);
        assert_eq!(queue["truncated"], false);
        assert_eq!(queue["ready"], 3);
        let rows = queue["rows"].as_array().unwrap();
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0]["order_id"], due);
        assert_eq!(rows[0]["priority"], "today");
        assert_eq!(rows[1]["order_id"], tied);
        assert_eq!(rows[2]["order_id"], later);
        for (i, row) in rows.iter().enumerate() {
            assert_eq!(row["priority_rank"], i + 1);
        }
        let revision = rows[0]["source_revision"].as_str().unwrap();
        let stale = rows[2]["source_revision"].as_str().unwrap();
        tx.commit().await.unwrap();
        drop(tx);

        let mut other = orm.begin(UserId::new(peer).unwrap()).await.unwrap();
        let page = open_queue(&mut other).await.unwrap();
        assert_eq!(page["document_count"], 103);
        assert_eq!(page["truncated"], true);
        assert_eq!(page["total"], 100);
        assert_eq!(page["ready"], 100);
        assert_eq!(page["rows"][99]["priority_rank"], 100);
        assert!(schedule(&mut other, due, revision).await.is_err());
        other.rollback().await.unwrap();
        drop(other);
        let mut tx = orm.begin(uid).await.unwrap();
        let receipt = schedule(&mut tx, due, revision).await.unwrap();
        let ranked = open_queue(&mut tx).await.unwrap();
        assert_eq!(ranked["rows"][0]["order_id"], due);
        assert_eq!(ranked["rows"][0]["status"], "scheduled");
        assert_eq!(ranked["rows"][0]["priority_rank"], 1);
        assert_eq!(ranked["rows"][2]["order_id"], later);
        assert_eq!(ranked["rows"][2]["status"], "ready");
        let orders = tx.env().records("sale.order").unwrap();
        act(
            &mut tx,
            &orders.browse([later, tied]).unwrap(),
            "action_cancel",
        )
        .await
        .unwrap();
        assert!(schedule(&mut tx, later, stale).await.is_err());
        let activity = receipt["activity_ref"].as_i64().unwrap();
        let execution = receipt["execution_id"].as_i64().unwrap();
        assert_eq!(receipt["replayed"], false);
        tx.commit().await.unwrap();
        drop(tx);

        let mut tx = orm.begin(uid).await.unwrap();
        let replay = schedule(&mut tx, due, revision).await.unwrap();
        assert_eq!(replay["replayed"], true);
        assert_eq!(replay["execution_id"], execution);
        assert_eq!(replay["activity_ref"], activity);
        let queue = open_queue(&mut tx).await.unwrap();
        assert_eq!(queue["scheduled"], 1);
        assert_eq!(queue["ready"], 0);
        let task = tx
            .env()
            .records("mail.activity")
            .unwrap()
            .browse([activity])
            .unwrap();
        assert_eq!(
            task.cell(&mut tx, "user_id").await.unwrap(),
            Cell::Id(seller)
        );
        task.call::<_, ()>(&mut tx, "action_done", ())
            .await
            .unwrap();
        let refreshed = open_queue(&mut tx).await.unwrap();
        assert_eq!(refreshed["completed"], 1);
        let own_receipt = tx
            .env()
            .records("erx.execution")
            .unwrap()
            .browse([execution])
            .unwrap();
        assert_eq!(
            own_receipt.cell(&mut tx, "order_id").await.unwrap(),
            Cell::Id(due)
        );
        let count = tx
            .query(
                "SELECT count(*) FROM erx_execution WHERE order_id=$1",
                &[&due],
            )
            .await
            .unwrap();
        assert_eq!(count[0].get::<_, i64>(0), 1);
        tx.commit().await.unwrap();
        drop(tx);
        let mut changed = orm.begin(uid).await.unwrap();
        let order = changed
            .env()
            .records("sale.order")
            .unwrap()
            .browse([due])
            .unwrap();
        act(&mut changed, &order, "action_cancel").await.unwrap();
        assert_eq!(
            open_source(&mut changed, "sale_expiring")
                .await
                .unwrap_err()
                .kind(),
            ErrorKind::Validation
        );
        changed.rollback().await.unwrap();
        drop(changed);
        let mut edit = orm.begin(uid).await.unwrap();
        let log = edit
            .env()
            .records("erx.execution")
            .unwrap()
            .browse([execution])
            .unwrap();
        let change = RawVals::new().set_cell("name", Cell::Str("Altered".into()));
        assert_eq!(
            log.write(&mut edit, change).await.unwrap_err().kind(),
            ErrorKind::Access
        );
        edit.rollback().await.unwrap();
        drop(edit);
        let mut other = orm.begin(UserId::new(peer).unwrap()).await.unwrap();
        let log = other
            .env()
            .records("erx.execution")
            .unwrap()
            .browse([execution])
            .unwrap();
        assert!(log.cell(&mut other, "activity_ref").await.is_err());
        other.rollback().await.unwrap();
        drop(other);
        drop((base, orm, installed, system));
        db.cleanup().await.unwrap();
    });
}

#[test]
fn erx_queues_only_opted_in_sales_and_rechecks_cycles_at_execution() {
    use erp_orm::jobs::JobRunner;
    use erp_security::jobs::SecurityJobPrincipalResolver;

    const KIND: &str = "erx.quotation_followup";
    run(async {
        let (db, system, base) = cloned_sale_system().await;
        let loaded = Box::pin(system.button_immediate_install(
            &system.system_env(Context::new()),
            &[ModuleName::new("erx").unwrap()],
        ))
        .await
        .unwrap();
        assert!(loaded.post_commit.is_clean());
        let installed = loaded.orm;
        let mut setup = erp_testkit::begin_audited_fixture(&installed, SUPERUSER_ID)
            .await
            .unwrap();
        let w = world(&mut setup).await;
        admin(&mut setup).await;
        let seller = user(&mut setup, "erx-auto", "group_sale_salesman").await;
        let revoked = user(&mut setup, "erx-revoked", "group_sale_salesman").await;
        let manual = user(&mut setup, "erx-manual", "group_sale_salesman").await;
        let role = xmlid(&mut setup, "erx", "group_proactive").await;
        let review = xmlid(&mut setup, "erx", "group_user").await;
        let users = setup.env().records("res.users").unwrap();
        for (who, group) in [(vec![seller, revoked], role), (vec![manual], review)] {
            users
                .browse(who)
                .unwrap()
                .write(
                    &mut setup,
                    RawVals::new()
                        .set_cell("tz", Cell::Str("Asia/Jakarta".into()))
                        .set_commands("group_ids", [Command::link(id(group))]),
                )
                .await
                .unwrap();
        }
        let due = quote(&mut setup, &w, seller, 3, false).await;
        let covered = quote(&mut setup, &w, seller, 3, false).await;
        let cancelled = quote(&mut setup, &w, seller, 3, false).await;
        let moved = quote(&mut setup, &w, seller, 3, false).await;
        let later = quote(&mut setup, &w, seller, 31, false).await;
        let withdrawn = quote(&mut setup, &w, revoked, 3, false).await;
        let ordinary = quote(&mut setup, &w, manual, 3, false).await;
        setup.commit().await.unwrap();
        drop((users, setup));

        let orm = policy_orm(&db, &installed).await;
        let uid = UserId::new(seller).unwrap();
        let mut tx = orm.begin(uid).await.unwrap();
        let orders = tx.env().records("sale.order").unwrap();
        let drafts = orders
            .browse([due, covered, cancelled, moved, later])
            .unwrap();
        act(&mut tx, &drafts, "action_quotation_sent")
            .await
            .unwrap();
        act(
            &mut tx,
            &orders.browse([cancelled]).unwrap(),
            "action_cancel",
        )
        .await
        .unwrap();
        // A repeated edit must keep one pending job for the new expiry.
        let expiry = Date::from_days(Date::context_today("UTC").unwrap().days() + 30);
        for _ in 0..2 {
            orders
                .browse([moved])
                .unwrap()
                .write(
                    &mut tx,
                    RawVals::new().set_cell("validity_date", Cell::Date(expiry)),
                )
                .await
                .unwrap();
        }
        let queue = open_queue(&mut tx).await.unwrap();
        assert_eq!(queue["ready"], 2);
        let row = queue["rows"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["order_id"] == covered)
            .unwrap();
        schedule(&mut tx, covered, row["source_revision"].as_str().unwrap())
            .await
            .unwrap();
        tx.commit().await.unwrap();
        drop((tx, drafts, orders));
        for (who, order) in [(revoked, withdrawn), (manual, ordinary)] {
            let mut tx = orm.begin(UserId::new(who).unwrap()).await.unwrap();
            let draft = tx
                .env()
                .records("sale.order")
                .unwrap()
                .browse([order])
                .unwrap();
            act(&mut tx, &draft, "action_quotation_sent").await.unwrap();
            tx.commit().await.unwrap();
        }
        drop(orm);
        let mut change = erp_testkit::begin_audited_fixture(&installed, SUPERUSER_ID)
            .await
            .unwrap();
        change
            .env()
            .records("res.users")
            .unwrap()
            .browse([revoked])
            .unwrap()
            .write(
                &mut change,
                RawVals::new().set_commands("group_ids", [Command::unlink(id(role))]),
            )
            .await
            .unwrap();
        change.commit().await.unwrap();
        drop(change);

        let orm = policy_orm(&db, &installed).await;
        let runner = JobRunner::builder(orm.clone(), SecurityJobPrincipalResolver)
            .only_caller_kinds(&[KIND.to_owned()])
            .unwrap()
            .build()
            .unwrap();
        // Five due jobs, including the withdrawn, covered and two obsolete ones.
        for _ in 0..5 {
            let job = runner.claim(1).await.unwrap().pop().expect("due job");
            runner.run_claimed(job).await.unwrap();
        }
        assert!(runner.claim(1).await.unwrap().is_empty());
        let mut tx = orm.begin(uid).await.unwrap();
        let queue = open_queue(&mut tx).await.unwrap();
        assert_eq!(queue["scheduled"], 2);
        assert_eq!(queue["ready"], 0);
        let receipts = tx
            .query(
                "SELECT order_id, user_id FROM erx_execution ORDER BY order_id",
                &[],
            )
            .await
            .unwrap();
        assert_eq!(receipts.len(), 2);
        for (row, order) in receipts.iter().zip([due, covered]) {
            assert_eq!(row.get::<_, i64>(0), order);
            assert_eq!(row.get::<_, i64>(1), seller);
        }
        let jobs = tx
            .query(
                "SELECT count(*), count(*) FILTER (WHERE state='dead'), \
             count(*) FILTER (WHERE state='ready' AND run_after = \
                (($2::date - 6)::timestamp AT TIME ZONE 'Asia/Jakarta')) \
             FROM erp_job WHERE kind=$1",
                &[&KIND, &expiry],
            )
            .await
            .unwrap();
        assert_eq!(jobs[0].get::<_, i64>(0), 3);
        assert_eq!(jobs[0].get::<_, i64>(1), 1);
        assert_eq!(jobs[0].get::<_, i64>(2), 1);
        tx.rollback().await.unwrap();
        drop((tx, runner, base, orm, installed, system));
        db.cleanup().await.unwrap();
    });
}

#[test]
fn erx_keeps_local_openings_and_private_coverage_when_an_order_changes_hands() {
    use erp_orm::jobs::JobRunner;
    use erp_security::jobs::SecurityJobPrincipalResolver;

    const KIND: &str = "erx.quotation_followup";
    const EAST: &str = "Pacific/Kiritimati";
    const WEST: &str = "Pacific/Pago_Pago";
    run(async {
        let (db, system, base) = cloned_sale_system().await;
        let loaded = Box::pin(system.button_immediate_install(
            &system.system_env(Context::new()),
            &[ModuleName::new("erx").unwrap()],
        ))
        .await
        .unwrap();
        assert!(loaded.post_commit.is_clean());
        let installed = loaded.orm;
        let mut setup = erp_testkit::begin_audited_fixture(&installed, SUPERUSER_ID)
            .await
            .unwrap();
        let w = world(&mut setup).await;
        admin(&mut setup).await;
        let old = user(&mut setup, "erx-original", "group_sale_salesman").await;
        let new = user(&mut setup, "erx-successor", "group_sale_salesman").await;
        let role = xmlid(&mut setup, "erx", "group_proactive").await;
        for (who, tz) in [(old, Cell::Null), (new, Cell::Str(EAST.into()))] {
            setup
                .env()
                .records("res.users")
                .unwrap()
                .browse([who])
                .unwrap()
                .write(
                    &mut setup,
                    RawVals::new()
                        .set_cell("tz", tz)
                        .set_commands("group_ids", [Command::link(id(role))]),
                )
                .await
                .unwrap();
        }
        // Pick an edge that is inside the local window but outside UTC, at any hour.
        let today = Date::context_today("UTC").unwrap();
        let east = Date::context_today(EAST).unwrap();
        let west = Date::context_today(WEST).unwrap();
        assert!(east > west);
        let (zone, edge) = if east > today {
            (EAST, east.days() + 6)
        } else {
            (WEST, west.days())
        };
        let local = quote(&mut setup, &w, old, edge - today.days(), false).await;
        let handoff = quote(&mut setup, &w, old, 3, false).await;
        let changed = quote(&mut setup, &w, new, east.days() + 6 - today.days(), false).await;
        let cancelled = quote(&mut setup, &w, new, east.days() + 6 - today.days(), false).await;
        setup.commit().await.unwrap();
        drop(setup);

        let orm = policy_orm(&db, &installed).await;
        let mut tx = orm.begin(UserId::new(old).unwrap()).await.unwrap();
        let orders = tx
            .env()
            .with_context([("tz", Value::str(zone))])
            .records("sale.order")
            .unwrap()
            .browse([local, handoff])
            .unwrap();
        act(&mut tx, &orders, "action_quotation_sent")
            .await
            .unwrap();
        tx.commit().await.unwrap();
        drop((orders, tx));
        let uid = UserId::new(new).unwrap();
        let mut tx = orm.begin(uid).await.unwrap();
        let orders = tx.env().records("sale.order").unwrap();
        act(
            &mut tx,
            &orders.browse([changed, cancelled]).unwrap(),
            "action_quotation_sent",
        )
        .await
        .unwrap();
        act(
            &mut tx,
            &orders.browse([cancelled]).unwrap(),
            "action_cancel",
        )
        .await
        .unwrap();
        tx.env()
            .records("res.users")
            .unwrap()
            .browse([new])
            .unwrap()
            .write(
                &mut tx,
                RawVals::new().set_cell("tz", Cell::Str(WEST.into())),
            )
            .await
            .unwrap();
        tx.commit().await.unwrap();
        drop((orders, tx));

        let runner = JobRunner::builder(orm.clone(), SecurityJobPrincipalResolver)
            .only_caller_kinds(&[KIND.to_owned()])
            .unwrap()
            .build()
            .unwrap();
        for _ in 0..4 {
            let job = runner.claim(1).await.unwrap().pop().expect("local job");
            runner.run_claimed(job).await.unwrap();
        }
        assert!(runner.claim(1).await.unwrap().is_empty());
        let mut change = erp_testkit::begin_audited_fixture(&installed, SUPERUSER_ID)
            .await
            .unwrap();
        let jobs = change
            .query(
                "SELECT state, run_after=($2::date::timestamp AT TIME ZONE $3), \
                    (payload->>'order')::bigint FROM erp_job WHERE kind=$1",
                &[&KIND, &east, &WEST],
            )
            .await
            .unwrap();
        assert_eq!(jobs.len(), 1, "only the live early job should remain");
        assert_eq!(jobs[0].get::<_, String>(0), "ready");
        assert!(jobs[0].get::<_, bool>(1));
        assert_eq!(jobs[0].get::<_, i64>(2), changed);
        let receipts = change
            .query(
                "SELECT order_id,activity_ref FROM erx_execution ORDER BY order_id",
                &[],
            )
            .await
            .unwrap();
        assert_eq!(receipts.len(), 2);
        assert_eq!(receipts[0].get::<_, i64>(0), local);
        assert_eq!(receipts[1].get::<_, i64>(0), handoff);
        let task = receipts[1].get::<_, i64>(1);
        change
            .env()
            .records("mail.activity")
            .unwrap()
            .browse([task])
            .unwrap()
            .unlink(&mut change)
            .await
            .unwrap();
        change
            .env()
            .records("sale.order")
            .unwrap()
            .browse([handoff])
            .unwrap()
            .write(
                &mut change,
                RawVals::new().set_cell("user_id", Cell::Id(new)),
            )
            .await
            .unwrap();
        change.commit().await.unwrap();
        drop(change);

        let mut tx = orm.begin(uid).await.unwrap();
        let order = tx
            .env()
            .records("sale.order")
            .unwrap()
            .browse([handoff])
            .unwrap();
        let expiry = order.cell(&mut tx, "validity_date").await.unwrap();
        order
            .write(&mut tx, RawVals::new().set_cell("validity_date", expiry))
            .await
            .unwrap();
        let queue = open_queue(&mut tx).await.unwrap();
        assert_eq!(queue["ready"], 0);
        assert_eq!(queue["recorded"], 1);
        let row = &queue["rows"][0];
        assert_eq!(row["order_id"], handoff);
        assert!(row["activity_ref"].is_null());
        assert!(
            schedule(&mut tx, handoff, row["source_revision"].as_str().unwrap())
                .await
                .is_err()
        );
        tx.commit().await.unwrap();
        assert!(runner.claim(1).await.unwrap().is_empty());
        drop((tx, order, runner, base, orm, installed, system));
        db.cleanup().await.unwrap();
    });
}

/// A campaign that still waits after its time, or without one, may have lost its sending job.
#[test]
fn my_work_shows_every_campaign_that_should_have_been_sent() {
    run(async {
        let (db, system, _) = cloned_sale_system().await;
        let loaded = Box::pin(system.button_immediate_install(
            &system.system_env(Context::new()),
            &["erx", "mass_mailing"].map(|name| ModuleName::new(name).unwrap()),
        ))
        .await
        .unwrap();
        assert!(loaded.post_commit.is_clean());
        let installed = loaded.orm;
        let mut setup = erp_testkit::begin_audited_fixture(&installed, SUPERUSER_ID)
            .await
            .unwrap();
        let company = world(&mut setup).await.company;
        admin(&mut setup).await;
        let operator = super::report_access::user(
            &mut setup,
            "campaign-operator",
            company,
            &[("erx", "group_work"), ("mass_mailing", "group_marketer")],
        )
        .await;
        let campaigns = setup
            .query(
                "WITH list AS (INSERT INTO mailing_list(name,company_id) VALUES ('News',$1::bigint) RETURNING id,company_id),
                 template AS (INSERT INTO mail_document_template(name,code,subject,body)
                   VALUES ('News','mailing.news','{\"en_US\":\"News\"}','{\"en_US\":\"Hello\"}') RETURNING id)
                 INSERT INTO mailing_mailing(name,company_id,list_id,template_id,state,scheduled_at)
                 SELECT v.name,list.company_id,list.id,template.id,v.state,v.at FROM list,template,(VALUES
                   ('At once','scheduled',NULL),('An hour ago','scheduled',(now() AT TIME ZONE 'UTC')-interval '1 hour'),
                   ('Tomorrow','scheduled',(now() AT TIME ZONE 'UTC')+interval '1 day'),('Draft','draft',NULL),('Sent','queued',NULL)
                 ) v(name,state,at) RETURNING id::bigint,name::text",
                &[&company],
            )
            .await
            .unwrap();
        let campaign = |name: &str| {
            campaigns
                .iter()
                .find(|row| row.get::<_, String>(1) == name)
                .unwrap()
                .get::<_, i64>(0)
        };
        setup.commit().await.unwrap();
        drop(setup);
        let orm = policy_orm(&db, &installed).await;
        let mut tx = orm.begin(UserId::new(operator).unwrap()).await.unwrap();
        let view = overview(&mut tx).await.unwrap();
        let groups = view["groups"].as_array().unwrap();
        assert_eq!(groups.len(), 1, "{view}");
        assert_eq!(groups[0]["key"], "marketing_due");
        assert_eq!(groups[0]["count"], 2);
        let source = open_source(&mut tx, "marketing_due").await.unwrap();
        assert_eq!(source["res_model"], "mailing.mailing");
        let mut due = [campaign("An hour ago"), campaign("At once")];
        assert_eq!(source["domain"][0], serde_json::json!(["id", "in", due]));
        // The list that opens applies the same conditions again.
        let listed = tx
            .env()
            .records("mailing.mailing")
            .unwrap()
            .search(
                &mut tx,
                &erp_sdk::Domain::from_json(&source["domain"]).unwrap(),
            )
            .await
            .unwrap();
        let mut listed = listed.ids();
        listed.sort_unstable();
        due.sort_unstable();
        assert_eq!(listed, due);
        tx.rollback().await.unwrap();
        drop((tx, orm, installed, system));
        db.cleanup().await.unwrap();
    });
}

async fn inbox(tx: &mut Transaction, action: Option<(i64, &str)>) -> erp_fields::Result<Json> {
    let work = tx.env().records("erx.work")?;
    let result: Value = match action {
        None => work.call(tx, "erp_inbox", ()).await?,
        Some((id, op)) => {
            work.call(tx, "erp_review_case", (id, op.to_owned()))
                .await?
        }
    };
    value_to_json(&result)
}

#[test]
fn operations_inbox_keeps_occurrences_and_deduplicates_followups() {
    run(async {
        let (db, system, _) = cloned_sale_system().await;
        let loaded = Box::pin(system.button_immediate_install(
            &system.system_env(Context::new()),
            &[ModuleName::new("erx").unwrap()],
        ))
        .await
        .unwrap();
        let installed = loaded.orm;
        let mut setup = erp_testkit::begin_audited_fixture(&installed, SUPERUSER_ID)
            .await
            .unwrap();
        let w = world(&mut setup).await;
        admin(&mut setup).await;
        let seller = user(&mut setup, "case-reviewer", "group_sale_salesman_all_leads").await;
        let peer = user(&mut setup, "case-peer", "group_sale_salesman_all_leads").await;
        let role = xmlid(&mut setup, "erx", "group_work").await;
        let accounting = xmlid(&mut setup, "account", "group_account_user").await;
        let users = setup.env().records("res.users").unwrap();
        users
            .browse([seller, peer])
            .unwrap()
            .write(
                &mut setup,
                RawVals::new().set_commands("group_ids", [Command::link(id(role))]),
            )
            .await
            .unwrap();
        users
            .browse([seller])
            .unwrap()
            .write(
                &mut setup,
                RawVals::new().set_commands("group_ids", [Command::link(id(accounting))]),
            )
            .await
            .unwrap();
        let env = setup.env().with_company(w.company).unwrap();
        super::lines::invoice_chart(&mut setup, &env, w.company).await;
        let product = super::lines::product(&mut setup, "Consulting", "service", "order").await;
        let order = order(
            &mut setup,
            &w,
            RawVals::new().set_cell("user_id", Cell::Id(seller)),
        )
        .await;
        let item = super::lines::product_line(&mut setup, &order, product, 4).await;
        item.write(
            &mut setup,
            RawVals::new().set_cell("price_unit", Cell::Decimal(10.into())),
        )
        .await
        .unwrap();
        act(&mut setup, &order, "action_confirm").await.unwrap();
        let order_id = order.int().unwrap();
        setup.commit().await.unwrap();
        drop(setup);
        let orm = policy_orm(&db, &installed).await;
        let reviewer = UserId::new(seller).unwrap();
        let mut tx = orm.begin(reviewer).await.unwrap();
        let first = inbox(&mut tx, None).await.unwrap();
        assert_eq!(inbox(&mut tx, None).await.unwrap(), first);
        let case = &first["cases"][0];
        assert_eq!(case["source"], order_id);
        assert_eq!(case["bucket"], "attention");
        let key = case["id"].as_i64().unwrap();
        let taken = inbox(&mut tx, Some((key, "take"))).await.unwrap();
        assert_eq!(taken["cases"][0]["bucket"], "review");
        let scheduled = inbox(&mut tx, Some((key, "activity"))).await.unwrap();
        assert_eq!(
            inbox(&mut tx, Some((key, "activity"))).await.unwrap(),
            scheduled
        );
        assert_eq!(
            scheduled["cases"][0]["history"].as_array().unwrap().len(),
            3
        );
        tx.commit().await.unwrap();
        drop(tx);
        let mut other = orm.begin(UserId::new(peer).unwrap()).await.unwrap();
        assert!(inbox(&mut other, Some((key, "take"))).await.is_err());
        other.rollback().await.unwrap();
        drop(other);
        let mut tx = orm.begin(reviewer).await.unwrap();
        let document = tx
            .env()
            .records("sale.order")
            .unwrap()
            .browse([order_id])
            .unwrap();
        let action: Value = document
            .call(&mut tx, "action_create_draft_invoice", ())
            .await
            .unwrap();
        let resolved = inbox(&mut tx, None).await.unwrap();
        assert_eq!(resolved["cases"][0]["bucket"], "resolved");
        assert!(inbox(&mut tx, Some((key, "activity"))).await.is_err());
        let invoice_id = value_to_json(&action).unwrap()["res_id"].as_i64().unwrap();
        let invoice = tx
            .env()
            .records("account.move")
            .unwrap()
            .browse([invoice_id])
            .unwrap();
        // Exercise the same stored reconciliation outcomes the rule reads, isolated
        // from the actual draft invoice and cancellation below.
        tx.flush().await.unwrap();
        let simulated: erp_fields::Result<()> = tx.savepoint(async |tx| {
            for (status,amount,occurrence,bucket) in [
                ("not_paid",40,1,"attention"),("partial",10,1,"attention"),
                ("paid",0,1,"resolved"),("not_paid",40,2,"attention")
            ] {
                tx.execute("UPDATE account_move SET state='posted',invoice_date_due=$2,payment_state=$3,amount_residual=$4 WHERE id=$1",
                    &[&invoice_id,&Date::context_today("UTC").unwrap(),&status,&Decimal::from(amount)]).await?;
                tx.invalidate_records(&invoice,None).await?;
                let data=inbox(tx,None).await?;
                let row=data["cases"].as_array().unwrap().iter().find(|row|row["model"]=="account.move" && row["source"]==invoice_id && row["occurrence"]==occurrence).unwrap();
                assert_eq!(row["bucket"],bucket);
                assert_eq!(row["history"].as_array().unwrap().last().unwrap()["status"],status);
            }
            Err(erp_fields::Error::user("End invoice fixture"))
        }).await;
        assert_eq!(simulated.unwrap_err().message(), "End invoice fixture");
        invoice
            .call::<_, ()>(&mut tx, "button_cancel", ())
            .await
            .unwrap();
        let again = inbox(&mut tx, None).await.unwrap();
        assert_eq!(again["cases"][0], resolved["cases"][0]);
        assert_eq!(again["cases"][1]["occurrence"], 2);
        assert_eq!(again["cases"][1]["bucket"], "attention");
        tx.commit().await.unwrap();
        drop(tx);
        drop(orm);
        let mut revoke = erp_testkit::begin_audited_fixture(&installed, SUPERUSER_ID)
            .await
            .unwrap();
        revoke
            .env()
            .records("res.users")
            .unwrap()
            .browse([seller])
            .unwrap()
            .write(
                &mut revoke,
                RawVals::new().set_commands("group_ids", [Command::unlink(id(role))]),
            )
            .await
            .unwrap();
        revoke.commit().await.unwrap();
        drop(revoke);
        let fresh = policy_orm(&db, &installed).await;
        let mut denied = fresh.begin(reviewer).await.unwrap();
        assert_eq!(
            inbox(&mut denied, None).await.unwrap_err().kind(),
            ErrorKind::Access
        );
    });
}
