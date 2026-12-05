// SPDX-License-Identifier: MIT OR Apache-2.0
//! The native addons the `erp` binary links: one list for the serving node, the lifecycle
//! commands and the identity receipts (`names.rs`, read by `build.rs`).
use erp_registry::AddonDescriptor;

mod names;
pub use names::{DECLARED_ONLY, LINKED, NOT_LINKED};

/// Return the native composition, including report-provider contributions shipped by the host.
pub fn descriptors() -> crate::error::Result<&'static [&'static AddonDescriptor]> {
    erp_manufacturing_report_provider::verify_registration()
        .map_err(|err| crate::error::CliError::Execution(err.to_string()))?;
    Ok(DESCRIPTORS)
}

/// The descriptors of [`LINKED`], in the same order. Every native composition site passes
/// these and [`SQL_MANIFESTS`] to the module-system builder.
pub static DESCRIPTORS: &[&AddonDescriptor] = &[
    &erp_addon_base::ADDON,
    &erp_addon_barcodes::ADDON,
    &erp_addon_uom::ADDON,
    &erp_addon_mail::ADDON,
    &erp_addon_product::ADDON,
    &erp_addon_product_mail::ADDON,
    &erp_addon_web::ADDON,
    &erp_addon_approvals::ADDON,
    &erp_addon_crm::ADDON,
    &erp_addon_sale_crm::ADDON,
    &erp_addon_trade_history_migration::ADDON,
    &erp_addon_web_gantt::ADDON,
    &erp_addon_web_map::ADDON,
    &erp_addon_acceptance_notes::ADDON,
    &erp_addon_theme_office_blue::ADDON,
    &erp_addon_analytic::ADDON,
    &erp_addon_account::ADDON,
    &erp_addon_account_mail::ADDON,
    &erp_addon_purchase::ADDON,
    &erp_addon_purchase_mail::ADDON,
    &erp_addon_purchase_three_way_match::ADDON,
    &erp_addon_barcodes_gs1_nomenclature::ADDON,
    &erp_addon_reporting::ADDON,
    &erp_addon_account_reporting::ADDON,
    &erp_addon_stock::ADDON,
    &erp_addon_stock_barcode::ADDON,
    &erp_addon_quality_control::ADDON,
    &erp_addon_stock_fleet::ADDON,
    &erp_addon_product_expiry::ADDON,
    &erp_addon_delivery::ADDON,
    &erp_addon_stock_sms::ADDON,
    &erp_addon_stock_account::ADDON,
    &erp_addon_valuation::ADDON,
    &erp_addon_stock_mail::ADDON,
    &erp_addon_stock_card::ADDON,
    &erp_addon_stock_card_account::ADDON,
    &erp_addon_purchase_stock::ADDON,
    &erp_addon_stock_landed_costs::ADDON,
    &erp_addon_sales_team::ADDON,
    &erp_addon_sale::ADDON,
    &erp_addon_sale_stock::ADDON,
    &erp_addon_stock_delivery::ADDON,
    &erp_addon_stock_dropshipping::ADDON,
    &erp_addon_ai_base::ADDON,
    &erp_addon_hr::ADDON,
    &erp_addon_promotion::ADDON,
    &erp_addon_membership::ADDON,
    &erp_addon_point_of_sale::ADDON,
    &erp_addon_pos_restaurant::ADDON,
    &erp_addon_project::ADDON,
    &erp_addon_helpdesk::ADDON,
    &erp_addon_helpdesk_project::ADDON,
    &erp_addon_helpdesk_sale::ADDON,
    &erp_addon_helpdesk_stock::ADDON,
    &erp_addon_helpdesk_account::ADDON,
    &erp_addon_calendar::ADDON,
    &erp_addon_hr_leave::ADDON,
    &erp_addon_hr_payroll::ADDON,
    &erp_addon_hr_payroll_account::ADDON,
    &erp_addon_hr_payroll_history::ADDON,
    &erp_addon_l10n_id_hr_payroll::ADDON,
    &erp_addon_l10n_id_hr_payroll_bank::ADDON,
    &erp_addon_hr_expense::ADDON,
    &erp_addon_documents_expense::ADDON,
    &erp_addon_sale_expense::ADDON,
    &erp_addon_sale_payment_status::ADDON,
    &erp_addon_hr_timesheet::ADDON,
    &erp_addon_helpdesk_timesheet::ADDON,
    &erp_addon_sale_timesheet::ADDON,
    &erp_addon_hr_leave_timesheet::ADDON,
    &erp_addon_calendar_leave::ADDON,
    &erp_addon_documents::ADDON,
    &erp_addon_sign::ADDON,
    &erp_addon_documents_approvals::ADDON,
    &erp_addon_documents_business::ADDON,
    &erp_addon_documents_hr::ADDON,
    &erp_addon_documents_sign::ADDON,
    &erp_addon_web_grid::ADDON,
    &erp_addon_mrp::ADDON,
    &erp_addon_mrp_planning::ADDON,
    &erp_addon_mrp_quality::ADDON,
    &erp_addon_mrp_subcontracting::ADDON,
    &erp_addon_mrp_valuation::ADDON,
    &erp_addon_mrp_barcode::ADDON,
    &erp_manufacturing_report_provider::ADDON,
];

/// Expected SQL registrations of native addons; independent of the linked declarations.
pub static SQL_MANIFESTS: &[&erp_registry::SqlObjectManifest] = &[
    &erp_addon_account::reconcile::history_guard::MANIFEST,
    &erp_addon_stock::schema_guards::MANIFEST,
    &erp_addon_helpdesk::BRIDGE_SQL,
    &erp_addon_helpdesk_project::SQL_MANIFEST,
    &erp_addon_helpdesk_sale::SQL_MANIFEST,
    &erp_addon_helpdesk_stock::SQL_MANIFEST,
    &erp_addon_helpdesk_account::SQL_MANIFEST,
    &erp_addon_stock_account::history_guards::MANIFEST,
    &erp_addon_valuation::MANIFEST,
    &erp_addon_account_reporting::schema::MANIFEST,
];

/// Expected lifecycle guards for native addons linked by this host.
pub static UNINSTALL_MANIFESTS: &[&erp_modules::sql_uninstall::SqlUninstallGuardManifest] = &[
    &erp_addon_account::reconcile::history_guard::UNINSTALL,
    &erp_addon_stock_account::uninstall_guard::MANIFEST,
    &erp_addon_valuation::lifecycle::MANIFEST,
];
