// SPDX-License-Identifier: MIT OR Apache-2.0
//! Which payroll bank files were prepared, by whom, and when the bank paid them. The file itself
//! is not kept, because it holds account numbers and single salaries.
use erp_sdk::prelude::*;

#[model(name="hr.payroll.bank.file",description="Prepared payroll bank file",rec_name="filename",order="id desc",
    check_company_auto=true, company_access=direct(field="company_id",branch="exact",empty="deny",parent="run_id"))]
struct BankFile {
    #[field(
        many2one,
        comodel = "hr.payslip.run",
        required,
        index,
        ondelete = "restrict",
        readonly = true,
        string = "Payroll batch"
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
    #[field(selection,required,readonly=true,selection=[("bsi","BSI CUZ"),("mandiri","Mandiri Kopra")])]
    channel: Option<Arc<str>>,
    #[field(char, required, readonly = true, string = "File name")]
    filename: Option<Arc<str>>,
    #[field(date, required, readonly = true)]
    payment_date: Option<Date>,
    // Only the export of approved slips sets these IDs. A later transfer changes the
    // employee's company, but the payment and its duplicate check stay with the batch.
    #[field(
        many2many,
        comodel = "hr.employee",
        check_company = false,
        relation = "hr_payroll_bank_file_employee_rel",
        column1 = "file_id",
        column2 = "employee_id",
        context = [("active_test", false)],
        readonly = true,
        string = "Paid employees"
    )]
    employee_ids: Vec<RecId>,
    #[field(integer, readonly = true)]
    recipients: i32,
    #[field(
        float,
        digits = 0,
        readonly = true,
        string = "Total IDR",
        encrypted_if_keyed = true,
        vault = "hr_payroll.payroll"
    )]
    total: Decimal,
    #[field(date, string = "Paid on")]
    paid_on: Option<Date>,
}

#[methods(BankFile, addon = "l10n_id_hr_payroll_bank")]
impl BankFile {
    #[method(override)]
    async fn write(
        this: &RecordSet<BankFile>,
        tx: &mut Transaction,
        vals: RawVals,
        sup: Super,
    ) -> Result<()> {
        if vals.iter().any(|(field, _)| field != "paid_on") || vals.iter_commands().next().is_some()
        {
            return Err(Error::validation(
                "Only Paid on can change on a prepared bank file.",
            ));
        }
        sup.call(tx, this.as_records(), (vals,)).await
    }
}

fn shown(cell: Cell) -> String {
    match cell {
        Cell::Str(text) => text.to_string(),
        Cell::Int(number) => number.to_string(),
        Cell::Decimal(amount) => amount.normalize().to_string(),
        Cell::Date(date) => date.to_string(),
        Cell::DateTime(moment) => moment.to_string(),
        _ => String::new(),
    }
}

/// Record a file that pays `employees` of the locked batch. Somebody who is already in an earlier
/// file is paid twice when the bank gets both, so that needs `again`.
pub(super) async fn keep(
    tx: &mut Transaction,
    run: &Records,
    employees: &[i64],
    again: bool,
    file: RawVals,
) -> Result<()> {
    let files = run
        .env()
        .without_default_overrides()
        .sudo(true)
        .records("hr.payroll.bank.file")?;
    tx.flush().await?;
    // A row lock alone cannot make a repeatable-read snapshot see another dialog's new file.
    // Publish a version of the locked batch so the stale export retries before issuing a file.
    tx.execute(
        "UPDATE hr_payslip_run SET write_date=write_date WHERE id=$1",
        &[&run.int()?],
    )
    .await?;
    let earlier: Option<i64> = tx
        .query(
            "SELECT max(f.id) FROM hr_payroll_bank_file f \
             JOIN hr_payroll_bank_file_employee_rel e ON e.file_id=f.id \
             WHERE f.run_id=$1 AND e.employee_id=ANY($2)",
            &[&run.int()?, &employees],
        )
        .await?
        .first()
        .and_then(|row| row.get(0));
    if let Some(id) = earlier.filter(|_| !again) {
        let file = files.browse([id])?;
        let who = file.related(tx, "create_uid").await?;
        let who = shown(who.cell(tx, "name").await?);
        let mut said = Vec::new();
        for field in ["create_date", "recipients", "total", "payment_date"] {
            said.push(shown(file.cell(tx, field).await?));
        }
        let paid = match file.cell(tx, "paid_on").await? {
            Cell::Date(date) => format!(" It is marked as paid on {date}."),
            _ => String::new(),
        };
        return Err(Error::validation(format!(
            "{who} already prepared a bank file for employees in this file on {} UTC (payments: {}, total IDR {}, payment date {}).{paid} When the bank gets both files, it pays them twice. Select Prepare again only when the earlier file was not sent.",
            said[0], said[1], said[2], said[3]
        )));
    }
    let employees = employees.iter().copied().filter_map(RecId::from_real);
    let file = file
        .set_cell("run_id", Cell::Id(run.int()?))
        .set_commands("employee_ids", [Command::Set(employees.collect())]);
    files.create(tx, vec![file]).await?;
    Ok(())
}
