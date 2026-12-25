// SPDX-License-Identifier: MIT OR Apache-2.0
//! The procure-to-pay chain through the real ORM: a request that reserves a budget, the order it
//! becomes, receipts and backorders, vendor bills that clear goods received not invoiced, price
//! differences reviewed by two managers, credit notes and payments, and the controls around them
//! (roles, company isolation, retries and two concurrent registrations).
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    dead_code,
    reason = "integration assertions and shared fixtures"
)]

use std::future::Future;
use std::path::Path;

use erp_fields::{Cell, Date, Decimal, ErrorKind, RecId};
use erp_modules::{AddonIndex, InitOptions, ModuleName, ModuleSystem};
use erp_orm::{Command, Context, Env, Orm, RawVals, Records, SUPERUSER_ID, Transaction};
use erp_sdk::{UserId, Value};
use erp_testkit::tokio_postgres::types::{FromSql, ToSql};
use erp_testkit::{TemplateDb, TestDb};

#[path = "purchase_to_pay/advances.rs"]
mod advances;
#[path = "purchase_to_pay/advances_on_payment.rs"]
mod advances_on_payment;
#[path = "purchase_to_pay/controls.rs"]
mod controls;
#[path = "purchase_to_pay/golden.rs"]
mod golden;

const BUDGET_ROOM: &str = "2000";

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
            &erp_addon_purchase::ADDON,
            &erp_addon_purchase_mail::ADDON,
            &erp_addon_purchase_stock::ADDON,
            &erp_addon_purchase_three_way_match::ADDON,
        ])
        .require_sql_objects([
            &erp_addon_account::reconcile::history_guard::MANIFEST,
            &erp_addon_stock::schema_guards::MANIFEST,
            &erp_addon_stock_account::history_guards::MANIFEST,
            &erp_addon_valuation::MANIFEST,
        ])
        .require_sql_uninstall_guards([
            &erp_addon_account::reconcile::history_guard::UNINSTALL,
            &erp_addon_valuation::lifecycle::MANIFEST,
        ])
        .build()
        .unwrap()
}

/// Run `body` on a thread with a large stack: a full install chain exceeds the default one.
fn run(body: impl Future<Output = ()> + Send + 'static) {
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

/// A database with purchase, its stock bridge and the inventory valuation book installed; the ORM enforces the database's compiled access policy, so a
/// transaction can act as any user it created.
async fn installed() -> (TestDb, Orm) {
    let db = TemplateDb::clone_or_init("erp-suite-sale:purchase-to-pay:v2", |pool| async move {
        let system = system_for_pool(pool);
        let initialized = Box::pin(system.initialize(InitOptions::new()))
            .await
            .map_err(|e| e.to_string())?;
        if !initialized.post_commit.is_clean() {
            return Err(format!("initialize: {:?}", initialized.post_commit));
        }
        let modules = ["purchase_stock", "valuation", "purchase_three_way_match"]
            .map(|name| ModuleName::new(name).unwrap());
        let installed =
            Box::pin(system.button_immediate_install(&system.system_env(Context::new()), &modules))
                .await
                .map_err(|e| e.to_string())?;
        if !installed.post_commit.is_clean() {
            return Err(format!("install: {:?}", installed.post_commit));
        }
        Ok::<(), String>(())
    })
    .await
    .unwrap();
    let loaded = Box::pin(system_for_pool(db.pool().clone()).load())
        .await
        .unwrap();
    let orm = policy_orm(&db, &loaded.orm).await;
    (db, orm)
}

/// Begin the test's audit-recorded transaction: creating roles and the documents they touch is
/// recorded, as a served node records it.
async fn begin(orm: &Orm) -> Transaction {
    erp_testkit::begin_audited_fixture(orm, SUPERUSER_ID)
        .await
        .unwrap()
}

/// The installed ORM with the database's compiled access policy, as a served node builds it: the
/// compiled forms resolve the groups their nodes name.
async fn policy_orm(db: &TestDb, installed: &Orm) -> Orm {
    let registry = std::sync::Arc::clone(installed.registry());
    let policy_pool = erp_orm::pool::create_pool(db.config(), 1).unwrap();
    let source = erp_security::source::PolicySource::build(registry.clone(), policy_pool)
        .await
        .unwrap();
    let baseline = erp_orm::Signal::read(&db.client().await.unwrap())
        .await
        .unwrap();
    let signal = erp_orm::Signal::new(baseline).with_refresh(source.clone());
    Orm::builder(registry.clone(), db.pool().clone())
        .generation_attachment(erp_orm::GenerationAttachment::new(
            registry.clone(),
            installed
                .env(SUPERUSER_ID, Context::new())
                .generation_attachment::<erp_views::PublishedViewTypes>()
                .unwrap(),
        ))
        .require_core_tables(erp_security::auth::core_tables())
        .require_core_tables(erp_addon_base::partner_hierarchy::core_tables())
        .resolver(erp_security::resolver::Resolver::for_registry(&registry).unwrap())
        .policy(std::sync::Arc::new(source) as std::sync::Arc<dyn erp_orm::PolicyProvider>)
        .signal(signal)
        .impls(erp_modules::base_models::IMPLS.iter().copied())
        .constraints(erp_modules::base_models::CONSTRAINTS.iter().copied())
        .unlink_hook(erp_data::model_data::UNLINK_HOOK)
        .build()
        .unwrap()
}

async fn xmlid(tx: &mut Transaction, module: &str, name: &str) -> i64 {
    scalar(
        tx,
        "SELECT res_id::int8 FROM ir_model_data WHERE module=$1 AND name=$2",
        &[&module, &name],
    )
    .await
}

/// The first column of the first row, which a fixture query must have produced.
async fn scalar<T>(tx: &mut Transaction, sql: &str, params: &[&(dyn ToSql + Sync)]) -> T
where
    T: for<'a> FromSql<'a>,
{
    tx.query(sql, params).await.unwrap()[0].get(0)
}

fn text(value: &str) -> Cell {
    Cell::Str(value.into())
}

fn dec(value: &str) -> Decimal {
    value.parse().unwrap()
}

fn rec(env: &Env, model: &str, id: i64) -> Records {
    env.records(model)
        .unwrap()
        .browse([id])
        .unwrap_or_else(|error| panic!("browsing {model} {id}: {error}"))
}

async fn create(tx: &mut Transaction, env: &Env, model: &str, fields: RawVals) -> Records {
    env.records(model)
        .unwrap()
        .create(tx, vec![fields])
        .await
        .unwrap_or_else(|error| panic!("creating {model}: {error}"))
}

/// The decimal cell of a record, read through the caller's environment.
async fn decimal_of(tx: &mut Transaction, records: &Records, field: &str) -> Decimal {
    match records.cell(tx, field).await.unwrap() {
        Cell::Decimal(value) => value,
        _ => panic!("{field} is not a decimal"),
    }
}

async fn text_of(tx: &mut Transaction, records: &Records, field: &str) -> String {
    match records.cell(tx, field).await.unwrap() {
        Cell::Str(value) => value.to_string(),
        _ => panic!("{field} is not text"),
    }
}

/// Browse the record named by the button's form action as the caller.
async fn opened_record(tx: &mut Transaction, records: &Records, method: &'static str) -> Records {
    let value: Value = records
        .call(tx, method, ())
        .await
        .unwrap_or_else(|error| panic!("{method}: {error}"));
    let (model, id): (&str, i64) = match &value {
        Value::Json(action) => (
            action["res_model"].as_str().unwrap(),
            action["res_id"].as_i64().unwrap(),
        ),
        Value::Map(action) => match (action.get("res_model"), action.get("res_id")) {
            (Some(Value::Str(model)), Some(Value::Int(id))) => (model, *id),
            _ => panic!("{method}: expected a form action with res_model and res_id"),
        },
        _ => panic!("{method}: unexpected action value"),
    };
    rec(records.env(), model, id)
}

/// Follow the RFQ wizard with the request's default vendor and full remaining quantity.
async fn document(
    tx: &mut Transaction,
    records: &Records,
    method: &'static str,
    model: &str,
) -> Records {
    let mut opened = opened_record(tx, records, method).await;
    if method == "action_create_rfq" && opened.spec().name == "purchase.request.rfq" {
        opened = opened_record(tx, &opened, "action_confirm").await;
    }
    assert_eq!(opened.spec().name, model, "{method}");
    opened
}

struct Books {
    pub payable: i64,
    pub expense: i64,
    pub inventory: i64,
    pub grni: i64,
    pub cogs: i64,
    pub adjustment: i64,
    pub variance: i64,
    pub outstanding: i64,
    pub bank: i64,
    pub book: i64,
}

struct World {
    pub company: i64,
    pub books: Books,
    pub vendor: i64,
    /// A stocked product: receipt posts inventory and goods received not invoiced.
    pub goods: i64,
    /// A service: billed on the ordered quantity, no receipt.
    pub service: i64,
    pub today: Date,
}

async fn set_finance_features(tx: &mut Transaction, enabled: bool) {
    let env = tx.env();
    for group in [
        erp_addon_account::COST_CENTER_GROUP,
        erp_addon_account::ASSET_CIP_GROUP,
        erp_addon_account::BUDGET_AVC_GROUP,
    ] {
        erp_addon_base::ir_config_setting::toggle_group(&env, tx, group, enabled)
            .await
            .unwrap();
    }
}

/// A company with an inventory journal, a published FIFO posting book, a purchase journal, a bank
/// journal with an outstanding payments account, and a vendor with a stocked and a service item.
async fn world(tx: &mut Transaction) -> World {
    world_with(tx, "fifo").await
}

/// As [`world`], with a book of another costing method.
async fn world_with(tx: &mut Transaction, method: &str) -> World {
    let company = xmlid(tx, "base", "main_company").await;
    let today = erp_addon_base::company_calendar::business_date(tx, company)
        .await
        .unwrap();
    set_finance_features(tx, true).await;
    // The database must keep an active administrator: every role below is a plain user.
    let _administrator = user(tx, company, "p2p-admin", &[("base", "group_system")]).await;
    let env = tx.env().with_company(company).unwrap();
    let unit = xmlid(tx, "uom", "product_uom_unit").await;
    let books = books(tx, &env, company, today, method).await;
    let vendor = create(
        tx,
        &env,
        "res.partner",
        RawVals::new().set_cell("name", text("P2P supplier")),
    )
    .await
    .ids()[0];
    let goods = create(
        tx,
        &env,
        "product.product",
        RawVals::new()
            .set_cell("name", text("P2P stocked item"))
            .set_cell("type", text("consu"))
            .set_cell("is_storable", Cell::Bool(true))
            .set_cell("uom_id", Cell::Id(unit)),
    )
    .await
    .ids()[0];
    let service = create(
        tx,
        &env,
        "product.product",
        RawVals::new()
            .set_cell("name", text("P2P installation service"))
            .set_cell("type", text("service"))
            .set_cell("uom_id", Cell::Id(unit)),
    )
    .await
    .ids()[0];
    World {
        company,
        books,
        vendor,
        goods,
        service,
        today,
    }
}

async fn books(tx: &mut Transaction, env: &Env, company: i64, today: Date, method: &str) -> Books {
    let mut codes = Vec::new();
    for (code, kind) in [
        ("PT2110", "liability_payable"),
        ("PT6100", "expense_direct_cost"),
        ("PT1200", "asset_current"),
        ("PT2150", "liability_current"),
        ("PT5100", "expense_direct_cost"),
        ("PT6200", "expense"),
        ("PT6300", "expense"),
        ("PT1010", "asset_cash"),
        ("PT1110", "asset_current"),
    ] {
        codes.push(
            create(
                tx,
                env,
                "account.account",
                RawVals::new()
                    .set_cell("code", text(code))
                    .set_cell("name", text(code))
                    .set_cell("account_type", text(kind)),
            )
            .await
            .ids()[0],
        );
    }
    let [
        payable,
        expense,
        inventory,
        grni,
        cogs,
        adjustment,
        variance,
        bank,
        outstanding,
    ] = <[i64; 9]>::try_from(codes).expect("nine accounts");
    let _ = journal(tx, env, company, "P2P bills", "PTB", "purchase", expense).await;
    let stock_journal = journal(
        tx,
        env,
        company,
        "P2P inventory",
        "PTV",
        "general",
        inventory,
    )
    .await
    .ids()[0];
    let bank_journal = journal(tx, env, company, "P2P bank", "PTK", "bank", bank)
        .await
        .ids()[0];
    env.records("account.journal")
        .unwrap()
        .browse([bank_journal])
        .unwrap()
        .related(tx, "payment_method_line_ids")
        .await
        .unwrap()
        .write(
            tx,
            RawVals::new().set_cell("payment_account_id", Cell::Id(outstanding)),
        )
        .await
        .unwrap();
    let book = create(
        tx,
        env,
        "stock.posting.book",
        RawVals::new()
            .set_cell("name", text("P2P FIFO book"))
            .set_cell("company_id", Cell::Id(company))
            .set_cell("effective_from", Cell::Date(today))
            .set_cell("method", text(method))
            .set_cell("journal_id", Cell::Id(stock_journal))
            .set_cell("asset_id", Cell::Id(inventory))
            .set_cell("grni_id", Cell::Id(grni))
            .set_cell("cogs_id", Cell::Id(cogs))
            .set_cell("adjustment_id", Cell::Id(adjustment))
            .set_cell("variance_id", Cell::Id(variance)),
    )
    .await;
    book.call::<(), ()>(tx, "action_publish", ()).await.unwrap();
    Books {
        payable,
        expense,
        inventory,
        grni,
        cogs,
        adjustment,
        variance,
        outstanding,
        bank,
        book: book.ids()[0],
    }
}

async fn journal(
    tx: &mut Transaction,
    env: &Env,
    company: i64,
    name: &str,
    code: &str,
    kind: &str,
    account: i64,
) -> Records {
    create(
        tx,
        env,
        "account.journal",
        RawVals::new()
            .set_cell("name", text(name))
            .set_cell("code", text(code))
            .set_cell("type", text(kind))
            .set_cell("company_id", Cell::Id(company))
            .set_cell("default_account_id", Cell::Id(account)),
    )
    .await
}

/// A validated budget with one line against a cost center, worth [`BUDGET_ROOM`]. The line keys
/// no account, so the reservation and the commitment match it, while a bill that posts to goods
/// received not invoiced does not become an actual on it: the test asserts that as it is.
async fn budget_room(tx: &mut Transaction, world: &World) -> (i64, i64) {
    let env = tx.env().with_company(world.company).unwrap();
    let plan = create(
        tx,
        &env,
        "account.analytic.plan",
        RawVals::new().set_cell("name", text("P2P departments")),
    )
    .await
    .ids()[0];
    let center = create(
        tx,
        &env,
        "account.analytic.account",
        RawVals::new()
            .set_cell("name", text("P2P workshop"))
            .set_cell("code", text("PTCC"))
            .set_cell("plan_id", Cell::Id(plan))
            .set_cell("company_id", Cell::Id(world.company)),
    )
    .await
    .ids()[0];
    let budget = create(
        tx,
        &env,
        "account.budget",
        RawVals::new()
            .set_cell("name", text("P2P operations"))
            .set_cell("company_id", Cell::Id(world.company))
            .set_cell("date_from", Cell::Date(Date::from_ymd(2000, 1, 1).unwrap()))
            .set_cell("date_to", Cell::Date(Date::from_ymd(2099, 12, 31).unwrap())),
    )
    .await;
    let line = create(
        tx,
        &env,
        "account.budget.line",
        RawVals::new()
            .set_cell("name", text("P2P purchases"))
            .set_cell("budget_id", Cell::Id(budget.ids()[0]))
            .set_cell("analytic_account_id", Cell::Id(center))
            .set_cell("date_from", Cell::Date(Date::from_ymd(2000, 1, 1).unwrap()))
            .set_cell("date_to", Cell::Date(Date::from_ymd(2099, 12, 31).unwrap()))
            .set_cell("planned_amount", Cell::Decimal(dec(BUDGET_ROOM))),
    )
    .await
    .ids()[0];
    budget
        .call::<(), ()>(tx, "action_budget_validate", ())
        .await
        .unwrap();
    (center, line)
}

/// A user in `company` holding exactly the named groups (and the groups those imply).
async fn user(tx: &mut Transaction, company: i64, login: &str, groups: &[(&str, &str)]) -> UserId {
    // Every role is an internal user; the listed groups carry the rights under test.
    let mut all: Vec<(&str, &str)> = vec![("base", "group_user")];
    all.extend(groups.iter().copied());
    let mut ids = Vec::new();
    for &(module, name) in &all {
        let id: i64 = scalar(
            tx,
            "SELECT res_id::int8 FROM ir_model_data WHERE model='res.groups' \
             AND module=$1 AND name=$2",
            &[&module, &name],
        )
        .await;
        ids.push(RecId::from_real(id).unwrap());
    }
    let env = tx.env().with_company(company).unwrap();
    let id = create(
        tx,
        &env,
        "res.users",
        RawVals::new()
            .set_cell("name", text(login))
            .set_cell("login", text(login))
            .set_cell("company_id", Cell::Id(company))
            .set_commands(
                "company_ids",
                [Command::set([RecId::from_real(company).unwrap()])],
            )
            .set_commands("group_ids", [Command::set(ids)]),
    )
    .await
    .ids()[0];
    UserId::new(id).unwrap()
}

async fn po_line_of(tx: &mut Transaction, order: i64, product: i64) -> i64 {
    scalar(
        tx,
        "SELECT id FROM purchase_order_line WHERE order_id=$1 AND product_id=$2 ORDER BY id",
        &[&order, &product],
    )
    .await
}

/// A confirmed order for one product line, created the way a buyer creates one.
async fn confirmed_order(
    tx: &mut Transaction,
    env: &Env,
    world: &World,
    product: i64,
    quantity: &str,
    price: &str,
) -> (Records, i64) {
    let order = create(
        tx,
        env,
        "purchase.order",
        RawVals::new()
            .set_cell("partner_id", Cell::Id(world.vendor))
            .set_cell("company_id", Cell::Id(world.company))
            .set_commands(
                "order_line",
                [Command::create(
                    RawVals::new()
                        .set_cell("product_id", Cell::Id(product))
                        .set_cell("product_qty", Cell::Decimal(dec(quantity)))
                        .set_cell("price_unit", Cell::Decimal(dec(price))),
                )],
            ),
    )
    .await;
    order
        .call::<(), ()>(tx, "button_confirm", ())
        .await
        .unwrap();
    let line = po_line_of(tx, order.ids()[0], product).await;
    (order, line)
}

/// The bill item a bill line was created from, for one purchase line.
async fn bill_item(tx: &mut Transaction, order_line: i64, bill: i64) -> i64 {
    scalar(
        tx,
        "SELECT bill_line_id::int8 FROM purchase_direct_bill_line \
         WHERE purchase_line_id=$1 AND bill_id=$2",
        &[&order_line, &bill],
    )
    .await
}

/// Hand the transfer over with `quantity` on its line, then validate it.
async fn receive(tx: &mut Transaction, env: &Env, movement: i64, quantity: &str) {
    let picking: i64 = scalar(
        tx,
        "SELECT picking_id FROM stock_move WHERE id=$1",
        &[&movement],
    )
    .await;
    let lines: Vec<i64> = tx
        .query(
            "SELECT id FROM stock_move_line WHERE move_id=$1 ORDER BY id",
            &[&movement],
        )
        .await
        .unwrap()
        .iter()
        .map(|row| row.get(0))
        .collect();
    let quantity = Cell::Decimal(dec(quantity));
    match lines.first() {
        Some(line) => {
            rec(env, "stock.move.line", *line)
                .write(tx, RawVals::new().set_cell("quantity", quantity))
                .await
                .unwrap();
        }
        None => {
            env.records("stock.move.line")
                .unwrap()
                .create(
                    tx,
                    vec![
                        RawVals::new()
                            .set_cell("move_id", Cell::Id(movement))
                            .set_cell("quantity", quantity),
                    ],
                )
                .await
                .unwrap();
        }
    }
    rec(env, "stock.picking", picking)
        .call::<(), ()>(tx, "button_validate", ())
        .await
        .unwrap();
}

/// The one receipt of a confirmed order, as the picking and movement of its line.
async fn receipt_of(tx: &mut Transaction, order_line: i64) -> (i64, i64) {
    let row = tx
        .query(
            "SELECT m.picking_id, m.id FROM purchase_stock_receipt_move_link k \
             JOIN stock_move m ON m.id=k.move_id WHERE k.purchase_line_id=$1",
            &[&order_line],
        )
        .await
        .unwrap();
    assert_eq!(row.len(), 1, "one receipt movement for the line");
    (row[0].get(0), row[0].get(1))
}

/// Register a payment for `documents`, optionally for a partial `amount`, and return its id.
async fn register_payment(
    tx: &mut Transaction,
    env: &Env,
    documents: &[i64],
    amount: Option<&str>,
) -> i64 {
    let dialog = create(
        tx,
        env,
        "account.payment.register",
        RawVals::new().set_commands(
            "invoice_ids",
            [Command::set(
                documents.iter().map(|id| RecId::from_real(*id).unwrap()),
            )],
        ),
    )
    .await;
    if let Some(amount) = amount {
        dialog
            .write(
                tx,
                RawVals::new().set_cell("amount", Cell::Decimal(dec(amount))),
            )
            .await
            .unwrap();
    }
    dialog
        .call::<(), Value>(tx, "action_create_payments", ())
        .await
        .unwrap();
    scalar(tx, "SELECT id FROM account_payment ORDER BY id DESC", &[]).await
}

/// The posted balance of one account in a company.
async fn balance(tx: &mut Transaction, company: i64, account: i64) -> Decimal {
    scalar(
        tx,
        "SELECT coalesce(sum(l.balance),0)::numeric FROM account_move_line l \
         WHERE l.company_id=$1 AND l.account_id=$2 AND l.parent_state='posted'",
        &[&company, &account],
    )
    .await
}

async fn on_hand(tx: &mut Transaction, company: i64, product: i64) -> Decimal {
    scalar(
        tx,
        "SELECT coalesce(sum(quantity),0)::numeric FROM stock_quant \
         WHERE company_id=$1 AND product_id=$2",
        &[&company, &product],
    )
    .await
}

async fn book_value(tx: &mut Transaction, company: i64, book: i64, product: i64) -> Decimal {
    scalar(
        tx,
        "SELECT coalesce(sum(value),0)::numeric FROM stock_cost_pool \
         WHERE company_id=$1 AND book_id=$2 AND product_id=$3",
        &[&company, &book, &product],
    )
    .await
}

async fn company_currency(tx: &mut Transaction, company: i64) -> i64 {
    scalar(
        tx,
        "SELECT currency_id::int8 FROM res_company WHERE id=$1",
        &[&company],
    )
    .await
}

/// One posted journal line: the account and both amounts, so a whole entry can be compared as a
/// multiset. The amount in the line's currency repeats the balance in the company currency.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct PostedLine {
    account: i64,
    debit: Decimal,
    credit: Decimal,
    amount_currency: Decimal,
    currency: i64,
}

/// A line in the company currency.
fn posted(account: i64, debit: &str, credit: &str, currency: i64) -> PostedLine {
    let debit = dec(debit);
    let credit = dec(credit);
    PostedLine {
        account,
        debit,
        credit,
        amount_currency: debit - credit,
        currency,
    }
}

/// A line whose own currency is not the company currency.
fn posted_in(
    account: i64,
    debit: &str,
    credit: &str,
    amount_currency: &str,
    currency: i64,
) -> PostedLine {
    PostedLine {
        account,
        debit: dec(debit),
        credit: dec(credit),
        amount_currency: dec(amount_currency),
        currency,
    }
}

/// Every posted line of one journal entry. Net account balances cannot refuse an extra offsetting
/// pair; the whole multiset can.
async fn posted_lines(tx: &mut Transaction, entry: i64) -> Vec<PostedLine> {
    let mut lines: Vec<PostedLine> = tx
        .query(
            "SELECT account_id::int8, debit, credit, amount_currency, currency_id::int8 \
             FROM account_move_line WHERE move_id=$1 AND parent_state='posted'",
            &[&entry],
        )
        .await
        .unwrap()
        .iter()
        .map(|row| PostedLine {
            account: row.get(0),
            debit: row.get(1),
            credit: row.get(2),
            amount_currency: row.get(3),
            currency: row.get(4),
        })
        .collect();
    lines.sort();
    lines
}

async fn assert_entry(tx: &mut Transaction, entry: i64, mut expected: Vec<PostedLine>) {
    expected.sort();
    assert_eq!(
        posted_lines(tx, entry).await,
        expected,
        "the posted lines of journal entry {entry}"
    );
}

/// The one inventory valuation entry a transfer posted.
async fn picking_entry(tx: &mut Transaction, picking: i64) -> i64 {
    let ids: Vec<i64> = tx
        .query(
            "SELECT DISTINCT d.account_move_id::int8 FROM stock_cost_distribution d \
             JOIN stock_move m ON m.id=d.move_id \
             WHERE m.picking_id=$1 AND d.account_move_id IS NOT NULL",
            &[&picking],
        )
        .await
        .unwrap()
        .iter()
        .map(|row| row.get(0))
        .collect();
    assert_eq!(ids.len(), 1, "one valuation entry for transfer {picking}");
    ids[0]
}

async fn payment_entry(tx: &mut Transaction, payment: i64) -> i64 {
    scalar(
        tx,
        "SELECT move_id::int8 FROM account_payment WHERE id=$1",
        &[&payment],
    )
    .await
}

async fn adjustment_entry(tx: &mut Transaction, adjustment: i64) -> i64 {
    scalar(
        tx,
        "SELECT account_move_id::int8 FROM stock_cost_adjustment WHERE id=$1",
        &[&adjustment],
    )
    .await
}

/// The open items on the payable control account as reconciliation reads them: a matched line's
/// residual comes from its open-item row, an unmatched one from its own balance. Each residual is
/// signed like its line, so their sum is what the account still owes.
async fn open_payable(tx: &mut Transaction, company: i64, payable: i64) -> Decimal {
    scalar(
        tx,
        "SELECT coalesce(sum(coalesce(o.amount_residual, l.balance)),0)::numeric \
         FROM account_move_line l LEFT JOIN account_open_item o ON o.line_id=l.id \
         WHERE l.company_id=$1 AND l.account_id=$2 AND l.parent_state='posted'",
        &[&company, &payable],
    )
    .await
}

/// After every posting and settlement the payable control account and its open items agree.
async fn assert_open_payable(tx: &mut Transaction, company: i64, payable: i64, expected: &str) {
    let expected = dec(expected);
    assert_eq!(
        balance(tx, company, payable).await,
        expected,
        "the payable control account"
    );
    assert_eq!(
        open_payable(tx, company, payable).await,
        expected,
        "the open payable residuals"
    );
}

/// Complete a physical return of `quantity` units against a done receipt, the way an operator
/// sends goods back to the vendor: a return transfer of its own, valued out of stock.
async fn return_received(tx: &mut Transaction, env: &Env, receipt: i64, quantity: &str) -> i64 {
    let action = document(
        tx,
        &rec(env, "stock.picking", receipt),
        "action_return",
        "stock.picking",
    )
    .await;
    let return_id = action.ids()[0];
    let movement: i64 = scalar(
        tx,
        "SELECT id FROM stock_move WHERE picking_id=$1 AND state<>'cancel' ORDER BY id LIMIT 1",
        &[&return_id],
    )
    .await;
    rec(env, "stock.move", movement)
        .write(
            tx,
            RawVals::new().set_cell("product_uom_qty", Cell::Decimal(dec(quantity))),
        )
        .await
        .unwrap();
    receive(tx, env, movement, quantity).await;
    return_id
}

/// Every posted entry of the company balances, and the whole ledger does.
async fn entries_balance(tx: &mut Transaction, company: i64) {
    let unbalanced: Vec<i64> = tx
        .query(
            "SELECT move_id FROM account_move_line WHERE company_id=$1 AND parent_state='posted' \
             GROUP BY move_id HAVING sum(balance) <> 0",
            &[&company],
        )
        .await
        .unwrap()
        .iter()
        .map(|row| row.get(0))
        .collect();
    assert!(unbalanced.is_empty(), "unbalanced entries: {unbalanced:?}");
    let total: Decimal = scalar(
        tx,
        "SELECT coalesce(sum(balance),0)::numeric FROM account_move_line \
         WHERE company_id=$1 AND parent_state='posted'",
        &[&company],
    )
    .await;
    assert_eq!(total, Decimal::ZERO, "the company ledger does not balance");
}

/// The budget envelope: what the line holds and what it still allows. On every step the native
/// invariant holds: available = released - reserved - committed - actual.
async fn assert_envelope(tx: &mut Transaction, line: i64, expected: (Decimal, Decimal, Decimal)) {
    let rows = tx
        .query(
            "SELECT reserved_amount, committed_amount, practical_amount, released_amount \
             FROM account_budget_line WHERE id=$1",
            &[&line],
        )
        .await
        .unwrap();
    let reserved: Decimal = rows[0].get(0);
    let committed: Decimal = rows[0].get(1);
    let practical: Decimal = rows[0].get(2);
    let released: Decimal = rows[0].get(3);
    assert_eq!(
        (reserved, committed, practical),
        expected,
        "budget line {line} after the step"
    );
    tx.invalidate_all().await.unwrap();
    let company: i64 = scalar(
        tx,
        "SELECT company_id::int8 FROM account_budget_line WHERE id=$1",
        &[&line],
    )
    .await;
    let env = tx.env().with_company(company).unwrap();
    let available = decimal_of(
        tx,
        &rec(&env, "account.budget.line", line),
        "available_amount",
    )
    .await;
    assert_eq!(released, dec(BUDGET_ROOM), "the released amount");
    assert_eq!(
        available,
        released - (reserved + committed + practical),
        "available = released - reserved - committed - actual"
    );
}

/// The team that owns each side of a purchase: buying, approving, and accounting.
struct Team {
    pub buyer: UserId,
    pub manager: UserId,
    pub clerk: UserId,
    pub stocker: UserId,
}

async fn team(tx: &mut Transaction, company: i64) -> Team {
    let buyer = user(
        tx,
        company,
        "p2p-buyer",
        &[("purchase", "group_purchase_user")],
    )
    .await;
    let manager = user(
        tx,
        company,
        "p2p-manager",
        &[("purchase", "group_purchase_manager")],
    )
    .await;
    let clerk = user(
        tx,
        company,
        "p2p-clerk",
        &[
            ("purchase", "group_purchase_user"),
            ("account", "group_account_user"),
        ],
    )
    .await;
    // Admitting a valued receipt is a stock manager's act (the valuation guard refuses a user).
    let stocker = user(
        tx,
        company,
        "p2p-stocker",
        &[
            ("stock", "group_stock_user"),
            ("stock", "group_stock_manager"),
        ],
    )
    .await;
    Team {
        buyer,
        manager,
        clerk,
        stocker,
    }
}

fn env_for(tx: &Transaction, user: UserId, company: i64) -> Env {
    tx.env().with_user(user).with_company(company).unwrap()
}
