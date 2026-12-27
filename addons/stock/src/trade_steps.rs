// SPDX-License-Identifier: MIT OR Apache-2.0
//! Native internal transfers belonging to an inbound receipt or outbound delivery.
//! Membership is created only by the order bridges and copied by the native backorder split.
use erp_sdk::Env;
use erp_sdk::prelude::*;
use std::collections::BTreeMap;

// What the preceding warehouse step brought for the move `m` and its finished siblings did not
// take yet, in the unit of the move; zero outside the later steps. Later demand of the same order
// line has its own operation, so its moves are no siblings here.
macro_rules! arrived {
    () => {
        "COALESCE((SELECT sum(moved.quantity) FROM stock_warehouse_transfer_stage own \
           CROSS JOIN LATERAL ( \
             SELECT o.quantity FROM stock_move_move_rel r \
               JOIN stock_move o ON o.id = r.move_orig_id AND o.state = 'done' \
               WHERE r.move_dest_id = m.id \
             UNION ALL SELECT -taken.quantity FROM stock_move taken \
               JOIN stock_warehouse_transfer_stage used ON used.picking_id = taken.picking_id \
                 AND used.root_id = own.root_id \
               WHERE taken.state = 'done' AND (taken.id = m.backorder_root_move_id \
                 OR taken.backorder_root_move_id = COALESCE(m.backorder_root_move_id, m.id)) \
           ) moved WHERE own.picking_id = m.picking_id AND own.step > 1), 0)"
    };
}
pub(crate) use arrived;
/// [`arrived`] for the statements of other addons.
pub const ARRIVED: &str = arrived!();

// An open move still brings goods for the move `m`, and nothing it could work with is there.
macro_rules! awaits_goods {
    () => {
        concat!(
            "(EXISTS (SELECT 1 FROM stock_move_move_rel r JOIN stock_move o ON o.id = r.move_orig_id \
               WHERE r.move_dest_id = m.id AND o.product_uom_qty > 0 \
                 AND o.state NOT IN ('done', 'cancel')) AND ",
            $crate::trade_steps::arrived!(),
            " <= 0)"
        )
    };
}
pub(crate) use awaits_goods;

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
    /// The first move of the order line when this is later demand of it: every reader then finds
    /// the new move with the first one, as it finds a backorder.
    pub root: Option<i64>,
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
    partner: impl Into<Option<i64>>,
    origin: &str,
    scheduled: DateTime,
) -> Result<()> {
    if lines.len() != moves.len() || lines.is_empty() {
        return Err(Error::invariant(
            "Warehouse movement and demand counts differ.",
        ));
    }
    let (later, roots): (Vec<i64>, Vec<i64>) = moves
        .iter()
        .zip(lines)
        .filter_map(|(id, line)| line.root.map(|root| (*id, root)))
        .unzip();
    if !later.is_empty() {
        tx.flush().await?;
        tx.execute(
            "UPDATE stock_move m SET backorder_root_move_id=pair.root
             FROM unnest($1::bigint[],$2::bigint[]) AS pair(id,root) WHERE m.id=pair.id",
            &[&later, &roots],
        )
        .await?;
        tx.invalidate_model("stock.move", Some(&["backorder_root_move_id"]))
            .await?;
    }
    if steps.is_empty() {
        return primary.call(tx, "action_confirm", ()).await;
    }
    // The bridges have admitted all order lines; the elevated writes are restricted to the
    // generated warehouse stages above. A purchase-only actor never gains editable internal work.
    let env: Env = primary.env().without_default_overrides().sudo(true);
    let partner = partner.into().map_or(Cell::Null, Cell::Id);
    let root = primary.ensure_one()?.int()?;
    let mut chain = Vec::with_capacity(steps.len() + 1);
    for step in steps {
        let common = RawVals::new()
            .set_cell("company_id", Cell::Id(company))
            .set_cell("origin", Cell::Str(origin.into()))
            .set_cell("partner_id", partner.clone())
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
// Sibling backorders consume from the same finite lot/package/owner allocation. Later demand of
// the same order line has its own operation, so its siblings there take nothing from this one.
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
        JOIN stock_warehouse_transfer_stage used ON used.picking_id=sibling.picking_id AND used.root_id=w.operation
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

macro_rules! all_wait {
    ($by:literal) => {
        concat!(
            "SELECT 1 FROM stock_move m \
             JOIN stock_warehouse_transfer_stage stage ON stage.picking_id = m.picking_id \
               AND stage.step > 1 \
             WHERE ",
            $by,
            " = ANY($1) AND m.state NOT IN ('done', 'cancel') GROUP BY ",
            $by,
            " HAVING bool_and(",
            awaits_goods!(),
            ") LIMIT 1"
        )
    };
}
/// Transfers of `$1` for which the preceding warehouse step brought nothing yet.
pub(crate) const WAITING_TRANSFERS: &str = all_wait!("m.picking_id");
/// Moves of `$1` for which the preceding warehouse step brought nothing yet.
pub(crate) const WAITING_MOVES: &str = all_wait!("m.id");

/// Refuse work on the records `ids` when `waiting` finds one that has nothing to work with.
pub(crate) async fn guard_ready(tx: &mut Transaction, waiting: &str, ids: &[i64]) -> Result<()> {
    if !tx.query(waiting, &[&ids]).await?.is_empty() {
        return Err(Error::user(
            "Complete the preceding warehouse transfer first: it has not brought any goods for this step yet.",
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

/// One move that carries an order line through a step of its warehouse operation.
struct Carrier {
    id: i64,
    step: i32,
    open: bool,
    /// The demand of an open move, else what it moved.
    quantity: Decimal,
    reserved: Decimal,
    picked: bool,
}

/// For each open order move of `ids`, the moves that carry its line through the steps of its
/// warehouse operation, by step and age: the move alone without steps, else the moves linked to
/// it with their backorders. The caller's right on the order moves and their transfers is checked,
/// then all moves are locked together and read under the lock.
async fn carriers(tx: &mut Transaction, env: &Env, ids: &[i64]) -> Result<Vec<Vec<Carrier>>> {
    let own = env.records("stock.move")?.browse(ids.iter().copied())?;
    own.check_access(tx, erp_sdk::Operation::Write).await?;
    tx.flush().await?;
    let mut linked = BTreeMap::<i64, Vec<i64>>::new();
    for row in tx
        .query(
            "WITH RECURSIVE linked(line,id,root) AS (
                 SELECT m.id,m.id,s.root_id FROM stock_move m
                 LEFT JOIN stock_warehouse_transfer_stage s ON s.picking_id=m.picking_id WHERE m.id=ANY($1)
                 UNION
                 SELECT c.line,next.id,c.root FROM linked c
                 CROSS JOIN LATERAL (
                     SELECT r.move_dest_id AS id FROM stock_move_move_rel r WHERE r.move_orig_id=c.id
                     UNION ALL
                     SELECT r.move_orig_id FROM stock_move_move_rel r WHERE r.move_dest_id=c.id
                 ) next
                 JOIN stock_move m ON m.id=next.id
                 JOIN stock_warehouse_transfer_stage s ON s.picking_id=m.picking_id AND s.root_id=c.root
             ) SELECT line,id FROM linked",
            &[&ids],
        )
        .await?
    {
        linked
            .entry(row.try_get(0).map_err(decode)?)
            .or_default()
            .push(row.try_get(1).map_err(decode)?);
    }
    let mut all: Vec<i64> = linked.values().flatten().copied().collect();
    all.sort_unstable();
    all.dedup();
    crate::move_counters::lock_move_roots(tx, &all, &[]).await?;
    let mut chains = Vec::with_capacity(ids.len());
    let mut pickings = Vec::with_capacity(ids.len());
    for id in ids {
        let mut chain = Vec::new();
        let mut transfer = None;
        for row in tx
            .query(
                "SELECT m.id, COALESCE(s.step,1), m.state NOT IN ('done','cancel'),
                        CASE m.state WHEN 'done' THEN m.quantity WHEN 'cancel' THEN 0 ELSE m.product_uom_qty END,
                        m.quantity, m.picked OR EXISTS (
                            SELECT 1 FROM stock_move_line l WHERE l.move_id=m.id AND l.active
                              AND l.membership='open' AND l.picked), m.picking_id
                 FROM stock_move m LEFT JOIN stock_warehouse_transfer_stage s ON s.picking_id=m.picking_id
                 WHERE m.id=ANY($1) ORDER BY 2, m.id",
                &[&linked.get(id).map_or(&[][..], Vec::as_slice)],
            )
            .await?
        {
            let carrier = Carrier {
                id: row.try_get(0).map_err(decode)?,
                step: row.try_get(1).map_err(decode)?,
                open: row.try_get(2).map_err(decode)?,
                quantity: row.try_get(3).map_err(decode)?,
                reserved: row.try_get(4).map_err(decode)?,
                picked: row.try_get(5).map_err(decode)?,
            };
            if carrier.id == *id && carrier.open {
                transfer = row.try_get::<_, Option<i64>>(6).map_err(decode)?;
            }
            chain.push(carrier);
        }
        pickings.push(transfer.ok_or_else(|| {
            Error::user("The transfer changed. Refresh the order and try again.")
        })?);
        chains.push(chain);
    }
    env.records("stock.picking")?
        .browse(pickings)?
        .check_access(tx, erp_sdk::Operation::Write)
        .await?;
    Ok(chains)
}

/// Set the demand of the moves of `target`: the caller's own order moves `ids` with its rights.
/// The other steps are not the order user's own transfers; the right on the order move was
/// checked, and only its own chain is touched.
async fn write_demand(
    tx: &mut Transaction,
    env: &Env,
    steps: &Env,
    ids: &[(i64, Decimal)],
    target: &BTreeMap<i64, Decimal>,
) -> Result<()> {
    for (id, quantity) in target {
        let own = ids.iter().any(|(own, _)| own == id);
        (if own { env } else { steps })
            .records("stock.move")?
            .browse([*id])?
            .write(
                tx,
                RawVals::new().set_cell("product_uom_qty", Cell::Decimal(*quantity)),
            )
            .await?;
    }
    Ok(())
}

/// An open move that carries an order line to or from the trading partner.
pub struct OpenDemand {
    pub company: i64,
    pub line: i64,
    pub movement: i64,
    /// The demand of the move, in the unit of the line.
    pub quantity: Decimal,
}

/// Bring the open moves of changed order lines in line with the order. `excess` is by line what is
/// moved or planned beyond the ordered quantity, negative when goods are missing. Excess reduces
/// the open moves in the order of `open`; missing goods raise the first of them. A finished or
/// cancelled move is never revived. `env` gives the environment that may write in a company.
///
/// Returns the lines whose missing goods no open move can take: they need a transfer of their own.
///
/// # Errors
///
/// The caller's missing rights, picked goods beyond the new quantity, and database errors.
pub async fn settle_demand(
    tx: &mut Transaction,
    env: impl Fn(i64) -> Env,
    mut excess: BTreeMap<i64, Decimal>,
    open: &[OpenDemand],
) -> Result<Vec<i64>> {
    let mut reduced = BTreeMap::<i64, Vec<(i64, Decimal)>>::new();
    let mut raised = BTreeMap::<i64, Vec<(i64, Decimal)>>::new();
    let mut lines = BTreeMap::new();
    for demand in open {
        let Some(excess) = excess.get_mut(&demand.line) else {
            continue;
        };
        if *excess < Decimal::ZERO {
            raised
                .entry(demand.company)
                .or_default()
                .push((demand.movement, -*excess));
            lines.insert(demand.movement, (demand.line, *excess));
            *excess = Decimal::ZERO;
        } else if *excess > Decimal::ZERO {
            let cut = demand.quantity.min(*excess);
            reduced
                .entry(demand.company)
                .or_default()
                .push((demand.movement, demand.quantity - cut));
            *excess -= cut;
        }
    }
    for (company, moves) in reduced {
        reduce_demand(tx, &env(company), &moves).await?;
    }
    for (company, moves) in raised {
        for movement in increase_demand(tx, &env(company), &moves).await? {
            if let Some((line, missing)) = lines.get(&movement) {
                excess.insert(*line, *missing);
            }
        }
    }
    Ok(excess
        .into_iter()
        .filter(|(_, excess)| *excess < Decimal::ZERO)
        .map(|(line, _)| line)
        .collect())
}

/// Reduce each open order move to its new quantity, in its own unit, and the open moves of the
/// other steps of its warehouse operation with it, the newest first, so that no step brings more
/// than the order still takes. Keep other moves on the same transfers intact, including their
/// reservations. Never unpick warehouse work.
async fn reduce_demand(
    tx: &mut Transaction,
    env: &Env,
    remaining: &[(i64, Decimal)],
) -> Result<()> {
    if remaining.is_empty() {
        return Ok(());
    }
    let ids: Vec<i64> = remaining.iter().map(|(id, _)| *id).collect();
    let chains = carriers(tx, env, &ids).await?;
    let mut target = BTreeMap::<i64, Decimal>::new();
    for ((id, left), chain) in remaining.iter().zip(&chains) {
        let own = chain
            .iter()
            .find(|carrier| carrier.id == *id)
            .ok_or_else(|| Error::invariant("A warehouse operation lost its order move."))?;
        let cut = own.quantity - left;
        if cut <= Decimal::ZERO {
            continue;
        }
        target.insert(*id, *left);
        let now = |target: &BTreeMap<i64, Decimal>, carrier: &Carrier| {
            target.get(&carrier.id).copied().unwrap_or(carrier.quantity)
        };
        let mut totals = BTreeMap::<i32, Decimal>::new();
        for carrier in chain {
            *totals.entry(carrier.step).or_default() += now(&target, carrier);
        }
        let ordered = totals[&own.step];
        for carrier in chain.iter().rev().filter(|carrier| carrier.open) {
            let quantity = now(&target, carrier);
            let excess = totals[&carrier.step] - ordered;
            let take = excess.min(cut).min(quantity);
            if take > Decimal::ZERO {
                target.insert(carrier.id, quantity - take);
                *totals.entry(carrier.step).or_default() -= take;
            }
        }
    }
    let (mut freed, mut closed) = (Vec::new(), Vec::new());
    for carrier in chains.iter().flatten() {
        let Some(left) = target.get(&carrier.id) else {
            continue;
        };
        if carrier.reserved > *left {
            if carrier.picked {
                return Err(Error::user(
                    "Unpick the excess quantity in Inventory before reducing this order.",
                ));
            }
            freed.push(carrier.id);
        }
        if left.is_zero() {
            closed.push(carrier.id);
        }
    }
    for ids in [&mut freed, &mut closed] {
        ids.sort_unstable();
        ids.dedup();
    }
    let steps = env.without_default_overrides().sudo(true);
    let moves = steps.records("stock.move")?;
    // one call releases every reservation: stock balances lock in ascending order
    crate::reservation::unreserve_moves(&moves, tx, &freed).await?;
    target.retain(|_, left| !left.is_zero());
    write_demand(tx, env, &steps, remaining, &target).await?;
    crate::picking_flow::cancel_moves(&moves, tx, &closed).await?;
    freed.retain(|id| target.contains_key(id));
    crate::reservation::assign_in_order(&moves, tx, &freed).await
}

/// Raise each open order move by a quantity in its own unit, with the newest open move of every
/// other step of its warehouse operation, under the same lock and checks as [`reduce_demand`].
/// Only the demand grows: units already reserved stay reserved. The new units reserve from free
/// stock only when the warehouse reservation policy reserves these moves now, the same rule
/// confirmation applies; a manual or by-date move leaves them unreserved until its reservation.
///
/// Returns the moves it left unchanged: one of their steps is finished and can supply no more
/// units, so these need a warehouse operation of their own.
async fn increase_demand(
    tx: &mut Transaction,
    env: &Env,
    raised: &[(i64, Decimal)],
) -> Result<Vec<i64>> {
    if raised.is_empty() {
        return Ok(Vec::new());
    }
    let ids: Vec<i64> = raised.iter().map(|(id, _)| *id).collect();
    let chains = carriers(tx, env, &ids).await?;
    let mut target = BTreeMap::<i64, Decimal>::new();
    let mut finished = Vec::new();
    for ((id, delta), chain) in raised.iter().zip(&chains) {
        let mut open = BTreeMap::<i32, Option<&Carrier>>::new();
        for carrier in chain {
            let newest = open.entry(carrier.step).or_default();
            if carrier.open && newest.is_none_or(|kept| kept.id != *id) {
                *newest = Some(carrier);
            }
        }
        match open.into_values().collect::<Option<Vec<_>>>() {
            Some(open) => {
                for carrier in open {
                    *target.entry(carrier.id).or_insert(carrier.quantity) += *delta;
                }
            }
            None => finished.push(*id),
        }
    }
    let steps = env.without_default_overrides().sudo(true);
    write_demand(tx, env, &steps, raised, &target).await?;
    let ids: Vec<i64> = target.into_keys().collect();
    let moves = steps.records("stock.move")?;
    let reserving = crate::confirm::reserving_now(&moves, tx, &ids).await?;
    crate::reservation::assign_in_order(&moves, tx, &reserving).await?;
    Ok(finished)
}

/// A short-closed upstream step limits open downstream demand to what arrived and was not moved on
/// yet. Nothing left cancels just that demand, which may in turn remove demand on the next step.
pub(crate) async fn settle_short_supply(
    records: &Records,
    tx: &mut Transaction,
    origins: &[i64],
) -> Result<Vec<i64>> {
    let mut settled = origins.to_vec();
    let mut frontier = origins.to_vec();
    while !frontier.is_empty() {
        let rows = tx
            .query(
                concat!(
                    "SELECT DISTINCT m.id, GREATEST(",
                    arrived!(),
                    ", 0) FROM stock_move_move_rel link JOIN stock_move m ON m.id = link.move_dest_id \
                     JOIN stock_warehouse_transfer_stage stage ON stage.picking_id = m.picking_id \
                       AND stage.step > 1 \
                     WHERE link.move_orig_id = ANY($1) AND m.state NOT IN ('draft', 'done', 'cancel') \
                       AND NOT EXISTS (SELECT 1 FROM stock_move_move_rel r \
                         JOIN stock_move o ON o.id = r.move_orig_id \
                         WHERE r.move_dest_id = m.id AND o.state NOT IN ('done', 'cancel')) \
                       AND ",
                    arrived!(),
                    " < m.product_uom_qty ORDER BY m.id"
                ),
                &[&frontier],
            )
            .await?;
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
