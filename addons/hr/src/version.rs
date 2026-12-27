// SPDX-License-Identifier: MIT OR Apache-2.0
//! `hr.employee.version`: contract and employment history records for an employee.

use erp_sdk::Load;
use erp_sdk::prelude::*;
use erp_sdk::serde_json::json;

use crate::employee::HrEmployee;

/// `hr.employee.version`: a dated employment / contract record for an employee.
#[model(
    name = "hr.employee.version",
    description = "Employment Contract History",
    order = "date_start desc, id desc",
    company_access = direct(field = "company_id", branch = "exact", empty = "deny")
)]
pub struct HrEmployeeVersion {
    /// Contract or version reference.
    #[field(char, required = true, string = "Contract Reference")]
    pub name: Option<Arc<str>>,
    /// Owning employee.
    #[field(
        many2one,
        comodel = "hr.employee",
        required = true,
        ondelete = "cascade",
        index = true,
        string = "Employee"
    )]
    pub employee_id: Option<RecId>,
    /// Company of the employee: always the employee's, so a wage row is never visible to an
    /// officer of another company.
    #[field(
        many2one,
        comodel = "res.company",
        related = "employee_id.company_id",
        readonly,
        store = true,
        index = true,
        string = "Company"
    )]
    pub company_id: Option<RecId>,
    /// Department during this contract period.
    #[field(
        many2one,
        comodel = "hr.department",
        ondelete = "set null",
        string = "Department"
    )]
    pub department_id: Option<RecId>,
    /// Job position during this contract period.
    #[field(
        many2one,
        comodel = "hr.job",
        ondelete = "set null",
        string = "Job Position"
    )]
    pub job_id: Option<RecId>,
    /// Employment type during this contract period.
    #[field(
        many2one,
        comodel = "hr.employee.type",
        ondelete = "set null",
        string = "Employee Type"
    )]
    pub employee_type_id: Option<RecId>,
    /// Working schedule.
    #[field(
        many2one,
        comodel = "hr.work.schedule",
        ondelete = "set null",
        string = "Working Schedule"
    )]
    pub work_schedule_id: Option<RecId>,
    /// Contract start date.
    #[field(date, required = true, string = "Start Date")]
    pub date_start: Option<Date>,
    /// Contract end date (blank = ongoing / open-ended).
    #[field(date, string = "End Date")]
    pub date_end: Option<Date>,
    /// Company currency.
    #[field(
        many2one,
        comodel = "res.currency",
        related = "company_id.currency_id",
        store = true,
        string = "Currency"
    )]
    pub currency_id: Option<RecId>,
    /// Monthly gross wage.
    #[field(
        monetary,
        currency_field = "currency_id",
        groups = "hr.group_hr_compensation",
        encrypted_if_keyed = true,
        string = "Monthly Wage"
    )]
    pub wage: Decimal,
    /// Lifecycle status of the contract record.
    #[field(
        selection,
        selection = [
            ("draft", "New"),
            ("running", "Running"),
            ("expired", "Expired"),
            ("cancelled", "Cancelled"),
        ],
        default = "running",
        required = true,
        string = "Status"
    )]
    pub state: Option<Arc<str>>,
    /// Additional contract notes.
    #[field(text, string = "Notes")]
    pub notes: Option<Arc<str>>,
    /// The departure date that ended or cancelled this contract; restoring the employee undoes it.
    #[field(date, copy = false, readonly = true, string = "Closed by Departure")]
    pub closed_by_departure: Option<Date>,
    /// The end date before the departure (blank = the contract was open).
    #[field(
        date,
        copy = false,
        readonly = true,
        string = "End Date Before Departure"
    )]
    pub end_before_departure: Option<Date>,
}

/// A contract that counts for the employee: running or expired, not a draft or cancelled one.
#[derive(Clone, Copy)]
pub(crate) struct Contract {
    pub id: i64,
    employee: i64,
    pub start: Date,
    pub end: Option<Date>,
}

/// The contract of each employee that is in force today, else the next one, else the last one.
pub(crate) async fn current_contracts(
    tx: &mut Transaction,
    employees: &RecordSet<HrEmployee>,
) -> Result<Vec<Option<Contract>>> {
    let today = employees.env().context_today()?;
    let ids: Vec<i64> = employees
        .as_records()
        .rec_ids()
        .iter()
        .map(|id| id.get())
        .collect();
    let mut contracts = Vec::new();
    // the latest start comes first
    for row in employees
        .env()
        .records("hr.employee.version")?
        .search(
            tx,
            &Domain::from_json(&json!([
                ["employee_id", "in", ids],
                ["state", "in", ["running", "expired"]]
            ]))?,
        )
        .await?
        .read_with(
            tx,
            &["id", "employee_id", "date_start", "date_end"],
            Load::Raw,
        )
        .await?
    {
        if let (Some(Value::Int(id)), Some(Value::Int(employee)), Some(Value::Date(start))) =
            (row.get("id"), row.get("employee_id"), row.get("date_start"))
        {
            contracts.push(Contract {
                id: *id,
                employee: *employee,
                start: *start,
                end: match row.get("date_end") {
                    Some(Value::Date(end)) => Some(*end),
                    _ => None,
                },
            });
        }
    }
    Ok(ids
        .iter()
        .map(|id| {
            let own = || contracts.iter().filter(|contract| contract.employee == *id);
            own()
                .find(|c| c.start <= today && c.end.is_none_or(|end| end >= today))
                .or_else(|| own().rfind(|c| c.start > today))
                .or_else(|| own().next())
                .copied()
        })
        .collect())
}

fn is_after(day: &Cell, other: &Cell) -> bool {
    matches!((day, other), (Cell::Date(day), Cell::Date(other)) if day > other)
}

fn contract_name(name: Cell) -> String {
    match name {
        Cell::Str(name) => name.to_string(),
        _ => String::new(),
    }
}

/// End the contracts of `employee` on `last_day` and cancel the ones that start later, as the
/// caller. Returns one phrase per changed contract.
pub(crate) async fn close_contracts(
    tx: &mut Transaction,
    employee: &Records,
    last_day: Date,
) -> Result<Vec<String>> {
    let contracts = employee
        .env()
        .records("hr.employee.version")?
        .search(
            tx,
            &Domain::from_json(&json!([
                ["employee_id", "=", employee.int()?],
                ["state", "in", ["running", "expired"]],
                "|",
                ["date_end", "=", false],
                ["date_end", ">", last_day.to_string()]
            ]))?,
        )
        .await?;
    let mut changes = Vec::new();
    for contract in contracts.iter() {
        let name = contract_name(contract.cell(tx, "name").await?);
        let mut vals = RawVals::new()
            .set_cell("closed_by_departure", Cell::Date(last_day))
            .set_cell("end_before_departure", contract.cell(tx, "date_end").await?);
        let start = contract.cell(tx, "date_start").await?;
        if is_after(&start, &Cell::Date(last_day)) {
            vals = vals.set_cell("state", Cell::Str("cancelled".into()));
            changes.push(format!("{name} is cancelled"));
        } else {
            vals = vals.set_cell("date_end", Cell::Date(last_day));
            changes.push(format!("{name} ends on {last_day}"));
        }
        contract.write(tx, vals).await?;
    }
    Ok(changes)
}

/// Undo [`close_contracts`]. A contract that HR changed since then keeps its new end date or
/// status. Returns the names of the reopened contracts.
pub(crate) async fn reopen_contracts(
    tx: &mut Transaction,
    employees: &Records,
) -> Result<Vec<String>> {
    let contracts = employees
        .env()
        .records("hr.employee.version")?
        .search(
            tx,
            &Domain::from_json(&json!([
                ["employee_id", "in", employees.ids()],
                ["closed_by_departure", "!=", false]
            ]))?,
        )
        .await?;
    let mut reopened = Vec::new();
    for contract in contracts.iter() {
        let left = contract.cell(tx, "closed_by_departure").await?;
        let mut vals = RawVals::new()
            .set_cell("closed_by_departure", Cell::Null)
            .set_cell("end_before_departure", Cell::Null);
        let start = contract.cell(tx, "date_start").await?;
        let undone = if is_after(&start, &left) {
            let cancelled = contract.cell(tx, "state").await? == Cell::Str("cancelled".into());
            if cancelled {
                vals = vals.set_cell("state", Cell::Str("running".into()));
            }
            cancelled
        } else {
            let ended = contract.cell(tx, "date_end").await? == left;
            if ended {
                let before = contract.cell(tx, "end_before_departure").await?;
                vals = vals.set_cell("date_end", before);
            }
            ended
        };
        if undone {
            reopened.push(contract_name(contract.cell(tx, "name").await?));
        }
        contract.write(tx, vals).await?;
    }
    Ok(reopened)
}

#[methods(HrEmployeeVersion, addon = "hr")]
impl HrEmployeeVersion {
    #[constrains("date_start", "date_end")]
    async fn _check_dates(this: &RecordSet<HrEmployeeVersion>, tx: &mut Transaction) -> Result<()> {
        let starts = this.mapped(tx, HrEmployeeVersion::DATE_START).await?;
        let ends = this.mapped(tx, HrEmployeeVersion::DATE_END).await?;
        for (start_opt, end_opt) in starts.into_iter().zip(ends) {
            if let (Some(start), Some(end)) = (start_opt, end_opt)
                && end < start
            {
                return Err(Error::validation(
                    "Contract end date cannot be earlier than start date.",
                ));
            }
        }
        Ok(())
    }
}
