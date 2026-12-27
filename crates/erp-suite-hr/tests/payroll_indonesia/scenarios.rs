// SPDX-License-Identifier: MIT OR Apache-2.0
//! What the Indonesian rules pay, withhold and declare. Each scenario runs in a company of its own.
use super::*;
use erp_orm::Orm;
use erp_sdk::Domain;
use serde_json::json;

fn day(year: i32, month: u32, day: u32) -> Date {
    Date::from_ymd(year, month, day).unwrap()
}
fn last_day(month: u32) -> u32 {
    let next = if month == 12 {
        day(2027, 1, 1)
    } else {
        day(2026, month + 1, 1)
    };
    Date::from_days(next.days() - 1).ymd().2
}
fn rupiah(amount: i64) -> Cell {
    Cell::Decimal(Decimal::from(amount))
}

/// A company with the Indonesian rules on one salary structure, inside a transaction that is
/// never committed.
struct Office {
    tx: Transaction,
    company: i64,
    structure: i64,
}

impl Office {
    async fn open(orm: &Orm, company: i64) -> Self {
        let mut tx = erp_testkit::begin_audited_fixture_with(
            orm,
            erp_orm::BeginOptions::new(SUPERUSER_ID)
                .context(Context::new().with_company_id(company)),
        )
        .await
        .unwrap();
        let structure = create(&mut tx, "hr.payroll.structure", named("Indonesia", company)).await;
        structure
            .call::<_, bool>(&mut tx, "action_install_indonesia_rules", ())
            .await
            .unwrap();
        Self {
            tx,
            company,
            structure: structure.int().unwrap(),
        }
    }

    async fn employee(&mut self, name: &str) -> i64 {
        create(&mut self.tx, "hr.employee", named(name, self.company))
            .await
            .int()
            .unwrap()
    }

    /// A contract of 10,000,000 a month for a permanent K/0 employee, except for what `vals` says.
    async fn contract(&mut self, employee: i64, from: Date, vals: RawVals) -> Records {
        let mut contract = vals
            .set_cell("employee_id", Cell::Id(employee))
            .set_cell("name", Cell::Str(format!("Contract {from}").into()))
            .set_cell("date_start", Cell::Date(from));
        for (field, value) in [
            ("payroll_structure_id", Cell::Id(self.structure)),
            ("id_tax_recipient", Cell::Str("employee".into())),
            ("id_ptkp", Cell::Str("K/0".into())),
            ("id_jkk_risk", Cell::Str("none".into())),
            ("id_payroll_tin", Cell::Str("0000000000000001".into())),
            ("wage", rupiah(10_000_000)),
        ] {
            if !contract.contains(field) {
                contract = contract.set_cell(field, value);
            }
        }
        create(&mut self.tx, "hr.employee.version", contract).await
    }

    /// Another salary structure, without the Indonesian rules.
    async fn plain_structure(&mut self, name: &str) -> i64 {
        let plain = create(
            &mut self.tx,
            "hr.payroll.structure",
            named(name, self.company),
        )
        .await
        .int()
        .unwrap();
        let allowance = named("Allowance", self.company)
            .set_cell("structure_id", Cell::Id(plain))
            .set_cell("code", Cell::Str("ALLOWANCE".into()))
            .set_cell("kind", Cell::Str("wage".into()));
        create(&mut self.tx, "hr.salary.rule", allowance).await;
        plain
    }

    /// A draft batch with the inputs of its employees.
    async fn batch(
        &mut self,
        kind: &str,
        from: Date,
        to: Date,
        inputs: &[(i64, &str, i64)],
    ) -> Records {
        let batch = create(
            &mut self.tx,
            "hr.payslip.run",
            named(&format!("{kind} {from}"), self.company)
                .set_cell("kind", Cell::Str(kind.into()))
                .set_cell("structure_id", Cell::Id(self.structure))
                .set_cell("date_from", Cell::Date(from))
                .set_cell("date_to", Cell::Date(to)),
        )
        .await;
        for (employee, code, amount) in inputs {
            self.input(&batch, *employee, None, code, *amount).await;
        }
        batch
    }

    async fn input(
        &mut self,
        batch: &Records,
        employee: i64,
        contract: Option<&Records>,
        code: &str,
        amount: i64,
    ) {
        let mut vals = RawVals::new()
            .set_cell("company_id", Cell::Id(self.company))
            .set_cell("run_id", Cell::Id(batch.int().unwrap()))
            .set_cell("employee_id", Cell::Id(employee))
            .set_cell("code", Cell::Str(code.into()))
            .set_cell("amount", rupiah(amount));
        if let Some(contract) = contract {
            vals = vals.set_cell("contract_id", Cell::Id(contract.int().unwrap()));
        }
        create(&mut self.tx, "hr.payslip.input", vals).await;
    }

    async fn compute(&mut self, batch: &Records) {
        batch
            .call::<_, ()>(&mut self.tx, "action_compute", ())
            .await
            .unwrap();
    }

    /// The message of a refused computation; the batch stays a draft.
    async fn refused(&mut self, batch: &Records) -> String {
        self.tx
            .savepoint(async |tx| batch.call::<_, ()>(tx, "action_compute", ()).await)
            .await
            .unwrap_err()
            .to_string()
    }

    async fn approve(&mut self, batch: &Records) {
        self.compute(batch).await;
        batch
            .call::<_, ()>(&mut self.tx, "action_approve", ())
            .await
            .unwrap();
    }

    /// The regular payroll of a whole month of 2026, a draft.
    async fn month(&mut self, month: u32, inputs: &[(i64, &str, i64)]) -> Records {
        let (from, to) = (day(2026, month, 1), day(2026, month, last_day(month)));
        self.batch("regular", from, to, inputs).await
    }

    async fn approve_months(&mut self, months: std::ops::RangeInclusive<u32>) {
        for month in months {
            let batch = self.month(month, &[]).await;
            self.approve(&batch).await;
        }
    }

    /// The amount of a rule and what its calculation keeps, for each contract of the employee in
    /// the batch, by start date.
    async fn lines(
        &mut self,
        batch: &Records,
        employee: i64,
        code: &str,
    ) -> Vec<(i64, serde_json::Value)> {
        let domain = json!([
            ["slip_id.run_id", "=", batch.int().unwrap()],
            ["slip_id.employee_id", "=", employee],
            ["code", "=", code]
        ]);
        let found = self
            .tx
            .env()
            .records("hr.payslip.line")
            .unwrap()
            .search(&mut self.tx, &Domain::from_json(&domain).unwrap())
            .await
            .unwrap();
        let mut lines = Vec::new();
        for line in found.iter() {
            let slip = line.related(&mut self.tx, "slip_id").await.unwrap();
            let Cell::Date(from) = slip.cell(&mut self.tx, "date_from").await.unwrap() else {
                panic!("{code}: no start")
            };
            let Cell::Decimal(amount) = line.cell(&mut self.tx, "amount").await.unwrap() else {
                panic!("{code}: no amount")
            };
            let Cell::Str(snapshot) = line.cell(&mut self.tx, "calculation").await.unwrap() else {
                panic!("{code}: no calculation")
            };
            let snapshot: serde_json::Value = serde_json::from_str(&snapshot).unwrap();
            let amount = i64::try_from(amount).unwrap();
            lines.push((from, amount, snapshot["localized"].clone()));
        }
        lines.sort_by_key(|(from, ..)| *from);
        lines
            .into_iter()
            .map(|(_, amount, kept)| (amount, kept))
            .collect()
    }

    async fn amounts(&mut self, batch: &Records, employee: i64, code: &str) -> Vec<i64> {
        let lines = self.lines(batch, employee, code).await;
        lines.into_iter().map(|(amount, _)| amount).collect()
    }

    /// The text of a declaration of an approved batch, or the message of its refusal.
    async fn export(
        &mut self,
        batch: &Records,
        channel: &str,
        supplements: serde_json::Value,
    ) -> Result<String, String> {
        let text = |value: &str| Cell::Str(value.into());
        let form = create(
            &mut self.tx,
            "hr.payroll.id.export",
            RawVals::new()
                .set_cell("run_id", Cell::Id(batch.int().unwrap()))
                .set_cell("channel", text(channel))
                .set_cell("reporting_date", Cell::Date(day(2026, 12, 31)))
                .set_cell("supplements", text(&supplements.to_string()))
                .set_cell("business_id", text("0000000000000001000000"))
                .set_cell("taxpayer_id", text("0000000000000001"))
                .set_cell("bpjs_employer", text("TEST001")),
        )
        .await;
        let action = self
            .tx
            .savepoint(async |tx| form.call::<_, Value>(tx, "action_download", ()).await)
            .await
            .map_err(|error| error.to_string())?;
        let Value::Str(url) = action.dict().unwrap().get("url").unwrap() else {
            panic!("no file")
        };
        let file = url.trim_start_matches("/erp/content/");
        let file = file.split('?').next().unwrap().parse().unwrap();
        let bytes = erp_sdk::attachments::read(&mut self.tx, file, 64 * 1024)
            .await
            .unwrap();
        Ok(String::from_utf8(bytes.to_vec()).unwrap())
    }
}

/// A company for each scenario, in rupiah.
async fn companies(count: usize) -> (TestDb, Orm, Vec<i64>) {
    let (db, orm, mut tx, main) = installed_company(false).await;
    let main = tx.env().records("res.company").unwrap().browse([main]);
    let currency = main.unwrap().cell(&mut tx, "currency_id").await.unwrap();
    let mut companies = Vec::new();
    for number in 1..=count {
        let vals = RawVals::new()
            .set_cell("name", Cell::Str(format!("Office {number}").into()))
            .set_cell("currency_id", currency.clone());
        companies.push(create(&mut tx, "res.company", vals).await.int().unwrap());
    }
    tx.commit().await.unwrap();
    (db, orm, companies)
}

/// Two employees miss the same setting and one misses another: one message names all three.
async fn a_setup_error_names_its_employees(mut office: Office) {
    for (name, vals) in [
        ("Complete", RawVals::new()),
        (
            "First in JKN",
            RawVals::new().set_cell("id_jkn", Cell::Bool(true)),
        ),
        (
            "Second in JKN",
            RawVals::new().set_cell("id_jkn", Cell::Bool(true)),
        ),
    ] {
        let person = office.employee(name).await;
        office.contract(person, day(2026, 1, 1), vals).await;
    }
    let march = office.month(3, &[]).await;
    let error = office.refused(&march).await;
    assert!(
        error.contains("First in JKN, Second in JKN: Set the regional minimum wage")
            && !error.contains("Complete"),
        "{error}"
    );
}

/// A bonus dated 28 March joins the salary that was approved for the whole of March: 9% of
/// 20,000,000 is due, less the 200,000 on the salary. A batch of 20 December after the salary of
/// December leaves the settled year as it is.
async fn approvals_of_the_month_count_whatever_their_dates(mut office: Office) {
    let position = |person: i64| json!({ person.to_string(): { "Position": "Staff" } });
    let person = office.employee("March bonus").await;
    let march_only = RawVals::new().set_cell("date_end", Cell::Date(day(2026, 3, 31)));
    office.contract(person, day(2026, 3, 1), march_only).await;
    let salary = office.month(3, &[]).await;
    office.approve(&salary).await;
    let on = day(2026, 3, 28);
    let bonus = office
        .batch("adjustment", on, on, &[(person, "ID_VARIABLE", 10_000_000)])
        .await;
    office.approve(&bonus).await;
    let (tax, kept) = office.lines(&bonus, person, "ID_PPH21").await.remove(0);
    assert_eq!(tax, -1_600_000);
    assert_eq!(kept["already_withheld"], 200_000);
    for (batch, gross) in [(&bonus, 20_000_000), (&salary, 10_000_000)] {
        let file = office
            .export(batch, "bpmp", position(person))
            .await
            .unwrap();
        assert!(file.contains(&format!("<Gross>{gross}</Gross>")), "{file}");
    }

    let person = office.employee("November starter").await;
    let wage = RawVals::new().set_cell("wage", rupiah(100_000_000));
    office.contract(person, day(2026, 11, 1), wage).await;
    office.approve_months(11..=12).await;
    let allowance = office
        .batch(
            "thr",
            day(2026, 12, 1),
            day(2026, 12, 20),
            &[(person, "ID_THR_ELIGIBLE", 0)],
        )
        .await;
    office.compute(&allowance).await;
    assert_eq!(office.amounts(&allowance, person, "ID_PPH21").await, [0]);
}

/// The fields that a BPA1 needs for one employee whose whole pay is salary.
fn salary_only(employee: i64, gross: i64) -> serde_json::Value {
    json!({ employee.to_string(): {
        "Position": "Staff", "SalaryPensionJhtTht": gross, "OtherBenefit": 0,
        "IncomeTaxBenefit": 0, "Honorarium": 0, "InsurancePaidByEmployer": 0, "Natura": 0,
        "TantiemBonusThr": 0, "PensionContributionJhtThtFee": 0, "Zakat": 0
    }})
}

/// The settlement of a permanent employee leaves out the fees of the months before, which were
/// taxed and filed on BP21, also when service counts from the first fee.
async fn each_recipient_type_is_settled_on_its_own(mut office: Office) {
    let kind = |recipient: &str| {
        RawVals::new()
            .set_cell("id_tax_recipient", Cell::Str(recipient.into()))
            .set_cell("id_ptkp", Cell::Str("TK/0".into()))
    };
    let person = office.employee("Permanent since June").await;
    let until =
        |vals: RawVals, month, last| vals.set_cell("date_end", Cell::Date(day(2026, month, last)));
    office
        .contract(person, day(2026, 4, 1), until(kind("professional"), 5, 31))
        .await;
    let since_april = kind("employee").set_cell("id_service_start", Cell::Date(day(2026, 4, 1)));
    office.contract(person, day(2026, 6, 1), since_april).await;
    let switched = office.employee("Permanent since 16 June").await;
    office
        .contract(
            switched,
            day(2026, 6, 1),
            until(kind("professional"), 6, 15),
        )
        .await;
    office
        .contract(switched, day(2026, 6, 16), until(kind("employee"), 6, 30))
        .await;
    office.approve_months(4..=5).await;
    let june = office.month(6, &[]).await;
    office.approve(&june).await;
    // half a month as each type: 5% on half of the fee, and no TER below 5,400,000
    assert_eq!(
        office.amounts(&june, switched, "ID_PPH21").await,
        [-125_000, 0]
    );
    let extra = json!({
        person.to_string(): { "Position": "Staff" },
        switched.to_string(): {
            "Position": "Staff", "TaxObjectCode": "21-100-07", "Rate": "5", "Document": "Other",
            "DocumentNumber": "FEE/06", "DocumentDate": "2026-06-30",
            "IDPlaceOfBusinessActivityOfIncomeRecipient": "0000000000000001000000"
        }
    });
    let salaries = office.export(&june, "bpmp", extra.clone()).await.unwrap();
    assert_eq!(salaries.matches("<MmPayroll>").count(), 2, "{salaries}");
    let fees = office.export(&june, "bp21", extra).await.unwrap();
    assert_eq!(fees.matches("<Bp21>").count(), 1, "{fees}");
    for file in [salaries, fees] {
        assert!(file.contains("<Gross>5000000</Gross>"), "{file}");
    }

    office.approve_months(7..=11).await;
    let december = office.month(12, &[]).await;
    office.approve(&december).await;
    let (tax, kept) = office.lines(&december, person, "ID_PPH21").await.remove(0);
    assert_eq!(kept["annual_gross"], 70_000_000);
    assert_eq!(kept["employment_months"], 7);
    assert_eq!(kept["annual_due"], 625_000);
    assert_eq!(tax, 575_000);
    let file = office
        .export(&december, "bpa1", salary_only(person, 70_000_000))
        .await
        .unwrap();
    assert!(
        file.contains("<TaxPeriodMonthStart>6</TaxPeriodMonthStart>"),
        "{file}"
    );
}

/// The inputs for earlier pay, `YTD` for the months before and `MTD` for the same month.
fn earlier_pay(
    person: i64,
    codes: [&'static str; 3],
    amounts: [i64; 3],
) -> Vec<(i64, &'static str, i64)> {
    let pairs = codes.into_iter().zip(amounts);
    pairs.map(|(code, amount)| (person, code, amount)).collect()
}
const YTD: [&str; 3] = ["ID_YTD_GROSS", "ID_YTD_DEDUCTION", "ID_YTD_WITHHELD"];
const MTD: [&str; 3] = ["ID_MTD_GROSS", "ID_MTD_DEDUCTION", "ID_MTD_WITHHELD"];

/// Payroll starts in July: December names the months without a payslip, also a month that is
/// computed and not approved, until the pay of the earlier system is entered.
async fn december_needs_the_pay_of_the_whole_year(mut office: Office) {
    let person = office.employee("Paid elsewhere until June").await;
    office
        .contract(person, day(2026, 1, 1), RawVals::new())
        .await;
    office.approve_months(7..=10).await;
    let november = office.month(11, &[]).await;
    office.compute(&november).await;
    let december = office.month(12, &[]).await;
    let error = office.refused(&december).await;
    assert!(
        error.contains("Paid elsewhere until June: ")
            && error.contains("January, February, March, April, May, June, November 2026"),
        "{error}"
    );
    office.approve(&november).await;
    let error = office.refused(&december).await;
    assert!(error.contains("May, June 2026"), "{error}");

    let amounts = [60_000_000, 0, 1_200_000];
    let mut inputs = earlier_pay(person, YTD, amounts).into_iter();
    let (_, code, amount) = inputs.next().unwrap();
    office.input(&december, person, None, code, amount).await;
    let error = office.refused(&december).await;
    assert!(error.contains("ID_YTD_WITHHELD together"), "{error}");
    for (_, code, amount) in inputs {
        office.input(&december, person, None, code, amount).await;
    }
    office.approve(&december).await;
    let (tax, kept) = office.lines(&december, person, "ID_PPH21").await.remove(0);
    assert_eq!(tax, -575_000);
    assert_eq!(kept["annual_gross"], 120_000_000);
    assert_eq!(kept["already_withheld"], 2_200_000);
    assert_eq!(kept["ID_YTD_GROSS"], 60_000_000);
    let file = office
        .export(&december, "bpa1", salary_only(person, 120_000_000))
        .await
        .unwrap();
    assert!(
        file.contains("<Article21IncomeTax>2200000</Article21IncomeTax>"),
        "{file}"
    );
}

/// Pay on a structure without the Indonesian rules, until 15 November, is entered once: for the
/// month of the change with its own inputs, for the months before with the settlement.
async fn pay_on_another_structure_is_entered_once(mut office: Office) {
    let plain = office.plain_structure("Trainees").await;
    let person = office.employee("Trainee until November").await;
    let trainee = RawVals::new()
        .set_cell("payroll_structure_id", Cell::Id(plain))
        .set_cell("date_end", Cell::Date(day(2026, 11, 15)));
    office.contract(person, day(2026, 10, 1), trainee).await;
    let since_october = RawVals::new().set_cell("id_service_start", Cell::Date(day(2026, 10, 1)));
    office
        .contract(person, day(2026, 11, 16), since_october)
        .await;
    for month in 10..=11 {
        let batch = office.month(month, &[]).await;
        let other = RawVals::new().set_cell("structure_id", Cell::Id(plain));
        batch.write(&mut office.tx, other).await.unwrap();
        office.approve(&batch).await;
    }

    let november = office.month(11, &[]).await;
    let error = office.refused(&november).await;
    assert!(
        error.contains("Trainee until November: Earlier pay of November 2026")
            && error.contains("ID_MTD_GROSS"),
        "{error}"
    );
    for (_, code, amount) in earlier_pay(person, MTD, [5_000_000, 0, 0]) {
        office.input(&november, person, None, code, amount).await;
    }
    office.approve(&november).await;
    assert_eq!(
        office.amounts(&november, person, "ID_PPH21").await,
        [-200_000]
    );
    let position = json!({ person.to_string(): { "Position": "Staff" } });
    let file = office.export(&november, "bpmp", position).await.unwrap();
    assert!(file.contains("<Gross>10000000</Gross>"), "{file}");

    let december = office.month(12, &[]).await;
    let error = office.refused(&december).await;
    assert!(error.contains("the pay of October 2026"), "{error}");
    for (_, code, amount) in earlier_pay(person, YTD, [10_000_000, 0, 0]) {
        office.input(&december, person, None, code, amount).await;
    }
    office.approve(&december).await;
    let (tax, kept) = office.lines(&december, person, "ID_PPH21").await.remove(0);
    assert_eq!((tax, &kept["annual_gross"]), (200_000, &json!(30_000_000)));
    assert_eq!(kept["employment_months"], 3);

    // a later batch of the year reads the amounts from the approved payslips
    let bonus = [(person, "ID_VARIABLE", 1_000_000)];
    let (from, to) = (day(2026, 12, 1), day(2026, 12, 31));
    let bonus = office.batch("adjustment", from, to, &bonus).await;
    office.approve(&bonus).await;
    let (_, kept) = office.lines(&bonus, person, "ID_PPH21").await.remove(0);
    assert_eq!(kept["annual_gross"], 31_000_000);
    let gross = salary_only(person, 31_000_000);
    office.export(&bonus, "bpa1", gross).await.unwrap();

    let freelancer = office.employee("Freelancer").await;
    let fees = RawVals::new().set_cell("id_tax_recipient", Cell::Str("professional".into()));
    office.contract(freelancer, day(2026, 12, 1), fees).await;
    let inputs = earlier_pay(freelancer, YTD, [0; 3]);
    let batch = office.batch("adjustment", from, to, &inputs).await;
    let error = office.refused(&batch).await;
    assert!(error.contains("Freelancer: Remove ID_YTD_GROSS"), "{error}");
}

/// A company's own bonus of 10,000,000 stops the batch until its rule says whether it is taxable:
/// then 9% of 20,000,000 is withheld, or 2% of the salary alone. A rule outside the net pay needs
/// no answer, and a taxable rule after the gross is refused.
async fn own_rules_need_a_tax_treatment(mut office: Office) {
    let mut rules = Vec::new();
    for (code, net) in [("PROJECT_BONUS", true), ("COST_CENTER", false)] {
        let rule = named(code, office.company)
            .set_cell("structure_id", Cell::Id(office.structure))
            .set_cell("code", Cell::Str(code.into()))
            .set_cell("sequence", Cell::Int(35))
            .set_cell("affects_net", Cell::Bool(net))
            .set_cell("amount", rupiah(10_000_000));
        rules.push(create(&mut office.tx, "hr.salary.rule", rule).await);
    }
    let bonus = rules.remove(0);
    let person = office.employee("Project lead").await;
    office
        .contract(person, day(2026, 1, 1), RawVals::new())
        .await;
    let march = office.month(3, &[]).await;
    let error = office.refused(&march).await;
    assert!(
        error.contains("PPh 21 treatment of these salary rules: PROJECT_BONUS."),
        "{error}"
    );
    for (treatment, gross, tax) in [
        ("taxable", 20_000_000, -1_800_000),
        ("not_taxable", 10_000_000, -200_000),
    ] {
        let treatment = RawVals::new().set_cell("id_tax_treatment", Cell::Str(treatment.into()));
        bonus.write(&mut office.tx, treatment).await.unwrap();
        office.compute(&march).await;
        for (code, amount) in [("ID_TAX_GROSS", gross), ("ID_PPH21", tax)] {
            assert_eq!(office.amounts(&march, person, code).await, [amount]);
        }
        march
            .call::<_, ()>(&mut office.tx, "action_reset", ())
            .await
            .unwrap();
    }
    let late = RawVals::new()
        .set_cell("id_tax_treatment", Cell::Str("taxable".into()))
        .set_cell("sequence", Cell::Int(500));
    bonus.write(&mut office.tx, late).await.unwrap();
    let error = office.refused(&march).await;
    assert!(
        error.contains("run after ID_TAX_GROSS: PROJECT_BONUS."),
        "{error}"
    );
}

/// One batch pays an employee, a director on another structure and a freelancer without a PTKP.
/// The files hold who belongs in them; what is missing names the person, and an entry on the
/// contract repairs the approved batch.
async fn a_mixed_batch_can_be_declared(mut office: Office) {
    let text = |value: &str| Cell::Str(value.into());
    let plain = office.plain_structure("Directors").await;
    let person = office.employee("Insured employee").await;
    let insured = RawVals::new().set_cell("id_jht", Cell::Bool(true));
    let insured = office.contract(person, day(2026, 1, 1), insured).await;
    let director = office.employee("Director").await;
    let other = RawVals::new().set_cell("payroll_structure_id", Cell::Id(plain));
    office.contract(director, day(2026, 1, 1), other).await;
    let freelancer = office.employee("Freelancer").await;
    let fees = RawVals::new()
        .set_cell("id_tax_recipient", text("professional"))
        .set_cell("id_ptkp", Cell::Null);
    let fees = office.contract(freelancer, day(2026, 1, 1), fees).await;
    let march = office.month(3, &[]).await;
    let everybody = RawVals::new().set_cell("structure_id", Cell::Null);
    march.write(&mut office.tx, everybody).await.unwrap();
    office.approve(&march).await;

    let extra = json!({
        person.to_string(): { "Position": "Staff" },
        freelancer.to_string(): {
            "TaxObjectCode": "21-100-07", "Rate": "5", "Document": "Other",
            "DocumentNumber": "FEE/03", "DocumentDate": "2026-03-31",
            "IDPlaceOfBusinessActivityOfIncomeRecipient": "0000000000000001000000"
        }
    });
    let salaries = office.export(&march, "bpmp", extra.clone()).await.unwrap();
    assert_eq!(salaries.matches("<MmPayroll>").count(), 1, "{salaries}");
    for (channel, message, contract, field, value, expected) in [
        (
            "bp21",
            "Freelancer: Enter the PTKP status",
            &fees,
            "id_ptkp",
            "TK/0",
            "<StatusTaxExemption>TK/0</StatusTaxExemption>",
        ),
        (
            "sipp",
            "Insured employee: Enter the participant registration number",
            &insured,
            "id_payroll_kpj",
            "00000123456",
            "\"00000123456\",2026-03,10000000",
        ),
    ] {
        let error = office.export(&march, channel, extra.clone()).await;
        let error = error.unwrap_err();
        assert!(error.contains(message), "{error}");
        contract
            .write(&mut office.tx, RawVals::new().set_cell(field, text(value)))
            .await
            .unwrap();
        let file = office.export(&march, channel, extra.clone()).await.unwrap();
        assert!(file.contains(expected), "{file}");
    }
}

async fn yearly_tax() {
    let (_db, orm, companies) = companies(6).await;
    let mut open = companies.into_iter();
    let mut office = async || Office::open(&orm, open.next().unwrap()).await;
    approvals_of_the_month_count_whatever_their_dates(office().await).await;
    each_recipient_type_is_settled_on_its_own(office().await).await;
    december_needs_the_pay_of_the_whole_year(office().await).await;
    pay_on_another_structure_is_entered_once(office().await).await;
    own_rules_need_a_tax_treatment(office().await).await;
    a_mixed_batch_can_be_declared(office().await).await;
}
#[test]
fn income_tax_is_settled_on_the_whole_month_and_year() {
    run_db(yearly_tax);
}

/// Who got the holiday allowance in March gets none in December, unless the officer says that it
/// is due again; a colleague who was left out in March is paid in December.
async fn the_holiday_allowance_is_paid_once_a_year(mut office: Office) {
    let mut people = Vec::new();
    for name in ["Paid in March", "Paid in December"] {
        let person = office.employee(name).await;
        let from = day(2023, 1, 1);
        office.contract(person, from, RawVals::new()).await;
        people.push(person);
    }
    let (from, to) = (day(2026, 3, 1), day(2026, 3, 20));
    let skip = [(people[1], "ID_THR_ELIGIBLE", 0)];
    let march = office.batch("thr", from, to, &skip).await;
    office.approve(&march).await;
    // the yearly settlement of December is not the subject here
    let months: Vec<_> = people
        .iter()
        .flat_map(|person| earlier_pay(*person, YTD, [0; 3]))
        .collect();
    let (from, to) = (day(2026, 12, 1), day(2026, 12, 25));
    let december = office.batch("thr", from, to, &months).await;
    office.compute(&december).await;
    let (amount, kept) = office.lines(&december, people[0], "ID_THR").await.remove(0);
    assert_eq!(amount, 0);
    assert_eq!(kept["already_paid_on"], "2026-03-20");
    assert_eq!(
        office.amounts(&december, people[1], "ID_THR").await,
        [10_000_000]
    );
    december
        .call::<_, ()>(&mut office.tx, "action_reset", ())
        .await
        .unwrap();
    office
        .input(&december, people[0], None, "ID_THR_ELIGIBLE", 1)
        .await;
    office.compute(&december).await;
    for person in people {
        assert_eq!(
            office.amounts(&december, person, "ID_THR").await,
            [10_000_000]
        );
    }
}

/// In June one contract ends without a word on the employment, one is renewed, and one goes on
/// after the end of the employment. Each stops the batch until its dates say what happened. Then
/// the leaver's last contract pays BPJS once, and the renewed one pays the compensation.
async fn contract_dates_that_contradict_stop_the_batch(mut office: Office) {
    let middle = Cell::Date(day(2026, 6, 15));
    let insured = || {
        RawVals::new()
            .set_cell("id_jkn", Cell::Bool(true))
            .set_cell("id_jht", Cell::Bool(true))
            .set_cell("id_jp", Cell::Bool(true))
            .set_cell("id_minimum_wage", rupiah(5_000_000))
            .set_cell("id_pkwt_start", Cell::Date(day(2025, 6, 16)))
    };
    let year_ago = day(2025, 6, 16);
    let leaver = office.employee("Leaver").await;
    let ends = insured().set_cell("date_end", middle.clone());
    let left = office.contract(leaver, year_ago, ends.clone()).await;
    let renewed = office.employee("Renewed").await;
    let ends = ends.set_cell("id_employment_end", middle.clone());
    let first = office.contract(renewed, year_ago, ends).await;
    office.contract(renewed, day(2026, 6, 16), insured()).await;
    let open = office.employee("Still open").await;
    let goes_on = RawVals::new().set_cell("id_employment_end", middle.clone());
    let goes_on = office.contract(open, day(2026, 1, 1), goes_on).await;

    let june = office.month(6, &[]).await;
    let error = office.refused(&june).await;
    for message in [
        "Leaver: The contract ends on 2026-06-15, before the end of the month.",
        "Renewed: End of employment for final tax is 2026-06-15, but another contract follows",
        "Still open: End of employment for final tax is 2026-06-15, but the contract goes on",
    ] {
        assert!(error.contains(message), "{error}");
    }
    let july = office.month(7, &[]).await;
    let error = office.refused(&july).await;
    assert!(
        error.contains("Still open: ") && !error.contains("Leaver") && !error.contains("Renewed"),
        "{error}"
    );

    for (contract, field, value) in [
        (&left, "id_employment_end", middle.clone()),
        (&first, "id_employment_end", Cell::Null),
        (&goes_on, "date_end", middle),
    ] {
        contract
            .write(&mut office.tx, RawVals::new().set_cell(field, value))
            .await
            .unwrap();
    }
    for person in [leaver, open] {
        for (_, code, amount) in earlier_pay(person, YTD, [0; 3]) {
            office.input(&june, person, None, code, amount).await;
        }
    }
    for code in ["ID_PKWT_DUE", "ID_PKWT_TAX_TREATMENT"] {
        office.input(&june, renewed, Some(&first), code, 1).await;
    }
    office.approve(&june).await;
    for (code, amount) in [
        ("ID_JKN_EE", -100_000),
        ("ID_JHT_EE", -200_000),
        ("ID_JP_EE", -100_000),
    ] {
        assert_eq!(office.amounts(&june, leaver, code).await, [amount]);
        assert_eq!(office.amounts(&june, renewed, code).await, [0, amount]);
    }
    assert_eq!(
        office.amounts(&june, renewed, "ID_PKWT").await,
        [10_000_000, 0]
    );
    assert_eq!(office.amounts(&june, open, "ID_BASIC").await, [5_000_000]);
    office.compute(&july).await;
    for (person, paid) in [
        (leaver, vec![]),
        (renewed, vec![10_000_000]),
        (open, vec![]),
    ] {
        assert_eq!(office.amounts(&july, person, "ID_BASIC").await, paid);
    }
}

/// After a raise with a new contract the allowance needs the start of the service: without it the
/// employee of six years would get the allowance of three months.
async fn an_earlier_contract_needs_the_start_of_the_service(mut office: Office) {
    let person = office.employee("Raised in January").await;
    let until = RawVals::new().set_cell("date_end", Cell::Date(day(2025, 12, 31)));
    office.contract(person, day(2020, 1, 1), until).await;
    let raised = office
        .contract(person, day(2026, 1, 1), RawVals::new())
        .await;
    let (from, to) = (day(2026, 3, 1), day(2026, 3, 20));
    let allowance = office.batch("thr", from, to, &[]).await;
    let error = office.refused(&allowance).await;
    assert!(
        error.contains("Raised in January: Set Continuous employment start"),
        "{error}"
    );
    let march = office.month(3, &[]).await;
    office.compute(&march).await;
    let december = office.month(12, &[]).await;
    let error = office.refused(&december).await;
    assert!(error.contains("Set Continuous employment start"), "{error}");
    let since = RawVals::new().set_cell("id_service_start", Cell::Date(day(2020, 1, 1)));
    raised.write(&mut office.tx, since).await.unwrap();
    office.compute(&allowance).await;
    assert_eq!(
        office.amounts(&allowance, person, "ID_THR").await,
        [10_000_000]
    );
}

/// A daily worker who gets nothing from a batch needs no number of paid days in it and no BP21.
async fn a_daily_worker_without_pay_needs_no_days(mut office: Office) {
    let daily = |from| {
        RawVals::new()
            .set_cell("id_tax_recipient", Cell::Str("daily".into()))
            .set_cell("id_service_start", Cell::Date(from))
    };
    let mut people = Vec::new();
    for (name, from) in [
        ("One year", day(2025, 1, 1)),
        ("Two weeks", day(2026, 3, 6)),
    ] {
        let person = office.employee(name).await;
        office.contract(person, from, daily(from)).await;
        people.push(person);
    }
    let (from, to) = (day(2026, 3, 1), day(2026, 3, 20));
    let allowance = office.batch("thr", from, to, &[]).await;
    let error = office.refused(&allowance).await;
    assert!(error.contains("One year: Set ID_PAY_DAYS"), "{error}");
    office
        .input(&allowance, people[0], None, "ID_PAY_DAYS", 25)
        .await;
    office.approve(&allowance).await;
    assert_eq!(
        office.amounts(&allowance, people[0], "ID_THR").await,
        [10_000_000]
    );
    for code in ["ID_THR", "ID_PPH21"] {
        assert_eq!(office.amounts(&allowance, people[1], code).await, [0]);
    }
    let extra = json!({ people[0].to_string(): {
        "TaxObjectCode": "21-100-24", "Rate": "0", "Document": "Other",
        "DocumentNumber": "THR/03", "DocumentDate": "2026-03-20",
        "IDPlaceOfBusinessActivityOfIncomeRecipient": "0000000000000001000000"
    }});
    let file = office.export(&allowance, "bp21", extra).await.unwrap();
    assert_eq!(file.matches("<Bp21>").count(), 1, "{file}");
}

async fn entitlements() {
    let (_db, orm, companies) = companies(5).await;
    let mut open = companies.into_iter();
    let mut office = async || Office::open(&orm, open.next().unwrap()).await;
    a_setup_error_names_its_employees(office().await).await;
    the_holiday_allowance_is_paid_once_a_year(office().await).await;
    contract_dates_that_contradict_stop_the_batch(office().await).await;
    an_earlier_contract_needs_the_start_of_the_service(office().await).await;
    a_daily_worker_without_pay_needs_no_days(office().await).await;
}
#[test]
fn entitlements_and_contributions_follow_the_contract_dates() {
    run_db(entitlements);
}
