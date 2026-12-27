// SPDX-License-Identifier: MIT OR Apache-2.0
use erp_sdk::{Operation, prelude::*};

use crate::{count::CountScope, db_err, keeps_expiration, scope::require_read};

/// Picking is locked before the session on every operation touching both documents.
pub(super) async fn lock_for_session(tx: &mut Transaction, session: i64) -> Result<()> {
    tx.query("SELECT p.id FROM stock_picking p JOIN stock_barcode_session s ON p.id=s.picking_id WHERE s.id=$1 FOR UPDATE OF p", &[&session]).await?;
    Ok(())
}

pub(super) async fn lock_target(
    env: &Env,
    tx: &mut Transaction,
    picking: i64,
    company: i64,
) -> Result<Records> {
    let rec = env.records("stock.picking")?.browse([picking])?;
    rec.check_access(tx, Operation::Write).await?;
    let rows = tx
        .query(
            "SELECT id FROM stock_picking WHERE id=$1 AND company_id=$2 FOR UPDATE",
            &[&picking, &company],
        )
        .await?;
    if rows.is_empty() {
        return Err(Error::user(
            "Choose a transfer belonging to the scan session’s company.",
        ));
    }
    Ok(rec)
}

pub(super) async fn bin_sides(
    tx: &mut Transaction,
    picking: i64,
    location: i64,
) -> Result<(bool, bool)> {
    let rows = tx.query("SELECT l.parent_path LIKE src.parent_path || '%', l.parent_path LIKE dst.parent_path || '%'
        FROM stock_picking p JOIN stock_location src ON src.id=p.location_id JOIN stock_location dst ON dst.id=p.location_dest_id
        JOIN stock_location l ON l.id=$2 AND l.active AND (l.company_id IS NULL OR l.company_id=p.company_id) WHERE p.id=$1",
        &[&picking,&location]).await?;
    let row = rows
        .first()
        .ok_or_else(|| Error::user("Choose an active bin available to this transfer."))?;
    Ok((
        row.try_get(0).map_err(db_err)?,
        row.try_get(1).map_err(db_err)?,
    ))
}

pub(super) struct Scan<'a> {
    pub picking: i64,
    pub company: i64,
    pub product: i64,
    pub unit: i64,
    pub tracking: &'a str,
    pub source: Option<i64>,
    pub destination: Option<i64>,
    pub scope: CountScope,
    pub quantity: Decimal,
    pub lot_name: Option<&'a str>,
    pub expiration: Option<DateTime>,
}

fn scanned_quantity(
    previous: Decimal,
    picked: bool,
    increment: Decimal,
    serial: bool,
) -> Result<Decimal> {
    let next = if picked {
        previous
            .checked_add(increment)
            .ok_or_else(|| Error::validation("Scanned quantity exceeds the supported range."))?
    } else {
        increment
    };
    if serial && next != Decimal::ONE {
        return Err(Error::user(
            "This serial number has already been scanned on the transfer.",
        ));
    }
    Ok(next)
}

/// A lot that arrives gets the expiration date of its label. Goods in stock keep that of their lot.
async fn note_expiration(tx: &mut Transaction, line: &Records, date: DateTime) -> Result<()> {
    let env = line.env();
    if !keeps_expiration(env, "stock.move.line") {
        return Ok(());
    }
    let source = line.related(tx, "location_id").await?;
    if matches!(source.cell(tx, "usage").await?, Cell::Str(usage) if matches!(usage.as_ref(), "internal" | "transit"))
    {
        return Ok(());
    }
    let label = Date::context_today_at(env.tz(), date)?;
    if let Cell::DateTime(known) = line.cell(tx, "expiration_date").await? {
        let known = Date::context_today_at(env.tz(), known)?;
        if known == label {
            return Ok(());
        }
        return Err(Error::user(format!(
            "This label expires on {label}, but the same lot on this transfer expires on {known}. Check the lot number and the date on the goods.",
        )));
    }
    line.write(
        tx,
        RawVals::new().set_cell("expiration_date", Cell::DateTime(date)),
    )
    .await
}

/// What a scan did to the transfer.
pub(super) struct Staged {
    pub destination: i64,
    pub progress: String,
    pub line: i64,
    /// What an open line held before its first scan replaced it, in the product unit; else zero.
    pub replaced: Decimal,
}

pub(super) async fn stage(
    env: &Env,
    tx: &mut Transaction,
    session: i64,
    scan: &Scan<'_>,
) -> Result<Staged> {
    let picking = lock_target(env, tx, scan.picking, scan.company).await?;
    let state = picking.cell(tx, "state").await?;
    if matches!(&state, Cell::Str(s) if matches!(s.as_ref(),"done"|"cancel")) {
        return Err(Error::user("Open a transfer that is still in progress."));
    }
    if state == Cell::Str("draft".into()) {
        picking.call::<(), ()>(tx, "action_confirm", ()).await?;
        tx.flush().await?;
    }
    let src = picking.related(tx, "location_id").await?.int()?;
    let dst = picking.related(tx, "location_dest_id").await?.int()?;
    if let Some(loc) = scan.source {
        require_read(env, tx, "stock.location", loc).await?;
        if !bin_sides(tx, scan.picking, loc).await?.0 {
            return Err(Error::user(
                "The scanned source bin is outside this transfer’s source.",
            ));
        }
    }
    if let Some(loc) = scan.destination {
        require_read(env, tx, "stock.location", loc).await?;
        if !bin_sides(tx, scan.picking, loc).await?.1 {
            return Err(Error::user(
                "The scanned destination bin is outside this transfer’s destination.",
            ));
        }
    }
    let source = scan.source.unwrap_or(src);
    let destination = scan.destination.unwrap_or(dst);
    let lot_name = scan.lot_name;
    let lot_id:Option<i64>=match lot_name {
        Some(name)=>tx.query("SELECT id FROM stock_lot WHERE product_id=$1 AND name=$2 AND (company_id=$3 OR company_id IS NULL)
                  ORDER BY company_id NULLS LAST, id LIMIT 1", &[&scan.product,&name,&scan.company]).await?.first().map(|r|r.try_get(0)).transpose().map_err(db_err)?,
        None=>None
    };
    if let Some(id) = lot_id {
        require_read(env, tx, "stock.lot", id).await?;
    }
    let lines = tx.query(
        "WITH matches AS (
             SELECT l.id,l.location_id,l.package_id,l.owner_id,l.quantity_product_uom,l.picked,l.move_id,
                    l.location_dest_id,l.result_package_id,m.product_qty
             FROM stock_move_line l JOIN stock_move m ON m.id=l.move_id
             WHERE l.picking_id=$1 AND l.product_id=$2 AND l.membership='open' AND l.active
               AND (($3::bigint IS NOT NULL AND l.lot_id=$3) OR (l.lot_id IS NULL AND l.lot_name IS NOT DISTINCT FROM $4))
               AND ($5::bigint IS NULL OR l.location_id=$5)
               AND (l.package_id IS NOT DISTINCT FROM $6 OR ($6::bigint IS NULL AND NOT $8))
               AND (l.owner_id IS NOT DISTINCT FROM $7 OR ($7::bigint IS NULL AND NOT $8))
          ), scopes AS (
             SELECT count(*) AS n FROM (SELECT DISTINCT location_id,package_id,owner_id FROM matches LIMIT 2) physical
          ), progress AS (
             SELECT move_id,sum(quantity_product_uom) AS scanned FROM stock_move_line
             WHERE picking_id=$1 AND product_id=$2 AND active AND membership='open' AND picked GROUP BY move_id
          )
          SELECT m.id,m.location_id,m.package_id,m.owner_id,m.quantity_product_uom,m.picked,m.move_id,
                 scopes.n, bool_or(m.picked) OVER (), m.product_qty - COALESCE(p.scanned,0)
            FROM matches m CROSS JOIN scopes LEFT JOIN progress p ON m.move_id=p.move_id
            ORDER BY (m.product_qty - COALESCE(p.scanned,0) >= $9) DESC,m.move_id,m.picked DESC,m.id LIMIT 2",
        &[&scan.picking,&scan.product,&lot_id,&lot_name,&scan.source,&scan.scope.package,&scan.scope.owner,&scan.scope.exact,&scan.quantity],
    ).await?;
    if let Some(line) = lines.first() {
        if line.try_get::<_, i64>(7).map_err(db_err)? > 1 {
            return Err(Error::user(
                "This item is reserved in several bins, pallets or ownership balances. Select the source bin, pallet and owner before scanning.",
            ));
        }
        if scan.tracking == "serial" && line.try_get::<_, bool>(8).map_err(db_err)? {
            return Err(Error::user(
                "This serial number has already been scanned on the transfer.",
            ));
        }
        let room: Decimal = line.try_get(9).map_err(db_err)?;
        if room < scan.quantity {
            return Err(Error::user(
                "The scanned quantity exceeds the remaining demand on this move. Split the scan or adjust its demand in detailed operations.",
            ));
        }
    }
    let line_model = env.records("stock.move.line")?;
    let move_id: i64;
    let mut replaced = Decimal::ZERO;
    let staged = if let Some(line) = lines.first() {
        let id: i64 = line.try_get(0).map_err(db_err)?;
        let prev = line.try_get(4).map_err(db_err)?;
        let picked: bool = line.try_get(5).map_err(db_err)?;
        move_id = line.try_get(6).map_err(db_err)?;
        if !picked {
            replaced = prev;
        }
        let next = scanned_quantity(prev, picked, scan.quantity, scan.tracking == "serial")?;
        let rec = line_model.browse([id])?;
        let mut values = RawVals::new()
            .set_cell("quantity", Cell::Decimal(next))
            .set_cell("uom_id", Cell::Id(scan.unit))
            .set_cell("picked", Cell::Bool(true));
        if let Some(loc) = scan.destination {
            values.insert("location_dest_id".into(), Cell::Id(loc));
        }
        rec.write(tx, values).await?;
        rec
    } else {
        if !tx
            .query(
                "SELECT 1 FROM stock_location WHERE id=$1 AND usage='internal'",
                &[&source],
            )
            .await?
            .is_empty()
        {
            scan.scope
                .validate(tx, scan.company, source, scan.product, lot_name)
                .await?;
        }
        let moves = tx.query(
            "SELECT m.id,m.product_qty - COALESCE(sum(l.quantity_product_uom),0) AS room FROM stock_move m LEFT JOIN stock_move_line l ON l.move_id=m.id AND l.active AND l.membership='open' AND l.picked
             WHERE m.picking_id=$1 AND m.product_id=$2 AND m.state NOT IN ('done','cancel') GROUP BY m.id
             ORDER BY (m.product_qty - COALESCE(sum(l.quantity_product_uom),0) >= $3) DESC,m.id LIMIT 1",
            &[&scan.picking,&scan.product,&scan.quantity],
        ).await?;
        move_id = if let Some(mv) = moves.first() {
            let room: Decimal = mv.try_get(1).map_err(db_err)?;
            if room < scan.quantity {
                return Err(Error::user(
                    "The scanned quantity exceeds remaining demand. Split the scan or adjust the demand before continuing.",
                ));
            }
            mv.try_get(0).map_err(db_err)?
        } else {
            env.records("stock.move")?
                .create(
                    tx,
                    vec![
                        RawVals::new()
                            .set_cell("picking_id", Cell::Id(scan.picking))
                            .set_cell("product_id", Cell::Id(scan.product))
                            .set_cell("product_uom_qty", Cell::Decimal(scan.quantity))
                            .set_cell("uom_id", Cell::Id(scan.unit))
                            .set_cell("location_id", Cell::Id(source))
                            .set_cell("location_dest_id", Cell::Id(destination))
                            .set_cell("scan_session_id", Cell::Id(session)),
                    ],
                )
                .await?
                .int()?
        };
        let mut values = RawVals::new()
            .set_cell("move_id", Cell::Id(move_id))
            .set_cell("uom_id", Cell::Id(scan.unit))
            .set_cell("location_id", Cell::Id(source))
            .set_cell("quantity", Cell::Decimal(scan.quantity))
            .set_cell("picked", Cell::Bool(true));
        if let Some(loc) = scan.destination {
            values.insert("location_dest_id".into(), Cell::Id(loc));
        }
        if let Some(id) = lot_id {
            values.insert("lot_id".into(), Cell::Id(id));
        } else if let Some(name) = lot_name {
            values.insert("lot_name".into(), Cell::Str(name.into()));
        }
        scan.scope.add_to(&mut values);
        line_model.create(tx, vec![values]).await?
    };
    if let Some(date) = scan.expiration {
        note_expiration(tx, &staged, date).await?;
    }
    let destination = staged.related(tx, "location_dest_id").await?.int()?;
    tx.flush().await?;
    let rows=tx.query("SELECT m.product_qty, COALESCE(sum(l.quantity_product_uom) FILTER (WHERE l.picked AND l.membership='open' AND l.active),0)
        FROM stock_move m LEFT JOIN stock_move_line l ON l.move_id=m.id WHERE m.id=$1 GROUP BY m.id",&[&move_id]).await?;
    let stats = rows
        .first()
        .ok_or_else(|| Error::invariant("Missing scan progress."))?;
    let required: Decimal = stats.try_get(0).map_err(db_err)?;
    let scanned: Decimal = stats.try_get(1).map_err(db_err)?;
    Ok(Staged {
        destination,
        progress: format!(
            "Scanned {scanned} of {required} · {} remaining.",
            (required - scanned).max(Decimal::ZERO)
        ),
        line: staged.int()?,
        replaced,
    })
}

/// Mark the moves that a scan added to the transfer, so that a cancelled session takes them back.
pub(super) async fn mark_added(
    tx: &mut Transaction,
    picking: &Records,
    known: &[i64],
    session: i64,
) -> Result<()> {
    tx.flush().await?;
    let added = tx
        .query(
            "SELECT id FROM stock_move WHERE picking_id=$1 AND id<>ALL($2)",
            &[&picking.int()?, &known],
        )
        .await?;
    let added = ids(&added)?;
    if added.is_empty() {
        return Ok(());
    }
    picking
        .env()
        .records("stock.move")?
        .browse(added)?
        .write(
            tx,
            RawVals::new().set_cell("scan_session_id", Cell::Id(session)),
        )
        .await
}

pub(super) fn ids(rows: &[erp_sdk::Row]) -> Result<Vec<i64>> {
    rows.iter()
        .map(|row| row.try_get(0))
        .collect::<std::result::Result<_, _>>()
        .map_err(db_err)
}

/// Take the scans of a cancelled session off its transfer. The caller holds the transfer and the
/// session. A line that a scan created goes; a line that was there before gets its quantity back,
/// at a stock location as far as the stock is still free. Quantities of other sessions stay.
/// Returns how many scans are not linked to a line, because they were recorded before the link
/// existed or because somebody has deleted the line.
pub(super) async fn undo(
    env: &Env,
    tx: &mut Transaction,
    session: i64,
    picking: &Records,
) -> Result<i64> {
    let picking_id = picking.int()?;
    let line_model = env.records("stock.move.line")?;
    // Counted first: deleting a line below removes the link of its scans.
    let unlinked = tx
        .query(
            "SELECT count(*) FROM stock_barcode_scan_line \
             WHERE session_id=$1 AND product_id IS NOT NULL AND move_line_id IS NULL",
            &[&session],
        )
        .await?;
    let unlinked = ids(&unlinked)?[0];
    let packages = tx
        .query(
            "SELECT DISTINCT s.package_id FROM stock_barcode_scan_line s \
             WHERE s.session_id=$1 AND s.product_id IS NULL AND s.package_id IS NOT NULL AND NOT EXISTS ( \
           SELECT 1 FROM stock_barcode_scan_line o JOIN stock_barcode_session os ON os.id=o.session_id \
           WHERE o.package_id=s.package_id AND o.product_id IS NULL AND os.id<>$1 \
             AND os.picking_id=$2 AND os.state='open')",
            &[&session, &picking_id],
        )
        .await?;
    let packages = ids(&packages)?;
    let mut reserve = !packages.is_empty();
    for package in packages {
        picking
            .call::<(i64,), ()>(tx, "_release_whole_package", (package,))
            .await?;
    }
    let rows = tx
        .query(
            "SELECT l.id, l.quantity_product_uom, s.scanned, s.moved, pt.uom_id, m.location_dest_id, \
                    src.usage IN ('internal','transit'), \
                    (SELECT r.replaced_quantity FROM stock_barcode_scan_line r \
                     WHERE r.move_line_id=l.id AND r.replaced_quantity<>0 ORDER BY r.id DESC LIMIT 1) \
             FROM (SELECT sl.move_line_id, sum(sl.quantity) AS scanned, bool_or(sl.location_id=bs.scan_destination_id) AS moved \
                   FROM stock_barcode_scan_line sl JOIN stock_barcode_session bs ON bs.id=sl.session_id \
                   WHERE sl.session_id=$1 GROUP BY sl.move_line_id) s \
             JOIN stock_move_line l ON l.id=s.move_line_id AND l.membership='open' AND l.active \
             JOIN stock_move m ON m.id=l.move_id \
             JOIN stock_location src ON src.id=l.location_id \
             JOIN product_product pp ON pp.id=l.product_id \
             JOIN product_template pt ON pt.id=pp.product_tmpl_id ORDER BY l.id",
            &[&session],
        )
        .await?;
    let mut created = Vec::new();
    for row in rows {
        let line: i64 = row.try_get(0).map_err(db_err)?;
        let held: Decimal = row.try_get(1).map_err(db_err)?;
        let scanned: Decimal = row.try_get(2).map_err(db_err)?;
        let replaced: Option<Decimal> = row.try_get(7).map_err(db_err)?;
        let mut vals = RawVals::new().set_cell("uom_id", Cell::Id(row.try_get(4).map_err(db_err)?));
        let left = held - scanned;
        if left > Decimal::ZERO {
            vals.insert("quantity".into(), Cell::Decimal(left));
        } else if let Some(before) = replaced {
            // Another transfer may have reserved what the scan had released.
            let stocked: bool = row.try_get(6).map_err(db_err)?;
            reserve |= stocked;
            let quantity = if stocked { before.min(held) } else { before };
            vals.insert("quantity".into(), Cell::Decimal(quantity));
            vals.insert("picked".into(), Cell::Bool(false));
            if row.try_get::<_, Option<bool>>(3).map_err(db_err)? == Some(true) {
                vals.insert(
                    "location_dest_id".into(),
                    Cell::Id(row.try_get(5).map_err(db_err)?),
                );
            }
        } else {
            created.push(line);
            continue;
        }
        line_model.browse([line])?.write(tx, vals).await?;
    }
    line_model.browse(created)?.unlink(tx).await?;
    tx.flush().await?;
    let added = tx
        .query(
            "SELECT id FROM stock_move m \
             WHERE m.scan_session_id=$1 AND m.state NOT IN ('done','cancel') \
               AND NOT EXISTS (SELECT 1 FROM stock_move_line l WHERE l.move_id=m.id AND l.active)",
            &[&session],
        )
        .await?;
    env.records("stock.move")?
        .browse(ids(&added)?)?
        .unlink(tx)
        .await?;
    tx.flush().await?;
    let open = tx
        .query(
            "SELECT 1 FROM stock_move \
             WHERE picking_id=$1 AND state NOT IN ('done','cancel') LIMIT 1",
            &[&picking_id],
        )
        .await?;
    if reserve && !open.is_empty() {
        picking.call::<(), ()>(tx, "action_assign", ()).await?;
    }
    Ok(unlinked)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn first_scan_replaces_the_reservation_and_later_scans_accumulate() {
        assert_eq!(
            scanned_quantity(5.into(), false, Decimal::ONE, false).unwrap(),
            Decimal::ONE
        );
        assert_eq!(
            scanned_quantity(Decimal::ONE, true, Decimal::ONE, false).unwrap(),
            2.into()
        );
        assert!(scanned_quantity(Decimal::ONE, false, Decimal::ONE, true).is_ok());
        assert!(scanned_quantity(Decimal::ONE, true, Decimal::ONE, true).is_err());
    }
}
