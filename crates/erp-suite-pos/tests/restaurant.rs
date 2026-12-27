// SPDX-License-Identifier: MIT OR Apache-2.0
//! Deferred PostgreSQL coverage of the native dining-room to retail receipt contract.
#![allow(clippy::unwrap_used, clippy::panic, reason = "integration assertions")]
mod support;

use erp_fields::{Cell, DateTime, Decimal, ErrorKind, RecId, Value};
use erp_orm::{Command, Operation, Orm, RawVals, Records, SUPERUSER_ID, Transaction, UserId};
use erp_testkit::TestDb;
use serde_json::{Value as Json, json};

fn returned(value: Value) -> Json {
    match value {
        Value::Json(v) => (*v).clone(),
        _ => panic!("expected a JSON POS response"),
    }
}

fn run<F: Future<Output = ()>>(scenario: impl FnOnce() -> F + Send + 'static) {
    std::thread::Builder::new()
        .stack_size(16 * 1024 * 1024)
        .spawn(move || {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap()
                .block_on(scenario());
        })
        .unwrap()
        .join()
        .unwrap();
}

#[test]
fn one_table_two_courses_move_cancel_and_split_one_paid_receipt() {
    run(scenario);
}

#[test]
fn every_cashier_serves_on_the_open_shift_of_the_register() {
    run(second_waiter);
}

#[test]
fn a_check_refuses_items_that_need_a_lot_or_bundle_choices() {
    run(unsellable_items);
}

#[test]
fn open_checks_move_to_the_next_shift_before_closing() {
    run(handover);
}

/// Another cashier of the Jakarta company, who may not read a colleague's shift.
async fn second_cashier(db: &TestDb, orm: &Orm, company: i64) -> i64 {
    let group = support::xid(db, "point_of_sale", "group_cashier").await;
    let mut tx = support::membership_setup(orm).await.unwrap();
    let env = tx.env().with_company(company).unwrap();
    let name = || Cell::Str("Budi Santoso".into());
    let partner = env
        .records("res.partner")
        .unwrap()
        .create(&mut tx, vec![RawVals::new().set_cell("name", name())])
        .await
        .unwrap();
    let user = env
        .records("res.users")
        .unwrap()
        .create(
            &mut tx,
            vec![
                RawVals::new()
                    .set_cell("name", name())
                    .set_cell("login", Cell::Str("second-cashier@example.invalid".into()))
                    .set_cell("partner_id", Cell::Id(partner.int().unwrap()))
                    .set_cell("company_id", Cell::Id(company))
                    .set_commands(
                        "company_ids",
                        [Command::link(RecId::from_real(company).unwrap())],
                    )
                    .set_commands(
                        "group_ids",
                        [Command::link(RecId::from_real(group).unwrap())],
                    ),
            ],
        )
        .await
        .unwrap();
    tx.commit().await.unwrap();
    user.int().unwrap()
}

async fn acting(orm: &Orm, user: i64) -> Transaction {
    orm.begin(UserId::new(user).unwrap()).await.unwrap()
}

fn record(tx: &Transaction, company: i64, model: &str, id: i64) -> Records {
    let env = tx.env().with_company(company).unwrap();
    env.records(model).unwrap().browse([id]).unwrap()
}

async fn revision(tx: &mut Transaction, check: &Records) -> i64 {
    let Cell::Int(revision) = check.cell(tx, "revision").await.unwrap() else {
        panic!("missing revision")
    };
    i64::from(revision)
}

async fn name(tx: &mut Transaction, record: &Records) -> String {
    let Cell::Str(name) = record.cell(tx, "name").await.unwrap() else {
        panic!("missing name")
    };
    name.to_string()
}

async fn open(
    tx: &mut Transaction,
    session: &Records,
    called: &str,
    table: Option<i64>,
) -> Records {
    let opened = returned(
        session
            .call(tx, "open_check_v1", (called.to_owned(), 2i64, table))
            .await
            .unwrap(),
    );
    let checks = session.env().records("pos.restaurant.check").unwrap();
    checks
        .browse([opened["check_id"].as_i64().unwrap()])
        .unwrap()
}

/// Order one item and send it to the kitchen.
async fn order(
    tx: &mut Transaction,
    check: &Records,
    product: i64,
    station: i64,
    qty: &str,
) -> Records {
    let item = json!({"product_id":product,"station_id":station,"course":1,"qty":qty});
    let current = revision(tx, check).await;
    let _: Value = check
        .call(tx, "add_item_v1", (current, item.to_string()))
        .await
        .unwrap();
    let sent = returned(
        check
            .call(tx, "send_course_v1", (current + 1, 1i64))
            .await
            .unwrap(),
    );
    let tickets = check.env().records("pos.restaurant.ticket").unwrap();
    tickets
        .browse([sent["ticket_ids"][0].as_i64().unwrap()])
        .unwrap()
}

async fn pay(tx: &mut Transaction, check: &Records, method: i64) -> Decimal {
    let current = revision(tx, check).await;
    let quote = returned(
        check
            .call(
                tx,
                "quote_bills_v1",
                (current, "{}".to_owned(), None::<String>),
            )
            .await
            .unwrap(),
    );
    let total = quote["quote"]["total"].as_str().unwrap().to_owned();
    let options = json!({"payments":[{"method_id":method,"amount":total}],"expected_total":total});
    let _: Value = check
        .call(
            tx,
            "checkout_v1",
            (current, options.to_string(), None::<String>),
        )
        .await
        .unwrap();
    total.parse().unwrap()
}

#[test]
fn serving_every_ticket_on_a_paid_check_frees_its_table_once() {
    run(|| async {
        let (db, orm) = support::demo().await;
        let config = support::xid(&db, "point_of_sale", "demo_register").await;
        let product = support::xid(&db, "point_of_sale", "demo_service").await;
        let cash = support::xid(&db, "point_of_sale", "demo_cash").await;
        let cashier = support::xid(&db, "point_of_sale", "demo_cashier").await;
        let company = support::xid(&db, "membership", "demo_operator").await;
        let table = support::xid(&db, "pos_restaurant", "demo_table_a").await;
        let kitchen = support::xid(&db, "pos_restaurant", "demo_station_kitchen").await;
        let shift = support::shift(&orm, config).await;
        let app = support::application(&db, &orm).await;
        let mut tx = acting(&app, cashier).await;
        let session = record(&tx, company, "pos.session", shift);
        let check = open(&mut tx, &session, "Meja 01", Some(table)).await;
        let first = order(&mut tx, &check, product, kitchen, "1").await;
        let second = order(&mut tx, &check, product, kitchen, "2").await;
        let _: () = first.call(&mut tx, "action_ready", ()).await.unwrap();
        let other = open(&mut tx, &session, "", None).await;
        let separate = order(&mut tx, &other, product, kitchen, "1").await;
        pay(&mut tx, &check, cash).await;
        assert_eq!(
            check.cell(&mut tx, "state").await.unwrap(),
            Cell::Str("paid".into())
        );
        let rev = revision(&mut tx, &check).await;
        let stale = check
            .call::<_, i64>(&mut tx, "serve_all_v1", (rev - 1,))
            .await
            .unwrap_err();
        assert_eq!(stale.kind(), ErrorKind::Conflict);
        let next: i64 = check.call(&mut tx, "serve_all_v1", (rev,)).await.unwrap();
        assert_eq!(next, rev + 1);
        for ticket in [first, second] {
            assert_eq!(
                ticket.cell(&mut tx, "state").await.unwrap(),
                Cell::Str("served".into())
            );
        }
        assert_eq!(
            separate.cell(&mut tx, "state").await.unwrap(),
            Cell::Str("sent".into())
        );

        // Serving and opening the next check are separate requests. Commit the table release
        // before retrying service so the occupancy index and the cashier see the same state.
        tx.commit().await.unwrap();
        drop(tx);
        let mut tx = acting(&app, cashier).await;
        let check = record(&tx, company, "pos.restaurant.check", check.int().unwrap());
        let other = record(&tx, company, "pos.restaurant.check", other.int().unwrap());
        let session = record(&tx, company, "pos.session", shift);
        let retry = check
            .call::<_, i64>(&mut tx, "serve_all_v1", (rev,))
            .await
            .unwrap_err();
        assert_eq!(retry.kind(), ErrorKind::Validation, "{retry}");
        assert_eq!(revision(&mut tx, &check).await, next);
        assert_eq!(
            check.cell(&mut tx, "state").await.unwrap(),
            Cell::Str("closed".into())
        );
        let fresh = open(&mut tx, &session, "Meja 01", Some(table)).await;
        assert_ne!(fresh.int().unwrap(), check.int().unwrap());
        let rev = revision(&mut tx, &other).await;
        let _: i64 = other.call(&mut tx, "serve_all_v1", (rev,)).await.unwrap();
        assert_eq!(
            other.cell(&mut tx, "state").await.unwrap(),
            Cell::Str("open".into())
        );
        tx.rollback().await.unwrap();
    });
}

async fn second_waiter() {
    let (db, orm) = support::demo().await;
    let config = support::xid(&db, "point_of_sale", "demo_register").await;
    let product = support::xid(&db, "point_of_sale", "demo_service").await;
    let rina = support::xid(&db, "point_of_sale", "demo_cashier").await;
    let elsewhere = support::xid(&db, "point_of_sale", "demo_cashier_partner").await;
    let company = support::xid(&db, "membership", "demo_operator").await;
    let other_company = support::xid(&db, "membership", "demo_participant").await;
    let table_a = support::xid(&db, "pos_restaurant", "demo_table_a").await;
    let table_b = support::xid(&db, "pos_restaurant", "demo_table_b").await;
    let kitchen = support::xid(&db, "pos_restaurant", "demo_station_kitchen").await;
    let ticket_form = support::xid(&db, "pos_restaurant", "ticket_form").await;
    let budi = second_cashier(&db, &orm, company).await;
    let app = support::application(&db, &orm).await;

    let mut tx = acting(&app, budi).await;
    let register = record(&tx, company, "pos.config", config);
    let shown = returned(
        register
            .call(&mut tx, "dining_shift_v1", (None::<i64>,))
            .await
            .unwrap(),
    );
    assert_eq!(shown, json!({"session":null,"catalog":null}));
    tx.rollback().await.unwrap();
    drop(tx);

    let shift = support::shift(&orm, config).await;
    let mut tx = acting(&app, budi).await;
    let register = record(&tx, company, "pos.config", config);
    let session = record(&tx, company, "pos.session", shift);
    let refused = session
        .check_access(&mut tx, Operation::Read)
        .await
        .unwrap_err();
    assert_eq!(refused.kind(), ErrorKind::Access);
    // The shift of a colleague shows who runs it and its menu, not its cash.
    let shown = returned(
        register
            .call(&mut tx, "dining_shift_v1", (None::<i64>,))
            .await
            .unwrap(),
    );
    let known =
        json!({"id":shift,"name":"Test shift","cashier_id":[rina,"Rina Wijaya"],"state":"open"});
    assert_eq!(shown["session"], known);
    let menu = shown["catalog"]["products"].as_array().unwrap();
    assert!(menu.iter().any(|item| item["product_id"] == product));
    let shown = returned(
        register
            .call(&mut tx, "dining_shift_v1", (Some(shift),))
            .await
            .unwrap(),
    );
    assert_eq!(shown, json!({"session":known,"catalog":null}));

    // Takeaways without a name get the next number, also after one moved to a table.
    let first = open(&mut tx, &session, "", None).await;
    assert_eq!(name(&mut tx, &first).await, "Takeaway #1");
    let second = open(&mut tx, &session, " ", None).await;
    assert_eq!(name(&mut tx, &second).await, "Takeaway #2");
    let _: i64 = second
        .call(&mut tx, "move_table_v1", (1i64, table_b))
        .await
        .unwrap();
    assert_eq!(name(&mut tx, &second).await, "Takeaway #2");
    let _: i64 = second
        .call(&mut tx, "cancel_check_v1", (2i64,))
        .await
        .unwrap();
    let third = open(&mut tx, &session, "", None).await;
    assert_eq!(name(&mut tx, &third).await, "Takeaway #3");

    // A check named after its table follows it, so the next guests there are not its namesake.
    let dinner = open(&mut tx, &session, "Meja 01", Some(table_a)).await;
    let ticket = order(&mut tx, &dinner, product, kitchen, "2").await;
    assert_eq!(
        ticket.cell(&mut tx, "check_id").await.unwrap(),
        Cell::Id(dinner.int().unwrap())
    );
    let current = revision(&mut tx, &dinner).await;
    let _: i64 = dinner
        .call(&mut tx, "move_table_v1", (current, table_b))
        .await
        .unwrap();
    assert_eq!(name(&mut tx, &dinner).await, "Meja 02");
    tx.flush().await.unwrap();
    let next = open(&mut tx, &session, "Meja 01", Some(table_a)).await;
    let current = revision(&mut tx, &dinner).await;
    let _: i64 = next
        .call(
            &mut tx,
            "merge_check_v1",
            (1i64, dinner.int().unwrap(), current),
        )
        .await
        .unwrap();
    assert_eq!(
        ticket.cell(&mut tx, "check_id").await.unwrap(),
        Cell::Id(next.int().unwrap())
    );
    let view = erp_addon_web::metadata_test_support::test_get_views(
        ticket.env(),
        &mut tx,
        "pos.restaurant.ticket",
        vec![Value::list([Value::Int(ticket_form), Value::str("form")])],
        32 * 1024 * 1024,
    )
    .await
    .unwrap();
    assert!(json!(view.views[0]).to_string().contains("check_id"));

    // A waiter may correct the guest count of an open check, including after a merge.
    let rev = revision(&mut tx, &next).await;
    for guests in [0i64, 1001] {
        let err = next
            .call::<_, i64>(&mut tx, "set_guests_v1", (rev, guests))
            .await
            .unwrap_err();
        assert_eq!(err.kind(), ErrorKind::Validation);
    }
    let updated: i64 = next
        .call(&mut tx, "set_guests_v1", (rev, 5i64))
        .await
        .unwrap();
    assert_eq!(updated, rev + 1);
    let stale = next
        .call::<_, i64>(&mut tx, "set_guests_v1", (rev, 6i64))
        .await
        .unwrap_err();
    assert_eq!(stale.kind(), ErrorKind::Conflict);
    assert_eq!(next.cell(&mut tx, "guests").await.unwrap(), Cell::Int(5));

    // Taking the payment stays with the cashier who counts the drawer.
    let current = revision(&mut tx, &next).await;
    let refused = next
        .call::<_, Value>(
            &mut tx,
            "quote_bills_v1",
            (current, "{}".to_owned(), None::<String>),
        )
        .await
        .unwrap_err();
    assert_eq!(refused.kind(), ErrorKind::Access, "{refused}");
    tx.commit().await.unwrap();
    drop(tx);
    let cash = support::xid(&db, "point_of_sale", "demo_cash").await;
    let mut tx = acting(&app, rina).await;
    let next = record(&tx, company, "pos.restaurant.check", next.int().unwrap());
    assert!(pay(&mut tx, &next, cash).await > Decimal::ZERO);
    let rev = revision(&mut tx, &next).await;
    assert!(
        next.call::<_, i64>(&mut tx, "set_guests_v1", (rev, 1i64))
            .await
            .is_err()
    );
    tx.rollback().await.unwrap();
    drop(tx);

    // A cashier of another company learns nothing, not even whether the shift exists.
    let mut tx = acting(&app, elsewhere).await;
    let mut answers = Vec::new();
    for id in [shift, i64::from(i32::MAX)] {
        let refused = record(&tx, other_company, "pos.session", id)
            .call::<_, Value>(&mut tx, "open_check_v1", (String::new(), 2i64, None::<i64>))
            .await
            .unwrap_err();
        assert_eq!(refused.kind(), ErrorKind::Access, "{refused}");
        answers.push(refused.message().to_owned());
    }
    assert_eq!(answers[0], answers[1]);
    let register = record(&tx, other_company, "pos.config", config);
    let refused = register
        .call::<_, Value>(&mut tx, "dining_shift_v1", (None::<i64>,))
        .await
        .unwrap_err();
    assert_eq!(refused.kind(), ErrorKind::Access, "{refused}");
    tx.rollback().await.unwrap();
}

async fn unsellable_items() {
    let (db, orm) = support::demo().await;
    let config = support::xid(&db, "point_of_sale", "demo_register").await;
    let coffee = support::xid(&db, "point_of_sale", "demo_coffee").await;
    let company = support::xid(&db, "membership", "demo_operator").await;
    let kitchen = support::xid(&db, "pos_restaurant", "demo_station_kitchen").await;
    let mut tx = orm.begin(SUPERUSER_ID).await.unwrap();
    let like = record(&tx, company, "product.product", coffee)
        .related(&mut tx, "product_tmpl_id")
        .await
        .unwrap();
    let mut products = Vec::new();
    for (called, vals) in [
        (
            "Matured cheese",
            RawVals::new().set_cell("tracking", Cell::Str("lot".into())),
        ),
        (
            "Breakfast box",
            RawVals::new()
                .set_cell("is_prepacked_bundle", Cell::Bool(true))
                .set_cell("bundle_returns", Cell::Str("whole".into())),
        ),
    ] {
        let category = like.cell(&mut tx, "categ_id").await.unwrap();
        let unit = like.cell(&mut tx, "uom_id").await.unwrap();
        let template = like
            .env()
            .records("product.template")
            .unwrap()
            .create(
                &mut tx,
                vec![
                    vals.set_cell("name", Cell::Str(called.into()))
                        .set_cell("type", Cell::Str("consu".into()))
                        .set_cell("is_storable", Cell::Bool(true))
                        .set_cell("categ_id", category)
                        .set_cell("uom_id", unit),
                ],
            )
            .await
            .unwrap();
        let variant = template
            .related(&mut tx, "product_variant_ids")
            .await
            .unwrap();
        products.push(variant.int().unwrap());
    }
    record(&tx, company, "pos.config", config)
        .write(
            &mut tx,
            RawVals::new().set_commands(
                "product_ids",
                products
                    .iter()
                    .map(|id| Command::link(RecId::from_real(*id).unwrap())),
            ),
        )
        .await
        .unwrap();
    tx.commit().await.unwrap();
    drop(tx);

    let shift = support::shift(&orm, config).await;
    let mut tx = orm.begin(SUPERUSER_ID).await.unwrap();
    let session = record(&tx, company, "pos.session", shift);
    let check = open(&mut tx, &session, "Guest", None).await;
    for (product, reason) in products.iter().zip(["lot or serial numbers", "bundle"]) {
        let item = json!({"product_id":product,"station_id":kitchen,"course":1,"qty":"1"});
        let refused = check
            .call::<_, Value>(&mut tx, "add_item_v1", (1i64, item.to_string()))
            .await
            .unwrap_err();
        assert_eq!(refused.kind(), ErrorKind::Validation, "{refused}");
        assert!(refused.to_string().contains(reason), "{refused}");
        assert!(refused.to_string().contains("Retail Terminal"), "{refused}");
    }
    // Ordinary stocked goods stay on the menu, and the refusals left the check as it was.
    let _ = order(&mut tx, &check, coffee, kitchen, "1").await;
    let lines = check.related(&mut tx, "line_ids").await.unwrap();
    assert_eq!(
        lines.cell(&mut tx, "product_id").await.unwrap(),
        Cell::Id(coffee)
    );
    tx.rollback().await.unwrap();
}

async fn scheduled(orm: &Orm, company: i64, config: i64, cashier: i64) -> i64 {
    let mut tx = orm.begin(SUPERUSER_ID).await.unwrap();
    let env = tx.env().with_company(company).unwrap();
    let hour = 3_600_000_000;
    let start = DateTime::now().micros() + 8 * hour;
    let shift = env
        .records("pos.session")
        .unwrap()
        .create(
            &mut tx,
            vec![
                RawVals::new()
                    .set_cell("name", Cell::Str("Evening shift".into()))
                    .set_cell("config_id", Cell::Id(config))
                    .set_cell("cashier_id", Cell::Id(cashier))
                    .set_cell("starts_at", Cell::DateTime(DateTime::from_micros(start)))
                    .set_cell(
                        "ends_at",
                        Cell::DateTime(DateTime::from_micros(start + 8 * hour)),
                    ),
            ],
        )
        .await
        .unwrap();
    tx.commit().await.unwrap();
    shift.int().unwrap()
}

async fn handover() {
    let (db, orm) = support::demo().await;
    let config = support::xid(&db, "point_of_sale", "demo_register").await;
    let other_register = support::xid(&db, "point_of_sale", "demo_register_partner").await;
    let product = support::xid(&db, "point_of_sale", "demo_service").await;
    let cash = support::xid(&db, "point_of_sale", "demo_cash").await;
    let rina = support::xid(&db, "point_of_sale", "demo_cashier").await;
    let andi = support::xid(&db, "point_of_sale", "demo_cashier_partner").await;
    let company = support::xid(&db, "membership", "demo_operator").await;
    let other_company = support::xid(&db, "membership", "demo_participant").await;
    let table = support::xid(&db, "pos_restaurant", "demo_table_a").await;
    let kitchen = support::xid(&db, "pos_restaurant", "demo_station_kitchen").await;
    let budi = second_cashier(&db, &orm, company).await;
    let day = support::shift(&orm, config).await;
    let evening = scheduled(&orm, company, config, budi).await;
    let foreign = scheduled(&orm, other_company, other_register, andi).await;
    let app = support::application(&db, &orm).await;

    // One takeaway is paid but not served, one table is still eating.
    let mut tx = acting(&app, rina).await;
    let session = record(&tx, company, "pos.session", day);
    let takeaway = open(&mut tx, &session, "", None).await;
    let waiting = order(&mut tx, &takeaway, product, kitchen, "1").await;
    let paid = pay(&mut tx, &takeaway, cash).await;
    let dinner = open(&mut tx, &session, "Meja 01", Some(table)).await;
    let _ = order(&mut tx, &dinner, product, kitchen, "2").await;
    let before = revision(&mut tx, &dinner).await;
    let refused = session
        .call::<_, ()>(&mut tx, "close_v1", (paid.to_string(), String::new()))
        .await
        .unwrap_err();
    assert!(refused.to_string().contains("hand them over"), "{refused}");
    let choices = returned(
        session
            .call(&mut tx, "handover_shifts_v1", ())
            .await
            .unwrap(),
    );
    let choices = choices.as_array().unwrap();
    let choice = choices.iter().find(|row| row["id"] == evening).unwrap();
    assert_eq!(choice["name"], "Evening shift");
    assert_eq!(choice["cashier"], "Budi Santoso");
    assert!(
        choices
            .iter()
            .all(|row| row["id"] != day && row["id"] != foreign)
    );
    for target in [day, foreign, i64::from(i32::MAX), 0] {
        let refused = session
            .call::<_, i64>(&mut tx, "hand_over_checks_v1", (target,))
            .await
            .unwrap_err();
        assert!(
            refused.to_string().contains("scheduled shift of the same"),
            "{refused}"
        );
    }
    tx.commit().await.unwrap();
    drop(tx);

    // The next cashier cannot take the checks away.
    let mut tx = acting(&app, budi).await;
    let refused = record(&tx, company, "pos.session", day)
        .call::<_, i64>(&mut tx, "hand_over_checks_v1", (evening,))
        .await
        .unwrap_err();
    assert_eq!(refused.kind(), ErrorKind::Access, "{refused}");
    tx.rollback().await.unwrap();
    drop(tx);

    let mut tx = acting(&app, rina).await;
    let session = record(&tx, company, "pos.session", day);
    let moved: i64 = session
        .call(&mut tx, "hand_over_checks_v1", (evening,))
        .await
        .unwrap();
    assert_eq!(moved, 2);
    let again = session
        .call::<_, i64>(&mut tx, "hand_over_checks_v1", (evening,))
        .await
        .unwrap_err();
    assert!(again.to_string().contains("no open restaurant checks"));
    let dinner = record(&tx, company, "pos.restaurant.check", dinner.int().unwrap());
    assert_eq!(revision(&mut tx, &dinner).await, before + 1);
    // The kitchen still shows the moved takeaway, so the next one gets another number.
    let late = open(&mut tx, &session, "", None).await;
    assert_eq!(name(&mut tx, &late).await, "Takeaway #2");
    let _: i64 = late
        .call(&mut tx, "cancel_check_v1", (1i64,))
        .await
        .unwrap();
    let (): () = session
        .call(&mut tx, "close_v1", (paid.to_string(), String::new()))
        .await
        .unwrap();
    tx.commit().await.unwrap();
    drop(tx);

    // The evening cashier serves the takeaway and is paid for the dinner.
    let mut tx = acting(&app, budi).await;
    let session = record(&tx, company, "pos.session", evening);
    let (): () = session
        .call(&mut tx, "open_v1", (paid.to_string(), String::new()))
        .await
        .unwrap();
    let dinner = record(&tx, company, "pos.restaurant.check", dinner.int().unwrap());
    let bill = pay(&mut tx, &dinner, cash).await;
    assert!(bill > paid);
    let waiting = record(
        &tx,
        company,
        "pos.restaurant.ticket",
        waiting.int().unwrap(),
    );
    let (): () = waiting.call(&mut tx, "action_ready", ()).await.unwrap();
    let (): () = waiting.call(&mut tx, "action_serve", ()).await.unwrap();
    tx.commit().await.unwrap();
    drop(tx);

    let mut tx = orm.begin(SUPERUSER_ID).await.unwrap();
    for (shift, state, sales) in [(day, "closed", paid), (evening, "open", bill)] {
        let shift = record(&tx, company, "pos.session", shift);
        assert_eq!(
            shift.cell(&mut tx, "state").await.unwrap(),
            Cell::Str(state.into())
        );
        assert_eq!(
            shift.cell(&mut tx, "sales").await.unwrap(),
            Cell::Decimal(sales)
        );
        assert_eq!(
            shift.cell(&mut tx, "cash_difference").await.unwrap(),
            Cell::Decimal(Decimal::ZERO)
        );
    }
    for (check, shift, state) in [
        (takeaway.int().unwrap(), day, "closed"),
        (dinner.int().unwrap(), evening, "paid"),
    ] {
        let check = record(&tx, company, "pos.restaurant.check", check);
        assert_eq!(
            check.cell(&mut tx, "state").await.unwrap(),
            Cell::Str(state.into())
        );
        let receipt = check.related(&mut tx, "order_id").await.unwrap();
        assert_eq!(
            receipt.cell(&mut tx, "session_id").await.unwrap(),
            Cell::Id(shift)
        );
    }
    tx.rollback().await.unwrap();
}

async fn scenario() {
    let (db, orm) = support::demo().await;
    let config = support::xid(&db, "point_of_sale", "demo_register").await;
    let product = support::xid(&db, "point_of_sale", "demo_service").await;
    let cash = support::xid(&db, "point_of_sale", "demo_cash").await;
    let table_a = support::xid(&db, "pos_restaurant", "demo_table_a").await;
    let table_b = support::xid(&db, "pos_restaurant", "demo_table_b").await;
    let kitchen = support::xid(&db, "pos_restaurant", "demo_station_kitchen").await;
    let bar = support::xid(&db, "pos_restaurant", "demo_station_bar").await;
    let shift = support::shift(&orm, config).await;
    let mut tx = orm.begin(SUPERUSER_ID).await.unwrap();
    let floor_id = support::xid(&db, "pos_restaurant", "demo_floor").await;
    let floor = tx
        .env()
        .records("pos.restaurant.floor")
        .unwrap()
        .browse([floor_id])
        .unwrap();
    let table = tx
        .env()
        .records("pos.restaurant.table")
        .unwrap()
        .browse([table_a])
        .unwrap();
    let layout = format!("[[{table_a},20,80,200,112,0]]");
    floor
        .write(
            &mut tx,
            RawVals::new()
                .set_cell("table_layout", Cell::Str(layout.clone().into()))
                .set_commands(
                    "table_ids",
                    [Command::update(
                        table.rec_ids()[0],
                        RawVals::new().set_cell("seats", Cell::Int(8)),
                    )],
                ),
        )
        .await
        .unwrap();
    assert_eq!(table.cell(&mut tx, "seats").await.unwrap(), Cell::Int(8));
    assert_eq!(
        floor.cell(&mut tx, "table_layout").await.unwrap(),
        Cell::Str(layout.into())
    );
    let session = tx
        .env()
        .records("pos.session")
        .unwrap()
        .browse([shift])
        .unwrap();
    let check_id = returned(
        session
            .call(
                &mut tx,
                "open_check_v1",
                ("Table dinner".to_owned(), 2i64, Some(table_a)),
            )
            .await
            .unwrap(),
    )["check_id"]
        .as_i64()
        .unwrap();
    let unfinished = session
        .call::<_, ()>(&mut tx, "close_v1", ("0".to_owned(), String::new()))
        .await
        .unwrap_err();
    assert!(unfinished.to_string().contains("restaurant checks"));
    let c = tx
        .env()
        .records("pos.restaurant.check")
        .unwrap()
        .browse([check_id])
        .unwrap();

    // A second waiter's cached revision cannot mutate the just-updated order.
    let line = returned(
        c.call(
            &mut tx,
            "add_item_v1",
            (
                1i64,
                json!({"product_id":product,"station_id":kitchen,"course":1,"qty":"3"}).to_string(),
            ),
        )
        .await
        .unwrap(),
    )["line_id"]
        .as_i64()
        .unwrap();
    let stale = c
        .call::<_, i64>(&mut tx, "move_table_v1", (1i64, table_b))
        .await
        .unwrap_err();
    assert_eq!(stale.kind(), erp_fields::ErrorKind::Conflict);
    let second = returned(
        c.call(
            &mut tx,
            "add_item_v1",
            (
                2i64,
                json!({"product_id":product,"station_id":bar,"course":2,"qty":"1"}).to_string(),
            ),
        )
        .await
        .unwrap(),
    )["line_id"]
        .as_i64()
        .unwrap();
    let first_ticket = returned(
        c.call(&mut tx, "send_course_v1", (3i64, 1i64))
            .await
            .unwrap(),
    )["ticket_ids"][0]
        .as_i64()
        .unwrap();
    let second_ticket = returned(
        c.call(&mut tx, "send_course_v1", (4i64, 2i64))
            .await
            .unwrap(),
    )["ticket_ids"][0]
        .as_i64()
        .unwrap();
    let _: i64 = c
        .call(&mut tx, "change_quantity_v1", (5i64, line, "2".to_owned()))
        .await
        .unwrap();
    let _: i64 = c
        .call(&mut tx, "move_table_v1", (6i64, table_b))
        .await
        .unwrap();
    let ticket = tx
        .env()
        .records("pos.restaurant.ticket")
        .unwrap()
        .browse([first_ticket])
        .unwrap();
    assert_eq!(
        ticket.cell(&mut tx, "cancelled_qty").await.unwrap(),
        Cell::Decimal(Decimal::ONE)
    );
    let whole = returned(
        c.call(
            &mut tx,
            "quote_bills_v1",
            (7i64, "{}".to_owned(), None::<String>),
        )
        .await
        .unwrap(),
    );
    let mut first_share = json!({format!("item-{line}"): "1"});
    for item in whole["quote"]["lines"].as_array().unwrap() {
        if item["is_gift"] == true {
            first_share[item["key"].as_str().unwrap()] = item["qty"].clone();
        }
    }
    let second_share = json!({format!("item-{line}"): "1", format!("item-{second}"): "1"});
    let shares = json!({"items": [first_share, second_share]}).to_string();
    let preview = returned(
        c.call(
            &mut tx,
            "quote_bills_v1",
            (7i64, "{}".to_owned(), Some(shares.clone())),
        )
        .await
        .unwrap(),
    );
    let total = preview["quote"]["total"]
        .as_str()
        .unwrap()
        .parse::<Decimal>()
        .unwrap();
    assert!(total > Decimal::ZERO);
    // A guest's printed bill lists parts that add up to what the guest pays.
    for bill in preview["bills"].as_array().unwrap() {
        let amount = |value: &Json| value.as_str().unwrap().parse::<Decimal>().unwrap();
        let lines = bill["lines"].as_object().unwrap();
        assert_eq!(lines.len(), bill["items"].as_object().unwrap().len());
        assert_eq!(
            lines
                .values()
                .map(|part| amount(&part["total"]))
                .sum::<Decimal>(),
            amount(&bill["total"])
        );
    }
    let options = json!({
        "payments": [{"method_id": cash, "amount": total.to_string()}],
        "expected_total": total.to_string()
    })
    .to_string();
    let result = returned(
        c.call(
            &mut tx,
            "checkout_v1",
            (7i64, options.clone(), Some(shares.clone())),
        )
        .await
        .unwrap(),
    );
    let ids = result["bill_ids"].as_array().unwrap();
    assert_eq!(ids.len(), 2);
    let reread = returned(
        c.call(&mut tx, "checkout_v1", (7i64, options, Some(shares)))
            .await
            .unwrap(),
    );
    assert_eq!(reread, result);
    let mut split_total = Decimal::ZERO;
    for id in ids {
        let bill = tx
            .env()
            .records("pos.restaurant.bill")
            .unwrap()
            .browse([id.as_i64().unwrap()])
            .unwrap();
        let Cell::Decimal(amount) = bill.cell(&mut tx, "total").await.unwrap() else {
            panic!("missing allocated amount")
        };
        split_total += amount;
    }
    assert_eq!(split_total, total);
    assert_eq!(
        c.cell(&mut tx, "order_id").await.unwrap(),
        Cell::Id(result["order_id"].as_i64().unwrap())
    );
    assert_eq!(
        c.cell(&mut tx, "state").await.unwrap(),
        Cell::Str("paid".into())
    );
    for id in [first_ticket, second_ticket] {
        let ticket: Records = tx
            .env()
            .records("pos.restaurant.ticket")
            .unwrap()
            .browse([id])
            .unwrap();
        let _: () = ticket.call(&mut tx, "action_ready", ()).await.unwrap();
        let _: () = ticket.call(&mut tx, "action_serve", ()).await.unwrap();
    }
    assert_eq!(
        c.cell(&mut tx, "state").await.unwrap(),
        Cell::Str("closed".into())
    );
    tx.commit().await.unwrap();
}
