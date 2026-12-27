// SPDX-License-Identifier: MIT OR Apache-2.0
//! Receipts of approved purchase orders across the warehouse receiving stages.

use std::collections::{BTreeMap, BTreeSet};

use erp_addon_purchase::order::PurchaseOrder;
use erp_addon_stock::StockPicking;
use erp_addon_stock::trade_steps::{self, Direction, InternalStep, StageLine};
use erp_sdk::prelude::*;
use erp_sdk::{Env, ErrorKind, FieldOp, Operation};

use crate::received_quantity::{SavingLines, follow, prior_order_demand};

#[model(
    name = "purchase.stock.receipt.link",
    description = "Direct Purchase Receipt Link",
    rec_name = "order_id",
    company_access = direct(field = "company_id", branch = "exact", empty = "deny"),
    constraints = [
        ("_picking", "UNIQUE (picking_id)", "A direct receipt belongs to one purchase order.")
    ],
)]
struct PurchaseReceiptLink {
    #[field(
        many2one,
        comodel = "res.company",
        required = true,
        ondelete = "restrict",
        index = true
    )]
    company_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "purchase.order",
        required = true,
        ondelete = "restrict",
        index = true
    )]
    order_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "stock.picking",
        required = true,
        ondelete = "restrict"
    )]
    picking_id: Option<RecId>,
}

#[model(
    name = "purchase.stock.receipt.move.link",
    description = "Direct Purchase Receipt Move Link",
    rec_name = "purchase_line_id",
    company_access = direct(field = "company_id", branch = "exact", empty = "deny"),
    constraints = [
        ("_move", "UNIQUE (move_id)", "A receipt move has one purchase line.")
    ],
)]
struct PurchaseReceiptMoveLink {
    #[field(
        many2one,
        comodel = "res.company",
        required = true,
        ondelete = "restrict",
        index = true
    )]
    company_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "stock.move",
        required = true,
        ondelete = "restrict"
    )]
    move_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "purchase.order.line",
        required = true,
        ondelete = "restrict",
        index = true
    )]
    purchase_line_id: Option<RecId>,
}

struct OrderDemand {
    warehouse: Option<i64>,
    order: i64,
    company: i64,
    vendor: i64,
    reference: String,
    lines: Vec<LineDemand>,
}

struct LineDemand {
    line: i64,
    product: i64,
    unit: Option<i64>,
    quantity: Decimal,
    scheduled: DateTime,
    /// The first receipt move of the line, when it has one.
    root: Option<i64>,
}

struct ReceiptPlan {
    warehouse: i64,
    stages: Vec<InternalStep>,
    order: OrderDemand,
    operation: i64,
    source: i64,
    destination: i64,
}

fn decode(error: impl std::error::Error + Send + Sync + 'static) -> Error {
    Error::db("The purchase receipt configuration could not be read.").with_source(error)
}

pub(crate) fn company_scope(env: &Env, company: i64) -> Env {
    let mut context = env.context().clone();
    let keys: Vec<String> = context
        .default_field_names()
        .map(|k| format!("default_{k}"))
        .collect();
    for k in keys {
        context.remove(&k);
    }
    context.set("allowed_company_ids", Value::list([Value::Int(company)]));
    env.with_context_replaced(context)
}

const DEMAND_ACCESS: &str = "Purchase receipt demand is not accessible.";

fn redact_demand(error: Error) -> Error {
    if matches!(error.kind(), ErrorKind::Access | ErrorKind::Missing) {
        return Error::access(DEMAND_ACCESS);
    }
    error
}

async fn authorize_fields(tx: &mut Transaction, records: &Records, fields: &[&str]) -> Result<()> {
    if records.is_empty() {
        return Ok(());
    }
    records
        .check_access(tx, Operation::Read)
        .await
        .map_err(redact_demand)?;
    for field in fields {
        if !tx
            .has_field_access(records.env(), records.spec().name, field, FieldOp::Read)
            .await?
        {
            return Err(Error::access(DEMAND_ACCESS));
        }
    }
    Ok(())
}

async fn authorize_demand(tx: &mut Transaction, orders: &Records) -> Result<()> {
    if orders.is_empty() {
        return Ok(());
    }
    orders.check_access(tx, Operation::Write).await?;
    authorize_fields(
        tx,
        orders,
        &[
            "name",
            "company_id",
            "partner_id",
            "date_order",
            "warehouse_id",
        ],
    )
    .await?;
    tx.flush().await?;
    // Enumerate the complete membership first. A caller-filtered search would drop protected lines.
    let memberships = tx
        .query(
            "SELECT id FROM purchase_order_line WHERE order_id = ANY($1) ORDER BY id",
            &[&orders.ids()],
        )
        .await?;
    let lines: Vec<i64> = memberships
        .iter()
        .map(|row| row.try_get(0))
        .collect::<std::result::Result<_, _>>()
        .map_err(decode)?;
    let env = orders.env();
    authorize_fields(
        tx,
        &env.records("purchase.order.line")?
            .browse(lines.iter().copied())?,
        &[
            "order_id",
            "display_type",
            "company_id",
            "product_id",
            "uom_id",
            "product_qty",
            "date_planned",
            "sequence",
        ],
    )
    .await?;
    let source_refs = tx.query(
        "SELECT array_agg(DISTINCT l.product_id) FILTER (WHERE l.product_id IS NOT NULL),                 array_agg(DISTINCT l.uom_id) FILTER (WHERE l.uom_id IS NOT NULL)          FROM purchase_order_line l WHERE l.id = ANY($1)", &[&lines],
    ).await?;
    let refs = source_refs.first().ok_or_else(|| {
        Error::invariant("Purchase receipt reference lookup returned no summary.")
    })?;
    let products: Option<Vec<i64>> = refs.try_get(0).map_err(decode)?;
    let units: Option<Vec<i64>> = refs.try_get(1).map_err(decode)?;
    let products = products.unwrap_or_default();
    authorize_fields(
        tx,
        &env.records("product.product")?
            .browse(products.iter().copied())?,
        &["type", "uom_id"],
    )
    .await?;
    let fallback_rows = tx.query(
        "SELECT DISTINCT t.uom_id FROM purchase_order_line l          JOIN product_product p ON p.id = l.product_id JOIN product_template t ON t.id = p.product_tmpl_id          WHERE l.id = ANY($1) AND l.uom_id IS NULL AND t.uom_id IS NOT NULL",
        &[&lines],
    ).await?;
    let mut units = units.unwrap_or_default();
    for row in fallback_rows {
        units.push(row.try_get(0).map_err(decode)?);
    }
    units.sort_unstable();
    units.dedup();
    authorize_fields(tx, &env.records("uom.uom")?.browse(units)?, &[]).await?;
    let vendors = tx
        .query(
            "SELECT DISTINCT partner_id FROM purchase_order WHERE id = ANY($1)",
            &[&orders.ids()],
        )
        .await?;
    let vendors: Vec<i64> = vendors
        .iter()
        .map(|row| row.try_get(0))
        .collect::<std::result::Result<_, _>>()
        .map_err(decode)?;
    authorize_fields(
        tx,
        &env.records("res.partner")?.browse(vendors)?,
        &["property_stock_supplier"],
    )
    .await
}

/// What the goods lines of `orders` ask for: at approval all of it, later for the `chosen` lines
/// what is neither received nor on an open receipt, at the warehouse that already receives the
/// order and not in the past.
async fn demands(
    tx: &mut Transaction,
    orders: &[i64],
    chosen: Option<&[i64]>,
) -> Result<Vec<OrderDemand>> {
    let mut result = BTreeMap::new();
    let rows = tx
        .query(
            &format!(
                "SELECT o.id, o.company_id, o.partner_id, o.name, l.id, l.product_id, l.uom_id, \
                        l.product_qty - cover.quantity, \
                        CASE WHEN $2::int8[] IS NULL THEN COALESCE(l.date_planned, o.date_order) \
                             ELSE GREATEST(COALESCE(l.date_planned, o.date_order), now() AT TIME ZONE 'UTC') END, \
                        t.type, CASE WHEN $2::int8[] IS NULL OR o.warehouse_id IS NOT NULL THEN o.warehouse_id ELSE ( \
                            SELECT kind.warehouse_id FROM purchase_stock_receipt_link link \
                            JOIN stock_picking receipt ON receipt.id = link.picking_id \
                            JOIN stock_picking_type kind ON kind.id = receipt.picking_type_id \
                            WHERE link.order_id = o.id ORDER BY link.picking_id DESC LIMIT 1) END, \
                        cover.root, cover.product_id IS DISTINCT FROM l.product_id \
                 FROM purchase_order o \
                 JOIN purchase_order_line l ON l.order_id = o.id AND l.company_id = o.company_id \
                 LEFT JOIN product_product p ON p.id = l.product_id \
                 LEFT JOIN product_template t ON t.id = p.product_tmpl_id \
                 {} \
                 WHERE o.id = ANY($1) AND l.display_type IS NULL AND ($2::int8[] IS NULL OR l.id = ANY($2)) \
                 ORDER BY o.company_id, o.id, l.sequence, l.id",
                crate::received_quantity::cover_sql()?
            ),
            &[&orders, &chosen],
        )
        .await?;
    for row in rows {
        let order: i64 = row.try_get(0).map_err(decode)?;
        let kind: Option<&str> = row.try_get(9).map_err(decode)?;
        match kind {
            Some("service") => continue,
            Some("consu") => {}
            None => {
                let reference: &str = row.try_get(3).map_err(decode)?;
                return Err(Error::user(format!(
                    "Purchase order {reference} has a line without a product."
                )));
            }
            Some(_) => {
                return Err(Error::user(
                    "Receipts of bundled products require a later release.",
                ));
            }
        }
        let quantity: Decimal = row.try_get(7).map_err(decode)?;
        let root: Option<i64> = row.try_get(11).map_err(decode)?;
        if quantity == Decimal::ZERO || (root.is_some() && quantity < Decimal::ZERO) {
            continue;
        }
        if quantity < Decimal::ZERO {
            return Err(Error::user(
                "Negative purchase quantities require the purchase return workflow.",
            ));
        }
        if root.is_some() && row.try_get(12).map_err(decode)? {
            return Err(Error::user(
                "This purchase order line already moved another product. Create a new request for quotation for the other goods.",
            ));
        }
        let demand = LineDemand {
            root,
            line: row.try_get(4).map_err(decode)?,
            product: row.try_get(5).map_err(decode)?,
            unit: row.try_get(6).map_err(decode)?,
            quantity,
            scheduled: row.try_get(8).map_err(decode)?,
        };
        match result.entry(order) {
            std::collections::btree_map::Entry::Vacant(slot) => {
                slot.insert(OrderDemand {
                    warehouse: row.try_get(10).map_err(decode)?,
                    order,
                    company: row.try_get(1).map_err(decode)?,
                    vendor: row.try_get(2).map_err(decode)?,
                    reference: row.try_get(3).map_err(decode)?,
                    lines: vec![demand],
                });
            }
            std::collections::btree_map::Entry::Occupied(mut slot) => {
                slot.get_mut().lines.push(demand)
            }
        }
    }
    let mut demands: Vec<OrderDemand> = result.into_values().collect();
    demands.sort_unstable_by_key(|demand| (demand.company, demand.order));
    Ok(demands)
}

async fn prepare(
    tx: &mut Transaction,
    orders: &Records,
    chosen: Option<&[i64]>,
) -> Result<Vec<ReceiptPlan>> {
    let mut plans = Vec::new();
    for order in demands(tx, &orders.ids(), chosen).await? {
        let warehouses = tx
            .query(
                "SELECT w.reception_steps, w.lot_stock_id, t.id, t.default_location_src_id, \
                    t.default_location_dest_id, t.code, t.active, w.id, w.wh_input_stock_loc_id \
             FROM stock_warehouse w \
             LEFT JOIN stock_picking_type t ON t.id = w.in_type_id AND t.company_id = w.company_id \
             WHERE w.company_id = $1 AND w.active AND ($2::bigint IS NULL OR w.id=$2) ORDER BY w.id LIMIT 2",
                &[&order.company,&order.warehouse],
            )
            .await?;
        let [warehouse] = warehouses.as_slice() else {
            return Err(Error::user(format!(
                "Purchase order {} needs a receiving warehouse. Choose an active warehouse on the purchase order.",
                order.reference
            )));
        };
        let steps: &str = warehouse.try_get(0).map_err(decode)?;
        let stock: Option<i64> = warehouse.try_get(1).map_err(decode)?;
        let operation: Option<i64> = warehouse.try_get(2).map_err(decode)?;
        let source: Option<i64> = warehouse.try_get(3).map_err(decode)?;
        let destination: Option<i64> = warehouse.try_get(4).map_err(decode)?;
        let kind: Option<&str> = warehouse.try_get(5).map_err(decode)?;
        let active: Option<bool> = warehouse.try_get(6).map_err(decode)?;
        let (Some(operation), Some(source), Some(destination)) = (operation, source, destination)
        else {
            return Err(Error::user(format!(
                "Purchase order {} needs an incoming operation with source and destination locations.",
                order.reference
            )));
        };
        let wh_id: i64 = warehouse.try_get(7).map_err(decode)?;
        let input: Option<i64> = warehouse.try_get(8).map_err(decode)?;
        if kind != Some("incoming")
            || active != Some(true)
            || (if steps == "one_step" { stock } else { input }) != Some(destination)
        {
            return Err(Error::user(format!(
                "Purchase order {} needs an active receiving operation delivering to its configured warehouse receiving location.",
                order.reference
            )));
        }
        let scope = company_scope(orders.env(), order.company);
        authorize_fields(
            tx,
            &scope.records("stock.warehouse")?.browse([wh_id])?,
            &[
                "reception_steps",
                "lot_stock_id",
                "in_type_id",
                "wh_input_stock_loc_id",
            ],
        )
        .await?;
        let vendor = scope.records("res.partner")?.browse([order.vendor])?;
        let source = match vendor.cell(tx, "property_stock_supplier").await? {
            Cell::Id(id) => id,
            Cell::Null | Cell::Bool(false) => source,
            _ => {
                return Err(Error::invariant(
                    "The vendor stock location is not a record identity.",
                ));
            }
        };
        let location = tx
            .query(
                "SELECT 1 FROM stock_location source CROSS JOIN stock_location destination \
             WHERE source.id = $1 AND source.active AND source.usage = 'supplier' \
               AND (source.company_id IS NULL OR source.company_id = $3) \
               AND destination.id = $2 AND destination.active AND destination.usage = 'internal' \
               AND destination.company_id = $3",
                &[&source, &destination, &order.company],
            )
            .await?;
        if location.is_empty() {
            return Err(Error::user(format!(
                "Purchase order {} needs a supplier source and an internal destination for its company.",
                order.reference
            )));
        }
        let stages = trade_steps::resolve(
            tx,
            wh_id,
            order.company,
            Direction::Incoming,
            steps,
            stock.ok_or_else(|| Error::user("The warehouse needs a stock location."))?,
            destination,
        )
        .await?;
        plans.push(ReceiptPlan {
            warehouse: wh_id,
            stages,
            order,
            operation,
            source,
            destination,
        });
    }
    Ok(plans)
}

impl ReceiptPlan {
    async fn create(self, tx: &mut Transaction, env: &Env) -> Result<()> {
        let company = self.order.company;
        let env = company_scope(env, company);
        let shared = RawVals::new()
            .set_cell("company_id", Cell::Id(company))
            .set_cell("picking_type_id", Cell::Id(self.operation))
            .set_cell("location_id", Cell::Id(self.source))
            .set_cell("location_dest_id", Cell::Id(self.destination))
            .set_cell("origin", Cell::Str(self.order.reference.as_str().into()));
        let scheduled = self
            .order
            .lines
            .iter()
            .map(|line| line.scheduled)
            .min()
            .ok_or_else(|| Error::invariant("A direct purchase receipt has no planned line."))?;
        let picking = env
            .records("stock.picking")?
            .create(
                tx,
                vec![
                    shared
                        .clone()
                        .set_cell("partner_id", Cell::Id(self.order.vendor))
                        .set_cell("scheduled_date", Cell::DateTime(scheduled)),
                ],
            )
            .await?;
        let picking_id = match picking.ids().as_slice() {
            [id] => *id,
            _ => {
                return Err(Error::invariant(
                    "A purchase approval must create one direct receipt.",
                ));
            }
        };
        let lines: Vec<i64> = self.order.lines.iter().map(|line| line.line).collect();
        let stage_lines = self
            .order
            .lines
            .iter()
            .map(|l| StageLine {
                product: l.product,
                unit: l.unit,
                quantity: l.quantity,
                scheduled: l.scheduled,
                root: l.root,
            })
            .collect::<Vec<_>>();
        let first: Vec<bool> = stage_lines.iter().map(|line| line.root.is_none()).collect();
        let vals = self
            .order
            .lines
            .into_iter()
            .map(|line| {
                let vals = shared
                    .clone()
                    .set_cell("picking_id", Cell::Id(picking_id))
                    .set_cell("product_id", Cell::Id(line.product))
                    .set_cell("product_uom_qty", Cell::Decimal(line.quantity))
                    .set_cell("date", Cell::DateTime(line.scheduled));
                match line.unit {
                    Some(unit) => vals.set_cell("uom_id", Cell::Id(unit)),
                    None => vals,
                }
            })
            .collect();
        let moves = env.records("stock.move")?.create(tx, vals).await?;
        let move_ids = moves.ids();
        if lines.len() != move_ids.len() {
            return Err(Error::invariant(
                "Receipt move creation did not preserve the purchase lines.",
            ));
        }
        trade_steps::confirm(
            tx,
            &picking,
            &move_ids,
            company,
            self.warehouse,
            Direction::Incoming,
            &self.stages,
            &stage_lines,
            self.order.vendor,
            &self.order.reference,
            scheduled,
        )
        .await?;
        tx.execute(
            "INSERT INTO purchase_stock_receipt_link (company_id, order_id, picking_id) VALUES ($1, $2, $3)",
            &[&company, &self.order.order, &picking_id],
        ).await?;
        tx.execute(
            "INSERT INTO purchase_stock_receipt_move_link (company_id, move_id, purchase_line_id) \
             SELECT $1, move_id, line_id FROM unnest($2::int8[], $3::int8[], $4::bool[]) AS link(move_id, line_id, first) \
             WHERE first",
            &[&company, &move_ids, &lines, &first],
        ).await?;
        tx.invalidate_records(
            &picking,
            Some(&["purchase_order_id", "purchase_order_count"]),
        )
        .await?;
        crate::received_quantity::refresh(tx, &env.records("purchase.order.line")?.browse(lines)?)
            .await?;
        let order = env.records("purchase.order")?.browse([self.order.order])?;
        tx.invalidate_records(
            &order,
            Some(&["direct_receipt_id", "receipt_count", "receipt_missing"]),
        )
        .await
    }
}

/// Create a receipt for the goods of the `chosen` lines of confirmed `orders` that are neither
/// received nor on an open receipt.
pub(crate) async fn receive_missing(
    tx: &mut Transaction,
    orders: &Records,
    chosen: &[i64],
) -> Result<()> {
    // Two users who expect the same goods conflict on the order: the second one starts again and
    // sees the receipt of the first.
    tx.execute(
        "UPDATE purchase_order SET write_date=write_date WHERE id=ANY($1)",
        &[&orders.ids()],
    )
    .await?;
    authorize_demand(tx, orders).await?;
    for plan in prepare(tx, orders, Some(chosen)).await? {
        plan.create(tx, orders.env()).await?;
    }
    Ok(())
}

#[extend(PurchaseOrder, addon = "purchase_stock")]
struct PurchaseOrderReceipt {
    #[field(
        many2one,
        comodel = "stock.warehouse",
        check_company = true,
        ondelete = "restrict",
        string = "Receiving Warehouse"
    )]
    warehouse_id: Option<RecId>,
    /// The newest receipt of the order that is not cancelled, else the newest, visible to the order
    /// reader. Later backorders are behind the Receipt button.
    #[field(
        many2one,
        comodel = "stock.picking",
        compute = "_compute_direct_receipt_id",
        readonly = true,
        copy = false,
        string = "Receipt"
    )]
    pub direct_receipt_id: Option<RecId>,
    /// The receipts created for the order; backorders follow from their moves.
    #[field(
        one2many,
        comodel = "purchase.stock.receipt.link",
        inverse_name = "order_id",
        readonly = true,
        copy = false
    )]
    pub direct_receipt_link_ids: Vec<RecId>,
}

#[methods(PurchaseOrder, addon = "purchase_stock")]
impl PurchaseOrderReceipt {
    #[method(override)]
    async fn write(
        this: &RecordSet<PurchaseOrder>,
        tx: &mut Transaction,
        vals: RawVals,
        sup: Super,
    ) -> Result<()> {
        let orders = this.as_records();
        if vals.contains("warehouse_id") && !orders.is_empty() {
            orders.check_access(tx, Operation::Write).await?;
            orders.lock_for_update(tx, false).await?;
            tx.flush().await?;
            let frozen=tx.query("SELECT 1 FROM purchase_order o WHERE id=ANY($1) AND
                (o.state IS NULL OR o.state NOT IN ('draft','sent','to approve') OR EXISTS(SELECT 1 FROM purchase_stock_receipt_link l JOIN stock_picking p ON p.id=l.picking_id
                    WHERE l.order_id=o.id AND p.state IS DISTINCT FROM 'cancel')) LIMIT 1",&[&orders.ids()]).await?;
            if !frozen.is_empty() {
                return Err(Error::user(
                    "Change the receiving warehouse before approving the purchase order.",
                ));
            }
        }
        if orders.is_empty() || vals.commands("order_line").is_none() {
            return sup.call(tx, orders, (vals,)).await;
        }
        let before = prior_order_demand(tx, orders).await?;
        if before.is_empty() {
            return sup.call(tx, orders, (vals,)).await;
        }
        tx.savepoint(async |tx| {
            let nested = std::mem::replace(&mut tx.extension::<SavingLines>().0, true);
            let saved: Result<()> = sup.call(tx, orders, (vals,)).await;
            tx.extension::<SavingLines>().0 = nested;
            saved?;
            let lines: Vec<i64> = before.keys().copied().collect();
            follow(tx, orders.env(), &lines, &before).await
        })
        .await
    }

    /// The order starts over: its lines leave the cancelled receipts, which stay with the order,
    /// and the next confirmation creates a new one.
    #[method(override)]
    async fn button_draft(
        this: &RecordSet<PurchaseOrder>,
        tx: &mut Transaction,
        sup: Super,
    ) -> Result<()> {
        let orders = this.as_records();
        let () = sup.call(tx, orders, ()).await?;
        tx.flush().await?;
        let lines = crate::received_quantity::order_lines(tx, &orders.ids()).await?;
        crate::received_quantity::release(
            tx,
            &orders.env().records("purchase.order.line")?.browse(lines)?,
        )
        .await
    }

    #[compute(depends = ["state", "company_id"], depends_context = ["uid", "allowed_company_ids"])]
    async fn _compute_direct_receipt_id(
        this: &RecordSet<PurchaseOrder>,
        tx: &mut Transaction,
        out: &mut Assign<'_, PurchaseOrder>,
    ) -> Result<()> {
        let links = readable_direct_documents(tx, this.as_records(), DirectLink::FromOrder).await?;
        for (index, link) in links.into_iter().enumerate() {
            out.set(index, PurchaseOrderReceipt::DIRECT_RECEIPT_ID, link)?;
        }
        Ok(())
    }

    /// Authorize the entire order before the base confirmation validates its lines.
    #[method(override)]
    #[rpc(effect = write, assistant = offer)]
    async fn button_confirm(
        this: &RecordSet<PurchaseOrder>,
        tx: &mut Transaction,
        sup: Super,
    ) -> Result<()> {
        let orders = this.as_records();
        tx.savepoint(async move |tx| {
            authorize_demand(tx, orders).await?;
            sup.call(tx, orders, ()).await
        })
        .await
    }

    /// Authorize the entire order before the base approval evaluates demand.
    #[method(override)]
    async fn button_approve(
        this: &RecordSet<PurchaseOrder>,
        tx: &mut Transaction,
        sup: Super,
    ) -> Result<()> {
        let orders = this.as_records();
        tx.savepoint(async move |tx| {
            authorize_demand(tx, orders).await?;
            sup.call(tx, orders, ()).await
        })
        .await
    }

    /// A single-step confirmation and a separately approved order use the same receipt hook.
    #[method(override)]
    async fn _approve(
        this: &RecordSet<PurchaseOrder>,
        tx: &mut Transaction,
        sup: Super,
    ) -> Result<()> {
        let orders = this.as_records().clone();
        orders.check_access(tx, Operation::Write).await?;
        tx.savepoint(async move |tx| {
            authorize_demand(tx, &orders).await?;
            let plans = prepare(tx, &orders, None).await?;
            let () = sup.call(tx, &orders, ()).await?;
            for plan in plans {
                plan.create(tx, orders.env()).await?;
            }
            Ok(())
        })
        .await
    }

    /// Keep completed receipts and returns as history. A fully returned order can
    /// cancel the outstanding demand, including each open receipt backorder.
    #[method(override)]
    async fn _action_cancel(
        this: &RecordSet<PurchaseOrder>,
        tx: &mut Transaction,
        sup: Super,
    ) -> Result<()> {
        let orders = this.as_records().clone();
        orders.check_access(tx, Operation::Write).await?;
        tx.savepoint(async move |tx| {
            let held = retained_receipts(tx, &orders.ids()).await?;
            if let Some((_, picking)) = held.first() {
                return Err(Error::user(done_receipt(tx, orders.env(), *picking).await?));
            }
            let rows = tx.query(
                "WITH RECURSIVE receipts AS (
                    SELECT company_id,picking_id FROM purchase_stock_receipt_link WHERE order_id=ANY($1)
                    UNION
                    SELECT r.company_id,c.id FROM receipts r JOIN stock_picking c
                      ON c.backorder_id=r.picking_id AND c.company_id=r.company_id
                ), transfers AS (
                    SELECT company_id,picking_id,1 AS step FROM receipts
                    UNION ALL
                    SELECT l.company_id,s.picking_id,s.step FROM purchase_stock_receipt_link l
                    JOIN stock_warehouse_transfer_stage s ON s.root_id=l.picking_id AND s.step>1
                    WHERE l.order_id=ANY($1)
                )
                SELECT t.company_id,p.id,t.step>1 FROM transfers t
                JOIN stock_picking p ON p.id=t.picking_id AND p.company_id=t.company_id
                WHERE p.state NOT IN ('done','cancel') ORDER BY t.company_id,t.step DESC,p.id DESC",
                &[&orders.ids()],
            ).await?;
            for row in rows {
                let company: i64 = row.try_get(0).map_err(decode)?;
                let picking: i64 = row.try_get(1).map_err(decode)?;
                let internal: bool = row.try_get(2).map_err(decode)?;
                let scope=company_scope(orders.env(), company);
                // Only the order's generated internal transfers use warehouse rights.
                // The receipt itself and all its backorders retain the caller's ACLs.
                let scope=if internal {scope.sudo(true)} else {scope};
                let receipt=scope.records("stock.picking")?.browse([picking])?;
                let () = receipt.call(tx, "action_cancel", ()).await?;
            }
            sup.call(tx, &orders, ()).await
        })
        .await
    }

    /// The form uses the same receipt and bill checks as cancellation.
    #[method(override)]
    async fn _cancel_blocked(
        this: &RecordSet<PurchaseOrder>,
        tx: &mut Transaction,
        sup: Super,
    ) -> Result<Records> {
        let orders = this.as_records();
        let base: Records = sup.call(tx, orders, ()).await?;
        tx.flush().await?;
        let mut blocked: BTreeSet<i64> = base.ids().into_iter().collect();
        for (order, _) in retained_receipts(tx, &orders.ids()).await? {
            blocked.insert(order);
        }
        orders.browse(blocked)
    }
}

/// A historical receipt may stay on a cancelled order only after all goods went
/// back to the supplier. A pending replacement still belongs to that order.
async fn retained_receipts(tx: &mut Transaction, orders: &[i64]) -> Result<Vec<(i64, i64)>> {
    tx.flush().await?;
    tx.query(
        "SELECT l.order_id,l.picking_id FROM purchase_stock_receipt_link l
         JOIN stock_picking p ON p.id=l.picking_id AND p.company_id=l.company_id
         WHERE l.order_id=ANY($1) AND p.state='done' AND (
            EXISTS (SELECT 1 FROM purchase_order_line line WHERE line.order_id=l.order_id
                AND (line.qty_received<>0 OR line.qty_invoiced<>0))
            OR EXISTS (SELECT 1 FROM purchase_stock_receipt_move_link ml
                JOIN purchase_order_line line ON line.id=ml.purchase_line_id
                JOIN stock_move m ON m.backorder_root_move_id=ml.move_id AND m.state NOT IN ('done','cancel')
                JOIN stock_picking replacement ON replacement.id=m.picking_id AND replacement.return_id IS NOT NULL
                WHERE line.order_id=l.order_id))
         ORDER BY l.order_id,l.picking_id",
        &[&orders],
    ).await?.iter().map(|row| Ok((row.try_get(0).map_err(decode)?,row.try_get(1).map_err(decode)?))).collect()
}

/// The refusal of cancelling an order whose receipt `picking` is done, naming the order and,
/// when the caller may read it, the receipt.
async fn done_receipt(tx: &mut Transaction, env: &Env, picking: i64) -> Result<String> {
    let rows = tx
        .query(
            "SELECT o.name, p.name FROM purchase_stock_receipt_link l \
             JOIN purchase_order o ON o.id = l.order_id JOIN stock_picking p ON p.id = l.picking_id \
             WHERE l.picking_id = $1 ORDER BY o.id LIMIT 1",
            &[&picking],
        )
        .await?;
    let row = rows
        .first()
        .ok_or_else(|| Error::invariant(format!("receipt {picking} has no purchase order link")))?;
    let order: String = row.try_get(0).map_err(decode)?;
    let receipt: Option<String> = row.try_get(1).map_err(decode)?;
    let readable = !env
        .records("stock.picking")?
        .browse([picking])?
        .filtered_access(tx, Operation::Read)
        .await?
        .is_empty();
    let named = match receipt {
        Some(receipt) if readable => format!(" {receipt}"),
        _ => String::new(),
    };
    Ok(format!(
        "The purchase order {order} cannot be cancelled: its receipt{named} is done. Return all goods and resolve bills and pending replacements first."
    ))
}

/// The source order of the original transfer, subject to the reader's order access.
#[extend(StockPicking, addon = "purchase_stock")]
struct PurchasePickingOrigin {
    #[field(
        many2one,
        comodel = "purchase.order",
        compute = "_compute_purchase_order_id",
        readonly = true,
        copy = false,
        string = "Purchase Order"
    )]
    pub purchase_order_id: Option<RecId>,
}

#[methods(StockPicking, addon = "purchase_stock")]
impl PurchasePickingOrigin {
    #[method(override)]
    async fn _guard_return(
        this: &RecordSet<StockPicking>,
        tx: &mut Transaction,
        sup: Super,
    ) -> Result<()> {
        let records = this.as_records();
        let () = sup.call(tx, records, ()).await?;
        if !tx.query(
            "SELECT 1 FROM stock_move m
             LEFT JOIN stock_move src ON src.id=m.origin_returned_move_id
             JOIN purchase_stock_receipt_move_link ml ON ml.move_id=coalesce(m.backorder_root_move_id,src.backorder_root_move_id,src.id,m.id)
             JOIN purchase_order_line l ON l.id=ml.purchase_line_id
             JOIN purchase_order o ON o.id=l.order_id
             WHERE m.picking_id=ANY($1) AND o.state='cancel' LIMIT 1",
            &[&records.ids()],
        ).await?.is_empty() {
            return Err(Error::user("A cancelled purchase cannot receive replacement goods."));
        }
        Ok(())
    }

    #[compute(depends = ["company_id"], depends_context = ["uid", "allowed_company_ids"])]
    async fn _compute_purchase_order_id(
        this: &RecordSet<StockPicking>,
        tx: &mut Transaction,
        out: &mut Assign<'_, StockPicking>,
    ) -> Result<()> {
        let links =
            readable_direct_documents(tx, this.as_records(), DirectLink::FromPicking).await?;
        for (index, link) in links.into_iter().enumerate() {
            out.set(index, PurchasePickingOrigin::PURCHASE_ORDER_ID, link)?;
        }
        Ok(())
    }
}

enum DirectLink {
    FromOrder,
    FromPicking,
}

/// Resolve one document link per input while preserving caller access on both ends: for an order
/// its newest receipt that is not cancelled, else the newest.
async fn readable_direct_documents(
    tx: &mut Transaction,
    records: &Records,
    direction: DirectLink,
) -> Result<Vec<Option<RecId>>> {
    let sources = records.origin();
    sources.check_access(tx, Operation::Read).await?;
    let ids = sources.ids();
    let empty = Vec::<i64>::new();
    let (order_ids, picking_ids, target) = match direction {
        DirectLink::FromOrder => (&ids, &empty, "stock.picking"),
        DirectLink::FromPicking => (&empty, &ids, "purchase.order"),
    };
    let mut links = BTreeMap::new();
    if !ids.is_empty() {
        let rows = tx
            .query(
                "SELECT l.order_id, l.picking_id, p.state IS NOT DISTINCT FROM 'cancel' AS cancelled \
             FROM purchase_stock_receipt_link l \
             JOIN purchase_order o ON o.id=l.order_id AND o.company_id=l.company_id \
             JOIN stock_picking p ON p.id=l.picking_id AND p.company_id=l.company_id \
             WHERE l.order_id=ANY($1) OR l.picking_id=ANY($2)
             UNION
             SELECT l.order_id, m.picking_id, FALSE FROM stock_move m
             JOIN stock_move root ON root.id=m.backorder_root_move_id AND root.company_id=m.company_id
             JOIN purchase_stock_receipt_link l ON l.picking_id=root.picking_id AND l.company_id=m.company_id
             WHERE m.picking_id=ANY($2)
             UNION SELECT l.order_id,stage.picking_id,FALSE FROM purchase_stock_receipt_link l
             JOIN stock_warehouse_transfer_stage stage ON stage.root_id=l.picking_id
             WHERE stage.picking_id=ANY($2)
             ORDER BY cancelled DESC, picking_id",
                &[order_ids, picking_ids],
            )
            .await?;
        for row in rows {
            let order: i64 = row.try_get(0).map_err(decode)?;
            let picking: i64 = row.try_get(1).map_err(decode)?;
            match direction {
                DirectLink::FromOrder => links.insert(order, picking),
                DirectLink::FromPicking => links.insert(picking, order),
            };
        }
    }
    let allowed = records
        .env()
        .records(target)?
        .browse(links.values().copied())?
        .filtered_access(tx, Operation::Read)
        .await?;
    let visible: std::collections::BTreeSet<_> = allowed.ids().into_iter().collect();
    Ok(records
        .rec_ids()
        .iter()
        .map(|id| {
            id.as_real()
                .or(id.origin())
                .and_then(|id| links.get(&id.get()))
                .filter(|id| visible.contains(*id))
                .and_then(|id| RecId::from_real(*id))
        })
        .collect())
}
