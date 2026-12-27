// SPDX-License-Identifier: MIT OR Apache-2.0
//! An operator can publish reviewed mail only to a ticket in the receiving mailbox's company.
use super::*;
use erp_sdk::serde_json::json;

#[model(
    name = "helpdesk.incoming.review",
    description = "Review Support Email",
    kind = "transient",
    company_access = parent(edge = "ticket_id"),
    transient_max_age_seconds = 3600
)]
pub struct Review {
    #[field(
        many2one,
        comodel = "helpdesk.incoming",
        required = true,
        ondelete = "cascade"
    )]
    pub incoming_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "helpdesk.ticket",
        required = true,
        ondelete = "cascade"
    )]
    pub ticket_id: Option<RecId>,
    #[field(text, required = true, string = "Verified customer message")]
    pub body: Option<Arc<str>>,
    /// The team and subject of the message, for a ticket made from this dialog.
    #[field(
        many2one,
        comodel = "helpdesk.team",
        related = "incoming_id.mailbox_id.team_id"
    )]
    pub team_id: Option<RecId>,
    #[field(char, related = "incoming_id.name")]
    pub subject: Option<Arc<str>>,
}

#[methods(Incoming, addon = "helpdesk")]
impl Incoming {
    #[method]
    #[rpc(effect=read)]
    async fn action_review(this: &RecordSet<Incoming>, tx: &mut Transaction) -> Result<Value> {
        let r = this.ensure_one()?.as_records();
        r.check_access(tx, Operation::Read).await?;
        if r.cell(tx, "disposition").await? != Cell::Str("review".into()) {
            return Err(Error::user("This email has already been processed."));
        }
        let body = match r.cell(tx, "body").await? {
            Cell::Str(v) => v.to_string(),
            _ => String::new(),
        };
        Ok(Value::Json(Arc::new(
            json!({"type":"ir.actions.act_window","name":"Review incoming email",
            "res_model":"helpdesk.incoming.review","view_mode":"form","target":"new",
            "context":{"default_incoming_id":r.int()?,"default_body":body}}),
        )))
    }
}

#[methods(Review, addon = "helpdesk")]
impl Review {
    #[method]
    #[rpc(effect=write)]
    async fn action_publish(this: &RecordSet<Review>, tx: &mut Transaction) -> Result<Value> {
        let w = this.ensure_one()?.as_records();
        w.check_access(tx, Operation::Write).await?;
        if !tx
            .has_group(w.env(), "helpdesk.group_helpdesk_manager")
            .await?
        {
            return Err(Error::access(
                "Only a Helpdesk manager can publish reviewed mail.",
            ));
        }
        let receipt = w.related(tx, "incoming_id").await?;
        receipt
            .ensure_one()?
            .check_access(tx, Operation::Read)
            .await?;
        let rows = tx
            .query(
                "SELECT i.disposition::text,t.company_id::bigint,i.sender::text,i.files FROM helpdesk_incoming i
            JOIN helpdesk_mailbox b ON b.id=i.mailbox_id JOIN helpdesk_team t ON t.id=b.team_id
            WHERE i.id=$1 FOR UPDATE OF i,b",
                &[&receipt.int()?],
            )
            .await?;
        let row = rows.first().ok_or_else(bad)?;
        let state: String = row.try_get(0).map_err(|_| bad())?;
        if state != "review" {
            return Err(Error::user("This email has already been processed."));
        }
        let ticket = w.related(tx, "ticket_id").await?;
        ticket
            .ensure_one()?
            .check_access(tx, Operation::Write)
            .await?;
        ticket.lock_for_update(tx, true).await?;
        if ticket.cell(tx, "company_id").await? != Cell::Id(row.try_get(1).map_err(|_| bad())?) {
            return Err(Error::validation(
                "Choose a ticket in the mailbox's company.",
            ));
        }
        let Cell::Str(body) = w.cell(tx, "body").await? else {
            return Err(Error::validation("Enter the verified customer message."));
        };
        let state = ticket.cell(tx, "state").await?;
        if state == Cell::Str("resolved".into()) {
            ticket.call::<_, ()>(tx, "action_reopen", ()).await?;
        }
        // A ticket made for this message shows its agent who wrote, as an imported one does.
        let sender: Option<String> = row.try_get(2).map_err(|_| bad())?;
        let anonymous = ticket.cell(tx, "partner_id").await? == Cell::Null
            && ticket.cell(tx, "email_from").await? == Cell::Null;
        let opening = anonymous && state == Cell::Str("new".into()) && tx.query(
            "SELECT FROM helpdesk_update WHERE ticket_id=$1 AND kind IN ('customer','agent','promise') LIMIT 1",
            &[&ticket.int()?],
        ).await?.is_empty();
        if let Some(sender) = sender
            && anonymous
        {
            let vals = RawVals::new().set_cell("email_from", Cell::Str(sender.into()));
            crate::workflow::managed_write(tx, &ticket, vals).await?;
        }
        let update = crate::portal::append_public(tx, &ticket, "customer", &body, None).await?;
        let files: Option<Json> = row.try_get(3).map_err(|_| bad())?;
        for file in files.iter().filter_map(Json::as_array).flatten() {
            let text = |key: &str| file[key].as_str().ok_or_else(bad);
            let content = text("content")?.to_owned();
            crate::portal::attach_public(tx, &ticket, update, text("filename")?, content).await?;
        }
        if !opening {
            crate::workflow::public_reply(tx, &ticket, false).await?;
        }
        tx.execute(
            "UPDATE helpdesk_incoming SET disposition='reviewed',ticket_id=$1,files=NULL WHERE id=$2",
            &[&ticket.int()?, &receipt.int()?],
        )
        .await?;
        Ok(Value::Json(Arc::new(
            json!({"type":"ir.actions.act_window_close"}),
        )))
    }
}
