// SPDX-License-Identifier: MIT OR Apache-2.0
//! An accountant without any Sales group opens the customer invoice of a sales order.
use super::*;
use std::collections::BTreeSet;

fn map<const N: usize>(items: [(&str, Value); N]) -> Value {
    Value::Map(std::sync::Arc::new(
        items
            .into_iter()
            .map(|(key, value)| (key.to_owned(), value))
            .collect(),
    ))
}

/// The fields the compiled views show this user, as (model, field).
async fn shown_fields(
    tx: &mut Transaction,
    env: &Env,
    module: &str,
    views: &[(&str, &str, &str)],
) -> BTreeSet<(String, String)> {
    let mut shown = BTreeSet::new();
    for &(model, view, kind) in views {
        let view = xmlid(tx, module, view).await;
        let requested = vec![Value::list([Value::Int(view), Value::str(kind)])];
        let Value::Json(compiled) = env
            .records(model)
            .unwrap()
            .call(
                tx,
                "get_views",
                (requested, 1_u64, None::<erp_fields::ValueMap>),
            )
            .await
            .unwrap()
        else {
            panic!("expected compiled views");
        };
        for view in compiled["views"].as_array().unwrap() {
            for node in view["nodes"].as_array().unwrap() {
                if node["kind"] == "field" {
                    shown.insert((
                        node["field"]["model"].as_str().unwrap().to_owned(),
                        node["field"]["name"].as_str().unwrap().to_owned(),
                    ));
                }
            }
        }
    }
    shown
}

#[test]
fn an_accountant_without_sales_rights_reads_every_field_of_a_sales_invoice_form() {
    run(async {
        let f = setup().await;
        let mut tx = f.installed.begin(SUPERUSER_ID).await.unwrap();
        let (_, posted) = posted_invoice(&f, &mut tx).await;
        let order = confirmed_sale(&mut tx, f.company, f.customer, f.seller, f.desk).await;
        let action: Value = order
            .call(&mut tx, "action_create_draft_invoice", ())
            .await
            .unwrap();
        let draft = opened(&env_of(&tx, f.company), action, "account.move").ids()[0];
        let posted = posted.ids()[0];
        tx.commit().await.unwrap();
        drop(tx);

        let orm = policy_orm(&f.db, &f.installed).await;
        let mut tx = orm.begin(UserId::new(f.clerk).unwrap()).await.unwrap();
        let env = tx.env().with_company(f.company).unwrap();
        let shown = shown_fields(
            &mut tx,
            &env,
            "account",
            &[
                ("account.move", "view_invoice_form", "form"),
                ("account.move.line", "view_invoice_line_form", "form"),
                ("account.move.line", "view_invoice_line_list", "list"),
            ],
        )
        .await;
        assert!(
            shown.contains(&("account.move".into(), "partner_id".into())),
            "the invoice form is compiled: {shown:?}"
        );
        assert!(
            !shown.contains(&("account.move.line".into(), "sale_line_id".into())),
            "the sales source stays hidden from an accountant"
        );
        tx.rollback().await.unwrap();
        drop(tx);

        let mut denied = Vec::new();
        for invoice in [draft, posted] {
            for (model, field) in &shown {
                let mut tx = orm.begin(UserId::new(f.clerk).unwrap()).await.unwrap();
                let env = tx.env().with_company(f.company).unwrap();
                let moves = env
                    .records("account.move")
                    .unwrap()
                    .browse([invoice])
                    .unwrap();
                let records = match model.as_str() {
                    "account.move" => moves,
                    "account.move.line" => {
                        moves.related(&mut tx, "invoice_line_ids").await.unwrap()
                    }
                    _ => continue,
                };
                let spec = map([("specification", map([(field.as_str(), map([]))]))]);
                if let Err(error) = records.web_call(&mut tx, "web_read", &spec).await {
                    denied.push(format!("{invoice} {model}.{field}: {error}"));
                }
                tx.rollback().await.unwrap();
            }
        }
        assert!(
            denied.is_empty(),
            "the accountant is refused:\n{}",
            denied.join("\n")
        );
        f.db.cleanup().await.unwrap();
    });
}

#[test]
fn the_sales_order_count_follows_the_sources_of_a_draft_invoice() {
    run(async {
        let f = setup().await;
        let mut tx = f.installed.begin(SUPERUSER_ID).await.unwrap();
        let order = confirmed_sale(&mut tx, f.company, f.customer, f.seller, f.desk).await;
        let action: Value = order
            .call(&mut tx, "action_create_draft_invoice", ())
            .await
            .unwrap();
        let invoice = opened(&env_of(&tx, f.company), action, "account.move");
        assert_eq!(
            invoice.cell(&mut tx, "invoice_user_id").await.unwrap(),
            Cell::Id(f.seller)
        );
        assert_eq!(
            invoice.cell(&mut tx, "sale_order_count").await.unwrap(),
            Cell::Int(1)
        );
        let lines = invoice.related(&mut tx, "invoice_line_ids").await.unwrap();
        let sources = lines.cells(&mut tx, "sale_line_id").await.unwrap();
        lines
            .write(&mut tx, RawVals::new().set_cell("sale_line_id", Cell::Null))
            .await
            .unwrap();
        assert_eq!(
            invoice.cell(&mut tx, "sale_order_count").await.unwrap(),
            Cell::Int(0),
            "a removed source leaves the count"
        );
        lines
            .write(
                &mut tx,
                RawVals::new().set_cell("sale_line_id", sources[0].clone()),
            )
            .await
            .unwrap();
        assert_eq!(
            invoice.cell(&mut tx, "sale_order_count").await.unwrap(),
            Cell::Int(1),
            "a chosen source returns to the count"
        );
        tx.rollback().await.unwrap();
        drop(tx);
        f.db.cleanup().await.unwrap();
    });
}

#[test]
fn a_receivables_clerk_can_invoice_a_confirmed_sale_without_editing_its_terms() {
    run(async {
        let f = setup().await;
        let mut seed = f.installed.begin(SUPERUSER_ID).await.unwrap();
        let order = confirmed_sale(&mut seed, f.company, f.customer, f.seller, f.desk).await;
        let quotation = order.copy(&mut seed, None).await.unwrap();
        seed.commit().await.unwrap();
        drop(seed);
        let orm = policy_orm(&f.db, &f.installed).await;
        let mut tx = orm.begin(UserId::new(f.clerk).unwrap()).await.unwrap();
        let env = env_of(&tx, f.company);
        let orders = env.records("sale.order").unwrap();
        let shown = shown_fields(
            &mut tx,
            &env,
            "sale",
            &[
                ("sale.order", "view_order_billing_form", "form"),
                ("sale.order.line", "sale_order_line_view_list", "list"),
            ],
        )
        .await;
        assert!(shown.contains(&("sale.order".into(), "order_line".into())));
        assert!(shown.contains(&("sale.order".into(), "invoice_status".into())));
        assert!(shown.contains(&("sale.order.line".into(), "price_unit".into())));
        assert!(!shown.contains(&("sale.order.line".into(), "purchase_price".into())));
        let quote = orders.browse(quotation.ids()).unwrap();
        assert!(
            quote
                .check_access(&mut tx, erp_sdk::Operation::Read)
                .await
                .is_err()
        );
        let order = orders.browse(order.ids()).unwrap();
        let line = order.related(&mut tx, "order_line").await.unwrap();
        for (record, field) in [(&order, "margin"), (&line, "purchase_price")] {
            assert!(record.cell(&mut tx, field).await.is_err());
            assert!(
                record
                    .check_access(&mut tx, erp_sdk::Operation::Write)
                    .await
                    .is_err()
            );
        }
        assert!(
            tx.savepoint(async |tx| line
                .write(
                    tx,
                    RawVals::new().set_cell("price_unit", Cell::Decimal(1.into()))
                )
                .await)
                .await
                .is_err()
        );
        let _: Value = order
            .call(&mut tx, "action_open_invoice_wizard", ())
            .await
            .unwrap();
        let wizard = advances::request(&mut tx, f.company, &order, true, "percentage", 30).await;
        let action: Value = wizard
            .call(&mut tx, "action_create_invoices", ())
            .await
            .unwrap();
        let advance = opened(&env, action, "account.move");
        assert_eq!(
            advance.cell(&mut tx, "amount_total").await.unwrap(),
            Cell::Decimal(60.into())
        );
        assert!(
            tx.savepoint(async |tx| wizard
                .call::<_, Value>(tx, "action_create_invoices", ())
                .await)
                .await
                .is_err()
        );
        advance
            .call::<_, ()>(&mut tx, "action_post", ())
            .await
            .unwrap();
        let invoice = advances::regular(&f, &mut tx, &order, true, None)
            .await
            .unwrap();
        assert_eq!(
            invoice.cell(&mut tx, "amount_total").await.unwrap(),
            Cell::Decimal(140.into())
        );
        assert!(
            advances::regular(&f, &mut tx, &order, true, None)
                .await
                .is_err()
        );
        assert_eq!(
            order.cell(&mut tx, "amount_total").await.unwrap(),
            Cell::Decimal(200.into())
        );
        assert_eq!(
            line.cell(&mut tx, "price_unit").await.unwrap(),
            Cell::Decimal(100.into())
        );
        tx.rollback().await.unwrap();
        drop(tx);
        f.db.cleanup().await.unwrap();
    });
}

#[test]
fn a_combined_invoice_uses_each_selected_source_once_or_none_at_all() {
    use erp_addon_base::{
        ir_actions::ActionId,
        server_action::{RunRequest, run_server_action},
    };
    use erp_fields::RealId;
    run(async {
        let f = setup().await;
        let mut seed = f.installed.begin(SUPERUSER_ID).await.unwrap();
        let first = confirmed_sale(&mut seed, f.company, f.customer, f.seller, f.desk)
            .await
            .int()
            .unwrap();
        let second = confirmed_sale(&mut seed, f.company, f.customer, f.seller, f.desk)
            .await
            .int()
            .unwrap();
        let other = confirmed_sale(&mut seed, f.company, f.vendor, f.seller, f.desk)
            .await
            .int()
            .unwrap();
        let advanced = confirmed_sale(&mut seed, f.company, f.customer, f.seller, f.desk).await;
        let wizard =
            advances::request(&mut seed, f.company, &advanced, true, "percentage", 30).await;
        let _: Value = wizard
            .call(&mut seed, "action_create_invoices", ())
            .await
            .unwrap();
        let action = xmlid(&mut seed, "sale", "action_invoice_selected_orders").await;
        seed.commit().await.unwrap();
        drop(seed);
        let orm = policy_orm(&f.db, &f.installed).await;
        let mut tx = orm.begin(UserId::new(f.clerk).unwrap()).await.unwrap();
        let env = env_of(&tx, f.company);
        let orders = env.records("sale.order").unwrap();
        let run = async |tx: &mut Transaction, ids: [i64; 2]| {
            orders
                .browse(ids)
                .unwrap()
                .call::<_, Value>(tx, "action_create_combined_invoice", ())
                .await
        };
        for refused in [first, other, advanced.int().unwrap()] {
            assert!(run(&mut tx, [first, refused]).await.is_err());
        }
        let seller = env
            .records("res.users")
            .unwrap()
            .browse([f.seller])
            .unwrap();
        assert_eq!(
            seller
                .check_access(&mut tx, erp_sdk::Operation::Read)
                .await
                .unwrap_err()
                .kind(),
            ErrorKind::Access
        );
        let ids = [second, first].map(|id| RealId::new(id).unwrap());
        let request = RunRequest::new(ActionId::new(action).unwrap(), "sale.order", &ids);
        let result = run_server_action(&mut tx, &env, &request)
            .await
            .unwrap()
            .unwrap()
            .into_value();
        let invoice = env
            .records("account.move")
            .unwrap()
            .browse([result["res_id"].as_i64().unwrap()])
            .unwrap();
        assert_eq!(
            invoice.cell(&mut tx, "amount_total").await.unwrap(),
            Cell::Decimal(400.into())
        );
        assert_eq!(
            invoice.cell(&mut tx, "sale_order_count").await.unwrap(),
            Cell::Int(2)
        );
        invoice
            .call::<_, ()>(&mut tx, "action_post", ())
            .await
            .unwrap();
        assert!(run(&mut tx, [first, second]).await.is_err());
        for id in [first, second] {
            let order = orders.browse([id]).unwrap();
            assert_eq!(
                order.cell(&mut tx, "invoice_status").await.unwrap(),
                text("invoiced")
            );
        }
        let rows=tx.query(
            "SELECT s.order_id,COUNT(*) FROM sale_order_line s JOIN sale_invoice_item k ON k.sale_line_id=s.id
               JOIN account_move_line l ON l.id=k.invoice_item_id WHERE l.move_id=$1 GROUP BY s.order_id ORDER BY s.order_id",
            &[&invoice.int().unwrap()]
        ).await.unwrap();
        assert_eq!(
            rows.iter()
                .map(|r| (r.get::<_, i64>(0), r.get::<_, i64>(1)))
                .collect::<Vec<_>>(),
            [(first, 1), (second, 1)]
        );
        tx.rollback().await.unwrap();
        drop(tx);
        f.db.cleanup().await.unwrap();
    });
}
