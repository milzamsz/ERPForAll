// SPDX-License-Identifier: MIT OR Apache-2.0
//! Values on the Stock Card. The card owns the rows, the paging and the quantities; this addon answers
//! what the rows are worth from the valuation journal (`stock.valuation.journal`), for stock managers
//! only, and only for the whole company: the journal has no location.

erp_sdk::addon!(
    name = "stock_card_account",
    depends = ["stock_card", "stock_account"]
);

mod values;
