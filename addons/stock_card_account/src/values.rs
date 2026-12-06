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
    CardValues, Flow, MoveRef, PageRequest, PageValues, ProductValue, Revaluation, ValueScope,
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
    /// A card of a warehouse or location: valued by quantity at the company unit cost (D8).
    scoped: bool,
    /// The start of the period and the end of its last day, as instants (naive UTC).
    start: DateTime,
    end_next: DateTime,
}

/// The company-wide worth and quantity of a product after each instant a journal row takes effect.
struct Curve(Vec<Point>);

struct Point {
    at: DateTime,
    first_id: i64,
    quantity: Decimal,
    value: Decimal,
}

impl Curve {
    /// The unit cost after the rows up to `at` (`inclusive`) or before it. `None` when the company
    /// holds no quantity then, so no unit cost exists.
    fn unit(&self, at: DateTime, inclusive: bool) -> Option<Decimal> {
        let n = self
            .0
            .partition_point(|p| if inclusive { p.at <= at } else { p.at < at });
        let point = self.0.get(n.checked_sub(1)?)?;
        point.value.checked_div(point.quantity)
    }

    /// `quantity` at that unit cost. A product without any journal row is not valued: worth nothing,
    /// as on a whole-company card. Held quantity with no unit cost is an error, not a zero.
    fn worth(&self, quantity: Decimal, at: DateTime, inclusive: bool) -> Result<Decimal> {
        if quantity.is_zero() || self.0.is_empty() || self.0[0].at > at {
            return Ok(Decimal::ZERO);
        }
        let cost = self.unit(at, inclusive).ok_or_else(|| {
            Error::validation(
                "A product held in the scope has no unit cost then: the company holds none of it.",
            )
        })?;
        Ok(quantity * cost)
    }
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
            if !scope.whole_company && !scope.lots.is_empty() {
                return Err(Error::validation(
                    "The Stock Card values a warehouse or location without a lot filter only: clear the lots, or hide the value columns.",
                ));
            }
            let (from, to_next, tz) = (day(scope.from), day(scope.to), env.tz().to_owned());
            let bounds = tx
                .query(
                    &format!(
                        "SELECT ({DAY_START})::text, ((($3::text)::date + 1)::timestamp AT TIME ZONE $2::text AT TIME ZONE 'UTC')::text"
                    ),
                    &[&from, &tz, &to_next],
                )
                .await?;
            let read = |i: usize| -> Result<DateTime> {
                let text: String = bounds[0].get(i);
                DateTime::parse_odoo(&text)
                    .ok_or_else(|| Error::internal("A period bound does not read as a datetime."))
            };
            Ok(Some(Box::new(Session {
                company: scope.company,
                scale: scope.currency_scale,
                scoped: !scope.whole_company,
                start: read(0)?,
                end_next: read(1)?,
                from,
                to_next,
                tz,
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
        flows: &'a BTreeMap<i64, Flow>,
    ) -> BoxFuture<'a, Result<BTreeMap<i64, ProductValue>>> {
        Box::pin(async move {
            if self.scoped {
                return self.scoped_products(cx, products, flows).await;
            }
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
            if self.scoped {
                return self.scoped_page(cx, product, request).await;
            }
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
    /// The company-wide curve of one product up to the end of the period. Shortcut: every journal row
    /// of the product is read, and an instant is read to the second like the card's own times.
    async fn curve(&self, cx: &mut ReportCx<'_>, product: i64) -> Result<Curve> {
        let end = stamp(self.end_next);
        let rows = cx
            .tx()
            .query(
                "SELECT id, effective_time::text, quantity_delta, booked_delta FROM stk_value_journal
                 WHERE company_id = $1 AND product_id = $2 AND effective_time < ($3::text)::timestamp
                 ORDER BY effective_time, id",
                &[&self.company, &product, &end],
            )
            .await?;
        let mut points: Vec<Point> = Vec::new();
        for row in rows {
            let text: String = row.get(1);
            let at = DateTime::parse_odoo(&text)
                .ok_or_else(|| Error::internal("A journal time does not read as a datetime."))?;
            let (quantity, value): (Decimal, Decimal) = (row.get(2), row.get(3));
            match points.last_mut() {
                Some(last) if last.at == at => {
                    last.quantity += quantity;
                    last.value += value;
                }
                _ => {
                    let (q0, v0) = points
                        .last()
                        .map_or((Decimal::ZERO, Decimal::ZERO), |p| (p.quantity, p.value));
                    points.push(Point {
                        at,
                        first_id: row.get(0),
                        quantity: q0 + quantity,
                        value: v0 + value,
                    });
                }
            }
        }
        Ok(Curve(points))
    }

    /// Quantity in the scope times the company unit cost: opening at the start of the period, closing
    /// at its end, and each move of the period at the unit cost of its own instant (D8).
    async fn scoped_products(
        &self,
        cx: &mut ReportCx<'_>,
        products: &[i64],
        flows: &BTreeMap<i64, Flow>,
    ) -> Result<BTreeMap<i64, ProductValue>> {
        let mut out = BTreeMap::new();
        for &product in products {
            let flow = flows
                .get(&product)
                .ok_or_else(|| Error::internal("A scoped card has no quantities for a product."))?;
            let curve = self.curve(cx, product).await?;
            let (mut value_in, mut value_out) = (Decimal::ZERO, Decimal::ZERO);
            for m in &flow.moves {
                let worth = curve.worth(m.quantity.abs(), m.at, true)?;
                if m.quantity > Decimal::ZERO {
                    value_in += worth;
                } else {
                    value_out += worth;
                }
            }
            let last = self.end_next;
            out.insert(
                product,
                ProductValue {
                    opening: money(curve.worth(flow.opening, self.start, false)?, self.scale),
                    value_in: money(value_in, self.scale),
                    value_out: money(value_out, self.scale),
                    closing: money(curve.worth(flow.closing, last, true)?, self.scale),
                },
            );
        }
        Ok(out)
    }

    /// One page of a scoped card. The worth after each instant is the held quantity at that instant's
    /// unit cost; a move counts at the unit cost after its own journal rows and the change of the unit
    /// cost shows as a revaluation row after the moves of the instant. The shown balances are rounded
    /// worths and every row carries the difference of two of them, so a page adds up exactly.
    async fn scoped_page(
        &self,
        cx: &mut ReportCx<'_>,
        product: i64,
        request: &PageRequest,
    ) -> Result<PageValues> {
        let curve = self.curve(cx, product).await?;
        let ties: Decimal = request.ties_before.iter().map(|m| m.quantity).sum();
        let mut exact = match request.window_start {
            None => curve.worth(request.quantity_before, self.start, false)?,
            Some((t, _)) => {
                let mut sum = curve.worth(request.quantity_before - ties, t, false)?;
                for tie in &request.ties_before {
                    sum += curve.worth(tie.quantity, t, true)?;
                }
                sum
            }
        };
        let before = money(exact, self.scale);
        let mut shown = before;
        let from = request.window_start.map_or(self.start, |(t, _)| t);
        let in_window =
            |p: &&Point| p.at >= from && request.window_end.is_none_or(|(end, _)| p.at < end);
        let mut instants = curve.0.iter().filter(in_window).peekable();
        let mut held = request.quantity_before;
        let (mut moves, mut revaluations) = (Vec::new(), Vec::new());
        let settle = |exact: Decimal, shown: &mut Decimal| {
            let now = money(exact, self.scale);
            let delta = now - *shown;
            *shown = now;
            delta
        };
        for (i, m) in request.moves.iter().enumerate() {
            // the instants before this move
            while let Some(p) = instants.next_if(|p| p.at < m.at) {
                exact = curve.worth(held, p.at, true)?;
                let delta = settle(exact, &mut shown);
                if !delta.is_zero() {
                    revaluations.push(Revaluation {
                        at: p.at,
                        key: p.first_id,
                        delta,
                        label: "Revaluation".to_owned(),
                    });
                }
            }
            held += m.quantity;
            exact += curve.worth(m.quantity, m.at, true)?;
            moves.push(settle(exact, &mut shown));
            // the revaluation of the move's own instant comes after the moves of that instant
            if request.moves.get(i + 1).is_none_or(|next| next.at != m.at)
                && let Some(p) = instants.next_if(|p| p.at == m.at)
            {
                exact = curve.worth(held, p.at, true)?;
                let delta = settle(exact, &mut shown);
                if !delta.is_zero() {
                    revaluations.push(Revaluation {
                        at: p.at,
                        key: p.first_id,
                        delta,
                        label: "Revaluation".to_owned(),
                    });
                }
            }
        }
        for p in instants {
            exact = curve.worth(held, p.at, true)?;
            let delta = settle(exact, &mut shown);
            if !delta.is_zero() {
                revaluations.push(Revaluation {
                    at: p.at,
                    key: p.first_id,
                    delta,
                    label: "Revaluation".to_owned(),
                });
            }
        }
        Ok(PageValues {
            before,
            moves,
            revaluations,
        })
    }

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
