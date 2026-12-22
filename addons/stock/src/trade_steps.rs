// SPDX-License-Identifier: MIT OR Apache-2.0
//! Native internal transfers belonging to an inbound receipt or outbound delivery.
//! Membership is created only by the order bridges and copied by the native backorder split.
use erp_sdk::Env;
use erp_sdk::prelude::*;
use std::collections::BTreeMap;

#[model(name = "stock.warehouse.transfer.stage", description = "Warehouse Transfer Stage",
    rec_name = "picking_id", company_access = parent(edge = "picking_id"), constraints = [
        ("_picking", "UNIQUE (picking_id)", "A transfer belongs to one warehouse operation."),
        ("_step", "CHECK (step BETWEEN 1 AND 3)", "A warehouse operation has one to three steps.")
    ])]
struct WarehouseTransferStage {
    #[field(
        many2one,
        comodel = "stock.picking",
        required = true,
        ondelete = "cascade",
        index = true
    )]
    root_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "stock.picking",
        required = true,
        ondelete = "cascade"
    )]
    picking_id: Option<RecId>,
    #[field(integer, required = true)]
    step: i32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    Incoming,
    Outgoing,
}

/// All fields are identities from the warehouse's own company-checked topology.
pub struct InternalStep {
    operation: i64,
    source: i64,
    destination: i64,
}

fn roles(direction: Direction, steps: &str) -> Result<&'static [&'static str]> {
    match (direction, steps) {
        (Direction::Incoming, "one_step") | (Direction::Outgoing, "ship_only") => Ok(&[]),
        (Direction::Incoming, "two_steps") => Ok(&["store_type_id"]),
        (Direction::Incoming, "three_steps") => Ok(&["qc_type_id", "store_type_id"]),
        (Direction::Outgoing, "pick_ship") => Ok(&["pick_type_id"]),
        (Direction::Outgoing, "pick_pack_ship") => Ok(&["pick_type_id", "pack_type_id"]),
        _ => Err(Error::validation(
            "Unknown warehouse receiving or shipping policy.",
        )),
    }
}

fn decode(e: impl std::error::Error + Send + Sync + 'static) -> Error {
    Error::db("Could not read the warehouse operation stages.").with_source(e)
}

/// Resolve only generated internal operation types, verifying that their contiguous locations
/// connect the company stock bin to the receiving/shipping dock. Caller checks permissions on
/// the external order, primary operation and endpoints before creating any document.
pub async fn resolve(
    tx: &mut Transaction,
    warehouse: i64,
    company: i64,
    direction: Direction,
    policy: &str,
    stock: i64,
    dock: i64,
) -> Result<Vec<InternalStep>> {
    let roles = roles(direction, policy)?;
    let (mut expected, end) = match direction {
        Direction::Incoming => (dock, stock),
        Direction::Outgoing => (stock, dock),
    };
    let mut steps = Vec::with_capacity(roles.len());
    let err = || {
        Error::user(
            "The warehouse's active internal operation types must connect its stock location and dock in the configured step order.",
        )
    };
    for &role in roles {
        let rows=tx.query("SELECT t.id, s.id, d.id FROM stock_picking_type t
            JOIN stock_location s ON s.id=t.default_location_src_id AND s.company_id=t.company_id AND s.usage='internal' AND s.active
            JOIN stock_location d ON d.id=t.default_location_dest_id AND d.company_id=t.company_id AND d.usage='internal' AND d.active
            WHERE t.generated_warehouse_id=$1 AND t.warehouse_id=$1 AND t.company_id=$2
                AND t.generated_addon='stock' AND t.generated_role=$3 AND t.active AND t.code='internal' AND s.id=$4 AND d.id<>s.id",
            &[&warehouse,&company,&role,&expected]).await?;
        let [r] = rows.as_slice() else {
            return Err(err());
        };
        let step = InternalStep {
            operation: r.try_get(0).map_err(decode)?,
            source: r.try_get(1).map_err(decode)?,
            destination: r.try_get(2).map_err(decode)?,
        };
        expected = step.destination;
        steps.push(step);
    }
    if expected != end {
        return Err(err());
    }
    Ok(steps)
}

impl InternalStep {
    pub fn ids(&self) -> (i64, i64, i64) {
        (self.operation, self.source, self.destination)
    }
}

pub struct StageLine {
    pub product: i64,
    pub unit: Option<i64>,
    pub quantity: Decimal,
    pub scheduled: DateTime,
}

/// Confirm an external trade transfer and its internal stages in the same transaction.
/// A single transfer per stage groups every order line, including repeated SKUs or kit slots.
#[allow(clippy::too_many_arguments)]
pub async fn confirm(
    tx: &mut Transaction,
    primary: &Records,
    moves: &[i64],
    company: i64,
    warehouse: i64,
    direction: Direction,
    steps: &[InternalStep],
    lines: &[StageLine],
    partner: i64,
    origin: &str,
    scheduled: DateTime,
) -> Result<()> {
    if steps.is_empty() {
        return primary.call(tx, "action_confirm", ()).await;
    }
    if lines.len() != moves.len() || lines.is_empty() {
        return Err(Error::invariant(
            "Warehouse movement and demand counts differ.",
        ));
    }
    // The bridges have admitted all order lines; the elevated writes are restricted to the
    // generated warehouse stages above. A purchase-only actor never gains editable internal work.
    let env: Env = primary.env().without_default_overrides().sudo(true);
    let root = primary.ensure_one()?.int()?;
    let mut chain = Vec::with_capacity(steps.len() + 1);
    for step in steps {
        let common = RawVals::new()
            .set_cell("company_id", Cell::Id(company))
            .set_cell("origin", Cell::Str(origin.into()))
            .set_cell("partner_id", Cell::Id(partner))
            .set_cell("picking_type_id", Cell::Id(step.operation))
            .set_cell("location_id", Cell::Id(step.source))
            .set_cell("location_dest_id", Cell::Id(step.destination));
        let picking = env
            .records("stock.picking")?
            .create(
                tx,
                vec![
                    common
                        .clone()
                        .set_cell("scheduled_date", Cell::DateTime(scheduled)),
                ],
            )
            .await?;
        let id = picking.ensure_one()?.int()?;
        let values = lines
            .iter()
            .map(|l| {
                let vals = common
                    .clone()
                    .set_cell("picking_id", Cell::Id(id))
                    .set_cell("warehouse_id", Cell::Id(warehouse))
                    .set_cell("product_id", Cell::Id(l.product))
                    .set_cell("product_uom_qty", Cell::Decimal(l.quantity))
                    .set_cell("date", Cell::DateTime(l.scheduled));
                match l.unit {
                    Some(unit) => vals.set_cell("uom_id", Cell::Id(unit)),
                    None => vals,
                }
            })
            .collect();
        let ids = env.records("stock.move")?.create(tx, values).await?.ids();
        if ids.len() != moves.len() {
            return Err(Error::invariant("Warehouse stage lost a demand line."));
        }
        chain.push((id, ids));
    }
    match direction {
        Direction::Incoming => chain.insert(0, (root, moves.to_vec())),
        Direction::Outgoing => chain.push((root, moves.to_vec())),
    }
    for pair in chain.windows(2) {
        tx.execute("INSERT INTO stock_move_move_rel (move_orig_id,move_dest_id) SELECT * FROM unnest($1::bigint[],$2::bigint[])",&[&pair[0].1,&pair[1].1]).await?;
    }
    let pickings = chain.iter().map(|v| v.0).collect::<Vec<_>>();
    tx.execute("INSERT INTO stock_warehouse_transfer_stage (root_id,picking_id,step) SELECT $1,id,n::integer FROM unnest($2::bigint[]) WITH ORDINALITY x(id,n)",&[&root,&pickings]).await?;
    for id in pickings {
        if id == root {
            primary.call::<(), ()>(tx, "action_confirm", ()).await?;
        } else {
            env.records("stock.picking")?
                .browse([id])?
                .call::<(), ()>(tx, "action_confirm", ())
                .await?;
        }
    }
    Ok(())
}

// Supply is identified by the physical destination of a completed upstream line.
// Sibling backorders consume from the same finite lot/package/owner allocation.
pub(crate) type SupplyKey = (i64, Option<i64>, Option<i64>, Option<i64>);
type Supplies = BTreeMap<i64, BTreeMap<SupplyKey, Decimal>>;

pub(crate) async fn supply(
    tx: &mut Transaction,
    ids: &[i64],
    include_open: bool,
) -> Result<Supplies> {
    let mut result = Supplies::new();
    let rows = tx.query("WITH wanted AS (
        SELECT d.id,d.company_id,d.product_id,stage.root_id AS operation,stage.step, COALESCE(d.backorder_root_move_id,d.id) AS root
        FROM stock_move d JOIN stock_warehouse_transfer_stage stage ON stage.picking_id=d.picking_id
        WHERE d.id=ANY($1) AND stage.step>1
    ), quantities AS (
        SELECT w.id,l.location_dest_id AS loc,l.lot_id,l.result_package_id AS package,l.owner_id,l.quantity_product_uom AS qty
        FROM wanted w JOIN stock_move_move_rel r ON r.move_dest_id=w.id
        JOIN stock_move o ON o.id=r.move_orig_id AND o.state='done' AND o.company_id=w.company_id AND o.product_id=w.product_id
        JOIN stock_warehouse_transfer_stage preceding ON preceding.picking_id=o.picking_id AND preceding.root_id=w.operation AND preceding.step=w.step-1
        JOIN stock_move_line l ON l.move_id=o.id AND l.membership='done' AND l.active
        UNION ALL
        SELECT w.id,l.location_id,l.lot_id,l.package_id,l.owner_id,-l.quantity_product_uom
        FROM wanted w JOIN stock_move sibling ON (sibling.id=w.root OR sibling.backorder_root_move_id=w.root)
        JOIN stock_move_line l ON l.move_id=sibling.id AND l.active AND
            (l.membership='done' OR ($2 AND l.membership='open'))
    )
    SELECT w.id,q.loc,q.lot_id,q.package,q.owner_id,COALESCE(sum(q.qty),0)
    FROM wanted w LEFT JOIN quantities q ON q.id=w.id
    GROUP BY w.id,q.loc,q.lot_id,q.package,q.owner_id",&[&ids,&include_open]).await?;
    for row in rows {
        let id: i64 = row.try_get(0).map_err(decode)?;
        let locations = result.entry(id).or_default();
        if let Some(loc) = row.try_get::<_, Option<i64>>(1).map_err(decode)? {
            locations.insert(
                (
                    loc,
                    row.try_get(2).map_err(decode)?,
                    row.try_get(3).map_err(decode)?,
                    row.try_get(4).map_err(decode)?,
                ),
                row.try_get(5).map_err(decode)?,
            );
        }
    }
    Ok(result)
}

pub(crate) async fn guard_ready(tx: &mut Transaction, pickings: &[i64]) -> Result<()> {
    let pending=tx.query("SELECT 1 FROM stock_move d JOIN stock_warehouse_transfer_stage stage ON stage.picking_id=d.picking_id
        JOIN stock_move_move_rel r ON r.move_dest_id=d.id JOIN stock_move o ON o.id=r.move_orig_id
        WHERE d.picking_id=ANY($1) AND d.state NOT IN ('done','cancel') AND o.state NOT IN ('done','cancel') LIMIT 1",&[&pickings]).await?;
    if !pending.is_empty() {
        return Err(Error::user(
            "Complete the preceding warehouse transfer and its backorders before validating this step.",
        ));
    }
    Ok(())
}

pub(crate) async fn guard_lines(tx: &mut Transaction, moves: &[i64], lines: &[i64]) -> Result<()> {
    let available = supply(tx, moves, false).await?;
    if available.is_empty() {
        return Ok(());
    }
    let usage = tx.query(
        "SELECT move_id,location_id,lot_id,package_id,owner_id,SUM(quantity_product_uom)
         FROM stock_move_line WHERE id=ANY($1) GROUP BY move_id,location_id,lot_id,package_id,owner_id",
        &[&lines],
    ).await?;
    for row in usage {
        let id: i64 = row.try_get(0).map_err(decode)?;
        let Some(slots) = available.get(&id) else {
            continue;
        };
        let key = (
            row.try_get(1).map_err(decode)?,
            row.try_get(2).map_err(decode)?,
            row.try_get(3).map_err(decode)?,
            row.try_get(4).map_err(decode)?,
        );
        let qty: Decimal = row.try_get(5).map_err(decode)?;
        if qty > slots.get(&key).copied().unwrap_or_default() {
            return Err(Error::user(
                "This quantity, lot, package or owner was not supplied by the preceding warehouse step.",
            ));
        }
    }
    Ok(())
}

/// Additional products would have no matching movement in the other stages or the order.
pub(crate) async fn guard_new_demand(tx: &mut Transaction, pickings: &[i64]) -> Result<()> {
    if !pickings.is_empty()
        && !tx
            .query(
                "SELECT 1 FROM stock_warehouse_transfer_stage WHERE picking_id=ANY($1) LIMIT 1",
                &[&pickings],
            )
            .await?
            .is_empty()
    {
        return Err(Error::user(
            "This transfer belongs to a staged order. Use its existing product lines or create a separate transfer for other goods.",
        ));
    }
    Ok(())
}

/// Reduce a single open order move in its own unit. Keep other moves on the same
/// transfer intact, including their reservations. Never unpick warehouse work.
pub async fn reduce_demand(
    tx: &mut Transaction,
    env: &Env,
    id: i64,
    remaining: Decimal,
) -> Result<()> {
    let movement = env.records("stock.move")?.browse([id])?;
    movement.check_access(tx, erp_sdk::Operation::Write).await?;
    tx.flush().await?;
    let roots = crate::move_counters::lock_move_roots(tx, &[id], &[]).await?;
    guard_ready(tx, &roots).await?;
    env.records("stock.picking")?
        .browse(roots)?
        .check_access(tx, erp_sdk::Operation::Write)
        .await?;
    let rows = tx.query(
        "SELECT product_uom_qty, quantity, picked OR EXISTS (
             SELECT 1 FROM stock_move_line l WHERE l.move_id=m.id AND l.active AND l.membership='open' AND l.picked
         ) FROM stock_move m WHERE m.id=$1 AND m.state NOT IN ('done','cancel')",
        &[&id],
    ).await?;
    let row = rows
        .first()
        .ok_or_else(|| Error::user("The transfer changed. Refresh the order and try again."))?;
    let demand: Decimal = row.try_get(0).map_err(decode)?;
    if remaining >= demand {
        return Ok(());
    }
    let reserved: Decimal = row.try_get(1).map_err(decode)?;
    let picked: bool = row.try_get(2).map_err(decode)?;
    if picked && reserved > remaining {
        return Err(Error::user(
            "Unpick the excess quantity in Inventory before reducing this order.",
        ));
    }
    if remaining.is_zero() {
        return crate::picking_flow::cancel_moves(&movement, tx, &[id]).await;
    }
    if reserved > remaining {
        crate::reservation::unreserve_moves(&movement, tx, &[id]).await?;
    }
    movement
        .write(
            tx,
            RawVals::new().set_cell("product_uom_qty", Cell::Decimal(remaining)),
        )
        .await?;
    if reserved > remaining {
        crate::reservation::assign_moves(&movement, tx, &[id]).await?;
    }
    Ok(())
}

/// Raise a single open order move by `delta` in its own unit, under the same lock and checks as
/// [`reduce_demand`]. The demand is re-read under the lock. Only the demand grows: units already
/// reserved stay reserved. The new units reserve from free stock only when the warehouse
/// reservation policy reserves this move now, the same rule confirmation applies; a manual or
/// by-date move leaves them unreserved until its reservation.
pub async fn increase_demand(
    tx: &mut Transaction,
    env: &Env,
    id: i64,
    delta: Decimal,
) -> Result<()> {
    let movement = env.records("stock.move")?.browse([id])?;
    movement.check_access(tx, erp_sdk::Operation::Write).await?;
    tx.flush().await?;
    let roots = crate::move_counters::lock_move_roots(tx, &[id], &[]).await?;
    guard_ready(tx, &roots).await?;
    env.records("stock.picking")?
        .browse(roots)?
        .check_access(tx, erp_sdk::Operation::Write)
        .await?;
    let rows = tx
        .query(
            "SELECT product_uom_qty FROM stock_move m WHERE m.id=$1 AND m.state NOT IN ('done','cancel')",
            &[&id],
        )
        .await?;
    let row = rows
        .first()
        .ok_or_else(|| Error::user("The transfer changed. Refresh the order and try again."))?;
    let demand: Decimal = row.try_get(0).map_err(decode)?;
    movement
        .write(
            tx,
            RawVals::new().set_cell("product_uom_qty", Cell::Decimal(demand + delta)),
        )
        .await?;
    let reserving = crate::confirm::reserving_now(&movement, tx, &[id]).await?;
    crate::reservation::assign_moves(&movement, tx, &reserving).await
}

/// A short-closed upstream step limits downstream demand to what actually arrived. A zero
/// supply cancels just that demand, which may in turn remove demand on the next step.
pub(crate) async fn settle_short_supply(
    records: &Records,
    tx: &mut Transaction,
    origins: &[i64],
) -> Result<Vec<i64>> {
    let mut settled = origins.to_vec();
    let mut frontier = origins.to_vec();
    while !frontier.is_empty() {
        let rows=tx.query("WITH downstream AS (
            SELECT DISTINCT d.id,d.product_uom_qty FROM stock_move d
            JOIN stock_warehouse_transfer_stage s ON s.picking_id=d.picking_id
            JOIN stock_move_move_rel r ON r.move_dest_id=d.id WHERE r.move_orig_id=ANY($1) AND d.state='waiting'
        ) SELECT d.id,GREATEST(SUM(o.quantity) FILTER(WHERE o.state='done'),0) AS supplied
          FROM downstream d JOIN stock_move_move_rel r ON r.move_dest_id=d.id JOIN stock_move o ON o.id=r.move_orig_id
          GROUP BY d.id,d.product_uom_qty HAVING bool_and(o.state IN ('done','cancel'))
            AND GREATEST(SUM(o.quantity) FILTER(WHERE o.state='done'),0)<d.product_uom_qty ORDER BY d.id",
            &[&frontier]).await?;
        frontier.clear();
        for row in rows {
            let id: i64 = row.try_get(0).map_err(decode)?;
            let qty: Decimal = row.try_get(1).map_err(decode)?;
            let model = records
                .env()
                .without_default_overrides()
                .sudo(true)
                .records("stock.move")?
                .browse([id])?;
            let roots = crate::move_counters::lock_move_roots(tx, &[id], &[]).await?;
            model
                .write(
                    tx,
                    RawVals::new().set_cell("product_uom_qty", Cell::Decimal(qty)),
                )
                .await?;
            if qty.is_zero() {
                tx.execute("UPDATE stock_move SET state='cancel' WHERE id=$1 AND state NOT IN ('done','cancel')",&[&id]).await?;
                model.modified_external(tx, &["state"]).await?;
                crate::move_counters::notify_pickings(records, tx, &roots).await?;
                frontier.push(id);
                settled.push(id);
            }
        }
    }
    Ok(settled)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn warehouse_internal_operations_follow_material_flow() {
        assert_eq!(
            roles(Direction::Incoming, "three_steps").unwrap(),
            &["qc_type_id", "store_type_id"]
        );
        assert_eq!(
            roles(Direction::Outgoing, "pick_pack_ship").unwrap(),
            &["pick_type_id", "pack_type_id"]
        );
        assert_eq!(
            roles(Direction::Incoming, "two_steps").unwrap(),
            &["store_type_id"]
        );
        assert_eq!(
            roles(Direction::Outgoing, "pick_ship").unwrap(),
            &["pick_type_id"]
        );
        assert!(roles(Direction::Incoming, "pick_ship").is_err());
        assert!(roles(Direction::Outgoing, "ship_only").unwrap().is_empty());
    }
}
