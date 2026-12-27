// SPDX-License-Identifier: MIT OR Apache-2.0
use super::*;
use erp_sdk::{Load, Operation, ValueMap};

type Row = BTreeMap<String, Value>;
fn foreign(row: &Row, field: &str) -> Result<i64> {
    match row.get(field) {
        Some(Value::Int(id)) => Ok(*id),
        _ => Err(Error::validation(format!(
            "Missing {field} on a payroll accounting record."
        ))),
    }
}
async fn form(record: &Records, tx: &mut Transaction) -> Result<Value> {
    let (module, key, title) = match record.model_name() {
        "account.move" => ("account", "view_move_form", "Payroll journal entry"),
        "hr.payslip.run" => ("hr_payroll", "run_form", "Payroll batch"),
        _ => return Err(Error::invariant("Unknown payroll accounting document.")),
    };
    let rows=tx.query("SELECT res_id::bigint FROM ir_model_data WHERE module=$1 AND name=$2 AND model='ir.ui.view'",&[&module,&key]).await?;
    let view: i64 = rows
        .first()
        .ok_or_else(|| Error::invariant("Missing payroll accounting form."))?
        .try_get(0)
        .map_err(|e| Error::db(format!("Payroll view: {e}")))?;

    Ok(Value::Map(
        ValueMap::from([
            ("type".into(), Value::str("ir.actions.act_window")),
            ("name".into(), Value::str(title)),
            ("target".into(), Value::str("current")),
            ("res_model".into(), Value::str(record.model_name())),
            ("res_id".into(), Value::Int(record.ensure_one()?.int()?)),
            (
                "views".into(),
                Value::list([Value::list([Value::Int(view), Value::str("form")])]),
            ),
        ])
        .into(),
    ))
}
async fn related_id(r: &Records, tx: &mut Transaction, field: &str) -> Result<i64> {
    r.related(tx, field).await?.ensure_one()?.int()
}
/// The posting that counts in the ledger. The reversed ones before it are history.
async fn posted(run: &Records, tx: &mut Transaction) -> Result<Records> {
    let domain = Domain::field("run_id")?.eq(run.int()?) & Domain::field("reversal_id")?.eq(false);
    run.env()
        .records("hr.payroll.posting")?
        .search(tx, &domain)
        .await
}
/// The posting that counts, else the one that was reversed last.
async fn latest(run: &Records, tx: &mut Transaction) -> Result<Records> {
    let open = posted(run, tx).await?;
    if !open.is_empty() {
        return Ok(open);
    }
    let postings = run.env().records("hr.payroll.posting")?;
    let all = postings
        .search(tx, &Domain::field("run_id")?.eq(run.int()?))
        .await?;
    postings.browse(all.ids().into_iter().max())
}
async fn require_finance(env: &Env, tx: &mut Transaction) -> Result<()> {
    if env.su()
        || tx
            .has_group(env, "hr_payroll_account.group_payroll_finance")
            .await?
    {
        return Ok(());
    }
    Err(Error::access(
        "This operation requires the Payroll Accountant role.",
    ))
}
async fn authorize(run: &Records, tx: &mut Transaction) -> Result<()> {
    require_finance(run.env(), tx).await?;
    run.ensure_one()?.check_access(tx, Operation::Read).await?;
    run.lock_for_update(tx, true).await
}
async fn balances(
    tx: &mut Transaction,
    run: &Records,
    company: i64,
) -> Result<BTreeMap<i64, Decimal>> {
    let maps = run
        .env()
        .records("hr.payroll.account.map")?
        .search(tx, &Domain::field("company_id")?.eq(company))
        .await?
        .read_with(tx, &["rule_id", "debit_id", "credit_id", "memo"], Load::Raw)
        .await?;
    let mut rules = BTreeMap::new();
    for row in maps {
        let pair = if row.get("memo") == Some(&Value::Bool(true)) {
            None
        } else {
            Some((foreign(&row, "debit_id")?, foreign(&row, "credit_id")?))
        };
        rules.insert(foreign(&row, "rule_id")?, pair);
    }
    // All lines of a rule have the same debit/credit mapping. Apply that mapping to the exact
    // sum of each rule, retaining the caller's ordinary line access policy.
    let domain = Domain::field("slip_id.run_id")?.eq(run.int()?);
    let lines = run.env().records("hr.payslip.line")?;
    let sealed = tx
        .registry()
        .model("hr.payslip.line")
        .and_then(|model| model.field("amount"))
        .is_some_and(|field| field.encrypted);
    let mut totals: BTreeMap<(i64, String), Decimal> = BTreeMap::new();
    if sealed {
        // the database cannot sum encrypted amounts: read the lines and sum them here
        let rows = lines
            .search(tx, &domain)
            .await?
            .read_with(tx, &["rule_id", "code", "amount"], Load::Raw)
            .await?;
        for row in &rows {
            let (Some(Value::Str(code)), Some(Value::Decimal(amount))) =
                (row.get("code"), row.get("amount"))
            else {
                return Err(Error::invariant("Invalid payroll posting amount."));
            };
            let total = totals
                .entry((foreign(row, "rule_id")?, code.to_string()))
                .or_default();
            *total = total.checked_add(*amount).ok_or_else(|| {
                Error::validation("Payroll journal total exceeds the supported precision.")
            })?;
        }
    } else {
        let groups = lines
            .read_group(
                tx,
                ReadGroup::new(domain)
                    .groupby(["rule_id", "code"])
                    .aggregates(["amount:sum"]),
            )
            .await?;
        for row in groups {
            let [Value::Int(id), Value::Str(code), Value::Decimal(amount)] = row.as_slice() else {
                return Err(Error::invariant("Invalid grouped payroll posting amount."));
            };
            totals.insert((*id, code.to_string()), *amount);
        }
    }
    let mut balances = BTreeMap::new();
    for ((id, code), amount) in &totals {
        let mapping = rules.get(id).ok_or_else(|| {
            Error::validation(format!(
                "Configure a posting or informational mapping for rule {code}."
            ))
        })?;
        if let Some((debit, credit)) = mapping {
            book(&mut balances, *debit, *credit, *amount)?;
        }
    }
    balances.retain(|_, amount| !amount.is_zero());
    if balances.is_empty() {
        return Err(Error::validation("The batch has no nonzero journal items."));
    }
    Ok(balances)
}
async fn post(tx: &mut Transaction, run: &Records) -> Result<Value> {
    authorize(run, tx).await?;
    let existing = posted(run, tx).await?;
    if !existing.is_empty() {
        return form(&existing.related(tx, "move_id").await?, tx).await;
    }
    if run.cell(tx, "state").await? != Cell::Str("approved".into()) {
        return Err(Error::validation(
            "Approve the payroll batch before posting.",
        ));
    }
    let company = related_id(run, tx, "company_id").await?;
    let config = run
        .env()
        .records("hr.payroll.book")?
        .search(tx, &Domain::field("company_id")?.eq(company))
        .await?;
    if config.is_empty() {
        return Err(Error::validation(
            "Configure the payroll journal for this company.",
        ));
    }
    let journal = config.related(tx, "journal_id").await?;
    if journal.cell(tx, "type").await? != Cell::Str("general".into())
        || related_id(&journal, tx, "company_id").await? != company
    {
        return Err(Error::validation(
            "Choose a general journal belonging to the payroll company.",
        ));
    }
    let currency = run
        .related(tx, "company_id")
        .await?
        .cell(tx, "currency_id")
        .await?;
    let amounts = balances(tx, run, company).await?;
    let name = run.cell(tx, "name").await?;
    let commands: Vec<_> = amounts
        .into_iter()
        .map(|(account, amount)| {
            Command::create(
                RawVals::new()
                    .set_cell("account_id", Cell::Id(account))
                    .set_cell("name", name.clone())
                    .set_cell("currency_id", currency.clone())
                    .set_cell("balance", Cell::Decimal(amount)),
            )
        })
        .collect();
    let env = run
        .env()
        .with_context_replaced(erp_sdk::Context::new().with_company_id(company));
    let date = run.cell(tx, "date_to").await?;
    let entry = env
        .records("account.move")?
        .create(
            tx,
            vec![
                RawVals::new()
                    .set_cell("move_type", Cell::Str("entry".into()))
                    .set_cell("company_id", Cell::Id(company))
                    .set_cell("currency_id", currency)
                    .set_cell("journal_id", Cell::Id(journal.int()?))
                    .set_cell("date", date)
                    .set_cell("ref", name)
                    .set_commands("line_ids", commands),
            ],
        )
        .await?;
    entry.call::<_, ()>(tx, "_post_generated", ()).await?;
    let record = RawVals::new()
        .set_cell("run_id", Cell::Id(run.int()?))
        .set_cell("move_id", Cell::Id(entry.int()?));
    env.without_default_overrides()
        .sudo(true)
        .records("hr.payroll.posting")?
        .create(tx, vec![record])
        .await?;
    form(&entry, tx).await
}
async fn reverse(tx: &mut Transaction, run: &Records) -> Result<Value> {
    authorize(run, tx).await?;
    let result = latest(run, tx).await?;
    if result.is_empty() {
        return Err(Error::validation(
            "Post the payroll batch before reversing it.",
        ));
    }
    let reversal = result.related(tx, "reversal_id").await?;
    if !reversal.is_empty() {
        return form(&reversal, tx).await;
    }
    let entry = result.related(tx, "move_id").await?;
    tx.extension::<guards::Reversing>().0 = Some(entry.int()?);
    let action = entry.call(tx, "action_reverse", ()).await;
    tx.extension::<guards::Reversing>().0 = None;
    let Value::Map(action) = action? else {
        return Err(Error::invariant(
            "Accounting did not return the reversal entry.",
        ));
    };
    let Some(Value::Int(reverse_id)) = action.get("res_id") else {
        return Err(Error::invariant("Accounting returned no reversal id."));
    };
    let new = entry.browse([*reverse_id])?;
    new.call::<_, ()>(tx, "_post_required", ()).await?;
    result
        .with_env(result.env().without_default_overrides().sudo(true))
        .write(
            tx,
            RawVals::new().set_cell("reversal_id", Cell::Id(new.int()?)),
        )
        .await?;
    form(&new, tx).await
}

#[methods(Run, addon = "hr_payroll_account")]
impl AccountRun {
    #[compute(depends = ["posting_ids.reversal_id"])]
    async fn _payroll_posted(
        this: &RecordSet<Run>,
        tx: &mut Transaction,
        out: &mut Assign<'_, Run>,
    ) -> Result<()> {
        for (index, run) in this.as_records().iter().enumerate() {
            let mut open = false;
            for posting in run.related(tx, "posting_ids").await?.iter() {
                open |= posting.cell(tx, "reversal_id").await? == Cell::Null;
            }
            out.set(index, AccountRun::PAYROLL_POSTED, open)?;
        }
        Ok(())
    }
    #[method]
    #[rpc(effect=write)]
    async fn action_post_payroll(this: &RecordSet<Run>, tx: &mut Transaction) -> Result<Value> {
        tx.savepoint(async |tx| post(tx, this.as_records()).await)
            .await
    }
    #[method]
    #[rpc(effect=write)]
    async fn action_reverse_payroll(this: &RecordSet<Run>, tx: &mut Transaction) -> Result<Value> {
        tx.savepoint(async |tx| reverse(tx, this.as_records()).await)
            .await
    }
}
#[methods(Slip, addon = "hr_payroll_account")]
impl AccountSlip {
    #[method]
    #[rpc(effect=read)]
    async fn action_open_payroll_entry(
        this: &RecordSet<Slip>,
        tx: &mut Transaction,
    ) -> Result<Value> {
        require_finance(this.env(), tx).await?;
        let slip = this.as_records().ensure_one()?;
        slip.check_access(tx, Operation::Read).await?;
        let run = slip.related(tx, "run_id").await?;
        let posting = latest(&run, tx).await?;
        if posting.is_empty() {
            return Err(Error::user(
                "This payroll batch has no posted journal entry.",
            ));
        }
        let entry = posting.related(tx, "move_id").await?;
        entry.check_access(tx, Operation::Read).await?;
        form(&entry, tx).await
    }
}
pub(super) async fn source_batch(m: &Records, tx: &mut Transaction) -> Result<Value> {
    require_finance(m.env(), tx).await?;
    m.ensure_one()?.check_access(tx, Operation::Read).await?;
    let model = m.env().records("hr.payroll.posting")?;
    let posting = model
        .search(
            tx,
            &Domain::or([
                Domain::field("move_id")?.eq(m.int()?),
                Domain::field("reversal_id")?.eq(m.int()?),
            ]),
        )
        .await?;
    let run = posting.ensure_one()?.related(tx, "run_id").await?;
    run.check_access(tx, Operation::Read).await?;
    form(&run, tx).await
}
