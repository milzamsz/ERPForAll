// SPDX-License-Identifier: MIT OR Apache-2.0
//! Prepare an auditable receipt-cost correction once the purchased units are matched.
//! A difference caused solely by missing goods or an outstanding invoice stays open in GRNI.
use super::{BillClearing, db};
use crate::ledger;
use erp_addon_account::smart_buttons::{domain_window, leaf};
use erp_sdk::{
    Operation,
    money::{ExactRatio, Increment, RoundingMode},
    prelude::*,
};

erp_sdk::model_ref!(Evidence = "stock.cost.ledger.row");

#[model(inherit=[Evidence],name="stock.cost.bill.variance",description="Purchase price difference",rec_name="adjustment_id",log_access=false,
    company_access=direct(field="company_id",branch="exact",empty="deny"),
    constraints=[("_source","UNIQUE(adjustment_id)","The cost correction already has a purchase source."),
                 ("_revision_receipt","UNIQUE(company_id,purchase_line_id,source_revision,receipt_id)","The matched receipt already has a correction for this revision.")],
    indexes=[("_purchase","(company_id,purchase_line_id)")])]
struct Variance {
    #[field(
        many2one,
        comodel = "res.company",
        ondelete = "restrict",
        required = true
    )]
    company_id: Option<RecId>,
    #[field(bigint, required = true)]
    purchase_line_id: erp_sdk::BigInt,
    #[field(bigint, required = true)]
    source_revision: erp_sdk::BigInt,
    #[field(
        many2one,
        comodel = "stock.cost.distribution",
        ondelete = "restrict",
        required = true
    )]
    receipt_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "stock.cost.adjustment",
        ondelete = "restrict",
        required = true
    )]
    adjustment_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "stock.cost.bill.clearing",
        ondelete = "restrict",
        required = true
    )]
    bill_clearing_id: Option<RecId>,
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
// Writing a PO-specific row makes an obsolete REPEATABLE READ snapshot conflict in
// PostgreSQL. An advisory lock alone serializes writers, but cannot refresh their snapshots.
#[model(inherit=[Evidence],name="stock.cost.match.revision",description="Inventory purchase matching revision",rec_name="id",log_access=false,
    company_access=direct(field="company_id",branch="exact",empty="deny"),
    constraints=[("_source","UNIQUE(company_id,purchase_line_id)","A purchase source has one matching revision.")])]
struct MatchRevision {
    #[field(
        many2one,
        comodel = "res.company",
        ondelete = "restrict",
        required = true
    )]
    company_id: Option<RecId>,
    #[field(bigint, required = true)]
    purchase_line_id: erp_sdk::BigInt,
    #[field(bigint, required = true)]
    revision: erp_sdk::BigInt,
}

async fn revision(tx: &mut Transaction, company: i64, po: i64, changed: bool) -> Result<i64> {
    let increment = i64::from(changed);
    let row = tx
        .query(
            "INSERT INTO stock_cost_match_revision (company_id,purchase_line_id,revision)
        VALUES ($1,$2,$3) ON CONFLICT (company_id,purchase_line_id) DO UPDATE
        SET revision=stock_cost_match_revision.revision+EXCLUDED.revision RETURNING revision",
            &[&company, &po, &increment],
        )
        .await?;
    row[0].try_get(0).map_err(db)
}

pub(crate) async fn touch_source(tx: &mut Transaction, company: i64, po: i64) -> Result<()> {
    revision(tx, company, po, true).await.map(|_| ())
}

fn require_current(reviewed: i64, current: i64) -> Result<()> {
    if reviewed != current {
        return Err(Error::validation(
            "The purchase receipts or posted bills changed after review. Review the price difference again before approving it.",
        ));
    }
    Ok(())
}

pub(crate) async fn check_variance_source(tx: &mut Transaction, adjustment: i64) -> Result<()> {
    let rows = tx.query("SELECT company_id,purchase_line_id,source_revision FROM stock_cost_bill_variance WHERE adjustment_id=$1",&[&adjustment]).await?;
    if let Some(row) = rows.first() {
        let current = revision(
            tx,
            row.try_get(0).map_err(db)?,
            row.try_get(1).map_err(db)?,
            false,
        )
        .await?;
        require_current(row.try_get(2).map_err(db)?, current)?;
    }
    Ok(())
}

pub(crate) async fn variance_account(tx: &mut Transaction, adjustment: i64) -> Result<Option<i64>> {
    tx.query(
        "SELECT account_id FROM stock_cost_bill_variance WHERE adjustment_id=$1",
        &[&adjustment],
    )
    .await?
    .first()
    .map(|row| row.try_get(0).map_err(db))
    .transpose()
}
fn difference_error() -> Error {
    Error::validation("The inventory price difference exceeds the supported decimal precision.")
}
fn prorate(quantities: &[Decimal], amount: Decimal, rounding: Decimal) -> Result<Vec<Decimal>> {
    let increment = Increment::new(rounding)?;
    let mut remaining = quantities.iter().try_fold(Decimal::ZERO, |a, &q| {
        if q <= Decimal::ZERO {
            return Err(Error::validation(
                "The net receipt quantity must be positive.",
            ));
        }
        a.checked_add(q).ok_or_else(difference_error)
    })?;
    let mut value = amount;
    let mut parts = Vec::with_capacity(quantities.len());
    for &q in quantities {
        let part = if q == remaining {
            value
        } else {
            ExactRatio::quotient(q, remaining)?
                .checked_mul(&ExactRatio::from_decimal(value)?)?
                .quantize(&increment, RoundingMode::HalfAwayFromZero)?
        };
        parts.push(part);
        value = value.checked_sub(part).ok_or_else(difference_error)?;
        remaining = remaining.checked_sub(q).ok_or_else(difference_error)?;
    }
    if !value.is_zero() {
        return Err(Error::validation(
            "No remaining receipt can absorb this price difference.",
        ));
    }
    Ok(parts)
}

#[methods(BillClearing, addon = "valuation")]
impl BillClearing {
    #[method]
    #[rpc(effect=write)]
    async fn action_review_difference(
        this: &RecordSet<BillClearing>,
        tx: &mut Transaction,
    ) -> Result<Value> {
        let records = this.as_records();
        records.check_access(tx, Operation::Read).await?;
        let id = records.int()?;
        let env = this.env();
        if !tx.has_group(env, "account.group_account_manager").await? {
            return Err(Error::access(
                "An accounting manager must review purchase price differences.",
            ));
        }
        let row=tx.query("SELECT b.company_id,b.product_id,b.purchase_line_id,b.account_id,c.rounding FROM stock_cost_bill_clearing b JOIN res_company co ON co.id=b.company_id JOIN res_currency c ON c.id=co.currency_id WHERE b.id=$1",&[&id]).await?;
        let row = row
            .first()
            .ok_or_else(|| Error::missing("Purchase bill clearing no longer exists."))?;
        let company: i64 = row.try_get(0).map_err(db)?;
        let product: i64 = row.try_get(1).map_err(db)?;
        let po: i64 = row.try_get(2).map_err(db)?;
        let account: i64 = row.try_get(3).map_err(db)?;
        let rounding: Decimal = row.try_get(4).map_err(db)?;
        ledger::lock_product(tx, company, product).await?;
        let current_revision = revision(tx, company, po, false).await?;
        let obsolete = tx.query("UPDATE stock_cost_adjustment a SET state='superseded'
             FROM stock_cost_bill_variance v WHERE a.id=v.adjustment_id AND v.company_id=$1
             AND v.purchase_line_id=$2 AND v.source_revision<>$3 AND a.state IN ('draft','submitted')
             RETURNING a.id", &[&company,&po,&current_revision]).await?
                 .iter().map(|r| r.try_get::<_,i64>(0).map_err(db)).collect::<Result<Vec<_>>>()?;
        if !obsolete.is_empty() {
            let records = env
                .records("stock.cost.adjustment")?
                .browse(obsolete.iter().copied())?;
            tx.invalidate_records(&records, Some(&["state"])).await?;
            for &old in &obsolete {
                crate::reviews::cancel_for(
                    tx,
                    &env.records("stock.cost.adjustment")?.browse([old])?,
                    "Superseded by a revised purchase price difference",
                )
                .await?;
            }
        }
        let bills=tx.query("SELECT sum(quantity),sum(value),min(account_id),max(account_id),max(recognition_date) FROM stock_cost_bill_clearing WHERE company_id=$1 AND purchase_line_id=$2",&[&company,&po]).await?;
        let billed: Decimal = bills[0].try_get(0).map_err(db)?;
        let bill_value: Decimal = bills[0].try_get(1).map_err(db)?;
        if bills[0].try_get::<_, i64>(2).map_err(db)? != account
            || bills[0].try_get::<_, i64>(3).map_err(db)? != account
        {
            return Err(Error::validation(
                "Reconcile each original clearing account separately.",
            ));
        }
        let mut date = env.context_today()?.max(bills[0].try_get(4).map_err(db)?);
        let mut corrected = Decimal::ZERO;
        let mut drafts = Vec::new();
        let mut corrections = std::collections::BTreeMap::<i64, Decimal>::new();
        for r in tx.query("SELECT a.id,a.state,v.amount,v.receipt_id::int8 FROM stock_cost_bill_variance v JOIN stock_cost_adjustment a ON a.id=v.adjustment_id WHERE v.company_id=$1 AND v.purchase_line_id=$2 AND a.state<>'superseded' ORDER BY a.id",&[&company,&po]).await?{
            if r.try_get::<_,&str>(1).map_err(db)?=="posted"{
                let amount: Decimal = r.try_get(2).map_err(db)?;
                corrected=corrected.checked_add(amount).ok_or_else(difference_error)?;
                let own = corrections.entry(r.try_get(3).map_err(db)?).or_default();
                *own = own.checked_add(amount).ok_or_else(difference_error)?;
            }else{drafts.push(r.try_get::<_,i64>(0).map_err(db)?);}
        }
        if !drafts.is_empty() {
            return Ok(action(drafts));
        }
        let receipts=tx.query("SELECT d.id,d.site_id,d.quantity-coalesce(t.q,0),d.source_value-coalesce(t.v,0),d.grni_account_id,greatest(d.recognition_date,t.last) FROM stock_cost_distribution d
            JOIN stock_posting_book b ON b.id=d.book_id AND b.purpose='primary'
            LEFT JOIN LATERAL (SELECT sum(a.quantity) q,sum(a.source_value) v,max(r.recognition_date) last FROM stock_cost_allocation a JOIN stock_cost_distribution r ON r.id=a.distribution_id AND r.event='vendor_return' WHERE a.source_id=d.id AND a.kind='return') t ON TRUE
            WHERE d.company_id=$1 AND d.purchase_line_id=$2 AND d.product_id=$3 AND d.event='receipt' ORDER BY d.id",&[&company,&po,&product]).await?;
        let mut qty = Decimal::ZERO;
        let mut received = Decimal::ZERO;
        let mut ids = Vec::new();
        let mut quantities = Vec::new();
        let mut returned = Vec::new();
        for r in receipts {
            if r.try_get::<_, i64>(4).map_err(db)? != account {
                return Err(Error::validation(
                    "The receipt uses a different clearing account.",
                ));
            }
            let units: Decimal = r.try_get(2).map_err(db)?;
            if units < Decimal::ZERO {
                return Err(Error::invariant("Vendor returns exceed a receipt."));
            }
            qty = qty.checked_add(units).ok_or_else(difference_error)?;
            received = received
                .checked_add(r.try_get(3).map_err(db)?)
                .ok_or_else(difference_error)?;
            date = date.max(r.try_get(5).map_err(db)?);
            let receipt = (
                r.try_get::<_, i64>(0).map_err(db)?,
                r.try_get::<_, Option<i64>>(1).map_err(db)?,
            );
            if units > Decimal::ZERO {
                ids.push(receipt);
                quantities.push(units);
            } else {
                returned.push(receipt);
            }
        }
        if billed != qty {
            if !obsolete.is_empty() {
                return Ok(named_action(
                    obsolete,
                    "Previous review superseded · receipts and bills still differ in quantity",
                ));
            }
            return Err(Error::validation(
                "The billed and received quantities still differ. Complete the receipts, bills or returns before settling the price difference.",
            ));
        }
        let delta = bill_value
            .checked_sub(received)
            .and_then(|d| d.checked_sub(corrected))
            .ok_or_else(difference_error)?;
        if delta.is_zero() {
            if !obsolete.is_empty() {
                return Ok(named_action(
                    obsolete,
                    "Previous review superseded · purchase line is settled",
                ));
            }
            return Err(Error::user(
                "The purchase line has no unsettled price difference.",
            ));
        }
        // Everything went back after an earlier correction: no unit is left to carry the rest. Each
        // receipt gives back its own corrections, so the price variance account of its site takes
        // them, and the last one takes what the documents still differ.
        let amounts = if ids.is_empty() && !returned.is_empty() {
            let mut rest = delta;
            let mut parts = Vec::with_capacity(returned.len());
            for (receipt, _) in &returned {
                let part = -corrections.get(receipt).copied().unwrap_or_default();
                rest = rest.checked_sub(part).ok_or_else(difference_error)?;
                parts.push(part);
            }
            if let Some(last) = parts.last_mut() {
                *last = last.checked_add(rest).ok_or_else(difference_error)?;
            }
            ids = returned;
            parts
        } else {
            prorate(&quantities, delta, rounding)?
        };
        for ((receipt, site), amount) in ids.into_iter().zip(amounts) {
            if amount.is_zero() {
                continue;
            }
            let mut vals=RawVals::new().set_cell("name",Cell::Str(format!("Purchase line {po} · receipt cost {receipt}").into()))
                .set_cell("company_id",Cell::Id(company)).set_cell("product_id",Cell::Id(product)).set_cell("date",Cell::Date(date))
                .set_cell("kind",Cell::Str("landed_cost".into())).set_cell("amount",Cell::Decimal(amount)).set_cell("receipt_id",Cell::Id(receipt))
                .set_cell("reason",Cell::Str(format!("Receipt and posted bill quantities matched. Purchase line {po}, clearing record {id}.").into()));
            if let Some(site) = site {
                vals.insert("site_id".into(), Cell::Id(site));
            }
            let adj = env
                .records("stock.cost.adjustment")?
                .create(tx, vec![vals])
                .await?;
            let adj_id = adj.int()?;
            tx.execute("INSERT INTO stock_cost_bill_variance(company_id,purchase_line_id,adjustment_id,bill_clearing_id,account_id,amount,source_revision,receipt_id) VALUES($1,$2,$3,$4,$5,$6,$7,$8)",&[&company,&po,&adj_id,&id,&account,&amount,&current_revision,&receipt]).await?;
            drafts.push(adj_id);
        }
        Ok(action(drafts))
    }
}
fn action(ids: Vec<i64>) -> Value {
    named_action(ids, "Purchase price difference review")
}
fn named_action(ids: Vec<i64>, name: &str) -> Value {
    domain_window(
        name,
        "stock.cost.adjustment",
        vec![],
        vec![leaf(
            "id",
            "in",
            Value::list(ids.into_iter().map(Value::Int)),
        )],
    )
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn difference_review_opens_only_the_selected_adjustments() {
        let result = action(vec![3, 8]);
        let Value::Map(result) = result else {
            panic!("expected a window action")
        };
        assert_eq!(result.get("target"), Some(&Value::str("current")));
        assert_eq!(
            result.get("res_model"),
            Some(&Value::str("stock.cost.adjustment"))
        );
        assert_eq!(
            result.get("domain"),
            Some(&Value::list([leaf(
                "id",
                "in",
                Value::list([Value::Int(3), Value::Int(8)])
            )]))
        );
    }
    #[test]
    fn a_new_receipt_or_credit_invalidates_approval_of_a_previous_review() {
        assert!(require_current(4, 4).is_ok());
        assert!(require_current(4, 5).is_err());
    }
    #[test]
    fn matched_receipts_share_a_signed_difference_without_losing_the_last_rupiah() {
        let q = [Decimal::from(2), Decimal::from(2), Decimal::from(2)];
        for sign in [1, -1] {
            let total = Decimal::from(10 * sign);
            let parts = prorate(&q, total, Decimal::ONE).unwrap();
            assert_eq!(parts.iter().copied().sum::<Decimal>(), total);
            assert_eq!(parts[0], Decimal::from(3 * sign));
        }
        assert!(prorate(&[], Decimal::ONE, Decimal::ONE).is_err());
    }
}
