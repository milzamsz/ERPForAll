// SPDX-License-Identifier: MIT OR Apache-2.0
//! Lock the source before authorizing a transition, including child edits through JSON-2.
use crate::{Advance, Expense, Settlement, Split, accounting};
use erp_addon_hr::employee::{ReviewKind, reviewer_for};
use erp_sdk::{Operation, PrincipalKind, ValueMap, prelude::*};
const MANAGED: &[&str] = &[
    "state",
    "move_id",
    "approved_by",
    "posted_by",
    "reversal_id",
    "booked_cost",
    "submitted_amount",
    "has_approval",
    "booked_tax",
    "payable_line_id",
    "asset_line_id",
    "exchange_factor",
    "settlement_ids",
    "expense_ids",
    "company_currency_id",
    "department_id",
];
#[derive(Default)]
struct Updating(bool);

pub(crate) async fn locked(tx: &mut Transaction, record: &Records) -> Result<()> {
    record
        .ensure_one()?
        .check_access(tx, Operation::Write)
        .await?;
    record.lock_for_update(tx, true).await
}
pub(crate) async fn finance(tx: &mut Transaction, env: &Env) -> Result<()> {
    if !env.su() && !tx.has_group(env, "account.group_account_user").await? {
        return Err(Error::access("An accountant must perform this action."));
    }
    Ok(())
}
pub(crate) async fn get_state(tx: &mut Transaction, r: &Records) -> Result<Arc<str>> {
    match r.cell(tx, "state").await? {
        Cell::Str(s) => Ok(s),
        _ => Err(Error::invariant("Missing expense workflow state.")),
    }
}
pub(crate) async fn update(tx: &mut Transaction, r: &Records, vals: RawVals) -> Result<()> {
    tx.extension::<Updating>().0 = true;
    let result = r
        .with_env(r.env().without_default_overrides().sudo(true))
        .write(tx, vals)
        .await;
    tx.extension::<Updating>().0 = false;
    result
}
fn protected(env: &Env, vals: &RawVals, creating: bool) -> Result<()> {
    for key in MANAGED {
        if creating
            && *key == "state"
            && vals
                .get(key)
                .is_some_and(|v| *v == Cell::Str("draft".into()))
            && env.context().get("default_state").is_none()
        {
            continue;
        }
        if vals.contains(key)
            || vals.commands(key).is_some()
            || creating && env.context().get(&format!("default_{key}")).is_some()
        {
            return Err(Error::validation(format!(
                "Use the expense workflow to change {key}."
            )));
        }
    }
    Ok(())
}
/// A change to HR employment must never move an existing financial source to another company.
async fn capture_company(
    tx: &mut Transaction,
    target: &Records,
    rows: &mut [RawVals],
) -> Result<()> {
    for vals in rows {
        let employee_id = match vals.get("employee_id") {
            Some(Cell::Id(id)) => *id,
            _ => {
                let defaults: ValueMap = target
                    .call(tx, "default_get", (vec!["employee_id".to_string()],))
                    .await?;
                match defaults.get("employee_id") {
                    Some(Value::Int(id)) => *id,
                    _ => {
                        return Err(Error::validation(
                            "Choose an employee in the active company.",
                        ));
                    }
                }
            }
        };
        let person = target.env().records("hr.employee")?.browse([employee_id])?;
        person.check_access(tx, Operation::Read).await?;
        let company = person.cell(tx, "company_id").await?;
        if let Some(given) = vals.get("company_id")
            && given != &company
        {
            return Err(Error::validation("Choose the employee's company."));
        }
        vals.insert("employee_id".into(), Cell::Id(employee_id));
        vals.insert("company_id".into(), company);
    }
    Ok(())
}
async fn employee_user(tx: &mut Transaction, r: &Records) -> Result<Cell> {
    r.related(tx, "employee_id")
        .await?
        .cell(tx, "user_id")
        .await
}
async fn owner(tx: &mut Transaction, r: &Records) -> Result<()> {
    if !r.env().su() && employee_user(tx, r).await? != Cell::Id(r.env().uid()) {
        return Err(Error::access(
            "Only the claimant can edit or submit this expense.",
        ));
    }
    Ok(())
}
async fn reviewer(tx: &mut Transaction, r: &Records) -> Result<()> {
    if r.env().su() && r.env().principal().kind() == PrincipalKind::System {
        return Ok(());
    }
    let uid = r.env().uid();
    let employee = r.related(tx, "employee_id").await?.int()?;
    let company = r.related(tx, "company_id").await?.int()?;
    if employee_user(tx, r).await? == Cell::Id(uid)
        || reviewer_for(tx, employee, company, ReviewKind::Expense).await? != Some(uid)
    {
        return Err(Error::access(
            "Only the employee's assigned reviewer can review this expense.",
        ));
    }
    Ok(())
}
async fn draft(tx: &mut Transaction, r: &Records) -> Result<()> {
    if get_state(tx, r).await?.as_ref() != "draft" {
        return Err(Error::user(
            "Return this record to Draft before editing it.",
        ));
    }
    Ok(())
}
/// A decision or a journal needs its document. Only a draft that was never submitted may go.
async fn deletable(tx: &mut Transaction, records: &Records) -> Result<()> {
    records.check_access(tx, Operation::Unlink).await?;
    records.lock_for_update(tx, true).await?;
    for r in records.iter() {
        if get_state(tx, &r).await?.as_ref() != "draft" {
            return Err(Error::user(
                "Only a draft that was never submitted can be deleted. Withdraw or reverse this record instead.",
            ));
        }
    }
    let reviewed = tx
        .query(
            "SELECT 1 FROM ir_approval_request
             WHERE target_model=$1 AND document_id=ANY($2::bigint[]) LIMIT 1",
            &[&records.model_name(), &records.ids()],
        )
        .await?;
    if !reviewed.is_empty() {
        return Err(Error::user(
            "This draft was submitted before and keeps its approval history, so it cannot be deleted.",
        ));
    }
    Ok(())
}

#[methods(Expense, addon = "hr_expense")]
impl Expense {
    #[constrains("analytic_distribution", "date", "company_id")]
    async fn _check_analytic_distribution(
        this: &RecordSet<Expense>,
        tx: &mut Transaction,
    ) -> Result<()> {
        for row in this.as_records().iter() {
            if matches!(row.cell(tx, "analytic_distribution").await?, Cell::Json(_)) {
                let company = row.related(tx, "company_id").await?.int()?;
                let Cell::Date(date) = row.cell(tx, "date").await? else {
                    return Err(Error::validation("Choose an expense date."));
                };
                erp_addon_analytic::dimensions::validate_record(
                    tx,
                    &row,
                    company,
                    date,
                    erp_addon_analytic::dimensions::Usage::Expense,
                )
                .await?;
            }
        }
        Ok(())
    }

    /// Canonical source dimensions for an authorized commercial rebill, including historical cost splits.
    #[method]
    async fn _billing_analytics(
        this: &RecordSet<Expense>,
        tx: &mut Transaction,
    ) -> Result<RawVals> {
        let row = this.ensure_one()?.as_records();
        let explicit = row.cell(tx, "analytic_distribution").await?;
        if matches!(explicit, Cell::Json(_)) {
            return Ok(RawVals::new().set_cell("analytic_distribution", explicit));
        }
        let splits = row.related(tx, "split_ids").await?;
        if splits.is_empty() {
            return Ok(
                RawVals::new().set_cell("analytic_account_id", row.cell(tx, "center_id").await?)
            );
        }
        let mut distribution = erp_sdk::serde_json::Map::new();
        for (center, percent) in accounting::distribution(tx, row).await? {
            if let Some(id) = center {
                let percentage = percent
                    .to_string()
                    .parse()
                    .map_err(|_| Error::invariant("Invalid stored analytic percentage."))?;
                distribution.insert(
                    id.to_string(),
                    erp_sdk::serde_json::Value::Number(percentage),
                );
            }
        }
        Ok(RawVals::new().set_cell(
            "analytic_distribution",
            Cell::Json(Arc::new(erp_sdk::serde_json::Value::Object(distribution))),
        ))
    }
    #[method(override)]
    async fn default_get(
        this: &RecordSet<Expense>,
        tx: &mut Transaction,
        fields: Vec<String>,
        sup: Super,
    ) -> Result<ValueMap> {
        let mut vals: ValueMap = sup.call(tx, this.as_records(), (fields.clone(),)).await?;
        let env = this.env();
        if let Some(company) = env.company_id()? {
            if fields.iter().any(|f| f == "employee_id") && !vals.contains_key("employee_id") {
                let employee = env
                    .records("hr.employee")?
                    .search_with(
                        tx,
                        &(Domain::field("user_id")?.eq(env.uid())
                            & Domain::field("company_id")?.eq(company)),
                        &SearchOptions::default().limit(1),
                    )
                    .await?;
                if let Some(id) = employee.ids().first() {
                    vals.insert("employee_id".into(), Value::Int(*id));
                }
            }
            if fields.iter().any(|f| f == "currency_id") && !vals.contains_key("currency_id") {
                let c = env
                    .records("res.company")?
                    .browse([company])?
                    .related(tx, "currency_id")
                    .await?;
                vals.insert("currency_id".into(), Value::Int(c.ensure_one()?.int()?));
            }
        }
        if fields.iter().any(|f| f == "date")
            && !vals.contains_key("date")
            && let Some(company) = env.company_id()?
        {
            let day = erp_addon_base::company_calendar::business_date(tx, company).await?;
            vals.insert("date".into(), Value::Date(day));
        }
        Ok(vals)
    }
    #[method(override)]
    async fn create(
        this: &RecordSet<Expense>,
        tx: &mut Transaction,
        mut rows: Vec<RawVals>,
        sup: Super,
    ) -> Result<Records> {
        capture_company(tx, this.as_records(), &mut rows).await?;
        for vals in &mut rows {
            protected(this.env(), vals, true)?;
            if !vals.contains("date")
                && this.env().context().get("default_date").is_none()
                && let Some(Cell::Id(company)) = vals.get("company_id")
            {
                let day = erp_addon_base::company_calendar::business_date(tx, *company).await?;
                vals.insert("date".into(), Cell::Date(day));
            }
        }
        let records: Records = sup.call(tx, this.as_records(), (rows,)).await?;
        for record in records.iter() {
            owner(tx, &record).await?;
        }
        Ok(records)
    }
    #[method(override)]
    async fn write(
        this: &RecordSet<Expense>,
        tx: &mut Transaction,
        vals: RawVals,
        sup: Super,
    ) -> Result<()> {
        if !tx.extension::<Updating>().0 {
            protected(this.env(), &vals, false)?;
            if vals.contains("company_id") || vals.contains("employee_id") {
                return Err(Error::validation(
                    "The original employee and company are fixed on this expense document.",
                ));
            }
            for r in this.as_records().iter() {
                locked(tx, &r).await?;
                if vals.iter().all(|(k, _)| k == "return_reason")
                    && vals.iter_commands().next().is_none()
                    && get_state(tx, &r).await?.as_ref() != "draft"
                {
                    match get_state(tx, &r).await?.as_ref() {
                        "submitted" => reviewer(tx, &r).await?,
                        "approved" => finance(tx, r.env()).await?,
                        _ => return Err(Error::user("This expense has already been posted.")),
                    }
                } else {
                    draft(tx, &r).await?;
                    owner(tx, &r).await?;
                }
            }
        }
        sup.call(tx, this.as_records(), (vals,)).await
    }
    #[method(override)]
    async fn unlink(this: &RecordSet<Expense>, tx: &mut Transaction, sup: Super) -> Result<()> {
        let records = this.as_records();
        deletable(tx, records).await?;
        for r in records.iter() {
            owner(tx, &r).await?;
        }
        records.related(tx, "split_ids").await?.unlink(tx).await?;
        sup.call(tx, records, ()).await
    }
    #[method]
    #[rpc(effect=write)]
    async fn action_submit(this: &RecordSet<Expense>, tx: &mut Transaction) -> Result<()> {
        let r = this.as_records();
        tx.savepoint(async |tx| {
            locked(tx, r).await?;
            owner(tx, r).await?;
            if get_state(tx, r).await?.as_ref() == "submitted" {
                return Ok(());
            }
            draft(tx, r).await?;
            if accounting::amount(tx, r, "amount_total").await? <= Decimal::ZERO {
                return Err(Error::user("Enter a positive receipt total."));
            }
            let category = r.related(tx, "category_id").await?;
            if category.cell(tx, "requires_receipt").await? == Cell::Bool(true)
                && !matches!(r.cell(tx,"receipt").await?,Cell::Bytes(b) if !b.as_bytes().is_empty())
            {
                return Err(Error::user(
                    "Attach the receipt required for this category.",
                ));
            }
            accounting::distribution(tx, r).await?;
            let currency = r.related(tx, "currency_id").await?;
            let company = r.related(tx, "company_id").await?;
            let home = company.related(tx, "currency_id").await?;
            let Cell::Date(date) = r.cell(tx, "date").await? else {
                return Err(Error::validation("Enter the receipt date."));
            };
            let gross = accounting::amount(tx, r, "amount_total").await?;
            let (submitted, _): (Decimal, String) = currency
                .call(
                    tx,
                    "_convert_with_factor",
                    (
                        home.ensure_one()?.rec_ids()[0],
                        company.ensure_one()?.rec_ids()[0],
                        date,
                        gross,
                    ),
                )
                .await?;
            update(
                tx,
                r,
                RawVals::new()
                    .set_cell("has_approval", Cell::Bool(true))
                    .set_cell("submitted_amount", Cell::Decimal(submitted))
                    .set_cell("state", Cell::Str("submitted".into()))
                    .set_cell("return_reason", Cell::Null),
            )
            .await?;
            crate::approvals::submit(tx, r).await
        })
        .await
    }
    #[method]
    #[rpc(effect=write)]
    async fn action_approve(this: &RecordSet<Expense>, tx: &mut Transaction) -> Result<()> {
        let r = this.as_records();
        locked(tx, r).await?;
        reviewer(tx, r).await?;
        match get_state(tx, r).await?.as_ref() {
            "approved" => return Ok(()),
            "submitted" => (),
            _ => return Err(Error::user("Submit the expense before approval.")),
        }
        erp_addon_approvals::documents::decide(tx, r, true, "").await
    }
    #[method]
    #[rpc(effect=write)]
    async fn action_return(this: &RecordSet<Expense>, tx: &mut Transaction) -> Result<Value> {
        let r = this.as_records();
        locked(tx, r).await?;
        match get_state(tx, r).await?.as_ref() {
            "submitted" => reviewer(tx, r).await?,
            "approved" => finance(tx, r.env()).await?,
            _ => {
                return Err(Error::user(
                    "Only a submitted or approved expense can be returned.",
                ));
            }
        }
        let Cell::Str(reason) = r.cell(tx, "return_reason").await? else {
            return Err(Error::user("Enter the reason for returning this expense."));
        };
        if reason.trim().is_empty() {
            return Err(Error::user("Enter the reason for returning this expense."));
        }
        if get_state(tx, r).await?.as_ref() == "submitted" {
            // Resolve the receipt while the reviewer can still read the submitted
            // expense. Returning the claim restores the employee's private draft.
            let receipt = erp_addon_approvals::documents::open(tx, r).await?;
            erp_addon_approvals::documents::decide(tx, r, false, &reason).await?;
            return Ok(receipt);
        }
        update(
            tx,
            r,
            RawVals::new()
                .set_cell("state", Cell::Str("draft".into()))
                .set_cell("approved_by", Cell::Null),
        )
        .await?;
        Ok(Value::False)
    }
    #[method]
    async fn _approval_apply(
        this: &RecordSet<Expense>,
        tx: &mut Transaction,
        stage: i64,
        approved: bool,
        reason: String,
    ) -> Result<()> {
        let r = this.as_records();
        locked(tx, r).await?;
        reviewer(tx, r).await?;
        if stage != 1 || get_state(tx, r).await?.as_ref() != "submitted" {
            return Err(Error::user("Only a submitted expense can be reviewed."));
        }
        let vals = if approved {
            RawVals::new()
                .set_cell("state", Cell::Str("approved".into()))
                .set_cell("approved_by", Cell::Id(r.env().uid()))
        } else {
            if reason.trim().is_empty() {
                return Err(Error::user("Enter the reason for returning this expense."));
            }
            RawVals::new()
                .set_cell("state", Cell::Str("draft".into()))
                .set_cell("approved_by", Cell::Null)
                .set_cell("return_reason", Cell::Str(reason.trim().into()))
        };
        update(tx, r, vals).await
    }
    #[method]
    #[rpc(effect=write)]
    async fn action_withdraw(this: &RecordSet<Expense>, tx: &mut Transaction) -> Result<()> {
        let r = this.as_records();
        tx.savepoint(async |tx| {
            locked(tx, r).await?;
            owner(tx, r).await?;
            if get_state(tx, r).await?.as_ref() != "submitted" {
                return Err(Error::user("Only a submitted expense can be withdrawn."));
            }
            erp_addon_approvals::documents::cancel(tx, r, "Expense submission withdrawn").await?;
            update(
                tx,
                r,
                RawVals::new()
                    .set_cell("state", Cell::Str("draft".into()))
                    .set_cell("approved_by", Cell::Null)
                    .set_cell("return_reason", Cell::Null),
            )
            .await
        })
        .await
    }
    #[method]
    #[rpc(effect=read)]
    async fn action_approval_history(
        this: &RecordSet<Expense>,
        tx: &mut Transaction,
    ) -> Result<Value> {
        erp_addon_approvals::documents::open(tx, this.as_records()).await
    }
    #[method]
    #[rpc(effect=write)]
    async fn action_post(this: &RecordSet<Expense>, tx: &mut Transaction) -> Result<Value> {
        tx.savepoint(async |tx| accounting::expense(tx, this.as_records(), true).await)
            .await
    }
    #[method]
    #[rpc(effect=read)]
    async fn preview_posting(this: &RecordSet<Expense>, tx: &mut Transaction) -> Result<Value> {
        accounting::expense(tx, this.as_records(), false).await
    }
    #[method]
    #[rpc(effect=write)]
    async fn action_reverse(this: &RecordSet<Expense>, tx: &mut Transaction) -> Result<Value> {
        tx.savepoint(async |tx| accounting::reverse(tx, this.as_records()).await)
            .await
    }
}

#[methods(Split, addon = "hr_expense")]
impl Split {
    #[method(override)]
    async fn create(
        this: &RecordSet<Split>,
        tx: &mut Transaction,
        rows: Vec<RawVals>,
        sup: Super,
    ) -> Result<Records> {
        let result: Records = sup.call(tx, this.as_records(), (rows,)).await?;
        guard_splits(tx, &result).await?;
        Ok(result)
    }
    #[method(override)]
    async fn write(
        this: &RecordSet<Split>,
        tx: &mut Transaction,
        vals: RawVals,
        sup: Super,
    ) -> Result<()> {
        if vals.contains("expense_id") {
            return Err(Error::user(
                "Create a new allocation on the destination expense.",
            ));
        }
        guard_splits(tx, this.as_records()).await?;
        sup.call(tx, this.as_records(), (vals,)).await
    }
    #[method(override)]
    async fn unlink(this: &RecordSet<Split>, tx: &mut Transaction, sup: Super) -> Result<()> {
        guard_splits(tx, this.as_records()).await?;
        sup.call(tx, this.as_records(), ()).await
    }
}
async fn guard_splits(tx: &mut Transaction, splits: &Records) -> Result<()> {
    for row in splits.iter() {
        let expense = row.related(tx, "expense_id").await?;
        locked(tx, &expense).await?;
        draft(tx, &expense).await?;
        owner(tx, &expense).await?;
    }
    Ok(())
}

#[methods(Advance, addon = "hr_expense")]
impl Advance {
    #[method]
    #[rpc(effect=write)]
    async fn action_reverse(this: &RecordSet<Advance>, tx: &mut Transaction) -> Result<Value> {
        tx.savepoint(async |tx| accounting::reverse_cash(tx, this.as_records(), true).await)
            .await
    }

    #[method(override)]
    async fn create(
        this: &RecordSet<Advance>,
        tx: &mut Transaction,
        mut rows: Vec<RawVals>,
        sup: Super,
    ) -> Result<Records> {
        finance(tx, this.env()).await?;
        capture_company(tx, this.as_records(), &mut rows).await?;
        for vals in &rows {
            protected(this.env(), vals, true)?;
        }
        sup.call(tx, this.as_records(), (rows,)).await
    }
    #[method(override)]
    async fn write(
        this: &RecordSet<Advance>,
        tx: &mut Transaction,
        vals: RawVals,
        sup: Super,
    ) -> Result<()> {
        if !tx.extension::<Updating>().0 {
            protected(this.env(), &vals, false)?;
            if vals.contains("company_id") || vals.contains("employee_id") {
                return Err(Error::validation(
                    "The original employee and company are fixed on this expense document.",
                ));
            }
            finance(tx, this.env()).await?;
            for r in this.as_records().iter() {
                locked(tx, &r).await?;
                draft(tx, &r).await?;
            }
        }
        sup.call(tx, this.as_records(), (vals,)).await
    }
    #[method(override)]
    async fn unlink(this: &RecordSet<Advance>, tx: &mut Transaction, sup: Super) -> Result<()> {
        deletable(tx, this.as_records()).await?;
        sup.call(tx, this.as_records(), ()).await
    }
    #[method]
    #[rpc(effect=write)]
    async fn action_issue(this: &RecordSet<Advance>, tx: &mut Transaction) -> Result<Value> {
        tx.savepoint(async |tx| accounting::issue(tx, this.as_records()).await)
            .await
    }
}

#[methods(Settlement, addon = "hr_expense")]
impl Settlement {
    #[method]
    #[rpc(effect=write)]
    async fn action_reverse(this: &RecordSet<Settlement>, tx: &mut Transaction) -> Result<Value> {
        tx.savepoint(async |tx| accounting::reverse_cash(tx, this.as_records(), false).await)
            .await
    }

    #[method(override)]
    async fn create(
        this: &RecordSet<Settlement>,
        tx: &mut Transaction,
        mut rows: Vec<RawVals>,
        sup: Super,
    ) -> Result<Records> {
        finance(tx, this.env()).await?;
        for vals in &mut rows {
            protected(this.env(), vals, true)?;
            vals.insert("state".into(), Cell::Str("draft".into()));
            vals.insert("move_id".into(), Cell::Null);
            vals.insert("reversal_id".into(), Cell::Null);
        }
        sup.call(tx, this.as_records(), (rows,)).await
    }
    #[method(override)]
    async fn write(
        this: &RecordSet<Settlement>,
        tx: &mut Transaction,
        vals: RawVals,
        sup: Super,
    ) -> Result<()> {
        if !tx.extension::<Updating>().0 {
            protected(this.env(), &vals, false)?;
            finance(tx, this.env()).await?;
            for r in this.as_records().iter() {
                locked(tx, &r).await?;
                draft(tx, &r).await?;
            }
        }
        sup.call(tx, this.as_records(), (vals,)).await
    }
    #[method(override)]
    async fn unlink(this: &RecordSet<Settlement>, tx: &mut Transaction, sup: Super) -> Result<()> {
        deletable(tx, this.as_records()).await?;
        sup.call(tx, this.as_records(), ()).await
    }
    #[method]
    #[rpc(effect=write)]
    async fn action_post(this: &RecordSet<Settlement>, tx: &mut Transaction) -> Result<Value> {
        tx.savepoint(async |tx| accounting::settle(tx, this.as_records(), false).await)
            .await
    }
}

/// Read only the residual identified by this already-authorized claim. Employees need not read journals.
async fn residual(tx: &mut Transaction, r: &Records, field: &str) -> Result<Decimal> {
    if r.rec_ids().iter().any(|id| id.is_new()) {
        return Ok(Decimal::ZERO);
    }
    r.check_access(tx, Operation::Read).await?;
    let line = r.with_env(r.env().sudo(true)).related(tx, field).await?;
    if line.is_empty() {
        return Ok(Decimal::ZERO);
    }
    accounting::amount(tx, &line, "amount_residual").await
}
#[methods(Expense, addon = "hr_expense")]
impl Expense {
    #[compute(depends=["state","has_approval","employee_id","employee_id.user_id","employee_id.parent_id.user_id"],depends_context=["uid","allowed_company_ids"])]
    async fn _review_roles(
        this: &RecordSet<Expense>,
        tx: &mut Transaction,
        out: &mut Assign<'_, Expense>,
    ) -> Result<()> {
        let user = Cell::Id(this.env().uid());
        let eligible =
            erp_addon_approvals::documents::reviewable_sources(tx, this.as_records()).await?;
        for (i, r) in this.as_records().iter().enumerate() {
            let own = employee_user(tx, &r).await? == user;
            out.set(i, Expense::MAY_SUBMIT, own || this.env().su())?;
            out.set(
                i,
                Expense::MAY_REVIEW,
                eligible.contains(&r.rec_ids()[0].get()) && !own,
            )?;
        }
        Ok(())
    }
    #[compute(depends=["payable_line_id","payable_line_id.amount_residual","state"])]
    async fn _outstanding(
        this: &RecordSet<Expense>,
        tx: &mut Transaction,
        out: &mut Assign<'_, Expense>,
    ) -> Result<()> {
        for (index, r) in this.as_records().iter().enumerate() {
            let unpaid = -residual(tx, &r, "payable_line_id").await?;
            out.set(index, Expense::OUTSTANDING, unpaid.max(Decimal::ZERO))?;
        }
        Ok(())
    }
}
#[methods(Expense, addon = "hr_expense")]
impl Expense {
    /// Two equal receipts can both be real, so this warns and refuses nothing. The search has the
    /// rights of the reader: Finance sees the claim of a colleague, the claimant does not.
    #[compute(depends=["company_id","date","currency_id","amount_total","merchant","state"],depends_context=["uid","allowed_company_ids"])]
    async fn _duplicate_warning(
        this: &RecordSet<Expense>,
        tx: &mut Transaction,
        out: &mut Assign<'_, Expense>,
    ) -> Result<()> {
        for (index, r) in this.as_records().iter().enumerate() {
            let mut same = Vec::new();
            if let (Cell::Id(company), Cell::Date(date), Cell::Id(currency)) = (
                r.cell(tx, "company_id").await?,
                r.cell(tx, "date").await?,
                r.cell(tx, "currency_id").await?,
            ) && r.cell(tx, "state").await? != Cell::Str("reversed".into())
            {
                let others = this
                    .env()
                    .records("hr.expense")?
                    .search(
                        tx,
                        &(Domain::field("company_id")?.eq(company)
                            & Domain::field("date")?.eq(date.to_string())
                            & Domain::field("currency_id")?.eq(currency)
                            & Domain::field("state")?.in_(vec!["submitted", "approved", "posted"])
                            & !Domain::field("id")?.in_(r.ids())),
                    )
                    .await?;
                let total = r.cell(tx, "amount_total").await?;
                let shop = merchant(&r.cell(tx, "merchant").await?);
                for other in others.iter() {
                    if other.cell(tx, "amount_total").await? == total
                        && merchant(&other.cell(tx, "merchant").await?) == shop
                        && let Cell::Str(name) = other.cell(tx, "name").await?
                    {
                        same.push(format!("{name} (Expense #{})", other.int()?));
                    }
                }
            }
            let warning = (!same.is_empty()).then(|| {
                format!(
                    "Another claim has the same date, merchant and total: {}. Check that the receipt is not claimed twice.",
                    same.join(", ")
                )
                .into()
            });
            out.set(index, Expense::DUPLICATE_WARNING, warning)?;
        }
        Ok(())
    }
}
fn merchant(name: &Cell) -> String {
    match name {
        Cell::Str(name) => name.trim().to_lowercase(),
        _ => String::new(),
    }
}
#[methods(Advance, addon = "hr_expense")]
impl Advance {
    #[compute(depends=["asset_line_id","asset_line_id.amount_residual","date"])]
    async fn _balance(
        this: &RecordSet<Advance>,
        tx: &mut Transaction,
        out: &mut Assign<'_, Advance>,
    ) -> Result<()> {
        let today = this.env().context_today()?;
        for (index, r) in this.as_records().iter().enumerate() {
            let balance = residual(tx, &r, "asset_line_id").await?;
            let days = match r.cell(tx, "date").await? {
                Cell::Date(start) if balance > Decimal::ZERO => {
                    today.days().saturating_sub(start.days()).max(0)
                }
                _ => 0,
            };
            out.set(index, Advance::AVAILABLE_BALANCE, balance)?;
            out.set(index, Advance::AGE_DAYS, days)?;
        }
        Ok(())
    }
}
