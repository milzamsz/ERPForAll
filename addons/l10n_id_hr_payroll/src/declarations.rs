// SPDX-License-Identifier: MIT OR Apache-2.0
//! Schema field order follows the three DJP XML templates. SIPP and e-Dabu output
//! wage worksheets for reconciliation until compared with the company's live template.
use super::*;
use erp_sdk::{
    attachments,
    serde_json::{self, Value as Json},
};

#[model(name="hr.payroll.id.export",kind="transient",description="Indonesian payroll declaration",company_access=parent(edge="run_id"),transient_max_age_seconds=3600,transient_max_count=500)]
pub struct Declaration {
    #[field(
        many2one,
        comodel = "hr.payslip.run",
        required,
        ondelete = "cascade",
        string = "Approved payroll batch"
    )]
    pub run_id: Option<RecId>,
    #[field(selection,selection=[("bpmp","Coretax BPMP"),("bpa1","Coretax BPA1"),("bp21","Coretax BP21"),("sipp","SIPP wage worksheet (draft CSV)"),("edabu","e-Dabu wage worksheet (draft CSV)")],required,default="bpmp",string="File type")]
    pub channel: Option<Arc<str>>,
    #[field(char, string = "Employer TIN (16 digits)")]
    pub taxpayer_id: Option<Arc<str>>,
    #[field(char, string = "Place of business ID (22 digits)")]
    pub business_id: Option<Arc<str>>,
    #[field(char, string = "BPJS employer registration (NPP / BU)")]
    pub bpjs_employer: Option<Arc<str>>,
    #[field(date, required, string = "Withholding / reporting date")]
    pub reporting_date: Option<Date>,
    #[field(text, string = "Additional DJP fields by employee ID (JSON)")]
    pub supplements: Option<Arc<str>>,
}
fn escape(s: &str) -> Result<String> {
    if s.chars().any(|c| {
        c.is_control() && !matches!(c, '\n' | '\t' | '\r') || matches!(c, '\u{fffe}' | '\u{ffff}')
    }) {
        return Err(Error::validation("Control character in declaration."));
    }
    Ok(s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;"))
}
fn digits<'a>(s: &'a str, len: usize, name: &str) -> Result<&'a str> {
    if s.len() != len || !s.bytes().all(|b| b.is_ascii_digit()) {
        return Err(Error::validation(format!(
            "{name} must contain exactly {len} digits."
        )));
    }
    Ok(s)
}
fn xml(channel: &str, tin: &str, records: &[Vec<(&str, Option<String>)>]) -> Result<String> {
    let (root, list, item) = match channel {
        "bpmp" => ("MmPayrollBulk", "ListOfMmPayroll", "MmPayroll"),
        "bpa1" => ("A1Bulk", "ListOfA1", "A1"),
        "bp21" => ("Bp21Bulk", "ListOfBp21", "Bp21"),
        _ => return Err(Error::validation("Unknown Coretax declaration.")),
    };
    let mut s = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<{root} xmlns:xsi=\"http://www.w3.org/2001/XMLSchema-instance\">\n<TIN>{}</TIN>\n<{list}>\n",
        digits(tin, 16, "Employer TIN")?
    );
    for record in records {
        s.push_str(&format!("<{item}>\n"));
        for (tag, v) in record {
            if let Some(v) = v {
                s.push_str(&format!("<{tag}>{}</{tag}>\n", escape(v)?));
            } else {
                s.push_str(&format!("<{tag} xsi:nil=\"true\"/>\n"));
            }
        }
        s.push_str(&format!("</{item}>\n"));
    }
    s.push_str(&format!("</{list}>\n</{root}>\n"));
    Ok(s)
}
fn csv_cell(v: &str) -> Result<String> {
    if v.trim_start().starts_with(['=', '+', '-', '@']) || v.chars().any(char::is_control) {
        return Err(Error::validation(
            "Unsafe spreadsheet cell in wage worksheet.",
        ));
    }
    Ok(format!("\"{}\"", v.replace('"', "\"\"")))
}
fn supplement<'a>(fields: Option<&'a serde_json::Map<String, Json>>, key: &str) -> Result<&'a str> {
    fields
        .and_then(|f| f.get(key))
        .and_then(Json::as_str)
        .filter(|v| !v.trim().is_empty())
        .ok_or_else(|| {
            Error::validation(format!(
                "Add the employee's {key} under additional DJP fields."
            ))
        })
}
fn amount_field(f: Option<&serde_json::Map<String, Json>>, key: &str) -> Result<i64> {
    f.and_then(|f| f.get(key))
        .and_then(Json::as_i64)
        .filter(|n| *n >= 0)
        .ok_or_else(|| {
            Error::validation(format!(
                "Supply nonnegative integer {key} in the employee's annual breakdown."
            ))
        })
}
fn date_field(s: &str) -> Result<&str> {
    Date::parse_odoo(s)
        .filter(|d| d.to_string() == s)
        .ok_or_else(|| Error::validation("Use a YYYY-MM-DD reference document date."))?;
    Ok(s)
}
type Fields = Vec<(&'static str, Option<String>)>;
fn tag(k: &'static str, v: impl ToString) -> (&'static str, Option<String>) {
    (k, Some(v.to_string()))
}
struct Filing<'a> {
    employee: i64,
    profile: &'a Row,
    unverified: (bool, bool),
    totals: history::Paid,
    period: Date,
    date: Date,
    business: &'a str,
    extra: Option<&'a serde_json::Map<String, Json>>,
    position: &'a str,
}
impl Filing<'_> {
    fn make(&self, channel: &str, source_gross: i64, source_tax: i64) -> Result<Option<Fields>> {
        let prof = self.profile;
        let recipient = text_of(prof.get("id_tax_recipient"))?;
        let (year, month, _) = self.period.ymd();
        let end = opt_date(prof.get("id_employment_end"))?;
        let final_month = settles_year(recipient, end, self.period);
        let eligible = match channel {
            "bpmp" => recipient == "employee" && !final_month,
            "bpa1" => final_month,
            "bp21" => {
                recipient == "monthly_temp"
                    || recipient != "employee" && (source_gross, source_tax) != (0, 0)
            }
            _ => false,
        };
        if !eligible {
            return Ok(None);
        }
        let (unverified_year, unverified_month) = self.unverified;
        if (channel == "bpmp" || recipient == "monthly_temp") && unverified_month
            || channel == "bpa1" && unverified_year
        {
            return Err(Error::validation(
                "Reconcile historical tax amounts before exporting.",
            ));
        }
        let tin = text_of(prof.get("id_payroll_tin"))
            .map_err(|_| Error::validation("Enter the employee TIN on the contract."))?;
        let tin = digits(tin, 16, "Employee TIN")?;
        let ptkp = text_of(prof.get("id_ptkp"))
            .map_err(|_| Error::validation("Enter the PTKP status on the contract."))?;
        let mut row = Vec::new();
        match channel {
            "bpmp" => {
                let gross = self.totals.monthly.gross;
                let rate = Decimal::new(valid(statute::monthly_rate(ptkp, gross))?, 2);
                row.extend([
                    tag("TaxPeriodMonth", month),
                    tag("TaxPeriodYear", year),
                    tag("CounterpartOpt", "Resident"),
                    ("CounterpartPassport", None),
                    tag("CounterpartTin", tin),
                    tag("StatusTaxExemption", ptkp),
                    tag("Position", self.position),
                    tag("TaxCertificate", "N/A"),
                    tag("TaxObjectCode", "21-100-01"),
                    tag("Gross", gross),
                    tag("Rate", rate.normalize()),
                ]);
            }
            "bpa1" => {
                // The months that the approved settlement counted, up to this one.
                let Some(Value::Int(months)) = prof.get("employment_months") else {
                    return Err(Error::validation(
                        "Missing approved months of employment on the final payslip.",
                    ));
                };
                let from = i64::from(month) - months + 1;
                row.extend([
                    tag("WorkForSecondEmployer", "No"),
                    tag("TaxPeriodMonthStart", from),
                    tag("TaxPeriodMonthEnd", month),
                    tag("TaxPeriodYear", year),
                    tag("CounterpartOpt", "Resident"),
                    ("CounterpartPassport", None),
                    tag("CounterpartTin", tin),
                    tag("TaxExemptOpt", ptkp),
                    tag(
                        "StatusOfWithholding",
                        if from == 1 && month == 12 {
                            "FullYear"
                        } else {
                            "PartialYear"
                        },
                    ),
                    tag("CounterpartPosition", self.position),
                    tag("TaxObjectCode", "21-100-01"),
                    tag("NumberOfMonths", 0),
                ]);
                let salary = amount_field(self.extra, "SalaryPensionJhtTht")?;
                row.extend([tag("SalaryPensionJhtTht", salary), tag("GrossUpOpt", "No")]);
                let mut allocated = salary;
                for k in [
                    "IncomeTaxBenefit",
                    "OtherBenefit",
                    "Honorarium",
                    "InsurancePaidByEmployer",
                    "Natura",
                    "TantiemBonusThr",
                ] {
                    let v = amount_field(self.extra, k)?;
                    allocated = add(allocated, v)?;
                    row.push(tag(k, v));
                }
                let pension = amount_field(self.extra, "PensionContributionJhtThtFee")?;
                let zakat = amount_field(self.extra, "Zakat")?;
                if allocated != self.totals.annual.gross
                    || add(pension, zakat)? != self.totals.annual.deducted
                {
                    return Err(Error::validation(format!(
                        "Annual breakdown for employee {} differs from approved gross or deductions.",
                        self.employee
                    )));
                }
                let earlier = self
                    .totals
                    .annual
                    .withheld
                    .checked_sub(self.totals.monthly.withheld)
                    .ok_or_else(|| Error::validation("Withholding overflow."))?;
                row.extend([
                    tag("PensionContributionJhtThtFee", pension),
                    tag("Zakat", zakat),
                    ("PrevWhTaxSlip", None),
                    tag("TaxCertificate", "N/A"),
                    tag("Article21IncomeTax", earlier),
                ]);
            }
            "bp21" => {
                let f = self.extra;
                let recipient_unit = digits(
                    supplement(f, "IDPlaceOfBusinessActivityOfIncomeRecipient")?,
                    22,
                    "Recipient NITKU",
                )?;
                let (object, gross, deemed, rate) = if recipient == "monthly_temp" {
                    let g = self.totals.monthly.gross;
                    (
                        "21-100-35",
                        g,
                        100,
                        Decimal::new(valid(statute::monthly_rate(ptkp, g))?, 2),
                    )
                } else {
                    let object = supplement(f, "TaxObjectCode")?;
                    let allowed = if recipient == "daily" {
                        matches!(object, "21-100-24" | "21-100-03")
                    } else {
                        matches!(
                            object,
                            "21-100-07"
                                | "21-100-18"
                                | "21-100-19"
                                | "21-100-20"
                                | "21-100-21"
                                | "21-100-22"
                                | "21-100-23"
                                | "21-100-05"
                                | "21-100-06"
                                | "21-100-33"
                                | "21-100-34"
                        )
                    };
                    if !allowed {
                        return Err(Error::validation(
                            "BP21 tax object does not match the recipient type.",
                        ));
                    }
                    let deemed = if object == "21-100-24" { 100 } else { 50 };
                    let rate = Decimal::from_str_exact(supplement(f, "Rate")?).map_err(|_| {
                        Error::validation("Enter the applicable BP21 rate as a decimal percentage.")
                    })?;
                    let expected = Decimal::from(source_gross)
                        .checked_mul(rate)
                        .and_then(|d| d.checked_mul(Decimal::from(deemed)))
                        .and_then(|d| d.checked_div(Decimal::from(10_000)))
                        .ok_or_else(|| Error::validation("Unsupported BP21 tax rate."))?;
                    if rate < Decimal::ZERO
                        || rate > Decimal::from(35)
                        || expected.trunc() != Decimal::from(source_tax)
                    {
                        return Err(Error::validation(
                            "BP21 rate and taxable base differ from the approved withholding. Split progressive brackets where required.",
                        ));
                    }
                    (object, source_gross, deemed, rate)
                };
                row.extend([
                    tag("TaxPeriodMonth", month),
                    tag("TaxPeriodYear", year),
                    tag("CounterpartTin", tin),
                    tag("IDPlaceOfBusinessActivityOfIncomeRecipient", recipient_unit),
                    tag("StatusTaxExemption", ptkp),
                    tag("TaxCertificate", "N/A"),
                    tag("TaxObjectCode", object),
                    tag("Gross", gross),
                    tag("Deemed", deemed),
                    tag("Rate", rate.normalize()),
                    tag("Document", supplement(f, "Document")?),
                    tag("DocumentNumber", supplement(f, "DocumentNumber")?),
                    tag("DocumentDate", date_field(supplement(f, "DocumentDate")?)?),
                ]);
            }
            _ => return Err(Error::validation("Unknown Coretax declaration.")),
        }
        row.extend([
            tag("IDPlaceOfBusinessActivity", self.business),
            tag("WithholdingDate", self.date),
        ]);
        Ok(Some(row))
    }
}
#[methods(Run, addon = "l10n_id_hr_payroll")]
impl IndonesiaRun {
    #[method]
    #[rpc(effect=read)]
    async fn action_id_declaration(this: &RecordSet<Run>, tx: &mut Transaction) -> Result<Value> {
        this.ensure_one()?;
        manager(tx, this.env()).await?;
        let r = this.as_records();
        r.check_access(tx, Operation::Read).await?;
        let date = match r.cell(tx, "date_to").await? {
            Cell::Date(d) => d.to_string(),
            _ => return Err(Error::validation("Choose a payroll period.")),
        };
        Ok(Value::Map(Arc::new(ValueMap::from_iter([
            ("type".into(), Value::str("ir.actions.act_window")),
            ("name".into(), Value::str("Indonesian payroll declaration")),
            ("res_model".into(), Value::str("hr.payroll.id.export")),
            ("view_mode".into(), Value::str("form")),
            ("target".into(), Value::str("new")),
            (
                "context".into(),
                Value::Map(Arc::new(ValueMap::from_iter([
                    ("default_run_id".into(), Value::Int(r.int()?)),
                    ("default_reporting_date".into(), Value::str(date)),
                ]))),
            ),
        ]))))
    }
}
#[methods(Declaration, addon = "l10n_id_hr_payroll")]
impl Declaration {
    #[method]
    #[rpc(effect=write)]
    async fn action_download(this: &RecordSet<Declaration>, tx: &mut Transaction) -> Result<Value> {
        this.ensure_one()?;
        manager(tx, this.env()).await?;
        let r = this.as_records();
        r.check_access(tx, Operation::Write).await?;
        let form = r
            .read_with(
                tx,
                &[
                    "run_id",
                    "channel",
                    "taxpayer_id",
                    "business_id",
                    "bpjs_employer",
                    "reporting_date",
                    "supplements",
                ],
                Load::Raw,
            )
            .await?
            .pop()
            .ok_or_else(|| Error::validation("Missing export configuration."))?;
        let run_id = id(form.get("run_id"))?;
        let run = this.env().records("hr.payslip.run")?.browse([run_id])?;
        let batch = run
            .read_with(tx, &["company_id", "state", "date_to"], Load::Raw)
            .await?
            .pop()
            .ok_or_else(|| Error::validation("Payroll batch unavailable."))?;
        if text_of(batch.get("state"))? != "approved" {
            return Err(Error::validation(
                "Approve the payroll batch before generating the declaration.",
            ));
        }
        let company = id(batch.get("company_id"))?;
        let period = history::record_date(batch.get("date_to"))?;
        let date = history::record_date(form.get("reporting_date"))?;
        let channel = text_of(form.get("channel"))?;
        let draft = matches!(channel, "sipp" | "edabu");
        let slips = this
            .env()
            .records("hr.payslip")?
            .search(tx, &Domain::condition("run_id", Operator::Eq, run_id)?)
            .await?;
        let fields = slips
            .read_with(
                tx,
                &[
                    "id",
                    "employee_id",
                    "contract_id",
                    "date_to",
                    "prior_payroll_revision",
                ],
                Load::Raw,
            )
            .await?;
        let mut revisions = BTreeMap::new();
        let mut owners = BTreeMap::new();
        let mut contracts_by_slip = BTreeMap::new();
        for slip in fields {
            let employee = id(slip.get("employee_id"))?;
            let rev = id(slip.get("prior_payroll_revision"))?;
            if revisions
                .insert(employee, rev)
                .is_some_and(|previous| previous != rev)
            {
                return Err(Error::invariant(
                    "Inconsistent prior payroll revisions on approved slips.",
                ));
            }
            owners.insert(id(slip.get("id"))?, employee);
            let pair = (
                history::record_date(slip.get("date_to"))?,
                id(slip.get("contract_id"))?,
            );
            contracts_by_slip.insert(id(slip.get("id"))?, pair);
        }
        let mut profiles: BTreeMap<i64, Row> = this
            .env()
            .records("hr.employee.version")?
            .browse(contracts_by_slip.values().map(|p| p.1))?
            .read_with(
                tx,
                &[
                    "id",
                    "id_tax_recipient",
                    "id_ptkp",
                    "id_employment_end",
                    "id_payroll_tin",
                    "id_payroll_kpj",
                    "id_payroll_jkn_number",
                    "id_jkn",
                    "id_jht",
                    "id_jp",
                    "id_jkk_risk",
                    "id_jkm",
                    "id_jkp",
                    "job_id",
                ],
                Load::Raw,
            )
            .await?
            .into_iter()
            .map(|r| Ok((id(r.get("id"))?, r)))
            .collect::<Result<_>>()?;
        let positions: BTreeMap<i64, String> = this
            .env()
            .records("hr.job")?
            .browse(profiles.values().filter_map(|p| match p.get("job_id") {
                Some(Value::Int(v)) => Some(*v),
                _ => None,
            }))?
            .read_with(tx, &["id", "name"], Load::Raw)
            .await?
            .into_iter()
            .map(|r| Ok((id(r.get("id"))?, text_of(r.get("name"))?.to_owned())))
            .collect::<Result<_>>()?;
        let group = this
            .env()
            .records("hr.payslip.line")?
            .search(
                tx,
                &Domain::and([
                    Domain::condition(
                        "slip_id",
                        Operator::In,
                        owners.keys().copied().collect::<Vec<_>>(),
                    )?,
                    Domain::condition(
                        "code",
                        Operator::In,
                        vec!["ID_TAX_GROSS", "ID_BPJS_BASE", "ID_PPH21"],
                    )?,
                ]),
            )
            .await?
            .read_with(tx, &["slip_id", "code", "amount", "calculation"], Load::Raw)
            .await?;
        // One row for each employee. The tax forms have one for each recipient type that the
        // employee was paid as, on the last contract of that type.
        let mut rows_by_slip = BTreeMap::<i64, (i64, String)>::new();
        for line in &group {
            let slip_id = id(line.get("slip_id"))?;
            let row = rows_by_slip
                .entry(slip_id)
                .or_insert_with(|| (owners[&slip_id], String::new()));
            if !draft && text_of(line.get("code"))? == "ID_PPH21" {
                let audit = history::localized(line)?;
                row.1 = audit
                    .get("recipient")
                    .and_then(Json::as_str)
                    .unwrap_or_default()
                    .to_owned();
            }
        }
        let mut contracts = BTreeMap::<(i64, String), (Date, i64)>::new();
        for (slip_id, row) in &rows_by_slip {
            let pair = contracts_by_slip[slip_id];
            contracts
                .entry(row.clone())
                .and_modify(|p| *p = (*p).max(pair))
                .or_insert(pair);
        }
        let mut sums = BTreeMap::<(i64, String), BTreeMap<String, i64>>::new();
        for line in group {
            let slip_id = id(line.get("slip_id"))?;
            let row = rows_by_slip[&slip_id].clone();
            let (_, contract) = contracts_by_slip[&slip_id];
            let code = text_of(line.get("code"))?;
            if contract == contracts[&row].1 && (code == "ID_PPH21" || code == "ID_BPJS_BASE") {
                let profile = profiles
                    .get_mut(&contract)
                    .ok_or_else(|| Error::validation("Contract unavailable for declaration."))?;
                let audit = history::localized(&line)?;
                if code == "ID_PPH21" {
                    if let Some(months) = audit.get("employment_months").and_then(Json::as_i64) {
                        profile.insert("employment_months".to_owned(), Value::Int(months));
                    }
                    for (key, stat) in [
                        ("id_tax_recipient", "recipient"),
                        ("id_ptkp", "ptkp_status"),
                        ("id_employment_end", "employment_end"),
                    ] {
                        let value = audit
                            .get(stat)
                            .and_then(Json::as_str)
                            .filter(|s| !s.is_empty())
                            .map_or(Value::False, Value::str);
                        // The tax of these recipients did not need the PTKP; the file does, so an
                        // entry made on the contract after the approval counts.
                        if key != "id_ptkp" || value != Value::False {
                            profile.insert(key.to_owned(), value);
                        }
                    }
                } else {
                    for key in ["id_jkn", "id_jht", "id_jp", "id_jkm", "id_jkp"] {
                        let enrolled = audit.get(key).and_then(Json::as_bool).ok_or_else(|| {
                            Error::validation("Missing approved BPJS membership.")
                        })?;
                        profile.insert(key.to_owned(), Value::Bool(enrolled));
                    }
                    profile.insert(
                        "id_jkk_risk".to_owned(),
                        audit
                            .get("id_jkk_risk")
                            .and_then(Json::as_str)
                            .map_or(Value::False, Value::str),
                    );
                }
            }
            let sum = sums
                .entry(row)
                .or_default()
                .entry(code.to_owned())
                .or_default();
            *sum = add(*sum, money(line.get("amount"))?)?;
        }
        // Employees on a structure without the Indonesian rules have no row in these files.
        let paid: BTreeSet<i64> = sums.keys().map(|(employee, _)| *employee).collect();
        let emp_ids: Vec<i64> = paid.into_iter().collect();
        let history = if draft {
            BTreeMap::new()
        } else {
            history::load(
                tx,
                this.env(),
                company,
                history::BasisAt::Approved {
                    run: run_id,
                    revisions: &revisions,
                },
                period,
                &emp_ids,
                channel == "bpa1",
            )
            .await?
        };
        let extra = match form.get("supplements") {
            Some(Value::Str(s)) if !s.trim().is_empty() => serde_json::from_str::<
                serde_json::Map<String, Json>,
            >(s)
            .map_err(|_| {
                Error::validation("Additional fields must be a JSON object keyed by employee ID.")
            })?,
            _ => Default::default(),
        };
        let mut xml_rows = vec![];
        let mut csv = String::from(if channel == "sipp" {
            "NPP,KPJ,PERIODE,UPAH\r\n"
        } else {
            "KODE_BU,NOMOR_KARTU,PERIODE,UPAH\r\n"
        });
        let employer = text_of(form.get("bpjs_employer")).unwrap_or_default();
        if draft && employer.trim().is_empty() {
            return Err(Error::validation("Enter the BPJS employer registration."));
        }
        let business = if draft {
            ""
        } else {
            digits(text_of(form.get("business_id"))?, 22, "Employer NITKU")?
        };
        let mut count = 0;
        let mut problems = Problems::new();
        for (row, values) in &sums {
            let (employee, recipient) = row;
            let profile = &profiles[&contracts[row].1];
            let component = |k: &str| {
                values.get(k).copied().ok_or_else(|| {
                    Error::validation(format!("Missing mandatory declaration line {k}."))
                })
            };
            let mut declare = || -> Result<()> {
                if draft {
                    let enrolled = if channel == "edabu" {
                        flag(profile.get("id_jkn"))
                    } else {
                        ["id_jht", "id_jp", "id_jkm", "id_jkp"]
                            .iter()
                            .any(|k| flag(profile.get(*k)))
                            || matches!(profile.get("id_jkk_risk"),Some(Value::Str(s)) if s.as_ref()!="none")
                    };
                    if !enrolled {
                        return Ok(());
                    }
                    let number = text_of(profile.get(if channel == "sipp" {
                        "id_payroll_kpj"
                    } else {
                        "id_payroll_jkn_number"
                    }))
                    .unwrap_or_default();
                    if !number.bytes().all(|b| b.is_ascii_digit()) || number.is_empty() {
                        return Err(Error::validation(
                            "Enter the participant registration number of this program on the contract.",
                        ));
                    }
                    csv.push_str(&format!(
                        "{},{},{},{}\r\n",
                        csv_cell(employer)?,
                        csv_cell(number)?,
                        &period.to_string()[..7],
                        component("ID_BPJS_BASE")?
                    ));
                    count += 1;
                } else {
                    let f = extra.get(&employee.to_string()).and_then(Json::as_object);
                    let position = match profile.get("job_id") {
                        Some(Value::Int(i)) => positions.get(i).map(String::as_str),
                        _ => None,
                    }
                    .or_else(|| f.and_then(|f| f.get("Position")).and_then(Json::as_str))
                    .unwrap_or("");
                    let prior = history
                        .get(employee)
                        .ok_or_else(|| Error::validation("Missing approved tax totals."))?;
                    if let Some(fields) = (Filing {
                        employee: *employee,
                        profile,
                        unverified: (prior.unverified_year, prior.unverified_month),
                        totals: prior.paid(recipient),
                        period,
                        date,
                        business,
                        extra: f,
                        position,
                    })
                    .make(
                        channel,
                        component("ID_TAX_GROSS")?,
                        -component("ID_PPH21")?,
                    )? {
                        if channel != "bp21" && position.is_empty() {
                            return Err(Error::validation(
                                "Set the employee job position or provide Position in additional fields.",
                            ));
                        }
                        xml_rows.push(fields);
                        count += 1;
                    }
                }
                Ok(())
            };
            if let Err(error) = declare() {
                note(&mut problems, *employee, error)?;
            }
        }
        refuse(tx, this.env(), problems).await?;
        if count == 0 {
            return Err(Error::validation(
                "No eligible recipients in this payroll batch for the selected declaration.",
            ));
        }
        let (suffix, contents) = if draft {
            ("draft.csv", csv)
        } else {
            (
                "xml",
                xml(channel, text_of(form.get("taxpayer_id"))?, &xml_rows)?,
            )
        };
        let name = format!("{channel}-{period}-{run_id}-{count}.{suffix}");
        let file = attachments::store(
            tx,
            "hr.payroll.id.export",
            r.int()?,
            &name,
            contents.into_bytes(),
        )
        .await?;
        Ok(Value::Map(Arc::new(ValueMap::from_iter([
            ("type".into(), Value::str("ir.actions.act_url")),
            (
                "url".into(),
                Value::str(format!("/erp/content/{}?download=true", file.id)),
            ),
            ("target".into(), Value::str("self")),
        ]))))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn official_bulk_roots_and_xml_escaping() {
        let records = vec![vec![
            ("Position", Some("Tax & payable <test>".into())),
            ("CounterpartPassport", None),
        ]];
        for (ch, root, item) in [
            ("bpmp", "MmPayrollBulk", "MmPayroll"),
            ("bpa1", "A1Bulk", "A1"),
            ("bp21", "Bp21Bulk", "Bp21"),
        ] {
            let xml = xml(ch, "0000000000000001", &records).unwrap();
            assert!(xml.contains(&format!("<{root} xmlns:xsi=")));
            assert!(xml.contains(&format!("<{item}>")));
            assert!(xml.contains("<Position>Tax &amp; payable &lt;test&gt;</Position>"));
            assert!(xml.contains("<CounterpartPassport xsi:nil=\"true\"/>"));
        }
    }

    #[test]
    fn monthly_temporary_certificate_uses_month_gross_and_document() {
        let period = Date::from_ymd(2026, 7, 31).unwrap();
        let profile = Row::from([
            ("id_tax_recipient".to_owned(), Value::str("monthly_temp")),
            ("id_payroll_tin".to_owned(), Value::str("0000000000000001")),
            ("id_ptkp".to_owned(), Value::str("TK/0")),
        ]);
        let mut paid = history::Paid::default();
        paid.add([10_000_000, 0, 200_000], true).unwrap();
        let extra = serde_json::json!({"Document":"Other","DocumentNumber":"PAY/07","DocumentDate":"2026-07-31","IDPlaceOfBusinessActivityOfIncomeRecipient":"0000000000000001000000"});
        let filing = Filing {
            employee: 1,
            profile: &profile,
            period,
            date: period,
            unverified: (false, false),
            totals: paid,
            business: "0000000000000001000000",
            extra: extra.as_object(),
            position: "",
        };
        let row = filing.make("bp21", 10_000_000, 200_000).unwrap().unwrap();
        let file = xml("bp21", "0000000000000001", &[row]).unwrap();
        assert!(file.contains("<TaxObjectCode>21-100-35</TaxObjectCode>"));
        assert!(file.contains("<Rate>2</Rate>") && file.contains("<Gross>10000000</Gross>"));
        assert!(file.contains("<DocumentNumber>PAY/07</DocumentNumber>"));
    }

    #[test]
    fn declaration_ids_and_csv_cells_reject_invalid_values() {
        assert!(digits(" 000000000000001", 16, "TIN").is_err());
        assert!(escape("\u{1}").is_err());
        assert!(csv_cell(" =HYPERLINK()").is_err());
        assert!(csv_cell("line\ncolumn").is_err());
        assert_eq!(csv_cell("001122").unwrap(), "\"001122\"");
    }
}
