// SPDX-License-Identifier: MIT OR Apache-2.0
//! Demo data of the `account` addon: a database created with demo data has the demo tags, the small
//! generic chart of the main company and its journals and ledger; one created without demo data has
//! none of them.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "integration assertions"
)]

use std::path::Path;

use erp_modules::system::{InitOptions, ModuleSystem};
use erp_modules::{AddonIndex, ModuleName};
use erp_sdk::{Context, SUPERUSER_ID};
use erp_testkit::TestDb;

fn system(db: &TestDb) -> ModuleSystem {
    let mut index = AddonIndex::new(true);
    index.add_dev_path(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .parent()
            .unwrap()
            .join("addons"),
    );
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
        .require_sql_objects([&erp_addon_account::reconcile::history_guard::MANIFEST])
        .require_sql_uninstall_guards([&erp_addon_account::reconcile::history_guard::UNINSTALL])
        .view_types(erp_addon_web::view_type_contributions())
        .native_artifact_identities(identities)
        .code([
            &erp_addon_base::ADDON,
            &erp_addon_web::ADDON,
            &erp_addon_uom::ADDON,
            &erp_addon_product::ADDON,
            &erp_addon_analytic::ADDON,
            &erp_addon_account::ADDON,
        ])
        .require_core_tables(erp_addon_base::partner_hierarchy::core_tables())
        .require_core_tables(erp_security::auth::core_tables())
        .build()
        .unwrap()
}

/// Run `body` on a thread with a large stack: a full install chain exceeds the default one.
fn big_stack(body: impl std::future::Future<Output = ()> + Send + 'static) {
    std::thread::Builder::new()
        .stack_size(16 * 1024 * 1024)
        .spawn(move || {
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()
                .unwrap()
                .block_on(body);
        })
        .unwrap()
        .join()
        .unwrap();
}

/// Initialize with or without demo data, install `account`, and return the queries' rows as text.
async fn install_and_read(demo: bool, queries: &[&str]) -> Vec<Vec<String>> {
    let db = TestDb::create().await.unwrap();
    let system = system(&db);
    let init = Box::pin(
        system.initialize(
            InitOptions::new()
                .with_demo(demo)
                .with_skip_auto_install(true),
        ),
    )
    .await
    .unwrap();
    assert!(
        init.data_notices.is_empty(),
        "initialize notices: {:?}",
        init.data_notices
    );
    let env = system.system_env(Context::new());
    let installed =
        Box::pin(system.button_immediate_install(&env, &[ModuleName::new("account").unwrap()]))
            .await
            .unwrap();
    assert!(
        installed.post_commit.is_clean(),
        "{:?}",
        installed.post_commit
    );
    // a failed demo file is rolled back and reported here, not raised
    assert!(
        installed.data_notices.is_empty(),
        "install notices: {:?}",
        installed.data_notices
    );
    let mut tx = installed.orm.begin(SUPERUSER_ID).await.unwrap();
    let mut out = Vec::with_capacity(queries.len());
    for sql in queries {
        let rows = tx.query(sql, &[]).await.unwrap();
        out.push(rows.iter().map(|row| row.get::<_, String>(0)).collect());
    }
    tx.rollback().await.unwrap();
    drop(tx);
    drop(installed);
    db.cleanup().await.unwrap();
    out
}

/// External ids of `account` demo records, as `model:name`.
const DEMO_XIDS: &str = "SELECT d.model || ':' || d.name FROM ir_model_data d WHERE d.module = 'account' \
     AND (d.name LIKE '%\\_demo\\_%' ESCAPE '\\') ORDER BY 1";

/// Per model, how many `account` demo external ids exist.
const DEMO_COUNTS: &str = "SELECT d.model || '=' || count(*)::text FROM ir_model_data d WHERE d.module = 'account' \
     AND (d.name LIKE '%\\_demo\\_%' ESCAPE '\\') GROUP BY d.model ORDER BY d.model";

/// Each demo account: code in the main company, type, and its tags.
const ACCOUNTS: &str = "SELECT c.code || ' ' || (a.name ->> 'en_US') || ' ' || a.account_type || ' [' || \
       coalesce((SELECT string_agg(t.name, ',' ORDER BY t.name) FROM account_account_account_tag r \
                 JOIN account_account_tag t ON t.id = r.account_account_tag_id \
                 WHERE r.account_account_id = a.id), '') || ']' \
     FROM account_account a \
     JOIN ir_model_data d ON d.model = 'account.account' AND d.res_id = a.id AND d.module = 'account' \
     JOIN account_account_code c ON c.account_id = a.id \
     JOIN ir_model_data m ON m.model = 'res.company' AND m.module = 'base' AND m.name = 'main_company' \
       AND m.res_id = c.company_id \
     WHERE d.name LIKE 'account\\_demo\\_%' ESCAPE '\\' ORDER BY c.code";

/// Each demo journal: code, type, company, default account code and ledger.
const JOURNALS: &str = "SELECT j.code || ' ' || j.type || ' ' || mc.name || ' ' || coalesce(dc.code, '-') || ' ' || \
       coalesce(g.name, 'statutory') FROM account_journal j \
     JOIN ir_model_data d ON d.model = 'account.journal' AND d.res_id = j.id AND d.module = 'account' \
     JOIN ir_model_data mc ON mc.model = 'res.company' AND mc.module = 'base' AND mc.res_id = j.company_id \
     LEFT JOIN account_account_code dc ON dc.account_id = j.default_account_id AND dc.company_id = j.company_id \
     LEFT JOIN account_journal_group g ON g.id = j.journal_group_id \
     WHERE d.name LIKE 'journal\\_demo\\_%' ESCAPE '\\' ORDER BY j.sequence, j.code";

#[test]
fn account_demo_ledger_and_journals_load_with_demo() {
    big_stack(async {
        let rows = install_and_read(true, &[DEMO_COUNTS, ACCOUNTS, JOURNALS]).await;
        assert_eq!(
            rows[0],
            [
                "account.account=26",
                "account.account.tag=3",
                "account.journal=6",
                "account.journal.group=1",
                "account.recurring.entry=1",
                "account.tax=2",
                "account.tax.group=1",
            ],
            "demo records per model"
        );
        // every account type group is present, and the master cash-flow tags are used next to the demo tags
        assert_eq!(
            rows[1],
            [
                "101100 Main Bank Account asset_cash [Liquidity Review]",
                "101200 Petty Cash asset_cash [Liquidity Review]",
                "101300 Outstanding Receipts asset_current []",
                "101400 Outstanding Payments asset_current []",
                "121000 Trade Receivables asset_receivable [Operating Activities]",
                "122000 Purchase Tax Receivable asset_current []",
                "131000 Goods for Resale asset_current []",
                "141000 Prepaid Rent asset_prepayments [Premises Costs]",
                "151000 Office Equipment asset_fixed [Investing & Extraordinary Activities]",
                "151900 Accumulated Depreciation asset_non_current []",
                "159000 Construction in Progress (CIP) asset_non_current []",
                "211000 Trade Payables liability_payable [Operating Activities]",
                "221000 Sales Tax Payable liability_current []",
                "231000 Unearned Revenue liability_current []",
                "251000 Long-term Bank Loan liability_non_current [Financing Activities]",
                "301000 Owner Capital equity [Financing Activities]",
                "399000 Profit of the Year equity_unaffected []",
                "401000 Product Sales income []",
                "402000 Service Revenue income []",
                "481000 Interest Received income_other []",
                "501000 Cost of Goods Sold expense_direct_cost []",
                "511000 Purchased Supplies expense []",
                "611000 Office Rent expense [Premises Costs]",
                "621000 Salaries and Wages expense [Payroll Costs]",
                "681000 Depreciation of Equipment expense_depreciation []",
                "691000 Bank Charges expense_other []",
            ]
        );
        assert_eq!(
            rows[2],
            [
                "INV sale main_company 401000 statutory",
                "BILL purchase main_company 511000 statutory",
                "BNK1 bank main_company 101100 statutory",
                "CSH1 cash main_company 101200 statutory",
                "GEN general main_company - statutory",
                "MGMT general main_company - Management Reporting",
            ]
        );
    });
}

#[test]
fn account_demo_absent_without_demo() {
    big_stack(async {
        let rows = install_and_read(
            false,
            &[
                DEMO_XIDS,
                "SELECT (SELECT count(*) FROM account_account)::text || '/' || \
                 (SELECT count(*) FROM account_journal)::text || '/' || \
                 (SELECT count(*) FROM account_journal_group)::text || '/' || \
                 (SELECT count(*) FROM account_account_tag)::text",
            ],
        )
        .await;
        assert_eq!(rows[0], Vec::<String>::new(), "account demo external ids");
        // accounts / journals / ledgers / tags: only the three master tags of the default data
        assert_eq!(rows[1], ["0/0/0/3"]);
    });
}

#[test]
fn force_demo_reloads_cleanly_on_demo_database_and_ships_complete_demo_defaults() {
    big_stack(async {
        let db = TestDb::create().await.unwrap();
        let mut index = AddonIndex::new(true);
        index.add_dev_path(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .parent()
                .unwrap()
                .parent()
                .unwrap()
                .join("addons"),
        );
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
        let sys = ModuleSystem::builder(db.pool().clone(), index)
            .require_sql_objects([&erp_addon_account::reconcile::history_guard::MANIFEST])
            .require_sql_uninstall_guards([&erp_addon_account::reconcile::history_guard::UNINSTALL])
            .view_types(erp_addon_web::view_type_contributions())
            .view_types(erp_addon_web_gantt::view_type_contributions())
            .native_artifact_identities(identities)
            .code([
                &erp_addon_base::ADDON,
                &erp_addon_web::ADDON,
                &erp_addon_mail::ADDON,
                &erp_addon_uom::ADDON,
                &erp_addon_product::ADDON,
                &erp_addon_product_mail::ADDON,
                &erp_addon_analytic::ADDON,
                &erp_addon_account::ADDON,
                &erp_addon_account_mail::ADDON,
                &erp_addon_reporting::ADDON,
                &erp_addon_web_gantt::ADDON,
                &erp_addon_hr::ADDON,
                &erp_addon_purchase::ADDON,
                &erp_addon_purchase_hr::ADDON,
                &erp_addon_purchase_mail::ADDON,
            ])
            .require_core_tables(erp_addon_base::partner_hierarchy::core_tables())
            .require_core_tables(erp_security::auth::core_tables())
            .build()
            .unwrap();

        let init = Box::pin(
            sys.initialize(
                InitOptions::new()
                    .with_demo(true)
                    .with_skip_auto_install(true),
            ),
        )
        .await
        .unwrap();
        assert!(init.data_notices.is_empty(), "{:?}", init.data_notices);

        let env = sys.system_env(Context::new());
        let installed = Box::pin(sys.button_immediate_install(
            &env,
            &[
                ModuleName::new("account").unwrap(),
                ModuleName::new("hr").unwrap(),
                ModuleName::new("purchase").unwrap(),
            ],
        ))
        .await
        .unwrap();
        assert!(
            installed.data_notices.is_empty(),
            "initial demo notices: {:?}",
            installed.data_notices
        );

        // Reload demo data via force_demo on an already-demo database (no active company).
        let reloaded = Box::pin(sys.force_demo(&env)).await.unwrap();
        assert!(
            reloaded.data_notices.is_empty(),
            "force_demo reload notices must be empty: {:?}",
            reloaded.data_notices
        );

        let mut tx = reloaded.orm.begin(SUPERUSER_ID).await.unwrap();
        // The reload wrote the same budget link. Changing that link is still forbidden.
        let line_id: i64 = tx.query(
            "SELECT res_id::int8 FROM ir_model_data WHERE module='account' AND name='demo_budget_line_prod'",
            &[],
        ).await.unwrap()[0].get(0);
        let line = tx
            .env()
            .records("account.budget.line")
            .unwrap()
            .browse([line_id])
            .unwrap();
        let error = line
            .write(
                &mut tx,
                erp_sdk::RawVals::new().set_cell("budget_id", erp_sdk::Cell::Null),
            )
            .await
            .unwrap_err();
        assert!(
            error
                .message()
                .contains("cannot be transferred between budgets"),
            "{error}"
        );
        // Verify demo taxes carry explicit tax payable / tax receivable repartition accounts.
        let missing_tax_acc: i64 = tx
            .query(
                "SELECT count(*)::int8 FROM account_tax_repartition_line r \
                 JOIN ir_model_data d ON d.model = 'account.tax' AND d.res_id = r.tax_id \
                  AND d.module = 'account' AND d.name IN ('tax_demo_sale_11', 'tax_demo_purchase_11') \
                 WHERE r.repartition_type = 'tax' AND r.account_id IS NULL",
                &[],
            )
            .await
            .unwrap()[0]
            .get(0);
        assert_eq!(
            missing_tax_acc, 0,
            "demo tax repartition lines must set account_id"
        );

        // Verify main_company has transfer_account_id, anglo_saxon_accounting, cost_method='average',
        // and stock valuation default account configured.
        let row = tx
            .query(
                "SELECT c.id::int8, c.transfer_account_id IS NOT NULL, c.anglo_saxon_accounting \
                 FROM res_company c \
                 JOIN ir_model_data d ON d.model = 'res.company' AND d.module = 'base' \
                  AND d.name = 'main_company' AND d.res_id = c.id",
                &[],
            )
            .await
            .unwrap();
        let main_id: i64 = row[0].get(0);
        assert!(
            row[0].get::<_, bool>(1),
            "main_company transfer_account_id must be set in demo"
        );
        assert!(
            row[0].get::<_, bool>(2),
            "main_company anglo_saxon_accounting must be true in demo"
        );

        let main_rec = tx
            .env()
            .records("res.company")
            .unwrap()
            .browse([main_id])
            .unwrap();
        assert_eq!(
            main_rec.cell(&mut tx, "cost_method").await.unwrap(),
            erp_sdk::Cell::Str("average".into()),
            "main_company cost_method must be average in demo"
        );
        assert!(
            matches!(
                main_rec
                    .cell(&mut tx, "account_stock_valuation_id")
                    .await
                    .unwrap(),
                erp_sdk::Cell::Id(_)
            ),
            "main_company must have account_stock_valuation_id set in demo"
        );

        tx.rollback().await.unwrap();
        drop(tx);
        drop(reloaded);
        db.cleanup().await.unwrap();
    });
}
