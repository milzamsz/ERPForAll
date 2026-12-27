// SPDX-License-Identifier: MIT OR Apache-2.0
//! The open moves of a transfer follow its header.
//!
//! A move takes its locations, operation type, contact and date from its transfer when it is
//! created ([`crate::confirm::fill_from_pickings`]). Validation, reservation and the forecasts read
//! the move and its lines, never the header, so a header that changes alone would send the goods
//! somewhere else than the form says. A header write therefore first writes the same value to every
//! open move that still holds the header's old one; a move somebody gave its own value keeps it.
//!
//! Lines follow their move. Stock reserved below the old source and outside the new one is given
//! back and reserved again below the new source, in one engine call. Lines that would arrive at
//! the old destination arrive at the new one, with a new bin where a putaway rule suggests one.
//! Lines of one move that end up at the same place become one line.
//! Goods already picked, warehouse routes and work that continues an earlier transfer are refused
//! with the way out, because there the locations are facts and not a plan.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use erp_sdk::Row;
use erp_sdk::prelude::*;

use crate::confirm::reserving_now;
use crate::move_counters::{cell_id, lock_move_roots};
use crate::move_lines::{
    DeferSettle, join_meeting_lines, recompute_states, reservation_changes, sync_moves,
    write_completion_field,
};
use crate::reservation::assign_moves_from;

/// The header fields the open moves follow.
pub(crate) const FOLLOWED: [&str; 5] = [
    "location_id",
    "location_dest_id",
    "picking_type_id",
    "partner_id",
    "scheduled_date",
];

/// The open moves of the transfers `$1`, and which header values they still hold while the header
/// gets another one: source `$2`, destination `$3`, operation type `$4`, contact `$5` (when `$6`).
const FOLLOWERS: &str = "SELECT m.id, m.company_id, m.state <> 'draft', \
       COALESCE(m.location_id = p.location_id AND p.location_id <> $2, false), \
       COALESCE(m.location_dest_id = p.location_dest_id AND p.location_dest_id <> $3, false), \
       COALESCE(m.picking_type_id = p.picking_type_id AND p.picking_type_id <> $4, false), \
       $6::bool AND m.partner_id IS NOT DISTINCT FROM p.partner_id \
         AND p.partner_id IS DISTINCT FROM $5, \
       m.date, p.scheduled_date \
     FROM stock_move m JOIN stock_picking p ON p.id = m.picking_id \
     WHERE m.picking_id = ANY($1) AND m.state NOT IN ('done', 'cancel') \
       AND m.is_scrap IS NOT TRUE \
     ORDER BY m.id";

/// A replacement shares the original demand but is free to arrive at another bin or customer
/// location. Its source is where the return arrived. Stages and actual backorders stay fixed.
const FIXED_ROUTE: &str = "SELECT 1 FROM stock_move m WHERE m.id = ANY($1)
     AND (EXISTS (SELECT 1 FROM stock_warehouse_transfer_stage s WHERE s.picking_id = m.picking_id)
       OR (m.backorder_root_move_id IS NOT NULL AND NOT EXISTS (
         SELECT 1 FROM stock_picking p
         JOIN stock_picking returned ON returned.id = p.return_id
         JOIN stock_location src ON src.id = m.location_id
         JOIN stock_location old ON old.id = m.location_dest_id
         JOIN stock_location dest ON dest.id = $3 AND dest.active AND dest.usage = old.usage
         WHERE p.id = m.picking_id AND p.backorder_id IS NULL AND returned.return_id IS NOT NULL
           AND m.id = ANY($2) AND m.location_id = returned.location_dest_id
           AND (src.usage, dest.usage) IN (('supplier', 'internal'), ('internal', 'customer'))
           AND (dest.company_id = m.company_id OR (dest.usage = 'customer' AND dest.company_id IS NULL))
       ))) LIMIT 1";

/// Only the header write that checked the route also redirects the detailed operations.
#[derive(Default)]
struct HeaderDestination {
    moves: Vec<i64>,
    destination: Option<i64>,
}

pub(super) fn follows_destination(tx: &mut Transaction, moves: &Records, destination: i64) -> bool {
    let change = tx.extension::<HeaderDestination>();
    change.destination == Some(destination) && change.moves == moves.ids()
}

/// Where an open transfer brings the goods of the moves `$1`, when their new source `$2` does not
/// contain that place: a move finds stock at its source and below it.
const SUPPLIED_PLACE: &str = "SELECT place.complete_name FROM stock_move_move_rel r \
     JOIN stock_move o ON o.id = r.move_orig_id AND o.state NOT IN ('done', 'cancel') \
     JOIN stock_location place ON place.id = o.location_dest_id \
     JOIN stock_location target ON target.id = $2 \
     WHERE r.move_dest_id = ANY($1) AND NOT place.parent_path LIKE target.parent_path || '%' \
     ORDER BY place.id LIMIT 1";

/// Where an open transfer picks up the goods of the moves `$1`, when their new destination `$2` is
/// not inside that place.
const AWAITED_PLACE: &str = "SELECT place.complete_name FROM stock_move_move_rel r \
     JOIN stock_move d ON d.id = r.move_dest_id AND d.state NOT IN ('done', 'cancel') \
     JOIN stock_location place ON place.id = d.location_id \
     JOIN stock_location target ON target.id = $2 \
     WHERE r.move_orig_id = ANY($1) AND NOT target.parent_path LIKE place.parent_path || '%' \
     ORDER BY place.id LIMIT 1";

/// The open lines of the moves `$1` that take from the old source and not from the new one `$2`:
/// whether they are picked, and whether they hold no stock on either side, so only their location
/// changes.
const LEAVING_LINES: &str = "SELECT l.id, l.move_id, l.picked OR m.picked, \
       NOT pt.is_storable \
         OR (old.usage IN ('supplier', 'customer', 'inventory', 'production') \
             AND new.usage IN ('supplier', 'customer', 'inventory', 'production')) \
     FROM stock_move_line l JOIN stock_move m ON m.id = l.move_id \
     JOIN product_product pp ON pp.id = m.product_id \
     JOIN product_template pt ON pt.id = pp.product_tmpl_id \
     JOIN stock_location here ON here.id = l.location_id \
     JOIN stock_location old ON old.id = m.location_id \
     JOIN stock_location new ON new.id = $2 \
     WHERE l.move_id = ANY($1) AND l.membership = 'open' AND l.active \
       AND here.parent_path LIKE old.parent_path || '%' \
       AND NOT here.parent_path LIKE new.parent_path || '%' \
     ORDER BY l.id";

/// The open lines of the moves `$1` that arrive where the old destination says, and not at a place
/// somebody chose inside the new one `$2`.
const ARRIVING_LINES: &str = "SELECT l.id, l.company_id, l.product_id, l.quantity_product_uom, \
       l.result_package_id, l.auto_putaway IS TRUE \
     FROM stock_move_line l JOIN stock_move m ON m.id = l.move_id \
     JOIN stock_location here ON here.id = l.location_dest_id \
     JOIN stock_location old ON old.id = m.location_dest_id \
     JOIN stock_location new ON new.id = $2 \
     WHERE l.move_id = ANY($1) AND l.membership = 'open' AND l.active \
       AND (l.auto_putaway OR here.id = old.id \
            OR (here.parent_path LIKE old.parent_path || '%' \
                AND NOT here.parent_path LIKE new.parent_path || '%')) \
     ORDER BY l.id";

/// The other open lines of the moves of the lines `$1`: goods that keep their place.
const STAYING_LINES: &str = "SELECT company_id, product_id, location_dest_id, \
       quantity_product_uom, result_package_id \
     FROM stock_move_line \
     WHERE move_id IN (SELECT move_id FROM stock_move_line WHERE id = ANY($1)) \
       AND NOT id = ANY($1) AND membership = 'open' AND active AND quantity_product_uom > 0 \
     ORDER BY id";

fn decode(e: impl std::error::Error + Send + Sync + 'static) -> Error {
    Error::db("The stock moves of a changed transfer could not be read.").with_source(e)
}

/// One open move and the header values it still holds, in the order of [`FOLLOWED`].
struct Follower {
    id: i64,
    company: i64,
    confirmed: bool,
    takes: [bool; 5],
}

const SOURCE: usize = 0;
const DESTINATION: usize = 1;
const TYPE: usize = 2;
const DATE: usize = 4;

async fn followers(
    records: &Records,
    tx: &mut Transaction,
    vals: &RawVals,
) -> Result<Vec<Follower>> {
    let id = |field: &str| vals.get(field).and_then(cell_id);
    let date = match vals.get("scheduled_date") {
        Some(Cell::DateTime(date)) => Some(*date),
        _ => None,
    };
    let mut out = Vec::new();
    for row in tx
        .query(
            FOLLOWERS,
            &[
                &records.ids(),
                &id("location_id"),
                &id("location_dest_id"),
                &id("picking_type_id"),
                &id("partner_id"),
                &vals.contains("partner_id"),
            ],
        )
        .await?
    {
        let own: DateTime = row.try_get(7).map_err(decode)?;
        let header: Option<DateTime> = row.try_get(8).map_err(decode)?;
        // a move is never due before its transfer; a later date of its own stays
        let dated = date.is_some_and(|new| own != new && (header == Some(own) || own < new));
        let takes = [
            row.try_get(3).map_err(decode)?,
            row.try_get(4).map_err(decode)?,
            row.try_get(5).map_err(decode)?,
            row.try_get(6).map_err(decode)?,
            dated,
        ];
        if takes.contains(&true) {
            out.push(Follower {
                id: row.try_get(0).map_err(decode)?,
                company: row.try_get(1).map_err(decode)?,
                confirmed: row.try_get(2).map_err(decode)?,
                takes,
            });
        }
    }
    Ok(out)
}

/// Refuse a new operation type or location where the moves cannot take it.
async fn guard_route(
    tx: &mut Transaction,
    moves: &[Follower],
    source: Option<i64>,
    destination: Option<i64>,
) -> Result<()> {
    let with = |field: usize| -> Vec<i64> {
        moves
            .iter()
            .filter(|m| m.takes[field])
            .map(|m| m.id)
            .collect()
    };
    let (from, to) = (with(SOURCE), with(DESTINATION));
    let mut moved = with(TYPE);
    moved.extend(from.iter().chain(&to));
    if moved.is_empty() {
        return Ok(());
    }
    let destination_only: Vec<i64> = moves
        .iter()
        .filter(|m| m.takes[DESTINATION] && !m.takes[SOURCE] && !m.takes[TYPE])
        .map(|m| m.id)
        .collect();
    if !tx
        .query(FIXED_ROUTE, &[&moved, &destination_only, &destination])
        .await?
        .is_empty()
    {
        return Err(Error::user(
            "This change would break the transfer's route. A replacement receipt or delivery can change only to another destination of the same kind. Change the location of each line in Detailed Operations for a warehouse stage or backorder.",
        ));
    }
    for (moves, target, linked, other) in [
        (&from, source, SUPPLIED_PLACE, "a location that contains it"),
        (&to, destination, AWAITED_PLACE, "a location inside it"),
    ] {
        if moves.is_empty() || target.is_none() {
            continue;
        }
        if let Some(row) = tx.query(linked, &[moves, &target]).await?.first() {
            let place: Option<String> = row.try_get(0).map_err(decode)?;
            return Err(Error::user(format!(
                "Another open transfer is linked to this one through {place}. Choose {place} or {other}, or change the location of each line in Detailed Operations.",
                place = place.as_deref().unwrap_or("its location"),
            )));
        }
    }
    Ok(())
}

/// Give the new header values in `vals` to the open moves of `records` that hold the old ones.
/// Runs before the header is written: rows of the same save that name their own values win. The
/// caller checked the write access and locked the transfers.
///
/// # Errors
///
/// A refusal for picked goods, linked work and fixed routes; the errors of the move and line writes
/// and of the reservation.
pub(crate) async fn follow_header(
    records: &Records,
    tx: &mut Transaction,
    vals: &RawVals,
) -> Result<()> {
    tx.flush().await?;
    let moves = followers(records, tx, vals).await?;
    if moves.is_empty() {
        return Ok(());
    }
    let source = vals.get("location_id").and_then(cell_id);
    let destination = vals.get("location_dest_id").and_then(cell_id);
    guard_route(tx, &moves, source, destination).await?;
    let ids: Vec<i64> = moves.iter().map(|m| m.id).collect();
    lock_move_roots(tx, &ids, &[]).await?;
    let env = records.env();
    let lines = env.records("stock.move.line")?;

    // the lines are read against the old locations of their moves
    let mut nets = HashMap::new();
    let mut carried = Vec::new();
    let mut released = Vec::new();
    let mut reserving = BTreeSet::new();
    let from: Vec<i64> = moves
        .iter()
        .filter(|m| m.takes[SOURCE])
        .map(|m| m.id)
        .collect();
    if !from.is_empty() {
        for row in tx.query(LEAVING_LINES, &[&from, &source]).await? {
            let line: i64 = row.try_get(0).map_err(decode)?;
            if row.try_get(3).map_err(decode)? {
                carried.push(line);
                continue;
            }
            if row.try_get(2).map_err(decode)? {
                return Err(Error::user(
                    "Goods of this transfer have already been picked from the old source location. Remove their lines in Detailed Operations, then change the source location.",
                ));
            }
            released.push(line);
            reserving.insert(row.try_get::<_, i64>(1).map_err(decode)?);
        }
    }
    if !released.is_empty() {
        if edits_lines(vals) {
            return Err(Error::user(
                "Save the new source location first and change the detailed operations after that. The reserved lines are replaced by stock from the new location.",
            ));
        }
        crate::move_lines::guard_lines(tx, &released, false).await?;
        reservation_changes(tx, &released, Decimal::NEGATIVE_ONE, &mut nets).await?;
    }
    let to: Vec<i64> = moves
        .iter()
        .filter(|m| m.takes[DESTINATION])
        .map(|m| m.id)
        .collect();
    let mut arriving = Vec::new();
    if !to.is_empty() {
        for row in tx.query(ARRIVING_LINES, &[&to, &destination]).await? {
            let line: i64 = row.try_get(0).map_err(decode)?;
            if !released.contains(&line) {
                arriving.push(row);
            }
        }
    }

    if !released.is_empty() {
        // given back below, in the one engine call that reserves at the new source
        tx.extension::<DeferSettle>().active = true;
        let result = lines.browse(released)?.unlink(tx).await;
        tx.extension::<DeferSettle>().active = false;
        result?;
    }
    if let Some(source) = source {
        let grouped = BTreeMap::from([(source, carried)]);
        place_lines(records, tx, vals, "location_id", grouped).await?;
    }
    write_moves(env, tx, &moves, vals).await?;

    if !from.is_empty() {
        let touched: Vec<i64> = reserving.iter().copied().collect();
        sync_moves(tx, &touched).await?;
        recompute_states(tx, &touched).await?;
        let mut confirmed: BTreeMap<i64, Vec<i64>> = BTreeMap::new();
        for m in moves.iter().filter(|m| m.takes[SOURCE] && m.confirmed) {
            confirmed.entry(m.company).or_default().push(m.id);
        }
        for ids in confirmed.values() {
            reserving.extend(reserving_now(records, tx, ids).await?);
        }
        let reserving: Vec<i64> = reserving.into_iter().collect();
        assign_moves_from(records, tx, &reserving, nets).await?;
    }
    match destination {
        Some(destination) if !arriving.is_empty() => {
            redirect(records, tx, vals, destination, &arriving).await
        }
        _ => Ok(()),
    }
}

/// Whether the save that changes the header also names rows of Detailed Operations.
fn edits_lines(vals: &RawVals) -> bool {
    vals.commands("move_line_ids")
        .is_some_and(|rows| !rows.is_empty())
}

/// Write the lines their new place in `field`; goods of one move that meet there share a line.
async fn place_lines(
    records: &Records,
    tx: &mut Transaction,
    vals: &RawVals,
    field: &'static str,
    mut grouped: BTreeMap<i64, Vec<i64>>,
) -> Result<()> {
    let joined = join_meeting_lines(records, tx, field, &mut grouped).await?;
    if !joined.is_empty() && edits_lines(vals) {
        return Err(Error::user(
            "Save the new location first and change the detailed operations after that. Lines that end up at the same location are joined.",
        ));
    }
    write_completion_field(records, tx, field, grouped).await
}

/// Write each move the header values it follows, one write per set of fields.
async fn write_moves(
    env: &Env,
    tx: &mut Transaction,
    moves: &[Follower],
    vals: &RawVals,
) -> Result<()> {
    let mut groups: BTreeMap<[bool; 5], Vec<i64>> = BTreeMap::new();
    for m in moves {
        groups.entry(m.takes).or_default().push(m.id);
    }
    let model = env.records("stock.move")?;
    for (takes, ids) in groups {
        let mut row = RawVals::new();
        for (index, field) in FOLLOWED.into_iter().enumerate() {
            let Some(cell) = vals.get(field).filter(|_| takes[index]) else {
                continue;
            };
            let target = if index == DATE { "date" } else { field };
            row.insert(target.into(), cell.clone());
        }
        if takes[TYPE] {
            // the old type's date; a type that reserves by date sets its own again
            row.insert("reservation_date".into(), Cell::Null);
        }
        let records = model.browse(ids)?;
        if takes[DESTINATION] {
            let change = HeaderDestination {
                moves: records.ids(),
                destination: row.get("location_dest_id").and_then(cell_id),
            };
            let previous = std::mem::replace(tx.extension::<HeaderDestination>(), change);
            let result = records.write(tx, row).await;
            *tx.extension::<HeaderDestination>() = previous;
            result?;
        } else {
            records.write(tx, row).await?;
        }
    }
    tx.flush().await
}

/// Send the lines `rows` of [`ARRIVING_LINES`] to `destination`, or to the bin its putaway rules
/// suggest.
async fn redirect(
    records: &Records,
    tx: &mut Transaction,
    vals: &RawVals,
    destination: i64,
    rows: &[Row],
) -> Result<()> {
    let suggests = !crate::putaway::suggesting(tx, &[destination])
        .await?
        .is_empty();
    let mut planned = crate::putaway::Planned::new();
    if suggests {
        let lines = rows
            .iter()
            .map(|row| row.try_get(0))
            .collect::<std::result::Result<Vec<i64>, _>>()
            .map_err(decode)?;
        for row in tx.query(STAYING_LINES, &[&lines]).await? {
            let company = row.try_get(0).map_err(decode)?;
            let load = crate::putaway::Load::read(
                tx,
                company,
                row.try_get(1).map_err(decode)?,
                row.try_get(3).map_err(decode)?,
                row.try_get(4).map_err(decode)?,
                None,
            )
            .await?;
            let bin = row.try_get(2).map_err(decode)?;
            planned.entry((company, bin)).or_default().push(load);
        }
    }
    let mut flagged = Vec::new();
    let mut places: BTreeMap<i64, Vec<i64>> = BTreeMap::new();
    for row in rows {
        let line: i64 = row.try_get(0).map_err(decode)?;
        let place = if suggests {
            crate::putaway::suggest(
                tx,
                row.try_get(1).map_err(decode)?,
                row.try_get(2).map_err(decode)?,
                destination,
                row.try_get(3).map_err(decode)?,
                row.try_get(4).map_err(decode)?,
                &mut planned,
            )
            .await?
            .unwrap_or(destination)
        } else {
            destination
        };
        if row.try_get::<_, bool>(5).map_err(decode)? != suggests {
            flagged.push(line);
        }
        places.entry(place).or_default().push(line);
    }
    if !flagged.is_empty() {
        records
            .env()
            .records("stock.move.line")?
            .browse(flagged)?
            .write(
                tx,
                RawVals::new().set_cell("auto_putaway", Cell::Bool(suggests)),
            )
            .await?;
    }
    place_lines(records, tx, vals, "location_dest_id", places).await
}
