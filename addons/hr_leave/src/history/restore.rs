// SPDX-License-Identifier: MIT OR Apache-2.0
use crate::schedule::{fence, parse_date};
use erp_sdk::{Operation, prelude::*, serde::Deserialize, serde_json};
use std::collections::BTreeSet;

struct Scope {
    company_id: i64,
    employee_id: i64,
    type_id: i64,
}

struct Original {
    scope: Scope,
    source: String,
    source_key: String,
    evidence: String,
    start_on: String,
    end_on: String,
    source_state: String,
    state: String,
    minutes: i32,
    decisions: Vec<OriginalDecision>,
}
struct OriginalDecision {
    source_key: String,
    from_state: String,
    to_state: String,
    decided_at: String,
    source_actor: String,
    actor_id: Option<i64>,
}

struct Reconciliation {
    scope: Scope,
    source: String,
    source_key: String,
    evidence: String,
    as_of: String,
    remaining_minutes: i32,
    grants: Vec<OriginalGrant>,
    requests: Vec<Consumption>,
}

struct OriginalGrant {
    source_key: String,
    name: String,
    evidence: String,
    start_on: String,
    end_on: Option<String>,
    minutes: i32,
    allocation_id: Option<i64>,
}
struct Consumption {
    request_id: i64,
    days: Vec<Daily>,
}
struct Daily {
    day: String,
    minutes: i32,
    evidence: String,
}

fn require(fields: &[&str]) -> Result<()> {
    if fields.iter().any(|s| s.trim().is_empty()) {
        return Err(Error::validation(
            "Enter the original identity and supporting evidence.",
        ));
    }
    Ok(())
}
fn txt(s: &str) -> Cell {
    Cell::Str(s.into())
}

pub(super) async fn scope(tx: &mut Transaction, env: &Env, c: i64, e: i64, k: i64) -> Result<()> {
    env.records("res.company")?
        .browse([c])?
        .check_access(tx, Operation::Read)
        .await?;
    if !env.su() && !tx.companies(env).await?.iter().any(|id| id.get() == c) {
        return Err(Error::access(
            "The historical employer is outside your selected companies.",
        ));
    }
    for (model, id) in [("hr.employee", e), ("hr.leave.type", k)] {
        let row = env.records(model)?.browse([id])?;
        row.check_access(tx, Operation::Read).await?;
        if row.cell(tx, "company_id").await? != Cell::Id(c) {
            return Err(Error::validation(
                "The employee and leave type must belong to the original employer.",
            ));
        }
    }
    Ok(())
}
async fn previous(
    tx: &mut Transaction,
    env: &Env,
    model: &str,
    company: i64,
    source: &str,
    key: &str,
    payload: &str,
) -> Result<Option<i64>> {
    let rows = env
        .records(model)?
        .search(
            tx,
            &Domain::and([
                Domain::condition("company_id", Operator::Eq, company)?,
                Domain::condition("source", Operator::Eq, source)?,
                Domain::condition("source_key", Operator::Eq, key)?,
            ]),
        )
        .await?;
    if rows.is_empty() {
        return Ok(None);
    }
    if rows.cell(tx, "payload").await? != txt(payload) {
        return Err(Error::validation(
            "This original identity already has different recorded evidence.",
        ));
    }
    Ok(Some(rows.int()?))
}
fn base(s: &Scope, source: &str, key: &str, evidence: &str, payload: &str) -> Result<RawVals> {
    require(&[source, key, evidence])?;
    Ok(RawVals::new()
        .set_cell("company_id", Cell::Id(s.company_id))
        .set_cell("employee_id", Cell::Id(s.employee_id))
        .set_cell("type_id", Cell::Id(s.type_id))
        .set_cell("source", txt(source))
        .set_cell("source_key", txt(key))
        .set_cell("evidence", txt(evidence))
        .set_cell("payload", txt(payload)))
}
struct Fields(serde_json::Map<String, serde_json::Value>);

impl Fields {
    fn open(value: serde_json::Value) -> Result<Self> {
        match value {
            serde_json::Value::Object(map) => Ok(Self(map)),
            _ => Err(Error::validation("Expected an original leave object.")),
        }
    }
    fn take<T: for<'de> Deserialize<'de>>(&mut self, key: &str) -> Result<T> {
        serde_json::from_value(self.0.remove(key).unwrap_or(serde_json::Value::Null))
            .map_err(|_| Error::validation(format!("Invalid original leave field {key}.")))
    }
    fn object<T: Receipt>(&mut self, key: &str) -> Result<T> {
        T::parse(self.take(key)?)
    }
    fn list<T: Receipt>(&mut self, key: &str) -> Result<Vec<T>> {
        self.take::<Vec<serde_json::Value>>(key)?
            .into_iter()
            .map(T::parse)
            .collect()
    }
}

trait Receipt: Sized {
    fn read(fields: &mut Fields) -> Result<Self>;
    fn parse(value: serde_json::Value) -> Result<Self> {
        let mut fields = Fields::open(value)?;
        let result = Self::read(&mut fields)?;
        if let Some(k) = fields.0.keys().next() {
            return Err(Error::validation(format!(
                "Unknown historical leave field {k}."
            )));
        }
        Ok(result)
    }
}

impl Receipt for Scope {
    fn read(f: &mut Fields) -> Result<Self> {
        Ok(Self {
            company_id: f.take("company_id")?,
            employee_id: f.take("employee_id")?,
            type_id: f.take("type_id")?,
        })
    }
}
impl Receipt for OriginalDecision {
    fn read(f: &mut Fields) -> Result<Self> {
        Ok(Self {
            source_key: f.take("source_key")?,
            from_state: f.take("from_state")?,
            to_state: f.take("to_state")?,
            decided_at: f.take("decided_at")?,
            source_actor: f.take("source_actor")?,
            actor_id: f.take("actor_id")?,
        })
    }
}
impl Receipt for OriginalGrant {
    fn read(f: &mut Fields) -> Result<Self> {
        Ok(Self {
            source_key: f.take("source_key")?,
            name: f.take("name")?,
            evidence: f.take("evidence")?,
            start_on: f.take("start_on")?,
            end_on: f.take("end_on")?,
            minutes: f.take("minutes")?,
            allocation_id: f.take("allocation_id")?,
        })
    }
}
impl Receipt for Daily {
    fn read(f: &mut Fields) -> Result<Self> {
        Ok(Self {
            day: f.take("day")?,
            minutes: f.take("minutes")?,
            evidence: f.take("evidence")?,
        })
    }
}
impl Receipt for Consumption {
    fn read(f: &mut Fields) -> Result<Self> {
        Ok(Self {
            request_id: f.take("request_id")?,
            days: f.list("days")?,
        })
    }
}
impl Receipt for Original {
    fn read(f: &mut Fields) -> Result<Self> {
        Ok(Self {
            scope: f.object("scope")?,
            source: f.take("source")?,
            source_key: f.take("source_key")?,
            evidence: f.take("evidence")?,
            start_on: f.take("start_on")?,
            end_on: f.take("end_on")?,
            source_state: f.take("source_state")?,
            state: f.take("state")?,
            minutes: f.take("minutes")?,
            decisions: f.list("decisions")?,
        })
    }
}
impl Receipt for Reconciliation {
    fn read(f: &mut Fields) -> Result<Self> {
        Ok(Self {
            scope: f.object("scope")?,
            source: f.take("source")?,
            source_key: f.take("source_key")?,
            evidence: f.take("evidence")?,
            as_of: f.take("as_of")?,
            remaining_minutes: f.take("remaining_minutes")?,
            grants: f.list("grants")?,
            requests: f.list("requests")?,
        })
    }
}
fn decode<T: Receipt>(input: &str) -> Result<(T, String)> {
    let value: serde_json::Value = serde_json::from_str(input)
        .map_err(|_| Error::validation("Invalid original leave JSON."))?;
    let canonical = value.to_string();
    Ok((T::parse(value)?, canonical))
}
pub(super) async fn request(tx: &mut Transaction, env: &Env, input: String) -> Result<i64> {
    let (r, payload) = decode::<Original>(&input)?;
    let s = &r.scope;
    scope(tx, env, s.company_id, s.employee_id, s.type_id).await?;
    let model = "hr.leave.history.request";
    if let Some(saved) = previous(
        tx,
        env,
        model,
        s.company_id,
        &r.source,
        &r.source_key,
        &payload,
    )
    .await?
    {
        return Ok(saved);
    }
    let first = parse_date(&r.start_on)?;
    let last = parse_date(&r.end_on)?;
    require(&[&r.source_state])?;
    if last < first || r.minutes < 0 {
        return Err(Error::validation(
            "Invalid historical leave period or duration.",
        ));
    }
    let elevated = env.without_default_overrides().sudo(true);
    let vals = base(s, &r.source, &r.source_key, &r.evidence, &payload)?
        .set_cell("start_on", Cell::Date(first))
        .set_cell("end_on", Cell::Date(last))
        .set_cell("state", txt(&r.state))
        .set_cell("source_state", txt(&r.source_state))
        .set_cell("minutes", Cell::Int(r.minutes));
    let stored = elevated
        .records(model)?
        .create(tx, vec![vals])
        .await?
        .int()?;
    let mut decisions = Vec::with_capacity(r.decisions.len());
    let mut keys = BTreeSet::new();
    for step in r.decisions {
        require(&[
            &step.source_key,
            &step.from_state,
            &step.to_state,
            &step.source_actor,
        ])?;
        if !keys.insert(step.source_key.clone()) {
            return Err(Error::validation("Duplicate original leave decision."));
        }
        let at = DateTime::parse_odoo(&step.decided_at)
            .ok_or_else(|| Error::validation("Enter the original decision timestamp in UTC."))?;
        if let Some(actor) = step.actor_id {
            env.records("res.users")?
                .browse([actor])?
                .check_access(tx, Operation::Read)
                .await?;
        }
        decisions.push(
            RawVals::new()
                .set_cell("request_id", Cell::Id(stored))
                .set_cell("source_key", txt(&step.source_key))
                .set_cell("from_state", txt(&step.from_state))
                .set_cell("to_state", txt(&step.to_state))
                .set_cell("source_actor", txt(&step.source_actor))
                .set_cell("actor_id", step.actor_id.map_or(Cell::Null, Cell::Id))
                .set_cell("decided_at", Cell::DateTime(at)),
        );
    }
    if !decisions.is_empty() {
        elevated
            .records("hr.leave.history.decision")?
            .create(tx, decisions)
            .await?;
    }
    Ok(stored)
}

async fn grant(
    tx: &mut Transaction,
    env: &Env,
    elevated: &Env,
    s: &Scope,
    origin: &str,
    activation: i64,
    g: OriginalGrant,
) -> Result<()> {
    require(&[&g.name, &g.source_key, &g.evidence])?;
    let first = parse_date(&g.start_on)?;
    let last = g.end_on.as_deref().map(parse_date).transpose()?;
    if g.minutes <= 0 || last.is_some_and(|d| d < first) {
        return Err(Error::validation(
            "Enter the actual positive grant and its original validity.",
        ));
    }
    let vals = RawVals::new()
        .set_cell("name", txt(&g.name))
        .set_cell("company_id", Cell::Id(s.company_id))
        .set_cell("employee_id", Cell::Id(s.employee_id))
        .set_cell("type_id", Cell::Id(s.type_id))
        .set_cell("start_on", Cell::Date(first))
        .set_cell("end_on", last.map_or(Cell::Null, Cell::Date))
        .set_cell("frequency", txt("once"))
        .set_cell("minutes", Cell::Int(g.minutes))
        .set_cell("carry_minutes", Cell::Int(0));
    let allocation = if let Some(id) = g.allocation_id {
        let old = env.records("hr.leave.allocation")?.browse([id])?;
        old.check_access(tx, Operation::Read).await?;
        for (key, value) in vals.iter() {
            if old.cell(tx, key).await? != *value {
                return Err(Error::validation(
                    "The selected existing allocation differs from the original grant.",
                ));
            }
        }
        id
    } else {
        elevated
            .records("hr.leave.allocation")?
            .create(tx, vec![vals])
            .await?
            .int()?
    };
    elevated
        .records("hr.leave.history.grant")?
        .create(
            tx,
            vec![
                RawVals::new()
                    .set_cell("company_id", Cell::Id(s.company_id))
                    .set_cell("activation_id", Cell::Id(activation))
                    .set_cell("source", txt(origin))
                    .set_cell("source_key", txt(&g.source_key))
                    .set_cell("evidence", txt(&g.evidence))
                    .set_cell("allocation_id", Cell::Id(allocation)),
            ],
        )
        .await?;
    Ok(())
}

async fn consumption(
    tx: &mut Transaction,
    env: &Env,
    elevated: &Env,
    s: &Scope,
    activation: i64,
    at: Date,
    input: Consumption,
) -> Result<()> {
    let model = "hr.leave.history.request";
    let row = env.records(model)?.browse([input.request_id])?;
    row.check_access(tx, Operation::Read).await?;
    if row.cell(tx, "company_id").await? != Cell::Id(s.company_id)
        || row.cell(tx, "employee_id").await? != Cell::Id(s.employee_id)
        || row.cell(tx, "type_id").await? != Cell::Id(s.type_id)
        || row.cell(tx, "state").await? != txt("approved")
        || row.cell(tx, "activation_id").await? != Cell::Null
    {
        return Err(Error::validation(
            "Choose an original approved request for this employee, employer and leave type that has not already been charged.",
        ));
    }
    let (Cell::Date(start), Cell::Date(end), Cell::Int(original)) = (
        row.cell(tx, "start_on").await?,
        row.cell(tx, "end_on").await?,
        row.cell(tx, "minutes").await?,
    ) else {
        return Err(Error::invariant(
            "Historical leave duration is unavailable.",
        ));
    };
    let mut total = 0i64;
    let mut days = BTreeSet::new();
    let mut values = Vec::new();
    for item in input.days {
        let day = parse_date(&item.day)?;
        if day > at {
            return Err(Error::validation(format!(
                "The leave on {day} is after the reconciliation date {at}. Charge only the days up to {at} and enter the later days as a live leave request, so that they block other leave and reach the calendar and payroll.",
            )));
        }
        require(&[&item.evidence])?;
        if !days.insert(day) || day < start || day > end || item.minutes <= 0 || item.minutes > 1440
        {
            return Err(Error::validation(
                "Provide one positive, evidenced minute total per original leave day.",
            ));
        }
        total += i64::from(item.minutes);
        values.push(
            RawVals::new()
                .set_cell("request_id", Cell::Id(input.request_id))
                .set_cell("day", Cell::Date(day))
                .set_cell("minutes", Cell::Int(item.minutes))
                .set_cell("evidence", txt(&item.evidence)),
        );
    }
    let original = i64::from(original);
    if total != original && !(end > at && (1..original).contains(&total)) {
        return Err(Error::validation(format!(
            "Daily original debits must add up to the archived approved duration. Only leave that continues after {at} is charged in part; enter its later days as a live leave request.",
        )));
    }
    if !values.is_empty() {
        elevated
            .records("hr.leave.history.debit")?
            .create(tx, values)
            .await?;
    }
    elevated
        .records(model)?
        .browse([input.request_id])?
        .write(
            tx,
            RawVals::new().set_cell("activation_id", Cell::Id(activation)),
        )
        .await?;
    Ok(())
}

pub(super) async fn activate(tx: &mut Transaction, env: &Env, input: String) -> Result<i64> {
    let (data, payload) = decode::<Reconciliation>(&input)?;
    let s = &data.scope;
    scope(tx, env, s.company_id, s.employee_id, s.type_id).await?;
    let model = "hr.leave.history.activation";
    if let Some(saved) = previous(
        tx,
        env,
        model,
        s.company_id,
        &data.source,
        &data.source_key,
        &payload,
    )
    .await?
    {
        return Ok(saved);
    }
    fence(tx, s.employee_id).await?;
    if env
        .records("hr.leave.type")?
        .browse([s.type_id])?
        .cell(tx, "needs_balance")
        .await?
        != Cell::Bool(true)
    {
        return Err(Error::validation(
            "This leave type does not consume an entitlement.",
        ));
    }
    let at = parse_date(&data.as_of)?;
    let elevated = env.without_default_overrides().sudo(true);
    let vals = base(s, &data.source, &data.source_key, &data.evidence, &payload)?
        .set_cell("as_of", Cell::Date(at))
        .set_cell("remaining_minutes", Cell::Int(data.remaining_minutes));
    let id = elevated
        .records(model)?
        .create(tx, vec![vals])
        .await?
        .int()?;
    for g in data.grants {
        grant(tx, env, &elevated, s, &data.source, id, g).await?;
    }
    for request in data.requests {
        consumption(tx, env, &elevated, s, id, at, request).await?;
    }
    // The balance projection uses SQL and must see the receipt links written above.
    tx.flush_model(elevated.records("hr.leave.history.request")?.model_id())
        .await?;
    let remaining =
        crate::entitlement::projected(tx, s.employee_id, s.company_id, s.type_id, at, &[]).await?;
    if remaining != i64::from(data.remaining_minutes) {
        return Err(Error::validation(format!(
            "The native balance is {remaining} minutes on {at}, but the source reconciliation states {}.",
            data.remaining_minutes
        )));
    }
    // The balance stays readable while leave is uncovered. An original debit still needs its grant.
    let mut short =
        crate::entitlement::shortages(tx, s.employee_id, s.company_id, s.type_id, at).await?;
    short.retain(|day, _| *day <= at);
    crate::entitlement::refuse_shortage(&Default::default(), &short)?;
    Ok(id)
}
