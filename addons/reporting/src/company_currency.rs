// SPDX-License-Identifier: MIT OR Apache-2.0
//! Amounts of order lines in the company currency, so that a report can add the lines of orders in
//! several currencies.

use std::collections::{BTreeMap, BTreeSet};

use erp_addon_base::money::{CURRENCY_ROUNDING_MODE, RoundingTable};
use erp_sdk::money::ExactRatio;
use erp_sdk::prelude::*;

/// Per line of `lines`, its amount `field` in the company currency at the rate stored on its order
/// (`order_id.currency_rate`, order currency for one unit of company currency). Each line is
/// rounded, so an order of several foreign lines can differ from its own converted total by a
/// rounding step per line. A line whose order has no rate yet gives zero: a saved order always has
/// one, and the reports by order refuse one without it.
///
/// # Errors
/// Order or currency read failures and amounts out of range.
pub async fn company_amounts(
    tx: &mut Transaction,
    lines: &Records,
    field: &str,
) -> Result<Vec<Decimal>> {
    let env = lines.env().clone();
    let id = |cell: &Cell| match cell {
        Cell::Id(id) => Some(*id),
        _ => None,
    };
    let decimal = |cell: &Cell| match cell {
        Cell::Decimal(amount) => *amount,
        _ => Decimal::ZERO,
    };
    let amounts = lines.cells(tx, field).await?;
    let currencies = lines.cells(tx, "currency_id").await?;
    let homes = lines.cells(tx, "company_currency_id").await?;
    if currencies == homes {
        return Ok(amounts.iter().map(decimal).collect());
    }
    let owners = lines.cells(tx, "order_id").await?;
    let orders = lines.related(tx, "order_id").await?;
    let rates = orders.cells(tx, "currency_rate").await?;
    let rates: BTreeMap<i64, Decimal> = orders
        .rec_ids()
        .iter()
        .map(|order| order.get())
        .zip(rates.iter().map(decimal))
        .collect();
    let used: BTreeSet<RecId> = homes
        .iter()
        .filter_map(id)
        .filter_map(RecId::from_real)
        .collect();
    let used: Vec<RecId> = used.into_iter().collect();
    let rounding = if used.is_empty() {
        RoundingTable::default()
    } else {
        RoundingTable::load(&env, tx, &used).await?
    };
    amounts
        .iter()
        .zip(currencies.iter().zip(&homes))
        .zip(&owners)
        .map(|((amount, (currency, home)), order)| {
            let amount = decimal(amount);
            if currency == home {
                return Ok(amount);
            }
            let rate = id(order).and_then(|order| rates.get(&order)).copied();
            match (id(home).and_then(RecId::from_real), rate) {
                (Some(home), Some(rate)) if rate > Decimal::ZERO => {
                    Ok(ExactRatio::quotient(amount, rate)?
                        .quantize(rounding.get(home)?.increment(), CURRENCY_ROUNDING_MODE)?)
                }
                _ => Ok(Decimal::ZERO),
            }
        })
        .collect()
}
