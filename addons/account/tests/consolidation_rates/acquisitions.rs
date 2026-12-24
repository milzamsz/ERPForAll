// SPDX-License-Identifier: MIT OR Apache-2.0
//! A subsidiary the group bought: its equity from before the acquisition date is a part of the
//! price, and goodwill is the rest of it.

use super::*;

const DAY: (i32, u32, u32) = (2024, 1, 1);

fn day() -> Date {
    d(DAY.0, DAY.1, DAY.2)
}

async fn begin(h: &Harness) -> Transaction {
    h.orm()
        .begin_opts(
            BeginOptions::new(SUPERUSER_ID)
                .operation_identity(OperationIdentity::generate().unwrap()),
        )
        .await
        .unwrap()
}

async fn set_unit(tx: &mut Transaction, g: &Group, vals: RawVals) -> Result<()> {
    let unit: i64 = tx
        .query(
            "SELECT id::int8 FROM account_consolidation_unit \
             WHERE group_id = $1 AND company_id = $2",
            &[&g.id, &g.sub],
        )
        .await
        .unwrap()[0]
        .get(0);
    let unit = everywhere(tx, g.parent, g.sub)
        .records("account.consolidation.unit")
        .unwrap()
        .browse([unit])
        .unwrap();
    tx.savepoint(async |tx| {
        unit.write(tx, vals).await?;
        tx.flush().await
    })
    .await
}

async fn buy(tx: &mut Transaction, g: &Group, date: Date) {
    set_unit(
        tx,
        g,
        RawVals::new().set_cell("acquisition_date", Cell::Date(date)),
    )
    .await
    .unwrap();
}

/// What the user enters as the equity of the subsidiary up to `date`.
async fn fixed(tx: &mut Transaction, g: &Group, code: &'static str, date: Date, amount: &str) {
    everywhere(tx, g.parent, g.sub)
        .records("account.consolidation.fixed.amount")
        .unwrap()
        .create(
            tx,
            vec![
                RawVals::new()
                    .set_cell("group_id", Cell::Id(g.id))
                    .set_cell("company_id", Cell::Id(g.sub))
                    .set_cell("account_id", Cell::Id(g.accounts[&(g.sub, code)]))
                    .set_cell("date", Cell::Date(date))
                    .set_cell("amount", Cell::Decimal(dec(amount))),
            ],
        )
        .await
        .unwrap();
}

/// The example of the RFC in dollars: capital 500 and retained earnings 400 before the parent
/// pays `price`, and 100 earned after it and closed to retained earnings.
async fn example(tx: &mut Transaction, g: &Group, price: &str) {
    entry(tx, g, (g.sub, "1000", "3000"), d(2023, 1, 10), "500").await;
    entry(tx, g, (g.sub, "1000", "3200"), d(2023, 12, 31), "400").await;
    entry(tx, g, (g.parent, "1000", "3000"), d(2023, 1, 2), "2000").await;
    entry(tx, g, (g.parent, "1500", "1000"), day(), price).await;
    entry(tx, g, (g.sub, "1000", "3200"), d(2024, 6, 30), "100").await;
}

async fn executed(
    tx: &mut Transaction,
    g: &Group,
    year: i32,
) -> (Records, BTreeMap<String, Decimal>) {
    let run = draft(tx, g, year).await;
    execute(tx, &run).await.unwrap();
    assert_eq!(
        run.cell(tx, "balance_check_diff").await.unwrap(),
        Cell::Decimal(Decimal::ZERO)
    );
    let whole = consolidated(tx, &run).await;
    assert_eq!(whole.values().sum::<Decimal>(), Decimal::ZERO, "{whole:?}");
    (run, whole)
}

async fn warnings(tx: &mut Transaction, run: &Records) -> String {
    match run.cell(tx, "rate_warnings").await.unwrap() {
        Cell::Str(warnings) => warnings.to_string(),
        _ => String::new(),
    }
}

/// The goodwill of the run in the currency of the subsidiary, at the acquisition and now.
async fn goodwill(tx: &mut Transaction, run: &Records) -> [Decimal; 3] {
    let rows = tx
        .query(
            "SELECT goodwill_basis, goodwill_acquired, goodwill \
             FROM account_consolidation_acquisition WHERE run_id = $1",
            &[&run.ids()[0]],
        )
        .await
        .unwrap();
    assert_eq!(rows.len(), 1);
    [0, 1, 2].map(|index| rows[0].get::<_, Decimal>(index).normalize())
}

#[tokio::test]
async fn equity_from_before_the_acquisition_is_a_part_of_the_price() {
    for (share, without, with) in [
        (
            "80",
            amounts([
                ("asset_current", "2000"),
                ("goodwill", "600"),
                ("equity_capital", "-2000"),
                ("equity_retained", "-400"),
                ("equity_nci", "-200"),
            ]),
            amounts([
                ("asset_current", "2000"),
                ("goodwill", "280"),
                ("equity_capital", "-2000"),
                ("equity_retained", "-80"),
                ("equity_nci", "-200"),
            ]),
        ),
        (
            "100",
            amounts([
                ("asset_current", "2000"),
                ("goodwill", "500"),
                ("equity_capital", "-2000"),
                ("equity_retained", "-500"),
            ]),
            amounts([
                ("asset_current", "2000"),
                ("goodwill", "100"),
                ("equity_capital", "-2000"),
                ("equity_retained", "-100"),
            ]),
        ),
    ] {
        let h = harness().await;
        let mut tx = begin(&h).await;
        let g = group_with(&mut tx, "full", share, false, false).await;
        example(&mut tx, &g, "1000").await;
        let (founded, whole) = executed(&mut tx, &g, 2024).await;
        assert_eq!(whole, without, "a company without a date counts as founded");
        founded
            .call::<(), ()>(&mut tx, "action_lock_run", ())
            .await
            .unwrap();

        buy(&mut tx, &g, day()).await;
        let (run, whole) = executed(&mut tx, &g, 2024).await;
        assert_eq!(whole, with);
        assert_eq!(goodwill(&mut tx, &run).await, [with["goodwill"]; 3]);
        assert_eq!(warnings(&mut tx, &run).await, "");
        assert_eq!(
            consolidated(&mut tx, &founded).await,
            without,
            "a locked run stays as it is"
        );

        // the comparison shows the figures without the date and cannot be locked
        let shown: Value = run
            .call(&mut tx, "action_compare_acquisitions", ())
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
        assert_eq!(consolidated(&mut tx, &other).await, without);
        assert_eq!(consolidated(&mut tx, &run).await, with);
        let refused = tx
            .savepoint(async |tx| other.call::<(), ()>(tx, "action_lock_run", ()).await)
            .await
            .unwrap_err();
        assert!(refused.to_string().contains("comparison"), "{refused}");
        tx.rollback().await.unwrap();
        h.cleanup().await.unwrap();
    }
}

/// The result of the year up to the acquisition is equity at the acquisition, and a sale between
/// the two before that day was a sale to a third party.
#[tokio::test]
async fn a_purchase_within_the_year_takes_only_the_later_result() {
    let h = harness().await;
    let mut tx = begin(&h).await;
    let g = group_with(&mut tx, "full", "80", false, false).await;
    let bought = d(2024, 7, 1);
    entry(&mut tx, &g, (g.sub, "1000", "3000"), d(2023, 1, 10), "500").await;
    entry(&mut tx, &g, (g.sub, "1000", "4000"), d(2024, 3, 1), "130").await;
    entry(&mut tx, &g, (g.sub, "1000", "4000"), d(2024, 9, 1), "57").await;
    entry(
        &mut tx,
        &g,
        (g.parent, "1000", "3000"),
        d(2023, 1, 2),
        "2000",
    )
    .await;
    entry(&mut tx, &g, (g.parent, "1500", "1000"), bought, "1000").await;
    for (date, amount) in [(d(2024, 2, 1), "30"), (d(2024, 10, 1), "7")] {
        let (parent, sub) = (g.parent, g.sub);
        entry_with(
            &mut tx,
            &g,
            (parent, "1000", "4000"),
            date,
            amount,
            Some(sub),
        )
        .await;
        entry_with(
            &mut tx,
            &g,
            (sub, "5000", "1000"),
            date,
            amount,
            Some(parent),
        )
        .await;
    }
    buy(&mut tx, &g, bought).await;
    let (run, whole) = executed(&mut tx, &g, 2024).await;
    // equity of 600 at the acquisition: capital 500, and 130 - 30 earned in the year
    assert_eq!(
        whole,
        amounts([
            ("asset_current", "1687"),
            ("goodwill", "520"),
            ("equity_capital", "-2000"),
            ("equity_nci", "-130"),
            // 57 of the subsidiary and 30 of the parent; the sale of 7 is within the group
            ("income", "-87"),
            ("nci_profit", "10"),
        ])
    );
    run.call::<(), ()>(&mut tx, "action_lock_run", ())
        .await
        .unwrap();
    let (_, whole) = executed(&mut tx, &g, 2025).await;
    assert_eq!(
        whole,
        amounts([
            ("asset_current", "1687"),
            ("goodwill", "520"),
            ("equity_capital", "-2000"),
            // 80% of the 50 after the acquisition, and 37 of the parent
            ("equity_retained", "-77"),
            ("equity_nci", "-130"),
        ])
    );
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}

#[tokio::test]
async fn a_run_before_the_acquisition_leaves_the_company_out() {
    let h = harness().await;
    let mut tx = begin(&h).await;
    let g = group_with(&mut tx, "full", "80", false, false).await;
    example(&mut tx, &g, "1000").await;
    buy(&mut tx, &g, day()).await;
    // it would be refused in a period that has the company
    fixed(&mut tx, &g, "3000", d(2024, 5, 1), "-1").await;
    let (run, whole) = executed(&mut tx, &g, 2023).await;
    assert_eq!(
        whole,
        amounts([("asset_current", "2000"), ("equity_capital", "-2000")])
    );
    assert!(translated(&mut tx, &g, &run).await.is_empty());
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}

/// A payment for a company that is not in the group yet is not the investment in another one.
#[tokio::test]
async fn a_payment_before_the_acquisition_stays_an_asset() {
    let h = harness().await;
    let mut tx = begin(&h).await;
    let mut g = group_with(&mut tx, "full", "80", false, false).await;
    let currency: i64 = tx
        .query(
            "SELECT currency_id::int8 FROM res_company WHERE id = $1",
            &[&g.parent],
        )
        .await
        .unwrap()[0]
        .get(0);
    let founded = create(
        &mut tx,
        None,
        "res.company",
        RawVals::new()
            .set_cell("name", text("Founded"))
            .set_cell("currency_id", Cell::Id(currency)),
    )
    .await;
    chart(&mut tx, founded, &mut g.accounts, &mut g.journals).await;
    tx.execute(
        "INSERT INTO account_consolidation_unit \
             (group_id, company_id, is_parent, consolidation_method, ownership_pct) \
         VALUES ($1, $2, false, 'full', 100)",
        &[&g.id, &founded],
    )
    .await
    .unwrap();
    let (parent, sub) = (g.parent, g.sub);
    entry(&mut tx, &g, (parent, "1000", "3000"), d(2023, 1, 2), "2000").await;
    entry(&mut tx, &g, (founded, "1000", "3000"), d(2023, 1, 3), "300").await;
    entry(&mut tx, &g, (parent, "1500", "1000"), d(2023, 1, 3), "300").await;
    let deposit = d(2023, 12, 1);
    entry_with(
        &mut tx,
        &g,
        (parent, "1500", "1000"),
        deposit,
        "250",
        Some(sub),
    )
    .await;
    buy(&mut tx, &g, day()).await;
    let run = everywhere(&tx, parent, sub);
    let mut context = run.context().clone();
    context.set(
        "allowed_company_ids",
        Value::list([parent, sub, founded].map(Value::Int)),
    );
    let run = draft(&mut tx, &g, 2023)
        .await
        .with_env(run.with_context_replaced(context));
    execute(&mut tx, &run).await.unwrap();
    assert_eq!(
        consolidated(&mut tx, &run).await,
        amounts([
            ("asset_current", "1750"),
            ("asset_non_current", "250"),
            ("equity_capital", "-2000"),
        ])
    );
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}

/// The first locked run fixes the goodwill. What the investment changes by later is no goodwill.
#[tokio::test]
async fn a_locked_run_fixes_the_goodwill() {
    let h = harness().await;
    let mut tx = begin(&h).await;
    let g = group_with(&mut tx, "full", "80", false, false).await;
    example(&mut tx, &g, "1000").await;
    buy(&mut tx, &g, day()).await;
    // both owners pay in more capital by their share, and the parent 50 for something else
    entry(&mut tx, &g, (g.sub, "1000", "3000"), d(2025, 2, 1), "200").await;
    entry(
        &mut tx,
        &g,
        (g.parent, "1500", "1000"),
        d(2025, 2, 1),
        "160",
    )
    .await;
    entry(&mut tx, &g, (g.parent, "1500", "1000"), d(2025, 3, 1), "50").await;
    let (first, whole) = executed(&mut tx, &g, 2024).await;
    assert_eq!(whole["goodwill"], dec("280"));
    let (second, whole) = executed(&mut tx, &g, 2025).await;
    assert_eq!(whole["goodwill"], dec("330"), "no run fixed it yet");
    first
        .call::<(), ()>(&mut tx, "action_lock_run", ())
        .await
        .unwrap();
    let refused = tx
        .savepoint(async |tx| second.call::<(), ()>(tx, "action_lock_run", ()).await)
        .await
        .unwrap_err();
    assert!(refused.to_string().contains("goodwill"), "{refused}");
    execute(&mut tx, &second).await.unwrap();
    let whole = consolidated(&mut tx, &second).await;
    assert_eq!(whole["goodwill"], dec("280"));
    assert_eq!(whole["equity_retained"], dec("-30"), "{whole:?}");
    let warned = warnings(&mut tx, &second).await;
    assert!(warned.contains("50"), "{warned}");
    second
        .call::<(), ()>(&mut tx, "action_lock_run", ())
        .await
        .unwrap();
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}

/// Equity of a foreign company takes the one rate of the acquisition date, also for entries of
/// earlier days, and goodwill the closing rate of each period.
#[tokio::test]
async fn foreign_goodwill_follows_the_closing_rate() {
    let h = harness().await;
    let mut tx = begin(&h).await;
    let g = group(&mut tx, "full", "80", false).await;
    for (kind, date, value) in [
        ("historical", d(2022, 1, 1), "10000"),
        ("historical", day(), "15000"),
        ("closing", d(2024, 12, 31), "16000"),
        ("monthly_average", d(2024, 12, 1), "16000"),
        ("closing", d(2025, 12, 31), "20000"),
        ("monthly_average", d(2025, 12, 1), "18000"),
    ] {
        rate(&mut tx, &g, kind, date, value).await;
    }
    entry(
        &mut tx,
        &g,
        (g.parent, "1000", "3000"),
        d(2023, 1, 2),
        "30000",
    )
    .await;
    entry(&mut tx, &g, (g.parent, "1500", "1000"), day(), "20000").await;
    entry(
        &mut tx,
        &g,
        (g.sub, "1000", "3000"),
        d(2023, 1, 10),
        "150000000",
    )
    .await;
    entry(
        &mut tx,
        &g,
        (g.sub, "1000", "4000"),
        d(2023, 5, 1),
        "75000000",
    )
    .await;
    entry(
        &mut tx,
        &g,
        (g.sub, "1000", "4000"),
        d(2024, 5, 1),
        "48000000",
    )
    .await;
    buy(&mut tx, &g, day()).await;
    let (run, whole) = executed(&mut tx, &g, 2024).await;
    assert_eq!(
        translated(&mut tx, &g, &run).await,
        amounts([
            ("asset_current", "17062.5"),
            ("equity_capital", "-10000"),
            ("equity_retained", "-5000"),
            ("equity_cta", "937.5"),
            ("income", "-3000"),
        ])
    );
    // the price of 20,000 less 80% of 15,000 is 8,000, or 120 million rupiah at 15,000
    assert_eq!(
        goodwill(&mut tx, &run).await,
        ["120000000", "8000", "7500"]
            .map(dec)
            .map(|v| v.normalize())
    );
    assert_eq!(
        whole,
        amounts([
            ("asset_current", "27062.5"),
            ("goodwill", "7500"),
            ("equity_capital", "-30000"),
            // 80% of 937.5, and 500 of the goodwill
            ("equity_cta", "1250"),
            ("income", "-3000"),
            ("nci_profit", "600"),
            ("equity_nci", "-3412.5"),
        ])
    );
    let shown = detail(&mut tx, &g, &run, "equity_capital").await;
    assert_eq!(shown, "acquired up to 2023-12-31: -150000000 = -10000");
    run.call::<(), ()>(&mut tx, "action_lock_run", ())
        .await
        .unwrap();
    let (later, whole) = executed(&mut tx, &g, 2025).await;
    assert_eq!(
        goodwill(&mut tx, &later).await,
        ["120000000", "8000", "6000"]
            .map(dec)
            .map(|v| v.normalize())
    );
    assert_eq!(whole["goodwill"], dec("6000"));
    // 80% of the result after the acquisition
    assert_eq!(whole["equity_retained"], dec("-2400"));
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}

/// Books that start with an opening balance after the acquisition: the user enters the equity.
#[tokio::test]
async fn entered_equity_replaces_books_that_start_later() {
    for foreign in [false, true] {
        let h = harness().await;
        let mut tx = begin(&h).await;
        let g = group_with(&mut tx, "full", "80", false, foreign).await;
        for (kind, date, value) in [
            ("historical", day(), "10000"),
            ("historical", d(2025, 1, 1), "20000"),
            ("closing", d(2025, 12, 31), "20000"),
            ("monthly_average", d(2025, 12, 1), "20000"),
        ] {
            rate(&mut tx, &g, kind, date, value).await;
        }
        let (capital, retained) = if foreign {
            ("5000000", "6000000")
        } else {
            ("500", "600")
        };
        entry(&mut tx, &g, (g.sub, "1000", "3000"), d(2025, 1, 1), capital).await;
        entry(
            &mut tx,
            &g,
            (g.sub, "1000", "3200"),
            d(2025, 1, 1),
            retained,
        )
        .await;
        entry(
            &mut tx,
            &g,
            (g.parent, "1000", "3000"),
            d(2023, 1, 2),
            "2000",
        )
        .await;
        entry(&mut tx, &g, (g.parent, "1500", "1000"), day(), "1000").await;
        buy(&mut tx, &g, day()).await;
        fixed(&mut tx, &g, "3000", d(2023, 12, 31), "-500").await;
        fixed(&mut tx, &g, "3200", d(2023, 12, 31), "-400").await;
        let (run, whole) = executed(&mut tx, &g, 2025).await;
        assert_eq!(goodwill(&mut tx, &run).await[1], dec("280"));
        assert_eq!(whole["equity_capital"], dec("-2000"));
        // 80% of the rest of the opening balance: 200, or 2 million rupiah at 20,000
        let later = if foreign { "-80" } else { "-160" };
        assert_eq!(whole["equity_retained"], dec(later), "{whole:?}");

        // another day is no equity at the acquisition
        fixed(&mut tx, &g, "1500", d(2024, 1, 31), "-1").await;
        let refused = execute(&mut tx, &run).await.unwrap_err().to_string();
        assert!(
            refused.contains("2023-12-31") && refused.contains("2024-01-31"),
            "{refused}"
        );
        tx.rollback().await.unwrap();
        h.cleanup().await.unwrap();
    }
}

#[tokio::test]
async fn a_price_below_the_net_assets_is_a_reserve_with_a_warning() {
    let h = harness().await;
    let mut tx = begin(&h).await;
    let g = group_with(&mut tx, "full", "80", false, false).await;
    example(&mut tx, &g, "600").await;
    buy(&mut tx, &g, day()).await;
    let (run, whole) = executed(&mut tx, &g, 2024).await;
    assert_eq!(
        whole,
        amounts([
            ("asset_current", "2400"),
            ("equity_capital", "-2000"),
            // 80 earned after the acquisition and the reserve of 120
            ("equity_retained", "-200"),
            ("equity_nci", "-200"),
        ])
    );
    let warned = warnings(&mut tx, &run).await;
    assert!(warned.contains("120 below"), "{warned}");
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}

#[tokio::test]
async fn an_undecided_or_incomplete_acquisition_is_refused() {
    let h = harness().await;
    let mut tx = begin(&h).await;
    let g = group_with(&mut tx, "full", "80", false, false).await;
    entry(&mut tx, &g, (g.sub, "1000", "3000"), d(2023, 1, 10), "500").await;
    entry(
        &mut tx,
        &g,
        (g.parent, "1000", "3000"),
        d(2023, 1, 2),
        "2000",
    )
    .await;
    buy(&mut tx, &g, day()).await;
    let run = draft(&mut tx, &g, 2024).await;
    let refused = execute(&mut tx, &run).await.unwrap_err().to_string();
    assert!(refused.contains("no investment"), "{refused}");
    entry(&mut tx, &g, (g.parent, "1500", "1000"), day(), "1000").await;
    execute(&mut tx, &run).await.unwrap();

    let kind = |kind: &str| RawVals::new().set_cell("acquisition_kind", text(kind));
    set_unit(&mut tx, &g, kind("common_control")).await.unwrap();
    let refused = execute(&mut tx, &run).await.unwrap_err().to_string();
    assert!(refused.contains("common control"), "{refused}");
    executed(&mut tx, &g, 2023).await;

    for method in ["proportional", "equity"] {
        let vals = RawVals::new().set_cell("consolidation_method", text(method));
        let refused = set_unit(&mut tx, &g, vals).await.unwrap_err().to_string();
        assert!(refused.contains("full consolidation"), "{refused}");
    }
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}

/// Retained earnings turned into share capital are no price paid and leave the goodwill alone.
#[tokio::test]
async fn capitalised_reserves_do_not_change_the_goodwill() {
    let h = harness().await;
    let mut tx = begin(&h).await;
    let g = group_with(&mut tx, "full", "80", false, false).await;
    example(&mut tx, &g, "1000").await;
    entry(&mut tx, &g, (g.sub, "3200", "3000"), d(2024, 8, 1), "150").await;
    buy(&mut tx, &g, day()).await;
    let (run, whole) = executed(&mut tx, &g, 2024).await;
    assert_eq!(
        whole,
        amounts([
            ("asset_current", "2000"),
            ("goodwill", "280"),
            ("equity_capital", "-2000"),
            ("equity_retained", "-80"),
            ("equity_nci", "-200"),
        ])
    );

    // both owners pay in 100 by their share in the same entry that capitalises 50 more
    entry(&mut tx, &g, (g.parent, "1500", "1000"), d(2024, 9, 1), "80").await;
    let line = |code: &'static str, amount: &str| {
        Command::create(
            RawVals::new()
                .set_cell("account_id", Cell::Id(g.accounts[&(g.sub, code)]))
                .set_cell("name", text("Mixed"))
                .set_cell("balance", Cell::Decimal(dec(amount))),
        )
    };
    let mixed = tx
        .env()
        .with_company(g.sub)
        .unwrap()
        .records("account.move")
        .unwrap()
        .create(
            &mut tx,
            vec![
                RawVals::new()
                    .set_cell("move_type", text("entry"))
                    .set_cell("journal_id", Cell::Id(g.journals[&g.sub]))
                    .set_cell("date", Cell::Date(d(2024, 9, 1)))
                    .set_commands(
                        "line_ids",
                        vec![
                            line("1000", "100"),
                            line("3200", "50"),
                            line("3000", "-150"),
                        ],
                    ),
            ],
        )
        .await
        .unwrap();
    mixed
        .call::<(), ()>(&mut tx, "action_post", ())
        .await
        .unwrap();
    execute(&mut tx, &run).await.unwrap();
    assert_eq!(
        consolidated(&mut tx, &run).await,
        amounts([
            ("asset_current", "2020"),
            ("goodwill", "280"),
            ("equity_capital", "-2000"),
            ("equity_retained", "-80"),
            ("equity_nci", "-220"),
        ])
    );
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}

/// A closing entry within the year of the acquisition takes back the result of both parts.
#[tokio::test]
async fn a_closing_entry_in_the_year_of_the_acquisition_is_refused() {
    let h = harness().await;
    let mut tx = begin(&h).await;
    let g = group_with(&mut tx, "full", "80", false, false).await;
    let bought = d(2024, 7, 1);
    entry(
        &mut tx,
        &g,
        (g.parent, "1000", "3000"),
        d(2023, 1, 2),
        "2000",
    )
    .await;
    entry(&mut tx, &g, (g.parent, "1500", "1000"), bought, "1000").await;
    entry(&mut tx, &g, (g.sub, "1000", "3000"), d(2023, 1, 10), "500").await;
    entry(&mut tx, &g, (g.sub, "1000", "4000"), d(2024, 3, 1), "100").await;
    entry(&mut tx, &g, (g.sub, "1000", "4000"), d(2024, 9, 1), "60").await;
    buy(&mut tx, &g, bought).await;
    // the owner pays an expense: this closes nothing
    entry(&mut tx, &g, (g.sub, "5000", "3200"), d(2024, 10, 1), "5").await;
    let (run, whole) = executed(&mut tx, &g, 2024).await;
    assert_eq!(whole["nci_profit"], dec("11"));
    let later = everywhere(&tx, g.parent, g.sub)
        .records("account.consolidation.run")
        .unwrap()
        .create(
            &mut tx,
            vec![
                RawVals::new()
                    .set_cell("name", text("Second half"))
                    .set_cell("group_id", Cell::Id(g.id))
                    .set_cell("date_from", Cell::Date(bought))
                    .set_cell("date_to", Cell::Date(d(2024, 12, 31))),
            ],
        )
        .await
        .unwrap();
    execute(&mut tx, &later).await.unwrap();
    // against equity, or through another account and in two entries
    for steps in [
        &[("4000", "3200", "160")][..],
        &[
            ("4000", "1000", "160"),
            ("1000", "5000", "5"),
            ("1000", "3200", "155"),
        ],
    ] {
        let undone = tx
            .savepoint(async |tx| {
                for (debit, credit, amount) in steps {
                    entry(tx, &g, (g.sub, debit, credit), d(2024, 12, 31), amount).await;
                }
                for run in [&run, &later] {
                    let refused = execute(tx, run).await.unwrap_err().to_string();
                    assert!(
                        refused.contains("2024-12-31") && refused.contains("closed its result"),
                        "{refused}"
                    );
                }
                Err::<(), _>(Error::user("undo"))
            })
            .await
            .unwrap_err();
        assert!(undone.to_string().contains("undo"), "{undone}");
    }
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}

/// An accrual from before the acquisition that is reversed after it closes nothing.
#[tokio::test]
async fn a_reversed_accrual_is_no_closing() {
    let h = harness().await;
    let mut tx = begin(&h).await;
    let g = group_with(&mut tx, "full", "80", false, false).await;
    let bought = d(2024, 7, 1);
    entry(
        &mut tx,
        &g,
        (g.parent, "1000", "3000"),
        d(2023, 1, 2),
        "2000",
    )
    .await;
    entry(&mut tx, &g, (g.parent, "1500", "1000"), bought, "1000").await;
    entry(&mut tx, &g, (g.sub, "1000", "3000"), d(2023, 1, 10), "500").await;
    entry(&mut tx, &g, (g.sub, "5000", "1000"), d(2024, 6, 30), "100").await;
    entry(&mut tx, &g, (g.sub, "1000", "5000"), bought, "100").await;
    // reserves turned into share capital, and new share capital of both owners in the same month
    entry(&mut tx, &g, (g.sub, "3200", "3000"), d(2024, 7, 10), "50").await;
    entry(&mut tx, &g, (g.sub, "1000", "3000"), d(2024, 7, 15), "500").await;
    entry(
        &mut tx,
        &g,
        (g.parent, "1500", "1000"),
        d(2024, 7, 15),
        "400",
    )
    .await;
    buy(&mut tx, &g, bought).await;
    let (_, whole) = executed(&mut tx, &g, 2024).await;
    // equity of 400 at the acquisition
    assert_eq!(whole["goodwill"], dec("680"));
    assert_eq!(whole["nci_profit"], dec("20"));
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}

/// A changed date does not lock a run that was executed with another one, and an adjustment for a
/// company that is not in the group yet is refused.
#[tokio::test]
async fn a_changed_date_needs_a_new_execution() {
    let h = harness().await;
    let mut tx = begin(&h).await;
    let g = group_with(&mut tx, "full", "80", false, false).await;
    example(&mut tx, &g, "1000").await;
    let (plain, _) = executed(&mut tx, &g, 2024).await;
    buy(&mut tx, &g, day()).await;
    let (run, _) = executed(&mut tx, &g, 2024).await;
    buy(&mut tx, &g, d(2024, 2, 1)).await;
    for run in [&plain, &run] {
        let refused = tx
            .savepoint(async |tx| run.call::<(), ()>(tx, "action_lock_run", ()).await)
            .await
            .unwrap_err();
        assert!(refused.to_string().contains("Execute the"), "{refused}");
    }

    let before = draft(&mut tx, &g, 2023).await;
    let item: i64 = tx
        .query(
            "SELECT id::int8 FROM account_consolidation_account \
             WHERE group_id = $1 AND code = '3200'",
            &[&g.id],
        )
        .await
        .unwrap()[0]
        .get(0);
    let line = |amount: &str| {
        Command::create(
            RawVals::new()
                .set_cell("consolidation_account_id", Cell::Id(item))
                .set_cell("company_id", Cell::Id(g.sub))
                .set_cell("amount", Cell::Decimal(dec(amount))),
        )
    };
    let adjustment = everywhere(&tx, g.parent, g.sub)
        .records("account.consolidation.adjustment")
        .unwrap()
        .create(
            &mut tx,
            vec![
                RawVals::new()
                    .set_cell("name", text("Too early"))
                    .set_cell("run_id", Cell::Id(before.ids()[0]))
                    .set_cell("date", Cell::Date(d(2023, 12, 31)))
                    .set_commands("line_ids", vec![line("1"), line("-1")]),
            ],
        )
        .await
        .unwrap();
    adjustment
        .call::<(), ()>(&mut tx, "action_post_adjustment", ())
        .await
        .unwrap();
    let refused = execute(&mut tx, &before).await.unwrap_err().to_string();
    assert!(refused.contains("Too early"), "{refused}");
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}

/// Only equity takes the rate of the acquisition date. Another item with historical rates keeps
/// the rate of its entry, and an amount of the user stands for equity on one account only.
#[tokio::test]
async fn other_historical_items_keep_the_rate_of_their_entry() {
    let h = harness().await;
    let mut tx = begin(&h).await;
    let g = group(&mut tx, "full", "100", false).await;
    for (kind, date, value) in [
        ("historical", d(2023, 1, 1), "10000"),
        ("historical", day(), "20000"),
        ("closing", d(2024, 12, 31), "20000"),
        ("monthly_average", d(2024, 12, 1), "20000"),
    ] {
        rate(&mut tx, &g, kind, date, value).await;
    }
    tx.execute(
        "UPDATE account_consolidation_account SET rate_method = 'historical' \
         WHERE group_id = $1 AND code = '1500'",
        &[&g.id],
    )
    .await
    .unwrap();
    entry(
        &mut tx,
        &g,
        (g.parent, "1000", "3000"),
        d(2023, 1, 2),
        "2000",
    )
    .await;
    entry(&mut tx, &g, (g.parent, "1500", "1000"), day(), "1000").await;
    entry(
        &mut tx,
        &g,
        (g.sub, "1000", "3000"),
        d(2023, 1, 10),
        "10000000",
    )
    .await;
    entry(
        &mut tx,
        &g,
        (g.sub, "1000", "3200"),
        d(2023, 1, 10),
        "4000000",
    )
    .await;
    entry(
        &mut tx,
        &g,
        (g.sub, "1500", "1000"),
        d(2023, 1, 10),
        "2000000",
    )
    .await;
    buy(&mut tx, &g, day()).await;
    let (run, _) = executed(&mut tx, &g, 2024).await;
    assert_eq!(
        translated(&mut tx, &g, &run).await,
        amounts([
            ("asset_current", "600"),
            ("asset_non_current", "200"),
            ("equity_capital", "-500"),
            ("equity_retained", "-200"),
            ("equity_cta", "-100"),
        ])
    );
    for (code, reason) in [("1500", "not equity"), ("3200", "Leave its account empty")] {
        let undone = tx
            .savepoint(async |tx| {
                fixed(tx, &g, code, d(2023, 12, 31), "-1").await;
                let refused = execute(tx, &run).await.unwrap_err().to_string();
                assert!(refused.contains(reason), "{refused}");
                Err::<(), _>(Error::user("undo"))
            })
            .await
            .unwrap_err();
        assert!(undone.to_string().contains("undo"), "{undone}");
    }
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}
