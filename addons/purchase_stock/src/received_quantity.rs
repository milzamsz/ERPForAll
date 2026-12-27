// SPDX-License-Identifier: MIT OR Apache-2.0
//! Purchase lines project completed receipts less their completed returns to the vendor.

use std::collections::{BTreeMap, BTreeSet};

use erp_addon_purchase::line::PurchaseOrderLine;
use erp_addon_stock::stock_move_line::StockMoveLine;
use erp_addon_stock::trade_steps::{self, ARRIVED, OpenDemand};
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

/// `actual` in the unit of the purchase line.
fn converted_sql() -> Result<String> {
    product_quantity_sql("actual", "source_factor", "target_factor", "digits").map_err(|error| {
        Error::invariant("Could not form the purchase quantity conversion.").with_source(error)
    })
}

// A direct receipt's origin is fixed by the private server-owned link tables. A similarly named
// transfer or another line for the same SKU is a different document. Goods that replace returned
// ones are linked to the first move like a backorder and count again.
// m.quantity is already the actual sum of its stock lines expressed in its own captured unit.
// The same-unit path preserves that historical measure across changes to the unit catalogue.
// Keep receipts and returns in separate rows so multiple returns count the receipt only once.
fn update_sql() -> Result<String> {
    let converted = converted_sql()?;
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

/// Per purchase line `l`: the first move of its receipts (`root`) with its product, and what is
/// received, less returned, or still on an open receipt or replacement. A replacement keeps the unit
/// of the goods that went back. A line without a receipt has no root and zero.
pub(crate) fn cover_sql() -> Result<String> {
    let converted = converted_sql()?;
    Ok(format!(
        "LEFT JOIN LATERAL (
        SELECT MIN(ml.move_id) AS root,
               (ARRAY_AGG(root.product_id ORDER BY ml.move_id))[1] AS product_id,
               CASE WHEN MIN(ml.move_id) IS NULL THEN 0 ELSE COALESCE(l.qty_received,0) + COALESCE(SUM((
                   SELECT SUM(CASE WHEN expected.same_unit THEN expected.actual ELSE {converted} END) FROM (
                       SELECT m.product_uom_qty AS actual, m.uom_factor AS source_factor, unit.factor AS target_factor,
                              m.product_unit_digits AS digits, l.uom_id IS NULL OR l.uom_id=m.uom_id AS same_unit
                       FROM stock_move m
                       JOIN stock_location src ON src.id=m.location_id AND src.usage='supplier'
                       JOIN stock_location dst ON dst.id=m.location_dest_id AND dst.usage='internal'
                       LEFT JOIN uom_uom unit ON unit.id=l.uom_id
                       WHERE (m.id=ml.move_id OR m.backorder_root_move_id=ml.move_id) AND m.company_id=ml.company_id
                         AND m.state NOT IN ('done','cancel') AND m.is_scrap IS NOT TRUE
                   ) expected
               )),0) END AS quantity
        FROM purchase_stock_receipt_move_link ml JOIN stock_move root ON root.id=ml.move_id
        WHERE ml.purchase_line_id=l.id AND ml.company_id=l.company_id
    ) cover ON TRUE"
    ))
}

/// The lines of `orders`.
pub(crate) async fn order_lines(tx: &mut Transaction, orders: &[i64]) -> Result<Vec<i64>> {
    tx.query(
        "SELECT id FROM purchase_order_line WHERE order_id=ANY($1) ORDER BY id",
        &[&orders],
    )
    .await?
    .iter()
    .map(|row| row.try_get(0).map_err(decode))
    .collect()
}

/// Those of `lines` on a confirmed order with goods that are ordered, not received and on no open
/// receipt, each with its order. Goods without a receipt keep a received quantity that was entered
/// by hand, and so do the orders of a company without one warehouse to choose.
pub(crate) async fn unreceived(tx: &mut Transaction, lines: &[i64]) -> Result<BTreeMap<i64, i64>> {
    let cover = cover_sql()?;
    tx.query(
        &format!(
            "SELECT l.id,l.order_id FROM purchase_order_line l
             JOIN purchase_order o ON o.id=l.order_id AND o.company_id=l.company_id AND o.state='purchase'
             JOIN product_product p ON p.id=l.product_id
             JOIN product_template t ON t.id=p.product_tmpl_id AND t.type='consu'
             {cover}
             WHERE l.id=ANY($1) AND l.display_type IS NULL AND l.product_qty > GREATEST(cover.quantity,0)
               AND (cover.root IS NOT NULL OR (COALESCE(l.qty_received,0)=0 AND (o.warehouse_id IS NOT NULL
                    OR EXISTS (SELECT 1 FROM purchase_stock_receipt_link link WHERE link.order_id=o.id)
                    OR 1=(SELECT count(*) FROM stock_warehouse w WHERE w.company_id=o.company_id AND w.active))))"
        ),
        &[&lines],
    )
    .await?
    .iter()
    .map(|row| {
        Ok((
            row.try_get(0).map_err(decode)?,
            row.try_get(1).map_err(decode)?,
        ))
    })
    .collect()
}

/// Detach `lines` from receipts that were all cancelled, so that the lines can be changed or
/// deleted and start with a new receipt. The cancelled receipts stay with the order.
pub(crate) async fn release(tx: &mut Transaction, lines: &Records) -> Result<()> {
    tx.flush().await?;
    let released = tx
        .query(
            "DELETE FROM purchase_stock_receipt_move_link link WHERE link.purchase_line_id=ANY($1)
               AND NOT EXISTS (SELECT 1 FROM stock_move m
                   WHERE (m.id=link.move_id OR m.backorder_root_move_id=link.move_id) AND m.state<>'cancel')
             RETURNING link.purchase_line_id",
            &[&lines.ids()],
        )
        .await?
        .iter()
        .map(|row| row.try_get(0).map_err(decode))
        .collect::<Result<BTreeSet<i64>>>()?;
    if released.is_empty() {
        return Ok(());
    }
    let lines = lines.browse(released)?;
    tx.execute(
        "UPDATE purchase_order_line SET qty_received=0,qty_received_method='manual' WHERE id=ANY($1)",
        &[&lines.ids()],
    )
    .await?;
    lines
        .modified_external(tx, &["qty_received", "qty_received_method"])
        .await
}

/// Product, unit and quantity that a line asks for.
pub(crate) type Ordered = (Option<i64>, Option<i64>, Decimal);

/// What those of `lines` ask for that belong to a confirmed order open to changes.
async fn ordered(tx: &mut Transaction, lines: &[i64]) -> Result<BTreeMap<i64, Ordered>> {
    tx.query(
        "SELECT l.id,l.product_id,COALESCE(l.uom_id,t.uom_id),l.product_qty FROM purchase_order_line l
         JOIN purchase_order o ON o.id=l.order_id
         LEFT JOIN product_product p ON p.id=l.product_id
         LEFT JOIN product_template t ON t.id=p.product_tmpl_id
         WHERE l.id=ANY($1) AND l.display_type IS NULL AND o.state='purchase' AND o.locked IS NOT TRUE",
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

/// What each line asks for before a write. The line write right is checked first. The
/// parent orders are then locked in ascending id order, as the core `order_heads` does, so this
/// read cannot see a value a concurrent order edit is still changing. The core write follows and
/// refuses closed orders before any quantity changes.
async fn prior_demand(tx: &mut Transaction, lines: &Records) -> Result<BTreeMap<i64, Ordered>> {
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
    lines
        .env()
        .records("purchase.order")?
        .browse(orders)?
        .lock_for_update(tx, true)
        .await?;
    ordered(tx, &lines.ids()).await
}

/// Check the final product and effective unit after purchase defaults have run, even when no
/// goods were received yet: an open receipt expects the item it was made for.
async fn check_open_receipts(tx: &mut Transaction, lines: &Records) -> Result<()> {
    tx.flush().await?;
    let changed = tx
        .query(
            &format!(
                "{OPEN_RECEIPTS} AND (l.product_id, COALESCE(l.uom_id, (
                        SELECT t.uom_id FROM product_product p
                        JOIN product_template t ON t.id=p.product_tmpl_id WHERE p.id=l.product_id
                    ))) IS DISTINCT FROM (m.product_id, m.uom_id) LIMIT 1"
            ),
            &[&lines.ids()],
        )
        .await?;
    if !changed.is_empty() {
        return Err(Error::user(
            "The product and unit must match the open receipt for this purchase order line.",
        ));
    }
    Ok(())
}

/// The open receipt moves of the lines `$1`: never a return, what replaces one, a scrap or a
/// completed ancestor.
const OPEN_RECEIPTS: &str = "SELECT l.company_id, l.id, m.id, m.product_uom_qty
     FROM purchase_order_line l
     JOIN purchase_order o ON o.id=l.order_id AND o.company_id=l.company_id
     JOIN purchase_stock_receipt_move_link ml ON ml.purchase_line_id=l.id AND ml.company_id=l.company_id
     JOIN stock_move m ON (m.id=ml.move_id OR m.backorder_root_move_id=ml.move_id) AND m.company_id=ml.company_id
     JOIN stock_picking p ON p.id=m.picking_id AND p.return_id IS NULL
     JOIN stock_location src ON src.id=m.location_id
     JOIN stock_location dst ON dst.id=m.location_dest_id
     WHERE l.id=ANY($1) AND o.state='purchase' AND NOT o.locked
       AND m.state NOT IN ('done','cancel') AND m.is_scrap IS NOT TRUE
       AND src.usage='supplier' AND dst.usage='internal'";

/// Move the open receipts of `lines` and the warehouse steps behind them to the new expected
/// arrival. As when they were created, a move is due with its line and a transfer with its
/// earliest move. Goods that already wait in the warehouse keep their date.
async fn reschedule(tx: &mut Transaction, env: &erp_sdk::Env, lines: &[i64]) -> Result<()> {
    if lines.is_empty() {
        return Ok(());
    }
    tx.flush().await?;
    let rows = tx
        .query(
            &format!(
                "WITH RECURSIVE incoming(line,id) AS (
                     SELECT open.line,open.id FROM ({OPEN_RECEIPTS}) open(company,line,id,quantity)
                     UNION
                     SELECT i.line,m.id FROM incoming i
                     JOIN stock_move_move_rel r ON r.move_orig_id=i.id
                     JOIN stock_move m ON m.id=r.move_dest_id AND m.state NOT IN ('done','cancel')
                     JOIN stock_warehouse_transfer_stage s ON s.picking_id=m.picking_id
                     WHERE {ARRIVED} <= 0
                 ), due AS (
                     SELECT i.id,MIN(l.date_planned) AS date FROM incoming i
                     JOIN purchase_order_line l ON l.id=i.line GROUP BY i.id
                 )
                 SELECT EXISTS (SELECT 1 FROM stock_warehouse_transfer_stage s
                                WHERE s.picking_id=m.picking_id AND s.step>1),
                        m.picking_id,m.company_id,m.id,COALESCE(due.date,m.date)
                 FROM stock_move m LEFT JOIN due ON due.id=m.id
                 WHERE m.picking_id IN (SELECT picking_id FROM stock_move JOIN due USING (id))
                   AND m.state NOT IN ('done','cancel') AND m.is_scrap IS NOT TRUE
                 ORDER BY m.id"
            ),
            &[&lines],
        )
        .await?;
    // The receipts come first: their write checks the caller before the elevated steps.
    let mut transfers = BTreeMap::<(bool, i64, i64), BTreeMap<DateTime, Vec<i64>>>::new();
    for row in rows {
        transfers
            .entry((
                row.try_get(0).map_err(decode)?,
                row.try_get(1).map_err(decode)?,
                row.try_get(2).map_err(decode)?,
            ))
            .or_default()
            .entry(row.try_get(4).map_err(decode)?)
            .or_default()
            .push(row.try_get(3).map_err(decode)?);
    }
    for ((internal, picking, company), due) in transfers {
        let mut scope = crate::receipt::company_scope(env, company);
        if internal {
            scope = scope.sudo(true);
        }
        // The open moves of a transfer follow its date, so each gets its own again after that.
        if let Some(first) = due.keys().next() {
            scope
                .records("stock.picking")?
                .browse([picking])?
                .write(
                    tx,
                    RawVals::new().set_cell("scheduled_date", Cell::DateTime(*first)),
                )
                .await?;
        }
        for (date, moves) in due {
            scope
                .records("stock.move")?
                .browse(moves)?
                .write(tx, RawVals::new().set_cell("date", Cell::DateTime(date)))
                .await?;
        }
    }
    Ok(())
}

/// [`reschedule`] those of `lines` whose expected arrival is no longer the one in `planned`.
async fn follow_dates(tx: &mut Transaction, lines: &Records, planned: &[Cell]) -> Result<()> {
    let now = lines.cells(tx, "date_planned").await?;
    let moved: Vec<i64> = lines
        .ids()
        .into_iter()
        .zip(now.iter().zip(planned))
        .filter(|(_, (now, was))| now != was)
        .map(|(id, _)| id)
        .collect();
    reschedule(tx, lines.env(), &moved).await
}

/// Set while an order saves its lines: the order then follows all of them together, so that one
/// save makes at most one new receipt.
#[derive(Default)]
pub(crate) struct SavingLines(pub(crate) bool);

/// What the lines of `orders` ask for before the orders are saved, as [`prior_demand`].
pub(crate) async fn prior_order_demand(
    tx: &mut Transaction,
    orders: &Records,
) -> Result<BTreeMap<i64, Ordered>> {
    orders.check_access(tx, erp_sdk::Operation::Write).await?;
    tx.flush().await?;
    let lines = order_lines(tx, &orders.ids()).await?;
    let lines = orders.env().records("purchase.order.line")?.browse(lines)?;
    if lines.is_empty() {
        return Ok(BTreeMap::new());
    }
    prior_demand(tx, &lines).await
}

/// Bring the receipts of confirmed orders in line with `lines` that asked for `before`. A lower
/// quantity reduces the open receipts, the newest first, and keeps picked goods and completed
/// moves intact. A higher one raises the open receipt; what none can still take gets a receipt of
/// its own.
pub(crate) async fn follow(
    tx: &mut Transaction,
    env: &erp_sdk::Env,
    lines: &[i64],
    before: &BTreeMap<i64, Ordered>,
) -> Result<()> {
    if lines.is_empty() || tx.extension::<SavingLines>().0 {
        return Ok(());
    }
    tx.flush().await?;
    let mut changed = BTreeMap::new();
    for (id, now) in ordered(tx, lines).await? {
        let was = before
            .get(&id)
            .filter(|was| (was.0, was.1) == (now.0, now.1))
            .map_or(Decimal::ZERO, |was| was.2);
        if now.2 != was {
            changed.insert(id, now.2 > was);
        }
    }
    if changed.is_empty() {
        return Ok(());
    }
    let ids: Vec<i64> = changed.keys().copied().collect();
    let mut excess = BTreeMap::new();
    let cover = cover_sql()?;
    for row in tx
        .query(
            &format!(
                "SELECT l.id,cover.quantity-l.product_qty FROM purchase_order_line l {cover} WHERE l.id=ANY($1)"
            ),
            &[&ids],
        )
        .await?
    {
        let line: i64 = row.try_get(0).map_err(decode)?;
        let quantity: Decimal = row.try_get(1).map_err(decode)?;
        if (quantity < Decimal::ZERO) == changed[&line] {
            excess.insert(line, quantity);
        }
    }
    let open = tx
        .query(&format!("{OPEN_RECEIPTS} ORDER BY m.id DESC"), &[&ids])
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
    let missing = trade_steps::settle_demand(
        tx,
        |company| crate::receipt::company_scope(env, company),
        excess,
        &open,
    )
    .await?;
    let missing = unreceived(tx, &missing).await?;
    if missing.is_empty() {
        return Ok(());
    }
    let orders: BTreeSet<i64> = missing.values().copied().collect();
    let lines: Vec<i64> = missing.into_keys().collect();
    crate::receipt::receive_missing(tx, &env.records("purchase.order")?.browse(orders)?, &lines)
        .await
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

    /// Goods are agreed with the vendor in a request for quotation: a confirmed order takes more of
    /// its own goods, and other goods get an order of their own.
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
        let demands = refreshes || values.contains("product_qty");
        let dates = values.contains("date_planned");
        if !demands && !dates {
            return sup.call(tx, lines, (values,)).await;
        }
        tx.savepoint(async |tx| {
            let planned = if dates {
                lines.cells(tx, "date_planned").await?
            } else {
                Vec::new()
            };
            if !demands {
                let () = sup.call(tx, lines, (values,)).await?;
                return follow_dates(tx, lines, &planned).await;
            }
            // Read under the parent order locks, so a change is measured against the values
            // before this write.
            let before = prior_demand(tx, lines).await?;
            if let Some(product) = values.get("product_id") {
                let replaced = before
                    .iter()
                    .filter(|(_, line)| line.0.map_or(Cell::Null, Cell::Id) != *product)
                    .map(|(id, _)| *id);
                release(tx, &lines.browse(replaced)?).await?;
            }
            let () = sup.call(tx, lines, (values,)).await?;
            if refreshes {
                refresh(tx, lines).await?;
                check_open_receipts(tx, lines).await?;
            }
            follow(tx, lines.env(), &lines.ids(), &before).await?;
            if dates {
                follow_dates(tx, lines, &planned).await?;
            }
            Ok(())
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
                 AND ml.move_id=COALESCE(m.backorder_root_move_id,returned.backorder_root_move_id,returned.id,m.id)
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
    refresh_all(tx).await
}

/// Goods that a vendor sent again after a return count as received since 1.8.
#[erp_sdk::migration(addon="purchase_stock",version="1.8",stage=post)]
async fn count_replacements(tx: &mut Transaction, _from: &SemverVersion) -> Result<()> {
    refresh_all(tx).await
}

async fn refresh_all(tx: &mut Transaction) -> Result<()> {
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
