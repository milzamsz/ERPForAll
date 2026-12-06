// SPDX-License-Identifier: MIT OR Apache-2.0
//! Project each primary-book cost posting into the stock valuation journal (`stock_account` storage).
//!
//! The cost distribution stays the financial record; the journal is the append-only value history that
//! stock reports read. One distribution of a stock movement becomes one source, one quantity allocation
//! to its ledger line and one `initial` journal row. A landed cost on a receipt becomes an `adjustment`
//! row on that receipt's source, naming the receipt's `initial` row as its cause.
use erp_sdk::prelude::*;

fn decode(error: impl std::error::Error + Send + Sync + 'static) -> Error {
    Error::db("Unreadable valuation journal data.").with_source(error)
}

/// How a posting is written to the journal.
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
enum Shape {
    /// A stock movement: source, allocation to the ledger line, `initial` row.
    Movement,
    /// Opening stock: source and `initial` row, no ledger line.
    Opening,
    /// A landed cost: an `adjustment` row on the receipt's source.
    Landed,
}

/// `None` for postings the journal does not carry.
// shortcut: standard revaluation, period close/reopen, NRV, downstream and conversion costs are not
// projected (the journal needs a single causing row for an adjustment); add one event at a time.
fn shape(event: &str, has_line: bool) -> Option<Shape> {
    match (event, has_line) {
        (_, true) => Some(Shape::Movement),
        ("opening", false) => Some(Shape::Opening),
        ("landed_cost", false) => Some(Shape::Landed),
        _ => None,
    }
}

/// The journal's method vocabulary; `None` for methods it cannot hold.
// shortcut: specific-identification and periodic-average books are not projected, until the journal
// storage declares them.
fn journal_method(method: &str) -> Option<&'static str> {
    match method {
        "standard" => Some("standard"),
        "average" => Some("average"),
        "fifo" => Some("fifo"),
        _ => None,
    }
}

const READ: &str = "
SELECT d.company_id, d.product_id, d.move_line_id, d.serial_id, d.lot_id, d.event, d.method, d.quantity,
       d.value, d.recognition_date, d.currency_id, c.rounding, t.categ_id,
       COALESCE(l.done_at, d.recognition_date::timestamp), a.receipt_id
FROM stock_cost_distribution d
JOIN stock_posting_book b ON b.id = d.book_id AND b.purpose = 'primary'
JOIN product_product v ON v.id = d.product_id
JOIN product_template t ON t.id = v.product_tmpl_id
JOIN res_currency c ON c.id = d.currency_id
LEFT JOIN stock_move_line l ON l.id = d.move_line_id
LEFT JOIN stock_cost_adjustment a ON a.id = d.adjustment_id
WHERE d.id = $1";

const SOURCE: &str = "
INSERT INTO stk_value_source(company_id, product_id, origin_model, origin_id, component, source_revision, kind,
    cost_partition, effective_time, affected_from_time, method, policy, schema_version, semantic_version,
    request_canonical, request_digest)
VALUES($1, $2, 'stock.cost.distribution', $3, '', 0, $4, '', $5, $5, $6, 'cost_scale_v1', 1, 1,
    jsonb_build_object('distribution', $3::bigint), md5('distribution:' || $3::bigint::text))
RETURNING id";

const ALLOCATION: &str = "
INSERT INTO stk_value_source_alloc(source_id, ordinal, company_id, product_id, lot_id, move_line_id,
    serial_child_id, side, quantity, recorded_at)
VALUES($1, 0, $2, $3, $4, $5, $6, 'original', $7, now() AT TIME ZONE 'utc')";

const JOURNAL: &str = "
INSERT INTO stk_value_journal(source_id, company_id, product_id, lot_id, seq, role, quantity_delta, grid_delta,
    booked_delta, currency_id, currency_increment, rounding_mode, method, policy, category_id, effective_time,
    recognition_date, cause_journal_id, cause_source_id, generation, recorded_at)
VALUES($1, $2, $3, $4, $5, $6, $7, $8, $8, $9, $10, 'half_away_from_zero', $11, 'cost_scale_v1', $12, $13, $14,
    $15, $16, 0, now() AT TIME ZONE 'utc')";

/// Write the journal rows of one cost distribution; a posting of a shadow or simulation book is ignored.
pub(crate) async fn project(tx: &mut Transaction, distribution: i64) -> Result<()> {
    let rows = tx.query(READ, &[&distribution]).await?;
    let Some(r) = rows.first() else {
        return Ok(());
    };
    let company: i64 = r.try_get(0).map_err(decode)?;
    let product: i64 = r.try_get(1).map_err(decode)?;
    let line: Option<i64> = r.try_get(2).map_err(decode)?;
    let serial: Option<i64> = r.try_get(3).map_err(decode)?;
    let lot: Option<i64> = r.try_get(4).map_err(decode)?;
    let event: String = r.try_get(5).map_err(decode)?;
    let method: String = r.try_get(6).map_err(decode)?;
    let quantity: Decimal = r.try_get(7).map_err(decode)?;
    let value: Decimal = r.try_get(8).map_err(decode)?;
    let date: Date = r.try_get(9).map_err(decode)?;
    let currency: i64 = r.try_get(10).map_err(decode)?;
    let increment: Decimal = r.try_get(11).map_err(decode)?;
    let category: Option<i64> = r.try_get(12).map_err(decode)?;
    let at: DateTime = r.try_get(13).map_err(decode)?;
    let receipt: Option<i64> = r.try_get(14).map_err(decode)?;
    // shortcut: the journal requires a product category and the product model does not; an uncategorised
    // product gets no journal rows, until the journal accepts a missing category or the product requires one.
    let (Some(method), Some(shape), Some(category)) = (
        journal_method(&method),
        shape(&event, line.is_some()),
        category,
    ) else {
        return Ok(());
    };
    match shape {
        Shape::Movement | Shape::Opening => {
            let kind = if shape == Shape::Movement {
                "Movement"
            } else {
                "Opening"
            };
            let source: i64 = tx
                .query(
                    SOURCE,
                    &[&company, &product, &distribution, &kind, &at, &method],
                )
                .await?
                .first()
                .ok_or_else(|| Error::invariant("The valuation source has no ID."))?
                .try_get(0)
                .map_err(decode)?;
            if let Some(line) = line {
                tx.execute(
                    ALLOCATION,
                    &[
                        &source,
                        &company,
                        &product,
                        &lot,
                        &line,
                        &serial,
                        &quantity.abs(),
                    ],
                )
                .await?;
            }
            let none: Option<i64> = None;
            tx.execute(
                JOURNAL,
                &[
                    &source, &company, &product, &lot, &0_i32, &"initial", &quantity, &value,
                    &currency, &increment, &method, &category, &at, &date, &none, &none,
                ],
            )
            .await?;
        }
        Shape::Landed => {
            if value.is_zero() {
                // Standard cost books take a landed cost to variance: stock value is unchanged.
                return Ok(());
            }
            let receipt =
                receipt.ok_or_else(|| Error::invariant("A landed cost names no receipt."))?;
            let cause = tx
                .query(
                    "SELECT j.id, j.source_id, j.lot_id, j.effective_time FROM stk_value_journal j
                     JOIN stk_value_source s ON s.id = j.source_id
                     WHERE s.origin_model = 'stock.cost.distribution' AND s.origin_id = $1
                       AND j.company_id = $2 AND j.role = 'initial'",
                    &[&receipt, &company],
                )
                .await?;
            let Some(c) = cause.first() else {
                // The receipt was valued before the journal was written, or its method is not carried.
                return Ok(());
            };
            let (cause_journal, source): (i64, i64) =
                (c.try_get(0).map_err(decode)?, c.try_get(1).map_err(decode)?);
            let lot: Option<i64> = c.try_get(2).map_err(decode)?;
            let received: DateTime = c.try_get(3).map_err(decode)?;
            let seq: i32 = tx
                .query(
                    "SELECT COALESCE(MAX(seq), 0) + 1 FROM stk_value_journal
                     WHERE source_id = $1 AND lot_id IS NOT DISTINCT FROM $2",
                    &[&source, &lot],
                )
                .await?
                .first()
                .ok_or_else(|| Error::invariant("The journal sequence has no value."))?
                .try_get(0)
                .map_err(decode)?;
            // A cost correction is dated by day; it cannot take effect before the receipt it corrects.
            let effective = at.max(received);
            tx.execute(
                JOURNAL,
                &[
                    &source,
                    &company,
                    &product,
                    &lot,
                    &seq,
                    &"adjustment",
                    &Decimal::ZERO,
                    &value,
                    &currency,
                    &increment,
                    &method,
                    &category,
                    &effective,
                    &date,
                    &cause_journal,
                    &source,
                ],
            )
            .await?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stock_line_is_a_movement_whatever_its_event() {
        for event in [
            "receipt",
            "delivery",
            "vendor_return",
            "transfer_in",
            "production_issue",
        ] {
            assert_eq!(shape(event, true), Some(Shape::Movement));
        }
    }

    #[test]
    fn only_opening_and_landed_cost_adjustments_are_carried() {
        assert_eq!(shape("opening", false), Some(Shape::Opening));
        assert_eq!(shape("landed_cost", false), Some(Shape::Landed));
        for event in [
            "standard_revaluation",
            "period_close",
            "period_reopen",
            "downstream_cost",
            "opening_import",
        ] {
            assert_eq!(shape(event, false), None);
        }
    }

    #[test]
    fn the_journal_holds_standard_average_and_fifo_only() {
        assert_eq!(journal_method("average"), Some("average"));
        assert_eq!(journal_method("fifo"), Some("fifo"));
        assert_eq!(journal_method("standard"), Some("standard"));
        assert_eq!(journal_method("specific"), None);
        assert_eq!(journal_method("periodic_average"), None);
    }
}
