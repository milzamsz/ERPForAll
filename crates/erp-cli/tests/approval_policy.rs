// SPDX-License-Identifier: MIT OR Apache-2.0
//! Approval policy revisions on an installed `base` with the real access policy (slice
//! T2): default data, who may write, immutability, the write-time refusals, B8's
//! specificity order and B7's eligible set.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "integration assertions"
)]

use std::path::{Path, PathBuf};
use std::sync::Arc;

use erp_addon_base::ir_approval_policy::{
    ApprovalCall, PolicyOutcome, PolicyRevisionId, eligible_approvers, resolve,
};
use erp_fields::{Cell, Error, ErrorKind, RecId, Value};
use erp_modules::{
    AddonIndex,
    system::{InitOptions, ModuleSystem},
};
use erp_orm::{
    Command, CompanyId, Env, Operation, Orm, RawVals, SUPERUSER_ID, Transaction, UserId,
};
use erp_security::{resolver::Resolver, source::PolicySource};
use erp_testkit::TestDb;

const MODEL: &str = "ir.approval.policy";

#[path = "support/approval_limits.rs"]
mod approval_limits;

/// On a 16 MiB stack: the ORM's create and write chains overflow the default test thread stack in
/// unoptimized builds (the pattern of `base_company_branches.rs`).
fn run<F: std::future::Future<Output = ()>>(test: impl FnOnce() -> F + Send + 'static) {
    std::thread::Builder::new()
        .stack_size(16 * 1024 * 1024)
        .spawn(move || {
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()
                .unwrap()
                .block_on(test());
        })
        .unwrap()
        .join()
        .unwrap();
}

fn repo_addons() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .join("addons")
}

struct Fixture {
    db: TestDb,
    _system: ModuleSystem,
    /// The installed ORM without the access engine.
    setup: Orm,
    /// An ORM with the real access policy, read when it was built ([`Fixture::refresh`]).
    orm: Orm,
    main: i64,
    group_user: i64,
    group_system: i64,
}

async fn xmlid(tx: &mut Transaction, name: &str) -> i64 {
    tx.query(
        "SELECT res_id::int8 FROM ir_model_data WHERE module='base' AND name=$1",
        &[&name],
    )
    .await
    .unwrap()[0]
        .get(0)
}

async fn fixture() -> Fixture {
    let db = TestDb::create().await.unwrap();
    let mut index = AddonIndex::new(true);
    index.add_dev_path(repo_addons());
    let identities = index
        .discover_entries()
        .unwrap()
        .into_iter()
        .map(|(name, entry)| {
            let snapshot = erp_modules::artifact_identity::ArtifactSnapshot::capture(
                name.as_str(),
                Path::new(entry.source_location()),
            )
            .unwrap();
            (name, snapshot.digest().to_owned())
        })
        .collect();
    let system = ModuleSystem::builder(db.pool().clone(), index)
        .native_artifact_identities(identities)
        // every discovered native addon's code is linked; only base is installed
        .code([&erp_addon_base::ADDON, &erp_addon_uom::ADDON])
        .require_core_tables(erp_addon_base::partner_hierarchy::core_tables())
        .require_core_tables(erp_security::auth::core_tables())
        .build()
        .unwrap();
    let init = system
        .initialize(InitOptions::new().with_skip_auto_install(true))
        .await
        .unwrap();
    assert!(init.post_commit.is_clean(), "{:?}", init.post_commit);
    assert!(init.data_notices.is_empty(), "{:?}", init.data_notices);
    let setup = init.orm.clone();
    let orm = policy_orm(&db, &setup).await;
    let mut tx = setup.begin(SUPERUSER_ID).await.unwrap();
    let main = xmlid(&mut tx, "main_company").await;
    let group_user = xmlid(&mut tx, "group_user").await;
    let group_system = xmlid(&mut tx, "group_system").await;
    tx.rollback().await.unwrap();
    Fixture {
        db,
        _system: system,
        setup,
        orm,
        main,
        group_user,
        group_system,
    }
}

async fn policy_orm(db: &TestDb, setup: &Orm) -> Orm {
    let source = PolicySource::build(Arc::clone(setup.registry()), db.pool().clone())
        .await
        .unwrap();
    let provider: Arc<dyn erp_orm::PolicyProvider> = Arc::new(source);
    Orm::builder(Arc::clone(setup.registry()), db.pool().clone())
        .require_core_tables(erp_addon_base::partner_hierarchy::core_tables())
        .require_core_tables(erp_security::auth::core_tables())
        .resolver(Resolver::for_registry(setup.registry()).unwrap())
        .policy(provider)
        // the impersonation case switches an administrator to the clerk (A4)
        .impersonate_capability(&erp_security::principal::PRINCIPAL_IMPERSONATE)
        .impls(erp_modules::base_models::IMPLS.iter().copied())
        .constraints(erp_modules::base_models::CONSTRAINTS.iter().copied())
        .unlink_hook(erp_data::model_data::UNLINK_HOOK)
        .build()
        .unwrap()
}

/// (xml id, noupdate, active, all companies, kind, effect, wildcard, outcome, approvers)
type DefaultRow = (String, bool, bool, bool, String, String, bool, String, i64);

fn ids(ids: &[i64]) -> Vec<RecId> {
    ids.iter()
        .map(|id| RecId::from_real(*id).unwrap())
        .collect()
}

impl Fixture {
    /// An internal user in `companies` (the first is its default) holding `groups`.
    async fn user(&self, login: &str, companies: &[i64], groups: &[i64]) -> i64 {
        let mut tx = erp_testkit::begin_audited_fixture(&self.setup, SUPERUSER_ID)
            .await
            .unwrap();
        let created = tx
            .env()
            .records("res.users")
            .unwrap()
            .create(
                &mut tx,
                vec![
                    RawVals::new()
                        .set_cell("name", Cell::Str(login.into()))
                        .set_cell("login", Cell::Str(login.into()))
                        .set_cell("company_id", Cell::Id(companies[0]))
                        .set_commands("company_ids", [Command::Set(ids(companies))])
                        .set_commands("group_ids", [Command::Set(ids(groups))]),
                ],
            )
            .await
            .unwrap();
        tx.commit().await.unwrap();
        created.ids()[0]
    }

    async fn record(&self, model: &str, vals: RawVals) -> i64 {
        let mut tx = self.setup.begin(SUPERUSER_ID).await.unwrap();
        let created = tx
            .env()
            .records(model)
            .unwrap()
            .create(&mut tx, vec![vals])
            .await
            .unwrap();
        tx.commit().await.unwrap();
        created.ids()[0]
    }

    /// A company with the main company's currency.
    async fn company(&self, name: &str) -> i64 {
        let currency: i64 = self
            .db
            .client()
            .await
            .unwrap()
            .query_one(
                "SELECT currency_id::int8 FROM res_company WHERE id = $1",
                &[&self.main],
            )
            .await
            .unwrap()
            .get(0);
        self.record(
            "res.company",
            RawVals::new()
                .set_cell("name", Cell::Str(name.into()))
                .set_cell("currency_id", Cell::Id(currency)),
        )
        .await
    }

    async fn sql(&self, sql: &str, params: &[&(dyn tokio_postgres::types::ToSql + Sync)]) {
        self.db
            .client()
            .await
            .unwrap()
            .execute(sql, params)
            .await
            .unwrap();
    }

    /// A new access policy that sees the groups and users created since the last one.
    async fn refresh(&mut self) {
        self.orm = policy_orm(&self.db, &self.setup).await;
    }

    async fn begin(&self, uid: i64) -> Transaction {
        self.orm.begin(UserId::new(uid).unwrap()).await.unwrap()
    }

    /// `vals` created by `uid` in a transaction of its own, committed when accepted.
    async fn create(&self, uid: i64, vals: RawVals) -> Result<i64, Error> {
        let mut tx = self.begin(uid).await;
        let created = tx
            .env()
            .records(MODEL)
            .unwrap()
            .create(&mut tx, vec![vals])
            .await;
        match created {
            Ok(created) => {
                tx.commit().await.unwrap();
                Ok(created.ids()[0])
            }
            Err(error) => {
                tx.rollback().await.unwrap();
                Err(error)
            }
        }
    }

    /// Activate a stored fixture directly so resolution tests can inspect stale or overlapping
    /// revisions even where the live model admission would reject them.
    async fn create_unfenced(&self, uid: i64, vals: RawVals) -> Result<i64, Error> {
        let id = self
            .create(uid, vals.set_cell("active", Cell::Bool(false)))
            .await?;
        self.sql(
            "UPDATE ir_approval_policy SET active = true WHERE id = $1",
            &[&id],
        )
        .await;
        Ok(id)
    }

    async fn write(&self, uid: i64, id: i64, vals: RawVals) -> Result<(), Error> {
        let mut tx = self.begin(uid).await;
        let records = tx.env().records(MODEL).unwrap().browse([id]).unwrap();
        let written = records.write(&mut tx, vals).await;
        match written {
            Ok(()) => tx.commit().await.map_err(|e| panic!("{e}")),
            Err(error) => {
                tx.rollback().await.unwrap();
                Err(error)
            }
        }
    }

    async fn unlink(&self, uid: i64, id: i64) -> Result<(), Error> {
        let mut tx = self.begin(uid).await;
        let records = tx.env().records(MODEL).unwrap().browse([id]).unwrap();
        let unlinked = records.unlink(&mut tx).await;
        tx.rollback().await.unwrap();
        unlinked
    }

    async fn archive(&self, uid: i64, id: i64) {
        self.write(
            uid,
            id,
            RawVals::new().set_cell("active", Cell::Bool(false)),
        )
        .await
        .unwrap();
    }

    /// `call` resolved for `uid` with the active companies `companies` (its default when empty).
    async fn resolve(
        &self,
        uid: i64,
        companies: &[i64],
        call: &ApprovalCall,
    ) -> Result<PolicyOutcome, Error> {
        let mut tx = self.begin(uid).await;
        let env = with_companies(&tx.env(), companies);
        let outcome = resolve(&env, &mut tx, call).await;
        tx.rollback().await.unwrap();
        outcome
    }
}

fn with_companies(env: &Env, companies: &[i64]) -> Env {
    if companies.is_empty() {
        return env.clone();
    }
    env.with_context([(
        "allowed_company_ids",
        Value::list(companies.iter().map(|c| Value::Int(*c))),
    )])
}

/// A revision for users.
fn policy(name: &str, effect: &str, outcome: &str) -> RawVals {
    RawVals::new()
        .set_cell("name", Cell::Str(name.into()))
        .set_cell("principal_kind", Cell::Str("user".into()))
        .set_cell("effect", Cell::Str(effect.into()))
        .set_cell("outcome", Cell::Str(outcome.into()))
}

fn select(
    vals: RawVals,
    company: Option<i64>,
    model: Option<&str>,
    method: Option<&str>,
) -> RawVals {
    let mut vals = vals;
    if let Some(company) = company {
        vals = vals.set_cell("company_id", Cell::Id(company));
    }
    if let Some(model) = model {
        vals = vals.set_cell("model", Cell::Str(model.into()));
    }
    if let Some(method) = method {
        vals = vals.set_cell("method", Cell::Str(method.into()));
    }
    vals
}

fn approvers(vals: RawVals, users: &[i64], groups: &[i64]) -> RawVals {
    let mut vals = vals;
    if !users.is_empty() {
        vals = vals.set_commands("approver_user_ids", [Command::Set(ids(users))]);
    }
    if !groups.is_empty() {
        vals = vals.set_commands("approver_group_ids", [Command::Set(ids(groups))]);
    }
    vals
}

/// `res.partner.write` on one partner of `company` (not widened: active companies plus `company`).
fn partner_write(company: i64) -> ApprovalCall {
    ApprovalCall::on_records("res.partner", "write", &[Some(company_id(company))]).unwrap()
}

fn company_id(id: i64) -> CompanyId {
    CompanyId::new(id).unwrap()
}

fn revision(id: i64) -> PolicyRevisionId {
    PolicyRevisionId::new(id).unwrap()
}

fn user_ids(ids: &[i64]) -> Vec<UserId> {
    ids.iter().map(|id| UserId::new(*id).unwrap()).collect()
}

fn approved_by(outcome: PolicyOutcome) -> (PolicyRevisionId, Vec<UserId>) {
    match outcome {
        PolicyOutcome::Approve {
            revision,
            approvers,
        } => (revision, approvers.ids().to_vec()),
        other => panic!("expected Approve, got {other:?}"),
    }
}

fn validation(error: &Error, message: &str) {
    assert_eq!(error.kind(), ErrorKind::Validation, "{error}");
    assert_eq!(error.message(), message);
}

fn refused(id: i64, name: &str, reason: &str) -> String {
    format!("Approval policy revision '{name}' (id {id}): {reason}")
}

/// with their accepted parts)
#[test]
fn default_revisions_require_agent_approval_and_ship_no_user_revision() {
    run(default_revisions_require_agent_approval_and_ship_no_user_revision_body);
}

async fn default_revisions_require_agent_approval_and_ship_no_user_revision_body() {
    let f = fixture().await;
    let client = f.db.client().await.unwrap();
    let rows = client
        .query(
            "SELECT d.name, d.noupdate, p.active, p.company_id IS NULL, p.principal_kind, p.effect, \
             p.model IS NULL AND p.method IS NULL, p.outcome, \
             (SELECT count(*) FROM ir_approval_policy_users_rel r WHERE r.policy_id = p.id) \
             + (SELECT count(*) FROM ir_approval_policy_groups_rel g WHERE g.policy_id = p.id) \
             FROM ir_model_data d JOIN ir_approval_policy p ON p.id = d.res_id \
             WHERE d.module = 'base' AND d.model = $1 ORDER BY d.name",
            &[&MODEL],
        )
        .await
        .unwrap();
    let got: Vec<DefaultRow> = rows
        .iter()
        .map(|r| {
            (
                r.get(0),
                r.get(1),
                r.get(2),
                r.get(3),
                r.get(4),
                r.get(5),
                r.get(6),
                r.get(7),
                r.get(8),
            )
        })
        .collect();
    let expect = |name: &str, effect: &str| {
        (
            name.to_owned(),
            true,
            true,
            true,
            "agent".to_owned(),
            effect.to_owned(),
            true,
            "approve".to_owned(),
            0,
        )
    };
    assert_eq!(
        got,
        vec![
            expect("approval_policy_agent_destructive", "destructive"),
            expect("approval_policy_agent_external", "external"),
        ]
    );
    let total: i64 = client
        .query_one("SELECT count(*) FROM ir_approval_policy", &[])
        .await
        .unwrap()
        .get(0);
    assert_eq!(total, 2, "base ships no user revision");

    // A user call is Unmanaged on a fresh database: the agent defaults never select it.
    let admin = f
        .user("policy-admin", &[f.main], &[f.group_user, f.group_system])
        .await;
    let delete =
        ApprovalCall::on_records("res.partner", "unlink", &[Some(company_id(f.main))]).unwrap();
    assert_eq!(
        f.resolve(admin, &[], &delete).await.unwrap(),
        PolicyOutcome::Unmanaged
    );
    // System never passes the approval phase.
    let mut tx = f.orm.begin(SUPERUSER_ID).await.unwrap();
    let env = tx.env();
    let error = resolve(&env, &mut tx, &delete).await.unwrap_err();
    tx.rollback().await.unwrap();
    assert_eq!(error.kind(), ErrorKind::Programming, "{error}");
    assert_eq!(
        error.message(),
        "Approval policies apply to user and agent principals; a system call does not pass the \
         approval phase."
    );
    let empty = ApprovalCall::model_level("", "write").unwrap_err();
    validation(
        &empty,
        "An approval call names a model or method that is empty, longer than 256 bytes or holds \
         a NUL.",
    );
    drop(client);
    f.db.cleanup().await.unwrap();
}

async fn agent_tx(f: &Fixture, subject: i64, key: i64) -> Transaction {
    use erp_orm::{ApiKeyId, BeginOptions, MethodAllow, ModelAllow, PrincipalBuilder, Scope};
    let mut user = f.begin(subject).await;
    let resolution = user.env().principal().resolution().as_ref().clone();
    user.rollback().await.unwrap();
    let key = ApiKeyId::new(key).unwrap();
    let scope = Scope::builder(key, "Scoped MCP fixture")
        .models(ModelAllow::named(["res.partner"]).unwrap())
        .methods(MethodAllow::named(["read", "write", "unlink"]).unwrap())
        .build()
        .unwrap();
    let principal = PrincipalBuilder::agent(user_ids(&[subject])[0], key)
        .unwrap()
        .resolution(resolution)
        .companies(vec![company_id(f.main)])
        .scope(scope)
        .build()
        .unwrap();
    f.orm
        .begin_opts(BeginOptions::for_principal(principal))
        .await
        .unwrap()
}

#[test]
fn agent_approval_checks_defaults_discovery_and_the_exact_key() {
    run(agent_approval_checks_defaults_discovery_and_the_exact_key_body);
}

async fn agent_approval_checks_defaults_discovery_and_the_exact_key_body() {
    use erp_addon_base::approval_request::{Admission, Call, admit, assistant_visible};
    use erp_orm::rpc::Effect;
    use sha2::{Digest, Sha256};

    let mut f = fixture().await;
    let admin = f
        .user("agent-config", &[f.main], &[f.group_system, f.group_user])
        .await;
    let subject = f.user("agent-owner", &[f.main], &[f.group_user]).await;
    let reviewer = f.user("agent-reviewer", &[f.main], &[f.group_user]).await;
    f.refresh().await;
    let preview = async || {
        let mut tx = f.begin(subject).await;
        let result: Value = tx
            .env()
            .records("res.users")
            .unwrap()
            .call(
                &mut tx,
                "erp_mcp_review",
                (
                    vec!["res.company".to_owned()],
                    vec!["action_all_company_branches".to_owned()],
                ),
            )
            .await
            .unwrap();
        tx.rollback().await.unwrap();
        let Value::Json(rows) = result else {
            panic!("Missing policy preview")
        };
        rows[0]["policy"].as_str().unwrap().to_owned()
    };
    assert_eq!(preview().await, "Read only");
    let blocked = f
        .create(
            admin,
            select(
                policy("Hidden branches", "read", "deny"),
                None,
                Some("res.company"),
                Some("action_all_company_branches"),
            )
            .set_cell("principal_kind", Cell::Str("agent".into())),
        )
        .await
        .unwrap();
    assert_eq!(preview().await, "Unavailable");
    f.archive(admin, blocked).await;
    let call = |method, effect| Call {
        model: "res.partner",
        method,
        effect,
        key: None,
        payload: None,
        binding: None,
    };
    let mut tx = agent_tx(&f, subject, 51).await;
    assert!(matches!(
        admit(&mut tx, call("read", Effect::Read)).await.unwrap(),
        Admission::Dispatch
    ));
    assert_eq!(
        admit(&mut tx, call("write", Effect::Write))
            .await
            .unwrap_err()
            .kind(),
        ErrorKind::Access
    );
    assert!(
        admit(&mut tx, call("unlink", Effect::Destructive))
            .await
            .is_err()
    );
    assert!(
        !assistant_visible(&mut tx, "res.partner", "write", Effect::Write)
            .await
            .unwrap()
    );
    tx.rollback().await.unwrap();

    let managed = |effect, outcome, method| {
        select(
            policy("agent rule", effect, outcome),
            None,
            Some("res.partner"),
            Some(method),
        )
        .set_cell("principal_kind", Cell::Str("agent".into()))
    };
    let allow = f
        .create(admin, managed("write", "allow", "write"))
        .await
        .unwrap();
    let deny = f
        .create(admin, managed("read", "deny", "read"))
        .await
        .unwrap();
    let mut tx = agent_tx(&f, subject, 51).await;
    assert!(matches!(
        admit(&mut tx, call("write", Effect::Write)).await.unwrap(),
        Admission::Dispatch
    ));
    assert_eq!(
        admit(&mut tx, call("read", Effect::Read))
            .await
            .unwrap_err()
            .kind(),
        ErrorKind::Access
    );
    assert!(
        assistant_visible(&mut tx, "res.partner", "write", Effect::Write)
            .await
            .unwrap()
    );
    assert!(
        !assistant_visible(&mut tx, "res.partner", "read", Effect::Read)
            .await
            .unwrap()
    );
    tx.rollback().await.unwrap();
    f.archive(admin, allow).await;
    f.archive(admin, deny).await;
    f.create(
        admin,
        approvers(managed("write", "approve", "write"), &[reviewer], &[]),
    )
    .await
    .unwrap();

    const KEY: &str = "019a0000-0000-7000-8000-000000000031";
    let payload = [4; 32];
    let mut first = agent_tx(&f, subject, 51).await;
    assert!(
        assistant_visible(&mut first, "res.partner", "write", Effect::Write)
            .await
            .unwrap()
    );
    assert!(matches!(
        admit(&mut first, call("write", Effect::Write))
            .await
            .unwrap(),
        Admission::KeyRequired
    ));
    let binding: [u8; 32] = Sha256::digest(first.env().principal().binding_bytes()).into();
    assert!(matches!(
        admit(
            &mut first,
            Call {
                key: Some(KEY),
                payload: Some(&payload),
                binding: Some(&binding),
                ..call("write", Effect::Write)
            }
        )
        .await
        .unwrap(),
        Admission::Defer(_)
    ));
    first.commit().await.unwrap();
    drop(first);

    let mut other = agent_tx(&f, subject, 52).await;
    let other_binding: [u8; 32] = Sha256::digest(other.env().principal().binding_bytes()).into();
    let error = admit(
        &mut other,
        Call {
            key: Some(KEY),
            payload: Some(&payload),
            binding: Some(&other_binding),
            ..call("write", Effect::Write)
        },
    )
    .await
    .unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Conflict);
    other.rollback().await.unwrap();
    drop(other);
    let Fixture { db, .. } = f;
    db.cleanup().await.unwrap();
}

/// levels, exact company and all companies)
#[test]
fn the_most_specific_revision_wins_for_every_pair_of_levels() {
    run(the_most_specific_revision_wins_for_every_pair_of_levels_body);
}

async fn the_most_specific_revision_wins_for_every_pair_of_levels_body() {
    let f = fixture().await;
    let admin = f
        .user("policy-admin", &[f.main], &[f.group_user, f.group_system])
        .await;
    // Most specific first (B8): exact company before all companies, then method, model, wildcard.
    let levels: [(Option<i64>, Option<&str>, Option<&str>); 6] = [
        (Some(f.main), Some("res.partner"), Some("write")),
        (Some(f.main), Some("res.partner"), None),
        (Some(f.main), None, None),
        (None, Some("res.partner"), Some("write")),
        (None, Some("res.partner"), None),
        (None, None, None),
    ];
    let call = partner_write(f.main);
    let mut pairs = 0;
    for (i, strong) in levels.iter().enumerate() {
        for weak in &levels[i + 1..] {
            // written in both orders, so row order cannot decide
            for weak_first in [false, true] {
                let make =
                    |name: &str, level: &(Option<i64>, Option<&str>, Option<&str>), outcome| {
                        select(policy(name, "write", outcome), level.0, level.1, level.2)
                    };
                let (first, second) = if weak_first {
                    (make("weak", weak, "deny"), make("strong", strong, "allow"))
                } else {
                    (make("strong", strong, "allow"), make("weak", weak, "deny"))
                };
                let a = f.create_unfenced(admin, first).await.unwrap();
                let b = f.create_unfenced(admin, second).await.unwrap();
                let strong_id = if weak_first { b } else { a };
                assert_eq!(
                    f.resolve(admin, &[], &call).await.unwrap(),
                    PolicyOutcome::Allow {
                        revision: revision(strong_id)
                    },
                    "{strong:?} must win over {weak:?}"
                );
                // the weaker one alone is selected once the stronger is archived
                f.archive(admin, strong_id).await;
                let weak_id = if weak_first { a } else { b };
                assert_eq!(
                    f.resolve(admin, &[], &call).await.unwrap(),
                    PolicyOutcome::Deny {
                        revision: revision(weak_id)
                    }
                );
                f.archive(admin, weak_id).await;
            }
            pairs += 1;
        }
    }
    assert_eq!(pairs, 15);
    // Another model's or method's revision never selects the call.
    let other = f
        .create_unfenced(
            admin,
            select(
                policy("other", "write", "deny"),
                None,
                Some("res.partner"),
                Some("create"),
            ),
        )
        .await
        .unwrap();
    let elsewhere = f
        .create_unfenced(
            admin,
            select(
                policy("elsewhere", "write", "deny"),
                None,
                Some("res.users"),
                None,
            ),
        )
        .await
        .unwrap();
    assert_eq!(
        f.resolve(admin, &[], &call).await.unwrap(),
        PolicyOutcome::Unmanaged
    );
    let create = ApprovalCall::create("res.partner", "create", &[]).unwrap();
    assert_eq!(
        f.resolve(admin, &[], &create).await.unwrap(),
        PolicyOutcome::Deny {
            revision: revision(other)
        }
    );
    // A revision of another effect never selects the call either.
    let destructive = f
        .create_unfenced(
            admin,
            select(policy("delete", "destructive", "deny"), None, None, None),
        )
        .await
        .unwrap();
    assert_eq!(
        f.resolve(admin, &[], &call).await.unwrap(),
        PolicyOutcome::Unmanaged
    );
    let _ = (elsewhere, destructive);
    f.db.cleanup().await.unwrap();
}

/// the database index refuses it too, and the strongest policy applies)
#[test]
fn equal_selectors_are_refused_and_the_strongest_policy_applies() {
    run(equal_selectors_are_refused_and_the_strongest_policy_applies_body);
}

async fn equal_selectors_are_refused_and_the_strongest_policy_applies_body() {
    let f = fixture().await;
    let second = f.company("Second Company").await;
    let admin = f
        .user(
            "policy-admin",
            &[f.main, second],
            &[f.group_user, f.group_system],
        )
        .await;
    let first = f
        .create_unfenced(
            admin,
            select(
                policy("first", "write", "deny"),
                Some(f.main),
                Some("res.partner"),
                None,
            ),
        )
        .await
        .unwrap();
    let error = f
        .create(
            admin,
            select(
                policy("again", "write", "allow"),
                Some(f.main),
                Some("res.partner"),
                None,
            ),
        )
        .await
        .unwrap_err();
    validation(
        &error,
        &format!(
            "The new approval policy revision 'again' has the same selector as the active \
             revision 'first' (id {first}); archive one of them first."
        ),
    );
    // Two new revisions of one call with the same selector name each other.
    let mut tx = f.begin(admin).await;
    let twins = |name: &str| select(policy(name, "write", "deny"), None, None, None);
    let error = tx
        .env()
        .records(MODEL)
        .unwrap()
        .create(&mut tx, vec![twins("twin a"), twins("twin b")])
        .await
        .unwrap_err();
    tx.rollback().await.unwrap();
    validation(
        &error,
        "The new approval policy revisions 'twin a' and 'twin b' have the same selector.",
    );
    // An archived revision with the same selector is history, not a tie; reactivating it is refused.
    f.archive(admin, first).await;
    let replaced = f
        .create(
            admin,
            select(
                policy("replaced", "write", "allow"),
                Some(f.main),
                Some("res.partner"),
                None,
            ),
        )
        .await
        .unwrap();
    let error = f
        .write(
            admin,
            first,
            RawVals::new().set_cell("active", Cell::Bool(true)),
        )
        .await
        .unwrap_err();
    validation(
        &error,
        &format!(
            "Approval policy revision 'first' (id {first}) has the same selector as the active \
             revision 'replaced' (id {replaced}); archive one of them first."
        ),
    );
    // the archive state takes no other form than true or false
    let error = f
        .write(
            admin,
            first,
            RawVals::new().set_cell("active", Cell::Int(1)),
        )
        .await
        .unwrap_err();
    validation(
        &error,
        "The archive state of an approval policy revision is true or false.",
    );
    // The partial unique index is the arbiter between concurrent writers.
    let client = f.db.client().await.unwrap();
    let raw = client
        .execute(
            "INSERT INTO ir_approval_policy (name, active, company_id, principal_kind, effect, \
             model, outcome) VALUES ('raw', true, $1, 'user', 'write', 'res.partner', 'deny')",
            &[&f.main],
        )
        .await
        .unwrap_err();
    assert_eq!(
        raw.code(),
        Some(&tokio_postgres::error::SqlState::UNIQUE_VIOLATION)
    );

    // No revision in one company does not conflict with the other company's policy.
    let call = partner_write(second);
    assert_eq!(
        f.resolve(admin, &[f.main, second], &call).await.unwrap(),
        PolicyOutcome::Allow {
            revision: revision(replaced)
        }
    );
    assert_eq!(
        f.resolve(admin, &[second], &call).await.unwrap(),
        PolicyOutcome::Unmanaged
    );
    let everywhere = f
        .create(
            admin,
            select(
                policy("everywhere", "write", "allow"),
                None,
                Some("res.partner"),
                Some("write"),
            ),
        )
        .await
        .unwrap();
    assert_eq!(
        f.resolve(admin, &[f.main, second], &call).await.unwrap(),
        PolicyOutcome::Allow {
            revision: revision(everywhere)
        }
    );
    f.archive(admin, replaced).await;
    assert_eq!(
        f.resolve(admin, &[f.main, second], &call).await.unwrap(),
        PolicyOutcome::Allow {
            revision: revision(everywhere)
        }
    );
    drop(client);
    f.db.cleanup().await.unwrap();
}

/// changed or deleted, only archived; the write-time refusals of the minimum delivery)
#[test]
fn only_administrators_write_and_revisions_are_immutable() {
    run(only_administrators_write_and_revisions_are_immutable_body);
}

async fn only_administrators_write_and_revisions_are_immutable_body() {
    let f = fixture().await;
    let admin = f
        .user("policy-admin", &[f.main], &[f.group_user, f.group_system])
        .await;
    let clerk = f.user("policy-clerk", &[f.main], &[f.group_user]).await;
    let approver = f.user("policy-approver", &[f.main], &[f.group_user]).await;
    let spec = f.orm.registry().model(MODEL).unwrap();
    let denied = |op| {
        erp_security::explain::model_message(spec, op, &["Settings Administration".to_owned()])
    };

    let error = f
        .create(clerk, policy("clerk", "write", "deny"))
        .await
        .unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Access, "{error}");
    assert_eq!(error.message(), denied(Operation::Create));

    let id = f
        .create_unfenced(
            admin,
            approvers(
                select(
                    policy("guarded", "write", "approve"),
                    None,
                    Some("res.partner"),
                    None,
                ),
                &[approver],
                &[],
            ),
        )
        .await
        .unwrap();
    let error = f
        .write(
            clerk,
            id,
            RawVals::new().set_cell("active", Cell::Bool(false)),
        )
        .await
        .unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Access, "{error}");
    assert_eq!(error.message(), denied(Operation::Write));
    let error = f.unlink(clerk, id).await.unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Access, "{error}");
    assert_eq!(error.message(), denied(Operation::Unlink));

    let immutable =
        "Approval policy revisions cannot be changed; archive this revision and create a new one.";
    for vals in [
        RawVals::new().set_cell("name", Cell::Str("renamed".into())),
        RawVals::new().set_cell("outcome", Cell::Str("deny".into())),
        RawVals::new()
            .set_cell("active", Cell::Bool(true))
            .set_cell("method", Cell::Str("write".into())),
        RawVals::new().set_commands("approver_user_ids", [Command::Set(vec![])]),
    ] {
        let error = f.write(admin, id, vals).await.unwrap_err();
        validation(&error, immutable);
    }
    let error = f.unlink(admin, id).await.unwrap_err();
    validation(
        &error,
        "Approval policy revisions cannot be deleted; archive them instead.",
    );
    f.archive(admin, id).await;
    f.write(
        admin,
        id,
        RawVals::new().set_cell("active", Cell::Bool(true)),
    )
    .await
    .unwrap();

    // The write-time refusals: each names the revision, nothing persists.
    let before: i64 =
        f.db.client()
            .await
            .unwrap()
            .query_one("SELECT max(id)::int8 FROM ir_approval_policy", &[])
            .await
            .unwrap()
            .get(0);
    let cases: Vec<(RawVals, &str, String)> = vec![
        (
            policy("no document integration", "write", "approve")
                .set_cell("review_mode", Cell::Str("workflow".into())),
            "no document integration",
            "requires the Approvals app for document review.".to_owned(),
        ),
        (
            policy("native conditions", "write", "approve")
                .set_cell("applies_when", Cell::Str("[]".into())),
            "native conditions",
            "requires a document workflow to evaluate conditions.".to_owned(),
        ),
        (
            policy("no approver", "write", "approve"),
            "no approver",
            "requires approval but names no approver or approver group.".to_owned(),
        ),
        (
            approvers(policy("read", "read", "approve"), &[approver], &[]),
            "read",
            "requiring approval for read calls is not supported.".to_owned(),
        ),
        (
            approvers(policy("external", "external", "approve"), &[approver], &[]),
            "external",
            "requiring approval for external calls of users is not supported until \
             external-effect admission is accepted."
                .to_owned(),
        ),
        (
            policy("service allow", "write", "allow")
                .set_cell("principal_kind", Cell::Str("service".into())),
            "service allow",
            "an Allow exception for service principals is unavailable.".to_owned(),
        ),
        (
            select(
                policy("typo", "write", "deny"),
                None,
                Some("res.partnr"),
                None,
            ),
            "typo",
            "names the unknown model 'res.partnr'.".to_owned(),
        ),
        (
            select(
                policy("effect", "write", "deny"),
                None,
                Some("res.partner"),
                Some("unlink"),
            ),
            "effect",
            "'res.partner.unlink' is not an RPC method of effect write.".to_owned(),
        ),
        (
            approvers(policy("allow named", "write", "allow"), &[approver], &[]),
            "allow named",
            "only an Approve revision names approvers.".to_owned(),
        ),
        (
            approvers(
                select(
                    policy("self", "write", "approve"),
                    None,
                    Some("res.users"),
                    None,
                ),
                &[SUPERUSER_ID.get()],
                &[],
            ),
            "self",
            format!(
                "user {} is not an active internal user and cannot approve.",
                SUPERUSER_ID.get()
            ),
        ),
    ];
    for (vals, name, reason) in cases {
        let error = f.create(admin, vals).await.unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Validation, "{name}: {error}");
        let message = error.message();
        let id = message
            .strip_prefix(&format!("Approval policy revision '{name}' (id "))
            .and_then(|rest| rest.split_once("): "))
            .unwrap_or_else(|| panic!("{message}"));
        assert_eq!(id.1, reason, "{name}");
        assert!(id.0.parse::<i64>().unwrap() > before, "{message}");
    }
    let after: i64 =
        f.db.client()
            .await
            .unwrap()
            .query_one("SELECT count(*) FROM ir_approval_policy", &[])
            .await
            .unwrap()
            .get(0);
    assert_eq!(
        after, 3,
        "two defaults and 'guarded'; no refused revision persisted"
    );
    // A method selector without a model is refused by the database as well.
    let error = f
        .create(
            admin,
            select(
                policy("method only", "write", "deny"),
                None,
                None,
                Some("write"),
            ),
        )
        .await
        .unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Validation, "{error}");
    f.db.cleanup().await.unwrap();
}

/// excluded by `res.users` id (B7); archived, share and other-company users never eligible; group
/// members read now, through implied groups)
#[test]
fn eligible_approvers_exclude_the_requester_and_follow_current_membership() {
    run(eligible_approvers_exclude_the_requester_and_follow_current_membership_body);
}

async fn eligible_approvers_exclude_the_requester_and_follow_current_membership_body() {
    let mut f = fixture().await;
    let second = f.company("Second Company").await;
    let admin = f
        .user(
            "policy-admin",
            &[f.main, second],
            &[f.group_user, f.group_system],
        )
        .await;
    let deciders = f
        .record(
            "res.groups",
            RawVals::new().set_cell("name", Cell::Str("Partner Deciders".into())),
        )
        .await;
    let seniors = f
        .record(
            "res.groups",
            RawVals::new()
                .set_cell("name", Cell::Str("Senior Deciders".into()))
                .set_commands("implied_ids", [Command::Set(ids(&[deciders]))]),
        )
        .await;
    let named = f.user("named", &[f.main, second], &[f.group_user]).await;
    let member = f
        .user("member", &[f.main, second], &[f.group_user, deciders])
        .await;
    let senior = f
        .user("senior", &[f.main, second], &[f.group_user, seniors])
        .await;
    let main_only = f
        .user("main-only", &[f.main], &[f.group_user, deciders])
        .await;
    let clerk = f
        .user("clerk", &[f.main, second], &[f.group_user, deciders])
        .await;

    f.refresh().await;

    // A named archived user is refused at write time.
    f.sql(
        "UPDATE res_users SET active = false WHERE id = $1",
        &[&main_only],
    )
    .await;
    let error = f
        .create(
            admin,
            approvers(policy("archived", "write", "approve"), &[main_only], &[]),
        )
        .await
        .unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Validation, "{error}");
    assert!(
        error.message().ends_with(&format!(
            "user {main_only} is not an active internal user and cannot approve."
        )),
        "{error}"
    );
    f.sql(
        "UPDATE res_users SET active = true WHERE id = $1",
        &[&main_only],
    )
    .await;

    let id = f
        .create_unfenced(
            admin,
            approvers(
                select(
                    policy("partners", "write", "approve"),
                    None,
                    Some("res.partner"),
                    None,
                ),
                &[admin, named],
                &[deciders],
            ),
        )
        .await
        .unwrap();
    let call = partner_write(f.main);
    // The requester (admin, also named) is never eligible; main-only is out in the second company.
    let (got, eligible) = approved_by(f.resolve(admin, &[f.main, second], &call).await.unwrap());
    assert_eq!(got, revision(id));
    assert_eq!(eligible, user_ids(&[named, member, senior, clerk]));
    let (_, eligible) = approved_by(f.resolve(admin, &[f.main], &call).await.unwrap());
    assert_eq!(
        eligible,
        user_ids(&[named, member, senior, main_only, clerk])
    );
    // The clerk requests: it is not in its own eligible set, admin is.
    let (_, eligible) = approved_by(f.resolve(clerk, &[f.main], &call).await.unwrap());
    assert_eq!(
        eligible,
        user_ids(&[admin, named, member, senior, main_only])
    );

    // Impersonation: neither the subject nor the impersonating user may decide.
    let mut tx = f.begin(admin).await;
    let env = with_companies(&tx.env().with_user(clerk), &[f.main]);
    let outcome = resolve(&env, &mut tx, &call).await.unwrap();
    tx.rollback().await.unwrap();
    let (_, eligible) = approved_by(outcome);
    assert_eq!(eligible, user_ids(&[named, member, senior, main_only]));

    // Archived and share users drop out; membership is read when resolve runs.
    f.sql(
        "UPDATE res_users SET active = false WHERE id = $1",
        &[&named],
    )
    .await;
    f.sql(
        "UPDATE res_users SET share = true WHERE id = $1",
        &[&senior],
    )
    .await;
    f.sql(
        "DELETE FROM res_groups_users_rel WHERE uid = $1 AND gid = $2",
        &[&member, &deciders],
    )
    .await;
    let (_, eligible) = approved_by(f.resolve(admin, &[f.main], &call).await.unwrap());
    assert_eq!(eligible, user_ids(&[main_only, clerk]));
    let mut tx = f.orm.begin(SUPERUSER_ID).await.unwrap();
    let direct = eligible_approvers(
        &mut tx,
        revision(id),
        &user_ids(&[clerk]),
        &[company_id(f.main)],
    )
    .await
    .unwrap();
    tx.rollback().await.unwrap();
    assert_eq!(direct.ids(), user_ids(&[admin, main_only]));
    assert!(direct.contains(UserId::new(admin).unwrap()));
    assert!(!direct.contains(UserId::new(clerk).unwrap()));

    // With nobody else left, the call is refused before any request could persist (D2, D9).
    f.sql(
        "DELETE FROM res_groups_users_rel WHERE gid = $1",
        &[&deciders],
    )
    .await;
    let error = f.resolve(admin, &[f.main], &call).await.unwrap_err();
    validation(
        &error,
        &refused(
            id,
            "partners",
            "no eligible approver other than the requester is configured for this call.",
        ),
    );
    let mut tx = f.orm.begin(SUPERUSER_ID).await.unwrap();
    let error = eligible_approvers(&mut tx, revision(id + 1000), &[], &[company_id(f.main)])
        .await
        .unwrap_err();
    tx.rollback().await.unwrap();
    validation(
        &error,
        &format!("Approval policy revision {} does not exist.", id + 1000),
    );
    f.db.cleanup().await.unwrap();
}

/// The refusal a requester without read access to the revisions gets (review r1, D-c).
const UNAPPROVABLE: &str =
    "This action needs an approval that is not set up correctly; ask an administrator.";

/// administrator outside company B neither reads, creates nor archives B's revisions; an
/// all-companies revision stays global administration)
#[test]
fn administrators_only_manage_the_revisions_of_their_companies() {
    run(administrators_only_manage_the_revisions_of_their_companies_body);
}

async fn administrators_only_manage_the_revisions_of_their_companies_body() {
    let mut f = fixture().await;
    let other = f.company("Company B").await;
    let admin_a = f
        .user("admin-a", &[f.main], &[f.group_user, f.group_system])
        .await;
    let admin_b = f
        .user("admin-b", &[other], &[f.group_user, f.group_system])
        .await;
    let approver_b = f.user("approver-b", &[other], &[f.group_user]).await;
    let admin_ab = f
        .user(
            "admin-ab",
            &[f.main, other],
            &[f.group_user, f.group_system],
        )
        .await;
    let deciders_b = f
        .record(
            "res.groups",
            RawVals::new().set_cell("name", Cell::Str("B Deciders".into())),
        )
        .await;
    f.refresh().await;
    let of_b = |name: &str, outcome| {
        select(
            policy(name, "write", outcome),
            Some(other),
            Some("res.partner"),
            None,
        )
    };
    let b_deny = f
        .create_unfenced(
            admin_b,
            approvers(of_b("b approve", "approve"), &[approver_b], &[deciders_b]),
        )
        .await
        .unwrap();

    // creating a revision of company B
    let error = f
        .create(admin_a, of_b("a in b", "allow"))
        .await
        .unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Access, "{error}");
    // archiving B's revision
    let error = f
        .write(
            admin_a,
            b_deny,
            RawVals::new().set_cell("active", Cell::Bool(false)),
        )
        .await
        .unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Access, "{error}");
    // reading B's revisions and their approvers
    let mut tx = f.begin(admin_a).await;
    let seen = tx
        .env()
        .records(MODEL)
        .unwrap()
        .search(&mut tx, &erp_sdk::Domain::TRUE)
        .await
        .unwrap();
    assert!(!seen.ids().contains(&b_deny), "{:?}", seen.ids());
    tx.rollback().await.unwrap();
    let mut tx = f.begin(admin_a).await;
    let error = tx
        .env()
        .records(MODEL)
        .unwrap()
        .browse([b_deny])
        .unwrap()
        .cells(&mut tx, "approver_user_ids")
        .await
        .unwrap_err();
    tx.rollback().await.unwrap();
    assert_eq!(error.kind(), ErrorKind::Access, "{error}");
    // its own company and all companies stay open to it
    let a_own = f
        .create_unfenced(
            admin_a,
            select(
                policy("a own", "write", "deny"),
                Some(f.main),
                Some("res.partner"),
                None,
            ),
        )
        .await
        .unwrap();
    f.create_unfenced(
        admin_a,
        select(
            policy("everywhere", "destructive", "deny"),
            None,
            None,
            None,
        ),
    )
    .await
    .unwrap();
    // B's revision is untouched
    let outcome = f
        .resolve(admin_b, &[], &partner_write(other))
        .await
        .unwrap();
    let (got, eligible) = approved_by(outcome);
    assert_eq!((got, eligible), (revision(b_deny), user_ids(&[approver_b])));
    // its only approver requests: refused without naming the revision it cannot read (D-c)
    let error = f
        .resolve(approver_b, &[], &partner_write(other))
        .await
        .unwrap_err();
    validation(&error, UNAPPROVABLE);

    // A denial wins even when a different company requires an approval.
    for (admin, active, target) in [
        (admin_a, vec![], other),
        (admin_ab, vec![f.main, other], f.main),
    ] {
        assert_eq!(
            f.resolve(admin, &active, &partner_write(target))
                .await
                .unwrap(),
            PolicyOutcome::Deny {
                revision: revision(a_own)
            }
        );
    }

    // S5: the named user, the named group and the company of a revision cannot be deleted
    let client = f.db.client().await.unwrap();
    let rel_rows = || async {
        let row = f
            .db
            .client()
            .await
            .unwrap()
            .query_one(
                "SELECT (SELECT count(*) FROM ir_approval_policy_users_rel WHERE policy_id = $1) \
                 + (SELECT count(*) FROM ir_approval_policy_groups_rel WHERE policy_id = $1)",
                &[&b_deny],
            )
            .await
            .unwrap();
        row.get::<_, i64>(0)
    };
    assert_eq!(rel_rows().await, 2);
    for (sql, id, table) in [
        (
            "DELETE FROM res_users WHERE id = $1",
            approver_b,
            "ir_approval_policy_users_rel",
        ),
        (
            "DELETE FROM res_groups WHERE id = $1",
            deciders_b,
            "ir_approval_policy_groups_rel",
        ),
    ] {
        let error = client.execute(sql, &[&id]).await.unwrap_err();
        let db = error.as_db_error().unwrap_or_else(|| panic!("{error}"));
        assert_eq!(
            (db.code(), db.table()),
            (
                &tokio_postgres::error::SqlState::RESTRICT_VIOLATION,
                Some(table)
            ),
            "{sql}: {db}"
        );
    }
    let error = client
        .execute("DELETE FROM res_company WHERE id = $1", &[&other])
        .await
        .unwrap_err();
    let db = error.as_db_error().unwrap_or_else(|| panic!("{error}"));
    // whichever referencing table PostgreSQL checks first refuses it
    assert!(
        [
            tokio_postgres::error::SqlState::FOREIGN_KEY_VIOLATION,
            tokio_postgres::error::SqlState::RESTRICT_VIOLATION
        ]
        .contains(db.code()),
        "{db}"
    );
    // other tables reference the company too: the revision's own key is RESTRICT
    let on_delete: String = client
        .query_one(
            "SELECT c.confdeltype::text FROM pg_constraint c JOIN pg_attribute a \
             ON a.attrelid = c.conrelid AND a.attnum = ANY(c.conkey) \
             WHERE c.conrelid = 'ir_approval_policy'::regclass AND c.contype = 'f' \
             AND a.attname = 'company_id'",
            &[],
        )
        .await
        .unwrap()
        .get(0);
    assert_eq!(on_delete, "r");
    assert_eq!(rel_rows().await, 2);
    drop(client);
    f.db.cleanup().await.unwrap();
}

#[test]
fn the_effect_of_a_call_comes_from_the_registry() {
    run(the_effect_of_a_call_comes_from_the_registry_body);
}

async fn the_effect_of_a_call_comes_from_the_registry_body() {
    let mut f = fixture().await;
    let admin = f
        .user("policy-admin", &[f.main], &[f.group_user, f.group_system])
        .await;
    f.refresh().await;
    let deny = f
        .create_unfenced(
            admin,
            select(
                policy("no deletes", "destructive", "deny"),
                None,
                None,
                None,
            ),
        )
        .await
        .unwrap();
    // the call names no effect: `unlink` meets the destructive revision
    let call =
        ApprovalCall::on_records("res.partner", "unlink", &[Some(company_id(f.main))]).unwrap();
    assert_eq!(
        f.resolve(admin, &[], &call).await.unwrap(),
        PolicyOutcome::Deny {
            revision: revision(deny)
        }
    );
    f.db.cleanup().await.unwrap();
}

/// A widened call cannot avoid another active company's denial via the switcher.
#[test]
fn a_widened_call_meets_the_revisions_of_every_allowed_company() {
    run(a_widened_call_meets_the_revisions_of_every_allowed_company_body);
}

async fn a_widened_call_meets_the_revisions_of_every_allowed_company_body() {
    let mut f = fixture().await;
    let b = f.main;
    let a = f.company("Company A").await;
    let c = f.company("Company C").await;
    assert!(
        b < a && a < c,
        "the messages below name the companies in id order"
    );
    let admin_a = f
        .user("admin-a", &[a], &[f.group_user, f.group_system])
        .await;
    let admin_c = f
        .user("admin-c", &[c], &[f.group_user, f.group_system])
        .await;
    // allowed in A and B, and may not read approval policy revisions
    let clerk_ab = f.user("clerk-ab", &[b, a], &[f.group_user]).await;
    let admin_ab = f
        .user("admin-ab", &[b, a], &[f.group_user, f.group_system])
        .await;
    f.refresh().await;
    // A refuses every write-effect call on partners; B has no revision
    let a_deny = f
        .create_unfenced(
            admin_a,
            select(
                policy("a deny", "write", "deny"),
                Some(a),
                Some("res.partner"),
                None,
            ),
        )
        .await
        .unwrap();
    let create = ApprovalCall::create("res.partner", "create", &[]).unwrap();
    let uncompanied = ApprovalCall::on_records("res.partner", "write", &[None]).unwrap();
    let mixed =
        ApprovalCall::on_records("res.partner", "write", &[Some(company_id(b)), None]).unwrap();
    let none = ApprovalCall::on_records("res.partner", "write", &[]).unwrap();
    let model_level = ApprovalCall::model_level("res.partner", "name_create").unwrap();
    for (name, call) in [
        ("create", &create),
        ("record without a company", &uncompanied),
        ("records with and without a company", &mixed),
        ("no record", &none),
        ("model-level", &model_level),
    ] {
        assert!(call.widened(), "{name}");
        for (uid, selected) in [(clerk_ab, b), (admin_ab, a), (admin_ab, b)] {
            assert_eq!(
                f.resolve(uid, &[selected], call).await.unwrap(),
                PolicyOutcome::Deny {
                    revision: revision(a_deny)
                },
                "{name}"
            );
        }
    }
    // Not widened: a call on records of B only resolves the active companies plus B.
    let on_b = partner_write(b);
    assert!(!on_b.widened());
    assert_eq!(
        f.resolve(clerk_ab, &[b], &on_b).await.unwrap(),
        PolicyOutcome::Unmanaged
    );
    assert_eq!(on_b.target_companies(), &[company_id(b)]);
    // a user allowed in A only meets A's revision as before
    assert_eq!(
        f.resolve(admin_a, &[], &create).await.unwrap(),
        PolicyOutcome::Deny {
            revision: revision(a_deny)
        }
    );

    f.sql("UPDATE res_company SET active=false WHERE id=$1", &[&a])
        .await;
    assert_eq!(
        f.resolve(clerk_ab, &[b], &uncompanied).await.unwrap(),
        PolicyOutcome::Unmanaged
    );
    f.sql("UPDATE res_company SET active=true WHERE id=$1", &[&a])
        .await;
    // A known company of the new records outside the caller's allowed companies is resolved too.
    f.archive(admin_a, a_deny).await;
    let route = |company| {
        approvers(
            select(
                policy("review", "write", "approve"),
                Some(company),
                Some("res.partner"),
                Some("write"),
            ),
            &[admin_ab],
            &[],
        )
    };
    let id = f.create_unfenced(admin_a, route(a)).await.unwrap();
    let (got, eligible) = approved_by(f.resolve(clerk_ab, &[b], &uncompanied).await.unwrap());
    assert_eq!(got, revision(id));
    assert_eq!(eligible, user_ids(&[admin_ab]));
    let overlap = f.create(admin_ab, route(b)).await.unwrap_err();
    assert!(
        overlap.message().contains("Different approval routes"),
        "{overlap}"
    );
    f.archive(admin_a, id).await;
    let c_deny = f
        .create_unfenced(
            admin_c,
            select(
                policy("c deny", "write", "deny"),
                Some(c),
                Some("res.partner"),
                None,
            ),
        )
        .await
        .unwrap();
    assert_eq!(
        f.resolve(clerk_ab, &[b], &create).await.unwrap(),
        PolicyOutcome::Unmanaged,
        "A and B have no active revision now"
    );
    let into_c = ApprovalCall::create("res.partner", "create", &[company_id(c)]).unwrap();
    assert_eq!(into_c.target_companies(), &[company_id(c)]);
    assert_eq!(
        f.resolve(clerk_ab, &[b], &into_c).await.unwrap(),
        PolicyOutcome::Deny {
            revision: revision(c_deny)
        }
    );
    // C's administrator, allowed in C only, meets C's revision for the same call
    assert_eq!(
        f.resolve(admin_c, &[], &into_c).await.unwrap(),
        PolicyOutcome::Deny {
            revision: revision(c_deny)
        }
    );
    f.db.cleanup().await.unwrap();
}

/// the requester is allowed in: an approver allowed only in the requester's active company is not
/// eligible for a create)
#[test]
fn a_widened_approval_needs_an_approver_of_every_allowed_company() {
    run(a_widened_approval_needs_an_approver_of_every_allowed_company_body);
}

async fn a_widened_approval_needs_an_approver_of_every_allowed_company_body() {
    let mut f = fixture().await;
    let b = f.main;
    let a = f.company("Company A").await;
    let admin = f
        .user("policy-admin", &[b, a], &[f.group_user, f.group_system])
        .await;
    let requester = f.user("requester", &[b, a], &[f.group_user]).await;
    let approver_a = f.user("approver-a", &[a], &[f.group_user]).await;
    let approver_ab = f.user("approver-ab", &[b, a], &[f.group_user]).await;
    f.refresh().await;
    let id = f
        .create_unfenced(
            admin,
            approvers(
                select(
                    policy("partners", "write", "approve"),
                    None,
                    Some("res.partner"),
                    None,
                ),
                &[approver_a, approver_ab],
                &[],
            ),
        )
        .await
        .unwrap();
    // a create by the requester active in A: approver-a is not allowed in B
    let create = ApprovalCall::create("res.partner", "create", &[]).unwrap();
    let (got, eligible) = approved_by(f.resolve(requester, &[a], &create).await.unwrap());
    assert_eq!(got, revision(id));
    assert_eq!(eligible, user_ids(&[approver_ab]));
    // not widened: a write on a partner of A, active in A, keeps approver-a
    let outcome = f.resolve(requester, &[a], &partner_write(a)).await.unwrap();
    let (_, eligible) = approved_by(outcome);
    assert_eq!(eligible, user_ids(&[approver_a, approver_ab]));
    // with approver-ab archived, nobody is allowed in every company of the create: refused
    f.sql(
        "UPDATE res_users SET active = false WHERE id = $1",
        &[&approver_ab],
    )
    .await;
    let error = f.resolve(requester, &[a], &create).await.unwrap_err();
    validation(&error, UNAPPROVABLE);
    let error = f.resolve(admin, &[a], &create).await.unwrap_err();
    validation(
        &error,
        &refused(
            id,
            "partners",
            "no eligible approver other than the requester is configured for this call.",
        ),
    );
    f.db.cleanup().await.unwrap();
}

#[test]
fn approval_requests_bind_exact_calls_and_execute_as_the_requester() {
    run(approval_request_flow);
}

#[test]
fn managed_password_policy_resolves_after_waiting_on_a_policy_revision() {
    run(|| async {
        use erp_addon_base::ir_approval_policy::{
            check_managed_password, prepare_managed_password,
        };
        use erp_orm::{BeginOptions, Isolation, rpc::Effect};
        use std::time::Duration;

        let mut f = fixture().await;
        let admin = f
            .user("policy-writer", &[f.main], &[f.group_system, f.group_user])
            .await;
        let subject = f
            .user("managed-password-actor", &[f.main], &[f.group_user])
            .await;
        f.refresh().await;
        let mut writer = f.begin(admin).await;
        writer
            .env()
            .records(MODEL)
            .unwrap()
            .create(
                &mut writer,
                vec![select(
                    policy("Deny password writes", "write", "deny"),
                    Some(f.main),
                    None,
                    None,
                )],
            )
            .await
            .unwrap();

        let orm = f.orm.clone();
        let (started, process) = tokio::sync::oneshot::channel();
        let checked = tokio::spawn(async move {
            let mut tx = orm
                .begin_opts(
                    BeginOptions::new(SUPERUSER_ID)
                        .isolation(Isolation::ReadCommitted)
                        .on_primary(),
                )
                .await
                .unwrap();
            let pid: i32 = tx.query("SELECT pg_backend_pid()", &[]).await.unwrap()[0].get(0);
            started.send(pid).unwrap();
            prepare_managed_password(&mut tx).await.unwrap();
            let result = check_managed_password(
                &mut tx,
                UserId::new(subject).unwrap(),
                "res.users",
                "change_password",
                Effect::Write,
            )
            .await;
            tx.rollback().await.unwrap();
            result
        });
        let pid = process.await.unwrap();
        let observer = f.db.client().await.unwrap();
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                let waiting: bool = observer.query_one(
                    "SELECT COALESCE((SELECT wait_event_type = 'Lock' FROM pg_stat_activity WHERE pid=$1), false)",
                    &[&pid],
                ).await.unwrap().get(0);
                if waiting {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        }).await.unwrap();
        writer.commit().await.unwrap();
        drop(writer);
        let error = checked.await.unwrap().unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Access);
        drop(observer);
        let Fixture { db, .. } = f;
        db.cleanup().await.unwrap();
    });
}

struct ApprovalHost;

impl erp_rpc::RpcHost for ApprovalHost {
    fn language_active(&self, code: &str) -> erp_fields::Result<bool> {
        Ok(code == "en_US")
    }

    fn has_capability(
        &self,
        _: &erp_orm::Principal,
        _: &erp_orm::Capability,
    ) -> erp_fields::Result<bool> {
        Ok(false)
    }
}

async fn approval_rpc(
    f: &Fixture,
    service: &erp_rpc::RpcService,
    user: i64,
    path: &str,
    body: serde_json::Value,
    key: Option<&str>,
) -> erp_rpc::RpcResponse {
    let mut tx = f.begin(user).await;
    let principal = tx.env().principal().clone();
    tx.rollback().await.unwrap();
    let mut call = erp_rpc::RpcCall::json2(
        path,
        serde_json::to_vec(&body).unwrap(),
        erp_rpc::Caller::Principal(principal),
    );
    if let Some(key) = key {
        call = call.idempotency_key(
            erp_rpc::IdempotencyKey::from_headers(&[key])
                .unwrap()
                .unwrap(),
        );
    }
    service.call(call).await
}

async fn approval_request_flow() {
    use serde_json::{Value as Json, json};
    let mut f = fixture().await;
    let mut audit = f
        .setup
        .begin_opts(
            erp_orm::BeginOptions::new(SUPERUSER_ID)
                .isolation(erp_orm::Isolation::ReadCommitted)
                .on_primary(),
        )
        .await
        .unwrap();
    audit.install_audit_schema().await.unwrap();
    audit.batch(erp_rpc::IDEMPOTENCY_DDL).await.unwrap();
    audit.commit().await.unwrap();
    drop(audit);

    let admin = f
        .user("approval-admin", &[f.main], &[f.group_system, f.group_user])
        .await;
    let requester = f
        .user(
            "approval-requester",
            &[f.main],
            &[f.group_system, f.group_user],
        )
        .await;
    let reviewer = f
        .user("approval-reviewer", &[f.main], &[f.group_user])
        .await;
    let partner = f
        .record(
            "res.partner",
            RawVals::new().set_cell("name", Cell::Str("Before approval".into())),
        )
        .await;
    f.refresh().await;
    let policy_id = f
        .create(
            admin,
            approvers(
                select(
                    policy("Partner write approval", "write", "approve"),
                    None,
                    Some("res.partner"),
                    Some("write"),
                ),
                &[reviewer],
                &[],
            ),
        )
        .await
        .unwrap();
    let service =
        erp_rpc::RpcService::new(f.orm.clone(), ApprovalHost, erp_rpc::RpcConfig::default())
            .attempt_gate(erp_cli::approval_rpc::ApprovalGate);
    const WRITE: &str = "/json/2/res.partner/write";
    const DECIDE: &str = "/json/2/ir.approval.request/erp_decide";
    const STATUS: &str = "/json/2/ir.approval.request/erp_status";
    const FIRST: &str = "019a0000-0000-7000-8000-000000000001";
    const SECOND: &str = "019a0000-0000-7000-8000-000000000002";
    const THIRD: &str = "019a0000-0000-7000-8000-000000000003";
    let values = |name| json!({"ids":[partner],"vals":{"name":name}});
    let body =
        |response: &erp_rpc::RpcResponse| serde_json::from_slice::<Json>(response.body()).unwrap();
    let pending_id = |response: &erp_rpc::RpcResponse| {
        assert_eq!(response.status(), 409, "{}", body(response));
        let id = body(response)["context"]["approval_request_id"]
            .as_i64()
            .unwrap();
        assert_eq!(response.approval_request_id(), Some(id));
        id
    };
    let id = pending_id(
        &approval_rpc(
            &f,
            &service,
            requester,
            WRITE,
            values("After approval"),
            Some(FIRST),
        )
        .await,
    );
    assert_eq!(
        pending_id(
            &approval_rpc(
                &f,
                &service,
                requester,
                WRITE,
                values("After approval"),
                Some(FIRST)
            )
            .await
        ),
        id
    );
    assert_eq!(
        approval_rpc(
            &f,
            &service,
            requester,
            WRITE,
            values("Tampered"),
            Some(FIRST)
        )
        .await
        .status(),
        409
    );
    assert_eq!(
        approval_rpc(
            &f,
            &service,
            requester,
            DECIDE,
            json!({"request_id":id,"approve":true}),
            None
        )
        .await
        .status(),
        403
    );
    assert_eq!(
        approval_rpc(
            &f,
            &service,
            reviewer,
            DECIDE,
            json!({"request_id":id,"approve":true}),
            None
        )
        .await
        .status(),
        200
    );
    // A decision does not keep its authority after the approver loses a required company.
    f.sql(
        "DELETE FROM res_company_users_rel WHERE user_id = $1 AND cid = $2",
        &[&reviewer, &f.main],
    )
    .await;
    let no_longer_eligible = approval_rpc(
        &f,
        &service,
        requester,
        WRITE,
        values("After approval"),
        Some(FIRST),
    )
    .await;
    assert_eq!(
        no_longer_eligible.status(),
        422,
        "{}",
        body(&no_longer_eligible)
    );
    f.sql(
        "INSERT INTO res_company_users_rel (user_id, cid) VALUES ($1, $2)",
        &[&reviewer, &f.main],
    )
    .await;
    let dispatched = approval_rpc(
        &f,
        &service,
        requester,
        WRITE,
        values("After approval"),
        Some(FIRST),
    )
    .await;
    assert_eq!(dispatched.status(), 200, "{}", body(&dispatched));
    assert!(
        approval_rpc(
            &f,
            &service,
            requester,
            WRITE,
            values("After approval"),
            Some(FIRST)
        )
        .await
        .replayed()
    );
    let receipt = approval_rpc(
        &f,
        &service,
        requester,
        STATUS,
        json!({"request_id":id}),
        None,
    )
    .await;
    let receipt = body(&receipt);
    assert_eq!(receipt["state"], "executed");
    let operation = receipt["operation"].as_str().unwrap();
    let row =
        f.db.client()
            .await
            .unwrap()
            .query_one(
                "SELECT name, write_uid::int8 FROM res_partner WHERE id=$1",
                &[&partner],
            )
            .await
            .unwrap();
    assert_eq!(row.get::<_, String>(0), "After approval");
    assert_eq!(row.get::<_, i64>(1), requester);
    let evidence =
        f.db.client()
            .await
            .unwrap()
            .query_one(
                "SELECT subject_id, model, method FROM erp_event.ir_audit_entry
         WHERE operation_id = $1::text::uuid AND origin = 'rpc' AND outcome = 'committed'",
                &[&operation],
            )
            .await
            .unwrap();
    assert_eq!(evidence.get::<_, i64>(0), requester);
    assert_eq!(evidence.get::<_, &str>(1), "res.partner");
    assert_eq!(evidence.get::<_, &str>(2), "write");

    let denied = pending_id(
        &approval_rpc(
            &f,
            &service,
            requester,
            WRITE,
            values("Denied"),
            Some(SECOND),
        )
        .await,
    );
    assert_eq!(
        approval_rpc(
            &f,
            &service,
            reviewer,
            DECIDE,
            json!({"request_id":denied,"approve":false}),
            None
        )
        .await
        .status(),
        200
    );
    assert_eq!(
        approval_rpc(
            &f,
            &service,
            requester,
            WRITE,
            values("Denied"),
            Some(SECOND)
        )
        .await
        .status(),
        403
    );
    let expiring = pending_id(
        &approval_rpc(
            &f,
            &service,
            requester,
            WRITE,
            values("Expired"),
            Some(THIRD),
        )
        .await,
    );
    let decision = json!({"request_id":expiring,"approve":true});
    let approved = approval_rpc(&f, &service, reviewer, DECIDE, decision.clone(), None).await;
    assert_eq!(body(&approved)["state"], "approved");
    f.sql(
        "UPDATE ir_approval_request SET expires_at = clock_timestamp() - interval '1 second'
         WHERE id=$1",
        &[&expiring],
    )
    .await;
    let expired = approval_rpc(
        &f,
        &service,
        requester,
        STATUS,
        json!({"request_id":expiring}),
        None,
    )
    .await;
    assert_eq!(body(&expired)["state"], "expired");
    assert_eq!(body(&expired)["can_decide"], false);
    let duplicate_decision = approval_rpc(&f, &service, reviewer, DECIDE, decision, None).await;
    assert_eq!(body(&duplicate_decision)["state"], "expired");
    assert_eq!(
        approval_rpc(
            &f,
            &service,
            requester,
            WRITE,
            values("Expired"),
            Some(THIRD)
        )
        .await
        .status(),
        409
    );
    // This editor's snapshot predates both independent submissions under the same revision.
    let mut stale = f.begin(admin).await;
    let revision = stale
        .env()
        .records(MODEL)
        .unwrap()
        .browse([policy_id])
        .unwrap();
    revision.read(&mut stale, &["active"]).await.unwrap();
    let submit = |key| {
        approval_rpc(
            &f,
            &service,
            requester,
            WRITE,
            values("Submitted during policy edit"),
            Some(key),
        )
    };
    let (first, second) = tokio::join!(
        submit("019a0000-0000-7000-8000-000000000004"),
        submit("019a0000-0000-7000-8000-000000000005"),
    );
    let overlapping = [pending_id(&first), pending_id(&second)];
    assert_ne!(overlapping[0], overlapping[1]);
    // Archiving and reactivating in a single transaction cannot revive either submission.
    for active in [false, true] {
        revision
            .write(
                &mut stale,
                RawVals::new().set_cell("active", Cell::Bool(active)),
            )
            .await
            .unwrap();
    }
    stale.commit().await.unwrap();
    drop(stale);
    for id in overlapping {
        let archived = approval_rpc(
            &f,
            &service,
            requester,
            STATUS,
            json!({"request_id":id}),
            None,
        )
        .await;
        assert_eq!(body(&archived)["state"], "expired");
        assert_eq!(body(&archived)["can_decide"], false);
    }
    let fresh = pending_id(&submit("019a0000-0000-7000-8000-000000000006").await);
    let current = approval_rpc(
        &f,
        &service,
        reviewer,
        STATUS,
        json!({"request_id":fresh}),
        None,
    )
    .await;
    assert_eq!(body(&current)["state"], "pending");
    assert_eq!(body(&current)["can_decide"], true);
    f.write(
        admin,
        policy_id,
        RawVals::new().set_cell("active", Cell::Bool(false)),
    )
    .await
    .unwrap();
    assert_eq!(
        approval_rpc(
            &f,
            &service,
            requester,
            WRITE,
            values("Expired"),
            Some(THIRD)
        )
        .await
        .status(),
        409,
        "archiving the policy cannot reopen a reserved approval key"
    );
    drop(service);
    let Fixture { db, .. } = f;
    db.cleanup().await.unwrap();
}

#[test]
fn requester_authority_is_scoped_to_the_company_and_never_implied_by_impersonation() {
    run(|| async {
        let mut f = fixture().await;
        let other = f.company("Other company").await;
        let companies = [f.main, other];
        let admin = f
            .user("review-admin", &companies, &[f.group_user, f.group_system])
            .await;
        let manager = f.user("review-manager", &companies, &[f.group_user]).await;
        let backup = f.user("review-backup", &companies, &[f.group_user]).await;
        f.refresh().await;

        let stages = Cell::Json(Arc::new(serde_json::json!([
            {"name":"Manager","user_ids":[admin,manager,backup]}
        ])));
        for (company, mode) in [(None, "independent"), (Some(f.main), "own")] {
            let values = select(
                policy("Local authority", "write", "approve"),
                company,
                Some("res.partner"),
                Some("write"),
            )
            .set_cell("review_steps", stages.clone())
            .set_cell("requester_authority", Cell::Str(mode.into()));
            f.create_unfenced(admin, values).await.unwrap();
        }
        let call = partner_write(f.main);
        let (_, covered) = approved_by(f.resolve(manager, &[f.main], &call).await.unwrap());
        assert!(covered.is_empty());
        let (_, independent) = approved_by(
            f.resolve(manager, &[other], &partner_write(other))
                .await
                .unwrap(),
        );
        assert_eq!(independent, user_ids(&[admin, backup]));

        let mut tx = f.begin(admin).await;
        let delegated = with_companies(&tx.env().with_user(manager), &[f.main]);
        let (_, required) = approved_by(resolve(&delegated, &mut tx, &call).await.unwrap());
        tx.rollback().await.unwrap();
        assert_eq!(required, user_ids(&[backup]));
    });
}
