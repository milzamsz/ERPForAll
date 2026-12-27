// SPDX-License-Identifier: MIT OR Apache-2.0
//! The private admission and mutation boundary for a direct sale shipment.

use std::collections::{BTreeMap, BTreeSet};

use erp_addon_sale::SaleOrder;
use erp_addon_stock::StockPicking;
use erp_sdk::BigInt;
use erp_sdk::prelude::*;
use erp_sdk::{Context, Env, ErrorKind, FieldOp, Operation};

use super::delivered::{Ordered, lacking, order_lines, ordered};
use super::route::{self, Route};
use erp_addon_stock::trade_steps::{self, Direction, OpenDemand, StageLine};

const DEMAND_ACCESS: &str = "The source records for this sales delivery are not accessible.";

#[model(
    name = "sale.stock.delivery.link",
    description = "Direct Sales Delivery Link",
    rec_name = "order_id",
    company_access = direct(field = "company_id", branch = "exact", empty = "deny"),
    constraints = [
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
    /// The newest transfer of the order that is not cancelled, else the newest, visible to the
    /// order reader. Later backorders are behind the Delivery button.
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
    /// The first move of the slot, when it has one.
    root: Option<i64>,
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

/// What the goods lines of `orders`, or only `chosen` lines, ask for beyond the quantities that
/// are delivered or on an open transfer.
async fn demand(
    tx: &mut Transaction,
    orders: &Records,
    chosen: Option<&BTreeSet<i64>>,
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
    let covered = super::delivered::coverage(tx, &lines).await?;
    let open = |line: i64, slot: Option<i64>, product: i64, quantity: Decimal| {
        let Some(slot) = covered.get(&(line, slot)) else {
            return Ok((None, quantity));
        };
        if slot.product != product {
            return Err(Error::user(
                "This sales order line already moved another product. Add a new line for the other goods.",
            ));
        }
        Ok((Some(slot.root), quantity - slot.quantity))
    };
    let mut items = Vec::new();
    let mut products = BTreeSet::new();
    for row in &rows {
        if let Some(chosen) = chosen
            && !chosen.contains(&row.try_get(0).map_err(decode)?)
        {
            continue;
        }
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
                    let quantity = qty
                        .checked_mul(part.qty)
                        .ok_or_else(|| Error::validation("Bundle delivery quantity overflow."))?;
                    let (root, quantity) = open(line, Some(part.slot), part.product, quantity)?;
                    if quantity <= Decimal::ZERO {
                        continue;
                    }
                    result.entry(order).or_default().push(Demand {
                        line,
                        order,
                        company,
                        product: part.product,
                        unit: part.unit,
                        quantity,
                        slot: Some(part.slot),
                        root,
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
        let (root, quantity) = open(line, None, product, quantity)?;
        if quantity <= Decimal::ZERO {
            continue;
        }
        let unit: Option<i64> = row.try_get(4).map_err(decode)?;
        let demand = Demand {
            slot: None,
            root,
            line,
            order,
            company,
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

/// Admit the contacts of a delivery as the caller, in the `scope` of the order's company: readable,
/// active, and of that company or shared. The shipping contact also tells the customer location.
async fn admit_contacts(
    tx: &mut Transaction,
    scope: &Env,
    company: i64,
    contacts: &[i64],
    shipping: i64,
) -> Result<()> {
    authorize(
        tx,
        scope,
        "res.partner",
        contacts.iter().copied(),
        &["company_id", "active"],
    )
    .await?;
    authorize(
        tx,
        scope,
        "res.partner",
        [shipping],
        &["property_stock_customer"],
    )
    .await?;
    let refused = tx
        .query(
            "SELECT 1 FROM res_partner WHERE id = ANY($1) \
             AND (active IS NOT TRUE OR (company_id IS NOT NULL AND company_id <> $2)) LIMIT 1",
            &[&contacts, &company],
        )
        .await?;
    if !refused.is_empty() {
        return Err(Error::access(DEMAND_ACCESS));
    }
    Ok(())
}

/// One transfer per order for its open demand: at confirmation for all lines, later for the
/// `chosen` ones, from the warehouse that already delivers the order and not in the past.
async fn plans(
    tx: &mut Transaction,
    orders: &Records,
    chosen: Option<&BTreeSet<i64>>,
) -> Result<Vec<Plan>> {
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
    let mut demand = demand(tx, &orders, chosen, limit).await?;
    if demand.is_empty() {
        return Ok(Vec::new());
    }

    let ids: Vec<i64> = demand.keys().copied().collect();
    let rows = tx
        .query(
            "SELECT o.id, o.company_id, o.partner_id, o.partner_shipping_id, \
                    CASE WHEN o.warehouse_id IS NULL AND $2 THEN ( \
                        SELECT t.warehouse_id FROM sale_stock_delivery_link l \
                        JOIN stock_picking p ON p.id = l.picking_id \
                        JOIN stock_picking_type t ON t.id = p.picking_type_id \
                        WHERE l.order_id = o.id ORDER BY l.picking_id DESC LIMIT 1) \
                    ELSE o.warehouse_id END, o.name, \
                    CASE WHEN $2 THEN GREATEST(COALESCE(o.commitment_date, o.date_order), now() AT TIME ZONE 'UTC') \
                    ELSE COALESCE(o.commitment_date, o.date_order) END \
             FROM sale_order o \
             WHERE o.id = ANY($1) AND o.state = 'sale' ORDER BY o.company_id, o.id",
            &[&ids, &chosen.is_some()],
        )
        .await?;
    if rows.len() != ids.len() {
        return Err(Error::invariant(
            "Direct sales deliveries require saved confirmed orders.",
        ));
    }
    let mut result = Vec::new();
    for row in rows {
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
        admit_contacts(tx, &scope, company, &[customer, shipping], shipping).await?;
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

/// A sales order ships from the stock of its warehouse. A product whose route pulls the goods from
/// elsewhere is refused; a route that only buys or puts away received goods does not matter here.
async fn ensure_warehouse_route(
    tx: &mut Transaction,
    scope: &Env,
    company: i64,
    warehouse: i64,
    products: &[i64],
) -> Result<()> {
    let rows = tx
        .query(
            "SELECT p.id, r.id FROM product_product p JOIN product_template t ON t.id = p.product_tmpl_id \
             JOIN product_category c ON c.id = t.categ_id CROSS JOIN stock_route r \
             WHERE p.id = ANY($1) AND r.active AND (r.company_id IS NULL OR r.company_id = $2) \
               AND (EXISTS (SELECT 1 FROM stock_route_product rp WHERE rp.route_id = r.id AND rp.product_id = t.id) \
                    OR EXISTS (SELECT 1 FROM stock_route_categ rc JOIN product_category ancestor ON ancestor.id = rc.categ_id \
                               WHERE rc.route_id = r.id AND c.parent_path LIKE ancestor.parent_path || '%')) \
               AND NOT EXISTS (SELECT 1 FROM stock_warehouse w WHERE w.id = $3 AND w.delivery_route_id = r.id) \
               AND EXISTS (SELECT 1 FROM stock_rule rule WHERE rule.route_id = r.id AND rule.active \
                           AND rule.action IN ('pull', 'pull_push') \
                           AND (rule.company_id IS NULL OR rule.company_id = $2)) \
             ORDER BY p.id, r.id LIMIT 1",
            &[&products, &company, &warehouse],
        )
        .await?;
    if let Some(row) = rows.first() {
        let mut names = Vec::new();
        for (model, field, id) in [
            ("product.product", "display_name", row.try_get(0)),
            ("stock.route", "name", row.try_get(1)),
        ] {
            let id: i64 = id.map_err(decode)?;
            let record = authorize(tx, scope, model, [id], &[field]).await?;
            match record.cell(tx, field).await.map_err(redact)? {
                Cell::Str(name) => names.push(name),
                other => return Err(Error::invariant(format!("{model} {field} is {other:?}"))),
            }
        }
        return Err(Error::user(format!(
            "'{}' follows the route '{}', which takes the goods from another place. A sales order ships from the stock of its warehouse. Ask Inventory to remove the route from the product and its category.",
            names[0], names[1]
        )));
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
                root: l.root,
            })
            .collect::<Vec<_>>();
        let first: Vec<bool> = self.moves.iter().map(|line| line.root.is_none()).collect();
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
        // linked first: what runs at the confirmation finds the order of the transfer
        tx.execute(
            "INSERT INTO sale_stock_delivery_link (company_id, order_id, picking_id) VALUES ($1, $2, $3)",
            &[&self.company, &self.order, &picking_id],
        ).await?;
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
            "INSERT INTO sale_stock_delivery_move_link (company_id, move_id, sale_line_id, bundle_slot) \
             SELECT $1, move_id, line_id, slot FROM unnest($2::int8[], $3::int8[], $4::int8[], $5::bool[]) \
                 AS link(move_id, line_id, slot, first) WHERE first",
            &[&self.company, &moves, &lines, &slots, &first],
        ).await?;
        crate::delivered::refresh(tx, &env.records("sale.order.line")?.browse(lines)?).await?;
        tx.invalidate_records(&picking, Some(&["sale_order_id", "sale_order_count"]))
            .await?;
        let order = caller.records("sale.order")?.browse([self.order])?;
        tx.invalidate_records(
            &order,
            Some(&["direct_delivery_id", "delivery_count", "delivery_missing"]),
        )
        .await
    }
}

/// Create the transfers of `orders` that [`plans`] finds.
pub(super) async fn deliver(
    tx: &mut Transaction,
    orders: &Records,
    chosen: Option<&BTreeSet<i64>>,
) -> Result<()> {
    if chosen.is_some() {
        // Two users who send the same goods conflict on the order: the second one starts again
        // and sees the transfer of the first.
        tx.execute(
            "UPDATE sale_order SET write_date=write_date WHERE id=ANY($1)",
            &[&orders.ids()],
        )
        .await?;
    }
    for plan in plans(tx, orders, chosen).await? {
        plan.create(tx, orders.env()).await?;
    }
    Ok(())
}

/// Set while an order saves its lines: the order then follows all of them together, so that one
/// save makes at most one new transfer.
#[derive(Default)]
struct SavingLines(bool);

/// Bring the transfers of confirmed orders in line with `lines` that asked for `before`. Less
/// demand reduces the open transfers, the newest first. More demand raises the open transfer; what
/// none can still take gets a transfer of its own. A closed shipment is never revived.
pub(super) async fn follow(
    tx: &mut Transaction,
    env: &Env,
    lines: &[i64],
    before: &BTreeMap<i64, Ordered>,
) -> Result<()> {
    if tx.extension::<SavingLines>().0 {
        return Ok(());
    }
    tx.flush().await?;
    let mut changed = BTreeMap::new();
    let mut started = BTreeSet::new();
    for (id, now) in ordered(tx, lines).await? {
        let was = before
            .get(&id)
            .filter(|was| (was.0, was.1) == (now.0, now.1))
            .map_or(Decimal::ZERO, |was| was.2);
        if now.2 != was {
            changed.insert(id, (now.2, now.2 > was));
        }
        if was.is_zero() {
            started.insert(id);
        }
    }
    if changed.is_empty() {
        return Ok(());
    }
    let ids: Vec<i64> = changed.keys().copied().collect();
    let covered = super::delivered::coverage(tx, &ids).await?;
    let excess = changed
        .into_iter()
        .map(|(line, (quantity, raised))| {
            let covered = covered
                .get(&(line, None))
                .map_or(Decimal::ZERO, |c| c.quantity);
            (line, covered - quantity, raised)
        })
        .filter(|(_, excess, raised)| (*excess < Decimal::ZERO) == *raised)
        .map(|(line, excess, _)| (line, excess))
        .collect();
    let open = tx
        .query(
            "SELECT m.company_id, l.id, m.id, m.product_uom_qty
             FROM sale_order_line l
             JOIN sale_stock_delivery_move_link link ON link.sale_line_id=l.id AND link.company_id=l.company_id
             JOIN stock_move m ON (m.id=link.move_id OR m.backorder_root_move_id=link.move_id) AND m.company_id=l.company_id
             JOIN stock_picking p ON p.id=m.picking_id AND p.company_id=l.company_id AND p.return_id IS NULL
             JOIN stock_location dest ON dest.id=m.location_dest_id AND dest.usage='customer'
             WHERE l.id=ANY($1) AND link.bundle_slot IS NULL AND m.product_id=l.product_id AND m.uom_id=l.product_uom_id
               AND m.state NOT IN ('done','cancel') AND m.is_scrap IS NOT TRUE AND m.origin_returned_move_id IS NULL
             ORDER BY m.id DESC",
            &[&ids],
        )
        .await?
        .iter()
        .map(|row| {
            Ok(OpenDemand {
                company: row.try_get(0).map_err(decode)?,
                line: row.try_get(1).map_err(decode)?,
                movement: row.try_get(2).map_err(decode)?,
                quantity: row.try_get(3).map_err(decode)?,
            })
        })
        .collect::<Result<Vec<_>>>()?;
    let uncovered =
        trade_steps::settle_demand(tx, |company| delivery_env(env, company), excess, &open).await?;
    let mut missing = BTreeMap::new();
    for (line, order, placed) in lacking(tx, &uncovered).await? {
        if placed {
            missing.insert(line, order);
        } else if started.contains(&line) {
            return Err(Error::user(
                "This confirmed order has no warehouse to deliver goods from. Create a new quotation for these goods and choose its warehouse.",
            ));
        }
    }
    if missing.is_empty() {
        return Ok(());
    }
    let orders: BTreeSet<i64> = missing.values().copied().collect();
    deliver(
        tx,
        &env.records("sale.order")?.browse(orders)?,
        Some(&missing.into_keys().collect()),
    )
    .await
}

/// The confirmed orders of `ids`: company, delivery address and promised date.
async fn promises(
    tx: &mut Transaction,
    ids: &[i64],
) -> Result<BTreeMap<i64, (i64, Option<i64>, Option<DateTime>)>> {
    tx.query(
        "SELECT id,company_id,partner_shipping_id,commitment_date FROM sale_order
         WHERE id=ANY($1) AND state='sale'",
        &[&ids],
    )
    .await?
    .iter()
    .map(|row| {
        Ok((
            row.try_get(0).map_err(decode)?,
            (
                row.try_get(1).map_err(decode)?,
                row.try_get(2).map_err(decode)?,
                row.try_get(3).map_err(decode)?,
            ),
        ))
    })
    .collect()
}

/// Give the open transfers of `order` its new delivery address and promised date. Finished
/// transfers keep the ones they were sent with. A new address is admitted as at confirmation.
async fn redirect(
    tx: &mut Transaction,
    caller: &Env,
    order: i64,
    company: i64,
    address: Option<(i64, Option<i64>)>,
    scheduled: Option<DateTime>,
) -> Result<()> {
    let open = tx
        .query(
            &format!(
                "SELECT p.id FROM ({}) l(order_id,picking_id) JOIN stock_picking p ON p.id=l.picking_id
                 WHERE p.company_id=$2 AND p.state IS DISTINCT FROM 'done' AND p.state IS DISTINCT FROM 'cancel'
                 ORDER BY p.id",
                super::delivery_buttons::ORDER_PICKINGS
            ),
            &[&[order].as_slice(), &company],
        )
        .await?
        .iter()
        .map(|row| row.try_get(0).map_err(decode))
        .collect::<Result<Vec<i64>>>()?;
    if open.is_empty() {
        return Ok(());
    }
    let env = delivery_env(caller, company);
    let mut common = RawVals::new();
    if let Some((shipping, was)) = address {
        let scope = company_scope(caller, company);
        admit_contacts(tx, &scope, company, &[shipping], shipping).await?;
        let place = env
            .records("res.partner")?
            .browse([shipping])?
            .cell(tx, "property_stock_customer")
            .await?;
        let before = match was {
            Some(was) => {
                env.records("res.partner")?
                    .browse([was])?
                    .cell(tx, "property_stock_customer")
                    .await?
            }
            None => Cell::Null,
        };
        let place = match place {
            Cell::Id(place) => Some(place),
            _ => None,
        };
        if place
            != match before {
                Cell::Id(before) => Some(before),
                _ => None,
            }
        {
            let elsewhere = tx
                .query(
                    "SELECT p.name FROM stock_picking p JOIN stock_picking_type t ON t.id=p.picking_type_id
                     WHERE p.id=ANY($1) AND t.code='outgoing'
                       AND p.location_dest_id IS DISTINCT FROM COALESCE($2,t.default_location_dest_id) ORDER BY p.id LIMIT 1",
                    &[&open, &place],
                )
                .await?;
            if let Some(row) = elsewhere.first() {
                let name: Option<String> = row.try_get(0).map_err(decode)?;
                return Err(Error::user(format!(
                    "The new delivery address uses another customer location than the open transfer {}. Cancel that transfer in Inventory, change the address, then use Create Delivery.",
                    name.unwrap_or_default()
                )));
            }
        }
        common = common.set_cell("partner_id", Cell::Id(shipping));
    }
    let moves = tx
        .query(
            "SELECT id FROM stock_move WHERE picking_id=ANY($1) AND state NOT IN ('done','cancel') ORDER BY id",
            &[&open],
        )
        .await?
        .iter()
        .map(|row| row.try_get(0).map_err(decode))
        .collect::<Result<Vec<i64>>>()?;
    let (mut transfer, mut movement) = (common.clone(), common);
    if let Some(scheduled) = scheduled {
        transfer = transfer.set_cell("scheduled_date", Cell::DateTime(scheduled));
        movement = movement.set_cell("date", Cell::DateTime(scheduled));
    }
    env.records("stock.picking")?
        .browse(open)?
        .write(tx, transfer)
        .await?;
    env.records("stock.move")?
        .browse(moves)?
        .write(tx, movement)
        .await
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
                             SELECT 1 FROM sale_stock_delivery_link l JOIN stock_picking p ON p.id = l.picking_id
                             WHERE l.order_id = o.id AND p.state IS DISTINCT FROM 'cancel'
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
        let lines = vals.commands("order_line").is_some();
        let promise = vals.contains("partner_shipping_id") || vals.contains("commitment_date");
        if orders.is_empty() || !(lines || promise) {
            return sup.call(tx, orders, (vals,)).await;
        }
        orders.check_access(tx, Operation::Write).await?;
        tx.flush().await?;
        let before = promises(tx, &orders.ids()).await?;
        if before.is_empty() {
            return sup.call(tx, orders, (vals,)).await;
        }
        let ids: Vec<i64> = before.keys().copied().collect();
        tx.savepoint(async |tx| {
            let known = order_lines(tx, &ids).await?;
            let asked = ordered(tx, &known).await?;
            let nested = std::mem::replace(&mut tx.extension::<SavingLines>().0, true);
            let saved: Result<()> = sup.call(tx, orders, (vals,)).await;
            tx.extension::<SavingLines>().0 = nested;
            saved?;
            tx.flush().await?;
            for (order, (company, shipping, promised)) in promises(tx, &ids).await? {
                let (_, was, promised_before) = before[&order];
                let address = shipping
                    .filter(|_| shipping != was)
                    .map(|shipping| (shipping, was));
                let scheduled = promised.filter(|_| promised != promised_before);
                if address.is_some() || scheduled.is_some() {
                    redirect(tx, orders.env(), order, company, address, scheduled).await?;
                }
            }
            if lines {
                let known = order_lines(tx, &ids).await?;
                follow(tx, orders.env(), &known, &asked).await?;
            }
            Ok(())
        })
        .await
    }

    /// The order starts over: its lines leave the cancelled transfers, which stay with the order,
    /// and the next confirmation creates a new one.
    #[method(override)]
    async fn action_draft(
        this: &RecordSet<SaleOrder>,
        tx: &mut Transaction,
        sup: Super,
    ) -> Result<()> {
        let orders = this.as_records();
        let () = sup.call(tx, orders, ()).await?;
        tx.flush().await?;
        let lines = order_lines(tx, &orders.ids()).await?;
        super::delivered::release(tx, &orders.env().records("sale.order.line")?.browse(lines)?)
            .await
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
        deliver(tx, orders, None).await?;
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

/// Resolve one document link per input while preserving caller access on both ends: for an order
/// its newest transfer that is not cancelled, else the newest.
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
                "SELECT l.order_id, l.picking_id, p.state IS NOT DISTINCT FROM 'cancel' AS cancelled \
             FROM sale_stock_delivery_link l \
             JOIN sale_order o ON o.id=l.order_id AND o.company_id=l.company_id \
             JOIN stock_picking p ON p.id=l.picking_id AND p.company_id=l.company_id \
             WHERE l.order_id=ANY($1) OR l.picking_id=ANY($2)
             UNION
             SELECT l.order_id, m.picking_id, FALSE FROM stock_move m
             JOIN stock_move root ON root.id=m.backorder_root_move_id AND root.company_id=m.company_id
             JOIN sale_stock_delivery_link l ON l.picking_id=root.picking_id AND l.company_id=m.company_id
             WHERE m.picking_id=ANY($2)
             UNION SELECT l.order_id,stage.picking_id,FALSE FROM sale_stock_delivery_link l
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
