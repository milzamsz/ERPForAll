// SPDX-License-Identifier: MIT OR Apache-2.0
//! Purchase actions on a fully installed procurement stack, including competing draft RFQs.
use super::{create, installed, installed_with, run};
use erp_fields::{Cell, Decimal, ErrorKind};
use erp_orm::{Command, Env, RawVals, Records, SUPERUSER_ID, Transaction};
use erp_sdk::Value;

async fn prepare(tx: &mut Transaction, request: &Records) -> Records {
    let Value::Json(action) = request.call(tx, "action_create_rfq", ()).await.unwrap() else {
        panic!("expected an RFQ wizard")
    };
    assert_eq!(action["target"], "new");
    assert_eq!(action["res_model"], "purchase.request.rfq");
    request
        .env()
        .records("purchase.request.rfq")
        .unwrap()
        .browse([action["res_id"].as_i64().unwrap()])
        .unwrap()
}

async fn quote(
    tx: &mut Transaction,
    env: &Env,
    request: &Records,
    vendor: Option<i64>,
) -> (Records, Records) {
    let wizard = prepare(tx, request).await;
    if let Some(vendor) = vendor {
        wizard
            .related(tx, "line_ids")
            .await
            .unwrap()
            .write(tx, RawVals::new().set_cell("vendor_id", Cell::Id(vendor)))
            .await
            .unwrap();
    }
    let Value::Json(action) = wizard.call(tx, "action_confirm", ()).await.unwrap() else {
        panic!("expected a native PO form action")
    };
    let id = action["res_id"].as_i64().unwrap();
    let po = env.records("purchase.order").unwrap().browse([id]).unwrap();
    let line: i64 = tx
        .query(
            "SELECT id::int8 FROM purchase_order_line WHERE order_id=$1",
            &[&id],
        )
        .await
        .unwrap()[0]
        .get(0);
    (
        po,
        env.records("purchase.order.line")
            .unwrap()
            .browse([line])
            .unwrap(),
    )
}

#[test]
fn conversion_respects_approved_demand_and_restores_only_an_open_request() {
    run(async {
        let (_db, orm, _) = installed().await;
        let mut tx = erp_testkit::begin_audited_fixture(&orm, SUPERUSER_ID)
            .await
            .unwrap();
        let company: i64 = tx.query("SELECT res_id::int8 FROM ir_model_data WHERE module='base' AND name='main_company'", &[]).await.unwrap()[0].get(0);
        let unit: i64 = tx.query("SELECT res_id::int8 FROM ir_model_data WHERE module='uom' AND name='product_uom_unit'", &[]).await.unwrap()[0].get(0);
        let env = tx.env().with_company(company).unwrap();
        let vendor = env
            .records("res.partner")
            .unwrap()
            .create(
                &mut tx,
                vec![RawVals::new().set_cell("name", Cell::Str("Request Vendor".into()))],
            )
            .await
            .unwrap();
        let product = env
            .records("product.product")
            .unwrap()
            .create(
                &mut tx,
                vec![
                    RawVals::new()
                        .set_cell("name", Cell::Str("Requested service".into()))
                        .set_cell("type", Cell::Str("service".into()))
                        .set_cell("uom_id", Cell::Id(unit)),
                ],
            )
            .await
            .unwrap();
        let request = env
            .records("purchase.request")
            .unwrap()
            .create(
                &mut tx,
                vec![RawVals::new().set_cell("vendor_id", Cell::Id(vendor.ids()[0]))],
            )
            .await
            .unwrap();
        let source = env
            .records("purchase.request.line")
            .unwrap()
            .create(
                &mut tx,
                vec![
                    RawVals::new()
                        .set_cell("request_id", Cell::Id(request.ids()[0]))
                        .set_cell("product_id", Cell::Id(product.ids()[0]))
                        .set_cell("price_unit", Cell::Decimal(Decimal::from(100)))
                        .set_cell("product_qty", Cell::Decimal(Decimal::from(10))),
                ],
            )
            .await
            .unwrap();
        let _: () = request.call(&mut tx, "action_submit", ()).await.unwrap();
        let buyer_group: i64 = tx.query("SELECT res_id::int8 FROM ir_model_data WHERE module='purchase' AND name='group_purchase_user'", &[]).await.unwrap()[0].get(0);
        let buyer = env
            .records("res.users")
            .unwrap()
            .create(
                &mut tx,
                vec![
                    RawVals::new()
                        .set_cell("name", Cell::Str("Request Buyer".into()))
                        .set_cell("login", Cell::Str("request-buyer".into()))
                        .set_cell("company_id", Cell::Id(company))
                        .set_commands(
                            "company_ids",
                            [Command::set([
                                erp_fields::RecId::from_real(company).unwrap()
                            ])],
                        )
                        .set_commands(
                            "group_ids",
                            [Command::set([
                                erp_fields::RecId::from_real(buyer_group).unwrap()
                            ])],
                        ),
                ],
            )
            .await
            .unwrap();
        let as_buyer = env
            .with_user(buyer.ids()[0])
            .records("purchase.request")
            .unwrap()
            .browse(request.ids())
            .unwrap();
        let denied = as_buyer
            .call::<_, Value>(&mut tx, "action_approve", ())
            .await
            .unwrap_err();
        assert_eq!(denied.kind(), ErrorKind::Access);
        let _: Value = request.call(&mut tx, "action_approve", ()).await.unwrap();
        // A rejected ORM write poisons its transaction until rollback. Isolate the
        // attempted edit so the RFQs below run on the original approved demand.
        let denied = tx
            .savepoint(async |tx| {
                source
                    .write(
                        tx,
                        RawVals::new().set_cell("price_unit", Cell::Decimal(Decimal::ONE)),
                    )
                    .await
            })
            .await
            .unwrap_err();
        assert_eq!(denied.kind(), ErrorKind::Validation);
        assert_eq!(
            denied.message(),
            "The request must have status draft for this operation."
        );
        assert_eq!(
            source.cell(&mut tx, "price_unit").await.unwrap(),
            Cell::Decimal(Decimal::from(100))
        );
        let (first, line) = quote(&mut tx, &env, &request, None).await;
        let copy = request.copy(&mut tx, None).await.unwrap();
        assert_eq!(
            copy.cell(&mut tx, "state").await.unwrap(),
            Cell::Str("draft".into())
        );
        assert_ne!(
            copy.cell(&mut tx, "name").await.unwrap(),
            request.cell(&mut tx, "name").await.unwrap()
        );
        let copied = copy.related(&mut tx, "line_ids").await.unwrap();
        assert_ne!(copied.ids(), source.ids());
        for field in ["product_id", "product_qty", "uom_id", "price_unit"] {
            assert_eq!(
                copied.cell(&mut tx, field).await.unwrap(),
                source.cell(&mut tx, field).await.unwrap()
            );
        }
        assert!(
            copied
                .related(&mut tx, "purchase_line_ids")
                .await
                .unwrap()
                .is_empty()
        );
        let other_product = create(
            &mut tx,
            &env,
            "product.product",
            RawVals::new().set_cell("name", Cell::Str("Another item".into())),
        )
        .await;
        let replacement = RawVals::new().set_cell("product_id", Cell::Id(other_product.ids()[0]));
        let error = tx
            .savepoint(async |tx| line.write(tx, replacement).await)
            .await
            .unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Validation);
        assert!(error.message().contains("purchase request"), "{error}");
        // A draft saved before this check existed still opens without counting the wrong item.
        let change = "UPDATE purchase_order_line SET product_id=$1 WHERE id=$2";
        tx.execute(change, &[&other_product.ids()[0], &line.ids()[0]])
            .await
            .unwrap();
        tx.invalidate_all().await.unwrap();
        assert_eq!(
            source.cell(&mut tx, "rfq_qty").await.unwrap(),
            Cell::Decimal(Decimal::ZERO)
        );
        tx.execute(change, &[&product.ids()[0], &line.ids()[0]])
            .await
            .unwrap();
        tx.invalidate_all().await.unwrap();

        let alternative = create(
            &mut tx,
            &env,
            "res.partner",
            RawVals::new().set_cell("name", Cell::Str("Alternate supplier".into())),
        )
        .await;
        let (competing, _) = quote(&mut tx, &env, &request, Some(alternative.ids()[0])).await;
        assert_eq!(
            request.cell(&mut tx, "order_count").await.unwrap(),
            Cell::Int(2)
        );
        assert_eq!(
            source.cell(&mut tx, "rfq_qty").await.unwrap(),
            Cell::Decimal(20.into())
        );
        assert_eq!(
            source.cell(&mut tx, "remaining_qty").await.unwrap(),
            Cell::Decimal(10.into())
        );
        assert_eq!(
            line.cell(&mut tx, "request_line_id").await.unwrap(),
            Cell::Id(source.ids()[0])
        );
        line.write(
            &mut tx,
            RawVals::new().set_cell("product_qty", Cell::Decimal(Decimal::from(3))),
        )
        .await
        .unwrap();
        // Both buyers have seen the full quantity. Services draw no stock numbers and there is
        // no budget, so the request itself must protect the quantity across their two orders.
        tx.commit().await.unwrap();
        let mut stale = orm.begin(SUPERUSER_ID).await.unwrap();
        let other = competing.with_env(stale.env().with_company(company).unwrap());
        assert_eq!(
            other.cell(&mut stale, "state").await.unwrap(),
            Cell::Str("draft".into())
        );
        let mut winner = erp_testkit::begin_audited_fixture(&orm, SUPERUSER_ID)
            .await
            .unwrap();
        let accepted = first.with_env(winner.env().with_company(company).unwrap());
        let _: () = accepted
            .call(&mut winner, "button_confirm", ())
            .await
            .unwrap();
        winner.commit().await.unwrap();
        drop(winner);
        let retry = other
            .call::<_, ()>(&mut stale, "button_confirm", ())
            .await
            .unwrap_err();
        assert_eq!(retry.sqlstate(), Some("40001"), "{retry}");
        stale.rollback().await.unwrap();
        drop(stale);

        // Retrying with a fresh snapshot sees the three units now ordered.
        let err = competing
            .call::<_, ()>(&mut tx, "button_confirm", ())
            .await
            .unwrap_err();
        assert_eq!(err.kind(), ErrorKind::Validation);
        assert!(
            err.to_string()
                .contains("exceed the approved purchase request"),
            "{err}"
        );
        assert_eq!(
            source.cell(&mut tx, "ordered_qty").await.unwrap(),
            Cell::Decimal(3.into())
        );
        assert_eq!(
            source.cell(&mut tx, "remaining_qty").await.unwrap(),
            Cell::Decimal(7.into())
        );
        let (draft, outstanding) = quote(&mut tx, &env, &request, None).await;
        assert_eq!(
            outstanding.cell(&mut tx, "product_qty").await.unwrap(),
            Cell::Decimal(Decimal::from(7))
        );
        let _: () = draft.call(&mut tx, "button_cancel", ()).await.unwrap();
        let _: () = first.call(&mut tx, "button_cancel", ()).await.unwrap();
        let (_, restored) = quote(&mut tx, &env, &request, None).await;
        assert_eq!(
            restored.cell(&mut tx, "product_qty").await.unwrap(),
            Cell::Decimal(Decimal::from(10))
        );
        let _: () = request.call(&mut tx, "action_close", ()).await.unwrap();
        let err = competing
            .call::<_, ()>(&mut tx, "button_confirm", ())
            .await
            .unwrap_err();
        assert_eq!(err.kind(), ErrorKind::Validation);
        assert!(
            err.to_string().contains("approved, open purchase request"),
            "{err}"
        );
        assert_eq!(
            competing.cell(&mut tx, "state").await.unwrap(),
            Cell::Str("draft".into())
        );
    });
}

#[test]
fn department_uses_the_creators_employee_and_survives_a_transfer() {
    run(async {
        let (_db, orm, reader) = installed_with(
            "erp-suite-sale:purchase-hr:v1",
            &["sale_stock", "purchase_stock", "hr"],
        )
        .await;
        let mut tx = orm.begin(SUPERUSER_ID).await.unwrap();
        let root = tx.env().clone();
        let company = root
            .records("res.users")
            .unwrap()
            .browse([reader.get()])
            .unwrap()
            .related(&mut tx, "company_id")
            .await
            .unwrap()
            .ids()[0];
        let env = root.with_company(company).unwrap();
        let department = create(
            &mut tx,
            &env,
            "hr.department",
            RawVals::new()
                .set_cell("name", Cell::Str("Workshop".into()))
                .set_cell("company_id", Cell::Id(company)),
        )
        .await;
        let employee = create(
            &mut tx,
            &env,
            "hr.employee",
            RawVals::new()
                .set_cell("name", Cell::Str("Department buyer".into()))
                .set_cell("company_id", Cell::Id(company))
                .set_cell("user_id", Cell::Id(reader.get()))
                .set_cell("department_id", Cell::Id(department.ids()[0])),
        )
        .await;
        let request = create(
            &mut tx,
            &env.with_user(reader.get()),
            "purchase.request",
            RawVals::new().set_cell("procurement_type", Cell::Str("asset".into())),
        )
        .await;
        assert_eq!(
            request.cell(&mut tx, "requested_by").await.unwrap(),
            Cell::Id(reader.get())
        );
        assert_eq!(
            request.cell(&mut tx, "department_id").await.unwrap(),
            Cell::Id(department.ids()[0])
        );
        employee
            .write(
                &mut tx,
                RawVals::new().set_cell("department_id", Cell::Null),
            )
            .await
            .unwrap();
        assert_eq!(
            request.cell(&mut tx, "department_id").await.unwrap(),
            Cell::Id(department.ids()[0])
        );
    });
}

#[test]
fn buyers_split_selected_items_merge_existing_rfqs_and_recheck_quantities() {
    run(async {
        let (_db, orm, reader) = installed().await;
        let mut tx = orm.begin(SUPERUSER_ID).await.unwrap();
        let root = tx.env().clone();
        let company = root
            .records("res.users")
            .unwrap()
            .browse([reader.get()])
            .unwrap()
            .related(&mut tx, "company_id")
            .await
            .unwrap()
            .ids()[0];
        let env = root.with_company(company).unwrap();
        let unit: i64 = tx
            .query(
                "SELECT res_id FROM ir_model_data WHERE module='uom' AND name='product_uom_unit'",
                &[],
            )
            .await
            .unwrap()[0]
            .get(0);
        let vendor = async |tx: &mut Transaction, name: &str| {
            create(
                tx,
                &env,
                "res.partner",
                RawVals::new().set_cell("name", Cell::Str(name.into())),
            )
            .await
            .ids()[0]
        };
        let a = vendor(&mut tx, "First supplier").await;
        let b = vendor(&mut tx, "Second supplier").await;
        let product = create(
            &mut tx,
            &env,
            "product.product",
            RawVals::new()
                .set_cell("name", Cell::Str("Requested material".into()))
                .set_cell("type", Cell::Str("service".into()))
                .set_cell("uom_id", Cell::Id(unit)),
        )
        .await
        .ids()[0];
        let prior = create(
            &mut tx,
            &env,
            "purchase.order",
            RawVals::new().set_cell("partner_id", Cell::Id(a)),
        )
        .await;
        create(
            &mut tx,
            &env,
            "purchase.order.line",
            RawVals::new()
                .set_cell("order_id", Cell::Id(prior.ids()[0]))
                .set_cell("product_id", Cell::Id(product))
                .set_cell("product_qty", Cell::Decimal(Decimal::ONE))
                .set_cell("price_unit", Cell::Decimal(10.into())),
        )
        .await;
        let _: () = prior.call(&mut tx, "button_confirm", ()).await.unwrap();
        let sent = create(
            &mut tx,
            &env,
            "purchase.order",
            RawVals::new()
                .set_cell("partner_id", Cell::Id(a))
                .set_cell("origin", Cell::Str("Earlier demand".into())),
        )
        .await;
        let _: () = sent.call(&mut tx, "_mark_rfqs_as_sent", ()).await.unwrap();
        let buyer = env.with_user(reader.get());
        let request = create(
            &mut tx,
            &buyer,
            "purchase.request",
            RawVals::new().set_cell("procurement_type", Cell::Str("service".into())),
        )
        .await;
        let line = RawVals::new()
            .set_cell("request_id", Cell::Id(request.ids()[0]))
            .set_cell("product_id", Cell::Id(product))
            .set_cell("product_qty", Cell::Decimal(4.into()))
            .set_cell("price_unit", Cell::Decimal(10.into()));
        let sources = buyer
            .records("purchase.request.line")
            .unwrap()
            .create(
                &mut tx,
                vec![
                    line.clone(),
                    line.clone().set_cell("vendor_id", Cell::Id(b)),
                    line.clone(),
                    line,
                ],
            )
            .await
            .unwrap();
        assert_eq!(
            sources.cells(&mut tx, "vendor_id").await.unwrap(),
            vec![Cell::Id(a), Cell::Id(b), Cell::Id(a), Cell::Id(a)]
        );
        let _: () = request.call(&mut tx, "action_submit", ()).await.unwrap();
        let _: Value = request.call(&mut tx, "action_approve", ()).await.unwrap();
        let wizard = prepare(&mut tx, &request).await;
        let entries = wizard.related(&mut tx, "line_ids").await.unwrap();
        assert_eq!(entries.len(), 4);
        let row = |index: usize| entries.browse([entries.ids()[index]]).unwrap();
        let qty = |q: i32| RawVals::new().set_cell("product_qty", Cell::Decimal(q.into()));
        let forged = RawVals::new()
            .set_cell("wizard_id", Cell::Id(wizard.int().unwrap()))
            .set_cell("request_line_id", Cell::Id(sources.ids()[0]));
        let denied = tx
            .savepoint(async |tx| entries.create(tx, vec![forged]).await)
            .await
            .unwrap_err();
        assert_eq!(denied.kind(), ErrorKind::Access);
        let first = row(0);
        assert!(
            tx.savepoint(async |tx| first.unlink(tx).await)
                .await
                .is_err()
        );
        let replace = RawVals::new().set_cell("request_line_id", Cell::Id(sources.ids()[1]));
        assert!(
            tx.savepoint(async |tx| first.write(tx, replace).await)
                .await
                .is_err()
        );
        let clear = RawVals::new().set_commands("line_ids", [Command::clear()]);
        assert!(
            tx.savepoint(async |tx| wizard.write(tx, clear).await)
                .await
                .is_err()
        );
        row(3)
            .write(
                &mut tx,
                RawVals::new().set_cell("selected", Cell::Bool(false)),
            )
            .await
            .unwrap();
        row(1).write(&mut tx, qty(5)).await.unwrap();
        let err = wizard
            .call::<_, Value>(&mut tx, "action_confirm", ())
            .await
            .unwrap_err();
        assert_eq!(err.kind(), ErrorKind::Validation);
        assert!(
            sent.related(&mut tx, "order_line")
                .await
                .unwrap()
                .is_empty()
        );
        row(1).write(&mut tx, qty(2)).await.unwrap();
        let Value::Map(action) = wizard.call(&mut tx, "action_confirm", ()).await.unwrap() else {
            panic!("expected two editable RFQs")
        };
        assert_eq!(action["res_model"], Value::str("purchase.order"));
        assert_eq!(
            request.cell(&mut tx, "order_count").await.unwrap(),
            Cell::Int(2)
        );
        assert_eq!(
            sources.cells(&mut tx, "rfq_qty").await.unwrap(),
            [4, 2, 4, 0].map(|n: i32| Cell::Decimal(n.into()))
        );
        assert_eq!(sent.related(&mut tx, "order_line").await.unwrap().len(), 2);
        let Cell::Str(name) = request.cell(&mut tx, "name").await.unwrap() else {
            panic!("request number")
        };
        assert_eq!(
            sent.cell(&mut tx, "origin").await.unwrap(),
            Cell::Str(format!("Earlier demand, {name}").into())
        );
        let Value::Map(view) = request
            .call(&mut tx, "action_view_orders", ())
            .await
            .unwrap()
        else {
            panic!("expected the request's orders")
        };
        assert_eq!(view["domain"], action["domain"]);
        assert!(
            tx.savepoint(async |tx| wizard.call::<_, Value>(tx, "action_confirm", ()).await)
                .await
                .is_err()
        );
        let repeat = prepare(&mut tx, &request).await;
        let repeat_entries = repeat.related(&mut tx, "line_ids").await.unwrap();
        repeat_entries
            .write(
                &mut tx,
                RawVals::new().set_cell("selected", Cell::Bool(false)),
            )
            .await
            .unwrap();
        repeat_entries
            .browse([repeat_entries.ids()[1]])
            .unwrap()
            .write(&mut tx, qty(2).set_cell("selected", Cell::Bool(true)))
            .await
            .unwrap();
        // A single header choice overrides both suggested vendors. Continue
        // the partial line with another supplier and include the skipped item.
        repeat_entries
            .browse([repeat_entries.ids()[3]])
            .unwrap()
            .write(&mut tx, qty(1).set_cell("selected", Cell::Bool(true)))
            .await
            .unwrap();
        repeat
            .write(&mut tx, RawVals::new().set_cell("vendor_id", Cell::Id(a)))
            .await
            .unwrap();
        let _: Value = repeat.call(&mut tx, "action_confirm", ()).await.unwrap();
        assert_eq!(
            request.cell(&mut tx, "order_count").await.unwrap(),
            Cell::Int(2)
        );
        assert_eq!(
            sources.cells(&mut tx, "rfq_qty").await.unwrap(),
            [4, 4, 4, 1].map(|n: i32| Cell::Decimal(n.into()))
        );
        assert_eq!(sent.related(&mut tx, "order_line").await.unwrap().len(), 4);
    });
}
