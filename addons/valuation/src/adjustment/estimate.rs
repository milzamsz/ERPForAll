// SPDX-License-Identifier: MIT OR Apache-2.0
//! The document freezes an estimate when computed. Approval reads the ledger again.
use super::{attribution, db, posting::add};
use erp_sdk::prelude::*;
use std::collections::BTreeMap;

#[derive(Default)]
struct Split {
    cost: Decimal,
    inventory: Decimal,
    cogs: Decimal,
    interim: Decimal,
}

impl Split {
    fn accumulate(
        &mut self,
        cost: Decimal,
        inventory: Decimal,
        cogs: Decimal,
        interim: Decimal,
    ) -> Result<()> {
        self.cost = add(self.cost, cost)?;
        self.inventory = add(self.inventory, inventory)?;
        self.interim = add(self.interim, interim)?;
        self.cogs = add(self.cogs, cogs)?;
        Ok(())
    }

    fn label(&self) -> Result<String> {
        let other = add(
            add(add(self.cost, -self.inventory)?, -self.cogs)?,
            -self.interim,
        )?;
        Ok(format!(
            "Cost {} · Inventory {} · COGS {} · Delivered interim {} · Other {other}",
            self.cost, self.inventory, self.cogs, self.interim
        ))
    }
}

pub(super) async fn request(tx: &mut Transaction, id: i64) -> Result<Option<String>> {
    let rows=tx.query("SELECT a.receipt_id,a.amount,c.rounding FROM stock_cost_adjustment a
        JOIN stock_cost_distribution d ON d.id=a.receipt_id AND d.company_id=a.company_id AND d.product_id=a.product_id
        JOIN res_currency c ON c.id=d.currency_id
        WHERE a.id=$1 AND a.kind='landed_cost' AND a.state='submitted' AND (d.event='receipt' OR (d.event='opening' AND d.method IN ('fifo','average')))", &[&id]).await?;
    let Some(row) = rows.first() else {
        return Ok(None);
    };
    let cost = row.try_get(1).map_err(db)?;
    let (inventory, cogs, interim) = attribution::estimate(
        tx,
        row.try_get(0).map_err(db)?,
        cost,
        row.try_get(2).map_err(db)?,
    )
    .await?;
    Ok(Some(
        Split {
            cost,
            inventory,
            cogs,
            interim,
        }
        .label()?,
    ))
}

pub(super) async fn document(tx: &mut Transaction, id: i64) -> Result<Option<String>> {
    let rows=tx.query("SELECT a.move_id,a.product_id,a.quantity,a.additional_landed_cost,m.picking_id,c.rounding
        FROM stock_landed_cost lc JOIN stock_valuation_adjustment_lines a ON a.cost_id=lc.id
        JOIN stock_move m ON m.id=a.move_id AND m.company_id=lc.company_id
        JOIN res_currency c ON c.id=lc.currency_id
        WHERE lc.id=$1 ORDER BY a.product_id,a.move_id,a.cost_line_id", &[&id]).await?;
    let mut items = BTreeMap::<(i64, i64), Split>::new();
    let mut total = Split::default();
    for row in rows {
        let movement: i64 = row.try_get(0).map_err(db)?;
        let product: i64 = row.try_get(1).map_err(db)?;
        let mut qty: Decimal = row.try_get(2).map_err(db)?;
        let mut cost: Decimal = row.try_get(3).map_err(db)?;
        let receipt: i64 = row.try_get(4).map_err(db)?;
        let inc: Decimal = row.try_get(5).map_err(db)?;
        // Allocate each charge separately in the same order and increment as prepare().
        let sources=tx.query("SELECT d.id,d.quantity FROM stock_landed_cost lc
            JOIN stock_cost_distribution d ON d.company_id=lc.company_id AND d.recognition_date<=lc.date
            JOIN stock_posting_book b ON b.id=d.book_id AND b.company_id=lc.company_id
            WHERE lc.id=$1 AND d.move_id=$2 AND d.product_id=$3 AND d.event='receipt'
            AND b.published AND b.purpose='primary' AND b.effective_from<=lc.date
            AND (b.effective_to IS NULL OR b.effective_to>=lc.date) ORDER BY d.id", &[&id,&movement,&product]).await?;
        if sources.is_empty() {
            return Ok(None);
        }
        let item = items.entry((receipt, product)).or_default();
        for src in sources {
            let n: Decimal = src.try_get(1).map_err(db)?;
            let part = crate::costing::cost_adjustment(qty, n, cost, inc)?.inventory_value;
            qty = add(qty, -n)?;
            cost = add(cost, -part)?;
            let (inventory, cogs, interim) =
                attribution::estimate(tx, src.try_get(0).map_err(db)?, part, inc).await?;
            item.accumulate(part, inventory, cogs, interim)?;
            total.accumulate(part, inventory, cogs, interim)?;
        }
        if !qty.is_zero() || !cost.is_zero() {
            return Err(Error::validation(
                "Receipt quantities changed. Recompute landed costs.",
            ));
        }
    }
    if items.is_empty() {
        return Ok(None);
    }
    let mut lines = Vec::new();
    for ((receipt, product), item) in items {
        lines.push(format!(
            "Receipt #{receipt} · Product #{product} · {}",
            item.label()?
        ));
    }
    lines.push(format!("Total · {}", total.label()?));
    Ok(Some(lines.join("\n")))
}
