// SPDX-License-Identifier: MIT OR Apache-2.0
//! Installed plan, forecast grid data and procurement lifecycle through ordinary model actions.
#![allow(clippy::unwrap_used, reason = "disposable database fixture assertions")]
mod common;
#[path = "planning/reviews.rs"]
mod reviews;
#[path = "planning/schedule.rs"]
mod schedule;
#[path = "planning/supply.rs"]
mod supply;
use common::{ensure_admin, installed, policy_orm, run, xid};
use erp_fields::{Cell, Date, DateTime, Value};
use erp_orm::{RawVals, Records, SUPERUSER_ID, Transaction, UserId};

async fn create(tx: &mut Transaction, model: &str, vals: RawVals) -> Records {
    tx.env()
        .records(model)
        .unwrap()
        .create(tx, vec![vals])
        .await
        .unwrap()
}
async fn action(records: &Records, tx: &mut Transaction, name: &'static str) -> Value {
    records.call(tx, name, ()).await.unwrap()
}

#[test]
fn forecasts_become_one_traceable_purchase_and_are_covered_on_the_next_run() {
    run(|| forecast_to_order(false));
}

#[test]
fn reviewed_supply_replaces_the_old_request_and_creates_one_purchase() {
    run(|| forecast_to_order(true));
}

async fn forecast_to_order(review: bool) {
    let modules: &[&str] = if review {
        &["mrp_planning", "approvals"]
    } else {
        &["mrp_planning"]
    };
    let (db, initial) = installed(modules, false).await;
    let mut setup = erp_testkit::begin_audited_fixture(&initial, SUPERUSER_ID)
        .await
        .unwrap();
    let company = xid(&mut setup, "base", "main_company").await;
    let admin = ensure_admin(&mut setup, company).await;
    let reviewer = if review {
        let group = xid(&mut setup, "base", "group_system").await;
        let id = reviews::staff(&mut setup, company, group, "supply-reviewer").await;
        reviews::enable(&mut setup, company, "approvals.supply_proposals").await;
        id
    } else {
        admin
    };
    let warehouse = setup
        .query(
            "SELECT id FROM stock_warehouse WHERE company_id=$1 AND active ORDER BY id LIMIT 1",
            &[&company],
        )
        .await
        .unwrap()[0]
        .get::<_, i64>(0);
    let product = create(
        &mut setup,
        "product.product",
        RawVals::new()
            .set_cell("name", Cell::Str("Plan test material".into()))
            .set_cell("type", Cell::Str("consu".into()))
            .set_cell("is_storable", Cell::Bool(true)),
    )
    .await
    .int()
    .unwrap();
    let vendor = create(
        &mut setup,
        "res.partner",
        RawVals::new().set_cell("name", Cell::Str("Plan vendor".into())),
    )
    .await
    .int()
    .unwrap();
    setup.commit().await.unwrap();
    let orm = policy_orm(&db, &initial).await;
    let mut tx = orm.begin(UserId::new(admin).unwrap()).await.unwrap();
    let monday = tx.query(
            "SELECT date_trunc('week', CURRENT_TIMESTAMP AT TIME ZONE tz)::date + 14 FROM res_company WHERE id=$1",
            &[&company],
        ).await.unwrap()[0].get::<_,Date>(0);
    let through = Date::from_days(monday.days() + 12 * 7 - 1);
    let plan = create(
        &mut tx,
        "mrp.plan",
        RawVals::new()
            .set_cell("name", Cell::Str("January planning".into()))
            .set_cell("warehouse_id", Cell::Id(warehouse))
            .set_cell("date_from", Cell::Date(monday))
            .set_cell("date_to", Cell::Date(through)),
    )
    .await;
    let _rule = create(
        &mut tx,
        "mrp.supply.rule",
        RawVals::new()
            .set_cell("warehouse_id", Cell::Id(warehouse))
            .set_cell("product_id", Cell::Id(product))
            .set_cell("sourcing", Cell::Str("buy".into()))
            .set_cell("vendor_id", Cell::Id(vendor))
            .set_cell("lead_days", Cell::Int(3))
            .set_cell("lot_multiple", Cell::Decimal(5.into())),
    )
    .await;
    for _ in 0..2 {
        action(&plan, &mut tx, "action_prepare_forecast").await;
    }
    let buckets=tx.query("SELECT id,period_start FROM mrp_forecast WHERE warehouse_id=$1 AND product_id=$2 ORDER BY period_start",&[&warehouse,&product]).await.unwrap();
    assert_eq!(buckets.len(), 12);
    assert_eq!(buckets[0].get::<_, Date>(1), monday);
    let first = buckets[0].get::<_, i64>(0);
    tx.env()
        .records("mrp.forecast")
        .unwrap()
        .browse([first])
        .unwrap()
        .write(
            &mut tx,
            RawVals::new().set_cell("quantity", Cell::Decimal(7.into())),
        )
        .await
        .unwrap();
    action(&plan, &mut tx, "action_prepare_forecast").await;
    assert_eq!(
        tx.query("SELECT quantity FROM mrp_forecast WHERE id=$1", &[&first])
            .await
            .unwrap()[0]
            .get::<_, erp_fields::Decimal>(0),
        7.into()
    );
    action(&plan, &mut tx, "action_plan").await;
    let weekly = tx
        .env()
        .records("mrp.forecast")
        .unwrap()
        .browse([first, buckets[1].get::<_, i64>(0)])
        .unwrap();
    assert_eq!(
        weekly.cells(&mut tx, "projection_available").await.unwrap(),
        vec![Cell::Bool(true); 2]
    );
    for (field, expected) in [
        ("opening_qty", [0, -7]),
        ("demand_qty", [7, 0]),
        ("replenishment_qty", [0, 0]),
        ("proposed_supply_qty", [10, 0]),
        ("projected_qty", [-7, -7]),
    ] {
        assert_eq!(
            weekly.cells(&mut tx, field).await.unwrap(),
            expected.map(|q| Cell::Decimal(q.into()))
        );
    }
    let id = plan.int().unwrap();
    if review {
        action(&plan, &mut tx, "action_plan").await;
        assert_eq!(tx.query("SELECT state FROM ir_approval_request WHERE target_model='mrp.supply.proposal' ORDER BY id", &[]).await.unwrap().iter().map(|row|row.get::<_,String>(0)).collect::<Vec<_>>(),["cancelled","pending"]);
    }
    let proposals = tx
        .query(
            "SELECT id,quantity,source_record,start_date FROM mrp_supply_proposal WHERE plan_id=$1",
            &[&id],
        )
        .await
        .unwrap();
    assert_eq!(proposals.len(), 1);
    assert_eq!(proposals[0].get::<_, erp_fields::Decimal>(1), 10.into());
    assert_eq!(proposals[0].get::<_, i64>(2), first);
    assert_eq!(
        proposals[0].get::<_, Date>(3),
        Date::from_days(monday.days() - 3)
    );
    let pr = tx
        .env()
        .records("mrp.supply.proposal")
        .unwrap()
        .browse([proposals[0].get::<_, i64>(0)])
        .unwrap();
    assert!(pr.related(&mut tx, "purchase_id").await.unwrap().is_empty());
    if review {
        assert!(
            pr.call::<_, Value>(&mut tx, "action_approve", ())
                .await
                .is_err()
        );
    }
    let weeks = weekly.ids().to_vec();
    let proposal = pr.int().unwrap();
    tx.commit().await.unwrap();
    let mut tx = orm.begin(UserId::new(reviewer).unwrap()).await.unwrap();
    let pr = tx
        .env()
        .records("mrp.supply.proposal")
        .unwrap()
        .browse([proposal])
        .unwrap();
    let plan = tx.env().records("mrp.plan").unwrap().browse([id]).unwrap();
    let weekly = tx
        .env()
        .records("mrp.forecast")
        .unwrap()
        .browse(weeks)
        .unwrap();
    let accepted = action(&pr, &mut tx, "action_approve").await;
    if review {
        assert_eq!(tx.query("SELECT 1 FROM ir_approval_request r JOIN ir_approval_decision d ON d.request_id=r.id WHERE r.target_model='mrp.supply.proposal' AND r.document_id=$1 AND d.reviewer_id=$2 AND d.approved",&[&proposal,&reviewer]).await.unwrap().len(),1);
    }
    let purchase = pr
        .related(&mut tx, "purchase_id")
        .await
        .unwrap()
        .int()
        .unwrap();
    assert_eq!(action(&pr, &mut tx, "action_approve").await, accepted);
    // An approved RFQ is counted exactly once as a commitment and drops out of suggestions.
    for (field, expected) in [
        ("opening_qty", [0, 3]),
        ("replenishment_qty", [10, 0]),
        ("proposed_supply_qty", [0, 0]),
        ("projected_qty", [3, 3]),
    ] {
        assert_eq!(
            weekly.cells(&mut tx, field).await.unwrap(),
            expected.map(|q| Cell::Decimal(q.into()))
        );
    }
    action(&plan, &mut tx, "action_plan").await;
    let results = tx
        .query(
            "SELECT state,purchase_id FROM mrp_supply_proposal WHERE plan_id=$1",
            &[&id],
        )
        .await
        .unwrap();
    assert_eq!(results.len(), 1);
    assert_eq!(results[0].get::<_, &str>(0), "approved");
    assert_eq!(results[0].get::<_, Option<i64>>(1), Some(purchase));
}

#[test]
fn shift_downtime_and_parallel_work_are_revalidated_on_reschedule() {
    run(|| async {
        let (db, installed_orm) = installed(&["mrp_planning"], false).await;
        let mut setup = erp_testkit::begin_audited_fixture(&installed_orm, SUPERUSER_ID)
            .await
            .unwrap();
        let company = xid(&mut setup, "base", "main_company").await;
        let admin = ensure_admin(&mut setup, company).await;
        let warehouse = setup
            .query(
                "SELECT id FROM stock_warehouse WHERE company_id=$1 AND active ORDER BY id LIMIT 1",
                &[&company],
            )
            .await
            .unwrap()[0]
            .get::<_, i64>(0);
        let mut products = vec![];
        for name in ["Schedule input", "Scheduled batch"] {
            products.push(
                create(
                    &mut setup,
                    "product.product",
                    RawVals::new()
                        .set_cell("name", Cell::Str(name.into()))
                        .set_cell("type", Cell::Str("consu".into()))
                        .set_cell("is_storable", Cell::Bool(true)),
                )
                .await
                .int()
                .unwrap(),
            );
        }
        let bin = setup
            .query(
                "SELECT lot_stock_id FROM stock_warehouse WHERE id=$1",
                &[&warehouse],
            )
            .await
            .unwrap()[0]
            .get::<_, i64>(0);
        erp_addon_stock::apply_quant_changes(
            &mut setup,
            &[erp_addon_stock::QuantChange::new(
                erp_addon_stock::QuantKey::new(company, products[0], bin),
                1.into(),
                erp_fields::Decimal::ZERO,
            )],
        )
        .await
        .unwrap();
        setup.commit().await.unwrap();
        let orm = policy_orm(&db, &installed_orm).await;
        let mut tx = orm.begin(UserId::new(admin).unwrap()).await.unwrap();
        let center = create(
            &mut tx,
            "mrp.workcenter",
            RawVals::new()
                .set_cell("name", Cell::Str("Single station".into()))
                .set_cell("company_id", Cell::Id(company)),
        )
        .await
        .int()
        .unwrap();
        let day = Date::from_days(Date::today().days() + 40);
        let horizon = Date::from_days(day.days() + 1);
        let start =
            DateTime::from_micros(i64::from(day.days()) * 86_400_000_000 + 12 * 3_600_000_000);
        let at = |minutes: i64| DateTime::from_micros(start.micros() + minutes * 60_000_000);
        let plan = create(
            &mut tx,
            "mrp.plan",
            RawVals::new()
                .set_cell("name", Cell::Str("Shift planning".into()))
                .set_cell("warehouse_id", Cell::Id(warehouse))
                .set_cell("date_from", Cell::Date(day))
                .set_cell("date_to", Cell::Date(horizon)),
        )
        .await;
        let window = |name: &str, kind: &str, from: i64, to: i64| {
            RawVals::new()
                .set_cell("name", Cell::Str(name.into()))
                .set_cell("workcenter_id", Cell::Id(center))
                .set_cell("kind", Cell::Str(kind.into()))
                .set_cell("start_at", Cell::DateTime(at(from)))
                .set_cell("end_at", Cell::DateTime(at(to)))
        };
        create(
            &mut tx,
            "mrp.capacity.window",
            window("Production shift", "shift", 0, 240),
        )
        .await;
        create(
            &mut tx,
            "mrp.capacity.window",
            window("Changeover", "down", 30, 45),
        )
        .await;
        let bom = create(
            &mut tx,
            "mrp.bom",
            RawVals::new()
                .set_cell("name", Cell::Str("Scheduled batch".into()))
                .set_cell("company_id", Cell::Id(company))
                .set_cell("product_id", Cell::Id(products[1]))
                .set_cell("revision", Cell::Str("01".into()))
                .set_cell("effective_from", Cell::Date(Date::today())),
        )
        .await;
        let bid = bom.int().unwrap();
        let op = create(
            &mut tx,
            "mrp.routing.operation",
            RawVals::new()
                .set_cell("name", Cell::Str("Cut".into()))
                .set_cell("bom_id", Cell::Id(bid))
                .set_cell("workcenter_id", Cell::Id(center))
                .set_cell("duration_minutes", Cell::Decimal(30.into())),
        )
        .await
        .int()
        .unwrap();
        for (prod, role) in products.into_iter().zip(["component", "primary"]) {
            create(
                &mut tx,
                "mrp.bom.line",
                RawVals::new()
                    .set_cell("bom_id", Cell::Id(bid))
                    .set_cell("operation_id", Cell::Id(op))
                    .set_cell("product_id", Cell::Id(prod))
                    .set_cell("role", Cell::Str(role.into()))
                    .set_cell("issue_method", Cell::Str("backflush".into()))
                    .set_cell("quantity", Cell::Decimal(1.into())),
            )
            .await;
        }
        bom.call::<(), ()>(&mut tx, "action_publish", ())
            .await
            .unwrap();
        for _ in 0..2 {
            let order = create(
                &mut tx,
                "mrp.production",
                RawVals::new()
                    .set_cell("bom_id", Cell::Id(bid))
                    .set_cell("warehouse_id", Cell::Id(warehouse))
                    .set_cell("quantity", Cell::Decimal(1.into()))
                    .set_cell("scheduled_date", Cell::DateTime(start)),
            )
            .await;
            order
                .call::<(), ()>(&mut tx, "action_release", ())
                .await
                .unwrap();
        }
        plan.call::<(), Value>(&mut tx, "action_schedule", ())
            .await
            .unwrap();
        let rows=tx.query("SELECT id,planned_start,planned_end FROM mrp_workorder WHERE workcenter_id=$1 ORDER BY production_id",&[&center]).await.unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(
            (rows[0].get::<_, DateTime>(1), rows[0].get::<_, DateTime>(2)),
            (at(0), at(30))
        );
        assert_eq!(
            (rows[1].get::<_, DateTime>(1), rows[1].get::<_, DateTime>(2)),
            (at(45), at(75))
        );
        let first = rows[0].get::<_, i64>(0);
        let second = rows[1].get::<_, i64>(0);
        tx.commit().await.unwrap();
        let mut tx = orm.begin(UserId::new(admin).unwrap()).await.unwrap();
        let task = tx
            .env()
            .records("mrp.workorder")
            .unwrap()
            .browse([second])
            .unwrap();
        let err = task
            .write(
                &mut tx,
                RawVals::new()
                    .set_cell("planned_start", Cell::DateTime(at(0)))
                    .set_cell("planned_end", Cell::DateTime(at(30))),
            )
            .await
            .unwrap_err();
        assert!(err.to_string().contains("conflicts"), "{err}");
        assert_eq!(
            task.cell(&mut tx, "planned_start").await.unwrap(),
            Cell::DateTime(at(45))
        );
        // A refused write poisons its transaction: roll back, as a served request does.
        tx.rollback().await.unwrap();
        let mut tx = orm.begin(UserId::new(admin).unwrap()).await.unwrap();
        create(
            &mut tx,
            "mrp.capacity.window",
            window("Repair", "down", 45, 120),
        )
        .await;
        let jobs=tx.query("SELECT id,planned_start FROM mrp_workorder WHERE id=ANY($1) ORDER BY production_id",&[&vec![first,second]]).await.unwrap();
        assert_eq!(jobs[0].get::<_, Option<DateTime>>(1), Some(at(0)));
        assert_eq!(jobs[1].get::<_, Option<DateTime>>(1), None);
        let plan = tx
            .env()
            .records("mrp.plan")
            .unwrap()
            .browse([plan.int().unwrap()])
            .unwrap();
        plan.call::<(), Value>(&mut tx, "action_schedule", ())
            .await
            .unwrap();
        assert_eq!(
            tx.query(
                "SELECT planned_start FROM mrp_workorder WHERE id=$1",
                &[&second]
            )
            .await
            .unwrap()[0]
                .get::<_, DateTime>(0),
            at(120)
        );
        check_effectiveness(&mut tx, center, first).await;
    });
}

/// Set the fixture clock on confirmed transactions so the report is deterministic without a sleep.
async fn check_effectiveness(tx: &mut Transaction, center: i64, workorder: i64) {
    let project = tx
        .query(
            "SELECT production_id,id FROM mrp_material WHERE workorder_id=$1 AND role='primary'",
            &[&workorder],
        )
        .await
        .unwrap();
    let production = project[0].get::<_, i64>(0);
    let primary = project[0].get::<_, i64>(1);
    let work = tx
        .env()
        .records("mrp.workorder")
        .unwrap()
        .browse([workorder])
        .unwrap();
    for token in ["tablet/start", "tablet/same-phase"] {
        work.call::<_, ()>(
            tx,
            "record_operation",
            (token.to_owned(), "start".to_owned()),
        )
        .await
        .unwrap();
    }
    let order = tx
        .env()
        .records("mrp.production")
        .unwrap()
        .browse([production])
        .unwrap();
    let event: i64 = order
        .call(
            tx,
            "record_event",
            (
                "finished-output".to_owned(),
                "produce".to_owned(),
                primary,
                "1".to_owned(),
                None::<i64>,
            ),
        )
        .await
        .unwrap();
    work.call::<_, ()>(
        tx,
        "record_operation",
        ("tablet/pause".to_owned(), "pause".to_owned()),
    )
    .await
    .unwrap();
    let base = DateTime::now().micros() - 86_400_000_000;
    let at = |minutes: i64| DateTime::from_micros(base + minutes * 60_000_000);
    create(
        tx,
        "mrp.capacity.window",
        RawVals::new()
            .set_cell("name", Cell::Str("Recorded shift".into()))
            .set_cell("workcenter_id", Cell::Id(center))
            .set_cell("start_at", Cell::DateTime(at(0)))
            .set_cell("end_at", Cell::DateTime(at(120))),
    )
    .await;
    tx.execute("UPDATE mrp_operation_confirmation SET create_date=CASE WHEN action='start' AND changed THEN $2::timestamp WHEN action='start' THEN $3::timestamp ELSE $4::timestamp END WHERE workorder_id=$1", &[&workorder,&at(10),&at(20),&at(70)]).await.unwrap();
    tx.execute(
        "UPDATE mrp_event SET write_date=$2 WHERE id=$1",
        &[&event, &at(60)],
    )
    .await
    .unwrap();
    let reviews = tx.env().records("mrp.performance.review").unwrap();
    let draft = tx
        .new_record(&reviews, RawVals::new(), None, None)
        .await
        .unwrap();
    for field in ["availability", "performance", "quality", "oee"] {
        assert_eq!(
            draft.cell(tx, field).await.unwrap(),
            Cell::Str("Insufficient data".into()),
            "{field}"
        );
    }
    assert_eq!(
        draft.cell(tx, "basis").await.unwrap(),
        Cell::Str("Choose a work center and a period.".into())
    );
    let review = create(
        tx,
        "mrp.performance.review",
        RawVals::new()
            .set_cell("workcenter_id", Cell::Id(center))
            .set_cell("start_at", Cell::DateTime(at(0)))
            .set_cell("end_at", Cell::DateTime(at(120))),
    )
    .await;
    for (field, expected) in [
        ("availability", "50%"),
        ("performance", "50%"),
        ("quality", "100%"),
        ("oee", "25%"),
    ] {
        assert_eq!(
            review.cell(tx, field).await.unwrap(),
            Cell::Str(expected.into()),
            "{field}"
        );
    }
    let revised = tx
        .new_record(
            &reviews,
            RawVals::new().set_cell("end_at", Cell::DateTime(at(180))),
            Some(review.rec_ids()[0]),
            None,
        )
        .await
        .unwrap();
    assert_eq!(
        revised.cell(tx, "oee").await.unwrap(),
        Cell::Str("Insufficient data".into())
    );
    for method in ["action_timers", "action_output"] {
        let action = match action(&review, tx, method).await {
            Value::Json(value) => Some(value),
            _ => None,
        }
        .unwrap();
        let ids = action["domain"][0][2].as_array().unwrap();
        assert_eq!(ids.len(), if method == "action_timers" { 2 } else { 1 });
    }
}
