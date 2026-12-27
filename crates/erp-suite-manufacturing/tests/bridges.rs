// SPDX-License-Identifier: MIT OR Apache-2.0
//! Release inspection specifications, hold an output on a failed measurement, and scan it after
//! an independently recorded retest. The same event key must identify one physical stock move.
#![allow(
    clippy::unwrap_used,
    clippy::panic,
    reason = "Disposable manufacturing acceptance fixtures"
)]
mod common;
use common::{ensure_admin, installed, policy_orm, xid};
use erp_addon_stock::{QuantChange, QuantKey, apply_quant_changes};
use erp_fields::{Cell, Date, DateTime, Decimal, Value};
use erp_orm::{RawVals, Records, SUPERUSER_ID, Transaction, UserId};

async fn create(tx: &mut Transaction, model: &str, vals: RawVals) -> Records {
    tx.env()
        .records(model)
        .unwrap()
        .create(tx, vec![vals])
        .await
        .unwrap()
}
async fn product(tx: &mut Transaction, name: &str, code: &str) -> i64 {
    create(
        tx,
        "product.product",
        RawVals::new()
            .set_cell("name", Cell::Str(name.into()))
            .set_cell("default_code", Cell::Str(code.into()))
            .set_cell("type", Cell::Str("consu".into()))
            .set_cell("is_storable", Cell::Bool(true)),
    )
    .await
    .int()
    .unwrap()
}
#[test]
fn released_inspections_gate_scans_and_keep_failed_measurement_evidence() {
    common::run(|| async {
        let (db, bootstrap) = installed(&["mrp_quality", "mrp_barcode"], false).await;
        let mut setup = erp_testkit::begin_audited_fixture(&bootstrap, SUPERUSER_ID)
            .await
            .unwrap();
        let company = xid(&mut setup, "base", "main_company").await;
        let admin = ensure_admin(&mut setup, company).await;
        let wh=setup.query("SELECT id,lot_stock_id FROM stock_warehouse WHERE company_id=$1 ORDER BY id LIMIT 1",&[&company]).await.unwrap();
        let warehouse: i64 = wh[0].get(0);
        let bin: i64 = wh[0].get(1);
        let raw = product(&mut setup, "Test resin", "MRP-RESIN").await;
        let good = product(&mut setup, "Test enclosure", "MRP-CASE").await;
        create(
            &mut setup,
            "quality.point",
            RawVals::new()
                .set_cell("title", Cell::Str("Wall thickness".into()))
                .set_cell("company_id", Cell::Id(company))
                .set_cell("product_id", Cell::Id(good))
                .set_cell("inspection_scope", Cell::Str("production".into()))
                .set_cell("test_type", Cell::Str("measure".into()))
                .set_cell("tolerance_min", Cell::Decimal(8.into()))
                .set_cell("tolerance_max", Cell::Decimal(12.into())),
        )
        .await;
        apply_quant_changes(
            &mut setup,
            &[QuantChange::new(
                QuantKey::new(company, raw, bin),
                2.into(),
                Decimal::ZERO,
            )],
        )
        .await
        .unwrap();
        setup.commit().await.unwrap();
        let orm = policy_orm(&db, &bootstrap).await;
        let mut tx = orm.begin(UserId::new(admin).unwrap()).await.unwrap();
        let bom = create(
            &mut tx,
            "mrp.bom",
            RawVals::new()
                .set_cell("name", Cell::Str("Enclosure".into()))
                .set_cell("company_id", Cell::Id(company))
                .set_cell("product_id", Cell::Id(good))
                .set_cell("revision", Cell::Str("1".into()))
                .set_cell(
                    "effective_from",
                    Cell::Date(erp_fields::Date::from_ymd(2024, 1, 1).unwrap()),
                ),
        )
        .await;
        for (product, role) in [(raw, "component"), (good, "primary")] {
            create(
                &mut tx,
                "mrp.bom.line",
                RawVals::new()
                    .set_cell("bom_id", Cell::Id(bom.int().unwrap()))
                    .set_cell("product_id", Cell::Id(product))
                    .set_cell("role", Cell::Str(role.into()))
                    .set_cell("quantity", Cell::Decimal(1.into())),
            )
            .await;
        }
        bom.call::<(), ()>(&mut tx, "action_publish", ())
            .await
            .unwrap();
        let mo = create(
            &mut tx,
            "mrp.production",
            RawVals::new()
                .set_cell("bom_id", Cell::Id(bom.int().unwrap()))
                .set_cell("warehouse_id", Cell::Id(warehouse))
                .set_cell("quantity", Cell::Decimal(1.into())),
        )
        .await;
        mo.call::<(), ()>(&mut tx, "action_release", ())
            .await
            .unwrap();
        let oid = mo.int().unwrap();
        let evidence = tx
            .query(
                "SELECT id FROM quality_check WHERE mrp_production_id=$1",
                &[&oid],
            )
            .await
            .unwrap();
        assert_eq!(evidence.len(), 1);
        let cid: i64 = evidence[0].get(0);
        let first = tx
            .env()
            .records("quality.check")
            .unwrap()
            .browse([cid])
            .unwrap();
        let scan = |key: &str, kind: &str, code: &str| {
            (
                key.to_owned(),
                kind.to_owned(),
                code.to_owned(),
                None::<i64>,
            )
        };
        mo.call::<_, i64>(
            &mut tx,
            "record_barcode",
            scan("raw", "consume", "MRP-RESIN"),
        )
        .await
        .unwrap();
        assert!(first.call::<(), ()>(&mut tx, "do_pass", ()).await.is_err());
        first
            .write(
                &mut tx,
                RawVals::new().set_cell("measure", Cell::Decimal(7.into())),
            )
            .await
            .unwrap();
        first
            .call::<(), ()>(&mut tx, "do_measure", ())
            .await
            .unwrap();
        assert_eq!(
            first.cell(&mut tx, "quality_state").await.unwrap(),
            Cell::Str("fail".into())
        );
        assert!(
            mo.call::<_, i64>(
                &mut tx,
                "record_barcode",
                scan("out", "produce", "MRP-CASE")
            )
            .await
            .is_err()
        );
        first
            .call::<_, Value>(
                &mut tx,
                "action_mrp_retest",
                ("Adjusted mold and remeasured".to_owned(),),
            )
            .await
            .unwrap();
        first
            .call::<_, Value>(
                &mut tx,
                "action_mrp_retest",
                ("Adjusted mold and remeasured".to_owned(),),
            )
            .await
            .unwrap();
        let ids = tx
            .query(
                "SELECT id FROM quality_check WHERE mrp_retests_id=$1",
                &[&cid],
            )
            .await
            .unwrap();
        assert_eq!(ids.len(), 1);
        let rid: i64 = ids[0].get(0);
        let retest = tx
            .env()
            .records("quality.check")
            .unwrap()
            .browse([rid])
            .unwrap();
        retest
            .write(
                &mut tx,
                RawVals::new().set_cell("measure", Cell::Decimal(8.into())),
            )
            .await
            .unwrap();
        retest
            .call::<(), ()>(&mut tx, "do_measure", ())
            .await
            .unwrap();
        let event: i64 = mo
            .call(
                &mut tx,
                "record_barcode",
                scan("out", "produce", "MRP-CASE"),
            )
            .await
            .unwrap();
        assert_eq!(
            mo.call::<_, i64>(
                &mut tx,
                "record_barcode",
                scan("out", "produce", "MRP-CASE")
            )
            .await
            .unwrap(),
            event
        );
        assert_eq!(
            first.cell(&mut tx, "quality_state").await.unwrap(),
            Cell::Str("fail".into())
        );
        assert_eq!(
            retest.cell(&mut tx, "quality_state").await.unwrap(),
            Cell::Str("pass".into())
        );
        mo.call::<(), ()>(&mut tx, "action_close", ())
            .await
            .unwrap();
        tx.rollback().await.unwrap();
        drop(orm);
        drop(bootstrap);
        db.cleanup().await.unwrap();
    });
}

#[test]
fn a_control_point_stays_with_its_operation_in_a_new_revision() {
    common::run(|| async {
        let (db, bootstrap) = installed(&["mrp_quality"], false).await;
        let mut setup = erp_testkit::begin_audited_fixture(&bootstrap, SUPERUSER_ID)
            .await
            .unwrap();
        let company = xid(&mut setup, "base", "main_company").await;
        let admin = ensure_admin(&mut setup, company).await;
        let wh = setup
            .query(
                "SELECT id,lot_stock_id FROM stock_warehouse WHERE company_id=$1 ORDER BY id LIMIT 1",
                &[&company],
            )
            .await
            .unwrap();
        let raw = product(&mut setup, "Panel", "QC-PANEL").await;
        let good = product(&mut setup, "Cabinet", "QC-CABINET").await;
        apply_quant_changes(
            &mut setup,
            &[QuantChange::new(
                QuantKey::new(company, raw, wh[0].get(1)),
                10.into(),
                Decimal::ZERO,
            )],
        )
        .await
        .unwrap();
        setup.commit().await.unwrap();
        drop(setup);
        let orm = policy_orm(&db, &bootstrap).await;
        let user = UserId::new(admin).unwrap();
        let mut tx = orm.begin(user).await.unwrap();
        let center = create(
            &mut tx,
            "mrp.workcenter",
            RawVals::new()
                .set_cell("name", Cell::Str("Assembly".into()))
                .set_cell("company_id", Cell::Id(company)),
        )
        .await
        .int()
        .unwrap();
        let first = create(
            &mut tx,
            "mrp.bom",
            RawVals::new()
                .set_cell("name", Cell::Str("Cabinet".into()))
                .set_cell("company_id", Cell::Id(company))
                .set_cell("product_id", Cell::Id(good))
                .set_cell("revision", Cell::Str("A".into()))
                .set_cell(
                    "effective_from",
                    Cell::Date(erp_fields::Date::from_ymd(2024, 1, 1).unwrap()),
                ),
        )
        .await;
        let bom = first.int().unwrap();
        let mut routing = vec![];
        for (sequence, name) in [(10, "Assemble"), (20, "Inspect and pack")] {
            routing.push(
                create(
                    &mut tx,
                    "mrp.routing.operation",
                    RawVals::new()
                        .set_cell("bom_id", Cell::Id(bom))
                        .set_cell("workcenter_id", Cell::Id(center))
                        .set_cell("sequence", Cell::Int(sequence))
                        .set_cell("name", Cell::Str(name.into())),
                )
                .await
                .int()
                .unwrap(),
            );
        }
        for (product, role) in [(raw, "component"), (good, "primary")] {
            create(
                &mut tx,
                "mrp.bom.line",
                RawVals::new()
                    .set_cell("bom_id", Cell::Id(bom))
                    .set_cell("product_id", Cell::Id(product))
                    .set_cell("role", Cell::Str(role.into()))
                    .set_cell("operation_id", Cell::Id(routing[1]))
                    .set_cell("issue_method", Cell::Str("backflush".into())),
            )
            .await;
        }
        first
            .call::<(), ()>(&mut tx, "action_publish", ())
            .await
            .unwrap();
        tx.commit().await.unwrap();
        drop(tx);
        let mut manager = orm.begin(SUPERUSER_ID).await.unwrap();
        let point = |operation: i64| {
            RawVals::new()
                .set_cell("title", Cell::Str("Doors close".into()))
                .set_cell("company_id", Cell::Id(company))
                .set_cell("inspection_scope", Cell::Str("production".into()))
                .set_cell("mrp_operation_id", Cell::Id(operation))
        };
        create(&mut manager, "quality.point", point(routing[1])).await;
        manager.commit().await.unwrap();
        drop(manager);

        // Revision B replaces revision A, and a draft C is prepared from B.
        let mut tx = orm.begin(user).await.unwrap();
        let first = first.with_env(tx.env());
        let second = revise(&mut tx, &first, "B").await;
        let Cell::Date(from) = second.cell(&mut tx, "effective_from").await.unwrap() else {
            panic!("a revision starts on a day")
        };
        first
            .write(
                &mut tx,
                RawVals::new().set_cell(
                    "effective_to",
                    Cell::Date(erp_fields::Date::from_days(from.days() - 1)),
                ),
            )
            .await
            .unwrap();
        second
            .call::<(), ()>(&mut tx, "action_publish", ())
            .await
            .unwrap();
        let third = revise(&mut tx, &second, "C").await;
        let copies = [
            operations(&mut tx, &second).await,
            operations(&mut tx, &third).await,
        ];
        for copy in &copies {
            assert_eq!(
                copy.iter().map(|o| o.1).collect::<Vec<_>>(),
                [Some(routing[0]), Some(routing[1])]
            );
        }

        let order = create(
            &mut tx,
            "mrp.production",
            RawVals::new()
                .set_cell("bom_id", Cell::Id(second.int().unwrap()))
                .set_cell("warehouse_id", Cell::Id(wh[0].get(0)))
                .set_cell("quantity", Cell::Decimal(10.into())),
        )
        .await;
        order
            .call::<(), ()>(&mut tx, "action_release", ())
            .await
            .unwrap();
        let checks = order.related(&mut tx, "mrp_check_ids").await.unwrap();
        assert_eq!(checks.len(), 1);
        let inspected = checks.related(&mut tx, "mrp_workorder_id").await.unwrap();
        assert_eq!(
            inspected
                .related(&mut tx, "operation_id")
                .await
                .unwrap()
                .int()
                .unwrap(),
            copies[0][1].0
        );
        let before = inspected.related(&mut tx, "predecessor_id").await.unwrap();
        for (work, action) in [
            (&before, "action_start"),
            (&before, "action_finish"),
            (&inspected, "action_start"),
        ] {
            work.call::<(), ()>(&mut tx, action, ()).await.unwrap();
        }
        let output: i64 = tx
            .query(
                "SELECT id FROM mrp_material WHERE production_id=$1 AND role='primary'",
                &[&order.int().unwrap()],
            )
            .await
            .unwrap()[0]
            .get(0);
        let receive = (
            "cabinets".to_owned(),
            "produce".to_owned(),
            output,
            "10".to_owned(),
            None::<i64>,
        );
        let held = order
            .call::<_, i64>(&mut tx, "record_event", receive.clone())
            .await
            .unwrap_err();
        assert!(held.to_string().contains("quality hold"), "{held}");
        checks.call::<(), ()>(&mut tx, "do_pass", ()).await.unwrap();
        order
            .call::<_, i64>(&mut tx, "record_event", receive)
            .await
            .unwrap();
        assert_eq!(state(&mut tx, &order, "state").await, "produced");
        tx.commit().await.unwrap();
        drop(tx);

        // An upgrade links the revisions that were made before. Where the control point was made
        // again for revision B, that one goes on to revision C and revision A keeps its own.
        let mut manager = orm.begin(SUPERUSER_ID).await.unwrap();
        let migration = include_str!(
            "../../../addons/mrp_quality/migrations/1.1/post-operations-of-earlier-revisions.sql"
        );
        let [second, third] = [second, third].map(|r| r.with_env(manager.env()));
        for again in [false, true] {
            manager
                .execute("UPDATE mrp_routing_operation SET origin_id=NULL", &[])
                .await
                .unwrap();
            if again {
                create(&mut manager, "quality.point", point(copies[0][1].0)).await;
                manager.flush().await.unwrap();
            }
            for changed in [if again { 3 } else { 4 }, 0] {
                assert_eq!(manager.execute(migration, &[]).await.unwrap(), changed);
            }
            let (own, next) = if again {
                (None, copies[0][1].0)
            } else {
                (Some(routing[1]), routing[1])
            };
            for (revision, packing) in [(&second, own), (&third, Some(next))] {
                assert_eq!(
                    operations(&mut manager, revision)
                        .await
                        .iter()
                        .map(|o| o.1)
                        .collect::<Vec<_>>(),
                    [Some(routing[0]), packing],
                    "own control point: {again}"
                );
            }
        }
        manager.rollback().await.unwrap();
    });
}

/// The draft that New Revision opens.
async fn revise(tx: &mut Transaction, bom: &Records, code: &str) -> Records {
    let action: Value = bom
        .call(tx, "action_new_revision", (code.to_owned(),))
        .await
        .unwrap();
    let Value::Json(action) = action else {
        panic!("a new revision opens its form")
    };
    tx.env()
        .records("mrp.bom")
        .unwrap()
        .browse([action["res_id"].as_i64().unwrap()])
        .unwrap()
}

/// The operations of a definition in sequence, each with the operation that it was copied from.
async fn operations(tx: &mut Transaction, bom: &Records) -> Vec<(i64, Option<i64>)> {
    tx.flush().await.unwrap();
    tx.query(
        "SELECT id,origin_id FROM mrp_routing_operation WHERE bom_id=$1 ORDER BY sequence",
        &[&bom.int().unwrap()],
    )
    .await
    .unwrap()
    .iter()
    .map(|r| (r.get(0), r.get(1)))
    .collect()
}

/// Two raw housings in stock and a vendor who coats them. The goods at the vendor have their own bin.
struct Coating {
    orm: erp_orm::Orm,
    admin: i64,
    company: i64,
    warehouse: i64,
    custody: i64,
    raw: i64,
    good: i64,
    vendor: i64,
    service: i64,
}

async fn coating(db: &erp_testkit::TestDb, bootstrap: &erp_orm::Orm) -> Coating {
    let mut setup = erp_testkit::begin_audited_fixture(bootstrap, SUPERUSER_ID)
        .await
        .unwrap();
    let company = xid(&mut setup, "base", "main_company").await;
    let admin = ensure_admin(&mut setup, company).await;
    enable(&mut setup, "group_stock_multi_locations").await;
    let wh = setup
        .query(
            "SELECT id,view_location_id,lot_stock_id FROM stock_warehouse WHERE company_id=$1 ORDER BY id LIMIT 1",
            &[&company],
        )
        .await
        .unwrap();
    let custody = create(
        &mut setup,
        "stock.location",
        RawVals::new()
            .set_cell("name", Cell::Str("Custody at coater".into()))
            .set_cell("usage", Cell::Str("internal".into()))
            .set_cell("location_id", Cell::Id(wh[0].get(1)))
            .set_cell("company_id", Cell::Id(company)),
    )
    .await
    .int()
    .unwrap();
    let raw = product(&mut setup, "Unfinished housing", "MRP-METAL").await;
    apply_quant_changes(
        &mut setup,
        &[QuantChange::new(
            QuantKey::new(company, raw, wh[0].get(2)),
            2.into(),
            Decimal::ZERO,
        )],
    )
    .await
    .unwrap();
    let good = product(&mut setup, "Coated housing", "MRP-FINISH").await;
    let vendor = create(
        &mut setup,
        "res.partner",
        RawVals::new().set_cell("name", Cell::Str("Coating shop".into())),
    )
    .await
    .int()
    .unwrap();
    let service = create(
        &mut setup,
        "product.product",
        RawVals::new()
            .set_cell("name", Cell::Str("Coating service".into()))
            .set_cell("type", Cell::Str("service".into())),
    )
    .await
    .int()
    .unwrap();
    setup.commit().await.unwrap();
    Coating {
        orm: policy_orm(db, bootstrap).await,
        admin,
        company,
        warehouse: wh[0].get(0),
        custody,
        raw,
        good,
        vendor,
        service,
    }
}

impl Coating {
    async fn begin(&self) -> Transaction {
        self.orm
            .begin(UserId::new(self.admin).unwrap())
            .await
            .unwrap()
    }

    /// A draft bill with one outside operation, and that operation. The vendor returns `output`.
    async fn bill(
        &self,
        tx: &mut Transaction,
        base: i64,
        output: i64,
        service: Option<i64>,
    ) -> (Records, Records) {
        let bom = create(
            tx,
            "mrp.bom",
            RawVals::new()
                .set_cell("name", Cell::Str("Coat housing".into()))
                .set_cell("company_id", Cell::Id(self.company))
                .set_cell("product_id", Cell::Id(self.good))
                .set_cell("quantity", Cell::Decimal(base.into()))
                .set_cell("revision", Cell::Str("1".into()))
                .set_cell(
                    "effective_from",
                    Cell::Date(erp_fields::Date::from_ymd(2024, 1, 1).unwrap()),
                ),
        )
        .await;
        let center = create(
            tx,
            "mrp.workcenter",
            RawVals::new()
                .set_cell("name", Cell::Str("External coating".into()))
                .set_cell("company_id", Cell::Id(self.company)),
        )
        .await;
        let operation = create(
            tx,
            "mrp.routing.operation",
            RawVals::new()
                .set_cell("name", Cell::Str("Coat".into()))
                .set_cell("bom_id", Cell::Id(bom.int().unwrap()))
                .set_cell("workcenter_id", Cell::Id(center.int().unwrap()))
                .set_cell("duration_minutes", Cell::Decimal(25.into()))
                .set_cell("mrp_service_id", service.map_or(Cell::Null, Cell::Id))
                .set_cell("mrp_vendor_output_id", Cell::Id(output))
                .set_cell("mrp_vendor_id", Cell::Id(self.vendor))
                .set_cell("mrp_custody_id", Cell::Id(self.custody)),
        )
        .await;
        let mut lines = vec![(self.raw, "component", 1), (self.good, "primary", base)];
        if output != self.good {
            lines.push((output, "by_product", 1));
        }
        for (product, role, quantity) in lines {
            create(
                tx,
                "mrp.bom.line",
                RawVals::new()
                    .set_cell("bom_id", Cell::Id(bom.int().unwrap()))
                    .set_cell("operation_id", Cell::Id(operation.int().unwrap()))
                    .set_cell("product_id", Cell::Id(product))
                    .set_cell("role", Cell::Str(role.into()))
                    .set_cell("quantity", Cell::Decimal(quantity.into())),
            )
            .await;
        }
        (bom, operation)
    }

    async fn order(
        &self,
        tx: &mut Transaction,
        bom: &Records,
        warehouse: i64,
        quantity: i64,
    ) -> Records {
        create(
            tx,
            "mrp.production",
            RawVals::new()
                .set_cell("bom_id", Cell::Id(bom.int().unwrap()))
                .set_cell("warehouse_id", Cell::Id(warehouse))
                .set_cell("quantity", Cell::Decimal(quantity.into())),
        )
        .await
    }

    /// Confirm the service purchase order of the operation and give its line.
    async fn buy(&self, tx: &mut Transaction, work: &Records) -> Records {
        work.call::<(), Value>(tx, "action_vendor_po", ())
            .await
            .unwrap();
        let line = work.related(tx, "mrp_service_line_id").await.unwrap();
        line.related(tx, "order_id")
            .await
            .unwrap()
            .call::<(), ()>(tx, "button_confirm", ())
            .await
            .unwrap();
        line
    }

    async fn movement(
        &self,
        tx: &mut Transaction,
        work: &Records,
        kind: &str,
        product: i64,
        quantity: i64,
    ) -> Records {
        let transfer = create(
            tx,
            "mrp.vendor.transfer",
            RawVals::new()
                .set_cell("workorder_id", Cell::Id(work.int().unwrap()))
                .set_cell("kind", Cell::Str(kind.into()))
                .set_cell("product_id", Cell::Id(product))
                .set_cell("quantity", Cell::Decimal(quantity.into())),
        )
        .await;
        transfer
            .call::<(), Value>(tx, "action_vendor_transfer", ())
            .await
            .unwrap();
        transfer
    }
}

#[test]
fn a_vendor_operation_retains_one_service_po_and_requires_accepted_stock_before_finish() {
    common::run(|| async {
        let (db, bootstrap) = installed(&["mrp_subcontracting"], false).await;
        let shop = coating(&db, &bootstrap).await;
        let Coating {
            custody,
            raw,
            good,
            vendor,
            service,
            ..
        } = shop;
        let mut tx = shop.begin().await;
        let (bom, _) = shop.bill(&mut tx, 1, good, Some(service)).await;
        bom.call::<(), ()>(&mut tx, "action_publish", ())
            .await
            .unwrap();
        let mo = shop.order(&mut tx, &bom, shop.warehouse, 2).await;
        mo.call::<(), ()>(&mut tx, "action_release", ())
            .await
            .unwrap();
        let oid = mo.int().unwrap();
        let wid: i64 = tx
            .query(
                "SELECT id FROM mrp_workorder WHERE production_id=$1",
                &[&oid],
            )
            .await
            .unwrap()[0]
            .get(0);
        let work = tx
            .env()
            .records("mrp.workorder")
            .unwrap()
            .browse([wid])
            .unwrap();
        for _ in 0..2 {
            work.call::<(), Value>(&mut tx, "action_vendor_po", ())
                .await
                .unwrap();
        }
        let linked=tx.query("SELECT l.id,l.order_id,l.product_id,l.product_qty,l.qty_received,o.partner_id FROM mrp_workorder w JOIN purchase_order_line l ON l.id=w.mrp_service_line_id JOIN purchase_order o ON o.id=l.order_id WHERE w.id=$1",&[&wid]).await.unwrap();
        assert_eq!(linked.len(), 1);
        let lid: i64 = linked[0].get(0);
        let po_id: i64 = linked[0].get(1);
        assert_eq!(linked[0].get::<_, i64>(2), service);
        assert_eq!(linked[0].get::<_, Decimal>(3), Decimal::from(2));
        assert_eq!(linked[0].get::<_, Decimal>(4), Decimal::ZERO);
        assert_eq!(linked[0].get::<_, i64>(5), vendor);
        let po = tx
            .env()
            .records("purchase.order")
            .unwrap()
            .browse([po_id])
            .unwrap();
        po.call::<(), ()>(&mut tx, "button_confirm", ())
            .await
            .unwrap();
        work.call::<(), ()>(&mut tx, "action_start", ())
            .await
            .unwrap();
        assert!(
            work.call::<(), ()>(&mut tx, "action_finish", ())
                .await
                .is_err()
        );
        let receipt = create(
            &mut tx,
            "mrp.vendor.transfer",
            RawVals::new()
                .set_cell("workorder_id", Cell::Id(wid))
                .set_cell("kind", Cell::Str("accept".into()))
                .set_cell("product_id", Cell::Id(good))
                .set_cell("quantity", Cell::Decimal(1.into())),
        )
        .await;
        for _ in 0..2 {
            receipt
                .call::<(), Value>(&mut tx, "action_vendor_transfer", ())
                .await
                .unwrap();
        }
        let move_data=tx.query("SELECT p.location_id,p.location_dest_id,p.partner_id,l.qty_received FROM mrp_vendor_transfer v JOIN stock_picking p ON p.id=v.picking_id JOIN purchase_order_line l ON l.id=$2 WHERE v.id=$1",&[&receipt.int().unwrap(),&lid]).await.unwrap();
        assert_eq!(move_data.len(), 1);
        assert_eq!(move_data[0].get::<_, i64>(0), custody);
        assert_ne!(move_data[0].get::<_, i64>(1), custody);
        assert_eq!(move_data[0].get::<_, i64>(2), vendor);
        assert_eq!(move_data[0].get::<_, Decimal>(3), Decimal::ZERO);
        // The service line can be received only from this operation's own supplied or
        // produced WIP. Create the dispatch and validate it as a real inventory transfer.
        let supply = create(
            &mut tx,
            "mrp.vendor.transfer",
            RawVals::new()
                .set_cell("workorder_id", Cell::Id(wid))
                .set_cell("kind", Cell::Str("supply".into()))
                .set_cell("product_id", Cell::Id(raw))
                .set_cell("quantity", Cell::Decimal(2.into())),
        )
        .await;
        supply
            .call::<(), Value>(&mut tx, "action_vendor_transfer", ())
            .await
            .unwrap();
        validate_movement(&mut tx, &supply, 2).await;
        for (kind, role) in [("consume", "component"), ("produce", "primary")] {
            let mid: i64 = tx
                .query(
                    "SELECT id FROM mrp_material WHERE production_id=$1 AND role=$2",
                    &[&oid, &role],
                )
                .await
                .unwrap()[0]
                .get(0);
            mo.call::<_, i64>(
                &mut tx,
                "record_event",
                (
                    format!("outside-{kind}"),
                    kind.to_owned(),
                    mid,
                    "2".to_owned(),
                    None::<i64>,
                ),
            )
            .await
            .unwrap();
        }
        validate_movement(&mut tx, &receipt, 1).await;
        let line = tx
            .env()
            .records("purchase.order.line")
            .unwrap()
            .browse([lid])
            .unwrap();
        assert_eq!(
            line.cell(&mut tx, "qty_received").await.unwrap(),
            Cell::Decimal(1.into())
        );
        assert!(
            work.call::<(), ()>(&mut tx, "action_finish", ())
                .await
                .is_err()
        );
        let rest = create(
            &mut tx,
            "mrp.vendor.transfer",
            RawVals::new()
                .set_cell("workorder_id", Cell::Id(wid))
                .set_cell("kind", Cell::Str("accept".into()))
                .set_cell("product_id", Cell::Id(good))
                .set_cell("quantity", Cell::Decimal(1.into())),
        )
        .await;
        rest.call::<(), Value>(&mut tx, "action_vendor_transfer", ())
            .await
            .unwrap();
        validate_movement(&mut tx, &rest, 1).await;
        assert_eq!(
            line.cell(&mut tx, "qty_received").await.unwrap(),
            Cell::Decimal(2.into())
        );
        work.call::<(), ()>(&mut tx, "action_finish", ())
            .await
            .unwrap();
        mo.call::<(), ()>(&mut tx, "action_close", ())
            .await
            .unwrap();
        tx.rollback().await.unwrap();
        drop(shop);
        drop(bootstrap);
        db.cleanup().await.unwrap();
    });
}

#[test]
fn a_manager_accepts_fewer_pieces_from_the_vendor_than_planned() {
    common::run(|| async {
        let (db, bootstrap) = installed(&["mrp_subcontracting"], false).await;
        let shop = coating(&db, &bootstrap).await;
        let mut tx = shop.begin().await;
        let (bom, _) = shop.bill(&mut tx, 1, shop.good, Some(shop.service)).await;
        bom.call::<(), ()>(&mut tx, "action_publish", ())
            .await
            .unwrap();
        let order = shop.order(&mut tx, &bom, shop.warehouse, 2).await;
        order
            .call::<(), ()>(&mut tx, "action_release", ())
            .await
            .unwrap();
        let work = order.related(&mut tx, "workorder_ids").await.unwrap();
        let line = shop.buy(&mut tx, &work).await;
        work.call::<(), ()>(&mut tx, "action_start", ())
            .await
            .unwrap();
        let supply = shop.movement(&mut tx, &work, "supply", shop.raw, 2).await;
        validate_movement(&mut tx, &supply, 2).await;
        let short = async |tx: &mut Transaction, reason: &str| {
            tx.savepoint(async |tx| {
                work.call::<_, ()>(tx, "action_accept_vendor_shortage", (reason.to_owned(),))
                    .await
            })
            .await
        };
        let early = short(&mut tx, "The coater burnt one").await.unwrap_err();
        assert!(early.message().contains("0 of 2"), "{early}");
        for (kind, role, quantity) in [("consume", "component", "2"), ("produce", "primary", "1")] {
            let mid: i64 = tx
                .query(
                    "SELECT id FROM mrp_material WHERE production_id=$1 AND role=$2",
                    &[&order.int().unwrap(), &role],
                )
                .await
                .unwrap()[0]
                .get(0);
            order
                .call::<_, i64>(
                    &mut tx,
                    "record_event",
                    (
                        format!("outside-{kind}"),
                        kind.to_owned(),
                        mid,
                        quantity.to_owned(),
                        None::<i64>,
                    ),
                )
                .await
                .unwrap();
        }
        let receipt = shop.movement(&mut tx, &work, "accept", shop.good, 1).await;
        validate_movement(&mut tx, &receipt, 1).await;
        let refused = refusal(&mut tx, &work, "action_finish").await;
        assert!(refused.contains("1 of 2"), "{refused}");
        let refused = short(&mut tx, " ").await.unwrap_err();
        assert!(refused.message().contains("reason"), "{refused}");
        short(&mut tx, "The coater burnt one").await.unwrap();
        // The buyer may leave the service order at two pieces or lower it to what came back.
        line.write(
            &mut tx,
            RawVals::new().set_cell("product_qty", Cell::Decimal(1.into())),
        )
        .await
        .unwrap();
        short(&mut tx, "The coater burnt one").await.unwrap();
        work.call::<(), ()>(&mut tx, "action_finish", ())
            .await
            .unwrap();
        order
            .call::<_, ()>(&mut tx, "action_close_short", ("One is burnt".to_owned(),))
            .await
            .unwrap();
        order
            .call::<(), ()>(&mut tx, "action_close", ())
            .await
            .unwrap();
        assert_eq!(state(&mut tx, &order, "state").await, "closed");
        assert_eq!(
            work.cell(&mut tx, "mrp_vendor_short_qty").await.unwrap(),
            Cell::Decimal(1.into())
        );
        assert_eq!(
            state(&mut tx, &work, "mrp_vendor_short_reason").await,
            "The coater burnt one"
        );
        assert_eq!(
            line.cell(&mut tx, "qty_received").await.unwrap(),
            Cell::Decimal(1.into())
        );
        assert_eq!(on_hand(&mut tx, shop.good).await, Decimal::ONE);
        let refused = short(&mut tx, "Another reason").await.unwrap_err();
        assert!(refused.message().contains("closed"), "{refused}");
        let env = tx.env();
        for model in ["mrp.workorder", "mrp.routing.operation"] {
            erp_addon_web::metadata_test_support::test_get_views(
                &env,
                &mut tx,
                model,
                vec![Value::list([Value::False, Value::str("form")])],
                32 * 1024 * 1024,
            )
            .await
            .unwrap();
        }
    });
}

#[test]
fn an_outside_operation_that_does_not_fit_is_refused_while_it_can_be_corrected() {
    common::run(|| async {
        let (db, bootstrap) = installed(&["mrp_subcontracting"], false).await;
        let shop = coating(&db, &bootstrap).await;
        let mut setup = erp_testkit::begin_audited_fixture(&bootstrap, SUPERUSER_ID)
            .await
            .unwrap();
        let other = create(
            &mut setup,
            "stock.warehouse",
            RawVals::new()
                .set_cell("name", Cell::Str("Surabaya".into()))
                .set_cell("code", Cell::Str("SUB".into()))
                .set_cell("company_id", Cell::Id(shop.company)),
        )
        .await
        .int()
        .unwrap();
        let sample = product(&mut setup, "Coated sample", "MRP-SAMPLE").await;
        setup.commit().await.unwrap();
        let mut tx = shop.begin().await;
        let (bom, operation) = shop.bill(&mut tx, 12, sample, None).await;
        let refused = refusal(&mut tx, &bom, "action_publish").await;
        assert!(
            refused.contains("operation Coat is not complete"),
            "{refused}"
        );
        assert_eq!(state(&mut tx, &bom, "state").await, "draft");
        operation
            .write(
                &mut tx,
                RawVals::new().set_cell("mrp_service_id", Cell::Id(shop.service)),
            )
            .await
            .unwrap();
        bom.call::<(), ()>(&mut tx, "action_publish", ())
            .await
            .unwrap();

        let order = shop.order(&mut tx, &bom, other, 100).await;
        let refused = refusal(&mut tx, &order, "action_release").await;
        assert!(
            refused.contains("Custody at coater") && refused.contains("Surabaya"),
            "{refused}"
        );
        assert_eq!(state(&mut tx, &order, "state").await, "draft");
        for field in ["material_ids", "workorder_ids"] {
            assert!(order.related(&mut tx, field).await.unwrap().is_empty());
        }

        // One sample per 12 housings makes 8.33 for 100, and the service order buys as many.
        let order = shop.order(&mut tx, &bom, shop.warehouse, 100).await;
        order
            .call::<(), ()>(&mut tx, "action_release", ())
            .await
            .unwrap();
        let work = order.related(&mut tx, "workorder_ids").await.unwrap();
        let line = shop.buy(&mut tx, &work).await;
        assert_eq!(
            line.cell(&mut tx, "product_qty").await.unwrap(),
            Cell::Decimal("8.33".parse().unwrap())
        );
        shop.movement(&mut tx, &work, "supply", shop.raw, 2).await;
    });
}

async fn validate_movement(tx: &mut Transaction, transfer: &Records, quantity: i64) {
    let movement = transfer.related(tx, "move_id").await.unwrap();
    let source = movement.cell(tx, "location_id").await.unwrap();
    let destination = movement.cell(tx, "location_dest_id").await.unwrap();
    create(
        tx,
        "stock.move.line",
        RawVals::new()
            .set_cell("move_id", Cell::Id(movement.int().unwrap()))
            .set_cell("location_id", source)
            .set_cell("location_dest_id", destination)
            .set_cell("quantity", Cell::Decimal(quantity.into())),
    )
    .await;
    // Entering the quantity reserves it at the source. Validation is a later request: a
    // transaction that holds the source balance may not lock a destination key below it.
    tx.commit().await.unwrap();
    transfer
        .related(tx, "picking_id")
        .await
        .unwrap()
        .call::<(), ()>(tx, "button_validate", ())
        .await
        .unwrap();
}

#[test]
fn inventory_manager_can_record_a_quality_release_only_through_its_action() {
    common::run(|| async {
        let (db, bootstrap) = installed(&["quality_control"], false).await;
        let mut setup = erp_testkit::begin_audited_fixture(&bootstrap, SUPERUSER_ID)
            .await
            .unwrap();
        let company = xid(&mut setup, "base", "main_company").await;
        let admin = ensure_admin(&mut setup, company).await;
        let manager = xid(&mut setup, "stock", "group_stock_manager").await;
        setup
            .env()
            .records("res.users")
            .unwrap()
            .browse([admin])
            .unwrap()
            .write(
                &mut setup,
                RawVals::new().set_commands(
                    "group_ids",
                    [erp_orm::Command::link(
                        erp_fields::RecId::from_real(manager).unwrap(),
                    )],
                ),
            )
            .await
            .unwrap();
        setup.commit().await.unwrap();
        let orm = policy_orm(&db, &bootstrap).await;
        let mut tx = orm.begin(UserId::new(admin).unwrap()).await.unwrap();
        let check = create(
            &mut tx,
            "quality.check",
            RawVals::new()
                .set_cell("title", Cell::Str("Damaged pallet wrap".into()))
                .set_cell("company_id", Cell::Id(company)),
        )
        .await;
        check.call::<(), ()>(&mut tx, "do_fail", ()).await.unwrap();
        assert!(
            check
                .call::<(), ()>(&mut tx, "action_release_hold", ())
                .await
                .is_err()
        );
        assert!(
            check
                .write(
                    &mut tx,
                    RawVals::new().set_cell("released_by", Cell::Id(admin))
                )
                .await
                .is_err()
        );
        check
            .write(
                &mut tx,
                RawVals::new()
                    .set_cell("release_note", Cell::Str("Rewrapped and inspected".into())),
            )
            .await
            .unwrap();
        check
            .call::<(), ()>(&mut tx, "action_release_hold", ())
            .await
            .unwrap();
        let released_at = check.cell(&mut tx, "released_at").await.unwrap();
        assert!(matches!(released_at, Cell::DateTime(_)));
        assert_eq!(
            check.cell(&mut tx, "released_by").await.unwrap(),
            Cell::Id(admin)
        );
        check
            .call::<(), ()>(&mut tx, "action_release_hold", ())
            .await
            .unwrap();
        assert_eq!(
            check.cell(&mut tx, "released_at").await.unwrap(),
            released_at
        );
    });
}

/// A user of the main company with the ordinary rights of the warehouse.
async fn warehouse_user(setup: &mut Transaction, company: i64) -> UserId {
    // The first user of a database has to be an administrator.
    ensure_admin(setup, company).await;
    let group = xid(setup, "stock", "group_stock_user").await;
    let user = create(
        setup,
        "res.users",
        RawVals::new()
            .set_cell("name", Cell::Str("Warehouse clerk".into()))
            .set_cell("login", Cell::Str("warehouse-clerk".into()))
            .set_cell("company_id", Cell::Id(company))
            .set_commands(
                "company_ids",
                [erp_orm::Command::link(
                    erp_fields::RecId::from_real(company).unwrap(),
                )],
            )
            .set_commands(
                "group_ids",
                [erp_orm::Command::link(
                    erp_fields::RecId::from_real(group).unwrap(),
                )],
            ),
    )
    .await
    .int()
    .unwrap();
    UserId::new(user).unwrap()
}

/// A confirmed receipt of `quantity` of `product` from a vendor into the warehouse stock.
async fn confirmed_receipt(
    tx: &mut Transaction,
    company: i64,
    product: i64,
    quantity: i64,
) -> Records {
    confirmed_receipt_of(tx, company, product, &[quantity]).await
}

/// A confirmed receipt with one move for each quantity.
async fn confirmed_receipt_of(
    tx: &mut Transaction,
    company: i64,
    product: i64,
    quantities: &[i64],
) -> Records {
    let supplier = xid(tx, "stock", "stock_location_suppliers").await;
    let row = tx
        .query(
            "SELECT lot_stock_id, in_type_id FROM stock_warehouse WHERE company_id=$1 ORDER BY id LIMIT 1",
            &[&company],
        )
        .await
        .unwrap()
        .remove(0);
    let route = RawVals::new()
        .set_cell("company_id", Cell::Id(company))
        .set_cell("location_id", Cell::Id(supplier))
        .set_cell("location_dest_id", Cell::Id(row.get(0)));
    let receipt = create(
        tx,
        "stock.picking",
        route
            .clone()
            .set_cell("picking_type_id", Cell::Id(row.get(1))),
    )
    .await;
    for quantity in quantities {
        create(
            tx,
            "stock.move",
            route
                .clone()
                .set_cell("picking_id", Cell::Id(receipt.int().unwrap()))
                .set_cell("product_id", Cell::Id(product))
                .set_cell("product_uom_qty", Cell::Decimal((*quantity).into())),
        )
        .await;
    }
    receipt
        .call::<(), ()>(tx, "action_confirm", ())
        .await
        .unwrap();
    tx.commit().await.unwrap();
    receipt
}

async fn inspections(tx: &mut Transaction, transfer: &Records) -> Records {
    tx.env()
        .records("quality.check")
        .unwrap()
        .search(
            tx,
            &erp_sdk::Domain::field("picking_id")
                .unwrap()
                .eq(transfer.int().unwrap()),
        )
        .await
        .unwrap()
}

/// The refusal of a call whose own writes are undone, as in a request that ends with an error.
async fn refusal(tx: &mut Transaction, records: &Records, method: &'static str) -> String {
    tx.savepoint(async |tx| records.call::<(), ()>(tx, method, ()).await)
        .await
        .unwrap_err()
        .message()
        .to_owned()
}

async fn state(tx: &mut Transaction, records: &Records, field: &'static str) -> String {
    match records.cell(tx, field).await.unwrap() {
        Cell::Str(value) => value.to_string(),
        other => panic!("{field} is {other:?}"),
    }
}

async fn on_hand(tx: &mut Transaction, product: i64) -> Decimal {
    tx.flush().await.unwrap();
    tx.query(
        "SELECT COALESCE(sum(q.quantity), 0) FROM stock_quant q JOIN stock_location l ON l.id=q.location_id \
         WHERE q.product_id=$1 AND l.usage='internal'",
        &[&product],
    )
    .await
    .unwrap()[0]
        .get(0)
}

#[test]
fn a_backorder_and_an_open_transfer_get_inspections_that_can_be_recorded() {
    common::run(|| async {
        let (db, bootstrap) = installed(&["quality_control"], false).await;
        let mut setup = erp_testkit::begin_audited_fixture(&bootstrap, SUPERUSER_ID)
            .await
            .unwrap();
        let company = xid(&mut setup, "base", "main_company").await;
        let user = warehouse_user(&mut setup, company).await;
        let valve = product(&mut setup, "Sealed valve", "QC-VALVE").await;
        let gasket = product(&mut setup, "Gasket", "QC-GASKET").await;
        let incoming: i64 = setup
            .query(
                "SELECT in_type_id FROM stock_warehouse WHERE company_id=$1 ORDER BY id LIMIT 1",
                &[&company],
            )
            .await
            .unwrap()[0]
            .get(0);
        let point = |item: i64| {
            RawVals::new()
                .set_cell("title", Cell::Str("Incoming seal".into()))
                .set_cell("company_id", Cell::Id(company))
                .set_cell("picking_type_id", Cell::Id(incoming))
                .set_cell("product_id", Cell::Id(item))
        };
        create(&mut setup, "quality.point", point(valve)).await;
        setup.commit().await.unwrap();
        let orm = policy_orm(&db, &bootstrap).await;
        let mut tx = orm.begin(user).await.unwrap();

        // 60 of 100 arrive: the rest waits in a backorder with an inspection of its own.
        let receipt = confirmed_receipt(&mut tx, company, valve, 100).await;
        let first = inspections(&mut tx, &receipt).await;
        assert_eq!(first.len(), 1);
        first.call::<(), ()>(&mut tx, "do_pass", ()).await.unwrap();
        receipt
            .related(&mut tx, "move_ids")
            .await
            .unwrap()
            .related(&mut tx, "move_line_ids")
            .await
            .unwrap()
            .write(
                &mut tx,
                RawVals::new().set_cell("quantity", Cell::Decimal(60.into())),
            )
            .await
            .unwrap();
        tx.commit().await.unwrap();
        receipt
            .call::<(), Value>(&mut tx, "action_keep_backorder", ())
            .await
            .unwrap();
        tx.commit().await.unwrap();
        assert_eq!(state(&mut tx, &receipt, "state").await, "done");
        assert_eq!(on_hand(&mut tx, valve).await, Decimal::from(60));
        let backorder = tx
            .env()
            .records("stock.picking")
            .unwrap()
            .search(
                &mut tx,
                &erp_sdk::Domain::field("backorder_id")
                    .unwrap()
                    .eq(receipt.int().unwrap()),
            )
            .await
            .unwrap();
        let second = inspections(&mut tx, &backorder).await;
        assert_eq!(second.len(), 1);
        assert_eq!(state(&mut tx, &second, "quality_state").await, "none");
        assert_eq!(
            backorder
                .cell(&mut tx, "quality_check_count")
                .await
                .unwrap(),
            Cell::Int(1)
        );
        assert!(
            refusal(&mut tx, &backorder, "button_validate")
                .await
                .contains("Complete all 1 pending")
        );
        second.call::<(), ()>(&mut tx, "do_pass", ()).await.unwrap();
        tx.commit().await.unwrap();
        assert!(
            !backorder
                .call::<(), Value>(&mut tx, "action_validate_transfer", ())
                .await
                .unwrap()
                .is_truthy()
        );
        tx.commit().await.unwrap();
        assert_eq!(state(&mut tx, &backorder, "state").await, "done");
        assert_eq!(on_hand(&mut tx, valve).await, Decimal::from(100));

        // A control point that is newer than the transfer: Validate creates its check and opens it.
        let late = confirmed_receipt(&mut tx, company, gasket, 5).await;
        assert!(inspections(&mut tx, &late).await.is_empty());
        tx.commit().await.unwrap();
        let mut manager = orm.begin(SUPERUSER_ID).await.unwrap();
        create(&mut manager, "quality.point", point(gasket)).await;
        manager.commit().await.unwrap();
        assert!(
            refusal(&mut tx, &late, "button_validate")
                .await
                .contains("click Validate")
        );
        assert!(inspections(&mut tx, &late).await.is_empty());
        let Value::Map(action) = late
            .call::<(), Value>(&mut tx, "action_validate_transfer", ())
            .await
            .unwrap()
        else {
            panic!("Validate must open the new checks")
        };
        assert_eq!(action.get("res_model"), Some(&Value::str("quality.check")));
        tx.commit().await.unwrap();
        let check = inspections(&mut tx, &late).await;
        assert_eq!(check.len(), 1);
        assert_eq!(state(&mut tx, &late, "state").await, "assigned");
        check.call::<(), ()>(&mut tx, "do_pass", ()).await.unwrap();
        tx.commit().await.unwrap();
        late.call::<(), Value>(&mut tx, "action_validate_transfer", ())
            .await
            .unwrap();
        tx.commit().await.unwrap();
        assert_eq!(state(&mut tx, &late, "state").await, "done");
        assert_eq!(on_hand(&mut tx, gasket).await, Decimal::from(5));
        assert_eq!(inspections(&mut tx, &late).await.len(), 1);
    });
}

#[test]
fn a_measure_inspection_is_decided_by_its_measurement() {
    common::run(|| async {
        let (db, bootstrap) = installed(&["quality_control"], false).await;
        let mut setup = erp_testkit::begin_audited_fixture(&bootstrap, SUPERUSER_ID)
            .await
            .unwrap();
        let company = xid(&mut setup, "base", "main_company").await;
        let user = warehouse_user(&mut setup, company).await;
        let pouch = product(&mut setup, "Coffee pouch", "QC-POUCH").await;
        create(
            &mut setup,
            "quality.point",
            RawVals::new()
                .set_cell("title", Cell::Str("Pouch weight".into()))
                .set_cell("company_id", Cell::Id(company))
                .set_cell("product_id", Cell::Id(pouch))
                .set_cell("test_type", Cell::Str("measure".into()))
                .set_cell("norm", Cell::Decimal(10.into()))
                .set_cell("tolerance_min", Cell::Decimal(9.into()))
                .set_cell("tolerance_max", Cell::Decimal(11.into())),
        )
        .await;
        setup.commit().await.unwrap();
        let orm = policy_orm(&db, &bootstrap).await;
        let mut tx = orm.begin(user).await.unwrap();
        for model in ["quality.check", "quality.point"] {
            let env = tx.env();
            erp_addon_web::metadata_test_support::test_get_views(
                &env,
                &mut tx,
                model,
                vec![Value::list([Value::False, Value::str("form")])],
                32 * 1024 * 1024,
            )
            .await
            .unwrap();
        }
        for (measured, outcome) in [(12, "fail"), (10, "pass")] {
            let receipt = confirmed_receipt(&mut tx, company, pouch, 5).await;
            let check = inspections(&mut tx, &receipt).await;
            assert!(
                refusal(&mut tx, &check, "do_pass")
                    .await
                    .contains("Check Measurement")
            );
            for vals in [
                RawVals::new().set_cell("tolerance_max", Cell::Decimal(100.into())),
                RawVals::new().set_cell("test_type", Cell::Str("passfail".into())),
                RawVals::new().set_cell("point_id", Cell::Null),
            ] {
                assert!(
                    check
                        .write(&mut tx, vals)
                        .await
                        .unwrap_err()
                        .message()
                        .contains("control point")
                );
            }
            assert!(
                refusal(&mut tx, &receipt, "button_validate")
                    .await
                    .contains("pending Quality Check")
            );
            check
                .write(
                    &mut tx,
                    RawVals::new().set_cell("measure", Cell::Decimal(measured.into())),
                )
                .await
                .unwrap();
            check
                .call::<(), ()>(&mut tx, "do_measure", ())
                .await
                .unwrap();
            tx.commit().await.unwrap();
            assert_eq!(state(&mut tx, &check, "quality_state").await, outcome);
            if outcome == "fail" {
                assert!(
                    refusal(&mut tx, &receipt, "button_validate")
                        .await
                        .contains("quality hold")
                );
            } else {
                receipt
                    .call::<(), ()>(&mut tx, "button_validate", ())
                    .await
                    .unwrap();
                tx.commit().await.unwrap();
            }
        }
        assert_eq!(on_hand(&mut tx, pouch).await, Decimal::from(5));
    });
}

async fn scan_stock(
    tx: &mut Transaction,
    session: &Records,
    label: &str,
) -> erp_sdk::prelude::Result<()> {
    session
        .write(
            tx,
            RawVals::new().set_cell("barcode_input", Cell::Str(label.into())),
        )
        .await?;
    session.call(tx, "action_process_barcode", ()).await
}

#[test]
fn weight_labels_use_product_units_for_receipts_and_physical_counts() {
    common::run(|| async {
        let (_db, orm) = installed(&["stock_barcode"], false).await;
        let mut tx = orm.begin(SUPERUSER_ID).await.unwrap();
        let company = xid(&mut tx, "base", "main_company").await;
        let gram = xid(&mut tx, "uom", "product_uom_gram").await;
        let supplier = xid(&mut tx, "stock", "stock_location_suppliers").await;
        let warehouse = tx.query("SELECT lot_stock_id, in_type_id FROM stock_warehouse WHERE company_id=$1 ORDER BY id LIMIT 1", &[&company]).await.unwrap();
        let bin: i64 = warehouse[0].get(0);
        let receipt_type: i64 = warehouse[0].get(1);
        let gtin = "09506000134352";
        let item = create(
            &mut tx,
            "product.product",
            RawVals::new()
                .set_cell("name", Cell::Str("Steel powder".into()))
                .set_cell("barcode", Cell::Str(gtin.into()))
                .set_cell("type", Cell::Str("consu".into()))
                .set_cell("is_storable", Cell::Bool(true))
                .set_cell("uom_id", Cell::Id(gram)),
        )
        .await
        .int()
        .unwrap();
        let counted_gtin = "09506000134369";
        product(&mut tx, "Steel washer", counted_gtin).await;
        let count = create(
            &mut tx,
            "stock.barcode.session",
            RawVals::new()
                .set_cell("mode", Cell::Str("inventory".into()))
                .set_cell("company_id", Cell::Id(company))
                .set_cell("location_id", Cell::Id(bin)),
        )
        .await;
        let picking = create(
            &mut tx,
            "stock.picking",
            RawVals::new()
                .set_cell("company_id", Cell::Id(company))
                .set_cell("picking_type_id", Cell::Id(receipt_type))
                .set_cell("location_id", Cell::Id(supplier))
                .set_cell("location_dest_id", Cell::Id(bin)),
        )
        .await;
        let transfer = create(
            &mut tx,
            "stock.barcode.session",
            RawVals::new()
                .set_cell("mode", Cell::Str("transfer".into()))
                .set_cell("company_id", Cell::Id(company))
                .set_cell("picking_id", Cell::Id(picking.int().unwrap())),
        )
        .await;

        let hri = format!("(01){gtin}(3103)002500");
        let scanner = format!("]C101{gtin}3103002500");
        let parser = tx.env().records("barcode.nomenclature").unwrap();
        for label in [&hri, &scanner] {
            let response: String = parser
                .call(&mut tx, "parse_gs1_barcode", (label.clone(),))
                .await
                .unwrap();
            let values: erp_sdk::serde_json::Value =
                erp_sdk::serde_json::from_str(&response).unwrap();
            assert_eq!(
                values[1],
                erp_sdk::serde_json::json!({"ai":"3103","kind":"quantity","value":"2.500","unit":"kg"})
            );
        }
        let invalid = [
            format!("(01){counted_gtin}(3103)002500"),
            format!("{hri}(30)3"),
            format!("(01){gtin}(3107)002500"),
        ];
        for session in [&count, &transfer] {
            for label in &invalid {
                assert!(
                    scan_stock(&mut tx, session, label).await.is_err(),
                    "{label}"
                );
            }
        }
        let row = tx.query("SELECT (SELECT count(*) FROM stock_barcode_scan_line), (SELECT count(*) FROM stock_move WHERE picking_id=$1)", &[&picking.int().unwrap()]).await.unwrap();
        assert_eq!((row[0].get::<_, i64>(0), row[0].get::<_, i64>(1)), (0, 0));

        let grams = Decimal::from(2500);
        create(
            &mut tx,
            "stock.move",
            RawVals::new()
                .set_cell("picking_id", Cell::Id(picking.int().unwrap()))
                .set_cell("product_id", Cell::Id(item))
                .set_cell("product_uom_qty", Cell::Decimal(grams))
                .set_cell("uom_id", Cell::Id(gram))
                .set_cell("location_id", Cell::Id(supplier))
                .set_cell("location_dest_id", Cell::Id(bin)),
        )
        .await;
        scan_stock(&mut tx, &count, &hri).await.unwrap();
        scan_stock(&mut tx, &transfer, &scanner).await.unwrap();
        let lines = tx.query("SELECT session_id,quantity FROM stock_barcode_scan_line WHERE product_id=$1 ORDER BY session_id", &[&item]).await.unwrap();
        assert_eq!(lines.len(), 2);
        for (line, expected) in lines
            .iter()
            .zip([count.int().unwrap(), transfer.int().unwrap()])
        {
            assert_eq!(
                (line.get::<_, i64>(0), line.get::<_, Decimal>(1)),
                (expected, grams)
            );
        }
        let moves = tx.query("SELECT uom_id,quantity_product_uom FROM stock_move_line WHERE picking_id=$1 AND product_id=$2 AND picked", &[&picking.int().unwrap(), &item]).await.unwrap();
        assert_eq!(moves.len(), 1);
        assert_eq!(
            (moves[0].get::<_, i64>(0), moves[0].get::<_, Decimal>(1)),
            (gram, grams)
        );
        scan_stock(&mut tx, &count, &format!("(01){gtin}(3203)001000"))
            .await
            .unwrap();
        count
            .call::<(), Value>(&mut tx, "action_validate_session", ())
            .await
            .unwrap();
        let balance = tx
            .query(
                "SELECT sum(quantity) FROM stock_quant WHERE location_id=$1 AND product_id=$2",
                &[&bin, &item],
            )
            .await
            .unwrap();
        assert_eq!(
            balance[0].get::<_, Decimal>(0),
            grams + Decimal::new(45359, 2)
        );
    });
}

#[test]
fn a_scanned_count_is_refused_when_the_stock_moved_after_the_scan() {
    common::run(|| async {
        let (_db, orm) = installed(&["stock_barcode"], false).await;
        let mut tx = orm.begin(SUPERUSER_ID).await.unwrap();
        let company = xid(&mut tx, "base", "main_company").await;
        let bin: i64 = tx
            .query(
                "SELECT lot_stock_id FROM stock_warehouse WHERE company_id=$1 ORDER BY id LIMIT 1",
                &[&company],
            )
            .await
            .unwrap()[0]
            .get(0);
        let washer = product(&mut tx, "Steel washer", "WASHER").await;
        let stock = |quantity: i64| {
            [QuantChange::new(
                QuantKey::new(company, washer, bin),
                quantity.into(),
                Decimal::ZERO,
            )]
        };
        apply_quant_changes(&mut tx, &stock(3)).await.unwrap();
        let session = || {
            RawVals::new()
                .set_cell("mode", Cell::Str("inventory".into()))
                .set_cell("company_id", Cell::Id(company))
                .set_cell("location_id", Cell::Id(bin))
        };
        let count = create(&mut tx, "stock.barcode.session", session()).await;
        for _ in 0..2 {
            scan_stock(&mut tx, &count, "WASHER").await.unwrap();
        }
        apply_quant_changes(&mut tx, &stock(-1)).await.unwrap();
        let error = tx
            .savepoint(async |tx| {
                count
                    .call::<(), Value>(tx, "action_validate_session", ())
                    .await
            })
            .await
            .unwrap_err();
        assert!(
            error
                .message()
                .contains("The stock of [WASHER] Steel washer changed after it was scanned."),
            "{error}"
        );
        assert_eq!(on_hand(&mut tx, washer).await, Decimal::from(2));
        count
            .call::<(), ()>(&mut tx, "action_cancel_session", ())
            .await
            .unwrap();
        let again = create(&mut tx, "stock.barcode.session", session()).await;
        scan_stock(&mut tx, &again, "WASHER").await.unwrap();
        again
            .call::<(), Value>(&mut tx, "action_validate_session", ())
            .await
            .unwrap();
        assert_eq!(on_hand(&mut tx, washer).await, Decimal::ONE);
    });
}

#[test]
fn one_scan_session_counts_a_pallet_and_confirmed_loose_units() {
    common::run(|| async {
        let (db, orm) = installed(&["stock_barcode"], false).await;
        let mut tx = erp_testkit::begin_audited_fixture(&orm, SUPERUSER_ID)
            .await
            .unwrap();
        let company = xid(&mut tx, "base", "main_company").await;
        enable(&mut tx, "group_tracking_lot").await;
        // Applying the count requires the Inventory Administrator role.
        let user = UserId::new(ensure_admin(&mut tx, company).await).unwrap();
        let bin: i64 = tx
            .query(
                "SELECT lot_stock_id FROM stock_warehouse WHERE company_id=$1 ORDER BY id LIMIT 1",
                &[&company],
            )
            .await
            .unwrap()[0]
            .get(0);
        let washer = product(&mut tx, "Steel washer", "WASHER").await;
        let pallet = create(
            &mut tx,
            "stock.package",
            RawVals::new().set_cell("name", Cell::Str("PALLET-7".into())),
        )
        .await
        .int()
        .unwrap();
        let key = QuantKey::new(company, washer, bin);
        apply_quant_changes(
            &mut tx,
            &[
                QuantChange::new(key.package_id(Some(pallet)), 3.into(), Decimal::ZERO),
                QuantChange::new(key, 1.into(), Decimal::ZERO),
            ],
        )
        .await
        .unwrap();
        tx.commit().await.unwrap();

        let orm = policy_orm(&db, &orm).await;
        let mut tx = orm.begin(user).await.unwrap();
        let count = create(
            &mut tx,
            "stock.barcode.session",
            RawVals::new()
                .set_cell("mode", Cell::Str("inventory".into()))
                .set_cell("company_id", Cell::Id(company))
                .set_cell("location_id", Cell::Id(bin)),
        )
        .await;
        // two on the pallet, then two loose ones that the operator confirms as loose
        scan_stock(&mut tx, &count, "PALLET-7").await.unwrap();
        for _ in 0..2 {
            scan_stock(&mut tx, &count, "WASHER").await.unwrap();
        }
        count
            .call::<(), ()>(&mut tx, "action_clear_scope", ())
            .await
            .unwrap();
        count
            .write(
                &mut tx,
                RawVals::new().set_cell("exact_scope", Cell::Bool(true)),
            )
            .await
            .unwrap();
        for _ in 0..2 {
            scan_stock(&mut tx, &count, "WASHER").await.unwrap();
        }
        count
            .call::<(), Value>(&mut tx, "action_validate_session", ())
            .await
            .unwrap();
        let rows = tx
            .query(
                "SELECT package_id, quantity FROM stock_quant WHERE product_id=$1 AND location_id=$2 \
                 ORDER BY package_id NULLS LAST",
                &[&washer, &bin],
            )
            .await
            .unwrap();
        let stored: Vec<(Option<i64>, Decimal)> =
            rows.iter().map(|row| (row.get(0), row.get(1))).collect();
        assert_eq!(
            stored,
            vec![(Some(pallet), Decimal::from(2)), (None, Decimal::from(2))]
        );
    });
}
/// A company-wide stock feature, as the Inventory settings switch it on.
async fn enable(setup: &mut Transaction, feature: &str) {
    let feature = xid(setup, "stock", feature).await;
    let internal = xid(setup, "base", "group_user").await;
    setup
        .env()
        .records("res.groups")
        .unwrap()
        .browse([internal])
        .unwrap()
        .write(
            setup,
            RawVals::new().set_commands(
                "implied_ids",
                [erp_orm::Command::link(
                    erp_fields::RecId::from_real(feature).unwrap(),
                )],
            ),
        )
        .await
        .unwrap();
}

async fn scan_session(tx: &mut Transaction, company: i64, transfer: &Records) -> Records {
    create(
        tx,
        "stock.barcode.session",
        RawVals::new()
            .set_cell("mode", Cell::Str("transfer".into()))
            .set_cell("company_id", Cell::Id(company))
            .set_cell("picking_id", Cell::Id(transfer.int().unwrap())),
    )
    .await
}

/// Quantity in the product unit, lot name and picked mark of each open line of a transfer.
async fn open_lines(
    tx: &mut Transaction,
    transfer: &Records,
) -> Vec<(Decimal, Option<String>, bool)> {
    tx.flush().await.unwrap();
    tx.query(
        "SELECT l.quantity_product_uom, COALESCE(l.lot_name, lot.name), COALESCE(l.picked, false) \
         FROM stock_move_line l LEFT JOIN stock_lot lot ON lot.id=l.lot_id \
         WHERE l.picking_id=$1 AND l.active AND l.membership='open' ORDER BY l.id",
        &[&transfer.int().unwrap()],
    )
    .await
    .unwrap()
    .iter()
    .map(|row| (row.get(0), row.get(1), row.get(2)))
    .collect()
}

#[test]
fn a_carton_label_finds_its_product_in_every_form_of_the_number() {
    common::run(|| async {
        let (db, bootstrap) = installed(&["stock_barcode"], false).await;
        let mut setup = erp_testkit::begin_audited_fixture(&bootstrap, SUPERUSER_ID)
            .await
            .unwrap();
        let company = xid(&mut setup, "base", "main_company").await;
        let user = warehouse_user(&mut setup, company).await;
        enable(&mut setup, "group_production_lot").await;
        let dozen = xid(&mut setup, "uom", "product_uom_dozen").await;
        let item = |name: &str, field: &'static str, code: &str| {
            RawVals::new()
                .set_cell("name", Cell::Str(name.into()))
                .set_cell(field, Cell::Str(code.into()))
                .set_cell("type", Cell::Str("consu".into()))
                .set_cell("is_storable", Cell::Bool(true))
        };
        let mut made = Vec::new();
        for vals in [
            item("Coffee pouch", "barcode", "8991234567891")
                .set_cell("tracking", Cell::Str("lot".into())),
            item("Steel powder", "barcode", "09506000134352"),
            item("Mug", "default_code", "MUG"),
            item("Spoon", "barcode", "96385074"),
            item("Fork", "default_code", "00000096385074"),
        ] {
            made.push(
                create(&mut setup, "product.product", vals)
                    .await
                    .int()
                    .unwrap(),
            );
        }
        create(
            &mut setup,
            "product.uom",
            RawVals::new()
                .set_cell("product_id", Cell::Id(made[2]))
                .set_cell("uom_id", Cell::Id(dozen))
                .set_cell("barcode", Cell::Str("18991234567898".into())),
        )
        .await;
        setup.commit().await.unwrap();
        let orm = policy_orm(&db, &bootstrap).await;
        let mut tx = orm.begin(user).await.unwrap();

        // A carton label names the product by 14 digits and also gives the production date.
        let pouches = confirmed_receipt(&mut tx, company, made[0], 48).await;
        let session = scan_session(&mut tx, company, &pouches).await;
        scan_stock(
            &mut tx,
            &session,
            "(01)08991234567891(11)270110(10)LOT7(30)24",
        )
        .await
        .unwrap();
        assert!(open_lines(&mut tx, &pouches).await.contains(&(
            Decimal::from(24),
            Some("LOT7".into()),
            true
        )));

        // The pack shows 13 digits where the product card holds 14.
        let powder = confirmed_receipt(&mut tx, company, made[1], 3).await;
        let session = scan_session(&mut tx, company, &powder).await;
        for _ in 0..3 {
            scan_stock(&mut tx, &session, "9506000134352")
                .await
                .unwrap();
        }
        assert_eq!(
            open_lines(&mut tx, &powder).await,
            [(Decimal::from(3), None, true)]
        );

        // The barcode of a carton counts what is in it.
        let mugs = confirmed_receipt(&mut tx, company, made[2], 24).await;
        let session = scan_session(&mut tx, company, &mugs).await;
        for expected in [12, 24] {
            scan_stock(&mut tx, &session, "18991234567898")
                .await
                .unwrap();
            assert_eq!(
                open_lines(&mut tx, &mugs).await,
                [(Decimal::from(expected), None, true)]
            );
        }

        // Two products carry the same number in different forms.
        let cutlery = confirmed_receipt(&mut tx, company, made[3], 5).await;
        let session = scan_session(&mut tx, company, &cutlery).await;
        let error = tx
            .savepoint(async |tx| scan_stock(tx, &session, "96385074").await)
            .await
            .unwrap_err();
        assert!(error.message().contains("several active products"));
    });
}

fn days_ahead(days: i64) -> DateTime {
    DateTime::from_micros(DateTime::now().micros() + days * 86_400_000_000)
}

/// A lot-tracked product with 365 days shelf life, removed 30 and alerted 60 days before the end.
async fn perishable(tx: &mut Transaction, name: &str, barcode: &str) -> i64 {
    create(
        tx,
        "product.product",
        RawVals::new()
            .set_cell("name", Cell::Str(name.into()))
            .set_cell("barcode", Cell::Str(barcode.into()))
            .set_cell("type", Cell::Str("consu".into()))
            .set_cell("is_storable", Cell::Bool(true))
            .set_cell("tracking", Cell::Str("lot".into()))
            .set_cell("use_expiration_date", Cell::Bool(true))
            .set_cell("expiration_time", Cell::Int(365))
            .set_cell("removal_time", Cell::Int(30))
            .set_cell("alert_time", Cell::Int(60)),
    )
    .await
    .int()
    .unwrap()
}

async fn lot(tx: &mut Transaction, product: i64, name: &str) -> Records {
    let found = tx
        .env()
        .records("stock.lot")
        .unwrap()
        .search(
            tx,
            &(erp_sdk::Domain::field("product_id").unwrap().eq(product)
                & erp_sdk::Domain::field("name").unwrap().eq(name)),
        )
        .await
        .unwrap();
    assert_eq!(found.len(), 1, "{name}");
    found
}

/// The expiration, removal and alert date of a lot.
async fn dates(tx: &mut Transaction, lot: &Records) -> [Option<DateTime>; 3] {
    let mut read = [None; 3];
    for (slot, field) in read
        .iter_mut()
        .zip(["expiration_date", "removal_date", "alert_date"])
    {
        *slot = match lot.cell(tx, field).await.unwrap() {
            Cell::DateTime(date) => Some(date),
            _ => None,
        };
    }
    read
}

fn before(date: DateTime, days: i64) -> Option<DateTime> {
    Some(DateTime::from_micros(date.micros() - days * 86_400_000_000))
}

/// The receipt line of the whole quantity takes a lot name and an expiration date by hand.
async fn enter_lot(tx: &mut Transaction, receipt: &Records, name: &str, date: Option<DateTime>) {
    let lines = receipt
        .related(tx, "move_ids")
        .await
        .unwrap()
        .related(tx, "move_line_ids")
        .await
        .unwrap();
    let mut vals = RawVals::new().set_cell("lot_name", Cell::Str(name.into()));
    if let Some(date) = date {
        vals = vals.set_cell("expiration_date", Cell::DateTime(date));
    }
    lines.write(tx, vals).await.unwrap();
}

async fn validate(tx: &mut Transaction, transfer: &Records) {
    transfer
        .call::<(), ()>(tx, "button_validate", ())
        .await
        .unwrap();
    tx.commit().await.unwrap();
    assert_eq!(state(tx, transfer, "state").await, "done");
}

#[test]
fn an_arriving_lot_takes_the_expiration_date_on_the_goods() {
    common::run(|| async {
        let (db, bootstrap) = installed(&["product_expiry", "stock_barcode"], false).await;
        let mut setup = erp_testkit::begin_audited_fixture(&bootstrap, SUPERUSER_ID)
            .await
            .unwrap();
        let company = xid(&mut setup, "base", "main_company").await;
        let user = warehouse_user(&mut setup, company).await;
        let manager = UserId::new(ensure_admin(&mut setup, company).await).unwrap();
        enable(&mut setup, "group_production_lot").await;
        let yoghurt = perishable(&mut setup, "Yoghurt", "8991234567891").await;
        setup.commit().await.unwrap();
        let orm = policy_orm(&db, &bootstrap).await;
        let mut tx = orm.begin(user).await.unwrap();
        for (model, view) in [
            ("stock.lot", "form"),
            ("stock.move.line", "form"),
            ("stock.barcode.session", "form"),
            ("stock.barcode.scan.line", "form"),
            ("stock.barcode.scan.line", "list"),
        ] {
            let env = tx.env();
            erp_addon_web::metadata_test_support::test_get_views(
                &env,
                &mut tx,
                model,
                vec![Value::list([Value::False, Value::str(view)])],
                32 * 1024 * 1024,
            )
            .await
            .unwrap();
        }

        // Typed on the receipt line.
        let printed = days_ahead(170);
        let receipt = confirmed_receipt(&mut tx, company, yoghurt, 24).await;
        enter_lot(&mut tx, &receipt, "LOT-A", Some(printed)).await;
        validate(&mut tx, &receipt).await;
        let first = lot(&mut tx, yoghurt, "LOT-A").await;
        assert_eq!(
            dates(&mut tx, &first).await,
            [Some(printed), before(printed, 30), before(printed, 60)]
        );
        assert_eq!(on_hand(&mut tx, yoghurt).await, Decimal::from(24));

        // The form proposes the date of a known lot and the shelf life of a new one, and leaves a
        // typed date alone.
        let model = tx.env().records("stock.move.line").unwrap();
        let typed = days_ahead(90);
        for (name, entered, expected) in [
            ("LOT-A", None, Some(printed)),
            ("LOT-N", None, None),
            ("LOT-N", Some(typed), Some(typed)),
        ] {
            let mut values = erp_sdk::ValueMap::from([
                ("product_id".into(), Value::Int(yoghurt)),
                ("lot_name".into(), Value::str(name)),
            ]);
            if let Some(date) = entered {
                values.insert("expiration_date".into(), Value::DateTime(date));
            }
            let answer = model
                .onchange(
                    &mut tx,
                    values,
                    vec!["lot_name".into()],
                    erp_orm::Spec::new()
                        .field("product_id")
                        .field("lot_name")
                        .field("expiration_date"),
                )
                .await
                .unwrap();
            let proposed = answer
                .dict()
                .unwrap()
                .get("value")
                .unwrap()
                .dict()
                .unwrap()
                .get("expiration_date")
                .ok();
            match (entered, expected) {
                (Some(_), _) => assert_eq!(proposed, None, "{name}"),
                (None, Some(date)) => assert_eq!(proposed, Some(Value::DateTime(date)), "{name}"),
                (None, None) => {
                    let Some(Value::DateTime(date)) = proposed else {
                        panic!("a new lot needs a proposal")
                    };
                    assert_eq!(date.date(), days_ahead(365).date());
                }
            }
        }

        // Two lines of one new lot must agree, and a known lot keeps its own date.
        let split = confirmed_receipt_of(&mut tx, company, yoghurt, &[6, 4]).await;
        let moves = split.related(&mut tx, "move_ids").await.unwrap();
        let lines = moves.related(&mut tx, "move_line_ids").await.unwrap();
        lines
            .write(
                &mut tx,
                RawVals::new().set_cell("lot_name", Cell::Str("LOT-B".into())),
            )
            .await
            .unwrap();
        let second = lines.env().records("stock.move.line").unwrap();
        let second = second.browse([*lines.ids().last().unwrap()]).unwrap();
        second
            .write(
                &mut tx,
                RawVals::new()
                    .set_cell("lot_name", Cell::Str("LOT-A".into()))
                    .set_cell("expiration_date", Cell::DateTime(days_ahead(200))),
            )
            .await
            .unwrap();
        tx.commit().await.unwrap();
        assert!(
            refusal(&mut tx, &split, "button_validate")
                .await
                .contains("Lot LOT-A of Yoghurt expires on")
        );
        second
            .write(
                &mut tx,
                RawVals::new().set_cell("lot_name", Cell::Str("LOT-B".into())),
            )
            .await
            .unwrap();
        validate(&mut tx, &split).await;
        let shared = lot(&mut tx, yoghurt, "LOT-B").await;
        assert_eq!(
            dates(&mut tx, &shared).await[0].map(DateTime::date),
            Some(days_ahead(200).date())
        );

        // Read from the label, on a receipt and in a count of goods that no lot is known for.
        let day = days_ahead(120).date();
        let label = |lot: &str, day: Date, quantity: i64| {
            let (year, month, date) = day.ymd();
            format!(
                "(01)08991234567891(17){:02}{month:02}{date:02}(10){lot}(30){quantity}",
                year % 100
            )
        };
        let scanned = confirmed_receipt(&mut tx, company, yoghurt, 12).await;
        let session = scan_session(&mut tx, company, &scanned).await;
        scan_stock(&mut tx, &session, &label("LOT-C", day, 8))
            .await
            .unwrap();
        let other = label("LOT-C", days_ahead(121).date(), 4);
        let error = tx
            .savepoint(async |tx| scan_stock(tx, &session, &other).await)
            .await
            .unwrap_err();
        assert!(error.message().contains("Check the lot number"));
        scan_stock(&mut tx, &session, &label("LOT-C", day, 4))
            .await
            .unwrap();
        tx.commit().await.unwrap();
        session
            .call::<(), Value>(&mut tx, "action_validate_session", ())
            .await
            .unwrap();
        tx.commit().await.unwrap();
        assert_eq!(state(&mut tx, &scanned, "state").await, "done");
        let received = lot(&mut tx, yoghurt, "LOT-C").await;
        let end = dates(&mut tx, &received).await[0].unwrap();
        assert_eq!((end.date(), end.time()), (day, (23, 59, 59, 0)));

        let mut manager = orm.begin(manager).await.unwrap();
        let bin: i64 = manager
            .query(
                "SELECT lot_stock_id FROM stock_warehouse WHERE company_id=$1 ORDER BY id LIMIT 1",
                &[&company],
            )
            .await
            .unwrap()[0]
            .get(0);
        let count = create(
            &mut manager,
            "stock.barcode.session",
            RawVals::new()
                .set_cell("mode", Cell::Str("inventory".into()))
                .set_cell("company_id", Cell::Id(company))
                .set_cell("location_id", Cell::Id(bin)),
        )
        .await;
        scan_stock(&mut manager, &count, &label("LOT-D", day, 3))
            .await
            .unwrap();
        let other = label("LOT-D", days_ahead(121).date(), 1);
        assert!(
            manager
                .savepoint(async |tx| scan_stock(tx, &count, &other).await)
                .await
                .is_err()
        );
        count
            .call::<(), Value>(&mut manager, "action_validate_session", ())
            .await
            .unwrap();
        let counted = lot(&mut manager, yoghurt, "LOT-D").await;
        assert_eq!(dates(&mut manager, &counted).await[0], Some(end));
        manager.commit().await.unwrap();
    });
}

#[test]
fn a_corrected_expiration_date_moves_the_other_dates() {
    common::run(|| async {
        let (db, bootstrap) = installed(&["product_expiry"], false).await;
        let mut setup = erp_testkit::begin_audited_fixture(&bootstrap, SUPERUSER_ID)
            .await
            .unwrap();
        let company = xid(&mut setup, "base", "main_company").await;
        let user = warehouse_user(&mut setup, company).await;
        enable(&mut setup, "group_production_lot").await;
        let cheese = perishable(&mut setup, "Cheese", "8991234567907").await;
        setup.commit().await.unwrap();
        let orm = policy_orm(&db, &bootstrap).await;
        let mut tx = orm.begin(user).await.unwrap();
        let wheel = create(
            &mut tx,
            "stock.lot",
            RawVals::new()
                .set_cell("name", Cell::Str("LOT-A".into()))
                .set_cell("product_id", Cell::Id(cheese))
                .set_cell("company_id", Cell::Id(company)),
        )
        .await;
        assert_eq!(
            dates(&mut tx, &wheel).await[0].map(DateTime::date),
            Some(days_ahead(365).date())
        );
        let printed = days_ahead(180);
        let expire = |date: Cell| RawVals::new().set_cell("expiration_date", date);
        wheel
            .write(&mut tx, expire(Cell::DateTime(printed)))
            .await
            .unwrap();
        assert_eq!(
            dates(&mut tx, &wheel).await,
            [Some(printed), before(printed, 30), before(printed, 60)]
        );

        // A date that is given stays, and so does a hand-set date when nothing changes.
        let early = days_ahead(100);
        wheel
            .write(
                &mut tx,
                expire(Cell::DateTime(days_ahead(190)))
                    .set_cell("removal_date", Cell::DateTime(early)),
            )
            .await
            .unwrap();
        let [last, removal, alert] = dates(&mut tx, &wheel).await;
        assert_eq!((removal, alert), (Some(early), before(last.unwrap(), 60)));
        wheel
            .write(&mut tx, expire(Cell::DateTime(last.unwrap())))
            .await
            .unwrap();
        assert_eq!(dates(&mut tx, &wheel).await[1], Some(early));

        let answer = tx
            .env()
            .records("stock.lot")
            .unwrap()
            .onchange(
                &mut tx,
                erp_sdk::ValueMap::from([
                    ("product_id".into(), Value::Int(cheese)),
                    ("expiration_date".into(), Value::DateTime(printed)),
                ]),
                vec!["expiration_date".into()],
                erp_orm::Spec::new()
                    .field("product_id")
                    .field("expiration_date")
                    .field("removal_date"),
            )
            .await
            .unwrap();
        assert_eq!(
            answer
                .dict()
                .unwrap()
                .get("value")
                .unwrap()
                .dict()
                .unwrap()
                .get("removal_date")
                .ok(),
            before(printed, 30).map(Value::DateTime)
        );
        wheel.write(&mut tx, expire(Cell::Null)).await.unwrap();
        assert_eq!(dates(&mut tx, &wheel).await, [None; 3]);
        tx.commit().await.unwrap();
    });
}

/// An internal location of the warehouse beside its stock.
async fn dock(setup: &mut Transaction, company: i64) -> i64 {
    enable(setup, "group_stock_multi_locations").await;
    let root: i64 = setup
        .query(
            "SELECT view_location_id FROM stock_warehouse WHERE company_id=$1 ORDER BY id LIMIT 1",
            &[&company],
        )
        .await
        .unwrap()[0]
        .get(0);
    create(
        setup,
        "stock.location",
        RawVals::new()
            .set_cell("name", Cell::Str("Dock".into()))
            .set_cell("usage", Cell::Str("internal".into()))
            .set_cell("location_id", Cell::Id(root))
            .set_cell("company_id", Cell::Id(company)),
    )
    .await
    .int()
    .unwrap()
}

/// A confirmed transfer of the operation type and destination, reserved from the warehouse stock.
async fn reserved_transfer(
    tx: &mut Transaction,
    company: i64,
    product: i64,
    quantity: i64,
    kind: &str,
    destination: i64,
    next: Option<&Records>,
) -> Records {
    let row = tx
        .query(
            "SELECT w.lot_stock_id, t.id FROM stock_warehouse w \
             JOIN stock_picking_type t ON t.warehouse_id=w.id AND t.code=$2 \
             WHERE w.company_id=$1 ORDER BY w.id, t.id LIMIT 1",
            &[&company, &kind],
        )
        .await
        .unwrap()
        .remove(0);
    let route = RawVals::new()
        .set_cell("company_id", Cell::Id(company))
        .set_cell("location_id", Cell::Id(row.get(0)))
        .set_cell("location_dest_id", Cell::Id(destination));
    let transfer = create(
        tx,
        "stock.picking",
        route
            .clone()
            .set_cell("picking_type_id", Cell::Id(row.get(1))),
    )
    .await;
    let mut vals = route
        .set_cell("picking_id", Cell::Id(transfer.int().unwrap()))
        .set_cell("product_id", Cell::Id(product))
        .set_cell("product_uom_qty", Cell::Decimal(quantity.into()));
    if let Some(next) = next {
        vals = vals.set_commands(
            "move_dest_ids",
            [erp_orm::Command::link(
                erp_fields::RecId::from_real(
                    next.related(tx, "move_ids").await.unwrap().int().unwrap(),
                )
                .unwrap(),
            )],
        );
    }
    create(tx, "stock.move", vals).await;
    for method in ["action_confirm", "action_assign"] {
        transfer.call::<(), ()>(tx, method, ()).await.unwrap();
    }
    tx.commit().await.unwrap();
    transfer
}

#[test]
fn an_expired_lot_stays_in_the_warehouse() {
    common::run(|| async {
        let (db, bootstrap) = installed(&["product_expiry"], false).await;
        let mut setup = erp_testkit::begin_audited_fixture(&bootstrap, SUPERUSER_ID)
            .await
            .unwrap();
        let company = xid(&mut setup, "base", "main_company").await;
        let user = warehouse_user(&mut setup, company).await;
        enable(&mut setup, "group_production_lot").await;
        let milk = perishable(&mut setup, "Milk", "8991234567891").await;
        let bin: i64 = setup
            .query(
                "SELECT lot_stock_id FROM stock_warehouse WHERE company_id=$1 ORDER BY id LIMIT 1",
                &[&company],
            )
            .await
            .unwrap()[0]
            .get(0);
        let fefo = xid(&mut setup, "product_expiry", "removal_fefo").await;
        setup
            .env()
            .records("stock.location")
            .unwrap()
            .browse([bin])
            .unwrap()
            .write(
                &mut setup,
                RawVals::new().set_cell("removal_strategy_id", Cell::Id(fefo)),
            )
            .await
            .unwrap();
        let customers = xid(&mut setup, "stock", "stock_location_customers").await;
        let dock = dock(&mut setup, company).await;
        setup.commit().await.unwrap();
        let orm = policy_orm(&db, &bootstrap).await;
        let mut tx = orm.begin(user).await.unwrap();
        for (name, days) in [("LOT-A", 20), ("LOT-B", 180), ("LOT-C", 270)] {
            let receipt = confirmed_receipt(&mut tx, company, milk, 50).await;
            enter_lot(&mut tx, &receipt, name, Some(days_ahead(days))).await;
            validate(&mut tx, &receipt).await;
        }
        let lots = |rows: Vec<(Decimal, Option<String>, bool)>| -> Vec<(i64, String)> {
            let mut lots: Vec<_> = rows
                .into_iter()
                .map(|(quantity, name, _)| {
                    (i64::try_from(quantity).unwrap(), name.unwrap_or_default())
                })
                .collect();
            lots.sort();
            lots
        };

        // The correction puts LOT-C first for removal; LOT-A then expires.
        let last = lot(&mut tx, milk, "LOT-C").await;
        let expire = |days: i64| {
            RawVals::new().set_cell("expiration_date", Cell::DateTime(days_ahead(days)))
        };
        last.write(&mut tx, expire(150)).await.unwrap();
        let old = lot(&mut tx, milk, "LOT-A").await;
        old.write(&mut tx, expire(-1)).await.unwrap();
        tx.commit().await.unwrap();
        let delivery =
            reserved_transfer(&mut tx, company, milk, 60, "outgoing", customers, None).await;
        assert_eq!(
            lots(open_lines(&mut tx, &delivery).await),
            [(10, "LOT-B".to_owned()), (50, "LOT-C".to_owned())]
        );

        // The step before the delivery leaves the expired lot too; other transfers may take it.
        let picked =
            reserved_transfer(&mut tx, company, milk, 5, "internal", dock, Some(&delivery)).await;
        assert_eq!(
            lots(open_lines(&mut tx, &picked).await),
            [(5, "LOT-B".to_owned())]
        );
        let away = reserved_transfer(&mut tx, company, milk, 20, "internal", dock, None).await;
        assert_eq!(
            lots(open_lines(&mut tx, &away).await),
            [(20, "LOT-A".to_owned())]
        );
        validate(&mut tx, &away).await;

        // Chosen by hand, the expired lot is refused by name and nothing moves.
        let urgent =
            reserved_transfer(&mut tx, company, milk, 5, "outgoing", customers, None).await;
        urgent
            .related(&mut tx, "move_ids")
            .await
            .unwrap()
            .related(&mut tx, "move_line_ids")
            .await
            .unwrap()
            .write(
                &mut tx,
                RawVals::new().set_cell("lot_id", Cell::Id(old.int().unwrap())),
            )
            .await
            .unwrap();
        tx.commit().await.unwrap();
        assert!(
            refusal(&mut tx, &urgent, "button_validate")
                .await
                .contains("Lot LOT-A of Milk expired on")
        );
        assert_ne!(state(&mut tx, &urgent, "state").await, "done");
        assert_eq!(on_hand(&mut tx, milk).await, Decimal::from(150));
    });
}

async fn cancel_scans(tx: &mut Transaction, session: &Records) {
    session
        .call::<(), ()>(tx, "action_cancel_session", ())
        .await
        .unwrap();
    tx.commit().await.unwrap();
    assert_eq!(state(tx, session, "state").await, "cancel");
}

#[test]
fn a_cancelled_scan_session_gives_the_transfer_back() {
    common::run(|| async {
        let (db, bootstrap) = installed(&["stock_barcode"], false).await;
        let mut setup = erp_testkit::begin_audited_fixture(&bootstrap, SUPERUSER_ID)
            .await
            .unwrap();
        let company = xid(&mut setup, "base", "main_company").await;
        let user = warehouse_user(&mut setup, company).await;
        enable(&mut setup, "group_tracking_lot").await;
        let bolt = product(&mut setup, "Bolt", "8991234567891").await;
        let nut = product(&mut setup, "Nut", "8991234567907").await;
        let washer = product(&mut setup, "Washer", "8991234567914").await;
        let customers = xid(&mut setup, "stock", "stock_location_customers").await;
        let dock = dock(&mut setup, company).await;
        let bin: i64 = setup
            .query(
                "SELECT lot_stock_id FROM stock_warehouse WHERE company_id=$1 ORDER BY id LIMIT 1",
                &[&company],
            )
            .await
            .unwrap()[0]
            .get(0);
        let pallet = create(
            &mut setup,
            "stock.package",
            RawVals::new().set_cell("name", Cell::Str("PAL-1".into())),
        )
        .await
        .int()
        .unwrap();
        apply_quant_changes(
            &mut setup,
            &[
                QuantChange::new(QuantKey::new(company, bolt, bin), 20.into(), Decimal::ZERO),
                QuantChange::new(QuantKey::new(company, washer, bin), 5.into(), Decimal::ZERO),
                QuantChange::new(
                    QuantKey::new(company, nut, bin).package_id(Some(pallet)),
                    8.into(),
                    Decimal::ZERO,
                ),
            ],
        )
        .await
        .unwrap();
        setup.commit().await.unwrap();
        let orm = policy_orm(&db, &bootstrap).await;
        let mut tx = orm.begin(user).await.unwrap();
        let bolts = |quantity: i64| format!("(01)08991234567891(30){quantity}");
        let line = |quantity: i64, picked: bool| (Decimal::from(quantity), None, picked);

        // Four of ten scanned from the wrong pallet: the ten reserved pieces come back.
        let delivery =
            reserved_transfer(&mut tx, company, bolt, 10, "outgoing", customers, None).await;
        assert_eq!(open_lines(&mut tx, &delivery).await, [line(10, false)]);
        let wrong = scan_session(&mut tx, company, &delivery).await;
        for quantity in [3, 1] {
            scan_stock(&mut tx, &wrong, &bolts(quantity)).await.unwrap();
        }
        assert_eq!(open_lines(&mut tx, &delivery).await, [line(4, true)]);
        // A product that is not on the transfer is added by the scan.
        scan_stock(&mut tx, &wrong, "8991234567914").await.unwrap();
        assert_eq!(open_lines(&mut tx, &delivery).await.len(), 2);
        cancel_scans(&mut tx, &wrong).await;
        assert_eq!(open_lines(&mut tx, &delivery).await, [line(10, false)]);
        assert_eq!(
            delivery.related(&mut tx, "move_ids").await.unwrap().len(),
            1
        );
        assert_eq!(state(&mut tx, &delivery, "state").await, "assigned");
        assert_eq!(
            state(&mut tx, &wrong, "last_message").await,
            "Session cancelled. Its quantities were taken off the transfer."
        );
        assert!(
            refusal(&mut tx, &wrong, "action_cancel_session")
                .await
                .contains("Only open")
        );

        // Another session keeps its own scans.
        let first = scan_session(&mut tx, company, &delivery).await;
        let second = scan_session(&mut tx, company, &delivery).await;
        scan_stock(&mut tx, &first, &bolts(4)).await.unwrap();
        scan_stock(&mut tx, &second, &bolts(3)).await.unwrap();
        cancel_scans(&mut tx, &first).await;
        assert_eq!(open_lines(&mut tx, &delivery).await, [line(3, true)]);
        scan_stock(&mut tx, &second, &bolts(7)).await.unwrap();
        tx.commit().await.unwrap();
        second
            .call::<(), Value>(&mut tx, "action_validate_session", ())
            .await
            .unwrap();
        tx.commit().await.unwrap();
        assert_eq!(state(&mut tx, &delivery, "state").await, "done");
        assert_eq!(on_hand(&mut tx, bolt).await, Decimal::from(10));

        // What another delivery has reserved meanwhile stays with it.
        let slow = reserved_transfer(&mut tx, company, bolt, 10, "outgoing", customers, None).await;
        let session = scan_session(&mut tx, company, &slow).await;
        scan_stock(&mut tx, &session, &bolts(4)).await.unwrap();
        tx.commit().await.unwrap();
        let quick = reserved_transfer(&mut tx, company, bolt, 6, "outgoing", customers, None).await;
        cancel_scans(&mut tx, &session).await;
        assert_eq!(open_lines(&mut tx, &slow).await, [line(4, false)]);
        assert_eq!(open_lines(&mut tx, &quick).await, [line(6, false)]);

        // A receipt expects its full quantity again.
        let receipt = confirmed_receipt(&mut tx, company, bolt, 12).await;
        let session = scan_session(&mut tx, company, &receipt).await;
        scan_stock(&mut tx, &session, &bolts(5)).await.unwrap();
        assert_eq!(open_lines(&mut tx, &receipt).await, [line(5, true)]);
        cancel_scans(&mut tx, &session).await;
        assert_eq!(open_lines(&mut tx, &receipt).await, [line(12, false)]);

        // A whole pallet leaves the transfer again with the product that it had added.
        let shift = reserved_transfer(&mut tx, company, bolt, 1, "internal", dock, None).await;
        let session = scan_session(&mut tx, company, &shift).await;
        scan_stock(&mut tx, &session, "PALLET:PAL-1").await.unwrap();
        assert!(open_lines(&mut tx, &shift).await.contains(&line(8, true)));
        cancel_scans(&mut tx, &session).await;
        assert!(!open_lines(&mut tx, &shift).await.contains(&line(8, true)));
        assert_eq!(shift.related(&mut tx, "move_ids").await.unwrap().len(), 1);
        assert_eq!(on_hand(&mut tx, nut).await, Decimal::from(8));
        tx.commit().await.unwrap();
    });
}

#[test]
fn a_validated_delivery_logs_its_customer_texts_and_never_calls_them_sent() {
    common::run(|| async {
        use erp_addon_base::ir_config_setting::{read_values, write_values};
        use erp_sdk::views::wire::{SettingsScope, WireId};
        let (db, bootstrap) = installed(&["stock_sms"], false).await;
        let mut setup = erp_testkit::begin_audited_fixture(&bootstrap, SUPERUSER_ID)
            .await
            .unwrap();
        let company = xid(&mut setup, "base", "main_company").await;
        let user = warehouse_user(&mut setup, company).await;
        let parcel = product(&mut setup, "Parcel", "PARCEL").await;
        let customers = xid(&mut setup, "stock", "stock_location_customers").await;
        let env = setup.env().with_company(company).unwrap();
        let scope = || SettingsScope::Company {
            company_id: WireId::try_from(u64::try_from(company).unwrap()).unwrap(),
        };
        let keys = [
            "stock.stock_move_email_validation",
            "stock.stock_text_confirmation",
        ];
        let current = read_values(&env, &mut setup, scope(), vec![keys[0].into()])
            .await
            .unwrap();
        let revision = erp_sdk::serde_json::json!(current)["revision"]
            .as_str()
            .unwrap()
            .to_owned();
        write_values(
            &env,
            &mut setup,
            scope(),
            revision,
            keys.map(|key| (key.into(), Value::Bool(true))).to_vec(),
        )
        .await
        .unwrap();
        let mut partners = Vec::new();
        for (name, contact) in [("Buyer", true), ("Walk-in", false)] {
            let mut vals = RawVals::new().set_cell("name", Cell::Str(name.into()));
            if contact {
                vals = vals
                    .set_cell("email", Cell::Str("buyer@example.com".into()))
                    .set_cell("phone", Cell::Str("+62 812 0000 0000".into()));
            }
            partners.push(create(&mut setup, "res.partner", vals).await.int().unwrap());
        }
        setup.commit().await.unwrap();
        let orm = policy_orm(&db, &bootstrap).await;
        let mut tx = orm.begin(user).await.unwrap();
        for view in ["list", "form"] {
            let env = tx.env();
            erp_addon_web::metadata_test_support::test_get_views(
                &env,
                &mut tx,
                "stock.delivery.notification",
                vec![Value::list([Value::False, Value::str(view)])],
                32 * 1024 * 1024,
            )
            .await
            .unwrap();
        }
        let receipt = confirmed_receipt(&mut tx, company, parcel, 10).await;
        validate(&mut tx, &receipt).await;
        for partner in partners {
            let delivery =
                reserved_transfer(&mut tx, company, parcel, 5, "outgoing", customers, None).await;
            delivery
                .write(
                    &mut tx,
                    RawVals::new().set_cell("partner_id", Cell::Id(partner)),
                )
                .await
                .unwrap();
            validate(&mut tx, &delivery).await;
        }
        let mut manager = orm.begin(SUPERUSER_ID).await.unwrap();
        let rows = |rows: Vec<erp_sdk::Row>| -> Vec<(String, String, String)> {
            rows.iter()
                .map(|row| (row.get(0), row.get(1), row.get(2)))
                .collect()
        };
        const LOG: &str =
            "SELECT channel, recipient, state FROM stock_delivery_notification ORDER BY id";
        let expected = [
            ("email", "buyer@example.com", "logged"),
            ("sms", "+62 812 0000 0000", "logged"),
            ("email", "(no contact address)", "skipped"),
            ("sms", "(no contact address)", "skipped"),
        ]
        .map(|(channel, to, state)| (channel.to_owned(), to.to_owned(), state.to_owned()));
        assert_eq!(rows(manager.query(LOG, &[]).await.unwrap()), expected);

        // The upgrade corrects the rows that an earlier version called sent.
        manager
            .execute(
                "UPDATE stock_delivery_notification SET state='sent' WHERE state='logged'",
                &[],
            )
            .await
            .unwrap();
        manager
            .execute(
                include_str!(
                    "../../../addons/stock_sms/migrations/1.3/post-logged-notifications.sql"
                ),
                &[],
            )
            .await
            .unwrap();
        assert_eq!(rows(manager.query(LOG, &[]).await.unwrap()), expected);
    });
}

#[test]
fn a_released_quality_hold_lets_the_output_and_the_order_go_on() {
    common::run(|| async {
        let (db, bootstrap) = installed(&["mrp_quality"], false).await;
        let mut setup = erp_testkit::begin_audited_fixture(&bootstrap, SUPERUSER_ID)
            .await
            .unwrap();
        let company = xid(&mut setup, "base", "main_company").await;
        let admin = ensure_admin(&mut setup, company).await;
        let manager = xid(&mut setup, "stock", "group_stock_manager").await;
        let user = setup
            .env()
            .records("res.users")
            .unwrap()
            .browse([admin])
            .unwrap();
        user.write(
            &mut setup,
            RawVals::new().set_commands(
                "group_ids",
                [erp_orm::Command::link(
                    erp_fields::RecId::from_real(manager).unwrap(),
                )],
            ),
        )
        .await
        .unwrap();
        enable(&mut setup, "group_production_lot").await;
        let wh = setup
            .query(
                "SELECT id,lot_stock_id FROM stock_warehouse WHERE company_id=$1 ORDER BY id LIMIT 1",
                &[&company],
            )
            .await
            .unwrap();
        let raw = product(&mut setup, "Plain fabric", "MRP-FABRIC").await;
        let good = product(&mut setup, "Dyed fabric", "MRP-DYED").await;
        setup
            .env()
            .records("product.product")
            .unwrap()
            .browse([good])
            .unwrap()
            .write(
                &mut setup,
                RawVals::new().set_cell("tracking", Cell::Str("lot".into())),
            )
            .await
            .unwrap();
        let lot = create(
            &mut setup,
            "stock.lot",
            RawVals::new()
                .set_cell("name", Cell::Str("Dye bath 7".into()))
                .set_cell("product_id", Cell::Id(good))
                .set_cell("company_id", Cell::Id(company)),
        )
        .await
        .int()
        .unwrap();
        // One inspection of the whole operation and one of every lot.
        for (title, each_lot) in [("Bath record", false), ("Shade", true)] {
            create(
                &mut setup,
                "quality.point",
                RawVals::new()
                    .set_cell("title", Cell::Str(title.into()))
                    .set_cell("company_id", Cell::Id(company))
                    .set_cell("product_id", Cell::Id(good))
                    .set_cell("inspection_scope", Cell::Str("production".into()))
                    .set_cell("mrp_each_lot", Cell::Bool(each_lot)),
            )
            .await;
        }
        let bin = QuantKey::new(company, raw, wh[0].get(1));
        apply_quant_changes(
            &mut setup,
            &[QuantChange::new(bin, 2.into(), Decimal::ZERO)],
        )
        .await
        .unwrap();
        setup.commit().await.unwrap();
        let orm = policy_orm(&db, &bootstrap).await;
        let mut tx = orm.begin(UserId::new(admin).unwrap()).await.unwrap();
        let bom = create(
            &mut tx,
            "mrp.bom",
            RawVals::new()
                .set_cell("name", Cell::Str("Dyed fabric".into()))
                .set_cell("company_id", Cell::Id(company))
                .set_cell("product_id", Cell::Id(good))
                .set_cell("revision", Cell::Str("1".into()))
                .set_cell(
                    "effective_from",
                    Cell::Date(erp_fields::Date::from_ymd(2024, 1, 1).unwrap()),
                ),
        )
        .await;
        let center = create(
            &mut tx,
            "mrp.workcenter",
            RawVals::new()
                .set_cell("name", Cell::Str("Dye house".into()))
                .set_cell("company_id", Cell::Id(company)),
        )
        .await;
        let operation = create(
            &mut tx,
            "mrp.routing.operation",
            RawVals::new()
                .set_cell("name", Cell::Str("Dye".into()))
                .set_cell("bom_id", Cell::Id(bom.int().unwrap()))
                .set_cell("workcenter_id", Cell::Id(center.int().unwrap())),
        )
        .await;
        for (product, role) in [(raw, "component"), (good, "primary")] {
            create(
                &mut tx,
                "mrp.bom.line",
                RawVals::new()
                    .set_cell("bom_id", Cell::Id(bom.int().unwrap()))
                    .set_cell("operation_id", Cell::Id(operation.int().unwrap()))
                    .set_cell("product_id", Cell::Id(product))
                    .set_cell("role", Cell::Str(role.into()))
                    .set_cell("quantity", Cell::Decimal(1.into()))
                    .set_cell("issue_method", Cell::Str("backflush".into())),
            )
            .await;
        }
        bom.call::<(), ()>(&mut tx, "action_publish", ())
            .await
            .unwrap();
        let order = create(
            &mut tx,
            "mrp.production",
            RawVals::new()
                .set_cell("bom_id", Cell::Id(bom.int().unwrap()))
                .set_cell("warehouse_id", Cell::Id(wh[0].get(0)))
                .set_cell("quantity", Cell::Decimal(2.into())),
        )
        .await;
        order
            .call::<(), ()>(&mut tx, "action_release", ())
            .await
            .unwrap();
        let work = order.related(&mut tx, "workorder_ids").await.unwrap();
        work.call::<(), ()>(&mut tx, "action_start", ())
            .await
            .unwrap();
        let output: i64 = tx
            .query(
                "SELECT id FROM mrp_material WHERE production_id=$1 AND role='primary'",
                &[&order.int().unwrap()],
            )
            .await
            .unwrap()[0]
            .get(0);
        let event = create(
            &mut tx,
            "mrp.event",
            RawVals::new()
                .set_cell("production_id", Cell::Id(order.int().unwrap()))
                .set_cell("material_id", Cell::Id(output))
                .set_cell("kind", Cell::Str("produce".into()))
                .set_cell("lot_id", Cell::Id(lot))
                .set_cell("quantity", Cell::Decimal(2.into())),
        )
        .await;
        event
            .call::<(), Value>(&mut tx, "action_prepare_inspection", ())
            .await
            .unwrap();
        let ids: Vec<i64> = tx
            .query(
                "SELECT id FROM quality_check WHERE mrp_production_id=$1 AND mrp_lot_template IS NOT TRUE ORDER BY id",
                &[&order.int().unwrap()],
            )
            .await
            .unwrap()
            .iter()
            .map(|row| row.get(0))
            .collect();
        assert_eq!(ids.len(), 2);
        let checks = tx
            .env()
            .records("quality.check")
            .unwrap()
            .browse(ids)
            .unwrap();
        for check in checks.iter() {
            check.call::<(), ()>(&mut tx, "do_fail", ()).await.unwrap();
        }
        for check in checks.iter() {
            let refused = refusal(&mut tx, &event, "action_post").await;
            assert!(refused.contains("quality hold"), "{refused}");
            check
                .write(
                    &mut tx,
                    RawVals::new()
                        .set_cell("release_note", Cell::Str("The customer accepts it".into())),
                )
                .await
                .unwrap();
            check
                .call::<(), ()>(&mut tx, "action_release_hold", ())
                .await
                .unwrap();
        }
        event
            .call::<(), ()>(&mut tx, "action_post", ())
            .await
            .unwrap();
        work.call::<(), ()>(&mut tx, "action_finish", ())
            .await
            .unwrap();
        order
            .call::<(), ()>(&mut tx, "action_close", ())
            .await
            .unwrap();
        assert_eq!(state(&mut tx, &order, "state").await, "closed");
        assert_eq!(on_hand(&mut tx, good).await, Decimal::from(2));
        for check in checks.iter() {
            assert_eq!(state(&mut tx, &check, "quality_state").await, "fail");
        }
    });
}
