// SPDX-License-Identifier: MIT OR Apache-2.0
//! Analytic splits: the shares of a journal item always add up to the item, to the cent and in
//! whole currency units, with the sign of the item kept.
use super::*;
use erp_addon_analytic::split_proportional_exact;
use erp_sdk::serde_json::json;

fn weights(parts: &[&str]) -> Vec<(i64, Decimal)> {
    parts
        .iter()
        .enumerate()
        .map(|(i, w)| (i as i64 + 1, dec(w)))
        .collect()
}

#[test]
fn a_split_adds_up_to_the_amount_for_awkward_totals_weights_and_currency_units() {
    let cases: &[(&str, &[&str], u32)] = &[
        ("1000.00", &["1", "1", "1"], 2),
        ("1000.01", &["33", "33", "34"], 2),
        ("0.01", &["1", "1", "1"], 2),
        ("0.02", &["1", "1", "1"], 2),
        ("100.01", &["60", "40"], 2),
        ("1234567.89", &["7", "11", "13", "17", "52"], 2),
        ("-1000.01", &["33", "33", "34"], 2),
        ("-0.05", &["1", "1", "1", "1"], 2),
        ("1000", &["1", "1", "1"], 0),
        ("100", &["33.333333", "33.333333", "33.333334"], 0),
        ("-7", &["2", "1"], 0),
        ("1.000", &["1", "1", "1"], 3),
    ];
    for (total, parts, scale) in cases {
        let total = dec(total);
        let shares = split_proportional_exact(total, &weights(parts), *scale).unwrap();
        assert_eq!(shares.len(), parts.len(), "{total} over {parts:?}");
        assert_eq!(
            shares.iter().map(|s| s.1).sum::<Decimal>(),
            total,
            "{total} over {parts:?} at {scale} places: {shares:?}"
        );
        // no share has the opposite sign of the total
        assert!(
            shares
                .iter()
                .all(|s| s.1.is_zero() || (s.1 < Decimal::ZERO) == (total < Decimal::ZERO)),
            "{total}: {shares:?}"
        );
        // every share is a whole accounting unit of the currency
        let unit = Decimal::new(1, *scale);
        assert!(
            shares.iter().all(|s| (s.1 / unit).fract().is_zero()),
            "{total}: {shares:?}"
        );
    }
}

#[test]
fn a_split_refuses_weights_it_cannot_apportion() {
    for bad in [
        weights(&[]),
        weights(&["0", "0"]),
        vec![(1, dec("1")), (2, dec("-1"))],
    ] {
        assert!(split_proportional_exact(dec("10"), &bad, 2).is_err());
    }
}

async fn center(tx: &mut Transaction, company: i64, plan: i64, name: &str) -> i64 {
    co_env(tx, company)
        .records("account.analytic.account")
        .unwrap()
        .create(
            tx,
            vec![
                RawVals::new()
                    .set_cell("name", Cell::Str(name.into()))
                    .set_cell("company_id", Cell::Id(company))
                    .set_cell("plan_id", Cell::Id(plan)),
            ],
        )
        .await
        .unwrap()
        .int()
        .unwrap()
}

#[tokio::test]
async fn the_analytic_facts_of_a_posted_item_add_up_to_the_item_for_debits_and_credits() {
    let h = harness().await;
    let mut tx = h.begin().await.unwrap();
    seed_security_groups(&mut tx).await;
    let usd = ensure_currency(&mut tx, "USD", "$").await;
    let company = make_company(&mut tx, "analytic split", usd).await;
    let journal = make_journal(&mut tx, company, "General", "GEN").await;
    let expense = make_account(&mut tx, company, "Materials", "6300", "expense").await;
    let cash = make_account(&mut tx, company, "Cash", "1070", "asset_cash").await;
    let plan = make_plan(&mut tx, "centers").await;
    let a = center(&mut tx, company, plan, "North").await;
    let b = center(&mut tx, company, plan, "Centre").await;
    let c = center(&mut tx, company, plan, "South").await;
    let distribution = json!({a.to_string(): 33, b.to_string(): 33, c.to_string(): 34});

    // a debit of 1,000.01 and a credit of 500.03 on the expense account
    for (debit, credit) in [("1000.01", "0"), ("0", "500.03")] {
        let (expense_side, cash_side) = if debit == "0" {
            ((Decimal::ZERO, dec(credit)), (dec(credit), Decimal::ZERO))
        } else {
            ((dec(debit), Decimal::ZERO), (Decimal::ZERO, dec(debit)))
        };
        let entry = co_env(&tx, company)
            .records("account.move")
            .unwrap()
            .create(
                &mut tx,
                vec![
                    RawVals::new()
                        .set_cell("move_type", Cell::Str("entry".into()))
                        .set_cell("journal_id", Cell::Id(journal))
                        .set_cell("date", Cell::Date(d(2026, 6, 15)))
                        .set_commands(
                            "line_ids",
                            vec![
                                Command::create(
                                    RawVals::new()
                                        .set_cell("account_id", Cell::Id(expense))
                                        .set_cell("name", Cell::Str("Materials".into()))
                                        .set_cell("debit", Cell::Decimal(expense_side.0))
                                        .set_cell("credit", Cell::Decimal(expense_side.1))
                                        .set_cell(
                                            "analytic_distribution",
                                            Cell::Json(Arc::new(distribution.clone())),
                                        ),
                                ),
                                Command::create(
                                    RawVals::new()
                                        .set_cell("account_id", Cell::Id(cash))
                                        .set_cell("name", Cell::Str("Cash".into()))
                                        .set_cell("debit", Cell::Decimal(cash_side.0))
                                        .set_cell("credit", Cell::Decimal(cash_side.1)),
                                ),
                            ],
                        ),
                ],
            )
            .await
            .unwrap();
        entry
            .call::<_, ()>(&mut tx, "action_post", ())
            .await
            .unwrap();
        let item = &tx
            .query(
                "SELECT id::int8, balance FROM account_move_line \
                 WHERE move_id = $1 AND account_id = $2",
                &[&entry.ids()[0], &expense],
            )
            .await
            .unwrap()[0];
        let (item_id, balance): (i64, Decimal) = (item.get(0), item.get(1));
        let facts = tx
            .query(
                "SELECT account_id::int8, amount FROM account_analytic_line \
                 WHERE move_line_id = $1 ORDER BY account_id",
                &[&item_id],
            )
            .await
            .unwrap();
        assert_eq!(facts.len(), 3, "one fact per center");
        let total: Decimal = facts.iter().map(|r| r.get::<_, Decimal>(1)).sum();
        // an analytic fact carries the cost as a negative amount: the facts add up to the item
        assert_eq!(total, -balance, "facts of the item {balance}");
        for (row, pct) in facts.iter().zip([33, 33, 34]) {
            let share: Decimal = row.get(1);
            let exact = -balance * Decimal::from(pct) / Decimal::from(100);
            assert!(
                (share - exact).abs() <= dec("0.01"),
                "share {share} of {balance} at {pct} %"
            );
        }
    }
    tx.rollback().await.unwrap();
    drop(tx);
    h.cleanup().await.unwrap();
}
