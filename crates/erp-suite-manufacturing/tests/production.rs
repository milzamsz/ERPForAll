// SPDX-License-Identifier: MIT OR Apache-2.0
//! Exercise the same publication, stock posting and retry paths used by the web forms and RPC.
#![allow(
    clippy::unwrap_used,
    clippy::panic,
    reason = "disposable integration database assertions"
)]
mod common;
use common::{ensure_admin, installed, policy_orm, xid};
use erp_addon_stock::{QuantChange, QuantKey, apply_quant_changes};
use erp_fields::{Cell, Date, Decimal};
use erp_orm::{RawVals, Records, SUPERUSER_ID, Transaction, UserId};

// now() is constant in this test transaction. Make each running interval exactly 1.000001 s.
async fn advance_work_timer(tx: &mut Transaction, work: &Records) {
    tx.execute("UPDATE mrp_workorder SET started_at=(now() AT TIME ZONE 'UTC') - interval '1.000001 second' WHERE id=$1", &[&work.int().unwrap()]).await.unwrap();
}
async fn create(tx: &mut Transaction, model: &str, vals: RawVals) -> Records {
    tx.env()
        .records(model)
        .unwrap()
        .create(tx, vec![vals])
        .await
        .unwrap()
}
async fn item(tx: &mut Transaction, name: &str) -> i64 {
    create(
        tx,
        "product.product",
        RawVals::new()
            .set_cell("name", Cell::Str(name.into()))
            .set_cell("type", Cell::Str("consu".into()))
            .set_cell("is_storable", Cell::Bool(true)),
    )
    .await
    .int()
    .unwrap()
}
struct Case<'a> {
    name: &'a str,
    method: &'a str,
    co_product: Option<&'a str>,
    phases: bool,
    short: bool,
    trace: bool,
}
async fn check(case: Case<'_>) {
    let (db, installed_orm) = installed(
        if case.trace {
            &["mrp", "product_expiry", "mrp_reporting"][..]
        } else {
            &["mrp"]
        },
        false,
    )
    .await;
    let mut setup = erp_testkit::begin_audited_fixture(&installed_orm, SUPERUSER_ID)
        .await
        .unwrap();
    let company = xid(&mut setup, "base", "main_company").await;
    let admin = ensure_admin(&mut setup, company).await;
    let ware = setup
        .query(
            "SELECT id,lot_stock_id FROM stock_warehouse WHERE company_id=$1 ORDER BY id LIMIT 1",
            &[&company],
        )
        .await
        .unwrap();
    let warehouse: i64 = ware[0].get(0);
    let bin: i64 = ware[0].get(1);
    let input = item(&mut setup, "Raw material").await;
    let output = item(&mut setup, case.name).await;
    let secondary = if let Some(name) = case.co_product {
        Some(item(&mut setup, name).await)
    } else {
        None
    };
    let mut ingredient_lot = None;
    let mut expired_lot = None;
    let mut finished_lot = None;
    if case.trace {
        let feature = xid(&mut setup, "stock", "group_production_lot").await;
        let internal = xid(&mut setup, "base", "group_user").await;
        setup
            .env()
            .records("res.groups")
            .unwrap()
            .browse([internal])
            .unwrap()
            .write(
                &mut setup,
                RawVals::new().set_commands(
                    "implied_ids",
                    [erp_orm::Command::link(
                        erp_fields::RecId::from_real(feature).unwrap(),
                    )],
                ),
            )
            .await
            .unwrap();
        for product in [input, output] {
            setup
                .env()
                .records("product.product")
                .unwrap()
                .browse([product])
                .unwrap()
                .write(
                    &mut setup,
                    RawVals::new().set_cell("tracking", Cell::Str("lot".into())),
                )
                .await
                .unwrap();
        }
        for (slot, name, product, year) in [
            (&mut ingredient_lot, "Cocoa lot A", input, 2099),
            (&mut expired_lot, "Expired cocoa", input, 2001),
            (&mut finished_lot, "Finished batch 01", output, 2099),
        ] {
            let expiration = Date::from_ymd(year, 1, 1).unwrap().at_midnight();
            *slot = Some(
                create(
                    &mut setup,
                    "stock.lot",
                    RawVals::new()
                        .set_cell("name", Cell::Str(name.into()))
                        .set_cell("product_id", Cell::Id(product))
                        .set_cell("company_id", Cell::Id(company))
                        .set_cell("expiration_date", Cell::DateTime(expiration)),
                )
                .await
                .int()
                .unwrap(),
            );
        }
    }
    apply_quant_changes(
        &mut setup,
        &[QuantChange::new(
            QuantKey::new(company, input, bin).lot_id(ingredient_lot),
            20.into(),
            Decimal::ZERO,
        )],
    )
    .await
    .unwrap();
    setup.commit().await.unwrap();
    let orm = policy_orm(&db, &installed_orm).await;
    let mut tx = orm.begin(UserId::new(admin).unwrap()).await.unwrap();
    let bom = create(
        &mut tx,
        "mrp.bom",
        RawVals::new()
            .set_cell("name", Cell::Str(case.name.into()))
            .set_cell("method", Cell::Str(case.method.into()))
            .set_cell("company_id", Cell::Id(company))
            .set_cell("product_id", Cell::Id(output))
            .set_cell("revision", Cell::Str("1".into()))
            .set_cell(
                "effective_from",
                Cell::Date(Date::from_ymd(2024, 1, 1).unwrap()),
            ),
    )
    .await;
    let mut final_operation = None;
    let mut workcenter = None;
    if case.phases {
        let center = create(
            &mut tx,
            "mrp.workcenter",
            RawVals::new()
                .set_cell("name", Cell::Str("Mixing vessel".into()))
                .set_cell("company_id", Cell::Id(company)),
        )
        .await;
        assert!(
            center
                .related(&mut tx, "workorder_ids")
                .await
                .unwrap()
                .is_empty()
        );
        let before = center.cell(&mut tx, "dashboard_card").await.unwrap();
        workcenter = Some((center.clone(), before));
        for (sequence, name) in [(10, "Blend"), (20, "Separate and pack")] {
            final_operation = Some(
                create(
                    &mut tx,
                    "mrp.routing.operation",
                    RawVals::new()
                        .set_cell("bom_id", Cell::Id(bom.int().unwrap()))
                        .set_cell("workcenter_id", Cell::Id(center.int().unwrap()))
                        .set_cell("sequence", Cell::Int(sequence))
                        .set_cell("name", Cell::Str(name.into())),
                )
                .await
                .int()
                .unwrap(),
            );
        }
    }
    let mut components = vec![(input, "component", 2), (output, "primary", 1)];
    if let Some(co) = secondary {
        components.push((co, "co_product", 1));
    }
    let material_count = components.len();
    for (prod, role, n) in components {
        create(
            &mut tx,
            "mrp.bom.line",
            RawVals::new()
                .set_cell("bom_id", Cell::Id(bom.int().unwrap()))
                .set_cell("product_id", Cell::Id(prod))
                .set_cell("role", Cell::Str(role.into()))
                .set_cell("quantity", Cell::Decimal(n.into()))
                .set_cell("issue_method", Cell::Str("backflush".into()))
                .set_cell(
                    "operation_id",
                    if role == "component" {
                        Cell::Null
                    } else {
                        final_operation.map_or(Cell::Null, Cell::Id)
                    },
                ),
        )
        .await;
    }
    bom.call::<(), ()>(&mut tx, "action_publish", ())
        .await
        .unwrap();
    if case.phases {
        let action: erp_fields::Value = bom
            .call(&mut tx, "action_new_revision", ("2".to_owned(),))
            .await
            .unwrap();
        let erp_fields::Value::Json(action) = action else {
            panic!("Revision must open its draft")
        };
        let draft = action["res_id"].as_i64().unwrap();
        let counts=tx.query("SELECT count(*),count(*) FILTER(WHERE l.operation_id IS NOT NULL AND op.bom_id<>l.bom_id) FROM mrp_bom_line l LEFT JOIN mrp_routing_operation op ON op.id=l.operation_id WHERE l.bom_id=$1", &[&draft]).await.unwrap();
        assert_eq!(counts[0].get::<_, i64>(0), 3);
        assert_eq!(counts[0].get::<_, i64>(1), 0);
    }
    let order = create(
        &mut tx,
        "mrp.production",
        RawVals::new()
            .set_cell("bom_id", Cell::Id(bom.int().unwrap()))
            .set_cell("warehouse_id", Cell::Id(warehouse))
            .set_cell("quantity", Cell::Decimal(2.into())),
    )
    .await;
    for field in ["material_ids", "workorder_ids", "event_ids"] {
        assert!(order.related(&mut tx, field).await.unwrap().is_empty());
    }
    order
        .call::<(), ()>(&mut tx, "action_release", ())
        .await
        .unwrap();
    assert_eq!(
        order.related(&mut tx, "material_ids").await.unwrap().len(),
        material_count
    );
    let released_work = order.related(&mut tx, "workorder_ids").await.unwrap();
    assert_eq!(released_work.len(), if case.phases { 2 } else { 0 });
    if let Some((center, before)) = workcenter {
        assert_eq!(
            center
                .related(&mut tx, "workorder_ids")
                .await
                .unwrap()
                .ids(),
            released_work.ids()
        );
        assert_ne!(
            center.cell(&mut tx, "dashboard_card").await.unwrap(),
            before
        );
    }
    let oid = order.int().unwrap();
    let work = tx
        .query(
            "SELECT id FROM mrp_workorder WHERE production_id=$1 ORDER BY sequence",
            &[&oid],
        )
        .await
        .unwrap();
    let mut last_work = None;
    for row in work {
        let op = tx
            .env()
            .records("mrp.workorder")
            .unwrap()
            .browse([row.get::<_, i64>(0)])
            .unwrap();
        assert!(
            op.related(&mut tx, "confirmation_ids")
                .await
                .unwrap()
                .is_empty()
        );
        op.call::<_, ()>(
            &mut tx,
            "record_operation",
            ("begin".to_string(), "start".to_string()),
        )
        .await
        .unwrap();
        assert_eq!(
            op.cell(&mut tx, "state").await.unwrap(),
            Cell::Str("running".into())
        );
        assert!(matches!(
            op.cell(&mut tx, "started_at").await.unwrap(),
            Cell::DateTime(_)
        ));
        assert_eq!(
            op.related(&mut tx, "confirmation_ids").await.unwrap().len(),
            1
        );
        advance_work_timer(&mut tx, &op).await;
        op.call::<_, ()>(
            &mut tx,
            "record_operation",
            ("pause".to_string(), "pause".to_string()),
        )
        .await
        .unwrap();
        op.call::<_, ()>(
            &mut tx,
            "record_operation",
            ("begin".to_string(), "start".to_string()),
        )
        .await
        .unwrap();
        assert_eq!(
            op.cell(&mut tx, "state").await.unwrap(),
            Cell::Str("paused".into())
        );
        assert_eq!(op.cell(&mut tx, "started_at").await.unwrap(), Cell::Null);
        assert_eq!(
            op.cell(&mut tx, "actual_minutes").await.unwrap(),
            Cell::Decimal("0.01666668".parse().unwrap())
        );
        op.call::<_, ()>(
            &mut tx,
            "record_operation",
            ("resume".to_string(), "start".to_string()),
        )
        .await
        .unwrap();
        if last_work.is_none() {
            advance_work_timer(&mut tx, &op).await;
            op.call::<(), ()>(&mut tx, "action_finish", ())
                .await
                .unwrap();
            assert_eq!(
                op.cell(&mut tx, "actual_minutes").await.unwrap(),
                Cell::Decimal("0.03333337".parse().unwrap())
            );
            // Upgrade an old timer divided by 60 without a scale, using the shipped backfill.
            tx.execute(
                "UPDATE mrp_workorder SET actual_minutes=2.000002::numeric/60 WHERE id=$1",
                &[&op.int().unwrap()],
            )
            .await
            .unwrap();
            let migration = include_str!(
                "../../../addons/mrp/migrations/1.0.4/post-workorder-minute-precision.sql"
            );
            assert_eq!(tx.execute(migration, &[]).await.unwrap(), 1);
            assert_eq!(tx.execute(migration, &[]).await.unwrap(), 0);
            tx.invalidate_records(&op, Some(&["actual_minutes"]))
                .await
                .unwrap();
            assert_eq!(
                op.cell(&mut tx, "actual_minutes").await.unwrap(),
                Cell::Decimal("0.03333337".parse().unwrap())
            );
        }
        last_work = Some(op);
    }
    let rows = tx
        .query(
            "SELECT id,role FROM mrp_material WHERE production_id=$1",
            &[&oid],
        )
        .await
        .unwrap();
    let line = |role: &str| -> i64 {
        rows.iter()
            .find(|r| r.get::<_, String>(1) == role)
            .unwrap()
            .get(0)
    };
    if case.trace {
        let rejected = order
            .call::<_, i64>(
                &mut tx,
                "record_event",
                (
                    "expired".to_owned(),
                    "consume".to_owned(),
                    line("component"),
                    "1".to_owned(),
                    expired_lot,
                ),
            )
            .await
            .unwrap_err();
        assert!(rejected.to_string().contains("expired"), "{rejected}");
        order
            .call::<_, i64>(
                &mut tx,
                "record_event",
                (
                    "weigh-ingredients".to_owned(),
                    "consume".to_owned(),
                    line("component"),
                    "4".to_owned(),
                    ingredient_lot,
                ),
            )
            .await
            .unwrap();
    }
    let first = (
        "tablet-001".to_owned(),
        "produce".to_owned(),
        line("primary"),
        "1".to_owned(),
        finished_lot,
    );
    let event: i64 = order
        .call(&mut tx, "record_event", first.clone())
        .await
        .unwrap();
    assert!(
        order
            .related(&mut tx, "event_ids")
            .await
            .unwrap()
            .ids()
            .contains(&event)
    );
    assert_eq!(
        order
            .call::<_, i64>(&mut tx, "record_event", first)
            .await
            .unwrap(),
        event
    );
    assert_eq!(
        order.cell(&mut tx, "state").await.unwrap(),
        Cell::Str("progress".into())
    );
    if case.method == "discrete" {
        let damaged = create(
            &mut tx,
            "mrp.event",
            RawVals::new()
                .set_cell("production_id", Cell::Id(oid))
                .set_cell("material_id", Cell::Id(line("component")))
                .set_cell("kind", Cell::Str("scrap".into()))
                .set_cell("quantity", Cell::Decimal(Decimal::ONE))
                .set_cell("reason", Cell::Str("Damaged in handling".into())),
        )
        .await;
        for field in ["picking_id", "move_id"] {
            assert!(damaged.related(&mut tx, field).await.unwrap().is_empty());
        }
        damaged
            .call::<(), ()>(&mut tx, "action_post", ())
            .await
            .unwrap();

        let picking = damaged.related(&mut tx, "picking_id").await.unwrap();
        let movement = damaged.related(&mut tx, "move_id").await.unwrap();
        assert_eq!(
            movement
                .related(&mut tx, "picking_id")
                .await
                .unwrap()
                .int()
                .unwrap(),
            picking.int().unwrap()
        );

        let original_input: i64 = tx
            .query(
                "SELECT id FROM mrp_event WHERE trigger_event_id=$1 AND kind='consume'",
                &[&event],
            )
            .await
            .unwrap()[0]
            .get(0);
        for (kind, role, original, qty) in [
            ("unbuild", "primary", event, 1),
            ("unbuild", "component", original_input, 2),
        ] {
            let correction = create(
                &mut tx,
                "mrp.event",
                RawVals::new()
                    .set_cell("production_id", Cell::Id(oid))
                    .set_cell("material_id", Cell::Id(line(role)))
                    .set_cell("original_id", Cell::Id(original))
                    .set_cell("kind", Cell::Str(kind.into()))
                    .set_cell("quantity", Cell::Decimal(qty.into()))
                    .set_cell("reason", Cell::Str("Measured wrong fastener".into())),
            )
            .await;
            correction
                .call::<(), ()>(&mut tx, "action_post", ())
                .await
                .unwrap();
            correction
                .call::<(), ()>(&mut tx, "action_post", ())
                .await
                .unwrap();
        }
        let repaired = order
            .call::<_, i64>(
                &mut tx,
                "record_event",
                (
                    "repair-output".to_owned(),
                    "produce".to_owned(),
                    line("primary"),
                    "1".to_owned(),
                    None::<i64>,
                ),
            )
            .await
            .unwrap();
        let rework = create(
            &mut tx,
            "mrp.event",
            RawVals::new()
                .set_cell("production_id", Cell::Id(oid))
                .set_cell("material_id", Cell::Id(line("primary")))
                .set_cell("original_id", Cell::Id(repaired))
                .set_cell("kind", Cell::Str("rework".into()))
                .set_cell("quantity", Cell::Decimal(Decimal::ONE))
                .set_cell("reason", Cell::Str("Readjust housing".into())),
        )
        .await;
        rework
            .call::<(), ()>(&mut tx, "action_post", ())
            .await
            .unwrap();
        order
            .call::<_, i64>(
                &mut tx,
                "record_event",
                (
                    "rework-output".to_owned(),
                    "produce".to_owned(),
                    line("primary"),
                    "1".to_owned(),
                    None::<i64>,
                ),
            )
            .await
            .unwrap();
    }
    if secondary.is_some() {
        order
            .call::<_, i64>(
                &mut tx,
                "record_event",
                (
                    "co-001".to_owned(),
                    "produce".to_owned(),
                    line("co_product"),
                    "2".to_owned(),
                    None::<i64>,
                ),
            )
            .await
            .unwrap();
    }
    if case.phases {
        last_work
            .as_ref()
            .unwrap()
            .call::<(), ()>(&mut tx, "action_finish", ())
            .await
            .unwrap();
    }
    if case.short {
        order
            .call::<_, ()>(
                &mut tx,
                "action_close_short",
                ("Yield loss at separation".to_string(),),
            )
            .await
            .unwrap();
    } else {
        order
            .call::<_, i64>(
                &mut tx,
                "record_event",
                (
                    "tablet-002".to_owned(),
                    "produce".to_owned(),
                    line("primary"),
                    "1".to_owned(),
                    finished_lot,
                ),
            )
            .await
            .unwrap();
        assert_eq!(
            order.cell(&mut tx, "state").await.unwrap(),
            Cell::Str("produced".into())
        );
    }
    order
        .call::<(), ()>(&mut tx, "action_close", ())
        .await
        .unwrap();
    assert_eq!(
        order.cell(&mut tx, "state").await.unwrap(),
        Cell::Str("closed".into())
    );
    let finished = if case.short { 1 } else { 2 };
    let scrap = i32::from(case.method == "discrete");
    for (product, expected) in [(input, 20 - 2 * finished - scrap), (output, finished)] {
        let balance:Decimal=tx.query("SELECT sum(quantity)::numeric FROM stock_quant WHERE company_id=$1 AND product_id=$2 AND location_id=$3",&[&company,&product,&bin]).await.unwrap()[0].get(0);
        assert_eq!(balance, Decimal::from(expected));
    }
    if case.trace {
        let trace=tx.query("SELECT DISTINCT lot_id FROM mrp_event WHERE production_id=$1 AND state='posted' ORDER BY lot_id",&[&oid]).await.unwrap();
        let ids = trace.iter().map(|r| r.get::<_, i64>(0)).collect::<Vec<_>>();
        assert_eq!(ids, vec![ingredient_lot.unwrap(), finished_lot.unwrap()]);
        let trace_cases = [
            (
                ingredient_lot.unwrap(),
                "action_downstream_lots",
                "stock.lot",
                vec![finished_lot.unwrap()],
            ),
            (
                finished_lot.unwrap(),
                "action_upstream_lots",
                "stock.lot",
                vec![ingredient_lot.unwrap()],
            ),
            (
                ingredient_lot.unwrap(),
                "action_recall_deliveries",
                "stock.picking",
                vec![],
            ),
        ];
        for (lot, method, model, ids) in trace_cases {
            let record = tx
                .env()
                .records("stock.lot")
                .unwrap()
                .browse([lot])
                .unwrap();
            let result: erp_fields::Value = record.call(&mut tx, method, ()).await.unwrap();
            let erp_fields::Value::Json(result) = result else {
                panic!("Trace action must return a window");
            };
            assert_eq!(result["target"], "current");
            assert_eq!(result["res_model"], model);
            assert_eq!(
                result["domain"],
                erp_sdk::serde_json::json!([["id", "in", ids]])
            );
        }
    }
    let same=tx.query("SELECT count(*),count(DISTINCT move_id) FROM mrp_event WHERE production_id=$1 AND state='posted'",&[&oid]).await.unwrap();
    assert_eq!(same[0].get::<_, i64>(0), same[0].get::<_, i64>(1));
    assert!(
        order
            .call::<_, i64>(
                &mut tx,
                "record_event",
                (
                    "late".to_owned(),
                    "produce".to_owned(),
                    line("primary"),
                    "1".to_owned(),
                    None::<i64>
                )
            )
            .await
            .is_err()
    );
    tx.rollback().await.unwrap();
    drop(orm);
    drop(installed_orm);
    db.cleanup().await.unwrap();
}
#[test]
fn discrete_partial_output_and_retried_scan_use_one_stock_move_per_event() {
    common::run(|| async {
        check(Case {
            name: "Drive assembly",
            method: "discrete",
            co_product: None,
            phases: false,
            short: false,
            trace: false,
        })
        .await;
    })
}
#[test]
fn batch_outputs_and_backflush_share_the_released_recipe() {
    common::run(|| async {
        check(Case {
            name: "Finished concentrate",
            method: "process",
            co_product: Some("Recovered solids"),
            phases: true,
            short: false,
            trace: false,
        })
        .await;
    })
}

#[test]
fn process_short_close_preserves_actual_output_and_completed_phase_times() {
    common::run(|| async {
        check(Case {
            name: "Water-based paint",
            method: "process",
            co_product: Some("Recovered water"),
            phases: true,
            short: true,
            trace: false,
        })
        .await;
    });
}

#[test]
fn food_batch_traces_input_and_finished_lots_and_rejects_expired_stock() {
    common::run(|| async {
        check(Case {
            name: "Packed cocoa",
            method: "process",
            co_product: None,
            phases: false,
            short: false,
            trace: true,
        })
        .await;
    });
}
