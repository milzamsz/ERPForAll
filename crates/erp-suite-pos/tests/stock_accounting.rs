// SPDX-License-Identifier: MIT OR Apache-2.0
//! Deferred end-to-end verification of stocked, invoiced POS sales and partial returns.
#![allow(clippy::unwrap_used, clippy::panic, reason = "integration assertions")]
mod support;

use erp_fields::{Cell, Decimal, Value};
use erp_orm::{Records, SUPERUSER_ID, Transaction};
use serde_json::{Value as Json, json};

async fn call(rec: &Records, tx: &mut Transaction, method: &'static str, args: &Json) -> Json {
    let Value::Json(value) = rec
        .call::<_, Value>(tx, method, (args.to_string(),))
        .await
        .unwrap()
    else {
        panic!("Expected JSON result")
    };
    (*value).clone()
}

#[test]
fn stocked_invoice_and_partial_credit_follow_original_move_and_settle_once() {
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
    let store = support::xid(&db, "point_of_sale", "demo_register").await;
    let coffee = support::xid(&db, "point_of_sale", "demo_coffee").await;
    let party = support::xid(&db, "membership", "demo_customer").await;
    let cash = support::xid(&db, "point_of_sale", "demo_cash").await;
    let shift_id = support::shift(&orm, store).await;
    let mut tx = orm.begin(SUPERUSER_ID).await.unwrap();
    let shift = tx
        .env()
        .records("pos.session")
        .unwrap()
        .browse([shift_id])
        .unwrap();
    let mut payload = json!({
        "key":"shop-physical","invoice":true,"partner_id":party,
        "lines":[{"key":"drink","product_id":coffee,"qty":"2"}],"payments":[]
    });
    let quoted = call(&shift, &mut tx, "quote_v1", &payload).await;
    let total = quoted["total"]
        .as_str()
        .unwrap()
        .parse::<Decimal>()
        .unwrap();
    payload["payments"] = json!([{"method_id":cash,"amount":total.to_string()}]);
    let result = call(&shift, &mut tx, "submit_v1", &payload).await;
    let receipts = tx.env().records("pos.order").unwrap();
    let sale = receipts
        .browse([result["order_id"].as_i64().unwrap()])
        .unwrap();
    let sale_line = sale.related(&mut tx, "line_ids").await.unwrap();
    let original_move = sale_line.related(&mut tx, "stock_move_id").await.unwrap();
    let original_pick = sale.related(&mut tx, "picking_id").await.unwrap();
    assert_eq!(
        original_move.cell(&mut tx, "picking_id").await.unwrap(),
        Cell::Id(original_pick.int().unwrap())
    );
    assert_eq!(
        original_move.cell(&mut tx, "quantity").await.unwrap(),
        Cell::Decimal(Decimal::TWO)
    );

    let partial = json!({"key":"return-coffee", "session_id":shift_id, "reason":"One damaged package",
        "lines":[{"line_id":sale_line.int().unwrap(),"qty":"1"}],"refund_method_id":cash,"payments":[]});
    let refunded = call(&sale, &mut tx, "refund_v1", &partial).await;
    let reversal = receipts
        .browse([refunded["order_id"].as_i64().unwrap()])
        .unwrap();
    let returned_pick = reversal.related(&mut tx, "picking_id").await.unwrap();
    assert_eq!(
        returned_pick.cell(&mut tx, "return_id").await.unwrap(),
        Cell::Id(original_pick.int().unwrap())
    );
    let returned_move = reversal
        .related(&mut tx, "line_ids")
        .await
        .unwrap()
        .related(&mut tx, "stock_move_id")
        .await
        .unwrap();
    assert_eq!(
        returned_move
            .cell(&mut tx, "origin_returned_move_id")
            .await
            .unwrap(),
        Cell::Id(original_move.int().unwrap())
    );
    assert_eq!(
        returned_move.cell(&mut tx, "quantity").await.unwrap(),
        Cell::Decimal(Decimal::ONE)
    );
    assert_eq!(
        returned_move.cell(&mut tx, "state").await.unwrap(),
        Cell::Str("done".into())
    );

    let net = total
        + refunded["total"]
            .as_str()
            .unwrap()
            .parse::<Decimal>()
            .unwrap();
    // A sale and the closing of its shift carry the business day. A hard lock on that day moves
    // their entries past it.
    let undone = tx
        .savepoint(async |tx| {
            let day = sale.cell(tx, "business_date").await?;
            let Cell::Date(day) = day else {
                panic!("Missing business date")
            };
            let company = shift.related(tx, "company_id").await?.int()?;
            tx.execute(
                "UPDATE res_company SET hard_lock_date=$2 WHERE id=$1",
                &[&company, &day],
            )
            .await?;
            tx.invalidate_all().await?;
            let mut late = payload.clone();
            late["key"] = json!("shop-locked");
            let late = call(&shift, tx, "submit_v1", &late).await;
            let late = receipts.browse([late["order_id"].as_i64().unwrap()])?;
            shift
                .call::<_, ()>(tx, "close_v1", ((net + total).to_string(), String::new()))
                .await?;
            for entry in [
                shift.related(tx, "move_id").await?,
                late.related(tx, "invoice_id").await?,
            ] {
                assert_eq!(entry.cell(tx, "state").await?, Cell::Str("posted".into()));
                assert!(matches!(entry.cell(tx, "date").await?, Cell::Date(date) if date > day));
            }
            Err::<(), _>(erp_fields::Error::user("undo the locked closing"))
        })
        .await
        .unwrap_err();
    assert!(
        undone.to_string().contains("undo the locked closing"),
        "{undone}"
    );
    shift
        .call::<_, ()>(&mut tx, "close_v1", (net.to_string(), String::new()))
        .await
        .unwrap();
    for receipt in [sale, reversal] {
        let invoice = receipt.related(&mut tx, "invoice_id").await.unwrap();
        assert_eq!(
            invoice.cell(&mut tx, "state").await.unwrap(),
            Cell::Str("posted".into())
        );
        assert_eq!(
            invoice.cell(&mut tx, "invoice_origin").await.unwrap(),
            receipt.cell(&mut tx, "name").await.unwrap()
        );
        assert_eq!(
            invoice.cell(&mut tx, "amount_residual").await.unwrap(),
            Cell::Decimal(Decimal::ZERO)
        );
    }
    let closing = shift.related(&mut tx, "move_id").await.unwrap();
    assert_eq!(
        closing.cell(&mut tx, "state").await.unwrap(),
        Cell::Str("posted".into())
    );
    let mut balance = Decimal::ZERO;
    for line in closing.related(&mut tx, "line_ids").await.unwrap().iter() {
        let Cell::Decimal(value) = line.cell(&mut tx, "balance").await.unwrap() else {
            panic!("Missing balance")
        };
        balance += value;
    }
    assert!(balance.is_zero());
    tx.commit().await.unwrap();
}
