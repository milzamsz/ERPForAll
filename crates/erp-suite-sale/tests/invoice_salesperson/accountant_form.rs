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
async fn shown_fields(tx: &mut Transaction, env: &Env) -> BTreeSet<(String, String)> {
    let mut shown = BTreeSet::new();
    for (model, view, kind) in [
        ("account.move", "view_invoice_form", "form"),
        ("account.move.line", "view_invoice_line_form", "form"),
        ("account.move.line", "view_invoice_line_list", "list"),
    ] {
        let view = xmlid(tx, "account", view).await;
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
            panic!("expected compiled invoice views");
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
        let shown = shown_fields(&mut tx, &env).await;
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
