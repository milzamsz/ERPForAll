// SPDX-License-Identifier: MIT OR Apache-2.0
//! Reservation of moves: allocate free stock to waiting moves as open lines, and unreserve them
//! (D3, D6.3;.5).
//!
//! Observed in the reference (2138-2271`,
//! ): an unpicked move that is confirmed, waiting
//! or partially available reserves what it still misses, in the product unit; a move whose source
//! location bypasses reservation (vendor, customer, inventory, production) or whose product keeps
//! no stock gets one line for the whole missing quantity without touching balances; a make-to-order
//! move without origins waits; any other move takes free stock (on hand minus reserved, positive
//! only) from its source location and the locations below it, oldest incoming date first, into one
//! line per key, increasing an unpicked line of the same key instead of adding a second one. What a
//! move takes in total is converted to its unit rounding down and back HALF-UP, so a move never
//! reserves more than was free; a line whose share is not exact in that unit is counted in the
//! product's unit. Unreserving deletes the unpicked lines of moves that are not picked,
//! done or cancelled; a done move cannot be unreserved.
//!
//! Adopted: those rules. Modified: the free stock is read once for the whole call
//! without a lock (the probe) and shared between the moves in priority, date and id order; the
//! chosen keys are then locked in key order by one engine call whose changes are marked probed, so
//! a key that a concurrent unit changed after the probe fails the unit as a retryable serialization
//! failure (`40001`, from the lock under `REPEATABLE READ`, or [`crate::QuantError::ChangedSinceProbe`]
//! from the floor) and the retry probes again. A short reservation is only ever the probe's answer,
//! never a lock's. At a location that forbids negative stock every growing reservation is floored
//! by the engine (3). The statements are fixed per call: the move locks, one read of
//! the moves, one probe, one read of the lines to increase, the ORM insert, one update, two reads
//! of the reservations, one engine call, the move quantity and state statements.
//!
//! Not here yet: moves with origin moves (chained reservation from what the origins brought,
//! W-I2.15) keep their state; removal strategies other than oldest first; the negative-sibling
//! offset of the reference; packaging rounding and the
//! waiting queue per key.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use erp_addon_uom::stock::{ProductUnitSnapshot, StockRounding, product_quantity_sql};
use erp_sdk::Operation;
use erp_sdk::money::ExactRatio;
use erp_sdk::prelude::*;

use crate::error::StockError;
use crate::move_counters::{lock_move_roots, notify_pickings};
use crate::move_lines::{
    DeferSettle, LINE_DERIVED_MOVE_FIELDS, apply_reserved, recompute_states, reservation_changes,
    sync_moves,
};
use crate::move_units::{product_units, snapshots};
use crate::picking::StockPicking;
use crate::quant_engine::QuantKey;
use crate::warehouse_setup::without_defaults;

/// The moves of `$1` that may reserve, in the order they reserve:
/// unpicked, confirmed, waiting or partially available. A receipt-linked return may reserve
/// from the completed source's destination, and a later warehouse step takes what the step before
/// it brought. Other origin edges require chained reservation.
const READ_CANDIDATES: &str = "SELECT m.id, m.company_id, m.product_id, m.location_id, \
       m.location_dest_id, m.uom_id, m.product_uom_qty - m.quantity, \
       m.product_qty - COALESCE((SELECT sum(held.quantity_product_uom) FROM stock_move_line held \
         WHERE held.move_id = m.id AND held.active), 0), \
       m.procure_method = 'make_to_order' \
         AND NOT EXISTS (SELECT 1 FROM stock_move_move_rel r \
                         JOIN stock_move o ON o.id = r.move_orig_id \
                         WHERE r.move_dest_id = m.id AND o.state = 'done'), \
       EXISTS (SELECT 1 FROM stock_move_move_rel r \
               JOIN stock_move o ON o.id = r.move_orig_id \
               WHERE r.move_dest_id = m.id AND o.state NOT IN ('done', 'cancel') \
                 AND (source.id IS NULL OR r.move_orig_id <> source.id)) \
         AND NOT EXISTS (SELECT 1 FROM stock_warehouse_transfer_stage stage \
                         WHERE stage.picking_id = m.picking_id AND stage.step > 1), \
       l.usage IN ('supplier', 'customer', 'inventory', 'production') OR NOT pt.is_storable, \
       COALESCE(pt.tracking, 'none')::text, m.product_qty, \
       COALESCE(pt.tracking, 'none') <> 'none' AND EXISTS ( \
         WITH RECURSIVE step AS ( \
           SELECT m.id, m.location_dest_id \
           UNION SELECT next.id, next.location_dest_id FROM step \
             JOIN stock_move_move_rel r ON r.move_orig_id = step.id \
             JOIN stock_move next ON next.id = r.move_dest_id AND next.state <> 'cancel') \
         SELECT 1 FROM step JOIN stock_location d ON d.id = step.location_dest_id \
         WHERE d.usage = 'customer') \
     FROM stock_move m \
     LEFT JOIN stock_picking ret ON ret.id=m.picking_id AND ret.company_id=m.company_id \
     LEFT JOIN stock_move source ON source.id=m.origin_returned_move_id AND source.state='done' \
       AND source.picking_id=ret.return_id AND source.company_id=m.company_id \
       AND source.product_id=m.product_id AND source.uom_id=m.uom_id \
       AND source.location_dest_id=m.location_id AND source.is_scrap IS NOT TRUE \
     JOIN stock_location l ON l.id = m.location_id \
     JOIN product_product pp ON pp.id = m.product_id \
     JOIN product_template pt ON pt.id = pp.product_tmpl_id \
     WHERE m.id = ANY($1) AND NOT m.picked \
       AND m.state IN ('confirmed', 'waiting', 'partially_available') \
     ORDER BY m.priority DESC, m.date, m.id";

/// The probe (1): free stock of each `(company, product, location)` of the arrays, at the
/// location or below it, oldest incoming date first, matching the product's tracking policy
/// (lot-less for untracked products, lot/serial quants for tracked products). An expired lot is
/// left out of a group that goes to a customer. A plain read, no lock.
const PROBE: &str = "SELECT g.ord, q.location_id, q.lot_id, q.package_id, q.owner_id, \
       q.quantity - q.reserved_quantity, COALESCE(method.method,'fifo') \
     FROM unnest($1::int8[], $2::int8[], $3::int8[], $4::bool[]) WITH ORDINALITY \
          AS g(company_id, product_id, location_id, shipped, ord) \
     JOIN stock_location root ON root.id = g.location_id \
     LEFT JOIN LATERAL (SELECT r.method FROM stock_location a JOIN product_removal r ON r.id=a.removal_strategy_id \
        WHERE root.parent_path LIKE a.parent_path || '%' AND (a.company_id IS NULL OR a.company_id=g.company_id) \
        ORDER BY length(a.parent_path) DESC LIMIT 1) method ON TRUE \
     JOIN product_product pp ON pp.id = g.product_id \
     JOIN product_template pt ON pt.id = pp.product_tmpl_id \
     JOIN stock_quant q ON q.company_id = g.company_id AND q.product_id = g.product_id \
       AND ((COALESCE(pt.tracking, 'none') = 'none' AND q.lot_id IS NULL) \
            OR (COALESCE(pt.tracking, 'none') IN ('lot', 'serial') AND q.lot_id IS NOT NULL)) \
       AND q.quantity > 0 AND q.quantity > q.reserved_quantity \
     JOIN stock_location l ON l.id = q.location_id \
       AND l.parent_path LIKE root.parent_path || '%' \
     LEFT JOIN stock_lot lot ON lot.id=q.lot_id \
     WHERE NOT g.shipped OR __EXPIRATION_DATE__ IS NULL \
       OR __EXPIRATION_DATE__ > now() AT TIME ZONE 'UTC' \
     ORDER BY g.ord, \
       CASE WHEN method.method='fefo' THEN __REMOVAL_DATE__ END ASC NULLS LAST, \
       CASE WHEN method.method='lifo' THEN q.in_date END DESC NULLS LAST, \
       CASE WHEN method.method='closest' THEN length(l.parent_path)-length(replace(l.parent_path,'/','')) END, \
       CASE WHEN method.method='closest' THEN l.complete_name END, \
       q.in_date ASC NULLS LAST, q.id";

/// Unpicked open lines of the moves `$1` that a reservation of the same key increases: matching
/// unit and lot (never merging serial-tracked lines), no pending `lot_name`, and no destination
/// package. The last column says whether the line arrives where its move does, or at the bin a
/// putaway rule chose for it; a bin set by hand is there only for the same bin.
const INCREASABLE: &str = "SELECT l.id, l.move_id, l.location_id, l.lot_id, l.package_id, l.owner_id, \
       l.uom_id, l.location_dest_id, \
       l.location_dest_id = m.location_dest_id OR l.auto_putaway IS TRUE \
     FROM stock_move_line l \
     JOIN stock_move m ON m.id = l.move_id \
     JOIN product_product pp ON pp.id = m.product_id \
     JOIN product_template pt ON pt.id = pp.product_tmpl_id \
     WHERE l.move_id = ANY($1) AND l.membership = 'open' AND l.done_at IS NULL AND l.active \
       AND NOT l.picked AND NOT l.child_mode AND l.lot_name IS NULL \
       AND COALESCE(pt.tracking, 'none') <> 'serial' \
       AND l.result_package_id IS NULL \
     ORDER BY l.id";

/// The unpicked open lines of the moves `$1` that are not picked, done or cancelled.
const UNRESERVABLE: &str = "SELECT l.id FROM stock_move_line l JOIN stock_move m ON m.id = l.move_id \
     WHERE m.id = ANY($1) AND NOT m.picked AND m.state NOT IN ('done', 'cancel') \
       AND l.membership = 'open' AND l.active AND NOT l.picked";

/// Moves of `$1` that are done.
const DONE_MOVES: &str = "SELECT count(*) FROM stock_move WHERE id = ANY($1) AND state = 'done'";

/// The update that adds `$2` (text decimals, the move's unit) to the lines `$1`, with the
/// product-unit quantity by the unit service's SQL form over the line's own snapshot.
fn increase_sql() -> Result<String> {
    let product_quantity = product_quantity_sql("q", "uf", "puf", "d").map_err(|e| {
        Error::internal("The product-unit conversion of a move line could not be built.")
            .with_source(e)
    })?;
    Ok(format!(
        "WITH v AS ( \
           SELECT l.id, l.quantity + a.amount AS q, l.uom_factor AS uf, \
             l.product_uom_factor AS puf, l.product_unit_digits AS d \
           FROM unnest($1::int8[], $2::text[]::numeric[]) AS a(id, amount) \
           JOIN stock_move_line l ON l.id = a.id) \
         UPDATE stock_move_line l SET quantity = v.q, quantity_product_uom = {product_quantity} \
         FROM v WHERE l.id = v.id"
    ))
}

fn decode(e: impl std::error::Error + Send + Sync + 'static) -> Error {
    Error::db("A stock move, line or balance could not be read for a reservation.").with_source(e)
}

/// One move that may reserve.
struct Candidate {
    id: i64,
    company: i64,
    product: i64,
    location: i64,
    destination: i64,
    unit: i64,
    /// Demand in the product unit.
    demand: Decimal,
    /// Still missing, in the move's unit.
    missing_unit: Decimal,
    /// Still missing, in the product unit, by what the lines hold.
    missing: Decimal,
    mto: bool,
    chained: bool,
    bypass: bool,
    tracking: String,
    /// A tracked product that goes to a customer, now or in a later step of the same order.
    shipped: bool,
}

/// Moves that share one probe: company, product, source location and whether they go to a customer.
type Group = (i64, i64, i64, bool);

impl Candidate {
    fn group(&self) -> Group {
        (self.company, self.product, self.location, self.shipped)
    }
}

/// A free balance the probe found, shared by the moves that read it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
struct Slot {
    location: i64,
    lot: Option<i64>,
    package: Option<i64>,
    owner: Option<i64>,
}

/// A free slot of one company and product.
type SlotKey = (i64, i64, Slot);

/// A line key of a reservation: move, location, lot, package, owner, unit.
type LineKey = (i64, i64, Option<i64>, Option<i64>, Option<i64>, i64);

/// What a move takes from one slot (or, for a bypass line, from its source).
struct Take {
    candidate: usize,
    slot: Option<Slot>,
    /// The line's unit and its quantity in that unit.
    unit: i64,
    quantity: Decimal,
    /// The same quantity in the product unit.
    product: Decimal,
}

/// The probe's answer: the slots of each group in removal order, and the free quantity of each.
struct Probed {
    slots: Vec<Vec<SlotKey>>,
    free: HashMap<SlotKey, Decimal>,
    least_packages: BTreeSet<usize>,
}

fn prefer_fewer_packages(slots: &mut [SlotKey], free: &HashMap<SlotKey, Decimal>) {
    // Largest available packages minimize the number opened. Keep FIFO within each
    // package and use loose stock first because it opens no package.
    let mut totals = BTreeMap::new();
    for key in slots.iter() {
        if let Some(package) = key.2.package {
            *totals.entry(package).or_insert(Decimal::ZERO) +=
                free.get(key).copied().unwrap_or_default();
        }
    }
    slots.sort_by_key(|key| {
        (
            key.2.package.is_some(),
            std::cmp::Reverse(
                key.2
                    .package
                    .and_then(|p| totals.get(&p))
                    .copied()
                    .unwrap_or_default(),
            ),
            key.2.package,
        )
    });
}

async fn count(tx: &mut Transaction, sql: &str, ids: &[i64]) -> Result<i64> {
    tx.query(sql, &[&ids])
        .await?
        .first()
        .ok_or_else(|| Error::internal("A count returned no row."))?
        .try_get(0)
        .map_err(decode)
}

async fn candidates(tx: &mut Transaction, moves: &[i64]) -> Result<Vec<Candidate>> {
    let mut out = Vec::new();
    for row in tx.query(READ_CANDIDATES, &[&moves]).await? {
        out.push(Candidate {
            id: row.try_get(0).map_err(decode)?,
            company: row.try_get(1).map_err(decode)?,
            product: row.try_get(2).map_err(decode)?,
            location: row.try_get(3).map_err(decode)?,
            destination: row.try_get(4).map_err(decode)?,
            unit: row.try_get(5).map_err(decode)?,
            demand: row.try_get(12).map_err(decode)?,
            missing_unit: row.try_get(6).map_err(decode)?,
            missing: row.try_get(7).map_err(decode)?,
            mto: row.try_get(8).map_err(decode)?,
            chained: row.try_get(9).map_err(decode)?,
            bypass: row.try_get(10).map_err(decode)?,
            tracking: row.try_get(11).map_err(decode)?,
            shipped: row.try_get(13).map_err(decode)?,
        });
    }
    Ok(out)
}

/// The free slots of each group, in removal order, and the free
/// quantity of every slot (shared across groups whose locations nest).
async fn probe(tx: &mut Transaction, groups: &[Group]) -> Result<Probed> {
    let mut lists = vec![Vec::new(); groups.len()];
    let mut free = HashMap::new();
    let mut least_packages = BTreeSet::new();
    if groups.is_empty() {
        return Ok(Probed {
            slots: lists,
            free,
            least_packages,
        });
    }
    let companies: Vec<i64> = groups.iter().map(|g| g.0).collect();
    let products: Vec<i64> = groups.iter().map(|g| g.1).collect();
    let locations: Vec<i64> = groups.iter().map(|g| g.2).collect();
    let shipped: Vec<bool> = groups.iter().map(|g| g.3).collect();
    let expiry =
        tx.env().registry().model("stock.lot").is_some_and(|m| {
            m.field("removal_date").is_some() && m.field("expiration_date").is_some()
        });
    let (removal, expiration) = if expiry {
        (
            "COALESCE(lot.removal_date,lot.expiration_date)",
            "lot.expiration_date",
        )
    } else {
        ("NULL::timestamp", "NULL::timestamp")
    };
    let sql = PROBE
        .replace("__REMOVAL_DATE__", removal)
        .replace("__EXPIRATION_DATE__", expiration);
    for row in tx
        .query(&sql, &[&companies, &products, &locations, &shipped])
        .await?
    {
        let ord: i64 = row.try_get(0).map_err(decode)?;
        let index = usize::try_from(ord - 1)
            .ok()
            .filter(|i| *i < groups.len())
            .ok_or_else(|| Error::internal("The reservation probe named no group."))?;
        let method: String = row.try_get(6).map_err(decode)?;
        match method.as_str() {
            "fifo" | "lifo" | "closest" => {}
            "least_packages" => {
                least_packages.insert(index);
            }
            "fefo" if expiry => {}
            "fefo" => {
                return Err(Error::user(
                    "Install Product Expiry before reserving by FEFO.",
                ));
            }
            _ => {
                return Err(Error::validation(format!(
                    "Unsupported stock removal strategy '{method}'."
                )));
            }
        }
        let slot = Slot {
            location: row.try_get(1).map_err(decode)?,
            lot: row.try_get(2).map_err(decode)?,
            package: row.try_get(3).map_err(decode)?,
            owner: row.try_get(4).map_err(decode)?,
        };
        let (company, product, ..) = groups[index];
        free.insert((company, product, slot), row.try_get(5).map_err(decode)?);
        lists[index].push((company, product, slot));
    }
    Ok(Probed {
        slots: lists,
        free,
        least_packages,
    })
}

/// The largest quantity in the move's unit whose product-unit quantity does not exceed `take`:
/// HALF-UP back from the product unit, stepped down at the Product Unit digits when that rounded
/// up (rounds down, then back HALF-UP).
fn fit(snapshot: &ProductUnitSnapshot, take: Decimal) -> Result<(Decimal, Decimal)> {
    let mut line = snapshot.product_to_line(take, StockRounding::HalfUp)?;
    let step = Decimal::new(1, snapshot.digits());
    let mut product = snapshot.product_quantity(line)?;
    // shortcut: at most a few steps for any factor pair of one root; a loop bound keeps a defect
    // from spinning
    for _ in 0..4 {
        if product <= take || line <= Decimal::ZERO {
            break;
        }
        line -= step;
        product = snapshot.product_quantity(line)?;
    }
    if product > take {
        return Err(Error::internal(
            "A reservation could not fit the move unit into the free quantity.",
        ));
    }
    Ok((line.max(Decimal::ZERO), product.max(Decimal::ZERO)))
}

/// How much of `gathered`, free for a move with a demand of `demand` that already holds `held`
/// (all in the product unit), it takes: all of it when that covers the demand, else what fits its
/// unit, so the move never looks complete while something is missing.
fn share(
    snapshot: &ProductUnitSnapshot,
    demand: Decimal,
    held: Decimal,
    gathered: Decimal,
) -> Result<Decimal> {
    if held + gathered >= demand {
        return Ok(gathered);
    }
    let (_, reach) = fit(snapshot, held + gathered)?;
    Ok((reach - held).max(Decimal::ZERO))
}

/// The number of serials a move of `demand` still takes when it holds `held` and `free` more are
/// there: whole pieces up to the demand, where a demand rounded in another unit counts the pieces
/// it stands for, and never so many that a short move rounds up to its full demand.
fn whole_pieces(
    snapshot: &ProductUnitSnapshot,
    demand: Decimal,
    held: Decimal,
    free: usize,
) -> Result<usize> {
    let line = |pieces: Decimal| snapshot.product_to_line(held + pieces, StockRounding::HalfUp);
    let full = snapshot.product_to_line(demand, StockRounding::HalfUp)?;
    let mut wanted = (demand - held).max(Decimal::ZERO).floor();
    if line(wanted)? < full && line(wanted + Decimal::ONE)? == full {
        wanted += Decimal::ONE;
    }
    let mut pieces = Decimal::from(free as u64).min(wanted);
    while pieces > Decimal::ZERO && pieces < wanted && line(pieces)? >= full {
        pieces -= Decimal::ONE;
    }
    usize::try_from(pieces).map_err(|_| Error::internal("A serial count is out of range."))
}

/// `product` (in the product unit) in the move's unit, when that is exact.
fn in_move_unit(snapshot: &ProductUnitSnapshot, product: Decimal) -> Result<Option<Decimal>> {
    let line = snapshot.product_to_line(product, StockRounding::HalfUp)?;
    let exact = snapshot.line_to_product_exact(line)?
        == ExactRatio::from_decimal(product)
            .map_err(|e| Error::internal("A reserved quantity is out of range.").with_source(e))?;
    Ok(exact.then_some(line))
}

/// Moves that cannot
/// reserve (draft, done, cancelled, picked, covered) are left as they are; the others end
/// `assigned`, `partially_available`, `confirmed` or `waiting` by the state rule of the lines.
///
/// # Errors
///
/// A retryable `40001` when a chosen balance changed since the probe; the engine's refusals; read
/// and database errors.
pub(crate) async fn assign_moves(
    records: &Records,
    tx: &mut Transaction,
    moves: &[i64],
) -> Result<()> {
    assign_moves_from(records, tx, moves, HashMap::new()).await
}

/// [`assign_moves`] with the reservations `nets` the caller already took off its lines, given back
/// in the same engine call.
///
/// # Errors
///
/// As [`assign_moves`].
pub(crate) async fn assign_moves_from(
    records: &Records,
    tx: &mut Transaction,
    moves: &[i64],
    mut nets: HashMap<QuantKey, Decimal>,
) -> Result<()> {
    if moves.is_empty() {
        return apply_reserved(tx, nets, true).await;
    }
    tx.flush().await?;
    let roots = lock_move_roots(tx, moves, &[]).await?;
    let candidates = candidates(tx, moves).await?;
    let env = records.env();
    let products: BTreeSet<i64> = candidates.iter().map(|c| c.product).collect();
    let product_unit = product_units(env, tx, &products).await?;
    let unit_of = |c: &Candidate| {
        product_unit
            .get(&c.product)
            .map(|p| (c.unit, *p))
            .ok_or_else(|| Error::internal("A product's unit was not read."))
    };
    let pairs = candidates
        .iter()
        .map(unit_of)
        .collect::<Result<BTreeSet<_>>>()?;
    let snapshots = snapshots(env, tx, pairs).await?;

    let staged_supply = crate::trade_steps::supply(tx, moves, true).await?;
    let mut takes: Vec<Take> = Vec::new();
    let mut groups: Vec<Group> = Vec::new();
    let mut group_of: BTreeMap<Group, usize> = BTreeMap::new();
    for (index, c) in candidates.iter().enumerate() {
        if c.missing <= Decimal::ZERO || c.chained {
            continue;
        }
        if c.bypass {
            let arrived = staged_supply
                .get(&c.id)
                .map(|slots| slots.values().sum::<Decimal>());
            let (quantity, product) = match arrived.filter(|arrived| *arrived < c.missing) {
                Some(arrived) => {
                    let snapshot = snapshots
                        .get(&unit_of(c)?)
                        .ok_or_else(|| Error::internal("A unit snapshot was not captured."))?;
                    fit(snapshot, arrived.max(Decimal::ZERO))?
                }
                None => (c.missing_unit, c.missing),
            };
            if quantity > Decimal::ZERO {
                takes.push(Take {
                    candidate: index,
                    slot: None,
                    unit: c.unit,
                    quantity,
                    product,
                });
            }
            continue;
        }
        if c.mto {
            continue;
        }
        let key = c.group();
        group_of.entry(key).or_insert_with(|| {
            groups.push(key);
            groups.len() - 1
        });
    }
    let Probed {
        slots: mut lists,
        mut free,
        least_packages,
    } = probe(tx, &groups).await?;
    for (candidate, c) in candidates.iter().enumerate() {
        if c.missing <= Decimal::ZERO || c.chained || c.bypass || c.mto {
            continue;
        }
        let Some(&index) = group_of.get(&c.group()) else {
            continue;
        };
        let units = unit_of(c)?;
        let snapshot = snapshots
            .get(&units)
            .ok_or_else(|| Error::internal("A unit snapshot was not captured."))?;
        let held = c.demand - c.missing;
        let is_serial = c.tracking == "serial";
        if least_packages.contains(&index) {
            prefer_fewer_packages(&mut lists[index], &free);
        }
        // the free slots in removal order, up to what is missing; one piece per serial
        let mut gathered = Decimal::ZERO;
        let mut parts: Vec<(&SlotKey, Decimal)> = Vec::new();
        for slot in &lists[index] {
            // one serial more than the whole pieces missing: the unit's rounding may ask for it
            if gathered >= c.missing + Decimal::from(u8::from(is_serial)) {
                break;
            }
            let physical = free.get(slot).copied().unwrap_or_default();
            let key = (slot.2.location, slot.2.lot, slot.2.package, slot.2.owner);
            let available = match staged_supply.get(&c.id) {
                Some(supplied) => physical.min(supplied.get(&key).copied().unwrap_or_default()),
                None => physical,
            };
            let part = if is_serial {
                available.floor().min(Decimal::ONE)
            } else {
                available.min(c.missing - gathered)
            };
            if part > Decimal::ZERO {
                gathered += part;
                parts.push((slot, part));
            }
        }
        let mut left = if is_serial {
            Decimal::from(whole_pieces(snapshot, c.demand, held, parts.len())? as u64)
        } else {
            share(snapshot, c.demand, held, gathered)?
        };
        for (slot, part) in parts {
            let part = part.min(left);
            if part <= Decimal::ZERO {
                break;
            }
            left -= part;
            *free.entry(*slot).or_default() -= part;
            let (unit, quantity) = match in_move_unit(snapshot, part)? {
                Some(line) => (units.0, line),
                None => (units.1, part),
            };
            takes.push(Take {
                candidate,
                slot: Some(slot.2),
                unit,
                quantity,
                product: part,
            });
        }
    }
    let touched: Vec<i64> = candidates.iter().map(|c| c.id).collect();
    if takes.is_empty() {
        apply_reserved(tx, nets, true).await?;
        recompute_states(tx, &touched).await?;
        return notify(records, tx, &touched, &roots).await;
    }
    let reserving: BTreeSet<i64> = takes.iter().map(|t| candidates[t.candidate].id).collect();
    let reserving: Vec<i64> = reserving.into_iter().collect();

    // existing lines of the same key grow; the rest are new lines
    let mut increasable: HashMap<LineKey, i64> = HashMap::new();
    let mut binned: HashMap<(LineKey, i64), i64> = HashMap::new();
    for row in tx.query(INCREASABLE, &[&reserving]).await? {
        let id: i64 = row.try_get(0).map_err(decode)?;
        let key = (
            row.try_get(1).map_err(decode)?,
            row.try_get(2).map_err(decode)?,
            row.try_get(3).map_err(decode)?,
            row.try_get(4).map_err(decode)?,
            row.try_get(5).map_err(decode)?,
            row.try_get(6).map_err(decode)?,
        );
        if row.try_get(8).map_err(decode)? {
            increasable.entry(key).or_insert(id);
        } else {
            let bin = row.try_get(7).map_err(decode)?;
            binned.entry((key, bin)).or_insert(id);
        }
    }
    let mut grow: BTreeMap<i64, Decimal> = BTreeMap::new();
    let mut create: BTreeMap<LineKey, Decimal> = BTreeMap::new();
    for take in takes {
        let c = &candidates[take.candidate];
        let key = match take.slot {
            Some(s) => (c.id, s.location, s.lot, s.package, s.owner, take.unit),
            None => (c.id, c.location, None, None, None, take.unit),
        };
        let mut line = increasable.get(&key).copied();
        if line.is_none() && binned.keys().any(|(other, _)| *other == key) {
            // a new line would get its bin from the putaway rules: a line somebody already sent
            // to that bin grows instead of getting a twin
            line = suggested_bin(tx, c, take.product)
                .await?
                .and_then(|bin| binned.get(&(key, bin)).copied());
        }
        match line {
            Some(line) => *grow.entry(line).or_default() += take.quantity,
            None => *create.entry(key).or_default() += take.quantity,
        }
    }
    let grown: Vec<i64> = grow.keys().copied().collect();
    reservation_changes(tx, &grown, Decimal::NEGATIVE_ONE, &mut nets).await?;
    if !grown.is_empty() {
        let adds: Vec<String> = grow.values().map(Decimal::to_string).collect();
        tx.execute(&increase_sql()?, &[&grown, &adds]).await?;
        let lines = env
            .records("stock.move.line")?
            .browse(grown.iter().copied())?;
        lines
            .modified_external(tx, &["quantity", "quantity_product_uom"])
            .await?;
    }
    let mut created = Vec::new();
    if !create.is_empty() {
        let vals_list: Vec<RawVals> = create
            .into_iter()
            .map(
                |((move_id, location, lot, package, owner, unit), quantity)| {
                    let mut vals = RawVals::new()
                        .set_cell("move_id", Cell::Id(move_id))
                        .set_cell("location_id", Cell::Id(location))
                        .set_cell("uom_id", Cell::Id(unit))
                        .set_cell("quantity", Cell::Decimal(quantity));
                    if let Some(lot) = lot {
                        vals = vals.set_cell("lot_id", Cell::Id(lot));
                    }
                    if let Some(package) = package {
                        vals = vals.set_cell("package_id", Cell::Id(package));
                    }
                    if let Some(owner) = owner {
                        vals = vals.set_cell("owner_id", Cell::Id(owner));
                    }
                    vals
                },
            )
            .collect();
        // the caller's `default_*` context belongs to the caller's own records, not to these lines
        let model = without_defaults(env).records("stock.move.line")?;
        tx.extension::<DeferSettle>().active = true;
        let result = model.create(tx, vals_list).await;
        tx.extension::<DeferSettle>().active = false;
        created = result?.ids();
        tx.flush().await?;
    }
    let mut changed = grown;
    changed.extend(created);
    reservation_changes(tx, &changed, Decimal::ONE, &mut nets).await?;
    apply_reserved(tx, nets, true).await?;
    sync_moves(tx, &reserving).await?;
    recompute_states(tx, &touched).await?;
    notify(records, tx, &touched, &roots).await
}

/// Reserve `moves` unless this transaction already locked a later stock balance. Balances lock in
/// ascending order, and one save can change several products in any order: such moves keep their
/// demand unreserved until the next Check Availability, and the save goes through.
///
/// # Errors
///
/// Every other error of [`assign_moves`].
pub(crate) async fn assign_in_order(
    records: &Records,
    tx: &mut Transaction,
    moves: &[i64],
) -> Result<()> {
    let reserved = tx
        .savepoint(async |tx| assign_moves(records, tx, moves).await)
        .await;
    match reserved {
        Err(error) if crate::quant_engine::is_lock_order_error(&error) => Ok(()),
        other => other,
    }
}

/// The bin the putaway rules give `quantity` more of the move's product, if any do.
async fn suggested_bin(
    tx: &mut Transaction,
    c: &Candidate,
    quantity: Decimal,
) -> Result<Option<i64>> {
    if crate::putaway::suggesting(tx, &[c.destination])
        .await?
        .is_empty()
    {
        return Ok(None);
    }
    let mut planned = crate::putaway::Planned::new();
    crate::putaway::suggest(
        tx,
        c.company,
        c.product,
        c.destination,
        quantity,
        None,
        &mut planned,
    )
    .await
}

async fn notify(
    records: &Records,
    tx: &mut Transaction,
    moves: &[i64],
    roots: &[i64],
) -> Result<()> {
    records
        .env()
        .records("stock.move")?
        .browse(moves.iter().copied())?
        .modified_external(tx, &LINE_DERIVED_MOVE_FIELDS)
        .await?;
    notify_pickings(records, tx, roots).await
}

/// # Errors
///
/// [`StockError::UnreserveDone`] when a move is done; the line deletion's errors.
pub(crate) async fn unreserve_moves(
    records: &Records,
    tx: &mut Transaction,
    moves: &[i64],
) -> Result<()> {
    if moves.is_empty() {
        return Ok(());
    }
    tx.flush().await?;
    if count(tx, DONE_MOVES, moves).await? > 0 {
        return Err(StockError::UnreserveDone.into());
    }
    let mut lines = Vec::new();
    for row in tx.query(UNRESERVABLE, &[&moves]).await? {
        lines.push(row.try_get::<_, i64>(0).map_err(decode)?);
    }
    if lines.is_empty() {
        return Ok(());
    }
    records
        .env()
        .records("stock.move.line")?
        .browse(lines)?
        .unlink(tx)
        .await?;
    // Assigned moves keep their original date while the transfer can be rescheduled.
    crate::operation_type_reservation::reschedule(records.env(), tx, moves, &[]).await
}

/// The moves of the transfers `pickings`, ascending.
pub(crate) async fn picking_moves(tx: &mut Transaction, pickings: &[i64]) -> Result<Vec<i64>> {
    let mut out = Vec::new();
    for row in tx
        .query(
            "SELECT id FROM stock_move WHERE picking_id = ANY($1) AND is_scrap IS NOT TRUE ORDER BY id",
            &[&pickings],
        )
        .await?
    {
        out.push(row.try_get(0).map_err(decode)?);
    }
    Ok(out)
}

/// Check the write access on the transfers, then return their moves that are not draft, done or
/// cancelled.
pub(crate) async fn open_moves(records: &Records, tx: &mut Transaction) -> Result<Vec<i64>> {
    records.check_access(tx, Operation::Write).await?;
    tx.flush().await?;
    let mut out = Vec::new();
    for row in tx
        .query(
            "SELECT id FROM stock_move WHERE picking_id = ANY($1) AND is_scrap IS NOT TRUE \
               AND state NOT IN ('draft', 'done', 'cancel') ORDER BY id",
            &[&records.ids()],
        )
        .await?
    {
        out.push(row.try_get(0).map_err(decode)?);
    }
    Ok(out)
}

#[methods(StockPicking, addon = "stock")]
impl StockPicking {
    #[method]
    #[rpc(effect = write)]
    pub async fn do_unreserve(this: &RecordSet<StockPicking>, tx: &mut Transaction) -> Result<()> {
        let records = this.as_records();
        records.check_access(tx, Operation::Write).await?;
        tx.flush().await?;
        let moves = picking_moves(tx, &records.ids()).await?;
        unreserve_moves(records, tx, &moves).await
    }
}

#[cfg(test)]
mod removal_tests {
    use super::*;
    #[test]
    fn minimizes_packages_across_lots_and_respects_stock_taken_by_prior_moves() {
        let key = |lot, package| {
            (
                1,
                1,
                Slot {
                    location: 1,
                    lot: Some(lot),
                    package,
                    owner: None,
                },
            )
        };
        let a = key(10, Some(3));
        let b = key(11, Some(4));
        let c = key(12, Some(4));
        let loose = key(13, None);
        let mut available = HashMap::from([
            (a, Decimal::from(6)),
            (b, Decimal::from(4)),
            (c, Decimal::from(4)),
            (loose, Decimal::ONE),
        ]);
        let mut slots = [a, b, c, loose];
        prefer_fewer_packages(&mut slots, &available);
        assert_eq!(slots, [loose, b, c, a]);
        available.insert(b, Decimal::ZERO);
        prefer_fewer_packages(&mut slots, &available);
        assert_eq!(slots, [loose, a, b, c]);
    }
}
