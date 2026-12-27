// SPDX-License-Identifier: MIT OR Apache-2.0
//! Register operations, priced receipts, inventory fulfilment and session reconciliation.
erp_sdk::addon!(
    name = "point_of_sale",
    exact_only = true,
    depends = [
        "base",
        "web",
        "product",
        "account",
        "stock",
        "hr",
        "promotion",
        "membership"
    ]
);
mod bundles;
mod checkout;
mod dashboard;
mod demo;
mod desktop;
mod events;
mod finance;
mod inventory;
mod models;
mod operations;
mod pricing;
mod provisioning;
mod receipt_links;
mod replay;
mod reviews;
mod rounding;
mod terminal;
mod wire;
mod wizards;
