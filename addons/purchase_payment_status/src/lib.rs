// SPDX-License-Identifier: MIT OR Apache-2.0
//! Payment status of purchase orders, derived from the posted vendor bills and credit notes
//! linked to each order. Accounting owns every document and payment; this addon only reads them.

erp_sdk::addon!(
    name = "purchase_payment_status",
    depends = ["base", "web", "purchase", "account"]
);

pub mod order;
pub mod status;
