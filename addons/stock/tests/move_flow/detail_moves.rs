// SPDX-License-Identifier: MIT OR Apache-2.0
use super::*;

fn detail(product: i64, qty: &str) -> RawVals {
    RawVals::new()
        .set_cell("product_id", Cell::Id(product))
        .set_cell("quantity", Cell::Decimal(dec(qty)))
}

#[tokio::test]
async fn a_manual_delivery_accepts_two_lots_without_checking_availability_first() {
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
    let mut changes = Vec::new();
    let mut commands = Vec::new();
    for (name, qty) in [("LOT-A", "4"), ("LOT-B", "6")] {
        let lot = create(
            &mut tx,
            "stock.lot",
            RawVals::new()
                .set_cell("name", text(name))
                .set_cell("product_id", Cell::Id(f.p))
                .set_cell("company_id", Cell::Id(f.company)),
        )
        .await;
        changes.push(QuantChange::new(
            QuantKey::new(f.company, f.p, f.l).lot_id(Some(lot)),
            dec(qty),
            Decimal::ZERO,
        ));
        let mut vals = detail(f.p, qty).set_cell("lot_id", Cell::Id(lot));
        // The optional selector can be omitted or cleared in the editor.
        if !commands.is_empty() {
            vals.insert("move_id".into(), Cell::Null);
        }
        commands.push(Command::Create(vals));
    }
    apply_quant_changes(&mut tx, &changes).await.unwrap();
    tx.commit().await.unwrap();
    let (picking, mv) = f.delivery(&mut tx, f.p, "10").await;
    assert!(detailed_operations(&f, &mut tx, picking).await.is_empty());
    f.write_as(
        &mut tx,
        "stock.picking",
        &[picking],
        RawVals::new().set_commands("move_line_ids", commands),
        false,
    )
    .await
    .unwrap();
    assert_eq!(move_row(&mut tx, mv).await.2, "assigned");
    let rows = tx
        .query(
            "SELECT l.quantity, q.reserved_quantity FROM stock_move_line l
             JOIN stock_quant q ON q.lot_id = l.lot_id AND q.location_id = l.location_id
             WHERE l.picking_id = $1 AND l.move_id = $2 ORDER BY l.quantity",
            &[&picking, &mv],
        )
        .await
        .unwrap();
    assert_eq!(rows.len(), 2);
    for (row, qty) in rows.iter().zip([dec("4"), dec("6")]) {
        assert_eq!(row.get::<_, Decimal>(0), qty);
        assert_eq!(row.get::<_, Decimal>(1), qty);
    }
}

#[tokio::test]
async fn repeated_product_needs_a_choice_and_retry_uses_only_the_chosen_move() {
    let f = fixture().await;
    let mut tx = f.h.begin().await.unwrap();
    f.stock(&mut tx, f.p, "5").await;
    tx.commit().await.unwrap();
    let picking = f.picking(&mut tx, f.manual_type, f.l, f.customer).await;
    let first = f
        .move_in(&mut tx, Some(picking), f.p, f.l, f.customer, "2")
        .await;
    let second = f
        .move_in(&mut tx, Some(picking), f.p, f.l, f.customer, "3")
        .await;
    f.confirm(&mut tx, picking).await;
    let add = |vals| RawVals::new().set_commands("move_line_ids", vec![Command::Create(vals)]);
    let error = f
        .write_as(
            &mut tx,
            "stock.picking",
            &[picking],
            add(detail(f.p, "3")),
            false,
        )
        .await
        .unwrap_err();
    user_error(&error, "Choose the Stock Operation");
    assert!(detailed_operations(&f, &mut tx, picking).await.is_empty());
    f.write_as(
        &mut tx,
        "stock.picking",
        &[picking],
        add(detail(f.p, "3").set_cell("move_id", Cell::Id(second))),
        false,
    )
    .await
    .unwrap();
    assert!(lines_of(&mut tx, first).await.is_empty());
    assert_eq!(lines_of(&mut tx, second).await, vec![(dec("3"), f.l)]);
    assert_eq!(f.quant(&mut tx, f.p).await, Some((dec("5"), dec("3"))));
}

#[tokio::test]
async fn a_line_needs_an_open_operation_of_its_own_transfer_and_product() {
    let f = fixture().await;
    let mut tx = f.h.begin().await.unwrap();
    let (picking, mv) = f.delivery(&mut tx, f.p, "1").await;
    let absent = product(&mut tx, f.company, "Other", true).await;
    let (_, other) = f.delivery(&mut tx, absent, "1").await;
    let vals = detail(absent, "1").set_cell("picking_id", Cell::Id(picking));
    for (input, needle) in [
        (vals.clone(), "no open operation"),
        (vals.clone().set_cell("move_id", Cell::Id(mv)), "Product"),
        (vals.set_cell("move_id", Cell::Id(other)), "Transfer"),
    ] {
        let error = f.add_lines(&mut tx, vec![input]).await.unwrap_err();
        user_error(&error, needle);
    }
    assert!(lines_of(&mut tx, other).await.is_empty());
    f.call(&mut tx, picking, "action_cancel").await.unwrap();
    let cancelled = detail(f.p, "1").set_cell("picking_id", Cell::Id(picking));
    let error = f.add_lines(&mut tx, vec![cancelled]).await.unwrap_err();
    user_error(&error, "no open operation");
    assert!(lines_of(&mut tx, mv).await.is_empty());
}
