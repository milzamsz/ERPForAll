// SPDX-License-Identifier: MIT OR Apache-2.0
//! The direct Stock bridge through confirmation of a committed quotation.

use erp_fields::Decimal;
use erp_orm::{Operation, UserId};

use super::*;

#[path = "delivery_admission.rs"]
mod admission;
#[path = "delivery_changes.rs"]
mod changes;
#[path = "shipping.rs"]
mod shipping;

fn refused_exact(result: erp_fields::Result<()>, kind: ErrorKind, message: &str) {
    let error = result.expect_err(message);
    assert_eq!(error.kind(), kind, "{error:?}");
    assert_eq!(error.message(), message);
}

async fn cloned_sales_with_pool(pool_size: usize, stock: bool) -> (TestDb, Orm) {
    let key = if stock {
        "erp-suite-sale:sale_stock_account:v1"
    } else {
        "erp-suite-sale:sale_with_stock_code:v1"
    };
    let db = TemplateDb::builder(key)
        .pool_size(pool_size)
        .clone_or_init(move |pool| async move {
            let system = system_for_pool(pool, true);
            let initialized = Box::pin(system.initialize(InitOptions::new()))
                .await
                .map_err(|e| e.to_string())?;
            if !initialized.post_commit.is_clean() {
                return Err(format!(
                    "initialize post_commit not clean: {:?}",
                    initialized.post_commit
                ));
            }
            let modules: &[&str] = if stock {
                &["sale", "stock_account"]
            } else {
                &["sale"]
            };
            let modules = modules
                .iter()
                .map(|name| ModuleName::new(*name).unwrap())
                .collect::<Vec<_>>();
            let installed = Box::pin(
                system.button_immediate_install(&system.system_env(Context::new()), &modules),
            )
            .await
            .map_err(|e| e.to_string())?;
            if !installed.post_commit.is_clean() {
                return Err(format!(
                    "install post_commit not clean: {:?}",
                    installed.post_commit
                ));
            }
            Ok::<(), String>(())
        })
        .await
        .unwrap();
    let system = system_with_stock(&db, true);
    let loaded = Box::pin(system.load()).await.unwrap();
    (db, loaded.orm)
}

async fn cloned_sales(stock: bool) -> (TestDb, Orm) {
    cloned_sales_with_pool(4, stock).await
}

async fn product(tx: &mut Transaction, name: &str, kind: &str) -> i64 {
    tx.env()
        .records("product.product")
        .unwrap()
        .create(
            tx,
            vec![
                RawVals::new()
                    .set_cell("name", Cell::Str(name.into()))
                    .set_cell("type", Cell::Str(kind.into()))
                    .set_cell("invoice_policy", Cell::Str("order".into()))
                    .set_cell("is_storable", Cell::Bool(kind == "consu")),
            ],
        )
        .await
        .unwrap()
        .ids()[0]
}

async fn order_with_product(
    tx: &mut Transaction,
    world: &World,
    salesperson: i64,
    product: i64,
    extra: RawVals,
) -> (i64, i64, String) {
    let quotation = order(
        tx,
        world,
        extra
            .set_cell("user_id", Cell::Id(salesperson))
            .set_commands(
                "order_line",
                [Command::create(
                    RawVals::new()
                        .set_cell("product_id", Cell::Id(product))
                        .set_cell("product_uom_qty", Cell::Decimal(Decimal::from(3))),
                )],
            ),
    )
    .await;
    let order = quotation.ids()[0];
    let reference = text(tx, &quotation, "name").await;
    let line = tx
        .query(
            "SELECT id FROM sale_order_line WHERE order_id = $1",
            &[&order],
        )
        .await
        .unwrap()[0]
        .get(0);
    (order, line, reference)
}

/// An internal user whose only group is Inventory user: no Sales rights.
/// Switch on Multiple locations and Advanced routes, as Inventory Settings does.
async fn advanced_routes(tx: &mut Transaction, company: i64) {
    let env = tx.env().with_company(company).unwrap();
    for group in [
        "stock.group_stock_multi_locations",
        "stock.group_stock_adv_location",
    ] {
        erp_addon_base::ir_config_setting::toggle_group(&env, tx, group, true)
            .await
            .unwrap();
    }
}

async fn stock_user(tx: &mut Transaction, login: &str) -> i64 {
    let company = xmlid(tx, "base", "main_company").await;
    let group = xmlid(tx, "stock", "group_stock_user").await;
    let partner = partner(tx, RawVals::new().set_cell("name", Cell::Str(login.into()))).await;
    tx.env()
        .records("res.users")
        .unwrap()
        .create(
            tx,
            vec![
                RawVals::new()
                    .set_cell("name", Cell::Str(login.into()))
                    .set_cell("login", Cell::Str(login.into()))
                    .set_cell("partner_id", Cell::Id(partner))
                    .set_cell("company_id", Cell::Id(company))
                    .set_commands("company_ids", [Command::set([id(company)])])
                    .set_commands("group_ids", [Command::set([id(group)])]),
            ],
        )
        .await
        .unwrap()
        .ids()[0]
}

async fn transfers(tx: &mut Transaction, origin: &str) -> i64 {
    tx.query(
        "SELECT count(*) FROM stock_picking WHERE origin = $1",
        &[&origin],
    )
    .await
    .unwrap()[0]
        .get(0)
}

#[test]
fn direct_delivery_confirms_saved_order_as_salesperson() {
    run(async {
        let (db, installed) = cloned_sales_with_pool(8, true).await;
        let mut tx = erp_testkit::begin_audited_fixture(&installed, SUPERUSER_ID)
            .await
            .unwrap();
        admin(&mut tx).await;
        let salesperson = user(&mut tx, "delivery-sales", "group_sale_salesman").await;
        let stocker = stock_user(&mut tx, "delivery-stocker").await;
        let world = world(&mut tx).await;
        let alternate = tx
            .env()
            .records("stock.location")
            .unwrap()
            .create(
                &mut tx,
                vec![
                    RawVals::new()
                        .set_cell("name", Cell::Str("Customer receiving bay".into()))
                        .set_cell("usage", Cell::Str("customer".into()))
                        .set_cell("company_id", Cell::Id(world.company)),
                ],
            )
            .await
            .unwrap()
            .ids()[0];
        let shipping = partner(
            &mut tx,
            RawVals::new()
                .set_cell("name", Cell::Str("Shipping desk".into()))
                .set_cell("parent_id", Cell::Id(world.customer))
                .set_cell("type", Cell::Str("delivery".into()))
                .set_cell("property_stock_customer", Cell::Id(alternate)),
        )
        .await;
        let goods = product(&mut tx, "Shipping cartons", "consu").await;
        let (quotation, line, reference) = order_with_product(
            &mut tx,
            &world,
            salesperson,
            goods,
            RawVals::new().set_cell("partner_shipping_id", Cell::Id(shipping)),
        )
        .await;
        let dozen = xmlid(&mut tx, "uom", "product_uom_dozen").await;
        let goods = tx
            .env()
            .records("product.product")
            .unwrap()
            .browse([goods])
            .unwrap();
        let goods_id = goods.ids()[0];
        allow_packaging(&mut tx, goods_id, dozen).await;
        let source_line = tx
            .env()
            .records("sale.order.line")
            .unwrap()
            .browse([line])
            .unwrap();
        write(
            &mut tx,
            &source_line,
            RawVals::new().set_cell("product_uom_id", Cell::Id(dozen)),
        )
        .await
        .unwrap();
        let warehouse = tx
            .query(
                "SELECT out_type_id, lot_stock_id FROM stock_warehouse WHERE company_id = $1",
                &[&world.company],
            )
            .await
            .unwrap();
        let operation: i64 = warehouse[0].get(0);
        let source: i64 = warehouse[0].get(1);
        tx.commit().await.unwrap();
        drop(tx);

        let orm = policy_orm(&db, &installed).await;
        let mut tx = orm.begin(UserId::new(salesperson).unwrap()).await.unwrap();
        let orders = tx
            .env()
            .records("sale.order")
            .unwrap()
            .browse([quotation])
            .unwrap();
        orders
            .call::<(), ()>(&mut tx, "action_confirm", ())
            .await
            .unwrap();
        assert_eq!(text(&mut tx, &orders, "state").await, "sale");
        assert_eq!(transfers(&mut tx, &reference).await, 1);
        let rows = tx
            .query(
                "SELECT p.id, p.partner_id, p.company_id, p.picking_type_id, p.location_id, \
                        m.product_id, m.product_uom_qty, m.uom_id, m.state, l.sale_line_id, p.location_dest_id, m.product_qty \
                 FROM stock_picking p JOIN stock_move m ON m.picking_id = p.id \
                 JOIN sale_stock_delivery_move_link l ON l.move_id = m.id WHERE p.origin = $1",
                &[&reference],
            )
            .await
            .unwrap();
        assert_eq!(rows.len(), 1);
        let row = &rows[0];
        let picking: i64 = row.get(0);
        // The salesperson can confirm without Inventory access. Navigation follows
        // the reader's transfer permissions, even on the same order and transaction.
        assert_eq!(
            orders.cells(&mut tx, "direct_delivery_id").await.unwrap(),
            [Cell::Null]
        );
        assert_eq!(
            orders
                .sudo(true)
                .cells(&mut tx, "direct_delivery_id")
                .await
                .unwrap(),
            [Cell::Id(picking)]
        );
        assert_eq!(
            orders.cells(&mut tx, "direct_delivery_id").await.unwrap(),
            [Cell::Null]
        );
        // The Delivery button follows the same rule: no Inventory right, no transfers, no leak.
        assert_eq!(
            orders.cells(&mut tx, "delivery_count").await.unwrap(),
            [Cell::Int(0)]
        );
        let none: Value = orders
            .call(&mut tx, "action_view_delivery", ())
            .await
            .unwrap();
        let Value::Map(none) = none else {
            panic!("an action dictionary")
        };
        assert_eq!(none["res_model"], Value::str("stock.picking"));
        assert!(
            !format!("{:?}", none["domain"]).contains("Int("),
            "{none:?}"
        );
        assert_eq!(
            orders
                .sudo(true)
                .cells(&mut tx, "delivery_count")
                .await
                .unwrap(),
            [Cell::Int(1)]
        );
        let delivery = tx
            .env()
            .records("stock.picking")
            .unwrap()
            .sudo(true)
            .browse([picking])
            .unwrap();
        assert_eq!(
            delivery.cells(&mut tx, "sale_order_id").await.unwrap(),
            [Cell::Id(quotation)]
        );
        assert_eq!(
            delivery.cells(&mut tx, "sale_order_count").await.unwrap(),
            [Cell::Int(1)]
        );
        assert_eq!(row.get::<_, i64>(1), shipping);
        assert_eq!(row.get::<_, i64>(2), world.company);
        assert_eq!(row.get::<_, i64>(3), operation);
        assert_eq!(row.get::<_, i64>(4), source);
        assert_eq!(row.get::<_, i64>(5), goods_id);
        assert_eq!(row.get::<_, Decimal>(6), Decimal::from(3));
        let uom: i64 = tx
            .query(
                "SELECT product_uom_id FROM sale_order_line WHERE id = $1",
                &[&line],
            )
            .await
            .unwrap()[0]
            .get(0);
        assert_eq!(uom, dozen);
        assert_eq!(row.get::<_, i64>(7), uom);
        assert_eq!(row.get::<_, &str>(8), "confirmed");
        assert_eq!(row.get::<_, i64>(9), line);
        assert_eq!(row.get::<_, i64>(10), alternate);
        assert_eq!(row.get::<_, Decimal>(11), Decimal::from(36));

        let mut concurrent = orm.begin(UserId::new(salesperson).unwrap()).await.unwrap();
        let competing = concurrent
            .env()
            .records("sale.order")
            .unwrap()
            .browse([quotation])
            .unwrap();
        refused_exact(
            competing
                .call::<(), ()>(&mut concurrent, "action_confirm", ())
                .await,
            ErrorKind::Lock,
            "Cannot grab a lock on records",
        );
        concurrent.rollback().await.unwrap();

        let records = tx
            .env()
            .records("stock.picking")
            .unwrap()
            .browse([picking])
            .unwrap();
        assert!(!records.has_access(&mut tx, Operation::Write).await.unwrap());
        refused_exact(
            orders.call::<(), ()>(&mut tx, "action_confirm", ()).await,
            ErrorKind::Validation,
            &format!("Only a draft or sent quotation can be confirmed: {reference} (Sales Order)."),
        );
        refused_exact(
            orders.call::<(), ()>(&mut tx, "action_cancel", ()).await,
            ErrorKind::UserError,
            "Cancel the linked transfer in Inventory before cancelling its sales order. Use a return transfer for goods already moved.",
        );
        assert_eq!(text(&mut tx, &orders, "state").await, "sale");
        assert_eq!(transfers(&mut tx, &reference).await, 1);
        tx.commit().await.unwrap();
        drop(tx);
        // An Inventory user without Sales rights opens the transfer: the way back counts 0 and
        // opens nothing, and reading the form raises no access error.
        let mut tx = orm.begin(UserId::new(stocker).unwrap()).await.unwrap();
        let transfer = tx
            .env()
            .records("stock.picking")
            .unwrap()
            .browse([picking])
            .unwrap();
        assert_eq!(
            transfer.cells(&mut tx, "sale_order_count").await.unwrap(),
            [Cell::Int(0)]
        );
        let back: Value = transfer
            .call(&mut tx, "action_view_sale_order", ())
            .await
            .unwrap();
        let Value::Map(back) = back else {
            panic!("an action dictionary")
        };
        assert_eq!(back["res_model"], Value::str("sale.order"));
        assert!(
            !format!("{:?}", back["domain"]).contains("Int("),
            "{back:?}"
        );
        tx.rollback().await.unwrap();
        drop(tx);
        db.cleanup().await.unwrap();
    });
}

#[test]
fn direct_delivery_rolls_back_after_the_final_sales_step_refuses() {
    run(async {
        let (db, installed) = cloned_sales(true).await;
        let mut tx = erp_testkit::begin_audited_fixture(&installed, SUPERUSER_ID)
            .await
            .unwrap();
        admin(&mut tx).await;
        let manager = user(&mut tx, "delivery-manager", "group_sale_manager").await;
        let world = world(&mut tx).await;
        let goods = product(&mut tx, "Rollback test goods", "consu").await;
        let (order_id, _, reference) =
            order_with_product(&mut tx, &world, manager, goods, RawVals::new()).await;
        let key = erp_addon_sale::LOCK_CONFIRMED;
        set_setting(&mut tx, key, Value::Bool(true)).await;
        tx.execute(
            "UPDATE ir_config_setting_value SET value_text = '123' WHERE setting_key = $1",
            &[&key],
        )
        .await
        .unwrap();
        tx.commit().await.unwrap();
        drop(tx);

        let orm = policy_orm(&db, &installed).await;
        let mut tx = orm.begin(UserId::new(manager).unwrap()).await.unwrap();
        let order = tx
            .env()
            .records("sale.order")
            .unwrap()
            .browse([order_id])
            .unwrap();
        let before = order.cell(&mut tx, "date_order").await.unwrap();
        refused_exact(
            order.call::<(), ()>(&mut tx, "action_confirm", ()).await,
            ErrorKind::Validation,
            "Stored setting sale.lock_confirmed_sales is invalid.",
        );
        assert_eq!(text(&mut tx, &order, "state").await, "draft");
        assert_eq!(order.cell(&mut tx, "date_order").await.unwrap(), before);
        assert_eq!(transfers(&mut tx, &reference).await, 0);
        let links = tx.query(
            "SELECT (SELECT count(*) FROM sale_stock_delivery_link),                     (SELECT count(*) FROM sale_stock_delivery_move_link),                     (SELECT count(*) FROM stock_move WHERE origin = $1)",
            &[&reference],
        ).await.unwrap();
        for column in 0..3 {
            assert_eq!(links[0].get::<_, i64>(column), 0);
        }
        tx.rollback().await.unwrap();
        drop(tx);
        db.cleanup().await.unwrap();
    });
}

#[test]
fn direct_delivery_refuses_hidden_demand_and_a_foreign_warehouse() {
    run(async {
        let (db, installed) = cloned_sales(true).await;
        let mut tx = erp_testkit::begin_audited_fixture(&installed, SUPERUSER_ID)
            .await
            .unwrap();
        admin(&mut tx).await;
        let salesperson = user(&mut tx, "restricted-delivery-sales", "group_sale_salesman").await;
        let world = world(&mut tx).await;
        let goods = product(&mut tx, "Visible delivery goods", "consu").await;
        let (protected_order, protected_line, protected_reference) =
            order_with_product(&mut tx, &world, salesperson, goods, RawVals::new()).await;
        let line_model = xmlid(&mut tx, "sale", "model_sale_order_line").await;
        tx.env()
            .records("ir.access")
            .unwrap()
            .create(
                &mut tx,
                vec![
                    RawVals::new()
                        .set_cell("name", Cell::Str("Hide one source line".into()))
                        .set_cell("model_id", Cell::Id(line_model))
                        .set_cell("operation", Cell::Str("r".into()))
                        .set_cell(
                            "domain",
                            Cell::Str(format!("[('id', '!=', {protected_line})]").into()),
                        ),
                ],
            )
            .await
            .unwrap();
        let currency = tx
            .query(
                "SELECT currency_id FROM res_company WHERE id = $1",
                &[&world.company],
            )
            .await
            .unwrap()[0]
            .get::<_, i64>(0);
        let company = tx
            .env()
            .records("res.company")
            .unwrap()
            .create(
                &mut tx,
                vec![
                    RawVals::new()
                        .set_cell("name", Cell::Str("Another shipping company".into()))
                        .set_cell("currency_id", Cell::Id(currency)),
                ],
            )
            .await
            .unwrap()
            .ids()[0];
        let warehouse: i64 = tx
            .query(
                "SELECT id FROM stock_warehouse WHERE company_id = $1",
                &[&company],
            )
            .await
            .unwrap()[0]
            .get(0);
        let (wrong_order, _, wrong_reference) =
            order_with_product(&mut tx, &world, salesperson, goods, RawVals::new()).await;
        // Represent a persisted legacy/imported choice, even if the ORM precludes such a write.
        tx.execute(
            "UPDATE sale_order SET warehouse_id = $1 WHERE id = $2",
            &[&warehouse, &wrong_order],
        )
        .await
        .unwrap();
        tx.commit().await.unwrap();
        drop(tx);

        let orm = policy_orm(&db, &installed).await;
        let mut tx = orm.begin(UserId::new(salesperson).unwrap()).await.unwrap();
        for (order, reference) in [
            (protected_order, protected_reference),
            (wrong_order, wrong_reference),
        ] {
            let order = tx
                .env()
                .records("sale.order")
                .unwrap()
                .browse([order])
                .unwrap();
            refused_exact(
                order.call::<(), ()>(&mut tx, "action_confirm", ()).await,
                ErrorKind::Access,
                "The source records for this sales delivery are not accessible.",
            );
            assert_eq!(text(&mut tx, &order, "state").await, "draft");
            assert_eq!(transfers(&mut tx, &reference).await, 0);
        }
        tx.rollback().await.unwrap();
        drop(tx);
        db.cleanup().await.unwrap();
    });
}

#[test]
fn service_only_and_sales_without_stock_bridge_keep_base_confirmation() {
    run(async {
        for (stock, kind) in [(false, "consu"), (true, "service"), (true, "consu")] {
            let (db, installed) = cloned_sales(stock).await;
            let mut tx = erp_testkit::begin_audited_fixture(&installed, SUPERUSER_ID)
                .await
                .unwrap();
            admin(&mut tx).await;
            let salesperson = user(&mut tx, "plain-order-sales", "group_sale_salesman").await;
            let world = world(&mut tx).await;
            let product = product(&mut tx, "Plain sale item", kind).await;
            let (order_id, _, reference) =
                order_with_product(&mut tx, &world, salesperson, product, RawVals::new()).await;
            if stock && kind == "consu" {
                // With no configured route, base confirmation also serves an ordinary goods order.
                tx.execute(
                    "UPDATE stock_warehouse SET delivery_route_id = NULL WHERE company_id = $1",
                    &[&world.company],
                )
                .await
                .unwrap();
            } else if stock {
                // Leave the configured route attached but unusable. Services never resolve it.
                tx.execute(
                    "UPDATE stock_rule SET active = false WHERE warehouse_id IN
                     (SELECT id FROM stock_warehouse WHERE company_id = $1)",
                    &[&world.company],
                )
                .await
                .unwrap();
            }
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
            order
                .call::<(), ()>(&mut tx, "action_confirm", ())
                .await
                .unwrap();
            assert_eq!(text(&mut tx, &order, "state").await, "sale");
            if stock {
                assert!(orm.registry().model("sale.stock.delivery.link").is_some());
                assert_eq!(transfers(&mut tx, &reference).await, 0);
            } else {
                assert!(orm.registry().model("sale.stock.delivery.link").is_none());
            }
            tx.rollback().await.unwrap();
            drop(tx);
            db.cleanup().await.unwrap();
        }
    });
}

#[test]
fn upgrading_installed_sales_and_stock_leaves_bridge_for_explicit_install() {
    run(async {
        let (db, installed) = cloned_sales(true).await;
        assert!(
            installed
                .registry()
                .model("sale.stock.delivery.link")
                .is_some()
        );
        drop(installed);

        let system = system_with_stock(&db, true);
        let env = system.system_env(Context::new());
        let bridge = [ModuleName::new("sale_stock").unwrap()];
        let removed = Box::pin(system.button_immediate_uninstall(&env, &bridge))
            .await
            .unwrap();
        assert!(removed.post_commit.is_clean(), "{:?}", removed.post_commit);
        assert!(
            removed
                .orm
                .registry()
                .model("sale.stock.delivery.link")
                .is_none()
        );
        let mut tx = removed.orm.begin(SUPERUSER_ID).await.unwrap();
        let world = world(&mut tx).await;
        let goods = product(&mut tx, "Existing installation item", "consu").await;
        let order = new_order(&mut tx, &world).await;
        let order_id = order.ids()[0];
        let reference = text(&mut tx, &order, "name").await;
        tx.env()
            .records("sale.order.line")
            .unwrap()
            .create(
                &mut tx,
                vec![
                    RawVals::new()
                        .set_cell("order_id", Cell::Id(order_id))
                        .set_cell("product_id", Cell::Id(goods))
                        .set_cell("product_uom_qty", Cell::Decimal(Decimal::ONE)),
                ],
            )
            .await
            .unwrap();
        tx.commit().await.unwrap();
        drop(tx);
        drop(removed);

        let modules = ["sale", "stock", "stock_account"].map(|name| ModuleName::new(name).unwrap());
        let upgraded = Box::pin(system.button_immediate_upgrade(&env, &modules))
            .await
            .unwrap();
        assert!(
            upgraded.post_commit.is_clean(),
            "{:?}",
            upgraded.post_commit
        );
        assert!(
            upgraded
                .orm
                .registry()
                .model("sale.stock.delivery.link")
                .is_none()
        );
        drop(upgraded);

        let installed = Box::pin(system.button_immediate_install(&env, &bridge))
            .await
            .unwrap();
        assert!(
            installed.post_commit.is_clean(),
            "{:?}",
            installed.post_commit
        );
        assert!(
            installed
                .orm
                .registry()
                .model("sale.stock.delivery.link")
                .is_some()
        );
        let mut tx = installed.orm.begin(SUPERUSER_ID).await.unwrap();
        let order = tx
            .env()
            .records("sale.order")
            .unwrap()
            .browse([order_id])
            .unwrap();
        assert_eq!(text(&mut tx, &order, "state").await, "draft");
        order
            .call::<(), ()>(&mut tx, "action_confirm", ())
            .await
            .unwrap();
        assert_eq!(transfers(&mut tx, &reference).await, 1);
        tx.rollback().await.unwrap();
        drop(tx);
        db.cleanup().await.unwrap();
    });
}

#[test]
fn salesperson_selects_the_warehouse_when_configured_routes_are_ambiguous() {
    run(async {
        let (db, installed) = cloned_sales(true).await;
        let mut tx = erp_testkit::begin_audited_fixture(&installed, SUPERUSER_ID)
            .await
            .unwrap();
        admin(&mut tx).await;
        let salesperson = user(&mut tx, "delivery-warehouse-sales", "group_sale_salesman").await;
        let world = world(&mut tx).await;
        let original = tx
            .query(
                "SELECT id FROM stock_warehouse
             WHERE company_id = $1 AND active AND delivery_route_id IS NOT NULL",
                &[&world.company],
            )
            .await
            .unwrap()[0]
            .get::<_, i64>(0);
        let warehouse = tx
            .env()
            .with_company(world.company)
            .unwrap()
            .records("stock.warehouse")
            .unwrap()
            .create(
                &mut tx,
                vec![
                    RawVals::new()
                        .set_cell("name", Cell::Str("Second Shipping Warehouse".into()))
                        .set_cell("code", Cell::Str("SHP2".into()))
                        .set_cell("company_id", Cell::Id(world.company)),
                ],
            )
            .await
            .unwrap();
        let warehouse_id = warehouse.ids()[0];
        // The second warehouse ships in two steps.
        advanced_routes(&mut tx, world.company).await;
        warehouse
            .write(
                &mut tx,
                RawVals::new().set_cell("delivery_steps", Cell::Str("pick_ship".into())),
            )
            .await
            .unwrap();
        let operation = many2one(&mut tx, &warehouse, "out_type_id").await.unwrap();
        let goods = product(&mut tx, "Warehouse choice goods", "consu").await;
        let (order_id, _, reference) =
            order_with_product(&mut tx, &world, salesperson, goods, RawVals::new()).await;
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
            ErrorKind::UserError,
            "Choose the sales order's warehouse when its company does not have exactly one configured delivery warehouse.",
        );
        assert_eq!(text(&mut tx, &order, "state").await, "draft");
        assert_eq!(transfers(&mut tx, &reference).await, 0);
        assert_eq!(
            offered_warehouses(&mut tx, world.company).await,
            [original, warehouse_id],
            "the quotation offers every warehouse that can ship"
        );
        write(
            &mut tx,
            &order,
            RawVals::new().set_cell("warehouse_id", Cell::Id(warehouse_id)),
        )
        .await
        .unwrap();
        assert_eq!(
            many2one(&mut tx, &order, "warehouse_id").await,
            Some(warehouse_id)
        );
        order
            .call::<(), ()>(&mut tx, "action_confirm", ())
            .await
            .unwrap();
        refused_exact(
            order
                .write(
                    &mut tx,
                    RawVals::new().set_cell("warehouse_id", Cell::Id(original)),
                )
                .await,
            ErrorKind::UserError,
            "The sales warehouse can be changed only on an editable quotation without a delivery.",
        );
        assert_eq!(
            many2one(&mut tx, &order, "warehouse_id").await,
            Some(warehouse_id)
        );
        let row = tx
            .query(
                "SELECT p.picking_type_id FROM stock_picking p
                 JOIN sale_stock_delivery_link l ON l.picking_id = p.id WHERE l.order_id = $1",
                &[&order_id],
            )
            .await
            .unwrap();
        assert_eq!(row.len(), 1);
        assert_eq!(row[0].get::<_, i64>(0), operation);
        tx.rollback().await.unwrap();
        drop(tx);
        db.cleanup().await.unwrap();
    });
}

/// The warehouses that the sales order form lists for a quotation of `company`, by id.
async fn offered_warehouses(tx: &mut Transaction, company: i64) -> Vec<i64> {
    use erp_sdk::expr::{EvalContext, ExprValue, eval_ast, wire::ValidatedAst};
    use serde_json::json;

    fn plain(value: &ExprValue) -> serde_json::Value {
        match value {
            ExprValue::Bool(value) => json!(value),
            ExprValue::Int(value) => json!(value),
            ExprValue::Str(value) => json!(value),
            ExprValue::List(items) | ExprValue::Tuple(items) => items.iter().map(plain).collect(),
            other => panic!("a warehouse domain holds {other:?}"),
        }
    }

    let form = erp_addon_web::metadata_test_support::test_get_views(
        &tx.env(),
        tx,
        "sale.order",
        vec![Value::list([Value::False, Value::str("form")])],
        32 * 1024 * 1024,
    )
    .await
    .unwrap();
    let form = serde_json::to_value(form).unwrap();
    let field = form["views"][0]["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|node| node["field"]["name"] == "warehouse_id")
        .expect("the form shows the warehouse");
    let domain = serde_json::to_vec(&field["options"]["domain"]).unwrap();
    let domain = eval_ast(
        ValidatedAst::from_json(&domain).unwrap().as_expr(),
        &EvalContext::standard().with_var("company_id", ExprValue::Int(company)),
    )
    .unwrap();
    let mut offered = tx
        .env()
        .records("stock.warehouse")
        .unwrap()
        .search(tx, &erp_sdk::Domain::from_json(&plain(&domain)).unwrap())
        .await
        .unwrap()
        .ids();
    offered.sort_unstable();
    offered
}

#[test]
fn generated_shipments_ignore_saved_inventory_defaults() {
    run(async {
        let (db, installed) = cloned_sales(true).await;
        let mut tx = erp_testkit::begin_audited_fixture(&installed, SUPERUSER_ID)
            .await
            .unwrap();
        admin(&mut tx).await;
        let env = tx.env();
        for group in [
            "stock.group_stock_tracking_owner",
            "stock.group_stock_tracking_lot",
        ] {
            erp_addon_base::ir_config_setting::toggle_group(&env, &mut tx, group, true)
                .await
                .unwrap();
        }
        let salesperson = user(&mut tx, "delivery-default-sales", "group_sale_salesman").await;
        let inventory = user(&mut tx, "delivery-default-stock", "group_sale_salesman").await;
        let inventory_group = xmlid(&mut tx, "stock", "group_stock_user").await;
        let operator = tx
            .env()
            .records("res.users")
            .unwrap()
            .browse([inventory])
            .unwrap();
        write(
            &mut tx,
            &operator,
            RawVals::new().set_commands("group_ids", [Command::link(id(inventory_group))]),
        )
        .await
        .unwrap();
        let world = world(&mut tx).await;
        let owner = partner(
            &mut tx,
            RawVals::new().set_cell("name", Cell::Str("Default stock owner".into())),
        )
        .await;
        let goods = product(&mut tx, "Default boundary goods", "consu").await;
        let (order_id, _, reference) =
            order_with_product(&mut tx, &world, salesperson, goods, RawVals::new()).await;
        let row = tx
            .query(
                "SELECT w.lot_stock_id, t.id, t.default_location_dest_id
             FROM stock_warehouse w JOIN stock_picking_type t ON t.id = w.out_type_id
             WHERE w.company_id = $1",
                &[&world.company],
            )
            .await
            .unwrap();
        let stock_location = row[0].get::<_, i64>(0);
        let common = RawVals::new()
            .set_cell("company_id", Cell::Id(world.company))
            .set_cell("location_id", Cell::Id(stock_location))
            .set_cell("picking_type_id", Cell::Id(row[0].get(1)))
            .set_cell("location_dest_id", Cell::Id(row[0].get(2)));
        let move_vals = common
            .clone()
            .set_cell("product_id", Cell::Id(goods))
            .set_cell("product_uom_qty", Cell::Decimal(Decimal::ONE));
        let scope = tx.env().with_company(world.company).unwrap();
        let earlier_move = scope
            .records("stock.move")
            .unwrap()
            .create(&mut tx, vec![move_vals.clone()])
            .await
            .unwrap()
            .ids()[0];
        let package = scope
            .records("stock.package")
            .unwrap()
            .create(
                &mut tx,
                vec![RawVals::new().set_cell("name", Cell::Str("Default result package".into()))],
            )
            .await
            .unwrap()
            .ids()[0];
        use erp_addon_stock::quant_engine::{QuantChange, QuantKey, apply_quant_changes};
        apply_quant_changes(
            &mut tx,
            &[QuantChange::new(
                QuantKey::new(world.company, goods, stock_location),
                Decimal::from(5),
                Decimal::ZERO,
            )],
        )
        .await
        .unwrap();
        for (model, field, value) in [
            ("stock.picking", "owner_id", Value::Int(owner)),
            (
                "stock.move",
                "origin_returned_move_id",
                Value::Int(earlier_move),
            ),
            ("stock.move", "restrict_partner_id", Value::Int(owner)),
            ("stock.move", "price_unit", Value::Int(17)),
            ("stock.move.line", "result_package_id", Value::Int(package)),
        ] {
            erp_orm::ir_default::set(
                &mut tx,
                &scope,
                model,
                field,
                &value,
                None,
                Some(id(world.company)),
                None,
            )
            .await
            .unwrap();
        }
        erp_orm::ir_default::set(
            &mut tx,
            &scope,
            "stock.move",
            "price_unit",
            &Value::Int(29),
            Some(id(salesperson)),
            Some(id(world.company)),
            None,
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
        order
            .call::<(), ()>(&mut tx, "action_confirm", ())
            .await
            .unwrap();
        let rows = tx
            .query(
                "SELECT p.owner_id, m.origin_returned_move_id, m.restrict_partner_id, m.price_unit,
                    l.quantity, l.result_package_id
             FROM stock_picking p JOIN stock_move m ON m.picking_id = p.id
             LEFT JOIN stock_move_line l ON l.move_id = m.id WHERE p.origin = $1",
                &[&reference],
            )
            .await
            .unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].get::<_, Option<i64>>(0), None, "shipment owner");
        assert_eq!(rows[0].get::<_, Option<i64>>(1), None, "return origin");
        assert_eq!(rows[0].get::<_, Option<i64>>(2), None, "owner restriction");
        assert_eq!(
            rows[0].get::<_, Option<Decimal>>(3),
            None,
            "manually set stock price"
        );
        assert_eq!(
            rows[0].get::<_, Option<Decimal>>(4),
            Some(Decimal::from(3)),
            "normal reservation"
        );
        assert_eq!(
            rows[0].get::<_, Option<i64>>(5),
            None,
            "reservation package"
        );
        tx.commit().await.unwrap();
        drop(tx);

        let mut tx = orm.begin(UserId::new(inventory).unwrap()).await.unwrap();
        let scope = tx.env().with_company(world.company).unwrap();
        let picking = scope
            .records("stock.picking")
            .unwrap()
            .create(&mut tx, vec![common])
            .await
            .unwrap();
        assert_eq!(many2one(&mut tx, &picking, "owner_id").await, Some(owner));
        let movement = scope
            .records("stock.move")
            .unwrap()
            .create(
                &mut tx,
                vec![move_vals.set_cell("picking_id", Cell::Id(picking.ids()[0]))],
            )
            .await
            .unwrap();
        assert_eq!(
            many2one(&mut tx, &movement, "origin_returned_move_id").await,
            Some(earlier_move)
        );
        assert_eq!(
            many2one(&mut tx, &movement, "restrict_partner_id").await,
            Some(owner)
        );
        assert_eq!(
            movement.cell(&mut tx, "price_unit").await.unwrap(),
            Cell::Decimal(Decimal::from(17))
        );
        let line_defaults = scope
            .records("stock.move.line")
            .unwrap()
            .default_get(&mut tx, &["result_package_id"])
            .await
            .unwrap();
        assert_eq!(
            line_defaults.get("result_package_id"),
            Some(&Value::Int(package))
        );
        tx.rollback().await.unwrap();
        drop(tx);
        db.cleanup().await.unwrap();
    });
}

#[test]
fn delivered_policy_invoices_only_the_completed_direct_shipment() {
    short_sales_delivery(false, false);
}

#[test]
fn completed_backorder_reopens_only_the_remaining_sales_quantity() {
    short_sales_delivery(true, false);
}

#[test]
fn reducing_a_partly_delivered_sale_updates_only_the_open_backorder() {
    reduce_backorder(false);
}

#[test]
fn reducing_a_replenished_backorder_releases_excess_stock() {
    reduce_backorder(true);
}

fn reduce_backorder(replenish: bool) {
    run(async move {
        use erp_addon_stock::quant_engine::{QuantChange, QuantKey, apply_quant_changes};

        let (db, installed) = cloned_sales_with_pool(8, true).await;
        let mut tx = erp_testkit::begin_audited_fixture(&installed, SUPERUSER_ID)
            .await
            .unwrap();
        admin(&mut tx).await;
        let world = world(&mut tx).await;
        let env = tx.env().with_company(world.company).unwrap();
        let salesperson = user(&mut tx, "backorder-sales", "group_sale_salesman").await;
        let goods = product(&mut tx, "Backordered goods", "consu").await;
        env.records("product.product")
            .unwrap()
            .browse([goods])
            .unwrap()
            .write(
                &mut tx,
                RawVals::new().set_cell("invoice_policy", Cell::Str("delivery".into())),
            )
            .await
            .unwrap();
        let (order_id, line_id, _) =
            order_with_product(&mut tx, &world, salesperson, goods, RawVals::new()).await;
        let quantity =
            |n: i64| RawVals::new().set_cell("product_uom_qty", Cell::Decimal(Decimal::from(n)));
        let line = env
            .records("sale.order.line")
            .unwrap()
            .browse([line_id])
            .unwrap();
        write(&mut tx, &line, quantity(if replenish { 11 } else { 10 }))
            .await
            .unwrap();
        let warehouse = tx
            .query(
                "SELECT lot_stock_id, out_type_id FROM stock_warehouse WHERE company_id=$1",
                &[&world.company],
            )
            .await
            .unwrap();
        let (location, operation): (i64, i64) = (warehouse[0].get(0), warehouse[0].get(1));
        env.records("stock.picking.type")
            .unwrap()
            .browse([operation])
            .unwrap()
            .write(
                &mut tx,
                RawVals::new().set_cell("create_backorder", Cell::Str("always".into())),
            )
            .await
            .unwrap();
        let supply = |units: i64| {
            QuantChange::new(
                QuantKey::new(world.company, goods, location),
                Decimal::from(units),
                Decimal::ZERO,
            )
        };
        apply_quant_changes(&mut tx, &[supply(4)]).await.unwrap();
        let order = env
            .records("sale.order")
            .unwrap()
            .browse([order_id])
            .unwrap();
        act(&mut tx, &order, "action_confirm").await.unwrap();
        let picking = order.related(&mut tx, "direct_delivery_id").await.unwrap();
        if replenish {
            write(&mut tx, &line, quantity(10)).await.unwrap();
            let movement = picking.related(&mut tx, "move_ids").await.unwrap();
            assert_eq!(
                movement.cell(&mut tx, "product_uom_qty").await.unwrap(),
                Cell::Decimal(Decimal::from(10))
            );
        }
        act(&mut tx, &picking, "action_assign").await.unwrap();
        act(&mut tx, &picking, "button_validate").await.unwrap();
        let picking_id = picking.ids()[0];
        if replenish {
            let child: i64 = tx
                .query(
                    "SELECT id FROM stock_picking WHERE backorder_id=$1",
                    &[&picking_id],
                )
                .await
                .unwrap()[0]
                .get(0);
            let child = env
                .records("stock.picking")
                .unwrap()
                .browse([child])
                .unwrap();
            apply_quant_changes(&mut tx, &[supply(6)]).await.unwrap();
            act(&mut tx, &child, "action_assign").await.unwrap();
            let movement = child.related(&mut tx, "move_ids").await.unwrap();
            let picked = |yes| RawVals::new().set_cell("picked", Cell::Bool(yes));
            write(&mut tx, &movement, picked(true)).await.unwrap();
            refused(
                write(&mut tx, &line, quantity(8)).await,
                ErrorKind::UserError,
                "Unpick",
            );
            write(&mut tx, &movement, picked(false)).await.unwrap();
        }
        tx.commit().await.unwrap();
        drop(tx);

        let orm = policy_orm(&db, &installed).await;
        let mut tx = orm.begin(UserId::new(salesperson).unwrap()).await.unwrap();
        let line = tx
            .env()
            .records("sale.order.line")
            .unwrap()
            .browse([line_id])
            .unwrap();
        let demand = "SELECT m.state, m.product_uom_qty, m.quantity FROM stock_move m
                      JOIN stock_picking p ON p.id=m.picking_id
                      WHERE p.id=$1 OR p.backorder_id=$1 ORDER BY p.id";
        let before = tx.query(demand, &[&picking_id]).await.unwrap();
        assert_eq!(before.len(), 2);
        assert_eq!(before[1].get::<_, Decimal>(1), Decimal::from(6));
        assert_eq!(
            before[1].get::<_, Decimal>(2),
            Decimal::from(if replenish { 6 } else { 0 })
        );
        refused(
            write(&mut tx, &line, quantity(3)).await,
            ErrorKind::UserError,
            "cannot go below what was delivered or invoiced",
        );
        write(&mut tx, &line, quantity(8)).await.unwrap();
        let after = tx.query(demand, &[&picking_id]).await.unwrap();
        assert_eq!(after.len(), 2);
        assert_eq!(after[0].get::<_, String>(0), "done");
        assert_eq!(after[0].get::<_, Decimal>(1), Decimal::from(4));
        assert_eq!(after[1].get::<_, Decimal>(1), Decimal::from(4));
        assert_eq!(
            after[1].get::<_, Decimal>(2),
            Decimal::from(if replenish { 4 } else { 0 })
        );
        assert_eq!(
            line.cell(&mut tx, "qty_delivered").await.unwrap(),
            Cell::Decimal(Decimal::from(4))
        );
        write(&mut tx, &line, quantity(4)).await.unwrap();
        let closed = tx.query(demand, &[&picking_id]).await.unwrap();
        assert_eq!(closed[0].get::<_, String>(0), "done");
        assert_eq!(closed[1].get::<_, String>(0), "cancel");
        assert_eq!(closed[1].get::<_, Decimal>(2), Decimal::ZERO);
        let reserved: Decimal = tx.query(
            "SELECT COALESCE(sum(reserved_quantity), 0) FROM stock_quant WHERE product_id=$1 AND location_id=$2",
            &[&goods, &location],
        ).await.unwrap()[0].get(0);
        assert_eq!(reserved, Decimal::ZERO);
        tx.rollback().await.unwrap();
        drop(tx);
        db.cleanup().await.unwrap();
    });
}

#[test]
fn open_delivery_keeps_its_product_and_unit_before_shipping() {
    run(async move {
        let (db, installed) = cloned_sales(true).await;
        let mut tx = erp_testkit::begin_audited_fixture(&installed, SUPERUSER_ID)
            .await
            .unwrap();
        admin(&mut tx).await;
        let world = world(&mut tx).await;
        let salesperson = user(&mut tx, "identity-sales", "group_sale_salesman").await;
        let goods = product(&mut tx, "Shipping cartons", "consu").await;
        let other = product(&mut tx, "Mailing bags", "consu").await;
        let dozen = xmlid(&mut tx, "uom", "product_uom_dozen").await;
        allow_packaging(&mut tx, goods, dozen).await;
        let (order_id, line_id, _) =
            order_with_product(&mut tx, &world, salesperson, other, RawVals::new()).await;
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
        let line = tx
            .env()
            .records("sale.order.line")
            .unwrap()
            .browse([line_id])
            .unwrap();
        let unit = many2one(&mut tx, &line, "product_uom_id").await.unwrap();
        let identity = RawVals::new()
            .set_cell("product_id", Cell::Id(goods))
            .set_cell("product_uom_id", Cell::Id(unit));
        // Replacing the product on a quotation is still allowed.
        write(&mut tx, &line, identity.clone()).await.unwrap();
        act(&mut tx, &order, "action_confirm").await.unwrap();

        let increase =
            |vals: RawVals| vals.set_cell("product_uom_qty", Cell::Decimal(Decimal::from(5)));
        for (field, value) in [("product_id", other), ("product_uom_id", dozen)] {
            let change = RawVals::new().set_cell(field, Cell::Id(value));
            for vals in [increase(change.clone()), change] {
                refused_exact(
                    write(&mut tx, &line, vals).await,
                    ErrorKind::UserError,
                    "The product and unit cannot change while this sales order line has an open delivery.",
                );
            }
        }
        let demand = "SELECT l.product_id, l.product_uom_id, l.product_uom_qty, m.product_id, m.uom_id, m.product_uom_qty
                      FROM sale_stock_delivery_move_link link
                      JOIN sale_order_line l ON l.id=link.sale_line_id
                      JOIN stock_move m ON m.id=link.move_id WHERE l.id=$1";
        for expected in [3, 5] {
            if expected == 5 {
                // A form can resubmit the same identity with a real increase.
                write(&mut tx, &line, increase(identity.clone()))
                    .await
                    .unwrap();
            }
            let rows = tx.query(demand, &[&line_id]).await.unwrap();
            assert_eq!(rows.len(), 1);
            for offset in [0usize, 3] {
                assert_eq!(rows[0].get::<_, i64>(offset), goods);
                assert_eq!(rows[0].get::<_, i64>(offset + 1), unit);
                assert_eq!(
                    rows[0].get::<_, Decimal>(offset + 2),
                    Decimal::from(expected)
                );
            }
        }
        tx.rollback().await.unwrap();
        drop(tx);
        db.cleanup().await.unwrap();
    });
}

#[test]
fn increasing_a_partly_delivered_sale_grows_the_open_backorder() {
    run(async move {
        use erp_addon_stock::quant_engine::{QuantChange, QuantKey, apply_quant_changes};

        let (db, installed) = cloned_sales_with_pool(8, true).await;
        let mut tx = erp_testkit::begin_audited_fixture(&installed, SUPERUSER_ID)
            .await
            .unwrap();
        admin(&mut tx).await;
        let world = world(&mut tx).await;
        let env = tx.env().with_company(world.company).unwrap();
        let salesperson = user(&mut tx, "increase-sales", "group_sale_salesman").await;
        let goods = product(&mut tx, "Increased goods", "consu").await;
        env.records("product.product")
            .unwrap()
            .browse([goods])
            .unwrap()
            .write(
                &mut tx,
                RawVals::new().set_cell("invoice_policy", Cell::Str("delivery".into())),
            )
            .await
            .unwrap();
        let (order_id, line_id, _) =
            order_with_product(&mut tx, &world, salesperson, goods, RawVals::new()).await;
        let quantity =
            |n: i64| RawVals::new().set_cell("product_uom_qty", Cell::Decimal(Decimal::from(n)));
        let line = env
            .records("sale.order.line")
            .unwrap()
            .browse([line_id])
            .unwrap();
        write(&mut tx, &line, quantity(10)).await.unwrap();
        let warehouse = tx
            .query(
                "SELECT lot_stock_id, out_type_id FROM stock_warehouse WHERE company_id=$1",
                &[&world.company],
            )
            .await
            .unwrap();
        let (location, operation): (i64, i64) = (warehouse[0].get(0), warehouse[0].get(1));
        env.records("stock.picking.type")
            .unwrap()
            .browse([operation])
            .unwrap()
            .write(
                &mut tx,
                RawVals::new().set_cell("create_backorder", Cell::Str("always".into())),
            )
            .await
            .unwrap();
        apply_quant_changes(
            &mut tx,
            &[QuantChange::new(
                QuantKey::new(world.company, goods, location),
                Decimal::from(4),
                Decimal::ZERO,
            )],
        )
        .await
        .unwrap();
        let order = env
            .records("sale.order")
            .unwrap()
            .browse([order_id])
            .unwrap();
        act(&mut tx, &order, "action_confirm").await.unwrap();
        let picking = order.related(&mut tx, "direct_delivery_id").await.unwrap();
        act(&mut tx, &picking, "action_assign").await.unwrap();
        act(&mut tx, &picking, "button_validate").await.unwrap();
        let picking_id = picking.ids()[0];
        tx.commit().await.unwrap();
        drop(tx);

        let orm = policy_orm(&db, &installed).await;
        let mut tx = orm.begin(UserId::new(salesperson).unwrap()).await.unwrap();
        let line = tx
            .env()
            .records("sale.order.line")
            .unwrap()
            .browse([line_id])
            .unwrap();
        let demand = "SELECT m.state, m.product_uom_qty, m.quantity FROM stock_move m
                      JOIN stock_picking p ON p.id=m.picking_id
                      WHERE p.id=$1 OR p.backorder_id=$1 ORDER BY p.id";
        let reserved = "SELECT COALESCE(sum(reserved_quantity), 0) FROM stock_quant
                        WHERE product_id=$1 AND location_id=$2";

        let before = tx.query(demand, &[&picking_id]).await.unwrap();
        assert_eq!(before.len(), 2);
        assert_eq!(before[1].get::<_, Decimal>(1), Decimal::from(6));

        write(&mut tx, &line, quantity(12)).await.unwrap();
        let grown = tx.query(demand, &[&picking_id]).await.unwrap();
        assert_eq!(grown.len(), 2);
        assert_eq!(grown[0].get::<_, String>(0), "done");
        assert_eq!(grown[0].get::<_, Decimal>(1), Decimal::from(4));
        assert_ne!(grown[1].get::<_, String>(0), "done");
        assert_eq!(grown[1].get::<_, Decimal>(1), Decimal::from(8));
        assert_eq!(
            line.cell(&mut tx, "qty_delivered").await.unwrap(),
            Cell::Decimal(Decimal::from(4))
        );
        let reserved_now: Decimal =
            tx.query(reserved, &[&goods, &location]).await.unwrap()[0].get(0);
        assert_eq!(reserved_now, Decimal::ZERO);

        write(&mut tx, &line, quantity(12)).await.unwrap();
        let retried = tx.query(demand, &[&picking_id]).await.unwrap();
        assert_eq!(retried[1].get::<_, Decimal>(1), Decimal::from(8));

        write(&mut tx, &line, quantity(4)).await.unwrap();
        write(&mut tx, &line, quantity(12)).await.unwrap();
        let closed = tx.query(demand, &[&picking_id]).await.unwrap();
        assert_eq!(closed[0].get::<_, String>(0), "done");
        assert_eq!(closed[1].get::<_, String>(0), "cancel");
        // The closed backorder is not revived: the missing units leave on a new transfer.
        let next: i64 = tx
            .query(
                "SELECT max(picking_id) FROM sale_stock_delivery_link WHERE order_id=$1",
                &[&order_id],
            )
            .await
            .unwrap()[0]
            .get(0);
        assert_ne!(next, picking_id);
        let next = tx.query(demand, &[&next]).await.unwrap();
        assert_eq!(next.len(), 1);
        assert_eq!(next[0].get::<_, Decimal>(1), Decimal::from(8));
        tx.rollback().await.unwrap();
        drop(tx);
        db.cleanup().await.unwrap();
    });
}

/// A confirmed order of 10 whose outbound operation reserves by `method`. The warehouse holds 4
/// units, 4 go out on validation, and the backorder keeps 6 open. Then `restock` units arrive as
/// free stock. Returns the salesperson, the line, the product, the stock location and the
/// delivered transfer.
async fn delivered_with_reservation(
    installed: &Orm,
    method: &str,
    restock: i64,
) -> (i64, i64, i64, i64, i64) {
    use erp_addon_stock::quant_engine::{QuantChange, QuantKey, apply_quant_changes};

    let mut tx = erp_testkit::begin_audited_fixture(installed, SUPERUSER_ID)
        .await
        .unwrap();
    admin(&mut tx).await;
    let world = world(&mut tx).await;
    let env = tx.env().with_company(world.company).unwrap();
    let salesperson = user(&mut tx, "reserve-sales", "group_sale_salesman").await;
    let goods = product(&mut tx, "Reserved goods", "consu").await;
    env.records("product.product")
        .unwrap()
        .browse([goods])
        .unwrap()
        .write(
            &mut tx,
            RawVals::new().set_cell("invoice_policy", Cell::Str("delivery".into())),
        )
        .await
        .unwrap();
    let (order_id, line_id, _) =
        order_with_product(&mut tx, &world, salesperson, goods, RawVals::new()).await;
    let line = env
        .records("sale.order.line")
        .unwrap()
        .browse([line_id])
        .unwrap();
    write(
        &mut tx,
        &line,
        RawVals::new().set_cell("product_uom_qty", Cell::Decimal(Decimal::from(10))),
    )
    .await
    .unwrap();
    let warehouse = tx
        .query(
            "SELECT lot_stock_id, out_type_id FROM stock_warehouse WHERE company_id=$1",
            &[&world.company],
        )
        .await
        .unwrap();
    let (location, operation): (i64, i64) = (warehouse[0].get(0), warehouse[0].get(1));
    env.records("stock.picking.type")
        .unwrap()
        .browse([operation])
        .unwrap()
        .write(
            &mut tx,
            RawVals::new()
                .set_cell("create_backorder", Cell::Str("always".into()))
                .set_cell("reservation_method", Cell::Str(method.into())),
        )
        .await
        .unwrap();
    apply_quant_changes(
        &mut tx,
        &[QuantChange::new(
            QuantKey::new(world.company, goods, location),
            Decimal::from(4),
            Decimal::ZERO,
        )],
    )
    .await
    .unwrap();
    let order = env
        .records("sale.order")
        .unwrap()
        .browse([order_id])
        .unwrap();
    act(&mut tx, &order, "action_confirm").await.unwrap();
    let picking = order.related(&mut tx, "direct_delivery_id").await.unwrap();
    act(&mut tx, &picking, "action_assign").await.unwrap();
    act(&mut tx, &picking, "button_validate").await.unwrap();
    let picking_id = picking.ids()[0];
    apply_quant_changes(
        &mut tx,
        &[QuantChange::new(
            QuantKey::new(world.company, goods, location),
            Decimal::from(restock),
            Decimal::ZERO,
        )],
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    drop(tx);
    (salesperson, line_id, goods, location, picking_id)
}

/// The open backorder's demand and reserved quantity, and the free stock on the location.
async fn open_backorder_counts(
    tx: &mut Transaction,
    picking_id: i64,
    goods: i64,
    location: i64,
) -> (Decimal, Decimal, Decimal) {
    let rows = tx
        .query(
            "SELECT m.product_uom_qty, m.quantity FROM stock_move m
             JOIN stock_picking p ON p.id=m.picking_id
             WHERE p.id=$1 OR p.backorder_id=$1 ORDER BY p.id",
            &[&picking_id],
        )
        .await
        .unwrap();
    assert_eq!(rows.len(), 2, "one delivered and one open backorder move");
    let demand: Decimal = rows[1].get(0);
    let reserved: Decimal = rows[1].get(1);
    let free: Decimal = tx
        .query(
            "SELECT COALESCE(sum(quantity - reserved_quantity), 0) FROM stock_quant
             WHERE product_id=$1 AND location_id=$2",
            &[&goods, &location],
        )
        .await
        .unwrap()[0]
        .get(0);
    (demand, reserved, free)
}

#[test]
fn manual_reservation_increase_keeps_the_new_units_unreserved() {
    run(async move {
        let (db, installed) = cloned_sales_with_pool(8, true).await;
        let (salesperson, line_id, goods, location, picking_id) =
            delivered_with_reservation(&installed, "manual", 8).await;
        let orm = policy_orm(&db, &installed).await;
        let mut tx = orm.begin(UserId::new(salesperson).unwrap()).await.unwrap();
        let (demand, reserved, free) =
            open_backorder_counts(&mut tx, picking_id, goods, location).await;
        assert_eq!(demand, Decimal::from(6));
        assert_eq!(reserved, Decimal::ZERO);
        assert_eq!(free, Decimal::from(8));
        let line = tx
            .env()
            .records("sale.order.line")
            .unwrap()
            .browse([line_id])
            .unwrap();
        write(
            &mut tx,
            &line,
            RawVals::new().set_cell("product_uom_qty", Cell::Decimal(Decimal::from(12))),
        )
        .await
        .unwrap();
        let (demand, reserved, free) =
            open_backorder_counts(&mut tx, picking_id, goods, location).await;
        assert_eq!(demand, Decimal::from(8));
        assert_eq!(
            reserved,
            Decimal::ZERO,
            "manual reservation must not reserve"
        );
        assert_eq!(free, Decimal::from(8));
        tx.rollback().await.unwrap();
        drop(tx);
        db.cleanup().await.unwrap();
    });
}

#[test]
fn at_confirm_reservation_increase_reserves_the_new_units_from_free_stock() {
    run(async move {
        let (db, installed) = cloned_sales_with_pool(8, true).await;
        let (salesperson, line_id, goods, location, picking_id) =
            delivered_with_reservation(&installed, "at_confirm", 8).await;
        let orm = policy_orm(&db, &installed).await;
        let mut tx = orm.begin(UserId::new(salesperson).unwrap()).await.unwrap();
        let line = tx
            .env()
            .records("sale.order.line")
            .unwrap()
            .browse([line_id])
            .unwrap();
        write(
            &mut tx,
            &line,
            RawVals::new().set_cell("product_uom_qty", Cell::Decimal(Decimal::from(12))),
        )
        .await
        .unwrap();
        let (demand, reserved, free) =
            open_backorder_counts(&mut tx, picking_id, goods, location).await;
        assert_eq!(demand, Decimal::from(8));
        assert_eq!(reserved, Decimal::from(8));
        assert_eq!(free, Decimal::ZERO);
        tx.rollback().await.unwrap();
        drop(tx);
        db.cleanup().await.unwrap();
    });
}

#[test]
fn ask_shows_the_transfer_before_keeping_its_backorder() {
    short_sales_delivery(true, true);
}

#[test]
fn ask_can_close_the_remainder_without_a_backorder() {
    short_sales_delivery(false, true);
}

fn short_sales_delivery(always: bool, ask: bool) {
    run(async move {
        let (db, orm) = cloned_sales_with_pool(8, true).await;
        let mut tx = erp_testkit::begin_audited_fixture(&orm, SUPERUSER_ID)
            .await
            .unwrap();
        admin(&mut tx).await;
        let world = world(&mut tx).await;
        let env = tx.env().with_company(world.company).unwrap();
        let (income, journal) = super::lines::invoice_chart(&mut tx, &env, world.company).await;
        let salesperson = user(&mut tx, "delivery-invoicing", "group_sale_salesman").await;
        let goods = product(&mut tx, "Delivered goods", "consu").await;
        let sku = env
            .records("product.product")
            .unwrap()
            .browse([goods])
            .unwrap();
        sku.write(
            &mut tx,
            RawVals::new().set_cell("invoice_policy", Cell::Str("delivery".into())),
        )
        .await
        .unwrap();
        let (order_id, line_id, _) =
            order_with_product(&mut tx, &world, salesperson, goods, RawVals::new()).await;
        let order = env
            .records("sale.order")
            .unwrap()
            .browse([order_id])
            .unwrap();
        let line = env
            .records("sale.order.line")
            .unwrap()
            .browse([line_id])
            .unwrap();
        let row = &tx
            .query(
                "SELECT lot_stock_id,out_type_id FROM stock_warehouse WHERE company_id=$1",
                &[&world.company],
            )
            .await
            .unwrap()[0];
        let (location, operation): (i64, i64) = (row.get(0), row.get(1));
        env.records("stock.picking.type")
            .unwrap()
            .browse([operation])
            .unwrap()
            .write(
                &mut tx,
                RawVals::new().set_cell(
                    "create_backorder",
                    Cell::Str(
                        if ask {
                            "ask"
                        } else if always {
                            "always"
                        } else {
                            "never"
                        }
                        .into(),
                    ),
                ),
            )
            .await
            .unwrap();
        tx.execute("INSERT INTO stock_quant (company_id,product_id,location_id,quantity,reserved_quantity,in_date) VALUES ($1,$2,$3,2,0,now())", &[&world.company,&goods,&location]).await.unwrap();
        order
            .call::<(), ()>(&mut tx, "action_confirm", ())
            .await
            .unwrap();
        let picking_id: i64 = tx
            .query(
                "SELECT picking_id FROM sale_stock_delivery_link WHERE order_id=$1",
                &[&order_id],
            )
            .await
            .unwrap()[0]
            .get(0);
        let picking = env
            .records("stock.picking")
            .unwrap()
            .browse([picking_id])
            .unwrap();
        // The Delivery button and the way back from the transfer.
        assert_eq!(
            order.cell(&mut tx, "delivery_count").await.unwrap(),
            Cell::Int(1)
        );
        assert_eq!(
            picking.cell(&mut tx, "sale_order_count").await.unwrap(),
            Cell::Int(1)
        );
        let shown: Value = order
            .call(&mut tx, "action_view_delivery", ())
            .await
            .unwrap();
        let shown: Value = order
            .call(&mut tx, "erp_normalize_action_result", (1_u64, shown))
            .await
            .expect("the web action normalizer accepts the delivery action");
        let Value::Json(shown) = shown else {
            panic!("a web action envelope")
        };
        assert_eq!(shown["result"]["kind"], "current_window");
        assert_eq!(shown["result"]["model"], "stock.picking");
        // One transfer, one order: each button opens the form directly.
        assert_eq!(shown["result"]["res_id"], picking_id);
        assert_eq!(shown["result"]["views"].as_array().unwrap().len(), 1);
        assert_eq!(shown["result"]["views"][0]["type"], "form");
        let back: Value = picking
            .call(&mut tx, "action_view_sale_order", ())
            .await
            .unwrap();
        let back: Value = picking
            .call(&mut tx, "erp_normalize_action_result", (1_u64, back))
            .await
            .expect("the web action normalizer accepts the sales order action");
        let Value::Json(back) = back else {
            panic!("a web action envelope")
        };
        assert_eq!(back["result"]["model"], "sale.order");
        assert_eq!(back["result"]["res_id"], order_id);
        assert_eq!(back["result"]["views"][0]["type"], "form");
        picking
            .call::<(), ()>(&mut tx, "action_assign", ())
            .await
            .unwrap();
        assert_eq!(
            line.cell(&mut tx, "qty_delivered").await.unwrap(),
            Cell::Decimal(Decimal::ZERO)
        );
        if always && !ask {
            admission::archived_route_prevents_split(&mut tx, &picking).await;
        }
        let before = order
            .call::<(), Value>(&mut tx, "action_create_draft_invoice", ())
            .await
            .unwrap_err();
        assert_eq!(before.kind(), ErrorKind::UserError);
        if ask {
            for _ in 0..2 {
                let dialog: Value = picking
                    .call(&mut tx, "action_validate_transfer", ())
                    .await
                    .unwrap();
                let result: Value = picking
                    .call(&mut tx, "erp_normalize_action_result", (1_u64, dialog))
                    .await
                    .unwrap();
                let Value::Json(result) = result else {
                    panic!("backorder action");
                };
                assert_eq!(result["result"]["kind"], "window");
                assert_eq!(result["result"]["res_id"], picking_id);
                assert_eq!(
                    line.cell(&mut tx, "qty_delivered").await.unwrap(),
                    Cell::Decimal(Decimal::ZERO)
                );
                let count: i64 = tx
                    .query(
                        "SELECT COUNT(*) FROM stock_picking WHERE backorder_id=$1",
                        &[&picking_id],
                    )
                    .await
                    .unwrap()[0]
                    .get(0);
                assert_eq!(count, 0);
            }
            let kind = env
                .records("stock.picking.type")
                .unwrap()
                .browse([operation])
                .unwrap();
            kind.write(
                &mut tx,
                RawVals::new().set_cell("create_backorder", Cell::Str("never".into())),
            )
            .await
            .unwrap();
            let stale = picking
                .call::<(), Value>(&mut tx, "action_keep_backorder", ())
                .await
                .unwrap_err();
            assert!(stale.message().contains("no longer needs"), "{stale}");
            assert_eq!(
                line.cell(&mut tx, "qty_delivered").await.unwrap(),
                Cell::Decimal(Decimal::ZERO)
            );
            kind.write(
                &mut tx,
                RawVals::new().set_cell("create_backorder", Cell::Str("ask".into())),
            )
            .await
            .unwrap();
            let choice = if always {
                "action_keep_backorder"
            } else {
                "action_close_remainder"
            };
            // read once more just before, so the value read after is the same transaction's
            assert_eq!(
                order.cell(&mut tx, "delivery_count").await.unwrap(),
                Cell::Int(1)
            );
            let result: Value = picking.call(&mut tx, choice, ()).await.unwrap();
            let result: Value = picking
                .call(&mut tx, "erp_normalize_action_result", (1_u64, result))
                .await
                .unwrap();
            let Value::Json(result) = result else {
                panic!("finished transfer");
            };
            assert_eq!(result["result"]["kind"], "close");
            if !always {
                let count: i64 = tx
                    .query(
                        "SELECT COUNT(*) FROM stock_picking WHERE backorder_id=$1",
                        &[&picking_id],
                    )
                    .await
                    .unwrap()[0]
                    .get(0);
                assert_eq!(count, 0);
            }
        } else {
            assert_eq!(
                order.cell(&mut tx, "delivery_count").await.unwrap(),
                Cell::Int(1)
            );
            picking
                .call::<(), ()>(&mut tx, "button_validate", ())
                .await
                .unwrap();
        }
        assert_eq!(
            line.cell(&mut tx, "qty_delivered").await.unwrap(),
            Cell::Decimal(Decimal::from(2))
        );
        // The backorder counts with its transfer, in the same transaction as the read before;
        // closing the remainder makes none.
        assert_eq!(
            order.cell(&mut tx, "delivery_count").await.unwrap(),
            Cell::Int(if always { 2 } else { 1 })
        );
        assert_eq!(
            line.cell(&mut tx, "qty_to_invoice").await.unwrap(),
            Cell::Decimal(Decimal::from(2))
        );
        let forged = write(
            &mut tx,
            &line,
            RawVals::new().set_cell("qty_delivered", Cell::Decimal(Decimal::from(3))),
        )
        .await
        .unwrap_err();
        assert_eq!(forged.kind(), ErrorKind::Validation);
        let action: Value = order
            .call(&mut tx, "action_create_draft_invoice", ())
            .await
            .unwrap();
        let normalized: Value = order
            .call(&mut tx, "erp_normalize_action_result", (1_u64, action))
            .await
            .unwrap();
        let Value::Json(envelope) = normalized else {
            panic!("invoice action envelope");
        };
        assert_eq!(envelope["result"]["kind"], "window");
        let billed = line.cell(&mut tx, "qty_invoiced").await.unwrap();
        assert_eq!(billed, Cell::Decimal(Decimal::from(2)));
        let retry = order
            .call::<(), Value>(&mut tx, "action_create_draft_invoice", ())
            .await
            .unwrap_err();
        assert_eq!(retry.kind(), ErrorKind::UserError);
        if always {
            let rows = tx.query("SELECT p.id,m.product_uom_qty,m.quantity FROM stock_picking p JOIN stock_move m ON m.picking_id=p.id WHERE p.backorder_id=$1",&[&picking_id]).await.unwrap();
            assert_eq!(rows.len(), 1);
            let child_id: i64 = rows[0].get(0);
            assert_eq!(rows[0].get::<_, Decimal>(1), Decimal::ONE);
            assert_eq!(rows[0].get::<_, Decimal>(2), Decimal::ZERO);
            let replay = picking
                .call::<(), ()>(&mut tx, "button_validate", ())
                .await
                .unwrap_err();
            assert!(replay.message().contains("validated earlier"), "{replay}");
            let child = env
                .records("stock.picking")
                .unwrap()
                .browse([child_id])
                .unwrap();
            assert_eq!(
                child.cell(&mut tx, "sale_order_id").await.unwrap(),
                Cell::Id(order_id)
            );
            let backorder_move = child.related(&mut tx, "move_ids").await.unwrap();
            let forged = write(
                &mut tx,
                &backorder_move,
                RawVals::new().set_cell("backorder_root_move_id", Cell::Id(line_id)),
            )
            .await
            .unwrap_err();
            assert!(forged.message().contains("Original Demand"), "{forged}");
            let reassigned = write(
                &mut tx,
                &backorder_move,
                RawVals::new().set_cell("picking_id", Cell::Null),
            )
            .await
            .unwrap_err();
            assert!(
                reassigned
                    .message()
                    .contains("retains its original product"),
                "{reassigned}"
            );
            let replenished = tx.execute("UPDATE stock_quant SET quantity=quantity+1 WHERE company_id=$1 AND product_id=$2 AND location_id=$3", &[&world.company,&goods,&location]).await.unwrap();
            if replenished == 0 {
                tx.execute("INSERT INTO stock_quant (company_id,product_id,location_id,quantity,reserved_quantity,in_date) VALUES ($1,$2,$3,1,0,now())", &[&world.company,&goods,&location]).await.unwrap();
            }

            for _ in 0..2 {
                child
                    .call::<(), ()>(&mut tx, "action_assign", ())
                    .await
                    .unwrap();
            }
            let reserved=tx.query("SELECT sum(reserved_quantity) FROM stock_quant WHERE company_id=$1 AND product_id=$2 AND location_id=$3",&[&world.company,&goods,&location]).await.unwrap();
            assert_eq!(reserved[0].get::<_, Decimal>(0), Decimal::ONE);
            child
                .call::<(), ()>(&mut tx, "button_validate", ())
                .await
                .unwrap();
            assert_eq!(
                line.cell(&mut tx, "qty_delivered").await.unwrap(),
                Cell::Decimal(Decimal::from(3))
            );
            assert_eq!(
                line.cell(&mut tx, "qty_to_invoice").await.unwrap(),
                Cell::Decimal(Decimal::ONE)
            );
            order
                .call::<(), Value>(&mut tx, "action_create_draft_invoice", ())
                .await
                .unwrap();
            assert_eq!(
                line.cell(&mut tx, "qty_invoiced").await.unwrap(),
                Cell::Decimal(Decimal::from(3))
            );
            tx.rollback().await.unwrap();
            return;
        }
        let unit = many2one(&mut tx, &line, "product_uom_id").await.unwrap();
        env.records("account.move")
            .unwrap()
            .create(
                &mut tx,
                vec![
                    RawVals::new()
                        .set_cell("move_type", Cell::Str("out_refund".into()))
                        .set_cell("partner_id", Cell::Id(world.customer))
                        .set_cell("journal_id", Cell::Id(journal.ids()[0]))
                        .set_commands(
                            "invoice_line_ids",
                            [Command::create(
                                RawVals::new()
                                    .set_cell("product_id", Cell::Id(goods))
                                    .set_cell("sale_line_id", Cell::Id(line_id))
                                    .set_cell("account_id", Cell::Id(income))
                                    .set_cell("product_uom_id", Cell::Id(unit))
                                    .set_cell("quantity", Cell::Decimal(Decimal::ONE))
                                    .set_cell("price_unit", Cell::Decimal(Decimal::ONE)),
                            )],
                        ),
                ],
            )
            .await
            .unwrap();
        assert_eq!(
            line.cell(&mut tx, "qty_to_invoice").await.unwrap(),
            Cell::Decimal(Decimal::ONE)
        );
        let action: Value = picking.call(&mut tx, "action_return", ()).await.unwrap();
        let Value::Map(action) = action else {
            panic!("return action");
        };
        let Value::Int(return_id) = action["res_id"] else {
            panic!("return ID");
        };
        let returned = env
            .records("stock.picking")
            .unwrap()
            .browse([return_id])
            .unwrap();
        let return_move = returned.related(&mut tx, "move_ids").await.unwrap();
        return_move
            .write(
                &mut tx,
                RawVals::new().set_cell("product_uom_qty", Cell::Decimal(Decimal::ONE)),
            )
            .await
            .unwrap();
        returned
            .call::<(), ()>(&mut tx, "action_assign", ())
            .await
            .unwrap();
        returned
            .call::<(), ()>(&mut tx, "button_validate", ())
            .await
            .unwrap();
        assert_eq!(
            line.cell(&mut tx, "qty_delivered").await.unwrap(),
            Cell::Decimal(Decimal::ONE)
        );
        assert_eq!(
            line.cell(&mut tx, "qty_to_invoice").await.unwrap(),
            Cell::Decimal(Decimal::ZERO)
        );
        tx.flush().await.unwrap();
        // A shipped bridge installation before 1.1 has its immutable moves, but its
        // Sales metrics have never been derived from them. Exercise the real upgrader.
        tx.execute("UPDATE sale_order_line SET qty_delivered=0, qty_delivered_method='manual',qty_to_invoice=-1 WHERE id=$1", &[&line_id]).await.unwrap();
        tx.execute(
            "UPDATE ir_module_module SET latest_version='1.0.2' WHERE name='sale_stock'",
            &[],
        )
        .await
        .unwrap();
        tx.commit().await.unwrap();
        drop(tx);
        let system = system_with_stock(&db, true);
        let module = [ModuleName::new("sale_stock").unwrap()];
        for _ in 0..2 {
            let upgraded = Box::pin(
                system.button_immediate_upgrade(&system.system_env(Context::new()), &module),
            )
            .await
            .unwrap();
            assert!(
                upgraded.post_commit.is_clean(),
                "{:?}",
                upgraded.post_commit
            );
            let mut tx = upgraded.orm.begin(SUPERUSER_ID).await.unwrap();
            let line = tx
                .env()
                .records("sale.order.line")
                .unwrap()
                .browse([line_id])
                .unwrap();
            assert_eq!(
                line.cell(&mut tx, "qty_delivered_method").await.unwrap(),
                Cell::Str("stock_move".into())
            );
            assert_eq!(
                line.cell(&mut tx, "qty_delivered").await.unwrap(),
                Cell::Decimal(Decimal::ONE)
            );
            assert_eq!(
                line.cell(&mut tx, "qty_to_invoice").await.unwrap(),
                Cell::Decimal(Decimal::ZERO)
            );
            tx.rollback().await.unwrap();
        }
    });
}

/// Whether the order's Cancel is shown blocked, read fresh.
async fn cancel_blocked(tx: &mut Transaction, order: &Records) -> bool {
    tx.invalidate_records(order, Some(&["cancel_blocked"]))
        .await
        .unwrap();
    order.cell(tx, "cancel_blocked").await.unwrap() == Cell::Bool(true)
}

/// A delivered line keeps its product and unit and does not go below what was delivered; the
/// order with a done delivery shows Cancel blocked and refuses it. A posted invoice blocks Cancel by
/// name and keeps the invoiced quantity; a draft invoice blocks nothing.
#[test]
fn delivered_and_invoiced_sales_keep_what_happened_downstream() {
    run(async move {
        let (db, orm) = cloned_sales_with_pool(8, true).await;
        let mut tx = erp_testkit::begin_audited_fixture(&orm, SUPERUSER_ID)
            .await
            .unwrap();
        admin(&mut tx).await;
        let world = world(&mut tx).await;
        let env = tx.env().with_company(world.company).unwrap();
        super::lines::invoice_chart(&mut tx, &env, world.company).await;
        let salesperson = user(&mut tx, "final-state-sales", "group_sale_salesman").await;
        let goods = product(&mut tx, "Final goods", "consu").await;
        let other = product(&mut tx, "Other goods", "consu").await;
        let (order_id, line_id, reference) =
            order_with_product(&mut tx, &world, salesperson, goods, RawVals::new()).await;
        let order = env
            .records("sale.order")
            .unwrap()
            .browse([order_id])
            .unwrap();
        let line = env
            .records("sale.order.line")
            .unwrap()
            .browse([line_id])
            .unwrap();
        assert!(
            !cancel_blocked(&mut tx, &order).await,
            "a quotation cancels"
        );
        let location: i64 = tx
            .query(
                "SELECT lot_stock_id FROM stock_warehouse WHERE company_id=$1",
                &[&world.company],
            )
            .await
            .unwrap()[0]
            .get(0);
        tx.execute("INSERT INTO stock_quant (company_id,product_id,location_id,quantity,reserved_quantity,in_date) VALUES ($1,$2,$3,3,0,now())", &[&world.company,&goods,&location]).await.unwrap();
        order
            .call::<(), ()>(&mut tx, "action_confirm", ())
            .await
            .unwrap();
        assert!(
            !cancel_blocked(&mut tx, &order).await,
            "an open delivery leaves Cancel to the server's refusal"
        );
        let picking_id: i64 = tx
            .query(
                "SELECT picking_id FROM sale_stock_delivery_link WHERE order_id=$1",
                &[&order_id],
            )
            .await
            .unwrap()[0]
            .get(0);
        let picking = env
            .records("stock.picking")
            .unwrap()
            .browse([picking_id])
            .unwrap();
        picking
            .call::<(), ()>(&mut tx, "action_assign", ())
            .await
            .unwrap();
        picking
            .call::<(), ()>(&mut tx, "button_validate", ())
            .await
            .unwrap();
        assert_eq!(
            line.cell(&mut tx, "qty_delivered").await.unwrap(),
            Cell::Decimal(Decimal::from(3))
        );
        assert!(cancel_blocked(&mut tx, &order).await);
        let kept = order
            .call::<(), ()>(&mut tx, "action_cancel", ())
            .await
            .unwrap_err();
        assert!(
            kept.message().contains("Cancel the linked transfer"),
            "{kept}"
        );
        assert_eq!(text(&mut tx, &order, "state").await, "sale");
        let below = write(
            &mut tx,
            &line,
            RawVals::new().set_cell("product_uom_qty", Cell::Decimal(Decimal::from(2))),
        )
        .await
        .unwrap_err();
        assert_eq!(below.kind(), ErrorKind::UserError, "{below:?}");
        assert!(
            below
                .message()
                .contains("cannot go below what was delivered or invoiced"),
            "{below}"
        );
        assert!(below.message().contains(&reference), "{below}");
        let product_change = write(
            &mut tx,
            &line,
            RawVals::new().set_cell("product_id", Cell::Id(other)),
        )
        .await
        .unwrap_err();
        assert!(
            product_change
                .message()
                .contains("The product of these sales order lines can no longer be changed"),
            "{product_change}"
        );
        let unit = many2one(&mut tx, &line, "product_uom_id").await.unwrap();
        let another_unit: i64 = tx
            .query(
                "SELECT id::int8 FROM uom_uom WHERE id <> $1 ORDER BY id LIMIT 1",
                &[&unit],
            )
            .await
            .unwrap()[0]
            .get(0);
        let unit_change = write(
            &mut tx,
            &line,
            RawVals::new().set_cell("product_uom_id", Cell::Id(another_unit)),
        )
        .await
        .unwrap_err();
        assert!(
            unit_change
                .message()
                .contains("The unit of these sales order lines can no longer be changed"),
            "{unit_change}"
        );
        assert_eq!(
            line.cell(&mut tx, "product_uom_qty").await.unwrap(),
            Cell::Decimal(Decimal::from(3))
        );

        // a service order: a draft invoice blocks nothing, a posted one blocks Cancel by name
        let service = product(&mut tx, "Final service", "service").await;
        let (billed_id, billed_line_id, billed_reference) =
            order_with_product(&mut tx, &world, salesperson, service, RawVals::new()).await;
        let billed = env
            .records("sale.order")
            .unwrap()
            .browse([billed_id])
            .unwrap();
        let billed_line = env
            .records("sale.order.line")
            .unwrap()
            .browse([billed_line_id])
            .unwrap();
        billed
            .call::<(), ()>(&mut tx, "action_confirm", ())
            .await
            .unwrap();
        let _: Value = billed
            .call(&mut tx, "action_create_draft_invoice", ())
            .await
            .unwrap();
        assert!(
            !cancel_blocked(&mut tx, &billed).await,
            "a draft invoice blocks nothing"
        );
        let invoice: i64 = tx
            .query(
                "SELECT DISTINCT l.move_id::int8 FROM sale_invoice_item k \
                 JOIN account_move_line l ON l.id = k.invoice_item_id \
                 WHERE k.sale_line_id = $1",
                &[&billed_line_id],
            )
            .await
            .unwrap()[0]
            .get(0);
        env.records("account.move")
            .unwrap()
            .browse([invoice])
            .unwrap()
            .call::<(), ()>(&mut tx, "action_post", ())
            .await
            .unwrap();
        assert!(cancel_blocked(&mut tx, &billed).await);
        // an onchange snapshot of the order is a new record whose origin is the order
        let snapshot = tx
            .new_record(
                &env.records("sale.order").unwrap(),
                RawVals::new(),
                Some(billed.rec_ids()[0]),
                None,
            )
            .await
            .unwrap();
        assert_eq!(
            snapshot.cell(&mut tx, "cancel_blocked").await.unwrap(),
            Cell::Bool(true),
            "the snapshot of a blocked order"
        );
        let posted = billed
            .call::<(), ()>(&mut tx, "action_cancel", ())
            .await
            .unwrap_err();
        assert_eq!(posted.kind(), ErrorKind::UserError, "{posted:?}");
        assert!(
            posted.message().contains(&format!(
                "The sales order {billed_reference} cannot be cancelled: its invoice"
            )),
            "{posted}"
        );
        assert!(posted.message().contains("is posted"), "{posted}");
        assert_eq!(text(&mut tx, &billed, "state").await, "sale");
        let below_invoiced = write(
            &mut tx,
            &billed_line,
            RawVals::new().set_cell("product_uom_qty", Cell::Decimal(Decimal::ONE)),
        )
        .await
        .unwrap_err();
        assert!(
            below_invoiced
                .message()
                .contains("cannot go below what was delivered or invoiced"),
            "{below_invoiced}"
        );
        assert!(
            below_invoiced.message().contains("3 invoiced")
                && below_invoiced.message().contains("credit"),
            "{below_invoiced}"
        );
        // the floor itself and a raise pass
        for quantity in [3, 4] {
            write(
                &mut tx,
                &billed_line,
                RawVals::new().set_cell("product_uom_qty", Cell::Decimal(Decimal::from(quantity))),
            )
            .await
            .unwrap();
        }
        tx.rollback().await.unwrap();
        db.cleanup().await.unwrap();
    });
}

/// The move ids of the invoices made from the sales order line `line`.
async fn invoice_of(tx: &mut Transaction, line: i64) -> i64 {
    tx.query(
        "SELECT DISTINCT l.move_id::int8 FROM sale_invoice_item k \
         JOIN account_move_line l ON l.id = k.invoice_item_id WHERE k.sale_line_id = $1",
        &[&line],
    )
    .await
    .unwrap()[0]
        .get(0)
}

async fn move_state(tx: &mut Transaction, invoice: i64) -> String {
    tx.query(
        "SELECT state::text FROM account_move WHERE id = $1",
        &[&invoice],
    )
    .await
    .unwrap()[0]
        .get(0)
}

/// An open delivery leaves Cancel visible and the cancel refused with what to do; once the
/// transfer is cancelled, the order cancels.
#[test]
fn an_order_cancels_once_its_open_transfer_is_cancelled() {
    run(async move {
        let (db, orm) = cloned_sales_with_pool(8, true).await;
        let mut tx = erp_testkit::begin_audited_fixture(&orm, SUPERUSER_ID)
            .await
            .unwrap();
        admin(&mut tx).await;
        let world = world(&mut tx).await;
        let env = tx.env().with_company(world.company).unwrap();
        let salesperson = user(&mut tx, "open-transfer-sales", "group_sale_salesman").await;
        let goods = product(&mut tx, "Open transfer goods", "consu").await;
        let (order_id, _, _) =
            order_with_product(&mut tx, &world, salesperson, goods, RawVals::new()).await;
        let order = env
            .records("sale.order")
            .unwrap()
            .browse([order_id])
            .unwrap();
        act(&mut tx, &order, "action_confirm").await.unwrap();
        assert!(!cancel_blocked(&mut tx, &order).await);
        let refused = act(&mut tx, &order, "action_cancel").await.unwrap_err();
        assert!(
            refused.message().contains("Cancel the linked transfer"),
            "{refused}"
        );
        let picking: i64 = tx
            .query(
                "SELECT picking_id FROM sale_stock_delivery_link WHERE order_id=$1",
                &[&order_id],
            )
            .await
            .unwrap()[0]
            .get(0);
        env.records("stock.picking")
            .unwrap()
            .browse([picking])
            .unwrap()
            .call::<(), ()>(&mut tx, "action_cancel", ())
            .await
            .unwrap();
        act(&mut tx, &order, "action_cancel").await.unwrap();
        assert_eq!(text(&mut tx, &order, "state").await, "cancel");
        tx.rollback().await.unwrap();
        db.cleanup().await.unwrap();
    });
}

/// Cancelling a sales order cancels its draft invoices, also for a salesperson without
/// accounting rights, so nothing of a cancelled or requoted order is posted afterwards; a posted
/// invoice refuses the cancel without naming an invoice the salesperson cannot read; the line
/// guards follow the delivered and invoiced quantities, not the order's state.
#[test]
fn cancelled_sales_take_their_draft_invoices_along_and_keep_the_line_floor() {
    run(async move {
        let (db, installed) = cloned_sales_with_pool(8, true).await;
        let mut tx = erp_testkit::begin_audited_fixture(&installed, SUPERUSER_ID)
            .await
            .unwrap();
        admin(&mut tx).await;
        let world = world(&mut tx).await;
        let env = tx.env().with_company(world.company).unwrap();
        super::lines::invoice_chart(&mut tx, &env, world.company).await;
        let salesperson = user(&mut tx, "draft-invoice-sales", "group_sale_salesman").await;
        let service = product(&mut tx, "Draft invoice service", "service").await;
        let other = product(&mut tx, "Other draft invoice service", "service").await;
        let orders = env.records("sale.order").unwrap();
        let invoices = env.records("account.move").unwrap();
        let mut confirmed = Vec::new();
        for _ in 0..4 {
            let (order, line, reference) =
                order_with_product(&mut tx, &world, salesperson, service, RawVals::new()).await;
            act(&mut tx, &orders.browse([order]).unwrap(), "action_confirm")
                .await
                .unwrap();
            confirmed.push((order, line, reference));
        }
        let [drafted, posted, manual, requoted] =
            <[(i64, i64, String); 4]>::try_from(confirmed).unwrap();
        for order in [drafted.0, posted.0, requoted.0] {
            let _: Value = orders
                .browse([order])
                .unwrap()
                .call(&mut tx, "action_create_draft_invoice", ())
                .await
                .unwrap();
        }
        let drafted_invoice = invoice_of(&mut tx, drafted.1).await;
        let posted_invoice = invoice_of(&mut tx, posted.1).await;
        let requoted_invoice = invoice_of(&mut tx, requoted.1).await;
        invoices
            .browse([posted_invoice])
            .unwrap()
            .call::<(), ()>(&mut tx, "action_post", ())
            .await
            .unwrap();
        let number: String = tx
            .query(
                "SELECT name FROM account_move WHERE id = $1",
                &[&posted_invoice],
            )
            .await
            .unwrap()[0]
            .get(0);
        // a delivered quantity entered by hand, above the ordered 3
        write(
            &mut tx,
            &env.records("sale.order.line")
                .unwrap()
                .browse([manual.1])
                .unwrap(),
            RawVals::new().set_cell("qty_delivered", Cell::Decimal(Decimal::from(5))),
        )
        .await
        .unwrap();
        tx.commit().await.unwrap();
        drop(tx);

        let orm = policy_orm(&db, &installed).await;
        let mut tx = orm.begin(UserId::new(salesperson).unwrap()).await.unwrap();
        let orders = tx.env().records("sale.order").unwrap();
        let lines = tx.env().records("sale.order.line").unwrap();
        let quantity = |value: i32| {
            RawVals::new().set_cell("product_uom_qty", Cell::Decimal(Decimal::from(value)))
        };
        // a posted invoice: refused, naming the order but not the invoice
        let kept = act(
            &mut tx,
            &orders.browse([posted.0]).unwrap(),
            "action_cancel",
        )
        .await
        .unwrap_err();
        assert_eq!(kept.kind(), ErrorKind::UserError, "{kept:?}");
        assert!(
            kept.message().contains(&format!(
                "The sales order {} cannot be cancelled: its invoice is posted",
                posted.2
            )),
            "{kept}"
        );
        assert!(!kept.message().contains(&number), "{kept}");
        // a draft invoice is cancelled with its order; back in quotation nothing is left to exceed
        let order = orders.browse([drafted.0]).unwrap();
        act(&mut tx, &order, "action_cancel").await.unwrap();
        assert_eq!(text(&mut tx, &order, "state").await, "cancel");
        assert_eq!(move_state(&mut tx, drafted_invoice).await, "cancel");
        act(&mut tx, &order, "action_draft").await.unwrap();
        let line = lines.browse([drafted.1]).unwrap();
        write(&mut tx, &line, quantity(1)).await.unwrap();
        // the hand-entered delivery: a raise and an unchanged quantity pass below the floor, a
        // lower one is refused with the quantities, before and after the order goes back
        let line = lines.browse([manual.1]).unwrap();
        write(&mut tx, &line, quantity(4)).await.unwrap();
        write(&mut tx, &line, quantity(4)).await.unwrap();
        let order = orders.browse([manual.0]).unwrap();
        for back in [false, true] {
            if back {
                act(&mut tx, &order, "action_cancel").await.unwrap();
                act(&mut tx, &order, "action_draft").await.unwrap();
                assert_eq!(text(&mut tx, &order, "state").await, "draft");
            }
            let below = write(&mut tx, &line, quantity(2)).await.unwrap_err();
            assert_eq!(below.kind(), ErrorKind::UserError, "{below:?}");
            assert!(
                below
                    .message()
                    .contains("cannot go below what was delivered or invoiced")
                    && below.message().contains("5 delivered")
                    && below.message().contains("return the goods"),
                "{below}"
            );
        }
        refused(
            write(
                &mut tx,
                &line,
                RawVals::new().set_cell("product_id", Cell::Id(other)),
            )
            .await,
            ErrorKind::UserError,
            "The product of these sales order lines can no longer be changed",
        );
        let deleted = tx.savepoint(async |tx| line.unlink(tx).await).await;
        refused(
            deleted,
            ErrorKind::UserError,
            "set its quantity to 0 instead",
        );
        tx.commit().await.unwrap();
        drop(tx);

        // posting is refused for an invoice of a cancelled or requoted order
        let mut tx = installed.begin(SUPERUSER_ID).await.unwrap();
        let invoices = tx
            .env()
            .with_company(world.company)
            .unwrap()
            .records("account.move")
            .unwrap();
        tx.execute(
            "UPDATE sale_order SET state = 'draft' WHERE id = $1",
            &[&requoted.0],
        )
        .await
        .unwrap();
        for invoice in [drafted_invoice, requoted_invoice] {
            let unposted = invoices
                .browse([invoice])
                .unwrap()
                .call::<(), ()>(&mut tx, "action_post", ())
                .await
                .unwrap_err();
            assert_eq!(unposted.kind(), ErrorKind::UserError, "{unposted:?}");
            assert!(
                unposted
                    .message()
                    .contains("cancelled or back in quotation, so it cannot be posted"),
                "{unposted}"
            );
        }
        assert_eq!(move_state(&mut tx, requoted_invoice).await, "draft");
        tx.rollback().await.unwrap();
        db.cleanup().await.unwrap();
    });
}

/// The invoice form and the transfer form each have one button box, and the sales count buttons go into it, so both
/// forms still describe once sales and stock are installed (the form layout refuses any other named box under the
/// sheet, and refused to open either form before).
#[test]
fn invoice_and_transfer_forms_describe_with_the_sales_count_buttons() {
    run(async {
        let (db, orm) = cloned_sales(true).await;
        let mut setup = erp_testkit::begin_audited_fixture(&orm, SUPERUSER_ID)
            .await
            .unwrap();
        admin(&mut setup).await;
        let manager = user(&mut setup, "button-box-manager", "group_sale_manager").await;
        let mut groups = Vec::new();
        for (module, name) in [
            ("account", "group_account_manager"),
            ("stock", "group_stock_manager"),
        ] {
            groups.push(Command::link(id(xmlid(&mut setup, module, name).await)));
        }
        setup
            .env()
            .records("res.users")
            .unwrap()
            .browse(vec![manager])
            .unwrap()
            .write(&mut setup, RawVals::new().set_commands("group_ids", groups))
            .await
            .unwrap();
        setup.commit().await.unwrap();
        drop(setup);
        // the compiled access policy, as a served node has it: the transfer form names groups
        let secured = policy_orm(&db, &orm).await;
        let mut tx = secured.begin(UserId::new(manager).unwrap()).await.unwrap();
        let company = xmlid(&mut tx, "base", "main_company").await;
        let env = tx.env().with_company(company).unwrap();
        for (model, module, view, button) in [
            (
                "account.move",
                "account",
                "view_invoice_form",
                "action_view_sale_orders",
            ),
            (
                "stock.picking",
                "stock",
                "view_picking_form",
                "action_view_sale_order",
            ),
        ] {
            let id = xmlid(&mut tx, module, view).await;
            let described = erp_addon_web::metadata_test_support::test_get_views(
                &env,
                &mut tx,
                model,
                vec![Value::list([Value::Int(id), Value::str("form")])],
                32 * 1024 * 1024,
            )
            .await
            .unwrap_or_else(|error| panic!("the {model} form describes: {error}"));
            let text = erp_sdk::serde_json::to_string(&described).unwrap();
            assert!(text.contains(button), "the {model} form shows {button}");
            // every addon's count buttons share the one box: a second named box under the sheet is refused
            assert_eq!(
                text.matches(r#""kind":"button_box""#).count(),
                1,
                "the {model} form has exactly one button box"
            );
        }
        tx.rollback().await.unwrap();
        db.cleanup().await.unwrap();
    });
}

/// One draft invoice billing two orders: cancelling order A cancels the whole document, order B's
/// invoiced quantity and status recompute, and an accountant can reset the document to draft.
#[test]
fn cancelling_one_order_cancels_a_draft_shared_with_another_order() {
    run(async move {
        let (db, installed) = cloned_sales_with_pool(8, true).await;
        let mut tx = erp_testkit::begin_audited_fixture(&installed, SUPERUSER_ID)
            .await
            .unwrap();
        admin(&mut tx).await;
        let world = world(&mut tx).await;
        let env = tx.env().with_company(world.company).unwrap();
        super::lines::invoice_chart(&mut tx, &env, world.company).await;
        let salesperson = user(&mut tx, "shared-draft-sales", "group_sale_salesman").await;
        let accountant = user(&mut tx, "shared-draft-accountant", "group_sale_salesman").await;
        let manager = id(xmlid(&mut tx, "account", "group_account_manager").await);
        tx.env()
            .records("res.users")
            .unwrap()
            .browse(vec![accountant])
            .unwrap()
            .write(
                &mut tx,
                RawVals::new().set_commands("group_ids", [Command::link(manager)]),
            )
            .await
            .unwrap();
        let service = product(&mut tx, "Shared draft service", "service").await;
        let orders = env.records("sale.order").unwrap();
        let mut made = Vec::new();
        for _ in 0..2 {
            let (order, line, _) =
                order_with_product(&mut tx, &world, salesperson, service, RawVals::new()).await;
            let order = orders.browse([order]).unwrap();
            act(&mut tx, &order, "action_confirm").await.unwrap();
            let _: Value = order
                .call(&mut tx, "action_create_draft_invoice", ())
                .await
                .unwrap();
            made.push((order.ids()[0], line, invoice_of(&mut tx, line).await));
        }
        let [a, b] = <[(i64, i64, i64); 2]>::try_from(made).unwrap();
        // an accountant merged B's items into A's draft: one document bills both orders
        tx.execute(
            "UPDATE account_move_line SET move_id = $1 WHERE move_id = $2",
            &[&a.2, &b.2],
        )
        .await
        .unwrap();
        tx.execute("DELETE FROM account_move WHERE id = $1", &[&b.2])
            .await
            .unwrap();
        assert_eq!(invoice_of(&mut tx, b.1).await, a.2);
        tx.commit().await.unwrap();
        drop(tx);

        let orm = policy_orm(&db, &installed).await;
        let mut tx = orm.begin(UserId::new(salesperson).unwrap()).await.unwrap();
        let orders = tx.env().records("sale.order").unwrap();
        act(&mut tx, &orders.browse([a.0]).unwrap(), "action_cancel")
            .await
            .unwrap();
        assert_eq!(move_state(&mut tx, a.2).await, "cancel");
        let line = tx
            .env()
            .records("sale.order.line")
            .unwrap()
            .browse([b.1])
            .unwrap();
        assert_eq!(
            line.cell(&mut tx, "qty_invoiced").await.unwrap(),
            Cell::Decimal(Decimal::ZERO)
        );
        assert_eq!(
            text(&mut tx, &orders.browse([b.0]).unwrap(), "invoice_status").await,
            "to invoice"
        );
        tx.commit().await.unwrap();
        drop(tx);

        let mut tx = orm.begin(UserId::new(accountant).unwrap()).await.unwrap();
        tx.env()
            .with_company(world.company)
            .unwrap()
            .records("account.move")
            .unwrap()
            .browse([a.2])
            .unwrap()
            .call::<(), ()>(&mut tx, "button_draft", ())
            .await
            .unwrap();
        assert_eq!(move_state(&mut tx, a.2).await, "draft");
        tx.rollback().await.unwrap();
        db.cleanup().await.unwrap();
    });
}

#[test]
fn picked_bundle_has_one_sale_and_delivers_and_bills_each_accepted_slot_once() {
    run(async {
        let (db, orm) = cloned_sales(true).await;
        let mut tx = erp_testkit::begin_audited_fixture(&orm, SUPERUSER_ID)
            .await
            .unwrap();
        admin(&mut tx).await;
        let world = world(&mut tx).await;
        let env = tx.env().with_company(world.company).unwrap();
        let salesperson = user(&mut tx, "bundle-seller", "group_sale_salesman").await;
        super::lines::invoice_chart(&mut tx, &env, world.company).await;
        super::prices::company_country(&mut tx, world.company).await;
        let vat = super::prices::tax(&mut tx, world.company, "Bundle VAT", "10").await;
        let products = env.records("product.product").unwrap();
        let part = product(&mut tx, "Coffee bag", "consu").await;
        let cup = product(&mut tx, "Gift cup", "consu").await;
        let sku = product(&mut tx, "Coffee gift", "combo").await;
        products
            .browse([part])
            .unwrap()
            .write(
                &mut tx,
                RawVals::new().set_commands("taxes_id", [Command::set([id(vat)])]),
            )
            .await
            .unwrap();
        products
            .browse([cup])
            .unwrap()
            .write(
                &mut tx,
                RawVals::new().set_commands("taxes_id", [Command::set([])]),
            )
            .await
            .unwrap();
        let parent = products.browse([sku]).unwrap();
        parent
            .write(
                &mut tx,
                RawVals::new().set_cell("list_price", Cell::Decimal(Decimal::from(40))),
            )
            .await
            .unwrap();
        let template = parent
            .related(&mut tx, "product_tmpl_id")
            .await
            .unwrap()
            .int()
            .unwrap();
        let slots = env.records("product.bundle.slot").unwrap();
        let make_slot = |name: &str, product, count, weight| {
            RawVals::new()
                .set_cell("name", Cell::Str(name.into()))
                .set_cell("product_tmpl_id", Cell::Id(template))
                .set_cell("default_product_id", Cell::Id(product))
                .set_cell("quantity", Cell::Decimal(Decimal::from(count)))
                .set_cell("allocation_weight", Cell::Decimal(Decimal::from(weight)))
        };
        let taller_cup = product(&mut tx, "Tall gift cup", "consu").await;
        let choices = env
            .records("product.combo")
            .unwrap()
            .create(
                &mut tx,
                vec![
                    RawVals::new()
                        .set_cell("name", Cell::Str("Gift cups".into()))
                        .set_commands(
                            "combo_item_ids",
                            [Command::create(
                                RawVals::new()
                                    .set_cell("product_id", Cell::Id(taller_cup))
                                    .set_cell("extra_price", Cell::Decimal(Decimal::from(5))),
                            )],
                        ),
                ],
            )
            .await
            .unwrap();
        let positions = slots
            .create(
                &mut tx,
                vec![
                    make_slot("Coffee", part, 1_i32, 2_i32),
                    make_slot("Cups", cup, 2, 1).set_cell("combo_id", Cell::Id(choices.ids()[0])),
                ],
            )
            .await
            .unwrap();
        let (order, line, reference) =
            order_with_product(&mut tx, &world, salesperson, sku, RawVals::new()).await;
        let order = env.records("sale.order").unwrap().browse([order]).unwrap();
        let source = env
            .records("sale.order.line")
            .unwrap()
            .browse([line])
            .unwrap();
        let action: Value = order
            .call(&mut tx, "action_configure_sale_bundle", ())
            .await
            .unwrap();
        let Value::Json(action) = action else {
            panic!("expected the package configuration dialog")
        };
        assert_eq!(action["res_model"], "sale.bundle.configure");
        let wizard = env
            .records("sale.bundle.configure")
            .unwrap()
            .create(
                &mut tx,
                vec![
                    RawVals::new()
                        .set_cell("order_id", Cell::Id(order.ids()[0]))
                        .set_cell("line_id", Cell::Id(line))
                        .set_cell("slot_id", Cell::Id(positions.ids()[1]))
                        .set_cell("product_id", Cell::Id(taller_cup)),
                ],
            )
            .await
            .unwrap();
        assert_eq!(
            wizard.cell(&mut tx, "price_delta").await.unwrap(),
            Cell::Decimal(Decimal::from(10))
        );
        wizard
            .call::<(), Value>(&mut tx, "action_apply", ())
            .await
            .unwrap();
        assert_eq!(
            source.cell(&mut tx, "price_unit").await.unwrap(),
            Cell::Decimal(Decimal::from(50))
        );
        wizard
            .write(
                &mut tx,
                RawVals::new().set_cell("product_id", Cell::Id(cup)),
            )
            .await
            .unwrap();
        wizard
            .call::<(), Value>(&mut tx, "action_apply", ())
            .await
            .unwrap();
        let snapshot = source.cell(&mut tx, "bundle_snapshot").await.unwrap();
        assert_eq!(
            order.cell(&mut tx, "amount_untaxed").await.unwrap(),
            Cell::Decimal(Decimal::from(120))
        );
        assert_eq!(
            order.cell(&mut tx, "amount_tax").await.unwrap(),
            Cell::Decimal(Decimal::from(6))
        );
        act(&mut tx, &order, "action_confirm").await.unwrap();
        assert_eq!(transfers(&mut tx, &reference).await, 1);
        let moves=tx.query("SELECT m.product_id,m.product_uom_qty FROM stock_move m JOIN sale_stock_delivery_move_link l ON l.move_id=m.id WHERE l.sale_line_id=$1 ORDER BY l.bundle_slot",&[&line]).await.unwrap();
        assert_eq!(moves.len(), 2);
        assert_eq!(
            (moves[0].get::<_, i64>(0), moves[0].get::<_, Decimal>(1)),
            (part, Decimal::from(3))
        );
        assert_eq!(
            (moves[1].get::<_, i64>(0), moves[1].get::<_, Decimal>(1)),
            (cup, Decimal::from(6))
        );
        positions
            .browse([positions.ids()[0]])
            .unwrap()
            .write(
                &mut tx,
                RawVals::new().set_cell("quantity", Cell::Decimal(Decimal::from(4))),
            )
            .await
            .unwrap();
        assert_eq!(
            source.cell(&mut tx, "bundle_snapshot").await.unwrap(),
            snapshot
        );
        assert!(
            write(
                &mut tx,
                &source,
                RawVals::new().set_cell("price_unit", Cell::Decimal(Decimal::ONE))
            )
            .await
            .is_err()
        );
        order
            .call::<(), Value>(&mut tx, "action_create_draft_invoice", ())
            .await
            .unwrap();
        let rows=tx.query("SELECT i.product_id,i.quantity,i.price_subtotal,i.price_total,i.id FROM account_move_line i JOIN sale_invoice_item k ON k.invoice_item_id=i.id WHERE k.sale_line_id=$1 ORDER BY k.bundle_slot",&[&line]).await.unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(
            (
                rows[0].get::<_, i64>(0),
                rows[0].get::<_, Decimal>(1),
                rows[0].get::<_, Decimal>(2),
                rows[0].get::<_, Decimal>(3)
            ),
            (part, Decimal::from(3), Decimal::from(60), Decimal::from(66))
        );
        assert_eq!(
            (
                rows[1].get::<_, i64>(0),
                rows[1].get::<_, Decimal>(1),
                rows[1].get::<_, Decimal>(2)
            ),
            (cup, Decimal::from(6), Decimal::from(60))
        );
        let first_item = env
            .records("account.move.line")
            .unwrap()
            .browse([rows[0].get::<_, i64>(4)])
            .unwrap();
        for field in ["price_unit", "quantity", "discount"] {
            assert!(
                write(
                    &mut tx,
                    &first_item,
                    RawVals::new().set_cell(field, Cell::Decimal(Decimal::from(99)))
                )
                .await
                .is_err(),
                "{field} must keep the original component allocation"
            );
        }
        assert_eq!(
            source.cell(&mut tx, "qty_invoiced").await.unwrap(),
            Cell::Decimal(Decimal::from(3))
        );
        assert!(
            order
                .call::<(), Value>(&mut tx, "action_create_draft_invoice", ())
                .await
                .is_err()
        );
        tx.rollback().await.unwrap();
        db.cleanup().await.unwrap();
    });
}

async fn desk_set(tx: &mut Transaction, env: &erp_sdk::Env, company: i64) -> (i64, i64, Records) {
    let keyboard = product(tx, "Keyboard", "consu").await;
    let mouse = product(tx, "Mouse", "consu").await;
    let sku = product(tx, "Desk set", "combo").await;
    let set = env
        .records("product.product")
        .unwrap()
        .browse([sku])
        .unwrap();
    let template = set
        .related(tx, "product_tmpl_id")
        .await
        .unwrap()
        .int()
        .unwrap();
    let slot = |name: &str, product, count: i32| {
        RawVals::new()
            .set_cell("name", Cell::Str(name.into()))
            .set_cell("product_tmpl_id", Cell::Id(template))
            .set_cell("default_product_id", Cell::Id(product))
            .set_cell("quantity", Cell::Decimal(Decimal::from(count)))
            .set_cell("allocation_weight", Cell::Decimal(Decimal::from(6 / count)))
    };
    env.records("product.bundle.slot")
        .unwrap()
        .create(
            tx,
            vec![slot("Keyboard", keyboard, 1), slot("Mice", mouse, 3)],
        )
        .await
        .unwrap();
    tx.execute(
        "UPDATE stock_picking_type SET create_backorder='always' WHERE company_id=$1",
        &[&company],
    )
    .await
    .unwrap();
    tx.invalidate_all().await.unwrap();

    (keyboard, mouse, set)
}

#[test]
fn a_whole_bundle_can_come_back_on_its_separate_shipments() {
    run(async {
        use erp_addon_stock::quant_engine::{QuantChange, QuantKey, apply_quant_changes};

        let (db, orm) = cloned_sales(true).await;
        let mut tx = erp_testkit::begin_audited_fixture(&orm, SUPERUSER_ID)
            .await
            .unwrap();
        admin(&mut tx).await;
        let world = world(&mut tx).await;
        let env = tx.env().with_company(world.company).unwrap();
        let salesperson = user(&mut tx, "split-package", "group_sale_salesman").await;
        let (keyboard, mouse, set) = desk_set(&mut tx, &env, world.company).await;
        write(
            &mut tx,
            &set,
            RawVals::new()
                .set_cell("list_price", Cell::Decimal(Decimal::from(400)))
                .set_cell("invoice_policy", Cell::Str("delivery".into())),
        )
        .await
        .unwrap();
        let (order, line, _) =
            order_with_product(&mut tx, &world, salesperson, set.ids()[0], RawVals::new()).await;
        let order = env.records("sale.order").unwrap().browse([order]).unwrap();
        let line = env
            .records("sale.order.line")
            .unwrap()
            .browse([line])
            .unwrap();
        act(&mut tx, &order, "action_confirm").await.unwrap();

        let mut shipments = Vec::new();
        for (product, quantity) in [(keyboard, 3), (mouse, 9)] {
            let id: i64 = tx.query(
                "SELECT m.picking_id FROM stock_move m
                   JOIN sale_stock_delivery_move_link l ON l.move_id=COALESCE(m.backorder_root_move_id,m.id)
                  WHERE l.sale_line_id=$1 AND m.product_id=$2 AND m.state NOT IN ('done','cancel')",
                &[&line.ids()[0], &product],
            ).await.unwrap()[0].get(0);
            let picking = env.records("stock.picking").unwrap().browse([id]).unwrap();
            let location = many2one(&mut tx, &picking, "location_id").await.unwrap();
            apply_quant_changes(
                &mut tx,
                &[QuantChange::new(
                    QuantKey::new(world.company, product, location),
                    Decimal::from(quantity),
                    Decimal::ZERO,
                )],
            )
            .await
            .unwrap();
            act(&mut tx, &picking, "action_assign").await.unwrap();
            act(&mut tx, &picking, "button_validate").await.unwrap();
            shipments.push(picking);
        }
        let count = |n: i64| Cell::Decimal(Decimal::from(n));
        assert_eq!(line.cell(&mut tx, "qty_delivered").await.unwrap(), count(3));
        for (picking, billable) in shipments.into_iter().zip([3, 0]) {
            let Value::Map(action) = picking
                .call::<(), Value>(&mut tx, "action_return", ())
                .await
                .unwrap()
            else {
                panic!("return action")
            };
            let Value::Int(id) = action["res_id"] else {
                panic!("return id")
            };
            let returned = picking.browse([id]).unwrap();
            for step in ["action_return_all", "action_assign", "button_validate"] {
                act(&mut tx, &returned, step).await.unwrap();
            }
            assert_eq!(
                line.cell(&mut tx, "qty_to_invoice").await.unwrap(),
                count(billable)
            );
            assert!(act(&mut tx, &returned, "button_validate").await.is_err());
        }
        assert_eq!(line.cell(&mut tx, "qty_delivered").await.unwrap(), count(0));
        tx.rollback().await.unwrap();
        db.cleanup().await.unwrap();
    });
}

/// 3 packages at 400 hold 3 keyboards and 9 mice for 600 each, so a mouse costs 66.666... The
/// last mouse of an invoice carries the rounding on its own line, and the invoices add up.
#[test]
fn a_package_price_that_does_not_divide_evenly_is_billed_to_the_cent() {
    run(async {
        let (db, orm) = cloned_sales(true).await;
        let mut tx = erp_testkit::begin_audited_fixture(&orm, SUPERUSER_ID)
            .await
            .unwrap();
        admin(&mut tx).await;
        let world = world(&mut tx).await;
        let env = tx.env().with_company(world.company).unwrap();
        let salesperson = user(&mut tx, "uneven-package", "group_sale_salesman").await;
        super::lines::invoice_chart(&mut tx, &env, world.company).await;
        let (keyboard, mouse, set) = desk_set(&mut tx, &env, world.company).await;
        let sku = set.ids()[0];
        for policy in ["order", "delivery"] {
            write(
                &mut tx,
                &set,
                RawVals::new()
                    .set_cell("list_price", Cell::Decimal(Decimal::from(400)))
                    .set_cell("invoice_policy", Cell::Str(policy.into()))
                    .set_commands("taxes_id", [Command::set([])]),
            )
            .await
            .unwrap();
            for part in [keyboard, mouse] {
                let part = env
                    .records("product.product")
                    .unwrap()
                    .browse([part])
                    .unwrap();
                write(
                    &mut tx,
                    &part,
                    RawVals::new().set_commands("taxes_id", [Command::set([])]),
                )
                .await
                .unwrap();
            }
            let (order, line, _) =
                order_with_product(&mut tx, &world, salesperson, sku, RawVals::new()).await;
            let order = env.records("sale.order").unwrap().browse([order]).unwrap();
            let line = env
                .records("sale.order.line")
                .unwrap()
                .browse([line])
                .unwrap();
            let decimal = |value: i64| Cell::Decimal(Decimal::from(value));
            assert_eq!(
                order.cell(&mut tx, "amount_untaxed").await.unwrap(),
                decimal(1200)
            );
            act(&mut tx, &order, "action_confirm").await.unwrap();
            // the packages each invoice bills, and its untaxed total
            let steps: &[(i64, i64)] = if policy == "order" {
                &[(3, 1200)]
            } else {
                &[(1, 400), (3, 1200)]
            };
            let mut invoices = Vec::new();
            for (packages, total) in steps {
                if policy == "delivery" {
                    let rows = tx
                        .query(
                            "SELECT m.picking_id FROM stock_move m
                               JOIN sale_stock_delivery_move_link l
                                 ON l.move_id=COALESCE(m.backorder_root_move_id, m.id)
                              WHERE l.sale_line_id=$1 AND m.state NOT IN ('done','cancel')",
                            &[&line.ids()[0]],
                        )
                        .await
                        .unwrap();
                    assert_eq!(rows.len(), 2, "one move for each component");
                    let picking = env
                        .records("stock.picking")
                        .unwrap()
                        .browse([rows[0].get::<_, i64>(0)])
                        .unwrap();
                    use erp_addon_stock::quant_engine::{
                        QuantChange, QuantKey, apply_quant_changes,
                    };

                    // Supply only the bundles shipping now. The rest must be backordered.
                    let location = many2one(&mut tx, &picking, "location_id").await.unwrap();
                    let now = if *packages == 1 { 1 } else { 2 };
                    let supply = |product, count: i64| {
                        QuantChange::new(
                            QuantKey::new(world.company, product, location),
                            Decimal::from(now * count),
                            Decimal::ZERO,
                        )
                    };
                    apply_quant_changes(&mut tx, &[supply(keyboard, 1), supply(mouse, 3)])
                        .await
                        .unwrap();
                    act(&mut tx, &picking, "action_assign").await.unwrap();
                    act(&mut tx, &picking, "button_validate").await.unwrap();
                }
                order
                    .call::<(), Value>(&mut tx, "action_create_draft_invoice", ())
                    .await
                    .unwrap();
                assert_eq!(
                    line.cell(&mut tx, "qty_invoiced").await.unwrap(),
                    decimal(*packages)
                );
                tx.flush().await.unwrap();
                let rows = tx
                    .query(
                        "SELECT i.move_id, i.product_id, i.quantity, i.price_subtotal
                           FROM account_move_line i
                           JOIN sale_invoice_item k ON k.invoice_item_id=i.id
                          WHERE k.sale_line_id=$1 ORDER BY i.id",
                        &[&line.ids()[0]],
                    )
                    .await
                    .unwrap();
                let billed = |product: Option<i64>, column: &str| -> Decimal {
                    rows.iter()
                        .filter(|row| product.is_none_or(|id| row.get::<_, i64>(1) == id))
                        .map(|row| row.get::<_, Decimal>(column))
                        .sum()
                };
                assert_eq!(billed(None, "price_subtotal"), Decimal::from(*total));
                assert_eq!(
                    billed(Some(mouse), "price_subtotal"),
                    Decimal::from(total / 2)
                );
                assert_eq!(billed(Some(mouse), "quantity"), Decimal::from(packages * 3));
                let invoice: i64 = rows.last().unwrap().get(0);
                let lines = rows
                    .iter()
                    .filter(|row| row.get::<_, i64>(0) == invoice)
                    .count();
                assert_eq!(lines, 3, "the last mouse has its own line");
                invoices.push(invoice);
            }
            assert!(
                order
                    .call::<(), Value>(&mut tx, "action_create_draft_invoice", ())
                    .await
                    .is_err(),
                "everything is billed"
            );
            for invoice in invoices {
                let invoice = env
                    .records("account.move")
                    .unwrap()
                    .browse([invoice])
                    .unwrap();
                act(&mut tx, &invoice, "action_post").await.unwrap();
                let wizard = env
                    .records("account.move.reversal")
                    .unwrap()
                    .create(
                        &mut tx,
                        vec![
                            RawVals::new()
                                .set_cell("move_id", Cell::Id(invoice.ids()[0]))
                                .set_cell("refund_method", Cell::Str("cancel".into()))
                                .set_cell("reason", Cell::Str("Returned".into())),
                        ],
                    )
                    .await
                    .unwrap();
                let _: Value = wizard.call(&mut tx, "reverse_moves", ()).await.unwrap();
            }
            tx.flush().await.unwrap();
            let net: Decimal = tx
                .query(
                    "SELECT SUM(CASE m.move_type WHEN 'out_refund' THEN -i.price_subtotal
                                ELSE i.price_subtotal END)
                       FROM account_move_line i JOIN account_move m ON m.id=i.move_id
                       JOIN sale_invoice_item k ON k.invoice_item_id=i.id
                      WHERE k.sale_line_id=$1",
                    &[&line.ids()[0]],
                )
                .await
                .unwrap()[0]
                .get(0);
            assert_eq!(net, Decimal::ZERO, "{policy}");
            assert_eq!(
                line.cell(&mut tx, "qty_invoiced").await.unwrap(),
                decimal(0)
            );
        }
        tx.rollback().await.unwrap();
        db.cleanup().await.unwrap();
    });
}
