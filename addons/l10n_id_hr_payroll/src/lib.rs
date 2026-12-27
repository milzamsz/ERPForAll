// SPDX-License-Identifier: MIT OR Apache-2.0
//! Indonesian statutory payroll.
erp_sdk::addon!(
    name = "l10n_id_hr_payroll",
    depends = ["base", "hr_payroll"]
);
mod audit;
mod contract;
mod declarations;
mod history;
mod statute;
use erp_sdk::{ErrorKind, Load, Operation, ValueMap, prelude::*};
use std::collections::{BTreeMap, BTreeSet};

type Row = BTreeMap<String, Value>;
erp_sdk::model_ref!(Run = "hr.payslip.run");
erp_sdk::model_ref!(Structure = "hr.payroll.structure");
erp_sdk::model_ref!(SalaryRule = "hr.salary.rule");
#[extend(Run, addon = "l10n_id_hr_payroll")]
pub struct IndonesiaRun {}
#[extend(Structure, addon = "l10n_id_hr_payroll")]
pub struct IndonesiaStructure {}
#[extend(SalaryRule, addon = "l10n_id_hr_payroll")]
pub struct IndonesiaSalaryRule {
    #[field(selection, selection=[("taxable","Taxable income"),("not_taxable","Not taxable: tax-free pay, loans and other deductions")], string="PPh 21 treatment")]
    pub id_tax_treatment: Option<Arc<str>>,
}

const RULES: &[(&str, &str, bool)] = &[
    ("ID_BASIC", "Gaji pokok", true),
    ("ID_FIXED", "Tunjangan tetap", true),
    (
        "ID_VARIABLE",
        "Tunjangan, bonus dan insentif kena pajak",
        true,
    ),
    ("ID_REIMBURSE", "Penggantian biaya bebas pajak", true),
    ("ID_THR", "Tunjangan hari raya", true),
    ("ID_OVERTIME", "Upah lembur", true),
    ("ID_PKWT", "Kompensasi PKWT", true),
    (
        "ID_SEVERANCE_BASE",
        "Kompensasi dikenakan PPh 21 final",
        false,
    ),
    ("ID_PPH21_FINAL", "PPh 21 final kompensasi pesangon", true),
    ("ID_BPJS_BASE", "Upah dilaporkan BPJS", false),
    ("ID_JKN_EE", "JKN pegawai", true),
    ("ID_JKN_ER", "JKN pemberi kerja", false),
    ("ID_JHT_EE", "JHT pegawai", true),
    ("ID_JHT_ER", "JHT pemberi kerja", false),
    ("ID_JP_EE", "JP pegawai", true),
    ("ID_JP_ER", "JP pemberi kerja", false),
    ("ID_JKK", "JKK pemberi kerja", false),
    ("ID_JKM", "JKM pemberi kerja", false),
    ("ID_JKP", "JKP dari pemerintah dan rekomposisi", false),
    ("ID_ZAKAT", "Zakat melalui pemberi kerja", true),
    ("ID_TAX_GROSS", "Penghasilan bruto PPh 21", false),
    (
        "ID_TAX_DEDUCTION",
        "Pengurang pajak selain biaya jabatan",
        false,
    ),
    ("ID_PPH21", "PPh 21 dipotong", true),
];
pub(crate) fn id(v: Option<&Value>) -> Result<i64> {
    match v {
        Some(Value::Int(n)) => Ok(*n),
        _ => Err(Error::validation("Expected a payroll record identifier.")),
    }
}
pub(crate) fn text_of(v: Option<&Value>) -> Result<&str> {
    match v {
        Some(Value::Str(s)) => Ok(s),
        _ => Err(Error::validation(
            "Indonesian payroll text setting is missing.",
        )),
    }
}
/// Payroll hours as whole minutes. A caller outside a batch gives no hours.
fn minutes(hours: Option<&Value>) -> Result<i64> {
    let Some(hours) = hours else { return Ok(0) };
    let hours = match hours {
        Value::Str(s) => Decimal::from_str_exact(s).ok(),
        _ => None,
    };
    let minutes = hours.and_then(|h| h.checked_mul(Decimal::from(60)));
    money(minutes.map(Value::Decimal).as_ref())
}
pub(crate) fn money(v: Option<&Value>) -> Result<i64> {
    let decimal = match v {
        Some(Value::Int(i)) => return Ok(*i),
        Some(Value::Float(0.0)) => return Ok(0),
        Some(Value::Decimal(d)) => *d,
        Some(Value::Str(s)) => Decimal::from_str_exact(s)
            .map_err(|_| Error::validation("Enter an exact rupiah amount."))?,
        _ => return Err(Error::validation("Missing Indonesian payroll amount.")),
    };
    // Prorated contract pay can be fractional. Settle each slip component to nearest rupiah.
    let rounded = if decimal.fract().abs() >= Decimal::new(5, 1) {
        decimal
            .trunc()
            .checked_add(if decimal.is_sign_negative() {
                -Decimal::ONE
            } else {
                Decimal::ONE
            })
            .ok_or_else(|| Error::validation("Rupiah amount overflow."))?
    } else {
        decimal.trunc()
    };
    i64::try_from(rounded).map_err(|_| Error::validation("Rupiah amount is out of range."))
}
fn add(a: i64, b: i64) -> Result<i64> {
    a.checked_add(b)
        .ok_or_else(|| Error::validation("Indonesian payroll amount overflow."))
}
fn map(v: Option<&Value>) -> Result<&ValueMap> {
    match v {
        Some(Value::Map(m)) => Ok(m),
        _ => Err(Error::validation("Missing payroll calculation context.")),
    }
}
fn flag(value: Option<&Value>) -> bool {
    matches!(value, Some(Value::Bool(true)))
}
fn opt_date(value: Option<&Value>) -> Result<Option<Date>> {
    match value {
        None | Some(Value::False) => Ok(None),
        v => Ok(Some(history::record_date(v)?)),
    }
}
fn valid<T>(r: std::result::Result<T, &'static str>) -> Result<T> {
    r.map_err(Error::validation)
}
fn month_end(day: Date) -> Result<Date> {
    let (year, month, _) = day.ymd();
    let next = if month == 12 {
        Date::from_ymd(year + 1, 1, 1)
    } else {
        Date::from_ymd(year, month + 1, 1)
    };
    let next = next.ok_or_else(|| Error::validation("Invalid payroll month."))?;
    Ok(Date::from_days(next.days() - 1))
}
/// Each message to the payroll staff, with the employees that it concerns.
type Problems = BTreeMap<String, BTreeSet<i64>>;
/// Keep a validation error for the message that names everybody; any other error stops at once.
fn note(problems: &mut Problems, employee: i64, error: Error) -> Result<()> {
    if error.kind() != ErrorKind::Validation {
        return Err(error);
    }
    problems
        .entry(error.message().to_owned())
        .or_default()
        .insert(employee);
    Ok(())
}
/// Stop with every problem and the names of its employees, the first ten.
async fn refuse(tx: &mut Transaction, env: &Env, problems: Problems) -> Result<()> {
    if problems.is_empty() {
        return Ok(());
    }
    let people: BTreeSet<i64> = problems.values().flatten().copied().collect();
    let names: BTreeMap<i64, String> = env
        .records("hr.employee")?
        .browse(people)?
        .read_with(tx, &["id", "name"], Load::Raw)
        .await?
        .into_iter()
        .map(|row| Ok((id(row.get("id"))?, text_of(row.get("name"))?.to_owned())))
        .collect::<Result<_>>()?;
    let messages: Vec<String> = problems
        .into_iter()
        .map(|(message, people)| {
            let mut who: Vec<&str> = people
                .iter()
                .filter_map(|person| names.get(person).map(String::as_str))
                .collect();
            who.sort_unstable();
            let more = match who.len() {
                0..=10 => String::new(),
                all => format!(" and {} more", all - 10),
            };
            who.truncate(10);
            format!("{}{more}: {message}", who.join(", "))
        })
        .collect();
    Err(Error::validation(messages.join("\n")))
}
const MONTHS: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];
/// December, and the month in which employment ends, settle the income tax of the year.
fn settles_year(recipient: &str, employment_end: Option<Date>, period: Date) -> bool {
    let month_of = |day: Date| (day.ymd().0, day.ymd().1);
    recipient == "employee"
        && (period.ymd().1 == 12
            || employment_end.is_some_and(|end| month_of(end) == month_of(period)))
}
const PROFILE_FIELDS: &[&str] = &[
    "id",
    "employee_id",
    "id_tax_recipient",
    "id_ptkp",
    "id_service_start",
    "id_employment_end",
    "id_pkwt_start",
    "id_minimum_wage",
    "id_fixed_allowance",
    "id_jkn",
    "id_jht",
    "id_jp",
    "id_jkm",
    "id_jkp",
    "id_jkk_risk",
    "date_start",
    "date_end",
    "payroll_structure_id",
];
/// Start and end of the contracts of an employee that count for payroll.
type Terms = Vec<(Date, Option<Date>)>;
fn months_milli(start: Date, end: Date) -> Result<i64> {
    let (sy, sm, sd) = start.ymd();
    let (ey, em, ed) = end.ymd();
    if end < start {
        return Err(Error::validation(
            "Employment start follows the payroll date.",
        ));
    }
    let mut months = i64::from(ey - sy) * 12 + i64::from(em) - i64::from(sm);
    // Count full months on their calendar anniversary and use actual days for the residual.
    let month_end = |year: i32, month: u32| -> Result<u32> {
        let first = Date::from_ymd(year, month, 1);
        let first = first.ok_or_else(|| Error::validation("Invalid anniversary."))?;
        Ok(month_end(first)?.ymd().2)
    };
    let mut year = ey;
    let mut month = em;
    if ed < sd.min(month_end(year, month)?) {
        months -= 1;
        if month == 1 {
            year -= 1;
            month = 12;
        } else {
            month -= 1;
        }
    }
    let days = month_end(year, month)?;
    let anchor = Date::from_ymd(year, month, sd.min(days))
        .ok_or_else(|| Error::validation("Invalid anniversary."))?;
    let (ny, nm) = if month == 12 {
        (year + 1, 1)
    } else {
        (year, month + 1)
    };
    let next = Date::from_ymd(ny, nm, sd.min(month_end(ny, nm)?))
        .ok_or_else(|| Error::validation("Invalid anniversary."))?;
    Ok(months * 1000
        + i64::from(end.days() - anchor.days()) * 1000 / i64::from(next.days() - anchor.days()))
}
struct CalcRow<'a> {
    profile: &'a ValueMap,
    ctx: &'a ValueMap,
    run_kind: &'a str,
    period: Date,
}
impl CalcRow<'_> {
    fn input(&self, key: &str) -> Result<Option<i64>> {
        map(self.ctx.get("inputs"))?
            .get(key)
            .map(|v| money(Some(v)))
            .transpose()
    }
    /// The amounts of pay without an Indonesian payslip that the batch gives for this contract.
    fn outside(&self, index: usize) -> Result<Option<[i64; 3]>> {
        let codes = history::OUTSIDE[index];
        let [gross, deducted, withheld] = codes;
        let amounts = match (
            self.input(gross)?,
            self.input(deducted)?,
            self.input(withheld)?,
        ) {
            (None, None, None) => return Ok(None),
            (Some(gross), Some(deducted), Some(withheld)) => [gross, deducted, withheld],
            _ => {
                return Err(Error::validation(format!(
                    "Enter {} together, including explicit zeroes.",
                    codes.join(", ")
                )));
            }
        };
        let recipient = self.recipient()?;
        if recipient == "employee" || recipient == "monthly_temp" && index == 1 {
            return Ok(Some(amounts));
        }
        Err(Error::validation(format!(
            "Remove {}: the income tax of this recipient type does not depend on that earlier pay.",
            codes.join(", ")
        )))
    }
    fn prior_line(&self, key: &str) -> Result<i64> {
        let m = map(self.ctx.get("results"))?;
        money(m.get(key)).map_err(|_| {
            Error::validation(format!(
                "Compute {key} before this Indonesian payroll rule."
            ))
        })
    }
    fn recipient(&self) -> Result<&str> {
        text_of(self.profile.get("id_tax_recipient")).map_err(|_| {
            Error::validation("Select the Indonesian PPh 21 recipient type on the contract.")
        })
    }
    fn regular(&self) -> bool {
        self.run_kind == "regular"
    }
    /// Refuse contract dates that would pay, tax or insure the wrong days without a message.
    fn check_dates(&self, terms: &[(Date, Option<Date>)]) -> Result<()> {
        let recipient = self.recipient()?;
        let last = history::record_date(self.ctx.get("indonesian_segment_to"))?;
        let month_end = month_end(last)?;
        let employment_end = opt_date(self.profile.get("id_employment_end"))?;
        let followed = terms
            .iter()
            .any(|(start, _)| *start > last && *start <= month_end);
        if let Some(end) = employment_end {
            if end < last {
                return Err(Error::validation(format!(
                    "End of employment for final tax is {end}, but the contract goes on after that day. Enter the End Date of the contract, or clear the end of employment if the employee still works here."
                )));
            }
            if end == last && followed {
                return Err(Error::validation(format!(
                    "End of employment for final tax is {end}, but another contract follows in the same month. Clear the end of employment on the earlier contract."
                )));
            }
        }
        let insured = ["id_jkn", "id_jht", "id_jp", "id_jkm", "id_jkp"]
            .iter()
            .any(|field| flag(self.profile.get(*field)))
            || matches!(self.profile.get("id_jkk_risk"), Some(Value::Str(risk)) if risk.as_ref() != "none");
        let leaves =
            opt_date(self.profile.get("date_end"))? == Some(last) && last < month_end && !followed;
        if self.regular()
            && leaves
            && employment_end != Some(last)
            && (recipient == "employee" || insured)
        {
            return Err(Error::validation(format!(
                "The contract ends on {last}, before the end of the month. If the employee leaves, register the departure or set End of employment for final tax to that day. If the employee stays, enter the next contract first."
            )));
        }
        let since = history::record_date(self.profile.get("date_start"))?;
        let needs_service = settles_year(recipient, employment_end, self.period)
            || self.run_kind == "thr"
                && recipient != "professional"
                && self.input("ID_THR_ELIGIBLE")? != Some(0)
                && self.input("ID_SERVICE_MONTHS_MILLI")?.is_none();
        if needs_service
            && opt_date(self.profile.get("id_service_start"))?.is_none()
            && terms.iter().any(|(start, _)| *start < since)
        {
            return Err(Error::validation(format!(
                "Set Continuous employment start on the contract from {since}. The employee has an earlier contract, and the holiday allowance and the yearly income tax depend on the whole time of service."
            )));
        }
        Ok(())
    }
    fn amount(&self, code: &str, prior: &history::Prior, audit: &mut audit::Audit) -> Result<i64> {
        let monthly = money(self.ctx.get("indonesian_monthly_wage"))?;
        let fixed = money(self.profile.get("id_fixed_allowance"))?;
        let start = opt_date(self.profile.get("id_service_start"))?
            .unwrap_or(history::record_date(self.profile.get("date_start"))?);
        let end = opt_date(self.profile.get("id_employment_end"))?;
        let last_segment = history::record_date(self.ctx.get("indonesian_segment_to"))?
            == self.period
            || end == Some(history::record_date(self.ctx.get("indonesian_segment_to"))?);
        let regular = self.regular();
        let segment_end = history::record_date(self.ctx.get("indonesian_segment_to"))?;
        let calendar_month_ends =
            Date::from_days(segment_end.days() + 1).ymd().1 != segment_end.ymd().1;
        // Collect once on the closing segment, including a genuine mid-month departure.
        let bpjs_due = regular && last_segment && (calendar_month_ends || end == Some(segment_end));
        let recipient = self.recipient()?;
        audit.integer("monthly_basic_wage", monthly);
        audit.integer("fixed_allowances", fixed);
        audit.text("recipient", recipient);
        if let Some(Value::Str(status)) = self.profile.get("id_ptkp") {
            audit.text("ptkp_status", status);
        }
        let base = || self.prior_line("ID_BPJS_BASE");
        let result = match code {
            "ID_BASIC" => {
                if regular {
                    let wage = money(self.ctx.get("wage"))?;
                    let unpaid = minutes(self.ctx.get("unpaid_leave_hours"))?;
                    if unpaid == 0 {
                        wage
                    } else {
                        let scheduled = minutes(self.ctx.get("scheduled_hours"))?;
                        if scheduled == 0 {
                            return Err(Error::validation(
                                "Set a working schedule for the employee: the unpaid leave is deducted by scheduled hours.",
                            ));
                        }
                        // The schedule can be shorter now than on the day of the approval.
                        let deduction =
                            valid(statute::ratio(wage, unpaid.min(scheduled), scheduled, true))?;
                        audit.integer("unpaid_leave_minutes", unpaid);
                        audit.integer("scheduled_minutes", scheduled);
                        audit.integer("unpaid_leave_deduction", deduction);
                        wage - deduction
                    }
                } else {
                    0
                }
            }
            "ID_FIXED" => {
                if regular {
                    let a = history::record_date(self.ctx.get("indonesian_segment_from"))?;
                    let b = history::record_date(self.ctx.get("indonesian_segment_to"))?;
                    valid(statute::ratio(
                        fixed,
                        i64::from(b.days() - a.days() + 1),
                        i64::from(month_end(b)?.ymd().2),
                        true,
                    ))?
                } else {
                    0
                }
            }
            "ID_VARIABLE" | "ID_REIMBURSE" => self.input(code)?.unwrap_or(0),
            "ID_ZAKAT" => -valid(statute::nonnegative(self.input(code)?.unwrap_or(0)))?,
            "ID_THR" | "ID_PKWT" => {
                let is_thr = code == "ID_THR";
                // PKWT requires an explicit event. Ending a dated wage revision alone is not a termination.
                let event = if is_thr {
                    let eligible = match self.input("ID_THR_ELIGIBLE")? {
                        // One allowance a year: a second one needs an explicit 1.
                        None if let Some((slip, on)) = &prior.allowance => {
                            audit.text("already_paid_by", slip);
                            audit.text("already_paid_on", &on.to_string());
                            false
                        }
                        None => recipient != "professional",
                        Some(0) => false,
                        Some(1) if recipient != "professional" => true,
                        _ => {
                            return Err(Error::validation(
                                "Use ID_THR_ELIGIBLE=0 or 1 for an employed recipient.",
                            ));
                        }
                    };
                    self.run_kind == "thr" && eligible
                } else {
                    self.input("ID_PKWT_DUE")? == Some(1)
                };
                // The compensation input names its contract; the allowance is paid on the last one.
                if !event || is_thr && !last_segment {
                    0
                } else {
                    let base = self
                        .input("ID_SERVICE_WAGE")?
                        .unwrap_or(add(monthly, fixed)?);
                    let tenure = match self.input("ID_SERVICE_MONTHS_MILLI")? {
                        Some(n) => n,
                        None if is_thr => months_milli(start, self.period)?,
                        None => {
                            let agreement = opt_date(self.profile.get("id_pkwt_start"))?
                                .ok_or_else(|| {
                                    Error::validation(
                                        "Set the current fixed-term agreement start date for PKWT.",
                                    )
                                })?;
                            let last = history::record_date(self.ctx.get("indonesian_segment_to"))?;
                            months_milli(agreement, Date::from_days(last.days() + 1))?
                        }
                    };
                    audit.integer("entitlement_wage", base);
                    audit.integer("service_months_milli", tenure);
                    valid(statute::service_pay(base, tenure, is_thr))?
                }
            }
            "ID_SEVERANCE_BASE" => {
                let compensation = self.prior_line("ID_PKWT")?;
                if compensation == 0 {
                    0
                } else {
                    match self.input("ID_PKWT_TAX_TREATMENT")? {
                        Some(1) => 0,
                        Some(2) => compensation,
                        _ => {
                            return Err(Error::validation(
                                "Classify the PKWT payment: ID_PKWT_TAX_TREATMENT=1 for ordinary income, or 2 for lump-sum severance under PP 68/2009.",
                            ));
                        }
                    }
                }
            }
            "ID_PPH21_FINAL" => {
                let gross = self.prior_line("ID_SEVERANCE_BASE")?;
                if gross == 0 {
                    0
                } else {
                    let prior = self.input("ID_PRIOR_SEVERANCE")?.ok_or_else(||Error::validation("Supply total previous instalments for this severance entitlement, including explicit zero."))?;
                    audit.integer("severance_payment", gross);
                    audit.integer("previous_severance", prior);
                    -valid(statute::severance_tax(gross, prior))?
                }
            }
            "ID_OVERTIME" => {
                // Compute each day's tier independently. The input suffix is the day-of-month.
                let wage = self
                    .input("ID_OVERTIME_BASE")?
                    .unwrap_or(add(monthly, fixed)?);
                let wage = if let Some(all_in) = self.input("ID_MONTHLY_TOTAL_WAGE")? {
                    wage.max(valid(statute::ratio(all_in, 75, 100, true))?)
                } else {
                    wage
                };
                audit.integer("overtime_monthly_base", wage);
                audit.integer("monthly_hour_divisor", 173);
                let mut days = BTreeSet::new();
                let mut weekday_minutes = BTreeMap::<i32, i64>::new();
                let mut sum = 0;
                for (k, v) in map(self.ctx.get("inputs"))? {
                    if let Some(suffix) = k.strip_prefix("ID_OT_") {
                        let (day_type, day) = suffix.rsplit_once('_').ok_or_else(|| {
                            Error::validation(
                                "Use ID_OT_WEEKDAY_DD or a holiday code with a day number.",
                            )
                        })?;
                        let (y, m, _) = self.period.ymd();
                        let day = day
                            .parse::<u32>()
                            .ok()
                            .and_then(|d| Date::from_ymd(y, m, d))
                            .ok_or_else(|| Error::validation("Invalid overtime date."))?;
                        if day < history::record_date(self.ctx.get("indonesian_segment_from"))?
                            || day > history::record_date(self.ctx.get("indonesian_segment_to"))?
                        {
                            return Err(Error::validation(
                                "Overtime falls outside this contract segment.",
                            ));
                        }
                        if !days.insert(day) {
                            return Err(Error::validation(
                                "Supply one overtime classification per calendar day.",
                            ));
                        }
                        let minutes = money(Some(v))?;
                        if day_type == "WEEKDAY" {
                            // Unix day zero is Thursday. Group by a Monday-based calendar week.
                            let total = weekday_minutes
                                .entry((day.days() + 3).div_euclid(7))
                                .or_default();
                            *total = add(*total, minutes)?;
                            if *total > 18 * 60 {
                                return Err(Error::validation(
                                    "Weekday overtime exceeds 18 hours in one week.",
                                ));
                            }
                        }
                        sum = add(
                            sum,
                            valid(statute::overtime(
                                wage,
                                minutes,
                                &day_type.to_ascii_lowercase(),
                            ))?,
                        )?;
                    }
                }
                sum
            }
            "ID_BPJS_BASE" => {
                for field in ["id_jkn", "id_jht", "id_jp", "id_jkm", "id_jkp"] {
                    audit.flag(field, flag(self.profile.get(field)));
                }
                if let Some(Value::Str(risk)) = self.profile.get("id_jkk_risk") {
                    audit.text("id_jkk_risk", risk);
                }
                if bpjs_due {
                    valid(statute::nonnegative(
                        self.input("ID_BPJS_WAGE")?.unwrap_or(add(monthly, fixed)?),
                    ))?
                } else {
                    0
                }
            }
            "ID_JKN_EE" | "ID_JKN_ER" => {
                audit.text(
                    "contribution_status",
                    if !flag(self.profile.get("id_jkn")) {
                        "not_enrolled"
                    } else if bpjs_due {
                        "due"
                    } else {
                        "off_cycle"
                    },
                );
                if !flag(self.profile.get("id_jkn")) || !bpjs_due {
                    0
                } else {
                    let floor = money(self.profile.get("id_minimum_wage"))?;
                    if floor <= 0 {
                        return Err(Error::validation(
                            "Set the regional minimum wage on the contract for JKN.",
                        ));
                    }
                    let employee = code == "ID_JKN_EE";
                    let rate = if employee { 100 } else { 400 };
                    let wage = base()?;
                    if floor > 12_000_000 {
                        return Err(Error::validation("JKN minimum exceeds wage ceiling."));
                    }
                    audit.integer("reported_wage", wage);
                    audit.integer("minimum_wage", floor);
                    audit.integer("ceiling", 12_000_000);
                    audit.integer("basis", wage.clamp(floor, 12_000_000));
                    audit.integer("rate_bps", rate);
                    let v = valid(statute::contribution(wage, floor, 12_000_000, rate))?;
                    if employee { -v } else { v }
                }
            }
            "ID_JHT_EE" | "ID_JHT_ER" | "ID_JP_EE" | "ID_JP_ER" | "ID_JKM" | "ID_JKP"
            | "ID_JKK" => {
                let wage = base()?;
                audit.integer("reported_wage", wage);
                if code == "ID_JKK"
                    && let Some(Value::Str(risk)) = self.profile.get("id_jkk_risk")
                {
                    audit.text("jkk_risk", risk);
                }
                if wage == 0 {
                    audit.text("contribution_status", "zero_base");
                    return Ok(0);
                }
                let (rate, cap, negative) = match code {
                    "ID_JHT_EE" if flag(self.profile.get("id_jht")) => (200, i64::MAX, true),
                    "ID_JHT_ER" if flag(self.profile.get("id_jht")) => (370, i64::MAX, false),
                    "ID_JP_EE" if flag(self.profile.get("id_jp")) => (
                        100,
                        valid(statute::pension_cap(&self.period.to_string()))?,
                        true,
                    ),
                    "ID_JP_ER" if flag(self.profile.get("id_jp")) => (
                        200,
                        valid(statute::pension_cap(&self.period.to_string()))?,
                        false,
                    ),
                    "ID_JKM" if flag(self.profile.get("id_jkm")) => (30, i64::MAX, false),
                    "ID_JKP" if flag(self.profile.get("id_jkp")) => (
                        if self.period.to_string().as_str() >= "2025-02-07" {
                            36
                        } else {
                            46
                        },
                        5_000_000,
                        false,
                    ),
                    "ID_JKK" => (
                        match text_of(self.profile.get("id_jkk_risk"))? {
                            "none" => 0,
                            "very_low" => 24,
                            "low" => 54,
                            "medium" => 89,
                            "high" => 127,
                            "very_high" => 174,
                            _ => {
                                return Err(Error::validation(
                                    "Select a JKK risk class on the contract.",
                                ));
                            }
                        },
                        i64::MAX,
                        false,
                    ),
                    _ => (0, i64::MAX, false),
                };
                audit.integer("basis", wage.min(cap));
                audit.integer("rate_bps", rate);
                if cap != i64::MAX {
                    audit.integer("ceiling", cap);
                }
                let v = valid(statute::contribution(wage, 0, cap, rate))?;
                if negative { -v } else { v }
            }
            "ID_TAX_GROSS" => {
                let own = match self.ctx.get("indonesian_taxable_rules") {
                    Some(Value::List(codes)) => codes
                        .iter()
                        .map(|code| text_of(Some(code)))
                        .collect::<Result<Vec<_>>>()?,
                    _ => return Err(Error::validation("Missing payroll calculation context.")),
                };
                if !own.is_empty() {
                    audit.text("own_taxable_rules", &own.join(", "));
                }
                [
                    "ID_BASIC",
                    "ID_FIXED",
                    "ID_VARIABLE",
                    "ID_THR",
                    "ID_PKWT",
                    "ID_OVERTIME",
                    "ID_JKN_ER",
                    "ID_JKK",
                    "ID_JKM",
                ]
                .into_iter()
                .chain(own)
                .try_fold(0_i64, |sum, k| add(sum, self.prior_line(k)?))?
                .checked_sub(self.prior_line("ID_SEVERANCE_BASE")?)
                .ok_or_else(|| Error::validation("Taxable gross overflow."))?
            }
            "ID_TAX_DEDUCTION" => ["ID_JHT_EE", "ID_JP_EE", "ID_ZAKAT"]
                .iter()
                .try_fold(0, |s, k| add(s, -self.prior_line(k)?))?,
            "ID_PPH21" => {
                let gross = self.prior_line("ID_TAX_GROSS")?;
                let (y, m, _) = self.period.ymd();
                let final_month = settles_year(recipient, end, self.period);
                let paid = prior.paid(recipient);
                if final_month && prior.unverified_year
                    || (recipient == "employee" || recipient == "monthly_temp")
                        && prior.unverified_month
                {
                    return Err(Error::validation(
                        "Reconcile outstanding payroll history tax bases before computing PPh 21.",
                    ));
                }
                if (recipient == "employee" || recipient == "monthly_temp") && prior.unsettled(m) {
                    return Err(Error::validation(format!(
                        "Earlier pay of {} {y} is on a salary structure without the Indonesian rules. Add the inputs {} with its taxable gross, tax deductions and withheld PPh 21, including explicit zeroes.",
                        MONTHS[m as usize - 1],
                        history::OUTSIDE[1].join(", ")
                    )));
                }
                for (index, codes) in history::OUTSIDE.iter().enumerate() {
                    if let Some(amounts) = self.outside(index)? {
                        for (code, amount) in codes.iter().zip(amounts) {
                            audit.integer(code, amount);
                        }
                    }
                }
                audit.integer("slip_gross", gross);
                audit.text("service_start", &start.to_string());
                audit.text(
                    "employment_end",
                    &end.map(|d| d.to_string()).unwrap_or_default(),
                );
                let tax = match recipient {
                    "employee" if final_month => {
                        let (sy, sm, _) = start.ymd();
                        if sy > y || sy == y && sm > m {
                            return Err(Error::validation(
                                "Service start is after this tax period.",
                            ));
                        }
                        let first = prior.first_month(recipient, if sy == y { sm } else { 1 }, m);
                        let unknown = prior.unknown_months(recipient, first, m);
                        if !unknown.is_empty() {
                            let unknown: Vec<&str> =
                                unknown.iter().map(|m| MONTHS[*m as usize - 1]).collect();
                            return Err(Error::validation(format!(
                                "The yearly income tax needs the pay of {} {y}. Approve the payroll of these months first. For pay outside this payroll or on a salary structure without the Indonesian rules, add the inputs {} with the taxable gross, tax deductions and withheld PPh 21 of these months together, including explicit zeroes.",
                                unknown.join(", "),
                                history::OUTSIDE[0].join(", ")
                            )));
                        }
                        let months = i64::from(m - first + 1);
                        let annual_gross = add(paid.annual.gross, gross)?;
                        let deductions =
                            add(paid.annual.deducted, self.prior_line("ID_TAX_DEDUCTION")?)?;
                        let calculation = valid(statute::annual_calculation(
                            text_of(self.profile.get("id_ptkp"))?,
                            annual_gross,
                            months,
                            deductions,
                        ))?;
                        audit.text("schedule", "Article 17 resident progressive");
                        audit.integer("annual_gross", annual_gross);
                        audit.integer("employment_months", months);
                        audit.integer("allowable_deductions", deductions);
                        audit.integer("job_expense", calculation.office_expense);
                        audit.integer("ptkp", calculation.ptkp);
                        audit.integer("taxable_income", calculation.taxable);
                        audit.integer("annual_due", calculation.tax);
                        audit.integer("already_withheld", paid.annual.withheld);
                        calculation
                            .tax
                            .checked_sub(paid.annual.withheld)
                            .ok_or_else(|| Error::validation("Annual withholding overflow."))?
                    }
                    "employee" | "monthly_temp" => {
                        let ptkp = text_of(self.profile.get("id_ptkp"))?;
                        let base = add(paid.monthly.gross, gross)?;
                        let rate = valid(statute::monthly_rate(ptkp, base))?;
                        audit.text("ter_annex", valid(statute::ter_category(ptkp))?);
                        audit.text(
                            "rate_source",
                            "https://peraturan.go.id/id/pp-no-58-tahun-2023",
                        );
                        audit.integer("basis", base);
                        audit.integer("rate_bps", rate);
                        audit.integer("already_withheld", paid.monthly.withheld);
                        valid(statute::monthly_tax(ptkp, base))?
                            .checked_sub(paid.monthly.withheld)
                            .ok_or_else(|| Error::validation("Monthly withholding overflow."))?
                    }
                    "daily" if gross == 0 && self.input("ID_PAY_DAYS")?.is_none() => 0,
                    "daily" => {
                        let days = self.input("ID_PAY_DAYS")?.ok_or_else(|| {
                            Error::validation("Set ID_PAY_DAYS for a non-monthly temporary worker.")
                        })?;
                        let tax = valid(statute::daily_tax(gross, days))?;
                        audit.integer("paid_days", days);
                        if i128::from(gross) <= 2_500_000 * i128::from(days) {
                            audit.text("schedule", "TER daily");
                            audit.integer(
                                "rate_bps",
                                if i128::from(gross) <= 450_000 * i128::from(days) {
                                    0
                                } else {
                                    50
                                },
                            );
                        } else {
                            audit.text("schedule", "Article 17 on 50% of average daily gross");
                        }
                        tax
                    }
                    "professional" => {
                        audit.text("schedule", "Article 17 on 50% of gross fees");
                        audit.integer("basis", gross / 2);
                        valid(statute::nonemployee_tax(gross))?
                    }
                    _ => return Err(Error::validation("Unsupported PPh 21 recipient type.")),
                };
                tax.checked_neg()
                    .ok_or_else(|| Error::validation("PPh 21 amount overflow."))?
            }
            _ => return Err(Error::validation("Unrecognized Indonesian statutory rule.")),
        };
        Ok(result)
    }
}

#[methods(Structure, addon = "l10n_id_hr_payroll")]
impl IndonesiaStructure {
    /// Seed only an empty structure. Existing complete installations remain repeatable.
    #[method]
    #[rpc(effect=write)]
    async fn action_install_indonesia_rules(
        this: &RecordSet<Structure>,
        tx: &mut Transaction,
    ) -> Result<bool> {
        this.ensure_one()?;
        manager(tx, this.env()).await?;
        let record = this.as_records();
        record.check_access(tx, Operation::Write).await?;
        record.lock_for_update(tx, true).await?;
        let company = match record.cell(tx, "company_id").await? {
            Cell::Id(i) => i,
            _ => return Err(Error::validation("Choose a company.")),
        };
        let structure = record.int()?;
        let rules = this.env().records("hr.salary.rule")?;
        let existing = rules
            .search(
                tx,
                &Domain::condition("structure_id", Operator::Eq, structure)?,
            )
            .await?
            .read(tx, &["code"])
            .await?;
        let found: BTreeSet<String> = existing
            .iter()
            .map(|r| text_of(r.get("code")).map(str::to_owned))
            .collect::<Result<_>>()?;
        if RULES.iter().all(|(code, _, _)| found.contains(*code)) {
            return Ok(true);
        }
        if !found.is_empty() {
            return Err(Error::validation(
                "Install the Indonesian rule set on an empty salary structure.",
            ));
        }
        let vals = RULES
            .iter()
            .enumerate()
            .map(|(index, (code, label, net))| {
                RawVals::new()
                    .set_cell("structure_id", Cell::Id(structure))
                    .set_cell("company_id", Cell::Id(company))
                    .set_cell("code", Cell::Str((*code).into()))
                    .set_cell("name", Cell::Str((*label).into()))
                    .set_cell("kind", Cell::Str("localization".into()))
                    .set_cell("sequence", Cell::Int((index as i32 + 1) * 10))
                    .set_cell("affects_net", Cell::Bool(*net))
            })
            .collect();
        rules.create(tx, vals).await?;
        Ok(true)
    }
}
async fn manager(tx: &mut Transaction, env: &Env) -> Result<()> {
    if !env.su()
        && !tx
            .has_group(env, "hr_payroll.group_payroll_manager")
            .await?
    {
        return Err(Error::access(
            "Only payroll managers can configure or export Indonesian payroll.",
        ));
    }
    Ok(())
}
#[methods(Run, addon = "l10n_id_hr_payroll")]
impl IndonesiaRun {
    #[method(override)]
    async fn _prepare_payroll_rule_rows(
        this: &RecordSet<Run>,
        tx: &mut Transaction,
        codes: Vec<String>,
        rows: Value,
        sup: Super,
    ) -> Result<Value> {
        let applicable = codes.iter().any(|code| RULES.iter().any(|r| code == r.0));
        let result: Value = sup.call(tx, this.as_records(), (codes, rows)).await?;
        if !applicable {
            return Ok(result);
        }
        let Value::List(items) = result else {
            return Err(Error::validation("Expected a list of payroll contexts."));
        };
        Ok(Value::List(prepare_rows(this, tx, items).await?))
    }
    #[method(override)]
    async fn _compute_payroll_rule(
        this: &RecordSet<Run>,
        tx: &mut Transaction,
        code: String,
        rows: Value,
        sup: Super,
    ) -> Result<Value> {
        if !RULES.iter().any(|r| r.0 == code) {
            return sup.call(tx, this.as_records(), (code, rows)).await;
        }
        let Value::List(mut items) = rows else {
            return Err(Error::validation("Expected a list of payroll contexts."));
        };
        if items.is_empty() {
            return Ok(Value::List(items));
        }
        if !map(items.first())?.contains_key("indonesian_payroll_header") {
            // Also support direct native callers of the scalar localization hook.
            items = prepare_rows(this, tx, items).await?;
        }
        let header = map(map(items.first())?.get("indonesian_payroll_header"))?;
        let company = id(header.get("company_id"))?;
        let period = history::record_date(header.get("date_to"))?;
        let start = history::record_date(header.get("date_from"))?;
        let kind = text_of(header.get("kind"))?;
        let contexts = items
            .iter()
            .map(|v| map(Some(v)))
            .collect::<Result<Vec<_>>>()?;
        let employees = contexts
            .iter()
            .map(|ctx| id(ctx.get("employee_id")))
            .collect::<Result<Vec<_>>>()?;
        let mut history = if code == "ID_PPH21" {
            if !matches!(header.get("structure_id"), Some(Value::Int(_))) {
                ensure_single_structure(tx, this.env(), company, start, period, &employees).await?;
            }
            let mut annual = false;
            for context in &contexts {
                let profile = map(context.get("indonesian_payroll_profile"))?;
                let recipient = text_of(profile.get("id_tax_recipient"))?;
                let end = opt_date(profile.get("id_employment_end"))?;
                annual |= settles_year(recipient, end, period);
            }
            history::load(
                tx,
                this.env(),
                company,
                history::BasisAt::Compute(this.as_records().int()?),
                period,
                &employees,
                annual,
            )
            .await?
        } else if code == "ID_THR" && kind == "thr" {
            let run = this.as_records().int()?;
            history::allowances(tx, this.env(), company, run, period, &employees).await?
        } else {
            BTreeMap::new()
        };
        let mut amounts = Vec::with_capacity(contexts.len());
        let empty_prior = history::Prior::default();
        let audit_template = audit::Audit::new(&code, period);
        let mut problems = Problems::new();
        let mut calcs = Vec::with_capacity(contexts.len());
        for (ctx, employee) in contexts.into_iter().zip(employees) {
            let calc = CalcRow {
                ctx,
                profile: map(ctx.get("indonesian_payroll_profile"))?,
                run_kind: kind,
                period,
            };
            if code == "ID_PPH21" {
                // Amounts given on any contract of the employee answer for all of them.
                for index in 0..history::OUTSIDE.len() {
                    match calc.outside(index) {
                        Ok(None) => {}
                        Ok(Some(amounts)) => history.entry(employee).or_default().state(
                            calc.recipient()?,
                            index,
                            amounts,
                            (period.ymd().1, true),
                            i64::MAX,
                        )?,
                        Err(error) => note(&mut problems, employee, error)?,
                    }
                }
            }
            calcs.push((calc, employee));
        }
        refuse(tx, this.env(), std::mem::take(&mut problems)).await?;
        for (calc, employee) in calcs {
            let prior = history.get(&employee).unwrap_or(&empty_prior);
            let mut audit = audit_template.clone();
            let value = match calc.amount(&code, prior, &mut audit) {
                Ok(value) => value,
                Err(error) => {
                    note(&mut problems, employee, error)?;
                    continue;
                }
            };
            if code == "ID_PPH21" {
                let prior = history.entry(employee).or_default();
                let gross = calc.prior_line("ID_TAX_GROSS")?;
                let deducted = calc.prior_line("ID_TAX_DEDUCTION")?;
                let withheld = value
                    .checked_neg()
                    .ok_or_else(|| Error::validation("PPh 21 amount overflow."))?;
                prior
                    .paid_mut(calc.recipient()?)
                    .add([gross, deducted, withheld], true)?;
            }
            amounts.push(audit.output(value));
        }
        refuse(tx, this.env(), problems).await?;
        Ok(Value::list(amounts))
    }
}

/// The codes of the company's own rules that belong to the taxable gross, for each structure with
/// the Indonesian tax rules. Stops when an own rule would be paid without a decision about its tax.
async fn taxable_rules(
    tx: &mut Transaction,
    env: &Env,
    structures: BTreeSet<i64>,
    at: Date,
) -> Result<BTreeMap<i64, Value>> {
    let mut rules = env
        .records("hr.salary.rule")?
        .search(
            tx,
            &Domain::and([
                Domain::condition(
                    "structure_id",
                    Operator::In,
                    structures.into_iter().collect::<Vec<_>>(),
                )?,
                Domain::or([
                    Domain::condition("effective_from", Operator::Eq, false)?,
                    Domain::condition("effective_from", Operator::Le, at.to_string())?,
                ]),
                Domain::or([
                    Domain::condition("effective_to", Operator::Eq, false)?,
                    Domain::condition("effective_to", Operator::Ge, at.to_string())?,
                ]),
            ]),
        )
        .await?
        .read_with(
            tx,
            &[
                "id",
                "structure_id",
                "sequence",
                "code",
                "affects_net",
                "id_tax_treatment",
            ],
            Load::Raw,
        )
        .await?;
    // the order in which the batch computes them
    rules.sort_by_key(|rule| (id(rule.get("sequence")).ok(), id(rule.get("id")).ok()));
    let mut undecided = BTreeSet::new();
    let mut late = BTreeSet::new();
    let mut gross = BTreeSet::new();
    let mut taxable = BTreeMap::<i64, Vec<Value>>::new();
    for rule in &rules {
        if text_of(rule.get("code"))? == "ID_TAX_GROSS" {
            taxable.insert(id(rule.get("structure_id"))?, Vec::new());
        }
    }
    for rule in &rules {
        let structure = id(rule.get("structure_id"))?;
        let Some(codes) = taxable.get_mut(&structure) else {
            continue;
        };
        let code = text_of(rule.get("code"))?;
        if code == "ID_TAX_GROSS" {
            gross.insert(structure);
        }
        if RULES.iter().any(|known| known.0 == code) {
            continue;
        }
        match text_of(rule.get("id_tax_treatment")) {
            Ok("taxable") if gross.contains(&structure) => {
                late.insert(code);
            }
            Ok("taxable") => codes.push(Value::str(code)),
            Ok(_) => {}
            Err(_) if flag(rule.get("affects_net")) => {
                undecided.insert(code);
            }
            Err(_) => {}
        }
    }
    let list = |codes: BTreeSet<&str>| codes.into_iter().collect::<Vec<_>>().join(", ");
    if !undecided.is_empty() {
        return Err(Error::validation(format!(
            "Choose the PPh 21 treatment of these salary rules: {}. They count in the net pay, and the Indonesian income tax has to include or leave out each of them.",
            list(undecided)
        )));
    }
    if !late.is_empty() {
        return Err(Error::validation(format!(
            "These taxable salary rules run after ID_TAX_GROSS: {}. Give them a lower sequence, so that the income tax includes them.",
            list(late)
        )));
    }
    Ok(taxable
        .into_iter()
        .map(|(structure, codes)| (structure, Value::list(codes)))
        .collect())
}

async fn contract_terms(
    tx: &mut Transaction,
    env: &Env,
    employees: Vec<i64>,
) -> Result<BTreeMap<i64, Terms>> {
    let mut terms = BTreeMap::<i64, Terms>::new();
    for contract in env
        .records("hr.employee.version")?
        .search(
            tx,
            &Domain::and([
                Domain::condition("employee_id", Operator::In, employees)?,
                Domain::condition("state", Operator::In, vec!["running", "expired"])?,
            ]),
        )
        .await?
        .read_with(tx, &["employee_id", "date_start", "date_end"], Load::Raw)
        .await?
    {
        terms
            .entry(id(contract.get("employee_id"))?)
            .or_default()
            .push((
                history::record_date(contract.get("date_start"))?,
                opt_date(contract.get("date_end"))?,
            ));
    }
    Ok(terms)
}

/// The last working day of the employees with a registered departure: the end of their last
/// contract. It is the end of employment of a contract that does not name another date.
async fn last_days(
    tx: &mut Transaction,
    env: &Env,
    terms: &BTreeMap<i64, Terms>,
) -> Result<BTreeMap<i64, Date>> {
    let departed = env
        .records("hr.employee")?
        .search(
            tx,
            &Domain::and([
                Domain::condition(
                    "id",
                    Operator::In,
                    terms.keys().copied().collect::<Vec<_>>(),
                )?,
                Domain::condition("departure_date", Operator::Ne, false)?,
                Domain::condition("active", Operator::In, vec![true, false])?,
            ]),
        )
        .await?;
    Ok(departed
        .ids()
        .into_iter()
        .filter_map(|employee| {
            let ends: Option<Vec<Date>> =
                terms.get(&employee)?.iter().map(|(_, end)| *end).collect();
            Some((employee, ends?.into_iter().max()?))
        })
        .collect())
}

async fn prepare_rows(
    this: &RecordSet<Run>,
    tx: &mut Transaction,
    mut items: Arc<[Value]>,
) -> Result<Arc<[Value]>> {
    this.ensure_one()?;
    let run = this.as_records();
    let header = run
        .read_with(
            tx,
            &["company_id", "date_from", "date_to", "kind", "structure_id"],
            Load::Raw,
        )
        .await?
        .pop()
        .ok_or_else(|| Error::validation("Missing payroll batch."))?;
    let company = id(header.get("company_id"))?;
    let period = history::record_date(header.get("date_to"))?;
    let start = history::record_date(header.get("date_from"))?;
    let kind = text_of(header.get("kind"))?.to_owned();
    if start.ymd().0 != period.ymd().0 || start.ymd().1 != period.ymd().1 || start.ymd().0 < 2024 {
        return Err(Error::validation(
            "Select one Indonesian payroll tax month from January 2024 onward.",
        ));
    }
    let currency = run
        .env()
        .records("res.company")?
        .browse([company])?
        .related(tx, "currency_id")
        .await?
        .cell(tx, "name")
        .await?;
    if !matches!(currency,Cell::Str(ref currency) if currency.as_ref()=="IDR") {
        return Err(Error::validation(
            "Indonesian statutory payroll requires the IDR company currency.",
        ));
    }

    let ids = items
        .iter()
        .map(|v| id(map(Some(v))?.get("contract_id")))
        .collect::<Result<Vec<_>>>()?;
    let mut profiles: BTreeMap<i64, Row> = this
        .env()
        .records("hr.employee.version")?
        .browse(ids)?
        .read_with(tx, PROFILE_FIELDS, Load::Raw)
        .await?
        .into_iter()
        .map(|r| Ok((id(r.get("id"))?, r)))
        .collect::<Result<_>>()?;
    let employees = profiles
        .values()
        .map(|profile| id(profile.get("employee_id")))
        .collect::<Result<_>>()?;
    let terms = contract_terms(tx, this.env(), employees).await?;
    let last_days = last_days(tx, this.env(), &terms).await?;
    for profile in profiles.values_mut() {
        if let Some(day) = last_days.get(&id(profile.get("employee_id"))?)
            && opt_date(profile.get("id_employment_end"))?.is_none()
        {
            profile.insert("id_employment_end".into(), Value::Date(*day));
        }
    }
    let structures = profiles
        .values()
        .map(|profile| id(profile.get("payroll_structure_id")))
        .collect::<Result<_>>()?;
    let taxable = taxable_rules(tx, this.env(), structures, period).await?;
    let header = Value::Map(Arc::new(header.into_iter().collect()));
    let profiles = profiles
        .into_iter()
        .map(|(id, row)| (id, Value::Map(Arc::new(row.into_iter().collect()))))
        .collect::<BTreeMap<_, _>>();
    let mut problems = Problems::new();
    for item in Arc::make_mut(&mut items) {
        let Value::Map(row) = item else {
            return Err(Error::validation("Invalid payroll context."));
        };
        let fields = Arc::make_mut(row);
        for (key, source) in [
            ("indonesian_segment_from", "date_from"),
            ("indonesian_segment_to", "date_to"),
        ] {
            let day = history::record_date(fields.get(source))?;
            fields.insert(key.into(), Value::Date(day));
        }
        let monthly = money(fields.get("monthly_wage"))?;
        fields.insert("indonesian_monthly_wage".into(), Value::Int(monthly));
        let profile = profiles
            .get(&id(fields.get("contract_id"))?)
            .ok_or_else(|| Error::validation("Contract payroll profile is inaccessible."))?;
        fields.insert("indonesian_payroll_profile".into(), profile.clone());
        fields.insert("indonesian_payroll_header".into(), header.clone());
        let structure = id(map(Some(profile))?.get("payroll_structure_id"))?;
        if let Some(codes) = taxable.get(&structure) {
            fields.insert("indonesian_taxable_rules".into(), codes.clone());
        }
        let employee = id(fields.get("employee_id"))?;
        let calc = CalcRow {
            ctx: fields,
            profile: map(Some(profile))?,
            run_kind: &kind,
            period,
        };
        let terms = terms
            .get(&employee)
            .ok_or_else(|| Error::validation("Contract payroll profile is inaccessible."))?;
        if let Err(error) = calc.check_dates(terms) {
            note(&mut problems, employee, error)?;
        }
    }
    refuse(tx, this.env(), problems).await?;
    Ok(items)
}

/// A rule's batch covers one structure. Two different structures for the same worker
/// must be approved sequentially so the second payroll can include the first withholding.
async fn ensure_single_structure(
    tx: &mut Transaction,
    env: &Env,
    company: i64,
    start: Date,
    end: Date,
    employees: &[i64],
) -> Result<()> {
    let domain = Domain::and([
        Domain::condition("company_id", Operator::Eq, company)?,
        Domain::condition("employee_id", Operator::In, employees.to_vec())?,
        Domain::condition("state", Operator::In, vec!["running", "expired"])?,
        Domain::condition("payroll_structure_id", Operator::Ne, false)?,
        Domain::condition("date_start", Operator::Le, end.to_string())?,
        Domain::or([
            Domain::condition("date_end", Operator::Eq, false)?,
            Domain::condition("date_end", Operator::Ge, start.to_string())?,
        ]),
    ]);
    let rows = env
        .records("hr.employee.version")?
        .search(tx, &domain)
        .await?
        .read_with(tx, &["employee_id", "payroll_structure_id"], Load::Raw)
        .await?;
    let mut assignments = BTreeMap::new();
    for row in rows {
        let structure = id(row.get("payroll_structure_id"))?;
        if assignments
            .insert(id(row.get("employee_id"))?, structure)
            .is_some_and(|old| old != structure)
        {
            return Err(Error::validation(
                "A worker changed salary structures within this period. Create a batch per structure and approve the worker’s contract segments chronologically for PPh 21.",
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod contract_tests {
    use super::*;

    #[test]
    fn fixed_term_final_day_counts_and_calendar_anniversaries_handle_leap_months() {
        let start = Date::from_ymd(2024, 1, 1).unwrap();
        let end = Date::from_ymd(2024, 12, 31).unwrap();
        assert_eq!(
            months_milli(start, Date::from_days(end.days() + 1)).unwrap(),
            12_000
        );
        assert_eq!(
            months_milli(
                Date::from_ymd(2024, 1, 31).unwrap(),
                Date::from_ymd(2024, 2, 29).unwrap()
            )
            .unwrap(),
            1_000
        );
        assert!(months_milli(end, start).is_err());
    }
}

#[erp_sdk::__private::linkme::distributed_slice(erp_sdk::access::GOVERNANCE)]
#[linkme(crate = erp_sdk::__private::linkme)]
static ACCESS_PROTECTION: erp_sdk::access::GovernanceDecl = erp_sdk::access::GovernanceDecl {
    addon: "l10n_id_hr_payroll",
    groups: &[],
    models: true,
};
