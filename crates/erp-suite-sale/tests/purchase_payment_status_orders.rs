// SPDX-License-Identifier: MIT OR Apache-2.0
//! The payment status of a purchase order in the database. A blank form of a new order is an
//! unsaved record without an origin: opening it must not fail, and it has no bill to summarise. A
//! posted vendor bill leaves the order `not_paid`, and paying the bill makes it `paid`.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "integration assertions"
)]

use std::path::Path;

use erp_fields::{Cell, Date, Decimal, RecId};
use erp_modules::{AddonIndex, InitOptions, ModuleName, ModuleSystem};
use erp_orm::{Command, Context, Orm, RawVals, SUPERUSER_ID, Transaction};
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
        .require_sql_objects([
            &erp_addon_account::reconcile::history_guard::MANIFEST,
            &erp_addon_stock::schema_guards::MANIFEST,
            &erp_addon_stock_account::history_guards::MANIFEST,
            &erp_addon_valuation::MANIFEST,
        ])
        .require_sql_uninstall_guards([&erp_addon_account::reconcile::history_guard::UNINSTALL])
        .native_artifact_identities(identities)
        .view_types(erp_addon_web::view_type_contributions())
        .require_core_tables(erp_security::auth::core_tables())
        .require_core_tables(erp_addon_base::partner_hierarchy::core_tables())
        .code([
            &erp_addon_base::ADDON,
            &erp_addon_barcodes::ADDON,
            &erp_addon_barcodes_gs1_nomenclature::ADDON,
            &erp_addon_uom::ADDON,
            &erp_addon_mail::ADDON,
            &erp_addon_product::ADDON,
            &erp_addon_product_mail::ADDON,
            &erp_addon_web::ADDON,
            &erp_addon_analytic::ADDON,
            &erp_addon_account::ADDON,
            &erp_addon_account_mail::ADDON,
            &erp_addon_reporting::ADDON,
            &erp_addon_stock::ADDON,
            &erp_addon_stock_account::ADDON,
            &erp_addon_valuation::ADDON,
            &erp_addon_stock_mail::ADDON,
            &erp_addon_sales_team::ADDON,
            &erp_addon_sale::ADDON,
            &erp_addon_sale_stock::ADDON,
            &erp_addon_purchase::ADDON,
            &erp_addon_purchase_mail::ADDON,
            &erp_addon_purchase_stock::ADDON,
            &erp_addon_purchase_payment_status::ADDON,
            &erp_addon_purchase_three_way_match::ADDON,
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

/// A database with the purchase payment status addon installed, cloned per test.
async fn installed() -> (TestDb, Orm) {
    let db = TemplateDb::clone_or_init(
        "erp-suite-sale:purchase-payment-status-orders:v2",
        |pool| async move {
            let system = system_for_pool(pool);
            let initialized = Box::pin(system.initialize(InitOptions::new()))
                .await
                .map_err(|e| e.to_string())?;
            if !initialized.post_commit.is_clean() {
                return Err(format!("initialize: {:?}", initialized.post_commit));
            }
            let modules = ["purchase_payment_status"].map(|name| ModuleName::new(name).unwrap());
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

#[test]
fn unsaved_purchase_order_without_an_origin_is_no_invoice() {
    run(async {
        let (db, installed) = installed().await;
        let mut tx = installed.begin(SUPERUSER_ID).await.unwrap();
        let company = xmlid(&mut tx, "base", "main_company").await;
        let orders = installed
            .env(SUPERUSER_ID, Context::new())
            .with_company(company)
            .unwrap()
            .records("purchase.order")
            .unwrap();
        let blank = tx
            .new_record(&orders, RawVals::new(), None, None)
            .await
            .unwrap();
        assert_eq!(
            blank.cell(&mut tx, "payment_status").await.unwrap(),
            Cell::Str("no_invoice".into())
        );
        for field in ["amount_billed", "amount_paid", "amount_due"] {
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
        drop(db);
    });
}

fn text(value: &str) -> Cell {
    Cell::Str(value.into())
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

/// A purchase journal with its accounts, so a bill can be posted, and a bank journal with an
/// outstanding account on its two manual method lines, so a payment can.
async fn books(tx: &mut Transaction, company: i64) {
    let mut accounts = Vec::new();
    for (code, kind) in [
        ("PPS600", "expense"),
        ("PPS211", "liability_payable"),
        ("PPS101", "asset_cash"),
        ("PPS111", "asset_current"),
    ] {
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
    let mut bank = 0;
    for (name, code, kind, account) in [
        ("Payment status bills", "PPSP", "purchase", accounts[0]),
        ("Payment status bank", "PPSB", "bank", accounts[2]),
    ] {
        bank = create(
            tx,
            company,
            "account.journal",
            RawVals::new()
                .set_cell("name", text(name))
                .set_cell("code", text(code))
                .set_cell("type", text(kind))
                .set_cell("company_id", Cell::Id(company))
                .set_cell("default_account_id", Cell::Id(account)),
        )
        .await;
    }
    let lines = tx
        .env()
        .records("account.journal")
        .unwrap()
        .browse([bank])
        .unwrap()
        .related(tx, "payment_method_line_ids")
        .await
        .unwrap();
    lines
        .write(
            tx,
            RawVals::new().set_cell("payment_account_id", Cell::Id(accounts[3])),
        )
        .await
        .unwrap();
}

/// The order's status is read before each step, so every later read has a cached value to replace:
/// posting the bill and paying it must both reach the order in the same transaction.
#[test]
fn posting_and_paying_the_bill_change_a_status_already_read_in_the_transaction() {
    run(async {
        let (db, installed) = installed().await;
        let mut tx = installed.begin(SUPERUSER_ID).await.unwrap();
        let company = xmlid(&mut tx, "base", "main_company").await;
        books(&mut tx, company).await;
        let vendor = create(
            &mut tx,
            company,
            "res.partner",
            RawVals::new().set_cell("name", text("Payment status vendor")),
        )
        .await;
        let unit = xmlid(&mut tx, "uom", "product_uom_unit").await;
        // a service is billed on the ordered quantity, so no receipt is needed
        let service = create(
            &mut tx,
            company,
            "product.product",
            RawVals::new()
                .set_cell("name", text("Maintenance service"))
                .set_cell("type", text("service"))
                .set_cell("uom_id", Cell::Id(unit)),
        )
        .await;
        let order = create(
            &mut tx,
            company,
            "purchase.order",
            RawVals::new()
                .set_cell("partner_id", Cell::Id(vendor))
                .set_cell("company_id", Cell::Id(company))
                .set_commands(
                    "order_line",
                    [Command::create(
                        RawVals::new()
                            .set_cell("product_id", Cell::Id(service))
                            .set_cell("name", text("Maintenance"))
                            .set_cell("product_qty", Cell::Decimal(Decimal::from(3)))
                            .set_cell("price_unit", Cell::Decimal(Decimal::from(40))),
                    )],
                ),
        )
        .await;
        let env = tx.env().with_company(company).unwrap();
        let order = env
            .records("purchase.order")
            .unwrap()
            .browse([order])
            .unwrap();
        order
            .call::<(), ()>(&mut tx, "button_confirm", ())
            .await
            .unwrap();
        let action: Value = order
            .call(&mut tx, "action_create_vendor_bill", ())
            .await
            .unwrap();
        let bill = match action {
            Value::Json(json) => json["res_id"].as_i64().unwrap(),
            other => panic!("not a window action: {other:?}"),
        };
        let bill = env.records("account.move").unwrap().browse([bill]).unwrap();
        assert_eq!(
            order.cell(&mut tx, "payment_status").await.unwrap(),
            text("no_invoice")
        );

        bill.call::<(), ()>(&mut tx, "action_post", ())
            .await
            .unwrap();
        assert_eq!(
            order.cell(&mut tx, "payment_status").await.unwrap(),
            text("not_paid")
        );
        for field in ["amount_billed", "amount_due"] {
            assert_eq!(
                order.cell(&mut tx, field).await.unwrap(),
                Cell::Decimal(Decimal::from(120)),
                "{field}"
            );
        }

        let dialog = env
            .records("account.payment.register")
            .unwrap()
            .create(
                &mut tx,
                vec![
                    RawVals::new().set_commands(
                        "invoice_ids",
                        [Command::set(
                            bill.ids()
                                .into_iter()
                                .map(|id| RecId::from_real(id).unwrap()),
                        )],
                    ),
                ],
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
            Cell::Decimal(Decimal::from(120))
        );
        assert_eq!(
            order.cell(&mut tx, "amount_due").await.unwrap(),
            Cell::Decimal(Decimal::ZERO)
        );
        drop(tx);
        drop(db);
    });
}

/// A down payment bill is one of the order's bills: it counts, is due and is paid, and the bill
/// that deducts it stays attributable to the order.
#[test]
fn a_vendor_down_payment_counts_for_its_order() {
    run(async {
        let (db, installed) = installed().await;
        let mut tx = installed.begin(SUPERUSER_ID).await.unwrap();
        let company = xmlid(&mut tx, "base", "main_company").await;
        books(&mut tx, company).await;
        let prepaid = create(
            &mut tx,
            company,
            "account.account",
            RawVals::new()
                .set_cell("code", text("PPS140"))
                .set_cell("name", text("Vendor advances"))
                .set_cell("account_type", text("asset_prepayments")),
        )
        .await;
        let env = tx.env().with_company(company).unwrap();
        env.records("res.company")
            .unwrap()
            .browse([company])
            .unwrap()
            .write(
                &mut tx,
                RawVals::new().set_cell("vendor_advance_account_id", Cell::Id(prepaid)),
            )
            .await
            .unwrap();
        let vendor = create(
            &mut tx,
            company,
            "res.partner",
            RawVals::new().set_cell("name", text("Advance vendor")),
        )
        .await;
        let service = create(
            &mut tx,
            company,
            "product.product",
            RawVals::new()
                .set_cell("name", text("Advance service"))
                .set_cell("type", text("service")),
        )
        .await;
        let order = create(
            &mut tx,
            company,
            "purchase.order",
            RawVals::new()
                .set_cell("partner_id", Cell::Id(vendor))
                .set_cell("company_id", Cell::Id(company))
                .set_commands(
                    "order_line",
                    [Command::create(
                        RawVals::new()
                            .set_cell("product_id", Cell::Id(service))
                            .set_cell("name", text("Maintenance"))
                            .set_cell("product_qty", Cell::Decimal(Decimal::ONE))
                            .set_cell("price_unit", Cell::Decimal(Decimal::from(120))),
                    )],
                ),
        )
        .await;
        let order = env
            .records("purchase.order")
            .unwrap()
            .browse([order])
            .unwrap();
        order
            .call::<(), ()>(&mut tx, "button_confirm", ())
            .await
            .unwrap();
        let expect = async |tx: &mut Transaction, status: &str, count: i32, due: i32| {
            assert_eq!(
                order.cell(tx, "payment_status").await.unwrap(),
                text(status)
            );
            assert_eq!(
                order.cell(tx, "invoice_count").await.unwrap(),
                Cell::Int(count)
            );
            assert_eq!(
                order.cell(tx, "amount_due").await.unwrap(),
                Cell::Decimal(Decimal::from(due))
            );
        };
        expect(&mut tx, "no_invoice", 0, 0).await;
        let wizard = env
            .records("purchase.advance.payment.bill")
            .unwrap()
            .create(
                &mut tx,
                vec![
                    RawVals::new()
                        .set_cell("purchase_order_id", Cell::Id(order.ids()[0]))
                        .set_cell("method", text("fixed"))
                        .set_cell("fixed_amount", Cell::Decimal(Decimal::from(20))),
                ],
            )
            .await
            .unwrap();
        let bill_of = |action: Value| match action {
            Value::Json(json) => env
                .records("account.move")
                .unwrap()
                .browse([json["res_id"].as_i64().unwrap()])
                .unwrap(),
            other => panic!("not a window action: {other:?}"),
        };
        let action: Value = wizard
            .call(&mut tx, "action_create_bill", ())
            .await
            .unwrap();
        let paid = bill_of(action);
        expect(&mut tx, "no_invoice", 1, 0).await;
        paid.call::<(), ()>(&mut tx, "action_post", ())
            .await
            .unwrap();
        expect(&mut tx, "not_paid", 1, 20).await;
        let dialog = env
            .records("account.payment.register")
            .unwrap()
            .create(
                &mut tx,
                vec![RawVals::new().set_commands(
                    "invoice_ids",
                    [Command::set([RecId::from_real(paid.ids()[0]).unwrap()])],
                )],
            )
            .await
            .unwrap();
        dialog
            .call::<(), Value>(&mut tx, "action_create_payments", ())
            .await
            .unwrap();
        expect(&mut tx, "paid", 1, 0).await;
        let action: Value = order
            .call(&mut tx, "action_bill_remaining", ())
            .await
            .unwrap();
        let last = bill_of(action);
        last.call::<(), ()>(&mut tx, "action_post", ())
            .await
            .unwrap();
        expect(&mut tx, "partial", 2, 100).await;
        drop(tx);
        drop(db);
    });
}

/// A payment term of two 50% instalments: the first 30 days before the bill date and the second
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

/// The instalment lines of `bill` and their due dates, earliest first.
async fn instalments(tx: &mut Transaction, bill: i64) -> Vec<(i64, Date)> {
    tx.query(
        "SELECT id::int8, date_maturity FROM account_move_line \
         WHERE move_id=$1 AND display_type='payment_term' ORDER BY date_maturity",
        &[&bill],
    )
    .await
    .unwrap()
    .iter()
    .map(|row| (row.get(0), row.get(1)))
    .collect()
}

/// A bill of 1000.00 on two instalments, the first 30 days overdue and the second 31 days ahead,
/// nothing paid: the order is overdue by the first instalment, not by the bill's last one.
#[test]
fn unpaid_order_with_a_first_instalment_overdue_is_overdue_by_it() {
    run(async {
        let (db, installed) = installed().await;
        let mut tx = installed.begin(SUPERUSER_ID).await.unwrap();
        let company = xmlid(&mut tx, "base", "main_company").await;
        books(&mut tx, company).await;
        let term = two_instalment_term(&mut tx, company).await;
        let vendor = create(
            &mut tx,
            company,
            "res.partner",
            RawVals::new().set_cell("name", text("Instalment vendor")),
        )
        .await;
        let unit = xmlid(&mut tx, "uom", "product_uom_unit").await;
        let service = create(
            &mut tx,
            company,
            "product.product",
            RawVals::new()
                .set_cell("name", text("Instalment service"))
                .set_cell("type", text("service"))
                .set_cell("uom_id", Cell::Id(unit)),
        )
        .await;
        let order = create(
            &mut tx,
            company,
            "purchase.order",
            RawVals::new()
                .set_cell("partner_id", Cell::Id(vendor))
                .set_cell("company_id", Cell::Id(company))
                .set_cell("payment_term_id", Cell::Id(term))
                .set_commands(
                    "order_line",
                    [Command::create(
                        RawVals::new()
                            .set_cell("product_id", Cell::Id(service))
                            .set_cell("name", text("Service"))
                            .set_cell("product_qty", Cell::Decimal(Decimal::from(10)))
                            .set_cell("price_unit", Cell::Decimal(Decimal::from(100))),
                    )],
                ),
        )
        .await;
        let env = tx.env().with_company(company).unwrap();
        let order = env
            .records("purchase.order")
            .unwrap()
            .browse([order])
            .unwrap();
        order
            .call::<(), ()>(&mut tx, "button_confirm", ())
            .await
            .unwrap();
        let action: Value = order
            .call(&mut tx, "action_create_vendor_bill", ())
            .await
            .unwrap();
        let bill = match action {
            Value::Json(json) => json["res_id"].as_i64().unwrap(),
            other => panic!("not a window action: {other:?}"),
        };
        let bill = env.records("account.move").unwrap().browse([bill]).unwrap();
        bill.call::<(), ()>(&mut tx, "action_post", ())
            .await
            .unwrap();
        let today = erp_addon_base::company_calendar::business_date(&mut tx, company)
            .await
            .unwrap();
        let first = Date::from_days(today.days() - 30);
        let second = Date::from_days(today.days() + 31);
        let terms = instalments(&mut tx, bill.ids()[0]).await;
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
        bill.env()
            .records("account.move.line")
            .unwrap()
            .browse([terms[0].0])
            .unwrap()
            .write(
                &mut tx,
                RawVals::new().set_cell("date_maturity", Cell::Date(today)),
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
        assert_eq!(
            order.cell(&mut tx, "days_overdue").await.unwrap(),
            Cell::Int(0)
        );
        drop(tx);
        drop(db);
    });
}

#[path = "purchase_payment_status_orders/vendor_credit_match.rs"]
mod vendor_credit_match;

#[path = "purchase_payment_status_orders/vendor_returns.rs"]
mod vendor_returns;

#[path = "purchase_payment_status_orders/vendor_credit_floor.rs"]
mod vendor_credit_floor;
