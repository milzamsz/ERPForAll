// SPDX-License-Identifier: MIT OR Apache-2.0
//! Weekly submission boundary and cost snapshots. All writers serialize on the same employee.
use crate::{authority::Owner, models::Week, valuation};
use erp_addon_hr::employee::{ReviewKind, fence_review_contacts, reviewer_for};
use erp_sdk::prelude::*;
use erp_sdk::{
    Context, ErrorKind, Operation, SearchOptions,
    serde_json::{Value as Json, json},
};

pub(crate) fn result(v: Json) -> Value {
    Value::Json(Arc::new(v))
}
pub(crate) fn invalid() -> Error {
    Error::invariant("Unexpected timesheet data.")
}
pub(crate) fn day(s: &str) -> Result<Date> {
    Date::parse_odoo(s)
        .filter(|d| d.to_string() == s && (1900..=2199).contains(&d.ymd().0))
        .ok_or_else(|| Error::validation("Choose a valid work date between 1900 and 2199."))
}
pub(crate) fn monday(d: Date) -> Date {
    Date::from_days(d.days() - (d.days() + 3).rem_euclid(7))
}
pub(crate) async fn company(env: &Env, tx: &mut Transaction) -> Result<i64> {
    if !tx.has_group(env, "base.group_user").await? {
        return Err(Error::access("Timesheets require an internal account."));
    }
    tx.companies(env)
        .await?
        .first()
        .map(|x| x.get())
        .ok_or_else(|| Error::access("Select a company."))
}
pub(crate) fn service(env: &Env, c: i64) -> Result<Env> {
    env.with_context_replaced(Context::new())
        .sudo(true)
        .with_company(c)
}
async fn linked_employee(env: &Env, tx: &mut Transaction, c: i64) -> Result<Records> {
    env.records("hr.employee")?
        .search_with(
            tx,
            &Domain::from_json(&json!([
                ["active", "=", true],
                ["user_id", "=", env.uid()],
                ["company_id", "=", c]
            ]))?,
            &SearchOptions::new().limit(1),
        )
        .await
}
pub(crate) async fn employee(env: &Env, tx: &mut Transaction, c: i64) -> Result<Records> {
    let rows = linked_employee(env, tx, c).await?;
    if rows.is_empty() {
        return Err(Error::user(
            "Ask HR to link your user to an active employee in this company.",
        ));
    }
    Ok(rows)
}
pub(crate) async fn employee_zone(tx: &mut Transaction, e: &Records) -> Result<String> {
    if let Cell::Str(tz) = e.cell(tx, "tz").await?
        && !tz.is_empty()
    {
        return Ok(tz.to_string());
    }
    match e.related(tx, "company_id").await?.cell(tx, "tz").await? {
        Cell::Str(tz) if !tz.is_empty() => Ok(tz.to_string()),
        _ => Err(Error::user("Set the employee or company time zone.")),
    }
}
pub(crate) async fn serialize(tx: &mut Transaction, uid: i64, employee: i64) -> Result<DateTime> {
    tx.flush().await?;
    let rows=tx.query("INSERT INTO hr_timesheet_clock (employee_id,create_uid,write_uid,create_date,write_date)
        VALUES ($1,$2,$2,now() AT TIME ZONE 'UTC',now() AT TIME ZONE 'UTC')
        ON CONFLICT(employee_id) DO UPDATE SET write_uid=excluded.write_uid,write_date=excluded.write_date
        RETURNING (extract(epoch from clock_timestamp())*1000000)::bigint",&[&employee,&uid]).await?;
    Ok(DateTime::from_micros(
        rows.first()
            .ok_or_else(invalid)?
            .try_get(0)
            .map_err(|_| invalid())?,
    ))
}
async fn find_week(
    env: &Env,
    tx: &mut Transaction,
    employee: i64,
    company: i64,
    start: Date,
) -> Result<Records> {
    env.records("hr.timesheet.week")?
        .search_with(
            tx,
            &Domain::from_json(&json!([
                ["employee_id", "=", employee],
                ["company_id", "=", company],
                ["week_start", "=", start.to_string()]
            ]))?,
            &SearchOptions::new().limit(1),
        )
        .await
}
pub(crate) async fn open_week(
    env: &Env,
    tx: &mut Transaction,
    employee: i64,
    company: i64,
    date: Date,
) -> Result<Records> {
    let start = monday(date);
    let week = find_week(env, tx, employee, company, start).await?;
    if !week.is_empty() {
        let Cell::Str(state) = week.cell(tx, "state").await? else {
            return Err(invalid());
        };
        return match state.as_ref() {
            "draft" => Ok(week),
            "submitted" => Err(Error::user(format!(
                "The timesheet week of {start} waits for approval. Ask the reviewer to return it first."
            ))),
            _ => Err(Error::user(format!(
                "The timesheet week of {start} is approved. Ask the reviewer to reopen it first."
            ))),
        };
    }
    env.records("hr.timesheet.week")?
        .create(
            tx,
            vec![
                RawVals::new()
                    .set_cell("name", Cell::Str(start.to_string().into()))
                    .set_cell("employee_id", Cell::Id(employee))
                    .set_cell("company_id", Cell::Id(company))
                    .set_cell("week_start", Cell::Date(start)),
            ],
        )
        .await
}
async fn visible_week(env: &Env, tx: &mut Transaction, id: i64) -> Result<Records> {
    let c = company(env, tx).await?;
    let w = env.records("hr.timesheet.week")?.browse([id])?;
    w.check_access(tx, Operation::Read).await?;
    if w.cell(tx, "company_id").await? != Cell::Id(c) {
        return Err(Error::access("Select the timesheet company."));
    }
    Ok(w)
}
/// Attach only labels the current reviewer may see in Project, including its private projects.
async fn work_labels(
    tx: &mut Transaction,
    env: &Env,
    rows: &mut [Json],
    model: &str,
    field: &str,
) -> Result<()> {
    let ids: std::collections::BTreeSet<_> = rows
        .iter()
        .filter_map(|line| line[field].as_i64())
        .collect();
    if ids.is_empty() {
        return Ok(());
    }
    let source = env
        .records(model)?
        .search(
            tx,
            &Domain::field("id")?.in_(ids.into_iter().collect::<Vec<_>>()),
        )
        .await?;
    let names = source.cells(tx, "name").await?;
    let visible: std::collections::BTreeMap<_, _> = source.ids().into_iter().zip(names).collect();
    for row in rows {
        row[field] = match row[field].as_i64().and_then(|id| visible.get(&id)) {
            Some(Cell::Str(name)) => Json::String(name.to_string()),
            _ => Json::Null,
        };
    }
    Ok(())
}

#[methods(Week, addon = "hr_timesheet")]
impl Week {
    #[compute(depends=["state"],depends_context=["uid","allowed_company_ids"])]
    async fn _approval_visible(
        this: &RecordSet<Week>,
        tx: &mut Transaction,
        out: &mut Assign<'_, Week>,
    ) -> Result<()> {
        let source = this.as_records();
        let visible: Vec<i64> = if this.env().registry().model("approval.workflow").is_some() {
            this.env()
                .records("approval.request.view")?
                .call(
                    tx,
                    "_native_visible",
                    (source.model_name().to_owned(), source.ids()),
                )
                .await?
        } else {
            Vec::new()
        };
        for (i, id) in source.rec_ids().iter().enumerate() {
            out.set(
                i,
                Week::APPROVAL_VISIBLE,
                visible.binary_search(&id.get()).is_ok(),
            )?;
        }
        Ok(())
    }

    #[method]
    #[rpc(effect=read)]
    async fn action_approval_history(
        this: &RecordSet<Week>,
        tx: &mut Transaction,
    ) -> Result<Value> {
        let source = this.as_records();
        if this.env().registry().model("approval.workflow").is_none() {
            return Err(Error::validation(
                "Enable shared reviews before opening approval history.",
            ));
        }
        this.env()
            .records("approval.request.view")?
            .call(
                tx,
                "_native_open",
                (source.model_name().to_owned(), source.int()?),
            )
            .await
    }

    #[method]
    #[rpc(effect=read,model)]
    async fn weekly(
        this: &RecordSet<Week>,
        tx: &mut Transaction,
        date: String,
        week_id: i64,
    ) -> Result<Value> {
        let env = this.env();
        let c = company(env, tx).await?;
        let (e, w, start) = if week_id > 0 {
            let w = visible_week(env, tx, week_id).await?;
            let Cell::Date(start) = w.cell(tx, "week_start").await? else {
                return Err(invalid());
            };
            // The employee may work for another company by now.
            let e = w.related(tx, "employee_id").await?;
            (e.with_env(service(env, c)?), w, start)
        } else {
            // Internal users can open My Timesheet before HR links their account.
            let e = linked_employee(env, tx, c).await?;
            if e.is_empty() {
                return Ok(result(
                    json!({"state":"employee_required","employee_id":null}),
                ));
            }
            let start = monday(if date.is_empty() {
                Date::context_today_at(
                    &employee_zone(tx, &e).await?,
                    tx.now().unwrap_or_else(DateTime::now),
                )?
            } else {
                day(&date)?
            });
            let w = find_week(env, tx, e.int()?, c, start).await?;
            (e, w, start)
        };
        let own = e.cell(tx, "user_id").await? == Cell::Id(env.uid());
        let wid = w.ids().first().copied().unwrap_or(0);
        let state = if wid == 0 {
            "draft".to_owned()
        } else {
            match w.cell(tx, "state").await? {
                Cell::Str(s) => s.to_string(),
                _ => return Err(invalid()),
            }
        };
        let (mut manager, mut gone) = (false, false);
        if !own && wid != 0 {
            let owner = Owner::read(tx, e.int()?, c).await?;
            gone = owner.gone;
            manager = match owner.decided_by(tx, env).await {
                // A reviewer who cannot decide is a matter of the submitted week, not of reading it.
                Err(error) if state != "submitted" && error.kind() == ErrorKind::Validation => {
                    false
                }
                decided => decided?,
            };
        }
        // Read only this authorised employee/week. The hourly cost never enters the employee screen.
        let entries=tx.query("SELECT jsonb_build_object('id',l.id,'date',l.work_date,'name',l.name,
            'project',l.project_id,'task',l.task_id,'minutes',l.minutes,'billable',l.billable,
            'running',l.started_at IS NOT NULL AND l.stopped_at IS NULL,'correction_id',l.correction_id)
            FROM hr_timesheet_entry l WHERE l.week_id=$1 ORDER BY l.work_date,l.id LIMIT 2001",&[&wid]).await?;
        if entries.len() > 2000 {
            return Err(Error::user(
                "This week exceeds the weekly grid limit of 2000 entries. Use the time entry list.",
            ));
        }
        // An assigned reviewer has no access to timers in a different week.
        let active = if own {
            tx.query("SELECT id::bigint FROM hr_timesheet_entry WHERE employee_id=$1 AND started_at IS NOT NULL AND stopped_at IS NULL",&[&e.int()?]).await?
                .first()
                .map(|r| r.try_get::<_, i64>(0))
                .transpose()
                .map_err(|_| invalid())?
        } else {
            None
        };
        let mut entries = entries
            .iter()
            .map(|r| r.try_get::<_, Json>(0).map_err(|_| invalid()))
            .collect::<Result<Vec<_>>>()?;
        if tx.has_group(env, "project.group_project_user").await? {
            work_labels(tx, env, &mut entries, "project.project", "project").await?;
            work_labels(tx, env, &mut entries, "project.task", "task").await?;
        } else {
            for row in &mut entries {
                row["project"] = Json::Null;
                row["task"] = Json::Null;
            }
        }
        let reason = if wid == 0 {
            None
        } else {
            match w.cell(tx, "reason").await? {
                Cell::Str(s) => Some(s.to_string()),
                _ => None,
            }
        };
        Ok(result(
            json!({"week_id":wid,"start":start.to_string(),"end":Date::from_days(start.days()+6).to_string(),
            "date":Date::context_today_at(&employee_zone(tx,&e).await?,tx.now().unwrap_or_else(DateTime::now))?.to_string(),
            "employee_id":e.int()?,"state":state,"owner":own,"manager":manager,"gone":gone,"running":active,"reason":reason,"entries":entries}),
        ))
    }

    #[method]
    #[rpc(effect=read,model)]
    async fn weekly_capacity(
        this: &RecordSet<Week>,
        tx: &mut Transaction,
        date: String,
        week_id: i64,
    ) -> Result<Value> {
        let c = company(this.env(), tx).await?;
        let e = if week_id > 0 {
            visible_week(this.env(), tx, week_id)
                .await?
                .related(tx, "employee_id")
                .await?
        } else {
            employee(this.env(), tx, c).await?
        };
        let start = monday(day(&date)?);
        this.as_records()
            .call(
                tx,
                "_timesheet_capacity",
                (
                    e.int()?,
                    start.to_string(),
                    Date::from_days(start.days() + 6).to_string(),
                ),
            )
            .await
    }
    /// An addon that used the approved time refuses to open the week again.
    #[method]
    async fn _check_reopen(_this: &RecordSet<Week>, _tx: &mut Transaction) -> Result<()> {
        Ok(())
    }
    #[method]
    async fn _timesheet_capacity(
        _this: &RecordSet<Week>,
        _tx: &mut Transaction,
        _employee_id: i64,
        _start: String,
        _end: String,
    ) -> Result<Value> {
        Ok(result(Json::Null))
    }

    #[method]
    #[rpc(effect=write)]
    async fn decide(
        this: &RecordSet<Week>,
        tx: &mut Transaction,
        decision: String,
        reason: String,
    ) -> Result<()> {
        let w = this.as_records();
        let id = w.ensure_one()?.int()?;
        if matches!(decision.as_str(), "approve" | "return")
            && this.env().registry().model("approval.workflow").is_some()
            && this
                .env()
                .records("approval.request.view")?
                .call::<_, bool>(
                    tx,
                    "_native_decide",
                    (
                        w.model_name().to_owned(),
                        id,
                        decision == "approve",
                        reason.clone(),
                    ),
                )
                .await?
        {
            return Ok(());
        }
        decide_week(this.env(), tx, id, &decision, &reason).await
    }

    #[method]
    async fn _approval_apply(
        this: &RecordSet<Week>,
        tx: &mut Transaction,
        step: i64,
        approve: bool,
        reason: String,
    ) -> Result<()> {
        if step != 1 {
            return Err(Error::validation("Invalid weekly timesheet review stage."));
        }
        decide_week(
            this.env(),
            tx,
            this.ensure_one()?.int()?,
            if approve { "approve" } else { "return" },
            &reason,
        )
        .await
    }
}

async fn decide_week(
    env: &Env,
    tx: &mut Transaction,
    id: i64,
    decision: &str,
    reason: &str,
) -> Result<()> {
    tx.savepoint(async |tx| {
        let w = visible_week(env, tx, id).await?;
        let employee = w.related(tx, "employee_id").await?.int()?;
        let c = w.related(tx, "company_id").await?.int()?;
        let owner = Owner::read(tx, employee, c).await?;
        let own = owner.user == Some(env.uid());
        if decision == "submit" && own {
            fence_review_contacts(tx, employee).await?;
        }
        let decides = owner.decided_by(tx, env).await?;
        // Nobody can submit for an employee who left, so the open week is approved in one step.
        let behalf = owner.gone && w.cell(tx, "state").await? == Cell::Str("draft".into());
        let (expected, state, label, unexplained) = match decision {
            "submit" if own => ("draft", "submitted", "Submitted", None),
            "approve" if decides && behalf => (
                "draft",
                "approved",
                "Approved on behalf",
                Some("Explain why you approve this week for the employee."),
            ),
            "approve" if decides => ("submitted", "approved", "Approved", None),
            "return" if decides => (
                "submitted",
                "draft",
                "Returned",
                Some("Explain what needs correcting."),
            ),
            "reopen" if decides => (
                "approved",
                "draft",
                "Reopened",
                Some("Explain why the week is opened again."),
            ),
            _ => {
                return Err(Error::access(
                    "Only the owner can submit. The assigned reviewer decides the week.",
                ));
            }
        };
        if let Some(message) = unexplained
            && reason.trim().is_empty()
        {
            return Err(Error::validation(message));
        }
        let reviewer = if decision == "submit" {
            let assigned = owner.reviewer(tx).await?.filter(|user| *user != env.uid());
            Some(assigned.ok_or_else(|| {
                Error::user(if owner.gone {
                    "Ask an HR administrator of this company to approve your open week."
                } else {
                    "Ask HR to assign a timesheet reviewer or a manager with a user account."
                })
            })?)
        } else {
            None
        };
        if reason.len() > 2000 {
            return Err(Error::validation(
                "Keep the review reason within 2000 bytes.",
            ));
        }
        serialize(tx, env.uid(), employee).await?;
        w.lock_for_update(tx, true).await?;
        if w.cell(tx, "state").await? != Cell::Str(expected.into()) {
            return Err(Error::user(
                "The week has changed. Refresh before reviewing it.",
            ));
        }
        let elevated = service(env, c)?;
        let lines = w
            .with_env(elevated.clone())
            .related(tx, "entry_ids")
            .await?;
        if lines.is_empty() {
            return Err(Error::user("Log time before submitting the week."));
        }
        if lines.cells(tx, "minutes").await?.contains(&Cell::Int(0)) {
            return Err(Error::user("Stop or discard the active timer first."));
        }
        if let Some(user) = reviewer
            && env.registry().model("approval.workflow").is_some()
        {
            let _: bool = env
                .records("approval.request.view")?
                .call(
                    tx,
                    "_native_submit",
                    (
                        w.model_name().to_owned(),
                        id,
                        format!("Weekly timesheet #{id}"),
                        String::new(),
                        user,
                    ),
                )
                .await?;
        }
        if state == "approved" {
            let Cell::Date(start) = w.cell(tx, "week_start").await? else {
                return Err(invalid());
            };
            let end = Date::from_days(start.days() + 6);
            let (rate, rounding) = valuation::present_rate(tx, &elevated, employee, c, end).await?;
            valuation::value(tx, &lines, rate, rounding).await?;
        }
        if decision == "reopen" {
            reopen(tx, &w, &lines).await?;
        }
        w.with_env(elevated.clone())
            .write(
                tx,
                RawVals::new()
                    .set_cell("state", Cell::Str(state.into()))
                    .set_cell("pending_reviewer_id", reviewer.map_or(Cell::Null, Cell::Id))
                    .set_cell("reason", Cell::Str(reason.trim().into())),
            )
            .await?;
        elevated
            .records("hr.timesheet.review")?
            .create(
                tx,
                vec![
                    RawVals::new()
                        .set_cell("week_id", Cell::Id(w.int()?))
                        .set_cell("actor_id", Cell::Id(env.uid()))
                        .set_cell("name", Cell::Str(label.into()))
                        .set_cell("reason", Cell::Str(reason.trim().into())),
                ],
            )
            .await?;
        Ok(())
    })
    .await
}

/// Take the approval of `lines` back: their labour cost goes, and is recorded again with the next
/// approval. Corrections in other weeks build on approved time, so that time stays approved.
async fn reopen(tx: &mut Transaction, week: &Records, lines: &Records) -> Result<()> {
    tx.flush().await?;
    let id = week.int()?;
    let corrected = tx
        .query(
            "SELECT l.name, x.work_date::text FROM hr_timesheet_entry l
             JOIN hr_timesheet_entry x ON x.correction_id=l.id
             WHERE l.week_id=$1 AND x.week_id<>$1 ORDER BY x.id LIMIT 1",
            &[&id],
        )
        .await?;
    if let Some(row) = corrected.first() {
        let name: String = row.try_get(0).map_err(|_| invalid())?;
        let date: String = row.try_get(1).map_err(|_| invalid())?;
        return Err(Error::user(format!(
            "\"{name}\" was corrected on {date}. Keep this week approved and correct its time instead."
        )));
    }
    let relied = tx
        .query(
            "SELECT l.name FROM hr_timesheet_entry l
             WHERE l.week_id=$1 AND l.correction_id IS NOT NULL AND l.minutes>0 AND 0>(
                SELECT SUM(o.minutes) FROM hr_timesheet_entry o
                JOIN hr_timesheet_week w ON w.id=o.week_id
                WHERE (o.id=l.correction_id OR o.correction_id=l.correction_id)
                  AND (o.minutes<0 OR (w.state='approved' AND w.id<>$1)))
             ORDER BY l.id LIMIT 1",
            &[&id],
        )
        .await?;
    if let Some(row) = relied.first() {
        let name: String = row.try_get(0).map_err(|_| invalid())?;
        return Err(Error::user(format!(
            "A later correction takes back time that \"{name}\" added. Keep this week approved and correct its time instead."
        )));
    }
    week.call::<_, ()>(tx, "_check_reopen", ()).await?;
    valuation::clear(tx, lines).await
}

erp_sdk::model_ref!(Employee = "hr.employee");
#[extend(Employee, addon = "hr_timesheet")]
struct TimesheetReviewRoutes {}
#[methods(Employee, addon = "hr_timesheet")]
impl TimesheetReviewRoutes {
    #[method(override)]
    async fn _refresh_document_reviewers(
        this: &RecordSet<Employee>,
        tx: &mut Transaction,
        team_only: bool,
        sup: Super,
    ) -> Result<()> {
        let _: () = sup.call(tx, this.as_records(), (team_only,)).await?;
        let shared = this.env().registry().model("approval.workflow").is_some();
        let rows = tx
            .query(
                "SELECT w.id,w.company_id,e.user_id,e.id,
                    EXISTS(SELECT FROM ir_approval_request r
                           WHERE r.target_model='hr.timesheet.week' AND r.document_id=w.id
                           AND r.state='pending' AND r.document_policy_id IS NULL),
                    e.company_id IS DISTINCT FROM w.company_id, w.week_start::text
             FROM hr_timesheet_week w JOIN hr_employee e ON e.id=w.employee_id
             WHERE w.state='submitted'
               AND ((NOT $2 AND e.id=ANY($1)) OR (e.timesheet_reviewer_id IS NULL AND e.parent_id=ANY($1)))
               AND (NOT $2 OR e.company_id=w.company_id)
             ORDER BY w.id",
                &[&this.as_records().ids(), &team_only],
            )
            .await?;
        for row in rows {
            let id: i64 = row.try_get(0).map_err(|_| invalid())?;
            let company: i64 = row.try_get(1).map_err(|_| invalid())?;
            let owner = row
                .try_get::<_, Option<i64>>(2)
                .map_err(|_| invalid())?
                .unwrap_or_default();
            let employee: i64 = row.try_get(3).map_err(|_| invalid())?;
            let pending: bool = row.try_get(4).map_err(|_| invalid())?;
            if row.try_get(5).map_err(|_| invalid())? {
                let start: String = row.try_get(6).map_err(|_| invalid())?;
                return Err(Error::user(format!(
                    "The timesheet week of {start} waits for approval in the present company. Approve or return it before the employee changes company."
                )));
            }
            let reviewer = reviewer_for(tx, employee, company, ReviewKind::Timesheet).await?;
            let elevated = service(this.env(), company)?;
            let week = elevated.records("hr.timesheet.week")?.browse([id])?;
            week.lock_for_update(tx, true).await?;
            if week.cell(tx, "state").await? != Cell::Str("submitted".into()) {
                continue;
            }
            week.write(
                tx,
                RawVals::new()
                    .set_cell("pending_reviewer_id", reviewer.map_or(Cell::Null, Cell::Id)),
            )
            .await?;
            if !shared || !pending {
                continue;
            }
            elevated
                .records("approval.request.view")?
                .call::<_, ()>(
                    tx,
                    "_native_refresh_manager",
                    (
                        "hr.timesheet.week".to_owned(),
                        id,
                        owner,
                        reviewer.unwrap_or_default(),
                    ),
                )
                .await?;
            tx.invalidate_records(&week, Some(&["approval_visible"]))
                .await?;
        }
        Ok(())
    }
}
