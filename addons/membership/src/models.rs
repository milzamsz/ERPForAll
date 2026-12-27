// SPDX-License-Identifier: MIT OR Apache-2.0
use erp_sdk::prelude::*;

#[model(name = "membership.program",
description = "Membership Program",
company_access=unrestricted(reason="Membership operators and selected participants share program records under explicit network access rules."),
constraints = [
("_rates", "CHECK(earn_step > 0 AND point_value > 0 AND voucher_days >= 0)", "Set positive earning and exchange rates.")
])]
pub struct Program {
    #[field(char, string = "Program", required = true)]
    pub name: Option<Arc<str>>,
    #[field(boolean, string = "Active", default = true)]
    pub active: bool,
    #[field(
        many2one,
        string = "Program Operator",
        comodel = "res.company",
        ondelete = "restrict",
        required = true
    )]
    pub manager_id: Option<RecId>,
    #[field(many2many, string = "Participating Companies", comodel = "res.company")]
    pub company_ids: Vec<RecId>,
    #[field(
        many2one,
        string = "Currency",
        comodel = "res.currency",
        ondelete = "restrict",
        required = true
    )]
    pub currency_id: Option<RecId>,
    #[field(float, string = "Eligible Spend per Point", digits = (20,6), required = true, default = 1)]
    pub earn_step: Decimal,
    #[field(float, string = "Voucher Value per Point", digits = (20,6), required = true, default = 1)]
    pub point_value: Decimal,
    #[field(
        char,
        string = "Program Time Zone",
        required = true,
        default = "Asia/Jakarta"
    )]
    pub timezone: Option<Arc<str>>,
    #[field(boolean, string = "Expire Points at Calendar Year End")]
    pub annual_reset: bool,
    #[field(
        integer,
        string = "Voucher Validity in Days (0 = unlimited)",
        default = 365
    )]
    pub voucher_days: i32,
    #[field(
        boolean,
        string = "Has Benefit History",
        readonly = true,
        default = false
    )]
    pub policy_locked: bool,
}

#[model(name = "membership.type",
description = "Membership Type",
company_access = unrestricted(reason = "Program operators and participating companies share types under membership program access rules."),
constraints = [
("_kind", "UNIQUE(program_id,name)", "This membership type already exists.")
])]
pub struct MemberType {
    #[field(char, string = "Type", required = true)]
    pub name: Option<Arc<str>>,
    #[field(
        many2one,
        string = "Program",
        comodel = "membership.program",
        ondelete = "restrict",
        required = true,
        index = true
    )]
    pub program_id: Option<RecId>,
}

#[model(name = "membership.card",
description = "Member Card",
rec_names_search = ["name", "phone", "partner_id.name"],
company_access = unrestricted(reason = "Program operators and participating companies share cards under membership program access rules."),
constraints = [
("_code", "UNIQUE(program_id,name)", "This card number is already in use."),
("_person", "UNIQUE(program_id,partner_id)", "The contact already has a card in this program.")
])]
pub struct Card {
    #[field(char, string = "Card Number", required = true, index = true)]
    pub name: Option<Arc<str>>,
    #[field(
        many2one,
        string = "Program",
        comodel = "membership.program",
        ondelete = "restrict",
        required = true,
        index = true
    )]
    pub program_id: Option<RecId>,
    #[field(
        many2one,
        string = "Contact",
        comodel = "res.partner",
        ondelete = "restrict",
        required = true
    )]
    pub partner_id: Option<RecId>,
    #[field(
        many2one,
        string = "Membership Type",
        comodel = "membership.type",
        ondelete = "restrict"
    )]
    pub type_id: Option<RecId>,
    #[field(
        char,
        string = "Contact Phone",
        related = "partner_id.phone",
        store = true
    )]
    pub phone: Option<Arc<str>>,
    #[field(float, string = "Point Balance", digits = (20,6), readonly = true)]
    pub balance: Decimal,
    #[field(integer, string = "Last Point Cycle", readonly = true)]
    pub cycle_year: i32,
    #[field(boolean, string = "Active", default = true)]
    pub active: bool,
    #[field(
        one2many,
        string = "Point History",
        comodel = "membership.entry",
        inverse_name = "card_id",
        readonly = true
    )]
    pub entry_ids: Vec<RecId>,
    #[field(
        one2many,
        string = "Vouchers",
        comodel = "membership.voucher",
        inverse_name = "card_id",
        readonly = true
    )]
    pub voucher_ids: Vec<RecId>,
}

#[model(name = "membership.entry",
description = "Member Transaction",
order = "date desc, id desc",
company_access = direct(field = "company_id", branch = "exact", empty = "deny"),
constraints = [
("_once", "UNIQUE(program_id,company_id,kind,name,scope)", "This receipt reference was already used for this operation.")
])]
pub struct Entry {
    #[field(char, required = true, readonly = true, string = "Receipt Scope")]
    pub scope: Option<Arc<str>>,
    #[field(char, string = "Receipt / Reference", required = true)]
    pub name: Option<Arc<str>>,
    // A return is recorded also after the store left the program.
    #[field(
        many2one,
        string = "Program",
        check_company = false,
        comodel = "membership.program",
        ondelete = "restrict",
        required = true,
        index = true
    )]
    pub program_id: Option<RecId>,
    #[field(
        many2one,
        string = "Member Card",
        comodel = "membership.card",
        ondelete = "restrict",
        index = true
    )]
    pub card_id: Option<RecId>,
    #[field(
        many2one,
        string = "Operating Company",
        comodel = "res.company",
        ondelete = "restrict",
        required = true,
        index = true
    )]
    pub company_id: Option<RecId>,
    #[field(
        many2one,
        string = "Currency",
        comodel = "res.currency",
        ondelete = "restrict",
        required = true
    )]
    pub currency_id: Option<RecId>,
    #[field(date, string = "Date", required = true)]
    pub date: Option<Date>,
    #[field(char, string = "Operation", required = true)]
    pub kind: Option<Arc<str>>,
    #[field(float, string = "Point Movement", digits = (20,6))]
    pub points: Decimal,
    #[field(
        monetary,
        string = "Sale / Redemption Amount",
        currency_field = "currency_id"
    )]
    pub amount: Decimal,
    #[field(
        monetary,
        string = "Network Settlement",
        currency_field = "currency_id"
    )]
    pub settlement_value: Decimal,
    #[field(float, string = "Value per Point", digits = (20,6))]
    pub exchange_value: Decimal,
    #[field(float, string = "Points After", digits = (20,6))]
    pub balance_after: Decimal,
    #[field(
        many2one,
        string = "Original Transaction",
        comodel = "membership.entry",
        ondelete = "restrict"
    )]
    pub source_id: Option<RecId>,
    #[field(
        many2one,
        string = "Reward",
        comodel = "membership.reward",
        ondelete = "restrict"
    )]
    pub reward_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "product.product",
        related = "reward_id.product_id",
        string = "Stock Gift"
    )]
    pub gift_product_id: Option<RecId>,
    #[field(
        many2one,
        string = "Voucher",
        comodel = "membership.voucher",
        ondelete = "restrict"
    )]
    pub voucher_id: Option<RecId>,
    #[field(integer, string = "Reward Quantity")]
    pub quantity: i32,
    #[field(
        many2one,
        string = "Gift Delivery",
        comodel = "stock.picking",
        ondelete = "restrict"
    )]
    pub picking_id: Option<RecId>,
    #[field(
        one2many,
        string = "Lottery Coupons",
        comodel = "membership.coupon",
        inverse_name = "entry_id",
        readonly = true
    )]
    pub coupon_ids: Vec<RecId>,
    #[field(
        selection,
        selection = [
            ("draft", "Draft"),
            ("waiting", "Waiting Another Operation"),
            ("confirmed", "Waiting"),
            ("assigned", "Ready"),
            ("done", "Done"),
            ("cancel", "Cancelled")
        ],
        related = "picking_id.state",
        string = "Gift Delivery Status"
    )]
    pub gift_delivery_state: Option<Arc<str>>,
    #[field(boolean, string = "Cancelled", readonly = true)]
    pub cancelled: bool,
    #[field(char, string = "Reservation Reference")]
    pub reservation: Option<Arc<str>>,
}

#[model(name = "membership.voucher",
description = "Member Voucher",
company_access = unrestricted(reason = "Program operators and participating companies share vouchers under membership program access rules."),
constraints = [
("_code", "UNIQUE(bearer_code)", "Voucher code already exists."),
("_balance", "CHECK(balance >= 0 AND balance <= issued AND issued > 0)", "Voucher balance is outside its issued value.")
])]
pub struct Voucher {
    #[field(char, string = "Voucher", required = true, index = true)]
    pub name: Option<Arc<str>>,
    #[field(
        char,
        required = true,
        copy = false,
        groups = "membership.group_member_service",
        string = "Redeemable Code"
    )]
    pub bearer_code: Option<Arc<str>>,
    #[field(
        many2one,
        string = "Program",
        comodel = "membership.program",
        ondelete = "restrict",
        required = true,
        index = true
    )]
    pub program_id: Option<RecId>,
    #[field(
        many2one,
        string = "Member Card",
        comodel = "membership.card",
        ondelete = "restrict",
        index = true
    )]
    pub card_id: Option<RecId>,
    #[field(
        many2one,
        string = "Currency",
        comodel = "res.currency",
        ondelete = "restrict",
        required = true
    )]
    pub currency_id: Option<RecId>,
    #[field(
        monetary,
        string = "Issued Value",
        currency_field = "currency_id",
        required = true
    )]
    pub issued: Decimal,
    #[field(
        monetary,
        string = "Available Balance",
        currency_field = "currency_id",
        required = true
    )]
    pub balance: Decimal,
    #[field(date, string = "Valid Through")]
    pub expires: Option<Date>,
    #[field(char, string = "Reservation Reference")]
    pub reservation: Option<Arc<str>>,
    #[field(
        many2one,
        string = "Reserved at Company",
        comodel = "res.company",
        ondelete = "restrict"
    )]
    pub holder_company_id: Option<RecId>,
    #[field(
        many2one,
        string = "Reserved by",
        comodel = "res.users",
        ondelete = "restrict"
    )]
    pub holder_id: Option<RecId>,
    #[field(datetime, string = "Reserved Until")]
    pub reserve_until: Option<DateTime>,
    #[field(monetary, string = "Reserved Amount", currency_field = "currency_id")]
    pub reserved_amount: Decimal,
    #[field(
        one2many,
        string = "History",
        comodel = "membership.entry",
        inverse_name = "voucher_id",
        readonly = true
    )]
    pub entry_ids: Vec<RecId>,
}

#[model(name = "membership.reward",
description = "Member Reward",
company_access = unrestricted(reason = "Program operators and participating companies share rewards under membership program access rules."),
constraints = [
("_limits", "CHECK(points_cost > 0 AND quota >= consumed AND consumed >= 0 AND date_from <= date_to)", "Check reward cost, period and quantity."),
("_product", "CHECK((kind = 'gift') = (product_id IS NOT NULL))", "Only physical gifts need a product.")
])]
pub struct Reward {
    #[field(char, string = "Reward", required = true)]
    pub name: Option<Arc<str>>,
    #[field(
        many2one,
        string = "Program",
        comodel = "membership.program",
        ondelete = "restrict",
        required = true,
        index = true
    )]
    pub program_id: Option<RecId>,
    #[field(selection, string = "Reward Type", selection = [("gift", "Stock Gift"),("lottery", "Lottery Coupon")], required = true)]
    pub kind: Option<Arc<str>>,
    #[field(
        many2one,
        string = "Gift Product",
        comodel = "product.product",
        ondelete = "restrict"
    )]
    pub product_id: Option<RecId>,
    #[field(integer, string = "Points per Unit", required = true)]
    pub points_cost: i32,
    #[field(integer, string = "Total Reward Units", required = true)]
    pub quota: i32,
    #[field(integer, string = "Units Claimed", readonly = true)]
    pub consumed: i32,
    #[field(boolean, string = "Active", default = true)]
    pub active: bool,
    #[field(date, string = "Valid From", required = true)]
    pub date_from: Option<Date>,
    #[field(date, string = "Valid Through", required = true)]
    pub date_to: Option<Date>,
}

#[model(name = "membership.coupon",
description = "Lottery Coupon",
company_access = parent(edge = "entry_id"),
constraints = [
("_code", "UNIQUE(name)", "Duplicate coupon number.")
])]
pub struct Coupon {
    #[field(char, string = "Coupon Number", required = true, index = true)]
    pub name: Option<Arc<str>>,
    #[field(
        many2one,
        string = "Redemption",
        comodel = "membership.entry",
        ondelete = "restrict",
        required = true,
        index = true
    )]
    pub entry_id: Option<RecId>,
}

#[model(name = "membership.finance",
description = "Network Accounting Setup",
company_access = direct(field = "company_id", branch = "exact", empty = "deny"),
constraints = [
("_company", "UNIQUE(program_id,company_id)", "This company already has program financial settings.")
])]
pub struct Finance {
    #[field(
        many2one,
        string = "Program",
        comodel = "membership.program",
        ondelete = "restrict",
        required = true,
        index = true
    )]
    pub program_id: Option<RecId>,
    #[field(
        many2one,
        string = "Operating Company",
        comodel = "res.company",
        ondelete = "restrict",
        required = true,
        index = true
    )]
    pub company_id: Option<RecId>,
    #[field(
        many2one,
        string = "Settlement Journal",
        comodel = "account.journal",
        ondelete = "restrict",
        required = true
    )]
    pub journal_id: Option<RecId>,
    #[field(
        many2one,
        string = "Due from Participants / Operator",
        comodel = "account.account",
        ondelete = "restrict",
        required = true
    )]
    pub receivable_id: Option<RecId>,
    #[field(
        many2one,
        string = "Due to Participants / Operator",
        comodel = "account.account",
        ondelete = "restrict",
        required = true
    )]
    pub payable_id: Option<RecId>,
    #[field(
        many2one,
        string = "Program Expense / Redemption Clearing",
        comodel = "account.account",
        ondelete = "restrict",
        required = true
    )]
    pub benefit_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "account.account",
        ondelete = "restrict",
        required = true,
        string = "POS Voucher Tender Clearing"
    )]
    pub voucher_clearing_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "account.account",
        ondelete = "restrict",
        required = true,
        string = "Expired Benefit Income"
    )]
    pub breakage_id: Option<RecId>,
    #[field(
        many2one,
        string = "Operator Benefit Liability",
        comodel = "account.account",
        ondelete = "restrict",
        required = true
    )]
    pub liability_id: Option<RecId>,
    #[field(
        many2one,
        string = "Outgoing Gift Operation",
        comodel = "stock.picking.type",
        ondelete = "restrict"
    )]
    pub gift_operation_id: Option<RecId>,
}

#[model(name = "membership.settlement",
description = "Network Settlement",
company_access = direct(field = "company_id", branch = "exact", empty = "deny"),
constraints = [
("_entry", "UNIQUE(entry_id)", "This transaction already has a settlement.")
])]
pub struct Settlement {
    #[field(char, string = "Receipt / Reference", required = true)]
    pub name: Option<Arc<str>>,
    #[field(
        many2one,
        string = "Operating Company",
        comodel = "res.company",
        ondelete = "restrict",
        required = true,
        index = true
    )]
    pub company_id: Option<RecId>,
    #[field(
        many2one,
        string = "Program",
        check_company = false,
        comodel = "membership.program",
        ondelete = "restrict",
        required = true,
        index = true
    )]
    pub program_id: Option<RecId>,
    #[field(
        many2one,
        string = "Currency",
        comodel = "res.currency",
        ondelete = "restrict",
        required = true
    )]
    pub currency_id: Option<RecId>,
    #[field(date, string = "Date", required = true)]
    pub date: Option<Date>,
    #[field(
        many2one,
        string = "Source Transaction",
        comodel = "membership.entry",
        ondelete = "restrict",
        required = true
    )]
    pub entry_id: Option<RecId>,
    #[field(
        monetary,
        string = "Net Due to Program Operator",
        currency_field = "currency_id"
    )]
    pub amount: Decimal,
    #[field(
        many2one,
        string = "Participant Journal Entry",
        comodel = "account.move",
        ondelete = "restrict"
    )]
    pub participant_move_id: Option<RecId>,
    #[field(
        many2one,
        string = "Operator Journal Entry",
        check_company = false,
        comodel = "account.move",
        ondelete = "restrict"
    )]
    pub operator_move_id: Option<RecId>,
}

#[model(
    name = "membership.redeem.wizard",
    description = "Redeem Member Points",
    kind = "transient",
    transient_max_age_seconds = 1800
)]
pub struct Redeem {
    #[field(
        many2one,
        string = "Member Card",
        comodel = "membership.card",
        required = true,
        ondelete = "restrict",
        index = true
    )]
    pub card_id: Option<RecId>,
    #[field(selection, string = "Redeem For", selection = [("voucher", "Shopping Voucher"),("reward", "Stock Gift or Lottery")], required = true, default = "voucher")]
    pub kind: Option<Arc<str>>,
    #[field(
        many2one,
        string = "Reward",
        comodel = "membership.reward",
        ondelete = "restrict"
    )]
    pub reward_id: Option<RecId>,
    #[field(
        integer,
        string = "Units / Voucher Points",
        required = true,
        default = 1
    )]
    pub quantity: i32,
}

#[model(
    name = "membership.settlement.post",
    description = "Post Settlements",
    kind = "transient",
    company_access = direct(field = "company_id", branch = "exact", empty = "deny"),
    transient_max_age_seconds = 1800
)]
pub struct PostSettlements {
    #[field(
        many2one,
        string = "Operating Company",
        comodel = "res.company",
        required = true,
        ondelete = "cascade"
    )]
    pub company_id: Option<RecId>,
    #[field(
        many2one,
        string = "Program (empty = all)",
        comodel = "membership.program",
        ondelete = "cascade"
    )]
    pub program_id: Option<RecId>,
    #[field(date, string = "Settlements Up To", required = true)]
    pub date_to: Option<Date>,
}
