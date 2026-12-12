// SPDX-License-Identifier: MIT OR Apache-2.0
//! Inventory costing through the installed stack: the event by method matrix of the `valuation`
//! addon against PostgreSQL, from real purchase orders, receipts, deliveries, returns, counts,
//! scraps, transfers and landed cost documents down to the posted journal entries.
//!
//! Location: `erp-cli/tests` holds the full-stack PostgreSQL suites that install the native
//! addon set (`stock_account_install`, `purchase_orders`); `erp-suite-stock` links neither
//! `purchase_stock` nor `valuation`, so the first PostgreSQL-backed `valuation` tests live here.
//!
//! The cell ids (M01..M23) are those of the costing event by method matrix; each test names the
//! cells it covers. Every test builds its own synthetic data inside its own database.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "integration assertions"
)]

use std::path::{Path, PathBuf};

use erp_addon_account::fiscal::calendar::FiscalYearEnd;
use erp_addon_account::fiscal::ensure_periods_with;
use erp_addon_account::fiscal::settings::FiscalCalendar;
use erp_modules::system::{InitOptions, ModuleSystem};
use erp_modules::{AddonIndex, ModuleName};
use erp_orm::{Command, Context, Orm, SUPERUSER_ID, UserId};
use erp_sdk::BeginOptions;
use erp_sdk::prelude::*;
use erp_sdk::{Decimal, ErrorKind};
use erp_testkit::{TemplateDb, TestDb};

#[path = "support/accounting.rs"]
mod bill_books;

#[path = "valuation_costing/golden.rs"]
mod golden;
#[path = "valuation_costing/events.rs"]
mod events;
#[path = "valuation_costing/controls.rs"]
mod controls;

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
pub(crate) fn run<F: std::future::Future<Output = ()>>(build: impl FnOnce() -> F + Send + 'static) {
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

/// A database with `valuation`, the purchase stock bridge and landed costs installed, cloned from
/// a template, and an ORM that enforces the installed access policy.
async fn installed() -> (TestDb, Orm) {
    let db = TemplateDb::builder("erp-cli:valuation_costing:v1")
        .pool_size(8)
        .clone_or_init(move |pool| async move {
            let system = system_for_pool(pool);
            let init =
                Box::pin(system.initialize(InitOptions::new().with_skip_auto_install(true)))
                    .await
                    .map_err(|e| e.to_string())?;
            if !init.post_commit.is_clean() {
                return Err(format!("initialize: {:?}", init.post_commit));
            }
            let env = init.orm.env(SUPERUSER_ID, Context::new());
            let modules = ["valuation", "purchase_stock", "stock_landed_costs"]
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

/// A transaction of the operator, a user in the stock, purchase and accounting manager groups:
/// the valuation hooks need a principal resolved from the database, which the system user is not.
pub(crate) async fn su(w: &W) -> Transaction {
    w.orm.begin(w.ops).await.unwrap()
}

pub(crate) fn dec(value: &str) -> Decimal {
    Decimal::from_str_exact(value).unwrap()
}

pub(crate) fn text(value: &str) -> Cell {
    Cell::Str(value.into())
}

pub(crate) fn day(date: Date, offset: i32) -> Date {
    Date::from_days(date.days() + offset)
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

#[derive(Clone, Copy)]
pub(crate) struct Opts {
    /// Publish a primary book (false: the company has none, the no-op case).
    pub book: bool,
    /// Value stock per warehouse instead of per company.
    pub site: bool,
    /// Configure the cost variance account on the book.
    pub variance: bool,
    /// Approve a standard unit cost for the standard item (needs the variance account).
    pub standard: bool,
}

impl Opts {
    pub(crate) const STANDARD: Opts = Opts {
        book: true,
        site: false,
        variance: true,
        standard: true,
    };
}

pub(crate) struct Prods {
    pub avg: i64,
    pub fifo: i64,
    pub std: i64,
    pub per: i64,
    pub spec: i64,
    pub service: i64,
}

pub(crate) struct W {
    pub db: TestDb,
    pub orm: Orm,
    pub company: i64,
    pub today: Date,
    pub unit: i64,
    pub vendor: i64,
    pub customer: i64,
    pub asset: i64,
    pub grni: i64,
    pub cogs: i64,
    pub adj: i64,
    pub var: i64,
    pub expense: i64,
    pub journal: i64,
    pub p: Prods,
    /// Accounting managers (preparer and approver).
    pub a: UserId,
    pub b: UserId,
    /// An accounting user who may prepare but not approve.
    pub preparer: UserId,
    /// A read-only accountant.
    pub reader: UserId,
    /// A warehouse clerk without any accounting group.
    pub clerk: UserId,
    pub ops: UserId,
    /// A settings administrator (also a product administrator).
    pub admin: UserId,
    pub book: Option<i64>,
}

pub(crate) const STD_PRICE: &str = "100000";

pub(crate) async fn setup(o: Opts) -> W {
    let (db, orm) = installed().await;
    let mut tx = erp_testkit::begin_audited_fixture(&orm, SUPERUSER_ID)
        .await
        .unwrap();
    let company = bill_books::main_company(&mut tx).await;
    let books = bill_books::books(&mut tx, company).await;
    let asset = bill_books::account(&mut tx, company, "140000", "asset_current").await;
    let grni = bill_books::account(&mut tx, company, "210500", "liability_current").await;
    let cogs = bill_books::account(&mut tx, company, "500000", "expense").await;
    let adj = bill_books::account(&mut tx, company, "510000", "expense").await;
    let var = bill_books::account(&mut tx, company, "520000", "expense").await;
    let journal = bill_books::journal(&mut tx, company, "STJ", "general", None).await;
    let unit = bill_books::xml_id(&mut tx, "uom", "product_uom_unit").await;
    let env = tx.env().with_company(company).unwrap();
    let mut ids = Vec::new();
    for name in ["Avg item", "Fifo item", "Std item", "Per item", "Spec item"] {
        let id = env
            .records("product.product")
            .unwrap()
            .create(
                &mut tx,
                vec![
                    RawVals::new()
                        .set_cell("name", text(name))
                        .set_cell("uom_id", Cell::Id(unit))
                        .set_cell("standard_price", Cell::Decimal(Decimal::ZERO)),
                ],
            )
            .await
            .unwrap();
        id.write(
            &mut tx,
            RawVals::new().set_cell("is_storable", Cell::Bool(true)),
        )
        .await
        .unwrap();
        ids.push(id.ids()[0]);
    }
    let service = env
        .records("product.product")
        .unwrap()
        .create(
            &mut tx,
            vec![
                RawVals::new()
                    .set_cell("name", text("Freight"))
                    .set_cell("type", text("service"))
                    .set_cell("uom_id", Cell::Id(unit)),
            ],
        )
        .await
        .unwrap()
        .ids()[0];
    let admin = user(&mut tx, "val-admin", company, &[("base", "group_system")]).await;
    let manager = [
        ("account", "group_account_manager"),
        ("stock", "group_stock_manager"),
        ("purchase", "group_purchase_manager"),
        ("stock", "group_stock_multi_locations"),
    ];
    let a = user(&mut tx, "val-manager-a", company, &manager).await;
    let b = user(&mut tx, "val-manager-b", company, &manager).await;
    let ops = user(&mut tx, "val-operator", company, &manager).await;
    let preparer = user(
        &mut tx,
        "val-preparer",
        company,
        &[("account", "group_account_user")],
    )
    .await;
    let reader = user(
        &mut tx,
        "val-reader",
        company,
        &[("account", "group_account_readonly")],
    )
    .await;
    let clerk = user(
        &mut tx,
        "val-clerk",
        company,
        &[("stock", "group_stock_user")],
    )
    .await;
    tx.commit().await.unwrap();
    drop(tx);

    let today = Date::today();
    let year = today.ymd().0;
    ensure_periods_with(
        &orm,
        BeginOptions::new(SUPERUSER_ID),
        &FiscalCalendar::new(FiscalYearEnd::new(31, 12).unwrap(), 12).unwrap(),
        company,
        bill_books::d(year, 1, 1),
        bill_books::d(year, 12, 31),
    )
    .await
    .unwrap();

    let mut w = W {
        db,
        orm,
        company,
        today,
        unit,
        vendor: books.vendor,
        customer: books.customer,
        asset,
        grni,
        cogs,
        adj,
        var,
        expense: books.expense,
        journal,
        p: Prods {
            avg: ids[0],
            fifo: ids[1],
            std: ids[2],
            per: ids[3],
            spec: ids[4],
            service,
        },
        a,
        b,
        preparer,
        reader,
        clerk,
        ops,
        admin,
        book: None,
    };
    {
        // multiple locations, so that a second warehouse and internal transfers are available
        let mut tx = w.orm.begin(w.admin).await.unwrap();
        let env = tx.env().with_company(company).unwrap();
        erp_addon_base::ir_config_setting::toggle_group(
            &env,
            &mut tx,
            "stock.group_stock_multi_locations",
            true,
        )
        .await
        .unwrap();
        tx.commit().await.unwrap();
    }
    if o.book {
        publish_book(&mut w, o).await;
        if o.variance && o.standard {
            approve_standard(&w, w.p.std, STD_PRICE).await;
        }
    }
    w
}

async fn publish_book(w: &mut W, o: Opts) {
    let mut tx = erp_testkit::begin_audited_fixture(&w.orm, SUPERUSER_ID)
        .await
        .unwrap();
    let env = tx.env().with_company(w.company).unwrap();
    let from = bill_books::d(2020, 1, 1);
    let mut vals = RawVals::new()
        .set_cell("name", text("Primary inventory book"))
        .set_cell("company_id", Cell::Id(w.company))
        .set_cell("effective_from", Cell::Date(from))
        .set_cell("journal_id", Cell::Id(w.journal))
        .set_cell("asset_id", Cell::Id(w.asset))
        .set_cell("grni_id", Cell::Id(w.grni))
        .set_cell("cogs_id", Cell::Id(w.cogs))
        .set_cell("adjustment_id", Cell::Id(w.adj))
        .set_cell("method", text("average"))
        .set_cell("cost_scope", text(if o.site { "site" } else { "company" }));
    if o.variance {
        vals = vals.set_cell("variance_id", Cell::Id(w.var));
    }
    let book = env
        .records("stock.posting.book")
        .unwrap()
        .create(&mut tx, vec![vals])
        .await
        .unwrap();
    book.call::<(), ()>(&mut tx, "action_publish", ())
        .await
        .unwrap();
    let rules = [
        (w.p.fifo, "fifo", true),
        (w.p.std, "standard", o.variance),
        (w.p.per, "periodic_average", true),
        (w.p.spec, "specific", true),
    ];
    for (product, method, wanted) in rules {
        if !wanted {
            continue;
        }
        let rule = env
            .records("stock.posting.rule")
            .unwrap()
            .create(
                &mut tx,
                vec![
                    RawVals::new()
                        .set_cell("name", text(&format!("{method} rule")))
                        .set_cell("company_id", Cell::Id(w.company))
                        .set_cell("book_id", Cell::Id(book.ids()[0]))
                        .set_cell("variant_id", Cell::Id(product))
                        .set_cell("method", text(method))
                        .set_cell("effective_from", Cell::Date(from))
                        .set_cell("reason", text("Costing method of the test item")),
                ],
            )
            .await
            .unwrap();
        rule.call::<(), ()>(&mut tx, "action_publish", ())
            .await
            .unwrap();
    }
    w.book = Some(book.ids()[0]);
    tx.commit().await.unwrap();
}

/// An approved standard unit cost: prepared by manager A, approved by manager B.
pub(crate) async fn approve_standard(w: &W, product: i64, amount: &str) {
    let adjustment = prepare_adjustment(
        w,
        w.a,
        product,
        "standard_revaluation",
        amount,
        w.today,
        None,
    )
    .await;
    approve_adjustment(w, w.b, adjustment).await.unwrap();
}

/// A submitted cost adjustment of `kind` prepared by `who`.
pub(crate) async fn prepare_adjustment(
    w: &W,
    who: UserId,
    product: i64,
    kind: &str,
    amount: &str,
    date: Date,
    site: Option<i64>,
) -> i64 {
    let mut tx = w.orm.begin(who).await.unwrap();
    let env = tx.env().with_company(w.company).unwrap();
    let mut vals = RawVals::new()
        .set_cell("name", text(&format!("{kind} for #{product}")))
        .set_cell("company_id", Cell::Id(w.company))
        .set_cell("product_id", Cell::Id(product))
        .set_cell("date", Cell::Date(date))
        .set_cell("kind", text(kind))
        .set_cell("amount", Cell::Decimal(dec(amount)))
        .set_cell("reason", text("Synthetic evidence for the test"));
    if let Some(site) = site {
        vals = vals.set_cell("site_id", Cell::Id(site));
    }
    let adjustment = env
        .records("stock.cost.adjustment")
        .unwrap()
        .create(&mut tx, vec![vals])
        .await
        .unwrap();
    adjustment
        .call::<(), ()>(&mut tx, "action_submit", ())
        .await
        .unwrap();
    tx.commit().await.unwrap();
    adjustment.ids()[0]
}

pub(crate) async fn approve_adjustment(w: &W, who: UserId, id: i64) -> erp_sdk::Result<()> {
    let mut tx = w.orm.begin(who).await.unwrap();
    let env = tx.env().with_company(w.company).unwrap();
    let record = env.records("stock.cost.adjustment").unwrap().browse([id]).unwrap();
    match record.call::<(), ()>(&mut tx, "action_approve", ()).await {
        Ok(()) => {
            tx.commit().await.unwrap();
            Ok(())
        }
        Err(error) => {
            tx.rollback().await.unwrap();
            Err(error)
        }
    }
}

// ----------------------------------------------------------------------------------------------
// business steps
// ----------------------------------------------------------------------------------------------

pub(crate) fn picking(tx: &Transaction, id: i64) -> Records {
    tx.env()
        .records("stock.picking")
        .unwrap()
        .browse([id])
        .unwrap()
}

pub(crate) async fn validate(tx: &mut Transaction, picking_id: i64) -> erp_sdk::Result<()> {
    let record = picking(tx, picking_id);
    tx.savepoint(async move |tx| record.call::<(), ()>(tx, "button_validate", ()).await)
        .await
}

/// A confirmed purchase order of `qty` units of `product` at `price` each, with its receipt
/// transfer not yet validated: `(order, receipt picking)`.
pub(crate) async fn purchase(
    tx: &mut Transaction,
    w: &W,
    product: i64,
    qty: &str,
    price: &str,
) -> (i64, i64) {
    let env = tx
        .env()
        .with_company(w.company)
        .unwrap()
        .with_context([(
            "allowed_company_ids",
            Value::list([Value::Int(w.company)]),
        )]);
    let order = env
        .records("purchase.order")
        .unwrap()
        .create(
            tx,
            vec![
                RawVals::new()
                    .set_cell("partner_id", Cell::Id(w.vendor))
                    .set_commands(
                        "order_line",
                        [Command::Create(
                            RawVals::new()
                                .set_cell("product_id", Cell::Id(product))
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

/// Receive `qty` units at `price` each through a purchase order; returns `(order, receipt)`.
pub(crate) async fn receive(
    tx: &mut Transaction,
    w: &W,
    product: i64,
    qty: &str,
    price: &str,
) -> (i64, i64) {
    let (order, receipt) = purchase(tx, w, product, qty, price).await;
    validate(tx, receipt).await.unwrap();
    (order, receipt)
}

/// Post a vendor bill of `qty` units of the order's line; returns the bill id.
pub(crate) async fn bill(tx: &mut Transaction, w: &W, order: i64, qty: &str) -> i64 {
    let env = tx
        .env()
        .with_company(w.company)
        .unwrap()
        .with_context([(
            "allowed_company_ids",
            Value::list([Value::Int(w.company)]),
        )]);
    let po = env.records("purchase.order").unwrap().browse([order]).unwrap();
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
    let moves = env.records("account.move").unwrap().browse([bill_id]).unwrap();
    moves
        .write(
            tx,
            RawVals::new()
                .set_cell("invoice_date", Cell::Date(w.today))
                .set_cell("date", Cell::Date(w.today)),
        )
        .await
        .unwrap();
    moves.call::<(), ()>(tx, "action_post", ()).await.unwrap();
    bill_id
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

/// A transfer of `code` (`outgoing`, `incoming`, `internal`) with one move of `qty` units of
/// `product`, confirmed and reserved; locations default from the operation type unless given.
pub(crate) async fn transfer(
    tx: &mut Transaction,
    w: &W,
    code: &str,
    product: i64,
    qty: &str,
    locations: Option<(i64, i64)>,
) -> i64 {
    let (kind, src, dest) = operation_type(tx, w.company, code).await;
    let (src, dest) = locations.unwrap_or((src, dest));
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
                    .set_cell("product_id", Cell::Id(product))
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
    record.call::<(), ()>(tx, "action_assign", ()).await.unwrap();
    picking_id
}

/// Ship `qty` units to the customer location and validate the delivery.
pub(crate) async fn ship(tx: &mut Transaction, w: &W, product: i64, qty: &str) -> i64 {
    let id = transfer(tx, w, "outgoing", product, qty, None).await;
    validate(tx, id).await.unwrap();
    id
}

/// A return of the whole done transfer `original`, validated; returns the return transfer.
pub(crate) async fn return_all(tx: &mut Transaction, original: i64) -> i64 {
    let id = return_draft(tx, original).await;
    picking(tx, id)
        .call::<(), ()>(tx, "action_return_all", ())
        .await
        .unwrap();
    validate(tx, id).await.unwrap();
    id
}

/// A return of `qty` units of the done transfer `original`, validated.
pub(crate) async fn return_some(tx: &mut Transaction, original: i64, qty: &str) -> i64 {
    let id = return_draft(tx, original).await;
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

/// The signed lines `(account, balance)` of the entry behind the latest distribution of `event`
/// for `product`, ordered by account.
pub(crate) async fn entry_of(
    tx: &mut Transaction,
    product: i64,
    event: &str,
) -> Vec<(i64, Decimal)> {
    tx.query(
        "SELECT l.account_id, SUM(l.balance) FROM account_move_line l WHERE l.move_id=( \
           SELECT account_move_id FROM stock_cost_distribution \
            WHERE product_id=$1 AND event=$2 AND account_move_id IS NOT NULL ORDER BY id DESC LIMIT 1) \
         GROUP BY l.account_id ORDER BY l.account_id",
        &[&product, &event],
    )
    .await
    .unwrap()
    .iter()
    .map(|row| (row.get(0), row.get(1)))
    .collect()
}

/// A draft return transfer of `original` (no quantity yet).
pub(crate) async fn return_draft(tx: &mut Transaction, original: i64) -> i64 {
    let action = picking(tx, original)
        .call::<(), Value>(tx, "action_return", ())
        .await
        .unwrap();
    let Value::Map(action) = action else {
        panic!("expected a transfer window action")
    };
    match action.get("res_id") {
        Some(Value::Int(id)) => *id,
        _ => panic!("the return action must carry a record id"),
    }
}

/// The internal stock location of the first warehouse.
pub(crate) async fn stock_location(tx: &mut Transaction, w: &W) -> i64 {
    tx.query(
        "SELECT lot_stock_id FROM stock_warehouse WHERE company_id=$1 ORDER BY id LIMIT 1",
        &[&w.company],
    )
    .await
    .unwrap()[0]
        .get(0)
}

// ----------------------------------------------------------------------------------------------
// reading the books
// ----------------------------------------------------------------------------------------------

/// Signed (debit minus credit) balance of `account` over posted entries.
pub(crate) async fn gl(tx: &mut Transaction, account: i64) -> Decimal {
    tx.query(
        "SELECT COALESCE(SUM(l.balance),0) FROM account_move_line l \
         JOIN account_move m ON m.id=l.move_id WHERE l.account_id=$1 AND m.state='posted'",
        &[&account],
    )
    .await
    .unwrap()[0]
        .get(0)
}

/// `(quantity, value)` of the cost pools of `product`, summed over every pool.
pub(crate) async fn pool(tx: &mut Transaction, product: i64) -> (Decimal, Decimal) {
    let row = &tx
        .query(
            "SELECT COALESCE(SUM(quantity),0), COALESCE(SUM(value),0) FROM stock_cost_pool WHERE product_id=$1",
            &[&product],
        )
        .await
        .unwrap()[0];
    (row.get(0), row.get(1))
}

/// Number of posted entries whose lines do not sum to zero.
pub(crate) async fn unbalanced_entries(tx: &mut Transaction) -> i64 {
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

/// Number of cost distributions of `event` for `product`.
pub(crate) async fn distributions(tx: &mut Transaction, product: i64, event: &str) -> i64 {
    tx.query(
        "SELECT count(*) FROM stock_cost_distribution WHERE product_id=$1 AND event=$2",
        &[&product, &event],
    )
    .await
    .unwrap()[0]
        .get(0)
}

/// Number of posted entries in the inventory journal.
pub(crate) async fn inventory_entries(tx: &mut Transaction, w: &W) -> i64 {
    tx.query(
        "SELECT count(*) FROM account_move WHERE journal_id=$1 AND state='posted'",
        &[&w.journal],
    )
    .await
    .unwrap()[0]
        .get(0)
}

pub(crate) async fn on_hand(tx: &mut Transaction, product: i64, location: i64) -> Decimal {
    tx.query(
        "SELECT COALESCE(SUM(quantity),0) FROM stock_quant WHERE product_id=$1 AND location_id=$2",
        &[&product, &location],
    )
    .await
    .unwrap()[0]
        .get(0)
}

#[track_caller]
pub(crate) fn refused(
    result: erp_sdk::Result<impl std::fmt::Debug>,
    needle: &str,
) -> erp_sdk::Error {
    let error = result.unwrap_err();
    assert!(
        error.message().contains(needle),
        "expected {needle:?} in {:?}",
        error.message()
    );
    error
}

#[track_caller]
pub(crate) fn refused_with(
    result: erp_sdk::Result<impl std::fmt::Debug>,
    kind: ErrorKind,
) -> erp_sdk::Error {
    let error = result.unwrap_err();
    assert_eq!(error.kind(), kind, "{error:?}");
    error
}
