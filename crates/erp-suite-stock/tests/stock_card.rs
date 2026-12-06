// SPDX-License-Identifier: MIT OR Apache-2.0
//! The Stock Card through the installed stack: quantities of one product over a period, opening and
//! closing by reconciliation with the quants, scopes, boundaries in the caller's timezone, paging,
//! company isolation and the wizard.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "integration assertions"
)]

use std::path::Path;
use std::str::FromStr;

use erp_addon_reporting::runtime;
use erp_fields::{Cell, Decimal, RecId};
use erp_modules::{AddonIndex, InitOptions, ModuleName, ModuleSystem};
use erp_orm::{Command, Context, Orm, RawVals, SUPERUSER_ID, Transaction, UserId};
use erp_testkit::{TemplateDb, TestDb};
use serde_json::{Value as Json, json};

/// `full` adds the accounting stack and the value bridge.
fn system_for_pool(pool: erp_testkit::deadpool_postgres::Pool, full: bool) -> ModuleSystem {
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
    let mut builder = ModuleSystem::builder(pool, index)
        .native_artifact_identities(identities)
        .view_types(erp_addon_web::view_type_contributions())
        .require_core_tables(erp_security::auth::core_tables())
        .require_core_tables(erp_addon_base::partner_hierarchy::core_tables())
        .require_sql_objects([&erp_addon_stock::schema_guards::MANIFEST])
        .code([
            &erp_addon_base::ADDON,
            &erp_addon_web::ADDON,
            &erp_addon_uom::ADDON,
            &erp_addon_product::ADDON,
            &erp_addon_barcodes::ADDON,
            &erp_addon_barcodes_gs1_nomenclature::ADDON,
            &erp_addon_reporting::ADDON,
            &erp_addon_stock::ADDON,
            &erp_addon_stock_card::ADDON,
        ]);
    if full {
        builder = builder
            .require_sql_objects([
                &erp_addon_account::reconcile::history_guard::MANIFEST,
                &erp_addon_stock_account::history_guards::MANIFEST,
            ])
            .require_sql_uninstall_guards([
                &erp_addon_account::reconcile::history_guard::UNINSTALL,
                &erp_addon_stock_account::uninstall_guard::MANIFEST,
            ])
            .code([
                &erp_addon_analytic::ADDON,
                &erp_addon_account::ADDON,
                &erp_addon_stock_account::ADDON,
                &erp_addon_stock_card_account::ADDON,
            ]);
    }
    builder.build().unwrap()
}

/// A large stack: a full install chain exceeds the default one.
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

async fn installed(full: bool) -> (TestDb, Orm) {
    let key = if full {
        "erp-suite-stock:stock-card:full:v1"
    } else {
        "erp-suite-stock:stock-card:v1"
    };
    let db = TemplateDb::clone_or_init(key, move |pool| async move {
        let system = system_for_pool(pool, full);
        let initialized = Box::pin(system.initialize(InitOptions::new()))
            .await
            .map_err(|e| e.to_string())?;
        if !initialized.post_commit.is_clean() {
            return Err(format!("initialize: {:?}", initialized.post_commit));
        }
        let modules = [ModuleName::new(if full {
            "stock_card_account"
        } else {
            "stock_card"
        })
        .unwrap()];
        let done =
            Box::pin(system.button_immediate_install(&system.system_env(Context::new()), &modules))
                .await
                .map_err(|e| e.to_string())?;
        if !done.post_commit.is_clean() {
            return Err(format!("install: {:?}", done.post_commit));
        }
        Ok::<(), String>(())
    })
    .await
    .unwrap();
    let loaded = Box::pin(system_for_pool(db.pool().clone(), full).load())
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

fn id(value: i64) -> RecId {
    RecId::from_real(value).unwrap()
}

fn dec(text: &str) -> Decimal {
    Decimal::from_str(text).unwrap()
}

fn text(value: &str) -> Cell {
    Cell::Str(value.into())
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

async fn create(tx: &mut Transaction, company: i64, model: &str, vals: RawVals) -> i64 {
    tx.env()
        .with_company(company)
        .unwrap()
        .records(model)
        .unwrap()
        .create(tx, vec![vals])
        .await
        .unwrap_or_else(|e| panic!("create {model}: {e:?}"))
        .ids()[0]
}

async fn user(
    tx: &mut Transaction,
    company: i64,
    companies: &[i64],
    (login, tz, group): (&str, &str, &str),
) -> i64 {
    let group = xmlid(tx, "stock", group).await;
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
            .set_cell("tz", text(tz))
            .set_cell("partner_id", Cell::Id(partner))
            .set_cell("company_id", Cell::Id(company))
            .set_commands(
                "company_ids",
                [Command::set(companies.iter().map(|c| id(*c)))],
            )
            .set_commands("group_ids", [Command::set([id(group)])]),
    )
    .await
}

/// Keep the base addon's last-administrator invariant while ordinary users are provisioned.
async fn ensure_admin(tx: &mut Transaction, company: i64) {
    let existing = tx
        .query(
            "SELECT u.id FROM res_users u JOIN res_groups_users_rel r ON r.uid = u.id \
             JOIN ir_model_data x ON x.res_id = r.gid AND x.model = 'res.groups' \
             WHERE u.active AND x.module = 'base' AND x.name = 'group_system' LIMIT 1",
            &[],
        )
        .await
        .unwrap();
    if !existing.is_empty() {
        return;
    }
    let groups = tx
        .query(
            "SELECT res_id FROM ir_model_data WHERE module = 'base' AND model = 'res.groups' \
             AND name IN ('group_system', 'group_user') ORDER BY res_id",
            &[],
        )
        .await
        .unwrap();
    let roles: Vec<RecId> = groups.iter().map(|r| id(r.get::<_, i64>(0))).collect();
    create(
        tx,
        company,
        "res.users",
        RawVals::new()
            .set_cell("name", text("Card test administrator"))
            .set_cell("login", text("card-test-admin"))
            .set_cell("company_id", Cell::Id(company))
            .set_commands("company_ids", [Command::link(id(company))])
            .set_commands("group_ids", [Command::set(roles)]),
    )
    .await;
}

async fn product(tx: &mut Transaction, company: i64, name: &str, categ: Option<i64>) -> i64 {
    let mut vals = RawVals::new()
        .set_cell("name", text(name))
        .set_cell("is_storable", Cell::Bool(true));
    if let Some(categ) = categ {
        vals = vals.set_cell("categ_id", Cell::Id(categ));
    }
    let template = create(tx, company, "product.template", vals).await;
    tx.query(
        "SELECT id::int8 FROM product_product WHERE product_tmpl_id = $1",
        &[&template],
    )
    .await
    .unwrap()[0]
        .get(0)
}

struct Fixture {
    /// Keeps the database alive.
    _db: TestDb,
    orm: Orm,
    company: i64,
    other_company: i64,
    /// A stock user of the main company (Jakarta time) and one of the other company.
    clerk: i64,
    /// A stock manager (Jakarta time) of the main company.
    manager: i64,
    outsider: i64,
    report: i64,
    wh1: i64,
    wh1_stock: i64,
    wh2_stock: i64,
    vendor: i64,
    /// The main product, the same product's second card, a product in a sub-category, a lot product.
    p: i64,
    q: i64,
    sub_product: i64,
    categ: i64,
    lotted: i64,
    lot_a: i64,
    lot_b: i64,
}

static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// Move `qty` of `product` from `src` to `dest` and make it done at `at` (UTC), through a transfer.
async fn done_move(
    orm: &Orm,
    f: &(i64, i64), // (company, picking type)
    product: i64,
    (src, dest): (i64, i64),
    qty: &str,
    at: &str,
    lot: Option<i64>,
) -> i64 {
    let (company, picking_type) = *f;
    // one transaction per move: the quant keys of a transaction lock in ascending order
    let mut tx = orm.begin(SUPERUSER_ID).await.unwrap();
    let tx = &mut tx;
    let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let picking = create(
        tx,
        company,
        "stock.picking",
        RawVals::new()
            .set_cell("name", text(&format!("CARD-{n}")))
            .set_cell("company_id", Cell::Id(company))
            .set_cell("picking_type_id", Cell::Id(picking_type))
            .set_cell("location_id", Cell::Id(src))
            .set_cell("location_dest_id", Cell::Id(dest)),
    )
    .await;
    let mv = create(
        tx,
        company,
        "stock.move",
        RawVals::new()
            .set_cell("company_id", Cell::Id(company))
            .set_cell("picking_id", Cell::Id(picking))
            .set_cell("product_id", Cell::Id(product))
            .set_cell("location_id", Cell::Id(src))
            .set_cell("location_dest_id", Cell::Id(dest))
            .set_cell("product_uom_qty", Cell::Decimal(dec(qty))),
    )
    .await;
    call(tx, company, picking, "action_confirm").await;
    // confirming a receipt already opens its line; a delivery gets one here
    let have: i64 = tx
        .query(
            "SELECT count(*)::int8 FROM stock_move_line WHERE move_id = $1",
            &[&mv],
        )
        .await
        .unwrap()[0]
        .get(0);
    if have == 0 {
        let line = RawVals::new()
            .set_cell("move_id", Cell::Id(mv))
            .set_cell("quantity", Cell::Decimal(dec(qty)));
        create(tx, company, "stock.move.line", line).await;
    }
    if let Some(lot) = lot {
        tx.execute(
            "UPDATE stock_move_line SET lot_id = $2 WHERE move_id = $1",
            &[&mv, &lot],
        )
        .await
        .unwrap();
    }
    tx.execute(
        "UPDATE stock_move_line SET done_at = $2::text::timestamp WHERE move_id = $1",
        &[&mv, &at],
    )
    .await
    .unwrap();
    tx.execute(
        "UPDATE stock_move SET done_at = $2::text::timestamp WHERE id = $1",
        &[&mv, &at],
    )
    .await
    .unwrap();
    call(tx, company, picking, "button_validate").await;
    tx.commit().await.unwrap();
    mv
}

async fn call(tx: &mut Transaction, company: i64, picking: i64, method: &'static str) {
    let records = tx
        .env()
        .with_company(company)
        .unwrap()
        .records("stock.picking")
        .unwrap()
        .browse([picking])
        .unwrap();
    records
        .call::<(), ()>(tx, method, ())
        .await
        .unwrap_or_else(|e| panic!("{method}: {e:?}"));
}

async fn picking_type(tx: &mut Transaction, warehouse: i64, code: &str) -> i64 {
    tx.query(
        "SELECT id::int8 FROM stock_picking_type WHERE warehouse_id = $1 AND code = $2::text ORDER BY id LIMIT 1",
        &[&warehouse, &code],
    )
    .await
    .unwrap()[0]
        .get(0)
}

async fn setup() -> Fixture {
    setup_with(false).await
}

async fn setup_with(full: bool) -> Fixture {
    let (db, installed) = installed(full).await;
    let mut tx = installed.begin(SUPERUSER_ID).await.unwrap();
    let company = xmlid(&mut tx, "base", "main_company").await;
    let currency: i64 = tx
        .query(
            "SELECT currency_id::int8 FROM res_company WHERE id = $1",
            &[&company],
        )
        .await
        .unwrap()[0]
        .get(0);
    let other_company = create(
        &mut tx,
        company,
        "res.company",
        RawVals::new()
            .set_cell("name", text("Other Company"))
            .set_cell("currency_id", Cell::Id(currency)),
    )
    .await;
    let rows = tx
        .query(
            "SELECT id::int8, lot_stock_id::int8 FROM stock_warehouse WHERE company_id = $1 ORDER BY id LIMIT 1",
            &[&company],
        )
        .await
        .unwrap();
    let (wh1, wh1_stock): (i64, i64) = (rows[0].get(0), rows[0].get(1));
    let wh2 = create(
        &mut tx,
        company,
        "stock.warehouse",
        RawVals::new()
            .set_cell("name", text("Second Warehouse"))
            .set_cell("code", text("W2"))
            .set_cell("company_id", Cell::Id(company)),
    )
    .await;
    let wh2_stock: i64 = tx
        .query(
            "SELECT lot_stock_id::int8 FROM stock_warehouse WHERE id = $1",
            &[&wh2],
        )
        .await
        .unwrap()[0]
        .get(0);
    let wh1_shelf = create(
        &mut tx,
        company,
        "stock.location",
        RawVals::new()
            .set_cell("name", text("Shelf"))
            .set_cell("company_id", Cell::Id(company))
            .set_cell("usage", text("internal"))
            .set_cell("location_id", Cell::Id(wh1_stock)),
    )
    .await;
    let vendor = xmlid(&mut tx, "stock", "stock_location_suppliers").await;
    let customer = xmlid(&mut tx, "stock", "stock_location_customers").await;
    let all = xmlid(&mut tx, "product", "product_category_goods").await;
    let categ = create(
        &mut tx,
        company,
        "product.category",
        RawVals::new()
            .set_cell("name", text("Fasteners"))
            .set_cell("parent_id", Cell::Id(all)),
    )
    .await;
    let sub = create(
        &mut tx,
        company,
        "product.category",
        RawVals::new()
            .set_cell("name", text("Bolts"))
            .set_cell("parent_id", Cell::Id(categ)),
    )
    .await;
    let p = product(&mut tx, company, "Card Product P", None).await;
    let q = product(&mut tx, company, "Card Product Q", None).await;
    let sub_product = product(&mut tx, company, "Card Bolt", Some(sub)).await;
    let lotted = {
        let template = create(
            &mut tx,
            company,
            "product.template",
            RawVals::new()
                .set_cell("name", text("Card Lotted"))
                .set_cell("is_storable", Cell::Bool(true))
                .set_cell("tracking", text("lot")),
        )
        .await;
        tx.query(
            "SELECT id::int8 FROM product_product WHERE product_tmpl_id = $1",
            &[&template],
        )
        .await
        .unwrap()[0]
            .get(0)
    };
    let lot = async |tx: &mut Transaction, name: &str| {
        create(
            tx,
            company,
            "stock.lot",
            RawVals::new()
                .set_cell("name", text(name))
                .set_cell("product_id", Cell::Id(lotted))
                .set_cell("company_id", Cell::Id(company)),
        )
        .await
    };
    let lot_a = lot(&mut tx, "LOT-A").await;
    let lot_b = lot(&mut tx, "LOT-B").await;

    let receipts = (company, picking_type(&mut tx, wh1, "incoming").await);
    let deliveries = (company, picking_type(&mut tx, wh1, "outgoing").await);
    let internals = (company, picking_type(&mut tx, wh1, "internal").await);
    tx.commit().await.unwrap();
    let orm = &installed;
    // P: before the period, in it, and after it
    done_move(
        orm,
        &receipts,
        p,
        (vendor, wh1_stock),
        "50",
        "2026-02-10 10:00:00",
        None,
    )
    .await;
    done_move(
        orm,
        &receipts,
        p,
        (vendor, wh1_stock),
        "100",
        "2026-03-05 09:00:00",
        None,
    )
    .await;
    done_move(
        orm,
        &deliveries,
        p,
        (wh1_stock, customer),
        "30",
        "2026-03-10 09:00:00",
        None,
    )
    .await;
    done_move(
        orm,
        &internals,
        p,
        (wh1_stock, wh1_shelf),
        "20",
        "2026-03-12 09:00:00",
        None,
    )
    .await;
    done_move(
        orm,
        &internals,
        p,
        (wh1_stock, wh2_stock),
        "10",
        "2026-03-15 09:00:00",
        None,
    )
    .await;
    done_move(
        orm,
        &receipts,
        p,
        (vendor, wh1_stock),
        "5",
        "2026-04-02 09:00:00",
        None,
    )
    .await;
    // Q: the plain receipt and delivery
    done_move(
        orm,
        &receipts,
        q,
        (vendor, wh1_stock),
        "100",
        "2026-03-05 09:00:00",
        None,
    )
    .await;
    done_move(
        orm,
        &deliveries,
        q,
        (wh1_stock, customer),
        "30",
        "2026-03-10 09:00:00",
        None,
    )
    .await;
    // a product of the sub-category and lots
    done_move(
        orm,
        &receipts,
        sub_product,
        (vendor, wh1_stock),
        "7",
        "2026-03-06 09:00:00",
        None,
    )
    .await;
    done_move(
        orm,
        &receipts,
        lotted,
        (vendor, wh1_stock),
        "4",
        "2026-03-07 09:00:00",
        Some(lot_a),
    )
    .await;
    done_move(
        orm,
        &receipts,
        lotted,
        (vendor, wh1_stock),
        "6",
        "2026-03-08 09:00:00",
        Some(lot_b),
    )
    .await;

    let mut tx = installed.begin(SUPERUSER_ID).await.unwrap();
    ensure_admin(&mut tx, company).await;
    let clerk = user(
        &mut tx,
        company,
        &[company, other_company],
        ("card-clerk", "Asia/Jakarta", "group_stock_user"),
    )
    .await;
    let manager = user(
        &mut tx,
        company,
        &[company],
        ("card-manager", "Asia/Jakarta", "group_stock_manager"),
    )
    .await;
    let outsider = user(
        &mut tx,
        other_company,
        &[other_company],
        ("card-outsider", "UTC", "group_stock_user"),
    )
    .await;
    let report = xmlid(&mut tx, "stock_card", "report_stock_card").await;
    tx.commit().await.unwrap();
    let orm = policy_orm(&db, &installed).await;
    Fixture {
        _db: db,
        orm,
        company,
        other_company,
        clerk,
        manager,
        outsider,
        report,
        wh1,
        wh1_stock,
        wh2_stock,
        vendor,
        p,
        q,
        sub_product,
        categ,
        lotted,
        lot_a,
        lot_b,
    }
}

/// The unfolded card of `user` for the dates and the provider options.
async fn card(
    f: &Fixture,
    user: i64,
    company: i64,
    (from, to): (&str, &str),
    provider: Json,
) -> Result<(Json, Vec<Json>), erp_sdk::prelude::Error> {
    let mut tx = f.orm.begin(UserId::new(user).unwrap()).await.unwrap();
    let tz = if user == f.clerk {
        "Asia/Jakarta"
    } else {
        "UTC"
    };
    let env = tx
        .env()
        .with_company(company)
        .unwrap()
        .with_context([("tz", erp_sdk::Value::str(tz))]);
    let input = json!({"report": f.report, "companies": [company], "unfold_all": true,
        "date": {"preset": "custom", "from": from, "to": to}, "provider": provider});
    let opts = runtime::report_options(&env, &mut tx, f.report, &input).await?["options"].clone();
    let answer = runtime::report_lines(&env, &mut tx, &opts).await?;
    let mut lines = Vec::new();
    for top in answer["lines"].as_array().unwrap() {
        lines.push(top.clone());
        if top["unfoldable"] == true {
            let id = top["id"].as_str().unwrap();
            let children = runtime::report_expand(&env, &mut tx, &opts, id, 0).await?;
            lines.extend(children["lines"].as_array().unwrap().iter().cloned());
        }
    }
    tx.rollback().await.unwrap();
    Ok((opts, lines))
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

fn number(line: &Json, options: &Json, label: &str) -> Decimal {
    line["cells"][column(options, label)]["value"]
        .as_str()
        .map_or(Decimal::ZERO, dec)
}

fn product_line(lines: &[Json], product: i64) -> Json {
    let suffix = format!("product_id~product.product~{product}");
    lines
        .iter()
        .find(|l| l["id"].as_str().unwrap().ends_with(&suffix))
        .unwrap_or_else(|| panic!("no card for product {product}"))
        .clone()
}

/// `(opening, in, out, closing)` of the product's own line.
fn figures(lines: &[Json], options: &Json, product: i64) -> [Decimal; 4] {
    let line = product_line(lines, product);
    ["opening", "qty_in", "qty_out", "balance"].map(|l| number(&line, options, l))
}

fn d(items: [&str; 4]) -> [Decimal; 4] {
    items.map(dec)
}

/// The detail rows (moves) under a product.
fn rows_of(lines: &[Json], product: i64) -> Vec<Json> {
    let top = product_line(lines, product);
    let start = lines.iter().position(|l| l["id"] == top["id"]).unwrap();
    lines[start + 1..]
        .iter()
        .take_while(|l| l["level"].as_i64() > top["level"].as_i64())
        .filter(|l| l["kind"] == "detail")
        .cloned()
        .collect()
}

async fn quants_now(f: &Fixture, product: i64) -> Decimal {
    let mut tx = f.orm.begin(SUPERUSER_ID).await.unwrap();
    let rows = tx
        .query(
            "SELECT COALESCE(sum(q.quantity), 0) FROM stock_quant q JOIN stock_location l ON l.id = q.location_id \
             WHERE q.product_id = $1 AND l.usage IN ('internal', 'transit')",
            &[&product],
        )
        .await
        .unwrap();
    let n: Decimal = rows[0].get(0);
    tx.rollback().await.unwrap();
    n
}

fn to_json(value: &erp_sdk::Value) -> Json {
    use erp_sdk::Value as V;
    match value {
        V::Bool(b) => json!(b),
        V::Int(n) => json!(n),
        V::Str(s) => json!(s.as_ref()),
        V::List(items) => Json::Array(items.iter().map(to_json).collect()),
        V::Map(map) => Json::Object(
            map.iter()
                .map(|(k, v)| (k.to_string(), to_json(v)))
                .collect(),
        ),
        _ => Json::Null,
    }
}

const MARCH: (&str, &str) = ("2026-03-01", "2026-03-31");

#[test]
fn a_receipt_and_a_delivery_give_opening_in_out_and_closing() {
    run(async {
        let f = setup().await;
        let (opts, lines) = card(&f, f.clerk, f.company, MARCH, json!({"product_ids": [f.q]}))
            .await
            .unwrap();
        assert_eq!(figures(&lines, &opts, f.q), d(["0", "100", "30", "70"]));
        // without an addon that values the card there are no value columns, and nothing reads a valuation
        assert!(!has_column(&opts, "balance_value"));
        let rows = rows_of(&lines, f.q);
        let brief: Vec<_> = lines
            .iter()
            .map(|l| {
                (
                    l["id"].as_str().unwrap().to_owned(),
                    l["kind"].clone(),
                    l["level"].clone(),
                )
            })
            .collect();
        assert_eq!(rows.len(), 2, "{brief:#?}");
        assert_eq!(rows.len(), 2);
        assert_eq!(number(&rows[1], &opts, "balance"), dec("70"));
    });
}

#[test]
fn moves_before_the_period_make_the_opening_and_the_closing_meets_the_quants() {
    run(async {
        let f = setup().await;
        let (opts, lines) = card(&f, f.clerk, f.company, MARCH, json!({"product_ids": [f.p]}))
            .await
            .unwrap();
        // whole company: the internal move to the second warehouse is not a movement
        assert_eq!(figures(&lines, &opts, f.p), d(["50", "100", "30", "120"]));
        let (opts, lines) = card(
            &f,
            f.clerk,
            f.company,
            ("2026-03-01", "2026-12-31"),
            json!({"product_ids": [f.p]}),
        )
        .await
        .unwrap();
        let [opening, inn, out, closing] = figures(&lines, &opts, f.p);
        assert_eq!(opening + inn - out, closing);
        assert_eq!(closing, quants_now(&f, f.p).await);
    });
}

#[test]
fn a_transfer_inside_the_scope_is_not_shown_but_one_across_it_is() {
    run(async {
        let f = setup().await;
        let loc = json!({"product_ids": [f.p], "location_id": f.wh1_stock});
        // with the sub-locations the shelf is inside: only the delivery and the move to W2 leave
        let (opts, lines) = card(&f, f.clerk, f.company, MARCH, loc.clone())
            .await
            .unwrap();
        assert_eq!(figures(&lines, &opts, f.p), d(["50", "100", "40", "110"]));
        assert_eq!(rows_of(&lines, f.p).len(), 3);
        // without them the move to the shelf leaves the scope too
        let mut flat = loc;
        flat["include_children"] = json!(false);
        let (opts, lines) = card(&f, f.clerk, f.company, MARCH, flat).await.unwrap();
        assert_eq!(figures(&lines, &opts, f.p), d(["50", "100", "60", "90"]));
        assert_eq!(rows_of(&lines, f.p).len(), 4);
    });
}

#[test]
fn a_warehouse_scope_and_a_whole_company_scope_agree_where_they_should() {
    run(async {
        let f = setup().await;
        let wh = json!({"product_ids": [f.p], "warehouse_id": f.wh1});
        let (opts, lines) = card(&f, f.clerk, f.company, MARCH, wh).await.unwrap();
        assert_eq!(figures(&lines, &opts, f.p), d(["50", "100", "40", "110"]));
        let second = json!({"product_ids": [f.p], "location_id": f.wh2_stock});
        let (opts, lines) = card(&f, f.clerk, f.company, MARCH, second).await.unwrap();
        assert_eq!(figures(&lines, &opts, f.p), d(["0", "10", "0", "10"]));
        // both options at once is refused
        let both = json!({"warehouse_id": f.wh1, "location_id": f.wh1_stock});
        assert!(card(&f, f.clerk, f.company, MARCH, both).await.is_err());
        let unknown = json!({"colour": "red"});
        assert!(card(&f, f.clerk, f.company, MARCH, unknown).await.is_err());
    });
}

#[test]
fn a_category_takes_its_subcategories_and_a_lot_filter_takes_the_lot() {
    run(async {
        let f = setup().await;
        let (opts, lines) = card(
            &f,
            f.clerk,
            f.company,
            MARCH,
            json!({"categ_ids": [f.categ]}),
        )
        .await
        .unwrap();
        assert_eq!(
            figures(&lines, &opts, f.sub_product),
            d(["0", "7", "0", "7"])
        );
        assert!(
            !lines
                .iter()
                .any(|l| l["id"].as_str().unwrap().contains(&format!("~{}", f.p)))
        );
        let (opts, lines) = card(&f, f.clerk, f.company, MARCH, json!({"lot_ids": [f.lot_a]}))
            .await
            .unwrap();
        assert_eq!(figures(&lines, &opts, f.lotted), d(["0", "4", "0", "4"]));
        let (opts, lines) = card(&f, f.clerk, f.company, MARCH, json!({"lot_ids": [f.lot_b]}))
            .await
            .unwrap();
        assert_eq!(figures(&lines, &opts, f.lotted), d(["0", "6", "0", "6"]));
    });
}

#[test]
fn the_period_boundary_is_read_in_the_callers_timezone() {
    run(async {
        let f = setup().await;
        let mut tx = f.orm.begin(SUPERUSER_ID).await.unwrap();
        let receipts = (f.company, picking_type(&mut tx, f.wh1, "incoming").await);
        tx.rollback().await.unwrap();
        // 23:30 on the last day in Jakarta (UTC+7) is 16:30 UTC; 00:30 the next day is 17:30 UTC
        done_move(
            &f.orm,
            &receipts,
            f.sub_product,
            (f.vendor, f.wh1_stock),
            "1",
            "2026-05-31 16:30:00",
            None,
        )
        .await;
        done_move(
            &f.orm,
            &receipts,
            f.sub_product,
            (f.vendor, f.wh1_stock),
            "2",
            "2026-05-31 17:30:00",
            None,
        )
        .await;
        let (opts, lines) = card(
            &f,
            f.clerk,
            f.company,
            ("2026-05-01", "2026-05-31"),
            json!({"product_ids": [f.sub_product]}),
        )
        .await
        .unwrap();
        assert_eq!(
            figures(&lines, &opts, f.sub_product),
            d(["7", "1", "0", "8"])
        );
    });
}

#[test]
fn another_companys_user_sees_nothing_and_two_companies_are_refused() {
    run(async {
        let f = setup().await;
        let (_, lines) = card(
            &f,
            f.outsider,
            f.other_company,
            MARCH,
            json!({"product_ids": [f.p]}),
        )
        .await
        .unwrap();
        assert!(lines.iter().all(|l| l["kind"] != "detail"));
        // the outsider may not ask for the main company
        assert!(
            card(
                &f,
                f.outsider,
                f.company,
                MARCH,
                json!({"product_ids": [f.p]})
            )
            .await
            .is_err()
        );
        // a user of both companies still gets one company per card
        let mut tx = f.orm.begin(UserId::new(f.clerk).unwrap()).await.unwrap();
        let env = tx.env().with_company(f.company).unwrap();
        let input = json!({"report": f.report, "companies": [f.company, f.other_company],
            "date": {"preset": "custom", "from": MARCH.0, "to": MARCH.1}});
        let lines = runtime::report_lines(&env, &mut tx, &input).await;
        assert!(lines.is_err());
    });
}

#[test]
fn a_page_starts_with_the_balance_before_it() {
    run(async {
        let f = setup().await;
        let mut tx = f.orm.begin(SUPERUSER_ID).await.unwrap();
        let receipts = (f.company, picking_type(&mut tx, f.wh1, "incoming").await);
        tx.execute("UPDATE reporting_report SET load_more_limit = 10", &[])
            .await
            .unwrap();
        tx.commit().await.unwrap();
        let (vendor, stock) = (f.vendor, f.wh1_stock);
        for n in 0..14 {
            let at = format!("2026-06-{:02} 09:00:00", n + 1);
            done_move(
                &f.orm,
                &receipts,
                f.sub_product,
                (vendor, stock),
                "1",
                &at,
                None,
            )
            .await;
        }
        let mut tx = f.orm.begin(UserId::new(f.clerk).unwrap()).await.unwrap();
        let env = tx.env().with_company(f.company).unwrap();
        let input = json!({"report": f.report, "companies": [f.company],
            "date": {"preset": "custom", "from": "2026-06-01", "to": "2026-06-30"},
            "provider": {"product_ids": [f.sub_product]}});
        let opts = runtime::report_options(&env, &mut tx, f.report, &input)
            .await
            .unwrap()["options"]
            .clone();
        let top = runtime::report_lines(&env, &mut tx, &opts).await.unwrap();
        let top = top["lines"].as_array().unwrap().clone();
        let id = product_line(&top, f.sub_product)["id"]
            .as_str()
            .unwrap()
            .to_owned();
        let first = runtime::report_expand(&env, &mut tx, &opts, &id, 0)
            .await
            .unwrap();
        let first = first["lines"].as_array().unwrap().clone();
        let marker = first.last().unwrap();
        assert_eq!(marker["kind"], "more", "a page of 10 leaves rows behind");
        let next = marker["next_offset"].as_i64().unwrap();
        let second = runtime::report_expand(&env, &mut tx, &opts, &id, next)
            .await
            .unwrap();
        let second = second["lines"].as_array().unwrap().clone();
        let before = first.iter().filter(|l| l["kind"] == "detail").count();
        let row = second.iter().find(|l| l["kind"] == "detail").unwrap();
        // the 7 on hand at the start of June plus the moves of the first page, plus its own
        assert_eq!(
            number(row, &opts, "balance"),
            dec("7") + Decimal::from(before as i64 + 1)
        );
        let last = second.iter().rfind(|l| l["kind"] == "detail").unwrap();
        assert_eq!(number(last, &opts, "balance"), dec("21"));
    });
}

#[test]
fn the_wizard_refuses_a_backwards_period_and_the_product_button_prefills_products() {
    run(async {
        let f = setup().await;
        let mut tx = f.orm.begin(UserId::new(f.clerk).unwrap()).await.unwrap();
        let env = tx.env().with_company(f.company).unwrap();
        let wizard = env
            .records("stock.card.wizard")
            .unwrap()
            .create(
                &mut tx,
                vec![
                    RawVals::new()
                        .set_cell(
                            "date_from",
                            Cell::Date(erp_fields::Date::from_ymd(2026, 3, 31).unwrap()),
                        )
                        .set_cell(
                            "date_to",
                            Cell::Date(erp_fields::Date::from_ymd(2026, 3, 1).unwrap()),
                        ),
                ],
            )
            .await
            .unwrap();
        let refused = wizard
            .call::<(), erp_sdk::Value>(&mut tx, "action_open_report", ())
            .await;
        assert!(refused.is_err());
        let good = env
            .records("stock.card.wizard")
            .unwrap()
            .create(
                &mut tx,
                vec![
                    RawVals::new()
                        .set_cell(
                            "date_from",
                            Cell::Date(erp_fields::Date::from_ymd(2026, 3, 1).unwrap()),
                        )
                        .set_cell(
                            "date_to",
                            Cell::Date(erp_fields::Date::from_ymd(2026, 3, 31).unwrap()),
                        )
                        .set_commands("product_ids", [Command::set([id(f.p)])]),
                ],
            )
            .await
            .unwrap();
        let action = good
            .call::<(), erp_sdk::Value>(&mut tx, "action_open_report", ())
            .await
            .unwrap();
        let action = to_json(&action);
        assert_eq!(action["tag"], "reporting.report");
        let options = &action["params"]["options"];
        assert_eq!(options["provider"]["product_ids"], json!([f.p]));
        // the product's button opens the wizard for that product
        let product = env
            .records("product.product")
            .unwrap()
            .browse([f.p])
            .unwrap();
        let opened = to_json(
            &product
                .call::<(), erp_sdk::Value>(&mut tx, "action_open_stock_card", ())
                .await
                .unwrap(),
        );
        assert_eq!(opened["res_model"], "stock.card.wizard");
        let defaults = &opened["context"]["default_product_ids"];
        assert!(defaults.to_string().contains(&f.p.to_string()));
    });
}

#[test]
fn a_serial_line_shows_one_row_per_serial_child() {
    run(async {
        let f = setup().await;
        let mut tx = f.orm.begin(SUPERUSER_ID).await.unwrap();
        let receipts = (f.company, picking_type(&mut tx, f.wh1, "incoming").await);
        let serial = product(&mut tx, f.company, "Card Serial", None).await;
        let mut lots = Vec::new();
        for name in ["SN-1", "SN-2", "SN-3"] {
            lots.push(
                create(
                    &mut tx,
                    f.company,
                    "stock.lot",
                    RawVals::new()
                        .set_cell("name", text(name))
                        .set_cell("product_id", Cell::Id(serial))
                        .set_cell("company_id", Cell::Id(f.company)),
                )
                .await,
            );
        }
        tx.commit().await.unwrap();
        let mv = done_move(
            &f.orm,
            &receipts,
            serial,
            (f.vendor, f.wh1_stock),
            "3",
            "2026-03-12 10:00:00",
            None,
        )
        .await;
        // no engine path turns a done line into a serial line yet, so the test does it in SQL
        let mut tx = f.orm.begin(SUPERUSER_ID).await.unwrap();
        tx.execute(
            "UPDATE stock_move_line SET child_mode = true WHERE move_id = $1",
            &[&mv],
        )
        .await
        .unwrap();
        for lot in &lots {
            tx.execute(
                "INSERT INTO stock_move_line_serial(line_id, move_id, lot_id, active)
                 SELECT id, move_id, $2, true FROM stock_move_line WHERE move_id = $1",
                &[&mv, lot],
            )
            .await
            .unwrap();
        }
        tx.commit().await.unwrap();
        let (opts, lines) = card(
            &f,
            f.clerk,
            f.company,
            MARCH,
            json!({"product_ids": [serial]}),
        )
        .await
        .unwrap();
        assert_eq!(figures(&lines, &opts, serial), d(["0", "3", "0", "3"]));
        let rows = rows_of(&lines, serial);
        assert_eq!(rows.len(), 3);
        for (i, row) in rows.iter().enumerate() {
            assert_eq!(number(row, &opts, "qty_in"), dec("1"));
            assert_eq!(number(row, &opts, "balance"), Decimal::from(i as i64 + 1));
        }
    });
}

#[test]
fn a_corrected_done_line_is_shown_as_it_stands_on_its_done_date() {
    run(async {
        let f = setup().await;
        let mut tx = f.orm.begin(SUPERUSER_ID).await.unwrap();
        let receipts = (f.company, picking_type(&mut tx, f.wh1, "incoming").await);
        let corrected = product(&mut tx, f.company, "Card Corrected", None).await;
        tx.commit().await.unwrap();
        let mv = done_move(
            &f.orm,
            &receipts,
            corrected,
            (f.vendor, f.wh1_stock),
            "5",
            "2026-03-12 10:00:00",
            None,
        )
        .await;
        // the real correction (D5: the card shows the line as it stands, dated at its done_at)
        let mut tx = f.orm.begin(SUPERUSER_ID).await.unwrap();
        let line: i64 = tx
            .query(
                "SELECT id::int8 FROM stock_move_line WHERE move_id = $1",
                &[&mv],
            )
            .await
            .unwrap()[0]
            .get(0);
        tx.env()
            .with_company(f.company)
            .unwrap()
            .records("stock.move.line")
            .unwrap()
            .browse([line])
            .unwrap()
            .call::<(Option<String>, Option<i64>, Option<i64>, Option<i64>), i64>(
                &mut tx,
                "correct_done_line",
                (Some("4".to_owned()), None, None, None),
            )
            .await
            .unwrap();
        tx.commit().await.unwrap();
        let (opts, lines) = card(
            &f,
            f.clerk,
            f.company,
            MARCH,
            json!({"product_ids": [corrected]}),
        )
        .await
        .unwrap();
        assert_eq!(figures(&lines, &opts, corrected), d(["0", "4", "0", "4"]));
        assert_eq!(rows_of(&lines, corrected).len(), 1);
    });
}

/// One valued receipt: the source, its allocation and its journal row, as the valuation would write them.
async fn value_receipt(
    tx: &mut Transaction,
    f: &Fixture,
    product: i64,
    move_line: i64,
    booked: &str,
    at: &str,
) -> (i64, i64) {
    let currency: i64 = tx
        .query(
            "SELECT currency_id::int8 FROM res_company WHERE id = $1",
            &[&f.company],
        )
        .await
        .unwrap()[0]
        .get(0);
    let c = f.company;
    let source: i64 = tx
        .query(
            &format!(
                "INSERT INTO stk_value_source(company_id,product_id,origin_model,origin_id,component,source_revision,kind,cost_partition,effective_time,affected_from_time,method,policy,schema_version,semantic_version,request_canonical,request_digest)
                 VALUES({c},{product},'stock.move.line',{move_line},'c',0,'Movement','','{at}','{at}','average','cost_scale_v1',1,1,'{{}}','d{move_line}') RETURNING id"
            ),
            &[],
        )
        .await
        .unwrap()[0]
        .get(0);
    tx.execute(
        &format!(
            "INSERT INTO stk_value_source_alloc(source_id,ordinal,company_id,product_id,move_line_id,side,quantity,recorded_at)
             VALUES({source},0,{c},{product},{move_line},'original',1,'{at}')"
        ),
        &[],
    )
    .await
    .unwrap();
    let journal: i64 = tx
        .query(
            &format!(
                "INSERT INTO stk_value_journal(source_id,company_id,product_id,seq,role,quantity_delta,grid_delta,booked_delta,currency_id,currency_increment,rounding_mode,method,policy,category_id,effective_time,recognition_date,generation,recorded_at)
                 VALUES({source},{c},{product},0,'initial',1,{booked},{booked},{currency},0.01,'half_away_from_zero','average','cost_scale_v1',{categ},'{at}','{at}',0,'{at}') RETURNING id",
                categ = f.categ
            ),
            &[],
        )
        .await
        .unwrap()[0]
        .get(0);
    (source, journal)
}

/// Every detail row of a product's card, page by page, as a manager.
async fn paged_rows(f: &Fixture, product: i64, provider: Json) -> (Json, Vec<Json>) {
    let mut tx = f.orm.begin(UserId::new(f.manager).unwrap()).await.unwrap();
    let env = tx.env().with_company(f.company).unwrap();
    let input = json!({"report": f.report, "companies": [f.company],
        "date": {"preset": "custom", "from": "2026-06-01", "to": "2026-06-30"}, "provider": provider});
    let opts = runtime::report_options(&env, &mut tx, f.report, &input)
        .await
        .unwrap()["options"]
        .clone();
    let top = runtime::report_lines(&env, &mut tx, &opts).await.unwrap();
    let top = top["lines"].as_array().unwrap().clone();
    let id = product_line(&top, product)["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let mut rows = Vec::new();
    let mut offset = 0;
    loop {
        let page = runtime::report_expand(&env, &mut tx, &opts, &id, offset)
            .await
            .unwrap();
        let page = page["lines"].as_array().unwrap().clone();
        rows.extend(page.iter().filter(|l| l["kind"] == "detail").cloned());
        match page.last().filter(|l| l["kind"] == "more") {
            Some(more) => offset = more["next_offset"].as_i64().unwrap(),
            None => break,
        }
    }
    (opts, rows)
}

#[test]
fn a_paged_location_card_carries_its_values_across_pages_like_the_company_card() {
    run(async {
        let f = setup_with(true).await;
        let mut tx = f.orm.begin(SUPERUSER_ID).await.unwrap();
        let receipts = (f.company, picking_type(&mut tx, f.wh1, "incoming").await);
        let paged = product(&mut tx, f.company, "Card Paged", None).await;
        tx.execute("UPDATE reporting_report SET load_more_limit = 10", &[])
            .await
            .unwrap();
        tx.commit().await.unwrap();
        // twelve receipts of one unit, worth 10 each for four days, then 20 each; a page holds ten lines
        let mut first = None;
        for n in 1..=12 {
            let at = format!("2026-06-{n:02} 09:00:00");
            let mv = done_move(
                &f.orm,
                &receipts,
                paged,
                (f.vendor, f.wh1_stock),
                "1",
                &at,
                None,
            )
            .await;
            let mut tx = f.orm.begin(SUPERUSER_ID).await.unwrap();
            let line: i64 = tx
                .query(
                    "SELECT id::int8 FROM stock_move_line WHERE move_id = $1",
                    &[&mv],
                )
                .await
                .unwrap()[0]
                .get(0);
            let worth = if n <= 4 { "10" } else { "20" };
            let ids = value_receipt(&mut tx, &f, paged, line, worth, &at).await;
            first.get_or_insert(ids);
            if n == 11 {
                // a landed cost of 25 on the first receipt, taking effect at noon on the 11th, on the second page
                let (source, journal) = first.unwrap();
                let currency: i64 = tx
                    .query(
                        "SELECT currency_id::int8 FROM res_company WHERE id = $1",
                        &[&f.company],
                    )
                    .await
                    .unwrap()[0]
                    .get(0);
                tx.execute(
                    &format!(
                        "INSERT INTO stk_value_journal(source_id,company_id,product_id,seq,role,quantity_delta,grid_delta,booked_delta,currency_id,currency_increment,rounding_mode,method,policy,category_id,effective_time,recognition_date,generation,recorded_at,cause_journal_id,cause_source_id)
                         VALUES({source},{c},{paged},1,'adjustment',0,25,25,{currency},0.01,'half_away_from_zero','average','cost_scale_v1',{categ},'2026-06-11 12:00:00','2026-06-11 12:00:00',0,'2026-06-11 12:00:00',{journal},{source})",
                        c = f.company,
                        categ = f.categ
                    ),
                    &[],
                )
                .await
                .unwrap();
            }
            tx.commit().await.unwrap();
        }
        // the company card books each receipt at its own cost
        let expected = [
            "10", "20", "30", "40", "60", "80", "100", "120", "140", "160", "180", "205", "225",
        ]
        .map(dec);
        let balances = |opts: &Json, rows: &[Json]| -> Vec<Decimal> {
            rows.iter()
                .map(|r| number(r, opts, "balance_value"))
                .collect()
        };
        let (opts, rows) = paged_rows(&f, paged, json!({"product_ids": [paged]})).await;
        assert_eq!(balances(&opts, &rows), expected);
        // a location card values the held units at each instant's unit cost, so every receipt that moves
        // the unit cost is followed by a revaluation row of the units held before it; the balances end
        // where the company card ends, and the pages carry exactly what one page would
        let scope = json!({"product_ids": [paged], "location_id": f.wh1_stock});
        let (opts, rows) = paged_rows(&f, paged, scope.clone()).await;
        let paged_balances = balances(&opts, &rows);
        assert_eq!(paged_balances.last(), Some(&dec("225")));
        assert!(rows.iter().any(|r| r["name"] == "Revaluation"));
        let mut tx = f.orm.begin(SUPERUSER_ID).await.unwrap();
        tx.execute("UPDATE reporting_report SET load_more_limit = 200", &[])
            .await
            .unwrap();
        tx.commit().await.unwrap();
        let (opts, rows) = paged_rows(&f, paged, scope).await;
        assert_eq!(balances(&opts, &rows), paged_balances);
    });
}

/// Journal rows for Q: a receipt of 100 worth 1000, a delivery of 30 worth 300 and a landed cost of 50
/// on the receipt on 20 March. Nothing writes these outside tests yet, so the test writes them.
async fn seed_value(f: &Fixture) {
    let mut tx = f.orm.begin(SUPERUSER_ID).await.unwrap();
    let currency: i64 = tx
        .query(
            "SELECT currency_id::int8 FROM res_company WHERE id = $1",
            &[&f.company],
        )
        .await
        .unwrap()[0]
        .get(0);
    let categ: i64 = f.categ;
    let line = |dest: bool| {
        format!(
            "SELECT id::int8 FROM stock_move_line WHERE product_id = {} AND {} = {} ORDER BY id LIMIT 1",
            f.q,
            if dest {
                "location_dest_id"
            } else {
                "location_id"
            },
            f.wh1_stock
        )
    };
    let receipt_line: i64 = tx.query(&line(true), &[]).await.unwrap()[0].get(0);
    let delivery_line: i64 = tx.query(&line(false), &[]).await.unwrap()[0].get(0);
    let mut ids = Vec::new();
    for (move_line, qty, at) in [
        (receipt_line, "100", "2026-03-05 09:00:00"),
        (delivery_line, "30", "2026-03-10 09:00:00"),
    ] {
        let source: i64 = tx
            .query(
                &format!(
                    "INSERT INTO stk_value_source(company_id,product_id,origin_model,origin_id,component,source_revision,kind,cost_partition,effective_time,affected_from_time,method,policy,schema_version,semantic_version,request_canonical,request_digest)
                     VALUES({c},{p},'stock.move.line',{move_line},'c',0,'Movement','','{at}','{at}','average','cost_scale_v1',1,1,'{{}}','d{move_line}') RETURNING id",
                    c = f.company,
                    p = f.q
                ),
                &[],
            )
            .await
            .unwrap()[0]
            .get(0);
        tx.execute(
            &format!(
                "INSERT INTO stk_value_source_alloc(source_id,ordinal,company_id,product_id,move_line_id,side,quantity,recorded_at)
                 VALUES({source},0,{c},{p},{move_line},'original',{qty},'{at}')",
                c = f.company,
                p = f.q
            ),
            &[],
        )
        .await
        .unwrap();
        ids.push(source);
    }
    let journal = |source: i64,
                   seq: i32,
                   role: &str,
                   qty: &str,
                   booked: &str,
                   at: &str,
                   cause: &str| {
        format!(
            "INSERT INTO stk_value_journal(source_id,company_id,product_id,seq,role,quantity_delta,grid_delta,booked_delta,currency_id,currency_increment,rounding_mode,method,policy,category_id,effective_time,recognition_date,generation,recorded_at{cause_cols})
             VALUES({source},{c},{p},{seq},'{role}',{qty},{booked},{booked},{currency},0.01,'half_away_from_zero','average','cost_scale_v1',{categ},'{at}','{at}',0,'{at}'{cause}) RETURNING id",
            c = f.company,
            p = f.q,
            cause_cols = if cause.is_empty() { "" } else { ",cause_journal_id,cause_source_id" },
        )
    };
    let receipt_journal: i64 = tx
        .query(
            &journal(
                ids[0],
                0,
                "initial",
                "100",
                "1000",
                "2026-03-05 09:00:00",
                "",
            ),
            &[],
        )
        .await
        .unwrap()[0]
        .get(0);
    tx.query(
        &journal(
            ids[1],
            0,
            "initial",
            "-30",
            "-300",
            "2026-03-10 09:00:00",
            "",
        ),
        &[],
    )
    .await
    .unwrap();
    tx.query(
        &journal(
            ids[0],
            1,
            "adjustment",
            "0",
            "50",
            "2026-03-20 09:00:00",
            &format!(",{receipt_journal},{}", ids[0]),
        ),
        &[],
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
}

#[test]
fn a_manager_sees_values_that_reconcile_with_a_revaluation_row() {
    run(async {
        let f = setup_with(true).await;
        seed_value(&f).await;
        let (opts, lines) = card(
            &f,
            f.manager,
            f.company,
            MARCH,
            json!({"product_ids": [f.q]}),
        )
        .await
        .unwrap();
        let line = product_line(&lines, f.q);
        let [value_in, value_out, closing] =
            ["value_in", "value_out", "balance_value"].map(|l| number(&line, &opts, l));
        assert_eq!(
            (value_in, value_out, closing),
            (dec("1000"), dec("300"), dec("750"))
        );
        // opening 0 + in 1000 - out 300 + revaluation 50 = closing 750
        assert_eq!(dec("0") + value_in - value_out + dec("50"), closing);
        let rows = rows_of(&lines, f.q);
        let balances: Vec<Decimal> = rows
            .iter()
            .map(|r| number(r, &opts, "balance_value"))
            .collect();
        assert_eq!(balances, [dec("1000"), dec("700"), dec("750")], "{rows:#?}");
        // the quantities are unchanged by the values
        assert_eq!(figures(&lines, &opts, f.q), d(["0", "100", "30", "70"]));
        // the next month opens with the closing worth and moves nothing
        let (opts, lines) = card(
            &f,
            f.manager,
            f.company,
            ("2026-04-01", "2026-04-30"),
            json!({"product_ids": [f.q], "show_no_moves": true}),
        )
        .await
        .unwrap();
        let line = product_line(&lines, f.q);
        assert_eq!(number(&line, &opts, "balance_value"), dec("750"));
        assert_eq!(number(&line, &opts, "value_in"), dec("0"));
    });
}

#[test]
fn a_stock_user_who_is_not_a_manager_gets_no_values_and_no_error() {
    run(async {
        let f = setup_with(true).await;
        seed_value(&f).await;
        let (opts, lines) = card(&f, f.clerk, f.company, MARCH, json!({"product_ids": [f.q]}))
            .await
            .unwrap();
        for label in ["unit_cost", "value_in", "value_out", "balance_value"] {
            assert!(
                !has_column(&opts, label),
                "{label} is shown to a non-manager"
            );
        }
        assert_eq!(figures(&lines, &opts, f.q), d(["0", "100", "30", "70"]));
    });
}

#[test]
fn a_location_card_values_by_quantity_at_the_company_unit_cost_and_agrees_with_the_company_card() {
    run(async {
        let f = setup_with(true).await;
        seed_value(&f).await;
        // every move of Q crosses wh1's stock location, so the location card holds what the company does
        let scope = json!({"product_ids": [f.q], "location_id": f.wh1_stock});
        let (opts, lines) = card(&f, f.manager, f.company, MARCH, scope.clone())
            .await
            .unwrap();
        let line = product_line(&lines, f.q);
        let [value_in, value_out, closing] =
            ["value_in", "value_out", "balance_value"].map(|l| number(&line, &opts, l));
        assert_eq!(
            (value_in, value_out, closing),
            (dec("1000"), dec("300"), dec("750"))
        );
        // the unit cost moves from 10 to 750/70 on 20 March: a revaluation row of 50 after the moves
        let rows = rows_of(&lines, f.q);
        let balances: Vec<Decimal> = rows
            .iter()
            .map(|r| number(r, &opts, "balance_value"))
            .collect();
        assert_eq!(balances, [dec("1000"), dec("700"), dec("750")], "{rows:#?}");
        assert_eq!(figures(&lines, &opts, f.q), d(["0", "100", "30", "70"]));
        // a clerk keeps the quantities and gets no values
        let (opts, lines) = card(&f, f.clerk, f.company, MARCH, scope.clone())
            .await
            .unwrap();
        assert_eq!(figures(&lines, &opts, f.q), d(["0", "100", "30", "70"]));
        assert!(!has_column(&opts, "balance_value"));
        // a lot filter on a valued scope is refused, not guessed
        let mut with_lots = scope;
        with_lots["lot_ids"] = json!([f.lot_a]);
        assert!(
            card(&f, f.manager, f.company, MARCH, with_lots)
                .await
                .is_err()
        );
    });
}
