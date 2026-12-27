// SPDX-License-Identifier: MIT OR Apache-2.0
//! The `product` addon installed into a real database: its data, security rows, views,
//! actions and menus load from the manifest, and company and branch scoping holds for a real user.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "integration assertions"
)]

use std::path::Path;
use std::sync::Arc;

use erp_fields::{Cell, RecId};
use erp_modules::{AddonIndex, InitOptions, ModuleName, ModuleSystem};
use erp_orm::{Command, Context, Orm, RawVals, SUPERUSER_ID, UserId};
use erp_rpc::{Caller, RpcCall, RpcConfig, RpcHost, RpcService};
use erp_security::auth::{Auth, ClientAddr, CredentialOptions, HashPool, LoginRequest};
use erp_security::{resolver::Resolver, source::PolicySource};
use erp_testkit::TestDb;

const MODELS: [&str; 15] = [
    "product.category",
    "product.template",
    "product.product",
    "product.supplierinfo",
    "product.pricelist",
    "product.pricelist.item",
    "product.attribute",
    "product.attribute.value",
    "product.template.attribute.line",
    "product.template.attribute.value",
    "product.combo",
    "product.combo.item",
    "product.bundle.slot",
    "product.uom",
    "uom.uom",
];

fn system(db: &TestDb) -> ModuleSystem {
    system_with_migrations(db, &[])
}

fn system_with_migrations(
    db: &TestDb,
    migrations: &[&'static erp_modules::migrations::MigrationImpl],
) -> ModuleSystem {
    let mut index = AddonIndex::new(true);
    index.add_dev_path(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .parent()
            .unwrap()
            .join("addons"),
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
    ModuleSystem::builder(db.pool().clone(), index)
        .require_sql_objects([&erp_addon_stock::schema_guards::MANIFEST])
        .native_artifact_identities(identities)
        .view_types(erp_addon_web::view_type_contributions())
        .migrations(migrations.iter().copied())
        .require_core_tables(erp_security::auth::core_tables())
        .require_core_tables(erp_addon_base::partner_hierarchy::core_tables())
        .code([
            &erp_addon_base::ADDON,
            &erp_addon_web::ADDON,
            &erp_addon_uom::ADDON,
            &erp_addon_product::ADDON,
        ])
        .build()
        .unwrap()
}

/// Run `body` on a thread with a large stack: a full install chain exceeds the default one.
fn big_stack(body: impl std::future::Future<Output = ()> + Send + 'static) {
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

async fn install(db: &TestDb) -> (ModuleSystem, Orm) {
    let system = system(db);
    let _init = system.initialize(InitOptions::new()).await.unwrap();
    let env = system.system_env(Context::new());
    let installed = system
        .button_immediate_install(&env, &[ModuleName::new("product").unwrap()])
        .await
        .unwrap();
    assert!(
        installed.post_commit.is_clean(),
        "{:?}",
        installed.post_commit
    );
    (system, installed.orm)
}

async fn strings(orm: &Orm, sql: &str) -> Vec<String> {
    let mut tx = orm.begin(SUPERUSER_ID).await.unwrap();
    let rows = tx.query(sql, &[]).await.unwrap();
    tx.rollback().await.unwrap();
    rows.iter().map(|row| row.get::<_, String>(0)).collect()
}

/// after install; a denied write by a user is not asserted here)
/// `company_and_branch_scoping_for_a_real_user`)
/// name and the "General Information" page; the documents stat button and the image are not part
/// of this slice)
#[test]
fn product_installs_with_its_data_security_and_views() {
    big_stack(async {
        let db = TestDb::create().await.unwrap();
        let (_system, orm) = install(&db).await;

        let categories = strings(
            &orm,
            "SELECT d.name || '=' || (c.name->>'en_US') FROM ir_model_data d \
             JOIN product_category c ON c.id = d.res_id \
             WHERE d.module='product' AND d.model='product.category' ORDER BY d.name",
        )
        .await;
        assert_eq!(
            categories,
            [
                "product_category_expenses=Expenses",
                "product_category_goods=Goods",
                "product_category_services=Services"
            ]
        );

        let precisions = strings(
            &orm,
            "SELECT name || '=' || digits::text FROM decimal_precision \
             WHERE name IN ('Product Price','Discount','Stock Weight','Volume') ORDER BY name",
        )
        .await;
        assert_eq!(
            precisions,
            [
                "Discount=2",
                "Product Price=2",
                "Stock Weight=2",
                "Volume=2"
            ]
        );

        let attributes = strings(
            &orm,
            "SELECT d.name || '=' || (a.name->>'en_US') || '/' || a.display_type || '/' || a.create_variant \
             FROM ir_model_data d JOIN product_attribute a ON a.id = d.res_id \
             WHERE d.module='product' AND d.model='product.attribute' ORDER BY a.sequence",
        )
        .await;
        assert_eq!(
            attributes,
            [
                "pa_brand=Brand/radio/always",
                "pa_size=Size/pills/always",
                "pa_color=Color/color/always",
                "pa_material=Material/radio/always",
                "pa_pattern=Pattern/radio/always"
            ]
        );

        for model in MODELS {
            let rows = strings(
                &orm,
                &format!(
                    "SELECT g.module || '/' || a.operation FROM ir_access a JOIN ir_model m ON m.id = a.model_id \
                     JOIN ir_model_data g ON g.model='res.groups' AND g.res_id = a.group_id \
                     WHERE m.model = '{model}' AND ((g.module='base' AND g.name='group_user') \
                        OR (g.module='product' AND g.name='group_product_manager')) \
                     ORDER BY a.operation"
                ),
            )
            .await;
            assert!(
                rows == ["product/crud", "base/r"] || rows == ["base/r", "product/crud"],
                "{model}: user read and manager crud rows missing, found {rows:?}"
            );
        }

        let rules = strings(
            &orm,
            "SELECT d.name FROM ir_model_data d WHERE d.module='product' AND d.name LIKE '%comp_rule' ORDER BY d.name",
        )
        .await;
        assert_eq!(rules.len(), 5, "company rules: {rules:?}");

        let actions = strings(
            &orm,
            "SELECT name FROM ir_model_data WHERE module='product' AND model='ir.actions.act_window' \
             AND name IN ('catalog_overview_action','product_template_action','product_product_action','product_pricelist_action2', \
                          'product_category_action_form','product_uom_action_view_list', \
                          'product_attribute_action','product_combo_action') ORDER BY name",
        )
        .await;
        assert_eq!(actions.len(), 8, "actions: {actions:?}");
        let menus = strings(
            &orm,
            "SELECT name FROM ir_model_data WHERE module='product' AND model='ir.ui.menu' ORDER BY name",
        )
        .await;
        assert_eq!(menus.len(), 8, "menus: {menus:?}");
        assert!(menus.iter().any(|id| id == "menu_catalog_overview"));

        let arch = strings(
            &orm,
            "SELECT arch_db::text FROM ir_ui_view v JOIN ir_model_data d ON d.res_id = v.id \
             WHERE d.module='product' AND d.name='product_template_form_view'",
        )
        .await;
        let arch = &arch[0];
        for needle in [
            "button_box",
            "General Information",
            "bundle_slot_ids",
            "name=\"name\"",
        ] {
            assert!(arch.contains(needle), "form arch lacks {needle}");
        }

        // the product group exists and the default unit is the one a new product takes
        let unit = strings(
            &orm,
            "SELECT name FROM ir_model_data WHERE module='uom' AND name='product_uom_unit' AND model='uom.uom'",
        )
        .await;
        assert_eq!(unit, ["product_uom_unit"]);
        let mut tx = orm.begin(SUPERUSER_ID).await.unwrap();
        let tmpl = tx
            .env()
            .records("product.template")
            .unwrap()
            .create(
                &mut tx,
                vec![RawVals::new().set_cell("name", Cell::Str("Installed".into()))],
            )
            .await
            .unwrap();
        let uom = tmpl.cell(&mut tx, "uom_id").await.unwrap();
        let expected = tx
            .query(
                "SELECT res_id FROM ir_model_data WHERE module='uom' AND name='product_uom_unit'",
                &[],
            )
            .await
            .unwrap()[0]
            .get::<_, i64>(0);
        assert_eq!(uom, Cell::Id(expected));
        tx.rollback().await.unwrap();
        db.cleanup().await.unwrap();
    });
}

async fn xid(orm: &Orm, module: &str, name: &str) -> i64 {
    let mut tx = orm.begin(SUPERUSER_ID).await.unwrap();
    let id = tx
        .query(
            "SELECT res_id FROM ir_model_data WHERE module=$1 AND name=$2",
            &[&module, &name],
        )
        .await
        .unwrap()[0]
        .get::<_, i64>(0);
    tx.rollback().await.unwrap();
    id
}

/// models share the generated rule), (partial: same barcode in disjoint companies through a real
/// user) and the barcode error of a hidden product (lead security finding).
#[test]
fn company_and_branch_scoping_for_a_real_user() {
    big_stack(async {
        let db = TestDb::create().await.unwrap();
        let (_system, installed) = install(&db).await;
        let source = PolicySource::build(Arc::clone(installed.registry()), db.pool().clone())
            .await
            .unwrap();
        let orm = Orm::builder(Arc::clone(installed.registry()), db.pool().clone())
            .require_core_tables(erp_security::auth::core_tables())
            .require_core_tables(erp_addon_base::partner_hierarchy::core_tables())
            .resolver(Resolver::for_registry(installed.registry()).unwrap())
            .policy(Arc::new(source) as Arc<dyn erp_orm::PolicyProvider>)
            .impls(erp_modules::base_models::IMPLS.iter().copied())
            .constraints(erp_modules::base_models::CONSTRAINTS.iter().copied())
            .unlink_hook(erp_data::model_data::UNLINK_HOOK)
            .build()
            .unwrap();
        let main = xid(&orm, "base", "main_company").await;
        let manager_group = xid(&orm, "product", "group_product_manager").await;

        let mut tx = erp_testkit::begin_audited_fixture(&orm, SUPERUSER_ID)
            .await
            .unwrap();
        let companies = tx.env().records("res.company").unwrap();
        let main_rec = companies.browse([main]).unwrap();
        let currency = main_rec.cell(&mut tx, "currency_id").await.unwrap();
        let branch = companies
            .with_context([("default_parent_id", erp_sdk::Value::Int(main))])
            .create(
                &mut tx,
                vec![RawVals::new().set_cell("name", Cell::Str("Branch B".into()))],
            )
            .await
            .unwrap()
            .ids()[0];
        let other = companies
            .create(
                &mut tx,
                vec![
                    RawVals::new()
                        .set_cell("name", Cell::Str("Company X".into()))
                        .set_cell("currency_id", currency),
                ],
            )
            .await
            .unwrap()
            .ids()[0];
        let templates = tx.env().records("product.template").unwrap();
        let mut make = async |name: &str, company: Option<i64>, barcode: Option<&str>| {
            let mut vals = RawVals::new().set_cell("name", Cell::Str(name.into()));
            if let Some(c) = company {
                vals = vals.set_cell("company_id", Cell::Id(c));
            }
            if let Some(b) = barcode {
                vals = vals.set_cell("barcode", Cell::Str(b.into()));
            }
            templates.create(&mut tx, vec![vals]).await.unwrap()
        };
        make("Parent product", Some(main), None).await;
        make("Branch product", Some(branch), None).await;
        make("Shared product", None, None).await;
        make("Secret X Product", Some(other), Some("SECRET-X")).await;
        // one pricelist rule under the parent company and one under Company X
        let pricelists = tx.env().records("product.pricelist").unwrap();
        let items = tx.env().records("product.pricelist.item").unwrap();
        let mut pricelist_with_item = async |name: &str, company: i64| {
            let pl = pricelists
                .create(
                    &mut tx,
                    vec![
                        RawVals::new()
                            .set_cell("name", Cell::Str(name.into()))
                            .set_cell("company_id", Cell::Id(company)),
                    ],
                )
                .await
                .unwrap()
                .ids()[0];
            items
                .create(
                    &mut tx,
                    vec![
                        RawVals::new()
                            .set_cell("pricelist_id", Cell::Id(pl))
                            .set_cell("applied_on", Cell::Str("3_global".into())),
                    ],
                )
                .await
                .unwrap()
                .ids()[0]
        };
        let parent_item = pricelist_with_item("Parent pricelist", main).await;
        pricelist_with_item("Company X pricelist", other).await;
        let users = tx.env().records("res.users").unwrap();
        // the base module requires an administrator user to exist before any other user
        let system_group = xid(&orm, "base", "group_system").await;
        users
            .create(
                &mut tx,
                vec![
                    RawVals::new()
                        .set_cell("name", Cell::Str("product-admin".into()))
                        .set_cell("login", Cell::Str("product-admin".into()))
                        .set_cell(
                            "password",
                            Cell::Str("product-admin-fixture-password".into()),
                        )
                        .set_cell("company_id", Cell::Id(main))
                        .set_commands(
                            "group_ids",
                            [Command::Set(vec![RecId::from_real(system_group).unwrap()])],
                        ),
                ],
            )
            .await
            .unwrap();
        let user = users
            .create(
                &mut tx,
                vec![
                    RawVals::new()
                        .set_cell("name", Cell::Str("branch-user".into()))
                        .set_cell("login", Cell::Str("branch-user".into()))
                        .set_cell("password", Cell::Str("branch-user-fixture-password".into()))
                        .set_cell("company_id", Cell::Id(branch))
                        .set_commands(
                            "company_ids",
                            [Command::Set(vec![RecId::from_real(branch).unwrap()])],
                        )
                        .set_commands(
                            "group_ids",
                            [Command::Set(vec![RecId::from_real(manager_group).unwrap()])],
                        ),
                ],
            )
            .await
            .unwrap()
            .ids()[0];
        let shared = templates
            .search(
                &mut tx,
                &erp_sdk::Domain::condition("name", erp_sdk::Operator::Eq, "Shared product")
                    .unwrap(),
            )
            .await
            .unwrap()
            .ids()[0];
        let shared_variant = tx
            .env()
            .records("product.product")
            .unwrap()
            .search(
                &mut tx,
                &erp_sdk::Domain::condition("product_tmpl_id", erp_sdk::Operator::Eq, shared)
                    .unwrap(),
            )
            .await
            .unwrap()
            .ids()[0];
        let vendor = tx
            .env()
            .records("res.partner")
            .unwrap()
            .create(
                &mut tx,
                vec![RawVals::new().set_cell("name", Cell::Str("Shared vendor".into()))],
            )
            .await
            .unwrap()
            .ids()[0];
        let mut supplier_ids = Vec::new();
        for company in [Some(main), Some(branch), Some(other), None] {
            let suppliers = tx
                .env()
                .with_company(main)
                .unwrap()
                .records("product.supplierinfo")
                .unwrap();
            let row = suppliers
                .create(
                    &mut tx,
                    vec![
                        RawVals::new()
                            .set_cell("partner_id", Cell::Id(vendor))
                            .set_cell("product_id", Cell::Id(shared_variant))
                            .set_cell(
                                "company_id",
                                match company {
                                    Some(id) => Cell::Id(id),
                                    None => Cell::Null,
                                },
                            )
                            .set_cell("price", Cell::Decimal(erp_sdk::Decimal::ONE)),
                    ],
                )
                .await
                .unwrap();
            supplier_ids.push(row.ids()[0]);
        }
        let attribute = tx
            .env()
            .records("product.attribute")
            .unwrap()
            .create(
                &mut tx,
                vec![
                    RawVals::new()
                        .set_cell("name", Cell::Str("Company scope option".into()))
                        .set_cell("create_variant", Cell::Str("no_variant".into())),
                ],
            )
            .await
            .unwrap();
        let value = tx
            .env()
            .records("product.attribute.value")
            .unwrap()
            .create(
                &mut tx,
                vec![
                    RawVals::new()
                        .set_cell("name", Cell::Str("Selected".into()))
                        .set_cell("attribute_id", Cell::Id(attribute.ids()[0])),
                ],
            )
            .await
            .unwrap();
        let configured = templates
            .search(
                &mut tx,
                &erp_sdk::Domain::condition(
                    "name",
                    erp_sdk::Operator::In,
                    vec![
                        "Parent product",
                        "Branch product",
                        "Shared product",
                        "Secret X Product",
                    ],
                )
                .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(configured.len(), 4);
        tx.env()
            .records("product.template.attribute.line")
            .unwrap()
            .create(
                &mut tx,
                configured
                    .ids()
                    .iter()
                    .map(|id| {
                        RawVals::new()
                            .set_cell("product_tmpl_id", Cell::Id(*id))
                            .set_cell("attribute_id", Cell::Id(attribute.ids()[0]))
                            .set_cell("value_ids", Cell::Ids(value.rec_ids().to_vec().into()))
                    })
                    .collect(),
            )
            .await
            .unwrap();
        tx.commit().await.unwrap();
        drop(tx);

        let mut utx = orm.begin(UserId::new(user).unwrap()).await.unwrap();
        // while the unrelated company's line remains outside the count.
        let scoped_attribute = utx
            .env()
            .records("product.attribute")
            .unwrap()
            .browse(attribute.ids().iter().copied())
            .unwrap();
        assert_eq!(
            scoped_attribute
                .cell(&mut utx, "number_related_products")
                .await
                .unwrap(),
            Cell::Int(3)
        );
        let visible = utx.env().records("product.template").unwrap();
        let found = visible
            .search(&mut utx, &erp_sdk::Domain::constant(true))
            .await
            .unwrap();
        let mut names = Vec::new();
        for id in found.ids() {
            let rec = visible.browse([id]).unwrap();
            if let Cell::Str(n) = rec.cell(&mut utx, "name").await.unwrap() {
                names.push(n.to_string());
            }
        }
        names.sort();
        assert_eq!(
            names,
            ["Branch product", "Parent product", "Shared product"],
            "a branch user sees its own company, the parent company and shared products, not another company"
        );

        // pricelist rules follow their pricelist's company (N-M1: no rule on a missing field)
        let visible_items = utx
            .env()
            .records("product.pricelist.item")
            .unwrap()
            .search(&mut utx, &erp_sdk::Domain::constant(true))
            .await
            .unwrap();
        assert_eq!(
            visible_items.ids(),
            vec![parent_item],
            "a branch user reads the parent company's pricelist rules, not another company's"
        );
        let product = utx
            .env()
            .records("product.product")
            .unwrap()
            .browse([shared_variant])
            .unwrap();
        let eligible: erp_orm::Records = product
            .call(
                &mut utx,
                "_get_filtered_sellers",
                (erp_addon_product::SellerQuery::default().with_quantity(None),),
            )
            .await
            .unwrap();
        assert_eq!(
            eligible.ids(),
            vec![supplier_ids[1], supplier_ids[3]],
            "a real branch user selects branch/shared rows, excluding readable ancestor rows and hidden unrelated rows"
        );

        // same barcode in a disjoint company is allowed
        let ok = visible
            .create(
                &mut utx,
                vec![
                    RawVals::new()
                        .set_cell("name", Cell::Str("Branch twin".into()))
                        .set_cell("company_id", Cell::Id(branch))
                        .set_cell("barcode", Cell::Str("SECRET-X".into())),
                ],
            )
            .await;
        assert!(ok.is_ok(), "{:?}", ok.err().map(|e| e.message().to_owned()));
        utx.rollback().await.unwrap();

        // a shared product collides with every company: the error must not name the hidden product
        let mut utx = orm.begin(UserId::new(user).unwrap()).await.unwrap();
        let visible = utx.env().records("product.template").unwrap();
        let err = visible
            .create(
                &mut utx,
                vec![
                    RawVals::new()
                        .set_cell("name", Cell::Str("Shared twin".into()))
                        .set_cell("barcode", Cell::Str("SECRET-X".into())),
                ],
            )
            .await
            .expect_err("the barcode is used by a product of another company");
        assert_eq!(err.kind(), erp_fields::ErrorKind::Validation);
        assert!(
            !err.message().contains("Secret X Product"),
            "the error discloses a product the user cannot read: {}",
            err.message()
        );
        assert!(err.message().contains("SECRET-X"), "{}", err.message());
        utx.rollback().await.unwrap();
        db.cleanup().await.unwrap();
    });
}

/// Installed-schema upgrade exercise; legacy shape/version are simulated explicitly.
/// This does not claim an old-binary install was executed. The last case upgrades `base`, `product`
/// and `web` in one run, as a deployment does: `base`'s schema step comes first and must leave the
/// vendor table to `product`'s step, after its pre-migration filled the new required unit.
/// changes its table, also when `base` is upgraded with it)
#[test]
fn supplier_unit_upgrade_preserves_terms_and_refuses_invalid_sources() {
    big_stack(async {
        for (invalid, modules) in [
            (false, &["product"][..]),
            (true, &["product"][..]),
            (false, &["base", "product", "web"][..]),
        ] {
            let db = TestDb::create().await.unwrap();
            let (system, orm) = install(&db).await;
            let main = xid(&orm, "base", "main_company").await;
            let mut tx = orm.begin(SUPERUSER_ID).await.unwrap();
            let env = tx.env().with_company(main).unwrap();
            let vendor = env
                .records("res.partner")
                .unwrap()
                .create(
                    &mut tx,
                    vec![RawVals::new().set_cell("name", Cell::Str("Upgrade vendor".into()))],
                )
                .await
                .unwrap()
                .ids()[0];
            let template = env
                .records("product.template")
                .unwrap()
                .create(
                    &mut tx,
                    vec![RawVals::new().set_cell("name", Cell::Str("Upgrade part".into()))],
                )
                .await
                .unwrap();
            let template_id = template.ids()[0];
            let unit = template.cell(&mut tx, "uom_id").await.unwrap();
            let row = env
                .records("product.supplierinfo")
                .unwrap()
                .create(
                    &mut tx,
                    vec![
                        RawVals::new()
                            .set_cell("partner_id", Cell::Id(vendor))
                            .set_cell("product_tmpl_id", Cell::Id(template_id))
                            .set_cell("company_id", Cell::Null)
                            .set_cell("price", Cell::Decimal(erp_sdk::Decimal::new(1234, 2))),
                    ],
                )
                .await
                .unwrap()
                .ids()[0];
            tx.flush().await.unwrap();
            tx.batch(
                "ALTER TABLE product_supplierinfo DROP COLUMN uom_id;
                ALTER TABLE product_supplierinfo ALTER COLUMN min_qty DROP NOT NULL;
                UPDATE product_supplierinfo SET min_qty = NULL;
                UPDATE ir_module_module SET latest_version = '1.0.0' WHERE name = 'product';",
            )
            .await
            .unwrap();
            if invalid {
                tx.batch("ALTER TABLE product_template ALTER COLUMN uom_id DROP NOT NULL")
                    .await
                    .unwrap();
                tx.execute(
                    "UPDATE product_template SET uom_id = NULL WHERE id=$1",
                    &[&template_id],
                )
                .await
                .unwrap();
            }
            tx.commit().await.unwrap();
            let env = system.system_env(Context::new());
            let result = system
                .button_immediate_upgrade(
                    &env,
                    &modules
                        .iter()
                        .map(|m| ModuleName::new(*m).unwrap())
                        .collect::<Vec<_>>(),
                )
                .await;
            if invalid {
                let error = match result {
                    Err(error) => error,
                    Ok(_) => panic!("bad legacy product link must refuse upgrade"),
                };
                let error = match error {
                    erp_modules::Error::StepFailed { source, .. } => *source,
                    other => other,
                };
                match error {
                    erp_modules::Error::MigrationFailed { source, .. } => {
                        assert_eq!(source.kind(), erp_sdk::ErrorKind::Validation);
                        assert_eq!(
                            source.message(),
                            format!(
                                "Vendor unit migration refused 1 supplier rows with missing or inconsistent product/unit links; first IDs: {row}."
                            )
                        );
                    }
                    other => panic!("unexpected upgrade error: {other:?}"),
                }
                let client = db.pool().get().await.unwrap();
                let column: bool = client.query_one("SELECT EXISTS(SELECT 1 FROM pg_attribute WHERE attrelid='product_supplierinfo'::regclass AND attname='uom_id' AND NOT attisdropped)",&[]).await.unwrap().get(0);
                assert!(
                    !column,
                    "failed lifecycle must roll back the added unit column"
                );
                let version: String = client
                    .query_one(
                        "SELECT latest_version FROM ir_module_module WHERE name='product'",
                        &[],
                    )
                    .await
                    .unwrap()
                    .get(0);
                assert_eq!(version, "1.0.0");
            } else {
                let upgraded = result.unwrap_or_else(|e| panic!("upgrade of {modules:?}: {e:?}"));
                assert!(
                    upgraded.post_commit.is_clean(),
                    "{:?}",
                    upgraded.post_commit
                );
                for module in modules {
                    assert!(
                        upgraded.upgraded.iter().any(|m| m.as_str() == *module),
                        "{module} upgraded in {:?}",
                        upgraded.upgraded
                    );
                }
                let mut tx = upgraded.orm.begin(SUPERUSER_ID).await.unwrap();
                let required: String = tx
                    .query(
                        "SELECT is_nullable::text FROM information_schema.columns \
                         WHERE table_name = 'product_supplierinfo' AND column_name = 'uom_id'",
                        &[],
                    )
                    .await
                    .unwrap()[0]
                    .get(0);
                assert_eq!(required, "NO", "uom_id ends NOT NULL");
                let row = tx
                    .env()
                    .records("product.supplierinfo")
                    .unwrap()
                    .browse([row])
                    .unwrap();
                assert_eq!(row.cell(&mut tx, "uom_id").await.unwrap(), unit);
                assert_eq!(row.cell(&mut tx, "company_id").await.unwrap(), Cell::Null);
                assert_eq!(
                    row.cell(&mut tx, "price").await.unwrap(),
                    Cell::Decimal(erp_sdk::Decimal::new(1234, 2))
                );
                assert_eq!(
                    row.cell(&mut tx, "min_qty").await.unwrap(),
                    Cell::Decimal(erp_sdk::Decimal::ZERO)
                );
                tx.rollback().await.unwrap();
                drop(tx);
                drop(upgraded);
            }
            drop(system);
            drop(orm);
            db.cleanup().await.unwrap();
        }
    });
}

struct Host;
impl RpcHost for Host {
    fn language_active(&self, code: &str) -> erp_fields::Result<bool> {
        Ok(code == "en_US")
    }
    fn has_capability(
        &self,
        _: &erp_orm::Principal,
        _: &erp_orm::Capability,
    ) -> erp_fields::Result<bool> {
        Ok(false)
    }
}

/// Every primary view the addon ships is served by the web client's `get_views` to a real product manager,
/// on desktop and phone (lesson: a view attribute the web client does not support reached the
/// dev/testing deployment because the install test read the arch text only).
#[test]
fn every_product_view_is_served_to_a_product_manager() {
    big_stack(async {
        let db = TestDb::builder().pool_size(8).create().await.unwrap();
        let (_system, installed) = install(&db).await;
        let source = PolicySource::build(Arc::clone(installed.registry()), db.pool().clone())
            .await
            .unwrap();
        let orm = Orm::builder(Arc::clone(installed.registry()), db.pool().clone())
            .generation_attachment(erp_orm::GenerationAttachment::new(
                Arc::clone(installed.registry()),
                installed
                    .env(SUPERUSER_ID, Context::new())
                    .generation_attachment::<erp_views::PublishedViewTypes>()
                    .unwrap(),
            ))
            .require_core_tables(erp_security::auth::core_tables())
            .require_core_tables(erp_addon_base::partner_hierarchy::core_tables())
            .resolver(Resolver::for_registry(installed.registry()).unwrap())
            .policy(Arc::new(source) as Arc<dyn erp_orm::PolicyProvider>)
            .impls(erp_modules::base_models::IMPLS.iter().copied())
            .constraints(erp_modules::base_models::CONSTRAINTS.iter().copied())
            .unlink_hook(erp_data::model_data::UNLINK_HOOK)
            .build()
            .unwrap();
        let main = xid(&orm, "base", "main_company").await;
        let system_group = xid(&orm, "base", "group_system").await;
        let manager_group = xid(&orm, "product", "group_product_manager").await;
        let mut tx = erp_testkit::begin_audited_fixture(&orm, SUPERUSER_ID)
            .await
            .unwrap();
        let users = tx.env().records("res.users").unwrap();
        for (login, group) in [
            ("views-admin", system_group),
            ("views-manager", manager_group),
        ] {
            users
                .create(
                    &mut tx,
                    vec![
                        RawVals::new()
                            .set_cell("name", Cell::Str(login.into()))
                            .set_cell("login", Cell::Str(login.into()))
                            .set_cell(
                                "password",
                                Cell::Str(format!("{login}-fixture-password").into()),
                            )
                            .set_cell("company_id", Cell::Id(main))
                            .set_commands(
                                "company_ids",
                                [Command::Set(vec![RecId::from_real(main).unwrap()])],
                            )
                            .set_commands(
                                "group_ids",
                                [Command::Set(vec![RecId::from_real(group).unwrap()])],
                            ),
                    ],
                )
                .await
                .unwrap();
        }
        tx.commit().await.unwrap();
        drop(tx);

        let auth = Auth::new(
            orm.clone(),
            erp_security::auth::AuthConfig::DEFAULT,
            HashPool::global(),
        )
        .await
        .unwrap();
        let logged = auth
            .authenticate(LoginRequest::new(
                "views-manager",
                "views-manager-fixture-password",
                ClientAddr::InProcess("product-views-test"),
            ))
            .await
            .unwrap();
        let mut begun = auth
            .begin_session(logged.session().secret(), CredentialOptions::new())
            .await
            .unwrap();
        let principal = begun.tx.env().principal().clone();
        begun.tx.rollback().await.unwrap();

        let mut tx = orm.begin(SUPERUSER_ID).await.unwrap();
        let rows = tx
            .query(
                "SELECT v.id, v.model, v.type FROM ir_ui_view v JOIN ir_model_data d \
                 ON d.model = 'ir.ui.view' AND d.res_id = v.id \
                 WHERE d.module = 'product' AND v.inherit_id IS NULL ORDER BY d.name",
                &[],
            )
            .await
            .unwrap();
        tx.rollback().await.unwrap();
        let views: Vec<(i64, String, String)> = rows
            .iter()
            .map(|r| {
                (
                    r.get::<_, i64>(0),
                    r.get::<_, String>(1),
                    r.get::<_, String>(2),
                )
            })
            .collect();
        assert!(views.len() >= 10, "product views: {views:?}");

        // onchange is not a read: the audit store must exist before the call
        {
            let mut audit_tx = orm
                .begin_opts(
                    erp_orm::BeginOptions::new(SUPERUSER_ID)
                        .isolation(erp_orm::Isolation::ReadCommitted)
                        .on_primary(),
                )
                .await
                .unwrap();
            audit_tx.install_audit_schema().await.unwrap();
            audit_tx.commit().await.unwrap();
        }
        let service = RpcService::new(orm.clone(), Host, RpcConfig::default());
        let mut tx = orm.begin(SUPERUSER_ID).await.unwrap();
        let env = tx.env().with_company(main).unwrap();
        let vendor = env
            .records("res.partner")
            .unwrap()
            .create(
                &mut tx,
                vec![RawVals::new().set_cell("name", Cell::Str("RPC vendor".into()))],
            )
            .await
            .unwrap()
            .ids()[0];
        let mut templates = Vec::new();
        for name in ["RPC supplier part", "RPC other part"] {
            templates.push(
                env.records("product.template")
                    .unwrap()
                    .create(
                        &mut tx,
                        vec![RawVals::new().set_cell("name", Cell::Str(name.into()))],
                    )
                    .await
                    .unwrap()
                    .ids()[0],
            );
        }
        let variant = env
            .records("product.product")
            .unwrap()
            .search(
                &mut tx,
                &erp_sdk::Domain::condition("product_tmpl_id", erp_sdk::Operator::Eq, templates[0])
                    .unwrap(),
            )
            .await
            .unwrap()
            .ids()[0];
        tx.commit().await.unwrap();
        let response = service.call(RpcCall::json2("/json/2/product.supplierinfo/create",
            serde_json::to_vec(&serde_json::json!({"vals_list":[{"partner_id":vendor,"product_id":variant,"price":"100","discount":"15","min_qty":"1.25"}]})).unwrap(),
            Caller::Principal(principal.clone()))).await;
        assert_eq!(
            response.status(),
            200,
            "{}",
            String::from_utf8_lossy(response.body())
        );
        let created: serde_json::Value = serde_json::from_slice(response.body()).unwrap();
        let supplier = created[0].as_i64().unwrap();
        let response = service.call(RpcCall::json2("/json/2/product.supplierinfo/read",
            serde_json::to_vec(&serde_json::json!({"ids":[supplier],"load":null,"fields":["product_tmpl_id","company_id","price_discounted","min_qty"]})).unwrap(),
            Caller::Principal(principal.clone()))).await;
        assert_eq!(
            response.status(),
            200,
            "{}",
            String::from_utf8_lossy(response.body())
        );
        let read: serde_json::Value = serde_json::from_slice(response.body()).unwrap();
        assert_eq!(read[0]["product_tmpl_id"], templates[0]);
        assert_eq!(read[0]["company_id"], main);
        assert_eq!(read[0]["price_discounted"], 85);
        assert_eq!(read[0]["min_qty"].to_string(), "1.25");
        let response = service.call(RpcCall::json2("/json/2/product.supplierinfo/onchange",
            serde_json::to_vec(&serde_json::json!({"ids":[supplier],"values":{"partner_id":vendor,"product_id":variant,"product_tmpl_id":templates[1]},"field_names":["product_tmpl_id"],"fields_spec":{"product_id":{},"product_tmpl_id":{},"uom_id":{}}})).unwrap(),
            Caller::Principal(principal.clone()))).await;
        assert_eq!(
            response.status(),
            200,
            "{}",
            String::from_utf8_lossy(response.body())
        );
        let onchange: serde_json::Value = serde_json::from_slice(response.body()).unwrap();
        assert_eq!(onchange["value"]["product_id"], false, "{onchange}");
        let mut tx = orm.begin(SUPERUSER_ID).await.unwrap();
        let stored = tx
            .env()
            .records("product.supplierinfo")
            .unwrap()
            .browse([supplier])
            .unwrap();
        assert_eq!(
            stored.cell(&mut tx, "product_id").await.unwrap(),
            Cell::Id(variant)
        );
        assert_eq!(
            stored.cell(&mut tx, "product_tmpl_id").await.unwrap(),
            Cell::Id(templates[0])
        );
        tx.rollback().await.unwrap();
        let mut refused = Vec::new();
        for (id, model, kind) in &views {
            for mobile in [false, true] {
                let response = service
                    .call(RpcCall::json2(
                        &format!("/json/2/{model}/get_views"),
                        serde_json::to_vec(&serde_json::json!({
                            "views": [[id, kind]], "wire_major": 1, "options": {"mobile": mobile}
                        }))
                        .unwrap(),
                        Caller::Principal(principal.clone()),
                    ))
                    .await;
                if response.status() != 200 {
                    refused.push(format!(
                        "{model} {kind} view {id} mobile={mobile}: {} {}",
                        response.status(),
                        String::from_utf8_lossy(response.body())
                    ));
                }
            }
        }
        assert!(
            refused.is_empty(),
            "views the web client refuses:\n{}",
            refused.join("\n")
        );

        // A one2many or many2many shown as a sub-list in a product form takes its columns from
        // the target model's list view, which the client asks for separately: each one must be
        // served too (the attribute lines of the product form had none).
        let mut tx = orm.begin(SUPERUSER_ID).await.unwrap();
        let sub_lists = tx
            .query(
                "SELECT f.model, f.name, f.relation, v.arch_db FROM ir_ui_view v \
                 JOIN ir_model_data d ON d.model = 'ir.ui.view' AND d.res_id = v.id \
                 JOIN ir_model_fields f ON f.model = v.model \
                 AND f.ttype IN ('one2many', 'many2many') \
                 WHERE d.module = 'product' AND v.type = 'form' ORDER BY f.model, f.name",
                &[],
            )
            .await
            .unwrap();
        tx.rollback().await.unwrap();
        let mut checked = Vec::new();
        for row in &sub_lists {
            let (model, field, relation, arch): (String, String, String, String) =
                (row.get(0), row.get(1), row.get(2), row.get(3));
            let tag = format!("<field name=\"{field}\"");
            let Some(start) = arch.find(&tag) else {
                continue;
            };
            let node = &arch[start..start + arch[start..].find('>').unwrap()];
            if node.contains("widget=") {
                continue; // tags, counters and other widgets do not render a list
            }
            checked.push(format!("{model}.{field}"));
            let response = service
                .call(RpcCall::json2(
                    &format!("/json/2/{relation}/get_views"),
                    serde_json::to_vec(&serde_json::json!({
                        "views": [[null, "list"]], "wire_major": 1, "options": {}
                    }))
                    .unwrap(),
                    Caller::Principal(principal.clone()),
                ))
                .await;
            if response.status() != 200 {
                refused.push(format!(
                    "{model}.{field} list of {relation}: {} {}",
                    response.status(),
                    String::from_utf8_lossy(response.body())
                ));
            }
        }
        for field in ["attribute_line_ids", "attribute_value_ids"] {
            assert!(
                checked.contains(&format!("product.template.{field}")),
                "the {field} sub-list is checked: {checked:?}"
            );
        }
        // A markup is entered as a markup, not as a negative discount.
        let rules = strings(
            &orm,
            "SELECT arch_db FROM ir_ui_view WHERE model = 'product.pricelist.item'
             AND type IN ('form', 'list')",
        )
        .await;
        assert_eq!(rules.len(), 2);
        for arch in rules {
            for (field, kind) in [("price_discount", "discount"), ("price_markup", "markup")] {
                let shown = format!("name=\"{field}\" invisible=\"compute_price != '{kind}'\"");
                assert!(arch.contains(&shown), "{field} is shown for {kind}: {arch}");
            }
        }
        assert!(
            refused.is_empty(),
            "sub-lists without a list view:\n{}",
            refused.join("\n")
        );

        let mut tx = orm.begin(SUPERUSER_ID).await.unwrap();
        let template = tx
            .env()
            .records("product.template")
            .unwrap()
            .create(
                &mut tx,
                vec![RawVals::new().set_cell("name", Cell::Str("Variants button".into()))],
            )
            .await
            .unwrap()
            .ids()[0];
        tx.commit().await.unwrap();
        drop(tx);
        let opened = service
            .call(RpcCall::json2(
                "/json/2/product.template/action_open_variants",
                serde_json::to_vec(&serde_json::json!({"ids": [template]})).unwrap(),
                Caller::Principal(principal.clone()),
            ))
            .await;
        assert_eq!(
            opened.status(),
            200,
            "{}",
            String::from_utf8_lossy(opened.body())
        );
        let action: serde_json::Value = serde_json::from_slice(opened.body()).unwrap();
        let normalized = service
            .call(RpcCall::json2(
                "/json/2/product.template/erp_normalize_action_result",
                serde_json::to_vec(&serde_json::json!({"wire_major": 1, "result": action}))
                    .unwrap(),
                Caller::Principal(principal.clone()),
            ))
            .await;
        assert_eq!(
            normalized.status(),
            200,
            "the web client refuses the Variants action: {}",
            String::from_utf8_lossy(normalized.body())
        );
        let normalized: serde_json::Value = serde_json::from_slice(normalized.body()).unwrap();
        assert_eq!(
            normalized["result"]["model"],
            serde_json::json!("product.product"),
            "{normalized}"
        );
        assert_eq!(
            normalized["result"]["context"],
            serde_json::json!({"create": false, "default_product_tmpl_id": template}),
            "{normalized}"
        );

        // The variant list reads its value tags with the field's `display_attribute_name: False`
        // context (as the web client now sends it): "Black", not "Color: Black".
        let mut tx = orm.begin(SUPERUSER_ID).await.unwrap();
        let env = tx.env().clone();
        let color = env
            .records("product.attribute")
            .unwrap()
            .create(
                &mut tx,
                vec![RawVals::new().set_cell("name", Cell::Str("Color".into()))],
            )
            .await
            .unwrap()
            .rec_ids()[0]
            .get();
        let mut values: Vec<RecId> = Vec::new();
        for name in ["Black", "White"] {
            values.push(
                env.records("product.attribute.value")
                    .unwrap()
                    .create(
                        &mut tx,
                        vec![
                            RawVals::new()
                                .set_cell("name", Cell::Str(name.into()))
                                .set_cell("attribute_id", Cell::Id(color)),
                        ],
                    )
                    .await
                    .unwrap()
                    .rec_ids()[0],
            );
        }
        let shirt = env
            .records("product.template")
            .unwrap()
            .create(
                &mut tx,
                vec![RawVals::new().set_cell("name", Cell::Str("Tag shirt".into()))],
            )
            .await
            .unwrap()
            .rec_ids()[0]
            .get();
        env.records("product.template.attribute.line")
            .unwrap()
            .create(
                &mut tx,
                vec![
                    RawVals::new()
                        .set_cell("product_tmpl_id", Cell::Id(shirt))
                        .set_cell("attribute_id", Cell::Id(color))
                        .set_cell("value_ids", Cell::Ids(values.into())),
                ],
            )
            .await
            .unwrap();
        tx.commit().await.unwrap();
        drop(tx);
        let tags = |context: Option<serde_json::Value>| {
            let mut item = serde_json::json!({"fields": {"display_name": {}}});
            if let Some(context) = context {
                item["context"] = context;
            }
            serde_json::json!({
                "domain": [["product_tmpl_id", "=", shirt]],
                "specification": {"product_template_attribute_value_ids": item},
                "order": "id asc",
            })
        };
        let mut names = Vec::new();
        for context in [
            Some(serde_json::json!({"display_attribute_name": false})),
            None,
        ] {
            let read = service
                .call(RpcCall::json2(
                    "/json/2/product.product/web_search_read",
                    serde_json::to_vec(&tags(context)).unwrap(),
                    Caller::Principal(principal.clone()),
                ))
                .await;
            assert_eq!(
                read.status(),
                200,
                "{}",
                String::from_utf8_lossy(read.body())
            );
            let read: serde_json::Value = serde_json::from_slice(read.body()).unwrap();
            let mut shown: Vec<String> = read["records"]
                .as_array()
                .unwrap()
                .iter()
                .flat_map(|row| {
                    row["product_template_attribute_value_ids"]
                        .as_array()
                        .unwrap()
                        .clone()
                })
                .map(|tag| tag["display_name"].as_str().unwrap().to_owned())
                .collect();
            shown.sort();
            names.push(shown);
        }
        assert_eq!(
            names[0],
            ["Black", "White"],
            "with the view's field context"
        );
        assert_eq!(names[1], ["Color: Black", "Color: White"], "without it");

        // the variant's computes run on a record that has no database id yet.
        let relation = serde_json::json!({"fields": {"display_name": {}}});
        let onchange = serde_json::json!({
            "ids": [],
            "values": {},
            "field_names": [],
            "fields_spec": {
                "name": {}, "product_tmpl_id": relation, "default_code": {}, "barcode": {},
                "lst_price": {}, "price_extra": {}, "standard_price": {}, "uom_id": relation,
                "active": {},
                "product_template_attribute_value_ids": {
                    "fields": {"display_name": {}},
                    "context": {"display_attribute_name": false},
                },
            },
        });
        let changed = service
            .call(RpcCall::json2(
                "/json/2/product.product/onchange",
                serde_json::to_vec(&onchange).unwrap(),
                Caller::Principal(principal.clone()),
            ))
            .await;
        let body = String::from_utf8_lossy(changed.body()).into_owned();
        assert_eq!(changed.status(), 200, "{body}");
        let changed: serde_json::Value = serde_json::from_slice(changed.body()).unwrap();
        assert!(changed["value"].is_object(), "{changed}");

        // finds through a menu whose window action has a form view for `product.attribute`.
        let routed = strings(
            &orm,
            "SELECT a.res_model || ':' || a.view_mode FROM ir_ui_menu m \
             JOIN ir_model_data d ON d.model = 'ir.ui.menu' AND d.res_id = m.id \
             JOIN ir_act_window a ON m.action = 'ir.actions.act_window,' || a.id \
             WHERE d.module = 'product' AND d.name = 'menu_product_attribute'",
        )
        .await;
        assert_eq!(routed, ["product.attribute:list,form"]);
        db.cleanup().await.unwrap();
    });
}

#[test]
fn product_and_stock_install_together() {
    big_stack(async {
        let db = TestDb::create().await.unwrap();
        let mut index = AddonIndex::new(true);
        index.add_dev_path(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .parent()
                .unwrap()
                .parent()
                .unwrap()
                .join("addons"),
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
        let system = ModuleSystem::builder(db.pool().clone(), index)
            .require_sql_objects([&erp_addon_stock::schema_guards::MANIFEST])
            .native_artifact_identities(identities)
            .view_types(erp_addon_web::view_type_contributions())
            .require_core_tables(erp_security::auth::core_tables())
            .require_core_tables(erp_addon_base::partner_hierarchy::core_tables())
            .code([
                &erp_addon_base::ADDON,
                &erp_addon_web::ADDON,
                &erp_addon_uom::ADDON,
                &erp_addon_product::ADDON,
                &erp_addon_barcodes::ADDON,
                &erp_addon_barcodes_gs1_nomenclature::ADDON,
                &erp_addon_stock::ADDON,
                &erp_addon_reporting::ADDON,
            ])
            .build()
            .unwrap();
        let _init = system.initialize(InitOptions::new()).await.unwrap();
        let env = system.system_env(Context::new());
        let installed = system
            .button_immediate_install(&env, &[ModuleName::new("stock").unwrap()])
            .await
            .unwrap();
        assert!(
            installed.post_commit.is_clean(),
            "{:?}",
            installed.post_commit
        );
        let states = strings(
            &installed.orm,
            "SELECT name || '=' || state FROM ir_module_module \
             WHERE name IN ('uom','product','barcodes','barcodes_gs1_nomenclature','stock') ORDER BY name",
        )
        .await;
        assert_eq!(
            states,
            [
                "barcodes=installed",
                "barcodes_gs1_nomenclature=installed",
                "product=installed",
                "stock=installed",
                "uom=installed"
            ]
        );
        let tables = strings(
            &installed.orm,
            "SELECT table_name FROM information_schema.tables WHERE table_schema='public' \
             AND table_name IN ('product_template','product_product','product_uom') ORDER BY table_name",
        )
        .await;
        assert_eq!(
            tables,
            ["product_product", "product_template", "product_uom"]
        );
        db.cleanup().await.unwrap();
    });
}

#[path = "product_install/packaging_units.rs"]
mod packaging_units;

#[path = "product_install/access.rs"]
mod access;

#[path = "product_install/upgrade_from_main.rs"]
mod upgrade_from_main;

#[path = "product_install/images.rs"]
mod images;

#[test]
fn installed_product_labels_respect_supplier_acl_on_rpc_and_relations() {
    big_stack(async {
        let db = TestDb::create().await.unwrap();
        let (_system, installed) = install(&db).await;
        let main = xid(&installed, "base", "main_company").await;
        let group = xid(&installed, "base", "group_user").await;
        let unit = xid(&installed, "uom", "product_uom_unit").await;
        let mut seed = erp_testkit::begin_audited_fixture(&installed, SUPERUSER_ID)
            .await
            .unwrap();
        let env = seed.env().with_company(main).unwrap();
        let currency = env
            .records("res.company")
            .unwrap()
            .browse([main])
            .unwrap()
            .cell(&mut seed, "currency_id")
            .await
            .unwrap();
        let template = env
            .records("product.template")
            .unwrap()
            .create(
                &mut seed,
                vec![
                    RawVals::new()
                        .set_cell("name", Cell::Str("Public chair".into()))
                        .set_cell("default_code", Cell::Str("PUBLIC".into())),
                ],
            )
            .await
            .unwrap();
        let variant = env
            .records("product.product")
            .unwrap()
            .search(
                &mut seed,
                &erp_sdk::Domain::condition(
                    "product_tmpl_id",
                    erp_sdk::Operator::Eq,
                    template.ids()[0],
                )
                .unwrap(),
            )
            .await
            .unwrap();
        let vendor = env
            .records("res.partner")
            .unwrap()
            .create(
                &mut seed,
                vec![RawVals::new().set_cell("name", Cell::Str("Label vendor".into()))],
            )
            .await
            .unwrap()
            .ids()[0];
        env.records("product.supplierinfo")
            .unwrap()
            .create(
                &mut seed,
                vec![
                    RawVals::new()
                        .set_cell("partner_id", Cell::Id(vendor))
                        .set_cell("product_tmpl_id", Cell::Id(template.ids()[0]))
                        .set_cell("product_id", Cell::Id(variant.ids()[0]))
                        .set_cell("currency_id", currency)
                        .set_cell("company_id", Cell::Id(main))
                        .set_cell("product_code", Cell::Str("PRIVATE".into()))
                        .set_cell(
                            "product_name",
                            Cell::Str("Private supplier description".into()),
                        ),
                ],
            )
            .await
            .unwrap();
        let packaging = env
            .records("product.uom")
            .unwrap()
            .create(
                &mut seed,
                vec![
                    RawVals::new()
                        .set_cell("product_id", Cell::Id(variant.ids()[0]))
                        .set_cell("uom_id", Cell::Id(unit))
                        .set_cell("barcode", Cell::Str("LABEL-HOLDER".into())),
                ],
            )
            .await
            .unwrap()
            .ids()[0];
        let admin_group = xid(&installed, "base", "group_system").await;
        env.records("res.users")
            .unwrap()
            .create(
                &mut seed,
                vec![
                    RawVals::new()
                        .set_cell("name", Cell::Str("Label admin".into()))
                        .set_cell("login", Cell::Str("label-admin".into()))
                        .set_cell("company_id", Cell::Id(main))
                        .set_commands(
                            "company_ids",
                            [Command::Set(vec![RecId::from_real(main).unwrap()])],
                        )
                        .set_commands(
                            "group_ids",
                            [Command::Set(vec![RecId::from_real(admin_group).unwrap()])],
                        ),
                ],
            )
            .await
            .unwrap();
        let user = env
            .records("res.users")
            .unwrap()
            .create(
                &mut seed,
                vec![
                    RawVals::new()
                        .set_cell("name", Cell::Str("Label reader".into()))
                        .set_cell("login", Cell::Str("label-reader".into()))
                        .set_cell("company_id", Cell::Id(main))
                        .set_commands(
                            "company_ids",
                            [Command::Set(vec![RecId::from_real(main).unwrap()])],
                        )
                        .set_commands(
                            "group_ids",
                            [Command::Set(vec![RecId::from_real(group).unwrap()])],
                        ),
                ],
            )
            .await
            .unwrap()
            .ids()[0];
        seed.commit().await.unwrap();
        drop(seed);
        let allowed_orm = product_policy_orm(&installed, &db).await;
        let mut switched = allowed_orm.begin(SUPERUSER_ID).await.unwrap();
        let switched_env = switched
            .env()
            .with_user(user)
            .with_context([("partner_id", erp_sdk::Value::Int(vendor))]);
        assert!(
            switched_env.companies().unwrap().is_empty(),
            "fixture must use an unresolved switch without explicit companies"
        );
        assert_eq!(
            switched
                .companies(&switched_env)
                .await
                .unwrap()
                .iter()
                .map(|id| id.get())
                .collect::<Vec<_>>(),
            [main]
        );
        let visible = switched_env
            .records("product.product")
            .unwrap()
            .browse(variant.ids().iter().copied())
            .unwrap();
        assert_eq!(
            visible.cell(&mut switched, "display_name").await.unwrap(),
            Cell::Str("[PRIVATE] Private supplier description".into())
        );
        switched.rollback().await.unwrap();
        drop(switched);
        drop(allowed_orm);
        // Remove actual installed read ACLs, rather than assuming the base user lacks them.
        let mut seed = installed.begin(SUPERUSER_ID).await.unwrap();
        seed.execute("DELETE FROM ir_access WHERE model_id IN (SELECT id FROM ir_model WHERE model = 'product.supplierinfo') AND operation = 'r'", &[]).await.unwrap();
        seed.commit().await.unwrap();
        drop(seed);
        let orm = product_policy_orm(&installed, &db).await;
        let mut tx = orm.begin(UserId::new(user).unwrap()).await.unwrap();
        assert!(
            !tx.env()
                .records("product.supplierinfo")
                .unwrap()
                .has_access(&mut tx, erp_orm::Operation::Read)
                .await
                .unwrap()
        );
        let reader = tx
            .env()
            .clone()
            .with_context([("partner_id", erp_sdk::Value::Int(vendor))]);
        let product = reader
            .records("product.product")
            .unwrap()
            .browse(variant.ids().iter().copied())
            .unwrap();
        for (field, expected) in [
            ("display_name", "[PUBLIC] Public chair"),
            ("code", "PUBLIC"),
            ("partner_ref", "[PUBLIC] Public chair"),
        ] {
            assert_eq!(
                product.cell(&mut tx, field).await.unwrap(),
                Cell::Str(expected.into())
            );
        }
        let linked = reader
            .records("product.uom")
            .unwrap()
            .browse([packaging])
            .unwrap()
            .read(&mut tx, &["product_id"])
            .await
            .unwrap();
        assert_eq!(
            linked[0]["product_id"],
            erp_sdk::Value::list([
                erp_sdk::Value::Int(variant.ids()[0]),
                erp_sdk::Value::str("[PUBLIC] Public chair")
            ])
        );
        let principal = tx.env().principal().clone();
        tx.rollback().await.unwrap();
        drop(tx);
        let service = RpcService::new(orm, Host, RpcConfig::default());
        let response = service.call(RpcCall::json2("/json/2/product.product/read",
            serde_json::to_vec(&serde_json::json!({"ids": [variant.ids()[0]], "fields": ["display_name", "code", "partner_ref"], "context": {"partner_id": vendor}})).unwrap(), Caller::Principal(principal))).await;
        assert_eq!(
            response.status(),
            200,
            "{}",
            String::from_utf8_lossy(response.body())
        );
        let result: serde_json::Value = serde_json::from_slice(response.body()).unwrap();
        assert_eq!(
            result[0]["display_name"], "[PUBLIC] Public chair",
            "{result}"
        );
        assert_eq!(result[0]["code"], "PUBLIC", "{result}");
        assert_eq!(
            result[0]["partner_ref"], "[PUBLIC] Public chair",
            "{result}"
        );
        db.cleanup().await.unwrap();
    });
}

/// the label its reader may see)
///
/// A debugging internal user (`base.group_no_one`) is denied a product by a record rule while
/// `partner_id` of a vendor with a supplier row is in the context: the error lists the product by
/// the vendor label while the user may read supplier rows, and by the public label once that read
/// access is removed (cycle 12 review round 3, M1: the listing read the label as superuser).
#[test]
fn installed_access_error_lists_a_product_by_the_label_its_reader_may_see() {
    big_stack(async {
        let db = TestDb::create().await.unwrap();
        let (_system, installed) = install(&db).await;
        let main = xid(&installed, "base", "main_company").await;
        let internal = xid(&installed, "base", "group_user").await;
        let mut seed = erp_testkit::begin_audited_fixture(&installed, SUPERUSER_ID)
            .await
            .unwrap();
        let env = seed.env().with_company(main).unwrap();
        // the install does not seed `base.group_no_one`: name a group so before the policy compiles
        let no_one = env
            .records("res.groups")
            .unwrap()
            .create(
                &mut seed,
                vec![RawVals::new().set_cell("name", Cell::Str("Technical features".into()))],
            )
            .await
            .unwrap()
            .ids()[0];
        env.records("ir.model.data")
            .unwrap()
            .create(
                &mut seed,
                vec![
                    RawVals::new()
                        .set_cell("module", Cell::Str("base".into()))
                        .set_cell("name", Cell::Str("group_no_one".into()))
                        .set_cell("model", Cell::Str("res.groups".into()))
                        .set_cell("res_id", Cell::Id(no_one))
                        .set_cell("noupdate", Cell::Bool(true)),
                ],
            )
            .await
            .unwrap();
        let currency = env
            .records("res.company")
            .unwrap()
            .browse([main])
            .unwrap()
            .cell(&mut seed, "currency_id")
            .await
            .unwrap();
        let template = env
            .records("product.template")
            .unwrap()
            .create(
                &mut seed,
                vec![
                    RawVals::new()
                        .set_cell("name", Cell::Str("Public chair".into()))
                        .set_cell("default_code", Cell::Str("PUBLIC".into())),
                ],
            )
            .await
            .unwrap();
        let variant = env
            .records("product.product")
            .unwrap()
            .search(
                &mut seed,
                &erp_sdk::Domain::condition(
                    "product_tmpl_id",
                    erp_sdk::Operator::Eq,
                    template.ids()[0],
                )
                .unwrap(),
            )
            .await
            .unwrap()
            .ids()[0];
        let vendor = env
            .records("res.partner")
            .unwrap()
            .create(
                &mut seed,
                vec![RawVals::new().set_cell("name", Cell::Str("Label vendor".into()))],
            )
            .await
            .unwrap()
            .ids()[0];
        env.records("product.supplierinfo")
            .unwrap()
            .create(
                &mut seed,
                vec![
                    RawVals::new()
                        .set_cell("partner_id", Cell::Id(vendor))
                        .set_cell("product_tmpl_id", Cell::Id(template.ids()[0]))
                        .set_cell("product_id", Cell::Id(variant))
                        .set_cell("currency_id", currency)
                        .set_cell("company_id", Cell::Id(main))
                        .set_cell("product_code", Cell::Str("PRIVATE".into()))
                        .set_cell(
                            "product_name",
                            Cell::Str("Private supplier description".into()),
                        ),
                ],
            )
            .await
            .unwrap();
        // a user write needs an administrator to remain (as in the test above)
        let admin_group = xid(&installed, "base", "group_system").await;
        env.records("res.users")
            .unwrap()
            .create(
                &mut seed,
                vec![
                    RawVals::new()
                        .set_cell("name", Cell::Str("Debug admin".into()))
                        .set_cell("login", Cell::Str("debug-admin".into()))
                        .set_cell("company_id", Cell::Id(main))
                        .set_commands(
                            "company_ids",
                            [Command::Set(vec![RecId::from_real(main).unwrap()])],
                        )
                        .set_commands(
                            "group_ids",
                            [Command::Set(vec![RecId::from_real(admin_group).unwrap()])],
                        ),
                ],
            )
            .await
            .unwrap();
        let user = env
            .records("res.users")
            .unwrap()
            .create(
                &mut seed,
                vec![
                    RawVals::new()
                        .set_cell("name", Cell::Str("Debug reader".into()))
                        .set_cell("login", Cell::Str("debug-reader".into()))
                        .set_cell("company_id", Cell::Id(main))
                        .set_commands(
                            "company_ids",
                            [Command::Set(vec![RecId::from_real(main).unwrap()])],
                        )
                        .set_commands(
                            "group_ids",
                            [Command::Set(vec![
                                RecId::from_real(internal).unwrap(),
                                RecId::from_real(no_one).unwrap(),
                            ])],
                        ),
                ],
            )
            .await
            .unwrap()
            .ids()[0];
        // a global record rule that hides this one product from read
        seed.execute(
            "INSERT INTO ir_access (name, model_id, group_id, operation, domain, active) \
             SELECT 'hide the label product', id, NULL, 'r', $1, true FROM ir_model \
             WHERE model = 'product.product'",
            &[&format!("[('id', '!=', {variant})]")],
        )
        .await
        .unwrap();
        seed.commit().await.unwrap();
        drop(seed);
        // the access error of a read of the product, as the debugging reader with the vendor in context
        let denied = async |orm: &Orm| {
            let mut tx = orm.begin(UserId::new(user).unwrap()).await.unwrap();
            let reader = tx
                .env()
                .with_debug(true)
                .with_context([("partner_id", erp_sdk::Value::Int(vendor))]);
            let error = reader
                .records("product.product")
                .unwrap()
                .browse([variant])
                .unwrap()
                .cell(&mut tx, "display_name")
                .await
                .unwrap_err();
            tx.rollback().await.unwrap();
            assert_eq!(error.kind(), erp_sdk::ErrorKind::Access, "{error}");
            error.message().to_owned()
        };
        let with_supplier_read = denied(&product_policy_orm(&installed, &db).await).await;
        assert!(
            with_supplier_read.contains("[PRIVATE] Private supplier description"),
            "{with_supplier_read}"
        );
        let mut seed = installed.begin(SUPERUSER_ID).await.unwrap();
        seed.execute("DELETE FROM ir_access WHERE model_id IN (SELECT id FROM ir_model WHERE model = 'product.supplierinfo') AND operation = 'r'", &[]).await.unwrap();
        seed.commit().await.unwrap();
        drop(seed);
        let without = denied(&product_policy_orm(&installed, &db).await).await;
        assert!(
            without.contains(&format!(
                "[PUBLIC] Public chair (product.product: {variant})"
            )),
            "{without}"
        );
        assert!(
            !without.contains("PRIVATE") && !without.contains("Private supplier description"),
            "{without}"
        );
        db.cleanup().await.unwrap();
    });
}

async fn product_policy_orm(installed: &Orm, db: &TestDb) -> Orm {
    let source = PolicySource::build(Arc::clone(installed.registry()), db.pool().clone())
        .await
        .unwrap();
    Orm::builder(Arc::clone(installed.registry()), db.pool().clone())
        .require_core_tables(erp_security::auth::core_tables())
        .require_core_tables(erp_addon_base::partner_hierarchy::core_tables())
        .resolver(Resolver::for_registry(installed.registry()).unwrap())
        .policy(Arc::new(source) as Arc<dyn erp_orm::PolicyProvider>)
        .impls(erp_modules::base_models::IMPLS.iter().copied())
        .constraints(erp_modules::base_models::CONSTRAINTS.iter().copied())
        .unlink_hook(erp_data::model_data::UNLINK_HOOK)
        .build()
        .unwrap()
}

/// custom text of a foreign product)
#[test]
fn custom_attribute_values_enforce_creator_access() {
    custom_attribute_access_case(false);
}

#[test]
fn attribute_counts_preserve_parent_company_policy() {
    custom_attribute_access_case(true);
}

fn custom_attribute_access_case(check_count: bool) {
    big_stack(async move {
        let db = TestDb::create().await.unwrap();
        let (_system, installed) = install(&db).await;
        let source = PolicySource::build(Arc::clone(installed.registry()), db.pool().clone())
            .await
            .unwrap();
        let orm = Orm::builder(Arc::clone(installed.registry()), db.pool().clone())
            .require_core_tables(erp_security::auth::core_tables())
            .require_core_tables(erp_addon_base::partner_hierarchy::core_tables())
            .resolver(Resolver::for_registry(installed.registry()).unwrap())
            .policy(Arc::new(source) as Arc<dyn erp_orm::PolicyProvider>)
            .impls(erp_modules::base_models::IMPLS.iter().copied())
            .constraints(erp_modules::base_models::CONSTRAINTS.iter().copied())
            .unlink_hook(erp_data::model_data::UNLINK_HOOK)
            .build()
            .unwrap();
        let company = xid(&orm, "base", "main_company").await;
        let system_group = xid(&orm, "base", "group_system").await;
        let user_group = xid(&orm, "base", "group_user").await;
        let manager_group = xid(&orm, "product", "group_product_manager").await;
        let mut tx = erp_testkit::begin_audited_fixture(&orm, SUPERUSER_ID)
            .await
            .unwrap();
        let env = tx.env().clone();
        let mut user_ids = Vec::new();
        for (name, group) in [
            ("custom-admin", system_group),
            ("custom-reader", user_group),
            ("custom-manager", manager_group),
        ] {
            let user = env
                .records("res.users")
                .unwrap()
                .create(
                    &mut tx,
                    vec![
                        RawVals::new()
                            .set_cell("name", Cell::Str(name.into()))
                            .set_cell("login", Cell::Str(name.into()))
                            .set_cell("company_id", Cell::Id(company))
                            .set_commands(
                                "company_ids",
                                [Command::Set(vec![RecId::from_real(company).unwrap()])],
                            )
                            .set_commands(
                                "group_ids",
                                [Command::Set(vec![RecId::from_real(group).unwrap()])],
                            ),
                    ],
                )
                .await
                .unwrap();
            user_ids.push(user.ids()[0]);
        }
        let a = env
            .records("product.attribute")
            .unwrap()
            .create(
                &mut tx,
                vec![RawVals::new().set_cell("name", Cell::Str("Engraving".into()))],
            )
            .await
            .unwrap();
        let v = env
            .records("product.attribute.value")
            .unwrap()
            .create(
                &mut tx,
                vec![
                    RawVals::new()
                        .set_cell("name", Cell::Str("Text".into()))
                        .set_cell("attribute_id", Cell::Id(a.ids()[0])),
                ],
            )
            .await
            .unwrap();
        let template = env
            .records("product.template")
            .unwrap()
            .create(
                &mut tx,
                vec![RawVals::new().set_cell("name", Cell::Str("Ring".into()))],
            )
            .await
            .unwrap();
        let line = env
            .records("product.template.attribute.line")
            .unwrap()
            .create(
                &mut tx,
                vec![
                    RawVals::new()
                        .set_cell("product_tmpl_id", Cell::Id(template.ids()[0]))
                        .set_cell("attribute_id", Cell::Id(a.ids()[0]))
                        .set_cell("value_ids", Cell::Ids(v.rec_ids().to_vec().into())),
                ],
            )
            .await
            .unwrap();
        let ptav = line
            .related(&mut tx, "product_template_value_ids")
            .await
            .unwrap()
            .ids()[0];
        let currency = env
            .records("res.company")
            .unwrap()
            .browse([company])
            .unwrap()
            .cell(&mut tx, "currency_id")
            .await
            .unwrap();
        let foreign = env
            .records("res.company")
            .unwrap()
            .create(
                &mut tx,
                vec![
                    RawVals::new()
                        .set_cell("name", Cell::Str("Foreign company".into()))
                        .set_cell("currency_id", currency),
                ],
            )
            .await
            .unwrap()
            .ids()[0];
        let private_attribute = env
            .records("product.attribute")
            .unwrap()
            .create(
                &mut tx,
                vec![RawVals::new().set_cell("name", Cell::Str("Private option".into()))],
            )
            .await
            .unwrap()
            .ids()[0];
        let private_value = env
            .records("product.attribute.value")
            .unwrap()
            .create(
                &mut tx,
                vec![
                    RawVals::new()
                        .set_cell("name", Cell::Str("Private value".into()))
                        .set_cell("attribute_id", Cell::Id(private_attribute)),
                ],
            )
            .await
            .unwrap();
        let private_template = env
            .with_company(foreign)
            .unwrap()
            .records("product.template")
            .unwrap()
            .create(
                &mut tx,
                vec![
                    RawVals::new()
                        .set_cell("name", Cell::Str("Hidden product name".into()))
                        .set_cell("company_id", Cell::Id(foreign)),
                ],
            )
            .await
            .unwrap()
            .ids()[0];
        let private_line = env
            .with_company(foreign)
            .unwrap()
            .records("product.template.attribute.line")
            .unwrap()
            .create(
                &mut tx,
                vec![
                    RawVals::new()
                        .set_cell("product_tmpl_id", Cell::Id(private_template))
                        .set_cell("attribute_id", Cell::Id(private_attribute))
                        .set_cell(
                            "value_ids",
                            Cell::Ids(private_value.rec_ids().to_vec().into()),
                        ),
                ],
            )
            .await
            .unwrap();

        let mut custom_ids = Vec::new();
        for uid in [user_ids[1], user_ids[2]] {
            // Fixture-only elevation retains each creator identity; ordinary users cannot create.
            let actor = env.with_user(UserId::new(uid).unwrap()).sudo(true);
            let custom = actor
                .records("product.attribute.custom.value")
                .unwrap()
                .create(
                    &mut tx,
                    vec![
                        RawVals::new()
                            .set_cell("custom_product_template_attribute_value_id", Cell::Id(ptav))
                            .set_cell("custom_value", Cell::Str("Owned".into())),
                    ],
                )
                .await
                .unwrap();
            custom_ids.push(custom.ids()[0]);
        }
        // Custom text on the foreign company's product follows that product's company.
        let private_ptav = private_line
            .related(&mut tx, "product_template_value_ids")
            .await
            .unwrap()
            .ids()[0];
        let foreign_custom = env
            .with_company(foreign)
            .unwrap()
            .records("product.attribute.custom.value")
            .unwrap()
            .create(
                &mut tx,
                vec![
                    RawVals::new()
                        .set_cell(
                            "custom_product_template_attribute_value_id",
                            Cell::Id(private_ptav),
                        )
                        .set_cell("custom_value", Cell::Str("Foreign text".into())),
                ],
            )
            .await
            .unwrap()
            .ids()[0];
        tx.commit().await.unwrap();
        drop(tx);
        let mut reader = orm.begin(UserId::new(user_ids[1]).unwrap()).await.unwrap();
        let model = reader
            .env()
            .records("product.attribute.custom.value")
            .unwrap();
        assert_eq!(
            model
                .search(&mut reader, &erp_sdk::Domain::constant(true))
                .await
                .unwrap()
                .ids(),
            [custom_ids[0]]
        );
        let denied = model
            .browse([custom_ids[0]])
            .unwrap()
            .write(
                &mut reader,
                RawVals::new().set_cell("custom_value", Cell::Str("Denied".into())),
            )
            .await
            .unwrap_err();
        assert_eq!(denied.kind(), erp_fields::ErrorKind::Access);
        assert_eq!(
            denied.message(),
            "Your access rights do not let you modify 'Custom Attribute Value' (product.attribute.custom.value) records.\n\nGroups that may do this:\n\t- Products / Product Administrator\n\t- Settings Administration\n\nAsk an administrator if you need this access."
        );
        reader.rollback().await.unwrap();
        drop(reader);
        let mut manager = orm.begin(UserId::new(user_ids[2]).unwrap()).await.unwrap();
        let model = manager
            .env()
            .records("product.attribute.custom.value")
            .unwrap();
        let guarded = manager
            .env()
            .records("product.attribute")
            .unwrap()
            .browse([private_attribute])
            .unwrap();
        if check_count {
            let visible = manager
                .env()
                .records("product.attribute")
                .unwrap()
                .browse(a.ids().iter().copied())
                .unwrap();
            assert_eq!(
                visible
                    .cell(&mut manager, "number_related_products")
                    .await
                    .unwrap(),
                Cell::Int(1)
            );
            let duplicate = manager
                .env()
                .records("product.template.attribute.line")
                .unwrap()
                .create(
                    &mut manager,
                    vec![
                        RawVals::new()
                            .set_cell("product_tmpl_id", Cell::Id(template.ids()[0]))
                            .set_cell("attribute_id", Cell::Id(a.ids()[0]))
                            .set_cell("value_ids", Cell::Ids(v.rec_ids().to_vec().into())),
                    ],
                )
                .await
                .unwrap();
            assert_eq!(
                visible
                    .cell(&mut manager, "number_related_products")
                    .await
                    .unwrap(),
                Cell::Int(2)
            );
            let template = manager
                .env()
                .records("product.template")
                .unwrap()
                .browse(template.ids().iter().copied())
                .unwrap();
            template
                .write(
                    &mut manager,
                    RawVals::new().set_cell("active", Cell::Bool(false)),
                )
                .await
                .unwrap();
            assert_eq!(
                visible
                    .cell(&mut manager, "number_related_products")
                    .await
                    .unwrap(),
                Cell::Int(0)
            );
            template
                .write(
                    &mut manager,
                    RawVals::new().set_cell("active", Cell::Bool(true)),
                )
                .await
                .unwrap();
            assert_eq!(
                visible
                    .cell(&mut manager, "number_related_products")
                    .await
                    .unwrap(),
                Cell::Int(2)
            );
            duplicate
                .write(
                    &mut manager,
                    RawVals::new().set_cell("active", Cell::Bool(false)),
                )
                .await
                .unwrap();
            assert_eq!(
                visible
                    .cell(&mut manager, "number_related_products")
                    .await
                    .unwrap(),
                Cell::Int(1)
            );
            assert_eq!(
                guarded
                    .cell(&mut manager, "number_related_products")
                    .await
                    .unwrap(),
                Cell::Int(0)
            );
        }
        let error = manager
            .savepoint(async |tx| {
                guarded
                    .write(
                        tx,
                        RawVals::new().set_cell("create_variant", Cell::Str("dynamic".into())),
                    )
                    .await
            })
            .await
            .unwrap_err();
        assert_eq!(error.kind(), erp_fields::ErrorKind::UserError);
        assert_eq!(
            error.message(),
            "Cannot change variant creation mode for attribute Private option while active products use it: restricted products."
        );

        assert_eq!(
            model
                .search(&mut manager, &erp_sdk::Domain::constant(true))
                .await
                .unwrap()
                .ids(),
            custom_ids
        );
        for op in [
            erp_orm::Operation::Read,
            erp_orm::Operation::Write,
            erp_orm::Operation::Unlink,
        ] {
            let hidden = model.browse([foreign_custom]).unwrap();
            let error = manager
                .savepoint(async |tx| match op {
                    erp_orm::Operation::Read => hidden.cell(tx, "custom_value").await.map(drop),
                    erp_orm::Operation::Write => {
                        hidden
                            .write(
                                tx,
                                RawVals::new().set_cell("custom_value", Cell::Str("Taken".into())),
                            )
                            .await
                    }
                    _ => hidden.unlink(tx).await,
                })
                .await
                .unwrap_err();
            assert_eq!(
                error.kind(),
                erp_fields::ErrorKind::Access,
                "{op:?}: {error}"
            );
        }
        let rows = model.browse(custom_ids).unwrap();
        rows.write(
            &mut manager,
            RawVals::new().set_cell("custom_value", Cell::Str("Managed".into())),
        )
        .await
        .unwrap();
        rows.unlink(&mut manager).await.unwrap();
        assert!(
            model
                .search(&mut manager, &erp_sdk::Domain::constant(true))
                .await
                .unwrap()
                .is_empty()
        );
        manager.rollback().await.unwrap();
        drop(manager);
        db.cleanup().await.unwrap();
    });
}

fn attribute_upgrade_end<'a>(
    tx: &'a mut erp_sdk::Transaction,
    _from: &'a erp_modules::version::SemverVersion,
) -> erp_sdk::BoxFuture<'a, erp_sdk::Result<()>> {
    Box::pin(async move {
        let refuse: bool = tx
            .query(
                "UPDATE attribute_upgrade_fixture SET reached=true RETURNING refuse",
                &[],
            )
            .await?[0]
            .get(0);
        if refuse {
            return Err(erp_sdk::Error::validation(
                "Fixture refused after attribute activity migration.",
            ));
        }
        Ok(())
    })
}

static ATTRIBUTE_UPGRADE_END: erp_modules::migrations::MigrationImpl =
    erp_modules::migrations::MigrationImpl::new(
        "product",
        "1.4",
        erp_modules::migrations::MigrationStage::End,
        "fixture-attribute-upgrade-end",
        attribute_upgrade_end,
    );

/// Current-schema fixture with legacy-shaped columns and a standalone packaging 1.3 marker.
/// Proves lifecycle selection and atomicity, not a genuine previous-binary install.
#[test]
fn installed_attribute_activity_upgrade_is_selected_atomic_and_repeatable() {
    big_stack(async {
        let db = TestDb::create().await.unwrap();
        let (installed_system, installed) = install(&db).await;
        let mut tx = installed.begin(SUPERUSER_ID).await.unwrap();
        let env = tx.env().clone();
        let attribute = env
            .records("product.attribute")
            .unwrap()
            .create(
                &mut tx,
                vec![
                    RawVals::new()
                        .set_cell("name", Cell::Str("Legacy configured attribute".into()))
                        .set_cell("sequence", Cell::Int(42)),
                ],
            )
            .await
            .unwrap()
            .ids()[0];
        let values = env
            .records("product.attribute.value")
            .unwrap()
            .create(
                &mut tx,
                vec![
                    RawVals::new()
                        .set_cell("name", Cell::Str("Archived legacy value".into()))
                        .set_cell("attribute_id", Cell::Id(attribute))
                        .set_cell("active", Cell::Bool(false))
                        .set_cell(
                            "default_extra_price",
                            Cell::Decimal(erp_sdk::Decimal::new(1234, 2)),
                        ),
                    RawVals::new()
                        .set_cell("name", Cell::Str("Visible legacy value".into()))
                        .set_cell("attribute_id", Cell::Id(attribute)),
                ],
            )
            .await
            .unwrap()
            .ids()
            .to_vec();
        tx.flush().await.unwrap();
        tx.batch("ALTER TABLE product_attribute DROP COLUMN active;
            ALTER TABLE product_attribute_value ALTER COLUMN active DROP NOT NULL;
            CREATE TABLE attribute_upgrade_fixture(refuse boolean NOT NULL, reached boolean NOT NULL);
            INSERT INTO attribute_upgrade_fixture VALUES (true,false);
            UPDATE ir_module_module SET latest_version='1.3.0' WHERE name='product';").await.unwrap();
        tx.execute(
            "UPDATE product_attribute_value SET active=NULL WHERE id=$1",
            &[&values[1]],
        )
        .await
        .unwrap();
        tx.commit().await.unwrap();
        drop(tx);
        drop(installed_system);
        drop(installed);
        let system = system_with_migrations(&db, &[&ATTRIBUTE_UPGRADE_END]);
        let env = system.system_env(Context::new());
        let failure = match system
            .button_immediate_upgrade(&env, &[ModuleName::new("product").unwrap()])
            .await
        {
            Err(error) => error,
            Ok(_) => panic!("injected end migration must refuse upgrade"),
        };
        let failure = match failure {
            erp_modules::Error::StepFailed { source, .. } => *source,
            other => other,
        };
        match failure {
            erp_modules::Error::MigrationFailed { stage, source, .. } => {
                assert_eq!(stage, erp_modules::migrations::MigrationStage::End);
                assert_eq!(source.kind(), erp_sdk::ErrorKind::Validation);
                assert_eq!(
                    source.message(),
                    "Fixture refused after attribute activity migration."
                );
            }
            other => panic!("unexpected upgrade refusal: {other:?}"),
        }
        let client = db.pool().get().await.unwrap();
        assert!(!client.query_one("SELECT EXISTS(SELECT 1 FROM pg_attribute WHERE attrelid='product_attribute'::regclass AND attname='active' AND NOT attisdropped)", &[]).await.unwrap().get::<_, bool>(0));
        assert_eq!(
            client
                .query_one(
                    "SELECT latest_version FROM ir_module_module WHERE name='product'",
                    &[]
                )
                .await
                .unwrap()
                .get::<_, String>(0),
            "1.3.0"
        );
        assert!(
            !client
                .query_one("SELECT reached FROM attribute_upgrade_fixture", &[])
                .await
                .unwrap()
                .get::<_, bool>(0)
        );
        assert_eq!(
            client
                .query_one(
                    "SELECT active FROM product_attribute_value WHERE id=$1",
                    &[&values[1]]
                )
                .await
                .unwrap()
                .get::<_, Option<bool>>(0),
            None
        );
        client
            .execute("UPDATE attribute_upgrade_fixture SET refuse=false", &[])
            .await
            .unwrap();
        for _ in 0..2 {
            let upgraded = system
                .button_immediate_upgrade(&env, &[ModuleName::new("product").unwrap()])
                .await
                .unwrap();
            assert!(
                upgraded.post_commit.is_clean(),
                "{:?}",
                upgraded.post_commit
            );
            let row = client
                .query_one(
                    "SELECT sequence,active FROM product_attribute WHERE id=$1",
                    &[&attribute],
                )
                .await
                .unwrap();
            assert_eq!((row.get::<_, i32>(0), row.get::<_, bool>(1)), (42, true));
            let row = client.query_one("SELECT active,default_extra_price::text,attribute_id FROM product_attribute_value WHERE id=$1", &[&values[0]]).await.unwrap();
            assert!(!row.get::<_, bool>(0));
            assert_eq!(row.get::<_, String>(1), "12.34");
            assert_eq!(row.get::<_, i64>(2), attribute);
            assert!(
                client
                    .query_one(
                        "SELECT active FROM product_attribute_value WHERE id=$1",
                        &[&values[1]]
                    )
                    .await
                    .unwrap()
                    .get::<_, bool>(0)
            );
            assert!(
                client
                    .query_one("SELECT reached FROM attribute_upgrade_fixture", &[])
                    .await
                    .unwrap()
                    .get::<_, bool>(0)
            );
        }
        drop(client);
        drop(system);
        db.cleanup().await.unwrap();
    });
}

/// Installed product upgrades rebuild barcode claims and refuse duplicate legacy rows atomically.
#[test]
fn product_barcode_claims_upgrade_validates_legacy_rows() {
    big_stack(async {
        for duplicate in [false, true] {
            let db = TestDb::create().await.unwrap();
            let (system, orm) = install(&db).await;
            assert_eq!(
                strings(&orm, "SELECT count(*)::text FROM product_barcode_claim").await,
                ["0"]
            );
            assert_eq!(
                strings(&orm, "SELECT count(*)::text FROM product_barcode_scope").await,
                ["0"]
            );
            let mut tx = orm.begin(SUPERUSER_ID).await.unwrap();
            let templates = tx
                .env()
                .records("product.template")
                .unwrap()
                .create(
                    &mut tx,
                    vec![
                        erp_orm::RawVals::new()
                            .set_cell("name", Cell::Str("Barcode legacy one".into()))
                            .set_cell("barcode", Cell::Str("UPGRADE-A".into())),
                        erp_orm::RawVals::new()
                            .set_cell("name", Cell::Str("Barcode legacy two".into()))
                            .set_cell("barcode", Cell::Str("UPGRADE-B".into())),
                    ],
                )
                .await
                .unwrap();
            let second = templates.rec_ids()[1].get();
            tx.flush().await.unwrap();
            if duplicate {
                // Schema-owner fixture emulates data stored by the old bypass-capable writer.
                tx.execute(
                    "UPDATE product_product SET barcode='UPGRADE-A' WHERE product_tmpl_id=$1",
                    &[&second],
                )
                .await
                .unwrap();
                tx.execute(
                    "UPDATE product_template SET barcode='UPGRADE-A' WHERE id=$1",
                    &[&second],
                )
                .await
                .unwrap();
            }
            tx.batch(
                "DROP TABLE product_barcode_claim; DROP TABLE product_barcode_scope;
                UPDATE ir_module_module SET latest_version='1.4.0' WHERE name='product';",
            )
            .await
            .unwrap();
            tx.commit().await.unwrap();
            let result = system
                .button_immediate_upgrade(
                    &system.system_env(Context::new()),
                    &[ModuleName::new("product").unwrap()],
                )
                .await;
            if duplicate {
                let error = match result {
                    Err(erp_modules::Error::StepFailed { source, .. }) => *source,
                    Err(error) => error,
                    Ok(_) => panic!("invalid legacy barcodes must refuse upgrade"),
                };
                match error {
                    erp_modules::Error::MigrationFailed { source, .. } => {
                        assert_eq!(source.kind(), erp_sdk::ErrorKind::Validation);
                        assert!(source.message().contains("UPGRADE-A"), "{source}");
                        assert!(source.message().contains("product.product row"), "{source}");
                    }
                    other => panic!("unexpected upgrade error: {other}"),
                }
                assert_eq!(
                    strings(
                        &orm,
                        "SELECT latest_version FROM ir_module_module WHERE name='product'"
                    )
                    .await,
                    ["1.4.0"]
                );
                assert_eq!(
                    strings(
                        &orm,
                        "SELECT (to_regclass('product_barcode_claim') IS NULL)::text"
                    )
                    .await,
                    ["true"]
                );
            } else {
                let upgraded = result.unwrap();
                assert!(upgraded.post_commit.is_clean());
                assert_eq!(strings(&upgraded.orm, "SELECT count(*)::text FROM product_barcode_claim WHERE barcode IN ('UPGRADE-A','UPGRADE-B')").await, ["2"]);
                assert_eq!(
                    strings(
                        &upgraded.orm,
                        "SELECT latest_version FROM ir_module_module WHERE name='product'"
                    )
                    .await,
                    [upgrade_from_main::manifest_version()]
                );
                let mut tx = upgraded.orm.begin(SUPERUSER_ID).await.unwrap();
                for name in ["product.barcode.claim", "product.barcode.scope"] {
                    let model_id: i64 = tx
                        .query("SELECT id FROM ir_model WHERE model=$1", &[&name])
                        .await
                        .unwrap()[0]
                        .get(0);
                    assert_eq!(
                        tx.query(
                            "SELECT count(*) FROM ir_access WHERE model_id=$1",
                            &[&model_id]
                        )
                        .await
                        .unwrap()[0]
                            .get::<_, i64>(0),
                        0
                    );
                }
                tx.rollback().await.unwrap();
                drop(tx);
                let removed = system
                    .button_immediate_uninstall(
                        &system.system_env(Context::new()),
                        &[ModuleName::new("product").unwrap()],
                    )
                    .await
                    .unwrap();
                assert!(
                    removed
                        .uninstalled
                        .contains(&ModuleName::new("product").unwrap())
                );
                assert_eq!(strings(&removed.orm, "SELECT (to_regclass('product_barcode_claim') IS NULL AND to_regclass('product_barcode_scope') IS NULL)::text").await, ["true"]);
            }
        }
    });
}

/// An edit of a variant that has attribute values, as the variant form sends it: the onchange
/// computes the variant's name and extra price from its in-memory attribute values, which are new
/// records of their stored rows (it refused them as ids that are not positive before).
#[test]
fn a_variant_with_attribute_values_answers_its_form_onchange() {
    big_stack(async {
        let db = TestDb::builder().pool_size(8).create().await.unwrap();
        let (_system, orm) = install(&db).await;
        let mut tx = orm.begin(SUPERUSER_ID).await.unwrap();
        let env = tx.env().clone();
        let create = async |tx: &mut erp_orm::Transaction, model: &str, vals: RawVals| {
            env.records(model)
                .unwrap()
                .create(tx, vec![vals])
                .await
                .unwrap()
                .ids()[0]
        };
        let size = create(
            &mut tx,
            "product.attribute",
            RawVals::new().set_cell("name", Cell::Str("Size".into())),
        )
        .await;
        let mut values = Vec::new();
        for name in ["S", "M"] {
            let value = create(
                &mut tx,
                "product.attribute.value",
                RawVals::new()
                    .set_cell("name", Cell::Str(name.into()))
                    .set_cell("attribute_id", Cell::Id(size)),
            )
            .await;
            values.push(RecId::from_real(value).unwrap());
        }
        let shirt = create(
            &mut tx,
            "product.template",
            RawVals::new().set_cell("name", Cell::Str("Shirt".into())),
        )
        .await;
        create(
            &mut tx,
            "product.template.attribute.line",
            RawVals::new()
                .set_cell("product_tmpl_id", Cell::Id(shirt))
                .set_cell("attribute_id", Cell::Id(size))
                .set_cell("value_ids", Cell::Ids(values.clone().into())),
        )
        .await;
        // the variant of value S; the template attribute value of M and M's name
        let variant: i64 = tx
            .query(
                "SELECT pp.id::int8 FROM product_product pp \
                 JOIN product_variant_combination c ON c.product_product_id = pp.id \
                 JOIN product_template_attribute_value ptav \
                   ON ptav.id = c.product_template_attribute_value_id \
                 WHERE pp.product_tmpl_id = $1 AND ptav.product_attribute_value_id = $2",
                &[&shirt, &values[0].get()],
            )
            .await
            .unwrap()[0]
            .get(0);
        let row = &tx
            .query(
                "SELECT ptav.id::int8, pav.name->>'en_US' FROM product_template_attribute_value ptav \
                 JOIN product_attribute_value pav ON pav.id = ptav.product_attribute_value_id \
                 WHERE ptav.product_tmpl_id = $1 AND pav.id = $2",
                &[&shirt, &values[1].get()],
            )
            .await
            .unwrap()[0];
        let (ptav, value_name): (i64, String) = (row.get(0), row.get(1));
        env.records("product.template.attribute.value")
            .unwrap()
            .browse([ptav])
            .unwrap()
            .write(
                &mut tx,
                RawVals::new().set_cell("price_extra", Cell::Decimal("7.5".parse().unwrap())),
            )
            .await
            .unwrap();
        let variants = env
            .records("product.product")
            .unwrap()
            .browse([variant])
            .unwrap();
        let fields = [
            "display_name",
            "price_extra",
            "product_template_attribute_value_ids",
        ]
        .into_iter()
        .map(|key| {
            (
                key.to_owned(),
                erp_fields::Value::Map(Arc::new(erp_fields::ValueMap::new())),
            )
        });
        let spec = erp_orm::Spec::from_value(&erp_fields::Value::Map(Arc::new(
            erp_fields::ValueMap::from_iter(fields),
        )))
        .unwrap();
        // the form changes the variant's value to M: its name and extra price are computed from
        // the in-memory attribute values
        let combination = erp_fields::Value::list([erp_fields::Value::list([
            erp_fields::Value::Int(6),
            erp_fields::Value::Int(0),
            erp_fields::Value::list([erp_fields::Value::Int(ptav)]),
        ])]);
        let answer = variants
            .onchange(
                &mut tx,
                erp_fields::ValueMap::from_iter([(
                    "product_template_attribute_value_ids".to_owned(),
                    combination,
                )]),
                vec!["product_template_attribute_value_ids".to_owned()],
                spec,
            )
            .await
            .unwrap();
        let json = erp_fields::convert::value_to_json(&answer).unwrap();
        // a decimal answers as text
        assert_eq!(json["value"]["price_extra"], "7.5", "{json}");
        let shown = json["value"]["display_name"].as_str().unwrap_or_default();
        assert!(
            shown.contains(&value_name),
            "the variant's name shows {value_name}: {json}"
        );
        tx.rollback().await.unwrap();
        drop(tx);
        db.cleanup().await.unwrap();
    });
}
