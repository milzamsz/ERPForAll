// SPDX-License-Identifier: MIT OR Apache-2.0
//! Sales Team Dashboard (`crm.team` extension): live `dashboard_card` v1 JSON showing
//! Quotations, Confirmed Sales Orders, To Invoice, and Target vs Confirmed Sales.

use std::collections::BTreeMap;

use erp_addon_base::money::{CURRENCY_ROUNDING_MODE, RateBook, RoundingTable};
use erp_addon_sales_team::CrmTeam;
use erp_sdk::ErrorKind;
use erp_sdk::money::RateDateRule;
use erp_sdk::prelude::*;
use erp_sdk::serde_json::{Value as Json, json};

/// Pure exact-decimal achievement percentage against a team's invoicing target.
pub fn compute_target_achievement(confirmed_amount: Decimal, target: Decimal) -> Decimal {
    if target > Decimal::ZERO {
        ((confirmed_amount * Decimal::from(100)) / target).round_dp(1)
    } else {
        Decimal::ZERO
    }
}

/// Extension of `crm.team` providing Sales KPIs and a Kanban dashboard card.
#[extend(CrmTeam, addon = "sale")]
pub struct CrmTeamSaleDashboard {
    /// Contract v1 JSON rendered by `widget="dashboard_card"` on the Sales Teams Kanban board.
    #[field(
        text,
        compute = "_compute_sale_dashboard_card",
        string = "Sales Dashboard"
    )]
    pub sale_dashboard_card: Option<Arc<str>>,
    /// Historical metrics on the explicitly selected all-periods view.
    #[field(
        text,
        compute = "_compute_all_periods_card",
        string = "Sales Dashboard (All Periods)"
    )]
    pub sale_dashboard_all_periods_card: Option<Arc<str>>,
}

fn db(e: impl std::fmt::Display) -> Error {
    Error::db(format!("sales team dashboard: {e}"))
}

#[methods(CrmTeam, addon = "sale")]
impl CrmTeamSaleDashboard {
    #[compute(
        depends = ["name", "invoiced_target", "company_id"],
        depends_context = ["uid", "allowed_company_ids", "tz"]
    )]
    async fn _compute_sale_dashboard_card(
        this: &RecordSet<CrmTeam>,
        tx: &mut Transaction,
        out: &mut Assign<'_, CrmTeam>,
    ) -> Result<()> {
        compute_dashboard_cards(this, tx, out, Period::ThisMonth).await
    }

    #[compute(depends = ["name", "invoiced_target", "company_id"], depends_context = ["uid", "allowed_company_ids"])]
    async fn _compute_all_periods_card(
        this: &RecordSet<CrmTeam>,
        tx: &mut Transaction,
        out: &mut Assign<'_, CrmTeam>,
    ) -> Result<()> {
        compute_dashboard_cards(this, tx, out, Period::All).await
    }
}

#[derive(Clone, Copy)]
enum Period {
    ThisMonth,
    All,
}

/// Counts are independent of conversion. Never publish a partial currency total.
#[derive(Clone, Copy, Default)]
struct Metric {
    count: i64,
    total: Decimal,
    missing_rate: bool,
}

async fn compute_dashboard_cards(
    this: &RecordSet<CrmTeam>,
    tx: &mut Transaction,
    out: &mut Assign<'_, CrmTeam>,
    period: Period,
) -> Result<()> {
    if this.is_empty() {
        return Ok(());
    }
    tx.flush().await?;
    let ids = this.as_records().ids();
    let targets = this.mapped(tx, CrmTeam::INVOICED_TARGET).await?;
    let companies = this.mapped(tx, CrmTeam::COMPANY_ID).await?;
    let env = this.env().clone();

    // Resolve company currency (or current company's currency for shared teams).
    let fallback_company = env.company_id()?;
    let mut currency_cache: BTreeMap<i64, Option<i64>> = BTreeMap::new();
    let mut team_companies: Vec<Option<i64>> = Vec::with_capacity(ids.len());
    let mut team_currencies: Vec<Option<i64>> = Vec::with_capacity(ids.len());
    let mut currency_rec_ids: std::collections::BTreeSet<RecId> = std::collections::BTreeSet::new();
    for comp in &companies {
        let cid = comp.map(RecId::get).or(fallback_company);
        team_companies.push(cid);
        let cur = if let Some(cid) = cid {
            if let Some(&cached) = currency_cache.get(&cid) {
                cached
            } else {
                let c = match env
                    .sudo(true)
                    .records("res.company")?
                    .browse([cid])?
                    .cell(tx, "currency_id")
                    .await?
                {
                    Cell::Id(cur_id) => Some(cur_id),
                    Cell::Null => None,
                    other => {
                        return Err(Error::programming(format!(
                            "res.company.currency_id returned {other:?}, expected id or null"
                        )));
                    }
                };
                currency_cache.insert(cid, c);
                c
            }
        } else {
            None
        };
        if let Some(rec) = cur.and_then(RecId::from_real) {
            currency_rec_ids.insert(rec);
        }
        team_currencies.push(cur);
    }
    let cur_list: Vec<RecId> = currency_rec_ids.into_iter().collect();
    let rounding = if cur_list.is_empty() {
        None
    } else {
        Some(RoundingTable::load(&env, tx, &cur_list).await?)
    };

    // A half-open local calendar month works across DST and the December/January boundary.
    // The exact same UTC bounds go into the card's drill-down and the ORM search.
    let (label, date_domain) = match period {
        Period::All => ("All Periods", Vec::new()),
        Period::ThisMonth => {
            let rows = tx
                .query(
                    "WITH m AS (SELECT date_trunc('month', $1::date::timestamp) AS start) \
                     SELECT timezone('UTC', timezone($2, start))::text, \
                            timezone('UTC', timezone($2, start + interval '1 month'))::text FROM m",
                    &[&env.context_today()?, &env.tz()],
                )
                .await?;
            let row = rows
                .first()
                .ok_or_else(|| Error::invariant("Missing month boundaries."))?;
            let start: String = row.try_get(0).map_err(db)?;
            let end: String = row.try_get(1).map_err(db)?;
            (
                "This Month",
                vec![
                    json!(["date_order", ">=", start]),
                    json!(["date_order", "<", end]),
                ],
            )
        }
    };
    let domain_with_dates = |mut criteria: Vec<Json>| {
        criteria.extend_from_slice(&date_domain);
        Json::Array(criteria)
    };
    // Enforce sale.order read access, personal record rules, and allowed_company_ids.
    let visible_orders = env
        .records("sale.order")?
        .search(
            tx,
            &Domain::from_json(&domain_with_dates(vec![json!(["team_id", "in", ids])]))?,
        )
        .await?;
    let visible_ids = visible_orders.ids();

    // Aggregate only visible sales orders per team and currency, converting foreign currencies
    // into each team's target currency so mixed currencies are never blindly summed.
    let mut metrics: BTreeMap<i64, [Metric; 3]> = BTreeMap::new();
    if !visible_ids.is_empty() {
        let rows = tx
                .query(
                    "SELECT team_id::int8, currency_id::int8, \
                            COUNT(*) FILTER (WHERE state IN ('draft', 'sent'))::int8, \
                            COALESCE(SUM(amount_untaxed) FILTER (WHERE state IN ('draft', 'sent')), 0), \
                            COUNT(*) FILTER (WHERE state = 'sale')::int8, \
                            COALESCE(SUM(amount_untaxed) FILTER (WHERE state = 'sale'), 0), \
                            COUNT(*) FILTER (WHERE state = 'sale' AND invoice_status = 'to invoice')::int8, \
                            ARRAY_AGG(id::int8) FILTER (WHERE state = 'sale' AND invoice_status = 'to invoice') \
                     FROM sale_order \
                     WHERE id = ANY($1) \
                     GROUP BY team_id, currency_id",
                    &[&visible_ids],
                )
                .await?;
        let mut billable_orders = Vec::new();
        for row in &rows {
            let ids: Option<Vec<i64>> = row.try_get(7).map_err(db)?;
            billable_orders.extend(ids.into_iter().flatten());
        }
        let remaining =
            crate::dashboard_billing::remaining_by_order(tx, &env, &billable_orders).await?;
        let team_target: BTreeMap<i64, (Option<i64>, Option<i64>)> = ids
            .iter()
            .zip(&team_companies)
            .zip(&team_currencies)
            .map(|((&tid, &cid), &cur)| (tid, (cid, cur)))
            .collect();
        let today = env.context_today()?;
        for row in rows {
            let tid: i64 = row.try_get(0).map_err(db)?;
            let src_cur: Option<i64> = row.try_get(1).map_err(db)?;
            let q_cnt: i64 = row.try_get(2).map_err(db)?;
            let q_amt: Decimal = row.try_get(3).map_err(db)?;
            let s_cnt: i64 = row.try_get(4).map_err(db)?;
            let s_amt: Decimal = row.try_get(5).map_err(db)?;
            let inv_cnt: i64 = row.try_get(6).map_err(db)?;
            let orders: Option<Vec<i64>> = row.try_get(7).map_err(db)?;
            let inv_amt = orders
                .into_iter()
                .flatten()
                .filter_map(|id| remaining.get(&id))
                .sum::<Decimal>();
            let values = [(q_cnt, q_amt), (s_cnt, s_amt), (inv_cnt, inv_amt)];
            let totals = metrics.entry(tid).or_default();
            let mut converted = [q_amt, s_amt, inv_amt].map(Some);
            if let Some(&(Some(comp_id), Some(dst_cur))) = team_target.get(&tid)
                && let Some(sc) = src_cur
                && sc != dst_cur
                && values.iter().any(|(_, amount)| !amount.is_zero())
            {
                let from = RecId::from_real(sc)
                    .ok_or_else(|| Error::invariant("Invalid source currency id."))?;
                let to = RecId::from_real(dst_cur)
                    .ok_or_else(|| Error::invariant("Invalid target currency id."))?;
                let comp = RecId::from_real(comp_id)
                    .ok_or_else(|| Error::invariant("Invalid company id."))?;
                // Use a single snapshot for all three amounts, with the same date rule as convert.
                let rates = RateBook::load(
                    &env,
                    tx,
                    comp,
                    today,
                    RateDateRule::StrictlyBefore,
                    &[from, to],
                )
                .await?;
                let rate = match rates.snapshot(from, to) {
                    Ok(snapshot) => Some(snapshot),
                    // snapshot reports UserError only for an absent rate. Propagate all other errors.
                    Err(error) if error.kind() == ErrorKind::UserError => None,
                    Err(error) => return Err(error),
                };
                let increment = rounding
                    .as_ref()
                    .ok_or_else(|| Error::invariant("Missing team currency precision."))?
                    .get(to)?
                    .increment();
                for (value, (_, amount)) in converted.iter_mut().zip(values) {
                    if !amount.is_zero() {
                        *value = match &rate {
                            Some(fx) => Some(
                                fx.convert_exact(amount)?
                                    .quantize(increment, CURRENCY_ROUNDING_MODE)?,
                            ),
                            None => None,
                        };
                    }
                }
            }
            for ((metric, (count, _)), amount) in totals.iter_mut().zip(values).zip(converted) {
                metric.count += count;
                if let Some(value) = amount {
                    metric.total += value;
                } else {
                    metric.missing_rate = true;
                }
            }
        }
    }

    let fmt_amt = |amt: Decimal, cur: Option<i64>| -> Result<String> {
        if let (Some(table), Some(rec)) = (&rounding, cur.and_then(RecId::from_real)) {
            let inc = table.get(rec)?.increment();
            Ok(inc.quantize(amt, CURRENCY_ROUNDING_MODE)?.to_string())
        } else {
            Ok(amt.round_dp(2).to_string())
        }
    };

    for (index, ((&tid, &target), &currency)) in
        ids.iter().zip(&targets).zip(&team_currencies).enumerate()
    {
        let [quotes, sales, invoices] = metrics.get(&tid).copied().unwrap_or_default();
        let display = |metric: Metric, label: &str| -> Result<_> {
            if metric.missing_rate {
                return Ok((format!("{label} · Missing rate"), None, None));
            }
            Ok((
                label.to_owned(),
                Some(fmt_amt(metric.total, currency)?),
                currency,
            ))
        };
        let (q_label, q_amt, q_cur) = display(quotes, "Quotations")?;
        let (s_label, s_amt, s_cur) = display(sales, "Sales Orders")?;
        let (inv_label, inv_amt, inv_cur) = display(invoices, "To Invoice")?;
        let buttons = vec![json!({
            "label": "New Quotation",
            "action": "sale.action_quotations",
            "view_mode": "form",
            "context": {"default_team_id": tid},
            "primary": true,
        })];
        let stats = vec![
            json!({
                "label": q_label,
                "count": quotes.count,
                "amount": q_amt,
                "currency_id": q_cur,
                "action": "sale.action_quotations",
                "domain": domain_with_dates(vec![json!(["team_id", "=", tid]), json!(["state", "in", ["draft", "sent"]])]),
                "context": {"default_team_id": tid},
                "tone": if quotes.missing_rate { "warning" } else { "neutral" },
            }),
            json!({
                "label": s_label,
                "count": sales.count,
                "amount": s_amt,
                "currency_id": s_cur,
                "action": "sale.action_orders",
                "domain": domain_with_dates(vec![json!(["team_id", "=", tid]), json!(["state", "=", "sale"])]),
                "context": {"default_team_id": tid},
                "tone": if sales.missing_rate { "warning" } else { "neutral" },
            }),
            json!({
                "label": inv_label,
                "count": invoices.count,
                "amount": inv_amt,
                "currency_id": inv_cur,
                "action": "sale.action_orders",
                "domain": domain_with_dates(vec![json!(["team_id", "=", tid]), json!(["state", "=", "sale"]), json!(["invoice_status", "=", "to invoice"])]),
                "context": {"default_team_id": tid},
                "tone": if invoices.count > 0 || invoices.missing_rate { "warning" } else { "neutral" },
            }),
        ];
        let chart = if !sales.missing_rate
            && (target > Decimal::ZERO || sales.total > Decimal::ZERO)
        {
            let pct = compute_target_achievement(sales.total, target);
            json!({
                "type": "bar",
                "label": format!("{label} · Target ({pct}%)"),
                "points": [
                    {"label": "Sales", "value": fmt_amt(sales.total, currency)?, "tone": "warning"},
                    {"label": "Target", "value": fmt_amt(target, currency)?, "tone": "neutral"},
                ],
            })
        } else {
            Json::Null
        };
        let card = json!({
            "v": 1,
            "buttons": buttons,
            "stats": stats,
            "chart": chart,
        });
        out.set(
            index,
            match period {
                Period::ThisMonth => CrmTeamSaleDashboard::SALE_DASHBOARD_CARD,
                Period::All => CrmTeamSaleDashboard::SALE_DASHBOARD_ALL_PERIODS_CARD,
            },
            Some(Arc::from(card.to_string())),
        )?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::compute_target_achievement;
    use erp_sdk::Decimal;
    use std::str::FromStr;

    #[test]
    fn target_achievement_is_exact_decimal() {
        assert_eq!(
            compute_target_achievement(
                Decimal::from_str("7500.00").unwrap(),
                Decimal::from_str("10000.00").unwrap(),
            ),
            Decimal::from_str("75.0").unwrap()
        );
        assert_eq!(
            compute_target_achievement(Decimal::from(500), Decimal::ZERO),
            Decimal::ZERO
        );
    }
}
