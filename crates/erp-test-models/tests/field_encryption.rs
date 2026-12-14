// SPDX-License-Identifier: MIT OR Apache-2.0
//! Encrypted fields (`encrypted = true`) against a database: the ORM reads and writes the clear
//! value, the column holds only envelopes, SQL conditions, ordering and grouping on the field are
//! refused, and a field that becomes encrypted has its existing clear values sealed by schema sync.
//! The same for numbers and dates, whose envelopes have one length whatever the value, and which
//! are fetched and opened only when they are read. An `encrypted_if_keyed` field is a clear
//! column on a node without keys and sealed on a node with them.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "tests"
)]

mod support;

use std::sync::Arc;

use erp_orm::field_encryption::{FieldKeys, install};
use erp_orm::{ReadGroup, SearchOptions};
use erp_registry::{AddonDescriptor, FieldDecl, ModelDecl, RegistryBuilder};
use erp_sdk::{
    Cell, Date, Digits, Domain, ErrorKind, Operator, Orm, RawVals, SUPERUSER_ID, Transaction,
};
use erp_testkit::Harness;
use support::one;

static ADDON: AddonDescriptor = AddonDescriptor {
    name: "test_crypt",
    depends: &["base"],
    exact_only: false,
};

/// A fixed test key, never a deployment's.
const KEYS: &str = "t1 BwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwc=\n";
const CANARY: &str = "3201-CANARY-4567";

fn keys() {
    install(FieldKeys::parse(KEYS).unwrap()).unwrap();
}

fn person(encrypted: bool) -> ModelDecl {
    let fields = vec![
        FieldDecl::char("name"),
        FieldDecl::char("national_id").size(20).encrypted(encrypted),
    ];
    ModelDecl::new("test_crypt", "test_crypt.person").fields(Vec::leak(fields))
}

async fn harness(encrypted: bool) -> Harness {
    keys();
    Harness::builder([&ADDON])
        .with_decls([person(encrypted)])
        .build()
        .await
        .unwrap()
}

fn orm(h: &Harness, decl: ModelDecl) -> Orm {
    let registry = RegistryBuilder::new([&ADDON])
        .with_decls([&*Box::leak(Box::new(decl))])
        .build()
        .unwrap();
    h.orm().rebuild(Arc::new(registry)).build().unwrap()
}

fn str_cell(text: &str) -> Cell {
    Cell::Str(text.into())
}

/// Whether any stored byte sequence of the column contains `needle`.
async fn column_contains(tx: &mut Transaction, needle: &str) -> bool {
    one(
        tx,
        &format!(
            "SELECT bool_or(position(convert_to('{needle}', 'UTF8') IN national_id) > 0)::text \
             FROM test_crypt_person"
        ),
    )
    .await
    .as_deref()
        == Some("true")
}

#[tokio::test]
async fn values_round_trip_and_the_column_holds_only_envelopes() {
    let h = harness(true).await;
    let mut tx = h.begin().await.unwrap();
    assert_eq!(
        one(
            &mut tx,
            "SELECT udt_name::text FROM information_schema.columns \
             WHERE table_name = 'test_crypt_person' AND column_name = 'national_id'"
        )
        .await
        .as_deref(),
        Some("bytea")
    );
    let people = tx.env().records("test_crypt.person").unwrap();
    let created = people
        .create(
            &mut tx,
            vec![
                RawVals::new()
                    .set_cell("name", str_cell("a"))
                    .set_cell("national_id", str_cell(CANARY)),
                RawVals::new().set_cell("name", str_cell("b")),
            ],
        )
        .await
        .unwrap();
    tx.flush().await.unwrap();
    let ids = created.ids();
    assert!(!column_contains(&mut tx, CANARY).await);
    assert_eq!(
        one(
            &mut tx,
            "SELECT count(*)::text FROM test_crypt_person WHERE national_id IS NULL"
        )
        .await
        .as_deref(),
        Some("1"),
        "an empty value stays NULL"
    );
    tx.commit().await.unwrap();

    // a fresh transaction reads from the database, not from the cache of the create
    let mut tx = h.begin().await.unwrap();
    let people = tx.env().records("test_crypt.person").unwrap();
    let first = people.browse([ids[0]]).unwrap();
    assert_eq!(
        first.cell(&mut tx, "national_id").await.unwrap(),
        str_cell(CANARY)
    );
    first
        .write(
            &mut tx,
            RawVals::new().set_cell("national_id", str_cell("NEW-CANARY")),
        )
        .await
        .unwrap();
    tx.flush().await.unwrap();
    assert!(!column_contains(&mut tx, "NEW-CANARY").await);
    tx.commit().await.unwrap();

    let mut tx = h.begin().await.unwrap();
    let people = tx.env().records("test_crypt.person").unwrap();
    assert_eq!(
        people
            .browse([ids[0]])
            .unwrap()
            .cell(&mut tx, "national_id")
            .await
            .unwrap(),
        str_cell("NEW-CANARY")
    );
    // an envelope copied to another row of the same column still opens (row binding is a
    // follow-up), but a value that is not an envelope is refused by name
    tx.batch(&format!(
        "UPDATE test_crypt_person SET national_id = convert_to('plain', 'UTF8') WHERE id = {}",
        ids[1]
    ))
    .await
    .unwrap();
    tx.commit().await.unwrap();
    let mut tx = h.begin().await.unwrap();
    let people = tx.env().records("test_crypt.person").unwrap();
    let error = people
        .browse([ids[1]])
        .unwrap()
        .cell(&mut tx, "national_id")
        .await
        .unwrap_err();
    assert!(
        error
            .message()
            .contains("test_crypt.person.national_id is not an encrypted value"),
        "{}",
        error.message()
    );
    drop(tx);
    h.cleanup().await.unwrap();
}

#[tokio::test]
async fn conditions_ordering_and_grouping_are_refused() {
    let h = harness(true).await;
    let mut tx = h.begin().await.unwrap();
    let people = tx.env().records("test_crypt.person").unwrap();
    for operator in [Operator::Eq, Operator::ILike] {
        let domain = Domain::condition("national_id", operator, CANARY).unwrap();
        let error = people.search(&mut tx, &domain).await.unwrap_err();
        assert!(
            error
                .message()
                .contains("national_id of test_crypt.person is encrypted"),
            "{}",
            error.message()
        );
    }
    let error = people
        .search_with(
            &mut tx,
            &Domain::TRUE,
            &SearchOptions::new().order("national_id"),
        )
        .await
        .unwrap_err();
    assert!(error.message().contains("ordering"), "{}", error.message());
    let error = people
        .read_group(
            &mut tx,
            ReadGroup::new(Domain::TRUE).groupby(["national_id"]),
        )
        .await
        .unwrap_err();
    assert!(error.message().contains("grouping"), "{}", error.message());
    // other fields of the model search as before
    let domain = Domain::condition("name", Operator::Eq, "x").unwrap();
    people.search(&mut tx, &domain).await.unwrap();
    drop(tx);
    h.cleanup().await.unwrap();
}

#[tokio::test]
async fn a_field_that_becomes_encrypted_has_its_clear_values_sealed() {
    let h = harness(false).await;
    let mut tx = h.begin().await.unwrap();
    tx.batch(&format!(
        "INSERT INTO test_crypt_person (name, national_id) \
         VALUES ('a', '{CANARY}'), ('b', NULL), ('c', 'back\\slash é')"
    ))
    .await
    .unwrap();
    tx.commit().await.unwrap();

    let encrypted = orm(&h, person(true));
    let mut tx = encrypted.begin(SUPERUSER_ID).await.unwrap();
    tx.init_models(&[]).await.unwrap();
    tx.commit().await.unwrap();

    let mut tx = encrypted.begin(SUPERUSER_ID).await.unwrap();
    assert!(!column_contains(&mut tx, CANARY).await);
    let people = tx.env().records("test_crypt.person").unwrap();
    let all = people
        .search_with(&mut tx, &Domain::TRUE, &SearchOptions::new().order("name"))
        .await
        .unwrap();
    let mut values = Vec::new();
    for id in all.ids() {
        values.push(
            people
                .browse([id])
                .unwrap()
                .cell(&mut tx, "national_id")
                .await
                .unwrap(),
        );
    }
    assert_eq!(
        values,
        [str_cell(CANARY), Cell::Null, str_cell("back\\slash é")]
    );
    drop(tx);

    // declaring it plain again is refused before any DDL
    let plain = orm(&h, person(false));
    let mut tx = plain.begin(SUPERUSER_ID).await.unwrap();
    let error = tx.init_models(&[]).await.unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Programming);
    assert!(
        error.message().contains("no longer declared encrypted"),
        "{}",
        error.message()
    );
    drop(tx);
    h.cleanup().await.unwrap();
}

/// The numbers and the date of a pay slip, sealed or clear.
fn slip(encrypted: bool) -> ModelDecl {
    let fields = vec![
        FieldDecl::char("name"),
        FieldDecl::integer("grade").encrypted(encrypted),
        FieldDecl::float("rate").encrypted(encrypted),
        FieldDecl::float_digits("amount", Digits::Unrounded).encrypted(encrypted),
        FieldDecl::date("paid_on").encrypted(encrypted),
    ];
    ModelDecl::new("test_crypt", "test_crypt.slip").fields(Vec::leak(fields))
}

async fn slip_harness(encrypted: bool) -> Harness {
    keys();
    Harness::builder([&ADDON])
        .with_decls([slip(encrypted)])
        .build()
        .await
        .unwrap()
}

fn decimal(text: &str) -> Cell {
    Cell::Decimal(text.parse().unwrap())
}

fn date(year: i32, month: u32, day: u32) -> Cell {
    Cell::Date(Date::from_ymd(year, month, day).unwrap())
}

const SLIP_FIELDS: [&str; 4] = ["grade", "rate", "amount", "paid_on"];

/// The four sealed values of slip `id`, read from the database.
async fn slip_cells(tx: &mut Transaction, id: i64) -> Vec<Cell> {
    let slip = tx
        .env()
        .records("test_crypt.slip")
        .unwrap()
        .browse([id])
        .unwrap();
    let mut out = Vec::new();
    for field in SLIP_FIELDS {
        out.push(slip.cell(tx, field).await.unwrap());
    }
    out
}

#[tokio::test]
async fn numbers_and_dates_round_trip_in_envelopes_of_one_length() {
    let h = slip_harness(true).await;
    let mut tx = h.begin().await.unwrap();
    assert_eq!(
        one(
            &mut tx,
            "SELECT string_agg(DISTINCT udt_name::text, ',') FROM information_schema.columns \
             WHERE table_name = 'test_crypt_slip' \
             AND column_name IN ('grade', 'rate', 'amount', 'paid_on')"
        )
        .await
        .as_deref(),
        Some("bytea")
    );
    let rows = [
        [
            Cell::Int(7),
            Cell::Float(0.1 + 0.2),
            decimal("12345678901234567.89012345"),
            date(2026, 12, 9),
        ],
        [
            Cell::Int(-2_000_000_000),
            Cell::Float(-1.0e300),
            decimal("-0.05"),
            date(1900, 1, 1),
        ],
        // zero is a value, not an empty one
        [
            Cell::Int(0),
            Cell::Float(0.0),
            decimal("0"),
            date(1970, 1, 1),
        ],
    ];
    let mut vals: Vec<RawVals> = rows
        .iter()
        .map(|row| {
            SLIP_FIELDS
                .iter()
                .zip(row)
                .fold(RawVals::new(), |vals, (field, cell)| {
                    vals.set_cell(*field, cell.clone())
                })
        })
        .collect();
    vals.push(RawVals::new().set_cell("name", str_cell("empty")));
    let slips = tx.env().records("test_crypt.slip").unwrap();
    let ids = slips.create(&mut tx, vals).await.unwrap().ids();
    tx.commit().await.unwrap();

    // a fresh transaction reads from the database, not from the cache of the create
    let mut tx = h.begin().await.unwrap();
    for (id, row) in ids.iter().zip(&rows) {
        let cells = slip_cells(&mut tx, *id).await;
        assert_eq!(cells, row);
        // equal decimals can differ in their digits: 5.10 is not 5.1
        assert_eq!(format!("{:?}", cells[2]), format!("{:?}", row[2]));
    }
    assert_eq!(slip_cells(&mut tx, ids[3]).await, [const { Cell::Null }; 4]);
    for (field, clear_len) in [("grade", 5), ("rate", 9), ("amount", 14), ("paid_on", 5)] {
        // header (magic, version, key id) + nonce + clear form + tag, whatever the value
        let expected = (4 + "t1".len() + 24 + clear_len + 16).to_string();
        assert_eq!(
            one(
                &mut tx,
                &format!(
                    "SELECT string_agg(DISTINCT octet_length({field})::text, ',') \
                     FROM test_crypt_slip"
                )
            )
            .await
            .as_deref(),
            Some(expected.as_str()),
            "{field}"
        );
    }
    assert_eq!(
        one(
            &mut tx,
            "SELECT count(*)::text FROM test_crypt_slip WHERE amount IS NULL AND grade IS NULL"
        )
        .await
        .as_deref(),
        Some("1"),
        "an empty value stays NULL"
    );
    drop(tx);
    h.cleanup().await.unwrap();
}

#[tokio::test]
async fn a_sealed_number_is_not_summed_sorted_or_compared_in_sql() {
    let h = slip_harness(true).await;
    let mut tx = h.begin().await.unwrap();
    let slips = tx.env().records("test_crypt.slip").unwrap();
    let error = slips
        .read_group(
            &mut tx,
            ReadGroup::new(Domain::TRUE).aggregates(["amount:sum"]),
        )
        .await
        .unwrap_err();
    assert!(
        error
            .message()
            .contains("amount of test_crypt.slip is encrypted"),
        "{}",
        error.message()
    );
    let error = slips
        .search_with(
            &mut tx,
            &Domain::TRUE,
            &SearchOptions::new().order("amount"),
        )
        .await
        .unwrap_err();
    assert!(error.message().contains("ordering"), "{}", error.message());
    let error = slips
        .read_group(
            &mut tx,
            ReadGroup::new(Domain::TRUE).groupby(["paid_on:month"]),
        )
        .await
        .unwrap_err();
    assert!(error.message().contains("grouping"), "{}", error.message());
    let domain = Domain::condition("grade", Operator::Gt, 3).unwrap();
    let error = slips.search(&mut tx, &domain).await.unwrap_err();
    assert!(
        error
            .message()
            .contains("grade of test_crypt.slip is encrypted"),
        "{}",
        error.message()
    );
    // the web client is told not to offer what the database refuses
    let metadata = slips
        .fields_get(&mut tx, Some(&["amount", "name"]), None)
        .await
        .unwrap();
    assert_eq!(
        metadata["amount"]["sortable"],
        erp_fields::Value::Bool(false)
    );
    assert_eq!(
        metadata["amount"]["groupable"],
        erp_fields::Value::Bool(false)
    );
    assert!(!metadata["amount"].contains_key("aggregator"));
    assert_eq!(metadata["name"]["sortable"], erp_fields::Value::Bool(true));
    drop(tx);
    h.cleanup().await.unwrap();
}

#[tokio::test]
async fn reading_another_field_neither_fetches_nor_opens_a_sealed_one() {
    let h = slip_harness(true).await;
    let mut tx = h.begin().await.unwrap();
    let slips = tx.env().records("test_crypt.slip").unwrap();
    let id = slips
        .create(
            &mut tx,
            vec![
                RawVals::new()
                    .set_cell("name", str_cell("a"))
                    .set_cell("amount", decimal("1")),
            ],
        )
        .await
        .unwrap()
        .ids()[0];
    tx.flush().await.unwrap();
    // bytes that no key opens: any read of the column fails
    tx.batch("UPDATE test_crypt_slip SET amount = convert_to('not an envelope', 'UTF8')")
        .await
        .unwrap();
    tx.commit().await.unwrap();

    let mut tx = h.begin().await.unwrap();
    let slip = tx
        .env()
        .records("test_crypt.slip")
        .unwrap()
        .browse([id])
        .unwrap();
    assert_eq!(slip.cell(&mut tx, "name").await.unwrap(), str_cell("a"));
    let error = slip.cell(&mut tx, "amount").await.unwrap_err();
    assert!(
        error
            .message()
            .contains("test_crypt.slip.amount is not an encrypted value"),
        "{}",
        error.message()
    );
    drop(tx);
    h.cleanup().await.unwrap();
}

#[tokio::test]
async fn clear_numbers_and_dates_are_sealed_when_their_field_becomes_encrypted() {
    let h = slip_harness(false).await;
    let mut tx = h.begin().await.unwrap();
    // the session settings a conversion must not follow
    tx.batch(
        "INSERT INTO test_crypt_slip (name, grade, rate, amount, paid_on) VALUES \
         ('a', 7, 0.1::float8 + 0.2::float8, 12345678901234567.89012345, '2026-12-09'), \
         ('b', -2000000000, -1e300, -0.05, '1900-01-01'), \
         ('c', NULL, NULL, NULL, NULL), \
         ('d', 0, 0, 5.10, '1970-01-01'), \
         ('e', 1, 1, 1, '12000-01-01')",
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();

    let encrypted = orm(&h, slip(true));
    let mut tx = encrypted.begin(SUPERUSER_ID).await.unwrap();
    tx.batch("SET LOCAL DateStyle = 'German, DMY'; SET LOCAL extra_float_digits = -15")
        .await
        .unwrap();
    tx.init_models(&[]).await.unwrap();
    tx.commit().await.unwrap();

    let mut tx = encrypted.begin(SUPERUSER_ID).await.unwrap();
    let slips = tx.env().records("test_crypt.slip").unwrap();
    let ids = slips
        .search_with(&mut tx, &Domain::TRUE, &SearchOptions::new().order("name"))
        .await
        .unwrap()
        .ids();
    let expected = [
        [
            Cell::Int(7),
            Cell::Float(0.1 + 0.2),
            decimal("12345678901234567.89012345"),
            date(2026, 12, 9),
        ],
        [
            Cell::Int(-2_000_000_000),
            Cell::Float(-1.0e300),
            decimal("-0.05"),
            date(1900, 1, 1),
        ],
        [const { Cell::Null }; 4],
        [
            Cell::Int(0),
            Cell::Float(0.0),
            decimal("5.10"),
            date(1970, 1, 1),
        ],
        // a year of five digits
        [
            Cell::Int(1),
            Cell::Float(1.0),
            decimal("1"),
            date(12000, 1, 1),
        ],
    ];
    for (id, row) in ids.iter().zip(&expected) {
        let cells = slip_cells(&mut tx, *id).await;
        assert_eq!(cells, row);
        assert_eq!(format!("{:?}", cells[2]), format!("{:?}", row[2]));
    }
    drop(tx);

    // declaring them plain again is refused before any DDL
    let plain = orm(&h, slip(false));
    let mut tx = plain.begin(SUPERUSER_ID).await.unwrap();
    let error = tx.init_models(&[]).await.unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Programming);
    assert!(
        error.message().contains("no longer declared encrypted"),
        "{}",
        error.message()
    );
    drop(tx);
    h.cleanup().await.unwrap();
}

/// A wage whose encryption the deployment decides.
fn wage_orm(h: &Harness, keyed: bool) -> Orm {
    let registry = RegistryBuilder::new([&ADDON])
        .with_decls([&*Box::leak(Box::new(wage()))])
        .field_keys(keyed)
        .build()
        .unwrap();
    h.orm().rebuild(Arc::new(registry)).build().unwrap()
}

fn wage() -> ModelDecl {
    let fields = vec![
        FieldDecl::char("name"),
        FieldDecl::float_digits("amount", Digits::Unrounded).encrypted_if_keyed(true),
    ];
    ModelDecl::new("test_crypt", "test_crypt.wage").fields(Vec::leak(fields))
}

async fn wage_column_type(tx: &mut Transaction) -> Option<String> {
    one(
        tx,
        "SELECT t.typname::text FROM pg_attribute a JOIN pg_type t ON t.oid = a.atttypid \
         WHERE a.attrelid = 'test_crypt_wage'::regclass AND a.attname = 'amount'",
    )
    .await
}

#[tokio::test]
async fn an_encrypted_if_keyed_field_is_clear_without_keys_and_sealed_with_them() {
    // the process has keys for the second half; each registry says which node it is composed for
    keys();
    let h = Harness::builder([&ADDON])
        .with_decls([wage()])
        .build()
        .await
        .unwrap();

    // a node without keys: a clear column the database sums
    let mut tx = h.begin().await.unwrap();
    assert_eq!(wage_column_type(&mut tx).await.as_deref(), Some("numeric"));
    tx.batch("INSERT INTO test_crypt_wage (name, amount) VALUES ('a', 1500.25), ('b', 2500.50)")
        .await
        .unwrap();
    let wages = tx.env().records("test_crypt.wage").unwrap();
    let total = wages
        .read_group(
            &mut tx,
            ReadGroup::new(Domain::TRUE).aggregates(["amount:sum"]),
        )
        .await
        .unwrap();
    assert_eq!(
        total,
        [[erp_fields::Value::Decimal("4000.75".parse().unwrap())]]
    );
    tx.check_keyed_columns(true).await.unwrap();
    tx.commit().await.unwrap();
    drop(tx);

    // the node gets keys: it does not serve the clear column, the upgrade seals it
    let keyed = wage_orm(&h, true);
    let mut tx = keyed.begin(SUPERUSER_ID).await.unwrap();
    let error = tx.check_keyed_columns(true).await.unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Programming);
    assert!(
        error
            .message()
            .contains("test_crypt.wage.amount: this process has field keys")
            && error.message().contains("erp module upgrade"),
        "{}",
        error.message()
    );
    // the load before that upgrade is let through
    tx.check_keyed_columns(false).await.unwrap();
    tx.init_models(&[]).await.unwrap();
    assert_eq!(wage_column_type(&mut tx).await.as_deref(), Some("bytea"));
    tx.check_keyed_columns(true).await.unwrap();
    let wages = tx.env().records("test_crypt.wage").unwrap();
    let ids = wages
        .search_with(&mut tx, &Domain::TRUE, &SearchOptions::new().order("name"))
        .await
        .unwrap()
        .ids();
    let mut amounts = Vec::new();
    for id in ids {
        amounts.push(
            wages
                .browse([id])
                .unwrap()
                .cell(&mut tx, "amount")
                .await
                .unwrap(),
        );
    }
    assert_eq!(amounts, [decimal("1500.25"), decimal("2500.50")]);
    tx.commit().await.unwrap();
    drop(tx);

    // a node without keys refuses the sealed database, when it loads it and in schema sync
    let unkeyed = wage_orm(&h, false);
    let mut tx = unkeyed.begin(SUPERUSER_ID).await.unwrap();
    for serving in [false, true] {
        let error = tx.check_keyed_columns(serving).await.unwrap_err();
        assert!(
            error
                .message()
                .contains("test_crypt.wage.amount: the column holds encrypted values")
                && error.message().contains("field_key_file"),
            "{}",
            error.message()
        );
    }
    let error = tx.init_models(&[]).await.unwrap_err();
    assert!(
        error.message().contains("this process has no field keys"),
        "{}",
        error.message()
    );
    drop(tx);
    h.cleanup().await.unwrap();
}

/// The middle of the samples, in milliseconds.
fn median_ms(samples: &mut [f64]) -> f64 {
    samples.sort_by(f64::total_cmp);
    samples[samples.len() / 2] * 1000.0
}

/// The same rows with a clear and with a sealed amount (30 rules for 1,000 employees): creating
/// them, listing 10,000 of them with and without the amount, the total of each rule (summed by
/// the database for the clear amount, by the application for the sealed one), and reading then
/// saving the 30 lines of one slip. Reproduce with `--ignored --nocapture`; the clear model is
/// the baseline of the sealed one.
#[tokio::test]
#[ignore = "PostgreSQL field-encryption performance measurement"]
async fn measure_reads_and_writes_of_a_sealed_amount() {
    use std::time::Instant;
    const ROWS: usize = 30_000;
    const LISTED: usize = 10_000;
    const SAMPLES: usize = 7;
    for encrypted in [false, true] {
        let h = slip_harness(encrypted).await;
        let mut tx = h.begin().await.unwrap();
        let vals = (0..ROWS)
            .map(|n| {
                RawVals::new()
                    .set_cell("name", str_cell(&format!("R{:02}", n % 30)))
                    .set_cell("amount", decimal(&format!("{}.25", n * 137)))
            })
            .collect();
        let start = Instant::now();
        let slips = tx.env().records("test_crypt.slip").unwrap();
        let ids = slips.create(&mut tx, vals).await.unwrap().ids();
        tx.commit().await.unwrap();
        let create_ms = start.elapsed().as_secs_f64() * 1000.0;
        drop(tx);

        let mut report = Vec::new();
        for (what, fields) in [
            ("list with the amount", &["name", "amount"][..]),
            ("list without the amount", &["name"][..]),
        ] {
            let mut times = Vec::new();
            let mut statements = 0;
            for _ in 0..SAMPLES {
                let mut tx = h.begin().await.unwrap();
                let slips = tx.env().records("test_crypt.slip").unwrap();
                let before = tx.query_count();
                let start = Instant::now();
                let rows = slips
                    .browse(ids[..LISTED].to_vec())
                    .unwrap()
                    .read_with(&mut tx, fields, erp_sdk::Load::Raw)
                    .await
                    .unwrap();
                times.push(start.elapsed().as_secs_f64());
                statements = tx.query_count() - before;
                assert_eq!(rows.len(), LISTED);
            }
            report.push(format!(
                "{what}: {:.2} ms, {statements} statements",
                median_ms(&mut times)
            ));
        }
        let mut times = Vec::new();
        let mut statements = 0;
        for _ in 0..SAMPLES {
            let mut tx = h.begin().await.unwrap();
            let slips = tx.env().records("test_crypt.slip").unwrap();
            let before = tx.query_count();
            let start = Instant::now();
            let rules = if encrypted {
                let mut totals = std::collections::BTreeMap::new();
                for row in slips
                    .search(&mut tx, &Domain::TRUE)
                    .await
                    .unwrap()
                    .read_with(&mut tx, &["name", "amount"], erp_sdk::Load::Raw)
                    .await
                    .unwrap()
                {
                    let erp_fields::Value::Decimal(amount) = row["amount"] else {
                        panic!("not a decimal: {:?}", row["amount"]);
                    };
                    *totals
                        .entry(format!("{:?}", row["name"]))
                        .or_insert(erp_sdk::Decimal::ZERO) += amount;
                }
                totals.len()
            } else {
                slips
                    .read_group(
                        &mut tx,
                        ReadGroup::new(Domain::TRUE)
                            .groupby(["name"])
                            .aggregates(["amount:sum"]),
                    )
                    .await
                    .unwrap()
                    .len()
            };
            times.push(start.elapsed().as_secs_f64());
            statements = tx.query_count() - before;
            assert_eq!(rules, 30);
        }
        report.push(format!(
            "total of each rule over {ROWS} rows: {:.2} ms, {statements} statements",
            median_ms(&mut times)
        ));
        let mut times = Vec::new();
        let mut statements = 0;
        for sample in 0..SAMPLES {
            let mut tx = h.begin().await.unwrap();
            let lines = tx
                .env()
                .records("test_crypt.slip")
                .unwrap()
                .browse(ids[sample * 30..sample * 30 + 30].to_vec())
                .unwrap();
            let before = tx.query_count();
            let start = Instant::now();
            lines
                .read_with(&mut tx, &["name", "amount"], erp_sdk::Load::Raw)
                .await
                .unwrap();
            for id in lines.ids() {
                lines
                    .browse([id])
                    .unwrap()
                    .write(&mut tx, RawVals::new().set_cell("amount", decimal("7.50")))
                    .await
                    .unwrap();
            }
            tx.flush().await.unwrap();
            statements = tx.query_count() - before;
            tx.commit().await.unwrap();
            times.push(start.elapsed().as_secs_f64());
        }
        report.push(format!(
            "open and save 30 lines: {:.2} ms, {statements} statements",
            median_ms(&mut times)
        ));
        let mut tx = h.begin().await.unwrap();
        let size = one(
            &mut tx,
            "SELECT pg_total_relation_size('test_crypt_slip')::text",
        )
        .await
        .unwrap();
        drop(tx);
        eprintln!(
            "encrypted={encrypted}: create {ROWS} rows {create_ms:.2} ms; {}; table {size} bytes",
            report.join("; ")
        );
        h.cleanup().await.unwrap();
    }
}

#[erp_sdk::__private::linkme::distributed_slice(erp_registry::VAULTS)]
#[linkme(crate = erp_sdk::__private::linkme)]
static TEST_VAULT: erp_registry::VaultDecl = erp_registry::VaultDecl {
    name: "test_crypt.pay",
    member_group: "test_crypt.member",
    steward_group: "test_crypt.steward",
    suspended_rules: &[],
};

#[tokio::test]
async fn owner_cutover_and_rotation_cover_multiple_columns_and_an_empty_value() {
    use erp_orm::{Elevation, UserId, field_encryption::VaultKey};
    let vault = TEST_VAULT.name;
    let user = UserId::new(31).unwrap();
    let first = || VaultKey::new(vault, 1, [31; 32]).unwrap();
    let second = || VaultKey::new(vault, 2, [72; 32]).unwrap();
    keys();
    let h = harness(false).await;
    let fields = const {
        &[
            FieldDecl::char("name"),
            FieldDecl::char("rate").vault(TEST_VAULT.name),
            FieldDecl::char("memo").vault(TEST_VAULT.name),
        ]
    };
    let decl = Box::leak(Box::new(
        ModelDecl::new("test_crypt", "test_crypt.pay").fields(fields),
    ));
    let registry = RegistryBuilder::new([&ADDON])
        .with_decls([&*decl])
        .field_keys(true)
        .build()
        .unwrap();
    let orm = h.orm().rebuild(Arc::new(registry)).build().unwrap();
    let mut owner = orm.begin(SUPERUSER_ID).await.unwrap();
    owner.init_models(&[]).await.unwrap();
    let id = owner
        .env()
        .records("test_crypt.pay")
        .unwrap()
        .create(
            &mut owner,
            vec![
                RawVals::new()
                    .set_cell("name", str_cell("Sample"))
                    .set_cell("rate", str_cell("420.10")),
            ],
        )
        .await
        .unwrap()
        .ids()[0];
    owner.commit().await.unwrap();
    let mut read = orm
        .begin_opts(
            erp_orm::BeginOptions::new(SUPERUSER_ID)
                .read_only("test_crypt.pay.read")
                .on_primary(),
        )
        .await
        .unwrap();
    let env = read.env();
    assert!(
        read.has_field_access(&env, "test_crypt.pay", "rate", erp_orm::FieldOp::Read)
            .await
            .unwrap()
    );
    let pay = env.records("test_crypt.pay").unwrap().browse([id]).unwrap();
    assert_eq!(
        pay.cell(&mut read, "rate").await.unwrap(),
        str_cell("420.10")
    );
    let raw = read
        .query(
            "SELECT pg_try_advisory_xact_lock_shared(34891::bigint)",
            &[],
        )
        .await
        .unwrap_err();
    assert_eq!(raw.kind(), ErrorKind::Programming);
    read.rollback().await.unwrap();
    drop(read);
    owner
        .execute(
            "INSERT INTO ir_vault(name,epoch,active,recovery) VALUES($1,1,true,''::bytea)",
            &[&vault],
        )
        .await
        .unwrap();
    owner.reseal_vault(None, &first()).await.unwrap();
    owner.commit().await.unwrap();

    let mut member = orm.begin(user).await.unwrap();
    let pay = member
        .env()
        .sudo(true)
        .records("test_crypt.pay")
        .unwrap()
        .browse([id])
        .unwrap();
    assert_eq!(
        member.env().sudo(true).principal().elevation(),
        &Elevation::Full
    );
    let denied = pay.cell(&mut member, "memo").await.unwrap_err();
    assert_eq!(
        denied.condition(),
        Some(erp_fields::Condition::NotVaultMember)
    );
    member.bind_vault_key(user, first()).unwrap();
    assert_eq!(pay.cell(&mut member, "memo").await.unwrap(), Cell::Null);
    assert_eq!(
        pay.cell(&mut member, "rate").await.unwrap(),
        str_cell("420.10")
    );
    // A field already filled by sudo remains locked to an untrusted action.
    let locked = member
        .without_vault_keys(async |tx| pay.cell(tx, "rate").await)
        .await
        .unwrap_err();
    assert!(matches!(
        locked.condition(),
        Some(erp_fields::Condition::NotVaultMember | erp_fields::Condition::VaultLocked)
    ));
    member.rollback().await.unwrap();

    owner
        .execute("UPDATE ir_vault SET epoch=2 WHERE name=$1", &[&vault])
        .await
        .unwrap();
    let wrong = VaultKey::new(vault, 1, [81; 32]).unwrap();
    assert!(owner.reseal_vault(Some(&wrong), &second()).await.is_err());
    owner.rollback().await.unwrap();
    owner
        .execute("UPDATE ir_vault SET epoch=2 WHERE name=$1", &[&vault])
        .await
        .unwrap();
    owner.reseal_vault(Some(&first()), &second()).await.unwrap();
    owner.commit().await.unwrap();
    let bytes: Vec<u8> = owner
        .query("SELECT rate FROM test_crypt_pay", &[])
        .await
        .unwrap()[0]
        .get(0);
    assert!(
        FieldKeys::parse(KEYS)
            .unwrap()
            .open("test_crypt.pay", "rate", &bytes)
            .is_err()
    );
    assert!(
        owner
            .execute("UPDATE test_crypt_pay SET rate=$1", &[&vec![13u8; 64]])
            .await
            .is_err()
    );
    owner.rollback().await.unwrap();
    drop(member);
    drop(owner);
    drop(orm);
    h.cleanup().await.unwrap();
}
