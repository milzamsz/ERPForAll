// SPDX-License-Identifier: MIT OR Apache-2.0

use erp_sdk::prelude::*;

#[model(name = "hr.payroll.structure", description = "Salary structure", company_access = direct(field = "company_id", branch = "exact", empty = "deny"), check_company_auto = true, unique_indexes=[("_name","(company_id,name)","A structure with this name already exists for this company.")])]
pub struct Structure {
    #[field(char, required)]
    pub name: Option<Arc<str>>,
    #[field(
        many2one,
        comodel = "res.company",
        ondelete = "restrict",
        index,
        required
    )]
    pub company_id: Option<RecId>,
    #[field(one2many, comodel = "hr.salary.rule", inverse_name = "structure_id")]
    pub rule_ids: Vec<RecId>,
}

#[model(name = "hr.salary.rule", description = "Salary rule", company_access = direct(field = "company_id", branch = "exact", empty = "deny"), check_company_auto = true, order = "sequence,id", exclusions=[exclude(name="_code_period", equal=["structure_id","code"],period=("effective_from","effective_to"),bounds="[]",message="Salary rule versions with the same code cannot overlap within a structure.")], constraints=[("_date_order","CHECK (effective_from IS NULL OR effective_to IS NULL OR effective_from <= effective_to)","Choose an ordered validity period."),("_code_format","CHECK(code ~ '^[A-Za-z][A-Za-z0-9_]{0,63}$')","Enter a rule code of up to 64 letters, digits and underscores."),("_luau_source","CHECK(kind <> 'luau' OR length(trim(formula)) > 0 AND formula IS NOT NULL)","Enter source code for the Luau rule.")])]
pub struct Rule {
    #[field(char, required)]
    pub name: Option<Arc<str>>,
    #[field(
        many2one,
        comodel = "res.company",
        ondelete = "restrict",
        index,
        required
    )]
    pub company_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "hr.payroll.structure",
        ondelete = "restrict",
        index,
        required,
        check_company
    )]
    pub structure_id: Option<RecId>,
    #[field(char, required)]
    pub code: Option<Arc<str>>,
    #[field(date, string = "Effective from")]
    pub effective_from: Option<Date>,
    #[field(date, string = "Effective through")]
    pub effective_to: Option<Date>,
    #[field(
        many2one,
        comodel = "hr.salary.rule.category",
        ondelete = "restrict",
        check_company
    )]
    pub category_id: Option<RecId>,
    #[field(integer, required, default = 10)]
    pub sequence: i32,
    #[field(selection, selection = [("wage","Contract wage"),("fixed","Fixed amount"),("input","Payroll input"),("percentage","Percentage"),("luau","Luau formula"),("localization","Localization rule")], required, default = "fixed")]
    pub kind: Option<Arc<str>>,
    #[field(
        many2one,
        comodel = "res.currency",
        related = "company_id.currency_id",
        store,
        readonly
    )]
    pub currency_id: Option<RecId>,
    #[field(monetary, currency_field = "currency_id", string = "Fixed amount")]
    pub amount: Decimal,
    #[field(float, digits=(24,8), string="Percentage rate")]
    pub rate: Decimal,
    #[field(char, string = "Percentage base (earlier rule code, blank for wage)")]
    pub base_code: Option<Arc<str>>,
    #[field(char, string = "Required earlier rule codes (comma-separated)")]
    pub requires_codes: Option<Arc<str>>,
    #[field(char, string = "Dated decimal parameter keys (comma-separated)")]
    pub parameter_keys: Option<Arc<str>>,
    #[field(text, string = "Luau source")]
    pub formula: Option<Arc<str>>,
    #[field(boolean, default = true, string = "Include in net pay")]
    pub affects_net: bool,
    #[field(boolean, string = "Require an input every run")]
    pub required_input: bool,
}

#[model(name = "hr.payslip.run", description = "Payroll batch", company_access = direct(field = "company_id", branch = "exact", empty = "deny"), check_company_auto = true, order="date_to desc,id desc", constraints=[("_period","CHECK(date_to >= date_from AND date_to - date_from <= 366)","Choose an ordered payroll period of at most one year.")])]
pub struct Run {
    #[field(
        boolean,
        compute = "_approval_visible",
        compute_sudo = false,
        copy = false,
        readonly
    )]
    pub approval_visible: bool,
    #[field(char, required)]
    pub name: Option<Arc<str>>,
    #[field(
        many2one,
        comodel = "res.company",
        ondelete = "restrict",
        index,
        required
    )]
    pub company_id: Option<RecId>,
    #[field(date, required)]
    pub date_from: Option<Date>,
    #[field(date, required)]
    pub date_to: Option<Date>,
    #[field(selection, selection = [("regular","Regular payroll"),("thr","Holiday allowance"),("adjustment","Adjustment")], required, default = "regular")]
    pub kind: Option<Arc<str>>,
    #[field(
        many2one,
        comodel = "hr.payroll.structure",
        ondelete = "restrict",
        index,
        check_company
    )]
    pub structure_id: Option<RecId>,
    /// Empty means everybody. Archived people stay in the choice, because somebody who left can
    /// still have a last payslip due, and an unseen choice would pay everybody.
    #[field(
        many2many,
        comodel = "hr.employee",
        relation = "hr_payslip_run_employee_rel",
        column1 = "run_id",
        column2 = "employee_id",
        context = [("active_test", false)],
        check_company,
        string = "Only these employees"
    )]
    pub employee_ids: Vec<RecId>,
    /// Says only that a queued calculation was refused. The reason can hold pay, and this column
    /// is readable in the database of a sealed payroll.
    #[field(datetime, copy = false, readonly, string = "Queued calculation failed")]
    pub compute_failed_at: Option<DateTime>,
    #[field(selection, selection = [("draft","Draft"),("computed","Computed"),("approved","Approved")], required, default = "draft")]
    pub state: Option<Arc<str>>,
    #[field(one2many, comodel = "hr.payslip.input", inverse_name = "run_id")]
    pub input_ids: Vec<RecId>,
    #[field(one2many, comodel = "hr.payslip", inverse_name = "run_id")]
    pub slip_ids: Vec<RecId>,
    #[field(many2one, comodel = "res.users", readonly, copy = false)]
    pub approved_by: Option<RecId>,
}

#[model(name = "hr.payslip.input", description = "Payroll input", company_access = direct(field = "company_id", branch = "exact", empty = "deny"), check_company_auto = true, rec_name="code", unique_indexes=[("_input","(run_id,employee_id,COALESCE(contract_id,0),code)","A payroll input with this code already exists for this employee and batch.")], constraints=[("_valid_input","CHECK(code ~ '^[A-Za-z][A-Za-z0-9_]{0,63}$')","Enter a valid input code.")])]
pub struct Input {
    #[field(char, required)]
    pub code: Option<Arc<str>>,
    #[field(
        many2one,
        comodel = "res.company",
        ondelete = "restrict",
        index,
        required
    )]
    pub company_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "hr.payslip.run",
        ondelete = "cascade",
        index,
        required,
        check_company
    )]
    pub run_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "hr.employee",
        ondelete = "restrict",
        index,
        required,
        check_company
    )]
    pub employee_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "hr.employee.version",
        ondelete = "restrict",
        check_company,
        string = "Specific contract"
    )]
    pub contract_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "res.currency",
        related = "company_id.currency_id",
        store,
        readonly
    )]
    pub currency_id: Option<RecId>,
    #[field(
        monetary,
        currency_field = "currency_id",
        string = "Input amount",
        encrypted_if_keyed = true,
        vault = "hr_payroll.payroll"
    )]
    pub amount: Decimal,
}

#[model(name = "hr.payslip", description = "Payslip", company_access = direct(field = "company_id", branch = "exact", empty = "deny"), check_company_auto = true, order = "date_to desc,id desc", unique_indexes=[("_run_employee_contract","(run_id,employee_id,contract_id)","This contract already has a payslip in this batch.")], indexes=[("_employee_period","(company_id,employee_id,date_to)")], exclusions=[exclude(name="_approved_regular", equal=["company_id","employee_id"],period=("date_from","date_to"), bounds="[]", filter="[('state','=','approved'),('pay_kind','=','regular')]", message="An approved regular payslip already covers these employee dates.")])]
pub struct Slip {
    #[field(integer, readonly, copy = false, string = "Prior payroll revision")]
    pub prior_payroll_revision: i32,
    #[field(char, required)]
    pub name: Option<Arc<str>>,
    #[field(
        many2one,
        comodel = "res.company",
        ondelete = "restrict",
        index,
        required
    )]
    pub company_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "hr.payslip.run",
        ondelete = "restrict",
        index,
        required,
        check_company
    )]
    pub run_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "hr.employee",
        ondelete = "restrict",
        index,
        required,
        check_company
    )]
    pub employee_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "hr.employee.version",
        ondelete = "restrict",
        index,
        required,
        check_company
    )]
    pub contract_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "hr.payroll.structure",
        ondelete = "restrict",
        index,
        required,
        check_company
    )]
    pub structure_id: Option<RecId>,
    #[field(selection, selection=[("regular","Regular payroll"),("thr","Holiday allowance"),("adjustment","Adjustment")], required, default="regular")]
    pub pay_kind: Option<Arc<str>>,
    #[field(
        text,
        readonly,
        string = "Contract and payroll inputs at computation",
        groups = "hr_payroll.group_payroll_user",
        encrypted_if_keyed = true,
        vault = "hr_payroll.payroll"
    )]
    pub calculation_context: Option<Arc<str>>,
    #[field(date, required)]
    pub date_from: Option<Date>,
    #[field(date, required)]
    pub date_to: Option<Date>,
    #[field(selection, selection = [("draft","Draft"),("computed","Computed"),("approved","Approved")], required, default = "draft")]
    pub state: Option<Arc<str>>,
    #[field(
        many2one,
        comodel = "res.currency",
        related = "company_id.currency_id",
        store,
        readonly
    )]
    pub currency_id: Option<RecId>,
    #[field(
        monetary,
        currency_field = "currency_id",
        string = "Net pay",
        encrypted_if_keyed = true,
        vault = "hr_payroll.payroll"
    )]
    pub net_amount: Decimal,
    #[field(one2many, comodel = "hr.payslip.line", inverse_name = "slip_id")]
    pub line_ids: Vec<RecId>,
}

#[model(name = "hr.payslip.line", description = "Payslip line", company_access = direct(field = "company_id", branch = "exact", empty = "deny"), check_company_auto = true, order = "sequence,id", unique_indexes=[("_slip_rule","(slip_id,rule_id)","A rule can appear only once on each payslip.")])]
pub struct Line {
    #[field(char, required)]
    pub name: Option<Arc<str>>,
    #[field(
        many2one,
        comodel = "res.company",
        ondelete = "restrict",
        index,
        required
    )]
    pub company_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "hr.payslip",
        ondelete = "cascade",
        index,
        required,
        check_company
    )]
    pub slip_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "hr.salary.rule",
        ondelete = "restrict",
        index,
        required,
        check_company
    )]
    pub rule_id: Option<RecId>,
    #[field(char, required)]
    pub code: Option<Arc<str>>,
    #[field(integer, required)]
    pub sequence: i32,
    #[field(
        many2one,
        comodel = "res.currency",
        related = "company_id.currency_id",
        store,
        readonly
    )]
    pub currency_id: Option<RecId>,
    #[field(
        monetary,
        currency_field = "currency_id",
        string = "Amount",
        encrypted_if_keyed = true,
        vault = "hr_payroll.payroll"
    )]
    pub amount: Decimal,
    #[field(boolean, string = "Included in net pay")]
    pub affects_net: bool,
    #[field(
        text,
        readonly,
        string = "Calculation snapshot",
        groups = "hr_payroll.group_payroll_user",
        encrypted_if_keyed = true,
        vault = "hr_payroll.payroll"
    )]
    pub calculation: Option<Arc<str>>,
}

/// An exact service rate, allowance or other numeric term agreed for this contract version.
#[model(name="hr.payroll.contract.parameter",description="Contract payroll value",rec_name="code",
    company_access=direct(field="company_id",branch="exact",empty="deny"),check_company_auto=true,
    unique_indexes=[("_contract_code","(contract_id,code)","A code may occur only once on a contract.")],
    constraints=[("_valid_code","CHECK(code ~ '^[A-Z][A-Z0-9_]{0,63}$')","Use an uppercase letter, then uppercase letters, digits or underscores, for contract value codes.")])]
pub struct ContractParameter {
    #[field(
        many2one,
        comodel = "res.company",
        required,
        ondelete = "restrict",
        index
    )]
    pub company_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "hr.employee.version",
        required,
        ondelete = "cascade",
        check_company,
        index
    )]
    pub contract_id: Option<RecId>,
    #[field(char, required, string = "Code")]
    pub code: Option<Arc<str>>,
    #[field(float,digits=(28,8),required,string="Contract value",encrypted_if_keyed = true, vault = "hr_payroll.payroll")]
    pub amount: Decimal,
}

erp_sdk::model_ref!(pub(crate) Contract = "hr.employee.version");
erp_sdk::model_ref!(pub(crate) Employee = "hr.employee");

#[extend(Contract, addon = "hr_payroll")]
pub struct ContractPayroll {
    #[field(monetary, currency_field = "currency_id", vault = "hr_payroll.payroll")]
    pub wage: Decimal,

    #[field(
        many2one,
        comodel = "hr.payroll.structure",
        ondelete = "restrict",
        check_company,
        index,
        groups = "hr_payroll.group_payroll_user",
        string = "Salary structure"
    )]
    pub payroll_structure_id: Option<RecId>,
    #[field(
        one2many,
        comodel = "hr.payroll.contract.parameter",
        inverse_name = "contract_id",
        groups = "hr_payroll.group_payroll_user",
        string = "Contract payroll values"
    )]
    pub payroll_parameter_ids: Vec<RecId>,
}

#[extend(Employee, addon = "hr_payroll")]
pub struct EmployeePayroll {
    #[field(monetary, currency_field = "currency_id", vault = "hr_payroll.payroll")]
    pub wage: Decimal,
    #[field(char, vault = "hr_payroll.payroll")]
    pub bank_account_number: Option<Arc<str>>,

    #[field(
        one2many,
        comodel = "hr.payslip",
        inverse_name = "employee_id",
        readonly,
        copy = false,
        groups = "hr_payroll.group_payroll_user",
        string = "Payslips"
    )]
    pub payslip_ids: Vec<RecId>,
}
