// SPDX-License-Identifier: MIT OR Apache-2.0
use super::asset_history::{original, reference};
use super::*;

#[tokio::test]
async fn issued_recognition_adopts_irregular_journals_and_reuses_reserved_periods() {
    let h = harness().await;
    let mut tx = h.begin().await.unwrap();
    seed_security_groups(&mut tx).await;
    let usd = ensure_currency(&mut tx, "USD", "$").await;
    let co = make_company(&mut tx, "Recognition", usd).await;
    let env = co_env(&tx, co);
    let journal = make_journal(&mut tx, co, "Recognition", "DEF").await;
    let prepaid = make_account(&mut tx, co, "Prepaid", "1412", "asset_current").await;
    let expense = make_account(&mut tx, co, "Expense", "5910", "expense").await;
    let schedule = env
        .records("account.recurring.entry")
        .unwrap()
        .create(
            &mut tx,
            vec![
                RawVals::new()
                    .set_cell("name", Cell::Str("Original rent".into()))
                    .set_cell("entry_kind", Cell::Str("deferred_expense".into()))
                    .set_cell("company_id", Cell::Id(co))
                    .set_cell("journal_id", Cell::Id(journal))
                    .set_cell("debit_account_id", Cell::Id(expense))
                    .set_cell("credit_account_id", Cell::Id(prepaid))
                    .set_cell("start_date", Cell::Date(d(2024, 1, 15)))
                    .set_cell("total_periods", Cell::Int(3))
                    .set_cell("total_amount", Cell::Decimal(dec("100"))),
            ],
        )
        .await
        .unwrap();
    let installments = [
        ("first", d(2024, 1, 15), "40"),
        ("second", d(2024, 2, 29), "35"),
        ("third", d(2024, 3, 7), "25"),
    ];
    let mut ids = Vec::new();
    for (alias, date, amount) in installments {
        let m = original(&mut tx, &env, journal, expense, prepaid, date, dec(amount)).await;
        ids.push(m.ids()[0]);
        reference(&mut tx, alias, "account.move", m.ids()[0]).await;
    }
    let moves = env.records("account.move").unwrap();
    moves
        .browse([ids[0]])
        .unwrap()
        .call::<_, ()>(&mut tx, "action_post", ())
        .await
        .unwrap();
    reference(
        &mut tx,
        "schedule",
        "account.recurring.entry",
        schedule.ids()[0],
    )
    .await;
    let method = "action_adopt_issued_schedule";
    let args = |mode: &str, dates: [&str; 3]| {
        (
            "asset_test.schedule".to_owned(),
            ["asset_test.first", "asset_test.second", "asset_test.third"]
                .map(String::from)
                .to_vec(),
            dates.map(String::from).to_vec(),
            ["40", "35", "25"].map(String::from).to_vec(),
            1i64,
            mode.to_owned(),
            "100".to_owned(),
            "60".to_owned(),
            2i64,
            expense,
            prepaid,
            Vec::<String>::new(),
        )
    };
    let periods = ["2024-01-15", "2024-02-29", "2024-03-07"];
    assert!(
        schedule
            .with_user(447755)
            .call::<_, ()>(&mut tx, method, args("open", periods))
            .await
            .is_err()
    );
    assert!(
        schedule
            .call::<_, ()>(&mut tx, method, args("closed", periods))
            .await
            .is_err()
    );
    assert!(
        schedule
            .call::<_, ()>(
                &mut tx,
                method,
                args("open", ["2024-01-15", "2024-02-27", "2024-03-07"])
            )
            .await
            .is_err()
    );
    schedule
        .call::<_, ()>(&mut tx, method, args("open", periods))
        .await
        .unwrap();
    schedule
        .call::<_, ()>(&mut tx, method, args("open", periods))
        .await
        .unwrap();
    // its journals were issued elsewhere, so it is not stopped here and its form hides the buttons
    assert_eq!(
        schedule.cell(&mut tx, "adopted").await.unwrap(),
        Cell::Bool(true)
    );
    let stopped = tx
        .savepoint(async |tx| schedule.call::<_, ()>(tx, "action_stop", ()).await)
        .await
        .unwrap_err();
    assert!(
        stopped.message().contains("Retain the issued schedule"),
        "{stopped}"
    );
    let third = moves.browse([ids[2]]).unwrap();
    assert!(
        third
            .call::<_, ()>(&mut tx, "action_post", ())
            .await
            .is_err()
    );
    assert!(
        third
            .write(
                &mut tx,
                RawVals::new().set_cell("ref", Cell::Str("Changed".into()))
            )
            .await
            .is_err()
    );
    schedule
        .call::<_, ()>(&mut tx, "action_post_next_entry", ())
        .await
        .unwrap();
    schedule
        .call::<_, ()>(&mut tx, method, args("open", periods))
        .await
        .unwrap();
    third
        .call::<_, ()>(&mut tx, "action_post", ())
        .await
        .unwrap();
    assert!(
        schedule
            .call::<_, ()>(&mut tx, "action_post_next_entry", ())
            .await
            .is_err()
    );
    for (state,n,last,moves_n,periods_n) in tx.query("SELECT e.state::text,e.posted_periods,e.last_move_id::bigint,
            (SELECT count(*) FROM account_move WHERE company_id=$2),(SELECT count(*) FROM account_recurring_period p WHERE p.entry_id=e.id)
            FROM account_recurring_entry e WHERE e.id=$1",&[&schedule.ids()[0],&co]).await.unwrap().into_iter().map(|r|(r.get::<_,String>(0),r.get::<_,i32>(1),r.get::<_,i64>(2),r.get::<_,i64>(3),r.get::<_,i64>(4))) {
        assert_eq!((state.as_str(),n,last,moves_n,periods_n),("done",3,ids[2],3,3));
    }
    tx.rollback().await.unwrap();
    drop(tx);
    h.cleanup().await.unwrap();
}

#[tokio::test]
async fn disabled_issued_recognition_retains_signed_source_evidence_and_foreign_items_are_refused()
{
    let h = harness().await;
    let mut tx = h.begin().await.unwrap();
    seed_security_groups(&mut tx).await;
    let currency = ensure_currency(&mut tx, "USD", "$").await;
    let company = make_company(&mut tx, "Revenue", currency).await;
    let other = make_company(&mut tx, "Other", currency).await;
    let env = co_env(&tx, company);
    let journal = make_journal(&mut tx, company, "Recognition", "REV").await;
    let liability = make_account(
        &mut tx,
        company,
        "Deferred income",
        "2450",
        "liability_current",
    )
    .await;
    let income = make_account(&mut tx, company, "Income", "4200", "income").await;
    let period = original(
        &mut tx,
        &env,
        journal,
        liability,
        income,
        d(2024, 5, 1),
        dec("60"),
    )
    .await;
    let acquisition = original(
        &mut tx,
        &env,
        journal,
        income,
        liability,
        d(2024, 4, 1),
        dec("60"),
    )
    .await;
    acquisition
        .call::<_, ()>(&mut tx, "action_post", ())
        .await
        .unwrap();
    let origin: i64 = tx
        .query(
            "SELECT id::bigint FROM account_move_line WHERE move_id=$1 AND account_id=$2",
            &[&acquisition.ids()[0], &liability],
        )
        .await
        .unwrap()[0]
        .get(0);
    reference(&mut tx, "funding", "account.move.line", origin).await;
    reference(&mut tx, "april", "account.move", period.ids()[0]).await;
    let foreign_env = co_env(&tx, other);
    let foreign_journal = make_journal(&mut tx, other, "Foreign", "FRE").await;
    let foreign_liability = make_account(
        &mut tx,
        other,
        "Deferred income",
        "2450",
        "liability_current",
    )
    .await;
    let foreign_income = make_account(&mut tx, other, "Income", "4200", "income").await;
    let foreign = original(
        &mut tx,
        &foreign_env,
        foreign_journal,
        foreign_liability,
        foreign_income,
        d(2024, 5, 1),
        dec("60"),
    )
    .await;
    reference(&mut tx, "foreign", "account.move", foreign.ids()[0]).await;
    let header = env
        .records("account.recurring.entry")
        .unwrap()
        .create(
            &mut tx,
            vec![
                RawVals::new()
                    .set_cell("name", Cell::Str("Issued subscription".into()))
                    .set_cell("entry_kind", Cell::Str("deferred_revenue".into()))
                    .set_cell("company_id", Cell::Id(company))
                    .set_cell("journal_id", Cell::Id(journal))
                    .set_cell("debit_account_id", Cell::Id(liability))
                    .set_cell("credit_account_id", Cell::Id(income))
                    .set_cell("start_date", Cell::Date(d(2024, 5, 1)))
                    .set_cell("total_periods", Cell::Int(1))
                    .set_cell("total_amount", Cell::Decimal(dec("60"))),
            ],
        )
        .await
        .unwrap();
    reference(
        &mut tx,
        "revenue",
        "account.recurring.entry",
        header.ids()[0],
    )
    .await;
    let args = |movement: &str, basis: &str| {
        (
            "asset_test.revenue".to_owned(),
            vec![format!("asset_test.{movement}")],
            vec!["2024-05-01".to_owned()],
            vec!["60".to_owned()],
            0i64,
            "disabled".to_owned(),
            basis.to_owned(),
            basis.to_owned(),
            1i64,
            liability,
            income,
            vec!["asset_test.funding".to_owned()],
        )
    };
    let method = "action_adopt_issued_schedule";
    assert!(
        header
            .call::<_, ()>(&mut tx, method, args("foreign", "-60"))
            .await
            .is_err()
    );
    assert!(
        header
            .call::<_, ()>(&mut tx, method, args("april", "60"))
            .await
            .is_err()
    );
    header
        .call::<_, ()>(&mut tx, method, args("april", "-60"))
        .await
        .unwrap();
    assert!(
        period
            .call::<_, ()>(&mut tx, "action_post", ())
            .await
            .is_err()
    );
    assert!(
        header
            .call::<_, ()>(&mut tx, "action_start", ())
            .await
            .is_err()
    );
    assert!(
        header
            .call::<_, ()>(&mut tx, "action_reset_draft", ())
            .await
            .is_err()
    );
    let stored=tx.query("SELECT entry.state::text,entry.issued_schedule->>'signed_basis',move.state::text,origin.line_id::bigint FROM account_recurring_entry entry
        JOIN account_recurring_period p ON p.entry_id=entry.id JOIN account_move move ON move.id=p.move_id
        JOIN account_recurring_origin_rel origin ON origin.entry_id=entry.id WHERE entry.id=$1",&[&header.ids()[0]]).await.unwrap();
    assert_eq!(stored.len(), 1);
    assert_eq!(
        (
            stored[0].get::<_, String>(0),
            stored[0].get::<_, String>(1),
            stored[0].get::<_, String>(2),
            stored[0].get::<_, i64>(3)
        ),
        ("disabled".into(), "-60".into(), "draft".into(), origin)
    );
    tx.rollback().await.unwrap();
    drop(tx);
    h.cleanup().await.unwrap();
}
