// SPDX-License-Identifier: MIT OR Apache-2.0
use super::*;

#[test]
fn replenishment_controls_match_their_permissions() {
    let xml = include_str!("../../../../addons/purchase_stock/views/replenishment.xml");
    assert!(xml.contains(r#"string="Request Quotation" groups="purchase.group_purchase_user""#));
    assert!(xml.contains(r#"string="Snooze 7 Days" groups="stock.group_stock_manager""#));
}

#[test]
fn a_manual_buy_rule_creates_one_vendor_rfq_only_below_minimum() {
    run_body(|| async {
        let (_db, orm) = installed(&["purchase_stock"]).await;
        let mut tx = orm.begin(SUPERUSER_ID).await.unwrap();
        let company = xmlid(&mut tx, "base", "main_company").await;
        let env = tx.env().with_company(company).unwrap();
        let k = catalog(&mut tx, company).await;
        let route = xmlid(&mut tx, "purchase_stock", "route_buy").await;
        let w = tx.query("SELECT id, lot_stock_id, in_type_id FROM stock_warehouse WHERE active AND company_id=$1", &[&company]).await.unwrap();
        let (warehouse, stock, receipt): (i64, i64, i64) = (w[0].get(0), w[0].get(1), w[0].get(2));
        let existing = tx.query("SELECT id FROM stock_rule WHERE route_id=$1 AND location_dest_id=$2 AND picking_type_id=$3 AND action='buy' AND generated_role='buy_receipt'", &[&route,&stock,&receipt]).await.unwrap();
        assert_eq!(existing.len(), 1);
        env.records("stock.warehouse")
            .unwrap()
            .call::<(), ()>(&mut tx, "_purchase_stock_setup_buy_routes", ())
            .await
            .unwrap();
        let again = tx
            .query(
                "SELECT id FROM stock_rule WHERE route_id=$1 AND location_dest_id=$2",
                &[&route, &stock],
            )
            .await
            .unwrap();
        assert_eq!(again.len(), 1);
        assert_eq!(existing[0].get::<_, i64>(0), again[0].get::<_, i64>(0));
        let point = env
            .records("stock.warehouse.orderpoint")
            .unwrap()
            .create(
                &mut tx,
                vec![
                    RawVals::new()
                        .set_cell("name", text("Manual buy"))
                        .set_cell("trigger", text("manual"))
                        .set_cell("product_id", Cell::Id(k.bolt))
                        .set_cell("company_id", Cell::Id(company))
                        .set_cell("warehouse_id", Cell::Id(warehouse))
                        .set_cell("location_id", Cell::Id(stock))
                        .set_cell("product_max_qty", Cell::Decimal(dec("12"))),
                ],
            )
            .await
            .unwrap();
        let count = async |tx: &mut Transaction| -> i64 {
            tx.query("SELECT count(*) FROM purchase_order", &[])
                .await
                .unwrap()[0]
                .get(0)
        };
        tx.execute("INSERT INTO stock_quant(company_id,product_id,location_id,quantity,reserved_quantity,in_date) VALUES($1,$2,$3,5,0,now()),($1,$4,$3,2,0,now())",&[&company,&k.bolt,&stock,&k.nut]).await.unwrap();
        point
            .write(
                &mut tx,
                RawVals::new().set_cell("product_min_qty", Cell::Decimal(dec("5"))),
            )
            .await
            .unwrap();
        let before = count(&mut tx).await;
        let err = point
            .call::<(), Value>(&mut tx, "action_replenish_buy", ())
            .await
            .unwrap_err();
        assert_eq!(
            err.message(),
            "Stock already meets this rule's minimum. No request for quotation is needed."
        );
        assert_eq!(count(&mut tx).await, before);
        // The shipped one-step Buy route works without configuring Advanced Routes.
        // A saved custom choice must not silently create an RFQ while that feature is off.
        let custom = env
            .records("stock.route")
            .unwrap()
            .create(
                &mut tx,
                vec![RawVals::new().set_cell("name", text("Special vendor route"))],
            )
            .await
            .unwrap()
            .ids()[0];
        point
            .write(
                &mut tx,
                RawVals::new().set_cell("route_id", Cell::Id(custom)),
            )
            .await
            .unwrap();
        let err = point
            .call::<(), Value>(&mut tx, "action_replenish_buy", ())
            .await
            .unwrap_err();
        assert!(err.message().contains("Advanced Routes"), "{err}");
        assert_eq!(count(&mut tx).await, before);
        point
            .write(
                &mut tx,
                RawVals::new().set_cell("route_id", Cell::Id(route)),
            )
            .await
            .unwrap();
        point
            .write(
                &mut tx,
                RawVals::new().set_cell("product_min_qty", Cell::Decimal(dec("6"))),
            )
            .await
            .unwrap();
        let err = point
            .call::<(), Value>(&mut tx, "action_replenish_buy", ())
            .await
            .unwrap_err();
        assert_eq!(
            err.message(),
            "No eligible vendor price covers this product, quantity and company."
        );
        assert_eq!(count(&mut tx).await, before);
        point
            .write(
                &mut tx,
                RawVals::new().set_cell("product_id", Cell::Id(k.nut)),
            )
            .await
            .unwrap();
        let source = point.ensure_one().unwrap().int().unwrap();
        tx.commit().await.unwrap();
        drop(tx);
        let request = || {
            let orm = orm.clone();
            async move {
                orm.run(SUPERUSER_ID, Context::new(), async |tx| {
                    tx.env()
                        .with_company(company)?
                        .records("stock.warehouse.orderpoint")?
                        .browse([source])?
                        .call::<(), Value>(tx, "action_replenish_buy", ())
                        .await
                })
                .await
            }
        };
        let (first, concurrent) = tokio::join!(request(), request());
        let opened = first.unwrap();
        assert_eq!(opened, concurrent.unwrap());
        assert_eq!(opened, request().await.unwrap());
        let mut tx = orm.begin(SUPERUSER_ID).await.unwrap();
        let env = tx.env().with_company(company).unwrap();
        let Value::Json(action) = opened else {
            panic!("expected a native window action")
        };
        assert_eq!(action["target"], "new");
        assert_eq!(action["res_model"], "purchase.order");
        let order = env
            .records("purchase.order")
            .unwrap()
            .browse([action["res_id"].as_i64().unwrap()])
            .unwrap();
        assert_eq!(
            order.cell(&mut tx, "warehouse_id").await.unwrap(),
            Cell::Id(warehouse)
        );
        assert_eq!(order.cell(&mut tx, "state").await.unwrap(), text("draft"));
        assert_eq!(
            order.cell(&mut tx, "partner_id").await.unwrap(),
            Cell::Id(k.vendor)
        );
        let line = order.related(&mut tx, "order_line").await.unwrap();
        assert_eq!(line.len(), 1);
        assert_eq!(
            line.cell(&mut tx, "product_qty").await.unwrap(),
            Cell::Decimal(dec("10"))
        );
        assert_eq!(count(&mut tx).await, before + 1);
    });
}

#[test]
fn shared_destination_keeps_buy_rules_local_and_requires_complete_local_access() {
    run_body(|| async {
        let (db, orm) = installed(&["purchase_stock"]).await;
        let mut tx = erp_testkit::begin_audited_fixture(&orm, SUPERUSER_ID)
            .await
            .unwrap();
        let main = xmlid(&mut tx, "base", "main_company").await;
        let env = tx.env().with_company(main).unwrap();
        let route = xmlid(&mut tx, "purchase_stock", "route_buy").await;
        let catalog = catalog(&mut tx, main).await;
        let currency: i64 = tx
            .query("SELECT currency_id FROM res_company WHERE id=$1", &[&main])
            .await
            .unwrap()[0]
            .get(0);
        let system = xmlid(&mut tx, "base", "group_system").await;
        user(&mut tx, "cross-dock-admin", &[system], &[main]).await;
        let buyer_group = xmlid(&mut tx, "purchase", "group_purchase_user").await;
        let stock_group = xmlid(&mut tx, "stock", "group_stock_user").await;
        let reader = user(&mut tx, "cross-dock-reader", &[stock_group], &[main]).await;
        let clerk = user(
            &mut tx,
            "cross-dock-clerk",
            &[stock_group, buyer_group],
            &[main],
        )
        .await;
        let manager_group = xmlid(&mut tx, "stock", "group_stock_manager").await;
        let buyer = user(
            &mut tx,
            "cross-dock-buyer",
            &[buyer_group, manager_group],
            &[main],
        )
        .await;
        let selected_route = env.records("stock.route").unwrap().browse([route]).unwrap();
        selected_route
            .write(
                &mut tx,
                RawVals::new().set_cell("company_id", Cell::Id(main)),
            )
            .await
            .unwrap();
        let other = env
            .records("res.company")
            .unwrap()
            .create(
                &mut tx,
                vec![
                    RawVals::new()
                        .set_cell("name", text("Other receiving company"))
                        .set_cell("currency_id", Cell::Id(currency)),
                ],
            )
            .await
            .unwrap()
            .ids()[0];
        let home = env
            .records("stock.warehouse")
            .unwrap()
            .search(&mut tx, &Domain::field("company_id").unwrap().eq(main))
            .await
            .unwrap();
        home.write(
            &mut tx,
            RawVals::new().set_cell("active", Cell::Bool(false)),
        )
        .await
        .unwrap();
        let stock = env
            .records("stock.location")
            .unwrap()
            .create(
                &mut tx,
                vec![
                    RawVals::new()
                        .set_cell("name", text("Shared receiving floor"))
                        .set_cell("usage", text("internal"))
                        .set_cell("company_id", Cell::Null),
                ],
            )
            .await
            .unwrap()
            .ids()[0];
        let supplier = xmlid(&mut tx, "stock", "stock_location_suppliers").await;
        let make_wh = async |tx: &mut Transaction, company: i64, code: &str| -> i64 {
            let env = tx.env().with_company(company).unwrap();
            let incoming = env
                .records("stock.picking.type")
                .unwrap()
                .create(
                    tx,
                    vec![
                        RawVals::new()
                            .set_cell("name", text(code))
                            .set_cell("company_id", Cell::Id(company))
                            .set_cell("code", text("incoming"))
                            .set_cell("sequence_code", text(code))
                            .set_cell("default_location_src_id", Cell::Id(supplier))
                            .set_cell("default_location_dest_id", Cell::Id(stock)),
                    ],
                )
                .await
                .unwrap();
            let wh = env
                .records("stock.warehouse")
                .unwrap()
                .create(
                    tx,
                    vec![
                        RawVals::new()
                            .set_cell("name", text(code))
                            .set_cell("code", text(code))
                            .set_cell("company_id", Cell::Id(company))
                            .set_cell("view_location_id", Cell::Id(stock))
                            .set_cell("lot_stock_id", Cell::Id(stock))
                            .set_cell("in_type_id", Cell::Id(incoming.ids()[0])),
                    ],
                )
                .await
                .unwrap()
                .ids()[0];
            incoming
                .write(tx, RawVals::new().set_cell("warehouse_id", Cell::Id(wh)))
                .await
                .unwrap();
            wh
        };
        let warehouse = make_wh(&mut tx, main, "LOCAL").await;
        let receipt: i64 = tx
            .query(
                "SELECT in_type_id FROM stock_warehouse WHERE id=$1",
                &[&warehouse],
            )
            .await
            .unwrap()[0]
            .get(0);
        let foreign_wh = make_wh(&mut tx, other, "OTHER").await;
        let own_rules = async |tx: &mut Transaction, wh: i64, company: i64| -> i64 {
            tx.query("SELECT count(*) FROM stock_rule WHERE generated_warehouse_id=$1 AND generated_addon='purchase_stock' AND generated_role='buy_receipt' AND company_id=$2 AND route_id=$3 AND location_dest_id=$4",&[&wh,&company,&route,&stock]).await.unwrap()[0].get(0)
        };
        assert_eq!(
            own_rules(&mut tx, foreign_wh, other).await,
            0,
            "the route belongs to the other warehouse's peer company"
        );
        selected_route
            .write(&mut tx, RawVals::new().set_cell("company_id", Cell::Null))
            .await
            .unwrap();
        env.records("stock.warehouse")
            .unwrap()
            .call::<(), ()>(&mut tx, "_purchase_stock_setup_buy_routes", ())
            .await
            .unwrap();
        assert_eq!(
            own_rules(&mut tx, foreign_wh, other).await,
            1,
            "another company at the same dock must receive its own Buy rule"
        );
        assert_eq!(own_rules(&mut tx, warehouse, main).await, 1);
        env.records("stock.warehouse")
            .unwrap()
            .call::<(), ()>(&mut tx, "_purchase_stock_setup_buy_routes", ())
            .await
            .unwrap();
        assert_eq!(own_rules(&mut tx, foreign_wh, other).await, 1);
        let point = env
            .records("stock.warehouse.orderpoint")
            .unwrap()
            .create(
                &mut tx,
                vec![
                    RawVals::new()
                        .set_cell("name", text("Shared dock Buy rule"))
                        .set_cell("trigger", text("manual"))
                        .set_cell("product_id", Cell::Id(catalog.nut))
                        .set_cell("company_id", Cell::Id(main))
                        .set_cell("warehouse_id", Cell::Id(warehouse))
                        .set_cell("location_id", Cell::Id(stock))
                        .set_cell("route_id", Cell::Id(route))
                        .set_cell("qty_to_order_manual", Cell::Decimal(dec("7")))
                        .set_cell("product_min_qty", Cell::Decimal(dec("1")))
                        .set_cell("product_max_qty", Cell::Decimal(dec("12"))),
                ],
            )
            .await
            .unwrap()
            .ids()[0];
        tx.install_audit_schema().await.unwrap();
        tx.commit().await.unwrap();
        let orm = purchase_policy_orm(&db, &orm, &[]).await;
        for (uid, can_buy) in [(reader, false), (clerk, true)] {
            let mut tx = orm.begin(uid).await.unwrap();
            let rule = tx
                .env()
                .with_company(main)
                .unwrap()
                .records("stock.warehouse.orderpoint")
                .unwrap()
                .browse([point])
                .unwrap();
            let result = rule
                .call::<(), Value>(&mut tx, "action_replenish_buy", ())
                .await;
            if can_buy {
                let Value::Json(rfq) = result.unwrap() else {
                    panic!("expected a buyer with read-only stock access to get an RFQ")
                };
                assert_eq!(rfq["res_model"], "purchase.order");
                assert_eq!(
                    rule.cell(&mut tx, "qty_to_order_manual").await.unwrap(),
                    Cell::Decimal(Decimal::ZERO)
                );
                assert!(
                    rule.write(
                        &mut tx,
                        RawVals::new().set_cell("product_min_qty", Cell::Decimal(dec("2")))
                    )
                    .await
                    .is_err()
                );
            } else {
                assert!(
                    result.is_err(),
                    "inventory access alone must not allow buying"
                );
            }
            tx.rollback().await.unwrap();
        }
        let mut tx = orm.begin(buyer).await.unwrap();
        let buyer_point = tx
            .env()
            .with_company(main)
            .unwrap()
            .records("stock.warehouse.orderpoint")
            .unwrap()
            .browse([point])
            .unwrap();
        let result = buyer_point
            .call::<(), Value>(&mut tx, "action_replenish_buy", ())
            .await
            .unwrap();
        let Value::Json(action) = result else {
            panic!("expected a native RFQ action")
        };
        assert_eq!(action["res_model"], "purchase.order");
        tx.rollback().await.unwrap();

        let mut tx = orm.begin(SUPERUSER_ID).await.unwrap();
        let env = tx.env().with_company(main).unwrap();
        // Older databases can contain a shared custom rule for this receipt. Clear its generated
        // identity so only the route/destination/company comparison can preserve the custom rule.
        let changed = tx.execute(
            "UPDATE stock_rule SET company_id=NULL, generated_warehouse_id=NULL, generated_role=NULL, generated_addon=NULL \
             WHERE generated_warehouse_id=$1 AND generated_role='buy_receipt' AND generated_addon='purchase_stock'",
            &[&warehouse],
        ).await.unwrap();
        assert_eq!(changed, 1);
        env.records("stock.warehouse")
            .unwrap()
            .call::<(), ()>(&mut tx, "_purchase_stock_setup_buy_routes", ())
            .await
            .unwrap();
        assert_eq!(
            own_rules(&mut tx, warehouse, main).await,
            0,
            "an existing shared rule prevents a duplicate"
        );
        tx.commit().await.unwrap();
        let mut tx = orm.begin(buyer).await.unwrap();
        let approved = tx
            .env()
            .with_company(main)
            .unwrap()
            .records("stock.warehouse.orderpoint")
            .unwrap()
            .browse([point])
            .unwrap();
        let approved = approved
            .call::<(), Value>(&mut tx, "action_replenish_buy", ())
            .await
            .unwrap();
        let Value::Json(action) = approved else {
            panic!("expected a shared receiving rule to open its RFQ")
        };
        assert_eq!(action["res_model"], "purchase.order");
        tx.rollback().await.unwrap();

        let mut tx = erp_testkit::begin_audited_fixture(&orm, SUPERUSER_ID)
            .await
            .unwrap();
        let env = tx.env().with_company(main).unwrap();
        let hidden = env
            .records("stock.rule")
            .unwrap()
            .create(
                &mut tx,
                vec![
                    RawVals::new()
                        .set_cell("name", text("Restricted receiving rule"))
                        .set_cell("action", text("buy"))
                        .set_cell("company_id", Cell::Id(main))
                        .set_cell("route_id", Cell::Id(route))
                        .set_cell("location_dest_id", Cell::Id(stock))
                        .set_cell("picking_type_id", Cell::Id(receipt)),
                ],
            )
            .await
            .unwrap()
            .ids()[0];
        let model = xmlid(&mut tx, "stock", "model_stock_rule").await;
        env.records("ir.access")
            .unwrap()
            .create(
                &mut tx,
                vec![
                    RawVals::new()
                        .set_cell("name", text("Hide second local rule"))
                        .set_cell("model_id", Cell::Id(model))
                        .set_cell("operation", text("r"))
                        .set_cell("domain", text(&format!("[('id','!=',{hidden})]"))),
                ],
            )
            .await
            .unwrap();
        tx.commit().await.unwrap();
        let orm = purchase_policy_orm(&db, &orm, &[]).await;
        let mut tx = orm.begin(buyer).await.unwrap();
        let buyer_point = tx
            .env()
            .with_company(main)
            .unwrap()
            .records("stock.warehouse.orderpoint")
            .unwrap()
            .browse([point])
            .unwrap();
        let err = buyer_point
            .call::<(), Value>(&mut tx, "action_replenish_buy", ())
            .await
            .unwrap_err();
        assert_eq!(err.kind(), ErrorKind::Access);
        assert_eq!(
            tx.query(
                "SELECT count(*) FROM purchase_stock_replenishment_link WHERE orderpoint_id=$1",
                &[&point]
            )
            .await
            .unwrap()[0]
                .get::<_, i64>(0),
            0
        );
        assert_eq!(
            tx.query(
                "SELECT count(*) FROM purchase_order WHERE company_id=$1 AND origin=$2",
                &[&main, &"Shared dock Buy rule"]
            )
            .await
            .unwrap()[0]
                .get::<_, i64>(0),
            0
        );
        assert_eq!(
            err.message(),
            "Complete access to this route's receiving rules is required."
        );
        tx.rollback().await.unwrap();
    });
}

/// Open a confirmed transfer of `quantity` through the operation type in `kind` of the warehouse.
async fn planned(
    tx: &mut Transaction,
    company: i64,
    kind: &str,
    (from, to): (i64, i64),
    product: i64,
    quantity: &str,
) {
    let kind: i64 = tx
        .query(
            &format!("SELECT {kind} FROM stock_warehouse WHERE company_id=$1 AND active"),
            &[&company],
        )
        .await
        .unwrap()[0]
        .get(0);
    let common = RawVals::new()
        .set_cell("company_id", Cell::Id(company))
        .set_cell("location_id", Cell::Id(from))
        .set_cell("location_dest_id", Cell::Id(to));
    let env = tx.env().with_company(company).unwrap();
    let picking = env
        .records("stock.picking")
        .unwrap()
        .create(
            tx,
            vec![common.clone().set_cell("picking_type_id", Cell::Id(kind))],
        )
        .await
        .unwrap();
    env.records("stock.move")
        .unwrap()
        .create(
            tx,
            vec![
                common
                    .set_cell("picking_id", Cell::Id(picking.ids()[0]))
                    .set_cell("product_id", Cell::Id(product))
                    .set_cell("product_uom_qty", Cell::Decimal(dec(quantity))),
            ],
        )
        .await
        .unwrap();
    act(tx, &picking, "action_confirm").await.unwrap();
}

/// What the rule shows now: on hand, forecast and quantity to order.
async fn shows(tx: &mut Transaction, point: &Records) -> [Decimal; 3] {
    tx.invalidate_records(point, None).await.unwrap();
    [
        num(tx, point, "qty_on_hand").await,
        num(tx, point, "qty_forecast").await,
        num(tx, point, "qty_to_order").await,
    ]
}

#[test]
fn both_order_buttons_quote_exactly_what_the_rule_shows() {
    run_body(|| async {
        let (_db, orm) = installed(&["purchase_stock"]).await;
        let mut tx = orm.begin(SUPERUSER_ID).await.unwrap();
        let company = xmlid(&mut tx, "base", "main_company").await;
        let customers = xmlid(&mut tx, "stock", "stock_location_customers").await;
        let env = tx.env().with_company(company).unwrap();
        let k = catalog(&mut tx, company).await;
        env.records("product.product")
            .unwrap()
            .browse([k.nut])
            .unwrap()
            .write(
                &mut tx,
                RawVals::new().set_cell("is_storable", Cell::Bool(true)),
            )
            .await
            .unwrap();
        let row = &tx
            .query(
                "SELECT id, lot_stock_id FROM stock_warehouse WHERE active AND company_id=$1",
                &[&company],
            )
            .await
            .unwrap()[0];
        let (warehouse, stock): (i64, i64) = (row.get(0), row.get(1));
        let shelf = env
            .records("stock.location")
            .unwrap()
            .create(
                &mut tx,
                vec![
                    RawVals::new()
                        .set_cell("name", text("Shelf A"))
                        .set_cell("usage", text("internal"))
                        .set_cell("location_id", Cell::Id(stock))
                        .set_cell("company_id", Cell::Id(company)),
                ],
            )
            .await
            .unwrap()
            .ids()[0];
        erp_addon_stock::apply_quant_changes(
            &mut tx,
            &[erp_addon_stock::QuantChange::new(
                erp_addon_stock::QuantKey::new(company, k.nut, shelf),
                dec("50"),
                Decimal::ZERO,
            )],
        )
        .await
        .unwrap();
        let point = env
            .records("stock.warehouse.orderpoint")
            .unwrap()
            .create(
                &mut tx,
                vec![
                    RawVals::new()
                        .set_cell("product_id", Cell::Id(k.nut))
                        .set_cell("company_id", Cell::Id(company))
                        .set_cell("warehouse_id", Cell::Id(warehouse))
                        .set_cell("location_id", Cell::Id(stock))
                        .set_cell("product_min_qty", Cell::Decimal(dec("10")))
                        .set_cell("product_max_qty", Cell::Decimal(dec("40"))),
                ],
            )
            .await
            .unwrap();
        let documents = async |tx: &mut Transaction| -> (i64, i64) {
            let row = &tx
                .query(
                    "SELECT (SELECT count(*) FROM purchase_order), (SELECT count(*) FROM stock_picking)",
                    &[],
                )
                .await
                .unwrap()[0];
            (row.get(0), row.get(1))
        };
        // press a button; the quotation it opens and the quantity of its only line
        let quote = async |tx: &mut Transaction, button: &'static str| -> (i64, Decimal) {
            let Value::Json(action) = point.call::<(), Value>(tx, button, ()).await.unwrap() else {
                panic!("expected a quotation")
            };
            assert_eq!(action["res_model"], "purchase.order");
            let id = action["res_id"].as_i64().unwrap();
            let order = orders(tx, &[company]).browse([id]).unwrap();
            assert_eq!(state(tx, &order).await, "draft");
            let line = order.related(tx, "order_line").await.unwrap();
            assert_eq!(line.len(), 1);
            (id, num(tx, &line, "product_qty").await)
        };

        // Goods on a shelf below the rule's location are on hand there.
        assert_eq!(shows(&mut tx, &point).await, ["50", "50", "0"].map(dec));
        let before = documents(&mut tx).await;
        for button in ["action_replenish", "action_replenish_buy"] {
            let point = point.clone();
            refused(
                tx.savepoint(async move |tx| point.call::<(), Value>(tx, button, ()).await)
                    .await,
                ErrorKind::UserError,
                &["Stock already meets this rule's minimum."],
            );
        }
        assert_eq!(documents(&mut tx).await, before);

        // A move between the shelves changes nothing; a delivery takes goods away.
        planned(&mut tx, company, "int_type_id", (stock, shelf), k.nut, "5").await;
        assert_eq!(shows(&mut tx, &point).await, ["50", "50", "0"].map(dec));
        planned(
            &mut tx,
            company,
            "out_type_id",
            (stock, customers),
            k.nut,
            "46",
        )
        .await;
        assert_eq!(shows(&mut tx, &point).await, ["50", "4", "36"].map(dec));

        // Order Once buys when the rule names no route: a quotation, not a receipt nobody ordered.
        let before = documents(&mut tx).await;
        let first = quote(&mut tx, "action_replenish").await;
        assert_eq!(first.1, dec("36"));
        assert_eq!(quote(&mut tx, "action_replenish").await, first);
        assert_eq!(quote(&mut tx, "action_replenish_buy").await, first);
        assert_eq!(documents(&mut tx).await, (before.0 + 1, before.1));

        let cancel = async |tx: &mut Transaction, id: i64| {
            let order = orders(tx, &[company]).browse([id]).unwrap();
            act(tx, &order, "button_cancel").await.unwrap();
        };
        // The quotation asks for whole multiples, as the rule does.
        cancel(&mut tx, first.0).await;
        write(
            &mut tx,
            &point,
            RawVals::new()
                .set_cell("product_max_qty", Cell::Decimal(dec("34")))
                .set_cell("replenishment_uom_id", Cell::Id(k.dozen)),
        )
        .await
        .unwrap();
        assert_eq!(shows(&mut tx, &point).await, ["50", "4", "36"].map(dec));
        let dozens = quote(&mut tx, "action_replenish_buy").await;
        assert_ne!(dozens.0, first.0);
        assert_eq!(dozens.1, dec("36"));

        // A quantity set by hand is ordered above the minimum too, and only once.
        cancel(&mut tx, dozens.0).await;
        write(
            &mut tx,
            &point,
            RawVals::new()
                .set_cell("product_min_qty", Cell::Decimal(dec("2")))
                .set_cell("qty_to_order_manual", Cell::Decimal(dec("100"))),
        )
        .await
        .unwrap();
        assert_eq!(shows(&mut tx, &point).await, ["50", "4", "100"].map(dec));
        let before = documents(&mut tx).await;
        let manual = quote(&mut tx, "action_replenish_buy").await;
        assert_eq!(manual.1, dec("100"));
        assert_eq!(num(&mut tx, &point, "qty_to_order_manual").await, dec("0"));
        assert_eq!(shows(&mut tx, &point).await, ["50", "4", "0"].map(dec));
        assert_eq!(quote(&mut tx, "action_replenish_buy").await, manual);
        assert_eq!(documents(&mut tx).await, (before.0 + 1, before.1));
        tx.rollback().await.unwrap();
    });
}

/// Run the hourly replenishment as the queue does.
async fn hourly_run(orm: &Orm) {
    let mut tx = orm.begin(SUPERUSER_ID).await.unwrap();
    tx.execute(
        "UPDATE erp_job SET run_after=clock_timestamp() WHERE kind='stock.replenish_due'",
        &[],
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    let runner = erp_orm::jobs::JobRunner::builder(
        orm.clone(),
        erp_security::jobs::SecurityJobPrincipalResolver,
    )
    .only_caller_kinds(&["stock.replenish_due".to_owned()])
    .unwrap()
    .build()
    .unwrap();
    let job = runner.claim(1).await.unwrap().pop().unwrap();
    runner.run_claimed(job).await.unwrap();
    assert!(runner.claim(1).await.unwrap().is_empty(), "next in an hour");
}

/// Name, quotation lines and refusal of each rule, by age.
async fn outcome(orm: &Orm) -> Vec<(String, Vec<Decimal>, Option<String>)> {
    let mut tx = orm.begin(SUPERUSER_ID).await.unwrap();
    tx.query(
        "SELECT p.name, ARRAY(SELECT l.product_qty FROM purchase_order o
                JOIN purchase_order_line l ON l.order_id=o.id
                WHERE o.origin=p.name AND o.state='draft' AND o.user_id IS NULL ORDER BY o.id),
                p.replenish_error
         FROM stock_warehouse_orderpoint p ORDER BY p.id",
        &[],
    )
    .await
    .unwrap()
    .iter()
    .map(|row| (row.get(0), row.get(1), row.get(2)))
    .collect()
}

#[test]
fn the_hourly_run_quotes_automatic_rules_and_keeps_their_refusals() {
    run_body(|| async {
        let (_db, orm) = installed(&["purchase_stock"]).await;
        let mut tx = erp_testkit::begin_audited_fixture(&orm, SUPERUSER_ID)
            .await
            .unwrap();
        let company = xmlid(&mut tx, "base", "main_company").await;
        let admin_group = xmlid(&mut tx, "base", "group_system").await;
        user(&mut tx, "rules-admin", &[admin_group], &[company]).await;
        let stock_group = xmlid(&mut tx, "stock", "group_stock_manager").await;
        let clerk = user(&mut tx, "rules-clerk", &[stock_group], &[company]).await;
        let k = catalog(&mut tx, company).await;
        let row = &tx
            .query(
                "SELECT id, lot_stock_id FROM stock_warehouse WHERE active AND company_id=$1",
                &[&company],
            )
            .await
            .unwrap()[0];
        let (warehouse, stock): (i64, i64) = (row.get(0), row.get(1));
        let env = tx.env().with_company(company).unwrap();
        let create = async |tx: &mut Transaction, model: &str, vals: RawVals| -> i64 {
            env.records(model)
                .unwrap()
                .create(tx, vec![vals])
                .await
                .unwrap()
                .ids()[0]
        };
        for (name, trigger, priced) in [
            ("no vendor", "auto", false),
            ("automatic", "auto", true),
            ("by hand", "manual", true),
            ("snoozed", "auto", true),
            ("is_storable", "auto", true),
            ("purchase_ok", "auto", true),
            ("active", "auto", true),
        ] {
            let product = create(
                &mut tx,
                "product.product",
                RawVals::new()
                    .set_cell("name", text(name))
                    .set_cell("is_storable", Cell::Bool(true)),
            )
            .await;
            if priced {
                create(
                    &mut tx,
                    "product.supplierinfo",
                    RawVals::new()
                        .set_cell("partner_id", Cell::Id(k.vendor))
                        .set_cell("product_id", Cell::Id(product))
                        .set_cell("price", Cell::Decimal(dec("4"))),
                )
                .await;
            }
            create(
                &mut tx,
                "stock.warehouse.orderpoint",
                RawVals::new()
                    .set_cell("name", text(name))
                    .set_cell("trigger", text(trigger))
                    .set_cell("product_id", Cell::Id(product))
                    .set_cell("company_id", Cell::Id(company))
                    .set_cell("warehouse_id", Cell::Id(warehouse))
                    .set_cell("location_id", Cell::Id(stock))
                    .set_cell("product_min_qty", Cell::Decimal(dec("10")))
                    .set_cell("product_max_qty", Cell::Decimal(dec("40"))),
            )
            .await;
            // The last rules are named after what their product lost since.
            if ["is_storable", "purchase_ok", "active"].contains(&name) {
                env.records("product.product")
                    .unwrap()
                    .browse([product])
                    .unwrap()
                    .write(&mut tx, RawVals::new().set_cell(name, Cell::Bool(false)))
                    .await
                    .unwrap();
            }
        }
        let unwanted: [(String, Vec<Decimal>, Option<String>); 3] =
            ["is_storable", "purchase_ok", "active"].map(|n| (n.to_owned(), vec![], None));
        let snooze = async |tx: &mut Transaction, days: i32| {
            tx.execute(
                "UPDATE stock_warehouse_orderpoint
                 SET snoozed_until=(now() AT TIME ZONE 'UTC')::date + $1::int4 WHERE name='snoozed'",
                &[&days],
            )
            .await
            .unwrap();
        };
        snooze(&mut tx, 0).await;
        tx.commit().await.unwrap();
        drop(tx);

        // Twice the same: a pending quotation is not drafted again.
        for _ in 0..2 {
            hourly_run(&orm).await;
            let seen = outcome(&orm).await;
            let refusal = seen[0].2.clone().unwrap();
            assert!(refusal.contains("No eligible vendor price"), "{refusal}");
            assert_eq!(seen[4..], unwanted);
            assert_eq!(
                seen[..4],
                [
                    ("no vendor".to_owned(), vec![], Some(refusal)),
                    ("automatic".to_owned(), vec![dec("40")], None),
                    ("by hand".to_owned(), vec![], None),
                    ("snoozed".to_owned(), vec![], None),
                ]
            );
        }

        // A rule that the run no longer handles keeps no refusal.
        let trigger = async |value: &str| {
            let mut tx = orm.begin(SUPERUSER_ID).await.unwrap();
            tx.execute(
                "UPDATE stock_warehouse_orderpoint SET trigger=$1 WHERE name='no vendor'",
                &[&value],
            )
            .await
            .unwrap();
            tx.commit().await.unwrap();
        };
        trigger("manual").await;
        hourly_run(&orm).await;
        assert_eq!(
            outcome(&orm).await[0],
            ("no vendor".to_owned(), vec![], None)
        );
        trigger("auto").await;

        // The day after the snooze and with a vendor price both are ordered and the refusal goes.
        let mut tx = erp_testkit::begin_audited_fixture(&orm, SUPERUSER_ID)
            .await
            .unwrap();
        snooze(&mut tx, -1).await;
        let product: i64 = tx
            .query(
                "SELECT product_id FROM stock_warehouse_orderpoint WHERE name='no vendor'",
                &[],
            )
            .await
            .unwrap()[0]
            .get(0);
        tx.env()
            .with_company(company)
            .unwrap()
            .records("product.supplierinfo")
            .unwrap()
            .create(
                &mut tx,
                vec![
                    RawVals::new()
                        .set_cell("partner_id", Cell::Id(k.vendor))
                        .set_cell("product_id", Cell::Id(product))
                        .set_cell("price", Cell::Decimal(dec("4"))),
                ],
            )
            .await
            .unwrap();
        tx.commit().await.unwrap();
        drop(tx);
        hourly_run(&orm).await;
        let seen = outcome(&orm).await;
        assert_eq!(seen[4..], unwanted);
        assert_eq!(
            seen[..4],
            [
                ("no vendor".to_owned(), vec![dec("40")], None),
                ("automatic".to_owned(), vec![dec("40")], None),
                ("by hand".to_owned(), vec![], None),
                ("snoozed".to_owned(), vec![dec("40")], None),
            ]
        );

        // Nobody else runs it, whatever rights they have on the rules.
        let mut tx = orm.begin(clerk).await.unwrap();
        let args = erp_sdk::jobs::StepArgs {
            payload: erp_sdk::serde_json::Value::Null,
            progress: None,
            attempt: 1,
        };
        let rules = tx.env().records("stock.warehouse.orderpoint").unwrap();
        refused(
            tx.savepoint(async move |tx| {
                rules
                    .call::<_, erp_sdk::jobs::StepOutcome>(tx, "_replenish_due", (args,))
                    .await
                    .map(|_| ())
            })
            .await,
            ErrorKind::Access,
            &["Only the stock reservation scheduler"],
        );
        tx.rollback().await.unwrap();
    });
}

/// State and quantity of the orders of the rule `name`, by age.
async fn ordered(tx: &mut Transaction, name: &str) -> Vec<(String, Decimal)> {
    tx.query(
        "SELECT o.state, l.product_qty FROM purchase_order o
         JOIN purchase_order_line l ON l.order_id=o.id WHERE o.origin=$1 ORDER BY o.id",
        &[&name],
    )
    .await
    .unwrap()
    .iter()
    .map(|row| (row.get(0), row.get(1)))
    .collect()
}

#[test]
fn the_hourly_run_orders_nothing_twice() {
    run_body(|| async {
        let (_db, orm) = installed(&["purchase_stock"]).await;
        let mut tx = erp_testkit::begin_audited_fixture(&orm, SUPERUSER_ID)
            .await
            .unwrap();
        let company = xmlid(&mut tx, "base", "main_company").await;
        let customers = xmlid(&mut tx, "stock", "stock_location_customers").await;
        let admin_group = xmlid(&mut tx, "base", "group_system").await;
        user(&mut tx, "rules-admin", &[admin_group], &[company]).await;
        let k = catalog(&mut tx, company).await;
        set(
            &mut tx,
            company,
            vec![("stock.horizon_days", Value::Int(14))],
        )
        .await;
        let row = &tx
            .query(
                "SELECT id, lot_stock_id FROM stock_warehouse WHERE active AND company_id=$1",
                &[&company],
            )
            .await
            .unwrap()[0];
        let (warehouse, stock): (i64, i64) = (row.get(0), row.get(1));
        let env = tx.env().with_company(company).unwrap();
        let create = async |tx: &mut Transaction, model: &str, vals: RawVals| -> i64 {
            env.records(model)
                .unwrap()
                .create(tx, vec![vals])
                .await
                .unwrap()
                .ids()[0]
        };
        let (mut products, mut points) = (Vec::new(), Vec::new());
        for (name, delay, min, max, manual) in [
            ("late", 30, "10", "40", "0"),
            ("by hand", 0, "20", "100", "500"),
            ("trimmed", 0, "20", "100", "500"),
        ] {
            let product = create(
                &mut tx,
                "product.product",
                RawVals::new()
                    .set_cell("name", text(name))
                    .set_cell("is_storable", Cell::Bool(true)),
            )
            .await;
            create(
                &mut tx,
                "product.supplierinfo",
                RawVals::new()
                    .set_cell("partner_id", Cell::Id(k.vendor))
                    .set_cell("product_id", Cell::Id(product))
                    .set_cell("delay", Cell::Int(delay))
                    .set_cell("price", Cell::Decimal(dec("4"))),
            )
            .await;
            let point = create(
                &mut tx,
                "stock.warehouse.orderpoint",
                RawVals::new()
                    .set_cell("name", text(name))
                    .set_cell("product_id", Cell::Id(product))
                    .set_cell("company_id", Cell::Id(company))
                    .set_cell("warehouse_id", Cell::Id(warehouse))
                    .set_cell("location_id", Cell::Id(stock))
                    .set_cell("product_min_qty", Cell::Decimal(dec(min)))
                    .set_cell("product_max_qty", Cell::Decimal(dec(max)))
                    .set_cell("qty_to_order_manual", Cell::Decimal(dec(manual))),
            )
            .await;
            products.push(product);
            points.push(point);
        }
        tx.commit().await.unwrap();
        drop(tx);
        hourly_run(&orm).await;

        // A buyer confirms all three, one of them for less.
        let mut tx = erp_testkit::begin_audited_fixture(&orm, SUPERUSER_ID)
            .await
            .unwrap();
        let mut confirmed = Vec::new();
        for (name, drafted) in [("late", "40"), ("by hand", "500"), ("trimmed", "500")] {
            assert_eq!(
                ordered(&mut tx, name).await,
                [("draft".to_owned(), dec(drafted))]
            );
            let id: i64 = tx
                .query("SELECT id FROM purchase_order WHERE origin=$1", &[&name])
                .await
                .unwrap()[0]
                .get(0);
            let order = orders(&tx, &[company]).browse([id]).unwrap();
            if name == "trimmed" {
                let line = lines_of(&mut tx, &[company], &order).await.remove(0);
                write(
                    &mut tx,
                    &line,
                    RawVals::new().set_cell("product_qty", Cell::Decimal(dec("480"))),
                )
                .await
                .unwrap();
            }
            act(&mut tx, &order, "button_confirm").await.unwrap();
            confirmed.push(id);
        }
        // The rules as an earlier version left them: it never cleared a quantity set by hand.
        for (name, touched) in [("by hand", true), ("trimmed", false)] {
            tx.execute(
                "UPDATE stock_warehouse_orderpoint SET qty_to_order_manual=500,
                        write_date=CASE WHEN $2 THEN now() AT TIME ZONE 'UTC' ELSE create_date END
                 WHERE name=$1",
                &[&name, &touched],
            )
            .await
            .unwrap();
        }
        tx.commit().await.unwrap();
        drop(tx);

        // The late goods arrive after the horizon, the others are far above the minimum.
        hourly_run(&orm).await;
        let mut tx = erp_testkit::begin_audited_fixture(&orm, SUPERUSER_ID)
            .await
            .unwrap();
        for (name, quantity) in [("late", "40"), ("by hand", "500"), ("trimmed", "480")] {
            assert_eq!(
                ordered(&mut tx, name).await,
                [("purchase".to_owned(), dec(quantity))]
            );
        }
        let env = tx.env().with_company(company).unwrap();
        let rules = env.records("stock.warehouse.orderpoint").unwrap();
        let late = rules.browse([points[0]]).unwrap();
        assert_eq!(shows(&mut tx, &late).await, ["0", "0", "40"].map(dec));
        for button in ["action_replenish", "action_replenish_buy"] {
            let Value::Json(action) = late.call::<(), Value>(&mut tx, button, ()).await.unwrap()
            else {
                panic!("expected the order that is on its way")
            };
            assert_eq!(action["res_id"].as_i64(), Some(confirmed[0]));
        }

        // An upgrade clears what was ordered and keeps a quantity that was entered since.
        write(
            &mut tx,
            &late,
            RawVals::new().set_cell("qty_to_order_manual", Cell::Decimal(dec("7"))),
        )
        .await
        .unwrap();
        tx.batch(include_str!(
            "../../../../addons/purchase_stock/migrations/1.8/post-ordered-manual-quantities.sql"
        ))
        .await
        .unwrap();
        for (point, manual) in points.iter().zip(["7", "0", "0"]) {
            let rule = rules.browse([*point]).unwrap();
            tx.invalidate_records(&rule, None).await.unwrap();
            assert_eq!(
                num(&mut tx, &rule, "qty_to_order_manual").await,
                dec(manual)
            );
        }
        for (product, sold) in [(products[1], "490"), (products[2], "470")] {
            planned(
                &mut tx,
                company,
                "out_type_id",
                (stock, customers),
                product,
                sold,
            )
            .await;
        }
        tx.commit().await.unwrap();
        drop(tx);

        // Below the minimum each rule asks for what is missing, or for the quantity set by hand.
        hourly_run(&orm).await;
        let mut tx = orm.begin(SUPERUSER_ID).await.unwrap();
        for (name, before, now) in [
            ("late", "40", "7"),
            ("by hand", "500", "90"),
            ("trimmed", "480", "90"),
        ] {
            assert_eq!(
                ordered(&mut tx, name).await,
                [
                    ("purchase".to_owned(), dec(before)),
                    ("draft".to_owned(), dec(now))
                ]
            );
        }
        tx.rollback().await.unwrap();
    });
}
