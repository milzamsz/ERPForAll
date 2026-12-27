// SPDX-License-Identifier: MIT OR Apache-2.0
use crate::{
    engine::{FormulaContext, formula_batch, period_wage},
    models::*,
};
use erp_sdk::{
    Load, Operation, ValueMap,
    money::{Increment, RoundingMode},
    prelude::*,
    serde_json::{Value as Json, json},
};
use std::collections::{BTreeMap, BTreeSet};

type Row = BTreeMap<String, Value>;

fn id(row: &Row, key: &str) -> Result<i64> {
    match row.get(key) {
        Some(Value::Int(v)) => Ok(*v),
        _ => Err(Error::validation(format!(
            "Missing payroll reference {key}."
        ))),
    }
}
fn optional_id(row: &Row, key: &str) -> Option<i64> {
    match row.get(key) {
        Some(Value::Int(id)) => Some(*id),
        _ => None,
    }
}
fn text<'a>(row: &'a Row, key: &str) -> Result<&'a str> {
    match row.get(key) {
        Some(Value::Str(s)) => Ok(s),
        _ => Err(Error::validation(format!("Missing payroll value {key}."))),
    }
}
fn number(row: &Row, key: &str) -> Result<Decimal> {
    match row.get(key) {
        Some(Value::Decimal(n)) => Ok(*n),
        Some(Value::Int(n)) => Ok(Decimal::from(*n)),
        Some(Value::Float(0.0)) => Ok(Decimal::ZERO),
        _ => Err(Error::validation(format!(
            "Missing exact payroll value {key}."
        ))),
    }
}
fn date(row: &Row, key: &str) -> Result<Date> {
    match row.get(key) {
        Some(Value::Date(d)) => Ok(*d),
        _ => Err(Error::validation(format!("Missing payroll date {key}."))),
    }
}
async fn rows(
    tx: &mut Transaction,
    env: &Env,
    model: &str,
    domain: Json,
    fields: &[&str],
) -> Result<Vec<Row>> {
    env.records(model)?
        .search(tx, &Domain::from_json(&domain)?)
        .await?
        .read_with(tx, fields, Load::Raw)
        .await
}
async fn require_role(tx: &mut Transaction, env: &Env, group: &str) -> Result<()> {
    if env.su() || tx.has_group(env, group).await? {
        Ok(())
    } else {
        Err(Error::access(
            "Your payroll role does not permit this operation.",
        ))
    }
}
async fn locked(tx: &mut Transaction, run: &Records) -> Result<()> {
    run.ensure_one()?.check_access(tx, Operation::Write).await?;
    run.lock_for_update(tx, true).await
}
async fn state(tx: &mut Transaction, run: &Records) -> Result<Arc<str>> {
    match run.cell(tx, "state").await? {
        Cell::Str(s) => Ok(s),
        _ => Err(Error::invariant("Missing payroll workflow state.")),
    }
}
async fn require_draft(tx: &mut Transaction, run: &Records) -> Result<()> {
    locked(tx, run).await?;
    if state(tx, run).await?.as_ref() == "draft" {
        Ok(())
    } else {
        Err(Error::validation(
            "Only draft payroll batches accept edits. Reset the computed batch before editing.",
        ))
    }
}
#[derive(Default)]
struct Workflow(bool);
async fn transition(tx: &mut Transaction, run: &Records, target: &str) -> Result<()> {
    let mut vals = RawVals::new().set_cell("state", Cell::Str(target.into()));
    if target == "approved" {
        vals = vals.set_cell("approved_by", Cell::Id(run.env().uid()));
    } else if target == "computed" {
        vals = vals.set_cell("compute_failed_at", Cell::Null);
    }
    tx.extension::<Workflow>().0 = true;
    let result = run
        .with_env(run.env().without_default_overrides())
        .write(tx, vals)
        .await;
    tx.extension::<Workflow>().0 = false;
    result
}
fn managed(env: &Env, vals: &RawVals, creating: bool) -> Result<()> {
    for key in ["state", "approved_by", "slip_ids"] {
        if vals.contains(key)
            || vals.commands(key).is_some()
            || creating && env.context().get(&format!("default_{key}")).is_some()
        {
            if creating
                && key == "state"
                && vals.get(key) == Some(&Cell::Str("draft".into()))
                && env.context().get("default_state").is_none()
            {
                continue;
            }
            return Err(Error::validation(format!(
                "Use the payroll workflow to change {key}."
            )));
        }
    }
    Ok(())
}
#[methods(Employee, addon = "hr_payroll")]
impl Employee {
    /// The linked user reads the employee's approved payslips, so linking another user to an
    /// employee with payslips takes a role that may see pay. HR may always remove the link.
    #[method(override)]
    async fn write(
        this: &RecordSet<Employee>,
        tx: &mut Transaction,
        vals: RawVals,
        sup: Super,
    ) -> Result<()> {
        let env = this.env();
        if let Some(user) = vals.get("user_id")
            && *user != Cell::Null
            && !env.su()
            && !tx
                .has_groups(
                    env,
                    "hr_payroll.group_payroll_user,hr.group_hr_compensation",
                )
                .await?
        {
            this.as_records().check_access(tx, Operation::Write).await?;
            let system = env.sudo(true);
            let mut relinked = Vec::new();
            for employee in system.records("hr.employee")?.browse(this.ids())?.iter() {
                if employee.cell(tx, "user_id").await? != *user {
                    relinked.push(employee.int()?);
                }
            }
            let paid = system
                .records("hr.payslip")?
                .search_count(
                    tx,
                    &Domain::condition("employee_id", Operator::In, relinked)?,
                    Some(1),
                )
                .await?;
            if paid > 0 {
                return Err(Error::access(
                    "This employee has payslips, and the linked user can read them. Ask a Payroll Officer or a member of the Compensation group to change the Related User.",
                ));
            }
        }
        sup.call(tx, this.as_records(), (vals,)).await
    }
    #[method]
    #[rpc(effect=read)]
    async fn action_open_payslips(
        this: &RecordSet<Employee>,
        tx: &mut Transaction,
    ) -> Result<Value> {
        let employee = this.as_records();
        employee.check_access(tx, Operation::Read).await?;
        require_role(tx, this.env(), "hr_payroll.group_payroll_user").await?;
        let filter = Value::list([Value::list([
            Value::str("employee_id"),
            Value::str("="),
            Value::Int(employee.ensure_one()?.int()?),
        ])]);
        Ok(Value::Map(
            ValueMap::from([
                ("name".into(), Value::str("Employee payslips")),
                ("target".into(), Value::str("current")),
                ("type".into(), Value::str("ir.actions.act_window")),
                ("res_model".into(), Value::str("hr.payslip")),
                ("domain".into(), filter),
                (
                    "views".into(),
                    Value::list([
                        Value::list([Value::False, Value::str("list")]),
                        Value::list([Value::False, Value::str("form")]),
                    ]),
                ),
            ])
            .into(),
        ))
    }
}

#[methods(Contract, addon = "hr_payroll")]
impl Contract {
    /// A new contract keeps the salary structure of the employee's latest one. An HR officer does
    /// not see that field, so nobody would notice that payroll leaves the new contract out.
    #[method(override)]
    async fn create(
        this: &RecordSet<Contract>,
        tx: &mut Transaction,
        vals: Vec<RawVals>,
        sup: Super,
    ) -> Result<Records> {
        let unset: Vec<bool> = vals
            .iter()
            .map(|row| !row.contains("payroll_structure_id"))
            .collect();
        let created: Records = sup.call(tx, this.as_records(), (vals,)).await?;
        if !unset.contains(&true) {
            return Ok(created);
        }
        let system = this.env().sudo(true);
        let fields = ["id", "employee_id", "company_id", "payroll_structure_id"];
        let rows = created
            .with_env(system.clone())
            .read_with(tx, &fields, Load::Raw)
            .await?;
        let missing: Vec<&Row> = rows
            .iter()
            .zip(unset)
            .filter(|(row, unset)| *unset && optional_id(row, "payroll_structure_id").is_none())
            .map(|(row, _)| row)
            .collect();
        let employees = missing
            .iter()
            .filter_map(|row| optional_id(row, "employee_id"))
            .collect::<BTreeSet<_>>();
        let earlier = system
            .records("hr.employee.version")?
            .search(
                tx,
                &Domain::from_json(&json!([
                    ["employee_id", "in", employees],
                    ["payroll_structure_id", "!=", false]
                ]))?,
            )
            .await?
            .read_with(tx, &fields, Load::Raw)
            .await?;
        for row in missing {
            // the latest contract comes first
            let latest = earlier.iter().find(|known| {
                known.get("employee_id") == row.get("employee_id")
                    && known.get("company_id") == row.get("company_id")
            });
            if let Some(structure) =
                latest.and_then(|known| optional_id(known, "payroll_structure_id"))
            {
                system
                    .records("hr.employee.version")?
                    .browse([id(row, "id")?])?
                    .write(
                        tx,
                        RawVals::new().set_cell("payroll_structure_id", Cell::Id(structure)),
                    )
                    .await?;
            }
        }
        Ok(created)
    }
}

struct EmployeePay {
    contract: i64,
    employee: i64,
    structure: i64,
    start: Date,
    end: Date,
    monthly: Decimal,
    ctx: FormulaContext,
    net: Decimal,
    lines: Vec<RawVals>,
}
fn decimal_map(map: &BTreeMap<String, Decimal>) -> Value {
    Value::Map(Arc::new(
        map.iter()
            .map(|(k, v)| (k.clone(), Value::str(v.to_string())))
            .collect(),
    ))
}
impl EmployeePay {
    fn localization_context(&self) -> Value {
        Value::Map(Arc::new(ValueMap::from_iter([
            ("employee_id".into(), Value::Int(self.employee)),
            ("contract_id".into(), Value::Int(self.contract)),
            ("date_from".into(), Value::str(self.start.to_string())),
            ("date_to".into(), Value::str(self.end.to_string())),
            ("wage".into(), Value::str(self.ctx.wage.to_string())),
            ("monthly_wage".into(), Value::str(self.monthly.to_string())),
            ("inputs".into(), decimal_map(&self.ctx.inputs)),
            (
                "contract_values".into(),
                decimal_map(&self.ctx.contract_values),
            ),
            ("results".into(), decimal_map(&self.ctx.results)),
            (
                "worked_hours".into(),
                Value::str(self.ctx.worked_hours.to_string()),
            ),
            (
                "worked_days".into(),
                Value::str(self.ctx.worked_days.to_string()),
            ),
            (
                "leave_hours".into(),
                Value::str(self.ctx.leave_hours.to_string()),
            ),
            (
                "unpaid_leave_hours".into(),
                Value::str(self.ctx.unpaid_leave_hours.to_string()),
            ),
            (
                "scheduled_hours".into(),
                Value::str(self.ctx.scheduled_hours.to_string()),
            ),
        ])))
    }
}
/// The names of the employees in `domain` for a message, the first ten.
async fn employee_names(tx: &mut Transaction, env: &Env, domain: Json) -> Result<Option<String>> {
    let names = rows(tx, env, "hr.employee", domain, &["name"])
        .await?
        .iter()
        .map(|row| text(row, "name").map(str::to_owned))
        .collect::<Result<Vec<_>>>()?;
    Ok((!names.is_empty()).then(|| listed(&names)))
}
fn listed(names: &[String]) -> String {
    let mut text = names[..names.len().min(10)].join(", ");
    if names.len() > 10 {
        text.push_str(&format!(" and {} more", names.len() - 10));
    }
    text
}
fn narrow(domain: &mut Json, condition: Json) -> Result<()> {
    domain
        .as_array_mut()
        .ok_or_else(|| Error::invariant("Invalid payroll filter."))?
        .push(condition);
    Ok(())
}
/// A contract without a salary structure is outside payroll. When it follows or overlaps a contract
/// of the same employee with a structure, the field was forgotten and part of the pay would be
/// missing. Somebody who left payroll earlier is not named.
async fn refuse_contracts_without_structure(
    tx: &mut Transaction,
    env: &Env,
    company: i64,
    first: Date,
    last: Date,
    chosen: &[i64],
) -> Result<()> {
    let mut domain = json!([
        ["company_id", "=", company],
        ["state", "in", ["running", "expired"]],
        ["date_start", "<=", last.to_string()],
        ["payroll_structure_id", "=", false],
        "|",
        ["date_end", "=", false],
        ["date_end", ">=", first.to_string()]
    ]);
    if !chosen.is_empty() {
        narrow(&mut domain, json!(["employee_id", "in", chosen]))?;
    }
    let mut unpaid = BTreeMap::<i64, Date>::new();
    for row in rows(
        tx,
        env,
        "hr.employee.version",
        domain,
        &["employee_id", "date_start"],
    )
    .await?
    {
        let start = date(&row, "date_start")?;
        unpaid
            .entry(id(&row, "employee_id")?)
            .and_modify(|earliest| *earliest = start.min(*earliest))
            .or_insert(start);
    }
    if unpaid.is_empty() {
        return Ok(());
    }
    let mut forgotten = BTreeSet::new();
    for row in rows(
        tx,
        env,
        "hr.employee.version",
        json!([
            ["company_id", "=", company],
            ["state", "in", ["running", "expired"]],
            ["date_start", "<=", last.to_string()],
            ["payroll_structure_id", "!=", false],
            ["employee_id", "in", unpaid.keys().collect::<Vec<_>>()]
        ]),
        &["employee_id", "date_end"],
    )
    .await?
    {
        let employee = id(&row, "employee_id")?;
        let left_earlier = matches!(
            (row.get("date_end"), unpaid.get(&employee)),
            (Some(Value::Date(end)), Some(start))
                if *end < first && end.days() + 1 < start.days()
        );
        if !left_earlier {
            forgotten.insert(employee);
        }
    }
    let forgotten = json!([["id", "in", forgotten], ["active", "in", [true, false]]]);
    if let Some(names) = employee_names(tx, env, forgotten).await? {
        return Err(Error::validation(format!(
            "These employees have a contract in this period without a salary structure: {names}. Set the Salary structure on that contract, or choose a Structure on the batch to pay only that structure."
        )));
    }
    Ok(())
}
async fn load_contracts(
    tx: &mut Transaction,
    run: &Records,
    header: &Row,
) -> Result<Vec<EmployeePay>> {
    let company = id(header, "company_id")?;
    let first = date(header, "date_from")?;
    let last = date(header, "date_to")?;
    let mut domain = json!([
        ["company_id", "=", company],
        ["state", "in", ["running", "expired"]],
        ["date_start", "<=", last.to_string()],
        ["payroll_structure_id", "!=", false],
        "|",
        ["date_end", "=", false],
        ["date_end", ">=", first.to_string()]
    ]);
    let scope = optional_id(header, "structure_id");
    if let Some(scope) = scope {
        narrow(&mut domain, json!(["payroll_structure_id", "=", scope]))?;
    }
    let chosen = run.related(tx, "employee_ids").await?.ids();
    if !chosen.is_empty() {
        narrow(&mut domain, json!(["employee_id", "in", chosen]))?;
    }
    let inputs = rows(
        tx,
        run.env(),
        "hr.payslip.input",
        json!([["run_id", "=", run.int()?]]),
        &["employee_id", "contract_id", "code", "amount"],
    )
    .await?;
    let adjustment = text(header, "kind")? == "adjustment";
    if adjustment {
        if inputs.is_empty() {
            return Err(Error::validation(
                "Add a payroll input for each employee to correct. An adjustment batch pays only the employees with an input in it.",
            ));
        }
        let corrected = inputs
            .iter()
            .map(|row| id(row, "employee_id"))
            .collect::<Result<BTreeSet<_>>>()?;
        narrow(&mut domain, json!(["employee_id", "in", corrected]))?;
    }
    if scope.is_none() && !adjustment {
        refuse_contracts_without_structure(tx, run.env(), company, first, last, &chosen).await?;
    }
    let mut pay = Vec::new();
    let mut open_ended = BTreeSet::new();
    for row in rows(
        tx,
        run.env(),
        "hr.employee.version",
        domain,
        &[
            "id",
            "employee_id",
            "payroll_structure_id",
            "wage",
            "date_start",
            "date_end",
        ],
    )
    .await?
    {
        let start = date(&row, "date_start")?.max(first);
        let end = match row.get("date_end") {
            Some(Value::Date(d)) => (*d).min(last),
            Some(Value::False) => {
                open_ended.insert(id(&row, "employee_id")?);
                last
            }
            _ => return Err(Error::validation("Invalid contract end date.")),
        };
        let monthly = number(&row, "wage")?;
        pay.push(EmployeePay {
            contract: id(&row, "id")?,
            employee: id(&row, "employee_id")?,
            structure: id(&row, "payroll_structure_id")?,
            start,
            end,
            monthly,
            ctx: FormulaContext {
                wage: period_wage(monthly, start, end)?,
                run_kind: text(header, "kind")?.into(),
                date_from: start.to_string(),
                date_to: end.to_string(),
                ..Default::default()
            },
            net: Decimal::ZERO,
            lines: Vec::new(),
        });
    }
    // An adjustment leaves out everybody without an input anyway.
    if !chosen.is_empty() && !adjustment {
        let paid = pay.iter().map(|p| p.employee).collect::<BTreeSet<_>>();
        let missing: Vec<_> = chosen.iter().filter(|id| !paid.contains(*id)).collect();
        let missing = json!([["id", "in", missing], ["active", "in", [true, false]]]);
        if let Some(names) = employee_names(tx, run.env(), missing).await? {
            return Err(Error::validation(format!(
                "These employees have no contract for this batch: {names}. Check the dates and the Salary structure in Contract History, or remove them from Only these employees."
            )));
        }
    }
    if pay.is_empty() {
        return Err(Error::validation(
            "Assign a salary structure to an eligible employment contract for this period.",
        ));
    }
    let left = json!([
        ["id", "in", open_ended],
        "|",
        ["departure_date", "<", last.to_string()],
        "&",
        ["departure_date", "=", false],
        ["active", "=", false]
    ]);
    if let Some(names) = employee_names(tx, run.env(), left).await? {
        return Err(Error::validation(format!(
            "These employees are archived or have left, but their contract has no end date: {names}. Enter the End Date in Contract History, or clear the departure date and restore the employee if they still work here."
        )));
    }
    pay.sort_by_key(|p| (p.employee, p.start, p.contract));
    for pair in pay.windows(2) {
        if pair[0].employee == pair[1].employee && pair[0].end >= pair[1].start {
            return Err(Error::validation(
                "Payroll contracts overlap for an employee. Correct the effective dates.",
            ));
        }
    }
    let ids = pay.iter().map(|p| p.contract).collect::<Vec<_>>();
    let by_contract = pay
        .iter()
        .enumerate()
        .map(|(i, p)| (p.contract, i))
        .collect::<BTreeMap<_, _>>();
    for row in rows(
        tx,
        run.env(),
        "hr.payroll.contract.parameter",
        json!([["company_id", "=", company], ["contract_id", "in", ids]]),
        &["contract_id", "code", "amount"],
    )
    .await?
    {
        let contract = id(&row, "contract_id")?;
        let index = by_contract
            .get(&contract)
            .ok_or_else(|| Error::invariant("Unexpected payroll contract value."))?;
        pay[*index]
            .ctx
            .contract_values
            .insert(text(&row, "code")?.to_owned(), number(&row, "amount")?);
    }
    let mut forgotten = BTreeMap::new();
    for row in tx
        .query(
            include_str!("work_hours.sql"),
            &[&company, &ids, &first, &last],
        )
        .await?
    {
        let err = |e| Error::db(format!("Payroll time entries: {e}"));
        let contract: i64 = row.try_get(0).map_err(err)?;
        let index = *by_contract
            .get(&contract)
            .ok_or_else(|| Error::invariant("Unexpected attendance contract."))?;
        if let Some(since) = row.try_get::<_, Option<String>>(4).map_err(err)? {
            forgotten.insert(pay[index].employee, since);
        }
        let ctx = &mut pay[index].ctx;
        ctx.worked_hours = row.try_get(1).map_err(err)?;
        ctx.worked_days = Decimal::from(row.try_get::<_, i64>(2).map_err(err)?);
        ctx.leave_hours = row.try_get(3).map_err(err)?;
        ctx.scheduled_hours = row.try_get(5).map_err(err)?;
        ctx.scheduled_days = Decimal::from(row.try_get::<_, i64>(6).map_err(err)?);
        ctx.unpaid_leave_hours = row.try_get(7).map_err(err)?;
    }
    if !forgotten.is_empty() {
        let who = json!([
            ["id", "in", forgotten.keys().collect::<Vec<_>>()],
            ["active", "in", [true, false]]
        ]);
        let names = rows(tx, run.env(), "hr.employee", who, &["id", "name"])
            .await?
            .iter()
            .map(|row| {
                let since = forgotten.get(&id(row, "id")?).map_or("", String::as_str);
                Ok(format!("{} ({since})", text(row, "name")?))
            })
            .collect::<Result<Vec<_>>>()?;
        return Err(Error::validation(format!(
            "The check-out is missing on the attendance of these employees: {}. Correct it in Attendance Records before computing payroll.",
            listed(&names)
        )));
    }
    let mut by_employee = BTreeMap::<i64, Vec<usize>>::new();
    for (index, employee) in pay.iter().enumerate() {
        by_employee
            .entry(employee.employee)
            .or_default()
            .push(index);
    }
    for row in inputs {
        let employee = id(&row, "employee_id")?;
        let employee_contracts = by_employee.get(&employee).ok_or_else(|| {
            Error::validation("A payroll input has no eligible contract in this batch.")
        })?;
        let index = match (
            optional_id(&row, "contract_id"),
            employee_contracts.as_slice(),
        ) {
            (Some(contract), _) => *by_contract
                .get(&contract)
                .filter(|index| pay[**index].employee == employee)
                .ok_or_else(|| {
                    Error::validation(
                        "Select a payroll input contract belonging to its employee and batch.",
                    )
                })?,
            (None, [only]) => *only,
            _ => {
                return Err(Error::validation(
                    "Specify the contract for this input because the employee changed contract during this period.",
                ));
            }
        };
        if pay[index]
            .ctx
            .inputs
            .insert(text(&row, "code")?.to_owned(), number(&row, "amount")?)
            .is_some()
        {
            return Err(Error::validation(
                "A payroll input code was supplied twice for this contract.",
            ));
        }
    }
    if adjustment {
        pay.retain(|contract| !contract.ctx.inputs.is_empty());
    }
    Ok(pay)
}
fn optional_text<'a>(row: &'a Row, key: &str) -> &'a str {
    if let Some(Value::Str(s)) = row.get(key) {
        s.trim()
    } else {
        ""
    }
}
fn words<'a>(row: &'a Row, key: &str) -> impl Iterator<Item = &'a str> {
    optional_text(row, key)
        .split(',')
        .map(str::trim)
        .filter(|v| !v.is_empty())
}
fn audit_json(value: &Value) -> Result<Json> {
    Ok(match value {
        Value::False => Json::Null,
        Value::Bool(v) => json!(v),
        Value::Int(v) => json!(v),
        Value::Str(s) => json!(s.as_ref()),
        Value::Decimal(d) => json!(d.to_string()),
        Value::List(v) => Json::Array(v.iter().map(audit_json).collect::<Result<_>>()?),
        Value::Map(v) => Json::Object(
            v.iter()
                .map(|(k, v)| Ok((k.clone(), audit_json(v)?)))
                .collect::<Result<_>>()?,
        ),
        _ => {
            return Err(Error::validation(
                "Unsupported localized audit value. Use exact decimal text for payroll amounts.",
            ));
        }
    })
}
fn localized_amount(value: &Value) -> Result<(Decimal, Option<Json>)> {
    let (amount, audit) = match value {
        Value::Str(s) => (s, None),
        Value::Map(row) => {
            let (Some(Value::Str(amount)), Some(audit @ Value::Map(_))) =
                (row.get("amount"), row.get("audit"))
            else {
                return Err(Error::validation(
                    "Localized rules must return an exact amount and an audit object.",
                ));
            };
            (amount, Some(audit_json(audit)?))
        }
        _ => {
            return Err(Error::validation(
                "Localized salaries must use exact decimal text.",
            ));
        }
    };
    Ok((
        Decimal::from_str_exact(amount)
            .map_err(|_| Error::validation("Invalid localized decimal."))?,
        audit,
    ))
}

/// The step that a payslip line is rounded to. Banks pay whole rupiah only, while the rupiah
/// currency record keeps two decimals; a line outside net pay can hold hours or a ratio.
pub(crate) async fn pay_rounding(
    tx: &mut Transaction,
    currency: &Records,
    affects_net: bool,
) -> Result<Decimal> {
    let Cell::Decimal(rounding) = currency.cell(tx, "rounding").await? else {
        return Err(Error::validation(
            "Set currency rounding on this payroll company.",
        ));
    };
    if affects_net && currency.cell(tx, "name").await? == Cell::Str("IDR".into()) {
        return Ok(rounding.max(Decimal::ONE));
    }
    Ok(rounding)
}
async fn calculate(
    tx: &mut Transaction,
    run: &Records,
    header: &Row,
    pay: &mut [EmployeePay],
) -> Result<()> {
    // The contract pay belongs to the regular batch. The other batches pay their inputs and what
    // a formula or a localized rule decides for the kind of batch.
    let regular = text(header, "kind")? == "regular";
    let company = id(header, "company_id")?;
    let structures = pay.iter().map(|p| p.structure).collect::<BTreeSet<_>>();
    let company_record = run.env().records("res.company")?.browse([company])?;
    let currency = company_record.related(tx, "currency_id").await?;
    let at = date(header, "date_to")?.to_string();
    let mut rules = rows(
        tx,
        run.env(),
        "hr.salary.rule",
        json!([
            ["company_id", "=", company],
            ["structure_id", "in", structures],
            "|",
            ["effective_from", "=", false],
            ["effective_from", "<=", at],
            "|",
            ["effective_to", "=", false],
            ["effective_to", ">=", at]
        ]),
        &[
            "id",
            "name",
            "code",
            "structure_id",
            "sequence",
            "amount",
            "formula",
            "kind",
            "affects_net",
            "required_input",
            "category_id",
            "effective_from",
            "effective_to",
            "requires_codes",
            "parameter_keys",
            "base_code",
            "rate",
        ],
    )
    .await?;
    let category_ids = rules
        .iter()
        .filter_map(|r| optional_id(r, "category_id"))
        .collect::<BTreeSet<_>>();
    let mut categories = BTreeMap::new();
    if !category_ids.is_empty() {
        for category in rows(
            tx,
            run.env(),
            "hr.salary.rule.category",
            json!([["company_id", "=", company], ["id", "in", category_ids]]),
            &["id", "code"],
        )
        .await?
        {
            categories.insert(id(&category, "id")?, text(&category, "code")?.to_owned());
        }
    }
    rules.sort_by_key(|rule| {
        (
            optional_id(rule, "structure_id"),
            optional_id(rule, "sequence"),
            optional_id(rule, "id"),
        )
    });
    let parameter_keys = rules
        .iter()
        .flat_map(|row| words(row, "parameter_keys"))
        .collect::<BTreeSet<_>>();
    let mut parameters = BTreeMap::new();
    if !parameter_keys.is_empty() {
        let keys: Vec<_> = parameter_keys.into_iter().map(str::to_owned).collect();
        let resolved: Value = run
            .env()
            .records("ir.dated.parameter")?
            .call(
                tx,
                "_resolve_decimal_parameters",
                (keys, company, date(header, "date_to")?),
            )
            .await?;
        let Value::Map(map) = resolved else {
            return Err(Error::invariant("Invalid parameter snapshot."));
        };
        for (key, entry) in map.iter() {
            let Value::Map(row) = entry else {
                return Err(Error::invariant("Invalid parameter row."));
            };
            let Some(Value::Str(s)) = row.get("value") else {
                return Err(Error::invariant("Missing exact parameter value."));
            };
            parameters.insert(
                key.as_str().to_owned(),
                (
                    Decimal::from_str_exact(s)
                        .map_err(|_| Error::invariant("Invalid decimal parameter."))?,
                    audit_json(entry)?,
                ),
            );
        }
    }
    for structure in structures {
        let mut members = pay
            .iter_mut()
            .filter(|p| p.structure == structure)
            .collect::<Vec<_>>();
        let structure_rules = rules
            .iter()
            .filter(|r| optional_id(r, "structure_id") == Some(structure))
            .collect::<Vec<_>>();
        let local_codes = structure_rules
            .iter()
            .filter(|r| optional_text(r, "kind") == "localization")
            .map(|r| text(r, "code").map(str::to_owned))
            .collect::<Result<Vec<_>>>()?;
        // Hydrate static inputs once. Earlier results are appended only after core currency
        // rounding, including for custom rules interleaved with localized rules.
        let mut prepared = if local_codes.is_empty() {
            None
        } else {
            let initial = Value::list(members.iter().map(|p| p.localization_context()));
            let value: Value = run
                .call(tx, "_prepare_payroll_rule_rows", (local_codes, initial))
                .await?;
            let Value::List(rows) = value else {
                return Err(Error::validation("Invalid prepared payroll contexts."));
            };
            if rows.len() != members.len() {
                return Err(Error::validation(
                    "Incorrect prepared payroll context count.",
                ));
            }
            Some(rows)
        };
        let mut count = 0;
        let mut earlier = BTreeSet::new();
        for rule in structure_rules {
            count += 1;
            let code = text(rule, "code")?;
            let kind = text(rule, "kind")?;
            let base_code = optional_text(rule, "base_code");
            let requires = words(rule, "requires_codes")
                .chain((kind == "percentage" && !base_code.is_empty()).then_some(base_code));
            for dependency in requires {
                if !earlier.contains(dependency) {
                    return Err(Error::validation(format!(
                        "Rule {code} requires {dependency} to run earlier in the same structure. Check for a missing rule or dependency cycle."
                    )));
                }
            }
            earlier.insert(code);
            let mut parameter_values = BTreeMap::new();
            let mut parameter_audit = BTreeMap::new();
            for key in words(rule, "parameter_keys") {
                let (number, audit) = parameters.get(key).ok_or_else(|| {
                    Error::validation(format!("Missing parameter {key} for rule {code}."))
                })?;
                parameter_values.insert(key.to_owned(), *number);
                parameter_audit.insert(key, audit);
            }
            let affects = matches!(rule.get("affects_net"), Some(Value::Bool(true)));
            let rounding = pay_rounding(tx, &currency, affects).await?;
            let increment = Increment::new(rounding)?;
            let category = optional_id(rule, "category_id")
                .map(|id| {
                    categories
                        .get(&id)
                        .ok_or_else(|| Error::access("Salary rule category unavailable."))
                })
                .transpose()?;
            let effective = |key: &str| {
                if let Some(Value::Date(d)) = rule.get(key) {
                    Some(d.to_string())
                } else {
                    None
                }
            };
            let required = regular && matches!(rule.get("required_input"), Some(Value::Bool(true)));
            let source = match rule.get("formula") {
                Some(Value::Str(s)) => s.as_ref(),
                _ => "",
            };
            let local = if kind == "localization" {
                let data =
                    Value::List(Arc::clone(prepared.as_ref().ok_or_else(|| {
                        Error::invariant("Missing prepared payroll rows.")
                    })?));
                let result: Value = run
                    .call(tx, "_compute_payroll_rule", (code.to_owned(), data))
                    .await?;
                let Value::List(list) = result else {
                    return Err(Error::validation(
                        "A localized payroll rule must return one amount per contract.",
                    ));
                };
                if list.len() != members.len() {
                    return Err(Error::validation(
                        "A localized payroll rule returned an incorrect count.",
                    ));
                }
                list.iter()
                    .map(localized_amount)
                    .collect::<Result<Vec<_>>>()?
            } else {
                Vec::new()
            };
            let rule_id = id(rule, "id")?;
            let rule_name: Arc<str> = text(rule, "name")?.into();
            let rule_code: Arc<str> = code.into();
            let sequence = i32::try_from(id(rule, "sequence")?)
                .map_err(|_| Error::invariant("Invalid salary rule order."))?;
            let configured = number(rule, "amount")?;
            let fixed = if regular { configured } else { Decimal::ZERO };
            let rate = number(rule, "rate")?;
            let mut definition = json!({
                "base_code":base_code,"rate":rate.to_string(),"requires":optional_text(rule,"requires_codes"),"parameters":parameter_audit,
                "category":category, "effective_from":effective("effective_from"),
                "effective_to":effective("effective_to"), "kind":kind, "formula":source,
                "fixed":configured.to_string(), "required_input":required,
                "unrounded":fixed.to_string(), "rounding":rounding.to_string()
            });
            let fixed_snapshot =
                (kind == "fixed").then(|| Arc::<str>::from(definition.to_string()));
            let formula_amounts = if kind == "luau" {
                for person in &mut members {
                    person.ctx.net_so_far = person.net;
                    person.ctx.parameters.clone_from(&parameter_values);
                }
                let contexts = members.iter().map(|p| &p.ctx).collect::<Vec<_>>();
                formula_batch(source, &contexts)
                    .map_err(|e| Error::validation(format!("Salary rule {code}: {e}")))?
            } else {
                Vec::new()
            };
            for (index, person) in members.iter_mut().enumerate() {
                let contract_wage = if regular {
                    person.ctx.wage
                } else {
                    Decimal::ZERO
                };
                let raw = match kind {
                    "wage" => contract_wage,
                    "fixed" => fixed,
                    "input" => match person.ctx.inputs.get(code) {
                        Some(amount) => *amount,
                        None if !required => Decimal::ZERO,
                        None => {
                            return Err(Error::validation(format!(
                                "Missing required payroll input {code}."
                            )));
                        }
                    },
                    "luau" => formula_amounts[index],
                    "percentage" => {
                        let base = if base_code.is_empty() {
                            contract_wage
                        } else {
                            *person.ctx.results.get(base_code).ok_or_else(|| {
                                Error::validation(format!(
                                    "Missing percentage base {base_code} for {code}."
                                ))
                            })?
                        };
                        definition["base_amount"] = json!(base.to_string());
                        base.checked_mul(rate)
                            .and_then(|n| n.checked_div(Decimal::ONE_HUNDRED))
                            .ok_or_else(|| {
                                Error::validation(format!("Percentage overflow in rule {code}."))
                            })?
                    }
                    "localization" => {
                        if let Some(audit) = &local[index].1 {
                            definition["localized"] = audit.clone();
                        } else if let Some(object) = definition.as_object_mut() {
                            object.remove("localized");
                        }
                        local[index].0
                    }
                    _ => {
                        return Err(Error::validation(format!(
                            "Unknown payroll rule type {kind}."
                        )));
                    }
                };
                let amount = increment.quantize(raw, RoundingMode::HalfAwayFromZero)?;
                person.ctx.results.insert(code.into(), amount);
                if let Some(rows) = &mut prepared {
                    let Value::Map(row) = &mut Arc::make_mut(rows)[index] else {
                        return Err(Error::validation("Invalid prepared payroll row."));
                    };
                    let Some(Value::Map(results)) = Arc::make_mut(row).get_mut("results") else {
                        return Err(Error::validation("Missing prepared results dictionary."));
                    };
                    Arc::make_mut(results).insert(code.to_owned(), Value::str(amount.to_string()));
                }
                if let Some(category) = category {
                    let sum = person.ctx.categories.entry(category.clone()).or_default();
                    *sum = sum.checked_add(amount).ok_or_else(|| {
                        Error::validation("Salary category total exceeds decimal precision.")
                    })?;
                }
                if affects {
                    person.net = person.net.checked_add(amount).ok_or_else(|| {
                        Error::validation("Payroll net exceeds decimal precision.")
                    })?;
                }
                let snapshot = if let Some(snapshot) = &fixed_snapshot {
                    Arc::clone(snapshot)
                } else {
                    definition["unrounded"] = Json::String(raw.to_string());
                    Arc::from(definition.to_string())
                };
                person.lines.push(
                    RawVals::new()
                        .set_cell("company_id", Cell::Id(company))
                        .set_cell("rule_id", Cell::Id(rule_id))
                        .set_cell("name", Cell::Str(Arc::clone(&rule_name)))
                        .set_cell("code", Cell::Str(Arc::clone(&rule_code)))
                        .set_cell("sequence", Cell::Int(sequence))
                        .set_cell("affects_net", Cell::Bool(affects))
                        .set_cell("amount", Cell::Decimal(amount))
                        .set_cell("calculation", Cell::Str(snapshot)),
                );
            }
        }
        if count == 0 {
            return Err(Error::validation(
                "Every assigned salary structure must have at least one rule.",
            ));
        }
    }
    Ok(())
}
async fn persist(
    tx: &mut Transaction,
    run: &Records,
    header: &Row,
    pay: Vec<EmployeePay>,
) -> Result<()> {
    let env = run.env().without_default_overrides().sudo(true);
    let slip_model = env.records("hr.payslip")?;
    let line_model = env.records("hr.payslip.line")?;
    let company = id(header, "company_id")?;
    let employees = run
        .env()
        .records("hr.employee")?
        .browse(pay.iter().map(|p| p.employee).collect::<BTreeSet<_>>())?
        .read_with(tx, &["id", "name"], Load::Raw)
        .await?;
    let names = employees
        .iter()
        .map(|row| Ok((id(row, "id")?, text(row, "name")?)))
        .collect::<Result<BTreeMap<_, _>>>()?;
    let employees = pay.iter().map(|p| p.employee).collect();
    let revisions = crate::approval::revisions(
        tx,
        run.env(),
        company,
        date(header, "date_to")?.ymd().0,
        &employees,
    )
    .await?;
    let mut slip_rows = Vec::with_capacity(pay.len());
    let mut line_groups = Vec::with_capacity(pay.len());
    for p in pay {
        let name = names
            .get(&p.employee)
            .ok_or_else(|| Error::validation("An employee in the payroll is inaccessible."))?;
        let label = format!("{} · {name}", text(header, "name")?);
        let snapshot = json!({"contract_values":p.ctx.contract_values.iter().map(|(k,v)|(k,v.to_string())).collect::<BTreeMap<_,_>>(),"monthly_wage":p.monthly.to_string(),"period_wage":p.ctx.wage.to_string(),"scheduled_hours":p.ctx.scheduled_hours.to_string(),"scheduled_days":p.ctx.scheduled_days.to_string(),"worked_hours":p.ctx.worked_hours.to_string(),"worked_days":p.ctx.worked_days.to_string(),"leave_hours":p.ctx.leave_hours.to_string(),"unpaid_leave_hours":p.ctx.unpaid_leave_hours.to_string(),"inputs":p.ctx.inputs.iter().map(|(k,v)|(k,v.to_string())).collect::<BTreeMap<_,_>>()});
        slip_rows.push(
            RawVals::new()
                .set_cell("name", Cell::Str(label.into()))
                .set_cell("company_id", Cell::Id(company))
                .set_cell("run_id", Cell::Id(run.int()?))
                .set_cell("employee_id", Cell::Id(p.employee))
                .set_cell("contract_id", Cell::Id(p.contract))
                .set_cell("structure_id", Cell::Id(p.structure))
                .set_cell("date_from", Cell::Date(p.start))
                .set_cell("date_to", Cell::Date(p.end))
                .set_cell("pay_kind", Cell::Str(text(header, "kind")?.into()))
                .set_cell("state", Cell::Str("computed".into()))
                .set_cell(
                    "prior_payroll_revision",
                    Cell::Int(*revisions.get(&p.employee).unwrap_or(&0)),
                )
                .set_cell("net_amount", Cell::Decimal(p.net))
                .set_cell(
                    "calculation_context",
                    Cell::Str(snapshot.to_string().into()),
                ),
        );
        line_groups.push(p.lines);
    }
    let slips = slip_model.create(tx, slip_rows).await?;
    if slips.len() != line_groups.len() {
        return Err(Error::invariant(
            "Payroll creation returned an unexpected slip count.",
        ));
    }
    let mut batch = Vec::new();
    for (slip, lines) in slips.ids().into_iter().zip(line_groups) {
        for line in lines {
            batch.push(line.set_cell("slip_id", Cell::Id(slip)));
            if batch.len() == 1000 {
                line_model.create(tx, std::mem::take(&mut batch)).await?;
            }
        }
    }
    if !batch.is_empty() {
        line_model.create(tx, batch).await?;
    }
    Ok(())
}

#[methods(Run, addon = "hr_payroll")]
impl Run {
    #[compute(depends=["state"],depends_context=["uid","allowed_company_ids"])]
    async fn _approval_visible(
        this: &RecordSet<Run>,
        tx: &mut Transaction,
        out: &mut Assign<'_, Run>,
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
                Run::APPROVAL_VISIBLE,
                visible.binary_search(&id.get()).is_ok(),
            )?;
        }
        Ok(())
    }

    #[method]
    #[rpc(effect=read)]
    async fn action_approval_history(this: &RecordSet<Run>, tx: &mut Transaction) -> Result<Value> {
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

    /// Localizations can enrich each row with immutable inputs once for this structure.
    #[method]
    async fn _prepare_payroll_rule_rows(
        _this: &RecordSet<Run>,
        _tx: &mut Transaction,
        _codes: Vec<String>,
        rows: Value,
    ) -> Result<Value> {
        Ok(rows)
    }
    #[method]
    async fn _compute_payroll_rule(
        _this: &RecordSet<Run>,
        _tx: &mut Transaction,
        code: String,
        _rows: Value,
    ) -> Result<Value> {
        Err(Error::validation(format!(
            "No localization supports payroll rule {code}."
        )))
    }
    #[method(override)]
    async fn create(
        this: &RecordSet<Run>,
        tx: &mut Transaction,
        rows: Vec<RawVals>,
        sup: Super,
    ) -> Result<Records> {
        for row in &rows {
            managed(this.env(), row, true)?;
        }
        sup.call(tx, this.as_records(), (rows,)).await
    }
    #[method(override)]
    async fn write(
        this: &RecordSet<Run>,
        tx: &mut Transaction,
        vals: RawVals,
        sup: Super,
    ) -> Result<()> {
        if !tx.extension::<Workflow>().0 {
            managed(this.env(), &vals, false)?;
            if vals.contains("company_id") {
                return Err(Error::validation(
                    "The payroll batch company is fixed at creation.",
                ));
            }
            if [
                "name",
                "date_from",
                "date_to",
                "structure_id",
                "employee_ids",
                "kind",
                "input_ids",
            ]
            .iter()
            .any(|k| vals.contains(k) || vals.commands(k).is_some())
            {
                for run in this.as_records().iter() {
                    require_draft(tx, &run).await?;
                }
            }
        }
        sup.call(tx, this.as_records(), (vals,)).await
    }
    #[method(override)]
    async fn unlink(this: &RecordSet<Run>, tx: &mut Transaction, sup: Super) -> Result<()> {
        for run in this.as_records().iter() {
            require_draft(tx, &run).await?;
        }
        sup.call(tx, this.as_records(), ()).await
    }
    #[method]
    #[rpc(effect=write)]
    async fn action_compute(this: &RecordSet<Run>, tx: &mut Transaction) -> Result<()> {
        let run = this.as_records();
        require_role(tx, this.env(), "hr_payroll.group_payroll_user").await?;
        locked(tx, run).await?;
        match state(tx, run).await?.as_ref() {
            "computed" => return Ok(()),
            "draft" => {}
            _ => return Err(Error::validation("Only draft batches can be calculated.")),
        }
        let header = run
            .read_with(
                tx,
                &[
                    "name",
                    "company_id",
                    "date_from",
                    "date_to",
                    "structure_id",
                    "kind",
                ],
                Load::Raw,
            )
            .await?
            .pop()
            .ok_or_else(|| Error::invariant("Payroll batch not found."))?;
        let mut pay = load_contracts(tx, run, &header).await?;
        calculate(tx, run, &header, &mut pay).await?;
        tx.savepoint(async |tx| {
            tx.extension::<Workflow>().0 = true;
            let result = persist(tx, run, &header, pay).await;
            tx.extension::<Workflow>().0 = false;
            result?;
            transition(tx, run, "computed").await?;
            if this.env().registry().model("approval.workflow").is_some() {
                let id = run.int()?;
                let _: bool = this
                    .env()
                    .records("approval.request.view")?
                    .call(
                        tx,
                        "_native_submit",
                        (
                            run.model_name().to_owned(),
                            id,
                            format!("Payroll batch #{id}"),
                            "hr_payroll.group_payroll_manager".to_owned(),
                            0_i64,
                        ),
                    )
                    .await?;
            }
            Ok(())
        })
        .await
    }
    #[method]
    #[rpc(effect=write)]
    async fn action_reset(this: &RecordSet<Run>, tx: &mut Transaction) -> Result<()> {
        tx.savepoint(async |tx| reset_batch(this.as_records(), tx, true).await)
            .await
    }
    #[method]
    #[rpc(effect=write)]
    async fn action_approve(this: &RecordSet<Run>, tx: &mut Transaction) -> Result<()> {
        let run = this.as_records();
        require_role(tx, this.env(), "hr_payroll.group_payroll_manager").await?;
        if this.env().registry().model("approval.workflow").is_some()
            && this
                .env()
                .records("approval.request.view")?
                .call::<_, bool>(
                    tx,
                    "_native_decide",
                    (run.model_name().to_owned(), run.int()?, true, String::new()),
                )
                .await?
        {
            return Ok(());
        }
        run.call(tx, "_approve_computed", ()).await
    }
    #[method]
    async fn _approval_apply(
        this: &RecordSet<Run>,
        tx: &mut Transaction,
        step: i64,
        approve: bool,
        _reason: String,
    ) -> Result<()> {
        if step != 1 {
            return Err(Error::validation("Invalid payroll review stage."));
        }
        let run = this.as_records();
        require_role(tx, this.env(), "hr_payroll.group_payroll_manager").await?;
        locked(tx, run).await?;
        if state(tx, run).await?.as_ref() != "computed" {
            return Err(Error::validation("Compute payroll before review."));
        }
        if approve {
            run.call(tx, "_approve_computed", ()).await
        } else {
            reset_batch(run, tx, false).await
        }
    }
    // Both the inbox and the batch form use this transition and all localization hooks.
    #[method]
    async fn _approve_computed(this: &RecordSet<Run>, tx: &mut Transaction) -> Result<()> {
        let run = this.as_records();
        require_role(tx, this.env(), "hr_payroll.group_payroll_manager").await?;
        locked(tx, run).await?;
        match state(tx, run).await?.as_ref() {
            "approved" => return Ok(()),
            "computed" => {}
            _ => return Err(Error::validation("Compute payroll before approving.")),
        }
        let slips = run.related(tx, "slip_ids").await?;
        if slips.is_empty() {
            return Err(Error::validation("An empty payroll cannot be approved."));
        }
        let company = run.related(tx, "company_id").await?.int()?;
        let Cell::Date(period_end) = run.cell(tx, "date_to").await? else {
            return Err(Error::invariant("Missing period end."));
        };
        // The revision claim and publication are atomic even for an addon which handles the
        // validation error and later commits other work in the same transaction.
        tx.savepoint(async |tx| {
            crate::approval::approve(tx, this.env(), company, period_end.ymd().0, &slips).await?;
            let elevated = slips.with_env(this.env().without_default_overrides().sudo(true));
            tx.extension::<Workflow>().0 = true;
            let result = elevated
                .write(
                    tx,
                    RawVals::new().set_cell("state", Cell::Str("approved".into())),
                )
                .await;
            tx.extension::<Workflow>().0 = false;
            result?;
            transition(tx, run, "approved").await
        })
        .await
    }
}
#[methods(Input, addon = "hr_payroll")]
impl Input {
    #[method(override)]
    async fn create(
        this: &RecordSet<Input>,
        tx: &mut Transaction,
        rows: Vec<RawVals>,
        sup: Super,
    ) -> Result<Records> {
        let records: Records = sup.call(tx, this.as_records(), (rows,)).await?;
        for run in records.related(tx, "run_id").await?.iter() {
            require_draft(tx, &run).await?;
        }
        Ok(records)
    }
    #[method(override)]
    async fn write(
        this: &RecordSet<Input>,
        tx: &mut Transaction,
        vals: RawVals,
        sup: Super,
    ) -> Result<()> {
        if vals.contains("run_id") || vals.contains("company_id") {
            return Err(Error::validation(
                "A payroll input belongs to its original batch and company.",
            ));
        }
        for run in this.as_records().related(tx, "run_id").await?.iter() {
            require_draft(tx, &run).await?;
        }
        sup.call(tx, this.as_records(), (vals,)).await
    }
    #[method(override)]
    async fn unlink(this: &RecordSet<Input>, tx: &mut Transaction, sup: Super) -> Result<()> {
        for run in this.as_records().related(tx, "run_id").await?.iter() {
            require_draft(tx, &run).await?;
        }
        sup.call(tx, this.as_records(), ()).await
    }
}
fn generated(tx: &mut Transaction) -> Result<()> {
    if tx.extension::<Workflow>().0 {
        Ok(())
    } else {
        Err(Error::validation(
            "Payslips and their lines are maintained by the payroll batch workflow.",
        ))
    }
}
macro_rules! protect_results {
    ($model:ident) => {
        #[methods($model, addon = "hr_payroll")]
        impl $model {
            #[method(override)]
            async fn create(
                this: &RecordSet<$model>,
                tx: &mut Transaction,
                rows: Vec<RawVals>,
                sup: Super,
            ) -> Result<Records> {
                generated(tx)?;
                sup.call(tx, this.as_records(), (rows,)).await
            }
            #[method(override)]
            async fn write(
                this: &RecordSet<$model>,
                tx: &mut Transaction,
                vals: RawVals,
                sup: Super,
            ) -> Result<()> {
                generated(tx)?;
                sup.call(tx, this.as_records(), (vals,)).await
            }
            #[method(override)]
            async fn unlink(
                this: &RecordSet<$model>,
                tx: &mut Transaction,
                sup: Super,
            ) -> Result<()> {
                generated(tx)?;
                sup.call(tx, this.as_records(), ()).await
            }
        }
    };
}
protect_results!(Slip);
protect_results!(Line);

async fn reset_batch(run: &Records, tx: &mut Transaction, withdraw: bool) -> Result<()> {
    require_role(tx, run.env(), "hr_payroll.group_payroll_user").await?;
    locked(tx, run).await?;
    match state(tx, run).await?.as_ref() {
        "draft" => return Ok(()),
        "computed" => {}
        _ => {
            return Err(Error::validation(
                "Approved payroll is immutable. Use an adjustment batch.",
            ));
        }
    }
    if withdraw && run.env().registry().model("approval.workflow").is_some() {
        let _: bool = run
            .env()
            .records("approval.request.view")?
            .call(
                tx,
                "_native_cancel",
                (
                    run.model_name().to_owned(),
                    run.int()?,
                    "Payroll returned to draft".to_owned(),
                ),
            )
            .await?;
    }
    let slips = run.related(tx, "slip_ids").await?;
    let elevated = slips.with_env(run.env().without_default_overrides().sudo(true));
    tx.extension::<Workflow>().0 = true;
    let result = elevated.unlink(tx).await;
    tx.extension::<Workflow>().0 = false;
    result?;
    transition(tx, run, "draft").await
}
