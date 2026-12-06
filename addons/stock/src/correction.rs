// SPDX-License-Identifier: MIT OR Apache-2.0
//! Correction of a done move line: the one engine path that changes what a done line moved.
//!
//! A correction edits the quantity, the source or destination location or the lot of one done line
//! (kind `edit`). The line is changed in place, so the quants, the move and every read of the line see
//! the corrected truth; the history is the append-only row of `stock.move.line.correction`
//! (`seq` from 1, the values before and after, the quantity change at the destination key, the time
//! it takes effect and the time it was recorded). The database lets a done line change those four
//! columns only together with its next correction row (`stock_done_row_fixed`), so nothing but this
//! path can.
//!
//! The quants follow in **one engine call**: the old effect of the line is reversed and the new one
//! applied, netted per key, so a location that forbids negative stock refuses a correction that
//! would drive it below zero, by name, and nothing is written. Quantities of the correction row are in
//! the product unit; the change at the destination key is `-old` at the old destination key and
//! `+new` at the new one (the source key moves the opposite way).
//!
//! Refused loudly, as not supported yet: a serial-tracked product or a line with serial children, a
//! line with a source or destination package, a move that was returned, a line the valuation
//! already values. Addons that hold figures derived from done lines refuse in
//! `_check_done_line_correction` and refresh in `_after_done_line_correction`.

use std::collections::HashMap;

use erp_addon_uom::stock::product_quantity_sql;
use erp_sdk::Operation;
use erp_sdk::prelude::*;

use crate::StockMoveLine;
use crate::move_lines::{LINE_DERIVED_MOVE_FIELDS, sync_moves};
use crate::quant_engine::{QuantChange, QuantKey, apply_quant_changes_in_chunks};

fn decode(e: impl std::error::Error + Send + Sync + 'static) -> Error {
    Error::db("A move line row could not be read.").with_source(e)
}

const READ_LINE: &str = "SELECT l.company_id::int8, l.product_id::int8, l.move_id::int8, 0::int8, \
       l.membership, l.active, l.quantity, l.quantity_product_uom, l.location_id::int8, \
       l.location_dest_id::int8, l.lot_id::int8, l.owner_id::int8, l.package_id::int8, \
       l.result_package_id::int8, l.child_mode, l.correction_seq, pt.is_storable, pt.tracking, \
       l.uom_factor, l.product_uom_factor, l.product_unit_digits \
     FROM stock_move_line l \
     JOIN product_product pp ON pp.id = l.product_id \
     JOIN product_template pt ON pt.id = pp.product_tmpl_id \
     WHERE l.id = $1";

const INSERT_CORRECTION: &str = "INSERT INTO stock_move_line_correction( \
       company_id, product_id, move_line_id, seq, kind, old_quantity, new_quantity, \
       old_location_id, new_location_id, old_location_dest_id, new_location_dest_id, \
       old_lot_id, new_lot_id, old_owner_id, new_owner_id, \
       quantity_delta_old_key, quantity_delta_new_key, effective_at, recorded_at) \
     VALUES ($1, $2, $3, $4, 'edit', $5, $6, $7, $8, $9, $10, $11, $12, $13, $13, $14, $15, \
             (now() AT TIME ZONE 'UTC'), (now() AT TIME ZONE 'UTC')) \
     RETURNING id::int8";

struct Line {
    company: i64,
    product: i64,
    mv: i64,
    quantity: Decimal,
    quantity_pu: Decimal,
    location: i64,
    dest: i64,
    lot: Option<i64>,
    owner: Option<i64>,
    storable: bool,
}

fn key(l: &Line, location: i64, lot: Option<i64>) -> QuantKey {
    QuantKey::new(l.company, l.product, location)
        .lot_id(lot)
        .owner_id(l.owner)
}

#[methods(StockMoveLine, addon = "stock")]
impl StockMoveLine {
    /// Called before a done line is corrected, under the caller, with the line locked. An addon that
    /// holds figures derived from done lines and cannot follow a correction refuses here, by name.
    #[method]
    async fn _check_done_line_correction(
        _this: &RecordSet<StockMoveLine>,
        _tx: &mut Transaction,
    ) -> Result<()> {
        Ok(())
    }

    /// Called after a done line was corrected, in the same savepoint, so an addon can refresh what it
    /// derives from the done lines of its moves.
    #[method]
    async fn _after_done_line_correction(
        _this: &RecordSet<StockMoveLine>,
        _tx: &mut Transaction,
    ) -> Result<()> {
        Ok(())
    }

    /// Correct one done line: give it a new quantity (a decimal string, in the line's unit), source location,
    /// destination location or lot (a field left out stays as it is). Returns the id of the
    /// correction row. See the module documentation.
    #[method]
    #[rpc(effect = write)]
    pub async fn correct_done_line(
        this: &RecordSet<StockMoveLine>,
        tx: &mut Transaction,
        quantity: Option<String>,
        location_id: Option<i64>,
        location_dest_id: Option<i64>,
        lot_id: Option<i64>,
    ) -> Result<i64> {
        let records = this.as_records().clone();
        let id = records.ensure_one()?.int()?;
        records.check_access(tx, Operation::Write).await?;
        tx.savepoint(async move |tx| {
            tx.flush().await?;
            // lock order of the engine: transfer, move, then the line
            for lock in [
                "SELECT 1 FROM stock_picking WHERE id = (SELECT picking_id FROM stock_move_line WHERE id = $1) FOR UPDATE",
                "SELECT 1 FROM stock_move WHERE id = (SELECT move_id FROM stock_move_line WHERE id = $1) FOR UPDATE",
                "SELECT 1 FROM stock_move_line WHERE id = $1 FOR UPDATE",
            ] {
                tx.query(lock, &[&id]).await?;
            }
            let rows = tx.query(READ_LINE, &[&id]).await?;
            let row = rows
                .first()
                .ok_or_else(|| Error::user("The move line does not exist."))?;
            let line = Line {
                company: row.try_get(0).map_err(decode)?,
                product: row.try_get(1).map_err(decode)?,
                mv: row.try_get(2).map_err(decode)?,
                quantity: row.try_get(6).map_err(decode)?,
                quantity_pu: row.try_get(7).map_err(decode)?,
                location: row.try_get(8).map_err(decode)?,
                dest: row.try_get(9).map_err(decode)?,
                lot: row.try_get(10).map_err(decode)?,
                owner: row.try_get(11).map_err(decode)?,
                storable: row.try_get(16).map_err(decode)?,
            };
            let membership: String = row.try_get(4).map_err(decode)?;
            let active: bool = row.try_get(5).map_err(decode)?;
            let packaged = row.try_get::<_, Option<i64>>(12).map_err(decode)?.is_some()
                || row.try_get::<_, Option<i64>>(13).map_err(decode)?.is_some();
            let child_mode: bool = row.try_get(14).map_err(decode)?;
            let seq: i32 = row.try_get(15).map_err(decode)?;
            let tracking: String = row.try_get(17).map_err(decode)?;
            let factors: [Decimal; 2] = [
                row.try_get(18).map_err(decode)?,
                row.try_get(19).map_err(decode)?,
            ];
            let digits: i32 = row.try_get(20).map_err(decode)?;
            if membership != "done" || !active {
                return Err(Error::user(
                    "Only an active done move line can be corrected.",
                ));
            }
            if child_mode || tracking == "serial" || packaged {
                return Err(Error::user(
                    "Correcting a serial-tracked line or a line with packages is not supported yet.",
                ));
            }
            let quantity = match quantity {
                Some(text) => Decimal::from_str_exact(&text)
                    .map_err(|_| Error::user("The corrected quantity is not a number."))?,
                None => line.quantity,
            };
            let (location, dest) = (
                location_id.unwrap_or(line.location),
                location_dest_id.unwrap_or(line.dest),
            );
            let lot = lot_id.or(line.lot);
            if quantity <= Decimal::ZERO {
                return Err(Error::user(
                    "A corrected quantity must be above zero; return the goods to undo a move.",
                ));
            }
            if (quantity, location, dest, lot) == (line.quantity, line.location, line.dest, line.lot) {
                return Err(Error::user("The correction changes nothing."));
            }
            if location == dest {
                return Err(Error::user(
                    "A correction cannot make the source and destination location the same.",
                ));
            }
            if lot_id.is_some() && tracking == "none" {
                return Err(Error::user(
                    "The product is not tracked by lot, so its line has no lot to correct.",
                ));
            }
            if tracking != "none" && lot.is_none() {
                return Err(Error::user(
                    "A tracked product needs a lot on its corrected line.",
                ));
            }
            let bad_locations = tx
                .query(
                    "SELECT count(*) FROM stock_location l WHERE l.id = ANY($1) \
                     AND l.active AND (l.company_id IS NULL OR l.company_id = $2)",
                    &[&vec![location, dest], &line.company],
                )
                .await?;
            if bad_locations[0].try_get::<_, i64>(0).map_err(decode)? != 2 {
                return Err(Error::user(
                    "A corrected location must be active and belong to the company of the line.",
                ));
            }
            let returned = tx
                .query(
                    "SELECT 1 FROM stock_move WHERE origin_returned_move_id = $1 AND state <> 'cancel' LIMIT 1",
                    &[&line.mv],
                )
                .await?;
            if !returned.is_empty() {
                return Err(Error::user(
                    "A move that was returned cannot be corrected.",
                ));
            }
            let _: () = records.call(tx, "_check_done_line_correction", ()).await?;

            // the line in the product unit, the way the unit service converts it
            let converted = product_quantity_sql("q", "uf", "puf", "d").map_err(|e| {
                Error::internal("The product-unit conversion of a line could not be built.")
                    .with_source(e)
            })?;
            let new_pu: Decimal = tx
                .query(
                    &format!(
                        "SELECT {converted} FROM (SELECT $1::numeric AS q, $2::numeric AS uf, \
                         $3::numeric AS puf, $4::int AS d) c"
                    ),
                    &[&quantity, &factors[0], &factors[1], &digits],
                )
                .await?[0]
                .try_get(0)
                .map_err(decode)?;

            // reverse the old effect, apply the new one: one engine call
            if line.storable {
                let mut nets: HashMap<QuantKey, Decimal> = HashMap::new();
                for (k, q) in [
                    (key(&line, line.location, line.lot), line.quantity_pu),
                    (key(&line, line.dest, line.lot), -line.quantity_pu),
                    (key(&line, location, lot), -new_pu),
                    (key(&line, dest, lot), new_pu),
                ] {
                    *nets.entry(k).or_default() += q;
                }
                let changes: Vec<QuantChange> = nets
                    .into_iter()
                    .filter(|(_, q)| !q.is_zero())
                    .map(|(k, q)| QuantChange::new(k, q, Decimal::ZERO))
                    .collect();
                apply_quant_changes_in_chunks(tx, &changes).await?;
            }

            let uid = records.env().uid();
            let next = seq + 1;
            let correction: i64 = tx
                .query(
                INSERT_CORRECTION,
                &[
                    &line.company,
                    &line.product,
                    &id,
                    &next,
                    &line.quantity_pu,
                    &new_pu,
                    &line.location,
                    &location,
                    &line.dest,
                    &dest,
                    &line.lot,
                    &lot,
                    &line.owner,
                    &-line.quantity_pu,
                    &new_pu,
                ],
            )
            .await?[0]
                .try_get(0)
                .map_err(decode)?;
            tx.execute(
                "UPDATE stock_move_line l SET quantity = $2, quantity_product_uom = $3, \
                   location_id = $4, location_dest_id = $5, lot_id = $6, correction_seq = $7, \
                   write_uid = $8, write_date = (now() AT TIME ZONE 'UTC') WHERE l.id = $1",
                &[&id, &quantity, &new_pu, &location, &dest, &lot, &next, &uid],
            )
            .await?;
            sync_moves(tx, &[line.mv]).await?;
            let env = records.env();
            // relational columns cannot be announced as external changes: drop them from the cache
            tx.invalidate_records(
                &records,
                Some(&[
                    "quantity",
                    "quantity_product_uom",
                    "location_id",
                    "location_dest_id",
                    "lot_id",
                    "correction_seq",
                    "write_date",
                ]),
            )
            .await?;
            env.records("stock.move")?
                .browse([line.mv])?
                .modified_external(tx, &LINE_DERIVED_MOVE_FIELDS)
                .await?;
            let _: () = records.call(tx, "_after_done_line_correction", ()).await?;
            Ok(correction)
        })
        .await
    }
}
