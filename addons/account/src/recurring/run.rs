// SPDX-License-Identifier: MIT OR Apache-2.0
//! An accountant's period-close run for deferred revenue and prepaid expenses.

use super::{db, resolve_default_today};
use crate::fiscal::ensure::ANCESTOR_OF_C;
use erp_sdk::{Operation, prelude::*, serde_json::json};

#[model(name = "account.deferral.run", description = "Deferral Run",
    order = "cutoff_date desc, id desc", check_company_auto = true,
    company_access = direct(field = "company_id", branch = "exact", empty = "deny"))]
pub struct AccountDeferralRun {
    #[field(char, required = true, default = "Deferral Run", string = "Run Name")]
    pub name: Option<Arc<str>>,
    #[field(many2one, comodel = "res.company", required = true)]
    pub company_id: Option<RecId>,
    #[field(date, required = true, string = "Cutoff Date")]
    pub cutoff_date: Option<Date>,
    #[field(selection, required = true, readonly = true, copy = false, default = "draft",
        selection = [("draft", "Draft"), ("done", "Completed")], string = "Status")]
    pub state: Option<Arc<str>>,
    #[field(
        integer,
        compute = "_compute_due",
        readonly = true,
        string = "Periods Due"
    )]
    pub due_count: i32,
    #[field(
        integer,
        readonly = true,
        copy = false,
        default = 0,
        string = "Periods Posted"
    )]
    pub posted_count: i32,
    #[field(
        integer,
        readonly = true,
        copy = false,
        default = 0,
        string = "Periods Not Posted"
    )]
    pub failed_count: i32,
    #[field(
        text,
        readonly = true,
        copy = false,
        string = "Periods Requiring Attention"
    )]
    pub failure_details: Option<Arc<str>>,
}

async fn schedules(tx: &mut Transaction, env: &Env, company: i64, cutoff: Date) -> Result<Records> {
    env.records("account.recurring.entry")?
        .search(
            tx,
            &Domain::from_json(&json!([
                ["company_id", "=", company],
                ["state", "=", "running"],
                ["next_date", "<=", cutoff.to_string()],
                ["entry_kind", "in", ["deferred_expense", "deferred_revenue"]]
            ]))?,
        )
        .await
}

fn planned(ids: Vec<i64>, cutoff: Date) -> Result<Domain> {
    Ok(Domain::and([
        Domain::field("entry_id")?.in_(ids),
        Domain::field("state")?.eq("planned"),
        Domain::field("date")?.le(cutoff.to_string()),
    ]))
}

fn protect_outcome(vals: &RawVals) -> Result<()> {
    if [
        "state",
        "due_count",
        "posted_count",
        "failed_count",
        "failure_details",
    ]
    .iter()
    .any(|name| vals.contains(name))
    {
        return Err(Error::validation(
            "Deferral run status and results are maintained by posting.",
        ));
    }
    Ok(())
}

async fn lock_drafts(tx: &mut Transaction, records: &Records, op: Operation) -> Result<()> {
    records.check_access(tx, op).await?;
    tx.flush().await?;
    let rows = tx.query(
        "SELECT state::text FROM account_deferral_run WHERE id = ANY($1) ORDER BY id FOR UPDATE",
        &[&records.ids()],
    ).await?;
    for row in rows {
        if row.try_get::<_, String>(0).map_err(db)? != "draft" {
            return Err(Error::user(
                "Completed deferral runs cannot be changed or posted again.",
            ));
        }
    }
    Ok(())
}

/// The normal posting action can move a locked journal into an open period.
/// A close must never create that journal after the accountant's cutoff.
async fn post_period(
    tx: &mut Transaction,
    entry: &Records,
    period: i64,
    cutoff: Date,
) -> Result<()> {
    let locked = tx
        .query(
            "SELECT p.date FROM account_recurring_period p \
             JOIN account_recurring_entry e ON e.id = p.entry_id \
             JOIN res_company c ON c.id = e.company_id \
             WHERE p.id = $1 AND (EXISTS (SELECT 1 FROM account_fiscal_period f \
                 WHERE f.company_id = c.id AND p.date BETWEEN f.date_from AND f.date_to \
                 AND f.status IN ('hard_locking', 'hard_locked')) \
               OR EXISTS (SELECT 1 FROM res_company a \
                 WHERE starts_with(c.parent_path, a.parent_path) AND a.hard_lock_date >= p.date))",
            &[&period],
        )
        .await?;
    if let Some(row) = locked.first() {
        let date: Date = row.try_get(0).map_err(db)?;
        return Err(Error::user(format!(
            "The period of {date} is hard locked. Post it from its schedule to date the journal \
             in the first open month."
        )));
    }
    entry
        .call::<_, ()>(tx, "action_post_next_entry", ())
        .await?;
    let rows = tx
        .query(
            "SELECT m.date FROM account_recurring_period p JOIN account_move m ON m.id = p.move_id \
         WHERE p.id = $1 AND p.state = 'posted'",
            &[&period],
        )
        .await?;
    let date: Date = rows
        .first()
        .ok_or_else(|| Error::invariant("The posted recognition period has no journal."))?
        .try_get(0)
        .map_err(db)?;
    if date > cutoff {
        return Err(Error::user(format!(
            "The journal would be dated {date}, after the run cutoff {cutoff}."
        )));
    }
    Ok(())
}

#[methods(AccountDeferralRun, addon = "account")]
impl AccountDeferralRun {
    #[method(override)]
    async fn default_get(
        this: &RecordSet<Self>,
        tx: &mut Transaction,
        names: Vec<String>,
        sup: Super,
    ) -> Result<erp_sdk::ValueMap> {
        let mut vals: erp_sdk::ValueMap = sup.call(tx, this.as_records(), (names.clone(),)).await?;
        if names.iter().any(|n| n == "company_id")
            && let Some(company) = this.env().company_id()?
        {
            vals.entry("company_id".to_owned())
                .or_insert(Value::Int(company));
        }
        if names.iter().any(|n| n == "cutoff_date") && !vals.contains_key("cutoff_date") {
            vals.insert(
                "cutoff_date".into(),
                Value::Date(resolve_default_today(tx, this.env()).await?),
            );
        }
        Ok(vals)
    }

    #[method(override)]
    async fn create(
        this: &RecordSet<Self>,
        tx: &mut Transaction,
        mut vals_list: Vec<RawVals>,
        sup: Super,
    ) -> Result<Records> {
        for vals in &mut vals_list {
            protect_outcome(vals)?;
            // Keep default_* context values from supplying a finished run or fabricated results.
            vals.insert("state".into(), Cell::Str("draft".into()));
            vals.insert("posted_count".into(), Cell::Int(0));
            vals.insert("failed_count".into(), Cell::Int(0));
            vals.insert("failure_details".into(), Cell::Null);
        }
        sup.call(tx, this.as_records(), (vals_list,)).await
    }

    #[method(override)]
    async fn write(
        this: &RecordSet<Self>,
        tx: &mut Transaction,
        vals: RawVals,
        sup: Super,
    ) -> Result<()> {
        protect_outcome(&vals)?;
        lock_drafts(tx, this.as_records(), Operation::Write).await?;
        sup.call(tx, this.as_records(), (vals,)).await
    }

    #[method(override)]
    async fn unlink(this: &RecordSet<Self>, tx: &mut Transaction, sup: Super) -> Result<()> {
        lock_drafts(tx, this.as_records(), Operation::Unlink).await?;
        sup.call(tx, this.as_records(), ()).await
    }

    #[compute(depends = ["company_id", "cutoff_date", "state"], depends_context = ["uid", "allowed_company_ids"])]
    async fn _compute_due(
        this: &RecordSet<Self>,
        tx: &mut Transaction,
        out: &mut Assign<'_, Self>,
    ) -> Result<()> {
        let companies = this.mapped(tx, Self::COMPANY_ID).await?;
        let dates = this.mapped(tx, Self::CUTOFF_DATE).await?;
        let periods = this.env().records("account.recurring.period")?;
        for (idx, (company, date)) in companies.into_iter().zip(dates).enumerate() {
            let count = if let (Some(company), Some(date)) = (company, date) {
                let entries = schedules(tx, this.env(), company.get(), date).await?;
                periods
                    .search_count(tx, &planned(entries.ids(), date)?, None)
                    .await?
            } else {
                0
            };
            out.set(
                idx,
                Self::DUE_COUNT,
                i32::try_from(count)
                    .map_err(|_| Error::invariant("Too many recognition periods to count."))?,
            )?;
        }
        Ok(())
    }

    /// Recheck eligible periods under their schedule locks. A failed period never advances the schedule.
    #[method]
    #[rpc(effect = write)]
    pub async fn action_post_due(this: &RecordSet<Self>, tx: &mut Transaction) -> Result<()> {
        let run = this.ensure_one()?;
        lock_drafts(tx, run.as_records(), Operation::Write).await?;
        let rid = run.as_records().ids()[0];
        let criteria = tx
            .query(
                &format!(
                    "SELECT c.id::int8, r.cutoff_date, \
                       (SELECT max(a.hard_lock_date) FROM res_company a WHERE {ANCESTOR_OF_C}) \
                     FROM account_deferral_run r JOIN res_company c ON c.id=r.company_id \
                     WHERE r.id=$1"
                ),
                &[&rid],
            )
            .await?;
        let row = criteria
            .first()
            .ok_or_else(|| Error::missing("Deferral run no longer exists."))?;
        let company: i64 = row.try_get(0).map_err(db)?;
        let cutoff: Date = row.try_get(1).map_err(db)?;
        let hard_lock: Option<Date> = row.try_get(2).map_err(db)?;
        let visible = schedules(tx, run.env(), company, cutoff).await?;
        let locked = tx.query(
            "SELECT id::int8 FROM account_recurring_entry WHERE id = ANY($1) AND company_id = $2 \
             AND state = 'running' AND next_date <= $3 AND entry_kind IN ('deferred_expense','deferred_revenue') \
             ORDER BY id FOR UPDATE",
            &[&visible.ids(), &company, &cutoff],
        ).await?;
        let ids = locked
            .iter()
            .map(|row| row.try_get::<_, i64>(0).map_err(db))
            .collect::<Result<Vec<_>>>()?;
        let periods = run
            .env()
            .records("account.recurring.period")?
            .search(tx, &planned(ids, cutoff)?)
            .await?;
        let rows = tx.query(
            "SELECT e.id::int8, e.name::text, p.sequence, p.date, COALESCE(e.posted_periods,0), p.id::int8 \
             FROM account_recurring_period p JOIN account_recurring_entry e ON e.id = p.entry_id \
             WHERE p.id = ANY($1) ORDER BY e.id, p.sequence",
            &[&periods.ids()],
        ).await?;
        if rows.is_empty() {
            return Err(Error::user(format!(
                "No recognition periods are due on or before {cutoff}."
            )));
        }
        let mut posted = 0_i32;
        let mut failures = Vec::new();
        let mut previous = None;
        let mut expected = 0;
        let entries = run.env().records("account.recurring.entry")?;
        for row in rows {
            let id: i64 = row.try_get(0).map_err(db)?;
            let sequence: i32 = row.try_get(2).map_err(db)?;
            let date: Date = row.try_get(3).map_err(db)?;
            if previous != Some(id) {
                expected = row.try_get::<_, i32>(4).map_err(db)? + 1;
                previous = Some(id);
            }
            // A record rule may hide a preceding period, or it may have failed earlier in this run.
            // The one-period action always posts the next period; never call it for a different one.
            let reason = if sequence != expected {
                Some("A preceding recognition period still needs to be posted.".to_owned())
            } else if hard_lock >= Some(date) {
                // the schedule would date the journal in the first open month: that is the
                // accountant's decision, not the one of a close
                Some(
                    "The period is hard locked. Post it from its schedule to date the journal in \
                     the first open month."
                        .to_owned(),
                )
            } else {
                let entry = entries.browse([id])?;
                let period: i64 = row.try_get(5).map_err(db)?;
                match tx
                    .savepoint(async |tx| post_period(tx, &entry, period, cutoff).await)
                    .await
                {
                    Ok(()) => {
                        posted += 1;
                        expected += 1;
                        None
                    }
                    Err(error) if super::is_posting_refusal(&error) => {
                        Some(error.message().chars().take(2000).collect())
                    }
                    Err(error) => return Err(error),
                }
            };
            if let Some(reason) = reason {
                let name: String = row.try_get(1).map_err(db)?;
                failures.push(format!("{name} — period {sequence} ({date}): {reason}"));
            }
        }
        let failed = i32::try_from(failures.len())
            .map_err(|_| Error::invariant("Too many refused periods to count."))?;
        let details = failures.join("\n");
        tx.execute(
            "UPDATE account_deferral_run SET state = 'done', posted_count = $2, failed_count = $3, \
             failure_details = $4, write_uid = $5, write_date = now() AT TIME ZONE 'UTC' WHERE id = $1",
            &[&rid, &posted, &failed, &details, &run.env().uid()],
        ).await?;
        tx.invalidate_records(run.as_records(), None).await
    }
}
