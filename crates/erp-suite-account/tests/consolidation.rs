// SPDX-License-Identifier: MIT OR Apache-2.0
//! Consolidation on an installed database: who may read a run and what the reports show of it.
#![allow(clippy::unwrap_used, clippy::panic, reason = "integration assertions")]

#[path = "../../erp-cli/tests/support/accounting.rs"]
mod accounting;

use accounting::*;
use erp_addon_reporting::runtime;
use erp_addon_web::metadata_test_support::test_get_views;
use erp_modules::{InitOptions, ModuleName};
use erp_sdk::prelude::*;
use erp_sdk::serde_json::{Value as Json, json};
use erp_sdk::{Command, Context, ErrorKind, Orm, SUPERUSER_ID, UserId};
use erp_testkit::TestDb;

const MODELS: [&str; 4] = [
    "account.consolidation.run",
    "account.consolidation.line",
    "account.consolidation.adjustment",
    "account.consolidation.adjustment.line",
];

struct Fixture {
    db: TestDb,
    orm: Orm,
    main: Books,
    other: Books,
    main_name: String,
    /// Accounting manager of both companies.
    controller: UserId,
    /// Accounting reader of the other company only.
    reader: UserId,
}

async fn fixture() -> Fixture {
    let db = TestDb::builder().pool_size(8).create().await.unwrap();
    let sys = system(&db, None);
    let init = Box::pin(sys.initialize(InitOptions::new().with_skip_auto_install(true)))
        .await
        .unwrap();
    let installed = Box::pin(sys.button_immediate_install(
        &init.orm.env(SUPERUSER_ID, Context::new()),
        &[ModuleName::new("account_reporting").unwrap()],
    ))
    .await
    .unwrap()
    .orm;
    let mut tx = erp_testkit::begin_audited_fixture(&installed, SUPERUSER_ID)
        .await
        .unwrap();
    let env = tx.env();
    let main = main_company(&mut tx).await;
    let other = other_company(&mut tx, main).await;
    let admin = xml_id(&mut tx, "base", "group_system").await;
    user(&mut tx, "group.admin", main, &[admin]).await;
    let manager = xml_id(&mut tx, "account", "group_account_manager").await;
    let controller = user(&mut tx, "group.controller", main, &[manager]).await;
    let companies = RawVals::new().set_commands("company_ids", vec![Command::link(rec(other))]);
    env.records("res.users")
        .unwrap()
        .browse([controller])
        .unwrap()
        .write(&mut tx, companies)
        .await
        .unwrap();
    let readonly = xml_id(&mut tx, "account", "group_account_readonly").await;
    let reader = user(&mut tx, "other.reader", other, &[readonly]).await;
    erp_addon_base::ir_config_setting::toggle_group(
        &env,
        &mut tx,
        erp_addon_account::CONSOLIDATION_GROUP,
        true,
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    for company in [main, other] {
        periods(&installed, company).await;
    }
    let mut tx = erp_testkit::begin_audited_fixture(&installed, SUPERUSER_ID)
        .await
        .unwrap();
    let main = books(&mut tx, main).await;
    let other = books(&mut tx, other).await;
    let main_name = tx
        .query(
            "SELECT name::text FROM res_company WHERE id = $1",
            &[&main.company],
        )
        .await
        .unwrap()[0]
        .get(0);
    tx.commit().await.unwrap();
    drop(tx);
    Fixture {
        orm: policy_orm(&db, &installed).await,
        db,
        main,
        other,
        main_name,
        controller: UserId::new(controller).unwrap(),
        reader: UserId::new(reader).unwrap(),
    }
}

/// The partner with which other companies book their dealings with `company`.
async fn partner_of(tx: &mut Transaction, company: i64) -> i64 {
    tx.query(
        "SELECT partner_id::int8 FROM res_company WHERE id = $1",
        &[&company],
    )
    .await
    .unwrap()[0]
        .get(0)
}

fn active(env: &Env, companies: &[i64]) -> Env {
    let companies = companies.iter().map(|id| Value::Int(*id));
    env.with_context([("allowed_company_ids", Value::list(companies))])
}

/// A group of `companies`, the first as parent, with its default chart.
async fn group(env: &Env, tx: &mut Transaction, companies: &[i64], code: &str) -> i64 {
    let unit = |company: &i64| {
        Command::create(
            RawVals::new()
                .set_cell("company_id", Cell::Id(*company))
                .set_cell("is_parent", Cell::Bool(*company == companies[0])),
        )
    };
    let currency: i64 = tx
        .query(
            "SELECT currency_id::int8 FROM res_company WHERE id = $1",
            &[&companies[0]],
        )
        .await
        .unwrap()[0]
        .get(0);
    let vals = RawVals::new()
        .set_cell("name", text(&format!("Group {code}")))
        .set_cell("code", text(code))
        .set_cell("currency_id", Cell::Id(currency))
        .set_commands("unit_ids", companies.iter().map(unit));
    let group = env
        .records("account.consolidation.group")
        .unwrap()
        .create(tx, vec![vals])
        .await
        .unwrap();
    group
        .call::<(), ()>(tx, "action_bootstrap_default_chart", ())
        .await
        .unwrap();
    group.ids()[0]
}

async fn executed(
    env: &Env,
    tx: &mut Transaction,
    group: i64,
    name: &str,
    (from, to): (Date, Date),
) -> Records {
    let vals = RawVals::new()
        .set_cell("name", text(name))
        .set_cell("group_id", Cell::Id(group))
        .set_cell("date_from", Cell::Date(from))
        .set_cell("date_to", Cell::Date(to));
    let run = env
        .records("account.consolidation.run")
        .unwrap()
        .create(tx, vec![vals])
        .await
        .unwrap();
    run.call::<(), ()>(tx, "action_execute_run", ())
        .await
        .unwrap();
    run
}

/// The lines of a consolidated report for a period; a balance sheet and the matrix use its end.
async fn report(
    env: &Env,
    tx: &mut Transaction,
    name: &str,
    companies: &[i64],
    (from, to): (&str, &str),
) -> Vec<Json> {
    let result = try_report(env, tx, name, companies, (from, to)).await;
    result.unwrap()
}

async fn try_report(
    env: &Env,
    tx: &mut Transaction,
    name: &str,
    companies: &[i64],
    (from, to): (&str, &str),
) -> Result<Vec<Json>> {
    let id = xml_id(tx, "account_reporting", name).await;
    let date = if name == "report_consolidated_pl" {
        json!({"preset": "custom", "from": from, "to": to})
    } else {
        json!({"preset": "custom", "to": to})
    };
    let options = json!({"report": id, "companies": companies, "date": date});
    let result = runtime::report_lines(env, tx, &options).await?;
    Ok(result["lines"].as_array().unwrap().clone())
}

async fn readable(env: &Env, tx: &mut Transaction) -> Vec<i64> {
    let mut counts = Vec::new();
    for model in MODELS {
        let records = env.records(model).unwrap();
        counts.push(records.search_count(tx, &Domain::TRUE, None).await.unwrap() as i64);
    }
    counts
}

#[test]
fn a_run_shows_every_difference_and_only_readers_of_all_companies_see_it() {
    big_stack(differences_and_readers);
}

async fn differences_and_readers() {
    let f = fixture().await;
    let both = [f.main.company, f.other.company];
    let half_year = ("2024-01-01", "2024-06-30");
    let mut tx = erp_testkit::begin_audited_fixture(&f.orm, SUPERUSER_ID)
        .await
        .unwrap();
    let buyer = partner_of(&mut tx, f.other.company).await;
    let (debit, credit) = (f.main.receivable, f.main.income);
    let sold = d(2024, 6, 15);
    posted_entry(&mut tx, &f.main, debit, credit, Some(buyer), "50000", sold).await;
    tx.commit().await.unwrap();
    drop(tx);

    let mut tx = f.orm.begin(f.controller).await.unwrap();
    let env = active(&tx.env(), &both);
    let group = group(&env, &mut tx, &both, "G1").await;
    for model in [
        "account.consolidation.group",
        "account.consolidation.unit",
        "account.consolidation.account",
        "account.consolidation.account.map",
    ]
    .into_iter()
    .chain(MODELS)
    {
        let kinds = ["list", "form"].map(|kind| Value::list([Value::False, Value::str(kind)]));
        test_get_views(&env, &mut tx, model, kinds.into(), 32 * 1024 * 1024)
            .await
            .unwrap_or_else(|error| panic!("{model}: {error}"));
    }
    let form = vec![Value::list([Value::False, Value::str("form")])];
    let contact = test_get_views(&env, &mut tx, "res.partner", form, 32 * 1024 * 1024)
        .await
        .unwrap();
    let contact = erp_sdk::serde_json::to_string(&contact).unwrap();
    assert!(contact.contains("trading_partner_company_id"));
    let period = (d(2024, 1, 1), d(2024, 6, 30));
    let run = executed(&env, &mut tx, group, "First half", period).await;
    let matrix = report(&env, &mut tx, "report_ic_reconciliation", &both, half_year).await;
    let pair = format!("{} <-> Other company", f.main_name);
    let variances = |lines: &[Json]| -> Vec<String> {
        lines
            .iter()
            .filter(|line| line["name"] == pair.as_str())
            .map(|line| line["cells"][3]["value"].to_string())
            .collect()
    };
    let shown = variances(&matrix);
    assert!(shown.len() == 1 && shown[0].contains("50000"), "{matrix:?}");
    let message = try_call(&run, &mut tx, "action_lock_run")
        .await
        .unwrap_err()
        .message()
        .to_owned();
    assert!(
        message.contains(&format!(
            "{} and Other company differ by 50000",
            f.main_name
        )),
        "{message}"
    );
    let item = |code: &'static str| Domain::from_json(&json!([["code", "=", code]])).unwrap();
    let mut lines = Vec::new();
    for (code, amount) in [("5100", "10"), ("1300", "-10")] {
        let item = env
            .records("account.consolidation.account")
            .unwrap()
            .search(&mut tx, &item(code))
            .await
            .unwrap()
            .ids()[0];
        lines.push(Command::create(
            RawVals::new()
                .set_cell("consolidation_account_id", Cell::Id(item))
                .set_cell("amount", Cell::Decimal(num(amount))),
        ));
    }
    let adjustment = RawVals::new()
        .set_cell("name", text("Unrealised profit"))
        .set_cell("run_id", Cell::Id(run.ids()[0]))
        .set_cell("date", Cell::Date(d(2024, 6, 30)))
        .set_commands("line_ids", lines);
    env.records("account.consolidation.adjustment")
        .unwrap()
        .create(&mut tx, vec![adjustment])
        .await
        .unwrap();
    let seen = readable(&env, &mut tx).await;
    assert!(seen[0] == 1 && seen[1] > 0, "{seen:?}");
    assert_eq!(&seen[2..], [1, 2]);
    // One company missing in the company switcher hides the figures of all.
    let partly = active(&env, &[f.other.company]);
    assert_eq!(readable(&partly, &mut tx).await, [0; 4]);
    tx.commit().await.unwrap();
    drop(tx);

    // Somebody of one member company reads nothing of the group, in the models or the reports.
    let mut tx = f.orm.begin(f.reader).await.unwrap();
    let env = tx.env();
    assert_eq!(readable(&env, &mut tx).await, [0; 4]);
    for name in [
        "report_consolidated_pl",
        "report_consolidated_bs",
        "report_ic_reconciliation",
    ] {
        let lines = report(&env, &mut tx, name, &[f.other.company], half_year).await;
        assert!(lines.is_empty(), "{name}: {lines:?}");
    }
    tx.rollback().await.unwrap();
    drop(tx);

    let mut tx = erp_testkit::begin_audited_fixture(&f.orm, SUPERUSER_ID)
        .await
        .unwrap();
    let seller = partner_of(&mut tx, f.main.company).await;
    // The partner goes on the first account, which is credited here.
    let (credit, debit) = (f.other.payable, f.other.expense);
    posted_entry(
        &mut tx,
        &f.other,
        credit,
        debit,
        Some(seller),
        "-50000",
        sold,
    )
    .await;
    tx.commit().await.unwrap();
    drop(tx);

    let mut tx = f.orm.begin(f.controller).await.unwrap();
    let env = active(&tx.env(), &both);
    let run = run.with_env(env.clone());
    run.call::<(), ()>(&mut tx, "action_execute_run", ())
        .await
        .unwrap();
    let matrix = report(&env, &mut tx, "report_ic_reconciliation", &both, half_year).await;
    let shown = variances(&matrix);
    assert_eq!(shown, ["\"0.00\""], "{matrix:?}");
    run.call::<(), ()>(&mut tx, "action_lock_run", ())
        .await
        .unwrap();
    tx.rollback().await.unwrap();
    drop(tx);
    let Fixture { db, orm, .. } = f;
    drop(orm);
    db.cleanup().await.unwrap();
}

#[test]
fn reports_show_the_run_of_the_chosen_period_and_name_it() {
    big_stack(runs_and_periods);
}

async fn runs_and_periods() {
    let f = fixture().await;
    let (main, other) = (f.main.company, f.other.company);
    let both = [main, other];
    let mut tx = erp_testkit::begin_audited_fixture(&f.orm, SUPERUSER_ID)
        .await
        .unwrap();
    for (books, amount, day) in [
        (&f.main, "10000", d(2024, 6, 15)),
        (&f.main, "900", d(2024, 11, 15)),
        (&f.other, "100", d(2024, 11, 15)),
        (&f.main, "7", d(2024, 12, 15)),
        (&f.other, "8", d(2024, 12, 15)),
    ] {
        posted_entry(&mut tx, books, books.bank, books.income, None, amount, day).await;
    }
    tx.commit().await.unwrap();
    drop(tx);

    let mut tx = f.orm.begin(f.controller).await.unwrap();
    let env = active(&tx.env(), &both);
    let all = group(&env, &mut tx, &both, "ALL").await;
    let year_to_date = (d(2024, 1, 1), d(2024, 11, 30));
    let run = executed(&env, &mut tx, all, "Year to date", year_to_date).await;
    run.call::<(), ()>(&mut tx, "action_lock_run", ())
        .await
        .unwrap();
    executed(&env, &mut tx, all, "Repeated", year_to_date).await;
    let november = (d(2024, 11, 1), d(2024, 11, 30));
    executed(&env, &mut tx, all, "November", november).await;
    let december = (d(2024, 12, 1), d(2024, 12, 31));
    for (company, code) in [(main, "MAIN"), (other, "OTHER")] {
        let single = group(&env, &mut tx, &[company], code).await;
        executed(&env, &mut tx, single, code, december).await;
    }

    let (pl, bs) = ("report_consolidated_pl", "report_consolidated_bs");
    let locked = "Year to date - Group ALL - 2024-01-01 to 2024-11-30 - Locked";
    for (name, companies, period, title, revenue) in [
        (pl, &both[..], ("2024-01-01", "2024-11-30"), locked, "11000"),
        (pl, &both[..], ("2024-01-01", "2024-12-31"), locked, "11000"),
        (bs, &both[..], ("", "2024-12-31"), locked, ""),
        (
            pl,
            &both[..],
            ("2024-11-01", "2024-11-30"),
            "November - Group ALL - 2024-11-01 to 2024-11-30 - Executed (Review)",
            "1000",
        ),
        (
            pl,
            &both[..1],
            ("2024-12-01", "2024-12-31"),
            "MAIN - Group MAIN - 2024-12-01 to 2024-12-31 - Executed (Review)",
            "7",
        ),
    ] {
        let lines = report(&env, &mut tx, name, companies, period).await;
        assert_eq!(lines[0]["name"], title);
        if !revenue.is_empty() {
            let line = lines
                .iter()
                .find(|line| line["name"].as_str().unwrap().starts_with("4100"))
                .unwrap();
            let shown = line["cells"][3]["value"].to_string();
            let shown: Decimal = shown.trim_matches('"').parse().unwrap();
            assert_eq!(shown, num(revenue), "{title}");
        }
    }
    // The next year has no run, and the figures of the last one do not stand in for it.
    for (name, period) in [
        (pl, ("2025-01-01", "2025-01-31")),
        (bs, ("", "2025-01-31")),
        ("report_ic_reconciliation", ("", "2025-01-31")),
    ] {
        let lines = report(&env, &mut tx, name, &both, period).await;
        assert!(lines.is_empty(), "{name}: {lines:?}");
    }
    let message = try_report(&env, &mut tx, pl, &both, ("2024-12-01", "2024-12-31"))
        .await
        .unwrap_err()
        .message()
        .to_owned();
    assert!(
        message.contains("Group MAIN, Group OTHER. Select the companies of one group"),
        "{message}"
    );
    tx.rollback().await.unwrap();
    drop(tx);
    let Fixture { db, orm, .. } = f;
    drop(orm);
    db.cleanup().await.unwrap();
}

#[test]
fn a_locked_run_stays_closed_after_a_company_leaves_the_group() {
    big_stack(company_leaves);
}

async fn company_leaves() {
    let f = fixture().await;
    let both = [f.main.company, f.other.company];
    let mut tx = erp_testkit::begin_audited_fixture(&f.orm, SUPERUSER_ID)
        .await
        .unwrap();
    let readonly = xml_id(&mut tx, "account", "group_account_readonly").await;
    let parent_only = user(&mut tx, "main.reader", f.main.company, &[readonly]).await;
    let (debit, credit) = (f.other.receivable, f.other.income);
    posted_entry(
        &mut tx,
        &f.other,
        debit,
        credit,
        None,
        "700",
        d(2024, 6, 15),
    )
    .await;
    tx.commit().await.unwrap();
    drop(tx);
    let parent_only = UserId::new(parent_only).unwrap();

    let mut tx = f.orm.begin(f.controller).await.unwrap();
    let env = active(&tx.env(), &both);
    let group = group(&env, &mut tx, &both, "G1").await;
    let period = (d(2024, 1, 1), d(2024, 6, 30));
    let run = executed(&env, &mut tx, group, "First half", period).await;
    run.call::<(), ()>(&mut tx, "action_lock_run", ())
        .await
        .unwrap();
    tx.commit().await.unwrap();
    drop(tx);

    let of_other = Domain::from_json(&json!([["company_id", "=", f.other.company]])).unwrap();
    let mut tx = f.orm.begin(parent_only).await.unwrap();
    let lines = tx.env().records("account.consolidation.line").unwrap();
    let before = lines.search_count(&mut tx, &of_other, None).await.unwrap();
    assert_eq!(before, 0, "closed while both companies are members");
    tx.rollback().await.unwrap();
    drop(tx);

    // The subsidiary is sold: its unit is removed from the group.
    let mut tx = f.orm.begin(f.controller).await.unwrap();
    let env = active(&tx.env(), &both);
    let unit = env
        .records("account.consolidation.unit")
        .unwrap()
        .search(&mut tx, &of_other)
        .await
        .unwrap();
    assert_eq!(unit.ids().len(), 1);
    unit.unlink(&mut tx).await.unwrap();
    tx.commit().await.unwrap();
    drop(tx);

    let mut tx = f.orm.begin(parent_only).await.unwrap();
    let env = tx.env();
    let runs = env.records("account.consolidation.run").unwrap();
    let states = runs.search(&mut tx, &Domain::TRUE).await.unwrap();
    let lines = env.records("account.consolidation.line").unwrap();
    let after = lines.search_count(&mut tx, &of_other, None).await.unwrap();
    assert_eq!(
        after,
        0,
        "a reader of the parent only reads {} run(s) with lines of the other company",
        states.ids().len()
    );
    assert_eq!(states.ids().len(), 0);
    tx.rollback().await.unwrap();
    drop(tx);

    // Somebody of both companies still reads the run and its figures.
    let mut tx = f.orm.begin(f.controller).await.unwrap();
    let env = active(&tx.env(), &both);
    let seen = readable(&env, &mut tx).await;
    assert!(seen[0] == 1 && seen[1] > 0, "{seen:?}");
    tx.rollback().await.unwrap();
    drop(tx);
    let Fixture { db, orm, .. } = f;
    drop(orm);
    db.cleanup().await.unwrap();
}

/// An adjustment of 10 that names `company`, on the run.
async fn adjustment(env: &Env, tx: &mut Transaction, run: i64, company: i64) {
    let mut lines = Vec::new();
    for (code, amount) in [("5100", "10"), ("1300", "-10")] {
        let code = Domain::from_json(&json!([["code", "=", code]])).unwrap();
        let item = env
            .records("account.consolidation.account")
            .unwrap()
            .search(tx, &code)
            .await
            .unwrap()
            .ids()[0];
        lines.push(Command::create(
            RawVals::new()
                .set_cell("consolidation_account_id", Cell::Id(item))
                .set_cell("company_id", Cell::Id(company))
                .set_cell("amount", Cell::Decimal(num(amount))),
        ));
    }
    let vals = RawVals::new()
        .set_cell("name", text("Unrealised profit"))
        .set_cell("run_id", Cell::Id(run))
        .set_cell("date", Cell::Date(d(2024, 6, 30)))
        .set_commands("line_ids", lines);
    let adjustment = env
        .records("account.consolidation.adjustment")
        .unwrap()
        .create(tx, vec![vals])
        .await
        .unwrap();
    adjustment
        .call::<(), ()>(tx, "action_post_adjustment", ())
        .await
        .unwrap();
}

#[test]
fn adjustments_of_a_company_that_left_stay_closed() {
    big_stack(adjustments_stay_closed);
}

async fn adjustments_stay_closed() {
    let f = fixture().await;
    let both = [f.main.company, f.other.company];
    let mut tx = erp_testkit::begin_audited_fixture(&f.orm, SUPERUSER_ID)
        .await
        .unwrap();
    let readonly = xml_id(&mut tx, "account", "group_account_readonly").await;
    let manager = xml_id(&mut tx, "account", "group_account_manager").await;
    let parent_reader = user(&mut tx, "main.reader", f.main.company, &[readonly]).await;
    let parent_manager = user(&mut tx, "main.manager", f.main.company, &[manager]).await;
    tx.commit().await.unwrap();
    drop(tx);

    let mut tx = f.orm.begin(f.controller).await.unwrap();
    let env = active(&tx.env(), &both);
    let group = group(&env, &mut tx, &both, "G1").await;
    let period = (d(2024, 1, 1), d(2024, 6, 30));
    let locked = executed(&env, &mut tx, group, "First half", period).await;
    adjustment(&env, &mut tx, locked.ids()[0], f.other.company).await;
    locked
        .call::<(), ()>(&mut tx, "action_execute_run", ())
        .await
        .unwrap();
    locked
        .call::<(), ()>(&mut tx, "action_lock_run", ())
        .await
        .unwrap();
    // Not executed yet: only the adjustment holds figures.
    let vals = RawVals::new()
        .set_cell("name", text("Second half"))
        .set_cell("group_id", Cell::Id(group))
        .set_cell("date_from", Cell::Date(d(2024, 7, 1)))
        .set_cell("date_to", Cell::Date(d(2024, 12, 31)));
    let draft = env
        .records("account.consolidation.run")
        .unwrap()
        .create(&mut tx, vec![vals])
        .await
        .unwrap();
    adjustment(&env, &mut tx, draft.ids()[0], f.other.company).await;
    // Nobody writes the stored companies, with commands either.
    let fewer = vec![Command::set(vec![rec(f.main.company)])];
    let vals = RawVals::new().set_commands("member_company_ids", fewer);
    let refused = tx
        .savepoint(async |tx| draft.write(tx, vals).await)
        .await
        .unwrap_err();
    assert!(
        refused.message().contains("cannot be entered"),
        "{refused:?}"
    );
    tx.commit().await.unwrap();
    drop(tx);

    let mut tx = f.orm.begin(f.controller).await.unwrap();
    let env = active(&tx.env(), &both);
    let of_other = Domain::from_json(&json!([["company_id", "=", f.other.company]])).unwrap();
    env.records("account.consolidation.unit")
        .unwrap()
        .search(&mut tx, &of_other)
        .await
        .unwrap()
        .unlink(&mut tx)
        .await
        .unwrap();
    // Executed again without that company in the group, the run still holds it: its adjustment.
    draft
        .with_env(env.clone())
        .call::<(), ()>(&mut tx, "action_execute_run", ())
        .await
        .unwrap();
    tx.commit().await.unwrap();
    drop(tx);

    let mut tx = f
        .orm
        .begin(UserId::new(parent_reader).unwrap())
        .await
        .unwrap();
    assert_eq!(readable(&tx.env(), &mut tx).await, [0; 4]);
    tx.rollback().await.unwrap();
    drop(tx);

    // Somebody of the parent only cannot copy them into a run of their own.
    let mut tx = f
        .orm
        .begin(UserId::new(parent_manager).unwrap())
        .await
        .unwrap();
    let env = tx.env();
    let vals = RawVals::new()
        .set_cell("name", text("Next year"))
        .set_cell("group_id", Cell::Id(group))
        .set_cell("date_from", Cell::Date(d(2025, 1, 1)))
        .set_cell("date_to", Cell::Date(d(2025, 6, 30)));
    let next = env
        .records("account.consolidation.run")
        .unwrap()
        .create(&mut tx, vec![vals])
        .await
        .unwrap();
    let refused = try_call(&next, &mut tx, "action_carry_adjustments")
        .await
        .unwrap_err();
    assert_eq!(refused.kind(), ErrorKind::Access, "{refused:?}");
    assert_eq!(readable(&env, &mut tx).await, [1, 0, 0, 0]);
    tx.rollback().await.unwrap();
    drop(tx);
    let Fixture { db, orm, .. } = f;
    drop(orm);
    db.cleanup().await.unwrap();
}
