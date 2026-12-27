// SPDX-License-Identifier: MIT OR Apache-2.0
//! What a replenishment rule proposes, and what Order Once makes of it without purchasing.
use super::*;
use erp_orm::Records;
use erp_sdk::Value;

/// Stock location, input location and vendor location of the company's first warehouse.
async fn places(tx: &mut Transaction, company: i64) -> (i64, i64, i64, i64) {
    let vendor = xmlid(tx, "stock", "stock_location_suppliers").await;
    let row = &tx
        .query(
            "SELECT id, lot_stock_id, wh_input_stock_loc_id FROM stock_warehouse
             WHERE company_id=$1 ORDER BY id LIMIT 1",
            &[&company],
        )
        .await
        .unwrap()[0];
    (row.get(0), row.get(1), row.get(2), vendor)
}

/// A goods product kept in `unit` with a rule for the warehouse's stock location.
pub(super) async fn rule(
    tx: &mut Transaction,
    company: i64,
    unit: i64,
    min: &str,
    max: &str,
) -> Records {
    let (warehouse, stock, ..) = places(tx, company).await;
    let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let item = create(
        tx,
        company,
        "product.product",
        RawVals::new()
            .set_cell("name", text(&format!("Replenished {n}")))
            .set_cell("is_storable", Cell::Bool(true))
            .set_cell("uom_id", Cell::Id(unit)),
    )
    .await;
    let point = create(
        tx,
        company,
        "stock.warehouse.orderpoint",
        RawVals::new()
            .set_cell("company_id", Cell::Id(company))
            .set_cell("warehouse_id", Cell::Id(warehouse))
            .set_cell("location_id", Cell::Id(stock))
            .set_cell("product_id", Cell::Id(item))
            .set_cell("product_min_qty", Cell::Decimal(dec(min)))
            .set_cell("product_max_qty", Cell::Decimal(dec(max))),
    )
    .await;
    tx.env()
        .with_company(company)
        .unwrap()
        .records("stock.warehouse.orderpoint")
        .unwrap()
        .browse([point])
        .unwrap()
}

async fn quantity(tx: &mut Transaction, point: &Records, field: &str) -> Decimal {
    let Cell::Decimal(value) = point.cell(tx, field).await.unwrap() else {
        panic!("{field} is not a quantity")
    };
    value.normalize()
}

/// Press Order Once and return the first transfer.
async fn order_once(tx: &mut Transaction, point: &Records) -> i64 {
    let action: Value = point.call(tx, "action_replenish", ()).await.unwrap();
    let Value::Map(action) = action else {
        panic!("expected the transfer to open")
    };
    let Some(Value::Int(picking)) = action.get("res_id") else {
        panic!("expected a transfer: {action:?}")
    };
    *picking
}

#[test]
fn a_rule_rounds_to_its_multiple_and_receives_in_the_warehouse_steps() {
    run(async {
        let (_db, orm) = installed().await;
        let mut tx = orm.begin(SUPERUSER_ID).await.unwrap();
        let main = xmlid(&mut tx, "base", "main_company").await;
        let piece = xmlid(&mut tx, "uom", "product_uom_unit").await;
        let kilo = xmlid(&mut tx, "uom", "product_uom_kgm").await;
        let pack = async |tx: &mut Transaction, name: &str, count: i64, of: i64| -> i64 {
            create(
                tx,
                main,
                "uom.uom",
                RawVals::new()
                    .set_cell("name", text(name))
                    .set_cell("relative_factor", Cell::Decimal(count.into()))
                    .set_cell("relative_uom_id", Cell::Id(of)),
            )
            .await
        };
        let boxed = pack(&mut tx, "Box of 12", 12, piece).await;
        let pallet = pack(&mut tx, "Pallet of 10 boxes", 10, boxed).await;

        // The multiple is a number of the product's own units, whatever its parent unit is.
        for (unit, multiple, max, expected) in [
            (kilo, kilo, "40", "40"),
            (boxed, boxed, "5", "5"),
            (piece, pallet, "100", "120"),
            (piece, boxed, "30", "36"),
            (boxed, piece, "5.03", "5.08"),
        ] {
            let point = rule(&mut tx, main, unit, "1", max).await;
            point
                .write(
                    &mut tx,
                    RawVals::new().set_cell("replenishment_uom_id", Cell::Id(multiple)),
                )
                .await
                .unwrap();
            assert_eq!(
                quantity(&mut tx, &point, "qty_to_order").await,
                dec(expected),
                "{max} of unit {unit} in multiples of {multiple}"
            );
        }
        let pieces = rule(&mut tx, main, piece, "20", "100").await;
        let mixed = tx
            .savepoint(async |tx| {
                pieces
                    .write(
                        tx,
                        RawVals::new().set_cell("replenishment_uom_id", Cell::Id(kilo)),
                    )
                    .await?;
                tx.flush().await
            })
            .await
            .unwrap_err();
        assert_eq!(mixed.kind(), erp_sdk::ErrorKind::Validation, "{mixed}");
        assert!(mixed.message().contains("multiple"), "{mixed}");

        // One step: a single receipt into stock.
        let (warehouse, stock, input, vendor) = places(&mut tx, main).await;
        let picking = order_once(&mut tx, &pieces).await;
        let row = &tx
            .query(
                "SELECT p.location_id, p.location_dest_id, m.product_uom_qty,
                        (SELECT count(*) FROM stock_warehouse_transfer_stage WHERE root_id=p.id)
                 FROM stock_picking p JOIN stock_move m ON m.picking_id=p.id WHERE p.id=$1",
                &[&picking],
            )
            .await
            .unwrap()[0];
        assert_eq!((row.get(0), row.get(1)), (vendor, stock));
        assert_eq!(row.get::<_, Decimal>(2), dec("100"));
        assert_eq!(row.get::<_, i64>(3), 0);

        // Three steps: the goods arrive at the input and pass quality control on their way.
        tx.env()
            .with_company(main)
            .unwrap()
            .records("stock.warehouse")
            .unwrap()
            .browse([warehouse])
            .unwrap()
            .write(
                &mut tx,
                RawVals::new().set_cell("reception_steps", text("three_steps")),
            )
            .await
            .unwrap();
        let checked = rule(&mut tx, main, piece, "20", "100").await;
        let picking = order_once(&mut tx, &checked).await;
        let steps: Vec<(i64, i64, Decimal, String)> = tx
            .query(
                "SELECT p.location_id, p.location_dest_id, m.product_uom_qty, m.state
                 FROM stock_warehouse_transfer_stage s JOIN stock_picking p ON p.id=s.picking_id
                 JOIN stock_move m ON m.picking_id=p.id WHERE s.root_id=$1 ORDER BY s.step",
                &[&picking],
            )
            .await
            .unwrap()
            .iter()
            .map(|row| (row.get(0), row.get(1), row.get(2), row.get(3)))
            .collect();
        assert_eq!(steps.len(), 3, "{steps:?}");
        assert_eq!((steps[0].0, steps[0].1), (vendor, input));
        assert_eq!(steps[1].0, input);
        assert_eq!((steps[2].0, steps[2].1), (steps[1].1, stock));
        for (step, state) in steps.iter().zip(["assigned", "waiting", "waiting"]) {
            assert_eq!((step.2, step.3.as_str()), (dec("100"), state));
        }

        // Either way the ordered goods are on their way, so a second click orders nothing.
        for point in [&pieces, &checked] {
            tx.invalidate_records(point, None).await.unwrap();
            assert_eq!(
                quantity(&mut tx, point, "qty_forecast").await,
                dec("100").normalize()
            );
            let again = point
                .call::<(), Value>(&mut tx, "action_replenish", ())
                .await
                .unwrap_err();
            assert!(again.message().contains("Nothing to replenish"), "{again}");
        }
        tx.rollback().await.unwrap();
    });
}

#[test]
fn order_once_pulls_real_stock_from_the_warehouse_named_by_the_rule() {
    run(async {
        let (_db, orm) = installed().await;
        let mut tx = erp_testkit::begin_audited_fixture(&orm, SUPERUSER_ID)
            .await
            .unwrap();
        let main = xmlid(&mut tx, "base", "main_company").await;
        ensure_admin(&mut tx, main).await;
        let env = tx.env().with_company(main).unwrap();
        for group in [
            "stock.group_stock_multi_locations",
            "stock.group_stock_adv_location",
        ] {
            erp_addon_base::ir_config_setting::toggle_group(&env, &mut tx, group, true)
                .await
                .unwrap();
        }
        let piece = xmlid(&mut tx, "uom", "product_uom_unit").await;
        let (_, stock, _, vendor) = places(&mut tx, main).await;
        let supplier = create(
            &mut tx,
            main,
            "stock.warehouse",
            RawVals::new()
                .set_cell("name", text("Supply warehouse"))
                .set_cell("code", text("SUP"))
                .set_cell("company_id", Cell::Id(main)),
        )
        .await;
        // Quality control and put-away also have code "internal" but are inactive here.
        let supply = &tx
            .query(
                "SELECT lot_stock_id, int_type_id, in_type_id FROM stock_warehouse WHERE id=$1",
                &[&supplier],
            )
            .await
            .unwrap()[0];
        let source: i64 = supply.get(0);
        let operation: i64 = supply.get(1);
        let receipt: i64 = supply.get(2);
        let route = create(
            &mut tx,
            main,
            "stock.route",
            RawVals::new()
                .set_cell("name", text("Supply from SUP"))
                .set_cell("company_id", Cell::Id(main)),
        )
        .await;
        let point = rule(&mut tx, main, piece, "20", "100").await;
        point
            .write(
                &mut tx,
                RawVals::new().set_cell("route_id", Cell::Id(route)),
            )
            .await
            .unwrap();
        let Cell::Id(product) = point.cell(&mut tx, "product_id").await.unwrap() else {
            panic!("missing product")
        };
        let point_id = point.int().unwrap();
        let refused = point
            .call::<(), Value>(&mut tx, "action_replenish", ())
            .await
            .unwrap_err();
        assert!(refused.message().contains("Supply from SUP"), "{refused}");
        let rule_id = create(
            &mut tx,
            main,
            "stock.rule",
            RawVals::new()
                .set_cell("name", text("Supply from warehouse"))
                .set_cell("company_id", Cell::Id(main))
                .set_cell("route_id", Cell::Id(route))
                .set_cell("action", text("pull"))
                .set_cell("location_src_id", Cell::Id(source))
                .set_cell("location_dest_id", Cell::Id(stock))
                .set_cell("picking_type_id", Cell::Id(operation)),
        )
        .await;
        tx.commit().await.unwrap();
        done_move(
            &orm,
            &(main, receipt),
            product,
            (vendor, source),
            "300",
            "2026-01-01 12:00:00",
            None,
        )
        .await;
        let mut tx = orm.begin(SUPERUSER_ID).await.unwrap();
        let point = tx
            .env()
            .with_company(main)
            .unwrap()
            .records("stock.warehouse.orderpoint")
            .unwrap()
            .browse([point_id])
            .unwrap();
        let picking = order_once(&mut tx, &point).await;
        let row = &tx.query(
            "SELECT p.location_id, p.location_dest_id, p.picking_type_id, m.rule_id, m.product_uom_qty
             FROM stock_picking p JOIN stock_move m ON m.picking_id=p.id WHERE p.id=$1",
            &[&picking],
        ).await.unwrap()[0];
        assert_eq!(
            (row.get(0), row.get(1), row.get(2), row.get(3)),
            (source, stock, operation, rule_id)
        );
        assert_eq!(row.get::<_, Decimal>(4), dec("100"));
        let again = point
            .call::<(), Value>(&mut tx, "action_replenish", ())
            .await
            .unwrap_err();
        assert!(again.message().contains("Nothing to replenish"), "{again}");
        tx.commit().await.unwrap();
        let mut tx = orm.begin(SUPERUSER_ID).await.unwrap();
        call(&mut tx, main, picking, "button_validate").await;
        for (location, quantity) in [(stock, "100"), (source, "200")] {
            let actual: Decimal = tx
                .query(
                    "SELECT sum(quantity) FROM stock_quant WHERE product_id=$1 AND location_id=$2",
                    &[&product, &location],
                )
                .await
                .unwrap()[0]
                .get(0);
            assert_eq!(actual, dec(quantity));
        }
        tx.rollback().await.unwrap();
    });
}
