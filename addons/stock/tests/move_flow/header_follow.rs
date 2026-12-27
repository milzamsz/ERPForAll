// SPDX-License-Identifier: MIT OR Apache-2.0
//! A changed transfer header takes its open moves, lines and reservations along.
use super::*;

/// `(on hand, reserved)` of `product` at `location`, zero when nothing is stored.
async fn balance(tx: &mut Transaction, product: i64, location: i64) -> (Decimal, Decimal) {
    let row = tx
        .query(
            "SELECT COALESCE(sum(quantity), 0), COALESCE(sum(reserved_quantity), 0) \
             FROM stock_quant WHERE product_id = $1 AND location_id = $2",
            &[&product, &location],
        )
        .await
        .unwrap()
        .remove(0);
    (row.get(0), row.get(1))
}

async fn put(f: &Fixture, tx: &mut Transaction, location: i64, qty: &str) {
    let key = QuantKey::new(f.company, f.p, location);
    apply_quant_changes(tx, &[QuantChange::new(key, dec(qty), Decimal::ZERO)])
        .await
        .unwrap();
}

async fn header(
    f: &Fixture,
    tx: &mut Transaction,
    picking: i64,
    field: &'static str,
    value: Cell,
) -> Result<()> {
    let vals = RawVals::new().set_cell(field, value);
    f.write_as(tx, "stock.picking", &[picking], vals, false)
        .await
}

/// `(quantity, source, destination)` of each line of a move, by id.
async fn routes(tx: &mut Transaction, mv: i64) -> Vec<(Decimal, i64, i64)> {
    tx.query(
        "SELECT quantity, location_id, location_dest_id FROM stock_move_line \
         WHERE move_id = $1 ORDER BY id",
        &[&mv],
    )
    .await
    .unwrap()
    .iter()
    .map(|row| (row.get(0), row.get(1), row.get(2)))
    .collect()
}

#[tokio::test]
async fn a_new_source_releases_the_old_stock_and_ships_from_the_new_place() {
    let f = fixture().await;
    let mut tx = f.h.begin().await.unwrap();
    let second = location(&mut tx, "Second store", "internal").await;
    let empty = location(&mut tx, "Empty store", "internal").await;
    f.stock(&mut tx, f.p, "10").await;
    put(&f, &mut tx, second, "6").await;
    tx.commit().await.unwrap();
    drop(tx);

    // a draft has nothing reserved yet: its move simply names the new place
    let mut tx = f.h.begin().await.unwrap();
    let draft = f.picking(&mut tx, f.delivery_type, f.l, f.customer).await;
    let planned = f
        .move_in(&mut tx, Some(draft), f.p, f.l, f.customer, "1")
        .await;
    header(&f, &mut tx, draft, "location_id", Cell::Id(second))
        .await
        .unwrap();
    assert_eq!(
        move_fields(&mut tx, planned, &["location_id"]).await,
        vec![Some(second)]
    );

    // a ready delivery: 4 of L were reserved, 4 of the second store are now
    let picking = f.picking(&mut tx, f.delivery_type, f.l, f.customer).await;
    let mv = f
        .move_in(&mut tx, Some(picking), f.p, f.l, f.customer, "4")
        .await;
    f.confirm(&mut tx, picking).await;
    assert_eq!(balance(&mut tx, f.p, f.l).await, (dec("10"), dec("4")));
    tx.commit().await.unwrap();
    drop(tx);
    let mut tx = f.h.begin().await.unwrap();
    header(&f, &mut tx, picking, "location_id", Cell::Id(second))
        .await
        .unwrap();
    assert_eq!(
        balance(&mut tx, f.p, f.l).await,
        (dec("10"), Decimal::ZERO),
        "the stock at the old source is free again"
    );
    assert_eq!(balance(&mut tx, f.p, second).await, (dec("6"), dec("4")));
    assert_eq!(
        routes(&mut tx, mv).await,
        vec![(dec("4"), second, f.customer)]
    );
    assert_eq!(picking_state(&mut tx, picking).await, "assigned");
    tx.commit().await.unwrap();
    drop(tx);

    // a place without stock leaves the delivery waiting, and nothing reserved anywhere
    let mut tx = f.h.begin().await.unwrap();
    header(&f, &mut tx, picking, "location_id", Cell::Id(empty))
        .await
        .unwrap();
    assert_eq!(balance(&mut tx, f.p, second).await.1, Decimal::ZERO);
    assert!(routes(&mut tx, mv).await.is_empty());
    assert_eq!(move_row(&mut tx, mv).await.2, "confirmed");
    assert_eq!(picking_state(&mut tx, picking).await, "confirmed");
    tx.commit().await.unwrap();
    drop(tx);

    let mut tx = f.h.begin().await.unwrap();
    header(&f, &mut tx, picking, "location_id", Cell::Id(second))
        .await
        .unwrap();
    f.validate(&mut tx, picking).await.unwrap();
    assert_eq!(
        balance(&mut tx, f.p, second).await,
        (dec("2"), Decimal::ZERO)
    );
    assert_eq!(balance(&mut tx, f.p, f.l).await, (dec("10"), Decimal::ZERO));
}

#[tokio::test]
async fn goods_picked_from_the_old_source_block_a_new_one() {
    let f = fixture().await;
    let mut tx = f.h.begin().await.unwrap();
    let second = location(&mut tx, "Second store", "internal").await;
    f.stock(&mut tx, f.p, "5").await;
    tx.commit().await.unwrap();
    drop(tx);
    let mut tx = f.h.begin().await.unwrap();
    let (picking, mv) = f.delivery(&mut tx, f.p, "3").await;
    let lines = f
        .add_lines(
            &mut tx,
            vec![line(mv, "3").set_cell("picked", Cell::Bool(true))],
        )
        .await
        .unwrap();
    let error = header(&f, &mut tx, picking, "location_id", Cell::Id(second))
        .await
        .unwrap_err();
    user_error(&error, "already been picked from the old source location");
    assert_eq!(
        move_fields(&mut tx, mv, &["location_id"]).await,
        vec![Some(f.l)]
    );
    assert_eq!(balance(&mut tx, f.p, f.l).await, (dec("5"), dec("3")));
    // the message names the way out
    f.unlink_lines(&mut tx, &lines).await.unwrap();
    header(&f, &mut tx, picking, "location_id", Cell::Id(second))
        .await
        .unwrap();
    assert_eq!(
        move_fields(&mut tx, mv, &["location_id"]).await,
        vec![Some(second)]
    );
}

#[tokio::test]
async fn a_receipt_arrives_at_its_new_destination_and_keeps_bins_inside_it() {
    let f = fixture().await;
    let mut tx = f.h.begin().await.unwrap();
    let hall = location(&mut tx, "Hall B", "internal").await;
    let bin = create(
        &mut tx,
        "stock.location",
        RawVals::new()
            .set_cell("name", text("Bin 1"))
            .set_cell("usage", text("internal"))
            .set_cell("location_id", Cell::Id(hall)),
    )
    .await;
    let other_vendor = location(&mut tx, "Import vendors", "supplier").await;
    let picking = f.picking(&mut tx, f.receipt_type, f.vendor, f.l).await;
    let mv = f
        .move_in(&mut tx, Some(picking), f.p, f.vendor, f.l, "5")
        .await;
    f.add_lines(
        &mut tx,
        vec![
            line(mv, "3"),
            line(mv, "2").set_cell("location_dest_id", Cell::Id(bin)),
        ],
    )
    .await
    .unwrap();
    // one save of the form: a new vendor location and a new hall
    f.write_as(
        &mut tx,
        "stock.picking",
        &[picking],
        RawVals::new()
            .set_cell("location_id", Cell::Id(other_vendor))
            .set_cell("location_dest_id", Cell::Id(hall)),
        false,
    )
    .await
    .unwrap();
    assert_eq!(
        move_fields(&mut tx, mv, &["location_id", "location_dest_id"]).await,
        vec![Some(other_vendor), Some(hall)]
    );
    assert_eq!(
        routes(&mut tx, mv).await,
        vec![
            (dec("3"), other_vendor, hall),
            (dec("2"), other_vendor, bin)
        ],
        "typed quantities stay and a bin chosen inside the hall stays"
    );
    f.validate(&mut tx, picking).await.unwrap();
    assert_eq!(balance(&mut tx, f.p, hall).await.0, dec("3"));
    assert_eq!(balance(&mut tx, f.p, bin).await.0, dec("2"));
    assert_eq!(balance(&mut tx, f.p, f.l).await.0, Decimal::ZERO);
}

/// A location below `parent`.
async fn below(tx: &mut Transaction, parent: i64, name: &str, usage: &str) -> i64 {
    create(
        tx,
        "stock.location",
        RawVals::new()
            .set_cell("name", text(name))
            .set_cell("usage", text(usage))
            .set_cell("location_id", Cell::Id(parent)),
    )
    .await
}

#[tokio::test]
async fn split_lines_that_meet_at_the_new_place_become_one_line() {
    let f = fixture().await;
    let mut tx = f.h.begin().await.unwrap();
    let hall = location(&mut tx, "Hall B", "internal").await;
    let import = location(&mut tx, "Import vendors", "supplier").await;
    let dock = below(&mut tx, f.vendor, "Dock", "supplier").await;
    let first = below(&mut tx, f.l, "Bin 1", "internal").await;
    let second = below(&mut tx, f.l, "Bin 2", "internal").await;
    let picking = f.picking(&mut tx, f.receipt_type, f.vendor, f.l).await;
    let mv = f
        .move_in(&mut tx, Some(picking), f.p, f.vendor, f.l, "100")
        .await;
    let lines = f
        .add_lines(
            &mut tx,
            vec![
                line(mv, "40").set_cell("location_dest_id", Cell::Id(first)),
                line(mv, "35").set_cell("location_dest_id", Cell::Id(second)),
                line(mv, "25")
                    .set_cell("location_id", Cell::Id(dock))
                    .set_cell("location_dest_id", Cell::Id(second)),
            ],
        )
        .await
        .unwrap();
    header(&f, &mut tx, picking, "location_id", Cell::Id(import))
        .await
        .unwrap();
    assert_eq!(
        routes(&mut tx, mv).await,
        vec![(dec("40"), import, first), (dec("60"), import, second)]
    );
    // a row edited in the same save could be one that is joined
    let mut vals = RawVals::new().set_cell("location_dest_id", Cell::Id(hall));
    vals.insert_commands(
        "move_line_ids".into(),
        vec![erp_sdk::Command::Update(
            RecId::from_real(lines[1]).unwrap(),
            RawVals::new().set_cell("quantity", Cell::Decimal(dec("50"))),
        )],
    );
    let error = f
        .write_as(&mut tx, "stock.picking", &[picking], vals, false)
        .await
        .unwrap_err();
    user_error(&error, "Save the new location first");
    header(&f, &mut tx, picking, "location_dest_id", Cell::Id(hall))
        .await
        .unwrap();
    assert_eq!(routes(&mut tx, mv).await, vec![(dec("100"), import, hall)]);
    let row = move_row(&mut tx, mv).await;
    assert_eq!((row.0, row.1), (dec("100"), dec("100")));
    f.validate(&mut tx, picking).await.unwrap();
    assert_eq!(balance(&mut tx, f.p, hall).await.0, dec("100"));
    tx.commit().await.unwrap();
    drop(tx);

    // inside the warehouse the joined goods stay reserved once, also while others are reserved anew
    let mut tx = f.h.begin().await.unwrap();
    let rack = below(&mut tx, f.l, "Rack", "internal").await;
    let front = below(&mut tx, rack, "Front", "internal").await;
    let back = below(&mut tx, rack, "Back", "internal").await;
    let old = location(&mut tx, "Old store", "internal").await;
    let shelf = below(&mut tx, old, "Shelf", "internal").await;
    for (place, quantity) in [(f.l, "5"), (front, "10"), (back, "5")] {
        put(&f, &mut tx, place, quantity).await;
    }
    let transfer = f.picking(&mut tx, f.delivery_type, f.l, old).await;
    let inner = f
        .move_in(&mut tx, Some(transfer), f.p, f.l, old, "15")
        .await;
    f.add_lines(
        &mut tx,
        vec![
            line(inner, "4").set_cell("location_id", Cell::Id(front)),
            line(inner, "6")
                .set_cell("location_id", Cell::Id(front))
                .set_cell("location_dest_id", Cell::Id(shelf)),
            line(inner, "5"),
        ],
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    drop(tx);
    let mut tx = f.h.begin().await.unwrap();
    f.write_as(
        &mut tx,
        "stock.picking",
        &[transfer],
        RawVals::new()
            .set_cell("location_id", Cell::Id(rack))
            .set_cell("location_dest_id", Cell::Id(hall)),
        false,
    )
    .await
    .unwrap();
    assert_eq!(
        routes(&mut tx, inner).await,
        vec![(dec("10"), front, hall), (dec("5"), back, hall)]
    );
    assert_eq!(balance(&mut tx, f.p, f.l).await, (dec("5"), Decimal::ZERO));
    assert_eq!(balance(&mut tx, f.p, front).await, (dec("10"), dec("10")));
    assert_eq!(balance(&mut tx, f.p, back).await, (dec("5"), dec("5")));
    assert_eq!(move_row(&mut tx, inner).await.2, "assigned");
}

#[tokio::test]
async fn a_suggested_bin_counts_the_goods_the_transfer_already_sends_there() {
    let f = fixture().await;
    let mut tx = f.h.begin().await.unwrap();
    feature_groups::enable(&mut tx, "group_stock_multi_locations").await;
    let hall = location(&mut tx, "Hall B", "internal").await;
    let bins =
        completion_relations::capped_bins(&f, &mut tx, hall, &["Bin 1", "Bin 2", "Bin 3"]).await;
    let old = below(&mut tx, f.l, "Old bin", "internal").await;
    let picking = f.picking(&mut tx, f.receipt_type, f.vendor, f.l).await;
    let mv = f
        .move_in(&mut tx, Some(picking), f.p, f.vendor, f.l, "60")
        .await;
    f.add_lines(
        &mut tx,
        vec![
            line(mv, "10"),
            line(mv, "30").set_cell("location_dest_id", Cell::Id(bins[0])),
            line(mv, "20").set_cell("location_dest_id", Cell::Id(old)),
        ],
    )
    .await
    .unwrap();
    header(&f, &mut tx, picking, "location_dest_id", Cell::Id(hall))
        .await
        .unwrap();
    assert_eq!(
        routes(&mut tx, mv).await,
        vec![
            (dec("40"), f.vendor, bins[0]),
            (dec("20"), f.vendor, bins[1])
        ],
        "10 join the 30 in the first bin, which is full then"
    );
    f.validate(&mut tx, picking).await.unwrap();
    for (bin, quantity) in bins.into_iter().zip(["40", "20", "0"]) {
        assert_eq!(balance(&mut tx, f.p, bin).await.0, dec(quantity));
    }
}

#[tokio::test]
async fn a_new_destination_asks_its_own_putaway_rule_for_a_bin() {
    let f = fixture().await;
    let mut tx = f.h.begin().await.unwrap();
    feature_groups::enable(&mut tx, "group_stock_multi_locations").await;
    let hall = location(&mut tx, "Hall B", "internal").await;
    let bin = create(
        &mut tx,
        "stock.location",
        RawVals::new()
            .set_cell("name", text("Bin 1"))
            .set_cell("usage", text("internal"))
            .set_cell("location_id", Cell::Id(hall)),
    )
    .await;
    create(
        &mut tx,
        "stock.putaway.rule",
        RawVals::new()
            .set_cell("company_id", Cell::Id(f.company))
            .set_cell("product_id", Cell::Id(f.p))
            .set_cell("location_in_id", Cell::Id(hall))
            .set_cell("location_out_id", Cell::Id(bin)),
    )
    .await;
    let (picking, mv) = f.ready_receipt(&mut tx, "5").await;
    header(&f, &mut tx, picking, "location_dest_id", Cell::Id(hall))
        .await
        .unwrap();
    assert_eq!(routes(&mut tx, mv).await, vec![(dec("5"), f.vendor, bin)]);
    // back to the plain location: the suggestion of the other hall does not stay
    header(&f, &mut tx, picking, "location_dest_id", Cell::Id(f.l))
        .await
        .unwrap();
    assert_eq!(routes(&mut tx, mv).await, vec![(dec("5"), f.vendor, f.l)]);
    f.validate(&mut tx, picking).await.unwrap();
    assert_eq!(balance(&mut tx, f.p, f.l).await.0, dec("5"));
}

#[tokio::test]
async fn type_contact_and_date_reach_the_moves_that_still_agree_with_the_header() {
    let f = fixture().await;
    let mut tx = f.h.begin().await.unwrap();
    let partner = create(
        &mut tx,
        "res.partner",
        RawVals::new().set_cell("name", text("Customer B")),
    )
    .await;
    let day = |n: i64| DateTime::from_micros(1_900_000_000_000_000 + n * 86_400_000_000);
    let picking = f.picking(&mut tx, f.delivery_type, f.l, f.customer).await;
    header(
        &f,
        &mut tx,
        picking,
        "scheduled_date",
        Cell::DateTime(day(0)),
    )
    .await
    .unwrap();
    let mut moves = Vec::new();
    for _ in 0..2 {
        moves.push(
            f.move_in(&mut tx, Some(picking), f.p, f.l, f.customer, "1")
                .await,
        );
    }
    let date = async |tx: &mut Transaction, mv: i64| -> DateTime {
        tx.query("SELECT date FROM stock_move WHERE id = $1", &[&mv])
            .await
            .unwrap()[0]
            .get(0)
    };
    assert_eq!(
        date(&mut tx, moves[0]).await,
        day(0),
        "a new move is due when its transfer is"
    );
    let env = f.env(&tx);
    env.records("stock.move")
        .unwrap()
        .browse([moves[1]])
        .unwrap()
        .write(
            &mut tx,
            RawVals::new().set_cell("date", Cell::DateTime(day(9))),
        )
        .await
        .unwrap();
    f.write_as(
        &mut tx,
        "stock.picking",
        &[picking],
        RawVals::new()
            .set_cell("picking_type_id", Cell::Id(f.manual_type))
            .set_cell("partner_id", Cell::Id(partner))
            .set_cell("scheduled_date", Cell::DateTime(day(5))),
        false,
    )
    .await
    .unwrap();
    for mv in &moves {
        assert_eq!(
            move_fields(&mut tx, *mv, &["picking_type_id", "partner_id"]).await,
            vec![Some(f.manual_type), Some(partner)]
        );
    }
    assert_eq!(date(&mut tx, moves[0]).await, day(5));
    assert_eq!(
        date(&mut tx, moves[1]).await,
        day(9),
        "a later date of its own stays"
    );
    header(
        &f,
        &mut tx,
        picking,
        "scheduled_date",
        Cell::DateTime(day(20)),
    )
    .await
    .unwrap();
    assert_eq!(
        date(&mut tx, moves[1]).await,
        day(20),
        "a move is never due before its transfer"
    );
    // pulled in again: both moves agreed with the header
    header(
        &f,
        &mut tx,
        picking,
        "scheduled_date",
        Cell::DateTime(day(2)),
    )
    .await
    .unwrap();
    for mv in &moves {
        assert_eq!(date(&mut tx, *mv).await, day(2));
    }
    // the manual type decides the reservation now
    f.confirm(&mut tx, picking).await;
    assert_eq!(move_row(&mut tx, moves[0]).await.2, "confirmed");
}

#[tokio::test]
async fn linked_and_continued_transfers_keep_the_place_other_work_counts_on() {
    let f = fixture().await;
    let mut tx = f.h.begin().await.unwrap();
    let hall = location(&mut tx, "Hall B", "internal").await;
    let bin = create(
        &mut tx,
        "stock.location",
        RawVals::new()
            .set_cell("name", text("Bin 1"))
            .set_cell("usage", text("internal"))
            .set_cell("location_id", Cell::Id(f.l)),
    )
    .await;
    // a delivery waits for the receipt at L
    let (receipt, inbound) = f.ready_receipt(&mut tx, "5").await;
    let delivery = f.picking(&mut tx, f.delivery_type, f.l, f.customer).await;
    let outbound = f
        .move_in(&mut tx, Some(delivery), f.p, f.l, f.customer, "5")
        .await;
    tx.execute(
        "INSERT INTO stock_move_move_rel (move_orig_id, move_dest_id) VALUES ($1, $2)",
        &[&inbound, &outbound],
    )
    .await
    .unwrap();
    f.confirm(&mut tx, delivery).await;
    for (picking, field, place, other) in [
        (receipt, "location_dest_id", hall, "a location inside it"),
        (delivery, "location_id", hall, "a location that contains it"),
        // the receipt brings the goods to L, where a delivery from the bin does not look
        (delivery, "location_id", bin, "a location that contains it"),
    ] {
        let error = header(&f, &mut tx, picking, field, Cell::Id(place))
            .await
            .unwrap_err();
        user_error(&error, "linked to this one through L");
        user_error(&error, other);
    }
    header(&f, &mut tx, receipt, "location_dest_id", Cell::Id(bin))
        .await
        .unwrap();
    assert_eq!(
        routes(&mut tx, inbound).await,
        vec![(dec("5"), f.vendor, bin)]
    );
    // now they arrive in the bin: the delivery may take from it, or from L around it
    for place in [bin, f.l] {
        header(&f, &mut tx, delivery, "location_id", Cell::Id(place))
            .await
            .unwrap();
        assert_eq!(
            move_fields(&mut tx, outbound, &["location_id"]).await,
            vec![Some(place)]
        );
    }
    f.validate(&mut tx, receipt).await.unwrap();
    f.call(&mut tx, delivery, "action_assign").await.unwrap();
    assert_eq!(
        routes(&mut tx, outbound).await,
        vec![(dec("5"), bin, f.customer)]
    );
    tx.commit().await.unwrap();
    drop(tx);
    let mut tx = f.h.begin().await.unwrap();

    // the rest of a short receipt continues the first one
    f.write_as(
        &mut tx,
        "stock.picking.type",
        &[f.receipt_type],
        RawVals::new().set_cell("sequence_code", text("IN")),
        false,
    )
    .await
    .unwrap();
    let (short, _) = f.ready_receipt(&mut tx, "3").await;
    let open: Vec<i64> = tx
        .query(
            "SELECT l.id FROM stock_move_line l JOIN stock_move m ON m.id = l.move_id \
             WHERE m.picking_id = $1",
            &[&short],
        )
        .await
        .unwrap()
        .iter()
        .map(|row| row.get(0))
        .collect();
    f.write_lines(
        &mut tx,
        &open,
        RawVals::new().set_cell("quantity", Cell::Decimal(dec("1"))),
    )
    .await
    .unwrap();
    let transfer = f
        .env(&tx)
        .records("stock.picking")
        .unwrap()
        .browse([short])
        .unwrap();
    let _: Value = transfer
        .call(&mut tx, "action_keep_backorder", ())
        .await
        .unwrap();
    let rest: i64 = tx
        .query(
            "SELECT id FROM stock_picking WHERE backorder_id = $1",
            &[&short],
        )
        .await
        .unwrap()[0]
        .get(0);
    let error = header(&f, &mut tx, rest, "location_dest_id", Cell::Id(hall))
        .await
        .unwrap_err();
    user_error(&error, "Change the location of each line");
    // the same value is no change, and the date still moves
    header(&f, &mut tx, rest, "location_dest_id", Cell::Id(f.l))
        .await
        .unwrap();
}
