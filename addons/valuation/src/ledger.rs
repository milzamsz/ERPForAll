// SPDX-License-Identifier: MIT OR Apache-2.0
//! Link completed, owned stock events to dated accounting entries in the stock transaction.
use crate::{costing, profile::PostingProfile};
use erp_sdk::{Command, prelude::*};
use std::collections::BTreeMap;

mod analysis;
mod models;
mod movements;
pub(crate) mod sales;
mod store;
pub(crate) use store::{changed_account, changed_method};

pub(crate) use movements::complete;

fn decode(error: impl std::error::Error + Send + Sync + 'static) -> Error {
    Error::db("Unreadable inventory posting data.").with_source(error)
}
fn arithmetic() -> Error {
    Error::validation("Inventory costing exceeds decimal precision.")
}

pub(crate) async fn lock_product(tx: &mut Transaction, company: i64, product: i64) -> Result<()> {
    tx.query(
        "SELECT pg_advisory_xact_lock(hashtextextended('valuation/stock/'||$1::bigint::text||'/'||$2::bigint::text,0))",
        &[&company, &product],
    ).await?;
    Ok(())
}

/// Aggregate debits and credits before calling Accounting so neutral transfers have no voucher.
fn balances_by_account(entries: &[(i64, Decimal)]) -> Result<BTreeMap<i64, Decimal>> {
    let mut amounts = BTreeMap::<i64, Decimal>::new();
    for &(id, amount) in entries {
        if id <= 0 {
            return Err(Error::validation(
                "Select a valid inventory posting account.",
            ));
        }
        let entry = amounts.entry(id).or_default();
        *entry = entry.checked_add(amount).ok_or_else(arithmetic)?;
    }
    let total = amounts.values().try_fold(Decimal::ZERO, |a, v| {
        a.checked_add(*v).ok_or_else(arithmetic)
    })?;
    if !total.is_zero() {
        return Err(Error::invariant(
            "The proposed inventory journal entry is not balanced.",
        ));
    }
    amounts.retain(|_, v| !v.is_zero());
    Ok(amounts)
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn post_entry_with_dimension(
    env: &Env,
    tx: &mut Transaction,
    company: i64,
    journal: i64,
    date: Date,
    label: &str,
    balances: &[(i64, Decimal)],
    center: Option<i64>,
) -> Result<Option<i64>> {
    post_dimensional_entry(
        env,
        tx,
        company,
        journal,
        date,
        label,
        balances,
        center,
        &[],
    )
    .await
}

type RestatedExpense = (i64, Option<i64>, Decimal);

#[allow(clippy::too_many_arguments)]
async fn post_dimensional_entry(
    env: &Env,
    tx: &mut Transaction,
    company: i64,
    journal: i64,
    date: Date,
    label: &str,
    balances: &[(i64, Decimal)],
    center: Option<i64>,
    restated: &[RestatedExpense],
) -> Result<Option<i64>> {
    let mut expenses = std::collections::BTreeSet::<i64>::new();
    if center.is_some() || restated.iter().any(|(_, cc, _)| cc.is_some()) {
        erp_addon_account::require_feature(tx, erp_addon_account::COST_CENTER_GROUP).await?;
        let ids: Vec<_> = balances
            .iter()
            .map(|(a, _)| *a)
            .chain(restated.iter().map(|(a, _, _)| *a))
            .collect();
        for row in tx
            .query(
                "SELECT id FROM account_account WHERE id=ANY($1) AND internal_group='expense'",
                &[&ids],
            )
            .await?
        {
            expenses.insert(row.try_get(0).map_err(decode)?);
        }
    }
    let amounts = dimensioned_balances(balances, &expenses, center, restated)?;
    if amounts.is_empty() {
        return Ok(None);
    }
    // All input comes from a published profile or an authorized Accounting adjustment.
    // Do not propagate UI context into the automatic journal writer.
    let svc = env
        .with_company(company)?
        .with_context_replaced(erp_sdk::Context::new().with_company_id(company))
        .sudo(true);
    let currency = svc
        .records("res.company")?
        .browse([company])?
        .cell(tx, "currency_id")
        .await?;
    let lines = amounts
        .into_iter()
        .map(|((acc, cost_center), value)| {
            let mut line = RawVals::new()
                .set_cell("account_id", Cell::Id(acc))
                .set_cell("name", Cell::Str(label.into()))
                .set_cell("balance", Cell::Decimal(value))
                .set_cell("amount_currency", Cell::Decimal(value))
                .set_cell("currency_id", currency.clone());
            if let Some(id) = cost_center {
                line = line.set_cell("analytic_account_id", Cell::Id(id));
            }
            Command::create(line)
        })
        .collect::<Vec<_>>();
    let vals = RawVals::new()
        .set_cell("company_id", Cell::Id(company))
        .set_cell("journal_id", Cell::Id(journal))
        .set_cell("date", Cell::Date(date))
        .set_cell("currency_id", currency)
        .set_cell("move_type", Cell::Str("entry".into()))
        .set_cell("ref", Cell::Str(label.into()))
        .set_commands("line_ids", lines);
    let entry = svc.records("account.move")?.create(tx, vec![vals]).await?;
    entry.call::<(), ()>(tx, "_post_required", ()).await?;
    let id = entry.int()?;
    tx.flush().await?;
    if tx.query("SELECT id FROM account_move WHERE id=$1 AND company_id=$2 AND journal_id=$3 AND date=$4 AND state='posted'", &[&id,&company,&journal,&date]).await?.is_empty(){
        return Err(Error::validation("Inventory and its journal require the same open accounting date. Choose an open period for the source document."));
    }
    Ok(Some(id))
}

/// Substitute the expense attribution of the original issues being restated. A close may
/// restate two departments against one GL account, including when their net change is zero.
fn dimensioned_balances(
    balances: &[(i64, Decimal)],
    expenses: &std::collections::BTreeSet<i64>,
    center: Option<i64>,
    restated: &[RestatedExpense],
) -> Result<BTreeMap<(i64, Option<i64>), Decimal>> {
    let mut grouped = BTreeMap::new();
    for (acc, amount) in balances_by_account(balances)? {
        grouped.insert((acc, center.filter(|_| expenses.contains(&acc))), amount);
    }
    for &(acc, old, amount) in restated {
        if !expenses.contains(&acc) || old == center {
            continue;
        }
        for (cc, change) in [(center, -amount), (old, amount)] {
            let v = grouped.entry((acc, cc)).or_insert(Decimal::ZERO);
            *v = v.checked_add(change).ok_or_else(arithmetic)?;
        }
    }
    grouped.retain(|_, v| !v.is_zero());
    Ok(grouped)
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn post_adjustment(
    env: &Env,
    tx: &mut Transaction,
    adjustment: i64,
    company: i64,
    product: i64,
    site: Option<i64>,
    date: Date,
    event: &str,
    qty: Decimal,
    value: Decimal,
    profile: &PostingProfile,
    balances: &[(i64, Decimal)],
) -> Result<Option<i64>> {
    let method = costing::Method::parse(&profile.method)?;
    let unit = store::Unit::new(company, product, site, profile)?;
    lock_product(tx, company, product).await?;
    if let Some(row) = tx
        .query(
            "SELECT account_move_id FROM stock_cost_distribution WHERE adjustment_id=$1",
            &[&adjustment],
        )
        .await?
        .first()
    {
        return row.try_get(0).map_err(decode);
    }
    let opening = matches!(event, "opening" | "opening_import");
    if !matches!(
        event,
        "opening"
            | "opening_import"
            | "standard_revaluation"
            | "period_close"
            | "period_reopen"
            | "landed_cost"
            | "conversion_cost"
            | "production_settlement"
            | "downstream_cost"
    ) || (opening && qty <= Decimal::ZERO)
        || (!opening && !qty.is_zero())
    {
        return Err(Error::validation(
            "Invalid cost adjustment quantity or event.",
        ));
    }
    let earlier = opening || matches!(event, "period_close" | "period_reopen");
    let snapshot = unit
        .balance(tx, (!earlier).then_some(date), &profile.method)
        .await?;
    let amount = balances_by_account(balances)?;
    if (event == "opening_import" && !balances.is_empty())
        || (event != "opening_import"
            && amount.get(&profile.asset_id).copied().unwrap_or_default() != value)
    {
        return Err(Error::validation(
            "The adjustment must debit or credit the inventory control account by its signed change.",
        ));
    }
    let (currency, _) = store::currency(tx, company).await?;
    let label = format!("Inventory · {event} · adjustment #{adjustment}");
    let voucher = if profile.management || event == "opening_import" {
        None
    } else {
        let mut original = Vec::new();
        for row in tx.query("SELECT s.account_id,d.analytic_account_id,SUM(s.amount) FROM stock_cost_issue_restatement s JOIN stock_cost_distribution d ON d.id=s.distribution_id AND d.company_id=s.company_id WHERE s.adjustment_id=$1 AND s.company_id=$2 GROUP BY s.account_id,d.analytic_account_id",&[&adjustment,&company]).await? {
            original.push((row.try_get(0).map_err(decode)?,row.try_get(1).map_err(decode)?,row.try_get(2).map_err(decode)?));
        }
        post_dimensional_entry(
            env,
            tx,
            company,
            profile.journal_id,
            date,
            &label,
            balances,
            profile.analytic_account_id,
            &original,
        )
        .await?
    };
    let lot = if opening && method == costing::Method::Specific {
        let rows = tx
            .query(
                "SELECT lot_id FROM stock_cost_adjustment WHERE id=$1",
                &[&adjustment],
            )
            .await?;
        Some(
            rows.first()
                .ok_or_else(|| Error::missing("Missing opening document."))?
                .try_get::<_, Option<i64>>(0)
                .map_err(decode)?
                .ok_or_else(|| {
                    Error::validation("Identify the lot or serial for the opening cost layer.")
                })?,
        )
    } else {
        None
    };
    let record = store::Source {
        line: None,
        serial: None,
        movement: None,
        adjustment: Some(adjustment),
        lot,
        site,
        purchase_line: None,
    };
    let mut offsets = amount
        .keys()
        .filter(|&&acc| acc != profile.asset_id)
        .copied();
    let offset = offsets.next().filter(|_| offsets.next().is_none());
    let posting = store::Posting {
        unit,
        source: record,
        date,
        event,
        method: &profile.method,
        quantity: qty,
        value,
        source_value: value,
        currency,
        foreign: None,
        journal: profile.journal_id,
        asset: profile.asset_id,
        analytic: profile.analytic_account_id,
        counterpart: offset,
        grni: profile.grni_id,
        voucher,
    };
    let id = posting.append(tx, snapshot).await?;
    if !profile.management && !opening {
        sales::restate(env, tx, adjustment, company, date).await?;
    }
    if qty > Decimal::ZERO && store::layered(method) {
        posting.open_layer(tx, id).await?;
    }
    Ok(voucher)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn price_adjustment_retains_original_departments_even_with_zero_gl_net() -> Result<()> {
        let amount = Decimal::from(15);
        let ids = std::collections::BTreeSet::from([7]);
        let split = dimensioned_balances(
            &[(7, amount), (7, -amount)],
            &ids,
            Some(3),
            &[(7, Some(1), amount), (7, Some(2), -amount)],
        )?;
        assert_eq!(
            split,
            BTreeMap::from([((7, Some(1)), amount), ((7, Some(2)), -amount)])
        );
        Ok(())
    }

    #[test]
    fn posting_conserves_value_and_collapses_shared_accounts() -> Result<()> {
        let amount = Decimal::from(100);
        assert!(balances_by_account(&[(1, amount), (1, -amount)])?.is_empty());
        assert!(balances_by_account(&[(1, amount), (2, -Decimal::ONE)]).is_err());
        assert_eq!(balances_by_account(&[(1, amount), (2, -amount)])?.len(), 2);
        Ok(())
    }
}
