// SPDX-License-Identifier: MIT OR Apache-2.0
//! Dated cost recognition for Sales deliveries. Never change revenue, tax or a closed invoice.
//! A dispatch moves stock to interim. An invoice moves its allocated cost to expense.
//! When invoiced first, replace only the delivered slice of the estimate on the dispatch date.
use super::{store::Unit, *};

mod credit;
mod documents;
mod lots;
mod models;
mod settlement;

pub(super) use credit::on_return;
pub(crate) use documents::invoice;
pub(super) use settlement::{match_delivery, restate};

#[derive(Copy, Clone)]
pub(super) struct Sale {
    company: i64,
    product: i64,
    book: i64,
    line: i64,
    root: i64,
}

#[derive(Copy, Clone)]
struct Item {
    invoice: i64,
    line: i64,
    original: Option<i64>,
}

#[derive(Copy, Clone)]
struct Accounts {
    journal: i64,
    interim: i64,
    cogs: i64,
    center: Option<i64>,
}

#[derive(Copy, Clone)]
struct Part {
    delivery: Option<i64>,
    lot: Option<i64>,
    qty: Decimal,
    value: Decimal,
}

impl Part {
    /// Split the remaining quantity and remaining money together, including final rounding.
    fn take(&mut self, qty: Decimal, increment: Decimal) -> Result<Self> {
        let split = costing::cost_adjustment(self.qty, qty, self.value, increment)?;
        self.qty = self.qty.checked_sub(qty).ok_or_else(arithmetic)?;
        self.value = split.consumed_value;
        Ok(Self {
            qty,
            value: split.inventory_value,
            ..*self
        })
    }

    fn reversed(self) -> Self {
        Self {
            qty: -self.qty,
            value: -self.value,
            ..self
        }
    }
}

fn installed(env: &Env) -> bool {
    env.registry()
        .model("sale.stock.delivery.move.link")
        .is_some()
}

impl Sale {
    /// The transaction runs at repeatable read. An advisory lock alone cannot refresh a stale
    /// snapshot. Touch the same durable source on every claim or stock transition, so a second
    /// writer retries with fresh delivered, returned and invoiced totals.
    async fn fence(self, tx: &mut Transaction) -> Result<()> {
        let count = tx
            .execute(
                "UPDATE sale_stock_delivery_move_link SET move_id=move_id
             WHERE company_id=$1 AND sale_line_id=$2 AND move_id=$3",
                &[&self.company, &self.line, &self.root],
            )
            .await?;
        if count != 1 {
            return Err(Error::conflict(
                "The sales delivery changed. Retry posting.",
            ));
        }
        Ok(())
    }

    /// Finish the whole existing order item under its previous policy. In particular, a new
    /// invoice may not expense a pre-cutover delivery a second time.
    async fn legacy(self, tx: &mut Transaction) -> Result<bool> {
        let rows = tx
            .query(
                include_str!("sales/legacy.sql"),
                &[&self.company, &self.book, &self.root, &self.line],
            )
            .await?;
        Ok(!rows.is_empty())
    }

    async fn record(
        self,
        tx: &mut Transaction,
        item: Item,
        accounts: Accounts,
        date: Date,
        part: Part,
        voucher: Option<i64>,
    ) -> Result<()> {
        tx.execute(
            "INSERT INTO stock_cost_sale_clearing
             (company_id,book_id,product_id,root_move_id,sale_line_id,invoice_id,invoice_line_id,
              original_line_id,distribution_id,lot_id,interim_id,cogs_id,analytic_account_id,
              journal_id,account_move_id,recognition_date,quantity,value,retired,return_id)
             VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16,$17,$18,false,
                     CASE WHEN $8::bigint IS NOT NULL THEN
                     (SELECT delivery_return_id FROM account_move_line WHERE id=$7) END)",
            &[
                &self.company,
                &self.book,
                &self.product,
                &self.root,
                &self.line,
                &item.invoice,
                &item.line,
                &item.original,
                &part.delivery,
                &part.lot,
                &accounts.interim,
                &accounts.cogs,
                &accounts.center,
                &accounts.journal,
                &voucher,
                &date,
                &part.qty,
                &part.value,
            ],
        )
        .await?;
        Ok(())
    }

    async fn post(
        self,
        env: &Env,
        tx: &mut Transaction,
        item: Item,
        accounts: Accounts,
        date: Date,
        part: Part,
    ) -> Result<()> {
        let label = format!(
            "Sales cost · invoice #{} · item #{}",
            item.invoice, item.line
        );
        let voucher = accounts
            .post(env, tx, self.company, date, &label, part.value)
            .await?;
        self.record(tx, item, accounts, date, part, voucher).await
    }
}

impl Accounts {
    async fn post(
        self,
        env: &Env,
        tx: &mut Transaction,
        company: i64,
        date: Date,
        label: &str,
        amount: Decimal,
    ) -> Result<Option<i64>> {
        if self.cogs == self.interim {
            return Err(Error::validation(
                "Use distinct COGS and delivered interim accounts.",
            ));
        }
        post_entry_with_dimension(
            env,
            tx,
            company,
            self.journal,
            date,
            label,
            &[(self.cogs, amount), (self.interim, -amount)],
            self.center,
        )
        .await
    }
}

pub(super) async fn delivery_source(
    env: &Env,
    tx: &mut Transaction,
    unit: Unit,
    movement: i64,
    deferred: bool,
) -> Result<Option<Sale>> {
    if !installed(env) {
        return Ok(None);
    }
    let rows = tx.query(
        "SELECT k.sale_line_id,k.move_id
         FROM stock_move m JOIN sale_stock_delivery_move_link k
           ON k.move_id=COALESCE(m.backorder_root_move_id,m.id) AND k.company_id=m.company_id
         JOIN sale_order_line s ON s.id=k.sale_line_id AND s.company_id=m.company_id
         WHERE m.id=$1 AND m.company_id=$2 AND m.product_id=$3 AND NOT COALESCE(s.is_downpayment,false)",
        &[&movement, &unit.company, &unit.product],
    ).await?;
    let Some(row) = rows.first() else {
        return Ok(None);
    };
    let sale = Sale {
        company: unit.company,
        product: unit.product,
        book: unit.book,
        line: row.try_get(0).map_err(decode)?,
        root: row.try_get(1).map_err(decode)?,
    };
    sale.fence(tx).await?;
    if !deferred {
        if !tx
            .query(
                "SELECT 1 FROM stock_cost_sale_clearing WHERE company_id=$1 AND root_move_id=$2
             AND NOT retired AND distribution_id IS NULL HAVING sum(quantity)>0",
                &[&sale.company, &sale.root],
            )
            .await?
            .is_empty()
        {
            return Err(Error::validation(
                "The delivery date falls outside the invoiced order's interim posting policy.",
            ));
        }
        return Ok(None);
    }
    Ok((!sale.legacy(tx).await?).then_some(sale))
}

/// Only the accounting reset workflow can retire a clearing. Preserve both journal IDs and the
/// full original allocations, but release the units so a corrected invoice can claim them anew.
pub(crate) async fn reset(invoices: &Records, tx: &mut Transaction) -> Result<()> {
    let ids = invoices.ids();
    let rows = tx.query(
        "SELECT id,company_id,book_id,product_id,sale_line_id,root_move_id,journal_id,interim_id,
                cogs_id,analytic_account_id,recognition_date,value,invoice_id
           FROM stock_cost_sale_clearing WHERE invoice_id=ANY($1) AND NOT retired
          ORDER BY company_id,product_id,root_move_id,id FOR UPDATE",
        &[&ids],
    ).await?;
    for row in rows {
        let id: i64 = row.try_get(0).map_err(decode)?;
        let sale = Sale {
            company: row.try_get(1).map_err(decode)?,
            book: row.try_get(2).map_err(decode)?,
            product: row.try_get(3).map_err(decode)?,
            line: row.try_get(4).map_err(decode)?,
            root: row.try_get(5).map_err(decode)?,
        };
        let accounts = Accounts {
            journal: row.try_get(6).map_err(decode)?,
            interim: row.try_get(7).map_err(decode)?,
            cogs: row.try_get(8).map_err(decode)?,
            center: row.try_get(9).map_err(decode)?,
        };
        let date: Date = row.try_get(10).map_err(decode)?;
        let value: Decimal = row.try_get(11).map_err(decode)?;
        let invoice: i64 = row.try_get(12).map_err(decode)?;
        lock_product(tx, sale.company, sale.product).await?;
        sale.fence(tx).await?;
        let label = format!("Reverse sales cost · invoice #{invoice} · allocation #{id}");
        let voucher = accounts
            .post(invoices.env(), tx, sale.company, date, &label, -value)
            .await?;
        tx.execute(
            "UPDATE stock_cost_sale_clearing SET retired=true,reversal_id=$2 WHERE id=$1",
            &[&id, &voucher],
        )
        .await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests;
