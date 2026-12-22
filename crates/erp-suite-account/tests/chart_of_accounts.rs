// SPDX-License-Identifier: MIT OR Apache-2.0
//! The chart opens with headings derived from the existing account classifications.
#![allow(clippy::unwrap_used, clippy::panic, reason = "integration fixture")]

#[allow(dead_code, reason = "shared installation fixture")]
mod installed;

use erp_addon_web::metadata_test_support::{test_get_views, test_load_action_views};
use erp_orm::WebReadGroup;
use erp_sdk::{Domain, Operator, SUPERUSER_ID, Value, serde_json::json};
use erp_views::wire::ViewNode;
use installed::{account, big_stack, install, xml_id};

fn headings(result: Value, field: &str) -> Vec<(Value, Value)> {
    let Value::List(groups) = result.dict().unwrap().get("groups").unwrap() else {
        panic!("expected account groups");
    };
    groups
        .iter()
        .map(|group| {
            let row = group.dict().unwrap();
            (row.get(field).unwrap(), row.get("__count").unwrap())
        })
        .collect()
}

#[test]
fn chart_groups_accounts_by_category_then_type_without_parent_accounts() {
    big_stack(|| async {
        let (_db, orm) = install("account").await;
        let mut tx = erp_testkit::begin_audited_fixture(&orm, SUPERUSER_ID)
            .await
            .unwrap();
        let company = xml_id(&mut tx, "base", "main_company").await;
        let env = tx.env().with_company(company).unwrap();
        let action = xml_id(&mut tx, "account", "action_account_form").await;
        let search = xml_id(&mut tx, "account", "view_account_search").await;
        let chart = test_load_action_views(&env, &mut tx, action, 32 * 1024 * 1024)
            .await
            .unwrap();
        assert_eq!(json!(chart.action.search_view_id), search);
        let context = json!(chart.action.context);
        let defaults = context["nodes"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|node| node["value"]["value"].as_str())
            .collect::<Vec<_>>();
        assert_eq!(
            defaults,
            [
                "search_default_groupby_group",
                "1",
                "search_default_groupby_type",
                "1"
            ]
        );
        let views = test_get_views(
            &env,
            &mut tx,
            "account.account",
            vec![Value::list([Value::Int(search), Value::str("search")])],
            32 * 1024 * 1024,
        )
        .await
        .unwrap();
        assert!(views.views[0].nodes.iter().any(|node| matches!(node,
            ViewNode::SearchField { field, .. } if field.name == "code"
        )));
        for (filter, field) in [
            ("groupby_group", "internal_group"),
            ("groupby_type", "account_type"),
            ("groupby_parent", "parent_id"),
        ] {
            assert!(
                views.views[0].nodes.iter().any(|node| matches!(node,
                    ViewNode::SearchFilter { name, context: Some(ctx), .. }
                    if name == filter && json!(ctx)["nodes"][1]["value"]["value"] == field
                )),
                "missing grouping {filter}"
            );
        }

        for (code, kind) in [
            ("3000", "equity"),
            ("2000", "liability_current"),
            ("1200", "asset_current"),
            ("1100", "asset_cash"),
        ] {
            account(&mut tx, company, code, kind).await;
        }
        let accounts = env.records("account.account").unwrap();
        let groups = accounts
            .web_read_group(
                &mut tx,
                WebReadGroup::new(Domain::TRUE, ["internal_group", "account_type"]),
            )
            .await
            .unwrap();
        assert_eq!(
            headings(groups, "internal_group"),
            [
                (Value::str("asset"), Value::Int(2)),
                (Value::str("liability"), Value::Int(1)),
                (Value::str("equity"), Value::Int(1)),
            ]
        );
        let assets = Domain::condition("internal_group", Operator::Eq, "asset").unwrap();
        let types = accounts
            .web_read_group(&mut tx, WebReadGroup::new(assets, ["account_type"]))
            .await
            .unwrap();
        assert_eq!(
            headings(types, "account_type"),
            [
                (Value::str("asset_cash"), Value::Int(1)),
                (Value::str("asset_current"), Value::Int(1)),
            ]
        );
        tx.rollback().await.unwrap();
    });
}
