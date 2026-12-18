// SPDX-License-Identifier: MIT OR Apache-2.0
//! PostgreSQL scenarios kept separate from the registry and arithmetic tests.
#![allow(clippy::unwrap_used, clippy::panic, reason = "integration assertions")]
mod support;
use erp_fields::{Cell, Decimal, Value};
use erp_orm::{Records, SUPERUSER_ID, Transaction};
use serde_json::{Value as Json, json};

fn body(value: Value) -> Json {
    if let Value::Json(v) = value {
        (*v).clone()
    } else {
        panic!("expected a receipt object")
    }
}
async fn call(s: &Records, tx: &mut Transaction, m: &'static str, v: &Json) -> Json {
    body(s.call::<_, Value>(tx, m, (v.to_string(),)).await.unwrap())
}

fn run(body: impl std::future::Future<Output = ()> + Send + 'static) {
    std::thread::Builder::new()
        .stack_size(16 * 1024 * 1024)
        .spawn(move || {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap()
                .block_on(body)
        })
        .unwrap()
        .join()
        .unwrap();
}
#[test]
fn retail_manager_can_schedule_a_shift_but_cannot_rewrite_it() {
    use erp_fields::{DateTime, RecId};
    use erp_orm::{Command, RawVals, UserId};
    run(async {
        let (db, orm) = support::demo().await;
        let config = support::xid(&db, "point_of_sale", "demo_register").await;
        let uid = support::xid(&db, "point_of_sale", "demo_cashier").await;
        let group = support::xid(&db, "point_of_sale", "group_manager").await;
        let mut setup = support::membership_setup(&orm).await.unwrap();
        setup
            .env()
            .records("res.users")
            .unwrap()
            .browse([uid])
            .unwrap()
            .write(
                &mut setup,
                RawVals::new().set_commands(
                    "group_ids",
                    [Command::set([RecId::from_real(group).unwrap()])],
                ),
            )
            .await
            .unwrap();
        setup.commit().await.unwrap();
        drop(setup);
        let application = support::application(&db, &orm).await;
        let mut tx = application.begin(UserId::new(uid).unwrap()).await.unwrap();
        let env = tx.env();
        let sessions = env.records("pos.session").unwrap();
        let views = erp_addon_web::metadata_test_support::test_get_views(
            &env,
            &mut tx,
            "pos.session",
            vec![Value::list([Value::False, Value::str("form")])],
            32 * 1024 * 1024,
        )
        .await
        .unwrap();
        let form = &views.views[0];
        let root = json!(&form.nodes[form.root as usize]);
        assert_ne!(root["create"], false);
        assert_eq!(root["edit"], false);
        let fields = json!(views.fields);
        for name in [
            "name",
            "config_id",
            "cashier_id",
            "starts_at",
            "ends_at",
            "opening_cash",
        ] {
            assert_eq!(fields["pos.session"][name]["readonly"], false, "{name}");
        }
        assert_eq!(fields["pos.session"]["currency_id"]["readonly"], true);
        let metadata = sessions
            .fields_get(&mut tx, Some(&["name"]), Some(&["readonly"]))
            .await
            .unwrap();
        assert_eq!(metadata["name"]["readonly"], Value::Bool(true));

        let missing = tx
            .savepoint(async |tx| sessions.create(tx, vec![RawVals::new()]).await)
            .await
            .unwrap_err();
        assert_eq!(
            missing.message(),
            "Select a register to schedule the shift."
        );

        let now = DateTime::now().micros();
        let created = sessions
            .create(
                &mut tx,
                vec![
                    RawVals::new()
                        .set_cell("name", Cell::Str("Scheduled at the register".into()))
                        .set_cell("config_id", Cell::Id(config))
                        .set_cell("cashier_id", Cell::Id(uid))
                        .set_cell("starts_at", Cell::DateTime(DateTime::from_micros(now)))
                        .set_cell(
                            "ends_at",
                            Cell::DateTime(DateTime::from_micros(now + 3_600_000_000)),
                        ),
                ],
            )
            .await
            .unwrap();
        assert_eq!(
            created.cell(&mut tx, "state").await.unwrap(),
            Cell::Str("scheduled".into())
        );
        let denied = created
            .write(
                &mut tx,
                RawVals::new().set_cell("name", Cell::Str("Rewrite".into())),
            )
            .await
            .unwrap_err();
        assert_eq!(denied.kind(), erp_fields::ErrorKind::Access);
        tx.rollback().await.unwrap();
        drop(tx);
        db.cleanup().await.unwrap();
    });
}

#[test]
fn settle_return_and_reconcile_offline_receipts() {
    run(scenario());
}

#[test]
fn issued_bundle_selection_posts_once_and_refunds_the_original_component() {
    run(async {
        let (db, orm) = support::demo().await;
        let config = support::xid(&db, "point_of_sale", "demo_register").await;
        let office = support::xid(&db, "point_of_sale", "demo_bundle_office").await;
        let premium_mouse = support::xid(&db, "point_of_sale", "demo_bundle_mouse_pro").await;
        let cash = support::xid(&db, "point_of_sale", "demo_cash").await;
        let shift = support::shift(&orm, config).await;
        let mut tx = orm.begin(SUPERUSER_ID).await.unwrap();
        let s = tx
            .env()
            .records("pos.session")
            .unwrap()
            .browse([shift])
            .unwrap();
        let legacy = body(s.call::<_, Value>(&mut tx, "catalog_v1", ()).await.unwrap());
        assert!(
            !legacy["products"]
                .as_array()
                .unwrap()
                .iter()
                .any(|p| p["product_id"] == office)
        );
        let catalog = body(
            s.call::<_, Value>(&mut tx, "catalog_v2", (None::<i64>,))
                .await
                .unwrap(),
        );
        let product = catalog["products"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["product_id"] == office)
            .unwrap();
        let slots: Vec<_> = product["bundle"]["slots"]
            .as_array()
            .unwrap()
            .iter()
            .map(|slot| {
                let options = slot["options"].as_array().unwrap();
                assert!(
                    options
                        .iter()
                        .all(|o| o["item"].get("income_account_id").is_none())
                );
                let choice = options
                    .iter()
                    .find(|o| o["product_id"] == premium_mouse)
                    .map(|o| &o["product_id"])
                    .unwrap_or(&slot["default_product_id"]);
                json!({"slot_id":slot["id"],"product_id":choice})
            })
            .collect();
        let mut cart = json!({"key":"offline-office-pack","lines":[{"key":"a","product_id":office,"qty":"1",
            "bundle":{"version":1,"slots":slots}}],"payments":[]});
        let quote = call(&s, &mut tx, "quote_v1", &cart).await;
        assert_eq!(quote["lines"].as_array().unwrap().len(), 2);
        cart["catalog_id"] = catalog["catalog_id"].clone();
        cart["expected_total"] = quote["total"].clone();
        cart["payments"] = json!([{"method_id":cash,"amount":quote["total"]}]);
        let first = call(&s, &mut tx, "submit_v1", &cart).await;
        assert_eq!(first["state"], "paid");
        assert_eq!(first, call(&s, &mut tx, "submit_v1", &cart).await);
        let receipt = tx
            .env()
            .records("pos.order")
            .unwrap()
            .browse([first["order_id"].as_i64().unwrap()])
            .unwrap();
        let components = receipt.related(&mut tx, "line_ids").await.unwrap();
        assert_eq!(components.len(), 2);
        let mut mouse_line = None;
        for line in components.iter() {
            assert_eq!(
                line.related(&mut tx, "stock_move_id")
                    .await
                    .unwrap()
                    .cell(&mut tx, "state")
                    .await
                    .unwrap(),
                Cell::Str("done".into())
            );
            if line.cell(&mut tx, "product_id").await.unwrap() == Cell::Id(premium_mouse) {
                mouse_line = Some(line);
            }
        }
        let mouse = mouse_line.unwrap();
        let original_amount = mouse.cell(&mut tx, "total").await.unwrap();
        // The demo slot holds two mice: the whole component line is returned, not one unit of it.
        let Cell::Decimal(sold) = mouse.cell(&mut tx, "qty").await.unwrap() else {
            panic!("expected the sold component quantity")
        };
        assert_eq!(sold, Decimal::from(2));
        let request = json!({"key":"return-mouse","session_id":shift,"reason":"Component return",
             "lines":[{"line_id":mouse.int().unwrap(),"qty":sold.to_string()}],"refund_method_id":cash,"payments":[]});
        let returned = call(&receipt, &mut tx, "refund_v1", &request).await;
        assert_eq!(
            original_amount,
            Cell::Decimal(
                -returned["total"]
                    .as_str()
                    .unwrap()
                    .parse::<Decimal>()
                    .unwrap()
            )
        );
        assert_eq!(
            returned,
            call(&receipt, &mut tx, "refund_v1", &request).await
        );
        tx.rollback().await.unwrap();
        drop(tx);
        db.cleanup().await.unwrap();
    });
}

#[test]
fn cashier_cannot_edit_a_live_register_or_its_payment_method() {
    run(async {
        let (db, setup) = support::demo().await;
        let config = support::xid(&db, "point_of_sale", "demo_register").await;
        let cash = support::xid(&db, "point_of_sale", "demo_cash").await;
        support::shift(&setup, config).await;
        let orm = support::application(&db, &setup).await;
        // A cashier may read this live register and its tender, but cannot inspect or change
        // runtime state by editing either configuration. Exercise the same policy as a served node.
        let cashier = support::xid(&db, "point_of_sale", "demo_cashier").await;
        let company = support::xid(&db, "membership", "demo_operator").await;
        let mut cashier_tx = orm
            .begin(erp_orm::UserId::new(cashier).unwrap())
            .await
            .unwrap();
        let caller = cashier_tx.env().with_company(company).unwrap();
        for (model, target) in [("pos.config", config), ("pos.payment.method", cash)] {
            let record = caller.records(model).unwrap().browse([target]).unwrap();
            record
                .check_access(&mut cashier_tx, erp_orm::Operation::Read)
                .await
                .unwrap();
            let refusal = cashier_tx
                .savepoint(async |tx| {
                    record
                        .write(
                            tx,
                            erp_orm::RawVals::new()
                                .set_cell("name", Cell::Str("Register change".into())),
                        )
                        .await
                })
                .await
                .unwrap_err();
            assert_eq!(
                refusal.kind(),
                erp_fields::ErrorKind::Access,
                "{model} must check configuration access before the live-shift guard: {refusal}"
            );
        }
        cashier_tx.rollback().await.unwrap();
        drop(cashier_tx);
        db.cleanup().await.unwrap();
    });
}
#[test]
fn creating_a_company_provisions_its_basic_buy_rule_with_advanced_routes_off() {
    run(async {
        let (db, orm) = support::demo().await;
        let application = support::application(&db, &orm).await;
        let uid: i64 = db
            .client()
            .await
            .unwrap()
            .query_one(
                "SELECT id FROM res_users WHERE login='retail-fixture-admin@example.invalid'",
                &[],
            )
            .await
            .unwrap()
            .get(0);
        let mut tx = application
            .begin(erp_orm::UserId::new(uid).unwrap())
            .await
            .unwrap();
        let env = tx.env();
        assert!(
            !erp_addon_base::feature_gate::group_enabled(&mut tx, "stock.group_adv_location")
                .await
                .unwrap()
        );
        let company = env
            .records("res.company")
            .unwrap()
            .create(
                &mut tx,
                vec![
                    erp_orm::RawVals::new()
                        .set_cell("name", Cell::Str("Basic receiving company".into())),
                ],
            )
            .await
            .unwrap()
            .int()
            .unwrap();
        let count: i64 = tx.query(
            "SELECT count(*) FROM stock_rule r JOIN stock_warehouse w ON w.id=r.generated_warehouse_id
             WHERE r.company_id=$1 AND w.company_id=$1 AND r.generated_addon='purchase_stock'
               AND r.generated_role='buy_receipt' AND r.picking_type_id=w.in_type_id",
            &[&company]
        ).await.unwrap()[0].get(0);
        assert_eq!(count, 1);
        tx.rollback().await.unwrap();
        drop(tx);
        db.cleanup().await.unwrap();
    });
}

async fn scenario() {
    let (db, orm) = support::demo().await;
    let application = support::application(&db, &orm).await;
    let receipt_routes: i64 = db.client().await.unwrap().query_one(
        "SELECT count(DISTINCT c.id) FROM ir_model_data d JOIN res_company c ON c.id=d.res_id
         JOIN stock_warehouse w ON w.company_id=c.id JOIN stock_rule r ON r.generated_warehouse_id=w.id
         WHERE d.module='membership' AND d.name IN ('demo_operator','demo_participant') AND d.model='res.company'
         AND r.company_id=c.id AND r.generated_addon='purchase_stock' AND r.generated_role='buy_receipt'
         AND r.picking_type_id=w.in_type_id", &[],
    ).await.unwrap().get(0);
    assert_eq!(
        receipt_routes, 2,
        "each new retail company owns its Buy receipt rule"
    );
    let config = support::xid(&db, "point_of_sale", "demo_register").await;
    let product = support::xid(&db, "point_of_sale", "demo_service").await;
    let cash = support::xid(&db, "point_of_sale", "demo_cash").await;
    // The Jakarta demo user staffs the returns desk; the Bandung user is an ordinary cashier.
    for (user, company, reference, authorized) in [
        ("demo_cashier", "demo_operator", "MEMBER-JKT", true),
        (
            "demo_cashier_partner",
            "demo_participant",
            "MEMBER-BDG",
            false,
        ),
    ] {
        let uid = support::xid(&db, "point_of_sale", user).await;
        let company_id = support::xid(&db, "membership", company).await;
        let mut role_tx = application
            .begin(erp_orm::UserId::new(uid).unwrap())
            .await
            .unwrap();
        let env = role_tx
            .env()
            .with_context_replaced(erp_orm::Context::new().with_company_id(company_id));
        let receipt = env
            .records("pos.order")
            .unwrap()
            .search(
                &mut role_tx,
                &erp_sdk::Domain::field("key").unwrap().eq(reference),
            )
            .await
            .unwrap();
        assert_eq!(receipt.len(), 1);
        let wizard = receipt
            .call::<(), Value>(&mut role_tx, "action_return_wizard", ())
            .await;
        assert_eq!(
            wizard.is_ok(),
            authorized,
            "customer service returns access for {user}"
        );
    }
    let mut before = orm.begin(SUPERUSER_ID).await.unwrap();
    let start = event_page(&mut before, config, 0, 100).await;
    assert_eq!(start["has_more"], false);
    let cursor = start["next_cursor"].as_i64().unwrap();
    before.rollback().await.unwrap();
    drop(before);
    let open = support::shift(&orm, config).await;
    let mut tx = orm.begin(SUPERUSER_ID).await.unwrap();
    let s = tx
        .env()
        .records("pos.session")
        .unwrap()
        .browse([open])
        .unwrap();
    let mut cart = json!({"key":"retail-1","lines":[{"key":"service","product_id":product,"qty":"2"}],"payments":[]});
    let quote = call(&s, &mut tx, "quote_v1", &cart).await;
    let total = quote["total"].as_str().unwrap().parse::<Decimal>().unwrap();
    assert!(total > Decimal::ZERO);
    cart["payments"] = json!([{"method_id":cash,"amount":total.to_string()}]);
    let paid = call(&s, &mut tx, "submit_v1", &cart).await;
    assert_eq!(paid, call(&s, &mut tx, "submit_v1", &cart).await);
    let r = tx
        .env()
        .records("pos.order")
        .unwrap()
        .browse([paid["order_id"].as_i64().unwrap()])
        .unwrap();
    let line = r.related(&mut tx, "line_ids").await.unwrap();
    let refund = json!({"key":"return-1","reason":"Customer return","session_id":open,"lines":[{"line_id":line.int().unwrap(),"qty":"1"}],"payments":[],"refund_method_id":cash});
    let credit = call(&r, &mut tx, "refund_v1", &refund).await;
    assert_eq!(credit, call(&r, &mut tx, "refund_v1", &refund).await);
    let reversal = credit["total"]
        .as_str()
        .unwrap()
        .parse::<Decimal>()
        .unwrap();
    assert!(reversal < Decimal::ZERO && -reversal < total);
    let catalog = body(
        s.call::<(), Value>(&mut tx, "catalog_v1", ())
            .await
            .unwrap(),
    );
    let updates = body(
        s.call::<_, Value>(
            &mut tx,
            "catalog_changes_v1",
            (catalog["catalog_id"].as_i64().unwrap(),),
        )
        .await
        .unwrap(),
    );
    assert_eq!(updates["catalog_id"], catalog["catalog_id"]);
    assert_eq!(updates["products"], json!([]));
    assert_eq!(updates["removed_product_ids"], json!([]));
    let printed = body(
        r.call::<(), Value>(&mut tx, "receipt_v1", ())
            .await
            .unwrap(),
    );
    assert_eq!(printed["signed_total"], paid["total"]);
    assert_eq!(printed["payments"].as_array().unwrap().len(), 1);
    assert!(printed["lines"][0].get("income_account_id").is_none());
    let due = total + reversal;
    s.call::<_, ()>(&mut tx, "close_v1", (due.to_string(), String::new()))
        .await
        .unwrap();
    assert_eq!(
        s.cell(&mut tx, "cash_difference").await.unwrap(),
        Cell::Decimal(Decimal::ZERO)
    );
    assert_eq!(
        s.related(&mut tx, "move_id")
            .await
            .unwrap()
            .cell(&mut tx, "state")
            .await
            .unwrap(),
        Cell::Str("posted".into())
    );
    cart["key"] = json!("offline-1");
    cart["catalog_id"] = catalog["catalog_id"].clone();
    cart["expected_total"] = quote["total"].clone();
    let late = call(&s, &mut tx, "submit_v1", &cart).await;
    assert_eq!(late["state"], "review");
    assert_eq!(
        s.cell(&mut tx, "sales").await.unwrap(),
        Cell::Decimal(total)
    );
    tx.commit().await.unwrap();
    drop(tx);
    let next = support::shift(&orm, config).await;
    let mut tx = orm.begin(SUPERUSER_ID).await.unwrap();
    let held = tx
        .env()
        .records("pos.order")
        .unwrap()
        .browse([late["order_id"].as_i64().unwrap()])
        .unwrap();
    for _ in 0..2 {
        assert_eq!(
            body(
                held.call::<_, Value>(&mut tx, "accept_late_v1", (next,))
                    .await
                    .unwrap()
            )["state"],
            "paid"
        );
    }
    assert_eq!(held.related(&mut tx, "payment_ids").await.unwrap().len(), 1);
    let received = held
        .related(&mut tx, "settlement_session_id")
        .await
        .unwrap();
    assert_eq!(received.int().unwrap(), next);
    assert_eq!(
        received.cell(&mut tx, "sales").await.unwrap(),
        Cell::Decimal(total)
    );
    tx.commit().await.unwrap();
    drop(tx);
    let mut tx = orm.begin(SUPERUSER_ID).await.unwrap();
    let first = event_page(&mut tx, config, cursor, 2).await;
    assert_eq!(first["has_more"], true);
    assert_eq!(first, event_page(&mut tx, config, cursor, 2).await);
    assert_eq!(first["events"][0]["type"], "shift.opened");
    assert_eq!(first["events"][1]["type"], "receipt.paid");
    assert_eq!(first["events"][1]["resource"]["id"], paid["order_id"]);
    let rest = event_page(&mut tx, config, first["next_cursor"].as_i64().unwrap(), 100).await;
    let events = rest["events"].as_array().unwrap();
    assert_eq!(
        events
            .iter()
            .map(|event| event["type"].as_str().unwrap())
            .collect::<Vec<_>>(),
        [
            "receipt.refunded",
            "shift.closed",
            "receipt.review_required",
            "shift.opened",
            "receipt.paid"
        ]
    );
    assert_eq!(events[0]["resource"]["id"], credit["order_id"]);
    assert_eq!(events[2]["resource"]["id"], late["order_id"]);
    assert_eq!(events[4]["resource"]["id"], late["order_id"]);
    assert_eq!(events[4]["session_id"], next);
    let last = rest["next_cursor"].as_i64().unwrap();
    let session = tx
        .env()
        .records("pos.session")
        .unwrap()
        .browse([next])
        .unwrap();
    let cash_id: i64 = session
        .call(
            &mut tx,
            "cash_movement_v1",
            ("Cash count".to_string(), "100".to_string()),
        )
        .await
        .unwrap();
    let pending = event_page(&mut tx, config, last, 10).await;
    assert_eq!(pending["events"][0]["type"], "cash.moved");
    assert_eq!(pending["events"][0]["resource"]["id"], cash_id);
    let mut observer = orm.begin(SUPERUSER_ID).await.unwrap();
    assert_eq!(
        event_page(&mut observer, config, last, 10).await["events"],
        json!([])
    );
    observer.rollback().await.unwrap();
    drop(observer);
    tx.rollback().await.unwrap();
    drop(tx);
    let mut observer = orm.begin(SUPERUSER_ID).await.unwrap();
    assert_eq!(
        event_page(&mut observer, config, last, 10).await["next_cursor"],
        last
    );
    observer.rollback().await.unwrap();
    drop(observer);
    event_reader_access(&db, &orm, &application, config).await;
}

async fn event_page(tx: &mut Transaction, config: i64, after: i64, limit: i64) -> Json {
    let register = tx
        .env()
        .records("pos.config")
        .unwrap()
        .browse([config])
        .unwrap();
    body(
        register
            .call::<_, Value>(tx, "events_v1", (after, limit))
            .await
            .unwrap(),
    )
}

async fn event_reader_access(
    db: &erp_testkit::TestDb,
    orm: &erp_orm::Orm,
    application: &erp_orm::Orm,
    config: i64,
) {
    use erp_orm::{Command, RawVals};
    let company = support::xid(db, "membership", "demo_operator").await;
    let group = support::xid(db, "point_of_sale", "group_event_reader").await;
    let other = support::xid(db, "point_of_sale", "demo_register_partner").await;
    let mut tx = erp_testkit::begin_audited_fixture(orm, SUPERUSER_ID)
        .await
        .unwrap();
    let env = tx.env().with_company(company).unwrap();
    let partner = env
        .records("res.partner")
        .unwrap()
        .create(
            &mut tx,
            vec![RawVals::new().set_cell("name", Cell::Str("Register reader".into()))],
        )
        .await
        .unwrap();
    let user = env
        .records("res.users")
        .unwrap()
        .create(
            &mut tx,
            vec![
                RawVals::new()
                    .set_cell("name", Cell::Str("Register reader".into()))
                    .set_cell("login", Cell::Str("event-reader@example.invalid".into()))
                    .set_cell("partner_id", Cell::Id(partner.int().unwrap()))
                    .set_cell("company_id", Cell::Id(company))
                    .set_commands(
                        "company_ids",
                        [Command::set([
                            erp_fields::RecId::from_real(company).unwrap()
                        ])],
                    )
                    .set_commands(
                        "group_ids",
                        [Command::set([erp_fields::RecId::from_real(group).unwrap()])],
                    ),
            ],
        )
        .await
        .unwrap();
    let uid = erp_orm::UserId::new(user.int().unwrap()).unwrap();
    let user_record = user.rec_ids()[0];
    tx.commit().await.unwrap();
    drop(tx);
    for bound in [false, true, false] {
        let mut admin = orm.begin(SUPERUSER_ID).await.unwrap();
        let allowed = if bound { vec![user_record] } else { vec![] };
        admin
            .env()
            .records("pos.config")
            .unwrap()
            .browse([config])
            .unwrap()
            .write(
                &mut admin,
                RawVals::new().set_commands("event_reader_ids", [Command::set(allowed)]),
            )
            .await
            .unwrap();
        admin.commit().await.unwrap();
        drop(admin);
        let mut reader = application.begin(uid).await.unwrap();
        let env = reader.env().with_company(company).unwrap();
        let register = env.records("pos.config").unwrap().browse([config]).unwrap();
        let page = register
            .call::<_, Value>(&mut reader, "events_v1", (0_i64, 10_i64))
            .await;
        if bound {
            let result = body(page.unwrap());
            assert!(!result["events"].as_array().unwrap().is_empty());
            let outside = env.records("pos.config").unwrap().browse([other]).unwrap();
            assert!(
                outside
                    .call::<_, Value>(&mut reader, "events_v1", (0_i64, 10_i64))
                    .await
                    .is_err()
            );
            let events = env.records("pos.register.event").unwrap();
            let foreign_events = events
                .search(
                    &mut reader,
                    &erp_sdk::Domain::field("config_id").unwrap().eq(other),
                )
                .await
                .unwrap();
            assert!(foreign_events.is_empty());
            assert!(
                events
                    .check_access(&mut reader, erp_sdk::Operation::Create)
                    .await
                    .is_err()
            );
        } else {
            assert!(page.is_err());
        }
        reader.rollback().await.unwrap();
    }
}

#[test]
fn late_receipt_review_keeps_declines_unsettled_and_accepts_once() {
    run(late_receipt_review());
}

async fn late_receipt_review() {
    use erp_addon_base::ir_config_setting::{read_values, write_values};
    use erp_fields::RecId;
    use erp_orm::{Command, Context, RawVals, UserId};
    use erp_sdk::views::wire::{SettingsScope, WireId};

    let (db, _) = support::demo().await;
    let system = support::system(db.pool().clone());
    let outcome = Box::pin(system.button_immediate_install(
        &system.system_env(Context::new()),
        &[erp_modules::ModuleName::new("approvals").unwrap()],
    ))
    .await
    .unwrap();
    assert!(outcome.post_commit.is_clean());
    let orm = outcome.orm;
    let config = support::xid(&db, "point_of_sale", "demo_register").await;
    let company = support::xid(&db, "membership", "demo_operator").await;
    let manager = support::xid(&db, "point_of_sale", "demo_cashier").await;
    let group = support::xid(&db, "point_of_sale", "group_manager").await;
    let product = support::xid(&db, "point_of_sale", "demo_service").await;
    let cash = support::xid(&db, "point_of_sale", "demo_cash").await;
    let mut tx = support::membership_setup(&orm).await.unwrap();
    let env = tx.env().with_company(company).unwrap();
    env.records("res.users")
        .unwrap()
        .browse([manager])
        .unwrap()
        .write(
            &mut tx,
            RawVals::new().set_commands(
                "group_ids",
                [Command::set([RecId::from_real(group).unwrap()])],
            ),
        )
        .await
        .unwrap();
    let scope = || SettingsScope::Company {
        company_id: WireId::try_from(u64::try_from(company).unwrap()).unwrap(),
    };
    let key = "approvals.late_receipts";
    let current = read_values(&env, &mut tx, scope(), vec![key.into()])
        .await
        .unwrap();
    let revision = json!(current)["revision"].as_str().unwrap().to_owned();
    write_values(
        &env,
        &mut tx,
        scope(),
        revision,
        vec![(key.into(), Value::Bool(true))],
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();

    let source = support::shift(&orm, config).await;
    let mut tx = orm.begin(SUPERUSER_ID).await.unwrap();
    let session = tx
        .env()
        .records("pos.session")
        .unwrap()
        .browse([source])
        .unwrap();
    let mut cart = json!({"key":"offline-review","lines":[{"key":"service","product_id":product,"qty":"2"}],"payments":[]});
    let quote = call(&session, &mut tx, "quote_v1", &cart).await;
    let catalog = body(
        session
            .call::<(), Value>(&mut tx, "catalog_v1", ())
            .await
            .unwrap(),
    );
    cart["payments"] = json!([{"method_id":cash,"amount":quote["total"]}]);
    cart["catalog_id"] = catalog["catalog_id"].clone();
    cart["expected_total"] = quote["total"].clone();
    session
        .call::<_, ()>(&mut tx, "close_v1", ("0".to_owned(), String::new()))
        .await
        .unwrap();
    let late = call(&session, &mut tx, "submit_v1", &cart).await;
    assert_eq!(late, call(&session, &mut tx, "submit_v1", &cart).await);
    let id = late["order_id"].as_i64().unwrap();
    tx.commit().await.unwrap();

    let application = support::application(&db, &orm).await;
    let reviewer = UserId::new(manager).unwrap();
    let order = |tx: &Transaction| {
        tx.env()
            .with_company(company)
            .unwrap()
            .records("pos.order")
            .unwrap()
            .browse([id])
            .unwrap()
    };
    let mut tx = application.begin(reviewer).await.unwrap();
    let held = order(&tx);
    assert_eq!(
        held.cell(&mut tx, "late_review").await.unwrap(),
        Cell::Str("pending".into())
    );
    assert_eq!(
        held.cell(&mut tx, "approval_visible").await.unwrap(),
        Cell::Bool(true)
    );
    // An inbox approval without a live destination cannot consume the decision.
    assert!(
        erp_addon_approvals::documents::decide(&mut tx, &held, true, "Check")
            .await
            .is_err()
    );
    erp_addon_approvals::documents::decide(&mut tx, &held, false, "Recheck allocation")
        .await
        .unwrap();
    assert_eq!(
        held.cell(&mut tx, "late_review").await.unwrap(),
        Cell::Str("declined".into())
    );
    assert!(
        held.related(&mut tx, "payment_ids")
            .await
            .unwrap()
            .is_empty()
    );
    tx.commit().await.unwrap();

    let next = support::shift(&orm, config).await;
    let mut tx = application.begin(reviewer).await.unwrap();
    assert!(
        order(&tx)
            .call::<_, Value>(&mut tx, "accept_late_v1", (next,))
            .await
            .is_err()
    );
    tx.rollback().await.unwrap();
    let mut tx = orm.begin(SUPERUSER_ID).await.unwrap();
    order(&tx)
        .call::<_, ()>(&mut tx, "action_resubmit_late", ())
        .await
        .unwrap();
    tx.commit().await.unwrap();

    let mut tx = application.begin(reviewer).await.unwrap();
    let held = order(&tx);
    assert!(
        held.call::<_, Value>(&mut tx, "accept_late_v1", (source,))
            .await
            .is_err()
    );
    for _ in 0..2 {
        let response = held
            .call::<_, Value>(&mut tx, "accept_late_v1", (next,))
            .await
            .unwrap();
        assert_eq!(body(response)["state"], "paid");
    }
    assert_eq!(
        held.cell(&mut tx, "late_review").await.unwrap(),
        Cell::Str("accepted".into())
    );
    assert_eq!(
        held.cell(&mut tx, "settlement_session_id").await.unwrap(),
        Cell::Id(next)
    );
    assert_eq!(held.related(&mut tx, "payment_ids").await.unwrap().len(), 1);
    let decisions = tx.query("SELECT state FROM ir_approval_request WHERE target_model='pos.order' AND document_id=$1 ORDER BY id", &[&id]).await.unwrap();
    assert_eq!(decisions.len(), 2);
    assert_eq!(decisions[0].get::<_, String>(0), "denied");
    assert_eq!(decisions[1].get::<_, String>(0), "approved");
    tx.commit().await.unwrap();
    db.cleanup().await.unwrap();
}
