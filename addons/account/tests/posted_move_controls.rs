// SPDX-License-Identifier: MIT OR Apache-2.0
//! A posted entry is final: only its reference may still be written, its accounting fields and
//! items are refused, deleting it is refused, and the only correction is the native reversal,
//! which creates a linked draft with the negated balances.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "tests"
)]

use erp_sdk::prelude::*;
use erp_sdk::{Command, ErrorKind};
use erp_testkit::Harness;

#[path = "support/external_ids.rs"]
mod external_ids;
#[path = "support/posting_groups.rs"]
mod posting_groups;

fn text(value: &str) -> Cell {
    Cell::Str(value.into())
}

fn amount(value: &str) -> Cell {
    Cell::Decimal(value.parse().unwrap())
}

fn dec(value: &str) -> Decimal {
    value.parse().unwrap()
}

fn d(y: i32, m: u32, day: u32) -> Date {
    Date::from_ymd(y, m, day).unwrap()
}

/// The number a journal with a four-digit, monthly-reset sequence renders for `date`.
fn journal_number(code: &str, date: Date, sequence: i64) -> String {
    let (year, month, _) = date.ymd();
    format!("{code}/{year:04}/{month:02}/{sequence:04}")
}

/// The stored debit, credit and balance of a journal item.
async fn line_amounts(tx: &mut Transaction, line_id: i64) -> (Decimal, Decimal, Decimal) {
    let rows = tx
        .query(
            "SELECT debit::text, credit::text, balance::text FROM account_move_line WHERE id = $1",
            &[&line_id],
        )
        .await
        .unwrap();
    let row = &rows[0];
    (
        row.get::<_, String>(0).parse().unwrap(),
        row.get::<_, String>(1).parse().unwrap(),
        row.get::<_, String>(2).parse().unwrap(),
    )
}

/// Every stored amount of every journal item is unchanged after one refused operation.
async fn assert_lines_unchanged(
    tx: &mut Transaction,
    line_ids: &[i64],
    baseline: &[(Decimal, Decimal, Decimal)],
    step: &str,
) {
    assert_eq!(line_ids.len(), baseline.len());
    for (&line_id, expected) in line_ids.iter().zip(baseline) {
        assert_eq!(
            &line_amounts(tx, line_id).await,
            expected,
            "journal item {line_id} changed after {step}"
        );
    }
}

/// The company-currency balance a move books on one account.
async fn balance(tx: &mut Transaction, move_id: i64, account: i64) -> Decimal {
    let rows = tx
        .query(
            "SELECT COALESCE(sum(balance), 0)::text FROM account_move_line \
             WHERE move_id = $1 AND account_id = $2",
            &[&move_id, &account],
        )
        .await
        .unwrap();
    rows[0].get::<_, String>(0).parse().unwrap()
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

async fn company(tx: &mut Transaction, name: &str) -> i64 {
    let rows = tx
        .query("SELECT id::int8 FROM res_currency ORDER BY id LIMIT 1", &[])
        .await
        .unwrap();
    let currency = match rows.first() {
        Some(row) => row.get(0),
        None => erp_testkit::fixtures::seed_currency_in(tx).await.unwrap(),
    };
    tx.env()
        .records("res.company")
        .unwrap()
        .create(
            tx,
            vec![
                RawVals::new()
                    .set_cell("name", text(name))
                    .set_cell("currency_id", Cell::Id(currency)),
            ],
        )
        .await
        .unwrap()
        .ids()[0]
}

async fn account(tx: &mut Transaction, company: i64, code: &str, kind: &str) -> i64 {
    tx.env()
        .with_company(company)
        .unwrap()
        .records("account.account")
        .unwrap()
        .create(
            tx,
            vec![
                RawVals::new()
                    .set_cell("name", text(code))
                    .set_cell("code", text(code))
                    .set_cell("account_type", text(kind)),
            ],
        )
        .await
        .unwrap()
        .ids()[0]
}

async fn journal(tx: &mut Transaction, company: i64, code: &str, default_account: i64) -> i64 {
    tx.query(
        "INSERT INTO account_journal (name, code, active, type, company_id, sequence, \
         refund_sequence, payment_sequence, sequence_reset, sequence_padding, color, \
         show_on_dashboard, default_account_id) \
         VALUES (jsonb_build_object('en_US', $2::text), $2::text, true, 'general', $1, 10, \
         false, false, 'month', 4, 0, true, $3) RETURNING id::int8",
        &[&company, &code, &default_account],
    )
    .await
    .unwrap()[0]
        .get(0)
}

/// A balanced two-line journal entry in `company`, dated `date`.
async fn entry(
    tx: &mut Transaction,
    company: i64,
    journal: i64,
    debit_account: i64,
    credit_account: i64,
    money: &str,
    date: Date,
) -> Records {
    let env = tx.env().with_company(company).unwrap();
    env.records("account.move")
        .unwrap()
        .create(
            tx,
            vec![
                RawVals::new()
                    .set_cell("move_type", text("entry"))
                    .set_cell("journal_id", Cell::Id(journal))
                    .set_cell("date", Cell::Date(date))
                    .set_commands(
                        "line_ids",
                        vec![
                            Command::create(
                                RawVals::new()
                                    .set_cell("account_id", Cell::Id(debit_account))
                                    .set_cell("name", text("Cash received"))
                                    .set_cell("debit", amount(money))
                                    .set_cell("credit", amount("0")),
                            ),
                            Command::create(
                                RawVals::new()
                                    .set_cell("account_id", Cell::Id(credit_account))
                                    .set_cell("name", text("Capital"))
                                    .set_cell("debit", amount("0"))
                                    .set_cell("credit", amount(money)),
                            ),
                        ],
                    ),
            ],
        )
        .await
        .unwrap()
}

/// A company with a cash and an equity account and one general journal.
async fn books(h: &Harness) -> (i64, i64, i64, i64) {
    let mut tx = h.begin().await.unwrap();
    posting_groups::seed(&mut tx, false).await;
    let company = company(&mut tx, "Controlled entity").await;
    let cash = account(&mut tx, company, "1010", "asset_cash").await;
    let capital = account(&mut tx, company, "3010", "equity").await;
    let journal = journal(&mut tx, company, "GEN", cash).await;
    tx.commit().await.unwrap();
    drop(tx);
    (company, cash, capital, journal)
}

/// A posted entry keeps its accounting fields: only its reference is writable, and the date,
/// journal items and deletion are refused. Reset to draft and cancel are refused by the
/// company's reversal-only policy.
#[tokio::test]
async fn a_posted_entry_refuses_its_accounting_fields_and_deletion() {
    let h = harness().await;
    let (company, cash, capital, journal) = books(&h).await;
    let mut tx = h.begin().await.unwrap();
    let mv = entry(
        &mut tx,
        company,
        journal,
        cash,
        capital,
        "100.00",
        d(2024, 3, 10),
    )
    .await;
    mv.call::<(), ()>(&mut tx, "action_post", ()).await.unwrap();
    let id = mv.ids()[0];
    assert_eq!(mv.cell(&mut tx, "state").await.unwrap(), text("posted"));
    let posted_date = mv.cell(&mut tx, "date").await.unwrap();
    let posted_name = mv.cell(&mut tx, "name").await.unwrap();

    // The only writable field of a posted entry is its reference.
    mv.write(
        &mut tx,
        RawVals::new().set_cell("ref", text("Reviewed by finance")),
    )
    .await
    .unwrap();
    assert_eq!(
        mv.cell(&mut tx, "ref").await.unwrap(),
        text("Reviewed by finance")
    );

    // Both journal items as posted: every refused operation below must leave them intact.
    let line_ids: Vec<i64> = mv
        .related(&mut tx, "line_ids")
        .await
        .unwrap()
        .ids()
        .to_vec();
    assert_eq!(line_ids.len(), 2, "the posted entry has two journal items");
    let mut stored_amounts = Vec::with_capacity(line_ids.len());
    for &line_id in &line_ids {
        stored_amounts.push(line_amounts(&mut tx, line_id).await);
    }

    let error = mv
        .write(
            &mut tx,
            RawVals::new().set_cell("date", Cell::Date(d(2024, 3, 11))),
        )
        .await
        .unwrap_err();
    assert_eq!(error.kind(), ErrorKind::UserError, "{error}");
    assert!(
        error.to_string().contains("Reverse Entry"),
        "the refusal names the native correction: {error}"
    );
    assert_lines_unchanged(&mut tx, &line_ids, &stored_amounts, "the date refusal").await;

    // The default company policy is reversal-only, so neither state route can reopen it.
    for method in ["button_draft", "button_cancel"] {
        let error = mv.call::<(), ()>(&mut tx, method, ()).await.unwrap_err();
        assert_eq!(error.kind(), ErrorKind::UserError, "{method}: {error}");
        assert!(
            error.to_string().contains("Reverse Entry"),
            "{method} names the native correction: {error}"
        );
        assert_lines_unchanged(&mut tx, &line_ids, &stored_amounts, method).await;
    }

    let error = tx
        .env()
        .records("account.move.line")
        .unwrap()
        .browse([line_ids[0]])
        .unwrap()
        .write(&mut tx, RawVals::new().set_cell("debit", amount("50.00")))
        .await
        .unwrap_err();
    assert_eq!(error.kind(), ErrorKind::UserError, "{error}");
    assert_lines_unchanged(&mut tx, &line_ids, &stored_amounts, "the item edit refusal").await;

    let error = mv.unlink(&mut tx).await.unwrap_err();
    assert_eq!(error.kind(), ErrorKind::UserError, "{error}");
    assert_lines_unchanged(&mut tx, &line_ids, &stored_amounts, "the deletion refusal").await;

    // Nothing above moved the entry or its items.
    let unchanged = tx
        .env()
        .records("account.move")
        .unwrap()
        .browse([id])
        .unwrap();
    assert_eq!(
        unchanged.cell(&mut tx, "state").await.unwrap(),
        text("posted")
    );
    assert_eq!(unchanged.cell(&mut tx, "date").await.unwrap(), posted_date);
    assert_eq!(unchanged.cell(&mut tx, "name").await.unwrap(), posted_name);
    assert_lines_unchanged(
        &mut tx,
        &line_ids,
        &stored_amounts,
        "all refused operations",
    )
    .await;
    tx.rollback().await.unwrap();
    drop(tx);
    h.cleanup().await.unwrap();
}

#[tokio::test]
async fn the_native_reversal_is_the_only_correction_and_nets_to_zero() {
    let h = harness().await;
    let (company, cash, capital, journal) = books(&h).await;
    let mut tx = h.begin().await.unwrap();
    let mv = entry(
        &mut tx,
        company,
        journal,
        cash,
        capital,
        "100.00",
        d(2024, 3, 10),
    )
    .await;
    mv.call::<(), ()>(&mut tx, "action_post", ()).await.unwrap();
    let source_id = mv.ids()[0];
    let source_name = match mv.cell(&mut tx, "name").await.unwrap() {
        Cell::Str(name) => name.to_string(),
        other => panic!("a posted entry is numbered, got {other:?}"),
    };
    assert_eq!(
        source_name,
        journal_number("GEN", d(2024, 3, 10), 1),
        "the source takes the journal's first monthly number"
    );
    let source_date = mv.cell(&mut tx, "date").await.unwrap();
    assert_eq!(balance(&mut tx, source_id, cash).await, dec("100"));
    assert_eq!(balance(&mut tx, source_id, capital).await, dec("-100"));

    let Value::Map(action) = mv
        .call::<(), Value>(&mut tx, "action_reverse", ())
        .await
        .unwrap()
    else {
        panic!("the reversal must open its action");
    };
    let Some(Value::Int(reversal_id)) = action.get("res_id") else {
        panic!("the action names the reversal entry: {action:?}");
    };
    let reversal_id = *reversal_id;
    let reversal = tx
        .env()
        .records("account.move")
        .unwrap()
        .browse([reversal_id])
        .unwrap();
    assert_eq!(
        reversal.cell(&mut tx, "state").await.unwrap(),
        text("draft"),
        "the reversal is a draft linked to the source"
    );
    let reversal_date = match reversal.cell(&mut tx, "date").await.unwrap() {
        Cell::Date(date) => date,
        other => panic!("the reversal carries a date, got {other:?}"),
    };
    assert_ne!(reversal_id, source_id, "the reversal is its own document");
    assert_eq!(
        reversal.cell(&mut tx, "ref").await.unwrap(),
        text(&format!("Reversal of {source_name}")),
        "the reversal names the exact source entry"
    );
    assert_eq!(balance(&mut tx, reversal_id, cash).await, dec("-100"));
    assert_eq!(balance(&mut tx, reversal_id, capital).await, dec("100"));

    // The reversal carries the negated balances, so the pair nets to zero per account.
    let rows = tx
        .query(
            "SELECT account_id::int8, sum(balance)::text FROM account_move_line \
             WHERE move_id = ANY($1::int8[]) GROUP BY account_id ORDER BY account_id",
            &[&vec![source_id, reversal_id]],
        )
        .await
        .unwrap();
    assert_eq!(rows.len(), 2);
    for row in rows {
        assert_eq!(
            row.get::<_, String>(1).parse::<Decimal>().unwrap(),
            Decimal::ZERO
        );
    }

    // The source is untouched by the reversal and by the correction posting.
    reversal
        .call::<(), ()>(&mut tx, "action_post", ())
        .await
        .unwrap();
    assert_eq!(
        reversal.cell(&mut tx, "state").await.unwrap(),
        text("posted")
    );
    let reversal_name = match reversal.cell(&mut tx, "name").await.unwrap() {
        Cell::Str(name) => name.to_string(),
        other => panic!("the posted reversal is numbered, got {other:?}"),
    };
    let (source_year, source_month, _) = d(2024, 3, 10).ymd();
    let (reversal_year, reversal_month, _) = reversal_date.ymd();
    // The reversal is the first number of its own month's chain, or the next number of the
    // source's chain when it falls in the same period.
    let reversal_sequence = if (reversal_year, reversal_month) == (source_year, source_month) {
        2
    } else {
        1
    };
    assert_eq!(
        reversal_name,
        journal_number("GEN", reversal_date, reversal_sequence),
        "the reversal takes the journal's own pattern and chain number"
    );
    assert_ne!(
        reversal_name, source_name,
        "the reversal never reuses the source number"
    );
    assert_eq!(balance(&mut tx, source_id, cash).await, dec("100"));
    assert_eq!(balance(&mut tx, source_id, capital).await, dec("-100"));
    assert_eq!(balance(&mut tx, reversal_id, cash).await, dec("-100"));
    assert_eq!(balance(&mut tx, reversal_id, capital).await, dec("100"));
    let source = tx
        .env()
        .records("account.move")
        .unwrap()
        .browse([source_id])
        .unwrap();
    assert_eq!(source.cell(&mut tx, "state").await.unwrap(), text("posted"));
    assert_eq!(
        source.cell(&mut tx, "name").await.unwrap(),
        text(&source_name)
    );
    assert_eq!(source.cell(&mut tx, "date").await.unwrap(), source_date);
    tx.rollback().await.unwrap();
    drop(tx);
    h.cleanup().await.unwrap();
}
