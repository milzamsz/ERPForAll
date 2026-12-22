// SPDX-License-Identifier: MIT OR Apache-2.0
//! A saved draft uses the posting projection, without invoking posting or approval.
use super::{
    AvcVerdict, db, has_override_right, lock_budget_lines_for_moves, move_spend,
    reconcile_linked_bills, verdict_on_change,
};
use crate::moves::{AccountMove, bill_ledger, post};
use erp_sdk::{Operation, SavepointOutcome, prelude::*, serde_json::json};

async fn draft(tx: &mut Transaction, bill: &Records) -> Result<(i64, i64)> {
    let id = bill.ensure_one()?.int()?;
    let env = bill.env();
    bill.check_access(tx, Operation::Read).await?;
    crate::require_feature(tx, crate::BUDGET_AVC_GROUP).await?;
    for model in ["account.budget", "account.budget.line"] {
        env.records(model)?
            .check_access(tx, Operation::Read)
            .await?;
    }
    let company = env
        .company_id()?
        .ok_or_else(|| Error::access("Select the bill's company."))?;
    if bill.cell(tx, "company_id").await? != Cell::Id(company) {
        return Err(Error::access(
            "Switch to the bill's company to preview its budget impact.",
        ));
    }
    if !matches!(bill.cell(tx, "state").await?, Cell::Str(s) if s.as_ref()=="draft")
        || !matches!(bill.cell(tx, "move_type").await?, Cell::Str(s) if matches!(s.as_ref(),"in_invoice"|"in_refund"))
    {
        return Err(Error::user(
            "Select a draft vendor bill or vendor credit note.",
        ));
    }
    Ok((id, company))
}

async fn project(tx: &mut Transaction, bill: &Records) -> Result<Value> {
    let (id, company) = draft(tx, bill).await?;
    let env = bill.env();
    post::hold_draft_entries(
        tx,
        env,
        &[id],
        Operation::Write,
        "preview the budget impact of",
        post::LockScope::Unprotected,
    )
    .await?;
    tx.flush().await?;
    crate::invoice::sync_lines(tx, env, &[id]).await?;
    tx.flush().await?;
    let date = post::preview_date(tx, env, id).await?;
    bill.call::<_, ()>(tx, "_prepare_vendor_posting", (date,))
        .await?;
    let controlling =
        erp_addon_base::feature_gate::group_enabled(tx, crate::COST_CENTER_GROUP).await?;
    if controlling {
        crate::controlling::apply_default_cost_centers(tx, &[id]).await?;
    }
    bill_ledger::materialize(tx, env, &[(id, date)]).await?;
    if controlling {
        crate::controlling::validate_move_cost_centers(tx, env, &[(id, date)]).await?;
    }

    // Keep posting's lock order while reading both stages. Include a commitment
    // liquidated or reopened in a period with no matching journal items.
    lock_budget_lines_for_moves(tx, &[id]).await?;
    let released = reconcile_linked_bills(tx, &[id], &[id], false).await?;
    let mut spend = move_spend(tx, &[id], &[date]).await?;
    for line in released.keys() {
        spend.entry(*line).or_default();
    }
    let ids: Vec<_> = spend.keys().copied().collect();
    let lines = env
        .records("account.budget.line")?
        .browse(ids.iter().copied())?;
    lines
        .fetch(
            tx,
            Some(&[
                "budget_id",
                "name",
                "date_from",
                "date_to",
                "released_amount",
                "reserved_amount",
                "committed_amount",
                "practical_amount",
                "currency_id",
            ]),
        )
        .await?;
    let budgets = lines.related(tx, "budget_id").await?;
    budgets.fetch(tx, Some(&["name", "profile_id"])).await?;
    budgets
        .related(tx, "profile_id")
        .await?
        .fetch(
            tx,
            Some(&[
                "avc_mode",
                "check_commitments",
                "warning_threshold_pct",
                "blocking_threshold_pct",
                "tolerance_amount",
            ]),
        )
        .await?;
    let details = tx.query(
        "SELECT l.id, b.name || ' / ' || l.name, l.date_from,l.date_to,c.name,
            COALESCE(l.released_amount,0),COALESCE(l.reserved_amount,0),
            COALESCE(l.committed_amount,0),COALESCE(l.practical_amount,0),
            COALESCE(p.check_commitments,true)
         FROM account_budget_line l JOIN account_budget b ON b.id=l.budget_id
         JOIN res_currency c ON c.id=l.currency_id LEFT JOIN account_budget_profile p ON p.id=b.profile_id
         WHERE l.id=ANY($1::int8[]) AND b.company_id=$2 ORDER BY l.date_from,l.id",
        &[&ids,&company],
    ).await?;
    if details.len() != ids.len() {
        return Err(Error::access(
            "Budget data is unavailable in the current company.",
        ));
    }
    let can_override = has_override_right(tx, env).await?;
    let mut rows = Vec::with_capacity(details.len());
    for r in details {
        let line: i64 = r.try_get(0).map_err(db)?;
        let amount: Decimal = r.try_get(5).map_err(db)?;
        let reserved: Decimal = r.try_get(6).map_err(db)?;
        let committed: Decimal = r.try_get(7).map_err(db)?;
        let actual: Decimal = r.try_get(8).map_err(db)?;
        let (delta, _) = spend
            .remove(&line)
            .ok_or_else(|| Error::invariant("Missing budget change."))?;
        let po_delta = -released.get(&line).copied().unwrap_or_default();
        let current = actual + reserved + committed;
        let assigned = current + delta + po_delta;
        let decision = match verdict_on_change(tx, line, delta, po_delta).await? {
            AvcVerdict::Blocked(_) if can_override => "override",
            AvcVerdict::Blocked(_) => "blocked",
            AvcVerdict::Warning(_) => "warning",
            AvcVerdict::Ok => "pass",
        };
        rows.push(json!({
            "line_id":line, "label":r.try_get::<_,String>(1).map_err(db)?,
            "from":r.try_get::<_,Date>(2).map_err(db)?.to_string(),
            "to":r.try_get::<_,Date>(3).map_err(db)?.to_string(),
            "currency":r.try_get::<_,String>(4).map_err(db)?,
            "released":amount.to_string(), "reserved":reserved.to_string(),
            "actual":actual.to_string(),"committed":committed.to_string(),
            "actual_change":delta.to_string(), "commitment_change":po_delta.to_string(),
            "current_utilization":current.to_string(), "current_available":(amount-current).to_string(),
            "availability_change":(-delta-po_delta).to_string(),
            "change":(delta+po_delta).to_string(), "projected_actual":(actual+delta).to_string(),
            "projected_committed":(committed+po_delta).to_string(), "utilization":assigned.to_string(),
            "available":(amount-assigned).to_string(), "decision":decision,
            "check_commitments":r.try_get::<_,bool>(9).map_err(db)?
        }));
    }
    Ok(Value::Json(Arc::new(
        json!({"accounting_date":date.to_string(),"rows":rows}),
    )))
}

#[methods(AccountMove, addon = "account")]
impl AccountMove {
    #[method]
    #[rpc(effect = read)]
    async fn action_preview_budget_impact(
        this: &RecordSet<AccountMove>,
        tx: &mut Transaction,
    ) -> Result<Value> {
        let (id, _) = draft(tx, this.as_records()).await?;
        Ok(Value::Json(Arc::new(
            json!({"type":"ir.actions.client","tag":"account.budget_impact","params":{"move_id":id}}),
        )))
    }

    // As in Journal Preview, use a writer snapshot for draft synchronization and
    // dimension splits. Always discard it, including caches and pending hooks.
    #[method]
    #[rpc(effect = write)]
    async fn preview_budget_impact(
        this: &RecordSet<AccountMove>,
        tx: &mut Transaction,
    ) -> Result<Value> {
        let mut result = None;
        let outcome: SavepointOutcome<()> = tx
            .savepoint_outcome(async |tx| {
                result = Some(project(tx, this.as_records()).await?);
                Err(Error::invariant("Discard budget preview work."))
            })
            .await;
        match (outcome, result) {
            (SavepointOutcome::RolledBack(_), Some(value)) => Ok(value),
            (other, _) => {
                other.into_result()?;
                Err(Error::invariant("Budget preview was not rolled back."))
            }
        }
    }
}
