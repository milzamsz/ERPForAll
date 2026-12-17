// SPDX-License-Identifier: MIT OR Apache-2.0
//! `account` and `stock` on a served node: the real `erp` binary
//! offers them on the Addons page, installs each through the route the page calls
//! (`/erp/module/install`) with its dependencies and default data, publishes the runtime grants,
//! carries them through an upgrade of `base`, and a second node of the database sees them.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    dead_code,
    reason = "integration fixture assertions and shared helpers"
)]
#[path = "support/actions_open.rs"]
mod actions_open;
#[path = "support/install_defaults.rs"]
mod install_defaults;
#[path = "support/native_http.rs"]
mod native_http;

use std::collections::BTreeSet;
use std::fs;

use actions_open::assert_actions_open;
use native_http::*;

/// The linked addons this slice adds to the served binary.
const ADDED: [&str; 4] = ["analytic", "account", "barcodes_gs1_nomenclature", "stock"];

fn installed(catalogue: &serde_json::Value) -> BTreeSet<String> {
    catalogue["addons"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|addon| addon["state"] == "installed")
        .map(|addon| addon["name"].as_str().unwrap().to_owned())
        .collect()
}

/// A lifecycle call the Addons page makes; a whole application can take longer than the
/// fixture's ordinary 30 s reply wait on a loaded build host.
fn lifecycle(fixture: &NativeFixture, path: &str, body: &str) -> Reply {
    request_within(
        fixture.port,
        "POST",
        path,
        &[
            ("cookie", &fixture.cookies),
            ("content-type", "application/json"),
            ("sec-fetch-site", "same-origin"),
        ],
        body,
        std::time::Duration::from_secs(600),
    )
}

fn install(fixture: &NativeFixture, name: &str) -> Vec<String> {
    let before = installed(&catalogue(fixture.port, &fixture.cookies));
    let reply = lifecycle(
        fixture,
        "/erp/module/install",
        &format!(r#"{{"modules":["{name}"]}}"#),
    );
    assert_eq!(reply.status, 200, "install {name}: {}", reply.body);
    let after = installed(&catalogue(fixture.port, &fixture.cookies));
    assert!(before.is_subset(&after), "an install removed an addon");
    after.difference(&before).cloned().collect()
}

async fn check_defaults(fixture: &NativeFixture, checks: &[(&str, &[&str])]) {
    for (sql, expected) in checks {
        let rows: Vec<String> = fixture
            .client
            .query(*sql, &[])
            .await
            .unwrap()
            .iter()
            .map(|row| row.get(0))
            .collect();
        assert_eq!(rows, *expected, "{sql}");
    }
}

/// Optional screens must first refuse access when disabled, then open through
/// the real Settings/company APIs. Never waive a 403 in assert_actions_open.
async fn enable_optional_features(fixture: &NativeFixture) {
    for (module, name) in [
        ("account", "action_account_asset"),
        ("account", "action_account_cash_rounding"),
        ("stock", "action_stock_lot"),
    ] {
        let action: i64 = fixture
            .client
            .query_one(
                "SELECT res_id::int8 FROM ir_model_data WHERE model='ir.actions.act_window' AND module=$1 AND name=$2",
                &[&module, &name],
            )
            .await
            .unwrap()
            .get(0);
        let body =
            serde_json::json!({"ids": [action], "wire_major": 1, "options": {"mobile": false}});
        let reply = json_post(
            fixture.port,
            &fixture.cookies,
            "/erp/json/2/ir.actions.act_window/erp_load_web_action_views",
            &body.to_string(),
        );
        assert_eq!(reply.status, 403, "{module}.{name}: {}", reply.body);
        assert!(
            reply.body.contains("This feature is disabled in Settings."),
            "{module}.{name}: {}",
            reply.body
        );
    }
    for key in [
        "account.group_cost_center_controlling",
        "account.group_asset_cip",
        "account.group_budget_avc",
        "account.group_group_consolidation",
        "stock.group_stock_multi_locations",
        "stock.group_stock_adv_location",
        "stock.group_stock_production_lot",
        "stock.group_stock_tracking_lot",
        "stock.group_stock_picking_batch",
    ] {
        let reply = json_post(
            fixture.port,
            &fixture.cookies,
            "/erp/json/2/ir.config.setting/erp_toggle_group",
            &serde_json::json!({"key": key, "enabled": true}).to_string(),
        );
        assert_eq!(reply.status, 200, "enable {key}: {}", reply.body);
    }
    let company: i64 = fixture
        .client
        .query_one(
            "SELECT res_id::int8 FROM ir_model_data WHERE module='base' AND name='main_company'",
            &[],
        )
        .await
        .unwrap()
        .get(0);
    let reply = json_post(
        fixture.port,
        &fixture.cookies,
        "/erp/json/2/res.company/write",
        &serde_json::json!({"ids": [company], "vals": {"account_cash_rounding_enabled": true}})
            .to_string(),
    );
    assert_eq!(reply.status, 200, "enable cash rounding: {}", reply.body);
}

fn count(port: u16, cookies: &str, model: &str) -> serde_json::Value {
    let reply = json_post(
        port,
        cookies,
        &format!("/erp/json/2/{model}/search_count"),
        r#"{"domain":[]}"#,
    );
    assert_eq!(reply.status, 200, "{model}: {}", reply.body);
    serde_json::from_str(&reply.body).unwrap()
}

/// Every crate under `addons/` is either linked into the `erp` binary or listed as not linked
/// with its reason, never both, and the linked descriptors are the linked names in order: a new
/// addon crate cannot be left out of the served binary silently.
#[test]
fn every_addon_crate_is_linked_or_excluded_with_a_reason() {
    use erp_cli::native_addons::{DESCRIPTORS, LINKED, NOT_LINKED};
    let names: Vec<&str> = DESCRIPTORS.iter().map(|addon| addon.name).collect();
    assert_eq!(names, LINKED);
    let addons = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../addons");
    let mut crates = BTreeSet::new();
    for entry in fs::read_dir(&addons).unwrap() {
        let path = entry.unwrap().path();
        if path.join("Cargo.toml").is_file() && path.join("manifest.toml").is_file() {
            crates.insert(path.file_name().unwrap().to_str().unwrap().to_owned());
        }
    }
    let linked: BTreeSet<String> = LINKED.iter().map(|n| (*n).to_owned()).collect();
    let excluded: BTreeSet<String> = NOT_LINKED.iter().map(|(n, _)| (*n).to_owned()).collect();
    assert_eq!(linked.len(), LINKED.len(), "a name is linked twice");
    assert_eq!(excluded.len(), NOT_LINKED.len(), "a name is excluded twice");
    assert!(
        linked.is_disjoint(&excluded),
        "linked and excluded: {:?}",
        linked.intersection(&excluded)
    );
    let listed: BTreeSet<String> = linked.union(&excluded).cloned().collect();
    assert_eq!(
        crates, listed,
        "addons/ crates versus the linked and excluded lists"
    );
    for (name, reason) in NOT_LINKED {
        assert!(!reason.trim().is_empty(), "{name} has no reason");
    }
}

/// A healthy listener belonging to a different fixture must never receive the admin login.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn foreign_fixture_listener_is_refused_before_login() {
    let neighbor = NativeFixture::start().await;
    let accepted = fixture_login_page(neighbor.port, "different_fixture_database").is_ok();
    let still_ready = request(neighbor.port, "GET", "/erp/health/ready", &[], "").status;
    neighbor.cleanup().await;
    assert!(!accepted, "foreign fixture login page was accepted");
    assert_eq!(still_ready, 200);
}

/// The served node offers the linked accounting and inventory addons, refuses the declared-only
/// bridges with that reason, and installs `account` then `stock` with their dependencies.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn served_node_offers_and_installs_account_and_stock() {
    let fixture = NativeFixture::start().await;
    let port = fixture.port;
    let cookies = fixture.cookies.clone();

    // A database made without these addons starts on this binary and installs none of them.
    let start = catalogue(port, &cookies);
    for name in ADDED {
        assert_eq!(
            state_of(&start, name).as_deref(),
            Some("uninstalled"),
            "{name} is offered"
        );
    }
    let log = fs::read_to_string(&fixture.stderr_path).unwrap();
    for name in ADDED {
        assert!(
            !log.contains(&format!("addon catalogue: {name} is not offered")),
            "{name} is refused: {log}"
        );
    }
    assert_eq!(
        state_of(&start, "sale_stock").as_deref(),
        Some("uninstalled"),
        "the Sales delivery bridge is offered for explicit installation"
    );
    assert_eq!(
        state_of(&start, "stock_sms").as_deref(),
        Some("uninstalled"),
        "stock_sms is now offered for explicit installation"
    );
    assert!(!log.contains("no Rust sources"), "{log}");
    // A folder with a crate this binary does not link says so (the fixture's `unlinked_native`).
    assert!(
        log.contains(
            "addon catalogue: unlinked_native is not offered for installation: \
             the folder holds a Rust crate (Cargo.toml or src/) of a native addon that this binary \
             does not link"
        ),
        "{log}"
    );

    let account = install(&fixture, "account");
    let stock = install(&fixture, "stock");
    eprintln!("installing account pulled in {account:?}; stock pulled in {stock:?}");
    assert_eq!(account, ["account", "analytic", "product", "uom"]);
    assert_eq!(
        stock,
        [
            "barcodes",
            "barcodes_gs1_nomenclature",
            "reporting",
            "stock"
        ]
    );
    assert_eq!(install(&fixture, "stock_account"), ["stock_account"]);
    check_defaults(&fixture, install_defaults::ACCOUNT).await;
    check_defaults(&fixture, install_defaults::STOCK).await;
    check_defaults(&fixture, install_defaults::STOCK_SINGLE_LOCATION).await;
    // purchase on top of account: its order screens, line sub-views and settings page open too
    assert_eq!(install(&fixture, "purchase"), ["purchase"]);
    enable_optional_features(&fixture).await;
    check_defaults(&fixture, install_defaults::STOCK_MULTI_LOCATION).await;
    assert_actions_open(&fixture, &["account", "stock", "purchase"]).await;
    // mail on top brings the bridges that give entries, orders and transfers their chatter; every
    // screen still opens with the chatter in its form
    assert_eq!(
        install(&fixture, "mail"),
        [
            "account_mail",
            "mail",
            "product_mail",
            "purchase_mail",
            "stock_mail"
        ]
    );
    assert_actions_open(&fixture, &["account", "stock", "purchase"]).await;

    // The request role reads the new tables: through the ORM as the administrator (an
    // accounting manager by `base.group_system`), and by the published table grants.
    assert_eq!(count(port, &cookies, "account.account.tag"), 3);
    for table in ["account_account_tag", "stock_location", "stock_route"] {
        let granted: bool = fixture
            .client
            .query_one(
                "SELECT has_table_privilege($1, $2, 'SELECT')",
                &[&fixture.role, &table],
            )
            .await
            .unwrap()
            .get(0);
        assert!(granted, "the request role reads {table}");
    }

    // An upgrade of base carries both applications.
    let upgraded = lifecycle(&fixture, "/erp/module/upgrade", r#"{"modules":["base"]}"#);
    assert_eq!(upgraded.status, 200, "upgrade base: {}", upgraded.body);
    let after = catalogue(port, &cookies);
    assert_eq!(
        state_of(&after, "sale_stock").as_deref(),
        Some("uninstalled"),
        "installing Accounting and Inventory and upgrading Base leaves Sales delivery uninstalled"
    );
    for name in ADDED {
        assert_eq!(
            state_of(&after, name).as_deref(),
            Some("installed"),
            "{name}"
        );
    }
    check_defaults(&fixture, install_defaults::ACCOUNT).await;
    check_defaults(&fixture, install_defaults::STOCK).await;
    // Upgrading Base must preserve the enabled location setting and its active operation type.
    check_defaults(&fixture, install_defaults::STOCK_MULTI_LOCATION).await;
    assert_actions_open(&fixture, &["account"]).await;

    // The value's analytic items use a different list from a journal item's dimensions.
    let reply = json_post(
        port,
        &cookies,
        "/erp/json/2/account.analytic.line.dimension/get_views",
        r#"{"views":[[null,"list"],[null,"form"]],"wire_major":1,"context":{"list_view_ref":"account.view_analytic_value_items_list"}}"#,
    );
    assert_eq!(reply.status, 200, "analytic item subviews: {}", reply.body);
    let views: serde_json::Value = serde_json::from_str(&reply.body).unwrap();
    let columns: Vec<_> = views["views"][0]["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|node| node["field"]["name"].as_str())
        .collect();
    assert_eq!(columns, ["line_id", "plan_id"]);

    // A second node of the database sees them.
    let peer = fixture.peer();
    let seen = catalogue(peer.port, &cookies);
    for name in ADDED {
        assert_eq!(
            state_of(&seen, name).as_deref(),
            Some("installed"),
            "peer: {name}"
        );
    }
    assert_eq!(count(peer.port, &cookies, "account.account.tag"), 3);
    drop(peer);
    fixture.cleanup().await;
}

/// Data an administrator creates through the JSON-2 API on a served node whose request role may
/// not create objects in the schema, as on a deployment: an operation type made with a prefix gets
/// gapless numbering and its transfer a number, while the types made by the install keep their
/// standard sequences. Administrators can configure numbering without DDL. An account is
/// found by its code; a condition on a field that cannot be searched names it in plain words.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn served_demo_data_under_a_request_role_without_schema_rights() {
    let fixture = NativeFixture::start().await;
    let (port, cookies) = (fixture.port, fixture.cookies.clone());
    let can_create: bool = fixture
        .client
        .query_one(
            "SELECT has_schema_privilege($1, current_schema(), 'CREATE')",
            &[&fixture.role],
        )
        .await
        .unwrap()
        .get(0);
    assert!(
        !can_create,
        "the request role must not create objects, or this test proves nothing"
    );
    install(&fixture, "account");
    install(&fixture, "stock");
    let post =
        |path: &str, body: serde_json::Value| json_post(port, &cookies, path, &body.to_string());
    let ok = |reply: Reply, what: &str| -> serde_json::Value {
        assert_eq!(reply.status, 200, "{what}: {}", reply.body);
        serde_json::from_str(&reply.body).unwrap()
    };

    // an operation type with a prefix, and a transfer of it
    let warehouse: i64 = fixture
        .client
        .query_one("SELECT min(id)::int8 FROM stock_warehouse", &[])
        .await
        .unwrap()
        .get(0);
    let created = ok(
        post(
            "/erp/json/2/stock.picking.type/create",
            serde_json::json!({"vals_list":[{"name":"Demo receipts","code":"incoming",
                "sequence_code":"DEMO/IN/","warehouse_id":warehouse}]}),
        ),
        "operation type create",
    );
    let kind = created[0].as_i64().unwrap();
    let numbering: (String, String) = {
        let row = fixture
            .client
            .query_one(
                "SELECT s.implementation, s.wait_mode FROM stock_picking_type t \
                 JOIN ir_sequence s ON s.id = t.sequence_id WHERE t.id = $1",
                &[&kind],
            )
            .await
            .unwrap();
        (row.get(0), row.get(1))
    };
    assert_eq!(numbering, ("no_gap".to_owned(), "lock_timeout".to_owned()));
    let installed: Vec<String> = fixture
        .client
        .query(
            "SELECT DISTINCT s.implementation FROM stock_picking_type t \
             JOIN ir_sequence s ON s.id = t.sequence_id WHERE t.id <> $1",
            &[&kind],
        )
        .await
        .unwrap()
        .iter()
        .map(|row| row.get(0))
        .collect();
    assert_eq!(installed, ["standard"], "the install's numbering is kept");
    let picking = ok(
        post(
            "/erp/json/2/stock.picking/create",
            serde_json::json!({"vals_list":[{"picking_type_id":kind}]}),
        ),
        "transfer create",
    )[0]
    .as_i64()
    .unwrap();
    let name: String = fixture
        .client
        .query_one("SELECT name FROM stock_picking WHERE id = $1", &[&picking])
        .await
        .unwrap()
        .get(0);
    assert_eq!(name, "DEMO/IN/00001");

    // A Settings administrator configures numbering without granting the server DDL.
    let installed_series: i64 = fixture
        .client
        .query_one(
            "SELECT min(sequence_id)::int8 FROM stock_picking_type WHERE id <> $1",
            &[&kind],
        )
        .await
        .unwrap()
        .get(0);
    let spec = serde_json::json!({"implementation": {}, "preview": {}, "number_next": {}});
    let before = ok(
        post(
            "/erp/json/2/ir.sequence/web_read",
            serde_json::json!({"ids":[installed_series],"specification":spec}),
        ),
        "preview installed series",
    );
    assert_eq!(before[0]["implementation"], "standard");
    assert!(before[0]["preview"].is_string());
    let converted = ok(
        post(
            "/erp/json/2/ir.sequence/web_save",
            serde_json::json!({"ids":[installed_series],"vals":{"implementation":"no_gap"},
                "specification":spec}),
        ),
        "convert installed series without DDL",
    );
    assert_eq!(converted[0]["implementation"], "no_gap");
    assert_eq!(converted[0]["preview"], before[0]["preview"]);
    let refused = post(
        "/erp/json/2/ir.sequence/create",
        serde_json::json!({"vals_list":[{"name":"By hand","implementation":"standard"}]}),
    );
    assert_eq!(refused.status, 422, "{}", refused.body);
    assert!(refused.body.contains("No gap"));
    let configured = ok(
        post(
            "/erp/json/2/ir.sequence/create",
            serde_json::json!({"vals_list":[{
                "name":"By hand","code":"example.order","prefix":"EX/","padding":4
            }]}),
        ),
        "create sequence",
    )[0]
    .as_i64()
    .unwrap();
    ok(
        post(
            "/erp/json/2/ir.sequence/write",
            serde_json::json!({"ids":[configured],"vals":{"number_increment":2,"number_next":42}}),
        ),
        "configure sequence",
    );
    let preview = ok(
        post(
            "/erp/json/2/ir.sequence/read",
            serde_json::json!({"ids":[configured],"fields":["preview","implementation"]}),
        ),
        "read preview",
    );
    assert_eq!(preview[0]["preview"], "EX/0042");
    assert_eq!(preview[0]["implementation"], "no_gap");
    let draft = ok(
        post(
            "/erp/json/2/ir.sequence/onchange",
            serde_json::json!({"ids":[configured],
                "values":{"prefix":"NEW/","suffix":"-A","padding":4,"number_next":42,
                    "implementation":"no_gap","preview":"EX/0042"},
                "field_names":["prefix","suffix"],
                "fields_spec":{"prefix":{},"suffix":{},"padding":{},"number_next":{},
                    "implementation":{},"preview":{}}}),
        ),
        "preview an unsaved format",
    );
    assert_eq!(draft["value"]["preview"], "NEW/0042-A");
    let refused = post(
        "/erp/json/2/ir.sequence/unlink",
        serde_json::json!({"ids":[configured]}),
    );
    assert_eq!(refused.status, 403, "{}", refused.body);

    // an account by its code: a condition and a many2one search
    let account = ok(
        post(
            "/erp/json/2/account.account/create",
            serde_json::json!({"vals_list":[{"name":"Demo bank","code":"111201",
                "account_type":"asset_current"}]}),
        ),
        "account create",
    )[0]
    .as_i64()
    .unwrap();
    for domain in [
        serde_json::json!([["code", "in", ["111201"]]]),
        serde_json::json!([["code", "=", "111201"]]),
        serde_json::json!([["code", "=like", "1112%"]]),
    ] {
        let found = ok(
            post(
                "/erp/json/2/account.account/search_read",
                serde_json::json!({"domain":domain,"fields":["code"]}),
            ),
            "account search",
        );
        let ids: Vec<i64> = found
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r["id"].as_i64().unwrap())
            .collect();
        assert!(ids.contains(&account), "{domain}: {found}");
        assert!(
            found
                .as_array()
                .unwrap()
                .iter()
                .all(|r| r["code"].as_str().unwrap().starts_with("1112")),
            "{domain}: {found}"
        );
    }
    let named = ok(
        post(
            "/erp/json/2/account.account/name_search",
            serde_json::json!({"name":"111201"}),
        ),
        "account name search",
    );
    let pairs = named.as_array().unwrap();
    assert!(
        pairs.iter().any(|pair| pair[0].as_i64() == Some(account)),
        "{named}"
    );

    // a field that cannot be searched is named, without the condition's internal form
    let refused = post(
        "/erp/json/2/res.company/search_read",
        serde_json::json!({"domain":[["root_id","in",[1]]],"fields":["name"]}),
    );
    assert_eq!(refused.status, 422, "{}", refused.body);
    assert!(
        refused
            .body
            .contains("the field root_id of res.company: this field cannot be searched"),
        "{}",
        refused.body
    );
    assert!(!refused.body.contains("OrderedSet"), "{}", refused.body);
    fixture.cleanup().await;
}
