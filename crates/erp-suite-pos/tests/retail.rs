// SPDX-License-Identifier: MIT OR Apache-2.0
//! PostgreSQL scenarios kept separate from the registry and arithmetic tests.
#![allow(clippy::unwrap_used, clippy::panic, reason = "integration assertions")]
mod support;
use erp_fields::{Cell, Decimal, Value};
use erp_orm::{Records, SUPERUSER_ID, Transaction};
use serde_json::{Value as Json, json};

const CASH_ACCOUNT: &str =
    include_str!("../../../addons/point_of_sale/migrations/1.9/post-register-cash-account.sql");
const AMOUNT_KEPT: &str =
    include_str!("../../../addons/point_of_sale/migrations/1.9/post-payment-amount-kept.sql");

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
async fn decimal(row: &Records, tx: &mut Transaction, field: &'static str) -> Decimal {
    let Cell::Decimal(value) = row.cell(tx, field).await.unwrap() else {
        panic!("Missing {field}")
    };
    value
}

/// Every payment with its method, the amount handed over and the amount kept.
async fn tenders(tx: &mut Transaction) -> Vec<(i64, i64, Decimal, Decimal)> {
    tx.flush().await.unwrap();
    tx.query(
        "SELECT order_id::int8, method_id::int8, amount, net_amount FROM pos_payment ORDER BY id",
        &[],
    )
    .await
    .unwrap()
    .iter()
    .map(|row| (row.get(0), row.get(1), row.get(2), row.get(3)))
    .collect()
}

#[test]
fn cash_methods_follow_the_cash_account_of_their_register() {
    use erp_orm::RawVals;
    run(async {
        let (db, orm) = support::demo().await;
        let config = support::xid(&db, "point_of_sale", "demo_register").await;
        let company = support::xid(&db, "membership", "demo_operator").await;
        let product = support::xid(&db, "point_of_sale", "demo_service").await;
        let cash = support::xid(&db, "point_of_sale", "demo_cash").await;
        let till = support::xid(&db, "point_of_sale", "demo_till").await;

        // The cash methods of a register follow its cash account, an archived one as well.
        let mut tx = orm.begin(SUPERUSER_ID).await.unwrap();
        let env = tx.env().with_company(company).unwrap();
        let drawer = env
            .records("account.account")
            .unwrap()
            .browse([till])
            .unwrap()
            .copy(&mut tx, None)
            .await
            .unwrap()
            .int()
            .unwrap();
        let methods = env.records("pos.payment.method").unwrap();
        let archived = methods
            .create(
                &mut tx,
                vec![
                    RawVals::new()
                        .set_cell("name", Cell::Str("Old drawer".into()))
                        .set_cell("code", Cell::Str("OLD".into()))
                        .set_cell("config_id", Cell::Id(config))
                        .set_cell("account_id", Cell::Id(till))
                        .set_cell("active", Cell::Bool(false)),
                ],
            )
            .await
            .unwrap();
        let active = methods.browse([cash]).unwrap();
        env.records("pos.config")
            .unwrap()
            .browse([config])
            .unwrap()
            .write(
                &mut tx,
                RawVals::new().set_cell("cash_account_id", Cell::Id(drawer)),
            )
            .await
            .unwrap();
        for method in [&active, &archived] {
            assert_eq!(
                method.cell(&mut tx, "account_id").await.unwrap(),
                Cell::Id(drawer)
            );
        }
        // The upgrade repairs a register whose method stayed behind.
        tx.flush().await.unwrap();
        tx.execute(
            "UPDATE pos_payment_method SET account_id=$1 WHERE id=$2",
            &[&till, &cash],
        )
        .await
        .unwrap();
        for changed in [1, 0] {
            assert_eq!(tx.execute(CASH_ACCOUNT, &[]).await.unwrap(), changed);
        }
        tx.invalidate_all().await.unwrap();
        assert_eq!(
            active.cell(&mut tx, "account_id").await.unwrap(),
            Cell::Id(drawer)
        );
        tx.commit().await.unwrap();
        drop(tx);

        let shift = support::shift(&orm, config).await;
        let mut tx = orm.begin(SUPERUSER_ID).await.unwrap();
        let s = tx
            .env()
            .records("pos.session")
            .unwrap()
            .browse([shift])
            .unwrap();
        let mut cart = json!({"key":"change","lines":[{"key":"service","product_id":product,"qty":"2"}],"payments":[]});
        let total: Decimal = call(&s, &mut tx, "quote_v1", &cart).await["total"]
            .as_str()
            .unwrap()
            .parse()
            .unwrap();
        let handed = total + Decimal::from(15_000);
        cart["payments"] = json!([{"method_id":cash,"amount":handed.to_string()}]);
        call(&s, &mut tx, "submit_v1", &cart).await;

        // Tenders, change, a cash movement and the count meet on the new account only.
        s.call::<_, i64>(
            &mut tx,
            "cash_movement_v1",
            ("Bank drop".to_owned(), "-20000".to_owned()),
        )
        .await
        .unwrap();
        let left = total - Decimal::from(20_000);
        s.call::<_, ()>(&mut tx, "close_v1", (left.to_string(), String::new()))
            .await
            .unwrap();
        assert_eq!(decimal(&s, &mut tx, "expected_cash").await, left);
        let entry = s.related(&mut tx, "move_id").await.unwrap();
        let mut booked = Vec::new();
        for item in entry.related(&mut tx, "line_ids").await.unwrap().iter() {
            let Cell::Id(account) = item.cell(&mut tx, "account_id").await.unwrap() else {
                panic!("Missing account")
            };
            if [till, drawer].contains(&account) {
                booked.push((account, decimal(&item, &mut tx, "balance").await));
            }
        }
        assert_eq!(booked, [(drawer, left)]);
        tx.rollback().await.unwrap();
        drop(tx);
        db.cleanup().await.unwrap();
    });
}

#[test]
fn tenders_leave_out_the_change_given_back() {
    run(async {
        let (db, orm) = support::demo().await;
        let config = support::xid(&db, "point_of_sale", "demo_register").await;
        let product = support::xid(&db, "point_of_sale", "demo_service").await;
        let cash = support::xid(&db, "point_of_sale", "demo_cash").await;
        let bank = support::xid(&db, "point_of_sale", "demo_bank").await;
        let shift = support::shift(&orm, config).await;
        let mut tx = orm.begin(SUPERUSER_ID).await.unwrap();
        let s = tx
            .env()
            .records("pos.session")
            .unwrap()
            .browse([shift])
            .unwrap();
        let whole = |n: i64| Decimal::from(n);
        let mut cart = json!({"key":"cash","lines":[{"key":"service","product_id":product,"qty":"2"}],"payments":[]});
        let total: Decimal = call(&s, &mut tx, "quote_v1", &cart).await["total"]
            .as_str()
            .unwrap()
            .parse()
            .unwrap();
        assert!(total > whole(50_000), "{total}");
        let mut receipts = Vec::new();
        for (key, payments) in [
            ("cash", vec![(cash, total + whole(15_000))]),
            ("card", vec![(bank, total)]),
            // Change of 15,000: all of the last note and 10,000 of the cash before it.
            (
                "mixed",
                vec![
                    (bank, whole(30_000)),
                    (cash, total - whole(20_000)),
                    (cash, whole(5000)),
                ],
            ),
        ] {
            cart["key"] = json!(key);
            cart["payments"] = payments
                .iter()
                .map(|(method, n)| json!({"method_id":method,"amount":n.to_string()}))
                .collect();
            let paid = call(&s, &mut tx, "submit_v1", &cart).await;
            receipts.push(paid["order_id"].as_i64().unwrap());
        }
        let sold = tx
            .env()
            .records("pos.order")
            .unwrap()
            .browse([receipts[0]])
            .unwrap();
        let line = sold.related(&mut tx, "line_ids").await.unwrap();
        let refund = json!({"key":"back","reason":"Customer return","session_id":shift,
            "lines":[{"line_id":line.int().unwrap(),"qty":"2"}],"payments":[],"refund_method_id":cash});
        let back = call(&sold, &mut tx, "refund_v1", &refund).await;
        receipts.push(back["order_id"].as_i64().unwrap());

        let rows = tenders(&mut tx).await;
        let kept: Vec<_> = rows
            .iter()
            .filter(|row| receipts.contains(&row.0))
            .map(|row| (row.1, row.2, row.3))
            .collect();
        assert_eq!(
            kept,
            [
                (cash, total + whole(15_000), total),
                (bank, total, total),
                (bank, whole(30_000), whole(30_000)),
                (cash, total - whole(20_000), total - whole(30_000)),
                (cash, whole(5000), Decimal::ZERO),
                (cash, -total, -total),
            ]
        );
        assert_eq!(
            kept.iter().map(|row| row.2).sum::<Decimal>(),
            decimal(&s, &mut tx, "sales").await - decimal(&s, &mut tx, "refunds").await
        );
        // The upgrade fills the same amounts for receipts that were stored without them.
        tx.execute("UPDATE pos_payment SET net_amount=0", &[])
            .await
            .unwrap();
        tx.execute(AMOUNT_KEPT, &[]).await.unwrap();
        assert_eq!(tenders(&mut tx).await, rows);
        tx.rollback().await.unwrap();
        drop(tx);
        db.cleanup().await.unwrap();
    });
}

/// The fields that a form offers to the current user.
async fn form_fields(tx: &mut Transaction, model: &str) -> Json {
    let views = erp_addon_web::metadata_test_support::test_get_views(
        &tx.env(),
        tx,
        model,
        vec![Value::list([Value::False, Value::str("form")])],
        32 * 1024 * 1024,
    )
    .await
    .unwrap();
    json!(views.fields)[model].clone()
}

#[test]
fn a_manager_sees_the_cash_difference_before_approving_it() {
    use erp_orm::{RawVals, UserId};
    run(async {
        let (db, orm) = support::demo().await;
        let config = support::xid(&db, "point_of_sale", "demo_register").await;
        let product = support::xid(&db, "point_of_sale", "demo_service").await;
        let cash = support::xid(&db, "point_of_sale", "demo_cash").await;
        let uid = support::xid(&db, "point_of_sale", "demo_cashier").await;
        let shift = support::schedule(&orm, config, 100_000).await;
        let application = support::application(&db, &orm).await;
        let user = UserId::new(uid).unwrap();

        support::role(&db, &orm, uid, "group_cashier").await;
        let mut tx = application.begin(user).await.unwrap();
        let s = tx
            .env()
            .records("pos.session")
            .unwrap()
            .browse([shift])
            .unwrap();
        s.call::<_, ()>(
            &mut tx,
            "open_v1",
            ("100000".to_owned(), "Float from the safe".to_owned()),
        )
        .await
        .unwrap();
        let mut cart = json!({"key":"sale","lines":[{"key":"service","product_id":product,"qty":"1"}],"payments":[]});
        let total: Decimal = call(&s, &mut tx, "quote_v1", &cart).await["total"]
            .as_str()
            .unwrap()
            .parse()
            .unwrap();
        let handed = total + Decimal::from(40_000);
        cart["payments"] = json!([{"method_id":cash,"amount":handed.to_string()}]);
        call(&s, &mut tx, "submit_v1", &cart).await;
        s.call::<_, i64>(
            &mut tx,
            "cash_movement_v1",
            ("Parking".to_owned(), "-20000".to_owned()),
        )
        .await
        .unwrap();
        let expected = total + Decimal::from(80_000);
        let short = expected - Decimal::from(10_000);

        // The cashier counts without the figure and gets no hint of it.
        let hidden = s
            .call::<_, String>(&mut tx, "expected_cash_v1", ())
            .await
            .unwrap_err();
        assert_eq!(hidden.kind(), erp_fields::ErrorKind::Access);
        let refused = s
            .call::<_, ()>(&mut tx, "close_v1", (short.to_string(), String::new()))
            .await
            .unwrap_err();
        assert_eq!(refused.kind(), erp_fields::ErrorKind::Access);
        assert!(refused.message().contains("Count again"), "{refused}");
        assert!(
            !refused.message().contains(|c: char| c.is_ascii_digit()),
            "{refused}"
        );
        let fields = form_fields(&mut tx, "pos.close.wizard").await;
        assert!(!fields["counted"].is_null());
        for name in ["expected", "difference"] {
            assert!(fields[name].is_null(), "{name}");
        }
        tx.commit().await.unwrap();
        drop(tx);

        support::role(&db, &orm, uid, "group_manager").await;
        let mut tx = application.begin(user).await.unwrap();
        let env = tx.env();
        let s = env.records("pos.session").unwrap().browse([shift]).unwrap();
        let answer: String = s.call(&mut tx, "expected_cash_v1", ()).await.unwrap();
        assert_eq!(answer.parse::<Decimal>().unwrap(), expected);
        let fields = form_fields(&mut tx, "pos.close.wizard").await;
        for name in ["expected", "difference"] {
            assert!(!fields[name].is_null(), "{name}");
        }
        let dialog = env
            .records("pos.close.wizard")
            .unwrap()
            .create(
                &mut tx,
                vec![
                    RawVals::new()
                        .set_cell("session_id", Cell::Id(shift))
                        .set_cell("counted", Cell::Decimal(short)),
                ],
            )
            .await
            .unwrap();
        assert_eq!(decimal(&dialog, &mut tx, "expected").await, expected);
        assert_eq!(
            decimal(&dialog, &mut tx, "difference").await,
            Decimal::from(-10_000)
        );
        let refused = dialog
            .call::<_, Value>(&mut tx, "action_confirm", ())
            .await
            .unwrap_err();
        for figure in [expected, short, Decimal::from(-10_000)] {
            assert!(
                refused.message().contains(&figure.normalize().to_string()),
                "{refused}"
            );
        }
        dialog
            .write(
                &mut tx,
                RawVals::new().set_cell("note", Cell::Str("Wrong change given".into())),
            )
            .await
            .unwrap();
        dialog
            .call::<_, Value>(&mut tx, "action_confirm", ())
            .await
            .unwrap();
        assert_eq!(decimal(&s, &mut tx, "expected_cash").await, expected);
        assert_eq!(decimal(&s, &mut tx, "counted_cash").await, short);
        tx.rollback().await.unwrap();
        drop(tx);
        db.cleanup().await.unwrap();
    });
}

#[test]
fn opening_a_shift_compares_the_drawer_with_the_last_count() {
    use erp_orm::{RawVals, UserId};
    run(async {
        let (db, orm) = support::demo().await;
        let config = support::xid(&db, "point_of_sale", "demo_register").await;
        let uid = support::xid(&db, "point_of_sale", "demo_cashier").await;
        let whole = |n: i64| Decimal::from(n);
        let open = |counted: &str, reason: &str| (counted.to_owned(), reason.to_owned());

        // A register without an earlier count opens with its scheduled float.
        db.client()
            .await
            .unwrap()
            .execute("DELETE FROM pos_register_event", &[])
            .await
            .unwrap();
        let first = support::schedule(&orm, config, 500_000).await;
        let mut tx = orm.begin(SUPERUSER_ID).await.unwrap();
        let s = tx
            .env()
            .records("pos.session")
            .unwrap()
            .browse([first])
            .unwrap();
        assert_eq!(
            decimal(&s, &mut tx, "expected_opening").await,
            whole(500_000)
        );
        let refused = s
            .call::<_, ()>(&mut tx, "open_v1", open("450000", " "))
            .await
            .unwrap_err();
        for figure in ["500000", "450000"] {
            assert!(refused.message().contains(figure), "{refused}");
        }
        s.call::<_, ()>(&mut tx, "action_open", ()).await.unwrap();
        s.call::<_, ()>(&mut tx, "close_v1", open("750000", "Old takings found"))
            .await
            .unwrap();
        tx.commit().await.unwrap();
        drop(tx);

        // The next cashier cannot read that shift, but sees what it left.
        let second = support::schedule(&orm, config, 100_000).await;
        support::role(&db, &orm, uid, "group_cashier").await;
        let application = support::application(&db, &orm).await;
        let user = UserId::new(uid).unwrap();
        let mut tx = orm.begin(SUPERUSER_ID).await.unwrap();
        let other = support::xid(&db, "point_of_sale", "demo_cashier_partner").await;
        tx.execute(
            "UPDATE pos_session SET cashier_id=$1 WHERE id=$2",
            &[&other, &first],
        )
        .await
        .unwrap();
        tx.commit().await.unwrap();
        drop(tx);
        let mut tx = application.begin(user).await.unwrap();
        let s = tx
            .env()
            .records("pos.session")
            .unwrap()
            .browse([second])
            .unwrap();
        assert!(!form_fields(&mut tx, "pos.session").await["expected_opening"].is_null());
        assert_eq!(
            decimal(&s, &mut tx, "expected_opening").await,
            whole(750_000)
        );
        let refused = s
            .call::<_, ()>(&mut tx, "action_open", ())
            .await
            .unwrap_err();
        for figure in ["750000", "100000"] {
            assert!(refused.message().contains(figure), "{refused}");
        }
        s.call::<_, ()>(&mut tx, "open_v1", open("750000", ""))
            .await
            .unwrap();
        assert_eq!(decimal(&s, &mut tx, "opening_cash").await, whole(750_000));
        assert_eq!(
            decimal(&s, &mut tx, "opening_difference").await,
            Decimal::ZERO
        );
        tx.rollback().await.unwrap();
        drop(tx);

        // The dialog of the shift form: the float differs, so it asks for the reason and keeps it.
        let mut tx = application.begin(user).await.unwrap();
        let env = tx.env();
        let s = env
            .records("pos.session")
            .unwrap()
            .browse([second])
            .unwrap();
        let action = body(s.call(&mut tx, "action_open_wizard", ()).await.unwrap());
        assert_eq!(action["res_model"], "pos.open.wizard");
        assert_eq!(action["context"]["default_session_id"], json!(second));
        let float: Decimal = action["context"]["default_counted"]
            .as_str()
            .unwrap()
            .parse()
            .unwrap();
        assert_eq!(float, whole(100_000));
        assert!(!form_fields(&mut tx, "pos.open.wizard").await["reason"].is_null());
        let dialog = env
            .records("pos.open.wizard")
            .unwrap()
            .create(
                &mut tx,
                vec![
                    RawVals::new()
                        .set_cell("session_id", Cell::Id(second))
                        .set_cell("counted", Cell::Decimal(float)),
                ],
            )
            .await
            .unwrap();
        assert_eq!(decimal(&dialog, &mut tx, "expected").await, whole(750_000));
        let refused = dialog
            .call::<_, Value>(&mut tx, "action_confirm", ())
            .await
            .unwrap_err();
        assert!(refused.message().contains("reason"), "{refused}");
        dialog
            .write(
                &mut tx,
                RawVals::new().set_cell("reason", Cell::Str("Taken to the bank".into())),
            )
            .await
            .unwrap();
        dialog
            .call::<_, Value>(&mut tx, "action_confirm", ())
            .await
            .unwrap();
        for (field, figure) in [
            ("opening_cash", 100_000),
            ("opening_difference", -650_000),
            ("expected_opening", 750_000),
        ] {
            assert_eq!(decimal(&s, &mut tx, field).await, whole(figure), "{field}");
        }
        assert_eq!(
            s.cell(&mut tx, "opening_note").await.unwrap(),
            Cell::Str("Taken to the bank".into())
        );
        // The shift answers for the cash that it opened with.
        s.call::<_, ()>(&mut tx, "close_v1", open("100000", ""))
            .await
            .unwrap();
        assert_eq!(decimal(&s, &mut tx, "cash_difference").await, Decimal::ZERO);
        tx.rollback().await.unwrap();
        drop(tx);
        db.cleanup().await.unwrap();
    });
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
        let schedule = || {
            RawVals::new()
                .set_cell("name", Cell::Str("Scheduled at the register".into()))
                .set_cell("config_id", Cell::Id(config))
                .set_cell("cashier_id", Cell::Id(uid))
                .set_cell("starts_at", Cell::DateTime(DateTime::from_micros(now)))
                .set_cell(
                    "ends_at",
                    Cell::DateTime(DateTime::from_micros(now + 3_600_000_000)),
                )
        };
        let created = sessions.create(&mut tx, vec![schedule()]).await.unwrap();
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

        // A shift scheduled by mistake is cancelled instead, and the register no longer offers it.
        let register = env.records("pos.config").unwrap().browse([config]).unwrap();
        assert_eq!(
            register.cell(&mut tx, "shift_status").await.unwrap(),
            Cell::Str("Scheduled".into())
        );
        let scheduled = sessions
            .search(
                &mut tx,
                &(erp_sdk::Domain::field("config_id").unwrap().eq(config)
                    & erp_sdk::Domain::field("state").unwrap().eq("scheduled")),
            )
            .await
            .unwrap();
        assert!(scheduled.ids().contains(&created.int().unwrap()));
        for shift in scheduled.iter() {
            shift
                .call::<_, ()>(&mut tx, "action_cancel", ())
                .await
                .unwrap();
        }
        assert_eq!(
            created.cell(&mut tx, "state").await.unwrap(),
            Cell::Str("cancelled".into())
        );
        assert_eq!(
            register.cell(&mut tx, "shift_status").await.unwrap(),
            Cell::Str("Closed".into())
        );
        let next = sessions.create(&mut tx, vec![schedule()]).await.unwrap();
        next.call::<_, ()>(
            &mut tx,
            "open_v1",
            ("0".to_owned(), "Taken to the bank".to_owned()),
        )
        .await
        .unwrap();
        for (shift, method, message) in [
            (&created, "action_open", "Open a scheduled session."),
            (
                &next,
                "action_cancel",
                "Only a scheduled shift can be cancelled.",
            ),
        ] {
            let refused = shift.call::<_, ()>(&mut tx, method, ()).await.unwrap_err();
            assert!(refused.message().contains(message), "{refused}");
        }
        tx.rollback().await.unwrap();
        drop(tx);

        let cashier = support::xid(&db, "point_of_sale", "demo_cashier_partner").await;
        let mut tx = application
            .begin(UserId::new(cashier).unwrap())
            .await
            .unwrap();
        let own = tx
            .env()
            .records("pos.session")
            .unwrap()
            .search(
                &mut tx,
                &erp_sdk::Domain::field("state").unwrap().eq("scheduled"),
            )
            .await
            .unwrap();
        let refused = own
            .call::<_, ()>(&mut tx, "action_cancel", ())
            .await
            .unwrap_err();
        assert_eq!(refused.kind(), erp_fields::ErrorKind::Access);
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
        // Every transfer of the company is inspected, but a receipt completes its own transfer.
        let company = s.cell(&mut tx, "company_id").await.unwrap();
        tx.env()
            .records("quality.point")
            .unwrap()
            .create(
                &mut tx,
                vec![
                    erp_orm::RawVals::new()
                        .set_cell("title", Cell::Str("Outgoing seal inspection".into()))
                        .set_cell("company_id", company),
                ],
            )
            .await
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
        let refund = tx
            .env()
            .records("pos.order")
            .unwrap()
            .browse([returned["order_id"].as_i64().unwrap()])
            .unwrap();
        for order in [&receipt, &refund] {
            let transfer = order.related(&mut tx, "picking_id").await.unwrap();
            assert_eq!(
                transfer.cell(&mut tx, "state").await.unwrap(),
                Cell::Str("done".into())
            );
            assert_eq!(
                transfer.cell(&mut tx, "quality_check_count").await.unwrap(),
                Cell::Int(0)
            );
        }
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
    let waiting = held
        .related(&mut tx, "session_id")
        .await
        .unwrap()
        .related(&mut tx, "review_order_ids")
        .await
        .unwrap();
    assert_eq!(waiting.ids(), held.ids());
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
    // The list of waiting receipts was read above; the next request reads it afresh.
    tx.flush().await.unwrap();
    tx.invalidate_all().await.unwrap();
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
    // Each shift lists the receipts behind its own totals, so the late one counts once.
    let sold_on = held.related(&mut tx, "session_id").await.unwrap();
    assert!(
        sold_on
            .related(&mut tx, "review_order_ids")
            .await
            .unwrap()
            .is_empty()
    );
    for (shift, listed) in [(&sold_on, 2), (&received, 1)] {
        let receipts = shift.related(&mut tx, "settled_order_ids").await.unwrap();
        assert_eq!(receipts.len(), listed);
        let mut net = Decimal::ZERO;
        for receipt in receipts.iter() {
            net += decimal(&receipt, &mut tx, "total").await;
        }
        assert_eq!(
            net,
            decimal(shift, &mut tx, "sales").await - decimal(shift, &mut tx, "refunds").await
        );
    }
    tx.commit().await.unwrap();
    drop(tx);
    // The cashier who counts the money of the late receipt sees it, not only the one who sold it.
    let other = support::xid(&db, "point_of_sale", "demo_cashier_partner").await;
    let cashier = support::xid(&db, "point_of_sale", "demo_cashier").await;
    let group = support::xid(&db, "point_of_sale", "group_cashier").await;
    let mut tx = support::membership_setup(&orm).await.unwrap();
    tx.env()
        .records("res.users")
        .unwrap()
        .browse([cashier])
        .unwrap()
        .write(
            &mut tx,
            erp_orm::RawVals::new().set_commands(
                "group_ids",
                [erp_orm::Command::set([
                    erp_fields::RecId::from_real(group).unwrap()
                ])],
            ),
        )
        .await
        .unwrap();
    tx.execute(
        "UPDATE pos_session SET cashier_id=$1 WHERE id=$2",
        &[&other, &open],
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    drop(tx);
    let mut tx = application
        .begin(erp_orm::UserId::new(cashier).unwrap())
        .await
        .unwrap();
    let mine = tx
        .env()
        .records("pos.session")
        .unwrap()
        .browse([next])
        .unwrap()
        .related(&mut tx, "settled_order_ids")
        .await
        .unwrap();
    assert_eq!(mine.ids(), [held.int().unwrap()]);
    for part in ["line_ids", "payment_ids"] {
        assert_eq!(
            mine.related(&mut tx, part).await.unwrap().len(),
            1,
            "{part}"
        );
    }
    tx.rollback().await.unwrap();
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

/// A Retail Manager without system rights chooses the middleware's account on the register's form,
/// sees its name there and takes it off again. Only the chosen account reads the events.
async fn event_reader_access(
    db: &erp_testkit::TestDb,
    orm: &erp_orm::Orm,
    application: &erp_orm::Orm,
    config: i64,
) {
    use erp_orm::{Command, RawVals};
    let company = support::xid(db, "membership", "demo_operator").await;
    let other = support::xid(db, "point_of_sale", "demo_register_partner").await;
    let mut tx = erp_testkit::begin_audited_fixture(orm, SUPERUSER_ID)
        .await
        .unwrap();
    let env = tx.env().with_company(company).unwrap();
    let mut users = Vec::new();
    for (name, group) in [
        ("Register reader", "group_event_reader"),
        ("Branch manager", "group_manager"),
    ] {
        let group = support::xid(db, "point_of_sale", group).await;
        let partner = env
            .records("res.partner")
            .unwrap()
            .create(
                &mut tx,
                vec![RawVals::new().set_cell("name", Cell::Str(name.into()))],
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
                        .set_cell("name", Cell::Str(name.into()))
                        .set_cell(
                            "login",
                            Cell::Str(format!("{group}@example.invalid").into()),
                        )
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
        users.push(erp_orm::UserId::new(user.int().unwrap()).unwrap());
    }
    let (uid, manager) = (users[0], users[1]);
    tx.commit().await.unwrap();
    drop(tx);
    let web = async |tx: &mut Transaction, records: Records, method: &str, args: Json| {
        let answer = records
            .web_call(tx, method, &erp_orm::ir_default::json_to_value(&args))
            .await
            .unwrap();
        erp_fields::convert::value_to_json(&answer).unwrap()
    };
    for bound in [false, true, false] {
        let mut form = erp_testkit::begin_audited_fixture(application, manager)
            .await
            .unwrap();
        let env = form.env().with_company(company).unwrap();
        let ask = json!({"name": "Register rea", "specification": {"display_name": {}}});
        let accounts = env.records("res.users").unwrap();
        let offered = web(&mut form, accounts, "web_name_search", ask).await;
        assert_eq!(offered[0]["id"], uid.get());
        let register = env.records("pos.config").unwrap().browse([config]).unwrap();
        let save = json!({
            "vals": {"event_reader_ids": [[if bound { 4 } else { 3 }, uid.get()]]},
            "specification": {"event_reader_ids": {"fields": {"display_name": {}}}},
        });
        let saved = web(&mut form, register, "web_save", save).await;
        let shown = if bound {
            json!([{"id": uid.get(), "display_name": "Register reader"}])
        } else {
            json!([])
        };
        assert_eq!(saved[0]["event_reader_ids"], shown);
        form.commit().await.unwrap();
        drop(form);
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
