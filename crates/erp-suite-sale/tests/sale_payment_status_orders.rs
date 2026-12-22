// SPDX-License-Identifier: MIT OR Apache-2.0
//! The payment status of a sales order read from its posted customer invoices in the database: an
//! order without an invoice is `no_invoice`, and a posted, unpaid invoice leaves the order
//! `not_paid` with the invoiced total still due. It also covers a part payment, an invoice shared
//! by two orders, a note line on a linked invoice and an overpayment.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "integration assertions"
)]

use std::path::Path;
use std::str::FromStr;

use erp_fields::{Cell, Date, Decimal, ErrorKind, RecId};
use erp_modules::{AddonIndex, InitOptions, ModuleName, ModuleSystem};
use erp_orm::{Command, Context, Orm, RawVals, Records, SUPERUSER_ID, Transaction};
use erp_sdk::Value;
use erp_testkit::{TemplateDb, TestDb};

fn system_for_pool(pool: erp_testkit::deadpool_postgres::Pool) -> ModuleSystem {
    let mut index = AddonIndex::new(true);
    index.add_dev_path(
        std::env::var_os("ERP_TEST_ADDONS_ROOT")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| Path::new(env!("CARGO_MANIFEST_DIR")).join("../../addons"))
            .canonicalize()
            .unwrap(),
    );
    let identities = index
        .discover_entries()
        .unwrap()
        .into_iter()
        .map(|(name, entry)| {
            let snapshot = erp_modules::artifact_identity::ArtifactSnapshot::capture(
                name.as_str(),
                Path::new(entry.source_location()),
            )
            .unwrap();
            (name, snapshot.digest().to_owned())
        })
        .collect();
    ModuleSystem::builder(pool, index)
        .require_sql_objects([&erp_addon_account::reconcile::history_guard::MANIFEST])
        .require_sql_uninstall_guards([&erp_addon_account::reconcile::history_guard::UNINSTALL])
        .native_artifact_identities(identities)
        .view_types(erp_addon_web::view_type_contributions())
        .require_core_tables(erp_security::auth::core_tables())
        .require_core_tables(erp_addon_base::partner_hierarchy::core_tables())
        .code([
            &erp_addon_base::ADDON,
            &erp_addon_web::ADDON,
            &erp_addon_mail::ADDON,
            &erp_addon_uom::ADDON,
            &erp_addon_product::ADDON,
            &erp_addon_product_mail::ADDON,
            &erp_addon_analytic::ADDON,
            &erp_addon_account::ADDON,
            &erp_addon_account_mail::ADDON,
            &erp_addon_reporting::ADDON,
            &erp_addon_sales_team::ADDON,
            &erp_addon_sale::ADDON,
            &erp_addon_sale_payment_status::ADDON,
        ])
        .build()
        .unwrap()
}

/// Run `body` on a thread with a large stack: a full install chain exceeds the default one.
fn run(body: impl std::future::Future<Output = ()> + Send + 'static) {
    std::thread::Builder::new()
        .stack_size(16 * 1024 * 1024)
        .spawn(move || {
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()
                .unwrap()
                .block_on(body);
        })
        .unwrap()
        .join()
        .unwrap();
}

/// A database with the sales addons and the payment status addon installed, cloned per test.
async fn installed() -> (TestDb, Orm) {
    let db = TemplateDb::clone_or_init(
        "erp-suite-sale:sale-payment-status-orders:v1",
        |pool| async move {
            let system = system_for_pool(pool);
            let initialized = Box::pin(system.initialize(InitOptions::new()))
                .await
                .map_err(|e| e.to_string())?;
            if !initialized.post_commit.is_clean() {
                return Err(format!("initialize: {:?}", initialized.post_commit));
            }
            let modules = ["sale_payment_status"].map(|name| ModuleName::new(name).unwrap());
            let installed = Box::pin(
                system.button_immediate_install(&system.system_env(Context::new()), &modules),
            )
            .await
            .map_err(|e| e.to_string())?;
            if !installed.post_commit.is_clean() {
                return Err(format!("install: {:?}", installed.post_commit));
            }
            Ok::<(), String>(())
        },
    )
    .await
    .unwrap();
    let loaded = Box::pin(system_for_pool(db.pool().clone()).load())
        .await
        .unwrap();
    (db, loaded.orm)
}

async fn xmlid(tx: &mut Transaction, module: &str, name: &str) -> i64 {
    tx.query(
        "SELECT res_id::int8 FROM ir_model_data WHERE module = $1::text AND name = $2::text",
        &[&module, &name],
    )
    .await
    .unwrap()[0]
        .get(0)
}

fn id(value: i64) -> RecId {
    RecId::from_real(value).unwrap()
}

fn text(value: &str) -> Cell {
    Cell::Str(value.into())
}

fn dec(value: &str) -> Decimal {
    Decimal::from_str(value).unwrap()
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

async fn user(tx: &mut Transaction, company: i64, login: &str, groups: &[i64]) -> i64 {
    let partner = create(
        tx,
        company,
        "res.partner",
        RawVals::new().set_cell("name", text(login)),
    )
    .await;
    create(
        tx,
        company,
        "res.users",
        RawVals::new()
            .set_cell("name", text(login))
            .set_cell("login", text(login))
            .set_cell("partner_id", Cell::Id(partner))
            .set_cell("company_id", Cell::Id(company))
            .set_commands("company_ids", [Command::set([id(company)])])
            .set_commands("group_ids", [Command::set(groups.iter().map(|g| id(*g)))]),
    )
    .await
}

/// Sales and customer-invoice journals with their accounts, so invoices can be posted.
async fn books(tx: &mut Transaction, company: i64) {
    let mut accounts = Vec::new();
    for (code, kind) in [("PSP400", "income"), ("PSP121", "asset_receivable")] {
        let account = create(
            tx,
            company,
            "account.account",
            RawVals::new()
                .set_cell("code", text(code))
                .set_cell("name", text(code))
                .set_cell("account_type", text(kind)),
        )
        .await;
        accounts.push(account);
    }
    create(
        tx,
        company,
        "account.journal",
        RawVals::new()
            .set_cell("name", text("Payment status invoices"))
            .set_cell("code", text("PSPS"))
            .set_cell("type", text("sale"))
            .set_cell("company_id", Cell::Id(company))
            .set_cell("default_account_id", Cell::Id(accounts[0])),
    )
    .await;
}

struct Fixture {
    db: TestDb,
    installed: Orm,
    company: i64,
    seller: i64,
    customer: i64,
    desk: i64,
    unit: i64,
}

async fn setup() -> Fixture {
    let (db, installed) = installed().await;
    let mut tx = erp_testkit::begin_audited_fixture(&installed, SUPERUSER_ID)
        .await
        .unwrap();
    let company = xmlid(&mut tx, "base", "main_company").await;
    // the base rule refuses a change of users while the database has no administrator
    let system = xmlid(&mut tx, "base", "group_system").await;
    let salesman = xmlid(&mut tx, "sales_team", "group_sale_salesman").await;
    let internal = xmlid(&mut tx, "base", "group_user").await;
    user(
        &mut tx,
        company,
        "payment-status-admin",
        &[system, internal],
    )
    .await;
    let seller = user(
        &mut tx,
        company,
        "payment-status-seller",
        &[internal, salesman],
    )
    .await;
    books(&mut tx, company).await;
    let customer = create(
        &mut tx,
        company,
        "res.partner",
        RawVals::new().set_cell("name", text("Payment status customer")),
    )
    .await;
    let desk = create(
        &mut tx,
        company,
        "product.product",
        RawVals::new()
            .set_cell("name", text("Standing desk"))
            .set_cell("type", text("consu"))
            .set_cell("invoice_policy", text("order")),
    )
    .await;
    let unit = xmlid(&mut tx, "uom", "product_uom_unit").await;
    tx.commit().await.unwrap();
    Fixture {
        db,
        installed,
        company,
        seller,
        customer,
        desk,
        unit,
    }
}

/// A confirmed sales order of the seller for two units of the desk at 100 each.
async fn confirmed_sale(f: &Fixture, tx: &mut Transaction) -> Records {
    confirmed_order(f, tx, Decimal::TWO, Decimal::from(100)).await
}

/// A confirmed sales order of the seller for `quantity` units of the desk at `price` each.
async fn confirmed_order(
    f: &Fixture,
    tx: &mut Transaction,
    quantity: Decimal,
    price: Decimal,
) -> Records {
    confirmed_order_on(f, tx, None, quantity, price).await
}

/// A confirmed sales order of the seller for `quantity` units of the desk at `price` each, on `term`.
async fn confirmed_order_on(
    f: &Fixture,
    tx: &mut Transaction,
    term: Option<i64>,
    quantity: Decimal,
    price: Decimal,
) -> Records {
    let mut vals = RawVals::new()
        .set_cell("partner_id", Cell::Id(f.customer))
        .set_cell("company_id", Cell::Id(f.company))
        .set_cell("user_id", Cell::Id(f.seller))
        .set_commands(
            "order_line",
            [Command::create(
                RawVals::new()
                    .set_cell("product_id", Cell::Id(f.desk))
                    .set_cell("product_uom_id", Cell::Id(f.unit))
                    .set_cell("product_uom_qty", Cell::Decimal(quantity))
                    .set_cell("price_unit", Cell::Decimal(price)),
            )],
        );
    if let Some(term) = term {
        vals = vals.set_cell("payment_term_id", Cell::Id(term));
    }
    let order = create(tx, f.company, "sale.order", vals).await;
    let order = f
        .installed
        .env(SUPERUSER_ID, Context::new())
        .with_company(f.company)
        .unwrap()
        .records("sale.order")
        .unwrap()
        .browse([order])
        .unwrap();
    order
        .call::<(), ()>(tx, "action_confirm", ())
        .await
        .unwrap();
    order
}

#[test]
fn order_without_an_invoice_is_no_invoice() {
    run(async {
        let f = setup().await;
        let mut tx = f.installed.begin(SUPERUSER_ID).await.unwrap();
        let order = confirmed_sale(&f, &mut tx).await;
        assert_eq!(
            order.cell(&mut tx, "payment_status").await.unwrap(),
            text("no_invoice")
        );
        assert_eq!(
            order.cell(&mut tx, "amount_invoiced").await.unwrap(),
            Cell::Decimal(Decimal::ZERO)
        );
        drop(tx);
        drop(f.db);
    });
}

/// Draft the customer invoice of a confirmed order.
async fn draft_invoice(f: &Fixture, tx: &mut Transaction, order: &Records) -> Records {
    let action: Value = order
        .call(tx, "action_create_draft_invoice", ())
        .await
        .unwrap();
    let invoice = match action {
        Value::Map(map) => match map.get("res_id") {
            Some(Value::Int(id)) => *id,
            other => panic!("no res_id in {other:?}"),
        },
        Value::Json(json) => json["res_id"].as_i64().unwrap(),
        other => panic!("not a window action: {other:?}"),
    };
    f.installed
        .env(SUPERUSER_ID, Context::new())
        .with_company(f.company)
        .unwrap()
        .records("account.move")
        .unwrap()
        .browse([invoice])
        .unwrap()
}

/// Draft and post the customer invoice of a confirmed order.
async fn post_invoice(f: &Fixture, tx: &mut Transaction, order: &Records) -> Records {
    let invoice = draft_invoice(f, tx, order).await;
    invoice.call::<(), ()>(tx, "action_post", ()).await.unwrap();
    invoice
}

#[test]
fn posted_unpaid_invoice_leaves_the_order_not_paid_with_the_total_due() {
    run(async {
        let f = setup().await;
        let mut tx = f.installed.begin(SUPERUSER_ID).await.unwrap();
        let order = confirmed_sale(&f, &mut tx).await;
        post_invoice(&f, &mut tx, &order).await;
        assert_eq!(
            order.cell(&mut tx, "payment_status").await.unwrap(),
            text("not_paid")
        );
        assert_eq!(
            order.cell(&mut tx, "amount_invoiced").await.unwrap(),
            Cell::Decimal(Decimal::from(200))
        );
        assert_eq!(
            order.cell(&mut tx, "amount_due").await.unwrap(),
            Cell::Decimal(Decimal::from(200))
        );
        assert_eq!(
            order.cell(&mut tx, "amount_paid").await.unwrap(),
            Cell::Decimal(Decimal::ZERO)
        );
        drop(tx);
        drop(f.db);
    });
}

/// A payment term of two 50% instalments: the first 30 days before the invoice date and the second
/// 31 days after it.
async fn two_instalment_term(tx: &mut Transaction, company: i64) -> i64 {
    let line = |days: i32| {
        Command::create(
            RawVals::new()
                .set_cell("value", text("percent"))
                .set_cell("value_amount", Cell::Decimal(Decimal::from(50)))
                .set_cell("nb_days", Cell::Int(days)),
        )
    };
    create(
        tx,
        company,
        "account.payment.term",
        RawVals::new()
            .set_cell("name", text("Two instalments"))
            .set_commands("line_ids", [line(-30), line(31)]),
    )
    .await
}

/// The instalment lines of `invoice` and their due dates, earliest first.
async fn instalments(tx: &mut Transaction, invoice: i64) -> Vec<(i64, Date)> {
    tx.query(
        "SELECT id::int8, date_maturity FROM account_move_line \
         WHERE move_id=$1 AND display_type='payment_term' ORDER BY date_maturity",
        &[&invoice],
    )
    .await
    .unwrap()
    .iter()
    .map(|row| (row.get(0), row.get(1)))
    .collect()
}

/// An order of 1000.00 invoiced on two instalments, the first 30 days overdue and the second 31 days
/// ahead, nothing paid: the order is overdue by the first instalment, not by the invoice's last one.
#[test]
fn unpaid_order_with_a_first_instalment_overdue_is_overdue_by_it() {
    run(async {
        let f = setup().await;
        let mut tx = f.installed.begin(SUPERUSER_ID).await.unwrap();
        let term = two_instalment_term(&mut tx, f.company).await;
        let order = confirmed_order_on(
            &f,
            &mut tx,
            Some(term),
            Decimal::from(10),
            Decimal::from(100),
        )
        .await;
        let invoice = post_invoice(&f, &mut tx, &order).await;
        let today = erp_addon_base::company_calendar::business_date(&mut tx, f.company)
            .await
            .unwrap();
        let first = Date::from_days(today.days() - 30);
        let second = Date::from_days(today.days() + 31);
        let terms = instalments(&mut tx, invoice.ids()[0]).await;
        assert_eq!(terms.len(), 2);
        assert_eq!([terms[0].1, terms[1].1], [first, second]);
        assert_eq!(
            order.cell(&mut tx, "amount_due").await.unwrap(),
            Cell::Decimal(Decimal::from(1000))
        );
        assert_eq!(
            order.cell(&mut tx, "payment_status").await.unwrap(),
            text("not_paid")
        );
        assert_eq!(
            order.cell(&mut tx, "has_overdue").await.unwrap(),
            Cell::Bool(true)
        );
        assert_eq!(
            order.cell(&mut tx, "oldest_due_date").await.unwrap(),
            Cell::Date(first)
        );
        assert_eq!(
            order.cell(&mut tx, "days_overdue").await.unwrap(),
            Cell::Int(30)
        );

        // A date-only edit must refresh the cached order in the same transaction.
        invoice
            .env()
            .records("account.move.line")
            .unwrap()
            .browse([terms[0].0, terms[1].0])
            .unwrap()
            .write(
                &mut tx,
                RawVals::new().set_cell("date_maturity", Cell::Null),
            )
            .await
            .unwrap();
        assert_eq!(
            order.cell(&mut tx, "has_overdue").await.unwrap(),
            Cell::Bool(false)
        );
        assert_eq!(
            order.cell(&mut tx, "oldest_due_date").await.unwrap(),
            Cell::Null
        );

        // Clearing both maturities falls back to the last date on the header.
        let ids = invoice.ids();
        let maturities = erp_addon_account::order_payment::earliest_open_maturities;
        assert_eq!(
            maturities(&mut tx, &ids).await.unwrap().get(&ids[0]),
            Some(&second)
        );

        // Simulate an imported invoice with neither line maturities nor a header due date.
        // The SQL reader must omit it without trying to decode NULL as a date.
        assert_eq!(
            tx.execute(
                "UPDATE account_move SET invoice_date_due=NULL WHERE id=$1",
                &[&ids[0]]
            )
            .await
            .unwrap(),
            1
        );
        assert!(maturities(&mut tx, &ids).await.unwrap().is_empty());
        drop(tx);
        drop(f.db);
    });
}

/// Pay the first instalment of `invoice` (50% of 1000.00, i.e. 500.00) from the bank: the first
/// instalment is then settled, and only the second stays open.
async fn pay_first_instalment(f: &Fixture, tx: &mut Transaction, invoice: &Records) {
    let dialog = register_dialog(f, tx, &[invoice], Some(Decimal::from(500))).await;
    pay(&dialog, tx).await.unwrap();
}

/// The same order once its first instalment is paid: only the second, 31 days ahead, stays open,
/// so the order is partly paid and not overdue.
#[test]
fn first_instalment_paid_leaves_the_order_partly_paid_and_not_overdue() {
    run(async {
        let f = setup().await;
        let mut tx = f.installed.begin(SUPERUSER_ID).await.unwrap();
        bank_journal(&mut tx, f.company).await;
        let term = two_instalment_term(&mut tx, f.company).await;
        let order = confirmed_order_on(
            &f,
            &mut tx,
            Some(term),
            Decimal::from(10),
            Decimal::from(100),
        )
        .await;
        let invoice = post_invoice(&f, &mut tx, &order).await;
        pay_first_instalment(&f, &mut tx, &invoice).await;
        assert_eq!(
            order.cell(&mut tx, "amount_paid").await.unwrap(),
            Cell::Decimal(Decimal::from(500))
        );
        assert_eq!(
            order.cell(&mut tx, "amount_due").await.unwrap(),
            Cell::Decimal(Decimal::from(500))
        );
        assert_eq!(
            order.cell(&mut tx, "payment_status").await.unwrap(),
            text("partial")
        );
        assert_eq!(
            order.cell(&mut tx, "has_overdue").await.unwrap(),
            Cell::Bool(false)
        );
        assert_eq!(
            order.cell(&mut tx, "days_overdue").await.unwrap(),
            Cell::Int(0)
        );
        drop(tx);
        drop(f.db);
    });
}

/// A bank journal with an outstanding account on its two manual method lines, so a payment posts.
async fn bank_journal(tx: &mut Transaction, company: i64) {
    let mut accounts = Vec::new();
    for (code, kind) in [("PSP101", "asset_cash"), ("PSP111", "asset_current")] {
        let account = create(
            tx,
            company,
            "account.account",
            RawVals::new()
                .set_cell("code", text(code))
                .set_cell("name", text(code))
                .set_cell("account_type", text(kind)),
        )
        .await;
        accounts.push(account);
    }
    let journal = create(
        tx,
        company,
        "account.journal",
        RawVals::new()
            .set_cell("name", text("Payment status bank"))
            .set_cell("code", text("PSPB"))
            .set_cell("type", text("bank"))
            .set_cell("company_id", Cell::Id(company))
            .set_cell("default_account_id", Cell::Id(accounts[0])),
    )
    .await;
    let lines = tx
        .env()
        .records("account.journal")
        .unwrap()
        .browse([journal])
        .unwrap()
        .related(tx, "payment_method_line_ids")
        .await
        .unwrap();
    lines
        .write(
            tx,
            RawVals::new().set_cell("payment_account_id", Cell::Id(accounts[1])),
        )
        .await
        .unwrap();
}

/// The order's status is read before each step, so every later read has a cached value to replace:
/// posting the invoice and paying it must both reach the order in the same transaction.
#[test]
fn posting_and_paying_the_invoice_change_a_status_already_read_in_the_transaction() {
    run(async {
        let f = setup().await;
        let mut tx = f.installed.begin(SUPERUSER_ID).await.unwrap();
        bank_journal(&mut tx, f.company).await;
        let order = confirmed_sale(&f, &mut tx).await;
        let invoice = draft_invoice(&f, &mut tx, &order).await;
        assert_eq!(
            order.cell(&mut tx, "payment_status").await.unwrap(),
            text("no_invoice")
        );

        invoice
            .call::<(), ()>(&mut tx, "action_post", ())
            .await
            .unwrap();
        assert_eq!(
            order.cell(&mut tx, "payment_status").await.unwrap(),
            text("not_paid")
        );
        assert_eq!(
            order.cell(&mut tx, "amount_due").await.unwrap(),
            Cell::Decimal(Decimal::from(200))
        );

        let dialog = tx
            .env()
            .with_company(f.company)
            .unwrap()
            .records("account.payment.register")
            .unwrap()
            .create(
                &mut tx,
                vec![RawVals::new().set_commands(
                    "invoice_ids",
                    [Command::set(invoice.ids().into_iter().map(id))],
                )],
            )
            .await
            .unwrap();
        dialog
            .call::<(), Value>(&mut tx, "action_create_payments", ())
            .await
            .unwrap();
        assert_eq!(
            order.cell(&mut tx, "payment_status").await.unwrap(),
            text("paid")
        );
        assert_eq!(
            order.cell(&mut tx, "amount_paid").await.unwrap(),
            Cell::Decimal(Decimal::from(200))
        );
        assert_eq!(
            order.cell(&mut tx, "amount_due").await.unwrap(),
            Cell::Decimal(Decimal::ZERO)
        );
        drop(tx);
        drop(f.db);
    });
}

#[test]
fn invoice_with_unlinked_commercial_item_has_unavailable_order_amounts() {
    run(async {
        let f = setup().await;
        let mut tx = f.installed.begin(SUPERUSER_ID).await.unwrap();
        let order = confirmed_sale(&f, &mut tx).await;
        let invoice = draft_invoice(&f, &mut tx, &order).await;
        invoice
            .write(
                &mut tx,
                RawVals::new().set_commands(
                    "invoice_line_ids",
                    [Command::create(
                        RawVals::new()
                            .set_cell("product_id", Cell::Id(f.desk))
                            .set_cell("quantity", Cell::Decimal(Decimal::ONE))
                            .set_cell("price_unit", Cell::Decimal(Decimal::from(50))),
                    )],
                ),
            )
            .await
            .unwrap();
        invoice
            .call::<(), ()>(&mut tx, "action_post", ())
            .await
            .unwrap();
        assert_eq!(
            order.cell(&mut tx, "payment_status").await.unwrap(),
            text("unavailable")
        );
        assert_eq!(
            order.cell(&mut tx, "amount_due").await.unwrap(),
            Cell::Decimal(Decimal::ZERO)
        );
        drop(tx);
        drop(f.db);
    });
}

/// A blank form of a new order is an unsaved record without an origin: opening it must not fail,
/// and it has no document to summarise.
#[test]
fn unsaved_order_without_an_origin_is_no_invoice() {
    run(async {
        let f = setup().await;
        let mut tx = f.installed.begin(SUPERUSER_ID).await.unwrap();
        let orders = f
            .installed
            .env(SUPERUSER_ID, Context::new())
            .with_company(f.company)
            .unwrap()
            .records("sale.order")
            .unwrap();
        let blank = tx
            .new_record(&orders, RawVals::new(), None, None)
            .await
            .unwrap();
        assert_eq!(
            blank.cell(&mut tx, "payment_status").await.unwrap(),
            text("no_invoice")
        );
        for field in ["amount_invoiced", "amount_paid", "amount_due"] {
            assert_eq!(
                blank.cell(&mut tx, field).await.unwrap(),
                Cell::Decimal(Decimal::ZERO),
                "{field}"
            );
        }
        assert_eq!(
            blank.cell(&mut tx, "has_overdue").await.unwrap(),
            Cell::Bool(false)
        );
        drop(tx);
        drop(f.db);
    });
}

/// An onchange snapshot is a new record whose origin is the saved order: it shows the status of
/// that order's posted documents.
#[test]
fn snapshot_of_an_invoiced_order_keeps_its_status() {
    run(async {
        let f = setup().await;
        let mut tx = f.installed.begin(SUPERUSER_ID).await.unwrap();
        let order = confirmed_sale(&f, &mut tx).await;
        post_invoice(&f, &mut tx, &order).await;
        let snapshot = tx
            .new_record(
                &f.installed
                    .env(SUPERUSER_ID, Context::new())
                    .with_company(f.company)
                    .unwrap()
                    .records("sale.order")
                    .unwrap(),
                RawVals::new(),
                Some(order.rec_ids()[0]),
                None,
            )
            .await
            .unwrap();
        assert_eq!(
            snapshot.cell(&mut tx, "payment_status").await.unwrap(),
            text("not_paid")
        );
        assert_eq!(
            snapshot.cell(&mut tx, "amount_due").await.unwrap(),
            Cell::Decimal(Decimal::from(200))
        );
        drop(tx);
        drop(f.db);
    });
}

/// Open Register Payment on `documents`, with an optional amount, as its button does.
async fn register_dialog(
    f: &Fixture,
    tx: &mut Transaction,
    documents: &[&Records],
    amount: Option<Decimal>,
) -> Records {
    let mut vals = RawVals::new().set_commands(
        "invoice_ids",
        [Command::set(
            documents.iter().flat_map(|document| document.ids()).map(id),
        )],
    );
    if let Some(amount) = amount {
        vals = vals.set_cell("amount", Cell::Decimal(amount));
    }
    tx.env()
        .with_company(f.company)
        .unwrap()
        .records("account.payment.register")
        .unwrap()
        .create(tx, vec![vals])
        .await
        .unwrap()
}

async fn pay(dialog: &Records, tx: &mut Transaction) -> erp_fields::Result<Value> {
    dialog
        .call::<(), Value>(tx, "action_create_payments", ())
        .await
}

async fn decimal_cell(records: &Records, tx: &mut Transaction, field: &str) -> Decimal {
    match records.cell(tx, field).await.unwrap() {
        Cell::Decimal(value) => value,
        other => panic!("{field} is {other:?}"),
    }
}

async fn status(records: &Records, tx: &mut Transaction) -> String {
    match records.cell(tx, "payment_status").await.unwrap() {
        Cell::Str(value) => value.to_string(),
        other => panic!("payment_status is {other:?}"),
    }
}

/// Every journal item of entry `move_id` as (account code, signed balance), one row per item:
/// an empty entry or two offsetting items cannot pass as the expected lines.
async fn posted_lines(tx: &mut Transaction, move_id: i64) -> Vec<(String, Decimal)> {
    tx.flush().await.unwrap();
    let mut rows: Vec<(String, Decimal)> = tx
        .query(
            "SELECT c.code::text, l.balance::text FROM account_move_line l \
             JOIN account_account_code c ON c.account_id = l.account_id \
              AND c.company_id = l.company_id WHERE l.move_id = $1",
            &[&move_id],
        )
        .await
        .unwrap()
        .iter()
        .map(|row| (row.get(0), dec(&row.get::<_, String>(1))))
        .collect();
    rows.sort();
    rows
}

/// Assert the exact posted lines of entry `move_id`, by account code and signed amount.
async fn assert_entry(tx: &mut Transaction, move_id: i64, expected: &[(&str, &str)]) {
    let mut expected: Vec<(String, Decimal)> = expected
        .iter()
        .map(|(code, amount)| ((*code).to_owned(), dec(amount)))
        .collect();
    expected.sort();
    assert_eq!(
        posted_lines(tx, move_id).await,
        expected,
        "the posted lines of entry {move_id}"
    );
}

/// Every unsettled journal item of entry `move_id` as (account code, amount left), one row per
/// item: an offsetting credit and debit are never hidden by a netted sum.
async fn open_items(tx: &mut Transaction, move_id: i64) -> Vec<(String, Decimal)> {
    tx.flush().await.unwrap();
    let mut rows: Vec<(String, Decimal)> = tx
        .query(
            "SELECT c.code::text, o.amount_residual::text FROM account_open_item o \
             JOIN account_move_line l ON l.id = o.line_id \
             JOIN account_account_code c ON c.account_id = l.account_id \
              AND c.company_id = l.company_id \
             WHERE l.move_id = $1 AND o.amount_residual <> 0",
            &[&move_id],
        )
        .await
        .unwrap()
        .iter()
        .map(|row| (row.get(0), dec(&row.get::<_, String>(1))))
        .collect();
    rows.sort();
    rows
}

/// Two units of the desk at 100 each, invoiced at 200 and paid in part at 50: the order shows
/// what was paid and what is still due, the invoice keeps the rest open, and pressing the same
/// dialog again registers nothing.
#[test]
fn a_part_payment_leaves_the_rest_due_on_the_order() {
    run(async {
        let f = setup().await;
        let mut tx = f.installed.begin(SUPERUSER_ID).await.unwrap();
        bank_journal(&mut tx, f.company).await;
        let order = confirmed_sale(&f, &mut tx).await;
        let invoice = post_invoice(&f, &mut tx, &order).await;
        let dialog = register_dialog(&f, &mut tx, &[&invoice], Some(dec("50"))).await;
        pay(&dialog, &mut tx).await.unwrap();

        assert_eq!(status(&order, &mut tx).await, "partial");
        assert_eq!(
            decimal_cell(&order, &mut tx, "amount_invoiced").await,
            Decimal::from(200)
        );
        assert_eq!(
            decimal_cell(&order, &mut tx, "amount_paid").await,
            Decimal::from(50)
        );
        assert_eq!(
            decimal_cell(&order, &mut tx, "amount_due").await,
            Decimal::from(150)
        );
        assert_eq!(
            decimal_cell(&invoice, &mut tx, "amount_residual").await,
            Decimal::from(150)
        );
        // the invoice asks 200 of the customer and earns 200; the payment moves 50 to the bank's
        // outstanding account and settles 50 of the receivable, leaving 150 open on its item
        let invoice_id = invoice.ids()[0];
        assert_entry(
            &mut tx,
            invoice_id,
            &[("PSP121", "200"), ("PSP400", "-200")],
        )
        .await;
        let entry: i64 = tx
            .query("SELECT move_id::int8 FROM account_payment ORDER BY id", &[])
            .await
            .unwrap()[0]
            .get(0);
        assert_entry(&mut tx, entry, &[("PSP111", "50"), ("PSP121", "-50")]).await;
        assert_eq!(
            open_items(&mut tx, invoice_id).await,
            [("PSP121".to_owned(), Decimal::from(150))]
        );
        assert!(
            open_items(&mut tx, entry).await.is_empty(),
            "the payment leaves no open item"
        );

        // a second Pay of the same dialog finds it gone: no second payment, no second effect
        let replay = pay(&dialog, &mut tx).await.unwrap_err();
        assert_eq!(replay.kind(), ErrorKind::Missing, "{}", replay.message());
        let payments: i64 = tx
            .query("SELECT COUNT(*)::int8 FROM account_payment", &[])
            .await
            .unwrap()[0]
            .get(0);
        assert_eq!(payments, 1);
        assert_eq!(
            decimal_cell(&order, &mut tx, "amount_paid").await,
            Decimal::from(50)
        );
        assert_eq!(
            decimal_cell(&order, &mut tx, "amount_due").await,
            Decimal::from(150)
        );
        drop(tx);
        drop(f.db);
    });
}

/// One invoice carrying the lines of two orders cannot be attributed to either: both orders say
/// so and hold zero amounts, while the invoice itself keeps its total and can be paid.
#[test]
fn an_invoice_shared_by_two_orders_leaves_both_orders_without_amounts() {
    run(async {
        let f = setup().await;
        let mut tx = f.installed.begin(SUPERUSER_ID).await.unwrap();
        bank_journal(&mut tx, f.company).await;
        let first = confirmed_sale(&f, &mut tx).await;
        let second = confirmed_order(&f, &mut tx, Decimal::ONE, Decimal::from(100)).await;
        let line = second.related(&mut tx, "order_line").await.unwrap().ids()[0];
        let invoice = draft_invoice(&f, &mut tx, &first).await;
        invoice
            .write(
                &mut tx,
                RawVals::new().set_commands(
                    "invoice_line_ids",
                    [Command::create(
                        RawVals::new()
                            .set_cell("product_id", Cell::Id(f.desk))
                            .set_cell("product_uom_id", Cell::Id(f.unit))
                            .set_cell("sale_line_id", Cell::Id(line))
                            .set_cell("quantity", Cell::Decimal(Decimal::ONE))
                            .set_cell("price_unit", Cell::Decimal(Decimal::from(100))),
                    )],
                ),
            )
            .await
            .unwrap();
        invoice
            .call::<(), ()>(&mut tx, "action_post", ())
            .await
            .unwrap();
        assert_eq!(
            decimal_cell(&invoice, &mut tx, "amount_total").await,
            Decimal::from(300)
        );

        for order in [&first, &second] {
            assert_eq!(status(order, &mut tx).await, "unavailable");
            for field in ["amount_invoiced", "amount_paid", "amount_due"] {
                assert_eq!(
                    decimal_cell(order, &mut tx, field).await,
                    Decimal::ZERO,
                    "{field}"
                );
            }
        }

        // paying the shared invoice does not allocate anything to either order: its 300 are
        // settled as a whole, and no order attributes any of it before or after the payment
        let dialog = register_dialog(&f, &mut tx, &[&invoice], None).await;
        pay(&dialog, &mut tx).await.unwrap();
        assert_eq!(
            decimal_cell(&invoice, &mut tx, "amount_residual").await,
            Decimal::ZERO
        );
        let mut attributed = Decimal::ZERO;
        for order in [&first, &second] {
            assert_eq!(status(order, &mut tx).await, "unavailable");
            for field in ["amount_invoiced", "amount_paid", "amount_due"] {
                assert_eq!(
                    decimal_cell(order, &mut tx, field).await,
                    Decimal::ZERO,
                    "{field} of an order sharing its invoice"
                );
            }
            attributed += decimal_cell(order, &mut tx, "amount_paid").await;
        }
        let settled = decimal_cell(&invoice, &mut tx, "amount_total").await;
        assert_eq!(
            attributed,
            Decimal::ZERO,
            "no order attributes any of the settled {settled}"
        );
        // the shared invoice and its payment keep their own exact lines
        let invoice_id = invoice.ids()[0];
        assert_entry(
            &mut tx,
            invoice_id,
            &[("PSP121", "300"), ("PSP400", "-200"), ("PSP400", "-100")],
        )
        .await;
        let entry: i64 = tx
            .query("SELECT move_id::int8 FROM account_payment ORDER BY id", &[])
            .await
            .unwrap()[0]
            .get(0);
        assert_entry(&mut tx, entry, &[("PSP111", "300"), ("PSP121", "-300")]).await;
        assert!(open_items(&mut tx, invoice_id).await.is_empty());
        assert!(open_items(&mut tx, entry).await.is_empty());
        drop(tx);
        drop(f.db);
    });
}

/// Only commercial product lines must carry an order link: a note line on a linked invoice does
/// not make the order unavailable, and its amounts stay exact.
#[test]
fn a_note_line_on_a_linked_invoice_keeps_the_order_amounts() {
    run(async {
        let f = setup().await;
        let mut tx = f.installed.begin(SUPERUSER_ID).await.unwrap();
        let order = confirmed_sale(&f, &mut tx).await;
        let invoice = draft_invoice(&f, &mut tx, &order).await;
        invoice
            .write(
                &mut tx,
                RawVals::new().set_commands(
                    "invoice_line_ids",
                    [Command::create(
                        RawVals::new()
                            .set_cell("display_type", text("line_note"))
                            .set_cell("name", text("Delivered at the shop")),
                    )],
                ),
            )
            .await
            .unwrap();
        invoice
            .call::<(), ()>(&mut tx, "action_post", ())
            .await
            .unwrap();
        assert_eq!(status(&order, &mut tx).await, "not_paid");
        assert_eq!(
            decimal_cell(&order, &mut tx, "amount_invoiced").await,
            Decimal::from(200)
        );
        assert_eq!(
            decimal_cell(&order, &mut tx, "amount_due").await,
            Decimal::from(200)
        );
        // the note carries no amount and no account: only the two money lines post
        assert_entry(
            &mut tx,
            invoice.ids()[0],
            &[("PSP121", "200"), ("PSP400", "-200")],
        )
        .await;
        drop(tx);
        drop(f.db);
    });
}

/// A customer who pays more than the invoice: the order attributes no more than the invoice, the
/// invoice is settled, and the excess stays open on the payment's own receivable item. Where the
/// excess should appear on the order is an open policy question, so only the stored facts are
/// asserted.
#[test]
fn an_overpayment_is_not_attributed_beyond_the_invoice() {
    run(async {
        let f = setup().await;
        let mut tx = f.installed.begin(SUPERUSER_ID).await.unwrap();
        bank_journal(&mut tx, f.company).await;
        let order = confirmed_sale(&f, &mut tx).await;
        let invoice = post_invoice(&f, &mut tx, &order).await;
        let dialog = register_dialog(&f, &mut tx, &[&invoice], Some(dec("300"))).await;
        pay(&dialog, &mut tx).await.unwrap();

        assert_eq!(status(&order, &mut tx).await, "paid");
        assert_eq!(
            decimal_cell(&order, &mut tx, "amount_invoiced").await,
            Decimal::from(200)
        );
        assert_eq!(
            decimal_cell(&order, &mut tx, "amount_paid").await,
            Decimal::from(200)
        );
        assert_eq!(
            decimal_cell(&order, &mut tx, "amount_due").await,
            Decimal::ZERO
        );
        assert_eq!(
            decimal_cell(&invoice, &mut tx, "amount_residual").await,
            Decimal::ZERO
        );

        let (entry, amount): (i64, Decimal) = {
            let row = tx
                .query(
                    "SELECT move_id::int8, amount FROM account_payment ORDER BY id",
                    &[],
                )
                .await
                .unwrap()
                .remove(0);
            (row.get(0), row.get(1))
        };
        assert_eq!(amount, Decimal::from(300));
        // the invoice asks and earns 200; the payment brings 300 into the outstanding account and
        // credits the receivable with the whole 300
        let invoice_id = invoice.ids()[0];
        assert_entry(
            &mut tx,
            invoice_id,
            &[("PSP121", "200"), ("PSP400", "-200")],
        )
        .await;
        assert_entry(&mut tx, entry, &[("PSP111", "300"), ("PSP121", "-300")]).await;
        assert!(open_items(&mut tx, invoice_id).await.is_empty());
        // one individual item keeps the excess: a customer credit of 100 on the payment
        assert_eq!(
            open_items(&mut tx, entry).await,
            [("PSP121".to_owned(), -Decimal::from(100))]
        );
        drop(tx);
        drop(f.db);
    });
}
