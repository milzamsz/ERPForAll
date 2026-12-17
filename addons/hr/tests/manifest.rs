// SPDX-License-Identifier: MIT OR Apache-2.0
//! Static consistency of the manifest and the declared HR models.
#![allow(clippy::unwrap_used, clippy::expect_used, reason = "tests")]

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

fn manifest() -> toml::Table {
    let text = fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("manifest.toml"))
        .expect("manifest.toml");
    text.parse().expect("manifest.toml is TOML")
}

fn strings(table: &toml::Table, key: &str) -> BTreeSet<String> {
    table[key]
        .as_array()
        .expect("array")
        .iter()
        .map(|v| v.as_str().expect("string").to_owned())
        .collect()
}

/// Every listed data file exists and no data, security, or view file is left out of the manifest.
#[test]
fn manifest_lists_exactly_the_shipped_data_files() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let listed = strings(&manifest(), "data");
    let mut shipped = BTreeSet::new();
    for dir in ["data", "security", "views"] {
        for entry in fs::read_dir(root.join(dir)).expect("addon directory") {
            let name = entry.unwrap().file_name().into_string().unwrap();
            shipped.insert(format!("{dir}/{name}"));
        }
    }
    assert_eq!(listed, shipped, "manifest data and shipped files differ");
}

/// `manifest.toml` and the `addon!` descriptor name the same dependencies.
#[test]
fn manifest_depends_match_the_descriptor() {
    let from_manifest = strings(&manifest(), "depends");
    let from_descriptor: BTreeSet<String> = erp_addon_hr::ADDON
        .depends
        .iter()
        .map(|d| (*d).to_owned())
        .collect();
    assert_eq!(from_manifest, from_descriptor);
}

fn linked_registry() -> erp_sdk::Registry {
    erp_sdk::RegistryBuilder::new([
        &erp_addon_base::ADDON,
        &erp_addon_web::ADDON,
        &erp_addon_web_gantt::ADDON,
        &erp_addon_mail::ADDON,
        &erp_addon_hr::ADDON,
    ])
    .build()
    .expect("real linked registry")
}

#[test]
fn installed_hr_declares_private_attendance_and_dashboard_actions() {
    let registry = erp_sdk::client_actions::registry_of(&linked_registry()).unwrap();
    let action = registry.get("hr.attendance_self").expect("My Attendance");
    assert_eq!(action.label(), "My Attendance");
    assert!(!action.is_portal());
    let dashboard = registry
        .get("hr.workforce_overview")
        .expect("Employees Dashboard");
    assert_eq!(dashboard.label(), "Employees Dashboard");
    assert!(!dashboard.is_portal());
}

#[test]
fn shift_roster_registers_intervals_and_inherits_employee_ownership() {
    let registry = linked_registry();
    let actions = erp_sdk::client_actions::registry_of(&registry).unwrap();
    let action = actions.get("hr.shift_roster").expect("shift roster");
    assert_eq!(action.label(), "Shift Schedule");
    assert!(!action.is_portal());
    let shifts = registry.model("hr.employee.shift").unwrap();
    for field in ["employee_id", "name", "start_at", "end_at"] {
        assert!(shifts.field(field).unwrap().required);
    }
    let company = shifts.field("company_id").unwrap();
    assert_eq!(company.related, Some("employee_id.company_id"));
    assert!(company.store && company.readonly);
    assert!(
        matches!(&shifts.company_access, erp_sdk::CompanyAccessState::Declared(c) if c.declaration().spelling() == r#"direct(field = "company_id", branch = "exact", empty = "deny", parent = "employee_id")"#)
    );
    let overlap = shifts
        .table_objects
        .iter()
        .find(|o| o.name == "_employee_overlap")
        .unwrap();
    assert!(
        matches!(overlap.kind, erp_sdk::__private::TableObjectKind::Exclusion(period)
        if period.equal == ["employee_id"] && period.period == ("start_at", "end_at") && period.bounds.as_str() == "[)")
    );
    assert!(
        shifts
            .table_objects
            .iter()
            .any(|o| o.name == "_company_end_start")
    );
}

/// `hr.job` links with required name, department, recruitment counters, and `active`.
#[test]
fn hr_job_declares_its_fields() {
    let registry = linked_registry();
    let job = registry.model("hr.job").expect("hr.job is linked");
    assert!(job.field("name").expect("name").required);
    assert_eq!(
        job.field("company_id").expect("company_id").ty.type_name(),
        "many2one"
    );
    assert_eq!(
        job.field("department_id")
            .expect("department_id")
            .ty
            .type_name(),
        "many2one"
    );
    assert_eq!(
        job.field("active").expect("active").ty.type_name(),
        "boolean"
    );
}

/// `hr.department` declares hierarchical parent/child fields and counters.
#[test]
fn hr_department_declares_its_fields() {
    let registry = linked_registry();
    let dept = registry
        .model("hr.department")
        .expect("hr.department is linked");
    assert!(dept.field("name").expect("name").required);
    assert_eq!(
        dept.field("parent_id").expect("parent_id").ty.type_name(),
        "many2one"
    );
    assert_eq!(
        dept.field("child_ids").expect("child_ids").ty.type_name(),
        "one2many"
    );
    assert_eq!(
        dept.field("total_employee")
            .expect("total_employee")
            .ty
            .type_name(),
        "integer"
    );
}

/// `hr.employee` declares full identity, work, org chart, payroll, resume, skills, and image fields.
#[test]
fn hr_employee_declares_its_fields() {
    let registry = linked_registry();
    let employee = registry
        .model("hr.employee")
        .expect("hr.employee is linked");
    let field = |name: &str| employee.field(name).expect(name);
    assert!(field("name").required);
    assert!(field("company_id").required);
    assert_eq!(field("company_id").ty.type_name(), "many2one");
    assert!(!field("user_id").required);
    assert_eq!(field("user_id").ty.type_name(), "many2one");
    assert_eq!(field("active").ty.type_name(), "boolean");
    assert_eq!(field("work_email").ty.type_name(), "char");
    assert_eq!(field("work_phone").ty.type_name(), "char");
    assert_eq!(field("department_id").ty.type_name(), "many2one");
    assert_eq!(field("parent_id").ty.type_name(), "many2one");
    for name in [
        "expense_reviewer_id",
        "leave_reviewer_id",
        "timesheet_reviewer_id",
    ] {
        let reviewer = field(name);
        assert_eq!(reviewer.ty.type_name(), "many2one");
        assert!(!reviewer.required && !reviewer.copy);
        assert_eq!(reviewer.groups, Some("hr.group_hr_manager"));
    }
    assert_eq!(field("child_ids").ty.type_name(), "one2many");
    assert_eq!(field("image_1920").ty.type_name(), "binary");
    assert_eq!(field("image_128").ty.type_name(), "binary");
    assert_eq!(field("resume_line_ids").ty.type_name(), "one2many");
    assert_eq!(field("employee_skill_ids").ty.type_name(), "one2many");
    assert_eq!(field("version_ids").ty.type_name(), "one2many");
}

#[test]
fn attendance_tables_declare_scopes_temporal_guards_and_peak_lookup_indexes() {
    let registry = linked_registry();
    let objects = |model: &str| {
        registry
            .model(model)
            .unwrap()
            .table_objects
            .iter()
            .map(|o| o.name)
            .collect::<BTreeSet<_>>()
    };
    let interval = objects("hr.attendance");
    for name in [
        "_positive",
        "_overlap",
        "_one_open",
        "_employee_history",
        "_company_history",
    ] {
        assert!(
            interval.contains(name),
            "Missing attendance table object {name}"
        );
    }
    assert!(objects("hr.employee").contains("_user_company_uniq"));
    assert!(objects("hr.attendance.punch").contains("_user_key"));
    assert!(objects("hr.attendance.clock").contains("_employee"));
    for model in [
        "hr.attendance",
        "hr.attendance.punch",
        "hr.attendance.clock",
        "hr.attendance.correction",
        "hr.attendance.change",
    ] {
        assert!(
            matches!(&registry.model(model).unwrap().company_access, erp_sdk::CompanyAccessState::Declared(restriction) if restriction.generates()),
            "{model} must declare a company scope"
        );
    }
}
