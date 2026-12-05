// SPDX-License-Identifier: MIT OR Apache-2.0
//! Every addon of `addons/` installs together on a fresh database (the Stock Card included), and the
//! Stock Card report is there afterwards.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "integration assertions"
)]

use std::path::{Path, PathBuf};
use std::sync::Arc;

use erp_modules::system::{InitOptions, ModuleSystem};
use erp_modules::{AddonIndex, ModuleName};
use erp_orm::{Command, Context, Orm, RawVals, SUPERUSER_ID};
use erp_sdk::{Cell, RecId};
use erp_security::{resolver::Resolver, source::PolicySource};
use erp_testkit::TestDb;

fn addons_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .join("addons")
}

/// Run `body` on a thread with a large stack: a full install chain exceeds the default one.
fn run(body: impl std::future::Future<Output = ()> + Send + 'static) {
    run_body(move || body)
}

fn run_body<F: std::future::Future<Output = ()>>(build: impl FnOnce() -> F + Send + 'static) {
    std::thread::Builder::new()
        .stack_size(16 * 1024 * 1024)
        .spawn(move || {
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()
                .unwrap()
                .block_on(build());
        })
        .unwrap()
        .join()
        .unwrap();
}

fn module_system(db: &TestDb) -> ModuleSystem {
    let mut index = AddonIndex::new(true);
    index.add_dev_path(addons_dir());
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
    ModuleSystem::builder(db.pool().clone(), index)
        .view_types(erp_addon_web::view_type_contributions())
        .view_types(erp_addon_web_grid::view_type_contributions())
        .view_types(erp_addon_web_gantt::view_type_contributions())
        .view_types(erp_addon_web_map::view_type_contributions())
        .native_artifact_identities(identities)
        .code(erp_cli::native_addons::DESCRIPTORS.iter().copied())
        .require_sql_objects(erp_cli::native_addons::SQL_MANIFESTS.iter().copied())
        .require_core_tables(erp_addon_base::partner_hierarchy::core_tables())
        .require_core_tables(erp_security::auth::core_tables())
        .require_sql_uninstall_guards(erp_cli::native_addons::UNINSTALL_MANIFESTS.iter().copied())
        .build()
        .unwrap()
}

async fn install_modules(db: &TestDb, modules: &[&str]) -> Orm {
    let system = module_system(db);
    let init = Box::pin(system.initialize(InitOptions::new().with_skip_auto_install(true)))
        .await
        .unwrap();
    // `erp db init` creates the administrator that some addons' data (membership) expects
    let mut tx = init.orm.begin(SUPERUSER_ID).await.unwrap();
    let company: i64 = tx
        .query(
            "SELECT res_id::int8 FROM ir_model_data WHERE module = 'base' AND name = 'main_company'",
            &[],
        )
        .await
        .unwrap()[0]
        .get(0);
    let groups = tx
        .query(
            "SELECT res_id::int8 FROM ir_model_data WHERE module = 'base' AND model = 'res.groups' \
             AND name IN ('group_system', 'group_user') ORDER BY res_id",
            &[],
        )
        .await
        .unwrap();
    let roles: Vec<RecId> = groups
        .iter()
        .map(|r| RecId::from_real(r.get::<_, i64>(0)).unwrap())
        .collect();
    tx.env()
        .records("res.users")
        .unwrap()
        .create(
            &mut tx,
            vec![
                RawVals::new()
                    .set_cell("name", Cell::Str("Install test administrator".into()))
                    .set_cell("login", Cell::Str("install-test-admin".into()))
                    .set_cell("company_id", Cell::Id(company))
                    .set_commands(
                        "company_ids",
                        [Command::link(RecId::from_real(company).unwrap())],
                    )
                    .set_commands("group_ids", [Command::set(roles)]),
            ],
        )
        .await
        .unwrap();
    tx.commit().await.unwrap();
    let env = init.orm.env(SUPERUSER_ID, Context::new());
    let installed = Box::pin(
        system.button_immediate_install(
            &env,
            &modules
                .iter()
                .map(|name| ModuleName::new(*name).unwrap())
                .collect::<Vec<_>>(),
        ),
    )
    .await
    .unwrap();
    assert!(
        installed.post_commit.is_clean(),
        "{:?}",
        installed.post_commit
    );
    policy_orm(db, &installed.orm).await
}

async fn policy_orm(db: &TestDb, installed: &Orm) -> Orm {
    let registry = Arc::clone(installed.registry());
    let compiler = erp_security::Compiler::new(Arc::clone(&registry));
    let source = PolicySource::build_with(registry, db.pool().clone(), compiler)
        .await
        .unwrap();
    Orm::builder(Arc::clone(installed.registry()), db.pool().clone())
        .require_core_tables(erp_security::auth::core_tables())
        .require_core_tables(erp_addon_base::partner_hierarchy::core_tables())
        .resolver(Resolver::for_registry(installed.registry()).unwrap())
        .policy(Arc::new(source) as Arc<dyn erp_orm::PolicyProvider>)
        .impls(erp_modules::base_models::IMPLS.iter().copied())
        .constraints(erp_modules::base_models::CONSTRAINTS.iter().copied())
        .unlink_hook(erp_data::model_data::UNLINK_HOOK)
        .build()
        .unwrap()
}

#[test]
fn every_addon_installs_together_and_the_stock_card_report_is_there() {
    run(async {
        let db = TestDb::builder().pool_size(8).create().await.unwrap();
        let mut index = AddonIndex::new(true);
        index.add_dev_path(addons_dir());
        let names: Vec<String> = index
            .discover_entries()
            .unwrap()
            .into_iter()
            .map(|(name, _)| name.as_str().to_owned())
            // the valuation addon binds a database role that only a provisioned cluster has
            .filter(|n| !["valuation", "mrp_valuation", "manufacturing"].contains(&n.as_str()))
            .collect();
        assert!(names.iter().any(|n| n == "stock_card"));
        let all: Vec<&str> = names.iter().map(String::as_str).collect();
        let orm = install_modules(&db, &all).await;
        let mut tx = orm.begin(SUPERUSER_ID).await.unwrap();
        let waiting = tx
            .query(
                "SELECT name FROM ir_module_module WHERE state <> 'installed' \
                 AND name NOT IN ('valuation', 'mrp_valuation', 'manufacturing') ORDER BY name",
                &[],
            )
            .await
            .unwrap();
        assert!(
            waiting.is_empty(),
            "not installed: {:?}",
            waiting
                .iter()
                .map(|r| r.get::<_, String>(0))
                .collect::<Vec<_>>()
        );
        let report = tx
            .query(
                "SELECT count(*) FROM ir_model_data WHERE module = 'stock_card' AND name = 'report_stock_card'",
                &[],
            )
            .await
            .unwrap();
        assert_eq!(report[0].get::<_, i64>(0), 1);
    });
}
