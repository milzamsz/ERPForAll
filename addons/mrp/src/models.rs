// SPDX-License-Identifier: MIT OR Apache-2.0
use erp_sdk::prelude::*;

#[model(name="mrp.workcenter", description="Work Center", rec_name="name", order="id desc",company_access=direct(field="company_id",branch="exact",empty="deny"),
constraints=[("_capacity","CHECK(capacity>0)","Capacity must be positive.")],
)]
pub struct Workcenter {
    #[field(text, compute = "_compute_dashboard_card")]
    pub dashboard_card: Option<Arc<str>>,
    #[field(char, required = true)]
    pub name: Option<Arc<str>>,
    #[field(
        many2one,
        comodel = "res.company",
        index = true,
        ondelete = "restrict",
        required = true
    )]
    pub company_id: Option<RecId>,
    #[field(
        integer,
        string = "Concurrent operations",
        default = 1,
        required = true
    )]
    pub capacity: i32,
    #[field(boolean, string = "Blocked", default = false)]
    pub blocked: bool,
    #[field(text)]
    pub instructions: Option<Arc<str>>,
    #[field(
        one2many,
        string = "Work Orders",
        comodel = "mrp.workorder",
        inverse_name = "workcenter_id"
    )]
    pub workorder_ids: Vec<RecId>,
}

#[model(name="mrp.bom", description="Production Definition", rec_name="name", order="id desc",company_access=direct(field="company_id",branch="exact",empty="deny"),
exclusions=[exclude(name="_published_window",equal=["company_id","product_id"],period=("effective_from","effective_to"),bounds="[]",filter="[('state','=','published')]",message="Published revisions for this product and company must have separate effective dates.")],
constraints=[("_revision","UNIQUE(company_id,product_id,revision)","This product revision already exists."),("_range","CHECK(quantity>0 AND (effective_to IS NULL OR effective_to>=effective_from))","Enter a positive base quantity and a valid date range.")],
)]
pub struct Bom {
    #[field(char, required = true)]
    pub name: Option<Arc<str>>,
    #[field(
        many2one,
        comodel = "res.company",
        index = true,
        ondelete = "restrict",
        required = true
    )]
    pub company_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "product.product",
        index = true,
        ondelete = "restrict",
        required = true
    )]
    pub product_id: Option<RecId>,
    #[field(char, required = true)]
    pub revision: Option<Arc<str>>,
    #[field(selection, selection=[("discrete","Discrete"),("process","Process")], required=true, default="discrete")]
    pub method: Option<Arc<str>>,
    #[field(
        float,
        string = "Base output / batch quantity",
        digits = 0,
        required = true,
        default = 1
    )]
    pub quantity: Decimal,
    #[field(date, string = "Effective From", required = true)]
    pub effective_from: Option<Date>,
    #[field(date, string = "Effective Through")]
    pub effective_to: Option<Date>,
    #[field(selection, selection=[("draft","Draft"),("published","Published")], required=true, default="draft", readonly=true)]
    pub state: Option<Arc<str>>,
    #[field(
        one2many,
        string = "Materials and Outputs",
        comodel = "mrp.bom.line",
        inverse_name = "bom_id"
    )]
    pub line_ids: Vec<RecId>,
    #[field(
        one2many,
        string = "Operations",
        comodel = "mrp.routing.operation",
        inverse_name = "bom_id"
    )]
    pub operation_ids: Vec<RecId>,
}

#[model(name="mrp.routing.operation", description="Production Operation", rec_name="name", order="sequence,id",company_access=parent(edge="bom_id"),
constraints=[("_sequence","UNIQUE(bom_id,sequence)","Use a distinct sequence per operation."),("_duration","CHECK(duration_minutes>0)","Expected duration must be positive.")],
)]
pub struct RoutingOperation {
    #[field(char, required = true)]
    pub name: Option<Arc<str>>,
    /// The operation of the first revision that this one was copied from.
    #[field(
        many2one,
        string = "Original Operation",
        comodel = "mrp.routing.operation",
        index = true,
        ondelete = "set null",
        readonly = true,
        copy = false
    )]
    pub origin_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "mrp.bom",
        index = true,
        ondelete = "restrict",
        required = true
    )]
    pub bom_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "mrp.workcenter",
        index = true,
        ondelete = "restrict",
        required = true
    )]
    pub workcenter_id: Option<RecId>,
    #[field(integer, string = "Sequence", default = 10, required = true)]
    pub sequence: i32,
    #[field(
        float,
        string = "Expected minutes",
        digits = 0,
        required = true,
        default = 1
    )]
    pub duration_minutes: Decimal,
    #[field(selection, string="Time basis", selection=[("variable","Per base output"),("fixed","Fixed per order")], required=true, default="variable")]
    pub basis: Option<Arc<str>>,
    #[field(text)]
    pub instructions: Option<Arc<str>>,
}

#[model(name="mrp.bom.line", description="Production Definition Line", rec_name="product_id", order="id",company_access=parent(edge="bom_id"),
constraints=[("_quantities","CHECK(quantity>0 AND allocation_percent BETWEEN 0 AND 100 AND fixed_cost>=0 AND (fixed_cost=0 OR allocation_percent=0))","Check quantities and choose one cost allocation basis.")],
)]
pub struct BomLine {
    #[field(
        many2one,
        comodel = "uom.uom",
        string = "Unit",
        related = "product_id.uom_id",
        readonly = true
    )]
    pub uom_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "mrp.bom",
        index = true,
        ondelete = "restrict",
        required = true
    )]
    pub bom_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "product.product",
        index = true,
        ondelete = "restrict",
        required = true
    )]
    pub product_id: Option<RecId>,
    #[field(selection, selection=[("component","Component"),("primary","Primary output"),("co_product","Co-product"),("by_product","By-product"),("intermediate","Intermediate output")], required=true, default="component")]
    pub role: Option<Arc<str>>,
    #[field(selection, selection=[("variable","Proportional"),("fixed","Fixed per batch")], required=true, default="variable")]
    pub basis: Option<Arc<str>>,
    #[field(float, string = "Quantity", digits = 0, required = true, default = 1)]
    pub quantity: Decimal,
    #[field(
        many2one,
        comodel = "mrp.routing.operation",
        index = true,
        ondelete = "restrict"
    )]
    pub operation_id: Option<RecId>,
    #[field(
        many2one,
        string = "Explode phantom revision",
        comodel = "mrp.bom",
        index = true,
        ondelete = "restrict"
    )]
    pub phantom_bom_id: Option<RecId>,
    #[field(selection, selection=[("manual","Manual"),("backflush","Backflush")], required=true, default="manual")]
    pub issue_method: Option<Arc<str>>,
    #[field(
        float,
        string = "Cost share (%)",
        digits = 0,
        required = true,
        default = 0
    )]
    pub allocation_percent: Decimal,
    #[field(
        float,
        string = "Fixed cost per output unit",
        digits = 0,
        required = true,
        default = 0
    )]
    pub fixed_cost: Decimal,
}

#[model(name="mrp.production", description="Manufacturing Order", rec_name="name", order="id desc",company_access=direct(field="company_id",branch="exact",empty="deny"),
constraints=[("_qty","CHECK(quantity>0 AND produced_qty>=0)","The order quantity must be positive.")],
)]
pub struct Production {
    #[field(char, string = "Components", compute = "_compute_availability")]
    pub availability: Option<Arc<str>>,
    #[field(text, string = "Short close reason", readonly = true, copy = false)]
    pub short_close_reason: Option<Arc<str>>,
    #[field(text, string = "Cancellation reason", readonly = true, copy = false)]
    pub cancel_reason: Option<Arc<str>>,
    #[field(
        char,
        string = "Reference",
        required = true,
        readonly = true,
        default = "New",
        copy = false
    )]
    pub name: Option<Arc<str>>,
    #[field(
        many2one,
        comodel = "res.company",
        index = true,
        ondelete = "restrict",
        required = true
    )]
    pub company_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "mrp.bom",
        index = true,
        ondelete = "restrict",
        required = true
    )]
    pub bom_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "product.product",
        index = true,
        ondelete = "restrict",
        required = true
    )]
    pub product_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "stock.warehouse",
        index = true,
        ondelete = "restrict",
        required = true
    )]
    pub warehouse_id: Option<RecId>,
    #[field(
        many2one,
        string = "Stock bin",
        comodel = "stock.location",
        index = true,
        ondelete = "restrict",
        required = true
    )]
    pub stock_location_id: Option<RecId>,
    #[field(
        many2one,
        string = "WIP location",
        comodel = "stock.location",
        index = true,
        ondelete = "restrict",
        required = true
    )]
    pub production_location_id: Option<RecId>,
    #[field(float, string = "To produce", digits = 0, required = true, default = 1)]
    pub quantity: Decimal,
    #[field(float, string = "Produced", digits = 0, required = true, default = 0)]
    pub produced_qty: Decimal,
    #[field(datetime, string = "Scheduled Start")]
    pub scheduled_date: Option<DateTime>,
    #[field(selection, selection=[("draft","Draft"),("released","Released"),("progress","In progress"),("produced","Produced"),("closed","Closed"),("cancel","Cancelled")], required=true, default="draft", readonly=true)]
    pub state: Option<Arc<str>>,
    #[field(
        one2many,
        string = "Work Orders",
        comodel = "mrp.workorder",
        inverse_name = "production_id"
    )]
    pub workorder_ids: Vec<RecId>,
    #[field(
        one2many,
        string = "Requirements and Outputs",
        comodel = "mrp.material",
        inverse_name = "production_id"
    )]
    pub material_ids: Vec<RecId>,
    #[field(
        one2many,
        string = "Production Events",
        comodel = "mrp.event",
        inverse_name = "production_id"
    )]
    pub event_ids: Vec<RecId>,
}

#[model(name="mrp.workorder", description="Shop Floor Operation", rec_name="name", order="sequence,id",company_access=direct(field="company_id",branch="exact",empty="deny"),
constraints=[("_operation","UNIQUE(production_id,operation_id)","This operation has already been released."),("_schedule","CHECK(planned_end IS NULL OR planned_start IS NULL OR planned_end > planned_start)","The operation must finish after it starts.")],
)]
pub struct Workorder {
    #[field(
        many2one,
        string = "Preceding Operation",
        comodel = "mrp.workorder",
        index = true,
        ondelete = "restrict",
        readonly = true
    )]
    pub predecessor_id: Option<RecId>,
    #[field(
        one2many,
        string = "Operator confirmations",
        comodel = "mrp.operation.confirmation",
        inverse_name = "workorder_id"
    )]
    pub confirmation_ids: Vec<RecId>,
    #[field(char, required = true)]
    pub name: Option<Arc<str>>,
    #[field(
        many2one,
        comodel = "res.company",
        index = true,
        ondelete = "restrict",
        required = true
    )]
    pub company_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "mrp.production",
        index = true,
        ondelete = "restrict",
        required = true
    )]
    pub production_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "mrp.routing.operation",
        index = true,
        ondelete = "restrict",
        required = true
    )]
    pub operation_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "mrp.workcenter",
        index = true,
        ondelete = "restrict",
        required = true
    )]
    pub workcenter_id: Option<RecId>,
    #[field(integer, string = "Sequence", default = 10, required = true)]
    pub sequence: i32,
    #[field(text)]
    pub instructions: Option<Arc<str>>,
    #[field(
        float,
        string = "Planned minutes",
        digits = 0,
        required = true,
        default = 1
    )]
    pub duration_minutes: Decimal,
    #[field(datetime, string = "Scheduled Start")]
    pub planned_start: Option<DateTime>,
    #[field(datetime, string = "Scheduled Finish")]
    pub planned_end: Option<DateTime>,
    #[field(selection, selection=[("ready","Ready"),("running","Running"),("paused","Paused"),("done","Done"),("cancel","Cancelled")], required=true, default="ready", readonly=true)]
    pub state: Option<Arc<str>>,
    #[field(datetime, string = "Timer started")]
    pub started_at: Option<DateTime>,
    #[field(
        float,
        string = "Actual minutes",
        digits = (16, 8),
        required = true,
        default = 0
    )]
    pub actual_minutes: Decimal,
}

#[model(name="mrp.material", description="Order Material / Output", rec_name="product_id", order="id desc",company_access=direct(field="company_id",branch="exact",empty="deny"),
)]
pub struct Material {
    #[field(
        many2one,
        comodel = "uom.uom",
        string = "Released Unit",
        index = true,
        ondelete = "restrict",
        required = true
    )]
    pub uom_id: Option<RecId>,
    #[field(
        float,
        digits = 0,
        compute = "_compute_available_qty",
        string = "Free loose stock at bin"
    )]
    pub available_qty: Decimal,
    #[field(
        many2one,
        comodel = "res.company",
        index = true,
        ondelete = "restrict",
        required = true
    )]
    pub company_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "mrp.production",
        index = true,
        ondelete = "restrict",
        required = true
    )]
    pub production_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "mrp.bom.line",
        index = true,
        ondelete = "restrict",
        required = true
    )]
    pub bom_line_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "product.product",
        index = true,
        ondelete = "restrict",
        required = true
    )]
    pub product_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "mrp.workorder",
        index = true,
        ondelete = "restrict"
    )]
    pub workorder_id: Option<RecId>,
    #[field(selection, selection=[("component","Component"),("primary","Primary output"),("co_product","Co-product"),("by_product","By-product"),("intermediate","Intermediate output")], required=true, default="component")]
    pub role: Option<Arc<str>>,
    #[field(
        float,
        string = "Planned quantity",
        digits = 0,
        required = true,
        default = 0
    )]
    pub planned_qty: Decimal,
    #[field(
        float,
        string = "Posted quantity",
        digits = 0,
        required = true,
        default = 0
    )]
    pub done_qty: Decimal,
    #[field(
        float,
        string = "Cost share (%)",
        digits = 0,
        required = true,
        default = 0
    )]
    pub allocation_percent: Decimal,
    #[field(
        float,
        string = "Fixed cost per unit",
        digits = 0,
        required = true,
        default = 0
    )]
    pub fixed_cost: Decimal,
    #[field(selection, selection=[("manual","Manual"),("backflush","Backflush")], required=true, default="manual")]
    pub issue_method: Option<Arc<str>>,
}

#[model(name="mrp.event", description="Production Transaction", rec_name="name", order="id desc",company_access=direct(field="company_id",branch="exact",empty="deny"),
constraints=[("_key","UNIQUE(production_id,event_key)","Request identity must be unique per order."),("_qty","CHECK(quantity>0)","Event quantity must be positive."),("_move","UNIQUE(move_id)","A stock move can belong to only one event."),("_backflush","UNIQUE(trigger_event_id,material_id)","A production receipt can backflush this requirement once.")],
)]
pub struct Event {
    #[field(
        many2one,
        string = "Backflushed for",
        comodel = "mrp.event",
        index = true,
        ondelete = "restrict",
        readonly = true
    )]
    pub trigger_event_id: Option<RecId>,
    #[field(
        char,
        string = "Reference",
        required = true,
        readonly = true,
        default = "New",
        copy = false
    )]
    pub name: Option<Arc<str>>,
    #[field(
        many2one,
        comodel = "res.company",
        index = true,
        ondelete = "restrict",
        required = true
    )]
    pub company_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "mrp.production",
        index = true,
        ondelete = "restrict",
        required = true
    )]
    pub production_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "mrp.workorder",
        index = true,
        ondelete = "restrict"
    )]
    pub workorder_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "mrp.material",
        index = true,
        ondelete = "restrict",
        required = true
    )]
    pub material_id: Option<RecId>,
    #[field(many2one, comodel = "stock.lot", index = true, ondelete = "restrict")]
    pub lot_id: Option<RecId>,
    #[field(selection, selection=[("consume","Consume"),("produce","Produce"),("scrap","Scrap"),("rework","Rework"),("unbuild","Unbuild")], required=true, default="consume")]
    pub kind: Option<Arc<str>>,
    #[field(float, string = "Quantity", digits = 0, required = true, default = 1)]
    pub quantity: Decimal,
    #[field(char, string = "Request identity", copy = false)]
    pub event_key: Option<Arc<str>>,
    #[field(
        many2one,
        comodel = "stock.picking",
        index = true,
        ondelete = "restrict"
    )]
    pub picking_id: Option<RecId>,
    #[field(many2one, comodel = "stock.move", index = true, ondelete = "restrict")]
    pub move_id: Option<RecId>,
    #[field(
        many2one,
        string = "Original transaction",
        comodel = "mrp.event",
        index = true,
        ondelete = "restrict"
    )]
    pub original_id: Option<RecId>,
    #[field(text, string = "Reason")]
    pub reason: Option<Arc<str>>,
    #[field(selection, selection=[("draft","Draft"),("posted","Posted")], required=true, default="draft", readonly=true)]
    pub state: Option<Arc<str>>,
}

/// Time-clock evidence is inserted only by successful shop-floor transitions.
#[model(name="mrp.operation.confirmation",description="Operation Confirmation",rec_name="action",order="id desc",company_access=parent(edge="workorder_id"),
constraints=[("_request","UNIQUE(workorder_id,event_key)","This operation confirmation is already recorded.")])]
pub struct OperationConfirmation {
    #[field(boolean, string = "State changed", default = true)]
    pub changed: bool,
    #[field(
        many2one,
        comodel = "mrp.workorder",
        index = true,
        ondelete = "restrict",
        required = true
    )]
    pub workorder_id: Option<RecId>,
    #[field(char, string = "Request identity", copy = false)]
    pub event_key: Option<Arc<str>>,
    #[field(selection,selection=[("start","Start / Resume"),("pause","Pause"),("finish","Finish")],required=true)]
    pub action: Option<Arc<str>>,
}

/// A per-company write fence serializes validation of the entire effective component graph.
#[model(name="mrp.publication.gate",description="Engineering Publication Lock",rec_name="company_id",company_access=direct(field="company_id",branch="exact",empty="deny"),
constraints=[("_company","UNIQUE(company_id)","A company has a single engineering publication lock.")])]
pub struct PublicationGate {
    #[field(
        many2one,
        comodel = "res.company",
        index = true,
        ondelete = "cascade",
        required = true
    )]
    pub company_id: Option<RecId>,
}
