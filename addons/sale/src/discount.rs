// SPDX-License-Identifier: MIT OR Apache-2.0
//! Sales Order Discount wizard (`sale.order.discount`): line percentage discount, global
//! percentage discount line, or fixed discount amount line.

use std::collections::BTreeMap;

use erp_addon_base::money::{CURRENCY_ROUNDING_MODE, RoundingTable};
use erp_sdk::money::Increment;
use erp_sdk::prelude::*;
use erp_sdk::serde_json::{Value as Json, json};
use erp_sdk::{Command, Operation};

use crate::order::{SaleOrder, strip_default_context};

/// The largest reduction from a product's current quotation price, including any
/// explicit line discount. Reprice from the product, never from a client-supplied price.
///
/// # Errors
/// Returns an error when an order, price or applicable conversion cannot be read.
pub async fn price_reduction(tx: &mut Transaction, order: &Records) -> Result<Decimal> {
    let sale = RecordSet::<SaleOrder>::try_from(order.clone())?;
    let order_id = sale.ensure_one()?.as_records().int()?;
    order.check_access(tx, Operation::Read).await?;
    let heads = crate::amounts::heads(tx, order.env(), &[order_id].into()).await?;
    let head = heads
        .get(&order_id)
        .ok_or_else(|| Error::missing("Missing sales order."))?;
    let rows = tx
        .query(
            "SELECT product_id, product_uom_qty, product_uom_id, price_unit, coalesce(discount,0)
         FROM sale_order_line WHERE order_id=$1 AND display_type IS NULL AND product_id IS NOT NULL
           AND NOT coalesce(is_downpayment,false) AND product_uom_qty > 0",
            &[&order_id],
        )
        .await?;
    let failed = |e| Error::db("Reading quotation prices failed.").with_source(e);
    let mut highest = Decimal::ZERO;
    for row in rows {
        let list = crate::amounts::price_of(
            tx,
            order.env(),
            head,
            row.try_get(0).map_err(failed)?,
            row.try_get(1).map_err(failed)?,
            row.try_get(2).map_err(failed)?,
        )
        .await?;
        if list <= Decimal::ZERO {
            continue;
        }
        let unit: Decimal = row.try_get(3).map_err(failed)?;
        let discount: Decimal = row.try_get(4).map_err(failed)?;
        let hundred = Decimal::from(100);
        let reduction = hundred
            .checked_sub(discount)
            .and_then(|part| unit.checked_mul(part))
            .and_then(|amount| amount.checked_div(list))
            .and_then(|ratio| hundred.checked_sub(ratio))
            .ok_or_else(|| Error::validation("Quotation price reduction overflowed."))?;
        highest = highest.max(reduction);
    }
    Ok(highest.normalize())
}

/// Pure exact-decimal calculation for a global percentage discount on an order's untaxed amount.
pub fn compute_global_discount(untaxed_amount: Decimal, percent: Decimal) -> Result<Decimal> {
    if percent <= Decimal::ZERO || percent > Decimal::from(100) {
        return Err(Error::user(
            "Discount percentage must be greater than 0 and at most 100.",
        ));
    }
    if untaxed_amount <= Decimal::ZERO {
        return Err(Error::user(
            "Add at least one positive order line before applying a percentage discount.",
        ));
    }
    let raw = untaxed_amount
        .checked_mul(percent)
        .and_then(|v| v.checked_div(Decimal::from(100)))
        .ok_or_else(|| Error::validation("Discount calculation overflowed."))?;
    Ok(raw.round_dp(2))
}

/// What the lines of an order cost for each set of taxes, line discounts taken off. Like the unit
/// prices, and the price of a discount line, it contains the taxes that are included in prices.
/// A picked package counts component by component, as it is taxed. A fixed tax per unit is left out
/// of the set: a lower price does not lower it. `goods_only` leaves out the lines that lower the
/// price of the order; `lines` counts only these lines.
pub(crate) async fn price_by_taxes(
    tx: &mut Transaction,
    order_id: i64,
    increment: &Increment,
    goods_only: bool,
    lines: Option<&[i64]>,
) -> Result<BTreeMap<Vec<i64>, Decimal>> {
    let failed = |e| Error::db("Reading the prices to discount failed.").with_source(e);
    let rows = tx
        .query(
            "SELECT l.product_uom_qty * l.price_unit * (100 - COALESCE(l.discount, 0)) * 0.01, \
                    ARRAY(SELECT t.id::int8 FROM account_tax_sale_order_line_rel r \
                          JOIN account_tax t ON t.id = r.account_tax_id \
                          WHERE r.sale_order_line_id = l.id AND t.amount_type <> 'fixed' \
                          ORDER BY t.id), \
                    l.bundle_snapshot \
             FROM sale_order_line l \
             WHERE l.order_id = $1 AND l.display_type IS NULL \
               AND NOT COALESCE(l.is_downpayment, false) \
               AND (l.price_unit > 0 OR NOT $2) \
               AND ($3::int8[] IS NULL OR l.id = ANY($3)) ORDER BY l.id",
            &[&order_id, &goods_only, &lines],
        )
        .await?;
    let mut prices = BTreeMap::new();
    for row in rows {
        let price: Decimal = row.try_get(0).map_err(failed)?;
        let taxes: Vec<i64> = row.try_get(1).map_err(failed)?;
        let package = match row.try_get::<_, Option<Json>>(2).map_err(failed)? {
            Some(data) if !data.is_null() => crate::bundle::snapshot(&Cell::Json(Arc::new(data)))?,
            _ => None,
        };
        let shares = match package.filter(|data| data.mode == "pick") {
            Some(data) => crate::bundle::part_amounts(&data, price, data.rounding)?
                .into_iter()
                .zip(&data.parts)
                .map(|(price, part)| {
                    let own = taxes.iter().filter(|tax| part.taxes.contains(tax));
                    (own.copied().collect(), price)
                })
                .collect(),
            None => vec![(taxes, price)],
        };
        for (taxes, price) in shares {
            let total: &mut Decimal = prices.entry(taxes).or_default();
            *total = total
                .checked_add(increment.quantize(price, CURRENCY_ROUNDING_MODE)?)
                .ok_or_else(|| Error::validation("Discount calculation overflowed."))?;
        }
    }
    Ok(prices)
}

/// `amount` over the taxes of `prices` in proportion to the price of each: the lines of a discount
/// on the whole order. Cumulative rounding, so the parts add up to `amount`.
pub(crate) fn share(
    prices: &BTreeMap<Vec<i64>, Decimal>,
    amount: Decimal,
    increment: &Increment,
) -> Result<Vec<(Vec<i64>, Decimal)>> {
    let overflow = || Error::validation("Discount calculation overflowed.");
    let positive = || prices.iter().filter(|(_, price)| **price > Decimal::ZERO);
    let total: Decimal = positive().map(|(_, price)| *price).sum();
    let (mut priced, mut given) = (Decimal::ZERO, Decimal::ZERO);
    let mut parts = Vec::new();
    for (taxes, price) in positive() {
        priced += *price;
        let upto = amount
            .checked_mul(priced)
            .and_then(|v| v.checked_div(total))
            .ok_or_else(overflow)?;
        let upto = increment.quantize(upto, CURRENCY_ROUNDING_MODE)?;
        if upto != given {
            parts.push((taxes.clone(), upto - given));
        }
        given = upto;
    }
    Ok(parts)
}

/// The values of a line that takes `amount` off an order, with the taxes of the goods it lowers.
pub(crate) fn discount_line(
    order_id: i64,
    name: &str,
    uom_id: i64,
    amount: Decimal,
    taxes: &[i64],
) -> RawVals {
    RawVals::new()
        .set_cell("order_id", Cell::Id(order_id))
        .set_cell("name", Cell::Str(name.into()))
        .set_cell("product_uom_id", Cell::Id(uom_id))
        .set_cell("product_uom_qty", Cell::Decimal(Decimal::ONE))
        .set_cell("price_unit", Cell::Decimal(-amount))
        .set_commands(
            "tax_ids",
            [Command::set(
                taxes.iter().copied().filter_map(RecId::from_real),
            )],
        )
}

/// `sale.order.discount`: transient dialog opened from a Sales Order to apply discounts.
#[model(
    name = "sale.order.discount",
    description = "Apply Discount",
    kind = "transient",
    transient_max_age_seconds = 3600,
    company_access = direct(field = "company_id", branch = "exact", empty = "deny")
)]
pub struct SaleOrderDiscount {
    /// Target quotation or sales order.
    #[field(
        many2one,
        comodel = "sale.order",
        required = true,
        ondelete = "cascade",
        string = "Sales Order"
    )]
    pub sale_order_id: Option<RecId>,
    /// Order company.
    #[field(
        many2one,
        comodel = "res.company",
        related = "sale_order_id.company_id",
        store = true,
        string = "Company"
    )]
    pub company_id: Option<RecId>,
    /// Order currency.
    #[field(
        many2one,
        comodel = "res.currency",
        related = "sale_order_id.currency_id",
        store = true,
        string = "Currency"
    )]
    pub currency_id: Option<RecId>,
    /// How the discount is applied.
    #[field(
        selection,
        selection = [
            ("sol_discount", "On All Order Lines (%)"),
            ("so_discount", "Global Discount (%)"),
            ("amount", "Fixed Amount"),
        ],
        required = true,
        default = "sol_discount",
        string = "Discount Type"
    )]
    pub discount_type: Option<Arc<str>>,
    /// Discount percentage (used when `discount_type` is `sol_discount` or `so_discount`).
    #[field(float, digits = (16, 2), default = 10, string = "Discount (%)")]
    pub discount_percentage: Decimal,
    /// Fixed discount amount (used when `discount_type` is `amount`).
    #[field(monetary, currency_field = "currency_id", string = "Amount")]
    pub discount_amount: Decimal,
}

#[methods(SaleOrderDiscount, addon = "sale")]
impl SaleOrderDiscount {
    #[method]
    #[rpc(effect = write)]
    pub async fn action_apply_discount(
        this: &RecordSet<SaleOrderDiscount>,
        tx: &mut Transaction,
    ) -> Result<Value> {
        let wizard = this.ensure_one()?;
        wizard
            .as_records()
            .check_access(tx, Operation::Write)
            .await?;
        crate::settings::require(tx, crate::settings::GROUP_DISCOUNT_PER_SO_LINE).await?;
        let order_id = wizard
            .get(tx, SaleOrderDiscount::SALE_ORDER_ID)
            .await?
            .ok_or_else(|| Error::validation("Choose a sales order."))?
            .get();
        let kind = wizard
            .get(tx, SaleOrderDiscount::DISCOUNT_TYPE)
            .await?
            .unwrap_or_else(|| Arc::from("sol_discount"));
        let pct = wizard
            .get(tx, SaleOrderDiscount::DISCOUNT_PERCENTAGE)
            .await?;
        let fixed_amt = wizard.get(tx, SaleOrderDiscount::DISCOUNT_AMOUNT).await?;

        let env = strip_default_context(wizard.env());
        let order_rec = env.records("sale.order")?.browse([order_id])?;
        order_rec.check_access(tx, Operation::Write).await?;

        let msg = tx
            .savepoint(async |tx| {
                tx.flush().await?;
                order_rec.lock_for_update(tx, true).await?;

                let state = match order_rec.cell(tx, "state").await? {
                    Cell::Str(s) => s.to_string(),
                    other => {
                        return Err(Error::invariant(format!(
                            "sale.order.state returned {other:?}"
                        )));
                    }
                };
                if state != "draft" && state != "sent" {
                    return Err(Error::user(
                        "Discounts can only be applied to draft or sent quotations.",
                    ));
                }
                if order_rec.cell(tx, "locked").await? == Cell::Bool(true) {
                    return Err(Error::user(
                        "This sales order is locked and cannot be discounted.",
                    ));
                }
                let currency_id = match order_rec.cell(tx, "currency_id").await? {
                    Cell::Id(id) => id,
                    other => {
                        return Err(Error::invariant(format!(
                            "Sales order {order_id} has no valid currency ({other:?})."
                        )));
                    }
                };
                let cur_rec = RecId::from_real(currency_id)
                    .ok_or_else(|| Error::invariant("Invalid order currency id."))?;
                let rounding = RoundingTable::load(&env, tx, &[cur_rec]).await?;
                let inc = rounding.get(cur_rec)?.increment();

                let msg = match kind.as_ref() {
                    "sol_discount" => {
                        if pct < Decimal::ZERO || pct > Decimal::from(100) {
                            return Err(Error::user(
                                "Discount percentage must be between 0 and 100.",
                            ));
                        }
                        let lines = env
                            .records("sale.order.line")?
                            .search(
                                tx,
                                &Domain::and([
                                    Domain::condition("order_id", Operator::Eq, order_id)?,
                                    Domain::condition("display_type", Operator::Eq, false)?,
                                ]),
                            )
                            .await?;
                        if lines.is_empty() {
                            return Err(Error::user(
                                "Add at least one product line before applying a line discount.",
                            ));
                        }
                        let mut vals = RawVals::new();
                        vals.insert("discount".into(), Cell::Decimal(pct));
                        lines.write(tx, vals).await?;
                        format!("Applied {pct}% discount to all order lines.")
                    }
                    "so_discount" => {
                        if pct <= Decimal::ZERO || pct > Decimal::from(100) {
                            return Err(Error::user(
                                "Discount percentage must be greater than 0 and at most 100.",
                            ));
                        }
                        let uom_id = default_unit_uom_id(tx).await?;
                        let mut new_lines = Vec::new();
                        let mut total_disc = Decimal::ZERO;
                        for (taxes, base) in price_by_taxes(tx, order_id, inc, false, None).await? {
                            if base <= Decimal::ZERO {
                                continue;
                            }
                            let raw_disc = compute_global_discount(base, pct)?;
                            let disc = inc.quantize(raw_disc, CURRENCY_ROUNDING_MODE)?;
                            if disc.is_zero() {
                                continue;
                            }
                            total_disc += disc;
                            new_lines.push(discount_line(
                                order_id,
                                &format!("Global Discount ({pct}%)"),
                                uom_id,
                                disc,
                                &taxes,
                            ));
                        }
                        if new_lines.is_empty() {
                            return Err(Error::user(
                                "Add at least one positive order line before applying a percentage discount.",
                            ));
                        }
                        env.records("sale.order.line")?
                            .create(tx, new_lines)
                            .await?;
                        format!("Added global discount line (-{total_disc}).")
                    }
                    "amount" => {
                        if fixed_amt <= Decimal::ZERO {
                            return Err(Error::user(
                                "Fixed discount amount must be greater than zero.",
                            ));
                        }
                        let disc = inc.quantize(fixed_amt, CURRENCY_ROUNDING_MODE)?;
                        let uom_id = default_unit_uom_id(tx).await?;
                        let lvals = discount_line(order_id, "Fixed Discount", uom_id, disc, &[]);
                        env.records("sale.order.line")?
                            .create(tx, vec![lvals])
                            .await?;
                        format!("Added fixed discount line (-{disc}).")
                    }
                    other => {
                        return Err(Error::validation(format!("Unknown discount type: {other}")));
                    }
                };

                wizard.as_records().unlink(tx).await?;
                Ok(msg)
            })
            .await?;

        Ok(Value::Json(Arc::new(json!({
            "type": "ir.actions.client",
            "tag": "display_notification",
            "params": {
                "message": msg,
                "type": "success",
                "next": {"type": "ir.actions.act_window_close"},
            },
        }))))
    }
}

/// Resolves the seeded default unit of measure (`uom.product_uom_unit`) without arbitrary
/// fallbacks to unrelated units.
pub(crate) async fn default_unit_uom_id(tx: &mut Transaction) -> Result<i64> {
    erp_addon_product::defaults::default_unit_id(tx).await
}

#[methods(SaleOrder, addon = "sale")]
impl SaleOrder {
    /// Opens the Discount wizard dialog for this sales order.
    #[method]
    #[rpc(effect = read)]
    pub async fn action_open_discount_wizard(
        this: &RecordSet<SaleOrder>,
        tx: &mut Transaction,
    ) -> Result<Value> {
        let rec = this.ensure_one()?;
        rec.as_records().check_access(tx, Operation::Write).await?;
        crate::settings::require(tx, crate::settings::GROUP_DISCOUNT_PER_SO_LINE).await?;
        let oid = rec.as_records().ids()[0];
        Ok(Value::Json(Arc::new(json!({
            "type": "ir.actions.act_window",
            "name": "Discount",
            "res_model": "sale.order.discount",
            "target": "new",
            "views": [[false, "form"]],
            "context": {"default_sale_order_id": oid},
        }))))
    }
}

#[cfg(test)]
mod tests {
    use super::compute_global_discount;
    use erp_sdk::Decimal;
    use std::str::FromStr;

    #[test]
    fn global_discount_uses_exact_decimals_and_rejects_invalid_percent() {
        let untaxed = Decimal::from_str("250.50").unwrap();
        let disc = compute_global_discount(untaxed, Decimal::from_str("15").unwrap()).unwrap();
        assert_eq!(disc, Decimal::from_str("37.58").unwrap());
        assert!(compute_global_discount(untaxed, Decimal::from_str("120").unwrap()).is_err());
        assert!(compute_global_discount(untaxed, Decimal::ZERO).is_err());
    }
}
