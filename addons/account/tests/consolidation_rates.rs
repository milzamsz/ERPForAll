// SPDX-License-Identifier: MIT OR Apache-2.0
//! Consolidation of a foreign subsidiary: equity at the rate of each entry, the results of earlier
//! years at the average rate of their own year.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "tests"
)]

use std::collections::BTreeMap;

use erp_sdk::prelude::*;
use erp_sdk::{BeginOptions, Command, Context, OperationIdentity, SUPERUSER_ID};
use erp_testkit::Harness;

#[path = "consolidation_rates/acquisitions.rs"]
mod acquisitions;
#[path = "support/external_ids.rs"]
mod external_ids;
#[path = "support/posting_groups.rs"]
mod posting_groups;

fn text(value: &str) -> Cell {
    Cell::Str(value.into())
}

fn dec(value: &str) -> Decimal {
    value.parse().unwrap()
}

fn d(y: i32, m: u32, day: u32) -> Date {
    Date::from_ymd(y, m, day).unwrap()
}

async fn harness() -> Harness {
    Harness::builder([
        &erp_addon_base::ADDON,
        &erp_addon_web::ADDON,
        &erp_addon_uom::ADDON,
        &erp_addon_product::ADDON,
        &erp_addon_analytic::ADDON,
        &erp_addon_account::ADDON,
        &external_ids::ADDON,
    ])
    .require_sql_objects([&erp_addon_account::reconcile::history_guard::MANIFEST])
    .schema_sync_options(erp_testkit::SchemaSyncOptions::inline().lifecycle(true))
    .build()
    .await
    .unwrap()
}

struct Group {
    id: i64,
    parent: i64,
    sub: i64,
    idr: i64,
    /// Accounts by company and code.
    accounts: BTreeMap<(i64, &'static str), i64>,
    journals: BTreeMap<i64, i64>,
}

async fn create(tx: &mut Transaction, company: Option<i64>, model: &str, vals: RawVals) -> i64 {
    let env = match company {
        Some(company) => tx.env().with_company(company).unwrap(),
        None => tx.env(),
    };
    env.records(model)
        .unwrap()
        .create(tx, vec![vals])
        .await
        .unwrap()
        .ids()[0]
}

/// Creates the accounts and the journal of `company`.
async fn chart(
    tx: &mut Transaction,
    company: i64,
    accounts: &mut BTreeMap<(i64, &'static str), i64>,
    journals: &mut BTreeMap<i64, i64>,
) {
    for (code, kind) in [
        ("1000", "asset_cash"),
        ("1500", "asset_non_current"),
        ("3000", "equity"),
        ("3200", "equity_unaffected"),
        ("4000", "income"),
        ("5000", "expense"),
    ] {
        let id = create(
            tx,
            Some(company),
            "account.account",
            RawVals::new()
                .set_cell("name", text(code))
                .set_cell("code", text(code))
                .set_cell("account_type", text(kind)),
        )
        .await;
        accounts.insert((company, code), id);
    }
    let journal: i64 = tx
        .query(
            "INSERT INTO account_journal (name, code, active, type, company_id, sequence, \
             refund_sequence, payment_sequence, sequence_reset, sequence_padding, color, \
             show_on_dashboard) \
             VALUES (jsonb_build_object('en_US', 'General'), 'GEN', true, 'general', $1, 10, \
             false, false, 'month', 4, 0, true) RETURNING id::int8",
            &[&company],
        )
        .await
        .unwrap()[0]
        .get(0);
    journals.insert(company, journal);
}

/// A dollar parent with one rupiah subsidiary of which it owns `share` percent.
async fn group(tx: &mut Transaction, method: &str, share: &str, fallback: bool) -> Group {
    group_with(tx, method, share, fallback, true).await
}

/// The same, with a subsidiary in dollars unless it is `foreign`.
async fn group_with(
    tx: &mut Transaction,
    method: &str,
    share: &str,
    fallback: bool,
    foreign: bool,
) -> Group {
    posting_groups::seed(tx, false).await;
    tx.execute(
        "INSERT INTO res_groups_implied_rel (gid, hid) \
         SELECT u.res_id, f.res_id FROM ir_model_data u CROSS JOIN ir_model_data f \
         WHERE u.module = 'base' AND u.name = 'group_user' AND f.module = 'account' \
           AND f.name = 'group_group_consolidation'",
        &[],
    )
    .await
    .unwrap();
    let mut currencies = Vec::new();
    for (code, rounding) in [("USD", "0.01"), ("IDR", "1")] {
        let known = tx
            .query(
                "SELECT id::int8 FROM res_currency WHERE name = $1",
                &[&code],
            )
            .await
            .unwrap();
        currencies.push(match known.first() {
            Some(row) => row.get::<_, i64>(0),
            None => {
                create(
                    tx,
                    None,
                    "res.currency",
                    RawVals::new()
                        .set_cell("name", text(code))
                        .set_cell("symbol", text(code))
                        .set_cell("rounding", Cell::Decimal(dec(rounding)))
                        .set_cell("active", Cell::Bool(true)),
                )
                .await
            }
        });
    }
    for code in ["spot", "closing", "monthly_average", "historical"] {
        tx.execute(
            "INSERT INTO res_currency_rate_type (code, name, date_rule, later_fallback, active) \
             SELECT $1::text, jsonb_build_object('en_US', $1::text), 'on_or_before', false, true \
             WHERE NOT EXISTS (SELECT 1 FROM res_currency_rate_type WHERE code = $1::text)",
            &[&code],
        )
        .await
        .unwrap();
    }
    let mut companies = Vec::new();
    let local = currencies[usize::from(foreign)];
    for (name, currency) in [("Parent", currencies[0]), ("Subsidiary", local)] {
        companies.push(
            create(
                tx,
                None,
                "res.company",
                RawVals::new()
                    .set_cell("name", text(name))
                    .set_cell("currency_id", Cell::Id(currency)),
            )
            .await,
        );
    }
    let (parent, sub) = (companies[0], companies[1]);
    let mut accounts = BTreeMap::new();
    let mut journals = BTreeMap::new();
    for company in [parent, sub] {
        chart(tx, company, &mut accounts, &mut journals).await;
    }
    let unit = |company: i64, parent: bool, method: &str, share: &str| {
        RawVals::new()
            .set_cell("company_id", Cell::Id(company))
            .set_cell("is_parent", Cell::Bool(parent))
            .set_cell("consolidation_method", text(method))
            .set_cell("ownership_pct", Cell::Decimal(dec(share)))
    };
    let env = everywhere(tx, parent, sub);
    let id = env
        .records("account.consolidation.group")
        .unwrap()
        .create(
            tx,
            vec![
                RawVals::new()
                    .set_cell("name", text("Group"))
                    .set_cell("code", text("GRP"))
                    .set_cell("currency_id", Cell::Id(currencies[0]))
                    .set_cell("fallback_to_spot", Cell::Bool(fallback))
                    .set_commands(
                        "unit_ids",
                        vec![
                            Command::create(unit(parent, true, "full", "100").set_cell(
                                "investment_account_id",
                                Cell::Id(accounts[&(parent, "1500")]),
                            )),
                            Command::create(unit(sub, false, method, share)),
                        ],
                    ),
            ],
        )
        .await
        .unwrap();
    for action in ["action_bootstrap_default_chart", "action_auto_map_units"] {
        id.call::<(), ()>(tx, action, ()).await.unwrap();
    }
    Group {
        id: id.ids()[0],
        parent,
        sub,
        idr: currencies[1],
        accounts,
        journals,
    }
}

fn everywhere(tx: &Transaction, parent: i64, sub: i64) -> Env {
    let mut context = Context::new();
    context.set(
        "allowed_company_ids",
        Value::list([Value::Int(parent), Value::Int(sub)]),
    );
    tx.env().with_context_replaced(context)
}

/// Rupiah for one dollar.
async fn rate(tx: &mut Transaction, g: &Group, kind: &str, date: Date, value: &str) {
    tx.execute(
        "INSERT INTO res_currency_rate (name, currency_id, company_id, rate, rate_type_id) \
         SELECT $1, $2, $3, $4, id FROM res_currency_rate_type WHERE code = $5",
        &[&date, &g.idr, &g.parent, &dec(value), &kind],
    )
    .await
    .unwrap();
}

/// Posts `amount` from `credit` to `debit`.
async fn entry(
    tx: &mut Transaction,
    g: &Group,
    accounts: (i64, &'static str, &'static str),
    date: Date,
    amount: &str,
) {
    entry_with(tx, g, accounts, date, amount, None).await;
}

/// The same with another company of the group as the partner.
async fn entry_with(
    tx: &mut Transaction,
    g: &Group,
    (company, debit, credit): (i64, &'static str, &'static str),
    date: Date,
    amount: &str,
    partner: Option<i64>,
) {
    let line = |code: &'static str, amount: Decimal| {
        let vals = RawVals::new()
            .set_cell("account_id", Cell::Id(g.accounts[&(company, code)]))
            .set_cell("name", text("Entry"))
            .set_cell("balance", Cell::Decimal(amount));
        Command::create(match partner {
            Some(partner) => vals.set_cell("trading_partner_company_id", Cell::Id(partner)),
            None => vals,
        })
    };
    let entry = tx
        .env()
        .with_company(company)
        .unwrap()
        .records("account.move")
        .unwrap()
        .create(
            tx,
            vec![
                RawVals::new()
                    .set_cell("move_type", text("entry"))
                    .set_cell("journal_id", Cell::Id(g.journals[&company]))
                    .set_cell("date", Cell::Date(date))
                    .set_commands(
                        "line_ids",
                        vec![line(debit, dec(amount)), line(credit, -dec(amount))],
                    ),
            ],
        )
        .await
        .unwrap();
    entry.call::<(), ()>(tx, "action_post", ()).await.unwrap();
}

async fn draft(tx: &mut Transaction, g: &Group, year: i32) -> Records {
    everywhere(tx, g.parent, g.sub)
        .records("account.consolidation.run")
        .unwrap()
        .create(
            tx,
            vec![
                RawVals::new()
                    .set_cell("name", text(&format!("FY{year}")))
                    .set_cell("group_id", Cell::Id(g.id))
                    .set_cell("date_from", Cell::Date(d(year, 1, 1)))
                    .set_cell("date_to", Cell::Date(d(year, 12, 31))),
            ],
        )
        .await
        .unwrap()
}

async fn execute(tx: &mut Transaction, run: &Records) -> Result<()> {
    let run = run.clone();
    tx.savepoint(async |tx| run.call::<(), ()>(tx, "action_execute_run", ()).await)
        .await
}

/// The translated balance of the subsidiary per group item, credits negative.
async fn translated(tx: &mut Transaction, g: &Group, run: &Records) -> BTreeMap<String, Decimal> {
    sums(
        tx,
        "SELECT a.section::text, SUM(l.group_amount) FROM account_consolidation_line l \
         JOIN account_consolidation_account a ON a.id = l.consolidation_account_id \
         WHERE l.run_id = $1 AND l.company_id = $2 AND l.posting_level = '00_translated' \
         GROUP BY 1",
        run,
        g.sub,
    )
    .await
}

/// The consolidated balance per group item.
async fn consolidated(tx: &mut Transaction, run: &Records) -> BTreeMap<String, Decimal> {
    sums(
        tx,
        "SELECT a.section::text, SUM(l.group_amount) FROM account_consolidation_line l \
         JOIN account_consolidation_account a ON a.id = l.consolidation_account_id \
         WHERE l.run_id = $1 AND $2::int8 IS NOT NULL GROUP BY 1",
        run,
        0,
    )
    .await
}

/// The web client can open what the button returned: only it knows which views it takes.
async fn opens_a_list(tx: &mut Transaction, run: &Records, shown: Value) {
    let opened: Value = run
        .call(tx, "erp_normalize_action_result", (1_u64, shown))
        .await
        .unwrap();
    let opened = format!("{opened:?}");
    assert!(opened.contains("account.consolidation.line"), "{opened}");
}

async fn sums(
    tx: &mut Transaction,
    sql: &str,
    run: &Records,
    company: i64,
) -> BTreeMap<String, Decimal> {
    tx.query(sql, &[&run.ids()[0], &company])
        .await
        .unwrap()
        .iter()
        .map(|row| (row.get(0), row.get::<_, Decimal>(1).normalize()))
        .filter(|(_, amount)| !amount.is_zero())
        .collect()
}

fn amounts<const N: usize>(values: [(&str, &str); N]) -> BTreeMap<String, Decimal> {
    values
        .into_iter()
        .map(|(section, amount)| (section.to_owned(), dec(amount)))
        .collect()
}

async fn detail(tx: &mut Transaction, g: &Group, run: &Records, section: &str) -> String {
    tx.query(
        "SELECT COALESCE(l.rate_detail, '') FROM account_consolidation_line l \
         JOIN account_consolidation_account a ON a.id = l.consolidation_account_id \
         WHERE l.run_id = $1 AND l.company_id = $2 AND a.section = $3 \
           AND l.posting_level = '00_translated'",
        &[&run.ids()[0], &g.sub, &section],
    )
    .await
    .unwrap()[0]
        .get(0)
}

/// The example of the RFC: the parent paid in 10,000 dollars at 15,000 and again at 16,000.
async fn paid_in_twice(tx: &mut Transaction, g: &Group) {
    for (kind, date, value) in [
        ("historical", d(2023, 1, 1), "15000"),
        ("historical", d(2025, 1, 1), "16000"),
        ("closing", d(2025, 12, 31), "16000"),
        ("monthly_average", d(2025, 12, 1), "16000"),
    ] {
        rate(tx, g, kind, date, value).await;
    }
    entry(tx, g, (g.parent, "1000", "3000"), d(2023, 1, 2), "20000").await;
    for (date, dollars, rupiah) in [
        (d(2023, 1, 10), "10000", "150000000"),
        (d(2025, 1, 10), "10000", "160000000"),
    ] {
        entry(tx, g, (g.parent, "1500", "1000"), date, dollars).await;
        entry(tx, g, (g.sub, "1000", "3000"), date, rupiah).await;
    }
}

#[tokio::test]
async fn capital_keeps_the_rate_of_each_entry_and_leaves_no_false_goodwill() {
    let h = harness().await;
    let mut tx = h.begin().await.unwrap();
    let g = group(&mut tx, "full", "100", false).await;
    paid_in_twice(&mut tx, &g).await;
    let run = draft(&mut tx, &g, 2025).await;
    execute(&mut tx, &run).await.unwrap();
    assert_eq!(
        translated(&mut tx, &g, &run).await,
        amounts([
            ("asset_current", "19375"),
            ("equity_capital", "-20000"),
            ("equity_cta", "625"),
        ])
    );
    assert_eq!(
        consolidated(&mut tx, &run).await,
        amounts([
            ("asset_current", "19375"),
            ("equity_capital", "-20000"),
            ("equity_cta", "625"),
        ]),
        "the investment is eliminated in full and there is no goodwill"
    );
    let shown = detail(&mut tx, &g, &run, "equity_capital").await;
    assert_eq!(
        shown,
        "rate of 2023-01-01: -150000000 = -10000\nrate of 2025-01-01: -160000000 = -10000"
    );
    let items: Vec<i64> = {
        let mut found = Vec::new();
        for section in ["asset_current", "equity_retained"] {
            found.push(
                tx.query(
                    "SELECT id::int8 FROM account_consolidation_account \
                     WHERE group_id = $1 AND section = $2 ORDER BY sequence LIMIT 1",
                    &[&g.id, &section],
                )
                .await
                .unwrap()[0]
                    .get(0),
            );
        }
        found
    };
    let line = |item: i64, amount: &str| {
        Command::create(
            RawVals::new()
                .set_cell("consolidation_account_id", Cell::Id(item))
                .set_cell("name", text("Top side"))
                .set_cell("amount", Cell::Decimal(dec(amount))),
        )
    };
    let adjustment = run
        .env()
        .records("account.consolidation.adjustment")
        .unwrap()
        .create(
            &mut tx,
            vec![
                RawVals::new()
                    .set_cell("name", text("Top side"))
                    .set_cell("run_id", Cell::Id(run.ids()[0]))
                    .set_cell("date", Cell::Date(d(2025, 12, 31)))
                    .set_commands(
                        "line_ids",
                        vec![line(items[0], "100"), line(items[1], "-100")],
                    ),
            ],
        )
        .await
        .unwrap();
    adjustment
        .call::<(), ()>(&mut tx, "action_post_adjustment", ())
        .await
        .unwrap();
    let refused = tx
        .savepoint(async |tx| run.call::<(), ()>(tx, "action_lock_run", ()).await)
        .await
        .unwrap_err();
    assert!(
        refused.to_string().contains("before locking"),
        "the result does not hold the adjustment yet: {refused}"
    );
    execute(&mut tx, &run).await.unwrap();
    // the earlier method, repeated for a comparison that takes this adjustment into both
    let shown: Value = run
        .call(&mut tx, "action_compare_historical_rates", ())
        .await
        .unwrap();
    opens_a_list(&mut tx, &run, shown).await;
    let other: i64 = tx
        .query(
            "SELECT id::int8 FROM account_consolidation_run WHERE compared_run_id = $1",
            &[&run.ids()[0]],
        )
        .await
        .unwrap()[0]
        .get(0);
    let other = run.browse([other]).unwrap();
    assert_eq!(
        consolidated(&mut tx, &other).await,
        amounts([
            ("asset_current", "19475"),
            ("equity_capital", "-20000"),
            ("equity_retained", "-100"),
            ("goodwill", "625"),
        ]),
        "with the adjustments of the run it repeats"
    );
    assert_eq!(
        consolidated(&mut tx, &run).await["equity_retained"],
        dec("-100")
    );
    let refused = tx
        .savepoint(async |tx| {
            adjustment
                .browse([])?
                .create(
                    tx,
                    vec![
                        RawVals::new()
                            .set_cell("name", text("Of its own"))
                            .set_cell("run_id", Cell::Id(other.ids()[0]))
                            .set_cell("date", Cell::Date(d(2025, 12, 31))),
                    ],
                )
                .await?;
            tx.flush().await
        })
        .await
        .unwrap_err();
    assert!(refused.to_string().contains("repeats"), "{refused}");
    let refused = tx
        .savepoint(async |tx| other.call::<(), ()>(tx, "action_lock_run", ()).await)
        .await
        .unwrap_err();
    assert!(refused.to_string().contains("comparison"), "{refused}");
    // executed by itself it takes its run along, so both hold a new entry
    entry(&mut tx, &g, (g.parent, "1000", "3000"), d(2025, 6, 1), "50").await;
    execute(&mut tx, &other).await.unwrap();
    for run in [&run, &other] {
        assert_eq!(
            consolidated(&mut tx, run).await["equity_capital"],
            dec("-20050")
        );
    }
    // comparing again repeats the same run
    let _: Value = run
        .call(&mut tx, "action_compare_historical_rates", ())
        .await
        .unwrap();
    let runs: i64 = tx
        .query(
            "SELECT count(*)::int8 FROM account_consolidation_run WHERE compared_run_id IS NOT NULL",
            &[],
        )
        .await
        .unwrap()[0]
        .get(0);
    assert_eq!(runs, 1);
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}

#[tokio::test]
async fn opening_retained_earnings_equal_the_result_that_was_reported() {
    let h = harness().await;
    let mut tx = h
        .orm()
        .begin_opts(
            BeginOptions::new(SUPERUSER_ID)
                .operation_identity(OperationIdentity::generate().unwrap()),
        )
        .await
        .unwrap();
    let g = group(&mut tx, "full", "100", true).await;
    for (kind, date, value) in [
        ("closing", d(2025, 12, 31), "16000"),
        ("monthly_average", d(2025, 12, 1), "15000"),
        ("historical", d(2025, 1, 1), "15500"),
        ("closing", d(2026, 12, 31), "17000"),
        ("monthly_average", d(2026, 12, 1), "16800"),
        ("historical", d(2026, 6, 1), "16700"),
    ] {
        rate(&mut tx, &g, kind, date, value).await;
    }
    let sale = (g.sub, "1000", "4000");
    entry(&mut tx, &g, sale, d(2025, 5, 1), "150000000").await;
    let first = draft(&mut tx, &g, 2025).await;
    execute(&mut tx, &first).await.unwrap();
    assert_eq!(
        translated(&mut tx, &g, &first).await,
        amounts([
            ("asset_current", "9375"),
            ("income", "-10000"),
            ("equity_cta", "625"),
        ])
    );
    first
        .call::<(), ()>(&mut tx, "action_lock_run", ())
        .await
        .unwrap();
    entry(&mut tx, &g, sale, d(2026, 5, 1), "168000000").await;
    let second = draft(&mut tx, &g, 2026).await;
    execute(&mut tx, &second).await.unwrap();
    let now = translated(&mut tx, &g, &second).await;
    assert_eq!(now["equity_retained"], dec("-10000"));
    assert_eq!(now["income"], dec("-10000"));
    assert_eq!(
        translated(&mut tx, &g, &first).await["income"],
        dec("-10000"),
        "a locked run stays as it is"
    );
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}

#[tokio::test]
async fn a_missing_rate_is_refused_or_reported_and_a_later_one_never_used() {
    let h = harness().await;
    let mut tx = h.begin().await.unwrap();
    let g = group(&mut tx, "full", "100", false).await;
    for (kind, date, value) in [
        ("closing", d(2025, 12, 31), "16000"),
        ("monthly_average", d(2025, 12, 1), "16000"),
        ("historical", d(2025, 6, 1), "16000"),
        ("spot", d(2025, 1, 9), "15000"),
    ] {
        rate(&mut tx, &g, kind, date, value).await;
    }
    entry(
        &mut tx,
        &g,
        (g.sub, "1000", "3000"),
        d(2025, 1, 10),
        "150000000",
    )
    .await;
    let run = draft(&mut tx, &g, 2025).await;
    let refused = execute(&mut tx, &run).await.unwrap_err().to_string();
    assert!(
        refused.contains("IDR") && refused.contains("2025-01-10"),
        "{refused}"
    );
    let owner = everywhere(&tx, g.parent, g.sub)
        .records("account.consolidation.group")
        .unwrap()
        .browse([g.id])
        .unwrap();
    owner
        .write(
            &mut tx,
            RawVals::new().set_cell("fallback_to_spot", Cell::Bool(true)),
        )
        .await
        .unwrap();
    execute(&mut tx, &run).await.unwrap();
    assert_eq!(
        translated(&mut tx, &g, &run).await["equity_capital"],
        dec("-10000")
    );
    let Cell::Str(warning) = run.cell(&mut tx, "rate_warnings").await.unwrap() else {
        panic!("the spot rate is not reported");
    };
    assert!(warning.contains("2025-01-09"), "{warning}");
    // before the first spot rate there is nothing to fall back to
    entry(
        &mut tx,
        &g,
        (g.sub, "1000", "3000"),
        d(2025, 1, 5),
        "1500000",
    )
    .await;
    let refused = execute(&mut tx, &run).await.unwrap_err().to_string();
    assert!(refused.contains("2025-01-05"), "{refused}");
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}

/// An earlier year has its own average rate or a fixed amount; no other rate stands in.
#[tokio::test]
async fn an_earlier_year_needs_its_average_or_a_fixed_amount() {
    let h = harness().await;
    let mut tx = h.begin().await.unwrap();
    let g = group(&mut tx, "full", "100", true).await;
    for (kind, date, value) in [
        ("closing", d(2025, 12, 31), "16000"),
        ("monthly_average", d(2022, 12, 1), "14000"),
        ("monthly_average", d(2024, 12, 1), "15000"),
        ("monthly_average", d(2025, 12, 1), "16000"),
        ("historical", d(2024, 1, 1), "15000"),
        ("spot", d(2020, 1, 1), "14000"),
    ] {
        rate(&mut tx, &g, kind, date, value).await;
    }
    entry(
        &mut tx,
        &g,
        (g.sub, "1000", "3000"),
        d(2022, 3, 1),
        "140000000",
    )
    .await;
    entry(
        &mut tx,
        &g,
        (g.sub, "1000", "3000"),
        d(2024, 3, 1),
        "15000000",
    )
    .await;
    for (year, amount) in [(2023, "29000000"), (2024, "30000000")] {
        entry(&mut tx, &g, (g.sub, "1000", "4000"), d(year, 5, 1), amount).await;
    }
    let run = draft(&mut tx, &g, 2025).await;
    let refused = execute(&mut tx, &run).await.unwrap_err().to_string();
    assert!(
        refused.contains("2023-01-01") && refused.contains("2023-12-31"),
        "the average of 2022 is not the one of 2023: {refused}"
    );
    let fixed = |account: Option<i64>, date: Date, amount: &str| {
        RawVals::new()
            .set_cell("group_id", Cell::Id(g.id))
            .set_cell("company_id", Cell::Id(g.sub))
            .set_cell("account_id", account.map_or(Cell::Null, Cell::Id))
            .set_cell("date", Cell::Date(date))
            .set_cell("amount", Cell::Decimal(dec(amount)))
    };
    let env = everywhere(&tx, g.parent, g.sub);
    let model = env.records("account.consolidation.fixed.amount").unwrap();
    let capital = g.accounts[&(g.sub, "3000")];
    let amounts_set = model
        .create(
            &mut tx,
            vec![
                fixed(None, d(2023, 12, 31), "-1950"),
                fixed(Some(capital), d(2023, 12, 31), "-9900"),
            ],
        )
        .await
        .unwrap();
    execute(&mut tx, &run).await.unwrap();
    let now = translated(&mut tx, &g, &run).await;
    assert_eq!(
        now["equity_retained"],
        dec("-3950"),
        "1,950 fixed and 30,000,000 at 15,000"
    );
    assert_eq!(
        now["equity_capital"],
        dec("-10900"),
        "9,900 fixed and 15,000,000 at 15,000"
    );
    // a cut-off inside the period would count results of this year as earlier ones
    let late = amounts_set.browse([amounts_set.ids()[0]]).unwrap();
    late.write(
        &mut tx,
        RawVals::new().set_cell("date", Cell::Date(d(2025, 3, 31))),
    )
    .await
    .unwrap();
    let refused = execute(&mut tx, &run).await.unwrap_err().to_string();
    assert!(refused.contains("2024-12-31"), "{refused}");
    late.unlink(&mut tx).await.unwrap();
    // an amount that nothing uses is a mistake, not a detail
    let cash = g.accounts[&(g.sub, "1000")];
    model
        .create(&mut tx, vec![fixed(Some(cash), d(2023, 12, 31), "1")])
        .await
        .unwrap();
    rate(&mut tx, &g, "monthly_average", d(2023, 12, 1), "14500").await;
    let refused = execute(&mut tx, &run).await.unwrap_err().to_string();
    assert!(refused.contains("applies to nothing"), "{refused}");
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}

#[tokio::test]
async fn ownership_takes_its_share_of_every_part() {
    for (method, capital, minority) in [("full", "-20000", true), ("proportional", "-16000", false)]
    {
        let h = harness().await;
        let mut tx = h.begin().await.unwrap();
        let g = group(&mut tx, method, "80", false).await;
        paid_in_twice(&mut tx, &g).await;
        let run = draft(&mut tx, &g, 2025).await;
        execute(&mut tx, &run).await.unwrap();
        assert_eq!(
            translated(&mut tx, &g, &run).await["equity_capital"],
            dec(capital),
            "{method}"
        );
        let whole = consolidated(&mut tx, &run).await;
        // a fifth of the 19,375 the subsidiary holds
        let expected = minority.then(|| dec("-3875"));
        assert_eq!(whole.get("equity_nci").copied(), expected, "{whole:?}");
        let Cell::Decimal(total) = run.cell(&mut tx, "total_nci_equity").await.unwrap() else {
            panic!("the run has no minority interest");
        };
        assert_eq!(total.normalize(), -expected.unwrap_or_default());
        assert_eq!(
            run.cell(&mut tx, "balance_check_diff").await.unwrap(),
            Cell::Decimal(Decimal::ZERO)
        );
        tx.rollback().await.unwrap();
        h.cleanup().await.unwrap();
    }
}

#[tokio::test]
async fn more_entry_dates_need_no_more_queries() {
    let h = harness().await;
    let mut tx = h.begin().await.unwrap();
    let g = group(&mut tx, "full", "100", false).await;
    paid_in_twice(&mut tx, &g).await;
    let run = draft(&mut tx, &g, 2025).await;
    execute(&mut tx, &run).await.unwrap();
    let mut used = Vec::new();
    for _ in 0..2 {
        let before = tx.query_count();
        execute(&mut tx, &run).await.unwrap();
        used.push(tx.query_count() - before);
        for day in 1..=20 {
            entry(
                &mut tx,
                &g,
                (g.sub, "1000", "3000"),
                d(2025, 3, day),
                "16000",
            )
            .await;
        }
    }
    assert_eq!(used[0], used[1]);
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}

/// One rate stays one rounding, however many days it was entered for, and every account rounds on
/// its own as it did in its year.
#[tokio::test]
async fn rounding_follows_the_rate_and_the_account() {
    let h = harness().await;
    let mut tx = h.begin().await.unwrap();
    let g = group(&mut tx, "full", "100", false).await;
    for (kind, date) in [
        ("historical", d(2025, 1, 1)),
        ("historical", d(2025, 2, 1)),
        ("closing", d(2025, 12, 31)),
        ("monthly_average", d(2025, 12, 1)),
        ("monthly_average", d(2026, 12, 1)),
    ] {
        rate(&mut tx, &g, kind, date, "15000").await;
    }
    for month in [1, 2] {
        entry(
            &mut tx,
            &g,
            (g.sub, "1000", "3000"),
            d(2025, month, 10),
            "80",
        )
        .await;
    }
    let mut other = g.accounts.clone();
    let second = create(
        &mut tx,
        Some(g.sub),
        "account.account",
        RawVals::new()
            .set_cell("name", text("4100"))
            .set_cell("code", text("4100"))
            .set_cell("account_type", text("income")),
    )
    .await;
    other.insert((g.sub, "4100"), second);
    let g = Group {
        accounts: other,
        ..g
    };
    for code in ["4000", "4100"] {
        entry(&mut tx, &g, (g.sub, "1000", code), d(2025, 5, 10), "80").await;
    }
    let first = draft(&mut tx, &g, 2025).await;
    execute(&mut tx, &first).await.unwrap();
    let then = translated(&mut tx, &g, &first).await;
    assert_eq!(then["equity_capital"], dec("-0.01"), "160 at one rate");
    let next = draft(&mut tx, &g, 2026).await;
    execute(&mut tx, &next).await.unwrap();
    let now = translated(&mut tx, &g, &next).await;
    assert_eq!(now["equity_retained"], then["income"]);
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}

/// A current rate of one currency does not hide the old rate of the other.
#[tokio::test]
async fn both_currencies_of_an_earlier_year_need_a_rate_of_that_year() {
    let h = harness().await;
    let mut tx = h.begin().await.unwrap();
    let g = group(&mut tx, "full", "100", false).await;
    // the rates of the parent are kept against a third currency
    let third = create(
        &mut tx,
        None,
        "res.currency",
        RawVals::new()
            .set_cell("name", text("XTS"))
            .set_cell("symbol", text("XTS"))
            .set_cell("rounding", Cell::Decimal(dec("0.01")))
            .set_cell("active", Cell::Bool(true)),
    )
    .await;
    let usd: i64 = tx
        .query("SELECT id::int8 FROM res_currency WHERE name = 'USD'", &[])
        .await
        .unwrap()[0]
        .get(0);
    tx.execute(
        "UPDATE res_company SET currency_id = $2 WHERE id = $1",
        &[&g.parent, &third],
    )
    .await
    .unwrap();
    tx.invalidate_model("res.company", None).await.unwrap();
    for (kind, date, idr, dollar) in [
        ("closing", d(2026, 12, 31), "16000", "1.2"),
        ("monthly_average", d(2026, 12, 1), "16000", "1.2"),
        ("monthly_average", d(2024, 12, 31), "15000", ""),
        ("monthly_average", d(2025, 12, 31), "", "1.2"),
    ] {
        for (currency, value) in [(g.idr, idr), (usd, dollar)] {
            if !value.is_empty() {
                tx.execute(
                    "INSERT INTO res_currency_rate (name, currency_id, company_id, rate, \
                     rate_type_id) SELECT $1, $2, $3, $4, id FROM res_currency_rate_type \
                     WHERE code = $5",
                    &[&date, &currency, &g.parent, &dec(value), &kind],
                )
                .await
                .unwrap();
            }
        }
    }
    entry(
        &mut tx,
        &g,
        (g.sub, "1000", "4000"),
        d(2025, 5, 1),
        "150000000",
    )
    .await;
    let run = draft(&mut tx, &g, 2026).await;
    let refused = execute(&mut tx, &run).await.unwrap_err().to_string();
    assert!(
        refused.contains("IDR") && refused.contains("2025-01-01"),
        "{refused}"
    );
    rate(&mut tx, &g, "monthly_average", d(2025, 11, 1), "15000").await;
    execute(&mut tx, &run).await.unwrap();
    assert_eq!(
        translated(&mut tx, &g, &run).await["equity_retained"],
        dec("-12000")
    );
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}

/// Runs from before the upgrade say how they were translated and are executed again before a lock.
#[tokio::test]
async fn the_upgrade_marks_the_runs_of_the_earlier_method() {
    let h = harness().await;
    let mut tx = h.begin().await.unwrap();
    let g = group(&mut tx, "full", "100", false).await;
    paid_in_twice(&mut tx, &g).await;
    let run = draft(&mut tx, &g, 2025).await;
    execute(&mut tx, &run).await.unwrap();
    // as an earlier release executed it
    tx.execute(
        "UPDATE account_consolidation_line SET rate_detail = NULL WHERE run_id = $1",
        &[&run.ids()[0]],
    )
    .await
    .unwrap();
    tx.execute(
        include_str!("../migrations/1.50/post-mark_period_end_consolidations.sql"),
        &[],
    )
    .await
    .unwrap();
    tx.invalidate_model("account.consolidation.run", None)
        .await
        .unwrap();
    let refused = tx
        .savepoint(async |tx| run.call::<(), ()>(tx, "action_lock_run", ()).await)
        .await
        .unwrap_err();
    assert!(refused.to_string().contains("Execute it"), "{refused}");
    execute(&mut tx, &run).await.unwrap();
    run.call::<(), ()>(&mut tx, "action_lock_run", ())
        .await
        .unwrap();
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}
