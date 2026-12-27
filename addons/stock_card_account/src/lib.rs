// SPDX-License-Identifier: MIT OR Apache-2.0
//! Values on the Stock Card: unit cost, value in, value out and the value balance, read from the
//! inventory cost ledger of `valuation` (`stock.cost.distribution`).
//!
//! Every posting of that ledger adds its signed `value` to the product's cost pool, so the sum of a
//! product's ledger rows up to a moment is what its stock was worth then. A row made by a stock move
//! line is the worth of that line on the card; a row made by a cost adjustment (opening value, landed
//! cost, standard cost revaluation) moves no stock and shows as a dated value row.
//!
//! The ledger keeps one value per product for the company, or for a warehouse under a book that costs
//! by warehouse. It has no value for one location or one lot. So the card is valued when its scope is
//! the whole company without a lot filter; for any other scope, or while no published primary book
//! covers the last day of the period, it shows quantities only. The values are those of the book that
//! covers the last day of the period: an earlier book's rows are not added to it.
//!
//! The figures are cost, before any write-down allowance (those are not in the ledger). They are shown
//! to stock managers, as the Value column of the stock position report is.

erp_sdk::addon!(
    name = "stock_card_account",
    depends = ["base", "stock_card", "valuation"]
);

use std::collections::{BTreeMap, BTreeSet};

use erp_addon_reporting::provider::ReportCx;
use erp_addon_stock_card::values::{
    CardValues, PageRequest, PageValues, ProductValue, Revaluation, ValueScope, ValueSession,
};
use erp_sdk::BoxFuture;
use erp_sdk::prelude::*;

const MANAGERS: &str = "stock.group_stock_manager";

/// The published primary book that covers a day (`$2`) of a company (`$1`).
const BOOK: &str = "SELECT id::bigint FROM stock_posting_book \
     WHERE company_id = $1::bigint AND purpose = 'primary' AND published \
     AND effective_from <= $2::date AND (effective_to IS NULL OR effective_to >= $2::date) \
     ORDER BY id LIMIT 2";

/// Per product: worth before the period, worth of the lines that came in and went out during it, and
/// worth at its end. A line's place in time is when it was done; an adjustment's is its day. The days
/// of the period (`$4`, `$5`) start and end in the caller's time zone (`$6`), as the card's rows do.
const PRODUCTS: &str = "WITH edge AS ( \
       SELECT ($4::date::timestamp AT TIME ZONE $6) AT TIME ZONE 'UTC' AS first_at, \
              (($5::date + 1)::timestamp AT TIME ZONE $6) AT TIME ZONE 'UTC' AS end_at), \
     source AS ( \
       SELECT d.product_id, d.move_line_id AS line, SUM(d.value) AS worth, \
              bool_and(CASE WHEN d.move_line_id IS NULL THEN d.recognition_date < $4::date \
                            ELSE l.done_at < edge.first_at END) AS earlier \
       FROM stock_cost_distribution d \
       LEFT JOIN stock_move_line l ON l.id = d.move_line_id \
       CROSS JOIN edge \
       WHERE d.company_id = $1::bigint AND d.book_id = $2::bigint \
         AND d.product_id = ANY($3::bigint[]) \
         AND CASE WHEN d.move_line_id IS NULL THEN d.recognition_date <= $5::date \
                  ELSE l.done_at < edge.end_at END \
       GROUP BY d.product_id, d.move_line_id, d.adjustment_id) \
     SELECT product_id::bigint, \
            COALESCE(SUM(worth) FILTER (WHERE earlier), 0), \
            COALESCE(SUM(worth) FILTER (WHERE NOT earlier AND line IS NOT NULL AND worth > 0), 0), \
            COALESCE(-SUM(worth) FILTER (WHERE NOT earlier AND line IS NOT NULL AND worth < 0), 0), \
            COALESCE(SUM(worth), 0) \
     FROM source GROUP BY product_id";

/// The lower edge of a page as `lower_at`: the time of its first line (`$6`), or the start of the
/// period (`$4`, in the caller's time zone `$5`) on the first page.
const LOWER: &str = "SELECT COALESCE($6::timestamp, \
       ($4::date::timestamp AT TIME ZONE $5) AT TIME ZONE 'UTC') AS lower_at";

/// The ledger rows of one product (`$3`), one per move line or adjustment, with their place in time.
const SOURCE: &str = "SELECT d.move_line_id AS line, MIN(d.id) AS key, SUM(d.value) AS worth, \
            MIN(d.event) AS event, \
            COALESCE(MIN(l.done_at), \
                     (MIN(d.recognition_date)::timestamp AT TIME ZONE $5) AT TIME ZONE 'UTC') AS at \
     FROM stock_cost_distribution d \
     LEFT JOIN stock_move_line l ON l.id = d.move_line_id \
     WHERE d.company_id = $1::bigint AND d.book_id = $2::bigint AND d.product_id = $3::bigint \
     GROUP BY d.move_line_id, d.adjustment_id";

/// A line is before the page when it sorts before the page's first line (`$7`); an adjustment when
/// its day starts before that line's time.
const EARLIER: &str = "(s.at < edge.lower_at \
     OR (s.line IS NOT NULL AND s.at = edge.lower_at AND s.line < $7::bigint))";

fn read(e: impl std::fmt::Display) -> Error {
    Error::db(format!("Reading the inventory cost ledger: {e}"))
}

/// The name of a value row that moves no stock on the card.
fn label(line: Option<i64>, event: &str) -> String {
    if line.is_some() {
        // a valued move that is not a row of this card (it stays inside the card's locations)
        return "Cost of a move outside the card".to_owned();
    }
    match event {
        "opening" | "opening_import" => "Opening value",
        "standard_revaluation" => "Standard cost revaluation",
        "landed_cost" => "Landed cost",
        "conversion_cost" => "Conversion cost",
        "production_settlement" => "Production settlement",
        "downstream_cost" => "Downstream cost",
        "period_close" => "Period-end cost",
        "period_reopen" => "Period reopening",
        other => return format!("Cost adjustment ({other})"),
    }
    .to_owned()
}

/// One call's view of the ledger: one book of one company over the card's period.
struct Ledger {
    company: i64,
    book: i64,
    from: Date,
    to: Date,
    tz: String,
}

impl ValueSession for Ledger {
    fn products<'a>(
        &'a self,
        cx: &'a mut ReportCx<'_>,
        products: &'a [i64],
    ) -> BoxFuture<'a, Result<BTreeMap<i64, ProductValue>>> {
        Box::pin(async move {
            let rows = cx
                .tx()
                .query(
                    PRODUCTS,
                    &[
                        &self.company,
                        &self.book,
                        &products,
                        &self.from,
                        &self.to,
                        &self.tz,
                    ],
                )
                .await?;
            let mut out = BTreeMap::new();
            for row in &rows {
                out.insert(
                    row.try_get::<_, i64>(0).map_err(read)?,
                    ProductValue {
                        opening: row.try_get(1).map_err(read)?,
                        value_in: row.try_get(2).map_err(read)?,
                        value_out: row.try_get(3).map_err(read)?,
                        closing: row.try_get(4).map_err(read)?,
                    },
                );
            }
            Ok(out)
        })
    }

    fn page<'a>(
        &'a self,
        cx: &'a mut ReportCx<'_>,
        product: i64,
        request: &'a PageRequest,
    ) -> BoxFuture<'a, Result<PageValues>> {
        Box::pin(async move {
            let lines: Vec<i64> = request.moves.iter().map(|m| m.line_id).collect();
            if lines.iter().collect::<BTreeSet<_>>().len() != lines.len() {
                // the ledger values each serial of a line apart; the card does not say which is which
                return Err(Error::validation(
                    "The Stock Card cannot show values for rows of serial numbers yet.",
                ));
            }
            let (lower_at, lower_line) = request.window_start.unzip();
            let (upper_at, upper_line) = request.window_end.unzip();
            let before = cx
                .tx()
                .query(
                    &format!(
                        "WITH edge AS ({LOWER}), s AS ({SOURCE}) \
                         SELECT COALESCE(SUM(s.worth), 0) FROM s CROSS JOIN edge WHERE {EARLIER}"
                    ),
                    &[
                        &self.company,
                        &self.book,
                        &product,
                        &self.from,
                        &self.tz,
                        &lower_at,
                        &lower_line,
                    ],
                )
                .await?;
            let before: Decimal = before
                .first()
                .ok_or_else(|| Error::invariant("A sum without a row."))?
                .try_get(0)
                .map_err(read)?;
            // the rows from the page's first line up to the next page's first line, or to the end of
            // the period on the last page
            let rows = cx
                .tx()
                .query(
                    &format!(
                        "WITH edge AS ({LOWER}), s AS ({SOURCE}), last AS ( \
                           SELECT COALESCE($9::timestamp, \
                             (($8::date + 1)::timestamp AT TIME ZONE $5) AT TIME ZONE 'UTC') AS upper_at) \
                         SELECT s.line::bigint, s.key::bigint, s.worth, s.event::text, s.at \
                         FROM s CROSS JOIN edge CROSS JOIN last \
                         WHERE s.worth <> 0 AND NOT {EARLIER} AND (s.at < last.upper_at \
                           OR (s.line IS NOT NULL AND s.at = last.upper_at AND s.line < $10::bigint)) \
                         ORDER BY s.at, s.key"
                    ),
                    &[
                        &self.company,
                        &self.book,
                        &product,
                        &self.from,
                        &self.tz,
                        &lower_at,
                        &lower_line,
                        &self.to,
                        &upper_at,
                        &upper_line,
                    ],
                )
                .await?;
            let on_page: BTreeMap<i64, usize> =
                lines.iter().enumerate().map(|(i, id)| (*id, i)).collect();
            let mut moves = vec![Decimal::ZERO; lines.len()];
            let mut revaluations = Vec::new();
            for row in &rows {
                let line: Option<i64> = row.try_get(0).map_err(read)?;
                let worth: Decimal = row.try_get(2).map_err(read)?;
                match line.and_then(|id| on_page.get(&id)) {
                    Some(index) => moves[*index] = worth,
                    None => {
                        let event: String = row.try_get(3).map_err(read)?;
                        revaluations.push(Revaluation {
                            at: row.try_get(4).map_err(read)?,
                            key: row.try_get(1).map_err(read)?,
                            delta: worth,
                            label: label(line, &event),
                        });
                    }
                }
            }
            Ok(PageValues {
                before,
                moves,
                revaluations,
            })
        })
    }
}

/// The cost ledger as the card's value hook.
struct LedgerValues;

impl CardValues for LedgerValues {
    fn session<'a>(
        &'a self,
        cx: &'a mut ReportCx<'_>,
        scope: &'a ValueScope,
    ) -> BoxFuture<'a, Result<Option<Box<dyn ValueSession>>>> {
        Box::pin(async move {
            let (env, tx) = cx.parts();
            // the ledger is read below without the caller's record rules, so the caller is checked here
            if !tx.has_group(env, MANAGERS).await? {
                return Ok(None);
            }
            if !scope.whole_company || !scope.lots.is_empty() {
                return Ok(None);
            }
            let books = tx.query(BOOK, &[&scope.company, &scope.to]).await?;
            let book: i64 = match books.as_slice() {
                [] => return Ok(None),
                [book] => book.try_get(0).map_err(read)?,
                _ => {
                    return Err(Error::validation(
                        "Two published primary inventory books cover the last day of the Stock Card.",
                    ));
                }
            };
            Ok(Some(Box::new(Ledger {
                company: scope.company,
                book,
                from: scope.from,
                to: scope.to,
                tz: env.tz().to_owned(),
            }) as Box<dyn ValueSession>))
        })
    }
}

erp_addon_stock_card::card_values_declarations!(LedgerValues);

#[cfg(test)]
mod tests {
    use super::label;

    #[test]
    fn a_value_row_is_named_after_what_made_it() {
        assert_eq!(label(None, "landed_cost"), "Landed cost");
        assert_eq!(label(None, "opening_import"), "Opening value");
        assert_eq!(
            label(None, "something_new"),
            "Cost adjustment (something_new)"
        );
        assert_eq!(
            label(Some(7), "transfer_in"),
            "Cost of a move outside the card"
        );
    }
}
