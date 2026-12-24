// SPDX-License-Identifier: MIT OR Apache-2.0
use crate::accounting_evidence::EngineRow;
use erp_sdk::prelude::*;

/// Positive quantities move cost to COGS. Negative quantities release an estimate or
/// reverse a billed unit. A zero-quantity row records a later cost restatement.
#[model(
    name = "stock.cost.sale.clearing",
    description = "Delivered inventory clearing",
    rec_name = "invoice_id",
    inherit = [EngineRow],
    log_access = false,
    company_access = direct(field = "company_id", branch = "exact", empty = "deny"),
    indexes = [
        ("_source", "(company_id, book_id, root_move_id, product_id) WHERE NOT retired"),
        ("_delivery", "(distribution_id) WHERE NOT retired"),
        ("_invoice", "(invoice_id, invoice_line_id) WHERE NOT retired"),
        ("_voucher", "(account_move_id)"),
        ("_reversal", "(reversal_id)")
    ]
)]
struct SaleClearing {
    #[field(
        many2one,
        comodel = "res.company",
        required = true,
        ondelete = "restrict"
    )]
    company_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "stock.posting.book",
        required = true,
        ondelete = "restrict"
    )]
    book_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "product.product",
        required = true,
        ondelete = "restrict"
    )]
    product_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "stock.move",
        required = true,
        ondelete = "restrict"
    )]
    root_move_id: Option<RecId>,
    #[field(bigint, required = true)]
    sale_line_id: erp_sdk::BigInt,
    // The numerical source IDs survive an authorized reset and deletion of a draft item.
    #[field(bigint, required = true)]
    invoice_id: erp_sdk::BigInt,
    #[field(bigint, required = true)]
    invoice_line_id: erp_sdk::BigInt,
    #[field(bigint)]
    original_line_id: Option<erp_sdk::BigInt>,
    #[field(many2one, comodel = "stock.picking", ondelete = "restrict")]
    return_id: Option<RecId>,
    #[field(many2one, comodel = "stock.cost.distribution", ondelete = "restrict")]
    distribution_id: Option<RecId>,
    #[field(many2one, comodel = "stock.lot", ondelete = "restrict")]
    lot_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "account.account",
        required = true,
        ondelete = "restrict"
    )]
    interim_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "account.account",
        required = true,
        ondelete = "restrict"
    )]
    cogs_id: Option<RecId>,
    #[field(many2one, comodel = "account.analytic.account", ondelete = "restrict")]
    analytic_account_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "account.journal",
        required = true,
        ondelete = "restrict"
    )]
    journal_id: Option<RecId>,
    #[field(many2one, comodel = "account.move", ondelete = "restrict")]
    account_move_id: Option<RecId>,
    #[field(many2one, comodel = "account.move", ondelete = "restrict")]
    reversal_id: Option<RecId>,
    #[field(boolean, required = true, default = false)]
    retired: bool,
    #[field(date, required = true)]
    recognition_date: Option<Date>,
    #[field(float, digits = 0, required = true)]
    quantity: Decimal,
    #[field(float, digits = 0, required = true)]
    value: Decimal,
}
