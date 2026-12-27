// SPDX-License-Identifier: MIT OR Apache-2.0
//! A job accepts an audit row ID and a narrowing list of quotation IDs.
//! Only the authenticated executor hook can create an activity.
use super::{MANAGER, individual, scope};
use crate::db;
use erp_addon_base::{
    ir_actions::IrActionsServer,
    ir_approval_policy::{ApprovalCall, require_background_call},
    server_action::{ActionResult, RunnerCtx, reviewed_selection, schedule_reviewed},
};
use erp_sdk::{
    BoxFuture, Cell, Context, ErrorKind, Operation, PrincipalKind, ResUsers, SavepointOutcome,
    SearchOptions, UserId, access::GroupId, prelude::*,
};

#[extend(IrActionsServer, addon = "sale_approvals")]
struct FollowupAction {
    #[field(selection, selection_add=[("sale_followup","Reviewed quotation follow-up")], ondelete=[("sale_followup","cascade")])]
    state: Option<Arc<str>>,
    #[field(
        many2one,
        comodel = "sale.quotation.automation",
        string = "Approved revision",
        ondelete = "restrict"
    )]
    followup_revision_id: Option<RecId>,
}

#[methods(IrActionsServer, addon = "sale_approvals")]
impl FollowupAction {
    #[method]
    async fn _run_reviewed_server_action(
        this: &RecordSet<IrActionsServer>,
        tx: &mut Transaction,
        id: i64,
        selected: Vec<i64>,
    ) -> Result<()> {
        if this.env().principal().kind() != PrincipalKind::System
            || tx.env().principal().kind() != PrincipalKind::System
        {
            return Err(unavailable());
        }
        apply(tx, id, selected).await
    }

    #[constrains(
        "state",
        "followup_revision_id",
        "model_id",
        "binding_model_id",
        "code",
        "parent_id",
        "run_as_superuser"
    )]
    async fn _check_reviewed_followup(
        this: &RecordSet<IrActionsServer>,
        tx: &mut Transaction,
    ) -> Result<()> {
        let source = this.as_records();
        tx.flush_model(source.spec().id).await?;
        let actions = tx
            .query(
                "SELECT id FROM ir_act_server WHERE id=ANY($1) AND state='sale_followup'",
                &[&source.ids()],
            )
            .await?;
        for row in actions {
            let action = row.try_get(0).map_err(db)?;
            let revision = binding(tx, action).await?;
            this.env()
                .records("sale.quotation.automation")?
                .browse([revision])?
                .check_access(tx, Operation::Read)
                .await?;
        }
        Ok(())
    }
}

/// Bind only stand-alone, non-elevated actions to a signed, immutable source.
async fn binding(tx: &mut Transaction, action: i64) -> Result<i64> {
    let rows=tx.query(
        "SELECT r.id FROM ir_act_server s JOIN ir_model m ON m.id=s.model_id
         JOIN sale_quotation_automation r ON r.id=s.followup_revision_id
         JOIN ir_approval_request a ON a.target_model='sale.quotation.automation'
            AND a.document_id=r.id AND a.document_company_id=r.company_id
            AND a.requester_id=r.create_uid AND a.document_submitter_id=r.create_uid
            AND a.decider_id=r.reviewer_id AND a.state='approved'
         WHERE s.id=$1 AND s.state='sale_followup' AND m.model='sale.order'
           AND r.state='approved' AND s.parent_id IS NULL AND NOT coalesce(s.run_as_superuser,false)
           AND coalesce(s.code,'')='' AND (s.binding_model_id IS NULL OR s.binding_model_id=s.model_id)
           AND NOT EXISTS(SELECT FROM ir_act_server child WHERE child.parent_id=s.id)
         FOR SHARE OF s,r,a",&[&action]).await?;
    rows.first().ok_or_else(||Error::access(
        "Choose an approved follow-up revision on a stand-alone sale.order action without code or elevation."
    ))?.try_get(0).map_err(db)
}

#[model(name="sale.quotation.automation.run",description="Quotation follow-up audit",
    rec_name="outcome",order="id desc",company_access=direct(field="company_id",branch="exact",empty="deny"),
    constraints=[("_once","UNIQUE(revision_id,quotation)","A revision can schedule only one follow-up per quotation.")])]
pub struct Run {
    #[field(
        many2one,
        comodel = "sale.quotation.automation",
        ondelete = "restrict",
        required
    )]
    pub revision_id: Option<RecId>,
    #[field(many2one, comodel = "res.company", ondelete = "restrict", required)]
    pub company_id: Option<RecId>,
    #[field(bigint, required)]
    pub action_number: BigInt,
    #[field(bigint, required)]
    pub started_by: BigInt,
    #[field(bigint, string = "Quotation ID")]
    pub quotation: BigInt,
    #[field(char, required)]
    pub outcome: Option<Arc<str>>,
    #[field(char, string = "Correlation ID")]
    pub correlation: Option<Arc<str>>,
}

erp_addon_base::server_action_runner!(FOLLOWUP={state:"sale_followup",multi:true,run:queue});

fn queue(mut ctx: RunnerCtx<'_>) -> BoxFuture<'_, Result<Option<ActionResult>>> {
    Box::pin(async move {
        let action = ctx.action().id().get();
        let env = ctx.env();
        let orders = ctx.records();
        let tx = ctx.tx();
        individual(env)?;
        if !tx.has_group(env, MANAGER).await? || orders.len() > 256 {
            return Err(Error::access(
                "A sales manager may run up to 256 quotations at a time.",
            ));
        }
        orders.check_access(tx, Operation::Write).await?;
        let revision = binding(tx, action).await?;
        env.records("sale.quotation.automation")?
            .browse([revision])?
            .check_access(tx, Operation::Read)
            .await?;
        let rows = tx
            .query(
                "INSERT INTO sale_quotation_automation_run
                (revision_id,company_id,action_number,started_by,outcome,create_date)
             SELECT id,company_id,$2,$3,'Queued',clock_timestamp() AT TIME ZONE 'UTC'
             FROM sale_quotation_automation WHERE id=$1 RETURNING id",
                &[&revision, &action, &env.uid()],
            )
            .await?;
        let id: i64 = rows
            .first()
            .ok_or_else(unavailable)?
            .try_get(0)
            .map_err(db)?;
        schedule_reviewed(tx, env, id, orders.ids()).await?;
        Ok(None)
    })
}

fn unavailable() -> Error {
    Error::access("The follow-up revision or execution account is unavailable.")
}

async fn apply(tx: &mut Transaction, id: i64, selected: Vec<i64>) -> Result<()> {
    let rows = tx
        .query(
            "SELECT action_number,revision_id,started_by FROM sale_quotation_automation_run
         WHERE id=$1 AND outcome='Queued' FOR UPDATE",
            &[&id],
        )
        .await?;
    let Some(row) = rows.first() else {
        return Ok(());
    };
    let action: i64 = row.try_get(0).map_err(db)?;
    let revision: i64 = row.try_get(1).map_err(db)?;
    let initiator: i64 = row.try_get(2).map_err(db)?;
    let result = tx
        .savepoint_outcome(async |tx| {
            // Serialize concurrent jobs for one revision, including repeatable-read retries.
            tx.execute(
                "UPDATE sale_quotation_automation SET id=id WHERE id=$1",
                &[&revision],
            )
            .await?;
            if binding(tx, action).await? != revision {
                return Err(unavailable());
            }
            let s = scope(tx, revision).await?;
            tx.call_authenticated_hook::<_, ()>(
                UserId::new(initiator)?,
                Context::new().with_company_id(s.company),
                "_check_followup_initiator",
                (action, revision, selected.clone()),
            )
            .await?;
            tx.call_authenticated_hook::<_, Vec<i64>>(
                UserId::new(s.executor)?,
                Context::new().with_company_id(s.company),
                "_schedule_reviewed_followup",
                (revision, selected),
            )
            .await
        })
        .await;
    let (outcome, ids) = match result {
        SavepointOutcome::Committed(ids) if ids.is_empty() => ("No new eligible quotations", ids),
        SavepointOutcome::Committed(ids) => ("Completed", ids),
        SavepointOutcome::RolledBack(error) => {
            let reason = match error.kind() {
                ErrorKind::Access | ErrorKind::AccessDenied | ErrorKind::Missing => {
                    "Denied. Check the approved revision, accounts, company and current access."
                }
                ErrorKind::UserError => {
                    "Denied. The reviewed script failed. Only record selection is available."
                }
                ErrorKind::Validation | ErrorKind::Conflict => {
                    "Denied. Check selected IDs and sent quotation status."
                }
                ErrorKind::Lock => "Failed. A quotation is busy. Retry the action.",
                _ => return Err(error),
            };
            (reason, Vec::new())
        }
        other => return other.into_result().map(drop),
    };
    let env = tx.env();
    let correlation = env
        .operation_identity()
        .ok_or_else(unavailable)?
        .correlation()
        .as_str();
    tx.execute(
        "UPDATE sale_quotation_automation_run SET outcome=$2,correlation=$3 WHERE id=$1",
        &[&id, &outcome, &correlation],
    )
    .await?;
    if !ids.is_empty() {
        tx.execute("INSERT INTO sale_quotation_automation_run
            (revision_id,company_id,action_number,started_by,outcome,correlation,quotation,create_date)
            SELECT revision_id,company_id,action_number,started_by,'Activity scheduled',correlation,unnest($2::bigint[]),clock_timestamp() AT TIME ZONE 'UTC'
            FROM sale_quotation_automation_run WHERE id=$1",&[&id,&ids]).await?;
    }
    Ok(())
}

#[extend(ResUsers, addon = "sale_approvals")]
struct FollowupUser {}

#[methods(ResUsers, addon = "sale_approvals")]
impl FollowupUser {
    // An empty selection is reserved for a live schedule owned by this manager.
    // Recheck the caller's current rights, including the action's optional groups.
    #[method]
    async fn _check_followup_initiator(
        this: &RecordSet<ResUsers>,
        tx: &mut Transaction,
        action: i64,
        revision: i64,
        selected: Vec<i64>,
    ) -> Result<()> {
        let env = this.env();
        individual(env)?;
        if !tx.has_group(env, MANAGER).await? || selected.len() > 256 {
            return Err(unavailable());
        }
        let rows=tx.query(
            "SELECT ARRAY(SELECT gid FROM ir_act_server_group_rel WHERE act_id=s.id)::bigint[]
             FROM ir_act_server s WHERE s.id=$1 AND (
               (s.usage='ir_actions_server' AND NOT $2) OR
               (s.usage='ir_cron' AND $2 AND EXISTS(SELECT FROM ir_cron c WHERE c.ir_actions_server_id=s.id
                    AND c.active AND c.user_id=$3)))",
            &[&action,&selected.is_empty(),&env.uid()]).await?;
        let groups: Vec<i64> = rows
            .first()
            .ok_or_else(unavailable)?
            .try_get(0)
            .map_err(db)?;
        let groups = groups
            .into_iter()
            .map(GroupId::new)
            .collect::<std::result::Result<Vec<_>, _>>()?;
        if !groups.is_empty() && !tx.has_any_group(env, &groups).await? {
            return Err(unavailable());
        }
        env.records("sale.quotation.automation")?
            .browse([revision])?
            .check_access(tx, Operation::Read)
            .await?;
        env.records("sale.order")?
            .browse(selected)?
            .check_access(tx, Operation::Write)
            .await
    }

    #[method]
    async fn _schedule_reviewed_followup(
        this: &RecordSet<ResUsers>,
        tx: &mut Transaction,
        revision: i64,
        selected: Vec<i64>,
    ) -> Result<Vec<i64>> {
        let env = this.env();
        individual(env)?;
        let company = env.company_id()?.ok_or_else(unavailable)?;
        if tx.env().uid() != env.uid() || this.as_records().ensure_one()?.int()? != env.uid() {
            return Err(unavailable());
        }
        let source = tx
            .query(
                "SELECT code FROM sale_quotation_automation
            WHERE id=$1 AND company_id=$2 AND executor_id=$3 AND state='approved'",
                &[&revision, &company, &env.uid()],
            )
            .await?;
        let code = source
            .first()
            .ok_or_else(unavailable)?
            .try_get(0)
            .map_err(db)?;
        let orders = eligible(tx, env, revision, company, &selected).await?;
        let ids = reviewed_selection(&orders, code).await?;
        if !ids.is_empty() {
            require_background_call(
                env,
                tx,
                &ApprovalCall::model_level("mail.activity", "create")?,
            )
            .await?;
            let today = erp_addon_base::company_calendar::business_date(tx, company).await?;
            let activities = ids
                .iter()
                .map(|id| {
                    RawVals::new()
                        .set_cell("res_model", Cell::Str("sale.order".into()))
                        .set_cell("res_id", Cell::Id(*id))
                        .set_cell("automated", Cell::Bool(true))
                        .set_cell("summary", Cell::Str("Follow up quotation".into()))
                        .set_cell("user_id", Cell::Id(env.uid()))
                        .set_cell("date_deadline", Cell::Date(today))
                })
                .collect();
            env.records("mail.activity")?.create(tx, activities).await?;
        }
        Ok(ids)
    }
}

async fn eligible(
    tx: &mut Transaction,
    env: &Env,
    revision: i64,
    company: i64,
    selected: &[i64],
) -> Result<Records> {
    let mut after = 0_i64;
    let orders = env.records("sale.order")?;
    loop {
        let batch = orders
            .search_with(
                tx,
                &Domain::and([
                    Domain::field("company_id")?.eq(company),
                    Domain::field("state")?.eq("sent"),
                    if selected.is_empty() {
                        Domain::field("id")?.gt(after)
                    } else {
                        Domain::field("id")?.in_(selected.to_vec())
                    },
                ]),
                &SearchOptions::new().order("id").limit(256),
            )
            .await?;
        if !selected.is_empty() && batch.len() != selected.len() {
            return Err(unavailable());
        }
        let ids = batch.ids();
        let done=tx.query(
            "SELECT quotation FROM sale_quotation_automation_run WHERE revision_id=$1 AND quotation=ANY($2)",
            &[&revision,&ids]).await?.into_iter().map(|row|row.try_get::<_,i64>(0).map_err(db)).collect::<Result<std::collections::BTreeSet<_>>>()?;
        if done.len() == ids.len() && ids.len() == 256 && selected.is_empty() {
            after = *ids.last().ok_or_else(unavailable)?;
            continue;
        }
        let candidates = orders.browse(ids.into_iter().filter(|id| !done.contains(id)))?;
        candidates.check_access(tx, Operation::Write).await?;
        candidates.lock_for_update(tx, true).await?;
        return Ok(candidates);
    }
}
