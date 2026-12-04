// SPDX-License-Identifier: MIT OR Apache-2.0
//! The payment status of a sales order read from its posted customer invoices in the database: an
//! order without an invoice is `no_invoice`, and a posted, unpaid invoice leaves the order
//! `not_paid` with the invoiced total still due.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "integration assertions"
)]

use std::path::Path;

use erp_fields::{Cell, Decimal, RecId};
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
}

async fn setup() -> Fixture {
    let (db, installed) = installed().await;
    let mut tx = installed.begin(SUPERUSER_ID).await.unwrap();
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
    tx.commit().await.unwrap();
    Fixture {
        db,
        installed,
        company,
        seller,
        customer,
        desk,
    }
}

/// A confirmed sales order of the seller for two units of the desk at 100 each.
async fn confirmed_sale(f: &Fixture, tx: &mut Transaction) -> Records {
    let order = create(
        tx,
        f.company,
        "sale.order",
        RawVals::new()
            .set_cell("partner_id", Cell::Id(f.customer))
            .set_cell("company_id", Cell::Id(f.company))
            .set_cell("user_id", Cell::Id(f.seller))
            .set_commands(
                "order_line",
                [Command::create(
                    RawVals::new()
                        .set_cell("product_id", Cell::Id(f.desk))
                        .set_cell("product_uom_qty", Cell::Decimal(Decimal::TWO))
                        .set_cell("price_unit", Cell::Decimal(Decimal::from(100))),
                )],
            ),
    )
    .await;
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

#[test]
fn posted_unpaid_invoice_leaves_the_order_not_paid_with_the_total_due() {
    run(async {
        let f = setup().await;
        let mut tx = f.installed.begin(SUPERUSER_ID).await.unwrap();
        let order = confirmed_sale(&f, &mut tx).await;
        let action: Value = order
            .call(&mut tx, "action_create_draft_invoice", ())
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
        let invoice = f
            .installed
            .env(SUPERUSER_ID, Context::new())
            .with_company(f.company)
            .unwrap()
            .records("account.move")
            .unwrap()
            .browse([invoice])
            .unwrap();
        invoice
            .call::<(), ()>(&mut tx, "action_post", ())
            .await
            .unwrap();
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
