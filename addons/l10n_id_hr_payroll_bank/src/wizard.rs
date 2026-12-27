// SPDX-License-Identifier: MIT OR Apache-2.0
use crate::beneficiary::{Destination, confirm, payments};
use crate::file::{Channel, render};
use crate::prepared::keep;
use erp_sdk::{Operation, ValueMap, prelude::*};

erp_sdk::model_ref!(Employee = "hr.employee");

#[extend(Employee, addon = "l10n_id_hr_payroll_bank")]
struct BankEmployee {
    #[field(selection,selection=[("bsi","BSI CUZ"),("mandiri","Mandiri Kopra")],groups="hr_payroll_account.group_payroll_finance",string="Payroll sending channel")]
    payroll_bank_channel: Option<Arc<str>>,
    #[field(
        char,
        groups = "hr_payroll_account.group_payroll_finance",
        string = "Beneficiary bank code"
    )]
    payroll_bank_code: Option<Arc<str>>,
}

#[model(name="hr.payroll.bank.export",kind="transient",description="Prepare payroll bank file",rec_name="run_id",company_access=parent(edge="run_id"),transient_max_age_seconds=3600,transient_max_count=1000)]
struct Wizard {
    #[field(many2one, comodel = "hr.payslip.run", required, ondelete = "cascade")]
    run_id: Option<RecId>,
    #[field(selection,selection=[("bsi","BSI CUZ"),("mandiri","Mandiri Kopra")],required)]
    channel: Option<Arc<str>>,
    #[field(date, required)]
    payment_date: Option<Date>,
    #[field(char, required, string = "Debit account")]
    debit_account: Option<Arc<str>>,
    #[field(char, string = "CUZ File ID")]
    file_id: Option<Arc<str>>,
    #[field(many2one, comodel = "hr.employee", string = "Only this employee")]
    only_employee_id: Option<RecId>,
    #[field(boolean, string = "Prepare again")]
    again: bool,
    #[field(boolean, string = "Confirm a missing beneficiary")]
    confirm_missing: bool,
    #[field(many2one, comodel = "hr.employee", string = "Employee to confirm")]
    beneficiary_employee_id: Option<RecId>,
    #[field(selection,selection=[("none","Non-bank payment"),("bsi","BSI CUZ"),("mandiri","Mandiri Kopra")],string="Confirmed payment channel")]
    beneficiary_channel: Option<Arc<str>>,
    #[field(char, string = "Confirmed beneficiary name")]
    beneficiary_name: Option<Arc<str>>,
    #[field(char, string = "Confirmed beneficiary bank code")]
    beneficiary_bank: Option<Arc<str>>,
    #[field(char, string = "Confirmed beneficiary account")]
    beneficiary_account: Option<Arc<str>>,
    #[field(integer, readonly = true)]
    recipients: i32,
    #[field(float, digits = 0, readonly = true, string = "Total IDR")]
    total: Decimal,
    #[field(text, readonly = true, string = "Not in this file (IDR)")]
    left_out: Option<Arc<str>>,
    #[field(char, readonly = true)]
    filename: Option<Arc<str>>,
    #[field(binary, readonly = true, string = "Bank file")]
    content: Option<Blob>,
}

async fn approved_run(tx: &mut Transaction, wizard: &Records) -> Result<Records> {
    wizard.check_access(tx, Operation::Write).await?;
    if !wizard.env().su()
        && !tx
            .has_group(wizard.env(), "hr_payroll_account.group_payroll_finance")
            .await?
    {
        return Err(Error::access(
            "Only a payroll accountant may manage payroll payment instructions.",
        ));
    }
    wizard.lock_for_update(tx, true).await?;
    let run = wizard.related(tx, "run_id").await?;
    run.check_access(tx, Operation::Read).await?;
    run.lock_for_update(tx, true).await?;
    if run.cell(tx, "state").await? != Cell::Str("approved".into()) {
        return Err(Error::validation(
            "Approve the batch before preparing payment instructions.",
        ));
    }
    Ok(run)
}

async fn input(tx: &mut Transaction, wizard: &Records, field: &str) -> Result<String> {
    match wizard.cell(tx, field).await? {
        Cell::Str(value) => Ok(value.to_string()),
        Cell::Null => Ok(String::new()),
        _ => Err(Error::invariant("Invalid bank confirmation field.")),
    }
}

#[derive(Default)]
struct Generating(bool);
const OUTPUTS: [&str; 5] = ["recipients", "total", "left_out", "filename", "content"];
#[methods(Wizard, addon = "l10n_id_hr_payroll_bank")]
impl Wizard {
    #[method(override)]
    async fn create(
        this: &RecordSet<Wizard>,
        tx: &mut Transaction,
        vals: Vec<RawVals>,
        sup: Super,
    ) -> Result<Records> {
        if vals.iter().any(|v| OUTPUTS.iter().any(|k| v.contains(k)))
            || OUTPUTS
                .iter()
                .any(|k| this.env().context().contains(&format!("default_{k}")))
        {
            return Err(Error::validation(
                "Generate the payroll bank file using Prepare File.",
            ));
        }
        sup.call(tx, this.as_records(), (vals,)).await
    }
    #[method(override)]
    async fn write(
        this: &RecordSet<Wizard>,
        tx: &mut Transaction,
        mut vals: RawVals,
        sup: Super,
    ) -> Result<()> {
        if !tx.extension::<Generating>().0 {
            if OUTPUTS.iter().any(|k| vals.contains(k)) {
                return Err(Error::validation(
                    "Bank export totals and content are generated.",
                ));
            }
            for f in OUTPUTS {
                vals.insert(f.into(), Cell::Null);
            }
        }
        sup.call(tx, this.as_records(), (vals,)).await
    }
    #[method]
    #[rpc(effect=write)]
    async fn action_generate(this: &RecordSet<Wizard>, tx: &mut Transaction) -> Result<Value> {
        let r = this.as_records().ensure_one()?;
        let run = approved_run(tx, r).await?;
        let currency = run
            .related(tx, "company_id")
            .await?
            .related(tx, "currency_id")
            .await?;
        if currency.cell(tx, "name").await? != Cell::Str("IDR".into()) {
            return Err(Error::validation(
                "Indonesian bank files require the IDR company currency.",
            ));
        }
        let Cell::Str(key) = r.cell(tx, "channel").await? else {
            return Err(Error::validation("Select a bank channel."));
        };
        let channel = Channel::parse(&key)?;
        let Cell::Date(date) = r.cell(tx, "payment_date").await? else {
            return Err(Error::validation("Select the transfer date."));
        };
        let Cell::Str(source) = r.cell(tx, "debit_account").await? else {
            return Err(Error::validation("Enter the debit account."));
        };
        let file_id = match r.cell(tx, "file_id").await? {
            Cell::Str(s) => s,
            _ => Arc::from(""),
        };
        let only = match r.cell(tx, "only_employee_id").await? {
            Cell::Id(id) => Some(id),
            _ => None,
        };
        let again = r.cell(tx, "again").await? == Cell::Bool(true);
        let (paid, payments, left_out) = payments(tx, &run, &key, only).await?;
        let (data, total) = render(channel, date, &file_id, &source, &payments)?;
        let name = format!("{}-{}-{}.{}", key, run.int()?, date, channel.extension());
        let recipients = i32::try_from(payments.len())
            .map_err(|_| Error::validation("Too many bank payment records."))?;
        let file = RawVals::new()
            .set_cell("channel", Cell::Str(key))
            .set_cell("filename", Cell::Str(name.as_str().into()))
            .set_cell("payment_date", Cell::Date(date))
            .set_cell("recipients", Cell::Int(recipients))
            .set_cell("total", Cell::Decimal(total));
        keep(tx, &run, &paid, again, file).await?;
        tx.extension::<Generating>().0 = true;
        let res = r
            .write(
                tx,
                RawVals::new()
                    // the next file has to be asked for again
                    .set_cell("again", Cell::Bool(false))
                    .set_cell("recipients", Cell::Int(recipients))
                    .set_cell("total", Cell::Decimal(total))
                    .set_cell(
                        "left_out",
                        if left_out.is_empty() {
                            Cell::Null
                        } else {
                            Cell::Str(left_out.join("\n").into())
                        },
                    )
                    .set_cell("filename", Cell::Str(name.into()))
                    .set_cell("content", Cell::Bytes(data.into())),
            )
            .await;
        tx.extension::<Generating>().0 = false;
        res?;
        reopen(r)
    }
    #[method]
    #[rpc(effect=write)]
    async fn action_confirm_beneficiary(
        this: &RecordSet<Wizard>,
        tx: &mut Transaction,
    ) -> Result<Value> {
        let r = this.as_records().ensure_one()?;
        let run = approved_run(tx, r).await?;
        if r.cell(tx, "confirm_missing").await? != Cell::Bool(true) {
            return Err(Error::validation(
                "Select Confirm a missing beneficiary and enter the verified payment details.",
            ));
        }
        let employee = r.related(tx, "beneficiary_employee_id").await?;
        if employee.is_empty() {
            return Err(Error::validation(
                "Select the employee whose payment details have been verified.",
            ));
        }
        let destination = Destination {
            channel: input(tx, r, "beneficiary_channel").await?,
            name: input(tx, r, "beneficiary_name").await?,
            bank: input(tx, r, "beneficiary_bank").await?,
            account: input(tx, r, "beneficiary_account").await?,
        };
        tx.savepoint(async |tx| confirm(tx, &run, &employee, destination).await)
            .await?;
        reopen(r)
    }
}

fn reopen(r: &Records) -> Result<Value> {
    Ok(Value::Map(
        ValueMap::from([
            ("type".into(), Value::str("ir.actions.act_window")),
            ("name".into(), Value::str("Prepare payroll bank file")),
            ("res_model".into(), Value::str("hr.payroll.bank.export")),
            ("res_id".into(), Value::Int(r.int()?)),
            (
                "views".into(),
                Value::list([Value::list([Value::False, Value::str("form")])]),
            ),
            ("target".into(), Value::str("new")),
        ])
        .into(),
    ))
}
