// SPDX-License-Identifier: MIT OR Apache-2.0
//! Hands a signing request to a colleague. The signers' links and the jobs of a request run with
//! the rights of its sender, so they stop when that user is archived.
use crate::workflow::{evidence, inconsistent, now, request};
use erp_sdk::Operation;
use erp_sdk::prelude::*;
use erp_sdk::serde_json::json;

#[model(
    name = "sign.sender.change",
    description = "Change Signing Sender",
    kind = "transient",
    transient_max_age_seconds = 3600,
    company_access = direct(
        field = "company_id",
        branch = "exact",
        empty = "deny",
        parent = "request_id"
    )
)]
pub struct SignSenderChange {
    #[field(many2one, comodel = "sign.request", required, ondelete = "cascade")]
    pub request_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "res.company",
        related = "request_id.company_id",
        store = true
    )]
    pub company_id: Option<RecId>,
    #[field(many2one, comodel = "res.users", required, ondelete = "cascade")]
    pub sender_id: Option<RecId>,
}

#[methods(SignSenderChange)]
impl SignSenderChange {
    #[method]
    #[rpc(effect = write)]
    pub async fn action_apply(
        this: &RecordSet<SignSenderChange>,
        tx: &mut Transaction,
    ) -> Result<Value> {
        let wizard = this.ensure_one()?;
        wizard
            .as_records()
            .check_access(tx, Operation::Write)
            .await?;
        let id = wizard
            .get(tx, SignSenderChange::REQUEST_ID)
            .await?
            .ok_or_else(inconsistent)?
            .get();
        let sender = wizard
            .get(tx, SignSenderChange::SENDER_ID)
            .await?
            .ok_or_else(|| Error::validation("Choose the new sender."))?
            .get();
        let env = wizard.env();
        env.records("sign.request")?
            .browse([id])?
            .check_access(tx, Operation::Write)
            .await?;
        let mut req = request(tx, id, true).await?;
        let eligible = Domain::field("id")?.eq(sender)
            & Domain::field("active")?.eq(true)
            & Domain::field("share")?.eq(false)
            & Domain::condition("company_ids", Operator::In, vec![req.company])?;
        if env
            .records("res.users")?
            .search_count(tx, &eligible, Some(1))
            .await?
            == 0
        {
            return Err(Error::validation(
                "Choose an active internal user who may work in the company of this request.",
            ));
        }
        tx.execute(
            "UPDATE sign_request SET sender_id=$2,write_date=clock_timestamp() WHERE id=$1",
            &[&id, &sender],
        )
        .await?;
        let former = std::mem::replace(&mut req.sender, sender);
        // A draft has no history yet, and evidence would keep it from being deleted.
        if req.state != "draft" {
            evidence(
                tx,
                &req,
                None,
                "sender_changed",
                json!({"actor": env.uid(), "from": former, "to": sender}),
            )
            .await?;
        }
        match req.state.as_str() {
            "sent" => {
                let left = req.expires.unwrap_or_default() - now(tx).await?;
                crate::jobs::enqueue_expiry(tx, &req, left).await?;
            }
            "sealing" => crate::jobs::queue_finalization(tx, &req).await?,
            _ => {}
        }
        Ok(Value::Json(Arc::new(
            json!({"type": "ir.actions.act_window_close"}),
        )))
    }
}
