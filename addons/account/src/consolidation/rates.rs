// SPDX-License-Identifier: MIT OR Apache-2.0
//! The exchange rates of one consolidation run. A rate counts from its date until the next one:
//! profit and loss is translated per month and historical items per posting day, so a rate that is
//! entered later leaves earlier amounts as they were.

use std::collections::{BTreeMap, BTreeSet};

use erp_addon_base::money::{RateBook, RateTypeRef};
use erp_sdk::ErrorKind;
use erp_sdk::money::{FxSnapshot, RateDateRule};
use erp_sdk::prelude::*;

use super::db;

/// The rate method of profits before the period: the average rate of their month, so that they keep
/// the amount that the run of their year showed. A month without one uses the historical rate.
pub(super) const EARLIER_PROFIT: &str = "earlier_profit";

const AVERAGE: usize = 0;
const HISTORICAL: usize = 1;

/// A rate type and the dates on which its rates start, oldest first.
struct RateDays {
    code: String,
    days: Vec<Date>,
    strictly_before: bool,
    expires: bool,
}

pub(super) struct RunRates {
    env: Env,
    company: RecId,
    group_currency: RecId,
    currencies: Vec<RecId>,
    date_to: Date,
    fallback_to_spot: bool,
    closing: Option<RateBook>,
    kinds: Vec<RateDays>,
    /// The books read so far, spot rates under `None`.
    books: BTreeMap<(Option<usize>, Date), RateBook>,
    months_without_average: BTreeSet<(String, Date)>,
}

/// The first and the last day of the month of `day`.
fn month_of(day: Date) -> Result<(Date, Date)> {
    let (year, month, _) = day.ymd();
    let (next_year, next_month) = match month {
        12 => (year + 1, 1),
        _ => (year, month + 1),
    };
    Date::from_ymd(year, month, 1)
        .zip(Date::from_ymd(next_year, next_month, 1))
        .map(|(first, next)| (first, Date::from_days(next.days() - 1)))
        .ok_or_else(|| Error::invariant(format!("No month for {day}.")))
}

/// The stored rates that a conversion uses.
fn rate_ids(fx: &FxSnapshot) -> Option<(Option<i64>, Option<i64>)> {
    fx.rates().map(|(from, to)| (from.rate_id(), to.rate_id()))
}

impl RunRates {
    /// `codes` are the closing, average and historical rate types of the group. A type that does
    /// not exist is an error, unless the group falls back to spot rates.
    #[allow(clippy::too_many_arguments)]
    pub(super) async fn load(
        env: &Env,
        tx: &mut Transaction,
        company: RecId,
        group_currency: RecId,
        currencies: Vec<RecId>,
        date_to: Date,
        [closing, average, historical]: [String; 3],
        fallback_to_spot: bool,
    ) -> Result<Self> {
        let rule = RateDateRule::OnOrBefore;
        let spot = RateBook::load(env, tx, company, date_to, rule, &currencies).await?;
        let closing =
            match RateBook::load_typed(env, tx, company, date_to, &closing, &currencies).await {
                Ok(book) => Some(book),
                Err(err) if fallback_to_spot && err.kind() == ErrorKind::Missing => None,
                Err(err) => return Err(err),
            };
        let ids: Vec<i64> = currencies.iter().map(|c| c.get()).collect();
        let mut kinds = Vec::with_capacity(2);
        for code in [average, historical] {
            let mut kind = RateDays {
                code,
                days: Vec::new(),
                strictly_before: false,
                expires: false,
            };
            match RateTypeRef::by_code(tx, &kind.code).await {
                Ok(rate_type) => {
                    kind.strictly_before = rate_type.rule() == RateDateRule::StrictlyBefore;
                    let rows = tx
                        .query(
                            "SELECT DISTINCT r.name, t.validity_days IS NOT NULL \
                             FROM res_currency_rate r \
                             JOIN res_currency_rate_type t ON t.id = r.rate_type_id \
                             WHERE t.id = $1 AND r.currency_id = ANY($2::int8[]) \
                               AND (r.company_id IS NULL OR r.company_id = $3) AND r.name <= $4 \
                             ORDER BY 1",
                            &[&rate_type.id(), &ids, &spot.root_company_id(), &date_to],
                        )
                        .await?;
                    for row in rows {
                        kind.days.push(row.try_get(0).map_err(db)?);
                        kind.expires = row.try_get(1).map_err(db)?;
                    }
                }
                Err(err) if fallback_to_spot && err.kind() == ErrorKind::Missing => {}
                Err(err) => return Err(err),
            }
            kinds.push(kind);
        }
        Ok(Self {
            env: env.clone(),
            company,
            group_currency,
            currencies,
            date_to,
            fallback_to_spot,
            closing,
            kinds,
            books: BTreeMap::from([((None, date_to), spot)]),
            months_without_average: BTreeSet::new(),
        })
    }

    /// The conversion with the rates of a type that count on `day`, or with the spot rates.
    async fn on_day(
        &mut self,
        tx: &mut Transaction,
        kind: Option<usize>,
        currency: RecId,
        day: Date,
    ) -> Result<FxSnapshot> {
        if !self.books.contains_key(&(kind, day)) {
            let (env, company, currencies) = (&self.env, self.company, &self.currencies);
            let book = if let Some(kind) = kind.map(|kind| &self.kinds[kind]) {
                // A rate dated on the day itself counts for that day, also for a type whose rates
                // are otherwise used from the next day.
                let date = Date::from_days(day.days() + i32::from(kind.strictly_before));
                RateBook::load_typed(env, tx, company, date, &kind.code, currencies).await?
            } else {
                let rule = RateDateRule::OnOrBefore;
                RateBook::load(env, tx, company, day, rule, currencies).await?
            };
            self.books.insert((kind, day), book);
        }
        self.books[&(kind, day)].snapshot(currency, self.group_currency)
    }

    /// The rate that counts on `day`, else the first one that starts later, up to `limit`.
    async fn typed(
        &mut self,
        tx: &mut Transaction,
        kind: usize,
        currency: RecId,
        day: Date,
        limit: Date,
    ) -> Result<Option<FxSnapshot>> {
        let RateDays { days, expires, .. } = &self.kinds[kind];
        let (started, later) = days.split_at(days.partition_point(|start| *start <= day));
        let current = started
            .last()
            .map(|start| if *expires { day } else { *start });
        let starts: Vec<Date> = current
            .into_iter()
            .chain(later.iter().copied().take_while(|start| *start <= limit))
            .collect();
        for start in starts {
            match self.on_day(tx, Some(kind), currency, start).await {
                Ok(fx) => return Ok(Some(fx)),
                // The dates belong to all currencies of the run: this one starts later.
                Err(err) if err.kind() == ErrorKind::UserError => {}
                Err(err) => return Err(err),
            }
        }
        Ok(None)
    }

    /// The spot rate of `day` when the group allows it, else the error that names what is missing.
    async fn without_rate(
        &mut self,
        tx: &mut Transaction,
        kind: usize,
        currency: RecId,
        day: Date,
    ) -> Result<FxSnapshot> {
        if self.fallback_to_spot {
            return self.on_day(tx, None, currency, day).await;
        }
        let (env, code) = (&self.env, &self.kinds[kind].code);
        RateBook::load_typed(env, tx, self.company, day, code, &self.currencies)
            .await?
            .snapshot(currency, self.group_currency)
    }

    async fn historical(
        &mut self,
        tx: &mut Transaction,
        currency: RecId,
        day: Date,
    ) -> Result<FxSnapshot> {
        match self
            .typed(tx, HISTORICAL, currency, day, self.date_to)
            .await?
        {
            Some(fx) => Ok(fx),
            None => self.without_rate(tx, HISTORICAL, currency, day).await,
        }
    }

    /// The conversion of a balance of `day` on an item with this rate method.
    async fn rate(
        &mut self,
        tx: &mut Transaction,
        method: &str,
        currency: RecId,
        day: Date,
    ) -> Result<FxSnapshot> {
        match method {
            "closing" => {
                if let Some(book) = &self.closing {
                    match book.snapshot(currency, self.group_currency) {
                        Err(err) if self.fallback_to_spot && err.kind() == ErrorKind::UserError => {
                        }
                        found => return found,
                    }
                }
                self.on_day(tx, None, currency, self.date_to).await
            }
            "historical" => self.historical(tx, currency, day).await,
            "average" | EARLIER_PROFIT => {
                let (first, last) = month_of(day)?;
                let last = last.min(self.date_to);
                // One average for a whole year is dated at its end.
                let limit = Date::from_days(last.days() + 366).min(self.date_to);
                let found = self.typed(tx, AVERAGE, currency, last, limit).await?;
                let own = found.as_ref().and_then(FxSnapshot::rates);
                let own = own.is_some_and(|(from, to)| {
                    let in_month = |date| first <= date && date <= last;
                    from.rate_date().is_none_or(in_month) && to.rate_date().is_none_or(in_month)
                });
                let fx = match found {
                    Some(fx) => fx,
                    None if method == EARLIER_PROFIT => {
                        return self.historical(tx, currency, last).await;
                    }
                    None => self.without_rate(tx, AVERAGE, currency, last).await?,
                };
                if method == "average" && !own {
                    self.months_without_average
                        .insert((fx.from_currency().to_string(), first));
                }
                Ok(fx)
            }
            "computed_cta" => Err(Error::validation(
                "Cannot directly translate a local GL balance using rate method 'computed_cta'.",
            )),
            other => Err(Error::validation(format!(
                "Unsupported translation rate method '{other}'."
            ))),
        }
    }

    /// The balances of the days added up per rate. A company in the group currency needs none.
    pub(super) async fn per_rate(
        &mut self,
        tx: &mut Transaction,
        method: &str,
        currency: RecId,
        balances: &BTreeMap<Date, Decimal>,
    ) -> Result<Vec<(Option<FxSnapshot>, Decimal)>> {
        if currency == self.group_currency {
            return Ok(vec![(None, balances.values().sum())]);
        }
        let mut sums = Vec::<(FxSnapshot, Decimal)>::new();
        for (&day, &amount) in balances.iter().filter(|(_, amount)| !amount.is_zero()) {
            let fx = self.rate(tx, method, currency, day).await?;
            match sums
                .iter_mut()
                .find(|(used, _)| rate_ids(used) == rate_ids(&fx))
            {
                Some((_, sum)) => *sum += amount,
                None => sums.push((fx, amount)),
            }
        }
        Ok(sums.into_iter().map(|(fx, sum)| (Some(fx), sum)).collect())
    }

    /// The months of the period whose profit and loss has no average rate of its own.
    pub(super) fn note(&self) -> Option<String> {
        let months: Vec<String> = self
            .months_without_average
            .iter()
            .map(|(currency, first)| {
                let (year, month, _) = first.ymd();
                format!("{currency} {year}-{month:02}")
            })
            .collect();
        (!months.is_empty()).then(|| {
            format!(
                "No average rate is dated in these months, so their profit and loss uses the nearest rate: {}. Enter one average rate per month and execute the run again.",
                months.join(", ")
            )
        })
    }
}
