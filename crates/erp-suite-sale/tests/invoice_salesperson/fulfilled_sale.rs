// SPDX-License-Identifier: MIT OR Apache-2.0
use super::*;

fn map<const N: usize>(pairs: [(&str, Value); N]) -> Value {
    Value::Map(std::sync::Arc::new(
        pairs.into_iter().map(|(k, v)| (k.to_owned(), v)).collect(),
    ))
}

async fn original(tx: &mut Transaction, model: &str, alias: &str, id: i64) {
    tx.execute("INSERT INTO ir_model_data(module,name,model,res_id,noupdate) VALUES('__import__',$1,$2,$3,true)",&[&alias,&model,&id]).await.unwrap();
}

async fn ledger(tx: &mut Transaction) -> String {
    tx.query("SELECT md5(COALESCE(string_agg(to_jsonb(l)::text, '|' ORDER BY l.id),'')) FROM account_move_line l",&[]).await.unwrap()[0].get(0)
}

#[test]
fn a_closed_goods_sale_adopts_a_partial_delivery_and_two_issued_invoices_in_different_periods() {
    run(async {
        let f = setup().await;
        let system = build_system(f.db.pool().clone(), true);
        let modules =
            ["sale_stock", "trade_history_migration"].map(|n| ModuleName::new(n).unwrap());
        let install = system
            .button_immediate_install(&system.system_env(Context::new()), &modules)
            .await
            .unwrap();
        assert!(install.post_commit.is_clean());
        let orm = install.orm;
        let mut tx = orm.begin(SUPERUSER_ID).await.unwrap();
        let env = env_of(&tx, f.company);
        let warehouse=&tx.query("SELECT id,out_type_id,lot_stock_id FROM stock_warehouse WHERE company_id=$1 ORDER BY id LIMIT 1",&[&f.company]).await.unwrap()[0];
        let (wh, op, src): (i64, i64, i64) = (warehouse.get(0), warehouse.get(1), warehouse.get(2));
        let dst = xmlid(&mut tx, "stock", "stock_location_customers").await;
        let unit = xmlid(&mut tx, "uom", "product_uom_unit").await;
        let day = "2020-01-10 13:10:00";
        let stamp = Cell::DateTime(erp_fields::DateTime::parse_odoo(day).unwrap());
        let item = |sale: bool, quantity: i64, price: i64| {
            Command::create(
                RawVals::new()
                    .set_cell("product_id", Cell::Id(f.desk))
                    .set_cell("name", text("Original goods"))
                    .set_cell("product_uom_id", Cell::Id(unit))
                    .set_cell(
                        if sale { "product_uom_qty" } else { "quantity" },
                        Cell::Decimal(Decimal::from(quantity)),
                    )
                    .set_cell("price_unit", Cell::Decimal(Decimal::from(price))),
            )
        };
        let oid = create(
            &mut tx,
            f.company,
            "sale.order",
            RawVals::new()
                .set_cell("name", text("Historical goods"))
                .set_cell("date_order", stamp.clone())
                .set_cell("partner_id", Cell::Id(f.customer))
                .set_cell("warehouse_id", Cell::Id(wh))
                .set_commands("order_line", [item(true, 4, 10), item(true, 2, 20)]),
        )
        .await;
        original(&mut tx, "sale.order", "sale", oid).await;
        let order = env.records("sale.order").unwrap().browse([oid]).unwrap();
        let lines = order.related(&mut tx, "order_line").await.unwrap();
        let mut lids = lines.ids();
        lids.sort_unstable();
        for (id, key) in lids.iter().zip(["line_one", "line_two"]) {
            original(&mut tx, "sale.order.line", key, *id).await;
        }
        let pid = create(
            &mut tx,
            f.company,
            "stock.picking",
            RawVals::new()
                .set_cell("name", text("Partial dispatch"))
                .set_cell("origin", text("Historical goods"))
                .set_cell("partner_id", Cell::Id(f.customer))
                .set_cell("picking_type_id", Cell::Id(op))
                .set_cell("location_id", Cell::Id(src))
                .set_cell("location_dest_id", Cell::Id(dst))
                .set_cell("scheduled_date", stamp.clone())
                .set_commands(
                    "move_ids",
                    [Command::create(
                        RawVals::new()
                            .set_cell("company_id", Cell::Id(f.company))
                            .set_cell("product_id", Cell::Id(f.desk))
                            .set_cell("uom_id", Cell::Id(unit))
                            .set_cell("location_id", Cell::Id(src))
                            .set_cell("location_dest_id", Cell::Id(dst))
                            .set_cell("date", stamp.clone())
                            .set_cell("product_uom_qty", Cell::Decimal(Decimal::TWO)),
                    )],
                ),
        )
        .await;
        let picking = env.records("stock.picking").unwrap().browse([pid]).unwrap();
        picking
            .call::<(), ()>(&mut tx, "action_assign", ())
            .await
            .unwrap();
        picking
            .call::<(), ()>(&mut tx, "button_validate", ())
            .await
            .unwrap();
        let mov = picking
            .related(&mut tx, "move_ids")
            .await
            .unwrap()
            .int()
            .unwrap();
        original(&mut tx, "stock.move", "dispatch_line", mov).await;
        original(&mut tx, "stock.picking", "dispatch", pid).await;
        let completed:String=tx.query("SELECT to_char(date_done,'YYYY-MM-DD HH24:MI:SS.US') FROM stock_picking WHERE id=$1",&[&pid]).await.unwrap()[0].get(0);
        let mut expected_invoices = Vec::new();
        let mut originals = erp_sdk::ValueMap::new();
        for (i, (date, qty, price)) in [("2020-02-10", 1, 10), ("2020-03-11", 2, 20)]
            .into_iter()
            .enumerate()
        {
            let reference = format!("Original invoice {i}");
            let alias = format!("invoice_{i}");
            let it = format!("issued_{i}");
            let mid = create(
                &mut tx,
                f.company,
                "account.move",
                RawVals::new()
                    .set_cell("move_type", text("out_invoice"))
                    .set_cell("ref", text(&reference))
                    .set_cell("partner_id", Cell::Id(f.customer))
                    .set_cell(
                        "invoice_date",
                        Cell::Date(erp_fields::Date::parse_odoo(date).unwrap()),
                    )
                    .set_commands("invoice_line_ids", [item(false, qty, price)]),
            )
            .await;
            let invoice = env.records("account.move").unwrap().browse([mid]).unwrap();
            invoice
                .call::<(), ()>(&mut tx, "action_post", ())
                .await
                .unwrap();
            let iid = invoice
                .related(&mut tx, "invoice_line_ids")
                .await
                .unwrap()
                .int()
                .unwrap();
            original(&mut tx, "account.move", &alias, mid).await;
            original(&mut tx, "account.move.line", &it, iid).await;
            expected_invoices.push(mid);
            originals.insert(
                format!("__import__.{alias}"),
                map([
                    ("reference", Value::str(reference)),
                    ("date", Value::str(date)),
                    ("amount_total", Value::str((qty * price).to_string())),
                    (
                        "items",
                        map([(
                            &format!("__import__.{it}"),
                            map([
                                (
                                    "line",
                                    Value::str(["__import__.line_one", "__import__.line_two"][i]),
                                ),
                                ("quantity", Value::str(qty.to_string())),
                            ]),
                        )]),
                    ),
                ]),
            );
        }
        let import = env.records("trade.history.receipt").unwrap();
        let method = "restore_fulfilled_sale";
        let quantities = |one: &str| {
            map([
                (
                    "__import__.line_one",
                    map([
                        ("ordered", Value::str("4")),
                        ("delivered", Value::str(one)),
                        ("invoiced", Value::str("1")),
                    ]),
                ),
                (
                    "__import__.line_two",
                    map([
                        ("ordered", Value::str("2")),
                        ("delivered", Value::str("0")),
                        ("invoiced", Value::str("2")),
                    ]),
                ),
            ])
        };
        let Cell::Id(currency) = order.cell(&mut tx, "currency_id").await.unwrap() else {
            panic!("currency")
        };
        let ev = |delivered: &str| {
            map([
                ("model", Value::str("sale.order")),
                ("state", Value::str("done")),
                ("order_id", Value::Int(oid)),
                ("company_id", Value::Int(f.company)),
                ("external_id", Value::str("__import__.sale")),
                ("number", Value::str("Historical goods")),
                ("partner_id", Value::Int(f.customer)),
                ("currency_id", Value::Int(currency)),
                ("line_count", Value::Int(2)),
                ("amount_total", Value::str("80")),
                ("order_date", Value::str(day)),
                ("source_has_stock_moves", Value::Bool(true)),
                ("digest", Value::str("e".repeat(64))),
                ("quantities", quantities(delivered)),
                (
                    "invoices",
                    Value::Map(std::sync::Arc::new(originals.clone())),
                ),
                (
                    "delivery",
                    map([
                        ("number", Value::str("Partial dispatch")),
                        ("external_id", Value::str("__import__.dispatch")),
                        ("completed_at", Value::str(&completed)),
                        (
                            "moves",
                            map([(
                                "__import__.dispatch_line",
                                map([
                                    ("line", Value::str("__import__.line_one")),
                                    ("quantity", Value::str("2")),
                                ]),
                            )]),
                        ),
                    ]),
                ),
            ])
        };
        let before = super::invoiced_history::stock_outputs(&mut tx).await;
        let cursors = super::invoiced_history::sequence_cursors(&mut tx).await;
        let financial = ledger(&mut tx).await;
        assert!(
            import
                .call::<_, i64>(&mut tx, method, (ev("3"),))
                .await
                .is_err()
        );
        assert_eq!(order.cell(&mut tx, "state").await.unwrap(), text("draft"));
        let rid = import
            .call::<_, i64>(&mut tx, method, (ev("2"),))
            .await
            .unwrap();
        tx.commit().await.unwrap();
        let mut tx = orm.begin(SUPERUSER_ID).await.unwrap();
        let env = env_of(&tx, f.company);
        let order = env.records("sale.order").unwrap().browse([oid]).unwrap();
        let same = env
            .records("trade.history.receipt")
            .unwrap()
            .call::<_, i64>(&mut tx, method, (ev("2"),))
            .await
            .unwrap();
        assert_eq!(rid, same);
        assert_eq!(order.cell(&mut tx, "date_order").await.unwrap(), stamp);
        assert_eq!(order.cell(&mut tx, "state").await.unwrap(), text("sale"));
        assert_eq!(
            order.cell(&mut tx, "locked").await.unwrap(),
            Cell::Bool(true)
        );
        assert_eq!(
            order.cell(&mut tx, "direct_delivery_id").await.unwrap(),
            Cell::Id(pid)
        );
        assert_eq!(
            order.cell(&mut tx, "invoice_count").await.unwrap(),
            Cell::Int(2)
        );
        let linked: Vec<i64> = tx.query("SELECT DISTINCT i.move_id FROM sale_invoice_item k JOIN account_move_line i ON i.id=k.invoice_item_id WHERE k.sale_line_id=ANY($1) ORDER BY i.move_id", &[&lids]).await.unwrap().iter().map(|r| r.get(0)).collect();
        assert_eq!(linked, expected_invoices);
        let lines = env
            .records("sale.order.line")
            .unwrap()
            .browse(lids)
            .unwrap();
        assert_eq!(
            lines.cells(&mut tx, "qty_delivered").await.unwrap(),
            [Cell::Decimal(Decimal::TWO), Cell::Decimal(Decimal::ZERO)]
        );
        assert_eq!(
            lines.cells(&mut tx, "qty_invoiced").await.unwrap(),
            [Cell::Decimal(Decimal::ONE), Cell::Decimal(Decimal::TWO)]
        );
        assert_eq!(
            before,
            super::invoiced_history::stock_outputs(&mut tx).await
        );
        assert_eq!(financial, ledger(&mut tx).await);
        assert_eq!(
            cursors,
            super::invoiced_history::sequence_cursors(&mut tx).await
        );
    });
}
