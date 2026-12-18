// SPDX-License-Identifier: MIT OR Apache-2.0
//! A committed document decision may schedule one attempt. Only base dispatches
//! the private hook and resolves the original user's current authority. No model,
//! method, user, company or arguments come from the job payload.
use erp_sdk::{
    BoxFuture, Context, ErrorKind, SavepointOutcome, UserId,
    jobs::{
        ChunkResult, EnqueueRequest, HandlerRef, JobContext, JobError, JobHandler, JobKindDecl,
        PrincipalPolicy, RunOutcome,
    },
    prelude::*,
};

const KIND: &str = "base.approval_action";
struct Apply;
erp_sdk::jobs::register_job_kind!(
    ACTION,
    JobKindDecl::new("base", KIND, HandlerRef::Native(&Apply)).principal(PrincipalPolicy::System)
);

/// Schedule only opted-in, signed document decisions. Manual resumption stays available.
///
/// # Errors
/// Propagates database or queue errors to the decision transaction.
pub async fn schedule(tx: &mut Transaction, id: i64) -> Result<()> {
    let pending = tx
        .execute(
            "UPDATE ir_approval_request r SET automatic_action='Queued'
         FROM ir_approval_policy p WHERE r.id=$1 AND p.id=r.document_policy_id AND p.active
         AND r.decider_id=$2 AND r.automatic_action IS NULL
         AND ((r.state='approved' AND p.auto_execute) OR (r.state='denied' AND p.auto_cancel))",
            &[&id, &tx.env().uid()],
        )
        .await?;
    if pending == 1 {
        let job = EnqueueRequest::new(ACTION.name).payload(&id)?;
        tx.enqueue(&tx.env(), job).await?;
    }
    Ok(())
}

async fn apply(tx: &mut Transaction, id: i64) -> Result<()> {
    let rows = tx
        .query(
            "SELECT r.requester_id,r.document_company_id FROM ir_approval_request r
         WHERE r.id=$1 AND r.automatic_action='Queued' AND r.document_policy_id IS NOT NULL
         AND r.requester_id=r.document_submitter_id AND r.requester_id<>r.decider_id
         AND r.state IN ('approved','denied')",
            &[&id],
        )
        .await?;
    let Some(row) = rows.first() else {
        return Ok(());
    };
    let uid = UserId::new(row.try_get(0).map_err(|_| super::shape())?)?;
    let company = row.try_get(1).map_err(|_| super::shape())?;
    let context = Context::new().with_company_id(company);
    let result = tx
        .savepoint_outcome(async |tx| {
            tx.call_authenticated_hook::<_, ()>(uid, context, "_run_approval_action", (id,))
                .await
        })
        .await;
    // A business rejection leaves the receipt usable. Expose only the category
    // to other viewers, never the requester's protected record values.
    let status = match result {
        SavepointOutcome::Committed(()) => "Completed",
        SavepointOutcome::RolledBack(error) => match error.kind() {
            ErrorKind::Access | ErrorKind::AccessDenied => {
                "Failed. Check the requester's access and company."
            }
            ErrorKind::Validation
            | ErrorKind::UserError
            | ErrorKind::Missing
            | ErrorKind::Conflict => {
                "Failed. Review the document and retry manually or withdraw the request."
            }
            ErrorKind::Lock => "Failed. The document was busy. Review it and retry manually.",
            ErrorKind::Concurrency => return Err(error),
            _ => {
                tracing::error!(target: "erp::approvals", request_id=id, kind=?error.kind(), "Automatic document action failed");
                "Failed. Ask an administrator to check the automatic action."
            }
        },
        failure => return failure.into_result(),
    };
    tx.execute("UPDATE ir_approval_request SET automatic_action=$2 WHERE id=$1 AND automatic_action='Queued'", &[&id,&status]).await?;
    Ok(())
}

impl JobHandler for Apply {
    fn run<'a>(
        &'a self,
        ctx: &'a mut JobContext<'_>,
    ) -> BoxFuture<'a, std::result::Result<RunOutcome, JobError>> {
        Box::pin(async move {
            let id: i64 = ctx.payload()?;
            ctx.chunk(move |tx| {
                Box::pin(async move {
                    apply(tx, id).await?;
                    Ok(ChunkResult::done((), 1))
                })
            })
            .await?;
            Ok(RunOutcome::Done)
        })
    }
}
