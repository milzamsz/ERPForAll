// SPDX-License-Identifier: MIT OR Apache-2.0
//! Translation of equity and other historical items at the rate of each entry, and of the results
//! of earlier years at the average rate of their own year. One rate for a whole balance would
//! change the opening equity of a subsidiary with every new rate.

use std::collections::{BTreeMap, BTreeSet};

use erp_addon_base::money::{CURRENCY_ROUNDING_MODE, RateBook};
use erp_sdk::ErrorKind;
use erp_sdk::money::{FxSnapshot, Increment};
use erp_sdk::prelude::*;

use super::db;
use crate::fiscal::calendar::{FiscalYearEnd, previous_day};
use crate::fiscal::settings::FiscalCalendar;

/// `account.consolidation.fixed.amount`: what a group carries a historical balance of a subsidiary
/// at up to a date, for equity from before the acquisition or before the first known rate.
#[model(
    name = "account.consolidation.fixed.amount",
    inherit = [crate::feature_gates::AccountingFeatureMixin],
    description = "Consolidation Fixed Amount",
    order = "company_id, account_id, id",
    company_access = direct(field = "company_id", branch = "exact", empty = "deny"),
    unique_indexes = [(
        "_group_company_account",
        "(group_id, company_id, COALESCE(account_id, 0))",
        "An account has one fixed group amount per group."
    )]
)]
pub struct AccountConsolidationFixedAmount {
    /// Consolidation group.
    #[field(
        many2one,
        comodel = "account.consolidation.group",
        required = true,
        ondelete = "cascade",
        index = true,
        string = "Consolidation Group"
    )]
    pub group_id: Option<RecId>,
    /// Group currency.
    #[field(
        many2one,
        comodel = "res.currency",
        related = "group_id.currency_id",
        string = "Group Currency"
    )]
    pub currency_id: Option<RecId>,
    /// The company whose balance it is.
    #[field(
        many2one,
        comodel = "res.company",
        required = true,
        ondelete = "restrict",
        string = "Company"
    )]
    pub company_id: Option<RecId>,
    /// The account with a historical rate; empty for the results of earlier years.
    #[field(
        many2one,
        comodel = "account.account",
        ondelete = "restrict",
        string = "Account",
        help = "Leave empty for the results of earlier years that are not on an equity account."
    )]
    pub account_id: Option<RecId>,
    /// The last day the amount covers. Later entries are translated one by one.
    #[field(date, required = true, string = "Up To")]
    pub date: Option<Date>,
    /// The balance up to that day in the group currency.
    #[field(
        monetary,
        currency_field = "currency_id",
        required = true,
        string = "Group Amount",
        help = "A debit is positive and a credit, such as share capital, is negative."
    )]
    pub amount: Decimal,
}

#[methods(AccountConsolidationFixedAmount, addon = "account")]
impl AccountConsolidationFixedAmount {
    #[constrains("group_id", "company_id", "account_id")]
    async fn _check_scope(
        this: &RecordSet<AccountConsolidationFixedAmount>,
        tx: &mut Transaction,
    ) -> Result<()> {
        tx.flush().await?;
        let rows = tx
            .query(
                "SELECT 1 FROM account_consolidation_fixed_amount f \
                 WHERE f.id = ANY($1::int8[]) AND ( \
                     NOT EXISTS (SELECT 1 FROM account_consolidation_unit u \
                         WHERE u.group_id = f.group_id AND u.company_id = f.company_id) \
                     OR (f.account_id IS NOT NULL AND NOT EXISTS ( \
                         SELECT 1 FROM account_account_res_company_rel r \
                         JOIN res_company o ON o.id = r.res_company_id \
                         JOIN res_company c ON c.id = f.company_id \
                         WHERE r.account_account_id = f.account_id \
                           AND starts_with(c.parent_path, o.parent_path)))) LIMIT 1",
                &[&this.as_records().ids()],
            )
            .await?;
        if rows.is_empty() {
            Ok(())
        } else {
            Err(Error::validation(
                "A fixed group amount belongs to a company of the group and one of its accounts.",
            ))
        }
    }
}

/// A part of a balance at one rate.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Part {
    pub label: String,
    pub local: Decimal,
    pub group: Decimal,
}

/// A balance translated in parts.
#[derive(Debug, Clone, Default, PartialEq)]
pub(super) struct Translated {
    pub local: Decimal,
    pub group: Decimal,
    pub parts: Vec<Part>,
}

impl Translated {
    /// Group currency per unit of the local one over all parts, for display.
    pub(super) fn rate(&self) -> Decimal {
        self.group
            .checked_div(self.local)
            .map_or(Decimal::ZERO, |rate| rate.round_dp(6))
    }

    pub(super) fn detail(&self) -> String {
        self.parts
            .iter()
            .map(|part| {
                format!(
                    "{}: {} = {}",
                    part.label,
                    part.local.normalize(),
                    part.group.normalize()
                )
            })
            .collect::<Vec<_>>()
            .join("\n")
    }
}

/// An account and the trading partner of its items.
pub(super) type Holder = (i64, Option<i64>);

/// The historical balances of one company by entry date.
pub(super) struct Dated {
    pub accounts: BTreeMap<Holder, Vec<(Date, Decimal)>>,
    /// Results before the period, by day.
    pub earlier: Vec<(Date, Decimal)>,
}

const SCOPE: &str = "\
    FROM account_move_line l \
    JOIN account_move m ON m.id = l.move_id \
    JOIN account_journal j ON j.id = m.journal_id \
    JOIN account_account a ON a.id = l.account_id \
    LEFT JOIN res_partner p ON p.id = l.partner_id \
    LEFT JOIN LATERAL ( \
        SELECT id FROM res_company WHERE partner_id = l.partner_id ORDER BY id LIMIT 1 \
    ) rc ON TRUE \
    WHERE l.company_id = $1 AND l.parent_state = 'posted' AND j.journal_group_id IS NULL \
      AND a.account_type <> 'off_balance'";

/// Reads the items of `accounts` up to `to` by day, and the results before `from` by day. The
/// filters are those of the balances of the run.
pub(super) async fn read(
    tx: &mut Transaction,
    company: i64,
    accounts: &[i64],
    from: Date,
    to: Date,
) -> Result<Dated> {
    let mut by_holder: BTreeMap<Holder, Vec<(Date, Decimal)>> = BTreeMap::new();
    if !accounts.is_empty() {
        let rows = tx
            .query(
                &format!(
                    "SELECT l.account_id::int8, \
                        COALESCE(l.trading_partner_company_id, p.trading_partner_company_id, rc.id)::int8, \
                        l.date, SUM(l.balance) {SCOPE} \
                       AND l.account_id = ANY($2::int8[]) AND l.date <= $4 \
                       AND (COALESCE(a.include_initial_balance, true) OR l.date >= $3) \
                     GROUP BY 1, 2, 3 HAVING SUM(l.balance) <> 0 ORDER BY 1, 2, 3"
                ),
                &[&company, &accounts, &from, &to],
            )
            .await?;
        for row in &rows {
            by_holder
                .entry((row.try_get(0).map_err(db)?, row.try_get(1).map_err(db)?))
                .or_default()
                .push((row.try_get(2).map_err(db)?, row.try_get(3).map_err(db)?));
        }
    }
    let rows = tx
        .query(
            &format!(
                "SELECT l.date, SUM(l.balance) {SCOPE} \
                   AND NOT COALESCE(a.include_initial_balance, true) AND l.date < $2 \
                 GROUP BY 1 HAVING SUM(l.balance) <> 0 ORDER BY 1"
            ),
            &[&company, &from],
        )
        .await?;
    let earlier = rows
        .iter()
        .map(|row| Ok((row.try_get(0).map_err(db)?, row.try_get(1).map_err(db)?)))
        .collect::<Result<_>>()?;
    Ok(Dated {
        accounts: by_holder,
        earlier,
    })
}

/// A fixed amount: the last day it covers and the balance in the group currency.
pub(super) type Fixed = (Date, Decimal);

/// The fixed amounts of `group` by company and account, `None` for the results of earlier years.
///
/// # Errors
///
/// `UserError` when one covers days after its balance ends: the run would count it too early.
pub(super) async fn fixed_amounts(
    tx: &mut Transaction,
    group: i64,
    from: Date,
    to: Date,
) -> Result<BTreeMap<(i64, Option<i64>), Fixed>> {
    let rows = tx
        .query(
            "SELECT f.company_id::int8, f.account_id::int8, f.date, f.amount, c.name::text \
             FROM account_consolidation_fixed_amount f JOIN res_company c ON c.id = f.company_id \
             WHERE f.group_id = $1 ORDER BY f.id",
            &[&group],
        )
        .await?;
    let mut found = BTreeMap::new();
    for row in &rows {
        let account: Option<i64> = row.try_get(1).map_err(db)?;
        let date: Date = row.try_get(2).map_err(db)?;
        let last = if account.is_some() {
            to
        } else {
            previous_day(from)
        };
        if date > last {
            let company: String = row.try_get(4).map_err(db)?;
            return Err(Error::user(format!(
                "A fixed group amount of {company} covers the time up to {date}, after {last}. \
                 It cannot be used for this period."
            )));
        }
        found.insert(
            (row.try_get(0).map_err(db)?, account),
            (date, row.try_get(3).map_err(db)?),
        );
    }
    Ok(found)
}

/// How one company is translated.
pub(super) struct Scope<'a> {
    pub env: &'a Env,
    /// The company whose rates are used.
    pub rates_of: RecId,
    pub company: i64,
    pub company_name: &'a str,
    pub local: RecId,
    pub group: RecId,
    /// The consolidated share of the company.
    pub share: Decimal,
    pub local_increment: &'a Increment,
    pub group_increment: &'a Increment,
}

/// Collects amounts per rate, so a balance with one rate is converted once and rounds as a whole.
#[derive(Default)]
struct Buckets(Vec<(String, FxSnapshot, Decimal)>);

impl Buckets {
    fn add(&mut self, label: String, snapshot: FxSnapshot, amount: Decimal) {
        let same = |other: &FxSnapshot| match (other.rates(), snapshot.rates()) {
            (Some((a, b)), Some((c, d))) => {
                (a.rate_id(), b.rate_id()) == (c.rate_id(), d.rate_id())
            }
            _ => false,
        };
        match self
            .0
            .iter_mut()
            .find(|(known, held, _)| *known == label && same(held))
        {
            Some((.., total)) => *total += amount,
            None => self.0.push((label, snapshot, amount)),
        }
    }

    fn translate(self, scope: &Scope<'_>, fixed: Option<(Decimal, Fixed)>) -> Result<Translated> {
        let mut out = Translated::default();
        let mut push = |label: String, local: Decimal, group: Decimal| {
            out.local += local;
            out.group += group;
            out.parts.push(Part {
                label,
                local,
                group,
            });
        };
        let round = |value: Decimal, increment: &Increment| -> Result<Decimal> {
            Ok(increment.quantize(value, CURRENCY_ROUNDING_MODE)?)
        };
        if let Some((covered, (date, amount))) = fixed {
            push(
                format!("fixed up to {date}"),
                round(covered * scope.share, scope.local_increment)?,
                round(amount * scope.share, scope.group_increment)?,
            );
        }
        for (label, snapshot, amount) in self.0 {
            let local = round(amount * scope.share, scope.local_increment)?;
            let group = snapshot
                .convert_exact(local)?
                .quantize(scope.group_increment, CURRENCY_ROUNDING_MODE)?;
            push(label, local, group);
        }
        Ok(out)
    }
}

/// The amount up to the cut-off of `fixed`, and the entries after it.
fn split(entries: &[(Date, Decimal)], fixed: Option<Fixed>) -> (Decimal, Vec<(Date, Decimal)>) {
    let covered = |date: Date| fixed.is_some_and(|(last, _)| date <= last);
    (
        entries
            .iter()
            .filter(|(date, _)| covered(*date))
            .map(|(_, amount)| *amount)
            .sum(),
        entries
            .iter()
            .filter(|(date, _)| !covered(*date))
            .copied()
            .collect(),
    )
}

/// The rate books of `dates`, or none when the type does not exist and `optional` allows it.
async fn books(
    tx: &mut Transaction,
    scope: &Scope<'_>,
    dates: &BTreeSet<Date>,
    code: &str,
    optional: bool,
) -> Result<BTreeMap<Date, RateBook>> {
    let dates: Vec<Date> = dates.iter().copied().collect();
    match RateBook::load_dates(
        scope.env,
        tx,
        scope.rates_of,
        &dates,
        code,
        &[scope.local, scope.group],
    )
    .await
    {
        Err(error) if optional && error.kind() == ErrorKind::Missing => Ok(BTreeMap::new()),
        other => other,
    }
}

/// The conversion of `scope` in the book of `date`; `None` without a rate.
fn snapshot(
    books: &BTreeMap<Date, RateBook>,
    scope: &Scope<'_>,
    date: Date,
) -> Result<Option<FxSnapshot>> {
    match books
        .get(&date)
        .map(|book| book.snapshot(scope.local, scope.group))
    {
        None => Ok(None),
        Some(Ok(snapshot)) => Ok(Some(snapshot)),
        Some(Err(error)) if error.kind() == ErrorKind::UserError => Ok(None),
        Some(Err(error)) => Err(error),
    }
}

/// The latest day of the rates of a conversion.
fn rate_day(snapshot: &FxSnapshot) -> Option<Date> {
    snapshot
        .rates()
        .into_iter()
        .flat_map(|(from, to)| [from.rate_date(), to.rate_date()])
        .flatten()
        .max()
}

fn on(day: Option<Date>) -> String {
    day.map_or_else(|| "no date".to_owned(), |day| day.to_string())
}

/// Translates each holder's entries at the rate of type `code` of their own day. Without one the
/// spot rate of that day is used and reported in `warnings` when `fallback` allows it. A later
/// rate is never used.
///
/// # Errors
///
/// `UserError` naming the currency and day without a rate.
pub(super) async fn by_entry(
    tx: &mut Transaction,
    scope: &Scope<'_>,
    accounts: &BTreeMap<Holder, Vec<(Date, Decimal)>>,
    fixed: &BTreeMap<(i64, Option<i64>), Fixed>,
    (code, fallback): (&str, bool),
    warnings: &mut BTreeSet<String>,
) -> Result<BTreeMap<Holder, Translated>> {
    let fixed_of = |account: i64| fixed.get(&(scope.company, Some(account))).copied();
    let open: BTreeMap<Holder, (Decimal, Vec<(Date, Decimal)>)> = accounts
        .iter()
        .map(|(holder, entries)| (*holder, split(entries, fixed_of(holder.0))))
        .collect();
    let dates: BTreeSet<Date> = open
        .values()
        .flat_map(|(_, entries)| entries.iter().map(|(date, _)| *date))
        .collect();
    let typed = books(tx, scope, &dates, code, fallback).await?;
    let mut missing = BTreeSet::new();
    for date in &dates {
        if snapshot(&typed, scope, *date)?.is_none() {
            missing.insert(*date);
        }
    }
    let spot = if fallback && !missing.is_empty() {
        books(tx, scope, &missing, erp_addon_base::SPOT_RATE_TYPE, false).await?
    } else {
        BTreeMap::new()
    };
    let mut out = BTreeMap::new();
    let mut fixed_used = BTreeSet::new();
    for (holder, (covered, entries)) in open {
        let mut buckets = Buckets::default();
        for (date, amount) in entries {
            if let Some(found) = snapshot(&typed, scope, date)? {
                buckets.add(format!("rate of {}", on(rate_day(&found))), found, amount);
            } else if let Some(found) = snapshot(&spot, scope, date)? {
                let day = on(rate_day(&found));
                warnings.insert(format!(
                    "{}, {date}: no {code} rate of {}, so the spot rate of {day} was used.",
                    scope.company_name,
                    found.from_currency()
                ));
                buckets.add(format!("spot rate of {day}"), found, amount);
            } else {
                return Err(no_rate(tx, scope, code, &format!("on or before {date}")).await?);
            }
        }
        // the amount is one per account, whatever partners its items name
        let fixed = fixed_of(holder.0).map(|(date, amount)| {
            let amount = if fixed_used.insert(holder.0) {
                amount
            } else {
                Decimal::ZERO
            };
            (covered, (date, amount))
        });
        out.insert(holder, buckets.translate(scope, fixed)?);
    }
    Ok(out)
}

/// Translates the results of earlier years, each at the rate of type `code` at the end of its own
/// fiscal year. The rate must be of that year; no other rate stands in for it.
///
/// # Errors
///
/// `UserError` naming the year without a rate.
pub(super) async fn earlier_results(
    tx: &mut Transaction,
    scope: &Scope<'_>,
    earlier: &[(Date, Decimal)],
    fixed: Option<Fixed>,
    code: &str,
    from: Date,
) -> Result<Translated> {
    let (covered, entries) = split(earlier, fixed);
    let mut years: BTreeMap<Date, (Date, Decimal)> = BTreeMap::new();
    if !entries.is_empty() {
        let year_end = year_end(tx, scope.company).await?;
        for (date, amount) in entries {
            let (first, last) = year_of(year_end, date)?;
            // a period that starts inside a year leaves the first part of it as earlier result
            let last = last.min(previous_day(from));
            years.entry(last).or_insert((first, Decimal::ZERO)).1 += amount;
        }
    }
    let typed = books(tx, scope, &years.keys().copied().collect(), code, false).await?;
    let mut buckets = Buckets::default();
    for (last, (first, amount)) in years {
        if amount.is_zero() {
            continue;
        }
        let found = snapshot(&typed, scope, last)?
            .filter(|found| rate_day(found).is_some_and(|day| day >= first));
        let Some(found) = found else {
            return Err(no_rate(
                tx,
                scope,
                code,
                &format!("between {first} and {last}, for the result of that year"),
            )
            .await?);
        };
        buckets.add(format!("result up to {last}"), found, amount);
    }
    buckets.translate(scope, fixed.map(|fixed| (covered, fixed)))
}

async fn year_end(tx: &mut Transaction, company: i64) -> Result<FiscalYearEnd> {
    let root: i64 = tx
        .query(
            "SELECT split_part(parent_path, '/', 1)::int8 FROM res_company WHERE id = $1",
            &[&company],
        )
        .await?
        .first()
        .ok_or_else(|| Error::missing("A company of the group no longer exists."))?
        .try_get(0)
        .map_err(db)?;
    Ok(FiscalCalendar::read(tx, root).await?.year_end())
}

/// The first and last day of the fiscal year of `date`.
fn year_of(end: FiscalYearEnd, date: Date) -> Result<(Date, Date)> {
    let year = end.fiscal_year_of(date)?;
    Ok((year.date_from(), year.date_to()))
}

async fn no_rate(tx: &mut Transaction, scope: &Scope<'_>, code: &str, when: &str) -> Result<Error> {
    let currency: String = tx
        .query(
            "SELECT name::text FROM res_currency WHERE id = $1",
            &[&scope.local.get()],
        )
        .await?
        .first()
        .ok_or_else(|| Error::missing("A currency of the group no longer exists."))?
        .try_get(0)
        .map_err(db)?;
    Ok(Error::user(format!(
        "{}: there is no {code} rate of {currency} {when}. Enter the rate, or a fixed group \
         amount for the time before the first known rate.",
        scope.company_name
    )))
}
