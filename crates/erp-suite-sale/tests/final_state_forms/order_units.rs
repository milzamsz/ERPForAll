// SPDX-License-Identifier: MIT OR Apache-2.0
//! Product packaging and document units use the same picker and write policy.
use super::{create, installed, run};
use erp_sdk::expr::{EvalContext, ExprValue, eval_ast, wire::ValidatedAst};
use erp_sdk::prelude::*;
use erp_sdk::{ErrorKind, SUPERUSER_ID, ValueMap, web::Spec};

#[test]
fn list_and_form_unit_pickers_use_the_line_selection() {
    run(async {
        let (_db, orm, reader) = installed().await;
        let mut tx = orm.begin(reader).await.unwrap();
        for (model, field) in [
            ("purchase.request.line", "uom_id"),
            ("purchase.order.line", "uom_id"),
            ("sale.order.line", "product_uom_id"),
        ] {
            let views = erp_addon_web::metadata_test_support::test_get_views(
                &tx.env(),
                &mut tx,
                model,
                ["list", "form"]
                    .map(|kind| Value::list([Value::False, Value::str(kind)]))
                    .to_vec(),
                32 * 1024 * 1024,
            )
            .await
            .unwrap();
            let description = serde_json::to_value(views).unwrap();
            let views = description["views"].as_array().unwrap();
            assert_eq!(views.len(), 2);
            for view in views {
                let nodes = view["nodes"].as_array().unwrap();
                assert!(
                    nodes
                        .iter()
                        .any(|n| n["field"]["name"] == "allowed_uom_ids")
                );
                let picker = nodes.iter().find(|n| n["field"]["name"] == field).unwrap();
                let bytes = serde_json::to_vec(&picker["options"]["domain"]).unwrap();
                let ast = ValidatedAst::from_json(&bytes).unwrap();
                let choices = ExprValue::list(vec![ExprValue::Int(17), ExprValue::Int(21)]);
                let context = EvalContext::standard().with_var("allowed_uom_ids", choices.clone());
                assert_eq!(
                    eval_ast(ast.as_expr(), &context).unwrap(),
                    ExprValue::list(vec![ExprValue::tuple(vec![
                        "id".into(),
                        "in".into(),
                        choices
                    ])]),
                    "{model}.{field}"
                );
            }
        }
    });
}

async fn unit(tx: &mut Transaction, main: i64, name: &str, quantity: i64) -> i64 {
    create(
        tx,
        &tx.env(),
        "uom.uom",
        RawVals::new()
            .set_cell("name", Cell::Str(name.into()))
            .set_cell("relative_uom_id", Cell::Id(main))
            .set_cell("relative_factor", Cell::Decimal(Decimal::from(quantity))),
    )
    .await
    .ids()[0]
}

#[test]
fn order_units_follow_the_product_in_forms_and_server_writes() {
    run(async {
        let (_db, orm, manager) = installed().await;
        let mut tx = orm.begin(SUPERUSER_ID).await.unwrap();
        let external = async |tx: &mut Transaction, module: &str, name: &str| -> i64 {
            tx.query(
                "SELECT res_id::int8 FROM ir_model_data WHERE module=$1 AND name=$2",
                &[&module, &name],
            )
            .await
            .unwrap()[0]
                .get(0)
        };
        let company = external(&mut tx, "base", "main_company").await;
        let internal = external(&mut tx, "base", "group_user").await;
        let feature = external(&mut tx, "uom", "group_uom").await;
        let main = external(&mut tx, "uom", "product_uom_unit").await;
        let env = tx.env().with_company(company).unwrap();
        let id = |n| RecId::from_real(n).unwrap();
        let pack = unit(&mut tx, main, "Pack of four", 4).await;
        let carton = unit(&mut tx, pack, "Carton of six packs", 6).await;
        let variant = unit(&mut tx, main, "Variant pack", 2).await;
        let bulk = unit(&mut tx, main, "Supplier pallet", 72).await;
        let unlisted = unit(&mut tx, main, "Unlisted box", 8).await;
        let archived = external(&mut tx, "uom", "product_uom_dozen").await;
        let other = create(
            &mut tx,
            &env,
            "uom.uom",
            RawVals::new().set_cell("name", Cell::Str("Unrelated root".into())),
        )
        .await
        .ids()[0];
        let partner = create(
            &mut tx,
            &env,
            "res.partner",
            RawVals::new().set_cell("name", Cell::Str("Trade partner".into())),
        )
        .await
        .ids()[0];
        let product = create(
            &mut tx,
            &env,
            "product.product",
            RawVals::new()
                .set_cell("name", Cell::Str("Packed item".into()))
                .set_commands(
                    "uom_ids",
                    [Command::set([id(pack), id(carton), id(archived)])],
                )
                .set_commands("extra_uom_ids", [Command::link(id(variant))]),
        )
        .await;
        let next = create(
            &mut tx,
            &env,
            "product.product",
            RawVals::new()
                .set_cell("name", Cell::Str("Other item".into()))
                .set_cell("uom_id", Cell::Id(pack)),
        )
        .await;
        assert_eq!(
            next.cell(&mut tx, "uom_root_id").await.unwrap(),
            Cell::Id(main)
        );
        let template = product.related(&mut tx, "product_tmpl_id").await.unwrap();
        let err = tx
            .savepoint(async |tx| {
                template
                    .write(
                        tx,
                        RawVals::new().set_commands("uom_ids", [Command::link(id(other))]),
                    )
                    .await
            })
            .await
            .unwrap_err();
        assert_eq!(err.kind(), ErrorKind::Validation);
        let item = product.ids()[0];
        create(
            &mut tx,
            &env,
            "product.supplierinfo",
            RawVals::new()
                .set_cell("partner_id", Cell::Id(partner))
                .set_cell("product_id", Cell::Id(item))
                .set_cell("uom_id", Cell::Id(bulk)),
        )
        .await;
        // A vendor agreement alone cannot turn on multiple units for a document.
        let disabled = tx
            .new_record(
                &env.records("purchase.order.line").unwrap(),
                RawVals::new().set_cell("product_id", Cell::Id(item)),
                None,
                None,
            )
            .await
            .unwrap();
        assert_eq!(
            disabled
                .related(&mut tx, "allowed_uom_ids")
                .await
                .unwrap()
                .ids(),
            [main]
        );
        env.records("res.groups")
            .unwrap()
            .browse([internal])
            .unwrap()
            .write(
                &mut tx,
                RawVals::new().set_commands("implied_ids", [Command::link(id(feature))]),
            )
            .await
            .unwrap();
        tx.commit().await.unwrap();
        let mut tx = orm.begin(manager).await.unwrap();
        let env = tx.env().with_company(company).unwrap();
        for (header, model, parent, field, qty) in [
            (
                "purchase.request",
                "purchase.request.line",
                "request_id",
                "uom_id",
                "product_qty",
            ),
            (
                "purchase.order",
                "purchase.order.line",
                "order_id",
                "uom_id",
                "product_qty",
            ),
            (
                "sale.order",
                "sale.order.line",
                "order_id",
                "product_uom_id",
                "product_uom_qty",
            ),
        ] {
            let partner_field = if header == "purchase.request" {
                "vendor_id"
            } else {
                "partner_id"
            };
            let order = create(
                &mut tx,
                &env,
                header,
                RawVals::new()
                    .set_cell(partner_field, Cell::Id(partner))
                    .set_cell("company_id", Cell::Id(company)),
            )
            .await
            .ids()[0];
            let values = || {
                RawVals::new()
                    .set_cell(parent, Cell::Id(order))
                    .set_cell("product_id", Cell::Id(item))
                    .set_cell(qty, Cell::Decimal(Decimal::ONE))
                    .set_cell("price_unit", Cell::Decimal(Decimal::from(10)))
            };
            let lines = env.records(model).unwrap();
            let response = lines
                .onchange(
                    &mut tx,
                    ValueMap::from([
                        (parent.into(), Value::Int(order)),
                        ("product_id".into(), Value::Int(item)),
                        (field.into(), Value::Int(unlisted)),
                        (qty.into(), Value::Int(1)),
                    ]),
                    vec!["product_id".into()],
                    Spec::new()
                        .field(parent)
                        .field("product_id")
                        .field(field)
                        .field(qty)
                        .field("allowed_uom_ids"),
                )
                .await
                .unwrap_or_else(|error| panic!("{model} onchange failed: {error}"));
            let response = erp_fields::convert::value_to_json(&response).unwrap();
            assert_eq!(
                response["value"][field], main,
                "{model} onchange: {response}"
            );
            let line = create(&mut tx, &env, model, values()).await;
            assert_eq!(line.cell(&mut tx, field).await.unwrap(), Cell::Id(main));
            let mut units = line
                .related(&mut tx, "allowed_uom_ids")
                .await
                .unwrap()
                .ids();
            units.sort_unstable();
            let mut expected = vec![main, pack, carton, variant];
            if header != "sale.order" {
                expected.push(bulk);
            }
            expected.sort_unstable();
            assert_eq!(units, expected, "{model}");
            let mut offered: Vec<_> = response["value"]["allowed_uom_ids"]
                .as_array()
                .expect("onchange must refresh the unit picker")
                .iter()
                .filter(|command| command[0] == 4)
                .map(|command| command[1].as_i64().unwrap())
                .collect();
            offered.sort_unstable();
            assert_eq!(offered, expected, "{model} onchange: {response}");
            let refusal = tx
                .savepoint(async |tx| {
                    lines
                        .create(tx, vec![values().set_cell(field, Cell::Id(unlisted))])
                        .await
                })
                .await
                .expect_err("unlisted unit on create");
            assert_eq!(refusal.kind(), ErrorKind::Validation, "{model}: {refusal}");
            for bad in [unlisted, archived, other] {
                let refusal = tx
                    .savepoint(async |tx| {
                        line.write(tx, RawVals::new().set_cell(field, Cell::Id(bad)))
                            .await
                    })
                    .await
                    .unwrap_err();
                assert_eq!(refusal.kind(), ErrorKind::Validation, "{model}: {refusal}");
            }
            line.write(&mut tx, RawVals::new().set_cell(field, Cell::Id(carton)))
                .await
                .unwrap();
            assert_eq!(line.cell(&mut tx, field).await.unwrap(), Cell::Id(carton));
            line.write(
                &mut tx,
                RawVals::new().set_cell("product_id", Cell::Id(next.ids()[0])),
            )
            .await
            .unwrap();
            assert_eq!(
                line.cell(&mut tx, field).await.unwrap(),
                Cell::Id(pack),
                "{model}"
            );
            assert_eq!(
                line.related(&mut tx, "allowed_uom_ids")
                    .await
                    .unwrap()
                    .ids(),
                [pack]
            );
        }
        tx.rollback().await.unwrap();
    });
}
