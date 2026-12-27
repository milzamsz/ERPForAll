// SPDX-License-Identifier: MIT OR Apache-2.0
#![allow(
    clippy::panic,
    reason = "Integration test assertions describe invalid fixtures"
)]
//! An approved payroll posts once and is reversible through its source document.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "integration fixtures"
)]

const SEALED_TEST_KEYS: &str = "t1 BwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwc=\n";

#[path = "support/payroll_people.rs"]
mod payroll_people;
#[path = "support/payroll_vault.rs"]
mod payroll_vault;
#[path = "support/payroll_views.rs"]
mod payroll_views;

use erp_fields::{Cell, Date, Decimal, Value};
use erp_modules::{AddonIndex, InitOptions, ModuleName, ModuleSystem};
use erp_orm::{Context, RawVals, Records, SUPERUSER_ID, Transaction};
use erp_sdk::prelude::Domain;
use erp_testkit::TestDb;
use std::path::Path;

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
async fn check() {
    let db = TestDb::create().await.unwrap();
    let root = std::env::var_os("ERP_TEST_ADDONS_ROOT")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| Path::new(env!("CARGO_MANIFEST_DIR")).join("../../addons"));
    let root = root.canonicalize().unwrap();
    let addons = [
        &erp_addon_base::ADDON,
        &erp_addon_web::ADDON,
        &erp_addon_web_gantt::ADDON,
        &erp_addon_uom::ADDON,
        &erp_addon_product::ADDON,
        &erp_addon_analytic::ADDON,
        &erp_addon_account::ADDON,
        &erp_addon_mail::ADDON,
        &erp_addon_approvals::ADDON,
        &erp_addon_hr::ADDON,
        &erp_addon_hr_leave::ADDON,
        &erp_addon_hr_payroll::ADDON,
        &erp_addon_hr_payroll_account::ADDON,
        &erp_addon_l10n_id_hr_payroll_bank::ADDON,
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
    // This file is two test programs: `payroll` runs on a node without field keys (the amounts
    // are clear columns), `payroll_sealed` includes it and runs on a node with them.
    let sealed = env!("CARGO_CRATE_NAME") == "payroll_sealed";
    if sealed {
        // a fixed test key, never a deployment's
        erp_orm::field_encryption::install(
            erp_orm::field_encryption::FieldKeys::parse(SEALED_TEST_KEYS).unwrap(),
        )
        .unwrap();
    }
    let system = ModuleSystem::builder(db.pool().clone(), index)
        .native_artifact_identities(identities)
        .view_types(erp_addon_web::view_type_contributions())
        .view_types(erp_addon_web_gantt::view_type_contributions())
        .require_core_tables(erp_security::auth::core_tables())
        .require_core_tables(erp_addon_base::partner_hierarchy::core_tables())
        .require_sql_objects([&erp_addon_account::reconcile::history_guard::MANIFEST])
        .require_sql_uninstall_guards([&erp_addon_account::reconcile::history_guard::UNINSTALL])
        .code(addons)
        .build()
        .unwrap();
    let init = Box::pin(system.initialize(InitOptions::new().with_skip_auto_install(true)))
        .await
        .unwrap();
    let env = init.orm.env(SUPERUSER_ID, Context::new());
    let outcome = Box::pin(
        system
            .button_immediate_install(&env, &[ModuleName::new("l10n_id_hr_payroll_bank").unwrap()]),
    )
    .await
    .unwrap();
    assert!(outcome.post_commit.is_clean());
    let orm = Box::pin(system.load()).await.unwrap().orm;
    payroll_views::check(
        &db,
        &orm,
        &[
            "hr_payroll",
            "hr_payroll_account",
            "l10n_id_hr_payroll_bank",
        ],
    )
    .await;
    let client = db.client().await.unwrap();
    let company: i64 = client
        .query_one(
            "SELECT res_id FROM ir_model_data WHERE module='base' AND name='main_company'",
            &[],
        )
        .await
        .unwrap()
        .get(0);
    for (table, column, clear_type, seal) in [
        ("hr_payslip_line", "amount", "numeric", true),
        ("hr_employee", "wage", "numeric", true),
        ("hr_employee_version", "wage", "numeric", true),
        ("hr_employee", "bank_account_number", "varchar", true),
        ("hr_employee", "bank_name", "varchar", false),
        ("hr_payroll_bank_file", "total", "numeric", true),
    ] {
        let stored: String = client
            .query_one(
                "SELECT udt_name::text FROM information_schema.columns
             WHERE table_schema = 'public' AND table_name::text = $1 AND column_name::text = $2",
                &[&table, &column],
            )
            .await
            .unwrap()
            .get(0);
        assert_eq!(
            stored,
            if sealed && seal { "bytea" } else { clear_type },
            "{table}.{column}"
        );
    }
    let mut tx = orm
        .begin_with(SUPERUSER_ID, Context::new().with_company_id(company))
        .await
        .unwrap();
    let graph = erp_addon_base::group_graph::Graph::load(&mut tx)
        .await
        .unwrap();
    let groups = erp_addon_base::group_graph::required_groups(
        &mut tx,
        &[
            "hr.group_hr_compensation",
            "base.group_system",
            "base.group_user_regular",
            "base.default_user_group",
            "hr.group_hr_user",
            "hr.group_hr_manager",
            "hr_payroll.group_payroll_user",
            "hr_payroll_account.group_payroll_finance",
        ],
    )
    .await
    .unwrap();
    let [
        Some(compensation),
        Some(admin),
        Some(regular),
        Some(defaults),
        Some(hr_user),
        Some(hr_manager),
        Some(payroll),
        Some(finance),
    ] = groups.as_slice()
    else {
        panic!("installed compensation groups are missing");
    };
    for id in [admin, regular, defaults, hr_user, hr_manager] {
        assert!(!graph.up([*id]).contains(compensation));
    }
    for id in [payroll, finance] {
        assert!(graph.up([*id]).contains(compensation));
    }

    let structure = create(&mut tx, "hr.payroll.structure", named("Monthly", company)).await;
    let rule = create(
        &mut tx,
        "hr.salary.rule",
        named("Salary", company)
            .set_cell("structure_id", Cell::Id(structure.int().unwrap()))
            .set_cell("code", Cell::Str("BASIC".into()))
            .set_cell("kind", Cell::Str("wage".into())),
    )
    .await;
    let idr: i64 = client
        .query_one("SELECT id FROM res_currency WHERE name='IDR'", &[])
        .await
        .unwrap()
        .get(0);
    tx.env()
        .records("res.company")
        .unwrap()
        .browse([company])
        .unwrap()
        .write(
            &mut tx,
            RawVals::new().set_cell("currency_id", Cell::Id(idr)),
        )
        .await
        .unwrap();
    let employee = create(
        &mut tx,
        "hr.employee",
        named("Test employee", company)
            .set_cell("bank_account_number", Cell::Str("001234567890".into()))
            .set_cell("payroll_bank_channel", Cell::Str("bsi".into()))
            .set_cell("payroll_bank_code", Cell::Str("451".into())),
    )
    .await;
    let start = Cell::Date(Date::from_ymd(2026, 4, 1).unwrap());
    let end = Cell::Date(Date::from_ymd(2026, 4, 30).unwrap());
    for (name, first, last) in [("Contract A", 1, 15), ("Contract B", 16, 30)] {
        create(
            &mut tx,
            "hr.employee.version",
            RawVals::new()
                .set_cell("name", Cell::Str(name.into()))
                .set_cell("employee_id", Cell::Id(employee.int().unwrap()))
                .set_cell(
                    "date_start",
                    Cell::Date(Date::from_ymd(2026, 4, first).unwrap()),
                )
                .set_cell(
                    "date_end",
                    Cell::Date(Date::from_ymd(2026, 4, last).unwrap()),
                )
                .set_cell("payroll_structure_id", Cell::Id(structure.int().unwrap()))
                .set_cell("wage", Cell::Decimal(Decimal::from(1000))),
        )
        .await;
    }
    let run = create(
        &mut tx,
        "hr.payslip.run",
        named("April", company)
            .set_cell("date_from", start)
            .set_cell("date_to", end),
    )
    .await;
    let err = run
        .call::<_, Value>(&mut tx, "action_post_payroll", ())
        .await
        .unwrap_err();
    assert!(err.to_string().contains("Approve"), "{err}");
    run.call::<_, ()>(&mut tx, "action_compute", ())
        .await
        .unwrap();
    run.call::<_, ()>(&mut tx, "action_approve", ())
        .await
        .unwrap();
    let slips = run.related(&mut tx, "slip_ids").await.unwrap();
    let Value::Map(action) = employee
        .call::<_, Value>(&mut tx, "action_open_payslips", ())
        .await
        .unwrap()
    else {
        panic!("missing employee payslip action")
    };
    assert_eq!(
        action.get("domain"),
        Some(&Value::list([Value::list([
            Value::str("employee_id"),
            Value::str("="),
            Value::Int(employee.int().unwrap())
        ])]))
    );
    assert_eq!(slips.len(), 2);
    for slip in slips.iter() {
        assert_eq!(
            slip.cell(&mut tx, "net_amount").await.unwrap(),
            Cell::Decimal(Decimal::from(500))
        );
    }
    verify_frozen_bank_destinations(&mut tx, &run, &employee).await;
    let journal = create(
        &mut tx,
        "account.journal",
        named("Payroll", company)
            .set_cell("type", Cell::Str("general".into()))
            .set_cell("code", Cell::Str("PAYS".into())),
    )
    .await;
    create(
        &mut tx,
        "hr.payroll.book",
        named("Payroll", company).set_cell("journal_id", Cell::Id(journal.int().unwrap())),
    )
    .await;
    let err = run
        .call::<_, Value>(&mut tx, "action_post_payroll", ())
        .await
        .unwrap_err();
    assert!(err.to_string().contains("mapping"), "{err}");
    let mut ids = Vec::new();
    for (name, code, kind) in [
        ("Payroll expense", "610099", "expense"),
        ("Wages payable", "210099", "liability_current"),
    ] {
        ids.push(
            create(
                &mut tx,
                "account.account",
                RawVals::new()
                    .set_cell("name", Cell::Str(name.into()))
                    .set_cell("code", Cell::Str(code.into()))
                    .set_cell("account_type", Cell::Str(kind.into())),
            )
            .await
            .int()
            .unwrap(),
        );
    }
    create(
        &mut tx,
        "hr.payroll.account.map",
        RawVals::new()
            .set_cell("company_id", Cell::Id(company))
            .set_cell("rule_id", Cell::Id(rule.int().unwrap()))
            .set_cell("debit_id", Cell::Id(ids[0]))
            .set_cell("credit_id", Cell::Id(ids[1])),
    )
    .await;
    verify_batch_after_a_hard_lock(&mut tx, &run, company).await;
    // a database from before 1.1 allows one posting per batch for ever; the upgrade ends that
    tx.batch(concat!(
        "ALTER TABLE hr_payroll_posting \
         ADD CONSTRAINT hr_payroll_posting_run UNIQUE (run_id);\n",
        include_str!("../../../addons/hr_payroll_account/migrations/1.1/pre-post-again.sql")
    ))
    .await
    .unwrap();
    let first = run
        .call::<_, Value>(&mut tx, "action_post_payroll", ())
        .await
        .unwrap();
    assert_eq!(
        run.call::<_, Value>(&mut tx, "action_post_payroll", ())
            .await
            .unwrap(),
        first
    );
    assert_eq!(
        slips
            .iter()
            .next()
            .unwrap()
            .call::<_, Value>(&mut tx, "action_open_payroll_entry", ())
            .await
            .unwrap(),
        first
    );
    let post = run.related(&mut tx, "posting_ids").await.unwrap();
    let entry = post.related(&mut tx, "move_id").await.unwrap();
    assert_eq!(
        entry.cell(&mut tx, "state").await.unwrap(),
        Cell::Str("posted".into())
    );
    let lines = entry.related(&mut tx, "line_ids").await.unwrap();
    assert_eq!(lines.len(), 2);
    let reversal = run
        .call::<_, Value>(&mut tx, "action_reverse_payroll", ())
        .await
        .unwrap();
    assert_ne!(first, reversal);
    assert_eq!(
        run.call::<_, Value>(&mut tx, "action_reverse_payroll", ())
            .await
            .unwrap(),
        reversal
    );
    assert_eq!(
        post.related(&mut tx, "reversal_id")
            .await
            .unwrap()
            .cell(&mut tx, "state")
            .await
            .unwrap(),
        Cell::Str("posted".into())
    );
    verify_post_after_a_reversal(&mut tx, &run, &rule, &first).await;
    verify_rule_versions(&mut tx, company, &structure, &rule, &employee).await;
    verify_nonbank_approval(&mut tx, company, &structure, &employee).await;
    if sealed {
        // the adjustment of the vault job pays an input, posted like the salary
        let april = |day| Cell::Date(Date::from_ymd(2026, 4, day).unwrap());
        let supplement = create(
            &mut tx,
            "hr.salary.rule",
            named("Supplement", company)
                .set_cell("structure_id", Cell::Id(structure.int().unwrap()))
                .set_cell("code", Cell::Str("SUPPLEMENT".into()))
                .set_cell("kind", Cell::Str("input".into()))
                .set_cell("effective_from", april(1))
                .set_cell("effective_to", april(30)),
        )
        .await;
        create(
            &mut tx,
            "hr.payroll.account.map",
            RawVals::new()
                .set_cell("company_id", Cell::Id(company))
                .set_cell("rule_id", Cell::Id(supplement.int().unwrap()))
                .set_cell("debit_id", Cell::Id(ids[0]))
                .set_cell("credit_id", Cell::Id(ids[1])),
        )
        .await;
    }
    tx.commit().await.unwrap();
    drop(tx);
    drop(client);
    payroll_people::check(&db, &orm, idr).await;
    if sealed {
        payroll_vault::check(&db, &orm, company).await;
    }
}

/// The entry takes its date from the payroll period. A batch approved after that period was hard
/// locked posts on a later date, because nobody can give it another one.
async fn verify_batch_after_a_hard_lock(tx: &mut Transaction, run: &Records, company: i64) {
    let end = Date::from_ymd(2026, 4, 30).unwrap();
    let undone = tx
        .savepoint(async |tx| {
            tx.execute(
                "UPDATE res_company SET hard_lock_date=$2 WHERE id=$1",
                &[&company, &end],
            )
            .await?;
            tx.invalidate_all().await?;
            run.call::<_, Value>(tx, "action_post_payroll", ()).await?;
            let row = tx
                .query(
                    "SELECT m.state::text, m.date FROM hr_payroll_posting p \
                     JOIN account_move m ON m.id=p.move_id WHERE p.run_id=$1",
                    &[&run.int()?],
                )
                .await?
                .remove(0);
            assert_eq!(row.get::<_, String>(0), "posted");
            assert!(row.get::<_, Date>(1) > end);
            Err::<(), _>(erp_fields::Error::user("undo the late batch"))
        })
        .await
        .unwrap_err();
    assert!(
        undone.to_string().contains("undo the late batch"),
        "{undone}"
    );
}

/// The batch was posted on the wrong expense account and reversed. With the corrected mapping it
/// posts once more, and both postings stay in its history.
async fn verify_post_after_a_reversal(
    tx: &mut Transaction,
    run: &Records,
    rule: &Records,
    first: &Value,
) {
    assert_eq!(
        run.cell(tx, "payroll_posted").await.unwrap(),
        Cell::Bool(false)
    );
    let salaries = create(
        tx,
        "account.account",
        RawVals::new()
            .set_cell("name", Cell::Str("Salaries".into()))
            .set_cell("code", Cell::Str("620099".into()))
            .set_cell("account_type", Cell::Str("expense".into())),
    )
    .await;
    let domain = Domain::field("rule_id").unwrap().eq(rule.int().unwrap());
    let maps = tx.env().records("hr.payroll.account.map").unwrap();
    let map = maps.search(tx, &domain).await.unwrap();
    let wrong = map.cell(tx, "debit_id").await.unwrap();
    let debit = |account: Cell| RawVals::new().set_cell("debit_id", account);
    map.write(tx, debit(Cell::Id(salaries.int().unwrap())))
        .await
        .unwrap();
    let second = run
        .call::<_, Value>(tx, "action_post_payroll", ())
        .await
        .unwrap();
    assert_ne!(&second, first);
    assert_eq!(
        run.call::<_, Value>(tx, "action_post_payroll", ())
            .await
            .unwrap(),
        second
    );
    let slips = run.related(tx, "slip_ids").await.unwrap();
    assert_eq!(
        slips
            .iter()
            .next()
            .unwrap()
            .call::<_, Value>(tx, "action_open_payroll_entry", ())
            .await
            .unwrap(),
        second
    );
    let postings = run.related(tx, "posting_ids").await.unwrap();
    assert_eq!(postings.len(), 2);
    assert_eq!(
        run.cell(tx, "payroll_posted").await.unwrap(),
        Cell::Bool(true)
    );
    let mut open = Vec::new();
    for posting in postings.iter() {
        if posting.cell(tx, "reversal_id").await.unwrap() == Cell::Null {
            open.push(posting.related(tx, "move_id").await.unwrap());
        }
    }
    assert_eq!(open.len(), 1);
    assert_eq!(
        open[0].cell(tx, "state").await.unwrap(),
        Cell::Str("posted".into())
    );
    let mut booked = Vec::new();
    for line in open[0].related(tx, "line_ids").await.unwrap().iter() {
        let account = line.related(tx, "account_id").await.unwrap();
        booked.push(account.int().unwrap());
    }
    assert!(booked.contains(&salaries.int().unwrap()), "{booked:?}");
    map.write(tx, debit(wrong)).await.unwrap();
}

async fn verify_nonbank_approval(
    tx: &mut Transaction,
    company: i64,
    structure: &Records,
    employee: &Records,
) {
    let first = Cell::Date(Date::from_ymd(2026, 6, 1).unwrap());
    let last = Cell::Date(Date::from_ymd(2026, 6, 30).unwrap());
    employee
        .write(
            tx,
            RawVals::new().set_cell("payroll_bank_channel", Cell::Null),
        )
        .await
        .unwrap();
    let incomplete = create(
        tx,
        "hr.employee",
        named("Incomplete bank setup", company)
            .set_cell("payroll_bank_channel", Cell::Str("bsi".into())),
    )
    .await;
    create(
        tx,
        "hr.employee.version",
        RawVals::new()
            .set_cell("name", Cell::Str("June contract".into()))
            .set_cell("date_start", first.clone())
            .set_cell("employee_id", Cell::Id(incomplete.int().unwrap()))
            .set_cell("payroll_structure_id", Cell::Id(structure.int().unwrap()))
            .set_cell("wage", Cell::Decimal(Decimal::from(1000))),
    )
    .await;
    let run = create(
        tx,
        "hr.payslip.run",
        named("June", company)
            .set_cell("date_from", first)
            .set_cell("date_to", last),
    )
    .await;
    run.call::<_, ()>(tx, "action_compute", ()).await.unwrap();
    let model = tx.env().records("hr.payroll.bank.beneficiary").unwrap();
    let domain = Domain::field("run_id").unwrap().eq(run.int().unwrap());
    let abort = tx
        .savepoint(async |tx| {
            run.call::<_, ()>(tx, "action_approve", ()).await?;
            assert_eq!(model.search(tx, &domain).await?.len(), 1);
            Err::<(), _>(erp_fields::Error::validation("Rollback test approval"))
        })
        .await
        .unwrap_err();
    assert!(abort.to_string().contains("Rollback test approval"));
    assert_eq!(
        run.cell(tx, "state").await.unwrap(),
        Cell::Str("computed".into())
    );
    assert!(model.search(tx, &domain).await.unwrap().is_empty());
    run.call::<_, ()>(tx, "action_approve", ()).await.unwrap();
    assert_eq!(
        run.cell(tx, "state").await.unwrap(),
        Cell::Str("approved".into())
    );
    let cash = model.search(tx, &domain).await.unwrap();
    assert_eq!(cash.len(), 1);
    assert_eq!(
        cash.related(tx, "employee_id")
            .await
            .unwrap()
            .int()
            .unwrap(),
        employee.int().unwrap()
    );
    assert_eq!(
        cash.cell(tx, "channel").await.unwrap(),
        Cell::Str("none".into())
    );
}
async fn verify_frozen_bank_destinations(tx: &mut Transaction, run: &Records, employee: &Records) {
    // An HR edit between approval and even the first download must not redirect pay.
    employee
        .write(
            tx,
            RawVals::new().set_cell("bank_account_number", Cell::Str("008888888888".into())),
        )
        .await
        .unwrap();
    run.call::<_, ()>(tx, "action_approve", ()).await.unwrap();
    let export = create(
        tx,
        "hr.payroll.bank.export",
        RawVals::new()
            .set_cell("run_id", Cell::Id(run.int().unwrap()))
            .set_cell("channel", Cell::Str("bsi".into()))
            .set_cell("file_id", Cell::Str("QATEST".into()))
            .set_cell("debit_account", Cell::Str("1234567890".into()))
            .set_cell(
                "payment_date",
                Cell::Date(Date::from_ymd(2026, 4, 30).unwrap()),
            ),
    )
    .await;
    export
        .call::<_, Value>(tx, "action_generate", ())
        .await
        .unwrap();
    assert_eq!(export.cell(tx, "recipients").await.unwrap(), Cell::Int(1));
    assert_eq!(
        export.cell(tx, "total").await.unwrap(),
        Cell::Decimal(Decimal::from(1000))
    );
    let Cell::Bytes(content) = export.cell(tx, "content").await.unwrap() else {
        panic!("missing bank file");
    };
    assert!(
        content.starts_with(
            b"H|QATEST|20260430|1234567890|1|IDR|1000\r\nD|001234567890|IDR|1000|PAY-"
        )
    );
    employee
        .write(
            tx,
            RawVals::new()
                .set_cell("bank_account_number", Cell::Str("009999999999".into()))
                .set_cell("legal_name", Cell::Str("Updated employee".into()))
                .set_cell("payroll_bank_channel", Cell::Str("mandiri".into()))
                .set_cell("payroll_bank_code", Cell::Str("008".into())),
        )
        .await
        .unwrap();
    let refused = tx
        .savepoint(async |tx| export.call::<_, Value>(tx, "action_generate", ()).await)
        .await
        .unwrap_err()
        .to_string();
    assert!(
        refused.contains("already prepared") && refused.contains("payments: 1, total IDR 1000,"),
        "{refused}"
    );
    let again = async |tx: &mut Transaction| {
        let vals = RawVals::new().set_cell("again", Cell::Bool(true));
        export.write(tx, vals).await.unwrap();
        export
            .call::<_, Value>(tx, "action_generate", ())
            .await
            .unwrap();
        run.related(tx, "bank_file_ids").await.unwrap()
    };
    let files = again(tx).await;
    assert_eq!(files.len(), 2);
    for file in files.iter() {
        assert_eq!(file.cell(tx, "recipients").await.unwrap(), Cell::Int(1));
        assert_eq!(
            file.cell(tx, "total").await.unwrap(),
            Cell::Decimal(Decimal::from(1000))
        );
    }
    assert_eq!(
        export.cell(tx, "content").await.unwrap(),
        Cell::Bytes(content.clone())
    );
    let frozen = tx
        .env()
        .records("hr.payroll.bank.beneficiary")
        .unwrap()
        .search(tx, &Domain::field("run_id").unwrap().eq(run.int().unwrap()))
        .await
        .unwrap();
    assert_eq!(frozen.len(), 1);
    assert!(
        tx.savepoint(async |tx| frozen
            .write(
                tx,
                RawVals::new().set_cell("account_number", Cell::Str("008888888888".into()))
            )
            .await)
            .await
            .unwrap_err()
            .to_string()
            .contains("immutable")
    );
    assert!(
        tx.savepoint(async |tx| frozen.unlink(tx).await)
            .await
            .unwrap_err()
            .to_string()
            .contains("immutable")
    );
    let verified = RawVals::new()
        .set_cell("confirm_missing", Cell::Bool(true))
        .set_cell("beneficiary_employee_id", Cell::Id(employee.int().unwrap()))
        .set_cell("beneficiary_channel", Cell::Str("bsi".into()))
        .set_cell("beneficiary_bank", Cell::Str("451".into()))
        .set_cell(
            "beneficiary_name",
            Cell::Str("Legacy verified account".into()),
        )
        .set_cell("beneficiary_account", Cell::Str("009876543210".into()));
    export.write(tx, verified).await.unwrap();
    assert!(
        tx.savepoint(async |tx| export
            .call::<_, Value>(tx, "action_confirm_beneficiary", ())
            .await)
            .await
            .unwrap_err()
            .to_string()
            .contains("already frozen")
    );
    // A batch approved before this addon was installed has no beneficiary rows.
    tx.execute(
        "DELETE FROM hr_payroll_bank_beneficiary WHERE run_id = $1",
        &[&run.int().unwrap()],
    )
    .await
    .unwrap();
    run.call::<_, ()>(tx, "action_approve", ()).await.unwrap();
    assert!(
        tx.savepoint(async |tx| export.call::<_, Value>(tx, "action_generate", ()).await)
            .await
            .unwrap_err()
            .to_string()
            .contains("Confirm the missing beneficiary")
    );
    for _ in 0..2 {
        export
            .call::<_, Value>(tx, "action_confirm_beneficiary", ())
            .await
            .unwrap();
    }
    again(tx).await;
    let Cell::Bytes(legacy) = export.cell(tx, "content").await.unwrap() else {
        panic!("missing explicitly confirmed legacy payment")
    };
    let legacy = std::str::from_utf8(&legacy).unwrap();
    assert!(legacy.contains("D|009876543210|IDR|1000|PAY-"));
    assert!(legacy.contains("|Legacy verified account\r\n"));
    let company = run.related(tx, "company_id").await.unwrap();
    let currency = company
        .related(tx, "currency_id")
        .await
        .unwrap()
        .int()
        .unwrap();
    let other = create(
        tx,
        "res.company",
        RawVals::new()
            .set_cell("name", Cell::Str("Foreign bank company".into()))
            .set_cell("currency_id", Cell::Id(currency)),
    )
    .await;
    let outsider = create(
        tx,
        "hr.employee",
        named("Foreign employee", other.int().unwrap()),
    )
    .await;
    export
        .write(
            tx,
            RawVals::new().set_cell("beneficiary_employee_id", Cell::Id(outsider.int().unwrap())),
        )
        .await
        .unwrap();
    let err = tx
        .savepoint(async |tx| {
            export
                .call::<_, Value>(tx, "action_confirm_beneficiary", ())
                .await
        })
        .await
        .unwrap_err();
    assert!(
        err.to_string().contains("in this approved payroll batch"),
        "{err}"
    );
}

async fn verify_rule_versions(
    tx: &mut Transaction,
    company: i64,
    structure: &Records,
    original: &Records,
    employee: &Records,
) {
    let may = Cell::Date(Date::from_ymd(2026, 5, 1).unwrap());
    original
        .write(
            tx,
            RawVals::new().set_cell(
                "effective_to",
                Cell::Date(Date::from_ymd(2026, 4, 30).unwrap()),
            ),
        )
        .await
        .unwrap();
    let category = create(
        tx,
        "hr.salary.rule.category",
        named("Earnings", company).set_cell("code", Cell::Str("EARN".into())),
    )
    .await;
    let rule = |code: &str, seq: i32, kind: &str| {
        named(code, company)
            .set_cell("structure_id", Cell::Id(structure.int().unwrap()))
            .set_cell("code", Cell::Str(code.into()))
            .set_cell("effective_from", may.clone())
            .set_cell("sequence", Cell::Int(seq))
            .set_cell("kind", Cell::Str(kind.into()))
    };
    create(
        tx,
        "hr.salary.rule",
        rule("BASIC", 10, "wage").set_cell("category_id", Cell::Id(category.int().unwrap())),
    )
    .await;
    create(
        tx,
        "hr.salary.rule",
        rule("BONUS", 20, "percentage")
            .set_cell("rate", Cell::Decimal(Decimal::from(10)))
            .set_cell("base_code", Cell::Str("BASIC".into()))
            .set_cell("category_id", Cell::Id(category.int().unwrap())),
    )
    .await;
    create(
        tx,
        "ir.dated.parameter",
        RawVals::new()
            .set_cell("key", Cell::Str("payroll.fee".into()))
            .set_cell("company_id", Cell::Id(company))
            .set_cell("date_from", may.clone())
            .set_cell("value_kind", Cell::Str("decimal".into()))
            .set_cell("value", Cell::Str("0.05".into())),
    )
    .await;
    let fee = create(
        tx,
        "hr.salary.rule",
        rule("FEE", 30, "luau")
            .set_cell("requires_codes", Cell::Str("BASIC,MISSING".into()))
            .set_cell("parameter_keys", Cell::Str("payroll.fee".into()))
            .set_cell(
                "formula",
                Cell::Str("return money.mul(categories.EARN, parameters['payroll.fee'])".into()),
            ),
    )
    .await;
    create(
        tx,
        "hr.employee.version",
        RawVals::new()
            .set_cell("name", Cell::Str("May contract".into()))
            .set_cell("date_start", may.clone())
            .set_cell("employee_id", Cell::Id(employee.int().unwrap()))
            .set_cell("wage", Cell::Decimal(Decimal::from(1000)))
            .set_cell("payroll_structure_id", Cell::Id(structure.int().unwrap())),
    )
    .await;
    let run = create(
        tx,
        "hr.payslip.run",
        named("May", company)
            .set_cell("date_from", may)
            .set_cell("date_to", Cell::Date(Date::from_ymd(2026, 5, 31).unwrap())),
    )
    .await;
    let error = run
        .call::<_, ()>(tx, "action_compute", ())
        .await
        .unwrap_err();
    assert!(error.to_string().contains("MISSING"), "{error}");
    fee.write(
        tx,
        RawVals::new().set_cell("requires_codes", Cell::Str("BASIC,BONUS".into())),
    )
    .await
    .unwrap();
    run.call::<_, ()>(tx, "action_compute", ()).await.unwrap();
    let slip = run.related(tx, "slip_ids").await.unwrap();
    assert_eq!(
        slip.cell(tx, "net_amount").await.unwrap(),
        Cell::Decimal(Decimal::from(1155))
    );
    let preview = create(
        tx,
        "hr.payroll.formula.preview",
        RawVals::new()
            .set_cell("rule_id", Cell::Id(fee.int().unwrap()))
            .set_cell(
                "sample",
                Cell::Str(
                    r#"{"categories":{"EARN":"1100"},"parameters":{"payroll.fee":"0.05"}}"#.into(),
                ),
            ),
    )
    .await;
    let Value::Map(answer) = preview
        .call::<_, Value>(tx, "action_simulate", ())
        .await
        .unwrap()
    else {
        panic!("expected preview notification")
    };
    let Some(Value::Map(params)) = answer.get("params") else {
        panic!("expected preview result")
    };
    let Some(Value::Str(total)) = params.get("message") else {
        panic!("expected preview amount")
    };
    assert_eq!(Decimal::from_str_exact(total).unwrap(), Decimal::from(55));
}
#[test]
#[allow(clippy::panic, reason = "test failure details")]
fn approved_payroll_posts_reverses_and_drills_through() {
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
