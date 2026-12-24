// SPDX-License-Identifier: MIT OR Apache-2.0
#![allow(clippy::unwrap_used, reason = "integration fixture")]
use erp_sdk::prelude::*;
#[allow(dead_code, reason = "Only the common ledger fixture is used here.")]
mod history_fixture;
#[allow(dead_code, reason = "Only the large-stack runner is used here.")]
mod installed;
use history_fixture::{create, d, dec};

#[test]
fn an_inbound_deposit_settles_its_original_batch_and_can_be_rematched_after_undo() {
    installed::big_stack(|| match_combined_deposit(false));
}

#[test]
fn a_foreign_deposit_checks_both_currency_amounts_and_matches_distinct_clearing_accounts() {
    installed::big_stack(|| match_combined_deposit(true));
}

async fn match_combined_deposit(foreign: bool) {
    let (_h, mut tx, env, base_currency, company) = history_fixture::ledger().await;
    let date = d(2026, 6, 15);
    let currency = if foreign {
        create(
            &mut tx,
            &env,
            "res.currency.rate.type",
            RawVals::new()
                .set_cell("name", Cell::Str("Spot".into()))
                .set_cell("code", Cell::Str("spot".into()))
                .set_cell("date_rule", Cell::Str("strictly_before".into()))
                .set_cell("later_fallback", Cell::Bool(true)),
        )
        .await;
        let currency = create(
            &mut tx,
            &env,
            "res.currency",
            RawVals::new()
                .set_cell("name", Cell::Str("EUR".into()))
                .set_cell("symbol", Cell::Str("EUR".into()))
                .set_cell("rounding", Cell::Decimal(dec("0.01"))),
        )
        .await;
        for (on, value) in [(d(2026, 6, 1), "0.5"), (d(2026, 6, 16), "0.4")] {
            create(
                &mut tx,
                &env,
                "res.currency.rate",
                RawVals::new()
                    .set_cell("name", Cell::Date(on))
                    .set_cell("company_id", Cell::Id(company))
                    .set_cell("currency_id", Cell::Id(currency))
                    .set_cell("rate", Cell::Decimal(dec(value))),
            )
            .await;
        }
        currency
    } else {
        base_currency
    };
    let mut accounts = Vec::new();
    for (code, kind, reconcile) in [
        ("101", "asset_cash", false),
        ("105", "asset_current", true),
        ("110", "asset_receivable", true),
        ("106", "asset_current", true),
    ] {
        accounts.push(
            create(
                &mut tx,
                &env,
                "account.account",
                RawVals::new()
                    .set_cell("name", Cell::Str(code.into()))
                    .set_cell("code", Cell::Str(code.into()))
                    .set_cell("account_type", Cell::Str(kind.into()))
                    .set_cell("reconcile", Cell::Bool(reconcile)),
            )
            .await,
        );
    }
    let journal = create(
        &mut tx,
        &env,
        "account.journal",
        RawVals::new()
            .set_cell("name", Cell::Str("Deposits".into()))
            .set_cell("code", Cell::Str("DEP".into()))
            .set_cell("currency_id", Cell::Id(currency))
            .set_cell("type", Cell::Str("bank".into()))
            .set_cell("default_account_id", Cell::Id(accounts[0])),
    )
    .await;
    let mut methods = Vec::new();
    for (name, clearing) in [("Transfer", accounts[1]), ("Check", accounts[3])] {
        let method = create(
            &mut tx,
            &env,
            "account.payment.method",
            RawVals::new()
                .set_cell("name", Cell::Str(name.into()))
                .set_cell("code", Cell::Str(name.to_lowercase().into()))
                .set_cell("payment_type", Cell::Str("inbound".into())),
        )
        .await;
        methods.push(
            create(
                &mut tx,
                &env,
                "account.payment.method.line",
                RawVals::new()
                    .set_cell("journal_id", Cell::Id(journal))
                    .set_cell("payment_method_id", Cell::Id(method))
                    .set_cell("payment_account_id", Cell::Id(clearing)),
            )
            .await,
        );
    }
    let batch = env
        .records("account.batch.payment")
        .unwrap()
        .create(
            &mut tx,
            vec![
                RawVals::new()
                    .set_cell("date", Cell::Date(date))
                    .set_cell("journal_id", Cell::Id(journal))
                    .set_cell("batch_type", Cell::Str("inbound".into())),
            ],
        )
        .await
        .unwrap();
    for (name, amount, method) in [
        ("First", "70", methods[0]),
        (
            "Second",
            "30",
            if foreign { methods[1] } else { methods[0] },
        ),
    ] {
        let partner = create(
            &mut tx,
            &env,
            "res.partner",
            RawVals::new().set_cell("name", Cell::Str(name.into())),
        )
        .await;
        create(
            &mut tx,
            &env,
            "account.payment",
            RawVals::new()
                .set_cell("company_id", Cell::Id(company))
                .set_cell("partner_id", Cell::Id(partner))
                .set_cell("amount", Cell::Decimal(dec(amount)))
                .set_cell("journal_id", Cell::Id(journal))
                .set_cell("currency_id", Cell::Id(currency))
                .set_cell("date", Cell::Date(date))
                .set_cell("payment_type", Cell::Str("inbound".into()))
                .set_cell("partner_type", Cell::Str("customer".into()))
                .set_cell("payment_method_line_id", Cell::Id(method))
                .set_cell("destination_account_id", Cell::Id(accounts[2]))
                .set_cell("batch_payment_id", Cell::Id(batch.int().unwrap())),
        )
        .await;
    }
    batch
        .call::<_, ()>(&mut tx, "validate_batch", ())
        .await
        .unwrap();
    assert_eq!(
        batch.cell(&mut tx, "state").await.unwrap(),
        Cell::Str("sent".into())
    );
    let statement = env
        .records("account.bank.statement")
        .unwrap()
        .create(
            &mut tx,
            vec![
                RawVals::new()
                    .set_cell("name", Cell::Str("June deposit".into()))
                    .set_cell("date", Cell::Date(date))
                    .set_cell("journal_id", Cell::Id(journal))
                    .set_cell("balance_start", Cell::Decimal(Decimal::ZERO))
                    .set_cell("balance_end_real", Cell::Decimal(dec("100"))),
            ],
        )
        .await
        .unwrap();
    let deposit = env
        .records("account.bank.statement.line")
        .unwrap()
        .create(
            &mut tx,
            vec![
                RawVals::new()
                    .set_cell("statement_id", Cell::Id(statement.int().unwrap()))
                    .set_cell("journal_id", Cell::Id(journal))
                    .set_cell("date", Cell::Date(date))
                    .set_cell("payment_ref", Cell::Str("Combined deposit".into()))
                    .set_cell("amount", Cell::Decimal(dec("100"))),
            ],
        )
        .await
        .unwrap();
    deposit
        .write(
            &mut tx,
            RawVals::new().set_cell("matched_batch_id", Cell::Id(batch.int().unwrap())),
        )
        .await
        .unwrap();
    let since_sent = tx
        .query("SELECT count(*) FROM account_move", &[])
        .await
        .unwrap()[0]
        .get::<_, i64>(0);
    let actions = "action_reconcile_line";
    let ordinary = deposit.with_user(90211);
    assert!(ordinary.call::<_, ()>(&mut tx, actions, ()).await.is_err());
    for invalid in [dec("99.99"), dec("-100")] {
        deposit
            .write(
                &mut tx,
                RawVals::new().set_cell("amount", Cell::Decimal(invalid)),
            )
            .await
            .unwrap();
        assert!(deposit.call::<_, ()>(&mut tx, actions, ()).await.is_err());
    }
    deposit
        .write(
            &mut tx,
            RawVals::new().set_cell("amount", Cell::Decimal(dec("100"))),
        )
        .await
        .unwrap();
    if foreign {
        deposit
            .write(
                &mut tx,
                RawVals::new().set_cell("date", Cell::Date(d(2026, 6, 17))),
            )
            .await
            .unwrap();
        let mismatch = deposit
            .call::<_, ()>(&mut tx, actions, ())
            .await
            .unwrap_err();
        assert!(
            mismatch
                .message()
                .contains("both bank and company currencies"),
            "{mismatch}"
        );
        deposit
            .write(&mut tx, RawVals::new().set_cell("date", Cell::Date(date)))
            .await
            .unwrap();
    }
    let other = create(
        &mut tx,
        &env,
        "account.journal",
        RawVals::new()
            .set_cell("name", Cell::Str("Other bank".into()))
            .set_cell("code", Cell::Str("OTH".into()))
            .set_cell("type", Cell::Str("bank".into()))
            .set_cell("default_account_id", Cell::Id(accounts[0])),
    )
    .await;
    deposit
        .write(
            &mut tx,
            RawVals::new().set_cell("journal_id", Cell::Id(other)),
        )
        .await
        .unwrap();
    assert!(deposit.call::<_, ()>(&mut tx, actions, ()).await.is_err());
    deposit
        .write(
            &mut tx,
            RawVals::new().set_cell("journal_id", Cell::Id(journal)),
        )
        .await
        .unwrap();
    assert_eq!(
        since_sent,
        tx.query("SELECT count(*) FROM account_move", &[])
            .await
            .unwrap()[0]
            .get::<_, i64>(0)
    );
    let payments = env.records("account.payment").unwrap();
    let batch_id = batch.int().unwrap();
    let rejected = tx
        .savepoint(async move |tx| {
            payments
                .create(
                    tx,
                    vec![RawVals::new().set_cell("batch_payment_id", Cell::Id(batch_id))],
                )
                .await
        })
        .await
        .unwrap_err();
    assert!(rejected.message().contains("draft batch"), "{rejected}");
    statement
        .call::<_, ()>(&mut tx, "action_reconcile_all", ())
        .await
        .unwrap();
    assert_eq!(
        deposit.cell(&mut tx, "is_reconciled").await.unwrap(),
        Cell::Bool(true)
    );
    assert_eq!(
        batch.cell(&mut tx, "state").await.unwrap(),
        Cell::Str("reconciled".into())
    );
    assert!(deposit.call::<_, ()>(&mut tx, actions, ()).await.is_err());
    assert_eq!(
        deposit
            .cell(&mut tx, "counterpart_account_id")
            .await
            .unwrap(),
        if foreign {
            Cell::Null
        } else {
            Cell::Id(accounts[1])
        }
    );
    let paid = batch.related(&mut tx, "payment_ids").await.unwrap();
    assert_eq!(
        paid.cells(&mut tx, "is_matched").await.unwrap(),
        vec![Cell::Bool(true); 2]
    );
    let mid = deposit
        .related(&mut tx, "move_id")
        .await
        .unwrap()
        .int()
        .unwrap();
    assert_eq!(
        tx.query("SELECT count(*) FROM account_partial_reconcile", &[])
            .await
            .unwrap()[0]
            .get::<_, i64>(0),
        2
    );
    let move_count = tx
        .query("SELECT count(*) FROM account_move", &[])
        .await
        .unwrap()[0]
        .get::<_, i64>(0);
    let offsets = tx
        .query(
            "SELECT id FROM account_move_line WHERE move_id=$1 AND account_id=$2 ORDER BY id",
            &[&mid, &accounts[1]],
        )
        .await
        .unwrap();
    let first: i64 = offsets[0].get(0);
    let offset = env
        .records("account.move.line")
        .unwrap()
        .browse([first])
        .unwrap();
    assert_eq!(
        statement.cell(&mut tx, "state").await.unwrap(),
        Cell::Str("posted".into())
    );
    let blocked = offset
        .call::<_, ()>(&mut tx, "remove_move_reconcile", ())
        .await
        .unwrap_err();
    assert!(
        blocked.message().contains("Reopen the bank statement"),
        "{blocked}"
    );
    assert_eq!(
        batch.cell(&mut tx, "state").await.unwrap(),
        Cell::Str("reconciled".into())
    );
    statement
        .call::<_, ()>(&mut tx, "action_reopen", ())
        .await
        .unwrap();
    offset
        .call::<_, ()>(&mut tx, "remove_move_reconcile", ())
        .await
        .unwrap();
    assert_eq!(
        deposit.cell(&mut tx, "is_reconciled").await.unwrap(),
        Cell::Bool(false)
    );
    assert_eq!(
        batch.cell(&mut tx, "state").await.unwrap(),
        Cell::Str("sent".into())
    );
    assert_eq!(
        paid.cells(&mut tx, "is_matched")
            .await
            .unwrap()
            .iter()
            .filter(|v| **v == Cell::Bool(false))
            .count(),
        1
    );
    // Even after one pair reopens, another deposit cannot take the original clearing items.
    let second = env
        .records("account.bank.statement.line")
        .unwrap()
        .create(
            &mut tx,
            vec![
                RawVals::new()
                    .set_cell("journal_id", Cell::Id(journal))
                    .set_cell("date", Cell::Date(date))
                    .set_cell("payment_ref", Cell::Str("Second deposit".into()))
                    .set_cell("amount", Cell::Decimal(dec("100")))
                    .set_cell("matched_batch_id", Cell::Id(batch_id)),
            ],
        )
        .await
        .unwrap();
    assert!(second.call::<_, ()>(&mut tx, actions, ()).await.is_err());
    assert_eq!(second.cell(&mut tx, "move_id").await.unwrap(), Cell::Null);
    assert!(
        batch
            .call::<_, ()>(&mut tx, "action_reconcile_batch", ())
            .await
            .is_err()
    );
    assert!(
        batch
            .call::<_, ()>(&mut tx, "action_reset_draft", ())
            .await
            .is_err()
    );
    deposit
        .call::<_, ()>(&mut tx, "action_reconcile_line", ())
        .await
        .unwrap();
    assert_eq!(
        deposit
            .related(&mut tx, "move_id")
            .await
            .unwrap()
            .int()
            .unwrap(),
        mid
    );
    assert_eq!(
        tx.query("SELECT count(*) FROM account_move", &[])
            .await
            .unwrap()[0]
            .get::<_, i64>(0),
        move_count
    );
    assert_eq!(
        tx.query("SELECT count(*) FROM account_partial_reconcile", &[])
            .await
            .unwrap()[0]
            .get::<_, i64>(0),
        2
    );
    // A bank transaction keeps the date of the bank. Matched after that day was hard locked, its
    // entry takes a later date, because nobody can give the transaction another one.
    let late = env
        .records("account.bank.statement.line")
        .unwrap()
        .create(
            &mut tx,
            vec![
                RawVals::new()
                    .set_cell("journal_id", Cell::Id(journal))
                    .set_cell("date", Cell::Date(date))
                    .set_cell("payment_ref", Cell::Str("Late deposit".into()))
                    .set_cell("amount", Cell::Decimal(dec("25")))
                    .set_cell("counterpart_account_id", Cell::Id(accounts[1])),
            ],
        )
        .await
        .unwrap();
    tx.execute(
        "UPDATE res_company SET hard_lock_date=$2 WHERE id=$1",
        &[&company, &date],
    )
    .await
    .unwrap();
    tx.invalidate_all().await.unwrap();
    late.call::<_, ()>(&mut tx, actions, ()).await.unwrap();
    let entry = late.related(&mut tx, "move_id").await.unwrap();
    assert_eq!(
        entry.cell(&mut tx, "state").await.unwrap(),
        Cell::Str("posted".into())
    );
    assert!(
        matches!(entry.cell(&mut tx, "date").await.unwrap(), Cell::Date(posted) if posted > date)
    );
    assert_eq!(
        late.cell(&mut tx, "date").await.unwrap(),
        Cell::Date(date),
        "the transaction itself keeps its date"
    );
    tx.rollback().await.unwrap();
}
