// SPDX-License-Identifier: MIT OR Apache-2.0
//! Allowance journal, separate from the historical acquisition-cost balance.
use super::db;
use crate::accounting_evidence::EngineRow;
use crate::{costing, ledger::post_entry_with_dimension, profile::PostingProfile};
use erp_sdk::prelude::*;

#[model(name="stock.cost.allowance",table="stock_cost_allowance",description="Inventory NRV Allowance",rec_name="product_id",log_access=false,inherit=[EngineRow],
    company_access=direct(field="company_id",branch="exact",empty="deny"),
    constraints=[
        ("_source","CHECK ((distribution_id IS NULL) <> (adjustment_id IS NULL))","NRV needs one valuation source."),
        ("_measurement","UNIQUE(adjustment_id)","A measurement only updates the allowance once."),
    ],
    unique_indexes=[("_movement","(distribution_id, original_distribution_id) NULLS NOT DISTINCT WHERE distribution_id IS NOT NULL","An allocation cannot release or restore its allowance twice.")],
    indexes=[("_pool","(company_id,book_id,product_id,cost_site_id)"),("_restore","(original_distribution_id) WHERE original_distribution_id IS NOT NULL")],
)]
pub(crate) struct Allowance {
    #[field(
        many2one,
        comodel = "res.company",
        ondelete = "restrict",
        required = true
    )]
    company_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "stock.posting.book",
        ondelete = "restrict",
        required = true
    )]
    book_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "product.product",
        ondelete = "restrict",
        required = true
    )]
    product_id: Option<RecId>,
    #[field(many2one, comodel = "stock.warehouse", ondelete = "restrict")]
    cost_site_id: Option<RecId>,
    #[field(many2one, comodel = "stock.cost.distribution", ondelete = "restrict")]
    distribution_id: Option<RecId>,
    #[field(many2one, comodel = "stock.cost.distribution", ondelete = "restrict")]
    original_distribution_id: Option<RecId>,
    #[field(many2one, comodel = "stock.cost.adjustment", ondelete = "restrict")]
    adjustment_id: Option<RecId>,
    #[field(date, required = true)]
    date: Option<Date>,
    #[field(float, digits = 0, required = true)]
    quantity: Decimal,
    #[field(float, digits = 0, required = true, string = "Allowance Change")]
    amount: Decimal,
    #[field(
        many2one,
        comodel = "account.account",
        ondelete = "restrict",
        required = true
    )]
    allowance_account_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "account.account",
        ondelete = "restrict",
        required = true
    )]
    counterpart_account_id: Option<RecId>,
    #[field(many2one, comodel = "account.move", ondelete = "restrict")]
    account_move_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "account.analytic.account",
        ondelete = "restrict",
        string = "Cost Centre"
    )]
    analytic_account_id: Option<RecId>,
}

#[derive(Clone, Copy)]
pub(super) struct Pool {
    pub company: i64,
    pub book: i64,
    pub product: i64,
    pub site: Option<i64>,
}

async fn balance(tx: &mut Transaction, unit: Pool) -> Result<Option<(i64, Decimal)>> {
    let r=tx.query("SELECT allowance_account_id::bigint,SUM(amount) FROM stock_cost_allowance WHERE company_id=$1 AND book_id=$2 AND product_id=$3 AND cost_site_id IS NOT DISTINCT FROM $4 GROUP BY allowance_account_id HAVING SUM(amount)<>0", &[&unit.company,&unit.book,&unit.product,&unit.site]).await?;
    match r.as_slice() {
        [] => Ok(None),
        [b] => {
            let v: Decimal = b.try_get(1).map_err(db)?;
            if v < Decimal::ZERO {
                return Err(Error::invariant("Negative inventory valuation allowance."));
            }
            Ok(Some((b.try_get(0).map_err(db)?, v)))
        }
        _ => Err(Error::validation(
            "Reconcile the allowance accounts in this valuation unit before another inventory movement.",
        )),
    }
}

pub(crate) async fn require_unimpaired(
    tx: &mut Transaction,
    company: i64,
    book: i64,
    product: i64,
    site: Option<i64>,
) -> Result<()> {
    if balance(
        tx,
        Pool {
            company,
            book,
            product,
            site,
        },
    )
    .await?
    .is_some()
    {
        return Err(Error::validation(
            "Reconcile the NRV allowance before transferring this inventory between valuation units or changing its cost basis.",
        ));
    }
    Ok(())
}

struct Entry {
    unit: Pool,
    distribution: Option<i64>,
    original: Option<i64>,
    adjustment: Option<i64>,
    date: Date,
    qty: Decimal,
    amount: Decimal,
    allowance: i64,
    counterpart: i64,
    journal: i64,
    management: bool,
    center: Option<i64>,
}

impl Entry {
    async fn post(self, env: &Env, tx: &mut Transaction) -> Result<Option<i64>> {
        if self.allowance == self.counterpart {
            return Err(Error::validation(
                "Choose different inventory allowance and expense accounts.",
            ));
        }
        let label = if let Some(adj) = self.adjustment {
            format!("Inventory NRV · adjustment #{adj}")
        } else {
            format!(
                "Inventory NRV · distribution #{}",
                self.distribution
                    .ok_or_else(|| Error::invariant("Missing NRV source"))?
            )
        };
        let gl = if self.management {
            None
        } else {
            post_entry_with_dimension(
                env,
                tx,
                self.unit.company,
                self.journal,
                self.date,
                &label,
                &[
                    (self.counterpart, self.amount),
                    (self.allowance, -self.amount),
                ],
                self.center,
            )
            .await?
        };
        tx.execute("INSERT INTO stock_cost_allowance (company_id,book_id,product_id,cost_site_id,distribution_id,original_distribution_id,adjustment_id,date,quantity,amount,allowance_account_id,counterpart_account_id,account_move_id,analytic_account_id) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14)",
            &[&self.unit.company,&self.unit.book,&self.unit.product,&self.unit.site,&self.distribution,&self.original,&self.adjustment,&self.date,&self.qty,&self.amount,&self.allowance,&self.counterpart,&gl,&self.center]).await?;
        Ok(gl)
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn measure(
    env: &Env,
    tx: &mut Transaction,
    unit: Pool,
    doc: i64,
    date: Date,
    profile: &PostingProfile,
    gross: Decimal,
    nrv: Decimal,
    increment: Decimal,
) -> Result<(Decimal, Option<i64>)> {
    let acc = profile
        .nrv_allowance_id
        .ok_or_else(|| Error::validation("Configure the inventory NRV allowance account."))?;
    let expense = profile
        .nrv_expense_id
        .ok_or_else(|| Error::validation("Configure the inventory impairment expense account."))?;
    if [acc, expense].contains(&profile.asset_id) {
        return Err(Error::validation(
            "The inventory valuation, NRV allowance and expense accounts must be distinct.",
        ));
    }
    let mut prior = Decimal::ZERO;
    if let Some((existing, amount)) = balance(tx, unit).await? {
        if existing != acc {
            return Err(Error::validation(
                "The existing NRV allowance is on another account. Reconcile it before changing the profile.",
            ));
        }
        prior = amount;
    }
    let amount = costing::nrv_adjustment(gross, prior, nrv, increment)?;
    let gl = Entry {
        unit,
        distribution: None,
        original: None,
        adjustment: Some(doc),
        date,
        qty: Decimal::ZERO,
        amount,
        allowance: acc,
        counterpart: expense,
        journal: profile.journal_id,
        management: profile.management,
        center: profile.analytic_account_id,
    }
    .post(env, tx)
    .await?;
    Ok((-amount, gl))
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn release_allowance(
    env: &Env,
    tx: &mut Transaction,
    company: i64,
    book: i64,
    product: i64,
    site: Option<i64>,
    date: Date,
    issue_dist_id: i64,
    issue_qty: Decimal,
    pre_qty: Decimal,
    increment: Decimal,
) -> Result<()> {
    let unit = Pool {
        company,
        book,
        product,
        site,
    };
    let Some((account, allowance)) = balance(tx, unit).await? else {
        return Ok(());
    };
    let r=tx.query("SELECT -d.value,p.value-d.value,d.journal_id::bigint,d.counterpart_account_id::bigint,b.purpose='shadow',d.analytic_account_id::bigint,d.event,d.site_id FROM stock_cost_distribution d JOIN stock_posting_book b ON b.id=d.book_id JOIN stock_cost_pool p ON p.company_id=d.company_id AND p.product_id=d.product_id AND p.book_id=d.book_id AND p.cost_site_id IS NOT DISTINCT FROM d.cost_site_id WHERE d.id=$1 AND d.company_id=$2 AND d.book_id=$3 AND d.product_id=$4 AND d.cost_site_id IS NOT DISTINCT FROM $5 AND d.quantity<0",
       &[&issue_dist_id,&company,&book,&product,&site]).await?;
    let row = r
        .first()
        .ok_or_else(|| Error::invariant("Missing inventory issue for NRV release."))?;
    let issued: Decimal = row.try_get(0).map_err(db)?;
    let before: Decimal = row.try_get(1).map_err(db)?;
    if allowance > before || issue_qty > pre_qty {
        return Err(Error::invariant(
            "The NRV allowance exceeds the original stock carrying basis.",
        ));
    }
    let amount = costing::cost_adjustment(before, issued, allowance, increment)?.inventory_value;
    let counterpart = if row.try_get::<_, &str>(6).map_err(db)? == "vendor_return" {
        let site = row.try_get(7).map_err(db)?;
        crate::profile::resolve_target(env,tx,company,product,site,date,"nrv",Some(book)).await?.and_then(|p|p.nrv_expense_id)
            .ok_or_else(||Error::validation("A supplier return of impaired inventory requires the inventory impairment expense account."))?
    } else {
        row.try_get(3).map_err(db)?
    };
    Entry {
        unit,
        distribution: Some(issue_dist_id),
        original: None,
        adjustment: None,
        date,
        qty: issue_qty,
        amount: -amount,
        allowance: account,
        counterpart,
        journal: row.try_get(2).map_err(db)?,
        management: row.try_get(4).map_err(db)?,
        center: row.try_get(5).map_err(db)?,
    }
    .post(env, tx)
    .await?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn restore_allowance(
    env: &Env,
    tx: &mut Transaction,
    company: i64,
    book: i64,
    product: i64,
    site: Option<i64>,
    date: Date,
    return_distribution: i64,
    original_issue: i64,
    returned_qty: Decimal,
    increment: Decimal,
) -> Result<()> {
    let unit = Pool {
        company,
        book,
        product,
        site,
    };
    let r=tx.query("SELECT a.quantity-COALESCE(SUM(r.quantity),0),-a.amount-COALESCE(SUM(r.amount),0),a.allowance_account_id::bigint,a.counterpart_account_id::bigint,d.journal_id::bigint,b.purpose='shadow',a.analytic_account_id::bigint FROM stock_cost_allowance a JOIN stock_posting_book b ON b.id=a.book_id JOIN stock_cost_distribution d ON d.id=a.distribution_id LEFT JOIN stock_cost_allowance r ON r.original_distribution_id=a.distribution_id WHERE a.distribution_id=$1 AND a.original_distribution_id IS NULL AND a.company_id=$2 AND a.book_id=$3 AND a.product_id=$4 GROUP BY a.id,d.id,b.id",
            &[&original_issue,&company,&book,&product]).await?;
    let Some(row) = r.first() else { return Ok(()) };
    let account = row.try_get(2).map_err(db)?;
    if balance(tx, unit)
        .await?
        .is_some_and(|(acc, _)| acc != account)
    {
        return Err(Error::validation(
            "The original return allowance belongs to a different NRV account.",
        ));
    }
    let amount = costing::return_issue(
        returned_qty,
        row.try_get(0).map_err(db)?,
        row.try_get(1).map_err(db)?,
        increment,
    )?;
    require_headroom(tx, unit, amount).await?;
    Entry {
        unit,
        distribution: Some(return_distribution),
        original: Some(original_issue),
        adjustment: None,
        date,
        qty: returned_qty,
        amount,
        allowance: account,
        counterpart: row.try_get(3).map_err(db)?,
        journal: row.try_get(4).map_err(db)?,
        management: row.try_get(5).map_err(db)?,
        center: row.try_get(6).map_err(db)?,
    }
    .post(env, tx)
    .await?;
    Ok(())
}

pub(super) async fn check_cover(
    tx: &mut Transaction,
    unit: Pool,
    new_gross: Decimal,
) -> Result<()> {
    if let Some((_, amount)) = balance(tx, unit).await?
        && amount > new_gross
    {
        return Err(Error::validation(
            "Update the NRV allowance first so it remains within the adjusted stock cost.",
        ));
    }
    Ok(())
}

/// Move the original impairment with its stock between valuation sites. A changed provision
/// account reclassifies the provision once; a common account keeps its net GL balance and
/// still has a release/receipt trail by site.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn transfer_allowance(
    env: &Env,
    tx: &mut Transaction,
    company: i64,
    book: i64,
    product: i64,
    from_site: Option<i64>,
    to_site: Option<i64>,
    date: Date,
    from_dist: i64,
    to_dist: i64,
    qty: Decimal,
    pre_gross: Decimal,
    gross: Decimal,
    inc: Decimal,
    source: &PostingProfile,
    target: &PostingProfile,
) -> Result<()> {
    let from = Pool {
        company,
        book,
        product,
        site: from_site,
    };
    let to = Pool {
        site: to_site,
        ..from
    };
    let Some((from_account, available)) = balance(tx, from).await? else {
        return Ok(());
    };
    let amount = costing::cost_adjustment(pre_gross, gross, available, inc)?.inventory_value;
    if amount.is_zero() {
        return Ok(());
    }
    let to_account = target.nrv_allowance_id.ok_or_else(|| {
        Error::validation("Configure the destination warehouse's inventory NRV allowance account.")
    })?;
    if balance(tx, to)
        .await?
        .is_some_and(|(account, _)| account != to_account)
    {
        return Err(Error::validation(
            "The destination warehouse has an outstanding impairment in a different account.",
        ));
    }
    require_headroom(tx, to, amount).await?;
    let gl = if source.management {
        None
    } else {
        post_entry_with_dimension(
            env,
            tx,
            company,
            source.journal_id,
            date,
            &format!("Inventory NRV transfer #{from_dist} → #{to_dist}"),
            &[(from_account, amount), (to_account, -amount)],
            None,
        )
        .await?
    };
    for (site, distribution, original, change, provision, counter, center) in [
        (
            from_site,
            from_dist,
            None,
            -amount,
            from_account,
            to_account,
            source.analytic_account_id,
        ),
        (
            to_site,
            to_dist,
            Some(from_dist),
            amount,
            to_account,
            from_account,
            target.analytic_account_id,
        ),
    ] {
        tx.execute("INSERT INTO stock_cost_allowance (company_id,book_id,product_id,cost_site_id,distribution_id,original_distribution_id,date,quantity,amount,allowance_account_id,counterpart_account_id,account_move_id,analytic_account_id)
            VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13)",
            &[&company,&book,&product,&site,&distribution,&original,&date,&qty,&change,&provision,&counter,&gl,&center]).await?;
    }
    Ok(())
}

async fn require_headroom(tx: &mut Transaction, unit: Pool, amount: Decimal) -> Result<()> {
    let r=tx.query("SELECT p.value,COALESCE((SELECT SUM(a.amount) FROM stock_cost_allowance a WHERE a.book_id=p.book_id AND a.product_id=p.product_id AND a.cost_site_id IS NOT DISTINCT FROM p.cost_site_id),0)
        FROM stock_cost_pool p WHERE p.company_id=$1 AND p.book_id=$2 AND p.product_id=$3 AND p.cost_site_id IS NOT DISTINCT FROM $4",&[&unit.company,&unit.book,&unit.product,&unit.site]).await?;
    let dest = r.first().ok_or_else(|| {
        Error::invariant("Post the stock before restoring its impairment allowance.")
    })?;
    let gross: Decimal = dest.try_get(0).map_err(db)?;
    let existing: Decimal = dest.try_get(1).map_err(db)?;
    if super::posting::add(existing, amount)? > gross {
        return Err(Error::validation(
            "The inventory would carry more impairment than its gross cost. Review the valuation and allowance before completing the movement.",
        ));
    }
    Ok(())
}
