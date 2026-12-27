// SPDX-License-Identifier: MIT OR Apache-2.0
//! Track ticket work on the same entries as the follow-up project.
erp_sdk::addon!(
    name = "helpdesk_timesheet",
    depends = ["base", "hr_timesheet", "helpdesk_project"]
);
use erp_sdk::{Operation, prelude::*, serde_json::json};
erp_sdk::model_ref!(Ticket = "helpdesk.ticket");
erp_sdk::model_ref!(Entry = "hr.timesheet.entry");

#[extend(Ticket, addon = "helpdesk_timesheet")]
pub struct TicketTime {}
#[methods(Ticket, addon = "helpdesk_timesheet")]
impl TicketTime {
    #[method]
    #[rpc(effect=read)]
    async fn action_log_time(this: &RecordSet<Ticket>, tx: &mut Transaction) -> Result<Value> {
        this.as_records().check_access(tx, Operation::Read).await?;
        Ok(Value::Json(Arc::new(
            json!({"type":"ir.actions.client","tag":"hr_timesheet.weekly","name":"Log ticket time","params":{"source":"helpdesk.ticket","source_id":this.as_records().int()?}}),
        )))
    }
}
#[extend(Entry, addon = "helpdesk_timesheet")]
pub struct TicketEntry {
    #[field(
        many2one,
        comodel = "helpdesk.ticket",
        ondelete = "restrict",
        index = true,
        string = "Support ticket",
        groups = "helpdesk.group_helpdesk_agent"
    )]
    pub ticket_id: Option<RecId>,
}
#[methods(Entry, addon = "helpdesk_timesheet")]
impl TicketEntry {
    #[method(override)]
    async fn _timesheet_source(
        this: &RecordSet<Entry>,
        tx: &mut Transaction,
        model: String,
        id: i64,
        sup: Super,
    ) -> Result<RawVals> {
        if model != "helpdesk.ticket" {
            return sup.call(tx, this.as_records(), (model, id)).await;
        }
        let env = this.env();
        if !tx.has_group(env, "helpdesk.group_helpdesk_agent").await? {
            return Err(Error::access("Ticket time is for support agents."));
        }
        let ticket = env.records("helpdesk.ticket")?.browse([id])?;
        ticket.check_access(tx, Operation::Read).await?;
        let c = tx
            .companies(env)
            .await?
            .first()
            .map(|id| id.get())
            .ok_or_else(|| Error::access("Select a company."))?;
        if ticket.cell(tx, "company_id").await? != Cell::Id(c) {
            return Err(Error::access("Choose a ticket in the current company."));
        }
        // The ticket's internal follow-up fields are scoped to Project users. An unassigned agent can
        // still log internal ticket time; a linked project is used only when the agent may read it.
        let mut source = RawVals::new();
        if tx.has_group(env, "project.group_project_user").await? {
            for field in ["followup_task_id", "followup_project_id"] {
                let work = ticket.related(tx, field).await?;
                let work = work.filtered_access(tx, Operation::Read).await?;
                if !work.is_empty() {
                    let target = (work.model_name().to_owned(), work.int()?);
                    source = sup.call(tx, this.as_records(), target).await?;
                    break;
                }
            }
        }
        Ok(source.set_cell("ticket_id", Cell::Id(id)))
    }
    #[method(override)]
    async fn _timesheet_copy_source(
        this: &RecordSet<Entry>,
        tx: &mut Transaction,
        sup: Super,
    ) -> Result<RawVals> {
        let source: RawVals = sup.call(tx, this.as_records(), ()).await?;
        Ok(source.set_cell("ticket_id", this.as_records().cell(tx, "ticket_id").await?))
    }
}
