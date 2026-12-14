// SPDX-License-Identifier: MIT OR Apache-2.0
//! Release inspection specifications, hold an output on a failed measurement, and scan it after
//! an independently recorded retest. The same event key must identify one physical stock move.
#![allow(
    clippy::unwrap_used,
    reason = "Disposable manufacturing acceptance fixtures"
)]
mod common;
use common::{ensure_admin, installed, policy_orm, xid};
use erp_addon_stock::{QuantChange, QuantKey, apply_quant_changes};
use erp_fields::{Cell, Decimal, Value};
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
fn a_vendor_operation_retains_one_service_po_and_requires_accepted_stock_before_finish() {
    common::run(|| async {
        let (db, bootstrap) = installed(&["mrp_subcontracting"], false).await;
        let mut setup = erp_testkit::begin_audited_fixture(&bootstrap, SUPERUSER_ID)
            .await
            .unwrap();
        let company = xid(&mut setup, "base", "main_company").await;
        let admin = ensure_admin(&mut setup, company).await;
        let internal = xid(&mut setup, "base", "group_user").await;
        let locations = xid(&mut setup, "stock", "group_stock_multi_locations").await;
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
                        erp_fields::RecId::from_real(locations).unwrap(),
                    )],
                ),
            )
            .await
            .unwrap();
        let wh=setup.query("SELECT id,view_location_id,lot_stock_id FROM stock_warehouse WHERE company_id=$1 ORDER BY id LIMIT 1",&[&company]).await.unwrap();
        let warehouse: i64 = wh[0].get(0);
        let root: i64 = wh[0].get(1);
        let stock: i64 = wh[0].get(2);
        let custody = create(
            &mut setup,
            "stock.location",
            RawVals::new()
                .set_cell("name", Cell::Str("Custody at coater".into()))
                .set_cell("usage", Cell::Str("internal".into()))
                .set_cell("location_id", Cell::Id(root))
                .set_cell("company_id", Cell::Id(company)),
        )
        .await
        .int()
        .unwrap();
        let raw = product(&mut setup, "Unfinished housing", "MRP-METAL").await;
        apply_quant_changes(
            &mut setup,
            &[QuantChange::new(
                QuantKey::new(company, raw, stock),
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
        let orm = policy_orm(&db, &bootstrap).await;
        let mut tx = orm.begin(UserId::new(admin).unwrap()).await.unwrap();
        let bom = create(
            &mut tx,
            "mrp.bom",
            RawVals::new()
                .set_cell("name", Cell::Str("Coat housing".into()))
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
                .set_cell("name", Cell::Str("External coating".into()))
                .set_cell("company_id", Cell::Id(company)),
        )
        .await;
        let op = create(
            &mut tx,
            "mrp.routing.operation",
            RawVals::new()
                .set_cell("name", Cell::Str("Coat".into()))
                .set_cell("bom_id", Cell::Id(bom.int().unwrap()))
                .set_cell("workcenter_id", Cell::Id(center.int().unwrap()))
                .set_cell("duration_minutes", Cell::Decimal(25.into()))
                .set_cell("mrp_service_id", Cell::Id(service))
                .set_cell("mrp_vendor_output_id", Cell::Id(good))
                .set_cell("mrp_vendor_id", Cell::Id(vendor))
                .set_cell("mrp_custody_id", Cell::Id(custody)),
        )
        .await;
        for (product, role) in [(raw, "component"), (good, "primary")] {
            create(
                &mut tx,
                "mrp.bom.line",
                RawVals::new()
                    .set_cell("bom_id", Cell::Id(bom.int().unwrap()))
                    .set_cell("operation_id", Cell::Id(op.int().unwrap()))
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
                .set_cell("quantity", Cell::Decimal(2.into())),
        )
        .await;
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
        drop(orm);
        drop(bootstrap);
        db.cleanup().await.unwrap();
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
