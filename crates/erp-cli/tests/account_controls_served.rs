// SPDX-License-Identifier: MIT OR Apache-2.0
//! Finance access through a served node: a real `erp server` process. Every user signs in through
//! the `/erp/login` form and every request carries that browser session (cookie, same origin).
//!
//! The role matrix, the two companies and the expectations mirror `account_controls_access.rs`
//! (PR #17, the in-process RPC matrix). That file keeps its own fixture (`TemplateDb` and
//! `RpcService`), which the native fixture cannot share, so the matrix data is repeated here on
//! purpose. A change to one matrix has to be made to the other.
//!
//! The books are built over JSON-2 as the administrator, each call bounded by the company it works
//! in. Each company activates the `generic_coa` chart, then invoices are posted. Covered:
//!
//! - document read, search, write, post, reversal, delete and export of a company's moves, per role
//!   class, in both directions, each refusal as its exact HTTP status and error kind, with the
//!   documents unchanged afterwards;
//! - the own company's roles inside their company: what they read, write, post and export;
//! - an invoice's attachment: `GET /erp/content/<id>` serves its own accountant, answers `404` to
//!   every other reader (the owner's `200` shows the attachment exists, so the `404` is not
//!   vacuous), and a refused attachment leaves nothing stored;
//! - the invoice print (`GET /erp/report/pdf|html/account.report_invoice/<id>`);
//! - the multi-company administrator, bounded by the active companies of each request.
//!
//! Refusal kinds: an access error is `403` with `erp.exceptions.AccessError`; a user error is `422`
//! with `erp.exceptions.UserError`.
//!
//! No browser is driven: these are the native HTTP session checks. The `*_browser.rs` tests need
//! Chromium and are ignored by default; these run with the default test set.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::too_many_lines,
    reason = "integration fixture assertions"
)]
#[path = "support/native_http.rs"]
mod native_http;

use native_http::*;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::time::Duration;

const ACCESS: &str = "erp.exceptions.AccessError";
const USER: &str = "erp.exceptions.UserError";
/// Text that appears only on the documents of one company; no reply to the other may contain it.
const MARK_A: &str = "CTL-REF-OF-COMPANY-A-5521";
const MARK_B: &str = "CTL-REF-OF-COMPANY-B-7731";
/// A fixture password for the test's own users; no real credential.
const PASSWORD: &str = "controls fixture password";
/// The attachment's content, "hello world", in base64 as `thread_attach` takes it.
const HELLO_B64: &str = "aGVsbG8gd29ybGQ=";
const HELLO: &str = "hello world";

fn call(port: u16, cookies: &str, model: &str, method: &str, body: Value) -> Reply {
    json_post(
        port,
        cookies,
        &format!("/erp/json/2/{model}/{method}"),
        &body.to_string(),
    )
}

/// `body` bounded by the companies a request is active in (`allowed_company_ids`).
fn within(mut body: Value, companies: &[i64]) -> Value {
    body["context"] = json!({"allowed_company_ids": companies});
    body
}

fn ok(reply: &Reply, what: &str) -> Value {
    assert_eq!(reply.status, 200, "{what}: {}", reply.body);
    serde_json::from_str(&reply.body).unwrap()
}

/// The sorted ids of a `search_read` or `read` answer.
fn ids_of(reply: &Reply, what: &str) -> Vec<i64> {
    let mut ids: Vec<i64> = ok(reply, what)
        .as_array()
        .unwrap_or_else(|| panic!("{what}: a list of records"))
        .iter()
        .map(|row| row["id"].as_i64().expect("record id"))
        .collect();
    ids.sort_unstable();
    ids
}

/// An access refusal: `403` and an access error, with nothing of `secret` in the answer.
#[track_caller]
fn refused(reply: &Reply, what: &str, secret: &str) {
    refused_as(reply, what, secret, 403, ACCESS);
}

/// A refusal of the named kind and status, with nothing of `secret` in the answer.
#[track_caller]
fn refused_as(reply: &Reply, what: &str, secret: &str, status: u16, name: &str) {
    assert!(
        !reply.body.contains(secret),
        "{what}: the refusal leaks the other company: {}",
        reply.body
    );
    assert_eq!(reply.status, status, "{what}: {}", reply.body);
    let body: Value = serde_json::from_str(&reply.body).unwrap();
    assert_eq!(body["name"], name, "{what}: {}", reply.body);
}

#[track_caller]
fn succeeded(reply: &Reply, what: &str) {
    assert_eq!(reply.status, 200, "{what}: {}", reply.body);
}

/// Sign in through the login form, as the browser does, and return the session's cookies.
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

fn group(groups: &[(String, i64)], name: &str) -> i64 {
    groups
        .iter()
        .find(|(xmlid, _)| xmlid == name)
        .unwrap_or_else(|| panic!("group {name}"))
        .1
}

/// Create one user of `company` with the named `extra` groups plus the internal-user group, then
/// sign it in. The administrator creates it, bounded by that company.
fn session(
    fixture: &NativeFixture,
    groups: &[(String, i64)],
    user: &str,
    company: i64,
    extra: &[&str],
) -> String {
    let mut group_ids: Vec<i64> = extra.iter().map(|name| group(groups, name)).collect();
    group_ids.push(group(groups, "base.group_user"));
    let created = call(
        fixture.port,
        &fixture.cookies,
        "res.users",
        "create",
        within(
            json!({"vals_list": [{
                "name": user, "login": user, "password": PASSWORD,
                "company_id": company, "company_ids": [[6, 0, [company]]],
                "group_ids": [[6, 0, group_ids]]
            }]}),
            &[company],
        ),
    );
    ok(&created, &format!("create {user}"));
    login(fixture.port, fixture.db.name(), user, PASSWORD)
}

/// The administrator's JSON-2 call, returning the raw reply (for reads whose ids are then used).
fn setup_reply(
    port: u16,
    admin: &str,
    companies: &[i64],
    model: &str,
    method: &str,
    body: Value,
) -> Reply {
    call(port, admin, model, method, within(body, companies))
}

/// The administrator's JSON-2 call, bounded by `companies`.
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

/// The moves and lines of the two companies, the users of every role class, and the setup facts.
struct World {
    port: u16,
    admin: String,
    a: i64,
    b: i64,
    a_inv: i64,
    b_inv: i64,
    a_drafts: Vec<i64>,
    b_draft: i64,
    a_lines: Vec<i64>,
    b_lines: Vec<i64>,
    who: BTreeMap<&'static str, String>,
}

/// The documents of one company, as the other company's roles reach them.
struct Documents<'a> {
    /// Every move of the company.
    moves: &'a [i64],
    /// A posted invoice of the company.
    inv: i64,
    /// A draft of the company.
    draft: i64,
    /// The items of the posted invoice.
    lines: &'a [i64],
    /// Text only this company's documents carry.
    secret: &'static str,
}

impl World {
    fn who(&self, key: &str) -> &str {
        self.who
            .get(key)
            .unwrap_or_else(|| panic!("no session {key}"))
    }

    fn call(&self, cookies: &str, model: &str, method: &str, body: Value) -> Reply {
        call(self.port, cookies, model, method, body)
    }

    /// The administrator's call, bounded by `companies`.
    fn admin(&self, companies: &[i64], model: &str, method: &str, body: Value) -> Reply {
        call(
            self.port,
            &self.admin,
            model,
            method,
            within(body, companies),
        )
    }

    /// A stored field, read by the administrator with both companies active.
    fn stored(&self, model: &str, id: i64, field: &str) -> Value {
        let both = [self.a, self.b];
        ok(
            &self.admin(
                &both,
                model,
                "read",
                json!({"ids": [id], "fields": [field]}),
            ),
            &format!("admin reads {model}.{field}"),
        )[0][field]
            .clone()
    }

    /// The moves of `company`.
    fn moves_of(&self, company: i64) -> Vec<i64> {
        ids_of(
            &self.admin(
                &[self.a, self.b],
                "account.move",
                "search_read",
                json!({"domain": [["company_id", "=", company]], "fields": ["id"]}),
            ),
            "moves of a company",
        )
    }

    /// The state and reference of every move of `company`: what a refusal must leave alone.
    fn snapshot(&self, company: i64) -> Value {
        ok(
            &self.admin(
                &[self.a, self.b],
                "account.move",
                "search_read",
                json!({"domain": [["company_id", "=", company]], "fields": ["state", "ref"], "order": "id"}),
            ),
            "company snapshot",
        )
    }
}

/// The two companies, the chart of each, the invoices and drafts, and the sessions of every role.
async fn world(fixture: &NativeFixture) -> World {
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
    assert_eq!(
        installed.status, 200,
        "install of the retail apps: {}",
        installed.body
    );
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
    // Each company's chart: the accounts the invoices post to. Activation needs an accounting
    // manager, which the administrator is, bounded by the company it activates.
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
    // The sale and miscellaneous journals of each company, as the books of account_controls_access.rs
    // create them: invoices post to the sale journal of their company.
    for company in both {
        // the chart's income account, the default posting account of the sale journal
        let income = ids_of(
            &setup_reply(
                port,
                &admin,
                &[company],
                "account.account",
                "search_read",
                json!({"domain": [["code", "=", "400000"]], "fields": ["id"]}),
            ),
            "income account of the chart",
        )[0];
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
    let draft = |company: i64, partner: i64, mark: &str, amount: &str| {
        setup(
            port,
            &admin,
            &[company],
            "account.move",
            "create",
            json!({"vals_list": [{
                "move_type": "out_invoice", "partner_id": partner, "company_id": company,
                "invoice_date": "2024-01-20", "date": "2024-01-20", "ref": format!("{mark}-DRAFT"),
                "invoice_line_ids": [[0, 0, {"name": "Service", "quantity": 1, "price_unit": amount}]]
            }]}),
        )[0]
        .as_i64()
        .unwrap()
    };
    let a_inv = invoice(a, customer_a, MARK_A, "1000");
    let b_inv = invoice(b, customer_b, MARK_B, "700");
    let mut a_drafts = Vec::new();
    for (n, amount) in ["110", "120", "130", "140", "150"].into_iter().enumerate() {
        a_drafts.push(draft(a, customer_a, &format!("{MARK_A}-{n}"), amount));
    }
    let b_draft = draft(b, customer_b, MARK_B, "210");
    let lines = |invoice: i64| {
        ids_of(
            &call(
                port,
                &admin,
                "account.move.line",
                "search_read",
                within(
                    json!({"domain": [["move_id", "=", invoice]], "fields": ["id"]}),
                    &both,
                ),
            ),
            "invoice lines",
        )
    };
    let a_lines = lines(a_inv);
    let b_lines = lines(b_inv);
    assert!(
        !a_lines.is_empty(),
        "company A invoice {a_inv} has no lines"
    );
    assert!(
        !b_lines.is_empty(),
        "company B invoice {b_inv} has no lines"
    );

    // (key, login, company, groups): every role class of the matrix, in both companies.
    let specs: [(&str, &str, i64, &[&str]); 22] = [
        ("sales", "ctl-sales", a, &["sales_team.group_sale_salesman"]),
        (
            "purchase",
            "ctl-purchase",
            a,
            &["purchase.group_purchase_user"],
        ),
        ("warehouse", "ctl-warehouse", a, &["stock.group_stock_user"]),
        ("pos", "ctl-pos", a, &["point_of_sale.group_manager"]),
        ("ap", "ctl-ap", a, &["account.group_account_user"]),
        (
            "readonly",
            "ctl-readonly",
            a,
            &["account.group_account_readonly"],
        ),
        ("ar", "ctl-ar", a, &["account.group_account_user"]),
        (
            "accountant",
            "ctl-accountant",
            a,
            &["account.group_account_user"],
        ),
        (
            "manager",
            "ctl-manager",
            a,
            &["account.group_account_manager"],
        ),
        (
            "auditor",
            "ctl-auditor",
            a,
            &["base.group_auditor", "account.group_account_readonly"],
        ),
        (
            "exporter",
            "ctl-exporter",
            a,
            &["account.group_account_user", "base.group_allow_export"],
        ),
        (
            "db-sales",
            "ctl-db-sales",
            b,
            &["sales_team.group_sale_salesman"],
        ),
        (
            "db-purchase",
            "ctl-db-purchase",
            b,
            &["purchase.group_purchase_user"],
        ),
        (
            "db-warehouse",
            "ctl-db-warehouse",
            b,
            &["stock.group_stock_user"],
        ),
        ("db-pos", "ctl-db-pos", b, &["point_of_sale.group_manager"]),
        ("db-ap", "ctl-db-ap", b, &["account.group_account_user"]),
        (
            "db-readonly",
            "ctl-db-readonly",
            b,
            &["account.group_account_readonly"],
        ),
        ("db-ar", "ctl-db-ar", b, &["account.group_account_user"]),
        (
            "db-accountant",
            "ctl-db-accountant",
            b,
            &["account.group_account_user"],
        ),
        (
            "db-manager",
            "ctl-db-manager",
            b,
            &["account.group_account_manager"],
        ),
        (
            "db-auditor",
            "ctl-db-auditor",
            b,
            &["base.group_auditor", "account.group_account_readonly"],
        ),
        (
            "db-exporter",
            "ctl-db-exporter",
            b,
            &["account.group_account_user", "base.group_allow_export"],
        ),
    ];
    let mut who = BTreeMap::new();
    for (key, user, company, extra) in specs {
        who.insert(key, session(fixture, &groups, user, company, extra));
    }
    World {
        port,
        admin,
        a,
        b,
        a_inv,
        b_inv,
        a_drafts,
        b_draft,
        a_lines,
        b_lines,
        who,
    }
}

/// Every role of one side against the documents of the other company.
/// `roles` are (session key, may read the accounting moves, may export).
fn deny_foreign(w: &World, roles: &[(&str, bool, bool)], foreign: &Documents, own: &Documents) {
    let foreign_ids = [foreign.inv, foreign.draft];
    let secret = foreign.secret;
    for &(key, reads, exports) in roles {
        let who = w.who(key);
        let r = w.call(
            who,
            "account.move",
            "read",
            json!({"ids": foreign_ids, "fields": ["name", "ref"]}),
        );
        refused(
            &r,
            &format!("{key}: read of the other company's moves"),
            secret,
        );
        let r = w.call(
            who,
            "account.move",
            "read",
            json!({"ids": [foreign.inv], "fields": ["name", "ref"]}),
        );
        refused(
            &r,
            &format!("{key}: read of the other company's posted move alone"),
            secret,
        );
        let r = w.call(
            who,
            "account.move.line",
            "read",
            json!({"ids": foreign.lines, "fields": ["name"]}),
        );
        refused(
            &r,
            &format!("{key}: read of the other company's items"),
            secret,
        );
        for (what, id) in [("draft", foreign.draft), ("posted move", foreign.inv)] {
            let r = w.call(
                who,
                "account.move",
                "write",
                json!({"ids": [id], "vals": {"ref": "tampered"}}),
            );
            refused(
                &r,
                &format!("{key}: write on the other company's {what}"),
                secret,
            );
        }
        let r = w.call(
            who,
            "account.move",
            "action_post",
            json!({"ids": [foreign.draft]}),
        );
        refused(
            &r,
            &format!("{key}: post of the other company's draft"),
            secret,
        );
        let r = w.call(
            who,
            "account.move",
            "action_reverse",
            json!({"ids": [foreign.inv]}),
        );
        refused(
            &r,
            &format!("{key}: reversal of the other company's move"),
            secret,
        );
        let r = w.call(
            who,
            "account.move",
            "unlink",
            json!({"ids": [foreign.draft]}),
        );
        refused(
            &r,
            &format!("{key}: delete of the other company's draft"),
            secret,
        );
        // the list a user opens holds their own company only
        let r = w.call(
            who,
            "account.move",
            "search_read",
            json!({"domain": [], "fields": ["id", "ref"]}),
        );
        if reads {
            succeeded(&r, &format!("{key}: list of own moves"));
            assert_eq!(
                ids_of(&r, "own moves"),
                own.moves,
                "{key}: the list is the company's own"
            );
            assert!(!r.body.contains(secret), "{key}: {}", r.body);
        } else {
            refused(
                &r,
                &format!("{key}: list of moves without an accounting role"),
                secret,
            );
        }
        let r = w.call(
            who,
            "account.move",
            "search_read",
            json!({"domain": [["id", "in", foreign_ids]], "fields": ["id"]}),
        );
        if reads {
            succeeded(&r, &format!("{key}: search by the other company's ids"));
            assert!(
                ids_of(&r, "search by foreign ids").is_empty(),
                "{key}: {}",
                r.body
            );
        } else {
            refused(
                &r,
                &format!("{key}: search without an accounting role"),
                secret,
            );
        }
        // export: the group decides first, then the company
        let r = w.call(
            who,
            "account.move",
            "export_data",
            json!({"ids": foreign_ids, "fields_to_export": ["name", "ref"]}),
        );
        let what = format!("{key}: export of the other company's moves");
        if exports {
            refused(&r, &what, secret);
        } else {
            refused_as(&r, &what, secret, 422, USER);
        }
        let r = w.call(
            who,
            "account.move",
            "export_data",
            json!({"ids": [foreign.inv], "fields_to_export": ["name", "ref"]}),
        );
        let what = format!("{key}: export of the other company's posted move alone");
        if exports {
            refused(&r, &what, secret);
        } else {
            refused_as(&r, &what, secret, 422, USER);
        }
        let r = w.call(
            who,
            "account.move",
            "export_data",
            json!({"ids": [own.inv], "fields_to_export": ["ref"]}),
        );
        if exports {
            succeeded(&r, &format!("{key}: export of an own move"));
            assert!(r.body.contains(own.secret), "{key}: {}", r.body);
        } else {
            refused_as(
                &r,
                &format!("{key}: export without the export group"),
                secret,
                422,
                USER,
            );
        }
    }
}

/// Every role class against the documents of the other company: read, search, write, post,
/// reverse, delete and export are refused, and the documents are unchanged.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn every_role_is_denied_the_other_company_on_read_write_post_and_export() {
    let fixture = NativeFixture::start().await;
    let w = world(&fixture).await;
    let a_moves = w.moves_of(w.a);
    let b_moves = w.moves_of(w.b);
    assert!(a_moves.contains(&w.a_inv) && !a_moves.contains(&w.b_inv));
    assert!(b_moves.contains(&w.b_inv) && !b_moves.contains(&w.a_inv));
    let b_before = w.snapshot(w.b);
    let a_before = w.snapshot(w.a);

    let a_docs = Documents {
        moves: &a_moves,
        inv: w.a_inv,
        draft: w.a_drafts[0],
        lines: &w.a_lines,
        secret: MARK_A,
    };
    let b_docs = Documents {
        moves: &b_moves,
        inv: w.b_inv,
        draft: w.b_draft,
        lines: &w.b_lines,
        secret: MARK_B,
    };
    // company A's roles against company B's documents
    deny_foreign(
        &w,
        &[
            ("sales", false, false),
            ("purchase", false, false),
            ("warehouse", false, false),
            ("pos", false, false),
            ("readonly", true, false),
            ("ar", true, false),
            ("ap", true, false),
            ("accountant", true, false),
            ("manager", true, false),
            ("auditor", true, false),
            ("exporter", true, true),
        ],
        &b_docs,
        &a_docs,
    );
    // company B's roles against company A's documents
    deny_foreign(
        &w,
        &[
            ("db-sales", false, false),
            ("db-purchase", false, false),
            ("db-warehouse", false, false),
            ("db-pos", false, false),
            ("db-readonly", true, false),
            ("db-ar", true, false),
            ("db-ap", true, false),
            ("db-accountant", true, false),
            ("db-manager", true, false),
            ("db-auditor", true, false),
            ("db-exporter", true, true),
        ],
        &a_docs,
        &b_docs,
    );

    assert_eq!(
        w.snapshot(w.b),
        b_before,
        "company B's documents are untouched"
    );
    assert_eq!(
        w.snapshot(w.a),
        a_before,
        "company A's documents are untouched"
    );
    assert_eq!(w.stored("account.move", w.b_draft, "state"), "draft");
    assert_eq!(
        w.stored("account.move", w.b_draft, "ref"),
        format!("{MARK_B}-DRAFT")
    );
    fixture.cleanup().await;
}

/// What each role class may do inside its own company, and what a refusal leaves unchanged.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn each_role_does_only_what_its_accounting_group_allows_in_its_own_company() {
    let fixture = NativeFixture::start().await;
    let w = world(&fixture).await;
    let before = w.snapshot(w.a);
    let quiet = w.a_drafts[4];
    // no accounting group: the documents are out of reach even inside the company
    for key in ["sales", "purchase", "warehouse", "pos"] {
        let who = w.who(key);
        let r = w.call(
            who,
            "account.move",
            "read",
            json!({"ids": [w.a_inv], "fields": ["name"]}),
        );
        refused(&r, &format!("{key}: read of an own move"), MARK_A);
        let r = w.call(
            who,
            "account.move",
            "create",
            json!({"vals_list": [{"move_type": "entry"}]}),
        );
        refused(&r, &format!("{key}: create"), MARK_A);
        let r = w.call(
            who,
            "account.move",
            "write",
            json!({"ids": [quiet], "vals": {"ref": "tampered"}}),
        );
        refused(&r, &format!("{key}: write on an own draft"), MARK_A);
        let r = w.call(who, "account.move", "action_post", json!({"ids": [quiet]}));
        refused(&r, &format!("{key}: post of an own draft"), MARK_A);
    }
    // read-only accounting and the auditor read, and change nothing
    let expected_lines = setup(
        w.port,
        &w.admin,
        &[w.a],
        "account.move.line",
        "search_read",
        json!({"domain": [["move_id", "=", w.a_inv]], "fields": ["id", "name"], "order": "id"}),
    );
    for key in ["readonly", "auditor"] {
        let who = w.who(key);
        let r = w.call(
            who,
            "account.move",
            "read",
            json!({"ids": [w.a_inv], "fields": ["name", "ref"]}),
        );
        succeeded(&r, &format!("{key}: read of an own move"));
        assert!(r.body.contains(MARK_A), "{key}: {}", r.body);
        let r = w.call(
            who,
            "account.move.line",
            "read",
            json!({"ids": w.a_lines, "fields": ["id", "name"]}),
        );
        let items = ok(&r, &format!("{key}: read of own items"));
        assert_eq!(items, expected_lines, "{key}: own line ids and names");
        let r = w.call(
            who,
            "account.move",
            "write",
            json!({"ids": [quiet], "vals": {"ref": "tampered"}}),
        );
        refused(&r, &format!("{key}: write on an own draft"), MARK_B);
        let r = w.call(
            who,
            "account.move",
            "create",
            json!({"vals_list": [{"move_type": "entry"}]}),
        );
        refused(&r, &format!("{key}: create"), MARK_B);
        let r = w.call(who, "account.move", "action_post", json!({"ids": [quiet]}));
        refused(&r, &format!("{key}: post of an own draft"), MARK_B);
        let r = w.call(who, "account.move", "unlink", json!({"ids": [quiet]}));
        refused(&r, &format!("{key}: delete of an own draft"), MARK_B);
        // whether the auditor group should export is an open question; today it is refused like
        // every user without the export group
        let r = w.call(
            who,
            "account.move",
            "export_data",
            json!({"ids": [w.a_inv], "fields_to_export": ["ref"]}),
        );
        refused_as(
            &r,
            &format!("{key}: export without the export group"),
            MARK_B,
            422,
            USER,
        );
    }
    assert_eq!(
        w.snapshot(w.a),
        before,
        "refused operations changed company A"
    );
    assert_eq!(w.stored("account.move", quiet, "state"), "draft");
    assert_eq!(
        w.stored("account.move", quiet, "ref"),
        format!("{MARK_A}-4-DRAFT")
    );

    // AR, accountant and finance manager post and write their own company's drafts
    let r = w.call(
        w.who("ar"),
        "account.move",
        "action_post",
        json!({"ids": [w.a_drafts[0]]}),
    );
    succeeded(&r, "AR posts an own draft");
    assert_eq!(w.stored("account.move", w.a_drafts[0], "state"), "posted");
    let r = w.call(
        w.who("accountant"),
        "account.move",
        "write",
        json!({"ids": [w.a_drafts[1]], "vals": {"ref": "accountant edit"}}),
    );
    succeeded(&r, "accountant writes an own draft");
    assert_eq!(
        w.stored("account.move", w.a_drafts[1], "ref"),
        "accountant edit"
    );
    let r = w.call(
        w.who("manager"),
        "account.move",
        "action_post",
        json!({"ids": [w.a_drafts[2]]}),
    );
    succeeded(&r, "finance manager posts an own draft");
    assert_eq!(w.stored("account.move", w.a_drafts[2], "state"), "posted");

    // the exporter, an accountant with the export group, exports an own move
    let r = w.call(
        w.who("exporter"),
        "account.move",
        "export_data",
        json!({"ids": [w.a_inv], "fields_to_export": ["ref"]}),
    );
    succeeded(&r, "exporter exports an own move");
    assert!(r.body.contains(MARK_A), "{}", r.body);
    fixture.cleanup().await;
}

/// The invoice's attachment and print follow the invoice's company.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn attachments_and_invoice_print_follow_the_documents_company() {
    let fixture = NativeFixture::start().await;
    let w = world(&fixture).await;
    let both = [w.a, w.b];
    let attachments = |w: &World| -> i64 {
        ok(
            &w.admin(
                &both,
                "ir.attachment",
                "search_count",
                json!({"domain": [["res_model", "=", "account.move"]]}),
            ),
            "attachment count",
        )
        .as_i64()
        .unwrap()
    };
    // the accountant attaches a file to an own invoice
    let r = w.call(
        w.who("accountant"),
        "account.move",
        "thread_attach",
        json!({"ids": [w.a_inv], "name": "own-invoice.txt", "data": HELLO_B64, "mimetype": "text/plain"}),
    );
    succeeded(&r, "accountant attaches to an own invoice");
    let file = ok(&r, "accountant attaches")["attachment_id"]
        .as_i64()
        .unwrap();
    let count = attachments(&w);

    // the owner reads it back: the 200 is the proof that the 404s below are refusals
    let owner = get(w.port, w.who("accountant"), &format!("/erp/content/{file}"));
    assert_eq!(owner.status, 200, "owner reads the attachment");
    assert_eq!(owner.body, HELLO.as_bytes());

    // refused: attaching to the other company's invoice, by either side
    for key in ["db-accountant", "sales"] {
        let r = w.call(
            w.who(key),
            "account.move",
            "thread_attach",
            json!({"ids": [w.a_inv], "name": "refused.txt", "data": HELLO_B64, "mimetype": "text/plain"}),
        );
        refused(
            &r,
            &format!("{key}: attaches to company A's invoice"),
            MARK_A,
        );
    }
    assert_eq!(attachments(&w), count, "no refused attachment was stored");

    // content of the other company's and of the role-less reader: one 404, the same as a missing id
    for key in ["db-accountant", "sales", "db-exporter"] {
        let reply = get(w.port, w.who(key), &format!("/erp/content/{file}"));
        assert_eq!(
            reply.status, 404,
            "{key} reads the attachment of another company"
        );
        assert!(
            !reply
                .body
                .windows(HELLO.len())
                .any(|chunk| chunk == HELLO.as_bytes())
        );
    }

    // the invoice print: own company's accountant prints, the other company and no-role users do not
    let print = |format: &str, key: &str| {
        get(
            w.port,
            w.who(key),
            &format!("/erp/report/{format}/account.report_invoice/{}", w.a_inv),
        )
    };
    let name = w.stored("account.move", w.a_inv, "name");
    let number = name.as_str().expect("posted invoice number");
    assert!(!number.is_empty(), "missing number for invoice {}", w.a_inv);
    let pdf = print("pdf", "accountant");
    assert_eq!(pdf.status, 200, "accountant prints an own invoice");
    assert_eq!(pdf.headers["content-type"][0], "application/pdf");
    assert!(pdf.body.starts_with(b"%PDF"), "a PDF document");
    let document = lopdf::Document::load_mem(&pdf.body).unwrap();
    let mut page = document.extract_text(&[1]).unwrap();
    page.retain(|c| !c.is_whitespace());
    assert!(page.contains(number), "PDF missing {number}: {page}");
    let html = print("html", "accountant");
    assert_eq!(html.status, 200, "accountant previews an own invoice");
    assert!(html.headers["content-type"][0].starts_with("text/html"));
    let preview = std::str::from_utf8(&html.body).unwrap();
    assert!(preview.contains(number), "HTML missing {number}: {preview}");
    for key in ["db-accountant", "sales"] {
        for format in ["pdf", "html"] {
            let refusal = print(format, key);
            let text = String::from_utf8_lossy(&refusal.body);
            assert_eq!(refusal.status, 403, "{key} {format}: {text:?}");
            assert!(!refusal.body.starts_with(b"%PDF"), "{key} {format}");
            for marker in [MARK_A, number, "Controls Customer A"] {
                assert!(!text.contains(marker), "{key} {format} leaked {marker}");
            }
            // A refused page load shows the native navigation error page.
            assert!(
                text.contains("Access is restricted"),
                "{key} {format}: {text:?}"
            );
        }
    }
    fixture.cleanup().await;
}

/// The multi-company administrator holds the accounting administrator group, so it reads and posts
/// as the accountant does in each company it is active in; the active companies of a request bound it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_multi_company_admin_is_bounded_by_the_active_companies() {
    let fixture = NativeFixture::start().await;
    let w = world(&fixture).await;
    let who = w.admin.clone();
    let (a, b) = (w.a, w.b);
    let read = |id: i64, companies: &[i64]| {
        call(
            w.port,
            &who,
            "account.move",
            "read",
            within(json!({"ids": [id], "fields": ["name", "ref"]}), companies),
        )
    };

    succeeded(&read(w.a_inv, &[a]), "admin active in A reads an A invoice");
    let r = read(w.a_inv, &[a]);
    assert!(r.body.contains(MARK_A), "{}", r.body);
    refused(
        &read(w.b_inv, &[a]),
        "admin active in A reads a B invoice",
        MARK_B,
    );
    refused(
        &read(w.a_inv, &[b]),
        "admin active in B reads an A invoice",
        MARK_A,
    );
    let r = read(w.b_inv, &[b]);
    succeeded(&r, "admin active in B reads a B invoice");
    assert!(r.body.contains(MARK_B), "{}", r.body);

    // lists hold exactly the companies the request is active in
    let list = |companies: &[i64]| {
        ids_of(
            &call(
                w.port,
                &who,
                "account.move",
                "search_read",
                within(json!({"domain": [], "fields": ["id"]}), companies),
            ),
            "admin list",
        )
    };
    let a_moves = w.moves_of(a);
    let b_moves = w.moves_of(b);
    assert_eq!(list(&[a]), a_moves, "the list active in A is company A's");
    let mut all = a_moves.clone();
    all.extend(b_moves.iter().copied());
    all.sort_unstable();
    assert_eq!(
        list(&[a, b]),
        all,
        "the list active in both is both companies'"
    );

    // writes and posts of the other company's draft are refused and change nothing
    let r = call(
        w.port,
        &who,
        "account.move",
        "write",
        within(
            json!({"ids": [w.b_draft], "vals": {"ref": "tampered"}}),
            &[a],
        ),
    );
    refused(&r, "admin active in A writes a B draft", MARK_B);
    let r = call(
        w.port,
        &who,
        "account.move",
        "action_post",
        within(json!({"ids": [w.b_draft]}), &[a]),
    );
    refused(&r, "admin active in A posts a B draft", MARK_B);
    assert_eq!(w.stored("account.move", w.b_draft, "state"), "draft");
    assert_eq!(
        w.stored("account.move", w.b_draft, "ref"),
        format!("{MARK_B}-DRAFT")
    );

    // export: only the records readable in this request's selection
    for (active, inactive, own, own_mark, other) in [
        (a, w.b_inv, w.a_inv, MARK_A, MARK_B),
        (b, w.a_inv, w.b_inv, MARK_B, MARK_A),
    ] {
        let export = |id: i64| {
            call(
                w.port,
                &who,
                "account.move",
                "export_data",
                within(json!({"ids": [id], "fields_to_export": ["ref"]}), &[active]),
            )
        };
        refused(
            &export(inactive),
            "admin exports an inactive company's invoice",
            other,
        );
        let r = export(own);
        succeeded(&r, "admin exports an active company's invoice");
        assert!(r.body.contains(own_mark), "{}", r.body);
        assert!(!r.body.contains(other), "{}", r.body);
    }

    // a draft of the active company posts
    let r = call(
        w.port,
        &who,
        "account.move",
        "action_post",
        within(json!({"ids": [w.a_drafts[3]]}), &[a]),
    );
    succeeded(&r, "admin active in A posts an A draft");
    assert_eq!(w.stored("account.move", w.a_drafts[3], "state"), "posted");
    fixture.cleanup().await;
}

/// A `GET` with a browser session, the body as bytes (a PDF is not text).
fn get(port: u16, cookies: &str, path: &str) -> BinaryReply {
    request_bytes(
        port,
        "GET",
        path,
        &[("cookie", cookies)],
        &[],
        Duration::from_secs(120),
    )
}
