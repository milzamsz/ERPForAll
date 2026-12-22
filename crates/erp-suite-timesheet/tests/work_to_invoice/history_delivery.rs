// SPDX-License-Identifier: MIT OR Apache-2.0
use super::*;
use erp_fields::Date;
use erp_fields::ValueMap;
use std::sync::Arc;

async fn collateral(tx: &mut Transaction) -> Vec<i64> {
    tx.query("SELECT (SELECT count(*) FROM account_move), (SELECT count(*) FROM account_move_line), (SELECT count(*) FROM sale_timesheet_release), (SELECT count(*) FROM hr_timesheet_entry), (SELECT count(*) FROM sale_order_line)",&[]).await.unwrap().into_iter().flat_map(|row| (0..5).map(move |i| row.get::<_,i64>(i))).collect()
}

#[test]
fn sales_and_hr_manager_can_open_order_line_delivery_history() {
    support::run(|| async {
        let (db, installed) = support::installed(&["sale_timesheet"], false).await;
        let mut setup = erp_testkit::begin_audited_fixture(&installed, SUPERUSER_ID)
            .await
            .unwrap();
        let company = xid(&mut setup, "base", "main_company").await;
        support::ensure_admin(&mut setup, company).await;
        let sales = xid(&mut setup, "sales_team", "group_sale_salesman").await;
        let hr = xid(&mut setup, "hr", "group_hr_manager").await;
        let project = xid(&mut setup, "project", "group_project_user").await;
        let manager = user(
            &mut setup,
            company,
            "delivery-manager",
            &[sales, hr, project],
        )
        .await;
        setup.commit().await.unwrap();

        let orm = support::policy_orm(&db, &installed).await;
        let mut tx = orm
            .begin(erp_orm::UserId::new(manager).unwrap())
            .await
            .unwrap();
        form(
            &mut tx,
            "sale.order.line",
            Value::False,
            "form",
            "historical_delivery_ids",
        )
        .await;
        for kind in ["list", "form"] {
            form(
                &mut tx,
                "sale.timesheet.history.delivery",
                Value::False,
                kind,
                "quantity",
            )
            .await;
        }
        tx.rollback().await.unwrap();
        db.cleanup().await.unwrap();
    });
}

#[test]
fn original_time_in_hours_restores_days_once_without_creating_billable_work() {
    support::run(|| async {
        let (db, orm) = support::installed(&["sale_timesheet"], true).await;
        let mut tx = erp_testkit::begin_audited_fixture(&orm, SUPERUSER_ID)
            .await
            .unwrap();
        let c = xid(&mut tx, "base", "main_company").await;
        support::ensure_admin(&mut tx, c).await;
        let customer = xid(&mut tx, "base", "partner_demo_griya_persada").await;
        let template_id = xid(&mut tx, "product", "product_demo_konsultasi").await;
        let template = tx
            .env()
            .records("product.template")
            .unwrap()
            .browse([template_id])
            .unwrap();
        // The service uses hours as its base unit but is sold in days. Enable additional units
        // and list Days on the template before creating the historical order.
        let internal = xid(&mut tx, "base", "group_user").await;
        let multiple = xid(&mut tx, "uom", "group_uom").await;
        tx.env()
            .records("res.groups")
            .unwrap()
            .browse([internal])
            .unwrap()
            .write(
                &mut tx,
                RawVals::new().set_commands(
                    "implied_ids",
                    [Command::link(RecId::from_real(multiple).unwrap())],
                ),
            )
            .await
            .unwrap();
        let day = xid(&mut tx, "uom", "product_uom_day").await;
        template
            .write(
                &mut tx,
                RawVals::new()
                    .set_cell("invoice_policy", Cell::Str("order".into()))
                    .set_commands("uom_ids", [Command::link(RecId::from_real(day).unwrap())]),
            )
            .await
            .unwrap();
        let product = tx
            .query(
                "SELECT id FROM product_product WHERE product_tmpl_id=$1 ORDER BY id LIMIT 1",
                &[&template_id],
            )
            .await
            .unwrap()[0]
            .get::<_, i64>(0);
        let project = create(
            &mut tx,
            "project.project",
            RawVals::new()
                .set_cell("name", Cell::Str("Customer support".into()))
                .set_cell("company_id", Cell::Id(c))
                .set_cell("partner_id", Cell::Id(customer)),
        )
        .await;
        let order = create(
            &mut tx,
            "sale.order",
            RawVals::new()
                .set_cell("company_id", Cell::Id(c))
                .set_cell("partner_id", Cell::Id(customer)),
        )
        .await;
        let line = create(
            &mut tx,
            "sale.order.line",
            RawVals::new()
                .set_cell("order_id", Cell::Id(order.int().unwrap()))
                .set_cell("product_id", Cell::Id(product))
                .set_cell("product_uom_id", Cell::Id(day))
                .set_cell("product_uom_qty", Cell::Decimal(Decimal::ONE))
                .set_cell("price_unit", Cell::Decimal(Decimal::from(100))),
        )
        .await;
        let maintenance = xid(&mut tx, "product", "product_demo_perawatan").await;
        let by_unit = tx
            .query(
                "SELECT id FROM product_product WHERE product_tmpl_id=$1 ORDER BY id LIMIT 1",
                &[&maintenance],
            )
            .await
            .unwrap()[0]
            .get::<_, i64>(0);
        let unit = xid(&mut tx, "uom", "product_uom_unit").await;
        let unit_line = create(
            &mut tx,
            "sale.order.line",
            RawVals::new()
                .set_cell("order_id", Cell::Id(order.int().unwrap()))
                .set_cell("product_id", Cell::Id(by_unit))
                .set_cell("product_uom_id", Cell::Id(unit))
                .set_cell("product_uom_qty", Cell::Decimal(Decimal::ONE))
                .set_cell("price_unit", Cell::Decimal(Decimal::from(40))),
        )
        .await;
        let no_time = create(
            &mut tx,
            "sale.order.line",
            RawVals::new()
                .set_cell("order_id", Cell::Id(order.int().unwrap()))
                .set_cell("product_id", Cell::Id(product))
                .set_cell("product_uom_id", Cell::Id(day))
                .set_cell("product_uom_qty", Cell::Decimal(Decimal::ONE))
                .set_cell("price_unit", Cell::Decimal(Decimal::from(40))),
        )
        .await;
        order
            .call::<_, ()>(&mut tx, "action_confirm", ())
            .await
            .unwrap();
        order
            .call::<_, Value>(&mut tx, "action_create_draft_invoice", ())
            .await
            .unwrap();
        let invoice=tx.query("SELECT l.move_id FROM sale_invoice_item i JOIN account_move_line l ON l.id=i.invoice_item_id WHERE i.sale_line_id=$1", &[&line.int().unwrap()]).await.unwrap()[0].get::<_,i64>(0);
        tx.env()
            .records("account.move")
            .unwrap()
            .browse([invoice])
            .unwrap()
            .call::<_, ()>(&mut tx, "action_post", ())
            .await
            .unwrap();
        order
            .call::<_, ()>(&mut tx, "action_lock", ())
            .await
            .unwrap();
        tx.execute("INSERT INTO ir_model_data(module,name,model,res_id,noupdate) VALUES('__import__','old_support_order','sale.order',$1,true),('__import__','old_support_line','sale.order.line',$2,true),('__import__','old_invoice','account.move',$3,true),('__import__','maintenance_line','sale.order.line',$4,true),('__import__','unworked_line','sale.order.line',$5,true)",&[&order.int().unwrap(),&line.int().unwrap(),&invoice,&unit_line.int().unwrap(),&no_time.int().unwrap()]).await.unwrap();
        for (key, hours) in [
            ("T1", Decimal::new(325, 2)),
            ("T2", Decimal::new(675, 2)),
            ("T3", Decimal::ONE),
        ] {
            create(
                &mut tx,
                "hr.timesheet.history",
                RawVals::new()
                    .set_cell("company_id", Cell::Id(c))
                    .set_cell("project_id", Cell::Id(project.int().unwrap()))
                    .set_cell("name", Cell::Str("Original support".into()))
                    .set_cell("source_system", Cell::Str("legacy".into()))
                    .set_cell("source_key", Cell::Str(key.into()))
                    .set_cell(
                        "source_sale_line",
                        Cell::Str(
                            if key == "T3" {
                                "__import__.maintenance_line"
                            } else {
                                "__import__.old_support_line"
                            }
                            .into(),
                        ),
                    )
                    .set_cell("source_employee", Cell::Str("worker".into()))
                    .set_cell(
                        "source_invoice",
                        if key == "T1" {
                            Cell::Str("A12".into())
                        } else {
                            Cell::Null
                        },
                    )
                    .set_cell("work_date", Cell::Date(Date::from_ymd(2025, 6, 5).unwrap()))
                    .set_cell("hours", Cell::Decimal(hours))
                    .set_cell("evidence", Cell::Str(key.into())),
            )
            .await;
        }
        let model = tx
            .env()
            .with_company(c)
            .unwrap()
            .records("sale.timesheet.history.delivery")
            .unwrap();
        let invoice_item = tx
            .query(
                "SELECT invoice_item_id FROM sale_invoice_item WHERE sale_line_id=$1",
                &[&line.int().unwrap()],
            )
            .await
            .unwrap()[0]
            .get::<_, i64>(0);
        let source_invoice = ValueMap::from([
            ("invoice_id".to_owned(), Value::Int(invoice)),
            (
                "external_id".to_owned(),
                Value::str("__import__.old_invoice"),
            ),
        ]);
        let time_refs = ValueMap::from([("A12".to_owned(), Value::Map(Arc::new(source_invoice)))]);
        let original = ValueMap::from([
            ("company_id".to_owned(), Value::Int(c)),
            ("sale_line_id".to_owned(), Value::Int(line.int().unwrap())),
            ("project_id".to_owned(), Value::Int(project.int().unwrap())),
            ("source_system".to_owned(), Value::str("legacy")),
            (
                "source_sale_line".to_owned(),
                Value::str("__import__.old_support_line"),
            ),
            (
                "order_external_id".to_owned(),
                Value::str("__import__.old_support_order"),
            ),
            ("source_digest".to_owned(), Value::str("a".repeat(64))),
            (
                "source_time_keys".to_owned(),
                Value::list([Value::str("T1"), Value::str("T2")]),
            ),
            ("delivered".to_owned(), Value::str("1.25")),
            ("invoiced".to_owned(), Value::str("1")),
            (
                "invoice_item_ids".to_owned(),
                Value::list([Value::Int(invoice_item)]),
            ),
            (
                "time_invoice_refs".to_owned(),
                Value::Map(Arc::new(time_refs)),
            ),
            ("hours".to_owned(), Value::str("10")),
        ]);
        let salesman = xid(&mut tx, "sales_team", "group_sale_salesman").await;
        let seller = user(&mut tx, c, "Historic salesperson", &[salesman]).await;
        let before = collateral(&mut tx).await;
        for (field, wrong) in [
            ("delivered", Value::str("10")),
            ("invoice_item_ids", Value::list([])),
            ("time_invoice_refs", Value::Map(Arc::default())),
            ("invoiced", Value::str("0")),
            ("source_sale_line", Value::str("__import__.wrong_line")),
            ("source_time_keys", Value::list([Value::str("T1")])),
            (
                "source_time_keys",
                Value::list([Value::str("T1"), Value::str("T1")]),
            ),
            ("order_external_id", Value::str("__import__.other")),
        ] {
            let mut bad = original.clone();
            bad.insert(field.to_owned(), wrong);
            model
                .call::<_, i64>(
                    &mut tx,
                    "adopt_source_delivery",
                    (Value::Map(Arc::new(bad)),),
                )
                .await
                .unwrap_err();
        }
        let mut incompatible = original.clone();
        incompatible.insert(
            "source_sale_line".to_owned(),
            Value::str("__import__.maintenance_line"),
        );
        incompatible.insert(
            "sale_line_id".to_owned(),
            Value::Int(unit_line.int().unwrap()),
        );
        incompatible.insert(
            "source_time_keys".to_owned(),
            Value::list([Value::str("T3")]),
        );
        let err = model
            .call::<_, i64>(
                &mut tx,
                "adopt_source_delivery",
                (Value::Map(Arc::new(incompatible)),),
            )
            .await
            .unwrap_err();
        assert!(err.to_string().to_lowercase().contains("unit"), "{err}");
        let unworked_invoice_item: i64 = tx
            .query(
                "SELECT invoice_item_id FROM sale_invoice_item WHERE sale_line_id=$1",
                &[&no_time.int().unwrap()],
            )
            .await
            .unwrap()[0]
            .get(0);
        let mut empty = original.clone();
        empty.insert("sale_line_id".into(), Value::Int(no_time.int().unwrap()));
        empty.insert(
            "source_sale_line".into(),
            Value::str("__import__.unworked_line"),
        );
        empty.insert("source_time_keys".into(), Value::list([]));
        empty.insert("time_invoice_refs".into(), Value::Map(Arc::default()));
        empty.insert(
            "invoice_item_ids".into(),
            Value::list([Value::Int(unworked_invoice_item)]),
        );
        empty.insert("hours".into(), Value::str("0"));
        empty.insert("delivered".into(), Value::str("0"));
        model
            .call::<_, i64>(
                &mut tx,
                "adopt_source_delivery",
                (Value::Map(Arc::new(empty.clone())),),
            )
            .await
            .unwrap_err();
        empty.insert("source_time_count".into(), Value::Int(0));
        let empty_req = Value::Map(Arc::new(empty));
        let receipt: i64 = model
            .call(&mut tx, "adopt_source_delivery", (empty_req.clone(),))
            .await
            .unwrap();
        assert_eq!(
            receipt,
            model
                .call::<_, i64>(&mut tx, "adopt_source_delivery", (empty_req,))
                .await
                .unwrap()
        );
        assert_eq!(
            no_time.cell(&mut tx, "qty_delivered").await.unwrap(),
            Cell::Decimal(Decimal::ZERO)
        );
        let mut conflict = original.clone();
        conflict.insert("source_digest".to_owned(), Value::str("b".repeat(64)));
        let request = Value::Map(Arc::new(original));
        let first = model
            .call::<_, i64>(&mut tx, "adopt_source_delivery", (request.clone(),))
            .await
            .unwrap();
        let again = model
            .call::<_, i64>(&mut tx, "adopt_source_delivery", (request.clone(),))
            .await
            .unwrap();
        model
            .call::<_, i64>(
                &mut tx,
                "adopt_source_delivery",
                (Value::Map(Arc::new(conflict)),),
            )
            .await
            .unwrap_err();
        assert_eq!(first, again);
        assert_eq!(
            line.cell(&mut tx, "qty_delivered").await.unwrap(),
            Cell::Decimal(Decimal::new(125, 2))
        );
        assert_eq!(
            line.cell(&mut tx, "qty_delivered_method").await.unwrap(),
            Cell::Str("historical_timesheet".into())
        );
        assert_eq!(
            line.cell(&mut tx, "qty_to_invoice").await.unwrap(),
            Cell::Decimal(Decimal::ZERO)
        );
        assert_eq!(collateral(&mut tx).await, before);
        let receipt = model.browse([first]).unwrap();
        tx.savepoint(async |tx| receipt.unlink(tx).await)
            .await
            .unwrap_err();
        tx.savepoint(async |tx| {
            line.write(
                tx,
                RawVals::new().set_cell("qty_delivered", Cell::Decimal(Decimal::ONE)),
            )
            .await
        })
        .await
        .unwrap_err();
        assert_eq!(collateral(&mut tx).await, before);
        tx.commit().await.unwrap();
        drop(tx);
        let policy = support::policy_orm(&db, &orm).await;
        let mut ordinary = policy
            .begin(erp_orm::UserId::new(seller).unwrap())
            .await
            .unwrap();
        let denied = ordinary
            .env()
            .with_company(c)
            .unwrap()
            .records("sale.timesheet.history.delivery")
            .unwrap()
            .call::<_, i64>(&mut ordinary, "adopt_source_delivery", (request,))
            .await
            .unwrap_err();
        assert!(denied.to_string().contains("rights"), "{denied}");
    });
}
