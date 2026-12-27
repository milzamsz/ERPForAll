// SPDX-License-Identifier: MIT OR Apache-2.0
use super::invoiced_history::{sequence_cursors, stock_outputs};
use super::*;
use erp_sdk::ValueMap;

fn map(v: ValueMap) -> Value {
    Value::Map(std::sync::Arc::new(v))
}
async fn original(tx: &mut Transaction, model: &str, id: i64, prefix: &str) -> String {
    let alias = format!("{prefix}_{id}");
    tx.execute(
        "INSERT INTO ir_model_data(module,name,model,res_id) VALUES('__import__',$1,$2,$3)",
        &[&alias, &model, &id],
    )
    .await
    .unwrap();
    format!("__import__.{alias}")
}

async fn balances(tx: &mut Transaction) -> Vec<String> {
    let rows=tx.query("SELECT (SELECT count(*) FROM account_move_line)::text,
            (SELECT coalesce(bit_xor(hashtextextended(to_jsonb(q)::text,0)),0) FROM stock_quant q)::text",&[]).await.unwrap();
    (0..2).map(|index| rows[0].get(index)).collect()
}

async fn original_bill(
    tx: &mut Transaction,
    f: &Fixture,
    quantity: Decimal,
    invoice_date: &str,
) -> (Records, String, String) {
    let line = RawVals::new()
        .set_cell("product_id", Cell::Id(f.desk))
        .set_cell(
            "product_uom_id",
            Cell::Id(xmlid(tx, "uom", "product_uom_unit").await),
        )
        .set_cell("quantity", Cell::Decimal(quantity))
        .set_cell("price_unit", Cell::Decimal(Decimal::TEN))
        .set_cell("name", text("Original goods"));
    let bill = env_of(tx, f.company)
        .records("account.move")
        .unwrap()
        .create(
            tx,
            vec![
                RawVals::new()
                    .set_cell("move_type", text("in_invoice"))
                    .set_cell("partner_id", Cell::Id(f.vendor))
                    .set_cell(
                        "invoice_date",
                        Cell::Date(erp_fields::Date::parse_odoo(invoice_date).unwrap()),
                    )
                    .set_commands("invoice_line_ids", [Command::create(line)]),
            ],
        )
        .await
        .unwrap();
    bill.call::<_, ()>(tx, "action_post", ()).await.unwrap();
    let id = bill.int().unwrap();
    let item: i64 = tx
        .query(
            "SELECT id FROM account_move_line WHERE move_id=$1 AND display_type='product'",
            &[&id],
        )
        .await
        .unwrap()[0]
        .get(0);
    let key = original(tx, "account.move", id, "bill").await;
    let item_key = original(tx, "account.move.line", item, "item").await;
    (bill, key, item_key)
}

/// The open receipt holds what was not received yet, and its arrival completes the order.
async fn receive_remainder(
    tx: &mut Transaction,
    order: &Records,
    receipt: &Records,
    lines: &Records,
) {
    assert_eq!(receipt.cell(tx, "state").await.unwrap(), text("assigned"));
    assert_eq!(
        receipt
            .related(tx, "purchase_order_id")
            .await
            .unwrap()
            .ids(),
        order.ids()
    );
    let moves = receipt.related(tx, "move_ids").await.unwrap();
    let mut demand = moves.cells(tx, "product_uom_qty").await.unwrap();
    demand.sort_by_cached_key(|quantity| format!("{quantity:?}"));
    assert_eq!(
        demand,
        [Decimal::new(7, 1), Decimal::new(8, 1), Decimal::ONE].map(Cell::Decimal)
    );
    receipt
        .call::<_, ()>(tx, "button_validate", ())
        .await
        .unwrap();
    for line in lines.iter() {
        let Cell::Str(name) = line.cell(tx, "name").await.unwrap() else {
            panic!("missing purchase line name");
        };
        if name.starts_with("Goods") {
            assert_eq!(
                line.cell(tx, "qty_received").await.unwrap(),
                Cell::Decimal(Decimal::ONE)
            );
            assert_eq!(
                line.cell(tx, "awaiting_receipt").await.unwrap(),
                Cell::Bool(false)
            );
        }
    }
    assert_eq!(
        order.cell(tx, "receipt_missing").await.unwrap(),
        Cell::Bool(false)
    );
}

#[test]
fn adopts_completed_goods_and_manual_service_without_repeating_receiving_or_billing() {
    run(async {
        let f = setup().await;
        let system = build_system(f.db.pool().clone(), true);
        let mods = ["purchase_stock", "stock_account", "trade_history_migration"]
            .map(|m| ModuleName::new(m).unwrap());
        let installed = system
            .button_immediate_install(&system.system_env(Context::new()), &mods)
            .await
            .unwrap();
        let orm = installed.orm;
        let mut tx = orm.begin(SUPERUSER_ID).await.unwrap();
        let env = env_of(&tx, f.company);
        let import = env.records("trade.history.receipt").unwrap();
        let wh: i64 = tx
            .query(
                "SELECT id FROM stock_warehouse WHERE company_id=$1 ORDER BY id LIMIT 1",
                &[&f.company],
            )
            .await
            .unwrap()[0]
            .get(0);
        let when = "2020-01-02 09:00:00";
        let date = erp_fields::DateTime::parse_odoo(when).unwrap();
        let item = |p, name| {
            Command::create(
                RawVals::new()
                    .set_cell("name", text(name))
                    .set_cell("product_id", Cell::Id(p))
                    .set_cell("product_qty", Cell::Decimal(Decimal::ONE))
                    .set_cell("price_unit", Cell::Decimal(Decimal::TEN)),
            )
        };
        let mut replay_candidate = None;
        for (i, repeated) in [false, true].into_iter().enumerate() {
            let mut items = vec![item(f.desk, "Goods A"), item(f.service, "Service")];
            if !repeated {
                items.push(item(f.desk, "Goods B"));
                items.push(item(f.desk, "Goods C"));
            }
            items.push(Command::create(
                RawVals::new()
                    .set_cell("display_type", text("line_section"))
                    .set_cell("name", text("Schedule")),
            ));
            let id = create(
                &mut tx,
                f.company,
                "purchase.order",
                RawVals::new()
                    .set_cell("partner_id", Cell::Id(f.vendor))
                    .set_cell("warehouse_id", Cell::Id(wh))
                    .set_cell("date_order", Cell::DateTime(date))
                    .set_commands("order_line", items),
            )
            .await;
            let order = env.records("purchase.order").unwrap().browse([id]).unwrap();
            let Cell::Str(number) = order.cell(&mut tx, "name").await.unwrap() else {
                panic!("no order number")
            };
            let order_key = original(&mut tx, "purchase.order", id, "po").await;
            let lines = order.related(&mut tx, "order_line").await.unwrap();
            let mut quantities = ValueMap::new();
            let mut goods = Vec::new();
            for line in lines.iter() {
                let xid =
                    original(&mut tx, "purchase.order.line", line.int().unwrap(), "pol").await;
                let Cell::Str(name) = line.cell(&mut tx, "name").await.unwrap() else {
                    panic!("no line name")
                };
                let q = match name.as_ref() {
                    "Goods A" => {
                        goods.push(xid.clone());
                        if repeated { "0.5" } else { "0.2" }
                    }
                    "Goods B" => {
                        goods.push(xid.clone());
                        "0.3"
                    }
                    "Service" => "0.75",
                    "Goods C" | "Schedule" => "0",
                    _ => panic!("unexpected fixture purchase line"),
                };
                quantities.insert(xid, Value::str(q));
            }
            let name = format!("received_purchase_{i}");
            let (pid, stock) = super::completed_receipts::stage_for_order(
                &mut tx,
                &env,
                &f,
                f.desk,
                &name,
                "2020-02-01 08:00:00",
                Some(&number),
            )
            .await;
            let make_moves = |b: &str| {
                map(ValueMap::from([
                    (format!("__import__.{name}_m0"), Value::str(&goods[0])),
                    (format!("__import__.{name}_m1"), Value::str(b)),
                ]))
            };
            let moves = make_moves(if repeated { &goods[0] } else { &goods[1] });
            let mut data = ValueMap::from([
                ("model".into(), Value::str("purchase.order")),
                (
                    "state".into(),
                    Value::str(if repeated { "done" } else { "purchase" }),
                ),
                ("company_id".into(), Value::Int(f.company)),
                ("order_id".into(), Value::Int(id)),
                ("number".into(), Value::str(&number)),
                ("partner_id".into(), Value::Int(f.vendor)),
                (
                    "currency_id".into(),
                    Value::Int(
                        order
                            .related(&mut tx, "currency_id")
                            .await
                            .unwrap()
                            .int()
                            .unwrap(),
                    ),
                ),
                ("order_date".into(), Value::str(when)),
                ("approval_date".into(), Value::str("2020-01-03 10:00:00")),
                ("line_count".into(), Value::Int(lines.len() as i64)),
                (
                    "amount_total".into(),
                    Value::str(if repeated { "20" } else { "40" }),
                ),
                ("digest".into(), Value::str("b".repeat(64))),
                ("source_has_stock_moves".into(), Value::Bool(true)),
                ("external_id".into(), Value::str(order_key)),
                ("purchase_move_lines".into(), moves),
                ("received_quantities".into(), map(quantities)),
                ("completed_receipt".into(), map(stock.clone())),
            ]);
            let method = "restore_received_purchase";
            assert!(
                import
                    .call::<_, i64>(&mut tx, method, (map(data.clone()),))
                    .await
                    .is_err()
            );
            import
                .call::<_, i64>(&mut tx, "restore_completed_receipt", (map(stock),))
                .await
                .unwrap();
            let mut bills = Vec::new();
            let periods = if repeated {
                vec![
                    ("2020-02-02", Decimal::new(2, 1)),
                    ("2020-03-02", Decimal::new(3, 1)),
                ]
            } else {
                vec![("2020-02-02", Decimal::new(2, 1))]
            };
            for (period, amount) in periods {
                bills.push((
                    period,
                    amount,
                    original_bill(&mut tx, &f, amount, period).await,
                ));
            }
            assert!(
                import
                    .with_user(f.clerk)
                    .call::<_, i64>(&mut tx, method, (map(data.clone()),))
                    .await
                    .is_err()
            );
            let before = stock_outputs(&mut tx).await;
            let cursors = sequence_cursors(&mut tx).await;
            let ledger = balances(&mut tx).await;
            let mut wrong_company = data.clone();
            wrong_company.insert("company_id".into(), Value::Int(f.company + 1));
            assert_eq!(
                import
                    .call::<_, i64>(&mut tx, method, (map(wrong_company),))
                    .await
                    .unwrap_err()
                    .kind(),
                ErrorKind::Access
            );
            let mut bad = data.clone();
            bad.insert("purchase_move_lines".into(), map(ValueMap::new()));
            assert!(
                import
                    .call::<_, i64>(&mut tx, method, (map(bad),))
                    .await
                    .is_err()
            );
            assert_eq!(order.cell(&mut tx, "state").await.unwrap(), text("draft"));
            assert_eq!(
                order.cell(&mut tx, "receipt_count").await.unwrap(),
                Cell::Int(0)
            );
            let rec = import
                .call::<_, i64>(&mut tx, method, (map(data.clone()),))
                .await
                .unwrap();
            // Only the open order gets a receipt for the goods that are still to come.
            let restored = stock_outputs(&mut tx).await;
            let mut expected = before;
            if !repeated {
                expected[0] += 1;
                expected[1] += 3;
                expected[2] = restored[2];
            }
            assert_eq!(restored, expected);
            let cursors = if repeated {
                cursors
            } else {
                sequence_cursors(&mut tx).await
            };
            assert_eq!(
                rec,
                import
                    .call::<_, i64>(&mut tx, method, (map(data.clone()),))
                    .await
                    .unwrap()
            );
            let newest = order.related(&mut tx, "direct_receipt_id").await.unwrap();
            assert_eq!(newest.int().unwrap() == pid, repeated);
            assert_eq!(
                order.cell(&mut tx, "receipt_count").await.unwrap(),
                Cell::Int(if repeated { 1 } else { 2 })
            );
            assert_eq!(
                order.cell(&mut tx, "locked").await.unwrap(),
                Cell::Bool(repeated)
            );
            assert_eq!(
                env.records("stock.picking")
                    .unwrap()
                    .browse([pid])
                    .unwrap()
                    .related(&mut tx, "purchase_order_id")
                    .await
                    .unwrap()
                    .int()
                    .unwrap(),
                id
            );
            assert_eq!(restored, stock_outputs(&mut tx).await);
            assert_eq!(cursors, sequence_cursors(&mut tx).await);
            assert_eq!(ledger, balances(&mut tx).await);
            for (period, amount, (bill, bill_ref, item_ref)) in &bills {
                let bill_args = (
                    bill_ref.clone(),
                    vec![item_ref.clone()],
                    vec![goods[0].clone()],
                    vec![amount.to_string()],
                );
                for _ in 0..2 {
                    bill.call::<_, ()>(
                        &mut tx,
                        "action_adopt_issued_purchase_items",
                        bill_args.clone(),
                    )
                    .await
                    .unwrap();
                }
                assert_eq!(
                    bill.cell(&mut tx, "invoice_date").await.unwrap(),
                    Cell::Date(erp_fields::Date::parse_odoo(period).unwrap())
                );
            }
            assert_eq!(
                order.cell(&mut tx, "date_order").await.unwrap(),
                Cell::DateTime(date)
            );
            assert_eq!(
                order.cell(&mut tx, "state").await.unwrap(),
                text("purchase")
            );
            for line in lines.iter() {
                let Cell::Str(name) = line.cell(&mut tx, "name").await.unwrap() else {
                    panic!("missing purchase line name");
                };
                let expected = match name.as_ref() {
                    "Goods A" if repeated => Decimal::new(5, 1),
                    "Goods A" => Decimal::new(2, 1),
                    "Goods B" => Decimal::new(3, 1),
                    "Service" => Decimal::new(75, 2),
                    "Goods C" | "Schedule" => Decimal::ZERO,
                    _ => unreachable!("unexpected fixture line"),
                };
                if name.as_ref() == "Schedule" {
                    continue;
                }
                assert_eq!(
                    line.cell(&mut tx, "product_qty").await.unwrap(),
                    Cell::Decimal(Decimal::ONE)
                );
                assert_eq!(
                    line.cell(&mut tx, "qty_received").await.unwrap(),
                    Cell::Decimal(expected)
                );
                assert_eq!(
                    line.cell(&mut tx, "qty_invoiced").await.unwrap(),
                    Cell::Decimal(if name.as_ref() == "Goods A" {
                        expected
                    } else {
                        Decimal::ZERO
                    })
                );
                let origins = line.related(&mut tx, "direct_bill_line_ids").await.unwrap();
                assert_eq!(
                    origins.len(),
                    if name.as_ref() == "Goods A" {
                        bills.len()
                    } else {
                        0
                    }
                );
            }
            assert_eq!(
                rec,
                import
                    .call::<_, i64>(&mut tx, method, (map(data.clone()),))
                    .await
                    .unwrap()
            );
            assert_eq!(restored, stock_outputs(&mut tx).await);
            assert_eq!(ledger, balances(&mut tx).await);
            assert_eq!(cursors, sequence_cursors(&mut tx).await);
            if !repeated {
                receive_remainder(&mut tx, &order, &newest, &lines).await;
                assert_eq!(
                    rec,
                    import
                        .call::<_, i64>(&mut tx, method, (map(data.clone()),))
                        .await
                        .unwrap(),
                    "the restore can be repeated after the remaining goods arrived"
                );
                assert_eq!(
                    order.cell(&mut tx, "receipt_count").await.unwrap(),
                    Cell::Int(2)
                );
            }
            replay_candidate = Some((id, data.clone(), rec));
            data.insert("approval_date".into(), Value::str("2020-01-03 10:00:01"));
            assert!(
                import
                    .call::<_, i64>(&mut tx, method, (map(data),))
                    .await
                    .is_err()
            );
        }
        tx.commit().await.unwrap();
        let (id, proof, receipt) = replay_candidate.unwrap();
        let mut locked = orm.begin(SUPERUSER_ID).await.unwrap();
        env_of(&locked, f.company)
            .records("purchase.order")
            .unwrap()
            .browse([id])
            .unwrap()
            .lock_for_update(&mut locked, false)
            .await
            .unwrap();
        let mut writer = orm.begin(SUPERUSER_ID).await.unwrap();
        let import = env_of(&writer, f.company)
            .records("trade.history.receipt")
            .unwrap();
        let method = "restore_received_purchase";
        assert_eq!(
            import
                .call::<_, i64>(&mut writer, method, (map(proof.clone()),))
                .await
                .unwrap_err()
                .kind(),
            ErrorKind::Lock
        );
        locked.rollback().await.unwrap();
        assert_eq!(
            import
                .call::<_, i64>(&mut writer, method, (map(proof),))
                .await
                .unwrap(),
            receipt
        );
        writer.rollback().await.unwrap();
    });
}
