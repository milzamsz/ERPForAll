// SPDX-License-Identifier: MIT OR Apache-2.0
//! Durable source documents, financial allocations and current open-layer projections.
use crate::accounting_evidence::EngineRow;
use erp_sdk::prelude::*;

#[model(
    name = "stock.cost.distribution", table = "stock_cost_distribution", description = "Inventory Cost Distribution", rec_name = "product_id", inherit = [EngineRow],
    company_access = direct(field = "company_id", branch = "exact", empty = "deny"),
    log_access = false,
    constraints = [
        ("_origin", "CHECK ((move_line_id IS NOT NULL) <> (adjustment_id IS NOT NULL))", "Each valuation has one stock or adjustment source."),
        ("_adjustment", "UNIQUE (adjustment_id)", "An adjustment can only be posted once."),
    ],
    unique_indexes = [("_stock_origin", "(move_line_id, serial_id, event, book_id) NULLS NOT DISTINCT WHERE move_line_id IS NOT NULL", "This stock operation has already been valued.")],
    indexes = [("_pool", "(company_id, book_id, product_id, cost_site_id, recognition_date, id)"), ("_origin_move", "(move_id, lot_id, id)"), ("_bill_receipt", "(company_id, purchase_line_id) WHERE purchase_line_id IS NOT NULL")],
)]
pub(crate) struct Distribution {
    /// Present only for an order-backed, deferred delivery. Sales is an optional addon.
    #[field(bigint, index = true)]
    sale_line_id: Option<erp_sdk::BigInt>,
    #[field(bigint)]
    sale_root_move_id: Option<erp_sdk::BigInt>,
    #[field(many2one, comodel = "account.account", ondelete = "restrict")]
    delivered_cogs_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "res.currency",
        ondelete = "restrict",
        string = "Transaction currency"
    )]
    transaction_currency_id: Option<RecId>,
    #[field(float, digits = 0, string = "Source amount in transaction currency")]
    transaction_amount: Decimal,
    #[field(float, digits = 0, string = "Transaction currency per company unit")]
    exchange_rate: Decimal,
    #[field(float, digits = 0, string = "Transaction currency rounding")]
    transaction_rounding: Decimal,
    #[field(
        many2one,
        comodel = "account.analytic.account",
        ondelete = "restrict",
        string = "Expense cost center"
    )]
    analytic_account_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "res.company",
        ondelete = "restrict",
        required = true
    )]
    company_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "stock.posting.book",
        ondelete = "restrict",
        required = true
    )]
    book_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "product.product",
        ondelete = "restrict",
        required = true
    )]
    product_id: Option<RecId>,
    #[field(many2one, comodel = "stock.warehouse", ondelete = "restrict")]
    site_id: Option<RecId>,
    #[field(many2one, comodel = "stock.warehouse", ondelete = "restrict")]
    cost_site_id: Option<RecId>,
    #[field(many2one, comodel = "stock.move", ondelete = "restrict")]
    move_id: Option<RecId>,
    #[field(many2one, comodel = "stock.move.line", ondelete = "restrict")]
    move_line_id: Option<RecId>,
    #[field(many2one, comodel = "stock.move.line.serial", ondelete = "restrict")]
    serial_id: Option<RecId>,
    #[field(many2one, comodel = "stock.lot", ondelete = "restrict")]
    lot_id: Option<RecId>,
    #[field(many2one, comodel = "stock.cost.adjustment", ondelete = "restrict")]
    adjustment_id: Option<RecId>,
    #[field(date, required = true)]
    recognition_date: Option<Date>,
    #[field(char, required = true)]
    event: Option<Arc<str>>,
    #[field(char, required = true)]
    method: Option<Arc<str>>,
    #[field(float, digits = 0, required = true)]
    quantity: Decimal,
    #[field(float, digits = 0, required = true)]
    value: Decimal,
    #[field(float, digits = 0, required = true)]
    source_value: Decimal,
    #[field(
        many2one,
        comodel = "res.currency",
        ondelete = "restrict",
        required = true
    )]
    currency_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "account.journal",
        ondelete = "restrict",
        required = true
    )]
    journal_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "account.account",
        ondelete = "restrict",
        required = true
    )]
    asset_account_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "account.account",
        ondelete = "restrict",
        string = "Counterpart account"
    )]
    counterpart_account_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "account.account",
        ondelete = "restrict",
        required = true
    )]
    grni_account_id: Option<RecId>,
    #[field(bigint)]
    purchase_line_id: erp_sdk::BigInt,
    #[field(
        many2one,
        comodel = "account.move",
        ondelete = "restrict",
        index = true
    )]
    account_move_id: Option<RecId>,
}

#[model(
    name = "stock.cost.allocation", table = "stock_cost_allocation", description = "Inventory Cost Allocation", rec_name = "product_id", inherit = [EngineRow],
    company_access = direct(field = "company_id", branch = "exact", empty = "deny"),
    log_access = false,
    constraints = [("_amounts", "CHECK (quantity>0 AND value>=0 AND distribution_id<>source_id)", "Invalid cost allocation.")],
    indexes = [("_source", "(source_id, kind, distribution_id)")],
)]
pub(crate) struct Allocation {
    /// Part of this return allocated to previously billed stock.
    #[field(float, digits = 0)]
    billed_quantity: Decimal,
    #[field(float, digits = 0)]
    billed_value: Decimal,
    #[field(float, digits = 0, string = "Amount returned in transaction currency")]
    transaction_amount: Decimal,
    #[field(float, digits = 0, string = "Original clearing value")]
    source_value: Decimal,
    #[field(
        many2one,
        comodel = "res.company",
        ondelete = "restrict",
        required = true
    )]
    company_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "product.product",
        ondelete = "restrict",
        required = true
    )]
    product_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "stock.cost.distribution",
        ondelete = "restrict",
        required = true
    )]
    distribution_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "stock.cost.distribution",
        ondelete = "restrict",
        required = true
    )]
    source_id: Option<RecId>,
    #[field(char, required = true)]
    kind: Option<Arc<str>>,
    #[field(float, digits = 0, required = true)]
    quantity: Decimal,
    #[field(float, digits = 0, required = true)]
    value: Decimal,
}

#[model(
    name = "stock.cost.open.layer", table = "stock_cost_open_layer", description = "Remaining Inventory Cost Layer", rec_name = "product_id", inherit = [EngineRow],
    company_access = direct(field = "company_id", branch = "exact", empty = "deny"),
    log_access = false,
    constraints = [("_source", "UNIQUE (source_id)", "A receipt already has a layer."), ("_balance", "CHECK (quantity>=0 AND value>=0 AND (quantity>0 OR value=0))", "Invalid remaining financial layer.")],
    indexes = [("_fifo", "(company_id, book_id, product_id, cost_site_id, source_id) WHERE quantity>0")],
)]
pub(crate) struct OpenLayer {
    #[field(
        many2one,
        comodel = "res.company",
        ondelete = "restrict",
        required = true
    )]
    company_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "stock.posting.book",
        ondelete = "restrict",
        required = true
    )]
    book_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "product.product",
        ondelete = "restrict",
        required = true
    )]
    product_id: Option<RecId>,
    #[field(many2one, comodel = "stock.warehouse", ondelete = "restrict")]
    cost_site_id: Option<RecId>,
    #[field(many2one, comodel = "stock.lot", ondelete = "restrict")]
    lot_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "stock.cost.distribution",
        ondelete = "restrict",
        required = true
    )]
    source_id: Option<RecId>,
    #[field(float, digits = 0, required = true)]
    quantity: Decimal,
    #[field(float, digits = 0, required = true)]
    value: Decimal,
}

#[model(
    name = "stock.cost.pool", table = "stock_cost_pool", description = "Current Inventory Cost Pool", rec_name = "product_id", inherit = [EngineRow],
    company_access = direct(field = "company_id", branch = "exact", empty = "deny"),
    log_access = false,
    constraints = [("_balance", "CHECK (quantity>=0 AND (method='periodic_average' OR (value>=0 AND (quantity>0 OR value=0))))", "Invalid financial stock balance.")],
    unique_indexes = [("_identity", "(company_id, book_id, product_id, cost_site_id) NULLS NOT DISTINCT", "This valuation unit already exists.")],
)]
pub(crate) struct CostPool {
    #[field(
        many2one,
        comodel = "account.account",
        ondelete = "restrict",
        required = true
    )]
    asset_account_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "res.company",
        ondelete = "restrict",
        required = true
    )]
    company_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "stock.posting.book",
        ondelete = "restrict",
        required = true
    )]
    book_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "product.product",
        ondelete = "restrict",
        required = true
    )]
    product_id: Option<RecId>,
    #[field(many2one, comodel = "stock.warehouse", ondelete = "restrict")]
    cost_site_id: Option<RecId>,
    #[field(float, digits = 0, required = true)]
    quantity: Decimal,
    #[field(float, digits = 0, required = true)]
    value: Decimal,
    #[field(date, required = true)]
    last_date: Option<Date>,
    #[field(char, required = true)]
    method: Option<Arc<str>>,
}
