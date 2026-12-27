// SPDX-License-Identifier: MIT OR Apache-2.0
//! As-of financial position through the installed Accounting reporting menu definition.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "integration assertions"
)]

#[allow(clippy::panic, reason = "shared fixture field assertions")]
#[path = "support/accounting.rs"]
mod accounting;
use accounting::*;
use erp_addon_reporting::runtime;
use erp_modules::{InitOptions, ModuleName};
use erp_orm::UserId;
use erp_sdk::{Cell, Command, Context, RawVals, SUPERUSER_ID};
use erp_testkit::TestDb;
use serde_json::json;

#[test]
fn balance_sheet_reconciles_both_sides_before_and_after_earnings_allocation() {
    big_stack(statement);
}

async fn statement() {
    let db = TestDb::builder().pool_size(8).create().await.unwrap();
    let system = system(&db, None);
    let initial = system
        .initialize(InitOptions::new().with_skip_auto_install(true))
        .await
        .unwrap();
    let installed = system
        .button_immediate_install(
            &initial.orm.env(SUPERUSER_ID, Context::new()),
            &[ModuleName::new("account_reporting").unwrap()],
        )
        .await
        .unwrap();
    assert!(installed.post_commit.is_clean());
    let orm = &installed.orm;
    let mut tx = orm.begin(SUPERUSER_ID).await.unwrap();
    let company = main_company(&mut tx).await;
    fiscal_year_end(&mut tx, company, 30, 6).await.unwrap();
    tx.commit().await.unwrap();
    drop(tx);
    erp_addon_account::fiscal::ensure_periods(
        orm,
        erp_sdk::BeginOptions::new(SUPERUSER_ID),
        company,
        d(2024, 1, 1),
        d(2025, 6, 30),
    )
    .await
    .unwrap();
    let mut tx = erp_testkit::begin_audited_fixture(orm, SUPERUSER_ID)
        .await
        .unwrap();
    let b = books(&mut tx, company).await;
    let equity = account(&mut tx, company, "301900", "equity").await;
    posted_entry(&mut tx, &b, b.bank, equity, None, "1000", d(2024, 1, 1)).await;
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
    posted_entry(
        &mut tx,
        &b,
        b.payable,
        b.bank,
        Some(b.vendor),
        "10",
        d(2024, 2, 20),
    )
    .await;
    // Close the two P&L accounts to the equity account in March.
    posted_entry(&mut tx, &b, b.income, equity, None, "120", d(2024, 3, 1)).await;
    posted_entry(&mut tx, &b, equity, b.expense, None, "40", d(2024, 3, 1)).await;
    posted_entry(&mut tx, &b, b.bank, b.income, None, "300", d(2024, 6, 30)).await;
    posted_entry(&mut tx, &b, b.bank, b.income, None, "100", d(2024, 7, 1)).await;
    // A partial transfer, or one passed off as a closing entry before fiscal year end,
    // must never erase an operating result.
    let transfer = |date, amount| {
        RawVals::new()
            .set_cell("date", Cell::Date(date))
            .set_cell("is_closing_entry", Cell::Bool(true))
            .set_commands(
                "line_ids",
                [(b.income, num(amount)), (equity, -num(amount))].map(|(account, value)| {
                    Command::create(
                        RawVals::new()
                            .set_cell("account_id", Cell::Id(account))
                            .set_cell("balance", Cell::Decimal(value)),
                    )
                }),
            )
    };
    let journal = moves(&tx, company);
    for bad in [
        transfer(d(2025, 6, 29), "100"),
        transfer(d(2025, 6, 30), "10"),
    ] {
        let err = tx
            .savepoint(async |tx| {
                let entry = journal.create(tx, vec![bad]).await?;
                entry.call::<_, ()>(tx, "action_post", ()).await
            })
            .await
            .unwrap_err();
        assert!(err.message().contains("full balance"), "{err}");
    }
    let closing = journal
        .create(&mut tx, vec![transfer(d(2025, 6, 30), "100")])
        .await
        .unwrap();
    closing
        .call::<_, ()>(&mut tx, "action_post", ())
        .await
        .unwrap();
    assert!(try_call(&closing, &mut tx, "action_post").await.is_err());
    let profit = xml_id(&mut tx, "account_reporting", "report_profit_loss").await;
    let summary = xml_id(&mut tx, "account_reporting", "report_executive_summary").await;
    let report = xml_id(&mut tx, "account_reporting", "report_balance_sheet").await;
    let group = xml_id(&mut tx, "base", "group_system").await;
    user(&mut tx, "position.admin", company, &[group]).await;
    let group = xml_id(&mut tx, "account", "group_account_readonly").await;
    let reader = user(&mut tx, "position.reader", company, &[group]).await;
    tx.install_audit_schema().await.unwrap();
    tx.commit().await.unwrap();
    drop(tx);
    let orm = policy_orm(&db, orm).await;
    let mut tx = orm.begin(UserId::new(reader).unwrap()).await.unwrap();
    for (date, capital, open_result) in [("2024-02-29", "1000", "80"), ("2024-03-01", "1080", "0")]
    {
        let options =
            json!({"report":report,"companies":[company],"date":{"preset":"custom","to":date}});
        let mut all = options.clone();
        all["unfold_all"] = json!(true);
        tx.capture_statements(true);
        let output = runtime::report_lines(&tx.env(), &mut tx, &all)
            .await
            .unwrap();
        // One grouped source read per date scope, independent of the number of parents.
        let reads = tx
            .captured()
            .iter()
            .filter(|s| {
                s.contains("account_move_line")
                    && s.contains("GROUP BY")
                    && s.to_ascii_lowercase().contains("sum(")
            })
            .count();
        tx.capture_statements(false);
        assert_eq!(
            reads, 3,
            "one grouped ledger read for each of cumulative, current and prior scopes"
        );
        let expanded = output["lines"].as_array().unwrap();
        let root = expanded
            .iter()
            .filter_map(|r| r["id"].as_str())
            .find(|id| id.ends_with("|line:RECEIVABLES~~"))
            .unwrap();
        let separate = runtime::report_expand(&tx.env(), &mut tx, &all, root, 0)
            .await
            .unwrap();
        let details = separate["lines"].as_array().unwrap();
        assert!(!details.is_empty());
        let prefix = format!("{root}|group:");
        let from_all: Vec<_> = expanded
            .iter()
            .filter(|r| r["id"].as_str().unwrap().starts_with(&prefix))
            .collect();
        assert_eq!(from_all, details.iter().collect::<Vec<_>>());

        let capital_row = expanded
            .iter()
            .find(|row| row["name"] == "Retained Earnings & Capital")
            .unwrap();
        assert_eq!(capital_row["cells"][0]["drillable"], true);
        let drill = runtime::report_drill(
            &tx.env(),
            &mut tx,
            &all,
            capital_row["id"].as_str().unwrap(),
            &json!({"cell":0}),
        )
        .await
        .unwrap();
        let items = tx
            .env()
            .records("account.move.line")
            .unwrap()
            .search(
                &mut tx,
                &erp_sdk::Domain::from_json(&drill["domain"]).unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(items.len(), if date == "2024-02-29" { 1 } else { 3 });
        let amount = |name: &str| {
            let row = output["lines"]
                .as_array()
                .unwrap()
                .iter()
                .find(|row| row["name"] == name)
                .unwrap();
            num(row["cells"][0]["value"].as_str().unwrap())
        };
        assert_eq!(amount("Assets"), num("1110"));
        assert_eq!(amount("Liabilities"), num("30"));
        assert_eq!(amount("Retained Earnings & Capital"), num(capital));
        assert_eq!(amount("Current Year Earnings"), num(open_result));
        assert_eq!(amount("Previous Years Unallocated Earnings"), num("0"));
        assert_eq!(amount("Equity"), num("1080"));
        assert_eq!(
            amount("Equity"),
            amount("Retained Earnings & Capital")
                + amount("Current Year Earnings")
                + amount("Previous Years Unallocated Earnings")
        );
        assert_eq!(amount("Assets"), amount("Liabilities and Equity"));
        assert_eq!(
            amount("Liabilities and Equity"),
            amount("Liabilities") + amount("Equity")
        );
    }
    let options = json!({"report":report,"companies":[company],"date":{"preset":"custom","to":"2024-07-31"},
        "comparison":{"mode":"custom","to":"2024-06-30"}});
    let output = runtime::report_lines(&tx.env(), &mut tx, &options)
        .await
        .unwrap();
    let lines = output["lines"].as_array().unwrap();
    for (label, now, previous) in [
        ("Current Year Earnings", "100", "300"),
        ("Previous Years Unallocated Earnings", "300", "0"),
        ("Assets", "1510", "1410"),
        ("Liabilities and Equity", "1510", "1410"),
    ] {
        let row = lines.iter().find(|row| row["name"] == label).unwrap();
        for (column, expected) in [now, previous].into_iter().enumerate() {
            assert_eq!(
                num(row["cells"][column]["value"].as_str().unwrap()),
                num(expected),
                "{label}"
            );
        }
    }
    for id in [profit, summary, report] {
        let period = if id == report {
            json!({"preset":"custom","to":"2025-06-30"})
        } else {
            json!({"preset":"custom","from":"2024-07-01","to":"2025-06-30"})
        };
        let data = runtime::report_lines(
            &tx.env(),
            &mut tx,
            &json!({"report":id,"companies":[company],"date":period}),
        )
        .await
        .unwrap();
        let amount = |name: &str| {
            let row = data["lines"]
                .as_array()
                .unwrap()
                .iter()
                .find(|r| r["name"] == name)
                .unwrap();
            num(row["cells"][0]["value"].as_str().unwrap())
        };
        if id == report {
            assert_eq!(amount("Current Year Earnings"), num("0"));
            assert_eq!(amount("Retained Earnings & Capital"), num("1180"));
            assert_eq!(amount("Assets"), amount("Liabilities and Equity"));
        } else {
            assert_eq!(amount("Net Profit"), num("100"));
        }
    }
}
