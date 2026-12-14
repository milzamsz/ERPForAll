// SPDX-License-Identifier: MIT OR Apache-2.0
//! Designer revisions use the same company as the issuing register.
#![allow(clippy::unwrap_used, clippy::panic, reason = "integration assertions")]
mod support;
use erp_fields::Cell;
use erp_orm::{RawVals, SUPERUSER_ID};
use serde_json::json;

#[test]
fn company_receipt_publication() {
    std::thread::Builder::new()
        .stack_size(16 * 1024 * 1024)
        .spawn(|| {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap()
                .block_on(scenario());
        })
        .unwrap()
        .join()
        .unwrap();
}

async fn scenario() {
    let (db, orm) = support::demo().await;
    let config = support::xid(&db, "point_of_sale", "demo_register").await;
    let mut tx = orm.begin(SUPERUSER_ID).await.unwrap();
    let company = tx
        .env()
        .records("pos.config")
        .unwrap()
        .browse([config])
        .unwrap()
        .related(&mut tx, "company_id")
        .await
        .unwrap()
        .int()
        .unwrap();
    let designs = tx
        .env()
        .with_company(company)
        .unwrap()
        .records("report.design")
        .unwrap();
    let spec = json!({"schema":1,"paper":"80","landscape":false,"blocks":[{"id":"core","type":"receipt","locked":true,"hidden":false,"when":"","x":0,"y":35,"w":80,"h":92}]});
    let vals = RawVals::new()
        .set_cell("name", Cell::Str("Counter".into()))
        .set_cell("target", Cell::Str("pos.receipt".into()))
        .set_cell("series", Cell::Str("80".into()))
        .set_cell("revision", Cell::Int(1))
        .set_cell("state", Cell::Str("published".into()))
        .set_cell("layout", Cell::Str(spec.to_string().into()));
    let row = designs.create(&mut tx, vec![vals.clone()]).await.unwrap();
    assert_eq!(
        row.cell(&mut tx, "company_id").await.unwrap(),
        Cell::Id(company)
    );
    designs
        .create(
            &mut tx,
            vec![
                vals.clone()
                    .set_cell("revision", Cell::Int(2))
                    .set_cell("name", Cell::Str("Private draft".into()))
                    .set_cell("state", Cell::Str("draft".into())),
            ],
        )
        .await
        .unwrap();
    tx.commit().await.unwrap();

    let app = support::application(&db, &orm).await;
    let cashier = support::xid(&db, "point_of_sale", "demo_cashier").await;
    let mut tx = app
        .begin(erp_orm::UserId::new(cashier).unwrap())
        .await
        .unwrap();
    let caller = tx.env().with_company(company).unwrap();
    let catalog = caller.records("report.design").unwrap();
    let visible = catalog
        .search(
            &mut tx,
            &erp_sdk::Domain::field("target").unwrap().eq("pos.receipt"),
        )
        .await
        .unwrap();
    assert_eq!(visible.len(), 1);
    assert_eq!(
        visible.cell(&mut tx, "name").await.unwrap(),
        Cell::Str("Counter".into())
    );
    let jobs = caller.records("report.job").unwrap();
    let published = jobs
        .call::<(String,), erp_fields::Value>(&mut tx, "erp_print_layouts", ("pos.receipt".into(),))
        .await
        .unwrap();
    assert!(
        matches!(published, erp_fields::Value::Json(v) if v[0]["series"] == "80" && v[0].get("layout").is_none())
    );
    assert!(
        catalog
            .check_access(&mut tx, erp_sdk::Operation::Create)
            .await
            .is_err()
    );
    tx.rollback().await.unwrap();

    let mut tx = orm.begin(SUPERUSER_ID).await.unwrap();
    let env = tx.env().with_company(company).unwrap();
    let designs = env.records("report.design").unwrap();
    let jobs = env.records("report.job").unwrap();
    designs
        .create(
            &mut tx,
            vec![
                vals.clone()
                    .set_cell("revision", Cell::Int(3))
                    .set_cell("state", Cell::Str("retired".into())),
            ],
        )
        .await
        .unwrap();
    let withdrawn = jobs
        .call::<(String,), erp_fields::Value>(&mut tx, "erp_print_layouts", ("pos.receipt".into(),))
        .await
        .unwrap();
    assert!(matches!(withdrawn, erp_fields::Value::Json(v) if v.as_ref() == &json!([])));
    assert!(
        designs
            .create(
                &mut tx,
                vec![vals.clone().set_cell("series", Cell::Str("58".into()))]
            )
            .await
            .is_err()
    );
    tx.rollback().await.unwrap();
    let mut tx = orm.begin(SUPERUSER_ID).await.unwrap();
    let designs = tx
        .env()
        .with_company(company)
        .unwrap()
        .records("report.design")
        .unwrap();
    assert!(designs.create(&mut tx, vec![vals]).await.is_err());
    tx.rollback().await.unwrap();
    drop(tx);

    let author = support::xid(&db, "report_designer", "group_designer").await;
    let stock = support::xid(&db, "stock", "group_stock_user").await;
    let mut setup = support::membership_setup(&orm).await.unwrap();
    setup
        .env()
        .records("res.users")
        .unwrap()
        .browse([cashier])
        .unwrap()
        .write(
            &mut setup,
            RawVals::new().set_commands(
                "group_ids",
                [erp_orm::Command::set([
                    erp_fields::RecId::from_real(author).unwrap(),
                    erp_fields::RecId::from_real(stock).unwrap(),
                ])],
            ),
        )
        .await
        .unwrap();
    setup.commit().await.unwrap();
    drop(setup);
    let app = support::application(&db, &orm).await;
    let mut tx = app
        .begin(erp_orm::UserId::new(cashier).unwrap())
        .await
        .unwrap();
    let designs = tx
        .env()
        .with_company(company)
        .unwrap()
        .records("report.design")
        .unwrap();
    check_installed(&mut tx, &designs, company).await;
    tx.rollback().await.unwrap();
}

async fn check_installed(tx: &mut erp_orm::Transaction, designs: &erp_orm::Records, company: i64) {
    use erp_fields::Value;
    let reference = "stock.report_deliveryslip";
    let Value::Json(list) = designs
        .call::<(), Value>(tx, "erp_installed_reports", ())
        .await
        .unwrap()
    else {
        panic!("missing catalogue")
    };
    assert!(
        list.as_array()
            .unwrap()
            .iter()
            .any(|r| r["report"] == reference)
    );
    let Value::Json(parts) = designs
        .call::<(String,), Value>(tx, "erp_template_parts", (reference.to_owned(),))
        .await
        .unwrap()
    else {
        panic!("expected template parts")
    };
    let part = parts["parts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["label"] == "Product" && p["kind"] == "Column")
        .unwrap();
    let series = parts["series"].as_str().unwrap();
    let id = series.parse::<i64>().unwrap();
    let label = parts["parts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["label"] == "Source Document")
        .unwrap();
    assert_eq!(label["width"], true);
    assert!(parts["blueprint"].to_string().contains(r#""kind":"table""#));
    let group = label["group"].as_str().unwrap();
    let reversed: Vec<_> = parts["parts"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|p| p["group"] == group)
        .rev()
        .map(|p| p["id"].clone())
        .collect();
    assert!(reversed.len() > 1);
    let patch = json!({"schema":1,"digest":parts["digest"],"changes":{
      (part["id"].as_str().unwrap()):{"text":"Item description","size":11,"bold":true},
      (label["id"].as_str().unwrap()):{"text":"Order reference","span":6}
    },"order":{(group):reversed}});
    let vals = RawVals::new()
        .set_cell("name", Cell::Str("Delivery".into()))
        .set_cell("target", Cell::Str("ir.actions.report".into()))
        .set_cell("series", Cell::Str(series.into()))
        .set_cell("revision", Cell::Int(1))
        .set_cell("state", Cell::Str("published".into()))
        .set_cell("layout", Cell::Str(patch.to_string().into()));
    designs.create(tx, vec![vals.clone()]).await.unwrap();
    let jobs = designs.env().records("report.job").unwrap();
    let Value::Json(current) = jobs
        .call::<(i64, i64), Value>(tx, "_print_template_sources", (id, company))
        .await
        .unwrap()
    else {
        panic!("expected template sources")
    };
    assert!(current.to_string().contains("Item description"));
    let xml = current.to_string();
    assert!(xml.contains("report_designer.info_width_6"));
    assert!(xml.contains("col-6"));
    assert!(xml.find("Operation Type").unwrap() < xml.find("Order reference").unwrap());
    let kind = &tx.query("SELECT id, default_location_src_id, default_location_dest_id FROM stock_picking_type WHERE company_id=$1 AND default_location_src_id IS NOT NULL AND default_location_dest_id IS NOT NULL ORDER BY id LIMIT 1",&[&company]).await.unwrap()[0];
    let transfer = designs
        .env()
        .records("stock.picking")
        .unwrap()
        .create(
            tx,
            vec![
                RawVals::new()
                    .set_cell("company_id", Cell::Id(company))
                    .set_cell("name", Cell::Str("TEST-DESIGN".into()))
                    .set_cell("origin", Cell::Str("TEST-SOURCE".into()))
                    .set_cell("picking_type_id", Cell::Id(kind.get(0)))
                    .set_cell("location_id", Cell::Id(kind.get(1)))
                    .set_cell("location_dest_id", Cell::Id(kind.get(2))),
            ],
        )
        .await
        .unwrap();
    let report = erp_addon_base::report_print::find(tx, reference)
        .await
        .unwrap();
    let sources = serde_json::from_value(current.as_ref().clone()).unwrap();
    let preview =
        erp_addon_base::report_print::preview_template(tx, &report, transfer.ids()[0], sources)
            .await
            .unwrap();
    assert!(preview.nodes().iter().any(
        |node| matches!(node,erp_sdk::report::Node::Text(text) if text.contains("Order reference"))
    ));
    let document = erp_addon_base::report_print::prepare(tx, &report, &transfer.ids())
        .await
        .unwrap();
    assert!(document.nodes().iter().any(
        |node| matches!(node,erp_sdk::report::Node::Text(text) if text.contains("Order reference"))
    ));
    assert!(document.nodes().iter().any(
        |node| matches!(node,erp_sdk::report::Node::Text(text) if text.contains("TEST-SOURCE"))
    ));
    let Value::Json(other) = jobs
        .call::<(i64, i64), Value>(tx, "_print_template_sources", (id, company + 1))
        .await
        .unwrap()
    else {
        panic!("expected no override")
    };
    assert!(other.is_null());
    designs
        .create(
            tx,
            vec![
                vals.set_cell("state", Cell::Str("retired".into()))
                    .set_cell("revision", Cell::Int(2)),
            ],
        )
        .await
        .unwrap();
    let Value::Json(after) = jobs
        .call::<(i64, i64), Value>(tx, "_print_template_sources", (id, company))
        .await
        .unwrap()
    else {
        panic!("expected no override")
    };
    assert!(after.is_null());
    let restored = erp_addon_base::report_print::prepare(tx, &report, &transfer.ids())
        .await
        .unwrap();
    assert!(restored.nodes().iter().any(
        |node| matches!(node, erp_sdk::report::Node::Text(text) if text.contains("Source Document"))
    ));
    assert!(!restored.nodes().iter().any(
        |node| matches!(node, erp_sdk::report::Node::Text(text) if text.contains("Order reference"))
    ));
}
