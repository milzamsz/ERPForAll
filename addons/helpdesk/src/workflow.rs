// SPDX-License-Identifier: MIT OR Apache-2.0
//! Shared state transitions for forms, imports, the agent desk and the customer portal.
use erp_sdk::prelude::*;
use erp_sdk::{CompanyId, Operation, SearchOptions, ValueMap};

use crate::calendar::MINUTE;
use crate::models::Ticket;
use crate::policy::{Policy, assign, date, eligible, integer, one, string};

const MANAGED: &[&str] = &[
    "original_source",
    "original_key",
    "original_history",
    "original_work_statement",
    "reference",
    "organization_id",
    "state",
    "opened_at",
    "response_started_at",
    "response_due_at",
    "first_response_at",
    "resolution_due_at",
    "resolved_at",
    "next_update_at",
    "paused_at",
    "cycle_started_at",
    "next_action",
    "assignment_reason",
    "rating",
    "first_response_minutes",
    "resolution_work_minutes",
    "risk_at",
    "sla_team_id",
    "paused_seconds",
    "resolution_met",
    "response_met",
    "cycle_ids",
    "customer_replied",
    "email_from",
];
const INTERNAL: &str = "__helpdesk_managed_write";

fn protect(env: &Env, values: &RawVals, creating: bool) -> Result<()> {
    for field in MANAGED {
        if values.contains(field)
            || values.iter_commands().any(|(name, _)| name == *field)
            || (creating && env.context().get(&format!("default_{field}")).is_some())
        {
            return Err(Error::validation(format!(
                "Helpdesk manages {field} through ticket actions."
            ))
            .with_fields([*field]));
        }
    }
    Ok(())
}

pub(crate) async fn managed_write(
    tx: &mut Transaction,
    ticket: &Records,
    vals: RawVals,
) -> Result<()> {
    // Only trusted Rust callers can construct a superuser environment. The flag keeps internal
    // writes on the ordinary ORM chain (and its mail tracking) without dispatching a second transition.
    let company = one(&ticket.related(tx, "company_id").await?)?;
    let owned = ticket.with_env(
        ticket
            .env()
            .with_context_replaced(erp_sdk::Context::new())
            .sudo(true)
            .with_company(company)?
            .with_context([(INTERNAL, Value::Bool(true))]),
    );
    owned.write(tx, vals).await
}

async fn stage_for(tx: &mut Transaction, env: &Env, state: &str) -> Result<i64> {
    let row = env
        .records("helpdesk.stage")?
        .search_with(
            tx,
            &Domain::field("state")?.eq(state),
            &SearchOptions::new().order("sequence, id").limit(1),
        )
        .await?;
    row.ids().first().copied().ok_or_else(|| {
        Error::validation(format!("Configure a helpdesk stage with status {state}."))
    })
}

fn as_id(value: Option<&Cell>) -> Option<i64> {
    match value {
        Some(Cell::Id(id)) => Some(*id),
        _ => None,
    }
}
fn now(tx: &Transaction) -> DateTime {
    tx.now().unwrap_or_else(DateTime::now)
}
fn minutes(micros: i64) -> Result<i32> {
    i32::try_from(micros / MINUTE)
        .map_err(|_| Error::validation("Service time is outside the supported range."))
}
fn timestamp(values: &mut RawVals, field: &'static str, time: DateTime) {
    values.insert(field.into(), Cell::DateTime(time));
}
async fn ticket_lock(tx: &mut Transaction, ticket: &Records) -> Result<()> {
    ticket
        .ensure_one()?
        .check_access(tx, Operation::Write)
        .await?;
    ticket.lock_for_update(tx, true).await
}

async fn reporter_organization(
    tx: &mut Transaction,
    env: &Env,
    reporter: i64,
    company: i64,
) -> Result<i64> {
    let partner = env.records("res.partner")?.browse([reporter])?;
    partner.check_access(tx, Operation::Read).await?;
    if let Cell::Id(owner) = partner.cell(tx, "company_id").await?
        && owner != company
    {
        return Err(Error::validation(
            "The ticket's contact belongs to another company. Choose another contact, or ask an administrator to clear the contact's company.",
        ));
    }
    let org = partner.related(tx, "commercial_partner_id").await?;
    one(&org)
}

async fn initial(tx: &mut Transaction, model: &Records, vals: &mut RawVals) -> Result<()> {
    let env = model.env();
    protect(env, vals, true)?;
    let defaults = model.vals_from_values(
        &model
            .default_get(tx, &["team_id", "stage_id", "user_id", "partner_id"])
            .await?,
    )?;
    for key in ["team_id", "stage_id", "user_id", "partner_id"] {
        if !vals.contains(key)
            && let Some(cell) = defaults.get(key)
        {
            vals.insert(key.into(), cell.clone());
        }
    }
    let team_id =
        as_id(vals.get("team_id")).ok_or_else(|| Error::validation("Choose a support team."))?;
    let team = env.records("helpdesk.team")?.browse([team_id])?;
    team.check_access(tx, Operation::Read).await?;
    if team.cell(tx, "active").await? != Cell::Bool(true) {
        return Err(Error::validation("Choose an active support team."));
    }
    let company = team.related(tx, "company_id").await?;
    let company_id = one(&company)?;
    if as_id(vals.get("company_id")).is_some_and(|id| id != company_id) {
        return Err(Error::validation(
            "The ticket must belong to the team's company.",
        ));
    }
    if let Some(partner) = as_id(vals.get("partner_id")) {
        let organization = reporter_organization(tx, env, partner, company_id).await?;
        vals.insert("organization_id".into(), Cell::Id(organization));
    }
    let policy = Policy::load(tx, &team).await?;
    let created = now(tx);
    let stage = match as_id(vals.get("stage_id")) {
        Some(stage) => stage,
        None => stage_for(tx, env, "new").await?,
    };
    let state = string(
        tx,
        &env.records("helpdesk.stage")?.browse([stage])?,
        "state",
    )
    .await?;
    if !matches!(state.as_ref(), "new" | "open") {
        return Err(Error::validation(
            "Open the ticket in a new or in-progress stage before handling or resolving it.",
        ));
    }
    let zone = string(tx, &company, "tz").await?;
    let reference = erp_sdk::sequence::draw_by_code(
        tx,
        env,
        "helpdesk.ticket",
        CompanyId::new(company_id)?,
        Some(Date::context_today_at(&zone, created)?),
    )
    .await?;
    vals.insert("company_id".into(), Cell::Id(company_id));
    vals.insert("stage_id".into(), Cell::Id(stage));
    vals.insert("state".into(), Cell::Str(state));
    vals.insert("sla_team_id".into(), Cell::Id(team_id));
    vals.insert("reference".into(), Cell::Str(reference.into()));
    vals.insert(
        "next_action".into(),
        Cell::Str("The support team will review your request.".into()),
    );
    vals.insert(
        "assignment_reason".into(),
        Cell::Str("Assigned by an agent.".into()),
    );
    timestamp(vals, "opened_at", created);
    timestamp(vals, "cycle_started_at", created);
    timestamp(
        vals,
        "response_due_at",
        policy.calendar.deadline(created, policy.response)?,
    );
    timestamp(
        vals,
        "resolution_due_at",
        policy.calendar.deadline(created, policy.resolution)?,
    );
    timestamp(
        vals,
        "next_update_at",
        policy.calendar.deadline(created, policy.update)?,
    );
    timestamp(
        vals,
        "risk_at",
        policy
            .calendar
            .deadline(created, policy.response.min(policy.resolution) * 3 / 4)?,
    );
    Ok(())
}

async fn transition(
    tx: &mut Transaction,
    ticket: &Records,
    vals: &mut RawVals,
    new: &str,
) -> Result<()> {
    let old = string(tx, ticket, "state").await?;
    if old.as_ref() == new {
        return Ok(());
    }
    let current = now(tx);
    let team = if old.as_ref() == "resolved" {
        ticket.related(tx, "team_id").await?
    } else {
        ticket.related(tx, "sla_team_id").await?
    };
    let policy = Policy::load(tx, &team).await?;
    let mut paused = integer(tx, ticket, "paused_seconds").await?;
    let unanswered = ticket.cell(tx, "first_response_at").await? == Cell::Null;
    let mut response_due = match ticket.cell(tx, "response_due_at").await? {
        Cell::DateTime(due) => Some(due),
        _ => None,
    };
    vals.insert("paused_at".into(), Cell::Null);
    vals.insert("state".into(), Cell::Str(new.into()));
    let due = if old.as_ref() == "resolved" {
        vals.insert("sla_team_id".into(), Cell::Id(one(&team)?));
        vals.insert("resolved_at".into(), Cell::Null);
        vals.insert("resolution_met".into(), Cell::Bool(false));
        vals.insert("resolution_work_minutes".into(), Cell::Int(0));
        vals.insert("paused_seconds".into(), Cell::Int(0));
        vals.insert("rating".into(), Cell::Int(0));
        timestamp(vals, "cycle_started_at", current);
        let due = policy.calendar.deadline(current, policy.resolution)?;
        timestamp(vals, "resolution_due_at", due);
        timestamp(
            vals,
            "next_update_at",
            policy.calendar.deadline(current, policy.update)?,
        );
        if unanswered && response_due.is_none() {
            let due = policy.calendar.deadline(current, policy.response)?;
            timestamp(vals, "response_started_at", current);
            timestamp(vals, "response_due_at", due);
            response_due = Some(due);
        }
        due
    } else {
        let mut due = date(tx, ticket, "resolution_due_at").await?;
        if let Cell::DateTime(since) = ticket.cell(tx, "paused_at").await? {
            let elapsed = policy.calendar.work_between(since, current)?;
            paused = paused
                .checked_add(
                    i32::try_from(elapsed / 1_000_000)
                        .map_err(|_| Error::validation("Pause exceeds the supported range."))?,
                )
                .ok_or_else(|| Error::validation("Pause exceeds the supported range."))?;
            due = policy.calendar.deadline(due, elapsed)?;
            timestamp(vals, "resolution_due_at", due);
            vals.insert("paused_seconds".into(), Cell::Int(paused));
        }
        due
    };
    match new {
        "waiting" => {
            if policy.pause {
                timestamp(vals, "paused_at", current);
                // The customer acts next, so support owes no update.
                vals.insert("next_update_at".into(), Cell::Null);
            }
            vals.insert(
                "next_action".into(),
                Cell::Str("Please reply with the requested information.".into()),
            );
        }
        "new" | "open" => {
            // A date that an agent promised while waiting stays.
            if old.as_ref() == "waiting"
                && !matches!(ticket.cell(tx, "next_update_at").await?, Cell::DateTime(at) if at > current)
            {
                timestamp(
                    vals,
                    "next_update_at",
                    policy.calendar.deadline(current, policy.update)?,
                );
            }
            vals.insert(
                "next_action".into(),
                Cell::Str("The support team is working on your request.".into()),
            );
        }
        "resolved" => {
            let started = date(tx, ticket, "cycle_started_at").await?;
            let worked = minutes(
                (policy.calendar.work_between(started, current)? - i64::from(paused) * 1_000_000)
                    .max(0),
            )?;
            timestamp(vals, "resolved_at", current);
            vals.insert("resolution_met".into(), Cell::Bool(current <= due));
            vals.insert("resolution_work_minutes".into(), Cell::Int(worked));
            vals.insert(
                "next_action".into(),
                Cell::Str("Review the resolution and rate your experience.".into()),
            );
            vals.insert("next_update_at".into(), Cell::Null);
            vals.insert("customer_replied".into(), Cell::Bool(false));
            ticket
                .env()
                .sudo(true)
                .records("helpdesk.sla.cycle")?
                .create(
                    tx,
                    vec![
                        RawVals::new()
                            .set_cell("ticket_id", Cell::Id(one(ticket)?))
                            .set_cell("team_id", Cell::Id(one(&team)?))
                            .set_cell("started_at", Cell::DateTime(started))
                            .set_cell("ended_at", Cell::DateTime(current))
                            .set_cell("due_at", Cell::DateTime(due))
                            .set_cell("met", Cell::Bool(current <= due))
                            .set_cell("working_minutes", Cell::Int(worked)),
                    ],
                )
                .await?;
        }
        _ => return Err(Error::validation("Unknown Helpdesk status.")),
    }
    let resolution_warning = policy
        .calendar
        .before(due, (policy.resolution / 4).min(60 * MINUTE))?;
    let warning = match (new, unanswered) {
        ("resolved", _) | ("waiting", false) if new == "resolved" || policy.pause => None,
        (_, true) => {
            let response_warning = policy.calendar.before(
                response_due.ok_or_else(|| {
                    Error::validation("The open ticket has no response deadline.")
                })?,
                (policy.response / 4).min(60 * MINUTE),
            )?;
            Some(if new == "waiting" && policy.pause {
                response_warning
            } else {
                response_warning.min(resolution_warning)
            })
        }
        _ => Some(resolution_warning),
    };
    vals.insert("risk_at".into(), warning.map_or(Cell::Null, Cell::DateTime));
    Ok(())
}

async fn move_to(tx: &mut Transaction, ticket: &Records, state: &str) -> Result<()> {
    ticket_lock(tx, ticket).await?;
    let stage = stage_for(tx, ticket.env(), state).await?;
    ticket
        .write(tx, RawVals::new().set_cell("stage_id", Cell::Id(stage)))
        .await
}

/// Caller has authenticated the author and written the public message in the same transaction.
pub(crate) async fn public_reply(
    tx: &mut Transaction,
    ticket: &Records,
    agent: bool,
) -> Result<()> {
    ticket_lock(tx, ticket).await?;
    if agent && ticket.cell(tx, "partner_id").await? == Cell::Null
        && tx.query("SELECT 1 FROM helpdesk_ticket t WHERE t.id=$1 AND t.portal_named_only AND EXISTS(SELECT FROM helpdesk_portal_ticket_grant g WHERE g.ticket_id=t.id)", &[&ticket.int()?]).await?.is_empty()
    {
        return Err(Error::validation(
            "Verify and link the reporting customer before sending a public reply.",
        ));
    }
    let state = string(tx, ticket, "state").await?;
    if !agent {
        let replied = RawVals::new().set_cell("customer_replied", Cell::Bool(true));
        managed_write(tx, ticket, replied).await?;
        if state.as_ref() == "waiting" {
            move_to(tx, ticket, "open").await?;
        }
        return Ok(());
    }
    if state.as_ref() == "new" {
        move_to(tx, ticket, "open").await?;
    }
    let team = ticket.related(tx, "sla_team_id").await?;
    if state.as_ref() == "resolved" && team.is_empty() {
        // A reply on an archived case cannot establish when its previous service clock began.
        return Ok(());
    }
    let policy = Policy::load(tx, &team).await?;
    let at = now(tx);
    let mut vals = RawVals::new().set_cell("customer_replied", Cell::Bool(false));
    let paused = state.as_ref() == "waiting" && policy.pause;
    if state.as_ref() != "resolved" && !paused {
        timestamp(
            &mut vals,
            "next_update_at",
            policy.calendar.deadline(at, policy.update)?,
        );
    }
    if ticket.cell(tx, "first_response_at").await? == Cell::Null {
        let start = match ticket.cell(tx, "response_started_at").await? {
            Cell::DateTime(at) => at,
            _ => date(tx, ticket, "opened_at").await?,
        };
        let due = date(tx, ticket, "response_due_at").await?;
        timestamp(&mut vals, "first_response_at", at);
        vals.insert(
            "first_response_minutes".into(),
            Cell::Int(minutes(policy.calendar.work_between(start, at)?)?),
        );
        vals.insert("response_met".into(), Cell::Bool(at <= due));
        let risk = if state.as_ref() == "resolved" || paused {
            Cell::Null
        } else {
            let resolution = date(tx, ticket, "resolution_due_at").await?;
            Cell::DateTime(
                policy
                    .calendar
                    .before(resolution, (policy.resolution / 4).min(60 * MINUTE))?,
            )
        };
        vals.insert("risk_at".into(), risk);
    }
    managed_write(tx, ticket, vals).await
}
pub(crate) async fn promise(
    tx: &mut Transaction,
    ticket: &Records,
    at: DateTime,
    next_action: &str,
) -> Result<()> {
    ticket_lock(tx, ticket).await?;
    if at <= now(tx)
        || next_action.trim().is_empty()
        || string(tx, ticket, "state").await?.as_ref() == "resolved"
    {
        return Err(Error::validation(
            "Choose a future update time and describe the next action on this open ticket.",
        ));
    }
    managed_write(
        tx,
        ticket,
        RawVals::new()
            .set_cell("next_update_at", Cell::DateTime(at))
            .set_cell("next_action", Cell::Str(next_action.trim().into()))
            .set_cell("customer_replied", Cell::Bool(false)),
    )
    .await
}
pub(crate) async fn rate(tx: &mut Transaction, ticket: &Records, stars: i32) -> Result<()> {
    ticket_lock(tx, ticket).await?;
    if ticket.cell(tx, "active").await? != Cell::Bool(true) {
        return Err(Error::validation("Unarchive the ticket before rating it."));
    }
    if !(1..=5).contains(&stars) || string(tx, ticket, "state").await?.as_ref() != "resolved" {
        return Err(Error::validation(
            "Rate a resolved ticket from one to five stars.",
        ));
    }
    managed_write(
        tx,
        ticket,
        RawVals::new().set_cell("rating", Cell::Int(stars)),
    )
    .await
}

#[methods(Ticket, addon = "helpdesk")]
impl Ticket {
    #[method(override)]
    async fn default_get(
        this: &RecordSet<Ticket>,
        tx: &mut Transaction,
        fields: Vec<String>,
        sup: Super,
    ) -> Result<ValueMap> {
        let mut result: ValueMap = sup.call(tx, this.as_records(), (fields.clone(),)).await?;
        let wants = |name: &str| fields.iter().any(|field| field == name);
        if wants("team_id") && !result.contains_key("team_id") {
            let mut domain = Domain::field("active")?.eq(true);
            if let Some(company) = this.env().company_id()? {
                domain = domain & Domain::field("company_id")?.eq(company);
            }
            let available = this
                .env()
                .records("helpdesk.team")?
                .search_with(tx, &domain, &SearchOptions::new().limit(2))
                .await?;
            if available.len() == 1 {
                result.insert("team_id".into(), Value::Int(one(&available)?));
            }
        }
        if wants("stage_id") && !result.contains_key("stage_id") {
            result.insert(
                "stage_id".into(),
                Value::Int(stage_for(tx, this.env(), "new").await?),
            );
        }
        Ok(result)
    }

    #[method(override)]
    async fn create(
        this: &RecordSet<Ticket>,
        tx: &mut Transaction,
        mut rows: Vec<RawVals>,
        sup: Super,
    ) -> Result<Records> {
        let model = this.as_records();
        model.check_access(tx, Operation::Create).await?;
        if crate::history::restoring(model.env()) {
            return sup.call(tx, model, (rows,)).await;
        }
        tx.savepoint(async move |tx| {
            for vals in &mut rows {
                initial(tx, model, vals).await?;
            }
            let tickets: Records = sup.call(tx, model, (rows,)).await?;
            for ticket in tickets.iter() {
                let initial_status = string(tx, &ticket, "state").await?;
                crate::portal::record_status(tx, &ticket, &initial_status).await?;
                if ticket.related(tx, "user_id").await?.is_empty() {
                    assign(tx, &ticket).await?;
                }
            }
            Ok(tickets)
        })
        .await
    }

    #[method(override)]
    async fn write(
        this: &RecordSet<Ticket>,
        tx: &mut Transaction,
        vals: RawVals,
        sup: Super,
    ) -> Result<()> {
        let records = this.as_records();
        if records.env().su() && records.env().context().get(INTERNAL) == Some(Value::Bool(true)) {
            return sup.call(tx, records, (vals,)).await;
        }
        protect(this.env(), &vals, false)?;
        records.check_access(tx, Operation::Write).await?;
        tx.savepoint(async move |tx| {
            if records.len() != 1 {
                for ticket in records.iter() {
                    ticket.write(tx, vals.clone()).await?;
                }
                return Ok(());
            }
            records.lock_for_update(tx, true).await?;
            let mut vals = vals;
            let mut reroute = false;
            let mut status = None;
            if let Some(next) = vals.get("partner_id").cloned() {
                let current = records.cell(tx, "partner_id").await?;
                if current == Cell::Null && let Cell::Id(reporter) = &next {
                    let company = one(&records.related(tx, "company_id").await?)?;
                    let org = reporter_organization(tx,records.env(),*reporter,company).await?;
                    vals.insert("organization_id".into(), Cell::Id(org));
                }
                if matches!(current, Cell::Id(_)) && next != current {
                    return Err(Error::validation("This ticket already belongs to a customer. Open a new ticket for a different reporter."));
                }
            }
            if let Some(team_id) = as_id(vals.get("team_id")) {
                let team = this.env().records("helpdesk.team")?.browse([team_id])?;
                let company = one(&team.related(tx, "company_id").await?)?;
                if records.cell(tx, "company_id").await? != Cell::Id(company) {
                    return Err(Error::validation("Choose a team in the ticket's company."));
                }
                if records.cell(tx, "team_id").await? != Cell::Id(team_id) {
                    if team.cell(tx, "active").await? != Cell::Bool(true) {
                        return Err(Error::validation("Choose an active support team."));
                    }
                    if vals.commands("tag_ids").is_none() && !vals.contains("tag_ids") {
                        vals = vals.set_commands("tag_ids", [erp_sdk::Command::clear()]);
                    }
                    reroute = as_id(vals.get("user_id")).is_none();
                    if reroute {
                        vals.insert("user_id".into(), Cell::Null);
                    }
                }
            }
            if vals.contains("company_id")
                && vals.get("company_id") != Some(&records.cell(tx, "company_id").await?)
            {
                return Err(Error::validation("The ticket's company is fixed."));
            }
            if let Some(stage_id) = as_id(vals.get("stage_id")) {
                let stage = this.env().records("helpdesk.stage")?.browse([stage_id])?;
                let state = string(tx, &stage, "state").await?;
                if state != string(tx, records, "state").await? {
                    // The owner of a closed or waiting ticket may have left the team meanwhile.
                    if matches!(state.as_ref(), "new" | "open") && !vals.contains("user_id")
                        && let Cell::Id(owner) = records.cell(tx, "user_id").await?
                    {
                        let team = records.related(tx, "team_id").await?;
                        if !eligible(tx, &team).await?.contains(&owner) {
                            vals.insert("user_id".into(), Cell::Null);
                            reroute = true;
                        }
                    }
                    transition(tx, records, &mut vals, &state).await?;
                    status = Some(state);
                }
            }
            if vals.contains("user_id") && !reroute {
                vals.insert(
                    "assignment_reason".into(),
                    Cell::Str(
                        if as_id(vals.get("user_id")).is_some() {
                            "Assigned by an agent."
                        } else {
                            "Awaiting manual triage."
                        }
                        .into(),
                    ),
                );
            }
            if !vals.contains("user_id")
                && (vals.commands("tag_ids").is_some() || vals.contains("tag_ids"))
                && records.related(tx, "user_id").await?.is_empty()
            {
                reroute = true;
            }
            let check_followers = reroute || vals.contains("team_id") || vals.contains("user_id");
            let (): () = sup.call(tx, records, (vals,)).await?;
            // The caller could write this ticket, and the write may have moved it to a team whose
            // tickets they do not read.
            let written = records.sudo(true);
            if reroute {
                assign(tx, &written).await?;
            }
            if check_followers {
                crate::policy::restrict_followers(tx, &written).await?;
            }
            if let Some(state) = status {
                crate::portal::record_status(tx, &written, &state).await?;
            }
            Ok(())
        })
        .await
    }

    #[constrains("team_id", "user_id", "tag_ids", "company_id", "partner_id")]
    async fn _check_routing(this: &RecordSet<Ticket>, tx: &mut Transaction) -> Result<()> {
        for ticket in this.as_records().iter() {
            let team = ticket.related(tx, "team_id").await?;
            let team_id = one(&team)?;
            if team.cell(tx, "company_id").await? != ticket.cell(tx, "company_id").await? {
                return Err(Error::validation(
                    "The ticket and team must belong to the same company.",
                ));
            }
            if !crate::history::restoring(ticket.env())
                && let Cell::Id(uid) = ticket.cell(tx, "user_id").await?
                && !eligible(tx, &team).await?.contains(&uid)
            {
                return Err(Error::validation(
                    "Choose an active Helpdesk agent who belongs to this team and company.",
                ));
            }
            for tag in ticket.related(tx, "tag_ids").await?.iter() {
                if tag.cell(tx, "team_id").await? != Cell::Id(team_id) {
                    return Err(Error::validation(
                        "Choose routing tags belonging to the selected team.",
                    ));
                }
            }
        }
        Ok(())
    }

    /// A portal contact gets nothing from the share, so it is refused instead of ignored. The
    /// refusal names the contact, which can also be a colleague who left after the share.
    #[constrains("shared_partner_ids")]
    async fn _check_shared(this: &RecordSet<Ticket>, tx: &mut Transaction) -> Result<()> {
        for ticket in this.as_records().iter() {
            for contact in ticket.related(tx, "shared_partner_ids").await?.iter() {
                if contact.cell(tx, "partner_share").await? == Cell::Bool(true) {
                    let Cell::Str(name) = contact.cell(tx, "display_name").await? else {
                        return Err(Error::invariant("A contact has no display name."));
                    };
                    return Err(Error::validation(format!(
                        "Remove {name} from Shared with: this contact has no active internal user."
                    )));
                }
            }
        }
        Ok(())
    }

    #[method]
    #[rpc(effect=write)]
    pub async fn action_take(this: &RecordSet<Ticket>, tx: &mut Transaction) -> Result<()> {
        let t = this.as_records();
        ticket_lock(tx, t).await?;
        if string(tx, t, "state").await?.as_ref() == "resolved" {
            return Err(Error::validation("Reopen the ticket before taking it."));
        }
        if let Cell::Id(uid) = t.cell(tx, "user_id").await?
            && uid != this.env().uid()
        {
            return Err(Error::validation("Another agent already owns this ticket."));
        }
        t.write(
            tx,
            RawVals::new().set_cell("user_id", Cell::Id(this.env().uid())),
        )
        .await
    }
    /// The organization is fixed when the reporter is linked: a contact who moves must not open the
    /// ticket to another customer's supervisors. A manager decides it for a corrected contact, and
    /// the history records the change.
    #[method]
    #[rpc(effect=write)]
    async fn action_update_organization(
        this: &RecordSet<Ticket>,
        tx: &mut Transaction,
    ) -> Result<()> {
        let ticket = this.as_records();
        ticket_lock(tx, ticket).await?;
        if !ticket.env().su()
            && !tx
                .has_group(ticket.env(), "helpdesk.group_helpdesk_manager")
                .await?
        {
            return Err(Error::access(
                "Only a Helpdesk manager can change the reporting organization.",
            ));
        }
        let Cell::Id(reporter) = ticket.cell(tx, "partner_id").await? else {
            return Err(Error::user("Link the reporter first."));
        };
        let company = one(&ticket.related(tx, "company_id").await?)?;
        let organization = reporter_organization(tx, ticket.env(), reporter, company).await?;
        if ticket.cell(tx, "organization_id").await? == Cell::Id(organization) {
            return Err(Error::user(
                "The ticket already has the organization of its reporter. To change it, first correct the company on the contact.",
            ));
        }
        let linked = tx
            .query(
                "SELECT FROM helpdesk_followup WHERE ticket_id=$1 LIMIT 1",
                &[&ticket.int()?],
            )
            .await?;
        if !linked.is_empty() {
            return Err(Error::user(
                "This ticket has linked documents of its present organization. Open a new ticket for the other organization.",
            ));
        }
        let vals = RawVals::new().set_cell("organization_id", Cell::Id(organization));
        managed_write(tx, ticket, vals).await
    }
    #[method]
    #[rpc(effect=write)]
    pub async fn action_resolve(this: &RecordSet<Ticket>, tx: &mut Transaction) -> Result<()> {
        move_to(tx, this.as_records(), "resolved").await
    }
    #[method]
    #[rpc(effect=write)]
    pub async fn action_reopen(this: &RecordSet<Ticket>, tx: &mut Transaction) -> Result<()> {
        let ticket = this.as_records();
        ticket_lock(tx, ticket).await?;
        if ticket.cell(tx, "active").await? != Cell::Bool(true) {
            return Err(Error::validation(
                "Unarchive the ticket before reopening it.",
            ));
        }
        if string(tx, ticket, "state").await?.as_ref() != "resolved" {
            return Err(Error::validation("Only a resolved ticket may be reopened."));
        }
        move_to(tx, ticket, "open").await
    }
}
