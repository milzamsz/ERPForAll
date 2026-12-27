// SPDX-License-Identifier: MIT OR Apache-2.0
//! Hourly runs of the Inventory service account: they reserve moves at the start of each company's
//! local day, retry shortages, and order for the replenishment rules with an automatic trigger.
use std::time::Duration;

use erp_sdk::jobs::{
    ChunkResult, HandlerRef, JobContext, JobError, JobHandler, JobKindDecl, JobKindRequirement,
    RunOutcome, StepArgs, StepOutcome,
};
use erp_sdk::prelude::*;
use erp_sdk::serde_json::Value as Json;
use erp_sdk::{BoxFuture, PrincipalKind};

use crate::StockMove;

mod worker;
pub(crate) use worker::{cover, provision, sync};

/// Runs a step method until it is finished, then again an hour later.
struct Hourly {
    model: &'static str,
    method: &'static str,
}
const RESERVE: &str = "stock.reserve_due";
const REPLENISH: &str = "stock.replenish_due";
const KINDS: [&str; 2] = [RESERVE, REPLENISH];
const BATCH: usize = 100;
const REQUIRED: [JobKindRequirement; 2] = [
    JobKindRequirement::new(RESERVE, "erp-addon-stock"),
    JobKindRequirement::new(REPLENISH, "erp-addon-stock"),
];

erp_sdk::jobs::register_job_kind!(
    RESERVE_DUE,
    JobKindDecl::new(
        "stock",
        RESERVE,
        HandlerRef::Native(&Hourly {
            model: "stock.move",
            method: "_reserve_due"
        })
    )
);
erp_sdk::jobs::register_job_kind!(
    REPLENISH_DUE,
    JobKindDecl::new(
        "stock",
        REPLENISH,
        HandlerRef::Native(&Hourly {
            model: "stock.warehouse.orderpoint",
            method: "_replenish_due"
        })
    )
);

// The first administrator can be created after Inventory is installed. A native recurring
// row lets the bootstrap hook start these schedules as soon as their service account exists.
impl JobHandler for Hourly {
    fn run<'a>(
        &'a self,
        ctx: &'a mut JobContext<'_>,
    ) -> BoxFuture<'a, std::result::Result<RunOutcome, JobError>> {
        let (model, method) = (self.model, self.method);
        Box::pin(async move {
            let args = StepArgs {
                payload: Json::Null,
                progress: ctx.progress()?,
                attempt: ctx.attempt(),
            };
            ctx.chunk(move |tx| {
                let args = args.clone();
                Box::pin(async move {
                    let step: StepOutcome =
                        tx.env().records(model)?.call(tx, method, (args,)).await?;
                    let checkpoint = if step.finished {
                        Json::Null
                    } else {
                        step.progress
                    };
                    Ok(ChunkResult::more(checkpoint, step.processed, None))
                })
            })
            .await?;
            if ctx.progress::<Json>()?.is_some_and(|p| !p.is_null()) {
                Ok(RunOutcome::Continue)
            } else {
                Ok(RunOutcome::RescheduleAfter(Duration::from_secs(3600)))
            }
        })
    }
}

/// Keep the stock scheduler linked in every server binary.
pub fn job_kinds() -> &'static [JobKindRequirement] {
    std::hint::black_box((&RESERVE_DUE, &REPLENISH_DUE));
    &REQUIRED
}

/// Refuse a step to everyone but the scheduler and the system.
pub(crate) async fn check_scheduler(tx: &mut Transaction, env: &Env) -> Result<()> {
    if env.principal().kind() != PrincipalKind::System
        && worker::identity(tx).await? != Some(env.uid())
    {
        return Err(Error::access(
            "Only the stock reservation scheduler may run this job.",
        ));
    }
    Ok(())
}

fn decode(error: impl std::error::Error + Send + Sync + 'static) -> Error {
    Error::db("Could not read moves due for reservation.").with_source(error)
}

#[methods(StockMove, addon = "stock")]
impl StockMove {
    /// A step handles one company, in the normal transfer, move and quant lock order.
    /// Advance even on zero free stock. A shortage must never loop or starve later moves.
    #[method]
    async fn _reserve_due(
        this: &RecordSet<StockMove>,
        tx: &mut Transaction,
        args: StepArgs,
    ) -> Result<StepOutcome> {
        check_scheduler(tx, this.env()).await?;
        let seen = |key: &str| {
            args.progress
                .as_ref()
                .and_then(|progress| progress[key].as_i64())
                .unwrap_or(0)
        };
        let (company, last) = (seen("company"), seen("move"));
        tx.flush().await?;
        // The private worker needs all opted-in operation types across companies. It accepts
        // no target ids or effective date, and cannot assign manual or blocked moves.
        let limit = (BATCH + 1) as i64;
        let rows = tx
            .query(
                "SELECT m.company_id, m.id FROM stock_move m
                 JOIN res_company c ON c.id=m.company_id
                 LEFT JOIN stock_picking p ON p.id=m.picking_id
                 JOIN stock_picking_type t ON t.id=COALESCE(m.picking_type_id,p.picking_type_id)
                 WHERE (m.company_id,m.id)>($1::bigint,$2::bigint)
                   AND c.active AND t.active AND t.company_id=m.company_id
                   AND t.reservation_method='by_date'
                   AND m.state IN ('confirmed','partially_available')
                   AND m.reservation_date <= (transaction_timestamp() AT TIME ZONE c.tz)::date
                 ORDER BY m.company_id,m.id LIMIT $3",
                &[&company, &last, &limit],
            )
            .await?;
        let Some(first) = rows.first() else {
            return Ok(StepOutcome::done(erp_sdk::serde_json::json!({}), 0));
        };
        let company: i64 = first.try_get(0).map_err(decode)?;
        let mut moves = Vec::new();
        for row in &rows {
            if moves.len() == BATCH || row.try_get::<_, i64>(0).map_err(decode)? != company {
                break;
            }
            moves.push(row.try_get::<_, i64>(1).map_err(decode)?);
        }
        let env = this
            .env()
            .with_context_replaced(erp_sdk::Context::new())
            .without_default_overrides()
            .with_context([("allowed_company_ids", Value::list([Value::Int(company)]))]);
        env.records("stock.move")?
            .browse(moves.iter().copied())?
            .check_access(tx, erp_sdk::Operation::Write)
            .await?;
        let roots = crate::move_counters::lock_move_roots(tx, &moves, &[]).await?;
        let transfers = env.records("stock.picking")?.browse(roots)?;
        transfers
            .check_access(tx, erp_sdk::Operation::Write)
            .await?;
        let before = crate::state_history::before(tx, &transfers).await?;
        crate::reservation::assign_moves(&transfers, tx, &moves).await?;
        crate::state_history::report(tx, &transfers, before).await?;
        let progress = erp_sdk::serde_json::json!({"company":company,"move":moves.last()});
        let processed = moves.len() as u64;
        Ok(if rows.len() > moves.len() {
            StepOutcome::more(progress, processed, None)
        } else {
            StepOutcome::done(progress, processed)
        })
    }
}
