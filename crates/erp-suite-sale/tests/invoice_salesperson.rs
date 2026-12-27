// SPDX-License-Identifier: MIT OR Apache-2.0
//! The salesperson (`invoice_user_id`) and the source document (`invoice_origin`) of invoices and
//! bills made from sales and purchase orders, by hand, and by a credit note.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "integration assertions"
)]

use std::path::Path;

use erp_fields::{Cell, Decimal, ErrorKind, RecId};
use erp_modules::{AddonIndex, InitOptions, ModuleName, ModuleSystem};
use erp_orm::{Command, Context, Env, Orm, RawVals, Records, SUPERUSER_ID, Transaction, UserId};
use erp_sdk::Value;
use erp_testkit::{TemplateDb, TestDb};

#[path = "invoice_salesperson/accountant_form.rs"]
mod accountant_form;
#[path = "invoice_salesperson/advance_credits.rs"]
mod advance_credits;
#[path = "invoice_salesperson/advance_rates.rs"]
mod advance_rates;
#[path = "invoice_salesperson/advances.rs"]
mod advances;
#[path = "invoice_salesperson/credit_limits.rs"]
mod credit_limits;
#[path = "invoice_salesperson/credit_races.rs"]
mod credit_races;
#[path = "invoice_salesperson/purchase_billing.rs"]
mod purchase_billing;
#[path = "invoice_salesperson/tax_changes.rs"]
mod tax_changes;

fn system_for_pool(pool: erp_testkit::deadpool_postgres::Pool) -> ModuleSystem {
    build_system(pool, false)
}

fn build_system(pool: erp_testkit::deadpool_postgres::Pool, history: bool) -> ModuleSystem {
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
    let history_addons = [
        &erp_addon_barcodes::ADDON,
        &erp_addon_barcodes_gs1_nomenclature::ADDON,
        &erp_addon_stock::ADDON,
        &erp_addon_stock_mail::ADDON,
        &erp_addon_trade_history_migration::ADDON,
        &erp_addon_stock_account::ADDON,
        &erp_addon_sale_stock::ADDON,
        &erp_addon_purchase_stock::ADDON,
    ];
    ModuleSystem::builder(pool, index)
        .code(history_addons.into_iter().filter(|_| history))
        .require_sql_objects(
            [
                &erp_addon_stock::schema_guards::MANIFEST,
                &erp_addon_stock_account::history_guards::MANIFEST,
            ]
            .into_iter()
            .filter(|_| history),
        )
        .native_artifact_identities(identities)
        .view_types(erp_addon_web::view_type_contributions())
        .require_core_tables(erp_security::auth::core_tables())
        .require_core_tables(erp_addon_base::partner_hierarchy::core_tables())
        .require_sql_objects([&erp_addon_account::reconcile::history_guard::MANIFEST])
        .require_sql_uninstall_guards([&erp_addon_account::reconcile::history_guard::UNINSTALL])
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
            &erp_addon_approvals::ADDON,
            &erp_addon_account_approvals::ADDON,
            &erp_addon_purchase_three_way_match::ADDON,
            &erp_addon_reporting::ADDON,
            &erp_addon_sales_team::ADDON,
            &erp_addon_sale::ADDON,
            &erp_addon_purchase::ADDON,
            &erp_addon_purchase_mail::ADDON,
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

/// Shares the template of `report_providers.rs`: the same addons and the same install.
async fn installed() -> (TestDb, Orm) {
    let db = TemplateDb::clone_or_init("erp-suite-sale:report-providers:v2", |pool| async move {
        let system = system_for_pool(pool);
        let initialized = Box::pin(system.initialize(InitOptions::new()))
            .await
            .map_err(|e| e.to_string())?;
        if !initialized.post_commit.is_clean() {
            return Err(format!("initialize: {:?}", initialized.post_commit));
        }
        let modules = ["sale", "purchase"].map(|name| ModuleName::new(name).unwrap());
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
    (db, loaded.orm)
}

/// The installed ORM with the database's compiled access policy, built after the fixture commit.
async fn policy_orm(db: &TestDb, installed: &Orm) -> Orm {
    let source = erp_security::source::PolicySource::build(
        std::sync::Arc::clone(installed.registry()),
        db.pool().clone(),
    )
    .await
    .unwrap();
    Orm::builder(
        std::sync::Arc::clone(installed.registry()),
        db.pool().clone(),
    )
    .generation_attachment(erp_orm::GenerationAttachment::new(
        std::sync::Arc::clone(installed.registry()),
        installed
            .env(SUPERUSER_ID, Context::new())
            .generation_attachment::<erp_views::PublishedViewTypes>()
            .unwrap(),
    ))
    .require_core_tables(erp_security::auth::core_tables())
    .require_core_tables(erp_addon_base::partner_hierarchy::core_tables())
    .resolver(erp_security::resolver::Resolver::for_registry(installed.registry()).unwrap())
    .policy(std::sync::Arc::new(source) as std::sync::Arc<dyn erp_orm::PolicyProvider>)
    .impls(erp_modules::base_models::IMPLS.iter().copied())
    .constraints(erp_modules::base_models::CONSTRAINTS.iter().copied())
    .unlink_hook(erp_data::model_data::UNLINK_HOOK)
    .build()
    .unwrap()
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

/// Sales and purchase journals with their default and partner accounts.
async fn books(tx: &mut Transaction, company: i64) {
    let mut defaults = Vec::new();
    for (code, kind) in [
        ("ISP400", "income"),
        ("ISP121", "asset_receivable"),
        ("ISP600", "expense"),
        ("ISP211", "liability_payable"),
        ("ISP221", "liability_current"),
        ("ISP131", "asset_prepayments"),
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
        defaults.push(account);
    }
    env_of(tx, company)
        .records("res.company")
        .unwrap()
        .browse([company])
        .unwrap()
        .write(
            tx,
            RawVals::new()
                .set_cell("customer_deposit_account_id", Cell::Id(defaults[4]))
                .set_cell("income_currency_exchange_account_id", Cell::Id(defaults[0]))
                .set_cell(
                    "expense_currency_exchange_account_id",
                    Cell::Id(defaults[2]),
                )
                .set_cell("vendor_advance_account_id", Cell::Id(defaults[5])),
        )
        .await
        .unwrap();
    for (name, code, kind, account) in [
        ("Salesperson invoices", "ISPS", "sale", defaults[0]),
        ("Salesperson bills", "ISPP", "purchase", defaults[2]),
    ] {
        create(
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
}

/// A confirmed sales order of `seller` for two units of an ordered-quantity product.
async fn confirmed_sale(
    tx: &mut Transaction,
    company: i64,
    customer: i64,
    seller: i64,
    product: i64,
) -> Records {
    let order = create(
        tx,
        company,
        "sale.order",
        RawVals::new()
            .set_cell("partner_id", Cell::Id(customer))
            .set_cell("company_id", Cell::Id(company))
            .set_cell("user_id", Cell::Id(seller))
            .set_commands(
                "order_line",
                [Command::create(
                    RawVals::new()
                        .set_cell("product_id", Cell::Id(product))
                        .set_cell("product_uom_qty", Cell::Decimal(Decimal::TWO))
                        .set_cell("price_unit", Cell::Decimal(Decimal::from(100))),
                )],
            ),
    )
    .await;
    let order = env_of(tx, company)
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

fn env_of(tx: &Transaction, company: i64) -> Env {
    tx.env().with_company(company).unwrap()
}

/// The record a window action opens (a map, or the JSON a purchase action returns).
fn opened(env: &Env, action: Value, model: &str) -> Records {
    let res_id = match action {
        Value::Map(map) => match map.get("res_id") {
            Some(Value::Int(id)) => *id,
            other => panic!("no res_id in {other:?}"),
        },
        Value::Json(json) => {
            assert_eq!(json["res_model"], model);
            json["res_id"].as_i64().unwrap()
        }
        other => panic!("not a window action: {other:?}"),
    };
    env.records(model).unwrap().browse([res_id]).unwrap()
}

struct Fixture {
    db: TestDb,
    installed: Orm,
    company: i64,
    seller: i64,
    clerk: i64,
    customer: i64,
    vendor: i64,
    desk: i64,
    service: i64,
}

async fn setup() -> Fixture {
    let (db, installed) = installed().await;
    let mut tx = erp_testkit::begin_audited_fixture(&installed, SUPERUSER_ID)
        .await
        .unwrap();
    let company = xmlid(&mut tx, "base", "main_company").await;
    // the base rule refuses a change of users while the database has no administrator
    let system = xmlid(&mut tx, "base", "group_system").await;
    let internal = xmlid(&mut tx, "base", "group_user").await;
    user(&mut tx, company, "salesperson-admin", &[system, internal]).await;
    let salesman = xmlid(&mut tx, "sales_team", "group_sale_salesman").await;
    let accounting = xmlid(&mut tx, "account", "group_account_user").await;
    let seller = user(&mut tx, company, "invoice-seller", &[internal, salesman]).await;
    let clerk = user(&mut tx, company, "invoice-clerk", &[internal, accounting]).await;
    books(&mut tx, company).await;
    let customer = create(
        &mut tx,
        company,
        "res.partner",
        RawVals::new().set_cell("name", text("Walk-in customer")),
    )
    .await;
    let vendor = create(
        &mut tx,
        company,
        "res.partner",
        RawVals::new().set_cell("name", text("Service vendor")),
    )
    .await;
    let unit = xmlid(&mut tx, "uom", "product_uom_unit").await;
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
    tx.commit().await.unwrap();
    Fixture {
        db,
        installed,
        company,
        seller,
        clerk,
        customer,
        vendor,
        desk,
        service,
    }
}

/// A posted invoice of a confirmed order of the seller.
async fn posted_invoice(f: &Fixture, tx: &mut Transaction) -> (Records, Records) {
    let order = confirmed_sale(tx, f.company, f.customer, f.seller, f.desk).await;
    let action: Value = order
        .call(tx, "action_create_draft_invoice", ())
        .await
        .unwrap();
    let invoice = opened(&env_of(tx, f.company), action, "account.move");
    invoice.call::<(), ()>(tx, "action_post", ()).await.unwrap();
    (order, invoice)
}

/// A draft vendor bill of a confirmed purchase order for a service.
async fn vendor_bill(f: &Fixture, tx: &mut Transaction, details: RawVals) -> (Records, Records) {
    let env = env_of(tx, f.company);
    let order = confirmed_purchase(f, tx, details).await;
    let action: Value = order
        .call(tx, "action_create_vendor_bill", ())
        .await
        .unwrap();
    let bill = opened(&env, action, "account.move");
    (order, bill)
}

async fn confirmed_purchase(f: &Fixture, tx: &mut Transaction, details: RawVals) -> Records {
    let env = env_of(tx, f.company);
    let order = create(
        tx,
        f.company,
        "purchase.order",
        details
            .set_cell("partner_id", Cell::Id(f.vendor))
            .set_cell("company_id", Cell::Id(f.company))
            .set_commands(
                "order_line",
                [Command::create(
                    RawVals::new()
                        .set_cell("product_id", Cell::Id(f.service))
                        .set_cell("name", text("Maintenance"))
                        .set_cell("product_qty", Cell::Decimal(Decimal::from(3)))
                        .set_cell("price_unit", Cell::Decimal(Decimal::from(40))),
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
        .call::<(), ()>(tx, "button_confirm", ())
        .await
        .unwrap();
    order
}

/// A draft customer invoice of one line, created by `env`'s user with `vals` on top.
async fn manual_invoice(f: &Fixture, env: &Env, tx: &mut Transaction, vals: RawVals) -> Records {
    env.records("account.move")
        .unwrap()
        .create(
            tx,
            vec![
                vals.set_cell("move_type", text("out_invoice"))
                    .set_cell("partner_id", Cell::Id(f.customer))
                    .set_commands(
                        "invoice_line_ids",
                        [Command::create(
                            RawVals::new()
                                .set_cell("name", text("Assembly"))
                                .set_cell("quantity", Cell::Decimal(Decimal::ONE))
                                .set_cell("price_unit", Cell::Decimal(Decimal::from(80))),
                        )],
                    ),
            ],
        )
        .await
        .unwrap()
}

#[test]
fn sales_order_invoice_carries_salesperson_and_order_number() {
    run(async {
        let f = setup().await;
        let mut tx = f.installed.begin(SUPERUSER_ID).await.unwrap();
        let env = env_of(&tx, f.company);
        let order = confirmed_sale(&mut tx, f.company, f.customer, f.seller, f.desk).await;
        let term = xmlid(&mut tx, "account", "account_payment_term_30days").await;
        order
            .write(
                &mut tx,
                RawVals::new().set_cell("payment_term_id", Cell::Id(term)),
            )
            .await
            .unwrap();
        let action: Value = order
            .call(&mut tx, "action_create_draft_invoice", ())
            .await
            .unwrap();
        let invoice = opened(&env, action, "account.move");
        let name = order.cell(&mut tx, "name").await.unwrap();
        assert_eq!(
            invoice.cell(&mut tx, "invoice_user_id").await.unwrap(),
            Cell::Id(f.seller)
        );
        assert_eq!(invoice.cell(&mut tx, "invoice_origin").await.unwrap(), name);
        assert_eq!(invoice.cell(&mut tx, "ref").await.unwrap(), name);

        assert_eq!(
            invoice
                .cell(&mut tx, "invoice_payment_term_id")
                .await
                .unwrap(),
            Cell::Id(term)
        );

        let advance = confirmed_sale(&mut tx, f.company, f.customer, f.seller, f.desk).await;
        let advance_term = xmlid(&mut tx, "account", "account_payment_term_45days").await;
        advance
            .write(
                &mut tx,
                RawVals::new().set_cell("payment_term_id", Cell::Id(advance_term)),
            )
            .await
            .unwrap();
        let wizard = create(
            &mut tx,
            f.company,
            "sale.advance.payment.inv",
            RawVals::new()
                .set_cell("sale_order_id", Cell::Id(advance.ids()[0]))
                .set_cell("advance_payment_method", text("fixed"))
                .set_cell("fixed_amount", Cell::Decimal(Decimal::from(50))),
        )
        .await;
        let action: Value = env
            .records("sale.advance.payment.inv")
            .unwrap()
            .browse([wizard])
            .unwrap()
            .call(&mut tx, "action_create_invoices", ())
            .await
            .unwrap();
        let down_payment = opened(&env, action, "account.move");
        assert_eq!(
            down_payment
                .cell(&mut tx, "invoice_payment_term_id")
                .await
                .unwrap(),
            Cell::Id(advance_term)
        );
        assert_eq!(
            down_payment.cell(&mut tx, "invoice_user_id").await.unwrap(),
            Cell::Id(f.seller)
        );
        assert_eq!(
            down_payment.cell(&mut tx, "invoice_origin").await.unwrap(),
            advance.cell(&mut tx, "name").await.unwrap()
        );
        tx.rollback().await.unwrap();
        drop(tx);
        f.db.cleanup().await.unwrap();
    });
}

#[test]
fn manual_invoice_takes_the_creating_internal_user() {
    run(async {
        let f = setup().await;
        let orm = policy_orm(&f.db, &f.installed).await;
        let mut tx = orm.begin(UserId::new(f.clerk).unwrap()).await.unwrap();
        let env = tx.env().with_company(f.company).unwrap();
        let invoice = manual_invoice(&f, &env, &mut tx, RawVals::new()).await;
        assert_eq!(
            invoice.cell(&mut tx, "invoice_user_id").await.unwrap(),
            Cell::Id(f.clerk)
        );
        assert_eq!(
            invoice.cell(&mut tx, "invoice_origin").await.unwrap(),
            Cell::Null
        );
        tx.rollback().await.unwrap();
        drop(tx);
        f.db.cleanup().await.unwrap();
    });
}

#[test]
fn opening_a_blank_invoice_then_selecting_a_customer_uses_the_customers_salesperson() {
    fn object<const N: usize>(items: [(&str, Value); N]) -> Value {
        Value::Map(std::sync::Arc::new(
            items
                .into_iter()
                .map(|(key, value)| (key.to_owned(), value))
                .collect(),
        ))
    }

    run(async {
        let f = setup().await;
        let mut tx = f.installed.begin(SUPERUSER_ID).await.unwrap();
        tx.env()
            .records("res.partner")
            .unwrap()
            .browse([f.customer])
            .unwrap()
            .write(
                &mut tx,
                RawVals::new().set_cell("user_id", Cell::Id(f.seller)),
            )
            .await
            .unwrap();
        tx.commit().await.unwrap();

        let orm = policy_orm(&f.db, &f.installed).await;
        let mut tx = orm.begin(UserId::new(f.clerk).unwrap()).await.unwrap();
        let env = tx.env().with_company(f.company).unwrap();
        let moves = env.records("account.move").unwrap();
        let form = |partner, changes| {
            object([
                (
                    "values",
                    object([
                        ("move_type", Value::str("out_invoice")),
                        ("state", Value::str("draft")),
                        ("company_id", Value::Int(f.company)),
                        ("partner_id", partner),
                        ("invoice_user_id", Value::False),
                    ]),
                ),
                ("field_names", changes),
                ("fields_spec", object([("invoice_user_id", object([]))])),
            ])
        };
        let blank = moves
            .web_call(&mut tx, "onchange", &form(Value::False, Value::list([])))
            .await
            .unwrap();
        let blank_changes = blank.dict().unwrap().get("value").unwrap();
        assert!(
            !blank_changes
                .dict()
                .unwrap()
                .get_opt("invoice_user_id")
                .unwrap()
                .is_some_and(|v| v.is_truthy())
        );

        let selected = moves
            .web_call(
                &mut tx,
                "onchange",
                &form(
                    Value::Int(f.customer),
                    Value::list([Value::str("partner_id")]),
                ),
            )
            .await
            .unwrap();
        let changed = selected.dict().unwrap().get("value").unwrap();
        let proposed = changed.dict().unwrap().get("invoice_user_id").unwrap();
        let selected = match proposed {
            Value::Int(id) => id,
            value => match value.dict().unwrap().get("id").unwrap() {
                Value::Int(id) => id,
                _ => panic!("unexpected salesperson returned by onchange"),
            },
        };
        assert_eq!(selected, f.seller);
        let saved = manual_invoice(
            &f,
            &env,
            &mut tx,
            RawVals::new().set_cell("invoice_user_id", Cell::Id(selected)),
        )
        .await;
        assert_eq!(
            saved.cell(&mut tx, "invoice_user_id").await.unwrap(),
            Cell::Id(f.seller)
        );
        tx.rollback().await.unwrap();
        drop(tx);
        f.db.cleanup().await.unwrap();
    });
}

#[test]
fn purchase_order_bill_leaves_the_vendors_number_open() {
    run(async {
        let f = setup().await;
        let mut tx = f.installed.begin(SUPERUSER_ID).await.unwrap();
        let term = xmlid(&mut tx, "account", "account_payment_term_30days").await;
        let details = RawVals::new()
            .set_cell("payment_term_id", Cell::Id(term))
            .set_cell("partner_ref", text("Vendor order 7"))
            .set_cell("origin", text("Request 3"));
        let (order, bill) = vendor_bill(&f, &mut tx, details).await;
        let name = order.cell(&mut tx, "name").await.unwrap();
        assert_eq!(bill.cell(&mut tx, "invoice_origin").await.unwrap(), name);
        assert_eq!(bill.cell(&mut tx, "ref").await.unwrap(), Cell::Null);
        assert_eq!(
            order.cell(&mut tx, "partner_ref").await.unwrap(),
            text("Vendor order 7")
        );
        assert_eq!(
            order.cell(&mut tx, "origin").await.unwrap(),
            text("Request 3")
        );
        assert_eq!(
            bill.cell(&mut tx, "invoice_payment_term_id").await.unwrap(),
            Cell::Id(term)
        );
        let other_term = xmlid(&mut tx, "account", "account_payment_term_45days").await;
        let (_, second) = vendor_bill(
            &f,
            &mut tx,
            RawVals::new().set_cell("payment_term_id", Cell::Id(other_term)),
        )
        .await;
        assert_eq!(
            second
                .cell(&mut tx, "invoice_payment_term_id")
                .await
                .unwrap(),
            Cell::Id(other_term)
        );
        assert_eq!(
            bill.cell(&mut tx, "invoice_user_id").await.unwrap(),
            Cell::Null
        );
        tx.rollback().await.unwrap();
        drop(tx);
        f.db.cleanup().await.unwrap();
    });
}

#[test]
fn credit_note_keeps_salesperson_and_source_document() {
    run(async {
        let f = setup().await;
        let mut tx = f.installed.begin(SUPERUSER_ID).await.unwrap();
        let env = env_of(&tx, f.company);
        let (order, invoice) = posted_invoice(&f, &mut tx).await;
        let action: Value = invoice.call(&mut tx, "action_reverse", ()).await.unwrap();
        let credit = opened(&env, action, "account.move");
        assert_eq!(
            credit.cell(&mut tx, "move_type").await.unwrap(),
            text("out_refund")
        );
        assert_eq!(
            credit.cell(&mut tx, "invoice_user_id").await.unwrap(),
            Cell::Id(f.seller)
        );
        assert_eq!(
            credit.cell(&mut tx, "invoice_origin").await.unwrap(),
            order.cell(&mut tx, "name").await.unwrap()
        );
        tx.rollback().await.unwrap();
        drop(tx);
        f.db.cleanup().await.unwrap();
    });
}

#[test]
fn posted_credit_notes_use_their_own_email_template() {
    run(async {
        let f = setup().await;
        let mut tx = f.installed.begin(SUPERUSER_ID).await.unwrap();
        let env = env_of(&tx, f.company);
        let (_, invoice) = posted_invoice(&f, &mut tx).await;
        let reverse = invoice.call(&mut tx, "action_reverse", ()).await.unwrap();
        let credit = opened(&env, reverse, "account.move");
        let open = "action_open_invoice_email";
        let error = credit
            .call::<(), Value>(&mut tx, open, ())
            .await
            .unwrap_err();
        assert!(error.to_string().contains("Post the customer credit note"));
        credit
            .call::<(), ()>(&mut tx, "action_post", ())
            .await
            .unwrap();
        for (document, label) in [
            (&invoice, "Invoice"),
            (&credit, "Credit note"),
            (&credit, "Credit note"),
        ] {
            let Value::Json(action) = document.call(&mut tx, open, ()).await.unwrap() else {
                panic!("expected a mail composer")
            };
            let defaults = &action["context"];
            let Cell::Str(number) = document.cell(&mut tx, "name").await.unwrap() else {
                panic!("posted document must have a number")
            };
            assert_eq!(defaults["default_move_id"], document.ids()[0]);
            assert_eq!(defaults["default_subject"], format!("{label} {number}"));
            assert!(
                defaults["default_body"]
                    .as_str()
                    .unwrap()
                    .contains(&format!("your {} {number}", label.to_lowercase()))
            );
        }
        let (_, bill) = vendor_bill(&f, &mut tx, RawVals::new()).await;
        let error = bill.call::<(), Value>(&mut tx, open, ()).await.unwrap_err();
        assert!(
            error
                .to_string()
                .contains("Only customer invoices and credit notes")
        );
        tx.rollback().await.unwrap();
        drop(tx);
        f.db.cleanup().await.unwrap();
    });
}

#[test]
fn posted_invoice_refuses_a_new_salesperson() {
    run(async {
        let f = setup().await;
        let mut tx = f.installed.begin(SUPERUSER_ID).await.unwrap();
        let (_order, invoice) = posted_invoice(&f, &mut tx).await;
        let refused = tx
            .savepoint(async |tx| {
                invoice
                    .write(
                        tx,
                        RawVals::new().set_cell("invoice_user_id", Cell::Id(f.clerk)),
                    )
                    .await
            })
            .await
            .expect_err("a posted invoice keeps its salesperson");
        assert_eq!(refused.kind(), ErrorKind::UserError, "{refused}");
        assert_eq!(
            invoice.cell(&mut tx, "invoice_user_id").await.unwrap(),
            Cell::Id(f.seller)
        );
        tx.rollback().await.unwrap();
        drop(tx);
        f.db.cleanup().await.unwrap();
    });
}

#[test]
fn credit_note_of_an_invoice_without_salesperson_stays_without() {
    run(async {
        let f = setup().await;
        let orm = policy_orm(&f.db, &f.installed).await;
        let mut tx = orm.begin(UserId::new(f.clerk).unwrap()).await.unwrap();
        let env = tx.env().with_company(f.company).unwrap();
        let invoice = manual_invoice(
            &f,
            &env,
            &mut tx,
            RawVals::new().set_cell("invoice_user_id", Cell::Null),
        )
        .await;
        invoice
            .call::<(), ()>(&mut tx, "action_post", ())
            .await
            .unwrap();
        let action: Value = invoice.call(&mut tx, "action_reverse", ()).await.unwrap();
        let credit = opened(&env, action, "account.move");
        assert_eq!(
            credit.cell(&mut tx, "move_type").await.unwrap(),
            text("out_refund")
        );
        // the clerk would be the default; the credit note follows the invoice instead
        assert_eq!(
            credit.cell(&mut tx, "invoice_user_id").await.unwrap(),
            Cell::Null
        );
        tx.rollback().await.unwrap();
        drop(tx);
        f.db.cleanup().await.unwrap();
    });
}

#[test]
fn vendor_credit_note_keeps_the_order_number() {
    run(async {
        let f = setup().await;
        let mut tx = f.installed.begin(SUPERUSER_ID).await.unwrap();
        let env = env_of(&tx, f.company);
        let (order, bill) = vendor_bill(&f, &mut tx, RawVals::new()).await;
        bill.call::<(), ()>(&mut tx, "action_post", ())
            .await
            .unwrap();
        let action: Value = bill.call(&mut tx, "action_reverse", ()).await.unwrap();
        let credit = opened(&env, action, "account.move");
        assert_eq!(
            credit.cell(&mut tx, "move_type").await.unwrap(),
            text("in_refund")
        );
        assert_eq!(
            credit.cell(&mut tx, "invoice_origin").await.unwrap(),
            order.cell(&mut tx, "name").await.unwrap()
        );
        assert_eq!(
            credit.cell(&mut tx, "invoice_user_id").await.unwrap(),
            Cell::Null
        );
        tx.rollback().await.unwrap();
        drop(tx);
        f.db.cleanup().await.unwrap();
    });
}

#[test]
fn retyping_a_posted_invoice_names_only_the_written_fields() {
    run(async {
        let f = setup().await;
        let mut tx = f.installed.begin(SUPERUSER_ID).await.unwrap();
        let (_order, invoice) = posted_invoice(&f, &mut tx).await;
        let refused = tx
            .savepoint(async |tx| {
                invoice
                    .write(tx, RawVals::new().set_cell("move_type", text("in_invoice")))
                    .await
            })
            .await
            .expect_err("a posted invoice keeps its type");
        assert_eq!(refused.kind(), ErrorKind::UserError, "{refused}");
        let message = refused.to_string();
        assert!(message.contains("move_type"), "{message}");
        assert!(!message.contains("invoice_user_id"), "{message}");
        tx.rollback().await.unwrap();
        drop(tx);
        f.db.cleanup().await.unwrap();
    });
}

#[path = "invoice_salesperson/trade_history.rs"]
mod trade_history;

#[path = "invoice_salesperson/issued_post.rs"]
mod issued_post;

#[path = "invoice_salesperson/layout_provenance.rs"]
mod layout_provenance;

#[path = "invoice_salesperson/invoiced_history.rs"]
mod invoiced_history;

#[path = "invoice_salesperson/completed_receipts.rs"]
mod completed_receipts;

#[path = "invoice_salesperson/closed_sale_history.rs"]
mod closed_sale_history;
#[path = "invoice_salesperson/received_purchase.rs"]
mod received_purchase;

#[path = "invoice_salesperson/sales_dashboard.rs"]
mod sales_dashboard;

#[path = "invoice_salesperson/service_period.rs"]
mod service_period;

#[path = "invoice_salesperson/fulfilled_sale.rs"]
mod fulfilled_sale;
