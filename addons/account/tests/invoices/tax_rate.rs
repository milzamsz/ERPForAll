// SPDX-License-Identifier: MIT OR Apache-2.0
//! A tax with a rate of its own on a document in another currency (`invoice::sync::tax_rate`).
use super::*;

/// Books with a foreign currency at a spot rate of 16,500 and a weekly tax rate of 16,300 that is
/// valid from 10 to 16 November, the date of [`invoice`]. Both taxes are 11% at the tax rate.
struct Fx {
    b: Books,
    foreign: i64,
    gain: i64,
    loss: i64,
}

async fn fx(tx: &mut Transaction, name: &str) -> Fx {
    posting_groups::seed(tx, false).await;
    let b = books(tx, name).await;
    let foreign = foreign_currency(tx, b.company, &[]).await;
    tx.env()
        .records("res.currency.rate.type")
        .unwrap()
        .create(
            tx,
            vec![
                RawVals::new()
                    .set_cell("name", text("Tax"))
                    .set_cell("code", text("tax"))
                    .set_cell("date_rule", text("on_or_before"))
                    .set_cell("later_fallback", Cell::Bool(false))
                    .set_cell("validity_days", Cell::Int(7)),
            ],
        )
        .await
        .unwrap();
    let gain = account(tx, b.company, "790000", "income_other").await;
    let loss = account(tx, b.company, "690000", "expense").await;
    let x = Fx {
        b,
        foreign,
        gain,
        loss,
    };
    exchange_accounts(tx, &x, Some(gain), Some(loss)).await;
    rate(tx, &x, "spot", "2026-11-01", "16500").await;
    rate(tx, &x, "tax", "2026-11-10", "16300").await;
    for tax in [x.b.sale_tax, x.b.purchase_tax] {
        set_tax(tx, tax, "11", Some("tax")).await;
    }
    x
}

async fn exchange_accounts(tx: &mut Transaction, x: &Fx, gain: Option<i64>, loss: Option<i64>) {
    let cell = |id: Option<i64>| id.map_or(Cell::Null, Cell::Id);
    let vals = RawVals::new()
        .set_cell("income_currency_exchange_account_id", cell(gain))
        .set_cell("expense_currency_exchange_account_id", cell(loss));
    let company = tx.env().with_company(x.b.company).unwrap();
    company
        .records("res.company")
        .unwrap()
        .browse([x.b.company])
        .unwrap()
        .write(tx, vals)
        .await
        .unwrap();
}

/// A rate as an accountant enters it: company currency for one unit of the foreign currency.
async fn rate(tx: &mut Transaction, x: &Fx, kind: &str, from: &str, value: &str) -> Records {
    tx.flush().await.unwrap();
    let kind: i64 = tx
        .query(
            "SELECT id::int8 FROM res_currency_rate_type WHERE code = $1",
            &[&kind],
        )
        .await
        .unwrap()[0]
        .get(0);
    let vals = RawVals::new()
        .set_cell("currency_id", Cell::Id(x.foreign))
        .set_cell("company_id", Cell::Id(x.b.company))
        .set_cell("rate_type_id", Cell::Id(kind))
        .set_cell("name", day(from))
        .set_cell("inverse_rate", Cell::Decimal(d(value)));
    let rates = tx.env().records("res.currency.rate").unwrap();
    let rate = rates.create(tx, vec![vals]).await.unwrap();
    tx.flush().await.unwrap();
    rate
}

/// Written directly like [`tax_row`]: the tax rules read settings the harness does not install.
async fn set_tax(tx: &mut Transaction, tax: i64, amount: &str, exchange_rate: Option<&str>) {
    tx.execute(
        "UPDATE account_tax SET amount = $2::text::numeric, exchange_rate = $3::text WHERE id = $1",
        &[&tax, &amount, &exchange_rate],
    )
    .await
    .unwrap();
    tx.invalidate_model("account.tax", None).await.unwrap();
}

fn day(value: &str) -> Cell {
    Cell::Date(Date::parse_odoo(value).unwrap())
}

fn foreign_doc(x: &Fx, kind: &str, lines: Vec<Command>) -> RawVals {
    invoice(kind, x.b.customer, lines).set_cell("currency_id", Cell::Id(x.foreign))
}

async fn create(tx: &mut Transaction, x: &Fx, vals: RawVals) -> Records {
    let model = moves(tx, x.b.company);
    model.create(tx, vec![vals]).await.unwrap()
}

/// 1,000 with the sale tax, the example of the guide.
async fn example(tx: &mut Transaction, x: &Fx) -> Records {
    let line = product_line("1", "1000", "0", &[x.b.sale_tax]);
    let vals = foreign_doc(x, "out_invoice", vec![line]);
    create(tx, x, vals).await
}

async fn write(tx: &mut Transaction, entry: &Records, field: &'static str, value: Cell) {
    entry
        .write(tx, RawVals::new().set_cell(field, value))
        .await
        .unwrap();
}

async fn post(tx: &mut Transaction, entry: &Records) -> Result<()> {
    let entry = entry.clone();
    tx.savepoint(async move |tx| entry.call::<(), ()>(tx, "action_post", ()).await)
        .await
}

async fn posted(tx: &mut Transaction, x: &Fx, vals: RawVals) -> Records {
    let entry = create(tx, x, vals).await;
    post(tx, &entry).await.unwrap();
    entry
}

async fn credit_of(tx: &mut Transaction, x: &Fx, entry: &Records, on: &str) -> Records {
    let action = entry.call::<(), Value>(tx, "action_reverse", ()).await;
    let Value::Map(action) = action.unwrap() else {
        panic!("Expected a credit note action")
    };
    let Some(Value::Int(id)) = action.get("res_id") else {
        panic!("Expected the credit note id")
    };
    let credit = moves(tx, x.b.company).browse([*id]).unwrap();
    write(tx, &credit, "invoice_date", day(on)).await;
    credit
}

/// The rows [`amounts`] returns, sorted.
fn rows(expected: &[(&str, &str, &str)]) -> Vec<(String, Decimal, Decimal)> {
    let mut rows: Vec<_> = expected
        .iter()
        .map(|(kind, foreign, balance)| ((*kind).to_owned(), d(foreign), d(balance)))
        .collect();
    rows.sort();
    rows
}

async fn booked(entry: &Records, tx: &mut Transaction) -> Vec<(String, Decimal, Decimal)> {
    let mut found = amounts(entry, tx).await;
    found.sort();
    found
}

const EXAMPLE: [(&str, &str, &str); 4] = [
    ("payment_term", "1110", "18315000"),
    ("product", "-1000", "-16500000"),
    ("tax", "-110", "-1793000"),
    ("tax_exchange", "0", "-22000"),
];

/// The example at the rate of the document alone, as it is booked without the option.
const AT_SPOT: [(&str, &str, &str); 3] = [
    ("payment_term", "1110", "18315000"),
    ("product", "-1000", "-16500000"),
    ("tax", "-110", "-1815000"),
];

/// The rate, its first day, the base and the tax that the document shows, one row per tax item.
async fn shown(entry: &Records, tx: &mut Transaction) -> Vec<(Decimal, Cell, Decimal, Decimal)> {
    let taxes = entry.related(tx, "tax_rate_line_ids").await.unwrap();
    let mut shown = Vec::new();
    for item in taxes.iter() {
        shown.push((
            decimal(&item, tx, "tax_rate").await,
            item.cell(tx, "tax_rate_date").await.unwrap(),
            decimal(&item, tx, "tax_rate_base").await,
            decimal(&item, tx, "tax_rate_amount").await,
        ));
    }
    shown
}

#[tokio::test]
async fn a_tax_at_the_tax_rate_leaves_an_exchange_result_and_the_rest_at_the_spot_rate() {
    let h = harness().await;
    let mut tx = h.begin().await.unwrap();
    let x = fx(&mut tx, "Example").await;
    for (kind, tax, sign, result) in [
        ("out_invoice", x.b.sale_tax, "-1", x.gain),
        ("in_invoice", x.b.purchase_tax, "1", x.loss),
        ("out_receipt", x.b.sale_tax, "-1", x.gain),
        ("in_receipt", x.b.purchase_tax, "1", x.loss),
        // a credit note without an original uses the rate of its own tax date
        ("out_refund", x.b.sale_tax, "1", x.loss),
        ("in_refund", x.b.purchase_tax, "-1", x.gain),
    ] {
        let line = product_line("1", "1000", "0", &[tax]);
        let entry = posted(&mut tx, &x, foreign_doc(&x, kind, vec![line])).await;
        let mut expected = rows(&EXAMPLE);
        for row in &mut expected {
            row.1 *= -d(sign);
            row.2 *= -d(sign);
        }
        expected.sort();
        assert_eq!(booked(&entry, &mut tx).await, expected, "{kind}");
        let found = items(&entry, &mut tx).await;
        let exchange = found.iter().find(|r| r.0 == "tax_exchange").unwrap();
        assert_eq!(exchange.1, result, "{kind}");
        // what the document shows, and the day it used
        assert_eq!(
            shown(&entry, &mut tx).await,
            [(d("16300"), day("2026-11-10"), d("16300000"), d("1793000"))],
            "{kind}"
        );
        assert_eq!(
            entry.cell(&mut tx, "tax_date").await.unwrap(),
            day("2026-11-16")
        );
        assert_eq!(decimal(&entry, &mut tx, "amount_tax").await, d("110"));
        assert_eq!(decimal(&entry, &mut tx, "amount_total").await, d("1110"));
    }
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}

#[tokio::test]
async fn the_tax_comes_from_the_converted_price_and_is_rounded_once() {
    let h = harness().await;
    let mut tx = h.begin().await.unwrap();
    let x = fx(&mut tx, "Rounding").await;
    let line = product_line("1", "33.33", "0", &[x.b.sale_tax]);
    let entry = create(&mut tx, &x, foreign_doc(&x, "out_invoice", vec![line])).await;
    // 3.67 at 16,300 would be 59,821
    let expected = rows(&[
        ("payment_term", "37", "610500"),
        ("product", "-33.33", "-549945"),
        ("tax", "-3.67", "-59760.69"),
        ("tax_exchange", "0", "-794.31"),
    ]);
    assert_eq!(booked(&entry, &mut tx).await, expected);

    // a tax that is nothing in the foreign currency is still something in the company's
    let line = product_line("1", "0.04", "0", &[x.b.sale_tax]);
    let entry = create(&mut tx, &x, foreign_doc(&x, "out_invoice", vec![line])).await;
    let expected = rows(&[
        ("payment_term", "0.04", "660"),
        ("product", "-0.04", "-660"),
        ("tax", "0", "-71.72"),
        ("tax_exchange", "0", "71.72"),
    ]);
    assert_eq!(booked(&entry, &mut tx).await, expected);
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}

#[tokio::test]
async fn every_instalment_keeps_the_rate_of_the_document() {
    let h = harness().await;
    let mut tx = h.begin().await.unwrap();
    let x = fx(&mut tx, "Instalments").await;
    let part = |value: &str, days| {
        Command::create(
            RawVals::new()
                .set_cell("value", text("percent"))
                .set_cell("value_amount", Cell::Decimal(d(value)))
                .set_cell("nb_days", Cell::Int(days)),
        )
    };
    let terms = tx.env().records("account.payment.term").unwrap();
    let term = terms
        .create(
            &mut tx,
            vec![
                RawVals::new()
                    .set_cell("name", text("Two parts"))
                    .set_cell("company_id", Cell::Id(x.b.company))
                    .set_commands("line_ids", [part("40", 0), part("60", 30)]),
            ],
        )
        .await
        .unwrap();
    let line = product_line("1", "1000", "0", &[x.b.sale_tax]);
    let vals = foreign_doc(&x, "out_invoice", vec![line])
        .set_cell("invoice_payment_term_id", Cell::Id(term.int().unwrap()));
    let entry = posted(&mut tx, &x, vals).await;
    let expected = rows(&[
        ("payment_term", "444", "7326000"),
        ("payment_term", "666", "10989000"),
        ("product", "-1000", "-16500000"),
        ("tax", "-110", "-1793000"),
        ("tax_exchange", "0", "-22000"),
    ]);
    assert_eq!(booked(&entry, &mut tx).await, expected);
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}

#[tokio::test]
async fn without_the_option_or_a_foreign_currency_nothing_changes() {
    let h = harness().await;
    let mut tx = h.begin().await.unwrap();
    let x = fx(&mut tx, "Default").await;
    // no exchange accounts are needed either
    exchange_accounts(&mut tx, &x, None, None).await;
    let mut counts = Vec::new();
    for setting in [None, Some("document"), Some("tax")] {
        set_tax(&mut tx, x.b.sale_tax, "11", setting).await;
        if setting != Some("tax") {
            let entry = example(&mut tx, &x).await;
            assert_eq!(booked(&entry, &mut tx).await, rows(&AT_SPOT));
            post(&mut tx, &entry).await.unwrap();
            assert_eq!(booked(&entry, &mut tx).await, rows(&AT_SPOT));
            assert_eq!(entry.cell(&mut tx, "tax_date").await.unwrap(), Cell::Null);
            assert!(shown(&entry, &mut tx).await.is_empty());
        }
        // a document in company currency books the same and reads nothing more; the first one fills the
        // caches
        let home = || {
            let line = product_line("1", "1000", "0", &[x.b.sale_tax]);
            invoice("out_invoice", x.b.customer, vec![line])
        };
        posted(&mut tx, &x, home()).await;
        let before = tx.query_count();
        let entry = posted(&mut tx, &x, home()).await;
        counts.push(tx.query_count() - before);
        let expected = rows(&[
            ("payment_term", "1110", "1110"),
            ("product", "-1000", "-1000"),
            ("tax", "-110", "-110"),
        ]);
        assert_eq!(booked(&entry, &mut tx).await, expected);
        assert_eq!(entry.cell(&mut tx, "tax_date").await.unwrap(), Cell::Null);
    }
    assert_eq!(counts, [counts[0]; 3]);
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}

#[tokio::test]
async fn a_rate_serves_its_first_and_last_day_and_a_missing_one_stops_posting() {
    let h = harness().await;
    let mut tx = h.begin().await.unwrap();
    let x = fx(&mut tx, "Validity").await;
    let entry = example(&mut tx, &x).await;
    for (on, valid) in [
        ("2026-11-09", false),
        ("2026-11-10", true),
        ("2026-11-16", true),
        ("2026-11-17", false),
    ] {
        write(&mut tx, &entry, "tax_date", day(on)).await;
        let note = entry.cell(&mut tx, "tax_rate_note").await.unwrap();
        if valid {
            assert_eq!(note, Cell::Null, "{on}");
            assert_eq!(booked(&entry, &mut tx).await, rows(&EXAMPLE), "{on}");
            continue;
        }
        let missing = format!(
            "No tax exchange rate is valid for XEU on {on}. An accountant can add it under \
             Accounting > Configuration > Tax Exchange Rates."
        );
        assert_eq!(note, text(&missing));
        // the draft can be saved and shows the tax at the rate of the document
        assert_eq!(booked(&entry, &mut tx).await, rows(&AT_SPOT), "{on}");
        assert!(shown(&entry, &mut tx).await.is_empty());
        let error = post(&mut tx, &entry).await.unwrap_err();
        assert_eq!(error.kind(), ErrorKind::UserError);
        assert_eq!(error.message(), missing);
    }
    // the rate that was missing is entered; posting again gives one exchange item
    rate(&mut tx, &x, "tax", "2026-11-17", "16400").await;
    post(&mut tx, &entry).await.unwrap();
    let expected = rows(&[
        ("payment_term", "1110", "18315000"),
        ("product", "-1000", "-16500000"),
        ("tax", "-110", "-1804000"),
        ("tax_exchange", "0", "-11000"),
    ]);
    assert_eq!(booked(&entry, &mut tx).await, expected);
    assert_eq!(
        entry.cell(&mut tx, "tax_rate_note").await.unwrap(),
        Cell::Null
    );
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}

#[tokio::test]
async fn missing_exchange_accounts_are_named() {
    let h = harness().await;
    let mut tx = h.begin().await.unwrap();
    let x = fx(&mut tx, "Accounts").await;
    exchange_accounts(&mut tx, &x, None, Some(x.loss)).await;
    let entry = example(&mut tx, &x).await;
    let missing = "Configure the company's exchange gain and loss accounts.";
    assert_eq!(
        entry.cell(&mut tx, "tax_rate_note").await.unwrap(),
        text(missing)
    );
    assert_eq!(booked(&entry, &mut tx).await, rows(&AT_SPOT));
    let error = post(&mut tx, &entry).await.unwrap_err();
    assert_eq!(error.message(), missing);
    exchange_accounts(&mut tx, &x, Some(x.gain), Some(x.loss)).await;
    post(&mut tx, &entry).await.unwrap();
    assert_eq!(booked(&entry, &mut tx).await, rows(&EXAMPLE));
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}

#[tokio::test]
async fn each_tax_of_a_document_follows_its_own_setting() {
    let h = harness().await;
    let mut tx = h.begin().await.unwrap();
    let x = fx(&mut tx, "Mixed").await;
    let company = x.b.company;
    // a price that includes the tax
    let included = tax_row(&mut tx, company, "Included", "sale", "percent", "11", true).await;
    repartition(
        &mut tx,
        included,
        company,
        "invoice",
        &[("100", x.b.sale_tax_account)],
    )
    .await;
    set_tax(&mut tx, included, "11", Some("tax")).await;
    let line = product_line("1", "1110", "0", &[included]);
    let entry = create(&mut tx, &x, foreign_doc(&x, "out_invoice", vec![line])).await;
    assert_eq!(booked(&entry, &mut tx).await, rows(&EXAMPLE));
    assert_eq!(shown(&entry, &mut tx).await[0].2, d("16300000"));

    // one tax at the rate of the document beside one at the tax rate
    let other = account(&mut tx, company, "252000", "liability_current").await;
    let local = tax(&mut tx, company, "Local", "5", "sale", other).await;
    let line = product_line("1", "1000", "0", &[x.b.sale_tax, local]);
    let entry = create(&mut tx, &x, foreign_doc(&x, "out_invoice", vec![line])).await;
    let expected = rows(&[
        ("payment_term", "1160", "19140000"),
        ("product", "-1000", "-16500000"),
        ("tax", "-110", "-1793000"),
        ("tax", "-50", "-825000"),
        ("tax_exchange", "0", "-22000"),
    ]);
    assert_eq!(booked(&entry, &mut tx).await, expected);
    assert_eq!(shown(&entry, &mut tx).await.len(), 1);

    // a fixed tax per unit that enters the base of a tax on two accounts, with a discount
    let duty = tax_row(&mut tx, company, "Duty", "sale", "fixed", "3", false).await;
    repartition(&mut tx, duty, company, "invoice", &[("100", other)]).await;
    set_tax(&mut tx, duty, "3", Some("tax")).await;
    tx.execute(
        "UPDATE account_tax SET include_base_amount = true, sequence = 0 WHERE id = $1",
        &[&duty],
    )
    .await
    .unwrap();
    let split = tax_row(&mut tx, company, "Split", "sale", "percent", "10", false).await;
    let parts = [("60", x.b.sale_tax_account), ("40", other)];
    repartition(&mut tx, split, company, "invoice", &parts).await;
    set_tax(&mut tx, split, "10", Some("tax")).await;
    let line = product_line("2", "100", "10", &[duty, split]);
    let entry = create(&mut tx, &x, foreign_doc(&x, "out_invoice", vec![line])).await;
    // duty 2 * 3 = 6; split 10% of 180 + 6 = 18.60, 11.16 and 7.44 of it
    let expected = rows(&[
        ("payment_term", "204.6", "3375900"),
        ("product", "-180", "-2970000"),
        ("tax", "-6", "-97800"),
        ("tax", "-11.16", "-181908"),
        ("tax", "-7.44", "-121272"),
        ("tax_exchange", "0", "-4920"),
    ]);
    assert_eq!(booked(&entry, &mut tx).await, expected);
    let bases: Decimal = shown(&entry, &mut tx).await.iter().map(|row| row.2).sum();
    assert_eq!(bases, d("180") * d("16300") + d("186") * d("16300"));
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}

#[tokio::test]
async fn the_exchange_item_follows_every_change_of_a_draft() {
    let h = harness().await;
    let mut tx = h.begin().await.unwrap();
    let x = fx(&mut tx, "Drafts").await;
    let entry = example(&mut tx, &x).await;
    let exchange = |found: &[(String, Decimal, Decimal)]| {
        let of: Vec<_> = found
            .iter()
            .filter(|row| row.0 == "tax_exchange")
            .map(|row| row.2)
            .collect();
        of
    };
    // the price
    let line = entry.related(&mut tx, "invoice_line_ids").await.unwrap();
    write(&mut tx, &line, "price_unit", Cell::Decimal(d("2000"))).await;
    let found = booked(&entry, &mut tx).await;
    assert_eq!(exchange(&found), [d("-44000")]);
    assert!(found.contains(&("payment_term".into(), d("2220"), d("36630000"))));
    write(&mut tx, &line, "price_unit", Cell::Decimal(d("1000"))).await;
    assert_eq!(booked(&entry, &mut tx).await, rows(&EXAMPLE));
    // the date: another spot rate and, without a tax date, another tax rate
    rate(&mut tx, &x, "spot", "2026-11-17", "16200").await;
    rate(&mut tx, &x, "tax", "2026-11-17", "16400").await;
    write(&mut tx, &entry, "invoice_date", day("2026-11-18")).await;
    let expected = rows(&[
        ("payment_term", "1110", "17982000"),
        ("product", "-1000", "-16200000"),
        ("tax", "-110", "-1804000"),
        ("tax_exchange", "0", "22000"),
    ]);
    assert_eq!(booked(&entry, &mut tx).await, expected);
    let found = items(&entry, &mut tx).await;
    let item = found.iter().find(|r| r.0 == "tax_exchange").unwrap();
    assert_eq!(item.1, x.loss, "the side of the result changed");
    // the tax date alone changes the tax and not the rest
    write(&mut tx, &entry, "tax_date", day("2026-11-16")).await;
    let expected = rows(&[
        ("payment_term", "1110", "17982000"),
        ("product", "-1000", "-16200000"),
        ("tax", "-110", "-1793000"),
        ("tax_exchange", "0", "11000"),
    ]);
    assert_eq!(booked(&entry, &mut tx).await, expected);
    // equal rates need no item
    rate(&mut tx, &x, "tax", "2026-11-18", "16200").await;
    write(&mut tx, &entry, "tax_date", day("2026-11-18")).await;
    assert_eq!(exchange(&booked(&entry, &mut tx).await), []);
    write(&mut tx, &entry, "tax_date", Cell::Null).await;
    write(&mut tx, &entry, "invoice_date", day("2026-11-16")).await;
    assert_eq!(booked(&entry, &mut tx).await, rows(&EXAMPLE));
    // the setting of the tax: the next change converts the tax at the rate of the document
    set_tax(&mut tx, x.b.sale_tax, "11", Some("document")).await;
    write(&mut tx, &line, "price_unit", Cell::Decimal(d("1000"))).await;
    assert_eq!(booked(&entry, &mut tx).await, rows(&AT_SPOT));
    assert!(shown(&entry, &mut tx).await.is_empty());
    set_tax(&mut tx, x.b.sale_tax, "11", Some("tax")).await;
    write(&mut tx, &line, "price_unit", Cell::Decimal(d("1000"))).await;
    assert_eq!(booked(&entry, &mut tx).await, rows(&EXAMPLE));
    // the company currency
    let home = entry.cell(&mut tx, "company_currency_id").await.unwrap();
    write(&mut tx, &entry, "currency_id", home).await;
    let expected = rows(&[
        ("payment_term", "1110", "1110"),
        ("product", "-1000", "-1000"),
        ("tax", "-110", "-110"),
    ]);
    assert_eq!(booked(&entry, &mut tx).await, expected);
    assert!(shown(&entry, &mut tx).await.is_empty());
    write(&mut tx, &entry, "currency_id", Cell::Id(x.foreign)).await;
    assert_eq!(booked(&entry, &mut tx).await, rows(&EXAMPLE));
    // the tax itself
    line.write(
        &mut tx,
        RawVals::new().set_commands("tax_ids", [Command::set([])]),
    )
    .await
    .unwrap();
    let expected = rows(&[
        ("payment_term", "1000", "16500000"),
        ("product", "-1000", "-16500000"),
    ]);
    assert_eq!(booked(&entry, &mut tx).await, expected);
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}

#[tokio::test]
async fn nobody_writes_the_exchange_item_or_the_rate_by_hand() {
    let h = native_models()
        .policy(erp_testkit::FieldPolicy::new().member(70525, ["base.group_user"]))
        .schema_sync_options(erp_testkit::SchemaSyncOptions::inline().lifecycle(true))
        .build()
        .await
        .unwrap();
    let mut tx = h.begin().await.unwrap();
    let x = fx(&mut tx, "Protection").await;
    let entry = example(&mut tx, &x).await;
    tx.execute(
        "INSERT INTO res_users (id, name, login, active, share) \
         VALUES (70525, 'Clerk', 'clerk', true, false)",
        &[],
    )
    .await
    .unwrap();
    // the superuser may write everything, a user may not
    let user = entry.env().with_user(70525).sudo(false);
    let mine = entry.with_env(user.clone());
    let lines = mine.related(&mut tx, "line_ids").await.unwrap();
    let kinds = lines.cells(&mut tx, "display_type").await.unwrap();
    let of = |kind: &str| {
        let at = kinds.iter().position(|k| *k == text(kind)).unwrap();
        lines.browse([lines.ids()[at]]).unwrap()
    };
    let item = of("tax_exchange");
    let tax = of("tax");
    let model = user.records("account.move.line").unwrap();
    let owned = "The tax rate and its exchange difference follow the lines and the tax date of the document.";
    let forged = RawVals::new()
        .set_cell("move_id", Cell::Id(entry.int().unwrap()))
        .set_cell("account_id", Cell::Id(x.gain))
        .set_cell("display_type", text("tax_exchange"));
    let unchecked = model.with_context([("check_move_validity", Value::Bool(false))]);
    for model in [&model, &unchecked] {
        let refused = try_create(model, &mut tx, forged.clone()).await;
        assert_eq!(refused.unwrap_err().message(), owned);
    }
    let by_default = unchecked.with_context([
        ("check_move_validity", Value::Bool(false)),
        ("default_display_type", Value::str("tax_exchange")),
    ]);
    let mut without = forged.clone();
    without.remove("display_type");
    let refused = try_create(&by_default, &mut tx, without).await;
    assert_eq!(refused.unwrap_err().message(), owned);
    for (record, field, value) in [
        (&item, "balance", Cell::Decimal(d("-1"))),
        (&item, "account_id", Cell::Id(x.b.income)),
        (&item, "name", text("Rounding")),
        (&tax, "display_type", text("tax_exchange")),
        (&tax, "tax_rate", Cell::Decimal(d("1"))),
        (&tax, "tax_rate_date", day("2026-11-11")),
        (&tax, "tax_rate_base", Cell::Decimal(d("1"))),
        (&mine, "own_tax_rate", Cell::Bool(false)),
        (&mine, "tax_rate_note", Cell::Null),
    ] {
        let record = record.clone();
        let refused = tx
            .savepoint(async move |tx| {
                record
                    .write(tx, RawVals::new().set_cell(field, value))
                    .await
            })
            .await;
        let error = refused.unwrap_err();
        let expected =
            error.message() == owned || error.message().contains("computed from its lines");
        assert!(expected, "{field}: {error}");
    }
    let gone = item.clone();
    let refused = tx.savepoint(async move |tx| gone.unlink(tx).await).await;
    assert_eq!(refused.unwrap_err().message(), owned);
    // the user edits the document itself, and may delete it with the item
    let line = mine.related(&mut tx, "invoice_line_ids").await.unwrap();
    write(&mut tx, &line, "price_unit", Cell::Decimal(d("2000"))).await;
    let total = ("tax_exchange".to_owned(), d("0"), d("-44000"));
    assert!(booked(&entry, &mut tx).await.contains(&total));
    write(&mut tx, &line, "price_unit", Cell::Decimal(d("1000"))).await;
    let other = example(&mut tx, &x).await;
    other.with_env(user).unlink(&mut tx).await.unwrap();
    // the document stays one that the sync looks after, or loses the tax first
    let journal_entry = |entry: &Records| {
        let entry = entry.clone();
        let vals = RawVals::new().set_cell("move_type", text("entry"));
        async move |tx: &mut Transaction| entry.write(tx, vals).await
    };
    let refused = tx.savepoint(journal_entry(&mine)).await.unwrap_err();
    assert!(refused.message().contains("Remove that tax"), "{refused}");
    line.write(
        &mut tx,
        RawVals::new().set_commands("tax_ids", [Command::set([])]),
    )
    .await
    .unwrap();
    tx.savepoint(journal_entry(&mine)).await.unwrap();
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}

#[tokio::test]
async fn a_duplicate_takes_the_rates_of_its_own_date() {
    let h = harness().await;
    let mut tx = h.begin().await.unwrap();
    let x = fx(&mut tx, "Duplicate").await;
    let entry = example(&mut tx, &x).await;
    post(&mut tx, &entry).await.unwrap();
    set_tax(&mut tx, x.b.sale_tax, "11", Some("document")).await;
    let copy = entry.copy(&mut tx, None).await.unwrap();
    assert_eq!(copy.cell(&mut tx, "tax_date").await.unwrap(), Cell::Null);
    write(&mut tx, &copy, "invoice_date", day("2026-11-16")).await;
    assert_eq!(booked(&copy, &mut tx).await, rows(&AT_SPOT));
    set_tax(&mut tx, x.b.sale_tax, "11", Some("tax")).await;
    let copy = entry.copy(&mut tx, None).await.unwrap();
    write(&mut tx, &copy, "invoice_date", day("2026-11-16")).await;
    assert_eq!(booked(&copy, &mut tx).await, rows(&EXAMPLE));
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}

#[tokio::test]
async fn a_credit_note_gives_back_the_tax_of_its_original() {
    let h = harness().await;
    let mut tx = h.begin().await.unwrap();
    let x = fx(&mut tx, "Credits").await;
    rate(&mut tx, &x, "spot", "2026-12-01", "17000").await;
    for (kind, tax, sign) in [
        ("out_invoice", x.b.sale_tax, "1"),
        ("in_invoice", x.b.purchase_tax, "-1"),
    ] {
        set_tax(&mut tx, tax, "11", Some("tax")).await;
        let line = product_line("1", "1000", "0", &[tax]);
        let original = posted(&mut tx, &x, foreign_doc(&x, kind, vec![line])).await;
        // neither a later tax rate nor another setting of the tax matters any more
        rate(
            &mut tx,
            &x,
            "tax",
            if sign == "1" {
                "2026-12-08"
            } else {
                "2026-12-09"
            },
            "17100",
        )
        .await;
        set_tax(&mut tx, tax, "11", Some("document")).await;
        let credit = credit_of(&mut tx, &x, &original, "2026-12-10").await;
        post(&mut tx, &credit).await.unwrap();
        let mut expected = rows(&[
            ("payment_term", "-1110", "-18870000"),
            ("product", "1000", "17000000"),
            ("tax", "110", "1793000"),
            ("tax_exchange", "0", "77000"),
        ]);
        for row in &mut expected {
            row.1 *= d(sign);
            row.2 *= d(sign);
        }
        expected.sort();
        assert_eq!(booked(&credit, &mut tx).await, expected, "{kind}");
        assert_eq!(
            shown(&credit, &mut tx).await,
            [(d("16300"), day("2026-11-10"), d("16300000"), d("1793000"))],
            "{kind}"
        );
        assert_eq!(
            credit.cell(&mut tx, "tax_date").await.unwrap(),
            day("2026-11-16"),
            "the day that chose the rate is the one of the original"
        );
        // a document that corrects the credit note takes the same amounts again
        let again = credit_of(&mut tx, &x, &credit, "2026-12-10").await;
        post(&mut tx, &again).await.unwrap();
        let found = booked(&again, &mut tx).await;
        let (foreign, balance) = (d("-110") * d(sign), d("-1793000") * d(sign));
        assert!(
            found.contains(&("tax".into(), foreign, balance)),
            "{found:?}"
        );
    }
    // and the other way round: a tax that was at the rate of the document stays so
    set_tax(&mut tx, x.b.sale_tax, "11", Some("document")).await;
    let original = example(&mut tx, &x).await;
    post(&mut tx, &original).await.unwrap();
    set_tax(&mut tx, x.b.sale_tax, "11", Some("tax")).await;
    let credit = credit_of(&mut tx, &x, &original, "2026-12-10").await;
    let expected = rows(&[
        ("payment_term", "-1110", "-18870000"),
        ("product", "1000", "17000000"),
        ("tax", "110", "1870000"),
    ]);
    assert_eq!(booked(&credit, &mut tx).await, expected);
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}

#[tokio::test]
async fn partial_credit_notes_add_up_to_the_tax_of_the_original() {
    let h = harness().await;
    let mut tx = h.begin().await.unwrap();
    let x = fx(&mut tx, "Partial").await;
    rate(&mut tx, &x, "tax", "2026-11-16", "16314.27").await;
    for together in [false, true] {
        let line = product_line("100", "33.33", "0", &[x.b.sale_tax]);
        let vals = foreign_doc(&x, "out_invoice", vec![line]);
        let original = posted(&mut tx, &x, vals).await;
        // 366.63 in the foreign currency
        assert_eq!(shown(&original, &mut tx).await[0].3, d("5981300.81"));
        // by proportion the last one would get 2,392,487.70
        let mut drafts = Vec::new();
        for (quantity, tax) in [
            ("30", "1794406.56"),
            ("30", "1794406.56"),
            ("40", "2392487.69"),
        ] {
            let credit = credit_of(&mut tx, &x, &original, "2026-12-10").await;
            let line = credit.related(&mut tx, "invoice_line_ids").await.unwrap();
            write(&mut tx, &line, "quantity", Cell::Decimal(d(quantity))).await;
            if !together {
                post(&mut tx, &credit).await.unwrap();
                assert_eq!(shown(&credit, &mut tx).await[0].3, d(tax));
            }
            drafts.push(credit.int().unwrap());
        }
        let credits = moves(&tx, x.b.company).browse(drafts.clone()).unwrap();
        if together {
            post(&mut tx, &credits).await.unwrap();
        }
        tx.flush().await.unwrap();
        drafts.push(original.int().unwrap());
        let left = tx
            .query(
                "SELECT sum(amount_currency)::text, sum(balance)::text, \
                 sum(CASE WHEN balance < 0 THEN tax_rate_base ELSE -tax_rate_base END)::text \
                 FROM account_move_line WHERE move_id = ANY($1::int8[]) AND display_type = 'tax'",
                &[&drafts],
            )
            .await
            .unwrap();
        for column in 0..3 {
            assert_eq!(
                d(&left[0].get::<_, String>(column)),
                Decimal::ZERO,
                "{column}"
            );
        }
    }
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}

/// Issued tax items keep the amounts of the document they came from.
#[tokio::test]
async fn issued_tax_items_are_not_taken_over_by_a_tax_with_its_own_rate() {
    let h = harness().await;
    let mut tx = h.begin().await.unwrap();
    let x = fx(&mut tx, "Issued").await;
    let entry = example(&mut tx, &x).await;
    let item = entry.related(&mut tx, "tax_rate_line_ids").await.unwrap();
    for (name, record) in [("doc", &entry), ("vat", &item)] {
        tx.execute(
            "INSERT INTO ir_model_data(module,name,model,res_id) VALUES ('archive',$1,$2,$3)",
            &[&name, &record.model_name(), &record.int().unwrap()],
        )
        .await
        .unwrap();
    }
    let mut fact = erp_sdk::ValueMap::from([
        ("line_ref".into(), Value::str("archive.vat")),
        ("balance".into(), Value::str("-1793000")),
        ("amount_currency".into(), Value::str("-110")),
    ]);
    for (name, field) in [
        ("tax_id", "tax_line_id"),
        ("repartition_id", "tax_repartition_line_id"),
        ("account_id", "account_id"),
        ("currency_id", "currency_id"),
    ] {
        let Cell::Id(id) = item.cell(&mut tx, field).await.unwrap() else {
            panic!("Expected {field}")
        };
        fact.insert(name.into(), Value::Int(id));
    }
    let args = (
        "archive.doc".to_owned(),
        vec![Value::Map(std::sync::Arc::new(fact))],
    );
    let refused = entry
        .call::<_, ()>(&mut tx, "action_adopt_issued_tax_items", args)
        .await
        .unwrap_err();
    assert!(
        refused.message().contains("Rate of the document"),
        "{refused}"
    );
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}

#[tokio::test]
async fn a_rate_entered_after_the_draft_leaves_the_amount_due_alone() {
    let h = harness().await;
    let mut tx = h.begin().await.unwrap();
    let x = fx(&mut tx, "Approved").await;
    let entry = example(&mut tx, &x).await;
    // the tax of this one has no rate yet
    let line = product_line("1", "1000", "0", &[x.b.sale_tax]);
    let vals = foreign_doc(&x, "out_invoice", vec![line]).set_cell("tax_date", day("2026-11-17"));
    let waiting = create(&mut tx, &x, vals).await;
    assert_eq!(booked(&waiting, &mut tx).await, rows(&AT_SPOT));
    rate(&mut tx, &x, "spot", "2026-11-15", "17000").await;
    rate(&mut tx, &x, "tax", "2026-11-17", "16400").await;
    post(&mut tx, &entry).await.unwrap();
    assert_eq!(booked(&entry, &mut tx).await, rows(&EXAMPLE));
    post(&mut tx, &waiting).await.unwrap();
    let expected = rows(&[
        ("payment_term", "1110", "18315000"),
        ("product", "-1000", "-16500000"),
        ("tax", "-110", "-1804000"),
        ("tax_exchange", "0", "-11000"),
    ]);
    assert_eq!(booked(&waiting, &mut tx).await, expected);
    // another accounting date converts everything again
    let entry = example(&mut tx, &x).await;
    write(&mut tx, &entry, "invoice_date", day("2026-11-15")).await;
    assert_eq!(booked(&entry, &mut tx).await, rows(&EXAMPLE));
    write(&mut tx, &entry, "invoice_date", day("2026-11-16")).await;
    let expected = rows(&[
        ("payment_term", "1110", "18870000"),
        ("product", "-1000", "-17000000"),
        ("tax", "-110", "-1793000"),
        ("tax_exchange", "0", "-77000"),
    ]);
    assert_eq!(booked(&entry, &mut tx).await, expected);
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}

#[tokio::test]
async fn a_reset_document_takes_the_rate_of_its_new_date() {
    let h = harness().await;
    let mut tx = h.begin().await.unwrap();
    let x = fx(&mut tx, "Reset").await;
    let company = tx.env().records("res.company").unwrap();
    let company = company.browse([x.b.company]).unwrap();
    write(&mut tx, &company, "allow_posted_reset", Cell::Bool(true)).await;
    rate(&mut tx, &x, "tax", "2026-11-17", "16400").await;
    let next_week = rows(&[
        ("payment_term", "1110", "18315000"),
        ("product", "-1000", "-16500000"),
        ("tax", "-110", "-1804000"),
        ("tax_exchange", "0", "-11000"),
    ]);
    // a tax date that the user chose stays
    for (chosen, used, expected) in [
        (Cell::Null, "2026-11-18", next_week),
        (day("2026-11-12"), "2026-11-12", rows(&EXAMPLE)),
    ] {
        let entry = example(&mut tx, &x).await;
        write(&mut tx, &entry, "tax_date", chosen.clone()).await;
        post(&mut tx, &entry).await.unwrap();
        entry
            .call::<(), ()>(&mut tx, "button_draft", ())
            .await
            .unwrap();
        assert_eq!(entry.cell(&mut tx, "tax_date").await.unwrap(), chosen);
        write(&mut tx, &entry, "invoice_date", day("2026-11-18")).await;
        post(&mut tx, &entry).await.unwrap();
        assert_eq!(booked(&entry, &mut tx).await, expected);
        assert_eq!(entry.cell(&mut tx, "tax_date").await.unwrap(), day(used));
    }
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}

/// The accountant cannot edit the exchange item on the form, so a rule has to fill it.
#[tokio::test]
async fn a_default_cost_center_rule_fills_the_exchange_item() {
    let h = harness().await;
    let mut tx = h.begin().await.unwrap();
    let x = fx(&mut tx, "Cost centers").await;
    tx.execute(
        "INSERT INTO res_groups_implied_rel(gid,hid) SELECT u.res_id, f.res_id \
         FROM ir_model_data u CROSS JOIN ir_model_data f WHERE u.module='base' \
          AND u.name='group_user' AND f.module='account' AND f.name='group_cost_center_controlling'",
        &[],
    )
    .await
    .unwrap();
    let env = tx.env().with_company(x.b.company).unwrap();
    let accounts = env.records("account.account").unwrap();
    let gain = accounts.browse([x.gain]).unwrap();
    write(&mut tx, &gain, "cost_center_policy", text("mandatory")).await;
    let entry = example(&mut tx, &x).await;
    let refused = post(&mut tx, &entry).await.unwrap_err();
    assert!(
        refused.message().contains("requires a Cost Center"),
        "{refused}"
    );

    let mut made = Vec::new();
    for (model, vals) in [
        ("account.analytic.plan", RawVals::new()),
        (
            "account.analytic.account",
            RawVals::new().set_cell("company_id", Cell::Id(x.b.company)),
        ),
    ] {
        let mut vals = vals.set_cell("name", text("Finance"));
        if let Some(plan) = made.last() {
            vals.insert("plan_id".into(), Cell::Id(*plan));
        }
        let record = env
            .records(model)
            .unwrap()
            .create(&mut tx, vec![vals])
            .await;
        made.push(record.unwrap().int().unwrap());
    }
    let rule = RawVals::new()
        .set_cell("name", text("Exchange results"))
        .set_cell("company_id", Cell::Id(x.b.company))
        .set_cell("account_prefix", text("790"))
        .set_cell("analytic_account_id", Cell::Id(made[1]));
    let rules = env.records("account.analytic.distribution.model").unwrap();
    rules.create(&mut tx, vec![rule]).await.unwrap();
    tx.flush().await.unwrap();
    post(&mut tx, &entry).await.unwrap();
    assert_eq!(booked(&entry, &mut tx).await, rows(&EXAMPLE));
    let center: Option<i64> = tx
        .query(
            "SELECT analytic_account_id::int8 FROM account_move_line \
             WHERE move_id = $1 AND display_type = 'tax_exchange'",
            &[&entry.int().unwrap()],
        )
        .await
        .unwrap()[0]
        .get(0);
    assert_eq!(center, Some(made[1]));
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}

#[tokio::test]
async fn a_reverse_charge_and_rates_quoted_in_a_third_currency_work() {
    let h = harness().await;
    let mut tx = h.begin().await.unwrap();
    let x = fx(&mut tx, "Reverse charge").await;
    let company = x.b.company;
    let owed = account(&mut tx, company, "252000", "liability_current").await;
    let charge = tax_row(
        &mut tx, company, "Charge", "purchase", "percent", "11", false,
    )
    .await;
    let input = account(&mut tx, company, "132000", "asset_current").await;
    let parts = [("100", input), ("-100", owed)];
    repartition(&mut tx, charge, company, "invoice", &parts).await;
    set_tax(&mut tx, charge, "11", Some("tax")).await;
    let line = product_line("1", "1000", "0", &[charge]);
    let entry = posted(&mut tx, &x, foreign_doc(&x, "in_invoice", vec![line])).await;
    // both sides at the tax rate leave nothing to balance
    let expected = rows(&[
        ("payment_term", "-1000", "-16500000"),
        ("product", "1000", "16500000"),
        ("tax", "110", "1793000"),
        ("tax", "-110", "-1793000"),
    ]);
    assert_eq!(booked(&entry, &mut tx).await, expected);

    // 1.1 of the document currency and 17,930 of the company's for one of the third currency
    let home = entry.related(&mut tx, "company_currency_id").await.unwrap();
    let home = home.int().unwrap();
    for (kind, home_rate) in [("spot", "18150"), ("tax", "17930")] {
        for (currency, value) in [(x.foreign, "1.1"), (home, home_rate)] {
            tx.execute(
                "INSERT INTO res_currency_rate (name, rate, currency_id, company_id, rate_type_id) \
                 SELECT '2026-11-12', $1::text::numeric, $2, $3, id FROM res_currency_rate_type \
                 WHERE code = $4",
                &[&value, &currency, &company, &kind],
            )
            .await
            .unwrap();
        }
    }
    tx.invalidate_all().await.unwrap();
    let entry = example(&mut tx, &x).await;
    assert_eq!(booked(&entry, &mut tx).await, rows(&EXAMPLE));
    assert_eq!(shown(&entry, &mut tx).await[0].0, d("16300"));
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}
