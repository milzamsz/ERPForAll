// SPDX-License-Identifier: MIT OR Apache-2.0
//! Read-only GL over real posted books, as an accounting reader.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "integration assertions"
)]
#[path = "support/accounting.rs"]
mod accounting;
#[path = "support/workbook.rs"]
mod workbook;
use accounting::*;
use erp_addon_reporting::line::{LineId, Segment};
use erp_addon_reporting::runtime;
use erp_modules::{InitOptions, ModuleName};
use erp_sdk::prelude::*;
use erp_sdk::{Context, SUPERUSER_ID};
use erp_testkit::TestDb;
use serde_json::{Value as Json, json};
use workbook::{first_column, sheet_cells};

struct Fixture {
    db: TestDb,
    orm: erp_sdk::Orm,
    company: i64,
    books: Books,
    reader: erp_sdk::UserId,
    report: i64,
    journal: i64,
    allowance: std::time::Duration,
}
async fn setup() -> Fixture {
    setup_with_calendar(false).await
}

async fn setup_with_calendar(june_close: bool) -> Fixture {
    let started = std::time::Instant::now();
    let db = TestDb::builder().pool_size(8).create().await.unwrap();
    let system = system(&db, None);
    let initialized = system
        .initialize(InitOptions::new().with_skip_auto_install(true))
        .await
        .unwrap();
    let installed = system
        .button_immediate_install(
            &initialized.orm.env(SUPERUSER_ID, Context::new()),
            &[ModuleName::new("account_reporting").unwrap()],
        )
        .await
        .unwrap();
    let orm = installed.orm;
    let mut tx = orm.begin(SUPERUSER_ID).await.unwrap();
    let company = main_company(&mut tx).await;
    if june_close {
        fiscal_year_end(&mut tx, company, 30, 6).await.unwrap();
    }
    tx.commit().await.unwrap();
    if june_close {
        erp_addon_account::fiscal::ensure_periods(
            &orm,
            erp_sdk::BeginOptions::new(SUPERUSER_ID),
            company,
            d(2024, 1, 1),
            d(2024, 12, 31),
        )
        .await
        .unwrap();
    } else {
        periods(&orm, company).await;
    }
    let mut tx = erp_testkit::begin_audited_fixture(&orm, SUPERUSER_ID)
        .await
        .unwrap();
    let b = books(&mut tx, company).await;
    let equity = account(&mut tx, company, "900000", "equity").await;
    let admin = xml_id(&mut tx, "base", "group_system").await;
    user(&mut tx, "gl.admin", company, &[admin]).await;
    let read = xml_id(&mut tx, "account", "group_account_readonly").await;
    let reader = erp_sdk::UserId::new(user(&mut tx, "gl.reader", company, &[read]).await).unwrap();
    // Original ledger L (2024 dates): insert payment before receipt to test chronological sorting.
    let opening = posted_entry(&mut tx, &b, b.bank, equity, None, "1000", d(2024, 1, 1)).await;
    let journal = opening.related(&mut tx, "journal_id").await.unwrap().ids()[0];
    posted_entry(&mut tx, &b, b.payable, b.bank, None, "10", d(2024, 2, 20)).await;
    posted_entry(
        &mut tx,
        &b,
        b.receivable,
        b.income,
        Some(b.customer),
        "120",
        d(2024, 2, 2),
    )
    .await;
    posted_entry(
        &mut tx,
        &b,
        b.bank,
        b.receivable,
        Some(b.customer),
        "50",
        d(2024, 2, 10),
    )
    .await;
    posted_entry(
        &mut tx,
        &b,
        b.expense,
        b.payable,
        Some(b.vendor),
        "40",
        d(2024, 2, 3),
    )
    .await;
    let report = xml_id(&mut tx, "account_reporting", "report_general_ledger").await;
    tx.install_audit_schema().await.unwrap();
    tx.commit().await.unwrap();
    let orm = policy_orm(&db, &orm).await;
    Fixture {
        db,
        orm,
        company,
        books: b,
        reader,
        report,
        journal,
        allowance: started.elapsed().saturating_mul(2),
    }
}

/// A shown amount; a missing value is a failure (the balance column is never blank).
fn amount(row: &Json, column: usize) -> Decimal {
    num(row["cells"][column]["value"].as_str().unwrap())
}

/// A debit or credit cell: the column is blank when zero, which reads as zero.
fn blank_or(row: &Json, column: usize) -> Decimal {
    match &row["cells"][column]["value"] {
        Json::Null => Decimal::ZERO,
        value => num(value.as_str().unwrap()),
    }
}

/// The index of the column with `label` in the main column group of resolved options.
fn col(options: &Json, label: &str) -> usize {
    options["columns"]
        .as_array()
        .unwrap()
        .iter()
        .position(|c| c["group"] == 0 && c["label"] == label)
        .unwrap_or_else(|| panic!("no column {label}"))
}

struct Cols {
    date: usize,
    debit: usize,
    credit: usize,
    balance: usize,
}

fn cols(options: &Json) -> Cols {
    Cols {
        date: col(options, "date"),
        debit: col(options, "debit"),
        credit: col(options, "credit"),
        balance: col(options, "balance"),
    }
}

fn account_line(report: i64, account: i64) -> LineId {
    LineId::root(report).child(Segment::group(
        "account_id",
        "account.account",
        &account.to_string(),
    ))
}

fn account_id(report: i64, account: i64) -> String {
    account_line(report, account).to_string()
}

fn opening_id(report: i64, account: i64) -> String {
    account_line(report, account)
        .child(Segment::line("OPENING"))
        .to_string()
}

fn item_id(report: i64, account: i64, item: i64) -> String {
    account_line(report, account)
        .child(Segment::group("id", "account.move.line", &item.to_string()))
        .to_string()
}

fn total_id(report: i64) -> String {
    LineId::root(report).child(Segment::total()).to_string()
}

fn unallocated_id(report: i64) -> String {
    LineId::root(report)
        .child(Segment::line("UNALLOCATED"))
        .to_string()
}

/// The top-level lines without the grand total, and the grand total (always last).
fn split_total(lines: &[Json], report: i64) -> (&[Json], &Json) {
    let (total, rest) = lines
        .split_last()
        .expect("a General Ledger with items has a total");
    assert_eq!(line_id(total), total_id(report));
    assert_eq!(total["kind"], "total");
    (rest, total)
}

#[test]
fn general_ledger_orders_real_items_and_reconciles_opening_running_and_closing() {
    big_stack(oracle);
}
async fn oracle() {
    let f = setup().await;
    let (orm, company, b, reader, report) = (&f.orm, f.company, &f.books, f.reader, f.report);
    let mut tx = orm.begin(reader).await.unwrap();
    let env = tx.env();
    let input = json!({"report":report,"companies":[company],"date":{"preset":"custom","from":"2024-02-01","to":"2024-02-29"}});
    tx.capture_statements(true);
    let options = runtime::report_options(&env, &mut tx, report, &input)
        .await
        .unwrap()["options"]
        .clone();
    let mut probes = tx.captured().iter().filter(|sql| {
        sql.starts_with("SELECT COUNT(*)") && sql.contains("FROM \"account_move_line\"")
    });
    assert!(probes.next().is_some_and(|sql| sql.contains(" LIMIT ")));
    assert!(probes.all(|sql| sql.contains(" LIMIT ")));
    tx.capture_statements(false);
    let c = cols(&options);
    let top = runtime::report_lines(&env, &mut tx, &options)
        .await
        .unwrap();
    let (accounts, total) = split_total(top["lines"].as_array().unwrap(), report);
    // Grand total: period debit and credit of the balanced February books, closing balance zero.
    assert_eq!(amount(total, c.debit), num("220"));
    assert_eq!(amount(total, c.credit), num("220"));
    assert_eq!(amount(total, c.balance), Decimal::ZERO);
    // The top level is the union of opening and period accounts. Bank has
    // both, income has only activity, and equity has only an opening.
    assert_eq!(
        amount(account_row(accounts, b.bank), c.balance),
        num("1040")
    );
    assert_eq!(
        amount(account_row(accounts, b.income), c.balance),
        num("-120")
    );
    let equity = accounts
        .iter()
        .find(|row| {
            row["name"]
                .as_str()
                .is_some_and(|s| s.starts_with("900000 "))
        })
        .unwrap();
    assert_eq!(blank_or(equity, c.debit), Decimal::ZERO);
    assert_eq!(blank_or(equity, c.credit), Decimal::ZERO);
    assert_eq!(amount(equity, c.balance), num("-1000"));
    // Accounts are the top level (no wrapper line), named code + name, ordered by code, and add up
    // to the grand total.
    let mut sums = [Decimal::ZERO; 3];
    let mut codes = Vec::new();
    for row in accounts {
        assert!(row["level"] == 0, "expected a top-level ledger account");
        let id = LineId::parse(line_id(row)).unwrap();
        let account = id.segments()[1].value().parse::<i64>().unwrap();
        assert_eq!(line_id(row), account_id(report, account));
        let record = env
            .records("account.account")
            .unwrap()
            .browse([account])
            .unwrap();
        let code = string(&record, &mut tx, "code").await;
        let name = string(&record, &mut tx, "name").await;
        assert_eq!(row["name"], format!("{code} {name}"));
        codes.push(code);
        sums[0] += blank_or(row, c.debit);
        sums[1] += blank_or(row, c.credit);
        sums[2] += amount(row, c.balance);
    }
    let mut sorted = codes.clone();
    sorted.sort();
    assert_eq!(codes, sorted);
    assert_eq!(
        sums,
        [
            amount(total, c.debit),
            amount(total, c.credit),
            amount(total, c.balance)
        ]
    );
    let cash = account_row(accounts, b.bank);
    let items = runtime::report_expand(&env, &mut tx, &options, &cash_id(&f), 0)
        .await
        .unwrap();
    let rows = items["lines"].as_array().unwrap();
    let mut expanded = options.clone();
    expanded["unfold_all"] = json!(true);
    let tree = runtime::report_lines(&env, &mut tx, &expanded)
        .await
        .unwrap();
    let all = tree["lines"].as_array().unwrap();
    assert!(accounts.len() > 1);
    for account in accounts {
        let key = line_id(account);
        let single = runtime::report_expand(&env, &mut tx, &options, key, 0)
            .await
            .unwrap();
        let actual: Vec<_> = all
            .iter()
            .filter(|line| line["parent"] == key && line["kind"] != "total")
            .cloned()
            .collect();
        assert_eq!(actual, *single["lines"].as_array().unwrap());
    }
    // Initial balance (January's 1000), then the two February bank items with their running balance.
    assert_eq!(rows.len(), 3);
    assert_eq!(line_id(&rows[0]), opening_id(report, b.bank));
    assert_eq!(rows[0]["name"], "Initial balance");
    assert_eq!(
        rows.iter()
            .map(|r| amount(r, c.balance))
            .collect::<Vec<_>>(),
        [num("1000"), num("1050"), num("1040")]
    );
    assert_eq!(rows[1]["cells"][c.date]["kind"], "date");
    assert_eq!(rows[1]["cells"][c.date]["value"], "2024-02-10");
    assert_eq!(rows[2]["cells"][c.date]["value"], "2024-02-20");
    // Opening + period movement of the visible items = the account's closing balance; the items'
    // debit and credit are the account's period debit and credit.
    let mut movement = [Decimal::ZERO; 2];
    for row in &rows[1..] {
        movement[0] += blank_or(row, c.debit);
        movement[1] += blank_or(row, c.credit);
    }
    assert_eq!(
        movement,
        [blank_or(cash, c.debit), blank_or(cash, c.credit)]
    );
    assert_eq!(
        amount(&rows[0], c.balance) + movement[0] - movement[1],
        amount(cash, c.balance)
    );
    assert_eq!(
        amount(rows.last().unwrap(), c.balance),
        amount(cash, c.balance)
    );
    for row in rows.iter().chain([cash]) {
        for (column, field) in [
            (c.debit, "debit"),
            (c.credit, "credit"),
            (c.balance, "balance"),
        ] {
            if row["cells"][column]["value"].is_null() {
                continue;
            }
            let action = runtime::report_drill(
                &env,
                &mut tx,
                &options,
                row["id"].as_str().unwrap(),
                &json!({"cell":column}),
            )
            .await
            .unwrap();
            let source = env
                .records("account.move.line")
                .unwrap()
                .search(&mut tx, &Domain::from_json(&action["domain"]).unwrap())
                .await
                .unwrap();
            let values = source
                .read_with(&mut tx, &[field], erp_sdk::Load::Raw)
                .await
                .unwrap();
            let sum: Decimal = values
                .iter()
                .map(|r| match r[field] {
                    Value::Decimal(n) => n,
                    ref other => panic!("{other:?}"),
                })
                .sum();
            assert_eq!(sum, amount(row, column), "{} cell {column}", row["id"]);
        }
    }
    // Unfolded through the engine: the account, its rows, then its total row carrying the closing.
    let mut unfold_input = input.clone();
    unfold_input["unfolded"] = json!([cash_id(&f)]);
    let unfolded_options = runtime::report_options(&env, &mut tx, report, &unfold_input)
        .await
        .unwrap()["options"]
        .clone();
    let unfolded = runtime::report_lines(&env, &mut tx, &unfolded_options)
        .await
        .unwrap();
    let unfolded = unfolded["lines"].as_array().unwrap();
    let at = unfolded
        .iter()
        .position(|r| line_id(r) == cash_id(&f))
        .unwrap();
    assert_eq!(unfolded[at]["unfolded"], true);
    let shown: Vec<&str> = unfolded[at + 1..at + 1 + rows.len()]
        .iter()
        .map(line_id)
        .collect();
    assert_eq!(shown, rows.iter().map(line_id).collect::<Vec<_>>());
    let cash_total = &unfolded[at + 1 + rows.len()];
    assert_eq!(
        line_id(cash_total),
        account_line(report, b.bank)
            .child(Segment::total())
            .to_string()
    );
    assert_eq!(cash_total["kind"], "total");
    assert_eq!(
        amount(cash_total, c.balance),
        amount(rows.last().unwrap(), c.balance)
    );
    tx.commit().await.unwrap();
    erp_addon_account::fiscal::ensure_periods_with(
        orm,
        erp_sdk::BeginOptions::new(SUPERUSER_ID),
        &erp_addon_account::fiscal::settings::FiscalCalendar::new(
            erp_addon_account::fiscal::calendar::FiscalYearEnd::new(31, 12).unwrap(),
            12,
        )
        .unwrap(),
        company,
        d(2023, 1, 1),
        d(2023, 12, 31),
    )
    .await
    .unwrap();
    let mut tx = orm.begin(SUPERUSER_ID).await.unwrap();
    post(&mut tx, &f, "3", d(2023, 12, 31)).await;
    tx.commit().await.unwrap();
    let mut tx = orm.begin(reader).await.unwrap();
    let opts = ledger_options(&mut tx, &f).await;
    let cash = runtime::report_expand(&tx.env(), &mut tx, &opts, &cash_id(&f), 0)
        .await
        .unwrap();
    assert_eq!(line_id(&cash["lines"][0]), opening_id(report, b.bank));
    assert_eq!(amount(&cash["lines"][0], c.balance), num("1003"));
    assert_eq!(
        amount(cash["lines"].as_array().unwrap().last().unwrap(), c.balance),
        num("1043")
    );
    let income =
        runtime::report_expand(&tx.env(), &mut tx, &opts, &account_id(report, b.income), 0)
            .await
            .unwrap();
    assert_eq!(line_id(&income["lines"][0]), opening_id(report, b.income));
    assert_eq!(amount(&income["lines"][0], c.balance), num("-3"));
    assert_eq!(
        amount(
            income["lines"].as_array().unwrap().last().unwrap(),
            c.balance
        ),
        num("-123")
    );
    // A range that starts before every item: the opening is zero, so no initial balance row, and the
    // running balance starts from the first item.
    let crossing = json!({"report":report,"companies":[company],"date":{"preset":"custom","from":"2023-12-01","to":"2024-02-29"}});
    let opts = runtime::report_options(&tx.env(), &mut tx, report, &crossing)
        .await
        .unwrap()["options"]
        .clone();
    let cash = runtime::report_expand(&tx.env(), &mut tx, &opts, &cash_id(&f), 0)
        .await
        .unwrap();
    let rows = cash["lines"].as_array().unwrap();
    assert!(
        rows.iter()
            .all(|r| line_id(r) != opening_id(report, b.bank))
    );
    assert_eq!(rows[0]["cells"][c.date]["value"], "2023-12-31");
    assert_eq!(
        amount(&rows[0], c.balance),
        blank_or(&rows[0], c.debit) - blank_or(&rows[0], c.credit)
    );
    assert_eq!(amount(rows.last().unwrap(), c.balance), num("1043"));
    // No items in scope: no account lines, no total, and an account cannot be unfolded there.
    let empty = json!({"report":report,"companies":[company],"date":{"preset":"custom","from":"2022-01-01","to":"2022-01-31"}});
    let opts = runtime::report_options(&tx.env(), &mut tx, report, &empty)
        .await
        .unwrap()["options"]
        .clone();
    let top = runtime::report_lines(&tx.env(), &mut tx, &opts)
        .await
        .unwrap();
    assert_eq!(top["lines"], json!([]));
    let error = runtime::report_expand(&tx.env(), &mut tx, &opts, &cash_id(&f), 0)
        .await
        .unwrap_err();
    assert_eq!(error.kind(), erp_sdk::ErrorKind::Validation);
    assert_eq!(
        error.message(),
        "This account has no visible posted items in the General Ledger scope."
    );
}

async fn post(tx: &mut Transaction, f: &Fixture, value: &str, date: Date) {
    let value = num(value);
    let record = moves(tx, f.company)
        .create(
            tx,
            vec![
                RawVals::new()
                    .set_cell("date", Cell::Date(date))
                    .set_cell("journal_id", Cell::Id(f.journal))
                    .set_commands(
                        "line_ids",
                        vec![
                            erp_sdk::Command::create(
                                RawVals::new()
                                    .set_cell("account_id", Cell::Id(f.books.bank))
                                    .set_cell("balance", Cell::Decimal(value)),
                            ),
                            erp_sdk::Command::create(
                                RawVals::new()
                                    .set_cell("account_id", Cell::Id(f.books.income))
                                    .set_cell("balance", Cell::Decimal(-value)),
                            ),
                        ],
                    ),
            ],
        )
        .await
        .unwrap();
    record.call::<(), ()>(tx, "action_post", ()).await.unwrap();
}
fn input(f: &Fixture) -> Json {
    json!({"report":f.report,"companies":[f.company],"date":{"preset":"custom","from":"2024-02-01","to":"2024-02-29"}})
}
async fn ledger_options(tx: &mut Transaction, f: &Fixture) -> Json {
    runtime::report_options(&tx.env(), tx, f.report, &input(f))
        .await
        .unwrap()["options"]
        .clone()
}

#[test]
fn fiscal_general_ledger_uses_july_opening_and_does_not_duplicate_posted_closings() {
    big_stack(fiscal_opening);
}

async fn fiscal_opening() {
    let f = setup_with_calendar(true).await;
    let mut writer = f.orm.begin(SUPERUSER_ID).await.unwrap();
    post(&mut writer, &f, "30", d(2024, 6, 30)).await;
    post(&mut writer, &f, "25", d(2024, 7, 1)).await;
    post(&mut writer, &f, "13", d(2024, 8, 10)).await;
    let retained = account(&mut writer, f.company, "901000", "equity").await;
    writer.commit().await.unwrap();

    let mut tx = f.orm.begin(f.reader).await.unwrap();
    let fiscal_input = json!({
        "report": f.report, "companies": [f.company],
        "date": {"preset": "custom", "from": "2024-08-01", "to": "2024-08-31"},
        "provider": {"fiscal_opening": true}
    });
    let env = tx.env();
    let (year, month, _) = env.context_today().unwrap().ymd();
    let start = if month <= 6 { year - 1 } else { year };
    for (preset, year) in [("this_year", start), ("last_year", start - 1)] {
        let request = json!({
            "companies":[f.company], "date":{"preset":preset}, "provider":{"fiscal_opening":true}
        });
        let reply = runtime::report_options(&env, &mut tx, f.report, &request)
            .await
            .unwrap();
        assert_eq!(reply["filters"]["fiscal_year"], true);
        let annual = &reply["options"];
        assert_eq!(annual["date"]["from"], format!("{year}-07-01"));
        assert_eq!(annual["date"]["to"], format!("{}-06-30", year + 1));
        assert_eq!(
            annual["provider"]["fiscal_year_start"],
            annual["date"]["from"]
        );
    }
    let profit = xml_id(&mut tx, "account_reporting", "report_profit_loss").await;
    let compare = json!({
        "companies":[f.company],
        "comparison":{"mode":"same_last_year","periods":1,"order":"ascending"}
    });
    let annual = runtime::report_options(&env, &mut tx, profit, &compare)
        .await
        .unwrap();
    assert_eq!(
        annual["options"]["column_groups"],
        json!([
            {"from":format!("{}-07-01", start-1), "to":format!("{start}-06-30")},
            {"from":format!("{start}-07-01"), "to":format!("{}-06-30", start+1)}
        ])
    );
    let fiscal = runtime::report_options(&env, &mut tx, f.report, &fiscal_input)
        .await
        .unwrap()["options"]
        .clone();
    let balance = col(&fiscal, "balance");
    assert_eq!(fiscal["provider"]["fiscal_year_start"], "2024-07-01");
    let (rows, total) = fiscal_accounts(&mut tx, &fiscal).await;
    let unallocated = rows
        .iter()
        .find(|row| line_id(row) == unallocated_id(f.report))
        .unwrap();
    // Income and expense before the fiscal year start (Feb: -120 + 40, June: -30) are carried as
    // one unallocated line, not on their accounts.
    assert_eq!(amount(unallocated, balance), num("-110"));
    let action = runtime::report_drill(
        &env,
        &mut tx,
        &fiscal,
        line_id(unallocated),
        &json!({"cell":balance}),
    )
    .await
    .unwrap();
    assert_eq!(drill_balance(&mut tx, &action).await, num("-110"));
    assert_eq!(
        rows.iter().map(|row| amount(row, balance)).sum::<Decimal>(),
        Decimal::ZERO
    );
    assert_eq!(amount(&total, balance), Decimal::ZERO);

    let income = account_row(&rows, f.books.income);
    let items = runtime::report_expand(&env, &mut tx, &fiscal, line_id(income), 0)
        .await
        .unwrap();
    let items = items["lines"].as_array().unwrap();
    let balances = items
        .iter()
        .map(|row| amount(row, balance))
        .collect::<Vec<_>>();
    // July's opening of the fiscal year, then the August item; the closing is the account's balance.
    assert_eq!(line_id(&items[0]), opening_id(f.report, f.books.income));
    assert_eq!(balances, [num("-25"), num("-38")]);
    assert_eq!(amount(income, balance), num("-38"));
    for row in items {
        let action = runtime::report_drill(
            &env,
            &mut tx,
            &fiscal,
            line_id(row),
            &json!({"cell":balance}),
        )
        .await
        .unwrap();
        assert_eq!(drill_balance(&mut tx, &action).await, amount(row, balance));
    }
    let action = runtime::report_drill(
        &env,
        &mut tx,
        &fiscal,
        line_id(income),
        &json!({"cell":balance}),
    )
    .await
    .unwrap();
    assert_eq!(
        drill_balance(&mut tx, &action).await,
        amount(income, balance)
    );
    fiscal_input_refusals(&mut tx, f.report, &fiscal_input, &fiscal).await;

    let mut raw_input = fiscal_input.clone();
    raw_input["provider"] = json!({"fiscal_opening": false});
    let raw = runtime::report_options(&env, &mut tx, f.report, &raw_input)
        .await
        .unwrap()["options"]
        .clone();
    let (raw_rows, _) = fiscal_accounts(&mut tx, &raw).await;
    assert_eq!(
        amount(account_row(&raw_rows, f.books.income), balance),
        num("-188")
    );
    assert!(
        raw_rows
            .iter()
            .all(|row| line_id(row) != unallocated_id(f.report))
    );
    tx.commit().await.unwrap();

    let mut writer = f.orm.begin(SUPERUSER_ID).await.unwrap();
    posted_entry(
        &mut writer,
        &f.books,
        f.books.income,
        retained,
        None,
        "150",
        d(2024, 6, 30),
    )
    .await;
    posted_entry(
        &mut writer,
        &f.books,
        retained,
        f.books.expense,
        None,
        "40",
        d(2024, 6, 30),
    )
    .await;
    writer.commit().await.unwrap();
    let mut tx = f.orm.begin(f.reader).await.unwrap();
    let env = tx.env();
    let stale = runtime::report_lines(&env, &mut tx, &fiscal)
        .await
        .unwrap_err();
    assert_eq!(stale.kind(), erp_sdk::ErrorKind::Validation);
    assert_eq!(
        stale.message(),
        "The ledger source or access changed. Refresh the General Ledger before continuing."
    );
    let refreshed = runtime::report_options(&env, &mut tx, f.report, &fiscal_input)
        .await
        .unwrap()["options"]
        .clone();
    let (rows, total) = fiscal_accounts(&mut tx, &refreshed).await;
    assert_eq!(amount(account_row(&rows, retained), balance), num("-110"));
    assert_eq!(
        amount(account_row(&rows, f.books.income), balance),
        num("-38")
    );
    assert!(
        rows.iter()
            .all(|row| line_id(row) != unallocated_id(f.report))
    );
    assert_eq!(
        rows.iter().map(|row| amount(row, balance)).sum::<Decimal>(),
        Decimal::ZERO
    );
    assert_eq!(amount(&total, balance), Decimal::ZERO);
}

async fn fiscal_input_refusals(tx: &mut Transaction, report: i64, input: &Json, normal: &Json) {
    let env = tx.env();
    let mut crossing = input.clone();
    crossing["date"]["from"] = json!("2024-06-01");
    let error = runtime::report_options(&env, tx, report, &crossing)
        .await
        .unwrap_err();
    assert_eq!(error.kind(), erp_sdk::ErrorKind::Validation);
    assert_eq!(
        error.message(),
        "General Ledger fiscal opening requires a range within one company fiscal year."
    );
    let mut wrong_type = input.clone();
    wrong_type["provider"]["fiscal_opening"] = json!("true");
    let error = runtime::report_options(&env, tx, report, &wrong_type)
        .await
        .unwrap_err();
    assert_eq!(error.kind(), erp_sdk::ErrorKind::Validation);
    assert_eq!(
        error.message(),
        "General Ledger provider.fiscal_opening must be a boolean."
    );
    let mut forged = normal.clone();
    forged["provider"]["fiscal_year_start"] = json!("2024-01-01");
    let error = runtime::report_lines(&env, tx, &forged).await.unwrap_err();
    assert_eq!(error.kind(), erp_sdk::ErrorKind::Validation);
    assert_eq!(
        error.message(),
        "The ledger source or access changed. Refresh the General Ledger before continuing."
    );
}

fn line_id(row: &Json) -> &str {
    row["id"].as_str().unwrap()
}

fn account_row(rows: &[Json], account: i64) -> &Json {
    let suffix = format!("|group:account_id~account.account~{account}");
    rows.iter()
        .find(|row| line_id(row).ends_with(&suffix))
        .unwrap()
}

/// The top-level lines of the report (accounts and, under fiscal opening, the unallocated line)
/// and its grand total.
async fn fiscal_accounts(tx: &mut Transaction, options: &Json) -> (Vec<Json>, Json) {
    let lines = runtime::report_lines(&tx.env(), tx, options).await.unwrap()["lines"]
        .as_array()
        .unwrap()
        .clone();
    let report = options["report"].as_i64().unwrap();
    let (rows, total) = split_total(&lines, report);
    (rows.to_vec(), total.clone())
}

async fn drill_balance(tx: &mut Transaction, action: &Json) -> Decimal {
    tx.env()
        .records("account.move.line")
        .unwrap()
        .search(tx, &Domain::from_json(&action["domain"]).unwrap())
        .await
        .unwrap()
        .read_with(tx, &["balance"], erp_sdk::Load::Raw)
        .await
        .unwrap()
        .iter()
        .map(|row| match row["balance"] {
            Value::Decimal(amount) => amount,
            ref other => panic!("{other:?}"),
        })
        .sum()
}

fn cash_id(f: &Fixture) -> String {
    account_id(f.report, f.books.bank)
}

#[test]
fn general_ledger_pages_reconcile_and_late_commit_or_rollback_has_exact_staleness() {
    big_stack(pages);
}
async fn pages() {
    let f = setup().await;
    let mut tx = f.orm.begin(SUPERUSER_ID).await.unwrap();
    for _ in 0..13 {
        post(&mut tx, &f, "1.01", d(2024, 2, 15)).await;
    }
    post(&mut tx, &f, "-2.02", d(2024, 2, 15)).await;
    tx.env()
        .records("reporting.report")
        .unwrap()
        .browse([f.report])
        .unwrap()
        .write(
            &mut tx,
            RawVals::new().set_cell("load_more_limit", Cell::Int(10)),
        )
        .await
        .unwrap();
    let other = other_company(&mut tx, f.company).await;
    tx.commit().await.unwrap();
    periods(&f.orm, other).await;
    let mut tx = f.orm.begin(SUPERUSER_ID).await.unwrap();
    let other_books = books(&mut tx, other).await;
    tx.commit().await.unwrap();

    // A lower/earlier transaction remains uncommitted while another company commits.
    // An UPDATE of one shared generation row would hold a posting-wide lock and fail this.
    let mut late = f.orm.begin(SUPERUSER_ID).await.unwrap();
    post(&mut late, &f, "0.03", d(2024, 2, 19)).await;
    tokio::time::timeout(f.allowance, async {
        let mut independent = f.orm.begin(SUPERUSER_ID).await.unwrap();
        posted_entry(
            &mut independent,
            &other_books,
            other_books.bank,
            other_books.income,
            None,
            "7",
            d(2024, 2, 16),
        )
        .await;
        independent.commit().await.unwrap();
    })
    .await
    .expect("independent signal insert must commit while the earlier posting remains open");
    let mut tx = f.orm.begin(f.reader).await.unwrap();
    let env = tx.env();
    let opts = ledger_options(&mut tx, &f).await;
    let c = cols(&opts);
    let first = runtime::report_expand(&env, &mut tx, &opts, &cash_id(&f), 0)
        .await
        .unwrap();
    // Page one: the initial balance, ten items and the load-more line pointing at offset 10.
    let more = first["lines"].as_array().unwrap().last().unwrap();
    assert_eq!(more["kind"], "more");
    assert_eq!(more["next_offset"], 10);
    assert_eq!(more["remaining"], 6);
    let second = runtime::report_expand(&env, &mut tx, &opts, &cash_id(&f), 10)
        .await
        .unwrap();
    assert!(
        second["lines"]
            .as_array()
            .unwrap()
            .iter()
            .all(|row| row["kind"] != "more" && line_id(row) != opening_id(f.report, f.books.bank))
    );
    let mut actual = Vec::new();
    for page in [&first, &second] {
        for row in page["lines"].as_array().unwrap() {
            if row["cells"][c.date]["kind"] == "date" {
                actual.push(row);
            }
        }
    }
    assert_eq!(actual.len(), 16);
    let source = env
        .records("account.move.line")
        .unwrap()
        .search(
            &mut tx,
            &Domain::from_json(&json!([
                ["company_id", "=", f.company],
                ["account_id", "=", f.books.bank],
                ["parent_state", "=", "posted"],
                ["journal_id.journal_group_id", "=", false],
                ["date", ">=", "2024-02-01"],
                ["date", "<=", "2024-02-29"]
            ]))
            .unwrap(),
        )
        .await
        .unwrap();
    let raw = source
        .read_with(&mut tx, &["id", "date", "balance"], erp_sdk::Load::Raw)
        .await
        .unwrap();
    let mut expected: Vec<(Date, i64, Decimal)> = raw
        .iter()
        .map(|row| {
            let Value::Date(date) = row["date"] else {
                panic!("no source date")
            };
            let Value::Int(id) = row["id"] else {
                panic!("no source id")
            };
            let Value::Decimal(balance) = row["balance"] else {
                panic!("no source amount")
            };
            (date, id, balance)
        })
        .collect();
    expected.sort_by_key(|(date, id, _)| (*date, *id));
    let mut running = num("1000");
    let mut seen = std::collections::BTreeSet::new();
    for (row, (date, id, balance)) in actual.iter().zip(expected) {
        assert!(seen.insert(id));
        running += balance;
        assert_eq!(
            row["cells"][c.date]["value"],
            format!(
                "{:04}-{:02}-{:02}",
                date.ymd().0,
                date.ymd().1,
                date.ymd().2
            )
        );
        assert_eq!(line_id(row), item_id(f.report, f.books.bank, id));
        assert_eq!(amount(row, c.balance), running);
    }
    assert_eq!(running, num("1051.11"));
    assert_eq!(
        amount(
            second["lines"].as_array().unwrap().last().unwrap(),
            c.balance
        ),
        running
    );
    tx.commit().await.unwrap();
    late.commit().await.unwrap();
    let mut tx = f.orm.begin(f.reader).await.unwrap();
    let error = runtime::report_expand(&tx.env(), &mut tx, &opts, &cash_id(&f), 10)
        .await
        .unwrap_err();
    assert_eq!(error.kind(), erp_sdk::ErrorKind::Validation);
    assert_eq!(
        error.message(),
        "The ledger source or access changed. Refresh the General Ledger before continuing."
    );
    let refreshed = ledger_options(&mut tx, &f).await;
    let page = runtime::report_expand(&tx.env(), &mut tx, &refreshed, &cash_id(&f), 10)
        .await
        .unwrap();
    assert_eq!(
        amount(page["lines"].as_array().unwrap().last().unwrap(), c.balance),
        num("1051.14")
    );
    // A file of the shown pages says what it leaves out. A file of all rows holds every item of the
    // unfolded account, which add up to the account's debit, though the screen shows few lines.
    let env = tx.env();
    let mut one_account = refreshed.clone();
    one_account["unfolded"] = json!([cash_id(&f)]);
    let top = runtime::report_lines(&env, &mut tx, &one_account)
        .await
        .unwrap();
    let cash = top["lines"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| line_id(row) == cash_id(&f))
        .unwrap();
    let debit = blank_or(cash, c.debit);
    let letter = |column: usize| char::from(b'B' + u8::try_from(column).unwrap());
    for (all_rows, items) in [(false, 10), (true, 17)] {
        let body = json!({"report": f.report, "options": one_account, "format": "xlsx",
            "all_rows": all_rows});
        let book = erp_addon_reporting::export::prepare(&mut tx, body.to_string().as_bytes())
            .await
            .unwrap()
            .xlsx()
            .unwrap();
        let cells = sheet_cells(&book.bytes, "xl/worksheets/sheet1.xml");
        let names = first_column(&cells, 3);
        assert_eq!(names.iter().any(|n| n == "7 more"), !all_rows, "{names:?}");
        let dated: Vec<usize> = (3..names.len() + 3)
            .filter(|row| cells.contains_key(&format!("{}{row}", letter(c.date))))
            .collect();
        assert_eq!(dated.len(), items);
        let booked: Decimal = dated
            .iter()
            .filter_map(|row| cells.get(&format!("{}{row}", letter(c.debit))))
            .map(|value| num(value))
            .sum();
        assert_eq!(booked == debit, all_rows, "{booked} of {debit}");
    }
    tx.commit().await.unwrap();
    let mut rolled_back = f.orm.begin(SUPERUSER_ID).await.unwrap();
    post(&mut rolled_back, &f, "0.05", d(2024, 2, 17)).await;
    rolled_back.rollback().await.unwrap();
    let mut tx = f.orm.begin(f.reader).await.unwrap();
    let page = runtime::report_expand(&tx.env(), &mut tx, &refreshed, &cash_id(&f), 10)
        .await
        .unwrap();
    assert_eq!(
        amount(page["lines"].as_array().unwrap().last().unwrap(), c.balance),
        num("1051.14")
    );
}

#[test]
fn general_ledger_honors_source_rules_and_refuses_foreign_or_forged_drills() {
    big_stack(rights);
}
async fn rights() {
    let f = setup().await;
    let mut tx = f.orm.begin(SUPERUSER_ID).await.unwrap();
    let alternate = tx
        .env()
        .records("account.journal.group")
        .unwrap()
        .create(
            &mut tx,
            vec![RawVals::new().set_cell("name", text("GL management ledger"))],
        )
        .await
        .unwrap()
        .ids()[0];
    let alt_journal = journal(&mut tx, f.company, "GLALT", "general", None).await;
    tx.env()
        .records("account.journal")
        .unwrap()
        .browse([alt_journal])
        .unwrap()
        .write(
            &mut tx,
            RawVals::new().set_cell("journal_group_id", Cell::Id(alternate)),
        )
        .await
        .unwrap();
    for (journal, posted) in [(f.journal, false), (alt_journal, true)] {
        let entry = moves(&tx, f.company)
            .create(
                &mut tx,
                vec![
                    RawVals::new()
                        .set_cell("date", Cell::Date(d(2024, 2, 12)))
                        .set_cell("journal_id", Cell::Id(journal))
                        .set_commands(
                            "line_ids",
                            vec![
                                erp_sdk::Command::create(
                                    RawVals::new()
                                        .set_cell("account_id", Cell::Id(f.books.bank))
                                        .set_cell("balance", Cell::Decimal(num("77"))),
                                ),
                                erp_sdk::Command::create(
                                    RawVals::new()
                                        .set_cell("account_id", Cell::Id(f.books.income))
                                        .set_cell("balance", Cell::Decimal(num("-77"))),
                                ),
                            ],
                        ),
                ],
            )
            .await
            .unwrap();
        if posted {
            entry
                .call::<(), ()>(&mut tx, "action_post", ())
                .await
                .unwrap();
        }
    }
    // Posted entries keep both journals in their ledger, from the journal and from the ledger form.
    let journals = tx.env().records("account.journal").unwrap();
    let ledger = tx
        .env()
        .records("account.journal.group")
        .unwrap()
        .browse([alternate])
        .unwrap();
    for (record, vals) in [
        (
            journals.browse([alt_journal]).unwrap(),
            RawVals::new().set_cell("journal_group_id", Cell::Null),
        ),
        (
            journals.browse([f.journal]).unwrap(),
            RawVals::new().set_cell("journal_group_id", Cell::Id(alternate)),
        ),
        (
            ledger.clone(),
            RawVals::new().set_commands(
                "included_journal_ids",
                vec![erp_sdk::Command::unlink(
                    RecId::from_real(alt_journal).unwrap(),
                )],
            ),
        ),
        (
            ledger,
            RawVals::new().set_commands(
                "included_journal_ids",
                vec![erp_sdk::Command::link(RecId::from_real(f.journal).unwrap())],
            ),
        ),
    ] {
        let error = tx
            .savepoint(async move |tx| record.write(tx, vals).await)
            .await
            .unwrap_err();
        assert_eq!(error.kind(), erp_sdk::ErrorKind::Validation, "{error}");
        assert!(
            error.message().contains("has posted entries, so it stays"),
            "{error}"
        );
    }
    journals
        .browse([alt_journal])
        .unwrap()
        .write(
            &mut tx,
            RawVals::new()
                .set_cell("journal_group_id", Cell::Id(alternate))
                .set_cell("name", text("Management adjustments")),
        )
        .await
        .unwrap();
    let other = other_company(&mut tx, f.company).await;
    tx.commit().await.unwrap();
    parallel_statements(&f, alternate).await;
    periods(&f.orm, other).await;
    let mut tx = erp_testkit::begin_audited_fixture(&f.orm, SUPERUSER_ID)
        .await
        .unwrap();
    let b2 = books(&mut tx, other).await;
    let foreign = posted_entry(
        &mut tx,
        &b2,
        b2.bank,
        b2.income,
        None,
        "888",
        d(2024, 2, 12),
    )
    .await;
    let foreign_item = items_on(&mut tx, &[&foreign], b2.bank).await.ids()[0];
    let other_report = xml_id(&mut tx, "account_reporting", "report_balance_sheet").await;
    let model = xml_id(&mut tx, "account", "model_account_move_line").await;
    tx.env()
        .records("ir.access")
        .unwrap()
        .create(
            &mut tx,
            vec![
                RawVals::new()
                    .set_cell("name", text("GL cash source restriction"))
                    .set_cell("model_id", Cell::Id(model))
                    .set_cell("operation", text("r"))
                    .set_cell(
                        "domain",
                        text(&format!("[('account_id', '=', {})]", f.books.bank)),
                    ),
            ],
        )
        .await
        .unwrap();
    tx.commit().await.unwrap();
    let restricted = policy_orm(&f.db, &f.orm).await;
    let mut tx = restricted.begin(f.reader).await.unwrap();
    let opts = ledger_options(&mut tx, &f).await;
    let c = cols(&opts);
    let top = runtime::report_lines(&tx.env(), &mut tx, &opts)
        .await
        .unwrap();
    // Only the readable bank items count: the draft, the alternate-ledger and the other company's
    // entries stay out, and the restriction is not bypassed to balance the books.
    let (accounts, total) = split_total(top["lines"].as_array().unwrap(), f.report);
    assert_eq!(accounts.len(), 1);
    assert_eq!(line_id(&accounts[0]), cash_id(&f));
    assert_eq!(amount(total, c.debit), num("50"));
    assert_eq!(amount(total, c.credit), num("10"));
    assert_eq!(amount(total, c.balance), num("1040"));
    // The extra ledger includes its bank item but cannot reveal the restricted income side.
    let mut combined = opts.clone();
    combined["provider"]["ledger_id"] = json!(alternate);
    let stale = runtime::report_lines(&tx.env(), &mut tx, &combined)
        .await
        .unwrap_err();
    assert!(
        stale.message().contains("Refresh the General Ledger"),
        "{stale}"
    );
    let combined = runtime::report_options(&tx.env(), &mut tx, f.report, &combined)
        .await
        .unwrap();
    let combined = &combined["options"];
    let (rows, total) = fiscal_accounts(&mut tx, combined).await;
    assert_eq!(rows.len(), 1);
    assert_eq!(amount(&total, c.debit), num("127"));
    assert_eq!(amount(&total, c.credit), num("10"));
    assert_eq!(amount(&total, c.balance), num("1117"));
    let drill = runtime::report_drill(
        &tx.env(),
        &mut tx,
        combined,
        line_id(&rows[0]),
        &json!({"cell":c.balance}),
    )
    .await
    .unwrap();
    assert_eq!(drill_balance(&mut tx, &drill).await, num("1117"));
    for forged in [
        account_id(f.report, f.books.income),
        account_id(f.report, b2.bank),
    ] {
        let error = runtime::report_expand(&tx.env(), &mut tx, &opts, &forged, 0)
            .await
            .unwrap_err();
        assert_eq!(error.kind(), erp_sdk::ErrorKind::Validation);
        assert_eq!(
            error.message(),
            "This account has no visible posted items in the General Ledger scope."
        );
    }
    for item in [i64::MAX, foreign_item] {
        let error = runtime::report_drill(
            &tx.env(),
            &mut tx,
            &opts,
            &item_id(f.report, f.books.bank, item),
            &json!({"item":"open"}),
        )
        .await
        .unwrap_err();
        assert_eq!(error.kind(), erp_sdk::ErrorKind::Validation);
        assert_eq!(
            error.message(),
            "This journal item is not visible in the General Ledger scope."
        );
    }
    let error = runtime::report_drill(
        &tx.env(),
        &mut tx,
        &opts,
        &account_id(other_report, f.books.bank),
        &json!({"cell":c.balance}),
    )
    .await
    .unwrap_err();
    assert_eq!(error.kind(), erp_sdk::ErrorKind::Validation);
    assert_eq!(
        error.message(),
        "This line is not part of this General Ledger."
    );
    // a reader is refused for the missing right, not told what the journal holds
    let error = tx
        .env()
        .records("account.journal")
        .unwrap()
        .browse([alt_journal])
        .unwrap()
        .write(
            &mut tx,
            RawVals::new().set_cell("journal_group_id", Cell::Null),
        )
        .await
        .unwrap_err();
    assert_eq!(error.kind(), erp_sdk::ErrorKind::Access, "{error}");
}

/// One management entry of 77 is included only by an explicit, readable ledger.
async fn parallel_statements(f: &Fixture, ledger: i64) {
    let mut tx = f.orm.begin(f.reader).await.unwrap();
    let env = tx.env();
    for name in [
        "report_general_ledger",
        "report_ledger_trial_balance",
        "report_profit_loss",
        "report_balance_sheet",
    ] {
        let report = xml_id(&mut tx, "account_reporting", name).await;
        let mut request = input(f);
        request["report"] = json!(report);
        if name == "report_balance_sheet" {
            request["date"] = json!({"preset":"custom","to":"2024-02-29"});
        }
        for selected in [None, Some(ledger)] {
            request["provider"] = json!({"ledger_id":selected});
            let reply = runtime::report_options(&env, &mut tx, report, &request)
                .await
                .unwrap();
            let options = &reply["options"];
            assert_eq!(options["provider"]["ledger_id"], json!(selected));
            assert!(
                reply["filters"]["ledgers"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|row| row["id"] == ledger && row["name"] == "GL management ledger")
            );
            let data = runtime::report_lines(&env, &mut tx, options).await.unwrap();
            let rows = data["lines"].as_array().unwrap();
            let extra = if selected.is_some() {
                num("77")
            } else {
                Decimal::ZERO
            };
            match name {
                "report_general_ledger" | "report_ledger_trial_balance" => {
                    let total = rows.last().unwrap();
                    for label in ["debit", "credit"] {
                        assert_eq!(
                            amount(total, col(options, label)),
                            num("220") + extra,
                            "{name} {label}"
                        );
                    }
                }
                _ => {
                    let (label, base) = if name == "report_profit_loss" {
                        ("Net Profit", "80")
                    } else {
                        ("Assets", "1110")
                    };
                    let row = rows.iter().find(|row| row["name"] == label).unwrap();
                    assert_eq!(
                        amount(row, col(options, "amount")),
                        num(base) + extra,
                        "{name}"
                    );
                }
            }
        }
        request["provider"] = json!({"ledger_id": -1});
        let invalid = runtime::report_options(&env, &mut tx, report, &request)
            .await
            .unwrap_err();
        assert_eq!(invalid.kind(), erp_sdk::ErrorKind::Validation);
        request["provider"] = json!({"ledger_id": 999_999_999});
        let missing = runtime::report_options(&env, &mut tx, report, &request)
            .await
            .unwrap_err();
        assert_eq!(missing.kind(), erp_sdk::ErrorKind::Access);
    }
    tx.rollback().await.unwrap();
}
