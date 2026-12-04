// SPDX-License-Identifier: MIT OR Apache-2.0
//! The payment fields are declared on the sales order with the types the views and the status
//! rules expect. Behaviour is checked by the pure tests in `src/status.rs` and by the database
//! suite in `crates/erp-suite-sale`.
#![allow(clippy::unwrap_used, clippy::expect_used, reason = "tests")]

#[test]
fn payment_fields_are_declared_on_the_sales_order() {
    let registry = erp_sdk::RegistryBuilder::new([
        &erp_addon_base::ADDON,
        &erp_addon_sale::ADDON,
        &erp_addon_account::ADDON,
        &erp_addon_sale_payment_status::ADDON,
    ])
    .build()
    .expect("real linked registry");
    let order = registry.model("sale.order").expect("sale.order is linked");
    for field in [
        "payment_status",
        "amount_invoiced",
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
