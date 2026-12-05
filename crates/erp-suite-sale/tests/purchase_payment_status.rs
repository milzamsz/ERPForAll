// SPDX-License-Identifier: MIT OR Apache-2.0
//! The purchase payment status addon is declared on the purchase order with the fields its views
//! and the status rules use. The registry is built with the same addon closure the sales suite
//! installs, which already carries the purchase addons.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "integration assertions"
)]

#[test]
fn payment_status_fields_are_declared_on_the_purchase_order() {
    let registry = erp_sdk::RegistryBuilder::new([
        &erp_addon_base::ADDON,
        &erp_addon_barcodes::ADDON,
        &erp_addon_barcodes_gs1_nomenclature::ADDON,
        &erp_addon_uom::ADDON,
        &erp_addon_mail::ADDON,
        &erp_addon_product::ADDON,
        &erp_addon_product_mail::ADDON,
        &erp_addon_web::ADDON,
        &erp_addon_analytic::ADDON,
        &erp_addon_account::ADDON,
        &erp_addon_account_mail::ADDON,
        &erp_addon_reporting::ADDON,
        &erp_addon_stock::ADDON,
        &erp_addon_stock_account::ADDON,
        &erp_addon_valuation::ADDON,
        &erp_addon_stock_mail::ADDON,
        &erp_addon_sales_team::ADDON,
        &erp_addon_sale::ADDON,
        &erp_addon_sale_stock::ADDON,
        &erp_addon_purchase::ADDON,
        &erp_addon_purchase_mail::ADDON,
        &erp_addon_purchase_stock::ADDON,
        &erp_addon_purchase_payment_status::ADDON,
    ])
    .require_sql_objects([
        &erp_addon_account::reconcile::history_guard::MANIFEST,
        &erp_addon_stock::schema_guards::MANIFEST,
        &erp_addon_stock_account::history_guards::MANIFEST,
        &erp_addon_valuation::MANIFEST,
    ])
    .build()
    .expect("real linked registry");
    let order = registry
        .model("purchase.order")
        .expect("purchase.order is linked");
    for field in [
        "payment_status",
        "amount_billed",
        "amount_paid",
        "amount_due",
        "has_overdue",
        "oldest_due_date",
        "days_overdue",
    ] {
        let declared = order.field(field).expect("payment field is declared");
        assert!(declared.readonly, "{field} is computed, so read-only");
    }
}
