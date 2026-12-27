// SPDX-License-Identifier: MIT OR Apache-2.0
//! Finance access as it renders in a real browser: the access-denied page for a foreign-company
//! document, the actions a role sees on its own document, the invoice print download, and the export
//! action, all with the same users and books as `account_controls_served.rs`.
//!
//! The data is built as in the served test (the administrator, two companies, the generic chart, one
//! posted invoice and one draft per company, one user per role class), with the matrix mirrored here
//! because the served test's helpers are private to its file. The browser is driven by
//! `web/scripts/browser-account-controls.mjs`, which reads the page and the download; no request is
//! made by the test itself.
//!
//! Ignored by default: it needs the web toolchain, a compiled client and Chromium (`CHROME_BIN`).
//! Run it on a build host:
//!
//! ```text
//! cargo build --locked -p erp-ui-compiler-cli --bin erp-ui-compile
//! cargo test --locked -p erp-cli --test account_controls_browser -- --ignored --nocapture
//! ```
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::too_many_lines,
    dead_code,
    reason = "integration fixture assertions and shared helpers"
)]
#[path = "support/native_http.rs"]
mod native_http;

use native_http::*;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::Duration;

const MARK_A: &str = "CTL-REF-OF-COMPANY-A-5521";
const MARK_B: &str = "CTL-REF-OF-COMPANY-B-7731";

fn call(port: u16, cookies: &str, model: &str, method: &str, body: Value) -> Reply {
    json_post(
        port,
        cookies,
        &format!("/erp/json/2/{model}/{method}"),
        &body.to_string(),
    )
}

fn within(mut body: Value, companies: &[i64]) -> Value {
    body["context"] = json!({"allowed_company_ids": companies});
    body
}

fn ok(reply: &Reply, what: &str) -> Value {
    assert_eq!(reply.status, 200, "{what}: {}", reply.body);
    serde_json::from_str(&reply.body).unwrap()
}

fn setup(
    port: u16,
    admin: &str,
    companies: &[i64],
    model: &str,
    method: &str,
    body: Value,
) -> Value {
    ok(
        &call(port, admin, model, method, within(body, companies)),
        &format!("setup {model}.{method}"),
    )
}

fn group(groups: &[(String, i64)], name: &str) -> i64 {
    groups
        .iter()
        .find(|(xmlid, _)| xmlid == name)
        .unwrap_or_else(|| panic!("group {name}"))
        .1
}

fn login(port: u16, db: &str, user: &str, password: &str) -> String {
    let page = request(port, "GET", "/erp/login", &[], "");
    assert_eq!(page.status, 200);
    let prefs = cookie(&page, "prefs");
    let csrf = embedded(&page, "erp-login")["csrf"]
        .as_str()
        .unwrap()
        .to_owned();
    let form = [
        ("db", db),
        ("login", user),
        ("password", password),
        ("csrf_token", csrf.as_str()),
    ]
    .into_iter()
    .map(|(name, value)| format!("{name}={}", encoded(value.as_bytes())))
    .collect::<Vec<_>>()
    .join("&");
    let logged = request(
        port,
        "POST",
        "/erp/login",
        &[
            ("cookie", &prefs),
            ("content-type", "application/x-www-form-urlencoded"),
        ],
        &form,
    );
    assert_eq!(logged.status, 303, "{user} signs in: {}", logged.body);
    format!("{prefs}; {}", cookie(&logged, "session_id"))
}

/// Create one user of `company` with the named groups and the internal-user group, then sign it in.
fn session(
    fixture: &NativeFixture,
    groups: &[(String, i64)],
    user: &str,
    company: i64,
    extra: &[&str],
) -> String {
    let password = erp_testkit::fixtures::password();
    let mut group_ids: Vec<i64> = extra.iter().map(|name| group(groups, name)).collect();
    group_ids.push(group(groups, "base.group_user"));
    let created = call(
        fixture.port,
        &fixture.cookies,
        "res.users",
        "create",
        within(
            json!({"vals_list": [{
                "name": user, "login": user, "password": password,
                "company_id": company, "company_ids": [[6, 0, [company]]],
                "group_ids": [[6, 0, group_ids]]
            }]}),
            &[company],
        ),
    );
    ok(&created, &format!("create {user}"));
    login(fixture.port, fixture.db.name(), user, &password)
}

/// The rendered-page fixture: two companies and their posted invoices, the sessions the checks use.
struct Books {
    a: i64,
    b: i64,
    a_inv: i64,
    a_draft: i64,
    who: BTreeMap<&'static str, String>,
}

impl Books {
    fn who(&self, key: &str) -> &str {
        self.who
            .get(key)
            .unwrap_or_else(|| panic!("no session {key}"))
    }
}

async fn books(fixture: &NativeFixture) -> Books {
    let port = fixture.port;
    let admin = fixture.cookies.clone();
    let installed = request_within(
        port,
        "POST",
        "/erp/module/install",
        &[
            ("cookie", &admin),
            ("content-type", "application/json"),
            ("sec-fetch-site", "same-origin"),
        ],
        r#"{"modules":["account","sale","purchase","stock","point_of_sale"]}"#,
        Duration::from_secs(600),
    );
    assert_eq!(installed.status, 200, "install: {}", installed.body);
    let groups: Vec<(String, i64)> = fixture
        .client
        .query(
            "SELECT module || '.' || name, res_id::int8 FROM ir_model_data \
              WHERE model = 'res.groups' AND module IN \
              ('account', 'base', 'sales_team', 'purchase', 'stock', 'point_of_sale')",
            &[],
        )
        .await
        .unwrap()
        .iter()
        .map(|row| (row.get(0), row.get(1)))
        .collect();
    let (admin_id, a): (i64, i64) = {
        let row = fixture
            .client
            .query_one(
                "SELECT id, company_id::int8 FROM res_users WHERE login = 'fixture-admin'",
                &[],
            )
            .await
            .unwrap();
        (row.get(0), row.get(1))
    };
    let b = setup(
        port,
        &admin,
        &[a],
        "res.company",
        "create",
        json!({"vals_list": [{"name": "Controls Company B"}]}),
    )[0]
    .as_i64()
    .unwrap();
    setup(
        port,
        &admin,
        &[a],
        "res.users",
        "write",
        json!({"ids": [admin_id], "vals": {"company_ids": [[6, 0, [a, b]]]}}),
    );
    let both = [a, b];
    for company in both {
        setup(
            port,
            &admin,
            &[company],
            "res.company",
            "write",
            json!({"ids": [company], "vals": {"chart_template_selection": "generic_coa"}}),
        );
        setup(
            port,
            &admin,
            &[company],
            "res.company",
            "action_activate_chart_template",
            json!({"ids": [company]}),
        );
    }
    for company in both {
        let income = ok(
            &setup_search(port, &admin, company),
            "income account of the chart",
        )[0]["id"]
            .as_i64()
            .unwrap();
        for (code, kind) in [("INV", "sale"), ("MISC", "general")] {
            setup(
                port,
                &admin,
                &[company],
                "account.journal",
                "create",
                json!({"vals_list": [{
                    "name": format!("{code} {company}"), "code": code, "type": kind,
                    "company_id": company, "default_account_id": income
                }]}),
            );
        }
    }
    let customer = |name: &str| {
        setup(
            port,
            &admin,
            &both,
            "res.partner",
            "create",
            json!({"vals_list": [{"name": name}]}),
        )[0]
        .as_i64()
        .unwrap()
    };
    let customer_a = customer("Controls Customer A");
    let customer_b = customer("Controls Customer B");
    let invoice = |company: i64, partner: i64, mark: &str, amount: &str| {
        let id = setup(
            port,
            &admin,
            &[company],
            "account.move",
            "create",
            json!({"vals_list": [{
                "move_type": "out_invoice", "partner_id": partner, "company_id": company,
                "invoice_date": "2024-01-10", "date": "2024-01-10", "ref": mark,
                "invoice_line_ids": [[0, 0, {"name": "Service", "quantity": 1, "price_unit": amount}]]
            }]}),
        )[0]
        .as_i64()
        .unwrap();
        setup(
            port,
            &admin,
            &[company],
            "account.move",
            "action_post",
            json!({"ids": [id]}),
        );
        id
    };
    let a_inv = invoice(a, customer_a, MARK_A, "1000");
    // Company B's invoice exists so that the admin-b list has a foreign document to hide.
    let _b_inv = invoice(b, customer_b, MARK_B, "700");
    let a_draft = setup(
        port,
        &admin,
        &[a],
        "account.move",
        "create",
        json!({"vals_list": [{
            "move_type": "out_invoice", "partner_id": customer_a, "company_id": a,
            "invoice_date": "2024-01-20", "date": "2024-01-20", "ref": format!("{MARK_A}-DRAFT"),
            "invoice_line_ids": [[0, 0, {"name": "Service", "quantity": 1, "price_unit": "110"}]]
        }]}),
    )[0]
    .as_i64()
    .unwrap();

    // (key, company, groups): the roles of the matrix that the browser checks use, in both companies.
    let specs: [(&str, i64, &[&str]); 7] = [
        ("sales", a, &["sales_team.group_sale_salesman"]),
        ("readonly", a, &["account.group_account_readonly"]),
        ("accountant", a, &["account.group_account_user"]),
        ("manager", a, &["account.group_account_manager"]),
        (
            "exporter",
            a,
            &["account.group_account_user", "base.group_allow_export"],
        ),
        ("db-accountant", b, &["account.group_account_user"]),
        ("db-sales", b, &["sales_team.group_sale_salesman"]),
    ];
    let mut who = BTreeMap::new();
    for (key, company, extra) in specs {
        let user = format!("ctl-{key}");
        who.insert(key, session(fixture, &groups, &user, company, extra));
    }
    who.insert("multi-admin", admin.clone());
    Books {
        a,
        b,
        a_inv,
        a_draft,
        who,
    }
}

/// The compiled client for `web` and `account`, as the browser checks load it.
fn build_assets(root: &Path, compiler: &Path) -> tempfile::TempDir {
    let assets = tempfile::tempdir().unwrap();
    let built = Command::new("bash")
        .current_dir(root)
        .args([
            "-c",
            "set -euo pipefail; scripts/web-toolchain.sh check; eval \"$(scripts/web-toolchain.sh env)\"; exec node \"$1\" --addons web,account",
            "account-controls-assets",
        ])
        .arg(root.join("web/scripts/build-human-ui.mjs"))
        .env("ERP_UI_COMPILER", compiler)
        .env("ERP_UI_OUTPUT_DIR", assets.path())
        .status()
        .unwrap();
    assert!(built.success(), "client asset compilation failed");
    assets
}

fn setup_search(port: u16, admin: &str, company: i64) -> Reply {
    call(
        port,
        admin,
        "account.account",
        "search_read",
        within(
            json!({"domain": [["code", "=", "400000"]], "fields": ["id"]}),
            &[company],
        ),
    )
}

/// Run `web/scripts/browser-account-controls.mjs` with the checks on standard input. Panics on failure.
fn run_browser(root: &Path, origin: &str, checks: Value) -> Value {
    let toolchain = "set -eu; eval \"$(scripts/web-toolchain.sh env)\"; ";
    let mut child = Command::new("bash")
        .current_dir(root)
        .args([
            "-c",
            &format!("{toolchain}exec node web/scripts/browser-account-controls.mjs"),
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let input = json!({"origin": origin, "checks": checks}).to_string();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(input.as_bytes())
        .unwrap();
    let output = child.wait_with_output().unwrap();
    let report: Value = serde_json::from_slice(&output.stdout).unwrap_or_else(|error| {
        panic!(
            "browser report: {error}: {}",
            String::from_utf8_lossy(&output.stdout)
        )
    });
    assert!(
        output.status.success(),
        "browser checks failed: {}",
        serde_json::to_string_pretty(&report).unwrap()
    );
    report
}

#[ignore = "requires the web toolchain, a compiled client and Chromium (CHROME_BIN)"]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn finance_pages_render_the_access_each_role_has() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .unwrap();
    let compiler = Path::new(env!("CARGO_BIN_EXE_erp")).with_file_name("erp-ui-compile");
    let assets = build_assets(root, &compiler);
    let fixture = NativeFixture::start_with_assets(|_| {}, Some(assets.path())).await;
    let w = books(&fixture).await;
    let origin = format!("http://127.0.0.1:{}", fixture.port);
    // The action and its form view, by the ids the installed database holds.
    let action: i64 = fixture
        .client
        .query_one(
            "SELECT res_id::int8 FROM ir_model_data WHERE module = 'account' AND name = 'action_move_out_invoice_type'",
            &[],
        )
        .await
        .unwrap()
        .get(0);
    let invoice = |id: i64| format!("/erp/action-{action}?id={id}&view_type=form");
    let list = format!("/erp/action-{action}");

    let report = run_browser(
        root,
        &origin,
        json!([
            {
                "name": "sales_opens_company_a_invoice_is_refused",
                "cookies": w.who("sales"),
                "path": invoice(w.a_inv),
                "denied": "This screen is not open to your account.",
                "forbidden": [MARK_A, "Controls Customer A"]
            },
            {
                "name": "db_accountant_opens_company_a_invoice_is_refused",
                "cookies": w.who("db-accountant"),
                "path": invoice(w.a_inv),
                "denied": "The record belongs to a company outside your allowed companies.",
                "forbidden": [MARK_A, "Controls Customer A"]
            },
            {
                "name": "accountant_own_draft_shows_confirm_and_actions",
                "issue": "#64",
                "cookies": w.who("accountant"),
                "path": invoice(w.a_draft),
                "open": true,
                "menus": ["Actions"],
                "shows": ["Confirm", "Actions"],
                "hides": []
            },
            {
                "name": "accountant_own_invoice_shows_print_and_downloads_pdf",
                "issue": "#64",
                "cookies": w.who("accountant"),
                "path": invoice(w.a_inv),
                "open": true,
                "menus": ["Print"],
                "shows": ["Print"],
                "download": {"report": "Invoice"}
            },
            {
                "name": "sales_print_of_company_a_invoice_downloads_nothing",
                "cookies": w.who("sales"),
                "path": invoice(w.a_inv),
                "denied": "This screen is not open to your account.",
                "forbidden": [MARK_A, "Controls Customer A"],
                "noDownload": {"report": "Invoice"}
            },
            {
                "name": "readonly_list_hides_export",
                "cookies": w.who("readonly"),
                "path": list.clone(),
                "open": true,
                "list": true,
                "menus": ["Actions"],
                "hides": ["Export"]
            },
            {
                "name": "exporter_list_shows_export",
                "cookies": w.who("exporter"),
                "path": list.clone(),
                "open": true,
                "list": true,
                "menus": ["Actions"],
                "shows": ["Export"]
            },
            {
                "name": "multi_admin_list_active_in_a_has_no_company_b_invoice",
                "cookies": w.who("multi-admin"),
                "path": format!("{list}/list?cids={}", w.a),
                "open": true,
                "present": ["Controls Customer A"],
                "forbidden": [MARK_B, "Controls Customer B"]
            },
            {
                "name": "multi_admin_list_active_in_b_has_no_company_a_invoice",
                "cookies": w.who("multi-admin"),
                "path": format!("{list}/list?cids={}", w.b),
                "open": true,
                "present": ["Controls Customer B"],
                "forbidden": [MARK_A, "Controls Customer A"]
            }
        ]),
    );
    assert!(
        report["results"]
            .as_array()
            .unwrap()
            .iter()
            .all(|r| r["status"] == "passed"),
        "{report}"
    );
    fixture.cleanup().await;
}
