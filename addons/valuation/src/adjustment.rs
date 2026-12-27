// SPDX-License-Identifier: MIT OR Apache-2.0
//! Manager-approved inventory opening balances, measurement and closing entries.
pub(crate) use erp_addon_base::company_calendar::business_date as today;
use erp_sdk::{Operation, prelude::*};

mod allowance;
pub(crate) mod attribution;
mod downstream;
mod estimate;
mod landed;
mod opening;
mod posting;

pub(crate) use allowance::{
    release_allowance, require_unimpaired, restore_allowance, transfer_allowance,
};
pub(crate) use opening::fence_gl_sources;

fn db(e: impl std::fmt::Display) -> Error {
    Error::db(format!("Cannot read inventory cost adjustment: {e}"))
}

#[model(
    name = "stock.cost.adjustment", table = "stock_cost_adjustment", description = "Inventory Cost Adjustment",
    order = "date desc, id desc", check_company_auto = true,
    company_access = direct(field = "company_id", branch = "exact", empty = "deny"),
    constraints = [
        ("_linked","CHECK ((kind='downstream_cost')=(parent_adjustment_id IS NOT NULL) AND (kind='downstream_cost')=(linked_offset_id IS NOT NULL) AND (kind='downstream_cost')=(origin_issue_id IS NOT NULL))","Linked transfers and production corrections originate from a source adjustment."),
        ("_state", "CHECK (state IN ('draft','submitted','posted','superseded'))", "Unknown inventory adjustment state."),
        ("_submitted", "CHECK (state IN ('draft','superseded') OR submitted_by IS NOT NULL)", "A submitted cost adjustment needs a preparer."),
        ("_approved", "CHECK (state <> 'posted' OR (approved_by IS NOT NULL AND approved_by <> submitted_by AND book_id IS NOT NULL))", "A second manager must approve cost postings."),
    ],
    unique_indexes = [("_reopen","(reverses_id) WHERE state='posted' AND reverses_id IS NOT NULL","This inventory period has already been reopened.")],
    indexes = [("_scope", "(company_id, book_id, product_id, cost_site_id, date, id) WHERE state='posted'"),
               ("_children","(parent_adjustment_id) WHERE parent_adjustment_id IS NOT NULL"),
               ("_landed","(landed_document_id, id) WHERE landed_document_id>0"),
               ("_opening_line","(opening_line_id) WHERE opening_line_id IS NOT NULL")],
)]
pub(crate) struct Adjustment {
    #[field(
        boolean,
        compute = "_approval_visible",
        compute_sudo = false,
        readonly = true,
        copy = false
    )]
    approval_visible: bool,
    #[field(
        boolean,
        compute = "_compute_from_landed_cost",
        readonly = true,
        copy = false
    )]
    from_landed_cost: bool,
    #[field(char, required = true, string = "Reference")]
    name: Option<Arc<str>>,
    #[field(
        many2one,
        comodel = "res.company",
        ondelete = "restrict",
        required = true
    )]
    company_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "product.product",
        ondelete = "restrict",
        required = true,
        check_company = true
    )]
    product_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "stock.warehouse",
        ondelete = "restrict",
        check_company = true,
        string = "Warehouse"
    )]
    site_id: Option<RecId>,
    #[field(date, required = true, string = "Accounting Date")]
    date: Option<Date>,
    #[field(selection, selection=[("opening","Opening inventory"),("opening_import","Import opening from posted GL"),("downstream_cost","Transferred or converted inventory cost"),("standard_revaluation","New standard cost"),("landed_cost","Receipt cost correction"),("conversion_cost","Production conversion cost"),("production_settlement","Production order settlement"),("nrv","Net realisable value"),("period_close","Close inventory period"),("period_reopen","Reopen inventory period")],required=true)]
    kind: Option<Arc<str>>,
    #[field(float, digits = 0, default = 0, string = "Opening Quantity")]
    quantity: Decimal,
    #[field(float, digits = 0, default = 0, string = "Book Currency Amount")]
    amount: Decimal,
    #[field(
        many2one,
        comodel = "stock.cost.distribution",
        ondelete = "restrict",
        check_company = true,
        string = "Original Receipt",
        help = "For a signed cost correction, select the original receipt or a posted opening in a moving average or FIFO book."
    )]
    receipt_id: Option<RecId>,
    #[field(
        text,
        compute = "_compute_estimate",
        compute_sudo = false,
        groups = "account.group_account_readonly",
        string = "Current estimate in book currency"
    )]
    current_estimate: Option<Arc<str>>,
    #[field(
        many2one,
        comodel = "stock.lot",
        ondelete = "restrict",
        check_company = true,
        string = "Opening Lot/Serial"
    )]
    lot_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "stock.posting.book",
        ondelete = "restrict",
        check_company = true,
        string = "Target Book (defaults to primary)"
    )]
    target_book_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "stock.cost.adjustment",
        ondelete = "restrict",
        check_company = true,
        string = "Original Period Close"
    )]
    reverses_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "account.move.line",
        ondelete = "restrict",
        check_company = true,
        string = "Existing Inventory Debit"
    )]
    opening_line_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "stock.cost.adjustment",
        ondelete = "restrict",
        readonly = true,
        copy = false,
        string = "Originating Cost Adjustment"
    )]
    parent_adjustment_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "stock.cost.distribution",
        ondelete = "restrict",
        readonly = true,
        copy = false,
        string = "Transfer or Production Issue"
    )]
    origin_issue_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "account.account",
        ondelete = "restrict",
        readonly = true,
        copy = false
    )]
    linked_offset_id: Option<RecId>,
    /// Originating optional stock.landed.cost document.
    #[field(bigint, readonly = true, copy = false, string = "Landed Cost ID")]
    landed_document_id: erp_sdk::BigInt,
    #[field(bigint, readonly = true, copy = false, string = "Landed Cost Line ID")]
    landed_line_id: erp_sdk::BigInt,
    #[field(text, required = true, string = "Basis and Supporting Evidence")]
    reason: Option<Arc<str>>,
    #[field(selection,selection=[("draft","Draft"),("submitted","Awaiting Approval"),("posted","Posted"),("superseded","Superseded")],default="draft",required=true,readonly=true,copy=false)]
    state: Option<Arc<str>>,
    #[field(
        many2one,
        comodel = "stock.posting.book",
        ondelete = "restrict",
        readonly = true,
        copy = false
    )]
    book_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "stock.warehouse",
        ondelete = "restrict",
        readonly = true,
        copy = false
    )]
    cost_site_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "res.users",
        ondelete = "restrict",
        readonly = true,
        copy = false
    )]
    submitted_by: Option<RecId>,
    #[field(
        many2one,
        comodel = "res.users",
        ondelete = "restrict",
        readonly = true,
        copy = false
    )]
    approved_by: Option<RecId>,
    #[field(
        many2one,
        comodel = "account.move",
        ondelete = "restrict",
        readonly = true,
        copy = false
    )]
    account_move_id: Option<RecId>,
    #[field(
        float,
        digits = 0,
        readonly = true,
        copy = false,
        string = "Change in Carrying Value"
    )]
    value_change: Decimal,
}

const CONTROLLED: &[&str] = &[
    "state",
    "book_id",
    "cost_site_id",
    "submitted_by",
    "approved_by",
    "account_move_id",
    "landed_document_id",
    "landed_line_id",
    "parent_adjustment_id",
    "origin_issue_id",
    "linked_offset_id",
    "value_change",
];

async fn lock_editable(tx: &mut Transaction, records: &Records, op: Operation) -> Result<()> {
    records.check_access(tx, op).await?;
    tx.flush().await?;
    let locked = tx
        .query(
            "SELECT state FROM stock_cost_adjustment WHERE id=ANY($1) ORDER BY id FOR UPDATE",
            &[&records.ids()],
        )
        .await?;
    for row in locked {
        if row.try_get::<_, String>(0).map_err(db)? != "draft" {
            return Err(Error::validation(
                "Only draft inventory adjustments can be changed.",
            ));
        }
    }
    Ok(())
}

async fn require_active_book(tx: &mut Transaction, records: &Records) -> Result<()> {
    tx.flush().await?;
    let rows=tx.query("SELECT DISTINCT company_id,date FROM stock_cost_adjustment WHERE id=ANY($1) ORDER BY company_id,date",&[&records.ids()]).await?;
    for row in rows {
        let company: i64 = row.try_get(0).map_err(db)?;
        let date: Date = row.try_get(1).map_err(db)?;
        if !crate::profile::is_enabled(records.env(), tx, company, date).await? {
            return Err(Error::validation(
                "Publish a primary inventory posting book for this company and accounting date before preparing cost adjustments.",
            ));
        }
    }
    Ok(())
}

/// A posting dated ahead would stop every movement of its product until that day.
async fn require_due(tx: &mut Transaction, company: i64, date: Date) -> Result<()> {
    if date <= today(tx, company).await? {
        return Ok(());
    }
    Err(Error::validation(format!(
        "The accounting date {date} is still ahead. A posting on that day would stop every movement of the product until then. Use an earlier date, or continue on {date}."
    )))
}

async fn require_editable_source(tx: &mut Transaction, records: &Records) -> Result<()> {
    for id in records.ids() {
        if crate::billing::variance_account(tx, id).await?.is_some() {
            return Err(Error::validation(
                "The adjustment inputs come from the original vendor bill and receipt. Review the difference at its source.",
            ));
        }
    }
    refuse_landed_share(tx, records).await
}

/// A withdrawn share of a partly posted landed cost stays with its document.
async fn refuse_landed_share(tx: &mut Transaction, records: &Records) -> Result<()> {
    let shares = tx
        .query(
            "SELECT 1 FROM stock_cost_adjustment WHERE id=ANY($1) AND landed_document_id>0 LIMIT 1",
            &[&records.ids()],
        )
        .await?;
    if shares.is_empty() {
        return Ok(());
    }
    Err(Error::validation(
        "This request belongs to a landed cost. Open the landed cost and press Submit Cost Requests.",
    ))
}

#[methods(Adjustment, addon = "valuation")]
impl Adjustment {
    #[compute(depends=["state"],depends_context=["uid","allowed_company_ids"])]
    async fn _approval_visible(
        this: &RecordSet<Adjustment>,
        tx: &mut Transaction,
        out: &mut Assign<'_, Adjustment>,
    ) -> Result<()> {
        let ids = crate::reviews::visible(tx, this.as_records()).await?;
        for (i, id) in this.as_records().rec_ids().iter().enumerate() {
            out.set(i, Adjustment::APPROVAL_VISIBLE, ids.contains(&id.get()))?;
        }
        Ok(())
    }
    #[compute(depends=["landed_document_id"])]
    async fn _compute_from_landed_cost(
        this: &RecordSet<Adjustment>,
        tx: &mut Transaction,
        out: &mut Assign<'_, Adjustment>,
    ) -> Result<()> {
        let ids: Vec<i64> = tx
            .query(
                "SELECT id FROM stock_cost_adjustment WHERE id=ANY($1) AND landed_document_id>0",
                &[&this.ids()],
            )
            .await?
            .iter()
            .map(|row| row.try_get(0).map_err(db))
            .collect::<Result<_>>()?;
        for (i, id) in this.rec_ids().iter().enumerate() {
            let landed = id.as_real().is_some_and(|id| ids.contains(&id.get()));
            out.set(i, Adjustment::FROM_LANDED_COST, landed)?;
        }
        Ok(())
    }
    #[method]
    #[rpc(effect=read)]
    async fn action_open_review(
        this: &RecordSet<Adjustment>,
        tx: &mut Transaction,
    ) -> Result<Value> {
        crate::reviews::open(tx, this.as_records()).await
    }
    #[method]
    async fn _approval_apply(
        this: &RecordSet<Adjustment>,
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
            // The preparer or an accounting manager can withdraw a submission, including related
            // landed costs. A rejected request cannot be posted from the form.
            return Ok(());
        }
        posting::approve(rec, tx).await
    }
    #[compute(depends=["state","amount","receipt_id"],depends_context=["uid","allowed_company_ids"])]
    async fn _compute_estimate(
        this: &RecordSet<Adjustment>,
        tx: &mut Transaction,
        out: &mut Assign<'_, Adjustment>,
    ) -> Result<()> {
        for (i, id) in this.as_records().rec_ids().iter().enumerate() {
            let estimate = match id.as_real() {
                Some(real) => estimate::request(tx, real.get()).await?,
                None => None,
            };
            out.set(i, Adjustment::CURRENT_ESTIMATE, estimate.map(Into::into))?;
        }
        Ok(())
    }
    #[method]
    async fn _estimate_landed_document(
        this: &RecordSet<Adjustment>,
        tx: &mut Transaction,
        id: i64,
    ) -> Result<Option<String>> {
        this.env()
            .records("stock.landed.cost")?
            .browse([id])?
            .check_access(tx, Operation::Write)
            .await?;
        estimate::document(tx, id).await
    }
    #[method]
    async fn _prepare_landed_document(
        this: &RecordSet<Adjustment>,
        tx: &mut Transaction,
        id: i64,
    ) -> Result<bool> {
        landed::prepare(this.env(), tx, id).await
    }
    #[method]
    async fn _withdraw_landed_document(
        this: &RecordSet<Adjustment>,
        tx: &mut Transaction,
        id: i64,
    ) -> Result<()> {
        landed::withdraw(this.env(), tx, id).await
    }
    #[method]
    async fn _resubmit_landed_document(
        this: &RecordSet<Adjustment>,
        tx: &mut Transaction,
        id: i64,
    ) -> Result<()> {
        landed::resubmit(this.env(), tx, id).await
    }
    #[method(override)]
    async fn create(
        this: &RecordSet<Adjustment>,
        tx: &mut Transaction,
        mut vals: Vec<RawVals>,
        sup: Super,
    ) -> Result<Records> {
        for v in &mut vals {
            if matches!(v.get("kind"),Some(Cell::Str(s)) if s.as_ref()=="downstream_cost")
                || CONTROLLED.iter().any(|k| v.contains(k))
            {
                return Err(Error::validation(
                    "Inventory adjustment status and posting evidence are set by the approval actions.",
                ));
            }
            for &k in CONTROLLED {
                let value = match k {
                    "state" => Cell::Str("draft".into()),
                    "value_change" => Cell::Decimal(Decimal::ZERO),
                    "landed_document_id" | "landed_line_id" => {
                        Cell::BigInt(erp_sdk::BigInt::from_i64(0))
                    }
                    _ => Cell::Null,
                };
                v.insert(k.into(), value);
            }
        }
        let records = this.as_records();
        tx.savepoint(async move |tx| {
            let created: Records = sup.call(tx, records, (vals,)).await?;
            require_active_book(tx, &created).await?;
            Ok(created)
        })
        .await
    }

    #[method(override)]
    async fn write(
        this: &RecordSet<Adjustment>,
        tx: &mut Transaction,
        values: RawVals,
        sup: Super,
    ) -> Result<()> {
        lock_editable(tx, this.as_records(), Operation::Write).await?;
        require_editable_source(tx, this.as_records()).await?;
        if matches!(values.get("kind"),Some(Cell::Str(s)) if s.as_ref()=="downstream_cost")
            || CONTROLLED.iter().any(|k| values.contains(k))
        {
            return Err(Error::validation(
                "Use the inventory cost approval actions to change posting evidence.",
            ));
        }
        let records = this.as_records();
        tx.savepoint(async move |tx| {
            let (): () = sup.call(tx, records, (values,)).await?;
            require_active_book(tx, records).await
        })
        .await
    }

    #[method(override)]
    async fn upsert(
        _this: &RecordSet<Adjustment>,
        _tx: &mut Transaction,
        _call: erp_sdk::UpsertCall,
        _sup: Super,
    ) -> Result<erp_sdk::UpsertResult> {
        Err(Error::validation(
            "Prepare inventory adjustments explicitly. Imports cannot replace an approved costing document.",
        ))
    }
    #[method(override)]
    async fn unlink(this: &RecordSet<Adjustment>, tx: &mut Transaction, sup: Super) -> Result<()> {
        lock_editable(tx, this.as_records(), Operation::Unlink).await?;
        require_editable_source(tx, this.as_records()).await?;
        sup.call(tx, this.as_records(), ()).await
    }

    #[method]
    #[rpc(effect=read)]
    async fn action_preview_close(
        this: &RecordSet<Adjustment>,
        tx: &mut Transaction,
    ) -> Result<Value> {
        let records = this.ensure_one()?.as_records().clone();
        records.check_access(tx, Operation::Read).await?;
        posting::preview_close(&records, tx).await
    }

    #[method]
    #[rpc(effect=write)]
    async fn action_submit(this: &RecordSet<Adjustment>, tx: &mut Transaction) -> Result<()> {
        let records = this.ensure_one()?.as_records().clone();
        lock_editable(tx, &records, Operation::Write).await?;
        refuse_landed_share(tx, &records).await?;
        require_active_book(tx, &records).await?;
        let scope = tx
            .query(
                "SELECT company_id,date FROM stock_cost_adjustment WHERE id=$1",
                &[&records.ids()[0]],
            )
            .await?;
        require_due(
            tx,
            scope[0].try_get(0).map_err(db)?,
            scope[0].try_get(1).map_err(db)?,
        )
        .await?;
        let changed=tx.execute("UPDATE stock_cost_adjustment SET state='submitted', submitted_by=$2,write_uid=$2,write_date=now() AT TIME ZONE 'UTC' WHERE id=$1 AND state='draft' AND btrim(reason)<>'' AND btrim(name)<>''",&[&records.ids()[0],&this.env().uid()]).await?;
        if changed != 1 {
            return Err(Error::validation(
                "A reference and supporting evidence are required to submit.",
            ));
        }
        tx.invalidate_records(&records, None).await?;
        crate::reviews::submit(tx, &records).await
    }

    #[method]
    #[rpc(effect=write)]
    async fn action_withdraw(this: &RecordSet<Adjustment>, tx: &mut Transaction) -> Result<()> {
        let records = this.ensure_one()?.as_records().clone();
        records.check_access(tx, Operation::Write).await?;
        let manager = crate::reviews::can_withdraw_others(tx, this.env()).await?;
        tx.savepoint(async |tx| {
            let changed = tx.execute(
                "UPDATE stock_cost_adjustment SET state='draft',submitted_by=NULL,
                 write_uid=$2,write_date=now() AT TIME ZONE 'UTC'
                 WHERE id=$1 AND state='submitted' AND (submitted_by=$2 OR $3) AND COALESCE(landed_document_id,0)=0",
                &[&records.int()?, &records.env().uid(), &manager],
            ).await?;
            if changed != 1 {
                return Err(Error::validation(
                    "Only the preparer or an accounting manager may withdraw a submitted adjustment. Withdraw landed costs on the original document.",
                ));
            }
            crate::reviews::cancel(tx, &records).await?;
            tx.invalidate_records(&records, None).await
        }).await
    }

    #[method]
    #[rpc(effect=write)]
    async fn action_approve(this: &RecordSet<Adjustment>, tx: &mut Transaction) -> Result<()> {
        let records = this.ensure_one()?.as_records().clone();
        records.check_access(tx, Operation::Write).await?;
        if !tx
            .has_group(this.env(), "account.group_account_manager")
            .await?
        {
            return Err(Error::access(
                "An Accounting Manager must approve inventory cost adjustments.",
            ));
        }
        if crate::reviews::decide(tx, &records).await? {
            return Ok(());
        }
        tx.savepoint(async |tx| posting::approve(&records, tx).await)
            .await
    }
}

/// Stop late physical events from entering a closed pool or preceding an allowance measurement.
/// Callers take the same product lock before checking this boundary and publishing the source.
pub(crate) async fn check_open_period(
    tx: &mut Transaction,
    company: i64,
    book: i64,
    product: i64,
    site: Option<i64>,
    date: Date,
) -> Result<()> {
    let day = closed_through(tx, company, book, product, site, date, true).await?;
    refuse_closed(day)
}

fn refuse_closed(day: Option<Date>) -> Result<()> {
    match day {
        Some(day) => Err(Error::validation(format!(
            "Inventory for this valuation unit was closed or measured through {day}. Use an open accounting date."
        ))),
        None => Ok(()),
    }
}

/// The day of the latest close of the pool that leaves no room for an entry on `date`, or of the
/// latest measurement when that counts as well.
async fn closed_through(
    tx: &mut Transaction,
    company: i64,
    book: i64,
    product: i64,
    site: Option<i64>,
    date: Date,
    measured: bool,
) -> Result<Option<Date>> {
    tx.query("SELECT date FROM stock_cost_adjustment c WHERE company_id=$1 AND book_id=$2 AND product_id=$3 AND cost_site_id IS NOT DISTINCT FROM $4 AND state='posted' AND ((kind='period_close' AND date >= $5 AND NOT EXISTS(SELECT 1 FROM stock_cost_adjustment r WHERE r.reverses_id=c.id AND r.state='posted')) OR ($6 AND kind='nrv' AND date > $5)) ORDER BY date DESC LIMIT 1",&[&company,&book,&product,&site,&date,&measured]).await?.first().map(|r|r.try_get(0).map_err(db)).transpose()
}

/// Approved dated standard prices, in the same currency and scope as the cost pool.
pub(crate) async fn standard_at(
    tx: &mut Transaction,
    company: i64,
    book: i64,
    product: i64,
    site: Option<i64>,
    date: Date,
) -> Result<Option<Decimal>> {
    tx.query("SELECT amount FROM stock_cost_adjustment WHERE company_id=$1 AND book_id=$2 AND product_id=$3 AND cost_site_id IS NOT DISTINCT FROM $4 AND kind='standard_revaluation' AND state='posted' AND date<=$5 ORDER BY date DESC,id DESC LIMIT 1",&[&company,&book,&product,&site,&date]).await?.first().map(|r|r.try_get(0).map_err(db)).transpose()
}
