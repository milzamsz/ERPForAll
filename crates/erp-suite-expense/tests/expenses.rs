// SPDX-License-Identifier: MIT OR Apache-2.0
#![allow(clippy::unwrap_used, reason = "test database fixtures")]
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

fn system_for_db(db: &TestDb) -> ModuleSystem {
    let pool = db.pool().clone();
    let linked = [
        &erp_addon_account::ADDON,
        &erp_addon_account_reporting::ADDON,
        &erp_addon_analytic::ADDON,
        &erp_addon_barcodes::ADDON,
        &erp_addon_barcodes_gs1_nomenclature::ADDON,
        &erp_addon_base::ADDON,
        &erp_addon_hr::ADDON,
        &erp_addon_approvals::ADDON,
        &erp_addon_hr_expense::ADDON,
        &erp_addon_mail::ADDON,
        &erp_addon_product::ADDON,
        &erp_addon_project::ADDON,
        &erp_addon_reporting::ADDON,
        &erp_addon_sale::ADDON,
        &erp_addon_sales_team::ADDON,
        &erp_addon_uom::ADDON,
        &erp_addon_web::ADDON,
        &erp_addon_web_gantt::ADDON,
        &erp_addon_sale_expense::ADDON,
        &erp_addon_documents::ADDON,
        &erp_addon_documents_expense::ADDON,
    ];
    let root = std::env::var_os("ERP_TEST_ADDONS_ROOT").map(std::path::PathBuf::from);
    let addons = root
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
    ModuleSystem::builder(pool, index)
        .native_artifact_identities(identities)
        .view_types(erp_addon_web::view_type_contributions())
        .view_types(erp_addon_web_gantt::view_type_contributions())
        .require_core_tables(erp_security::auth::core_tables())
        .require_core_tables(erp_addon_base::partner_hierarchy::core_tables())
        .require_sql_objects([
            &erp_addon_account::reconcile::history_guard::MANIFEST,
            &erp_addon_account_reporting::schema::MANIFEST,
        ])
        .require_sql_uninstall_guards([&erp_addon_account::reconcile::history_guard::UNINSTALL])
        .code(linked)
        .build()
        .unwrap()
}

pub async fn installed(modules: &[&str], demo: bool) -> (TestDb, Orm) {
    let db = TestDb::create().await.unwrap();
    let system = system_for_db(&db);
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

use erp_fields::{Cell, Date, Decimal, Value};
use erp_orm::{RawVals, Records, Transaction};

async fn external(tx: &mut Transaction, module: &str, name: &str) -> i64 {
    tx.query(
        "SELECT res_id::bigint FROM ir_model_data WHERE module=$1 AND name=$2",
        &[&module, &name],
    )
    .await
    .unwrap()[0]
        .get(0)
}
async fn create(tx: &mut Transaction, model: &str, values: RawVals) -> Records {
    tx.env()
        .records(model)
        .unwrap()
        .create(tx, vec![values])
        .await
        .unwrap()
}
#[test]
fn flat_reconciliation_matrix_never_offers_unfold_on_install_or_upgrade() {
    run(|| async {
        let (_db, orm) = installed(&["account_reporting"], false).await;
        let mut tx = orm.begin(SUPERUSER_ID).await.unwrap();
        let id = external(&mut tx, "account_reporting", "report_ic_reconciliation").await;
        let query = "SELECT unfold_all FROM reporting_report WHERE id=$1";
        assert!(!tx.query(query, &[&id]).await.unwrap()[0].get::<_, bool>(0));
        tx.execute(
            "UPDATE reporting_report SET unfold_all=true WHERE id=$1",
            &[&id],
        )
        .await
        .unwrap();
        let migration = erp_sdk::__private::MIGRATIONS
            .iter()
            .find(|m| m.addon() == "account_reporting" && m.name() == "disable_matrix_unfold")
            .unwrap();
        let from = erp_sdk::migrations::SemverVersion::new(1, 22, 0);
        for _ in 0..2 {
            (migration.run())(&mut tx, &from).await.unwrap();
            assert!(!tx.query(query, &[&id]).await.unwrap()[0].get::<_, bool>(0));
        }
    });
}

#[test]
fn million_advance_eight_hundred_thousand_claim_and_cash_return_clear_the_ledger() {
    run(|| async {
        let (db, orm) = installed(&["hr_expense", "documents_expense", "sale_expense"], true).await;
        let mut tx = orm.begin(SUPERUSER_ID).await.unwrap();
        let company = external(&mut tx, "base", "main_company").await;
        drop(tx);
        let mut tx = erp_testkit::begin_audited_fixture_with(
            &orm,
            erp_orm::BeginOptions::new(SUPERUSER_ID)
                .context(Context::new().with_company_id(company)),
        )
        .await
        .unwrap();
        let alice = external(&mut tx, "hr", "hr_demo_emp_nadia").await;
        // HR can link an existing user to an employee. Use an existing demo login with a posted-contact identity.
        let admin = ensure_admin(&mut tx, company).await;
        // The claim below allocates production costs to an analytic cost center.
        let internal = external(&mut tx, "base", "group_user").await;
        let controlling = external(&mut tx, "account", "group_cost_center_controlling").await;
        tx.env()
            .records("res.groups")
            .unwrap()
            .browse([internal])
            .unwrap()
            .write(
                &mut tx,
                RawVals::new().set_commands(
                    "implied_ids",
                    [erp_orm::Command::link(
                        erp_fields::RecId::from_real(controlling).unwrap(),
                    )],
                ),
            )
            .await
            .unwrap();
        let actor: i64 = tx
            .query(
                "SELECT id FROM res_users WHERE partner_id IS NOT NULL AND company_id=$1 LIMIT 1",
                &[&company],
            )
            .await
            .unwrap()
            .first()
            .map(|r| r.get(0))
            .unwrap_or(0);
        let user = if actor != 0 {
            actor
        } else {
            let partner = create(
                &mut tx,
                "res.partner",
                RawVals::new().set_cell("name", Cell::Str("Expense claimant".into())),
            )
            .await;
            create(
                &mut tx,
                "res.users",
                RawVals::new()
                    .set_cell("name", Cell::Str("Expense claimant".into()))
                    .set_cell("login", Cell::Str("expense-claimant".into()))
                    .set_cell("company_id", Cell::Id(company))
                    .set_cell("partner_id", Cell::Id(partner.int().unwrap())),
            )
            .await
            .int()
            .unwrap()
        };
        tx.env()
            .records("hr.employee")
            .unwrap()
            .browse([alice])
            .unwrap()
            .write(&mut tx, RawVals::new().set_cell("user_id", Cell::Id(user)))
            .await
            .unwrap();
        let currency = tx
            .env()
            .records("res.company")
            .unwrap()
            .browse([company])
            .unwrap()
            .related(&mut tx, "currency_id")
            .await
            .unwrap()
            .int()
            .unwrap();
        let bank = external(&mut tx, "account", "account_demo_bank").await;
        let asset = external(&mut tx, "account", "account_demo_prepaid_rent").await;
        tx.env()
            .records("account.account")
            .unwrap()
            .browse([asset])
            .unwrap()
            .write(
                &mut tx,
                RawVals::new().set_cell("reconcile", Cell::Bool(true)),
            )
            .await
            .unwrap();
        let expense = external(&mut tx, "account", "account_demo_purchases").await;
        let ap = external(&mut tx, "account", "account_demo_payable").await;
        let bank_journal = external(&mut tx, "account", "journal_demo_bank").await;
        let journal = external(&mut tx, "account", "journal_demo_general").await;
        let day = Cell::Date(Date::from_ymd(2026, 11, 30).unwrap());
        let amount = |n: i64| Cell::Decimal(Decimal::from(n));
        let category = create(
            &mut tx,
            "hr.expense.category",
            RawVals::new()
                .set_cell("company_id", Cell::Id(company))
                .set_cell("name", Cell::Str("Travel".into()))
                .set_cell("journal_id", Cell::Id(journal))
                .set_cell("account_id", Cell::Id(expense))
                .set_cell("payable_id", Cell::Id(ap))
                .set_cell("clearing_id", Cell::Id(bank))
                .set_cell("requires_receipt", Cell::Bool(false)),
        )
        .await;
        // An employee travelling across the date line sees the company's date
        // both on the form and when submitting a draft without an explicit date.
        let business_date = erp_addon_base::company_calendar::business_date(&mut tx, company)
            .await
            .unwrap();
        let zone = if business_date == Date::context_today("Pacific/Kiritimati").unwrap() {
            "Pacific/Pago_Pago"
        } else {
            "Pacific/Kiritimati"
        };
        let expenses = tx
            .env()
            .records("hr.expense")
            .unwrap()
            .with_context([("tz", Value::str(zone))]);
        let defaults: erp_sdk::ValueMap = expenses
            .call(&mut tx, "default_get", (vec!["date".to_owned()],))
            .await
            .unwrap();
        assert_eq!(defaults.get("date"), Some(&Value::Date(business_date)));
        let draft = expenses
            .create(
                &mut tx,
                vec![
                    RawVals::new()
                        .set_cell("employee_id", Cell::Id(alice))
                        .set_cell("category_id", Cell::Id(category.int().unwrap()))
                        .set_cell("currency_id", Cell::Id(currency))
                        .set_cell("name", Cell::Str("Business day".into()))
                        .set_cell("amount_total", amount(10)),
                ],
            )
            .await
            .unwrap();
        assert_eq!(
            draft.cell(&mut tx, "date").await.unwrap(),
            Cell::Date(business_date)
        );
        draft.unlink(&mut tx).await.unwrap();
        let advance = create(
            &mut tx,
            "hr.expense.advance",
            RawVals::new()
                .set_cell("employee_id", Cell::Id(alice))
                .set_cell("name", Cell::Str("Test travel advance".into()))
                .set_cell("date", day.clone())
                .set_cell("amount", amount(1000000))
                .set_cell("journal_id", Cell::Id(bank_journal))
                .set_cell("asset_id", Cell::Id(asset))
                .set_cell("liquidity_id", Cell::Id(bank)),
        )
        .await;
        let _: Value = advance.call(&mut tx, "action_issue", ()).await.unwrap();
        let claim = create(
            &mut tx,
            "hr.expense",
            RawVals::new()
                .set_cell("employee_id", Cell::Id(alice))
                .set_cell("currency_id", Cell::Id(currency))
                .set_cell("amount_total", amount(800000))
                .set_cell("category_id", Cell::Id(category.int().unwrap()))
                .set_cell("advance_id", Cell::Id(advance.int().unwrap()))
                .set_cell("date", day.clone())
                .set_cell("name", Cell::Str("Trip receipts".into())),
        )
        .await;
        claim
            .call::<_, ()>(&mut tx, "action_submit", ())
            .await
            .unwrap();
        claim
            .call::<_, ()>(&mut tx, "action_approve", ())
            .await
            .unwrap();
        for _ in 0..2 {
            claim
                .call::<_, Value>(&mut tx, "action_post", ())
                .await
                .unwrap();
        }
        assert_eq!(
            advance.cell(&mut tx, "available_balance").await.unwrap(),
            amount(200000)
        );
        let settlement = create(
            &mut tx,
            "hr.expense.settlement",
            RawVals::new()
                .set_cell("company_id", Cell::Id(company))
                .set_cell("name", Cell::Str("Return balance".into()))
                .set_cell("date", day)
                .set_cell("advance_id", Cell::Id(advance.int().unwrap()))
                .set_cell("amount", amount(200000))
                .set_cell("journal_id", Cell::Id(bank_journal))
                .set_cell("liquidity_id", Cell::Id(bank)),
        )
        .await;
        for _ in 0..2 {
            settlement
                .call::<_, Value>(&mut tx, "action_post", ())
                .await
                .unwrap();
        }
        assert_eq!(
            advance.cell(&mut tx, "available_balance").await.unwrap(),
            amount(0)
        );
        let sum: Decimal = tx
            .query(
                "SELECT sum(actual) FROM hr_expense_posting WHERE expense_id=$1",
                &[&claim.int().unwrap()],
            )
            .await
            .unwrap()[0]
            .get(0);
        assert_eq!(sum, Decimal::from(800000));
        let entry = claim.related(&mut tx, "move_id").await.unwrap();
        assert!(
            entry
                .call::<_, ()>(&mut tx, "button_draft", ())
                .await
                .is_err()
        );
        assert!(
            advance
                .call::<_, Value>(&mut tx, "action_reverse", ())
                .await
                .is_err()
        );
        assert!(
            claim
                .write(&mut tx, RawVals::new().set_cell("amount_total", amount(1)))
                .await
                .is_err()
        );
        settlement
            .call::<_, Value>(&mut tx, "action_reverse", ())
            .await
            .unwrap();
        assert_eq!(
            advance.cell(&mut tx, "available_balance").await.unwrap(),
            amount(200000)
        );
        claim
            .call::<_, Value>(&mut tx, "action_reverse", ())
            .await
            .unwrap();
        assert_eq!(
            advance.cell(&mut tx, "available_balance").await.unwrap(),
            amount(1000000)
        );
        let after: Decimal = tx
            .query(
                "SELECT sum(actual) FROM hr_expense_posting WHERE expense_id=$1",
                &[&claim.int().unwrap()],
            )
            .await
            .unwrap()[0]
            .get(0);
        assert_eq!(after, Decimal::ZERO);
        advance
            .call::<_, Value>(&mut tx, "action_reverse", ())
            .await
            .unwrap();
        assert_eq!(
            advance.cell(&mut tx, "available_balance").await.unwrap(),
            amount(0)
        );
        billing_and_partial_reimbursement(&mut tx, company, alice, currency, &category).await;
        let before = posted_allocation_totals(&mut tx).await;
        assert_eq!(before.0, Decimal::from(100));
        tx.execute("DELETE FROM hr_expense_posting_share", &[])
            .await
            .unwrap();
        let step = erp_modules::migrations::MIGRATIONS
            .iter()
            .find(|m| m.addon() == "hr_expense" && m.name() == "backfill_posted_shares")
            .unwrap();
        for _ in 0..2 {
            (step.run())(&mut tx, &erp_modules::SemverVersion::new(1, 0, 0))
                .await
                .unwrap();
        }
        assert_eq!(before, posted_allocation_totals(&mut tx).await);
        verify_spend_report(&mut tx, company).await;
        let mut grants = Vec::new();
        for (module, name) in [
            ("account", "group_account_manager"),
            ("sales_team", "group_sale_manager"),
            ("project", "group_project_manager"),
            ("hr", "group_hr_manager"),
        ] {
            grants.push(erp_orm::Command::link(
                erp_fields::RecId::from_real(external(&mut tx, module, name).await).unwrap(),
            ));
        }
        tx.env()
            .records("res.users")
            .unwrap()
            .browse([admin])
            .unwrap()
            .write(&mut tx, RawVals::new().set_commands("group_ids", grants))
            .await
            .unwrap();
        let internal = external(&mut tx, "base", "group_user").await;
        tx.env()
            .records("res.users")
            .unwrap()
            .browse([user])
            .unwrap()
            .write(
                &mut tx,
                RawVals::new()
                    .set_commands(
                        "group_ids",
                        [erp_orm::Command::link(
                            erp_fields::RecId::from_real(internal).unwrap(),
                        )],
                    )
                    .set_commands(
                        "company_ids",
                        [erp_orm::Command::link(
                            erp_fields::RecId::from_real(company).unwrap(),
                        )],
                    ),
            )
            .await
            .unwrap();
        let actors = ExpenseActors::create(&mut tx, company).await;
        let category_id = category.int().unwrap();
        tx.commit().await.unwrap();
        drop(tx);
        let policy = ui_orm(&db, &orm).await;
        verify_separate_roles(&db, &policy, &actors, company, category_id).await;
        for (id, finance) in [(admin, true), (user, false)] {
            let mut tx = policy
                .begin_with(
                    erp_orm::UserId::new(id).unwrap(),
                    Context::new().with_company_id(company),
                )
                .await
                .unwrap();
            verify_expense_views(&mut tx, finance).await;
        }
    });
}
async fn ensure_admin(tx: &mut erp_orm::Transaction, company: i64) -> i64 {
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
        .set_cell("name", Cell::Str("Expense test administrator".into()))
        .set_cell("login", Cell::Str("expense-test-admin".into()))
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

/// The entry takes its date from the expense. A claim approved after that day was hard locked posts
/// on a later date, because the accountant cannot give it another one.
async fn verify_claim_after_a_hard_lock(tx: &mut Transaction, claim: &Records, company: i64) {
    let day = Date::from_ymd(2026, 11, 30).unwrap();
    let undone = tx
        .savepoint(async |tx| {
            tx.execute(
                "UPDATE res_company SET hard_lock_date=$2 WHERE id=$1",
                &[&company, &day],
            )
            .await?;
            tx.invalidate_all().await?;
            claim.call::<_, Value>(tx, "action_post", ()).await?;
            let entry = claim.related(tx, "move_id").await?;
            assert_eq!(entry.cell(tx, "state").await?, Cell::Str("posted".into()));
            assert!(matches!(entry.cell(tx, "date").await?, Cell::Date(date) if date > day));
            Err::<(), _>(erp_fields::Error::user("undo the late claim"))
        })
        .await
        .unwrap_err();
    assert!(
        undone.to_string().contains("undo the late claim"),
        "{undone}"
    );
}

/// One invoice line at net actual cost, a reusable linked credit, and a partial cash reimbursement.
async fn billing_and_partial_reimbursement(
    tx: &mut Transaction,
    company: i64,
    employee: i64,
    currency: i64,
    category: &Records,
) {
    let amount = |n: i64| Cell::Decimal(Decimal::from(n));
    let date = Cell::Date(Date::from_ymd(2026, 11, 30).unwrap());
    let customer = external(tx, "base", "partner_demo_griya_persada").await;
    let project = create(
        tx,
        "project.project",
        RawVals::new()
            .set_cell("name", Cell::Str("Cost reimbursement contract".into()))
            .set_cell("company_id", Cell::Id(company))
            .set_cell("partner_id", Cell::Id(customer)),
    )
    .await;
    let purchase_tax = external(tx, "account", "tax_demo_purchase_11").await;
    let input = external(tx, "account", "account_demo_tax_receivable").await;
    category
        .write(
            tx,
            RawVals::new()
                .set_cell("tax_account_id", Cell::Id(input))
                .set_cell("purchase_tax_id", Cell::Id(purchase_tax)),
        )
        .await
        .unwrap();
    let claim = create(
        tx,
        "hr.expense",
        RawVals::new()
            .set_cell("employee_id", Cell::Id(employee))
            .set_cell("currency_id", Cell::Id(currency))
            .set_cell("amount_total", amount(110))
            .set_cell("recoverable_tax", amount(10))
            .set_cell("billable", Cell::Bool(true))
            .set_cell("project_id", Cell::Id(project.int().unwrap()))
            .set_cell("category_id", Cell::Id(category.int().unwrap()))
            .set_cell("date", date.clone())
            .set_cell("name", Cell::Str("Billable supplies".into())),
    )
    .await;
    for (center_name, percent) in [("demo_cc_sales", 60), ("demo_cc_it", 40)] {
        let center = external(tx, "account", center_name).await;
        create(
            tx,
            "hr.expense.split",
            RawVals::new()
                .set_cell("expense_id", Cell::Id(claim.int().unwrap()))
                .set_cell("center_id", Cell::Id(center))
                .set_cell("percent", amount(percent)),
        )
        .await;
    }
    claim.call::<_, ()>(tx, "action_submit", ()).await.unwrap();
    claim.call::<_, ()>(tx, "action_approve", ()).await.unwrap();
    let preview: Value = claim.call(tx, "preview_posting", ()).await.unwrap();
    assert!(format!("{preview:?}").contains("Recoverable input tax"));
    verify_claim_after_a_hard_lock(tx, &claim, company).await;
    claim.call::<_, Value>(tx, "action_post", ()).await.unwrap();
    assert_eq!(claim.cell(tx, "booked_cost").await.unwrap(), amount(100));
    assert_eq!(claim.cell(tx, "outstanding").await.unwrap(), amount(110));
    // A retry keeps one tax amount and both slices of the same expense base.
    claim.call::<_, Value>(tx, "action_post", ()).await.unwrap();
    let entry = claim.related(tx, "move_id").await.unwrap().int().unwrap();
    let report = tx
        .query(
            "SELECT sum(l.balance) FILTER (WHERE l.tax_line_id=$2), \
         sum(l.balance) FILTER (WHERE t.account_tax_id=$2) FROM account_move_line l \
         LEFT JOIN account_move_line_account_tax_rel t ON t.account_move_line_id=l.id \
         WHERE l.move_id=$1",
            &[&entry, &purchase_tax],
        )
        .await
        .unwrap();
    assert_eq!(report[0].get::<_, Decimal>(0), Decimal::from(10));
    assert_eq!(report[0].get::<_, Decimal>(1), Decimal::from(100));
    let amounts = tx
        .query(
            "SELECT actual FROM hr_expense_posting WHERE expense_id=$1 ORDER BY actual",
            &[&claim.int().unwrap()],
        )
        .await
        .unwrap();
    assert_eq!(
        amounts
            .iter()
            .map(|r| r.get::<_, Decimal>(0))
            .collect::<Vec<_>>(),
        [Decimal::from(40), Decimal::from(60)]
    );
    let bank = external(tx, "account", "account_demo_bank").await;
    let journal = external(tx, "account", "journal_demo_bank").await;
    let payment = create(
        tx,
        "hr.expense.settlement",
        RawVals::new()
            .set_cell("company_id", Cell::Id(company))
            .set_cell("expense_id", Cell::Id(claim.int().unwrap()))
            .set_cell("date", date)
            .set_cell("amount", amount(40))
            .set_cell("journal_id", Cell::Id(journal))
            .set_cell("liquidity_id", Cell::Id(bank))
            .set_cell("name", Cell::Str("Part payment".into())),
    )
    .await;
    payment
        .call::<_, Value>(tx, "action_post", ())
        .await
        .unwrap();
    assert_eq!(claim.cell(tx, "outstanding").await.unwrap(), amount(70));
    let template = external(tx, "product", "product_demo_konsultasi").await;
    let product: i64 = tx
        .query(
            "SELECT id FROM product_product WHERE product_tmpl_id=$1 ORDER BY id LIMIT 1",
            &[&template],
        )
        .await
        .unwrap()[0]
        .get(0);
    let order = create(
        tx,
        "sale.order",
        RawVals::new()
            .set_cell("partner_id", Cell::Id(customer))
            .set_cell("company_id", Cell::Id(company)),
    )
    .await;
    create(
        tx,
        "sale.order.line",
        RawVals::new()
            .set_cell("order_id", Cell::Id(order.int().unwrap()))
            .set_cell("product_id", Cell::Id(product))
            .set_cell("product_uom_qty", amount(1))
            .set_cell("price_unit", amount(90)),
    )
    .await;
    order.call::<_, ()>(tx, "action_confirm", ()).await.unwrap();
    order.call::<_, ()>(tx, "action_lock", ()).await.unwrap();
    for withdraw in [true, false] {
        for _ in 0..2 {
            claim
                .call::<_, Value>(tx, "action_release_to_sales", ())
                .await
                .unwrap();
        }
        let charge = claim.related(tx, "charge_ids").await.unwrap();
        charge
            .write(
                tx,
                RawVals::new()
                    .set_cell("order_id", Cell::Id(order.int().unwrap()))
                    .set_cell("product_id", Cell::Id(product)),
            )
            .await
            .unwrap();
        charge
            .call::<_, Value>(tx, "action_add_to_order", ())
            .await
            .unwrap();
        let line = charge.related(tx, "sale_line_id").await.unwrap();
        assert_eq!(line.cell(tx, "price_unit").await.unwrap(), amount(100));
        assert_eq!(order.cell(tx, "amount_untaxed").await.unwrap(), amount(190));
        if withdraw {
            // The order notes who took the expense back, so somebody with a contact does it.
            let person = ensure_admin(tx, company).await;
            charge
                .with_env(tx.env().with_user(person).sudo(true))
                .call::<_, Value>(tx, "action_withdraw", ())
                .await
                .unwrap();
            assert_eq!(line.cell(tx, "product_uom_qty").await.unwrap(), amount(0));
            assert_eq!(line.cell(tx, "qty_delivered").await.unwrap(), amount(0));
            assert_eq!(order.cell(tx, "amount_untaxed").await.unwrap(), amount(90));
        } else {
            for _ in 0..2 {
                charge
                    .call::<_, Value>(tx, "action_invoice", ())
                    .await
                    .unwrap();
            }
            let count: i64 = tx
                .query(
                    "SELECT COUNT(*) FROM sale_invoice_item WHERE sale_line_id=$1",
                    &[&line.int().unwrap()],
                )
                .await
                .unwrap()[0]
                .get(0);
            assert_eq!(count, 1);
            assert!(
                charge
                    .call::<_, Value>(tx, "action_withdraw", ())
                    .await
                    .is_err()
            );
        }
        assert_eq!(order.cell(tx, "locked").await.unwrap(), Cell::Bool(true));
    }
}

async fn posted_allocation_totals(tx: &mut Transaction) -> (Decimal, i64) {
    let rows = tx
        .query(
            "SELECT SUM(actual), COUNT(*) FROM hr_expense_posting_share",
            &[],
        )
        .await
        .unwrap();
    (rows[0].get(0), rows[0].get(1))
}

async fn verify_spend_report(tx: &mut Transaction, company: i64) {
    let report = external(tx, "hr_expense", "spend_report").await;
    let env = tx.env().with_company(company).unwrap();
    // The original is dated and its reversal uses the current posting date.
    // Include both periods when reconciling the net company expense.
    let periods = tx
        .query(
            "SELECT to_char(min(date),'YYYY-MM-DD'),to_char(max(date),'YYYY-MM-DD')
         FROM hr_expense_posting WHERE company_id=$1",
            &[&company],
        )
        .await
        .unwrap();
    let (from, to): (String, String) = (periods[0].get(0), periods[0].get(1));
    let input = serde_json::json!({"report":report,"companies":[company],"date":{"preset":"custom","from":from,"to":to}});
    let opts = erp_addon_reporting::runtime::report_options(&env, tx, report, &input)
        .await
        .unwrap();
    let answer = erp_addon_reporting::runtime::report_lines(&env, tx, &opts["options"])
        .await
        .unwrap();
    let rows = answer["lines"].as_array().unwrap();
    let actual = rows
        .iter()
        .find(|row| row["name"] == "Posted expense · net")
        .unwrap();
    assert_eq!(
        actual["cells"][0]["value"]
            .as_str()
            .unwrap()
            .parse::<Decimal>()
            .unwrap(),
        Decimal::from(100)
    );
}

async fn verify_expense_views(tx: &mut Transaction, finance: bool) {
    let action: i64 = tx
        .query(
            "SELECT res_id::bigint FROM ir_model_data WHERE module='hr_expense' AND name='action_history'",
            &[],
        )
        .await
        .unwrap()[0]
        .get(0);
    let _: Value = tx
        .env()
        .records("ir.actions.act_window")
        .unwrap()
        .browse([action])
        .unwrap()
        .call(
            tx,
            "erp_load_web_action_views",
            (
                1u64,
                Option::<erp_sdk::ValueMap>::None,
                Option::<bool>::None,
            ),
        )
        .await
        .unwrap();
    let mut errors = Vec::new();
    for (model, kinds) in [
        ("hr.expense", &["list", "form", "search"][..]),
        ("hr.expense.history", &["list", "form"][..]),
        ("hr.expense.history.item", &["list", "form"][..]),
        ("hr.expense.history.receipt", &["list", "form"][..]),
        ("hr.expense.category", &["list", "form"][..]),
        ("hr.expense.split", &["list", "form"][..]),
        ("hr.expense.advance", &["list", "form"][..]),
        ("hr.expense.settlement", &["list", "form"][..]),
        ("hr.expense.preview", &["form"][..]),
        ("hr.expense.receipt.review", &["form"][..]),
        (
            "hr.expense.posting",
            &["list", "form", "pivot", "graph", "search"][..],
        ),
        ("hr.expense.posting.share", &["list", "form"][..]),
        ("sale.expense.charge", &["list", "form"][..]),
        ("sale.order.line", &["form"][..]),
    ] {
        if !finance
            && !matches!(
                model,
                "hr.expense"
                    | "hr.expense.history"
                    | "hr.expense.history.item"
                    | "hr.expense.history.receipt"
                    | "hr.expense.category"
                    | "hr.expense.split"
                    | "hr.expense.advance"
                    | "hr.expense.receipt.review"
            )
        {
            continue;
        }
        for kind in kinds {
            let requests = vec![Value::list([Value::False, Value::str(*kind)])];
            if let Err(err) = erp_addon_web::metadata_test_support::test_get_views(
                &tx.env(),
                tx,
                model,
                requests,
                32 * 1024 * 1024,
            )
            .await
            {
                errors.push(format!("{model}.{kind}: {err}"));
            }
        }
    }
    assert!(errors.is_empty(), "{errors:?}");
}

async fn ui_orm(db: &TestDb, installed: &Orm) -> Orm {
    use std::sync::Arc;
    let policy = erp_security::source::PolicySource::build(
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
        .policy(Arc::new(policy) as Arc<dyn erp_orm::PolicyProvider>)
        .impls(erp_modules::base_models::IMPLS.iter().copied())
        .constraints(erp_modules::base_models::CONSTRAINTS.iter().copied())
        .build()
        .unwrap()
}

struct ExpenseActors {
    claimant: i64,
    manager: i64,
    reviewer: i64,
    accountant: i64,
    employee: i64,
    partner: i64,
}
impl ExpenseActors {
    async fn create(tx: &mut Transaction, company: i64) -> Self {
        use erp_fields::RecId;
        use erp_orm::Command;
        let internal = RecId::from_real(external(tx, "base", "group_user").await).unwrap();
        let finance =
            RecId::from_real(external(tx, "account", "group_account_user").await).unwrap();
        let mut identities = Vec::new();
        for (name, accounting) in [
            ("UAT expense claimant", false),
            ("UAT expense manager", false),
            ("UAT expense finance", true),
            ("UAT expense reviewer", false),
        ] {
            let partner = create(
                tx,
                "res.partner",
                RawVals::new().set_cell("name", Cell::Str(name.into())),
            )
            .await
            .int()
            .unwrap();
            let mut groups = vec![internal];
            if accounting {
                groups.push(finance);
            }
            let user = create(
                tx,
                "res.users",
                RawVals::new()
                    .set_cell("name", Cell::Str(name.into()))
                    .set_cell("login", Cell::Str(name.replace(' ', "-").into()))
                    .set_cell("company_id", Cell::Id(company))
                    .set_cell("partner_id", Cell::Id(partner))
                    .set_commands(
                        "company_ids",
                        [Command::link(RecId::from_real(company).unwrap())],
                    )
                    .set_commands("group_ids", [Command::set(groups)]),
            )
            .await
            .int()
            .unwrap();
            identities.push((user, partner));
        }
        let manager = create(
            tx,
            "hr.employee",
            RawVals::new()
                .set_cell("name", Cell::Str("Claim manager".into()))
                .set_cell("company_id", Cell::Id(company))
                .set_cell("user_id", Cell::Id(identities[1].0)),
        )
        .await;
        let employee = create(
            tx,
            "hr.employee",
            RawVals::new()
                .set_cell("name", Cell::Str("Claimant".into()))
                .set_cell("company_id", Cell::Id(company))
                .set_cell("user_id", Cell::Id(identities[0].0))
                .set_cell("parent_id", Cell::Id(manager.int().unwrap())),
        )
        .await;
        Self {
            claimant: identities[0].0,
            manager: identities[1].0,
            accountant: identities[2].0,
            reviewer: identities[3].0,
            employee: employee.int().unwrap(),
            partner: identities[0].1,
        }
    }
}

async fn approval_receipt(tx: &mut Transaction, claim: &Records) -> (i64, Records) {
    let action = claim
        .call::<_, Value>(tx, "action_approval_history", ())
        .await
        .unwrap();
    let action = erp_fields::convert::value_to_json(&action).unwrap();
    assert_eq!(action["res_model"], "approval.request.view");
    let id = action["res_id"].as_i64().unwrap();
    let receipt = tx
        .env()
        .records("approval.request.view")
        .unwrap()
        .browse([id])
        .unwrap();
    let step = receipt.value(tx, "current_step").await.unwrap();
    let digest = receipt.value(tx, "payload_sha256").await.unwrap();
    assert!(matches!(step, Value::Int(_)));
    assert!(matches!(digest, Value::Str(_)));
    (
        id,
        receipt.with_env(
            receipt
                .env()
                .with_context([("approval_step", step), ("approval_digest", digest)]),
        ),
    )
}

async fn verify_separate_roles(
    db: &TestDb,
    orm: &Orm,
    people: &ExpenseActors,
    company: i64,
    category: i64,
) {
    let actor = |id: i64| {
        orm.begin_with(
            erp_orm::UserId::new(id).unwrap(),
            Context::new().with_company_id(company),
        )
    };
    let amount = |n: i64| Cell::Decimal(Decimal::from(n));
    let date = Cell::Date(Date::from_ymd(2026, 11, 30).unwrap());
    let mut tx = actor(people.accountant).await.unwrap();
    let claimant = tx
        .env()
        .records("res.users")
        .unwrap()
        .browse([people.claimant])
        .unwrap();
    assert!(claimant.cell(&mut tx, "partner_id").await.is_err());
    let asset = external(&mut tx, "account", "account_demo_prepaid_rent").await;
    let journal = external(&mut tx, "account", "journal_demo_bank").await;
    let bank = external(&mut tx, "account", "account_demo_bank").await;
    let currency = external(&mut tx, "base", "USD").await;
    let advance = create(
        &mut tx,
        "hr.expense.advance",
        RawVals::new()
            .set_cell("employee_id", Cell::Id(people.employee))
            .set_cell("name", Cell::Str("Staff travel float".into()))
            .set_cell("date", date.clone())
            .set_cell("amount", amount(20))
            .set_cell("asset_id", Cell::Id(asset))
            .set_cell("liquidity_id", Cell::Id(bank))
            .set_cell("journal_id", Cell::Id(journal)),
    )
    .await;
    advance
        .call::<_, Value>(&mut tx, "action_issue", ())
        .await
        .unwrap();
    let advance_id = advance.int().unwrap();
    tx.commit().await.unwrap();
    drop(tx);
    let mut tx = actor(people.claimant).await.unwrap();
    let claim = create(
        &mut tx,
        "hr.expense",
        RawVals::new()
            .set_cell("name", Cell::Str("Real claimant supplies".into()))
            .set_cell("employee_id", Cell::Id(people.employee))
            .set_cell("date", date.clone())
            .set_cell("advance_id", Cell::Id(advance_id))
            .set_cell("category_id", Cell::Id(category))
            .set_cell("currency_id", Cell::Id(currency))
            .set_cell("amount_total", amount(50)),
    )
    .await;
    let id = claim.int().unwrap();
    claim
        .call::<_, ()>(&mut tx, "action_submit", ())
        .await
        .unwrap();
    assert!(
        claim
            .call::<_, ()>(&mut tx, "action_approve", ())
            .await
            .is_err()
    );
    assert_eq!(
        claim.cell(&mut tx, "approval_visible").await.unwrap(),
        Cell::Bool(true)
    );
    let (first, _) = approval_receipt(&mut tx, &claim).await;
    claim
        .call::<_, ()>(&mut tx, "action_withdraw", ())
        .await
        .unwrap();
    assert_eq!(
        claim.cell(&mut tx, "state").await.unwrap(),
        Cell::Str("draft".into())
    );
    let (withdrawn, receipt) = approval_receipt(&mut tx, &claim).await;
    assert_eq!(first, withdrawn);
    assert_eq!(
        receipt.cell(&mut tx, "state").await.unwrap(),
        Cell::Str("cancelled".into())
    );
    claim
        .call::<_, ()>(&mut tx, "action_submit", ())
        .await
        .unwrap();
    let (active, _) = approval_receipt(&mut tx, &claim).await;
    assert_ne!(active, first);
    tx.commit().await.unwrap();
    drop(tx);
    // Upgrade pending source data without a native receipt from the previous installed version.
    let mut legacy = orm.begin(SUPERUSER_ID).await.unwrap();
    legacy
        .execute("DELETE FROM ir_approval_request WHERE id=$1", &[&active])
        .await
        .unwrap();
    legacy
        .execute(
            "UPDATE hr_expense SET has_approval=false WHERE id=$1",
            &[&id],
        )
        .await
        .unwrap();
    legacy
        .execute(
            "UPDATE ir_module_module SET latest_version='1.1.0' WHERE name='hr_expense'",
            &[],
        )
        .await
        .unwrap();
    legacy.commit().await.unwrap();
    drop(legacy);
    let system = system_for_db(db);
    let module = [ModuleName::new("hr_expense").unwrap()];
    let outcome =
        Box::pin(system.button_immediate_upgrade(&system.system_env(Context::new()), &module))
            .await
            .unwrap();
    assert!(outcome.post_commit.is_clean(), "{:?}", outcome.post_commit);
    let loaded = Box::pin(system.load()).await.unwrap();
    let orm = ui_orm(db, &loaded.orm).await;
    let actor = |id: i64| {
        orm.begin_with(
            erp_orm::UserId::new(id).unwrap(),
            Context::new().with_company_id(company),
        )
    };
    let mut legacy = erp_testkit::begin_audited_fixture(&orm, SUPERUSER_ID)
        .await
        .unwrap();
    let pending=legacy.query("SELECT id FROM ir_approval_request WHERE target_model='hr.expense' AND document_id=$1 AND state='pending'", &[&id]).await.unwrap();
    assert_eq!(pending.len(), 1);
    let pending_id: i64 = pending[0].get(0);
    // HR redirects this pending request to an employee-specific reviewer. The
    // old manager loses the claim and the replacement cannot edit the expense.
    let employee = legacy
        .env()
        .records("hr.employee")
        .unwrap()
        .browse([people.employee])
        .unwrap();
    employee
        .write(
            &mut legacy,
            RawVals::new().set_cell("expense_reviewer_id", Cell::Id(people.reviewer)),
        )
        .await
        .unwrap();
    legacy.commit().await.unwrap();
    drop(legacy);
    let mut tx = actor(people.manager).await.unwrap();
    let claim = tx
        .env()
        .records("hr.expense")
        .unwrap()
        .browse([id])
        .unwrap();
    assert!(claim.cell(&mut tx, "name").await.is_err());
    assert!(
        claim
            .call::<_, ()>(&mut tx, "action_approve", ())
            .await
            .is_err()
    );
    tx.rollback().await.unwrap();
    drop(tx);
    let mut tx = actor(people.reviewer).await.unwrap();
    let claim = tx
        .env()
        .records("hr.expense")
        .unwrap()
        .browse([id])
        .unwrap();
    assert_eq!(
        claim.cell(&mut tx, "may_review").await.unwrap(),
        Cell::Bool(true)
    );
    assert_eq!(approval_receipt(&mut tx, &claim).await.0, pending_id);
    assert!(
        claim
            .write(&mut tx, RawVals::new().set_cell("amount_total", amount(1)))
            .await
            .is_err()
    );
    tx.rollback().await.unwrap();
    drop(tx);
    // Clearing the override restores the original route on the same receipt.
    let mut legacy = erp_testkit::begin_audited_fixture(&orm, SUPERUSER_ID)
        .await
        .unwrap();
    let employee = legacy
        .env()
        .records("hr.employee")
        .unwrap()
        .browse([people.employee])
        .unwrap();
    employee
        .write(
            &mut legacy,
            RawVals::new().set_cell("expense_reviewer_id", Cell::Null),
        )
        .await
        .unwrap();
    legacy.commit().await.unwrap();
    drop(legacy);
    let mut tx = actor(people.reviewer).await.unwrap();
    let stale = tx
        .env()
        .records("approval.request.view")
        .unwrap()
        .browse([pending_id])
        .unwrap();
    assert!(stale.cell(&mut tx, "name").await.is_err());
    assert!(
        stale
            .call::<_, ()>(&mut tx, "action_approve", ())
            .await
            .is_err()
    );
    tx.rollback().await.unwrap();
    drop(tx);
    let mut tx = actor(people.accountant).await.unwrap();
    let claim = tx
        .env()
        .records("hr.expense")
        .unwrap()
        .browse([id])
        .unwrap();
    assert!(
        claim
            .call::<_, Value>(&mut tx, "action_post", ())
            .await
            .is_err()
    );
    let pending = tx
        .env()
        .records("approval.request.view")
        .unwrap()
        .browse([pending_id])
        .unwrap();
    assert!(pending.cell(&mut tx, "name").await.is_err());
    assert_eq!(
        claim.cell(&mut tx, "approval_visible").await.unwrap(),
        Cell::Bool(false)
    );
    tx.rollback().await.unwrap();
    drop(tx);
    let mut tx = actor(people.manager).await.unwrap();
    let claim = tx
        .env()
        .records("hr.expense")
        .unwrap()
        .browse([id])
        .unwrap();
    let (restored, receipt) = approval_receipt(&mut tx, &claim).await;
    assert_eq!(restored, pending_id);
    receipt
        .call::<_, ()>(
            &mut tx,
            "action_deny_document",
            ("Missing the itemized receipt".to_string(),),
        )
        .await
        .unwrap();
    assert_eq!(
        claim.cell(&mut tx, "return_reason").await.unwrap(),
        Cell::Str("Missing the itemized receipt".into())
    );
    assert_eq!(
        claim.cell(&mut tx, "state").await.unwrap(),
        Cell::Str("draft".into())
    );
    tx.commit().await.unwrap();
    drop(tx);
    let mut tx = actor(people.claimant).await.unwrap();
    let claim = tx
        .env()
        .records("hr.expense")
        .unwrap()
        .browse([id])
        .unwrap();
    claim
        .call::<_, ()>(&mut tx, "action_submit", ())
        .await
        .unwrap();
    tx.commit().await.unwrap();
    drop(tx);
    let mut tx = actor(people.manager).await.unwrap();
    let claim = tx
        .env()
        .records("hr.expense")
        .unwrap()
        .browse([id])
        .unwrap();
    let (_, receipt) = approval_receipt(&mut tx, &claim).await;
    receipt
        .call::<_, ()>(&mut tx, "action_approve", ())
        .await
        .unwrap();
    assert_eq!(
        claim.cell(&mut tx, "approved_by").await.unwrap(),
        Cell::Id(people.manager)
    );
    assert!(
        claim
            .call::<_, Value>(&mut tx, "action_post", ())
            .await
            .is_err()
    );
    tx.commit().await.unwrap();
    drop(tx);
    let mut tx = actor(people.accountant).await.unwrap();
    let claim = tx
        .env()
        .records("hr.expense")
        .unwrap()
        .browse([id])
        .unwrap();
    claim
        .call::<_, Value>(&mut tx, "action_post", ())
        .await
        .unwrap();
    let item = claim.related(&mut tx, "payable_line_id").await.unwrap();
    assert_eq!(
        item.cell(&mut tx, "partner_id").await.unwrap(),
        Cell::Id(people.partner)
    );
    assert_eq!(
        claim.cell(&mut tx, "outstanding").await.unwrap(),
        amount(30)
    );
    let settlement = create(
        &mut tx,
        "hr.expense.settlement",
        RawVals::new()
            .set_cell("name", Cell::Str("Company pays employee".into()))
            .set_cell("company_id", Cell::Id(company))
            .set_cell("date", date)
            .set_cell("expense_id", Cell::Id(id))
            .set_cell("liquidity_id", Cell::Id(bank))
            .set_cell("journal_id", Cell::Id(journal))
            .set_cell("amount", amount(30)),
    )
    .await;
    settlement
        .call::<_, Value>(&mut tx, "action_post", ())
        .await
        .unwrap();
    assert_eq!(claim.cell(&mut tx, "outstanding").await.unwrap(), amount(0));
    assert!(
        tx.env()
            .records("res.users")
            .unwrap()
            .browse([people.claimant])
            .unwrap()
            .cell(&mut tx, "partner_id")
            .await
            .is_err()
    );
    tx.commit().await.unwrap();
}

#[path = "expenses/dimensional_performance.rs"]
mod dimensional_performance;
#[path = "expenses/ledger_dimension_bench.rs"]
mod ledger_dimension_bench;

#[path = "expenses/historical.rs"]
mod historical;

#[path = "expenses/reimbursement_review.rs"]
mod reimbursement_review;

#[path = "expenses/rebilling.rs"]
mod rebilling;
