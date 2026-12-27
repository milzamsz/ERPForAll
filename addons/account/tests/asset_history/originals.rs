// SPDX-License-Identifier: MIT OR Apache-2.0
use super::*;

pub(super) async fn reference(tx: &mut Transaction, name: &str, model: &str, id: i64) {
    tx.execute("INSERT INTO ir_model_data(module,name,model,res_id,noupdate) VALUES('asset_test',$1,$2,$3,true)",&[&name,&model,&id]).await.unwrap();
}
pub(super) async fn original(
    tx: &mut Transaction,
    env: &Env,
    journal: i64,
    expense: i64,
    accumulated: i64,
    day: Date,
    value: Decimal,
) -> Records {
    let mut v = RawVals::new()
        .set_cell("move_type", Cell::Str("entry".into()))
        .set_cell("journal_id", Cell::Id(journal))
        .set_cell("date", Cell::Date(day));
    v.insert_commands(
        "line_ids".into(),
        vec![
            Command::Create(
                RawVals::new()
                    .set_cell("name", Cell::Str("Period charge".into()))
                    .set_cell("account_id", Cell::Id(expense))
                    .set_cell("debit", Cell::Decimal(value)),
            ),
            Command::Create(
                RawVals::new()
                    .set_cell("name", Cell::Str("Accumulated".into()))
                    .set_cell("account_id", Cell::Id(accumulated))
                    .set_cell("credit", Cell::Decimal(value)),
            ),
        ],
    );
    env.records("account.move")
        .unwrap()
        .create(tx, vec![v])
        .await
        .unwrap()
}

#[tokio::test]
async fn adopts_issued_installments_reuses_original_draft_and_books_only_unissued_future() {
    let h = harness().await;
    let mut tx = h.begin().await.unwrap();
    seed_security_groups(&mut tx).await;
    let cur = ensure_currency(&mut tx, "USD", "$").await;
    let co = make_company(&mut tx, "Equipment", cur).await;
    let env = co_env(&tx, co);
    let journal = make_journal(&mut tx, co, "Depreciation", "DEP").await;
    let acc = make_account(&mut tx, co, "Equipment", "1550", "asset_fixed").await;
    let accum = make_account(&mut tx, co, "Accumulated", "1559", "asset_non_current").await;
    let exp = make_account(&mut tx, co, "Depreciation", "6810", "expense_depreciation").await;
    let asset_vals = RawVals::new()
        .set_cell("name", Cell::Str("Press".into()))
        .set_cell("company_id", Cell::Id(co))
        .set_cell("journal_id", Cell::Id(journal))
        .set_cell("account_asset_id", Cell::Id(acc))
        .set_cell("account_depreciation_id", Cell::Id(accum))
        .set_cell("account_depreciation_expense_id", Cell::Id(exp))
        .set_cell("acquisition_date", Cell::Date(d(2024, 1, 1)))
        .set_cell("original_value", Cell::Decimal(dec("320")))
        .set_cell("salvage_value", Cell::Decimal(dec("20")));
    let assets = env.records("account.asset").unwrap();
    let asset = assets
        .create(&mut tx, vec![asset_vals.clone()])
        .await
        .unwrap();
    let rival = assets
        .create(&mut tx, vec![asset_vals.clone()])
        .await
        .unwrap();
    let only = assets
        .create(
            &mut tx,
            vec![
                asset_vals
                    .set_cell("original_value", Cell::Decimal(dec("50")))
                    .set_cell("salvage_value", Cell::Decimal(Decimal::ZERO)),
            ],
        )
        .await
        .unwrap();
    reference(&mut tx, "only", "account.asset", only.int().unwrap()).await;
    reference(&mut tx, "press", "account.asset", asset.int().unwrap()).await;
    reference(&mut tx, "rival", "account.asset", rival.int().unwrap()).await;
    let first = original(
        &mut tx,
        &env,
        journal,
        exp,
        accum,
        d(2024, 1, 31),
        dec("50"),
    )
    .await;
    let reserved = original(
        &mut tx,
        &env,
        journal,
        exp,
        accum,
        d(2024, 3, 1),
        dec("125"),
    )
    .await;
    first
        .call::<(), ()>(&mut tx, "action_post", ())
        .await
        .unwrap();
    reference(&mut tx, "jan", "account.move", first.int().unwrap()).await;
    reference(&mut tx, "mar", "account.move", reserved.int().unwrap()).await;
    let acquisition = original(
        &mut tx,
        &env,
        journal,
        acc,
        accum,
        d(2024, 1, 1),
        dec("320"),
    )
    .await;
    acquisition
        .call::<(), ()>(&mut tx, "action_post", ())
        .await
        .unwrap();
    let purchase_item: i64 = tx
        .query(
            "SELECT id::bigint FROM account_move_line WHERE move_id=$1 AND account_id=$2",
            &[&acquisition.int().unwrap(), &acc],
        )
        .await
        .unwrap()[0]
        .get(0);
    reference(&mut tx, "fixed_item", "account.move.line", purchase_item).await;
    tx.commit().await.unwrap();
    let mut stale = h.begin().await.unwrap();
    // A second importer has already observed the same posted, unclaimed entry.
    stale
        .query("SELECT count(*) FROM account_asset_depreciation_line", &[])
        .await
        .unwrap();
    let mut tx = h.begin().await.unwrap();
    let args = |asset: &str, tag: &str, book: &str| {
        (
            format!("asset_test.{asset}"),
            ["a", "b", "c"]
                .map(|s| format!("asset_test.{tag}{s}"))
                .to_vec(),
            vec![
                "asset_test.jan".to_string(),
                "asset_test.mar".to_string(),
                String::new(),
            ],
            ["2024-01-31", "2024-03-01", "2024-04-30"]
                .map(String::from)
                .to_vec(),
            ["50", "125", "125"].map(String::from).to_vec(),
            1i64,
            book.to_owned(),
            vec!["asset_test.fixed_item".to_owned()],
        )
    };
    let method = "action_adopt_depreciation_board";
    let low = asset.with_env(env.with_user(90211).sudo(false));
    assert!(
        low.call::<_, ()>(&mut tx, method, args("press", "z", "270"))
            .await
            .is_err()
    );
    let foreign_currency = ensure_currency(&mut tx, "EUR", "EUR").await;
    let peer = make_company(&mut tx, "Other equipment", foreign_currency).await;
    let reserved_id = reserved.int().unwrap();
    for (column, wrong, right) in [
        ("currency_id", foreign_currency, cur),
        ("company_id", peer, co),
    ] {
        let sql = format!("UPDATE account_move SET {column}=$1 WHERE id=$2");
        tx.execute(&sql, &[&wrong, &reserved_id]).await.unwrap();
        assert!(
            asset
                .call::<_, ()>(&mut tx, method, args("press", "z", "270"))
                .await
                .is_err()
        );
        tx.execute(&sql, &[&right, &reserved_id]).await.unwrap();
    }
    assert!(
        asset
            .call::<_, ()>(&mut tx, method, args("press", "z", "320"))
            .await
            .is_err()
    );
    assert!(
        asset
            .related(&mut tx, "depreciation_line_ids")
            .await
            .unwrap()
            .is_empty()
    );
    asset
        .call::<_, ()>(&mut tx, method, args("press", "z", "270"))
        .await
        .unwrap();
    asset
        .call::<_, ()>(&mut tx, method, args("press", "z", "270"))
        .await
        .unwrap();
    tx.execute(
        "UPDATE res_company SET allow_posted_reset=true WHERE id=$1",
        &[&co],
    )
    .await
    .unwrap();
    let protected = acquisition
        .call::<(), ()>(&mut tx, "button_draft", ())
        .await
        .unwrap_err();
    assert!(protected.message().contains("acquisition"), "{protected}");
    assert!(
        first
            .call::<_, erp_sdk::Value>(&mut tx, "action_reverse", ())
            .await
            .is_err()
    );
    tx.execute(
        "UPDATE ir_model_data SET res_id=$1 WHERE module='asset_test' AND name='jan'",
        &[&reserved_id],
    )
    .await
    .unwrap();
    assert!(
        asset
            .call::<_, ()>(&mut tx, method, args("press", "z", "270"))
            .await
            .is_err()
    );
    tx.execute(
        "UPDATE ir_model_data SET res_id=$1 WHERE module='asset_test' AND name='jan'",
        &[&first.int().unwrap()],
    )
    .await
    .unwrap();
    assert!(
        rival
            .call::<_, ()>(&mut tx, method, args("rival", "q", "270"))
            .await
            .is_err()
    );
    assert!(
        asset
            .call::<(), ()>(&mut tx, "action_compute_depreciation_board", ())
            .await
            .is_err()
    );
    assert!(
        reserved
            .call::<(), ()>(&mut tx, "button_cancel", ())
            .await
            .is_err()
    );
    assert!(
        reserved
            .write(
                &mut tx,
                RawVals::new().set_cell("date", Cell::Date(d(2024, 3, 3)))
            )
            .await
            .is_err()
    );
    assert_eq!(
        asset.cell(&mut tx, "value_residual").await.unwrap(),
        Cell::Decimal(dec("270"))
    );
    let lines = asset
        .related(&mut tx, "depreciation_line_ids")
        .await
        .unwrap();
    assert_eq!(lines.ids().len(), 3);
    assert!(lines.unlink(&mut tx).await.is_err());
    let before: i64 = tx
        .query("SELECT count(*) FROM account_move", &[])
        .await
        .unwrap()[0]
        .get(0);
    asset
        .call::<(), ()>(&mut tx, "action_post_next_depreciation", ())
        .await
        .unwrap();
    assert_eq!(
        reserved.cell(&mut tx, "state").await.unwrap(),
        Cell::Str("posted".into())
    );
    assert_eq!(
        asset.cell(&mut tx, "value_residual").await.unwrap(),
        Cell::Decimal(dec("145"))
    );
    assert_eq!(
        before,
        tx.query("SELECT count(*) FROM account_move", &[])
            .await
            .unwrap()[0]
            .get::<_, i64>(0)
    );
    asset
        .call::<(), ()>(&mut tx, "action_post_next_depreciation", ())
        .await
        .unwrap();
    assert_eq!(
        asset.cell(&mut tx, "value_residual").await.unwrap(),
        Cell::Decimal(dec("20"))
    );
    assert_eq!(
        asset.cell(&mut tx, "state").await.unwrap(),
        Cell::Str("close".into())
    );
    assert_eq!(
        before + 1,
        tx.query("SELECT count(*) FROM account_move", &[])
            .await
            .unwrap()[0]
            .get::<_, i64>(0)
    );
    asset
        .call::<_, ()>(&mut tx, method, args("press", "z", "270"))
        .await
        .unwrap();
    assert!(
        asset
            .call::<(), ()>(&mut tx, "action_post_next_depreciation", ())
            .await
            .is_err()
    );
    tx.commit().await.unwrap();
    let claim = only
        .call::<_, ()>(
            &mut stale,
            method,
            (
                "asset_test.only".to_owned(),
                vec!["asset_test.other_row".to_owned()],
                vec!["asset_test.jan".to_owned()],
                vec!["2024-01-31".to_owned()],
                vec!["50".to_owned()],
                1i64,
                "0".to_owned(),
                Vec::<String>::new(),
            ),
        )
        .await
        .unwrap_err();
    assert!(
        matches!(claim.sqlstate(), Some("23505" | "40001")),
        "{claim}"
    );
    stale.rollback().await.unwrap();
}

#[tokio::test]
async fn same_day_posted_entries_require_their_original_cumulative_order() {
    let h = harness().await;
    let mut tx = h.begin().await.unwrap();
    seed_security_groups(&mut tx).await;
    let cur = ensure_currency(&mut tx, "USD", "$").await;
    let co = make_company(&mut tx, "Workshop", cur).await;
    let env = co_env(&tx, co);
    let journal = make_journal(&mut tx, co, "Assets", "DEP").await;
    let fixed = make_account(&mut tx, co, "Fixed assets", "1500", "asset_fixed").await;
    let accum = make_account(&mut tx, co, "Accumulated", "1509", "asset_non_current").await;
    let expense = make_account(&mut tx, co, "Depreciation", "6100", "expense_depreciation").await;
    let a = env
        .records("account.asset")
        .unwrap()
        .create(
            &mut tx,
            vec![
                RawVals::new()
                    .set_cell("name", Cell::Str("Cutter".into()))
                    .set_cell("company_id", Cell::Id(co))
                    .set_cell("journal_id", Cell::Id(journal))
                    .set_cell("account_asset_id", Cell::Id(fixed))
                    .set_cell("account_depreciation_id", Cell::Id(accum))
                    .set_cell("account_depreciation_expense_id", Cell::Id(expense))
                    .set_cell("original_value", Cell::Decimal(dec("120")))
                    .set_cell("acquisition_date", Cell::Date(d(2024, 1, 1))),
            ],
        )
        .await
        .unwrap();
    reference(&mut tx, "cutter", "account.asset", a.int().unwrap()).await;
    // The smaller journal ID is the second issued installment.
    for (name, value) in [("second", "80"), ("first", "40")] {
        let doc = original(
            &mut tx,
            &env,
            journal,
            expense,
            accum,
            d(2024, 3, 31),
            dec(value),
        )
        .await;
        doc.call::<(), ()>(&mut tx, "action_post", ())
            .await
            .unwrap();
        reference(&mut tx, name, "account.move", doc.int().unwrap()).await;
    }
    let method = "action_adopt_depreciation_board_with_cumulative";
    let args = |posted_count: i64, book: &str, cumulative: &[&str]| {
        (
            "asset_test.cutter".to_owned(),
            ["asset_test.r1", "asset_test.r2"]
                .map(str::to_owned)
                .to_vec(),
            ["asset_test.first", "asset_test.second"]
                .map(str::to_owned)
                .to_vec(),
            vec!["2024-03-31".to_owned(); 2],
            ["40", "80"].map(str::to_owned).to_vec(),
            posted_count,
            book.to_owned(),
            Vec::<String>::new(),
            cumulative.iter().map(|s| s.to_string()).collect::<Vec<_>>(),
        )
    };
    for envelope in [
        args(2, "0", &[]),
        args(2, "0", &["80", "120"]),
        args(1, "80", &["40", "120"]),
    ] {
        assert!(a.call::<_, ()>(&mut tx, method, envelope).await.is_err());
    }
    assert!(
        a.related(&mut tx, "depreciation_line_ids")
            .await
            .unwrap()
            .is_empty()
    );
    a.call::<_, ()>(&mut tx, method, args(2, "0", &["40", "120"]))
        .await
        .unwrap();
    a.call::<_, ()>(&mut tx, method, args(2, "0", &["40", "120"]))
        .await
        .unwrap();
    assert_eq!(
        a.cell(&mut tx, "value_residual").await.unwrap(),
        Cell::Decimal(Decimal::ZERO)
    );
    let rows=tx.query("SELECT l.amount,l.depreciated_value,l.remaining_value FROM account_asset_depreciation_line l WHERE l.asset_id=$1 ORDER BY l.sequence",&[&a.int().unwrap()]).await.unwrap();
    assert_eq!(
        rows.iter()
            .map(|x| (
                x.get::<_, Decimal>(0),
                x.get::<_, Decimal>(1),
                x.get::<_, Decimal>(2)
            ))
            .collect::<Vec<_>>(),
        [
            (dec("40"), dec("40"), dec("80")),
            (dec("80"), dec("120"), dec("0"))
        ]
    );
}

#[tokio::test]
async fn opening_balance_preserves_issued_cumulative_book_value_and_disposal_without_an_opening_move()
 {
    let h = harness().await;
    let mut tx = h.begin().await.unwrap();
    seed_security_groups(&mut tx).await;
    let usd = ensure_currency(&mut tx, "USD", "$").await;
    let co = make_company(&mut tx, "Register opening", usd).await;
    let env = co_env(&tx, co);
    let journal = make_journal(&mut tx, co, "Equipment journal", "EQU").await;
    let fixed = make_account(&mut tx, co, "Equipment", "1560", "asset_fixed").await;
    let accum = make_account(&mut tx, co, "Accumulated", "1569", "asset_non_current").await;
    let exp = make_account(&mut tx, co, "Expense", "6820", "expense_depreciation").await;
    let loss = make_account(&mut tx, co, "Disposals", "6801", "expense").await;
    let vals = RawVals::new()
        .set_cell("name", Cell::Str("Lathe".into()))
        .set_cell("company_id", Cell::Id(co))
        .set_cell("journal_id", Cell::Id(journal))
        .set_cell("account_asset_id", Cell::Id(fixed))
        .set_cell("account_depreciation_id", Cell::Id(accum))
        .set_cell("account_depreciation_expense_id", Cell::Id(exp))
        .set_cell("account_disposal_gain_loss_id", Cell::Id(loss))
        .set_cell("original_value", Cell::Decimal(dec("1000")))
        .set_cell("salvage_value", Cell::Decimal(dec("100")))
        .set_cell("acquisition_date", Cell::Date(d(2020, 1, 1)));
    let assets = env.records("account.asset").unwrap();
    let a = assets.create(&mut tx, vec![vals.clone()]).await.unwrap();
    let id = a.int().unwrap();
    reference(&mut tx, "lathe", "account.asset", id).await;
    for (name, day, value) in [
        ("nov", d(2021, 11, 30), "300"),
        ("dec", d(2021, 12, 31), "400"),
    ] {
        let entry = original(&mut tx, &env, journal, exp, accum, day, dec(value)).await;
        entry
            .call::<(), ()>(&mut tx, "action_post", ())
            .await
            .unwrap();
        reference(&mut tx, name, "account.move", entry.int().unwrap()).await;
    }
    let args = |opening: &str, book: &str| {
        (
            "asset_test.lathe".to_owned(),
            vec![
                "asset_test.charge1".to_owned(),
                "asset_test.charge2".to_owned(),
            ],
            vec!["asset_test.nov".to_owned(), "asset_test.dec".to_owned()],
            vec!["2021-11-30".to_owned(), "2021-12-31".to_owned()],
            vec!["300".to_owned(), "400".to_owned()],
            2_i64,
            book.to_owned(),
            opening.to_owned(),
            Vec::<String>::new(),
        )
    };
    let method = "action_adopt_depreciation_board_with_opening";
    for (opening, book) in [
        ("-1", "301"),
        ("0", "300"),
        ("200", "300"),
        ("200.001", "99.999"),
    ] {
        assert!(
            a.call::<_, ()>(&mut tx, method, args(opening, book))
                .await
                .is_err()
        );
    }
    let moves = tx
        .query("SELECT count(*) FROM account_move", &[])
        .await
        .unwrap()[0]
        .get::<_, i64>(0);
    a.call::<_, ()>(&mut tx, method, args("200", "100"))
        .await
        .unwrap();
    a.call::<_, ()>(&mut tx, method, args("200.00", "100"))
        .await
        .unwrap();
    assert!(
        a.call::<_, ()>(&mut tx, method, args("201", "99"))
            .await
            .is_err()
    );
    assert_eq!(
        moves,
        tx.query("SELECT count(*) FROM account_move", &[])
            .await
            .unwrap()[0]
            .get::<_, i64>(0)
    );
    assert_eq!(
        a.cell(&mut tx, "value_residual").await.unwrap(),
        Cell::Decimal(dec("100"))
    );
    assert_eq!(
        a.cell(&mut tx, "opening_depreciation").await.unwrap(),
        Cell::Decimal(dec("200"))
    );
    let denied = a
        .write(
            &mut tx,
            RawVals::new().set_cell("opening_depreciation", Cell::Decimal(dec("5"))),
        )
        .await
        .unwrap_err();
    assert!(
        denied
            .message()
            .contains("fixed when the asset is confirmed")
    );
    // The date constraint runs after the insert. Undo the refused draft before
    // disposing of the asset whose issued board was adopted above.
    let invalid = tx
        .savepoint(async |tx| {
            assets
                .create(
                    tx,
                    vec![vals.set_cell("opening_depreciation", Cell::Decimal(dec("5")))],
                )
                .await
        })
        .await
        .unwrap_err();
    assert!(invalid.message().contains("first remaining date"));
    assert!(!tx.is_poisoned());
    let rows=tx.query("SELECT depreciated_value,remaining_value FROM account_asset_depreciation_line WHERE asset_id=$1 ORDER BY sequence",&[&id]).await.unwrap();
    assert_eq!(
        rows.iter()
            .map(|v| (v.get::<_, Decimal>(0), v.get::<_, Decimal>(1)))
            .collect::<Vec<_>>(),
        [(dec("300"), dec("400")), (dec("700"), dec("0"))]
    );
    a.call::<(), ()>(&mut tx, "action_dispose_asset", ())
        .await
        .unwrap();
    let mid = a
        .related(&mut tx, "disposal_move_id")
        .await
        .unwrap()
        .int()
        .unwrap();
    let money = tx
        .query(
            "SELECT account_id::bigint,balance FROM account_move_line WHERE move_id=$1",
            &[&mid],
        )
        .await
        .unwrap();
    let balances: std::collections::BTreeMap<i64, Decimal> =
        money.iter().map(|row| (row.get(0), row.get(1))).collect();
    assert_eq!(balances[&fixed], dec("-1000"));
    assert_eq!(balances[&accum], dec("900"));
    assert_eq!(balances[&loss], dec("100"));
}

#[tokio::test]
async fn manual_issued_installment_fences_the_automatic_run_on_only_its_own_asset() {
    let h = harness().await;
    let mut tx = h.begin().await.unwrap();
    seed_security_groups(&mut tx).await;
    let usd = ensure_currency(&mut tx, "USD", "$").await;
    let co = make_company(&mut tx, "Manual posting", usd).await;
    let env = co_env(&tx, co);
    let journal = make_journal(&mut tx, co, "Asset register", "R01").await;
    let fixed = make_account(&mut tx, co, "Equipment", "1560", "asset_fixed").await;
    let accum = make_account(&mut tx, co, "Accumulated", "1569", "asset_non_current").await;
    let exp = make_account(
        &mut tx,
        co,
        "Depreciation expense",
        "6820",
        "expense_depreciation",
    )
    .await;
    let vals = RawVals::new()
        .set_cell("name", Cell::Str("Machine".into()))
        .set_cell("company_id", Cell::Id(co))
        .set_cell("journal_id", Cell::Id(journal))
        .set_cell("account_asset_id", Cell::Id(fixed))
        .set_cell("account_depreciation_id", Cell::Id(accum))
        .set_cell("account_depreciation_expense_id", Cell::Id(exp))
        .set_cell("original_value", Cell::Decimal(dec("30")))
        .set_cell("acquisition_date", Cell::Date(d(2025, 1, 1)));
    let assets = env.records("account.asset").unwrap();
    let a = assets.create(&mut tx, vec![vals.clone()]).await.unwrap();
    let b = assets
        .create(
            &mut tx,
            vec![vals.set_cell("original_value", Cell::Decimal(dec("10")))],
        )
        .await
        .unwrap();
    reference(&mut tx, "machine", "account.asset", a.int().unwrap()).await;
    reference(&mut tx, "tool", "account.asset", b.int().unwrap()).await;
    let mut references = Vec::new();
    let mut original_moves = Vec::new();
    for (ref_name, day) in [("first", 1), ("manual", 2), ("last", 3), ("other", 3)] {
        let m = original(
            &mut tx,
            &env,
            journal,
            exp,
            accum,
            d(2025, 1, day),
            dec("10"),
        )
        .await;
        reference(&mut tx, ref_name, "account.move", m.int().unwrap()).await;
        original_moves.push(m);
        references.push(format!("asset_test.{ref_name}"));
    }
    let rows = ["asset_test.a", "asset_test.b", "asset_test.c"]
        .map(String::from)
        .to_vec();
    let args = |manual: &[&str]| {
        (
            "asset_test.machine".to_owned(),
            rows.clone(),
            references[..3].to_vec(),
            ["2025-01-01", "2025-01-02", "2025-01-03"]
                .map(String::from)
                .to_vec(),
            vec!["10".to_owned(); 3],
            0_i64,
            "30".to_owned(),
            Vec::<String>::new(),
            manual.iter().map(|p| p.to_string()).collect::<Vec<_>>(),
        )
    };
    let adopt = "action_adopt_depreciation_board_with_manual_periods";
    for manual in [
        vec!["asset_test.unknown"],
        vec!["asset_test.b", "asset_test.b"],
    ] {
        assert!(
            a.call::<_, ()>(&mut tx, adopt, args(&manual))
                .await
                .is_err()
        );
    }
    a.call::<_, ()>(&mut tx, adopt, args(&["asset_test.b"]))
        .await
        .unwrap();
    a.call::<_, ()>(&mut tx, adopt, args(&["asset_test.b"]))
        .await
        .unwrap();
    assert!(a.call::<_, ()>(&mut tx, adopt, args(&[])).await.is_err());
    b.call::<_, ()>(
        &mut tx,
        "action_adopt_depreciation_board",
        (
            "asset_test.tool".to_owned(),
            vec!["asset_test.d".to_owned()],
            references[3..].to_vec(),
            vec!["2025-01-03".to_owned()],
            vec!["10".to_owned()],
            0_i64,
            "10".to_owned(),
            Vec::<String>::new(),
        ),
    )
    .await
    .unwrap();
    let run = env.records("account.asset.depreciation.run").unwrap();
    let rv = RawVals::new()
        .set_cell("name", Cell::Str("Period close".into()))
        .set_cell("company_id", Cell::Id(co))
        .set_cell("cutoff_date", Cell::Date(d(2025, 1, 31)));
    let batch = run.create(&mut tx, vec![rv.clone()]).await.unwrap();
    batch
        .call::<(), ()>(&mut tx, "action_post_due_depreciations", ())
        .await
        .unwrap();
    assert_eq!(
        batch.cell(&mut tx, "entries_posted").await.unwrap(),
        Cell::Int(2)
    );
    for (m, expected) in original_moves
        .iter()
        .zip(["posted", "draft", "draft", "posted"])
    {
        assert_eq!(
            m.cell(&mut tx, "state").await.unwrap(),
            Cell::Str(expected.into())
        );
    }
    a.call::<(), ()>(&mut tx, "action_post_next_depreciation", ())
        .await
        .unwrap();
    let batch = run.create(&mut tx, vec![rv]).await.unwrap();
    batch
        .call::<(), ()>(&mut tx, "action_post_due_depreciations", ())
        .await
        .unwrap();
    assert_eq!(
        batch.cell(&mut tx, "entries_posted").await.unwrap(),
        Cell::Int(1)
    );
    assert_eq!(
        a.cell(&mut tx, "value_residual").await.unwrap(),
        Cell::Decimal(Decimal::ZERO)
    );
    assert_eq!(
        tx.query("select count(*) from account_move", &[])
            .await
            .unwrap()[0]
            .get::<_, i64>(0),
        4
    );
}
