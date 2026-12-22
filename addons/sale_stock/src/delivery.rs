// SPDX-License-Identifier: MIT OR Apache-2.0
//! The private admission and mutation boundary for a direct sale shipment.

use std::collections::{BTreeMap, BTreeSet};

use erp_addon_sale::{SaleOrder, SaleOrderLine};
use erp_addon_stock::StockPicking;
use erp_sdk::BigInt;
use erp_sdk::prelude::*;
use erp_sdk::{Context, Env, ErrorKind, FieldOp, Operation};

use super::route::{self, Route};
use erp_addon_stock::trade_steps::{self, Direction, StageLine};

const DEMAND_ACCESS: &str = "The source records for this sales delivery are not accessible.";

#[model(
    name = "sale.stock.delivery.link",
    description = "Direct Sales Delivery Link",
    rec_name = "order_id",
    company_access = direct(field = "company_id", branch = "exact", empty = "deny"),
    constraints = [
        ("_order", "UNIQUE (order_id)", "An order has one direct sales delivery."),
        ("_picking", "UNIQUE (picking_id)", "A direct sales delivery belongs to one order.")
    ],
)]
struct SaleDeliveryLink {
    #[field(
        many2one,
        comodel = "res.company",
        required = true,
        ondelete = "restrict"
    )]
    company_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "sale.order",
        required = true,
        ondelete = "restrict"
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
    name = "sale.stock.delivery.move.link",
    description = "Direct Sales Delivery Move Link",
    rec_name = "sale_line_id",
    company_access = direct(field = "company_id", branch = "exact", empty = "deny"),
    constraints = [
        ("_move", "UNIQUE (move_id)", "A direct delivery move belongs to one order line."),
        ("_line_slot", "UNIQUE NULLS NOT DISTINCT (sale_line_id, bundle_slot)", "An order line or package slot has one initial delivery move.")
    ],
)]
struct SaleDeliveryMoveLink {
    /// Accepted package slot, independent of later edits to the product recipe.
    #[field(bigint)]
    bundle_slot: Option<BigInt>,

    #[field(
        many2one,
        comodel = "res.company",
        required = true,
        ondelete = "restrict"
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
        comodel = "sale.order.line",
        required = true,
        ondelete = "restrict"
    )]
    sale_line_id: Option<RecId>,
}

#[extend(SaleOrder, addon = "sale_stock")]
struct DirectSalesOrder {
    /// The original direct transfer visible to the order reader.
    #[field(
        many2one,
        comodel = "stock.picking",
        compute = "_compute_direct_delivery_id",
        readonly = true,
        copy = false,
        string = "Delivery"
    )]
    pub direct_delivery_id: Option<RecId>,
    /// Explicit warehouse selection for a quotation. Confirmation can resolve a lone company warehouse.
    #[field(
        many2one,
        comodel = "stock.warehouse",
        ondelete = "restrict",
        check_company = true
    )]
    warehouse_id: Option<RecId>,
}

struct Demand {
    slot: Option<i64>,
    line: i64,
    order: i64,
    company: i64,
    product: i64,
    unit: i64,
    quantity: Decimal,
}

struct Plan {
    order: i64,
    company: i64,
    shipping: i64,
    reference: String,
    scheduled: DateTime,
    route: Route,
    moves: Vec<Demand>,
}

pub(super) fn decode(error: impl std::error::Error + Send + Sync + 'static) -> Error {
    Error::db("Reading the saved sales delivery configuration failed.").with_source(error)
}

fn redact(error: Error) -> Error {
    if matches!(error.kind(), ErrorKind::Access | ErrorKind::Missing) {
        Error::access(DEMAND_ACCESS)
    } else {
        error
    }
}

pub(super) async fn authorize(
    tx: &mut Transaction,
    env: &Env,
    model: &str,
    ids: impl IntoIterator<Item = i64>,
    fields: &[&str],
) -> Result<Records> {
    let records = env.records(model)?.browse(ids)?;
    if records.is_empty() {
        return Ok(records);
    }
    records
        .check_access(tx, Operation::Read)
        .await
        .map_err(redact)?;
    for field in fields {
        if !tx
            .has_field_access(env, records.spec().name, field, FieldOp::Read)
            .await?
        {
            return Err(Error::access(DEMAND_ACCESS));
        }
    }
    Ok(records)
}

fn company_scope(env: &Env, company: i64) -> Env {
    // Drop caller-supplied default_* and behavior context keys before invoking Stock.
    env.with_context_replaced(Context::new().with_company_id(company))
}

async fn demand(
    tx: &mut Transaction,
    orders: &Records,
    limit: i64,
) -> Result<BTreeMap<i64, Vec<Demand>>> {
    let ids = orders.ids();
    let memberships = tx
        .query(
            "SELECT id FROM sale_order_line WHERE order_id = ANY($1) ORDER BY id LIMIT $2",
            &[&ids, &(limit + 1)],
        )
        .await?;
    if memberships.len() as i64 > limit {
        return Err(row_limit(limit));
    }
    let lines = memberships
        .iter()
        .map(|row| row.try_get(0).map_err(decode))
        .collect::<Result<Vec<i64>>>()?;
    let env = orders.env();
    let source_lines = authorize(
        tx,
        env,
        "sale.order.line",
        lines.iter().copied(),
        &[
            "order_id",
            "company_id",
            "display_type",
            "is_downpayment",
            "bundle_snapshot",
            "product_id",
            "product_uom_id",
            "product_uom_qty",
        ],
    )
    .await?;
    source_lines.lock_for_update(tx, true).await?;
    let rows = tx
        .query(
            "SELECT l.id, l.order_id, l.company_id, l.product_id, l.product_uom_id, \
                    l.product_uom_qty, l.display_type, l.is_downpayment, l.bundle_snapshot::text \
             FROM sale_order_line l WHERE l.id = ANY($1) AND l.order_id = ANY($2) ORDER BY l.id",
            &[&lines, &ids],
        )
        .await?;
    if rows.len() != lines.len() {
        return Err(Error::access(DEMAND_ACCESS));
    }
    let mut items = Vec::new();
    let mut products = BTreeSet::new();
    for row in &rows {
        let display: Option<&str> = row.try_get(6).map_err(decode)?;
        let downpayment: bool = row.try_get(7).map_err(decode)?;
        let product: Option<i64> = row.try_get(3).map_err(decode)?;
        if display.is_none()
            && !downpayment
            && let Some(product) = product
        {
            products.insert(product);
            items.push((product, row));
        }
    }
    let mut result = BTreeMap::<i64, Vec<Demand>>::new();
    if products.is_empty() {
        return Ok(result);
    }
    authorize(
        tx,
        env,
        "product.product",
        products.iter().copied(),
        &["type"],
    )
    .await?;
    let kinds = tx
        .query(
            "SELECT p.id, t.type FROM product_product p JOIN product_template t ON t.id = p.product_tmpl_id \
             WHERE p.id = ANY($1)",
            &[&products.into_iter().collect::<Vec<_>>()],
        )
        .await?
        .iter()
        .map(|row| Ok((row.try_get::<_, i64>(0).map_err(decode)?, row.try_get::<_, String>(1).map_err(decode)?)))
        .collect::<Result<BTreeMap<_, _>>>()?;
    let mut expanded = i64::try_from(items.len()).map_err(|_| row_limit(limit))?;
    for (product, row) in items {
        let line: i64 = row.try_get(0).map_err(decode)?;
        let order: i64 = row.try_get(1).map_err(decode)?;
        let company: i64 = row.try_get(2).map_err(decode)?;
        let qty: Decimal = row.try_get(5).map_err(decode)?;
        if let Some(raw) = row.try_get::<_, Option<String>>(8).map_err(decode)? {
            let recipe: erp_addon_sale::bundle::Snapshot = erp_sdk::serde_json::from_str(&raw)
                .map_err(|_| Error::invariant("Invalid confirmed sales package."))?;
            if recipe.mode == "pick" {
                expanded -= 1;
                let scope = company_scope(env, company);
                let parts = authorize(
                    tx,
                    &scope,
                    "product.product",
                    recipe.parts.iter().map(|part| part.product),
                    &["type", "uom_id"],
                )
                .await?;
                for part in recipe.parts {
                    let item = parts.browse([part.product])?;
                    if item.cell(tx, "type").await? != Cell::Str("consu".into())
                        || item.cell(tx, "uom_id").await? != Cell::Id(part.unit)
                    {
                        return Err(Error::validation(
                            "The accepted component or its stock unit has changed; revise the quotation before confirming.",
                        ));
                    }
                    result.entry(order).or_default().push(Demand {
                        line,
                        order,
                        company,
                        product: part.product,
                        unit: part.unit,
                        quantity: qty.checked_mul(part.qty).ok_or_else(|| {
                            Error::validation("Bundle delivery quantity overflow.")
                        })?,
                        slot: Some(part.slot),
                    });
                    expanded += 1;
                    if expanded > limit {
                        return Err(row_limit(limit));
                    }
                }
                continue;
            }
        }
        match kinds.get(&product).map(String::as_str) {
            Some("service") => continue,
            Some("consu") => {}
            Some(_) => {
                return Err(Error::user(
                    "Configure this package on the quotation before confirming delivery.",
                ));
            }
            None => return Err(Error::access(DEMAND_ACCESS)),
        }
        let quantity: Decimal = row.try_get(5).map_err(decode)?;
        if quantity == Decimal::ZERO {
            continue;
        }
        if quantity < Decimal::ZERO {
            return Err(Error::user(
                "Negative sales quantities require the returns workflow in a later release.",
            ));
        }
        let unit: Option<i64> = row.try_get(4).map_err(decode)?;
        let demand = Demand {
            slot: None,
            line: row.try_get(0).map_err(decode)?,
            order: row.try_get(1).map_err(decode)?,
            company: row.try_get(2).map_err(decode)?,
            product,
            unit: unit.ok_or_else(|| {
                Error::validation("A direct sales delivery needs a unit on each goods line.")
            })?,
            quantity,
        };
        result.entry(demand.order).or_default().push(demand);
    }
    Ok(result)
}

fn row_limit(limit: i64) -> Error {
    Error::user(format!(
        "Sales delivery confirmation exceeds sale_stock.max_confirmation_source_rows ({limit})."
    ))
}

async fn plans(tx: &mut Transaction, orders: &Records) -> Result<Vec<Plan>> {
    let limit = erp_sdk::params::get_int(tx, &super::ADDON, super::ROW_LIMIT).await?;
    let ids = orders.ids();
    if ids.len() as i64 > limit {
        return Err(row_limit(limit));
    }
    let env = orders.env();
    orders.check_access(tx, Operation::Write).await?;
    tx.flush().await?;
    let configured = tx
        .query(
            "SELECT o.id FROM sale_order o WHERE o.id = ANY($1) AND (
             o.warehouse_id IS NOT NULL OR EXISTS (
                 SELECT 1 FROM stock_warehouse w WHERE w.company_id = o.company_id
                   AND w.active AND (w.delivery_route_id IS NOT NULL OR w.delivery_steps IN ('pick_ship','pick_pack_ship'))))",
            &[&ids],
        )
        .await?
        .iter()
        .map(|row| row.try_get(0).map_err(decode))
        .collect::<Result<Vec<i64>>>()?;
    if configured.is_empty() {
        return Ok(Vec::new());
    }
    let orders = authorize(
        tx,
        env,
        "sale.order",
        configured,
        &[
            "name",
            "company_id",
            "partner_id",
            "partner_shipping_id",
            "warehouse_id",
            "date_order",
            "commitment_date",
            "state",
        ],
    )
    .await?;
    let mut demand = demand(tx, &orders, limit).await?;
    if demand.is_empty() {
        return Ok(Vec::new());
    }

    let ids: Vec<i64> = demand.keys().copied().collect();
    let rows = tx
        .query(
            "SELECT o.id, o.company_id, o.partner_id, o.partner_shipping_id, o.warehouse_id, \
                    o.name, COALESCE(o.commitment_date, o.date_order), l.picking_id \
             FROM sale_order o LEFT JOIN sale_stock_delivery_link l ON l.order_id = o.id \
             WHERE o.id = ANY($1) AND o.state = 'sale' ORDER BY o.company_id, o.id",
            &[&ids],
        )
        .await?;
    if rows.len() != ids.len() {
        return Err(Error::invariant(
            "Direct sales deliveries require saved confirmed orders.",
        ));
    }
    let mut result = Vec::new();
    for row in rows {
        let existing: Option<i64> = row.try_get(7).map_err(decode)?;
        if existing.is_some() {
            return Err(Error::user(
                "This order already has a direct sales delivery. Replacement requires a later release.",
            ));
        }
        let order: i64 = row.try_get(0).map_err(decode)?;
        let company: i64 = row.try_get(1).map_err(decode)?;
        let customer: i64 = row.try_get(2).map_err(decode)?;
        let shipping: Option<i64> = row.try_get(3).map_err(decode)?;
        let shipping = shipping.ok_or_else(|| {
            Error::validation("A direct sales delivery needs a shipping contact.")
        })?;
        let warehouse: Option<i64> = row.try_get(4).map_err(decode)?;
        let moves = demand
            .remove(&order)
            .ok_or_else(|| Error::invariant("Direct delivery lost its sales lines."))?;
        if moves.iter().any(|line| line.company != company) {
            return Err(Error::access(DEMAND_ACCESS));
        }
        let scope = company_scope(env, company);
        authorize(
            tx,
            &scope,
            "res.partner",
            [customer, shipping],
            &["company_id", "active"],
        )
        .await?;
        authorize(
            tx,
            &scope,
            "res.partner",
            [shipping],
            &["property_stock_customer"],
        )
        .await?;
        let partners = tx
            .query(
                "SELECT 1 FROM res_partner WHERE id = ANY($1) \
                 AND (active IS NOT TRUE OR (company_id IS NOT NULL AND company_id <> $2)) LIMIT 1",
                &[&[customer, shipping].as_slice(), &company],
            )
            .await?;
        if !partners.is_empty() {
            return Err(Error::access(DEMAND_ACCESS));
        }
        let products: BTreeSet<i64> = moves.iter().map(|line| line.product).collect();
        let products = authorize(
            tx,
            &scope,
            "product.product",
            products,
            &["uom_id", "product_tmpl_id", "categ_id"],
        )
        .await?;
        let mut units: BTreeSet<i64> = moves.iter().map(|line| line.unit).collect();
        for unit in products.cells(tx, "uom_id").await.map_err(redact)? {
            let Cell::Id(unit) = unit else {
                return Err(Error::validation(
                    "A direct sales delivery needs an inventory unit for each product.",
                ));
            };
            units.insert(unit);
        }
        // Stock captures both conversions under the private mutation scope. Admit every
        // ancestor and conversion field as the caller before crossing that boundary.
        for unit in units {
            erp_addon_uom::models::load_unit(&scope, tx, unit)
                .await
                .map_err(redact)?;
        }
        let route = route::resolve(tx, &scope, company, warehouse, shipping).await?;
        ensure_warehouse_route(tx, &scope, company, route.warehouse, &products.ids()).await?;
        result.push(Plan {
            order,
            company,
            shipping,
            reference: row.try_get(5).map_err(decode)?,
            scheduled: row.try_get(6).map_err(decode)?,
            route,
            moves,
        });
    }
    Ok(result)
}

async fn ensure_warehouse_route(
    tx: &mut Transaction,
    scope: &Env,
    company: i64,
    warehouse: i64,
    products: &[i64],
) -> Result<()> {
    let rows = tx
        .query(
            "SELECT DISTINCT r.id FROM product_product p JOIN product_template t ON t.id = p.product_tmpl_id \
             JOIN product_category c ON c.id = t.categ_id CROSS JOIN stock_route r \
             WHERE p.id = ANY($1) AND r.active AND (r.company_id IS NULL OR r.company_id = $2) \
               AND (EXISTS (SELECT 1 FROM stock_route_product rp WHERE rp.route_id = r.id AND rp.product_id = t.id) \
                    OR EXISTS (SELECT 1 FROM stock_route_categ rc JOIN product_category ancestor ON ancestor.id = rc.categ_id \
                               WHERE rc.route_id = r.id AND c.parent_path LIKE ancestor.parent_path || '%')) \
               AND NOT EXISTS (SELECT 1 FROM stock_warehouse w WHERE w.id = $3 AND w.delivery_route_id = r.id) \
             ORDER BY r.id LIMIT 1",
            &[&products, &company, &warehouse],
        )
        .await?;
    if let Some(row) = rows.first() {
        let route: i64 = row.try_get(0).map_err(decode)?;
        authorize(tx, scope, "stock.route", [route], &[]).await?;
        return Err(Error::user(
            "An alternate product or category route requires a later release.",
        ));
    }
    Ok(())
}

// Only an admitted order and its exact moves cross the Stock write boundary.
// The caller remains the actor for the stock lifecycle and gains no Stock ACL.
fn delivery_env(caller: &Env, company: i64) -> Env {
    company_scope(caller, company)
        .without_default_overrides()
        .sudo(true)
}

impl Plan {
    async fn create(self, tx: &mut Transaction, caller: &Env) -> Result<()> {
        let env = delivery_env(caller, self.company);
        let common = RawVals::new()
            .set_cell("company_id", Cell::Id(self.company))
            .set_cell("picking_type_id", Cell::Id(self.route.operation))
            .set_cell("location_id", Cell::Id(self.route.source))
            .set_cell("location_dest_id", Cell::Id(self.route.destination))
            .set_cell("origin", Cell::Str(self.reference.as_str().into()))
            .set_cell("partner_id", Cell::Id(self.shipping));
        let picking = env
            .records("stock.picking")?
            .create(
                tx,
                vec![
                    common
                        .clone()
                        .set_cell("scheduled_date", Cell::DateTime(self.scheduled)),
                ],
            )
            .await?;
        let picking_ids = picking.ids();
        let [picking_id] = picking_ids.as_slice() else {
            return Err(Error::invariant(
                "Direct delivery did not create exactly one transfer.",
            ));
        };
        let picking_id = *picking_id;
        let slots: Vec<Option<i64>> = self.moves.iter().map(|line| line.slot).collect();
        let lines: Vec<i64> = self.moves.iter().map(|line| line.line).collect();
        let stage_lines = self
            .moves
            .iter()
            .map(|l| StageLine {
                product: l.product,
                unit: Some(l.unit),
                quantity: l.quantity,
                scheduled: self.scheduled,
            })
            .collect::<Vec<_>>();
        let values = self
            .moves
            .into_iter()
            .map(|line| {
                common
                    .clone()
                    .set_cell("picking_id", Cell::Id(picking_id))
                    .set_cell("product_id", Cell::Id(line.product))
                    .set_cell("uom_id", Cell::Id(line.unit))
                    .set_cell("product_uom_qty", Cell::Decimal(line.quantity))
                    .set_cell("date", Cell::DateTime(self.scheduled))
                    .set_cell("warehouse_id", Cell::Id(self.route.warehouse))
                    .set_cell(
                        "rule_id",
                        self.route.rule.map(Cell::Id).unwrap_or(Cell::Null),
                    )
                    .set_cell("procure_method", Cell::Str("make_to_stock".into()))
            })
            .collect();
        let moves = env.records("stock.move")?.create(tx, values).await?;
        let moves = moves.ids();
        if moves.len() != lines.len() {
            return Err(Error::invariant(
                "Direct delivery did not preserve order-line membership.",
            ));
        }
        trade_steps::confirm(
            tx,
            &picking,
            &moves,
            self.company,
            self.route.warehouse,
            Direction::Outgoing,
            &self.route.stages,
            &stage_lines,
            self.shipping,
            &self.reference,
            self.scheduled,
        )
        .await?;
        tx.execute(
            "INSERT INTO sale_stock_delivery_link (company_id, order_id, picking_id) VALUES ($1, $2, $3)",
            &[&self.company, &self.order, &picking_id],
        ).await?;
        tx.execute(
            "INSERT INTO sale_stock_delivery_move_link (company_id, move_id, sale_line_id, bundle_slot) \
             SELECT $1, move_id, line_id, slot FROM unnest($2::int8[], $3::int8[], $4::int8[]) AS link(move_id, line_id, slot)",
            &[&self.company, &moves, &lines, &slots],
        ).await?;
        crate::delivered::refresh(tx, &env.records("sale.order.line")?.browse(lines)?).await?;
        tx.invalidate_records(&picking, Some(&["sale_order_id", "sale_order_count"]))
            .await?;
        let order = caller.records("sale.order")?.browse([self.order])?;
        tx.invalidate_records(&order, Some(&["direct_delivery_id", "delivery_count"]))
            .await
    }
}

#[extend(SaleOrderLine, addon = "sale_stock")]
struct DeliveryDemand {}

#[methods(SaleOrderLine, addon = "sale_stock")]
impl DeliveryDemand {
    /// Each split keeps the original move as its root. Only the original move
    /// or its latest backorder can still be open. Never revive a closed shipment.
    #[method(override)]
    async fn _update_line_quantity(
        this: &RecordSet<SaleOrderLine>,
        tx: &mut Transaction,
        quantity: Decimal,
        sup: Super,
    ) -> Result<()> {
        let lines = this.as_records();
        let () = sup.call(tx, lines, (quantity,)).await?;
        lines.check_access(tx, Operation::Write).await?;
        tx.flush().await?;
        // The line still holds its previous ordered quantity here; the base writes the new one
        // after this call. Shrinking reduces the open backorder to what remains; growing adds the
        // delta to it, so a retry with an unchanged quantity adds nothing.
        let rows = tx.query(
            "SELECT l.company_id, m.id, GREATEST($2::numeric - COALESCE(l.qty_delivered, 0), 0),
                    $2::numeric - l.product_uom_qty,
                    COUNT(*) OVER (PARTITION BY l.id)
             FROM sale_order_line l
             JOIN sale_order o ON o.id=l.order_id AND o.company_id=l.company_id
             JOIN sale_stock_delivery_link header ON header.order_id=o.id AND header.company_id=o.company_id
             JOIN sale_stock_delivery_move_link link ON link.sale_line_id=l.id AND link.company_id=l.company_id
             JOIN stock_move root ON root.id=link.move_id AND root.company_id=link.company_id AND root.picking_id=header.picking_id
             JOIN stock_move m ON (m.id=root.id OR m.backorder_root_move_id=root.id) AND m.company_id=l.company_id
             JOIN stock_picking p ON p.id=m.picking_id AND p.company_id=l.company_id AND p.return_id IS NULL
             JOIN stock_location dest ON dest.id=m.location_dest_id AND dest.usage='customer'
             WHERE l.id=ANY($1) AND l.product_uom_qty <> $2 AND o.state='sale' AND NOT o.locked
               AND link.bundle_slot IS NULL AND m.product_id=l.product_id AND m.uom_id=l.product_uom_id
               AND m.state NOT IN ('done','cancel') AND m.is_scrap IS NOT TRUE AND m.origin_returned_move_id IS NULL
             ORDER BY m.picking_id, m.id",
            &[&lines.ids(), &quantity],
        ).await?;
        for row in rows {
            let company = row.try_get(0).map_err(decode)?;
            let movement = row.try_get(1).map_err(decode)?;
            let remaining: Decimal = row.try_get(2).map_err(decode)?;
            let delta: Decimal = row.try_get(3).map_err(decode)?;
            let open: i64 = row.try_get(4).map_err(decode)?;
            let env = delivery_env(lines.env(), company);
            if delta > Decimal::ZERO {
                if open != 1 {
                    return Err(Error::user(
                        "This sales order line has more than one open delivery. Increase it in Inventory instead.",
                    ));
                }
                trade_steps::increase_demand(tx, &env, movement, delta).await?;
            } else {
                trade_steps::reduce_demand(tx, &env, movement, remaining).await?;
            }
        }
        Ok(())
    }
}

#[methods(SaleOrder, addon = "sale_stock")]
impl DirectSalesOrder {
    #[compute(depends = ["state", "company_id"], depends_context = ["uid", "allowed_company_ids"])]
    async fn _compute_direct_delivery_id(
        this: &RecordSet<SaleOrder>,
        tx: &mut Transaction,
        out: &mut Assign<'_, SaleOrder>,
    ) -> Result<()> {
        let links = readable_direct_documents(tx, this.as_records(), DirectLink::FromOrder).await?;
        for (index, link) in links.into_iter().enumerate() {
            out.set(index, DirectSalesOrder::DIRECT_DELIVERY_ID, link)?;
        }
        Ok(())
    }

    #[method(override)]
    async fn write(
        this: &RecordSet<SaleOrder>,
        tx: &mut Transaction,
        vals: RawVals,
        sup: Super,
    ) -> Result<()> {
        let orders = this.as_records();
        if vals.contains("warehouse_id") && !orders.is_empty() {
            orders.check_access(tx, Operation::Write).await?;
            orders.lock_for_update(tx, false).await?;
            tx.flush().await?;
            let frozen = tx
                .query(
                    "SELECT 1 FROM sale_order o WHERE o.id = ANY($1) AND (
                         o.state IS NULL OR o.state NOT IN ('draft', 'sent')
                         OR o.locked IS DISTINCT FROM FALSE OR EXISTS (
                             SELECT 1 FROM sale_stock_delivery_link l WHERE l.order_id = o.id
                         )
                     ) LIMIT 1",
                    &[&orders.ids()],
                )
                .await?;
            if !frozen.is_empty() {
                return Err(Error::user(
                    "The sales warehouse can be changed only on an editable quotation without a delivery.",
                ));
            }
        }
        sup.call(tx, orders, (vals,)).await
    }

    #[method(override)]
    async fn _action_confirm(
        this: &RecordSet<SaleOrder>,
        tx: &mut Transaction,
        sup: Super,
    ) -> Result<()> {
        let orders = this.as_records();
        if orders.is_empty() {
            return sup.call(tx, orders, ()).await;
        }
        for plan in plans(tx, orders).await? {
            plan.create(tx, orders.env()).await?;
        }
        sup.call(tx, orders, ()).await
    }

    #[method(override)]
    async fn _action_cancel(
        this: &RecordSet<SaleOrder>,
        tx: &mut Transaction,
        sup: Super,
    ) -> Result<()> {
        let orders = this.as_records();
        orders.check_access(tx, Operation::Write).await?;
        tx.flush().await?;
        let open = tx.query(
            "SELECT 1 FROM sale_stock_delivery_link l LEFT JOIN stock_warehouse_transfer_stage stage ON stage.root_id=l.picking_id JOIN stock_picking p ON p.id=COALESCE(stage.picking_id,l.picking_id)
             WHERE l.order_id = ANY($1) AND p.state IS DISTINCT FROM 'cancel' LIMIT 1",
            &[&orders.ids()],
        ).await?;
        if !open.is_empty() {
            return Err(Error::user(
                "Cancel the linked transfer in Inventory before cancelling its sales order. Use a return transfer for goods already moved.",
            ));
        }
        sup.call(tx, orders, ()).await
    }

    /// The orders whose Cancel is hidden: those of the base and those with a done transfer, which
    /// the order cannot undo. An open transfer leaves Cancel visible: the refusal of the cancel
    /// step says to cancel the transfer first.
    #[method(override)]
    async fn _cancel_blocked(
        this: &RecordSet<SaleOrder>,
        tx: &mut Transaction,
        sup: Super,
    ) -> Result<Records> {
        let orders = this.as_records();
        let base: Records = sup.call(tx, orders, ()).await?;
        tx.flush().await?;
        let mut blocked: BTreeSet<i64> = base.ids().into_iter().collect();
        for row in tx
            .query(
                "SELECT DISTINCT l.order_id::int8 FROM sale_stock_delivery_link l \
                 LEFT JOIN stock_warehouse_transfer_stage stage ON stage.root_id=l.picking_id JOIN stock_picking p ON p.id=COALESCE(stage.picking_id,l.picking_id) \
                 WHERE l.order_id = ANY($1) AND p.state = 'done'",
                &[&orders.ids()],
            )
            .await?
        {
            blocked.insert(row.try_get::<_, i64>(0).map_err(decode)?);
        }
        orders.browse(blocked)
    }
}

/// The source order of the original transfer, subject to the reader's order access.
#[extend(StockPicking, addon = "sale_stock")]
struct SalesPickingOrigin {
    #[field(
        many2one,
        comodel = "sale.order",
        compute = "_compute_sale_order_id",
        readonly = true,
        copy = false,
        string = "Sales Order"
    )]
    pub sale_order_id: Option<RecId>,
}

#[methods(StockPicking, addon = "sale_stock")]
impl SalesPickingOrigin {
    #[compute(depends = ["company_id"], depends_context = ["uid", "allowed_company_ids"])]
    async fn _compute_sale_order_id(
        this: &RecordSet<StockPicking>,
        tx: &mut Transaction,
        out: &mut Assign<'_, StockPicking>,
    ) -> Result<()> {
        let links =
            readable_direct_documents(tx, this.as_records(), DirectLink::FromPicking).await?;
        for (index, link) in links.into_iter().enumerate() {
            out.set(index, SalesPickingOrigin::SALE_ORDER_ID, link)?;
        }
        Ok(())
    }
}

enum DirectLink {
    FromOrder,
    FromPicking,
}

/// Resolve one immutable document link per input while preserving caller access on both ends.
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
        DirectLink::FromPicking => (&empty, &ids, "sale.order"),
    };
    let mut links = BTreeMap::new();
    if !ids.is_empty() {
        let rows = tx
            .query(
                "SELECT l.order_id, l.picking_id FROM sale_stock_delivery_link l \
             JOIN sale_order o ON o.id=l.order_id AND o.company_id=l.company_id \
             JOIN stock_picking p ON p.id=l.picking_id AND p.company_id=l.company_id \
             WHERE l.order_id=ANY($1) OR l.picking_id=ANY($2)
             UNION
             SELECT l.order_id, m.picking_id FROM stock_move m
             JOIN stock_move root ON root.id=m.backorder_root_move_id AND root.company_id=m.company_id
             JOIN sale_stock_delivery_link l ON l.picking_id=root.picking_id AND l.company_id=m.company_id
             WHERE m.picking_id=ANY($2)
             UNION SELECT l.order_id,stage.picking_id FROM sale_stock_delivery_link l
             JOIN stock_warehouse_transfer_stage stage ON stage.root_id=l.picking_id
             WHERE stage.picking_id=ANY($2)",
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
