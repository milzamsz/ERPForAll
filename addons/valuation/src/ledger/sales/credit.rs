// SPDX-License-Identifier: MIT OR Apache-2.0
//! Decide whether a physically returned unit was already billed at the return date.
//! The decision stays attached to the original cost allocation even after later invoicing.
use super::*;
use erp_addon_account::moves::AccountMove;
use erp_addon_stock::StockPicking;
use erp_sdk::Operation;

fn returned_billed_units(
    available: Decimal,
    billed: Decimal,
    returning: Decimal,
    unbilled_first: bool,
) -> Result<Decimal> {
    if returning > available || billed < Decimal::ZERO || billed > available {
        return Err(Error::validation(
            "Review the remaining delivered and billed quantities before returning these goods.",
        ));
    }
    if !unbilled_first {
        return Ok(returning.min(billed));
    }
    let unbilled = available.checked_sub(billed).ok_or_else(arithmetic)?;
    returning
        .checked_sub(returning.min(unbilled))
        .ok_or_else(arithmetic)
}

pub(in crate::ledger) async fn on_return(
    tx: &mut Transaction,
    returned: i64,
    part: costing::Layer,
    inc: Decimal,
) -> Result<()> {
    let rows = tx
        .query(
            "SELECT d.company_id,d.product_id,d.book_id,d.sale_line_id,d.sale_root_move_id,
                -d.quantity-COALESCE(r.qty,0),COALESCE(c.qty,0)-COALESCE(r.billed,0),
                COALESCE(p.return_unbilled_first,false)
         FROM stock_cost_distribution d
         JOIN stock_cost_distribution z ON z.id=$2 AND z.company_id=d.company_id
         JOIN stock_move m ON m.id=z.move_id
         JOIN stock_picking p ON p.id=m.picking_id
         LEFT JOIN LATERAL (
             SELECT sum(quantity) qty,sum(billed_quantity) billed FROM stock_cost_allocation
              WHERE source_id=d.id AND kind='return' AND distribution_id<>z.id
         ) r ON true
         LEFT JOIN LATERAL (
             SELECT sum(quantity) qty FROM stock_cost_sale_clearing
              WHERE distribution_id=d.id AND original_line_id IS NULL AND NOT retired
         ) c ON true
         WHERE d.id=$1 AND d.delivered_cogs_id IS NOT NULL",
            &[&part.source_id, &returned],
        )
        .await?;
    let Some(row) = rows.first() else {
        return Ok(());
    };
    let sale = Sale {
        company: row.try_get(0).map_err(decode)?,
        product: row.try_get(1).map_err(decode)?,
        book: row.try_get(2).map_err(decode)?,
        line: row.try_get(3).map_err(decode)?,
        root: row.try_get(4).map_err(decode)?,
    };
    sale.fence(tx).await?;
    let billed = returned_billed_units(
        row.try_get(5).map_err(decode)?,
        row.try_get(6).map_err(decode)?,
        part.quantity,
        row.try_get(7).map_err(decode)?,
    )?;
    let value = costing::cost_adjustment(part.quantity, billed, part.value, inc)?.inventory_value;
    tx.execute(
        "UPDATE stock_cost_allocation SET billed_quantity=$3,billed_value=$4
         WHERE distribution_id=$1 AND source_id=$2 AND kind='return'",
        &[&returned, &part.source_id, &billed, &value],
    )
    .await?;
    Ok(())
}

#[extend(StockPicking, addon = "valuation")]
struct ReturnCredit {
    #[field(
        boolean,
        default = false,
        copy = false,
        string = "Return unbilled units first"
    )]
    return_unbilled_first: bool,
    #[field(boolean, compute = "_compute_can_credit_return", compute_sudo = false)]
    can_credit_return: bool,
}

const TRANSFER: &str = "inventory_credit_return";

#[methods(StockPicking, addon = "valuation")]
impl ReturnCredit {
    #[compute(depends = ["state", "return_id"])]
    async fn _compute_can_credit_return(
        this: &RecordSet<StockPicking>,
        tx: &mut Transaction,
        out: &mut Assign<'_, StockPicking>,
    ) -> Result<()> {
        let ids: Vec<i64> = tx
            .query(
                "SELECT DISTINCT m.picking_id FROM stock_move m
             JOIN stock_cost_distribution d ON d.move_id=m.id AND d.event='customer_return'
             JOIN stock_cost_allocation a ON a.distribution_id=d.id AND a.kind='return'
             WHERE m.picking_id=ANY($1) AND a.billed_quantity>0",
                &[&this.ids()],
            )
            .await?
            .into_iter()
            .map(|row| row.try_get(0).map_err(decode))
            .collect::<Result<_>>()?;
        for (index, key) in this.rec_ids().iter().enumerate() {
            let available = key.as_real().is_some_and(|id| ids.contains(&id.get()));
            out.set(index, ReturnCredit::CAN_CREDIT_RETURN, available)?;
        }
        Ok(())
    }

    /// Use Accounting's normal reversal path including authorization, remaining-credit caps,
    /// taxes and the original Sales links. A return covering several invoices opens one at a time.
    #[method]
    #[rpc(effect = write)]
    async fn action_credit_return(
        this: &RecordSet<StockPicking>,
        tx: &mut Transaction,
    ) -> Result<Value> {
        let picking = this.ensure_one()?.as_records();
        picking.check_access(tx, Operation::Read).await?;
        let id = picking.int()?;
        let rows = tx
            .query(
                include_str!("credit_limits.sql"),
                &[&None::<i64>, &id, &None::<Date>],
            )
            .await?;
        for row in rows {
            let qty: Decimal = row.try_get(2).map_err(decode)?;
            if qty <= Decimal::ZERO {
                continue;
            }
            let invoice: i64 = row.try_get(0).map_err(decode)?;
            let source = picking
                .env()
                .records("account.move")?
                .browse([invoice])?
                .with_context([(TRANSFER, Value::Int(id))]);
            source.check_access(tx, Operation::Read).await?;
            return source.call(tx, "action_reverse", ()).await;
        }
        Err(Error::validation(
            "This transfer has no validated, billed returns still awaiting a credit note.",
        ))
    }
}

#[extend(AccountMove, addon = "valuation")]
struct SalesCredit {}

#[methods(AccountMove, addon = "valuation")]
impl SalesCredit {
    #[method]
    async fn _creditable_sales_items(
        this: &RecordSet<AccountMove>,
        tx: &mut Transaction,
        date: Date,
    ) -> Result<erp_sdk::ValueMap> {
        let invoice = this.ensure_one()?.as_records().int()?;
        let transfer = match this.env().context().get(TRANSFER) {
            Some(Value::Int(id)) => {
                let picking = this.env().records("stock.picking")?.browse([id])?;
                picking.check_access(tx, Operation::Read).await?;
                Some(id)
            }
            _ => None,
        };
        let mut limits = erp_sdk::ValueMap::new();
        for row in tx
            .query(
                include_str!("credit_limits.sql"),
                &[&invoice, &transfer, &date],
            )
            .await?
        {
            let id: i64 = row.try_get(1).map_err(decode)?;
            let qty: Decimal = row.try_get(2).map_err(decode)?;
            if qty.is_zero() {
                let root: i64 = row.try_get(3).map_err(decode)?;
                limits.insert("blocked_delivery".to_owned(), Value::Int(root));
            }
            limits.insert(id.to_string(), Value::Decimal(qty));
        }
        if let Some(id) = transfer {
            limits.insert("return".to_owned(), Value::Int(id));
        }
        Ok(limits)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_mixed_lot_return_distinguishes_billed_and_unbilled_units() -> Result<()> {
        let qty = Decimal::from(4);
        let billed = Decimal::from(3);
        let one = Decimal::ONE;
        assert_eq!(returned_billed_units(qty, billed, one, false)?, one);
        assert_eq!(
            returned_billed_units(qty, billed, one, true)?,
            Decimal::ZERO
        );
        assert_eq!(returned_billed_units(qty, billed, qty, true)?, billed);
        assert_eq!(
            returned_billed_units(qty, Decimal::ZERO, one, false)?,
            Decimal::ZERO
        );
        assert!(returned_billed_units(one, billed, one, false).is_err());
        Ok(())
    }
}
