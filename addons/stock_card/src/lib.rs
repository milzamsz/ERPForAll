// SPDX-License-Identifier: MIT OR Apache-2.0
//! Stock card: for one company and period, every product's opening balance, each done move in or out
//! of a chosen scope (all internal and transit locations, one warehouse, or one location) with a
//! running balance, and the closing balance. Quantities only; an addon that values the card plugs into
//! [`values`] (see `stock_card_account`).
//!
//! The card is a native provider of the `reporting` engine (`stock_card.stock_card`) so the engine
//! gives it the date range, unfolding, paging, search, drill-down and PDF/XLSX export. A small
//! transient wizard ([`wizard`]) carries the scope options, because the report screen has no generic
//! UI for provider options.

erp_sdk::addon!(
    name = "stock_card",
    depends = ["base", "stock", "reporting"]
);

pub mod provider;
pub mod scope;
pub mod values;
pub mod wizard;

#[doc(hidden)]
pub use erp_sdk::__private::linkme as __linkme;
