// SPDX-License-Identifier: MIT OR Apache-2.0
//! Support teams, routing labels, tickets and completed SLA cycles.
use crate::{MailActivityMixin, MailThread};
use erp_sdk::prelude::*;

/// Support Team.
#[model(name = "helpdesk.team", description = "Support Team", company_access = direct(field = "company_id", branch = "exact", empty = "deny"))]
pub struct Team {
    #[field(char, string = "Team name", required = true)]
    pub name: Option<Arc<str>>,
    #[field(
        many2one,
        comodel = "res.company",
        string = "Company",
        index = true,
        required = true,
        ondelete = "restrict"
    )]
    pub company_id: Option<RecId>,
    #[field(boolean, string = "Active", default = true)]
    pub active: bool,
    #[field(boolean, string = "Accept portal tickets", default = false)]
    pub portal_enabled: bool,
    #[field(boolean, string = "Accept employee tickets", default = false)]
    pub employee_enabled: bool,
    #[field(
        boolean,
        string = "Only members see the tickets",
        default = false,
        help = "Agents outside the team cannot read or answer its tickets. Helpdesk managers can."
    )]
    pub members_only: bool,
    #[field(
        many2many,
        comodel = "res.users",
        bypass_search_access,
        relation = "helpdesk_team_user_rel",
        column1 = "team_id",
        column2 = "user_id",
        string = "Agents"
    )]
    pub member_ids: Vec<RecId>,
    #[field(char, string = "Working time zone", default = "UTC", required = true)]
    pub timezone: Option<Arc<str>>,
    #[field(
        char,
        string = "Working days (Monday = 1)",
        default = "1,2,3,4,5",
        required = true
    )]
    pub working_days: Option<Arc<str>>,
    #[field(integer, string = "Opening hour", default = 9)]
    pub start_hour: i32,
    #[field(integer, string = "Closing hour", default = 17)]
    pub end_hour: i32,
    #[field(integer, string = "First response (working minutes)", default = 120)]
    pub response_minutes: i32,
    #[field(integer, string = "Resolution (working minutes)", default = 960)]
    pub resolution_minutes: i32,
    #[field(
        integer,
        string = "Customer update interval (working minutes)",
        default = 240
    )]
    pub update_minutes: i32,
    #[field(boolean, string = "Pause resolution while waiting", default = true)]
    pub pause_waiting: bool,
}

/// Team Holiday.
#[model(name = "helpdesk.holiday", description = "Team Holiday", company_access = parent(edge = "team_id"), constraints = [("_unique_day", "unique(team_id, day)", "This date is already a holiday for the team.")])]
pub struct Holiday {
    #[field(char, string = "Holiday", required = true)]
    pub name: Option<Arc<str>>,
    #[field(
        many2one,
        comodel = "helpdesk.team",
        string = "Team",
        index = true,
        required = true,
        ondelete = "restrict"
    )]
    pub team_id: Option<RecId>,
    #[field(date, required = true, index = true, string = "Non-working date")]
    pub day: Option<Date>,
}

/// Ticket Stage.
#[model(
    name = "helpdesk.stage",
    description = "Ticket Stage",
    order = "sequence,id"
)]
pub struct Stage {
    #[field(char, string = "Stage", required = true)]
    pub name: Option<Arc<str>>,
    #[field(integer, string = "Sequence", default = 10)]
    pub sequence: i32,
    #[field(selection, selection = [("new","New"),("open","In progress"),("waiting","Waiting for customer"),("resolved","Resolved")], required = true, default = "new", index = true)]
    pub state: Option<Arc<str>>,
}

/// Routing Tag.
#[model(name = "helpdesk.tag", description = "Routing Tag", company_access = parent(edge = "team_id"), constraints = [("_team_name", "unique(team_id, name)", "This tag already exists on this team.")])]
pub struct Tag {
    #[field(char, string = "Tag", required = true)]
    pub name: Option<Arc<str>>,
    #[field(
        many2one,
        comodel = "helpdesk.team",
        string = "Team",
        index = true,
        required = true,
        ondelete = "restrict"
    )]
    pub team_id: Option<RecId>,
    #[field(
        many2many,
        comodel = "res.users",
        relation = "helpdesk_tag_user_rel",
        column1 = "tag_id",
        column2 = "user_id",
        string = "Agents skilled in this tag"
    )]
    pub agent_ids: Vec<RecId>,
}

/// Helpdesk Ticket.
#[model(name = "helpdesk.ticket", description = "Helpdesk Ticket", inherit = [MailThread,MailActivityMixin], order = "priority desc, next_update_at, id", indexes = [("_routing_load", "(team_id, user_id) WHERE state <> 'resolved'")], constraints = [("_ref_unique", "unique(company_id, reference)", "The ticket reference must be unique for this company."), ("_original_key", "unique(company_id, original_source, original_key)", "This original ticket was already restored."), ("_archive_resolved", "CHECK(active OR state = 'resolved')", "Resolve the ticket before archiving it, and unarchive it before reopening.")], company_access = direct(field = "company_id", branch = "exact", empty = "deny"))]
pub struct Ticket {
    #[field(boolean, string = "Active", required = true, default = true)]
    pub active: bool,
    #[field(
        char,
        string = "Source system",
        readonly,
        copy = false,
        groups = "helpdesk.group_helpdesk_manager"
    )]
    pub original_source: Option<Arc<str>>,
    #[field(
        char,
        string = "Original ticket ID",
        readonly,
        copy = false,
        groups = "helpdesk.group_helpdesk_manager"
    )]
    pub original_key: Option<Arc<str>>,
    #[field(
        json,
        string = "Original ticket history",
        readonly,
        copy = false,
        groups = "helpdesk.group_helpdesk_manager"
    )]
    pub original_history: Option<erp_sdk::serde_json::Value>,
    #[field(
        json,
        readonly,
        copy = false,
        groups = "helpdesk.group_helpdesk_manager",
        string = "Original customer work statement"
    )]
    pub original_work_statement: Option<erp_sdk::serde_json::Value>,

    #[field(
        boolean,
        default = false,
        string = "Use named portal contacts",
        groups = "helpdesk.group_helpdesk_manager"
    )]
    pub portal_named_only: bool,
    #[field(
        one2many,
        comodel = "helpdesk.portal.ticket.grant",
        inverse_name = "ticket_id",
        string = "Portal contacts",
        groups = "helpdesk.group_helpdesk_manager",
        copy = false
    )]
    pub portal_contact_ids: Vec<RecId>,

    #[field(char, string = "Subject", required = true, index = true)]
    pub name: Option<Arc<str>>,
    #[field(text, string = "Customer description")]
    pub description: Option<Arc<str>>,
    #[field(
        char,
        string = "Reference",
        required = true,
        readonly = true,
        copy = false,
        index = true
    )]
    pub reference: Option<Arc<str>>,
    #[field(
        many2one,
        comodel = "helpdesk.team",
        string = "Team",
        index = true,
        required = true,
        ondelete = "restrict"
    )]
    pub team_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "res.company",
        string = "Company",
        index = true,
        required = true,
        ondelete = "restrict"
    )]
    pub company_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "res.partner",
        string = "Reporter",
        index = true,
        ondelete = "restrict"
    )]
    pub partner_id: Option<RecId>,
    /// The From address of the email that opened the ticket. It proves nothing; an agent verifies
    /// it and links the reporter.
    #[field(char, string = "Sent from (unverified)", readonly = true, copy = false)]
    pub email_from: Option<Arc<str>>,
    /// Employees who may read and answer the ticket besides its reporter. The chatter's followers
    /// cannot say this: agents follow the tickets they work on.
    #[field(
        many2many,
        comodel = "res.partner",
        relation = "helpdesk_ticket_shared_rel",
        column1 = "ticket_id",
        column2 = "partner_id",
        tracking = true,
        copy = false,
        string = "Shared with"
    )]
    pub shared_partner_ids: Vec<RecId>,
    /// The reporter's latest message has no public answer yet.
    #[field(
        boolean,
        string = "Customer replied",
        default = false,
        readonly = true,
        copy = false
    )]
    pub customer_replied: bool,
    /// Shows the share on the form only where it has an effect.
    #[field(
        boolean,
        related = "team_id.employee_enabled",
        string = "Team accepts employee tickets"
    )]
    pub team_employee_enabled: bool,
    /// Billing organization when the reporter was linked. Moving a contact to another customer
    /// organization must never grant its supervisors access to an existing support case.
    #[field(
        many2one,
        comodel = "res.partner",
        ondelete = "restrict",
        index = true,
        copy = false,
        readonly = true,
        tracking = true,
        string = "Reporting organization"
    )]
    pub organization_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "res.users",
        string = "Assigned agent",
        index = true,
        ondelete = "restrict",
        tracking = true
    )]
    pub user_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "helpdesk.stage",
        string = "Stage",
        index = true,
        required = true,
        ondelete = "restrict",
        tracking = true,
        copy = false
    )]
    pub stage_id: Option<RecId>,
    #[field(
        many2many,
        comodel = "helpdesk.tag",
        relation = "helpdesk_ticket_tag_rel",
        column1 = "ticket_id",
        column2 = "tag_id",
        string = "Routing tags"
    )]
    pub tag_ids: Vec<RecId>,
    #[field(selection, selection = [("new","New"),("open","In progress"),("waiting","Waiting for customer"),("resolved","Resolved")], required = true, default = "new", index = true, readonly = true, copy = false)]
    pub state: Option<Arc<str>>,
    #[field(selection, selection = [("0","Normal"),("1","Medium"),("2","High"),("3","Urgent")], required = true, default = "0", tracking = true)]
    pub priority: Option<Arc<str>>,
    #[field(char, string = "Assignment reason", readonly = true, copy = false)]
    pub assignment_reason: Option<Arc<str>>,
    #[field(datetime, readonly = true, copy = false, string = "Opened at")]
    pub opened_at: Option<DateTime>,
    #[field(
        datetime,
        readonly = true,
        copy = false,
        string = "First response clock started"
    )]
    pub response_started_at: Option<DateTime>,
    #[field(
        datetime,
        readonly = true,
        copy = false,
        string = "First response due",
        index = true
    )]
    pub response_due_at: Option<DateTime>,
    #[field(
        datetime,
        readonly = true,
        copy = false,
        string = "First public agent reply"
    )]
    pub first_response_at: Option<DateTime>,
    #[field(
        datetime,
        readonly = true,
        copy = false,
        string = "Resolution due",
        index = true
    )]
    pub resolution_due_at: Option<DateTime>,
    #[field(datetime, readonly = true, copy = false, string = "Resolved at")]
    pub resolved_at: Option<DateTime>,
    #[field(
        datetime,
        readonly = true,
        copy = false,
        string = "Next customer update",
        index = true
    )]
    pub next_update_at: Option<DateTime>,
    #[field(
        datetime,
        readonly = true,
        copy = false,
        string = "Resolution paused at"
    )]
    pub paused_at: Option<DateTime>,
    #[field(
        datetime,
        readonly = true,
        copy = false,
        string = "Current SLA cycle began"
    )]
    pub cycle_started_at: Option<DateTime>,
    #[field(char, string = "Next action", readonly = true, copy = false)]
    pub next_action: Option<Arc<str>>,
    #[field(
        integer,
        string = "Customer rating",
        default = 0,
        readonly = true,
        copy = false
    )]
    pub rating: i32,
    #[field(
        integer,
        string = "First response time (working minutes)",
        default = 0,
        readonly = true,
        copy = false
    )]
    pub first_response_minutes: i32,
    #[field(
        integer,
        string = "Resolution time (working minutes)",
        default = 0,
        readonly = true,
        copy = false
    )]
    pub resolution_work_minutes: i32,
    #[field(
        datetime,
        readonly = true,
        copy = false,
        string = "SLA warning from",
        index = true
    )]
    pub risk_at: Option<DateTime>,
    #[field(
        many2one,
        comodel = "helpdesk.team",
        ondelete = "restrict",
        readonly = true,
        copy = false
    )]
    pub sla_team_id: Option<RecId>,
    #[field(integer, readonly = true, default = 0, copy = false)]
    pub paused_seconds: i32,
    #[field(
        boolean,
        string = "First response SLA met",
        readonly = true,
        copy = false
    )]
    pub response_met: bool,
    #[field(boolean, string = "Resolution SLA met", readonly = true, copy = false)]
    pub resolution_met: bool,
    #[field(
        one2many,
        comodel = "helpdesk.sla.cycle",
        inverse_name = "ticket_id",
        readonly = true,
        copy = false
    )]
    pub cycle_ids: Vec<RecId>,
}

/// Completed SLA Cycle.
#[model(name = "helpdesk.sla.cycle", description = "Completed SLA Cycle", rec_name = "ticket_id", company_access = parent(edge = "ticket_id"), order = "id desc")]
pub struct Cycle {
    #[field(
        many2one,
        comodel = "helpdesk.ticket",
        string = "Ticket",
        index = true,
        required = true,
        ondelete = "cascade"
    )]
    pub ticket_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "helpdesk.team",
        required = true,
        ondelete = "restrict",
        string = "Service team"
    )]
    pub team_id: Option<RecId>,
    #[field(datetime, readonly = true, copy = false, string = "Started")]
    pub started_at: Option<DateTime>,
    #[field(datetime, readonly = true, copy = false, string = "Resolution due")]
    pub due_at: Option<DateTime>,
    #[field(datetime, readonly = true, copy = false, string = "Resolved")]
    pub ended_at: Option<DateTime>,
    #[field(boolean, string = "Resolution SLA met", default = false)]
    pub met: bool,
    #[field(integer, string = "Working minutes", default = 0)]
    pub working_minutes: i32,
}
