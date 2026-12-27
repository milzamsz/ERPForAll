// SPDX-License-Identifier: MIT OR Apache-2.0
use crate::models::Request;
use erp_sdk::prelude::*;
use erp_sdk::{
    Operation,
    serde_json::{Value as Json, json},
};

pub(crate) fn db(e: impl std::fmt::Display) -> Error {
    Error::db(format!("Leave calendar: {e}"))
}

pub(crate) fn parse_date(value: &str) -> Result<Date> {
    Date::parse_odoo(value)
        .filter(|d| d.to_string() == value)
        .ok_or_else(|| Error::validation("Enter a date in YYYY-MM-DD format."))
}
pub(crate) fn range(start: &str, end: &str) -> Result<(Date, Date)> {
    let (first, last) = (parse_date(start)?, parse_date(end)?);
    if !(0..=365).contains(&(last.days() - first.days())) {
        return Err(Error::validation("Choose between one and 366 days."));
    }
    Ok((first, last))
}
pub(crate) async fn company(tx: &mut Transaction, env: &Env) -> Result<i64> {
    if !tx.has_group(env, "base.group_user").await? {
        return Err(Error::access("Sign in as an employee."));
    }
    tx.companies(env)
        .await?
        .first()
        .map(|id| id.get())
        .ok_or_else(|| Error::access("Select a company."))
}
/// The company's own date.
pub(crate) async fn today(tx: &mut Transaction, env: &Env, company: i64) -> Result<Date> {
    let Cell::Str(tz) = env
        .records("res.company")?
        .browse([company])?
        .cell(tx, "tz")
        .await?
    else {
        return Err(Error::validation("Set the time zone of the company."));
    };
    Date::context_today_at(&tz, tx.now().unwrap_or_else(DateTime::now))
}
pub(crate) struct Actor {
    pub company: i64,
    pub owns: bool,
    pub manages: bool,
    pub hr: bool,
}
pub(crate) async fn actor(tx: &mut Transaction, env: &Env, employee: i64) -> Result<Actor> {
    let company = company(tx, env).await?;
    env.records("hr.employee")?
        .browse([employee])?
        .check_access(tx, Operation::Read)
        .await?;
    let rows = tx
        .query(
            "SELECT e.user_id::bigint, m.user_id::bigint
           FROM hr_employee e
           LEFT JOIN hr_employee m ON e.parent_id=m.id AND m.company_id=e.company_id
          WHERE e.company_id=$1 AND e.id=$2",
            &[&company, &employee],
        )
        .await?;
    let r = rows
        .first()
        .ok_or_else(|| Error::access("Select an employee in the current company."))?;
    let owns = r.try_get::<_, Option<i64>>(0).map_err(db)? == Some(env.uid());
    let manager = r.try_get::<_, Option<i64>>(1).map_err(db)?;
    let manages = manager == Some(env.uid());
    let hr = tx.has_group(env, "hr.group_hr_user").await?;
    Ok(Actor {
        company,
        owns,
        manages,
        hr,
    })
}
pub(crate) async fn fence(tx: &mut Transaction, employee: i64) -> Result<()> {
    // Force concurrent balance and interval approvals for one employee onto a fresh snapshot.
    tx.execute(
        "UPDATE hr_employee SET write_date=write_date WHERE id=$1",
        &[&employee],
    )
    .await?;
    Ok(())
}
pub(crate) struct Day {
    pub date: Date,
    pub holiday: Option<String>,
    pub holiday_id: Option<i64>,
    pub debit: Option<i64>,
    pub work: Vec<(i64, i64)>,
    pub from: i64,
    pub to: i64,
}
pub(crate) fn minutes(slots: &[(i64, i64)]) -> i64 {
    slots.iter().map(|(a, b)| b - a).sum()
}
/// Only approved time that still overlaps the current roster reduces capacity.
fn overlap_minutes(work: &[(i64, i64)], approved: &[(i64, i64)]) -> i64 {
    work.iter()
        .flat_map(|&(start, end)| {
            approved
                .iter()
                .map(move |&(a, b)| (end.min(b) - start.max(a)).max(0))
        })
        .sum()
}

pub(crate) fn portion(
    work: &[(i64, i64)],
    unit: &str,
    from: i64,
    to: i64,
) -> Result<Vec<(i64, i64)>> {
    let total = minutes(work);
    let (mut skip, mut remaining) = match unit {
        "day" => (0, total),
        "am" => (0, total / 2),
        "pm" => (total / 2, total - total / 2),
        "hours" if to > from => {
            return Ok(work
                .iter()
                .map(|&(a, b)| (a.max(from), b.min(to)))
                .filter(|(a, b)| b > a)
                .collect());
        }
        _ => return Err(Error::validation("Choose a valid leave unit and interval.")),
    };
    let mut result = Vec::new();
    for &(a, b) in work {
        let offset = skip.min(b - a);
        skip -= offset;
        let len = (b - a - offset).min(remaining);
        remaining -= len;
        if len > 0 {
            result.push((a + offset, a + offset + len));
        }
    }
    Ok(result)
}

#[expect(
    clippy::too_many_arguments,
    reason = "A bounded employee calendar query and an optional local time window"
)]
pub(crate) async fn days(
    tx: &mut Transaction,
    employee: i64,
    company: i64,
    start: Date,
    end: Date,
    from: i32,
    to: i32,
    debits_only: bool,
) -> Result<Vec<Day>> {
    tx.flush().await?;
    let rows = tx
        .query(
            include_str!("workdays.sql"),
            &[&employee, &company, &start, &end, &from, &to, &debits_only],
        )
        .await?;
    let mut result = Vec::with_capacity(rows.len());
    for row in rows {
        if !row.try_get::<_, bool>(1).map_err(db)? {
            return Err(Error::validation(
                "Ask HR to configure weekly working intervals or assign a shift before calculating leave.",
            ));
        }
        let raw: Json = row.try_get(4).map_err(db)?;
        let slots: Vec<(i64, i64)> = erp_sdk::serde_json::from_value(raw).map_err(db)?;
        let mut work: Vec<(i64, i64)> = Vec::new();
        for (a, b) in slots {
            if b <= a {
                continue;
            }
            if let Some(last) = work.last_mut()
                && a <= last.1
            {
                last.1 = last.1.max(b);
            } else {
                work.push((a, b));
            }
        }
        result.push(Day {
            date: row.try_get(0).map_err(db)?,
            holiday: row.try_get(2).map_err(db)?,
            holiday_id: row.try_get(7).map_err(db)?,
            debit: row.try_get(3).map_err(db)?,
            work,
            from: row.try_get(5).map_err(db)?,
            to: row.try_get(6).map_err(db)?,
        });
    }
    Ok(result)
}
#[methods(Request, addon = "hr_leave")]
impl Request {
    #[method]
    #[rpc(effect=read,model)]
    async fn capacity(
        this: &RecordSet<Request>,
        tx: &mut Transaction,
        employee_id: i64,
        start: String,
        end: String,
    ) -> Result<Value> {
        let who = actor(tx, this.env(), employee_id).await?;
        // Review assignment grants access to the pending request, never the full schedule.
        if !(who.owns || who.manages || who.hr) {
            return Err(Error::access(
                "Only this employee, their manager or HR can view their leave capacity.",
            ));
        }
        let (start, end) = range(&start, &end)?;
        let days = days(tx, employee_id, who.company, start, end, 0, 1440, false).await?;
        let rows = tx
            .query(
                "SELECT s.day, floor(extract(epoch FROM s.start_at)/60)::bigint,
                    floor(extract(epoch FROM s.end_at)/60)::bigint
               FROM hr_leave_slot s JOIN hr_leave_request r ON r.id=s.request_id
              WHERE r.employee_id=$1 AND r.company_id=$2 AND r.state='approved'
                AND s.day BETWEEN $3 AND $4",
                &[&employee_id, &who.company, &start, &end],
            )
            .await?;
        let mut booked = std::collections::BTreeMap::new();
        for row in rows {
            let date: Date = row.try_get(0).map_err(db)?;
            let interval: (i64, i64) = (row.try_get(1).map_err(db)?, row.try_get(2).map_err(db)?);
            booked.entry(date).or_insert_with(Vec::new).push(interval);
        }
        let result: Vec<_> = days
            .into_iter()
            .map(|day| {
                let scheduled = minutes(&day.work);
                let holiday = if day.holiday.is_some() { scheduled } else { 0 };
                let leave = if day.holiday.is_some() {
                    0
                } else {
                    booked
                        .get(&day.date)
                        .map_or(0, |slots| overlap_minutes(&day.work, slots))
                };
                json!({
                    "date": day.date.to_string(),
                    "scheduled_minutes": scheduled,
                    "holiday_minutes": holiday,
                    "leave_minutes": leave,
                    "available_minutes": scheduled-leave-holiday,
                })
            })
            .collect();
        Ok(Value::Json(Arc::new(json!(result))))
    }

    #[method]
    #[rpc(effect=read,model)]
    async fn calendar_blocks(
        this: &RecordSet<Request>,
        tx: &mut Transaction,
        start: String,
        end: String,
    ) -> Result<Value> {
        let company = company(tx, this.env()).await?;
        let (start, end) = range(&start, &end)?;
        let rows = tx
            .query(
                include_str!("calendar_blocks.sql"),
                &[&company, &start, &end],
            )
            .await?;
        if rows.len() > 10000 {
            return Err(Error::validation("Choose a shorter calendar period."));
        }
        let items: Vec<Json> = rows
            .into_iter()
            .map(|r| r.try_get(0).map_err(db))
            .collect::<Result<_>>()?;
        Ok(Value::Json(Arc::new(json!(items))))
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "test fixtures")]
mod tests {
    use super::*;
    #[test]
    fn changed_roster_releases_time_outside_the_approved_interval() {
        assert_eq!(overlap_minutes(&[(780, 1020)], &[(480, 720)]), 0);
        assert_eq!(
            overlap_minutes(&[(480, 720), (780, 1020)], &[(690, 810)]),
            60
        );
    }

    #[test]
    fn afternoon_uses_the_second_half_of_paid_minutes_across_a_break() {
        assert_eq!(
            portion(&[(480, 720), (780, 1020)], "pm", 0, 0).unwrap(),
            vec![(780, 1020)]
        );
        assert_eq!(
            portion(&[(480, 720), (780, 1020)], "hours", 690, 810).unwrap(),
            vec![(690, 720), (780, 810)]
        );
    }
}
