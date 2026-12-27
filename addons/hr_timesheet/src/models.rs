// SPDX-License-Identifier: MIT OR Apache-2.0
use erp_sdk::prelude::*;

#[model(name="hr.timesheet.week", description="Weekly Timesheet",order="week_start desc, employee_id", company_access=direct(field="company_id", branch="exact", empty="deny"),constraints=[("_employee_week","UNIQUE(employee_id,company_id,week_start)","An employee already has a timesheet for this week.")])]
pub struct Week {
    #[field(
        boolean,
        compute = "_approval_visible",
        compute_sudo = false,
        copy = false,
        readonly
    )]
    pub approval_visible: bool,
    /// Searchable on submitted weeks without granting access to HR configuration.
    /// Decisions always resolve the current reviewer from the employee.
    #[field(
        many2one,
        comodel = "res.users",
        readonly,
        copy = false,
        ondelete = "restrict",
        index = true,
        string = "Pending reviewer"
    )]
    pub pending_reviewer_id: Option<RecId>,
    #[field(char, required, string = "Week")]
    pub name: Option<Arc<str>>,
    #[field(date, required, index = true, string = "Week beginning")]
    pub week_start: Option<Date>,
    #[field(many2one, comodel = "hr.employee", required, ondelete = "restrict")]
    pub employee_id: Option<RecId>,
    /// False also without a user. Elevated because a reviewer cannot read the users of others.
    #[field(
        boolean,
        related = "employee_id.user_id.active",
        compute_sudo = true,
        string = "Employee can sign in"
    )]
    pub user_active: bool,
    #[field(many2one, comodel = "res.company", required, ondelete = "restrict")]
    pub company_id: Option<RecId>,
    #[field(selection, selection=[("draft","Open"),("submitted","Awaiting approval"),("approved","Approved")],default="draft",required)]
    pub state: Option<Arc<str>>,
    #[field(text, string = "Return reason")]
    pub reason: Option<Arc<str>>,
    #[field(
        one2many,
        comodel = "hr.timesheet.entry",
        inverse_name = "week_id",
        readonly = true
    )]
    pub entry_ids: Vec<RecId>,
    #[field(
        one2many,
        comodel = "hr.timesheet.review",
        inverse_name = "week_id",
        readonly = true
    )]
    pub review_ids: Vec<RecId>,
}

#[model(name="hr.timesheet.entry",description="Time Entry",order="work_date desc,id desc",company_access=direct(field="company_id",branch="exact",empty="deny"),unique_indexes=[
    ("_running_timer","(employee_id) WHERE started_at IS NOT NULL AND stopped_at IS NULL","Stop the active timer first.")
],constraints=[("_minutes","CHECK ((minutes BETWEEN 1 AND 1500) OR (minutes BETWEEN -1500 AND -1 AND correction_id IS NOT NULL) OR (minutes=0 AND started_at IS NOT NULL AND stopped_at IS NULL))","Time must be positive. Use a linked correction to reduce approved time.")])]
pub struct Entry {
    #[field(char, required, string = "Activity")]
    pub name: Option<Arc<str>>,
    #[field(date, required, index = true, string = "Work date")]
    pub work_date: Option<Date>,
    #[field(
        many2one,
        comodel = "hr.timesheet.week",
        required,
        ondelete = "restrict",
        index = true
    )]
    pub week_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "hr.employee",
        required,
        ondelete = "restrict",
        index = true
    )]
    pub employee_id: Option<RecId>,
    #[field(many2one, comodel = "res.company", required, ondelete = "restrict")]
    pub company_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "project.project",
        ondelete = "restrict",
        index = true
    )]
    pub project_id: Option<RecId>,
    /// Snapshot of the project's allocation when the employee logs the work.
    #[field(json, readonly, string = "Analytic distribution")]
    pub analytic_distribution: Option<erp_sdk::serde_json::Value>,
    #[field(
        many2one,
        comodel = "project.task",
        ondelete = "restrict",
        index = true
    )]
    pub task_id: Option<RecId>,
    #[field(integer, required, string = "Minutes")]
    pub minutes: i32,
    #[field(boolean, default = false, string = "Billable")]
    pub billable: bool,
    #[field(datetime, string = "Timer started")]
    pub started_at: Option<DateTime>,
    #[field(datetime, string = "Timer stopped")]
    pub stopped_at: Option<DateTime>,
    #[field(
        many2one,
        comodel = "hr.timesheet.entry",
        ondelete = "restrict",
        string = "Corrects entry"
    )]
    pub correction_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "res.currency",
        related = "company_id.currency_id",
        readonly = true,
        store = true
    )]
    pub currency_id: Option<RecId>,
    #[field(
        monetary,
        currency_field = "currency_id",
        groups = "hr_timesheet.group_cost",
        string = "Approved hourly cost"
    )]
    pub hourly_cost: Decimal,
    #[field(
        monetary,
        currency_field = "currency_id",
        groups = "hr_timesheet.group_cost",
        string = "Labour cost"
    )]
    pub labour_cost: Decimal,
    #[field(selection,selection=[("draft","Open"),("submitted","Awaiting approval"),("approved","Approved")],related="week_id.state",readonly=true,store=true)]
    pub state: Option<Arc<str>>,
}

#[model(name="hr.timesheet.review",description="Timesheet Review History",order="id desc",company_access=parent(edge="week_id"))]
pub struct Review {
    #[field(char, required, string = "Decision")]
    pub name: Option<Arc<str>>,
    #[field(text, string = "Reason")]
    pub reason: Option<Arc<str>>,
    #[field(
        many2one,
        comodel = "hr.timesheet.week",
        required,
        ondelete = "restrict"
    )]
    pub week_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "res.users",
        required,
        ondelete = "restrict",
        string = "Decided by"
    )]
    pub actor_id: Option<RecId>,
}

#[model(name="hr.timesheet.clock",description="Timesheet mutation lock",company_access=parent(edge="employee_id"), constraints=[("_employee","UNIQUE(employee_id)","This employee already has a clock.")])]
pub struct Clock {
    #[field(many2one, comodel = "hr.employee", required, ondelete = "cascade")]
    pub employee_id: Option<RecId>,
}
