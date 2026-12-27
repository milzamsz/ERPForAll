// SPDX-License-Identifier: MIT OR Apache-2.0
use crate::file::{Channel, Payment};
use erp_sdk::{
    Load, Operation,
    money::{Increment, RoundingMode},
    prelude::*,
};
use std::collections::BTreeMap;

erp_sdk::model_ref!(Run = "hr.payslip.run");

#[model(name="hr.payroll.bank.beneficiary",description="Approved payroll payment destination",rec_name="employee_id",
    check_company_auto=true, company_access=direct(field="company_id",branch="exact",empty="deny",parent="run_id"),
    constraints=[("_recipient","UNIQUE(run_id,employee_id)","The payment destination is already frozen for this employee and payroll.")])]
struct Beneficiary {
    #[field(
        many2one,
        comodel = "hr.payslip.run",
        required,
        index,
        ondelete = "restrict",
        readonly = true
    )]
    run_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "res.company",
        related = "run_id.company_id",
        store = true,
        readonly = true,
        index
    )]
    company_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "hr.employee",
        required,
        readonly = true,
        check_company,
        ondelete = "restrict"
    )]
    employee_id: Option<RecId>,
    #[field(selection,required,readonly=true,selection=[("none","Non-bank payment"),("bsi","BSI CUZ"),("mandiri","Mandiri Kopra")])]
    channel: Option<Arc<str>>,
    #[field(char, readonly = true)]
    beneficiary_name: Option<Arc<str>>,
    #[field(char, readonly = true)]
    bank_code: Option<Arc<str>>,
    #[field(
        char,
        readonly = true,
        encrypted_if_keyed = true,
        vault = "hr_payroll.payroll"
    )]
    account_number: Option<Arc<str>>,
}

#[derive(Default)]
struct Capturing(bool);

#[methods(Beneficiary, addon = "l10n_id_hr_payroll_bank")]
impl Beneficiary {
    #[method(override)]
    async fn create(
        this: &RecordSet<Beneficiary>,
        tx: &mut Transaction,
        vals: Vec<RawVals>,
        sup: Super,
    ) -> Result<Records> {
        if !tx.extension::<Capturing>().0 {
            return Err(Error::access(
                "Use payroll approval or Finance beneficiary confirmation.",
            ));
        }
        sup.call(tx, this.as_records(), (vals,)).await
    }
    #[method(override)]
    async fn write(
        this: &RecordSet<Beneficiary>,
        tx: &mut Transaction,
        vals: RawVals,
        sup: Super,
    ) -> Result<()> {
        if !tx.extension::<Capturing>().0 {
            return Err(Error::validation(
                "Approved payment destinations are immutable.",
            ));
        }
        sup.call(tx, this.as_records(), (vals,)).await
    }
    #[method(override)]
    async fn unlink(
        _this: &RecordSet<Beneficiary>,
        _tx: &mut Transaction,
        _sup: Super,
    ) -> Result<()> {
        Err(Error::validation(
            "Approved payment destinations are immutable.",
        ))
    }
}

type Row = BTreeMap<String, Value>;
fn string(row: &Row, field: &str) -> String {
    match row.get(field) {
        Some(Value::Str(s)) => s.to_string(),
        _ => String::new(),
    }
}
fn key(row: &Row, field: &str) -> Result<i64> {
    match row.get(field) {
        Some(Value::Int(id)) => Ok(*id),
        _ => Err(Error::invariant(format!(
            "Missing {field} on payroll record."
        ))),
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(super) struct Destination {
    pub channel: String,
    pub name: String,
    pub bank: String,
    pub account: String,
}
impl Destination {
    fn from_employee(row: &Row) -> Self {
        let channel = string(row, "payroll_bank_channel");
        if channel.is_empty() {
            return Self {
                channel: "none".into(),
                name: String::new(),
                bank: String::new(),
                account: String::new(),
            };
        }
        let legal = string(row, "legal_name");
        Self {
            channel,
            name: if legal.trim().is_empty() {
                string(row, "name")
            } else {
                legal
            },
            bank: string(row, "payroll_bank_code"),
            account: string(row, "bank_account_number"),
        }
    }
    fn validate(&self) -> Result<()> {
        if self.channel == "none" {
            if !self.bank.is_empty() || !self.account.is_empty() || !self.name.is_empty() {
                return Err(Error::validation(
                    "Clear the bank, account and beneficiary name for a non-bank payment.",
                ));
            }
            return Ok(());
        }
        crate::file::validate_beneficiary(
            Channel::parse(&self.channel)?,
            &self.name,
            &self.bank,
            &self.account,
        )
    }
    fn values(self, run: i64, employee: i64) -> RawVals {
        let vals = RawVals::new()
            .set_cell("run_id", Cell::Id(run))
            .set_cell("employee_id", Cell::Id(employee))
            .set_cell("channel", Cell::Str(self.channel.into()));
        if self.account.is_empty() {
            return vals;
        }
        vals.set_cell("beneficiary_name", Cell::Str(self.name.into()))
            .set_cell("bank_code", Cell::Str(self.bank.into()))
            .set_cell("account_number", Cell::Str(self.account.into()))
    }
}

fn selection(run: &Records, employee: Option<i64>) -> Result<Domain> {
    let domain = Domain::field("run_id")?.eq(run.int()?);
    Ok(match employee {
        Some(id) => domain & Domain::field("employee_id")?.eq(id),
        None => domain,
    })
}

async fn employee_totals(
    tx: &mut Transaction,
    run: &Records,
    employee: Option<i64>,
) -> Result<BTreeMap<i64, Decimal>> {
    let slips = run
        .env()
        .records("hr.payslip")?
        .search(tx, &selection(run, employee)?)
        .await?;
    slips.check_access(tx, Operation::Read).await?;
    let mut totals = BTreeMap::new();
    for ids in slips.ids().chunks(500) {
        for row in slips
            .browse(ids.to_vec())?
            .read_with(tx, &["employee_id", "net_amount", "state"], Load::Raw)
            .await?
        {
            if row.get("state") != Some(&Value::str("approved")) {
                return Err(Error::validation(
                    "All slips in the payroll batch must be approved.",
                ));
            }
            let Some(Value::Decimal(amount)) = row.get("net_amount") else {
                return Err(Error::invariant("Missing payslip net."));
            };
            let total = totals
                .entry(key(&row, "employee_id")?)
                .or_insert(Decimal::ZERO);
            *total = total
                .checked_add(*amount)
                .ok_or_else(|| Error::validation("Beneficiary total exceeds decimal precision."))?;
        }
    }
    // Slips computed before payroll rounded to whole rupiah can still have a fraction.
    let rupiah = Increment::new(Decimal::ONE)?;
    for amount in totals.values_mut() {
        *amount = rupiah.quantize(*amount, RoundingMode::HalfAwayFromZero)?;
    }
    totals.retain(|_, amount| !amount.is_zero());
    Ok(totals)
}

async fn store(tx: &mut Transaction, run: &Records, rows: Vec<RawVals>) -> Result<()> {
    if rows.is_empty() {
        return Ok(());
    }
    let model = run
        .env()
        .without_default_overrides()
        .sudo(true)
        .records("hr.payroll.bank.beneficiary")?;
    tx.extension::<Capturing>().0 = true;
    let result = model.create(tx, rows).await;
    tx.extension::<Capturing>().0 = false;
    result.map(|_| ())
}

async fn capture_at_approval(tx: &mut Transaction, run: &Records) -> Result<()> {
    let company = run.related(tx, "company_id").await?.int()?;
    let id = run.int()?;
    let paid: Vec<_> = employee_totals(tx, run, None).await?.into_keys().collect();
    let employees = run
        .env()
        .without_default_overrides()
        .sudo(true)
        .records("hr.employee")?;
    for ids in paid.chunks(500) {
        let mut frozen = Vec::new();
        for row in employees
            .browse(ids.to_vec())?
            .read_with(
                tx,
                &[
                    "id",
                    "company_id",
                    "name",
                    "legal_name",
                    "bank_account_number",
                    "payroll_bank_channel",
                    "payroll_bank_code",
                ],
                Load::Raw,
            )
            .await?
        {
            if key(&row, "company_id")? != company {
                return Err(Error::validation("Employee and payroll companies differ."));
            }
            let destination = Destination::from_employee(&row);
            // Payroll approval also supports cash and incomplete banking setup. Finance
            // must explicitly complete an invalid bank destination before any export.
            if destination.validate().is_ok() {
                frozen.push(destination.values(id, key(&row, "id")?));
            }
        }
        store(tx, run, frozen).await?;
    }
    Ok(())
}

#[extend(Run, addon = "l10n_id_hr_payroll_bank")]
struct BankRun {
    #[field(
        one2many,
        comodel = "hr.payroll.bank.file",
        inverse_name = "run_id",
        readonly = true,
        groups = "hr_payroll_account.group_payroll_finance",
        string = "Bank files"
    )]
    bank_file_ids: Vec<RecId>,
}
#[methods(Run, addon = "l10n_id_hr_payroll_bank")]
impl BankRun {
    #[method(override)]
    async fn _approve_computed(
        this: &RecordSet<Run>,
        tx: &mut Transaction,
        sup: Super,
    ) -> Result<()> {
        let run = this.as_records().ensure_one()?;
        run.check_access(tx, Operation::Write).await?;
        tx.savepoint(async |tx| {
            run.lock_for_update(tx, true).await?;
            let newly_approved = run.cell(tx, "state").await? == Cell::Str("computed".into());
            let (): () = sup.call(tx, run, ()).await?;
            if newly_approved {
                capture_at_approval(tx, run).await?;
            }
            Ok(())
        })
        .await
    }
}

async fn frozen(
    tx: &mut Transaction,
    run: &Records,
    employee: Option<i64>,
) -> Result<BTreeMap<i64, Destination>> {
    let saved = run
        .env()
        .records("hr.payroll.bank.beneficiary")?
        .search(tx, &selection(run, employee)?)
        .await?;
    let mut result = BTreeMap::new();
    for ids in saved.ids().chunks(500) {
        for row in saved
            .browse(ids.to_vec())?
            .read_with(
                tx,
                &[
                    "employee_id",
                    "channel",
                    "beneficiary_name",
                    "bank_code",
                    "account_number",
                ],
                Load::Raw,
            )
            .await?
        {
            result.insert(
                key(&row, "employee_id")?,
                Destination {
                    channel: string(&row, "channel"),
                    name: string(&row, "beneficiary_name"),
                    bank: string(&row, "bank_code"),
                    account: string(&row, "account_number"),
                },
            );
        }
    }
    Ok(result)
}

fn channel_label(channel: &str) -> &str {
    match channel {
        "bsi" => "BSI CUZ",
        "mandiri" => "Mandiri Kopra",
        _ => "no bank channel",
    }
}

/// The payments of `channel` by employee, or only the one of `only`, and one line for each employee
/// of the batch who is not in the file, with the amount.
pub(super) async fn payments(
    tx: &mut Transaction,
    run: &Records,
    channel: &str,
    only: Option<i64>,
) -> Result<(Vec<i64>, Vec<Payment>, Vec<String>)> {
    let totals = employee_totals(tx, run, only).await?;
    let mut destinations = frozen(tx, run, only).await?;
    let mut names = BTreeMap::new();
    // Somebody who moved to another company since is still paid by this batch.
    for row in run
        .env()
        .records("hr.employee")?
        .browse(totals.keys().copied())?
        .filtered_access(tx, Operation::Read)
        .await?
        .read_with(tx, &["id", "name"], Load::Raw)
        .await?
    {
        names.insert(key(&row, "id")?, string(&row, "name"));
    }
    let mut paid = Vec::new();
    let mut payments = Vec::new();
    let mut left_out = Vec::new();
    for (employee, amount) in totals {
        let destination = destinations.remove(&employee);
        let name = names
            .remove(&employee)
            .or_else(|| destination.as_ref().map(|frozen| frozen.name.clone()))
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| format!("employee {employee}"));
        if amount.is_sign_negative() {
            left_out.push(format!(
                "{name}: {} (to recover from the employee)",
                amount.normalize()
            ));
            continue;
        }
        let destination = destination.ok_or_else(|| {
            Error::validation(format!(
                "Confirm the missing beneficiary for {name} in this payroll batch."
            ))
        })?;
        if destination.channel != channel {
            left_out.push(format!(
                "{name}: {} ({})",
                amount.normalize(),
                channel_label(&destination.channel)
            ));
            continue;
        }
        paid.push(employee);
        payments.push(Payment {
            name: destination.name,
            bank: destination.bank,
            account: destination.account,
            amount,
            reference: format!("PAY-{}-{employee}", run.int()?),
        });
    }
    Ok((paid, payments, left_out))
}

pub(super) async fn confirm(
    tx: &mut Transaction,
    run: &Records,
    employee: &Records,
    destination: Destination,
) -> Result<()> {
    destination.validate()?;
    let id = employee.int()?;
    if !employee_totals(tx, run, Some(id)).await?.contains_key(&id) {
        return Err(Error::validation(
            "Choose a payable employee in this approved payroll batch.",
        ));
    }
    let existing = frozen(tx, run, Some(id)).await?.remove(&id);
    if let Some(existing) = &existing {
        if existing == &destination {
            return Ok(());
        }
        if existing.channel != "none" {
            return Err(Error::validation(
                "The approved payment destination is already frozen.",
            ));
        }
    }
    employee.check_access(tx, Operation::Read).await?;
    if employee.related(tx, "company_id").await?.int()?
        != run.related(tx, "company_id").await?.int()?
    {
        return Err(Error::validation("Employee and payroll companies differ."));
    }
    let values = destination.values(run.int()?, id);
    if existing.is_none() {
        return store(tx, run, vec![values]).await;
    }
    // The employee was approved without a bank channel. Finance completes it once; the row keeps
    // the user and the time of this only change.
    let row = run
        .env()
        .without_default_overrides()
        .sudo(true)
        .records("hr.payroll.bank.beneficiary")?
        .search(tx, &selection(run, Some(id))?)
        .await?;
    tx.extension::<Capturing>().0 = true;
    let result = row.write(tx, values).await;
    tx.extension::<Capturing>().0 = false;
    result
}
