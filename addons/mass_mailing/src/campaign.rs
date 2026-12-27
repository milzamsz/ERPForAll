// SPDX-License-Identifier: MIT OR Apache-2.0
use super::*;
use crate::tracking;
use erp_sdk::jobs::{
    EnqueueRequest, HandlerRef, JobKey, JobKindDecl, JobKindRequirement, OnDuplicate, StepArgs,
    StepOutcome, When,
};
use erp_sdk::{ErrorKind, SearchOptions, TimestampTz, serde_json::json};
use std::collections::{BTreeMap, BTreeSet};

#[model(name="mailing.mailing",description="Email Campaign",inherit=[Attribution],order="id desc",
company_access=direct(field="company_id",branch="exact",empty="deny"),check_company_auto=true)]
pub struct Mailing {
    #[field(char, required)]
    pub name: Option<Arc<str>>,
    #[field(
        many2one,
        comodel = "res.company",
        required,
        ondelete = "restrict",
        index
    )]
    pub company_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "mailing.list",
        required,
        check_company,
        ondelete = "restrict"
    )]
    pub list_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "mail.document.template",
        required,
        ondelete = "restrict"
    )]
    pub template_id: Option<RecId>,
    #[field(char, string = "Recipient audience tag")]
    pub audience_tag: Option<Arc<str>>,
    #[field(
        many2one,
        comodel = "link.tracker",
        check_company,
        ondelete = "restrict",
        string = "Tracked link"
    )]
    pub tracked_link_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "crm.team",
        check_company,
        index,
        ondelete = "restrict",
        string = "Sales team"
    )]
    pub team_id: Option<RecId>,
    #[field(datetime, copy = false)]
    pub scheduled_at: Option<DateTime>,
    #[field(selection,selection=[("draft","Draft"),("scheduled","Scheduled"),("queued","Queued"),("cancelled","Cancelled")],required,default="draft",readonly)]
    pub state: Option<Arc<str>>,
    #[field(boolean, compute = "_stalled", string = "Sending stopped")]
    pub stalled: bool,
    #[field(integer, compute = "_failed_count", string = "Failed deliveries")]
    pub failed_count: i32,
    #[field(text, readonly, copy = false, groups = ".")]
    pub frozen_subject: Option<Arc<str>>,
    #[field(text, readonly, copy = false, groups = ".")]
    pub frozen_body: Option<Arc<str>>,
    #[field(one2many, comodel = "mailing.trace", inverse_name = "mailing_id")]
    pub trace_ids: Vec<RecId>,
}

const KIND: &str = "mass_mailing.send_campaign";
erp_sdk::jobs::register_job_kind!(
    CAMPAIGN_JOB,
    JobKindDecl::new(
        "mass_mailing",
        KIND,
        HandlerRef::Step {
            model: "mailing.mailing",
            method: "_send_chunk"
        }
    )
    .max_attempts(5)
);
pub fn job_kinds() -> &'static [JobKindRequirement] {
    std::hint::black_box(&CAMPAIGN_JOB);
    const REQUIRED: [JobKindRequirement; 1] =
        [JobKindRequirement::new(KIND, "erp-addon-mass-mailing")];
    &REQUIRED
}

const BATCH: u64 = 40;
const MANAGED: [&str; 4] = ["state", "trace_ids", "frozen_subject", "frozen_body"];
fn managed(vals: &RawVals) -> bool {
    MANAGED.iter().any(|name| vals.contains(name))
}
fn job_key(campaign: i64) -> Result<JobKey> {
    JobKey::new(&format!("mailing:{campaign}"))
}

/// Lock the campaign for one of its actions and return its present state. The sending job holds it
/// almost without a pause, so an action has to wait for the end of the chunk.
async fn locked(tx: &mut Transaction, campaign: &Records) -> Result<String> {
    campaign.check_access(tx, Operation::Write).await?;
    tx.query(
        "SELECT FROM mailing_mailing WHERE id=$1 FOR NO KEY UPDATE",
        &[&campaign.int()?],
    )
    .await?;
    tx.invalidate_records(campaign, None).await?;
    text(tx, campaign, "state").await
}

/// Without this check every delivery fails in the technical outbox, out of the operator's sight.
async fn can_send(tx: &mut Transaction, env: &Env, campaign: &Records) -> Result<()> {
    let company = company(env)?;
    if campaign.cell(tx, "company_id").await? != Cell::Id(company) {
        return Err(Error::access("Select the company that owns this campaign."));
    }
    tracking::origin(tx)?;
    let relay = env.generation_attachment::<erp_addon_mail::outgoing::TransportService>()?;
    match relay.0.prepare(tx, company).await {
        Ok(_) => Ok(()),
        Err(e) if e.retries_transaction() || e.kind() == ErrorKind::Database => Err(e),
        Err(_) => Err(Error::validation(
            "This company cannot send email yet. Ask an administrator to check its outgoing mail server, then try again.",
        )),
    }
}

#[methods(Mailing, addon = "mass_mailing")]
impl Mailing {
    #[method(override)]
    async fn create(
        this: &RecordSet<Mailing>,
        tx: &mut Transaction,
        mut values: Vec<RawVals>,
        sup: Super,
    ) -> Result<Records> {
        for vals in &mut values {
            if managed(vals) {
                return Err(Error::access("New campaigns start in draft."));
            }
            company_default(this.env(), vals)?;
        }
        sup.call(
            tx,
            &this
                .as_records()
                .with_env(this.env().without_default_overrides()),
            (values,),
        )
        .await
    }
    #[method(override)]
    async fn write(
        this: &RecordSet<Mailing>,
        tx: &mut Transaction,
        vals: RawVals,
        sup: Super,
    ) -> Result<()> {
        let rows = this.as_records();
        rows.check_access(tx, Operation::Write).await?;
        rows.lock_for_update(tx, true).await?;
        tx.invalidate_records(rows, Some(&["state"])).await?;
        if managed(&vals)
            || vals.contains("company_id")
            || rows
                .cells(tx, "state")
                .await?
                .iter()
                .any(|state| *state != Cell::Str("draft".into()))
        {
            return Err(Error::validation("Only draft campaigns can be edited."));
        }
        sup.call(tx, rows, (vals,)).await
    }
    #[method(override)]
    async fn upsert(
        _this: &RecordSet<Mailing>,
        _tx: &mut Transaction,
        _call: erp_sdk::UpsertCall,
        _sup: Super,
    ) -> Result<erp_sdk::UpsertResult> {
        Err(Error::validation(
            "Create a draft campaign before scheduling.",
        ))
    }
    /// The job ended before the campaign reached every recipient, or an administrator removed it.
    #[compute(depends=["state"])]
    async fn _stalled(
        this: &RecordSet<Mailing>,
        tx: &mut Transaction,
        out: &mut Assign<'_, Mailing>,
    ) -> Result<()> {
        let rows=tx.query("SELECT m.id::bigint FROM mailing_mailing m WHERE m.id=ANY($1::bigint[]) AND m.state='scheduled'
            AND NOT EXISTS (SELECT FROM erp_job j WHERE j.kind=$2 AND j.dedup_key='mailing:'||m.id AND j.state<>'dead')",&[&this.as_records().ids(),&KIND]).await?;
        let stalled = rows
            .iter()
            .map(|row| row.try_get(0).map_err(|_| invalid()))
            .collect::<Result<BTreeSet<i64>>>()?;
        for (index, id) in this.as_records().rec_ids().iter().enumerate() {
            let stopped = id.as_real().is_some_and(|id| stalled.contains(&id.get()));
            out.set(index, Mailing::STALLED, stopped)?;
        }
        Ok(())
    }
    #[compute(depends=["state"])]
    async fn _failed_count(
        this: &RecordSet<Mailing>,
        tx: &mut Transaction,
        out: &mut Assign<'_, Mailing>,
    ) -> Result<()> {
        let rows=tx.query("SELECT t.mailing_id::bigint,count(*)::int FROM mail_outgoing o JOIN mailing_trace t ON t.id=o.source_id
            WHERE o.company_id IN (SELECT company_id FROM mailing_mailing WHERE id=ANY($1::bigint[])) AND o.state='failed'
              AND o.source_model='mailing.trace' AND t.mailing_id=ANY($1::bigint[]) GROUP BY t.mailing_id",&[&this.as_records().ids()]).await?;
        let failed = rows
            .iter()
            .map(|row| {
                Ok((
                    row.try_get(0).map_err(|_| invalid())?,
                    row.try_get(1).map_err(|_| invalid())?,
                ))
            })
            .collect::<Result<BTreeMap<i64, i32>>>()?;
        for (index, id) in this.as_records().rec_ids().iter().enumerate() {
            let count = id.as_real().and_then(|id| failed.get(&id.get()).copied());
            out.set(index, Mailing::FAILED_COUNT, count.unwrap_or(0))?;
        }
        Ok(())
    }
    /// Queue a draft, or continue a scheduled campaign whose job stopped. Each contact has one
    /// delivery per campaign, so a second run reaches only those who are still missing.
    #[method]
    #[rpc(effect=write)]
    async fn action_schedule(this: &RecordSet<Mailing>, tx: &mut Transaction) -> Result<()> {
        let campaign = this.as_records().ensure_one()?;
        let state = locked(tx, campaign).await?;
        let draft = state == "draft";
        if !draft && state != "scheduled" {
            return Err(Error::user(
                "This campaign was already queued or cancelled. Duplicate it to send it again.",
            ));
        }
        // A job that still runs reaches everybody; it must not be waited for under this lock.
        if !draft && campaign.cell(tx, "stalled").await? != Cell::Bool(true) {
            return Ok(());
        }
        can_send(tx, this.env(), campaign).await?;
        let id = campaign.int()?;
        if draft {
            let template = campaign.related(tx, "template_id").await?;
            let subject = text(tx, &template, "subject").await?;
            let body = text(tx, &template, "body").await?;
            if subject.trim().is_empty()
                || subject.chars().any(char::is_control)
                || body.trim().is_empty()
            {
                return Err(Error::validation(
                    "Enter a subject and body on the email template.",
                ));
            }
            if body.contains("{link}") {
                let link = campaign.related(tx, "tracked_link_id").await?;
                if link.is_empty() || link.cell(tx, "active").await? != Cell::Bool(true) {
                    return Err(Error::validation(
                        "Select an active tracked link; the template uses {link}.",
                    ));
                }
            }
            // The job skips the same contacts and would end as queued without telling anybody. For a
            // later date they may still subscribe.
            let at = campaign.cell(tx, "scheduled_at").await?;
            let later = matches!(at, Cell::DateTime(at) if at > DateTime::now());
            if !later
                && tx
                    .query(
                        "SELECT FROM mailing_mailing m JOIN mailing_contact c ON c.list_id=m.list_id
                        WHERE m.id=$1 AND c.consent AND (COALESCE(m.audience_tag,'')='' OR c.audience_tag=m.audience_tag)
                          AND NOT EXISTS (SELECT FROM mailing_blacklist b WHERE b.company_id=m.company_id AND b.email=c.email) LIMIT 1",
                        &[&id],
                    )
                    .await?
                    .is_empty()
            {
                return Err(Error::validation(
                    "No subscribed contact matches this audience. Check the mailing list and the audience tag; a tag must match exactly.",
                ));
            }
            tx.execute("UPDATE mailing_mailing SET state='scheduled',frozen_subject=$2,frozen_body=$3 WHERE id=$1",&[&id,&subject,&body]).await?;
        }
        let mut req = EnqueueRequest::new(KIND)
            .payload(&json!({"id":id}))?
            .dedup(job_key(id)?, OnDuplicate::Keep);
        if let Cell::DateTime(at) = campaign.cell(tx, "scheduled_at").await? {
            req = req.at(When::At(TimestampTz::from_unix_micros(at.micros())?));
        }
        let job = tx.enqueue(this.env(), req).await?;
        if draft && !job.is_new() {
            return Err(Error::user(
                "The cancelled send is still stopping. Queue the campaign again in a moment.",
            ));
        }
        tx.invalidate_records(campaign, None).await
    }
    /// Stop the send. A campaign that reached nobody returns to draft for correction. Deliveries
    /// that still wait in the outbox are refused by the preflight of a cancelled campaign.
    #[method]
    #[rpc(effect=write)]
    async fn action_cancel(this: &RecordSet<Mailing>, tx: &mut Transaction) -> Result<()> {
        let campaign = this.as_records().ensure_one()?;
        if locked(tx, campaign).await? != "scheduled" {
            return Err(Error::user(
                "Only a scheduled campaign can be cancelled. Reload the page to see its present status.",
            ));
        }
        let id = campaign.int()?;
        let key = job_key(id)?;
        // A running job is left alone: it holds its own row while it waits for this campaign, and
        // its next chunk reads the new status and ends. The colleague who queued a waiting job may
        // have left, so the job of any user is cancelled.
        if !tx
            .query(
                "SELECT FROM erp_job WHERE kind=$1 AND dedup_key=$2 AND state IN ('ready','held')",
                &[&KIND, &key.as_str()],
            )
            .await?
            .is_empty()
        {
            tx.job_cancel_by_key(&this.env().sudo(true), KIND, &key)
                .await?;
        }
        tx.execute("UPDATE mailing_mailing SET state=CASE WHEN EXISTS (SELECT FROM mailing_trace WHERE mailing_id=$1) THEN 'cancelled' ELSE 'draft' END WHERE id=$1",&[&id]).await?;
        tx.invalidate_records(campaign, None).await
    }
    /// Send again what the relay refused, once its cause is repaired.
    #[method]
    #[rpc(effect=write)]
    async fn action_retry_failed(this: &RecordSet<Mailing>, tx: &mut Transaction) -> Result<()> {
        let campaign = this.as_records().ensure_one()?;
        if locked(tx, campaign).await? == "cancelled" {
            return Err(Error::user("A cancelled campaign sends no more email."));
        }
        can_send(tx, this.env(), campaign).await?;
        let failed = tracking::failed(tx, campaign.int()?).await?;
        if failed.is_empty() {
            return Err(Error::user("This campaign has no failed deliveries."));
        }
        erp_addon_mail::outgoing::retry_failed(tx, this.env(), &failed).await?;
        tx.invalidate_records(campaign, None).await
    }
    #[method]
    async fn _send_chunk(
        this: &RecordSet<Mailing>,
        tx: &mut Transaction,
        args: StepArgs,
    ) -> Result<StepOutcome> {
        let id = args.payload["id"].as_i64().ok_or_else(invalid)?;
        let campaign = this.as_records().browse([id])?;
        campaign.check_access(tx, Operation::Write).await?;
        let rows=tx.query("SELECT list_id, audience_tag::text, frozen_subject::text, frozen_body::text,tracked_link_id,EXISTS (SELECT FROM mailing_trace WHERE mailing_id=$1) FROM mailing_mailing WHERE id=$1 AND company_id=$2 AND state='scheduled' FOR UPDATE",&[&id,&company(this.env())?]).await?;
        let Some(config) = rows.first() else {
            return Ok(StepOutcome::done(json!({}), 0));
        };
        let list: i64 = config.try_get(0).map_err(|_| invalid())?;
        let tag: Option<String> = config.try_get(1).map_err(|_| invalid())?;
        let subject: String = config.try_get(2).map_err(|_| invalid())?;
        let body: String = config.try_get(3).map_err(|_| invalid())?;
        let link: Option<i64> = config.try_get(4).map_err(|_| invalid())?;
        let mut started: bool = config.try_get(5).map_err(|_| invalid())?;
        let cursor = args
            .progress
            .as_ref()
            .and_then(|p| p["after"].as_i64())
            .unwrap_or(0);
        let mut filters = vec![
            Domain::condition("list_id", Operator::Eq, list)?,
            Domain::condition("consent", Operator::Eq, true)?,
            Domain::condition("id", Operator::Gt, cursor)?,
        ];
        if let Some(tag) = tag.filter(|s| !s.is_empty()) {
            filters.push(Domain::condition("audience_tag", Operator::Eq, tag)?);
        }
        let contacts = this
            .env()
            .records("mailing.contact")?
            .search_with(
                tx,
                &Domain::and(filters),
                &SearchOptions::new().order("id").limit(BATCH),
            )
            .await?;
        let origin = tracking::origin(tx)?;
        let mut after = cursor;
        for contact in contacts.iter() {
            after = contact.int()?;
            let email = text(tx, &contact, "email").await?;
            let name = text(tx, &contact, "name").await?;
            let Some(trace) =
                tracking::issue(tx, id, after, &email, &origin, link.is_some()).await?
            else {
                continue;
            };
            // A cancel that waits for this chunk cannot see its deliveries and would return the
            // campaign to draft. After the first delivery it must start again.
            if !started {
                tx.execute(
                    "UPDATE mailing_mailing SET write_date=now() AT TIME ZONE 'UTC' WHERE id=$1",
                    &[&id],
                )
                .await?;
                started = true;
            }
            // One contact's name must not stop the others: a subject is one line of 998 bytes.
            let mut title = subject.replace("{name}", &name.replace(char::is_control, " "));
            title.truncate(title.floor_char_boundary(998));
            let content = body
                .split("{name}")
                .map(|part| part.replace("{link}", trace.click.as_deref().unwrap_or("")))
                .collect::<Vec<_>>()
                .join(&name);
            let content = format!("{content}\n\nUnsubscribe: {}", trace.unsubscribe);
            let record = this.env().records("mailing.trace")?.browse([trace.id])?;
            erp_addon_mail::external_compose::send(
                tx,
                &record,
                erp_addon_mail::external_compose::Draft {
                    email_to: &email,
                    subject: &title,
                    body: &content,
                    attachment_ids: Vec::new(),
                    document: None,
                },
            )
            .await?;
        }
        let n = contacts.len() as u64;
        if n < BATCH {
            tx.execute(
                "UPDATE mailing_mailing SET state='queued' WHERE id=$1",
                &[&id],
            )
            .await?;
            Ok(StepOutcome::done(json!({"after":after}), n))
        } else {
            Ok(StepOutcome::more(json!({"after":after}), n, None))
        }
    }
}
