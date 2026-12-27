// SPDX-License-Identifier: MIT OR Apache-2.0
use erp_sdk::prelude::*;

erp_sdk::model_ref!(pub Run = "hr.payslip.run");
erp_sdk::model_ref!(pub Slip = "hr.payslip");
erp_sdk::model_ref!(pub Move = "account.move");

#[model(name="hr.payroll.book",description="Payroll journal configuration",
 check_company_auto=true, company_access=direct(field="company_id",branch="exact",empty="deny"),
 constraints=[("_company","UNIQUE(company_id)","Configure one payroll journal per company.")])]
pub struct Book {
    #[field(char, required)]
    pub name: Option<Arc<str>>,
    #[field(many2one, comodel = "res.company", required, index = true)]
    pub company_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "account.journal",
        required,
        check_company = true,
        ondelete = "restrict"
    )]
    pub journal_id: Option<RecId>,
}

#[model(name="hr.payroll.account.map",description="Payroll rule account mapping",rec_name="rule_id",
 check_company_auto=true, company_access=direct(field="company_id",branch="exact",empty="deny"),
 constraints=[("_rule","UNIQUE(company_id,rule_id)","Configure each rule once for this company."),
 ("_accounts","CHECK ((memo AND debit_id IS NULL AND credit_id IS NULL) OR (NOT memo AND debit_id IS NOT NULL AND credit_id IS NOT NULL AND debit_id <> credit_id))","Supply two different accounts or explicitly mark an informational rule.")])]
pub struct Mapping {
    #[field(many2one, comodel = "res.company", required, index = true)]
    pub company_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "hr.salary.rule",
        required,
        check_company = true,
        ondelete = "restrict",
        index = true
    )]
    pub rule_id: Option<RecId>,
    #[field(boolean, default = false, required, string = "Informational only")]
    pub memo: bool,
    #[field(
        many2one,
        comodel = "account.account",
        check_company = true,
        ondelete = "restrict",
        string = "Debit on positive amount"
    )]
    pub debit_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "account.account",
        check_company = true,
        ondelete = "restrict",
        string = "Credit on positive amount"
    )]
    pub credit_id: Option<RecId>,
}

#[model(name="hr.payroll.posting",description="Payroll posting",rec_name="run_id",
 check_company_auto=true, company_access=direct(field="company_id",branch="exact",empty="deny",parent="run_id"),
 constraints=[("_entry","UNIQUE(move_id)","This journal entry is in use.")],
 unique_indexes=[("_open_run","(run_id) WHERE reversal_id IS NULL","The payroll batch already has a journal posting.")])]
pub struct Posting {
    #[field(
        many2one,
        comodel = "hr.payslip.run",
        required,
        index = true,
        ondelete = "restrict",
        readonly = true
    )]
    pub run_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "res.company",
        related = "run_id.company_id",
        store = true,
        readonly = true,
        index = true
    )]
    pub company_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "account.move",
        required,
        check_company = true,
        index = true,
        ondelete = "restrict",
        readonly = true
    )]
    pub move_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "account.move",
        check_company = true,
        index = true,
        ondelete = "restrict",
        readonly = true
    )]
    pub reversal_id: Option<RecId>,
}

#[extend(Run, addon = "hr_payroll_account")]
pub struct AccountRun {
    #[field(
        one2many,
        comodel = "hr.payroll.posting",
        inverse_name = "run_id",
        readonly = true,
        groups = "hr_payroll_account.group_payroll_finance",
        string = "Posting"
    )]
    pub posting_ids: Vec<RecId>,
    /// A posting that was not reversed. After a reversal the batch can be posted again.
    #[field(
        boolean,
        compute = "_payroll_posted",
        groups = "hr_payroll_account.group_payroll_finance",
        string = "Posted"
    )]
    pub payroll_posted: bool,
}
#[extend(Slip, addon = "hr_payroll_account")]
pub struct AccountSlip {}
#[extend(Move, addon = "hr_payroll_account")]
pub struct PayrollMove {
    #[field(
        one2many,
        comodel = "hr.payroll.posting",
        inverse_name = "move_id",
        readonly = true,
        groups = "hr_payroll_account.group_payroll_finance"
    )]
    pub payroll_posting_ids: Vec<RecId>,
    #[field(
        one2many,
        comodel = "hr.payroll.posting",
        inverse_name = "reversal_id",
        readonly = true,
        groups = "hr_payroll_account.group_payroll_finance"
    )]
    pub payroll_reversal_ids: Vec<RecId>,
}
