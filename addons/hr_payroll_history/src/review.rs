// SPDX-License-Identifier: MIT OR Apache-2.0
//! A review records a signed decision separately from the immutable imported amounts.
use super::Slip;
use erp_sdk::{Load, Operation, prelude::*};
use std::collections::{BTreeMap, BTreeSet};

#[model(name="hr.payroll.history.tax.review",description="Historical payslip tax basis review",
    rec_name="approval_reference",order="payroll_revision desc,id desc",company_access=parent(edge="slip_id"),
    constraints=[
        ("_next_decision","UNIQUE NULLS NOT DISTINCT (slip_id,supersedes_id)","The tax basis has already been reviewed. Select the latest decision to make a correction."),
        ("_reference","UNIQUE(slip_id,approval_reference)","This approval reference has already been used for this payslip.")
    ])]
pub struct Review {
    #[field(
        many2one,
        comodel = "hr.payroll.history.slip",
        required,
        index,
        ondelete = "restrict",
        string = "Historical payslip"
    )]
    slip_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "hr.payroll.history.tax.review",
        ondelete = "restrict",
        string = "Supersedes"
    )]
    supersedes_id: Option<RecId>,
    #[field(text, required, string = "Approval reference")]
    approval_reference: Option<Arc<str>>,
    #[field(
        float,
        digits = 0,
        required,
        string = "Taxable gross",
        encrypted_if_keyed = true,
        vault = "hr_payroll.payroll"
    )]
    taxable_gross: Decimal,
    #[field(
        float,
        digits = 0,
        required,
        string = "Tax withheld",
        encrypted_if_keyed = true,
        vault = "hr_payroll.payroll"
    )]
    tax_withheld: Decimal,
    #[field(
        float,
        digits = 0,
        required,
        string = "Employee pension deduction",
        encrypted_if_keyed = true,
        vault = "hr_payroll.payroll"
    )]
    pension_deduction: Decimal,
    #[field(
        float,
        digits = 0,
        required,
        string = "Eligible religious contribution",
        encrypted_if_keyed = true,
        vault = "hr_payroll.payroll"
    )]
    religious_deduction: Decimal,
    #[field(integer, readonly, required, copy = false, string = "Payroll revision")]
    payroll_revision: i32,
}

fn number(row: &BTreeMap<String, Value>, field: &str) -> Result<i64> {
    match row.get(field) {
        Some(Value::Int(n)) => Ok(*n),
        _ => Err(Error::validation(format!(
            "The historical payslip is missing {field}."
        ))),
    }
}

#[methods(Review, addon = "hr_payroll_history")]
impl Review {
    #[method(override)]
    async fn create(
        this: &RecordSet<Review>,
        tx: &mut Transaction,
        mut rows: Vec<RawVals>,
        sup: Super,
    ) -> Result<Records> {
        let records = this.as_records();
        records.check_access(tx, Operation::Create).await?;
        let mut slip_ids = BTreeSet::new();
        for row in &rows {
            let Some(Cell::Id(slip)) = row.get("slip_id") else {
                return Err(Error::validation("Select a historical payslip."));
            };
            if !slip_ids.insert(*slip) {
                return Err(Error::validation(
                    "A payslip can receive only one decision per submission.",
                ));
            }
            if row.contains("payroll_revision")
                || row.contains("create_uid")
                || row.contains("create_date")
            {
                return Err(Error::validation(
                    "The payroll revision and approval audit are assigned by the server.",
                ));
            }
            if !matches!(row.get("approval_reference"), Some(Cell::Str(s)) if !s.trim().is_empty())
            {
                return Err(Error::validation(
                    "Enter the documented approval reference.",
                ));
            }
            for field in [
                "taxable_gross",
                "tax_withheld",
                "pension_deduction",
                "religious_deduction",
            ] {
                if !matches!(
                    row.get(field),
                    Some(Cell::Decimal(_) | Cell::Int(_) | Cell::Float(_))
                ) {
                    return Err(Error::validation(format!(
                        "Enter {field} explicitly, including zero."
                    )));
                }
            }
        }
        let slips = this
            .env()
            .records("hr.payroll.history.slip")?
            .browse(slip_ids.iter().copied())?;
        slips.check_access(tx, Operation::Read).await?;
        slips.lock_for_update(tx, true).await?;
        let mut basis = BTreeMap::new();
        let mut groups = BTreeMap::<(i64, i32), BTreeSet<i64>>::new();
        for slip in slips
            .read_with(
                tx,
                &[
                    "id",
                    "company_id",
                    "employee_id",
                    "date_to",
                    "state",
                    "tax_totals_verified",
                ],
                Load::Raw,
            )
            .await?
        {
            if !matches!(slip.get("state"),Some(Value::Str(s)) if matches!(s.as_ref(),"paid"|"done"))
                || matches!(slip.get("tax_totals_verified"), Some(Value::Bool(true)))
            {
                return Err(Error::validation(
                    "Select a finalized historical payslip whose source tax basis was unverified.",
                ));
            }
            let Some(Value::Date(day)) = slip.get("date_to") else {
                return Err(Error::validation("Missing historical payslip date."));
            };
            let key = (number(&slip, "company_id")?, day.ymd().0);
            let employee = number(&slip, "employee_id")?;
            groups.entry(key).or_default().insert(employee);
            basis.insert(number(&slip, "id")?, (key, employee));
        }
        let previous = records
            .search(
                tx,
                &Domain::condition(
                    "slip_id",
                    Operator::In,
                    slip_ids.into_iter().collect::<Vec<_>>(),
                )?,
            )
            .await?
            .read_with(tx, &["id", "slip_id", "payroll_revision"], Load::Raw)
            .await?;
        let mut latest = BTreeMap::new();
        for row in previous {
            let decision = (number(&row, "payroll_revision")?, number(&row, "id")?);
            latest
                .entry(number(&row, "slip_id")?)
                .and_modify(|v: &mut (i64, i64)| *v = (*v).max(decision))
                .or_insert(decision);
        }
        for row in &mut rows {
            let Some(Cell::Id(slip)) = row.get("slip_id") else {
                return Err(Error::invariant("Missing review payslip."));
            };
            let prior = latest.get(slip).map(|v| v.1);
            let given = match row.get("supersedes_id") {
                None | Some(Cell::Null) => None,
                Some(Cell::Id(id)) => Some(*id),
                _ => return Err(Error::validation("Invalid superseded review.")),
            };
            if prior != given {
                return Err(Error::validation(
                    "Select the most recent review of this payslip to supersede it.",
                ));
            }
            row.insert("supersedes_id".into(), prior.map_or(Cell::Null, Cell::Id));
        }
        let mut revisions = BTreeMap::new();
        for ((company, year), members) in groups {
            let people = members.into_iter().collect::<Vec<_>>();
            let values: Vec<i32> = this
                .env()
                .records("hr.payroll.employee.year")?
                .call(
                    tx,
                    "_advance_tax_basis_revision",
                    (company, year, people.clone()),
                )
                .await?;
            for (employee, revision) in people.into_iter().zip(values) {
                revisions.insert(((company, year), employee), revision);
            }
        }
        for row in &mut rows {
            let Some(Cell::Id(slip)) = row.get("slip_id") else {
                return Err(Error::invariant("Missing review payslip."));
            };
            let revision = basis
                .get(slip)
                .and_then(|key| revisions.get(key))
                .ok_or_else(|| {
                    Error::invariant("Missing payroll revision for historical payslip.")
                })?;
            row.insert("payroll_revision".into(), Cell::Int(*revision));
        }
        sup.call(tx, records, (rows,)).await
    }

    #[method]
    #[rpc(effect=read)]
    async fn action_finish_review(this: &RecordSet<Review>, tx: &mut Transaction) -> Result<Value> {
        let review = this.as_records();
        review.int()?;
        review.check_access(tx, Operation::Read).await?;
        Ok(Value::Map(
            erp_sdk::ValueMap::from([("type".into(), Value::str("ir.actions.act_window_close"))])
                .into(),
        ))
    }
}

#[methods(Slip, addon = "hr_payroll_history")]
impl Slip {
    /// A finalized slip changes the prior tax basis of its employee, so batches that were
    /// computed without it have to be computed again before they are approved.
    #[method(override)]
    async fn create(
        this: &RecordSet<Slip>,
        tx: &mut Transaction,
        rows: Vec<RawVals>,
        sup: Super,
    ) -> Result<Records> {
        let created: Records = sup.call(tx, this.as_records(), (rows,)).await?;
        let mut groups = BTreeMap::<(i64, i32), BTreeSet<i64>>::new();
        for slip in created
            .read_with(
                tx,
                &["company_id", "employee_id", "date_to", "state"],
                Load::Raw,
            )
            .await?
        {
            let (Some(Value::Str(state)), Some(Value::Date(day)), Some(Value::Int(employee))) = (
                slip.get("state"),
                slip.get("date_to"),
                slip.get("employee_id"),
            ) else {
                continue;
            };
            if matches!(state.as_ref(), "paid" | "done") {
                groups
                    .entry((number(&slip, "company_id")?, day.ymd().0))
                    .or_default()
                    .insert(*employee);
            }
        }
        for ((company, year), employees) in groups {
            let employees = employees.into_iter().collect::<Vec<_>>();
            let _: Vec<i32> = this
                .env()
                .records("hr.payroll.employee.year")?
                .call(
                    tx,
                    "_advance_tax_basis_revision",
                    (company, year, employees),
                )
                .await?;
        }
        Ok(created)
    }

    #[method]
    #[rpc(effect=read)]
    async fn action_review_tax_basis(
        this: &RecordSet<Slip>,
        tx: &mut Transaction,
    ) -> Result<Value> {
        let slip = this.as_records();
        slip.check_access(tx, Operation::Read).await?;
        let reviews = this.env().records("hr.payroll.history.tax.review")?;
        reviews.check_access(tx, Operation::Create).await?;
        let id = slip.int()?;
        let mut context = erp_sdk::ValueMap::from([("default_slip_id".into(), Value::Int(id))]);
        let prior = reviews
            .search(tx, &Domain::condition("slip_id", Operator::Eq, id)?)
            .await?;
        if let Some(last) = prior.ids().first() {
            context.insert("default_supersedes_id".into(), Value::Int(*last));
        }
        Ok(Value::Map(
            erp_sdk::ValueMap::from([
                ("type".into(), Value::str("ir.actions.act_window")),
                ("name".into(), Value::str("Review historical tax basis")),
                (
                    "res_model".into(),
                    Value::str("hr.payroll.history.tax.review"),
                ),
                ("target".into(), Value::str("new")),
                (
                    "views".into(),
                    Value::list([Value::list([Value::False, Value::str("form")])]),
                ),
                ("context".into(), Value::Map(context.into())),
            ])
            .into(),
        ))
    }
}
