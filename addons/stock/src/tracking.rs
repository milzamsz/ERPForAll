// SPDX-License-Identifier: MIT OR Apache-2.0
//! Changing a product's tracking while lots, serial numbers or open lines exist
//! (6).
//!
//! The product's `tracking` field and its write path belong to; that path calls
//! [`check_tracking_change`] with the old and the new value of every product it writes, in the same
//! transaction as the write, and a refusal rolls the write back. This module owns the decision and the
//! user-facing sentence, so no other path words the refusal differently.
//!
//! What the reference does: it lets every change through and only warns when stock without a lot
//! remains, and an untracked product's quants are
//! summed whatever their lot. Here a change that
//! has to rewrite lot or serial rows (the serial positions, the open serial children, the lot of a
//! quant a serial rule now governs) is refused until the writers of those rows exist (
//! ); the changes that rewrite nothing go through.

use std::collections::{BTreeMap, BTreeSet};

use erp_addon_product::{ProductProduct, ProductTemplate};
use erp_sdk::{Operation, prelude::*};

use crate::error::StockError;
use crate::quant_engine::BYPASS_USAGES;

#[extend(ProductTemplate, addon = "stock")]
pub struct StockProductTracking {
    /// How this product is tracked across inventory operations.
    #[field(
        selection,
        selection = [
            ("none", "No Tracking"),
            ("lot", "By Lots"),
            ("serial", "By Unique Serial Number")
        ],
        required = true,
        default = "none",
        string = "Tracking"
    )]
    pub tracking: Option<Arc<str>>,
    /// Unit weight in kilograms, used by putaway weight limits, landed costs and shipping.
    #[field(float, digits = "Stock Weight", default = 0, string = "Weight (kg)")]
    pub weight: Decimal,
    /// Unit volume in cubic meters, used by landed cost allocation and transport dispatch.
    #[field(float, digits = 0, default = 0, string = "Volume (m³)")]
    pub volume: Decimal,
}

#[methods(ProductTemplate, addon = "stock")]
impl StockProductTracking {
    /// The change itself passes with stock on hand, but that stock keeps the old mode: it can be
    /// neither reserved nor delivered until it is counted in again.
    #[onchange("tracking")]
    async fn _onchange_tracking(
        this: &RecordSet<ProductTemplate>,
        tx: &mut Transaction,
    ) -> Result<OnchangeResult> {
        let records = this.as_records();
        let origin = records.origin();
        if origin.is_empty() {
            return Ok(OnchangeResult::none());
        }
        let mut modes = Vec::with_capacity(2);
        for side in [&origin, records] {
            let cell = side.cell(tx, "tracking").await?;
            modes.push(Tracking::from_selection(match &cell {
                Cell::Str(mode) => Some(mode.as_ref()),
                _ => None,
            })?);
        }
        let lot = Domain::field("lot_id")?;
        let (left, count_in, rows) = match modes[..] {
            [Tracking::Untracked, Tracking::Lot | Tracking::Serial] => (
                "without a lot or serial number",
                "under its lot or serial number",
                lot.eq(false),
            ),
            [Tracking::Lot, Tracking::Untracked] => {
                ("under a lot number", "without a lot number", lot.ne(false))
            }
            _ => return Ok(OnchangeResult::none()),
        };
        let left_behind = Domain::and([
            Domain::condition("product_id.product_tmpl_id", Operator::In, origin.ids())?,
            Domain::field("quantity")?.ne(0),
            rows,
        ]);
        if records
            .env()
            .records("stock.quant")?
            .search_count(tx, &left_behind, Some(1))
            .await?
            == 0
        {
            return Ok(OnchangeResult::none());
        }
        Ok(OnchangeResult::warning(
            "Stock on hand keeps its old tracking",
            format!(
                "This product has stock {left}. After this change it can no longer be reserved, delivered or scrapped. An Inventory Administrator then has to count it to zero in Physical Inventory and count the same quantity {count_in} in Record Stock Count."
            ),
        ))
    }

    #[constrains("weight", "volume")]
    async fn _check_non_negative_dimensions(
        this: &RecordSet<ProductTemplate>,
        tx: &mut Transaction,
    ) -> Result<()> {
        let weights = this.mapped(tx, StockProductTracking::WEIGHT).await?;
        let volumes = this.mapped(tx, StockProductTracking::VOLUME).await?;
        for (w, v) in weights.into_iter().zip(volumes) {
            if w < Decimal::ZERO {
                return Err(Error::validation("Product weight cannot be negative."));
            }
            if v < Decimal::ZERO {
                return Err(Error::validation("Product volume cannot be negative."));
            }
        }
        Ok(())
    }

    #[method(override)]
    async fn create(
        this: &RecordSet<ProductTemplate>,
        tx: &mut Transaction,
        vals_list: Vec<RawVals>,
        sup: Super,
    ) -> Result<Records> {
        crate::features::check_inputs(
            this.as_records(),
            tx,
            &vals_list,
            true,
            crate::features::PRODUCT_FIELDS,
        )
        .await?;
        sup.call(tx, this.as_records(), (vals_list,)).await
    }

    #[method(override)]
    async fn write(
        this: &RecordSet<ProductTemplate>,
        tx: &mut Transaction,
        vals: RawVals,
        sup: Super,
    ) -> Result<()> {
        this.as_records().check_access(tx, Operation::Write).await?;
        crate::features::check_inputs(
            this.as_records(),
            tx,
            std::slice::from_ref(&vals),
            false,
            crate::features::PRODUCT_FIELDS,
        )
        .await?;
        let new_tracking = match vals.get("tracking") {
            Some(Cell::Str(s)) => Some(Tracking::from_selection(Some(s.as_ref()))?),
            Some(Cell::Null) => Some(Tracking::Untracked),
            _ => None,
        };
        if let Some(to) = new_tracking {
            let tmpl_ids = this.ids();
            if !tmpl_ids.is_empty() {
                tx.flush().await?;
                let rows = tx
                    .query(
                        "SELECT pp.id::int8, pt.tracking \
                         FROM product_product pp \
                         JOIN product_template pt ON pt.id = pp.product_tmpl_id \
                         WHERE pt.id = ANY($1) ORDER BY pp.id",
                        &[&tmpl_ids],
                    )
                    .await?;
                let mut changes = Vec::with_capacity(rows.len());
                for row in rows {
                    let product_id: i64 = row
                        .try_get(0)
                        .map_err(|e| Error::internal(format!("tracking read: {e}")))?;
                    let old: Option<String> = row
                        .try_get(1)
                        .map_err(|e| Error::internal(format!("tracking read: {e}")))?;
                    let from = Tracking::from_selection(old.as_deref())?;
                    if from != to {
                        changes.push(TrackingChange {
                            product_id,
                            from,
                            to,
                        });
                    }
                }
                if !changes.is_empty() {
                    check_tracking_change(tx, &changes).await?;
                }
            }
        }
        if !vals.contains("is_storable") && !vals.contains("type") {
            return sup.call(tx, this.as_records(), (vals,)).await;
        }
        tx.flush().await?;
        let ids = this.ids();
        let before = storable_templates(tx, &ids).await?;
        sup.call(tx, this.as_records(), (vals,)).await?;
        tx.flush().await?;
        let after = storable_templates(tx, &ids).await?;
        check_storable_change(
            tx,
            &after.difference(&before).copied().collect::<Vec<_>>(),
            &before.difference(&after).copied().collect::<Vec<_>>(),
        )
        .await
    }
}

#[extend(ProductProduct, addon = "stock")]
struct StockProductUnit {}

#[methods(ProductProduct, addon = "stock")]
impl StockProductUnit {
    /// Balances, moves and reordering rules hold plain numbers in the product unit, so another unit
    /// would turn 120 pieces into 120 dozens. Another name for the same quantity passes.
    #[method(override)]
    async fn _update_uom(
        this: &RecordSet<ProductProduct>,
        tx: &mut Transaction,
        to_uom_id: i64,
        sup: Super,
    ) -> Result<bool> {
        tx.flush().await?;
        let decode = |e| Error::internal(format!("unit change read: {e}"));
        let products = tx
            .query(
                "SELECT pp.id::int8 FROM product_product pp \
                   JOIN product_template pt ON pt.id = pp.product_tmpl_id \
                   JOIN uom_uom old ON old.id = pt.uom_id JOIN uom_uom new ON new.id = $2 \
                  WHERE pp.id = ANY($1) AND (old.factor <> new.factor \
                    OR split_part(old.parent_path, '/', 1) <> split_part(new.parent_path, '/', 1)) \
                  ORDER BY pp.id",
                &[&this.ids(), &to_uom_id],
            )
            .await?
            .iter()
            .map(|row| row.try_get(0))
            .collect::<std::result::Result<Vec<i64>, _>>()
            .map_err(decode)?;
        if !products.is_empty() {
            lock_products(tx, &products).await?;
            let blocked = tx
                .query(
                    "SELECT id, moved FROM (SELECT pp.id::int8, \
                        EXISTS (SELECT 1 FROM stock_quant q WHERE q.product_id = pp.id \
                                 AND (q.quantity <> 0 OR q.reserved_quantity <> 0)) \
                        OR EXISTS (SELECT 1 FROM stock_move m WHERE m.product_id = pp.id \
                                 AND m.state <> 'cancel') AS moved, \
                        EXISTS (SELECT 1 FROM stock_warehouse_orderpoint o \
                                 WHERE o.product_id = pp.id) AS planned \
                       FROM product_product pp WHERE pp.id = ANY($1)) p \
                      WHERE moved OR planned ORDER BY moved DESC, id LIMIT 1",
                    &[&products],
                )
                .await?;
            if let Some(row) = blocked.first() {
                let name = product_name(tx, row.try_get(0).map_err(decode)?).await?;
                return Err(Error::user(if row.try_get(1).map_err(decode)? {
                    format!(
                        "{name} already has stock or stock movements, and their quantities are in its current unit. Add the new unit under Additional Units, or archive this product and create a new one in the right unit."
                    )
                } else {
                    format!(
                        "{name} has reordering rules with quantities in its current unit. Delete the rules, change the unit and create them again."
                    )
                }));
            }
        }
        sup.call(tx, this.as_records(), (to_uom_id,)).await
    }
}

/// The templates of `ids` that are tracked in inventory.
async fn storable_templates(tx: &mut Transaction, ids: &[i64]) -> Result<BTreeSet<i64>> {
    tx.query(
        "SELECT id::int8 FROM product_template WHERE id = ANY($1) AND is_storable",
        &[&ids],
    )
    .await?
    .iter()
    .map(|row| row.try_get(0))
    .collect::<std::result::Result<_, _>>()
    .map_err(|e| Error::internal(format!("storable products read: {e}")))
}

/// Open lines reserve stock only while their product is tracked in inventory, so the switch is
/// refused while a line or a balance was written under the old value: releasing it later would give
/// back what was never reserved, or leave a reservation without a line.
async fn check_storable_change(tx: &mut Transaction, on: &[i64], off: &[i64]) -> Result<()> {
    for (templates, sql, refusal) in [
        (
            on,
            "SELECT pp.id::int8 FROM product_product pp WHERE pp.id = ANY($1) AND EXISTS ( \
               SELECT 1 FROM stock_move_line l JOIN stock_location s ON s.id = l.location_id \
                WHERE l.product_id = pp.id AND l.membership = 'open' AND l.active \
                  AND l.quantity_product_uom <> 0 AND s.usage <> ALL($2)) ORDER BY pp.id LIMIT 1",
            "is on open transfers that did not reserve stock for it. Unreserve, finish or cancel those transfers, turn on Track Inventory and check their availability again.",
        ),
        (
            off,
            "SELECT pp.id::int8 FROM product_product pp WHERE pp.id = ANY($1) AND EXISTS ( \
               SELECT 1 FROM stock_quant q JOIN stock_location s ON s.id = q.location_id \
                WHERE q.product_id = pp.id AND s.usage <> ALL($2) \
                  AND (q.quantity <> 0 OR q.reserved_quantity <> 0)) ORDER BY pp.id LIMIT 1",
            "has stock on hand or reserved. Finish or cancel its open transfers and count its stock to zero before you stop tracking it in inventory.",
        ),
    ] {
        if templates.is_empty() {
            continue;
        }
        let products = lock_variants(tx, templates).await?;
        let usages = BYPASS_USAGES.as_slice();
        if let Some(row) = tx.query(sql, &[&products, &usages]).await?.first() {
            let id = row
                .try_get(0)
                .map_err(|e| Error::internal(format!("storable change read: {e}")))?;
            let name = product_name(tx, id).await?;
            return Err(Error::user(format!("{name} {refusal}")));
        }
    }
    Ok(())
}

/// The variants of `templates`, archived ones included, locked so that a concurrent line or balance
/// naming one of them retries instead of passing the check unseen.
async fn lock_variants(tx: &mut Transaction, templates: &[i64]) -> Result<Vec<i64>> {
    let products = tx
        .query(
            "SELECT id::int8 FROM product_product WHERE product_tmpl_id = ANY($1) ORDER BY id",
            &[&templates],
        )
        .await?
        .iter()
        .map(|row| row.try_get(0))
        .collect::<std::result::Result<Vec<i64>, _>>()
        .map_err(|e| Error::internal(format!("product variants read: {e}")))?;
    lock_products(tx, &products).await?;
    Ok(products)
}

async fn lock_products(tx: &mut Transaction, products: &[i64]) -> Result<()> {
    crate::quant_guards::lock_guarded(
        tx,
        "SELECT FROM product_product WHERE id = ANY($1) ORDER BY id FOR UPDATE NOWAIT",
        products,
        "products",
    )
    .await
}

async fn product_name(tx: &mut Transaction, id: i64) -> Result<String> {
    match tx
        .env()
        .records("product.product")?
        .browse([id])?
        .cell(tx, "display_name")
        .await?
    {
        Cell::Str(name) => Ok(name.to_string()),
        _ => Err(Error::internal(format!("product {id} has no display name"))),
    }
}

/// A tracking mode of a product: the selection of the product's `tracking` field, where empty means
/// untracked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tracking {
    /// No lots or serial numbers (the field is empty or `none`).
    Untracked,
    /// By lot: many units under one lot number.
    Lot,
    /// By serial number: one unit per number.
    Serial,
}

impl Tracking {
    /// The mode named by a stored selection value; a value outside `none`, `lot` and `serial` is refused.
    pub fn from_selection(value: Option<&str>) -> Result<Self> {
        match value {
            None | Some("") | Some("none") => Ok(Self::Untracked),
            Some("lot") => Ok(Self::Lot),
            Some("serial") => Ok(Self::Serial),
            Some(other) => Err(Error::validation(format!(
                "Unknown tracking mode '{other}': use lot, serial or none."
            ))),
        }
    }
}

/// One product whose tracking is being changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TrackingChange {
    /// The product variant.
    pub product_id: i64,
    /// The mode it has now.
    pub from: Tracking,
    /// The mode it is being given.
    pub to: Tracking,
}

/// Distinct serial identities of a serial product that hold stock or open work: a position or lot
/// quant of non-zero quantity, or an open active child of an open active line. A lot is counted once
/// however many rows name it; a child that has no lot yet counts by its lot name, else as itself.
const SERIAL_ROWS: &str = "SELECT product_id, count(DISTINCT ident)::bigint FROM ( \
    SELECT product_id, 'l' || lot_id::text AS ident FROM stock_serial_position \
      WHERE product_id = ANY($1) AND quantity <> 0 \
    UNION ALL \
    SELECT product_id, 'l' || lot_id::text FROM stock_quant \
      WHERE product_id = ANY($1) AND lot_id IS NOT NULL AND (quantity <> 0 OR reserved_quantity <> 0) \
    UNION ALL \
    SELECT l.product_id, COALESCE('l' || s.lot_id::text, 'n' || s.lot_name, 'r' || s.id::text) \
      FROM stock_move_line_serial s JOIN stock_move_line l ON l.id = s.line_id \
      WHERE l.product_id = ANY($1) AND l.membership = 'open' AND l.active AND s.active \
  ) t GROUP BY product_id";

/// The same for a lot product: lot quants of non-zero quantity and open active lines naming a lot.
const LOT_ROWS: &str = "SELECT product_id, count(DISTINCT ident)::bigint FROM ( \
    SELECT product_id, 'l' || lot_id::text AS ident FROM stock_quant \
      WHERE product_id = ANY($1) AND lot_id IS NOT NULL AND (quantity <> 0 OR reserved_quantity <> 0) \
    UNION ALL \
    SELECT product_id, COALESCE('l' || lot_id::text, 'n' || lot_name) FROM stock_move_line \
      WHERE product_id = ANY($1) AND membership = 'open' AND active AND NOT child_mode \
        AND (lot_id IS NOT NULL OR lot_name IS NOT NULL) \
  ) t GROUP BY product_id";

/// Refuse the batch when a change needs lot or serial rows rewritten and a product has some.
///
/// The check is keyed on what the NEW mode cannot hold, so a path of several steps cannot defeat it
/// (cycle 12 S2: lot to untracked to serial left a lot quant on a serial product). Free steps: no
/// change, a change from untracked to lot (existing stock stays without a lot, as in the reference),
/// and lot to untracked (lots stay on their quants and lines). Checked: leaving serial (serial
/// rows), and entering serial from any other mode (lot rows). One query per kind covers the whole
/// batch; the refusal names the lowest blocked product id, the number of lots, serial numbers or open
/// serial rows found, and the task that will convert them (6).
pub async fn check_tracking_change(tx: &mut Transaction, changes: &[TrackingChange]) -> Result<()> {
    let leaving_serial =
        |c: &&TrackingChange| c.from == Tracking::Serial && c.to != Tracking::Serial;
    let entering_serial =
        |c: &&TrackingChange| c.from != Tracking::Serial && c.to == Tracking::Serial;
    for (sql, ids) in [
        (
            SERIAL_ROWS,
            changes
                .iter()
                .filter(leaving_serial)
                .map(|c| c.product_id)
                .collect::<Vec<i64>>(),
        ),
        (
            LOT_ROWS,
            changes
                .iter()
                .filter(entering_serial)
                .map(|c| c.product_id)
                .collect(),
        ),
    ] {
        if ids.is_empty() {
            continue;
        }
        // the read is SQL: pending ORM writes of lots or serial rows are flushed first; the product
        // rows are locked so a concurrent insert naming them (its foreign-key share lock) retries
        // the check instead of passing it unseen
        tx.flush().await?;
        lock_products(tx, &ids).await?;
        let mut counts = BTreeMap::new();
        for row in tx.query(sql, &[&ids]).await? {
            let decode = |e| Error::internal(format!("tracking change read: {e}"));
            let product: i64 = row.try_get(0).map_err(decode)?;
            let count: i64 = row.try_get(1).map_err(decode)?;
            counts.insert(product, count);
        }
        if let Some((&product_id, &count)) = counts.iter().find(|(_, count)| **count > 0) {
            return Err(StockError::TrackingChangeBlocked {
                product: product_name(tx, product_id).await?,
                count,
            }
            .into());
        }
    }
    Ok(())
}
