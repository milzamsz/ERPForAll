// SPDX-License-Identifier: MIT OR Apache-2.0
//! Addon `account` for ERPForAll: the accounting application.
//! This file holds only the declaration and, later, sorted `mod` lines; one directory per slice family.

erp_sdk::addon!(
    name = "account",
    depends = ["base", "web", "product", "analytic"],
    exact_only = true
);

erp_sdk::monthly_table!(
    "account.move",
    "date",
    columns = ["full_reversal_of_id", "state"],
    globals = ["account_move_full_reversal"],
);
erp_sdk::monthly_table!(
    "account.move.line",
    "date",
    columns = ["bill_source_line_id", "dimension_set_id"],
    globals = ["account_move_line_bill_source_set"],
);

/// Feature group enabling Cost Center & Profit Center Controlling menus and fields.
pub const COST_CENTER_GROUP: &str = "account.group_cost_center_controlling";
/// Feature group enabling Fixed Assets & Construction in Progress (CIP) menus and fields.
pub const ASSET_CIP_GROUP: &str = "account.group_asset_cip";
/// Feature group enabling Advanced Budgeting & Availability Control (AVC) menus and fields.
pub const BUDGET_AVC_GROUP: &str = "account.group_budget_avc";
/// Feature group enabling Group Financial Statement Consolidation menus and fields.
pub const CONSOLIDATION_GROUP: &str = "account.group_group_consolidation";

pub mod feature_gates;
pub use feature_gates::require_feature;
mod accounting_feature;
pub mod asset;
mod assistant_skills;
pub mod bank;
mod bill_allocation;
mod bill_editor;
pub mod budget;
pub mod company;
pub mod consolidation;
pub mod controlling;
mod costing;
pub mod fiscal;
pub mod followup;
pub mod fpos;
mod history_entry;
pub mod invoice;
pub mod journal;
pub mod ledger;
mod ledger_reporting;
pub mod locking;
pub mod mapping;
pub mod moves;
pub mod numbering;
pub mod order_payment;
mod partner_control;
pub mod partner_rank;
pub mod payment;
pub mod payterm;
mod product_accounts;
pub mod reconcile;
pub mod recurring;
mod res_groups;
pub mod revaluation;

mod settings_migration;
pub mod smart_buttons;
pub mod tax;

erp_sdk::mcp_business_model!(
    "account.move",
    [
        "id",
        "name",
        "date",
        "state",
        "move_type",
        "company_id",
        "currency_id",
        "partner_id",
        "amount_total",
        "amount_residual",
        "invoice_date",
        "payment_state"
    ],
    [],
    []
);

erp_sdk::mcp_business_model!(
    "account.move.line",
    [
        "id",
        "name",
        "date",
        "move_id",
        "company_id",
        "currency_id",
        "company_currency_id",
        "debit",
        "credit",
        "balance",
        "amount_currency"
    ],
    [],
    []
);
