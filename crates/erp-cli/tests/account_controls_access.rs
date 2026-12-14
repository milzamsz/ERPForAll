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
//! Role classes: the AR user, the accountant and the finance manager hold
//! `account.group_account_user` or `account.group_account_manager`; the read-only and auditor
//! classes hold `account.group_account_readonly`, the auditor also `base.group_auditor`; the
//! sales, purchase and warehouse classes are modelled as internal users with no accounting group
//! (those applications are not installed here); a company B accountant belongs to the other
//! company. Export needs `base.group_allow_export`.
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
use erp_sdk::prelude::*;
use erp_sdk::serde_json::{self, Value as Json, json};
use erp_sdk::{Command, Context, ErrorKind, Orm, SUPERUSER_ID};
use erp_testkit::TestDb;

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

/// One user per role class. `a_*` users belong to company A only, `b_*` users to company B only.
struct Users {
    /// Sales, purchase and warehouse classes: internal users with no accounting group.
    sales: i64,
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

async fn world() -> World {
    let (db, orm) = install().await;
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

    // the user rules ask for an administrator before other users are created
    let system = xml_id(&mut tx, "base", "group_system").await;
    user(&mut tx, "ctl-admin", a, &[system]).await;
    let full = xml_id(&mut tx, "account", "group_account_user").await;
    let readonly = xml_id(&mut tx, "account", "group_account_readonly").await;
    let chief = xml_id(&mut tx, "account", "group_account_manager").await;
    let auditor = xml_id(&mut tx, "base", "group_auditor").await;
    let export = xml_id(&mut tx, "base", "group_allow_export").await;
    let u = Users {
        sales: user(&mut tx, "ctl-sales", a, &[]).await,
        readonly: user(&mut tx, "ctl-readonly", a, &[readonly]).await,
        ar: user(&mut tx, "ctl-ar", a, &[full]).await,
        accountant: user(&mut tx, "ctl-accountant", a, &[full]).await,
        manager: user(&mut tx, "ctl-manager", a, &[chief]).await,
        auditor: user(&mut tx, "ctl-auditor", a, &[auditor, readonly]).await,
        exporter: user(&mut tx, "ctl-exporter", a, &[full, export]).await,
        db_accountant: user(&mut tx, "ctl-db-accountant", b, &[full]).await,
        db_exporter: user(&mut tx, "ctl-db-exporter", b, &[full, export]).await,
        db_sales: user(&mut tx, "ctl-db-sales", b, &[]).await,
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

/// A refusal: a 4xx answer that carries nothing of `secret`.
#[track_caller]
fn refused_any(reply: &Reply, what: &str, secret: &str) {
    assert!(
        (400..500).contains(&reply.status),
        "{what} must be refused, got {reply:?}"
    );
    assert!(
        !reply.text.contains(secret),
        "{what}: the refusal leaks the other company: {reply:?}"
    );
}

/// A refusal named `name` in the body.
#[track_caller]
fn refused_as(reply: &Reply, what: &str, secret: &str, name: &str) {
    refused_any(reply, what, secret);
    assert_eq!(
        reply.json["name"], name,
        "{what}: wrong kind of refusal: {reply:?}"
    );
}

/// An access refusal: 403 and an access error.
#[track_caller]
fn refused(reply: &Reply, what: &str, secret: &str) {
    refused_as(reply, what, secret, ACCESS_ERROR);
    assert_eq!(reply.status, 403, "{what}: {reply:?}");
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
        (
            "no accounting role (sales, purchase, warehouse)",
            w.u.sales,
            false,
            false,
        ),
        ("read-only accounting", w.u.readonly, true, false),
        ("AR user", w.u.ar, true, false),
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
        ("company B, no accounting role", w.u.db_sales, false, false),
        (
            "company B, read-only accounting",
            w.u.db_readonly,
            true,
            false,
        ),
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
    // no accounting group: the documents are out of reach even inside the company
    let r = w
        .rpc(
            w.u.sales,
            "account.move/read",
            json!({"ids": [w.a_inv], "fields": ["name"]}),
        )
        .await;
    refused(&r, "no accounting role: read of an own move", MARK_A);
    let r = w
        .rpc(
            w.u.sales,
            "account.move/create",
            json!({"vals_list": [{"move_type": "entry"}]}),
        )
        .await;
    refused(&r, "no accounting role: create", MARK_A);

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
    assert_eq!(w.move_state(w.a_drafts[4]).await, "draft");
    assert_eq!(
        w.text_of(&format!(
            "SELECT ref FROM account_move WHERE id = {}",
            w.a_drafts[4]
        ))
        .await,
        format!("{MARK_A}-DRAFT-4")
    );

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
        let r = w
            .rpc(uid, "account.move/action_post", json!({"ids": [draft]}))
            .await;
        succeeded(&r, &format!("{role}: post of an own draft"));
        assert_eq!(w.move_state(draft).await, "posted", "{role}");
        // a posted entry is not rewritten through the same door
        let r = w
            .rpc(uid, "account.move/unlink", json!({"ids": [draft]}))
            .await;
        refused_any(&r, &format!("{role}: delete of a posted entry"), MARK_B);
        assert_eq!(w.move_state(draft).await, "posted", "{role}");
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
        let r = w
            .rpc(uid, "account.sequence.chain/create", json!({"vals_list": [{"journal_id": journal, "kind": "document", "period_key": "never", "company_id": w.a, "next_number": 1}]}))
            .await;
        refused(&r, &format!("{role}: create of a number chain"), MARK_B);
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
    let reset = w
        .rpc(who, "account.move/button_draft", json!({"ids": [new]}))
        .await;
    assert!((400..500).contains(&reset.status), "{reset:?}");
    // another company's draft is out of reach
    let denied = w
        .rpc(
            who,
            "account.move/write",
            json!({"ids": [w.b_draft], "vals": {"ref": "x"}}),
        )
        .await;
    refused(&denied, "write on the other company's draft", MARK_B);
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
    assert!((400..500).contains(&unkeyed.status), "{unkeyed:?}");
    assert!(
        unkeyed.text.contains("cannot be posted again"),
        "{unkeyed:?}"
    );
    assert_eq!(w.numbers_used().await, used + 1);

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
