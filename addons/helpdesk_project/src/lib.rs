// SPDX-License-Identifier: MIT OR Apache-2.0
//! Project tasks for customer support tickets.
use erp_sdk::prelude::*;

erp_sdk::addon!(
    name = "helpdesk_project",
    depends = ["base", "helpdesk", "project"]
);
erp_sdk::model_ref!(Ticket = "helpdesk.ticket");

erp_sdk::model_ref!(Task = "project.task");

#[extend(Ticket, addon = "helpdesk_project")]
pub struct ProjectFollowup {
    #[field(
        many2one,
        comodel = "project.project",
        ondelete = "set null",
        copy = false,
        groups = "project.group_project_user",
        string = "Follow-up project"
    )]
    pub followup_project_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "project.task",
        ondelete = "set null",
        copy = false,
        groups = "project.group_project_user",
        string = "Existing task"
    )]
    pub followup_task_id: Option<RecId>,
}

#[methods(Ticket, addon = "helpdesk_project")]
impl ProjectFollowup {
    #[method]
    #[rpc(effect = write)]
    async fn action_helpdesk_task(this: &RecordSet<Ticket>, tx: &mut Transaction) -> Result<Value> {
        tx.savepoint(async |tx| create_or_link_task(tx, this.as_records()).await)
            .await
    }
}

async fn create_or_link_task(tx: &mut Transaction, ticket: &Records) -> Result<Value> {
    let ticket = ticket.ensure_one()?;
    ticket.check_access(tx, erp_sdk::Operation::Write).await?;
    let existing = ticket.related(tx, "followup_task_id").await?;
    let project = ticket.related(tx, "followup_project_id").await?;
    let key = match (existing.ids().first(), project.ids().first()) {
        (Some(id), _) => *id,
        (_, Some(id)) => -id,
        _ => {
            return Err(Error::user(
                "Choose a follow-up project or an existing task.",
            ));
        }
    };
    let kind = "project_task".to_owned();
    if let Some(result) = ticket
        .call::<_, Option<Value>>(tx, "_helpdesk_begin_followup", (kind.clone(), key))
        .await?
    {
        return Ok(result);
    }
    let task = if existing.is_empty() {
        project.check_access(tx, erp_sdk::Operation::Read).await?;
        let company = ticket.cell(tx, "company_id").await?;
        // Every company shares a project without one. Its tasks have no company either.
        let owner = project.cell(tx, "company_id").await?;
        if owner != Cell::Null && owner != company {
            return Err(Error::validation(
                "Choose a project in the ticket's company, or one that all companies share.",
            ));
        }
        if !project.related(tx, "partner_id").await?.is_empty() {
            ticket
                .call::<_, ()>(tx, "_helpdesk_validate_document", (project.clone(),))
                .await?;
        }
        let Cell::Id(company_id) = company else {
            return Err(Error::user("Choose a company first."));
        };
        let vals = RawVals::new()
            .set_cell("name", ticket.cell(tx, "name").await?)
            .set_cell("project_id", Cell::Id(project.ids()[0]))
            .set_cell("company_id", owner)
            .set_cell("partner_id", ticket.cell(tx, "partner_id").await?);
        ticket
            .env()
            .with_company(company_id)?
            .without_default_overrides()
            .records("project.task")?
            .create(tx, vec![vals])
            .await?
    } else {
        existing
    };
    ticket
        .call(tx, "_helpdesk_finish_followup", (kind, key, task))
        .await
}

fn public_status(state: &str) -> Option<&'static str> {
    match state {
        "in_progress" => Some("Work started"),
        "done" => Some("Work completed"),
        "cancelled" => Some("Work cancelled"),
        _ => None,
    }
}

#[extend(Task, addon = "helpdesk_project")]
pub struct PublicProgress {}

#[methods(Task, addon = "helpdesk_project")]
impl PublicProgress {
    #[method]
    async fn _helpdesk_progress_label(
        _this: &RecordSet<Task>,
        _tx: &mut Transaction,
        _kind: String,
        state: String,
    ) -> Result<Option<(String, bool)>> {
        Ok(public_status(&state).map(|label| (label.to_owned(), false)))
    }
}

/// Publish source state changes even when domain services complete them using SQL.
pub static SQL_MANIFEST: erp_sdk::sql_objects::SqlObjectManifest =
    erp_sdk::sql_objects::SqlObjectManifest::new("helpdesk_project", &["followup_state"]);
#[erp_sdk::sql_objects::linkme::distributed_slice(erp_sdk::sql_objects::SQL_OBJECT_DECLS)]
#[linkme(crate = erp_sdk::sql_objects::linkme)]
static FOLLOWUP_STATE: erp_sdk::sql_objects::SqlObjectDecl = {
    use erp_sdk::sql_objects::{SqlEvent, SqlLevel, SqlObjectDecl, SqlTiming, SqlTriggerDecl};
    SqlObjectDecl::trigger(
        "helpdesk_project",
        "followup_state",
        SqlTriggerDecl::new(
            "helpdesk_project_followup_state",
            "project.task",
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
        assert_eq!(public_status("in_progress"), Some("Work started"));
        assert_eq!(public_status("done"), Some("Work completed"));
        assert_eq!(public_status("cancelled"), Some("Work cancelled"));
    }
}
