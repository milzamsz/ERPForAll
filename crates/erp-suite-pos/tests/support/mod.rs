// SPDX-License-Identifier: MIT OR Apache-2.0
//! A real demo installation shared by the deferred retail scenarios.
#![allow(
    clippy::unwrap_used,
    reason = "integration fixtures must fail on setup errors"
)]

use std::path::Path;

use erp_fields::{Cell, DateTime};
use erp_modules::{AddonIndex, InitOptions, ModuleName, ModuleSystem};
use erp_orm::{BeginOptions, Command, Context, OperationIdentity, Orm, RawVals, SUPERUSER_ID};
use erp_sdk::{Domain, SearchOptions};
use erp_testkit::{TemplateDb, TestDb, deadpool_postgres::Pool};

pub(super) fn system(pool: Pool) -> ModuleSystem {
    let native = [
        &erp_addon_base::ADDON,
        &erp_addon_approvals::ADDON,
        &erp_addon_web::ADDON,
        &erp_addon_mail::ADDON,
        &erp_addon_uom::ADDON,
        &erp_addon_web_gantt::ADDON,
        &erp_addon_hr::ADDON,
        &erp_addon_product::ADDON,
        &erp_addon_analytic::ADDON,
        &erp_addon_report_designer::ADDON,
        &erp_addon_view_editor::ADDON,
        &erp_addon_reporting::ADDON,
        &erp_addon_account::ADDON,
        &erp_addon_barcodes::ADDON,
        &erp_addon_barcodes_gs1_nomenclature::ADDON,
        &erp_addon_stock::ADDON,
        &erp_addon_stock_account::ADDON,
        &erp_addon_purchase::ADDON,
        &erp_addon_purchase_stock::ADDON,
        &erp_addon_quality_control::ADDON,
        &erp_addon_membership::ADDON,
        &erp_addon_promotion::ADDON,
        &erp_addon_point_of_sale::ADDON,
        &erp_addon_pos_restaurant::ADDON,
    ];
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../addons");
    let mut index = AddonIndex::new(true);
    // Contacts contributes only XML/data. Limit auto-install to the same addon set as this test host.
    for name in native.iter().map(|addon| addon.name).chain(["contacts"]) {
        index.add_dev_path(root.join(name).canonicalize().unwrap());
    }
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
    ModuleSystem::builder(pool, index)
        .native_artifact_identities(identities)
        .view_types(erp_addon_web::view_type_contributions())
        .view_types(erp_addon_web_gantt::view_type_contributions())
        .require_core_tables(erp_security::auth::core_tables())
        .require_core_tables(erp_addon_base::partner_hierarchy::core_tables())
        .require_sql_objects([
            &erp_addon_account::reconcile::history_guard::MANIFEST,
            &erp_addon_stock::schema_guards::MANIFEST,
            &erp_addon_stock_account::history_guards::MANIFEST,
        ])
        .require_sql_uninstall_guards([&erp_addon_account::reconcile::history_guard::UNINSTALL])
        .code(native)
        .build()
        .unwrap()
}

pub async fn membership_setup(orm: &Orm) -> erp_fields::Result<erp_orm::Transaction> {
    orm.begin_opts(
        BeginOptions::new(SUPERUSER_ID).operation_identity(OperationIdentity::generate()?),
    )
    .await
}

/// The normal database bootstrap creates its administrator before business addons install
/// service accounts. This test template needs that same invariant without fixture credentials.
async fn create_bootstrap_administrator(orm: &Orm) -> Result<(), Box<dyn std::error::Error>> {
    use erp_sdk::script::{XmlId, env_ref};
    let mut tx = membership_setup(orm).await?;
    // Membership changes on a running database require the audit store.
    tx.install_audit_schema().await?;
    let env = tx.env();
    let company = env_ref(&mut tx, &env, &XmlId::parse("base.main_company")?, true)
        .await?
        .ok_or("base.main_company is missing")?;
    let administrators = env_ref(&mut tx, &env, &XmlId::parse("base.group_system")?, true)
        .await?
        .ok_or("base.group_system is missing")?;
    let name = "Retail fixture administrator";
    let partner = env
        .records("res.partner")?
        .create(
            &mut tx,
            vec![
                RawVals::new()
                    .set_cell("name", Cell::Str(name.into()))
                    .set_cell("company_id", Cell::Id(company.int()?)),
            ],
        )
        .await?;
    env.records("res.users")?
        .create(
            &mut tx,
            vec![
                RawVals::new()
                    .set_cell("name", Cell::Str(name.into()))
                    .set_cell(
                        "login",
                        Cell::Str("retail-fixture-admin@example.invalid".into()),
                    )
                    .set_cell("partner_id", Cell::Id(partner.int()?))
                    .set_cell("company_id", Cell::Id(company.int()?))
                    .set_commands(
                        "company_ids",
                        [Command::link(company.ensure_one()?.rec_ids()[0])],
                    )
                    .set_commands(
                        "group_ids",
                        [Command::link(administrators.ensure_one()?.rec_ids()[0])],
                    ),
            ],
        )
        .await?;
    tx.commit().await?;
    Ok(())
}

fn installation_failure(error: impl std::error::Error) -> String {
    let mut message = error.to_string();
    let mut cause = error.source();
    while let Some(error) = cause {
        message.push_str(": ");
        message.push_str(&error.to_string());
        cause = error.source();
    }
    message
}
pub async fn demo() -> (TestDb, Orm) {
    let db = TemplateDb::builder("erp-suite-pos:retail-demo:v8")
        .pool_size(8) // Parallel cashier, stock, policy resolver and durable worker transactions.
        .clone_or_init(|pool| async move {
            let system = system(pool);
            let init = Box::pin(
                system.initialize(
                    InitOptions::new()
                        .with_demo(true)
                        .with_skip_auto_install(true),
                ),
            )
            .await
            .map_err(installation_failure)?;
            if !init.post_commit.is_clean() {
                return Err(format!("initialize POS demo: {:?}", init.post_commit));
            }
            create_bootstrap_administrator(&init.orm)
                .await
                .map_err(|e| e.to_string())?;
            // Existing retail installations can already provision purchasing routes for new warehouses.
            let purchasing = Box::pin(system.button_immediate_install(
                &system.system_env(Context::new()),
                &[ModuleName::new("purchase_stock").unwrap()],
            ))
            .await
            .map_err(installation_failure)?;
            if !purchasing.post_commit.is_clean() {
                return Err(format!("install purchasing: {:?}", purchasing.post_commit));
            }
            let installed = Box::pin(system.button_immediate_install(
                &system.system_env(Context::new()),
                &[
                    ModuleName::new("pos_restaurant").unwrap(),
                    ModuleName::new("quality_control").unwrap(),
                    ModuleName::new("report_designer").unwrap(),
                    ModuleName::new("view_editor").unwrap(),
                ],
            ))
            .await
            .map_err(installation_failure)?;
            if !installed.post_commit.is_clean() || !installed.data_notices.is_empty() {
                return Err(format!(
                    "install POS demo: {:?}, {:?}",
                    installed.post_commit, installed.data_notices
                ));
            }
            Ok::<(), String>(())
        })
        .await
        .unwrap();
    let orm = Box::pin(system(db.pool().clone()).load())
        .await
        .unwrap()
        .orm;
    (db, orm)
}

/// User/worker requests use the same groups and record rules as a served node. Administrative
/// fixture setup uses the module-system ORM returned by `demo`.
#[allow(
    dead_code,
    reason = "only the cases exercising ordinary actors require the policy-backed ORM"
)]
pub async fn application(db: &TestDb, orm: &Orm) -> Orm {
    let registry = orm.registry().clone();
    let pool = db.pool().clone();
    let policy = erp_security::source::PolicySource::build(registry.clone(), pool.clone())
        .await
        .unwrap();
    let views = orm
        .env(SUPERUSER_ID, Context::new())
        .generation_attachment::<erp_views::PublishedViewTypes>()
        .unwrap();
    Orm::builder(registry.clone(), pool)
        .generation_attachment(erp_orm::GenerationAttachment::new(registry.clone(), views))
        .require_core_tables(erp_security::auth::core_tables())
        .require_core_tables(erp_addon_base::partner_hierarchy::core_tables())
        .resolver(erp_security::resolver::Resolver::for_registry(&registry).unwrap())
        .policy(std::sync::Arc::new(policy) as std::sync::Arc<dyn erp_orm::PolicyProvider>)
        .impls(erp_modules::base_models::IMPLS.iter().copied())
        .constraints(erp_modules::base_models::CONSTRAINTS.iter().copied())
        .unlink_hook(erp_data::model_data::UNLINK_HOOK)
        .build()
        .unwrap()
}

pub async fn xid(db: &TestDb, module: &str, name: &str) -> i64 {
    db.client()
        .await
        .unwrap()
        .query_one(
            "SELECT res_id::int8 FROM ir_model_data WHERE module = $1 AND name = $2",
            &[&module, &name],
        )
        .await
        .unwrap()
        .get(0)
}

#[allow(
    dead_code,
    reason = "each integration test compiles the shared fixture separately"
)]
pub async fn shift(orm: &Orm, config: i64) -> i64 {
    let shift = schedule(orm, config, 0).await;
    let mut tx = orm.begin(SUPERUSER_ID).await.unwrap();
    let row = tx
        .env()
        .records("pos.session")
        .unwrap()
        .browse([shift])
        .unwrap();
    // The demo shift before it left cash in the drawer.
    row.call::<_, ()>(
        &mut tx,
        "open_v1",
        (
            "0".to_owned(),
            "Test starts with an empty drawer".to_owned(),
        ),
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    shift
}

#[allow(
    dead_code,
    reason = "each integration test compiles the shared fixture separately"
)]
pub async fn schedule(orm: &Orm, config: i64, float: i64) -> i64 {
    let mut tx = orm.begin(SUPERUSER_ID).await.unwrap();
    let register = tx
        .env()
        .records("pos.config")
        .unwrap()
        .browse([config])
        .unwrap();
    let company = register
        .related(&mut tx, "company_id")
        .await
        .unwrap()
        .int()
        .unwrap();
    let env = tx.env().with_company(company).unwrap();
    let sessions = env.records("pos.session").unwrap();
    let demo = sessions
        .search_with(
            &mut tx,
            &Domain::field("config_id").unwrap().eq(config),
            &SearchOptions::new().order("id").limit(1),
        )
        .await
        .unwrap();
    demo.ensure_one().unwrap();
    let cashier = demo
        .related(&mut tx, "cashier_id")
        .await
        .unwrap()
        .int()
        .unwrap();
    let employee = demo
        .related(&mut tx, "employee_id")
        .await
        .unwrap()
        .int()
        .unwrap();
    let now = DateTime::now().micros();
    let shift = sessions
        .create(
            &mut tx,
            vec![
                RawVals::new()
                    .set_cell("name", Cell::Str("Test shift".into()))
                    .set_cell("config_id", Cell::Id(config))
                    .set_cell("cashier_id", Cell::Id(cashier))
                    .set_cell("employee_id", Cell::Id(employee))
                    .set_cell("opening_cash", Cell::Decimal(float.into()))
                    .set_cell(
                        "starts_at",
                        Cell::DateTime(DateTime::from_micros(now - 3_600_000_000)),
                    )
                    .set_cell(
                        "ends_at",
                        Cell::DateTime(DateTime::from_micros(now + 28_800_000_000)),
                    ),
            ],
        )
        .await
        .unwrap();
    tx.commit().await.unwrap();
    shift.int().unwrap()
}

/// Gives a user one retail role and nothing else.
#[allow(
    dead_code,
    reason = "each integration test compiles the shared fixture separately"
)]
pub async fn role(db: &TestDb, orm: &Orm, user: i64, group: &str) {
    let group = xid(db, "point_of_sale", group).await;
    let mut tx = membership_setup(orm).await.unwrap();
    tx.env()
        .records("res.users")
        .unwrap()
        .browse([user])
        .unwrap()
        .write(
            &mut tx,
            RawVals::new().set_commands(
                "group_ids",
                [erp_orm::Command::set([
                    erp_fields::RecId::from_real(group).unwrap()
                ])],
            ),
        )
        .await
        .unwrap();
    tx.commit().await.unwrap();
}
