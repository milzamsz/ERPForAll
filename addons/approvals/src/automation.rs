// SPDX-License-Identifier: MIT OR Apache-2.0
//! Resume the original action as its requester through the document's normal
//! checks. The decision remains available if the worker cannot finish it.
use erp_addon_base::ir_approval_policy::{ApprovalCall, require_background_call};
use erp_sdk::{Operation, PrincipalKind, ResUsers, prelude::*};

fn unavailable() -> Error {
    Error::validation("This automatic action is no longer available.")
}

#[extend(ResUsers, addon = "approvals")]
struct ApprovalUser {}

#[methods(ResUsers, addon = "approvals")]
impl ApprovalUser {
    #[method]
    async fn _run_approval_action(
        this: &RecordSet<ResUsers>,
        tx: &mut Transaction,
        id: i64,
    ) -> Result<()> {
        let env = this.env();
        let actor = env.principal();
        if env.su()
            || actor.kind() != PrincipalKind::User
            || actor.actor().is_some()
            || actor.scope().is_some()
            || env.uid() != this.as_records().ensure_one()?.int()?
            || tx.env().uid() != env.uid()
        {
            return Err(unavailable());
        }
        let rows=tx.query(
            "SELECT r.target_model,r.target_method,r.document_id,r.document_company_id,r.state='approved'
             FROM ir_approval_request r JOIN ir_approval_policy p ON p.id=r.document_policy_id AND p.active
             JOIN res_company c ON c.id=r.document_company_id AND c.active
             JOIN res_users u ON u.id=r.requester_id AND u.active AND NOT u.share
             JOIN res_company_users_rel m ON m.user_id=u.id AND m.cid=c.id
             WHERE r.id=$1 AND r.requester_id=$2 AND r.document_submitter_id=$2 AND r.automatic_action='Queued'
             AND p.model=r.target_model AND p.method=r.target_method AND p.company_id=c.id
             AND ((r.state='approved' AND p.auto_execute) OR (r.state='denied' AND p.auto_cancel))
             AND NOT EXISTS(SELECT FROM ir_approval_request later WHERE later.target_model=r.target_model
                   AND later.document_id=r.document_id AND later.id>r.id)",
            &[&id,&env.uid()]).await?;
        let row = rows.first().ok_or_else(unavailable)?;
        let model: &str = row.try_get(0).map_err(crate::routing::db)?;
        let requested: &str = row.try_get(1).map_err(crate::routing::db)?;
        let document: i64 = row.try_get(2).map_err(crate::routing::db)?;
        let company: i64 = row.try_get(3).map_err(crate::routing::db)?;
        let approved: bool = row.try_get(4).map_err(crate::routing::db)?;
        let (confirm, cancel) = match (model, requested) {
            ("purchase.order", "button_confirm") => ("button_confirm", "button_cancel"),
            ("sale.order", "action_confirm") => ("action_confirm", "action_cancel"),
            ("account.move", "action_post") => ("action_post", "button_cancel"),
            _ => return Err(unavailable()),
        };
        let source = env.records(model)?.browse([document])?;
        source.check_access(tx, Operation::Write).await?;
        source.lock_for_update(tx, true).await?;
        if source.related(tx, "company_id").await?.int()? != company
            || env.company_id()? != Some(company)
        {
            return Err(unavailable());
        }
        let action = if approved { confirm } else { cancel };
        // Use the same widened scope as the original RPC, including policies
        // in the requester's other active companies.
        require_background_call(env, tx, &ApprovalCall::model_level(model, action)?).await?;
        if !approved {
            source
                .call::<_, ()>(tx, "_verify_declined_document", (id,))
                .await?;
        }
        source.call::<_, ()>(tx, action, ()).await?;
        if approved
            && tx
                .query(
                    "SELECT FROM ir_approval_request WHERE id=$1 AND state='executed'",
                    &[&id],
                )
                .await?
                .is_empty()
        {
            return Err(unavailable());
        }
        Ok(())
    }
}
