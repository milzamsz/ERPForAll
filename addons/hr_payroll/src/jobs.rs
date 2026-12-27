// SPDX-License-Identifier: MIT OR Apache-2.0
use crate::models::Run;
use erp_sdk::{
    ErrorKind, Operation,
    jobs::{EnqueueRequest, HandlerRef, JobKey, JobKindDecl, OnDuplicate, StepArgs, StepOutcome},
    prelude::*,
    serde_json::json,
};

const KIND: &str = "hr_payroll.compute";
erp_sdk::jobs::register_job_kind!(
    COMPUTE,
    JobKindDecl::new(
        "hr_payroll",
        KIND,
        HandlerRef::Step {
            model: "hr.payslip.run",
            method: "_compute_queued"
        }
    )
    .vault(crate::PAYROLL_VAULT.name)
    .max_attempts(4)
);

#[model(name="hr.payroll.compute.request",kind="transient",description="Queue draft payroll computation",rec_name="run_id",company_access=parent(edge="run_id"))]
struct Request {
    #[field(many2one, comodel = "hr.payslip.run", required, ondelete = "cascade")]
    run_id: Option<RecId>,
}

#[methods(Request, addon = "hr_payroll")]
impl Request {
    #[method(override)]
    async fn create(
        this: &RecordSet<Request>,
        tx: &mut Transaction,
        vals: Vec<RawVals>,
        sup: Super,
    ) -> Result<Records> {
        let created: Records = sup.call(tx, this.as_records(), (vals,)).await?;
        for row in created.iter() {
            let run = row.related(tx, "run_id").await?;
            run.check_access(tx, Operation::Write).await?;
            if run.cell(tx, "state").await? != Cell::Str("draft".into()) {
                return Err(Error::validation(
                    "Select draft payroll batches to queue computation.",
                ));
            }
            run.write(tx, RawVals::new().set_cell("compute_failed_at", Cell::Null))
                .await?;
            let id = run.int()?;
            let key = JobKey::new(&format!("batch:{id}"))?;
            let job = EnqueueRequest::new(KIND)
                .payload(&json!({"run_id":id}))?
                .dedup(key, OnDuplicate::Keep);
            tx.enqueue(this.env(), job).await?;
        }
        Ok(created)
    }
}
#[methods(Run, addon = "hr_payroll")]
impl Run {
    #[method]
    async fn _compute_queued(
        this: &RecordSet<Run>,
        tx: &mut Transaction,
        args: StepArgs,
    ) -> Result<StepOutcome> {
        let id = args.payload["run_id"]
            .as_i64()
            .ok_or_else(|| Error::validation("Missing payroll batch in the job."))?;
        let run = this.as_records().browse([id])?;
        let computed = tx
            .savepoint(async |tx| run.call::<_, ()>(tx, "action_compute", ()).await)
            .await;
        let Err(error) = computed else {
            return Ok(StepOutcome::done(json!({"run_id":id}), 1));
        };
        // What the officer has to correct is shown on the batch. The queue retries the rest.
        if !matches!(
            error.kind(),
            ErrorKind::Validation | ErrorKind::UserError | ErrorKind::Missing
        ) {
            return Err(error);
        }
        let run = run.exists(tx).await?;
        if !run.is_empty() && run.cell(tx, "state").await? == Cell::Str("draft".into()) {
            let now = tx.now().unwrap_or_else(DateTime::now);
            run.write(
                tx,
                RawVals::new().set_cell("compute_failed_at", Cell::DateTime(now)),
            )
            .await?;
        }
        Ok(StepOutcome::done(
            json!({"run_id":id,"outcome":"refused"}),
            1,
        ))
    }
}
/// Ensure the payroll worker is linked into each server.
pub fn job_kinds() -> &'static [erp_sdk::jobs::JobKindRequirement] {
    std::hint::black_box(&COMPUTE);
    const REQUIRED: [erp_sdk::jobs::JobKindRequirement; 1] =
        [erp_sdk::jobs::JobKindRequirement::new(
            KIND,
            "erp-addon-hr-payroll",
        )];
    &REQUIRED
}
