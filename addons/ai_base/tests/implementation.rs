// SPDX-License-Identifier: MIT OR Apache-2.0
//! Offline contract for the implementation catalogue and its native records.
#![allow(clippy::expect_used, reason = "test assertions")]

use erp_addon_ai_base::implementation::{Coverage, coverage};
use std::{fs, path::Path};

#[test]
fn every_shipped_addon_has_reviewed_coverage_or_an_explicit_platform_exclusion() {
    let addons = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("addons");
    let mut uncovered = Vec::new();
    for entry in fs::read_dir(addons).expect("addons directory") {
        let path = entry.expect("addon entry").path();
        if path.join("manifest.toml").exists() {
            let name = path
                .file_name()
                .expect("addon name")
                .to_str()
                .expect("UTF-8")
                .to_owned();
            if matches!(coverage(&name), Coverage::Unknown) {
                uncovered.push(name);
            }
        }
    }
    uncovered.sort();
    assert!(
        uncovered.is_empty(),
        "addons that require a scenario or a platform exclusion: {uncovered:?}"
    );
    assert!(matches!(coverage("customer_extension"), Coverage::Unknown));
    assert!(matches!(coverage("web"), Coverage::Platform));
    assert!(matches!(coverage("web_gantt"), Coverage::Platform));
    assert!(matches!(coverage("account_htap"), Coverage::Platform));
}

#[test]
fn implementation_steps_open_the_models_supported_views() {
    for (addon, views) in [
        ("calendar", serde_json::json!([[false, "calendar"]])),
        (
            "hr_expense",
            serde_json::json!([[false, "list"], [false, "form"]]),
        ),
    ] {
        let Coverage::Scenario(scenario) = coverage(addon) else {
            panic!("missing {addon}")
        };
        assert_eq!(scenario.data_views(), views);
    }
}

#[test]
fn business_domains_have_a_master_data_entry_and_measurable_acceptance() {
    for (addon, expected) in [
        ("crm", "crm.pipeline"),
        ("sale_crm", "crm.lead"),
        ("sale_approvals", "sale.order"),
        ("erx", "sale.order"),
        ("survey", "survey.survey"),
        ("purchase_approvals", "purchase.order"),
        ("purchase_hr", "purchase.request"),
        ("purchase_stock", "purchase.order"),
        ("quality_control", "quality.point"),
        ("hr", "hr.department"),
        ("account", "account.journal"),
        ("account_approvals", "account.move"),
        ("account_dividend", "account.share.register"),
        ("calendar", "calendar.event"),
        ("calendar_leave", "hr.leave.holiday"),
        ("hr_leave", "hr.leave.type"),
        ("hr_timesheet", "hr.timesheet.week"),
        ("hr_leave_timesheet", "hr.timesheet.week"),
        ("helpdesk_timesheet", "helpdesk.ticket"),
        ("sale_timesheet", "sale.timesheet.contract"),
        ("hr_expense", "hr.expense.category"),
        ("documents_expense", "hr.expense"),
        ("sale_expense", "hr.expense"),
    ] {
        let Coverage::Scenario(rule) = coverage(addon) else {
            panic!("missing {addon}")
        };
        assert_eq!(rule.model, expected);
        assert!(rule.setup.len() > 20 && rule.acceptance.len() > 30);
    }
}

#[test]
fn native_project_and_steps_compose_with_base_alone() {
    let registry =
        erp_sdk::RegistryBuilder::new([&erp_addon_base::ADDON, &erp_addon_ai_base::ADDON])
            .build()
            .expect("compose implementation records");
    let project = registry
        .model("ai.implementation.project")
        .expect("project");
    let step = registry.model("ai.implementation.step").expect("step");
    for field in ["company_id", "step_ids", "requirements"] {
        assert!(project.field(field).is_some());
    }
    for field in [
        "project_id",
        "addon",
        "state",
        "acceptance",
        "evidence",
        "gap",
        "standard_feature",
        "example",
    ] {
        assert!(step.field(field).is_some(), "{field}");
    }
}

#[test]
fn import_receipts_identify_both_the_effective_mapping_and_values() {
    use erp_addon_ai_base::implementation::import_fingerprint;
    let rows = vec![vec!["ext-1".to_owned(), "Alice".to_owned()]];
    let original = import_fingerprint("res.partner", &["id", "name"], &rows);
    assert_eq!(
        original,
        import_fingerprint("res.partner", &["id", "name"], &rows)
    );
    assert_ne!(
        original,
        import_fingerprint("res.partner", &["id", "email"], &rows)
    );
    assert_ne!(
        original,
        import_fingerprint("res.company", &["id", "name"], &rows)
    );
    assert_ne!(
        original,
        import_fingerprint(
            "res.partner",
            &["id", "name"],
            &[vec!["ext-1A".into(), "lice".into()]]
        )
    );
}

#[test]
fn setup_contacts_claim_a_persistent_company_key_without_changing_native_references() {
    let registry =
        erp_sdk::RegistryBuilder::new([&erp_addon_base::ADDON, &erp_addon_ai_base::ADDON])
            .build()
            .expect("registry");
    let key = registry
        .model("ai.implementation.contact.key")
        .expect("setup business key");
    assert!(
        key.table_objects
            .iter()
            .any(|object| object.name == "_company_reference")
    );
    let partner = registry.model("res.partner").expect("native partner");
    assert!(
        !partner
            .table_objects
            .iter()
            .any(|object| object.name == "_company_reference")
    );
}
