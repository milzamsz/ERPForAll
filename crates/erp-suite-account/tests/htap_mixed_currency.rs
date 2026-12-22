// SPDX-License-Identifier: MIT OR Apache-2.0
//! Invoice pivot and graph amounts are company-currency amounts of the posted invoices, on the
//! ordinary route and on the `account_htap` projection. Other requests stay on the shipped read.
#![allow(
    clippy::unwrap_used,
    clippy::panic,
    clippy::expect_used,
    reason = "integration assertions"
)]
#[path = "../../erp-cli/tests/support/accounting.rs"]
mod accounting;

use accounting::*;
use erp_modules::{InitOptions, ModuleName};
use erp_sdk::prelude::*;
use erp_sdk::serde_json::json;
use erp_sdk::{Command, Context, SUPERUSER_ID};
use erp_testkit::TestDb;

const INVOICE_TYPES: [&str; 6] = [
    "out_invoice",
    "out_refund",
    "in_invoice",
    "in_refund",
    "out_receipt",
    "in_receipt",
];
const AGGREGATES: [&str; 5] = [
    "amount_untaxed:sum",
    "amount_tax:sum",
    "amount_total:sum",
    "amount_residual:sum",
    "__count",
];
const MONETARY: [&str; 4] = [
    "amount_untaxed:sum",
    "amount_tax:sum",
    "amount_total:sum",
    "amount_residual:sum",
];

#[test]
fn invoice_pivot_and_graph_use_company_currency() {
    big_stack(check);
}

/// A fresh database with `account_reporting`, and `account_htap` when `with_htap`.
async fn install(with_htap: bool) -> (TestDb, erp_sdk::Orm, i64) {
    let db = TestDb::builder().pool_size(8).create().await.unwrap();
    let sys = system(&db, None);
    let init = Box::pin(sys.initialize(InitOptions::new().with_skip_auto_install(true)))
        .await
        .unwrap();
    let installed = Box::pin(sys.button_immediate_install(
        &init.orm.env(SUPERUSER_ID, Context::new()),
        &[ModuleName::new("account_reporting").unwrap()],
    ))
    .await
    .unwrap();
    let orm = if with_htap {
        let installed = Box::pin(sys.button_immediate_install(
            &installed.orm.env(SUPERUSER_ID, Context::new()),
            &[ModuleName::new("account_htap").unwrap()],
        ))
        .await
        .unwrap();
        installed.orm
    } else {
        installed.orm
    };
    let mut tx = orm.begin(SUPERUSER_ID).await.unwrap();
    let company = main_company(&mut tx).await;
    tx.commit().await.unwrap();
    periods(&orm, company).await;
    (db, orm, company)
}

/// One posted document of the fixture: its move type, partner, one line of `amount` (taxed by
/// `tax` when given), in `currency` (the company's when `None`), and its date.
struct Doc<'a> {
    move_type: &'a str,
    partner: i64,
    currency: Option<i64>,
    amount: &'a str,
    tax: Option<i64>,
    date: Date,
}

/// Creates and posts `doc` for `company`.
async fn document(tx: &mut Transaction, company: i64, doc: Doc<'_>) -> Records {
    let mut line = RawVals::new()
        .set_cell("name", text("Service"))
        .set_cell("quantity", Cell::Decimal(num("1")))
        .set_cell("price_unit", Cell::Decimal(num(doc.amount)));
    if let Some(tax) = doc.tax {
        line = line.set_commands("tax_ids", [Command::set([rec(tax)])]);
    }
    let mut vals = RawVals::new()
        .set_cell("move_type", text(doc.move_type))
        .set_cell("partner_id", Cell::Id(doc.partner))
        .set_cell("invoice_date", Cell::Date(doc.date))
        .set_cell("date", Cell::Date(doc.date))
        .set_commands("invoice_line_ids", vec![Command::create(line)]);
    if let Some(currency) = doc.currency {
        vals = vals.set_cell("currency_id", Cell::Id(currency));
    }
    let created = moves(tx, company).create(tx, vec![vals]).await.unwrap();
    created.call::<(), ()>(tx, "action_post", ()).await.unwrap();
    created
}

/// A sale tax of `rate` percent of `company`, created through the shipped tax model.
async fn sale_tax(tx: &mut Transaction, company: i64, country: i64, rate: &str) -> i64 {
    let env = tx.env().with_company(company).unwrap();
    let group = env
        .records("account.tax.group")
        .unwrap()
        .create(
            tx,
            vec![
                RawVals::new()
                    .set_cell("name", text("VAT"))
                    .set_cell("country_id", Cell::Id(country)),
            ],
        )
        .await
        .unwrap();
    env.records("account.tax")
        .unwrap()
        .create(
            tx,
            vec![
                RawVals::new()
                    .set_cell("name", text("VAT 10"))
                    .set_cell("type_tax_use", text("sale"))
                    .set_cell("amount", Cell::Decimal(num(rate)))
                    .set_cell("country_id", Cell::Id(country))
                    .set_cell("tax_group_id", Cell::Id(group.ids()[0])),
            ],
        )
        .await
        .unwrap()
        .ids()[0]
}

/// The shipped grouped read of `account.move` over `domain`.
async fn grouped(tx: &mut Transaction, domain: Domain, sets: &[&[&str]]) -> Vec<Vec<Value>> {
    selection(tx, domain, sets, &AGGREGATES, None)
        .await
        .unwrap()
}

async fn selection(
    tx: &mut Transaction,
    domain: Domain,
    sets: &[&[&str]],
    aggregates: &[&str],
    order: Option<&str>,
) -> Result<Vec<Vec<Value>>> {
    tx.env()
        .records("account.move")?
        .formatted_read_grouping_sets(
            tx,
            erp_sdk::web::FormattedReadGroupingSets {
                domain,
                grouping_sets: sets
                    .iter()
                    .map(|set| set.iter().map(|c| (*c).to_owned()).collect())
                    .collect(),
                aggregates: aggregates.iter().map(|a| (*a).to_owned()).collect(),
                order: order.map(str::to_owned),
            },
        )
        .await
}

/// The posted invoice domain of the shipped pivot (`move_type` in the invoice types).
fn invoice_domain() -> Domain {
    Domain::from_json(&json!([
        ["move_type", "in", INVOICE_TYPES],
        ["state", "=", "posted"]
    ]))
    .unwrap()
}

fn projected(tx: &Transaction) -> bool {
    tx.captured()
        .iter()
        .any(|s| s.contains("pg_catalog,erp_htap,public"))
}

/// The row of a grouped set whose values name `name`.
fn row_of<'a>(set: &'a [Value], name: &str) -> &'a Value {
    set.iter()
        .find(|row| format!("{row:?}").contains(name))
        .unwrap_or_else(|| panic!("no row for {name:?} in {set:#?}"))
}

fn measure(row: &Value, key: &str) -> Decimal {
    match row {
        Value::Map(map) => match map.get(key) {
            Some(Value::Decimal(value)) => *value,
            Some(Value::Int(value)) => Decimal::from(*value),
            other => panic!("{key} is {other:?} in {row:?}"),
        },
        other => panic!("not a row: {other:?}"),
    }
}

/// The four monetary cells of a row, in the order of [`MONETARY`].
fn cells(row: &Value) -> [Decimal; 4] {
    MONETARY.map(|key| measure(row, key))
}

/// The company-currency total of a posted invoice: the balance of its receivable or payable item,
/// the amount the ledger books for it.
async fn company_total(tx: &mut Transaction, document: &Records) -> Decimal {
    let rows = tx
        .query(
            "SELECT coalesce(sum(abs(l.balance)), 0)::text FROM account_move_line l \
             WHERE l.move_id = ANY($1) AND l.display_type = 'payment_term'",
            &[&document.ids()],
        )
        .await
        .unwrap();
    rows[0].get::<_, String>(0).parse::<Decimal>().unwrap()
}

/// The four native header amounts of `document`, in the order of [`MONETARY`].
async fn header(tx: &mut Transaction, document: &Records) -> [Decimal; 4] {
    [
        decimal(document, tx, "amount_untaxed").await,
        decimal(document, tx, "amount_tax").await,
        decimal(document, tx, "amount_total").await,
        decimal(document, tx, "amount_residual").await,
    ]
}

/// What one route reads.
struct Route {
    /// Posted invoices: the grand total, the partner rows, the move-type rows.
    pivot: Vec<Vec<Value>>,
    pivot_routed: bool,
    /// The same posted invoices through the shipped read with the monetary measures removed: the
    /// counts and groups the override must keep.
    counts: Vec<Vec<Value>>,
    /// A posted journal entry grouped by move type: no invoice restriction, so shipped values.
    entry: Vec<Vec<Value>>,
    /// The entry's own posted debit total, read through the shipped read with `balance`.
    entry_balance: Decimal,
    /// The draft invoice request: no `state = posted` term, so shipped values and no projection.
    draft: Vec<Vec<Value>>,
    draft_routed: bool,
    /// Native headers of the documents, for the value and sign checks.
    headers: Headers,
}

/// The native header amounts (untaxed, tax, total, residual) of the documents of the fixture.
struct Headers {
    /// The two mixed-currency invoices in company units (the XQT one converted by the ledger).
    mixed_company: [Decimal; 2],
    /// The control partner's two invoices and its customer credit note.
    control: [[Decimal; 4]; 3],
    taxed: [Decimal; 4],
    partial: [Decimal; 4],
    receipt: [Decimal; 4],
    single: [Decimal; 4],
    bill: [Decimal; 4],
    vendor_refund: [Decimal; 4],
}

async fn route(with_htap: bool) -> Route {
    let (db, orm, company) = install(with_htap).await;
    let mut tx = erp_testkit::begin_audited_fixture(&orm, SUPERUSER_ID)
        .await
        .unwrap();
    let b = books(&mut tx, company).await;
    let mixed = partner(&mut tx, "Mixed Currency Customer").await;
    let control = partner(&mut tx, "Control Customer").await;
    let single = partner(&mut tx, "Single Currency Customer").await;
    let taxed_partner = partner(&mut tx, "Taxed Customer").await;
    let partial_partner = partner(&mut tx, "Partial Customer").await;
    let vendor = partner(&mut tx, "Single Currency Vendor").await;
    let xqt = tx
        .env()
        .records("res.currency")
        .unwrap()
        .create(
            &mut tx,
            vec![
                RawVals::new()
                    .set_cell("name", text("XQT"))
                    .set_cell("symbol", text("XQT"))
                    .set_cell("rounding", Cell::Decimal(num("0.01")))
                    .set_cell("active", Cell::Bool(true)),
            ],
        )
        .await
        .unwrap()
        .ids()[0];
    // 4 XQT per company unit: 200 XQT convert to 50 in the company currency.
    tx.env()
        .records("res.currency.rate")
        .unwrap()
        .create(
            &mut tx,
            vec![
                RawVals::new()
                    .set_cell("currency_id", Cell::Id(xqt))
                    .set_cell("company_id", Cell::Id(company))
                    .set_cell("name", Cell::Date(d(2024, 1, 1)))
                    .set_cell("rate", Cell::Decimal(num("4"))),
            ],
        )
        .await
        .unwrap();
    let country = xml_id(&mut tx, "base", "fr").await;
    let vat = sale_tax(&mut tx, company, country, "10").await;

    // Mixed partner: 100 company units and 200 XQT (= 50). Total 150, residual 150.
    let m1 = document(
        &mut tx,
        company,
        Doc {
            move_type: "out_invoice",
            partner: mixed,
            currency: None,
            amount: "100",
            tax: None,
            date: d(2024, 2, 15),
        },
    )
    .await;
    let m2 = document(
        &mut tx,
        company,
        Doc {
            move_type: "out_invoice",
            partner: mixed,
            currency: Some(xqt),
            amount: "200",
            tax: None,
            date: d(2024, 2, 16),
        },
    )
    .await;
    // Control partner: two invoices of 100 and 40, and a customer credit note of 25.
    let control_a = document(
        &mut tx,
        company,
        Doc {
            move_type: "out_invoice",
            partner: control,
            currency: None,
            amount: "100",
            tax: None,
            date: d(2024, 2, 15),
        },
    )
    .await;
    let control_b = document(
        &mut tx,
        company,
        Doc {
            move_type: "out_invoice",
            partner: control,
            currency: None,
            amount: "40",
            tax: None,
            date: d(2024, 2, 16),
        },
    )
    .await;
    let credit = document(
        &mut tx,
        company,
        Doc {
            move_type: "out_refund",
            partner: control,
            currency: None,
            amount: "25",
            tax: None,
            date: d(2024, 2, 19),
        },
    )
    .await;
    // Single-currency partner: an invoice of 30 and a receipt of 30 (both sale side).
    let single_invoice = document(
        &mut tx,
        company,
        Doc {
            move_type: "out_invoice",
            partner: single,
            currency: None,
            amount: "30",
            tax: None,
            date: d(2024, 2, 17),
        },
    )
    .await;
    let receipt = document(
        &mut tx,
        company,
        Doc {
            move_type: "out_receipt",
            partner: single,
            currency: None,
            amount: "30",
            tax: None,
            date: d(2024, 2, 21),
        },
    )
    .await;
    // Taxed invoice: 100 plus 10% tax, total 110.
    let taxed = document(
        &mut tx,
        company,
        Doc {
            move_type: "out_invoice",
            partner: taxed_partner,
            currency: None,
            amount: "100",
            tax: Some(vat),
            date: d(2024, 2, 18),
        },
    )
    .await;
    // Partially paid invoice: 100, of which 40 is paid, so 60 remains open.
    let partial = document(
        &mut tx,
        company,
        Doc {
            move_type: "out_invoice",
            partner: partial_partner,
            currency: None,
            amount: "100",
            tax: None,
            date: d(2024, 2, 18),
        },
    )
    .await;
    // A customer payment of 40: a credit on the receivable (the opposite sign of the invoice's
    // debit), so the two receivable items reconcile and 40 of the invoice is settled.
    let payment = posted_entry(
        &mut tx,
        &b,
        b.receivable,
        b.bank,
        Some(partial_partner),
        "-40",
        d(2024, 2, 20),
    )
    .await;
    // Reconcile the invoice's receivable item with the payment's receivable item, the same call
    // as `followup_split_aging`: two items on one receivable account and partner, opposite signs.
    let receivable_lines = items_on(&mut tx, &[&partial, &payment], b.receivable).await;
    assert_eq!(
        receivable_lines.ids().len(),
        2,
        "one receivable item per entry"
    );
    receivable_lines
        .call::<(), ()>(&mut tx, "reconcile", ())
        .await
        .unwrap();
    // Fixture checks, so a broken fixture fails here and not in the pivot assertions.
    let partials: i64 = tx
        .query("SELECT count(*) FROM account_partial_reconcile", &[])
        .await
        .unwrap()[0]
        .get(0);
    assert_eq!(partials, 1, "the 40 payment reconciles the invoice once");
    assert_eq!(
        decimal(&partial, &mut tx, "amount_residual").await,
        num("60"),
        "the partly paid invoice keeps 60 open"
    );
    // Vendor bill 70 and vendor credit note 20.
    let bill = document(
        &mut tx,
        company,
        Doc {
            move_type: "in_invoice",
            partner: vendor,
            currency: None,
            amount: "70",
            tax: None,
            date: d(2024, 2, 22),
        },
    )
    .await;
    let vendor_refund = document(
        &mut tx,
        company,
        Doc {
            move_type: "in_refund",
            partner: vendor,
            currency: None,
            amount: "20",
            tax: None,
            date: d(2024, 2, 23),
        },
    )
    .await;
    // A posted journal entry (not an invoice): a 15 debit on the bank against the receivable.
    let entry_doc = posted_entry(
        &mut tx,
        &b,
        b.bank,
        b.receivable,
        None,
        "15",
        d(2024, 2, 24),
    )
    .await;
    // A draft invoice of 50: never posted, must stay on the shipped read.
    moves(&tx, company)
        .create(
            &mut tx,
            vec![
                RawVals::new()
                    .set_cell("move_type", text("out_invoice"))
                    .set_cell("partner_id", Cell::Id(single))
                    .set_cell("invoice_date", Cell::Date(d(2024, 2, 25)))
                    .set_cell("date", Cell::Date(d(2024, 2, 25)))
                    .set_commands(
                        "invoice_line_ids",
                        vec![Command::create(
                            RawVals::new()
                                .set_cell("name", text("Draft"))
                                .set_cell("quantity", Cell::Decimal(num("1")))
                                .set_cell("price_unit", Cell::Decimal(num("50"))),
                        )],
                    ),
            ],
        )
        .await
        .unwrap();

    let entry_balance = decimal(&entry_doc, &mut tx, "amount_total").await;
    let headers = Headers {
        mixed_company: [
            company_total(&mut tx, &m1).await,
            company_total(&mut tx, &m2).await,
        ],
        control: [
            header(&mut tx, &control_a).await,
            header(&mut tx, &control_b).await,
            header(&mut tx, &credit).await,
        ],
        taxed: header(&mut tx, &taxed).await,
        partial: header(&mut tx, &partial).await,
        receipt: header(&mut tx, &receipt).await,
        single: header(&mut tx, &single_invoice).await,
        bill: header(&mut tx, &bill).await,
        vendor_refund: header(&mut tx, &vendor_refund).await,
    };
    tx.commit().await.unwrap();

    let mut tx = orm.begin(SUPERUSER_ID).await.unwrap();
    tx.capture_statements(true);
    let pivot = grouped(
        &mut tx,
        invoice_domain(),
        &[
            &[],
            &["partner_id"],
            &["move_type"],
            &["partner_id", "move_type"],
        ],
    )
    .await;
    let pivot_routed = projected(&tx);
    tx.capture_statements(true);
    let counts = selection(
        &mut tx,
        invoice_domain(),
        &[&["partner_id"]],
        &["__count"],
        None,
    )
    .await
    .unwrap();
    assert_eq!(projected(&tx), with_htap, "count-only route");
    assert_eq!(
        digest(&counts, &["__count"]),
        digest(std::slice::from_ref(&pivot[1]), &["__count"])
    );
    check_projection(&mut tx, mixed, control, [m1.ids()[0], m2.ids()[0]]).await;
    tx.capture_statements(true);
    let entry_domain = Domain::from_json(&json!([["state", "=", "posted"]])).unwrap();
    let entry = grouped(&mut tx, entry_domain, &[&["move_type"]]).await;
    tx.capture_statements(true);
    let draft_domain = Domain::from_json(&json!([
        ["move_type", "in", INVOICE_TYPES],
        ["state", "=", "draft"]
    ]))
    .unwrap();
    let draft = grouped(&mut tx, draft_domain, &[&[]]).await;
    let draft_routed = projected(&tx);
    tx.capture_statements(false);
    tx.rollback().await.unwrap();
    drop(tx);
    check_companies(&orm, company, xqt, mixed).await;
    drop(orm);
    db.cleanup().await.unwrap();
    Route {
        pivot,
        pivot_routed,
        counts,
        entry,
        entry_balance,
        draft,
        draft_routed,
        headers,
    }
}

/// The mixed partner has a nominal total of 300 but a booked total of 150.
async fn check_projection(tx: &mut Transaction, mixed: i64, control: i64, ids: [i64; 2]) {
    let domain = invoice_domain()
        & Domain::field("partner_id")
            .unwrap()
            .in_(vec![mixed, control]);
    for id_spec in ["id:array_agg", "id:recordset"] {
        let result = selection(
            tx,
            domain.clone(),
            &[&["partner_id"]],
            &["amount_total:sum", id_spec],
            Some("amount_total:sum DESC, partner_id"),
        )
        .await
        .unwrap();
        let rows = &result[0];
        assert_eq!(rows.len(), 2);
        assert_eq!(measure(&rows[0], "amount_total:sum"), num("165"));
        assert_eq!(measure(&rows[1], "amount_total:sum"), num("150"));
        let Value::Map(row) = &rows[1] else {
            panic!("expected a pivot row")
        };
        assert_eq!(
            row.get("id:array_agg"),
            Some(&Value::list(ids.map(Value::Int)))
        );
        assert!(!row.contains_key("amount_residual:sum"));
    }
    // Ordering by a hidden measure must neither expose that measure nor leak the internal IDs.
    let result = selection(
        tx,
        domain.clone(),
        &[&["partner_id"]],
        &["__count"],
        Some("amount_total:sum ASC"),
    )
    .await
    .unwrap();
    let first = &result[0][0];
    assert_eq!(measure(first, "__count"), num("2"));
    let Value::Map(row) = first else {
        panic!("expected a pivot row")
    };
    assert!(!row.contains_key("amount_total:sum"));
    assert!(!row.contains_key("id:array_agg"));
    let err = selection(
        tx,
        domain,
        &[&["partner_id"]],
        &["amount_total:sum"],
        Some("partner_id, amount_total:sum"),
    )
    .await
    .unwrap_err();
    assert_eq!(err.kind(), erp_sdk::ErrorKind::Validation);
}

async fn check_companies(orm: &erp_sdk::Orm, main: i64, currency: i64, partner: i64) {
    let mut tx = erp_testkit::begin_audited_fixture(orm, SUPERUSER_ID)
        .await
        .unwrap();
    let same = other_company(&mut tx, main).await;
    let foreign = tx
        .env()
        .records("res.company")
        .unwrap()
        .create(
            &mut tx,
            vec![
                RawVals::new()
                    .set_cell("name", text("Foreign company"))
                    .set_cell("currency_id", Cell::Id(currency)),
            ],
        )
        .await
        .unwrap()
        .ids()[0];
    tx.commit().await.unwrap();
    drop(tx);
    periods(orm, same).await;
    periods(orm, foreign).await;
    let mut tx = erp_testkit::begin_audited_fixture(orm, SUPERUSER_ID)
        .await
        .unwrap();
    for company in [same, foreign] {
        let b = books(&mut tx, company).await;
        posted_invoice(&mut tx, &b, "out_invoice", partner, "10", d(2024, 2, 18)).await;
    }
    tx.commit().await.unwrap();
    drop(tx);
    let mut tx = orm.begin(SUPERUSER_ID).await.unwrap();
    let err = selection(
        &mut tx,
        invoice_domain(),
        &[&[]],
        &["amount_total:sum"],
        None,
    )
    .await
    .unwrap_err();
    assert_eq!(err.kind(), erp_sdk::ErrorKind::Validation);
    assert!(err.to_string().contains("same currency"), "{err}");
    let domain = invoice_domain() & Domain::field("partner_id").unwrap().eq(partner);
    let counts = selection(&mut tx, domain.clone(), &[&[]], &["__count"], None)
        .await
        .unwrap();
    assert_eq!(measure(&counts[0][0], "__count"), num("4"));
    let same_domain = domain & Domain::field("company_id").unwrap().in_(vec![main, same]);
    let allowed = grouped(&mut tx, same_domain, &[&[]]).await;
    assert_eq!(measure(&allowed[0][0], "amount_total:sum"), num("160"));
    tx.rollback().await.unwrap();
}

async fn check() {
    let plain = route(false).await;
    let htap = route(true).await;

    assert!(
        !plain.pivot_routed,
        "the ordinary route read the projection"
    );
    assert!(
        htap.pivot_routed,
        "the htap route did not read the projection"
    );
    assert!(!htap.draft_routed, "a draft request read the projection");
    assert_eq!(
        digest(&htap.pivot, &["__count"]),
        digest(&plain.pivot, &["__count"]),
        "pivot counts differ between the htap and ordinary routes"
    );
    assert_eq!(
        digest(&htap.counts, &["__count"]),
        digest(&plain.counts, &["__count"]),
        "counts differ between the htap and ordinary routes"
    );

    for (label, route) in [("ordinary", &plain), ("htap", &htap)] {
        let h = &route.headers;
        // Partner rows, keyed by partner: the mixed partner is 100 + 200 XQT at 4 (= 50), so 150
        // company units, not the 300 of the document amounts.
        let partners = &route.pivot[1];
        let mixed = cells(row_of(partners, "Mixed Currency Customer"));
        assert_eq!(
            mixed[2],
            h.mixed_company[0] + h.mixed_company[1],
            "{label} mixed total is the company sum"
        );
        assert_eq!(
            mixed[2],
            num("150"),
            "{label} mixed total is the company sum"
        );
        assert_eq!(mixed[3], num("150"), "{label} mixed residual");
        assert_eq!(mixed[1], num("0"), "{label} mixed tax");

        // Control: two invoices and a customer credit note, the pivot total is the native sum
        // (credit note in its native sign) and the count is 3.
        let control = row_of(partners, "Control Customer");
        let native_total: Decimal = h.control.iter().map(|r| r[2]).sum();
        assert_eq!(cells(control)[2], native_total, "{label} control total");
        assert_eq!(
            measure(control, "__count"),
            num("3"),
            "{label} control count"
        );

        // Taxed invoice: 100 untaxed and 10 tax, equal to its native header.
        assert_eq!(
            cells(row_of(partners, "Taxed Customer")),
            h.taxed,
            "{label} taxed invoice"
        );
        assert_eq!(h.taxed[1], num("10"), "{label} taxed tax");

        // Partially paid invoice: 100 total, 60 still open, positive.
        assert_eq!(
            cells(row_of(partners, "Partial Customer")),
            h.partial,
            "{label} partial invoice"
        );
        assert_eq!(h.partial[3], num("60"), "{label} partial residual");

        // Single-currency partner: its invoice (30) and receipt (30), one row keyed by partner.
        let single: Decimal = [h.single[2], h.receipt[2]].iter().sum();
        assert_eq!(
            cells(row_of(partners, "Single Currency Customer"))[2],
            single,
            "{label} single total"
        );

        // Move-type rows keep each header's native sign.
        let by_type = &route.pivot[2];
        assert_eq!(
            cells(row_of(by_type, "in_invoice")),
            h.bill,
            "{label} vendor bill sign"
        );
        assert_eq!(
            cells(row_of(by_type, "in_refund")),
            h.vendor_refund,
            "{label} vendor credit note sign"
        );
        assert_eq!(
            cells(row_of(by_type, "out_receipt")),
            h.receipt,
            "{label} receipt sign"
        );

        // The posted journal entry is not an invoice: its rows are the shipped values.
        assert_eq!(
            digest(&route.entry, &["__count", "amount_total:sum"]),
            digest(&plain.entry, &["__count", "amount_total:sum"]),
            "{label} posted entry stays native"
        );
        assert_eq!(route.entry_balance, num("15"), "{label} entry balance");

        // The draft request is shipped: its rows are the shipped read.
        assert_eq!(
            digest(&route.draft, &["__count", "amount_total:sum"]),
            digest(&plain.draft, &["__count", "amount_total:sum"]),
            "{label} draft stays native"
        );
    }
}

fn digest(sets: &[Vec<Value>], keys: &[&str]) -> Vec<Vec<String>> {
    sets.iter()
        .map(|set| {
            set.iter()
                .map(|row| {
                    keys.iter()
                        .map(|key| match row {
                            Value::Map(map) => format!("{:?}", map.get(*key)),
                            other => format!("{other:?}"),
                        })
                        .collect::<Vec<_>>()
                        .join(" | ")
                })
                .collect()
        })
        .collect()
}
