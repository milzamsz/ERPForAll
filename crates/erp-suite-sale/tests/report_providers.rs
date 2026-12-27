// SPDX-License-Identifier: MIT OR Apache-2.0
//! The Sales Report and the Purchase Report providers: they read as the caller (record rules and
//! column groups), report amounts in the company currency, check every line id and drill target,
//! page the orders of a partner, and agree with "Sales by Product" and "Purchases by Product" on
//! the orders, the amounts and the quantities they count.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "integration assertions"
)]

use std::path::Path;
use std::str::FromStr;

use erp_addon_reporting::runtime;
use erp_fields::{Cell, DateTime, Decimal, RecId};
use erp_modules::{AddonIndex, InitOptions, ModuleName, ModuleSystem};
use erp_orm::{Command, Context, Env, Orm, RawVals, SUPERUSER_ID, Transaction, UserId};
use erp_sdk::{Domain, Load, Value};
use erp_testkit::{TemplateDb, TestDb};
use serde_json::{Value as Json, json};

fn system_for_pool(pool: erp_testkit::deadpool_postgres::Pool) -> ModuleSystem {
    let mut index = AddonIndex::new(true);
    index.add_dev_path(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../addons")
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

fn dec(text: &str) -> Decimal {
    Decimal::from_str(text).unwrap()
}

fn at(text: &str) -> Cell {
    Cell::DateTime(DateTime::parse_odoo(text).unwrap())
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

async fn user(tx: &mut Transaction, company: i64, login: &str, group: (&str, &str)) -> i64 {
    let group = xmlid(tx, group.0, group.1).await;
    let partner = create(
        tx,
        company,
        "res.partner",
        RawVals::new().set_cell("name", Cell::Str(login.into())),
    )
    .await;
    create(
        tx,
        company,
        "res.users",
        RawVals::new()
            .set_cell("name", Cell::Str(login.into()))
            .set_cell("login", Cell::Str(login.into()))
            .set_cell("partner_id", Cell::Id(partner))
            .set_cell("company_id", Cell::Id(company))
            .set_commands("company_ids", [Command::set([id(company)])])
            .set_commands("group_ids", [Command::set([id(group)])]),
    )
    .await
}

struct Fixture {
    db: TestDb,
    orm: Orm,
    /// The ORM without the compiled policy, for fixture writes with the framework's rights.
    installed: Orm,
    company: i64,
    seller: i64,
    buyer: i64,
    /// The seller's customer: one own and one unassigned order.
    azure: i64,
    /// Another seller's customer.
    birch: i64,
    desk: i64,
    o_own: i64,
    o_none: i64,
    o_other: i64,
    /// The seller's quotation of 7 for `azure`, never confirmed.
    o_quote: i64,
    vendor: i64,
    bolt: i64,
    /// Confirmed, expected 2026-03-05, nothing received.
    po_late: i64,
    /// Confirmed, expected 2099.
    po_future: i64,
    po_draft: i64,
    sales: i64,
    sales_by_product: i64,
    purchases: i64,
    purchases_by_product: i64,
}

/// A quotation of 10 March 2026.
async fn sale_order(
    tx: &mut Transaction,
    company: i64,
    customer: i64,
    seller: Option<i64>,
    product: i64,
    qty: &str,
) -> i64 {
    create(
        tx,
        company,
        "sale.order",
        RawVals::new()
            .set_cell("partner_id", Cell::Id(customer))
            .set_cell("company_id", Cell::Id(company))
            .set_cell("user_id", seller.map_or(Cell::Null, Cell::Id))
            .set_cell("date_order", at("2026-03-10 10:00:00"))
            .set_commands(
                "order_line",
                [Command::create(
                    RawVals::new()
                        .set_cell("product_id", Cell::Id(product))
                        .set_cell("product_uom_qty", Cell::Decimal(dec(qty)))
                        .set_cell("price_unit", Cell::Decimal(dec("100"))),
                )],
            ),
    )
    .await
}

/// Confirms quotation `order` as an order of 10 March 2026 whose lines were typed in February.
async fn confirm_sale(tx: &mut Transaction, company: i64, order: i64) {
    tx.env()
        .with_company(company)
        .unwrap()
        .records("sale.order")
        .unwrap()
        .browse([order])
        .unwrap()
        .call::<(), ()>(tx, "action_confirm", ())
        .await
        .unwrap();
    tx.flush().await.unwrap();
    // a confirmation takes the time it happens
    for sql in [
        "UPDATE sale_order SET date_order = '2026-03-10 10:00:00' WHERE id = $1",
        "UPDATE sale_order_line SET date_order = '2026-03-10 10:00:00', \
         create_date = '2026-02-20 10:00:00' WHERE order_id = $1",
    ] {
        tx.execute(sql, &[&order]).await.unwrap();
    }
    tx.invalidate_all().await.unwrap();
}

async fn purchase_order(
    tx: &mut Transaction,
    company: i64,
    vendor: i64,
    product: i64,
    qty: &str,
    planned: &str,
) -> i64 {
    create(
        tx,
        company,
        "purchase.order",
        RawVals::new()
            .set_cell("partner_id", Cell::Id(vendor))
            .set_cell("company_id", Cell::Id(company))
            .set_cell("date_order", at("2026-03-10 09:00:00"))
            .set_commands(
                "order_line",
                [Command::create(
                    RawVals::new()
                        .set_cell("product_id", Cell::Id(product))
                        .set_cell("name", Cell::Str("Bolt".into()))
                        .set_cell("product_qty", Cell::Decimal(dec(qty)))
                        .set_cell("price_unit", Cell::Decimal(dec("10")))
                        .set_cell("date_planned", at(planned)),
                )],
            ),
    )
    .await
}

async fn purchase_transition(tx: &mut Transaction, company: i64, order: i64, method: &'static str) {
    tx.env()
        .with_company(company)
        .unwrap()
        .records("purchase.order")
        .unwrap()
        .browse([order])
        .unwrap()
        .call::<(), ()>(tx, method, ())
        .await
        .unwrap();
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
    create(
        &mut tx,
        company,
        "res.users",
        RawVals::new()
            .set_cell("name", Cell::Str("Report administrator".into()))
            .set_cell("login", Cell::Str("report-admin".into()))
            .set_cell("company_id", Cell::Id(company))
            .set_commands("company_ids", [Command::set([id(company)])])
            .set_commands("group_ids", [Command::set([id(system), id(internal)])]),
    )
    .await;
    let seller = user(
        &mut tx,
        company,
        "report-seller",
        ("sales_team", "group_sale_salesman"),
    )
    .await;
    let other = user(
        &mut tx,
        company,
        "report-other-seller",
        ("sales_team", "group_sale_salesman"),
    )
    .await;
    let buyer = user(
        &mut tx,
        company,
        "report-buyer",
        ("purchase", "group_purchase_user"),
    )
    .await;
    let partner = |name: &str| RawVals::new().set_cell("name", Cell::Str(name.into()));
    let azure = create(&mut tx, company, "res.partner", partner("Azure")).await;
    let birch = create(&mut tx, company, "res.partner", partner("Birch")).await;
    let vendor = create(&mut tx, company, "res.partner", partner("Cedar Supply")).await;
    let desk = create(
        &mut tx,
        company,
        "product.product",
        partner("Report Desk").set_cell("standard_price", Cell::Decimal(dec("60"))),
    )
    .await;
    let bolt = create(&mut tx, company, "product.product", partner("Report Bolt")).await;

    let o_own = sale_order(&mut tx, company, azure, Some(seller), desk, "2").await;
    let o_none = sale_order(&mut tx, company, azure, None, desk, "3").await;
    let o_other = sale_order(&mut tx, company, birch, Some(other), desk, "5").await;
    for order in [o_own, o_none, o_other] {
        confirm_sale(&mut tx, company, order).await;
    }
    let o_quote = sale_order(&mut tx, company, azure, Some(seller), desk, "7").await;

    let po_late = purchase_order(&mut tx, company, vendor, bolt, "5", "2026-03-05 08:00:00").await;
    purchase_transition(&mut tx, company, po_late, "button_confirm").await;
    let po_future =
        purchase_order(&mut tx, company, vendor, bolt, "3", "2099-01-01 08:00:00").await;
    purchase_transition(&mut tx, company, po_future, "button_confirm").await;
    let po_cancel =
        purchase_order(&mut tx, company, vendor, bolt, "7", "2026-03-20 08:00:00").await;
    purchase_transition(&mut tx, company, po_cancel, "button_cancel").await;
    // a request for quotation stays a draft
    let po_draft =
        purchase_order(&mut tx, company, vendor, bolt, "11", "2026-03-20 08:00:00").await;

    let sales = xmlid(&mut tx, "sale", "report_sales_ledger").await;
    let sales_by_product = xmlid(&mut tx, "sale", "report_sales_by_product").await;
    let purchases = xmlid(&mut tx, "purchase", "report_purchase_ledger").await;
    let purchases_by_product = xmlid(&mut tx, "purchase", "report_purchase_by_product").await;
    tx.commit().await.unwrap();
    drop(tx);
    let orm = policy_orm(&db, &installed).await;
    Fixture {
        db,
        orm,
        installed,
        company,
        seller,
        buyer,
        azure,
        birch,
        desk,
        o_own,
        o_none,
        o_other,
        o_quote,
        vendor,
        bolt,
        po_late,
        po_future,
        po_draft,
        sales,
        sales_by_product,
        purchases,
        purchases_by_product,
    }
}

async fn as_user(f: &Fixture, user: i64) -> (Transaction, Env) {
    let tx = f.orm.begin(UserId::new(user).unwrap()).await.unwrap();
    let env = tx.env().with_company(f.company).unwrap();
    (tx, env)
}

async fn options(f: &Fixture, env: &Env, tx: &mut Transaction, report: i64) -> Json {
    let input = json!({"report": report, "companies": [f.company], "unfold_all": true,
        "date": {"preset": "custom", "from": "2026-03-01", "to": "2026-03-31"}});
    runtime::report_options(env, tx, report, &input)
        .await
        .unwrap()["options"]
        .clone()
}

fn column(options: &Json, label: &str) -> usize {
    options["columns"]
        .as_array()
        .unwrap()
        .iter()
        .position(|c| c["label"] == label)
        .unwrap_or_else(|| panic!("no column {label}"))
}

fn has_column(options: &Json, label: &str) -> bool {
    options["columns"]
        .as_array()
        .unwrap()
        .iter()
        .any(|c| c["label"] == label)
}

fn amount(line: &Json, column: usize) -> Decimal {
    dec(line["cells"][column]["value"].as_str().unwrap())
}

fn lines(answer: &Json) -> Vec<Json> {
    answer["lines"].as_array().unwrap().clone()
}

fn ends_with(lines: &[Json], suffix: &str) -> Option<Json> {
    lines
        .iter()
        .find(|l| l["id"].as_str().unwrap().ends_with(suffix))
        .cloned()
}

fn order_suffix(model: &str, order: i64) -> String {
    format!("group:order_id~{model}~{order}")
}

fn partner_suffix(partner: i64) -> String {
    format!("group:partner_id~res.partner~{partner}")
}

/// The group of `product` in a report by product, under the line `section` of "Sales by Product".
fn product_suffix(section: &str, product: i64) -> String {
    format!("|line:{section}~~|group:product_id~product.product~{product}")
}

/// The lines of `report` in March 2026, with its options.
async fn march(f: &Fixture, env: &Env, tx: &mut Transaction, report: i64) -> (Json, Vec<Json>) {
    let opts = options(f, env, tx, report).await;
    let rows = lines(&runtime::report_lines(env, tx, &opts).await.unwrap());
    (opts, rows)
}

fn refused(result: erp_fields::Result<Json>, message: &str) {
    let error = result.expect_err(message);
    assert!(
        error.message().contains(message),
        "expected {message:?} in {:?}",
        error.message()
    );
}

/// Field `field` of `ids`, summed, read with the framework's rights.
async fn orm_sum(tx: &mut Transaction, model: &str, ids: &[i64], field: &str) -> Decimal {
    let rows = tx
        .env()
        .records(model)
        .unwrap()
        .browse(ids.iter().copied())
        .unwrap()
        .read_with(tx, &[field], Load::Raw)
        .await
        .unwrap();
    rows.iter()
        .map(|r| match r[field] {
            Value::Decimal(n) => n,
            ref other => panic!("{field} is {other:?}"),
        })
        .sum()
}

async fn domain_ids(env: &Env, tx: &mut Transaction, model: &str, domain: &Json) -> Vec<i64> {
    let mut ids = env
        .records(model)
        .unwrap()
        .search(tx, &Domain::from_json(domain).unwrap())
        .await
        .unwrap()
        .ids();
    ids.sort_unstable();
    ids
}

/// The own-documents salesman: his and the unassigned confirmed orders, in the lines, the expansion
/// and the drill-downs; another seller's order and customer and his own quotation stay out.
#[test]
fn the_own_documents_salesman_reads_own_and_unassigned_orders_only() {
    run(async {
        let f = setup().await;
        let (expected_total, expected_margin) = {
            let mut tx = f.orm.begin(SUPERUSER_ID).await.unwrap();
            let visible = [f.o_own, f.o_none];
            let sums = (
                orm_sum(&mut tx, "sale.order", &visible, "amount_total").await,
                orm_sum(&mut tx, "sale.order", &visible, "margin").await,
            );
            tx.rollback().await.unwrap();
            sums
        };
        let (mut tx, env) = as_user(&f, f.seller).await;
        let opts = options(&f, &env, &mut tx, f.sales).await;
        let answer = runtime::report_lines(&env, &mut tx, &opts).await.unwrap();
        let rows = lines(&answer);
        let (total, margin, qty) = (
            column(&opts, "total"),
            column(&opts, "margin"),
            column(&opts, "qty"),
        );
        assert!(ends_with(&rows, &partner_suffix(f.birch)).is_none());
        assert!(ends_with(&rows, &order_suffix("sale.order", f.o_other)).is_none());
        assert!(ends_with(&rows, &order_suffix("sale.order", f.o_quote)).is_none());
        for order in [f.o_own, f.o_none] {
            assert!(ends_with(&rows, &order_suffix("sale.order", order)).is_some());
        }
        let grand = rows.last().unwrap();
        assert_eq!(grand["kind"], "total");
        assert_eq!(amount(grand, total), expected_total);
        assert_eq!(amount(grand, margin), expected_margin);
        assert_eq!(amount(grand, qty), dec("5"));

        let azure = ends_with(&rows, &partner_suffix(f.azure)).unwrap();
        let azure_id = azure["id"].as_str().unwrap();
        let children = lines(
            &runtime::report_expand(&env, &mut tx, &opts, azure_id, 0)
                .await
                .unwrap(),
        );
        assert_eq!(children.len(), 2);
        // a forged line of another seller's customer expands to nothing of his
        let birch_id = azure_id.replace(&partner_suffix(f.azure), &partner_suffix(f.birch));
        let birch = runtime::report_expand(&env, &mut tx, &opts, &birch_id, 0)
            .await
            .unwrap();
        assert!(lines(&birch).is_empty());
        // the drill of a cell lists exactly the orders behind it
        let action = runtime::report_drill(&env, &mut tx, &opts, azure_id, &json!({"cell": total}))
            .await
            .unwrap();
        assert_eq!(
            domain_ids(&env, &mut tx, "sale.order", &action["domain"]).await,
            {
                let mut ids = vec![f.o_own, f.o_none];
                ids.sort_unstable();
                ids
            }
        );
        let forged = format!("{birch_id}|{}", order_suffix("sale.order", f.o_other));
        refused(
            runtime::report_drill(&env, &mut tx, &opts, &forged, &json!({"item": "open"})).await,
            "This order is not in the Sales Report scope.",
        );
        tx.rollback().await.unwrap();
        drop(tx);
        f.db.cleanup().await.unwrap();
    });
}

#[test]
fn unfolding_a_legacy_order_without_margin_agrees_with_the_customer_total() {
    run(async {
        let f = setup().await;
        let mut tx = f.installed.begin(SUPERUSER_ID).await.unwrap();
        tx.execute(
            "UPDATE sale_order SET margin = NULL WHERE id = $1",
            &[&f.o_own],
        )
        .await
        .unwrap();
        tx.commit().await.unwrap();
        drop(tx);

        let (mut tx, env) = as_user(&f, f.seller).await;
        let opts = options(&f, &env, &mut tx, f.sales).await;
        let rows = lines(&runtime::report_lines(&env, &mut tx, &opts).await.unwrap());
        let customer = ends_with(&rows, &partner_suffix(f.azure)).unwrap();
        let margin = column(&opts, "margin");
        let missing = ends_with(&rows, &order_suffix("sale.order", f.o_own)).unwrap();
        let priced = ends_with(&rows, &order_suffix("sale.order", f.o_none)).unwrap();
        assert_eq!(amount(&missing, margin), Decimal::ZERO);
        assert!(amount(&priced, margin) > Decimal::ZERO);
        assert_eq!(amount(&customer, margin), amount(&priced, margin));
        assert_eq!(
            amount(rows.last().unwrap(), margin),
            amount(&priced, margin)
        );
        tx.rollback().await.unwrap();
        drop(tx);
        f.db.cleanup().await.unwrap();
    });
}

/// A margin column of a group the caller is not in does not exist for him: no header, no values.
#[test]
fn margin_columns_follow_their_group() {
    run(async {
        let f = setup().await;
        let mut tx = f.orm.begin(SUPERUSER_ID).await.unwrap();
        tx.execute(
            "UPDATE reporting_report_column SET groups = 'sales_team.group_sale_manager' \
             WHERE report_id = $1 AND label IN ('margin', 'margin_pct')",
            &[&f.sales],
        )
        .await
        .unwrap();
        tx.commit().await.unwrap();
        drop(tx);
        let (mut tx, env) = as_user(&f, f.seller).await;
        let opts = options(&f, &env, &mut tx, f.sales).await;
        assert!(!has_column(&opts, "margin") && !has_column(&opts, "margin_pct"));
        let answer = runtime::report_lines(&env, &mut tx, &opts).await.unwrap();
        let width = opts["columns"].as_array().unwrap().len();
        for line in lines(&answer) {
            assert_eq!(line["cells"].as_array().unwrap().len(), width);
        }
        tx.rollback().await.unwrap();
        drop(tx);
        f.db.cleanup().await.unwrap();
    });
}

/// Both providers reconcile mixed-currency detail rows to partner and grand totals, and the reports
/// by product add the same amounts.
#[test]
fn sales_and_purchase_convert_foreign_orders_at_their_recorded_rates() {
    run(async {
        let f = setup().await;
        let mut tx = f.installed.begin(SUPERUSER_ID).await.unwrap();
        let foreign = tx
            .query(
                "SELECT c.id::int8 FROM res_currency c, res_company k \
                 WHERE k.id = $1 AND c.id <> k.currency_id ORDER BY c.id LIMIT 1",
                &[&f.company],
            )
            .await
            .unwrap();
        let foreign: i64 = foreign.first().expect("a second currency").get(0);
        tx.execute(
            "UPDATE sale_order SET currency_id=$1, currency_rate=0.80 WHERE id=$2",
            &[&foreign, &f.o_own],
        )
        .await
        .unwrap();
        tx.env()
            .records("sale.order")
            .unwrap()
            .browse([f.o_own])
            .unwrap()
            .modified_external(&mut tx, &["currency_rate"])
            .await
            .unwrap();
        let order = tx
            .env()
            .records("sale.order")
            .unwrap()
            .browse([f.o_own])
            .unwrap();
        let line = order.related(&mut tx, "order_line").await.unwrap();
        assert_eq!(
            line.cell(&mut tx, "purchase_price").await.unwrap(),
            Cell::Decimal(dec("48"))
        );
        let dated_rate = create(
            &mut tx,
            f.company,
            "res.currency.rate",
            RawVals::new()
                .set_cell(
                    "name",
                    Cell::Date(erp_fields::Date::from_ymd(2026, 3, 9).unwrap()),
                )
                .set_cell("company_id", Cell::Id(f.company))
                .set_cell("currency_id", Cell::Id(foreign))
                .set_cell("rate", Cell::Decimal(dec("0.80"))),
        )
        .await;
        let env = tx.env().with_company(f.company).unwrap();
        let rfq = env
            .records("purchase.order")
            .unwrap()
            .browse([f.po_draft])
            .unwrap();
        rfq.write(
            &mut tx,
            RawVals::new().set_cell("currency_id", Cell::Id(foreign)),
        )
        .await
        .unwrap();
        purchase_transition(&mut tx, f.company, f.po_draft, "button_confirm").await;
        assert_eq!(
            rfq.cell(&mut tx, "currency_rate").await.unwrap(),
            Cell::Decimal(dec("0.80"))
        );
        env.records("res.currency.rate")
            .unwrap()
            .browse([dated_rate])
            .unwrap()
            .write(
                &mut tx,
                RawVals::new().set_cell("rate", Cell::Decimal(dec("0.50"))),
            )
            .await
            .unwrap();
        tx.commit().await.unwrap();
        drop(tx);

        let (mut tx, env) = as_user(&f, f.seller).await;
        let opts = options(&f, &env, &mut tx, f.sales).await;
        let top = lines(&runtime::report_lines(&env, &mut tx, &opts).await.unwrap());
        let customer = ends_with(&top, &partner_suffix(f.azure)).unwrap();
        let detail = lines(
            &runtime::report_expand(&env, &mut tx, &opts, customer["id"].as_str().unwrap(), 0)
                .await
                .unwrap(),
        );
        let fx = ends_with(&detail, &order_suffix("sale.order", f.o_own)).unwrap();
        let (product_opts, products) = march(&f, &env, &mut tx, f.sales_by_product).await;
        let desk = ends_with(&products, &product_suffix("CONFIRMED", f.desk)).unwrap();
        // The two desks cost 60 each in company currency, hence 48 each in the order.
        // Sales of 200 and margin of 104 at 0.80, next to 300 and 120 in company currency.
        for (col, expected) in [("untaxed", "550"), ("margin", "250")] {
            assert_eq!(amount(&desk, column(&product_opts, col)), dec(expected));
            assert_eq!(
                amount(top.last().unwrap(), column(&opts, col)),
                dec(expected)
            );
        }
        for (col, field) in [
            ("untaxed", "amount_untaxed"),
            ("total", "amount_total"),
            ("margin", "margin"),
        ] {
            let index = column(&opts, col);
            let converted =
                (orm_sum(&mut tx, "sale.order", &[f.o_own], field).await / dec("0.80")).round_dp(2);
            let domestic = orm_sum(&mut tx, "sale.order", &[f.o_none], field).await;
            assert_eq!(amount(&fx, index), converted);
            assert_eq!(amount(&customer, index), domestic + converted);
            assert_eq!(amount(top.last().unwrap(), index), domestic + converted);
        }
        tx.rollback().await.unwrap();
        drop(tx);
        let (mut tx, env) = as_user(&f, f.buyer).await;
        let opts = options(&f, &env, &mut tx, f.purchases).await;
        let top = lines(&runtime::report_lines(&env, &mut tx, &opts).await.unwrap());
        let vendor = ends_with(&top, &partner_suffix(f.vendor)).unwrap();
        let detail = lines(
            &runtime::report_expand(&env, &mut tx, &opts, vendor["id"].as_str().unwrap(), 0)
                .await
                .unwrap(),
        );
        let fx = ends_with(&detail, &order_suffix("purchase.order", f.po_draft)).unwrap();
        let (product_opts, products) = march(&f, &env, &mut tx, f.purchases_by_product).await;
        let bolt = ends_with(&products, &product_suffix("PRODUCTS", f.bolt)).unwrap();
        // 110 at 0.80, next to 80 in the company currency
        assert_eq!(
            amount(&bolt, column(&product_opts, "untaxed")),
            dec("217.50")
        );
        assert_eq!(
            amount(top.last().unwrap(), column(&opts, "untaxed")),
            dec("217.50")
        );
        for (col, field) in [("untaxed", "amount_untaxed"), ("total", "amount_total")] {
            let index = column(&opts, col);
            let converted = (orm_sum(&mut tx, "purchase.order", &[f.po_draft], field).await
                / dec("0.80"))
            .round_dp(2);
            let domestic =
                orm_sum(&mut tx, "purchase.order", &[f.po_late, f.po_future], field).await;
            assert_eq!(amount(&fx, index), converted);
            assert!(converted > Decimal::ZERO);
            assert_eq!(amount(&vendor, index), domestic + converted);
            assert_eq!(amount(top.last().unwrap(), index), domestic + converted);
        }
        tx.rollback().await.unwrap();
        f.db.cleanup().await.unwrap();
    });
}

/// A company currency of small value, such as the rupiah, has rates with many digits: the report
/// converts an order at the whole rate.
#[test]
fn an_order_is_reported_at_every_digit_of_its_exchange_rate() {
    run(async {
        let f = setup().await;
        let mut tx = f.installed.begin(SUPERUSER_ID).await.unwrap();
        let foreign = tx
            .query(
                "SELECT c.id::int8 FROM res_currency c, res_company k \
                 WHERE k.id = $1 AND c.id <> k.currency_id ORDER BY c.id LIMIT 1",
                &[&f.company],
            )
            .await
            .unwrap();
        let foreign: i64 = foreign.first().expect("a second currency").get(0);
        // 16,300 to one
        create(
            &mut tx,
            f.company,
            "res.currency.rate",
            RawVals::new()
                .set_cell(
                    "name",
                    Cell::Date(erp_fields::Date::from_ymd(2026, 3, 9).unwrap()),
                )
                .set_cell("company_id", Cell::Id(f.company))
                .set_cell("currency_id", Cell::Id(foreign))
                .set_cell("rate", Cell::Decimal(dec("0.00006134969325"))),
        )
        .await;
        tx.execute(
            "UPDATE sale_order SET currency_id = $1 WHERE id = $2",
            &[&foreign, &f.o_own],
        )
        .await
        .unwrap();
        // Recompute the rate for the order day in the new currency. The external change
        // notification accepts scalar fields only.
        tx.invalidate_model("sale.order", Some(&["currency_id"]))
            .await
            .unwrap();
        let env = tx.env().with_company(f.company).unwrap();
        let orders = env.records("sale.order").unwrap();
        let order = orders.browse([f.o_own]).unwrap();
        order
            .modified_external(&mut tx, &["date_order"])
            .await
            .unwrap();
        assert_eq!(
            order.cell(&mut tx, "currency_rate").await.unwrap(),
            Cell::Decimal(dec("0.000061349693"))
        );
        tx.commit().await.unwrap();
        drop(tx);

        let (mut tx, env) = as_user(&f, f.seller).await;
        let opts = options(&f, &env, &mut tx, f.sales).await;
        let top = lines(&runtime::report_lines(&env, &mut tx, &opts).await.unwrap());
        let customer = ends_with(&top, &partner_suffix(f.azure)).unwrap();
        let detail = lines(
            &runtime::report_expand(&env, &mut tx, &opts, customer["id"].as_str().unwrap(), 0)
                .await
                .unwrap(),
        );
        let row = ends_with(&detail, &order_suffix("sale.order", f.o_own)).unwrap();
        let untaxed = orm_sum(&mut tx, "sale.order", &[f.o_own], "amount_untaxed").await;
        let reported = amount(&row, column(&opts, "untaxed"));
        // less than one unit of the company currency away in 16,300,000
        let exact = untaxed * dec("16300");
        assert!(exact >= dec("1630000"), "{exact}");
        assert!(
            (reported - exact).abs() < Decimal::ONE,
            "{reported} {exact}"
        );
        tx.rollback().await.unwrap();
        drop(tx);
        f.db.cleanup().await.unwrap();
    });
}

/// Unknown options, malformed or foreign line ids, unknown caret items and cells are refused.
#[test]
fn unknown_options_lines_and_targets_are_refused() {
    run(async {
        let f = setup().await;
        let (mut tx, env) = as_user(&f, f.seller).await;
        let opts = options(&f, &env, &mut tx, f.sales).await;
        let mut bad = opts.clone();
        bad["provider"] = json!({"currency": "USD"});
        refused(
            runtime::report_lines(&env, &mut tx, &bad).await,
            "The Sales Report has no option currency.",
        );
        let rows = lines(&runtime::report_lines(&env, &mut tx, &opts).await.unwrap());
        let azure = ends_with(&rows, &partner_suffix(f.azure)).unwrap();
        let azure_id = azure["id"].as_str().unwrap().to_owned();
        let malformed =
            azure_id.replace(&partner_suffix(f.azure), "group:partner_id~res.partner~x1");
        refused(
            runtime::report_expand(&env, &mut tx, &opts, &malformed, 0).await,
            "This is not a Sales Report line.",
        );
        let wrong_model = azure_id.replace("res.partner", "res.users");
        refused(
            runtime::report_drill(&env, &mut tx, &opts, &wrong_model, &json!({"item": "open"}))
                .await,
            "This is not a Sales Report line.",
        );
        let foreign = azure_id.replace(
            &format!("root~reporting.report~{}", f.sales),
            &format!("root~reporting.report~{}", f.purchases),
        );
        refused(
            runtime::report_expand(&env, &mut tx, &opts, &foreign, 0).await,
            "This line is not part of this Sales Report.",
        );
        refused(
            runtime::report_drill(&env, &mut tx, &opts, &azure_id, &json!({"item": "delete"}))
                .await,
            "This Sales Report line has no action delete.",
        );
        let width = opts["columns"].as_array().unwrap().len();
        refused(
            runtime::report_drill(&env, &mut tx, &opts, &azure_id, &json!({"cell": width})).await,
            "The Sales Report has no such column.",
        );
        refused(
            runtime::report_drill(
                &env,
                &mut tx,
                &opts,
                &azure_id,
                &json!({"cell": column(&opts, "status")}),
            )
            .await,
            "This Sales Report cell has no amount to drill.",
        );
        let total = rows.last().unwrap()["id"].as_str().unwrap().to_owned();
        refused(
            runtime::report_drill(&env, &mut tx, &opts, &total, &json!({"item": "open"})).await,
            "This is not a Sales Report line.",
        );
        tx.rollback().await.unwrap();
        drop(tx);
        f.db.cleanup().await.unwrap();
    });
}

/// With ten orders per page (the smallest page the settings allow), a customer with twelve
/// visible orders gets a first page that ends with a load-more line naming the next offset, and
/// that offset gives the remaining orders.
#[test]
fn orders_of_a_customer_are_paged() {
    run(async {
        let f = setup().await;
        let mut tx = erp_testkit::begin_audited_fixture(&f.installed, SUPERUSER_ID)
            .await
            .unwrap();
        for _ in 0..10 {
            let order = sale_order(&mut tx, f.company, f.azure, None, f.bolt, "1").await;
            confirm_sale(&mut tx, f.company, order).await;
        }
        tx.execute(
            "UPDATE reporting_report SET load_more_limit = 10 WHERE id = $1",
            &[&f.sales],
        )
        .await
        .unwrap();
        tx.commit().await.unwrap();
        drop(tx);
        let (mut tx, env) = as_user(&f, f.seller).await;
        let visible = domain_ids(
            &env,
            &mut tx,
            "sale.order",
            &json!([["partner_id", "=", f.azure], ["state", "=", "sale"]]),
        )
        .await;
        assert_eq!(visible.len(), 12);
        let opts = options(&f, &env, &mut tx, f.sales).await;
        let rows = lines(&runtime::report_lines(&env, &mut tx, &opts).await.unwrap());
        let azure_id = ends_with(&rows, &partner_suffix(f.azure)).unwrap()["id"]
            .as_str()
            .unwrap()
            .to_owned();
        let first = lines(
            &runtime::report_expand(&env, &mut tx, &opts, &azure_id, 0)
                .await
                .unwrap(),
        );
        let more = first.iter().find(|l| l["kind"] == "more").unwrap();
        assert_eq!(more["remaining"], 2);
        let next = more["next_offset"].as_i64().unwrap();
        let second = lines(
            &runtime::report_expand(&env, &mut tx, &opts, &azure_id, next)
                .await
                .unwrap(),
        );
        assert!(second.iter().all(|l| l["kind"] != "more"));
        let order_of = |l: &Json| -> i64 {
            l["id"]
                .as_str()
                .unwrap()
                .rsplit('~')
                .next()
                .unwrap()
                .parse()
                .unwrap()
        };
        let page = |ls: &[Json]| -> Vec<i64> {
            ls.iter()
                .filter(|l| l["kind"] == "detail")
                .map(order_of)
                .collect()
        };
        assert_eq!(page(&first).len(), 10);
        assert_eq!(page(&second).len(), 2);
        let mut seen: Vec<i64> = page(&first).into_iter().chain(page(&second)).collect();
        seen.sort_unstable();
        assert_eq!(seen, visible);
        // the first answer already holds the first page and its load-more line
        assert!(rows.iter().any(|l| l["id"] == more["id"]));
        tx.rollback().await.unwrap();
        drop(tx);
        f.db.cleanup().await.unwrap();
    });
}

/// The Purchase Report and "Purchases by Product" count the same confirmed orders: the cancelled
/// order and the request for quotation are in neither.
#[test]
fn purchase_reports_agree_on_confirmed_orders() {
    run(async {
        let f = setup().await;
        let expected = {
            let mut tx = f.orm.begin(SUPERUSER_ID).await.unwrap();
            let lines = domain_ids(
                &tx.env(),
                &mut tx,
                "purchase.order.line",
                &json!([["order_id", "in", [f.po_late, f.po_future]]]),
            )
            .await;
            let sum = orm_sum(&mut tx, "purchase.order.line", &lines, "product_qty").await;
            tx.rollback().await.unwrap();
            sum
        };
        let (mut tx, env) = as_user(&f, f.buyer).await;
        let opts = options(&f, &env, &mut tx, f.purchases).await;
        let rows = lines(&runtime::report_lines(&env, &mut tx, &opts).await.unwrap());
        let vendor = ends_with(&rows, &partner_suffix(f.vendor)).unwrap();
        assert_eq!(amount(&vendor, column(&opts, "ordered")), expected);

        let by_product = options(&f, &env, &mut tx, f.purchases_by_product).await;
        let product_rows = lines(
            &runtime::report_lines(&env, &mut tx, &by_product)
                .await
                .unwrap(),
        );
        let bolt = product_rows
            .iter()
            .find(|l| {
                let id = l["id"].as_str().unwrap();
                id.ends_with(&format!("group:product_id~product.product~{}", f.bolt))
            })
            .unwrap();
        assert_eq!(amount(bolt, column(&by_product, "ordered")), expected);
        tx.rollback().await.unwrap();
        drop(tx);
        f.db.cleanup().await.unwrap();
    });
}

/// An order placed on the last evening of February in UTC is one of March for a buyer in Jakarta:
/// both purchase reports count it in the month of the reader.
#[test]
fn purchase_reports_count_an_order_on_the_day_of_the_reader() {
    run(async {
        let f = setup().await;
        // the request for 11, placed on that evening and then confirmed
        let mut tx = erp_testkit::begin_audited_fixture(&f.orm, SUPERUSER_ID)
            .await
            .unwrap();
        tx.env()
            .records("purchase.order")
            .unwrap()
            .browse([f.po_draft])
            .unwrap()
            .write(
                &mut tx,
                RawVals::new().set_cell("date_order", at("2026-02-28 23:30:00")),
            )
            .await
            .unwrap();
        purchase_transition(&mut tx, f.company, f.po_draft, "button_confirm").await;
        tx.commit().await.unwrap();
        let (mut tx, env) = as_user(&f, f.buyer).await;
        // the orders of 10 March ordered 8
        for (zone, february, march) in [("UTC", "11", "8"), ("Asia/Jakarta", "0", "19")] {
            let env = env.with_context([("tz", Value::Str(zone.into()))]);
            for (report, line) in [
                (f.purchases, partner_suffix(f.vendor)),
                (
                    f.purchases_by_product,
                    format!("group:product_id~product.product~{}", f.bolt),
                ),
            ] {
                for (from, to, ordered) in [
                    ("2026-02-01", "2026-02-28", february),
                    ("2026-03-01", "2026-03-31", march),
                ] {
                    let mut opts = options(&f, &env, &mut tx, report).await;
                    opts["date"] = json!({"mode":"range","preset":"custom","from":from,"to":to});
                    let answer = runtime::report_lines(&env, &mut tx, &opts).await.unwrap();
                    let column = column(&opts, "ordered");
                    let counted = ends_with(&lines(&answer), &line)
                        .map_or(Decimal::ZERO, |line| amount(&line, column));
                    assert_eq!(counted, dec(ordered), "{report} {zone} {from}");
                }
            }
        }
        tx.rollback().await.unwrap();
        drop(tx);
        f.db.cleanup().await.unwrap();
    });
}

/// An expected arrival before today with goods still to receive carries the danger tone; one in
/// the future does not.
#[test]
fn a_late_arrival_is_marked_danger() {
    run(async {
        let f = setup().await;
        let (mut tx, env) = as_user(&f, f.buyer).await;
        let opts = options(&f, &env, &mut tx, f.purchases).await;
        let rows = lines(&runtime::report_lines(&env, &mut tx, &opts).await.unwrap());
        let planned = column(&opts, "date_planned");
        let late = ends_with(&rows, &order_suffix("purchase.order", f.po_late)).unwrap();
        let future = ends_with(&rows, &order_suffix("purchase.order", f.po_future)).unwrap();
        assert_eq!(late["cells"][planned]["tone"], "danger");
        assert!(future["cells"][planned].get("tone").is_none());
        tx.rollback().await.unwrap();
        drop(tx);
        f.db.cleanup().await.unwrap();
    });
}

/// "Sales by Product" counts an order in the month of its order date, like the Sales Report, not in
/// the month its lines were typed, and keeps quotations on their own line.
#[test]
fn sales_by_product_counts_an_order_on_its_order_date() {
    run(async {
        let f = setup().await;
        let (mut tx, env) = as_user(&f, f.seller).await;
        let (ledger_opts, ledger) = march(&f, &env, &mut tx, f.sales).await;
        let (opts, rows) = march(&f, &env, &mut tx, f.sales_by_product).await;
        for (section, expected) in [
            (
                "CONFIRMED",
                [("qty", "5"), ("untaxed", "500"), ("margin", "200")],
            ),
            (
                "QUOTATIONS",
                [("qty", "7"), ("untaxed", "700"), ("margin", "280")],
            ),
        ] {
            let desk = ends_with(&rows, &product_suffix(section, f.desk)).unwrap();
            for (label, value) in expected {
                assert_eq!(
                    amount(&desk, column(&opts, label)),
                    dec(value),
                    "{section} {label}"
                );
                if section == "CONFIRMED" {
                    let total = amount(ledger.last().unwrap(), column(&ledger_opts, label));
                    assert_eq!(total, dec(value), "Sales Report {label}");
                }
            }
        }
        let mut february = opts.clone();
        february["date"] = json!({"mode": "range", "preset": "custom",
            "from": "2026-02-01", "to": "2026-02-28"});
        let rows = lines(
            &runtime::report_lines(&env, &mut tx, &february)
                .await
                .unwrap(),
        );
        assert!(ends_with(&rows, &product_suffix("CONFIRMED", f.desk)).is_none());
        tx.rollback().await.unwrap();
        drop(tx);
        f.db.cleanup().await.unwrap();
    });
}

/// Quantities in cartons and in pieces add up in the unit of the product, in the reports by partner
/// and by product.
#[test]
fn quantities_in_several_units_add_up_in_the_unit_of_the_product() {
    run(async {
        let f = setup().await;
        let mut tx = erp_testkit::begin_audited_fixture(&f.installed, SUPERUSER_ID)
            .await
            .unwrap();
        let piece = xmlid(&mut tx, "uom", "product_uom_unit").await;
        let carton = create(
            &mut tx,
            f.company,
            "uom.uom",
            RawVals::new()
                .set_cell("name", Cell::Str("Carton of 24".into()))
                .set_cell("relative_uom_id", Cell::Id(piece))
                .set_cell("relative_factor", Cell::Decimal(dec("24"))),
        )
        .await;
        let internal = xmlid(&mut tx, "base", "group_user").await;
        let packaging = xmlid(&mut tx, "uom", "group_uom").await;
        for (model, record, field, linked) in [
            ("res.groups", internal, "implied_ids", packaging),
            ("product.product", f.bolt, "uom_ids", carton),
            ("product.product", f.desk, "uom_ids", carton),
        ] {
            tx.env()
                .records(model)
                .unwrap()
                .browse([record])
                .unwrap()
                .write(
                    &mut tx,
                    RawVals::new().set_commands(field, [Command::link(id(linked))]),
                )
                .await
                .unwrap();
        }
        let bought = |unit: i64, qty: &str, price: &str| {
            Command::create(
                RawVals::new()
                    .set_cell("product_id", Cell::Id(f.bolt))
                    .set_cell("name", Cell::Str("Bolt".into()))
                    .set_cell("uom_id", Cell::Id(unit))
                    .set_cell("product_qty", Cell::Decimal(dec(qty)))
                    .set_cell("price_unit", Cell::Decimal(dec(price)))
                    .set_cell("date_planned", at("2026-03-20 08:00:00")),
            )
        };
        let purchase = create(
            &mut tx,
            f.company,
            "purchase.order",
            RawVals::new()
                .set_cell("partner_id", Cell::Id(f.vendor))
                .set_cell("company_id", Cell::Id(f.company))
                .set_cell("date_order", at("2026-03-10 09:00:00"))
                .set_commands(
                    "order_line",
                    [bought(carton, "2", "240"), bought(piece, "10", "10")],
                ),
        )
        .await;
        purchase_transition(&mut tx, f.company, purchase, "button_confirm").await;
        // one carton has arrived and is billed
        let cartons = tx
            .env()
            .records("purchase.order.line")
            .unwrap()
            .search(
                &mut tx,
                &Domain::from_json(&json!([
                    ["order_id", "=", purchase],
                    ["uom_id", "=", carton]
                ]))
                .unwrap(),
            )
            .await
            .unwrap();
        // This fixture installs neither warehouse receipts nor their stock moves.
        // Seed the quantities supplied by the receipt and bill together.
        tx.flush().await.unwrap();
        tx.execute(
            "UPDATE purchase_order_line SET qty_received = 1, qty_invoiced = 1 WHERE id = $1",
            &[&cartons.ids()[0]],
        )
        .await
        .unwrap();
        cartons
            .modified_external(&mut tx, &["qty_received", "qty_invoiced"])
            .await
            .unwrap();

        let sold = |unit: i64, qty: &str| {
            Command::create(
                RawVals::new()
                    .set_cell("product_id", Cell::Id(f.desk))
                    .set_cell("product_uom_id", Cell::Id(unit))
                    .set_cell("product_uom_qty", Cell::Decimal(dec(qty)))
                    .set_cell("price_unit", Cell::Decimal(dec("100"))),
            )
        };
        let sale = create(
            &mut tx,
            f.company,
            "sale.order",
            RawVals::new()
                .set_cell("partner_id", Cell::Id(f.azure))
                .set_cell("company_id", Cell::Id(f.company))
                .set_cell("user_id", Cell::Id(f.seller))
                .set_commands("order_line", [sold(carton, "1"), sold(piece, "5")]),
        )
        .await;
        confirm_sale(&mut tx, f.company, sale).await;
        tx.commit().await.unwrap();
        drop(tx);

        // 48 + 10, next to the 8 of the other two orders
        let expected = [("ordered", "66"), ("received", "24"), ("billed", "24")];
        let (mut tx, env) = as_user(&f, f.buyer).await;
        for (report, line) in [
            (f.purchases, partner_suffix(f.vendor)),
            (f.purchases_by_product, product_suffix("PRODUCTS", f.bolt)),
        ] {
            let (opts, rows) = march(&f, &env, &mut tx, report).await;
            let row = ends_with(&rows, &line).unwrap();
            for (label, value) in expected {
                assert_eq!(amount(&row, column(&opts, label)), dec(value), "{label}");
            }
        }
        tx.rollback().await.unwrap();
        drop(tx);
        // 24 + 5, next to the 5 of the seller's other orders
        let (mut tx, env) = as_user(&f, f.seller).await;
        for (report, line) in [
            (f.sales, partner_suffix(f.azure)),
            (f.sales_by_product, product_suffix("CONFIRMED", f.desk)),
        ] {
            let (opts, rows) = march(&f, &env, &mut tx, report).await;
            let row = ends_with(&rows, &line).unwrap();
            assert_eq!(amount(&row, column(&opts, "qty")), dec("34"), "{line}");
        }
        let (opts, rows) = march(&f, &env, &mut tx, f.sales).await;
        let order = ends_with(&rows, &order_suffix("sale.order", sale)).unwrap();
        assert_eq!(amount(&order, column(&opts, "qty")), dec("29"));
        tx.rollback().await.unwrap();
        drop(tx);
        f.db.cleanup().await.unwrap();
    });
}

/// An order that waits for a manager is not bought yet: both purchase reports and the analysis
/// leave it out, like a request for quotation and a cancelled order.
#[test]
fn an_order_waiting_for_approval_is_not_in_the_purchase_reports() {
    use erp_addon_base::ir_config_setting::{read_values, write_values};
    use erp_addon_purchase::settings::{AMOUNT_SETTING, APPROVAL_SETTING};
    use erp_sdk::settings::SettingsScope;
    use erp_sdk::views::wire::WireId;
    run(async {
        let f = setup().await;
        let mut tx = erp_testkit::begin_audited_fixture(&f.installed, SUPERUSER_ID)
            .await
            .unwrap();
        let env = tx.env().with_company(f.company).unwrap();
        let scope = || SettingsScope::Company {
            company_id: WireId::try_from(u64::try_from(f.company).unwrap()).unwrap(),
        };
        let keys = vec![APPROVAL_SETTING.to_owned(), AMOUNT_SETTING.to_owned()];
        let read = read_values(&env, &mut tx, scope(), keys).await.unwrap();
        let revision = serde_json::to_value(&read).unwrap()["revision"]
            .as_str()
            .unwrap()
            .to_owned();
        write_values(
            &env,
            &mut tx,
            scope(),
            revision,
            vec![
                (APPROVAL_SETTING.to_owned(), Value::str("two_step")),
                (AMOUNT_SETTING.to_owned(), Value::Float(0.0)),
            ],
        )
        .await
        .unwrap();
        let action = xmlid(&mut tx, "purchase", "action_purchase_order_analysis").await;
        let analysis: String = tx
            .query("SELECT domain FROM ir_act_window WHERE id = $1", &[&action])
            .await
            .unwrap()[0]
            .get(0);
        tx.commit().await.unwrap();
        drop(tx);

        let (mut tx, env) = as_user(&f, f.buyer).await;
        purchase_transition(&mut tx, f.company, f.po_draft, "button_confirm").await;
        let waiting = env
            .records("purchase.order")
            .unwrap()
            .browse([f.po_draft])
            .unwrap();
        assert_eq!(
            waiting.cell(&mut tx, "state").await.unwrap(),
            Cell::Str("to approve".into())
        );
        for (report, line) in [
            (f.purchases, partner_suffix(f.vendor)),
            (f.purchases_by_product, product_suffix("PRODUCTS", f.bolt)),
        ] {
            let (opts, rows) = march(&f, &env, &mut tx, report).await;
            let row = ends_with(&rows, &line).unwrap();
            assert_eq!(amount(&row, column(&opts, "ordered")), dec("8"), "{line}");
            assert!(ends_with(&rows, &order_suffix("purchase.order", f.po_draft)).is_none());
        }
        let analysis: Json = serde_json::from_str(
            &analysis
                .replace('\'', "\"")
                .replace('(', "[")
                .replace(')', "]")
                .replace("False", "false"),
        )
        .unwrap();
        let bought = domain_ids(
            &env,
            &mut tx,
            "purchase.order.line",
            &json!([["order_id", "in", [f.po_late, f.po_future]]]),
        )
        .await;
        assert_eq!(
            domain_ids(&env, &mut tx, "purchase.order.line", &analysis).await,
            bought
        );
        tx.rollback().await.unwrap();
        drop(tx);
        f.db.cleanup().await.unwrap();
    });
}

/// The pivots and graphs open for the users who read them.
#[test]
fn the_analysis_views_open_with_amounts_in_the_company_currency() {
    run(async {
        let f = setup().await;
        for (user, module, model, view, measures) in [
            (
                f.seller,
                "sale",
                "sale.order.line",
                "view_sale_order_analysis",
                ["product_qty", "price_subtotal_cc", "margin_cc"].as_slice(),
            ),
            (
                f.buyer,
                "purchase",
                "purchase.order.line",
                "view_purchase_order_analysis",
                [
                    "product_uom_qty",
                    "product_qty_received",
                    "product_qty_invoiced",
                    "price_subtotal_cc",
                ]
                .as_slice(),
            ),
        ] {
            let (mut tx, env) = as_user(&f, user).await;
            let mut requests = Vec::new();
            for kind in ["pivot", "graph"] {
                let view = xmlid(&mut tx, module, &format!("{view}_{kind}")).await;
                requests.push(Value::list([Value::Int(view), Value::str(kind)]));
            }
            let views = erp_addon_web::metadata_test_support::test_get_views(
                &env,
                &mut tx,
                model,
                requests,
                32 * 1024 * 1024,
            )
            .await
            .unwrap();
            let text = serde_json::to_string(&views).unwrap();
            for measure in measures {
                assert!(
                    text.contains(&format!("\"{measure}\"")),
                    "{model} {measure}"
                );
            }
            tx.rollback().await.unwrap();
        }
        f.db.cleanup().await.unwrap();
    });
}

/// Databases that installed the reports by product before get the corrected definitions, and what an
/// administrator chose instead stays.
#[test]
fn an_upgrade_corrects_the_installed_reports_by_product() {
    type Definition = (String, Option<String>, Option<String>, Option<String>);
    async fn definitions(tx: &mut Transaction) -> Vec<Definition> {
        tx.query(
            "SELECT d.name, e.field, e.date_field, e.domain FROM reporting_report_expression e \
             JOIN ir_model_data d ON d.res_id = e.id AND d.model = 'reporting.report.expression' \
             WHERE (d.module = 'sale' AND d.name LIKE 'sale_prod_%') \
                OR (d.module = 'purchase' AND d.name LIKE 'pur_prod_%') ORDER BY d.name",
            &[],
        )
        .await
        .unwrap()
        .iter()
        .map(|row| (row.get(0), row.get(1), row.get(2), row.get(3)))
        .collect()
    }
    run(async {
        let f = setup().await;
        let mut tx = f.installed.begin(SUPERUSER_ID).await.unwrap();
        let mut expected = definitions(&mut tx).await;
        for sql in [
            "UPDATE reporting_report_expression SET date_field = 'create_date', \
                 field = CASE field WHEN 'product_qty' THEN 'product_uom_qty' \
                     WHEN 'price_subtotal_cc' THEN 'price_subtotal' WHEN 'margin_cc' THEN 'margin' END \
             WHERE model = 'sale.order.line'",
            "UPDATE reporting_report_expression SET \
                 domain = '[[\"product_id\",\"!=\",false],[\"state\",\"not in\",[\"draft\",\"sent\",\"cancel\"]]]', \
                 field = CASE field WHEN 'product_uom_qty' THEN 'product_qty' \
                     WHEN 'product_qty_received' THEN 'qty_received' \
                     WHEN 'product_qty_invoiced' THEN 'qty_invoiced' \
                     WHEN 'price_subtotal_cc' THEN 'price_subtotal' END \
             WHERE model = 'purchase.order.line'",
            "UPDATE reporting_report_expression e SET date_field = 'write_date' FROM ir_model_data d \
             WHERE d.res_id = e.id AND d.model = 'reporting.report.expression' \
               AND d.name = 'sale_prod_conf_qty'",
        ] {
            assert!(tx.execute(sql, &[]).await.unwrap() > 0);
        }
        let old = definitions(&mut tx).await;
        // every expression but the two formulas differs from the shipped one
        assert_eq!(
            old.iter().zip(&expected).filter(|(a, b)| a != b).count(),
            10
        );
        expected
            .iter_mut()
            .find(|row| row.0 == "sale_prod_conf_qty")
            .unwrap()
            .2 = Some("write_date".into());
        // an older database also has its margins calculated again, one of them of a foreign order
        for sql in [
            "UPDATE sale_order_line SET margin = 1, margin_cc = 1",
            "UPDATE sale_order o SET currency_rate = 0.80, currency_id = c.id \
             FROM res_company k, LATERAL (SELECT id FROM res_currency \
                 WHERE id <> k.currency_id ORDER BY id LIMIT 1) c \
             WHERE k.id = o.company_id AND o.id = (SELECT min(id) FROM sale_order)",
        ] {
            assert!(tx.execute(sql, &[]).await.unwrap() > 0);
        }
        for (addon, name, from) in [
            ("sale", "align_sales_by_product_margin", "1.10.0"),
            ("sale", "correct_sales_by_product", "1.23.2"),
            ("purchase", "correct_purchases_by_product", "1.22.0"),
        ] {
            let step = erp_modules::MIGRATIONS
                .iter()
                .find(|step| step.addon() == addon && step.name() == name)
                .unwrap();
            let from = erp_modules::migrations::parse_migration_folder_version(from).unwrap();
            for _ in 0..2 {
                (step.run())(&mut tx, &from).await.unwrap();
            }
        }
        assert_eq!(definitions(&mut tx).await, expected);
        for (order, margin) in [(f.o_own, "100"), (f.o_none, "120")] {
            let row = &tx
                .query(
                    "SELECT margin_cc FROM sale_order_line WHERE order_id = $1",
                    &[&order],
                )
                .await
                .unwrap()[0];
            assert_eq!(row.get::<_, Decimal>(0), dec(margin));
        }
        tx.rollback().await.unwrap();
        drop(tx);
        f.db.cleanup().await.unwrap();
    });
}
