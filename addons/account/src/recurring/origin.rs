// SPDX-License-Identifier: MIT OR Apache-2.0
//! Deferral schedules made from invoice and bill lines. A line that carries a service period
//! keeps its income or expense account. When its document is posted in a company that opted in
//! (`res.company.deferral_from_lines`), the line gets a schedule that moves its amount to the
//! company's deferral account on the document's date and brings it back over the service period.
//! A credit note copies the service period of the line it corrects and follows that line's
//! schedule, also when the company has changed its policy since: its own schedule offsets the
//! original one period by period, and without an original one it has none.

use std::collections::BTreeMap;

use erp_addon_base::money::{CURRENCY_ROUNDING_MODE, RoundingTable};
use erp_sdk::prelude::*;
use erp_sdk::serde_json::Value as Json;

use super::db;
use crate::fiscal::calendar::FiscalYearEnd;
use crate::fiscal::settings::FiscalCalendar;
use crate::moves::post::strip_default_context;

/// The months a service period starts: 15 January to 14 January of the next year is twelve,
/// to 15 January thirteen.
fn months_started(from: Date, to: Date) -> i64 {
    let ((from_year, from_month, from_day), (to_year, to_month, to_day)) = (from.ymd(), to.ymd());
    (i64::from(to_year) - i64::from(from_year)) * 12 + i64::from(to_month) - i64::from(from_month)
        + i64::from(to_day >= from_day)
}

/// The fiscal year end of `company`'s root, read once per company.
async fn year_end_of(
    tx: &mut Transaction,
    known: &mut BTreeMap<i64, FiscalYearEnd>,
    company: i64,
) -> Result<FiscalYearEnd> {
    if let Some(found) = known.get(&company) {
        return Ok(*found);
    }
    let (root, _) = crate::fiscal::ensure::company_tree(tx, company).await?;
    let year_end = FiscalCalendar::read(tx, root).await?.year_end();
    known.insert(company, year_end);
    Ok(year_end)
}

/// An amount that a posted line put on its income or expense account, with the analytic values of
/// the item that carries it.
pub(super) struct Part {
    pub(super) amount: Decimal,
    pub(super) analytic_account: Option<i64>,
    pub(super) distribution: Option<Json>,
}

pub(super) fn sum(parts: &[Part]) -> Result<Decimal> {
    parts.iter().try_fold(Decimal::ZERO, |sum, part| {
        sum.checked_add(part.amount)
            .ok_or_else(|| Error::validation("A deferred amount exceeds the range of amounts."))
    })
}

/// SQL: the analytic values of the item `item`, however they were entered.
fn analytic_values(item: &str) -> String {
    format!(
        "COALESCE(NULLIF(NULLIF({item}.analytic_distribution, 'null'::jsonb), '{{}}'::jsonb), \
         CASE WHEN {item}.analytic_account_id IS NOT NULL \
              THEN jsonb_build_object({item}.analytic_account_id::text, 100) END)"
    )
}

/// The cost or income of the posted line `line`: its own amount first, then its share of each tax
/// that is booked on the same account, such as VAT that is not creditable. One tax item serves all
/// lines of the document with that tax and account (`invoice::sync`), so it is divided over them.
// shortcut: a tax that is calculated on another tax is divided by the untaxed amounts; calculate
// the lines again when a document has such a tax on lines whose other taxes differ.
async fn booked_parts(tx: &mut Transaction, line: i64) -> Result<Vec<Part>> {
    let rows = tx
        .query(
            &format!(
                "WITH shared AS ( \
                   SELECT t.id, p.id AS line, x.id AS tax, t.balance, t.analytic_account_id, \
                          t.analytic_distribution, cur.rounding AS unit, \
                          CASE WHEN x.amount_type = 'fixed' THEN p.quantity \
                               ELSE p.price_subtotal END AS weight, \
                          NOT COALESCE(x.analytic, false) \
                            OR {of_item} IS NOT DISTINCT FROM {of_line} AS same \
                   FROM account_move_line l \
                   JOIN account_move_line t ON t.move_id = l.move_id AND t.display_type = 'tax' \
                    AND t.account_id = l.account_id \
                   JOIN account_tax_repartition_line r ON r.id = t.tax_repartition_line_id \
                   JOIN account_tax x ON x.id = r.tax_id \
                   JOIN account_move_line p ON p.move_id = l.move_id \
                    AND p.display_type = 'product' \
                    AND (p.account_id = l.account_id OR r.account_id = l.account_id) \
                   JOIN account_move_line_account_tax_rel k ON k.account_move_line_id = p.id \
                    AND k.account_tax_id = x.id \
                   JOIN res_company co ON co.id = l.company_id \
                   JOIN res_currency cur ON cur.id = co.currency_id \
                   WHERE l.id = $1), \
                 matched AS ( \
                   SELECT shared.*, bool_or(same) OVER (PARTITION BY id) AS item_known, \
                          bool_or(same) OVER (PARTITION BY line, tax) AS line_known \
                   FROM shared), \
                 divided AS ( \
                   SELECT matched.*, SUM(weight) OVER (PARTITION BY id ORDER BY line) AS upto, \
                          SUM(weight) OVER (PARTITION BY id) AS whole \
                   FROM matched WHERE same OR NOT (item_known OR line_known)) \
                 SELECT CASE WHEN l.bill_commercial_only \
                             THEN (SELECT COALESCE(SUM(g.balance), 0) FROM account_move_line g \
                                   WHERE g.move_id = l.move_id AND g.bill_source_line_id = l.id) \
                             ELSE COALESCE(l.balance, 0) END, \
                        l.analytic_account_id::int8, l.analytic_distribution, 0::int8 AS item \
                 FROM account_move_line l WHERE l.id = $1 \
                 UNION ALL \
                 SELECT ROUND(balance * upto / whole / unit) * unit \
                          - ROUND(balance * (upto - weight) / whole / unit) * unit, \
                        analytic_account_id::int8, analytic_distribution, id::int8 \
                 FROM divided WHERE line = $1 AND whole <> 0 \
                 ORDER BY item",
                of_item = analytic_values("t"),
                of_line = analytic_values("p"),
            ),
            &[&line],
        )
        .await?;
    rows.iter()
        .map(|row| {
            Ok(Part {
                amount: row.try_get(0).map_err(db)?,
                analytic_account: row.try_get(1).map_err(db)?,
                distribution: row.try_get(2).map_err(db)?,
            })
        })
        .collect()
}

/// The parts of `line` that its schedule of `total` defers. Schedules made before the tax was part
/// of them, and those whose total was edited, have the analytic values of the line alone.
pub(super) async fn deferred_parts(
    tx: &mut Transaction,
    line: i64,
    total: Decimal,
) -> Result<Vec<Part>> {
    let mut parts = booked_parts(tx, line).await?;
    if sum(&parts)?.abs() != total {
        parts.truncate(1);
    }
    Ok(parts)
}

/// Makes the deferral schedules of the product lines of the just posted invoices and bills
/// `move_ids` that carry a service period, in companies that opted in, and starts them unless
/// the company starts its deferrals by hand. For a line that credits another one, the schedule of
/// that line decides instead of the policy: without one the whole amount was recognized with its
/// document, so the credit is too. Else the credit takes its accounts, journal and method, and
/// starts if it has started. It takes its terms too, unless the credit note was given a service
/// period of its own. A line whose service ends within the fiscal period of its document defers
/// nothing and gets no schedule.
///
/// # Errors
///
/// `Validation` for half a service period or one that ends before it starts; `User` for a line
/// that is not on an income or expense account or has split bill dimensions, and for a company
/// without its deferral account or automatic entry journal; whatever creating or starting the
/// schedule refuses.
pub(crate) async fn generate_for_moves(
    tx: &mut Transaction,
    env: &Env,
    move_ids: &[i64],
) -> Result<()> {
    if move_ids.is_empty() {
        return Ok(());
    }
    let rows = tx
        .query(
            "SELECT l.id::int8, m.id::int8, m.move_type::text, m.date, COALESCE(m.name, '')::text, \
                    COALESCE(l.name, '')::text, l.account_id::int8, \
                    COALESCE(a.internal_group, '')::text, l.partner_id::int8, \
                    l.service_start_date, l.service_end_date, \
                    l.bill_dimension_allocation IS NOT NULL \
                      AND l.bill_dimension_allocation <> 'null'::jsonb, \
                    co.id::int8, co.name::text, \
                    CASE WHEN o.id IS NULL \
                         THEN COALESCE(co.deferral_start, 'automatic') = 'automatic' \
                         ELSE o.state <> 'draft' END, \
                    COALESCE(o.allocation_method, co.deferral_method, 'daily')::text, \
                    co.revenue_accrual_account_id::int8, co.expense_accrual_account_id::int8, \
                    COALESCE(o.journal_id, co.automatic_entry_default_journal_id)::int8, \
                    source.id::int8, o.total_amount, \
                    CASE WHEN o.debit_account_id = source.account_id THEN o.credit_account_id \
                         ELSE o.debit_account_id END::int8, \
                    (SELECT MAX(p.date) FROM account_recurring_period p WHERE p.entry_id = o.id), \
                    terms.start_date, terms.end_date, terms.total_periods, terms.period_months, \
                    co.currency_id::int8 \
             FROM account_move_line l \
             JOIN account_move m ON m.id = l.move_id \
             JOIN res_company co ON co.id = m.company_id \
             LEFT JOIN account_account a ON a.id = l.account_id \
             LEFT JOIN account_recurring_entry o \
               ON o.origin_line_id = l.analytic_reversal_line_id \
             LEFT JOIN account_move_line source ON source.id = o.origin_line_id \
             LEFT JOIN account_recurring_entry terms ON terms.id = o.id \
              AND source.service_start_date = l.service_start_date \
              AND source.service_end_date = l.service_end_date \
             WHERE l.move_id = ANY($1::int8[]) AND l.display_type = 'product' \
               AND (l.service_start_date IS NOT NULL OR l.service_end_date IS NOT NULL) \
               AND CASE WHEN l.analytic_reversal_line_id IS NULL THEN co.deferral_from_lines \
                        ELSE o.id IS NOT NULL END \
             ORDER BY l.id",
            &[&move_ids],
        )
        .await?;
    let mut year_ends = BTreeMap::new();
    for row in &rows {
        let line: i64 = row.try_get(0).map_err(db)?;
        let document: i64 = row.try_get(1).map_err(db)?;
        let move_type: String = row.try_get(2).map_err(db)?;
        if !crate::invoice::is_invoice(&move_type) {
            continue;
        }
        let document_date: Date = row.try_get(3).map_err(db)?;
        let document_name: String = row.try_get(4).map_err(db)?;
        let label: String = row.try_get(5).map_err(db)?;
        let named = format!("Line {label:?} of {document_name}");
        let (Some(from), Some(to)) = (
            row.try_get::<_, Option<Date>>(9).map_err(db)?,
            row.try_get::<_, Option<Date>>(10).map_err(db)?,
        ) else {
            return Err(Error::validation(format!(
                "{named}: a service period needs both its start and its end date."
            )));
        };
        if to < from {
            return Err(Error::validation(format!(
                "{named}: the service period ends ({to}) before it starts ({from})."
            )));
        }
        if row.try_get(11).map_err(db)? {
            return Err(Error::user(format!(
                "{named}: a service period on a line with split bill dimensions is not \
                 supported. Clear one of the two."
            )));
        }
        let account = row.try_get::<_, Option<i64>>(6).map_err(db)?;
        let group: String = row.try_get(7).map_err(db)?;
        let Some(account) = account.filter(|_| matches!(group.as_str(), "income" | "expense"))
        else {
            return Err(Error::user(format!(
                "{named}: a service period needs an income or expense account. Clear the \
                 service period or change the account."
            )));
        };
        let company: i64 = row.try_get(12).map_err(db)?;
        let year_end = year_end_of(tx, &mut year_ends, company).await?;
        // a schedule that was stopped has recognized everything before the service ends
        let last: Option<Date> = row.try_get(22).map_err(db)?;
        if last.unwrap_or(to) <= year_end.period_of(document_date)?.date_to {
            continue;
        }
        let terms: Option<Date> = row.try_get(23).map_err(db)?;
        let mut parts = booked_parts(tx, line).await?;
        // the total of the original schedule, when it was edited, and what its line booked
        let mut edited = None;
        if let (Some(source), Some(total)) = (
            row.try_get::<_, Option<i64>>(19).map_err(db)?,
            row.try_get::<_, Option<Decimal>>(20).map_err(db)?,
        ) {
            let original = deferred_parts(tx, source, total).await?;
            if original.len() == 1 {
                parts.truncate(1);
            }
            let booked = sum(&original)?.abs();
            edited = (terms.is_some() && !booked.is_zero() && booked != total)
                .then_some((total, booked));
        }
        let balance = sum(&parts)?;
        let mut amount = balance.abs();
        if let Some((total, booked)) = edited {
            let currency = RecId::from_real(row.try_get(27).map_err(db)?)
                .ok_or_else(|| Error::invariant("Invalid company currency id."))?;
            let share = amount
                .checked_mul(total)
                .and_then(|product| product.checked_div(booked))
                .ok_or_else(|| {
                    Error::validation("A deferred amount exceeds the range of amounts.")
                })?;
            let rounding = RoundingTable::load(env, tx, &[currency]).await?;
            amount = rounding
                .get(currency)?
                .increment()
                .quantize(share, CURRENCY_ROUNDING_MODE)?;
        }
        if amount.is_zero() {
            continue;
        }

        let company_name: String = row.try_get(13).map_err(db)?;
        let unset = |what: &str| {
            Error::user(format!(
                "Company {company_name:?} has no {what}. Set it in the company's accounting \
                 settings before posting a line with a service period."
            ))
        };
        let sale = crate::invoice::is_sale(&move_type);
        let deferral_account: i64 =
            if let Some(account) = row.try_get::<_, Option<i64>>(21).map_err(db)? {
                account
            } else if sale {
                row.try_get::<_, Option<i64>>(16)
                    .map_err(db)?
                    .ok_or_else(|| unset("deferred revenue account"))?
            } else {
                row.try_get::<_, Option<i64>>(17)
                    .map_err(db)?
                    .ok_or_else(|| unset("deferred expense account"))?
            };
        let journal: i64 = row
            .try_get::<_, Option<i64>>(18)
            .map_err(db)?
            .ok_or_else(|| unset("automatic entry journal"))?;
        // the periods repeat the line's own side: a debit comes back as debits
        let (debit, credit) = if balance > Decimal::ZERO {
            (account, deferral_account)
        } else {
            (deferral_account, account)
        };
        let method: String = row.try_get(15).map_err(db)?;
        let kind = if sale {
            "deferred_revenue"
        } else {
            "deferred_expense"
        };
        let name = if label.is_empty() {
            document_name
        } else {
            format!("{document_name}: {label}")
        };
        let mut vals = RawVals::new()
            .set_cell("name", Cell::Str(name.into()))
            .set_cell("entry_kind", Cell::Str(kind.into()))
            .set_cell("company_id", Cell::Id(company))
            .set_cell("journal_id", Cell::Id(journal))
            .set_cell("debit_account_id", Cell::Id(debit))
            .set_cell("credit_account_id", Cell::Id(credit))
            .set_cell("start_date", Cell::Date(terms.unwrap_or(from)))
            .set_cell("total_amount", Cell::Decimal(amount));
        if terms.is_some() {
            let end: Option<Date> = row.try_get(24).map_err(db)?;
            vals = vals
                .set_cell("end_date", end.map_or(Cell::Null, Cell::Date))
                .set_cell("total_periods", Cell::Int(row.try_get(25).map_err(db)?))
                .set_cell("period_months", Cell::Int(row.try_get(26).map_err(db)?));
        } else {
            vals = vals.set_cell("end_date", Cell::Date(to));
            if method == "equal" {
                let months = i32::try_from(months_started(from, to)).map_err(|_| {
                    Error::validation(format!("{named}: the service period is too long."))
                })?;
                vals = vals.set_cell("total_periods", Cell::Int(months));
            }
        }
        vals = vals.set_cell("allocation_method", Cell::Str(method.into()));
        if let Some(partner) = row.try_get::<_, Option<i64>>(8).map_err(db)? {
            vals = vals.set_cell("partner_id", Cell::Id(partner));
        }
        let schedule = strip_default_context(env)
            .with_company(company)?
            .records("account.recurring.entry")?
            .create(tx, vec![vals])
            .await?;
        tx.flush().await?;
        // the schedule refuses these fields from a caller; they are written here, once
        tx.execute(
            "UPDATE account_recurring_entry SET origin_line_id = $2, origin_move_id = $3 \
             WHERE id = $1",
            &[&schedule.ids()[0], &line, &document],
        )
        .await?;
        tx.invalidate_records(&schedule, Some(&["origin_line_id", "origin_move_id"]))
            .await?;
        if row.try_get(14).map_err(db)? {
            let (): () = schedule.call(tx, "action_start", ()).await?;
        }
    }
    Ok(())
}

/// Removes the draft schedules of documents that return to draft: nothing was moved for them,
/// and posting the document again makes them anew. A schedule that has started keeps its
/// document posted (`moves::post::consequences`).
pub(crate) async fn remove_drafts_for_moves(
    tx: &mut Transaction,
    env: &Env,
    move_ids: &[i64],
) -> Result<()> {
    let ids = tx
        .query(
            "SELECT id::int8 FROM account_recurring_entry \
             WHERE origin_move_id = ANY($1::int8[]) AND state = 'draft' ORDER BY id",
            &[&move_ids],
        )
        .await?
        .iter()
        .map(|row| row.try_get::<_, i64>(0).map_err(db))
        .collect::<Result<Vec<_>>>()?;
    if ids.is_empty() {
        return Ok(());
    }
    env.records("account.recurring.entry")?
        .browse(ids)?
        .unlink(tx)
        .await
}

#[cfg(test)]
mod tests {
    use super::months_started;
    use erp_sdk::prelude::Date;

    #[test]
    fn a_service_period_counts_the_months_it_starts() {
        let d = |y, m, day| Date::from_ymd(y, m, day).unwrap();
        assert_eq!(months_started(d(2024, 1, 15), d(2025, 1, 14)), 12);
        assert_eq!(months_started(d(2024, 1, 15), d(2025, 1, 15)), 13);
        assert_eq!(months_started(d(2024, 1, 1), d(2024, 12, 31)), 12);
        assert_eq!(months_started(d(2024, 1, 31), d(2024, 2, 29)), 1);
        assert_eq!(months_started(d(2024, 2, 29), d(2024, 2, 29)), 1);
    }
}
