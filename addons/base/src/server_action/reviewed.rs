// SPDX-License-Identifier: MIT OR Apache-2.0
//! The job invokes one private hook. Only the business addon can resolve a
//! signed revision and its execution account. Neither comes from the payload.
use erp_sdk::{
    BoxFuture,
    jobs::{
        ChunkResult, EnqueueRequest, HandlerRef, JobContext, JobError, JobHandler, JobKindDecl,
        PrincipalPolicy, RunOutcome,
    },
    prelude::*,
};

/// Queue one persisted run with its optional narrowing list of record IDs.
///
/// # Errors
/// Propagates enqueue failures to the caller's transaction.
pub async fn schedule_reviewed(
    tx: &mut Transaction,
    env: &Env,
    id: i64,
    selected: Vec<i64>,
) -> Result<()> {
    let job = EnqueueRequest::new(APPLY.name).payload(&(id, selected))?;
    tx.enqueue(env, job).await?;
    Ok(())
}

struct Apply;
erp_sdk::jobs::register_job_kind!(
    APPLY,
    JobKindDecl::new(
        "base",
        "base.reviewed_server_action",
        HandlerRef::Native(&Apply)
    )
    .principal(PrincipalPolicy::System)
);

impl JobHandler for Apply {
    fn run<'a>(
        &'a self,
        ctx: &'a mut JobContext<'_>,
    ) -> BoxFuture<'a, std::result::Result<RunOutcome, JobError>> {
        Box::pin(async move {
            let (id, selected): (i64, Vec<i64>) = ctx.payload()?;
            ctx.chunk(move |tx| {
                let selected = selected.clone();
                Box::pin(async move {
                    tx.env()
                        .records("ir.actions.server")?
                        .call::<_, ()>(tx, "_run_reviewed_server_action", (id, selected))
                        .await?;
                    Ok(ChunkResult::done((), 1))
                })
            })
            .await?;
            Ok(RunOutcome::Done)
        })
    }
}
