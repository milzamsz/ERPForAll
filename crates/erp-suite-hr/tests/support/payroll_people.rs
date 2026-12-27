// SPDX-License-Identifier: MIT OR Apache-2.0
//! Who a batch pays, and how much, in a rupiah company with ordinary wage and input rules.
use super::{Records, create, named, payroll_views};
use erp_fields::{Cell, Date, Decimal, RecId, Value};
use erp_orm::{Command, Context, Orm, RawVals, SUPERUSER_ID, Transaction};
use erp_sdk::prelude::Domain;
use erp_testkit::TestDb;

fn day(month: u32, day: u32) -> Date {
    Date::from_ymd(2026, month, day).unwrap()
}

/// The company of the scenarios, its salary structure and its payroll accountant, and another
/// company where the accountant does not work.
struct Office {
    company: i64,
    structure: i64,
    accountant: i64,
    sister: i64,
}

impl Office {
    async fn person(&self, tx: &mut Transaction, name: &str) -> Records {
        create(tx, "hr.employee", named(name, self.company)).await
    }

    async fn contract(
        &self,
        tx: &mut Transaction,
        person: &Records,
        from: Date,
        to: Option<Date>,
        wage: i64,
    ) -> Records {
        let mut vals = RawVals::new()
            .set_cell("name", Cell::Str(format!("Contract {from}").into()))
            .set_cell("employee_id", Cell::Id(person.int().unwrap()))
            .set_cell("date_start", Cell::Date(from))
            .set_cell("payroll_structure_id", Cell::Id(self.structure))
            .set_cell("wage", Cell::Decimal(Decimal::from(wage)));
        if let Some(to) = to {
            vals = vals.set_cell("date_end", Cell::Date(to));
        }
        create(tx, "hr.employee.version", vals).await
    }

    async fn batch(&self, tx: &mut Transaction, kind: &str, from: Date, to: Date) -> Records {
        create(
            tx,
            "hr.payslip.run",
            named(&format!("{kind} {from}"), self.company)
                .set_cell("kind", Cell::Str(kind.into()))
                .set_cell("date_from", Cell::Date(from))
                .set_cell("date_to", Cell::Date(to)),
        )
        .await
    }

    async fn input(
        &self,
        tx: &mut Transaction,
        batch: &Records,
        person: &Records,
        code: &str,
        amount: impl Into<Decimal>,
    ) {
        create(
            tx,
            "hr.payslip.input",
            RawVals::new()
                .set_cell("company_id", Cell::Id(self.company))
                .set_cell("run_id", Cell::Id(batch.int().unwrap()))
                .set_cell("employee_id", Cell::Id(person.int().unwrap()))
                .set_cell("code", Cell::Str(code.into()))
                .set_cell("amount", Cell::Decimal(amount.into())),
        )
        .await;
    }
}

async fn compute(tx: &mut Transaction, batch: &Records) {
    batch.call::<_, ()>(tx, "action_compute", ()).await.unwrap();
}

/// The message of a refused computation; the batch stays a draft.
async fn refused(tx: &mut Transaction, batch: &Records) -> String {
    tx.savepoint(async |tx| batch.call::<_, ()>(tx, "action_compute", ()).await)
        .await
        .unwrap_err()
        .to_string()
}

/// The net amount of every slip of `person` in the batch, in the order of the contracts.
async fn paid(tx: &mut Transaction, batch: &Records, person: &Records) -> Vec<Decimal> {
    let slips = batch
        .related(tx, "slip_ids")
        .await
        .unwrap()
        .read(tx, &["employee_id", "date_from", "net_amount"])
        .await
        .unwrap();
    let mut paid = Vec::new();
    for slip in slips {
        let Some(Value::Decimal(net)) = slip.get("net_amount") else {
            panic!("no net amount")
        };
        let owner = match slip.get("employee_id") {
            Some(Value::Int(id)) => *id,
            Some(Value::List(pair)) => match pair.first() {
                Some(Value::Int(id)) => *id,
                other => panic!("no employee: {other:?}"),
            },
            other => panic!("no employee: {other:?}"),
        };
        let Some(Value::Date(from)) = slip.get("date_from") else {
            panic!("no start")
        };
        if owner == person.int().unwrap() {
            paid.push((*from, *net));
        }
    }
    paid.sort_by_key(|(from, _)| *from);
    paid.into_iter().map(|(_, net)| net).collect()
}

async fn rule(
    tx: &mut Transaction,
    company: i64,
    structure: i64,
    code: &str,
    kind: &str,
    more: RawVals,
) -> Records {
    create(
        tx,
        "hr.salary.rule",
        more.set_cell("name", Cell::Str(code.into()))
            .set_cell("company_id", Cell::Id(company))
            .set_cell("structure_id", Cell::Id(structure))
            .set_cell("code", Cell::Str(code.into()))
            .set_cell("kind", Cell::Str(kind.into())),
    )
    .await
}

/// The bank file dialog that the user of `batch` opens for it, not yet generated.
async fn bank_file(tx: &mut Transaction, batch: &Records, channel: &str) -> Records {
    let vals = RawVals::new()
        .set_cell("run_id", Cell::Id(batch.int().unwrap()))
        .set_cell("channel", Cell::Str(channel.into()))
        .set_cell("file_id", Cell::Str("QATEST".into()))
        .set_cell("debit_account", Cell::Str("1234567890".into()))
        .set_cell("payment_date", Cell::Date(day(12, 28)));
    let dialogs = batch.env().records("hr.payroll.bank.export").unwrap();
    dialogs.create(tx, vec![vals]).await.unwrap()
}

/// Generate the file: the number of payments, the total and the text.
async fn generate(tx: &mut Transaction, dialog: &Records) -> (Cell, Cell, String) {
    dialog
        .call::<_, Value>(tx, "action_generate", ())
        .await
        .unwrap();
    let Cell::Bytes(content) = dialog.cell(tx, "content").await.unwrap() else {
        panic!("no bank file")
    };
    (
        dialog.cell(tx, "recipients").await.unwrap(),
        dialog.cell(tx, "total").await.unwrap(),
        String::from_utf8(content.to_vec()).unwrap(),
    )
}

/// Generate a file for people who are already in an earlier one.
async fn generate_again(tx: &mut Transaction, dialog: &Records) -> (Cell, Cell, String) {
    let vals = RawVals::new().set_cell("again", Cell::Bool(true));
    dialog.write(tx, vals).await.unwrap();
    generate(tx, dialog).await
}

/// Run the payroll scenarios in a company of their own.
pub async fn check(db: &TestDb, orm: &Orm, currency: i64) {
    let mut tx = erp_testkit::begin_audited_fixture(orm, SUPERUSER_ID)
        .await
        .unwrap();
    let mut companies = Vec::new();
    for name in ["Payroll office", "Sister office"] {
        let vals = RawVals::new()
            .set_cell("name", Cell::Str(name.into()))
            .set_cell("currency_id", Cell::Id(currency));
        companies.push(create(&mut tx, "res.company", vals).await.int().unwrap());
    }
    let (company, sister) = (companies[0], companies[1]);
    let finance: i64 = tx
        .query(
            "SELECT res_id::int8 FROM ir_model_data \
             WHERE module = 'hr_payroll_account' AND name = 'group_payroll_finance'",
            &[],
        )
        .await
        .unwrap()[0]
        .get(0);
    let accountant = create(
        &mut tx,
        "res.users",
        named("Office accountant", company)
            .set_cell("login", Cell::Str("office-accountant".into()))
            .set_commands(
                "company_ids",
                [Command::Set(vec![RecId::from_real(company).unwrap()])],
            )
            .set_commands(
                "group_ids",
                [Command::Set(vec![RecId::from_real(finance).unwrap()])],
            ),
    )
    .await
    .int()
    .unwrap();
    tx.commit().await.unwrap();
    drop(tx);

    let orm = payroll_views::secured(db, orm).await;
    let mut work = orm
        .begin_with(SUPERUSER_ID, Context::new().with_company_id(company))
        .await
        .unwrap();
    let tx = &mut work;
    let structure = create(tx, "hr.payroll.structure", named("Monthly", company))
        .await
        .int()
        .unwrap();
    for (code, kind) in [("BASIC", "wage"), ("CORRECTION", "input")] {
        rule(tx, company, structure, code, kind, RawVals::new()).await;
    }
    let office = Office {
        company,
        structure,
        accountant,
        sister,
    };
    tx.commit().await.unwrap();
    let leaver = office.person(tx, "June leaver").await;
    let colleague = office.person(tx, "Colleague").await;
    for person in [&leaver, &colleague] {
        office
            .contract(tx, person, day(1, 1), None, 9_000_000)
            .await;
    }
    an_adjustment_pays_only_its_inputs(tx, &office, &leaver, &colleague).await;
    departed_employees_are_paid_until_the_last_day(tx, &office, &leaver, &colleague).await;
    a_new_contract_stays_on_the_payroll(tx, &office).await;
    a_late_joiner_gets_a_regular_batch_of_their_own(tx, &office).await;
    a_running_shift_does_not_stop_the_payroll(tx, &office).await;
    only_unpaid_leave_lowers_the_pay(tx, &office).await;
    a_line_outside_net_pay_keeps_its_fraction(tx, &office, &colleague).await;
    a_partial_month_is_paid_in_whole_rupiah(tx, &office).await;
    the_bank_file_names_everybody_it_leaves_out(tx, &office).await;
    tx.rollback().await.unwrap();
    drop(work);
    concurrent_bank_exports(&orm, &office).await;
}

/// Two dialogs opened before the first export must not both issue a file without a warning.
async fn concurrent_bank_exports(orm: &Orm, office: &Office) {
    let context = Context::new().with_company_id(office.company);
    let mut setup = orm.begin_with(SUPERUSER_ID, context.clone()).await.unwrap();
    let employee = create(
        &mut setup,
        "hr.employee",
        named("Export recipient", office.company)
            .set_cell("bank_account_number", Cell::Str("001111111111".into()))
            .set_cell("payroll_bank_channel", Cell::Str("bsi".into()))
            .set_cell("payroll_bank_code", Cell::Str("451".into())),
    )
    .await;
    office
        .contract(&mut setup, &employee, day(1, 1), None, 1_000_000)
        .await;
    let batch = office
        .batch(&mut setup, "regular", day(1, 1), day(1, 31))
        .await;
    compute(&mut setup, &batch).await;
    batch
        .call::<_, ()>(&mut setup, "action_approve", ())
        .await
        .unwrap();
    let first = bank_file(&mut setup, &batch, "bsi").await.int().unwrap();
    let second = bank_file(&mut setup, &batch, "bsi").await.int().unwrap();
    setup.commit().await.unwrap();
    drop(setup);

    let dialog = |tx: &Transaction, id: i64| {
        tx.env()
            .records("hr.payroll.bank.export")
            .unwrap()
            .browse([id])
            .unwrap()
    };
    let mut stale = orm.begin_with(SUPERUSER_ID, context.clone()).await.unwrap();
    let other = dialog(&stale, second);
    other.cell(&mut stale, "run_id").await.unwrap();
    let mut winner = orm.begin_with(SUPERUSER_ID, context.clone()).await.unwrap();
    let export = dialog(&winner, first);
    generate(&mut winner, &export).await;
    winner.commit().await.unwrap();
    drop(winner);

    let conflict = other
        .call::<_, Value>(&mut stale, "action_generate", ())
        .await
        .unwrap_err();
    assert_eq!(conflict.sqlstate(), Some("40001"), "{conflict}");
    stale.rollback().await.unwrap();
    drop(stale);
    let mut retry = orm.begin_with(SUPERUSER_ID, context).await.unwrap();
    let other = dialog(&retry, second);
    let refused = other
        .call::<_, Value>(&mut retry, "action_generate", ())
        .await
        .unwrap_err();
    assert!(refused.message().contains("already prepared"));
    let files = retry.env().records("hr.payroll.bank.file").unwrap();
    let domain = Domain::field("run_id").unwrap().eq(batch.int().unwrap());
    assert_eq!(files.search(&mut retry, &domain).await.unwrap().len(), 1);
    retry.rollback().await.unwrap();
}

/// After the regular month an adjustment pays its input to the one employee that has it: not the
/// wage, the fixed amounts and the percentages of the wage again, and nobody else.
async fn an_adjustment_pays_only_its_inputs(
    tx: &mut Transaction,
    office: &Office,
    first: &Records,
    second: &Records,
) {
    let april = |vals: RawVals| {
        vals.set_cell("effective_from", Cell::Date(day(4, 1)))
            .set_cell("effective_to", Cell::Date(day(4, 30)))
    };
    let amount = |field: &'static str, value: i64| {
        april(RawVals::new().set_cell(field, Cell::Decimal(Decimal::from(value))))
    };
    for (code, kind, vals) in [
        ("MEAL", "fixed", amount("amount", 100_000)),
        ("HOUSING", "percentage", amount("rate", 10)),
        (
            "OVERTIME",
            "input",
            april(RawVals::new().set_cell("required_input", Cell::Bool(true))),
        ),
        // the formula in docs/payroll.md
        (
            "ALLOWANCE",
            "luau",
            april(RawVals::new().set_cell(
                "formula",
                Cell::Str(r#"return run_kind == "thr" and wage or "0""#.into()),
            )),
        ),
    ] {
        rule(tx, office.company, office.structure, code, kind, vals).await;
    }
    let regular = office.batch(tx, "regular", day(4, 1), day(4, 30)).await;
    let error = refused(tx, &regular).await;
    assert!(error.contains("OVERTIME"), "{error}");
    for person in [first, second] {
        office.input(tx, &regular, person, "OVERTIME", 0).await;
    }
    compute(tx, &regular).await;
    for person in [first, second] {
        assert_eq!(
            paid(tx, &regular, person).await,
            [Decimal::from(10_000_000)]
        );
    }
    regular
        .call::<_, ()>(tx, "action_approve", ())
        .await
        .unwrap();

    let allowance = office.batch(tx, "thr", day(4, 1), day(4, 30)).await;
    compute(tx, &allowance).await;
    for person in [first, second] {
        assert_eq!(
            paid(tx, &allowance, person).await,
            [Decimal::from(9_000_000)]
        );
    }

    let correction = office.batch(tx, "adjustment", day(4, 1), day(4, 30)).await;
    let error = refused(tx, &correction).await;
    assert!(error.contains("Add a payroll input"), "{error}");
    office
        .input(tx, &correction, second, "CORRECTION", 500_000)
        .await;
    compute(tx, &correction).await;
    assert!(paid(tx, &correction, first).await.is_empty());
    assert_eq!(
        paid(tx, &correction, second).await,
        [Decimal::from(500_000)]
    );
}

/// A departure on 10 June pays 10 of 30 days in June and nothing in July. An archived employee
/// whose contract is still open stops the batch instead of being paid.
async fn departed_employees_are_paid_until_the_last_day(
    tx: &mut Transaction,
    office: &Office,
    leaver: &Records,
    colleague: &Records,
) {
    let june = office.batch(tx, "regular", day(6, 1), day(6, 30)).await;
    leaver
        .write(tx, RawVals::new().set_cell("active", Cell::Bool(false)))
        .await
        .unwrap();
    let error = refused(tx, &june).await;
    assert!(
        error.contains("June leaver") && error.contains("End Date") && !error.contains("Colleague"),
        "{error}"
    );

    let reason = tx
        .env()
        .records("hr.departure.reason")
        .unwrap()
        .search(tx, &Domain::TRUE)
        .await
        .unwrap()
        .ids()[0];
    let dialog = create(
        tx,
        "hr.departure.wizard",
        RawVals::new()
            .set_cell("employee_id", Cell::Id(leaver.int().unwrap()))
            .set_cell("departure_reason_id", Cell::Id(reason))
            .set_cell("departure_date", Cell::Date(day(6, 10))),
    )
    .await;
    dialog
        .call::<_, Value>(tx, "action_register_departure", ())
        .await
        .unwrap();
    compute(tx, &june).await;
    assert_eq!(paid(tx, &june, leaver).await, [Decimal::from(3_000_000)]);
    assert_eq!(paid(tx, &june, colleague).await, [Decimal::from(9_000_000)]);
    let july = office.batch(tx, "regular", day(7, 1), day(7, 31)).await;
    compute(tx, &july).await;
    assert!(paid(tx, &july, leaver).await.is_empty());
    assert_eq!(paid(tx, &july, colleague).await, [Decimal::from(9_000_000)]);
}

/// A raise from 16 September: the new contract takes the salary structure over, so the month pays
/// 15 days of each wage. Without a structure the batch stops and names the employee.
async fn a_new_contract_stays_on_the_payroll(tx: &mut Transaction, office: &Office) {
    let raised = office.person(tx, "Raised in September").await;
    office
        .contract(tx, &raised, day(1, 1), Some(day(9, 15)), 10_000_000)
        .await;
    let contract = create(
        tx,
        "hr.employee.version",
        RawVals::new()
            .set_cell("name", Cell::Str("Raise".into()))
            .set_cell("employee_id", Cell::Id(raised.int().unwrap()))
            .set_cell("date_start", Cell::Date(day(9, 16)))
            .set_cell("wage", Cell::Decimal(Decimal::from(12_000_000))),
    )
    .await;
    let structure = Cell::Id(office.structure);
    assert_eq!(
        contract.cell(tx, "payroll_structure_id").await.unwrap(),
        structure
    );
    contract
        .write(
            tx,
            RawVals::new().set_cell("payroll_structure_id", Cell::Null),
        )
        .await
        .unwrap();
    // a contractor who left the payroll months ago does not stop it
    let contractor = office.person(tx, "Contractor").await;
    office
        .contract(tx, &contractor, day(1, 1), Some(day(3, 31)), 1_000_000)
        .await;
    let outside = office
        .contract(tx, &contractor, day(5, 1), None, 1_000_000)
        .await;
    outside
        .write(
            tx,
            RawVals::new().set_cell("payroll_structure_id", Cell::Null),
        )
        .await
        .unwrap();
    let september = office.batch(tx, "regular", day(9, 1), day(9, 30)).await;
    let error = refused(tx, &september).await;
    assert!(
        error.contains("Raised in September") && !error.contains("Contractor"),
        "{error}"
    );
    contract
        .write(
            tx,
            RawVals::new().set_cell("payroll_structure_id", structure),
        )
        .await
        .unwrap();
    compute(tx, &september).await;
    assert_eq!(
        paid(tx, &september, &raised).await,
        [Decimal::from(5_000_000), Decimal::from(6_000_000)]
    );
    assert!(paid(tx, &september, &contractor).await.is_empty());
}

/// The February batch is approved before the contract of a joiner is entered. A second regular
/// batch pays only that person; one for everybody stays refused.
async fn a_late_joiner_gets_a_regular_batch_of_their_own(tx: &mut Transaction, office: &Office) {
    let pay = async |tx: &mut Transaction, chosen: &[&Records]| {
        let batch = office.batch(tx, "regular", day(2, 1), day(2, 28)).await;
        let chosen = chosen
            .iter()
            .map(|person| RecId::from_real(person.int().unwrap()).unwrap())
            .collect();
        batch
            .write(
                tx,
                RawVals::new().set_commands("employee_ids", [Command::Set(chosen)]),
            )
            .await
            .unwrap();
        batch
    };
    let regular = pay(tx, &[]).await;
    compute(tx, &regular).await;
    regular
        .call::<_, ()>(tx, "action_approve", ())
        .await
        .unwrap();

    let joiner = office.person(tx, "February joiner").await;
    let late = pay(tx, &[&joiner]).await;
    let error = refused(tx, &late).await;
    assert!(
        error.contains("February joiner") && error.contains("Only these employees"),
        "{error}"
    );
    office
        .contract(tx, &joiner, day(2, 1), Some(day(2, 28)), 10_000_000)
        .await;
    let everybody = pay(tx, &[]).await;
    compute(tx, &everybody).await;
    let error = tx
        .savepoint(async |tx| everybody.call::<_, ()>(tx, "action_approve", ()).await)
        .await
        .unwrap_err();
    assert!(
        error
            .to_string()
            .contains("already covers these employee dates"),
        "{error}"
    );
    // the last pay of somebody who was archived in the meantime
    joiner
        .write(tx, RawVals::new().set_cell("active", Cell::Bool(false)))
        .await
        .unwrap();
    compute(tx, &late).await;
    assert_eq!(late.related(tx, "slip_ids").await.unwrap().len(), 1);
    assert_eq!(paid(tx, &late, &joiner).await, [Decimal::from(10_000_000)]);
    late.call::<_, ()>(tx, "action_approve", ()).await.unwrap();
    let error = tx
        .savepoint(async |tx| {
            let vals = RawVals::new().set_commands("employee_ids", [Command::Clear]);
            late.write(tx, vals).await
        })
        .await
        .unwrap_err();
    assert!(error.to_string().contains("Only draft"), "{error}");
}

/// The month is paid while people are at work. A check-in without a check-out stops the batch when
/// it is from an earlier day, or when the days of the batch are over, and the message says whose.
async fn a_running_shift_does_not_stop_the_payroll(tx: &mut Transaction, office: &Office) {
    let worker = office.person(tx, "Night worker").await;
    office
        .contract(tx, &worker, day(1, 1), None, 5_000_000)
        .await;
    let dates = "SELECT (now() AT TIME ZONE tz)::date,(now() AT TIME ZONE tz)::date-1 \
                 FROM res_company WHERE id=$1";
    let dates = tx.query(dates, &[&office.company]).await.unwrap();
    let mut batches = Vec::new();
    for column in 0..2 {
        let date: Date = dates[0].get(column);
        let batch = office.batch(tx, "regular", date, date).await;
        let only = vec![RecId::from_real(worker.int().unwrap()).unwrap()];
        batch
            .write(
                tx,
                RawVals::new().set_commands("employee_ids", [Command::Set(only)]),
            )
            .await
            .unwrap();
        batches.push(batch);
    }
    let (today, yesterday) = (&batches[0], &batches[1]);
    let check_in = async |tx: &mut Transaction, moment: &str| {
        tx.execute(
            &format!(
                "INSERT INTO hr_attendance(employee_id,company_id,revision,check_in) \
                 SELECT $1,id,1,({moment}) AT TIME ZONE 'UTC' FROM res_company WHERE id=$2 \
                 ON CONFLICT (employee_id) WHERE check_out IS NULL \
                 DO UPDATE SET check_in=excluded.check_in"
            ),
            &[&worker.int().unwrap(), &office.company],
        )
        .await
        .unwrap();
        tx.invalidate_all().await.unwrap();
    };
    check_in(tx, "now()").await;
    compute(tx, today).await;
    assert_eq!(paid(tx, today, &worker).await.len(), 1);
    // an hour before midnight: today it may still run, but yesterday is over
    check_in(
        tx,
        "((now() AT TIME ZONE tz)::date::timestamp-interval '1 hour') AT TIME ZONE tz",
    )
    .await;
    let error = refused(tx, yesterday).await;
    assert!(
        error.contains("Night worker") && error.contains("Attendance Records"),
        "{error}"
    );
    check_in(tx, "now()-interval '2 days'").await;
    today.call::<_, ()>(tx, "action_reset", ()).await.unwrap();
    let error = refused(tx, today).await;
    assert!(error.contains("Night worker (20"), "{error}");
    tx.execute(
        "DELETE FROM hr_attendance WHERE employee_id=$1",
        &[&worker.int().unwrap()],
    )
    .await
    .unwrap();
    tx.invalidate_all().await.unwrap();
}

/// March 2026 has 22 office days. Two unpaid days take 2/22 off the wage with the rule in
/// docs/payroll.md; three days of paid leave take off nothing.
async fn only_unpaid_leave_lowers_the_pay(tx: &mut Transaction, office: &Office) {
    let schedule: i64 = tx
        .query(
            "SELECT res_id::int8 FROM ir_model_data WHERE module='hr_leave' AND name='office_schedule'",
            &[],
        )
        .await
        .unwrap()[0]
        .get(0);
    let vals = named("On leave", office.company).set_cell("work_schedule_id", Cell::Id(schedule));
    let person = create(tx, "hr.employee", vals).await;
    office
        .contract(tx, &person, day(3, 1), Some(day(3, 31)), 4_400_000)
        .await;
    for (name, unpaid, first, last) in [
        ("Unpaid", true, "2026-03-02", "2026-03-03"),
        ("Annual", false, "2026-03-04", "2026-03-06"),
    ] {
        let vals = named(name, office.company).set_cell("unpaid", Cell::Bool(unpaid));
        let kind = create(tx, "hr.leave.type", vals).await.int().unwrap();
        tx.flush().await.unwrap();
        tx.execute(
            &format!(
                "WITH request AS (INSERT INTO hr_leave_request\
                     (name,company_id,employee_id,type_id,unit,start_on,end_on,state) \
                     VALUES ('Leave',$1,$2,$3,'day','{first}','{last}','approved') RETURNING id) \
                 INSERT INTO hr_leave_slot(request_id,day,start_at,end_at) \
                 SELECT r.id,d::date,d+s*interval '1 hour',d+(s+4)*interval '1 hour' \
                 FROM request r, generate_series('{first}'::timestamp,'{last}','1 day') d, \
                      (VALUES (1),(6)) slot(s)"
            ),
            &[&office.company, &person.int().unwrap(), &kind],
        )
        .await
        .unwrap();
    }
    let formula = r#"if run_kind ~= "regular" or money.cmp(unpaid_leave_hours, "0") == 0 then return "0" end
return money.div(money.mul(wage, money.sub("0", unpaid_leave_hours)), scheduled_hours)"#;
    let vals = RawVals::new()
        .set_cell("effective_from", Cell::Date(day(3, 1)))
        .set_cell("effective_to", Cell::Date(day(3, 31)))
        .set_cell("formula", Cell::Str(formula.into()));
    let (company, structure) = (office.company, office.structure);
    rule(tx, company, structure, "UNPAID", "luau", vals).await;
    let march = office.batch(tx, "regular", day(3, 1), day(3, 31)).await;
    compute(tx, &march).await;
    assert_eq!(paid(tx, &march, &person).await, [Decimal::from(4_000_000)]);
}

/// Only what goes into net pay is rounded to whole rupiah. An entry of 2.5 hours stays 2.5 for the
/// rules after it and pays 125,000 at 50,000 an hour. Test formula rounds in the same way.
async fn a_line_outside_net_pay_keeps_its_fraction(
    tx: &mut Transaction,
    office: &Office,
    person: &Records,
) {
    let october = |vals: RawVals| {
        vals.set_cell("effective_from", Cell::Date(day(10, 1)))
            .set_cell("effective_to", Cell::Date(day(10, 31)))
    };
    let (company, structure) = (office.company, office.structure);
    let outside = RawVals::new().set_cell("affects_net", Cell::Bool(false));
    let hours = october(outside.clone());
    rule(tx, company, structure, "HOURS", "input", hours).await;
    let formula = Cell::Str(r#"return money.mul(results.HOURS, "50000")"#.into());
    let pay = october(RawVals::new().set_cell("formula", formula));
    let pay = rule(tx, company, structure, "HOURS_PAY", "luau", pay).await;

    let batch = office.batch(tx, "regular", day(10, 1), day(10, 31)).await;
    office
        .input(tx, &batch, person, "HOURS", Decimal::new(25, 1))
        .await;
    compute(tx, &batch).await;
    assert_eq!(paid(tx, &batch, person).await, [Decimal::from(9_125_000)]);

    for expected in [Decimal::ONE, Decimal::new(65, 2)] {
        let preview = create(
            tx,
            "hr.payroll.formula.preview",
            RawVals::new()
                .set_cell("rule_id", Cell::Id(pay.int().unwrap()))
                .set_cell(
                    "sample",
                    Cell::Str(r#"{"results":{"HOURS":"0.000013"}}"#.into()),
                ),
        )
        .await;
        let answer = preview
            .call::<_, Value>(tx, "action_simulate", ())
            .await
            .unwrap();
        let answer = erp_fields::convert::value_to_json(&answer).unwrap();
        let shown = answer["params"]["message"].as_str().unwrap();
        assert_eq!(Decimal::from_str_exact(shown).unwrap(), expected);
        pay.write(tx, outside.clone()).await.unwrap();
    }
}

/// 17 of 30 days of 10,000,000 is 5,666,666.67: the slip pays 5,666,667, and the bank file pays
/// the same. A slip with a fraction from before does not block the file of its batch.
async fn a_partial_month_is_paid_in_whole_rupiah(tx: &mut Transaction, office: &Office) {
    let account = |vals: RawVals, number: &str| {
        vals.set_cell("bank_account_number", Cell::Str(number.into()))
            .set_cell("payroll_bank_channel", Cell::Str("bsi".into()))
            .set_cell("payroll_bank_code", Cell::Str("451".into()))
    };
    let mut people = Vec::new();
    for (name, number, from) in [
        ("Full month", "001111111111", day(11, 1)),
        ("Mid month", "002222222222", day(11, 14)),
    ] {
        let person = create(
            tx,
            "hr.employee",
            account(named(name, office.company), number),
        )
        .await;
        office
            .contract(tx, &person, from, Some(day(11, 30)), 10_000_000)
            .await;
        people.push(person);
    }
    let november = office.batch(tx, "regular", day(11, 1), day(11, 30)).await;
    compute(tx, &november).await;
    assert_eq!(
        paid(tx, &november, &people[0]).await,
        [Decimal::from(10_000_000)]
    );
    assert_eq!(
        paid(tx, &november, &people[1]).await,
        [Decimal::from(5_666_667)]
    );
    november
        .call::<_, ()>(tx, "action_approve", ())
        .await
        .unwrap();
    let dialog = bank_file(tx, &november, "bsi").await;
    let (recipients, total, content) = generate(tx, &dialog).await;
    assert_eq!(recipients, Cell::Int(2));
    assert_eq!(total, Cell::Decimal(Decimal::from(15_666_667)));
    assert!(
        content.contains("D|002222222222|IDR|5666667|PAY-"),
        "{content}"
    );
    // the sealed program cannot write a clear amount
    if env!("CARGO_CRATE_NAME") == "payroll" {
        tx.execute(
            "UPDATE hr_payslip SET net_amount=5666666.67 WHERE run_id=$1 AND employee_id=$2",
            &[&november.int().unwrap(), &people[1].int().unwrap()],
        )
        .await
        .unwrap();
        tx.invalidate_all().await.unwrap();
        let (_, total, same) = generate_again(tx, &dialog).await;
        assert_eq!(total, Cell::Decimal(Decimal::from(15_666_667)));
        assert_eq!(same, content);
        tx.execute(
            "UPDATE hr_payslip SET net_amount=0.4 WHERE run_id=$1 AND employee_id=$2",
            &[&november.int().unwrap(), &people[0].int().unwrap()],
        )
        .await
        .unwrap();
        tx.invalidate_all().await.unwrap();
        let (recipients, total, _) = generate_again(tx, &dialog).await;
        assert_eq!(recipients, Cell::Int(1));
        assert_eq!(total, Cell::Decimal(Decimal::from(5_666_667)));
    }
}

/// One employee to recover money from and one without a bank channel do not stop the file of the
/// others: the dialog names both with their amounts. Neither does an employee whom the accountant
/// cannot read any more. Finance completes the missing channel once, and can then pay only that
/// employee.
async fn the_bank_file_names_everybody_it_leaves_out(tx: &mut Transaction, office: &Office) {
    let account = |vals: RawVals, number: &str| {
        vals.set_cell("bank_account_number", Cell::Str(number.into()))
            .set_cell("payroll_bank_channel", Cell::Str("mandiri".into()))
            .set_cell("payroll_bank_code", Cell::Str("008".into()))
    };
    let batch = office
        .batch(tx, "adjustment", day(12, 1), day(12, 31))
        .await;
    let mut people = Vec::new();
    for (name, number, amount) in [
        ("Overpaid", Some("003333333333"), -500_000),
        ("Underpaid", Some("004444444444"), 300_000),
        ("New hire", None, 200_000),
    ] {
        let mut vals = named(name, office.company);
        if let Some(number) = number {
            vals = account(vals, number);
        }
        let person = create(tx, "hr.employee", vals).await;
        office
            .contract(tx, &person, day(1, 1), None, 1_000_000)
            .await;
        office
            .input(tx, &batch, &person, "CORRECTION", amount)
            .await;
        people.push(person);
    }
    compute(tx, &batch).await;
    batch.call::<_, ()>(tx, "action_approve", ()).await.unwrap();

    let dialog = bank_file(tx, &batch, "mandiri").await;
    let (recipients, total, content) = generate(tx, &dialog).await;
    assert_eq!(recipients, Cell::Int(1));
    assert_eq!(total, Cell::Decimal(Decimal::from(300_000)));
    assert!(content.contains("004444444444,Underpaid,"), "{content}");
    assert_eq!(
        dialog.cell(tx, "left_out").await.unwrap(),
        Cell::Str(
            "Overpaid: -500000 (to recover from the employee)\nNew hire: 200000 (no bank channel)"
                .into()
        )
    );

    // All three move to another company. The accountant, who does not work there, still pays this
    // batch; the frozen payment data names who is left out.
    let move_to = async |tx: &mut Transaction, company: i64| {
        for person in &people {
            person
                .write(tx, RawVals::new().set_cell("company_id", Cell::Id(company)))
                .await
                .unwrap();
        }
    };
    move_to(tx, office.sister).await;
    let own = batch.with_env(batch.env().with_user(office.accountant));
    let own = bank_file(tx, &own, "mandiri").await;
    let twice = tx
        .savepoint(async |tx| own.call::<_, Value>(tx, "action_generate", ()).await)
        .await
        .unwrap_err()
        .to_string();
    assert!(twice.contains("payments: 1, total IDR 300000,"), "{twice}");
    let (recipients, total, same) = generate_again(tx, &own).await;
    assert_eq!(recipients, Cell::Int(1));
    assert_eq!(total, Cell::Decimal(Decimal::from(300_000)));
    assert_eq!(same, content);
    assert_eq!(
        own.cell(tx, "left_out").await.unwrap(),
        Cell::Str(
            format!(
                "Overpaid: -500000 (to recover from the employee)\nemployee {}: 200000 (no bank channel)",
                people[2].int().unwrap()
            )
            .into()
        )
    );
    // Finance can still record the payment date after the transfer, but cannot change
    // who was paid or the total used to check a repeat payment.
    let files = own.env().records("hr.payroll.bank.file").unwrap();
    let domain = Domain::field("run_id").unwrap().eq(batch.int().unwrap());
    let files = files.search(tx, &domain).await.unwrap();
    assert_eq!(files.len(), 2);
    files
        .write(
            tx,
            RawVals::new().set_cell("paid_on", Cell::Date(day(12, 29))),
        )
        .await
        .unwrap();
    let error = tx
        .savepoint(async |tx| {
            let vals = RawVals::new().set_cell("total", Cell::Decimal(Decimal::ONE));
            files.write(tx, vals).await
        })
        .await
        .unwrap_err();
    assert!(error.to_string().contains("Only Paid on"), "{error}");
    let error = tx
        .savepoint(async |tx| {
            let vals = RawVals::new().set_commands("employee_ids", [Command::Clear]);
            files.write(tx, vals).await
        })
        .await
        .unwrap_err();
    assert!(error.to_string().contains("Only Paid on"), "{error}");
    move_to(tx, office.company).await;

    let new_hire = Cell::Id(people[2].int().unwrap());
    let details = |number: &str| {
        RawVals::new()
            .set_cell("confirm_missing", Cell::Bool(true))
            .set_cell("beneficiary_employee_id", new_hire.clone())
            .set_cell("beneficiary_channel", Cell::Str("mandiri".into()))
            .set_cell("beneficiary_name", Cell::Str("New hire".into()))
            .set_cell("beneficiary_bank", Cell::Str("008".into()))
            .set_cell("beneficiary_account", Cell::Str(number.into()))
            .set_cell("only_employee_id", new_hire.clone())
    };
    dialog.write(tx, details("005555555555")).await.unwrap();
    for _ in 0..2 {
        dialog
            .call::<_, Value>(tx, "action_confirm_beneficiary", ())
            .await
            .unwrap();
    }
    // nobody in this file was in an earlier one
    let (recipients, total, content) = generate(tx, &dialog).await;
    assert_eq!(recipients, Cell::Int(1));
    assert_eq!(total, Cell::Decimal(Decimal::from(200_000)));
    assert!(content.contains("005555555555,New hire,"), "{content}");
    assert_eq!(dialog.cell(tx, "left_out").await.unwrap(), Cell::Null);

    dialog.write(tx, details("006666666666")).await.unwrap();
    let error = tx
        .savepoint(async |tx| {
            dialog
                .call::<_, Value>(tx, "action_confirm_beneficiary", ())
                .await
        })
        .await
        .unwrap_err();
    assert!(error.to_string().contains("already frozen"), "{error}");
    dialog
        .write(tx, RawVals::new().set_cell("only_employee_id", Cell::Null))
        .await
        .unwrap();
    let twice = tx
        .savepoint(async |tx| dialog.call::<_, Value>(tx, "action_generate", ()).await)
        .await
        .unwrap_err()
        .to_string();
    assert!(twice.contains("already prepared"), "{twice}");
    let (recipients, total, _) = generate_again(tx, &dialog).await;
    assert_eq!(recipients, Cell::Int(2));
    assert_eq!(total, Cell::Decimal(Decimal::from(500_000)));
}
