// SPDX-License-Identifier: MIT OR Apache-2.0
//! The stock transaction freezes the balanced legs and enqueues their publication atomically.
//! A replay never re-prices goods or re-resolves the original posting configuration.
use erp_sdk::jobs::{
    EnqueueRequest, HandlerRef, JobKey, JobKindDecl, OnDuplicate, StepArgs, StepOutcome,
};
use erp_sdk::{
    ErrorKind, FieldOp, Operation,
    prelude::*,
    serde_json::{Value as Json, json},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    num::NonZeroU32,
};

const KIND: &str = "valuation.publish_inventory";
erp_sdk::jobs::register_job_kind!(
    PUBLISH,
    JobKindDecl::new(
        "valuation",
        KIND,
        HandlerRef::Step {
            model: "stock.cost.publication",
            method: "_publish_step"
        }
    )
    .max_attempts(8)
    .max_concurrency(NonZeroU32::MIN.saturating_add(7))
);

erp_sdk::model_ref!(Evidence = "stock.cost.ledger.row");

#[model(inherit=[Evidence],name="stock.cost.publication",description="Deferred inventory journal",rec_name="label",log_access=false,
  company_access=direct(field="company_id",branch="exact",empty="deny"),
  constraints=[("_source","UNIQUE(distribution_id)","The distribution already has a publication request.")],
  indexes=[("_batch","(company_id,batch_key,id) WHERE state='pending'"),("_unposted","(company_id,recognition_date,distribution_id) WHERE state='pending'")])]
struct Publication {
    #[field(
        many2one,
        comodel = "res.company",
        required = true,
        ondelete = "restrict"
    )]
    company_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "stock.cost.distribution",
        required = true,
        ondelete = "restrict"
    )]
    distribution_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "account.journal",
        required = true,
        ondelete = "restrict"
    )]
    journal_id: Option<RecId>,
    #[field(many2one, comodel = "account.move", ondelete = "restrict")]
    account_move_id: Option<RecId>,
    #[field(many2one, comodel = "account.analytic.account", ondelete = "restrict")]
    analytic_account_id: Option<RecId>,
    #[field(date, required = true)]
    recognition_date: Option<Date>,
    #[field(
        many2one,
        comodel = "res.users",
        required = true,
        ondelete = "restrict"
    )]
    submitted_by: Option<RecId>,
    #[field(char, required = true)]
    batch_key: Option<Arc<str>>,
    #[field(char, required = true)]
    label: Option<Arc<str>>,
    #[field(
        char,
        compute = "_compute_worker_status",
        compute_sudo = false,
        string = "Publication worker"
    )]
    worker_status: Option<Arc<str>>,
    #[field(
        datetime,
        compute = "_compute_worker_status",
        compute_sudo = false,
        string = "Last failed attempt"
    )]
    failed_at: Option<DateTime>,
    #[field(
        text,
        compute = "_compute_worker_status",
        compute_sudo = false,
        string = "Reason and next action"
    )]
    failure_detail: Option<Arc<str>>,
    #[field(
        many2one,
        comodel = "product.product",
        compute = "_compute_source",
        compute_sudo = false,
        string = "Product"
    )]
    source_product_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "stock.cost.distribution",
        compute = "_compute_source",
        compute_sudo = false,
        string = "Cost distribution"
    )]
    visible_distribution_id: Option<RecId>,
    #[field(json, required = true)]
    balances: Option<Json>,
    #[field(selection,required=true,selection=[("pending","Awaiting journal"),("posted","Posted")])]
    state: Option<Arc<str>>,
}
fn db(e: impl std::fmt::Display) -> Error {
    Error::db(format!("Reading inventory journal publication: {e}"))
}
// The failed journal transaction rolls back completely. Preserve only its
// identity in the runner's durable error and leave transient retries intact.
const ITEM_FAILURE: &str = "Inventory journal rejected for publication ";
fn item_error(id: i64, error: Error) -> Error {
    if matches!(
        error.kind(),
        ErrorKind::Access
            | ErrorKind::Validation
            | ErrorKind::UserError
            | ErrorKind::Missing
            | ErrorKind::Conflict
    ) || error.is_invariant_violation()
    {
        Error::new(error.kind(), format!("{ITEM_FAILURE}{id}"))
    } else {
        error
    }
}

fn worker_status(
    publication: &str,
    job: Option<&str>,
    attempts: Option<i32>,
    max: Option<i32>,
    error: Option<&str>,
    blocker: Option<bool>,
) -> Result<(String, Option<&'static str>)> {
    if publication == "posted" {
        return Ok(("Posted".to_owned(), None));
    }
    let message = match job {
        Some("ready") if error.is_some() => "Waiting for retry",
        Some("ready") => "Queued",
        Some("running") => "Publishing",
        Some("held") => "Paused in Jobs",
        Some("dead") => "Failed",
        None => {
            return Ok((
                "Worker missing".into(),
                Some("Ask an accounting manager to retry pending journals."),
            ));
        }
        _ => return Err(Error::invariant("Unknown inventory publication job state.")),
    };
    let Some(code) = error.filter(|_| job != Some("running")) else {
        return Ok((message.into(), None));
    };
    if blocker == Some(false) {
        return Ok((
            "Waiting behind failed journal".into(),
            Some(
                "Resolve the blocking journal first. A retry processes the remaining journals in order.",
            ),
        ));
    }
    let reason = match code {
        "access" | "principal_revoked" => {
            "Posting access is unavailable. Check the worker's company and journal permissions, then ask an accounting manager to retry."
        }
        "validation" => {
            "The accounting checks rejected posting. Check the journal, active accounts, posting date, period locks and budget controls before retrying."
        }
        "missing" => {
            "A required posting record is unavailable. Review the original distribution and restore the missing configuration before retrying."
        }
        "lease_expired"
        | "lock_timeout"
        | "serialization"
        | "statement_timeout"
        | "transaction_timeout"
        | "database"
        | "resource_exhausted" => {
            "The worker was interrupted. Check worker availability and database contention. Allow the scheduled retry or ask a manager to retry a stopped job."
        }
        _ => {
            "Review the publication with the accounting administrator before retrying. Keep the frozen journal amounts unchanged."
        }
    };
    let scope = if blocker == Some(true) {
        "Blocking journal"
    } else {
        "Batch failure"
    };
    Ok((
        format!(
            "{scope} · {message} · {}/{}",
            attempts.unwrap_or_default(),
            max.unwrap_or_default()
        ),
        Some(reason),
    ))
}

fn legs(amounts: &Json) -> Result<Vec<(i64, Decimal)>> {
    amounts
        .as_array()
        .filter(|a| !a.is_empty() && a.len() <= 32)
        .ok_or_else(|| Error::invariant("Invalid frozen inventory journal."))?
        .iter()
        .map(|r| {
            let a = r
                .as_array()
                .filter(|v| v.len() == 2)
                .ok_or_else(|| Error::invariant("Invalid inventory journal leg."))?;
            let id = a[0]
                .as_i64()
                .filter(|id| *id > 0)
                .ok_or_else(|| Error::invariant("Invalid inventory account."))?;
            let val = a[1]
                .as_str()
                .and_then(|s| s.parse::<Decimal>().ok())
                .ok_or_else(|| Error::invariant("Invalid inventory journal amount."))?;
            Ok((id, val))
        })
        .collect()
}
async fn schedule(env: &Env, tx: &mut Transaction, batch: &str, company: i64) -> Result<()> {
    // The key includes the originating PostgreSQL transaction. All its rows become visible
    // together, so a late concurrent commit cannot strand work in a completed batch.
    let req = EnqueueRequest::new(KIND)
        .payload(&json!({"batch":batch,"company":company}))?
        .dedup(
            JobKey::new(&format!("inventory-{company}-{batch}"))?,
            OnDuplicate::Keep,
        );
    tx.enqueue(&env.with_company(company)?, req).await?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn enqueue(
    env: &Env,
    tx: &mut Transaction,
    distribution: i64,
    company: i64,
    journal: i64,
    date: Date,
    label: &str,
    balances: &[(i64, Decimal)],
    center: Option<i64>,
) -> Result<()> {
    let frozen: Vec<_> = balances
        .iter()
        .map(|(id, a)| json!([id, a.to_string()]))
        .collect();
    let row=tx.query("INSERT INTO stock_cost_publication(company_id,distribution_id,journal_id,recognition_date,label,balances,state,submitted_by,analytic_account_id,batch_key)
        SELECT d.company_id,d.id,d.journal_id,d.recognition_date,$5,$6,'pending',$7,$8,concat(pg_current_xact_id()::text,'-',coalesce(d.site_id,0),'-',$7::bigint) FROM stock_cost_distribution d
        WHERE d.id=$1 AND d.company_id=$2 AND d.journal_id=$3 AND d.recognition_date=$4 AND d.account_move_id IS NULL RETURNING id,batch_key",
        &[&distribution,&company,&journal,&date,&label,&Json::Array(frozen),&env.uid(),&center]).await?;
    let row = row.first().ok_or_else(|| {
        Error::invariant("The inventory distribution does not match its publication.")
    })?;
    let id: i64 = row.try_get(0).map_err(db)?;
    let batch: &str = row.try_get(1).map_err(db)?;
    if tx.query("SELECT 1 FROM stock_cost_publication WHERE company_id=$1 AND batch_key=$2 AND id<$3 AND state='pending' LIMIT 1",&[&company,&batch,&id]).await?.is_empty(){
        schedule(env,tx,batch,company).await?;
    }
    Ok(())
}

pub(crate) async fn require_settled(
    tx: &mut Transaction,
    company: i64,
    book: i64,
    date: Date,
) -> Result<()> {
    if !tx.query("SELECT 1 FROM stock_cost_publication p JOIN stock_cost_distribution d ON d.id=p.distribution_id
        WHERE p.company_id=$1 AND d.book_id=$2 AND p.recognition_date<=$3 AND p.state='pending' LIMIT 1",&[&company,&book,&date]).await?.is_empty(){
        return Err(Error::validation("Inventory journal entries are awaiting publication for this period. Review Pending Inventory Journals before closing."));
    }
    Ok(())
}

#[methods(Publication, addon = "valuation")]
impl Publication {
    #[compute(depends=["state","batch_key"], depends_context=["uid","allowed_company_ids"])]
    async fn _compute_worker_status(
        this: &RecordSet<Publication>,
        tx: &mut Transaction,
        out: &mut Assign<'_, Publication>,
    ) -> Result<()> {
        this.as_records().check_access(tx, Operation::Read).await?;
        let ids = this.as_records().ids();
        let rows = tx
            .query(
                include_str!("publication_status.sql"),
                &[&ids, &KIND, &ITEM_FAILURE],
            )
            .await?;
        let mut visible = BTreeMap::new();
        for row in rows {
            let (status, detail) = worker_status(
                row.try_get(1).map_err(db)?,
                row.try_get(2).map_err(db)?,
                row.try_get(3).map_err(db)?,
                row.try_get(4).map_err(db)?,
                row.try_get(5).map_err(db)?,
                row.try_get(7).map_err(db)?,
            )?;
            let at: Option<DateTime> = row.try_get(6).map_err(db)?;
            visible.insert(row.try_get::<_, i64>(0).map_err(db)?, (status, detail, at));
        }
        for (i, id) in ids.iter().enumerate() {
            let (status, detail, at) = visible
                .get(id)
                .ok_or_else(|| Error::missing("Inventory publication no longer exists."))?;
            out.set(
                i,
                Publication::WORKER_STATUS,
                Some(Arc::<str>::from(status.as_str())),
            )?;
            out.set(i, Publication::FAILURE_DETAIL, detail.map(Arc::<str>::from))?;
            out.set(i, Publication::FAILED_AT, *at)?;
        }
        Ok(())
    }

    #[compute(depends=["distribution_id"],depends_context=["uid","allowed_company_ids"])]
    async fn _compute_source(
        this: &RecordSet<Publication>,
        tx: &mut Transaction,
        out: &mut Assign<'_, Publication>,
    ) -> Result<()> {
        let queue = this.as_records();
        let env = this.env();
        let links = queue.cells(tx, "distribution_id").await?;
        let distributions = queue
            .related(tx, "distribution_id")
            .await?
            .filtered_access(tx, Operation::Read)
            .await?;
        let mut products = BTreeMap::new();
        if tx
            .has_field_access(env, "stock.cost.distribution", "product_id", FieldOp::Read)
            .await?
        {
            let allowed: BTreeSet<_> = distributions
                .related(tx, "product_id")
                .await?
                .filtered_access(tx, Operation::Read)
                .await?
                .ids()
                .into_iter()
                .collect();
            for (source, product) in distributions
                .ids()
                .into_iter()
                .zip(distributions.cells(tx, "product_id").await?)
            {
                if let Cell::Id(product) = product
                    && allowed.contains(&product)
                {
                    products.insert(source, product);
                }
            }
        }
        for (i, link) in links.iter().enumerate() {
            let source = match link {
                Cell::Id(id) if products.contains_key(id) => Some(*id),
                _ => None,
            };
            out.set(
                i,
                Publication::VISIBLE_DISTRIBUTION_ID,
                source.and_then(RecId::from_real),
            )?;
            out.set(
                i,
                Publication::SOURCE_PRODUCT_ID,
                source
                    .and_then(|id| products.get(&id).copied())
                    .and_then(RecId::from_real),
            )?;
        }
        Ok(())
    }

    #[method]
    async fn _publish_step(
        this: &RecordSet<Publication>,
        tx: &mut Transaction,
        args: StepArgs,
    ) -> Result<StepOutcome> {
        let env = this.env();
        let batch = args.payload["batch"]
            .as_str()
            .filter(|s| !s.is_empty() && s.len() < 100)
            .ok_or_else(|| Error::validation("Missing inventory publication batch."))?;
        let co = args.payload["company"]
            .as_i64()
            .filter(|x| *x > 0)
            .ok_or_else(|| Error::validation("Missing inventory company."))?;
        if !env.companies()?.iter().any(|c| c.get() == co) {
            return Err(Error::access(
                "The inventory posting company is unavailable.",
            ));
        }
        // Commit one journal per step; a faulty later source cannot roll back an earlier one.
        let rows=tx.query("SELECT p.state,p.submitted_by,p.journal_id,p.recognition_date,p.label,p.balances,p.distribution_id,
                  d.event,d.book_id,d.move_line_id,d.serial_id,d.account_move_id,p.analytic_account_id,p.id
             FROM stock_cost_publication p JOIN stock_cost_distribution d ON d.id=p.distribution_id AND d.company_id=p.company_id
             WHERE p.batch_key=$1 AND p.company_id=$2 AND p.state='pending' ORDER BY p.id LIMIT 1 FOR UPDATE OF p,d",&[&batch,&co]).await?;
        let Some(row) = rows.first() else {
            return Ok(StepOutcome::done(json!({"batch":batch}), 0));
        };
        let id: i64 = row.try_get(13).map_err(db)?;
        let owner: i64 = row.try_get(1).map_err(db)?;
        if owner != env.uid() && !tx.has_group(env, "account.group_account_manager").await? {
            return Err(Error::access(
                "Only the originator or an accounting manager can publish this inventory journal.",
            ));
        }
        if row.try_get::<_, Option<i64>>(11).map_err(db)?.is_some() {
            return Err(item_error(
                id,
                Error::invariant("The pending inventory distribution already has a voucher."),
            ));
        }
        let date: Date = row.try_get(3).map_err(db)?;
        let amount: Json = row.try_get(5).map_err(db)?;
        let voucher = crate::ledger::post_entry_with_dimension(
            env,
            tx,
            co,
            row.try_get(2).map_err(db)?,
            date,
            row.try_get(4).map_err(db)?,
            &legs(&amount).map_err(|e| item_error(id, e))?,
            row.try_get(12).map_err(db)?,
        )
        .await
        .map_err(|e| item_error(id, e))?
        .ok_or_else(|| {
            item_error(
                id,
                Error::invariant("A frozen publication requires a journal."),
            )
        })?;
        let source: i64 = row.try_get(6).map_err(db)?;
        tx.execute(
            "UPDATE stock_cost_distribution SET account_move_id=$2 WHERE id=$1",
            &[&source, &voucher],
        )
        .await?;
        if row.try_get::<_, &str>(7).map_err(db)? == "transfer_out" {
            tx.execute("UPDATE stock_cost_distribution SET account_move_id=$4 WHERE company_id=$1 AND book_id=$2 AND move_line_id=$3 AND serial_id IS NOT DISTINCT FROM $5 AND event='transfer_in'",
              &[&co,&row.try_get::<_,i64>(8).map_err(db)?,&row.try_get::<_,Option<i64>>(9).map_err(db)?,&voucher,&row.try_get::<_,Option<i64>>(10).map_err(db)?]).await?;
        }
        tx.execute(
            "UPDATE stock_cost_publication SET state='posted',account_move_id=$2 WHERE id=$1",
            &[&id, &voucher],
        )
        .await?;
        tx.invalidate_model("stock.cost.distribution", Some(&["account_move_id"]))
            .await?;
        tx.invalidate_model(
            "stock.cost.publication",
            Some(&["account_move_id", "state"]),
        )
        .await?;
        let progress = json!({"batch":batch,"publication":id,"voucher":voucher});
        if tx.query("SELECT 1 FROM stock_cost_publication WHERE company_id=$1 AND batch_key=$2 AND state='pending' LIMIT 1",&[&co,&batch]).await?.is_empty(){
            Ok(StepOutcome::done(progress,1))
        }else{Ok(StepOutcome::more(progress,1,None))}
    }

    #[method]
    #[rpc(effect=write)]
    async fn action_retry(this: &RecordSet<Publication>, tx: &mut Transaction) -> Result<()> {
        let rows = this.as_records();
        rows.check_access(tx, Operation::Read).await?;
        if !tx
            .has_group(this.env(), "account.group_account_manager")
            .await?
        {
            return Err(Error::access(
                "Accounting manager access is required to retry inventory publication.",
            ));
        }
        for r in tx.query("SELECT DISTINCT batch_key,company_id FROM stock_cost_publication WHERE id=ANY($1) AND state='pending' ORDER BY company_id,batch_key",&[&rows.ids()]).await? {
            schedule(this.env(),tx,r.try_get(0).map_err(db)?,r.try_get(1).map_err(db)?).await?;
        }
        tx.invalidate_model(
            "stock.cost.publication",
            Some(&["worker_status", "failed_at", "failure_detail"]),
        )
        .await?;
        Ok(())
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn distinguish_failing_journal_waiting_items_and_batch_without_exposing_raw_text() {
        let failed = |blocker| {
            worker_status(
                "pending",
                Some("dead"),
                Some(1),
                Some(8),
                Some("validation"),
                blocker,
            )
            .unwrap()
        };
        assert!(failed(Some(true)).0.contains("Blocking journal"));
        assert!(failed(Some(false)).0.contains("Waiting behind"));
        assert!(failed(None).0.contains("Batch failure"));
        assert!(failed(Some(true)).1.unwrap().contains("period locks"));
        assert_eq!(
            worker_status("posted", None, None, None, None, None).unwrap(),
            ("Posted".into(), None)
        );
        assert!(
            worker_status("pending", None, None, None, None, None)
                .unwrap()
                .0
                .contains("missing")
        );
        let status = worker_status(
            "pending",
            Some("ready"),
            Some(2),
            Some(8),
            Some("unknown detail"),
            None,
        )
        .unwrap();
        assert!(status.0.contains("Waiting for retry"));
        assert!(!format!("{status:?}").contains("unknown detail"));
        let error = item_error(17, Error::validation("detail"));
        assert_eq!(
            error.message(),
            "Inventory journal rejected for publication 17"
        );
        assert_eq!(
            item_error(17, Error::db("database")).kind(),
            ErrorKind::Database
        );
    }
    #[test]
    fn posting_payload_preserves_signed_decimal_text() {
        let parsed = legs(&json!([
            [3, "9999999999999999.91"],
            [1, "-9999999999999999.91"]
        ]))
        .unwrap();
        assert_eq!(parsed[0].1, -parsed[1].1);
        assert!(legs(&json!([[0, "9"]])).is_err());
        assert!(legs(&json!([[2, 0.1]])).is_err());
    }
}
