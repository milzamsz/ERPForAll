// SPDX-License-Identifier: MIT OR Apache-2.0
//! The consolidated statements show the result of the group. A comparison with the earlier rate
//! method covers the same period and is newer, but is never that result.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "integration assertions"
)]
#[path = "../../erp-cli/tests/support/accounting.rs"]
mod accounting;

use accounting::*;
use erp_addon_reporting::runtime;
use erp_modules::{InitOptions, ModuleName};
use erp_sdk::prelude::*;
use erp_sdk::serde_json::{Value as Json, json};
use erp_sdk::{Command, Context, SUPERUSER_ID};
use erp_testkit::TestDb;

#[test]
fn the_statements_leave_out_a_comparison_of_historical_rates() {
    big_stack(statements);
}

async fn create(tx: &mut Transaction, model: &str, vals: RawVals) -> i64 {
    tx.env()
        .records(model)
        .unwrap()
        .create(tx, vec![vals])
        .await
        .unwrap()
        .ids()[0]
}

/// The labels and amounts of the consolidated balance sheet at the end of 2024.
async fn balance_sheet(tx: &mut Transaction, env: &Env, companies: [i64; 2]) -> Json {
    let report = xml_id(tx, "account_reporting", "report_consolidated_bs").await;
    let selection = json!({
        "report": report, "companies": companies,
        "date": {"preset": "custom", "from": "2024-01-01", "to": "2024-12-31"}
    });
    let options = runtime::report_options(env, tx, report, &selection)
        .await
        .unwrap()["options"]
        .clone();
    let lines = runtime::report_lines(env, tx, &options).await.unwrap()["lines"].clone();
    lines
        .as_array()
        .unwrap()
        .iter()
        .map(|line| {
            let cells = line["cells"].as_array().unwrap();
            let values: Vec<&Json> = cells.iter().map(|cell| &cell["value"]).collect();
            json!([line["id"], values])
        })
        .collect()
}

async fn capital(tx: &mut Transaction, run: i64) -> Decimal {
    tx.query(
        "SELECT SUM(l.group_amount) FROM account_consolidation_line l \
         JOIN account_consolidation_account a ON a.id = l.consolidation_account_id \
         WHERE l.run_id = $1 AND a.section = 'equity_capital' \
           AND l.posting_level = '00_translated'",
        &[&run],
    )
    .await
    .unwrap()[0]
        .get(0)
}

async fn statements() {
    let db = TestDb::builder().pool_size(8).create().await.unwrap();
    let sys = system(&db, None);
    let init = Box::pin(sys.initialize(InitOptions::new().with_skip_auto_install(true)))
        .await
        .unwrap();
    let done = Box::pin(sys.button_immediate_install(
        &init.orm.env(SUPERUSER_ID, Context::new()),
        &[ModuleName::new("account_reporting").unwrap()],
    ))
    .await
    .unwrap();
    assert!(done.post_commit.is_clean());
    let orm = done.orm;
    let mut tx = erp_testkit::begin_audited_fixture(&orm, SUPERUSER_ID)
        .await
        .unwrap();
    let env = tx.env();
    erp_addon_base::ir_config_setting::toggle_group(
        &env,
        &mut tx,
        erp_addon_account::CONSOLIDATION_GROUP,
        true,
    )
    .await
    .unwrap();
    let parent = main_company(&mut tx).await;
    let home: i64 = tx
        .query(
            "SELECT currency_id::int8 FROM res_company WHERE id = $1",
            &[&parent],
        )
        .await
        .unwrap()[0]
        .get(0);
    let foreign: i64 = tx
        .query(
            "UPDATE res_currency SET active = true WHERE id = (SELECT min(id) FROM res_currency \
             WHERE id <> $1 AND rounding = 0.01) RETURNING id::int8",
            &[&home],
        )
        .await
        .unwrap()[0]
        .get(0);
    let sub = create(
        &mut tx,
        "res.company",
        RawVals::new()
            .set_cell("name", text("Subsidiary"))
            .set_cell("currency_id", Cell::Id(foreign)),
    )
    .await;
    tx.commit().await.unwrap();
    periods(&orm, parent).await;
    periods(&orm, sub).await;

    let mut tx = erp_testkit::begin_audited_fixture(&orm, SUPERUSER_ID)
        .await
        .unwrap();
    // units of the foreign currency for one of the group: 10 at the first payment, 20 later
    for (kind, date, value) in [
        ("historical", d(2024, 2, 1), "10"),
        ("historical", d(2024, 8, 1), "20"),
        ("closing", d(2024, 12, 31), "20"),
        ("monthly_average", d(2024, 12, 31), "20"),
        ("spot", d(2024, 1, 1), "20"),
    ] {
        let stored = tx
            .execute(
                "INSERT INTO res_currency_rate (name, currency_id, company_id, rate, rate_type_id) \
                 SELECT $1, $2, $3, $4, id FROM res_currency_rate_type WHERE code = $5",
                &[&date, &foreign, &parent, &num(value), &kind],
            )
            .await
            .unwrap();
        assert_eq!(stored, 1, "{kind}");
    }
    let bank = account(&mut tx, sub, "101900", "asset_cash").await;
    let equity = account(&mut tx, sub, "300100", "equity").await;
    let general = journal(&mut tx, sub, "GRPX", "general", None).await;
    for date in [d(2024, 2, 1), d(2024, 8, 1)] {
        let line = |account: i64, balance: &str| {
            Command::create(
                RawVals::new()
                    .set_cell("account_id", Cell::Id(account))
                    .set_cell("name", text("Capital"))
                    .set_cell("balance", Cell::Decimal(num(balance))),
            )
        };
        let entry = moves(&tx, sub)
            .create(
                &mut tx,
                vec![
                    RawVals::new()
                        .set_cell("move_type", text("entry"))
                        .set_cell("journal_id", Cell::Id(general))
                        .set_cell("date", Cell::Date(date))
                        .set_commands(
                            "line_ids",
                            vec![line(bank, "100000"), line(equity, "-100000")],
                        ),
                ],
            )
            .await
            .unwrap();
        entry
            .call::<(), ()>(&mut tx, "action_post", ())
            .await
            .unwrap();
    }
    let mut context = Context::new();
    context.set(
        "allowed_company_ids",
        Value::list([Value::Int(parent), Value::Int(sub)]),
    );
    let env = tx.env().with_context_replaced(context);
    let unit = |company: i64, parent: bool| {
        Command::create(
            RawVals::new()
                .set_cell("company_id", Cell::Id(company))
                .set_cell("is_parent", Cell::Bool(parent))
                .set_cell("consolidation_method", text("full"))
                .set_cell("ownership_pct", Cell::Decimal(num("100"))),
        )
    };
    let group = env
        .records("account.consolidation.group")
        .unwrap()
        .create(
            &mut tx,
            vec![
                RawVals::new()
                    .set_cell("name", text("Group"))
                    .set_cell("code", text("GRP"))
                    .set_cell("currency_id", Cell::Id(home))
                    .set_commands("unit_ids", vec![unit(parent, true), unit(sub, false)]),
            ],
        )
        .await
        .unwrap();
    for action in ["action_bootstrap_default_chart", "action_auto_map_units"] {
        group.call::<(), ()>(&mut tx, action, ()).await.unwrap();
    }
    let run = env
        .records("account.consolidation.run")
        .unwrap()
        .create(
            &mut tx,
            vec![
                RawVals::new()
                    .set_cell("name", text("FY2024"))
                    .set_cell("group_id", Cell::Id(group.ids()[0]))
                    .set_cell("date_from", Cell::Date(d(2024, 1, 1)))
                    .set_cell("date_to", Cell::Date(d(2024, 12, 31))),
            ],
        )
        .await
        .unwrap();
    run.call::<(), ()>(&mut tx, "action_execute_run", ())
        .await
        .unwrap();
    let result = balance_sheet(&mut tx, &env, [parent, sub]).await;
    assert!(!result.as_array().unwrap().is_empty());

    let _: Value = run
        .call(&mut tx, "action_compare_historical_rates", ())
        .await
        .unwrap();
    let other: i64 = tx
        .query(
            "SELECT id::int8 FROM account_consolidation_run WHERE compared_run_id = $1",
            &[&run.ids()[0]],
        )
        .await
        .unwrap()[0]
        .get(0);
    assert_eq!(capital(&mut tx, run.ids()[0]).await, num("-15000"));
    assert_eq!(capital(&mut tx, other).await, num("-10000"));
    assert_eq!(
        balance_sheet(&mut tx, &env, [parent, sub]).await,
        result,
        "the comparison is newer, but not the result of the group"
    );
    tx.rollback().await.unwrap();
}
