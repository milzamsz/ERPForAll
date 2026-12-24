// SPDX-License-Identifier: MIT OR Apache-2.0
//! Taxes with an exchange rate of their own: a rupiah company that invoices in dollars books its
//! VAT at the weekly tax rate, and everything else at the rate of its books.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "tests"
)]

use erp_addon_account::invoice::sync_lines;
use erp_addon_account::locking::{LockField, LockPatch, change_lock_dates};
use erp_addon_account::reconcile::reconcile_lines;
use erp_sdk::prelude::*;
use erp_sdk::{BeginOptions, Command, OperationIdentity, SUPERUSER_ID};
use erp_testkit::Harness;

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

/// A day of 2026.
fn on(month: u32, day: u32) -> Date {
    Date::from_ymd(2026, month, day).unwrap()
}

struct Books {
    company: i64,
    home: i64,
    foreign: i64,
    sale: i64,
    purchase: i64,
    general: i64,
    bank: i64,
    receivable: i64,
    vat_out: i64,
    vat_in: i64,
    gain: i64,
    sale_vat: i64,
    purchase_vat: i64,
    exempt: i64,
    partner: i64,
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

async fn begin(h: &Harness) -> Transaction {
    h.orm()
        .begin_opts(
            BeginOptions::new(SUPERUSER_ID)
                .operation_identity(OperationIdentity::generate().unwrap()),
        )
        .await
        .unwrap()
}

async fn create(tx: &mut Transaction, company: i64, model: &str, vals: RawVals) -> i64 {
    tx.env()
        .with_company(company)
        .unwrap()
        .records(model)
        .unwrap()
        .create(tx, vec![vals])
        .await
        .unwrap()
        .ids()[0]
}

async fn account(tx: &mut Transaction, company: i64, code: &str, kind: &str) -> i64 {
    create(
        tx,
        company,
        "account.account",
        RawVals::new()
            .set_cell("name", text(code))
            .set_cell("code", text(code))
            .set_cell("account_type", text(kind)),
    )
    .await
}

async fn journal(tx: &mut Transaction, company: i64, code: &str, kind: &str, default: i64) -> i64 {
    tx.query(
        "INSERT INTO account_journal (name, code, active, type, company_id, sequence, \
         refund_sequence, payment_sequence, sequence_reset, sequence_padding, color, \
         show_on_dashboard, default_account_id) \
         VALUES (jsonb_build_object('en_US', $2::text), $2::text, true, $3::text, $1, 10, \
         false, false, 'month', 4, 0, true, $4) RETURNING id::int8",
        &[&company, &code, &kind, &default],
    )
    .await
    .unwrap()[0]
        .get(0)
}

/// A percent tax with `parts` of (factor, account) for invoices and credit notes.
async fn tax(
    tx: &mut Transaction,
    company: i64,
    (name, kind, amount): (&str, &str, &str),
    own_rate: bool,
    parts: &[(&str, i64)],
) -> i64 {
    let known = tx
        .query("SELECT id::int8 FROM res_country ORDER BY id LIMIT 1", &[])
        .await
        .unwrap();
    let country: i64 = match known.first() {
        Some(row) => row.get(0),
        None => {
            create(
                tx,
                company,
                "res.country",
                RawVals::new()
                    .set_cell("name", text("Testland"))
                    .set_cell("code", text("TL")),
            )
            .await
        }
    };
    let group: i64 = tx
        .query(
            "INSERT INTO account_tax_group (name, sequence, company_id) \
             VALUES (jsonb_build_object('en_US', 'VAT'), 10, $1) RETURNING id::int8",
            &[&company],
        )
        .await
        .unwrap()[0]
        .get(0);
    let id: i64 = tx
        .query(
            "INSERT INTO account_tax (name, type_tax_use, amount_type, active, company_id, \
             root_company_id, sequence, amount, include_base_amount, is_base_affected, \
             tax_group_id, country_id, repartition_serial, analytic, exchange_rate) \
             VALUES (jsonb_build_object('en_US', $2::text), $3::text, 'percent', true, $1, $1, 1, \
             $4::text::numeric, false, true, $5, $6, 0, false, $7::text) RETURNING id::int8",
            &[
                &company,
                &name,
                &kind,
                &amount,
                &group,
                &country,
                &(if own_rate { "tax" } else { "document" }),
            ],
        )
        .await
        .unwrap()[0]
        .get(0);
    for document in ["invoice", "refund"] {
        tx.query(
            "INSERT INTO account_tax_repartition_line (factor_percent, repartition_type, \
             document_type, tax_id, company_id, sequence, use_in_tax_closing) \
             VALUES (100, 'base', $3::text, $1, $2, 1, false)",
            &[&id, &company, &document],
        )
        .await
        .unwrap();
        for (index, (factor, account)) in parts.iter().enumerate() {
            tx.query(
                "INSERT INTO account_tax_repartition_line (factor_percent, repartition_type, \
                 document_type, account_id, tax_id, company_id, sequence, use_in_tax_closing) \
                 VALUES ($4::text::numeric, 'tax', $3::text, $5, $1, $2, $6, true)",
                &[
                    &id,
                    &company,
                    &document,
                    factor,
                    account,
                    &(i32::try_from(index).unwrap() + 2),
                ],
            )
            .await
            .unwrap();
        }
    }
    id
}

/// Enters `idr` rupiah for one dollar from `date`, the way official rates are published.
async fn rate(tx: &mut Transaction, b: &Books, kind: &str, date: Date, idr: &str) -> i64 {
    let kind: i64 = tx
        .query(
            "SELECT id::int8 FROM res_currency_rate_type WHERE code = $1",
            &[&kind],
        )
        .await
        .unwrap()[0]
        .get(0);
    for (currency, inverse) in [(b.home, Decimal::ONE), (b.foreign, dec(idr))] {
        let known = tx
            .query(
                "SELECT 1 FROM res_currency_rate WHERE currency_id = $1 AND rate_type_id = $2",
                &[&currency, &kind],
            )
            .await
            .unwrap();
        // the rupiah is worth one rupiah at any time
        if currency == b.home && !known.is_empty() {
            continue;
        }
        let day = if currency == b.home { on(1, 1) } else { date };
        let mut vals = RawVals::new()
            .set_cell("name", Cell::Date(day))
            .set_cell("currency_id", Cell::Id(currency))
            .set_cell("company_id", Cell::Id(b.company))
            .set_cell("rate_type_id", Cell::Id(kind))
            .set_cell("inverse_rate", Cell::Decimal(inverse));
        if currency == b.home {
            vals = vals.set_cell("valid_until", Cell::Date(on(12, 31)));
        }
        create(tx, b.company, "res.currency.rate", vals).await;
    }
    tx.query(
        "SELECT id::int8 FROM res_currency_rate \
         WHERE currency_id = $1 AND rate_type_id = $2 AND name = $3",
        &[&b.foreign, &kind, &date],
    )
    .await
    .unwrap()[0]
        .get(0)
}

/// Books in rupiah: spot 16,500 in July and 17,000 from August; tax rates of 16,300, 16,400 and
/// 16,500 for the weeks from 1, 8 and 15 July, and 16,900 for the week from 1 August.
async fn books(tx: &mut Transaction) -> Books {
    posting_groups::seed(tx, false).await;
    let home: i64 = tx
        .query(
            "INSERT INTO res_currency (name, symbol, rounding, active) \
             VALUES ('IDR', 'Rp', 0.01, true) RETURNING id::int8",
            &[],
        )
        .await
        .unwrap()[0]
        .get(0);
    let foreign = erp_testkit::fixtures::seed_currency_in(tx).await.unwrap();
    tx.execute("UPDATE res_currency SET decimal_places = 2", &[])
        .await
        .unwrap();
    for (code, fallback, validity) in [("spot", true, 0), ("closing", false, 0), ("tax", false, 7)]
    {
        tx.execute(
            "INSERT INTO res_currency_rate_type \
                 (code, name, date_rule, later_fallback, active, validity_days) \
             SELECT $1::text, $1::text, 'on_or_before', $2, true, $3 \
             WHERE NOT EXISTS (SELECT 1 FROM res_currency_rate_type WHERE code = $1::text)",
            &[&code, &fallback, &validity],
        )
        .await
        .unwrap();
    }
    let company = tx
        .env()
        .records("res.company")
        .unwrap()
        .create(
            tx,
            vec![
                RawVals::new()
                    .set_cell("name", text("Rupiah books"))
                    .set_cell("currency_id", Cell::Id(home)),
            ],
        )
        .await
        .unwrap()
        .ids()[0];
    let bank = account(tx, company, "1010", "asset_cash").await;
    let income = account(tx, company, "4000", "income").await;
    let expense = account(tx, company, "5000", "expense").await;
    let gain = account(tx, company, "7100", "income_other").await;
    let loss = account(tx, company, "7200", "expense").await;
    let vat_out = account(tx, company, "2500", "liability_current").await;
    let vat_in = account(tx, company, "1300", "asset_current").await;
    let general = journal(tx, company, "GEN", "general", bank).await;
    let partner = create(
        tx,
        company,
        "res.partner",
        RawVals::new().set_cell("name", text("Partner")),
    )
    .await;
    let b = Books {
        company,
        home,
        foreign,
        sale: journal(tx, company, "INV", "sale", income).await,
        purchase: journal(tx, company, "BILL", "purchase", expense).await,
        general,
        bank,
        receivable: account(tx, company, "1100", "asset_receivable").await,
        vat_out,
        vat_in,
        gain,
        sale_vat: tax(
            tx,
            company,
            ("VAT", "sale", "11"),
            true,
            &[("100", vat_out)],
        )
        .await,
        purchase_vat: tax(
            tx,
            company,
            ("VAT in", "purchase", "11"),
            true,
            &[("100", vat_in)],
        )
        .await,
        exempt: tax(
            tx,
            company,
            ("Exempt", "sale", "0"),
            true,
            &[("100", vat_out)],
        )
        .await,
        partner,
    };
    account(tx, company, "2100", "liability_payable").await;
    tx.execute(
        "UPDATE account_tax SET statutory_rate = 12 WHERE id = $1",
        &[&b.sale_vat],
    )
    .await
    .unwrap();
    tx.env()
        .records("res.company")
        .unwrap()
        .browse([company])
        .unwrap()
        .write(
            tx,
            RawVals::new()
                .set_cell("currency_exchange_journal_id", Cell::Id(general))
                .set_cell("income_currency_exchange_account_id", Cell::Id(gain))
                .set_cell("expense_currency_exchange_account_id", Cell::Id(loss)),
        )
        .await
        .unwrap();
    for (kind, date, idr) in [
        ("spot", on(7, 1), "16500"),
        ("spot", on(8, 1), "17000"),
        ("tax", on(7, 1), "16300"),
        ("tax", on(7, 8), "16400"),
        ("tax", on(7, 15), "16500"),
        ("tax", on(8, 1), "16900"),
    ] {
        rate(tx, &b, kind, date, idr).await;
    }
    b
}

fn env(tx: &Transaction, b: &Books) -> Env {
    tx.env().with_company(b.company).unwrap()
}

fn line(name: &str, price: &str, taxes: &[i64]) -> Command {
    let taxes = taxes
        .iter()
        .map(|id| RecId::from_real(*id).unwrap())
        .collect();
    Command::create(
        RawVals::new()
            .set_cell("name", text(name))
            .set_cell("quantity", Cell::Decimal(Decimal::ONE))
            .set_cell("price_unit", Cell::Decimal(dec(price)))
            .set_commands("tax_ids", vec![Command::Set(taxes)]),
    )
}

/// A draft in dollars, or in `currency`.
async fn draft_in(
    tx: &mut Transaction,
    b: &Books,
    kind: &str,
    currency: i64,
    date: Date,
    lines: Vec<Command>,
) -> Records {
    let journal = if kind.starts_with("out") {
        b.sale
    } else {
        b.purchase
    };
    let draft = env(tx, b)
        .records("account.move")
        .unwrap()
        .create(
            tx,
            vec![
                RawVals::new()
                    .set_cell("move_type", text(kind))
                    .set_cell("journal_id", Cell::Id(journal))
                    .set_cell("currency_id", Cell::Id(currency))
                    .set_cell("partner_id", Cell::Id(b.partner))
                    .set_cell("invoice_date", Cell::Date(date))
                    .set_commands("invoice_line_ids", lines),
            ],
        )
        .await
        .unwrap();
    tx.flush().await.unwrap();
    draft
}

async fn draft(
    tx: &mut Transaction,
    b: &Books,
    kind: &str,
    date: Date,
    lines: Vec<Command>,
) -> Records {
    draft_in(tx, b, kind, b.foreign, date, lines).await
}

async fn post(tx: &mut Transaction, document: &Records) -> Result<()> {
    let document = document.clone();
    tx.savepoint(async |tx| document.call::<(), ()>(tx, "action_post", ()).await)
        .await
}

/// (kind, amount in currency, balance) of every journal item, by kind and amount.
async fn items(tx: &mut Transaction, document: &Records) -> Vec<(String, Decimal, Decimal)> {
    tx.flush().await.unwrap();
    tx.query(
        "SELECT display_type::text, COALESCE(amount_currency, 0), COALESCE(balance, 0) \
         FROM account_move_line \
         WHERE move_id = $1 ORDER BY 1, 2, 3",
        &[&document.ids()[0]],
    )
    .await
    .unwrap()
    .iter()
    .map(|row| {
        (
            row.get(0),
            row.get::<_, Decimal>(1).normalize(),
            row.get::<_, Decimal>(2).normalize(),
        )
    })
    .collect()
}

fn listed<const N: usize>(rows: [(&str, &str, &str); N]) -> Vec<(String, Decimal, Decimal)> {
    rows.into_iter()
        .map(|(kind, amount, balance)| (kind.to_owned(), dec(amount), dec(balance)))
        .collect()
}

/// (rate, converted price, tax base, tax) of every stored tax of `document`.
async fn stored(tx: &mut Transaction, document: &Records) -> Vec<[Decimal; 4]> {
    tx.query(
        "SELECT rate, converted_price, tax_base, tax_amount FROM account_move_tax_amount \
         WHERE move_id = $1 ORDER BY tax_id",
        &[&document.ids()[0]],
    )
    .await
    .unwrap()
    .iter()
    .map(|row| [0, 1, 2, 3].map(|index| row.get::<_, Decimal>(index).normalize()))
    .collect()
}

async fn note(tx: &mut Transaction, document: &Records) -> String {
    match document.cell(tx, "tax_rate_note").await.unwrap() {
        Cell::Str(note) => note.to_string(),
        _ => String::new(),
    }
}

async fn write(tx: &mut Transaction, document: &Records, field: &'static str, value: Cell) {
    document
        .write(tx, RawVals::new().set_cell(field, value))
        .await
        .unwrap();
    tx.flush().await.unwrap();
}

#[tokio::test]
async fn vat_takes_the_tax_rate_and_the_receivable_keeps_the_rate_of_the_books() {
    let h = harness().await;
    let mut tx = begin(&h).await;
    let b = books(&mut tx).await;
    let sale = draft(
        &mut tx,
        &b,
        "out_invoice",
        on(7, 3),
        vec![line("Service", "1000", &[b.sale_vat])],
    )
    .await;
    let wanted = listed([
        ("payment_term", "1110", "18315000"),
        ("product", "-1000", "-16500000"),
        ("tax", "-110", "-1793000"),
        ("tax_exchange", "0", "-22000"),
    ]);
    assert_eq!(items(&mut tx, &sale).await, wanted);
    post(&mut tx, &sale).await.unwrap();
    assert_eq!(items(&mut tx, &sale).await, wanted);
    // 11/12 of the converted price is the base of a tax of 12%
    assert_eq!(
        stored(&mut tx, &sale).await,
        [["16300", "16300000", "14941666.67", "1793000"].map(dec)]
    );
    let account: i64 = tx
        .query(
            "SELECT account_id::int8 FROM account_move_line \
             WHERE move_id = $1 AND display_type = 'tax_exchange'",
            &[&sale.ids()[0]],
        )
        .await
        .unwrap()[0]
        .get(0);
    assert_eq!(account, b.gain);
    assert_eq!(
        sale.cell(&mut tx, "tax_date").await.unwrap(),
        Cell::Date(on(7, 3)),
        "posting keeps the day that gave the rate"
    );

    let bill = draft(
        &mut tx,
        &b,
        "in_invoice",
        on(7, 3),
        vec![line("Service", "1000", &[b.purchase_vat])],
    )
    .await;
    post(&mut tx, &bill).await.unwrap();
    assert_eq!(
        items(&mut tx, &bill).await,
        listed([
            ("payment_term", "-1110", "-18315000"),
            ("product", "1000", "16500000"),
            ("tax", "110", "1793000"),
            ("tax_exchange", "0", "22000"),
        ])
    );
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}

#[tokio::test]
async fn a_tax_at_the_rate_of_the_document_and_a_home_invoice_stay_as_they_are() {
    let h = harness().await;
    let mut tx = begin(&h).await;
    let b = books(&mut tx).await;
    let plain = tax(
        &mut tx,
        b.company,
        ("Plain", "sale", "10"),
        false,
        &[("100", b.vat_out)],
    )
    .await;
    let sale = draft(
        &mut tx,
        &b,
        "out_invoice",
        on(7, 3),
        vec![line("Service", "1000", &[plain])],
    )
    .await;
    post(&mut tx, &sale).await.unwrap();
    assert_eq!(
        items(&mut tx, &sale).await,
        listed([
            ("payment_term", "1100", "18150000"),
            ("product", "-1000", "-16500000"),
            ("tax", "-100", "-1650000"),
        ])
    );
    assert!(stored(&mut tx, &sale).await.is_empty());

    // both kinds on one line
    let mixed = draft(
        &mut tx,
        &b,
        "out_invoice",
        on(7, 3),
        vec![line("Service", "1000", &[plain, b.sale_vat])],
    )
    .await;
    assert_eq!(
        items(&mut tx, &mixed).await,
        listed([
            ("payment_term", "1210", "19965000"),
            ("product", "-1000", "-16500000"),
            ("tax", "-110", "-1793000"),
            ("tax", "-100", "-1650000"),
            ("tax_exchange", "0", "-22000"),
        ])
    );

    // an invoice in rupiah needs no rate and is on the list by tax date all the same
    let home = draft_in(
        &mut tx,
        &b,
        "out_invoice",
        b.home,
        on(3, 1),
        vec![line("Service", "1200", &[b.sale_vat])],
    )
    .await;
    post(&mut tx, &home).await.unwrap();
    assert_eq!(
        items(&mut tx, &home).await,
        listed([
            ("payment_term", "1332", "1332"),
            ("product", "-1200", "-1200"),
            ("tax", "-132", "-132"),
        ])
    );
    assert_eq!(
        stored(&mut tx, &home).await,
        [["1", "1200", "1100", "132"].map(dec)]
    );
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}

/// A weekly rate is used up to its last day. After it the draft says what is missing, and nothing
/// stands in for it when the document posts.
#[tokio::test]
async fn an_expired_or_missing_rate_stops_the_posting() {
    let h = harness().await;
    let mut tx = begin(&h).await;
    let b = books(&mut tx).await;
    let lines = || vec![line("Service", "1000", &[b.sale_vat])];
    let last_day = draft(&mut tx, &b, "out_invoice", on(7, 21), lines()).await;
    assert_eq!(
        items(&mut tx, &last_day).await[2],
        ("tax".to_owned(), dec("-110"), dec("-1815000"))
    );
    post(&mut tx, &last_day).await.unwrap();

    let late = draft(&mut tx, &b, "out_invoice", on(7, 22), lines()).await;
    let missing = note(&mut tx, &late).await;
    assert!(
        missing.contains("2026-07-21") && missing.contains("2026-07-22"),
        "{missing}"
    );
    assert_eq!(items(&mut tx, &late).await.len(), 3);
    let refused = post(&mut tx, &late).await.unwrap_err().to_string();
    assert_eq!(refused, missing);
    // the decree extends the rate
    tx.execute(
        "UPDATE res_currency_rate SET valid_until = $1 WHERE name = $2 AND currency_id = $3 \
         AND rate_type_id = (SELECT id FROM res_currency_rate_type WHERE code = 'tax')",
        &[&on(7, 31), &on(7, 15), &b.foreign],
    )
    .await
    .unwrap();
    post(&mut tx, &late).await.unwrap();
    assert_eq!(note(&mut tx, &late).await, "");

    let early = draft(&mut tx, &b, "out_invoice", on(6, 1), lines()).await;
    let refused = post(&mut tx, &early).await.unwrap_err().to_string();
    assert!(refused.contains("2026-06-01"), "{refused}");
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}

/// The tax date alone gives the rate. A draft follows it without a trace of the rate before.
#[tokio::test]
async fn a_draft_follows_its_tax_date() {
    let h = harness().await;
    let mut tx = begin(&h).await;
    let b = books(&mut tx).await;
    let sale = draft(
        &mut tx,
        &b,
        "out_invoice",
        on(7, 3),
        vec![line("Service", "1000", &[b.sale_vat])],
    )
    .await;
    for (date, tax, difference) in [
        (on(7, 8), "-1804000", Some("-11000")),
        (on(7, 15), "-1815000", None),
        (on(7, 7), "-1793000", Some("-22000")),
    ] {
        write(&mut tx, &sale, "tax_date", Cell::Date(date)).await;
        let mut wanted = listed([
            ("payment_term", "1110", "18315000"),
            ("product", "-1000", "-16500000"),
            ("tax", "-110", tax),
        ]);
        if let Some(difference) = difference {
            wanted.extend(listed([("tax_exchange", "0", difference)]));
        }
        assert_eq!(items(&mut tx, &sale).await, wanted, "{date}");
        let ids = |rows: Vec<erp_sdk::Row>| -> Vec<i64> { rows.iter().map(|r| r.get(0)).collect() };
        let sql = "SELECT id::int8 FROM account_move_line WHERE move_id = $1 \
                   UNION ALL SELECT id::int8 FROM account_move_tax_amount WHERE move_id = $1";
        let before = ids(tx.query(sql, &[&sale.ids()[0]]).await.unwrap());
        let env = env(&tx, &b);
        sync_lines(&mut tx, &env, &sale.ids()).await.unwrap();
        tx.flush().await.unwrap();
        assert_eq!(items(&mut tx, &sale).await, wanted, "{date}, again");
        let after = ids(tx.query(sql, &[&sale.ids()[0]]).await.unwrap());
        assert_eq!(before, after, "nothing is written again");
    }

    // the tax goes back to the rate of the document
    env(&tx, &b)
        .records("account.tax")
        .unwrap()
        .browse([b.sale_vat])
        .unwrap()
        .write_base(
            &mut tx,
            RawVals::new().set_cell("exchange_rate", text("document")),
        )
        .await
        .unwrap();
    let env = env(&tx, &b);
    sync_lines(&mut tx, &env, &sale.ids()).await.unwrap();
    assert_eq!(
        items(&mut tx, &sale).await,
        listed([
            ("payment_term", "1110", "18315000"),
            ("product", "-1000", "-16500000"),
            ("tax", "-110", "-1815000"),
        ])
    );
    assert!(stored(&mut tx, &sale).await.is_empty());
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}

/// The tax is calculated from the converted price, not from the rounded tax in dollars, and each
/// tax has a base of its own.
#[tokio::test]
async fn the_tax_comes_from_the_converted_price() {
    let h = harness().await;
    let mut tx = begin(&h).await;
    let b = books(&mut tx).await;
    let sale = draft(
        &mut tx,
        &b,
        "out_invoice",
        on(7, 3),
        vec![line("Service", "1000.04", &[b.sale_vat])],
    )
    .await;
    assert_eq!(
        items(&mut tx, &sale).await,
        listed([
            ("payment_term", "1110.04", "18315660"),
            ("product", "-1000.04", "-16500660"),
            ("tax", "-110", "-1793071.72"),
            ("tax_exchange", "0", "-21928.28"),
        ])
    );

    let two = draft(
        &mut tx,
        &b,
        "out_invoice",
        on(7, 3),
        vec![
            line("Taxed", "600", &[b.sale_vat]),
            line("Exempt", "400", &[b.exempt]),
        ],
    )
    .await;
    assert_eq!(
        stored(&mut tx, &two).await,
        [
            ["16300", "9780000", "8965000", "1075800"].map(dec),
            ["16300", "6520000", "6520000", "0"].map(dec),
        ]
    );

    // a price with the tax in it
    tx.execute(
        "UPDATE account_tax SET price_include_override = 'tax_included' WHERE id = $1",
        &[&b.purchase_vat],
    )
    .await
    .unwrap();
    tx.invalidate_model("account.tax", None).await.unwrap();
    let bill = draft(
        &mut tx,
        &b,
        "in_invoice",
        on(7, 3),
        vec![line("Service", "1110", &[b.purchase_vat])],
    )
    .await;
    assert_eq!(
        items(&mut tx, &bill).await,
        listed([
            ("payment_term", "-1110", "-18315000"),
            ("product", "1000", "16500000"),
            ("tax", "110", "1793000"),
            ("tax_exchange", "0", "22000"),
        ])
    );
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}

/// A tax the buyer owes itself is on both sides at one rate, so there is no difference.
#[tokio::test]
async fn a_self_assessed_tax_has_no_difference() {
    let h = harness().await;
    let mut tx = begin(&h).await;
    let b = books(&mut tx).await;
    let own = tax(
        &mut tx,
        b.company,
        ("Self", "purchase", "11"),
        true,
        &[("100", b.vat_in), ("-100", b.vat_out)],
    )
    .await;
    let bill = draft(
        &mut tx,
        &b,
        "in_invoice",
        on(7, 3),
        vec![line("Service", "1000", &[own])],
    )
    .await;
    post(&mut tx, &bill).await.unwrap();
    assert_eq!(
        items(&mut tx, &bill).await,
        listed([
            ("payment_term", "-1000", "-16500000"),
            ("product", "1000", "16500000"),
            ("tax", "-110", "-1793000"),
            ("tax", "110", "1793000"),
        ])
    );
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}

/// The difference is known before the instalments, so each of them keeps the rate of the books,
/// and the payment realises only what the receivable lost or won.
#[tokio::test]
async fn instalments_and_payments_do_not_see_the_tax_rate() {
    let h = harness().await;
    let mut tx = begin(&h).await;
    let b = books(&mut tx).await;
    let half = |days: i32| {
        Command::create(
            RawVals::new()
                .set_cell("value", text("percent"))
                .set_cell("value_amount", Cell::Decimal(dec("50")))
                .set_cell("nb_days", Cell::Int(days)),
        )
    };
    let term = create(
        &mut tx,
        b.company,
        "account.payment.term",
        RawVals::new()
            .set_cell("name", text("Two halves"))
            .set_commands("line_ids", vec![half(0), half(30)]),
    )
    .await;
    let sale = draft(
        &mut tx,
        &b,
        "out_invoice",
        on(7, 3),
        vec![line("Service", "1000", &[b.sale_vat])],
    )
    .await;
    write(&mut tx, &sale, "invoice_payment_term_id", Cell::Id(term)).await;
    post(&mut tx, &sale).await.unwrap();
    assert_eq!(
        items(&mut tx, &sale).await[..2],
        listed([
            ("payment_term", "555", "9157500"),
            ("payment_term", "555", "9157500"),
        ])
    );

    let side = |account: i64, amount: &str, balance: &str| {
        Command::create(
            RawVals::new()
                .set_cell("account_id", Cell::Id(account))
                .set_cell("name", text("Payment"))
                .set_cell("partner_id", Cell::Id(b.partner))
                .set_cell("currency_id", Cell::Id(b.foreign))
                .set_cell("amount_currency", Cell::Decimal(dec(amount)))
                .set_cell("balance", Cell::Decimal(dec(balance))),
        )
    };
    let paid = create(
        &mut tx,
        b.company,
        "account.move",
        RawVals::new()
            .set_cell("move_type", text("entry"))
            .set_cell("journal_id", Cell::Id(b.general))
            .set_cell("currency_id", Cell::Id(b.foreign))
            .set_cell("date", Cell::Date(on(8, 3)))
            .set_commands(
                "line_ids",
                vec![
                    side(b.bank, "1110", "18537000"),
                    side(b.receivable, "-1110", "-18537000"),
                ],
            ),
    )
    .await;
    let paid = env(&tx, &b)
        .records("account.move")
        .unwrap()
        .browse([paid])
        .unwrap();
    post(&mut tx, &paid).await.unwrap();
    let open: Vec<i64> = tx
        .query(
            "SELECT id::int8 FROM account_move_line WHERE account_id = $1 AND parent_state = 'posted'",
            &[&b.receivable],
        )
        .await
        .unwrap()
        .iter()
        .map(|row| row.get(0))
        .collect();
    let open = env(&tx, &b)
        .records("account.move.line")
        .unwrap()
        .browse(open)
        .unwrap();
    reconcile_lines(&mut tx, &open).await.unwrap();
    // 1,110 dollars from 16,500 to 16,700, next to the 22,000 of the tax
    for (account, wanted) in [
        (b.gain, "-244000"),
        (b.vat_out, "-1793000"),
        (b.receivable, "0"),
    ] {
        let balance: Decimal = tx
            .query(
                "SELECT COALESCE(SUM(balance), 0) FROM account_move_line \
                 WHERE account_id = $1 AND parent_state = 'posted'",
                &[&account],
            )
            .await
            .unwrap()[0]
            .get(0);
        assert_eq!(balance, dec(wanted));
    }
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}

async fn credit(tx: &mut Transaction, b: &Books, document: &Records, date: Date) -> Records {
    let wizard = create(
        tx,
        b.company,
        "account.move.reversal",
        RawVals::new()
            .set_cell("move_id", Cell::Id(document.ids()[0]))
            .set_cell("refund_method", text("refund"))
            .set_cell("date", Cell::Date(date)),
    )
    .await;
    let _: Value = env(tx, b)
        .records("account.move.reversal")
        .unwrap()
        .browse([wizard])
        .unwrap()
        .call(tx, "reverse_moves", ())
        .await
        .unwrap();
    let id: i64 = tx
        .query(
            "SELECT max(id)::int8 FROM account_move WHERE company_id = $1",
            &[&b.company],
        )
        .await
        .unwrap()[0]
        .get(0);
    env(tx, b)
        .records("account.move")
        .unwrap()
        .browse([id])
        .unwrap()
}

/// A credit note gives back the tax at the rate of its original and the difference anew, at any
/// rate of the books.
#[tokio::test]
async fn a_credit_note_gives_back_the_tax_of_its_original() {
    let h = harness().await;
    let mut tx = begin(&h).await;
    let b = books(&mut tx).await;
    let sale = draft(
        &mut tx,
        &b,
        "out_invoice",
        on(7, 3),
        vec![line("Service", "1000", &[b.sale_vat])],
    )
    .await;
    post(&mut tx, &sale).await.unwrap();
    // no tax rate is valid on that day, and none is needed
    let credit = credit(&mut tx, &b, &sale, on(8, 20)).await;
    post(&mut tx, &credit).await.unwrap();
    assert_eq!(
        items(&mut tx, &credit).await,
        listed([
            ("payment_term", "-1110", "-18870000"),
            ("product", "1000", "17000000"),
            ("tax", "110", "1793000"),
            ("tax_exchange", "0", "77000"),
        ])
    );
    assert_eq!(
        stored(&mut tx, &credit).await,
        [["16300", "-16300000", "-14941666.67", "-1793000"].map(dec)]
    );
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}

/// Credit notes in parts leave nothing of the original tax, and one for an exempt line gives back
/// no tax.
#[tokio::test]
async fn partial_credit_notes_give_back_the_exact_tax() {
    let h = harness().await;
    let mut tx = begin(&h).await;
    let b = books(&mut tx).await;
    let sale = draft(
        &mut tx,
        &b,
        "out_invoice",
        on(7, 3),
        vec![
            line("Taxed", "1000.04", &[b.sale_vat]),
            line("Exempt", "400", &[b.exempt]),
        ],
    )
    .await;
    post(&mut tx, &sale).await.unwrap();
    let original = stored(&mut tx, &sale).await;
    let mut left = original.clone();
    for parts in [
        [("Taxed", None), ("Exempt", Some("1"))],
        [("Taxed", Some("0.3")), ("Exempt", None)],
        [("Taxed", Some("0.7")), ("Exempt", None)],
    ] {
        let credit = credit(&mut tx, &b, &sale, on(8, 20)).await;
        for (name, quantity) in parts {
            let id: Vec<i64> = tx
                .query(
                    "SELECT id::int8 FROM account_move_line \
                     WHERE move_id = $1 AND name = $2 AND display_type = 'product'",
                    &[&credit.ids()[0], &name],
                )
                .await
                .unwrap()
                .iter()
                .map(|row| row.get(0))
                .collect();
            if id.is_empty() {
                continue; // the exempt line is credited already
            }
            let id = RecId::from_real(id[0]).unwrap();
            let command = match quantity {
                Some(quantity) => Command::update(
                    id,
                    RawVals::new().set_cell("quantity", Cell::Decimal(dec(quantity))),
                ),
                None => Command::delete(id),
            };
            credit
                .write(
                    &mut tx,
                    RawVals::new().set_commands("invoice_line_ids", vec![command]),
                )
                .await
                .unwrap();
        }
        post(&mut tx, &credit).await.unwrap();
        let back = stored(&mut tx, &credit).await;
        if parts[0].1.is_none() {
            assert_eq!(back.len(), 1);
            assert_eq!(back[0][3], Decimal::ZERO, "no tax for the exempt line");
            left.remove(1);
        } else {
            for index in 1..4 {
                left[0][index] += back[0][index];
            }
        }
    }
    assert_eq!(left[0][1], Decimal::ZERO, "the price");
    assert_eq!(left[0][3], Decimal::ZERO, "the tax");
    let balance: Decimal = tx
        .query(
            "SELECT COALESCE(SUM(balance), 0) FROM account_move_line \
             WHERE account_id = $1 AND parent_state = 'posted'",
            &[&b.vat_out],
        )
        .await
        .unwrap()[0]
        .get(0);
    assert_eq!(balance, Decimal::ZERO, "nothing stays on the tax account");
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}

/// The posted balance of `account`.
async fn balance(tx: &mut Transaction, account: i64) -> Decimal {
    tx.query(
        "SELECT COALESCE(SUM(balance), 0) FROM account_move_line \
         WHERE account_id = $1 AND parent_state = 'posted'",
        &[&account],
    )
    .await
    .unwrap()[0]
        .get::<_, Decimal>(0)
        .normalize()
}

/// Small amounts: a tax that rounds to nothing in dollars is still owed in rupiah, and one that
/// rounds up in dollars is not given back twice.
#[tokio::test]
async fn small_amounts_keep_their_tax_in_company_currency() {
    let h = harness().await;
    let mut tx = begin(&h).await;
    let b = books(&mut tx).await;
    let tiny = draft(
        &mut tx,
        &b,
        "out_invoice",
        on(7, 3),
        vec![line("Tiny", "0.04", &[b.sale_vat])],
    )
    .await;
    post(&mut tx, &tiny).await.unwrap();
    assert_eq!(
        items(&mut tx, &tiny).await,
        listed([
            ("payment_term", "0.04", "660"),
            ("product", "-0.04", "-660"),
            ("tax", "0", "-71.72"),
            ("tax_exchange", "0", "71.72"),
        ])
    );

    // two halves in one batch: neither sees the other as posted
    let sale = draft(
        &mut tx,
        &b,
        "out_invoice",
        on(7, 3),
        vec![line("Service", "1000.05", &[b.sale_vat])],
    )
    .await;
    post(&mut tx, &sale).await.unwrap();
    let before = balance(&mut tx, b.vat_out).await;
    assert_eq!(before, dec("-1793161.37"));
    let mut halves = Vec::new();
    for _ in 0..2 {
        let half = credit(&mut tx, &b, &sale, on(8, 20)).await;
        let id: i64 = tx
            .query(
                "SELECT id::int8 FROM account_move_line \
                 WHERE move_id = $1 AND display_type = 'product'",
                &[&half.ids()[0]],
            )
            .await
            .unwrap()[0]
            .get(0);
        half.write(
            &mut tx,
            RawVals::new().set_commands(
                "invoice_line_ids",
                vec![Command::update(
                    RecId::from_real(id).unwrap(),
                    RawVals::new()
                        .set_cell("quantity", Cell::Decimal(Decimal::ONE))
                        .set_cell(
                            "price_unit",
                            Cell::Decimal(dec(if halves.is_empty() {
                                "500.02"
                            } else {
                                "500.03"
                            })),
                        ),
                )],
            ),
        )
        .await
        .unwrap();
        halves.push(half.ids()[0]);
    }
    let both = env(&tx, &b)
        .records("account.move")
        .unwrap()
        .browse(halves)
        .unwrap();
    // the quantity of the line is credited once in total, so the check on units is met by halves
    tx.execute(
        "UPDATE account_move_line SET quantity = 0.5, price_unit = price_unit * 2 \
         WHERE move_id = ANY($1::int8[]) AND display_type = 'product'",
        &[&both.ids()],
    )
    .await
    .unwrap();
    tx.invalidate_model("account.move.line", None)
        .await
        .unwrap();
    post(&mut tx, &both).await.unwrap();
    assert_eq!(balance(&mut tx, b.vat_out).await, dec("-71.72"));
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}

/// A fixed tax per unit follows the units and their sign, not the price.
#[tokio::test]
async fn a_fixed_tax_follows_the_units() {
    let h = harness().await;
    let mut tx = begin(&h).await;
    let b = books(&mut tx).await;
    let fixed = tax(
        &mut tx,
        b.company,
        ("Levy", "sale", "5"),
        true,
        &[("100", b.vat_out)],
    )
    .await;
    tx.execute(
        "UPDATE account_tax SET amount_type = 'fixed' WHERE id = $1",
        &[&fixed],
    )
    .await
    .unwrap();
    tx.invalidate_model("account.tax", None).await.unwrap();
    let units = |name: &str, quantity: &str, price: &str| {
        Command::create(
            RawVals::new()
                .set_cell("name", text(name))
                .set_cell("quantity", Cell::Decimal(dec(quantity)))
                .set_cell("price_unit", Cell::Decimal(dec(price)))
                .set_commands(
                    "tax_ids",
                    vec![Command::Set(vec![RecId::from_real(fixed).unwrap()])],
                ),
        )
    };
    // two free units taken back next to five sold ones: 25 less 10 dollars of tax
    let mixed = draft(
        &mut tx,
        &b,
        "out_invoice",
        on(7, 3),
        vec![units("Sold", "5", "50"), units("Free", "-2", "0")],
    )
    .await;
    assert_eq!(
        items(&mut tx, &mixed).await,
        listed([
            ("payment_term", "265", "4372500"),
            ("product", "-250", "-4125000"),
            ("product", "0", "0"),
            ("tax", "-15", "-244500"),
            ("tax_exchange", "0", "-3000"),
        ])
    );

    let sale = draft(
        &mut tx,
        &b,
        "out_invoice",
        on(7, 3),
        vec![units("Sold", "2", "50")],
    )
    .await;
    post(&mut tx, &sale).await.unwrap();
    // one unit at the price of both: the whole price, and half of the tax
    let half = credit(&mut tx, &b, &sale, on(8, 20)).await;
    let id: i64 = tx
        .query(
            "SELECT id::int8 FROM account_move_line \
             WHERE move_id = $1 AND display_type = 'product'",
            &[&half.ids()[0]],
        )
        .await
        .unwrap()[0]
        .get(0);
    half.write(
        &mut tx,
        RawVals::new().set_commands(
            "invoice_line_ids",
            vec![Command::update(
                RecId::from_real(id).unwrap(),
                RawVals::new()
                    .set_cell("quantity", Cell::Decimal(Decimal::ONE))
                    .set_cell("price_unit", Cell::Decimal(dec("100"))),
            )],
        ),
    )
    .await
    .unwrap();
    post(&mut tx, &half).await.unwrap();
    assert_eq!(stored(&mut tx, &half).await[0][3], dec("-81500"));
    assert_eq!(balance(&mut tx, b.vat_out).await, dec("-81500"));
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}

/// A credit note with another tax than its original needs a valid rate for that tax. A tax that
/// the original booked at the rate of its books goes back at the rate of the books.
#[tokio::test]
async fn only_the_taxes_of_the_original_need_no_rate_of_their_own() {
    let h = harness().await;
    let mut tx = begin(&h).await;
    let b = books(&mut tx).await;
    let plain = tax(
        &mut tx,
        b.company,
        ("Plain", "sale", "11"),
        false,
        &[("100", b.vat_out)],
    )
    .await;
    let sale = draft(
        &mut tx,
        &b,
        "out_invoice",
        on(7, 3),
        vec![line("Service", "1000", &[plain])],
    )
    .await;
    post(&mut tx, &sale).await.unwrap();
    let other = credit(&mut tx, &b, &sale, on(8, 20)).await;
    let id: i64 = tx
        .query(
            "SELECT id::int8 FROM account_move_line \
             WHERE move_id = $1 AND display_type = 'product'",
            &[&other.ids()[0]],
        )
        .await
        .unwrap()[0]
        .get(0);
    other
        .write(
            &mut tx,
            RawVals::new().set_commands(
                "invoice_line_ids",
                vec![Command::update(
                    RecId::from_real(id).unwrap(),
                    RawVals::new().set_commands(
                        "tax_ids",
                        vec![Command::Set(vec![RecId::from_real(b.sale_vat).unwrap()])],
                    ),
                )],
            ),
        )
        .await
        .unwrap();
    let refused = post(&mut tx, &other).await.unwrap_err().to_string();
    assert!(refused.contains("2026-08-20"), "{refused}");

    // the tax gets a rate of its own after the sale
    tx.execute(
        "UPDATE account_tax SET exchange_rate = 'tax' WHERE id = $1",
        &[&plain],
    )
    .await
    .unwrap();
    tx.invalidate_model("account.tax", None).await.unwrap();
    let same = credit(&mut tx, &b, &sale, on(8, 20)).await;
    post(&mut tx, &same).await.unwrap();
    assert_eq!(
        items(&mut tx, &same).await,
        listed([
            ("payment_term", "-1110", "-18870000"),
            ("product", "1000", "17000000"),
            ("tax", "110", "1870000"),
        ])
    );
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}

/// Gives every product line of `draft` the tax `tax`.
async fn retax(tx: &mut Transaction, draft: &Records, tax: i64) {
    let ids: Vec<i64> = tx
        .query(
            "SELECT id::int8 FROM account_move_line \
             WHERE move_id = $1 AND display_type = 'product'",
            &[&draft.ids()[0]],
        )
        .await
        .unwrap()
        .iter()
        .map(|row| row.get(0))
        .collect();
    let commands = ids
        .into_iter()
        .map(|id| {
            Command::update(
                RecId::from_real(id).unwrap(),
                RawVals::new().set_commands(
                    "tax_ids",
                    vec![Command::Set(vec![RecId::from_real(tax).unwrap()])],
                ),
            )
        })
        .collect::<Vec<_>>();
    draft
        .write(
            tx,
            RawVals::new().set_commands("invoice_line_ids", commands),
        )
        .await
        .unwrap();
}

/// What the tax return of each month holds, by the tax date of the posted documents.
async fn returns(tx: &mut Transaction) -> Vec<(u32, Decimal)> {
    tx.flush().await.unwrap();
    tx.query(
        "SELECT date_part('month', t.tax_date)::int4, SUM(t.tax_amount) \
         FROM account_move_tax_amount t JOIN account_move m ON m.id = t.move_id \
         WHERE m.state = 'posted' GROUP BY 1 ORDER BY 1",
        &[],
    )
    .await
    .unwrap()
    .iter()
    .map(|row| {
        let month: i32 = row.get(0);
        (
            u32::try_from(month).unwrap(),
            row.get::<_, Decimal>(1).normalize(),
        )
    })
    .collect()
}

/// July is reported and locked: a credit note of August takes the rate of July, and belongs on the
/// return of August.
#[tokio::test]
async fn a_credit_note_belongs_to_the_tax_return_of_its_own_month() {
    let h = harness().await;
    let mut tx = begin(&h).await;
    let b = books(&mut tx).await;
    let lines = vec![line("Service", "1000", &[b.sale_vat])];
    let sale = draft(&mut tx, &b, "out_invoice", on(7, 7), lines).await;
    post(&mut tx, &sale).await.unwrap();
    change_lock_dates(
        &mut tx,
        b.company,
        &LockPatch::default().set(LockField::Tax, Some(on(7, 31))),
    )
    .await
    .unwrap();
    let back = credit(&mut tx, &b, &sale, on(8, 20)).await;
    post(&mut tx, &back).await.unwrap();
    assert_eq!(
        returns(&mut tx).await,
        [(7, dec("1793000")), (8, dec("-1793000"))]
    );
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}

/// A bill whose tax belongs to July is posted in August. Once July is locked, it cannot go back to
/// draft either: it would leave the return of July.
#[tokio::test]
async fn a_document_of_a_locked_tax_month_stays_posted() {
    let h = harness().await;
    let mut tx = begin(&h).await;
    let b = books(&mut tx).await;
    tx.execute(
        "UPDATE res_company SET allow_posted_reset = true WHERE id = $1",
        &[&b.company],
    )
    .await
    .unwrap();
    tx.invalidate_model("res.company", None).await.unwrap();
    let mut bills = Vec::new();
    for (tax_date, field) in [
        (on(7, 7), LockField::Tax),
        (on(7, 7), LockField::Hard),
        (on(8, 3), LockField::Tax),
    ] {
        let lines = vec![line("Service", "1000", &[b.purchase_vat])];
        let bill = draft(&mut tx, &b, "in_invoice", on(8, 5), lines).await;
        write(&mut tx, &bill, "tax_date", Cell::Date(tax_date)).await;
        post(&mut tx, &bill).await.unwrap();
        bills.push((bill, field));
    }
    let open = bills.pop().unwrap().0;
    for (bill, field) in bills {
        change_lock_dates(
            &mut tx,
            b.company,
            &LockPatch::default().set(field, Some(on(7, 31))),
        )
        .await
        .unwrap();
        let known = returns(&mut tx).await;
        let refused = tx
            .savepoint(async |tx| bill.call::<(), ()>(tx, "button_draft", ()).await)
            .await
            .unwrap_err()
            .to_string();
        assert!(refused.contains("2026-07-07"), "{refused}");
        assert_eq!(bill.cell(&mut tx, "state").await.unwrap(), text("posted"));
        assert_eq!(returns(&mut tx).await, known);
    }
    open.call::<(), ()>(&mut tx, "button_draft", ())
        .await
        .unwrap();
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}

/// A journal entry has no taxes to report, so an invoice with stored taxes does not become one.
/// Without such a tax the document type changes as before.
#[tokio::test]
async fn an_invoice_with_stored_taxes_does_not_become_a_journal_entry() {
    let h = harness().await;
    let mut tx = begin(&h).await;
    let b = books(&mut tx).await;
    let general: i64 = tx
        .query(
            "SELECT id::int8 FROM account_journal WHERE code = 'GEN' AND company_id = $1",
            &[&b.company],
        )
        .await
        .unwrap()[0]
        .get(0);
    for (tax, refused) in [(vec![b.sale_vat], true), (vec![], false)] {
        let lines = vec![line("Service", "1000", &tax)];
        let sale = draft(&mut tx, &b, "out_invoice", on(7, 7), lines).await;
        let changed = tx
            .savepoint(async |tx| {
                sale.write(
                    tx,
                    RawVals::new()
                        .set_cell("move_type", text("entry"))
                        .set_cell("journal_id", Cell::Id(general)),
                )
                .await
            })
            .await;
        if refused {
            let error = changed.unwrap_err().to_string();
            assert!(error.contains("cannot become a journal"), "{error}");
        } else {
            changed.unwrap();
        }
    }
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}

/// Credits one half of `sale` on 20 August.
async fn credit_half(tx: &mut Transaction, b: &Books, sale: &Records) -> Records {
    let back = credit(tx, b, sale, on(8, 20)).await;
    let item: i64 = tx
        .query(
            "SELECT id::int8 FROM account_move_line \
             WHERE move_id = $1 AND display_type = 'product'",
            &[&back.ids()[0]],
        )
        .await
        .unwrap()[0]
        .get(0);
    let half = RawVals::new().set_cell("quantity", Cell::Decimal(dec("0.5")));
    let command = Command::update(RecId::from_real(item).unwrap(), half);
    back.write(
        tx,
        RawVals::new().set_commands("invoice_line_ids", vec![command]),
    )
    .await
    .unwrap();
    post(tx, &back).await.unwrap();
    back
}

/// The percentage of a tax changes after an invoice. Its credit notes take the new percentage in
/// dollars, as for every tax, and the tax in rupiah follows them, equal for equal halves. What was
/// not given back in dollars stays.
#[tokio::test]
async fn halves_after_a_new_percentage_are_equal() {
    let h = harness().await;
    let mut tx = begin(&h).await;
    let b = books(&mut tx).await;
    let lines = vec![line("Service", "1000", &[b.sale_vat])];
    let sale = draft(&mut tx, &b, "out_invoice", on(7, 3), lines).await;
    post(&mut tx, &sale).await.unwrap();
    tx.execute(
        "UPDATE account_tax SET amount = 10 WHERE id = $1",
        &[&b.sale_vat],
    )
    .await
    .unwrap();
    tx.invalidate_model("account.tax", None).await.unwrap();
    for _ in 0..2 {
        let back = credit_half(&mut tx, &b, &sale).await;
        assert_eq!(stored(&mut tx, &back).await[0][3], dec("-815000"));
    }
    // 10 dollars at 16,300
    assert_eq!(balance(&mut tx, b.vat_out).await, dec("-163000"));
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}

/// The percentage changes for one credit note only, also for a tax that is a part of its own price.
/// The next one takes no more than its own tax.
#[tokio::test]
async fn a_percentage_that_comes_back_takes_no_rest() {
    let h = harness().await;
    let mut tx = begin(&h).await;
    let b = books(&mut tx).await;
    for (kind, price, percentages, amounts) in [
        (
            "percent",
            "1000",
            ["11", "10", "11"],
            ["-815000", "-896500"],
        ),
        // 20% of 450 and 10% of 400
        (
            "division",
            "720",
            ["20", "10", "10"],
            ["-652000", "-652000"],
        ),
    ] {
        let mut set = Vec::new();
        for percentage in percentages {
            set.push(dec(percentage));
        }
        let change = async |tx: &mut Transaction, amount: Decimal| {
            tx.execute(
                "UPDATE account_tax SET amount = $2, amount_type = $3 WHERE id = $1",
                &[&b.sale_vat, &amount, &kind],
            )
            .await
            .unwrap();
            tx.invalidate_model("account.tax", None).await.unwrap();
        };
        change(&mut tx, set[0]).await;
        let lines = vec![line("Service", price, &[b.sale_vat])];
        let sale = draft(&mut tx, &b, "out_invoice", on(7, 3), lines).await;
        post(&mut tx, &sale).await.unwrap();
        for (percentage, amount) in set[1..].iter().zip(amounts) {
            change(&mut tx, *percentage).await;
            let back = credit_half(&mut tx, &b, &sale).await;
            assert_eq!(stored(&mut tx, &back).await[0][3], dec(amount), "{kind}");
        }
    }
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}

/// Two services that cancel each other leave no price and no base. One of them can still go back
/// alone, with its own base.
#[tokio::test]
async fn one_of_two_opposite_lines_goes_back_with_its_base() {
    let h = harness().await;
    let mut tx = begin(&h).await;
    let b = books(&mut tx).await;
    // the second time a cent is left, whose base says nothing about the percentage
    for two in ["-1200", "-1199.99"] {
        tx.execute(
            "UPDATE account_tax SET statutory_rate = 12 WHERE id = $1",
            &[&b.sale_vat],
        )
        .await
        .unwrap();
        tx.invalidate_model("account.tax", None).await.unwrap();
        let lines = vec![
            line("One", "1200", &[b.sale_vat]),
            line("Two", two, &[b.sale_vat]),
            line("Other", "3000", &[]),
        ];
        let sale = draft(&mut tx, &b, "out_invoice", on(7, 3), lines).await;
        post(&mut tx, &sale).await.unwrap();
        // the law names another rate by now
        tx.execute(
            "UPDATE account_tax SET statutory_rate = 11 WHERE id = $1",
            &[&b.sale_vat],
        )
        .await
        .unwrap();
        tx.invalidate_model("account.tax", None).await.unwrap();
        let back = credit(&mut tx, &b, &sale, on(8, 3)).await;
        let others: Vec<i64> = tx
            .query(
                "SELECT id::int8 FROM account_move_line \
             WHERE move_id = $1 AND name <> 'One' AND display_type = 'product'",
                &[&back.ids()[0]],
            )
            .await
            .unwrap()
            .iter()
            .map(|row| row.get(0))
            .collect();
        let commands = others
            .into_iter()
            .map(|id| Command::delete(RecId::from_real(id).unwrap()))
            .collect::<Vec<_>>();
        back.write(
            &mut tx,
            RawVals::new().set_commands("invoice_line_ids", commands),
        )
        .await
        .unwrap();
        post(&mut tx, &back).await.unwrap();
        assert_eq!(
            stored(&mut tx, &back).await,
            [["16300", "-19560000", "-17930000", "-2151600"].map(dec)]
        );
    }
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}

/// Taxes that round to nothing in dollars hide a new percentage there. The company amount follows it
/// all the same.
#[tokio::test]
async fn a_new_percentage_is_not_taken_for_rounding() {
    let h = harness().await;
    let mut tx = begin(&h).await;
    let b = books(&mut tx).await;
    let lines = (0..20)
        .map(|_| line("Click", "0.04", &[b.sale_vat]))
        .collect();
    let sale = draft(&mut tx, &b, "out_invoice", on(7, 3), lines).await;
    post(&mut tx, &sale).await.unwrap();
    // 20 times 11% of 652 rupiah
    assert_eq!(stored(&mut tx, &sale).await[0][3], dec("1434.4"));
    tx.execute(
        "UPDATE account_tax SET amount = 0 WHERE id = $1",
        &[&b.sale_vat],
    )
    .await
    .unwrap();
    tx.invalidate_model("account.tax", None).await.unwrap();
    let back = credit(&mut tx, &b, &sale, on(8, 3)).await;
    post(&mut tx, &back).await.unwrap();
    assert_eq!(stored(&mut tx, &back).await[0][3], Decimal::ZERO);
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}

/// A tax of 110.01 goes back in halves of 55.00. In the company currency the document and the books
/// have one amount, so the cent stays, as it does for every other tax.
#[tokio::test]
async fn halves_of_a_home_invoice_can_be_credited() {
    let h = harness().await;
    let mut tx = begin(&h).await;
    let b = books(&mut tx).await;
    let lines = vec![line("Service", "1000.06", &[b.sale_vat])];
    let sale = draft_in(&mut tx, &b, "out_invoice", b.home, on(8, 3), lines).await;
    post(&mut tx, &sale).await.unwrap();
    for _ in 0..2 {
        credit_half(&mut tx, &b, &sale).await;
    }
    assert_eq!(balance(&mut tx, b.vat_out).await, dec("-0.01"));
    assert_eq!(returns(&mut tx).await, [(8, dec("0.01"))]);
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}

/// The law changes the rate on the tax invoice between an invoice and its credit notes: the base
/// goes back as it was reported, in dollars and in the company currency.
#[tokio::test]
async fn a_credit_note_gives_back_the_reported_base() {
    let h = harness().await;
    let mut tx = begin(&h).await;
    let b = books(&mut tx).await;
    let mut sales = Vec::new();
    for currency in [b.foreign, b.home] {
        let lines = vec![line("Service", "1000.06", &[b.sale_vat])];
        let sale = draft_in(&mut tx, &b, "out_invoice", currency, on(7, 3), lines).await;
        post(&mut tx, &sale).await.unwrap();
        sales.push(sale);
    }
    tx.execute(
        "UPDATE account_tax SET statutory_rate = 11 WHERE id = $1",
        &[&b.sale_vat],
    )
    .await
    .unwrap();
    tx.invalidate_model("account.tax", None).await.unwrap();
    for sale in &sales {
        for _ in 0..2 {
            credit_half(&mut tx, &b, sale).await;
        }
        let left: Decimal = tx
            .query(
                "SELECT SUM(tax_base) FROM account_move_tax_amount \
                 WHERE move_id = $1 OR origin_move_id = $1",
                &[&sale.ids()[0]],
            )
            .await
            .unwrap()[0]
            .get(0);
        assert_eq!(left, Decimal::ZERO);
    }
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}

/// The original items of an issued document leave no room for a calculated exchange difference.
#[tokio::test]
async fn issued_taxes_are_not_adopted_with_a_rate_of_their_own() {
    let h = harness().await;
    let mut tx = begin(&h).await;
    let b = books(&mut tx).await;
    // the draft is older than the setting
    let setting = async |tx: &mut Transaction, value: &str| {
        tx.execute(
            "UPDATE account_tax SET exchange_rate = $2 WHERE id = $1",
            &[&b.sale_vat, &value],
        )
        .await
        .unwrap();
        tx.invalidate_model("account.tax", None).await.unwrap();
    };
    setting(&mut tx, "document").await;
    let lines = vec![line("Service", "1000", &[b.sale_vat])];
    let sale = draft(&mut tx, &b, "out_invoice", on(7, 3), lines).await;
    tx.execute(
        "INSERT INTO ir_model_data (module, name, model, res_id) \
         VALUES ('archive', 'sale', 'account.move', $1)",
        &[&sale.ids()[0]],
    )
    .await
    .unwrap();
    setting(&mut tx, "tax").await;
    let before = items(&mut tx, &sale).await;
    let item = Value::Map(std::sync::Arc::new(erp_sdk::ValueMap::from([
        ("line_ref".into(), Value::str("archive.vat")),
        ("tax_id".into(), Value::Int(b.sale_vat)),
        ("repartition_id".into(), Value::Int(1)),
        ("account_id".into(), Value::Int(b.vat_out)),
        ("currency_id".into(), Value::Int(b.foreign)),
        ("balance".into(), Value::str("-1815000")),
        ("amount_currency".into(), Value::str("-110")),
    ])));
    let refused = sale
        .call::<_, ()>(
            &mut tx,
            "action_adopt_issued_tax_items",
            ("archive.sale".to_owned(), vec![item]),
        )
        .await
        .unwrap_err()
        .to_string();
    assert!(refused.contains("its own exchange rate"), "{refused}");
    assert_eq!(items(&mut tx, &sale).await, before);
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}

/// A vendor credit keeps the cost of a line that goes back whole, and takes the rate of its own day
/// for a line that goes back in part. That is right once, but nobody can tell afterwards which line
/// had which rate, so this credit is not credited again.
#[tokio::test]
async fn a_vendor_credit_at_two_rates_of_the_books_is_not_credited_again() {
    let h = harness().await;
    let mut tx = begin(&h).await;
    let b = books(&mut tx).await;
    env(&tx, &b)
        .records("res.company")
        .unwrap()
        .browse([b.company])
        .unwrap()
        .write(
            &mut tx,
            RawVals::new().set_cell("native_bill_dimensions", Cell::Bool(true)),
        )
        .await
        .unwrap();
    let plan = create(
        &mut tx,
        b.company,
        "account.analytic.plan",
        RawVals::new().set_cell("name", text("Departments")),
    )
    .await;
    let center = create(
        &mut tx,
        b.company,
        "account.analytic.account",
        RawVals::new()
            .set_cell("name", text("Workshop"))
            .set_cell("plan_id", Cell::Id(plan))
            .set_cell("company_id", Cell::Id(b.company)),
    )
    .await;
    let parts = [("100", b.vat_out)];
    let own = tax(&mut tx, b.company, ("A", "purchase", "10"), true, &parts).await;
    for whole in ["One", "Two"] {
        let lines = vec![line("One", "1000", &[own]), line("Two", "1000", &[own])];
        let bill = draft(&mut tx, &b, "in_invoice", on(7, 3), lines).await;
        bill.related(&mut tx, "invoice_line_ids")
            .await
            .unwrap()
            .write(
                &mut tx,
                RawVals::new().set_cell("analytic_account_id", Cell::Id(center)),
            )
            .await
            .unwrap();
        post(&mut tx, &bill).await.unwrap();
        let back = credit(&mut tx, &b, &bill, on(8, 3)).await;
        let half: i64 = tx
            .query(
                "SELECT id::int8 FROM account_move_line \
                 WHERE move_id = $1 AND name <> $2 AND display_type = 'product'",
                &[&back.ids()[0], &whole],
            )
            .await
            .unwrap()[0]
            .get(0);
        let part = RawVals::new().set_cell("quantity", Cell::Decimal(dec("0.5")));
        let command = Command::update(RecId::from_real(half).unwrap(), part);
        back.write(
            &mut tx,
            RawVals::new().set_commands("invoice_line_ids", vec![command]),
        )
        .await
        .unwrap();
        // 1,000 at 16,500 and 500 at 17,000; the tax of 150 at 16,300
        assert_eq!(
            items(&mut tx, &back).await,
            listed([
                ("payment_term", "1650", "27500000"),
                ("product", "-1000", "-16500000"),
                ("product", "-500", "-8500000"),
                ("tax", "-150", "-2445000"),
                ("tax_exchange", "0", "-55000"),
            ])
        );
        post(&mut tx, &back).await.unwrap();
        let again = credit(&mut tx, &b, &back, on(8, 4)).await;
        let refused = post(&mut tx, &again).await.unwrap_err().to_string();
        assert!(refused.contains("two exchange rates"), "{whole}: {refused}");
    }
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}

/// The web client refuses a whole document with a number that a double cannot hold, such as a rate
/// from two rates that do not divide evenly.
#[tokio::test]
async fn every_stored_number_can_be_shown() {
    let h = harness().await;
    let mut tx = begin(&h).await;
    let b = books(&mut tx).await;
    // 16,500 and 16,400 for 0.88 of a dollar
    for (kind, day) in [("spot", on(7, 2)), ("tax", on(7, 2))] {
        let id = rate(&mut tx, &b, kind, day, "16500").await;
        tx.execute(
            "UPDATE res_currency_rate SET rate = 0.88 WHERE currency_id = $1 AND name = $2 \
             AND rate = 1 AND id <> $3",
            &[&b.foreign, &day, &id],
        )
        .await
        .unwrap();
    }
    tx.invalidate_model("res.currency.rate", None)
        .await
        .unwrap();
    let lines = vec![line("Service", "1000", &[b.sale_vat])];
    let sale = draft(&mut tx, &b, "out_invoice", on(7, 3), lines).await;
    post(&mut tx, &sale).await.unwrap();
    let row = &tx
        .query(
            "SELECT rate, document_rate, percentage, base_percentage, statutory_percentage \
             FROM account_move_tax_amount WHERE move_id = $1",
            &[&sale.ids()[0]],
        )
        .await
        .unwrap()[0];
    assert_eq!(row.get::<_, Decimal>(0), dec("18750"));
    for index in 0..5 {
        let value = row.get::<_, Decimal>(index).normalize();
        let double: f64 = value.to_string().parse().unwrap();
        assert_eq!(dec(&double.to_string()), value);
    }
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}

/// The setting of a tax changes after an invoice: its credit note still gives back what was booked.
#[tokio::test]
async fn a_credit_note_keeps_the_tax_rate_after_the_setting_changes() {
    let h = harness().await;
    let mut tx = begin(&h).await;
    let b = books(&mut tx).await;
    let parts = [("100", b.vat_out)];
    let own = tax(&mut tx, b.company, ("A", "sale", "10"), true, &parts).await;
    let lines = vec![line("One", "100", &[own])];
    let sale = draft(&mut tx, &b, "out_invoice", on(7, 3), lines).await;
    post(&mut tx, &sale).await.unwrap();
    tx.execute(
        "UPDATE account_tax SET exchange_rate = 'document' WHERE id = $1",
        &[&own],
    )
    .await
    .unwrap();
    tx.invalidate_model("account.tax", None).await.unwrap();
    let back = credit(&mut tx, &b, &sale, on(8, 3)).await;
    post(&mut tx, &back).await.unwrap();
    assert_eq!(
        items(&mut tx, &back).await,
        listed([
            ("payment_term", "-110", "-1870000"),
            ("product", "100", "1700000"),
            ("tax", "10", "163000"),
            ("tax_exchange", "0", "7000"),
        ])
    );
    assert_eq!(
        stored(&mut tx, &back).await,
        [["16300", "-1630000", "-1630000", "-163000"].map(dec)]
    );
    // a new invoice follows the setting
    let lines = vec![line("One", "100", &[own])];
    let next = draft(&mut tx, &b, "out_invoice", on(8, 3), lines).await;
    assert!(stored(&mut tx, &next).await.is_empty());
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}

/// One tax item can hold a tax that goes back at the rate of the books and one at a tax rate. A
/// credit note with one tax at two tax rates is not credited again.
#[tokio::test]
async fn two_rates_of_one_tax_in_a_credit_note() {
    let h = harness().await;
    let mut tx = begin(&h).await;
    let b = books(&mut tx).await;
    let mut plain = Vec::new();
    for name in ["A", "B"] {
        let parts = [("100", b.vat_out)];
        plain.push(tax(&mut tx, b.company, (name, "sale", "10"), false, &parts).await);
    }
    let sale = draft(
        &mut tx,
        &b,
        "out_invoice",
        on(7, 3),
        vec![
            line("One", "100", &[plain[0]]),
            line("Two", "100", &[plain[1]]),
        ],
    )
    .await;
    post(&mut tx, &sale).await.unwrap();
    tx.execute(
        "UPDATE account_tax SET exchange_rate = 'tax' WHERE id = $1",
        &[&plain[0]],
    )
    .await
    .unwrap();
    tx.invalidate_model("account.tax", None).await.unwrap();
    let back = credit(&mut tx, &b, &sale, on(8, 3)).await;
    retax(&mut tx, &back, plain[0]).await;
    post(&mut tx, &back).await.unwrap();
    // 10 dollars at 17,000 and 10 at 16,900
    assert_eq!(
        items(&mut tx, &back).await,
        listed([
            ("payment_term", "-220", "-3740000"),
            ("product", "100", "1700000"),
            ("product", "100", "1700000"),
            ("tax", "20", "339000"),
            ("tax_exchange", "0", "1000"),
        ])
    );
    let again = credit(&mut tx, &b, &back, on(8, 4)).await;
    let refused = post(&mut tx, &again).await.unwrap_err().to_string();
    assert!(refused.contains("two exchange rates"), "{refused}");

    let sale = draft(
        &mut tx,
        &b,
        "out_invoice",
        on(7, 3),
        vec![
            line("One", "100", &[plain[0]]),
            line("Two", "100", &[plain[1]]),
        ],
    )
    .await;
    post(&mut tx, &sale).await.unwrap();
    let back = credit(&mut tx, &b, &sale, on(8, 3)).await;
    retax(&mut tx, &back, plain[0]).await;
    post(&mut tx, &back).await.unwrap();
    assert_eq!(stored(&mut tx, &back).await.len(), 2);
    let again = credit(&mut tx, &b, &back, on(8, 4)).await;
    let refused = post(&mut tx, &again).await.unwrap_err().to_string();
    assert!(refused.contains("two exchange rates"), "{refused}");
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}

/// A draft that moves to the company currency at the same figures is no foreign document any more.
#[tokio::test]
async fn the_stored_tax_follows_the_currency_of_the_draft() {
    let h = harness().await;
    let mut tx = begin(&h).await;
    let b = books(&mut tx).await;
    for kind in ["spot", "tax"] {
        rate(&mut tx, &b, kind, on(9, 1), "1").await;
    }
    let sale = draft(
        &mut tx,
        &b,
        "out_invoice",
        on(9, 2),
        vec![line("Service", "100", &[b.sale_vat])],
    )
    .await;
    write(&mut tx, &sale, "currency_id", Cell::Id(b.home)).await;
    let currency: i64 = tx
        .query(
            "SELECT currency_id::int8 FROM account_move_tax_amount WHERE move_id = $1",
            &[&sale.ids()[0]],
        )
        .await
        .unwrap()[0]
        .get(0);
    assert_eq!(currency, b.home);
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}

/// The return of a locked period is filed. A lock date that only moves the accounting date leaves
/// the tax date alone.
#[tokio::test]
async fn a_tax_date_in_a_locked_tax_period_is_refused() {
    let h = harness().await;
    let mut tx = begin(&h).await;
    let b = books(&mut tx).await;
    let lines = || vec![line("Service", "1000", &[b.sale_vat])];
    let before = draft(&mut tx, &b, "out_invoice", on(7, 3), lines()).await;
    let after = draft(&mut tx, &b, "out_invoice", on(8, 3), lines()).await;
    write(&mut tx, &after, "tax_date", Cell::Date(on(7, 3))).await;
    change_lock_dates(
        &mut tx,
        b.company,
        &LockPatch::default().set(LockField::Sale, Some(on(7, 31))),
    )
    .await
    .unwrap();
    post(&mut tx, &before).await.unwrap();
    assert_eq!(
        before.cell(&mut tx, "date").await.unwrap(),
        Cell::Date(on(8, 31)),
        "the accounting date moves"
    );
    assert_eq!(stored(&mut tx, &before).await[0][0], dec("16300"));
    change_lock_dates(
        &mut tx,
        b.company,
        &LockPatch::default().set(LockField::Tax, Some(on(7, 31))),
    )
    .await
    .unwrap();
    let refused = post(&mut tx, &after).await.unwrap_err().to_string();
    assert!(
        refused.contains("2026-07-03") && refused.contains("2026-07-31"),
        "{refused}"
    );
    write(&mut tx, &after, "tax_date", Cell::Date(on(8, 3))).await;
    post(&mut tx, &after).await.unwrap();
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}

/// A vendor that made its tax invoice in another week shows another tax.
#[tokio::test]
async fn a_different_tax_on_the_vendors_tax_invoice_needs_a_confirmation() {
    let h = harness().await;
    let mut tx = begin(&h).await;
    let b = books(&mut tx).await;
    let lines = || vec![line("Service", "1000", &[b.purchase_vat])];
    let bill = draft(&mut tx, &b, "in_invoice", on(7, 7), lines()).await;
    write(&mut tx, &bill, "tax_invoice_received", Cell::Bool(true)).await;
    // a tax invoice without tax is a difference too
    let refused = post(&mut tx, &bill).await.unwrap_err().to_string();
    assert!(refused.contains("a tax of 0,"), "{refused}");
    let show = |amount: &str| Cell::Decimal(dec(amount));
    write(&mut tx, &bill, "tax_invoice_amount", show("2804000")).await;
    bill.call::<(), ()>(&mut tx, "action_confirm_tax_difference", ())
        .await
        .unwrap();
    write(&mut tx, &bill, "tax_invoice_amount", show("1804000")).await;
    let refused = post(&mut tx, &bill).await.unwrap_err().to_string();
    assert!(
        refused.contains("1804000") && refused.contains("1793000"),
        "{refused}"
    );
    bill.call::<(), ()>(&mut tx, "action_confirm_tax_difference", ())
        .await
        .unwrap();
    post(&mut tx, &bill).await.unwrap();

    let same = draft(&mut tx, &b, "in_invoice", on(7, 7), lines()).await;
    write(&mut tx, &same, "tax_invoice_received", Cell::Bool(true)).await;
    write(&mut tx, &same, "tax_invoice_amount", show("1793000")).await;
    post(&mut tx, &same).await.unwrap();
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}

/// The tax is owed in rupiah: a period end does not restate it, also when its account is marked.
#[tokio::test]
async fn a_period_end_leaves_the_tax_alone() {
    let h = harness().await;
    let mut tx = begin(&h).await;
    let b = books(&mut tx).await;
    let sale = draft(
        &mut tx,
        &b,
        "out_invoice",
        on(7, 3),
        vec![line("Service", "1000", &[b.sale_vat])],
    )
    .await;
    post(&mut tx, &sale).await.unwrap();
    rate(&mut tx, &b, "closing", on(7, 31), "16800").await;
    let reval = account(&mut tx, b.company, "2590", "liability_current").await;
    let gain = account(&mut tx, b.company, "7110", "income_other").await;
    let loss = account(&mut tx, b.company, "7210", "expense").await;
    let receivable = account(&mut tx, b.company, "1190", "asset_current").await;
    let env = env(&tx, &b);
    env.records("account.account")
        .unwrap()
        .browse([b.vat_out])
        .unwrap()
        .write(
            &mut tx,
            RawVals::new().set_cell("revaluation_account_id", Cell::Id(reval)),
        )
        .await
        .unwrap();
    env.records("res.company")
        .unwrap()
        .browse([b.company])
        .unwrap()
        .write(
            &mut tx,
            RawVals::new()
                .set_cell("unrealised_exchange_gain_account_id", Cell::Id(gain))
                .set_cell("unrealised_exchange_loss_account_id", Cell::Id(loss))
                .set_cell("receivable_revaluation_account_id", Cell::Id(receivable))
                .set_cell("payable_revaluation_account_id", Cell::Id(reval))
                .set_cell("bank_revaluation_account_id", Cell::Id(receivable)),
        )
        .await
        .unwrap();
    let run = create(
        &mut tx,
        b.company,
        "account.currency.revaluation",
        RawVals::new()
            .set_cell("company_id", Cell::Id(b.company))
            .set_cell("date", Cell::Date(on(7, 31))),
    )
    .await;
    let run = env
        .records("account.currency.revaluation")
        .unwrap()
        .browse([run])
        .unwrap();
    run.call::<(), ()>(&mut tx, "action_compute", ())
        .await
        .unwrap();
    let accounts: Vec<i64> = tx
        .query(
            "SELECT account_id::int8 FROM account_currency_revaluation_line WHERE run_id = $1",
            &[&run.ids()[0]],
        )
        .await
        .unwrap()
        .iter()
        .map(|row| row.get(0))
        .collect();
    assert_eq!(accounts, [b.receivable]);
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}
