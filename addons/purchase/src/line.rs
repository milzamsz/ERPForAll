// SPDX-License-Identifier: MIT OR Apache-2.0
//! A line created with a product and without a price takes it from the product's vendor price
//! for the order's vendor (the seller service of `product`, never a second selection), else from
//! the product cost, converted to the line's unit and the order's currency. Subtotal, tax and
//! total come from the tax computation of `account` (`erp_addon_account::tax::compute`) and are
//! written after every create, write and delete together with the order's totals. The amounts,
//! the selected vendor price and the received quantity are never written by a client.

use std::collections::{BTreeMap, BTreeSet};

use erp_addon_account::tax::compute::{self, AmountType, BaseLine, TaxDef, TaxKind};
use erp_addon_base::money::{CURRENCY_ROUNDING_MODE, RoundingTable, convert, convert_with};
use erp_addon_product::{SellerInfo, SellerQuery};
use erp_addon_uom::conversion::{price_exact, quantity_rounded};
use erp_addon_uom::models::load_unit;
use erp_sdk::Command;
use erp_sdk::money::{ExactRatio, Increment, RateDateRule, RoundingMode};
use erp_sdk::prelude::*;

use crate::order::refuse_context_defaults;

/// The order lines of [`erp_addon_account::tax::drop_replaced`].
#[erp_sdk::migration(addon = "purchase", version = "1.23", stage = post)]
pub async fn drop_replaced_taxes(
    tx: &mut Transaction,
    _from: &erp_sdk::migrations::SemverVersion,
) -> Result<()> {
    erp_addon_account::tax::drop_replaced(
        tx,
        "account_tax_purchase_order_line_rel",
        "purchase_order_line_id",
        "SELECT i.id, i.price_subtotal, i.price_tax, c.rounding, false
         FROM purchase_order_line i JOIN purchase_order o ON o.id=i.order_id
         JOIN res_currency c ON c.id=o.currency_id",
    )
    .await
}

/// Fields only this module writes: the amounts, the quantities in the product unit, the vendor
/// price the line was priced from, and the billed quantities with their private bill links.
pub(crate) const COMPUTED: [&str; 12] = [
    "price_subtotal",
    "price_tax",
    "price_inventory_tax",
    "price_total",
    "product_uom_qty",
    "selected_seller_id",
    "direct_bill_line_ids",
    "qty_invoiced",
    "qty_to_invoice",
    "product_qty_received",
    "product_qty_invoiced",
    "price_subtotal_cc",
];

/// The received quantity and its method, filled by the receipt slices.
pub(crate) const RECEIVED: [&str; 2] = ["qty_received", "qty_received_method"];

/// Related fields of the order that only its buttons set; a write through the line would reach the order.
const ORDER_OPERATION: [&str; 2] = ["state", "date_approve"];

/// The stored copies of the order's company and vendor: the company rule of the line reads the
/// first, so neither is ever written through a line; the order's fields are the only source.
const ORDER_COPIES: [&str; 2] = ["company_id", "partner_id"];

/// The line form proposes a price only together with a change of one of these.
const PRICED_BY: [&str; 3] = ["product_id", "uom_id", "product_qty"];

const MICROS_PER_DAY: i64 = 86_400_000_000;

/// `purchase.order.line`: product, description, quantity, unit, planned date, price, discount,
/// taxes and the computed amounts.
#[model(
    name = "purchase.order.line",
    description = "Purchase Order Line",
    order = "order_id, sequence, id",
    check_company_auto = true,
    company_access = direct(field = "company_id", branch = "exact", empty = "deny", parent = "order_id"),
    constraints = [(
        "_display_content",
        "CHECK (display_type IS NULL OR (COALESCE(btrim(name), '') <> '' AND product_id IS NULL AND uom_id IS NULL AND date_planned IS NULL AND qty_received_method IS NULL AND COALESCE(product_qty,0)=0 AND COALESCE(price_unit,0)=0 AND COALESCE(technical_price_unit,0)=0 AND COALESCE(discount,0)=0 AND COALESCE(qty_received,0)=0 AND request_line_id IS NULL AND asset_id IS NULL AND analytic_account_id IS NULL AND (analytic_distribution IS NULL OR analytic_distribution = '{}'::jsonb)))",
        "A purchase section or note needs text and cannot carry commercial quantities, prices, dates or accounting assignments."
    )],
)]
pub struct PurchaseOrderLine {
    /// The order the line belongs to; deleting the order deletes its lines.
    #[field(
        many2one,
        comodel = "purchase.order",
        required = true,
        ondelete = "cascade",
        index = true,
        string = "Order Reference"
    )]
    pub order_id: Option<RecId>,
    /// The position of the line on its order.
    #[field(integer, default = 10, string = "Sequence")]
    pub sequence: i32,
    /// A section or note in the document's original item sequence.
    #[field(
        selection,
        selection = [("line_section", "Section"), ("line_note", "Note")],
        string = "Line Type"
    )]
    pub display_type: Option<Arc<str>>,
    /// The product bought; required to confirm the order.
    #[field(
        many2one,
        comodel = "product.product",
        ondelete = "restrict",
        index = "btree_not_null",
        string = "Product"
    )]
    pub product_id: Option<RecId>,
    /// The text the vendor reads; the product's purchase description when none is given.
    #[field(text, string = "Description")]
    pub name: Option<Arc<str>>,
    /// The quantity ordered, in the line's unit.
    #[field(
        float,
        digits = "Product Unit",
        required = true,
        default = 1,
        string = "Quantity"
    )]
    pub product_qty: Decimal,
    /// The quantity in the product's own unit.
    #[field(
        float,
        digits = "Product Unit",
        readonly = true,
        copy = false,
        string = "Total Quantity"
    )]
    pub product_uom_qty: Decimal,
    /// The unit of the quantity and the price; the product's unit when none is given.
    #[field(many2one, comodel = "uom.uom", ondelete = "restrict", string = "Unit")]
    pub uom_id: Option<RecId>,
    /// Inventory, packaging and applicable supplier units.
    #[field(
        many2many,
        comodel = "uom.uom",
        compute = "_compute_allowed_uom_ids",
        string = "Allowed Units"
    )]
    pub allowed_uom_ids: Vec<RecId>,
    /// The date the goods are expected: the order deadline plus the vendor's lead time.
    #[field(datetime, index = true, copy = false, string = "Expected Arrival")]
    pub date_planned: Option<DateTime>,
    /// The price of one unit, in the order currency, before the discount.
    #[field(
        float,
        digits = "Product Price",
        required = true,
        default = 0,
        string = "Unit Price"
    )]
    pub price_unit: Decimal,
    /// The price the line was last priced at; differs from the unit price once a person set it.
    /// The default 0 lets the line form send it with the untouched default price (see `fill_line`).
    #[field(float, digits = "Product Price", copy = false, default = 0)]
    pub technical_price_unit: Decimal,
    /// Discount in percent.
    #[field(float, digits = "Discount", default = 0, string = "Discount (%)")]
    pub discount: Decimal,
    /// The taxes of the line; the product's vendor taxes of the order company when none are given.
    /// An archived tax stays on the lines that have it.
    #[field(
        many2many,
        comodel = "account.tax",
        relation = "account_tax_purchase_order_line_rel",
        column1 = "purchase_order_line_id",
        column2 = "account_tax_id",
        check_company = true,
        context = [("active_test", false)],
        ondelete = "restrict",
        string = "Taxes"
    )]
    pub tax_ids: Vec<RecId>,
    /// Approved internal demand which supplied this item on the draft RFQ.
    #[field(
        many2one,
        comodel = "purchase.request.line",
        ondelete = "restrict",
        check_company = true,
        index = "btree_not_null",
        readonly = true,
        copy = false,
        string = "Request Line"
    )]
    pub request_line_id: Option<RecId>,
    /// Cost Center / Analytic Account charged by this purchase line (checked against Budget AVC).
    #[field(
        many2one,
        comodel = "account.analytic.account",
        check_company = true,
        ondelete = "set null",
        index = "btree_not_null",
        string = "Cost Center"
    )]
    pub analytic_account_id: Option<RecId>,
    /// Percentages keyed by combinations of analytic accounts from distinct plans.
    #[field(json, string = "Analytic distribution")]
    pub analytic_distribution: Option<erp_sdk::serde_json::Value>,
    /// Service period carried to the resulting accounting line.
    #[field(date, copy = false, string = "Service Start")]
    pub service_start_date: Option<Date>,
    #[field(date, copy = false, string = "Service End")]
    pub service_end_date: Option<Date>,
    /// Optional Construction in Progress (CIP) asset accumulating costs from this purchase line.
    #[field(
        many2one,
        comodel = "account.asset",
        check_company = true,
        ondelete = "set null",
        index = "btree_not_null",
        string = "CIP Asset"
    )]
    pub asset_id: Option<RecId>,
    /// The vendor price row the line was priced from, if any.
    #[field(
        many2one,
        comodel = "product.supplierinfo",
        readonly = true,
        copy = false,
        ondelete = "set null",
        string = "Selected Vendor Price"
    )]
    pub selected_seller_id: Option<RecId>,
    /// Amount without taxes, in the order currency.
    #[field(
        monetary,
        currency_field = "currency_id",
        readonly = true,
        copy = false,
        string = "Subtotal"
    )]
    pub price_subtotal: Decimal,
    /// The taxes of the line, in the order currency.
    #[field(
        monetary,
        currency_field = "currency_id",
        readonly = true,
        copy = false,
        string = "Tax"
    )]
    pub price_tax: Decimal,
    /// Portion of the line tax included in the cost of stock receipts.
    #[field(
        monetary,
        currency_field = "currency_id",
        readonly = true,
        copy = false,
        string = "Tax Included in Inventory Cost"
    )]
    pub price_inventory_tax: Decimal,
    /// Amount with taxes, in the order currency.
    #[field(
        monetary,
        currency_field = "currency_id",
        readonly = true,
        copy = false,
        string = "Total"
    )]
    pub price_total: Decimal,
    /// The order's company.
    #[field(
        many2one,
        comodel = "res.company",
        related = "order_id.company_id",
        store = true,
        copy = false,
        index = true,
        string = "Company"
    )]
    pub company_id: Option<RecId>,
    /// The order's state.
    #[field(
        selection,
        selection = [
            ("draft", "RFQ"),
            ("sent", "RFQ Sent"),
            ("to approve", "To Approve"),
            ("purchase", "Purchase Order"),
            ("cancel", "Cancelled")
        ],
        related = "order_id.state",
        string = "Status"
    )]
    pub state: Option<Arc<str>>,
    /// The order's vendor.
    #[field(
        many2one,
        comodel = "res.partner",
        related = "order_id.partner_id",
        store = true,
        copy = false,
        index = "btree_not_null",
        string = "Partner"
    )]
    pub partner_id: Option<RecId>,
    /// The order's currency.
    #[field(
        many2one,
        comodel = "res.currency",
        related = "order_id.currency_id",
        string = "Currency"
    )]
    pub currency_id: Option<RecId>,
    /// The order's deadline.
    #[field(datetime, related = "order_id.date_order", string = "Order Deadline")]
    pub date_order: Option<DateTime>,
    /// The order's approval date.
    #[field(
        datetime,
        related = "order_id.date_approve",
        string = "Confirmation Date"
    )]
    pub date_approve: Option<DateTime>,
    /// How the received quantity is known; another addon adds its value with `selection_add`.
    #[field(
        selection,
        selection = [("manual", "Manual")],
        default = "manual",
        readonly = true,
        copy = false,
        string = "Received Qty Method"
    )]
    pub qty_received_method: Option<Arc<str>>,
    /// The quantity received, in the line's unit; zero until the receipt slices fill it.
    #[field(
        float,
        digits = "Product Unit",
        readonly = true,
        copy = false,
        default = 0,
        string = "Received Qty"
    )]
    pub qty_received: Decimal,
    /// The private links to the vendor bill items made from this line (Accounting reads them, a
    /// buyer only sees the quantities below).
    #[field(
        one2many,
        comodel = "purchase.direct.bill.line",
        inverse_name = "purchase_line_id",
        readonly = true,
        copy = false,
        // no `groups`: the order's bill count, which a buyer reads, depends on this field
        string = "Vendor Bill Items"
    )]
    pub direct_bill_line_ids: Vec<RecId>,
    /// The quantity on linked draft and posted vendor bills less linked vendor credit notes, in
    /// the line's unit ([`crate::billing`]).
    #[field(
        float,
        digits = "Product Unit",
        compute = "_compute_qty_invoiced",
        store = true,
        string = "Billed Qty"
    )]
    pub qty_invoiced: Decimal,
    /// What is left to bill on a confirmed order under the product's bill control: the ordered or
    /// received quantity less the billed one ([`crate::billing`]).
    #[field(
        float,
        digits = "Product Unit",
        compute = "_compute_qty_to_invoice",
        store = true,
        string = "Quantity to Bill"
    )]
    pub qty_to_invoice: Decimal,
    /// The received quantity in the product's own unit, next to `product_uom_qty`, for reports that
    /// add lines in several units.
    #[field(
        float,
        digits = "Product Unit",
        compute = "_compute_product_quantities",
        store = true,
        string = "Received in Product Unit"
    )]
    pub product_qty_received: Decimal,
    /// The billed quantity in the product's own unit.
    #[field(
        float,
        digits = "Product Unit",
        compute = "_compute_product_quantities",
        store = true,
        string = "Billed in Product Unit"
    )]
    pub product_qty_invoiced: Decimal,
    /// The currency of the order's company.
    #[field(
        many2one,
        comodel = "res.currency",
        related = "company_id.currency_id",
        string = "Company Currency"
    )]
    pub company_currency_id: Option<RecId>,
    /// `price_subtotal` in the company currency at the order's stored rate, for reports that add
    /// orders in several currencies.
    #[field(
        monetary,
        currency_field = "company_currency_id",
        compute = "_compute_price_subtotal_cc",
        store = true,
        string = "Subtotal in Company Currency"
    )]
    pub price_subtotal_cc: Decimal,
    /// Non-blocking notice from the line product. Computed elevated, but empty when the caller's own
    /// rights cannot read the product.
    #[field(
        text,
        compute = "_compute_purchase_line_warn_msg",
        compute_sudo = true,
        readonly = true,
        copy = false,
        string = "Product notice"
    )]
    pub purchase_line_warn_msg: Option<Arc<str>>,
}

#[methods(PurchaseOrderLine, addon = "purchase")]
impl PurchaseOrderLine {
    #[compute(depends = ["product_id", "product_id.uom_id", "product_id.uom_ids", "product_id.extra_uom_ids", "company_id", "product_id.seller_ids.product_id", "product_id.seller_ids.company_id", "product_id.seller_ids.uom_id"], depends_context = ["uid", "allowed_company_ids"])]
    async fn _compute_allowed_uom_ids(
        this: &RecordSet<PurchaseOrderLine>,
        tx: &mut Transaction,
        out: &mut Assign<'_, PurchaseOrderLine>,
    ) -> Result<()> {
        for (index, line) in this.as_records().iter().enumerate() {
            let units = erp_addon_product::packaging::OrderUnits::Purchase
                .allowed(tx, &line)
                .await?;
            out.set(index, PurchaseOrderLine::ALLOWED_UOM_IDS, units)?;
        }
        Ok(())
    }

    #[constrains("display_type", "tax_ids")]
    async fn _check_display_taxes(
        this: &RecordSet<PurchaseOrderLine>,
        tx: &mut Transaction,
    ) -> Result<()> {
        let lines = this.as_records();
        tx.flush_model(lines.model_id()).await?;
        // A hidden or archived tax is still an assignment on the document.
        if !tx
            .query(
                "SELECT 1 FROM purchase_order_line l
                 JOIN account_tax_purchase_order_line_rel r ON r.purchase_order_line_id=l.id
                 WHERE l.id=ANY($1) AND l.display_type IS NOT NULL LIMIT 1",
                &[&lines.ids()],
            )
            .await?
            .is_empty()
        {
            return Err(Error::validation(
                "A purchase section or note cannot carry taxes.",
            ));
        }
        Ok(())
    }

    #[onchange("display_type")]
    async fn _onchange_display_type(
        this: &RecordSet<PurchaseOrderLine>,
        tx: &mut Transaction,
    ) -> Result<OnchangeResult> {
        let line = this.as_records();
        if matches!(line.cell(tx, "display_type").await?, Cell::Str(_)) {
            line.write_base(
                tx,
                RawVals::new()
                    .set_cell("product_id", Cell::Null)
                    .set_cell("uom_id", Cell::Null)
                    .set_cell("date_planned", Cell::Null)
                    .set_cell("product_qty", Cell::Decimal(Decimal::ZERO))
                    .set_cell("price_unit", Cell::Decimal(Decimal::ZERO))
                    .set_cell("technical_price_unit", Cell::Decimal(Decimal::ZERO))
                    .set_cell("discount", Cell::Decimal(Decimal::ZERO))
                    .set_cell("asset_id", Cell::Null)
                    .set_cell("analytic_account_id", Cell::Null)
                    .set_cell("analytic_distribution", Cell::Null)
                    .set_commands("tax_ids", [Command::Set(vec![])]),
            )
            .await?;
        }
        Ok(OnchangeResult::none())
    }

    #[constrains("analytic_account_id")]
    async fn _check_feature_analytic_account_id(
        this: &RecordSet<PurchaseOrderLine>,
        tx: &mut Transaction,
    ) -> Result<()> {
        erp_addon_account::feature_gates::check_commercial_dimension(
            tx,
            this.as_records(),
            "analytic_account_id",
        )
        .await
    }

    #[constrains("analytic_distribution")]
    async fn _check_feature_analytic_distribution(
        this: &RecordSet<PurchaseOrderLine>,
        tx: &mut Transaction,
    ) -> Result<()> {
        erp_addon_account::feature_gates::check_commercial_dimension(
            tx,
            this.as_records(),
            "analytic_distribution",
        )
        .await
    }

    #[constrains("asset_id")]
    async fn _check_feature_asset_id(
        this: &RecordSet<PurchaseOrderLine>,
        tx: &mut Transaction,
    ) -> Result<()> {
        erp_addon_account::feature_gates::check_commercial_dimension(
            tx,
            this.as_records(),
            "asset_id",
        )
        .await
    }

    #[constrains("analytic_distribution", "order_id")]
    async fn _check_analytic_distribution(
        this: &RecordSet<PurchaseOrderLine>,
        tx: &mut Transaction,
    ) -> Result<()> {
        use erp_addon_analytic::dimensions::{Usage, validate_record};
        for row in this.as_records().iter() {
            if !matches!(row.cell(tx, "analytic_distribution").await?, Cell::Json(_)) {
                continue;
            }
            let parent = row.related(tx, "order_id").await?;
            let company = parent.related(tx, "company_id").await?.int()?;
            let date = match parent.cell(tx, "date_order").await? {
                Cell::DateTime(at) => at.date(),
                Cell::Date(date) => date,
                _ => row.env().context_today()?,
            };
            validate_record(tx, &row, company, date, Usage::Assignment).await?;
        }
        Ok(())
    }

    /// Proposes unit, description, vendor taxes, price, discount, planned date and line amounts
    /// when the product changes in a form before Save.
    #[onchange("product_id")]
    async fn _onchange_product_id(
        this: &RecordSet<PurchaseOrderLine>,
        tx: &mut Transaction,
    ) -> Result<OnchangeResult> {
        onchange_line_product(tx, this.as_records()).await
    }

    /// Reprices when unit or quantity changes (unless set by hand or agreed) and refreshes line
    /// amounts.
    #[onchange("uom_id", "product_qty")]
    async fn _onchange_qty_uom(
        this: &RecordSet<PurchaseOrderLine>,
        tx: &mut Transaction,
    ) -> Result<OnchangeResult> {
        onchange_line_qty_uom(tx, this.as_records()).await
    }

    /// Takes the discount that the save gives a price typed under a new vendor or deadline.
    #[onchange("price_unit")]
    async fn _onchange_price_unit(
        this: &RecordSet<PurchaseOrderLine>,
        tx: &mut Transaction,
    ) -> Result<OnchangeResult> {
        onchange_line_price(tx, this.as_records()).await
    }

    /// Refreshes line subtotal, tax and total when price, discount or taxes change.
    #[onchange("price_unit", "discount", "tax_ids")]
    async fn _onchange_amounts(
        this: &RecordSet<PurchaseOrderLine>,
        tx: &mut Transaction,
    ) -> Result<OnchangeResult> {
        onchange_line_amounts(tx, this.as_records()).await
    }

    /// Refuses the computed and received fields, fills unit, description, taxes, price, discount
    /// and planned date from the product and the order's vendor, then writes the amounts and the
    /// order totals.
    #[method(override)]
    async fn create(
        this: &RecordSet<PurchaseOrderLine>,
        tx: &mut Transaction,
        mut vals_list: Vec<RawVals>,
        sup: Super,
    ) -> Result<Records> {
        let env = this.env().clone();
        refuse_context_defaults(&env, &["request_line_id"], "purchase order line")?;
        refuse_context_defaults(&env, &COMPUTED, "purchase order line")?;
        refuse_context_defaults(&env, &RECEIVED, "purchase order line")?;
        refuse_context_defaults(&env, &ORDER_OPERATION, "purchase order line")?;
        refuse_context_defaults(&env, &ORDER_COPIES, "purchase order line")?;
        let mut order_ids = BTreeSet::new();
        for vals in &vals_list {
            refuse_line_fields(vals, false)?;
            order_ids.insert(id_of(vals.get("order_id"), "order_id")?.ok_or_else(|| {
                Error::validation("A purchase order line needs its order (order_id).")
            })?);
        }
        let heads = order_heads(tx, &env, &order_ids).await?;
        refuse_closed(&heads, &order_ids, "add lines to", false)?;
        let before = decided_totals(tx, &env, &heads).await?;
        for vals in &mut vals_list {
            let order = id_of(vals.get("order_id"), "order_id")?.unwrap_or_default();
            if !vals.contains("display_type")
                && let Some(Value::Str(kind)) = env.context().get("default_display_type")
            {
                vals.insert("display_type".into(), Cell::Str(kind));
            }
            if matches!(vals.get("display_type"), Some(Cell::Str(_))) {
                vals.insert("qty_received_method".into(), Cell::Null);
                if !vals.contains("product_qty") {
                    vals.insert("product_qty".into(), Cell::Decimal(Decimal::ZERO));
                }
            } else {
                fill_line(tx, &env, &heads[&order], vals).await?;
            }
        }
        let lines = sup.call(tx, this.as_records(), (vals_list,)).await?;
        erp_addon_product::packaging::OrderUnits::Purchase
            .check(tx, &lines)
            .await?;
        sync_lines(tx, &env, &lines).await?;
        refuse_unapproved_raise(tx, &env, &heads, &before).await?;
        let confirmed_orders: Vec<i64> = heads
            .iter()
            .filter(|(_, h)| h.state == "purchase")
            .map(|(id, _)| *id)
            .collect();
        if !confirmed_orders.is_empty() {
            crate::order::sync_order_commitments(tx, &env, &confirmed_orders).await?;
        }
        Ok(lines)
    }

    #[constrains("asset_id")]
    async fn _check_asset_is_active_cip(
        this: &RecordSet<PurchaseOrderLine>,
        tx: &mut Transaction,
    ) -> Result<()> {
        let asset_ids: Vec<i64> = this
            .mapped(tx, PurchaseOrderLine::ASSET_ID)
            .await?
            .into_iter()
            .flatten()
            .map(|id| id.get())
            .collect();
        if asset_ids.is_empty() {
            return Ok(());
        }
        let bad = tx
            .query(
                "SELECT name::text, COALESCE(asset_type, 'normal')::text, COALESCE(state, 'draft')::text \
                 FROM account_asset \
                 WHERE id = ANY($1::int8[]) \
                   AND (COALESCE(asset_type, 'normal') <> 'cip' \
                        OR COALESCE(state, 'draft') NOT IN ('draft', 'cip')) \
                 LIMIT 1",
                &[&asset_ids],
            )
            .await?;
        if let Some(row) = bad.first() {
            let name: String = row.try_get(0).map_err(db_error)?;
            let atype: String = row.try_get(1).map_err(db_error)?;
            let state: String = row.try_get(2).map_err(db_error)?;
            return Err(Error::validation(format!(
                "Asset '{name}' (type '{atype}', status '{state}') cannot be linked on a purchase order line: select an active Construction in Progress (CIP) asset."
            )));
        }
        Ok(())
    }

    /// Refuses the computed and received fields and a move to another order, and edits of lines of
    /// cancelled or locked orders; prices again the lines whose quantity or unit changed and whose
    /// price was not set by hand; then the amounts and the order totals.
    #[method(override)]
    async fn write(
        this: &RecordSet<PurchaseOrderLine>,
        tx: &mut Transaction,
        mut vals: RawVals,
        sup: Super,
    ) -> Result<()> {
        // the form leaves out a proposed price that equals the former one
        if !vals.contains("price_unit")
            && PRICED_BY.iter().any(|field| vals.contains(field))
            && let Some(price) = vals.get("technical_price_unit").cloned()
        {
            vals.insert("price_unit".into(), price);
        }
        refuse_line_fields(&vals, true)?;
        let lines = this.as_records().clone();
        if let Some(kind) = vals.get("display_type") {
            let display = matches!(kind, Cell::Str(_));
            if lines
                .cells(tx, "display_type")
                .await?
                .iter()
                .any(|previous| matches!(previous, Cell::Str(_)) != display)
            {
                return Err(Error::validation(
                    "A commercial purchase line and a section or note cannot be converted into one another.",
                ));
            }
        }
        if let Some(target_order) = vals.get("order_id").cloned() {
            if lines.is_empty() {
                return Err(Error::validation(
                    "A purchase order line cannot move to another order; delete it and add a new one.",
                ));
            }
            let current_orders = lines.cells(tx, "order_id").await?;
            if current_orders.iter().any(|cur| cur != &target_order) {
                return Err(Error::validation(
                    "A purchase order line cannot move to another order; delete it and add a new one.",
                ));
            }
            vals.remove("order_id");
        }
        if lines.is_empty() {
            return sup.call(tx, &lines, (vals,)).await;
        }
        refuse_consequences(tx, &lines, &vals).await?;
        if !vals.contains("product_id")
            && !vals.contains("uom_id")
            && !vals.contains("display_type")
        {
            return write_lines(tx, &lines, vals, sup).await;
        }
        tx.savepoint(async move |tx| {
            write_lines(tx, &lines, vals, sup).await?;
            crate::direct_bill_integrity::check_purchase_items(tx, &lines).await
        })
        .await
    }

    /// Lines of confirmed, cancelled or locked orders stay; the order totals follow.
    #[method(override)]
    async fn unlink(
        this: &RecordSet<PurchaseOrderLine>,
        tx: &mut Transaction,
        sup: Super,
    ) -> Result<()> {
        let lines = this.as_records().clone();
        if lines.is_empty() {
            return sup.call(tx, &lines, ()).await;
        }
        let env = this.env().clone();
        let order_ids: BTreeSet<i64> = line_orders(tx, &lines).await?.into_values().collect();
        let heads = order_heads(tx, &env, &order_ids).await?;
        refuse_closed(&heads, &order_ids, "delete lines of", true)?;
        let before = decided_totals(tx, &env, &heads).await?;
        sup.call(tx, &lines, ()).await?;
        sync_orders(tx, &env, &order_ids).await?;
        // without a discount line the order costs more
        refuse_unapproved_raise(tx, &env, &heads, &before).await
    }

    /// Notify installed purchase review extensions when their relational source changes.
    #[method]
    async fn _invalidate_purchase_bill_review(
        _this: &RecordSet<PurchaseOrderLine>,
        tx: &mut Transaction,
    ) -> Result<()> {
        tx.invalidate_model("account.move.line", Some(crate::bill_source_review::FIELDS))
            .await
    }
}

/// Per line: description, order number, product, unit, received quantity, net billed quantity,
/// ordered quantity and the count of linked bill items. The bill items are those of
/// [`crate::billing`]: draft and posted, bills adding and vendor credit notes subtracting.
const LINE_CONSEQUENCES: &str = "SELECT l.id::int8, COALESCE(l.name, ''), o.name, l.product_id::int8, \
    l.uom_id::int8, COALESCE(l.qty_received, 0)::numeric, COALESCE(b.net, 0)::numeric, \
    COALESCE(l.product_qty, 0)::numeric, COALESCE(b.linked, 0)::int8 \
    FROM purchase_order_line l JOIN purchase_order o ON o.id = l.order_id \
    LEFT JOIN billed b ON b.line_id = l.id WHERE l.id = ANY($1) ORDER BY l.id";

/// Refuses, on lines with received goods or linked bill items, a new product or unit, and a
/// quantity below what was received or what the linked bills net to (bills less vendor credit
/// notes), naming the line and its order. The identity guard holds while any linked item is active,
/// a fully credited one included; the floor follows the net quantity. Stricter than the reference,
/// which checks neither on a write: the receipts and bills keep the line's product, unit and quantity.
async fn refuse_consequences(tx: &mut Transaction, lines: &Records, vals: &RawVals) -> Result<()> {
    let id_of = |field: &str| match vals.get(field) {
        Some(Cell::Id(id)) => Some(*id),
        _ => None,
    };
    let quantity = match vals.get("product_qty") {
        Some(cell) => Some(amount(cell, "product_qty")?),
        None => None,
    };
    let identity = vals.contains("product_id") || vals.contains("uom_id");
    if !identity && quantity.is_none() {
        return Ok(());
    }
    // the write right first: the refusal names the line and its order
    lines.check_access(tx, erp_sdk::Operation::Write).await?;
    tx.flush().await?;
    let sql = format!(
        "WITH billed AS ({}) {LINE_CONSEQUENCES}",
        crate::billing::billed_lines_sql()
    );
    for row in tx.query(&sql, &[&lines.ids()]).await? {
        let line: String = row.try_get(1).map_err(db_error)?;
        // the first line of the description names the line, when it has one
        let line = match line.lines().next() {
            Some(first) if !first.trim().is_empty() => format!(" {first}"),
            _ => String::new(),
        };
        let order: String = row.try_get(2).map_err(db_error)?;
        let product: Option<i64> = row.try_get(3).map_err(db_error)?;
        let unit: Option<i64> = row.try_get(4).map_err(db_error)?;
        let received: Decimal = row.try_get(5).map_err(db_error)?;
        let net: Decimal = row.try_get(6).map_err(db_error)?;
        let ordered: Decimal = row.try_get(7).map_err(db_error)?;
        let linked: i64 = row.try_get(8).map_err(db_error)?;
        if received.is_zero() && linked == 0 {
            continue;
        }
        let moved = (vals.contains("product_id") && id_of("product_id") != product)
            || (vals.contains("uom_id") && id_of("uom_id") != unit);
        if moved {
            return Err(Error::user(format!(
                "The purchase order line{line} of {order} has received or billed goods: its product and unit can no longer change."
            )));
        }
        // a raise or an unchanged quantity passes, even while still below the floor
        let floor = received.max(net);
        if let Some(asked) = quantity.filter(|asked| *asked < floor && *asked < ordered) {
            let hint = if received >= net {
                "return the goods first"
            } else {
                "correct the bill first"
            };
            return Err(Error::user(format!(
                "The quantity of the purchase order line{line} of {order} cannot go below what was received or billed ({} asked, {} received, {} billed); {hint}.",
                asked.normalize(),
                received.normalize(),
                net.normalize()
            )));
        }
    }
    Ok(())
}

fn db_error(error: impl std::error::Error + Send + Sync + 'static) -> Error {
    Error::db("Reading what a purchase order line received and billed failed.").with_source(error)
}

/// The totals, in the order currency, of the approved orders of `heads` and of those that wait for
/// their approval, before a line change. A line change leaves the currency of the order, so these
/// totals compare like with like.
async fn decided_totals(
    tx: &mut Transaction,
    env: &Env,
    heads: &BTreeMap<i64, OrderHead>,
) -> Result<BTreeMap<i64, Decimal>> {
    let decided: Vec<i64> = heads
        .iter()
        .filter(|(_, head)| matches!(&*head.state, "purchase" | "to approve"))
        .map(|(id, _)| *id)
        .collect();
    if decided.is_empty() {
        return Ok(BTreeMap::new());
    }
    let orders = env
        .records("purchase.order")?
        .browse(decided.iter().copied())?;
    let cells = orders.cells(tx, "amount_total").await?;
    orders
        .ids()
        .into_iter()
        .zip(cells.iter())
        .map(|(id, cell)| Ok((id, amount(cell, "amount_total")?)))
        .collect()
}

/// A change of lines may not take the total of an approved order above what the caller may
/// approve: the approval read the total as it was, so a raise past the limit needs a user who
/// may approve it (V11). A raise is a higher total in the order currency; the question
/// itself converts into the company currency. A lower total, and a raise inside the limit, pass.
/// An order that waits is still asked at its approval; `_check_raise` sees the raise of both.
async fn refuse_unapproved_raise(
    tx: &mut Transaction,
    env: &Env,
    heads: &BTreeMap<i64, OrderHead>,
    before: &BTreeMap<i64, Decimal>,
) -> Result<()> {
    if before.is_empty() {
        return Ok(());
    }
    let orders = env
        .records("purchase.order")?
        .browse(before.keys().copied())?;
    let after = orders.cells(tx, "amount_total").await?;
    let raised: Vec<i64> = before
        .iter()
        .zip(after.iter())
        .map(|((id, old), cell)| Ok((*id, amount(cell, "amount_total")? > *old)))
        .collect::<Result<Vec<_>>>()?
        .into_iter()
        .filter_map(|(id, raised)| raised.then_some(id))
        .collect();
    if raised.is_empty() {
        return Ok(());
    }
    let approved: Vec<i64> = raised
        .iter()
        .copied()
        .filter(|id| heads.get(id).is_some_and(|h| h.state == "purchase"))
        .collect();
    if !approved.is_empty() {
        // one answer per order, in id order, as the approval question gives them
        let allowed: Vec<bool> = orders
            .browse(approved.iter().copied())?
            .call(tx, "_approval_allowed", ())
            .await?;
        let refused: Vec<String> = approved
            .iter()
            .zip(allowed)
            .filter(|(_, ok)| !ok)
            .filter_map(|(id, _)| heads.get(id).map(|h| h.name.clone()))
            .collect();
        if !refused.is_empty() {
            return Err(Error::access(format!(
                "These purchase orders are approved, and this change takes their total above what \
                 you may approve; ask a purchase administrator to make it: {}.",
                refused.join(", ")
            )));
        }
    }
    orders.browse(raised)?.call(tx, "_check_raise", ()).await
}

/// Apply the ordinary purchase-line changes, including the product's dependent defaults.
async fn write_lines(
    tx: &mut Transaction,
    lines: &Records,
    vals: RawVals,
    sup: Super<(RawVals,), ()>,
) -> Result<()> {
    let env = lines.env().clone();
    let orders = line_orders(tx, lines).await?;
    let order_ids: BTreeSet<i64> = orders.values().copied().collect();
    let heads = order_heads(tx, &env, &order_ids).await?;
    refuse_closed(&heads, &order_ids, "change lines of", false)?;
    crate::request_exposure::guard_closed_quantity(tx, lines, &vals).await?;
    let written: BTreeSet<String> = vals
        .iter()
        .map(|(name, _)| name)
        .chain(vals.iter_commands().map(|(name, _)| name))
        .map(str::to_owned)
        .collect();
    let priced = price_given(&vals)?;
    let proposal = match vals.get("price_unit") {
        Some(price) if !priced && PRICED_BY.iter().any(|field| written.contains(*field)) => {
            Some(amount(price, "price_unit")?)
        }
        _ => None,
    };
    let products = lines.cells(tx, "product_id").await?;
    if let Some(product) = vals.get("product_id")
        && products
            .iter()
            .zip(lines.cells(tx, "request_line_id").await?)
            .any(|(old, source)| old != product && matches!(source, Cell::Id(_)))
    {
        return Err(Error::validation(
            "Keep the product of the purchase request. Add a separate line for another product.",
        ));
    }
    let units = lines.cells(tx, "uom_id").await?;
    // the agreed prices that a form opened earlier, or on another unit, proposes to replace
    let mut agreed = BTreeMap::new();
    if let Some(proposal) = proposal {
        for (id, line) in lines.ids().into_iter().zip(lines.iter()) {
            if !negotiable(&heads[&orders[&id]].state) && !priced_at(tx, &line, proposal).await? {
                agreed.insert(id, price_cells(tx, &line).await?);
            }
        }
    }
    let before = decided_totals(tx, &env, &heads).await?;
    sup.call(tx, lines, (vals,)).await?;
    let replaced: Vec<bool> = lines
        .cells(tx, "product_id")
        .await?
        .iter()
        .zip(&products)
        .map(|(now, before)| now != before)
        .collect();
    if written.contains("product_id") {
        for (id, &replaced) in lines.ids().into_iter().zip(&replaced) {
            let head = &heads[&orders[&id]];
            refill_for_product(tx, &env, head, id, &written, replaced).await?;
        }
    }
    if written.contains("product_id") || written.contains("uom_id") {
        erp_addon_product::packaging::OrderUnits::Purchase
            .check(tx, lines)
            .await?;
    }
    if !priced {
        let changed = lines.cells(tx, "uom_id").await?;
        for (i, id) in lines.ids().into_iter().enumerate() {
            let head = &heads[&orders[&id]];
            let line = env.records("purchase.order.line")?.browse([id])?;
            // an agreed price does not follow the quantity
            let open =
                negotiable(&head.state) && (proposal.is_some() || written.contains("product_qty"));
            if replaced[i] || changed[i] != units[i] || open {
                let given = Given {
                    price: false,
                    discount: written.contains("discount"),
                };
                reprice_line(tx, &line, &head.pricing(), HeadChange::default(), given).await?;
            } else if let Some(cells) = agreed.remove(&id) {
                line.write_base(tx, cells).await?;
            }
        }
    }
    sync_lines(tx, &env, lines).await?;
    refuse_unapproved_raise(tx, &env, &heads, &before).await?;
    if [
        "product_id",
        "uom_id",
        "product_qty",
        "price_unit",
        "discount",
        "analytic_account_id",
        "analytic_distribution",
        "asset_id",
        "tax_ids",
    ]
    .iter()
    .any(|field| written.contains(*field))
    {
        let confirmed_orders: Vec<i64> = heads
            .iter()
            .filter(|(_, h)| h.state == "purchase")
            .map(|(id, _)| *id)
            .collect();
        if !confirmed_orders.is_empty() {
            crate::order::sync_order_commitments(tx, &env, &confirmed_orders).await?;
        }
    }
    if [
        "product_id",
        "uom_id",
        "product_qty",
        "price_unit",
        "discount",
    ]
    .iter()
    .any(|field| written.contains(*field))
    {
        invalidate_bill_comparisons(tx).await?;
    }
    Ok(())
}

/// Refresh transaction-local bill review fields after changing their purchase or receipt source.
///
/// # Errors
///
/// Propagates ORM cache invalidation errors.
pub async fn invalidate_bill_comparisons(tx: &mut Transaction) -> Result<()> {
    let lines = tx.env().records("purchase.order.line")?;
    lines
        .call::<(), ()>(tx, "_invalidate_purchase_bill_review", ())
        .await
}

/// After a new product on an existing line: unit, vendor taxes and description of the new product,
/// each unless the same write gave it (the price follows through `reprice_line`, unless it was
/// set by hand).
async fn refill_for_product(
    tx: &mut Transaction,
    env: &Env,
    head: &OrderHead,
    id: i64,
    written: &BTreeSet<String>,
    replaced: bool,
) -> Result<()> {
    let line = env.records("purchase.order.line")?.browse([id])?;
    let Some(product) = id_of(Some(&line.cell(tx, "product_id").await?), "product_id")? else {
        return Ok(());
    };
    let company_env = env.with_company(head.company)?;
    let record = company_env.records("product.product")?.browse([product])?;
    let mut set = RawVals::new();
    if !written.contains("uom_id") {
        let unit = id_of(Some(&record.cell(tx, "uom_id").await?), "uom_id")?
            .ok_or_else(|| Error::invariant(format!("product {product} has no unit")))?;
        set = set.set_cell("uom_id", Cell::Id(unit));
    }
    if !written.contains("name") {
        set = set.set_cell(
            "name",
            description(tx, &record)
                .await?
                .map_or(Cell::Null, Cell::Str),
        );
    }
    if !written.contains("tax_ids") {
        let taxes =
            erp_addon_account::fpos::product_taxes(tx, &record, false, Some(head.partner)).await?;
        set = set.set_commands("tax_ids", [Command::Set(taxes)]);
    }
    // the vendor price row and discount of the former product are no longer this line's, nor is its
    // price unless it was set by hand; a line priced again takes the new ones
    if replaced {
        if !written.contains("price_unit") && !hand_priced(tx, &line).await? {
            set = set
                .set_cell("price_unit", Cell::Decimal(Decimal::ZERO))
                .set_cell("technical_price_unit", Cell::Decimal(Decimal::ZERO));
        }
        set = set.set_cell("selected_seller_id", Cell::Null);
        if !written.contains("discount") {
            set = set.set_cell("discount", Cell::Decimal(Decimal::ZERO));
        }
    }
    line.write_base(tx, set).await
}

/// What changed on an order beside its currency. A new vendor replaces the former one's discount,
/// price row and taxes; a new vendor or deadline moves the expected arrival.
#[derive(Clone, Copy, Default)]
pub(crate) struct HeadChange {
    pub(crate) vendor: bool,
    pub(crate) deadline: bool,
    /// The vendor, currency and deadline a saved order had before.
    pub(crate) former: Option<(i64, i64, DateTime)>,
    pub(crate) former_agreement: Option<i64>,
}

/// What the same write gives for a line that is priced again.
#[derive(Clone, Copy, Default)]
struct Given {
    price: bool,
    discount: bool,
}

/// The lines of `orders` priced again under their changed vendor, currency or deadline, those of
/// `typed` for a price that the same write gives them; then the amounts and totals follow.
pub(crate) async fn reprice_orders(
    tx: &mut Transaction,
    env: &Env,
    orders: &BTreeMap<i64, HeadChange>,
    typed: &BTreeSet<i64>,
) -> Result<()> {
    let ids: Vec<i64> = orders.keys().copied().collect();
    let lines = env
        .sudo(true)
        .records("purchase.order.line")?
        .search(tx, &Domain::condition("order_id", Operator::In, ids)?)
        .await?;
    if lines.is_empty() {
        return Ok(());
    }
    let owners = line_orders(tx, &lines).await?;
    let heads = order_heads(tx, env, &orders.keys().copied().collect()).await?;
    let before = decided_totals(tx, env, &heads).await?;
    for id in lines.ids() {
        let order = owners[&id];
        let line = env.records("purchase.order.line")?.browse([id])?;
        let given = Given {
            price: typed.contains(&id),
            discount: false,
        };
        reprice_line(tx, &line, &heads[&order].pricing(), orders[&order], given).await?;
    }
    sync_lines(tx, env, &lines).await?;
    refuse_unapproved_raise(tx, env, &heads, &before).await?;
    // another vendor or currency is another decision, also at the same or a lower figure
    let moved: Vec<i64> = before
        .into_keys()
        .filter(|id| {
            let currency = orders[id].former.map(|(_, currency, _)| currency);
            orders[id].vendor || currency != Some(heads[id].currency)
        })
        .collect();
    if moved.is_empty() {
        return Ok(());
    }
    env.records("purchase.order")?
        .browse(moved)?
        .call(tx, "_check_raise", ())
        .await
}

/// What a line reads of its order.
struct OrderHead {
    name: String,
    state: String,
    locked: bool,
    company: i64,
    currency: i64,
    partner: i64,
    agreement: Option<i64>,
    date_order: DateTime,
}

/// Whether the prices of an order in `state` are open: neither waiting for approval nor agreed.
fn negotiable(state: &str) -> bool {
    matches!(state, "draft" | "sent")
}

impl OrderHead {
    fn pricing(&self) -> OnchangeHead {
        OnchangeHead {
            company: self.company,
            currency: self.currency,
            partner: Some(self.partner),
            agreement: self.agreement,
            date_order: self.date_order,
        }
    }
}

fn id_of(cell: Option<&Cell>, field: &str) -> Result<Option<i64>> {
    match cell {
        None | Some(Cell::Null | Cell::Bool(false)) => Ok(None),
        Some(Cell::Id(id)) => Ok(RecId::from_raw(*id)
            .and_then(|rec| rec.as_real().or(rec.origin()))
            .map(|rec| rec.get())),
        Some(Cell::Int(id)) => Ok(Some(i64::from(*id))),
        Some(other) => Err(Error::validation(format!(
            "{field} takes a record id, not {other:?}."
        ))),
    }
}

fn ids_of(cell: &Cell) -> Vec<i64> {
    match cell {
        Cell::Ids(ids) => ids
            .iter()
            .filter_map(|id| id.as_real().or(id.origin()).map(|id| id.get()))
            .collect(),
        _ => Vec::new(),
    }
}

pub(crate) fn amount(cell: &Cell, field: &str) -> Result<Decimal> {
    match cell {
        Cell::Null | Cell::Bool(false) => Ok(Decimal::ZERO),
        Cell::Decimal(value) => Ok(*value),
        Cell::Int(value) => Ok(Decimal::from(*value)),
        Cell::Float(value) => Decimal::try_from(*value)
            .map_err(|e| Error::validation(format!("{field} {value} is not exact: {e}"))),
        other => Err(Error::validation(format!(
            "{field} takes a number, not {other:?}."
        ))),
    }
}

fn value_amount(value: Option<&Value>, field: &str) -> Result<Decimal> {
    match value {
        None | Some(Value::False) => Ok(Decimal::ZERO),
        Some(Value::Decimal(d)) => Ok(*d),
        Some(Value::Int(i)) => Ok(Decimal::from(*i)),
        Some(Value::Float(f)) => Decimal::try_from(*f)
            .map_err(|e| Error::internal(format!("vendor price {field} {f}: {e}"))),
        Some(other) => Err(Error::internal(format!(
            "vendor price {field} is {other:?}, not a number"
        ))),
    }
}

fn value_id(value: Option<&Value>, field: &str) -> Result<i64> {
    match value {
        Some(Value::Int(id)) if *id > 0 => Ok(*id),
        other => Err(Error::internal(format!(
            "vendor price {field} is {other:?}, not a record id"
        ))),
    }
}

/// Refuses the fields only this module or a later slice writes, by name.
fn refuse_line_fields(vals: &RawVals, on_write: bool) -> Result<()> {
    if vals.contains("request_line_id") {
        return Err(Error::validation(
            "Only the purchase request conversion action can assign the source request line.",
        ));
    }
    if let Some(field) = ORDER_COPIES.iter().find(|f| vals.contains(f)) {
        return Err(Error::validation(format!(
            "The field {field} of a purchase order line is a copy of the one of its order and \
             cannot be written on the line; change it on the order."
        )));
    }
    // the line form sends the last price with a price it proposes, never alone
    if on_write && vals.contains("technical_price_unit") && !vals.contains("price_unit") {
        return Err(Error::validation(
            "The field technical_price_unit of a purchase order line follows its price and cannot \
             be written; change the unit price instead.",
        ));
    }
    // a value or x2many commands: the bill links are a one2many
    if let Some(field) = COMPUTED
        .iter()
        .find(|f| vals.contains(f) || vals.commands(f).is_some())
    {
        return Err(Error::validation(format!(
            "The field {field} of a purchase order line is computed from the line and its order, \
             not written."
        )));
    }
    if let Some(field) = ORDER_OPERATION.iter().find(|f| vals.contains(f)) {
        return Err(Error::validation(format!(
            "The field {field} of a purchase order line is the one of its order, set by the order's \
             buttons, not written."
        )));
    }
    if let Some(field) = RECEIVED.iter().find(|f| vals.contains(f)) {
        return Err(Error::user(format!(
            "The received quantity of a purchase order line ({field}) is filled by receipts; \
             receiving goods is not available yet, so it cannot be written."
        )));
    }
    Ok(())
}

/// The heads of `ids`, read as the caller (who must read the orders of the lines it edits).
async fn order_heads(
    tx: &mut Transaction,
    env: &Env,
    ids: &BTreeSet<i64>,
) -> Result<BTreeMap<i64, OrderHead>> {
    let orders = env.records("purchase.order")?.browse(ids.iter().copied())?;
    // Serialize line edits with Confirm and Cancel. A draft edit racing confirmation must
    // either finish first or recalculate the now-confirmed order's budget exposure.
    orders.check_access(tx, erp_sdk::Operation::Read).await?;
    orders.lock_for_update(tx, true).await?;
    let fields = [
        "name",
        "state",
        "locked",
        "company_id",
        "currency_id",
        "partner_id",
        "requisition_id",
        "date_order",
    ];
    tx.invalidate_records(&orders, Some(&fields)).await?;
    let mut columns = BTreeMap::new();
    for field in fields {
        columns.insert(field, orders.cells(tx, field).await?);
    }
    let mut heads = BTreeMap::new();
    for (i, id) in orders.ids().into_iter().enumerate() {
        let cell = |field: &str| -> Result<&Cell> {
            columns
                .get(field)
                .and_then(|c| c.get(i))
                .ok_or_else(|| Error::invariant(format!("order column {field} is short")))
        };
        let text = |field: &str| -> Result<String> {
            match cell(field)? {
                Cell::Str(s) => Ok(s.to_string()),
                other => Err(Error::invariant(format!("order {id} {field} is {other:?}"))),
            }
        };
        let required = |field: &str| -> Result<i64> {
            id_of(Some(cell(field)?), field)?
                .ok_or_else(|| Error::invariant(format!("order {id} has no {field}")))
        };
        heads.insert(
            id,
            OrderHead {
                name: text("name")?,
                state: text("state")?,
                locked: matches!(cell("locked")?, Cell::Bool(true)),
                company: required("company_id")?,
                currency: required("currency_id")?,
                partner: required("partner_id")?,
                agreement: id_of(Some(cell("requisition_id")?), "requisition_id")?,
                date_order: match cell("date_order")? {
                    Cell::DateTime(at) => *at,
                    other => return Err(Error::invariant(format!("order {id} date {other:?}"))),
                },
            },
        );
    }
    Ok(heads)
}

/// Refuses line changes on cancelled or locked orders, and with `confirmed` on purchase orders
/// too, naming the orders (V5, V3).
fn refuse_closed(
    heads: &BTreeMap<i64, OrderHead>,
    ids: &BTreeSet<i64>,
    what: &str,
    confirmed: bool,
) -> Result<()> {
    let closed: Vec<String> = ids
        .iter()
        .filter_map(|id| heads.get(id))
        .filter(|h| h.state == "cancel" || h.locked || (confirmed && h.state == "purchase"))
        .map(|h| {
            let lock = if h.locked { ", locked" } else { "" };
            format!("{} ({}{lock})", h.name, h.state)
        })
        .collect();
    if closed.is_empty() {
        return Ok(());
    }
    Err(Error::user(format!(
        "You cannot {what} these purchase orders: {}.",
        closed.join(", ")
    )))
}

/// The order of each line.
async fn line_orders(tx: &mut Transaction, lines: &Records) -> Result<BTreeMap<i64, i64>> {
    let cells = lines.cells(tx, "order_id").await?;
    let mut orders = BTreeMap::new();
    for (id, cell) in lines.ids().into_iter().zip(cells.iter()) {
        let order = id_of(Some(cell), "order_id")?
            .ok_or_else(|| Error::invariant(format!("purchase order line {id} has no order")))?;
        orders.insert(id, order);
    }
    Ok(orders)
}

/// Whether `vals` give a price of the caller. The line form sends the price it proposes, or its
/// untouched default, with the same technical price; a price without one is an import's or a copy's.
pub(crate) fn price_given(vals: &RawVals) -> Result<bool> {
    Ok(
        match (vals.get("price_unit"), vals.get("technical_price_unit")) {
            (None, _) => false,
            (Some(price), Some(last)) => {
                amount(price, "price_unit")? != amount(last, "technical_price_unit")?
            }
            (Some(_), None) => true,
        },
    )
}

/// Whether the unit price of `line` differs from the price it was last given: set by a person,
/// or agreed in a purchase agreement or request.
async fn hand_priced(tx: &mut Transaction, line: &Records) -> Result<bool> {
    let price = amount(&line.cell(tx, "price_unit").await?, "price_unit")?;
    let last = line.cell(tx, "technical_price_unit").await?;
    Ok(price != amount(&last, "technical_price_unit")?)
}

/// Whether `price` is both the price of `line` and the one it was last given.
async fn priced_at(tx: &mut Transaction, line: &Records, price: Decimal) -> Result<bool> {
    let unit = amount(&line.cell(tx, "price_unit").await?, "price_unit")?;
    Ok(unit == price && !hand_priced(tx, line).await?)
}

/// The price of `line` with the last price, discount and vendor price row that belong to it.
async fn price_cells(tx: &mut Transaction, line: &Records) -> Result<RawVals> {
    let mut vals = RawVals::new();
    for field in [
        "price_unit",
        "technical_price_unit",
        "discount",
        "selected_seller_id",
    ] {
        vals.insert(field.into(), line.cell(tx, field).await?);
    }
    Ok(vals)
}

/// Whether the saved `line` was priced from a vendor price other than `row`.
async fn other_row(tx: &mut Transaction, line: &Records, row: Option<i64>) -> Result<bool> {
    let former = line.cell(tx, "selected_seller_id").await?;
    let former = id_of(Some(&former), "selected_seller_id")?;
    Ok(former.is_some() && former != row)
}

/// Whether the saved line `id`, priced by hand in `currency`, still has the price of its purchase
/// agreement or approved request. The previous agreement may already have been replaced
/// on the order. Check it in the currency and unit that supplied the line's price.
async fn agreed_in(
    tx: &mut Transaction,
    id: i64,
    currency: i64,
    agreement: Option<i64>,
) -> Result<bool> {
    tx.flush().await?;
    let rows = tx
        .query(
            "SELECT 1 FROM purchase_order_line l
             JOIN purchase_order o ON o.id=l.order_id
             JOIN res_company c ON c.id=o.company_id
             LEFT JOIN purchase_request_line r ON r.id=l.request_line_id
             LEFT JOIN purchase_requisition_line a
               ON a.requisition_id=$3::int8 AND a.product_id=l.product_id
             WHERE l.id=$1::int8 AND l.price_unit>0 AND l.technical_price_unit=0
               AND ((r.price_unit>0 AND (l.price_unit=r.price_unit OR r.uom_id<>l.uom_id OR c.currency_id<>$2::int8))
                 OR (a.price_unit>0 AND (l.price_unit=a.price_unit OR a.product_uom_id<>l.uom_id OR a.currency_id<>$2::int8)))
             LIMIT 1",
            &[&id, &currency, &agreement],
        )
        .await?;
    Ok(!rows.is_empty())
}

/// Whether a person set the arrival date of a saved `line`: it is not the one that the `former`
/// vendor and deadline of its order propose.
async fn hand_dated(
    tx: &mut Transaction,
    line: &Records,
    head: &OnchangeHead,
    former: Option<(i64, i64, DateTime)>,
    lead_days: i64,
) -> Result<bool> {
    let mut saved = line.origin();
    let Some((partner, _, date_order)) = former.filter(|_| !saved.is_empty()) else {
        return Ok(false);
    };
    // a date changed in the form is the user's unless it is the proposal for what the form holds
    if line.cell(tx, "date_planned").await? != saved.cell(tx, "date_planned").await? {
        saved = line.clone();
    }
    let (Cell::DateTime(planned), Some(product), Some(unit)) = (
        saved.cell(tx, "date_planned").await?,
        id_of(Some(&saved.cell(tx, "product_id").await?), "product_id")?,
        id_of(Some(&saved.cell(tx, "uom_id").await?), "uom_id")?,
    ) else {
        return Ok(false);
    };
    let quantity = amount(&saved.cell(tx, "product_qty").await?, "product_qty")?;
    let head = OnchangeHead {
        date_order,
        ..*head
    };
    let delay = match seller_for(tx, line.env(), &head, partner, product, quantity, unit).await? {
        Some(info) => lead_time(&info)?,
        None => 0,
    };
    Ok(planned != planned_at(date_order, delay.saturating_add(lead_days))?)
}

/// The days a vendor price row takes to deliver: a required column, never guessed.
fn lead_time(info: &SellerInfo) -> Result<i64> {
    match info.values().get("delay") {
        Some(Value::Int(days)) => Ok(*days),
        _ => Err(Error::invariant(format!(
            "vendor price {} has no lead time",
            value_id(info.values().get("supplierinfo"), "supplierinfo")?
        ))),
    }
}

/// The vendor price of `product` for the order's vendor, quantity and unit at the deadline's
/// date, through the product seller service under the order's company.
async fn seller_for(
    tx: &mut Transaction,
    env: &Env,
    head: &OnchangeHead,
    partner: i64,
    product: i64,
    quantity: Decimal,
    unit: i64,
) -> Result<Option<SellerInfo>> {
    // the UTC day of the deadline, whoever asks: a stored price never depends on the reader
    let date = head.date_order.date();
    let query = SellerQuery::default()
        .with_partner(partner)?
        .with_quantity(Some(quantity.abs()))
        .with_date(date)
        .with_unit(unit)?
        .with_force_uom(true);
    env.with_company(head.company)?
        .records("product.product")?
        .browse([product])?
        .call(tx, "_select_seller_exact", (query,))
        .await
}

/// A positive agreed price is net, in the agreement's unit and currency. An older
/// agreement may still list a product twice, in which case no single price is safe.
async fn agreement_price(
    tx: &mut Transaction,
    env: &Env,
    agreement: i64,
    product: i64,
) -> Result<Option<(Decimal, i64, i64)>> {
    let line = env
        .records("purchase.requisition.line")?
        .search(
            tx,
            &Domain::and([
                Domain::field("requisition_id")?.eq(agreement),
                Domain::field("product_id")?.eq(product),
            ]),
        )
        .await?;
    if line.is_empty() {
        return Ok(None);
    }
    if line.len() > 1 {
        return Err(crate::requisition::duplicate_product(product));
    }
    let price = amount(&line.cell(tx, "price_unit").await?, "price_unit")?;
    if price <= Decimal::ZERO {
        return Ok(None);
    }
    let unit = match line.cell(tx, "product_uom_id").await? {
        Cell::Id(id) => id,
        _ => line
            .related(tx, "product_id")
            .await?
            .related(tx, "uom_id")
            .await?
            .int()?,
    };
    let currency = line
        .related(tx, "requisition_id")
        .await?
        .related(tx, "currency_id")
        .await?
        .int()?;
    Ok(Some((price, unit, currency)))
}

/// The price, discount, vendor price row and lead time of a line of `product` in `unit`: the
/// vendor price when one applies, else the product cost; converted to `unit` and the order's
/// currency at the deadline's date.
async fn price_of(
    tx: &mut Transaction,
    env: &Env,
    head: &OnchangeHead,
    product: i64,
    quantity: Decimal,
    unit: i64,
) -> Result<(Decimal, Decimal, Option<i64>, i64)> {
    let company_env = env.with_company(head.company)?;
    let target = load_unit(&company_env, tx, unit).await?;
    let matched_seller = match head.partner {
        Some(partner) => seller_for(tx, env, head, partner, product, quantity, unit).await?,
        None => None,
    };
    if let Some(agreement) = head.agreement
        && let Some((price, from_unit, currency)) =
            agreement_price(tx, &company_env, agreement, product).await?
    {
        let source = load_unit(&company_env, tx, from_unit).await?;
        let exact = price_exact(&source, &target, price)?;
        let price = in_order_currency(tx, env, head, exact, currency).await?;
        let delay = matched_seller
            .as_ref()
            .map(lead_time)
            .transpose()?
            .unwrap_or(0);
        return Ok((price, Decimal::ZERO, None, delay));
    }
    let (price, from_unit, currency, discount, row, delay) = match matched_seller {
        Some(info) => {
            let v = info.values();
            (
                value_amount(v.get("price"), "price")?,
                value_id(v.get("uom_id"), "uom_id")?,
                value_id(v.get("currency_id"), "currency_id")?,
                value_amount(v.get("discount"), "discount")?,
                Some(value_id(v.get("supplierinfo"), "supplierinfo")?),
                lead_time(&info)?,
            )
        }
        None => {
            let record = company_env.records("product.product")?.browse([product])?;
            // the cost hook, so a valuation addon supplies it per product
            let costs: Vec<Decimal> = record.call(tx, "_get_standard_price", ()).await?;
            let [cost] = costs.as_slice() else {
                return Err(Error::programming(
                    "_get_standard_price must return one value per product.",
                ));
            };
            let cost = *cost;
            let from_unit = id_of(Some(&record.cell(tx, "uom_id").await?), "uom_id")?
                .ok_or_else(|| Error::invariant(format!("product {product} has no unit")))?;
            // the reference's cost currency is the product company's or the active company's
            // currency, never empty;
            // it is read under the order's company, so an empty one is a broken product
            let currency = id_of(
                Some(&record.cell(tx, "cost_currency_id").await?),
                "cost_currency_id",
            )?
            .ok_or_else(|| Error::invariant(format!("product {product} has no cost currency")))?;
            // no vendor price: no lead time, the line is expected at the deadline
            // (an empty seller info)
            (cost, from_unit, currency, Decimal::ZERO, None, 0)
        }
    };
    let source = load_unit(&company_env, tx, from_unit).await?;
    let exact = price_exact(&source, &target, price)?;
    let price = in_order_currency(tx, env, head, exact, currency).await?;
    Ok((price, discount, row, delay))
}

/// `price` in `currency` as a price of the order: converted at the deadline's date and rounded once
/// to the digits of Product Price. A rounded unit price would multiply its error by the rate and
/// the quantity.
async fn in_order_currency(
    tx: &mut Transaction,
    env: &Env,
    head: &OnchangeHead,
    mut price: ExactRatio,
    currency: i64,
) -> Result<Decimal> {
    let company_env = env.with_company(head.company)?;
    if currency != head.currency {
        let rec = |id: i64| {
            RecId::from_real(id).ok_or_else(|| Error::invariant(format!("record id {id}")))
        };
        let rate = convert_with(
            &company_env,
            tx,
            Decimal::ONE,
            rec(currency)?,
            rec(head.currency)?,
            rec(head.company)?,
            head.date_order.date(),
            RateDateRule::StrictlyBefore,
            CURRENCY_ROUNDING_MODE,
        )
        .await?;
        price = price.checked_mul(rate.exact())?;
    }
    let digits =
        erp_addon_base::decimal_precision::precision_get(&company_env, tx, "Product Price").await?;
    Ok(price.quantize(&Increment::from_places(digits)?, CURRENCY_ROUNDING_MODE)?)
}

/// Unit, description, taxes, price, discount, vendor price row and planned date of a new line,
/// each only when not given.
async fn fill_line(
    tx: &mut Transaction,
    env: &Env,
    head: &OrderHead,
    vals: &mut RawVals,
) -> Result<()> {
    let Some(product) = id_of(vals.get("product_id"), "product_id")? else {
        if !vals.contains("date_planned") {
            vals.insert("date_planned".into(), Cell::DateTime(head.date_order));
        }
        return Ok(());
    };
    let company_env = env.with_company(head.company)?;
    let record = company_env.records("product.product")?.browse([product])?;
    let unit = match id_of(vals.get("uom_id"), "uom_id")? {
        Some(unit) => unit,
        None => {
            let unit = id_of(Some(&record.cell(tx, "uom_id").await?), "uom_id")?
                .ok_or_else(|| Error::invariant(format!("product {product} has no unit")))?;
            vals.insert("uom_id".into(), Cell::Id(unit));
            unit
        }
    };
    if !vals.contains("name")
        && let Some(text) = description(tx, &record).await?
    {
        vals.insert("name".into(), Cell::Str(text));
    }
    if vals.commands("tax_ids").is_none() && !vals.contains("tax_ids") {
        let taxes =
            erp_addon_account::fpos::product_taxes(tx, &record, false, Some(head.partner)).await?;
        vals.insert_commands("tax_ids".into(), vec![Command::Set(taxes)]);
    }
    let priced = price_given(vals)?;
    // the vendor's discount and row belong to the vendor's price, not to a price given without them
    let net = priced && !vals.contains("discount");
    if net {
        vals.insert("discount".into(), Cell::Decimal(Decimal::ZERO));
    }
    if !priced || !vals.contains("date_planned") {
        let quantity = match vals.get("product_qty") {
            Some(cell) => amount(cell, "product_qty")?,
            None => Decimal::ONE,
        };
        let (price, discount, row, delay) =
            price_of(tx, env, &head.pricing(), product, quantity, unit).await?;
        if !priced {
            // the form sends discount 0 with a price it did not fill yet; next to this price it is
            // the discount the user saw
            let shown = match vals.get("price_unit") {
                Some(given) => amount(given, "price_unit")? == price,
                None => false,
            };
            let discounted = match vals.get("discount") {
                Some(given) => shown || amount(given, "discount")? != Decimal::ZERO,
                None => false,
            };
            if !discounted {
                vals.insert("discount".into(), Cell::Decimal(discount));
            }
            vals.insert("price_unit".into(), Cell::Decimal(price));
            vals.insert("technical_price_unit".into(), Cell::Decimal(price));
        }
        if !vals.contains("date_planned") {
            let lead_days = crate::settings::days_to_purchase(tx, head.company).await?;
            let total_delay = delay.saturating_add(i64::from(lead_days));
            vals.insert(
                "date_planned".into(),
                Cell::DateTime(planned_at(head.date_order, total_delay)?),
            );
        }
        if !net {
            vals.insert(
                "selected_seller_id".into(),
                row.map_or(Cell::Null, Cell::Id),
            );
        }
    }
    if !vals.contains("technical_price_unit") {
        // a given price counts as the last price the line was given, so the quantity can reprice it
        let price = vals.get("price_unit").cloned().unwrap_or(Cell::Null);
        vals.insert("technical_price_unit".into(), price);
    }
    Ok(())
}

/// The product's purchase description, if it has one; the product itself is shown next to it
/// (attribute values without variants come with the order
/// lines slice).
async fn description(tx: &mut Transaction, product: &Records) -> Result<Option<Arc<str>>> {
    Ok(match product.cell(tx, "description_purchase").await? {
        Cell::Str(text) if !text.trim().is_empty() => Some(text),
        _ => None,
    })
}

/// Prices `line`, saved or still in a form, again from its product, quantity and unit after
/// `change` of its order; `given` is what the same write sets on it. The discount follows the
/// vendor price row whenever the price does. A price set by hand stays, and so does any price when
/// neither a vendor price nor a cost proposes one.
async fn reprice_line(
    tx: &mut Transaction,
    line: &Records,
    head: &OnchangeHead,
    change: HeadChange,
    given: Given,
) -> Result<()> {
    let mut by_hand = hand_priced(tx, line).await?;
    if by_hand
        && change.former_agreement.is_some()
        && change.former_agreement != head.agreement
        && let Some((_, currency, _)) = change.former
        && let [id] = line.origin().ids()[..]
        && line.cell(tx, "price_unit").await? == line.origin().cell(tx, "price_unit").await?
        && agreed_in(tx, id, currency, change.former_agreement).await?
    {
        by_hand = false;
    }
    let former_currency = change
        .former
        .map(|(_, currency, _)| currency)
        .filter(|currency| *currency != head.currency);
    if by_hand && !change.vendor && !change.deadline && former_currency.is_none() {
        return Ok(());
    }
    let (Some(product), Some(unit)) = (
        id_of(Some(&line.cell(tx, "product_id").await?), "product_id")?,
        id_of(Some(&line.cell(tx, "uom_id").await?), "uom_id")?,
    ) else {
        return Ok(());
    };
    let env = line.env().clone();
    let quantity = amount(&line.cell(tx, "product_qty").await?, "product_qty")?;
    let (price, discount, row, delay) = price_of(tx, &env, head, product, quantity, unit).await?;
    let proposed = row.is_some() || !price.is_zero();
    let mut vals = RawVals::new();
    if proposed && !by_hand && !given.price {
        if !given.discount {
            vals.insert("discount".into(), Cell::Decimal(discount));
        }
        vals.insert("price_unit".into(), Cell::Decimal(price));
        vals.insert("technical_price_unit".into(), Cell::Decimal(price));
        vals.insert(
            "selected_seller_id".into(),
            row.map_or(Cell::Null, Cell::Id),
        );
    } else {
        let saved = line.origin();
        let kept = line.cell(tx, "price_unit").await?;
        let typed =
            given.price || !saved.is_empty() && kept != saved.cell(tx, "price_unit").await?;
        // the row and discount of the former vendor price do not belong to a price set by hand
        if change.vendor || typed && other_row(tx, &saved, row).await? {
            vals.insert("selected_seller_id".into(), Cell::Null);
            vals.insert("discount".into(), Cell::Decimal(Decimal::ZERO));
        }
        if proposed && !by_hand {
            vals.insert("technical_price_unit".into(), Cell::Decimal(price));
        }
        // a price agreed or approved is an amount in a known currency
        if let Some(currency) = former_currency
            && by_hand
            && !typed
            && let [id] = saved.ids()[..]
            && agreed_in(tx, id, currency, change.former_agreement).await?
        {
            let agreed = ExactRatio::from_decimal(amount(&kept, "price_unit")?)?;
            let converted = in_order_currency(tx, &env, head, agreed, currency).await?;
            vals.insert("price_unit".into(), Cell::Decimal(converted));
        }
    }
    if change.vendor || change.deadline {
        let lead_days = i64::from(crate::settings::days_to_purchase(tx, head.company).await?);
        if !hand_dated(tx, line, head, change.former, lead_days).await? {
            let days = delay.saturating_add(lead_days);
            vals.insert(
                "date_planned".into(),
                Cell::DateTime(planned_at(head.date_order, days)?),
            );
        }
    }
    if change.vendor {
        let record = env
            .with_company(head.company)?
            .records("product.product")?
            .browse([product])?;
        let current = ids_of(&line.cell(tx, "tax_ids").await?);
        if proposed_taxes(tx, &record, head.company, current).await? {
            let taxes =
                erp_addon_account::fpos::product_taxes(tx, &record, false, head.partner).await?;
            vals.insert_commands("tax_ids".into(), vec![Command::Set(taxes)]);
        }
    }
    line.write_base(tx, vals).await
}

/// Whether `taxes` are a proposal for some vendor: the product's own vendor taxes, or those as a
/// fiscal position of `company` maps them. Any other set was chosen by hand.
async fn proposed_taxes(
    tx: &mut Transaction,
    product: &Records,
    company: i64,
    taxes: Vec<i64>,
) -> Result<bool> {
    let taxes: BTreeSet<i64> = taxes.into_iter().collect();
    let own: Vec<i64> = erp_addon_account::fpos::product_taxes(tx, product, false, None)
        .await?
        .into_iter()
        .map(|tax| tax.get())
        .collect();
    if own.iter().copied().collect::<BTreeSet<_>>() == taxes {
        return Ok(true);
    }
    let positions = product
        .env()
        .records("account.fiscal.position")?
        .search(
            tx,
            &Domain::condition("company_id", Operator::ParentOf, company)?,
        )
        .await?;
    for position in positions.iter() {
        let mapped: Vec<i64> = position.call(tx, "map_tax", (own.clone(),)).await?;
        if mapped.into_iter().collect::<BTreeSet<_>>() == taxes {
            return Ok(true);
        }
    }
    Ok(false)
}

/// The taxes of `ids` as the tax computation takes them. A group of taxes and a tax with
/// a negative factor (reverse charge) are not supported yet and refused as on invoices; other unsupported kinds are refused by the computation.
async fn load_taxes(
    tx: &mut Transaction,
    env: &Env,
    ids: &BTreeSet<i64>,
) -> Result<BTreeMap<i64, TaxDef>> {
    if ids.is_empty() {
        return Ok(BTreeMap::new());
    }
    let taxes = env.records("account.tax")?.browse(ids.iter().copied())?;
    let mut columns = BTreeMap::new();
    for field in [
        "name",
        "amount_type",
        "amount",
        "sequence",
        "price_include",
        "include_base_amount",
        "is_base_affected",
        "has_negative_factor",
    ] {
        columns.insert(field, taxes.cells(tx, field).await?);
    }
    let mut defs = BTreeMap::new();
    for (i, id) in taxes.ids().into_iter().enumerate() {
        let cell = |field: &str| -> Result<Cell> {
            columns
                .get(field)
                .and_then(|c| c.get(i))
                .cloned()
                .ok_or_else(|| Error::invariant(format!("tax column {field} is short")))
        };
        let flag = |field: &str| -> Result<bool> { Ok(matches!(cell(field)?, Cell::Bool(true))) };
        let name = || -> Result<String> {
            Ok(match cell("name")? {
                Cell::Str(name) => name.to_string(),
                _ => format!("#{id}"),
            })
        };
        let kind = match cell("amount_type")? {
            Cell::Str(kind) if kind.as_ref() == "group" => {
                return Err(Error::user(format!(
                    "Tax {} is a group of taxes: purchase lines do not support groups of \
                     taxes yet; use their child taxes on the line.",
                    name()?
                )));
            }
            Cell::Str(kind) => AmountType::parse(&kind)?,
            other => return Err(Error::invariant(format!("tax {id} amount type {other:?}"))),
        };
        if flag("has_negative_factor")? {
            return Err(Error::user(format!(
                "Tax {} has a negative distribution (reverse charge), which purchase lines do \
                 not support yet.",
                name()?
            )));
        }
        defs.insert(
            id,
            TaxDef {
                id,
                sequence: match cell("sequence")? {
                    Cell::Int(seq) => seq,
                    _ => {
                        return Err(Error::validation(format!(
                            "Tax {} has no sequence; give it one.",
                            match cell("name")? {
                                Cell::Str(name) => name.to_string(),
                                _ => format!("#{id}"),
                            }
                        )));
                    }
                },
                kind: TaxKind::Simple(kind),
                amount: amount(&cell("amount")?, "amount")?,
                price_include: flag("price_include")?,
                include_base_amount: flag("include_base_amount")?,
                is_base_affected: flag("is_base_affected")?,
            },
        );
    }
    Ok(defs)
}

/// Writes subtotal, tax, total and the quantity in the product unit of `lines`, then the totals
/// of their orders.
async fn sync_lines(tx: &mut Transaction, env: &Env, lines: &Records) -> Result<()> {
    if lines.is_empty() {
        return Ok(());
    }
    let sudo = env.sudo(true);
    let lines = sudo.records("purchase.order.line")?.browse(lines.ids())?;
    let mut columns = BTreeMap::new();
    for field in [
        "order_id",
        "product_id",
        "product_qty",
        "uom_id",
        "price_unit",
        "discount",
        "tax_ids",
        "currency_id",
    ] {
        columns.insert(field, lines.cells(tx, field).await?);
    }
    let get = |field: &str, i: usize| -> Cell {
        columns
            .get(field)
            .and_then(|c| c.get(i))
            .cloned()
            .unwrap_or(Cell::Null)
    };
    let ids = lines.ids();
    let mut tax_ids = BTreeSet::new();
    let mut currencies = BTreeSet::new();
    let mut orders = BTreeSet::new();
    for i in 0..ids.len() {
        if let Cell::Ids(taxes) = get("tax_ids", i) {
            tax_ids.extend(taxes.iter().filter_map(|t| t.as_real().map(|t| t.get())));
        }
        if let Some(currency) = id_of(Some(&get("currency_id", i)), "currency_id")? {
            currencies.insert(currency);
        }
        if let Some(order) = id_of(Some(&get("order_id", i)), "order_id")? {
            orders.insert(order);
        }
    }
    let defs = load_taxes(tx, &sudo, &tax_ids).await?;
    let inventory_taxes = erp_addon_account::tax::inventory_taxes(&sudo, tx, &tax_ids).await?;
    let currency_ids: Vec<RecId> = currencies
        .iter()
        .filter_map(|c| RecId::from_real(*c))
        .collect();
    let table = RoundingTable::load(&sudo, tx, &currency_ids).await?;
    let digits =
        erp_addon_base::decimal_precision::precision_get(&sudo, tx, "Product Unit").await?;
    let qty_precision = Increment::from_places(digits)?;
    for (i, id) in ids.iter().enumerate() {
        let currency = id_of(Some(&get("currency_id", i)), "currency_id")?
            .and_then(RecId::from_real)
            .ok_or_else(|| Error::invariant(format!("purchase order line {id} has no currency")))?;
        let taxes: Vec<TaxDef> = match get("tax_ids", i) {
            Cell::Ids(taxes) => taxes
                .iter()
                .filter_map(|t| t.as_real())
                .map(|t| {
                    defs.get(&t.get()).cloned().ok_or_else(|| {
                        Error::invariant(format!(
                            "tax {} of purchase order line {id} was not loaded",
                            t.get()
                        ))
                    })
                })
                .collect::<Result<_>>()?,
            _ => Vec::new(),
        };
        let quantity = amount(&get("product_qty", i), "product_qty")?;
        let result = compute::compute(&BaseLine {
            price_unit: amount(&get("price_unit", i), "price_unit")?,
            quantity,
            discount: amount(&get("discount", i), "discount")?,
            taxes: &taxes,
            increment: table.get(currency)?.increment(),
        })?;
        let tax = result
            .total_included
            .checked_sub(result.total_excluded)
            .ok_or_else(out_of_range)?;
        let inventory_tax = result
            .taxes
            .iter()
            .filter(|part| inventory_taxes.contains(&part.tax_id))
            .try_fold(Decimal::ZERO, |sum, part| {
                sum.checked_add(part.amount).ok_or_else(out_of_range)
            })?;
        let in_product_unit = product_quantity(
            tx,
            &sudo,
            &get("product_id", i),
            &get("uom_id", i),
            quantity,
            &qty_precision,
        )
        .await?;
        sudo.records("purchase.order.line")?
            .browse([*id])?
            .write_base(
                tx,
                RawVals::new()
                    .set_cell("price_subtotal", Cell::Decimal(result.total_excluded))
                    .set_cell("price_tax", Cell::Decimal(tax))
                    .set_cell("price_inventory_tax", Cell::Decimal(inventory_tax))
                    .set_cell("price_total", Cell::Decimal(result.total_included))
                    .set_cell("product_uom_qty", Cell::Decimal(in_product_unit)),
            )
            .await?;
    }
    sync_orders(tx, env, &orders).await
}

/// `quantity` in `unit` expressed in the product's unit, rounded up at Product Unit precision.
async fn product_quantity(
    tx: &mut Transaction,
    env: &Env,
    product: &Cell,
    unit: &Cell,
    quantity: Decimal,
    precision: &Increment,
) -> Result<Decimal> {
    let (Some(product), Some(unit)) = (
        id_of(Some(product), "product_id")?,
        id_of(Some(unit), "uom_id")?,
    ) else {
        return Ok(quantity);
    };
    let main = id_of(
        Some(
            &env.records("product.product")?
                .browse([product])?
                .cell(tx, "uom_id")
                .await?,
        ),
        "uom_id",
    )?
    .unwrap_or(unit);
    if main == unit {
        return Ok(quantity);
    }
    let source = load_unit(env, tx, unit).await?;
    let target = load_unit(env, tx, main).await?;
    Ok(quantity_rounded(
        &source,
        &target,
        quantity,
        precision,
        RoundingMode::AwayFromZero,
    )?)
}

fn out_of_range() -> Error {
    Error::validation("An amount of the purchase order is out of range.")
}

/// Writes the untaxed amount, taxes, total, total in the company currency and earliest planned
/// date of `orders` from their lines. Taxes are rounded
/// per line, the only rounding the tax computation has.
pub(crate) async fn sync_orders(
    tx: &mut Transaction,
    env: &Env,
    orders: &BTreeSet<i64>,
) -> Result<()> {
    if orders.is_empty() {
        return Ok(());
    }
    let sudo = env.sudo(true);
    let ids: Vec<i64> = orders.iter().copied().collect();
    let lines = sudo
        .records("purchase.order.line")?
        .search(
            tx,
            &Domain::condition("order_id", Operator::In, ids.clone())?,
        )
        .await?;
    let owners = lines.cells(tx, "order_id").await?;
    let subtotals = lines.cells(tx, "price_subtotal").await?;
    let taxes = lines.cells(tx, "price_tax").await?;
    let dates = lines.cells(tx, "date_planned").await?;
    let mut sums: BTreeMap<i64, (Decimal, Decimal, Option<DateTime>)> = ids
        .iter()
        .map(|id| (*id, (Decimal::ZERO, Decimal::ZERO, None)))
        .collect();
    for i in 0..owners.len() {
        let Some(order) = id_of(owners.get(i), "order_id")? else {
            continue;
        };
        let entry = sums
            .entry(order)
            .or_insert((Decimal::ZERO, Decimal::ZERO, None));
        entry.0 = entry
            .0
            .checked_add(amount(
                subtotals.get(i).unwrap_or(&Cell::Null),
                "price_subtotal",
            )?)
            .ok_or_else(out_of_range)?;
        entry.1 = entry
            .1
            .checked_add(amount(taxes.get(i).unwrap_or(&Cell::Null), "price_tax")?)
            .ok_or_else(out_of_range)?;
        if let Some(Cell::DateTime(at)) = dates.get(i) {
            entry.2 = Some(entry.2.map_or(*at, |seen: DateTime| seen.min(*at)));
        }
    }
    let records = sudo
        .records("purchase.order")?
        .browse(ids.iter().copied())?;
    let companies = records.cells(tx, "company_id").await?;
    let currencies = records.cells(tx, "currency_id").await?;
    let deadlines = records.cells(tx, "date_order").await?;
    for (i, id) in ids.iter().enumerate() {
        let (untaxed, tax, earliest) = sums[id];
        let total = untaxed.checked_add(tax).ok_or_else(out_of_range)?;
        let company = id_of(companies.get(i), "company_id")?.and_then(RecId::from_real);
        let currency = id_of(currencies.get(i), "currency_id")?.and_then(RecId::from_real);
        let (Some(company), Some(currency)) = (company, currency) else {
            return Err(Error::invariant(format!(
                "purchase order {id} has no company or currency"
            )));
        };
        let deadline = match deadlines.get(i) {
            Some(Cell::DateTime(at)) => Some(*at),
            _ => None,
        };
        let total_cc = in_company_currency(tx, &sudo, total, currency, company, deadline).await?;
        sudo.records("purchase.order")?
            .browse([*id])?
            .write_base(
                tx,
                RawVals::new()
                    .set_cell("amount_untaxed", Cell::Decimal(untaxed))
                    .set_cell("amount_tax", Cell::Decimal(tax))
                    .set_cell("amount_total", Cell::Decimal(total))
                    .set_cell("amount_total_cc", Cell::Decimal(total_cc))
                    .set_cell("date_planned", earliest.map_or(Cell::Null, Cell::DateTime)),
            )
            .await?;
    }
    Ok(())
}

/// `total` in `currency` expressed in the currency of `company` at the deadline's date (today
/// without one), with the rates of that company (BUG-132).
///
/// # Errors
///
/// Propagates currency access, calendar or conversion errors.
pub async fn in_company_currency(
    tx: &mut Transaction,
    env: &Env,
    total: Decimal,
    currency: RecId,
    company: RecId,
    deadline: Option<DateTime>,
) -> Result<Decimal> {
    let company_currency = id_of(
        Some(
            &env.records("res.company")?
                .browse([company.get()])?
                .cell(tx, "currency_id")
                .await?,
        ),
        "currency_id",
    )?
    .and_then(RecId::from_real)
    .ok_or_else(|| Error::invariant(format!("company {company:?} has no currency")))?;
    if company_currency == currency {
        return Ok(total);
    }
    // the UTC day of the deadline (or the company's business date without one), never the host clock
    let date = match deadline {
        Some(at) => at.date(),
        None => erp_addon_base::company_calendar::business_date(tx, company.get()).await?,
    };
    convert(env, tx, total, currency, company_currency, company, date).await
}

/// The lines of `orders` priced again in their (changed) currency, deadline or company.
pub(crate) async fn resync_orders(
    tx: &mut Transaction,
    env: &Env,
    orders: &BTreeSet<i64>,
) -> Result<()> {
    let ids: Vec<i64> = orders.iter().copied().collect();
    let lines = env
        .sudo(true)
        .records("purchase.order.line")?
        .search(tx, &Domain::condition("order_id", Operator::In, ids)?)
        .await?;
    if lines.is_empty() {
        return sync_orders(tx, env, orders).await;
    }
    sync_lines(tx, env, &lines).await
}

/// The orders of `orders` that have a line without a product, by number.
pub(crate) async fn orders_without_product(
    tx: &mut Transaction,
    env: &Env,
    orders: &[i64],
) -> Result<BTreeSet<i64>> {
    let lines = env
        .sudo(true)
        .records("purchase.order.line")?
        .search(
            tx,
            &Domain::and([
                Domain::condition("order_id", Operator::In, orders.to_vec())?,
                Domain::condition("product_id", Operator::Eq, false)?,
                Domain::condition("display_type", Operator::Eq, false)?,
            ]),
        )
        .await?;
    Ok(line_orders(tx, &lines).await?.into_values().collect())
}

/// Header fields read from an in-memory or persisted singleton `purchase.order` for live
/// `onchange` calculations.
struct OnchangeHead {
    company: i64,
    currency: i64,
    partner: Option<i64>,
    agreement: Option<i64>,
    date_order: DateTime,
}

async fn head_for_onchange(
    tx: &mut Transaction,
    env: &Env,
    order: &Records,
) -> Result<Option<OnchangeHead>> {
    let company = if order.is_empty() {
        env.company_id()?
    } else {
        match id_of(Some(&order.cell(tx, "company_id").await?), "company_id")? {
            Some(c) => Some(c),
            None => env.company_id()?,
        }
    };
    let Some(company) = company else {
        return Ok(None);
    };
    let partner = if order.is_empty() {
        None
    } else {
        id_of(Some(&order.cell(tx, "partner_id").await?), "partner_id")?
    };
    let agreement = if order.is_empty() {
        None
    } else {
        id_of(
            Some(&order.cell(tx, "requisition_id").await?),
            "requisition_id",
        )?
    };
    let date_order = if order.is_empty() {
        tx.now().unwrap_or_else(DateTime::now)
    } else {
        match order.cell(tx, "date_order").await? {
            Cell::DateTime(at) => at,
            _ => tx.now().unwrap_or_else(DateTime::now),
        }
    };
    let currency = if order.is_empty() {
        None
    } else {
        id_of(Some(&order.cell(tx, "currency_id").await?), "currency_id")?
    };
    let currency = match currency {
        Some(c) => Some(c),
        None => id_of(
            Some(
                &env.records("res.company")?
                    .browse([company])?
                    .cell(tx, "currency_id")
                    .await?,
            ),
            "currency_id",
        )?,
    };
    let Some(currency) = currency else {
        return Ok(None);
    };
    Ok(Some(OnchangeHead {
        company,
        currency,
        partner,
        agreement,
        date_order,
    }))
}

fn planned_at(date_order: DateTime, days: i64) -> Result<DateTime> {
    days.checked_mul(MICROS_PER_DAY)
        .and_then(|delta| date_order.micros().checked_add(delta))
        .map(DateTime::from_micros)
        .ok_or_else(|| Error::validation(format!("A lead time of {days} days is out of range.")))
}

async fn preview_line_amounts(
    tx: &mut Transaction,
    line: &Records,
    head: &OnchangeHead,
) -> Result<(Decimal, Decimal, Decimal)> {
    let env = line.env().clone();
    let company_env = env.with_company(head.company)?;
    let currency = RecId::from_real(head.currency)
        .ok_or_else(|| Error::invariant(format!("record id {}", head.currency)))?;
    let tax_ids = ids_of(&line.cell(tx, "tax_ids").await?);
    let tax_set: BTreeSet<i64> = tax_ids.iter().copied().collect();
    let defs = load_taxes(tx, &company_env, &tax_set).await?;
    let table = RoundingTable::load(&company_env, tx, &[currency]).await?;
    let taxes: Vec<TaxDef> = tax_ids
        .iter()
        .map(|t| {
            defs.get(t)
                .cloned()
                .ok_or_else(|| Error::invariant(format!("tax {t} was not loaded")))
        })
        .collect::<Result<_>>()?;
    let quantity = amount(&line.cell(tx, "product_qty").await?, "product_qty")?;
    let result = compute::compute(&BaseLine {
        price_unit: amount(&line.cell(tx, "price_unit").await?, "price_unit")?,
        quantity,
        discount: amount(&line.cell(tx, "discount").await?, "discount")?,
        taxes: &taxes,
        increment: table.get(currency)?.increment(),
    })?;
    let tax = result
        .total_included
        .checked_sub(result.total_excluded)
        .ok_or_else(out_of_range)?;
    let digits =
        erp_addon_base::decimal_precision::precision_get(&company_env, tx, "Product Unit").await?;
    let qty_precision = Increment::from_places(digits)?;
    let product_cell = line.cell(tx, "product_id").await?;
    let uom_cell = line.cell(tx, "uom_id").await?;
    let in_product_unit = product_quantity(
        tx,
        &company_env,
        &product_cell,
        &uom_cell,
        quantity,
        &qty_precision,
    )
    .await?;
    line.write_base(
        tx,
        RawVals::new()
            .set_cell("price_subtotal", Cell::Decimal(result.total_excluded))
            .set_cell("price_tax", Cell::Decimal(tax))
            .set_cell("price_total", Cell::Decimal(result.total_included))
            .set_cell("product_uom_qty", Cell::Decimal(in_product_unit)),
    )
    .await?;
    Ok((result.total_excluded, tax, result.total_included))
}

async fn onchange_line_product(tx: &mut Transaction, line: &Records) -> Result<OnchangeResult> {
    let order = line.related(tx, "order_id").await?;
    let Some(head) = head_for_onchange(tx, line.env(), &order).await? else {
        return Ok(OnchangeResult::none());
    };
    let Some(product) = id_of(Some(&line.cell(tx, "product_id").await?), "product_id")? else {
        let mut clear = RawVals::new()
            .set_cell("price_unit", Cell::Decimal(Decimal::ZERO))
            .set_cell("technical_price_unit", Cell::Decimal(Decimal::ZERO))
            .set_cell("discount", Cell::Decimal(Decimal::ZERO))
            .set_cell("selected_seller_id", Cell::Null);
        clear.insert_commands("tax_ids".into(), vec![Command::Set(Vec::new())]);
        line.write_base(tx, clear).await?;
        preview_line_amounts(tx, line, &head).await?;
        return Ok(OnchangeResult::none());
    };
    let company_env = line.env().with_company(head.company)?;
    let record = company_env.records("product.product")?.browse([product])?;
    let unit = id_of(Some(&record.cell(tx, "uom_id").await?), "uom_id")?
        .ok_or_else(|| Error::invariant(format!("product {product} has no unit")))?;
    let mut assign = RawVals::new().set_cell("uom_id", Cell::Id(unit));
    if let Some(text) = description(tx, &record).await? {
        assign.insert("name".into(), Cell::Str(text));
    } else if let Cell::Str(text) = record.cell(tx, "display_name").await? {
        assign.insert("name".into(), Cell::Str(text));
    }
    let taxes = erp_addon_account::fpos::product_taxes(tx, &record, false, head.partner).await?;
    assign.insert_commands("tax_ids".into(), vec![Command::Set(taxes)]);
    let quantity = amount(&line.cell(tx, "product_qty").await?, "product_qty")?;
    let (price, discount, row, delay) =
        price_of(tx, line.env(), &head, product, quantity, unit).await?;
    let lead_days = crate::settings::days_to_purchase(tx, head.company).await?;
    let total_delay = delay.saturating_add(i64::from(lead_days));
    assign.insert("price_unit".into(), Cell::Decimal(price));
    assign.insert("technical_price_unit".into(), Cell::Decimal(price));
    assign.insert("discount".into(), Cell::Decimal(discount));
    assign.insert(
        "date_planned".into(),
        Cell::DateTime(planned_at(head.date_order, total_delay)?),
    );
    assign.insert(
        "selected_seller_id".into(),
        row.map_or(Cell::Null, Cell::Id),
    );
    line.write_base(tx, assign).await?;
    if keeps_agreed_price(tx, line).await? {
        let agreed = price_cells(tx, &line.origin()).await?;
        line.write_base(tx, agreed).await?;
    }
    preview_line_amounts(tx, line, &head).await?;
    Ok(OnchangeResult::none())
}

/// Whether a line in a form keeps the agreed price, as the save does: its order is past
/// negotiation, and the line has its saved product and unit.
async fn keeps_agreed_price(tx: &mut Transaction, line: &Records) -> Result<bool> {
    let saved = line.origin();
    if saved.is_empty()
        || matches!(saved.cell(tx, "state").await?, Cell::Str(state) if negotiable(&state))
    {
        return Ok(false);
    }
    for field in ["product_id", "uom_id"] {
        if id_of(Some(&line.cell(tx, field).await?), field)?
            != id_of(Some(&saved.cell(tx, field).await?), field)?
        {
            return Ok(false);
        }
    }
    Ok(true)
}

async fn onchange_line_qty_uom(tx: &mut Transaction, line: &Records) -> Result<OnchangeResult> {
    let order = line.related(tx, "order_id").await?;
    let Some(head) = head_for_onchange(tx, line.env(), &order).await? else {
        return Ok(OnchangeResult::none());
    };
    if !keeps_agreed_price(tx, line).await? {
        reprice_line(tx, line, &head, HeadChange::default(), Given::default()).await?;
    } else if !hand_priced(tx, line).await? {
        // back from another unit: the price proposed for it goes, a discount typed since stays
        let saved = line.origin();
        let price = amount(&line.cell(tx, "price_unit").await?, "price_unit")?;
        if !priced_at(tx, &saved, price).await? {
            let agreed = price_cells(tx, &saved).await?;
            line.write_base(tx, agreed).await?;
        }
    }
    preview_line_amounts(tx, line, &head).await?;
    Ok(OnchangeResult::none())
}

/// A price typed after a new vendor, currency or deadline is saved as one typed before it: with
/// the discount the saved line had, or none when that came with another vendor price.
async fn onchange_line_price(tx: &mut Transaction, line: &Records) -> Result<OnchangeResult> {
    let saved = line.origin();
    let order = line.related(tx, "order_id").await?;
    if !saved.is_empty()
        && hand_priced(tx, line).await?
        && let Some(head) = head_for_onchange(tx, line.env(), &order).await?
        && let former = saved.related(tx, "order_id").await?
        && let Some(former) = head_for_onchange(tx, line.env(), &former).await?
        && (former.partner, former.currency, former.date_order)
            != (head.partner, head.currency, head.date_order)
        && let Some(product) = id_of(Some(&line.cell(tx, "product_id").await?), "product_id")?
        && let Some(unit) = id_of(Some(&line.cell(tx, "uom_id").await?), "uom_id")?
    {
        let quantity = amount(&line.cell(tx, "product_qty").await?, "product_qty")?;
        let (_, listed, row, _) = price_of(tx, line.env(), &head, product, quantity, unit).await?;
        // another discount than the listed one was typed too
        if amount(&line.cell(tx, "discount").await?, "discount")? == listed {
            let net = former.partner != head.partner || other_row(tx, &saved, row).await?;
            let discount = if net {
                Cell::Decimal(Decimal::ZERO)
            } else {
                saved.cell(tx, "discount").await?
            };
            line.write_base(tx, RawVals::new().set_cell("discount", discount))
                .await?;
        }
    }
    onchange_line_amounts(tx, line).await
}

async fn onchange_line_amounts(tx: &mut Transaction, line: &Records) -> Result<OnchangeResult> {
    let order = line.related(tx, "order_id").await?;
    let Some(head) = head_for_onchange(tx, line.env(), &order).await? else {
        return Ok(OnchangeResult::none());
    };
    preview_line_amounts(tx, line, &head).await?;
    Ok(OnchangeResult::none())
}

/// Live `onchange` for `purchase.order`: recomputes in-memory line subtotals, header totals
/// (`amount_untaxed`, `amount_tax`, `amount_total`, `amount_total_cc`) and earliest
/// `date_planned` before Save.
pub(crate) async fn onchange_order_totals(
    tx: &mut Transaction,
    order: &Records,
) -> Result<OnchangeResult> {
    let Some(head) = head_for_onchange(tx, order.env(), order).await? else {
        return Ok(OnchangeResult::none());
    };
    let lines = order.related(tx, "order_line").await?;
    let mut untaxed = Decimal::ZERO;
    let mut tax_total = Decimal::ZERO;
    let mut earliest: Option<DateTime> = None;
    for line in lines.iter() {
        let (sub, tax, _) = preview_line_amounts(tx, &line, &head).await?;
        untaxed = untaxed.checked_add(sub).ok_or_else(out_of_range)?;
        tax_total = tax_total.checked_add(tax).ok_or_else(out_of_range)?;
        if let Cell::DateTime(at) = line.cell(tx, "date_planned").await? {
            earliest = Some(earliest.map_or(at, |seen| seen.min(at)));
        }
    }
    let total = untaxed.checked_add(tax_total).ok_or_else(out_of_range)?;
    let company = RecId::from_real(head.company)
        .ok_or_else(|| Error::invariant(format!("record id {}", head.company)))?;
    let currency = RecId::from_real(head.currency)
        .ok_or_else(|| Error::invariant(format!("record id {}", head.currency)))?;
    let total_cc = in_company_currency(
        tx,
        &order.env().with_company(head.company)?,
        total,
        currency,
        company,
        Some(head.date_order),
    )
    .await?;
    order
        .write_base(
            tx,
            RawVals::new()
                .set_cell("amount_untaxed", Cell::Decimal(untaxed))
                .set_cell("amount_tax", Cell::Decimal(tax_total))
                .set_cell("amount_total", Cell::Decimal(total))
                .set_cell("amount_total_cc", Cell::Decimal(total_cc))
                .set_cell("date_planned", earliest.map_or(Cell::Null, Cell::DateTime)),
        )
        .await?;
    Ok(OnchangeResult::none())
}

/// Live `onchange` when the vendor, currency or deadline of an order changes: prices its lines
/// again as the save does, then refreshes the order totals.
pub(crate) async fn onchange_order_pricing(
    tx: &mut Transaction,
    order: &Records,
    mut change: HeadChange,
) -> Result<OnchangeResult> {
    let Some(head) = head_for_onchange(tx, order.env(), order).await? else {
        return Ok(OnchangeResult::none());
    };
    let saved = order.origin();
    if !saved.is_empty()
        && let Some(former) = head_for_onchange(tx, order.env(), &saved).await?
        && let Some(partner) = former.partner
    {
        change.vendor |= head.partner != Some(partner);
        change.deadline |= head.date_order != former.date_order;
        change.former = Some((partner, former.currency, former.date_order));
        change.former_agreement = former.agreement;
    }
    let closed = matches!(
        order.cell(tx, "state").await?,
        Cell::Str(state) if matches!(state.as_ref(), "purchase" | "cancel")
    );
    if !closed {
        for line in order.related(tx, "order_line").await?.iter() {
            reprice_line(tx, &line, &head, change, Given::default()).await?;
        }
    }
    onchange_order_totals(tx, order).await
}
