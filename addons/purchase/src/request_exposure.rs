// SPDX-License-Identifier: MIT OR Apache-2.0
//! Reconcile the approved estimate with confirmed PO quantities. Draft RFQs are alternatives;
//! only confirmation consumes demand. The request header serializes competing confirmations.

use erp_addon_account::budget::avc::{ReservationRequest, expected_bill_accounts};
use erp_addon_base::money::{CURRENCY_ROUNDING_MODE, RoundingTable};
use erp_addon_uom::conversion::{Unit, quantity_exact};
use erp_addon_uom::models::load_unit;
use erp_sdk::Operation;
use erp_sdk::money::{ExactRatio, Increment, RoundingMode};
use erp_sdk::prelude::*;
use std::collections::{BTreeMap, BTreeSet};

pub(super) fn db(error: impl std::fmt::Display) -> Error {
    Error::db(format!("Purchase request query failed: {error}"))
}

pub(super) async fn lines_for_requests(tx: &mut Transaction, ids: &[i64]) -> Result<Vec<i64>> {
    tx.query(
        "SELECT id::int8 FROM purchase_request_line WHERE request_id=ANY($1::int8[]) ORDER BY id",
        &[&ids],
    )
    .await?
    .iter()
    .map(|r| r.try_get(0).map_err(db))
    .collect()
}

pub(super) struct Demand {
    pub reservation: ReservationRequest,
    pub product: i64,
    pub unit: i64,
    pub price: Decimal,
    pub remaining: ExactRatio,
}

/// A partial order may leave a fraction of a pack. Quote that remainder in the product's
/// base unit when the request unit cannot represent it at the configured quantity precision.
impl Demand {
    pub(super) async fn quote_terms(
        &self,
        tx: &mut Transaction,
        env: &Env,
        precision: &Increment,
    ) -> Result<(i64, Decimal, Decimal)> {
        if let Some(qty) = exact_quantity(&self.remaining, precision)? {
            return Ok((self.unit, qty, self.price));
        }
        let Cell::Id(base_id) = env
            .records("product.product")?
            .browse([self.product])?
            .cell(tx, "uom_id")
            .await?
        else {
            return Err(Error::validation(
                "The product needs a reference unit to quote the remaining request quantity.",
            ));
        };
        let requested_unit = load_unit(env, tx, self.unit).await?;
        let base = load_unit(env, tx, base_id).await?;
        let factor = quantity_exact(&requested_unit, &base, Decimal::ONE)?;
        let base_qty = self.remaining.checked_mul(&factor)?;
        let qty = exact_quantity(&base_qty, precision)?.ok_or_else(|| Error::validation("The remaining request quantity cannot be represented in either the request or product unit. Adjust the existing order quantity or close the remaining demand."))?;
        let price_precision = Increment::from_places(
            erp_addon_base::decimal_precision::precision_get(env, tx, "Product Price").await?,
        )?;
        let base_price =
            erp_addon_uom::conversion::price_exact(&requested_unit, &base, self.price)?
                .quantize(&price_precision, RoundingMode::HalfAwayFromZero)?;
        Ok((base_id, qty, base_price))
    }
}

fn exact_quantity(quantity: &ExactRatio, precision: &Increment) -> Result<Option<Decimal>> {
    let rounded = quantity.quantize(precision, RoundingMode::TowardZero)?;
    Ok((ExactRatio::from_decimal(rounded)? == *quantity).then_some(rounded))
}

/// Round after summing consumption in the original request unit. The final unit releases
/// precisely the residual estimate, including any rounding difference on partial conversion.
fn remaining_exposure(
    requested: Decimal,
    price: Decimal,
    used: &ExactRatio,
    currency: &Increment,
) -> Result<(ExactRatio, Decimal)> {
    let total = ExactRatio::from_decimal(requested)?;
    if used > &total || used.signum() < 0 {
        return Err(Error::validation(
            "Confirmed quantity would exceed the approved purchase request. Reduce the quantity or approve an additional request.",
        ));
    }
    let unit_price = ExactRatio::from_decimal(price)?;
    let estimate = total
        .checked_mul(&unit_price)?
        .quantize(currency, CURRENCY_ROUNDING_MODE)?;
    let converted = used
        .checked_mul(&unit_price)?
        .quantize(currency, CURRENCY_ROUNDING_MODE)?;
    let open = estimate
        .checked_sub(converted)
        .ok_or_else(|| Error::validation("The open purchase estimate is out of range."))?;
    Ok((total.checked_sub(used)?, open))
}

async fn cached_unit<'a>(
    tx: &mut Transaction,
    env: &Env,
    units: &'a mut BTreeMap<i64, Unit>,
    id: i64,
) -> Result<&'a Unit> {
    Ok(match units.entry(id) {
        std::collections::btree_map::Entry::Vacant(e) => e.insert(load_unit(env, tx, id).await?),
        std::collections::btree_map::Entry::Occupied(e) => e.into_mut(),
    })
}

pub(super) async fn converted_quantity(
    tx: &mut Transaction,
    env: &Env,
    units: &mut BTreeMap<i64, Unit>,
    ordered: Decimal,
    order_unit: i64,
    unit: i64,
) -> Result<ExactRatio> {
    if order_unit == unit {
        return Ok(ExactRatio::from_decimal(ordered)?);
    }
    let src = cached_unit(tx, env, units, order_unit).await?.clone();
    Ok(quantity_exact(
        &src,
        cached_unit(tx, env, units, unit).await?,
        ordered,
    )?)
}

/// A selected line is mandatory in addition to all matching AVC controls. The accounting
/// service owns allocation, thresholds, overlapping budgets and carry-forwards.
pub(super) async fn check_reservations(
    tx: &mut Transaction,
    env: &Env,
    lines: &[i64],
) -> Result<()> {
    tx.flush().await?;
    let unmatched = tx.query("SELECT s.company_id::int8, q.date, s.product_id::int8, g.name::text,
            s.asset_id IS NULL AND b.account_id IS NULL AND b.asset_id IS NULL,
            ARRAY(SELECT m.account_id::int8 FROM account_budget_group_member m WHERE m.group_id=g.id),
            COALESCE(h.budget_type,'opex')::text
        FROM purchase_request_line s JOIN purchase_request q ON q.id=s.request_id
        JOIN account_budget_line b ON b.id=s.budget_line_id JOIN account_budget h ON h.id=b.budget_id
        LEFT JOIN account_budget_account_group g ON g.id=b.account_group_id
        WHERE s.id=ANY($1) AND NOT EXISTS (
            SELECT 1 FROM account_budget_reservation r WHERE r.source_id=s.id AND r.company_id=s.company_id
            AND COALESCE(r.matched_budget_line_id,r.budget_line_id)=s.budget_line_id AND r.open_amount>0)
        ORDER BY s.id LIMIT 1", &[&lines]).await?;
    let Some(row) = unmatched.first() else {
        return Ok(());
    };
    let company: i64 = row.try_get(0).map_err(db)?;
    let date: Date = row.try_get(1).map_err(db)?;
    let product: i64 = row.try_get(2).map_err(db)?;
    let group: Option<String> = row.try_get(3).map_err(db)?;
    let members: Vec<i64> = row.try_get(5).map_err(db)?;
    let kind: String = row.try_get(6).map_err(db)?;
    let mut reason = "Check the budget date, dimensions and commitment controls.".to_owned();
    // only a line without its own account depends on the account of the product
    if row.try_get(4).map_err(db)? {
        let account = expected_bill_accounts(tx, env, company, date, &BTreeSet::from([product]))
            .await?
            .get(&product)
            .copied();
        let named = |cell: Cell| match cell {
            Cell::Str(name) => name.to_string(),
            _ => String::new(),
        };
        let item = named(
            env.records("product.product")?
                .browse([product])?
                .cell(tx, "name")
                .await?,
        );
        match (account, group) {
            (None, Some(group)) => {
                reason = format!(
                    "No expense account is known for {item}, so it cannot use the account group {group}. Ask Accounting to set the account on the product or its category, or choose another budget line."
                );
            }
            (Some(id), group) => {
                let account = env
                    .with_company(company)?
                    .records("account.account")?
                    .browse([id])?;
                let label = named(account.cell(tx, "display_name").await?);
                let expense = matches!(account.cell(tx, "internal_group").await?, Cell::Str(g) if g.as_ref() == "expense");
                match group {
                    Some(group) if !members.contains(&id) => {
                        reason = format!(
                            "The bill for {item} goes to account {label}, which is not in the account group {group}. Choose another budget line, or ask Accounting to add the account to the group."
                        );
                    }
                    None if kind == "opex" && !expense => {
                        reason = format!(
                            "The bill for {item} goes to account {label}, and this operating budget line counts only expenses. Choose a line of a capital budget."
                        );
                    }
                    _ => {}
                }
            }
            (None, None) => {}
        }
    }
    Err(Error::validation(format!(
        "The selected budget line did not reserve funds. {reason}"
    )))
}

/// Closing a request releases unconsumed demand permanently. A buyer may still reduce an
/// existing confirmed PO or cancel it; increasing closed demand requires a new approval.
pub(super) async fn guard_closed_quantity(
    tx: &mut Transaction,
    lines: &Records,
    vals: &RawVals,
) -> Result<()> {
    if !vals.contains("product_qty") && !vals.contains("uom_id") {
        return Ok(());
    }
    lines.check_access(tx, Operation::Write).await?;
    tx.flush().await?;
    let ids = lines.ids();
    tx.query(
        "SELECT r.id FROM purchase_request r WHERE r.id IN (
                    SELECT s.request_id FROM purchase_request_line s JOIN purchase_order_line l
                    ON l.request_line_id=s.id WHERE l.id=ANY($1::int8[]))
                ORDER BY r.id FOR UPDATE",
        &[&ids],
    )
    .await?;
    let closed = tx
        .query(
            "SELECT l.product_qty,l.uom_id::int8 FROM purchase_order_line l
                JOIN purchase_request_line s ON s.id=l.request_line_id
                JOIN purchase_request r ON r.id=s.request_id
                WHERE l.id=ANY($1::int8[]) AND r.state='closed'",
            &[&ids],
        )
        .await?;
    for row in closed {
        let quantity: Decimal = row.try_get(0).map_err(db)?;
        let unit: i64 = row.try_get(1).map_err(db)?;
        if vals.get("uom_id").is_some_and(|v| v != &Cell::Id(unit))
            || vals
                .get("product_qty")
                .map(|v| crate::line::amount(v, "product_qty"))
                .transpose()?
                .is_some_and(|q| q > quantity)
        {
            return Err(Error::validation(
                "This request is closed. Create an additional request to increase the quantity or change its unit.",
            ));
        }
    }
    Ok(())
}

pub(super) async fn load_demand(
    tx: &mut Transaction,
    env: &Env,
    line_ids: &[i64],
    confirming: &[i64],
    cancelling: &[i64],
) -> Result<Vec<Demand>> {
    if line_ids.is_empty() {
        return Ok(Vec::new());
    }
    tx.flush().await?;
    env.records("purchase.request.line")?
        .browse(line_ids.iter().copied())?
        .check_access(tx, Operation::Read)
        .await?;
    // Take the locks in request order. A change in the orders also writes these headers in
    // request_reservations, so an older REPEATABLE READ snapshot will have to retry.
    tx.query("SELECT r.id FROM purchase_request r WHERE r.id IN (SELECT request_id FROM purchase_request_line WHERE id=ANY($1::int8[])) ORDER BY r.id FOR UPDATE", &[&line_ids]).await?;
    let rows = tx.query("SELECT l.id::int8, r.name::text, r.company_id::int8, r.currency_id::int8, r.date, r.state::text,
                l.product_id::int8, l.uom_id::int8, l.product_qty, l.price_unit, l.analytic_account_id::int8,
                l.asset_id::int8, COALESCE(a.account_asset_id,b.account_id)::int8, a.company_id::int8, l.analytic_distribution
         FROM purchase_request_line l JOIN purchase_request r ON r.id=l.request_id
         LEFT JOIN account_asset a ON a.id=l.asset_id
         LEFT JOIN account_budget_line b ON b.id=l.budget_line_id AND b.company_id=r.company_id WHERE l.id=ANY($1::int8[]) ORDER BY l.id", &[&line_ids]).await?;
    let orders = tx.query("SELECT l.request_line_id::int8, l.product_qty, l.uom_id::int8, l.product_id::int8, o.company_id::int8,
                l.analytic_account_id::int8, l.asset_id::int8, (o.id=ANY($2::int8[])), l.analytic_distribution
         FROM purchase_order_line l JOIN purchase_order o ON o.id=l.order_id
         WHERE l.request_line_id=ANY($1::int8[]) AND (o.state='purchase' OR o.id=ANY($2::int8[]))
           AND NOT (o.id=ANY($3::int8[])) ORDER BY l.request_line_id, l.id", &[&line_ids,&confirming,&cancelling]).await?;
    let mut by_line = BTreeMap::<i64, Vec<_>>::new();
    for po in orders {
        by_line
            .entry(po.try_get(0).map_err(db)?)
            .or_default()
            .push(po);
    }
    let mut currencies = Vec::new();
    let mut assets = Vec::<i64>::new();
    for row in &rows {
        let currency_id = row.try_get(3).map_err(db)?;
        currencies.push(
            RecId::from_real(currency_id)
                .ok_or_else(|| Error::invariant("Invalid request currency."))?,
        );
        if let Some(asset) = row.try_get(11).map_err(db)? {
            assets.push(asset);
        }
    }
    currencies.sort_unstable();
    currencies.dedup();
    if !assets.is_empty() {
        env.records("account.asset")?
            .browse(assets)?
            .check_access(tx, Operation::Read)
            .await?;
    }
    let rounding = RoundingTable::load(env, tx, &currencies).await?;
    let mut demand = Vec::with_capacity(rows.len());
    let mut units = BTreeMap::new();
    for row in rows {
        let id: i64 = row.try_get(0).map_err(db)?;
        let state: String = row.try_get(5).map_err(db)?;
        let product: i64 = row.try_get(6).map_err(db)?;
        let unit: i64 = row.try_get(7).map_err(db)?;
        let quantity: Decimal = row.try_get(8).map_err(db)?;
        let price: Decimal = row.try_get(9).map_err(db)?;
        let company_id: i64 = row.try_get(2).map_err(db)?;
        let analytic_account_id: Option<i64> = row.try_get(10).map_err(db)?;
        let asset_id: Option<i64> = row.try_get(11).map_err(db)?;
        let analytic_distribution: Option<erp_sdk::serde_json::Value> =
            row.try_get(14).map_err(db)?;
        let requested_shares = erp_addon_analytic::dimensions::parse_distribution(
            analytic_distribution.as_ref(),
            analytic_account_id,
        )?;
        if asset_id.is_some() && row.try_get::<_, Option<i64>>(13).map_err(db)? != Some(company_id)
        {
            return Err(Error::validation(
                "The requested CIP asset must belong to the request company.",
            ));
        }
        let currency = RecId::from_real(row.try_get(3).map_err(db)?)
            .ok_or_else(|| Error::invariant("Invalid request currency."))?;
        let mut used = ExactRatio::zero();
        for po in by_line.remove(&id).unwrap_or_default() {
            if po.try_get::<_, bool>(7).map_err(db)? && state != "approved" {
                return Err(Error::validation(
                    "Only an approved, open purchase request can be converted to a purchase order.",
                ));
            }
            let order_distribution: Option<erp_sdk::serde_json::Value> =
                po.try_get(8).map_err(db)?;
            let order_shares = erp_addon_analytic::dimensions::parse_distribution(
                order_distribution.as_ref(),
                po.try_get(5).map_err(db)?,
            )?;
            if po.try_get::<_, i64>(3).map_err(db)? != product
                || po.try_get::<_, i64>(4).map_err(db)? != company_id
                || po.try_get::<_, Option<i64>>(6).map_err(db)? != asset_id
                || order_shares != requested_shares
            {
                return Err(Error::validation(
                    "The product, company, analytic distribution, cost center and asset of a requested item must match the approved purchase request.",
                ));
            }
            let ordered: Decimal = po.try_get(1).map_err(db)?;
            if ordered < Decimal::ZERO {
                return Err(Error::validation(
                    "A purchase order linked to requested demand cannot have a negative quantity.",
                ));
            }
            let order_unit: i64 = po.try_get(2).map_err(db)?;
            let converted =
                converted_quantity(tx, env, &mut units, ordered, order_unit, unit).await?;
            used = used.checked_add(&converted)?;
        }
        let (remaining, estimate) =
            remaining_exposure(quantity, price, &used, rounding.get(currency)?.increment())?;
        let reservation = ReservationRequest {
            source_id: id,
            source_ref: row.try_get(1).map_err(db)?,
            company_id,
            account_id: row.try_get(12).map_err(db)?,
            product_id: Some(product),
            analytic_account_id,
            analytic_distribution,
            asset_id,
            date: row.try_get(4).map_err(db)?,
            amount: if state == "approved" {
                estimate
            } else {
                Decimal::ZERO
            },
        };
        demand.push(Demand {
            reservation,
            product,
            unit,
            price,
            remaining,
        });
    }
    Ok(demand)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn remaining_single_items_do_not_disappear_in_fractional_packs() -> Result<()> {
        let precision = Increment::from_places(2)?;
        let twelve = Decimal::from(12);
        let remaining = ExactRatio::quotient(Decimal::from(11), twelve)?;
        assert_eq!(exact_quantity(&remaining, &precision)?, None);
        let base = remaining.checked_mul(&ExactRatio::from_decimal(twelve)?)?;
        assert_eq!(exact_quantity(&base, &precision)?, Some(Decimal::from(11)));
        Ok(())
    }
    #[test]
    fn partial_and_full_conversion_release_rounded_estimate_once() -> Result<()> {
        let currency = Increment::from_places(2)?;
        let qty = Decimal::from(3);
        let price = Decimal::new(335, 3);
        let amount = |used: i32| -> Result<Decimal> {
            Ok(remaining_exposure(
                qty,
                price,
                &ExactRatio::from_decimal(Decimal::from(used))?,
                &currency,
            )?
            .1)
        };
        assert_eq!(amount(0)?, Decimal::new(101, 2));
        assert_eq!(amount(1)?, Decimal::new(67, 2));
        assert_eq!(amount(2)?, Decimal::new(34, 2));
        assert_eq!(amount(3)?, Decimal::ZERO);
        assert!(amount(4).is_err());
        assert!(amount(-1).is_err());
        Ok(())
    }
}
