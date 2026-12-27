// SPDX-License-Identifier: MIT OR Apache-2.0
use erp_addon_base::company_calendar::business_date as today;
use erp_sdk::{prelude::*, serde_json::json};

erp_sdk::addon!(
    name = "mrp_valuation",
    exact_only = true,
    depends = ["base", "mrp", "valuation"]
);
mod charge;
use erp_sdk::Operation;
use erp_sdk::money::{ExactRatio, Increment, RoundingMode};
use std::collections::BTreeMap;
erp_sdk::model_ref!(Move = "stock.move");
erp_sdk::model_ref!(Distribution = "stock.cost.distribution");
erp_sdk::model_ref!(Production = "mrp.production");

fn db(e: impl std::error::Error + Send + Sync + 'static) -> Error {
    Error::db("Reading production costing evidence.").with_source(e)
}
fn arithmetic() -> Error {
    Error::validation("The production allocation exceeds the supported precision.")
}
fn share(amount: Decimal, numer: Decimal, denom: Decimal, inc: Decimal) -> Result<Decimal> {
    if denom <= Decimal::ZERO || numer < Decimal::ZERO {
        return Err(Error::validation(
            "Output allocation requires a positive quantity and nonnegative weight.",
        ));
    }
    Ok(ExactRatio::quotient(numer, denom)?
        .checked_mul(&ExactRatio::from_decimal(amount)?)?
        .quantize(&Increment::new(inc)?, RoundingMode::HalfAwayFromZero)?)
}
struct Output {
    key: i64,
    primary: bool,
    quantity: Decimal,
    fixed: Decimal,
    percent: Decimal,
}
/// Compute fixed outputs first, then each percentage from what the earlier ones left, and credit the exact residual to
/// the primary output. No output gets less when the total rises.
fn budgets(
    rows: &[Output],
    total: Decimal,
    inc: Decimal,
    final_cost: bool,
) -> Result<Vec<(i64, Decimal)>> {
    let mut fixed = Decimal::ZERO;
    let mut amounts = Vec::with_capacity(rows.len());
    for r in rows {
        let value = Increment::new(inc)?.quantize(
            r.fixed.checked_mul(r.quantity).ok_or_else(arithmetic)?,
            RoundingMode::HalfAwayFromZero,
        )?;
        fixed = fixed.checked_add(value).ok_or_else(arithmetic)?;
        amounts.push((r.key, value));
    }
    let pool = total.checked_sub(fixed).ok_or_else(arithmetic)?;
    if total < Decimal::ZERO || (final_cost && pool < Decimal::ZERO) {
        return Err(Error::validation(
            "Posted material and conversion costs must cover all fixed-value outputs before settlement.",
        ));
    }
    if pool < Decimal::ZERO {
        // A partial issue can fund only part of the fixed output allowance. Reserve
        // what has actually been charged so physical output need not wait for a full batch.
        let mut weight = Decimal::ZERO;
        let mut allocated = Decimal::ZERO;
        for (_, amount) in &mut amounts {
            weight = weight.checked_add(*amount).ok_or_else(arithmetic)?;
            let next = share(total, weight, fixed, inc)?;
            *amount = next.checked_sub(allocated).ok_or_else(arithmetic)?;
            allocated = next;
        }
        return Ok(amounts);
    }
    let mut percent = Decimal::ZERO;
    let mut paid = Decimal::ZERO;
    for (r, (_, v)) in rows.iter().zip(&mut amounts).filter(|(r, _)| {
        !r.primary && !r.quantity.is_zero() && r.fixed.is_zero() && !r.percent.is_zero()
    }) {
        let open = Decimal::from(100) - percent;
        percent = percent.checked_add(r.percent).ok_or_else(arithmetic)?;
        if percent > Decimal::from(100) {
            return Err(Error::validation(
                "Secondary output shares exceed 100 percent.",
            ));
        }
        *v = share(
            pool.checked_sub(paid).ok_or_else(arithmetic)?,
            r.percent,
            open,
            inc,
        )?;
        paid = paid.checked_add(*v).ok_or_else(arithmetic)?;
    }
    let primary = rows
        .iter()
        .position(|r| r.primary)
        .ok_or_else(|| Error::validation("The order has no primary output."))?;
    amounts[primary].1 = pool.checked_sub(paid).ok_or_else(arithmetic)?;
    Ok(amounts)
}

const COSTS:&str="
 SELECT COALESCE(SUM(-d.source_value + COALESCE((SELECT SUM(a.amount) FROM stock_cost_issue_restatement a
     WHERE a.distribution_id=d.id AND a.account_id=$3),0)),0),BOOL_AND(d.counterpart_account_id=$3)
 FROM mrp_event e JOIN mrp_material m ON m.id=e.material_id JOIN stock_cost_distribution d ON d.move_id=e.move_id
 WHERE e.production_id=$1 AND d.book_id=$2 AND
 (d.event='production_issue' OR (d.event='production_receipt' AND m.role='component'))";
const OUTPUTS:&str="
 SELECT m.id,m.role,m.planned_qty,m.fixed_cost,m.allocation_percent,
 COALESCE((SELECT SUM(d.quantity) FROM mrp_event e JOIN stock_cost_distribution d ON d.move_id=e.move_id
     WHERE e.material_id=m.id AND d.book_id=$2 AND d.event='production_receipt'),0)
 FROM mrp_material m WHERE m.production_id=$1 AND m.role<>'component' ORDER BY m.id";

const COMPONENTS: &str = "
 SELECT m.planned_qty,-SUM(d.quantity),
 SUM(-d.source_value + COALESCE((SELECT SUM(a.amount) FROM stock_cost_issue_restatement a
     WHERE a.distribution_id=d.id AND a.account_id=$3),0)),BOOL_AND(d.counterpart_account_id=$3)
 FROM mrp_material m JOIN mrp_event e ON e.material_id=m.id JOIN stock_cost_distribution d ON d.move_id=e.move_id
 WHERE m.production_id=$1 AND m.role='component' AND d.book_id=$2
 AND d.event IN ('production_issue','production_receipt') GROUP BY m.id ORDER BY m.id";
/// Quantity and value that each output keeps after its own rework and unbuild.
const RETAINED: &str = "
 SELECT m.id,m.role,m.planned_qty,m.fixed_cost,m.allocation_percent,COALESCE(kept.quantity,0),COALESCE(kept.value,0)
 FROM mrp_material m LEFT JOIN LATERAL (SELECT SUM(d.quantity) AS quantity,
     SUM(d.source_value - COALESCE((SELECT SUM(a.amount) FROM stock_cost_issue_restatement a
             WHERE a.distribution_id=d.id AND a.account_id=$3),0)
         + COALESCE((SELECT SUM(a.amount) FROM stock_cost_adjustment a WHERE a.receipt_id=d.id AND a.state='posted'
             AND a.kind IN ('conversion_cost','production_settlement')),0)) AS value
     FROM mrp_event e JOIN stock_cost_distribution d ON d.move_id=e.move_id
     WHERE e.material_id=m.id AND d.book_id=$2 AND d.event IN ('production_issue','production_receipt')) kept ON true
 WHERE m.production_id=$1 AND m.role<>'component' ORDER BY m.id";
/// Posted events without a cost in the book, and whether the book was running on their day.
const UNVALUED: &str = "
 SELECT e.id,e.kind,EXISTS(SELECT 1 FROM stock_move_line l JOIN res_company c ON c.id=l.company_id
     JOIN stock_posting_book own ON own.id=$2
     JOIN stock_posting_book live ON live.company_id=l.company_id AND live.purpose='primary' AND live.published
     CROSS JOIN LATERAL (SELECT ((l.done_at AT TIME ZONE 'UTC') AT TIME ZONE COALESCE(NULLIF(c.tz,''),'UTC'))::date AS day) moved
     WHERE l.move_id=e.move_id AND l.membership='done'
       AND moved.day <@ daterange(own.effective_from,own.effective_to,'[]')
       AND moved.day <@ daterange(live.effective_from,live.effective_to,'[]'))
 FROM mrp_event e WHERE e.production_id=$1 AND e.state='posted' AND e.kind IN ('produce','consume','rework','unbuild')
 AND NOT EXISTS(SELECT 1 FROM stock_cost_distribution d WHERE d.move_id=e.move_id AND d.book_id=$2
     AND d.event IN ('production_issue','production_receipt')) ORDER BY e.id";

struct Unvalued {
    event: i64,
    consumption: bool,
    covered: bool,
}
async fn unvalued(tx: &mut Transaction, order: i64, book: i64) -> Result<Vec<Unvalued>> {
    tx.query(UNVALUED, &[&order, &book])
        .await?
        .iter()
        .map(|row| {
            Ok(Unvalued {
                event: row.try_get(0).map_err(db)?,
                consumption: row.try_get::<_, &str>(1).map_err(db)? == "consume",
                covered: row.try_get(2).map_err(db)?,
            })
        })
        .collect()
}

fn unissued() -> Error {
    Error::validation(
        "Post component consumption to the order's WIP account before receiving or settling production.",
    )
}
/// Components that were issued before the book started have no cost in it. Everything else
/// needs a posted issue before output has a value.
async fn require_earlier_issue(tx: &mut Transaction, order: i64, book: i64) -> Result<()> {
    if unvalued(tx, order, book)
        .await?
        .iter()
        .any(|gap| gap.consumption && !gap.covered)
    {
        return Ok(());
    }
    Err(unissued())
}

async fn conversion(tx: &mut Transaction, order: i64, book: i64) -> Result<Decimal> {
    tx.query("SELECT COALESCE(SUM(a.amount),0) FROM mrp_event e
        JOIN stock_cost_distribution d ON d.move_id=e.move_id AND d.book_id=$2 AND d.event='production_receipt'
        JOIN stock_cost_adjustment a ON a.receipt_id=d.id AND a.kind='conversion_cost' AND a.state='posted'
        WHERE e.production_id=$1 AND e.kind='produce'",&[&order,&book]).await?[0].try_get(0).map_err(db)
}

const RECEIPTS: &str = "
 SELECT d.id,e.material_id,d.counterpart_account_id,d.quantity,
 d.source_value+COALESCE((SELECT SUM(a.amount) FROM stock_cost_adjustment a WHERE a.receipt_id=d.id
     AND a.kind IN ('production_settlement','conversion_cost') AND a.state='posted'),0),
 COALESCE(SUM(d.quantity) OVER(PARTITION BY e.material_id ORDER BY d.id ROWS BETWEEN UNBOUNDED PRECEDING AND 1 PRECEDING),0),
 d.company_id,d.product_id,d.site_id
 FROM mrp_event e JOIN stock_cost_distribution d ON d.move_id=e.move_id
 WHERE e.production_id=$1 AND e.kind='produce' AND e.state='posted' AND d.book_id=$2 AND d.event='production_receipt' ORDER BY d.id";
struct Receipt {
    id: i64,
    material: i64,
    wip: i64,
    quantity: Decimal,
    carrying: Decimal,
    before: Decimal,
    company: i64,
    product: i64,
    site: Option<i64>,
}
/// The cost that reached a finished order in one book, and the receipts that share it.
struct FinalCost {
    total: Decimal,
    increment: Decimal,
    outputs: Vec<Output>,
    receipts: Vec<Receipt>,
    /// Issues that took finished goods back into the order for rework or unbuild.
    taken_back: Vec<i64>,
}
impl FinalCost {
    /// Nothing to settle without a receipt in the book.
    async fn read(tx: &mut Transaction, order: i64, book: i64) -> Result<Option<Self>> {
        let receipts = tx
            .query(RECEIPTS, &[&order, &book])
            .await?
            .iter()
            .map(|row| {
                Ok(Receipt {
                    id: row.try_get(0).map_err(db)?,
                    material: row.try_get(1).map_err(db)?,
                    wip: row.try_get(2).map_err(db)?,
                    quantity: row.try_get(3).map_err(db)?,
                    carrying: row.try_get(4).map_err(db)?,
                    before: row.try_get(5).map_err(db)?,
                    company: row.try_get(6).map_err(db)?,
                    product: row.try_get(7).map_err(db)?,
                    site: row.try_get(8).map_err(db)?,
                })
            })
            .collect::<Result<Vec<_>>>()?;
        let Some(wip) = receipts.first().map(|receipt| receipt.wip) else {
            return Ok(None);
        };
        let basis = tx.query(COSTS, &[&order, &book, &wip]).await?;
        match basis[0].try_get::<_, Option<bool>>(1).map_err(db)? {
            Some(true) => {}
            Some(false) => return Err(unissued()),
            None => require_earlier_issue(tx, order, book).await?,
        }
        if receipts.iter().any(|receipt| receipt.wip != wip) {
            return Err(unissued());
        }
        let total = basis[0]
            .try_get::<_, Decimal>(0)
            .map_err(db)?
            .checked_add(conversion(tx, order, book).await?)
            .ok_or_else(arithmetic)?;
        let mut outputs = Vec::new();
        for row in tx.query(OUTPUTS, &[&order, &book]).await? {
            outputs.push(output(&row, 5)?);
        }
        let taken_back = tx.query("SELECT d.id FROM mrp_event e JOIN mrp_material m ON m.id=e.material_id
            JOIN stock_cost_distribution d ON d.move_id=e.move_id
            WHERE e.production_id=$1 AND m.role<>'component' AND d.book_id=$2 AND d.event='production_issue' ORDER BY d.id",&[&order,&book]).await?
            .iter().map(|row| row.try_get(0).map_err(db)).collect::<Result<Vec<_>>>()?;
        let increment = tx.query("SELECT c.rounding FROM stock_cost_distribution d JOIN res_currency c ON c.id=d.currency_id WHERE d.id=$1",&[&receipts[0].id]).await?[0].try_get(0).map_err(db)?;
        Ok(Some(Self {
            total,
            increment,
            outputs,
            receipts,
            taken_back,
        }))
    }
    /// What each receipt lacks when the order costs this much. Goods that were taken back let the
    /// cost of the order follow these amounts. Each receipt then takes its part of what the earlier
    /// ones left: such a part never falls when the cost rises, so `corrections` comes to an end.
    fn differences(&self, total: Decimal) -> Result<Vec<Decimal>> {
        let budgets = budgets(&self.outputs, total, self.increment, true)?;
        let mut given = BTreeMap::<i64, Decimal>::new();
        self.receipts
            .iter()
            .map(|receipt| {
                let (output, (_, budget)) = self
                    .outputs
                    .iter()
                    .zip(&budgets)
                    .find(|(output, _)| output.key == receipt.material)
                    .ok_or_else(|| {
                        Error::invariant("Missing production output costing evidence.")
                    })?;
                let given = given.entry(output.key).or_default();
                let (kept, units, shared) = if self.taken_back.is_empty() {
                    let units = receipt.before.checked_add(receipt.quantity);
                    (Decimal::ZERO, units, Some(output.quantity))
                } else {
                    let open = output.quantity.checked_sub(receipt.before);
                    (*given, Some(receipt.quantity), open)
                };
                let next = share(
                    budget.checked_sub(kept).ok_or_else(arithmetic)?,
                    units.ok_or_else(arithmetic)?,
                    shared.ok_or_else(arithmetic)?,
                    self.increment,
                )?
                .checked_add(kept)
                .ok_or_else(arithmetic)?;
                let value = next.checked_sub(std::mem::replace(given, next));
                value
                    .and_then(|value| value.checked_sub(receipt.carrying))
                    .ok_or_else(arithmetic)
            })
            .collect()
    }
    /// The cost of the order once these corrections of its receipts are posted. Goods that were
    /// taken back later bring their part of a correction back into the order.
    // shortcut: every approval replays all pending corrections, keep the parts of one round when
    // orders with rework reach hundreds of receipts.
    async fn total_after(
        &self,
        env: &Env,
        tx: &mut Transaction,
        amounts: &[Decimal],
    ) -> Result<Decimal> {
        let mut total = self.total;
        for (receipt, amount) in self.receipts.iter().zip(amounts) {
            if amount.is_zero() || self.taken_back.last().is_none_or(|last| *last < receipt.id) {
                continue;
            }
            let part: Decimal = env
                .records("stock.cost.distribution")?
                .browse([receipt.id])?
                .call(
                    tx,
                    "_production_returned_cost",
                    (self.taken_back.clone(), *amount, self.increment),
                )
                .await?;
            total = total.checked_add(part).ok_or_else(arithmetic)?;
        }
        Ok(total)
    }
    /// The amount that each receipt still lacks, from posted evidence only. A correction of goods
    /// that were taken back raises the cost of the order again, so this repeats until the amounts
    /// explain themselves and one approval round is enough.
    async fn corrections(
        &self,
        env: &Env,
        tx: &mut Transaction,
        prepared: Vec<Decimal>,
    ) -> Result<Vec<Decimal>> {
        // Rounding can leave a second answer one step away. Prepared amounts that explain
        // themselves stay right while their adjustments are approved one by one, in any order.
        let total = self.total_after(env, tx, &prepared).await?;
        if self
            .differences(total)
            .is_ok_and(|amounts| amounts == prepared)
        {
            return Ok(prepared);
        }
        let mut amounts = self.differences(self.total)?;
        for _ in 0..500 {
            let total = self.total_after(env, tx, &amounts).await?;
            let next = self.differences(total)?;
            if next == amounts {
                return Ok(amounts);
            }
            amounts = next;
        }
        Err(Error::user(
            "The cost of this order cannot be settled, because nearly all of its output was taken back. Receive the finished goods again or return the components, then prepare the settlement.",
        ))
    }
}
struct Pending {
    id: i64,
    amount: Decimal,
    submitted: bool,
    date: Date,
}
/// The settlement adjustments of the order that are not posted yet, by receipt.
async fn pending(tx: &mut Transaction, order: i64, book: i64) -> Result<BTreeMap<i64, Pending>> {
    let mut documents = BTreeMap::new();
    for row in tx.query("SELECT d.id,a.id,a.amount,a.state='submitted',a.date FROM mrp_event e JOIN stock_cost_distribution d ON d.move_id=e.move_id
        JOIN stock_cost_adjustment a ON a.receipt_id=d.id AND a.kind='production_settlement' AND a.state IN ('draft','submitted')
        WHERE e.production_id=$1 AND d.book_id=$2 ORDER BY a.id",&[&order,&book]).await?
    {
        let receipt: i64 = row.try_get(0).map_err(db)?;
        let document = Pending {
            id: row.try_get(1).map_err(db)?,
            amount: row.try_get(2).map_err(db)?,
            submitted: row.try_get(3).map_err(db)?,
            date: row.try_get(4).map_err(db)?,
        };
        if documents.insert(receipt, document).is_some() {
            return Err(Error::validation(format!(
                "Receipt #{receipt} has more than one open settlement adjustment. Withdraw and delete the extra one under Cost Adjustments, then prepare the settlement again."
            )));
        }
    }
    Ok(documents)
}
fn output(row: &erp_sdk::Row, quantity: usize) -> Result<Output> {
    Ok(Output {
        key: row.try_get(0).map_err(db)?,
        primary: row.try_get::<_, &str>(1).map_err(db)? == "primary",
        quantity: row.try_get(quantity).map_err(db)?,
        fixed: row.try_get(3).map_err(db)?,
        percent: row.try_get(4).map_err(db)?,
    })
}

/// The value of one more receipt while the order is open. Components are often issued in step
/// with the output, so their cost is first projected to the planned quantity. A receipt never
/// takes more than the order still has in work in progress.
async fn interim_value(
    tx: &mut Transaction,
    order: i64,
    material: i64,
    book: i64,
    wip: i64,
    quantity: Decimal,
    inc: Decimal,
) -> Result<Decimal> {
    let mut expected = conversion(tx, order, book).await?;
    let mut left = expected;
    let components = tx.query(COMPONENTS, &[&order, &book, &wip]).await?;
    if components.is_empty() {
        require_earlier_issue(tx, order, book).await?;
    }
    for row in components {
        if row.try_get::<_, Option<bool>>(3).map_err(db)? != Some(true) {
            return Err(unissued());
        }
        let cost: Decimal = row.try_get(2).map_err(db)?;
        left = left.checked_add(cost).ok_or_else(arithmetic)?;
        expected = projected(
            cost,
            row.try_get(1).map_err(db)?,
            row.try_get(0).map_err(db)?,
            inc,
        )?
        .checked_add(expected)
        .ok_or_else(arithmetic)?;
    }
    let mut outputs = Vec::new();
    let mut kept = None;
    for row in tx.query(RETAINED, &[&order, &book, &wip]).await? {
        let item = output(&row, 2)?;
        let value: Decimal = row.try_get(6).map_err(db)?;
        left = left.checked_sub(value).ok_or_else(arithmetic)?;
        if item.key == material {
            kept = Some((item.quantity, row.try_get(5).map_err(db)?, value));
        }
        outputs.push(item);
    }
    let missing = || Error::validation("No financial output is defined for this stock movement.");
    let (planned, before, value) = kept.ok_or_else(missing)?;
    let (_, budget) = budgets(&outputs, expected, inc, false)?
        .into_iter()
        .find(|(key, _)| *key == material)
        .ok_or_else(missing)?;
    Ok(next_value(budget, planned, before, value, quantity, inc)?
        .min(left)
        .max(Decimal::ZERO))
}
fn projected(cost: Decimal, issued: Decimal, planned: Decimal, inc: Decimal) -> Result<Decimal> {
    if issued > Decimal::ZERO && planned > issued {
        share(cost, planned, issued, inc)
    } else {
        Ok(cost)
    }
}
fn next_value(
    budget: Decimal,
    planned: Decimal,
    before: Decimal,
    value: Decimal,
    quantity: Decimal,
    inc: Decimal,
) -> Result<Decimal> {
    let after = before.checked_add(quantity).ok_or_else(arithmetic)?;
    let earned = share(budget, after.max(Decimal::ZERO), planned, inc)?;
    if before < Decimal::ZERO {
        // Units received before the book started went to rework: they come back at the cost
        // that the rework took out of stock.
        return share(-value, quantity.min(-before), -before, inc)?
            .checked_add(earned)
            .ok_or_else(arithmetic);
    }
    earned.checked_sub(value).ok_or_else(arithmetic)
}

#[extend(Move, addon = "mrp_valuation")]
struct OrderMove {}
#[methods(Move, addon = "mrp_valuation")]
impl OrderMove {
    #[method(override)]
    async fn _production_output_value(
        this: &RecordSet<Move>,
        tx: &mut Transaction,
        book: i64,
        wip: i64,
        quantity: Decimal,
        increment: Decimal,
        sup: Super,
    ) -> Result<Option<Decimal>> {
        let r = this.ensure_one()?.as_records();
        let rows = tx
            .query(
                "SELECT production_id,material_id,kind,original_id FROM mrp_event WHERE move_id=$1",
                &[&r.int()?],
            )
            .await?;
        let Some(row) = rows.first() else {
            return sup.call(tx, r, (book, wip, quantity, increment)).await;
        };
        let order: i64 = row.try_get(0).map_err(db)?;
        let material: i64 = row.try_get(1).map_err(db)?;
        if row.try_get::<_, &str>(2).map_err(db)? == "unbuild" {
            let original: i64 = row.try_get(3).map_err(db)?;
            let basis=tx.query("SELECT SUM(-d.source_value+COALESCE((SELECT SUM(correction.amount) FROM stock_cost_issue_restatement correction
                WHERE correction.distribution_id=d.id AND correction.account_id=$4),0)), -SUM(d.quantity)
                FROM mrp_event e JOIN stock_cost_distribution d ON d.move_id=e.move_id
                WHERE e.id=$1 AND e.production_id=$2 AND d.book_id=$3 AND d.event='production_issue' AND d.counterpart_account_id=$4",&[&original,&order,&book,&wip]).await?;
            let (Some(cost), Some(qty)) = (
                basis[0].try_get::<_, Option<Decimal>>(0).map_err(db)?,
                basis[0].try_get::<_, Option<Decimal>>(1).map_err(db)?,
            ) else {
                let earlier = unvalued(tx, order, book)
                    .await?
                    .iter()
                    .any(|gap| gap.event == original && !gap.covered);
                return Err(Error::validation(if earlier {
                    "This component was issued before the valuation book started, so the book has no cost to give back. Leave the issue as it is and add the units to stock with a physical count."
                } else {
                    "The reversed component has no matching cost history."
                }));
            };
            let prev:Decimal=tx.query("SELECT COALESCE(SUM(d.quantity),0) FROM mrp_event e JOIN stock_cost_distribution d ON d.move_id=e.move_id WHERE e.original_id=$1 AND e.kind='unbuild' AND d.book_id=$2 AND d.event='production_receipt'",&[&original,&book]).await?[0].try_get(0).map_err(db)?;
            let next = prev.checked_add(quantity).ok_or_else(arithmetic)?;
            return Ok(Some(
                share(cost, next, qty, increment)?
                    .checked_sub(share(cost, prev, qty, increment)?)
                    .ok_or_else(arithmetic)?,
            ));
        }
        interim_value(tx, order, material, book, wip, quantity, increment)
            .await
            .map(Some)
    }
}

#[extend(Distribution, addon = "mrp_valuation")]
struct OrderCost {}
#[methods(Distribution, addon = "mrp_valuation")]
impl OrderCost {
    #[method(override)]
    async fn _production_conversion_source(
        this: &RecordSet<Distribution>,
        tx: &mut Transaction,
        sup: Super,
    ) -> Result<bool> {
        let r = this.ensure_one()?.as_records();
        if !tx.query("SELECT 1 FROM stock_cost_distribution d JOIN mrp_event e ON e.move_id=d.move_id JOIN mrp_production o ON o.id=e.production_id WHERE d.id=$1 AND d.event='production_receipt' AND e.kind='produce' AND o.company_id=d.company_id AND e.state='posted'",&[&r.int()?]).await?.is_empty(){return Ok(true);}
        sup.call(tx, r, ()).await
    }
    #[method(override)]
    async fn _production_uses_order_settlement(
        this: &RecordSet<Distribution>,
        tx: &mut Transaction,
        sup: Super,
    ) -> Result<bool> {
        let r = this.ensure_one()?.as_records();
        // Serialise a late material cost with order settlement and physical completion.
        if !tx.query("SELECT o.id FROM stock_cost_distribution d JOIN mrp_event e ON e.move_id=d.move_id JOIN mrp_production o ON o.id=e.production_id WHERE d.id=$1 AND d.event='production_issue' AND o.company_id=d.company_id FOR UPDATE OF o",&[&r.int()?]).await?.is_empty(){return Ok(true);}
        sup.call(tx, r, ()).await
    }
    #[method(override)]
    async fn _production_settlement_amount(
        this: &RecordSet<Distribution>,
        tx: &mut Transaction,
        increment: Decimal,
        sup: Super,
    ) -> Result<Option<Decimal>> {
        let r = this.ensure_one()?.as_records();
        let rows=tx.query("SELECT o.id,d.book_id
            FROM stock_cost_distribution d JOIN mrp_event e ON e.move_id=d.move_id JOIN mrp_production o ON o.id=e.production_id
            WHERE d.id=$1 AND e.kind='produce' AND e.state='posted' AND d.event='production_receipt' AND o.state IN ('produced','closed') FOR UPDATE OF o",&[&r.int()?]).await?;
        let Some(row) = rows.first() else {
            return sup.call(tx, r, (increment,)).await;
        };
        let order: i64 = row.try_get(0).map_err(db)?;
        let book: i64 = row.try_get(1).map_err(db)?;
        let missing = || Error::invariant("Missing production result.");
        let cost = FinalCost::read(tx, order, book)
            .await?
            .ok_or_else(missing)?;
        let pending = pending(tx, order, book).await?;
        let prepared = cost.receipts.iter().map(|x| planned(&pending, x)).collect();
        let amounts = cost.corrections(this.env(), tx, prepared).await?;
        let index = cost
            .receipts
            .iter()
            .position(|receipt| r.ids() == [receipt.id])
            .ok_or_else(missing)?;
        Ok(Some(amounts[index]))
    }
}
fn planned(pending: &BTreeMap<i64, Pending>, receipt: &Receipt) -> Decimal {
    pending
        .get(&receipt.id)
        .map_or(Decimal::ZERO, |document| document.amount)
}
#[extend(Production, addon = "mrp_valuation")]
struct CostOrder {
    #[field(
        many2many,
        comodel = "stock.cost.adjustment",
        compute = "_compute_settlement",
        compute_sudo = false,
        groups = "account.group_account_readonly",
        string = "Settlement adjustments"
    )]
    mrp_settlement_ids: Vec<RecId>,
    #[field(
        selection,
        selection=[("none","Nothing to approve"),("draft","Draft"),("submitted","Awaiting approval")],
        compute = "_compute_settlement",
        compute_sudo = false,
        groups = "account.group_account_readonly",
        string = "Settlement"
    )]
    mrp_settlement_state: Option<Arc<str>>,
}
#[methods(Production, addon = "mrp_valuation")]
impl CostOrder {
    #[compute(depends=["state"])]
    async fn _compute_settlement(
        this: &RecordSet<Production>,
        tx: &mut Transaction,
        out: &mut Assign<'_, Production>,
    ) -> Result<()> {
        let mut orders = BTreeMap::<i64, (Vec<RecId>, &str)>::new();
        for row in tx.query(SETTLEMENTS, &[&this.ids()]).await? {
            let (ids, state) = orders
                .entry(row.try_get(2).map_err(db)?)
                .or_insert((Vec::new(), "none"));
            ids.extend(RecId::from_real(row.try_get(0).map_err(db)?));
            match row.try_get::<_, &str>(1).map_err(db)? {
                "submitted" => *state = "submitted",
                "draft" if *state == "none" => *state = "draft",
                _ => {}
            }
        }
        for (i, id) in this.rec_ids().iter().enumerate() {
            let (ids, state) = id
                .as_real()
                .and_then(|id| orders.remove(&id.get()))
                .unwrap_or((Vec::new(), "none"));
            out.set(i, Self::MRP_SETTLEMENT_IDS, ids)?;
            out.set(i, Self::MRP_SETTLEMENT_STATE, Some(state.into()))?;
        }
        Ok(())
    }
    /// Submit every prepared settlement adjustment of the order, or none of them.
    #[method]
    #[rpc(effect=write)]
    async fn action_submit_settlement(
        this: &RecordSet<Production>,
        tx: &mut Transaction,
    ) -> Result<()> {
        let r = this.ensure_one()?.as_records();
        let ids = settlements(r, tx, "draft").await?;
        run_all(r, tx, ids, "action_submit").await
    }
    #[method]
    #[rpc(effect=write)]
    async fn action_withdraw_settlement(
        this: &RecordSet<Production>,
        tx: &mut Transaction,
    ) -> Result<()> {
        let r = this.ensure_one()?.as_records();
        let ids = settlements(r, tx, "submitted").await?;
        run_all(r, tx, ids, "action_withdraw").await
    }
    #[method]
    #[rpc(effect=write)]
    async fn action_approve_settlement(
        this: &RecordSet<Production>,
        tx: &mut Transaction,
    ) -> Result<()> {
        let r = this.ensure_one()?.as_records();
        let ids = settlements(r, tx, "submitted").await?;
        run_all(r, tx, ids, "action_approve").await
    }
    #[method]
    #[rpc(effect=read)]
    async fn action_mrp_costs(this: &RecordSet<Production>, tx: &mut Transaction) -> Result<Value> {
        let r = this.ensure_one()?.as_records();
        r.check_access(tx, Operation::Read).await?;
        let ids = move_ids(r, tx).await?;
        Ok(Value::Json(Arc::new(
            json!({"name":"Order cost distributions","type":"ir.actions.act_window","res_model":"stock.cost.distribution","views":[[false,"list"],[false,"form"]],"domain":[["move_id","in",ids]],"target":"current"}),
        )))
    }
    #[method]
    #[rpc(effect=write)]
    async fn action_mrp_settle(
        this: &RecordSet<Production>,
        tx: &mut Transaction,
    ) -> Result<Value> {
        let r = this.ensure_one()?.as_records();
        r.check_access(tx, Operation::Read).await?;
        let ids = settlement(r, tx, true).await?;
        Ok(Value::Json(Arc::new(
            json!({"name":"Production cost adjustments","type":"ir.actions.act_window","res_model":"stock.cost.adjustment","views":[[false,"list"],[false,"form"]],"domain":[["id","in",ids]],"target":"current"}),
        )))
    }
    #[method(override)]
    async fn _mrp_before_cancel(
        this: &RecordSet<Production>,
        tx: &mut Transaction,
        sup: Super,
    ) -> Result<()> {
        let r = this.ensure_one()?.as_records();
        let _: () = sup.call(tx, r, ()).await?;
        if !tx
            .query(
                "SELECT 1 FROM mrp_cost_charge WHERE production_id=$1 LIMIT 1",
                &[&r.int()?],
            )
            .await?
            .is_empty()
        {
            return Err(Error::validation(
                "Conversion charges are recorded on this order. Delete them before you cancel it. An order with a posted charge has to be produced and closed.",
            ));
        }
        Ok(())
    }
    #[method(override)]
    async fn _mrp_before_close(
        this: &RecordSet<Production>,
        tx: &mut Transaction,
        sup: Super,
    ) -> Result<()> {
        let r = this.ensure_one()?.as_records();
        let _: () = sup.call(tx, r, ()).await?;
        settlement(r, tx, false).await?;
        Ok(())
    }
}

/// Take one approval step on all of these adjustments, or on none of them. Each adjustment keeps
/// its own access checks, approval request and history.
async fn run_all(
    r: &Records,
    tx: &mut Transaction,
    ids: Vec<i64>,
    step: &'static str,
) -> Result<()> {
    let documents = r.env().records("stock.cost.adjustment")?;
    tx.savepoint(async |tx| {
        for id in ids {
            documents.browse([id])?.call::<_, ()>(tx, step, ()).await?;
        }
        Ok(())
    })
    .await?;
    tx.invalidate_records(r, None).await
}

const SETTLEMENTS: &str = "SELECT a.id,a.state,e.production_id FROM mrp_event e JOIN stock_cost_distribution d ON d.move_id=e.move_id
    JOIN stock_cost_adjustment a ON a.receipt_id=d.id AND a.kind='production_settlement'
    WHERE e.production_id=ANY($1) ORDER BY a.id";
/// The settlement adjustments of one order in this state, oldest first.
async fn settlements(r: &Records, tx: &mut Transaction, state: &str) -> Result<Vec<i64>> {
    r.check_access(tx, Operation::Read).await?;
    tx.flush().await?;
    tx.query(
        "SELECT id FROM mrp_production WHERE id=$1 FOR UPDATE",
        &[&r.int()?],
    )
    .await?;
    let mut ids = Vec::new();
    for row in tx.query(SETTLEMENTS, &[&r.ids()]).await? {
        if row.try_get::<_, &str>(1).map_err(db)? == state {
            ids.push(row.try_get(0).map_err(db)?);
        }
    }
    Ok(ids)
}

async fn move_ids(r: &Records, tx: &mut Transaction) -> Result<Vec<i64>> {
    tx.query(
        "SELECT move_id FROM mrp_event WHERE production_id=$1 AND move_id IS NOT NULL ORDER BY id",
        &[&r.int()?],
    )
    .await?
    .iter()
    .map(|row| row.try_get(0).map_err(db))
    .collect()
}

async fn settlement(r: &Records, tx: &mut Transaction, prepare: bool) -> Result<Vec<i64>> {
    tx.flush().await?;
    let oid = r.int()?;
    let order = tx
        .query(
            "SELECT state FROM mrp_production WHERE id=$1 FOR UPDATE",
            &[&oid],
        )
        .await?;
    if !matches!(
        order[0].try_get::<_, &str>(0).map_err(db)?,
        "produced" | "closed"
    ) {
        return Err(Error::user(
            "Finish production before calculating the final order cost.",
        ));
    }
    if !prepare {
        let pending=tx.query("SELECT 1 FROM mrp_event e JOIN stock_cost_distribution d ON d.move_id=e.move_id JOIN stock_cost_adjustment a ON a.receipt_id=d.id WHERE e.production_id=$1 AND a.kind IN ('conversion_cost','production_settlement') AND a.state IN ('draft','submitted') LIMIT 1",&[&oid]).await?;
        if !pending.is_empty() {
            return Err(Error::user(
                "Approve outstanding conversion costs and settlement adjustments before closing.",
            ));
        }
        let missing=tx.query("SELECT 1 FROM mrp_cost_charge c WHERE c.production_id=$1 AND c.amount<>COALESCE((SELECT SUM(a.amount) FROM stock_cost_adjustment a WHERE a.mrp_charge_id=c.id AND a.state='posted'),0) LIMIT 1",&[&oid]).await?;
        if !missing.is_empty() {
            return Err(Error::user(
                "Allocate the full amount of the recorded conversion charges before closing production, or lower a charge to its posted allocations.",
            ));
        }
    }
    let adjustments = r.env().records("stock.cost.adjustment")?;
    if prepare {
        adjustments.check_access(tx, Operation::Create).await?;
        // Writing the row makes a second click that started earlier read again what this one created.
        tx.execute(
            "UPDATE mrp_production SET write_date=now() AT TIME ZONE 'UTC' WHERE id=$1",
            &[&oid],
        )
        .await?;
    }
    // A book that has ended takes no more postings, so it cannot hold the order back.
    let books=tx.query("SELECT DISTINCT b.id FROM mrp_event e JOIN stock_cost_distribution d ON d.move_id=e.move_id
        JOIN stock_posting_book b ON b.id=d.book_id JOIN res_company c ON c.id=b.company_id
        WHERE e.production_id=$1 AND d.event IN ('production_issue','production_receipt')
          AND (b.effective_to IS NULL OR b.effective_to>=(now() AT TIME ZONE COALESCE(NULLIF(c.tz,''),'UTC'))::date) ORDER BY b.id",&[&oid]).await?
        .iter().map(|row| row.try_get(0).map_err(db)).collect::<Result<Vec<i64>>>()?;
    for book in &books {
        if unvalued(tx, oid, *book)
            .await?
            .iter()
            .any(|gap| gap.covered)
        {
            return Err(Error::validation(
                "Every valuation book used on the order needs cost distributions for its posted material issues, output receipts and reversals.",
            ));
        }
    }
    let mut results = Vec::new();
    for book in books {
        let Some(cost) = FinalCost::read(tx, oid, book).await? else {
            continue;
        };
        let pending = pending(tx, oid, book).await?;
        let prepared = cost.receipts.iter().map(|x| planned(&pending, x)).collect();
        let amounts = cost.corrections(r.env(), tx, prepared).await?;
        if !prepare && amounts.iter().any(|amount| !amount.is_zero()) {
            return Err(Error::user(
                "Prepare and approve the order's cost settlement before closing.",
            ));
        }
        for (receipt, amount) in cost.receipts.iter().zip(amounts) {
            let date = today(tx, receipt.company).await?;
            if let Some(document) = pending.get(&receipt.id) {
                if document.submitted && document.amount != amount {
                    return Err(Error::user(
                        "The cost of this order changed after the settlement was submitted. Withdraw the settlement, then prepare it again.",
                    ));
                }
                let draft = adjustments.browse([document.id])?;
                if amount.is_zero() {
                    draft.unlink(tx).await?;
                    continue;
                }
                if !document.submitted && (document.amount != amount || document.date != date) {
                    draft
                        .write(
                            tx,
                            RawVals::new()
                                .set_cell("amount", Cell::Decimal(amount))
                                .set_cell("date", Cell::Date(date)),
                        )
                        .await?;
                }
                results.push(document.id);
            } else if !amount.is_zero() {
                let mut v = RawVals::new()
                    .set_cell("kind", Cell::Str("production_settlement".into()))
                    .set_cell(
                        "name",
                        Cell::Str(format!("Production #{oid} · receipt #{}", receipt.id).into()),
                    )
                    .set_cell(
                        "reason",
                        Cell::Str(
                            "Allocate the final order cost to the goods actually received.".into(),
                        ),
                    )
                    .set_cell("date", Cell::Date(date))
                    .set_cell("amount", Cell::Decimal(amount))
                    .set_cell("receipt_id", Cell::Id(receipt.id))
                    .set_cell("target_book_id", Cell::Id(book))
                    .set_cell("company_id", Cell::Id(receipt.company))
                    .set_cell("product_id", Cell::Id(receipt.product));
                if let Some(site) = receipt.site {
                    v.insert("site_id".into(), Cell::Id(site));
                }
                results.push(adjustments.create(tx, vec![v]).await?.int()?);
            }
        }
    }
    Ok(results)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn out(id: i64, primary: bool, qty: i64, fixed: i64, pc: i64) -> Output {
        Output {
            key: id,
            primary,
            quantity: qty.into(),
            fixed: fixed.into(),
            percent: pc.into(),
        }
    }
    #[test]
    fn fixed_then_percent_and_residual_conserve_the_full_batch_cost() {
        let items = [
            out(1, true, 6, 0, 0),
            out(2, false, 2, 10, 0),
            out(3, false, 1, 0, 30),
        ];
        let v = budgets(&items, 101.into(), 1.into(), true).unwrap();
        assert_eq!(v, vec![(1, 57.into()), (2, 20.into()), (3, 24.into())]);
        assert!(budgets(&items, 12.into(), 1.into(), true).is_err());
        assert_eq!(
            budgets(&items, 12.into(), 1.into(), false).unwrap(),
            vec![(1, 0.into()), (2, 12.into()), (3, 0.into())]
        );
    }
    #[test]
    fn a_higher_cost_lowers_no_receipt_of_an_order_with_rework() {
        let receipt = |id: i64, material, quantity: i64, before: i64| Receipt {
            id,
            material,
            wip: 1,
            quantity: quantity.into(),
            carrying: Decimal::ZERO,
            before: before.into(),
            company: 1,
            product: material,
            site: None,
        };
        let cost = FinalCost {
            total: Decimal::ZERO,
            increment: 1.into(),
            outputs: vec![
                out(1, true, 7, 0, 0),
                out(2, false, 1, 0, 15),
                out(3, false, 1, 0, 15),
                out(4, false, 1, 0, 30),
            ],
            receipts: vec![
                receipt(1, 1, 3, 0),
                receipt(2, 1, 2, 3),
                receipt(3, 1, 2, 5),
                receipt(4, 2, 1, 0),
                receipt(5, 3, 1, 0),
                receipt(6, 4, 1, 0),
            ],
            taken_back: vec![9],
        };
        let mut last = cost.differences(Decimal::ZERO).unwrap();
        for total in 1..=200_i64 {
            let next = cost.differences(total.into()).unwrap();
            assert_eq!(next.iter().sum::<Decimal>(), total.into());
            assert!(next.iter().zip(&last).all(|(now, then)| now >= then));
            last = next;
        }
    }
    #[test]
    fn a_receipt_takes_the_cost_of_its_units_however_the_material_was_issued() {
        let d = Decimal::from;
        let value = |cost, issued, before, held, qty| {
            let budget = projected(d(cost), d(issued), d(20), d(1)).unwrap();
            next_value(budget, d(10), d(before), d(held), d(qty), d(1)).unwrap()
        };
        // Material for five units, then for all ten. More material than planned raises the cost.
        assert_eq!(value(500, 10, 0, 0, 5), d(500));
        assert_eq!(value(1000, 20, 5, 500, 5), d(500));
        assert_eq!(value(1100, 22, 5, 500, 5), d(600));
        // Two of ten units went back for repair at their cost of 200.
        assert_eq!(value(1000, 20, 8, 800, 2), d(200));
        // Three units from before the book left stock at 90. Two of them return, then the rest.
        assert_eq!(value(0, 0, -3, -90, 2), d(60));
        assert_eq!(value(500, 10, -1, -30, 6), d(530));
    }
    #[test]
    fn partial_outputs_share_rounding_by_cumulative_quantity() {
        let a = share(10.into(), 1.into(), 3.into(), 1.into()).unwrap();
        let b = share(10.into(), 2.into(), 3.into(), 1.into()).unwrap();
        assert_eq!(
            (a, b - a, Decimal::from(10) - b),
            (3.into(), 4.into(), 3.into())
        );
    }
}
