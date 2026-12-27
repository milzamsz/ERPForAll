// SPDX-License-Identifier: MIT OR Apache-2.0
use super::*;

struct ReturnedPart {
    original: costing::Layer,
    source_value: Decimal,
    foreign: Option<Foreign>,
    asset: i64,
    analytic: Option<i64>,
    counterpart: i64,
    grni: i64,
    purchase_line: Option<i64>,
}

/// Whether the goods of a return moved before this book started, so that it holds no entry for them.
pub(super) async fn before_book(tx: &mut Transaction, m: &Movement, book: i64) -> Result<bool> {
    let rows = tx
        .query(
            "SELECT 1 FROM stock_posting_book b JOIN res_company c ON c.id=b.company_id
             WHERE b.id=$1 AND b.company_id=$2
               AND EXISTS (SELECT 1 FROM stock_move_line l
                           WHERE l.move_id=$3 AND l.company_id=$2 AND l.membership='done' AND l.done_at IS NOT NULL
                             AND ((l.done_at AT TIME ZONE 'UTC') AT TIME ZONE COALESCE(NULLIF(c.tz,''),'UTC'))::date<b.effective_from)
               AND NOT EXISTS (SELECT 1 FROM stock_cost_distribution d WHERE d.book_id=b.id AND d.move_id=$3)",
            &[&book, &m.company, &m.origin_move],
        )
        .await?;
    Ok(!rows.is_empty())
}

/// The account that a vendor credit reduces for goods received before the book started: the one
/// account of the posted bills of their purchase line.
pub(super) async fn billed_account(
    env: &Env,
    tx: &mut Transaction,
    m: &Movement,
) -> Result<Option<i64>> {
    let registry = env.registry();
    if !registry.addons().iter().any(|a| a.name == "purchase_stock")
        || registry.model("purchase.direct.bill.line").is_none()
    {
        return Ok(None);
    }
    let rows = tx
        .query(
            "SELECT DISTINCT l.account_id FROM stock_move o
             JOIN purchase_stock_receipt_move_link k ON k.move_id=COALESCE(o.backorder_root_move_id,o.id) AND k.company_id=o.company_id
             JOIN purchase_direct_bill_line s ON s.purchase_line_id=k.purchase_line_id AND s.company_id=k.company_id
             JOIN account_move_line l ON l.id=s.bill_line_id AND l.parent_state='posted' AND l.analytic_reversal_line_id IS NULL
             WHERE o.id=$1 AND o.company_id=$2",
            &[&m.origin_move, &m.company],
        )
        .await?;
    match rows.as_slice() {
        [account] => account.try_get(0).map(Some).map_err(decode),
        _ => Ok(None),
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn post(
    env: &Env,
    tx: &mut Transaction,
    m: &Movement,
    p: &PostingProfile,
    u: Unit,
    prior: Balance,
    method: costing::Method,
    currency_id: i64,
    inc: Decimal,
    label: &str,
) -> Result<()> {
    let original = m.origin_move.ok_or_else(|| {
        Error::validation("Create the stock return from its original valued document.")
    })?;
    let customer = m.flow == Flow::CustomerReturn;
    let family = if customer { "delivery" } else { "receipt" };
    let rows = tx
        .query(
            include_str!("return_sources.sql"),
            &[
                &original, &u.company, &u.book, &u.product, &m.lot, &family, &u.site,
            ],
        )
        .await?;
    let mut remaining = m.qty;
    let mut parts = Vec::new();
    for r in rows {
        let available: Decimal = r.try_get("available").map_err(decode)?;
        let take = available.min(remaining);
        let value = costing::return_issue(
            take,
            available,
            r.try_get("remaining_value").map_err(decode)?,
            inc,
        )?;
        let cost = costing::return_issue(
            take,
            available,
            r.try_get("remaining_source_value").map_err(decode)?,
            inc,
        )?;
        let foreign = if let Some(currency) = r
            .try_get::<_, Option<i64>>("transaction_currency_id")
            .map_err(decode)?
        {
            let rounding = r.try_get("transaction_rounding").map_err(decode)?;
            Some(Foreign {
                currency,
                rounding,
                rate: r.try_get("exchange_rate").map_err(decode)?,
                amount: costing::return_issue(
                    take,
                    available,
                    r.try_get("remaining_document_amount").map_err(decode)?,
                    rounding,
                )?,
            })
        } else {
            None
        };
        let source_id = r.try_get("id").map_err(decode)?;
        let site: Option<i64> = r.try_get("cost_site_id").map_err(decode)?;
        let part = ReturnedPart {
            foreign,
            original: costing::Layer {
                source_id,
                quantity: take,
                value,
            },
            source_value: cost,
            // Goods that enter another warehouse belong on the stock account of that warehouse.
            asset: if site == u.site {
                r.try_get("asset_account_id").map_err(decode)?
            } else {
                p.asset_id
            },
            analytic: r.try_get("analytic_account_id").map_err(decode)?,
            counterpart: r.try_get("counterpart_account_id").map_err(decode)?,
            grni: r.try_get("grni_account_id").map_err(decode)?,
            purchase_line: r.try_get("purchase_line_id").map_err(decode)?,
        };
        parts.push(part);
        remaining = remaining.checked_sub(take).ok_or_else(arithmetic)?;
        if remaining.is_zero() {
            break;
        }
    }
    if !remaining.is_zero() {
        return Err(Error::validation(if customer {
            "The return is more than what is left to return from the original delivery. Check the earlier returns of that delivery and lower the quantity."
        } else {
            "The return is more than what is left to return from the original receipt in this warehouse. Return the goods from the warehouse that received them, or lower the quantity."
        }));
    }
    let first = parts
        .first()
        .ok_or_else(|| Error::invariant("A return needs a source allocation."))?;
    if parts.iter().any(|v| {
        (v.asset, v.counterpart, v.grni, v.purchase_line, v.analytic)
            != (
                first.asset,
                first.counterpart,
                first.grni,
                first.purchase_line,
                first.analytic,
            )
    }) {
        return Err(Error::validation(
            "Split the return by original accounts, cost center and purchase line.",
        ));
    }
    // The return settles its original purchase accrual. Ship interchangeable stock
    // from the current FIFO pool, or the identified lot for specific costing.
    let mut consumed = Vec::new();
    let gross = if !customer {
        let issue = deplete(tx, m, method, u, prior, inc).await?;
        consumed = issue.allocations;
        issue.value
    } else if method == costing::Method::Standard {
        let approved =
            crate::adjustment::standard_at(tx, u.company, u.book, u.product, u.site, m.date)
                .await?;
        costing::receipt(method, m.qty, Decimal::ZERO, approved, inc)?.inventory_value
    } else {
        parts.iter().try_fold(Decimal::ZERO, |a, v| {
            a.checked_add(v.original.value).ok_or_else(arithmetic)
        })?
    };
    let source = parts.iter().try_fold(Decimal::ZERO, |a, v| {
        a.checked_add(v.source_value).ok_or_else(arithmetic)
    })?;
    let mut foreign = first.foreign.map(|f| Foreign {
        amount: Decimal::ZERO,
        ..f
    });
    for part in &parts {
        match (&mut foreign, part.foreign) {
            (Some(total), Some(f))
                if (total.currency, total.rate, total.rounding)
                    == (f.currency, f.rate, f.rounding) =>
            {
                total.amount = total.amount.checked_sub(f.amount).ok_or_else(arithmetic)?;
            }
            (None, None) => {}
            _ => {
                return Err(Error::validation(
                    "Split the vendor return by its original document currency and exchange rate.",
                ));
            }
        }
    }
    let (qty, value, cost) = if customer {
        (m.qty, gross, source)
    } else {
        (-m.qty, -gross, -source)
    };
    let entries = return_balances(first.asset, first.counterpart, p.variance_id, value, cost)?;
    let mut posting = Posting {
        unit: u,
        source: m.source(
            if customer { m.to_site } else { m.from_site },
            first.purchase_line,
        ),
        date: m.date,
        event: m.flow.name(),
        method: &p.method,
        quantity: qty,
        value,
        source_value: cost,
        currency: currency_id,
        foreign,
        journal: p.journal_id,
        asset: first.asset,
        analytic: first.analytic,
        counterpart: Some(first.counterpart),
        grni: first.grni,
        voucher: None,
    };
    let id = posting.publish(env, tx, prior, p, label, &entries).await?;
    if customer && layered(method) {
        posting.open_layer(tx, id).await?;
    }
    for layer in &consumed {
        posting.consume(tx, id, layer).await?;
    }
    for part in parts {
        tx.execute("INSERT INTO stock_cost_allocation(company_id,product_id,distribution_id,source_id,kind,quantity,value,source_value,transaction_amount) VALUES($1,$2,$3,$4,'return',$5,$6,$7,$8)",&[&u.company,&u.product,&id,&part.original.source_id,&part.original.quantity,&part.original.value,&part.source_value,&part.foreign.map(|f|f.amount)]).await?;
        if customer {
            sales::on_return(tx, id, part.original, inc).await?;
            crate::adjustment::restore_allowance(
                env,
                tx,
                m.company,
                u.book,
                m.product,
                u.site,
                m.date,
                id,
                part.original.source_id,
                part.original.quantity,
                inc,
            )
            .await?;
        }
    }
    if !customer {
        crate::adjustment::release_allowance(
            env, tx, m.company, u.book, m.product, u.site, m.date, id, m.qty, prior.qty, inc,
        )
        .await?;
    }
    Ok(())
}

fn return_balances(
    asset: i64,
    counterpart: i64,
    variance_account: Option<i64>,
    inventory: Decimal,
    settlement: Decimal,
) -> Result<Vec<(i64, Decimal)>> {
    let mut entries = vec![(asset, inventory), (counterpart, -settlement)];
    let difference = settlement.checked_sub(inventory).ok_or_else(arithmetic)?;
    if !difference.is_zero() {
        let account = variance_account
            .ok_or_else(|| Error::validation("Configure the return price variance account."))?;
        entries.push((account, difference));
    }
    Ok(entries)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn supplier_return_after_original_fifo_layer_was_sold_keeps_purchase_accrual() -> Result<()> {
        let d = Decimal::from;
        let stock = costing::Layer {
            source_id: 22,
            quantity: d(2),
            value: d(160),
        };
        let issue = costing::issue(
            costing::Method::Fifo,
            d(1),
            d(2),
            d(160),
            &[stock],
            &[],
            d(1),
        )?;
        assert_eq!(issue.allocations[0].source_id, 22);
        let settlement = d(-60);
        let entries = return_balances(1, 2, Some(3), -issue.value, settlement)?;
        assert_eq!(entries, [(1, d(-80)), (2, d(60)), (3, d(20))]);
        assert!(return_balances(1, 2, None, -issue.value, settlement).is_err());
        Ok(())
    }
}
