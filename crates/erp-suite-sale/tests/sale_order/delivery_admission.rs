// SPDX-License-Identifier: MIT OR Apache-2.0
//! Negative admission cases through the installed Sales and Stock policies.

use super::*;

const SOURCE_ACCESS: &str = "The source records for this sales delivery are not accessible.";
const ROUTE_ERROR: &str = "Check the warehouse's delivery operation, locations and rules for the selected shipping steps.";

#[test]
fn hidden_unit_ancestor_refuses_before_elevated_stock_creation() {
    run(async {
        let (db, installed) = cloned_sales(true).await;
        let mut tx = erp_testkit::begin_audited_fixture(&installed, SUPERUSER_ID)
            .await
            .unwrap();
        admin(&mut tx).await;
        let salesperson = user(&mut tx, "ancestor-admission", "group_sale_salesman").await;
        let world = world(&mut tx).await;
        let goods = product(&mut tx, "Derived shipment units", "consu").await;
        let product = tx
            .env()
            .records("product.product")
            .unwrap()
            .browse([goods])
            .unwrap();
        let root = many2one(&mut tx, &product, "uom_id").await.unwrap();
        let units = tx.env().records("uom.uom").unwrap();
        let middle = units
            .create(
                &mut tx,
                vec![
                    RawVals::new()
                        .set_cell("name", Cell::Str("Restricted intermediate unit".into()))
                        .set_cell("relative_uom_id", Cell::Id(root))
                        .set_cell("relative_factor", Cell::Decimal(Decimal::from(2))),
                ],
            )
            .await
            .unwrap()
            .ids()[0];
        let leaf = units
            .create(
                &mut tx,
                vec![
                    RawVals::new()
                        .set_cell("name", Cell::Str("Readable shipping unit".into()))
                        .set_cell("relative_uom_id", Cell::Id(middle))
                        .set_cell("relative_factor", Cell::Decimal(Decimal::from(3))),
                ],
            )
            .await
            .unwrap()
            .ids()[0];
        allow_packaging(&mut tx, goods, leaf).await;
        let (order_id, line, reference) =
            order_with_product(&mut tx, &world, salesperson, goods, RawVals::new()).await;
        tx.env()
            .records("sale.order.line")
            .unwrap()
            .browse([line])
            .unwrap()
            .write(
                &mut tx,
                RawVals::new().set_cell("product_uom_id", Cell::Id(leaf)),
            )
            .await
            .unwrap();
        let model: i64 = tx
            .query("SELECT id FROM ir_model WHERE model = 'uom.uom'", &[])
            .await
            .unwrap()[0]
            .get(0);
        tx.env()
            .records("ir.access")
            .unwrap()
            .create(
                &mut tx,
                vec![
                    RawVals::new()
                        .set_cell("name", Cell::Str("Hide conversion ancestry".into()))
                        .set_cell("model_id", Cell::Id(model))
                        .set_cell("operation", Cell::Str("r".into()))
                        .set_cell(
                            "domain",
                            Cell::Str(format!("[('id', '!=', {middle})]").into()),
                        ),
                ],
            )
            .await
            .unwrap();
        tx.commit().await.unwrap();
        drop(tx);

        let orm = policy_orm(&db, &installed).await;
        let mut tx = orm.begin(UserId::new(salesperson).unwrap()).await.unwrap();
        let endpoints = tx
            .env()
            .records("uom.uom")
            .unwrap()
            .browse([root, leaf])
            .unwrap();
        endpoints
            .check_access(&mut tx, Operation::Read)
            .await
            .unwrap();
        assert_eq!(
            endpoints.cells(&mut tx, "factor").await.unwrap(),
            vec![Cell::Decimal(Decimal::ONE), Cell::Decimal(Decimal::from(6))]
        );
        let order = tx
            .env()
            .records("sale.order")
            .unwrap()
            .browse([order_id])
            .unwrap();
        refused_exact(
            order.call::<(), ()>(&mut tx, "action_confirm", ()).await,
            ErrorKind::Access,
            SOURCE_ACCESS,
        );
        assert_no_shipment(&mut tx, &order, &reference).await;
        tx.rollback().await.unwrap();
        drop(tx);
        db.cleanup().await.unwrap();
    });
}

async fn assert_no_shipment(tx: &mut Transaction, order: &Records, reference: &str) {
    assert_eq!(text(tx, order, "state").await, "draft");
    assert_eq!(transfers(tx, reference).await, 0);
    let rows = tx
        .query(
            "SELECT count(*) FROM sale_stock_delivery_link WHERE order_id = $1",
            &[&order.ids()[0]],
        )
        .await
        .unwrap();
    assert_eq!(rows[0].get::<_, i64>(0), 0);
}

#[test]
fn hidden_product_unit_and_shipping_contact_refuse_the_complete_confirmation() {
    run(async {
        // Each policy is installed in its own database: a denied shared unit must not
        // accidentally decide the product/contact cases before their own checks run.
        for hidden_model in ["product.product", "uom.uom", "res.partner"] {
            let (db, installed) = cloned_sales(true).await;
            let mut tx = erp_testkit::begin_audited_fixture(&installed, SUPERUSER_ID)
                .await
                .unwrap();
            admin(&mut tx).await;
            let salesperson = user(&mut tx, "source-admission", "group_sale_salesman").await;
            let world = world(&mut tx).await;
            let shipping = partner(
                &mut tx,
                RawVals::new()
                    .set_cell("name", Cell::Str("Restricted shipping desk".into()))
                    .set_cell("parent_id", Cell::Id(world.customer))
                    .set_cell("type", Cell::Str("delivery".into())),
            )
            .await;
            let goods = product(&mut tx, "Restricted source goods", "consu").await;
            let (order_id, line, reference) = order_with_product(
                &mut tx,
                &world,
                salesperson,
                goods,
                RawVals::new().set_cell("partner_shipping_id", Cell::Id(shipping)),
            )
            .await;
            let unit: i64 = tx
                .query(
                    "SELECT product_uom_id FROM sale_order_line WHERE id = $1",
                    &[&line],
                )
                .await
                .unwrap()[0]
                .get(0);
            let hidden_id = match hidden_model {
                "product.product" => goods,
                "uom.uom" => unit,
                "res.partner" => shipping,
                _ => unreachable!("fixed test cases"),
            };
            let model: i64 = tx
                .query("SELECT id FROM ir_model WHERE model = $1", &[&hidden_model])
                .await
                .unwrap()[0]
                .get(0);
            tx.env()
                .records("ir.access")
                .unwrap()
                .create(
                    &mut tx,
                    vec![
                        RawVals::new()
                            .set_cell("name", Cell::Str("Deny copied source record".into()))
                            .set_cell("model_id", Cell::Id(model))
                            .set_cell("operation", Cell::Str("r".into()))
                            .set_cell(
                                "domain",
                                Cell::Str(format!("[('id', '!=', {hidden_id})]").into()),
                            ),
                    ],
                )
                .await
                .unwrap();
            tx.commit().await.unwrap();
            drop(tx);

            let orm = policy_orm(&db, &installed).await;
            let mut tx = orm.begin(UserId::new(salesperson).unwrap()).await.unwrap();
            let order = tx
                .env()
                .records("sale.order")
                .unwrap()
                .browse([order_id])
                .unwrap();
            refused_exact(
                order.call::<(), ()>(&mut tx, "action_confirm", ()).await,
                ErrorKind::Access,
                SOURCE_ACCESS,
            );
            assert_no_shipment(&mut tx, &order, &reference).await;
            tx.rollback().await.unwrap();
            drop(tx);
            db.cleanup().await.unwrap();
        }
    });
}

#[test]
fn unsupported_route_configuration_refuses_without_stock_side_effects() {
    run(async {
        let (db, installed) = cloned_sales(true).await;
        let mut tx = erp_testkit::begin_audited_fixture(&installed, SUPERUSER_ID)
            .await
            .unwrap();
        admin(&mut tx).await;
        let salesperson = user(&mut tx, "route-admission", "group_sale_salesman").await;
        let world = world(&mut tx).await;
        let warehouse: i64 = tx
            .query(
                "SELECT id FROM stock_warehouse WHERE company_id = $1",
                &[&world.company],
            )
            .await
            .unwrap()[0]
            .get(0);
        let goods = product(&mut tx, "Route admission goods", "consu").await;
        let (order_id, _, reference) = order_with_product(
            &mut tx,
            &world,
            salesperson,
            goods,
            RawVals::new().set_cell("warehouse_id", Cell::Id(warehouse)),
        )
        .await;
        tx.commit().await.unwrap();
        drop(tx);
        let orm = policy_orm(&db, &installed).await;
        // These represent persisted legacy/admin configurations. Each transaction
        // rolls back its one mutation, so all cases start from the valid topology.
        for sql in [
            "UPDATE stock_warehouse SET active = false WHERE id = $1",
            "UPDATE stock_warehouse SET delivery_steps = 'pick_ship' WHERE id = $1",
            "UPDATE stock_rule SET active = false WHERE warehouse_id = $1",
            "UPDATE stock_rule SET procure_method = 'make_to_order' WHERE warehouse_id = $1",
            "UPDATE stock_picking_type SET code = 'incoming' WHERE id = (SELECT out_type_id FROM stock_warehouse WHERE id = $1)",
        ] {
            let mut tx = orm.begin(UserId::new(salesperson).unwrap()).await.unwrap();
            tx.execute(sql, &[&warehouse]).await.unwrap();
            let order = tx
                .env()
                .records("sale.order")
                .unwrap()
                .browse([order_id])
                .unwrap();
            refused_exact(
                order.call::<(), ()>(&mut tx, "action_confirm", ()).await,
                ErrorKind::UserError,
                if sql.contains("pick_ship") {
                    "The warehouse's active internal operation types must connect its stock location and dock in the configured step order."
                } else {
                    ROUTE_ERROR
                },
            );
            assert_no_shipment(&mut tx, &order, &reference).await;
            tx.rollback().await.unwrap();
        }
        db.cleanup().await.unwrap();
    });
}

/// A route with one rule from Vendors to the stock of the warehouse, on `product` or `category`.
async fn route_on(
    tx: &mut Transaction,
    company: i64,
    name: &str,
    action: &str,
    product: Option<i64>,
    category: Option<i64>,
) {
    let env = tx.env().with_company(company).unwrap();
    let route = env
        .records("stock.route")
        .unwrap()
        .create(
            tx,
            vec![
                RawVals::new()
                    .set_cell("name", Cell::Str(name.into()))
                    .set_cell("product_selectable", Cell::Bool(true))
                    .set_cell("product_categ_selectable", Cell::Bool(true)),
            ],
        )
        .await
        .unwrap()
        .ids()[0];
    let row = &tx
        .query(
            "SELECT w.lot_stock_id,w.in_type_id,t.default_location_src_id FROM stock_warehouse w
             JOIN stock_picking_type t ON t.id=w.in_type_id WHERE w.company_id=$1",
            &[&company],
        )
        .await
        .unwrap()[0];
    let (stock, receipt, vendors): (i64, i64, i64) = (row.get(0), row.get(1), row.get(2));
    env.records("stock.rule")
        .unwrap()
        .create(
            tx,
            vec![
                RawVals::new()
                    .set_cell("name", Cell::Str(name.into()))
                    .set_cell("action", Cell::Str(action.into()))
                    .set_cell("route_id", Cell::Id(route))
                    .set_cell("company_id", Cell::Id(company))
                    .set_cell("location_src_id", Cell::Id(vendors))
                    .set_cell("location_dest_id", Cell::Id(stock))
                    .set_cell("picking_type_id", Cell::Id(receipt)),
            ],
        )
        .await
        .unwrap();
    tx.flush().await.unwrap();
    for (table, column, target) in [
        ("stock_route_product", "product_id", product),
        ("stock_route_categ", "categ_id", category),
    ] {
        if let Some(target) = target {
            tx.execute(
                &format!("INSERT INTO {table} (route_id,{column}) VALUES ($1,$2)"),
                &[&route, &target],
            )
            .await
            .unwrap();
        }
    }
}

#[test]
fn only_a_route_that_pulls_the_goods_from_elsewhere_refuses_a_sale() {
    run(async {
        let (db, installed) = cloned_sales(true).await;
        let mut tx = erp_testkit::begin_audited_fixture(&installed, SUPERUSER_ID)
            .await
            .unwrap();
        admin(&mut tx).await;
        let salesperson = user(&mut tx, "route-choice", "group_sale_salesman").await;
        let world = world(&mut tx).await;
        let goods = product(&mut tx, "Bought pump", "consu").await;
        let variant = tx
            .env()
            .records("product.product")
            .unwrap()
            .browse([goods])
            .unwrap();
        let template = many2one(&mut tx, &variant, "product_tmpl_id")
            .await
            .unwrap();
        let parent = xmlid(&mut tx, "product", "product_category_goods").await;
        let category = tx
            .env()
            .records("product.category")
            .unwrap()
            .create(
                &mut tx,
                vec![
                    RawVals::new()
                        .set_cell("name", Cell::Str("Pumps".into()))
                        .set_cell("parent_id", Cell::Id(parent)),
                ],
            )
            .await
            .unwrap()
            .ids()[0];
        tx.env()
            .records("product.template")
            .unwrap()
            .browse([template])
            .unwrap()
            .write(
                &mut tx,
                RawVals::new().set_cell("categ_id", Cell::Id(category)),
            )
            .await
            .unwrap();
        let (order_id, _, reference) =
            order_with_product(&mut tx, &world, salesperson, goods, RawVals::new()).await;
        // A route that only says how goods come in, on the product and on a parent category.
        advanced_routes(&mut tx, world.company).await;
        route_on(
            &mut tx,
            world.company,
            "Put away",
            "push",
            Some(template),
            Some(parent),
        )
        .await;
        tx.commit().await.unwrap();
        drop(tx);

        let orm = policy_orm(&db, &installed).await;
        let mut tx = orm.begin(UserId::new(salesperson).unwrap()).await.unwrap();
        let orders = tx.env().records("sale.order").unwrap();
        act(
            &mut tx,
            &orders.browse([order_id]).unwrap(),
            "action_confirm",
        )
        .await
        .unwrap();
        assert_eq!(transfers(&mut tx, &reference).await, 1);
        tx.rollback().await.unwrap();
        drop(tx);

        let mut tx = installed.begin(SUPERUSER_ID).await.unwrap();
        route_on(
            &mut tx,
            world.company,
            "Bring on demand",
            "pull",
            None,
            Some(parent),
        )
        .await;
        tx.commit().await.unwrap();
        drop(tx);
        let mut tx = orm.begin(UserId::new(salesperson).unwrap()).await.unwrap();
        let order = tx.env().records("sale.order").unwrap();
        let order = order.browse([order_id]).unwrap();
        refused(
            act(&mut tx, &order, "action_confirm").await,
            ErrorKind::UserError,
            "'Bought pump' follows the route 'Bring on demand'",
        );
        assert_no_shipment(&mut tx, &order, &reference).await;
        tx.rollback().await.unwrap();
        drop(tx);
        drop(orm);
        db.cleanup().await.unwrap();
    });
}

#[test]
fn source_row_limit_counts_descriptive_lines_and_admits_the_exact_boundary() {
    run(async {
        let (db, installed) = cloned_sales(true).await;
        let mut tx = erp_testkit::begin_audited_fixture(&installed, SUPERUSER_ID)
            .await
            .unwrap();
        admin(&mut tx).await;
        let salesperson = user(&mut tx, "bounded-delivery", "group_sale_salesman").await;
        let world = world(&mut tx).await;
        let goods = product(&mut tx, "Bounded delivery goods", "consu").await;
        let (exact, _, exact_ref) =
            order_with_product(&mut tx, &world, salesperson, goods, RawVals::new()).await;
        let (over, _, over_ref) =
            order_with_product(&mut tx, &world, salesperson, goods, RawVals::new()).await;
        tx.env()
            .records("sale.order.line")
            .unwrap()
            .create(
                &mut tx,
                vec![
                    RawVals::new()
                        .set_cell("order_id", Cell::Id(over))
                        .set_cell("display_type", Cell::Str("line_note".into()))
                        .set_cell("name", Cell::Str("Counts toward source membership".into())),
                ],
            )
            .await
            .unwrap();
        let _: i64 = tx
            .env()
            .records("ir.config_parameter")
            .unwrap()
            .call(
                &mut tx,
                "set_int",
                (
                    "sale_stock.max_confirmation_source_rows".to_owned(),
                    Some(1_i64),
                ),
            )
            .await
            .unwrap();
        tx.commit().await.unwrap();
        drop(tx);
        let orm = policy_orm(&db, &installed).await;
        let mut tx = orm.begin(UserId::new(salesperson).unwrap()).await.unwrap();
        let over = tx
            .env()
            .records("sale.order")
            .unwrap()
            .browse([over])
            .unwrap();
        refused_exact(
            over.call::<(), ()>(&mut tx, "action_confirm", ()).await,
            ErrorKind::UserError,
            "Sales delivery confirmation exceeds sale_stock.max_confirmation_source_rows (1).",
        );
        assert_no_shipment(&mut tx, &over, &over_ref).await;
        let exact = tx
            .env()
            .records("sale.order")
            .unwrap()
            .browse([exact])
            .unwrap();
        exact
            .call::<(), ()>(&mut tx, "action_confirm", ())
            .await
            .unwrap();
        assert_eq!(text(&mut tx, &exact, "state").await, "sale");
        assert_eq!(transfers(&mut tx, &exact_ref).await, 1);
        tx.rollback().await.unwrap();
        drop(tx);
        db.cleanup().await.unwrap();
    });
}

/// An archived constraint still belongs to the movement, even when a normal read omits it.
pub(super) async fn archived_route_prevents_split(tx: &mut Transaction, picking: &Records) {
    let route = picking
        .env()
        .records("stock.route")
        .unwrap()
        .create(
            tx,
            vec![
                RawVals::new()
                    .set_cell("name", Cell::Str("Archived special handling".into()))
                    .set_cell("active", Cell::Bool(false)),
            ],
        )
        .await
        .unwrap()
        .ids()[0];
    let movement = picking.related(tx, "move_ids").await.unwrap();
    let move_id = movement.ensure_one().unwrap().int().unwrap();
    tx.execute(
        "INSERT INTO stock_route_move(move_id,route_id) VALUES($1,$2)",
        &[&move_id, &route],
    )
    .await
    .unwrap();
    tx.invalidate_model("stock.move", Some(&["route_ids"]))
        .await
        .unwrap();
    assert!(movement.related(tx, "route_ids").await.unwrap().is_empty());
    let before = movement.cell(tx, "product_uom_qty").await.unwrap();
    let error = picking
        .call::<(), ()>(tx, "button_validate", ())
        .await
        .unwrap_err();
    assert_eq!(error.kind(), ErrorKind::UserError, "{error}");
    let after = tx
        .query(
            "SELECT COUNT(*) FROM stock_picking WHERE backorder_id=$1",
            &[&picking.ids()[0]],
        )
        .await
        .unwrap();
    assert_eq!(after[0].get::<_, i64>(0), 0);
    assert_eq!(movement.cell(tx, "product_uom_qty").await.unwrap(), before);
    tx.execute(
        "DELETE FROM stock_route_move WHERE move_id=$1 AND route_id=$2",
        &[&move_id, &route],
    )
    .await
    .unwrap();
}

#[test]
fn pick_pack_ship_short_pick_limits_native_downstream_transfers_and_delivery_quantity() {
    run(async {
        let (db, orm) = cloned_sales(true).await;
        let mut tx = erp_testkit::begin_audited_fixture(&orm, SUPERUSER_ID)
            .await
            .unwrap();
        admin(&mut tx).await;
        let world = world(&mut tx).await;
        let env = tx.env().with_company(world.company).unwrap();
        for group in [
            "stock.group_stock_multi_locations",
            "stock.group_stock_adv_location",
        ] {
            erp_addon_base::ir_config_setting::toggle_group(&env, &mut tx, group, true)
                .await
                .unwrap();
        }
        let row = &tx
            .query(
                "SELECT id,lot_stock_id,pick_type_id FROM stock_warehouse WHERE company_id=$1",
                &[&world.company],
            )
            .await
            .unwrap()[0];
        let (wh, loc, pick_type): (i64, i64, i64) = (row.get(0), row.get(1), row.get(2));
        env.records("stock.warehouse")
            .unwrap()
            .browse([wh])
            .unwrap()
            .write(
                &mut tx,
                RawVals::new().set_cell("delivery_steps", Cell::Str("pick_pack_ship".into())),
            )
            .await
            .unwrap();
        let topology=tx.query("SELECT w.delivery_steps,p.active,p.default_location_dest_id=w.wh_pack_stock_loc_id,
            outbound.default_location_src_id=w.wh_output_stock_loc_id FROM stock_warehouse w JOIN stock_picking_type p ON p.id=w.pick_type_id
            JOIN stock_picking_type outbound ON outbound.id=w.out_type_id WHERE w.id=$1",&[&wh]).await.unwrap();
        assert_eq!(topology[0].get::<_, &str>(0), "pick_pack_ship");
        assert!(
            topology[0].get::<_, bool>(1)
                && topology[0].get::<_, bool>(2)
                && topology[0].get::<_, bool>(3),
            "The first save publishes the newly selected operation defaults"
        );
        let rules=tx.query("SELECT count(*) FILTER (WHERE route.name->>'en_US'=w.name || ': Deliver in 3 steps'),
            count(*) FILTER (WHERE r.generated_role='ship_only_delivery') FROM stock_warehouse w
            JOIN stock_rule r ON r.warehouse_id=w.id AND r.active JOIN stock_route route ON route.id=r.route_id
            WHERE w.id=$1",&[&wh]).await.unwrap();
        assert_eq!(
            (rules[0].get::<_, i64>(0), rules[0].get::<_, i64>(1)),
            (3, 0)
        );
        env.records("stock.picking.type")
            .unwrap()
            .browse([pick_type])
            .unwrap()
            .write(
                &mut tx,
                RawVals::new().set_cell("create_backorder", Cell::Str("never".into())),
            )
            .await
            .unwrap();
        let salesperson = user(&mut tx, "pick-pack-ship", "group_sale_salesman").await;
        let goods = product(&mut tx, "Staged product", "consu").await;
        tx.execute("INSERT INTO stock_quant (company_id,product_id,location_id,quantity,reserved_quantity,in_date) VALUES ($1,$2,$3,3,0,now())",&[&world.company,&goods,&loc]).await.unwrap();
        let (order_id, line_id, _) = order_with_product(
            &mut tx,
            &world,
            salesperson,
            goods,
            RawVals::new().set_cell("warehouse_id", Cell::Id(wh)),
        )
        .await;
        let order = env
            .records("sale.order")
            .unwrap()
            .browse([order_id])
            .unwrap();
        order
            .call::<(), ()>(&mut tx, "action_confirm", ())
            .await
            .unwrap();
        assert_eq!(
            order.cell(&mut tx, "delivery_count").await.unwrap(),
            Cell::Int(3)
        );
        let stages=tx.query("SELECT s.picking_id FROM stock_warehouse_transfer_stage s JOIN sale_stock_delivery_link l ON l.picking_id=s.root_id WHERE l.order_id=$1 ORDER BY s.step",&[&order_id]).await.unwrap();
        let ids = stages
            .iter()
            .map(|r| r.get::<_, i64>(0))
            .collect::<Vec<_>>();
        assert_eq!(ids.len(), 3);
        tx.commit().await.unwrap();
        drop(tx);

        // Each button is a separate request/transaction in the native UI.
        // A refused downstream validation must leave no locks or writes behind.
        let mut tx = orm.begin(SUPERUSER_ID).await.unwrap();
        let env = tx.env().with_company(world.company).unwrap();
        let picking = env.records("stock.picking").unwrap();
        let final_stage = picking.browse([ids[2]]).unwrap();
        let early = final_stage
            .call::<(), ()>(&mut tx, "button_validate", ())
            .await
            .unwrap_err();
        assert!(early.message().contains("preceding warehouse transfer"));
        tx.rollback().await.unwrap();
        drop(tx);

        // One of the three reserved pieces is broken: two are left to pick.
        scrap_from(&orm, world.company, ids[0], goods).await;

        for (stage, id) in ids.iter().enumerate() {
            let mut tx = orm.begin(SUPERUSER_ID).await.unwrap();
            let env = tx.env().with_company(world.company).unwrap();
            let step = env.records("stock.picking").unwrap().browse([*id]).unwrap();
            assert_eq!(
                step.cell(&mut tx, "sale_order_count").await.unwrap(),
                Cell::Int(1)
            );
            step.call::<(), ()>(&mut tx, "action_assign", ())
                .await
                .unwrap();
            tx.commit().await.unwrap();
            drop(tx);

            // Retain the ascending balance-lock guard: reservations and
            // physical movements in later stages must not reuse earlier locks.
            let mut tx = orm.begin(SUPERUSER_ID).await.unwrap();
            let env = tx.env().with_company(world.company).unwrap();
            let step = env.records("stock.picking").unwrap().browse([*id]).unwrap();
            let line = env
                .records("sale.order.line")
                .unwrap()
                .browse([line_id])
                .unwrap();
            step.call::<(), ()>(&mut tx, "button_validate", ())
                .await
                .unwrap();
            assert_eq!(
                line.cell(&mut tx, "qty_delivered").await.unwrap(),
                Cell::Decimal(if stage == 2 {
                    Decimal::from(2)
                } else {
                    Decimal::ZERO
                })
            );
            tx.commit().await.unwrap();
            drop(tx);
        }
        drop(orm);
        db.cleanup().await.unwrap();
    });
}

/// Scrap one piece of `goods` through the Scrap button of the ready transfer `picking`, then free
/// what it had reserved, so that the next Check Availability takes what is left.
async fn scrap_from(orm: &Orm, company: i64, picking: i64, goods: i64) {
    let mut tx = orm.begin(SUPERUSER_ID).await.unwrap();
    let env = tx.env().with_company(company).unwrap();
    let transfer = env
        .records("stock.picking")
        .unwrap()
        .browse([picking])
        .unwrap();
    let action: Value = transfer.call(&mut tx, "action_scrap", ()).await.unwrap();
    let Value::Map(action) = action else {
        panic!("the button opens a window")
    };
    let Value::Map(defaults) = &action["context"] else {
        panic!("the window has defaults")
    };
    let scrap = env
        .with_context(defaults.iter().map(|(k, v)| (k.to_string(), v.clone())))
        .records("stock.scrap")
        .unwrap()
        .create(
            &mut tx,
            vec![
                RawVals::new()
                    .set_cell("product_id", Cell::Id(goods))
                    .set_cell("scrap_qty", Cell::Decimal(Decimal::ONE)),
            ],
        )
        .await
        .unwrap();
    scrap
        .call::<(), ()>(&mut tx, "action_validate", ())
        .await
        .unwrap();
    assert_eq!(text(&mut tx, &scrap, "state").await, "done");
    let scrapped = tx
        .query(
            "SELECT m.quantity, l.usage FROM stock_move m \
             JOIN stock_location l ON l.id = m.location_dest_id \
             WHERE m.picking_id = $1 AND m.is_scrap AND m.state = 'done'",
            &[&picking],
        )
        .await
        .unwrap();
    assert_eq!(scrapped.len(), 1, "the scrap stays linked to its transfer");
    assert_eq!(scrapped[0].get::<_, Decimal>(0), Decimal::ONE);
    assert_eq!(scrapped[0].get::<_, &str>(1), "inventory");
    // other goods on this step would be missing in the later ones
    let extra = env
        .records("stock.move")
        .unwrap()
        .create(
            &mut tx,
            vec![
                RawVals::new()
                    .set_cell("picking_id", Cell::Id(picking))
                    .set_cell("product_id", Cell::Id(goods))
                    .set_cell("product_uom_qty", Cell::Decimal(Decimal::ONE)),
            ],
        )
        .await
        .unwrap_err();
    assert!(extra.message().contains("staged order"), "{extra}");
    tx.commit().await.unwrap();
    drop(tx);

    // and scrapped goods cannot be turned into such a demand afterwards
    let mut tx = orm.begin(SUPERUSER_ID).await.unwrap();
    let env = tx.env().with_company(company).unwrap();
    let broken = env
        .records("stock.move")
        .unwrap()
        .create(
            &mut tx,
            vec![
                RawVals::new()
                    .set_cell("picking_id", Cell::Id(picking))
                    .set_cell("product_id", Cell::Id(goods))
                    .set_cell("product_uom_qty", Cell::Decimal(Decimal::ONE))
                    .set_cell("is_scrap", Cell::Bool(true)),
            ],
        )
        .await
        .unwrap();
    let error = broken
        .write(
            &mut tx,
            RawVals::new().set_cell("is_scrap", Cell::Bool(false)),
        )
        .await
        .unwrap_err();
    assert!(error.message().contains("retains its original"), "{error}");
    tx.rollback().await.unwrap();
    drop(tx);

    let mut tx = orm.begin(SUPERUSER_ID).await.unwrap();
    let env = tx.env().with_company(company).unwrap();
    env.records("stock.picking")
        .unwrap()
        .browse([picking])
        .unwrap()
        .call::<(), ()>(&mut tx, "do_unreserve", ())
        .await
        .unwrap();
    tx.commit().await.unwrap();
}
