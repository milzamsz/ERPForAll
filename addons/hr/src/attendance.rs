// SPDX-License-Identifier: MIT OR Apache-2.0
//! Authenticated employee punches with immutable acknowledgements and employee-local serialization.
use erp_sdk::prelude::*;
use erp_sdk::{
    Load, PrincipalKind, ValueMap,
    client_actions::ClientActionDecl,
    serde_json::{Map, Value as Json, json},
};

fn client_actions() -> Result<Vec<ClientActionDecl>> {
    Ok(vec![ClientActionDecl::new(
        "hr.attendance_self",
        "My Attendance",
        |env, tx, params| {
            Box::pin(async move {
                if !params.is_empty() {
                    return Err(Error::validation(
                        "My Attendance takes no action parameters.",
                    ));
                }
                let principal = env.principal();
                if principal.kind() != PrincipalKind::User
                    || principal.actor().is_some()
                    || principal.scope().is_some()
                    || !tx.has_group(env, "base.group_user").await?
                {
                    return Err(Error::access("My Attendance requires an internal user."));
                }
                Ok(Map::new())
            })
        },
    )?])
}
erp_sdk::client_action_declarations!(client_actions);

#[model(
    name = "hr.attendance",
    description = "Attendance",
    rec_name = "employee_id",
    order = "check_in desc, id desc",
    company_access = direct(field = "company_id", branch = "exact", empty = "deny"),
    constraints = [(
        "_positive",
        "CHECK (check_out IS NULL OR check_out > check_in)",
        "Check-out must be after check-in."
    )],
    exclusions = [exclude(
        name = "_overlap",
        equal = ["employee_id"],
        period = ("check_in", "check_out"),
        bounds = "[)",
        message = "This employee already has attendance during this period. If that record is voided, correct it instead."
    )],
    indexes = [
        ("_company_history", "(company_id, check_in DESC, id DESC)"),
        ("_employee_history", "(employee_id, check_in DESC, id DESC)")
    ],
    unique_indexes = [(
        "_one_open",
        "(employee_id) WHERE check_out IS NULL",
        "This employee is already checked in."
    )]
)]
pub struct HrAttendance {
    #[field(
        many2one,
        comodel = "hr.employee",
        required,
        ondelete = "restrict",
        string = "Employee"
    )]
    pub employee_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "res.company",
        required,
        ondelete = "restrict",
        string = "Company"
    )]
    pub company_id: Option<RecId>,
    #[field(datetime, required, string = "Check-in")]
    pub check_in: Option<DateTime>,
    #[field(datetime, string = "Check-out")]
    pub check_out: Option<DateTime>,
    #[field(integer, required, default = 1)]
    pub revision: i32,
    /// Recorded by mistake: the interval stays with its receipts and history and counts nowhere.
    /// It is always closed, so an open interval is never a voided one.
    #[field(boolean, readonly, default = false, string = "Voided")]
    pub voided: bool,
}

// Separate from the editable interval: reopening a shift must never supersede an
// acknowledged check-out. Only the typed punch command can issue these receipts.
#[model(name="hr.attendance.punch",description="Attendance Punch Receipt",rec_name="direction",
    company_access=parent(edge="attendance_id"),
    constraints=[("_user_key","unique(actor_id,request_key)","This request already has a receipt.")])]
pub struct HrAttendancePunch {
    #[field(many2one, comodel = "hr.attendance", required, ondelete = "restrict")]
    pub attendance_id: Option<RecId>,
    #[field(many2one, comodel = "hr.employee", required, ondelete = "restrict")]
    pub employee_id: Option<RecId>,
    #[field(many2one, comodel = "res.users", required, ondelete = "restrict")]
    pub actor_id: Option<RecId>,
    #[field(selection,selection=[("in","Check-in"),("out","Check-out")],required)]
    pub direction: Option<Arc<str>>,
    #[field(uuid, required)]
    pub request_key: Option<Uuid>,
    #[field(datetime, required)]
    pub occurred_at: Option<DateTime>,
}

// A bounded single row per employee. Updating only this small row forces a retry of a
// competing repeatable-read snapshot. Read-only status and completed retries take no lock.
#[model(name="hr.attendance.clock",description="Attendance Serialization",rec_name="employee_id",
    company_access=parent(edge="employee_id"),
    constraints=[("_employee","unique(employee_id)","An employee has one clock.")])]
pub struct HrAttendanceClock {
    #[field(many2one, comodel = "hr.employee", required, ondelete = "cascade")]
    pub employee_id: Option<RecId>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Punch {
    In,
    Out,
}

impl Punch {
    fn parse(s: &str) -> Result<Self> {
        match s {
            "in" => Ok(Self::In),
            "out" => Ok(Self::Out),
            _ => Err(Error::validation("Choose check-in or check-out.")),
        }
    }
    fn name(self) -> &'static str {
        match self {
            Self::In => "in",
            Self::Out => "out",
        }
    }
    fn validate(self, open: bool) -> Result<()> {
        match (self, open) {
            (Self::In, true) => Err(Error::validation("Already checked in. Refresh attendance.")),
            (Self::Out, false) => Err(Error::validation(
                "There is no open attendance to check out. Refresh attendance.",
            )),
            _ => Ok(()),
        }
    }
}

pub(super) fn result(value: Json) -> Value {
    Value::Json(Arc::new(value))
}

pub(super) async fn company(env: &Env, tx: &mut Transaction) -> Result<i64> {
    tx.companies(env)
        .await?
        .first()
        .map(|id| id.get())
        .ok_or_else(|| Error::access("Select a company to access attendance."))
}

async fn attendance_link(env: &Env, tx: &mut Transaction) -> Result<(Records, i64)> {
    if !tx.has_group(env, "base.group_user").await? {
        return Err(Error::access("Attendance requires an internal user."));
    }
    let company = company(env, tx).await?;
    Ok((linked_employee(env, tx, company).await?, company))
}

async fn employee(env: &Env, tx: &mut Transaction) -> Result<(Records, i64)> {
    let (rec, company) = attendance_link(env, tx).await?;
    if rec.is_empty() {
        return Err(Error::validation(
            "Ask HR to link an active employee to your user in this company.",
        ));
    }
    Ok((rec, company))
}

// An unlinked account may still use the directory and, for HR, the workforce overview.
pub(super) async fn linked_employee(
    env: &Env,
    tx: &mut Transaction,
    company: i64,
) -> Result<Records> {
    let domain = Domain::from_json(&json!([
        ["company_id", "=", company],
        ["user_id", "=", env.uid()],
        ["active", "=", true]
    ]))?;
    env.records("hr.employee")?
        .search_with(tx, &domain, &SearchOptions::new().limit(1))
        .await
}

pub(super) async fn serialize(tx: &mut Transaction, employee: i64, uid: i64) -> Result<DateTime> {
    tx.flush().await?;
    let row=tx.query("INSERT INTO hr_attendance_clock (employee_id,create_uid,write_uid,create_date,write_date)
        VALUES ($1,$2,$2,now() AT TIME ZONE 'UTC',now() AT TIME ZONE 'UTC')
        ON CONFLICT (employee_id) DO UPDATE SET write_uid=excluded.write_uid,write_date=excluded.write_date
        RETURNING (extract(epoch from clock_timestamp())*1000000)::bigint",&[&employee,&uid]).await?;
    let stamp = row
        .first()
        .ok_or_else(|| Error::invariant("Missing attendance clock."))?
        .try_get(0)
        .map_err(|_| Error::invariant("Invalid attendance clock timestamp."))?;
    Ok(DateTime::from_micros(stamp))
}

async fn open(model: &Records, tx: &mut Transaction, person: i64) -> Result<Records> {
    let domain = Domain::from_json(&json!([
        ["employee_id", "=", person],
        ["check_out", "=", false]
    ]))?;
    model
        .search_with(tx, &domain, &SearchOptions::new().order("id").limit(1))
        .await
}

pub(super) async fn revision(row: &Records, tx: &mut Transaction) -> Result<i32> {
    match row.cell(tx, "revision").await? {
        Cell::Int(n) => Ok(n),
        _ => Err(Error::invariant("Missing attendance revision.")),
    }
}

pub(super) fn next_revision(n: i32) -> Result<Cell> {
    n.checked_add(1)
        .map(Cell::Int)
        .ok_or_else(|| Error::invariant("Attendance revision exhausted."))
}

fn receipt(id: i64, action: Punch, at: DateTime) -> Value {
    result(
        json!({"attendance_id":id,"direction":action.name(),"at":at.to_string(),"at_us":at.micros()}),
    )
}

// Uses the unique actor/key index. Fetch only the immutable receipt, never a scan of an employee's shifts.
async fn replay(
    tx: &mut Transaction,
    actor: i64,
    person: i64,
    key: Uuid,
    punch: Punch,
) -> Result<Option<Value>> {
    let rows=tx.query("SELECT employee_id, direction, attendance_id, (extract(epoch from occurred_at)*1000000)::bigint
        FROM hr_attendance_punch WHERE actor_id=$1 AND request_key=($2::text)::uuid",&[&actor,&key.to_string()]).await?;
    let Some(row) = rows.first() else {
        return Ok(None);
    };
    let bad = |_| Error::invariant("Invalid attendance receipt.");
    let employee: i64 = row.try_get(0).map_err(bad)?;
    let kind: String = row.try_get(1).map_err(bad)?;
    validate_receipt(person, punch, employee, &kind)?;
    let id: i64 = row.try_get(2).map_err(bad)?;
    let micros: i64 = row.try_get(3).map_err(bad)?;
    Ok(Some(receipt(id, punch, DateTime::from_micros(micros))))
}

fn validate_receipt(person: i64, wanted: Punch, employee: i64, direction: &str) -> Result<()> {
    if person != employee || wanted.name() != direction {
        return Err(Error::conflict(
            "This attendance request was used for another employee or action.",
        ));
    }
    Ok(())
}

pub(super) async fn checked_in_at(
    env: &Env,
    tx: &mut Transaction,
    person: i64,
) -> Result<Option<String>> {
    let shift = open(&env.records("hr.attendance")?, tx, person).await?;
    if shift.is_empty() {
        return Ok(None);
    }
    match shift.cell(tx, "check_in").await? {
        Cell::DateTime(at) => Ok(Some(at.to_string())),
        _ => Err(Error::invariant("Incomplete open attendance.")),
    }
}

#[methods(HrAttendance, addon = "hr")]
impl HrAttendance {
    #[method]
    #[rpc(effect = read, model)]
    async fn my_status(this: &RecordSet<HrAttendance>, tx: &mut Transaction) -> Result<Value> {
        let env = this.env();
        let (person, _) = attendance_link(env, tx).await?;
        // The menu is available to internal users before HR links an employee.
        if person.is_empty() {
            return Ok(result(json!({"employee_id":null,"checked_in":null})));
        }
        let employee_id = person.int()?;
        let checked_in = checked_in_at(env, tx, employee_id).await?;
        Ok(result(
            json!({"employee_id":employee_id,"checked_in":checked_in}),
        ))
    }

    #[method]
    #[rpc(effect = write, model)]
    async fn punch(
        this: &RecordSet<HrAttendance>,
        tx: &mut Transaction,
        direction: String,
        request_key: String,
    ) -> Result<Value> {
        let wanted = Punch::parse(&direction)?;
        let key = Uuid::parse(&request_key)?;
        let env = this.env();
        let (employee, company) = employee(env, tx).await?;
        let person = employee.int()?;
        // No employee or timestamp is accepted from the caller. The private receipt fields
        // and protected interval may be accessed only after the active user/company match.
        let elevated = env.sudo(true);
        let model = elevated.records("hr.attendance")?;
        if let Some(value) = replay(tx, env.uid(), person, key, wanted).await? {
            return Ok(value);
        }
        let now = serialize(tx, person, env.uid()).await?;
        if let Some(value) = replay(tx, env.uid(), person, key, wanted).await? {
            return Ok(value);
        }
        let shift = open(&model, tx, person).await?;
        wanted.validate(!shift.is_empty())?;
        let vals = RawVals::new();
        let id = match wanted {
            Punch::In => model
                .create(
                    tx,
                    vec![
                        vals.set_cell("employee_id", Cell::Id(person))
                            .set_cell("company_id", Cell::Id(company))
                            .set_cell("check_in", Cell::DateTime(now)),
                    ],
                )
                .await?
                .int()?,
            Punch::Out => {
                let rev = revision(&shift, tx).await?;
                shift
                    .write(
                        tx,
                        vals.set_cell("check_out", Cell::DateTime(now))
                            .set_cell("revision", next_revision(rev)?),
                    )
                    .await?;
                shift.int()?
            }
        };
        elevated
            .records("hr.attendance.punch")?
            .create(
                tx,
                vec![
                    RawVals::new()
                        .set_cell("attendance_id", Cell::Id(id))
                        .set_cell("employee_id", Cell::Id(person))
                        .set_cell("actor_id", Cell::Id(env.uid()))
                        .set_cell("direction", Cell::Str(wanted.name().into()))
                        .set_cell("request_key", Cell::Uuid(key))
                        .set_cell("occurred_at", Cell::DateTime(now)),
                ],
            )
            .await?;
        Ok(receipt(id, wanted, now))
    }

    #[method]
    #[rpc(effect = read, model)]
    async fn my_history(
        this: &RecordSet<HrAttendance>,
        tx: &mut Transaction,
        after: String,
        limit: i64,
    ) -> Result<Value> {
        const ORDER: &str = "check_in desc, id desc";
        if !(1..=100).contains(&limit) || after.len() > 512 {
            return Err(Error::validation(
                "Attendance history accepts 1–100 rows and a valid cursor.",
            ));
        }
        let cursor = if after.is_empty() {
            None
        } else {
            let raw = erp_sdk::serde_json::from_str(&after)
                .map_err(|_| Error::validation("Invalid attendance history cursor."))?;
            Some(Cursor::from_json(&raw)?)
        };
        let (employee, company) = employee(this.env(), tx).await?;
        let domain = Domain::from_json(&json!([
            ["company_id", "=", company],
            ["employee_id", "=", employee.int()?],
            ["voided", "!=", true]
        ]))?;
        let page = this
            .as_records()
            .search_after(
                tx,
                &domain,
                &SearchOptions::new().order(ORDER).limit(limit as u64),
                cursor.as_ref(),
            )
            .await?;
        let rows = page
            .records
            .read_rows(tx, &["id", "check_in", "check_out"], Load::Raw)
            .await?;
        let next = page
            .next
            .map(|cursor| cursor.to_json())
            .transpose()?
            .map(|v| v.to_string())
            .unwrap_or_default();
        Ok(Value::Map(Arc::new(ValueMap::from([
            ("rows".into(), Value::list(rows.iter().map(Value::Row))),
            ("next".into(), Value::str(next)),
        ]))))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn staggered_peak_then_delayed_retries_across_fifty_thousand_employees() -> Result<()> {
        // Deterministic interleaving of two branches of the same workflow at shift
        // change. Exercises real transition/replay decisions; no DB timing is inferred.
        use std::collections::HashMap;
        let mut open = vec![false; 50_000];
        let mut issued = HashMap::new();
        for (round, punch) in [Punch::In, Punch::Out, Punch::In].into_iter().enumerate() {
            for n in 0..open.len() {
                let person = (n * 31_337) % 50_000;
                let current = &mut open[person];
                assert!(punch.validate(*current).is_ok());
                *current = punch == Punch::In;
                assert!(punch.validate(*current).is_err());
                let key = (person, round);
                assert!(issued.insert(key, (person as i64, punch.name())).is_none());
            }
        }
        for ((person, _), (stored, direction)) in issued {
            let wanted = Punch::parse(direction)?;
            assert!(validate_receipt(person as i64, wanted, stored, direction).is_ok());
            assert!(validate_receipt(person as i64 + 1, wanted, stored, direction).is_err());
            let opposite = if wanted == Punch::In {
                Punch::Out
            } else {
                Punch::In
            };
            assert!(validate_receipt(person as i64, opposite, stored, direction).is_err());
        }
        Ok(())
    }
}
