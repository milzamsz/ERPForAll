// SPDX-License-Identifier: MIT OR Apache-2.0
//! Source documents of the expense ledger. All settlement amounts use the company currency.
use crate::MailThread;
use erp_sdk::prelude::*;

#[model(name = "hr.expense.category", description = "Expense category", company_access = direct(field = "company_id", branch = "exact", empty = "deny"), check_company_auto = true)]
pub struct Category {
    #[field(char, required, string = "Description")]
    pub name: Option<Arc<str>>,
    #[field(
        many2one,
        comodel = "res.company",
        ondelete = "restrict",
        required,
        string = "Company"
    )]
    pub company_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "account.journal",
        ondelete = "restrict",
        required,
        check_company = true,
        string = "Expense journal"
    )]
    pub journal_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "account.account",
        ondelete = "restrict",
        required,
        check_company = true,
        string = "Expense account"
    )]
    pub account_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "account.account",
        ondelete = "restrict",
        check_company = true,
        string = "Recoverable input tax account"
    )]
    pub tax_account_id: Option<RecId>,
    /// The receipt supplies the amount. The purchase tax identifies it on the tax report.
    #[field(many2one, comodel = "account.tax", ondelete = "restrict", check_company = true,
        domain = [("type_tax_use", "=", "purchase")], string = "Purchase tax for reporting")]
    pub purchase_tax_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "account.account",
        ondelete = "restrict",
        required,
        check_company = true,
        string = "Employee payable account"
    )]
    pub payable_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "account.account",
        ondelete = "restrict",
        required,
        check_company = true,
        string = "Company card or cash clearing account"
    )]
    pub clearing_id: Option<RecId>,
    #[field(boolean, default = true, string = "Receipt required")]
    pub requires_receipt: bool,
    #[field(boolean, default = true, string = "Active")]
    pub active: bool,
}

#[model(name = "hr.expense", description = "Expense", company_access = direct(field = "company_id", branch = "exact", empty = "deny"), inherit = [MailThread], check_company_auto = true, order = "date desc, id desc", indexes = [("_company_date_state","(company_id,date,state)")], constraints = [("_amounts","CHECK(amount_total >= 0 AND recoverable_tax >= 0 AND recoverable_tax <= amount_total)","Recoverable tax cannot exceed the receipt total.")])]
pub struct Expense {
    #[field(boolean, readonly, copy = false, string = "Has approval history")]
    pub has_approval: bool,
    #[field(
        boolean,
        readonly,
        compute = "_approval_visible",
        string = "Can view approval history"
    )]
    pub approval_visible: bool,
    #[field(boolean, compute = "_review_roles", string = "May submit")]
    pub may_submit: bool,
    #[field(boolean, compute = "_review_roles", string = "May review")]
    pub may_review: bool,
    #[field(
        text,
        compute = "_duplicate_warning",
        compute_sudo = false,
        readonly,
        string = "Possible duplicate"
    )]
    pub duplicate_warning: Option<Arc<str>>,
    #[field(
        monetary,
        currency_field = "company_currency_id",
        compute = "_outstanding",
        string = "To reimburse"
    )]
    pub outstanding: Decimal,
    #[field(char, required, string = "Description")]
    pub name: Option<Arc<str>>,
    #[field(date, required, string = "Date")]
    pub date: Option<Date>,
    #[field(
        many2one,
        comodel = "hr.employee",
        ondelete = "restrict",
        required,
        check_company = true,
        string = "Employee"
    )]
    pub employee_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "res.company",
        ondelete = "restrict",
        required,
        readonly,
        string = "Company"
    )]
    pub company_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "res.currency",
        ondelete = "restrict",
        related = "company_id.currency_id",
        store = true,
        readonly,
        string = "Company currency"
    )]
    pub company_currency_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "hr.department",
        ondelete = "restrict",
        related = "employee_id.department_id",
        store = true,
        readonly,
        string = "Department"
    )]
    pub department_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "hr.expense.category",
        ondelete = "restrict",
        required,
        check_company = true,
        string = "Category"
    )]
    pub category_id: Option<RecId>,
    #[field(char, string = "Merchant")]
    pub merchant: Option<Arc<str>>,
    #[field(
        many2one,
        comodel = "res.currency",
        ondelete = "restrict",
        required,
        string = "Receipt currency"
    )]
    pub currency_id: Option<RecId>,
    #[field(monetary, currency_field = "currency_id", string = "Receipt total")]
    pub amount_total: Decimal,
    #[field(
        monetary,
        currency_field = "company_currency_id",
        readonly,
        copy = false,
        string = "Submitted gross in company currency"
    )]
    pub submitted_amount: Decimal,
    #[field(
        monetary,
        currency_field = "currency_id",
        string = "Recoverable tax included"
    )]
    pub recoverable_tax: Decimal,
    #[field(selection, required, default = "employee", selection = [("employee","Employee"),("company","Company")], string = "Paid by")]
    pub paid_by: Option<Arc<str>>,
    #[field(
        many2one,
        comodel = "hr.expense.advance",
        ondelete = "restrict",
        check_company = true,
        string = "Travel advance"
    )]
    pub advance_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "project.project",
        ondelete = "restrict",
        check_company = true,
        string = "Project"
    )]
    pub project_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "account.analytic.account",
        ondelete = "restrict",
        check_company = true,
        string = "Cost center"
    )]
    pub center_id: Option<RecId>,
    #[field(json, string = "Analytic distribution")]
    pub analytic_distribution: Option<erp_sdk::serde_json::Value>,
    #[field(
        one2many,
        comodel = "hr.expense.split",
        inverse_name = "expense_id",
        string = "Distribute net cost"
    )]
    pub split_ids: Vec<RecId>,
    #[field(boolean, string = "Bill customer")]
    pub billable: bool,
    #[field(binary, string = "Receipt")]
    pub receipt: Option<Blob>,
    #[field(char, string = "Receipt filename")]
    pub receipt_name: Option<Arc<str>>,
    #[field(text, string = "Reason for returning")]
    pub return_reason: Option<Arc<str>>,
    #[field(selection, required, readonly, copy = false, default = "draft", tracking = true, selection = [("draft", "Draft"), ("submitted", "Awaiting review"), ("approved", "Awaiting Finance"), ("posted", "Posted"), ("reversed", "Reversed")], string = "Status")]
    pub state: Option<Arc<str>>,
    #[field(
        many2one,
        comodel = "res.users",
        ondelete = "restrict",
        copy = false,
        readonly,
        string = "Approved by"
    )]
    pub approved_by: Option<RecId>,
    #[field(
        many2one,
        comodel = "res.users",
        ondelete = "restrict",
        copy = false,
        readonly,
        string = "Posted by"
    )]
    pub posted_by: Option<RecId>,
    #[field(
        many2one,
        comodel = "account.move",
        ondelete = "restrict",
        copy = false,
        readonly,
        string = "Journal entry"
    )]
    pub move_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "account.move",
        ondelete = "restrict",
        copy = false,
        readonly,
        string = "Reversal entry"
    )]
    pub reversal_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "account.move.line",
        ondelete = "restrict",
        readonly,
        copy = false,
        string = "Reimbursement journal item"
    )]
    pub payable_line_id: Option<RecId>,
    #[field(
        monetary,
        currency_field = "company_currency_id",
        readonly,
        copy = false,
        string = "Posted net expense"
    )]
    pub booked_cost: Decimal,
    #[field(
        monetary,
        currency_field = "company_currency_id",
        readonly,
        copy = false,
        string = "Posted recoverable tax"
    )]
    pub booked_tax: Decimal,
    #[field(char, readonly, copy = false, string = "Posting exchange rate")]
    pub exchange_factor: Option<Arc<str>>,
    #[field(
        one2many,
        comodel = "hr.expense.settlement",
        inverse_name = "expense_id",
        string = "Reimbursements"
    )]
    pub settlement_ids: Vec<RecId>,
}

#[model(name = "hr.expense.split", description = "Expense allocation", company_access = direct(field="company_id",branch="exact",empty="deny",parent="expense_id"), check_company_auto = true, constraints = [("_pct","CHECK(percent > 0 AND percent <= 100)","Enter a percentage between zero and one hundred."),("_center","UNIQUE(expense_id, center_id)","Use one allocation per cost center.")])]
pub struct Split {
    #[field(
        many2one,
        comodel = "hr.expense",
        ondelete = "restrict",
        required,
        string = "Expense"
    )]
    pub expense_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "res.company",
        ondelete = "restrict",
        related = "expense_id.company_id",
        store = true,
        readonly,
        string = "Company"
    )]
    pub company_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "account.analytic.account",
        ondelete = "restrict",
        required,
        check_company = true,
        string = "Cost center"
    )]
    pub center_id: Option<RecId>,
    #[field(float, digits = (9,4), required, string = "Percentage")]
    pub percent: Decimal,
}

#[model(name = "hr.expense.advance", description = "Travel advance", company_access = direct(field = "company_id", branch = "exact", empty = "deny"), inherit = [MailThread], check_company_auto = true, order = "date desc, id desc", constraints = [("_positive","CHECK(amount > 0)","Enter a positive advance.")])]
pub struct Advance {
    #[field(
        monetary,
        currency_field = "company_currency_id",
        compute = "_balance",
        string = "Unsettled amount"
    )]
    pub available_balance: Decimal,
    #[field(integer, compute = "_balance", string = "Days outstanding")]
    pub age_days: i32,
    #[field(char, required, string = "Description")]
    pub name: Option<Arc<str>>,
    #[field(date, required, string = "Date")]
    pub date: Option<Date>,
    #[field(
        many2one,
        comodel = "hr.employee",
        ondelete = "restrict",
        required,
        check_company = true,
        string = "Employee"
    )]
    pub employee_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "res.company",
        ondelete = "restrict",
        required,
        readonly,
        string = "Company"
    )]
    pub company_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "res.currency",
        ondelete = "restrict",
        related = "company_id.currency_id",
        store = true,
        readonly,
        string = "Company currency"
    )]
    pub company_currency_id: Option<RecId>,
    #[field(
        monetary,
        currency_field = "company_currency_id",
        required,
        string = "Advance amount"
    )]
    pub amount: Decimal,
    #[field(
        many2one,
        comodel = "account.journal",
        ondelete = "restrict",
        required,
        check_company = true,
        string = "Bank or cash journal"
    )]
    pub journal_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "account.account",
        ondelete = "restrict",
        required,
        check_company = true,
        string = "Reconcilable employee advance asset"
    )]
    pub asset_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "account.account",
        ondelete = "restrict",
        required,
        check_company = true,
        string = "Disbursement account"
    )]
    pub liquidity_id: Option<RecId>,
    #[field(selection, required, readonly, copy = false, default = "draft", tracking = true, selection = [("draft", "Draft"), ("issued", "Issued"), ("reversed","Reversed")], string = "Status")]
    pub state: Option<Arc<str>>,
    #[field(
        many2one,
        comodel = "account.move",
        ondelete = "restrict",
        copy = false,
        readonly,
        string = "Journal entry"
    )]
    pub move_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "account.move",
        ondelete = "restrict",
        copy = false,
        readonly,
        string = "Reversal entry"
    )]
    pub reversal_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "account.move.line",
        ondelete = "restrict",
        readonly,
        copy = false,
        string = "Advance journal item"
    )]
    pub asset_line_id: Option<RecId>,
    #[field(
        one2many,
        comodel = "hr.expense",
        inverse_name = "advance_id",
        string = "Applied receipts"
    )]
    pub expense_ids: Vec<RecId>,
    #[field(
        one2many,
        comodel = "hr.expense.settlement",
        inverse_name = "advance_id",
        string = "Cash returns"
    )]
    pub settlement_ids: Vec<RecId>,
}

#[model(name = "hr.expense.settlement", description = "Expense payment", company_access = direct(field = "company_id", branch = "exact", empty = "deny"), inherit = [MailThread], check_company_auto = true, constraints = [("_source","CHECK (num_nonnulls(expense_id, advance_id) = 1)","Choose exactly one expense to reimburse or advance to return."),("_positive","CHECK(amount > 0)","Enter a positive payment amount.")])]
pub struct Settlement {
    #[field(boolean, compute = "_review_controls", compute_sudo = false, readonly)]
    pub review_enabled: bool,
    #[field(boolean, compute = "_review_controls", compute_sudo = false, readonly)]
    pub approval_visible: bool,
    #[field(boolean, compute = "_review_controls", compute_sudo = false, readonly)]
    pub may_review: bool,
    #[field(boolean, compute = "_review_controls", compute_sudo = false, readonly)]
    pub may_withdraw: bool,
    #[field(char, required, string = "Description")]
    pub name: Option<Arc<str>>,
    #[field(date, required, string = "Date")]
    pub date: Option<Date>,
    #[field(
        many2one,
        comodel = "res.company",
        ondelete = "restrict",
        required,
        string = "Company"
    )]
    pub company_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "res.currency",
        ondelete = "restrict",
        related = "company_id.currency_id",
        store = true,
        readonly,
        string = "Company currency"
    )]
    pub company_currency_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "hr.expense",
        ondelete = "restrict",
        check_company = true,
        string = "Expense to reimburse"
    )]
    pub expense_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "hr.expense.advance",
        ondelete = "restrict",
        check_company = true,
        string = "Advance to refund"
    )]
    pub advance_id: Option<RecId>,
    #[field(
        monetary,
        currency_field = "company_currency_id",
        required,
        string = "Amount"
    )]
    pub amount: Decimal,
    #[field(
        many2one,
        comodel = "account.journal",
        ondelete = "restrict",
        required,
        check_company = true,
        string = "Payment journal"
    )]
    pub journal_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "account.account",
        ondelete = "restrict",
        required,
        check_company = true,
        string = "Bank or cash account"
    )]
    pub liquidity_id: Option<RecId>,
    #[field(selection, required, readonly, copy = false, default = "draft", tracking = true, selection = [("draft", "Draft"), ("submitted", "Awaiting review"), ("posted", "Posted"), ("reversed","Reversed")], string = "Status")]
    pub state: Option<Arc<str>>,
    #[field(
        many2one,
        comodel = "account.move",
        ondelete = "restrict",
        copy = false,
        readonly,
        string = "Journal entry"
    )]
    pub move_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "account.move",
        ondelete = "restrict",
        copy = false,
        readonly,
        string = "Reversal entry"
    )]
    pub reversal_id: Option<RecId>,
}

#[model(
    name = "hr.expense.preview",
    description = "Expense posting preview",
    kind = "transient",
    transient_max_age_seconds = 900
)]
pub struct Preview {
    #[field(text, readonly, string = "Journal preview")]
    pub summary: Option<Arc<str>>,
}

/// One posted expense item in company currency, including the negative item of a reversal.
#[model(name="hr.expense.posting",description="Posted expense analysis",order="date desc, id desc",company_access=direct(field="company_id",branch="exact",empty="deny",parent="expense_id"),constraints=[("_journal_item","UNIQUE(item_id)","Each journal item can appear only once.")])]
pub struct Posting {
    #[field(
        many2one,
        comodel = "hr.expense",
        required,
        ondelete = "restrict",
        readonly,
        string = "Expense"
    )]
    pub expense_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "account.move.line",
        required,
        ondelete = "restrict",
        readonly,
        string = "Journal item"
    )]
    pub item_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "account.move",
        related = "item_id.move_id",
        store = true,
        string = "Journal entry"
    )]
    pub move_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "res.company",
        related = "item_id.company_id",
        store = true,
        string = "Company"
    )]
    pub company_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "res.currency",
        related = "item_id.company_currency_id",
        string = "Currency"
    )]
    pub currency_id: Option<RecId>,
    #[field(
        date,
        related = "item_id.date",
        store = true,
        string = "Accounting date"
    )]
    pub date: Option<Date>,
    #[field(
        monetary,
        related = "item_id.balance",
        currency_field = "currency_id",
        store = true,
        string = "Posted expense"
    )]
    pub actual: Decimal,
    #[field(
        many2one,
        comodel = "hr.employee",
        related = "expense_id.employee_id",
        store = true,
        string = "Employee"
    )]
    pub employee_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "hr.department",
        ondelete = "restrict",
        readonly,
        string = "Department at posting"
    )]
    pub department_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "hr.expense.category",
        related = "expense_id.category_id",
        store = true,
        string = "Category"
    )]
    pub category_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "project.project",
        related = "expense_id.project_id",
        store = true,
        string = "Project"
    )]
    pub project_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "account.analytic.account",
        related = "item_id.analytic_account_id",
        store = true,
        string = "Cost center"
    )]
    pub center_id: Option<RecId>,
    #[field(
        json,
        related = "item_id.analytic_distribution",
        store,
        readonly,
        string = "Analytic distribution"
    )]
    pub analytic_distribution: Option<erp_sdk::serde_json::Value>,
}
