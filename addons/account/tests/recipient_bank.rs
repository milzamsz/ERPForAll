// SPDX-License-Identifier: MIT OR Apache-2.0
//! The recipient bank account of invoices and bills (`account.move.partner_bank_id`): a customer
//! invoice or vendor credit note takes the company's bank account, a vendor bill or customer credit
//! note the partner's; another owner's account is refused, a new vendor brings its account, an
//! archived account cannot be confirmed, and a used account keeps its owner and cannot be deleted.
//! A payment that sends money (`account.payment.partner_bank_id`) follows the partner's side.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "tests"
)]
use erp_addon_account::invoice::post::check_postable;
use erp_sdk::prelude::*;
use erp_sdk::{Command, ErrorKind};
use erp_testkit::Harness;

async fn harness() -> Harness {
    Harness::builder([
        &erp_addon_base::ADDON,
        &erp_addon_web::ADDON,
        &erp_addon_uom::ADDON,
        &erp_addon_product::ADDON,
        &erp_addon_analytic::ADDON,
        &erp_addon_account::ADDON,
    ])
    .require_sql_objects([&erp_addon_account::reconcile::history_guard::MANIFEST])
    .schema_sync_options(erp_testkit::SchemaSyncOptions::inline().lifecycle(true))
    .build()
    .await
    .unwrap()
}

fn text(value: &str) -> Cell {
    Cell::Str(value.into())
}

fn d(value: &str) -> Decimal {
    value.parse().unwrap()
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
    let vals = RawVals::new()
        .set_cell("name", text(name))
        .set_cell("currency_id", Cell::Id(currency));
    tx.env()
        .records("res.company")
        .unwrap()
        .create(tx, vec![vals])
        .await
        .unwrap()
        .ids()[0]
}

/// A branch of `parent`: it takes its root company's currency.
async fn branch(tx: &mut Transaction, name: &str, parent: i64) -> i64 {
    let vals = RawVals::new()
        .set_cell("name", text(name))
        .set_cell("parent_id", Cell::Id(parent));
    tx.env()
        .records("res.company")
        .unwrap()
        .create(tx, vec![vals])
        .await
        .unwrap()
        .ids()[0]
}

async fn company_partner(tx: &mut Transaction, company: i64) -> i64 {
    match tx
        .env()
        .records("res.company")
        .unwrap()
        .browse([company])
        .unwrap()
        .cell(tx, "partner_id")
        .await
        .unwrap()
    {
        Cell::Id(id) => id,
        other => panic!("the company partner is {other:?}"),
    }
}

/// A journal written directly: the journal rules read declared settings that a harness without
/// data files does not install.
async fn journal(
    tx: &mut Transaction,
    company: i64,
    code: &str,
    kind: &str,
    default_account: Option<i64>,
) -> i64 {
    tx.query(
        "INSERT INTO account_journal (name, code, active, type, company_id, sequence, \
         refund_sequence, payment_sequence, sequence_reset, sequence_padding, color, show_on_dashboard, \
         default_account_id) \
         VALUES (jsonb_build_object('en_US', $2::text), $2::text, true, $3::text, $1, 10, \
         false, false, 'month', 4, 0, true, $4) RETURNING id::int8",
        &[&company, &code, &kind, &default_account],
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

async fn partner(tx: &mut Transaction, name: &str) -> i64 {
    tx.env()
        .records("res.partner")
        .unwrap()
        .create(tx, vec![RawVals::new().set_cell("name", text(name))])
        .await
        .unwrap()
        .ids()[0]
}

/// A contact of `parent`, created in `company` (the address sync reads company-dependent fields).
async fn contact(tx: &mut Transaction, company: i64, name: &str, parent: i64) -> i64 {
    tx.env()
        .with_company(company)
        .unwrap()
        .records("res.partner")
        .unwrap()
        .create(
            tx,
            vec![
                RawVals::new()
                    .set_cell("name", text(name))
                    .set_cell("parent_id", Cell::Id(parent)),
            ],
        )
        .await
        .unwrap()
        .ids()[0]
}

/// A company with sale, purchase and miscellaneous journals and their accounts.
struct Books {
    company: i64,
    /// The partner of the company: owner of its bank accounts.
    company_partner: i64,
    purchase: i64,
    general: i64,
}

async fn books(tx: &mut Transaction, name: &str) -> Books {
    let company = company(tx, name).await;
    let income = account(tx, company, "400000", "income").await;
    let expense = account(tx, company, "600000", "expense").await;
    account(tx, company, "121000", "asset_receivable").await;
    account(tx, company, "211000", "liability_payable").await;
    journal(tx, company, "INV", "sale", Some(income)).await;
    let purchase = journal(tx, company, "BILL", "purchase", Some(expense)).await;
    let general = journal(tx, company, "MISC", "general", None).await;
    let company_partner = company_partner(tx, company).await;
    Books {
        company,
        company_partner,
        purchase,
        general,
    }
}

/// A bank account of `owner`, active, for every company.
fn bank_vals(owner: i64, number: &str) -> RawVals {
    RawVals::new()
        .set_cell("partner_id", Cell::Id(owner))
        .set_cell("account_number", text(number))
}

async fn bank(tx: &mut Transaction, vals: RawVals) -> i64 {
    tx.env()
        .records("res.partner.bank")
        .unwrap()
        .create(tx, vec![vals])
        .await
        .unwrap()
        .ids()[0]
}

fn banks(tx: &Transaction) -> Records {
    tx.env().records("res.partner.bank").unwrap()
}

fn moves(tx: &Transaction, company: i64) -> Records {
    tx.env()
        .with_company(company)
        .unwrap()
        .records("account.move")
        .unwrap()
}

fn product_line() -> Command {
    Command::create(
        RawVals::new()
            .set_cell("name", text("Consulting"))
            .set_cell("quantity", Cell::Decimal(d("1")))
            .set_cell("price_unit", Cell::Decimal(d("100"))),
    )
}

fn invoice(move_type: &str, partner: i64) -> RawVals {
    RawVals::new()
        .set_cell("move_type", text(move_type))
        .set_cell("partner_id", Cell::Id(partner))
        .set_cell(
            "invoice_date",
            Cell::Date(Date::parse_odoo("2026-11-16").unwrap()),
        )
        .set_commands("invoice_line_ids", [product_line()])
}

async fn create(tx: &mut Transaction, company: i64, vals: RawVals) -> Records {
    moves(tx, company).create(tx, vec![vals]).await.unwrap()
}

/// Creates the entry in a savepoint and flushes it, so a constraint surfaces here.
async fn try_create(tx: &mut Transaction, company: i64, vals: RawVals) -> Result<Records> {
    let model = moves(tx, company);
    tx.savepoint(async move |tx| {
        let created = model.create(tx, vec![vals]).await?;
        tx.flush().await?;
        Ok(created)
    })
    .await
}

async fn recipient(tx: &mut Transaction, entry: &Records) -> Option<i64> {
    match entry.cell(tx, "partner_bank_id").await.unwrap() {
        Cell::Id(id) => Some(id),
        Cell::Null | Cell::Bool(false) => None,
        other => panic!("partner_bank_id is {other:?}"),
    }
}

fn assert_refused(error: &Error, message: &str) {
    assert_eq!(error.kind(), ErrorKind::Validation, "{error}");
    assert!(error.message().contains(message), "{error}");
}

#[tokio::test]
async fn customer_documents_take_the_company_bank_account() {
    let h = harness().await;
    let mut tx = h.begin().await.unwrap();
    let b = books(&mut tx, "Inbound").await;
    let other = company(&mut tx, "Inbound elsewhere").await;
    bank(
        &mut tx,
        bank_vals(b.company_partner, "20").set_cell("sequence", Cell::Int(20)),
    )
    .await;
    let first = bank(
        &mut tx,
        bank_vals(b.company_partner, "10")
            .set_cell("sequence", Cell::Int(10))
            .set_cell("company_id", Cell::Id(b.company)),
    )
    .await;
    bank(
        &mut tx,
        bank_vals(b.company_partner, "1")
            .set_cell("sequence", Cell::Int(1))
            .set_cell("active", Cell::Bool(false)),
    )
    .await;
    bank(
        &mut tx,
        bank_vals(b.company_partner, "5")
            .set_cell("sequence", Cell::Int(5))
            .set_cell("company_id", Cell::Id(other)),
    )
    .await;
    let customer = partner(&mut tx, "Inbound customer").await;
    let vendor = partner(&mut tx, "Inbound vendor").await;
    bank(&mut tx, bank_vals(vendor, "VENDOR-1")).await;
    let invoice_entry = create(&mut tx, b.company, invoice("out_invoice", customer)).await;
    assert_eq!(recipient(&mut tx, &invoice_entry).await, Some(first));
    let vendor_refund = create(&mut tx, b.company, invoice("in_refund", vendor)).await;
    assert_eq!(recipient(&mut tx, &vendor_refund).await, Some(first));
    assert_eq!(
        invoice_entry
            .cell(&mut tx, "bank_partner_id")
            .await
            .unwrap(),
        Cell::Id(b.company_partner)
    );
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}

#[tokio::test]
async fn vendor_documents_take_the_partner_bank_account() {
    let h = harness().await;
    let mut tx = h.begin().await.unwrap();
    let b = books(&mut tx, "Outbound").await;
    bank(&mut tx, bank_vals(b.company_partner, "COMPANY-1")).await;
    let vendor = partner(&mut tx, "Outbound vendor").await;
    let clerk = contact(&mut tx, b.company, "Outbound vendor clerk", vendor).await;
    let vendor_bank = bank(&mut tx, bank_vals(vendor, "VENDOR-1")).await;
    let customer = partner(&mut tx, "Outbound customer").await;
    let customer_bank = bank(&mut tx, bank_vals(customer, "CUSTOMER-1")).await;
    let bill = create(&mut tx, b.company, invoice("in_invoice", clerk)).await;
    assert_eq!(recipient(&mut tx, &bill).await, Some(vendor_bank));
    assert_eq!(
        bill.cell(&mut tx, "bank_partner_id").await.unwrap(),
        Cell::Id(vendor)
    );
    let refund = create(&mut tx, b.company, invoice("out_refund", customer)).await;
    assert_eq!(recipient(&mut tx, &refund).await, Some(customer_bank));
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}

#[tokio::test]
async fn an_explicit_empty_bank_stays_empty() {
    let h = harness().await;
    let mut tx = h.begin().await.unwrap();
    let b = books(&mut tx, "Empty").await;
    bank(&mut tx, bank_vals(b.company_partner, "COMPANY-1")).await;
    let customer = partner(&mut tx, "Empty customer").await;
    let entry = create(
        &mut tx,
        b.company,
        invoice("out_invoice", customer).set_cell("partner_bank_id", Cell::Null),
    )
    .await;
    assert_eq!(recipient(&mut tx, &entry).await, None);
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}

#[tokio::test]
async fn a_bank_account_of_another_owner_is_refused() {
    let h = harness().await;
    let mut tx = h.begin().await.unwrap();
    let b = books(&mut tx, "Owners").await;
    let company_bank = bank(&mut tx, bank_vals(b.company_partner, "COMPANY-1")).await;
    let vendor = partner(&mut tx, "Owners vendor").await;
    let vendor_bank = bank(&mut tx, bank_vals(vendor, "VENDOR-1")).await;
    let stranger = partner(&mut tx, "Owners stranger").await;
    let stranger_bank = bank(&mut tx, bank_vals(stranger, "STRANGER-1")).await;

    let error = try_create(
        &mut tx,
        b.company,
        invoice("in_invoice", vendor).set_cell("partner_bank_id", Cell::Id(stranger_bank)),
    )
    .await
    .expect_err("a bill paid to a stranger's account");
    assert_refused(
        &error,
        "The recipient bank account of a vendor bill or customer credit note must be a bank \
         account of its vendor or customer.",
    );
    let error = try_create(
        &mut tx,
        b.company,
        invoice("out_invoice", vendor).set_cell("partner_bank_id", Cell::Id(vendor_bank)),
    )
    .await
    .expect_err("a customer invoice paid to the customer's account");
    assert_refused(
        &error,
        "The recipient bank account of a customer invoice or vendor credit note must be one of \
         the company's own bank accounts.",
    );
    let mut no_partner =
        invoice("in_invoice", vendor).set_cell("partner_bank_id", Cell::Id(vendor_bank));
    no_partner.remove("partner_id");
    let error = try_create(&mut tx, b.company, no_partner)
        .await
        .expect_err("a bill with a bank account and no vendor");
    assert_refused(
        &error,
        "Choose the vendor or customer before the recipient bank account.",
    );
    let error = try_create(
        &mut tx,
        b.company,
        RawVals::new()
            .set_cell("move_type", text("entry"))
            .set_cell("journal_id", Cell::Id(b.general))
            .set_cell("partner_bank_id", Cell::Id(company_bank)),
    )
    .await
    .expect_err("a journal entry with a bank account");
    assert_refused(
        &error,
        "Only invoices, bills and credit notes have a recipient bank account; journal entries do \
         not.",
    );
    assert_eq!(error.fields(), ["partner_bank_id"], "{error}");
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}

#[tokio::test]
async fn a_new_vendor_brings_its_bank_account() {
    let h = harness().await;
    let mut tx = h.begin().await.unwrap();
    let b = books(&mut tx, "New vendor").await;
    let first = partner(&mut tx, "First vendor").await;
    let second = partner(&mut tx, "Second vendor").await;
    let second_bank = bank(&mut tx, bank_vals(second, "SECOND-1")).await;
    let third = partner(&mut tx, "Third vendor").await;
    let bill = create(&mut tx, b.company, invoice("in_invoice", first)).await;
    assert_eq!(recipient(&mut tx, &bill).await, None);
    bill.write(
        &mut tx,
        RawVals::new().set_cell("partner_id", Cell::Id(second)),
    )
    .await
    .unwrap();
    assert_eq!(recipient(&mut tx, &bill).await, Some(second_bank));
    bill.write(
        &mut tx,
        RawVals::new().set_cell("partner_id", Cell::Id(third)),
    )
    .await
    .unwrap();
    assert_eq!(recipient(&mut tx, &bill).await, None);
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}

#[tokio::test]
async fn posting_refuses_an_archived_recipient_bank_account() {
    let h = harness().await;
    let mut tx = h.begin().await.unwrap();
    let b = books(&mut tx, "Archived").await;
    let vendor = partner(&mut tx, "Archived vendor").await;
    let vendor_bank = bank(&mut tx, bank_vals(vendor, "ARCHIVED-1")).await;
    let bill = create(&mut tx, b.company, invoice("in_invoice", vendor)).await;
    assert_eq!(recipient(&mut tx, &bill).await, Some(vendor_bank));
    banks(&tx)
        .browse([vendor_bank])
        .unwrap()
        .write(
            &mut tx,
            RawVals::new().set_cell("active", Cell::Bool(false)),
        )
        .await
        .unwrap();
    let error = bill
        .call::<(), ()>(&mut tx, "action_post", ())
        .await
        .expect_err("an archived recipient bank account");
    assert_eq!(error.kind(), ErrorKind::UserError, "{error}");
    let expected = format!(
        "Bill {}: the recipient bank account is archived or unavailable for this document; choose an active account before confirming.",
        bill.ids()[0]
    );
    assert!(error.message().contains(&expected), "{error}");
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}

#[tokio::test]
async fn posting_rechecks_the_selected_banks_company_without_disclosing_the_number() {
    let h = harness().await;
    let mut tx = h.begin().await.unwrap();
    let b = books(&mut tx, "Original company").await;
    let other = company(&mut tx, "Other company").await;
    let vendor = partner(&mut tx, "Original vendor").await;
    let bank_id = bank(&mut tx, bank_vals(vendor, "PRIVATE-999")).await;
    let bill = create(&mut tx, b.company, invoice("in_invoice", vendor)).await;
    assert_eq!(recipient(&mut tx, &bill).await, Some(bank_id));
    banks(&tx)
        .browse([bank_id])
        .unwrap()
        .write(
            &mut tx,
            RawVals::new().set_cell("company_id", Cell::Id(other)),
        )
        .await
        .unwrap();
    let error = bill
        .call::<(), ()>(&mut tx, "action_post", ())
        .await
        .expect_err("account has moved outside the company");
    assert!(
        error.message().contains("unavailable") && !error.message().contains("PRIVATE-999"),
        "{error}"
    );
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}

#[tokio::test]
async fn automatic_bank_selection_ignores_archived_accounts_even_with_active_test_disabled() {
    let h = harness().await;
    let mut tx = h.begin().await.unwrap();
    let b = books(&mut tx, "Active selection").await;
    let vendor = partner(&mut tx, "Vendor").await;
    bank(
        &mut tx,
        bank_vals(vendor, "ARCHIVED-FIRST")
            .set_cell("sequence", Cell::Int(1))
            .set_cell("active", Cell::Bool(false)),
    )
    .await;
    let active = bank(&mut tx, bank_vals(vendor, "ACTIVE-SECOND")).await;
    let bill = moves(&tx, b.company)
        .with_context([("active_test", Value::Bool(false))])
        .create(&mut tx, vec![invoice("in_invoice", vendor)])
        .await
        .unwrap();
    assert_eq!(recipient(&mut tx, &bill).await, Some(active));
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}

#[tokio::test]
async fn default_get_proposes_the_company_bank_on_a_new_customer_invoice() {
    let h = harness().await;
    let mut tx = h.begin().await.unwrap();
    let b = books(&mut tx, "Defaults").await;
    let company_bank = bank(&mut tx, bank_vals(b.company_partner, "COMPANY-1")).await;
    let want = ["company_id", "move_type", "partner_bank_id"]
        .map(str::to_owned)
        .to_vec();
    let customer_invoice =
        moves(&tx, b.company).with_context([("default_move_type", Value::str("out_invoice"))]);
    let defaults: erp_sdk::ValueMap = customer_invoice
        .call(&mut tx, "default_get", (want.clone(),))
        .await
        .unwrap();
    assert_eq!(
        defaults.get("partner_bank_id"),
        Some(&Value::Int(company_bank))
    );
    let vendor_bill =
        moves(&tx, b.company).with_context([("default_move_type", Value::str("in_invoice"))]);
    let defaults: erp_sdk::ValueMap = vendor_bill
        .call(&mut tx, "default_get", (want,))
        .await
        .unwrap();
    assert_eq!(defaults.get("partner_bank_id"), None);
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}

fn obj(entries: Vec<(&str, Value)>) -> Value {
    let mut map = erp_sdk::ValueMap::new();
    for (k, v) in entries {
        map.insert(k.to_owned(), v);
    }
    Value::Map(std::sync::Arc::new(map))
}

/// The `partner_bank_id` the form's onchange of `field` proposes for a draft with `values`.
async fn proposed_bank(
    tx: &mut Transaction,
    company: i64,
    values: Vec<(&str, Value)>,
    field: &str,
) -> Value {
    proposed_on(tx, "account.move", company, values, field).await
}

/// [`proposed_bank`] on the form of `model`.
async fn proposed_on(
    tx: &mut Transaction,
    model: &str,
    company: i64,
    values: Vec<(&str, Value)>,
    field: &str,
) -> Value {
    let env = tx.env().with_company(company).unwrap();
    let result = env
        .records(model)
        .unwrap()
        .web_call(
            tx,
            "onchange",
            &obj(vec![
                ("values", obj(values)),
                ("field_names", Value::list([Value::str(field)])),
                ("fields_spec", obj(vec![("partner_bank_id", obj(vec![]))])),
            ]),
        )
        .await
        .unwrap();
    let value = result.dict().unwrap().get("value").unwrap();
    value.dict().unwrap().get("partner_bank_id").unwrap()
}

#[tokio::test]
async fn onchange_partner_proposes_the_vendor_bank_account() {
    let h = harness().await;
    let mut tx = h.begin().await.unwrap();
    let b = books(&mut tx, "Live bank").await;
    let vendor = partner(&mut tx, "Live vendor").await;
    let vendor_bank = bank(&mut tx, bank_vals(vendor, "LIVE-1")).await;
    let proposed = proposed_bank(
        &mut tx,
        b.company,
        vec![
            ("move_type", Value::str("in_invoice")),
            ("state", Value::str("draft")),
            ("company_id", Value::Int(b.company)),
            ("journal_id", Value::Int(b.purchase)),
            ("partner_id", Value::Int(vendor)),
            ("partner_bank_id", Value::False),
        ],
        "partner_id",
    )
    .await;
    assert_eq!(proposed, Value::Int(vendor_bank));
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}

#[tokio::test]
async fn a_used_bank_account_cannot_move_to_another_owner() {
    let h = harness().await;
    let mut tx = h.begin().await.unwrap();
    let b = books(&mut tx, "Moving").await;
    let vendor = partner(&mut tx, "Moving vendor").await;
    let clerk = contact(&mut tx, b.company, "Moving vendor clerk", vendor).await;
    let stranger = partner(&mut tx, "Moving stranger").await;
    let vendor_bank = bank(&mut tx, bank_vals(vendor, "MOVING-1")).await;
    let bill = create(&mut tx, b.company, invoice("in_invoice", vendor)).await;
    assert_eq!(recipient(&mut tx, &bill).await, Some(vendor_bank));
    let account = banks(&tx).browse([vendor_bank]).unwrap();
    let moved = account.clone();
    let error = tx
        .savepoint(async move |tx| {
            moved
                .write(
                    tx,
                    RawVals::new().set_cell("partner_id", Cell::Id(stranger)),
                )
                .await?;
            tx.flush().await
        })
        .await
        .expect_err("a used bank account moving to a stranger");
    assert_refused(
        &error,
        "Bank account MOVING-1 is the recipient bank account of invoices, bills or payments of its \
         current owner, so it cannot move to another partner. Archive it and create a new bank account \
         for the other partner.",
    );
    assert_eq!(error.fields(), ["partner_id"], "{error}");
    account
        .write(
            &mut tx,
            RawVals::new().set_cell("partner_id", Cell::Id(clerk)),
        )
        .await
        .unwrap();
    tx.flush().await.unwrap();
    assert_eq!(
        account.cell(&mut tx, "partner_id").await.unwrap(),
        Cell::Id(clerk)
    );
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}

#[tokio::test]
async fn a_used_bank_account_cannot_be_deleted() {
    let h = harness().await;
    let mut tx = h.begin().await.unwrap();
    let b = books(&mut tx, "Deleting").await;
    let vendor = partner(&mut tx, "Deleting vendor").await;
    let vendor_bank = bank(&mut tx, bank_vals(vendor, "DELETING-1")).await;
    let bill = create(&mut tx, b.company, invoice("in_invoice", vendor)).await;
    assert_eq!(recipient(&mut tx, &bill).await, Some(vendor_bank));
    let account = banks(&tx).browse([vendor_bank]).unwrap();
    let error = tx
        .savepoint(async move |tx| {
            account.unlink(tx).await?;
            tx.flush().await
        })
        .await
        .expect_err("a used bank account is deleted");
    assert_eq!(error.kind(), ErrorKind::Validation, "{error}");
    let message = error.message();
    assert!(
        message.contains("Other records still point to the record you want to delete"),
        "{error}"
    );
    assert!(message.contains("partner_bank_id"), "{error}");
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}

#[tokio::test]
async fn a_payment_is_sent_to_a_bank_account_of_its_partner() {
    let h = harness().await;
    let mut tx = h.begin().await.unwrap();
    let b = books(&mut tx, "Paying").await;
    let bank_journal = journal(&mut tx, b.company, "BNK", "bank", None).await;
    let vendor = partner(&mut tx, "Paying vendor").await;
    let clerk = contact(&mut tx, b.company, "Paying vendor clerk", vendor).await;
    let stranger = partner(&mut tx, "Paying stranger").await;
    let vendor_bank = bank(&mut tx, bank_vals(vendor, "PAYING-1")).await;
    let stranger_bank = bank(&mut tx, bank_vals(stranger, "STRANGER-1")).await;
    let payments = tx
        .env()
        .with_company(b.company)
        .unwrap()
        .records("account.payment")
        .unwrap();
    let pay = async |tx: &mut Transaction, direction: &str, bank: i64| {
        let vals = RawVals::new()
            .set_cell("journal_id", Cell::Id(bank_journal))
            .set_cell("date", Cell::Date(Date::parse_odoo("2026-11-16").unwrap()))
            .set_cell("payment_type", text(direction))
            .set_cell("partner_type", text("supplier"))
            .set_cell("partner_id", Cell::Id(clerk))
            .set_cell("amount", Cell::Decimal(d("100")))
            .set_cell("partner_bank_id", Cell::Id(bank));
        let model = payments.clone();
        tx.savepoint(async move |tx| {
            let created = model.create(tx, vec![vals]).await?;
            tx.flush().await?;
            Ok(created)
        })
        .await
    };
    assert_refused(
        &pay(&mut tx, "outbound", stranger_bank).await.unwrap_err(),
        "Bank account STRANGER-1 does not belong to the customer or vendor of the payment.",
    );
    assert_refused(
        &pay(&mut tx, "inbound", vendor_bank).await.unwrap_err(),
        "Only a payment that sends money has a recipient bank account.",
    );
    // the account of the vendor also serves a payment to one of its contacts
    let sent = pay(&mut tx, "outbound", vendor_bank).await.unwrap();
    assert_eq!(recipient(&mut tx, &sent).await, Some(vendor_bank));
    let error = tx
        .savepoint(async |tx| {
            sent.write(
                tx,
                RawVals::new().set_cell("partner_id", Cell::Id(stranger)),
            )
            .await?;
            tx.flush().await
        })
        .await
        .unwrap_err();
    assert_refused(&error, "Bank account PAYING-1 does not belong");
    // the account keeps its owner while a payment names it
    let account = banks(&tx).browse([vendor_bank]).unwrap();
    let error = tx
        .savepoint(async move |tx| {
            account
                .write(
                    tx,
                    RawVals::new().set_cell("partner_id", Cell::Id(stranger)),
                )
                .await?;
            tx.flush().await
        })
        .await
        .unwrap_err();
    assert_refused(
        &error,
        "Bank account PAYING-1 is the recipient bank account of invoices, bills or payments",
    );

    // on the form the account follows the partner and the direction
    for (partner, direction, held, field, proposed) in [
        (clerk, "outbound", None, "partner_id", Some(vendor_bank)),
        (
            stranger,
            "outbound",
            Some(vendor_bank),
            "partner_id",
            Some(stranger_bank),
        ),
        (clerk, "inbound", Some(vendor_bank), "payment_type", None),
    ] {
        let id = |id: Option<i64>| id.map_or(Value::False, Value::Int);
        let values = vec![
            ("company_id", Value::Int(b.company)),
            ("journal_id", Value::Int(bank_journal)),
            ("payment_type", Value::str(direction)),
            ("partner_id", Value::Int(partner)),
            ("partner_bank_id", id(held)),
        ];
        assert_eq!(
            proposed_on(&mut tx, "account.payment", b.company, values, field).await,
            id(proposed),
            "{direction}"
        );
    }
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}

/// Marks `entry` and its items posted in the table: the harness has no data files, so the posting
/// service (numbering, periods) cannot run; the write guards read the stored state.
async fn mark_posted(tx: &mut Transaction, entry: &Records) {
    tx.flush().await.unwrap();
    let id = entry.ids()[0];
    tx.execute(
        "UPDATE account_move SET state = 'posted', name = 'BILL/TEST/1' WHERE id = $1",
        &[&id],
    )
    .await
    .unwrap();
    tx.execute(
        "UPDATE account_move_line SET parent_state = 'posted' WHERE move_id = $1",
        &[&id],
    )
    .await
    .unwrap();
    tx.invalidate_all().await.unwrap();
}

#[tokio::test]
async fn a_branch_uses_the_bank_accounts_of_its_parent_company() {
    let h = harness().await;
    let mut tx = h.begin().await.unwrap();
    let b = books(&mut tx, "Parent").await;
    let shop = branch(&mut tx, "Parent shop", b.company).await;
    let shop_partner = company_partner(&mut tx, shop).await;
    let vendor = partner(&mut tx, "Parent vendor").await;
    let vendor_bank = bank(
        &mut tx,
        bank_vals(vendor, "PARENT-VENDOR").set_cell("company_id", Cell::Id(b.company)),
    )
    .await;
    let shop_bank = bank(
        &mut tx,
        bank_vals(shop_partner, "PARENT-SHOP").set_cell("company_id", Cell::Id(b.company)),
    )
    .await;
    let customer = partner(&mut tx, "Parent customer").await;
    let bill = try_create(
        &mut tx,
        shop,
        invoice("in_invoice", vendor).set_cell("company_id", Cell::Id(shop)),
    )
    .await
    .unwrap();
    assert_eq!(recipient(&mut tx, &bill).await, Some(vendor_bank));
    let sale = try_create(
        &mut tx,
        shop,
        invoice("out_invoice", customer).set_cell("company_id", Cell::Id(shop)),
    )
    .await
    .unwrap();
    assert_eq!(recipient(&mut tx, &sale).await, Some(shop_bank));
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}

#[tokio::test]
async fn a_stale_default_move_type_context_proposes_no_bank() {
    let h = harness().await;
    let mut tx = h.begin().await.unwrap();
    let b = books(&mut tx, "Stale context").await;
    bank(&mut tx, bank_vals(b.company_partner, "COMPANY-1")).await;
    let vendor = partner(&mut tx, "Stale vendor").await;
    let model =
        moves(&tx, b.company).with_context([("default_move_type", Value::str("out_invoice"))]);
    let entry = tx
        .savepoint({
            let model = model.clone();
            async move |tx| {
                let created = model
                    .create(
                        tx,
                        vec![
                            RawVals::new()
                                .set_cell("move_type", text("entry"))
                                .set_cell("journal_id", Cell::Id(b.general)),
                        ],
                    )
                    .await?;
                tx.flush().await?;
                Ok(created)
            }
        })
        .await
        .unwrap();
    assert_eq!(recipient(&mut tx, &entry).await, None);
    let bill = tx
        .savepoint(async move |tx| {
            let created = model
                .create(tx, vec![invoice("in_invoice", vendor)])
                .await?;
            tx.flush().await?;
            Ok(created)
        })
        .await
        .unwrap();
    assert_eq!(recipient(&mut tx, &bill).await, None);
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}

#[tokio::test]
async fn a_company_change_takes_a_bank_the_new_company_may_use() {
    let h = harness().await;
    let mut tx = h.begin().await.unwrap();
    let b = books(&mut tx, "Group").await;
    let north = branch(&mut tx, "Group north", b.company).await;
    let south = branch(&mut tx, "Group south", b.company).await;
    let vendor = partner(&mut tx, "Group vendor").await;
    let north_bank = bank(
        &mut tx,
        bank_vals(vendor, "NORTH-1").set_cell("company_id", Cell::Id(north)),
    )
    .await;
    let south_bank = bank(
        &mut tx,
        bank_vals(vendor, "SOUTH-1")
            .set_cell("company_id", Cell::Id(south))
            .set_cell("sequence", Cell::Int(20)),
    )
    .await;
    let bill = create(
        &mut tx,
        north,
        invoice("in_invoice", vendor).set_cell("company_id", Cell::Id(north)),
    )
    .await;
    assert_eq!(recipient(&mut tx, &bill).await, Some(north_bank));
    bill.write(
        &mut tx,
        RawVals::new().set_cell("company_id", Cell::Id(south)),
    )
    .await
    .unwrap();
    tx.flush().await.unwrap();
    assert_eq!(recipient(&mut tx, &bill).await, Some(south_bank));
    let proposed = proposed_bank(
        &mut tx,
        south,
        vec![
            ("move_type", Value::str("in_invoice")),
            ("state", Value::str("draft")),
            ("company_id", Value::Int(south)),
            ("journal_id", Value::Int(b.purchase)),
            ("partner_id", Value::Int(vendor)),
            ("partner_bank_id", Value::Int(north_bank)),
        ],
        "company_id",
    )
    .await;
    assert_eq!(proposed, Value::Int(south_bank));
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}

#[tokio::test]
async fn an_invoice_that_becomes_an_entry_loses_its_bank() {
    let h = harness().await;
    let mut tx = h.begin().await.unwrap();
    let b = books(&mut tx, "Turned entry").await;
    let company_bank = bank(&mut tx, bank_vals(b.company_partner, "COMPANY-1")).await;
    let customer = partner(&mut tx, "Turned customer").await;
    let entry = create(&mut tx, b.company, invoice("out_invoice", customer)).await;
    assert_eq!(recipient(&mut tx, &entry).await, Some(company_bank));
    entry
        .write(&mut tx, RawVals::new().set_cell("move_type", text("entry")))
        .await
        .unwrap();
    tx.flush().await.unwrap();
    assert_eq!(recipient(&mut tx, &entry).await, None);
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}

#[tokio::test]
async fn a_customer_invoice_turned_credit_note_is_paid_to_the_customer() {
    let h = harness().await;
    let mut tx = h.begin().await.unwrap();
    let b = books(&mut tx, "Turned refund").await;
    let company_bank = bank(&mut tx, bank_vals(b.company_partner, "COMPANY-1")).await;
    let customer = partner(&mut tx, "Refunded customer").await;
    let customer_bank = bank(&mut tx, bank_vals(customer, "CUSTOMER-1")).await;
    let entry = create(&mut tx, b.company, invoice("out_invoice", customer)).await;
    assert_eq!(recipient(&mut tx, &entry).await, Some(company_bank));
    entry
        .write(
            &mut tx,
            RawVals::new().set_cell("move_type", text("out_refund")),
        )
        .await
        .unwrap();
    assert_eq!(recipient(&mut tx, &entry).await, Some(customer_bank));
    entry
        .write(
            &mut tx,
            RawVals::new().set_cell("move_type", text("out_invoice")),
        )
        .await
        .unwrap();
    tx.flush().await.unwrap();
    assert_eq!(recipient(&mut tx, &entry).await, Some(company_bank));
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}

#[tokio::test]
async fn a_new_customer_leaves_the_company_bank_account_alone() {
    let h = harness().await;
    let mut tx = h.begin().await.unwrap();
    let b = books(&mut tx, "New customer").await;
    bank(&mut tx, bank_vals(b.company_partner, "COMPANY-1")).await;
    let first = partner(&mut tx, "First customer").await;
    let second = partner(&mut tx, "Second customer").await;
    let entry = create(
        &mut tx,
        b.company,
        invoice("out_invoice", first).set_cell("partner_bank_id", Cell::Null),
    )
    .await;
    entry
        .write(
            &mut tx,
            RawVals::new().set_cell("partner_id", Cell::Id(second)),
        )
        .await
        .unwrap();
    assert_eq!(recipient(&mut tx, &entry).await, None);
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}

#[tokio::test]
async fn another_contact_of_the_same_vendor_keeps_the_bank() {
    let h = harness().await;
    let mut tx = h.begin().await.unwrap();
    let b = books(&mut tx, "Same vendor").await;
    let vendor = partner(&mut tx, "Same vendor").await;
    let clerk = contact(&mut tx, b.company, "Same vendor clerk", vendor).await;
    let first = bank(&mut tx, bank_vals(vendor, "SAME-1")).await;
    let second = bank(
        &mut tx,
        bank_vals(vendor, "SAME-2").set_cell("sequence", Cell::Int(20)),
    )
    .await;
    let bill = create(
        &mut tx,
        b.company,
        invoice("in_invoice", vendor).set_cell("partner_bank_id", Cell::Id(second)),
    )
    .await;
    let blank = create(
        &mut tx,
        b.company,
        invoice("in_invoice", vendor).set_cell("partner_bank_id", Cell::Null),
    )
    .await;
    moves(&tx, b.company)
        .browse([bill.ids()[0], blank.ids()[0]])
        .unwrap()
        .write(
            &mut tx,
            RawVals::new().set_cell("partner_id", Cell::Id(clerk)),
        )
        .await
        .unwrap();
    tx.flush().await.unwrap();
    assert_eq!(recipient(&mut tx, &bill).await, Some(second));
    assert_eq!(recipient(&mut tx, &blank).await, Some(first));
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}

#[tokio::test]
async fn a_default_partner_bank_id_context_is_kept_on_create() {
    let h = harness().await;
    let mut tx = h.begin().await.unwrap();
    let b = books(&mut tx, "Context bank").await;
    let vendor = partner(&mut tx, "Context vendor").await;
    bank(&mut tx, bank_vals(vendor, "CONTEXT-1")).await;
    let second = bank(
        &mut tx,
        bank_vals(vendor, "CONTEXT-2").set_cell("sequence", Cell::Int(20)),
    )
    .await;
    let bill = moves(&tx, b.company)
        .with_context([("default_partner_bank_id", Value::Int(second))])
        .create(&mut tx, vec![invoice("in_invoice", vendor)])
        .await
        .unwrap();
    assert_eq!(recipient(&mut tx, &bill).await, Some(second));
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}

#[tokio::test]
async fn a_bank_of_a_vendor_contact_is_proposed_when_the_vendor_has_none() {
    let h = harness().await;
    let mut tx = h.begin().await.unwrap();
    let b = books(&mut tx, "Contact bank").await;
    let vendor = partner(&mut tx, "Contact vendor").await;
    let clerk = contact(&mut tx, b.company, "Contact vendor clerk", vendor).await;
    let clerk_bank = bank(&mut tx, bank_vals(clerk, "CLERK-1")).await;
    let bill = try_create(&mut tx, b.company, invoice("in_invoice", vendor))
        .await
        .unwrap();
    assert_eq!(recipient(&mut tx, &bill).await, Some(clerk_bank));
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}

#[tokio::test]
async fn a_company_bank_used_on_a_customer_invoice_cannot_move_to_another_owner() {
    let h = harness().await;
    let mut tx = h.begin().await.unwrap();
    let b = books(&mut tx, "Company moving").await;
    let company_bank = bank(&mut tx, bank_vals(b.company_partner, "COMPANY-MOVING")).await;
    let customer = partner(&mut tx, "Company moving customer").await;
    let stranger = partner(&mut tx, "Company moving stranger").await;
    let entry = create(&mut tx, b.company, invoice("out_invoice", customer)).await;
    assert_eq!(recipient(&mut tx, &entry).await, Some(company_bank));
    let account = banks(&tx).browse([company_bank]).unwrap();
    let error = tx
        .savepoint(async move |tx| {
            account
                .write(
                    tx,
                    RawVals::new().set_cell("partner_id", Cell::Id(stranger)),
                )
                .await?;
            tx.flush().await
        })
        .await
        .expect_err("a used company bank account moving to a stranger");
    assert_refused(
        &error,
        "Bank account COMPANY-MOVING is the recipient bank account of invoices, bills or payments of its \
         current owner, so it cannot move to another partner. Archive it and create a new bank \
         account for the other partner.",
    );
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}

#[tokio::test]
async fn posting_accepts_active_recipient_bank_accounts() {
    let h = harness().await;
    let mut tx = h.begin().await.unwrap();
    let b = books(&mut tx, "Active banks").await;
    let vendor = partner(&mut tx, "Active vendor").await;
    let vendor_bank = bank(&mut tx, bank_vals(vendor, "ACTIVE-1")).await;
    let bills = moves(&tx, b.company)
        .create(
            &mut tx,
            vec![invoice("in_invoice", vendor), invoice("in_invoice", vendor)],
        )
        .await
        .unwrap();
    let recipients = bills.cells(&mut tx, "partner_bank_id").await.unwrap();
    assert_eq!(recipients, vec![Cell::Id(vendor_bank); 2]);
    let env = tx.env().with_company(b.company).unwrap();
    check_postable(&mut tx, &env, &bills.ids()).await.unwrap();
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}

#[tokio::test]
async fn a_refused_write_on_a_posted_bill_names_the_written_fields() {
    let h = harness().await;
    let mut tx = h.begin().await.unwrap();
    let b = books(&mut tx, "Posted bill").await;
    let vendor = partner(&mut tx, "Posted vendor").await;
    bank(&mut tx, bank_vals(vendor, "POSTED-1")).await;
    let other = partner(&mut tx, "Posted other vendor").await;
    bank(&mut tx, bank_vals(other, "POSTED-2")).await;
    let bill = create(&mut tx, b.company, invoice("in_invoice", vendor)).await;
    mark_posted(&mut tx, &bill).await;
    let written = bill.clone();
    let error = tx
        .savepoint(async move |tx| {
            written
                .write(tx, RawVals::new().set_cell("partner_id", Cell::Id(other)))
                .await
        })
        .await
        .expect_err("a posted bill keeps its vendor");
    let message = error.message();
    assert!(message.contains("partner_id"), "{error}");
    assert!(!message.contains("partner_bank_id"), "{error}");
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}
