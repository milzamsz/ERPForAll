// SPDX-License-Identifier: MIT OR Apache-2.0
//! Stock to general ledger reconciliation through the installed stack: the `valuation` posting
//! ledger against the posted general ledger, the receipts-not-invoiced clearing account, the aged
//! partner subledgers and the financial statements, all against PostgreSQL.
//!
//! The tests build their own synthetic data in their own database, like the costing suite next to
//! them, and read the reports through the installed report definitions and the caller's access
//! policy. The anchor amounts are the worked example of the inventory journal plan: receive 10 for
//! 1,000,000, bill 8, ship 4, return 1.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "integration assertions"
)]

use std::future::Future;
use std::path::{Path, PathBuf};

use erp_addon_account::fiscal::calendar::FiscalYearEnd;
use erp_addon_account::fiscal::ensure_periods_with;
use erp_addon_account::fiscal::settings::FiscalCalendar;
use erp_addon_reporting::line::LineId;
use erp_addon_reporting::runtime;
use erp_modules::system::{InitOptions, ModuleSystem};
use erp_modules::{AddonIndex, ModuleName};
use erp_orm::{Command, Context, Orm, SUPERUSER_ID, UserId};
use erp_sdk::BeginOptions;
use erp_sdk::prelude::*;
use erp_sdk::{Decimal, ErrorKind};
use erp_testkit::{TemplateDb, TestDb};
use serde_json::{Value as Json, json};

#[path = "support/accounting.rs"]
mod bill_books;

// ----------------------------------------------------------------------------------------------
// harness
// ----------------------------------------------------------------------------------------------

fn addons_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .join("addons")
}

/// Run a test body on a thread with a large stack: a full install chain exceeds the default one.
fn run<F: Future<Output = ()>>(build: impl FnOnce() -> F + Send + 'static) {
    std::thread::Builder::new()
        .stack_size(16 * 1024 * 1024)
        .spawn(move || {
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()
                .unwrap()
                .block_on(build());
        })
        .unwrap()
        .join()
        .unwrap();
}

fn system_for_pool(pool: erp_testkit::deadpool_postgres::Pool) -> ModuleSystem {
    let mut index = AddonIndex::new(true);
    index.add_dev_path(addons_dir());
    ModuleSystem::builder(pool, index)
        .view_types(erp_addon_web::view_type_contributions())
        .native_artifact_identities(bill_books::identities())
        .code(erp_cli::native_addons::DESCRIPTORS.iter().copied())
        .require_sql_objects(erp_cli::native_addons::SQL_MANIFESTS.iter().copied())
        .require_sql_uninstall_guards(erp_cli::native_addons::UNINSTALL_MANIFESTS.iter().copied())
        .require_core_tables(erp_addon_base::partner_hierarchy::core_tables())
        .require_core_tables(erp_security::auth::core_tables())
        .build()
        .unwrap()
}

/// A database with the valuation ledger, its purchase bridge and the accounting reports installed,
/// cloned from a template.
async fn installed() -> (TestDb, Orm) {
    let db = TemplateDb::builder("erp-cli:valuation_reconciliation:v2")
        .pool_size(8)
        .clone_or_init(move |pool| async move {
            let system = system_for_pool(pool);
            let init = Box::pin(system.initialize(InitOptions::new().with_skip_auto_install(true)))
                .await
                .map_err(|e| e.to_string())?;
            if !init.post_commit.is_clean() {
                return Err(format!("initialize: {:?}", init.post_commit));
            }
            let env = init.orm.env(SUPERUSER_ID, Context::new());
            let modules = [
                "valuation",
                "purchase_stock",
                "account_reporting",
                "stock_card_account",
            ]
            .map(|name| ModuleName::new(name).unwrap());
            let done = Box::pin(system.button_immediate_install(&env, &modules))
                .await
                .map_err(|e| e.to_string())?;
            if !done.post_commit.is_clean() {
                return Err(format!("install: {:?}", done.post_commit));
            }
            Ok::<(), String>(())
        })
        .await
        .unwrap();
    let loaded = Box::pin(system_for_pool(db.pool().clone()).load())
        .await
        .unwrap();
    let orm = bill_books::policy_orm(&db, &loaded.orm).await;
    (db, orm)
}

fn dec(value: &str) -> Decimal {
    Decimal::from_str_exact(value).unwrap()
}

fn text(value: &str) -> Cell {
    Cell::Str(value.into())
}

fn day(date: Date, offset: i32) -> Date {
    Date::from_days(date.days() + offset)
}

/// The last day of the month of `date`.
fn month_end(date: Date) -> Date {
    let (year, month, _) = date.ymd();
    let (year, month) = if month == 12 {
        (year + 1, 1)
    } else {
        (year, month + 1)
    };
    day(Date::from_ymd(year, month, 1).unwrap(), -1)
}

/// A user of `company` in the named groups (`module`, `xmlid`).
async fn user(tx: &mut Transaction, login: &str, company: i64, groups: &[(&str, &str)]) -> UserId {
    let mut ids = Vec::new();
    for (module, name) in groups {
        ids.push(RecId::from_real(bill_books::xml_id(tx, module, name).await).unwrap());
    }
    let created = tx
        .env()
        .records("res.users")
        .unwrap()
        .create(
            tx,
            vec![
                RawVals::new()
                    .set_cell("name", text(login))
                    .set_cell("login", text(login))
                    .set_cell("password", text(&format!("{login}-fixture-password")))
                    .set_cell("company_id", Cell::Id(company))
                    .set_commands(
                        "company_ids",
                        [Command::Set(vec![RecId::from_real(company).unwrap()])],
                    )
                    .set_commands("group_ids", [Command::Set(ids)]),
            ],
        )
        .await
        .unwrap();
    UserId::new(created.ids()[0]).unwrap()
}

// ----------------------------------------------------------------------------------------------
// the world of one test
// ----------------------------------------------------------------------------------------------

struct W {
    orm: Orm,
    company: i64,
    today: Date,
    tz: &'static str,
    unit: i64,
    books: bill_books::Books,
    asset: i64,
    grni: i64,
    cogs: i64,
    adj: i64,
    var: i64,
    nrv_allowance: i64,
    nrv_expense: i64,
    journal: i64,
    product: i64,
    a: UserId,
    b: UserId,
    ops: UserId,
    reader: UserId,
    clerk: UserId,
    inventory_report: i64,
    clearing_report: i64,
    ar_report: i64,
    ap_report: i64,
    trial_report: i64,
    position_report: i64,
    profit_report: i64,
}

async fn setup() -> (TestDb, W) {
    let (db, orm) = installed().await;
    let mut tx = erp_testkit::begin_audited_fixture(&orm, SUPERUSER_ID)
        .await
        .unwrap();
    let company = bill_books::main_company(&mut tx).await;
    let unit = bill_books::xml_id(&mut tx, "uom", "product_uom_unit").await;
    let env = tx.env().with_company(company).unwrap();
    let product = env
        .records("product.product")
        .unwrap()
        .create(
            &mut tx,
            vec![
                RawVals::new()
                    .set_cell("name", text("Reconciled item"))
                    .set_cell("uom_id", Cell::Id(unit))
                    .set_cell("standard_price", Cell::Decimal(Decimal::ZERO)),
            ],
        )
        .await
        .unwrap();
    product
        .write(
            &mut tx,
            RawVals::new().set_cell("is_storable", Cell::Bool(true)),
        )
        .await
        .unwrap();
    let product = product.ids()[0];
    // the first user created must be an administrator
    let _admin = user(&mut tx, "recon-admin", company, &[("base", "group_system")]).await;
    tx.commit().await.unwrap();
    drop(tx);

    // Stock validation and current-only reports read their own clocks. Use the same business
    // day for both, choosing a zone where the next midnight is at least twelve hours away.
    let now = DateTime::now();
    let tz = if now.time().0 < 12 {
        "UTC"
    } else {
        "Etc/GMT+12"
    };
    let today = Date::context_today_at(tz, now).unwrap();
    let w = company_books(orm, company, product, unit, today, tz).await;
    (db, w)
}

async fn other_company(w: &W) -> i64 {
    let mut tx = erp_testkit::begin_audited_fixture(&w.orm, SUPERUSER_ID)
        .await
        .unwrap();
    let other = bill_books::other_company(&mut tx, w.company).await;
    tx.commit().await.unwrap();
    other
}

/// The world of `setup` and a second company of the same stack, with its own books, periods,
/// published book, stock and users. Its records are built by the same helpers as company A's.
async fn setup_pair() -> (TestDb, W, W) {
    let (db, w) = setup().await;
    let other = other_company(&w).await;
    let peer = company_books(w.orm.clone(), other, w.product, w.unit, w.today, w.tz).await;
    (db, w, peer)
}

async fn company_books(
    orm: Orm,
    company: i64,
    product: i64,
    unit: i64,
    today: Date,
    tz: &'static str,
) -> W {
    let mut tx = erp_testkit::begin_audited_fixture(&orm, SUPERUSER_ID)
        .await
        .unwrap();
    tx.env()
        .records("res.company")
        .unwrap()
        .browse([company])
        .unwrap()
        .write(&mut tx, RawVals::new().set_cell("tz", text(tz)))
        .await
        .unwrap();
    let books = bill_books::books(&mut tx, company).await;
    let asset = bill_books::account(&mut tx, company, "140000", "asset_current").await;
    let grni = bill_books::account(&mut tx, company, "210500", "liability_current").await;
    let cogs = bill_books::account(&mut tx, company, "500000", "expense").await;
    let adj = bill_books::account(&mut tx, company, "510000", "expense").await;
    let var = bill_books::account(&mut tx, company, "520000", "expense").await;
    let nrv_allowance = bill_books::account(&mut tx, company, "149100", "asset_current").await;
    let nrv_expense = bill_books::account(&mut tx, company, "530000", "expense").await;
    let journal = bill_books::journal(&mut tx, company, "STJ", "general", None).await;
    let login = |role: &str| format!("recon-{company}-{role}");
    let manager = [
        ("account", "group_account_manager"),
        ("stock", "group_stock_manager"),
        ("purchase", "group_purchase_manager"),
    ];
    let a = user(&mut tx, &login("manager-a"), company, &manager).await;
    let b = user(&mut tx, &login("manager-b"), company, &manager).await;
    let ops = user(&mut tx, &login("operator"), company, &manager).await;
    let reader = user(
        &mut tx,
        &login("reader"),
        company,
        &[("account", "group_account_readonly")],
    )
    .await;
    let clerk = user(
        &mut tx,
        &login("clerk"),
        company,
        &[("stock", "group_stock_user")],
    )
    .await;
    let inventory_report = bill_books::xml_id(&mut tx, "valuation", "report_inventory_gl").await;
    let clearing_report = bill_books::xml_id(&mut tx, "valuation", "report_receipts_bills").await;
    let ar_report =
        bill_books::xml_id(&mut tx, "account_reporting", "report_aged_receivable").await;
    let ap_report = bill_books::xml_id(&mut tx, "account_reporting", "report_aged_payable").await;
    let trial_report =
        bill_books::xml_id(&mut tx, "account_reporting", "report_ledger_trial_balance").await;
    let position_report =
        bill_books::xml_id(&mut tx, "account_reporting", "report_balance_sheet").await;
    let profit_report =
        bill_books::xml_id(&mut tx, "account_reporting", "report_profit_loss").await;
    tx.commit().await.unwrap();
    drop(tx);

    let (year, month, _) = today.ymd();
    let calendar = FiscalCalendar::new(FiscalYearEnd::new(31, 12).unwrap(), 12).unwrap();
    ensure_periods_with(
        &orm,
        BeginOptions::new(SUPERUSER_ID),
        &calendar,
        company,
        bill_books::d(year, 1, 1),
        bill_books::d(year, 12, 31),
    )
    .await
    .unwrap();
    if month == 12 {
        // A bill after the December month end falls in the next year, inside the default
        // fiscal-period horizon.
        ensure_periods_with(
            &orm,
            BeginOptions::new(SUPERUSER_ID),
            &calendar,
            company,
            bill_books::d(year + 1, 1, 1),
            bill_books::d(year + 1, 1, 2),
        )
        .await
        .unwrap();
    }
    // A company zone can put a receipt on the adjacent day, so a new-year edge needs its period
    // as well.
    ensure_periods_with(
        &orm,
        BeginOptions::new(SUPERUSER_ID),
        &calendar,
        company,
        day(today, -2),
        day(today, 2),
    )
    .await
    .unwrap();

    let w = W {
        orm,
        company,
        today,
        tz,
        unit,
        books,
        asset,
        grni,
        cogs,
        adj,
        var,
        nrv_allowance,
        nrv_expense,
        journal,
        product,
        a,
        b,
        ops,
        reader,
        clerk,
        inventory_report,
        clearing_report,
        ar_report,
        ap_report,
        trial_report,
        position_report,
        profit_report,
    };
    publish_book(&w).await;
    w
}

/// A published primary book with the inventory, clearing, cost-of-sales, adjustment, variance and
/// NRV accounts of the world.
async fn publish_book(w: &W) {
    let mut tx = erp_testkit::begin_audited_fixture(&w.orm, SUPERUSER_ID)
        .await
        .unwrap();
    let env = tx.env().with_company(w.company).unwrap();
    let book = env
        .records("stock.posting.book")
        .unwrap()
        .create(
            &mut tx,
            vec![
                RawVals::new()
                    .set_cell("name", text("Primary inventory book"))
                    .set_cell("company_id", Cell::Id(w.company))
                    .set_cell("effective_from", Cell::Date(bill_books::d(2020, 1, 1)))
                    .set_cell("journal_id", Cell::Id(w.journal))
                    .set_cell("asset_id", Cell::Id(w.asset))
                    .set_cell("grni_id", Cell::Id(w.grni))
                    .set_cell("cogs_id", Cell::Id(w.cogs))
                    .set_cell("adjustment_id", Cell::Id(w.adj))
                    .set_cell("variance_id", Cell::Id(w.var))
                    .set_cell("nrv_allowance_id", Cell::Id(w.nrv_allowance))
                    .set_cell("nrv_expense_id", Cell::Id(w.nrv_expense))
                    .set_cell("method", text("average"))
                    .set_cell("cost_scope", text("company")),
            ],
        )
        .await
        .unwrap();
    book.call::<(), ()>(&mut tx, "action_publish", ())
        .await
        .unwrap();
    tx.commit().await.unwrap();
}

// ----------------------------------------------------------------------------------------------
// business steps
// ----------------------------------------------------------------------------------------------

async fn su(w: &W) -> Transaction {
    w.orm.begin(w.ops).await.unwrap()
}

/// A confirmed purchase order of `qty` units at `price` each, with its receipt transfer not yet
/// validated: `(order, receipt picking)`.
async fn purchase(tx: &mut Transaction, w: &W, qty: &str, price: &str) -> (i64, i64) {
    let env = tx
        .env()
        .with_company(w.company)
        .unwrap()
        .with_context([("allowed_company_ids", Value::list([Value::Int(w.company)]))]);
    let order = env
        .records("purchase.order")
        .unwrap()
        .create(
            tx,
            vec![
                RawVals::new()
                    .set_cell("partner_id", Cell::Id(w.books.vendor))
                    .set_commands(
                        "order_line",
                        [Command::Create(
                            RawVals::new()
                                .set_cell("product_id", Cell::Id(w.product))
                                .set_cell("uom_id", Cell::Id(w.unit))
                                .set_cell("product_qty", Cell::Decimal(dec(qty)))
                                .set_cell("price_unit", Cell::Decimal(dec(price))),
                        )],
                    ),
            ],
        )
        .await
        .unwrap();
    order
        .call::<(), ()>(tx, "button_confirm", ())
        .await
        .unwrap();
    let rows = tx
        .query(
            "SELECT picking_id FROM purchase_stock_receipt_link WHERE order_id=$1",
            &[&order.ids()[0]],
        )
        .await
        .unwrap();
    (order.ids()[0], rows[0].get(0))
}

fn picking(tx: &Transaction, id: i64) -> Records {
    tx.env()
        .records("stock.picking")
        .unwrap()
        .browse([id])
        .unwrap()
}

async fn validate(tx: &mut Transaction, picking_id: i64) -> erp_sdk::Result<()> {
    let record = picking(tx, picking_id);
    tx.savepoint(async move |tx| record.call::<(), ()>(tx, "button_validate", ()).await)
        .await
}

/// Receive `qty` units at `price` each through a purchase order; returns `(order, receipt)`.
async fn receive(tx: &mut Transaction, w: &W, qty: &str, price: &str) -> (i64, i64) {
    let (order, receipt) = purchase(tx, w, qty, price).await;
    validate(tx, receipt).await.unwrap();
    (order, receipt)
}

/// The purchase order line of `order`.
async fn order_line(tx: &mut Transaction, order: i64) -> i64 {
    tx.query(
        "SELECT id FROM purchase_order_line WHERE order_id=$1 ORDER BY id LIMIT 1",
        &[&order],
    )
    .await
    .unwrap()[0]
        .get(0)
}

/// Post a vendor bill of `qty` units of the order's line on `date`; returns the bill id.
async fn bill_on(tx: &mut Transaction, w: &W, order: i64, qty: &str, date: Date) -> i64 {
    let env = tx
        .env()
        .with_company(w.company)
        .unwrap()
        .with_context([("allowed_company_ids", Value::list([Value::Int(w.company)]))]);
    let po = env
        .records("purchase.order")
        .unwrap()
        .browse([order])
        .unwrap();
    let Value::Json(action) = po
        .call::<(), Value>(tx, "action_create_vendor_bill", ())
        .await
        .unwrap()
    else {
        panic!("expected the vendor bill form")
    };
    let bill_id = action["res_id"].as_i64().unwrap();
    let item: i64 = tx
        .query(
            "SELECT bill_line_id FROM purchase_direct_bill_line WHERE bill_id=$1",
            &[&bill_id],
        )
        .await
        .unwrap()[0]
        .get(0);
    env.records("account.move.line")
        .unwrap()
        .browse([item])
        .unwrap()
        .write(
            tx,
            RawVals::new().set_cell("quantity", Cell::Decimal(dec(qty))),
        )
        .await
        .unwrap();
    let moves = env
        .records("account.move")
        .unwrap()
        .browse([bill_id])
        .unwrap();
    moves
        .write(
            tx,
            RawVals::new()
                .set_cell("invoice_date", Cell::Date(date))
                .set_cell("date", Cell::Date(date)),
        )
        .await
        .unwrap();
    moves.call::<(), ()>(tx, "action_post", ()).await.unwrap();
    bill_id
}

/// Post a vendor bill of `qty` units of the order's line today.
async fn bill(tx: &mut Transaction, w: &W, order: i64, qty: &str) -> i64 {
    bill_on(tx, w, order, qty, w.today).await
}

async fn operation_type(tx: &mut Transaction, company: i64, code: &str) -> (i64, i64, i64) {
    let row = &tx
        .query(
            "SELECT id, default_location_src_id, default_location_dest_id FROM stock_picking_type \
             WHERE company_id=$1 AND code=$2 ORDER BY id LIMIT 1",
            &[&company, &code],
        )
        .await
        .unwrap()[0];
    (row.get(0), row.get(1), row.get(2))
}

/// A transfer of `code` (`outgoing`, `incoming`, `internal`) with one move of `qty` units,
/// confirmed and reserved.
async fn transfer(tx: &mut Transaction, w: &W, code: &str, qty: &str) -> i64 {
    let (kind, src, dest) = operation_type(tx, w.company, code).await;
    let env = tx.env().with_company(w.company).unwrap();
    let picking_id = env
        .records("stock.picking")
        .unwrap()
        .create(
            tx,
            vec![
                RawVals::new()
                    .set_cell("company_id", Cell::Id(w.company))
                    .set_cell("picking_type_id", Cell::Id(kind))
                    .set_cell("location_id", Cell::Id(src))
                    .set_cell("location_dest_id", Cell::Id(dest)),
            ],
        )
        .await
        .unwrap()
        .ids()[0];
    env.records("stock.move")
        .unwrap()
        .create(
            tx,
            vec![
                RawVals::new()
                    .set_cell("company_id", Cell::Id(w.company))
                    .set_cell("picking_id", Cell::Id(picking_id))
                    .set_cell("product_id", Cell::Id(w.product))
                    .set_cell("location_id", Cell::Id(src))
                    .set_cell("location_dest_id", Cell::Id(dest))
                    .set_cell("product_uom_qty", Cell::Decimal(dec(qty))),
            ],
        )
        .await
        .unwrap();
    let record = picking(tx, picking_id);
    record
        .call::<(), ()>(tx, "action_confirm", ())
        .await
        .unwrap();
    record
        .call::<(), ()>(tx, "action_assign", ())
        .await
        .unwrap();
    picking_id
}

/// Ship `qty` units to the customer location and validate the delivery.
async fn ship(tx: &mut Transaction, w: &W, qty: &str) -> i64 {
    let id = transfer(tx, w, "outgoing", qty).await;
    validate(tx, id).await.unwrap();
    id
}

/// A return of `qty` units of the done transfer `original`, validated.
async fn return_some(tx: &mut Transaction, original: i64, qty: &str) -> i64 {
    let action = picking(tx, original)
        .call::<(), Value>(tx, "action_return", ())
        .await
        .unwrap();
    let Value::Map(action) = action else {
        panic!("expected a transfer window action")
    };
    let id = match action.get("res_id") {
        Some(Value::Int(id)) => *id,
        _ => panic!("the return action must carry a record id"),
    };
    let mv: i64 = tx
        .query("SELECT id FROM stock_move WHERE picking_id=$1", &[&id])
        .await
        .unwrap()[0]
        .get(0);
    tx.env()
        .records("stock.move")
        .unwrap()
        .browse([mv])
        .unwrap()
        .write(
            tx,
            RawVals::new().set_cell("product_uom_qty", Cell::Decimal(dec(qty))),
        )
        .await
        .unwrap();
    picking(tx, id)
        .call::<(), ()>(tx, "action_assign", ())
        .await
        .unwrap();
    validate(tx, id).await.unwrap();
    id
}

/// An approved NRV measurement of `amount` on the stocked item, prepared by manager A and approved
/// by manager B.
async fn write_down(w: &W, amount: &str) {
    let mut tx = w.orm.begin(w.a).await.unwrap();
    let env = tx.env().with_company(w.company).unwrap();
    let adjustment = env
        .records("stock.cost.adjustment")
        .unwrap()
        .create(
            &mut tx,
            vec![
                RawVals::new()
                    .set_cell("name", text("NRV measurement"))
                    .set_cell("company_id", Cell::Id(w.company))
                    .set_cell("product_id", Cell::Id(w.product))
                    .set_cell("date", Cell::Date(w.today))
                    .set_cell("kind", text("nrv"))
                    .set_cell("amount", Cell::Decimal(dec(amount)))
                    .set_cell("reason", text("Synthetic evidence for the test")),
            ],
        )
        .await
        .unwrap();
    adjustment
        .call::<(), ()>(&mut tx, "action_submit", ())
        .await
        .unwrap();
    tx.commit().await.unwrap();
    let mut tx = w.orm.begin(w.b).await.unwrap();
    let env = tx.env().with_company(w.company).unwrap();
    env.records("stock.cost.adjustment")
        .unwrap()
        .browse([adjustment.ids()[0]])
        .unwrap()
        .call::<(), ()>(&mut tx, "action_approve", ())
        .await
        .unwrap();
    tx.commit().await.unwrap();
}

// ----------------------------------------------------------------------------------------------
// reading the books
// ----------------------------------------------------------------------------------------------

/// Signed (debit minus credit) balance of `account` over posted entries dated on or before `date`.
async fn gl(tx: &mut Transaction, w: &W, account: i64, date: Date) -> Decimal {
    tx.query(
        "SELECT COALESCE(SUM(l.balance),0) FROM account_move_line l \
         JOIN account_move m ON m.id=l.move_id \
         WHERE l.account_id=$1 AND m.state='posted' AND m.date <= $2 AND m.company_id=$3",
        &[&account, &date, &w.company],
    )
    .await
    .unwrap()[0]
        .get(0)
}

/// `(quantity, value)` across this company's pools for the shared product.
async fn pool(tx: &mut Transaction, w: &W) -> (Decimal, Decimal) {
    let row = &tx
        .query(
            "SELECT COALESCE(SUM(quantity),0), COALESCE(SUM(value),0) \
             FROM stock_cost_pool WHERE product_id=$1 AND company_id=$2",
            &[&w.product, &w.company],
        )
        .await
        .unwrap()[0];
    (row.get(0), row.get(1))
}

/// Number of posted entries whose lines do not sum to zero.
async fn unbalanced_entries(tx: &mut Transaction) -> i64 {
    tx.query(
        "SELECT count(*) FROM (SELECT l.move_id FROM account_move_line l \
         JOIN account_move m ON m.id=l.move_id WHERE m.state='posted' \
         GROUP BY l.move_id HAVING SUM(l.balance)<>0) x",
        &[],
    )
    .await
    .unwrap()[0]
        .get(0)
}

/// Resolve the options of `report` for one company and the caller, with `extra` on top.
async fn options_for(tx: &mut Transaction, report: i64, company: i64, extra: Json) -> Json {
    let mut input = json!({"report": report, "companies": [company]});
    if let Some(map) = extra.as_object() {
        for (key, value) in map {
            input[key] = value.clone();
        }
    }
    let env = tx.env();
    runtime::report_options(&env, tx, report, &input)
        .await
        .unwrap()["options"]
        .clone()
}

/// Run the report with resolved `options` and return the whole answer.
async fn lines(tx: &mut Transaction, options: &Json) -> Json {
    let env = tx.env();
    runtime::report_lines(&env, tx, options).await.unwrap()
}

fn rows(answer: &Json) -> Vec<Json> {
    answer["lines"].as_array().unwrap().clone()
}

/// The line grouped by `field` on `model` with the record id `id`.
fn group_row(lines: &[Json], field: &str, model: &str, id: i64) -> Json {
    let suffix = format!("|group:{field}~{model}~{id}");
    lines
        .iter()
        .find(|row| row["id"].as_str().unwrap().ends_with(&suffix))
        .unwrap_or_else(|| panic!("no line {suffix}: {lines:?}"))
        .clone()
}

/// The line named `name`.
fn named(lines: &[Json], name: &str) -> Json {
    lines
        .iter()
        .find(|row| row["name"] == name)
        .unwrap_or_else(|| panic!("no line {name}: {lines:?}"))
        .clone()
}

fn amount(row: &Json, column: usize) -> Decimal {
    let value = row["cells"][column]["value"]
        .as_str()
        .unwrap_or_else(|| panic!("numeric cell {column}: {row:?}"));
    bill_books::num(value)
}

fn drillable(row: &Json, column: usize) -> bool {
    row["cells"][column]["drillable"].as_bool().unwrap_or(false)
}

/// The account of a trial-balance line.
fn account_of(row: &Json) -> Option<i64> {
    let id = LineId::parse(row["id"].as_str().unwrap()).ok()?;
    let segments = id.segments();
    if segments.len() < 2 {
        return None;
    }
    segments.last()?.value().parse().ok()
}

// ----------------------------------------------------------------------------------------------
// the worked example
// ----------------------------------------------------------------------------------------------

fn iso(date: Date) -> String {
    let (year, month, day) = date.ymd();
    format!("{year:04}-{month:02}-{day:02}")
}

fn single(date: Date) -> Json {
    json!({"preset": "custom", "to": iso(date)})
}

fn range(from: Date, to: Date) -> Json {
    json!({"preset": "custom", "from": iso(from), "to": iso(to)})
}

/// The index of the column labelled `label`.
fn column(options: &Json, label: &str) -> usize {
    options["columns"]
        .as_array()
        .unwrap()
        .iter()
        .position(|column| column["label"] == label)
        .unwrap_or_else(|| panic!("no column {label}: {options}"))
}

/// The sum of `column` over every line whose id groups by `field`.
fn grouped_sum(lines: &[Json], field: &str, column: usize) -> Decimal {
    let marker = format!("|group:{field}~");
    lines
        .iter()
        .filter(|row| row["id"].as_str().unwrap().contains(&marker))
        .map(|row| amount(row, column))
        .sum()
}

/// Receive 10 for 1,000,000, bill 8, ship 4 and return 1: the stock ledger, the inventory account
/// and the clearing account agree at one closing date, and re-running the report on the same
/// snapshot is identical.
#[test]
fn worked_example_reconciles_stock_to_gl_and_clearing_at_one_date() {
    run(worked_example);
}

async fn worked_example() {
    let (db, w) = setup().await;
    let mut tx = su(&w).await;
    // E1/E2: receive 10, bill 8, ship 4, return 1.
    let (order, _) = receive(&mut tx, &w, "10", "100000").await;
    let po_line = order_line(&mut tx, order).await;
    assert_eq!(pool(&mut tx, &w).await, (dec("10"), dec("1000000")));
    bill(&mut tx, &w, order, "8").await;
    let delivery = ship(&mut tx, &w, "4").await;
    assert_eq!(pool(&mut tx, &w).await, (dec("6"), dec("600000")));
    assert_eq!(gl(&mut tx, &w, w.asset, w.today).await, dec("600000"));
    assert_eq!(gl(&mut tx, &w, w.grni, w.today).await, dec("-200000"));
    return_some(&mut tx, delivery, "1").await;
    // The stock ledger, the inventory account and the cost of sales.
    assert_eq!(pool(&mut tx, &w).await, (dec("7"), dec("700000")));
    assert_eq!(gl(&mut tx, &w, w.asset, w.today).await, dec("700000"));
    assert_eq!(gl(&mut tx, &w, w.cogs, w.today).await, dec("300000"));
    assert_eq!(gl(&mut tx, &w, w.grni, w.today).await, dec("-200000"));
    assert_eq!(unbalanced_entries(&mut tx).await, 0);
    tx.commit().await.unwrap();
    drop(tx);

    // The inventory report: the valued stock equals the posted inventory account.
    let mut tx = w.orm.begin(w.reader).await.unwrap();
    let opts = options_for(
        &mut tx,
        w.inventory_report,
        w.company,
        json!({"date": single(w.today)}),
    )
    .await;
    let shown = lines(&mut tx, &opts).await;
    let inventory = rows(&shown);
    let asset = group_row(&inventory, "asset_account_id", "account.account", w.asset);
    assert_eq!(amount(&asset, 0), dec("700000"), "stock ledger");
    assert_eq!(amount(&asset, 1), dec("700000"), "general ledger");
    assert_eq!(amount(&asset, 2), dec("0"), "difference");
    assert_eq!(amount(&asset, 3), dec("0"), "allowance");
    let allowance = group_row(
        &inventory,
        "asset_account_id",
        "account.account",
        w.nrv_allowance,
    );
    assert_eq!(amount(&allowance, 2), dec("0"), "allowance difference");
    for row in &inventory {
        assert_eq!(amount(row, 2), dec("0"), "{row}");
    }

    // Re-running the same snapshot gives the same lines.
    let again = {
        let mut tx = w.orm.begin(w.reader).await.unwrap();
        let opts = options_for(
            &mut tx,
            w.inventory_report,
            w.company,
            json!({"date": single(w.today)}),
        )
        .await;
        let second = lines(&mut tx, &opts).await;
        second["lines"].clone()
    };
    assert_eq!(
        shown["lines"], again,
        "the same snapshot reconciles the same"
    );

    // Two more connections read the same snapshot at the same time: one answer.
    let mut first = w.orm.begin(w.reader).await.unwrap();
    let mut second = w.orm.begin(w.reader).await.unwrap();
    let first_env = first.env();
    let second_env = second.env();
    let (left, right) = tokio::join!(
        runtime::report_lines(&first_env, &mut first, &opts),
        runtime::report_lines(&second_env, &mut second, &opts),
    );
    assert_eq!(
        left.unwrap()["lines"],
        right.unwrap()["lines"],
        "concurrent readers see the same reconciliation"
    );
    first.commit().await.unwrap();
    second.commit().await.unwrap();
    drop((first, second));

    // The receipts-not-invoiced report: 2 units of the receipt stay unbilled.
    let opts = options_for(
        &mut tx,
        w.clearing_report,
        w.company,
        json!({"date": single(w.today)}),
    )
    .await;
    let shown = lines(&mut tx, &opts).await;
    let clearing = rows(&shown);
    let line = group_row(
        &clearing,
        "purchase_line_id",
        "purchase.order.line",
        po_line,
    );
    assert_eq!(amount(&line, 0), dec("1000000"), "received at cost");
    assert_eq!(amount(&line, 1), dec("800000"), "billed to clearing");
    assert_eq!(amount(&line, 2), dec("200000"), "open clearing");
    assert_eq!(amount(&line, 3), dec("0"), "approved price differences");
    assert_eq!(amount(&line, 4), dec("2"), "unbilled units");
    assert_eq!(amount(&line, 5), dec("0"), "oldest open receipt");
    // The clearing total is the credit balance of the clearing account.
    let open = grouped_sum(&clearing, "purchase_line_id", 2);
    assert_eq!(open, -gl(&mut tx, &w, w.grni, w.today).await);
    tx.commit().await.unwrap();
    drop(tx);
    db.cleanup().await.unwrap();
}

// ----------------------------------------------------------------------------------------------
// a seeded difference
// ----------------------------------------------------------------------------------------------

/// A manual entry on the inventory account is a difference the report shows, and its ledger
/// evidence is the entry that made it.
#[test]
fn a_seeded_difference_is_reported_with_its_ledger_evidence() {
    run(seeded_difference);
}

async fn seeded_difference() {
    let (db, w) = setup().await;
    let mut tx = su(&w).await;
    receive(&mut tx, &w, "10", "100000").await;
    // A hand-written entry on the inventory account, outside the cost ledger.
    let manual = bill_books::posted_entry(
        &mut tx,
        &w.books,
        w.asset,
        w.books.expense,
        None,
        "50000",
        w.today,
    )
    .await;
    let manual_lines: Vec<i64> = tx
        .query(
            "SELECT id FROM account_move_line WHERE move_id=ANY($1)",
            &[&manual.ids()],
        )
        .await
        .unwrap()
        .iter()
        .map(|row| row.get(0))
        .collect();
    assert_eq!(gl(&mut tx, &w, w.asset, w.today).await, dec("1050000"));
    assert_eq!(unbalanced_entries(&mut tx).await, 0);
    tx.commit().await.unwrap();
    drop(tx);

    let mut tx = w.orm.begin(w.reader).await.unwrap();
    let opts = options_for(
        &mut tx,
        w.inventory_report,
        w.company,
        json!({"date": single(w.today)}),
    )
    .await;
    let env = tx.env();
    let shown = lines(&mut tx, &opts).await;
    let inventory = rows(&shown);
    let asset = group_row(&inventory, "asset_account_id", "account.account", w.asset);
    assert_eq!(amount(&asset, 0), dec("1000000"), "stock ledger");
    assert_eq!(amount(&asset, 1), dec("1050000"), "general ledger");
    assert_eq!(amount(&asset, 2), dec("-50000"), "difference");
    // The derived difference carries no evidence of its own.
    assert!(!drillable(&asset, 2));
    let refused = runtime::report_drill(
        &env,
        &mut tx,
        &opts,
        asset["id"].as_str().unwrap(),
        &json!({"cell": 2}),
    )
    .await
    .unwrap_err();
    assert_eq!(refused.kind(), ErrorKind::Validation);
    assert!(refused.message().contains("Choose a reconciliation column"));

    // The ledger cell opens exactly the posted lines behind it, including the manual entry.
    let action = runtime::report_drill(
        &env,
        &mut tx,
        &opts,
        asset["id"].as_str().unwrap(),
        &json!({"cell": 1}),
    )
    .await
    .unwrap();
    let domain = Domain::from_json(&action["domain"]).unwrap();
    let found = env
        .records("account.move.line")
        .unwrap()
        .search(&mut tx, &domain)
        .await
        .unwrap();
    let ids = found.ids();
    let ledger: Decimal = tx
        .query(
            "SELECT COALESCE(SUM(balance),0) FROM account_move_line WHERE id=ANY($1)",
            &[&ids],
        )
        .await
        .unwrap()[0]
        .get(0);
    assert_eq!(ledger, dec("1050000"));
    assert!(
        manual_lines.iter().any(|id| ids.contains(id)),
        "the manual entry is part of the ledger evidence"
    );
    tx.commit().await.unwrap();
    drop(tx);
    db.cleanup().await.unwrap();
}

// ----------------------------------------------------------------------------------------------
// the period-end cut-off
// ----------------------------------------------------------------------------------------------

/// Both sides of the report carry only this company's inventory, with no difference on any row.
async fn inventory_asset_agrees(tx: &mut Transaction, w: &W, date: Date, expected: Decimal) {
    let options = options_for(
        tx,
        w.inventory_report,
        w.company,
        json!({"date": single(date)}),
    )
    .await;
    let inventory = rows(&lines(tx, &options).await);
    let asset = group_row(&inventory, "asset_account_id", "account.account", w.asset);
    assert_eq!(
        amount(&asset, column(&options, "source")),
        expected,
        "stock ledger at {date}"
    );
    assert_eq!(
        amount(&asset, column(&options, "ledger")),
        expected,
        "general ledger at {date}"
    );
    for label in ["source", "ledger"] {
        assert_eq!(
            grouped_sum(&inventory, "asset_account_id", column(&options, label)),
            expected,
            "company {} {label} at {date}",
            w.company
        );
    }
    assert_eq!(
        amount(&asset, column(&options, "difference")),
        Decimal::ZERO,
        "difference at {date}"
    );
    let difference = column(&options, "difference");
    for row in &inventory {
        assert_eq!(amount(row, difference), Decimal::ZERO, "{date}: {row}");
    }
}

/// Goods received before the month end and billed after it stay in the clearing account and the
/// ageing of the report, and the report difference is the credit balance of that account.
#[test]
fn goods_received_before_the_month_end_stay_unbilled_until_the_bill() {
    run(period_end);
}

async fn period_end() {
    let (db, w) = setup().await;
    let end = month_end(w.today);
    let after = day(end, 1);
    let days_open = end.days() - w.today.days();

    let mut tx = su(&w).await;
    let (order, _) = receive(&mut tx, &w, "10", "100000").await;
    let po_line = order_line(&mut tx, order).await;
    // The bill arrives after the closing date.
    bill_on(&mut tx, &w, order, "8", after).await;
    assert_eq!(gl(&mut tx, &w, w.grni, end).await, dec("-1000000"));
    assert_eq!(gl(&mut tx, &w, w.grni, after).await, dec("-200000"));
    tx.commit().await.unwrap();
    drop(tx);

    let mut tx = w.orm.begin(w.reader).await.unwrap();
    // At the month end: all 10 units are unbilled and the whole clearing balance is open.
    let opts = options_for(
        &mut tx,
        w.clearing_report,
        w.company,
        json!({"date": single(end)}),
    )
    .await;
    let shown = lines(&mut tx, &opts).await;
    let clearing = rows(&shown);
    let line = group_row(
        &clearing,
        "purchase_line_id",
        "purchase.order.line",
        po_line,
    );
    assert_eq!(amount(&line, 0), dec("1000000"), "received at cost");
    assert_eq!(amount(&line, 1), dec("0"), "billed to clearing");
    assert_eq!(amount(&line, 2), dec("1000000"), "open clearing");
    assert_eq!(amount(&line, 4), dec("10"), "unbilled units");
    assert_eq!(amount(&line, 5), Decimal::from(i64::from(days_open)));
    assert_eq!(
        grouped_sum(&clearing, "purchase_line_id", 2),
        -gl(&mut tx, &w, w.grni, end).await
    );
    // The stock ledger itself is unaffected by an unbilled receipt: the received 1,000,000 is on
    // the balance sheet in both books at the month end.
    inventory_asset_agrees(&mut tx, &w, end, dec("1000000")).await;

    // The next day the bill is in and only the 2 unshipped, unbilled units remain.
    let opts = options_for(
        &mut tx,
        w.clearing_report,
        w.company,
        json!({"date": single(after)}),
    )
    .await;
    let shown = lines(&mut tx, &opts).await;
    let clearing = rows(&shown);
    let line = group_row(
        &clearing,
        "purchase_line_id",
        "purchase.order.line",
        po_line,
    );
    assert_eq!(amount(&line, 1), dec("800000"), "billed to clearing");
    assert_eq!(amount(&line, 2), dec("200000"), "open clearing");
    assert_eq!(amount(&line, 4), dec("2"), "unbilled units");
    assert_eq!(amount(&line, 5), Decimal::from(i64::from(days_open) + 1));
    assert_eq!(
        grouped_sum(&clearing, "purchase_line_id", 2),
        -gl(&mut tx, &w, w.grni, after).await
    );
    // The bill clears the clearing account, not the inventory account: both books still carry the
    // received 1,000,000 and nothing differs.
    inventory_asset_agrees(&mut tx, &w, after, dec("1000000")).await;
    tx.commit().await.unwrap();
    drop(tx);
    db.cleanup().await.unwrap();
}

// ----------------------------------------------------------------------------------------------
// aged subledgers
// ----------------------------------------------------------------------------------------------

/// The aged receivable and payable totals are the open items and the control account balances.
#[test]
fn aged_receivable_and_payable_tie_to_open_items_and_control_accounts() {
    run(aged_partners);
}

async fn aged_partners() {
    let (db, w) = setup().await;
    let mut tx = su(&w).await;
    let (order, _) = receive(&mut tx, &w, "10", "100000").await;
    bill(&mut tx, &w, order, "8").await;
    // Receivable: a 600,000 invoice, 250,000 of it paid, and a 150,000 invoice dated after the
    // cut-off, which the as-of report must leave out. Residual at the cut-off: 350,000.
    let invoice = bill_books::posted_invoice(
        &mut tx,
        &w.books,
        "out_invoice",
        w.books.customer,
        "600000",
        w.today,
    )
    .await;
    bill_books::posted_invoice(
        &mut tx,
        &w.books,
        "out_invoice",
        w.books.customer,
        "150000",
        day(w.today, 1),
    )
    .await;
    // The 250,000 payment is a credit on the receivable, matched against the invoice.
    let payment = bill_books::posted_entry(
        &mut tx,
        &w.books,
        w.books.receivable,
        w.books.bank,
        Some(w.books.customer),
        "-250000",
        w.today,
    )
    .await;
    let rec_items = bill_books::items_on(&mut tx, &[&invoice], w.books.receivable).await;
    let pay_items = bill_books::items_on(&mut tx, &[&payment], w.books.receivable).await;
    let both = rec_items.union(&pay_items).unwrap();
    bill_books::try_call(&both, &mut tx, "reconcile")
        .await
        .unwrap();
    // The signed balances net to 350,000 even without reconciliation. Check each allocation.
    assert_eq!(
        rec_items.cell(&mut tx, "amount_residual").await.unwrap(),
        Cell::Decimal(dec("350000")),
        "invoice residual"
    );
    assert_eq!(
        pay_items.cell(&mut tx, "amount_residual").await.unwrap(),
        Cell::Decimal(Decimal::ZERO),
        "payment residual"
    );
    // Up to today the ledger holds the 600,000 invoice and the 250,000 payment; the invoice
    // dated tomorrow is outside the cut-off.
    assert_eq!(
        gl(&mut tx, &w, w.books.receivable, w.today).await,
        dec("350000")
    );
    assert_eq!(
        gl(&mut tx, &w, w.books.payable, w.today).await,
        dec("-800000")
    );
    tx.commit().await.unwrap();
    drop(tx);

    let context = Context::new().with("tz", Value::str(w.tz));
    let mut tx = w.orm.begin_with(w.reader, context).await.unwrap();
    // The report is current-only: the as-of date is today, passed explicitly, and a past date is
    // refused by name rather than answered with today's residuals.
    let as_of = json!({"date": {"mode": "single", "preset": "today", "to": iso(w.today)}});
    let mut opts = options_for(&mut tx, w.ar_report, w.company, as_of.clone()).await;
    assert_eq!(
        opts["date"]["to"],
        iso(w.today).as_str(),
        "the resolved as-of date"
    );
    opts["unfold_all"] = json!(true);
    let details = rows(&lines(&mut tx, &opts).await);
    let total = column(&opts, "total");
    let invoice_row = group_row(&details, "id", "account.move.line", rec_items.ids()[0]);
    let payment_row = group_row(&details, "id", "account.move.line", pay_items.ids()[0]);
    assert_eq!(amount(&invoice_row, total), dec("350000"), "aged invoice");
    assert_eq!(amount(&payment_row, total), Decimal::ZERO, "aged payment");

    // Keep the accepted Today preset and change only the cutoff.
    opts["date"]["to"] = json!(iso(day(w.today, -1)));
    let env = tx.env();
    let past = runtime::report_lines(&env, &mut tx, &opts)
        .await
        .unwrap_err();
    assert_eq!(past.kind(), ErrorKind::Validation, "{past:?}");
    assert!(
        past.message().contains("reads current stock or balances"),
        "{}",
        past.message()
    );
    for (report, account, expected) in [
        (w.ar_report, w.books.receivable, "350000"),
        (w.ap_report, w.books.payable, "800000"),
    ] {
        let opts = options_for(&mut tx, report, w.company, as_of.clone()).await;
        let shown = lines(&mut tx, &opts).await;
        let lines = rows(&shown);
        let total = column(&opts, "total");
        assert_eq!(
            grouped_sum(&lines, "partner_id", total),
            dec(expected),
            "the report total"
        );
        // The subledger residual is the open residual of each item, not its gross balance.
        let residual: Decimal = tx
            .query(
                "SELECT COALESCE(SUM(COALESCE(o.amount_residual, l.balance)),0) \
                 FROM account_move_line l \
                 JOIN account_move m ON m.id=l.move_id \
                 JOIN account_journal j ON j.id=l.journal_id \
                 LEFT JOIN account_open_item o ON o.line_id=l.id \
                 WHERE l.account_id=$1 AND m.state='posted' AND m.date <= $2 \
                   AND l.full_reconcile_id IS NULL AND j.journal_group_id IS NULL \
                   AND COALESCE(o.amount_residual, l.balance)<>0",
                &[&account, &w.today],
            )
            .await
            .unwrap()[0]
            .get(0);
        assert_eq!(
            residual.abs(),
            dec(expected),
            "the open residual of the subledger"
        );
        assert_eq!(
            gl(&mut tx, &w, account, w.today).await.abs(),
            dec(expected),
            "the control account"
        );
    }
    tx.commit().await.unwrap();
    drop(tx);
    db.cleanup().await.unwrap();
}

// ----------------------------------------------------------------------------------------------
// financial statements
// ----------------------------------------------------------------------------------------------

/// The trial balance of `w`'s company from `start`, summed per account class.
async fn trial_sums(
    tx: &mut Transaction,
    w: &W,
    start: Date,
) -> std::collections::BTreeMap<&'static str, Decimal> {
    let opts = options_for(
        tx,
        w.trial_report,
        w.company,
        json!({"date": range(start, w.today), "comparison": {"mode": "none"}}),
    )
    .await;
    let closing = column(&opts, "closing");
    let shown = lines(tx, &opts).await;
    let mut sums: std::collections::BTreeMap<&'static str, Decimal> =
        std::collections::BTreeMap::new();
    for row in &rows(&shown) {
        let Some(account) = account_of(row) else {
            continue;
        };
        let kind: String = tx
            .query(
                "SELECT account_type::text FROM account_account WHERE id=$1",
                &[&account],
            )
            .await
            .unwrap()[0]
            .get(0);
        let class = ["asset", "liability", "equity", "income", "expense"]
            .into_iter()
            .find(|prefix| kind.starts_with(*prefix))
            .unwrap_or_else(|| panic!("account type {kind}"));
        *sums.entry(class).or_default() += amount(row, closing);
    }
    sums
}

/// The balance sheet and the profit and loss equal the trial balance of the same company and date.
#[test]
fn statements_tie_to_the_trial_balance() {
    run(statements);
}

async fn statements() {
    let (db, w, peer) = setup_pair().await;
    let mut tx = su(&w).await;
    let (order, _) = receive(&mut tx, &w, "10", "100000").await;
    bill(&mut tx, &w, order, "8").await;
    let delivery = ship(&mut tx, &w, "4").await;
    bill_books::posted_invoice(
        &mut tx,
        &w.books,
        "out_invoice",
        w.books.customer,
        "600000",
        w.today,
    )
    .await;
    return_some(&mut tx, delivery, "1").await;
    assert_eq!(unbalanced_entries(&mut tx).await, 0);
    tx.commit().await.unwrap();
    drop(tx);

    // Company B books its own stock and sale in the same stack: none of company A's reports may
    // include them, and company B's reports carry exactly them.
    let mut tx = su(&peer).await;
    let (order, _) = receive(&mut tx, &peer, "4", "50000").await;
    bill(&mut tx, &peer, order, "4").await;
    bill_books::posted_invoice(
        &mut tx,
        &peer.books,
        "out_invoice",
        peer.books.customer,
        "999000",
        peer.today,
    )
    .await;
    assert_eq!(pool(&mut tx, &peer).await, (dec("4"), dec("200000")));
    assert_eq!(
        gl(&mut tx, &peer, peer.asset, peer.today).await,
        dec("200000")
    );
    assert_eq!(unbalanced_entries(&mut tx).await, 0);
    tx.commit().await.unwrap();
    drop(tx);
    let mut tx = su(&w).await;
    assert_eq!(pool(&mut tx, &w).await, (dec("7"), dec("700000")));
    assert_eq!(gl(&mut tx, &w, w.asset, w.today).await, dec("700000"));
    tx.commit().await.unwrap();
    drop(tx);

    let (year, _, _) = w.today.ymd();
    let start = bill_books::d(year, 1, 1);
    let mut tx = w.orm.begin(w.reader).await.unwrap();

    // The trial balance, per account.
    let sums = trial_sums(&mut tx, &w, start).await;
    let tb = |class: &str| sums.get(class).copied().unwrap_or_default();
    assert_eq!(tb("asset"), dec("1300000"), "trial balance assets");
    assert_eq!(
        -tb("liability"),
        dec("1000000"),
        "trial balance liabilities"
    );
    assert_eq!(
        -(tb("equity") + tb("income") + tb("expense")),
        dec("300000"),
        "trial balance equity and earnings"
    );
    assert_eq!(
        tb("asset") + tb("liability") + tb("equity") + tb("income") + tb("expense"),
        Decimal::ZERO,
        "the trial balance closes at zero"
    );

    // The balance sheet at the same date.
    let opts = options_for(
        &mut tx,
        w.position_report,
        w.company,
        json!({"date": single(w.today)}),
    )
    .await;
    let shown = lines(&mut tx, &opts).await;
    let position = rows(&shown);
    let assets = amount(&named(&position, "Assets"), 0);
    let liabilities = amount(&named(&position, "Liabilities"), 0);
    let equity = amount(&named(&position, "Equity"), 0);
    assert_eq!(assets, tb("asset"));
    assert_eq!(liabilities, -tb("liability"));
    assert_eq!(equity, -(tb("equity") + tb("income") + tb("expense")));
    assert_eq!(assets, liabilities + equity, "the balance sheet balances");
    assert_eq!(
        amount(&named(&position, "Unallocated Earnings"), 0),
        dec("300000")
    );

    // The profit and loss for the same period.
    let opts = options_for(
        &mut tx,
        w.profit_report,
        w.company,
        json!({"date": range(start, w.today), "comparison": {"mode": "none"}}),
    )
    .await;
    let shown = lines(&mut tx, &opts).await;
    let profit = rows(&shown);
    let income = amount(&named(&profit, "Income"), 0);
    let net = amount(&named(&profit, "Net Profit"), 0);
    assert_eq!(income, -tb("income"));
    assert_eq!(net, -(tb("income") + tb("expense")));
    assert_eq!(net, dec("300000"));
    tx.commit().await.unwrap();
    drop(tx);

    // Company B's trial balance, balance sheet and profit and loss hold only its own postings:
    // the receivable and the stock of 4 at 50,000, the payable of the bill, and its sale of 999,000.
    let mut tx = peer.orm.begin(peer.reader).await.unwrap();
    let peer_sums = trial_sums(&mut tx, &peer, start).await;
    let peer_tb = |class: &str| peer_sums.get(class).copied().unwrap_or_default();
    assert_eq!(
        peer_tb("asset"),
        dec("1199000"),
        "company B trial balance assets"
    );
    assert_eq!(
        -peer_tb("liability"),
        dec("200000"),
        "company B trial balance liabilities"
    );
    assert_eq!(
        -(peer_tb("income") + peer_tb("expense")),
        dec("999000"),
        "company B trial balance earnings"
    );
    assert_eq!(
        peer_sums.values().copied().sum::<Decimal>(),
        Decimal::ZERO,
        "company B's trial balance closes at zero"
    );
    let opts = options_for(
        &mut tx,
        peer.position_report,
        peer.company,
        json!({"date": single(peer.today)}),
    )
    .await;
    let shown = lines(&mut tx, &opts).await;
    let position = rows(&shown);
    assert_eq!(amount(&named(&position, "Assets"), 0), dec("1199000"));
    assert_eq!(amount(&named(&position, "Liabilities"), 0), dec("200000"));
    assert_eq!(
        amount(&named(&position, "Unallocated Earnings"), 0),
        dec("999000")
    );
    let opts = options_for(
        &mut tx,
        peer.profit_report,
        peer.company,
        json!({"date": range(start, peer.today), "comparison": {"mode": "none"}}),
    )
    .await;
    let shown = lines(&mut tx, &opts).await;
    assert_eq!(
        amount(&named(&rows(&shown), "Net Profit"), 0),
        dec("999000")
    );
    tx.commit().await.unwrap();
    drop(tx);
    db.cleanup().await.unwrap();
}

// ----------------------------------------------------------------------------------------------
// NRV allowance
// ----------------------------------------------------------------------------------------------

/// An NRV write-down is netted in the comparison: the allowance row and the inventory row both
/// show no difference, and the allowance cell carries the write-down.
#[test]
fn an_nrv_allowance_is_netted_against_the_inventory_account() {
    run(nrv_allowance);
}

async fn nrv_allowance() {
    let (db, w) = setup().await;
    let mut tx = su(&w).await;
    receive(&mut tx, &w, "10", "100000").await;
    tx.commit().await.unwrap();
    drop(tx);
    write_down(&w, "800000").await;

    let mut tx = su(&w).await;
    assert_eq!(
        gl(&mut tx, &w, w.nrv_allowance, w.today).await,
        dec("-200000")
    );
    assert_eq!(gl(&mut tx, &w, w.nrv_expense, w.today).await, dec("200000"));
    assert_eq!(unbalanced_entries(&mut tx).await, 0);
    tx.commit().await.unwrap();
    drop(tx);

    let mut tx = w.orm.begin(w.reader).await.unwrap();
    let opts = options_for(
        &mut tx,
        w.inventory_report,
        w.company,
        json!({"date": single(w.today)}),
    )
    .await;
    let shown = lines(&mut tx, &opts).await;
    let inventory = rows(&shown);
    let asset = group_row(&inventory, "asset_account_id", "account.account", w.asset);
    assert_eq!(amount(&asset, 2), dec("0"), "inventory difference");
    let allowance = group_row(
        &inventory,
        "asset_account_id",
        "account.account",
        w.nrv_allowance,
    );
    assert_eq!(
        amount(&allowance, 1),
        dec("-200000"),
        "the allowance in the ledger"
    );
    assert_eq!(amount(&allowance, 2), dec("0"), "the netted difference");
    assert_eq!(amount(&allowance, 3), dec("200000"), "the allowance cell");
    for row in &inventory {
        assert_eq!(amount(row, 2), dec("0"), "{row}");
    }
    tx.commit().await.unwrap();
    drop(tx);
    db.cleanup().await.unwrap();
}

// ----------------------------------------------------------------------------------------------
// access
// ----------------------------------------------------------------------------------------------

/// The reconciliation reports need accounting access in the selected company.
#[test]
fn reconciliation_requires_accounting_access_in_the_selected_company() {
    run(access);
}

async fn access() {
    let (db, w) = setup().await;

    // A warehouse user without an accounting group is refused.
    let mut tx = w.orm.begin(w.clerk).await.unwrap();
    let env = tx.env();
    let refused = runtime::report_options(
        &env,
        &mut tx,
        w.inventory_report,
        &json!({"report": w.inventory_report, "companies": [w.company]}),
    )
    .await
    .unwrap_err();
    assert_eq!(refused.kind(), ErrorKind::Access, "{refused:?}");
    assert!(refused.message().contains("accounting access"));
    tx.rollback().await.unwrap();

    // An accountant of another company cannot read this company's reconciliation.
    let other = other_company(&w).await;
    let mut tx = erp_testkit::begin_audited_fixture(&w.orm, SUPERUSER_ID)
        .await
        .unwrap();
    let outsider = user(
        &mut tx,
        "recon-outsider",
        other,
        &[("account", "group_account_readonly")],
    )
    .await;
    tx.commit().await.unwrap();
    let mut tx = w.orm.begin(outsider).await.unwrap();
    let env = tx.env();
    let refused = runtime::report_lines(
        &env,
        &mut tx,
        &json!({"report": w.inventory_report, "companies": [w.company]}),
    )
    .await
    .unwrap_err();
    assert_eq!(refused.kind(), ErrorKind::Validation, "{refused:?}");
    assert!(
        refused
            .message()
            .contains("is not one of the companies you may use"),
        "{:?}",
        refused.message()
    );
    tx.rollback().await.unwrap();

    // Provider options are refused: the comparison has a fixed shape.
    let mut tx = w.orm.begin(w.reader).await.unwrap();
    let refused = runtime::report_lines(
        &tx.env(),
        &mut tx,
        &json!({"report": w.inventory_report, "companies": [w.company],
                "provider": {"asset": w.asset}}),
    )
    .await
    .unwrap_err();
    assert_eq!(refused.kind(), ErrorKind::Validation, "{refused:?}");
    assert!(refused.message().contains("one closing date"));
    tx.rollback().await.unwrap();

    // Two companies are refused, even for the system user.
    let mut tx = w.orm.begin(SUPERUSER_ID).await.unwrap();
    let env = tx.env().with_context([(
        "allowed_company_ids",
        Value::list([Value::Int(w.company), Value::Int(other)]),
    )]);
    let refused = runtime::report_lines(
        &env,
        &mut tx,
        &json!({"report": w.inventory_report,
                "companies": [w.company, other]}),
    )
    .await
    .unwrap_err();
    assert_eq!(refused.kind(), ErrorKind::Validation, "{refused:?}");
    assert!(refused.message().contains("covers one company"));
    tx.rollback().await.unwrap();

    // The accounting reader may read it.
    let mut tx = w.orm.begin(w.reader).await.unwrap();
    let opts = options_for(
        &mut tx,
        w.inventory_report,
        w.company,
        json!({"date": single(w.today)}),
    )
    .await;
    let shown = lines(&mut tx, &opts).await;
    let inventory = rows(&shown);
    assert!(!inventory.is_empty());
    tx.commit().await.unwrap();
    drop(tx);
    db.cleanup().await.unwrap();
}

// ----------------------------------------------------------------------------------------------
// a stock card cut-off probe
// ----------------------------------------------------------------------------------------------

/// The Stock Card cuts its value rows at the caller's day (`env.tz()`, UTC without a user time
/// zone), while the cost ledger and Inventory to General Ledger use the company's day. With the
/// company and the caller in zones far enough apart, the same receipt falls on two calendar days
/// and the card's closing value disagrees with the report's source at the earlier day edge, in
/// either direction. The day a movement belongs to for period reporting is a policy question;
/// this test records the desired agreement: both cut the same day.
#[test]
#[ignore = "BUG P2-C11: stock card value cut-off uses the caller time zone (ocloudpro/ocloud-erpforall-addons#61)"]
fn stock_card_value_cutoff_uses_the_caller_time_zone() {
    run(stock_card_value_cutoff);
}

async fn stock_card_value_cutoff() {
    // The caller's day is ahead of the company's: the card shows the receipt a day early.
    let ahead = cutoff_direction("Etc/GMT+12", "Pacific/Kiritimati", true).await;
    // The caller's day is behind the company's: the card shows the receipt a day late.
    let behind = cutoff_direction("Pacific/Kiritimati", "Etc/GMT+12", false).await;
    let mismatches: Vec<String> = [ahead, behind]
        .into_iter()
        .filter(|case| case.card != case.source)
        .map(|case| {
            format!(
                "{}: card {} against report source {} at {}",
                case.direction, case.card, case.source, case.day
            )
        })
        .collect();
    assert!(
        mismatches.is_empty(),
        "the Stock Card and the reconciliation must cut the same day: {mismatches:?}"
    );
}

/// The Stock Card's value balance of `product` over the single day `date`, read by a caller in
/// `caller`'s time zone; `None` when the card has no product row for that day.
async fn card_value(
    tx: &mut Transaction,
    w: &W,
    caller: &Env,
    card_report: i64,
    date: Date,
) -> Option<Decimal> {
    let options = options_for(
        tx,
        card_report,
        w.company,
        json!({"date": range(date, date), "unfold_all": true}),
    )
    .await;
    let shown = runtime::report_lines(caller, tx, &options).await.unwrap();
    let suffix = format!("|group:product_id~product.product~{}", w.product);
    rows(&shown)
        .iter()
        .find(|row| row["id"].as_str().unwrap().ends_with(&suffix))
        .map(|row| amount(row, column(&options, "balance_value")))
}

/// The report's stock-ledger source of `account` at its date. A report with no group for the
/// account has nothing recognized at or before that date, which is the expected zero.
fn stock_source(inventory: &[Json], source: usize, account: i64) -> Decimal {
    let suffix = format!("|group:asset_account_id~account.account~{account}");
    inventory
        .iter()
        .find(|row| row["id"].as_str().unwrap().ends_with(&suffix))
        .map_or(Decimal::ZERO, |row| amount(row, source))
}

/// The earlier day edge of one direction: the card's closing value and the report's source at the
/// receipt's company day or the caller's day, whichever comes first.
struct Cutoff {
    direction: &'static str,
    day: Date,
    card: Decimal,
    source: Decimal,
}

/// One direction of the probe: the company posts in `company_tz`, the card is read by a caller in
/// `caller_tz`, and `ahead` says whether the caller's calendar day is the later one. Both zones
/// are fixed extremes, so the receipt's two calendar days always differ whatever the UTC hour.
async fn cutoff_direction(company_tz: &str, caller_tz: &str, ahead: bool) -> Cutoff {
    let (db, w) = setup().await;
    let mut tx = w.orm.begin(SUPERUSER_ID).await.unwrap();
    tx.env()
        .records("res.company")
        .unwrap()
        .browse([w.company])
        .unwrap()
        .write(&mut tx, RawVals::new().set_cell("tz", text(company_tz)))
        .await
        .unwrap();
    tx.commit().await.unwrap();
    drop(tx);

    let mut tx = su(&w).await;
    receive(&mut tx, &w, "10", "100000").await;
    // The receipt was completed at one instant. Its UTC day, its company day (the cost ledger's
    // recognition date) and its caller day are read back from that instant, not assumed.
    let row = &tx
        .query(
            "SELECT min(l.done_at)::date, \
                    ((min(l.done_at) AT TIME ZONE 'UTC') AT TIME ZONE $3)::date, \
                    ((min(l.done_at) AT TIME ZONE 'UTC') AT TIME ZONE $4)::date, \
                    min(d.recognition_date) \
             FROM stock_cost_distribution d \
             JOIN stock_move_line l ON l.id = d.move_line_id \
             WHERE d.company_id = $1 AND d.product_id = $2",
            &[&w.company, &w.product, &caller_tz, &company_tz],
        )
        .await
        .unwrap()[0];
    let utc_day: Date = row.get(0);
    let caller_day: Date = row.get(1);
    let company_day: Date = row.get(2);
    let recognition: Date = row.get(3);
    assert_eq!(
        recognition, company_day,
        "the cost ledger recognizes the receipt on the company day of its UTC instant"
    );
    assert!(
        (recognition.days() - utc_day.days()).abs() <= 1,
        "the receipt's company day is its UTC day or the adjacent one"
    );
    assert_eq!(
        caller_day > recognition,
        ahead,
        "probe assumption: the caller day is {} the company day",
        if ahead { "after" } else { "before" }
    );

    // The report reads the stored company day. Before it the asset group may be omitted entirely,
    // which is the expected zero.
    let pre_day = day(recognition, -1);
    let pre_options = options_for(
        &mut tx,
        w.inventory_report,
        w.company,
        json!({"date": single(pre_day)}),
    )
    .await;
    let pre_lines = rows(&lines(&mut tx, &pre_options).await);
    assert_eq!(
        stock_source(&pre_lines, column(&pre_options, "source"), w.asset),
        Decimal::ZERO,
        "nothing is recognized before the receipt's company day"
    );

    // At the earlier of the two days the report and the card must already agree.
    let edge = recognition.min(caller_day);
    let options = options_for(
        &mut tx,
        w.inventory_report,
        w.company,
        json!({"date": single(edge)}),
    )
    .await;
    let inventory = rows(&lines(&mut tx, &options).await);
    let source = if edge >= recognition {
        let asset = group_row(&inventory, "asset_account_id", "account.account", w.asset);
        assert_eq!(
            amount(&asset, column(&options, "ledger")),
            dec("1000000"),
            "the general ledger has the receipt at {edge}"
        );
        assert_eq!(
            amount(&asset, column(&options, "difference")),
            Decimal::ZERO,
            "the books agree at {edge}"
        );
        amount(&asset, column(&options, "source"))
    } else {
        stock_source(&inventory, column(&options, "source"), w.asset)
    };
    assert_eq!(
        source,
        if edge >= recognition {
            dec("1000000")
        } else {
            Decimal::ZERO
        },
        "the report cuts at the receipt's company day"
    );
    let caller = tx.env().with_context([("tz", Value::str(caller_tz))]);
    let card_report = bill_books::xml_id(&mut tx, "stock_card", "report_stock_card").await;
    let card = card_value(&mut tx, &w, &caller, card_report, edge)
        .await
        .unwrap_or(Decimal::ZERO);

    // The later cutoff is the positive control: both reports must show the received 1,000,000, so
    // a missing card row cannot pass for the day-edge defect.
    let control = recognition.max(caller_day);
    let options = options_for(
        &mut tx,
        w.inventory_report,
        w.company,
        json!({"date": single(control)}),
    )
    .await;
    let inventory = rows(&lines(&mut tx, &options).await);
    let asset = group_row(&inventory, "asset_account_id", "account.account", w.asset);
    assert_eq!(
        amount(&asset, column(&options, "source")),
        dec("1000000"),
        "the report has the receipt at {control}"
    );
    assert_eq!(
        amount(&asset, column(&options, "ledger")),
        dec("1000000"),
        "the general ledger has the receipt at {control}"
    );
    assert_eq!(
        amount(&asset, column(&options, "difference")),
        Decimal::ZERO,
        "the books agree at {control}"
    );
    let controlled = card_value(&mut tx, &w, &caller, card_report, control)
        .await
        .expect("the card shows the received value on the later day");
    assert_eq!(
        controlled,
        dec("1000000"),
        "the positive control: the card values the receipt"
    );

    tx.commit().await.unwrap();
    drop(tx);
    db.cleanup().await.unwrap();
    Cutoff {
        direction: if ahead {
            "caller ahead"
        } else {
            "caller behind"
        },
        day: edge,
        card,
        source,
    }
}
