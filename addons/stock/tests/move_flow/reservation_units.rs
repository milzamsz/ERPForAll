// SPDX-License-Identifier: MIT OR Apache-2.0
//! A demand in dozens or boxes reserves whole pieces, however the stock is spread.
use super::*;

/// A delivery of the manual type from L with one draft move of `qty` of `unit`.
async fn demand(f: &Fixture, tx: &mut Transaction, unit: i64, qty: &str) -> (i64, i64) {
    let picking = f.picking(tx, f.manual_type, f.l, f.customer).await;
    let mv = f
        .env(tx)
        .records("stock.move")
        .unwrap()
        .create(
            tx,
            vec![
                RawVals::new()
                    .set_cell("picking_id", Cell::Id(picking))
                    .set_cell("product_id", Cell::Id(f.p))
                    .set_cell("uom_id", Cell::Id(unit))
                    .set_cell("product_uom_qty", Cell::Decimal(dec(qty))),
            ],
        )
        .await
        .unwrap()
        .ids()[0];
    (picking, mv)
}

async fn shelf(tx: &mut Transaction, parent: i64, name: &str) -> i64 {
    create(
        tx,
        "stock.location",
        RawVals::new()
            .set_cell("name", text(name))
            .set_cell("usage", text("internal"))
            .set_cell("location_id", Cell::Id(parent)),
    )
    .await
}

async fn put(f: &Fixture, tx: &mut Transaction, stock: &[(i64, &str)]) {
    let changes: Vec<_> = stock
        .iter()
        .map(|(location, qty)| {
            QuantChange::new(
                QuantKey::new(f.company, f.p, *location),
                dec(qty),
                Decimal::ZERO,
            )
        })
        .collect();
    apply_quant_changes(tx, &changes).await.unwrap();
}

/// `(on hand, reserved)` of P over all internal locations.
async fn held(f: &Fixture, tx: &mut Transaction) -> (Decimal, Decimal) {
    let row = tx
        .query(
            "SELECT COALESCE(sum(quantity), 0), COALESCE(sum(reserved_quantity), 0) \
             FROM stock_quant q JOIN stock_location l ON l.id = q.location_id \
             WHERE q.product_id = $1 AND l.usage = 'internal'",
            &[&f.p],
        )
        .await
        .unwrap()
        .remove(0);
    (row.get(0), row.get(1))
}

/// `(quantity, unit)` of each line of a move, by quantity.
async fn counted(tx: &mut Transaction, mv: i64) -> Vec<(Decimal, i64)> {
    tx.query(
        "SELECT quantity, uom_id FROM stock_move_line WHERE move_id = $1 ORDER BY quantity, id",
        &[&mv],
    )
    .await
    .unwrap()
    .iter()
    .map(|row| (row.get(0), row.get(1)))
    .collect()
}

#[tokio::test]
async fn a_dozen_spread_over_shelves_is_reserved_and_shipped_whole() {
    let f = fixture().await;
    let mut tx = f.h.begin().await.unwrap();
    let a = shelf(&mut tx, f.l, "Shelf A").await;
    let b = shelf(&mut tx, f.l, "Shelf B").await;
    let boxed = create(
        &mut tx,
        "uom.uom",
        RawVals::new()
            .set_cell("name", text("Box of 1000"))
            .set_cell("relative_factor", Cell::Decimal(dec("1000")))
            .set_cell("relative_uom_id", Cell::Id(f.unit)),
    )
    .await;
    put(&f, &mut tx, &[(a, "5"), (b, "7")]).await;
    tx.commit().await.unwrap();
    drop(tx);

    let mut tx = f.h.begin().await.unwrap();
    let (picking, mv) = demand(&f, &mut tx, f.dozen, "1").await;
    f.call(&mut tx, picking, "action_assign").await.unwrap();
    assert_eq!(
        counted(&mut tx, mv).await,
        vec![(dec("5"), f.unit), (dec("7"), f.unit)],
        "a share that is no round part of a dozen is counted in pieces"
    );
    assert_eq!(held(&f, &mut tx).await, (dec("12"), dec("12")));
    let (quantity, pieces, state, _) = move_row(&mut tx, mv).await;
    assert_eq!(
        (quantity, pieces, state.as_str()),
        (dec("1"), dec("12"), "assigned")
    );
    f.validate(&mut tx, picking).await.unwrap();
    assert_eq!(held(&f, &mut tx).await, (Decimal::ZERO, Decimal::ZERO));
    assert_eq!(picking_state(&mut tx, picking).await, "done");
    tx.commit().await.unwrap();
    drop(tx);

    // half a piece short: nothing pretends to be complete, and the rest completes it exactly
    let mut tx = f.h.begin().await.unwrap();
    put(&f, &mut tx, &[(a, "11.5")]).await;
    tx.commit().await.unwrap();
    drop(tx);
    let mut tx = f.h.begin().await.unwrap();
    let (picking, mv) = demand(&f, &mut tx, f.dozen, "1").await;
    f.call(&mut tx, picking, "action_assign").await.unwrap();
    let (quantity, pieces, state, _) = move_row(&mut tx, mv).await;
    assert_eq!(state, "partially_available");
    assert!(quantity < Decimal::ONE, "{quantity}");
    assert_eq!(held(&f, &mut tx).await.1, pieces);
    assert!(pieces <= dec("11.5"), "{pieces}");
    tx.commit().await.unwrap();
    drop(tx);
    let mut tx = f.h.begin().await.unwrap();
    put(&f, &mut tx, &[(b, "0.5")]).await;
    tx.commit().await.unwrap();
    drop(tx);
    let mut tx = f.h.begin().await.unwrap();
    f.call(&mut tx, picking, "action_assign").await.unwrap();
    assert_eq!(held(&f, &mut tx).await, (dec("12"), dec("12")));
    assert_eq!(move_row(&mut tx, mv).await.2, "assigned");
    tx.commit().await.unwrap();
    drop(tx);
    let mut tx = f.h.begin().await.unwrap();
    f.validate(&mut tx, picking).await.unwrap();
    assert_eq!(held(&f, &mut tx).await, (Decimal::ZERO, Decimal::ZERO));
    tx.commit().await.unwrap();
    drop(tx);

    // 996 pieces round to one box of 1000: the move still says it is short
    let mut tx = f.h.begin().await.unwrap();
    put(&f, &mut tx, &[(a, "500"), (b, "496")]).await;
    tx.commit().await.unwrap();
    drop(tx);
    let mut tx = f.h.begin().await.unwrap();
    let (picking, mv) = demand(&f, &mut tx, boxed, "1").await;
    f.call(&mut tx, picking, "action_assign").await.unwrap();
    let (quantity, pieces, state, _) = move_row(&mut tx, mv).await;
    assert_eq!(state, "partially_available");
    assert_eq!(quantity, dec("0.99"));
    assert_eq!(held(&f, &mut tx).await.1, pieces);
}

#[tokio::test]
async fn a_dozen_spread_over_two_lots_ships_both_lots_empty() {
    let f = fixture().await;
    let mut tx = f.h.begin().await.unwrap();
    f.env(&tx)
        .records("product.product")
        .unwrap()
        .browse([f.p])
        .unwrap()
        .related(&mut tx, "product_tmpl_id")
        .await
        .unwrap()
        .write(&mut tx, RawVals::new().set_cell("tracking", text("lot")))
        .await
        .unwrap();
    let receipt = f.picking(&mut tx, f.receipt_type, f.vendor, f.l).await;
    let inbound = f
        .move_in(&mut tx, Some(receipt), f.p, f.vendor, f.l, "12")
        .await;
    f.add_lines(
        &mut tx,
        vec![
            line(inbound, "5").set_cell("lot_name", text("LOT-A")),
            line(inbound, "7").set_cell("lot_name", text("LOT-B")),
        ],
    )
    .await
    .unwrap();
    f.validate(&mut tx, receipt).await.unwrap();
    tx.commit().await.unwrap();
    drop(tx);
    let mut tx = f.h.begin().await.unwrap();
    let (picking, mv) = demand(&f, &mut tx, f.dozen, "1").await;
    f.call(&mut tx, picking, "action_assign").await.unwrap();
    assert_eq!(
        counted(&mut tx, mv).await,
        vec![(dec("5"), f.unit), (dec("7"), f.unit)]
    );
    assert_eq!(held(&f, &mut tx).await, (dec("12"), dec("12")));
    f.validate(&mut tx, picking).await.unwrap();
    assert_eq!(held(&f, &mut tx).await, (Decimal::ZERO, Decimal::ZERO));
}

#[tokio::test]
async fn a_dozen_of_serials_takes_twelve_single_pieces() {
    let f = fixture().await;
    let names: Vec<String> = (1..=12).map(|n| format!("SN-{n:02}")).collect();
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    serial_availability::receive_serials(&f, &names[..11]).await;
    let mut tx = f.h.begin().await.unwrap();
    let (picking, mv) = demand(&f, &mut tx, f.dozen, "1").await;
    f.call(&mut tx, picking, "action_assign").await.unwrap();
    assert_eq!(counted(&mut tx, mv).await, vec![(Decimal::ONE, f.unit); 11]);
    assert_eq!(move_row(&mut tx, mv).await.2, "partially_available");
    tx.commit().await.unwrap();
    drop(tx);

    serial_availability::receive_serials(&f, &names[11..]).await;
    let mut tx = f.h.begin().await.unwrap();
    f.call(&mut tx, picking, "action_assign").await.unwrap();
    assert_eq!(counted(&mut tx, mv).await, vec![(Decimal::ONE, f.unit); 12]);
    let (quantity, pieces, state, _) = move_row(&mut tx, mv).await;
    assert_eq!(
        (quantity, pieces, state.as_str()),
        (dec("1"), dec("12"), "assigned")
    );
    tx.commit().await.unwrap();
    drop(tx);
    let mut tx = f.h.begin().await.unwrap();
    f.validate(&mut tx, picking).await.unwrap();
    assert_eq!(held(&f, &mut tx).await, (Decimal::ZERO, Decimal::ZERO));
}

#[tokio::test]
async fn a_box_of_serials_with_one_missing_is_not_complete() {
    let f = fixture().await;
    let names: Vec<String> = (1..=199).map(|n| format!("SN-{n:03}")).collect();
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    serial_availability::receive_serials(&f, &names).await;
    let mut tx = f.h.begin().await.unwrap();
    let boxed = create(
        &mut tx,
        "uom.uom",
        RawVals::new()
            .set_cell("name", text("Box of 200"))
            .set_cell("relative_factor", Cell::Decimal(dec("200")))
            .set_cell("relative_uom_id", Cell::Id(f.unit)),
    )
    .await;
    let (picking, mv) = demand(&f, &mut tx, boxed, "1").await;
    f.call(&mut tx, picking, "action_assign").await.unwrap();
    // 199 of 200 is 0.995 and would round to a full box
    assert_eq!(counted(&mut tx, mv).await.len(), 198);
    let (quantity, _, state, _) = move_row(&mut tx, mv).await;
    assert_eq!(
        (quantity, state.as_str()),
        (dec("0.99"), "partially_available")
    );
}
