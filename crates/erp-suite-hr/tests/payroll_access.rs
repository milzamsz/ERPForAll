// SPDX-License-Identifier: MIT OR Apache-2.0
//! Payslip confidentiality and approval-time consistency across pay runs.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "integration fixture"
)]

use erp_fields::{Cell, Date, Decimal, RecId};
use erp_modules::{AddonIndex, InitOptions, ModuleName, ModuleSystem};
use erp_orm::{Command, Context, Orm, RawVals, Records, SUPERUSER_ID, Transaction};
use erp_rpc::{Caller, RpcCall, RpcConfig, RpcService};
use erp_security::auth::{Auth, ClientAddr, CredentialOptions, HashPool, LoginRequest};
use erp_security::{resolver::Resolver, source::PolicySource};
use erp_testkit::TestDb;
use serde_json::{Value, json};
use std::{path::Path, sync::Arc};

struct Host;
impl erp_rpc::RpcHost for Host {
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

async fn create(tx: &mut Transaction, model: &str, vals: RawVals) -> Records {
    tx.env()
        .records(model)
        .unwrap()
        .create(tx, vec![vals])
        .await
        .unwrap_or_else(|e| panic!("{model}: {e}"))
}
fn named(name: &str, company: i64) -> RawVals {
    RawVals::new()
        .set_cell("name", Cell::Str(name.into()))
        .set_cell("company_id", Cell::Id(company))
}
async fn call(
    service: &RpcService,
    who: &erp_orm::Principal,
    model: &str,
    method: &str,
    body: &Value,
) -> (u16, Value) {
    let response = service
        .call(RpcCall::json2(
            &format!("/json/2/{model}/{method}"),
            serde_json::to_vec(body).unwrap(),
            Caller::Principal(who.clone()),
        ))
        .await;
    let json = serde_json::from_slice(response.body()).unwrap();
    (response.status(), json)
}

async fn principal(auth: &Auth, login: &str, password: &str) -> erp_orm::Principal {
    let session = auth
        .authenticate(LoginRequest::new(
            login,
            password,
            ClientAddr::InProcess("hr-company-access-test"),
        ))
        .await
        .unwrap();
    let mut begun = auth
        .begin_session(session.session().secret(), CredentialOptions::new())
        .await
        .unwrap();
    let principal = begun.tx.env().principal().clone();
    begun.tx.rollback().await.unwrap();
    principal
}

/// The linked user reads the employee's payslips: a person who may not see pay cannot link
/// anybody to an employee with payslips. Removing the link needs no payroll role.
async fn verify_linked_user(
    service: &RpcService,
    outsiders: [&erp_orm::Principal; 2],
    officer: &erp_orm::Principal,
    employee: i64,
    owner: i64,
) {
    let link = async |who: &erp_orm::Principal, user: Value| {
        call(
            service,
            who,
            "hr.employee",
            "write",
            &json!({"ids":[employee],"vals":{"user_id":user}}),
        )
        .await
    };
    for person in outsiders {
        // the same user again is not a change
        let (status, reply) = link(person, json!(owner)).await;
        assert_eq!(status, 200, "{reply}");
        for removed in [false, true] {
            if removed {
                let (status, reply) = link(person, json!(false)).await;
                assert_eq!(status, 200, "{reply}");
            }
            let (status, reply) = link(person, json!(person.subject().get())).await;
            assert_eq!(status, 403, "{reply}");
            assert!(reply.to_string().contains("Payroll Officer"), "{reply}");
            for model in ["hr.payslip", "hr.payslip.line"] {
                let (status, rows) = call(
                    service,
                    person,
                    model,
                    "search_read",
                    &json!({"domain":[],"fields":["name"]}),
                )
                .await;
                assert_eq!(status, 200, "{rows}");
                assert!(rows.as_array().unwrap().is_empty(), "{rows}");
            }
        }
        let (status, reply) = link(officer, json!(owner)).await;
        assert_eq!(status, 200, "{reply}");
    }
}

async fn seed_company(
    tx: &mut Transaction,
    company: i64,
    first: &Cell,
    people: &[(&str, Option<i64>)],
) {
    let structure = create(tx, "hr.payroll.structure", named("Salary", company))
        .await
        .ids()[0];
    create(
        tx,
        "hr.salary.rule",
        named("Basic", company)
            .set_cell("structure_id", Cell::Id(structure))
            .set_cell("code", Cell::Str("BASIC".into()))
            .set_cell("kind", Cell::Str("luau".into()))
            .set_cell(
                "formula",
                Cell::Str("return money.add(wage,contract_values.BONUS)".into()),
            ),
    )
    .await;
    for (name, member) in people.iter().copied() {
        let mut vals = named(name, company);
        if let Some(member) = member {
            vals = vals.set_cell("user_id", Cell::Id(member));
        }
        let person = create(tx, "hr.employee", vals).await.ids()[0];
        let contract = create(
            tx,
            "hr.employee.version",
            RawVals::new()
                .set_cell("name", Cell::Str("Agreement".into()))
                .set_cell("employee_id", Cell::Id(person))
                .set_cell("date_start", first.clone())
                .set_cell("payroll_structure_id", Cell::Id(structure))
                .set_cell("wage", Cell::Decimal(Decimal::from(1000))),
        )
        .await;
        create(
            tx,
            "hr.payroll.contract.parameter",
            RawVals::new()
                .set_cell("company_id", Cell::Id(company))
                .set_cell("contract_id", Cell::Id(contract.ids()[0]))
                .set_cell("code", Cell::Str("BONUS".into()))
                .set_cell(
                    "amount",
                    Cell::Decimal(Decimal::from_str_exact("150.12345678").unwrap()),
                ),
        )
        .await;
    }
}
fn system_for_pool(pool: erp_testkit::deadpool_postgres::Pool) -> ModuleSystem {
    let root = std::env::var_os("ERP_TEST_ADDONS_ROOT")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| Path::new(env!("CARGO_MANIFEST_DIR")).join("../../addons"));
    let root = root.canonicalize().unwrap();
    let addons = [
        &erp_addon_base::ADDON,
        &erp_addon_web::ADDON,
        &erp_addon_web_gantt::ADDON,
        &erp_addon_uom::ADDON,
        &erp_addon_mail::ADDON,
        &erp_addon_approvals::ADDON,
        &erp_addon_hr::ADDON,
        &erp_addon_hr_leave::ADDON,
        &erp_addon_hr_payroll::ADDON,
    ];
    let mut index = AddonIndex::new(true);
    for a in addons {
        index.add_dev_path(root.join(a.name));
    }
    let identities = index
        .discover_entries()
        .unwrap()
        .into_iter()
        .map(|(name, entry)| {
            let identity = erp_modules::artifact_identity::ArtifactSnapshot::capture(
                name.as_str(),
                Path::new(entry.source_location()),
            )
            .unwrap();
            (name, identity.digest().to_owned())
        })
        .collect();
    // this node has field keys, so payroll amounts are sealed: a fixed test key, never a deployment's
    erp_orm::field_encryption::install(
        erp_orm::field_encryption::FieldKeys::parse(
            "t1 BwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwc=\n",
        )
        .unwrap(),
    )
    .unwrap();
    ModuleSystem::builder(pool, index)
        .native_artifact_identities(identities)
        .view_types(erp_addon_web::view_type_contributions())
        .view_types(erp_addon_web_gantt::view_type_contributions())
        .require_core_tables(erp_security::auth::core_tables())
        .require_core_tables(erp_addon_base::partner_hierarchy::core_tables())
        .code(addons)
        .build()
        .unwrap()
}

/// `s` is the external id of the system administrators, `m` of the payroll managers.
const SYSTEM_AND_MANAGER: &str = "s.module='base' AND s.name='group_system' \
     AND s.model='res.groups' AND m.module='hr_payroll' AND m.name='group_payroll_manager' \
     AND m.model='res.groups'";

async fn set_payroll_review(tx: &mut Transaction, company: i64, enabled: bool) {
    use erp_addon_base::ir_config_setting::{read_values, write_values};
    use erp_sdk::views::wire::{SettingsScope, WireId};
    let env = tx.env().with_company(company).unwrap();
    let scope = || SettingsScope::Company {
        company_id: WireId::try_from(u64::try_from(company).unwrap()).unwrap(),
    };
    let key = "approvals.payroll";
    let current = read_values(&env, tx, scope(), vec![key.into()])
        .await
        .unwrap();
    let revision = erp_sdk::serde_json::json!(current)["revision"]
        .as_str()
        .unwrap()
        .to_owned();
    write_values(
        &env,
        tx,
        scope(),
        revision,
        vec![(key.into(), erp_fields::Value::Bool(enabled))],
    )
    .await
    .unwrap();
}

async fn check() {
    let db = TestDb::builder().pool_size(10).create().await.unwrap();
    let system = system_for_pool(db.pool().clone());
    let init = Box::pin(system.initialize(InitOptions::new().with_skip_auto_install(true)))
        .await
        .unwrap();
    let env = init.orm.env(SUPERUSER_ID, Context::new());
    let payroll = [ModuleName::new("hr_payroll").unwrap()];
    let outcome = Box::pin(system.button_immediate_install(&env, &payroll))
        .await
        .unwrap();
    assert!(outcome.post_commit.is_clean());
    let client = db.client().await.unwrap();
    let company: i64 = client
        .query_one(
            "SELECT res_id FROM ir_model_data WHERE module='base' AND name='main_company'",
            &[],
        )
        .await
        .unwrap()
        .get(0);
    let mut tx = erp_testkit::begin_audited_fixture_with(
        &outcome.orm,
        erp_orm::BeginOptions::new(SUPERUSER_ID).context(Context::new().with_company_id(company)),
    )
    .await
    .unwrap();

    let password = erp_testkit::fixtures::password();
    let user = async |tx: &mut Transaction, name: &str, module: &str, group: &str| {
        let group: i64 = client
            .query_one(
                "SELECT res_id FROM ir_model_data WHERE module=$1 AND name=$2",
                &[&module, &group],
            )
            .await
            .unwrap()
            .get(0);
        create(
            tx,
            "res.users",
            named(name, company)
                .set_cell("login", Cell::Str(name.into()))
                .set_cell("password", Cell::Str(password.as_str().into()))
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
    };
    user(&mut tx, "payroll-fixture-admin", "base", "group_system").await;
    user(
        &mut tx,
        "payroll-reviewer",
        "hr_payroll",
        "group_payroll_manager",
    )
    .await;
    user(&mut tx, "legacy-hr-officer", "hr", "group_hr_user").await;
    user(&mut tx, "legacy-hr-manager", "hr", "group_hr_manager").await;
    let own = user(&mut tx, "payroll-owner", "base", "group_user").await;
    user(
        &mut tx,
        "payroll-officer",
        "hr_payroll",
        "group_payroll_user",
    )
    .await;
    tx.commit().await.unwrap();
    drop(tx);
    let implications = async || -> i64 {
        client
            .query_one(
                &format!(
                    "SELECT count(*) FROM res_groups_implied_rel r, ir_model_data s, \
                     ir_model_data m WHERE r.gid=s.res_id AND r.hid=m.res_id \
                     AND {SYSTEM_AND_MANAGER}"
                ),
                &[],
            )
            .await
            .unwrap()
            .get(0)
    };
    // a new database ships no implication from the administrators to the payroll managers
    assert_eq!(implications().await, 0);
    // a database installed before 1.2 has it: the upgrade withdraws it
    client
        .execute(
            &format!(
                "INSERT INTO res_groups_implied_rel(gid,hid) SELECT s.res_id,m.res_id \
                 FROM ir_model_data s, ir_model_data m WHERE {SYSTEM_AND_MANAGER}"
            ),
            &[],
        )
        .await
        .unwrap();
    client
        .execute(
            "UPDATE ir_module_module SET latest_version='1.1.1' WHERE name='hr_payroll'",
            &[],
        )
        .await
        .unwrap();
    assert_eq!(implications().await, 1);
    // Prior to HR 1.8 the payroll officers had no explicit implication to Compensation.
    client
        .batch_execute(
            "UPDATE ir_module_module SET latest_version='1.7.0' WHERE name='hr';
         DELETE FROM res_groups_implied_rel r USING ir_model_data p, ir_model_data c
         WHERE p.module='hr_payroll' AND p.name='group_payroll_user' AND p.model='res.groups'
           AND c.module='hr' AND c.name='group_hr_compensation' AND c.model='res.groups'
           AND r.gid=p.res_id AND r.hid=c.res_id",
        )
        .await
        .unwrap();
    // ... and holds its amounts in clear columns: the upgrade turns them into envelope columns
    client
        .batch_execute(
            "DROP TRIGGER erp_vault_net_amount ON hr_payslip; \
             DROP TRIGGER erp_vault_amount ON hr_payslip_line; \
             DROP TRIGGER erp_vault_calculation ON hr_payslip_line; \
             ALTER TABLE hr_payslip ALTER COLUMN net_amount TYPE numeric USING NULL; \
             ALTER TABLE hr_payslip_line ALTER COLUMN amount TYPE numeric USING NULL; \
             ALTER TABLE hr_payslip_line ALTER COLUMN calculation TYPE text USING NULL",
        )
        .await
        .unwrap();
    let system = system_for_pool(db.pool().clone());
    // a node with field keys does not serve clear pay columns; the load before the upgrade passes
    let refused = Box::pin(system.load()).await.err().unwrap();
    assert!(
        format!("{refused:?}").contains("the column still holds clear values"),
        "{refused:?}"
    );
    let before = Box::pin(system.load_before_operation()).await.unwrap();
    assert!(
        before.post_commit_pending.is_empty(),
        "{:?}",
        before.post_commit_pending
    );
    let outcome = Box::pin(system.button_immediate_upgrade(
        &system.system_env(Context::new()),
        &[ModuleName::new("hr").unwrap()],
    ))
    .await
    .unwrap();
    assert!(outcome.post_commit.is_clean(), "{:?}", outcome.post_commit);
    assert_eq!(implications().await, 0);
    let orm = Box::pin(system.load()).await.unwrap().orm;
    let mut tx = erp_testkit::begin_audited_fixture_with(
        &orm,
        erp_orm::BeginOptions::new(SUPERUSER_ID).context(Context::new().with_company_id(company)),
    )
    .await
    .unwrap();
    let first = Cell::Date(Date::from_ymd(2026, 1, 1).unwrap());
    let last = Cell::Date(Date::from_ymd(2026, 1, 31).unwrap());
    seed_company(
        &mut tx,
        company,
        &first,
        &[("My employee", Some(own)), ("My colleague", None)],
    )
    .await;
    // The leave addon has its own approval tests. Seed the persisted upstream slots here so
    // payroll independently checks accepted versus pending leave and clipped local-date hours.
    tx.execute("UPDATE hr_employee SET work_schedule_id=(SELECT res_id FROM ir_model_data WHERE module='hr_leave' AND name='office_schedule') WHERE company_id=$1 AND (user_id=$2 OR name='My colleague')", &[&company,&own]).await.unwrap();
    // The colleague works a 3 hour shift on a Wednesday and one of 2 hours on a Saturday.
    tx.execute("INSERT INTO hr_employee_shift(name,employee_id,company_id,start_at,end_at) SELECT 'Short shift',e.id,e.company_id,s.start_at,s.end_at FROM hr_employee e CROSS JOIN (VALUES ('2026-01-07 01:00'::timestamp,'2026-01-07 04:00'::timestamp),('2026-01-10 01:00','2026-01-10 03:00')) s(start_at,end_at) WHERE e.company_id=$1 AND e.name='My colleague'", &[&company]).await.unwrap();
    tx.execute("INSERT INTO hr_attendance(employee_id,company_id,revision,check_in,check_out,voided) SELECT e.id,e.company_id,1,a.start_at,a.end_at,a.voided FROM hr_employee e CROSS JOIN (VALUES ('2025-12-31 16:00'::timestamp,'2025-12-31 19:00'::timestamp,false),('2026-01-08 01:00','2026-01-08 09:00',true)) a(start_at,end_at,voided) WHERE e.user_id=$1", &[&own]).await.unwrap();
    for (label, state) in [
        ("Frozen approved hours", "approved"),
        ("Pending hours", "draft"),
    ] {
        tx.execute("WITH source_request AS (INSERT INTO hr_leave_request(name,company_id,employee_id,type_id,unit,start_on,end_on,state) SELECT $2,e.company_id,e.id,t.res_id,'day','2026-01-05','2026-01-05',$3 FROM hr_employee e CROSS JOIN ir_model_data t WHERE e.user_id=$1 AND t.module='hr_leave' AND t.name='type_sick' RETURNING id) INSERT INTO hr_leave_slot(request_id,day,start_at,end_at) SELECT id,'2026-01-05','2026-01-05 02:00','2026-01-05 04:00' FROM source_request", &[&own,&label,&state]).await.unwrap();
    }
    // Two unpaid hours on a working day, and two on a day that became a holiday afterwards.
    tx.execute("INSERT INTO hr_leave_holiday(name,company_id,day,kind) VALUES ('Local closure',$1,'2026-01-20','local')", &[&company]).await.unwrap();
    tx.execute("WITH source_request AS (INSERT INTO hr_leave_request(name,company_id,employee_id,type_id,unit,start_on,end_on,state) SELECT 'Unpaid hours',e.company_id,e.id,t.res_id,'day',d.day,d.day,'approved' FROM hr_employee e CROSS JOIN ir_model_data t CROSS JOIN (VALUES ('2026-01-06'::date),('2026-01-20')) d(day) WHERE e.user_id=$1 AND t.module='hr_leave' AND t.name='type_unpaid' RETURNING id,start_on) INSERT INTO hr_leave_slot(request_id,day,start_at,end_at) SELECT id,start_on,start_on+interval '2 hours',start_on+interval '4 hours' FROM source_request", &[&own]).await.unwrap();
    let batch = async |tx: &mut Transaction, name: &str, kind: &str| {
        let r = create(
            tx,
            "hr.payslip.run",
            named(name, company)
                .set_cell("kind", Cell::Str(kind.into()))
                .set_cell("date_from", first.clone())
                .set_cell("date_to", last.clone()),
        )
        .await;
        if kind == "adjustment" {
            // an adjustment pays the contracts that have an input in it
            tx.flush().await.unwrap();
            for row in tx
                .query(
                    "SELECT id,employee_id FROM hr_employee_version
                     WHERE company_id=$1 AND payroll_structure_id IS NOT NULL",
                    &[&company],
                )
                .await
                .unwrap()
            {
                create(
                    tx,
                    "hr.payslip.input",
                    RawVals::new()
                        .set_cell("company_id", Cell::Id(company))
                        .set_cell("run_id", Cell::Id(r.ids()[0]))
                        .set_cell("employee_id", Cell::Id(row.get(1)))
                        .set_cell("contract_id", Cell::Id(row.get(0)))
                        .set_cell("code", Cell::Str("SUPPLEMENT".into()))
                        .set_cell("amount", Cell::Decimal(Decimal::ONE)),
                )
                .await;
            }
        }
        r.call::<_, ()>(tx, "action_compute", ()).await.unwrap();
        r.ids()[0]
    };
    // A withdrawal closes the shared request without publishing a payroll revision.
    set_payroll_review(&mut tx, company, true).await;
    let trial = batch(&mut tx, "Review and reset", "adjustment").await;
    // Turning the setting off affects new batches only. The pending review is preserved.
    set_payroll_review(&mut tx, company, false).await;
    let review = tx
        .query(
            "SELECT id,document_title FROM ir_approval_request
             WHERE target_model='hr.payslip.run' AND document_id=$1 AND state='pending'",
            &[&trial],
        )
        .await
        .unwrap();
    assert_eq!(review.len(), 1);
    assert_eq!(
        review[0].get::<_, String>(1),
        format!("Payroll batch #{trial}")
    );
    tx.env()
        .records("hr.payslip.run")
        .unwrap()
        .browse([trial])
        .unwrap()
        .call::<_, ()>(&mut tx, "action_reset", ())
        .await
        .unwrap();
    assert_eq!(
        tx.query(
            "SELECT FROM ir_approval_request WHERE id=$1 AND state='cancelled'",
            &[&review[0].get::<_, i64>(0)]
        )
        .await
        .unwrap()
        .len(),
        1
    );
    let approved = batch(&mut tx, "January", "regular").await;
    let open = batch(&mut tx, "January supplement", "adjustment").await;
    assert!(tx.query(
        "SELECT FROM ir_approval_request WHERE target_model='hr.payslip.run' AND document_id=ANY($1)",
        &[&vec![approved,open]],
    ).await.unwrap().is_empty());
    tx.commit().await.unwrap();
    drop(tx);
    let mut tx = orm
        .begin_with(SUPERUSER_ID, Context::new().with_company_id(company))
        .await
        .unwrap();
    // the database holds only envelopes of the amounts and of what a slip was computed from
    let sealed: i64 = client
        .query_one(
            "SELECT count(*) FROM information_schema.columns WHERE udt_name = 'bytea' \
             AND (table_name::text, column_name::text) IN (('hr_payslip','calculation_context'), \
             ('hr_payslip','net_amount'), ('hr_payslip_line','amount'), \
             ('hr_payslip_line','calculation'), ('hr_payslip_input','amount'), \
             ('hr_payroll_contract_parameter','amount'))",
            &[],
        )
        .await
        .unwrap()
        .get(0);
    assert_eq!(sealed, 6);
    let leaked: i64 = client
        .query_one(
            "SELECT count(*) FROM hr_payslip \
             WHERE position(convert_to('BONUS', 'UTF8') IN calculation_context) > 0",
            &[],
        )
        .await
        .unwrap()
        .get(0);
    assert_eq!(leaked, 0);
    let hours = async |tx: &mut Transaction, person: &str| -> Value {
        let slip = tx
            .env()
            .records("hr.payslip")
            .unwrap()
            .search(
                tx,
                &(erp_sdk::Domain::condition("employee_id.name", erp_sdk::Operator::Eq, person)
                    .unwrap()
                    & erp_sdk::Domain::condition("run_id", erp_sdk::Operator::Eq, approved)
                        .unwrap()),
            )
            .await
            .unwrap();
        let Cell::Str(context) = slip.cell(tx, "calculation_context").await.unwrap() else {
            panic!("the slip has no calculation context");
        };
        serde_json::from_str(&context).unwrap()
    };
    let totals = hours(&mut tx, "My employee").await;
    assert_eq!(totals["contract_values"]["BONUS"], "150.12345678");
    let check = |totals: &Value, key: &str, n: i64| {
        let value = Decimal::from_str_exact(totals[key].as_str().unwrap()).unwrap();
        assert_eq!(value, Decimal::from(n), "{key}");
    };
    for (key, n) in [
        ("scheduled_days", 21),
        ("scheduled_hours", 168),
        ("worked_days", 1),
        ("worked_hours", 2),
        ("leave_hours", 6),
        ("unpaid_leave_hours", 2),
    ] {
        check(&totals, key, n);
    }
    // 20 office days of 8 hours, the shift instead of the Wednesday, and the Saturday shift
    let totals = hours(&mut tx, "My colleague").await;
    check(&totals, "scheduled_days", 22);
    check(&totals, "scheduled_hours", 165);
    check(&totals, "unpaid_leave_hours", 0);
    let runs = tx.env().records("hr.payslip.run").unwrap();
    runs.browse([approved])
        .unwrap()
        .call::<_, ()>(&mut tx, "action_approve", ())
        .await
        .unwrap();
    let mut contender = orm
        .begin_with(SUPERUSER_ID, Context::new().with_company_id(company))
        .await
        .unwrap();
    let competing_run = contender
        .env()
        .records("hr.payslip.run")
        .unwrap()
        .browse([open])
        .unwrap();
    assert_eq!(
        competing_run.cell(&mut contender, "state").await.unwrap(),
        Cell::Str("computed".into())
    );
    let (committed, competing) = tokio::join!(
        tx.commit(),
        competing_run.call::<_, ()>(&mut contender, "action_approve", ())
    );
    committed.unwrap();
    assert!(
        competing.is_err(),
        "concurrent approvals of the same employee/year must revalidate"
    );
    contender.rollback().await.unwrap();
    drop(contender);
    drop(tx);
    // A freshly retried request explains the stale withholding basis to the operator.
    let mut tx = orm
        .begin_with(SUPERUSER_ID, Context::new().with_company_id(company))
        .await
        .unwrap();
    let err = tx
        .env()
        .records("hr.payslip.run")
        .unwrap()
        .browse([open])
        .unwrap()
        .call::<_, ()>(&mut tx, "action_approve", ())
        .await
        .unwrap_err();
    assert!(err.to_string().contains("since computation"), "{err}");
    tx.commit().await.unwrap();
    drop(tx);
    let revision: i32 = client
        .query_one(
            "SELECT max(revision) FROM hr_payroll_employee_year WHERE company_id=$1",
            &[&company],
        )
        .await
        .unwrap()
        .get(0);
    assert_eq!(
        revision, 1,
        "a rejected approval must leave all revisions unchanged"
    );
    let mut tx = erp_testkit::begin_audited_fixture(&orm, SUPERUSER_ID)
        .await
        .unwrap();
    // hired after the upgrade, so without the Compensation role
    user(&mut tx, "new-hr-officer", "hr", "group_hr_user").await;
    let currency = tx
        .env()
        .records("res.company")
        .unwrap()
        .browse([company])
        .unwrap()
        .cell(&mut tx, "currency_id")
        .await
        .unwrap();
    let foreign = create(
        &mut tx,
        "res.company",
        RawVals::new()
            .set_cell("name", Cell::Str("Foreign Payroll".into()))
            .set_cell("currency_id", currency),
    )
    .await
    .ids()[0];
    tx.commit().await.unwrap();
    drop(tx);
    let mut tx = orm
        .begin_with(SUPERUSER_ID, Context::new().with_company_id(foreign))
        .await
        .unwrap();
    // Even a payroll officer cannot read the published results of an unassigned company.
    seed_company(&mut tx, foreign, &first, &[("Foreign employee", None)]).await;
    let run = create(
        &mut tx,
        "hr.payslip.run",
        named("Foreign January", foreign)
            .set_cell("date_from", first.clone())
            .set_cell("date_to", last.clone()),
    )
    .await;
    run.call::<_, ()>(&mut tx, "action_compute", ())
        .await
        .unwrap();
    run.call::<_, ()>(&mut tx, "action_approve", ())
        .await
        .unwrap();
    tx.commit().await.unwrap();
    drop(tx);
    let registry = Arc::clone(orm.registry());
    let policy = PolicySource::build(Arc::clone(&registry), db.pool().clone())
        .await
        .unwrap();
    let secured = Orm::builder(Arc::clone(&registry), db.pool().clone())
        .require_core_tables(erp_security::auth::core_tables())
        .resolver(Resolver::for_registry(&registry).unwrap())
        .policy(Arc::new(policy) as Arc<dyn erp_orm::PolicyProvider>)
        .impls(erp_modules::base_models::IMPLS.iter().copied())
        .constraints(erp_modules::base_models::CONSTRAINTS.iter().copied())
        .build()
        .unwrap();
    let auth = Auth::new(
        secured.clone(),
        erp_security::auth::AuthConfig::DEFAULT,
        HashPool::global(),
    )
    .await
    .unwrap();
    let me = principal(&auth, "payroll-owner", &password).await;
    let officer = principal(&auth, "payroll-officer", &password).await;
    let administrator = principal(&auth, "payroll-fixture-admin", &password).await;
    let service = RpcService::new(secured.clone(), Host, RpcConfig::default());
    // a system administrator without a payroll role prepares no batch and reads no rule
    for (model, fields) in [
        (
            "hr.employee",
            vec!["wage", "bank_name", "bank_account_number"],
        ),
        ("hr.employee.version", vec!["wage"]),
    ] {
        for login in ["legacy-hr-officer", "legacy-hr-manager", "payroll-officer"] {
            let entitled = principal(&auth, login, &password).await;
            let (status, rows) = call(
                &service,
                &entitled,
                model,
                "search_read",
                &json!({"domain":[],"fields":fields,"limit":1}),
            )
            .await;
            assert_eq!(status, 200, "{login} on {model}: {rows}");
            assert_eq!(rows.as_array().unwrap().len(), 1);
        }
        for field in fields {
            let (status, result) = call(
                &service,
                &administrator,
                model,
                "search_read",
                &json!({"domain":[],"fields":[field],"limit":1}),
            )
            .await;
            assert_eq!(status, 403, "{model}.{field}: {result}");
        }
    }
    for model in ["hr.payslip.run", "hr.salary.rule"] {
        let (status, res) = call(
            &service,
            &administrator,
            model,
            "search_read",
            &json!({"domain":[],"fields":["name"]}),
        )
        .await;
        assert_eq!(status, 403, "{model}: {res}");
    }
    for (model, table) in [
        ("hr.payslip", "hr_payslip"),
        ("hr.payslip.line", "hr_payslip_line"),
    ] {
        let (status, res) = call(
            &service,
            &me,
            model,
            "search_read",
            &json!({"domain":[],"fields":["name"]}),
        )
        .await;
        assert_eq!(status, 200, "{res}");
        assert_eq!(res.as_array().unwrap().len(), 1, "{res}");
        let mine = res[0]["id"].as_i64().unwrap();
        let (status, res) = call(
            &service,
            &officer,
            model,
            "search_read",
            &json!({"domain":[],"fields":["name"]}),
        )
        .await;
        assert_eq!(status, 200, "{res}");
        assert_eq!(res.as_array().unwrap().len(), 4, "{res}");
        // like any employee without a slip of their own, the administrator sees none
        let (status, res) = call(
            &service,
            &administrator,
            model,
            "search_read",
            &json!({"domain":[],"fields":["name"]}),
        )
        .await;
        assert_eq!(status, 200, "{res}");
        assert_eq!(res.as_array().unwrap().len(), 0, "{res}");
        let (status, res) = call(
            &service,
            &administrator,
            model,
            "read",
            &json!({"ids":[mine],"fields":["name"]}),
        )
        .await;
        assert_eq!(status, 403, "{res}");
        let record: i64 = client
            .query_one(
                &format!("SELECT id FROM {table} WHERE company_id=$1"),
                &[&foreign],
            )
            .await
            .unwrap()
            .get(0);
        let (status, res) = call(
            &service,
            &officer,
            model,
            "read",
            &json!({"ids":[record],"fields":["name"]}),
        )
        .await;
        assert_eq!(status, 403, "{res}");
        let private_field = if model == "hr.payslip" {
            "calculation_context"
        } else {
            "calculation"
        };
        let (status, res) = call(
            &service,
            &me,
            model,
            "read",
            &json!({"ids":[mine],"fields":[private_field]}),
        )
        .await;
        assert_eq!(status, 403, "{res}");
        let statement = format!("SELECT id FROM {table} WHERE id <> $1");
        for row in client.query(&statement, &[&mine]).await.unwrap() {
            let denied: i64 = row.get(0);
            let (status, res) = call(
                &service,
                &me,
                model,
                "read",
                &json!({"ids":[denied],"fields":["name"]}),
            )
            .await;
            assert_eq!(status, 403, "{res}");
        }
    }
    let junior = principal(&auth, "new-hr-officer", &password).await;
    let paid_employee: i64 = client
        .query_one("SELECT id FROM hr_employee WHERE user_id=$1", &[&own])
        .await
        .unwrap()
        .get(0);
    let outsiders = [&administrator, &junior];
    verify_linked_user(&service, outsiders, &officer, paid_employee, own).await;
    // whoever may not write the employee learns nothing about a contract or payslips
    for vals in [
        json!({"wage":"1"}),
        json!({"user_id":administrator.subject().get()}),
    ] {
        let (status, reply) = call(
            &service,
            &me,
            "hr.employee",
            "write",
            &json!({"ids":[paid_employee],"vals":vals}),
        )
        .await;
        assert_eq!(status, 403, "{reply}");
        let text = reply.to_string();
        assert!(
            !text.contains("Contract History") && !text.contains("payslips"),
            "{text}"
        );
    }
    let mut tx = secured
        .begin_opts(erp_orm::BeginOptions::for_principal(officer.clone()))
        .await
        .unwrap();
    let err = tx
        .env()
        .records("hr.payslip.run")
        .unwrap()
        .browse([open])
        .unwrap()
        .call::<_, ()>(&mut tx, "action_approve", ())
        .await
        .unwrap_err();
    assert_eq!(err.kind(), erp_fields::ErrorKind::Access, "{err}");
    tx.rollback().await.unwrap();
    drop(tx);

    // Load a fresh policy after enabling protection, as a serving registry does on its
    // policy-generation signal. The replacement row predates activation.
    client
        .batch_execute(
            "WITH override_row AS (
           INSERT INTO ir_field_access(field_id, mode)
           SELECT id, 'replace' FROM ir_model_fields WHERE model='hr.employee' AND name='wage'
           RETURNING id
         ) INSERT INTO ir_field_access_group_rel(access_id,group_id)
           SELECT o.id,g.res_id FROM override_row o CROSS JOIN ir_model_data g
           WHERE g.module='base' AND g.model='res.groups' AND g.name='group_system';
         INSERT INTO ir_access_protection(id,enabled,fence) VALUES(1,true,false)
           ON CONFLICT(id) DO UPDATE SET enabled=true;",
        )
        .await
        .unwrap();
    let protected_policy = PolicySource::build(Arc::clone(&registry), db.pool().clone())
        .await
        .unwrap();
    let protected = Orm::builder(Arc::clone(&registry), db.pool().clone())
        .resolver(Resolver::for_registry(&registry).unwrap())
        .policy(Arc::new(protected_policy) as Arc<dyn erp_orm::PolicyProvider>)
        .impersonate_capability(&erp_security::principal::PRINCIPAL_IMPERSONATE)
        .build()
        .unwrap();
    let service = RpcService::new(protected.clone(), Host, RpcConfig::default());
    verify_linked_user(&service, outsiders, &officer, paid_employee, own).await;
    // Both sides of membership and a change to the group graph share the same guard.
    let manager_id: i64 = client.query_one(
        "SELECT res_id FROM ir_model_data WHERE module='hr_payroll' AND name='group_payroll_manager' AND model='res.groups'",
        &[],
    ).await.unwrap().get(0);
    let system_group: i64 = client.query_one(
        "SELECT res_id FROM ir_model_data WHERE module='base' AND name='group_system' AND model='res.groups'",
        &[],
    ).await.unwrap().get(0);
    let admin_id = administrator.subject().get();
    for (model, vals) in [
        (
            "res.users",
            json!({"ids":[admin_id],"vals":{"group_ids":[[4,manager_id,0]]}}),
        ),
        (
            "res.groups",
            json!({"ids":[manager_id],"vals":{"user_ids":[[4,admin_id,0]]}}),
        ),
        (
            "res.groups",
            json!({"ids":[system_group],"vals":{"implied_ids":[[4,manager_id,0]]}}),
        ),
    ] {
        let (code, reply) = call(&service, &administrator, model, "write", &vals).await;
        assert_eq!(code, 403, "{reply}");
    }
    let granted: bool = client
        .query_one(
            "SELECT EXISTS(SELECT FROM res_groups_users_rel WHERE uid=$1 AND gid=$2)
            OR EXISTS(SELECT FROM res_groups_implied_rel WHERE gid=$3 AND hid=$2)",
            &[&admin_id, &manager_id, &system_group],
        )
        .await
        .unwrap()
        .get(0);
    assert!(!granted, "a rejected change must roll back its membership");
    let (status, reply) = call(&service, &administrator, "res.users", "create",
        &json!({"vals_list":[{"name":"Access test user","login":"protected-group-test","company_id":company,"group_ids":[[4,manager_id,0]]}]})).await;
    assert_eq!(status, 403, "{reply}");
    let (status, metadata) = call(
        &service,
        &administrator,
        "hr.employee",
        "fields_get",
        &json!({"allfields":["wage"],"attributes":["type"]}),
    )
    .await;
    assert_eq!(status, 200, "{metadata}");
    assert!(
        metadata.get("wage").is_none(),
        "a stored replacement cannot open a protected field"
    );
    let acl: i64 = client.query_one("SELECT a.id FROM ir_access a JOIN ir_model m ON m.id=a.model_id WHERE m.model='hr.payslip' AND NOT coalesce(a.generated,false) ORDER BY a.id LIMIT 1", &[]).await.unwrap().get(0);
    let (status, msg) = call(
        &service,
        &administrator,
        "ir.access",
        "write",
        &json!({"ids":[acl],"vals":{"name":"Updated rule"}}),
    )
    .await;
    assert_eq!(status, 403, "{msg}");
    let model_id: i64 = client
        .query_one("SELECT id FROM ir_model WHERE model='res.partner'", &[])
        .await
        .unwrap()
        .get(0);
    let mut script_tx = protected.begin(SUPERUSER_ID).await.unwrap();
    let action = create(
        &mut script_tx,
        "ir.actions.server",
        RawVals::new()
            .set_cell("name", Cell::Str("Check payroll policy".into()))
            .set_cell("model_id", Cell::Id(model_id))
            .set_cell("state", Cell::Str("code".into()))
            .set_cell(
                "code",
                Cell::Str("env.read('hr.employee', {1}, {'wage'})".into()),
            ),
    )
    .await;
    let request = erp_addon_base::server_action::RunRequest::new(
        erp_addon_base::ir_actions::ActionId::new(action.ids()[0]).unwrap(),
        "res.partner",
        &[],
    );
    let env = script_tx.env();
    let err = erp_addon_base::server_action::run_server_action(&mut script_tx, &env, &request)
        .await
        .unwrap_err();
    assert_eq!(err.kind(), erp_fields::ErrorKind::Access, "{err}");
    assert!(err.to_string().contains("hr.employee.wage"), "{err}");
    script_tx.rollback().await.unwrap();
    drop(script_tx);
    let mut tx = protected
        .begin_opts(erp_orm::BeginOptions::for_principal(administrator.clone()))
        .await
        .unwrap();
    let elevated = tx.env().sudo(true);
    let switched = tx.env().with_user(officer.subject().get());
    for attempted in [&elevated, &switched] {
        let err = erp_orm::require_account_authority(
            &mut tx,
            attempted.principal(),
            &[officer.subject()],
        )
        .await
        .unwrap_err();
        assert_eq!(err.kind(), erp_fields::ErrorKind::Access);
    }
    let err = switched
        .records("res.partner")
        .unwrap()
        .check_access(&mut tx, erp_orm::Operation::Read)
        .await
        .unwrap_err();
    assert_eq!(err.kind(), erp_fields::ErrorKind::Access);
    erp_orm::require_account_authority(&mut tx, &officer, &[officer.subject()])
        .await
        .unwrap();
    tx.rollback().await.unwrap();
    drop(tx);
    check_vault_role_revocation(&db, &protected, company).await;
}

async fn check_vault_role_revocation(db: &TestDb, orm: &Orm, company: i64) {
    let client = db.client().await.unwrap();
    let vault = "hr_payroll.payroll";
    let compensation: i64 = client.query_one(
        "SELECT res_id FROM ir_model_data WHERE module='hr' AND name='group_hr_compensation' AND model='res.groups'", &[]
    ).await.unwrap().get(0);
    let target = RecId::from_real(compensation).unwrap();
    let mut editor = erp_testkit::begin_audited_fixture(orm, SUPERUSER_ID)
        .await
        .unwrap();
    let group = create(
        &mut editor,
        "res.groups",
        RawVals::new()
            .set_cell("name", Cell::Str("Contoh delegated payroll".into()))
            .set_commands("implied_ids", [Command::Link(target)]),
    )
    .await
    .ids()[0];
    let user = create(
        &mut editor,
        "res.users",
        named("Contoh Vault Roles", company)
            .set_cell("login", Cell::Str("sample-vault-roles".into()))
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
    .ids()[0];
    editor.commit().await.unwrap();
    // The control-plane test needs only synthetic metadata and wrapper presence.
    client
        .execute(
            "INSERT INTO ir_vault(name,epoch,active,recovery) VALUES ($1,1,true,'\\x01')",
            &[&vault],
        )
        .await
        .unwrap();
    client.execute("INSERT INTO erp_vault_member(vault,uid,salt,wrapped) VALUES($1,$2,decode(repeat('1a',16),'hex'),'\\x02')",&[&vault,&user]).await.unwrap();
    client.execute("INSERT INTO erp_vault_invite(vault,uid,expires_at,wrapped) VALUES($1,$2,now()+interval '1 hour','\\x03')",&[&vault,&user]).await.unwrap();
    let unlink = || RawVals::new().set_commands("implied_ids", [Command::Unlink(target)]);
    let bridge = editor
        .env()
        .records("res.groups")
        .unwrap()
        .browse([group])
        .unwrap();
    let mut in_flight = orm.begin(SUPERUSER_ID).await.unwrap();
    in_flight
        .query(
            "SELECT pg_advisory_xact_lock_shared(hashtextextended('erpforall.vault:'||$1::text,0))",
            &[&vault],
        )
        .await
        .unwrap();
    let blocked = bridge.write(&mut editor, unlink()).await.unwrap_err();
    assert_eq!(blocked.kind(), erp_fields::ErrorKind::Concurrency);
    editor.rollback().await.unwrap();
    in_flight.rollback().await.unwrap();

    let person = editor
        .env()
        .records("res.users")
        .unwrap()
        .browse([user])
        .unwrap();
    person
        .write(
            &mut editor,
            RawVals::new().set_commands("group_ids", [Command::Link(target)]),
        )
        .await
        .unwrap();
    bridge.write(&mut editor, unlink()).await.unwrap();
    editor.commit().await.unwrap();
    let invitation_count = async || -> i64 {
        client
            .query_one(
                "SELECT count(*) FROM erp_vault_invite WHERE vault=$1 AND uid=$2",
                &[&vault, &user],
            )
            .await
            .unwrap()
            .get(0)
    };
    assert_eq!(
        invitation_count().await,
        1,
        "a second effective role still authorizes the same user"
    );
    in_flight
        .query("SELECT pg_current_snapshot()", &[])
        .await
        .unwrap();
    person
        .write(
            &mut editor,
            RawVals::new().set_commands("group_ids", [Command::Unlink(target)]),
        )
        .await
        .unwrap();
    editor.commit().await.unwrap();
    assert_eq!(invitation_count().await, 0);
    assert!(
        client
            .query_one(
                "SELECT 1 FROM erp_vault_member WHERE vault=$1 AND uid=$2",
                &[&vault, &user]
            )
            .await
            .is_ok()
    );
    let fresh:bool = in_flight.query("SELECT pg_visible_in_snapshot(pg_sequence_last_value('erp_vault_change')::text::xid8,pg_current_snapshot())",&[]).await.unwrap()[0].get(0);
    assert!(
        !fresh,
        "a browser snapshot from before the role loss cannot unwrap its old grant"
    );
    in_flight.rollback().await.unwrap();
}

#[test]
#[allow(clippy::panic, reason = "test failure details")]
fn employees_read_only_own_approved_slips_and_approvals_reject_stale_tax_bases() {
    std::thread::Builder::new()
        .stack_size(32 * 1024 * 1024)
        .spawn(|| {
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()
                .unwrap()
                .block_on(check())
        })
        .unwrap()
        .join()
        .unwrap();
}
