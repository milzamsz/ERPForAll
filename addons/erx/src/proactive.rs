// SPDX-License-Identifier: MIT OR Apache-2.0
//! The salesperson opts in through a role. Enqueue in the same transaction as
//! the sale event. The job gets no commercial data or authority from its payload.
use super::{Window, authorize, direct_user, lock_order, quotations::DAYS_AHEAD, record_followup};
use erp_sdk::jobs::{
    ChunkResult, EnqueueRequest, HandlerRef, JobContext, JobError, JobHandler, JobKey, JobKindDecl,
    JobKindRequirement, OnDuplicate, RunOutcome, When,
};
use erp_sdk::{
    BoxFuture, TimestampTz,
    prelude::*,
    serde_json::{Value as Json, json},
};

const KIND: &str = "erx.quotation_followup";
const ROLE: &str = "erx.group_proactive";
struct Check;
erp_sdk::jobs::register_job_kind!(
    FOLLOWUP,
    JobKindDecl::new("erx", KIND, HandlerRef::Native(&Check)).max_attempts(5)
);

/// Keep the registration linked wherever the application runs jobs.
pub fn job_kinds() -> &'static [JobKindRequirement] {
    std::hint::black_box(&FOLLOWUP);
    const REQUIRED: [JobKindRequirement; 1] = [JobKindRequirement::new(KIND, "erp-addon-erx")];
    &REQUIRED
}

erp_sdk::model_ref!(Order = "sale.order");

#[extend(Order, addon = "erx")]
struct Followup {}

#[methods(Order, addon = "erx")]
impl Followup {
    #[method(override)]
    async fn action_quotation_sent(
        this: &RecordSet<Order>,
        tx: &mut Transaction,
        sup: Super,
    ) -> Result<()> {
        sup.call(tx, this.as_records(), ()).await?;
        watch(tx, this).await
    }

    #[method(override)]
    async fn write(
        this: &RecordSet<Order>,
        tx: &mut Transaction,
        vals: RawVals,
        sup: Super,
    ) -> Result<()> {
        let changed = vals.contains("validity_date") || vals.contains("user_id");
        sup.call(tx, this.as_records(), (vals,)).await?;
        if changed {
            watch(tx, this).await?;
        }
        Ok(())
    }
}

// A step that returns "more" is immediately due again. A native handler can
// defer the same job to local midnight without releasing its deduplication key.
impl JobHandler for Check {
    fn run<'a>(
        &'a self,
        ctx: &'a mut JobContext<'_>,
    ) -> BoxFuture<'a, std::result::Result<RunOutcome, JobError>> {
        Box::pin(async move {
            let payload: Json = ctx.payload()?;
            let report = ctx
                .chunk(move |tx| {
                    let payload = payload.clone();
                    Box::pin(async move { check(tx, &payload).await.map_err(JobError::from) })
                })
                .await?;
            if report.finished {
                return Ok(RunOutcome::Done);
            }
            let micros = ctx.progress::<i64>()?.ok_or_else(|| {
                JobError::permanent("calendar", "The next follow-up date is missing.")
            })?;
            Ok(RunOutcome::Reschedule(TimestampTz::from_unix_micros(
                micros,
            )?))
        })
    }
}

async fn check(tx: &mut Transaction, payload: &Json) -> Result<ChunkResult<Json>> {
    let env = tx.env().without_default_overrides();
    authorize(tx, &env).await?;
    if !tx.has_group(&env, ROLE).await? {
        return Err(Error::access(
            "Automatic quotation follow-ups are disabled.",
        ));
    }
    let invalid = || Error::validation("Invalid follow-up job.");
    let field = |name: &str| payload[name].as_i64().ok_or_else(invalid);
    // The worker has no browser context. Keep the scheduling zone as a fallback
    // for profiles without a preference, honoring any current profile zone.
    let fallback = payload["zone"].as_str().ok_or_else(invalid)?;
    let (window, zone) = Window::calendar(tx, &env, fallback).await?;
    if field("owner")? != env.uid() || field("company")? != window.company {
        return Err(Error::access(
            "The follow-up job has a different owner or company.",
        ));
    }
    let id = field("order")?;
    let expiry = Date::from_days(i32::try_from(field("expiry")?).map_err(|_| invalid())?);
    let skipped = |why: &str| ChunkResult::done(json!({"outcome":why}), 0);
    let order = env
        .records("sale.order")?
        .search(
            tx,
            &(Domain::field("id")?.eq(id)
                & Domain::field("user_id")?.eq(env.uid())
                & Domain::field("company_id")?.eq(window.company)),
        )
        .await?;
    if order.is_empty() {
        return Ok(skipped("unavailable"));
    }
    lock_order(tx, &order).await?;
    if expiry > window.through() {
        // The profile may have moved west. Only a still-live, unchanged cycle
        // should wait for the opening of its new local window.
        let same_cycle = window.eligible(&env)?
            & Domain::field("id")?.eq(id)
            & Domain::field("validity_date")?.eq(expiry.to_string());
        if env
            .records("sale.order")?
            .search(tx, &same_cycle)
            .await?
            .is_empty()
        {
            return Ok(skipped("obsolete"));
        }
        if window.recorded(tx, &[id], &[expiry]).await?.contains(&id) {
            return Ok(skipped("covered"));
        }
        let when = tx
            .query(
                "SELECT ($1::date - $2::int)::timestamp AT TIME ZONE $3",
                &[&expiry, &DAYS_AHEAD, &zone.as_ref()],
            )
            .await?[0]
            .get::<_, TimestampTz>(0);
        return Ok(ChunkResult::more(json!(when.unix_micros()), 0, Some(1)));
    }
    let Some(quote) = window.selected(tx, &env, id).await? else {
        return Ok(skipped("obsolete"));
    };
    if quote.expiry != expiry {
        return Ok(skipped("obsolete"));
    }
    if quote.status() != "ready" {
        return Ok(skipped("covered"));
    }
    record_followup(tx, &env, &window, &quote).await?;
    Ok(ChunkResult::done(json!({"outcome":"scheduled"}), 1))
}

async fn watch(tx: &mut Transaction, orders: &RecordSet<Order>) -> Result<()> {
    let env = orders.env().without_default_overrides();
    if !direct_user(&env)
        || !tx.has_group(&env, ROLE).await?
        || !tx.has_group(&env, "sales_team.group_sale_salesman").await?
    {
        return Ok(());
    }
    let (window, zone) = Window::calendar(tx, &env, env.tz()).await?;
    let company = window.company;
    let owner = env.uid();
    let eligible = window.eligible(&env)? & Domain::field("id")?.in_(orders.as_records().ids());
    let sent = env.records("sale.order")?.search(tx, &eligible).await?;
    if sent.is_empty() {
        return Ok(());
    }
    let dates = sent
        .cells(tx, "validity_date")
        .await?
        .into_iter()
        .map(|cell| match cell {
            Cell::Date(expiry) => Ok(expiry),
            _ => Err(Error::invariant("Missing quotation expiry.")),
        })
        .collect::<Result<Vec<_>>>()?;
    let ids = sent.ids();
    let recorded = window.recorded(tx, &ids, &dates).await?;
    // Convert local midnight on the actual opening dates in one round trip,
    // including any changes in UTC offset before then.
    let openings = tx
        .query(
            "SELECT id, expiry, (expiry - $3::int)::timestamp AT TIME ZONE $4 \
         FROM unnest($1::bigint[], $2::date[]) AS q(id, expiry)",
            &[&ids, &dates, &DAYS_AHEAD, &zone.as_ref()],
        )
        .await?;
    let mut requests = Vec::new();
    for row in openings {
        let id = row.get::<_, i64>(0);
        if recorded.contains(&id) {
            continue;
        }
        let days = row.get::<_, Date>(1).days();
        let key = JobKey::new(&format!("quote:{company}:{owner}:{id}:{days}"))?;
        let mut request = EnqueueRequest::new(KIND)
            .dedup(key, OnDuplicate::Earliest)
            .payload(&json!({"company":company,"owner":owner,"order":id,"expiry":days,"zone":zone.as_ref()}))?;
        if days - DAYS_AHEAD > window.today.days() {
            request = request.at(When::At(row.get::<_, TimestampTz>(2)));
        }
        requests.push(request);
        if requests.len() == 1_024 {
            tx.enqueue_many(&env, std::mem::take(&mut requests)).await?;
        }
    }
    if !requests.is_empty() {
        tx.enqueue_many(&env, requests).await?;
    }
    Ok(())
}
