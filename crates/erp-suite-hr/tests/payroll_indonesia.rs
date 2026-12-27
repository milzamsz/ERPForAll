// SPDX-License-Identifier: MIT OR Apache-2.0
//! Indonesian localization installed through the native module registry on PostgreSQL.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "integration fixtures assert typed runtime values and include the model or module on failure"
)]

#[path = "support/payroll_views.rs"]
mod payroll_views;

#[path = "payroll_indonesia/review_access.rs"]
mod review_access;

#[path = "payroll_indonesia/scenarios.rs"]
mod scenarios;

use erp_fields::{Cell, Date, Decimal, RecId, Value};
use erp_modules::{AddonIndex, InitOptions, ModuleName, ModuleSystem};
use erp_orm::{Command, Context, RawVals, Records, SUPERUSER_ID, Transaction};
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
async fn installed_company(with_history: bool) -> (TestDb, erp_orm::Orm, Transaction, i64) {
    let db = TestDb::create().await.unwrap();
    let root = std::env::var_os("ERP_TEST_ADDONS_ROOT")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| Path::new(env!("CARGO_MANIFEST_DIR")).join("../../addons"))
        .canonicalize()
        .unwrap();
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
        &erp_addon_hr_payroll_history::ADDON,
        &erp_addon_l10n_id_hr_payroll::ADDON,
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
    let mut orm = init.orm;
    let mut modules = vec!["hr_payroll", "l10n_id_hr_payroll"];
    if with_history {
        modules.push("hr_payroll_history");
    }
    for module in &modules {
        let env = orm.env(SUPERUSER_ID, Context::new());
        let installed =
            Box::pin(system.button_immediate_install(&env, &[ModuleName::new(*module).unwrap()]))
                .await
                .unwrap_or_else(|e| panic!("Install {module}: {e}"));
        assert!(installed.post_commit.is_clean());
        orm = Box::pin(system.load()).await.unwrap().orm;
    }
    payroll_views::check(&db, &orm, &modules[1..]).await;
    let registry = orm.registry().clone();
    let store = std::sync::Arc::new(erp_sdk::blob::AttachmentRuntime::single(
        "main",
        std::sync::Arc::new(erp_sdk::blob::MemoryStore::new()),
        erp_sdk::blob::AttachmentLimits::default(),
    ));
    let builder = || {
        orm.rebuild(registry.clone())
            .generation_attachment(erp_orm::GenerationAttachment::new(
                registry.clone(),
                store.clone(),
            ))
    };
    let upload_orm = builder().build().unwrap();
    let uploader = std::sync::Arc::new(erp_addon_base::attachments::Uploader::new(&upload_orm));
    let orm = builder()
        .generation_attachment(erp_orm::GenerationAttachment::new(registry, uploader))
        .build()
        .unwrap();
    // Stage once before opening the long-lived test transaction so that it can see the store.
    erp_addon_base::attachments::Uploader::new(&orm)
        .stage(
            &orm.env(SUPERUSER_ID, Context::new()),
            &mut std::io::Cursor::new(b"fixture"),
            erp_addon_base::attachments::StageRequest::named("fixture.txt"),
        )
        .await
        .unwrap();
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
        &orm,
        erp_orm::BeginOptions::new(SUPERUSER_ID).context(Context::new().with_company_id(company)),
    )
    .await
    .unwrap();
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
    (db, orm, tx, company)
}
fn decision(slip: i64, reference: &str, withheld: i64) -> RawVals {
    RawVals::new()
        .set_cell("slip_id", Cell::Id(slip))
        .set_cell("approval_reference", Cell::Str(reference.into()))
        .set_cell("taxable_gross", Cell::Decimal(Decimal::from(10_000_000)))
        .set_cell("tax_withheld", Cell::Decimal(Decimal::from(withheld)))
        .set_cell("pension_deduction", Cell::Decimal(Decimal::ZERO))
        .set_cell("religious_deduction", Cell::Decimal(Decimal::ZERO))
}

async fn check() {
    let (db, orm, mut tx, company) = installed_company(true).await;

    let client = db.client().await.unwrap();
    let structure = create(&mut tx, "hr.payroll.structure", named("Indonesia", company)).await;
    for _ in 0..2 {
        assert!(
            structure
                .call::<_, bool>(&mut tx, "action_install_indonesia_rules", ())
                .await
                .unwrap()
        );
    }
    let employee = create(&mut tx, "hr.employee", named("Synthetic employee", company))
        .await
        .int()
        .unwrap();
    let day = |m, d| Cell::Date(Date::from_ymd(2026, m, d).unwrap());
    let contract = create(
        &mut tx,
        "hr.employee.version",
        RawVals::new()
            .set_cell("name", Cell::Str("Synthetic".into()))
            .set_cell("employee_id", Cell::Id(employee))
            .set_cell("date_start", day(1, 1))
            .set_cell("id_service_start", day(1, 1))
            .set_cell("payroll_structure_id", Cell::Id(structure.int().unwrap()))
            .set_cell("id_tax_recipient", Cell::Str("employee".into()))
            .set_cell("id_ptkp", Cell::Str("K/0".into()))
            .set_cell("id_payroll_tin", Cell::Str("0000000000000001".into()))
            .set_cell("id_jkk_risk", Cell::Str("none".into()))
            .set_cell("wage", Cell::Decimal(Decimal::from(10_000_000))),
    )
    .await;
    let reference = create(
        &mut tx,
        "hr.payroll.history.reference",
        named("Source employee", company)
            .set_cell("kind", Cell::Str("employee".into()))
            .set_cell("source_key", Cell::Str("employee-1".into()))
            .set_cell("source_system", Cell::Str("synthetic".into()))
            .set_cell("evidence", Cell::Str("{}".into())),
    )
    .await
    .int()
    .unwrap();
    // Ten approved frozen monthly statements plus one live November statement enter December.
    // The bonus of June, 1,000,000 with 20,000 withheld, is imported after December was computed.
    let mut example_archive = None;
    let source_slip = |month: u32, key: &str, gross: i64, withheld: i64| {
        named("Source slip", company)
            .set_cell("source_employee_id", Cell::Id(reference))
            .set_cell("source_system", Cell::Str("synthetic".into()))
            .set_cell("source_key", Cell::Str(key.into()))
            .set_cell("state", Cell::Str("done".into()))
            .set_cell("employee_id", Cell::Id(employee))
            .set_cell("evidence", Cell::Str("{}".into()))
            .set_cell("date_from", day(month, 1))
            .set_cell("date_to", day(month, 28))
            .set_cell("tax_totals_verified", Cell::Bool(month != 1))
            .set_cell("taxable_gross", Cell::Decimal(Decimal::from(gross)))
            .set_cell("tax_withheld", Cell::Decimal(Decimal::from(withheld)))
    };
    for month in 1..=10 {
        let (gross, withheld) = if month == 6 {
            (9_000_000, 180_000)
        } else {
            (10_000_000, 200_000)
        };
        let frozen = create(
            &mut tx,
            "hr.payroll.history.slip",
            source_slip(month, &month.to_string(), gross, withheld),
        )
        .await;
        if month == 1 {
            example_archive = Some(frozen.int().unwrap());
        }
    }
    let mut downloads = Vec::new();
    let mut accepted = None;
    let archive = example_archive.unwrap();
    let review = tx.env().records("hr.payroll.history.tax.review").unwrap();
    for (month, last, expected) in [(11, 30, 200_000), (12, 31, 575_000)] {
        let batch = create(
            &mut tx,
            "hr.payslip.run",
            named("Test payroll", company)
                .set_cell("date_from", day(month, 1))
                .set_cell("date_to", day(month, last)),
        )
        .await;
        if month == 12 {
            let e = tx
                .savepoint(async |tx| batch.call::<_, ()>(tx, "action_compute", ()).await)
                .await
                .unwrap_err();
            assert!(
                e.to_string()
                    .contains("outstanding payroll history tax bases"),
                "{e}"
            );
            let mut incomplete = decision(archive, "REF-A", -200_000);
            incomplete.remove("tax_withheld");
            let e = tx
                .savepoint(async |tx| review.create(tx, vec![incomplete]).await)
                .await
                .unwrap_err();
            assert!(e.to_string().contains("tax_withheld"), "{e}");
            let first = review
                .create(&mut tx, vec![decision(archive, "REF-A", -200_000)])
                .await
                .unwrap();
            let e = tx
                .savepoint(async |tx| {
                    review
                        .create(tx, vec![decision(archive, "REF-A", -200_000)])
                        .await
                })
                .await
                .unwrap_err();
            assert!(e.to_string().contains("most recent"), "{e}");
            batch
                .call::<_, ()>(&mut tx, "action_compute", ())
                .await
                .unwrap();
            let slip = batch.related(&mut tx, "slip_ids").await.unwrap();
            assert_eq!(
                slip.cell(&mut tx, "net_amount").await.unwrap(),
                Cell::Decimal(Decimal::from(9_052_500))
            );
            create(
                &mut tx,
                "hr.payroll.history.slip",
                source_slip(6, "6-bonus", 1_000_000, 20_000),
            )
            .await;
            let e = tx
                .savepoint(async |tx| batch.call::<_, ()>(tx, "action_approve", ()).await)
                .await
                .unwrap_err();
            assert!(e.to_string().contains("since computation"), "{e}");
            for step in ["action_reset", "action_compute"] {
                batch.call::<_, ()>(&mut tx, step, ()).await.unwrap();
            }
            let slip = batch.related(&mut tx, "slip_ids").await.unwrap();
            assert_eq!(
                slip.cell(&mut tx, "net_amount").await.unwrap(),
                Cell::Decimal(Decimal::from(9_025_000))
            );
            let second = review
                .create(
                    &mut tx,
                    vec![
                        decision(archive, "REF-B", 200_000)
                            .set_cell("supersedes_id", Cell::Id(first.int().unwrap())),
                    ],
                )
                .await
                .unwrap();
            accepted = Some(second.int().unwrap());
            let e = tx
                .savepoint(async |tx| batch.call::<_, ()>(tx, "action_approve", ()).await)
                .await
                .unwrap_err();
            assert!(e.to_string().contains("since computation"), "{e}");
            batch
                .call::<_, ()>(&mut tx, "action_reset", ())
                .await
                .unwrap();
        }
        batch
            .call::<_, ()>(&mut tx, "action_compute", ())
            .await
            .unwrap();
        batch
            .call::<_, ()>(&mut tx, "action_approve", ())
            .await
            .unwrap();
        let slip = batch.related(&mut tx, "slip_ids").await.unwrap();
        assert_eq!(
            slip.cell(&mut tx, "net_amount").await.unwrap(),
            Cell::Decimal(Decimal::from(10_000_000 - expected))
        );
        let lines = slip
            .related(&mut tx, "line_ids")
            .await
            .unwrap()
            .read(&mut tx, &["code", "calculation"])
            .await
            .unwrap();
        let row = lines
            .iter()
            .find(|r| r.get("code") == Some(&Value::str("ID_PPH21")))
            .unwrap();
        let Some(Value::Str(calc)) = row.get("calculation") else {
            panic!("Missing statutory audit")
        };
        let calc: serde_json::Value = serde_json::from_str(calc).unwrap();
        if month == 11 {
            assert_eq!(calc["localized"]["ter_annex"], "A");
            assert_eq!(calc["localized"]["rate_bps"], 200);
        } else {
            assert_eq!(calc["localized"]["already_withheld"], 2_200_000);
            assert_eq!(calc["localized"]["annual_due"], 2_775_000);
        }
        let wiz = batch
            .call::<_, Value>(&mut tx, "action_id_declaration", ())
            .await
            .unwrap();
        assert_eq!(
            wiz.dict().unwrap().get("res_model").unwrap(),
            Value::str("hr.payroll.id.export")
        );
        let channel = if month == 11 { "bpmp" } else { "bpa1" };
        let form = RawVals::new()
            .set_cell("run_id", Cell::Id(batch.int().unwrap()))
            .set_cell("channel", Cell::Str(channel.into()))
            .set_cell("reporting_date", day(month, last));
        let exp = create(&mut tx, "hr.payroll.id.export", form).await;
        let missing = exp
            .call::<_, Value>(&mut tx, "action_download", ())
            .await
            .unwrap_err();
        assert!(missing.to_string().contains("missing"), "{missing}");
        let supplement = serde_json::json!({ employee.to_string(): {
            "Position": "Staff & analyst", "SalaryPensionJhtTht": 120_000_000,
            "OtherBenefit": 0, "IncomeTaxBenefit": 0, "Honorarium": 0, "InsurancePaidByEmployer": 0,
            "Natura": 0, "TantiemBonusThr": 0, "PensionContributionJhtThtFee": 0, "Zakat": 0
        }});
        exp.write(
            &mut tx,
            RawVals::new()
                .set_cell("supplements", Cell::Str(supplement.to_string().into()))
                .set_cell("business_id", Cell::Str("0000000000000001000000".into()))
                .set_cell("taxpayer_id", Cell::Str("0000000000000001".into())),
        )
        .await
        .unwrap();
        let action = exp
            .call::<_, Value>(&mut tx, "action_download", ())
            .await
            .unwrap();
        let url = action.dict().unwrap().get("url").unwrap();
        let Value::Str(url) = url else {
            panic!("attachment URL")
        };
        let file: i64 = url
            .strip_prefix("/erp/content/")
            .unwrap()
            .split('?')
            .next()
            .unwrap()
            .parse()
            .unwrap();
        let bytes = erp_sdk::attachments::read(&mut tx, file, 64 * 1024)
            .await
            .unwrap();
        let xml = std::str::from_utf8(&bytes).unwrap();
        assert!(xml.contains("Staff &amp; analyst"), "{xml}");
        if month == 11 {
            assert!(
                xml.contains("<Gross>10000000</Gross>") && xml.contains("<Rate>2</Rate>"),
                "{xml}"
            );
        } else {
            assert!(
                xml.contains("<SalaryPensionJhtTht>120000000</SalaryPensionJhtTht>"),
                "{xml}"
            );
        }
        if month == 12 {
            let correction = decision(archive, "REF-C", -100_000)
                .set_cell("supersedes_id", Cell::Id(accepted.unwrap()))
                .set_cell("taxable_gross", Cell::Decimal(Decimal::from(5_000_000)));
            let corrected = review.create(&mut tx, vec![correction]).await.unwrap();
            assert_eq!(
                corrected.cell(&mut tx, "create_uid").await.unwrap(),
                Cell::Id(SUPERUSER_ID.get())
            );
            assert!(
                tx.savepoint(async |tx| corrected.unlink(tx).await)
                    .await
                    .is_err()
            );
            let again = exp
                .call::<_, Value>(&mut tx, "action_download", ())
                .await
                .unwrap();
            let Value::Str(url) = again.dict().unwrap().get("url").unwrap() else {
                panic!("Expected declaration link")
            };
            let fid: i64 = url
                .strip_prefix("/erp/content/")
                .unwrap()
                .split('?')
                .next()
                .unwrap()
                .parse()
                .unwrap();
            assert_eq!(
                bytes,
                erp_sdk::attachments::read(&mut tx, fid, 64 * 1024)
                    .await
                    .unwrap()
            );
            let source = tx
                .env()
                .records("hr.payroll.history.slip")
                .unwrap()
                .browse([archive])
                .unwrap();
            assert_eq!(
                source.cell(&mut tx, "tax_totals_verified").await.unwrap(),
                Cell::Bool(false)
            );
            assert_eq!(
                source.cell(&mut tx, "tax_withheld").await.unwrap(),
                Cell::Decimal(Decimal::from(200_000))
            );
        }
        downloads.push(file);
    }
    assert_eq!(
        contract.cell(&mut tx, "id_tax_recipient").await.unwrap(),
        Cell::Str("employee".into())
    );
    // Use a separate structure so the employer and employee portions are independently visible.
    let insurance = create(&mut tx, "hr.payroll.structure", named("Insurance", company)).await;
    insurance
        .call::<_, bool>(&mut tx, "action_install_indonesia_rules", ())
        .await
        .unwrap();
    let member = create(
        &mut tx,
        "hr.employee",
        named("Synthetic covered member", company),
    )
    .await
    .int()
    .unwrap();
    create(
        &mut tx,
        "hr.employee.version",
        RawVals::new()
            .set_cell("name", Cell::Str("Covered contract".into()))
            .set_cell("employee_id", Cell::Id(member))
            .set_cell("date_start", day(3, 1))
            .set_cell("payroll_structure_id", Cell::Id(insurance.int().unwrap()))
            .set_cell("id_tax_recipient", Cell::Str("employee".into()))
            .set_cell("id_ptkp", Cell::Str("K/3".into()))
            .set_cell("id_jkn", Cell::Bool(true))
            .set_cell("id_jp", Cell::Bool(true))
            .set_cell("id_jht", Cell::Bool(true))
            .set_cell("id_jkm", Cell::Bool(true))
            .set_cell("id_jkk_risk", Cell::Str("very_low".into()))
            .set_cell("id_minimum_wage", Cell::Decimal(Decimal::from(5_000_000)))
            .set_cell("id_payroll_kpj", Cell::Str("00000123456".into()))
            .set_cell("id_payroll_jkn_number", Cell::Str("0000001234567".into()))
            .set_cell("wage", Cell::Decimal(Decimal::from(20_000_000))),
    )
    .await;
    let batch = create(
        &mut tx,
        "hr.payslip.run",
        named("Insurance March", company)
            .set_cell("date_from", day(3, 1))
            .set_cell("date_to", day(3, 31))
            .set_cell("structure_id", Cell::Id(insurance.int().unwrap())),
    )
    .await;
    batch
        .call::<_, ()>(&mut tx, "action_compute", ())
        .await
        .unwrap();
    batch
        .call::<_, ()>(&mut tx, "action_approve", ())
        .await
        .unwrap();
    let slips = batch.related(&mut tx, "slip_ids").await.unwrap();
    let lines = slips.related(&mut tx, "line_ids").await.unwrap();
    let mut cover = lines
        .read(&mut tx, &["sequence", "code", "amount", "calculation"])
        .await
        .unwrap();
    // Direct scalar callers lack the prepared snapshot. Reconcile every audited value and
    // signed result with what the normal prepared workflow stored, in the same rule order.
    cover.sort_by_key(|r| match r.get("sequence") {
        Some(Value::Int(n)) => *n,
        _ => panic!("missing sequence"),
    });
    let Cell::Id(contract_id) = slips.cell(&mut tx, "contract_id").await.unwrap() else {
        panic!("missing contract")
    };
    let mut ordinary = erp_sdk::ValueMap::from_iter([
        ("employee_id".into(), Value::Int(member)),
        ("contract_id".into(), Value::Int(contract_id)),
        ("date_from".into(), Value::str("2026-03-01")),
        ("date_to".into(), Value::str("2026-03-31")),
        ("wage".into(), Value::str("20000000")),
        ("monthly_wage".into(), Value::str("20000000")),
        ("inputs".into(), Value::Map(Default::default())),
    ]);
    let mut prior_results = erp_sdk::ValueMap::new();
    for row in &cover {
        let Some(Value::Str(code)) = row.get("code") else {
            panic!("missing code")
        };
        ordinary.insert(
            "results".into(),
            Value::Map(std::sync::Arc::new(prior_results.clone())),
        );
        let result: Value = batch
            .call(
                &mut tx,
                "_compute_payroll_rule",
                (
                    code.to_string(),
                    Value::list([Value::Map(std::sync::Arc::new(ordinary.clone()))]),
                ),
            )
            .await
            .unwrap();
        let Value::List(result) = result else {
            panic!("missing result")
        };
        let Value::Map(out) = &result[0] else {
            panic!("no localized output")
        };
        let Some(Value::Str(n)) = out.get("amount") else {
            panic!("missing amount")
        };
        assert_eq!(
            Value::Decimal(Decimal::from_str_exact(n).unwrap()),
            *row.get("amount").unwrap()
        );
        let Some(Value::Map(audit)) = out.get("audit") else {
            panic!("missing audit")
        };
        let expected = serde_json::Value::Object(
            audit
                .iter()
                .map(|(key, value)| {
                    let v = match value {
                        Value::Str(s) => serde_json::json!(s.as_ref()),
                        Value::Int(n) => serde_json::json!(n),
                        Value::Bool(b) => serde_json::json!(b),
                        _ => panic!("unexpected audit type"),
                    };
                    (key.clone(), v)
                })
                .collect(),
        );
        let Some(Value::Str(detail)) = row.get("calculation") else {
            panic!("missing calculation")
        };
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(detail).unwrap()["localized"],
            expected,
            "{code}"
        );
        prior_results.insert(code.to_string(), Value::str(n.as_ref()));
    }
    for (code, expected, rate, ceiling) in [
        ("ID_JKN_EE", -120_000, 100, 12_000_000),
        ("ID_JKN_ER", 480_000, 400, 12_000_000),
        ("ID_JP_EE", -110_863, 100, 11_086_300),
        ("ID_JP_ER", 221_726, 200, 11_086_300),
    ] {
        let row = cover
            .iter()
            .find(|r| r.get("code") == Some(&Value::str(code)))
            .unwrap();
        let Value::Str(calculation) = row.get("calculation").unwrap() else {
            panic!("missing frozen payroll calculation")
        };
        let calc: serde_json::Value = serde_json::from_str(calculation).unwrap();
        assert_eq!(calc["localized"]["rate_bps"], rate);
        assert_eq!(calc["localized"]["ceiling"], ceiling);
        assert_eq!(calc["localized"]["schedule_revision"], "ID-2026.12.1");
        let amount = row.get("amount").unwrap();
        assert_eq!(amount, &Value::Decimal(Decimal::from(expected)), "{code}");
    }
    for (channel, number) in [("sipp", "00000123456"), ("edabu", "0000001234567")] {
        let exp = create(
            &mut tx,
            "hr.payroll.id.export",
            RawVals::new()
                .set_cell("run_id", Cell::Id(batch.int().unwrap()))
                .set_cell("channel", Cell::Str(channel.into()))
                .set_cell("reporting_date", day(3, 31))
                .set_cell("bpjs_employer", Cell::Str("TEST001".into())),
        )
        .await;
        let action = exp
            .call::<_, Value>(&mut tx, "action_download", ())
            .await
            .unwrap();
        let Value::Str(url) = action.dict().unwrap().get("url").unwrap() else {
            panic!("Expected a file URL")
        };
        let file = url
            .strip_prefix("/erp/content/")
            .unwrap()
            .split('?')
            .next()
            .unwrap()
            .parse::<i64>()
            .unwrap();
        let bytes = erp_sdk::attachments::read(&mut tx, file, 64 * 1024)
            .await
            .unwrap();
        assert!(
            std::str::from_utf8(&bytes)
                .unwrap()
                .contains(&format!("\"{number}\",2026-03,20000000"))
        );
        downloads.push(file);
    }
    let get_group = |module: &str, name: &str| {
        format!("SELECT res_id FROM ir_model_data WHERE module='{module}' AND name='{name}'")
    };
    let mut users = Vec::new();
    for (login, module, group) in [
        ("Synthetic administrator", "base", "group_system"),
        (
            "Synthetic payroll officer",
            "hr_payroll",
            "group_payroll_user",
        ),
    ] {
        let group: i64 = client
            .query_one(&get_group(module, group), &[])
            .await
            .unwrap()
            .get(0);
        users.push(
            named(login, company)
                .set_cell("login", Cell::Str(login.replace(' ', "_").into()))
                .set_commands(
                    "company_ids",
                    [Command::Set(vec![RecId::from_real(company).unwrap()])],
                )
                .set_commands(
                    "group_ids",
                    [Command::Set(vec![RecId::from_real(group).unwrap()])],
                ),
        );
    }
    let users = tx
        .env()
        .records("res.users")
        .unwrap()
        .create(&mut tx, users)
        .await
        .unwrap();
    let officer = users.ids()[1];
    tx.commit().await.unwrap();
    let mut check_archive = orm
        .begin_with(SUPERUSER_ID, Context::new().with_company_id(company))
        .await
        .unwrap();
    let file = check_archive
        .env()
        .records("hr.payroll.history.slip")
        .unwrap()
        .browse([example_archive.unwrap()])
        .unwrap();
    let error = file
        .write(
            &mut check_archive,
            RawVals::new().set_cell("taxable_gross", Cell::Decimal(Decimal::ONE)),
        )
        .await
        .unwrap_err();
    assert!(
        error.to_string().to_lowercase().contains("immutable"),
        "{error}"
    );
    check_archive.rollback().await.unwrap();
    let mut restricted = orm
        .begin_with(
            erp_sdk::UserId::new(officer).unwrap(),
            Context::new().with_company_id(company),
        )
        .await
        .unwrap();
    let decisions = restricted
        .env()
        .records("hr.payroll.history.tax.review")
        .unwrap();
    assert!(
        decisions
            .create(&mut restricted, vec![decision(archive, "UNAUTHORIZED", 1)])
            .await
            .is_err()
    );
    for file in downloads {
        assert!(
            erp_sdk::attachments::read(&mut restricted, file, 64 * 1024)
                .await
                .is_err()
        );
    }
    restricted.rollback().await.unwrap();
}
#[test]
fn native_pph21_reconciles_frozen_and_live_slips_and_opens_declaration() {
    run_db(check);
}

#[test]
fn indonesian_payroll_computes_without_optional_history() {
    run_db(check_standalone);
}
async fn check_standalone() {
    let (_db, _orm, mut tx, company) = installed_company(false).await;
    assert!(tx.registry().model("hr.payroll.history.slip").is_none());
    let structure = create(
        &mut tx,
        "hr.payroll.structure",
        named("Standalone", company),
    )
    .await;
    structure
        .call::<_, bool>(&mut tx, "action_install_indonesia_rules", ())
        .await
        .unwrap();
    let emp = create(
        &mut tx,
        "hr.employee",
        named("Standalone employee", company),
    )
    .await
    .int()
    .unwrap();
    let d = |m, day| Cell::Date(Date::from_ymd(2026, m, day).unwrap());
    create(
        &mut tx,
        "hr.employee.version",
        RawVals::new()
            .set_cell("name", Cell::Str("Standalone contract".into()))
            .set_cell("employee_id", Cell::Id(emp))
            .set_cell("date_start", d(12, 1))
            .set_cell("id_service_start", d(12, 1))
            .set_cell("payroll_structure_id", Cell::Id(structure.int().unwrap()))
            .set_cell("id_tax_recipient", Cell::Str("employee".into()))
            .set_cell("id_ptkp", Cell::Str("K/0".into()))
            .set_cell("id_jkk_risk", Cell::Str("none".into()))
            .set_cell("wage", Cell::Decimal(Decimal::from(10_000_000))),
    )
    .await;
    let batch = create(
        &mut tx,
        "hr.payslip.run",
        named("Final standalone payroll", company)
            .set_cell("date_from", d(12, 1))
            .set_cell("date_to", d(12, 31)),
    )
    .await;
    batch
        .call::<_, ()>(&mut tx, "action_compute", ())
        .await
        .unwrap();
    batch
        .call::<_, ()>(&mut tx, "action_approve", ())
        .await
        .unwrap();
    assert_eq!(batch.related(&mut tx, "slip_ids").await.unwrap().len(), 1);
    verify_departure(&mut tx, company, structure.int().unwrap()).await;
    verify_unpaid_leave(&mut tx, company, structure.int().unwrap()).await;
}

/// March 2026 has 22 office days of 8 hours. Two unpaid days take 2/22 off the basic wage and off
/// the taxable gross.
async fn verify_unpaid_leave(tx: &mut Transaction, company: i64, structure: i64) {
    let day = |month, day| Cell::Date(Date::from_ymd(2026, month, day).unwrap());
    tx.flush().await.unwrap();
    let ids = tx
        .query(
            "SELECT s.res_id::int8,t.res_id::int8 FROM ir_model_data s, ir_model_data t \
             WHERE s.module='hr_leave' AND s.name='office_schedule' \
             AND t.module='hr_leave' AND t.name='type_unpaid'",
            &[],
        )
        .await
        .unwrap();
    let (schedule, unpaid): (i64, i64) = (ids[0].get(0), ids[0].get(1));
    let person = create(
        tx,
        "hr.employee",
        named("On unpaid leave", company).set_cell("work_schedule_id", Cell::Id(schedule)),
    )
    .await
    .int()
    .unwrap();
    create(
        tx,
        "hr.employee.version",
        RawVals::new()
            .set_cell("name", Cell::Str("On unpaid leave".into()))
            .set_cell("employee_id", Cell::Id(person))
            .set_cell("date_start", day(1, 1))
            .set_cell("payroll_structure_id", Cell::Id(structure))
            .set_cell("id_tax_recipient", Cell::Str("employee".into()))
            .set_cell("id_ptkp", Cell::Str("K/0".into()))
            .set_cell("id_jkk_risk", Cell::Str("none".into()))
            .set_cell("wage", Cell::Decimal(Decimal::from(8_800_000))),
    )
    .await;
    tx.flush().await.unwrap();
    tx.execute(
        "WITH request AS (INSERT INTO hr_leave_request\
             (name,company_id,employee_id,type_id,unit,start_on,end_on,state) \
             VALUES ('Leave',$1,$2,$3,'day','2026-03-02','2026-03-03','approved') RETURNING id) \
         INSERT INTO hr_leave_slot(request_id,day,start_at,end_at) \
         SELECT r.id,d::date,d+s*interval '1 hour',d+(s+4)*interval '1 hour' \
         FROM request r, generate_series('2026-03-02'::timestamp,'2026-03-03','1 day') d, \
              (VALUES (1),(6)) slot(s)",
        &[&company, &person, &unpaid],
    )
    .await
    .unwrap();
    let batch = create(
        tx,
        "hr.payslip.run",
        named("March with unpaid leave", company)
            .set_cell("date_from", day(3, 1))
            .set_cell("date_to", day(3, 31))
            .set_commands(
                "employee_ids",
                [Command::Set(vec![RecId::from_real(person).unwrap()])],
            ),
    )
    .await;
    batch.call::<_, ()>(tx, "action_compute", ()).await.unwrap();
    let slips = batch.related(tx, "slip_ids").await.unwrap();
    let lines = slips.related(tx, "line_ids").await.unwrap();
    let mut seen = 0;
    for line in lines.read(tx, &["code", "amount"]).await.unwrap() {
        let Some(Value::Str(code)) = line.get("code") else {
            panic!("missing code")
        };
        if ["ID_BASIC", "ID_TAX_GROSS"].contains(&code.as_ref()) {
            let expected = Value::Decimal(Decimal::from(8_000_000));
            assert_eq!(line.get("amount"), Some(&expected), "{code}");
            seen += 1;
        }
    }
    assert_eq!(seen, 2);
}

/// June is the last tax month of an employee who leaves on 30 June, without a separate end of
/// employment on the contract. July pays only the colleague.
async fn verify_departure(tx: &mut Transaction, company: i64, structure: i64) {
    let day = |month, day| Cell::Date(Date::from_ymd(2026, month, day).unwrap());
    let mut people = Vec::new();
    for name in ["June leaver", "Colleague"] {
        let person = create(tx, "hr.employee", named(name, company))
            .await
            .int()
            .unwrap();
        create(
            tx,
            "hr.employee.version",
            RawVals::new()
                .set_cell("name", Cell::Str(name.into()))
                .set_cell("employee_id", Cell::Id(person))
                .set_cell("date_start", day(6, 1))
                .set_cell("payroll_structure_id", Cell::Id(structure))
                .set_cell("id_tax_recipient", Cell::Str("employee".into()))
                .set_cell("id_ptkp", Cell::Str("K/0".into()))
                .set_cell("id_jkk_risk", Cell::Str("none".into()))
                .set_cell("wage", Cell::Decimal(Decimal::from(10_000_000))),
        )
        .await;
        people.push(person);
    }
    let reason = tx
        .env()
        .records("hr.departure.reason")
        .unwrap()
        .search(tx, &erp_sdk::Domain::TRUE)
        .await
        .unwrap()
        .ids()[0];
    create(
        tx,
        "hr.departure.wizard",
        RawVals::new()
            .set_cell("employee_id", Cell::Id(people[0]))
            .set_cell("departure_reason_id", Cell::Id(reason))
            .set_cell("departure_date", day(6, 30)),
    )
    .await
    .call::<_, Value>(tx, "action_register_departure", ())
    .await
    .unwrap();
    // for the leaver and the colleague: a slip, and the settlement of the last month of work
    for (month, last, expected) in [
        (6, 30, [(true, true), (true, false)]),
        (7, 31, [(false, false), (true, false)]),
    ] {
        let batch = create(
            tx,
            "hr.payslip.run",
            named("Payroll after a departure", company)
                .set_cell("date_from", day(month, 1))
                .set_cell("date_to", day(month, last)),
        )
        .await;
        batch.call::<_, ()>(tx, "action_compute", ()).await.unwrap();
        for (person, (has_slip, settled)) in people.iter().zip(expected) {
            let line = tx
                .env()
                .records("hr.payslip.line")
                .unwrap()
                .search(
                    tx,
                    &erp_sdk::Domain::and([
                        erp_sdk::Domain::condition(
                            "slip_id.run_id",
                            erp_sdk::Operator::Eq,
                            batch.int().unwrap(),
                        )
                        .unwrap(),
                        erp_sdk::Domain::condition(
                            "slip_id.employee_id",
                            erp_sdk::Operator::Eq,
                            *person,
                        )
                        .unwrap(),
                        erp_sdk::Domain::condition("code", erp_sdk::Operator::Eq, "ID_PPH21")
                            .unwrap(),
                    ]),
                )
                .await
                .unwrap();
            assert_eq!(!line.is_empty(), has_slip, "month {month}, person {person}");
            if !has_slip {
                continue;
            }
            let Cell::Str(calculation) = line.cell(tx, "calculation").await.unwrap() else {
                panic!("Missing statutory audit")
            };
            let calculation: serde_json::Value = serde_json::from_str(&calculation).unwrap();
            assert_eq!(
                calculation["localized"]["schedule"] == "Article 17 resident progressive",
                settled,
                "month {month}: {calculation}"
            );
        }
    }
}

fn run_db<F: std::future::Future<Output = ()> + 'static>(work: fn() -> F) {
    std::thread::Builder::new()
        .stack_size(32 * 1024 * 1024)
        .spawn(move || {
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()
                .unwrap()
                .block_on(work())
        })
        .unwrap()
        .join()
        .unwrap();
}

/// Run explicitly using cargo test -p erp-suite-hr --test payroll_indonesia -- --ignored --nocapture
#[test]
#[ignore = "operational payroll benchmark; creates a disposable PostgreSQL fixture"]
fn benchmark_indonesian_statutory_payroll() {
    run_db(measure_payroll);
}

async fn measure_payroll() {
    let count =
        std::env::var("ERP_PAYROLL_BENCH_EMPLOYEES").map_or(100, |s| s.parse::<usize>().unwrap());
    assert!((1..=10_000).contains(&count));
    let (db, orm, mut tx, company) = installed_company(true).await;
    let client = db.client().await.unwrap();
    let structure = create(
        &mut tx,
        "hr.payroll.structure",
        named("Monthly Indonesian payroll", company),
    )
    .await;
    structure
        .call::<_, bool>(&mut tx, "action_install_indonesia_rules", ())
        .await
        .unwrap();
    let days = |month, day| Cell::Date(Date::from_ymd(2026, month, day).unwrap());
    let group = tx
        .env()
        .records("hr.employee")
        .unwrap()
        .create(
            &mut tx,
            (1..=count)
                .map(|i| named(&format!("Synthetic worker {i}"), company))
                .collect(),
        )
        .await
        .unwrap();
    let contract = group
        .ids()
        .iter()
        .map(|id| {
            RawVals::new()
                .set_cell("name", Cell::Str("Monthly contract".into()))
                .set_cell("employee_id", Cell::Id(*id))
                .set_cell("date_start", days(1, 1))
                .set_cell("payroll_structure_id", Cell::Id(structure.int().unwrap()))
                .set_cell("id_tax_recipient", Cell::Str("employee".into()))
                .set_cell("id_ptkp", Cell::Str("K/0".into()))
                .set_cell("id_jkn", Cell::Bool(true))
                .set_cell("id_jht", Cell::Bool(true))
                .set_cell("id_jp", Cell::Bool(true))
                .set_cell("id_jkm", Cell::Bool(true))
                .set_cell("id_jkp", Cell::Bool(true))
                .set_cell("id_jkk_risk", Cell::Str("very_low".into()))
                .set_cell("id_minimum_wage", Cell::Decimal(Decimal::from(5_000_000)))
                .set_cell("wage", Cell::Decimal(Decimal::from(10_000_000)))
        })
        .collect();
    tx.env()
        .records("hr.employee.version")
        .unwrap()
        .create(&mut tx, contract)
        .await
        .unwrap();
    let structure_id = structure.int().unwrap();
    let rule_count = tx
        .env()
        .records("hr.salary.rule")
        .unwrap()
        .search_count(
            &mut tx,
            &erp_sdk::Domain::condition("structure_id", erp_sdk::Operator::Eq, structure_id)
                .unwrap(),
            None,
        )
        .await
        .unwrap();
    tx.commit().await.unwrap();
    for sample in 1..=3 {
        let mut tx = orm
            .begin_with(SUPERUSER_ID, Context::new().with_company_id(company))
            .await
            .unwrap();
        let batch = create(
            &mut tx,
            "hr.payslip.run",
            named("March payroll", company)
                .set_cell("date_from", days(3, 1))
                .set_cell("date_to", days(3, 31))
                .set_cell("structure_id", Cell::Id(structure_id)),
        )
        .await
        .int()
        .unwrap();
        tx.commit().await.unwrap();
        let now = std::time::Instant::now();
        let mut tx = orm
            .begin_with(SUPERUSER_ID, Context::new().with_company_id(company))
            .await
            .unwrap();
        tx.env()
            .records("hr.payslip.run")
            .unwrap()
            .browse([batch])
            .unwrap()
            .call::<_, ()>(&mut tx, "action_compute", ())
            .await
            .unwrap();
        let queries = tx.query_count();
        tx.commit().await.unwrap();
        let elapsed = now.elapsed().as_millis();
        // a committed transaction keeps its connection until it is dropped
        drop(tx);
        // Linux: the peak resident memory so far, before the audit below reads every line
        let peak_rss_kb = std::fs::read_to_string("/proc/self/status")
            .ok()
            .and_then(|status| {
                let line = status.lines().find(|line| line.starts_with("VmHWM:"))?;
                line.split_whitespace().nth(1)?.parse::<u64>().ok()
            });
        let row=client.query_one("SELECT count(distinct s.id), count(l.id) FROM hr_payslip s JOIN hr_payslip_line l ON l.slip_id=s.id WHERE s.run_id=$1", &[&batch]).await.unwrap();
        let slips: i64 = row.get(0);
        let lines: i64 = row.get(1);
        assert_eq!(slips, count as i64);
        assert_eq!(lines as u64, slips as u64 * rule_count);
        // The amounts are encrypted in the database: the audit reads them as the application
        // does, outside the timed part. Its digest is not the SQL digest of earlier records.
        let mut tx = orm
            .begin_with(SUPERUSER_ID, Context::new().with_company_id(company))
            .await
            .unwrap();
        let in_run = |field| erp_sdk::Domain::condition(field, erp_sdk::Operator::Eq, batch);
        let mut employees = std::collections::BTreeMap::new();
        for slip in tx
            .env()
            .records("hr.payslip")
            .unwrap()
            .search(&mut tx, &in_run("run_id").unwrap())
            .await
            .unwrap()
            .read_with(
                &mut tx,
                &["id", "employee_id", "net_amount"],
                erp_sdk::Load::Raw,
            )
            .await
            .unwrap()
        {
            // 10m - 100k JKN - 200k JHT - 100k JP - (10.454m gross × 2.5% TER A).
            assert_eq!(slip["net_amount"], Value::Decimal(Decimal::from(9_338_650)));
            employees.insert(format!("{:?}", slip["id"]), slip["employee_id"].clone());
        }
        let mut audit: Vec<String> = tx
            .env()
            .records("hr.payslip.line")
            .unwrap()
            .search(&mut tx, &in_run("slip_id.run_id").unwrap())
            .await
            .unwrap()
            .read_with(
                &mut tx,
                &[
                    "slip_id",
                    "sequence",
                    "code",
                    "affects_net",
                    "amount",
                    "calculation",
                ],
                erp_sdk::Load::Raw,
            )
            .await
            .unwrap()
            .iter()
            .map(|line| {
                format!(
                    "{:?} {:?} {:?} {:?} {:?} {:?}",
                    employees[&format!("{:?}", line["slip_id"])],
                    line["sequence"],
                    line["code"],
                    line["affects_net"],
                    line["amount"],
                    line["calculation"]
                )
            })
            .collect();
        drop(tx);
        audit.sort();
        let digest: String = client
            .query_one(
                "SELECT encode(sha256(convert_to($1, 'UTF8')), 'hex')",
                &[&audit.join("\n")],
            )
            .await
            .unwrap()
            .get(0);
        println!(
            "{}",
            serde_json::json!({"sample":sample,"employees":count,"rules":rule_count,"persisted_lines":lines,"compute_and_commit_ms":elapsed,"orm_statements":queries,"peak_rss_kb":peak_rss_kb,"audit_sha256":digest})
        );
    }
}
