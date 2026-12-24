// SPDX-License-Identifier: MIT OR Apache-2.0
use super::*;

pub(in crate::ledger) async fn match_delivery(
    env: &Env,
    tx: &mut Transaction,
    sale: Sale,
    id: i64,
    cogs: i64,
    inc: Decimal,
) -> Result<()> {
    let result = tx.query(
        "UPDATE stock_cost_distribution SET sale_line_id=$2,sale_root_move_id=$3,delivered_cogs_id=$4
         WHERE id=$1 AND event='delivery' AND company_id=$5 AND book_id=$6 AND product_id=$7
         RETURNING lot_id,-quantity,-value,journal_id,counterpart_account_id,analytic_account_id,recognition_date",
        &[&id, &sale.line, &sale.root, &cogs, &sale.company, &sale.book, &sale.product],
    ).await?;
    let row = result
        .first()
        .ok_or_else(|| Error::invariant("Missing valued delivery."))?;
    let mut delivered = Part {
        delivery: Some(id),
        lot: row.try_get(0).map_err(decode)?,
        qty: row.try_get(1).map_err(decode)?,
        value: row.try_get(2).map_err(decode)?,
    };
    let actual = Accounts {
        journal: row.try_get(3).map_err(decode)?,
        interim: row.try_get(4).map_err(decode)?,
        cogs,
        center: row.try_get(5).map_err(decode)?,
    };
    let date = row.try_get(6).map_err(decode)?;
    for pending in tx.query(
        "SELECT max(invoice_id) FILTER (WHERE original_line_id IS NULL),
                COALESCE(original_line_id,invoice_line_id),lot_id,sum(quantity),sum(value),
                interim_id,cogs_id,analytic_account_id,max(recognition_date),bool_and(book_id=$4)
           FROM stock_cost_sale_clearing
          WHERE company_id=$1 AND root_move_id=$2 AND distribution_id IS NULL AND NOT retired
          GROUP BY COALESCE(original_line_id,invoice_line_id),lot_id,interim_id,cogs_id,analytic_account_id
         HAVING sum(quantity)>0
          ORDER BY (lot_id IS NOT DISTINCT FROM $3) DESC,min(recognition_date),min(id)",
        &[&sale.company, &sale.root, &delivered.lot, &sale.book],
    ).await? {
        if pending.try_get::<_, Date>(8).map_err(decode)? > date
            || !pending.try_get::<_, bool>(9).map_err(decode)?
        {
            return Err(Error::validation(
                "The delivery must follow the invoice cost estimate in the same posting book.",
            ));
        }
        let item = Item {
            invoice: pending.try_get(0).map_err(decode)?,
            line: pending.try_get(1).map_err(decode)?,
            original: None,
        };
        let mut estimate = Part {
            delivery: None,
            lot: pending.try_get(2).map_err(decode)?,
            qty: pending.try_get(3).map_err(decode)?,
            value: pending.try_get(4).map_err(decode)?,
        };
        let old = Accounts {
            interim: pending.try_get(5).map_err(decode)?,
            cogs: pending.try_get(6).map_err(decode)?,
            center: pending.try_get(7).map_err(decode)?,
            ..actual
        };
        let qty = estimate.qty.min(delivered.qty);
        let release = estimate.take(qty, inc)?.reversed();
        let allocation = delivered.take(qty, inc)?;
        if (old.interim, old.cogs, old.center) == (actual.interim, actual.cogs, actual.center) {
            // Same policy: the journal contains just the variance, while evidence retains
            // the two independently auditable assignments (including a zero variance).
            let diff = allocation.value.checked_add(release.value).ok_or_else(arithmetic)?;
            let label = format!("Delivery cost difference · invoice #{} · delivery #{id}", item.invoice);
            let voucher = actual.post(env, tx, sale.company, date, &label, diff).await?;
            sale.record(tx, item, old, date, release, voucher).await?;
            sale.record(tx, item, actual, date, allocation, voucher).await?;
        } else {
            sale.post(env, tx, item, old, date, release).await?;
            sale.post(env, tx, item, actual, date, allocation).await?;
        }
        if delivered.qty.is_zero() {
            break;
        }
    }
    Ok(())
}

/// An adjustment has already charged the original delivery counterpart (interim).
/// Transfer the billed part to its original expense account on the adjustment date.
/// Unbilled units retain the balance and take the adjusted cost when they are billed.
pub(in crate::ledger) async fn restate(
    env: &Env,
    tx: &mut Transaction,
    adjustment: i64,
    company: i64,
    date: Date,
) -> Result<()> {
    let issues = tx
        .query(
            "SELECT d.id,d.product_id,d.book_id,d.sale_line_id,d.sale_root_move_id,d.lot_id,
                d.journal_id,d.counterpart_account_id,d.delivered_cogs_id,d.analytic_account_id,
                -d.quantity-COALESCE((SELECT sum(a.quantity) FROM stock_cost_allocation a
                    WHERE a.source_id=d.id AND a.kind='return'),0),s.amount
         FROM stock_cost_issue_restatement s
         JOIN stock_cost_distribution d ON d.id=s.distribution_id AND d.company_id=s.company_id
         WHERE s.company_id=$1 AND s.adjustment_id=$2 AND d.delivered_cogs_id IS NOT NULL
         ORDER BY d.sale_root_move_id,d.id",
            &[&company, &adjustment],
        )
        .await?;
    for row in issues {
        let id: i64 = row.try_get(0).map_err(decode)?;
        let sale = Sale {
            company,
            product: row.try_get(1).map_err(decode)?,
            book: row.try_get(2).map_err(decode)?,
            line: row.try_get(3).map_err(decode)?,
            root: row.try_get(4).map_err(decode)?,
        };
        sale.fence(tx).await?;
        let accounts = Accounts {
            journal: row.try_get(6).map_err(decode)?,
            interim: row.try_get(7).map_err(decode)?,
            cogs: row.try_get(8).map_err(decode)?,
            center: row.try_get(9).map_err(decode)?,
        };
        let mut delta = Part {
            delivery: Some(id),
            lot: row.try_get(5).map_err(decode)?,
            qty: row.try_get(10).map_err(decode)?,
            value: row.try_get(11).map_err(decode)?,
        };
        let (_, inc) = store::currency(tx, company).await?;
        for billed in tx.query(
            "SELECT max(invoice_id) FILTER (WHERE original_line_id IS NULL),
                    COALESCE(original_line_id,invoice_line_id),sum(quantity)
             FROM stock_cost_sale_clearing WHERE company_id=$1 AND distribution_id=$2 AND NOT retired
             GROUP BY COALESCE(original_line_id,invoice_line_id) HAVING sum(quantity)>0
             ORDER BY min(id)",
            &[&company,&id],
        ).await? {
            if delta.qty <= Decimal::ZERO {
                break;
            }
            let item = Item {
                invoice: billed.try_get(0).map_err(decode)?,
                line: billed.try_get(1).map_err(decode)?,
                original: None,
            };
            let qty = delta.qty.min(billed.try_get(2).map_err(decode)?);
            let mut change = delta.take(qty, inc)?;
            change.qty = Decimal::ZERO;
            if !change.value.is_zero() {
                sale.post(env, tx, item, accounts, date, change).await?;
            }
        }
    }
    Ok(())
}
