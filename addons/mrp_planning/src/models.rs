// SPDX-License-Identifier: MIT OR Apache-2.0
use erp_sdk::prelude::*;

#[model(name = "mrp.plan", description = "Warehouse Plan", check_company_auto = true, company_access = direct(field = "company_id", branch = "exact", empty = "deny"), keys = [key(name = "_warehouse", fields = ["warehouse_id"], message = "There is already a manufacturing plan for this warehouse.")], constraints = [("_horizon","CHECK (date_to >= date_from AND date_to - date_from <= 730)","Use a planning horizon of up to two years.")])]
pub struct MrpPlan {
    #[field(char, required = true, string = "Plan")]
    pub name: Option<Arc<str>>,
    #[field(
        many2one,
        comodel = "stock.warehouse",
        ondelete = "restrict",
        check_company = true,
        required = true
    )]
    pub warehouse_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "res.company",
        related = "warehouse_id.company_id",
        store = true,
        readonly = true,
        index = true
    )]
    pub company_id: Option<RecId>,
    #[field(date, required = true, string = "Start")]
    pub date_from: Option<Date>,
    #[field(date, required = true, string = "Through")]
    pub date_to: Option<Date>,
}

#[model(name = "mrp.forecast", description = "Weekly Production Forecast", check_company_auto = true, company_access = direct(field = "company_id", branch = "exact", empty = "deny"), rec_name = "product_id", order = "warehouse_id, product_id, period_start", keys = [key(name = "_bucket", fields = ["warehouse_id","product_id","period_start"], message = "One forecast is allowed for each product, warehouse and week.")], constraints = [("_monday", "CHECK (extract(isodow FROM period_start) = 1)", "Select the Monday that begins the forecast week."),("_quantity","CHECK (quantity >= 0 AND quantity < 'Infinity')","Forecast quantity must be finite and nonnegative.")])]
pub struct MrpForecast {
    #[field(
        many2one,
        comodel = "stock.warehouse",
        ondelete = "restrict",
        check_company = true,
        required = true
    )]
    pub warehouse_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "res.company",
        related = "warehouse_id.company_id",
        store = true,
        readonly = true,
        index = true
    )]
    pub company_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "product.product",
        ondelete = "restrict",
        check_company = true,
        required = true
    )]
    pub product_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "uom.uom",
        related = "product_id.uom_id",
        readonly = true,
        string = "Unit"
    )]
    pub uom_id: Option<RecId>,
    #[field(date, required = true, string = "Week beginning")]
    pub period_start: Option<Date>,
    #[field(
        float,
        digits = "Product Unit",
        required = true,
        string = "Forecast",
        default = 0
    )]
    pub quantity: Decimal,
    #[field(
        float,
        digits = "Product Unit",
        compute = "_compute_projection",
        readonly = true,
        string = "Opening stock"
    )]
    pub opening_qty: Decimal,
    #[field(
        float,
        digits = "Product Unit",
        compute = "_compute_projection",
        readonly = true,
        string = "Effective demand"
    )]
    pub demand_qty: Decimal,
    #[field(
        float,
        digits = "Product Unit",
        compute = "_compute_projection",
        readonly = true,
        string = "Committed replenishment"
    )]
    pub replenishment_qty: Decimal,
    #[field(
        float,
        digits = "Product Unit",
        compute = "_compute_projection",
        readonly = true,
        string = "Suggested replenishment"
    )]
    pub proposed_supply_qty: Decimal,
    #[field(
        float,
        digits = "Product Unit",
        compute = "_compute_projection",
        readonly = true,
        string = "Projected closing stock"
    )]
    pub projected_qty: Decimal,
    #[field(
        boolean,
        compute = "_compute_projection",
        readonly = true,
        string = "Live projection available"
    )]
    pub projection_available: bool,
}

#[model(name = "mrp.supply.rule", description = "Manufacturing Supply Rule", check_company_auto = true, company_access = direct(field = "company_id", branch = "exact", empty = "deny"), rec_name = "product_id", keys = [key(name = "_product_wh", fields = ["warehouse_id", "product_id"], message = "Only one supply rule is allowed per warehouse and product.")], constraints = [("_parameters","CHECK (lead_days BETWEEN 0 AND 3650 AND lot_multiple > 0 AND lot_multiple < 'Infinity' AND safety_stock >= 0 AND safety_stock < 'Infinity' AND (sourcing <> 'buy' OR vendor_id IS NOT NULL))","Choose a vendor for buying, a positive lot multiple, a safety stock of zero or more, and a valid lead time.")])]
pub struct MrpSupplyRule {
    #[field(
        many2one,
        comodel = "stock.warehouse",
        ondelete = "restrict",
        check_company = true,
        required = true
    )]
    pub warehouse_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "res.company",
        related = "warehouse_id.company_id",
        store = true,
        readonly = true,
        index = true
    )]
    pub company_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "product.product",
        ondelete = "restrict",
        check_company = true,
        required = true
    )]
    pub product_id: Option<RecId>,
    #[field(selection, selection = [("make","Make"),("buy","Buy")], required = true, default = "make")]
    pub sourcing: Option<Arc<str>>,
    #[field(
        many2one,
        comodel = "res.partner",
        ondelete = "restrict",
        check_company = true
    )]
    pub vendor_id: Option<RecId>,
    #[field(integer, required = true, default = 0, string = "Lead time (days)")]
    pub lead_days: i32,
    #[field(
        float,
        digits = "Product Unit",
        required = true,
        string = "Order multiple",
        default = 1
    )]
    pub lot_multiple: Decimal,
    #[field(
        float,
        digits = "Product Unit",
        required = true,
        string = "Safety stock",
        default = 0
    )]
    pub safety_stock: Decimal,
}

#[model(name = "mrp.supply.proposal", description = "Supply Proposal", check_company_auto = true, company_access = direct(field = "company_id", branch = "exact", empty = "deny"), rec_name = "product_id", order = "need_date, id", constraints = [("_supply","CHECK (quantity > 0 AND quantity < 'Infinity' AND start_date <= need_date AND ((sourcing='make' AND bom_id IS NOT NULL) OR (sourcing='buy' AND vendor_id IS NOT NULL)))","A proposal must identify positive supply and its source."),("_approval","CHECK ((state='proposed' AND production_id IS NULL AND purchase_id IS NULL) OR (state='approved' AND ((sourcing='make' AND production_id IS NOT NULL AND purchase_id IS NULL) OR (sourcing='buy' AND purchase_id IS NOT NULL AND production_id IS NULL))))","An approved proposal must link exactly its own supply document.")])]
pub struct MrpSupplyProposal {
    #[field(
        boolean,
        compute = "_approval_visible",
        compute_sudo = false,
        readonly = true,
        copy = false
    )]
    pub approval_visible: bool,
    #[field(
        many2one,
        comodel = "mrp.plan",
        index = true,
        ondelete = "restrict",
        check_company = true,
        required = true
    )]
    pub plan_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "res.company",
        related = "plan_id.company_id",
        store = true,
        readonly = true,
        index = true
    )]
    pub company_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "product.product",
        ondelete = "restrict",
        check_company = true,
        required = true
    )]
    pub product_id: Option<RecId>,
    #[field(date, required = true, string = "Required")]
    pub need_date: Option<Date>,
    #[field(date, required = true, string = "Start procurement")]
    pub start_date: Option<Date>,
    #[field(
        float,
        digits = "Product Unit",
        required = true,
        string = "Proposed quantity"
    )]
    pub quantity: Decimal,
    #[field(selection, selection = [("make","Make"),("buy","Buy")], required = true)]
    pub sourcing: Option<Arc<str>>,
    #[field(char, required = true, string = "Demand source")]
    pub source: Option<Arc<str>>,
    #[field(char, required = true, string = "Source model")]
    pub source_model: Option<Arc<str>>,
    #[field(bigint, required = true, string = "Source record")]
    pub source_record: BigInt,
    #[field(
        many2one,
        comodel = "mrp.bom",
        ondelete = "restrict",
        check_company = true
    )]
    pub bom_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "res.partner",
        ondelete = "restrict",
        check_company = true
    )]
    pub vendor_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "mrp.production",
        index = true,
        ondelete = "cascade",
        check_company = true
    )]
    pub production_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "purchase.order",
        index = true,
        ondelete = "restrict",
        check_company = true
    )]
    pub purchase_id: Option<RecId>,
    #[field(selection, selection = [("proposed","Proposed"),("approved","Approved")], default = "proposed", required = true)]
    pub state: Option<Arc<str>>,
}

#[model(name = "mrp.capacity.window", description = "Work Center Shift or Downtime", check_company_auto = true, company_access = direct(field = "company_id", branch = "exact", empty = "deny"), order = "start_at, id", constraints = [("_interval","CHECK (end_at > start_at)","The end must follow the start.")])]
pub struct MrpCapacityWindow {
    #[field(char, required = true, string = "Shift or reason")]
    pub name: Option<Arc<str>>,
    #[field(
        many2one,
        comodel = "mrp.workcenter",
        ondelete = "restrict",
        check_company = true,
        required = true
    )]
    pub workcenter_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "res.company",
        related = "workcenter_id.company_id",
        store = true,
        readonly = true,
        index = true
    )]
    pub company_id: Option<RecId>,
    #[field(selection, selection = [("shift","Working shift"),("down","Downtime")], required = true, default = "shift")]
    pub kind: Option<Arc<str>>,
    #[field(datetime, required = true, string = "Starts at")]
    pub start_at: Option<DateTime>,
    #[field(datetime, required = true, string = "Ends at")]
    pub end_at: Option<DateTime>,
}
