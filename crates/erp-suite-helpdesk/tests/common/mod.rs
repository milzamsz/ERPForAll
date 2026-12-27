// SPDX-License-Identifier: MIT OR Apache-2.0
use erp_modules::{AddonIndex, InitOptions, ModuleName, ModuleSystem};
use erp_orm::{Context, Orm, SUPERUSER_ID};
use erp_testkit::TestDb;
use std::path::Path;

pub fn run<F: Future<Output = ()> + 'static>(test: impl FnOnce() -> F + Send + 'static) {
    std::thread::Builder::new()
        .stack_size(16 * 1024 * 1024)
        .spawn(move || tokio::runtime::Runtime::new().unwrap().block_on(test()))
        .unwrap()
        .join()
        .unwrap();
}

pub async fn installed(modules: &[&str], demo: bool) -> (TestDb, Orm) {
    let db = TestDb::create().await.unwrap();
    let pool = db.pool().clone();
    let linked = [
        &erp_addon_account::ADDON,
        &erp_addon_analytic::ADDON,
        &erp_addon_barcodes::ADDON,
        &erp_addon_barcodes_gs1_nomenclature::ADDON,
        &erp_addon_base::ADDON,
        &erp_addon_helpdesk::ADDON,
        &erp_addon_helpdesk_account::ADDON,
        &erp_addon_helpdesk_project::ADDON,
        &erp_addon_helpdesk_sale::ADDON,
        &erp_addon_helpdesk_stock::ADDON,
        &erp_addon_mail::ADDON,
        &erp_addon_product::ADDON,
        &erp_addon_project::ADDON,
        &erp_addon_reporting::ADDON,
        &erp_addon_sale::ADDON,
        &erp_addon_sales_team::ADDON,
        &erp_addon_stock::ADDON,
        &erp_addon_uom::ADDON,
        &erp_addon_web::ADDON,
        &erp_addon_web_gantt::ADDON,
    ];
    let addons = std::env::var_os("ERP_TEST_ADDONS_ROOT")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| Path::new(env!("CARGO_MANIFEST_DIR")).join("../../addons"))
        .canonicalize()
        .unwrap();
    let mut index = AddonIndex::new(true);
    for descriptor in linked {
        index.add_dev_path(addons.join(descriptor.name));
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
    let system = ModuleSystem::builder(pool, index)
        .native_artifact_identities(identities)
        .view_types(erp_addon_web::view_type_contributions())
        .view_types(erp_addon_web_gantt::view_type_contributions())
        .require_core_tables(erp_security::auth::core_tables())
        .require_core_tables(erp_addon_base::partner_hierarchy::core_tables())
        .require_sql_objects([
            &erp_addon_account::reconcile::history_guard::MANIFEST,
            &erp_addon_stock::schema_guards::MANIFEST,
            &erp_addon_helpdesk::BRIDGE_SQL,
            &erp_addon_helpdesk_project::SQL_MANIFEST,
            &erp_addon_helpdesk_sale::SQL_MANIFEST,
            &erp_addon_helpdesk_stock::SQL_MANIFEST,
            &erp_addon_helpdesk_account::SQL_MANIFEST,
        ])
        .require_sql_uninstall_guards([&erp_addon_account::reconcile::history_guard::UNINSTALL])
        .code(linked)
        .build()
        .unwrap();
    let init = Box::pin(
        system.initialize(
            InitOptions::new()
                .with_skip_auto_install(true)
                .with_demo(demo),
        ),
    )
    .await
    .unwrap();
    assert!(init.data_notices.is_empty(), "{:?}", init.data_notices);
    let env = init.orm.env(SUPERUSER_ID, Context::new());
    let names = modules
        .iter()
        .map(|n| ModuleName::new(*n).unwrap())
        .collect::<Vec<_>>();
    let outcome = Box::pin(system.button_immediate_install(&env, &names))
        .await
        .unwrap();
    assert!(outcome.post_commit.is_clean(), "{:?}", outcome.post_commit);
    assert!(
        outcome.data_notices.is_empty(),
        "{:?}",
        outcome.data_notices
    );
    let loaded = Box::pin(system.load()).await.unwrap();
    (db, loaded.orm.clone())
}

/// Keep the base addon's last-administrator invariant in fixtures that provision ordinary users.
#[allow(dead_code, reason = "installation-only suites do not provision users")]
pub async fn ensure_admin(tx: &mut erp_orm::Transaction, company: i64) -> i64 {
    use erp_fields::{Cell, RecId};
    use erp_orm::{Command, RawVals};
    let existing = tx
        .query(
            "SELECT u.id FROM res_users u JOIN res_groups_users_rel r ON r.uid=u.id
         JOIN ir_model_data x ON x.res_id=r.gid AND x.model='res.groups'
         WHERE u.active AND x.module='base' AND x.name='group_system' ORDER BY u.id LIMIT 1",
            &[],
        )
        .await
        .unwrap();
    if let Some(row) = existing.first() {
        return row.get(0);
    }
    let groups = tx
        .query(
            "SELECT res_id FROM ir_model_data WHERE module='base' AND model='res.groups'
         AND name IN ('group_system','group_user') ORDER BY res_id",
            &[],
        )
        .await
        .unwrap();
    assert_eq!(groups.len(), 2);
    let roles = groups.iter().map(|r| RecId::from_real(r.get(0)).unwrap());
    let row = RawVals::new()
        .set_cell("name", Cell::Str("Helpdesk test administrator".into()))
        .set_cell("login", Cell::Str("helpdesk-test-admin".into()))
        .set_cell("company_id", Cell::Id(company))
        .set_commands(
            "company_ids",
            [Command::link(RecId::from_real(company).unwrap())],
        )
        .set_commands("group_ids", [Command::set(roles)]);
    tx.env()
        .records("res.users")
        .unwrap()
        .create(tx, vec![row])
        .await
        .unwrap()
        .int()
        .unwrap()
}

/// Rebuild after committing fixture users so membership, access rows and companies are
/// resolved as they are for interactive users of a served database.
#[allow(dead_code, reason = "installation-only suites use the bootstrap ORM")]
pub async fn policy_orm(db: &TestDb, installed: &Orm) -> Orm {
    use std::sync::Arc;
    let source = erp_security::source::PolicySource::build(
        Arc::clone(installed.registry()),
        db.pool().clone(),
    )
    .await
    .unwrap();
    let published = installed
        .env(SUPERUSER_ID, Context::new())
        .generation_attachment::<erp_sdk::views::PublishedViewTypes>()
        .unwrap();
    Orm::builder(Arc::clone(installed.registry()), db.pool().clone())
        .generation_attachment(erp_orm::GenerationAttachment::new(
            Arc::clone(installed.registry()),
            published,
        ))
        .require_core_tables(erp_security::auth::core_tables())
        .require_core_tables(erp_addon_base::partner_hierarchy::core_tables())
        .resolver(erp_security::resolver::Resolver::for_registry(installed.registry()).unwrap())
        .policy(Arc::new(source) as Arc<dyn erp_orm::PolicyProvider>)
        .impls(erp_modules::base_models::IMPLS.iter().copied())
        .constraints(erp_modules::base_models::CONSTRAINTS.iter().copied())
        .precommit_hook(erp_addon_mail::TRACKING_HOOK)
        .build()
        .unwrap()
}
