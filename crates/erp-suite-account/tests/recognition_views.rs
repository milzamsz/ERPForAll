// SPDX-License-Identifier: MIT OR Apache-2.0
#[path = "../../../testdata/native_view_layouts.rs"]
#[allow(dead_code, reason = "shared fixture also supports complete XML files")]
mod native_view_layouts;

#[test]
fn recurring_period_and_manual_deferral_run_views_render() -> Result<(), Box<dyn std::error::Error>>
{
    let registry = erp_sdk::RegistryBuilder::new([
        &erp_addon_base::ADDON,
        &erp_addon_web::ADDON,
        &erp_addon_uom::ADDON,
        &erp_addon_product::ADDON,
        &erp_addon_analytic::ADDON,
        &erp_addon_account::ADDON,
    ])
    .require_sql_objects([&erp_addon_account::reconcile::history_guard::MANIFEST])
    .build()?;
    native_view_layouts::check(
        registry,
        &[
            (
                "account",
                "security/account_security.xml",
                include_str!("../../../addons/account/security/account_security.xml"),
            ),
            (
                "account",
                "views/account_recurring_views.xml",
                include_str!("../../../addons/account/views/account_recurring_views.xml"),
            ),
        ],
        13,
    )
}

/// Every consolidation view, among them the list that compares two runs.
#[test]
fn consolidation_views_render() -> Result<(), Box<dyn std::error::Error>> {
    let registry = erp_sdk::RegistryBuilder::new([
        &erp_addon_base::ADDON,
        &erp_addon_web::ADDON,
        &erp_addon_uom::ADDON,
        &erp_addon_product::ADDON,
        &erp_addon_analytic::ADDON,
        &erp_addon_account::ADDON,
    ])
    .require_sql_objects([&erp_addon_account::reconcile::history_guard::MANIFEST])
    .build()?;
    native_view_layouts::check(
        registry,
        &[
            (
                "account",
                "security/account_security.xml",
                include_str!("../../../addons/account/security/account_security.xml"),
            ),
            (
                "account",
                "views/account_consolidation_views.xml",
                include_str!("../../../addons/account/views/account_consolidation_views.xml"),
            ),
        ],
        22,
    )
}

/// The payment requests of order advances, their dialogs and lists.
#[test]
fn payment_request_views_render() -> Result<(), Box<dyn std::error::Error>> {
    let registry = erp_sdk::RegistryBuilder::new([
        &erp_addon_base::ADDON,
        &erp_addon_web::ADDON,
        &erp_addon_uom::ADDON,
        &erp_addon_product::ADDON,
        &erp_addon_analytic::ADDON,
        &erp_addon_account::ADDON,
    ])
    .require_sql_objects([&erp_addon_account::reconcile::history_guard::MANIFEST])
    .build()?;
    native_view_layouts::check(
        registry,
        &[
            (
                "account",
                "security/account_security.xml",
                include_str!("../../../addons/account/security/account_security.xml"),
            ),
            (
                "account",
                "views/account_payment_request_views.xml",
                include_str!("../../../addons/account/views/account_payment_request_views.xml"),
            ),
        ],
        8,
    )
}

/// The service period on invoice lines, the Deferrals button and the company's deferral policy.
#[test]
fn deferral_fields_render_on_the_invoice_and_company_forms()
-> Result<(), Box<dyn std::error::Error>> {
    let registry = erp_sdk::RegistryBuilder::new([
        &erp_addon_base::ADDON,
        &erp_addon_web::ADDON,
        &erp_addon_uom::ADDON,
        &erp_addon_product::ADDON,
        &erp_addon_analytic::ADDON,
        &erp_addon_account::ADDON,
    ])
    .require_sql_objects([&erp_addon_account::reconcile::history_guard::MANIFEST])
    .build()?;
    let views = [
        "account.view_invoice_line_list",
        "account.view_invoice_line_form",
        "account.view_invoice_form",
        "account.company_accounting_form",
    ];
    native_view_layouts::check_matching(
        registry,
        &[
            (
                "base",
                "data/bootstrap_groups.xml",
                include_str!("../../../addons/base/data/bootstrap_groups.xml"),
            ),
            (
                "account",
                "security/account_security.xml",
                include_str!("../../../addons/account/security/account_security.xml"),
            ),
            (
                "account",
                "views/account_invoice_views.xml",
                include_str!("../../../addons/account/views/account_invoice_views.xml"),
            ),
            (
                "account",
                "views/res_company_views.xml",
                include_str!("../../../addons/account/views/res_company_views.xml"),
            ),
        ],
        views.len(),
        |name| views.contains(&name),
    )
}

/// The Deferral Scheduler's switch, reason field and filter apply to the forms they extend.
#[test]
fn the_deferral_scheduler_extends_the_company_and_schedule_views()
-> Result<(), Box<dyn std::error::Error>> {
    let registry = erp_sdk::RegistryBuilder::new([
        &erp_addon_base::ADDON,
        &erp_addon_web::ADDON,
        &erp_addon_uom::ADDON,
        &erp_addon_product::ADDON,
        &erp_addon_analytic::ADDON,
        &erp_addon_account::ADDON,
        &erp_addon_account_deferral_scheduler::ADDON,
    ])
    .require_sql_objects([&erp_addon_account::reconcile::history_guard::MANIFEST])
    .build()?;
    let views = [
        "account.company_accounting_form",
        "account.view_account_recurring_entry_form",
        "account.view_account_recurring_entry_search",
        "account_deferral_scheduler.company_accounting_form_auto_post",
        "account_deferral_scheduler.recurring_entry_form_post_error",
        "account_deferral_scheduler.recurring_entry_search_post_error",
    ];
    native_view_layouts::check_matching(
        registry,
        &[
            (
                "base",
                "data/bootstrap_groups.xml",
                include_str!("../../../addons/base/data/bootstrap_groups.xml"),
            ),
            (
                "account",
                "security/account_security.xml",
                include_str!("../../../addons/account/security/account_security.xml"),
            ),
            (
                "account",
                "views/res_company_views.xml",
                include_str!("../../../addons/account/views/res_company_views.xml"),
            ),
            (
                "account",
                "views/account_recurring_views.xml",
                include_str!("../../../addons/account/views/account_recurring_views.xml"),
            ),
            (
                "account_deferral_scheduler",
                "views/deferral_scheduler_views.xml",
                include_str!(
                    "../../../addons/account_deferral_scheduler/views/deferral_scheduler_views.xml"
                ),
            ),
        ],
        views.len(),
        |name| views.contains(&name),
    )
}

/// The revaluation run, its settings on the company and the account's own revaluation account.
#[test]
fn the_currency_revaluation_and_its_settings_render() -> Result<(), Box<dyn std::error::Error>> {
    let registry = erp_sdk::RegistryBuilder::new([
        &erp_addon_base::ADDON,
        &erp_addon_web::ADDON,
        &erp_addon_uom::ADDON,
        &erp_addon_product::ADDON,
        &erp_addon_analytic::ADDON,
        &erp_addon_account::ADDON,
    ])
    .require_sql_objects([&erp_addon_account::reconcile::history_guard::MANIFEST])
    .build()?;
    let views = [
        "account.view_currency_revaluation_line_list",
        "account.view_currency_revaluation_line_form",
        "account.view_currency_revaluation_list",
        "account.view_currency_revaluation_form",
        "account.view_account_form",
        "account.company_accounting_form",
    ];
    native_view_layouts::check_matching(
        registry,
        &[
            (
                "base",
                "data/bootstrap_groups.xml",
                include_str!("../../../addons/base/data/bootstrap_groups.xml"),
            ),
            (
                "account",
                "security/account_security.xml",
                include_str!("../../../addons/account/security/account_security.xml"),
            ),
            (
                "account",
                "views/account_views.xml",
                include_str!("../../../addons/account/views/account_views.xml"),
            ),
            (
                "account",
                "views/res_company_views.xml",
                include_str!("../../../addons/account/views/res_company_views.xml"),
            ),
            (
                "account",
                "views/account_currency_revaluation_views.xml",
                include_str!(
                    "../../../addons/account/views/account_currency_revaluation_views.xml"
                ),
            ),
        ],
        views.len(),
        |name| views.contains(&name),
    )
}

/// A tax with an exchange rate of its own: its setting, the amounts on the invoice and their list.
/// The advance a deduction uses, and the advances paid on another day.
#[test]
fn the_tax_rate_fields_and_the_taxes_by_tax_date_render() -> Result<(), Box<dyn std::error::Error>>
{
    let registry = erp_sdk::RegistryBuilder::new([
        &erp_addon_base::ADDON,
        &erp_addon_web::ADDON,
        &erp_addon_uom::ADDON,
        &erp_addon_product::ADDON,
        &erp_addon_analytic::ADDON,
        &erp_addon_account::ADDON,
    ])
    .require_sql_objects([&erp_addon_account::reconcile::history_guard::MANIFEST])
    .build()?;
    let views = [
        "account.view_invoice_form",
        "account.view_tax_form",
        "account.view_move_tax_amount_list",
        "account.view_move_tax_amount_invoice_list",
        "account.view_move_tax_amount_form",
        "account.view_move_tax_amount_search",
        "account.view_invoice_line_list",
        "account.view_invoice_line_form",
        "account.view_advance_payment_list",
    ];
    native_view_layouts::check_matching(
        registry,
        &[
            (
                "base",
                "data/bootstrap_groups.xml",
                include_str!("../../../addons/base/data/bootstrap_groups.xml"),
            ),
            (
                "account",
                "security/account_security.xml",
                include_str!("../../../addons/account/security/account_security.xml"),
            ),
            (
                "account",
                "views/account_tax_views.xml",
                include_str!("../../../addons/account/views/account_tax_views.xml"),
            ),
            (
                "account",
                "views/account_invoice_views.xml",
                include_str!("../../../addons/account/views/account_invoice_views.xml"),
            ),
            (
                "account",
                "views/account_tax_amount_views.xml",
                include_str!("../../../addons/account/views/account_tax_amount_views.xml"),
            ),
            (
                "account",
                "views/account_advance_views.xml",
                include_str!("../../../addons/account/views/account_advance_views.xml"),
            ),
        ],
        views.len(),
        |name| views.contains(&name),
    )
}

/// A view that names an icon the web client does not ship keeps the whole form from opening
/// ("Unknown button icon"), which no server-side view check notices.
#[test]
fn accounting_views_name_icons_the_web_client_ships() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut seen = 0;
    for entry in std::fs::read_dir(root.join("addons/account/views")).unwrap() {
        let path = entry.unwrap().path();
        let xml = std::fs::read_to_string(&path).unwrap();
        for part in xml.split("lucide:").skip(1) {
            let name: String = part
                .chars()
                .take_while(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == '-')
                .collect();
            let icon = root
                .join("web/vendor/lucide/icons")
                .join(format!("{name}.svg"));
            assert!(
                icon.is_file(),
                "{}: the web client does not ship the icon {name}",
                path.display()
            );
            seen += 1;
        }
    }
    assert!(seen > 0, "no icon found in the accounting views");
}
