// SPDX-License-Identifier: MIT OR Apache-2.0
//! Intercompany basics on the account side: a sale in one company and the matching purchase in
//! the other are ordinary documents of their own companies. No automatic intercompany posting is
//! assumed; posting one side creates nothing in the other company, each side balances on its own
//! accounts, and each company sees only its own side.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "tests"
)]

use std::collections::BTreeSet;

use erp_sdk::access::PrincipalParam;
use erp_sdk::domain;
use erp_sdk::prelude::*;
use erp_sdk::{BeginOptions, Context, ErrorKind, UserId};
use erp_testkit::{DomainPolicy, Harness, Otherwise};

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

fn amount(value: &str) -> Cell {
    Cell::Decimal(dec(value))
}

fn d(y: i32, m: u32, day: u32) -> Date {
    Date::from_ymd(y, m, day).unwrap()
}

/// The restriction the generated company rule carries: a record is visible only in one of the
/// caller's companies.
fn company_scope() -> Domain {
    Domain::condition(
        "company_id",
        Operator::In,
        domain::Value::Param(PrincipalParam::CompanyIds),
    )
    .unwrap()
}

/// The native accounting chain over a policy that hides records of another company, so the
/// isolation half of the test runs as a user with one allowed company.
async fn harness() -> Harness {
    let policy = DomainPolicy::builder(Otherwise::Allow)
        .rule_all("account.move", &company_scope())
        .rule_all("account.move.line", &company_scope())
        .build()
        .unwrap();
    Harness::builder([
        &erp_addon_base::ADDON,
        &erp_addon_web::ADDON,
        &erp_addon_uom::ADDON,
        &erp_addon_product::ADDON,
        &erp_addon_analytic::ADDON,
        &erp_addon_account::ADDON,
        &external_ids::ADDON,
    ])
    .policy(policy)
    .require_sql_objects([&erp_addon_account::reconcile::history_guard::MANIFEST])
    .schema_sync_options(erp_testkit::SchemaSyncOptions::inline().lifecycle(true))
    .build()
    .await
    .unwrap()
}

/// A company through the native chain; the first call also seeds the currency fixture.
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

/// The partner a company trades under (created with the company by the base addon).
async fn company_partner(tx: &mut Transaction, company: i64) -> i64 {
    tx.query(
        "SELECT partner_id::int8 FROM res_company WHERE id = $1",
        &[&company],
    )
    .await
    .unwrap()[0]
        .get(0)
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

/// A journal written directly: the journal rules read declared settings that a harness without
/// data files does not install.
async fn journal(
    tx: &mut Transaction,
    company: i64,
    code: &str,
    kind: &str,
    default_account: i64,
) -> i64 {
    tx.query(
        "INSERT INTO account_journal (name, code, active, type, company_id, sequence, \
         refund_sequence, payment_sequence, sequence_reset, sequence_padding, color, \
         show_on_dashboard, default_account_id) \
         VALUES (jsonb_build_object('en_US', $2::text), $2::text, true, $3::text, $1, 10, \
         false, false, 'month', 4, 0, true, $4) RETURNING id::int8",
        &[&company, &code, &kind, &default_account],
    )
    .await
    .unwrap()[0]
        .get(0)
}

fn moves(env: &Env, company: i64) -> Records {
    env.with_company(company)
        .unwrap()
        .records("account.move")
        .unwrap()
}

fn invoice(move_type: &str, partner: i64, price: &str) -> RawVals {
    RawVals::new()
        .set_cell("move_type", text(move_type))
        .set_cell("partner_id", Cell::Id(partner))
        .set_cell("invoice_date", Cell::Date(d(2024, 3, 15)))
        .set_commands(
            "invoice_line_ids",
            vec![Command::create(
                RawVals::new()
                    .set_cell("name", text("Management fee"))
                    .set_cell("quantity", amount("1"))
                    .set_cell("price_unit", amount(price)),
            )],
        )
}

/// `(account, display type, balance)` of every journal item of `move`, in id order.
async fn items(tx: &mut Transaction, move_id: i64) -> Vec<(i64, String, Decimal)> {
    tx.query(
        "SELECT account_id::int8, display_type, COALESCE(balance, 0)::text \
         FROM account_move_line WHERE move_id = $1 ORDER BY id",
        &[&move_id],
    )
    .await
    .unwrap()
    .iter()
    .map(|row| {
        (
            row.get(0),
            row.get(1),
            row.get::<_, String>(2).parse().unwrap(),
        )
    })
    .collect()
}

/// The residual of the one payment-term item of `move`, and whether it is reconciled.
async fn open_residual(tx: &mut Transaction, move_id: i64, display_type: &str) -> (Decimal, bool) {
    let rows = tx
        .query(
            "SELECT id::int8 FROM account_move_line WHERE move_id = $1 AND display_type = $2",
            &[&move_id, &display_type],
        )
        .await
        .unwrap();
    assert_eq!(rows.len(), 1, "one {display_type} item on move {move_id}");
    let item = tx
        .env()
        .records("account.move.line")
        .unwrap()
        .browse([rows[0].get::<_, i64>(0)])
        .unwrap();
    (
        cell_decimal(item.cell(tx, "amount_residual").await.unwrap()),
        item.cell(tx, "reconciled").await.unwrap() == Cell::Bool(true),
    )
}

fn cell_decimal(value: Cell) -> Decimal {
    match value {
        Cell::Decimal(value) => value,
        other => panic!("expected a decimal cell, got {other:?}"),
    }
}

#[tokio::test]
async fn a_sale_in_one_company_and_its_purchase_in_the_other_stay_on_their_own_sides() {
    let h = harness().await;
    let mut tx = h.begin().await.unwrap();
    posting_groups::seed(&mut tx, false).await;
    let alpha = company(&mut tx, "Alpha distribution").await;
    let beta = company(&mut tx, "Beta distribution").await;
    let beta_partner = company_partner(&mut tx, beta).await;
    let alpha_partner = company_partner(&mut tx, alpha).await;

    let alpha_income = account(&mut tx, alpha, "4100", "income").await;
    let alpha_receivable = account(&mut tx, alpha, "1210", "asset_receivable").await;
    let beta_expense = account(&mut tx, beta, "5100", "expense").await;
    let beta_payable = account(&mut tx, beta, "2110", "liability_payable").await;
    let alpha_journal = journal(&mut tx, alpha, "INV", "sale", alpha_income).await;
    let beta_journal = journal(&mut tx, beta, "BILL", "purchase", beta_expense).await;

    // Alpha sells to Beta; no intercompany document is created automatically.
    let sale = moves(&tx.env(), alpha)
        .create(
            &mut tx,
            vec![invoice("out_invoice", beta_partner, "1500.00")],
        )
        .await
        .unwrap();
    sale.call::<(), ()>(&mut tx, "action_post", ())
        .await
        .unwrap();
    let sale_id = sale.ids()[0];
    assert_eq!(sale.cell(&mut tx, "state").await.unwrap(), text("posted"));
    let beta_moves: i64 = tx
        .query(
            "SELECT count(*)::int8 FROM account_move WHERE company_id = $1",
            &[&beta],
        )
        .await
        .unwrap()[0]
        .get(0);
    assert_eq!(
        beta_moves, 0,
        "posting Alpha's sale must not create Beta's purchase: intercompany posting is not native"
    );

    // Beta books the matching purchase by hand.
    let bill = moves(&tx.env(), beta)
        .create(
            &mut tx,
            vec![invoice("in_invoice", alpha_partner, "1500.00")],
        )
        .await
        .unwrap();
    bill.call::<(), ()>(&mut tx, "action_post", ())
        .await
        .unwrap();
    let bill_id = bill.ids()[0];
    assert_eq!(bill.cell(&mut tx, "state").await.unwrap(), text("posted"));

    for (record, company_id, journal_id, code, counterparty) in [
        (&sale, alpha, alpha_journal, "INV", beta_partner),
        (&bill, beta, beta_journal, "BILL", alpha_partner),
    ] {
        let move_id = record.ids()[0];
        assert_eq!(
            cell_decimal(record.cell(&mut tx, "amount_total").await.unwrap()),
            dec("1500.00")
        );
        assert_eq!(
            record.cell(&mut tx, "company_id").await.unwrap(),
            Cell::Id(company_id)
        );
        assert_eq!(
            record.cell(&mut tx, "journal_id").await.unwrap(),
            Cell::Id(journal_id)
        );
        assert_eq!(
            record.cell(&mut tx, "partner_id").await.unwrap(),
            Cell::Id(counterparty),
            "the document stores its counterparty"
        );
        let name = match record.cell(&mut tx, "name").await.unwrap() {
            Cell::Str(name) => name.to_string(),
            other => panic!("a posted side is numbered, got {other:?}"),
        };
        assert!(
            name.starts_with(&format!("{code}/")),
            "the number carries the journal code: {name}"
        );
        let suffix = name.rsplit('/').next().unwrap();
        assert_eq!(suffix, "0001", "the first number of its chain: {name}");
        assert_eq!(suffix.len(), 4, "padded number, not a placeholder: {name}");
        assert!(
            !name.to_lowercase().contains("draft"),
            "a posted side does not keep a placeholder name: {name}"
        );
        let partners: Vec<Option<i64>> = tx
            .query(
                "SELECT partner_id::int8 FROM account_move_line WHERE move_id = $1 ORDER BY id",
                &[&move_id],
            )
            .await
            .unwrap()
            .iter()
            .map(|row| row.get(0))
            .collect();
        assert_eq!(partners.len(), 2, "two journal items");
        assert!(
            partners
                .iter()
                .all(|partner| *partner == Some(counterparty)),
            "every item stores the counterparty: {partners:?}"
        );
    }

    // Each side posts exactly its own two items, so no duplicate balanced pair stands in for the
    // expected lines.
    let mut sale_items = items(&mut tx, sale_id).await;
    let mut sale_expected = vec![
        (alpha_income, "product".to_owned(), dec("-1500")),
        (alpha_receivable, "payment_term".to_owned(), dec("1500")),
    ];
    sale_items.sort();
    sale_expected.sort();
    assert_eq!(
        sale_items, sale_expected,
        "the sale's complete item multiset"
    );
    let (open, reconciled) = open_residual(&mut tx, sale_id, "payment_term").await;
    assert_eq!(open, dec("1500"), "the receivable stays open");
    assert!(!reconciled, "nothing matched the receivable");

    let mut bill_items = items(&mut tx, bill_id).await;
    let mut bill_expected = vec![
        (beta_expense, "product".to_owned(), dec("1500")),
        (beta_payable, "payment_term".to_owned(), dec("-1500")),
    ];
    bill_items.sort();
    bill_expected.sort();
    assert_eq!(
        bill_items, bill_expected,
        "the purchase's complete item multiset"
    );
    let (open, reconciled) = open_residual(&mut tx, bill_id, "payment_term").await;
    assert_eq!(open, dec("-1500"), "the payable stays open");
    assert!(!reconciled, "nothing matched the payable");

    // Every journal item stays in the company of its own document.
    for (move_id, expected) in [(sale_id, alpha), (bill_id, beta)] {
        let companies: Vec<i64> = tx
            .query(
                "SELECT DISTINCT company_id::int8 FROM account_move_line WHERE move_id = $1",
                &[&move_id],
            )
            .await
            .unwrap()
            .iter()
            .map(|row| row.get(0))
            .collect();
        assert_eq!(companies, vec![expected]);
    }
    tx.commit().await.unwrap();
    drop(tx);
    // Record rules name the user, so the scoped caller needs a row of its own.
    h.db()
        .client()
        .await
        .unwrap()
        .execute(
            "INSERT INTO res_users (id, name, login, active, share) \
             VALUES (2, 'Accountant', 'accountant', true, false)",
            &[],
        )
        .await
        .unwrap();

    // Each company sees only its own side: the caller's allowed company confines the search, and
    // a foreign id cannot be read.
    let by_id = Domain::condition(
        "id",
        Operator::In,
        domain::Value::List(vec![
            domain::Value::Int(sale_id),
            domain::Value::Int(bill_id),
        ]),
    )
    .unwrap();
    for (allowed, own, foreign) in [(alpha, sale_id, bill_id), (beta, bill_id, sale_id)] {
        let mut scoped = h
            .orm()
            .begin_opts(
                BeginOptions::new(UserId::new(2).unwrap()).context(Context::from_pairs([(
                    "allowed_company_ids",
                    Value::list([Value::Int(allowed)]),
                )])),
            )
            .await
            .unwrap();
        let visible = scoped
            .env()
            .records("account.move")
            .unwrap()
            .search(&mut scoped, &by_id)
            .await
            .unwrap();
        assert_eq!(BTreeSet::from_iter(visible.ids()), BTreeSet::from([own]));
        let error = scoped
            .env()
            .records("account.move")
            .unwrap()
            .browse([foreign])
            .unwrap()
            .read(&mut scoped, &["name"])
            .await
            .unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Access, "{error}");
        scoped.rollback().await.unwrap();
        drop(scoped);
    }
    h.cleanup().await.unwrap();
}
