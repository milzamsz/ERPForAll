// SPDX-License-Identifier: MIT OR Apache-2.0
//! Approved current-year values from native slips and verified migrated payroll history.
use super::{Row, id, money, month_end, text_of};
use erp_sdk::{
    Load,
    prelude::*,
    serde_json::{self, Value as Json},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    ops::RangeInclusive,
};

/// The inputs for pay without an Indonesian payslip: of the earlier months of the year, and of
/// the month itself. The calculation of ID_PPH21 keeps them under the same names.
pub(crate) const OUTSIDE: [[&str; 3]; 2] = [
    ["ID_YTD_GROSS", "ID_YTD_DEDUCTION", "ID_YTD_WITHHELD"],
    ["ID_MTD_GROSS", "ID_MTD_DEDUCTION", "ID_MTD_WITHHELD"],
];

#[derive(Default, Clone)]
pub(crate) struct Totals {
    pub gross: i64,
    pub deducted: i64,
    pub withheld: i64,
}
impl Totals {
    fn add(&mut self, [gross, deducted, withheld]: [i64; 3]) -> Result<()> {
        self.gross = self.gross.checked_add(gross).ok_or_else(overflow)?;
        self.deducted = self.deducted.checked_add(deducted).ok_or_else(overflow)?;
        self.withheld = self.withheld.checked_add(withheld).ok_or_else(overflow)?;
        Ok(())
    }
}
/// What a person was paid as one PPh 21 recipient type.
#[derive(Default, Clone)]
pub(crate) struct Paid {
    pub annual: Totals,
    pub monthly: Totals,
    /// The months with a regular payslip.
    months: BTreeSet<u32>,
}
impl Paid {
    /// Add gross, deductions and withheld tax of a payslip.
    pub(crate) fn add(&mut self, amounts: [i64; 3], this_month: bool) -> Result<()> {
        self.annual.add(amounts)?;
        if this_month {
            self.monthly.add(amounts)?;
        }
        Ok(())
    }
}
fn overflow() -> Error {
    Error::validation("Payroll year-to-date amount is too large.")
}
#[derive(Default, Clone)]
pub(crate) struct Prior {
    /// Each recipient type is taxed and filed on its own.
    by_recipient: BTreeMap<String, Paid>,
    /// An imported payslip waits for the review of its tax basis.
    pub unverified_year: bool,
    pub unverified_month: bool,
    /// The month and the payroll revision of each payslip without the Indonesian rules.
    foreign: Vec<(u32, i64)>,
    /// The months that an [`OUTSIDE`] input answers for, and the payroll revision it was given at.
    stated: Vec<(RangeInclusive<u32>, i64)>,
    /// The payslip that already paid the holiday allowance of this year, and its last day.
    pub allowance: Option<(String, Date)>,
}
impl Prior {
    pub(crate) fn paid(&self, recipient: &str) -> Paid {
        self.by_recipient
            .get(recipient)
            .cloned()
            .unwrap_or_default()
    }
    pub(crate) fn paid_mut(&mut self, recipient: &str) -> &mut Paid {
        self.by_recipient.entry(recipient.to_owned()).or_default()
    }
    /// Add the amounts that an officer gave under `OUTSIDE[index]` on a payslip of `month`.
    pub(crate) fn state(
        &mut self,
        recipient: &str,
        index: usize,
        amounts: [i64; 3],
        (month, this_month): (u32, bool),
        revision: i64,
    ) -> Result<()> {
        let earlier = index == 0;
        let months = if earlier {
            1..=month - 1
        } else {
            month..=month
        };
        self.stated.push((months, revision));
        self.paid_mut(recipient)
            .add(amounts, this_month && !earlier)
    }
    /// Pay of `month` without the Indonesian rules, and nobody gave its amounts since.
    pub(crate) fn unsettled(&self, month: u32) -> bool {
        self.foreign
            .iter()
            .any(|(paid, revision)| *paid == month && !self.answered(month, *revision))
    }
    fn answered(&self, month: u32, revision: i64) -> bool {
        self.stated
            .iter()
            .any(|(months, given)| months.contains(&month) && *given > revision)
    }
    /// The months before `month` whose pay is not known: every month of employment since `first`
    /// needs a regular payslip or the amounts from an officer.
    pub(crate) fn unknown_months(&self, recipient: &str, first: u32, month: u32) -> Vec<u32> {
        let paid = self.paid(recipient).months;
        (1..month)
            .filter(|m| {
                *m >= first && !paid.contains(m) && !self.answered(*m, -1) || self.unsettled(*m)
            })
            .collect()
    }
    /// The first month of this year as `recipient`, when service counts from `first`: the months
    /// before a change of the recipient type were filed under the other type.
    pub(crate) fn first_month(&self, recipient: &str, first: u32, month: u32) -> u32 {
        let own = self.paid(recipient).months;
        self.by_recipient
            .iter()
            .filter(|(other, _)| *other != recipient)
            .flat_map(|(_, paid)| &paid.months)
            .filter(|paid| **paid < month && !own.contains(*paid))
            .max()
            .map_or(first, |last| first.max(last + 1))
    }
}
/// Who already got a holiday allowance in the calendar year of `period`, from another batch.
pub(crate) async fn allowances(
    tx: &mut Transaction,
    env: &Env,
    company: i64,
    run: i64,
    period: Date,
    employees: &[i64],
) -> Result<BTreeMap<i64, Prior>> {
    let year = period.ymd().0;
    let mut slips = BTreeMap::new();
    for row in env
        .records("hr.payslip")?
        .search(
            tx,
            &Domain::and([
                Domain::condition("company_id", Operator::Eq, company)?,
                Domain::condition("employee_id", Operator::In, employees.to_vec())?,
                Domain::condition("state", Operator::Eq, "approved")?,
                Domain::condition("pay_kind", Operator::Eq, "thr")?,
                Domain::condition("run_id", Operator::Ne, run)?,
                Domain::condition("date_to", Operator::Ge, format!("{year}-01-01"))?,
                Domain::condition("date_to", Operator::Le, format!("{year}-12-31"))?,
            ]),
        )
        .await?
        .read_with(tx, &["id", "employee_id", "name", "date_to"], Load::Raw)
        .await?
    {
        slips.insert(id(row.get("id"))?, row);
    }
    let mut paid = BTreeMap::<i64, Prior>::new();
    for line in env
        .records("hr.payslip.line")?
        .search(
            tx,
            &Domain::and([
                Domain::condition(
                    "slip_id",
                    Operator::In,
                    slips.keys().copied().collect::<Vec<_>>(),
                )?,
                Domain::condition("code", Operator::Eq, "ID_THR")?,
            ]),
        )
        .await?
        .read_with(tx, &["slip_id", "amount"], Load::Raw)
        .await?
    {
        // An encrypted amount cannot be a search condition.
        if money(line.get("amount"))? != 0 {
            let slip = &slips[&id(line.get("slip_id"))?];
            paid.entry(id(slip.get("employee_id"))?)
                .or_default()
                .allowance = Some((
                text_of(slip.get("name"))?.to_owned(),
                record_date(slip.get("date_to"))?,
            ));
        }
    }
    Ok(paid)
}
/// What a localized rule kept in the calculation of an approved payslip line.
pub(crate) fn localized(line: &Row) -> Result<serde_json::Map<String, Json>> {
    let mut calculation = serde_json::from_str::<Json>(text_of(line.get("calculation"))?)
        .map_err(|_| Error::validation("Invalid approved statutory calculation."))?;
    match calculation.get_mut("localized").map(Json::take) {
        Some(Json::Object(kept)) => Ok(kept),
        _ => Err(Error::validation(
            "Missing frozen Indonesian statutory profile on the approved slip.",
        )),
    }
}

pub(crate) enum BasisAt<'a> {
    Compute(i64),
    Approved {
        run: i64,
        revisions: &'a BTreeMap<i64, i64>,
    },
}

async fn accepted_reviews(
    tx: &mut Transaction,
    env: &Env,
    slips: &[Row],
    at: &BasisAt<'_>,
) -> Result<BTreeMap<i64, Row>> {
    let model = "hr.payroll.history.tax.review";
    if tx.registry().model(model).is_none() {
        return Ok(BTreeMap::new());
    }
    let mut slots = BTreeMap::new();
    for slip in slips {
        if !matches!(slip.get("tax_totals_verified"), Some(Value::Bool(true))) {
            slots.insert(id(slip.get("id"))?, id(slip.get("employee_id"))?);
        }
    }
    if slots.is_empty() {
        return Ok(BTreeMap::new());
    }
    let mut result = BTreeMap::<i64, (i64, Row)>::new();
    for row in env
        .records(model)?
        .search(
            tx,
            &Domain::condition(
                "slip_id",
                Operator::In,
                slots.keys().copied().collect::<Vec<_>>(),
            )?,
        )
        .await?
        .read_with(
            tx,
            &[
                "slip_id",
                "payroll_revision",
                "taxable_gross",
                "pension_deduction",
                "religious_deduction",
                "tax_withheld",
            ],
            Load::Raw,
        )
        .await?
    {
        let slip = id(row.get("slip_id"))?;
        let rev = id(row.get("payroll_revision"))?;
        if let BasisAt::Approved { revisions, .. } = at {
            let limit = slots
                .get(&slip)
                .and_then(|employee| revisions.get(employee))
                .ok_or_else(|| Error::invariant("Missing approved employee revision."))?;
            if rev > *limit {
                continue;
            }
        }
        if result.get(&slip).is_none_or(|(latest, _)| rev > *latest) {
            result.insert(slip, (rev, row));
        }
    }
    Ok(result
        .into_iter()
        .map(|(slip, (_, row))| (slip, row))
        .collect())
}

pub(crate) async fn load(
    tx: &mut Transaction,
    env: &Env,
    company: i64,
    at: BasisAt<'_>,
    period: Date,
    employees: &[i64],
    annual: bool,
) -> Result<BTreeMap<i64, Prior>> {
    let (year, month, _) = period.ymd();
    let start = Date::from_ymd(year, if annual { 1 } else { month }, 1)
        .ok_or_else(|| Error::validation("Invalid payroll period."))?;
    let common = Domain::and([
        Domain::condition("company_id", Operator::Eq, company)?,
        Domain::condition("employee_id", Operator::In, employees.to_vec())?,
        Domain::condition("date_to", Operator::Ge, start.to_string())?,
        // Everything approved for the month counts, also a slip that ends after this batch.
        Domain::condition("date_to", Operator::Le, month_end(period)?.to_string())?,
    ]);
    let mut priors = BTreeMap::<i64, Prior>::new();
    let hist = "hr.payroll.history.slip";
    if tx.registry().model(hist).is_some() {
        let rows = env
            .records(hist)?
            .search(
                tx,
                &Domain::and([
                    common.clone(),
                    Domain::condition("state", Operator::In, vec!["done", "paid"])?,
                ]),
            )
            .await?
            .read_with(
                tx,
                &[
                    "id",
                    "employee_id",
                    "date_to",
                    "tax_totals_verified",
                    "taxable_gross",
                    "tax_withheld",
                    "pension_deduction",
                    "religious_deduction",
                ],
                Load::Raw,
            )
            .await?;
        let mut accepted = accepted_reviews(tx, env, &rows, &at).await?;
        for row in rows {
            let entry = priors.entry(id(row.get("employee_id"))?).or_default();
            let hist_date = record_date(row.get("date_to"))?;
            let same = month == hist_date.ymd().1;
            let row = if matches!(row.get("tax_totals_verified"), Some(Value::Bool(true))) {
                row
            } else if let Some(review) = accepted.remove(&id(row.get("id"))?) {
                review
            } else {
                entry.unverified_year = true;
                entry.unverified_month |= same;
                continue;
            };
            let gross = money(row.get("taxable_gross"))?;
            let deductions = money(row.get("pension_deduction"))?
                .checked_add(money(row.get("religious_deduction"))?)
                .ok_or_else(overflow)?;
            let withheld = money(row.get("tax_withheld"))?;
            // An imported payslip does not name its recipient type. It counts for the two types
            // whose tax depends on earlier pay.
            for recipient in ["employee", "monthly_temp"] {
                let paid = entry.paid_mut(recipient);
                paid.add([gross, deductions, withheld], same)?;
                paid.months.insert(hist_date.ymd().1);
            }
        }
    }
    let mut native_domain = vec![
        common,
        Domain::condition("state", Operator::Eq, "approved")?,
    ];
    if let BasisAt::Compute(run) = at {
        native_domain.push(Domain::condition("run_id", Operator::Ne, run)?);
    }
    let slips = env
        .records("hr.payslip")?
        .search(tx, &Domain::and(native_domain))
        .await?;
    let mut ownership = BTreeMap::new();
    for r in slips
        .read_with(
            tx,
            &[
                "id",
                "employee_id",
                "date_to",
                "run_id",
                "pay_kind",
                "prior_payroll_revision",
            ],
            Load::Raw,
        )
        .await?
    {
        if let BasisAt::Approved { run, revisions } = &at {
            let employee = id(r.get("employee_id"))?;
            let cutoff = revisions
                .get(&employee)
                .ok_or_else(|| Error::invariant("Missing approved employee revision."))?;
            if id(r.get("run_id"))? != *run && id(r.get("prior_payroll_revision"))? >= *cutoff {
                continue;
            }
        }
        ownership.insert(
            id(r.get("id"))?,
            (
                id(r.get("employee_id"))?,
                record_date(r.get("date_to"))?.ymd().1,
                text_of(r.get("pay_kind"))? == "regular",
                id(r.get("prior_payroll_revision"))?,
            ),
        );
    }
    let slip_ids: Vec<i64> = ownership.keys().copied().collect();
    let mut summarized = BTreeMap::<i64, BTreeMap<String, i64>>::new();
    let mut calculations = BTreeMap::new();
    // Only the tax line needs its calculation, the largest value of a line.
    for (codes, fields) in [
        (
            vec!["ID_TAX_GROSS", "ID_TAX_DEDUCTION"],
            &["slip_id", "code", "amount"][..],
        ),
        (
            vec!["ID_PPH21"],
            &["slip_id", "code", "amount", "calculation"][..],
        ),
    ] {
        for r in env
            .records("hr.payslip.line")?
            .search(
                tx,
                &Domain::and([
                    Domain::condition("slip_id", Operator::In, slip_ids.clone())?,
                    Domain::condition("code", Operator::In, codes)?,
                ]),
            )
            .await?
            .read_with(tx, fields, Load::Raw)
            .await?
        {
            let slip = id(r.get("slip_id"))?;
            // A tax line that another kind of rule computed has no recipient type: its payslip
            // counts as pay without the Indonesian rules.
            if r.contains_key("calculation")
                && let Ok(kept) = localized(&r)
                && let Some(recipient) = kept.get("recipient").and_then(Json::as_str)
            {
                calculations.insert(slip, (recipient.to_owned(), kept));
            }
            summarized
                .entry(slip)
                .or_default()
                .insert(text_of(r.get("code"))?.to_string(), money(r.get("amount"))?);
        }
    }
    for (slip, (employee, m, regular, revision)) in ownership {
        let p = priors.entry(employee).or_default();
        let Some((gross, deduction, tax, (recipient, kept))) =
            summarized.get(&slip).and_then(|s| {
                Some((
                    *s.get("ID_TAX_GROSS")?,
                    *s.get("ID_TAX_DEDUCTION")?,
                    *s.get("ID_PPH21")?,
                    calculations.get(&slip)?,
                ))
            })
        else {
            p.foreign.push((m, revision));
            continue;
        };
        let tax = tax.checked_neg().ok_or_else(overflow)?;
        let paid = p.paid_mut(recipient);
        paid.add([gross, deduction, tax], m == month)?;
        if regular {
            paid.months.insert(m);
        }
        for (index, codes) in OUTSIDE.iter().enumerate() {
            let given = codes.map(|code| kept.get(code).and_then(Json::as_i64));
            if let [Some(gross), Some(deducted), Some(withheld)] = given {
                let amounts = [gross, deducted, withheld];
                p.state(recipient, index, amounts, (m, m == month), revision)?;
            }
        }
    }
    Ok(priors)
}
pub(crate) fn record_date(v: Option<&Value>) -> Result<Date> {
    match v {
        Some(Value::Date(d)) => Ok(*d),
        Some(Value::Str(s)) => {
            Date::parse_odoo(s).ok_or_else(|| Error::validation("Invalid payroll date."))
        }
        _ => Err(Error::validation("Missing payroll date.")),
    }
}
