// SPDX-License-Identifier: MIT OR Apache-2.0
//! Keep the company's statements current as the accountant who opted in. No mail is sent.
use erp_sdk::BoxFuture;
use erp_sdk::jobs::{
    ChunkResult, EnqueueOutcome, EnqueueRequest, HandlerRef, JobContext, JobError, JobHandler,
    JobKey, JobKindDecl, JobKindRequirement, OnDuplicate, RunOutcome, When,
};
use erp_sdk::prelude::*;
use std::time::Duration;

const KIND: &str = "account.refresh_followups";
const DAY: Duration = Duration::from_secs(86_400);
struct Refresh;

erp_sdk::jobs::register_job_kind!(
    DAILY,
    JobKindDecl::new("account", KIND, HandlerRef::Native(&Refresh)).max_attempts(5)
);

/// Keep the follow-up handler linked in the application worker.
pub fn job_kinds() -> &'static [JobKindRequirement] {
    std::hint::black_box(&DAILY);
    const REQUIRED: [JobKindRequirement; 1] = [JobKindRequirement::new(KIND, "erp-addon-account")];
    &REQUIRED
}

impl JobHandler for Refresh {
    fn run<'a>(
        &'a self,
        ctx: &'a mut JobContext<'_>,
    ) -> BoxFuture<'a, std::result::Result<RunOutcome, JobError>> {
        Box::pin(async move {
            let company: i64 = ctx.payload()?;
            ctx.chunk(move |tx| {
                Box::pin(async move {
                    super::refresh_company(tx, &tx.env(), company).await?;
                    Ok(ChunkResult::more((), 1, None))
                })
            })
            .await?;
            Ok(RunOutcome::RescheduleAfter(DAY))
        })
    }
}

pub(super) async fn schedule(
    tx: &mut Transaction,
    env: &Env,
    company: i64,
    mode: &str,
) -> Result<()> {
    let key = JobKey::new(&format!("company:{company}"))?;
    match mode {
        "manual" => (),
        "daily" => {
            let request = EnqueueRequest::new(KIND)
                .payload(&company)?
                .at(When::After(DAY))
                .dedup(key, OnDuplicate::Keep);
            let caller = env.without_default_overrides().with_company(company)?;
            if let EnqueueOutcome::Coalesced(job) = tx.enqueue(&caller, request).await? {
                let owned = tx.query(
                    "SELECT 1 FROM erp_job WHERE job_uuid=$1::text::uuid AND run_as_user=$2 AND NOT cancel_requested",
                    &[&job.uuid().to_string(), &caller.uid()],
                ).await?;
                if owned.is_empty() {
                    return Err(Error::user(
                        "Another daily follow-up refresh is already scheduled or stopping for this company.",
                    ));
                }
            }
        }
        "stop" => {
            if tx.job_cancel_by_key(env, KIND, &key).await? != 1 {
                return Err(Error::user(
                    "No daily refresh of yours could be stopped for this company. Check the job or retry.",
                ));
            }
        }
        _ => return Err(Error::validation("Choose a follow-up refresh schedule.")),
    }
    Ok(())
}
