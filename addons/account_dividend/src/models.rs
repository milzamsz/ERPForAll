// SPDX-License-Identifier: MIT OR Apache-2.0
use erp_sdk::prelude::*;

#[model(name="account.share.register", description="Shareholder Register", order="effective_date desc, id desc",
 company_access=direct(field="company_id",branch="exact",empty="deny"),
 constraints=[("_company_day","UNIQUE(company_id,effective_date)","Only one register per company can take effect on a given date.")])]
pub struct Register {
    #[field(char, required, string = "Register Reference")]
    pub name: Option<Arc<str>>,
    #[field(many2one, comodel = "res.company", required, ondelete = "restrict")]
    pub company_id: Option<RecId>,
    #[field(date, required, string = "Effective From")]
    pub effective_date: Option<Date>,
    #[field(selection,required,readonly=true,copy=false,default="draft",selection=[("draft","Draft"),("active","Confirmed")])]
    pub state: Option<Arc<str>>,
    #[field(
        many2one,
        comodel = "res.users",
        readonly = true,
        copy = false,
        ondelete = "restrict"
    )]
    pub confirmed_by_id: Option<RecId>,
    #[field(
        one2many,
        comodel = "account.share.holding",
        inverse_name = "register_id",
        string = "Shareholders"
    )]
    pub holding_ids: Vec<RecId>,
}

#[model(name="account.share.holding", description="Registered Shareholder", rec_name="partner_id",
 company_access=parent(edge="register_id"),order="partner_id, id",
 constraints=[("_holder","UNIQUE(register_id,partner_id)","A shareholder can only appear once in a register."),
 ("_issuer","UNIQUE(register_id,holder_company_id)","A group shareholder can only appear once in a register."),
 ("_share","CHECK (percentage > 0 AND percentage <= 100 AND withholding_pct >= 0 AND withholding_pct <= 100)","Use a positive ownership share and withholding between 0 and 100 percent.")])]
pub struct Holding {
    #[field(
        many2one,
        comodel = "account.share.register",
        required,
        ondelete = "cascade",
        index = true
    )]
    pub register_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "res.partner",
        required,
        ondelete = "restrict",
        string = "Legal Shareholder"
    )]
    pub partner_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "res.company",
        ondelete = "restrict",
        string = "Group Company"
    )]
    pub holder_company_id: Option<RecId>,
    #[field(float,digits=(16,6),required,string="Share %")]
    pub percentage: Decimal,
    #[field(float,digits=(16,6),required,default=0,string="Withholding %")]
    pub withholding_pct: Decimal,
}

#[model(name="account.dividend", description="Dividend Resolution", order="declaration_date desc, id desc",
 check_company_auto=true, company_access=direct(field="company_id",branch="exact",empty="deny"),
 constraints=[("_reference","UNIQUE(company_id,name)","This company already has a resolution with this reference."),
 ("_gross","CHECK (gross_amount > 0)","The gross distribution must be positive."),
 ("_dates","CHECK (payment_date >= declaration_date AND payment_date >= record_date)","Payment cannot precede the declaration or record date.")])]
pub struct Dividend {
    #[field(
        boolean,
        compute = "_approval_visible",
        compute_sudo = false,
        copy = false,
        readonly
    )]
    pub approval_visible: bool,
    #[field(char, required, string = "Resolution Reference", copy = false)]
    pub name: Option<Arc<str>>,
    #[field(
        many2one,
        comodel = "res.company",
        required,
        ondelete = "restrict",
        index = true,
        string = "Issuer"
    )]
    pub company_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "res.currency",
        related = "company_id.currency_id",
        store = true,
        readonly = true
    )]
    pub currency_id: Option<RecId>,
    #[field(date, required, string = "Record Date")]
    pub record_date: Option<Date>,
    #[field(date, required, string = "Declaration Date")]
    pub declaration_date: Option<Date>,
    #[field(date, required, string = "Payment Due")]
    pub payment_date: Option<Date>,
    #[field(
        monetary,
        currency_field = "currency_id",
        required,
        string = "Gross Dividend"
    )]
    pub gross_amount: Decimal,
    #[field(
        monetary,
        currency_field = "currency_id",
        readonly = true,
        copy = false,
        default = 0,
        string = "Withheld"
    )]
    pub tax_amount: Decimal,
    #[field(
        monetary,
        currency_field = "currency_id",
        readonly = true,
        copy = false,
        default = 0,
        string = "Net Payable"
    )]
    pub net_amount: Decimal,
    #[field(
        monetary,
        currency_field = "currency_id",
        readonly = true,
        copy = false,
        default = 0,
        string = "Group Share (Gross)"
    )]
    pub group_amount: Decimal,
    #[field(
        monetary,
        currency_field = "currency_id",
        readonly = true,
        copy = false,
        default = 0,
        string = "External Share (Gross)"
    )]
    pub external_amount: Decimal,
    #[field(
        many2one,
        comodel = "account.share.register",
        ondelete = "restrict",
        readonly = true,
        copy = false
    )]
    pub register_id: Option<RecId>,
    #[field(selection,required,readonly=true,copy=false,default="draft",selection=[("draft","Draft"),("review","In Review"),("approved","Approved"),("posted","Posted"),("reversed","Reversed")])]
    pub state: Option<Arc<str>>,
    #[field(
        many2one,
        comodel = "res.users",
        readonly = true,
        copy = false,
        ondelete = "restrict",
        string = "Submitted By"
    )]
    pub submitted_by_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "res.users",
        readonly = true,
        copy = false,
        ondelete = "restrict",
        string = "Approved By"
    )]
    pub approved_by_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "account.journal",
        check_company = true,
        ondelete = "restrict",
        string = "General Journal"
    )]
    pub journal_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "account.account",
        check_company = true,
        ondelete = "restrict",
        string = "Retained Earnings"
    )]
    pub equity_account_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "account.account",
        check_company = true,
        ondelete = "restrict",
        string = "Dividends Payable"
    )]
    pub payable_account_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "account.account",
        check_company = true,
        ondelete = "restrict",
        string = "Withholding Payable"
    )]
    pub tax_account_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "account.move",
        readonly = true,
        ondelete = "restrict",
        copy = false,
        check_company = true,
        string = "Journal Entry"
    )]
    pub move_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "account.move",
        readonly = true,
        ondelete = "restrict",
        copy = false,
        check_company = true,
        string = "Reversal"
    )]
    pub reversal_id: Option<RecId>,
    #[field(
        one2many,
        comodel = "account.dividend.line",
        inverse_name = "dividend_id",
        readonly = true,
        copy = false,
        string = "Direct Entitlements"
    )]
    pub line_ids: Vec<RecId>,
    #[field(
        text,
        compute = "_compute_exposure",
        readonly = true,
        string = "Ultimate Economic Interests (Gross, Indicative Only)"
    )]
    pub exposure: Option<Arc<str>>,
}

#[model(name="account.dividend.line", description="Dividend Entitlement", rec_name="partner_id",
 company_access=direct(field="company_id",branch="exact",empty="deny",parent="dividend_id"), order="dividend_id desc, partner_id, id",
 constraints=[("_holder","UNIQUE(dividend_id,partner_id)","This shareholder has already been allocated a dividend."),
 ("_balance","CHECK (gross_amount = net_amount + tax_amount AND net_amount >= 0 AND tax_amount >= 0)","The gross amount must equal withholding plus the net amount.")])]
pub struct Entitlement {
    #[field(
        many2one,
        comodel = "account.dividend",
        required,
        ondelete = "cascade",
        index = true
    )]
    pub dividend_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "res.company",
        related = "dividend_id.company_id",
        store = true
    )]
    pub company_id: Option<RecId>,
    #[field(
        date,
        related = "dividend_id.declaration_date",
        store = true,
        readonly = true
    )]
    pub declaration_date: Option<Date>,
    #[field(many2one, comodel = "res.currency", required, ondelete = "restrict")]
    pub currency_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "res.partner",
        required,
        ondelete = "restrict",
        index = true,
        string = "Legal Shareholder"
    )]
    pub partner_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "res.company",
        ondelete = "restrict",
        string = "Group Company"
    )]
    pub holder_company_id: Option<RecId>,
    #[field(float,digits=(16,6),required,string="Share %")]
    pub percentage: Decimal,
    #[field(float,digits=(16,6),required,string="Withholding %")]
    pub withholding_pct: Decimal,
    #[field(monetary, currency_field = "currency_id", required, string = "Gross")]
    pub gross_amount: Decimal,
    #[field(
        monetary,
        currency_field = "currency_id",
        required,
        string = "Withheld"
    )]
    pub tax_amount: Decimal,
    #[field(
        monetary,
        currency_field = "currency_id",
        required,
        string = "Net Payable"
    )]
    pub net_amount: Decimal,
}
