// SPDX-License-Identifier: MIT OR Apache-2.0
//! Installed tracking permissions expose quant projections to employees while denying
//! lot/private-helper reads and all direct tracking creation.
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
use erp_security::{resolver::Resolver, source::PolicySource};
use erp_testkit::TestDb;

fn system(db: &TestDb) -> ModuleSystem {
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
    ModuleSystem::builder(db.pool().clone(), index)
        .require_sql_objects([&erp_addon_stock::schema_guards::MANIFEST])
        .native_artifact_identities(identities)
        .view_types(erp_addon_web::view_type_contributions())
        .require_core_tables(erp_security::auth::core_tables())
        .require_core_tables(erp_addon_base::partner_hierarchy::core_tables())
        .code([
            &erp_addon_base::ADDON,
            &erp_addon_web::ADDON,
            &erp_addon_barcodes::ADDON,
            &erp_addon_barcodes_gs1_nomenclature::ADDON,
            &erp_addon_uom::ADDON,
            &erp_addon_product::ADDON,
            &erp_addon_stock::ADDON,
            &erp_addon_reporting::ADDON,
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

/// Install stock with lots, packages and owners switched on, under the compiled policy of the
/// installed access data, as the server builds it.
async fn installed(db: &TestDb) -> Orm {
    let system = system(db);
    let initialized = system.initialize(InitOptions::new()).await.unwrap();
    assert!(initialized.post_commit.is_clean());
    let installed = system
        .button_immediate_install(
            &system.system_env(Context::new()),
            &[ModuleName::new("stock").unwrap()],
        )
        .await
        .unwrap();
    assert!(
        installed.post_commit.is_clean(),
        "{:?}",
        installed.post_commit
    );
    let installed = installed.orm;
    // Activate the optional feature before checking ordinary-user model permissions.
    let mut features = installed.begin(SUPERUSER_ID).await.unwrap();
    let env = features.env();
    for group in [
        "stock.group_stock_production_lot",
        "stock.group_stock_tracking_lot",
        "stock.group_stock_tracking_owner",
    ] {
        erp_addon_base::ir_config_setting::toggle_group(&env, &mut features, group, true)
            .await
            .unwrap();
    }
    features.commit().await.unwrap();
    drop(features);
    let source = PolicySource::build(Arc::clone(installed.registry()), db.pool().clone())
        .await
        .unwrap();
    Orm::builder(Arc::clone(installed.registry()), db.pool().clone())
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
        .unwrap()
}

#[path = "support/stock_access.rs"]
mod stock_access;
use stock_access::refusal;

#[test]
fn internal_user_reads_quant_projections_but_cannot_manage_tracking() {
    run(async {
        let db = TestDb::builder().pool_size(8).create().await.unwrap();
        let orm = installed(&db).await;
        let mut tx = erp_testkit::begin_audited_fixture(&orm, SUPERUSER_ID)
            .await
            .unwrap();
        let mut ids = Vec::new();
        for name in ["main_company", "group_system", "group_user"] {
            let rows = tx
                .query(
                    "SELECT res_id FROM ir_model_data WHERE module = 'base' AND name = $1",
                    &[&name],
                )
                .await
                .unwrap();
            ids.push(rows[0].get::<_, i64>(0));
        }
        let company = ids[0];
        // the base rules want an administrator before an ordinary user is created
        let mut users = Vec::new();
        for (login, group) in [("stock-admin", ids[1]), ("stock-clerk", ids[2])] {
            let created = tx
                .env()
                .records("res.users")
                .unwrap()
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
            users.push(created.ids()[0]);
        }
        let user = users[1];
        tx.install_audit_schema().await.unwrap();
        tx.commit().await.unwrap();
        drop(tx);
        let mut tx = orm.begin(UserId::new(user).unwrap()).await.unwrap();
        for (model, description) in [
            ("stock.lot", "Lot/Serial"),
            ("stock.lot.name.scope", "Lot Name Scope"),
            ("stock.package", "Package"),
            ("stock.quant", "Quants"),
            ("stock.serial.position", "Serial Number Position"),
        ] {
            let records = tx.env().records(model).unwrap();
            let read = records
                .search_count(&mut tx, &erp_sdk::Domain::constant(true), None)
                .await;
            if matches!(model, "stock.quant" | "stock.serial.position") {
                read.unwrap();
            } else {
                let error = read.unwrap_err();
                assert_eq!(error.kind(), erp_fields::ErrorKind::Access, "{model}");
                assert_eq!(
                    error.message(),
                    refusal(&orm, "access", "r", description, model).await
                );
            }
            let error = records
                .create(&mut tx, vec![RawVals::new()])
                .await
                .unwrap_err();
            assert_eq!(error.kind(), erp_fields::ErrorKind::Access, "{model}");
            assert_eq!(
                error.message(),
                refusal(&orm, "create", "c", description, model).await
            );
        }
        // the quant unlink guard runs the model access check before its own refusal
        let error = tx
            .env()
            .records("stock.quant")
            .unwrap()
            .unlink(&mut tx)
            .await
            .unwrap_err();
        assert_eq!(error.kind(), erp_fields::ErrorKind::Access);
        assert_eq!(
            error.message(),
            refusal(&orm, "delete", "d", "Quants", "stock.quant").await
        );
        // the quant upsert guard runs the model access checks before its own refusal
        let error = tx
            .env()
            .records("stock.quant")
            .unwrap()
            .upsert(&mut tx, erp_sdk::UpsertCall::new("_key"))
            .await
            .unwrap_err();
        assert_eq!(error.kind(), erp_fields::ErrorKind::Access);
        assert_eq!(
            error.message(),
            refusal(&orm, "create", "c", "Quants", "stock.quant").await
        );
        // the quant copy guard runs the create access check before its own refusal
        let error = tx
            .env()
            .records("stock.quant")
            .unwrap()
            .browse([1])
            .unwrap()
            .copy(&mut tx, None)
            .await
            .unwrap_err();
        assert_eq!(error.kind(), erp_fields::ErrorKind::Access);
        assert_eq!(
            error.message(),
            refusal(&orm, "create", "c", "Quants", "stock.quant").await
        );
        tx.rollback().await.unwrap();
        drop(tx);
        db.cleanup().await.unwrap();
    });
}

/// Two companies share the database; each has one warehouse user.
#[test]
fn packages_belong_to_one_company() {
    use erp_addon_stock::{QuantChange, QuantKey, apply_quant_changes};
    use erp_fields::{Decimal, ErrorKind, Value};
    run(async {
        let db = TestDb::builder().pool_size(8).create().await.unwrap();
        let orm = installed(&db).await;
        let mut tx = erp_testkit::begin_audited_fixture(&orm, SUPERUSER_ID)
            .await
            .unwrap();
        let mut xids = Vec::new();
        for (module, name) in [
            ("base", "main_company"),
            ("base", "group_system"),
            ("stock", "group_stock_user"),
        ] {
            let rows = tx
                .query(
                    "SELECT res_id FROM ir_model_data WHERE module = $1 AND name = $2",
                    &[&module, &name],
                )
                .await
                .unwrap();
            xids.push(rows[0].get::<_, i64>(0));
        }
        let [main, administrators, operators] = xids[..] else {
            unreachable!()
        };
        let env = tx.env();
        let currency = env
            .records("res.company")
            .unwrap()
            .browse([main])
            .unwrap()
            .cell(&mut tx, "currency_id")
            .await
            .unwrap();
        let other = env
            .records("res.company")
            .unwrap()
            .create(
                &mut tx,
                vec![
                    RawVals::new()
                        .set_cell("name", Cell::Str("Second company".into()))
                        .set_cell("currency_id", currency),
                ],
            )
            .await
            .unwrap()
            .ids()[0];
        let mut users = Vec::new();
        for (login, company, group) in [
            ("administrator", main, administrators),
            ("operator-main", main, operators),
            ("operator-second", other, operators),
        ] {
            let created = env
                .records("res.users")
                .unwrap()
                .create(
                    &mut tx,
                    vec![
                        RawVals::new()
                            .set_cell("name", Cell::Str(login.into()))
                            .set_cell("login", Cell::Str(login.into()))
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
            users.push(UserId::new(created.ids()[0]).unwrap());
        }
        tx.install_audit_schema().await.unwrap();
        tx.commit().await.unwrap();
        drop(tx);

        let package = async |user: UserId, name: &'static str| {
            let mut tx = orm.begin(user).await.unwrap();
            let id = tx
                .env()
                .records("stock.package")
                .unwrap()
                .create(
                    &mut tx,
                    vec![RawVals::new().set_cell("name", Cell::Str(name.into()))],
                )
                .await
                .unwrap()
                .ids()[0];
            tx.commit().await.unwrap();
            id
        };
        let pallet = package(users[1], "PALLET-MAIN").await;
        let empty = package(users[1], "EMPTY-MAIN").await;
        let foreign = package(users[2], "BOX-SECOND").await;

        // the second company's operator neither sees nor changes the first one's packages
        let mut tx = orm.begin(users[2]).await.unwrap();
        let packages = tx.env().records("stock.package").unwrap();
        let seen = packages
            .search(&mut tx, &erp_sdk::Domain::constant(true))
            .await
            .unwrap();
        assert_eq!(seen.ids(), vec![foreign]);
        let theirs = packages.browse([empty]).unwrap();
        let rename = RawVals::new().set_cell("name", Cell::Str("TAKEN".into()));
        let renamed = tx
            .savepoint(async |tx| theirs.write(tx, rename).await)
            .await
            .unwrap_err();
        assert_eq!(renamed.kind(), ErrorKind::Access);
        let deleted = tx
            .savepoint(async |tx| theirs.unlink(tx).await)
            .await
            .unwrap_err();
        assert_eq!(deleted.kind(), ErrorKind::Access);
        let own = packages.browse([foreign]).unwrap();
        let nested = RawVals::new().set_cell("parent_package_id", Cell::Id(pallet));
        tx.savepoint(async |tx| {
            own.write(tx, nested).await?;
            tx.flush().await
        })
        .await
        .unwrap_err();
        tx.rollback().await.unwrap();
        drop(tx);

        // goods follow the same rule whoever moves them, and a filled package stays where it is
        let mut tx = orm.begin(SUPERUSER_ID).await.unwrap();
        let env = tx.env().with_company(main).unwrap();
        let bin: i64 = tx
            .query(
                "SELECT lot_stock_id FROM stock_warehouse WHERE company_id = $1 ORDER BY id LIMIT 1",
                &[&main],
            )
            .await
            .unwrap()[0]
            .get(0);
        let product = env
            .records("product.product")
            .unwrap()
            .create(
                &mut tx,
                vec![
                    RawVals::new()
                        .set_cell("name", Cell::Str("Crate".into()))
                        .set_cell("is_storable", Cell::Bool(true)),
                ],
            )
            .await
            .unwrap()
            .ids()[0];
        let into = |package| {
            [QuantChange::new(
                QuantKey::new(main, product, bin).package_id(Some(package)),
                Decimal::from(40),
                Decimal::ZERO,
            )]
        };
        let error = tx
            .savepoint(async |tx| apply_quant_changes(tx, &into(foreign)).await.map(drop))
            .await
            .unwrap_err();
        assert!(
            error.message().contains("belongs to another company"),
            "{error}"
        );
        apply_quant_changes(&mut tx, &into(pallet)).await.unwrap();
        let moved = RawVals::new().set_cell("company_id", Cell::Id(other));
        let filled = env
            .records("stock.package")
            .unwrap()
            .browse([pallet])
            .unwrap();
        let error = tx
            .savepoint(async |tx| filled.write(tx, moved).await)
            .await
            .unwrap_err();
        assert!(
            error.message().contains("Package PALLET-MAIN holds goods"),
            "{error}"
        );
        // the first company still works with its pallet
        let delivery = tx
            .query(
                "SELECT w.out_type_id, l.id FROM stock_warehouse w, stock_location l \
                  WHERE w.company_id = $1 AND l.usage = 'customer' ORDER BY w.id, l.id LIMIT 1",
                &[&main],
            )
            .await
            .unwrap();
        let [operation, customer]: [i64; 2] = std::array::from_fn(|n| delivery[0].get(n));
        tx.commit().await.unwrap();
        drop(tx);
        let mut tx = orm.begin(users[1]).await.unwrap();
        let env = tx.env();
        let transfer = env
            .records("stock.picking")
            .unwrap()
            .create(
                &mut tx,
                vec![
                    RawVals::new()
                        .set_cell("company_id", Cell::Id(main))
                        .set_cell("picking_type_id", Cell::Id(operation))
                        .set_cell("location_id", Cell::Id(bin))
                        .set_cell("location_dest_id", Cell::Id(customer)),
                ],
            )
            .await
            .unwrap();
        env.records("stock.move")
            .unwrap()
            .create(
                &mut tx,
                vec![
                    RawVals::new()
                        .set_cell("picking_id", Cell::Id(transfer.ids()[0]))
                        .set_cell("product_id", Cell::Id(product))
                        .set_cell("product_uom_qty", Cell::Decimal(Decimal::from(40)))
                        .set_cell("location_id", Cell::Id(bin))
                        .set_cell("location_dest_id", Cell::Id(customer)),
                ],
            )
            .await
            .unwrap();
        for step in ["action_confirm", "action_assign"] {
            transfer.call::<(), ()>(&mut tx, step, ()).await.unwrap();
        }
        let from: Vec<Option<i64>> = tx
            .query(
                "SELECT package_id FROM stock_move_line WHERE picking_id = $1",
                &[&transfer.ids()[0]],
            )
            .await
            .unwrap()
            .iter()
            .map(|row| row.get(0))
            .collect();
        assert_eq!(from, vec![Some(pallet)]);

        // every changed screen opens for the people who use it
        for (model, types) in [
            ("stock.quant", &["list", "form"][..]),
            ("stock.package", &["list", "form"]),
            ("stock.move.line", &["list", "form"]),
            ("stock.scrap", &["list", "form"]),
        ] {
            let views = types
                .iter()
                .map(|kind| Value::list([Value::False, Value::str(*kind)]))
                .collect::<Vec<_>>();
            erp_addon_web::metadata_test_support::test_get_views(
                &env,
                &mut tx,
                model,
                views,
                32 * 1024 * 1024,
            )
            .await
            .unwrap_or_else(|error| panic!("{model} does not open: {error}"));
        }
        tx.rollback().await.unwrap();
        drop(tx);
        db.cleanup().await.unwrap();
    });
}
