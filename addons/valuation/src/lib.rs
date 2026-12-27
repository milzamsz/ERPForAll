// SPDX-License-Identifier: MIT OR Apache-2.0
//! Optional inventory costing, journal publication and receipt admission.
use erp_sdk::sql_objects::SqlObjectManifest;

erp_sdk::addon!(
    name = "valuation",
    exact_only = true,
    depends = ["base", "account", "stock_account", "reporting"]
);

mod accounting_evidence;
mod adjustment;
mod batch;
mod billing;
pub mod costing;
mod evidence;
mod fiscal;
mod ledger;
pub mod lifecycle;
mod migrations;
mod product;
mod production;
mod profile;
mod publication;
mod receipt;
mod reconciliation;
mod reviews;
mod stock_report;
mod trade_match;
mod worksheet;

pub(crate) const KEY_LIMIT: &str = "valuation.max_admission_keys_per_unit";
pub(crate) const SOURCE_LIMIT: &str = "valuation.max_admission_source_rows";
pub(crate) const UNIT_LIMIT: &str = "valuation.unit_transaction_timeout_ms";

fn parameters() -> erp_sdk::Result<Vec<erp_sdk::settings::ParameterDecl>> {
    use erp_sdk::settings::ParameterDecl;
    Ok(vec![
        ParameterDecl::integer(
            KEY_LIMIT,
            "Valued products per stock operation",
            1000,
            (1, 10000),
        )?,
        ParameterDecl::integer(
            SOURCE_LIMIT,
            "Receipt source rows per valuation admission",
            10000,
            (1, 100000),
        )?,
        ParameterDecl::integer(
            UNIT_LIMIT,
            "Maximum valuation transaction duration (ms)",
            120000,
            (30001, 600000),
        )?,
    ])
}
erp_sdk::system_parameters!(parameters);

/// The addon declares no SQL object. Versions up to 1.6 installed the receipt admission
/// function; an upgrade drops it.
pub static MANIFEST: SqlObjectManifest =
    SqlObjectManifest::new("valuation", &[]).retired(&["admit"]);
