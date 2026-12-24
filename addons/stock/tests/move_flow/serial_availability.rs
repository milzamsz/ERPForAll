// SPDX-License-Identifier: MIT OR Apache-2.0
//! A tracked unit must still be present at its exact source when it leaves stock.
use super::*;

/// Receive one unit per serial through a real supplier receipt. Return the lots in line order.
pub(super) async fn receive_serials(f: &Fixture, names: &[&str]) -> Vec<i64> {
    let mut tx = f.h.begin().await.unwrap();
    f.env(&tx)
        .records("product.product")
        .unwrap()
        .browse([f.p])
        .unwrap()
        .related(&mut tx, "product_tmpl_id")
        .await
        .unwrap()
        .write(&mut tx, RawVals::new().set_cell("tracking", text("serial")))
        .await
        .unwrap();
    let receipt = f.picking(&mut tx, f.receipt_type, f.vendor, f.l).await;
    let mv = f
        .move_in(
            &mut tx,
            Some(receipt),
            f.p,
            f.vendor,
            f.l,
            &names.len().to_string(),
        )
        .await;
    f.add_lines(
        &mut tx,
        names
            .iter()
            .map(|sn| line(mv, "1").set_cell("lot_name", text(sn)))
            .collect(),
    )
    .await
    .unwrap();
    f.validate(&mut tx, receipt).await.unwrap();
    let lots: Vec<i64> = tx
        .query(
            "SELECT lot_id FROM stock_move_line WHERE move_id=$1 AND membership='done' ORDER BY id",
            &[&mv],
        )
        .await
        .unwrap()
        .iter()
        .map(|row| row.get(0))
        .collect();
    assert_eq!(lots.len(), names.len());
    tx.commit().await.unwrap();
    lots
}

async fn balance(tx: &mut Transaction, serial: i64, location: i64) -> (Decimal, Decimal) {
    let row = tx
        .query(
            "SELECT COALESCE(sum(quantity),0), COALESCE(sum(reserved_quantity),0)
               FROM stock_quant WHERE lot_id=$1 AND location_id=$2",
            &[&serial, &location],
        )
        .await
        .unwrap()
        .remove(0);
    (row.get(0), row.get(1))
}

/// A typed number resolves only during validation, so the validation guard must stand on its own.
async fn typed_delivery(f: &Fixture, tx: &mut Transaction) -> i64 {
    let (picking, mv) = f.delivery(tx, f.p, "1").await;
    f.add_lines(tx, vec![line(mv, "1").set_cell("lot_name", text("SN-1"))])
        .await
        .unwrap();
    picking
}

#[tokio::test]
async fn a_delivered_serial_can_leave_again_only_after_a_customer_return() {
    let f = fixture().await;
    let serials = receive_serials(&f, &["SN-1", "SN-2"]).await;
    let mut tx = f.h.begin().await.unwrap();
    let (first, original) = f.delivery(&mut tx, f.p, "1").await;
    f.add_lines(
        &mut tx,
        vec![line(original, "1").set_cell("lot_id", Cell::Id(serials[0]))],
    )
    .await
    .unwrap();
    f.validate(&mut tx, first).await.unwrap();
    tx.commit().await.unwrap();

    let mut tx = f.h.begin().await.unwrap();
    let second = typed_delivery(&f, &mut tx).await;
    let error = f.validate(&mut tx, second).await.unwrap_err();
    user_error(&error, "SN-1");
    user_error(&error, "product 'P'");
    user_error(&error, "not in stock");
    assert_ne!(picking_state(&mut tx, second).await, "done");
    assert_eq!(
        balance(&mut tx, serials[0], f.l).await,
        (dec("0"), dec("0"))
    );
    assert_eq!(
        balance(&mut tx, serials[1], f.l).await,
        (dec("1"), dec("0"))
    );
    tx.commit().await.unwrap();

    let mut tx = f.h.begin().await.unwrap();
    let returned = f.picking(&mut tx, f.receipt_type, f.customer, f.l).await;
    f.write_as(
        &mut tx,
        "stock.picking",
        &[returned],
        RawVals::new().set_cell("return_id", Cell::Id(first)),
        false,
    )
    .await
    .unwrap();
    let mv = f
        .move_in(&mut tx, Some(returned), f.p, f.customer, f.l, "1")
        .await;
    f.write_as(
        &mut tx,
        "stock.move",
        &[mv],
        RawVals::new().set_cell("origin_returned_move_id", Cell::Id(original)),
        false,
    )
    .await
    .unwrap();
    f.add_lines(
        &mut tx,
        vec![line(mv, "1").set_cell("lot_id", Cell::Id(serials[0]))],
    )
    .await
    .unwrap();
    f.validate(&mut tx, returned).await.unwrap();
    assert_eq!(
        balance(&mut tx, serials[0], f.l).await,
        (dec("1"), dec("0"))
    );
    tx.commit().await.unwrap();

    let mut tx = f.h.begin().await.unwrap();
    f.validate(&mut tx, second).await.unwrap();
    assert_eq!(
        balance(&mut tx, serials[0], f.l).await,
        (dec("0"), dec("0"))
    );
    assert_eq!(picking_state(&mut tx, second).await, "done");
}

#[tokio::test]
async fn another_transfers_reservation_is_named_at_save_and_validation() {
    let f = fixture().await;
    let serial = receive_serials(&f, &["SN-1"]).await[0];
    let mut tx = f.h.begin().await.unwrap();
    let (first, _) = f.ready_delivery(&mut tx, f.p, "1").await;
    let name: String = tx
        .query("SELECT name FROM stock_picking WHERE id=$1", &[&first])
        .await
        .unwrap()[0]
        .get(0);
    tx.commit().await.unwrap();

    let mut tx = f.h.begin().await.unwrap();
    let (_, mv) = f.delivery(&mut tx, f.p, "1").await;
    let save = f
        .add_lines(
            &mut tx,
            vec![line(mv, "1").set_cell("lot_id", Cell::Id(serial))],
        )
        .await
        .unwrap_err();
    let second = typed_delivery(&f, &mut tx).await;
    let validate = f.validate(&mut tx, second).await.unwrap_err();
    for error in [save, validate] {
        user_error(&error, "SN-1");
        user_error(&error, "already reserved");
        user_error(&error, &name);
    }
    assert!(lines_of(&mut tx, mv).await.is_empty());
    assert_eq!(balance(&mut tx, serial, f.l).await, (dec("1"), dec("1")));
    tx.commit().await.unwrap();
    let mut tx = f.h.begin().await.unwrap();
    f.validate(&mut tx, first).await.unwrap();
    assert_eq!(balance(&mut tx, serial, f.l).await, (dec("0"), dec("0")));
}

#[tokio::test]
async fn an_internal_transfer_requires_the_serial_in_its_source_bin() {
    let f = fixture().await;
    let serial = receive_serials(&f, &["SN-1"]).await[0];
    let mut tx = f.h.begin().await.unwrap();
    let bin = location(&mut tx, "Shelf", "internal").await;
    let kind = create(
        &mut tx,
        "stock.picking.type",
        RawVals::new()
            .set_cell("name", text("Internal"))
            .set_cell("code", text("internal"))
            .set_cell("company_id", Cell::Id(f.company))
            .set_cell("default_location_src_id", Cell::Id(f.l))
            .set_cell("default_location_dest_id", Cell::Id(bin)),
    )
    .await;
    let transfer = f.picking(&mut tx, kind, f.l, bin).await;
    let mv = f.move_in(&mut tx, Some(transfer), f.p, f.l, bin, "1").await;
    f.add_lines(
        &mut tx,
        vec![line(mv, "1").set_cell("lot_id", Cell::Id(serial))],
    )
    .await
    .unwrap();
    f.validate(&mut tx, transfer).await.unwrap();
    tx.commit().await.unwrap();

    let mut tx = f.h.begin().await.unwrap();
    let stale = f.picking(&mut tx, kind, f.l, bin).await;
    let mv = f.move_in(&mut tx, Some(stale), f.p, f.l, bin, "1").await;
    f.add_lines(
        &mut tx,
        vec![line(mv, "1").set_cell("lot_name", text("SN-1"))],
    )
    .await
    .unwrap();
    user_error(
        &f.validate(&mut tx, stale).await.unwrap_err(),
        "not in stock",
    );
    assert_eq!(balance(&mut tx, serial, f.l).await, (dec("0"), dec("0")));
    assert_eq!(balance(&mut tx, serial, bin).await, (dec("1"), dec("0")));
}

#[tokio::test]
async fn concurrent_deliveries_of_one_serial_can_complete_only_once() {
    let f = fixture().await;
    let serial = receive_serials(&f, &["SN-1"]).await[0];
    let mut setup = f.h.begin().await.unwrap();
    let first = typed_delivery(&f, &mut setup).await;
    let second = typed_delivery(&f, &mut setup).await;
    setup.commit().await.unwrap();
    drop(setup);

    let (mut one, mut two) = f.h.begin_pair().await.unwrap();
    let pid = erp_testkit::backend_pid(&mut two).await.unwrap();
    f.validate(&mut one, first).await.unwrap();
    let (result, ()) = tokio::join!(f.validate(&mut two, second), async {
        erp_testkit::wait_until_blocked(&f.h, pid, std::time::Duration::from_secs(30))
            .await
            .unwrap();
        one.commit().await.unwrap();
    });
    assert_eq!(result.unwrap_err().kind(), ErrorKind::Concurrency);
    two.rollback().await.unwrap();
    let mut retry = f.h.begin().await.unwrap();
    user_error(&f.validate(&mut retry, second).await.unwrap_err(), "SN-1");
    assert_ne!(picking_state(&mut retry, second).await, "done");
    assert_eq!(balance(&mut retry, serial, f.l).await, (dec("0"), dec("0")));
    // Customer locations have no quant. Count the completed deliveries in the ledger.
    let deliveries: i64 = retry
        .query(
            "SELECT count(*) FROM stock_move_line
             WHERE lot_id=$1 AND location_dest_id=$2 AND membership='done'",
            &[&serial, &f.customer],
        )
        .await
        .unwrap()[0]
        .get(0);
    assert_eq!(deliveries, 1);
}
