// SPDX-License-Identifier: MIT OR Apache-2.0
//! Translation of equity and other historical items at the rate of each entry, and of the results
//! of earlier years at the average rate of their own year. One rate for a whole balance would
//! change the opening equity of a subsidiary with every new rate.

use std::collections::{BTreeMap, BTreeSet};

use erp_addon_base::money::{CURRENCY_ROUNDING_MODE, RateBook};
use erp_sdk::ErrorKind;
use erp_sdk::money::{ExactRatio, FxSnapshot, Increment};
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
    /// Results before the period, by account and day.
    pub earlier: BTreeMap<Holder, Vec<(Date, Decimal)>>,
}

/// The posted items of company `$1` that a run reads, with their partner `tp.company`. `$2` and
/// `$3` are the companies bought by the group and the days of it: a sale to one of them before
/// that day was a sale to a third party.
pub(super) const SCOPE: &str = "\
    FROM account_move_line l \
    JOIN account_move m ON m.id = l.move_id \
    JOIN account_journal j ON j.id = m.journal_id \
    JOIN account_account a ON a.id = l.account_id \
    LEFT JOIN res_partner p ON p.id = l.partner_id \
    LEFT JOIN LATERAL ( \
        SELECT id FROM res_company WHERE partner_id = l.partner_id ORDER BY id LIMIT 1 \
    ) rc ON TRUE \
    LEFT JOIN unnest($2::int8[], $3::date[]) AS bought(company, day) \
      ON bought.company = COALESCE(l.trading_partner_company_id, p.trading_partner_company_id, rc.id) \
    CROSS JOIN LATERAL (SELECT CASE \
        WHEN COALESCE(a.include_initial_balance, true) OR bought.day IS NULL OR l.date >= bought.day \
        THEN COALESCE(l.trading_partner_company_id, p.trading_partner_company_id, rc.id) \
        END::int8 AS company) tp \
    WHERE l.company_id = $1 AND l.parent_state = 'posted' AND j.journal_group_id IS NULL \
      AND a.account_type <> 'off_balance'";

/// The companies bought by the group and the first day of each in it.
#[derive(Debug, Default)]
pub(super) struct Bought {
    pub companies: Vec<i64>,
    pub days: Vec<Date>,
}

/// Reads the items of the historical `holders` up to `to` by day, and the results before `from` by
/// day. The filters are those of the balances of the run.
pub(super) async fn read(
    tx: &mut Transaction,
    company: i64,
    bought: &Bought,
    holders: &BTreeSet<Holder>,
    (from, to): (Date, Date),
) -> Result<Dated> {
    let accounts: Vec<i64> = holders
        .iter()
        .map(|(account, _)| *account)
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let mut by_holder: BTreeMap<Holder, Vec<(Date, Decimal)>> = BTreeMap::new();
    if !accounts.is_empty() {
        let rows = tx
            .query(
                &format!(
                    "SELECT l.account_id::int8, tp.company, l.date, SUM(l.balance) {SCOPE} \
                       AND l.account_id = ANY($4::int8[]) AND l.date <= $6 \
                       AND (COALESCE(a.include_initial_balance, true) OR l.date >= $5) \
                     GROUP BY 1, 2, 3 HAVING SUM(l.balance) <> 0 ORDER BY 1, 2, 3"
                ),
                &[
                    &company,
                    &bought.companies,
                    &bought.days,
                    &accounts,
                    &from,
                    &to,
                ],
            )
            .await?;
        for row in &rows {
            by_holder
                .entry((row.try_get(0).map_err(db)?, row.try_get(1).map_err(db)?))
                .or_default()
                .push((row.try_get(2).map_err(db)?, row.try_get(3).map_err(db)?));
        }
    }
    // items of one account can go to other group items by their trading partner
    by_holder.retain(|holder, _| holders.contains(holder));
    let mut earlier: BTreeMap<Holder, Vec<(Date, Decimal)>> = BTreeMap::new();
    for row in &tx
        .query(
            &format!(
                "SELECT l.account_id::int8, tp.company, l.date, SUM(l.balance) {SCOPE} \
                   AND NOT COALESCE(a.include_initial_balance, true) AND l.date < $4 \
                 GROUP BY 1, 2, 3 HAVING SUM(l.balance) <> 0 ORDER BY 1, 2, 3"
            ),
            &[&company, &bought.companies, &bought.days, &from],
        )
        .await?
    {
        earlier
            .entry((row.try_get(0).map_err(db)?, row.try_get(1).map_err(db)?))
            .or_default()
            .push((row.try_get(2).map_err(db)?, row.try_get(3).map_err(db)?));
    }
    Ok(Dated {
        accounts: by_holder,
        earlier,
    })
}

/// The part of the entries from `from` to `to` on the `capital` accounts that came from the other
/// `equity` accounts, such as retained earnings turned into share capital. Nobody paid for it. An
/// entry that also takes in money or withholds a tax has only its smaller side as that part.
pub(super) async fn capitalised(
    tx: &mut Transaction,
    company: i64,
    bought: &Bought,
    (capital, equity): (&[i64], &[i64]),
    (from, to): (Date, Date),
) -> Result<BTreeMap<Holder, Vec<(Date, Decimal)>>> {
    let mut found: BTreeMap<Holder, Vec<(Date, Decimal)>> = BTreeMap::new();
    for row in &tx
        .query(
            &format!(
                "WITH moved AS ( \
                     SELECT e.move_id, \
                            SUM(e.balance) FILTER (WHERE e.account_id = ANY($4::int8[])) AS paid, \
                            SUM(e.balance) FILTER (WHERE e.account_id <> ALL($4::int8[])) AS other \
                     FROM account_move_line e \
                     WHERE e.company_id = $1 AND e.account_id = ANY($5::int8[]) \
                       AND e.date BETWEEN $6 AND $7 GROUP BY 1) \
                 SELECT l.account_id::int8, tp.company, l.date, \
                        SUM(l.balance * LEAST(1, abs(moved.other) / abs(moved.paid))) \
                 {} AND l.account_id = ANY($4::int8[]) AND l.date BETWEEN $6 AND $7 \
                 GROUP BY 1, 2, 3 HAVING SUM(l.balance) <> 0 ORDER BY 1, 2, 3",
                SCOPE.replace(
                    "WHERE l.company_id",
                    "JOIN moved ON moved.move_id = l.move_id AND moved.paid * moved.other < 0 \
                     WHERE l.company_id"
                )
            ),
            &[
                &company,
                &bought.companies,
                &bought.days,
                &capital,
                &equity,
                &from,
                &to,
            ],
        )
        .await?
    {
        found
            .entry((row.try_get(0).map_err(db)?, row.try_get(1).map_err(db)?))
            .or_default()
            .push((row.try_get(2).map_err(db)?, row.try_get(3).map_err(db)?));
    }
    Ok(found)
}

/// Refuses a closing of the result of `company` in the fiscal year it was bought in, when the run
/// from `from` to `to` holds it: it takes back the result from before `day` too, and does not say
/// how much. That is an entry that brings accounts of the result to zero against equity, or, in
/// any number of entries of which one takes the whole result to equity, no result left at the end
/// although there was one before `day`.
pub(super) async fn refuse_closing(
    tx: &mut Transaction,
    company: i64,
    company_name: &str,
    day: Date,
    (from, to): (Date, Date),
) -> Result<()> {
    let (first, last) = year_of(year_end(tx, company).await?, day)?;
    let (from, to) = (from.max(day), to.min(last));
    if day == first || from > to {
        return Ok(());
    }
    let rows = tx
        .query(
            "WITH result AS ( \
                 SELECT l.move_id, l.account_id, l.date, l.balance FROM account_move_line l \
                 JOIN account_move m ON m.id = l.move_id \
                 JOIN account_journal j ON j.id = m.journal_id \
                 JOIN account_account a ON a.id = l.account_id \
                 WHERE l.company_id = $1 AND l.parent_state = 'posted' AND j.journal_group_id IS NULL \
                   AND NOT COALESCE(a.include_initial_balance, true) \
                   AND a.account_type NOT IN ('off_balance', 'equity_unaffected') \
                   AND l.balance <> 0 AND l.date <= $5), \
             closing AS ( \
                 SELECT r.move_id, r.date FROM result r \
                 WHERE r.date >= $4 AND NOT EXISTS ( \
                     SELECT 1 FROM account_move_line l JOIN account_account a ON a.id = l.account_id \
                     WHERE l.move_id = r.move_id AND l.balance <> 0 \
                       AND COALESCE(a.include_initial_balance, true) AND a.account_type <> 'equity') \
                 GROUP BY 1, 2 HAVING SUM(r.balance) <> 0 \
                     AND bool_and((SELECT SUM(o.balance) = 0 \
                             OR SUM(o.balance) FILTER (WHERE o.date >= $2) = 0 \
                         FROM result o WHERE o.account_id = r.account_id AND o.date <= r.date)) \
                     AND bool_or((SELECT SUM(o.balance) <> 0 FROM result o \
                         WHERE o.account_id = r.account_id AND o.date BETWEEN $2 AND $3::date - 1))) \
             (SELECT c.date FROM closing c ORDER BY c.date LIMIT 1) \
             UNION ALL \
             (SELECT $5::date WHERE EXISTS (SELECT 1 FROM result WHERE date >= $4) \
                 AND EXISTS (SELECT 1 FROM account_move_line l \
                     JOIN account_account a ON a.id = l.account_id \
                     WHERE l.company_id = $1 AND l.parent_state = 'posted' AND l.balance <> 0 \
                       AND a.account_type IN ('equity', 'equity_unaffected') \
                       AND l.date BETWEEN $4 AND $5 \
                     GROUP BY l.move_id, l.date \
                     HAVING SUM(l.balance) <> 0 AND SUM(l.balance) = (SELECT SUM(o.balance) FROM result o \
                         WHERE o.date >= $2 AND o.date < l.date)) \
                 AND EXISTS (SELECT 1 FROM result WHERE date BETWEEN $2 AND $3::date - 1 \
                             GROUP BY account_id HAVING SUM(balance) <> 0) \
                 AND NOT EXISTS (SELECT 1 FROM result GROUP BY account_id \
                     HAVING SUM(balance) <> 0 \
                        AND SUM(balance) FILTER (WHERE date >= $2) <> 0)) \
             LIMIT 1",
            &[&company, &first, &day, &from, &to],
        )
        .await?;
    let Some(row) = rows.first() else {
        return Ok(());
    };
    let date: Date = row.try_get(0).map_err(db)?;
    Err(Error::user(format!(
        "{company_name} was bought on {day} and closed its result of that year by {date}. The \
         closing does not tell the result before the acquisition from the later one. Reverse it \
         on the same day: a consolidation carries earlier results forward without a closing entry."
    )))
}

/// A balance the group carries at an amount of its own: the last day it covers, the balance in the
/// group currency and what set it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Fixed {
    pub last: Date,
    pub amount: Decimal,
    pub label: &'static str,
}

/// What the fixed amounts of a company are for.
#[derive(Debug, Clone, Copy)]
pub(super) enum Purpose {
    /// A balance up to a date.
    Balance,
    /// The same in a comparison without acquisition dates, which skips an amount it cannot use.
    Comparison,
    /// The equity on the day before this one, when the group bought the company.
    Acquisition(Date),
    /// Nothing: the company is not in the group yet.
    Outside,
}

/// The fixed amounts of `group` by company and account, `None` for the results of earlier years.
///
/// # Errors
///
/// `UserError` when one covers days after its balance ends: the run would count it too early. For
/// a company bought by the group, when one is not of the day before.
pub(super) async fn fixed_amounts(
    tx: &mut Transaction,
    group: i64,
    from: Date,
    to: Date,
    purposes: &BTreeMap<i64, Purpose>,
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
        let id: i64 = row.try_get(0).map_err(db)?;
        let purpose = purposes.get(&id).copied().unwrap_or(Purpose::Balance);
        let last = if account.is_some() {
            to
        } else {
            previous_day(from)
        };
        let company: String = row.try_get(4).map_err(db)?;
        if let Purpose::Acquisition(day) = purpose {
            let before = previous_day(day);
            if date != before {
                return Err(Error::user(format!(
                    "{company} was bought on {day}, so its fixed group amounts are its equity on \
                     {before}. One of them is up to {date}."
                )));
            }
        } else if matches!(purpose, Purpose::Outside)
            || (matches!(purpose, Purpose::Comparison) && date > last)
        {
            continue;
        } else if date > last {
            return Err(Error::user(format!(
                "A fixed group amount of {company} covers the time up to {date}, after {last}. \
                 It cannot be used for this period."
            )));
        }
        found.insert(
            (id, account),
            Fixed {
                last: date,
                amount: row.try_get(3).map_err(db)?,
                label: "fixed",
            },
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

/// Collects amounts per rate, so a balance with one rate is converted once and rounds as a whole,
/// however many days that rate was entered for.
#[derive(Default)]
struct Buckets(Vec<Bucket>);

struct Bucket {
    labels: Vec<String>,
    factor: ExactRatio,
    snapshot: FxSnapshot,
    amount: Decimal,
}

impl Buckets {
    fn add(&mut self, label: String, snapshot: FxSnapshot, amount: Decimal) -> Result<()> {
        let factor = snapshot.factor()?;
        match self.0.iter_mut().find(|bucket| bucket.factor == factor) {
            Some(bucket) => {
                if !bucket.labels.contains(&label) {
                    bucket.labels.push(label);
                }
                bucket.amount += amount;
            }
            None => self.0.push(Bucket {
                labels: vec![label],
                factor,
                snapshot,
                amount,
            }),
        }
        Ok(())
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
        if let Some((covered, fixed)) = fixed {
            push(
                format!("{} up to {}", fixed.label, fixed.last),
                round(covered * scope.share, scope.local_increment)?,
                round(fixed.amount * scope.share, scope.group_increment)?,
            );
        }
        for bucket in self.0 {
            let local = round(bucket.amount * scope.share, scope.local_increment)?;
            let group = bucket
                .snapshot
                .convert_exact(local)?
                .quantize(scope.group_increment, CURRENCY_ROUNDING_MODE)?;
            push(bucket.labels.join(", "), local, group);
        }
        Ok(out)
    }
}

/// The amount up to the cut-off of `fixed`, and the entries after it.
fn split(entries: &[(Date, Decimal)], fixed: Option<Fixed>) -> (Decimal, Vec<(Date, Decimal)>) {
    let covered = |date: Date| fixed.is_some_and(|fixed| date <= fixed.last);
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

/// The days of the two rates of a conversion, the local currency first; none for the reference
/// currency of the rates.
fn rate_days(snapshot: &FxSnapshot) -> [Option<Date>; 2] {
    snapshot
        .rates()
        .map(|(from, to)| [from.rate_date(), to.rate_date()])
        .unwrap_or_default()
}

/// The latest day of the rates of a conversion, to name it.
fn rate_day(snapshot: &FxSnapshot) -> Option<Date> {
    rate_days(snapshot).into_iter().flatten().max()
}

fn on(day: Option<Date>) -> String {
    day.map_or_else(|| "no date".to_owned(), |day| day.to_string())
}

/// The holder each fixed amount of an account belongs to: the one with entries up to its date.
///
/// # Errors
///
/// `UserError` when there are several, because which part is whose cannot be guessed.
pub(super) fn holders_of_fixed(
    company: i64,
    company_name: &str,
    accounts: &BTreeMap<Holder, Vec<(Date, Decimal)>>,
    fixed: &BTreeMap<(i64, Option<i64>), Fixed>,
) -> Result<BTreeMap<Holder, Fixed>> {
    let mut found: BTreeMap<i64, (Holder, Fixed)> = BTreeMap::new();
    for (holder, entries) in accounts {
        let Some(amount) = fixed.get(&(company, Some(holder.0))) else {
            continue;
        };
        if entries.iter().any(|(date, _)| *date <= amount.last)
            && found.insert(holder.0, (*holder, *amount)).is_some()
        {
            return Err(several_partners(company_name, amount.last));
        }
    }
    Ok(found.into_values().collect())
}

pub(super) fn several_partners(company_name: &str, last: Date) -> Error {
    Error::user(format!(
        "{company_name}: a fixed group amount up to {last} covers entries with several trading \
         partners. Use one account per partner, so each has its own amount."
    ))
}

/// The rates of `date` with one between the currencies of `scope`: those of type `code`, or the
/// spot rates, reported in `warnings`, when `fallback` allows it.
///
/// # Errors
///
/// `UserError` naming the currency and day without a rate.
pub(super) async fn rates_on(
    tx: &mut Transaction,
    scope: &Scope<'_>,
    date: Date,
    (code, fallback): (&str, bool),
    warnings: &mut BTreeSet<String>,
) -> Result<RateBook> {
    let day = BTreeSet::from([date]);
    let mut typed = books(tx, scope, &day, code, fallback).await?;
    if snapshot(&typed, scope, date)?.is_some()
        && let Some(book) = typed.remove(&date)
    {
        return Ok(book);
    }
    if fallback {
        let mut spot = books(tx, scope, &day, erp_addon_base::SPOT_RATE_TYPE, false).await?;
        if let Some(found) = snapshot(&spot, scope, date)?
            && let Some(book) = spot.remove(&date)
        {
            warnings.insert(spot_warning(scope, date, code, &found));
            return Ok(book);
        }
    }
    Err(no_rate(
        tx,
        scope,
        scope.local,
        code,
        &format!("on or before {date}"),
    )
    .await?)
}

fn spot_warning(scope: &Scope<'_>, date: Date, code: &str, found: &FxSnapshot) -> String {
    format!(
        "{}, {date}: no {code} rate of {}, so the spot rate of {} was used.",
        scope.company_name,
        found.from_currency(),
        on(rate_day(found))
    )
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
    fixed: &BTreeMap<Holder, Fixed>,
    (code, fallback): (&str, bool),
    warnings: &mut BTreeSet<String>,
) -> Result<BTreeMap<Holder, Translated>> {
    let open: BTreeMap<Holder, (Decimal, Vec<(Date, Decimal)>)> = accounts
        .iter()
        .map(|(holder, entries)| (*holder, split(entries, fixed.get(holder).copied())))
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
    for (holder, (covered, entries)) in open {
        let mut buckets = Buckets::default();
        for (date, amount) in entries {
            if let Some(found) = snapshot(&typed, scope, date)? {
                buckets.add(format!("rate of {}", on(rate_day(&found))), found, amount)?;
            } else if let Some(found) = snapshot(&spot, scope, date)? {
                warnings.insert(spot_warning(scope, date, code, &found));
                let label = format!("spot rate of {}", on(rate_day(&found)));
                buckets.add(label, found, amount)?;
            } else {
                return Err(no_rate(
                    tx,
                    scope,
                    scope.local,
                    code,
                    &format!("on or before {date}"),
                )
                .await?);
            }
        }
        let fixed = fixed.get(&holder).map(|fixed| (covered, *fixed));
        out.insert(holder, buckets.translate(scope, fixed)?);
    }
    Ok(out)
}

/// Translates the results of earlier years, each at the rate of type `code` at the end of its own
/// fiscal year. The rate must be of that year; no other rate stands in for it. Every account
/// rounds on its own, as it did in the run of its year, so the opening equals that result.
/// Returns whether `fixed` covered anything.
///
/// # Errors
///
/// `UserError` naming the year without a rate.
pub(super) async fn earlier_results(
    tx: &mut Transaction,
    scope: &Scope<'_>,
    earlier: &BTreeMap<Holder, Vec<(Date, Decimal)>>,
    fixed: Option<Fixed>,
    code: &str,
    from: Date,
) -> Result<(Translated, bool)> {
    let mut covered = None;
    // by the last day of the year: its first day and the result of each account
    let mut years: BTreeMap<Date, (Date, Vec<Decimal>)> = BTreeMap::new();
    let year_end = if earlier.is_empty() {
        None
    } else {
        Some(year_end(tx, scope.company).await?)
    };
    for entries in earlier.values() {
        let (before, entries_after) = split(entries, fixed);
        if entries_after.len() < entries.len() {
            *covered.get_or_insert(Decimal::ZERO) += before;
        }
        let mut results: BTreeMap<Date, (Date, Decimal)> = BTreeMap::new();
        for (date, amount) in entries_after {
            let year_end =
                year_end.ok_or_else(|| Error::invariant("The fiscal calendar was not read."))?;
            let (first, last) = year_of(year_end, date)?;
            // a period that starts inside a year leaves the first part of it as earlier result
            let last = last.min(previous_day(from));
            results.entry(last).or_insert((first, Decimal::ZERO)).1 += amount;
        }
        for (last, (first, amount)) in results {
            if !amount.is_zero() {
                years
                    .entry(last)
                    .or_insert((first, Vec::new()))
                    .1
                    .push(amount);
            }
        }
    }
    let typed = books(tx, scope, &years.keys().copied().collect(), code, false).await?;
    let mut out = Buckets::default().translate(scope, covered.zip(fixed))?;
    for (last, (first, amounts)) in years {
        let when = format!("between {first} and {last}, for the result of that year");
        let Some(found) = snapshot(&typed, scope, last)? else {
            return Err(no_rate(tx, scope, scope.local, code, &when).await?);
        };
        for (day, currency) in rate_days(&found)
            .into_iter()
            .zip([scope.local, scope.group])
        {
            if day.is_some_and(|day| day < first) {
                return Err(no_rate(tx, scope, currency, code, &when).await?);
            }
        }
        let mut year = Part {
            label: format!("result up to {last}"),
            local: Decimal::ZERO,
            group: Decimal::ZERO,
        };
        for amount in amounts {
            let mut one = Buckets::default();
            one.add(String::new(), found, amount)?;
            let value = one.translate(scope, None)?;
            year.local += value.local;
            year.group += value.group;
        }
        out.local += year.local;
        out.group += year.group;
        out.parts.push(year);
    }
    Ok((out, covered.is_some()))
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

async fn no_rate(
    tx: &mut Transaction,
    scope: &Scope<'_>,
    currency: RecId,
    code: &str,
    when: &str,
) -> Result<Error> {
    let currency: String = tx
        .query(
            "SELECT name::text FROM res_currency WHERE id = $1",
            &[&currency.get()],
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
