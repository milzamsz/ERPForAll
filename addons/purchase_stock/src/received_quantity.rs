// SPDX-License-Identifier: MIT OR Apache-2.0
//! Purchase lines project completed receipts less their completed returns to the vendor.

use std::collections::{BTreeMap, BTreeSet};

use erp_addon_purchase::line::PurchaseOrderLine;
use erp_addon_stock::stock_move_line::StockMoveLine;
use erp_addon_stock::trade_steps;
use erp_addon_uom::stock::product_quantity_sql;
use erp_sdk::migrations::SemverVersion;
use erp_sdk::prelude::*;

#[extend(PurchaseOrderLine, addon = "purchase_stock")]
struct ReceiptQuantity {
    #[field(selection, selection_add = [("stock_moves", "Stock Moves")], ondelete = [("stock_moves", "set default")])]
    qty_received_method: Option<Arc<str>>,
    /// A linked receipt line still has ordered units outstanding, including after partial receipts.
    #[field(
        boolean,
        compute = "_compute_awaiting_receipt",
        store = true,
        string = "Awaiting Receipt"
    )]
    awaiting_receipt: bool,
}

fn is_awaiting_receipt(method: Option<&str>, ordered: Decimal, received: Decimal) -> bool {
    method == Some("stock_moves") && received < ordered
}

fn decode(error: impl std::error::Error + Send + Sync + 'static) -> Error {
    Error::db("Could not read the lines of a completed purchase receipt.").with_source(error)
}

// A direct receipt's origin is fixed by the private server-owned link tables. A similarly named
// transfer, another line for the same SKU, or a later unlinked exchange is a different document.
// m.quantity is already the actual sum of its stock lines expressed in its own captured unit.
// The same-unit path preserves that historical measure across changes to the unit catalogue.
// Keep receipts and returns in separate rows so multiple returns count the receipt only once.
fn update_sql() -> Result<String> {
    let converted = product_quantity_sql("actual", "source_factor", "target_factor", "digits")
        .map_err(|error| {
            Error::invariant("Could not form the purchase quantity conversion.").with_source(error)
        })?;
    Ok(format!(
        "WITH receipts AS (
             SELECT l.id, m.id AS move_id, m.picking_id, m.company_id, m.product_id,
                    l.uom_id AS purchase_unit, m.quantity AS actual, m.uom_factor AS source_factor,
                    unit.factor AS target_factor, m.product_unit_digits AS digits,
                    l.uom_id IS NULL OR l.uom_id=m.uom_id AS same_unit,
                    m.state='done' AND m.is_scrap IS NOT TRUE AND m.product_id=l.product_id
                        AND src.usage='supplier'
                        AND dst.usage='internal' AS received
             FROM purchase_stock_receipt_move_link ml
             JOIN purchase_order_line l ON l.id=ml.purchase_line_id AND l.company_id=ml.company_id
             JOIN purchase_stock_receipt_link r ON r.order_id=l.order_id AND r.company_id=l.company_id
             JOIN stock_move root ON root.id=ml.move_id AND root.company_id=ml.company_id AND root.picking_id=r.picking_id
             JOIN stock_move m ON (m.id=root.id OR m.backorder_root_move_id=root.id) AND m.company_id=ml.company_id
             JOIN stock_location src ON src.id=m.location_id
             JOIN stock_location dst ON dst.id=m.location_dest_id
             LEFT JOIN uom_uom unit ON unit.id=l.uom_id
             WHERE ($1::bigint[] IS NULL OR l.id=ANY($1))
         ), amounts AS (
             SELECT id, actual, source_factor, target_factor, digits, same_unit, received
             FROM receipts
             UNION ALL
             SELECT r.id, -m.quantity, m.uom_factor, r.target_factor, m.product_unit_digits,
                    r.purchase_unit IS NULL OR r.purchase_unit=m.uom_id, TRUE
             FROM receipts r
             JOIN stock_move m ON m.origin_returned_move_id=r.move_id
                 AND m.company_id=r.company_id AND m.product_id=r.product_id
             JOIN stock_picking p ON p.id=m.picking_id AND p.company_id=r.company_id AND p.return_id=r.picking_id
             JOIN stock_location src ON src.id=m.location_id AND src.usage='internal'
             JOIN stock_location dst ON dst.id=m.location_dest_id AND dst.usage='supplier'
             WHERE r.received AND m.state='done' AND m.is_scrap IS NOT TRUE
         ), totals AS (
             SELECT id, SUM(CASE WHEN received IS NOT TRUE THEN 0 WHEN same_unit THEN actual
                                 ELSE {converted} END) AS received FROM amounts GROUP BY id
         )
         UPDATE purchase_order_line l SET qty_received=t.received, qty_received_method='stock_moves'
         FROM totals t WHERE l.id=t.id AND
             (l.qty_received, l.qty_received_method) IS DISTINCT FROM (t.received, 'stock_moves')"
    ))
}

pub(crate) async fn refresh(tx: &mut Transaction, lines: &Records) -> Result<()> {
    if lines.is_empty() {
        return Ok(());
    }
    // Native purchase writes may still hold the newly chosen unit in the ORM cache.
    tx.flush().await?;
    let ids = lines.ids();
    // A receipt and a purchase-unit edit may commit together. Take ordered line locks in a
    // separate statement: at READ COMMITTED the recalculation sees the winning writer.
    tx.query(
        "SELECT id FROM purchase_order_line WHERE id=ANY($1) ORDER BY id FOR UPDATE",
        &[&ids],
    )
    .await?;
    let changed = tx
        .query(&format!("{} RETURNING l.id", update_sql()?), &[&ids])
        .await?;
    let ids: Vec<i64> = changed
        .iter()
        .map(|row| row.try_get(0))
        .collect::<std::result::Result<_, _>>()
        .map_err(decode)?;
    if !ids.is_empty() {
        lines
            .env()
            .records("purchase.order.line")?
            .browse(ids)?
            .modified_external(tx, &["qty_received", "qty_received_method"])
            .await?;
        erp_addon_purchase::line::invalidate_bill_comparisons(tx).await?;
    }
    Ok(())
}

/// Ordered quantity of each line before a write. The line write right is checked first. The
/// parent orders are then locked in ascending id order, as the core `order_heads` does, so this
/// read cannot see a value a concurrent order edit is still changing. The core write follows and
/// refuses closed orders before any quantity changes.
async fn prior_quantities(tx: &mut Transaction, lines: &Records) -> Result<Vec<(i64, Decimal)>> {
    lines.check_access(tx, erp_sdk::Operation::Write).await?;
    tx.flush().await?;
    let orders: BTreeSet<i64> = tx
        .query(
            "SELECT order_id FROM purchase_order_line WHERE id=ANY($1)",
            &[&lines.ids()],
        )
        .await?
        .iter()
        .map(|row| row.try_get(0).map_err(decode))
        .collect::<Result<_>>()?;
    let env = lines.env();
    env.records("purchase.order")?
        .browse(orders.iter().copied())?
        .lock_for_update(tx, true)
        .await?;
    let rows = tx
        .query(
            "SELECT id, product_qty FROM purchase_order_line WHERE id=ANY($1) ORDER BY id",
            &[&lines.ids()],
        )
        .await?;
    rows.iter()
        .map(|row| {
            Ok((
                row.try_get(0).map_err(decode)?,
                row.try_get(1).map_err(decode)?,
            ))
        })
        .collect()
}

/// Check the final product and effective unit after purchase defaults have run, even when no
/// goods were received yet. Reduce demand only for lines whose ordered quantity decreased.
/// Only the single open direct-incoming move of the line qualifies: a completed ancestor, a return,
/// a scrap or a move of another product or unit is never touched. More than one open candidate
/// is refused, not guessed. `reduce_demand` keeps picked goods and completed moves intact.
async fn sync_open_receipts(
    tx: &mut Transaction,
    lines: &Records,
    prior: &[(i64, Decimal)],
    target: Option<Decimal>,
    check_identity: bool,
) -> Result<()> {
    let decreased: BTreeSet<i64> = prior
        .iter()
        .filter(|(_, before)| target.is_some_and(|qty| qty < *before))
        .map(|(id, _)| *id)
        .collect();
    if decreased.is_empty() && !check_identity {
        return Ok(());
    }
    let candidates = if check_identity {
        lines.ids()
    } else {
        decreased.iter().copied().collect()
    };
    tx.flush().await?;
    let rows = tx
        .query(
            "SELECT l.id, l.company_id, m.id, m.product_uom_qty,
                    GREATEST(l.product_qty - COALESCE(l.qty_received, 0), 0),
                    (l.product_id, COALESCE(l.uom_id, (
                        SELECT t.uom_id FROM product_product p
                        JOIN product_template t ON t.id=p.product_tmpl_id WHERE p.id=l.product_id
                    ))) IS DISTINCT FROM (m.product_id, m.uom_id)
             FROM purchase_order_line l
             JOIN purchase_order o ON o.id=l.order_id AND o.company_id=l.company_id
             JOIN purchase_stock_receipt_link r ON r.order_id=l.order_id AND r.company_id=l.company_id
             JOIN purchase_stock_receipt_move_link ml ON ml.purchase_line_id=l.id AND ml.company_id=l.company_id
             JOIN stock_move root ON root.id=ml.move_id AND root.company_id=ml.company_id AND root.picking_id=r.picking_id
             JOIN stock_move m ON (m.id=root.id OR m.backorder_root_move_id=root.id) AND m.company_id=ml.company_id
             JOIN stock_location src ON src.id=m.location_id
             JOIN stock_location dst ON dst.id=m.location_dest_id
             WHERE l.id=ANY($1) AND o.state='purchase' AND NOT o.locked
               AND m.state NOT IN ('done','cancel') AND m.is_scrap IS NOT TRUE
               AND m.origin_returned_move_id IS NULL
               AND src.usage='supplier' AND dst.usage='internal'
             ORDER BY l.id, m.id",
            &[&candidates],
        )
        .await?;
    let mut open: BTreeMap<i64, (i64, i64, Decimal, Decimal)> = BTreeMap::new();
    for row in rows {
        let line: i64 = row.try_get(0).map_err(decode)?;
        if row.try_get::<_, bool>(5).map_err(decode)? {
            return Err(Error::user(
                "The product and unit must match the open receipt for this purchase order line.",
            ));
        }
        if !decreased.contains(&line) {
            continue;
        }
        let candidate = (
            row.try_get(1).map_err(decode)?,
            row.try_get(2).map_err(decode)?,
            row.try_get(3).map_err(decode)?,
            row.try_get(4).map_err(decode)?,
        );
        if open.insert(line, candidate).is_some() {
            return Err(Error::user(
                "A purchase line with more than one open receipt cannot be reduced automatically. Reduce its transfers in Inventory first.",
            ));
        }
    }
    for (company, movement, demand, remaining) in open.into_values() {
        if remaining < demand {
            trade_steps::reduce_demand(
                tx,
                &crate::receipt::company_scope(lines.env(), company),
                movement,
                remaining,
            )
            .await?;
        }
    }
    Ok(())
}

#[methods(PurchaseOrderLine, addon = "purchase_stock")]
impl ReceiptQuantity {
    /// Refresh only the received amounts of verified, already-completed import links.
    #[method]
    async fn _refresh_linked_receipt_quantities(
        this: &RecordSet<PurchaseOrderLine>,
        tx: &mut Transaction,
    ) -> Result<()> {
        let lines = this.as_records();
        lines.check_access(tx, erp_sdk::Operation::Write).await?;
        refresh(tx, lines).await
    }

    #[compute(depends = ["product_qty", "qty_received", "qty_received_method"])]
    async fn _compute_awaiting_receipt(
        this: &RecordSet<PurchaseOrderLine>,
        tx: &mut Transaction,
        out: &mut Assign<'_, PurchaseOrderLine>,
    ) -> Result<()> {
        let ordered = this.mapped(tx, PurchaseOrderLine::PRODUCT_QTY).await?;
        let received = this.mapped(tx, PurchaseOrderLine::QTY_RECEIVED).await?;
        let methods = this
            .mapped(tx, PurchaseOrderLine::QTY_RECEIVED_METHOD)
            .await?;
        for (index, ((quantity, receipt), method)) in
            ordered.into_iter().zip(received).zip(methods).enumerate()
        {
            out.set(
                index,
                ReceiptQuantity::AWAITING_RECEIPT,
                is_awaiting_receipt(method.as_deref(), quantity, receipt),
            )?;
        }
        Ok(())
    }

    /// Approval creates the complete receipt chain once. Adding goods later would leave them
    /// without demand, even when the order originally had only services and no receipt.
    #[method(override)]
    async fn create(
        this: &RecordSet<PurchaseOrderLine>,
        tx: &mut Transaction,
        vals_list: Vec<RawVals>,
        sup: Super,
    ) -> Result<Records> {
        tx.savepoint(async |tx| {
            // Purchase locks the parents, checks approval limits and synchronizes commitments.
            // Inspect the resulting lines (including defaults), rolling back the entire batch.
            let lines: Records = sup.call(tx, this.as_records(), (vals_list,)).await?;
            tx.flush().await?;
            if !tx
                .query(
                    "SELECT 1 FROM purchase_order_line l
                     JOIN purchase_order o ON o.id=l.order_id
                     LEFT JOIN product_product p ON p.id=l.product_id
                     LEFT JOIN product_template t ON t.id=p.product_tmpl_id
                     WHERE l.id=ANY($1) AND o.state='purchase' AND l.display_type IS NULL
                       AND t.type IS DISTINCT FROM 'service' LIMIT 1",
                    &[&lines.ids()],
                )
                .await?
                .is_empty()
            {
                return Err(Error::user(
                    "Only services, sections and notes can be added to a confirmed purchase order. \
                     Create a new request for quotation for additional goods and confirm it to generate a receipt.",
                ));
            }
            Ok(lines)
        })
        .await
    }

    #[method(override)]
    async fn write(
        this: &RecordSet<PurchaseOrderLine>,
        tx: &mut Transaction,
        values: RawVals,
        sup: Super,
    ) -> Result<()> {
        let lines = this.as_records();
        let refreshes = values.contains("uom_id") || values.contains("product_id");
        let target = match values.get("product_qty") {
            Some(Cell::Decimal(quantity)) => Some(*quantity),
            Some(_) => {
                return Err(Error::validation(
                    "A purchase line needs a numeric ordered quantity.",
                ));
            }
            None => None,
        };
        if !refreshes && target.is_none() {
            return sup.call(tx, lines, (values,)).await;
        }
        tx.savepoint(async |tx| {
            // Prior ordered quantities are read under the parent order locks taken by
            // `prior_quantities`, so a decrease is measured against the value before this write.
            let prior = match target {
                Some(_) => prior_quantities(tx, lines).await?,
                None => Vec::new(),
            };
            let () = sup.call(tx, lines, (values,)).await?;
            if refreshes {
                refresh(tx, lines).await?;
            }
            sync_open_receipts(tx, lines, &prior, target, refreshes).await
        })
        .await
    }
}

#[extend(StockMoveLine, addon = "purchase_stock")]
struct CompletedReceiptLine {}

#[methods(StockMoveLine, addon = "purchase_stock")]
impl CompletedReceiptLine {
    #[method(override)]
    async fn _after_stock_completion(
        this: &RecordSet<StockMoveLine>,
        tx: &mut Transaction,
        sup: Super,
    ) -> Result<()> {
        let records = this.as_records();
        let () = sup.call(tx, records, ()).await?;
        let rows = tx.query(
            "SELECT DISTINCT ml.purchase_line_id FROM stock_move_line s
             JOIN stock_move m ON m.id=s.move_id AND m.company_id=s.company_id
             LEFT JOIN stock_move returned ON returned.id=m.origin_returned_move_id AND returned.company_id=m.company_id
             JOIN purchase_stock_receipt_move_link ml ON ml.company_id=s.company_id
                 AND ml.move_id=COALESCE(returned.backorder_root_move_id,returned.id,m.backorder_root_move_id,m.id)
             WHERE s.id=ANY($1) AND s.membership='done' ORDER BY ml.purchase_line_id",
            &[&records.ids()],
        ).await?;
        let ids: Vec<i64> = rows
            .iter()
            .map(|row| row.try_get(0))
            .collect::<std::result::Result<_, _>>()
            .map_err(decode)?;
        refresh(
            tx,
            &records.env().records("purchase.order.line")?.browse(ids)?,
        )
        .await
    }
}

#[erp_sdk::migration(addon="purchase_stock",version="1.2",stage=post)]
async fn backfill_received(tx: &mut Transaction, _from: &SemverVersion) -> Result<()> {
    tx.flush().await?;
    let changed = tx
        .query(
            &format!("{} RETURNING l.id", update_sql()?),
            &[&Option::<Vec<i64>>::None],
        )
        .await?;
    let ids: Vec<i64> = changed
        .iter()
        .map(|row| row.try_get(0))
        .collect::<std::result::Result<_, _>>()
        .map_err(decode)?;
    // The billed and to-bill quantities of these lines read the received quantity.
    if !ids.is_empty() {
        tx.env()
            .records("purchase.order.line")?
            .browse(ids)?
            .modified_external(tx, &["qty_received", "qty_received_method"])
            .await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_outstanding_stock_quantities_need_a_receipt() {
        let ordered = Decimal::from(10);
        for (method, received, waiting) in [
            ("stock_moves", 0, true),
            ("stock_moves", 4, true),
            ("stock_moves", 10, false),
            ("stock_moves", 11, false),
            ("manual", 0, false),
        ] {
            assert_eq!(
                is_awaiting_receipt(Some(method), ordered, Decimal::from(received)),
                waiting
            );
        }
    }
}
