// SPDX-License-Identifier: MIT OR Apache-2.0
//! Earned untaxed sales less actual net posted invoices for the orders in a dashboard drill-down.

use std::collections::{BTreeMap, BTreeSet};

use erp_addon_account::tax::compute::{self, BaseLine};
use erp_addon_base::money::RoundingTable;
use erp_sdk::prelude::*;
use erp_sdk::serde_json::{Value as Json, json};

use crate::{amounts, bundle};

pub(super) async fn remaining_by_order(
    tx: &mut Transaction,
    env: &Env,
    orders: &[i64],
) -> Result<BTreeMap<i64, Decimal>> {
    let mut totals = BTreeMap::<i64, Decimal>::new();
    if orders.is_empty() {
        return Ok(totals);
    }
    let lines = env
        .records("sale.order.line")?
        .search(
            tx,
            &Domain::from_json(&json!([
                ["order_id", "in", orders],
                ["display_type", "=", false]
            ]))?,
        )
        .await?;
    if lines.is_empty() {
        return Ok(totals);
    }
    // An installment can have a different price or discount from its order, even when it
    // exhausts the ordered quantity. Include every commercial line of a qualifying document.
    let billed: BTreeMap<RecId, Decimal> = lines
        .call(tx, "_prepare_untaxed_amount_invoiced", ())
        .await?;
    let policies: BTreeMap<_, _> = lines
        .ids()
        .into_iter()
        .zip(lines.cells(tx, "invoice_policy").await?)
        .collect();
    let rows = tx.query(
        "SELECT l.id::int8, l.order_id::int8, o.currency_id::int8,
                l.price_unit, l.discount, l.product_uom_qty, l.qty_delivered, l.price_subtotal,
                l.bundle_snapshot, ARRAY(SELECT r.account_tax_id::int8 FROM account_tax_sale_order_line_rel r
                                         WHERE r.sale_order_line_id=l.id),
                COALESCE(l.qty_invoiced+l.qty_to_invoice,l.product_uom_qty)
           FROM sale_order_line l JOIN sale_order o ON o.id=l.order_id WHERE l.id=ANY($1)",
        &[&lines.ids()],
    ).await?;
    let mut pending = Vec::new();
    for row in rows {
        let line_id: i64 = row.try_get(0).map_err(decode)?;
        let id =
            RecId::from_real(line_id).ok_or_else(|| Error::invariant("Missing sales line."))?;
        let order: i64 = row.try_get(1).map_err(decode)?;
        let amount = totals.entry(order).or_default();
        *amount -= billed.get(&id).copied().unwrap_or_default();
        let currency = RecId::from_real(row.try_get(2).map_err(decode)?)
            .ok_or_else(|| Error::invariant("Missing order currency."))?;
        let policy = policies.get(&line_id).and_then(|cell| match cell {
            Cell::Str(policy) => Some(policy.as_ref()),
            _ => None,
        });
        let policy = policy
            .ok_or_else(|| Error::validation("Choose an invoicing policy for the sales line."))?;
        let price: Decimal = row.try_get(3).map_err(decode)?;
        let discount: Option<Decimal> = row.try_get(4).map_err(decode)?;
        let discount = discount.unwrap_or_default();
        let ordered: Decimal = row.try_get(5).map_err(decode)?;
        let quantity: Decimal = match policy {
            // The stored billing base excludes returned and credited ordered units.
            "order" => row.try_get(10).map_err(decode)?,
            "delivery" => row.try_get(6).map_err(decode)?,
            _ => {
                return Err(Error::validation(
                    "Choose an invoicing policy for the sales line.",
                ));
            }
        };
        let snapshot: Option<Json> = row.try_get(8).map_err(decode)?;
        if let Some(snapshot) = snapshot.filter(|s| !s.is_null())
            && let Some(snap) = bundle::snapshot(&Cell::Json(Arc::new(snapshot)))?
            && snap.mode == "pick"
        {
            let units = bundle::unit_prices(&snap, price, discount, ordered, snap.rounding)?;
            let quantities =
                bundle::earned_quantities(tx, &lines.browse([line_id])?, policy, ordered, &snap)
                    .await?;
            for ((part, unit), qty) in snap.parts.into_iter().zip(units).zip(quantities) {
                pending.push((order, currency, qty, unit, Decimal::ZERO, part.taxes));
            }
        } else if quantity == ordered {
            // Reuse the exact order subtotal, including the order's price-included tax treatment.
            let stored: Option<Decimal> = row.try_get(7).map_err(decode)?;
            if let Some(net) = stored {
                *amount += net;
            } else if !quantity.is_zero() && !price.is_zero() && discount != Decimal::from(100) {
                return Err(Error::invariant(format!(
                    "Missing untaxed subtotal for sales line {line_id}."
                )));
            }
        } else if !quantity.is_zero() {
            let taxes: Vec<i64> = row.try_get(9).map_err(decode)?;
            pending.push((order, currency, quantity, price, discount, taxes));
        }
    }
    if !pending.is_empty() {
        let tax_ids = pending
            .iter()
            .flat_map(|(_, _, _, _, _, ids)| ids.iter().copied())
            .collect();
        let currencies: BTreeSet<_> = pending.iter().map(|(_, cur, ..)| *cur).collect();
        let defs = amounts::load_taxes(tx, env, &tax_ids).await?;
        let rounding =
            RoundingTable::load(env, tx, &currencies.into_iter().collect::<Vec<_>>()).await?;
        for (order, currency, quantity, price_unit, discount, ids) in pending {
            let taxes = ids
                .into_iter()
                .map(|id| {
                    defs.get(&id)
                        .cloned()
                        .ok_or_else(|| Error::invariant(format!("Missing sales tax {id}.")))
                })
                .collect::<Result<Vec<_>>>()?;
            let result = compute::compute(&BaseLine {
                quantity,
                price_unit,
                discount,
                taxes: &taxes,
                increment: rounding.get(currency)?.increment(),
            })?;
            *totals.entry(order).or_default() += result.total_excluded;
        }
    }
    Ok(totals)
}

fn decode(error: impl std::fmt::Display) -> Error {
    Error::db(format!("sales dashboard billing: {error}"))
}
