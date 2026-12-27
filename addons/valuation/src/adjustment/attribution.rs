// SPDX-License-Identifier: MIT OR Apache-2.0
//! Propagate an incremental receipt cost into surviving layers and actual consuming issues.
//! Replaying the marginal amount avoids changing any historical journal or purchase price.
use super::{allowance::Pool, db};
use crate::accounting_evidence::EngineRow;
use crate::costing;
use erp_sdk::prelude::*;
use std::collections::BTreeMap;

#[model(name="stock.cost.issue.restatement",table="stock_cost_issue_restatement",description="Inventory Issue Cost Adjustment",log_access=false,inherit=[EngineRow],
    rec_name="distribution_id",company_access=direct(field="company_id",branch="exact",empty="deny"),
    constraints=[("_source","UNIQUE(adjustment_id,distribution_id)","An adjustment may reprice each issue once.")],
    indexes=[("_issue","(distribution_id)")])]
pub(crate) struct IssueRestatement {
    #[field(
        many2one,
        comodel = "res.company",
        ondelete = "restrict",
        required = true
    )]
    company_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "stock.cost.adjustment",
        ondelete = "restrict",
        required = true
    )]
    adjustment_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "stock.cost.distribution",
        ondelete = "restrict",
        required = true
    )]
    distribution_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "account.account",
        ondelete = "restrict",
        required = true
    )]
    account_id: Option<RecId>,
    #[field(float, digits = 0, required = true)]
    amount: Decimal,
}
pub(super) async fn restate(
    tx: &mut Transaction,
    company: i64,
    doc: i64,
    issue: i64,
    account: i64,
    amount: Decimal,
) -> Result<()> {
    if !amount.is_zero() {
        tx.execute("INSERT INTO stock_cost_issue_restatement (company_id,adjustment_id,distribution_id,account_id,amount) VALUES ($1,$2,$3,$4,$5)",&[&company,&doc,&issue,&account,&amount]).await?;
    }
    Ok(())
}

#[derive(Default, Copy, Clone)]
struct Portion {
    qty: Decimal,
    value: Decimal,
}
impl Portion {
    fn take(&mut self, qty: Decimal, inc: Decimal) -> Result<Decimal> {
        let part = costing::cost_adjustment(self.qty, qty, self.value, inc)?.inventory_value;
        self.qty = super::posting::add(self.qty, -qty)?;
        self.value = super::posting::add(self.value, -part)?;
        Ok(part)
    }
}

struct Replay {
    pooled: bool,
    pool: Portion,
    source: i64,
    reserved_returns: Decimal,
    layers: BTreeMap<i64, Portion>,
    issues: BTreeMap<i64, (i64, Portion)>,
}
impl Replay {
    fn new(pooled: bool, source: i64, receipt: Decimal, pool_qty: Decimal, delta: Decimal) -> Self {
        Self {
            pooled,
            source,
            reserved_returns: Decimal::ZERO,
            pool: Portion {
                qty: pool_qty,
                value: delta,
            },
            layers: BTreeMap::from([(
                source,
                Portion {
                    qty: receipt,
                    value: delta,
                },
            )]),
            issues: BTreeMap::new(),
        }
    }

    // A matched supplier invoice covers the units retained from this purchase. A return
    // against another purchase, and a landed freight charge, have no such exclusion.
    fn exclude_billed_returns(&mut self, qty: Decimal) -> Result<()> {
        let layer = self
            .layers
            .get(&self.source)
            .ok_or_else(|| Error::invariant("Missing original receipt."))?;
        if qty < Decimal::ZERO || qty >= layer.qty {
            return Err(Error::validation(
                "The purchase price correction requires unreturned units on its receipt.",
            ));
        }
        self.reserved_returns = qty;
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn movement(
        &mut self,
        id: i64,
        event: &str,
        qty: Decimal,
        account: i64,
        origins: &[(String, i64, Decimal)],
        inc: Decimal,
    ) -> Result<()> {
        use super::posting::add;
        if qty < Decimal::ZERO {
            let take = -qty;
            let mut value = Decimal::ZERO;
            let excluded = if event == "vendor_return" && self.reserved_returns > Decimal::ZERO {
                origins
                    .iter()
                    .filter(|(kind, source, _)| kind == "return" && *source == self.source)
                    .try_fold(Decimal::ZERO, |total, (_, _, q)| add(total, *q))?
            } else {
                Decimal::ZERO
            };
            if take > self.pool.qty || excluded > self.reserved_returns || excluded > take {
                return Err(Error::invariant(
                    "Receipt correction history has inconsistent returned or issued quantities.",
                ));
            }
            if self.pooled {
                let eligible = add(self.pool.qty, -self.reserved_returns)?.max(Decimal::ZERO);
                let taken = add(take, -excluded)?.min(eligible);
                if taken > Decimal::ZERO {
                    value = costing::cost_adjustment(eligible, taken, self.pool.value, inc)?
                        .inventory_value;
                }
            } else {
                let mut source_excluded = excluded;
                for (_, src, n) in origins.iter().filter(|(k, _, _)| k == "consumption") {
                    if let Some(layer) = self.layers.get_mut(src) {
                        if *src == self.source {
                            if *n > layer.qty {
                                return Err(Error::invariant(
                                    "Consumed quantity exceeds the original layer.",
                                ));
                            }
                            // The purchase line identifies a commercial return. FIFO may
                            // physically supply some of those units from a replacement layer.
                            let eligible =
                                add(layer.qty, -self.reserved_returns)?.max(Decimal::ZERO);
                            let exempt = source_excluded.min(*n);
                            source_excluded = add(source_excluded, -exempt)?;
                            let taken = add(*n, -exempt)?.min(eligible);
                            if taken > Decimal::ZERO {
                                let amount =
                                    costing::cost_adjustment(eligible, taken, layer.value, inc)?
                                        .inventory_value;
                                value = add(value, amount)?;
                                layer.value = add(layer.value, -amount)?;
                            }
                            layer.qty = add(layer.qty, -*n)?;
                        } else {
                            value = add(value, layer.take(*n, inc)?)?;
                        }
                    }
                }
            }
            self.pool.value = add(self.pool.value, -value)?;
            self.pool.qty = add(self.pool.qty, -take)?;
            self.reserved_returns = add(self.reserved_returns, -excluded)?;
            if !value.is_zero() {
                self.issues
                    .insert(id, (account, Portion { qty: take, value }));
            }
        } else if qty > Decimal::ZERO {
            let mut restored = Decimal::ZERO;
            for (_, src, n) in origins.iter().filter(|(k, _, _)| k == "return") {
                if let Some((_, portion)) = self.issues.get_mut(src) {
                    restored = add(restored, portion.take(*n, inc)?)?;
                }
            }
            if !restored.is_zero() && !self.pooled {
                self.layers.insert(
                    id,
                    Portion {
                        qty,
                        value: restored,
                    },
                );
            }
            self.pool.qty = add(self.pool.qty, qty)?;
            self.pool.value = add(self.pool.value, restored)?;
        }
        Ok(())
    }
}

#[allow(clippy::too_many_arguments)]
async fn replay(
    tx: &mut Transaction,
    u: Pool,
    src: i64,
    receipt: Decimal,
    delta: Decimal,
    inc: Decimal,
    pooled: bool,
    matched_bill: bool,
    variance: i64,
) -> Result<Replay> {
    let start=tx.query("SELECT SUM(quantity) FROM stock_cost_distribution WHERE company_id=$1 AND book_id=$2 AND product_id=$3 AND cost_site_id IS NOT DISTINCT FROM $4 AND id<=$5",&[&u.company,&u.book,&u.product,&u.site,&src]).await?;
    let mut state = Replay::new(
        pooled,
        src,
        receipt,
        start[0].try_get(0).map_err(db)?,
        delta,
    );
    if matched_bill {
        let returned = tx.query("SELECT COALESCE(SUM(a.quantity),0) FROM stock_cost_allocation a JOIN stock_cost_distribution r ON r.id=a.distribution_id WHERE a.source_id=$1 AND a.kind='return' AND r.event='vendor_return' AND r.book_id=$2 AND r.company_id=$3", &[&src,&u.book,&u.company]).await?;
        state.exclude_billed_returns(returned[0].try_get(0).map_err(db)?)?;
    }
    let mut after = src;
    loop {
        let rows=tx.query("SELECT id,event,quantity,counterpart_account_id FROM stock_cost_distribution WHERE company_id=$1 AND book_id=$2 AND product_id=$3 AND cost_site_id IS NOT DISTINCT FROM $4 AND id>$5 ORDER BY id LIMIT 256",&[&u.company,&u.book,&u.product,&u.site,&after]).await?;
        if rows.is_empty() {
            break;
        }
        let ids = rows
            .iter()
            .map(|r| r.try_get::<_, i64>(0).map_err(db))
            .collect::<Result<Vec<_>>>()?;
        let mut origins = BTreeMap::<i64, Vec<(String, i64, Decimal)>>::new();
        for r in tx.query("SELECT distribution_id,kind,source_id,quantity FROM stock_cost_allocation WHERE distribution_id=ANY($1) ORDER BY distribution_id,id",&[&ids]).await?{
            origins.entry(r.try_get(0).map_err(db)?).or_default().push((r.try_get(1).map_err(db)?,r.try_get(2).map_err(db)?,r.try_get(3).map_err(db)?));
        }
        for row in rows {
            after = row.try_get(0).map_err(db)?;
            let event: String = row.try_get(1).map_err(db)?;
            let qty = row.try_get(2).map_err(db)?;
            let account = if qty >= Decimal::ZERO {
                0 // Only outgoing events can own an issue expense.
            } else if event == "vendor_return" {
                variance
            } else {
                row.try_get(3).map_err(db)?
            };
            let refs = origins.get(&after).map_or(&[][..], Vec::as_slice);
            state.movement(after, &event, qty, account, refs, inc)?;
        }
    }
    if !state.reserved_returns.is_zero() {
        return Err(Error::invariant(
            "Unresolved supplier returns in purchase price correction history.",
        ));
    }
    Ok(state)
}

/// Replay a correction of this receipt without posting it. Standard costs keep their value.
async fn preview(
    tx: &mut Transaction,
    src: i64,
    event: &str,
    delta: Decimal,
    inc: Decimal,
) -> Result<Option<Replay>> {
    use costing::Method;
    let rows = tx.query("SELECT company_id,book_id,product_id,cost_site_id,quantity,method FROM stock_cost_distribution WHERE id=$1 AND (event=$2 OR ($2='receipt' AND event='opening' AND method IN ('fifo','average')))", &[&src, &event]).await?;
    let r = rows
        .first()
        .ok_or_else(|| Error::validation("Expected a receipt for this cost correction."))?;
    let u = Pool {
        company: r.try_get(0).map_err(db)?,
        book: r.try_get(1).map_err(db)?,
        product: r.try_get(2).map_err(db)?,
        site: r.try_get(3).map_err(db)?,
    };
    let method = Method::parse(r.try_get::<_, &str>(5).map_err(db)?)?;
    if method == Method::Standard || delta.is_zero() {
        return Ok(None);
    }
    let pooled = matches!(method, Method::MovingAverage | Method::PeriodicAverage);
    let receipt = r.try_get(4).map_err(db)?;
    replay(tx, u, src, receipt, delta, inc, pooled, false, 0)
        .await
        .map(Some)
}

/// The part of a correction of this production receipt that these later issues would take.
pub(crate) async fn returned(
    tx: &mut Transaction,
    src: i64,
    issues: &[i64],
    delta: Decimal,
    inc: Decimal,
) -> Result<Decimal> {
    let Some(state) = preview(tx, src, "production_receipt", delta, inc).await? else {
        return Ok(Decimal::ZERO);
    };
    issues
        .iter()
        .filter_map(|id| state.issues.get(id))
        .try_fold(Decimal::ZERO, |sum, (_, part)| {
            super::posting::add(sum, part.value)
        })
}

pub(super) async fn estimate(
    tx: &mut Transaction,
    src: i64,
    delta: Decimal,
    inc: Decimal,
) -> Result<(Decimal, Decimal, Decimal)> {
    let Some(state) = preview(tx, src, "receipt", delta, inc).await? else {
        return Ok((Decimal::ZERO, Decimal::ZERO, Decimal::ZERO));
    };
    let ids: Vec<_> = state.issues.keys().copied().collect();
    let mut cogs = Decimal::ZERO;
    let mut interim = Decimal::ZERO;
    for row in tx
        .query(
            "SELECT d.id, to_jsonb(d)->>'delivered_cogs_id' IS NOT NULL,
                -d.quantity-coalesce((SELECT sum(a.quantity) FROM stock_cost_allocation a
                    WHERE a.source_id=d.id AND a.kind='return'),0)
             FROM stock_cost_distribution d WHERE d.id=ANY($1) AND d.event='delivery'",
            &[&ids],
        )
        .await?
    {
        let id: i64 = row.try_get(0).map_err(db)?;
        let amount = state.issues[&id].1.value;
        if !row.try_get::<_, bool>(1).map_err(db)? {
            cogs = super::posting::add(cogs, amount)?;
            continue;
        }
        // The optional sales bridge records this marker only for interim deliveries.
        // Take billed portions in settlement order to preserve per-line rounding.
        let mut retained: Decimal = row.try_get(2).map_err(db)?;
        let mut pending = amount;
        for r in tx.query("SELECT sum(quantity) FROM stock_cost_sale_clearing
            WHERE distribution_id=$1 AND NOT retired GROUP BY coalesce(original_line_id,invoice_line_id)
            HAVING sum(quantity)>0 ORDER BY min(id)", &[&id]).await? {
            if retained <= Decimal::ZERO { break; }
            let taken = retained.min(r.try_get(0).map_err(db)?);
            let part = costing::cost_adjustment(retained,taken,pending,inc)?.inventory_value;
            retained = super::posting::add(retained,-taken)?;
            pending = super::posting::add(pending,-part)?;
            cogs = super::posting::add(cogs,part)?;
        }
        interim = super::posting::add(interim, pending)?;
    }
    Ok((state.pool.value, cogs, interim))
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn propagate(
    env: &Env,
    tx: &mut Transaction,
    u: Pool,
    doc: i64,
    date: Date,
    transfer_clearing: Option<i64>,
    src: i64,
    receipt: Decimal,
    delta: Decimal,
    inc: Decimal,
    pooled: bool,
    matched_bill: bool,
    variance: i64,
) -> Result<(Decimal, Vec<(i64, Decimal)>)> {
    let state = replay(
        tx,
        u,
        src,
        receipt,
        delta,
        inc,
        pooled,
        matched_bill,
        variance,
    )
    .await?;
    let mut assigned = state.pool.value;
    let mut balances = Vec::new();
    if !pooled {
        for (id, part) in &state.layers {
            if !part.value.is_zero() && tx.execute("UPDATE stock_cost_open_layer SET value=value+$2 WHERE source_id=$1 AND quantity=$3 AND value+$2>=0",&[id,&part.value,&part.qty]).await?!=1{return Err(Error::validation("The correction does not reconcile to the remaining original cost layer."));}
        }
    }
    for (&id, &(account, part)) in &state.issues {
        if part.value.is_zero() {
            continue;
        }
        // shortcut: goods that came back to another warehouse keep the cost they returned at, and the
        // correction of these units stays with the issue. Carry it on like a transfer when needed.
        let current=tx.query("SELECT abs(d.value)+coalesce((SELECT SUM(s.amount) FROM stock_cost_issue_restatement s WHERE s.distribution_id=d.id),0)-coalesce((SELECT SUM(a.value) FROM stock_cost_allocation a JOIN stock_cost_distribution r ON r.id=a.distribution_id AND r.cost_site_id IS NOT DISTINCT FROM d.cost_site_id WHERE a.source_id=d.id AND a.kind='return'),0) FROM stock_cost_distribution d WHERE d.id=$1",&[&id]).await?;
        let base: Decimal = current[0].try_get(0).map_err(db)?;
        if super::posting::add(base, part.value)? < Decimal::ZERO {
            return Err(Error::validation(
                "The correction would produce a negative cost on a prior issue.",
            ));
        }
        let account = super::downstream::carry(
            env,
            tx,
            doc,
            id,
            date,
            part.value,
            transfer_clearing,
            account,
            inc,
        )
        .await?;
        restate(tx, u.company, doc, id, account, part.value).await?;
        balances.push((account, part.value));
        assigned = super::posting::add(assigned, part.value)?;
    }
    if assigned != delta {
        return Err(Error::invariant(
            "Receipt cost propagation failed to conserve the signed correction.",
        ));
    }
    Ok((state.pool.value, balances))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn receipt_preview_matches_fifo_and_average_issue_shares() -> Result<()> {
        let d = Decimal::from;
        for pooled in [false, true] {
            for sold in [0, 4, 10] {
                let mut state = Replay::new(pooled, 10, d(10), d(10), d(1_500_000));
                if sold > 0 {
                    state.movement(
                        11,
                        "delivery",
                        d(-sold),
                        40,
                        &[("consumption".into(), 10, d(sold))],
                        d(1),
                    )?;
                    assert_eq!(state.issues[&11].1.value, d(sold * 150_000));
                }
                assert_eq!(state.pool.value, d((10 - sold) * 150_000));
            }
        }
        Ok(())
    }

    #[test]
    fn moving_average_dilutes_late_cost_and_persists_a_partial_return() -> Result<()> {
        let d = Decimal::from;
        let mut s = Replay::new(true, 10, d(10), d(10), d(1000));
        s.movement(11, "delivery", d(-4), 40, &[], d(1))?;
        s.movement(12, "receipt", d(10), 20, &[], d(1))?;
        s.movement(13, "delivery", d(-8), 42, &[], d(1))?;
        s.movement(
            14,
            "customer_return",
            d(2),
            42,
            &[("return".into(), 13, d(2))],
            d(1),
        )?;
        assert_eq!(s.pool.value, d(375));
        assert_eq!(s.issues[&11].1.value, d(400));
        assert_eq!(s.issues[&13].1.value, d(225));
        Ok(())
    }
    #[test]
    fn matched_bill_only_reprices_the_five_retained_units() -> Result<()> {
        let d = Decimal::from;
        let back = [
            ("return".into(), 10, d(5)),
            ("consumption".into(), 10, d(5)),
        ];
        for pooled in [false, true] {
            for delta in [10, -10] {
                let mut state = Replay::new(pooled, 10, d(10), d(10), d(delta));
                state.exclude_billed_returns(d(5))?;
                state.movement(11, "vendor_return", d(-5), 48, &back, d(1))?;
                assert_eq!(state.pool.value, d(delta));
                assert!(state.issues.is_empty());
                if !pooled {
                    assert_eq!(state.layers[&10].qty, d(5));
                }
                // A freight invoice, in contrast, covers every initially transported unit.
                let mut freight = Replay::new(pooled, 10, d(10), d(10), d(delta));
                freight.movement(11, "vendor_return", d(-5), 48, &back, d(1))?;
                assert_eq!(freight.pool.value, d(delta / 2));
            }
        }
        Ok(())
    }

    #[test]
    fn an_average_cost_invoice_follows_sales_before_replacement_and_a_mixed_return() -> Result<()> {
        let d = Decimal::from;
        for pooled in [false, true] {
            let mut state = Replay::new(pooled, 10, d(10), d(10), d(10));
            state.exclude_billed_returns(d(5))?;
            // All units sold before replacement stock is used to fulfil the vendor return.
            state.movement(
                11,
                "delivery",
                d(-10),
                40,
                &[("consumption".into(), 10, d(10))],
                d(1),
            )?;
            state.movement(12, "receipt", d(8), 0, &[], d(1))?;
            state.movement(
                13,
                "vendor_return",
                d(-6),
                48,
                &[
                    ("return".into(), 10, d(5)),
                    ("return".into(), 12, d(1)),
                    ("consumption".into(), 12, d(6)),
                ],
                d(1),
            )?;
            assert_eq!(state.pool.qty, d(2));
            assert_eq!(state.pool.value, d(0));
            assert_eq!(state.issues[&11].1.value, d(10));
            assert!(!state.issues.contains_key(&13));
            assert_eq!(state.reserved_returns, d(0));
        }
        Ok(())
    }

    #[test]
    fn fifo_reprices_retained_units_split_between_inventory_and_an_earlier_sale() -> Result<()> {
        let d = Decimal::from;
        let mut state = Replay::new(false, 10, d(10), d(12), d(10));
        state.exclude_billed_returns(d(5))?;
        state.movement(
            11,
            "delivery",
            d(-2),
            40,
            &[("consumption".into(), 10, d(2))],
            d(1),
        )?;
        state.movement(
            12,
            "vendor_return",
            d(-6),
            48,
            &[
                ("return".into(), 10, d(5)),
                ("consumption".into(), 10, d(5)),
                ("return".into(), 9, d(1)),
                ("consumption".into(), 9, d(1)),
            ],
            d(1),
        )?;
        assert_eq!(state.layers[&10].qty, d(3));
        assert_eq!(state.pool.value, d(6));
        assert_eq!(state.issues[&11].1.value, d(4));
        assert!(!state.issues.contains_key(&12));
        Ok(())
    }
    #[test]
    fn fifo_follows_allocations_across_an_original_customer_return() -> Result<()> {
        let d = Decimal::from;
        let mut s = Replay::new(false, 10, d(10), d(20), d(1000));
        s.movement(
            11,
            "delivery",
            d(-8),
            40,
            &[
                ("consumption".into(), 9, d(4)),
                ("consumption".into(), 10, d(4)),
            ],
            d(1),
        )?;
        s.movement(
            12,
            "customer_return",
            d(2),
            40,
            &[("return".into(), 11, d(2))],
            d(1),
        )?;
        s.movement(
            13,
            "delivery",
            d(-1),
            40,
            &[("consumption".into(), 12, d(1))],
            d(1),
        )?;
        assert_eq!(s.pool.value, d(650));
        assert_eq!(s.layers[&10].value, d(600));
        assert_eq!(s.layers[&12].value, d(50));
        Ok(())
    }
}
