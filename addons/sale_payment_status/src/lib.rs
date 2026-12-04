// SPDX-License-Identifier: MIT OR Apache-2.0
//! Payment status of sales orders, derived from the posted customer invoices and credit notes
//! linked to each order. Accounting owns every document and payment; this addon only reads them.

erp_sdk::addon!(
    name = "sale_payment_status",
    depends = ["base", "web", "sale", "account"]
);

pub mod order;
pub mod status;
