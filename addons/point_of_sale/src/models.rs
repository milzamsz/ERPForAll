// SPDX-License-Identifier: MIT OR Apache-2.0
use erp_sdk::prelude::*;

#[model(name="pos.config", description="POS Register", rec_name="name", company_access=direct(field="company_id", branch="exact", empty="deny"), constraints=[("_c0","unique(company_id,code)","Choose a unique register code within the company."),("_c1","CHECK(cash_tolerance >= 0)","Cash tolerance must be nonnegative.")])]
pub struct PosConfig {
    /// The accounts that read this register's events. A Retail Manager chooses them by name,
    /// although only administrators read user accounts.
    #[field(
        many2many,
        comodel = "res.users",
        bypass_search_access,
        string = "Middleware event readers"
    )]
    pub event_reader_ids: Vec<RecId>,
    #[field(text, compute = "_overview_card", string = "POS overview")]
    pub overview_card: Option<Arc<str>>,
    #[field(
        many2one,
        comodel = "pos.session",
        compute = "_dashboard",
        string = "Last closed shift"
    )]
    pub last_closed_session_id: Option<RecId>,
    #[field(char, compute = "_dashboard", string = "Shift status")]
    pub shift_status: Option<Arc<str>>,
    #[field(
        many2one,
        comodel = "res.users",
        compute = "_dashboard",
        string = "Assigned cashier"
    )]
    pub shift_cashier_id: Option<RecId>,
    #[field(
        monetary,
        currency_field = "currency_id",
        compute = "_dashboard",
        string = "Shift sales"
    )]
    pub shift_sales: Decimal,
    #[field(
        monetary,
        currency_field = "currency_id",
        compute = "_dashboard",
        string = "Shift refunds"
    )]
    pub shift_refunds: Decimal,
    #[field(
        monetary,
        currency_field = "currency_id",
        compute = "_dashboard",
        string = "Last closing variance"
    )]
    pub last_variance: Decimal,
    #[field(
        char,
        string = "Store code",
        size = 96,
        help = "Registers at the same location can share a promotion store code. When empty, the register code is used."
    )]
    pub store_code: Option<Arc<str>>,
    #[field(integer, default = 0, readonly = true)]
    pub revision: i32,
    #[field(
        many2one,
        comodel = "account.account",
        required = true,
        ondelete = "restrict"
    )]
    pub cash_transfer_account_id: Option<RecId>,
    #[field(char, required = true)]
    pub name: Option<Arc<str>>,
    #[field(char, required = true)]
    pub code: Option<Arc<str>>,
    #[field(
        many2one,
        comodel = "res.company",
        ondelete = "restrict",
        required = true
    )]
    pub company_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "res.currency",
        related = "company_id.currency_id",
        store = true
    )]
    pub currency_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "product.pricelist",
        ondelete = "restrict",
        required = true
    )]
    pub pricelist_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "stock.picking.type",
        ondelete = "restrict",
        required = true
    )]
    pub picking_type_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "stock.picking.type",
        ondelete = "restrict",
        required = true
    )]
    pub return_type_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "account.journal",
        ondelete = "restrict",
        required = true
    )]
    pub journal_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "account.journal",
        ondelete = "restrict",
        required = true
    )]
    pub sale_journal_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "account.account",
        ondelete = "restrict",
        required = true
    )]
    pub income_account_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "account.account",
        ondelete = "restrict",
        required = true
    )]
    pub difference_account_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "account.account",
        ondelete = "restrict",
        required = true
    )]
    pub cash_account_id: Option<RecId>,
    #[field(many2one, comodel = "membership.program", ondelete = "restrict")]
    pub membership_program_id: Option<RecId>,
    #[field(monetary, currency_field = "currency_id", default = 0)]
    pub cash_tolerance: Decimal,
    #[field(
        many2one,
        comodel = "account.cash.rounding",
        ondelete = "restrict",
        string = "Cash rounding"
    )]
    pub cash_rounding_id: Option<RecId>,
    #[field(boolean, default = true)]
    pub active: bool,
    #[field(many2many, comodel = "product.product")]
    pub product_ids: Vec<RecId>,
    #[field(one2many, comodel = "pos.payment.method", inverse_name = "config_id")]
    pub payment_method_ids: Vec<RecId>,
    #[field(one2many, comodel = "pos.session", inverse_name = "config_id")]
    pub session_ids: Vec<RecId>,
}

#[model(name="pos.payment.method", description="POS Payment Method", rec_name="name", company_access=parent(edge="config_id"), constraints=[("_c0","unique(config_id,code)","Payment codes must be unique within the register.")])]
pub struct PosPaymentMethod {
    #[field(char, required = true)]
    pub name: Option<Arc<str>>,
    #[field(char, required = true)]
    pub code: Option<Arc<str>>,
    #[field(
        many2one,
        comodel = "pos.config",
        ondelete = "restrict",
        required = true
    )]
    pub config_id: Option<RecId>,
    #[field(selection, selection=[("cash","Cash"),("bank","Bank"),("voucher","Voucher")], default="cash", required=true)]
    pub kind: Option<Arc<str>>,
    #[field(
        many2one,
        comodel = "account.account",
        ondelete = "restrict",
        required = true
    )]
    pub account_id: Option<RecId>,
    #[field(boolean, default = true)]
    pub active: bool,
}

#[model(name="pos.session", description="Register Session", rec_name="name", company_access=direct(field="company_id", branch="exact", empty="deny"), constraints=[("_c0","unique(live_register_id)","The register already has an open session."),("_c1","CHECK(ends_at > starts_at)","The shift end must be after its start.")])]
pub struct PosSession {
    #[field(char, required = true)]
    pub name: Option<Arc<str>>,
    #[field(
        many2one,
        comodel = "res.company",
        ondelete = "restrict",
        required = true
    )]
    pub company_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "pos.config",
        ondelete = "restrict",
        required = true
    )]
    pub config_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "res.users",
        ondelete = "restrict",
        required = true
    )]
    pub cashier_id: Option<RecId>,
    #[field(many2one, comodel = "hr.employee", ondelete = "restrict")]
    pub employee_id: Option<RecId>,
    #[field(datetime, required = true)]
    pub starts_at: Option<DateTime>,
    #[field(datetime, required = true)]
    pub ends_at: Option<DateTime>,
    #[field(selection, selection=[("scheduled","Scheduled"),("open","Open"),("closed","Closed"),("cancelled","Cancelled")], default="scheduled", required=true)]
    pub state: Option<Arc<str>>,
    #[field(
        many2one,
        comodel = "res.currency",
        related = "company_id.currency_id",
        store = true
    )]
    pub currency_id: Option<RecId>,
    #[field(monetary, currency_field = "currency_id", default = 0)]
    pub opening_cash: Decimal,
    #[field(
        monetary,
        currency_field = "currency_id",
        compute = "_expected_opening",
        compute_sudo = false,
        readonly = true,
        string = "Expected in drawer",
        help = "The last cash count of this register, or the scheduled float when it has none yet."
    )]
    pub expected_opening: Decimal,
    /// Opening cash minus the expected cash. Nothing is posted for it: the money may have gone to
    /// the bank or the safe.
    #[field(
        monetary,
        currency_field = "currency_id",
        default = 0,
        string = "Opening difference"
    )]
    pub opening_difference: Decimal,
    #[field(text, string = "Reason for opening difference")]
    pub opening_note: Option<Arc<str>>,
    #[field(monetary, currency_field = "currency_id", default = 0)]
    pub counted_cash: Decimal,
    #[field(monetary, currency_field = "currency_id", default = 0)]
    pub expected_cash: Decimal,
    #[field(monetary, currency_field = "currency_id", default = 0)]
    pub cash_difference: Decimal,
    #[field(monetary, currency_field = "currency_id", default = 0)]
    pub sales: Decimal,
    #[field(monetary, currency_field = "currency_id", default = 0)]
    pub refunds: Decimal,
    #[field(text)]
    pub closing_note: Option<Arc<str>>,
    #[field(many2one, comodel = "account.move", ondelete = "restrict")]
    pub move_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "account.move",
        string = "Closing Journal Entry",
        compute = "_closing_journal",
        compute_sudo = false,
        readonly = true
    )]
    pub closing_journal_id: Option<RecId>,
    /// A shift over midnight posts each business day by itself. `move_id` is the last entry.
    #[field(
        many2many,
        comodel = "account.move",
        ondelete = "restrict",
        readonly = true,
        string = "Entries of earlier days"
    )]
    pub earlier_entry_ids: Vec<RecId>,
    #[field(one2many, comodel = "pos.order", inverse_name = "session_id")]
    pub order_ids: Vec<RecId>,
    /// The receipts behind the shift's totals and closing entry: a late one counts here and not on
    /// the shift that sold it.
    #[field(
        one2many,
        comodel = "pos.order",
        inverse_name = "settlement_session_id",
        string = "Receipts of this shift"
    )]
    pub settled_order_ids: Vec<RecId>,
    #[field(
        one2many,
        comodel = "pos.order",
        inverse_name = "session_id",
        domain = [("state", "=", "review")],
        string = "Late receipts in review"
    )]
    pub review_order_ids: Vec<RecId>,
    #[field(one2many, comodel = "pos.cash.event", inverse_name = "session_id")]
    pub cash_events: Vec<RecId>,
    #[field(integer, default = 0)]
    pub revision: i32,
    #[field(many2one, comodel = "pos.config", ondelete = "restrict")]
    pub live_register_id: Option<RecId>,
}

#[model(name="pos.cash.event", description="Cash Movement", rec_name="name", company_access=parent(edge="session_id"))]
pub struct PosCashEvent {
    #[field(char, required = true)]
    pub name: Option<Arc<str>>,
    #[field(
        many2one,
        comodel = "pos.session",
        ondelete = "restrict",
        required = true
    )]
    pub session_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "res.currency",
        related = "session_id.currency_id",
        store = true
    )]
    pub currency_id: Option<RecId>,
    #[field(monetary, currency_field = "currency_id", default = 0)]
    pub amount: Decimal,
    #[field(
        many2one,
        comodel = "res.users",
        ondelete = "restrict",
        required = true
    )]
    pub user_id: Option<RecId>,
}

#[model(name="pos.order", description="POS Receipt", rec_name="name", company_access=direct(field="company_id", branch="exact", empty="deny"), constraints=[("_c0","unique(session_id,key)","This request already has a receipt.")])]
pub struct PosOrder {
    #[field(selection, selection=[("pending","Pending"),("declined","Declined"),("accepted","Accepted")], readonly, string="Late receipt review")]
    pub late_review: Option<Arc<str>>,
    #[field(boolean, compute = "_approval_visible", readonly)]
    pub approval_visible: bool,
    #[field(integer, default = 0, readonly = true)]
    pub revision: i32,
    #[field(char, required = true, index = true)]
    pub name: Option<Arc<str>>,
    #[field(char, required = true)]
    pub key: Option<Arc<str>>,
    #[field(
        many2one,
        comodel = "res.company",
        ondelete = "restrict",
        required = true
    )]
    pub company_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "pos.session",
        ondelete = "restrict",
        required = true
    )]
    pub session_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "res.currency",
        ondelete = "restrict",
        required = true
    )]
    pub currency_id: Option<RecId>,
    #[field(many2one, comodel = "res.partner", ondelete = "restrict")]
    pub partner_id: Option<RecId>,
    #[field(many2one, comodel = "membership.card", ondelete = "restrict")]
    pub member_id: Option<RecId>,
    #[field(date, required = true)]
    pub business_date: Option<Date>,
    #[field(selection, selection=[("paid","Paid"),("refund","Refund"),("review","Review")], default="paid", required=true)]
    pub state: Option<Arc<str>>,
    #[field(text, required = true, groups = "base.group_system")]
    pub payload: Option<Arc<str>>,
    #[field(text, required = true, groups = "base.group_system")]
    pub pricing: Option<Arc<str>>,
    #[field(monetary, currency_field = "currency_id", default = 0)]
    pub total: Decimal,
    #[field(monetary, currency_field = "currency_id", default = 0)]
    pub tax: Decimal,
    #[field(monetary, currency_field = "currency_id", default = 0)]
    pub discount: Decimal,
    #[field(monetary, currency_field = "currency_id", default = 0)]
    pub change: Decimal,
    /// Signed settlement adjustment. Sales, taxes and invoice lines remain at face value.
    #[field(monetary, currency_field = "currency_id", default = 0)]
    pub cash_rounding: Decimal,
    #[field(many2one, comodel = "pos.order", ondelete = "restrict")]
    pub original_id: Option<RecId>,
    #[field(many2one, comodel = "stock.picking", ondelete = "restrict")]
    pub picking_id: Option<RecId>,
    #[field(many2one, comodel = "account.move", ondelete = "restrict")]
    pub invoice_id: Option<RecId>,
    #[field(many2one, comodel = "membership.voucher", ondelete = "restrict")]
    pub voucher_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "account.account",
        ondelete = "restrict",
        readonly = true,
        groups = "base.group_system"
    )]
    pub refund_clearing_id: Option<RecId>,
    #[field(many2one, comodel = "pos.session", ondelete = "restrict")]
    pub settlement_session_id: Option<RecId>,
    #[field(
        selection,
        selection = [("scheduled", "Scheduled"), ("open", "Open"), ("closed", "Closed"), ("cancelled", "Cancelled")],
        related = "settlement_session_id.state",
        string = "Settlement shift status"
    )]
    pub settlement_state: Option<Arc<str>>,
    #[field(one2many, comodel = "pos.order.line", inverse_name = "order_id")]
    pub line_ids: Vec<RecId>,
    #[field(one2many, comodel = "pos.payment", inverse_name = "order_id")]
    pub payment_ids: Vec<RecId>,
}

#[model(name="pos.order.line", description="POS Receipt Line", rec_name="name", company_access=parent(edge="order_id"), constraints=[("_c0","unique(order_id,key)","Line keys must be distinct within a receipt.")])]
pub struct PosOrderLine {
    #[field(
        many2one,
        comodel = "stock.move",
        ondelete = "restrict",
        readonly = true,
        string = "Inventory Move"
    )]
    pub stock_move_id: Option<RecId>,
    #[field(float, digits = "Product Unit", default = 0, readonly = true)]
    pub returned_qty: Decimal,
    #[field(char, required = true)]
    pub name: Option<Arc<str>>,
    #[field(char, required = true)]
    pub key: Option<Arc<str>>,
    #[field(
        many2one,
        comodel = "pos.order",
        ondelete = "restrict",
        required = true
    )]
    pub order_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "product.product",
        ondelete = "restrict",
        required = true
    )]
    pub product_id: Option<RecId>,
    #[field(many2one, comodel = "res.partner", ondelete = "restrict")]
    pub supplier_id: Option<RecId>,
    #[field(many2one, comodel = "uom.uom", ondelete = "restrict", required = true)]
    pub uom_id: Option<RecId>,
    #[field(float, digits = "Product Unit")]
    pub qty: Decimal,
    #[field(
        many2one,
        comodel = "res.currency",
        related = "order_id.currency_id",
        store = true
    )]
    pub currency_id: Option<RecId>,
    #[field(monetary, currency_field = "currency_id", default = 0)]
    pub unit_price: Decimal,
    #[field(monetary, currency_field = "currency_id", default = 0)]
    pub net: Decimal,
    #[field(monetary, currency_field = "currency_id", default = 0)]
    pub tax: Decimal,
    #[field(monetary, currency_field = "currency_id", default = 0)]
    pub total: Decimal,
    #[field(monetary, currency_field = "currency_id", default = 0)]
    pub discount: Decimal,
    #[field(boolean)]
    pub is_gift: bool,
    #[field(many2one, comodel = "pos.order.line", ondelete = "restrict")]
    pub original_line_id: Option<RecId>,
}

#[model(name="pos.payment", description="Receipt Payment", rec_name="method_id", company_access=parent(edge="order_id"))]
pub struct PosPayment {
    #[field(
        many2one,
        comodel = "pos.order",
        ondelete = "restrict",
        required = true
    )]
    pub order_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "pos.payment.method",
        ondelete = "restrict",
        required = true
    )]
    pub method_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "res.currency",
        related = "order_id.currency_id",
        store = true
    )]
    pub currency_id: Option<RecId>,
    #[field(monetary, currency_field = "currency_id", default = 0)]
    pub amount: Decimal,
    /// `amount` is what the customer handed over; this leaves out the change given back.
    #[field(
        monetary,
        currency_field = "currency_id",
        default = 0,
        string = "Amount kept"
    )]
    pub net_amount: Decimal,
    #[field(many2one, comodel = "membership.voucher", ondelete = "restrict")]
    pub voucher_id: Option<RecId>,
}

#[model(name="pos.catalog", description="Register Catalog Version", rec_name="name", company_access=parent(edge="session_id"))]
pub struct PosCatalog {
    #[field(char, required = true)]
    pub name: Option<Arc<str>>,
    #[field(
        many2one,
        comodel = "pos.session",
        ondelete = "restrict",
        required = true
    )]
    pub session_id: Option<RecId>,
    #[field(date, required = true)]
    pub business_date: Option<Date>,
    #[field(text, required = true, groups = "base.group_system")]
    pub document: Option<Arc<str>>,
}
