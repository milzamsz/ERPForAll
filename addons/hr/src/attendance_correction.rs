// SPDX-License-Identifier: MIT OR Apache-2.0
//! HR corrections keep both the original punch receipt and an immutable before/after trail.
use crate::attendance::{HrAttendance, company, next_revision, revision, serialize};
use erp_sdk::prelude::*;
use erp_sdk::{Operation, ValueMap};

#[model(name="hr.attendance.change",description="Attendance Correction History",rec_name="reason",
    company_access=parent(edge="attendance_id"),order="id desc",
    indexes=[("_attendance_history","(attendance_id, id DESC)")])]
pub struct HrAttendanceChange {
    #[field(
        many2one,
        comodel = "hr.attendance",
        required,
        ondelete = "restrict",
        string = "Attendance"
    )]
    pub attendance_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "res.users",
        required,
        ondelete = "restrict",
        string = "Changed by"
    )]
    pub actor_id: Option<RecId>,
    #[field(datetime, required, string = "Changed at")]
    pub changed_at: Option<DateTime>,
    #[field(datetime, string = "Previous check-in")]
    pub previous_in: Option<DateTime>,
    #[field(datetime, string = "Previous check-out")]
    pub previous_out: Option<DateTime>,
    #[field(datetime, required, string = "Corrected check-in")]
    pub corrected_in: Option<DateTime>,
    #[field(datetime, string = "Corrected check-out")]
    pub corrected_out: Option<DateTime>,
    #[field(char, size = 500, required, string = "Reason")]
    pub reason: Option<Arc<str>>,
    /// The interval was voided, not corrected.
    #[field(boolean, readonly, default = false, string = "Voided")]
    pub voided: bool,
}

#[model(name="hr.attendance.correction",kind="transient",description="Correct Attendance",
    company_access=parent(edge="employee_id"),transient_max_age_seconds=7200,transient_max_count=1000)]
pub struct HrAttendanceCorrection {
    #[field(many2one, comodel = "hr.employee", required, string = "Employee")]
    pub employee_id: Option<RecId>,
    #[field(many2one, comodel = "hr.attendance", readonly, string = "Attendance")]
    pub attendance_id: Option<RecId>,
    #[field(integer, readonly)]
    pub expected_revision: i32,
    #[field(datetime, required, string = "Check-in")]
    pub check_in: Option<DateTime>,
    #[field(datetime, string = "Check-out")]
    pub check_out: Option<DateTime>,
    #[field(char, size = 500, required, string = "Reason for correction")]
    pub reason: Option<Arc<str>>,
}

async fn officer(env: &Env, tx: &mut Transaction) -> Result<()> {
    if !tx.has_group(env, "hr.group_hr_user").await? {
        return Err(Error::access("Only an HR officer may correct attendance."));
    }
    Ok(())
}

fn stamp(v: Cell) -> Result<Option<DateTime>> {
    match v {
        Cell::DateTime(d) => Ok(Some(d)),
        Cell::Null => Ok(None),
        _ => Err(Error::invariant("Invalid attendance timestamp.")),
    }
}

// Native forms display whole seconds. Preserve the underlying server precision when
// the officer changes only the other endpoint or accepts the displayed time unchanged.
fn preserve_precision(before: &Cell, submitted: Cell) -> Cell {
    if let (Cell::DateTime(previous), Cell::DateTime(value)) = (before, &submitted)
        && value.micros().rem_euclid(1_000_000) == 0
        && value.micros().div_euclid(1_000_000) == previous.micros().div_euclid(1_000_000)
    {
        return before.clone();
    }
    submitted
}

fn explained(reason: &str) -> Result<()> {
    if reason.trim().is_empty() || reason.chars().count() > 500 {
        return Err(Error::validation("Give a reason of 1–500 characters."));
    }
    Ok(())
}

fn validate(start: DateTime, end: Option<DateTime>, now: DateTime, reason: &str) -> Result<()> {
    explained(reason)?;
    if start > now || end.is_some_and(|e| e > now || e <= start) {
        return Err(Error::validation(
            "Use past times, with check-out after check-in.",
        ));
    }
    Ok(())
}

#[methods(HrAttendance, addon = "hr")]
impl HrAttendance {
    #[method]
    #[rpc(effect = read)]
    async fn action_correct(this: &RecordSet<HrAttendance>, tx: &mut Transaction) -> Result<Value> {
        let row = this.ensure_one()?.as_records();
        officer(row.env(), tx).await?;
        row.check_access(tx, Operation::Read).await?;
        let Cell::Id(person) = row.cell(tx, "employee_id").await? else {
            return Err(Error::invariant("Missing employee."));
        };
        let mut ctx = ValueMap::from([
            ("default_employee_id".into(), Value::Int(person)),
            ("default_attendance_id".into(), Value::Int(row.int()?)),
            (
                "default_expected_revision".into(),
                Value::Int(revision(row, tx).await?.into()),
            ),
        ]);
        for field in ["check_in", "check_out"] {
            if let Some(time) = stamp(row.cell(tx, field).await?)? {
                ctx.insert(format!("default_{field}"), Value::str(time.to_string()));
            }
        }
        Ok(Value::Map(Arc::new(ValueMap::from([
            ("type".into(), Value::str("ir.actions.act_window")),
            ("name".into(), Value::str("Correct Attendance")),
            ("res_model".into(), Value::str("hr.attendance.correction")),
            ("target".into(), Value::str("new")),
            (
                "views".into(),
                Value::list([Value::list([Value::Bool(false), Value::str("form")])]),
            ),
            ("context".into(), Value::Map(Arc::new(ctx))),
        ]))))
    }
}

/// What a saved dialog asks for, after the checks that every change shares.
struct Change {
    person: i64,
    company: i64,
    now: DateTime,
    reason: Arc<str>,
}

/// Check the officer and the employee, and hold the employee's clock until the end of the
/// transaction.
async fn begin(wiz: &Records, tx: &mut Transaction) -> Result<Change> {
    let env = wiz.env();
    officer(env, tx).await?;
    wiz.check_access(tx, Operation::Write).await?;
    let Cell::Id(person) = wiz.cell(tx, "employee_id").await? else {
        return Err(Error::validation("Choose an employee."));
    };
    let company = company(env, tx).await?;
    let employee = env.records("hr.employee")?.browse([person])?;
    employee.check_access(tx, Operation::Read).await?;
    if employee.cell(tx, "company_id").await? != Cell::Id(company) {
        return Err(Error::access("Choose an employee of the current company."));
    }
    let now = serialize(tx, person, env.uid()).await?;
    let Cell::Str(reason) = wiz.cell(tx, "reason").await? else {
        return Err(Error::validation("Enter a reason for the correction."));
    };
    explained(&reason)?;
    Ok(Change {
        person,
        company,
        now,
        reason: reason.trim().into(),
    })
}

/// The interval of the dialog and its revision, when nobody changed it since the dialog opened.
async fn reviewed(
    wiz: &Records,
    tx: &mut Transaction,
    change: &Change,
    id: i64,
) -> Result<(Records, i32)> {
    let row = wiz.env().records("hr.attendance")?.browse([id])?;
    row.check_access(tx, Operation::Read).await?;
    if row.cell(tx, "employee_id").await? != Cell::Id(change.person)
        || row.cell(tx, "company_id").await? != Cell::Id(change.company)
    {
        return Err(Error::access(
            "The attendance belongs to another employee or company.",
        ));
    }
    let rev = revision(&row, tx).await?;
    if wiz.cell(tx, "expected_revision").await? != Cell::Int(rev) {
        return Err(Error::conflict(
            "Attendance changed. Reopen the correction and check the latest interval.",
        ));
    }
    Ok((row, rev))
}

fn close() -> Value {
    Value::Map(Arc::new(ValueMap::from([(
        "type".into(),
        Value::str("ir.actions.act_window_close"),
    )])))
}

#[methods(HrAttendanceCorrection, addon = "hr")]
impl HrAttendanceCorrection {
    /// Take an interval that was recorded by mistake out of attendance and payroll. A correction
    /// makes it count again.
    #[method]
    #[rpc(effect = write)]
    async fn action_void(
        this: &RecordSet<HrAttendanceCorrection>,
        tx: &mut Transaction,
    ) -> Result<Value> {
        let wiz = this.ensure_one()?.as_records();
        let change = begin(wiz, tx).await?;
        let Cell::Id(id) = wiz.cell(tx, "attendance_id").await? else {
            return Err(Error::validation(
                "Open the attendance record that you want to void.",
            ));
        };
        let (row, rev) = reviewed(wiz, tx, &change, id).await?;
        if row.cell(tx, "voided").await? == Cell::Bool(true) {
            return Err(Error::validation("This attendance is already voided."));
        }
        let start = row.cell(tx, "check_in").await?;
        let end = row.cell(tx, "check_out").await?;
        // Closed, so that the employee can check in again.
        let closed = match &end {
            Cell::Null => Cell::DateTime(change.now),
            end => end.clone(),
        };
        let sudo = wiz.env().sudo(true);
        row.with_env(sudo.clone())
            .write(
                tx,
                RawVals::new()
                    .set_cell("voided", Cell::Bool(true))
                    .set_cell("check_out", closed.clone())
                    .set_cell("revision", next_revision(rev)?),
            )
            .await?;
        sudo.records("hr.attendance.change")?
            .create(
                tx,
                vec![
                    RawVals::new()
                        .set_cell("attendance_id", Cell::Id(id))
                        .set_cell("actor_id", Cell::Id(wiz.env().uid()))
                        .set_cell("changed_at", Cell::DateTime(change.now))
                        .set_cell("previous_in", start.clone())
                        .set_cell("previous_out", end)
                        .set_cell("corrected_in", start)
                        .set_cell("corrected_out", closed)
                        .set_cell("reason", Cell::Str(change.reason))
                        .set_cell("voided", Cell::Bool(true)),
                ],
            )
            .await?;
        wiz.unlink(tx).await?;
        Ok(close())
    }

    #[method]
    #[rpc(effect = write)]
    async fn action_apply(
        this: &RecordSet<HrAttendanceCorrection>,
        tx: &mut Transaction,
    ) -> Result<Value> {
        let wiz = this.ensure_one()?.as_records();
        let env = wiz.env();
        let change = begin(wiz, tx).await?;
        let start = stamp(wiz.cell(tx, "check_in").await?)?
            .ok_or_else(|| Error::validation("Enter a check-in."))?;
        let end = stamp(wiz.cell(tx, "check_out").await?)?;
        validate(start, end, change.now, &change.reason)?;
        let end_cell = end.map_or(Cell::Null, Cell::DateTime);
        let mut values = RawVals::new()
            .set_cell("check_in", Cell::DateTime(start))
            .set_cell("check_out", end_cell.clone());
        let mut audit = RawVals::new()
            .set_cell("actor_id", Cell::Id(env.uid()))
            .set_cell("changed_at", Cell::DateTime(change.now))
            .set_cell("corrected_in", Cell::DateTime(start))
            .set_cell("corrected_out", end_cell.clone())
            .set_cell("reason", Cell::Str(change.reason.clone()));
        let sudo = env.sudo(true);
        let id = if let Cell::Id(id) = wiz.cell(tx, "attendance_id").await? {
            let (row, rev) = reviewed(wiz, tx, &change, id).await?;
            let voided = row.cell(tx, "voided").await? == Cell::Bool(true);
            let before = row.cell(tx, "check_in").await?;
            let after = row.cell(tx, "check_out").await?;
            let start_cell = preserve_precision(&before, Cell::DateTime(start));
            let end_cell = preserve_precision(&after, end_cell);
            if !voided && before == start_cell && after == end_cell {
                return Err(Error::validation(
                    "Change a time before applying the correction.",
                ));
            }
            audit = audit
                .set_cell("corrected_in", start_cell.clone())
                .set_cell("corrected_out", end_cell.clone())
                .set_cell("previous_in", before)
                .set_cell("previous_out", after);
            values = values
                .set_cell("check_in", start_cell)
                .set_cell("check_out", end_cell)
                .set_cell("voided", Cell::Bool(false))
                .set_cell("revision", next_revision(rev)?);
            row.with_env(sudo.clone()).write(tx, values).await?;
            id
        } else {
            sudo.records("hr.attendance")?
                .create(
                    tx,
                    vec![
                        values
                            .set_cell("employee_id", Cell::Id(change.person))
                            .set_cell("company_id", Cell::Id(change.company)),
                    ],
                )
                .await?
                .int()?
        };
        sudo.records("hr.attendance.change")?
            .create(tx, vec![audit.set_cell("attendance_id", Cell::Id(id))])
            .await?;
        // A successful transient cannot be submitted again to add a second correction.
        wiz.unlink(tx).await?;
        Ok(close())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn editing_the_other_endpoint_preserves_server_microseconds() {
        let prior = Cell::DateTime(DateTime::from_micros(1_234_567));
        assert_eq!(
            preserve_precision(&prior, Cell::DateTime(DateTime::from_micros(1_000_000))),
            prior
        );
        let changed = Cell::DateTime(DateTime::from_micros(2_000_000));
        assert_eq!(preserve_precision(&prior, changed.clone()), changed);
        assert_eq!(preserve_precision(&prior, Cell::Null), Cell::Null);
    }

    #[test]
    fn corrected_interval_must_be_positive_historical_and_explained() {
        let t = DateTime::from_micros;
        assert!(validate(t(5), None, t(10), "Forgot to clock in").is_ok());
        assert!(validate(t(5), Some(t(7)), t(10), "Forgot to clock out").is_ok());
        for (start, end, reason) in [
            (11, None, "future"),
            (5, Some(5), "zero"),
            (5, Some(4), "negative"),
            (5, Some(11), "future"),
            (5, None, "  "),
        ] {
            assert!(validate(t(start), end.map(t), t(10), reason).is_err());
        }
    }
}
