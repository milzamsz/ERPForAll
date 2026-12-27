// SPDX-License-Identifier: MIT OR Apache-2.0
//! Shared full-install fixtures for optional accounting addons.
use std::path::{Path, PathBuf};
use std::sync::Arc;

use erp_addon_account::fiscal::calendar::FiscalYearEnd;
use erp_addon_account::fiscal::ensure_periods_with;
use erp_addon_account::fiscal::settings::FiscalCalendar;
use erp_modules::system::{InitOptions, ModuleSystem};
use erp_modules::{AddonIndex, ModuleName};
use erp_sdk::prelude::*;
use erp_sdk::{BeginOptions, Command, Context, Orm, SUPERUSER_ID};
use erp_testkit::{TemplateDb, TestDb};

/// Runs a test future on a thread with a 16 MiB stack (the install overflows the default one).
pub fn big_stack<F: std::future::Future<Output = ()> + 'static>(test: fn() -> F) {
    std::thread::Builder::new()
        .stack_size(16 * 1024 * 1024)
        .spawn(move || {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap()
                .block_on(test());
        })
        .unwrap()
        .join()
        .unwrap();
}

fn addons_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../addons")
}

pub(super) fn system(pool: erp_testkit::deadpool_postgres::Pool) -> ModuleSystem {
    let mut index = AddonIndex::new(true);
    index.add_dev_path(addons_dir().canonicalize().unwrap());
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
        .view_types(erp_addon_web::view_type_contributions())
        .native_artifact_identities(identities)
        .code([
            &erp_addon_base::ADDON,
            &erp_addon_web::ADDON,
            &erp_addon_uom::ADDON,
            &erp_addon_product::ADDON,
            &erp_addon_analytic::ADDON,
            &erp_addon_account::ADDON,
            &erp_addon_approvals::ADDON,
            &erp_addon_account_approvals::ADDON,
            &erp_addon_account_deferral_scheduler::ADDON,
            &erp_addon_reporting::ADDON,
            &erp_addon_account_dividend::ADDON,
        ])
        .require_sql_objects([&erp_addon_account::reconcile::history_guard::MANIFEST])
        .require_sql_uninstall_guards([&erp_addon_account::reconcile::history_guard::UNINSTALL])
        .require_core_tables(erp_addon_base::partner_hierarchy::core_tables())
        .require_core_tables(erp_security::auth::core_tables())
        .build()
        .unwrap()
}

pub async fn xml_id(tx: &mut Transaction, module: &str, name: &str) -> i64 {
    tx.query(
        "SELECT res_id::int8 FROM ir_model_data WHERE module = $1 AND name = $2",
        &[&module, &name],
    )
    .await
    .unwrap()[0]
        .get(0)
}

pub fn text(value: &str) -> Cell {
    Cell::Str(value.into())
}

pub fn rec(id: i64) -> RecId {
    RecId::from_real(id).unwrap()
}

/// A database bootstrap creates its administrator before an addon that ships a service account
/// installs, and no user can be created while there is none. The template needs the same order.
async fn bootstrap_administrator(orm: &Orm) {
    let mut tx = erp_testkit::begin_audited_fixture(orm, SUPERUSER_ID)
        .await
        .unwrap();
    let company = xml_id(&mut tx, "base", "main_company").await;
    let administrators = xml_id(&mut tx, "base", "group_system").await;
    let name = "Accounting fixture administrator";
    let partner = tx
        .env()
        .records("res.partner")
        .unwrap()
        .create(&mut tx, vec![RawVals::new().set_cell("name", text(name))])
        .await
        .unwrap()
        .ids()[0];
    tx.env()
        .records("res.users")
        .unwrap()
        .create(
            &mut tx,
            vec![
                RawVals::new()
                    .set_cell("name", text(name))
                    .set_cell("login", text("accounting-fixture-admin@example.invalid"))
                    .set_cell("partner_id", Cell::Id(partner))
                    .set_cell("company_id", Cell::Id(company))
                    .set_commands("company_ids", vec![Command::link(rec(company))])
                    .set_commands("group_ids", vec![Command::link(rec(administrators))]),
            ],
        )
        .await
        .unwrap();
    tx.commit().await.unwrap();
}

pub async fn install(module: &'static str) -> (TestDb, Orm) {
    let db = TemplateDb::builder(format!("erp-suite-account:{module}:v1"))
        .pool_size(8)
        .clone_or_init(|pool| async move {
            let system = system(pool);
            let init = Box::pin(system.initialize(InitOptions::new().with_skip_auto_install(true)))
                .await
                .map_err(|e| format!("{e:?}"))?;
            if !init.post_commit.is_clean() {
                return Err(format!("initialize: {:?}", init.post_commit));
            }
            bootstrap_administrator(&init.orm).await;
            let installed = Box::pin(system.button_immediate_install(
                &system.system_env(Context::new()),
                &[ModuleName::new(module).unwrap()],
            ))
            .await
            .map_err(|e| format!("{e:?}"))?;
            if !installed.post_commit.is_clean() {
                return Err(format!("install: {:?}", installed.post_commit));
            }
            Ok::<(), String>(())
        })
        .await
        .unwrap();
    let loaded = Box::pin(system(db.pool().clone()).load()).await.unwrap();
    (db, loaded.orm)
}

/// Rebuild with the ACLs and company rules loaded from the installed database.
pub async fn policy_orm(db: &TestDb, installed: &Orm) -> Orm {
    let source = erp_security::source::PolicySource::build(
        Arc::clone(installed.registry()),
        db.pool().clone(),
    )
    .await
    .unwrap();
    Orm::builder(Arc::clone(installed.registry()), db.pool().clone())
        .generation_attachment(erp_orm::GenerationAttachment::new(
            Arc::clone(installed.registry()),
            installed
                .env(SUPERUSER_ID, Context::new())
                .generation_attachment::<erp_views::PublishedViewTypes>()
                .unwrap(),
        ))
        .require_core_tables(erp_security::auth::core_tables())
        .require_core_tables(erp_addon_base::partner_hierarchy::core_tables())
        .resolver(erp_security::resolver::Resolver::for_registry(installed.registry()).unwrap())
        .policy(Arc::new(source) as Arc<dyn erp_orm::PolicyProvider>)
        .impls(erp_modules::base_models::IMPLS.iter().copied())
        .constraints(erp_modules::base_models::CONSTRAINTS.iter().copied())
        .unlink_hook(erp_data::model_data::UNLINK_HOOK)
        .build()
        .unwrap()
}

/// Another root company with the main company's currency.
pub async fn company(tx: &mut Transaction, main: i64, name: &str) -> i64 {
    let currency: i64 = tx
        .query(
            "SELECT currency_id::int8 FROM res_company WHERE id = $1",
            &[&main],
        )
        .await
        .unwrap()[0]
        .get(0);
    tx.env()
        .records("res.company")
        .unwrap()
        .create(
            tx,
            vec![
                RawVals::new()
                    .set_cell("name", text(name))
                    .set_cell("currency_id", Cell::Id(currency)),
            ],
        )
        .await
        .unwrap()
        .ids()[0]
}

/// A user of `company` in one group, who signs in as `<name>@example.invalid`.
#[allow(dead_code, reason = "not every suite needs a second user")]
pub async fn user(tx: &mut Transaction, company: i64, group: i64, name: &str) -> i64 {
    let partner = tx
        .env()
        .records("res.partner")
        .unwrap()
        .create(tx, vec![RawVals::new().set_cell("name", text(name))])
        .await
        .unwrap()
        .int()
        .unwrap();
    tx.env()
        .records("res.users")
        .unwrap()
        .create(
            tx,
            vec![
                RawVals::new()
                    .set_cell("name", text(name))
                    .set_cell("login", text(&format!("{name}@example.invalid")))
                    .set_cell("partner_id", Cell::Id(partner))
                    .set_cell("company_id", Cell::Id(company))
                    .set_commands("company_ids", vec![Command::link(rec(company))])
                    .set_commands("group_ids", vec![Command::link(rec(group))]),
            ],
        )
        .await
        .unwrap()
        .int()
        .unwrap()
}

/// Monthly periods of 2024 for `company`, committed.
pub async fn periods(orm: &Orm, company: i64) {
    ensure_periods_with(
        orm,
        BeginOptions::new(SUPERUSER_ID),
        &FiscalCalendar::new(FiscalYearEnd::new(31, 12).unwrap(), 12).unwrap(),
        company,
        Date::from_ymd(2024, 1, 1).unwrap(),
        Date::from_ymd(2024, 12, 31).unwrap(),
    )
    .await
    .unwrap();
}

/// A general journal, written directly so its numbering is fixed.
pub async fn journal(tx: &mut Transaction, company: i64, code: &str) -> i64 {
    tx.query(
        "INSERT INTO account_journal (name, code, active, type, company_id, sequence, \
         refund_sequence, payment_sequence, sequence_reset, sequence_padding, color, \
         show_on_dashboard) \
         VALUES (jsonb_build_object('en_US', $2::text), $2::text, true, 'general', $1, 10, \
         false, false, 'month', 4, 0, true) RETURNING id::int8",
        &[&company, &code],
    )
    .await
    .unwrap()[0]
        .get(0)
}

pub async fn account(tx: &mut Transaction, company: i64, code: &str, kind: &str) -> i64 {
    tx.env()
        .with_company(company)
        .unwrap()
        .records("account.account")
        .unwrap()
        .create(
            tx,
            vec![
                RawVals::new()
                    .set_cell("name", text(code))
                    .set_cell("code", text(code))
                    .set_cell("account_type", text(kind)),
            ],
        )
        .await
        .unwrap()
        .ids()[0]
}
