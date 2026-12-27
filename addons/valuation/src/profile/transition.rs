// SPDX-License-Identifier: MIT OR Apache-2.0
//! Approved cost-formula changes that carry an existing pooled balance without rebooking it.
use super::resolve::db;
use erp_sdk::{Operation, prelude::*};

#[model(name="stock.posting.transition",description="Inventory Cost Method Transition",order="date desc,id desc",check_company_auto=true,
    company_access=direct(field="company_id",branch="exact",empty="deny"),
    unique_indexes=[("_approved","(book_id,product_id,site_id,date) NULLS NOT DISTINCT WHERE state='approved'","This cost pool already changed method on that date.")])]
struct Transition {
    #[field(
        boolean,
        compute = "_approval_visible",
        compute_sudo = false,
        readonly = true,
        copy = false
    )]
    approval_visible: bool,
    #[field(char, required = true, string = "Reference")]
    name: Option<Arc<str>>,
    #[field(
        many2one,
        comodel = "stock.posting.book",
        ondelete = "restrict",
        required = true,
        check_company = true,
        string = "Posting book"
    )]
    book_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "res.company",
        related = "book_id.company_id",
        store = true
    )]
    company_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "product.product",
        ondelete = "restrict",
        required = true,
        check_company = true,
        string = "Product variant"
    )]
    product_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "stock.warehouse",
        ondelete = "restrict",
        check_company = true,
        string = "Warehouse for site-valued stock"
    )]
    site_id: Option<RecId>,
    #[field(date, required = true, string = "First day of new fiscal period")]
    date: Option<Date>,
    #[field(text, required = true, string = "Reason and reconciliation evidence")]
    reason: Option<Arc<str>>,
    #[field(selection,selection=[("draft","Draft"),("submitted","Awaiting approval"),("approved","Approved")],required=true,default="draft",copy=false)]
    state: Option<Arc<str>>,
    #[field(selection,selection=[("average","Moving average"),("periodic_average","Periodic weighted average")],copy=false,string="Previous method")]
    old_method: Option<Arc<str>>,
    #[field(selection,selection=[("average","Moving average"),("periodic_average","Periodic weighted average")],copy=false,string="New method")]
    new_method: Option<Arc<str>>,
    #[field(float, digits = 0, copy = false, string = "Quantity carried forward")]
    quantity: Decimal,
    #[field(
        float,
        digits = 0,
        copy = false,
        string = "Carrying value in company currency"
    )]
    value: Decimal,
    #[field(
        many2one,
        comodel = "res.currency",
        ondelete = "restrict",
        copy = false,
        string = "Currency at transition"
    )]
    currency_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "account.account",
        ondelete = "restrict",
        copy = false,
        string = "Inventory control account"
    )]
    account_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "res.users",
        ondelete = "restrict",
        copy = false,
        string = "Submitted by"
    )]
    submitted_by: Option<RecId>,
    #[field(
        many2one,
        comodel = "res.users",
        ondelete = "restrict",
        copy = false,
        string = "Approved by"
    )]
    approved_by: Option<RecId>,
}

const EVIDENCE: [&str; 9] = [
    "state",
    "old_method",
    "new_method",
    "quantity",
    "value",
    "currency_id",
    "account_id",
    "submitted_by",
    "approved_by",
];

async fn require_state(
    rec: &Records,
    tx: &mut Transaction,
    op: Operation,
    state: &str,
) -> Result<()> {
    rec.check_access(tx, op).await?;
    let rows = tx
        .query(
            "SELECT state FROM stock_posting_transition WHERE id=ANY($1) ORDER BY id FOR UPDATE",
            &[&rec.ids()],
        )
        .await?;
    if rows.len() != rec.ids().len() {
        return Err(Error::missing("Inventory method request is unavailable."));
    }
    for row in rows {
        if row.try_get::<_, &str>(0).map_err(db)? != state {
            return Err(Error::validation(format!(
                "This operation requires an inventory transition in state '{state}'."
            )));
        }
    }
    Ok(())
}

#[methods(Transition, addon = "valuation")]
impl Transition {
    #[compute(depends=["state"],depends_context=["uid","allowed_company_ids"])]
    async fn _approval_visible(
        this: &RecordSet<Transition>,
        tx: &mut Transaction,
        out: &mut Assign<'_, Transition>,
    ) -> Result<()> {
        let ids = crate::reviews::visible(tx, this.as_records()).await?;
        for (i, id) in this.as_records().rec_ids().iter().enumerate() {
            out.set(i, Transition::APPROVAL_VISIBLE, ids.contains(&id.get()))?;
        }
        Ok(())
    }
    #[method]
    #[rpc(effect=read)]
    async fn action_open_review(
        this: &RecordSet<Transition>,
        tx: &mut Transaction,
    ) -> Result<Value> {
        crate::reviews::open(tx, this.as_records()).await
    }
    #[method]
    async fn _approval_apply(
        this: &RecordSet<Transition>,
        tx: &mut Transaction,
        stage: i64,
        approved: bool,
        _reason: String,
    ) -> Result<()> {
        let rec = this.ensure_one()?.as_records();
        rec.check_access(tx, Operation::Write).await?;
        if stage != 1
            || !tx
                .has_group(rec.env(), "account.group_account_manager")
                .await?
        {
            return Err(Error::access(
                "An Accounting Manager must decide this inventory request.",
            ));
        }
        if !approved {
            // The preparer or an accounting manager can withdraw the submission, including related
            // landed costs. A rejected request cannot be posted from the form.
            return Ok(());
        }
        advance(rec, tx, true).await
    }
    #[method(override)]
    async fn create(
        this: &RecordSet<Transition>,
        tx: &mut Transaction,
        mut vals: Vec<RawVals>,
        sup: Super,
    ) -> Result<Records> {
        this.as_records()
            .check_access(tx, Operation::Create)
            .await?;
        for v in &mut vals {
            for field in EVIDENCE {
                v.insert(
                    field.into(),
                    match field {
                        "state" => Cell::Str("draft".into()),
                        "quantity" | "value" => Cell::Decimal(Decimal::ZERO),
                        _ => Cell::Null,
                    },
                );
            }
        }
        sup.call(tx, this.as_records(), (vals,)).await
    }
    #[method(override)]
    async fn write(
        this: &RecordSet<Transition>,
        tx: &mut Transaction,
        vals: RawVals,
        sup: Super,
    ) -> Result<()> {
        require_state(this.as_records(), tx, Operation::Write, "draft").await?;
        if EVIDENCE.iter().any(|f| vals.contains(f)) {
            return Err(Error::validation(
                "The transition workflow owns its approval and reconciled balance.",
            ));
        }
        sup.call(tx, this.as_records(), (vals,)).await
    }
    #[method(override)]
    async fn unlink(this: &RecordSet<Transition>, tx: &mut Transaction, sup: Super) -> Result<()> {
        require_state(this.as_records(), tx, Operation::Unlink, "draft").await?;
        sup.call(tx, this.as_records(), ()).await
    }
    #[method(override)]
    async fn upsert(
        this: &RecordSet<Transition>,
        tx: &mut Transaction,
        _call: erp_sdk::UpsertCall,
        _sup: Super,
    ) -> Result<erp_sdk::UpsertResult> {
        this.as_records().check_access(tx, Operation::Write).await?;
        Err(Error::validation(
            "Create or edit inventory method requests explicitly.",
        ))
    }
    #[method]
    #[rpc(effect=write)]
    async fn action_submit(this: &RecordSet<Transition>, tx: &mut Transaction) -> Result<()> {
        let rec = this.ensure_one()?.as_records().clone();
        tx.savepoint(async |tx| {
            advance(&rec, tx, false).await?;
            crate::reviews::submit(tx, &rec).await
        })
        .await
    }
    #[method]
    #[rpc(effect=write)]
    async fn action_approve(this: &RecordSet<Transition>, tx: &mut Transaction) -> Result<()> {
        let rec = this.ensure_one()?.as_records().clone();
        if !tx
            .has_group(rec.env(), "account.group_account_manager")
            .await?
        {
            return Err(Error::access(
                "An accounting manager must approve a method change.",
            ));
        }
        if crate::reviews::decide(tx, &rec).await? {
            return Ok(());
        }
        tx.savepoint(async |tx| advance(&rec, tx, true).await).await
    }
    #[method]
    #[rpc(effect=write)]
    async fn action_withdraw(this: &RecordSet<Transition>, tx: &mut Transaction) -> Result<()> {
        let rec = this.ensure_one()?.as_records().clone();
        require_state(&rec, tx, Operation::Write, "submitted").await?;
        let manager = crate::reviews::can_withdraw_others(tx, rec.env()).await?;
        tx.savepoint(async |tx| {
        let updated = tx
            .execute(
                "UPDATE stock_posting_transition SET state='draft',submitted_by=NULL,
             old_method=NULL,new_method=NULL,quantity=0,value=0,account_id=NULL,currency_id=NULL,
             write_uid=$2,write_date=now() AT TIME ZONE 'UTC' WHERE id=$1 AND state='submitted' AND (submitted_by=$2 OR $3)",
                &[&rec.int()?, &rec.env().uid(), &manager],
            )
            .await?;
        if updated != 1 {
            return Err(Error::access(
                "Only the preparer or an accounting manager can withdraw this unapproved transition.",
            ));
        }
        crate::reviews::cancel(tx, &rec).await?;
        tx.invalidate_records(&rec, None).await
        }).await
    }
}

#[derive(Debug, PartialEq, Eq)]
struct Carry {
    old: String,
    new: String,
    qty: Decimal,
    value: Decimal,
    account: i64,
    currency: i64,
}
pub(crate) fn supported_pair(from: &str, to: &str) -> bool {
    matches!(
        (from, to),
        ("average", "periodic_average") | ("periodic_average", "average")
    )
}

async fn advance(rec: &Records, tx: &mut Transaction, approve: bool) -> Result<()> {
    require_state(
        rec,
        tx,
        Operation::Write,
        if approve { "submitted" } else { "draft" },
    )
    .await?;
    let env = rec.env();
    let id = rec.int()?;
    let rows = tx
        .query(
            "SELECT company_id,book_id,product_id,site_id,date,old_method,new_method,
         quantity,value,account_id,submitted_by,btrim(reason),currency_id
         FROM stock_posting_transition WHERE id=$1",
            &[&id],
        )
        .await?;
    let r = rows
        .first()
        .ok_or_else(|| Error::missing("Missing method request."))?;
    let co: i64 = r.try_get(0).map_err(db)?;
    let book: i64 = r.try_get(1).map_err(db)?;
    let product: i64 = r.try_get(2).map_err(db)?;
    let site: Option<i64> = r.try_get(3).map_err(db)?;
    let date: Date = r.try_get(4).map_err(db)?;
    if r.try_get::<_, &str>(11).map_err(db)?.is_empty() {
        return Err(Error::validation(
            "Document the reason for this method change and the balance reconciliation.",
        ));
    }
    if approve && r.try_get::<_, Option<i64>>(10).map_err(db)? == Some(env.uid()) {
        return Err(Error::access(
            "Another accounting manager must approve this inventory method change.",
        ));
    }
    super::lock_posting_policy(env, tx, co).await?;
    crate::ledger::lock_product(tx, co, product).await?;
    let yesterday = Date::from_days(
        date.days()
            .checked_sub(1)
            .ok_or_else(|| Error::validation("Invalid inventory transition date."))?,
    );
    let company = tx.query(
        "SELECT (CURRENT_TIMESTAMP AT TIME ZONE COALESCE(NULLIF(tz,''),'UTC'))::date,currency_id
         FROM res_company WHERE id=$1", &[&co],
    ).await?;
    let company = company
        .first()
        .ok_or_else(|| Error::missing("Inventory company is unavailable."))?;
    if company.try_get::<_, Date>(0).map_err(db)? < date {
        return Err(Error::validation(
            "The first day of the new period must have arrived before reconciling the opening balance.",
        ));
    }
    let periods = tx
        .query(
            "SELECT date_from,date_to,status,stock_lock_status FROM account_fiscal_period
         WHERE company_id=$1 AND kind='regular' AND (date_from=$2 OR date_to=$3)
         ORDER BY date_from FOR SHARE",
            &[&co, &date, &yesterday],
        )
        .await?;
    let [old, next] = periods.as_slice() else {
        return Err(Error::validation(
            "Choose the first day of a configured fiscal period immediately after its predecessor.",
        ));
    };
    let closed = matches!(
        old.try_get::<_, &str>(2).map_err(db)?,
        "closed" | "hard_locked"
    ) || old.try_get::<_, &str>(3).map_err(db)? == "stock_locked";
    if !closed
        || next.try_get::<_, &str>(2).map_err(db)? != "open"
        || next.try_get::<_, &str>(3).map_err(db)? != "open"
    {
        return Err(Error::validation(
            "Close the prior stock or fiscal period and open the new accounting period first.",
        ));
    }
    let _: () = env
        .records("account.fiscal.period")?
        .call(tx, "_admit_inventory_cost", (co, date))
        .await?;
    let mut methods = Vec::new();
    for day in [yesterday, date] {
        let p = super::resolve_target(
            env,
            tx,
            co,
            product,
            site,
            day,
            "method_transition",
            Some(book),
        )
        .await?
        .ok_or_else(|| {
            Error::validation("The same published posting book must cover both transition dates.")
        })?;
        if p.per_site != site.is_some() {
            return Err(Error::validation(
                "Select exactly the warehouse for a site-valued pool and leave it empty for a company pool.",
            ));
        }
        methods.push((p.method, p.asset_id));
    }
    let [(before, old_asset), (after, new_asset)] = methods.as_slice() else {
        return Err(Error::invariant("Missing transition profiles."));
    };
    if !supported_pair(before, after) || old_asset != new_asset {
        return Err(Error::validation(
            "A nonzero pooled balance can be carried between moving and periodic average only, using the same inventory control account. Publish the effective method rule first.",
        ));
    }
    let current = tx.query(
        "SELECT method,asset_account_id,quantity,value,last_date FROM stock_cost_pool
         WHERE company_id=$1 AND book_id=$2 AND product_id=$3 AND cost_site_id IS NOT DISTINCT FROM $4 FOR UPDATE",
        &[&co,&book,&product,&site],
    ).await?;
    let pool = current
        .first()
        .ok_or_else(|| Error::validation("There is no on-hand cost pool to carry forward."))?;
    let carry = Carry {
        old: pool.try_get(0).map_err(db)?,
        new: after.clone(),
        account: pool.try_get(1).map_err(db)?,
        currency: company.try_get(1).map_err(db)?,
        qty: pool.try_get(2).map_err(db)?,
        value: pool.try_get(3).map_err(db)?,
    };
    if carry.old != *before
        || carry.account != *old_asset
        || carry.qty <= Decimal::ZERO
        || carry.value < Decimal::ZERO
        || pool.try_get::<_, Date>(4).map_err(db)? >= date
    {
        return Err(Error::validation(
            "Reconcile the pool to its previous method and control account before the new period receives any movement.",
        ));
    }
    crate::publication::require_settled(tx, co, book, yesterday).await?;
    if before == "periodic_average"
        && tx
            .query(
                "SELECT 1 FROM stock_cost_adjustment c WHERE c.company_id=$1 AND c.book_id=$2
         AND c.product_id=$3 AND c.cost_site_id IS NOT DISTINCT FROM $4 AND c.date=$5
         AND c.kind='period_close' AND c.state='posted' AND NOT EXISTS (
             SELECT 1 FROM stock_cost_adjustment r WHERE r.reverses_id=c.id AND r.state='posted')
         LIMIT 1",
                &[&co, &book, &product, &site, &yesterday],
            )
            .await?
            .is_empty()
    {
        return Err(Error::validation(
            "Post the periodic-average close on the last day of the preceding period before changing this pool.",
        ));
    }
    if approve {
        let reviewed = Carry {
            old: r.try_get(5).map_err(db)?,
            new: r.try_get(6).map_err(db)?,
            qty: r.try_get(7).map_err(db)?,
            value: r.try_get(8).map_err(db)?,
            account: r.try_get(9).map_err(db)?,
            currency: r.try_get(12).map_err(db)?,
        };
        if carry != reviewed {
            return Err(Error::validation(
                "The pool or policy differs from the submitted reconciliation. Withdraw and submit a fresh balance for approval.",
            ));
        }
        tx.execute(
            "UPDATE stock_cost_pool SET method=$5,last_date=$6 WHERE company_id=$1 AND book_id=$2
             AND product_id=$3 AND cost_site_id IS NOT DISTINCT FROM $4",
            &[&co, &book, &product, &site, &carry.new, &date],
        )
        .await?;
        tx.execute(
            "UPDATE stock_posting_transition SET state='approved',approved_by=$2,
             write_uid=$2,write_date=now() AT TIME ZONE 'UTC' WHERE id=$1",
            &[&id, &env.uid()],
        )
        .await?;
        tx.invalidate_model("stock.cost.pool", Some(&["method", "last_date"]))
            .await?;
    } else {
        tx.execute(
            "UPDATE stock_posting_transition SET state='submitted',submitted_by=$2,old_method=$3,
             new_method=$4,quantity=$5,value=$6,account_id=$7,currency_id=$8,
             write_uid=$2,write_date=now() AT TIME ZONE 'UTC' WHERE id=$1",
            &[
                &id,
                &env.uid(),
                &carry.old,
                &carry.new,
                &carry.qty,
                &carry.value,
                &carry.account,
                &carry.currency,
            ],
        )
        .await?;
    }
    tx.invalidate_records(rec, None).await
}
