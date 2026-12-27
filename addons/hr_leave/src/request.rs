// SPDX-License-Identifier: MIT OR Apache-2.0
use crate::{
    entitlement::projected,
    models::Request,
    schedule::{Actor, actor, company, days, db, fence, minutes, portion, today},
};
use erp_addon_hr::employee::{ReviewKind, reviewer_for};
use erp_sdk::prelude::*;
use erp_sdk::{Context, Operation, ValueMap, client_actions::ClientActionDecl, serde_json::json};
use std::collections::BTreeMap;

fn actions() -> Result<Vec<ClientActionDecl>> {
    Ok(vec![ClientActionDecl::new(
        "hr_leave.my_leave",
        "My Leave",
        |_, _, params| {
            Box::pin(async move {
                if !params.is_empty() {
                    return Err(Error::validation("My Leave takes no parameters."));
                }
                Ok(Default::default())
            })
        },
    )?])
}
erp_sdk::client_action_declarations!(actions);

async fn employee(tx: &mut Transaction, env: &Env, company: i64) -> Result<Option<i64>> {
    let rows = env
        .records("hr.employee")?
        .search_with(
            tx,
            &Domain::from_json(&json!([
                ["company_id", "=", company],
                ["user_id", "=", env.uid()],
                ["active", "=", true]
            ]))?,
            &SearchOptions::new().limit(1),
        )
        .await?;
    Ok(rows.ids().first().copied())
}
pub(crate) async fn text(tx: &mut Transaction, rec: &Records, field: &str) -> Result<String> {
    match rec.cell(tx, field).await? {
        Cell::Str(s) => Ok(s.to_string()),
        Cell::Null => Ok(String::new()),
        _ => Err(Error::invariant(format!("Invalid text in {field}."))),
    }
}
pub(crate) async fn id(tx: &mut Transaction, rec: &Records, field: &str) -> Result<i64> {
    rec.related(tx, field).await?.ensure_one()?.int()
}
async fn date(tx: &mut Transaction, rec: &Records, field: &str) -> Result<Date> {
    match rec.cell(tx, field).await? {
        Cell::Date(d) => Ok(d),
        _ => Err(Error::validation(format!("Choose {field}."))),
    }
}
async fn integer(tx: &mut Transaction, rec: &Records, field: &str) -> Result<i32> {
    match rec.cell(tx, field).await? {
        Cell::Int(n) => Ok(n),
        Cell::Null => Ok(0),
        _ => Err(Error::validation(format!("Enter {field}."))),
    }
}
const OVERLAP: &str = "This employee already has approved leave during the requested working time.";

/// Collective leave ahead of the allocation makes a balance negative.
fn duration(minutes: i64) -> String {
    let sign = if minutes < 0 { "-" } else { "" };
    let minutes = minutes.abs();
    format!("{sign}{} h {:02} min", minutes / 60, minutes % 60)
}
struct Preview {
    minutes: i32,
    summary: String,
    slots: Vec<(Date, i64, i64)>,
}
async fn evaluate(
    tx: &mut Transaction,
    rec: &Records,
    who: &Actor,
    person: i64,
    preview_only: bool,
) -> Result<Preview> {
    let start = date(tx, rec, "start_on").await?;
    let end = date(tx, rec, "end_on").await?;
    let unit = text(tx, rec, "unit").await?;
    if start > end || end.days() - start.days() > 365 || (unit != "day" && start != end) {
        return Err(Error::validation(
            "Use one date for partial or hourly leave, or up to 366 days for full-day leave.",
        ));
    }
    let from = integer(tx, rec, "start_minute").await?;
    let to = integer(tx, rec, "end_minute").await?;
    if unit == "hours" && !(from >= 0 && from < to && to <= 1440) {
        return Err(Error::validation(
            "Enter start and end between 00:00 and 24:00.",
        ));
    }
    let kind = rec.related(tx, "type_id").await?;
    if kind.cell(tx, "company_id").await? != Cell::Id(who.company) {
        return Err(Error::validation(
            "Choose a leave type in the current company.",
        ));
    }
    let mut slots = Vec::new();
    let mut charges = Vec::new();
    let mut scheduled = BTreeMap::new();
    let mut excluded = Vec::new();
    for day in days(tx, person, who.company, start, end, from, to, false).await? {
        if let Some(holiday) = day.holiday {
            excluded.push(format!("{} · {holiday}", day.date));
            continue;
        }
        let intervals = portion(&day.work, &unit, day.from, day.to)?;
        let used = minutes(&intervals);
        if used == 0 {
            excluded.push(format!("{} · outside working hours", day.date));
            continue;
        }
        charges.push((day.date, used));
        scheduled.insert(day.date, minutes(&day.work));
        slots.extend(intervals.into_iter().map(|(a, b)| (day.date, a, b)));
    }
    let total: i64 = charges.iter().map(|(_, n)| n).sum();
    if total == 0 {
        return Err(Error::validation(
            "This request contains no working minutes. Check the schedule and holidays.",
        ));
    }
    let rows = tx.query(
        "SELECT floor(extract(epoch FROM s.start_at)/60)::bigint,
                floor(extract(epoch FROM s.end_at)/60)::bigint
           FROM hr_leave_slot s JOIN hr_leave_request r ON r.id=s.request_id
          WHERE r.employee_id=$1 AND r.company_id=$2 AND r.state='approved' AND s.day BETWEEN $3 AND $4",
        &[&person, &who.company, &start, &end],
    ).await?;
    for r in rows {
        let a: i64 = r.try_get(0).map_err(db)?;
        let b: i64 = r.try_get(1).map_err(db)?;
        if slots.iter().any(|(_, x, y)| a < *y && b > *x) {
            return Err(Error::validation(OVERLAP));
        }
    }
    // Leave taken over from another system has minutes but no time of day: all leave of a day has
    // to fit into its working time.
    let rows = tx.query(
        "SELECT d.day, sum(d.minutes)::bigint + COALESCE((
                    SELECT sum(extract(epoch FROM s.end_at-s.start_at)/60)::bigint
                      FROM hr_leave_slot s JOIN hr_leave_request q ON q.id=s.request_id
                     WHERE q.employee_id=$1 AND q.company_id=$2 AND q.state='approved' AND s.day=d.day),0)
           FROM hr_leave_history_debit d JOIN hr_leave_history_request r ON r.id=d.request_id
          WHERE r.employee_id=$1 AND r.company_id=$2 AND r.activation_id IS NOT NULL AND d.day BETWEEN $3 AND $4
          GROUP BY d.day",
        &[&person, &who.company, &start, &end],
    ).await?;
    for r in rows {
        let day: Date = r.try_get(0).map_err(db)?;
        let taken: i64 = r.try_get(1).map_err(db)?;
        if charges
            .iter()
            .any(|(date, used)| *date == day && taken + used > scheduled[date])
        {
            return Err(Error::validation(OVERLAP));
        }
    }
    let mut summary = format!("Requested: {}.", duration(total));
    if kind.cell(tx, "needs_balance").await? == Cell::Bool(true) {
        match projected(tx, person, who.company, kind.int()?, end, &charges).await {
            Ok(remaining) => summary.push_str(&format!(
                " Balance after request on {end}: {}.",
                duration(remaining)
            )),
            Err(error) if preview_only && error.kind() == erp_sdk::ErrorKind::Validation => {
                summary.push(' ');
                summary.push_str(error.message());
            }
            Err(error)
                if !(who.owns || who.hr || who.manages)
                    && error.kind() == erp_sdk::ErrorKind::Validation =>
            {
                return Err(Error::validation(
                    "Ask HR to check the employee's leave entitlement.",
                ));
            }
            Err(error) => return Err(error),
        }
    }
    if !excluded.is_empty() {
        summary.push_str(&format!("\nExcluded days:\n{}", excluded.join("\n")));
    }
    Ok(Preview {
        minutes: i32::try_from(total).map_err(db)?,
        summary,
        slots,
    })
}

fn owned(rec: &Records, company: i64) -> Result<Records> {
    Ok(rec.with_env(
        rec.env()
            .with_context_replaced(Context::new())
            .sudo(true)
            .with_company(company)?
            .with_context([("hr_leave_managed", Value::Bool(true))]),
    ))
}
async fn can_decide(
    tx: &mut Transaction,
    rec: &Records,
    person: i64,
    state: &str,
    who: &Actor,
) -> Result<bool> {
    if who.owns {
        return Ok(false);
    }
    match state {
        "hr" => Ok(who.hr && rec.cell(tx, "first_approver_id").await? != Cell::Id(rec.env().uid())),
        "submitted" if rec.cell(tx, "hr_first").await? == Cell::Bool(true) => Ok(who.hr),
        "submitted" => Ok(reviewer_for(tx, person, who.company, ReviewKind::Leave)
            .await?
            .map_or(who.hr, |user| user == rec.env().uid())),
        _ => Ok(false),
    }
}
/// Leave that has started was taken, so only HR may give its time back, and never their own.
async fn can_cancel(tx: &mut Transaction, rec: &Records, state: &str, who: &Actor) -> Result<bool> {
    Ok(match state {
        "draft" | "submitted" | "hr" => who.owns || who.hr,
        "approved" if who.owns || who.hr => {
            (who.hr && !who.owns)
                || date(tx, rec, "start_on").await? > today(tx, rec.env(), who.company).await?
        }
        _ => false,
    })
}

async fn decide_from_form(
    tx: &mut Transaction,
    request: &Records,
    approve: bool,
    reason: &str,
) -> Result<Value> {
    // An assigned reviewer's access to the source expires on decision. Open the signed
    // receipt instead of asking the client to reload the now restricted leave form.
    let result = if request.env().su() || tx.has_group(request.env(), "hr.group_hr_user").await? {
        Value::Bool(true)
    } else {
        erp_addon_approvals::documents::open(tx, request).await?
    };
    erp_addon_approvals::documents::decide(tx, request, approve, reason).await?;
    Ok(result)
}

async fn apply(tx: &mut Transaction, rec: &Records, command: &str, reason: &str) -> Result<Value> {
    rec.ensure_one()?.check_access(tx, Operation::Read).await?;
    rec.lock_for_update(tx, true).await?;
    let person = id(tx, rec, "employee_id").await?;
    let who = actor(tx, rec.env(), person).await?;
    if rec.cell(tx, "company_id").await? != Cell::Id(who.company) {
        return Err(Error::access("Select the request company."));
    }
    let state = text(tx, rec, "state").await?;
    let kind = rec.related(tx, "type_id").await?;
    if state == "hr"
        && matches!(command, "approve" | "decline")
        && rec.cell(tx, "first_approver_id").await? == Cell::Id(rec.env().uid())
    {
        return Err(Error::access(
            "A second HR approver must finalize this request.",
        ));
    }
    let may_decide = matches!(command, "approve" | "decline")
        && can_decide(tx, rec, person, &state, &who).await?;
    let may_cancel = command == "cancel" && can_cancel(tx, rec, &state, &who).await?;
    let next = match command {
        "preview" if state == "draft" && (who.owns || who.hr) => "draft",
        "submit" if state == "draft" && (who.owns || who.hr) => "submitted",
        "approve" if may_decide => {
            if state == "submitted" && rec.cell(tx, "additional_hr").await? == Cell::Bool(true) {
                "hr"
            } else {
                "approved"
            }
        }
        "decline" if may_decide => "declined",
        "cancel" if may_cancel => "cancelled",
        "cancel" if who.owns && state == "approved" => {
            return Err(Error::access(
                "This leave has started. Ask HR to cancel it.",
            ));
        }
        _ => {
            return Err(Error::access(
                "This action is unavailable for your role or the request's current status.",
            ));
        }
    };
    fence(tx, person).await?;
    let managed = owned(rec, who.company)?;
    let mut vals = RawVals::new().set_cell("state", Cell::Str(next.into()));
    if matches!(command, "preview" | "submit" | "approve") {
        let result = evaluate(tx, rec, &who, person, command == "preview").await?;
        vals = vals
            .set_cell("minutes", Cell::Int(result.minutes))
            .set_cell("private_summary", Cell::Str(result.summary.into()));
        if next == "approved" {
            let slots = result
                .slots
                .into_iter()
                .map(|(date, a, b)| {
                    RawVals::new()
                        .set_cell("request_id", Cell::Id(rec.ids()[0]))
                        .set_cell("day", Cell::Date(date))
                        .set_cell(
                            "start_at",
                            Cell::DateTime(DateTime::from_micros(a * 60_000_000)),
                        )
                        .set_cell(
                            "end_at",
                            Cell::DateTime(DateTime::from_micros(b * 60_000_000)),
                        )
                })
                .collect();
            managed
                .env()
                .records("hr.leave.slot")?
                .create(tx, slots)
                .await?;
        }
    }
    if command == "submit" {
        vals = vals.set_cell("has_approval", Cell::Bool(true)).set_cell(
            "hr_first",
            Cell::Bool(kind.cell(tx, "hr_first").await? == Cell::Bool(true)),
        );
        vals = vals.set_cell(
            "additional_hr",
            Cell::Bool(kind.cell(tx, "needs_hr").await? == Cell::Bool(true)),
        );
    }
    if command == "approve" && state == "submitted" {
        vals = vals.set_cell("first_approver_id", Cell::Id(rec.env().uid()));
    }
    if state != next {
        let history = text(tx, rec, "audit").await?;
        let detail = if reason.trim().is_empty() {
            String::new()
        } else {
            format!(" · {}", reason.trim())
        };
        let now = tx.now().unwrap_or_else(DateTime::now);
        vals = vals.set_cell(
            "audit",
            Cell::Str(
                format!(
                    "{history}{now} UTC · user {} · {state} → {next}{detail}\n",
                    rec.env().uid()
                )
                .into(),
            ),
        );
    }
    let update_summary = vals.contains("private_summary");
    managed.write(tx, vals).await?;
    if update_summary {
        // Protected fields cannot be prefetched as public compute dependencies.
        tx.invalidate_records(rec, Some(&["summary"])).await?;
    }
    Ok(Value::Bool(true))
}

#[erp_sdk::migration(addon = "hr_leave", version = "1.3", stage = pre)]
async fn protect_leave_summary(
    tx: &mut Transaction,
    _from: &erp_sdk::migrations::SemverVersion,
) -> Result<()> {
    if !tx
        .query(
            "SELECT 1 FROM pg_attribute WHERE attrelid='hr_leave_request'::regclass
          AND attname='summary' AND NOT attisdropped",
            &[],
        )
        .await?
        .is_empty()
    {
        tx.batch("ALTER TABLE hr_leave_request RENAME COLUMN summary TO private_summary")
            .await?;
    }
    Ok(())
}

#[methods(Request, addon = "hr_leave")]
impl Request {
    #[compute(depends=["minutes","employee_id.user_id","employee_id.parent_id"],depends_context=["uid","allowed_company_ids"])]
    async fn _request_summary(
        this: &RecordSet<Request>,
        tx: &mut Transaction,
        out: &mut Assign<'_, Request>,
    ) -> Result<()> {
        let records = this.as_records();
        let ids = records.ids();
        let mut summaries = std::collections::BTreeMap::new();
        if !ids.is_empty() {
            records.check_access(tx, Operation::Read).await?;
            let hr = this.env().su() || tx.has_group(this.env(), "hr.group_hr_user").await?;
            tx.flush_model(records.model_id()).await?;
            // Read the protected preview only for the original balance readers. A reviewer
            // may see the duration of this request without seeing the remaining entitlement.
            let rows = tx
                .query(
                    "SELECT r.id::bigint,r.private_summary FROM hr_leave_request r
                 JOIN hr_employee e ON e.id=r.employee_id AND e.company_id=r.company_id
                 LEFT JOIN hr_employee m ON m.id=e.parent_id AND m.company_id=r.company_id
                 WHERE r.id=ANY($1::bigint[]) AND r.minutes>0 AND r.private_summary IS NOT NULL
                   AND ($2 OR e.user_id=$3 OR m.user_id=$3)",
                    &[&ids, &hr, &this.env().uid()],
                )
                .await?;
            for row in rows {
                let text: String = row.try_get(1).map_err(db)?;
                summaries.insert(
                    row.try_get::<_, i64>(0).map_err(db)?,
                    Arc::<str>::from(text),
                );
            }
        }
        for (index, id) in records.rec_ids().iter().enumerate() {
            out.set(index, Request::SUMMARY, summaries.get(&id.get()).cloned())?;
        }
        Ok(())
    }

    #[compute(depends=["company_id","employee_id","employee_id.user_id","employee_id.parent_id","state","start_on","hr_first","first_approver_id"],depends_context=["uid","allowed_company_ids"])]
    async fn _role_actions(
        this: &RecordSet<Request>,
        tx: &mut Transaction,
        out: &mut Assign<'_, Request>,
    ) -> Result<()> {
        let current = company(tx, this.env()).await?;
        let eligible =
            erp_addon_approvals::documents::reviewable_sources(tx, this.as_records()).await?;
        for (index, rec) in this.as_records().iter().enumerate() {
            let mut submit = false;
            let mut review = false;
            let mut cancel = false;
            if rec.cell(tx, "company_id").await? == Cell::Id(current)
                && let Cell::Id(person) = rec.cell(tx, "employee_id").await?
            {
                let who = actor(tx, this.env(), person).await?;
                let state = text(tx, &rec, "state").await?;
                submit = (who.owns || who.hr) && state == "draft";
                cancel = can_cancel(tx, &rec, &state, &who).await?;
                review = eligible.contains(&rec.rec_ids()[0].get())
                    && can_decide(tx, &rec, person, &state, &who).await?;
            }
            out.set(index, Request::MAY_SUBMIT, submit)?;
            out.set(index, Request::MAY_REVIEW, review)?;
            out.set(index, Request::MAY_CANCEL, cancel)?;
        }
        Ok(())
    }
    #[method(override)]
    async fn default_get(
        this: &RecordSet<Request>,
        tx: &mut Transaction,
        fields: Vec<String>,
        sup: Super,
    ) -> Result<ValueMap> {
        let mut values: ValueMap = sup.call(tx, this.as_records(), (fields.clone(),)).await?;
        let cid = company(tx, this.env()).await?;
        if fields.iter().any(|f| f == "company_id") {
            values.insert("company_id".into(), Value::Int(cid));
        }
        if fields.iter().any(|f| f == "employee_id")
            && !values.contains_key("employee_id")
            && let Some(person) = employee(tx, this.env(), cid).await?
        {
            values.insert("employee_id".into(), Value::Int(person));
        }
        Ok(values)
    }

    #[method(override)]
    async fn create(
        this: &RecordSet<Request>,
        tx: &mut Transaction,
        mut rows: Vec<RawVals>,
        sup: Super,
    ) -> Result<Records> {
        let cid = company(tx, this.env()).await?;
        let own = employee(tx, this.env(), cid).await?;
        for vals in &mut rows {
            let person = match vals.get("employee_id") {
                Some(Cell::Id(id)) => Some(*id),
                None | Some(Cell::Null) => own,
                _ => None,
            }
            .ok_or_else(|| Error::user("Choose an employee."))?;
            let who = actor(tx, this.env(), person).await?;
            if !(who.owns || who.hr) {
                return Err(Error::access("Create leave only for yourself or as HR."));
            }
            vals.insert("employee_id".into(), Cell::Id(person));
            vals.insert("company_id".into(), Cell::Id(cid));
            vals.insert("state".into(), Cell::Str("draft".into()));
            vals.insert("minutes".into(), Cell::Int(0));
            vals.insert("first_approver_id".into(), Cell::Null);
            vals.insert("additional_hr".into(), Cell::Bool(false));
            vals.insert("hr_first".into(), Cell::Bool(false));
            vals.insert("has_approval".into(), Cell::Bool(false));
            vals.insert("audit".into(), Cell::Null);
            vals.remove("summary");
            vals.remove("private_summary");
        }
        sup.call(tx, this.as_records(), (rows,)).await
    }
    #[method(override)]
    async fn write(
        this: &RecordSet<Request>,
        tx: &mut Transaction,
        mut vals: RawVals,
        sup: Super,
    ) -> Result<()> {
        let records = this.as_records();
        if this.env().su()
            && this.env().context().get("hr_leave_managed") == Some(Value::Bool(true))
        {
            return sup.call(tx, records, (vals,)).await;
        }
        records.check_access(tx, Operation::Write).await?;
        if [
            "state",
            "minutes",
            "summary",
            "private_summary",
            "audit",
            "first_approver_id",
            "additional_hr",
            "hr_first",
            "has_approval",
            "company_id",
            "employee_id",
        ]
        .iter()
        .any(|f| vals.contains(f))
        {
            return Err(Error::access(
                "Use the leave workflow to change the employee, balance or status.",
            ));
        }
        records.lock_for_update(tx, true).await?;
        for row in records.iter() {
            let person = id(tx, &row, "employee_id").await?;
            let who = actor(tx, this.env(), person).await?;
            if !(who.owns || who.hr) || text(tx, &row, "state").await? != "draft" {
                return Err(Error::access(
                    "Only a draft request can be edited by its employee or HR.",
                ));
            }
        }
        vals.insert("minutes".into(), Cell::Int(0));
        sup.call(tx, records, (vals,)).await
    }
    #[method]
    #[rpc(effect=read,model)]
    async fn my_balances(this: &RecordSet<Request>, tx: &mut Transaction) -> Result<Value> {
        let cid = company(tx, this.env()).await?;
        let Some(person) = employee(tx, this.env(), cid).await? else {
            return Ok(Value::Json(Arc::new(
                json!({"employee_id":null,"balances":[]}),
            )));
        };
        let today = today(tx, this.env(), cid).await?;
        let kinds = this
            .env()
            .records("hr.leave.type")?
            .search(tx, &Domain::field("company_id")?.eq(cid))
            .await?;
        let mut balances = Vec::new();
        for kind in kinds.iter() {
            let name = text(tx, &kind, "name").await?;
            if kind.cell(tx, "needs_balance").await? != Cell::Bool(true) {
                balances.push(json!({"id":kind.int()?,"name":name,"minutes":null}));
                continue;
            }
            match projected(tx, person, cid, kind.int()?, today, &[]).await {
                Ok(amount) => balances.push(json!({"id":kind.int()?,"name":name,"minutes":amount})),
                Err(e) if e.kind() == erp_sdk::ErrorKind::Validation => balances
                    .push(json!({"id":kind.int()?,"name":name,"minutes":null,"issue":e.message()})),
                Err(e) => return Err(e),
            }
        }
        Ok(Value::Json(Arc::new(
            json!({"employee_id":person,"balances":balances,"date":today.to_string()}),
        )))
    }
    #[method]
    #[rpc(effect=write)]
    async fn action_preview(this: &RecordSet<Request>, tx: &mut Transaction) -> Result<Value> {
        tx.savepoint(async |tx| apply(tx, this.as_records(), "preview", "").await)
            .await
    }
    #[method]
    #[rpc(effect=write)]
    async fn action_submit(this: &RecordSet<Request>, tx: &mut Transaction) -> Result<Value> {
        let rec = this.as_records();
        tx.savepoint(async |tx| {
            let result = apply(tx, rec, "submit", "").await?;
            crate::approvals::submit(tx, rec).await?;
            Ok(result)
        })
        .await
    }
    #[method]
    #[rpc(effect=write)]
    async fn action_approve(this: &RecordSet<Request>, tx: &mut Transaction) -> Result<Value> {
        let rec = this.as_records();
        rec.ensure_one()?.check_access(tx, Operation::Read).await?;
        if text(tx, rec, "state").await? == "hr"
            && rec.cell(tx, "first_approver_id").await? == Cell::Id(rec.env().uid())
        {
            return Err(Error::access(
                "A second HR approver must finalize this request.",
            ));
        }
        decide_from_form(tx, rec, true, "").await
    }
    #[method]
    #[rpc(effect=write)]
    async fn action_decline(this: &RecordSet<Request>, tx: &mut Transaction) -> Result<Value> {
        decide_from_form(tx, this.as_records(), false, "").await
    }
    #[method]
    #[rpc(effect=write)]
    async fn action_decline_with_reason(
        this: &RecordSet<Request>,
        tx: &mut Transaction,
        prompt_value: String,
    ) -> Result<Value> {
        if prompt_value.trim().is_empty() {
            return Err(Error::validation(
                "Enter the reason for declining this leave request.",
            ));
        }
        decide_from_form(tx, this.as_records(), false, prompt_value.trim()).await
    }
    #[method]
    #[rpc(effect=write)]
    async fn action_cancel(this: &RecordSet<Request>, tx: &mut Transaction) -> Result<Value> {
        let rec = this.as_records();
        tx.savepoint(async |tx| {
            rec.ensure_one()?.check_access(tx, Operation::Read).await?;
            rec.lock_for_update(tx, true).await?;
            let state = text(tx, rec, "state").await?;
            let result = apply(tx, rec, "cancel", "").await?;
            if matches!(state.as_str(), "submitted" | "hr") {
                erp_addon_approvals::documents::cancel(tx, rec, "Leave request withdrawn").await?;
            }
            Ok(result)
        })
        .await
    }
    #[method]
    async fn _approval_apply(
        this: &RecordSet<Request>,
        tx: &mut Transaction,
        stage: i64,
        approved: bool,
        reason: String,
    ) -> Result<()> {
        let rec = this.as_records();
        rec.ensure_one()?.check_access(tx, Operation::Read).await?;
        rec.lock_for_update(tx, true).await?;
        let state = text(tx, rec, "state").await?;
        if !matches!((stage, state.as_str()), (1, "submitted") | (2, "hr")) {
            return Err(Error::user(
                "This leave request has already moved to another stage.",
            ));
        }
        apply(
            tx,
            rec,
            if approved { "approve" } else { "decline" },
            &reason,
        )
        .await?;
        Ok(())
    }
    #[method]
    #[rpc(effect=read)]
    async fn action_approval_history(
        this: &RecordSet<Request>,
        tx: &mut Transaction,
    ) -> Result<Value> {
        erp_addon_approvals::documents::open(tx, this.as_records()).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_negative_balance_keeps_one_sign() {
        assert_eq!(duration(-510), "-8 h 30 min");
        assert_eq!(duration(-30), "-0 h 30 min");
        assert_eq!(duration(125), "2 h 05 min");
    }
}
