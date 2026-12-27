// SPDX-License-Identifier: MIT OR Apache-2.0
//! As-of balances, their drill-down and the printable statement, as an accounting reader.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "integration assertions"
)]
#[path = "../../erp-cli/tests/support/accounting.rs"]
mod accounting;

use accounting::*;
use erp_addon_account::locking::{LockField, LockPatch, change_lock_dates};
use erp_addon_reporting::{export, runtime};
use erp_modules::{InitOptions, ModuleName};
use erp_sdk::prelude::*;
use erp_sdk::serde_json::{self, Value as Json, json};
use erp_sdk::{Context, SUPERUSER_ID};
use erp_testkit::TestDb;

async fn schedule(
    tx: &mut Transaction,
    books: &Books,
    journal: i64,
    name: &str,
    kind: &str,
    basis: i64,
) -> Records {
    let (debit, credit) = if kind == "deferred_revenue" {
        (books.other_receivable, books.income)
    } else {
        (books.expense, books.other_receivable)
    };
    let (debit, credit) = if basis < 0 {
        (credit, debit)
    } else {
        (debit, credit)
    };
    let vals = RawVals::new()
        .set_cell("name", text(name))
        .set_cell("entry_kind", text(kind))
        .set_cell("company_id", Cell::Id(books.company))
        .set_cell("journal_id", Cell::Id(journal))
        .set_cell("debit_account_id", Cell::Id(debit))
        .set_cell("credit_account_id", Cell::Id(credit))
        .set_cell("start_date", Cell::Date(d(2024, 1, 15)))
        .set_cell("total_periods", Cell::Int(3))
        .set_cell("total_amount", Cell::Decimal(Decimal::from(basis.abs())));
    let entry = tx
        .env()
        .with_company(books.company)
        .unwrap()
        .records("account.recurring.entry")
        .unwrap()
        .create(tx, vec![vals])
        .await
        .unwrap();
    entry.call::<_, ()>(tx, "action_start", ()).await.unwrap();
    entry
}

fn line_id(row: &Json) -> &str {
    row["id"].as_str().unwrap()
}

fn balances(row: &Json, expected: [i64; 3]) {
    let actual: Vec<Decimal> = row["cells"]
        .as_array()
        .unwrap()
        .iter()
        .map(|cell| num(cell["value"].as_str().unwrap()))
        .collect();
    assert_eq!(actual, expected.map(Decimal::from), "{row}");
}

async fn options(tx: &mut Transaction, report: i64, company: i64, cutoff: &str) -> Json {
    runtime::report_options(
        &tx.env(),
        tx,
        report,
        &json!({"report":report,"companies":[company],"date":{"preset":"custom","to":cutoff}}),
    )
    .await
    .unwrap()["options"]
        .clone()
}

/// The cost of a bill that posts its dimensions is on their items, not on the bill line. The
/// schedule of its credit note is still taken off.
async fn credited_dimensions(tx: &mut Transaction, report: i64, company: i64) {
    let b = books(tx, company).await;
    let general = journal(tx, company, "DEF", "general", None).await;
    let env = tx.env().with_company(company).unwrap();
    let policy = RawVals::new()
        .set_cell("native_bill_dimensions", Cell::Bool(true))
        .set_cell("deferral_from_lines", Cell::Bool(true))
        .set_cell("deferral_start", text("automatic"))
        .set_cell("deferral_method", text("equal"))
        .set_cell("expense_accrual_account_id", Cell::Id(b.other_receivable))
        .set_cell("automatic_entry_default_journal_id", Cell::Id(general));
    env.records("res.company")
        .unwrap()
        .browse([company])
        .unwrap()
        .write(tx, policy)
        .await
        .unwrap();
    let plan = env
        .records("account.analytic.plan")
        .unwrap()
        .create(
            tx,
            vec![RawVals::new().set_cell("name", text("Cost Center"))],
        )
        .await
        .unwrap()
        .ids()[0];
    let center = env
        .records("account.analytic.account")
        .unwrap()
        .create(
            tx,
            vec![
                RawVals::new()
                    .set_cell("name", text("Outlet"))
                    .set_cell("company_id", Cell::Id(company))
                    .set_cell("plan_id", Cell::Id(plan)),
            ],
        )
        .await
        .unwrap()
        .ids()[0];
    let line = RawVals::new()
        .set_cell("name", text("Annual cover"))
        .set_cell("quantity", Cell::Decimal(num("1")))
        .set_cell("price_unit", Cell::Decimal(num("1200")))
        .set_cell("analytic_account_id", Cell::Id(center))
        .set_cell("service_start_date", Cell::Date(d(2024, 1, 1)))
        .set_cell("service_end_date", Cell::Date(d(2024, 12, 31)));
    let bill = moves(tx, company)
        .create(
            tx,
            vec![
                RawVals::new()
                    .set_cell("move_type", text("in_invoice"))
                    .set_cell("partner_id", Cell::Id(b.vendor))
                    .set_cell("invoice_date", Cell::Date(d(2024, 1, 5)))
                    .set_cell("date", Cell::Date(d(2024, 1, 5)))
                    .set_commands("invoice_line_ids", [Command::create(line)]),
            ],
        )
        .await
        .unwrap();
    bill.call::<(), ()>(tx, "action_post", ()).await.unwrap();
    let wizard = env
        .records("account.move.reversal")
        .unwrap()
        .create(
            tx,
            vec![
                RawVals::new()
                    .set_cell("move_id", Cell::Id(bill.ids()[0]))
                    .set_cell("date", Cell::Date(d(2024, 1, 20))),
            ],
        )
        .await
        .unwrap();
    let Value::Json(action) = wizard
        .call::<_, Value>(tx, "reverse_moves", ())
        .await
        .unwrap()
    else {
        panic!("the credit note opens");
    };
    moves(tx, company)
        .browse([action["res_id"].as_i64().unwrap()])
        .unwrap()
        .call::<(), ()>(tx, "action_post", ())
        .await
        .unwrap();

    let request = json!({
        "report": report,
        "companies": [company],
        "date": {"preset": "custom", "to": "2024-01-31"},
    });
    let options = runtime::report_options(&env, tx, report, &request)
        .await
        .unwrap()["options"]
        .clone();
    let rows = runtime::report_lines(&env, tx, &options).await.unwrap();
    let kind = &rows["lines"][0];
    balances(kind, [0, 0, 0]);
    let details = runtime::report_expand(&env, tx, &options, line_id(kind), 0)
        .await
        .unwrap();
    let mut totals: Vec<Decimal> = details["lines"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| num(row["cells"][0]["value"].as_str().unwrap()))
        .collect();
    totals.sort();
    assert_eq!(totals, ["-1200", "1200"].map(num));
}

#[test]
fn balances_reconcile_to_the_visible_schedules_and_posted_periods_at_each_cutoff() {
    big_stack(report);
}

async fn report() {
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
    .unwrap();
    assert!(installed.post_commit.is_clean());
    let orm = installed.orm;
    let mut tx = orm.begin(SUPERUSER_ID).await.unwrap();
    let company = main_company(&mut tx).await;
    let other = other_company(&mut tx, company).await;
    tx.commit().await.unwrap();
    periods(&orm, company).await;
    periods(&orm, other).await;
    let mut tx = erp_testkit::begin_audited_fixture(&orm, SUPERUSER_ID)
        .await
        .unwrap();
    let b = books(&mut tx, company).await;
    let j = journal(&mut tx, company, "DEF", "general", None).await;
    let expense = schedule(&mut tx, &b, j, "Annual rent", "deferred_expense", 300).await;
    let hidden = schedule(&mut tx, &b, j, "Restricted rent", "deferred_expense", 300).await;
    schedule(&mut tx, &b, j, "Service contract", "deferred_revenue", 300).await;
    let offset = schedule(&mut tx, &b, j, "Service credit", "deferred_revenue", -90).await;
    for entry in [&expense, &hidden, &offset] {
        entry
            .call::<_, ()>(&mut tx, "action_post_next_entry", ())
            .await
            .unwrap();
    }
    change_lock_dates(
        &mut tx,
        company,
        &LockPatch::new().set(LockField::FiscalYear, Some(d(2024, 2, 29))),
    )
    .await
    .unwrap();
    // The real journal for the February installment posts in March. The third journal is
    // posted on March 15, but a separate rule hides it from this accountant below.
    for _ in 0..2 {
        expense
            .call::<_, ()>(&mut tx, "action_post_next_entry", ())
            .await
            .unwrap();
    }
    let february = tx.query(
        "SELECT p.date, m.date, m.id::int8 FROM account_recurring_period p JOIN account_move m ON m.id=p.move_id WHERE p.entry_id=$1 AND p.sequence=2",
        &[&expense.ids()[0]],
    ).await.unwrap();
    assert_eq!(february[0].get::<_, Date>(0), d(2024, 2, 15));
    assert!((d(2024, 3, 1)..=d(2024, 3, 31)).contains(&february[0].get::<_, Date>(1)));
    let effective_move: i64 = february[0].get(2);
    let admin = xml_id(&mut tx, "base", "group_system").await;
    user(&mut tx, "deferral.admin", company, &[admin]).await;
    let access = xml_id(&mut tx, "account", "group_account_readonly").await;
    let reader =
        erp_sdk::UserId::new(user(&mut tx, "deferral.reader", company, &[access]).await).unwrap();
    let hidden_move: i64 = tx
        .query(
            "SELECT move_id::int8 FROM account_recurring_period WHERE entry_id=$1 AND sequence=3",
            &[&expense.ids()[0]],
        )
        .await
        .unwrap()[0]
        .get(0);
    for (model, excluded) in [
        ("model_account_recurring_entry", hidden.ids()[0]),
        ("model_account_move", hidden_move),
    ] {
        let model = xml_id(&mut tx, "account", model).await;
        tx.env()
            .records("ir.access")
            .unwrap()
            .create(
                &mut tx,
                vec![
                    RawVals::new()
                        .set_cell("name", text("Restricted accounting record"))
                        .set_cell("model_id", Cell::Id(model))
                        .set_cell("operation", text("r"))
                        .set_cell("domain", text(&format!("[('id', '!=', {excluded})]"))),
                ],
            )
            .await
            .unwrap();
    }
    // the analysis nets the credit against the contract, as the report does below
    let net: Decimal = tx
        .query(
            "SELECT SUM(net_amount) FROM account_recurring_period \
             WHERE entry_kind = 'deferred_revenue'",
            &[],
        )
        .await
        .unwrap()[0]
        .get(0);
    assert_eq!(net, num("210"));
    let rid = xml_id(&mut tx, "account_reporting", "report_deferrals").await;
    credited_dimensions(&mut tx, rid, other).await;
    tx.commit().await.unwrap();
    let secured = policy_orm(&db, &orm).await;
    let mut tx = secured.begin(reader).await.unwrap();
    let env = tx.env();
    let before = options(&mut tx, rid, company, "2024-01-14").await;
    assert_eq!(
        runtime::report_lines(&env, &mut tx, &before).await.unwrap()["lines"],
        json!([])
    );
    let jan = options(&mut tx, rid, company, "2024-01-31").await;
    let rows = runtime::report_lines(&env, &mut tx, &jan).await.unwrap();
    let kinds = rows["lines"].as_array().unwrap();
    assert_eq!(kinds.len(), 2);
    balances(&kinds[0], [210, -30, 240]);
    let sales = runtime::report_expand(&env, &mut tx, &jan, line_id(&kinds[0]), 0)
        .await
        .unwrap();
    balances(&sales["lines"][0], [300, 0, 300]);
    balances(&sales["lines"][1], [-90, -30, -60]);
    let credit = runtime::report_expand(&env, &mut tx, &jan, line_id(&sales["lines"][1]), 0)
        .await
        .unwrap();
    balances(&credit["lines"][0], [-30, -30, 0]);
    // Batch expansion uses the same signed, caller-visible installment rows as a single schedule.
    let mut all = jan.clone();
    all["unfold_all"] = json!(true);
    let opened = runtime::report_lines(&env, &mut tx, &all).await.unwrap();
    for expected in credit["lines"].as_array().unwrap() {
        assert!(
            opened["lines"]
                .as_array()
                .unwrap()
                .iter()
                .any(|row| row["id"] == expected["id"]
                    && row["cells"] == expected["cells"]
                    && row["caret"] == expected["caret"])
        );
    }
    balances(&kinds[1], [300, 100, 200]);
    let details = runtime::report_expand(&env, &mut tx, &jan, line_id(&kinds[1]), 0)
        .await
        .unwrap();
    let entries = details["lines"].as_array().unwrap();
    assert_eq!(entries.len(), 1);
    balances(&entries[0], [300, 100, 200]);
    let entry = line_id(&entries[0]);
    let periods = runtime::report_expand(&env, &mut tx, &jan, entry, 0)
        .await
        .unwrap();
    let months = periods["lines"].as_array().unwrap();
    assert_eq!(months.len(), 3);
    balances(&months[0], [100, 100, 0]);
    balances(&months[1], [100, 0, 100]);
    balances(&months[2], [100, 0, 100]);
    let action = runtime::report_drill(&env, &mut tx, &jan, entry, &json!({"item":"schedule"}))
        .await
        .unwrap();
    assert_eq!(action["res_id"], expense.ids()[0]);
    let moves = runtime::report_drill(&env, &mut tx, &jan, entry, &json!({"item":"entries"}))
        .await
        .unwrap();
    let movement = runtime::report_drill(
        &env,
        &mut tx,
        &jan,
        line_id(&months[0]),
        &json!({"item":"entry"}),
    )
    .await
    .unwrap();
    assert_eq!(movement["res_model"], "account.move");
    assert!(movement["res_id"].is_i64());
    assert_eq!(moves["domain"], json!([["id", "in", [movement["res_id"]]]]));
    assert!(
        runtime::report_drill(
            &env,
            &mut tx,
            &jan,
            line_id(&months[1]),
            &json!({"item":"entry"})
        )
        .await
        .is_err()
    );
    let forged = format!(
        "{}|group:entry_id~account.recurring.entry~{}",
        line_id(&kinds[1]),
        hidden.ids()[0]
    );
    assert!(
        runtime::report_expand(&env, &mut tx, &jan, &forged, 0)
            .await
            .is_err()
    );
    assert!(
        runtime::report_drill(&env, &mut tx, &jan, &forged, &json!({"item":"entries"}))
            .await
            .is_err()
    );
    let mut other_company = jan.clone();
    other_company["companies"] = json!([other]);
    assert!(
        runtime::report_lines(&env, &mut tx, &other_company)
            .await
            .is_err()
    );
    let feb = options(&mut tx, rid, company, "2024-02-29").await;
    let rows = runtime::report_lines(&env, &mut tx, &feb).await.unwrap();
    balances(&rows["lines"][1], [300, 100, 200]);
    let feb_details = runtime::report_expand(&env, &mut tx, &feb, line_id(&kinds[1]), 0)
        .await
        .unwrap();
    balances(&feb_details["lines"][0], [300, 100, 200]);
    let feb_months = runtime::report_expand(&env, &mut tx, &feb, entry, 0)
        .await
        .unwrap();
    balances(&feb_months["lines"][1], [100, 0, 100]);
    assert!(
        runtime::report_drill(
            &env,
            &mut tx,
            &feb,
            line_id(&months[1]),
            &json!({"item":"entry"})
        )
        .await
        .is_err()
    );
    let feb_journals =
        runtime::report_drill(&env, &mut tx, &feb, entry, &json!({"item":"entries"}))
            .await
            .unwrap();
    assert_eq!(feb_journals["domain"], moves["domain"]);
    let march = options(&mut tx, rid, company, "2024-03-31").await;
    let rows = runtime::report_lines(&env, &mut tx, &march).await.unwrap();
    balances(&rows["lines"][1], [300, 200, 100]);
    let march_months = runtime::report_expand(&env, &mut tx, &march, entry, 0)
        .await
        .unwrap();
    balances(&march_months["lines"][1], [100, 100, 0]);
    balances(&march_months["lines"][2], [100, 0, 100]);
    let effective = runtime::report_drill(
        &env,
        &mut tx,
        &march,
        line_id(&months[1]),
        &json!({"item":"entry"}),
    )
    .await
    .unwrap();
    assert_eq!(effective["res_id"], effective_move);
    assert!(
        runtime::report_drill(
            &env,
            &mut tx,
            &march,
            line_id(&months[2]),
            &json!({"item":"entry"})
        )
        .await
        .is_err()
    );
    let journals = runtime::report_drill(&env, &mut tx, &march, entry, &json!({"item":"entries"}))
        .await
        .unwrap();
    let mut ids: Vec<_> = journals["domain"][0][2]
        .as_array()
        .unwrap()
        .iter()
        .map(|id| id.as_i64().unwrap())
        .collect();
    ids.sort_unstable();
    assert_eq!(ids, [movement["res_id"].as_i64().unwrap(), effective_move]);
    let payload = serde_json::to_vec(&json!({"report":rid,"options":feb,"format":"pdf"})).unwrap();
    export::prepare(&mut tx, &payload)
        .await
        .unwrap()
        .document()
        .unwrap();
    tx.rollback().await.unwrap();
}
