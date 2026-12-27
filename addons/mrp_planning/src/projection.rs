// SPDX-License-Identifier: MIT OR Apache-2.0
//! Live weekly MPS. Opening inventory is physical owned stock at read time, and earlier
//! unfulfilled commitments fall into the current week. There is no historical snapshot.
use crate::{
    decode,
    engine::{Day, Inputs, Product, week_start},
    models::MrpForecast,
    planning::{Scope, Visibility, check_visibility, inputs},
    scoped,
};
use erp_sdk::{Operation, prelude::*};
use std::collections::{BTreeMap, BTreeSet};

const RECORDS: &str = "SELECT f.id,f.company_id,f.warehouse_id,f.product_id,f.period_start,
           p.id,(CURRENT_TIMESTAMP AT TIME ZONE c.tz)::date
    FROM mrp_forecast f JOIN res_company c ON c.id=f.company_id
    LEFT JOIN mrp_plan p ON p.company_id=f.company_id AND p.warehouse_id=f.warehouse_id
    WHERE f.id=ANY($1)";
const SUGGESTIONS: &str = "SELECT id,product_id,need_date,quantity FROM mrp_supply_proposal
    WHERE company_id=$1 AND plan_id=$2 AND product_id=ANY($3) AND state='proposed'
      AND need_date BETWEEN $4 AND $5";

#[derive(Clone, Copy, Default, Debug, PartialEq)]
struct Week {
    opening: Decimal,
    demand: Decimal,
    replenishment: Decimal,
    suggested: Decimal,
    closing: Decimal,
}

fn overflow() -> Error {
    Error::validation("The weekly stock projection exceeds decimal precision.")
}

// A change to earlier demand or a proposal's approval also affects later forecast records
// that may already have been read in the same ORM transaction.
pub(super) async fn invalidate(tx: &mut Transaction) -> Result<()> {
    tx.invalidate_model(
        "mrp.forecast",
        Some(&[
            "opening_qty",
            "demand_qty",
            "replenishment_qty",
            "proposed_supply_qty",
            "projected_qty",
            "projection_available",
        ]),
    )
    .await
}

type Requested = BTreeMap<Product, BTreeSet<Day>>;
type Suggestions = BTreeMap<Product, Vec<(Day, Decimal)>>;

/// Iterate only weeks which contain demand, supply or a requested cell. A single displayed
/// week still carries all earlier demand and replenishment, including unshown products' MOs.
fn project(
    inputs: &Inputs,
    current_week: Day,
    requested: &Requested,
    suggestions: &Suggestions,
) -> Result<BTreeMap<(Product, Day), Week>> {
    let mut result = BTreeMap::new();
    for (&product, wanted) in requested {
        let mut weeks: BTreeMap<Day, Week> = wanted
            .range(current_week..)
            .map(|day| (*day, Week::default()))
            .collect();
        let Some((&last, _)) = weeks.last_key_value() else {
            continue;
        };
        for demand in inputs.needs.get(&product).into_iter().flatten() {
            let day = week_start(demand.day).max(current_week);
            if day <= last {
                let value = &mut weeks.entry(day).or_default().demand;
                *value = value.checked_add(demand.qty).ok_or_else(overflow)?;
            }
        }
        for &(day, quantity) in inputs.receipts.get(&product).into_iter().flatten() {
            let day = week_start(day).max(current_week);
            if day <= last {
                let value = &mut weeks.entry(day).or_default().replenishment;
                *value = value.checked_add(quantity).ok_or_else(overflow)?;
            }
        }
        for &(day, quantity) in suggestions.get(&product).into_iter().flatten() {
            if let Some(week) = weeks.get_mut(&week_start(day)) {
                week.suggested = week.suggested.checked_add(quantity).ok_or_else(overflow)?;
            }
        }
        let mut balance = inputs.balances.get(&product).copied().unwrap_or_default();
        for (day, mut week) in weeks {
            week.opening = balance;
            balance = balance
                .checked_add(week.replenishment)
                .and_then(|v| v.checked_sub(week.demand))
                .ok_or_else(overflow)?;
            week.closing = balance;
            if wanted.contains(&day) {
                result.insert((product, day), week);
            }
        }
    }
    Ok(result)
}

#[methods(MrpForecast, addon = "mrp_planning")]
impl MrpForecast {
    #[method(override)]
    async fn write(
        this: &RecordSet<MrpForecast>,
        tx: &mut Transaction,
        vals: RawVals,
        sup: Super,
    ) -> Result<()> {
        sup.call(tx, this.as_records(), (vals,)).await?;
        invalidate(tx).await
    }

    #[method(override)]
    async fn create(
        this: &RecordSet<MrpForecast>,
        tx: &mut Transaction,
        vals: Vec<RawVals>,
        sup: Super,
    ) -> Result<Records> {
        let created = sup.call(tx, this.as_records(), (vals,)).await?;
        invalidate(tx).await?;
        Ok(created)
    }

    #[method(override)]
    async fn unlink(this: &RecordSet<MrpForecast>, tx: &mut Transaction, sup: Super) -> Result<()> {
        sup.call(tx, this.as_records(), ()).await?;
        invalidate(tx).await
    }

    #[compute(depends=["product_id","warehouse_id","period_start","quantity"],depends_context=["uid","allowed_company_ids"])]
    async fn _compute_projection(
        this: &RecordSet<MrpForecast>,
        tx: &mut Transaction,
        out: &mut Assign<'_, MrpForecast>,
    ) -> Result<()> {
        let records = this.as_records();
        let ids: Vec<_> = records
            .rec_ids()
            .iter()
            .filter_map(|id| id.as_real().map(|v| v.get()))
            .collect();
        let mut results = BTreeMap::new();
        if !ids.is_empty() {
            records
                .browse(ids.iter().copied())?
                .check_access(tx, Operation::Read)
                .await?;
            tx.flush().await?;
            let mut groups =
                BTreeMap::<(i64, i64, Option<i64>, Date), Vec<(i64, Product, Day)>>::new();
            let mut access = Visibility::new();
            for r in tx.query(RECORDS, &[&ids]).await? {
                let today: Date = r.try_get(6).map_err(decode)?;
                let week: Date = r.try_get(4).map_err(decode)?;
                if week.days() < week_start(today.days()) {
                    continue;
                }
                let warehouse = r.try_get(2).map_err(decode)?;
                let product = r.try_get(3).map_err(decode)?;
                let plan = r.try_get(5).map_err(decode)?;
                access
                    .entry("stock.warehouse")
                    .or_default()
                    .insert(warehouse);
                access.entry("product.product").or_default().insert(product);
                if let Some(plan) = plan {
                    access.entry("mrp.plan").or_default().insert(plan);
                }
                groups
                    .entry((r.try_get(1).map_err(decode)?, warehouse, plan, today))
                    .or_default()
                    .push((r.try_get(0).map_err(decode)?, product, week.days()));
            }
            check_visibility(this.env(), tx, access).await?;
            for ((company, warehouse, plan, today), rows) in groups {
                let mut wanted = Requested::new();
                let mut last = today.days();
                for &(_, product, week) in &rows {
                    wanted.entry(product).or_default().insert(week);
                    last = last.max(week.checked_add(6).ok_or_else(overflow)?);
                }
                let s = Scope {
                    plan: plan.unwrap_or_default(),
                    company,
                    warehouse,
                    start: today,
                    end: Date::from_days(last),
                    today,
                };
                let env = scoped(this.env(), company)?;
                let skus: Vec<_> = wanted.keys().copied().collect();
                let actual = inputs(&env, tx, &s, Some(&skus)).await?;
                let mut suggested = Suggestions::new();
                if let Some(plan) = plan {
                    let first = Date::from_days(week_start(today.days()));
                    let mut access = Visibility::new();
                    for r in tx
                        .query(SUGGESTIONS, &[&company, &plan, &skus, &first, &s.end])
                        .await?
                    {
                        access
                            .entry("mrp.supply.proposal")
                            .or_default()
                            .insert(r.try_get(0).map_err(decode)?);
                        suggested
                            .entry(r.try_get(1).map_err(decode)?)
                            .or_default()
                            .push((
                                r.try_get::<_, Date>(2).map_err(decode)?.days(),
                                r.try_get(3).map_err(decode)?,
                            ));
                    }
                    check_visibility(&env, tx, access).await?;
                }
                let weeks = project(&actual, week_start(today.days()), &wanted, &suggested)?;
                for (id, product, week) in rows {
                    results.insert(
                        id,
                        *weeks
                            .get(&(product, week))
                            .ok_or_else(|| Error::invariant("Missing requested MPS week."))?,
                    );
                }
            }
        }
        for (index, id) in records.rec_ids().iter().enumerate() {
            let week = id.as_real().and_then(|v| results.get(&v.get()));
            out.set(index, MrpForecast::PROJECTION_AVAILABLE, week.is_some())?;
            let w = week.copied().unwrap_or_default();
            out.set(index, MrpForecast::OPENING_QTY, w.opening)?;
            out.set(index, MrpForecast::DEMAND_QTY, w.demand)?;
            out.set(index, MrpForecast::REPLENISHMENT_QTY, w.replenishment)?;
            out.set(index, MrpForecast::PROPOSED_SUPPLY_QTY, w.suggested)?;
            out.set(index, MrpForecast::PROJECTED_QTY, w.closing)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::{Demand, Origin, forecast_remaining};

    fn need(day: Day, qty: Decimal) -> Demand {
        Demand {
            day,
            qty,
            origin: Origin {
                model: "stock.move",
                record: 1,
                path: String::new(),
            },
        }
    }

    #[test]
    fn projected_balance_nets_forecasts_carries_hidden_weeks_and_excludes_suggestions() {
        // Monday January 5th, 1970 is day 4. In its week, two units sold have already
        // shipped (and left opening stock), a further four are open, and forecast is ten.
        let mut inputs = Inputs::default();
        inputs.balances.insert(1, 9.into());
        inputs.needs.insert(
            1,
            vec![
                need(7, 4.into()),
                need(4, forecast_remaining(10.into(), 6.into()).unwrap()),
                need(11, 3.into()), // component demand in an unshown week
                need(12, 2.into()),
            ],
        );
        inputs
            .receipts
            .insert(1, vec![(0, 1.into()), (20, 4.into())]);
        let wanted = BTreeMap::from([(1, BTreeSet::from([-3, 4, 18])), (2, BTreeSet::from([18]))]);
        let suggestions = BTreeMap::from([(1, vec![(20, 10.into()), (24, 3.into())])]);
        let got = project(&inputs, 4, &wanted, &suggestions).unwrap();
        assert_eq!(got.len(), 3); // past balances are never fabricated
        let current = got[&(1, 4)];
        assert_eq!(
            (
                current.opening,
                current.demand,
                current.replenishment,
                current.closing
            ),
            (9.into(), 8.into(), 1.into(), 2.into())
        );
        let later = got[&(1, 18)];
        assert_eq!(
            (
                later.opening,
                later.demand,
                later.replenishment,
                later.suggested,
                later.closing
            ),
            ((-3).into(), 0.into(), 4.into(), 13.into(), 1.into())
        );
        assert_eq!(got[&(2, 18)], Week::default());
    }

    #[test]
    fn fractional_stock_is_preserved_and_projection_overflow_is_rejected() {
        let mut inputs = Inputs::default();
        inputs.balances.insert(1, Decimal::new(35, 1));
        inputs.receipts.insert(1, vec![(4, Decimal::new(257, 2))]);
        inputs.needs.insert(1, vec![need(9, Decimal::new(129, 2))]);
        let wanted = BTreeMap::from([(1, BTreeSet::from([4]))]);
        assert_eq!(
            project(&inputs, 4, &wanted, &Suggestions::new()).unwrap()[&(1, 4)].closing,
            Decimal::new(478, 2)
        );
        inputs.balances.insert(1, Decimal::MAX);
        assert!(project(&inputs, 4, &wanted, &Suggestions::new()).is_err());
    }
}
