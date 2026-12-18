// SPDX-License-Identifier: MIT OR Apache-2.0
//! Finance controls seen from the access layer, on a database with the accounting module
//! installed, two companies and one user per role class, called the way the web client calls
//! (JSON-2 through the RPC service, so the access policy, the audit trail and the idempotency
//! keys are the real ones):
//!
//! - cross-company read, write, post and export are denied for every role class, in both
//!   directions, and nothing of the other company leaks into a refusal or a search;
//! - what each role class may do inside its own company (read, write, post, export), and that the
//!   number chains are read-only to every user;
//! - each financial action (create, post, reverse, payment confirmation) leaves one audit row,
//!   a refused or denied attempt leaves an attempt row, and a read leaves none;
//! - an `Idempotency-Key` replay of a finance call gives one effect, also under two concurrent
//!   connections, and an unkeyed double post is refused;
//! - attachments of finance documents and the invoice print follow the document's company.
//!
//! Role classes use the groups of the sales, purchasing and warehouse users, the POS
//! manager, the AR user and the AP clerk (both `account.group_account_user`), the accountant, the
//! finance manager, the read-only and auditor classes, and the multi-company admin
//! (`base.group_system`, which implies the accounting administrator). Export needs
//! `base.group_allow_export` or `base.group_erp_manager`, which the admin inherits.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::too_many_lines,
    reason = "tests"
)]

#[path = "support/accounting.rs"]
mod accounting;

use accounting::*;
use erp_modules::{AddonIndex, InitOptions, ModuleName, ModuleSystem};
use erp_sdk::prelude::*;
use erp_sdk::serde_json::{self, Value as Json, json};
use erp_sdk::{Command, Context, ErrorKind, Orm, SUPERUSER_ID};
use erp_testkit::{TemplateDb, TestDb};
use std::path::Path;

/// Text that appears only on the documents of the other company; no reply may contain it.
const MARK_A: &str = "CTL-REF-OF-COMPANY-A-5521";
const MARK_B: &str = "CTL-REF-OF-COMPANY-B-7731";

struct Host;
impl erp_rpc::RpcHost for Host {
    fn language_active(&self, code: &str) -> Result<bool> {
        Ok(code == "en_US")
    }
    fn has_capability(&self, _: &erp_orm::Principal, _: &erp_orm::Capability) -> Result<bool> {
        Ok(false)
    }
}

/// Only the admin belongs to both companies. `db_*` users belong to company B, the rest to A.
struct Users {
    /// `sales_team.group_sale_salesman`.
    sales: i64,
    /// `purchase.group_purchase_user`.
    purchase: i64,
    /// `stock.group_stock_user`.
    warehouse: i64,
    /// `account.group_account_user`: the AP clerk.
    ap: i64,
    /// `point_of_sale.group_manager`.
    pos: i64,
    /// `base.group_system` in companies A and B.
    admin: i64,
    /// `account.group_account_readonly`.
    readonly: i64,
    /// the AR user: `account.group_account_user`.
    ar: i64,
    /// the accountant: `account.group_account_user`.
    accountant: i64,
    /// the finance manager: `account.group_account_manager`.
    manager: i64,
    /// `base.group_auditor` plus `account.group_account_readonly`.
    auditor: i64,
    /// An accountant with `base.group_allow_export`.
    exporter: i64,
    /// the company B accountant: an accountant of company B.
    db_accountant: i64,
    /// An accountant of company B with `base.group_allow_export`.
    db_exporter: i64,
    db_sales: i64,
    db_purchase: i64,
    db_warehouse: i64,
    db_ar: i64,
    db_ap: i64,
    db_pos: i64,
    db_readonly: i64,
    db_manager: i64,
    db_auditor: i64,
}

struct World {
    db: TestDb,
    orm: Orm,
    policy: Orm,
    service: erp_rpc::RpcService,
    a: i64,
    b: i64,
    ba: Books,
    bb: Books,
    u: Users,
    a_inv: i64,
    b_inv: i64,
    /// Draft invoices of company A (January 2024), a number chain exists for their journal.
    a_drafts: Vec<i64>,
    b_draft: i64,
    b_lines: Vec<i64>,
    a_lines: Vec<i64>,
    /// Draft payments of company A and one of company B.
    a_pays: Vec<i64>,
    b_pay: i64,
    a_bank: i64,
}

async fn bank_journal(tx: &mut Transaction, company: i64, code: &str) -> i64 {
    let cash = account(tx, company, &format!("10{code}"), "asset_cash").await;
    let id = tx
        .env()
        .with_company(company)
        .unwrap()
        .records("account.journal")
        .unwrap()
        .create(
            tx,
            vec![
                RawVals::new()
                    .set_cell("name", text(code))
                    .set_cell("code", text(code))
                    .set_cell("type", text("bank"))
                    .set_cell("company_id", Cell::Id(company))
                    .set_cell("default_account_id", Cell::Id(cash)),
            ],
        )
        .await
        .unwrap()
        .ids()[0];
    let receipts = account(tx, company, &format!("11{code}"), "asset_current").await;
    let line: i64 = tx
        .query(
            "SELECT id::int8 FROM account_payment_method_line \
             WHERE journal_id = $1 AND payment_type = 'inbound' ORDER BY id",
            &[&id],
        )
        .await
        .unwrap()[0]
        .get(0);
    tx.env()
        .records("account.payment.method.line")
        .unwrap()
        .browse([line])
        .unwrap()
        .write(
            tx,
            RawVals::new().set_cell("payment_account_id", Cell::Id(receipts)),
        )
        .await
        .unwrap();
    id
}

async fn draft_invoice(
    tx: &mut Transaction,
    b: &Books,
    partner: i64,
    amount: &str,
    date: Date,
    reference: &str,
) -> i64 {
    let line = Command::create(
        RawVals::new()
            .set_cell("name", text("Service"))
            .set_cell("quantity", Cell::Decimal(num("1")))
            .set_cell("price_unit", Cell::Decimal(num(amount))),
    );
    moves(tx, b.company)
        .create(
            tx,
            vec![
                RawVals::new()
                    .set_cell("move_type", text("out_invoice"))
                    .set_cell("partner_id", Cell::Id(partner))
                    .set_cell("invoice_date", Cell::Date(date))
                    .set_cell("date", Cell::Date(date))
                    .set_cell("ref", text(reference))
                    .set_commands("invoice_line_ids", vec![line]),
            ],
        )
        .await
        .unwrap()
        .ids()[0]
}

async fn draft_payment(
    tx: &mut Transaction,
    company: i64,
    journal: i64,
    partner: i64,
    amount: &str,
) -> i64 {
    tx.env()
        .with_company(company)
        .unwrap()
        .records("account.payment")
        .unwrap()
        .create(
            tx,
            vec![
                RawVals::new()
                    .set_cell("journal_id", Cell::Id(journal))
                    .set_cell("partner_id", Cell::Id(partner))
                    .set_cell("amount", Cell::Decimal(num(amount)))
                    .set_cell("date", Cell::Date(d(2024, 2, 1))),
            ],
        )
        .await
        .unwrap()
        .ids()[0]
}

async fn ids_of(tx: &mut Transaction, sql: &str, id: i64) -> Vec<i64> {
    tx.query(sql, &[&id])
        .await
        .unwrap()
        .iter()
        .map(|row| row.get(0))
        .collect()
}

/// A fresh database with the accounting, sales, purchasing, stock and point-of-sale apps installed,
/// so that the groups of every role exist. The books are built by the test.
async fn install_retail() -> (TestDb, Orm) {
    let db = TemplateDb::builder("erp-cli:account_controls_access:retail:v1")
        .pool_size(8)
        .clone_or_init(|pool| async move {
            let system = retail_system(pool);
            let init = Box::pin(system.initialize(InitOptions::new().with_skip_auto_install(true)))
                .await
                .map_err(|e| e.to_string())?;
            if !init.post_commit.is_clean() {
                return Err(format!(
                    "initialize post_commit not clean: {:?}",
                    init.post_commit
                ));
            }
            // Membership installs a non-admin scheduler user. As on a served database, the
            // first active administrator and the audit store must already exist at that point.
            let mut tx = erp_testkit::begin_audited_fixture(&init.orm, SUPERUSER_ID)
                .await
                .map_err(|e| e.to_string())?;
            let company = main_company(&mut tx).await;
            let system_group = xml_id(&mut tx, "base", "group_system").await;
            user(&mut tx, "ctl-admin", company, &[system_group]).await;
            tx.commit().await.map_err(|e| e.to_string())?;
            drop(tx);
            let env = init.orm.env(SUPERUSER_ID, Context::new());
            let installed = Box::pin(system.button_immediate_install(
                &env,
                &[
                    ModuleName::new("account").unwrap(),
                    ModuleName::new("sale").unwrap(),
                    ModuleName::new("purchase").unwrap(),
                    ModuleName::new("stock").unwrap(),
                    ModuleName::new("point_of_sale").unwrap(),
                ],
            ))
            .await
            .map_err(|e| format!("{e:?}"))?;
            if !installed.post_commit.is_clean() || !installed.data_notices.is_empty() {
                return Err(format!(
                    "retail install: {:?}, {:?}",
                    installed.post_commit, installed.data_notices
                ));
            }
            Ok::<(), String>(())
        })
        .await
        .unwrap();
    let loaded = Box::pin(retail_system(db.pool().clone()).load())
        .await
        .unwrap();
    assert!(
        loaded.post_commit_pending.is_empty(),
        "{:?}",
        loaded.post_commit_pending
    );
    (db, loaded.orm)
}

/// The module system of [`install_retail`]: the addons the groups above come from.
fn retail_system(pool: erp_testkit::deadpool_postgres::Pool) -> ModuleSystem {
    let mut index = AddonIndex::new(true);
    index.add_dev_path(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../addons")
            .canonicalize()
            .unwrap(),
    );
    ModuleSystem::builder(pool, index)
        .view_types(erp_addon_web::view_type_contributions())
        .view_types(erp_addon_web_gantt::view_type_contributions())
        .native_artifact_identities(identities())
        .code([
            &erp_addon_base::ADDON,
            &erp_addon_web::ADDON,
            &erp_addon_mail::ADDON,
            &erp_addon_uom::ADDON,
            &erp_addon_web_gantt::ADDON,
            &erp_addon_hr::ADDON,
            &erp_addon_product::ADDON,
            &erp_addon_product_mail::ADDON,
            &erp_addon_analytic::ADDON,
            &erp_addon_report_designer::ADDON,
            &erp_addon_view_editor::ADDON,
            &erp_addon_reporting::ADDON,
            &erp_addon_account::ADDON,
            &erp_addon_account_mail::ADDON,
            &erp_addon_account_reporting::ADDON,
            &erp_addon_barcodes::ADDON,
            &erp_addon_barcodes_gs1_nomenclature::ADDON,
            &erp_addon_stock::ADDON,
            &erp_addon_stock_account::ADDON,
            &erp_addon_purchase::ADDON,
            &erp_addon_purchase_mail::ADDON,
            &erp_addon_purchase_stock::ADDON,
            &erp_addon_purchase_hr::ADDON,
            &erp_addon_stock_mail::ADDON,
            &erp_addon_sales_team::ADDON,
            &erp_addon_sale::ADDON,
            &erp_addon_membership::ADDON,
            &erp_addon_promotion::ADDON,
            &erp_addon_point_of_sale::ADDON,
        ])
        .require_sql_objects([
            &erp_addon_account::reconcile::history_guard::MANIFEST,
            &erp_addon_account_reporting::schema::MANIFEST,
            &erp_addon_stock::schema_guards::MANIFEST,
            &erp_addon_stock_account::history_guards::MANIFEST,
        ])
        .require_sql_uninstall_guards([&erp_addon_account::reconcile::history_guard::UNINSTALL])
        .require_core_tables(erp_addon_base::partner_hierarchy::core_tables())
        .require_core_tables(erp_security::auth::core_tables())
        .build()
        .unwrap()
}

async fn world() -> World {
    let (db, orm) = install_retail().await;
    let mut tx = erp_testkit::begin_audited_fixture(&orm, SUPERUSER_ID)
        .await
        .unwrap();
    let a = main_company(&mut tx).await;
    let b = other_company(&mut tx, a).await;
    tx.commit().await.unwrap();
    periods(&orm, a).await;
    periods(&orm, b).await;
    let mut tx = erp_testkit::begin_audited_fixture(&orm, SUPERUSER_ID)
        .await
        .unwrap();
    let ba = books(&mut tx, a).await;
    let bb = books(&mut tx, b).await;
    let a_bank = bank_journal(&mut tx, a, "BNKA").await;
    let b_bank = bank_journal(&mut tx, b, "BNKB").await;
    // posted invoices first: they open the number chain of January for each sales journal
    let a_inv = posted_invoice(
        &mut tx,
        &ba,
        "out_invoice",
        ba.customer,
        "1000",
        d(2024, 1, 10),
    )
    .await
    .ids()[0];
    let b_inv = posted_invoice(
        &mut tx,
        &bb,
        "out_invoice",
        bb.customer,
        "700",
        d(2024, 1, 10),
    )
    .await
    .ids()[0];
    for (id, mark) in [(a_inv, MARK_A), (b_inv, MARK_B)] {
        tx.env()
            .records("account.move")
            .unwrap()
            .browse([id])
            .unwrap()
            .write(&mut tx, RawVals::new().set_cell("ref", text(mark)))
            .await
            .unwrap();
    }
    let mut a_drafts = Vec::new();
    for (n, amount) in ["110", "120", "130", "140", "150"].into_iter().enumerate() {
        a_drafts.push(
            draft_invoice(
                &mut tx,
                &ba,
                ba.customer,
                amount,
                d(2024, 1, 20),
                &format!("{MARK_A}-DRAFT-{n}"),
            )
            .await,
        );
    }
    let b_draft = draft_invoice(
        &mut tx,
        &bb,
        bb.customer,
        "210",
        d(2024, 1, 20),
        &format!("{MARK_B}-DRAFT"),
    )
    .await;
    let b_lines = ids_of(
        &mut tx,
        "SELECT id::int8 FROM account_move_line WHERE move_id = $1 ORDER BY id",
        b_inv,
    )
    .await;
    let a_lines = ids_of(
        &mut tx,
        "SELECT id::int8 FROM account_move_line WHERE move_id = $1 ORDER BY id",
        a_inv,
    )
    .await;
    let mut a_pays = Vec::new();
    for amount in ["40", "50", "60"] {
        a_pays.push(draft_payment(&mut tx, a, a_bank, ba.customer, amount).await);
    }
    let b_pay = draft_payment(&mut tx, b, b_bank, bb.customer, "70").await;

    // Give the bootstrap administrator both companies, keeping A as the default.
    let admin: i64 = tx
        .query(
            "SELECT id::int8 FROM res_users WHERE login = 'ctl-admin'",
            &[],
        )
        .await
        .unwrap()[0]
        .get(0);
    tx.env()
        .records("res.users")
        .unwrap()
        .browse([admin])
        .unwrap()
        .write(
            &mut tx,
            RawVals::new().set_commands("company_ids", [Command::link(rec(b))]),
        )
        .await
        .unwrap();
    let full = xml_id(&mut tx, "account", "group_account_user").await;
    let readonly = xml_id(&mut tx, "account", "group_account_readonly").await;
    let chief = xml_id(&mut tx, "account", "group_account_manager").await;
    let auditor = xml_id(&mut tx, "base", "group_auditor").await;
    let export = xml_id(&mut tx, "base", "group_allow_export").await;
    let sales_group = xml_id(&mut tx, "sales_team", "group_sale_salesman").await;
    let purchase_group = xml_id(&mut tx, "purchase", "group_purchase_user").await;
    let stock_group = xml_id(&mut tx, "stock", "group_stock_user").await;
    let pos_manager = xml_id(&mut tx, "point_of_sale", "group_manager").await;
    let u = Users {
        sales: user(&mut tx, "ctl-sales", a, &[sales_group]).await,
        purchase: user(&mut tx, "ctl-purchase", a, &[purchase_group]).await,
        warehouse: user(&mut tx, "ctl-warehouse", a, &[stock_group]).await,
        ap: user(&mut tx, "ctl-ap", a, &[full]).await,
        pos: user(&mut tx, "ctl-pos", a, &[pos_manager]).await,
        admin,
        readonly: user(&mut tx, "ctl-readonly", a, &[readonly]).await,
        ar: user(&mut tx, "ctl-ar", a, &[full]).await,
        accountant: user(&mut tx, "ctl-accountant", a, &[full]).await,
        manager: user(&mut tx, "ctl-manager", a, &[chief]).await,
        auditor: user(&mut tx, "ctl-auditor", a, &[auditor, readonly]).await,
        exporter: user(&mut tx, "ctl-exporter", a, &[full, export]).await,
        db_accountant: user(&mut tx, "ctl-db-accountant", b, &[full]).await,
        db_exporter: user(&mut tx, "ctl-db-exporter", b, &[full, export]).await,
        db_sales: user(&mut tx, "ctl-db-sales", b, &[sales_group]).await,
        db_purchase: user(&mut tx, "ctl-db-purchase", b, &[purchase_group]).await,
        db_warehouse: user(&mut tx, "ctl-db-warehouse", b, &[stock_group]).await,
        db_ar: user(&mut tx, "ctl-db-ar", b, &[full]).await,
        db_ap: user(&mut tx, "ctl-db-ap", b, &[full]).await,
        db_pos: user(&mut tx, "ctl-db-pos", b, &[pos_manager]).await,
        db_readonly: user(&mut tx, "ctl-db-readonly", b, &[readonly]).await,
        db_manager: user(&mut tx, "ctl-db-manager", b, &[chief]).await,
        db_auditor: user(&mut tx, "ctl-db-auditor", b, &[auditor, readonly]).await,
    };
    tx.commit().await.unwrap();

    let policy = policy_orm(&db, &orm).await;
    let state = policy.check_audit_store().await.unwrap();
    assert!(state.allows_writes(), "{}", state.describe());
    let mut tx = policy.begin(SUPERUSER_ID).await.unwrap();
    let keyed: bool = tx
        .query("SELECT to_regclass('ir_idempotency_key') IS NOT NULL", &[])
        .await
        .unwrap()[0]
        .get(0);
    tx.rollback().await.unwrap();
    if !keyed {
        let report = policy.sync_schema().await.unwrap();
        assert!(report.is_empty(), "{report:?}");
    }
    let service = erp_rpc::RpcService::new(policy.clone(), Host, erp_rpc::RpcConfig::default());
    World {
        db,
        orm,
        policy,
        service,
        a,
        b,
        ba,
        bb,
        u,
        a_inv,
        b_inv,
        a_drafts,
        b_draft,
        b_lines,
        a_lines,
        a_pays,
        b_pay,
        a_bank,
    }
}

/// What a reply is, without ever panicking on a body that is not JSON.
struct Reply {
    status: u16,
    text: String,
    json: Json,
}

impl Reply {
    fn of(response: &erp_rpc::RpcResponse) -> Self {
        let text = String::from_utf8_lossy(response.body()).into_owned();
        let json = serde_json::from_str(&text).unwrap_or(Json::Null);
        Self {
            status: response.status(),
            text,
            json,
        }
    }
}

impl std::fmt::Debug for Reply {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} {}", self.status, self.text)
    }
}

impl World {
    async fn principal(&self, uid: i64) -> erp_orm::Principal {
        let mut tx = self
            .policy
            .begin(erp_orm::UserId::new(uid).unwrap())
            .await
            .unwrap();
        let principal = tx.env().principal().clone();
        tx.rollback().await.unwrap();
        principal
    }

    async fn raw(
        &self,
        uid: i64,
        path: &str,
        body: &Json,
        key: Option<&str>,
    ) -> erp_rpc::RpcResponse {
        let mut call = erp_rpc::RpcCall::json2(
            &format!("/json/2/{path}"),
            serde_json::to_vec(body).unwrap(),
            erp_rpc::Caller::Principal(self.principal(uid).await),
        );
        if let Some(key) = key {
            call = call.idempotency_key(erp_rpc::IdempotencyKey::parse(key).unwrap());
        }
        self.service.call(call).await
    }

    async fn rpc(&self, uid: i64, path: &str, body: Json) -> Reply {
        Reply::of(&self.raw(uid, path, &body, None).await)
    }

    async fn scalar(&self, sql: &str) -> i64 {
        let mut tx = self.policy.begin(SUPERUSER_ID).await.unwrap();
        let value = tx.query(sql, &[]).await.unwrap()[0].get(0);
        tx.rollback().await.unwrap();
        value
    }

    async fn text_of(&self, sql: &str) -> String {
        let mut tx = self.policy.begin(SUPERUSER_ID).await.unwrap();
        let value = tx.query(sql, &[]).await.unwrap()[0].get(0);
        tx.rollback().await.unwrap();
        value
    }

    async fn column(&self, sql: &str) -> Vec<i64> {
        let mut tx = self.policy.begin(SUPERUSER_ID).await.unwrap();
        let rows = tx.query(sql, &[]).await.unwrap();
        tx.rollback().await.unwrap();
        rows.iter().map(|row| row.get(0)).collect()
    }

    async fn move_state(&self, id: i64) -> String {
        self.text_of(&format!(
            "SELECT state::text FROM account_move WHERE id = {id}"
        ))
        .await
    }

    async fn move_ref(&self, id: i64) -> String {
        self.text_of(&format!("SELECT ref FROM account_move WHERE id = {id}"))
            .await
    }

    /// The sum of the next numbers of the number chains of company A: it grows by one per number
    /// handed out.
    async fn numbers_used(&self) -> i64 {
        self.scalar(&format!(
            "SELECT COALESCE(sum(next_number), 0)::int8 FROM account_sequence_chain \
             WHERE company_id = {}",
            self.a
        ))
        .await
    }

    async fn cleanup(self) {
        let World {
            db,
            orm,
            policy,
            service,
            ..
        } = self;
        drop(service);
        drop(policy);
        drop(orm);
        db.cleanup().await.unwrap();
    }
}

const ACCESS_ERROR: &str = "erp.exceptions.AccessError";
const USER_ERROR: &str = "erp.exceptions.UserError";

/// A refusal named `name` in the body, with the status that kind of error has (an access error is
/// 403, a user error 422) and nothing of `secret` in the answer.
#[track_caller]
fn refused_as(reply: &Reply, what: &str, secret: &str, name: &str) {
    let status = match name {
        ACCESS_ERROR => 403,
        USER_ERROR => 422,
        other => panic!("{what}: no status is fixed for the kind {other}"),
    };
    assert!(
        !reply.text.contains(secret),
        "{what}: the refusal leaks the other company: {reply:?}"
    );
    assert_eq!(reply.status, status, "{what}: {reply:?}");
    assert_eq!(
        reply.json["name"], name,
        "{what}: wrong kind of refusal: {reply:?}"
    );
}

/// An access refusal: 403 and an access error.
#[track_caller]
fn refused(reply: &Reply, what: &str, secret: &str) {
    refused_as(reply, what, secret, ACCESS_ERROR);
}

#[track_caller]
fn succeeded(reply: &Reply, what: &str) {
    assert_eq!(reply.status, 200, "{what}: {reply:?}");
}

fn record_ids(reply: &Reply) -> Vec<i64> {
    let mut ids: Vec<i64> = reply
        .json
        .as_array()
        .unwrap_or_else(|| panic!("a list of records: {reply:?}"))
        .iter()
        .map(|row| row["id"].as_i64().expect("record id"))
        .collect();
    ids.sort_unstable();
    ids
}

/// Every role class against the documents of the other company: read, search, write, post,
/// delete and export are refused or empty, and the documents are unchanged.
#[test]
fn every_role_is_denied_the_other_company_on_read_write_post_and_export() {
    big_stack(foreign_body);
}

/// The documents of one company, as the users of the other company try to reach them.
struct Foreign {
    inv: i64,
    draft: i64,
    lines: Vec<i64>,
    pay: i64,
    secret: &'static str,
    own_inv: i64,
    own_secret: &'static str,
}

/// Every user of `roles` (`(label, user, may read accounting, may export)`) against `foreign`:
/// each operation is refused as an access error, lists hold only the user's own company, and the
/// export group is checked before the company.
async fn deny_foreign(
    w: &World,
    roles: &[(&str, i64, bool, bool)],
    own_moves: &[i64],
    foreign: &Foreign,
) {
    let secret = foreign.secret;
    let foreign_moves = [foreign.inv, foreign.draft];
    for &(role, uid, reads, exports) in roles {
        let r = w
            .rpc(
                uid,
                "account.move/read",
                json!({"ids": foreign_moves, "fields": ["name", "ref"]}),
            )
            .await;
        refused(
            &r,
            &format!("{role}: read of the other company's moves"),
            secret,
        );
        // the posted invoice alone: an allowed document must not hide behind the draft
        let r = w
            .rpc(
                uid,
                "account.move/read",
                json!({"ids": [foreign.inv], "fields": ["name", "ref"]}),
            )
            .await;
        refused(
            &r,
            &format!("{role}: read of the other company's posted move alone"),
            secret,
        );
        let r = w
            .rpc(
                uid,
                "account.move.line/read",
                json!({"ids": foreign.lines, "fields": ["name"]}),
            )
            .await;
        refused(
            &r,
            &format!("{role}: read of the other company's items"),
            secret,
        );
        let r = w
            .rpc(
                uid,
                "account.payment/read",
                json!({"ids": [foreign.pay], "fields": ["amount"]}),
            )
            .await;
        refused(
            &r,
            &format!("{role}: read of the other company's payment"),
            secret,
        );
        for (what, id) in [("draft", foreign.draft), ("posted move", foreign.inv)] {
            let r = w
                .rpc(
                    uid,
                    "account.move/write",
                    json!({"ids": [id], "vals": {"ref": "tampered"}}),
                )
                .await;
            refused(
                &r,
                &format!("{role}: write on the other company's {what}"),
                secret,
            );
        }
        let r = w
            .rpc(
                uid,
                "account.move/action_post",
                json!({"ids": [foreign.draft]}),
            )
            .await;
        refused(
            &r,
            &format!("{role}: post of the other company's draft"),
            secret,
        );
        let r = w
            .rpc(
                uid,
                "account.move/action_reverse",
                json!({"ids": [foreign.inv]}),
            )
            .await;
        refused(
            &r,
            &format!("{role}: reversal of the other company's move"),
            secret,
        );
        let r = w
            .rpc(uid, "account.move/unlink", json!({"ids": [foreign.draft]}))
            .await;
        refused(
            &r,
            &format!("{role}: delete of the other company's draft"),
            secret,
        );
        let r = w
            .rpc(
                uid,
                "account.payment/action_post",
                json!({"ids": [foreign.pay]}),
            )
            .await;
        refused(
            &r,
            &format!("{role}: confirmation of the other company's payment"),
            secret,
        );
        // the list a user opens holds their own company only
        let r = w
            .rpc(
                uid,
                "account.move/search_read",
                json!({"domain": [], "fields": ["id", "ref"]}),
            )
            .await;
        if reads {
            succeeded(&r, &format!("{role}: list of own moves"));
            assert_eq!(
                record_ids(&r),
                own_moves,
                "{role}: the list is the company's own"
            );
            assert!(!r.text.contains(secret), "{role}: {r:?}");
        } else {
            refused(
                &r,
                &format!("{role}: list of moves without an accounting role"),
                secret,
            );
        }
        let r = w
            .rpc(
                uid,
                "account.move/search_read",
                json!({"domain": [["id", "in", foreign_moves]], "fields": ["id"]}),
            )
            .await;
        if reads {
            succeeded(&r, &format!("{role}: search by the other company's ids"));
            assert!(record_ids(&r).is_empty(), "{role}: {r:?}");
        } else {
            refused(
                &r,
                &format!("{role}: search without an accounting role"),
                secret,
            );
        }
        // export: the group decides first, then the company
        let r = w
            .rpc(
                uid,
                "account.move/export_data",
                json!({"ids": foreign_moves, "fields_to_export": ["name", "ref"]}),
            )
            .await;
        let what = format!("{role}: export of the other company's moves");
        if exports {
            refused(&r, &what, secret);
        } else {
            refused_as(&r, &what, secret, USER_ERROR);
        }
        // the posted invoice alone: an allowed document must not hide behind the draft
        let r = w
            .rpc(
                uid,
                "account.move/export_data",
                json!({"ids": [foreign.inv], "fields_to_export": ["name", "ref"]}),
            )
            .await;
        let what = format!("{role}: export of the other company's posted move alone");
        if exports {
            refused(&r, &what, secret);
        } else {
            refused_as(&r, &what, secret, USER_ERROR);
        }
        let r = w
            .rpc(
                uid,
                "account.move/export_data",
                json!({"ids": [foreign.own_inv], "fields_to_export": ["ref"]}),
            )
            .await;
        if exports {
            succeeded(&r, &format!("{role}: export of an own move"));
            assert!(r.text.contains(foreign.own_secret), "{role}: {r:?}");
        } else {
            // whether the auditor group should be allowed to export is an open question; today
            // it is refused like every user without the export group
            refused_as(
                &r,
                &format!("{role}: export without the export group"),
                secret,
                USER_ERROR,
            );
        }
    }
}

async fn company_snapshot(w: &World, company: i64) -> String {
    w.text_of(&format!(
        "SELECT string_agg(id || ':' || state || ':' || COALESCE(ref, ''), ',' ORDER BY id) \
         FROM account_move WHERE company_id = {company}"
    ))
    .await
}

async fn foreign_body() {
    let w = world().await;
    let column = |company: i64| {
        format!("SELECT id::int8 FROM account_move WHERE company_id = {company} ORDER BY id")
    };
    let a_moves = w.column(&column(w.a)).await;
    let b_moves = w.column(&column(w.b)).await;
    let b_before = company_snapshot(&w, w.b).await;
    let a_before = company_snapshot(&w, w.a).await;
    assert!(a_moves.contains(&w.a_inv) && !a_moves.contains(&w.b_inv));

    let a_roles = [
        ("sales, no accounting group", w.u.sales, false, false),
        (
            "purchasing, no accounting group",
            w.u.purchase,
            false,
            false,
        ),
        (
            "warehouse, no accounting group",
            w.u.warehouse,
            false,
            false,
        ),
        ("POS manager, no accounting group", w.u.pos, false, false),
        ("read-only accounting", w.u.readonly, true, false),
        ("AR user", w.u.ar, true, false),
        ("AP clerk", w.u.ap, true, false),
        ("accountant", w.u.accountant, true, false),
        ("finance manager", w.u.manager, true, false),
        ("auditor", w.u.auditor, true, false),
        ("accountant with export", w.u.exporter, true, true),
    ];
    let of_b = Foreign {
        inv: w.b_inv,
        draft: w.b_draft,
        lines: w.b_lines.clone(),
        pay: w.b_pay,
        secret: MARK_B,
        own_inv: w.a_inv,
        own_secret: MARK_A,
    };
    deny_foreign(&w, &a_roles, &a_moves, &of_b).await;

    // the other direction: every role class of company B against the documents of company A
    let b_roles = [
        (
            "company B sales, no accounting group",
            w.u.db_sales,
            false,
            false,
        ),
        (
            "company B purchasing, no accounting group",
            w.u.db_purchase,
            false,
            false,
        ),
        (
            "company B warehouse, no accounting group",
            w.u.db_warehouse,
            false,
            false,
        ),
        (
            "company B POS manager, no accounting group",
            w.u.db_pos,
            false,
            false,
        ),
        (
            "company B, read-only accounting",
            w.u.db_readonly,
            true,
            false,
        ),
        ("company B AR user", w.u.db_ar, true, false),
        ("company B AP clerk", w.u.db_ap, true, false),
        ("company B accountant", w.u.db_accountant, true, false),
        ("company B finance manager", w.u.db_manager, true, false),
        ("company B auditor", w.u.db_auditor, true, false),
        (
            "company B accountant with export",
            w.u.db_exporter,
            true,
            true,
        ),
    ];
    let of_a = Foreign {
        inv: w.a_inv,
        draft: w.a_drafts[0],
        lines: w.a_lines.clone(),
        pay: w.a_pays[0],
        secret: MARK_A,
        own_inv: w.b_inv,
        own_secret: MARK_B,
    };
    deny_foreign(&w, &b_roles, &b_moves, &of_a).await;

    // none of it changed anything
    assert_eq!(
        company_snapshot(&w, w.b).await,
        b_before,
        "company B's documents are untouched"
    );
    assert_eq!(
        company_snapshot(&w, w.a).await,
        a_before,
        "company A's documents are untouched"
    );
    let state = |id: i64| format!("SELECT state::text FROM account_payment WHERE id = {id}");
    assert_eq!(
        w.text_of(&state(w.b_pay)).await,
        w.text_of(&state(w.a_pays[0])).await
    );
    assert_eq!(
        w.text_of(&state(w.b_pay)).await,
        "draft",
        "the payments are still drafts"
    );
    w.cleanup().await;
}

/// What each role class may do inside its own company, and that nobody writes a number chain.
#[test]
fn each_role_does_only_what_its_accounting_group_allows_in_its_own_company() {
    big_stack(own_company_body);
}

async fn own_company_body() {
    let w = world().await;
    let before = company_snapshot(&w, w.a).await;
    // no accounting group: the documents are out of reach even inside the company
    for (role, uid) in [
        ("sales", w.u.sales),
        ("purchasing", w.u.purchase),
        ("warehouse", w.u.warehouse),
        ("POS manager", w.u.pos),
    ] {
        let r = w
            .rpc(
                uid,
                "account.move/read",
                json!({"ids": [w.a_inv], "fields": ["name"]}),
            )
            .await;
        refused(&r, &format!("{role}: read of an own move"), MARK_A);
        let r = w
            .rpc(
                uid,
                "account.move/create",
                json!({"vals_list": [{"move_type": "entry"}]}),
            )
            .await;
        refused(&r, &format!("{role}: create"), MARK_A);
        let r = w
            .rpc(
                uid,
                "account.move/write",
                json!({"ids": [w.a_drafts[4]], "vals": {"ref": "tampered"}}),
            )
            .await;
        refused(&r, &format!("{role}: write on an own draft"), MARK_A);
        let r = w
            .rpc(
                uid,
                "account.move/action_post",
                json!({"ids": [w.a_drafts[4]]}),
            )
            .await;
        refused(&r, &format!("{role}: post of an own draft"), MARK_A);
    }

    // read-only accounting and the auditor read, and change nothing
    for (role, uid) in [
        ("read-only accounting", w.u.readonly),
        ("auditor", w.u.auditor),
    ] {
        let r = w
            .rpc(
                uid,
                "account.move/read",
                json!({"ids": [w.a_inv], "fields": ["name", "ref"]}),
            )
            .await;
        succeeded(&r, &format!("{role}: read of an own move"));
        assert!(r.text.contains(MARK_A), "{role}: {r:?}");
        let r = w
            .rpc(
                uid,
                "account.move.line/read",
                json!({"ids": w.a_lines, "fields": ["name"]}),
            )
            .await;
        succeeded(&r, &format!("{role}: read of own items"));
        let r = w
            .rpc(
                uid,
                "account.move/write",
                json!({"ids": [w.a_drafts[4]], "vals": {"ref": "tampered"}}),
            )
            .await;
        refused(&r, &format!("{role}: write on an own draft"), MARK_B);
        let r = w
            .rpc(
                uid,
                "account.move/create",
                json!({"vals_list": [{"move_type": "entry"}]}),
            )
            .await;
        refused(&r, &format!("{role}: create"), MARK_B);
        let r = w
            .rpc(
                uid,
                "account.move/action_post",
                json!({"ids": [w.a_drafts[4]]}),
            )
            .await;
        refused(&r, &format!("{role}: post of an own draft"), MARK_B);
        let r = w
            .rpc(uid, "account.move/unlink", json!({"ids": [w.a_drafts[4]]}))
            .await;
        refused(&r, &format!("{role}: delete of an own draft"), MARK_B);
        let r = w
            .rpc(
                uid,
                "account.payment/action_post",
                json!({"ids": [w.a_pays[2]]}),
            )
            .await;
        refused(
            &r,
            &format!("{role}: confirmation of an own payment"),
            MARK_B,
        );
        assert_eq!(
            w.text_of(&format!(
                "SELECT state::text FROM account_payment WHERE id = {}",
                w.a_pays[2]
            ))
            .await,
            "draft",
            "{role}: refused confirmation changed the payment"
        );
        let r = w
            .rpc(
                uid,
                "account.move/export_data",
                json!({"ids": [w.a_inv], "fields_to_export": ["ref"]}),
            )
            .await;
        // whether the auditor group should be allowed to export is an open question; today it is
        // refused like every user without the export group
        refused_as(
            &r,
            &format!("{role}: export without the export group"),
            MARK_B,
            USER_ERROR,
        );
    }
    assert_eq!(company_snapshot(&w, w.a).await, before);
    assert_eq!(w.move_state(w.a_drafts[4]).await, "draft");
    assert_eq!(w.move_ref(w.a_drafts[4]).await, format!("{MARK_A}-DRAFT-4"));

    // AR, accountant and finance manager write and post their own company's drafts
    for (n, (role, uid)) in [
        ("AR user", w.u.ar),
        ("accountant", w.u.accountant),
        ("finance manager", w.u.manager),
    ]
    .into_iter()
    .enumerate()
    {
        let draft = w.a_drafts[n];
        let r = w
            .rpc(
                uid,
                "account.move/write",
                json!({"ids": [draft], "vals": {"ref": format!("by-{n}")}}),
            )
            .await;
        succeeded(&r, &format!("{role}: write on an own draft"));
        assert_eq!(
            w.move_ref(draft).await,
            format!("by-{n}"),
            "{role}: the write is stored"
        );
        let r = w
            .rpc(uid, "account.move/action_post", json!({"ids": [draft]}))
            .await;
        succeeded(&r, &format!("{role}: post of an own draft"));
        assert_eq!(w.move_state(draft).await, "posted", "{role}");
        assert_eq!(
            w.move_ref(draft).await,
            format!("by-{n}"),
            "{role}: the posted entry keeps its reference"
        );
        // A posted entry cannot be deleted.
        let r = w
            .rpc(uid, "account.move/unlink", json!({"ids": [draft]}))
            .await;
        refused_as(
            &r,
            &format!("{role}: delete of a posted entry"),
            MARK_B,
            USER_ERROR,
        );
        assert!(
            r.text.contains("You cannot delete the posted entry"),
            "{role}: {r:?}"
        );
        assert_eq!(w.move_state(draft).await, "posted", "{role}");
        assert_eq!(w.move_ref(draft).await, format!("by-{n}"), "{role}");
    }

    // the exporter exports what it may read, and only that
    let r = w
        .rpc(
            w.u.exporter,
            "account.move/export_data",
            json!({"ids": [w.a_inv], "fields_to_export": ["ref"]}),
        )
        .await;
    succeeded(&r, "exporter: export of an own move");

    // number chains: every user may read, nobody writes, creates or deletes
    let chain = w
        .scalar(&format!(
            "SELECT min(id)::int8 FROM account_sequence_chain WHERE company_id = {}",
            w.a
        ))
        .await;
    let next = w
        .scalar(&format!(
            "SELECT next_number::int8 FROM account_sequence_chain WHERE id = {chain}"
        ))
        .await;
    for (role, uid) in [
        ("read-only accounting", w.u.readonly),
        ("accountant", w.u.accountant),
        ("finance manager", w.u.manager),
    ] {
        let r = w
            .rpc(
                uid,
                "account.sequence.chain/read",
                json!({"ids": [chain], "fields": ["next_number"]}),
            )
            .await;
        succeeded(&r, &format!("{role}: read of a number chain"));
        let r = w
            .rpc(
                uid,
                "account.sequence.chain/write",
                json!({"ids": [chain], "vals": {"next_number": 1}}),
            )
            .await;
        refused(&r, &format!("{role}: write on a number chain"), MARK_B);
        let r = w
            .rpc(
                uid,
                "account.sequence.chain/unlink",
                json!({"ids": [chain]}),
            )
            .await;
        refused(&r, &format!("{role}: delete of a number chain"), MARK_B);
        let journal = w
            .scalar(&format!(
                "SELECT journal_id::int8 FROM account_sequence_chain WHERE id = {chain}"
            ))
            .await;
        let never = format!(
            "SELECT count(*)::int8 FROM account_sequence_chain WHERE journal_id = {journal} \
             AND company_id = {} AND kind = 'document' AND period_key = 'never'",
            w.a
        );
        assert_eq!(
            w.scalar(&never).await,
            0,
            "{role}: a number chain exists before the create"
        );
        let r = w
            .rpc(uid, "account.sequence.chain/create", json!({"vals_list": [{"journal_id": journal, "kind": "document", "period_key": "never", "company_id": w.a, "next_number": 1}]}))
            .await;
        refused(&r, &format!("{role}: create of a number chain"), MARK_B);
        assert_eq!(
            w.scalar(&never).await,
            0,
            "{role}: refused create left a number chain"
        );
    }
    assert_eq!(
        w.scalar(&format!(
            "SELECT next_number::int8 FROM account_sequence_chain WHERE id = {chain}"
        ))
        .await,
        next,
        "the chain is as the numbering service left it"
    );
    w.cleanup().await;
}

struct Audit {
    kind: String,
    outcome: String,
    model: Option<String>,
    method: Option<String>,
    subject: Option<i64>,
    targets: Json,
    digest_len: Option<i32>,
}

impl Audit {
    fn covers(&self, id: i64) -> bool {
        fn hit(value: &Json, id: i64) -> bool {
            match value {
                Json::Number(n) => n.as_i64() == Some(id),
                Json::Array(items) => {
                    // a run is a pair [first, last]; a plain list holds ids
                    if let [Json::Number(a), Json::Number(b)] = items.as_slice()
                        && let (Some(a), Some(b)) = (a.as_i64(), b.as_i64())
                        && a <= id
                        && id <= b
                    {
                        return true;
                    }
                    items.iter().any(|item| hit(item, id))
                }
                _ => false,
            }
        }
        hit(&self.targets, id)
    }
}

async fn audit_mark(w: &World) -> i64 {
    w.scalar("SELECT COALESCE(max(id), 0)::int8 FROM erp_event.ir_audit_entry")
        .await
}

async fn audit_rows(w: &World, after: i64) -> Vec<Audit> {
    let mut tx = w.policy.begin(SUPERUSER_ID).await.unwrap();
    let rows = tx
        .query(
            &format!(
                "SELECT entry_kind::text, outcome::text, model::text, method::text, \
                 subject_id::int8, target_ids::text, octet_length(args_digest)::int4 \
                 FROM erp_event.ir_audit_entry WHERE id > {after} ORDER BY id"
            ),
            &[],
        )
        .await
        .unwrap();
    tx.rollback().await.unwrap();
    rows.iter()
        .map(|r| Audit {
            kind: r.get(0),
            outcome: r.get(1),
            model: r.get(2),
            method: r.get(3),
            subject: r.get(4),
            targets: serde_json::from_str(&r.get::<_, String>(5)).unwrap_or(Json::Null),
            digest_len: r.get(6),
        })
        .collect()
}

fn invoice_body(reference: &str, partner: i64) -> Json {
    json!({"vals_list": [{
        "move_type": "out_invoice",
        "partner_id": partner,
        "invoice_date": "2024-01-22",
        "date": "2024-01-22",
        "ref": reference,
        "invoice_line_ids": [[0, 0, {"name": "Service", "quantity": 1, "price_unit": 250}]]
    }]})
}

/// Each financial action leaves one audit row of its own: create, post, reversal and payment
/// confirmation by the accountant; a refused action and a denied one leave attempt rows; a read
/// leaves none.
#[test]
fn each_financial_action_leaves_an_audit_row() {
    big_stack(audit_body);
}

async fn audit_body() {
    let w = world().await;
    let who = w.u.accountant;
    let mark = audit_mark(&w).await;

    let created = w
        .rpc(
            who,
            "account.move/create",
            invoice_body("AUDIT-1", w.ba.customer),
        )
        .await;
    succeeded(&created, "create of an invoice");
    let new = created.json[0].as_i64().expect("created id");
    let posted = w
        .rpc(who, "account.move/action_post", json!({"ids": [new]}))
        .await;
    succeeded(&posted, "post");
    let reversed = w
        .rpc(who, "account.move/action_reverse", json!({"ids": [new]}))
        .await;
    succeeded(&reversed, "reversal");
    let paid = w
        .rpc(
            who,
            "account.payment/action_post",
            json!({"ids": [w.a_pays[0]]}),
        )
        .await;
    succeeded(&paid, "payment confirmation");
    // a posted entry goes back to draft only under a company policy that is off by default
    let before = company_snapshot(&w, w.a).await;
    let reset = w
        .rpc(who, "account.move/button_draft", json!({"ids": [new]}))
        .await;
    refused_as(
        &reset,
        "reset to draft of a posted invoice",
        MARK_B,
        USER_ERROR,
    );
    assert!(
        reset
            .text
            .contains("You cannot reset to draft the posted entry"),
        "{reset:?}"
    );
    assert_eq!(
        w.move_state(new).await,
        "posted",
        "the refused reset leaves the invoice posted"
    );
    assert_eq!(company_snapshot(&w, w.a).await, before);
    // another company's draft is out of reach
    let denied = w
        .rpc(
            who,
            "account.move/write",
            json!({"ids": [w.b_draft], "vals": {"ref": "x"}}),
        )
        .await;
    refused(&denied, "write on the other company's draft", MARK_B);
    assert_eq!(w.move_ref(w.b_draft).await, format!("{MARK_B}-DRAFT"));
    // a read leaves no row
    let read = w
        .rpc(
            who,
            "account.move/read",
            json!({"ids": [new], "fields": ["name"]}),
        )
        .await;
    succeeded(&read, "read");

    let rows = audit_rows(&w, mark).await;
    let summary: Vec<(String, String, String, String)> = rows
        .iter()
        .map(|r| {
            (
                r.kind.clone(),
                r.outcome.clone(),
                r.model.clone().unwrap_or_default(),
                r.method.clone().unwrap_or_default(),
            )
        })
        .collect();
    let changes: Vec<(&str, &str)> = summary
        .iter()
        .filter(|(kind, outcome, ..)| kind == "change" && outcome == "committed")
        .map(|(_, _, model, method)| (model.as_str(), method.as_str()))
        .collect();
    assert_eq!(
        changes,
        [
            ("account.move", "create"),
            ("account.move", "action_post"),
            ("account.move", "action_reverse"),
            ("account.payment", "action_post"),
        ],
        "one committed row per financial action, in order: {summary:?}"
    );
    let attempts: Vec<(&str, &str, &str)> = summary
        .iter()
        .filter(|(kind, ..)| kind == "attempt")
        .map(|(_, outcome, model, method)| (outcome.as_str(), model.as_str(), method.as_str()))
        .collect();
    assert_eq!(attempts.len(), 2, "{summary:?}");
    assert!(
        attempts[0].0 == "failed" || attempts[0].0 == "denied",
        "{summary:?}"
    );
    assert_eq!(
        (attempts[0].1, attempts[0].2),
        ("account.move", "button_draft")
    );
    assert_eq!(
        attempts[1],
        ("denied", "account.move", "write"),
        "{summary:?}"
    );
    assert_eq!(rows.len(), 6, "a read writes nothing: {summary:?}");
    for row in &rows {
        assert_eq!(row.subject, Some(who), "every row names the acting user");
        assert_eq!(
            row.digest_len,
            Some(32),
            "every row carries the argument digest"
        );
    }
    let by_method = |method: &str| {
        rows.iter()
            .find(|r| {
                r.kind == "change"
                    && r.method.as_deref() == Some(method)
                    && r.model.as_deref() == Some("account.move")
            })
            .unwrap()
    };
    assert!(
        by_method("action_post").covers(new),
        "{:?}",
        by_method("action_post").targets
    );
    assert!(
        by_method("action_reverse").covers(new),
        "{:?}",
        by_method("action_reverse").targets
    );
    let payment_row = rows
        .iter()
        .find(|r| r.model.as_deref() == Some("account.payment"))
        .unwrap();
    assert!(payment_row.covers(w.a_pays[0]), "{:?}", payment_row.targets);
    w.cleanup().await;
}

/// A keyed replay of a finance call gives one effect: create, post, payment confirmation and
/// reversal, byte for byte the same answer; a key belongs to one request; without a key a second
/// post is refused.
#[test]
fn a_keyed_replay_of_a_finance_call_has_one_effect() {
    big_stack(replay_body);
}

async fn replay_body() {
    let w = world().await;
    let who = w.u.accountant;
    let mark = audit_mark(&w).await;

    // create
    let body = invoice_body("IDEM-CREATE-1", w.ba.customer);
    let key = "018f3a1c-7b2d-7c4e-9a10-00000000b701";
    let first = w.raw(who, "account.move/create", &body, Some(key)).await;
    assert_eq!(first.status(), 200, "{:?}", Reply::of(&first));
    assert!(!first.replayed());
    let again = w.raw(who, "account.move/create", &body, Some(key)).await;
    assert!(again.replayed(), "the second call is a replay");
    assert_eq!(again.status(), first.status());
    assert_eq!(again.body(), first.body(), "same bytes");
    assert_eq!(
        w.scalar("SELECT count(*)::int8 FROM account_move WHERE ref = 'IDEM-CREATE-1'")
            .await,
        1,
        "one invoice"
    );
    let new = Reply::of(&first).json[0].as_i64().unwrap();

    // post: one number, one posting
    let used = w.numbers_used().await;
    let post = json!({"ids": [new]});
    let key = "018f3a1c-7b2d-7c4e-9a10-00000000b702";
    let first = w
        .raw(who, "account.move/action_post", &post, Some(key))
        .await;
    assert_eq!(first.status(), 200, "{:?}", Reply::of(&first));
    let name = w
        .text_of(&format!(
            "SELECT name::text FROM account_move WHERE id = {new}"
        ))
        .await;
    for _ in 0..2 {
        let again = w
            .raw(who, "account.move/action_post", &post, Some(key))
            .await;
        assert!(again.replayed());
        assert_eq!(again.body(), first.body());
    }
    assert_eq!(w.move_state(new).await, "posted");
    assert_eq!(
        w.text_of(&format!(
            "SELECT name::text FROM account_move WHERE id = {new}"
        ))
        .await,
        name,
        "the number did not change"
    );
    assert_eq!(w.numbers_used().await, used + 1, "one number handed out");
    // without a key the second post is refused by name
    let unkeyed = w.rpc(who, "account.move/action_post", post.clone()).await;
    refused_as(&unkeyed, "second post without a key", MARK_B, USER_ERROR);
    assert!(
        unkeyed.text.contains("cannot be posted again"),
        "{unkeyed:?}"
    );
    assert_eq!(w.numbers_used().await, used + 1);
    assert_eq!(w.move_state(new).await, "posted");
    assert_eq!(
        w.text_of(&format!(
            "SELECT name::text FROM account_move WHERE id = {new}"
        ))
        .await,
        name
    );

    // a payment confirmation
    let pay = json!({"ids": [w.a_pays[0]]});
    let key = "018f3a1c-7b2d-7c4e-9a10-00000000b703";
    let first = w
        .raw(who, "account.payment/action_post", &pay, Some(key))
        .await;
    assert_eq!(first.status(), 200, "{:?}", Reply::of(&first));
    let state = w
        .text_of(&format!(
            "SELECT state::text FROM account_payment WHERE id = {}",
            w.a_pays[0]
        ))
        .await;
    let again = w
        .raw(who, "account.payment/action_post", &pay, Some(key))
        .await;
    assert!(again.replayed());
    assert_eq!(again.body(), first.body());
    assert_eq!(
        w.scalar(&format!(
            "SELECT count(*)::int8 FROM account_move WHERE origin_payment_id = {}",
            w.a_pays[0]
        ))
        .await,
        1,
        "one entry for the payment"
    );
    assert_eq!(
        w.text_of(&format!(
            "SELECT state::text FROM account_payment WHERE id = {}",
            w.a_pays[0]
        ))
        .await,
        state
    );

    // a reversal
    let moves_before = w.scalar("SELECT count(*)::int8 FROM account_move").await;
    let key = "018f3a1c-7b2d-7c4e-9a10-00000000b704";
    let first = w
        .raw(who, "account.move/action_reverse", &post, Some(key))
        .await;
    assert_eq!(first.status(), 200, "{:?}", Reply::of(&first));
    let again = w
        .raw(who, "account.move/action_reverse", &post, Some(key))
        .await;
    assert!(again.replayed());
    assert_eq!(again.body(), first.body());
    assert_eq!(
        w.scalar("SELECT count(*)::int8 FROM account_move").await,
        moves_before + 1,
        "one reversal entry"
    );

    // a key belongs to one request: the same key for another draft is refused and posts nothing
    let key = "018f3a1c-7b2d-7c4e-9a10-00000000b705";
    let one = json!({"ids": [w.a_drafts[0]]});
    let other = json!({"ids": [w.a_drafts[1]]});
    let first = w
        .raw(who, "account.move/action_post", &one, Some(key))
        .await;
    assert_eq!(first.status(), 200, "{:?}", Reply::of(&first));
    let reused = Reply::of(
        &w.raw(who, "account.move/action_post", &other, Some(key))
            .await,
    );
    assert_eq!(
        reused.json["name"], "erp.idempotency_mismatch",
        "{reused:?}"
    );
    assert_eq!(reused.status, 422, "{reused:?}");
    assert_eq!(w.move_state(w.a_drafts[1]).await, "draft");

    // the audit trail has one committed row for each keyed action that ran
    let rows = audit_rows(&w, mark).await;
    let committed = |method: &str, model: &str| {
        rows.iter()
            .filter(|r| {
                r.kind == "change"
                    && r.outcome == "committed"
                    && r.method.as_deref() == Some(method)
                    && r.model.as_deref() == Some(model)
            })
            .count()
    };
    assert_eq!(committed("create", "account.move"), 1);
    assert_eq!(
        committed("action_post", "account.move"),
        2,
        "the new invoice and the first draft"
    );
    assert_eq!(committed("action_post", "account.payment"), 1);
    assert_eq!(committed("action_reverse", "account.move"), 1);
    w.cleanup().await;
}

/// Two connections at once: the same key gives one posting and one number; two unkeyed posts of
/// one draft give one posting and one refusal.
#[test]
fn concurrent_posts_of_one_draft_have_one_effect() {
    big_stack(concurrent_body);
}

async fn concurrent_body() {
    let w = world().await;
    let who = w.u.accountant;
    let mark = audit_mark(&w).await;

    // the same key, twice at once
    let used = w.numbers_used().await;
    let draft = w.a_drafts[0];
    let post = json!({"ids": [draft]});
    let key = "018f3a1c-7b2d-7c4e-9a10-00000000b711";
    let (one, two) = tokio::join!(
        w.raw(who, "account.move/action_post", &post, Some(key)),
        w.raw(who, "account.move/action_post", &post, Some(key)),
    );
    let (one, two) = (Reply::of(&one), Reply::of(&two));
    assert!(
        one.status == 200 || two.status == 200,
        "one of the two runs: {one:?} / {two:?}"
    );
    for reply in [&one, &two] {
        // a duplicate that met the claim of the first may be told to come back
        assert!(reply.status == 200 || reply.status == 409, "{reply:?}");
        if reply.status == 409 {
            assert_eq!(
                reply.json["name"], "erp.idempotency_in_progress",
                "{reply:?}"
            );
        }
    }
    if one.status == 200 && two.status == 200 {
        assert_eq!(one.text, two.text, "the replay is the stored answer");
    }
    // the late caller retries and gets the stored answer
    let retry = w
        .raw(who, "account.move/action_post", &post, Some(key))
        .await;
    assert_eq!(retry.status(), 200, "{:?}", Reply::of(&retry));
    assert_eq!(w.move_state(draft).await, "posted");
    assert_eq!(
        w.numbers_used().await,
        used + 1,
        "one number for one posting"
    );
    let rows = audit_rows(&w, mark).await;
    assert_eq!(
        rows.iter()
            .filter(|r| r.kind == "change"
                && r.method.as_deref() == Some("action_post")
                && r.covers(draft))
            .count(),
        1,
        "one committed row"
    );

    // two different calls for one draft: exactly one posts
    let used = w.numbers_used().await;
    let draft = w.a_drafts[1];
    let post = json!({"ids": [draft]});
    let (one, two) = tokio::join!(
        w.raw(who, "account.move/action_post", &post, None),
        w.raw(w.u.manager, "account.move/action_post", &post, None),
    );
    let (one, two) = (Reply::of(&one), Reply::of(&two));
    let wins = [&one, &two].iter().filter(|r| r.status == 200).count();
    assert_eq!(wins, 1, "exactly one post wins: {one:?} / {two:?}");
    let loser = if one.status == 200 { &two } else { &one };
    assert_eq!(loser.status, 422, "{loser:?}");
    assert_eq!(loser.json["name"], USER_ERROR, "{loser:?}");
    assert!(loser.text.contains("cannot be posted again"), "{loser:?}");
    assert_eq!(w.move_state(draft).await, "posted");
    assert_eq!(
        w.numbers_used().await,
        used + 1,
        "one number for one posting"
    );
    w.cleanup().await;
}

/// Attachments of a finance document follow the document: a user of the other company, and a
/// user without an accounting group, can neither attach to it nor read, move or delete what is
/// attached; nobody attaches to a document of another company.
#[test]
fn attachments_of_finance_documents_follow_the_documents_company() {
    big_stack(attachment_body);
}

async fn attachment_body() {
    let w = world().await;
    let a_user = w.u.accountant;
    let b_user = w.u.db_accountant;
    let on = |model: &str, id: i64, name: &str| json!({"vals_list": [{"name": name, "res_model": model, "res_id": id}]});
    // an accountant attaches to the documents of their own company
    let mine = w
        .rpc(
            a_user,
            "ir.attachment/create",
            on("account.move", w.a_inv, "own-invoice.txt"),
        )
        .await;
    succeeded(&mine, "attach to an own invoice");
    let mine = mine.json[0].as_i64().unwrap();
    let theirs = w
        .rpc(
            b_user,
            "ir.attachment/create",
            on("account.move", w.b_inv, "other-invoice.txt"),
        )
        .await;
    succeeded(
        &theirs,
        "attach to the invoice of company B by its own accountant",
    );
    let theirs = theirs.json[0].as_i64().unwrap();
    assert_ne!(mine, theirs);

    // and not to another company's documents, nor without an accounting group
    let before = w.scalar("SELECT count(*)::int8 FROM ir_attachment").await;
    for (role, uid, id) in [
        ("accountant to company B", a_user, w.b_inv),
        ("accountant to company B draft", a_user, w.b_draft),
        ("company B accountant to company A", b_user, w.a_inv),
        ("auditor to company B", w.u.auditor, w.b_inv),
        ("no accounting role to company A", w.u.sales, w.a_inv),
        ("read-only accounting to company A", w.u.readonly, w.a_inv),
    ] {
        let r = w
            .rpc(
                uid,
                "ir.attachment/create",
                on("account.move", id, "refused.txt"),
            )
            .await;
        refused(&r, &format!("attach, {role}"), MARK_B);
    }
    assert_eq!(
        w.scalar("SELECT count(*)::int8 FROM ir_attachment").await,
        before,
        "no refused attachment was stored"
    );

    // the other company's user reads, moves or deletes nothing of it
    for (role, uid, file, secret) in [
        ("company B accountant", b_user, mine, MARK_A),
        ("accountant", a_user, theirs, MARK_B),
        ("no accounting role", w.u.sales, mine, MARK_A),
    ] {
        let r = w
            .rpc(
                uid,
                "ir.attachment/read",
                json!({"ids": [file], "fields": ["name"]}),
            )
            .await;
        refused(
            &r,
            &format!("{role}: read of the attachment of another company's document"),
            secret,
        );
        let r = w
            .rpc(
                uid,
                "ir.attachment/write",
                json!({"ids": [file], "vals": {"name": "renamed.txt"}}),
            )
            .await;
        refused(&r, &format!("{role}: rename"), secret);
        let original = if file == mine {
            "own-invoice.txt"
        } else {
            "other-invoice.txt"
        };
        assert_eq!(
            w.text_of(&format!(
                "SELECT name::text FROM ir_attachment WHERE id = {file}"
            ))
            .await,
            original,
            "{role}: refused rename changed the attachment name"
        );
        let r = w
            .rpc(uid, "ir.attachment/unlink", json!({"ids": [file]}))
            .await;
        refused(&r, &format!("{role}: delete"), secret);
    }
    // an own attachment cannot be moved onto the other company's document
    let r = w
        .rpc(
            a_user,
            "ir.attachment/write",
            json!({"ids": [mine], "vals": {"res_id": w.b_inv}}),
        )
        .await;
    refused(&r, "rebinding to the other company's invoice", MARK_B);
    assert_eq!(
        w.scalar(&format!(
            "SELECT res_id::int8 FROM ir_attachment WHERE id = {mine}"
        ))
        .await,
        w.a_inv
    );
    assert_eq!(
        w.text_of(&format!(
            "SELECT name::text FROM ir_attachment WHERE id = {theirs}"
        ))
        .await,
        "other-invoice.txt"
    );
    // the creator still reads their own
    let r = w
        .rpc(
            a_user,
            "ir.attachment/read",
            json!({"ids": [mine], "fields": ["name"]}),
        )
        .await;
    succeeded(&r, "the creator reads their attachment");
    w.cleanup().await;
}

/// The invoice print follows the role and the company of the document: every accounting role
/// prints the documents of its own company, a user without an accounting group and a user of the
/// other company print nothing of it.
#[test]
fn the_invoice_print_follows_the_role_and_the_company_of_the_document() {
    big_stack(print_body);
}

async fn print_access(
    orm: &Orm,
    uid: i64,
    company: i64,
    ids: &[i64],
) -> std::result::Result<(), Error> {
    let mut tx = orm
        .begin_with(
            erp_orm::UserId::new(uid).unwrap(),
            Context::new().with_company_id(company),
        )
        .await
        .unwrap();
    let result = async {
        let action = erp_addon_base::report_print::find(&mut tx, "account.report_invoice").await?;
        erp_addon_base::report_print::check_records(&mut tx, &action, None, ids).await?;
        erp_addon_base::report_print::prepare(&mut tx, &action, ids)
            .await
            .map(|_| ())
    }
    .await;
    tx.rollback().await.unwrap();
    result
}

async fn print_body() {
    let w = world().await;
    for (role, uid) in [
        ("read-only accounting", w.u.readonly),
        ("auditor", w.u.auditor),
        ("AR user", w.u.ar),
        ("accountant", w.u.accountant),
        ("finance manager", w.u.manager),
    ] {
        print_access(&w.policy, uid, w.a, &[w.a_inv])
            .await
            .unwrap_or_else(|e| panic!("{role} prints an own invoice: {e:?}"));
        let refusal = print_access(&w.policy, uid, w.a, &[w.b_inv])
            .await
            .expect_err(&format!(
                "{role} must not print the other company's invoice"
            ));
        assert_eq!(refusal.kind(), ErrorKind::Access, "{role}: {refusal:?}");
        assert!(!refusal.message().contains(MARK_B), "{role}");
    }
    let refusal = print_access(&w.policy, w.u.sales, w.a, &[w.a_inv])
        .await
        .expect_err("no accounting role prints no invoice");
    assert_eq!(refusal.kind(), ErrorKind::Access, "{refusal:?}");
    for uid in [w.u.db_accountant, w.u.db_exporter] {
        print_access(&w.policy, uid, w.b, &[w.b_inv])
            .await
            .unwrap_or_else(|e| panic!("company B accountant prints an own invoice: {e:?}"));
        let refusal = print_access(&w.policy, uid, w.b, &[w.a_inv])
            .await
            .expect_err("company B accountant must not print company A's invoice");
        assert_eq!(refusal.kind(), ErrorKind::Access, "{refusal:?}");
        assert!(!refusal.message().contains(MARK_A));
    }
    let _ = (&w.bb, &w.a_bank, &w.orm);
    w.cleanup().await;
}

/// The multi-company admin holds the accounting administrator group, so it reads and posts as the
/// accountant does in each company it is active in; the active companies of a request bound it.
#[test]
fn the_multi_company_admin_is_bounded_by_the_active_companies() {
    big_stack(admin_body);
}

async fn admin_body() {
    let w = world().await;
    let who = w.u.admin;
    let a_only = [w.a];
    let b_only = [w.b];
    let both = [w.a, w.b];
    let read = |id: i64, companies: &[i64]| json!({"ids": [id], "fields": ["name", "ref"], "context": {"allowed_company_ids": companies}});
    let list = |companies: &[i64]| json!({"domain": [], "fields": ["id"], "context": {"allowed_company_ids": companies}});

    let r = w
        .rpc(who, "account.move/read", read(w.a_inv, &a_only))
        .await;
    succeeded(&r, "admin active in A reads an A invoice");
    assert!(r.text.contains(MARK_A), "{r:?}");
    let r = w
        .rpc(who, "account.move/read", read(w.b_inv, &a_only))
        .await;
    refused(&r, "admin active in A reads a B invoice", MARK_B);
    let r = w
        .rpc(who, "account.move/read", read(w.a_inv, &b_only))
        .await;
    refused(&r, "admin active in B reads an A invoice", MARK_A);
    let r = w
        .rpc(who, "account.move/read", read(w.b_inv, &b_only))
        .await;
    succeeded(&r, "admin active in B reads a B invoice");
    assert!(r.text.contains(MARK_B), "{r:?}");

    let a_moves = w
        .column(&format!(
            "SELECT id::int8 FROM account_move WHERE company_id = {} ORDER BY id",
            w.a
        ))
        .await;
    let b_moves = w
        .column(&format!(
            "SELECT id::int8 FROM account_move WHERE company_id = {} ORDER BY id",
            w.b
        ))
        .await;
    let r = w.rpc(who, "account.move/search_read", list(&a_only)).await;
    succeeded(&r, "admin active in A lists moves");
    assert_eq!(record_ids(&r), a_moves, "the list is company A's");
    let r = w.rpc(who, "account.move/search_read", list(&both)).await;
    succeeded(&r, "admin active in both lists moves");
    let mut all = a_moves;
    all.extend(b_moves);
    all.sort_unstable();
    assert_eq!(record_ids(&r), all, "the list is both companies'");

    let r = w
        .rpc(
            who,
            "account.move/write",
            json!({"ids": [w.b_draft], "vals": {"ref": "tampered"}, "context": {"allowed_company_ids": a_only}}),
        )
        .await;
    refused(&r, "admin active in A writes a B draft", MARK_B);
    assert_eq!(w.move_ref(w.b_draft).await, format!("{MARK_B}-DRAFT"));
    let r = w
        .rpc(
            who,
            "account.move/action_post",
            json!({"ids": [w.b_draft], "context": {"allowed_company_ids": a_only}}),
        )
        .await;
    refused(&r, "admin active in A posts a B draft", MARK_B);
    assert_eq!(
        w.move_state(w.b_draft).await,
        "draft",
        "the B draft is untouched"
    );
    // Settings administration implies access administration, which allows export, but only
    // of records readable in this request's selection.
    for (active, inactive, own, other) in [
        (w.a, w.b_inv, w.a_inv, MARK_B),
        (w.b, w.a_inv, w.b_inv, MARK_A),
    ] {
        let export = |id: i64| json!({"ids": [id], "fields_to_export": ["ref"], "context": {"allowed_company_ids": [active]}});
        let r = w
            .rpc(who, "account.move/export_data", export(inactive))
            .await;
        refused(&r, "admin exports an inactive company's invoice", other);
        let r = w.rpc(who, "account.move/export_data", export(own)).await;
        succeeded(&r, "admin exports an active company's invoice");
        assert!(r.text.contains(if active == w.a { MARK_A } else { MARK_B }));
        assert!(!r.text.contains(other), "{r:?}");
    }
    let r = w
        .rpc(
            who,
            "account.move/action_post",
            json!({"ids": [w.a_drafts[0]], "context": {"allowed_company_ids": a_only}}),
        )
        .await;
    succeeded(&r, "admin active in A posts an A draft");
    assert_eq!(w.move_state(w.a_drafts[0]).await, "posted");
    w.cleanup().await;
}

/// The AP clerk, a user of the AR group, books vendor bills in the own company and nowhere else.
#[test]
fn the_ap_clerk_books_vendor_bills_in_the_own_company_only() {
    big_stack(ap_body);
}

async fn ap_body() {
    let w = world().await;
    let ap = w.u.ap;
    let created = w
        .rpc(
            ap,
            "account.move/create",
            json!({"vals_list": [{
                "move_type": "in_invoice",
                "partner_id": w.ba.vendor,
                "invoice_date": "2024-01-22",
                "date": "2024-01-22",
                "ref": "AP-BILL-1",
                "invoice_line_ids": [[0, 0, {"name": "Supplies", "quantity": 1, "price_unit": 300}]]
            }]}),
        )
        .await;
    succeeded(
        &created,
        "AP clerk creates a vendor bill in the own company",
    );
    let bill = created.json[0].as_i64().expect("created id");
    assert_eq!(w.move_state(bill).await, "draft");
    for (role, uid) in [("purchasing", w.u.purchase), ("company B AP", w.u.db_ap)] {
        let r = w
            .rpc(uid, "account.move/action_post", json!({"ids": [bill]}))
            .await;
        refused(&r, &format!("{role}: post an A vendor bill"), "AP-BILL-1");
        assert_eq!(w.move_state(bill).await, "draft", "{role}");
    }
    let posted = w
        .rpc(ap, "account.move/action_post", json!({"ids": [bill]}))
        .await;
    succeeded(&posted, "AP clerk posts the own vendor bill");
    assert_eq!(w.move_state(bill).await, "posted");
    assert_eq!(w.move_ref(bill).await, "AP-BILL-1");
    assert_eq!(
        w.scalar(&format!(
            "SELECT count(*) FROM account_move WHERE id = {bill} AND move_type = 'in_invoice' \
             AND company_id = {} AND partner_id = {}",
            w.a, w.ba.vendor
        ))
        .await,
        1,
        "the posted document is company A's vendor bill"
    );

    let r = w
        .rpc(
            ap,
            "account.move/read",
            json!({"ids": [w.b_inv], "fields": ["name"]}),
        )
        .await;
    refused(&r, "AP clerk reads a B invoice", MARK_B);
    let r = w
        .rpc(
            ap,
            "account.move/write",
            json!({"ids": [w.b_draft], "vals": {"ref": "tampered"}}),
        )
        .await;
    refused(&r, "AP clerk writes a B draft", MARK_B);
    assert_eq!(w.move_ref(w.b_draft).await, format!("{MARK_B}-DRAFT"));
    let r = w
        .rpc(
            w.u.db_ap,
            "account.move/action_post",
            json!({"ids": [w.a_drafts[4]]}),
        )
        .await;
    refused(&r, "company B AP clerk posts an A draft", MARK_A);
    assert_eq!(w.move_state(w.a_drafts[4]).await, "draft");
    assert_eq!(w.move_state(w.b_draft).await, "draft");
    w.cleanup().await;
}

/// The POS manager lists the journals of its own company and no account entries.
#[test]
fn the_pos_manager_sees_the_journals_of_its_own_company_only() {
    big_stack(pos_body);
}

async fn pos_body() {
    let w = world().await;
    let journals = |company: i64| {
        format!("SELECT id::int8 FROM account_journal WHERE company_id = {company} ORDER BY id")
    };
    let a_journals = w.column(&journals(w.a)).await;
    let b_journals = w.column(&journals(w.b)).await;
    let r = w
        .rpc(
            w.u.pos,
            "account.journal/search_read",
            json!({"domain": [], "fields": ["id"]}),
        )
        .await;
    succeeded(&r, "POS manager lists the journals");
    let seen = record_ids(&r);
    assert!(!seen.is_empty(), "the register's journals are listed");
    assert!(
        seen.iter().all(|id| a_journals.contains(id)),
        "{seen:?} is not company A's {a_journals:?}"
    );
    assert!(
        seen.iter().all(|id| !b_journals.contains(id)),
        "{seen:?} holds a journal of company B"
    );
    let r = w
        .rpc(
            w.u.pos,
            "account.move/search_read",
            json!({"domain": [], "fields": ["id"]}),
        )
        .await;
    refused(&r, "POS manager lists the entries", MARK_B);
    w.cleanup().await;
}
