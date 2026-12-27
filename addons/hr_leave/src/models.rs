// SPDX-License-Identifier: MIT OR Apache-2.0
use erp_sdk::prelude::*;

#[model(name = "hr.leave.type", description = "Leave Type", company_access = direct(field = "company_id", branch = "exact", empty = "deny"))]
pub struct LeaveType {
    #[field(char, required)]
    pub name: Option<Arc<str>>,
    #[field(
        many2one,
        comodel = "res.company",
        ondelete = "restrict",
        required,
        index,
        string = "Company"
    )]
    pub company_id: Option<RecId>,
    #[field(boolean, default = true)]
    pub active: bool,
    #[field(boolean, string = "HR handles first approval")]
    pub hr_first: bool,
    #[field(boolean, default = true, string = "Requires allocation")]
    pub needs_balance: bool,
    #[field(boolean, string = "Additional HR approval")]
    pub needs_hr: bool,
    /// Payroll reads the approved hours of these types apart from paid leave.
    #[field(boolean, default = false)]
    pub unpaid: bool,
}

#[model(name = "hr.leave.interval", description = "Weekly Working Interval", company_access = parent(edge = "schedule_id"), rec_name = "schedule_id", constraints=[("_bounds","CHECK(weekday BETWEEN 1 AND 7 AND start_minute >= 0 AND end_minute <= 1440 AND start_minute < end_minute)","Enter a valid working interval and weekday.")])]
pub struct Interval {
    #[field(
        many2one,
        comodel = "hr.work.schedule",
        ondelete = "restrict",
        required,
        index
    )]
    pub schedule_id: Option<RecId>,
    #[field(integer, required, string = "Weekday (Monday = 1)")]
    pub weekday: i32,
    #[field(integer, required, string = "Start minute from midnight")]
    pub start_minute: i32,
    #[field(integer, required, string = "End minute from midnight")]
    pub end_minute: i32,
}

#[model(name = "hr.leave.holiday", description = "Company Holiday", check_company_auto = true, company_access = direct(field = "company_id", branch = "exact", empty = "deny"), unique_indexes=[("_unique_scope_date","(company_id, COALESCE(location_id,0), day)","A holiday already exists on this date for this location.")], constraints=[("_deduct_collective","CHECK(type_id IS NULL OR kind = 'collective')","Only collective leave can deduct a balance.")])]
pub struct Holiday {
    #[field(char, required)]
    pub name: Option<Arc<str>>,
    #[field(
        many2one,
        comodel = "res.company",
        ondelete = "restrict",
        required,
        index,
        string = "Company"
    )]
    pub company_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "hr.work.location",
        ondelete = "restrict",
        check_company = true,
        string = "Location"
    )]
    pub location_id: Option<RecId>,
    #[field(date, required, index)]
    pub day: Option<Date>,
    #[field(selection, selection = [("national","National holiday"),("collective","Collective leave"),("local","Local closure")], required, default = "local")]
    pub kind: Option<Arc<str>>,
    #[field(
        many2one,
        comodel = "hr.leave.type",
        ondelete = "restrict",
        check_company = true,
        string = "Deduct collective leave from"
    )]
    pub type_id: Option<RecId>,
    #[field(char, string = "Source or decree")]
    pub source: Option<Arc<str>>,
}

#[model(name = "hr.leave.import", description = "Holiday Calendar Import", check_company_auto = true, company_access = direct(field = "company_id", branch = "exact", empty = "deny"))]
pub struct Import {
    #[field(char, required, default = "Import holidays")]
    pub name: Option<Arc<str>>,
    #[field(
        many2one,
        comodel = "res.company",
        ondelete = "restrict",
        required,
        index,
        string = "Company"
    )]
    pub company_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "hr.work.location",
        ondelete = "restrict",
        check_company = true
    )]
    pub location_id: Option<RecId>,
    #[field(selection, selection = [("id26","Indonesia 2026"),("id27","Indonesia 2027"),("csv","CSV")], required, default = "id27")]
    pub source: Option<Arc<str>>,
    #[field(selection, selection = [("unset","Choose a policy"),("paid","Close without deduction"),("deduct","Deduct from allocation")], required, default = "unset")]
    pub policy: Option<Arc<str>>,
    #[field(
        many2one,
        comodel = "hr.leave.type",
        ondelete = "restrict",
        check_company = true
    )]
    pub type_id: Option<RecId>,
    #[field(text, string = "CSV (date,kind,name)")]
    pub csv_data: Option<Arc<str>>,
    #[field(text, readonly = true)]
    pub preview: Option<Arc<str>>,
}

#[model(name = "hr.leave.allocation", description = "Leave Allocation", company_access = direct(field = "company_id", branch = "exact", empty = "deny"), check_company_auto=true, constraints=[("_limits","CHECK(minutes > 0 AND carry_minutes >= 0 AND (end_on IS NULL OR (start_on <= end_on AND end_on - start_on <= 3660)) AND (frequency <> 'monthly' OR extract(day from start_on) = 1))","Specify positive minutes and a validity period of up to ten years. Monthly accruals start on the first of the month.")])]
pub struct Allocation {
    #[field(char, required)]
    pub name: Option<Arc<str>>,
    #[field(
        many2one,
        comodel = "res.company",
        ondelete = "restrict",
        required,
        index,
        string = "Company"
    )]
    pub company_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "hr.employee",
        ondelete = "restrict",
        required,
        index,
        check_company = true,
        string = "Employee"
    )]
    pub employee_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "hr.leave.type",
        ondelete = "restrict",
        required,
        index,
        check_company = true,
        string = "Leave type"
    )]
    pub type_id: Option<RecId>,
    #[field(date, required)]
    pub start_on: Option<Date>,
    #[field(date, string = "Valid through")]
    pub end_on: Option<Date>,
    #[field(selection, selection = [("once","One-time allocation"),("monthly","Monthly accrual")], required, default = "once")]
    pub frequency: Option<Arc<str>>,
    #[field(integer, required, string = "Minutes per grant")]
    pub minutes: i32,
    #[field(
        integer,
        default = 0,
        required,
        string = "Annual carry-over limit (monthly accruals)"
    )]
    pub carry_minutes: i32,
}

#[model(name = "hr.leave.request", description = "Leave Request", company_access = direct(field = "company_id", branch = "exact", empty = "deny"), check_company_auto = true, order = "start_on desc,id desc", constraints=[("_range","CHECK(end_on >= start_on AND end_on-start_on <= 365)","Choose a leave period of up to 366 days.")])]
pub struct Request {
    #[field(boolean, compute = "_role_actions", readonly, string = "Can submit")]
    pub may_submit: bool,
    #[field(boolean, compute = "_role_actions", readonly, string = "Can review")]
    pub may_review: bool,
    #[field(boolean, compute = "_role_actions", readonly, string = "Can withdraw")]
    pub may_cancel: bool,
    #[field(boolean, readonly, copy = false, string = "Has approval history")]
    pub has_approval: bool,
    #[field(
        boolean,
        readonly,
        compute = "_approval_visible",
        string = "Can view approval history"
    )]
    pub approval_visible: bool,
    #[field(char, required, default = "Leave request", string = "Description")]
    pub name: Option<Arc<str>>,
    #[field(
        many2one,
        comodel = "res.company",
        ondelete = "restrict",
        required,
        index,
        string = "Company"
    )]
    pub company_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "hr.employee",
        ondelete = "restrict",
        required,
        index,
        check_company = true,
        string = "Employee"
    )]
    pub employee_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "hr.leave.type",
        ondelete = "restrict",
        required,
        index,
        check_company = true,
        string = "Leave type"
    )]
    pub type_id: Option<RecId>,
    #[field(date, required)]
    pub start_on: Option<Date>,
    #[field(date, required)]
    pub end_on: Option<Date>,
    #[field(selection, selection = [("day","Full day"),("am","First half of shift"),("pm","Second half of shift"),("hours","Hourly")], required, default = "day")]
    pub unit: Option<Arc<str>>,
    #[field(integer, string = "Start minute from midnight")]
    pub start_minute: i32,
    #[field(integer, string = "End minute from midnight")]
    pub end_minute: i32,
    #[field(text, string = "Private reason")]
    pub reason: Option<Arc<str>>,
    #[field(binary, string = "Supporting document")]
    pub evidence: Option<Blob>,
    #[field(selection, selection = [("draft","Draft"),("submitted","Waiting for review"),("hr","Waiting for HR"),("approved","Approved"),("declined","Declined"),("cancelled","Cancelled")], required, readonly = true, default = "draft", index)]
    pub state: Option<Arc<str>>,
    #[field(integer, readonly = true, string = "Requested minutes")]
    pub minutes: i32,
    #[field(
        text,
        readonly,
        copy = false,
        groups = ".",
        string = "Private balance preview"
    )]
    pub private_summary: Option<Arc<str>>,
    #[field(
        text,
        readonly,
        compute = "_request_summary",
        string = "Duration and projected balance"
    )]
    pub summary: Option<Arc<str>>,
    #[field(text, readonly = true, string = "Decision history")]
    pub audit: Option<Arc<str>>,
    #[field(
        many2one,
        comodel = "res.users",
        ondelete = "restrict",
        readonly = true,
        string = "First approver"
    )]
    pub first_approver_id: Option<RecId>,
    #[field(boolean, readonly, copy = false, string = "Additional HR approval")]
    pub additional_hr: bool,
    #[field(boolean, readonly, copy = false, string = "First approval by HR")]
    pub hr_first: bool,
}

#[model(name = "hr.leave.slot", description = "Approved Working Interval", company_access = parent(edge = "request_id"), rec_name = "request_id", indexes=[("_day_request","(day,request_id)")],constraints=[("_ordered","CHECK(end_at > start_at)","A leave interval must end after it starts.")])]
pub struct Slot {
    #[field(
        many2one,
        comodel = "hr.leave.request",
        ondelete = "restrict",
        required,
        index
    )]
    pub request_id: Option<RecId>,
    #[field(date, required)]
    pub day: Option<Date>,
    #[field(datetime, required)]
    pub start_at: Option<DateTime>,
    #[field(datetime, required)]
    pub end_at: Option<DateTime>,
}
