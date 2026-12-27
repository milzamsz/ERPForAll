// SPDX-License-Identifier: MIT OR Apache-2.0
//! A Helpdesk-scoped staff picker for assignments and team skills. The form exposes
//! eligible employees' display names without granting access to their user accounts.
use crate::models::{Tag, Team, Ticket};
use crate::policy::{company_agents, eligible, fence_team, one};
use erp_sdk::prelude::*;
use erp_sdk::{Command, Context, Operation, serde_json::json};

#[model(name = "helpdesk.staff.change", description = "Choose Helpdesk Agent", kind = "transient",
    company_access = parent(edge = "team_id"), transient_max_age_seconds = 3600)]
pub struct StaffChange {
    #[field(
        many2one,
        comodel = "helpdesk.team",
        required = true,
        ondelete = "cascade"
    )]
    pub team_id: Option<RecId>,
    #[field(many2one, comodel = "helpdesk.tag", ondelete = "cascade")]
    pub tag_id: Option<RecId>,
    #[field(many2one, comodel = "helpdesk.ticket", ondelete = "cascade")]
    pub ticket_id: Option<RecId>,
    #[field(char, string = "Agent")]
    pub agent_key: Option<Arc<str>>,
    #[field(text, readonly = true)]
    pub directory: Option<Arc<str>>,
    #[field(text, string = "Current agents", readonly = true)]
    pub current_staff: Option<Arc<str>>,
    #[field(boolean, string = "Remove this agent")]
    pub remove: bool,
}

/// Moves a ticket to another team. A form reads its ticket again after saving, which is refused
/// when only the new team's members may read it, so this dialog then ends on the ticket list.
#[model(name = "helpdesk.handover", description = "Move Ticket to Another Team", kind = "transient",
    company_access = parent(edge = "ticket_id"), transient_max_age_seconds = 3600)]
pub struct Handover {
    #[field(
        many2one,
        comodel = "helpdesk.ticket",
        required = true,
        ondelete = "cascade"
    )]
    pub ticket_id: Option<RecId>,
    #[field(many2one, comodel = "res.company", related = "ticket_id.company_id")]
    pub company_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "helpdesk.team",
        string = "New team",
        required = true,
        ondelete = "cascade"
    )]
    pub team_id: Option<RecId>,
}

async fn choices(tx: &mut Transaction, target: &Records, team: &Records) -> Result<Vec<i64>> {
    if target.model_name() == "helpdesk.team" {
        company_agents(tx, team, None).await
    } else {
        eligible(tx, team).await
    }
}
async fn names(tx: &mut Transaction, users: &Records) -> Result<Vec<(String, String)>> {
    let mut result: Vec<_> = users
        .ids()
        .into_iter()
        .zip(users.cells(tx, "name").await?)
        .map(|(uid, name)| {
            let label = match name {
                Cell::Str(name) if !name.trim().is_empty() => name.to_string(),
                _ => format!("Agent #{uid}"),
            };
            (uid.to_string(), label)
        })
        .collect();
    result.sort_by(|a, b| a.1.cmp(&b.1).then_with(|| a.0.cmp(&b.0)));
    Ok(result)
}
async fn picker(tx: &mut Transaction, target: &Records, field: &str) -> Result<Value> {
    target
        .ensure_one()?
        .check_access(tx, Operation::Write)
        .await?;
    let team = if target.model_name() == "helpdesk.team" {
        target.clone()
    } else {
        target.related(tx, "team_id").await?
    };
    let ids = choices(tx, target, &team).await?;
    let env = target.env().sudo(true);
    let available = names(tx, &env.records("res.users")?.browse(ids)?).await?;
    let assigned = target.sudo(true).related(tx, field).await?;
    let current = names(tx, &assigned)
        .await?
        .into_iter()
        .map(|(_, label)| label)
        .collect::<Vec<_>>()
        .join(", ");
    let mut vals = RawVals::new()
        .set_cell("team_id", Cell::Id(one(&team)?))
        .set_cell("directory", Cell::Str(json!(available).to_string().into()))
        .set_cell("current_staff", Cell::Str(current.into()));
    let title = match target.model_name() {
        "helpdesk.ticket" => {
            vals = vals.set_cell("ticket_id", Cell::Id(one(target)?));
            "Assign ticket"
        }
        "helpdesk.tag" => {
            vals = vals.set_cell("tag_id", Cell::Id(one(target)?));
            "Manage tag specialists"
        }
        _ => "Manage team agents",
    };
    // Keep choices on the operator's transient record. Dialog defaults have a small byte limit.
    let wizard = target
        .env()
        .with_context_replaced(Context::new())
        .with_company(one(&team.related(tx, "company_id").await?)?)?
        .records("helpdesk.staff.change")?
        .create(tx, vec![vals])
        .await?;
    Ok(Value::Json(Arc::new(
        json!({"type":"ir.actions.act_window","name":title,
        "res_model":"helpdesk.staff.change","views":[[false,"form"]],"res_id":one(&wizard)?,"target":"new"}),
    )))
}

#[methods(Team, addon = "helpdesk")]
impl Team {
    #[method]
    #[rpc(effect=write)]
    async fn action_staff(this: &RecordSet<Team>, tx: &mut Transaction) -> Result<Value> {
        picker(tx, this.as_records(), "member_ids").await
    }
}
#[methods(Tag, addon = "helpdesk")]
impl Tag {
    #[method]
    #[rpc(effect=write)]
    async fn action_staff(this: &RecordSet<Tag>, tx: &mut Transaction) -> Result<Value> {
        picker(tx, this.as_records(), "agent_ids").await
    }
}
#[methods(Ticket, addon = "helpdesk")]
impl Ticket {
    #[method]
    #[rpc(effect=write)]
    async fn action_staff(this: &RecordSet<Ticket>, tx: &mut Transaction) -> Result<Value> {
        picker(tx, this.as_records(), "user_id").await
    }

    #[method]
    #[rpc(effect=read)]
    async fn action_move(this: &RecordSet<Ticket>, tx: &mut Transaction) -> Result<Value> {
        let ticket = this.ensure_one()?.as_records();
        ticket.check_access(tx, Operation::Write).await?;
        Ok(Value::Json(Arc::new(
            json!({"type":"ir.actions.act_window","name":"Move to another team",
            "res_model":"helpdesk.handover","views":[[false,"form"]],"target":"new",
            "context":{"default_ticket_id":ticket.int()?}}),
        )))
    }
}
#[methods(Handover, addon = "helpdesk")]
impl Handover {
    #[method]
    #[rpc(effect=write)]
    async fn action_apply(this: &RecordSet<Handover>, tx: &mut Transaction) -> Result<Value> {
        let handover = this.ensure_one()?.as_records();
        handover.check_access(tx, Operation::Write).await?;
        let ticket = handover.related(tx, "ticket_id").await?;
        let team = handover.cell(tx, "team_id").await?;
        ticket
            .write(tx, RawVals::new().set_cell("team_id", team))
            .await?;
        Ok(Value::Json(Arc::new(
            if ticket.has_access(tx, Operation::Read).await? {
                json!({"type":"ir.actions.act_window_close"})
            } else {
                json!({"type":"ir.actions.act_window","name":"Support tickets",
                "res_model":"helpdesk.ticket","views":[[false,"list"],[false,"form"]],"target":"current"})
            },
        )))
    }
}
#[methods(StaffChange, addon = "helpdesk")]
impl StaffChange {
    #[method]
    #[rpc(effect=write)]
    async fn action_apply(this: &RecordSet<StaffChange>, tx: &mut Transaction) -> Result<Value> {
        let change = this.ensure_one()?.as_records();
        change.check_access(tx, Operation::Write).await?;
        let team = change.related(tx, "team_id").await?;
        let tag = change.related(tx, "tag_id").await?;
        let ticket = change.related(tx, "ticket_id").await?;
        if !tag.is_empty() && !ticket.is_empty() {
            return Err(Error::validation("Choose a single Helpdesk record."));
        }
        let (target, field) = if !ticket.is_empty() {
            (&ticket, "user_id")
        } else if !tag.is_empty() {
            (&tag, "agent_ids")
        } else {
            (&team, "member_ids")
        };
        target.check_access(tx, Operation::Write).await?;
        target.lock_for_update(tx, true).await?;
        if target.model_name() != "helpdesk.team"
            && target.related(tx, "team_id").await?.ids() != team.ids()
        {
            return Err(Error::validation("Choose the team that owns this record."));
        }
        fence_team(tx, &team).await?;
        let id = match change.cell(tx, "agent_key").await? {
            Cell::Str(key) => key.parse::<i64>().ok(),
            _ => None,
        }
        .ok_or_else(|| Error::validation("Choose a Helpdesk agent."))?;
        if !choices(tx, target, &team).await?.contains(&id) {
            return Err(Error::validation(
                "Choose an active Helpdesk agent in this team and company.",
            ));
        }
        let env = change
            .env()
            .with_context_replaced(Context::new())
            .sudo(true)
            .with_company(one(&team.related(tx, "company_id").await?)?)?;
        let remove = change.cell(tx, "remove").await? == Cell::Bool(true);
        if field == "user_id" {
            if remove {
                return Err(Error::validation("Choose an agent to assign this ticket."));
            }
            target
                .write(tx, RawVals::new().set_cell(field, Cell::Id(id)))
                .await?;
        } else {
            let uid = RecId::from_real(id)
                .ok_or_else(|| Error::invariant("Invalid Helpdesk user identity."))?;
            let command = if remove {
                Command::unlink(uid)
            } else {
                Command::link(uid)
            };
            // Authorization was checked on the target. Only this validated UID and relation
            // can reach the elevated write, independently of any values sent by the wizard.
            target
                .with_env(env)
                .write(tx, RawVals::new().set_commands(field, [command]))
                .await?;
        }
        Ok(Value::Json(Arc::new(
            json!({"type":"ir.actions.act_window_close"}),
        )))
    }
}

#[erp_sdk::__private::linkme::distributed_slice(erp_sdk::views::FIELD_WIDGETS)]
#[linkme(crate = erp_sdk::__private::linkme)]
static AGENT_PICKER: erp_sdk::views::WidgetDecl =
    erp_sdk::views::WidgetDecl::new("helpdesk.agent_picker", &["char"]);
