// SPDX-License-Identifier: MIT OR Apache-2.0
use super::*;

#[derive(Default)]
pub(super) struct Choices(BTreeMap<String, Decimal>);

impl Choices {
    /// One line per lot. Split at the last equals sign because a name can contain punctuation.
    pub(super) fn parse(text: &str, total: Decimal) -> Result<Option<Self>> {
        if text.trim().is_empty() {
            return Ok(None);
        }
        let invalid = || Error::validation("Enter one lot or serial per line as Name=Quantity.");
        let mut choices = Self::default();
        let mut remaining = total;
        for line in text.lines().filter(|s| !s.trim().is_empty()) {
            let (name, value) = line.rsplit_once('=').ok_or_else(invalid)?;
            let qty: Decimal = value.trim().parse().map_err(|_| invalid())?;
            if name.trim().is_empty()
                || qty <= Decimal::ZERO
                || choices.0.insert(name.trim().to_owned(), qty).is_some()
            {
                return Err(invalid());
            }
            remaining = remaining.checked_sub(qty).ok_or_else(arithmetic)?;
        }
        if !remaining.is_zero() {
            return Err(Error::validation(
                "The selected lots must add up to the invoice quantity in stock units.",
            ));
        }
        Ok(Some(choices))
    }

    pub(super) fn take(&mut self, name: Option<&str>, maximum: Decimal) -> Result<Decimal> {
        let Some(left) = name.and_then(|key| self.0.get_mut(key)) else {
            return Ok(Decimal::ZERO);
        };
        let qty = maximum.min(*left);
        *left = left.checked_sub(qty).ok_or_else(arithmetic)?;
        Ok(qty)
    }
}

pub(crate) async fn invoice(invoices: &Records, tx: &mut Transaction, date: Date) -> Result<()> {
    let env = invoices.env();
    if !installed(env) {
        return Ok(());
    }
    let ids = invoices.ids();
    for row in tx
        .query(
            "SELECT DISTINCT company_id FROM account_move WHERE id=ANY($1)
         AND move_type IN ('out_invoice','out_refund') ORDER BY company_id",
            &[&ids],
        )
        .await?
    {
        crate::profile::lock_posting_policy(env, tx, row.try_get(0).map_err(decode)?).await?;
    }
    for row in tx
        .query(include_str!("invoice_sources.sql"), &[&ids, &date])
        .await?
    {
        let sale = Sale {
            company: row.try_get(2).map_err(decode)?,
            product: row.try_get(3).map_err(decode)?,
            line: row.try_get(4).map_err(decode)?,
            root: row.try_get(5).map_err(decode)?,
            book: row
                .try_get::<_, Option<i64>>(6)
                .map_err(decode)?
                .ok_or_else(|| {
                    Error::validation(
                        "The invoice date falls outside the delivery's interim posting policy.",
                    )
                })?,
        };
        let site = row.try_get(7).map_err(decode)?;
        let qty: Decimal = row.try_get(8).map_err(decode)?;
        let refund: bool = row.try_get(9).map_err(decode)?;
        let item = Item {
            invoice: row.try_get(0).map_err(decode)?,
            line: row.try_get(1).map_err(decode)?,
            original: row.try_get(10).map_err(decode)?,
        };
        if qty <= Decimal::ZERO {
            return Err(Error::validation(
                "Use a positive stock quantity or a credit note.",
            ));
        }
        lock_product(tx, sale.company, sale.product).await?;
        sale.fence(tx).await?;
        if sale.legacy(tx).await? {
            continue;
        }
        if !tx.query(
            "SELECT 1 FROM stock_cost_sale_clearing WHERE invoice_line_id=$1 AND NOT retired LIMIT 1",
            &[&item.line],
        ).await?.is_empty() {
            return Err(Error::conflict("This invoice item already has a cost posting."));
        }
        let p =
            crate::profile::resolve(env, tx, sale.company, sale.product, site, date, "delivery")
                .await?
                .ok_or_else(|| Error::validation("No applicable inventory posting book."))?;
        if sale.book != p.book_id || p.management {
            return Err(Error::conflict(
                "The sales posting book changed. Retry posting.",
            ));
        }
        let accounts = Accounts {
            interim: p.delivered_interim_id.ok_or_else(|| {
                Error::validation("Configure a delivered interim account before billing.")
            })?,
            journal: p.journal_id,
            cogs: p.cogs_id,
            center: p.analytic_account_id,
        };
        let unit = Unit::new(sale.company, sale.product, site, &p)?;
        let (_, inc) = store::currency(tx, sale.company).await?;
        let text: Option<String> = row.try_get(11).map_err(decode)?;
        let mut choices = Choices::parse(text.as_deref().unwrap_or_default(), qty)?;
        let mut remaining = qty;
        if refund {
            // A goods reversal always follows the actual billed item, including any
            // delivery replacing an estimate. Price-only credits are excluded in the query.
            if item.original.is_none() {
                return Err(Error::validation(
                    "Create the credit from the original invoice to identify the billed lots.",
                ));
            }
            let transfer: Option<i64> = row.try_get(12).map_err(decode)?;
            for credit in tx
                .query(
                    include_str!("credits.sql"),
                    &[&sale.company, &sale.root, &item.original, &date, &transfer],
                )
                .await?
            {
                let mut part = Part {
                    delivery: credit.try_get(0).map_err(decode)?,
                    lot: credit.try_get(1).map_err(decode)?,
                    qty: credit.try_get(3).map_err(decode)?,
                    value: credit.try_get(4).map_err(decode)?,
                };
                let mut take = remaining.min(part.qty);
                if part.delivery.is_some() {
                    let returned: Decimal = credit.try_get(8).map_err(decode)?;
                    if returned <= Decimal::ZERO {
                        continue;
                    }
                    take = take.min(returned);
                }
                if let Some(selection) = &mut choices {
                    take = selection
                        .take(credit.try_get::<_, Option<&str>>(2).map_err(decode)?, take)?;
                }
                if take.is_zero() {
                    continue;
                }
                if credit.try_get::<_, Date>(9).map_err(decode)? > date {
                    return Err(Error::validation(
                        "The credit date precedes a cost posting on the billed units.",
                    ));
                }
                let historical = Accounts {
                    interim: credit.try_get(5).map_err(decode)?,
                    cogs: credit.try_get(6).map_err(decode)?,
                    center: credit.try_get(7).map_err(decode)?,
                    ..accounts
                };
                sale.post(
                    env,
                    tx,
                    item,
                    historical,
                    date,
                    part.take(take, inc)?.reversed(),
                )
                .await?;
                remaining = remaining.checked_sub(take).ok_or_else(arithmetic)?;
                if remaining.is_zero() {
                    break;
                }
            }
            if !remaining.is_zero() {
                return Err(Error::validation(format!(
                    "Validate the return for sales delivery move #{} and its invoiced lots before crediting these goods.",
                    sale.root
                )));
            }
            continue;
        }
        for delivered in tx
            .query(
                include_str!("available.sql"),
                &[&sale.company, &sale.book, &sale.root],
            )
            .await?
        {
            let mut part = Part {
                delivery: Some(delivered.try_get(0).map_err(decode)?),
                lot: delivered.try_get(1).map_err(decode)?,
                qty: delivered.try_get(6).map_err(decode)?,
                value: delivered.try_get(7).map_err(decode)?,
            };
            if part.qty <= Decimal::ZERO {
                continue;
            }
            let mut take = remaining.min(part.qty);
            if let Some(selection) = &mut choices {
                take = selection.take(
                    delivered.try_get::<_, Option<&str>>(2).map_err(decode)?,
                    take,
                )?;
            }
            if take.is_zero() {
                continue;
            }
            // A delivery that was already posted will not trigger a second settlement
            // callback. Never bring its future cost or subsequent corrections forward.
            let earliest: Date = delivered.try_get(8).map_err(decode)?;
            if date < earliest {
                return Err(Error::validation(format!(
                    "The selected delivery includes costs posted on {earliest}. Review the invoice date before applying these units."
                )));
            }
            let historical = Accounts {
                interim: delivered.try_get(3).map_err(decode)?,
                cogs: delivered.try_get(4).map_err(decode)?,
                center: delivered.try_get(5).map_err(decode)?,
                ..accounts
            };
            sale.post(env, tx, item, historical, date, part.take(take, inc)?)
                .await?;
            remaining = remaining.checked_sub(take).ok_or_else(arithmetic)?;
            if remaining.is_zero() {
                break;
            }
        }
        if !remaining.is_zero() {
            if choices.is_some() {
                return Err(Error::validation(
                    "Select only delivered, unbilled lots of this sales order line.",
                ));
            }
            let specific = costing::Method::parse(&p.method)? == costing::Method::Specific;
            for part in estimates(env, tx, sale, unit, remaining, inc, specific).await? {
                sale.post(env, tx, item, accounts, date, part).await?;
            }
        }
    }
    Ok(())
}

async fn estimates(
    env: &Env,
    tx: &mut Transaction,
    sale: Sale,
    unit: Unit,
    mut left: Decimal,
    inc: Decimal,
    specific: bool,
) -> Result<Vec<Part>> {
    let capacity = tx
        .query(
            "SELECT COALESCE((SELECT sum(m.product_qty) FROM stock_move m WHERE m.company_id=$1
            AND COALESCE(m.backorder_root_move_id,m.id)=$2 AND m.state NOT IN ('done','cancel')),0)
          - COALESCE((SELECT sum(c.quantity) FROM stock_cost_sale_clearing c WHERE c.company_id=$1
            AND c.root_move_id=$2 AND c.distribution_id IS NULL AND NOT c.retired),0)",
            &[&sale.company, &sale.root],
        )
        .await?;
    if left > capacity[0].try_get::<_, Decimal>(0).map_err(decode)? {
        return Err(Error::validation(
            "This invoice exceeds the open delivery and unbilled units of its sales order line.",
        ));
    }
    let pool = tx
        .query(
            "SELECT quantity,value FROM stock_cost_pool WHERE company_id=$1 AND book_id=$2
         AND product_id=$3 AND cost_site_id IS NOT DISTINCT FROM $4 FOR UPDATE",
            &[&unit.company, &unit.book, &unit.product, &unit.site],
        )
        .await?;
    let mut average = None;
    if let Some(row) = pool.first() {
        let qty: Decimal = row.try_get(0).map_err(decode)?;
        let value: Decimal = row.try_get(1).map_err(decode)?;
        if qty > Decimal::ZERO {
            average = Some(
                value
                    .max(Decimal::ZERO)
                    .checked_div(qty)
                    .ok_or_else(arithmetic)?,
            );
        }
    }
    let average = match average {
        Some(value) => value,
        None => movements::item_cost(env, tx, sale.company, sale.product).await?,
    };
    let price = |qty: Decimal| -> Result<Decimal> {
        let value = average.checked_mul(qty).ok_or_else(arithmetic)?;
        Ok(
            costing::receipt(costing::Method::MovingAverage, qty, value, None, inc)?
                .inventory_value,
        )
    };
    let mut parts = Vec::new();
    for row in tx
        .query(
            include_str!("reservations.sql"),
            &[&sale.company, &sale.root],
        )
        .await?
    {
        let lot: i64 = row.try_get(0).map_err(decode)?;
        let qty = left.min(row.try_get(1).map_err(decode)?);
        let value = if specific {
            let mut remaining = qty;
            let mut total = Decimal::ZERO;
            for layer in unit.layers(tx, qty, Some(lot)).await? {
                let take = remaining.min(layer.quantity);
                let cost = costing::return_issue(take, layer.quantity, layer.value, inc)?;
                total = total.checked_add(cost).ok_or_else(arithmetic)?;
                remaining = remaining.checked_sub(take).ok_or_else(arithmetic)?;
            }
            if !remaining.is_zero() {
                return Err(Error::validation(
                    "The reserved lot has insufficient cost layers.",
                ));
            }
            total
        } else {
            price(qty)?
        };
        parts.push(Part {
            delivery: None,
            lot: Some(lot),
            qty,
            value,
        });
        left = left.checked_sub(qty).ok_or_else(arithmetic)?;
        if left.is_zero() {
            break;
        }
    }
    if !left.is_zero() {
        parts.push(Part {
            delivery: None,
            lot: None,
            qty: left,
            value: price(left)?,
        });
    }
    Ok(parts)
}
