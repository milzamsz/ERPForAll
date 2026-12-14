// SPDX-License-Identifier: MIT OR Apache-2.0
//! Deferred PostgreSQL coverage of the native dining-room to retail receipt contract.
#![allow(clippy::unwrap_used, clippy::panic, reason = "integration assertions")]
mod support;

use erp_fields::{Cell, Decimal, Value};
use erp_orm::{Command, RawVals, Records, SUPERUSER_ID};
use serde_json::{Value as Json, json};

fn returned(value: Value) -> Json {
    match value {
        Value::Json(v) => (*v).clone(),
        _ => panic!("expected a JSON POS response"),
    }
}

#[test]
fn one_table_two_courses_move_cancel_and_split_one_paid_receipt() {
    std::thread::Builder::new()
        .stack_size(16 * 1024 * 1024)
        .spawn(|| {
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
