// SPDX-License-Identifier: MIT OR Apache-2.0
//! Customer credit notes for support tickets.
use erp_sdk::prelude::*;

mod demo;

erp_sdk::addon!(
    name = "helpdesk_account",
    depends = ["base", "helpdesk", "account"]
);
erp_sdk::model_ref!(Ticket = "helpdesk.ticket");

erp_sdk::model_ref!(Move = "account.move");
erp_sdk::model_ref!(Reversal = "account.move.reversal");

#[extend(Ticket, addon = "helpdesk_account")]
pub struct InvoiceFollowup {
    #[field(
        many2one,
        comodel = "account.move",
        copy = false,
        ondelete = "set null",
        groups = "account.group_account_user",
        string = "Customer invoice"
    )]
    pub followup_invoice_id: Option<RecId>,
}

#[extend(Reversal, addon = "helpdesk_account", kind = "transient")]
pub struct TicketCredit {
    #[field(
        many2one,
        comodel = "helpdesk.ticket",
        ondelete = "restrict",
        copy = false,
        string = "Support ticket"
    )]
    pub helpdesk_ticket_id: Option<RecId>,
}

async fn prepare(
    ticket: &Records,
    tx: &mut Transaction,
    invoice: &Records,
) -> Result<Option<Value>> {
    if invoice.is_empty() {
        return Err(Error::user("Choose a posted customer invoice."));
    }
    invoice.ensure_one()?;
    ticket
        .call::<_, ()>(tx, "_helpdesk_validate_document", (invoice.clone(),))
        .await?;
    if invoice.cell(tx, "state").await? != Cell::Str("posted".into())
        || invoice.cell(tx, "move_type").await? != Cell::Str("out_invoice".into())
    {
        return Err(Error::validation("Choose a posted customer invoice."));
    }
    let existing: Option<Value> = ticket
        .call(
            tx,
            "_helpdesk_begin_followup",
            ("customer_credit".to_owned(), invoice.ids()[0]),
        )
        .await?;
    let Some(existing) = existing else {
        return Ok(None);
    };
    let Value::Json(mut action) = existing else {
        return Err(Error::invariant("Invalid credit-note action."));
    };
    let view = tx
        .query(
            "SELECT res_id FROM ir_model_data WHERE module='account' AND name='view_invoice_form' AND model='ir.ui.view'",
            &[],
        )
        .await?;
    let view: i64 = view
        .first()
        .ok_or_else(|| Error::invariant("Accounting's credit-note form is missing."))?
        .try_get(0)
        .map_err(|e| Error::db("Could not read the credit-note form.").with_source(e))?;
    let fields = Arc::make_mut(&mut action)
        .as_object_mut()
        .ok_or_else(|| Error::invariant("Invalid credit-note action."))?;
    fields.insert(
        "views".to_owned(),
        erp_sdk::serde_json::json!([[view, "form"]]),
    );
    Ok(Some(Value::Json(action)))
}

#[methods(Ticket, addon = "helpdesk_account")]
impl InvoiceFollowup {
    #[method]
    #[rpc(effect = write)]
    async fn action_helpdesk_credit_note(
        this: &RecordSet<Ticket>,
        tx: &mut Transaction,
    ) -> Result<Value> {
        let ticket = this.as_records().ensure_one()?;
        ticket.check_access(tx, erp_sdk::Operation::Write).await?;
        let invoice = ticket.related(tx, "followup_invoice_id").await?;
        if let Some(existing) = prepare(ticket, tx, &invoice).await? {
            return Ok(existing);
        }
        let action: Value = invoice.call(tx, "action_open_reversal_wizard", ()).await?;
        let Value::Json(mut action) = action else {
            return Err(Error::invariant("Unexpected reversal wizard action."));
        };
        let context = Arc::make_mut(&mut action)
            .get_mut("context")
            .and_then(|v| v.as_object_mut())
            .ok_or_else(|| Error::invariant("Reversal wizard context is missing."))?;
        context.insert(
            "default_helpdesk_ticket_id".into(),
            erp_sdk::serde_json::json!(ticket.ids()[0]),
        );
        Ok(Value::Json(action))
    }
}

#[methods(Reversal, addon = "helpdesk_account")]
impl TicketCredit {
    #[method(override)]
    async fn reverse_moves(
        this: &RecordSet<Reversal>,
        tx: &mut Transaction,
        sup: Super,
    ) -> Result<Value> {
        let wizard = this.as_records().ensure_one()?;
        wizard.check_access(tx, erp_sdk::Operation::Write).await?;
        let ticket = wizard.related(tx, "helpdesk_ticket_id").await?;
        if ticket.is_empty() {
            return sup.call(tx, wizard, ()).await;
        }
        tx.savepoint(async move |tx| {
            let invoice = wizard.related(tx, "move_id").await?;
            if ticket.related(tx, "followup_invoice_id").await?.ids() != invoice.ids() {
                return Err(Error::validation(
                    "The selected invoice changed. Open the wizard from the ticket again.",
                ));
            }
            if let Some(existing) = prepare(&ticket, tx, &invoice).await? {
                wizard.unlink(tx).await?;
                return Ok(existing);
            }
            let action: Value = sup.call(tx, wizard, ()).await?;
            let Value::Json(result) = &action else {
                return Err(Error::invariant(
                    "Accounting did not return the credit note.",
                ));
            };
            let credit = result
                .get("res_id")
                .and_then(|v| v.as_i64())
                .ok_or_else(|| Error::invariant("The new credit note has no record ID."))?;
            let _: Value = ticket
                .call(
                    tx,
                    "_helpdesk_finish_followup",
                    (
                        "customer_credit".to_owned(),
                        invoice.ids()[0],
                        invoice.browse([credit])?,
                    ),
                )
                .await?;
            Ok(action)
        })
        .await
    }
}

fn public_status(state: &str, kind: &str) -> Option<&'static str> {
    match (state, kind) {
        ("posted", "out_refund") => Some("Credit note issued"),
        ("cancel", "out_refund") => Some("Credit note cancelled"),
        _ => None,
    }
}

#[extend(Move, addon = "helpdesk_account")]
pub struct PublicProgress {}

#[methods(Move, addon = "helpdesk_account")]
impl PublicProgress {
    #[method]
    async fn _helpdesk_progress_label(
        this: &RecordSet<Move>,
        tx: &mut Transaction,
        _kind: String,
        state: String,
    ) -> Result<Option<(String, bool)>> {
        let Cell::Str(kind) = this.as_records().cell(tx, "move_type").await? else {
            return Err(Error::invariant("Credit note type is missing."));
        };
        Ok(public_status(&state, &kind).map(|label| (label.to_owned(), true)))
    }
}

/// Publish source state changes even when domain services complete them using SQL.
pub static SQL_MANIFEST: erp_sdk::sql_objects::SqlObjectManifest =
    erp_sdk::sql_objects::SqlObjectManifest::new("helpdesk_account", &["followup_state"]);
#[erp_sdk::sql_objects::linkme::distributed_slice(erp_sdk::sql_objects::SQL_OBJECT_DECLS)]
#[linkme(crate = erp_sdk::sql_objects::linkme)]
static FOLLOWUP_STATE: erp_sdk::sql_objects::SqlObjectDecl = {
    use erp_sdk::sql_objects::{SqlEvent, SqlLevel, SqlObjectDecl, SqlTiming, SqlTriggerDecl};
    SqlObjectDecl::trigger(
        "helpdesk_account",
        "followup_state",
        SqlTriggerDecl::new(
            "helpdesk_account_followup_state",
            "account.move",
            ("helpdesk", "record_followup"),
            SqlTiming::After,
            &[SqlEvent::Update],
            SqlLevel::Statement,
        )
        .old_table("old_rows")
        .new_table("new_rows"),
    )
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn publishes_only_customer_facing_progress() {
        assert_eq!(public_status("draft", "out_refund"), None);
        assert_eq!(public_status("posted", "out_invoice"), None);
        assert_eq!(
            public_status("posted", "out_refund"),
            Some("Credit note issued")
        );
        assert_eq!(public_status("cancel", "out_invoice"), None);
        assert_eq!(
            public_status("cancel", "out_refund"),
            Some("Credit note cancelled")
        );
    }
}
