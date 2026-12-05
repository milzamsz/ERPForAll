// SPDX-License-Identifier: MIT OR Apache-2.0
//! The hook: journal sums per product for the edges of the period, per move line through the source
//! allocations, and adjustments as dated revaluation rows.
//!
//! The journal has no access row for any group, so it is read with the caller's transaction only after
//! the caller proved to be a stock manager, only for the card's one company and only for products the
//! caller's own move-line read returned (the card passes those). Shortcut: a journal row counts at its
//! `effective_time`, taken to be the `done_at` of the move it values.

use std::collections::BTreeMap;

use erp_addon_reporting::provider::ReportCx;
use erp_addon_stock_card::scope::{day, stamp};
use erp_addon_stock_card::values::{
    CardValues, MoveRef, PageRequest, PageValues, ProductValue, Revaluation, ValueScope,
    ValueSession,
};
use erp_sdk::BoxFuture;
use erp_sdk::prelude::*;

const MANAGERS: &str = "stock.group_stock_manager";

struct AccountValues;
erp_addon_stock_card::card_values_declarations!(AccountValues);

struct Session {
    company: i64,
    scale: u32,
    from: String,
    /// The last day; the SQL adds one so the bound is exclusive.
    to_next: String,
    tz: String,
    lots: Vec<i64>,
}

/// Naive-UTC instant of the start of a local day, as SQL.
const DAY_START: &str = "(($1::text)::date)::timestamp AT TIME ZONE $2::text AT TIME ZONE 'UTC'";

impl CardValues for AccountValues {
    fn session<'a>(
        &'a self,
        cx: &'a mut ReportCx<'_>,
        scope: &'a ValueScope,
    ) -> BoxFuture<'a, Result<Option<Box<dyn ValueSession>>>> {
        Box::pin(async move {
            let (env, tx) = cx.parts();
            if !tx.has_group(env, MANAGERS).await? {
                return Ok(None);
            }
            if !scope.whole_company {
                return Err(Error::validation(
                    "The Stock Card shows values for the whole company only: the valuation has no location. Clear the warehouse or location, or hide the value columns.",
                ));
            }
            Ok(Some(Box::new(Session {
                company: scope.company,
                scale: scope.currency_scale,
                from: day(scope.from),
                to_next: day(scope.to),
                tz: env.tz().to_owned(),
                lots: scope.lots.clone(),
            }) as Box<dyn ValueSession>))
        })
    }
}

fn money(value: Decimal, scale: u32) -> Decimal {
    value.round_dp(scale)
}

impl ValueSession for Session {
    fn products<'a>(
        &'a self,
        cx: &'a mut ReportCx<'_>,
        products: &'a [i64],
    ) -> BoxFuture<'a, Result<BTreeMap<i64, ProductValue>>> {
        Box::pin(async move {
            let products = products.to_vec();
            let sql = format!(
                "WITH b AS (SELECT {DAY_START} AS s, (($3::text)::date + 1)::timestamp AT TIME ZONE $2::text AT TIME ZONE 'UTC' AS e)
                 SELECT j.product_id,
                   COALESCE(SUM(j.booked_delta) FILTER (WHERE j.effective_time < b.s), 0),
                   COALESCE(SUM(j.booked_delta) FILTER (WHERE j.effective_time >= b.s AND j.effective_time < b.e
                            AND j.role = 'initial' AND j.quantity_delta > 0), 0),
                   COALESCE(-SUM(j.booked_delta) FILTER (WHERE j.effective_time >= b.s AND j.effective_time < b.e
                            AND j.role = 'initial' AND j.quantity_delta < 0), 0),
                   COALESCE(SUM(j.booked_delta) FILTER (WHERE j.effective_time < b.e), 0)
                 FROM stk_value_journal j, b
                 WHERE j.company_id = $4 AND j.product_id = ANY($5::bigint[])
                   AND (cardinality($6::bigint[]) = 0 OR j.lot_id = ANY($6::bigint[]))
                 GROUP BY j.product_id"
            );
            let rows = cx
                .tx()
                .query(
                    &sql,
                    &[
                        &self.from,
                        &self.tz,
                        &self.to_next,
                        &self.company,
                        &products,
                        &self.lots,
                    ],
                )
                .await?;
            let mut out = BTreeMap::new();
            for row in rows {
                let product: i64 = row.get(0);
                out.insert(
                    product,
                    ProductValue {
                        opening: money(row.get(1), self.scale),
                        value_in: money(row.get(2), self.scale),
                        value_out: money(row.get(3), self.scale),
                        closing: money(row.get(4), self.scale),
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
            let lines: Vec<i64> = request
                .moves
                .iter()
                .chain(&request.ties_before)
                .map(|m| m.line_id)
                .collect();
            let per_line = self.line_values(cx, &lines).await?;
            let of = |m: &MoveRef| per_line.get(&m.line_id).copied().unwrap_or(Decimal::ZERO);
            // everything before the page's first key is the opening (first page) or what the earlier
            // pages and their revaluations already added up to; the ties of the first instant that
            // come before it in card order are added by hand
            let start = request.window_start.map(|(at, _)| stamp(at));
            let before_sql = String::from(
                "SELECT COALESCE(SUM(booked_delta), 0) FROM stk_value_journal
                 WHERE company_id = $1 AND product_id = $2
                   AND (cardinality($3::bigint[]) = 0 OR lot_id = ANY($3::bigint[]))
                   AND effective_time < COALESCE(($4::text)::timestamp, (($5::text)::date)::timestamp AT TIME ZONE $6::text AT TIME ZONE 'UTC')"
            );
            let row = cx
                .tx()
                .query(
                    &before_sql,
                    &[
                        &self.company,
                        &product,
                        &self.lots,
                        &start,
                        &self.from,
                        &self.tz,
                    ],
                )
                .await?;
            let mut before: Decimal = row[0].get(0);
            before = money(before, self.scale);
            for tie in &request.ties_before {
                before += of(tie);
            }
            let end = request.window_end.map(|(at, _)| stamp(at));
            let reval_sql = String::from(
                "SELECT id, effective_time::text, booked_delta FROM stk_value_journal
                 WHERE company_id = $1 AND product_id = $2 AND role = 'adjustment'
                   AND (cardinality($3::bigint[]) = 0 OR lot_id = ANY($3::bigint[]))
                   AND effective_time >= COALESCE(($4::text)::timestamp, (($5::text)::date)::timestamp AT TIME ZONE $6::text AT TIME ZONE 'UTC')
                   AND effective_time < COALESCE(($8::text)::timestamp, (($7::text)::date + 1)::timestamp AT TIME ZONE $6::text AT TIME ZONE 'UTC')
                 ORDER BY effective_time, id"
            );
            let rows = cx
                .tx()
                .query(
                    &reval_sql,
                    &[
                        &self.company,
                        &product,
                        &self.lots,
                        &start,
                        &self.from,
                        &self.tz,
                        &self.to_next,
                        &end,
                    ],
                )
                .await?;
            let mut revaluations = Vec::new();
            for row in rows {
                let text: String = row.get(1);
                revaluations.push(Revaluation {
                    at: DateTime::parse_odoo(&text).ok_or_else(|| {
                        Error::internal("A journal time does not read as a datetime.")
                    })?,
                    key: row.get(0),
                    delta: money(row.get(2), self.scale),
                    label: "Revaluation".to_owned(),
                });
            }
            Ok(PageValues {
                before,
                moves: request.moves.iter().map(of).collect(),
                revaluations,
            })
        })
    }
}

impl Session {
    /// What each move line is worth, by its source allocations: the journal rows of a source, shared
    /// over its allocations by quantity. Shortcut: the share is rounded to the currency here.
    async fn line_values(
        &self,
        cx: &mut ReportCx<'_>,
        lines: &[i64],
    ) -> Result<BTreeMap<i64, Decimal>> {
        if lines.is_empty() {
            return Ok(BTreeMap::new());
        }
        let ids = lines.to_vec();
        let rows = cx
            .tx()
            .query(
                "SELECT a.move_line_id, COALESCE(SUM(j.booked_delta * a.quantity / t.total), 0)
                 FROM stk_value_source_alloc a
                 JOIN (SELECT source_id, SUM(quantity) AS total FROM stk_value_source_alloc
                        WHERE side = 'original' GROUP BY source_id) t ON t.source_id = a.source_id
                 JOIN stk_value_journal j ON j.source_id = a.source_id AND j.role = 'initial'
                      AND (a.lot_id IS NULL OR j.lot_id = a.lot_id)
                 WHERE a.company_id = $1 AND a.side = 'original' AND a.move_line_id = ANY($2::bigint[])
                   AND t.total <> 0
                 GROUP BY a.move_line_id",
                &[&self.company, &ids],
            )
            .await?;
        Ok(rows
            .iter()
            .map(|r| (r.get::<_, i64>(0), money(r.get(1), self.scale)))
            .collect())
    }
}
