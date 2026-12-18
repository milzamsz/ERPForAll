//! Refresh base's read-only receipt projections along with the native action and its ACLs,
//! including when an installation upgrades the Approvals addon on its own.
use erp_sdk::prelude::*;

erp_sdk::model_ref!(pub(crate) Request = "approval.request.view");
erp_sdk::model_ref!(Stage = "approval.request.stage");
erp_sdk::model_ref!(Scope = "approval.request.scope");

#[extend(Request, addon = "approvals")]
pub(crate) struct RequestWindow {}
#[extend(Stage, addon = "approvals")]
struct StageWindow {}
#[extend(Scope, addon = "approvals")]
struct RequestScope {}

use erp_sdk::{Operation, ValueMap};

async fn document_source(tx: &mut Transaction, receipt: &Records) -> Result<Option<Records>> {
    receipt
        .ensure_one()?
        .check_access(tx, Operation::Read)
        .await?;
    let id = receipt.int()?;
    let rows=tx.query("SELECT target_model,document_id FROM ir_approval_request WHERE id=$1 AND document_id IS NOT NULL",&[&id]).await?;
    if let Some(row) = rows.first() {
        let model: String = row.try_get(0).map_err(|e| Error::db(e.to_string()))?;
        let source_id: i64 = row.try_get(1).map_err(|e| Error::db(e.to_string()))?;
        let source = receipt.env().records(&model)?.browse([source_id])?;
        source.check_access(tx, Operation::Read).await?;
        return Ok(Some(source));
    }
    Ok(None)
}
async fn review_document(
    tx: &mut Transaction,
    receipt: &Records,
    source: &Records,
    approve: bool,
    reason: &str,
) -> Result<()> {
    let ctx = receipt.env().context();
    let (Some(Value::Int(step)), Some(Value::Str(digest))) =
        (ctx.get("approval_step"), ctx.get("approval_digest"))
    else {
        return Err(Error::validation("Refresh this review before deciding."));
    };
    crate::documents::decide_request(
        tx,
        source,
        receipt.int()?,
        Some((step, digest.to_string())),
        approve,
        reason,
    )
    .await
}
#[methods(Request, addon = "approvals")]
impl RequestWindow {
    #[method(override)]
    async fn action_approve(
        this: &RecordSet<Request>,
        tx: &mut Transaction,
        sup: Super,
    ) -> Result<()> {
        let r = this.as_records();
        if let Some(doc) = document_source(tx, r).await? {
            return review_document(tx, r, &doc, true, "").await;
        }
        sup.call(tx, r, ()).await
    }
    #[method(override)]
    async fn action_deny(
        this: &RecordSet<Request>,
        tx: &mut Transaction,
        sup: Super,
    ) -> Result<()> {
        let r = this.as_records();
        if document_source(tx, r).await?.is_some() {
            return Err(Error::validation(
                "Enter a reason to decline this document.",
            ));
        }
        sup.call(tx, r, ()).await
    }
    #[method]
    #[rpc(effect=write)]
    async fn action_deny_document(
        this: &RecordSet<Request>,
        tx: &mut Transaction,
        prompt_value: String,
    ) -> Result<()> {
        let r = this.as_records();
        let source = document_source(tx, r)
            .await?
            .ok_or_else(|| Error::validation("This request is a technical approval."))?;
        if prompt_value.trim().is_empty() {
            return Err(Error::validation("Enter a reason for declining."));
        }
        review_document(tx, r, &source, false, prompt_value.trim()).await
    }
    #[method]
    #[rpc(effect=read)]
    async fn action_open_document(
        this: &RecordSet<Request>,
        tx: &mut Transaction,
    ) -> Result<Value> {
        let src = document_source(tx, this.as_records())
            .await?
            .ok_or_else(|| Error::validation("This request has no source document."))?;
        Ok(Value::Map(Arc::new(ValueMap::from([
            ("type".into(), Value::str("ir.actions.act_window")),
            ("name".into(), Value::str("Document")),
            ("res_model".into(), Value::str(src.model_name())),
            ("res_id".into(), Value::Int(src.int()?)),
            ("target".into(), Value::str("current")),
            (
                "views".into(),
                Value::list([Value::list([Value::False, Value::str("form")])]),
            ),
        ]))))
    }
}
