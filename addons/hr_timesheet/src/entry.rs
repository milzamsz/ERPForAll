// SPDX-License-Identifier: MIT OR Apache-2.0
#![allow(
    clippy::too_many_arguments,
    reason = "named JSON-2 work entry fields and their generated method bindings"
)]
use crate::{
    authority::{Admitted, admit},
    models::Entry,
    week::{company, day, employee, employee_zone, invalid, open_week, serialize, service},
};
use erp_sdk::Operation;
use erp_sdk::prelude::*;

fn activity(name: &str) -> Result<&str> {
    let text = name.trim();
    if text.is_empty() || text.len() > 500 {
        return Err(Error::validation("Describe the activity in 1–500 bytes."));
    }
    Ok(text)
}
fn duration(minutes: i64) -> Result<i32> {
    if !(1..=1500).contains(&minutes) {
        return Err(Error::validation("Enter between 1 and 1500 minutes."));
    }
    Ok(minutes as i32)
}

/// An entry of an open week, with the rights to change it.
async fn draft(tx: &mut Transaction, env: &Env, id: i64) -> Result<Admitted> {
    let mut admitted = admit(
        tx,
        env,
        id,
        "draft",
        "Only the employee can change an entry in an open week.",
    )
    .await?;
    admitted.entry = admitted.entry.with_env(service(env, admitted.company)?);
    Ok(admitted)
}

#[methods(Entry, addon = "hr_timesheet")]
impl Entry {
    /// Each extension accepts only an address it owns and returns admitted, server-derived links.
    #[method]
    async fn _timesheet_source(
        this: &RecordSet<Entry>,
        tx: &mut Transaction,
        model: String,
        id: i64,
    ) -> Result<RawVals> {
        let c = company(this.env(), tx).await?;
        if model == "internal" && id == 0 {
            return Ok(RawVals::new());
        }
        let field = match model.as_str() {
            "project.project" => "project_id",
            "project.task" => "task_id",
            _ => {
                return Err(Error::validation(
                    "Choose a project, task or supported time source.",
                ));
            }
        };
        let row = this.env().records(&model)?.browse([id])?;
        row.check_access(tx, Operation::Read).await?;
        if let Cell::Id(owner) = row.cell(tx, "company_id").await?
            && owner != c
        {
            return Err(Error::access("Choose a time source in this company."));
        }
        let mut vals = RawVals::new().set_cell(field, Cell::Id(id));
        if field == "task_id" {
            // Somebody assigned to a task of an invitation-only project works on it without
            // reading the project.
            let p = row.related(tx, "project_id").await?;
            if !p.is_empty() {
                vals.insert("project_id".into(), Cell::Id(p.int()?));
            }
        }
        Ok(vals)
    }
    #[method]
    async fn _timesheet_copy_source(
        this: &RecordSet<Entry>,
        tx: &mut Transaction,
    ) -> Result<RawVals> {
        let e = this.ensure_one()?.as_records();
        Ok(RawVals::new()
            .set_cell("task_id", e.cell(tx, "task_id").await?)
            .set_cell("project_id", e.cell(tx, "project_id").await?)
            .set_cell(
                "analytic_distribution",
                e.cell(tx, "analytic_distribution").await?,
            )
            .set_cell("billable", e.cell(tx, "billable").await?))
    }

    /// A zero duration starts a timer on the employee's local date. Manual entries carry a positive duration.
    #[method]
    #[rpc(effect=write,model)]
    async fn log_work(
        this: &RecordSet<Entry>,
        tx: &mut Transaction,
        date: String,
        source: String,
        source_id: i64,
        description: String,
        minutes: i64,
        billable: bool,
    ) -> Result<i64> {
        tx.savepoint(async |tx| {
            let env = this.env();
            let c = company(env, tx).await?;
            let e = employee(env, tx, c).await?;
            let name = activity(&description)?;
            let now = serialize(tx, env.uid(), e.int()?).await?;
            let today = Date::context_today_at(&employee_zone(tx, &e).await?, now)?;
            let date = day(&date)?;
            if date > today || (minutes == 0 && date != today) {
                return Err(Error::validation(
                    "Start a timer today or log completed work on a past date.",
                ));
            }
            let mut vals: RawVals = this
                .as_records()
                .call(tx, "_timesheet_source", (source, source_id))
                .await?;
            if billable && !matches!(vals.get("project_id"), Some(Cell::Id(_))) {
                return Err(Error::validation("Billable work requires a project."));
            }
            if let Some(Cell::Id(id)) = vals.get("project_id") {
                // The source above admitted the caller to the work.
                let distribution = env
                    .sudo(true)
                    .records("project.project")?
                    .browse([*id])?
                    .cell(tx, "analytic_distribution")
                    .await?;
                if let Cell::Json(raw) = &distribution {
                    let shares = erp_addon_analytic::dimensions::parse_distribution(
                        Some(raw.as_ref()),
                        None,
                    )?;
                    erp_addon_analytic::dimensions::validate_distribution(
                        tx,
                        env,
                        c,
                        date,
                        &shares,
                        erp_addon_analytic::dimensions::Usage::Assignment,
                    )
                    .await?;
                    vals.insert("analytic_distribution".into(), distribution);
                }
            }
            let elevated = service(env, c)?;
            let w = open_week(&elevated, tx, e.int()?, c, date).await?;
            vals = vals
                .set_cell("week_id", Cell::Id(w.int()?))
                .set_cell("employee_id", Cell::Id(e.int()?))
                .set_cell("company_id", Cell::Id(c))
                .set_cell("name", Cell::Str(name.into()))
                .set_cell("work_date", Cell::Date(date))
                .set_cell("billable", Cell::Bool(billable));
            if minutes == 0 {
                vals = vals
                    .set_cell("started_at", Cell::DateTime(now))
                    .set_cell("minutes", Cell::Int(0));
            } else {
                vals = vals.set_cell("minutes", Cell::Int(duration(minutes)?));
            }
            elevated
                .records("hr.timesheet.entry")?
                .create(tx, vec![vals])
                .await?
                .int()
        })
        .await
    }
    #[method]
    #[rpc(effect=write)]
    async fn stop_timer(this: &RecordSet<Entry>, tx: &mut Transaction) -> Result<()> {
        tx.savepoint(async |tx| {
        let Admitted { entry, employee: employee_id, company: c, own, now } =
            draft(tx, this.env(), this.ensure_one()?.int()?).await?;
        if !own {
            return Err(Error::user(
                "Only the employee knows when the work ended. Discard the timer.",
            ));
        }
        let Cell::DateTime(start) = entry.cell(tx, "started_at").await? else {
            return Err(Error::user("This entry was recorded manually."));
        };
        if entry.cell(tx, "stopped_at").await? != Cell::Null {
            return Ok(());
        }
        let person = entry.related(tx, "employee_id").await?;
        let tz = employee_zone(tx, &person).await?;
        if now.micros().saturating_sub(start.micros()) > 7 * 86_400_000_000i64 {
            return Err(Error::user(
                "This timer has run for over seven days. Discard it and enter the actual time.",
            ));
        }
        // Split at local midnights (including DST). Round the cumulative elapsed time once so the parts sum to the timer.
        let parts=tx.query("WITH span AS (SELECT to_timestamp($1::bigint/1000000.0) AS a,to_timestamp($2::bigint/1000000.0) AS b),
            days AS (SELECT a,b,generate_series((a AT TIME ZONE $3)::date::timestamp,(b AT TIME ZONE $3)::date::timestamp,'1 day') AS d FROM span),
            times AS (SELECT d, greatest(a,d AT TIME ZONE $3) AS first,least(b,(d+interval '1 day') AT TIME ZONE $3) AS last,a FROM days)
            SELECT d::date::text, (ceil(extract(epoch FROM last-a)/60)-ceil(extract(epoch FROM first-a)/60))::int FROM times ORDER BY d",
            &[&start.micros(),&now.micros(),&tz]).await?;
        let mut saved = false;
        for row in parts {
            let date = day(&row.try_get::<_, String>(0).map_err(|_| invalid())?)?;
            let minutes: i32 = row.try_get(1).map_err(|_| invalid())?;
            if minutes <= 0 {
                continue;
            }
            if !saved {
                entry
                    .write(
                        tx,
                        RawVals::new()
                            .set_cell("minutes", Cell::Int(minutes))
                            .set_cell("stopped_at", Cell::DateTime(now)),
                    )
                    .await?;
                saved = true;
            } else {
                let w = open_week(entry.env(), tx, employee_id, c, date).await?;
                let source: RawVals = entry.call(tx, "_timesheet_copy_source", ()).await?;
                let vals = source
                    .set_cell("week_id", Cell::Id(w.int()?))
                    .set_cell("employee_id", Cell::Id(employee_id))
                    .set_cell("company_id", Cell::Id(c))
                    .set_cell("work_date", Cell::Date(date))
                    .set_cell("name", entry.cell(tx, "name").await?)
                    .set_cell("minutes", Cell::Int(minutes));
                entry
                    .env()
                    .records("hr.timesheet.entry")?
                    .create(tx, vec![vals])
                    .await?;
            }
        }
        if !saved {
            return Err(Error::user(
                "Wait for the timer to advance before stopping it.",
            ));
        }
        Ok(())
        }).await
    }

    #[method]
    #[rpc(effect=write)]
    async fn discard_entry(this: &RecordSet<Entry>, tx: &mut Transaction) -> Result<()> {
        let Admitted { entry, own, .. } = draft(tx, this.env(), this.ensure_one()?.int()?).await?;
        if !own
            && entry.cell(tx, "minutes").await? != Cell::Int(0)
            && entry.cell(tx, "correction_id").await? == Cell::Null
        {
            return Err(Error::user(
                "Approve the recorded time of an employee who left, then correct it.",
            ));
        }
        entry.unlink(tx).await
    }
    #[method]
    #[rpc(effect=write)]
    async fn edit_entry(
        this: &RecordSet<Entry>,
        tx: &mut Transaction,
        description: String,
        minutes: i64,
    ) -> Result<()> {
        let Admitted { entry, own, .. } = draft(tx, this.env(), this.ensure_one()?.int()?).await?;
        if !own {
            return Err(Error::user(
                "Approve the recorded time of an employee who left, then correct it.",
            ));
        }
        if (entry.cell(tx, "started_at").await? != Cell::Null
            && entry.cell(tx, "stopped_at").await? == Cell::Null)
            || entry.cell(tx, "correction_id").await? != Cell::Null
        {
            return Err(Error::user(
                "Stop this timer or replace the linked correction.",
            ));
        }
        entry
            .write(
                tx,
                RawVals::new()
                    .set_cell("name", Cell::Str(activity(&description)?.into()))
                    .set_cell("minutes", Cell::Int(duration(minutes)?)),
            )
            .await
    }

    /// Corrections are additional signed entries. Original hours, valuation and invoice history stay auditable.
    #[method]
    #[rpc(effect=write)]
    async fn correct_entry(
        this: &RecordSet<Entry>,
        tx: &mut Transaction,
        date: String,
        minutes: i64,
        reason: String,
    ) -> Result<i64> {
        tx.savepoint(async |tx| {
        let env = this.env();
        let refusal = "Choose one of your original approved entries to correct.";
        let Admitted { entry: row, employee, company: c, now, .. } =
            admit(tx, env, this.ensure_one()?.int()?, "approved", refusal).await?;
        if row.cell(tx, "correction_id").await? != Cell::Null {
            return Err(Error::access(refusal));
        }
        let el = service(env, c)?;
        let person = el.records("hr.employee")?.browse([employee])?;
        if minutes == 0 || !(-1500..=1500).contains(&minutes) {
            return Err(Error::validation(
                "Enter the change in minutes, positive or negative.",
            ));
        }
        let work_date = day(&date)?;
        let Cell::Date(original_date) = row.cell(tx, "work_date").await? else { return Err(invalid()); };
        if work_date < original_date || work_date > Date::context_today_at(&employee_zone(tx, &person).await?, now)? {
            return Err(Error::validation("Choose a correction date from the original work date through today."));
        }
        // Reserve pending deductions, and only count additions after a manager approves them.
        let total: i64 = tx.query(
            "SELECT SUM(l.minutes)::bigint FROM hr_timesheet_entry l JOIN hr_timesheet_week w ON w.id=l.week_id
             WHERE (l.id=$1 OR l.correction_id=$1) AND (l.minutes<0 OR w.state='approved')",
            &[&row.int()?]).await?[0].try_get(0).map_err(|_| invalid())?;
        if total + minutes < 0 {
            return Err(Error::validation(
                "The correction would reduce the original time below zero.",
            ));
        }
        let w = open_week(&el, tx, employee, c, work_date).await?;
        let source: RawVals = row
            .with_env(el.clone())
            .call(tx, "_timesheet_copy_source", ())
            .await?;
        el.records("hr.timesheet.entry")?
            .create(
                tx,
                vec![
                    source
                        .set_cell("correction_id", Cell::Id(row.int()?))
                        .set_cell("name", Cell::Str(activity(&reason)?.into()))
                        .set_cell("minutes", Cell::Int(minutes as i32))
                        .set_cell("week_id", Cell::Id(w.int()?))
                        .set_cell("employee_id", Cell::Id(employee))
                        .set_cell("company_id", Cell::Id(c))
                        .set_cell("work_date", Cell::Date(work_date)),
                ],
            )
            .await?
            .int()
        }).await
    }
}
