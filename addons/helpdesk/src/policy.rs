// SPDX-License-Identifier: MIT OR Apache-2.0
//! Team service policies and tag-based workload routing.
use crate::calendar::{Calendar, MINUTE};
use crate::models::{Stage, Team};
use erp_sdk::prelude::*;
use erp_sdk::{Operation, UserId};

pub(crate) async fn integer(tx: &mut Transaction, row: &Records, field: &str) -> Result<i32> {
    match row.cell(tx, field).await? {
        Cell::Int(n) => Ok(n),
        _ => Err(Error::invariant(format!("Missing integer field {field}."))),
    }
}
pub(crate) async fn string(tx: &mut Transaction, row: &Records, field: &str) -> Result<Arc<str>> {
    match row.cell(tx, field).await? {
        Cell::Str(s) => Ok(s),
        _ => Err(Error::invariant(format!("Missing text field {field}."))),
    }
}
pub(crate) async fn date(tx: &mut Transaction, row: &Records, field: &str) -> Result<DateTime> {
    match row.cell(tx, field).await? {
        Cell::DateTime(d) => Ok(d),
        _ => Err(Error::invariant(format!("Missing service date {field}."))),
    }
}
pub(crate) fn one(row: &Records) -> Result<i64> {
    row.ensure_one()?.int()
}

pub(crate) struct Policy {
    pub(crate) calendar: Calendar,
    pub(crate) response: i64,
    pub(crate) resolution: i64,
    pub(crate) update: i64,
    pub(crate) pause: bool,
}
impl Policy {
    pub(crate) async fn load(tx: &mut Transaction, team: &Records) -> Result<Self> {
        let holidays = team
            .env()
            .records("helpdesk.holiday")?
            .search(tx, &Domain::field("team_id")?.eq(one(team)?))
            .await?;
        let dates = RecordSet::<crate::models::Holiday>::try_from(holidays)?
            .mapped(tx, crate::models::Holiday::DAY)
            .await?;
        let calendar = Calendar::new(
            &string(tx, team, "timezone").await?,
            &string(tx, team, "working_days").await?,
            integer(tx, team, "start_hour").await?,
            integer(tx, team, "end_hour").await?,
            dates.into_iter().flatten(),
        )?;
        let target = |minutes: i32| {
            if !(1..=525600).contains(&minutes) {
                return Err(Error::validation(
                    "Service targets must be between one minute and one year.",
                ));
            }
            Ok(i64::from(minutes) * MINUTE)
        };
        Ok(Self {
            calendar,
            response: target(integer(tx, team, "response_minutes").await?)?,
            resolution: target(integer(tx, team, "resolution_minutes").await?)?,
            update: target(integer(tx, team, "update_minutes").await?)?,
            pause: team.cell(tx, "pause_waiting").await? == Cell::Bool(true),
        })
    }
}

/// Make concurrent routing decisions for this team serialize under PostgreSQL repeatable read.
/// The team is already authorized. Publishing a new row version also fences concurrent membership edits.
pub(crate) async fn fence_team(tx: &mut Transaction, team: &Records) -> Result<()> {
    team.check_access(tx, Operation::Read).await?;
    tx.execute(
        "UPDATE helpdesk_team SET write_date = write_date WHERE id = $1",
        &[&one(team)?],
    )
    .await?;
    Ok(())
}
pub(crate) async fn eligible(tx: &mut Transaction, team: &Records) -> Result<Vec<i64>> {
    // A team member can operate the queue without broad read access to other user records.
    // Route against the whole authorized roster, including coworkers hidden by user record rules.
    team.check_access(tx, Operation::Read).await?;
    let ids = team.sudo(true).related(tx, "member_ids").await?.ids();
    company_agents(tx, team, Some(ids)).await
}
pub(crate) async fn company_agents(
    tx: &mut Transaction,
    team: &Records,
    within: Option<Vec<i64>>,
) -> Result<Vec<i64>> {
    let company = one(&team.related(tx, "company_id").await?)?;
    let env = team.env().sudo(true);
    let mut domain = Domain::field("active")?.eq(true)
        & Domain::field("share")?.eq(false)
        & Domain::condition("company_ids", Operator::In, vec![company])?;
    if let Some(ids) = within {
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        domain = domain & Domain::field("id")?.in_(ids);
    }
    let users = env.records("res.users")?.search(tx, &domain).await?;
    let mut result = Vec::with_capacity(users.len());
    for uid in users.ids() {
        if tx
            .user_has_group(&env, UserId::new(uid)?, "helpdesk.group_helpdesk_agent")
            .await?
        {
            result.push(uid);
        }
    }
    Ok(result)
}

pub(crate) async fn assign(tx: &mut Transaction, ticket: &Records) -> Result<()> {
    let team = ticket.related(tx, "team_id").await?;
    fence_team(tx, &team).await?;
    let tags = ticket.related(tx, "tag_ids").await?;
    let mut candidates = eligible(tx, &team).await?;
    for tag in tags.iter() {
        let experts = tag.sudo(true).related(tx, "agent_ids").await?.ids();
        candidates.retain(|uid| experts.contains(uid));
    }
    // ACL and tag eligibility were checked above. Aggregate only those candidates in the
    // authorized team, including people without any open ticket. Fencing the team makes
    // concurrent inserts retry with a fresh view of the per-agent workload.
    tx.flush().await?;
    let rows = tx
        .query(
            "SELECT agent.uid FROM unnest($1::bigint[]) AS agent(uid)
         LEFT JOIN helpdesk_ticket ticket ON ticket.team_id = $2
            AND ticket.user_id = agent.uid AND ticket.state <> 'resolved'
         GROUP BY agent.uid ORDER BY count(ticket.id), agent.uid LIMIT 1",
            &[&candidates, &one(&team)?],
        )
        .await?;
    let (assignee, reason) = match rows.first() {
        Some(row) => (
            Cell::Id(
                row.try_get(0)
                    .map_err(|_| Error::invariant("Invalid routed agent."))?,
            ),
            if tags.is_empty() {
                "Lowest open workload in this team."
            } else {
                "Matches all routing tags and has the lowest open workload."
            },
        ),
        None => (
            Cell::Null,
            if tags.is_empty() {
                "Triage required: no eligible team member."
            } else {
                "Triage required: no eligible member covers all routing tags."
            },
        ),
    };
    super::workflow::managed_write(
        tx,
        ticket,
        RawVals::new()
            .set_cell("user_id", assignee)
            .set_cell("assignment_reason", Cell::Str(reason.into())),
    )
    .await
}

/// Later chatter messages are readable by every notified follower, independently of ticket
/// access. Remove internal subscriptions lost through a handover, reassignment or team change.
/// Group by subscriber so closing a team costs one unfollow per person, not one per ticket.
pub(crate) async fn restrict_followers(tx: &mut Transaction, changed: &Records) -> Result<()> {
    let (teams, tickets) = if changed.model_name() == "helpdesk.team" {
        (changed.ids(), Vec::new())
    } else {
        (Vec::new(), changed.ids())
    };
    tx.flush().await?;
    let rows = tx.query(
        "SELECT u.id::bigint, f.partner_id::bigint, u.active AND c.user_id IS NOT NULL AS eligible,
                (m.user_id IS NOT NULL OR t.user_id IS NOT DISTINCT FROM u.id) AS assigned,
                array_agg(t.id::bigint ORDER BY t.id)
         FROM helpdesk_ticket t JOIN helpdesk_team team ON team.id = t.team_id
         JOIN mail_followers f ON f.res_model = 'helpdesk.ticket' AND f.res_id = t.id
         JOIN res_users u ON u.partner_id = f.partner_id AND NOT u.share
         LEFT JOIN res_company_users_rel c ON c.cid = t.company_id AND c.user_id = u.id
         LEFT JOIN helpdesk_team_user_rel m ON m.team_id = t.team_id AND m.user_id = u.id
         WHERE team.members_only AND (t.team_id = ANY($1::bigint[]) OR t.id = ANY($2::bigint[]))
         GROUP BY 1, 2, 3, 4 ORDER BY 1, 2, 3, 4",
        &[&teams, &tickets],
    ).await?;
    let env = changed.env();
    let invalid = || Error::invariant("Invalid ticket subscription.");
    for row in rows {
        let uid = UserId::new(row.try_get(0).map_err(|_| invalid())?)?;
        let eligible: bool = row.try_get(2).map_err(|_| invalid())?;
        let assigned: bool = row.try_get(3).map_err(|_| invalid())?;
        let group = if assigned {
            "helpdesk.group_helpdesk_agent"
        } else {
            "helpdesk.group_helpdesk_manager"
        };
        if eligible && tx.user_has_group(env, uid, group).await? {
            continue;
        }
        let partner: i64 = row.try_get(1).map_err(|_| invalid())?;
        let ids: Vec<i64> = row.try_get(4).map_err(|_| invalid())?;
        env.records("helpdesk.ticket")?
            .browse(ids)?
            .call::<_, ()>(tx, "unfollow", (vec![partner],))
            .await?;
    }
    Ok(())
}

#[methods(Team, addon = "helpdesk")]
impl Team {
    #[method]
    #[rpc(effect=read)]
    async fn action_ticket_board(this: &RecordSet<Team>, tx: &mut Transaction) -> Result<Value> {
        let team = this.as_records().ensure_one()?;
        team.check_access(tx, Operation::Read).await?;
        let id = team.int()?;
        let name = string(tx, team, "name").await?;
        Ok(Value::Json(Arc::new(erp_sdk::serde_json::json!({
            "type":"ir.actions.act_window","name":format!("{name} tickets"),"res_model":"helpdesk.ticket",
            "views":[[false,"list"],[false,"form"]], "target":"current",
            "domain":[["team_id","=",id]],"context":{"default_team_id":id}
        }))))
    }

    #[constrains(
        "timezone",
        "working_days",
        "start_hour",
        "end_hour",
        "response_minutes",
        "resolution_minutes",
        "update_minutes"
    )]
    async fn _check_calendar(this: &RecordSet<Team>, tx: &mut Transaction) -> Result<()> {
        for team in this.as_records().iter() {
            Policy::load(tx, &team).await?;
        }
        Ok(())
    }

    #[constrains("active")]
    async fn _check_mailbox(this: &RecordSet<Team>, tx: &mut Transaction) -> Result<()> {
        for team in this.as_records().iter() {
            if team.cell(tx, "active").await? == Cell::Bool(true) {
                continue;
            }
            let domain =
                Domain::field("team_id")?.eq(one(&team)?) & Domain::field("active")?.eq(true);
            let mailboxes = team.env().records("helpdesk.mailbox")?;
            // A team has at most one mailbox.
            if let Some(mailbox) = mailboxes.search(tx, &domain).await?.iter().next() {
                return Err(Error::validation(format!(
                    "Mail to {} still opens tickets for this team. Turn off that mailbox before you archive the team.",
                    string(tx, &mailbox, "name").await?
                )));
            }
        }
        Ok(())
    }

    #[method(override)]
    async fn write(
        this: &RecordSet<Team>,
        tx: &mut Transaction,
        vals: RawVals,
        sup: Super,
    ) -> Result<()> {
        if vals.contains("company_id") {
            for team in this.as_records().iter() {
                if vals.get("company_id") != Some(&team.cell(tx, "company_id").await?) {
                    return Err(Error::validation(
                        "A support team stays in its company. Create another team to serve a different company.",
                    ));
                }
            }
        }
        let check_followers = vals.contains("members_only")
            || vals.contains("member_ids")
            || vals.commands("member_ids").is_some();
        let (): () = sup.call(tx, this.as_records(), (vals,)).await?;
        if check_followers {
            restrict_followers(tx, this.as_records()).await?;
        }
        Ok(())
    }
}

#[methods(Stage, addon = "helpdesk")]
impl Stage {
    #[method(override)]
    async fn write(
        this: &RecordSet<Stage>,
        tx: &mut Transaction,
        vals: RawVals,
        sup: Super,
    ) -> Result<()> {
        if vals.contains("state") {
            for stage in this.as_records().iter() {
                if vals.get("state") != Some(&stage.cell(tx, "state").await?) {
                    return Err(Error::validation(
                        "The public status of a stage is fixed. Create a new stage for another status.",
                    ));
                }
            }
        }
        sup.call(tx, this.as_records(), (vals,)).await
    }
}
