// SPDX-License-Identifier: MIT OR Apache-2.0
use crate::accounting_evidence::EngineRow;
use erp_sdk::prelude::*;

/// Common version fields. Dated account changes are resolved from immutable snapshots.
#[model(
    name = "stock.posting.version",
    kind = "abstract",
    description = "Dated inventory posting configuration"
)]
pub(super) struct PostingVersion {
    #[field(char, required = true)]
    pub name: Option<Arc<str>>,
    #[field(
        many2one,
        comodel = "res.company",
        ondelete = "restrict",
        required = true,
        string = "Company"
    )]
    pub company_id: Option<RecId>,
    #[field(date, required = true, string = "Effective from")]
    pub effective_from: Option<Date>,
    #[field(date, string = "Through (inclusive)")]
    pub effective_to: Option<Date>,
    #[field(boolean, default = false, copy = false, string = "Published")]
    pub published: bool,
    #[field(
        many2one,
        comodel = "account.journal",
        ondelete = "restrict",
        check_company = true,
        string = "Inventory journal"
    )]
    pub journal_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "account.account",
        ondelete = "restrict",
        check_company = true,
        string = "Inventory asset"
    )]
    pub asset_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "account.account",
        ondelete = "restrict",
        check_company = true,
        string = "Goods received not invoiced"
    )]
    pub grni_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "account.account",
        ondelete = "restrict",
        check_company = true,
        string = "Cost of goods sold"
    )]
    pub cogs_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "account.account",
        ondelete = "restrict",
        check_company = true,
        string = "Stock Interim (Delivered)"
    )]
    pub delivered_interim_id: Option<RecId>,
    #[field(date, copy = false, string = "Account changes from")]
    pub change_from: Option<Date>,
    #[field(text, copy = false, string = "Reason for published change")]
    pub change_reason: Option<Arc<str>>,
    #[field(
        many2one,
        comodel = "account.account",
        ondelete = "restrict",
        check_company = true,
        string = "Inventory gains and losses"
    )]
    pub adjustment_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "account.account",
        ondelete = "restrict",
        check_company = true,
        string = "Cost variance"
    )]
    pub variance_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "account.account",
        ondelete = "restrict",
        check_company = true,
        string = "Write-down expense"
    )]
    pub nrv_expense_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "account.account",
        ondelete = "restrict",
        check_company = true,
        string = "Inventory valuation allowance"
    )]
    pub nrv_allowance_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "account.account",
        ondelete = "restrict",
        check_company = true,
        string = "Opening balance offset"
    )]
    pub opening_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "account.account",
        ondelete = "restrict",
        check_company = true,
        string = "Work in progress"
    )]
    pub wip_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "account.account",
        ondelete = "restrict",
        check_company = true,
        string = "Landed cost clearing"
    )]
    pub landed_cost_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "account.analytic.account",
        ondelete = "restrict",
        check_company = true,
        string = "Expense analytic account"
    )]
    pub analytic_account_id: Option<RecId>,
    #[field(selection, selection = [("standard","Standard cost"),("average","Moving average"),("fifo","FIFO"),("specific","Specific identification"),("periodic_average","Periodic weighted average")], string = "Cost method")]
    pub method: Option<Arc<str>>,
}

#[model(name = "stock.posting.book", inherit = [PostingVersion], description = "Inventory posting book", order = "effective_from desc, id desc", check_company_auto = true,
    company_access = direct(field = "company_id", branch = "exact", empty = "deny"),
    constraints = [
        ("_valid_dates", "CHECK(effective_to IS NULL OR effective_to >= effective_from)", "The end date must follow the start date."),
        ("_queue_purpose", "CHECK(NOT post_async OR purpose='primary')", "Only a primary inventory book can queue a general ledger posting."),
        ("_published_defaults", "CHECK(NOT published OR (method IS NOT NULL AND journal_id IS NOT NULL AND asset_id IS NOT NULL AND grni_id IS NOT NULL AND cogs_id IS NOT NULL AND adjustment_id IS NOT NULL AND (method <> 'standard' OR variance_id IS NOT NULL)))", "Complete the inventory journal and account defaults before publishing.")
    ], indexes = [("_effective", "(company_id, purpose, effective_from) WHERE published")])]
pub(super) struct PostingBook {
    #[field(selection, selection = [("primary", "Primary general ledger"), ("shadow", "Parallel management ledger"), ("simulation", "What-if simulation")], default = "primary", required = true)]
    pub purpose: Option<Arc<str>>,
    #[field(date, string = "Recognise sales costs on invoices from")]
    pub delivered_interim_from: Option<Date>,
    #[field(
        one2many,
        comodel = "stock.posting.revision",
        inverse_name = "book_id",
        readonly = true,
        copy = false,
        string = "Configuration history"
    )]
    pub revision_ids: Vec<RecId>,
    #[field(
        text,
        compute = "_account_guidance",
        string = "Optional accounts and operations"
    )]
    pub account_guidance: Option<Arc<str>>,
    #[field(
        text,
        compute = "_delivered_balance",
        compute_sudo = false,
        groups = "account.group_account_readonly",
        string = "Stock Interim (Delivered) by sales order line in book currency"
    )]
    pub delivered_balance: Option<Arc<str>>,
    #[field(selection, selection = [("company", "Company and product"), ("site", "Company, warehouse and product")], default = "company", required = true, string = "Cost pool")]
    pub cost_scope: Option<Arc<str>>,
    #[field(boolean, default = false, string = "Opening stock has been reconciled")]
    pub opening_reviewed: bool,
    /// The financial worker posts committed primary distributions in order.
    #[field(boolean, default = false, string = "Queue general ledger posting")]
    pub post_async: bool,
    #[field(
        one2many,
        comodel = "stock.posting.rule",
        inverse_name = "book_id",
        string = "Posting rules"
    )]
    pub rule_ids: Vec<RecId>,
}

#[model(name = "stock.posting.class", description = "Inventory valuation class", check_company_auto = true, company_access = direct(field = "company_id", branch = "exact", empty = "deny"), constraints = [("_class", "UNIQUE(company_id,name)", "A valuation class with this name already exists in this company.")])]
pub(super) struct PostingClass {
    #[field(char, required = true, string = "Valuation class")]
    pub name: Option<Arc<str>>,
    #[field(
        many2one,
        comodel = "res.company",
        ondelete = "restrict",
        required = true,
        string = "Company"
    )]
    pub company_id: Option<RecId>,
}

#[model(name = "stock.posting.rule", inherit = [PostingVersion], description = "Inventory posting rule", order = "effective_from desc, id desc", check_company_auto = true,
    company_access = direct(field = "company_id", branch = "exact", empty = "deny"),
    constraints = [
        ("_scope", "CHECK(num_nonnulls(variant_id,template_id,category_id,class_id) <= 1)", "Choose only one product, variant, category or valuation class."),
        ("_assignment", "CHECK(assign_class_id IS NULL OR (class_id IS NULL AND num_nonnulls(variant_id,template_id,category_id)=1 AND site_id IS NULL AND event IS NULL))", "Assign a valuation class to a product, variant or category across all operations."),
        ("_journal_scope", "CHECK(journal_id IS NULL OR num_nonnulls(variant_id,template_id,category_id,class_id)=0)", "Override the journal by site or event. Set accounts on product rules."),
        ("_method_scope", "CHECK(method IS NULL OR (site_id IS NULL AND event IS NULL))", "The costing method must apply consistently to all movements of the product."),
        ("_valid_dates", "CHECK(effective_to IS NULL OR effective_to >= effective_from)", "The end date must follow the start date."),
        ("_has_effect", "CHECK(NOT published OR num_nonnulls(assign_class_id, journal_id, asset_id, grni_id, cogs_id, adjustment_id, variance_id, nrv_expense_id, nrv_allowance_id, opening_id, wip_id, landed_cost_id, delivered_interim_id, analytic_account_id, method)>0)", "Set at least one override before publishing.")
    ], indexes = [("_effective", "(book_id,effective_from) WHERE published")])]
pub(super) struct PostingRule {
    #[field(
        many2one,
        comodel = "stock.posting.book",
        ondelete = "restrict",
        check_company = true,
        required = true,
        string = "Posting book"
    )]
    pub book_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "product.product",
        ondelete = "restrict",
        check_company = true,
        string = "Variant"
    )]
    pub variant_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "product.template",
        ondelete = "restrict",
        check_company = true,
        string = "Product"
    )]
    pub template_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "product.category",
        ondelete = "restrict",
        check_company = true,
        string = "Category and its children"
    )]
    pub category_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "stock.posting.class",
        ondelete = "restrict",
        check_company = true,
        string = "Valuation class"
    )]
    pub class_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "stock.posting.class",
        ondelete = "restrict",
        check_company = true,
        string = "Assign valuation class"
    )]
    pub assign_class_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "stock.warehouse",
        ondelete = "restrict",
        check_company = true,
        string = "Warehouse"
    )]
    pub site_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "stock.location",
        ondelete = "restrict",
        check_company = true,
        string = "Inventory loss location"
    )]
    pub loss_location_id: Option<RecId>,
    #[field(
        one2many,
        comodel = "stock.posting.revision",
        inverse_name = "rule_id",
        readonly = true,
        copy = false,
        string = "Configuration history"
    )]
    pub revision_ids: Vec<RecId>,
    #[field(
        boolean,
        readonly = true,
        copy = false,
        default = false,
        string = "Retired vendor bill rule — use the receipt accounts"
    )]
    pub retired_vendor_bill: bool,
    #[field(selection, selection = [("receipt","Supplier receipt"),("delivery","Customer delivery"),("customer_return","Customer return"),("vendor_return","Vendor return"),("inventory_gain","Inventory gain"),("inventory_loss","Inventory loss"),("opening","Opening balance"),("standard_revaluation","Standard revaluation"),("period_close","Period close"),("transit","Transfer"),("nrv","Net realisable value"),("landed_cost","Landed cost"),("production_receipt","Production receipt"),("production_issue","Production issue")], string="Operation")]
    pub event: Option<Arc<str>>,
    #[field(text, required = true, string = "Reason for override")]
    pub reason: Option<Arc<str>>,
}

// The decision to expense stock or admit it to the inventory subledger must use the
// same committed policy as the physical posting and any concurrent cutover.
#[model(name="stock.posting.epoch", inherit=[EngineRow], description="Inventory policy concurrency marker", log_access=false,
    company_access=direct(field="company_id",branch="exact",empty="deny"),
    constraints=[("_slot", "UNIQUE(company_id,slot)", "One inventory policy marker exists per company and slot.")])]
pub(super) struct PostingEpoch {
    #[field(
        many2one,
        comodel = "res.company",
        required = true,
        ondelete = "cascade"
    )]
    pub company_id: Option<RecId>,
    #[field(integer, required = true)]
    pub slot: i32,
    #[field(bigint, required = true)]
    pub revision: erp_sdk::BigInt,
}
