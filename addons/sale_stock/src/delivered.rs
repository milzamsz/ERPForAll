// SPDX-License-Identifier: MIT OR Apache-2.0
//! Delivered Sales quantities come from the private direct-shipment association.

use std::collections::{BTreeMap, BTreeSet};

use erp_addon_sale::SaleOrderLine;
use erp_addon_stock::stock_move_line::StockMoveLine;
use erp_sdk::Operation;
use erp_sdk::migrations::SemverVersion;
use erp_sdk::prelude::*;

#[extend(SaleOrderLine, addon = "sale_stock")]
struct DeliveredLine {
    #[field(selection, selection_add = [("stock_move", "Stock Moves")], ondelete = [("stock_move", "set default")])]
    qty_delivered_method: Option<Arc<str>>,
}

fn decode(error: impl std::error::Error + Send + Sync + 'static) -> Error {
    Error::db("Reading the sales delivery quantities failed.").with_source(error)
}

async fn linked(tx: &mut Transaction, ids: &[i64]) -> Result<Vec<i64>> {
    let rows = tx
        .query(
            "SELECT DISTINCT sale_line_id FROM sale_stock_delivery_move_link
             WHERE sale_line_id=ANY($1) ORDER BY sale_line_id",
            &[&ids],
        )
        .await?;
    rows.iter()
        .map(|row| row.try_get(0).map_err(decode))
        .collect()
}

/// Per delivered line slot of the lines `$1`: the units shipped (`gross`), those that came back and
/// were not replaced (`returned`), and those `planned` on open transfers, all in the line's unit or
/// the component's own.
fn slots_cte() -> Result<String> {
    let convert =
        erp_addon_uom::stock::product_quantity_sql("qty", "source_factor", "dest_factor", "digits")
            .map_err(|error| {
                Error::invariant("Cannot convert sales delivery units.").with_source(error)
            })?;
    Ok(format!(
        "WITH sources AS (
             SELECT l.id, root.product_id, CASE WHEN link.bundle_slot IS NULL THEN l.product_uom_id ELSE root.uom_id END AS unit, u.factor AS target_factor,
                    link.company_id, root.id AS move, root.picking_id AS picking, link.bundle_slot,
                    CASE WHEN link.bundle_slot IS NULL THEN 1::numeric ELSE (part->>'qty')::numeric END AS per
             FROM sale_stock_delivery_move_link link
             JOIN sale_order_line l ON l.id=link.sale_line_id AND l.company_id=link.company_id
             JOIN sale_stock_delivery_link header ON header.order_id=l.order_id AND header.company_id=l.company_id
             JOIN stock_move root ON root.id=link.move_id AND root.company_id=link.company_id AND root.picking_id=header.picking_id
             JOIN uom_uom u ON u.id=CASE WHEN link.bundle_slot IS NULL THEN l.product_uom_id ELSE root.uom_id END
             LEFT JOIN LATERAL jsonb_array_elements(l.bundle_snapshot->'parts') part ON (part->>'slot')::bigint=link.bundle_slot
             WHERE l.id=ANY($1)
         ), shipments AS (
             SELECT s.*,m.id AS shipment,m.picking_id AS transfer
             FROM sources s JOIN stock_move m ON (m.id=s.move OR m.backorder_root_move_id=s.move)
                 AND m.company_id=s.company_id AND m.product_id=s.product_id
         ), actual AS (
             SELECT s.id,s.move,s.transfer,m.id=s.shipment AS shipped,s.target_factor AS dest_factor,m.uom_factor AS source_factor,
                    part.qty,m.product_unit_digits AS digits,m.uom_id=s.unit AS same_unit,part.sign
             FROM shipments s
             JOIN stock_move m ON (m.id=s.shipment OR m.origin_returned_move_id=s.shipment)
                              AND (m.state='done' OR (m.id=s.shipment AND m.state<>'cancel'))
                              AND m.is_scrap IS NOT TRUE
                              AND m.product_id=s.product_id AND m.company_id=s.company_id
             JOIN stock_picking p ON p.id=m.picking_id AND p.company_id=s.company_id
             JOIN stock_location src ON src.id=m.location_id
             JOIN stock_location dst ON dst.id=m.location_dest_id
             CROSS JOIN LATERAL (
                 SELECT CASE WHEN m.state<>'done' THEN m.product_uom_qty
                             WHEN m.id=s.shipment AND p.return_id IS NOT NULL THEN -m.quantity
                             ELSE m.quantity END AS qty,
                        CASE WHEN m.state<>'done' THEN 0 WHEN p.return_id IS NULL THEN 1 ELSE -1 END AS sign
             ) part
             WHERE (m.id=s.shipment AND src.usage='internal' AND dst.usage='customer')
                OR (m.origin_returned_move_id=s.shipment AND p.return_id=s.transfer
                    AND src.usage='customer' AND dst.usage='internal')
         ), units AS (
            SELECT id,move,transfer,shipped,sign,CASE WHEN same_unit THEN qty ELSE {convert} END AS qty FROM actual
         ), fulfilled AS (
            SELECT s.id,s.move,s.product_id,s.bundle_slot,s.per,
            COALESCE(SUM(a.qty) FILTER(WHERE a.sign=1),0) AS gross,
            COALESCE(SUM(a.qty) FILTER(WHERE a.sign=-1),0) AS returned,
            COALESCE(SUM(a.qty) FILTER(WHERE a.sign=0),0) AS planned
            FROM sources s LEFT JOIN units a ON a.move=s.move GROUP BY s.id,s.move,s.product_id,s.bundle_slot,s.per
         )"
    ))
}

fn quantity_query() -> Result<String> {
    Ok(format!(
        "{} SELECT id,MIN(CASE WHEN bundle_slot IS NULL THEN gross-returned ELSE FLOOR((gross-returned)/per) END)::numeric AS delivered FROM fulfilled GROUP BY id ORDER BY id",
        slots_cte()?
    ))
}

async fn quantities(tx: &mut Transaction, ids: &[i64]) -> Result<BTreeMap<RecId, Decimal>> {
    let rows = tx.query(&quantity_query()?, &[&ids]).await?;
    rows.iter()
        .map(|row| {
            let id = RecId::from_real(row.try_get(0).map_err(decode)?)
                .ok_or_else(|| Error::invariant("Invalid linked sales line."))?;
            Ok((id, row.try_get(1).map_err(decode)?))
        })
        .collect()
}

/// What the transfers of one line slot already cover.
pub(super) struct Coverage {
    /// The first move of the slot; later demand is linked to it.
    pub(super) root: i64,
    pub(super) product: i64,
    /// Shipped less returned, plus what is planned on open transfers.
    pub(super) quantity: Decimal,
}

/// The coverage of `lines` that have a transfer, by line and package slot.
pub(super) async fn coverage(
    tx: &mut Transaction,
    lines: &[i64],
) -> Result<BTreeMap<(i64, Option<i64>), Coverage>> {
    let sql = format!(
        "{} SELECT id,bundle_slot,move,product_id,gross-returned+planned FROM fulfilled",
        slots_cte()?
    );
    tx.query(&sql, &[&lines])
        .await?
        .iter()
        .map(|row| {
            Ok((
                (
                    row.try_get(0).map_err(decode)?,
                    row.try_get(1).map_err(decode)?,
                ),
                Coverage {
                    root: row.try_get(2).map_err(decode)?,
                    product: row.try_get(3).map_err(decode)?,
                    quantity: row.try_get(4).map_err(decode)?,
                },
            ))
        })
        .collect()
}

/// The lines of `orders`.
pub(super) async fn order_lines(tx: &mut Transaction, orders: &[i64]) -> Result<Vec<i64>> {
    tx.query(
        "SELECT id FROM sale_order_line WHERE order_id=ANY($1) ORDER BY id",
        &[&orders],
    )
    .await?
    .iter()
    .map(|row| row.try_get(0).map_err(decode))
    .collect()
}

/// Those of `lines` on a confirmed order with goods that are ordered, not delivered and on no
/// open transfer: line, order, and whether the warehouse that delivers them is known. Goods without
/// a transfer whose delivered quantity was entered by hand stay with the person who enters it, and
/// so do the orders of a company without a delivery warehouse.
pub(super) async fn lacking(tx: &mut Transaction, lines: &[i64]) -> Result<Vec<(i64, i64, bool)>> {
    let sql = format!(
        "{} SELECT DISTINCT l.id,l.order_id,f.id IS NOT NULL OR sent.known OR warehouses.usable=1
         FROM sale_order_line l
         JOIN sale_order o ON o.id=l.order_id AND o.state='sale'
         JOIN product_product p ON p.id=l.product_id JOIN product_template t ON t.id=p.product_tmpl_id
         LEFT JOIN fulfilled f ON f.id=l.id
         CROSS JOIN LATERAL (SELECT o.warehouse_id IS NOT NULL OR EXISTS (
             SELECT 1 FROM sale_stock_delivery_link link WHERE link.order_id=o.id) AS known) sent
         CROSS JOIN LATERAL (SELECT count(*) AS usable FROM stock_warehouse w
             WHERE w.company_id=o.company_id AND w.active
               AND (w.delivery_route_id IS NOT NULL OR w.delivery_steps IN ('pick_ship','pick_pack_ship'))) warehouses
         WHERE l.id=ANY($1) AND l.display_type IS NULL AND l.is_downpayment IS NOT TRUE
           AND l.product_uom_qty>0 AND (t.type='consu' OR l.bundle_snapshot->>'mode'='pick')
           AND CASE WHEN f.id IS NOT NULL THEN l.product_uom_qty*f.per > f.gross-f.returned+f.planned
                    ELSE COALESCE(l.qty_delivered,0)=0 AND (sent.known OR warehouses.usable>0) END",
        slots_cte()?
    );
    tx.query(&sql, &[&lines])
        .await?
        .iter()
        .map(|row| {
            Ok((
                row.try_get(0).map_err(decode)?,
                row.try_get(1).map_err(decode)?,
                row.try_get(2).map_err(decode)?,
            ))
        })
        .collect()
}

/// The lines of [`lacking`] that Create Delivery sends, each with its order.
pub(super) async fn undelivered(tx: &mut Transaction, lines: &[i64]) -> Result<BTreeMap<i64, i64>> {
    Ok(lacking(tx, lines)
        .await?
        .into_iter()
        .filter(|(_, _, placed)| *placed)
        .map(|(line, order, _)| (line, order))
        .collect())
}

/// Product, unit and quantity that a line asks for.
pub(super) type Ordered = (Option<i64>, Option<i64>, Decimal);

/// What those of `lines` ask for that belong to a confirmed order open to changes.
pub(super) async fn ordered(tx: &mut Transaction, lines: &[i64]) -> Result<BTreeMap<i64, Ordered>> {
    tx.query(
        "SELECT l.id,l.product_id,l.product_uom_id,l.product_uom_qty FROM sale_order_line l
         JOIN sale_order o ON o.id=l.order_id
         WHERE l.id=ANY($1) AND l.display_type IS NULL AND o.state='sale' AND o.locked IS NOT TRUE",
        &[&lines],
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

/// Detach `lines` from transfers that were all cancelled, so that the lines can be changed or
/// deleted and start with a new delivery. The cancelled transfers stay with the order.
pub(super) async fn release(tx: &mut Transaction, lines: &Records) -> Result<()> {
    tx.flush().await?;
    let released = tx
        .query(
            "DELETE FROM sale_stock_delivery_move_link link WHERE link.sale_line_id=ANY($1)
               AND NOT EXISTS (SELECT 1 FROM stock_move m
                   WHERE (m.id=link.move_id OR m.backorder_root_move_id=link.move_id) AND m.state<>'cancel')
             RETURNING link.sale_line_id",
            &[&lines.ids()],
        )
        .await?
        .iter()
        .map(|row| row.try_get(0).map_err(decode))
        .collect::<Result<std::collections::BTreeSet<i64>>>()?;
    if released.is_empty() {
        return Ok(());
    }
    let lines = lines.browse(released)?;
    tx.execute(
        "UPDATE sale_order_line SET qty_delivered=0,qty_delivered_method='manual' WHERE id=ANY($1)",
        &[&lines.ids()],
    )
    .await?;
    lines
        .modified_external(tx, &["qty_delivered", "qty_delivered_method"])
        .await
}

async fn lock_lines(tx: &mut Transaction, ids: &[i64]) -> Result<()> {
    tx.query(
        "SELECT id FROM sale_order_line WHERE id=ANY($1) ORDER BY id FOR UPDATE",
        &[&ids],
    )
    .await?;
    Ok(())
}

/// Store the delivered quantity of the linked lines `ids`; returns those that changed.
async fn store_delivered(tx: &mut Transaction, ids: &[i64]) -> Result<BTreeSet<i64>> {
    tx.query(
        &format!(
            "UPDATE sale_order_line l SET qty_delivered=v.delivered, qty_delivered_method='stock_move'
             FROM ({}) v
             WHERE l.id=v.id AND (l.qty_delivered,l.qty_delivered_method) IS DISTINCT FROM (v.delivered,'stock_move')
             RETURNING l.id",
            quantity_query()?
        ),
        &[&ids],
    )
    .await?
    .iter()
    .map(|row| row.try_get(0).map_err(decode))
    .collect()
}

pub(super) async fn refresh(tx: &mut Transaction, lines: &Records) -> Result<()> {
    if lines.is_empty() {
        return Ok(());
    }
    tx.flush().await?;
    let ids = lines.ids();
    lock_lines(tx, &ids).await?;
    // Different backorders may return different slots with the same complete-kit count.
    // Make their stock and billing projections share one sale-line snapshot on retry.
    tx.execute(
        "UPDATE sale_order_line SET write_date=write_date WHERE id=ANY($1) AND bundle_snapshot IS NOT NULL",
        &[&ids],
    ).await?;
    // Each return references just one shipment. Components sent separately can
    // come back separately, even when a backorder split a single package.
    let check = format!(
        "{}, sent AS (
            SELECT s.id,u.transfer,s.move,s.bundle_slot,s.per,
                   SUM(ABS(u.qty)) FILTER (WHERE u.shipped) AS issued,
                   COALESCE(SUM(u.qty) FILTER (WHERE NOT u.shipped),0) AS returned
              FROM units u JOIN sources s ON s.move=u.move JOIN sale_order_line l ON l.id=s.id
             WHERE l.bundle_snapshot->>'returns'='whole' AND u.sign<>0
             GROUP BY s.id,u.transfer,s.move,s.bundle_slot,s.per
        )
        SELECT id FROM sent WHERE issued>0 GROUP BY id,transfer
        HAVING bool_or(bundle_slot IS NULL AND (MOD(issued,1)<>0 OR MOD(returned,1)<>0))
          OR (NOT bool_and(issued=returned) AND
              (MIN(returned/per)<>MAX(returned/per) OR bool_or(MOD(returned,per)<>0))) LIMIT 1",
        slots_cte()?
    );
    if !tx.query(&check, &[&ids]).await?.is_empty() {
        return Err(Error::validation(
            "Move prepacked SKUs in whole units and return complete packages with each component in its original quantity.",
        ));
    }
    let mut changed = store_delivered(tx, &ids).await?;
    // A component return may leave the same number of complete kits while changing the amount to credit.
    for row in tx.query(
        "SELECT DISTINCT sale_line_id FROM sale_stock_delivery_move_link WHERE sale_line_id=ANY($1) AND bundle_slot IS NOT NULL",
        &[&ids],
    ).await? {
        changed.insert(row.try_get(0).map_err(decode)?);
    }
    if !changed.is_empty() {
        lines
            .browse(changed)?
            .modified_external(tx, &["qty_delivered", "qty_delivered_method"])
            .await?;
    }
    Ok(())
}

#[methods(SaleOrderLine, addon = "sale_stock")]
impl DeliveredLine {
    #[method]
    async fn _refresh_original_delivery(
        this: &RecordSet<SaleOrderLine>,
        tx: &mut Transaction,
    ) -> Result<()> {
        if !this.env().su() {
            return Err(Error::access(
                "Original delivery associations require the migration service.",
            ));
        }
        refresh(tx, this.as_records()).await
    }

    #[method(override)]
    async fn _bundle_shipping(
        this: &RecordSet<SaleOrderLine>,
        tx: &mut Transaction,
        sup: Super,
    ) -> Result<BTreeMap<i64, (Decimal, Decimal)>> {
        let line = this.ensure_one()?.as_records();
        let sql = format!(
            "{} SELECT bundle_slot,gross,returned FROM fulfilled WHERE bundle_slot IS NOT NULL",
            slots_cte()?
        );
        let rows = tx.query(&sql, &[&line.ids()]).await?;
        if rows.is_empty() {
            return sup.call(tx, line, ()).await;
        }
        let mut result = BTreeMap::new();
        for row in rows {
            result.insert(
                row.try_get(0).map_err(decode)?,
                (
                    row.try_get(1).map_err(decode)?,
                    row.try_get(2).map_err(decode)?,
                ),
            );
        }
        Ok(result)
    }

    #[method(override)]
    async fn _credited_returns(
        this: &RecordSet<SaleOrderLine>,
        tx: &mut Transaction,
        sup: Super,
    ) -> Result<BTreeMap<RecId, Decimal>> {
        let lines = this.as_records();
        let mut totals: BTreeMap<RecId, Decimal> = sup.call(tx, lines, ()).await?;
        // Reserve the same draft and posted credits as qty_invoiced. An exchange
        // reduces the physical return balance, a correction without goods does not.
        let sql = format!(
            "{} SELECT f.id, LEAST(f.returned,SUM(i.quantity))
               FROM fulfilled f JOIN sale_invoice_item k ON k.sale_line_id=f.id
               JOIN account_move_line i ON i.id=k.invoice_item_id AND i.display_type='product'
               JOIN account_move m ON m.id=i.move_id
              WHERE f.bundle_slot IS NULL AND f.returned>0
                AND m.move_type='out_refund' AND m.state IN ('draft','posted')
              GROUP BY f.id, f.returned HAVING SUM(i.quantity)>0",
            slots_cte()?
        );
        for row in tx.query(&sql, &[&lines.ids()]).await? {
            let id = RecId::from_real(row.try_get(0).map_err(decode)?)
                .ok_or_else(|| Error::invariant("Invalid linked sales line."))?;
            totals.insert(id, row.try_get(1).map_err(decode)?);
        }
        Ok(totals)
    }

    #[method(override)]
    async fn _prepare_qty_delivered(
        this: &RecordSet<SaleOrderLine>,
        tx: &mut Transaction,
        sup: Super,
    ) -> Result<BTreeMap<RecId, Decimal>> {
        let lines = this.as_records();
        let mut totals: BTreeMap<RecId, Decimal> = sup.call(tx, lines, ()).await?;
        totals.extend(quantities(tx, &lines.ids()).await?);
        Ok(totals)
    }

    #[method(override)]
    async fn _get_consu_qty_delivered_method(
        this: &RecordSet<SaleOrderLine>,
        tx: &mut Transaction,
        sup: Super,
    ) -> Result<BTreeMap<RecId, String>> {
        let lines = this.as_records();
        let mut methods: BTreeMap<RecId, String> = sup.call(tx, lines, ()).await?;
        for id in linked(tx, &lines.ids()).await? {
            let key = RecId::from_real(id)
                .ok_or_else(|| Error::invariant("Invalid linked sales line."))?;
            methods.insert(key, "stock_move".into());
        }
        Ok(methods)
    }

    #[method(override)]
    async fn _stock_moves_all_finished(
        this: &RecordSet<SaleOrderLine>,
        tx: &mut Transaction,
        sup: Super,
    ) -> Result<std::collections::BTreeSet<RecId>> {
        let lines = this.as_records();
        let mut finished: std::collections::BTreeSet<RecId> = sup.call(tx, lines, ()).await?;
        let ids = lines.ids();
        if ids.is_empty() {
            return Ok(finished);
        }
        let rows = tx
            .query(
                "WITH shipments AS ( \
                     SELECT link.sale_line_id, m.state::text AS state \
                     FROM sale_stock_delivery_move_link link \
                     JOIN stock_move root ON root.id = link.move_id AND root.company_id = link.company_id \
                     JOIN stock_move m ON (m.id = root.id OR m.backorder_root_move_id = root.id) \
                       AND m.company_id = link.company_id \
                     WHERE link.sale_line_id = ANY($1::int8[]) \
                 ) \
                 SELECT sale_line_id::int8 \
                 FROM shipments \
                 GROUP BY sale_line_id \
                 HAVING bool_and(state IN ('done', 'cancel')) AND bool_or(state = 'done')",
                &[&ids],
            )
            .await?;
        for row in rows {
            let id: i64 = row.try_get(0).map_err(decode)?;
            let rec_id = RecId::from_real(id)
                .ok_or_else(|| Error::invariant("Invalid linked sales line."))?;
            finished.insert(rec_id);
        }
        Ok(finished)
    }

    #[method(override)]
    async fn write(
        this: &RecordSet<SaleOrderLine>,
        tx: &mut Transaction,
        vals: RawVals,
        sup: Super,
    ) -> Result<()> {
        let lines = this.as_records();
        if let Some(value) = vals.get("qty_delivered") {
            lines.check_access(tx, Operation::Write).await?;
            let ids = lines.ids();
            // Serialize the comparison and the following write with stock completion.
            lock_lines(tx, &ids).await?;
            let measured = quantities(tx, &ids).await?;
            // Stored compute writes may repeat the authoritative result. A caller can
            // likewise send the unchanged display value with an unrelated line edit.
            if measured
                .values()
                .any(|quantity| value != &Cell::Decimal(*quantity))
            {
                return Err(Error::validation(
                    "Validate the stock transfer to change delivered quantities on a linked sales line.",
                ));
            }
        }
        let identity = vals.contains("product_uom_id") || vals.contains("product_id");
        if lines.is_empty() || !(identity || vals.contains("product_uom_qty")) {
            return sup.call(tx, lines, (vals,)).await;
        }
        lines.check_access(tx, Operation::Write).await?;
        tx.flush().await?;
        let before = ordered(tx, &lines.ids()).await?;
        if before.is_empty() {
            return sup.call(tx, lines, (vals,)).await;
        }
        tx.savepoint(async |tx| {
            // Check before the demand can be resized for the original item.
            // The same product and unit can be sent back with a normal quantity edit.
            let open = tx.query(
                "SELECT l.product_id, l.product_uom_id FROM sale_stock_delivery_move_link link
                 JOIN sale_order_line l ON l.id=link.sale_line_id AND l.company_id=link.company_id
                 JOIN sale_order o ON o.id=l.order_id AND o.company_id=l.company_id
                 JOIN stock_move m ON (m.id=link.move_id OR m.backorder_root_move_id=link.move_id)
                     AND m.company_id=link.company_id
                 WHERE l.id=ANY($1) AND o.state='sale' AND link.bundle_slot IS NULL
                   AND m.state NOT IN ('done','cancel') AND m.is_scrap IS NOT TRUE
                   AND m.origin_returned_move_id IS NULL",
                &[&lines.ids()],
            ).await?;
            for row in open {
                for (index, field) in ["product_id", "product_uom_id"].into_iter().enumerate() {
                    if let Some(value) = vals.get(field)
                        && value != &Cell::Id(row.try_get(index).map_err(decode)?)
                    {
                        return Err(Error::user(
                            "The product and unit cannot change while this sales order line has an open delivery.",
                        ));
                    }
                }
            }
            if let Some(product) = vals.get("product_id") {
                let replaced = before
                    .iter()
                    .filter(|(_, line)| line.0.map_or(Cell::Null, Cell::Id) != *product)
                    .map(|(id, _)| *id);
                release(tx, &lines.browse(replaced)?).await?;
            }
            let () = sup.call(tx, lines, (vals,)).await?;
            if identity {
                refresh(tx, lines).await?;
            }
            crate::delivery::follow(tx, lines.env(), &lines.ids(), &before).await
        })
        .await
    }

    /// Goods added to a confirmed order get their delivery with the line. A quotation gets it at
    /// confirmation.
    #[method(override)]
    async fn create(
        this: &RecordSet<SaleOrderLine>,
        tx: &mut Transaction,
        vals_list: Vec<RawVals>,
        sup: Super,
    ) -> Result<Records> {
        tx.savepoint(async |tx| {
            let lines: Records = sup.call(tx, this.as_records(), (vals_list,)).await?;
            crate::delivery::follow(tx, lines.env(), &lines.ids(), &BTreeMap::new()).await?;
            Ok(lines)
        })
        .await
    }
}

#[extend(StockMoveLine, addon = "sale_stock")]
struct OutboundCompletion {}

#[methods(StockMoveLine, addon = "sale_stock")]
impl OutboundCompletion {
    #[method(override)]
    async fn _after_stock_completion(
        this: &RecordSet<StockMoveLine>,
        tx: &mut Transaction,
        sup: Super,
    ) -> Result<()> {
        let records = this.as_records();
        let () = sup.call(tx, records, ()).await?;
        let rows = tx
            .query(
                "SELECT DISTINCT link.sale_line_id FROM stock_move_line item
             JOIN stock_move m ON m.id=item.move_id AND m.company_id=item.company_id
             LEFT JOIN stock_move returned ON returned.id=m.origin_returned_move_id AND returned.company_id=m.company_id
             JOIN sale_stock_delivery_move_link link ON link.company_id=m.company_id
                 AND link.move_id=COALESCE(m.backorder_root_move_id,returned.backorder_root_move_id,returned.id,m.id)
             WHERE item.id=ANY($1) AND item.membership='done' ORDER BY link.sale_line_id",
                &[&records.ids()],
            )
            .await?;
        let ids = rows
            .iter()
            .map(|row| row.try_get(0).map_err(decode))
            .collect::<Result<Vec<i64>>>()?;
        refresh(tx, &records.env().records("sale.order.line")?.browse(ids)?).await
    }
}

#[erp_sdk::migration(addon="sale_stock",version="1.1",stage=post)]
async fn backfill_delivered(tx: &mut Transaction, _from: &SemverVersion) -> Result<()> {
    let mut cursor = 0_i64;
    let lines = tx.env().records("sale.order.line")?;
    loop {
        let rows = tx
            .query(
                "SELECT sale_line_id FROM sale_stock_delivery_move_link
                 WHERE sale_line_id>$1 ORDER BY sale_line_id LIMIT 512",
                &[&cursor],
            )
            .await?;
        let ids = rows
            .iter()
            .map(|row| row.try_get(0).map_err(decode))
            .collect::<Result<Vec<i64>>>()?;
        let Some(&last) = ids.last() else {
            return Ok(());
        };
        refresh(tx, &lines.browse(ids)?).await?;
        cursor = last;
    }
}

/// Since 1.5 replacements count as delivered and credited returns reduce ordered billing.
/// Notify even lines whose delivered count is unchanged so their stored billing status follows.
#[erp_sdk::migration(addon="sale_stock",version="1.5",stage=post)]
async fn count_replacements(tx: &mut Transaction, _from: &SemverVersion) -> Result<()> {
    tx.flush().await?;
    let ids = tx
        .query(
            "SELECT DISTINCT link.sale_line_id FROM sale_stock_delivery_move_link link
             JOIN stock_move m ON m.id=link.move_id OR m.backorder_root_move_id=link.move_id
             JOIN stock_move returned ON returned.origin_returned_move_id=m.id AND returned.state='done'
             ORDER BY link.sale_line_id",
            &[],
        )
        .await?
        .iter()
        .map(|row| row.try_get(0).map_err(decode))
        .collect::<Result<Vec<i64>>>()?;
    let lines = tx.env().records("sale.order.line")?;
    for batch in ids.chunks(512) {
        store_delivered(tx, batch).await?;
        lines
            .browse(batch.iter().copied())?
            .modified_external(tx, &["qty_delivered", "qty_delivered_method"])
            .await?;
        tx.flush().await?;
    }
    Ok(())
}
