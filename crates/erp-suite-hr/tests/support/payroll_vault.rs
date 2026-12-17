// SPDX-License-Identifier: MIT OR Apache-2.0
//! A fresh browser credential must unlock again after a dump/restore. No secret is printed.
use super::{create, named};
use erp_fields::{Cell, Condition, RecId};
use erp_orm::{Command, Orm, SUPERUSER_ID, Transaction};
use erp_security::{
    auth::{
        Auth, AuthConfig, ClientAddr, CredentialOptions, HashPool, Login, LoginRequest,
        SessionSecret, vault::VaultRequest,
    },
    resolver::Resolver,
    source::PolicySource,
};
use erp_testkit::{TestDb, tokio_postgres::config::Host};
use serde_json::{Value, json};
use std::{
    process::{Command as Program, Stdio},
    sync::Arc,
};

#[path = "payroll_vault_http.rs"]
mod http;

#[path = "payroll_vault_jobs.rs"]
mod jobs;

const NAME: &str = "hr_payroll.payroll";

async fn auth(db: &TestDb, orm: &Orm, runtime_role: bool) -> Arc<Auth> {
    let pool = if runtime_role {
        let mut config = db.config();
        config.options("-c role=pg_write_all_data");
        erp_orm::pool::create_pool(config, 8).unwrap()
    } else {
        db.pool().clone()
    };
    let registry = Arc::clone(orm.registry());
    let policy = PolicySource::build(Arc::clone(&registry), pool.clone())
        .await
        .unwrap();
    let secured = Orm::builder(Arc::clone(&registry), pool)
        .require_core_tables(erp_security::auth::core_tables())
        .resolver(Resolver::for_registry(&registry).unwrap())
        .policy(Arc::new(policy) as Arc<dyn erp_orm::PolicyProvider>)
        .impls(erp_modules::base_models::IMPLS.iter().copied())
        .constraints(erp_modules::base_models::CONSTRAINTS.iter().copied())
        .build()
        .unwrap();
    secured.check_audit_store().await.unwrap();
    Arc::new(
        Auth::new(secured, AuthConfig::DEFAULT, HashPool::global())
            .await
            .unwrap(),
    )
}
async fn login(auth: &Auth, name: &str, password: &str) -> Login {
    auth.authenticate(LoginRequest::new(
        name,
        password,
        ClientAddr::InProcess("vault-custody-test"),
    ))
    .await
    .unwrap()
}
fn request(value: Value) -> VaultRequest {
    serde_json::from_value(value).unwrap()
}
async fn manage(auth: &Auth, secret: &SessionSecret, args: Value) -> Value {
    let reply = auth.vault(secret, request(args)).await.unwrap();
    serde_json::to_value(reply).unwrap()
}
fn args(action: &str, extra: Value) -> Value {
    let mut v = json!({"action":action,"vault":NAME});
    v.as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    v
}
async fn add_user(
    tx: &mut Transaction,
    company: i64,
    name: &str,
    group: i64,
    password: &str,
) -> i64 {
    create(
        tx,
        "res.users",
        named(name, company)
            .set_cell("login", Cell::Str(name.into()))
            .set_cell("password", Cell::Str(password.into()))
            .set_commands(
                "group_ids",
                [Command::Set(vec![RecId::from_real(group).unwrap()])],
            )
            .set_commands(
                "company_ids",
                [Command::Set(vec![RecId::from_real(company).unwrap()])],
            ),
    )
    .await
    .ids()[0]
}
struct PayrollRpcHost;
impl erp_rpc::RpcHost for PayrollRpcHost {
    fn has_capability(
        &self,
        _: &erp_orm::Principal,
        _: &erp_orm::Capability,
    ) -> erp_fields::Result<bool> {
        Ok(false)
    }
}
#[derive(Debug)]
struct Browser {
    auth: Arc<Auth>,
    cookie: SessionSecret,
}
impl erp_rpc::RpcCredential for Browser {
    fn begin<'a>(
        &'a self,
        orm: &'a Orm,
        options: CredentialOptions,
    ) -> erp_orm::BoxFuture<'a, erp_fields::Result<Transaction>> {
        Box::pin(async move {
            if !Arc::ptr_eq(orm.registry(), self.auth.orm().registry()) {
                return Err(erp_fields::Error::programming("Unexpected RPC registry."));
            }
            Ok(self.auth.begin_session(&self.cookie, options).await?.tx)
        })
    }
}
async fn rpc_denial(auth: &Arc<Auth>, secret: &SessionSecret, slip: i64, kind: &str) {
    let mut initial = auth
        .begin_session(secret, CredentialOptions::new())
        .await
        .unwrap();
    let principal = initial.tx.env().principal().clone();
    initial.tx.rollback().await.unwrap();
    let rpc = erp_rpc::RpcService::new(
        auth.orm().clone(),
        PayrollRpcHost,
        erp_rpc::RpcConfig::default(),
    );
    let credential = Browser {
        auth: Arc::clone(auth),
        cookie: SessionSecret::from_cookie(&secret.to_cookie()).unwrap(),
    };
    let call = erp_rpc::RpcCall::json2(
        "/json/2/hr.payslip/read",
        serde_json::to_vec(&json!({"ids":[slip],"fields":["net_amount"]})).unwrap(),
        erp_rpc::Caller::Principal(principal),
    )
    .credential(Arc::new(credential));
    let reply = rpc.call(call).await;
    assert_eq!(reply.status(), 403);
    assert!(
        std::str::from_utf8(reply.body()).unwrap().contains(kind),
        "unexpected RPC error class"
    );
}
/// A host credential without the native browser-grant classification.
struct OrdinaryCredential;
impl erp_orm::CredentialCheck for OrdinaryCredential {
    type Accepted = ();
    type Refused = ();

    fn statement(&self) -> erp_fields::Result<erp_orm::ResolverStatement> {
        let fence = erp_orm::ResolverStatement::VAULT_SESSION_FENCE;
        Ok(erp_orm::ResolverStatement::new(
            format!("SELECT {fence} FROM erp_vault_member m LIMIT 1"),
            Vec::new(),
        ))
    }
    fn finish(
        &self,
        _: &[tokio_postgres::Row],
        _: &dyn erp_orm::AccessPolicy,
    ) -> erp_fields::Result<erp_orm::CredentialVerdict<(), ()>> {
        Ok(erp_orm::CredentialVerdict::Refused(()))
    }
}

async fn amount(auth: &Auth, secret: &SessionSecret, slip: i64) -> erp_fields::Result<Cell> {
    let mut begun = auth.begin_session(secret, CredentialOptions::new()).await?;
    let result = begun
        .tx
        .env()
        .records("hr.payslip")?
        .browse([slip])?
        .cell(&mut begun.tx, "net_amount")
        .await;
    begun.tx.rollback().await?;
    result
}
fn postgres_tool(binary: &str, db: &TestDb) -> Program {
    let mut tool = Program::new(binary);
    let config = db.config();
    match config.get_hosts().first() {
        Some(Host::Tcp(host)) => {
            tool.env("PGHOST", host);
        }
        #[cfg(unix)]
        Some(Host::Unix(path)) => {
            tool.env("PGHOST", path);
        }
        _ => {}
    }
    if let Some(port) = config.get_ports().first() {
        tool.env("PGPORT", port.to_string());
    }
    if let Some(user) = config.get_user() {
        tool.env("PGUSER", user);
    }
    if let Some(password) = config.get_password() {
        tool.env("PGPASSWORD", std::str::from_utf8(password).unwrap());
    }
    tool.env("PGDATABASE", db.name()).stderr(Stdio::null());
    tool
}
fn dump_restore(source: &TestDb, destination: &TestDb) {
    // Custom format streams directly into the new disposable database, without a file on disk.
    let mut dump = postgres_tool("pg_dump", source)
        .args(["--format=custom", "--no-owner", "--no-acl"])
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let pipe = dump.stdout.take().unwrap();
    let restore = postgres_tool("pg_restore", destination)
        .args([
            "--exit-on-error",
            "--no-owner",
            "--no-acl",
            "--dbname",
            destination.name(),
        ])
        .stdin(pipe)
        .stdout(Stdio::null())
        .status()
        .unwrap();
    assert!(dump.wait().unwrap().success(), "pg_dump failed");
    assert!(restore.success(), "pg_restore failed");
}
pub(super) async fn check(db: &TestDb, orm: &Orm, company: i64) {
    let client = db.client().await.unwrap();
    let mut setup = erp_testkit::begin_audited_fixture(orm, SUPERUSER_ID)
        .await
        .unwrap();
    let group = async |module: &str, name: &str| -> i64 {
        client.query_one("SELECT res_id FROM ir_model_data WHERE module=$1 AND name=$2 AND model='res.groups'",&[&module,&name]).await.unwrap().get(0)
    };
    let steward = group("hr_payroll", "group_payroll_manager").await;
    let member = group("hr_payroll", "group_payroll_user").await;
    let password = erp_testkit::fixtures::password();
    let phrase = erp_testkit::fixtures::password();
    let manager = add_user(&mut setup, company, "vault-steward", steward, &password).await;
    let finance = group("hr_payroll_account", "group_payroll_finance").await;
    setup
        .env()
        .records("res.users")
        .unwrap()
        .browse([manager])
        .unwrap()
        .write(
            &mut setup,
            erp_orm::RawVals::new().set_commands(
                "group_ids",
                [Command::Link(RecId::from_real(finance).unwrap())],
            ),
        )
        .await
        .unwrap();
    let invitee = add_user(&mut setup, company, "vault-member", member, &password).await;
    let outsider = group("base", "group_system").await;
    let admin_id = add_user(
        &mut setup,
        company,
        "vault-ordinary-admin",
        outsider,
        &password,
    )
    .await;
    // This administrator is granted model-level payroll read permission but has never
    // been invited into the vault. Exercise the key boundary even when role checks pass.
    setup
        .env()
        .records("res.users")
        .unwrap()
        .browse([admin_id])
        .unwrap()
        .write(
            &mut setup,
            erp_orm::RawVals::new().set_commands(
                "group_ids",
                [Command::Link(RecId::from_real(member).unwrap())],
            ),
        )
        .await
        .unwrap();
    setup.commit().await.unwrap();
    drop(setup);
    client.execute("INSERT INTO ir_access_protection(id,enabled,fence) VALUES(1,true,false) ON CONFLICT(id) DO UPDATE SET enabled=true",&[]).await.unwrap();
    // PostgreSQL's predefined writer can modify application records but does not own
    // them. Verify founding and rotation on the same restricted connection as the session.
    client.batch_execute("GRANT USAGE ON SCHEMA public TO pg_write_all_data; GRANT EXECUTE ON FUNCTION public.erp_node_feature_snapshot(text), public.erp_node_feature_protect(text,integer,uuid,bytea,bigint,boolean) TO pg_write_all_data; GRANT SELECT ON ALL TABLES IN SCHEMA public TO pg_write_all_data; GRANT SELECT,UPDATE ON ALL SEQUENCES IN SCHEMA public TO pg_write_all_data").await.unwrap();
    let a = auth(db, orm, true).await;
    let owner = login(&a, "vault-steward", &password).await;
    let member = login(&a, "vault-member", &password).await;
    let admin = login(&a, "vault-ordinary-admin", &password).await;
    let os = owner.session().secret();
    let ms = member.session().secret();
    let slip: i64 = client
        .query_one(
            "SELECT id FROM hr_payslip WHERE net_amount IS NOT NULL ORDER BY id LIMIT 1",
            &[],
        )
        .await
        .unwrap()
        .get(0);
    let mut no_ddl = a.orm().begin(SUPERUSER_ID).await.unwrap();
    assert!(
        no_ddl
            .execute(
                "ALTER TABLE hr_payslip ADD COLUMN vault_test_must_be_refused text",
                &[]
            )
            .await
            .is_err()
    );
    no_ddl.rollback().await.unwrap();
    drop(no_ddl);
    let before = amount(&a, os, slip).await.unwrap();
    assert_eq!(
        amount(&a, admin.session().secret(), slip).await.unwrap(),
        before
    );
    let fail = a
        .vault(
            admin.session().secret(),
            request(args("found", json!({"passphrase":phrase}))),
        )
        .await;
    assert!(fail.is_err());
    let expired = login(&a, "vault-steward", &password).await;
    client.execute("UPDATE erp_session SET expires_at=clock_timestamp()-interval '1 second' WHERE id=$1::text::uuid",&[&expired.session().id().to_text()]).await.unwrap();
    assert!(
        a.vault(
            expired.session().secret(),
            request(args("found", json!({"passphrase":phrase})))
        )
        .await
        .is_err()
    );
    let founded = manage(&a, os, args("found", json!({"passphrase":phrase}))).await;
    assert!(
        founded["recovery_code"]
            .as_str()
            .is_some_and(|code| code.len() >= 40)
    );
    let a = auth(db, orm, true).await;
    rpc_denial(
        &a,
        admin.session().secret(),
        slip,
        "erp.exceptions.NotVaultMember",
    )
    .await;
    let invitation = manage(&a, os, args("invite", json!({"target":invitee}))).await;
    let redeem = args(
        "redeem",
        json!({"code":invitation["code"],"passphrase":phrase}),
    );
    manage(&a, ms, redeem.clone()).await;
    assert!(a.vault(ms, request(redeem)).await.is_err());
    assert_eq!(amount(&a, ms, slip).await.unwrap(), before);
    manage(&a, ms, args("lock", json!({}))).await;
    rpc_denial(&a, ms, slip, "erp.exceptions.VaultLocked").await;
    assert_eq!(
        amount(&a, ms, slip).await.unwrap_err().condition(),
        Some(Condition::VaultLocked)
    );
    assert!(
        a.vault(
            ms,
            request(args("open", json!({"passphrase":"wrong passphrase"})))
        )
        .await
        .is_err()
    );
    manage(&a, ms, args("open", json!({"passphrase":phrase}))).await;
    http::check(&a, ms, slip).await;
    // The authenticated shell opens a read-only credential transaction on the primary.
    // Its fence prevents concurrent custody changes until that transaction ends.
    let can_rotate = async || {
        client.query_one(
            "SELECT pg_try_advisory_xact_lock(hashtextextended('erpforall.vault:' || $1::text, 0))",
            &[&NAME],
        ).await.unwrap().get::<_, bool>(0)
    };
    let refusal = a
        .orm()
        .begin_credential(
            CredentialOptions::new().read_only("ordinary.credential"),
            &OrdinaryCredential,
        )
        .await
        .err()
        .unwrap();
    assert_eq!(refusal.kind(), erp_fields::ErrorKind::Programming);
    assert!(
        refusal
            .message()
            .contains("pg_try_advisory_xact_lock_shared")
    );
    let mut ordinary = a
        .begin_session(
            admin.session().secret(),
            CredentialOptions::new().read_only("web.bootstrap"),
        )
        .await
        .unwrap()
        .tx;
    assert!(can_rotate().await);
    ordinary.rollback().await.unwrap();
    drop(ordinary);
    for commit in [true, false] {
        let mut shell = a
            .begin_session(ms, CredentialOptions::new().read_only("web.bootstrap"))
            .await
            .unwrap()
            .tx;
        assert_eq!(
            shell
                .query("SHOW transaction_read_only", &[])
                .await
                .unwrap()[0]
                .get::<_, String>(0),
            "on"
        );
        assert!(!can_rotate().await);
        let refused = shell
            .query("SELECT pg_try_advisory_xact_lock_shared(1::bigint)", &[])
            .await
            .unwrap_err();
        assert_eq!(refused.kind(), erp_fields::ErrorKind::Programming);
        if commit {
            shell.commit().await.unwrap()
        } else {
            shell.rollback().await.unwrap()
        }
        assert!(can_rotate().await);
    }
    let mut current = a.begin_session(ms, CredentialOptions::new()).await.unwrap();
    current.tx.rollback().await.unwrap();
    let rotated = a.rotate(&current.session, ms).await.unwrap().unwrap();
    drop(current);
    assert_eq!(amount(&a, &rotated, slip).await.unwrap(), before);
    let waiting = jobs::compute_and_queue_again(db, &a, &rotated, os, company).await;
    manage(&a, os, args("revoke", json!({"target":invitee}))).await;
    jobs::check_revoked(db, &a, waiting).await;
    assert!(amount(&a, &rotated, slip).await.is_err());
    let recovered = manage(
        &a,
        os,
        args(
            "recover",
            json!({"code":founded["recovery_code"],"passphrase":phrase}),
        ),
    )
    .await;
    assert!(recovered.get("recovery_code").is_some());
    assert!(
        a.vault(
            os,
            request(args(
                "recover",
                json!({"code":founded["recovery_code"],"passphrase":phrase})
            ))
        )
        .await
        .is_err()
    );
    let rotate = args("rotate", json!({"passphrase":phrase}));
    let queued = manage(&a, os, rotate.clone()).await;
    let repeated = manage(&a, os, rotate).await;
    assert_eq!(queued["job_id"], repeated["job_id"]);
    assert!(repeated.get("recovery_code").is_none());
    let runner = erp_orm::jobs::JobRunner::builder(
        a.orm().clone(),
        erp_security::jobs::SecurityJobPrincipalResolver,
    )
    .only_caller_kinds(&["base.vault_rotate".to_string()])
    .unwrap()
    .build()
    .unwrap();
    assert_eq!(runner.tick().await.unwrap().claimed, 1);
    assert_eq!(
        client
            .query_one("SELECT epoch FROM ir_vault WHERE name=$1", &[&NAME])
            .await
            .unwrap()
            .get::<_, i64>(0),
        2
    );
    assert_eq!(queued["epoch"], 2);
    let restored = TestDb::create().await.unwrap();
    dump_restore(db, &restored);
    // Model a different cluster whose latest assigned transaction ID is much smaller.
    restored
        .client()
        .await
        .unwrap()
        .query_one(
            "SELECT setval('erp_vault_change',pg_current_xact_id()::text::bigint+100000,true)",
            &[],
        )
        .await
        .unwrap();
    let restored_auth = auth(&restored, orm, false).await;
    let new_login = login(&restored_auth, "vault-steward", &password).await;
    let fresh = new_login.session().secret();
    assert_eq!(
        amount(&restored_auth, fresh, slip)
            .await
            .unwrap_err()
            .condition(),
        Some(Condition::VaultLocked)
    );
    manage(
        &restored_auth,
        fresh,
        args("open", json!({"passphrase":phrase})),
    )
    .await;
    assert_eq!(amount(&restored_auth, fresh, slip).await.unwrap(), before);
    restored_auth
        .logout(new_login.session().id())
        .await
        .unwrap();
    assert!(amount(&restored_auth, fresh, slip).await.is_err());
}
