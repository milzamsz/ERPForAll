// SPDX-License-Identifier: MIT OR Apache-2.0
use super::*;

include!("trade_customer_amendment.rs");

#[test]
fn restoring_service_orders_keeps_original_dates_and_creates_no_downstream_documents() {
    run(async {
        let f = setup().await;
        let system = build_system(f.db.pool().clone(), true);
        let modules =
            ["stock", "trade_history_migration"].map(|name| ModuleName::new(name).unwrap());
        let installation = system
            .button_immediate_install(&system.system_env(Context::new()), &modules)
            .await
            .unwrap();
        assert!(installation.post_commit.is_clean());
        let orm = installation.orm;
        let mut tx = orm.begin(SUPERUSER_ID).await.unwrap();
        let env = env_of(&tx, f.company);
        let import = env.records("trade.history.receipt").unwrap();
        let date = "2020-04-06 12:20:30";
        let stamp = erp_fields::DateTime::parse_odoo(date).unwrap();
        // A strict budget of 15 for the account of the vendor bills: it holds one order of 10.
        let budget_line = strict_budget(&mut tx, f.company, 15).await;
        for (model, state, partner, qty, namespace) in [
            (
                "sale.order",
                "done",
                f.customer,
                "product_uom_qty",
                "__import__",
            ),
            (
                "sale.order",
                "done",
                f.customer,
                "product_uom_qty",
                "__export__",
            ),
            (
                "purchase.order",
                "purchase",
                f.vendor,
                "product_qty",
                "__import__",
            ),
            (
                "purchase.order",
                "purchase",
                f.vendor,
                "product_qty",
                "__export__",
            ),
            (
                "purchase.order",
                "draft",
                f.vendor,
                "product_qty",
                "__import__",
            ),
            (
                "purchase.order",
                "cancel",
                f.vendor,
                "product_qty",
                "__export__",
            ),
        ] {
            let ids = create(
                &mut tx,
                f.company,
                model,
                RawVals::new()
                    .set_cell("partner_id", Cell::Id(partner))
                    .set_cell("company_id", Cell::Id(f.company))
                    .set_cell("date_order", Cell::DateTime(stamp))
                    .set_commands(
                        "order_line",
                        [Command::create(
                            RawVals::new()
                                .set_cell("product_id", Cell::Id(f.service))
                                .set_cell("name", text("Service"))
                                .set_cell(qty, Cell::Decimal(Decimal::ONE))
                                .set_cell("price_unit", Cell::Decimal(Decimal::TEN)),
                        )],
                    ),
            )
            .await;
            let order = env.records(model).unwrap().browse([ids]).unwrap();
            if state == "cancel" {
                order
                    .call::<_, ()>(&mut tx, "button_cancel", ())
                    .await
                    .unwrap();
            }
            let key = format!("archived_{}_{}", model.replace('.', "_"), state);
            tx.execute("INSERT INTO ir_model_data(module,name,model,res_id,noupdate) VALUES($1,$2,$3,$4,true)",
                &[&namespace,&key,&model,&ids]).await.unwrap();
            let Cell::Str(number) = order.cell(&mut tx, "name").await.unwrap() else {
                panic!("missing order number")
            };
            let Cell::Id(currency) = order.cell(&mut tx, "currency_id").await.unwrap() else {
                panic!("missing currency")
            };
            let mut data = erp_sdk::ValueMap::from([
                ("model".into(), Value::str(model)),
                ("state".into(), Value::str(state)),
                ("order_id".into(), Value::Int(ids)),
                ("company_id".into(), Value::Int(f.company)),
                ("number".into(), Value::Str(number)),
                ("partner_id".into(), Value::Int(partner)),
                ("currency_id".into(), Value::Int(currency)),
                ("order_date".into(), Value::str(date)),
                ("approval_date".into(), Value::str("2020-04-07 18:00:00")),
                ("line_count".into(), Value::Int(1)),
                ("amount_total".into(), Value::str("10")),
                ("digest".into(), Value::str("a".repeat(64))),
                ("source_has_stock_moves".into(), Value::Bool(true)),
                (
                    "external_id".into(),
                    Value::str(format!("{namespace}.{key}")),
                ),
            ]);
            assert!(
                import
                    .call::<_, i64>(
                        &mut tx,
                        "restore_service_order",
                        (Value::Map(std::sync::Arc::new(data.clone())),)
                    )
                    .await
                    .is_err()
            );
            assert_eq!(
                order.cell(&mut tx, "state").await.unwrap(),
                text(if state == "cancel" { "cancel" } else { "draft" })
            );
            data.insert("source_has_stock_moves".into(), Value::Bool(false));
            let mut bad_identity = data.clone();
            bad_identity.insert("external_id".into(), Value::str("__import__.unbound"));
            assert!(
                import
                    .call::<_, i64>(
                        &mut tx,
                        "restore_service_order",
                        (Value::Map(std::sync::Arc::new(bad_identity)),)
                    )
                    .await
                    .is_err()
            );
            if state == "purchase" && namespace == "__export__" {
                // The imported key above belongs to another order in this company.
                for (field, value) in [
                    ("external_id", Value::str(format!("__import__.{key}"))),
                    ("company_id", Value::Int(f.company + 1)),
                ] {
                    let mut different = data.clone();
                    different.insert(field.into(), value);
                    assert!(
                        import
                            .call::<_, i64>(
                                &mut tx,
                                "restore_service_order",
                                (Value::Map(std::sync::Arc::new(different)),)
                            )
                            .await
                            .is_err()
                    );
                }
                assert_eq!(order.cell(&mut tx, "state").await.unwrap(), text("draft"));
                assert_eq!(
                    order.cell(&mut tx, "date_approve").await.unwrap(),
                    Cell::Null
                );
                order
                    .write_base(
                        &mut tx,
                        RawVals::new().set_cell("date_approve", Cell::DateTime(stamp)),
                    )
                    .await
                    .unwrap();
                let err = import
                    .call::<_, i64>(
                        &mut tx,
                        "restore_service_order",
                        (Value::Map(std::sync::Arc::new(data.clone())),),
                    )
                    .await
                    .expect_err("an existing approval cannot be overwritten");
                assert!(err.to_string().contains("local approval history"));
                assert_eq!(
                    order.cell(&mut tx, "date_approve").await.unwrap(),
                    Cell::DateTime(stamp)
                );
                order
                    .write_base(&mut tx, RawVals::new().set_cell("date_approve", Cell::Null))
                    .await
                    .unwrap();
            }
            let mut bad_amount = data.clone();
            bad_amount.insert("amount_total".into(), Value::str("3000"));
            assert!(
                import
                    .call::<_, i64>(
                        &mut tx,
                        "restore_service_order",
                        (Value::Map(std::sync::Arc::new(bad_amount)),)
                    )
                    .await
                    .is_err()
            );
            let order_lines = order.related(&mut tx, "order_line").await.unwrap();
            let line_id = order_lines.ids()[0];
            if model == "purchase.order" {
                // A pre-existing receipt on an omitted line must not become part of the import.
                order_lines
                    .write_base(
                        &mut tx,
                        RawVals::new().set_cell("qty_received", Cell::Decimal(Decimal::ONE)),
                    )
                    .await
                    .unwrap();
                let unexpected = import
                    .call::<_, i64>(
                        &mut tx,
                        "restore_service_order",
                        (Value::Map(std::sync::Arc::new(data.clone())),),
                    )
                    .await
                    .expect_err("unknown receipt was preserved as original");
                assert!(unexpected.to_string().contains("preexisting receipt"));
                order_lines
                    .write_base(
                        &mut tx,
                        RawVals::new().set_cell("qty_received", Cell::Decimal(Decimal::ZERO)),
                    )
                    .await
                    .unwrap();
                let make_map = |id: i64, qty: &str| {
                    Value::Map(std::sync::Arc::new(erp_sdk::ValueMap::from([(
                        id.to_string(),
                        Value::str(qty),
                    )])))
                };
                let mut bad_line = data.clone();
                bad_line.insert("manual_receipts".into(), make_map(line_id + 300, "0.75"));
                assert!(
                    import
                        .call::<_, i64>(
                            &mut tx,
                            "restore_service_order",
                            (Value::Map(std::sync::Arc::new(bad_line)),)
                        )
                        .await
                        .is_err()
                );
                assert_eq!(
                    order.cell(&mut tx, "state").await.unwrap(),
                    text(if state == "cancel" { "cancel" } else { "draft" })
                );
                data.insert("manual_receipts".into(), make_map(line_id, "0.75"));
            }
            let evidence = Value::Map(std::sync::Arc::new(data.clone()));
            let receipt = import
                .call::<_, i64>(&mut tx, "restore_service_order", (evidence.clone(),))
                .await
                .unwrap();
            assert_eq!(
                import
                    .call::<_, i64>(&mut tx, "restore_service_order", (evidence,))
                    .await
                    .unwrap(),
                receipt
            );
            if state == "purchase" {
                let (committed, status) = if namespace == "__import__" {
                    (10, "ok")
                } else {
                    (20, "exceeded")
                };
                assert_eq!(
                    budget_position(&mut tx, budget_line).await,
                    (Decimal::from(committed), status.to_owned()),
                    "each restored order counts once"
                );
                assert_eq!(
                    tx.notices().iter().any(|notice| {
                        notice.target() == "account.budget"
                            && notice.message().contains("is now exceeded")
                    }),
                    status == "exceeded"
                );
            }
            if model == "sale.order" && namespace == "__import__" {
                check_customer_amendment(&mut tx, &import, &order, &data, receipt, f.vendor).await;
            }
            if model == "sale.order" {
                check_acceptance(&mut tx, &import, &order, &data, receipt).await;
            }
            assert_eq!(
                order.cell(&mut tx, "date_order").await.unwrap(),
                Cell::DateTime(if model == "sale.order" && namespace == "__import__" {
                    erp_fields::DateTime::parse_odoo("2020-04-07 10:00:00").unwrap()
                } else {
                    stamp
                })
            );
            assert_eq!(
                order.cell(&mut tx, "locked").await.unwrap(),
                Cell::Bool(model == "sale.order")
            );
            if model == "purchase.order" {
                assert_eq!(
                    order_lines.cell(&mut tx, "qty_received").await.unwrap(),
                    Cell::Decimal(Decimal::new(75, 2))
                );
                if state == "purchase" {
                    let line_name = format!("original_service_line_{line_id}");
                    tx.execute("INSERT INTO ir_model_data(module,name,model,res_id,noupdate) VALUES('__export__',$1,'purchase.order.line',$2,true)", &[&line_name, &line_id]).await.unwrap();
                    let mut update = erp_sdk::ValueMap::from([
                        ("company_id".into(), Value::Int(f.company)),
                        ("receipt_id".into(), Value::Int(receipt)),
                        ("order_ref".into(), Value::str(format!("{namespace}.{key}"))),
                        (
                            "line_ref".into(),
                            Value::str(format!("__export__.{line_name}")),
                        ),
                        ("previous_digest".into(), Value::str("a".repeat(64))),
                        ("source_digest".into(), Value::str("b".repeat(64))),
                        (
                            "source_updated_at".into(),
                            Value::str("2020-05-01 00:00:00"),
                        ),
                        ("previous_quantity".into(), Value::str("0.5")),
                        ("received_quantity".into(), Value::str("1")),
                    ]);
                    let packet =
                        |m: &erp_sdk::ValueMap| (Value::Map(std::sync::Arc::new(m.clone())),);
                    assert!(
                        import
                            .call::<_, i64>(&mut tx, "advance_service_receipt", packet(&update))
                            .await
                            .is_err()
                    );
                    assert_eq!(
                        order_lines.cell(&mut tx, "qty_received").await.unwrap(),
                        Cell::Decimal(Decimal::new(75, 2))
                    );
                    update.insert("previous_quantity".into(), Value::str("0.75"));
                    let changed = import
                        .call::<_, i64>(&mut tx, "advance_service_receipt", packet(&update))
                        .await
                        .unwrap();
                    assert_eq!(
                        import
                            .call::<_, i64>(&mut tx, "advance_service_receipt", packet(&update))
                            .await
                            .unwrap(),
                        changed
                    );
                    assert_eq!(
                        import
                            .call::<_, i64>(&mut tx, "restore_service_order", packet(&data))
                            .await
                            .unwrap(),
                        receipt
                    );
                    assert_eq!(
                        order_lines.cell(&mut tx, "qty_received").await.unwrap(),
                        Cell::Decimal(Decimal::ONE)
                    );
                    let proof = import.browse([receipt]).unwrap();
                    assert_eq!(
                        proof.cell(&mut tx, "source_digest").await.unwrap(),
                        Cell::Str("a".repeat(64).into())
                    );
                    assert_eq!(
                        proof.cell(&mut tx, "name").await.unwrap(),
                        Cell::Str(format!("{namespace}.{key}").into())
                    );
                    if namespace == "__export__" {
                        tx.execute("INSERT INTO ir_model_data(module,name,model,res_id,noupdate) VALUES('__import__','conflicting_original','purchase.order',$1,true)", &[&ids]).await.unwrap();
                        let err = import
                            .call::<_, i64>(&mut tx, "restore_service_order", packet(&data))
                            .await
                            .expect_err("ambiguous export");
                        assert!(err.to_string().contains("single external identity"));
                        let err = import
                            .call::<_, i64>(&mut tx, "advance_service_receipt", packet(&update))
                            .await
                            .expect_err("ambiguous export on advance");
                        assert!(err.to_string().contains("single external identity"));
                    }
                    update.insert("previous_quantity".into(), Value::str("0.7"));
                    assert!(
                        import
                            .call::<_, i64>(&mut tx, "advance_service_receipt", packet(&update))
                            .await
                            .is_err()
                    );
                    assert_eq!(
                        import
                            .browse([receipt])
                            .unwrap()
                            .related(&mut tx, "service_change_ids")
                            .await
                            .unwrap()
                            .len(),
                        1
                    );
                }
                let mut changed_quantity = data.clone();
                changed_quantity.insert(
                    "manual_receipts".into(),
                    Value::Map(std::sync::Arc::new(erp_sdk::ValueMap::from([(
                        line_id.to_string(),
                        Value::str("2"),
                    )]))),
                );
                assert!(
                    import
                        .call::<_, i64>(
                            &mut tx,
                            "restore_service_order",
                            (Value::Map(std::sync::Arc::new(changed_quantity)),)
                        )
                        .await
                        .is_err()
                );
                assert_eq!(
                    order.cell(&mut tx, "date_approve").await.unwrap(),
                    Cell::DateTime(
                        erp_fields::DateTime::parse_odoo("2020-04-07 18:00:00").unwrap()
                    )
                );
            }
            data.insert("digest".into(), Value::str("b".repeat(64)));
            assert!(
                import
                    .call::<_, i64>(
                        &mut tx,
                        "restore_service_order",
                        (Value::Map(std::sync::Arc::new(data)),)
                    )
                    .await
                    .is_err()
            );
        }
        assert_eq!(
            budget_position(&mut tx, budget_line).await,
            (Decimal::from(20), "exceeded".to_owned()),
            "drafts, cancelled orders and refused replays hold no funds"
        );
        let next = create(
            &mut tx,
            f.company,
            "purchase.order",
            RawVals::new()
                .set_cell("partner_id", Cell::Id(f.vendor))
                .set_cell("date_order", Cell::DateTime(stamp))
                .set_commands(
                    "order_line",
                    [Command::create(
                        RawVals::new()
                            .set_cell("product_id", Cell::Id(f.service))
                            .set_cell("name", text("Service"))
                            .set_cell("product_qty", Cell::Decimal(Decimal::ONE))
                            .set_cell("price_unit", Cell::Decimal(Decimal::ONE)),
                    )],
                ),
        )
        .await;
        let next = env
            .records("purchase.order")
            .unwrap()
            .browse([next])
            .unwrap();
        let refused = tx
            .savepoint(async |tx| next.call::<_, ()>(tx, "button_confirm", ()).await)
            .await
            .unwrap_err();
        assert!(
            refused
                .message()
                .contains("Budget Availability Control exceeded"),
            "{refused}"
        );
        for table in ["stock_picking", "account_move"] {
            let count: i64 = tx
                .query(&format!("SELECT count(*) FROM {table}"), &[])
                .await
                .unwrap()[0]
                .get(0);
            assert_eq!(count, 0);
        }
        let clerk_id = UserId::new(f.clerk).unwrap();
        let secured = policy_orm(&f.db, &orm).await;
        let mut denied = secured.begin(clerk_id).await.unwrap();
        let model = env_of(&denied, f.company)
            .records("trade.history.receipt")
            .unwrap();
        let error = model
            .call::<_, i64>(&mut denied, "restore_service_order", (Value::Bool(false),))
            .await
            .unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Access);
        assert_eq!(
            model
                .call::<_, i64>(
                    &mut denied,
                    "restore_sale_acceptance",
                    (Value::Bool(false),)
                )
                .await
                .unwrap_err()
                .kind(),
            ErrorKind::Access
        );
        assert_eq!(
            model
                .call::<_, i64>(
                    &mut denied,
                    "advance_service_receipt",
                    (Value::Bool(false),)
                )
                .await
                .unwrap_err()
                .kind(),
            ErrorKind::Access
        );
        denied.rollback().await.unwrap();
        tx.rollback().await.unwrap();
        drop((denied, tx));
        f.db.cleanup().await.unwrap();
    });
}

/// An active hard-stop budget line for the expense account of the vendor bills in 2020.
async fn strict_budget(tx: &mut Transaction, company: i64, amount: i64) -> i64 {
    let env = env_of(tx, company);
    erp_addon_base::ir_config_setting::toggle_group(
        &env,
        tx,
        erp_addon_account::BUDGET_AVC_GROUP,
        true,
    )
    .await
    .unwrap();
    let account: i64 = tx
        .query(
            "SELECT default_account_id::bigint FROM account_journal WHERE code='ISPP' AND company_id=$1",
            &[&company],
        )
        .await
        .unwrap()[0]
        .get(0);
    let day = |m, d| Cell::Date(erp_fields::Date::from_ymd(2020, m, d).unwrap());
    let profile = create(
        tx,
        company,
        "account.budget.profile",
        RawVals::new()
            .set_cell("name", text("Strict"))
            .set_cell("code", text("STRICT"))
            .set_cell("avc_mode", text("hard_stop"))
            .set_cell("company_id", Cell::Id(company)),
    )
    .await;
    let budget = create(
        tx,
        company,
        "account.budget",
        RawVals::new()
            .set_cell("name", text("Services 2020"))
            .set_cell("company_id", Cell::Id(company))
            .set_cell("profile_id", Cell::Id(profile))
            .set_cell("date_from", day(1, 1))
            .set_cell("date_to", day(12, 31)),
    )
    .await;
    let line = create(
        tx,
        company,
        "account.budget.line",
        RawVals::new()
            .set_cell("name", text("Limit"))
            .set_cell("budget_id", Cell::Id(budget))
            .set_cell("account_id", Cell::Id(account))
            .set_cell("date_from", day(1, 1))
            .set_cell("date_to", day(12, 31))
            .set_cell("planned_amount", Cell::Decimal(Decimal::from(amount))),
    )
    .await;
    env.records("account.budget")
        .unwrap()
        .browse([budget])
        .unwrap()
        .call::<_, ()>(tx, "action_budget_validate", ())
        .await
        .unwrap();
    line
}

async fn budget_position(tx: &mut Transaction, line: i64) -> (Decimal, String) {
    let rows = tx
        .query(
            "SELECT committed_amount, avc_status::text FROM account_budget_line WHERE id=$1",
            &[&line],
        )
        .await
        .unwrap();
    (rows[0].get(0), rows[0].get(1))
}

async fn check_acceptance(
    tx: &mut Transaction,
    import: &Records,
    order: &Records,
    original: &erp_sdk::ValueMap,
    receipt: i64,
) {
    let mut evidence = original.clone();
    evidence.insert("receipt_id".into(), Value::Int(receipt));
    evidence.insert("source_digest".into(), original["digest"].clone());
    evidence.insert("acceptance_digest".into(), Value::str("c".repeat(64)));
    evidence.insert("signed_by".into(), Value::str("Synthetic Customer"));
    evidence.insert("signed_on".into(), Value::str("2020-04-02 15:11:30"));
    let submit = |map| (Value::Map(std::sync::Arc::new(map)),);
    for (key, value) in [
        ("company_id", Value::Int(999999)),
        ("number", Value::str("Wrong order")),
        ("signed_on", Value::str("2999-01-01 00:00:00")),
        ("signed_by", Value::str(" ")),
        ("acceptance_digest", Value::str("unsealed")),
        ("source_digest", Value::str("d".repeat(64))),
    ] {
        let mut bad = evidence.clone();
        bad.insert(key.into(), value);
        assert!(
            import
                .call::<_, i64>(tx, "restore_sale_acceptance", submit(bad))
                .await
                .is_err()
        );
        assert_eq!(order.cell(tx, "signed_on").await.unwrap(), Cell::Null);
    }
    let before = acceptance_outputs(tx).await;
    for _ in 0..2 {
        assert_eq!(
            import
                .call::<_, i64>(tx, "restore_sale_acceptance", submit(evidence.clone()))
                .await
                .unwrap(),
            receipt
        );
    }
    for (field, value) in [
        ("signed_by", Value::str("Replacement")),
        ("acceptance_digest", Value::str("e".repeat(64))),
    ] {
        let mut bad = evidence.clone();
        bad.insert(field.into(), value);
        assert!(
            import
                .call::<_, i64>(tx, "restore_sale_acceptance", submit(bad))
                .await
                .is_err()
        );
    }
    assert_eq!(
        order.cell(tx, "signed_on").await.unwrap(),
        Cell::DateTime(erp_fields::DateTime::parse_odoo("2020-04-02 15:11:30").unwrap())
    );
    assert_eq!(
        order.cell(tx, "signed_by").await.unwrap(),
        text("Synthetic Customer")
    );
    assert_eq!(acceptance_outputs(tx).await, before);
}

async fn acceptance_outputs(tx: &mut Transaction) -> [i64; 4] {
    let rows = tx.query("SELECT (SELECT count(*) FROM mail_message), (SELECT count(*) FROM mail_outgoing), (SELECT count(*) FROM account_move), (SELECT count(*) FROM stock_picking)", &[]).await.unwrap();
    [
        rows[0].get(0),
        rows[0].get(1),
        rows[0].get(2),
        rows[0].get(3),
    ]
}
