// SPDX-License-Identifier: MIT OR Apache-2.0
//! Exercise the editor through real persisted views, including a transient dialog.
#![allow(clippy::unwrap_used, clippy::panic, reason = "integration assertions")]
mod support;
use erp_fields::{Cell, RecId, Value};
use erp_orm::{Command, RawVals, Records, Transaction, UserId};
use serde_json::{Value as Json, json};

#[test]
fn installed_layout_lifecycle() {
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
    let cashier = support::xid(&db, "point_of_sale", "demo_cashier").await;
    let user = UserId::new(cashier).unwrap();
    let app = support::application(&db, &orm).await;
    let mut tx = app.begin(user).await.unwrap();
    let revisions = tx.env().records("view.editor.revision").unwrap();
    assert!(
        revisions
            .call::<(), Value>(&mut tx, "erp_editor_catalogue", ())
            .await
            .is_err()
    );
    tx.rollback().await.unwrap();
    drop(tx);

    let designer = support::xid(&db, "view_editor", "group_designer").await;
    let cashier_group = support::xid(&db, "point_of_sale", "group_cashier").await;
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
                [Command::set([
                    RecId::from_real(designer).unwrap(),
                    RecId::from_real(cashier_group).unwrap(),
                ])],
            ),
        )
        .await
        .unwrap();
    setup.commit().await.unwrap();
    drop(setup);

    let app = support::application(&db, &orm).await;
    let mut tx = app.begin(user).await.unwrap();
    let revisions = tx.env().records("view.editor.revision").unwrap();
    let Value::Json(catalogue) = revisions
        .call::<(), Value>(&mut tx, "erp_editor_catalogue", ())
        .await
        .unwrap()
    else {
        panic!("missing catalogue")
    };
    for (xid, kind, field) in [
        ("config_form", "form", "active"),
        ("config_list", "list", "code"),
        ("view_close_wizard", "wizard", "note"),
    ] {
        let id = support::xid(&db, "point_of_sale", xid).await;
        let entry = catalogue["views"]
            .as_array()
            .unwrap()
            .iter()
            .find(|e| e["id"] == id)
            .unwrap();
        assert_eq!(entry["kind"], kind);
        check(
            &mut tx,
            &revisions,
            id,
            entry["model"].as_str().unwrap(),
            kind,
            field,
        )
        .await;
    }
    tx.rollback().await.unwrap();
}

async fn web(tx: &mut Transaction, id: i64, model: &str, kind: &str) -> Json {
    let kind = if kind == "list" { "list" } else { "form" };
    let result = erp_addon_web::metadata_test_support::test_get_views(
        &tx.env(),
        tx,
        model,
        vec![Value::list([Value::Int(id), Value::str(kind)])],
        32 * 1024 * 1024,
    )
    .await
    .unwrap();
    json!(result.views[0])
}

async fn check(
    tx: &mut Transaction,
    revisions: &Records,
    id: i64,
    model: &str,
    kind: &str,
    field: &str,
) {
    let Value::Json(source) = revisions
        .call::<(i64,), Value>(tx, "erp_editor_open", (id,))
        .await
        .unwrap()
    else {
        panic!("missing editor source")
    };
    let nodes = source["nodes"].as_array().unwrap();
    let index = nodes.iter().position(|n| n["name"] == field).unwrap();
    let key = index.to_string();
    let root = source["root"].as_u64().unwrap() as usize;
    let old = web(tx, id, model, kind).await;
    let mut changes = json!({(key.clone()):{"label":"Desk"}});
    match kind {
        "form" => {
            changes[&key]["widget"] = json!("boolean_toggle");
            let first = nodes.iter().position(|n| n["label"] == "Register").unwrap();
            let second = nodes.iter().position(|n| n["label"] == "Sales").unwrap();
            let mut a = nodes[first]["order"].as_array().unwrap().clone();
            let mut b = nodes[second]["order"].as_array().unwrap().clone();
            a.retain(|n| *n != index);
            b.push(json!(index));
            changes[first.to_string()] = json!({"order":a});
            changes[second.to_string()] = json!({"order":b,"columns":4});
        }
        "list" => {
            let mut order = nodes[root]["order"].as_array().unwrap().clone();
            order.swap(0, 1);
            changes[root.to_string()] = json!({"order":order});
            changes[&key]["width"] = json!(215);
            changes[&key]["widget"] = json!("CopyClipboardChar");
            changes[&key]["visibility"] = json!("hide");
        }
        _ => changes[&key]["placeholder"] = json!("Add a note"),
    }
    let row = |revision: i32, state: &str, changes: &Json| {
        RawVals::new()
            .set_cell("view_id", Cell::Id(id))
            .set_cell("state", Cell::Str(state.into()))
            .set_cell("revision", Cell::Int(revision))
            .set_cell(
                "layout",
                Cell::Str(
                    json!({"digest":source["digest"],"changes":changes})
                        .to_string()
                        .into(),
                ),
            )
    };
    if kind == "list" {
        let mut hidden = json!({});
        for i in nodes[root]["order"].as_array().unwrap() {
            hidden[i.to_string()] = json!({"visibility":"hide"});
        }
        assert!(
            revisions
                .create(tx, vec![row(1, "published", &hidden)])
                .await
                .is_err()
        );
    }
    if kind == "form" {
        let mut broken = changes.clone();
        let first = nodes.iter().position(|n| n["label"] == "Register").unwrap();
        broken.as_object_mut().unwrap().remove(&first.to_string());
        assert!(
            revisions
                .create(tx, vec![row(1, "published", &broken)])
                .await
                .is_err()
        );
    }
    assert!(
        revisions
            .create(
                tx,
                vec![row(1, "draft", &changes).set_cell("company_id", Cell::Id(-1))]
            )
            .await
            .is_err()
    );
    assert!(
        revisions
            .create(
                tx,
                vec![row(1, "draft", &changes).set_cell(
                    "layout",
                    Cell::Str(r#"{"digest":"stale","changes":{}}"#.into())
                )]
            )
            .await
            .is_err()
    );
    revisions
        .create(tx, vec![row(1, "draft", &changes)])
        .await
        .unwrap();
    assert_eq!(web(tx, id, model, kind).await, old);
    revisions
        .create(tx, vec![row(2, "published", &changes)])
        .await
        .unwrap();
    let live = web(tx, id, model, kind).await;
    assert_eq!(live["nodes"][index]["label"], "Desk");
    match kind {
        "form" => assert_eq!(live["nodes"][index]["widget"], "boolean_toggle"),
        "list" => {
            assert_eq!(
                live["nodes"][root]["children"],
                changes[root.to_string()]["order"]
            );
            assert_eq!(live["nodes"][index]["width"]["min"], 215);
            assert_eq!(live["nodes"][index]["widget"], "CopyClipboardChar");
            assert_eq!(live["nodes"][index]["default_hidden"], true);
        }
        _ => {
            assert_eq!(live["nodes"][index]["options"]["placeholder"], "Add a note");
            let footer = nodes.iter().position(|n| n["kind"] == "footer").unwrap();
            assert_eq!(old["nodes"][footer], live["nodes"][footer]);
        }
    }
    let Value::Json(reopened) = revisions
        .call::<(i64,), Value>(tx, "erp_editor_open", (id,))
        .await
        .unwrap()
    else {
        panic!("missing editor source")
    };
    assert_eq!(reopened["digest"], source["digest"]);
    assert_eq!(reopened["history"][0]["revision"], 2);
    assert!(
        revisions
            .create(tx, vec![row(2, "draft", &changes)])
            .await
            .is_err()
    );
    for invalid in [
        json!({(key.clone()):{"readonly":false}}),
        json!({(key.clone()):{"widget":"password"}}),
        json!({(root.to_string()):{"order":[0,0]}}),
    ] {
        assert!(
            revisions
                .create(tx, vec![row(3, "published", &invalid)])
                .await
                .is_err()
        );
    }
    revisions
        .create(tx, vec![row(3, "retired", &json!({}))])
        .await
        .unwrap();
    assert_eq!(web(tx, id, model, kind).await, old);
}
