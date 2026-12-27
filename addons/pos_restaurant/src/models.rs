// SPDX-License-Identifier: MIT OR Apache-2.0
use erp_sdk::prelude::*;

#[model(name="pos.restaurant.floor", description="Dining Floor", order="sequence, name",
    company_access=parent(edge="config_id"),
    constraints=[("_floor_name","UNIQUE(config_id, name)","Each floor needs a distinct name in its POS.")])]
pub struct Floor {
    #[field(char, required = true, size = 100)]
    pub name: Option<Arc<str>>,
    #[field(
        many2one,
        comodel = "pos.config",
        required = true,
        ondelete = "restrict",
        index = true,
        string = "Point of Sale"
    )]
    pub config_id: Option<RecId>,
    #[field(integer, default = 10)]
    pub sequence: i32,
    /// Save capacity changes with the plan in the same ORM transaction.
    #[field(
        one2many,
        comodel = "pos.restaurant.table",
        inverse_name = "floor_id",
        copy = false,
        string = "Dining Tables"
    )]
    pub table_ids: Vec<RecId>,
    /// Shared table positions. The floor manager access rule governs edits.
    #[field(char, size = 24000, string = "Floor Layout")]
    pub table_layout: Option<Arc<str>>,
}

#[model(name="pos.restaurant.table",description="Dining Table",order="floor_id, name",
    company_access=parent(edge="floor_id"),
    constraints=[("_table_name","UNIQUE(floor_id, name)","Table names must be distinct on a floor."),
    ("_capacity","CHECK(seats > 0 AND seats <= 1000)","Set the table capacity between 1 and 1000.")])]
pub struct Table {
    #[field(char, required = true, size = 100)]
    pub name: Option<Arc<str>>,
    #[field(
        many2one,
        comodel = "pos.restaurant.floor",
        required = true,
        ondelete = "restrict",
        index = true
    )]
    pub floor_id: Option<RecId>,
    #[field(integer, required = true, default = 4)]
    pub seats: i32,
}

#[model(name="pos.restaurant.station",description="Preparation Station",order="name",company_access=parent(edge="config_id"),
    constraints=[("_station_name","UNIQUE(config_id, name)","Station names must be distinct within a POS.")])]
pub struct Station {
    #[field(char, required = true, size = 100)]
    pub name: Option<Arc<str>>,
    #[field(
        many2one,
        comodel = "pos.config",
        required = true,
        ondelete = "restrict",
        index = true,
        string = "Point of Sale"
    )]
    pub config_id: Option<RecId>,
}

#[model(name="pos.restaurant.check",description="Restaurant Check",order="id DESC",company_access=parent(edge="session_id"),
    unique_indexes=[("_occupied","(table_id) WHERE state IN ('open','paid') AND table_id IS NOT NULL","This table already has an active check.")],
    constraints=[("_receipt","UNIQUE(order_id)","This POS receipt is already linked to a check."),
    ("_guests","CHECK(guests BETWEEN 1 AND 1000)","Choose between 1 and 1000 guests.")])]
pub struct Check {
    #[field(char, required = true, size = 100)]
    pub name: Option<Arc<str>>,
    #[field(
        many2one,
        comodel = "pos.session",
        required = true,
        ondelete = "restrict",
        index = true
    )]
    pub session_id: Option<RecId>,
    // Waiters share service on a check. They need its register assortment, while the cashier's
    // private shift and its closing figures remain protected by the ordinary POS session rules.
    #[field(
        many2one,
        comodel = "pos.config",
        related = "session_id.config_id",
        store = true
    )]
    pub config_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "pos.restaurant.table",
        ondelete = "restrict",
        index = true
    )]
    pub table_id: Option<RecId>,
    #[field(selection,selection=[("dine_in","Dine In"),("takeaway","Takeaway")],required=true)]
    pub service_mode: Option<Arc<str>>,
    #[field(integer, required = true, default = 1)]
    pub guests: i32,
    #[field(integer, required = true, default = 1)]
    pub revision: i32,
    #[field(selection,selection=[("open","Open"),("paid","Paid – in service"),("closed","Closed"),("merged","Merged"),("cancelled","Cancelled")],required=true,default="open",index=true)]
    pub state: Option<Arc<str>>,
    #[field(
        many2one,
        comodel = "pos.restaurant.check",
        ondelete = "restrict",
        string = "Merged into"
    )]
    pub merged_into_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "pos.order",
        ondelete = "restrict",
        string = "Receipt"
    )]
    pub order_id: Option<RecId>,
    #[field(text, groups = ".", string = "Checkout request")]
    pub checkout_request: Option<Arc<str>>,
    #[field(one2many, comodel = "pos.restaurant.line", inverse_name = "check_id")]
    pub line_ids: Vec<RecId>,
    #[field(one2many, comodel = "pos.restaurant.bill", inverse_name = "check_id")]
    pub bill_ids: Vec<RecId>,
}

#[model(name="pos.restaurant.line", description="Restaurant Item",rec_name="product_id",company_access=parent(edge="check_id"),
    constraints=[("_quantity","CHECK(qty >= 0 AND course BETWEEN 1 AND 99)","Use a nonnegative quantity and a course from 1 to 99.")])]
pub struct Line {
    #[field(
        many2one,
        comodel = "pos.restaurant.check",
        required = true,
        ondelete = "restrict",
        index = true
    )]
    pub check_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "product.product",
        required = true,
        ondelete = "restrict"
    )]
    pub product_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "pos.restaurant.station",
        required = true,
        ondelete = "restrict"
    )]
    pub station_id: Option<RecId>,
    #[field(integer, default = 1, required = true)]
    pub course: i32,
    #[field(float,digits=(16,6),required=true)]
    pub qty: Decimal,
    #[field(char, size = 256, string = "Kitchen note")]
    pub note: Option<Arc<str>>,
    #[field(one2many, comodel = "pos.restaurant.ticket", inverse_name = "line_id")]
    pub ticket_ids: Vec<RecId>,
}

#[model(name="pos.restaurant.ticket",description="Kitchen Ticket",rec_name="line_id",order="id",company_access=parent(edge="line_id"),
    constraints=[("_quantity","CHECK(qty > 0 AND cancelled_qty >= 0 AND cancelled_qty <= qty)","Cancellation must fit within the sent quantity.")])]
pub struct Ticket {
    #[field(
        many2one,
        comodel = "pos.restaurant.line",
        required = true,
        ondelete = "restrict",
        index = true
    )]
    pub line_id: Option<RecId>,
    /// The kitchen needs the table of a ticket. It follows a merged check.
    #[field(
        many2one,
        comodel = "pos.restaurant.check",
        related = "line_id.check_id"
    )]
    pub check_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "pos.restaurant.station",
        required = true,
        ondelete = "restrict",
        index = true
    )]
    pub station_id: Option<RecId>,
    #[field(integer, required = true)]
    pub course: i32,
    #[field(float,digits=(16,6),required=true)]
    pub qty: Decimal,
    #[field(float,digits=(16,6),default=0)]
    pub cancelled_qty: Decimal,
    #[field(char, size = 256)]
    pub note: Option<Arc<str>>,
    #[field(selection,selection=[("sent","Sent"),("ready","Ready"),("served","Served"),("cancelled","Cancelled")],required=true,default="sent",index=true)]
    pub state: Option<Arc<str>>,
}

#[model(name="pos.restaurant.bill",description="Split Bill",order="check_id, sequence",company_access=parent(edge="check_id"),
    constraints=[("_sequence","UNIQUE(check_id, sequence)","Bill numbers must be unique per check.")])]
pub struct Bill {
    #[field(char, required = true, size = 128)]
    pub name: Option<Arc<str>>,
    #[field(integer, required = true)]
    pub sequence: i32,
    #[field(
        many2one,
        comodel = "pos.restaurant.check",
        required = true,
        ondelete = "restrict",
        index = true
    )]
    pub check_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "res.currency",
        required = true,
        ondelete = "restrict"
    )]
    pub currency_id: Option<RecId>,
    #[field(monetary, currency_field = "currency_id")]
    pub net: Decimal,
    #[field(monetary, currency_field = "currency_id")]
    pub tax: Decimal,
    #[field(monetary, currency_field = "currency_id")]
    pub total: Decimal,
    #[field(monetary, currency_field = "currency_id")]
    pub discount: Decimal,
    #[field(text, string = "Allocated receipt items")]
    pub allocation: Option<Arc<str>>,
}

erp_sdk::model_ref!(pub Session = "pos.session");
erp_sdk::model_ref!(pub Register = "pos.config");
