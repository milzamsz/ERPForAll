// SPDX-License-Identifier: MIT OR Apache-2.0
use super::*;

async fn on_hand(tx: &mut Transaction, product: i64, location: i64, owner: Option<i64>) -> Decimal {
    tx.query(
        "SELECT COALESCE(sum(quantity),0) FROM stock_quant
         WHERE product_id=$1 AND location_id=$2 AND owner_id IS NOT DISTINCT FROM $3",
        &[&product, &location, &owner],
    )
    .await
    .unwrap()[0]
        .get(0)
}

#[tokio::test]
async fn consigned_receipt_uses_its_owner_only_for_unassigned_details() {
    let f = fixture().await;
    let mut tx = f.h.begin().await.unwrap();
    let vendor = create(
        &mut tx,
        "res.partner",
        RawVals::new().set_cell("name", text("Consignor")),
    )
    .await;
    let other = create(
        &mut tx,
        "res.partner",
        RawVals::new().set_cell("name", text("Additional owner")),
    )
    .await;
    let receipt = f.picking(&mut tx, f.receipt_type, f.vendor, f.l).await;
    let env = f.env(&tx);
    let transfer = env
        .records("stock.picking")
        .unwrap()
        .browse([receipt])
        .unwrap();
    transfer
        .write(
            &mut tx,
            RawVals::new().set_cell("owner_id", Cell::Id(vendor)),
        )
        .await
        .unwrap();
    let movement = f
        .move_in(&mut tx, Some(receipt), f.p, f.vendor, f.l, "5")
        .await;
    let rows = f
        .add_lines(
            &mut tx,
            vec![
                line(movement, "2"),
                line(movement, "3").set_cell("owner_id", Cell::Id(other)),
            ],
        )
        .await
        .unwrap();
    let lines = env.records("stock.move.line").unwrap();
    let first = lines.browse([rows[0]]).unwrap();
    let second = lines.browse([rows[1]]).unwrap();
    assert_eq!(first.cell(&mut tx, "owner_id").await.unwrap(), Cell::Null);
    f.call(&mut tx, receipt, "button_validate").await.unwrap();
    assert_eq!(
        first.cell(&mut tx, "owner_id").await.unwrap(),
        Cell::Id(vendor)
    );
    assert_eq!(
        second.cell(&mut tx, "owner_id").await.unwrap(),
        Cell::Id(other)
    );
    assert_eq!(on_hand(&mut tx, f.p, f.l, Some(vendor)).await, dec("2"));
    assert_eq!(on_hand(&mut tx, f.p, f.l, Some(other)).await, dec("3"));
    assert_eq!(on_hand(&mut tx, f.p, f.l, None).await, Decimal::ZERO);
}

#[tokio::test]
async fn automatic_putaway_uses_the_final_rule_and_keeps_the_manual_destination() {
    let f = fixture().await;
    let mut tx = f.h.begin().await.unwrap();
    feature_groups::enable(&mut tx, "group_stock_multi_locations").await;
    let mut bins = Vec::new();
    for label in ["Original shelf", "Replacement shelf"] {
        bins.push(
            create(
                &mut tx,
                "stock.location",
                RawVals::new()
                    .set_cell("name", text(label))
                    .set_cell("usage", text("internal"))
                    .set_cell("location_id", Cell::Id(f.l)),
            )
            .await,
        );
    }
    let rule = create(
        &mut tx,
        "stock.putaway.rule",
        RawVals::new()
            .set_cell("company_id", Cell::Id(f.company))
            .set_cell("product_id", Cell::Id(f.p))
            .set_cell("location_in_id", Cell::Id(f.l))
            .set_cell("location_out_id", Cell::Id(bins[0])),
    )
    .await;
    let receipt = f.picking(&mut tx, f.receipt_type, f.vendor, f.l).await;
    let auto_move = f
        .move_in(&mut tx, Some(receipt), f.p, f.vendor, f.l, "2")
        .await;
    let manual_move = f
        .move_in(&mut tx, Some(receipt), f.p, f.vendor, f.l, "3")
        .await;
    let rows = f
        .add_lines(
            &mut tx,
            vec![
                line(auto_move, "2"),
                line(manual_move, "3").set_cell("location_dest_id", Cell::Id(bins[0])),
            ],
        )
        .await
        .unwrap();
    let env = f.env(&tx);
    let lines = env.records("stock.move.line").unwrap();
    let auto = lines.browse([rows[0]]).unwrap();
    let manual = lines.browse([rows[1]]).unwrap();
    assert_eq!(
        auto.cell(&mut tx, "auto_putaway").await.unwrap(),
        Cell::Bool(true)
    );
    assert_eq!(
        auto.cell(&mut tx, "location_dest_id").await.unwrap(),
        Cell::Id(bins[0])
    );
    assert_eq!(
        manual.cell(&mut tx, "auto_putaway").await.unwrap(),
        Cell::Bool(false)
    );
    env.records("stock.putaway.rule")
        .unwrap()
        .browse([rule])
        .unwrap()
        .write(
            &mut tx,
            RawVals::new().set_cell("location_out_id", Cell::Id(bins[1])),
        )
        .await
        .unwrap();
    f.call(&mut tx, receipt, "button_validate").await.unwrap();
    assert_eq!(
        auto.cell(&mut tx, "location_dest_id").await.unwrap(),
        Cell::Id(bins[1])
    );
    assert_eq!(
        auto.cell(&mut tx, "auto_putaway").await.unwrap(),
        Cell::Bool(true)
    );
    assert_eq!(
        manual.cell(&mut tx, "location_dest_id").await.unwrap(),
        Cell::Id(bins[0])
    );
    assert_eq!(on_hand(&mut tx, f.p, bins[0], None).await, dec("3"));
    assert_eq!(on_hand(&mut tx, f.p, bins[1], None).await, dec("2"));
}

/// A bin below `parent`, and the rule that sends P arriving at `parent` to it.
async fn ruled_bin(f: &Fixture, tx: &mut Transaction, parent: i64) -> i64 {
    let bin = create(
        tx,
        "stock.location",
        RawVals::new()
            .set_cell("name", text("Shelf A"))
            .set_cell("usage", text("internal"))
            .set_cell("location_id", Cell::Id(parent)),
    )
    .await;
    create(
        tx,
        "stock.putaway.rule",
        RawVals::new()
            .set_cell("company_id", Cell::Id(f.company))
            .set_cell("product_id", Cell::Id(f.p))
            .set_cell("location_in_id", Cell::Id(parent))
            .set_cell("location_out_id", Cell::Id(bin)),
    )
    .await;
    bin
}

#[tokio::test]
async fn a_second_reservation_grows_the_line_in_its_bin() {
    let f = fixture().await;
    let mut tx = f.h.begin().await.unwrap();
    feature_groups::enable(&mut tx, "group_stock_multi_locations").await;
    let showroom = location(&mut tx, "Showroom", "internal").await;
    let bin = ruled_bin(&f, &mut tx, showroom).await;
    f.stock(&mut tx, f.p, "4").await;
    tx.commit().await.unwrap();
    drop(tx);
    let mut tx = f.h.begin().await.unwrap();
    let picking = f.picking(&mut tx, f.manual_type, f.l, showroom).await;
    let mv = f
        .move_in(&mut tx, Some(picking), f.p, f.l, showroom, "10")
        .await;
    f.call(&mut tx, picking, "action_assign").await.unwrap();
    let rows = async |tx: &mut Transaction| -> Vec<(i64, Decimal, i64)> {
        tx.query(
            "SELECT id, quantity, location_dest_id FROM stock_move_line WHERE move_id = $1",
            &[&mv],
        )
        .await
        .unwrap()
        .iter()
        .map(|row| (row.get(0), row.get(1), row.get(2)))
        .collect()
    };
    let first = rows(&mut tx).await;
    assert_eq!(first.len(), 1);
    assert_eq!((first[0].1, first[0].2), (dec("4"), bin));
    tx.commit().await.unwrap();
    drop(tx);

    let mut tx = f.h.begin().await.unwrap();
    f.stock(&mut tx, f.p, "3").await;
    tx.commit().await.unwrap();
    drop(tx);
    let mut tx = f.h.begin().await.unwrap();
    f.call(&mut tx, picking, "action_assign").await.unwrap();
    assert_eq!(rows(&mut tx).await, vec![(first[0].0, dec("7"), bin)]);
    // the same bin set by hand: the rest still joins that line
    f.write_lines(
        &mut tx,
        &[first[0].0],
        RawVals::new().set_cell("location_dest_id", Cell::Id(bin)),
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    drop(tx);
    let mut tx = f.h.begin().await.unwrap();
    f.stock(&mut tx, f.p, "3").await;
    tx.commit().await.unwrap();
    drop(tx);
    let mut tx = f.h.begin().await.unwrap();
    f.call(&mut tx, picking, "action_assign").await.unwrap();
    assert_eq!(rows(&mut tx).await, vec![(first[0].0, dec("10"), bin)]);
    assert_eq!(f.quant(&mut tx, f.p).await, Some((dec("10"), dec("10"))));
    assert_eq!(move_row(&mut tx, mv).await.2, "assigned");
}

/// Bins below `parent` that hold 40 of P each, and the rule that fills them in their order.
pub(super) async fn capped_bins(
    f: &Fixture,
    tx: &mut Transaction,
    parent: i64,
    names: &[&str],
) -> Vec<i64> {
    let category = create(
        tx,
        "stock.storage.category",
        RawVals::new()
            .set_cell("name", text("Pallet places"))
            .set_cell("company_id", Cell::Id(f.company))
            .set_cell("allow_new_product", text("mixed")),
    )
    .await;
    create(
        tx,
        "stock.storage.category.capacity",
        RawVals::new()
            .set_cell("storage_category_id", Cell::Id(category))
            .set_cell("product_id", Cell::Id(f.p))
            .set_cell("quantity", Cell::Decimal(dec("40"))),
    )
    .await;
    let mut bins = Vec::new();
    for name in names {
        bins.push(
            create(
                tx,
                "stock.location",
                RawVals::new()
                    .set_cell("name", text(name))
                    .set_cell("usage", text("internal"))
                    .set_cell("company_id", Cell::Id(f.company))
                    .set_cell("location_id", Cell::Id(parent))
                    .set_cell("storage_category_id", Cell::Id(category)),
            )
            .await,
        );
    }
    create(
        tx,
        "stock.putaway.rule",
        RawVals::new()
            .set_cell("company_id", Cell::Id(f.company))
            .set_cell("product_id", Cell::Id(f.p))
            .set_cell("location_in_id", Cell::Id(parent))
            .set_cell("location_out_id", Cell::Id(parent))
            .set_cell("storage_category_id", Cell::Id(category))
            .set_cell("sublocation", text("closest_location")),
    )
    .await;
    bins
}

#[tokio::test]
async fn more_goods_than_one_bin_holds_are_planned_first_and_split_at_the_door() {
    let f = fixture().await;
    let mut tx = f.h.begin().await.unwrap();
    feature_groups::enable(&mut tx, "group_stock_multi_locations").await;
    let bins = capped_bins(&f, &mut tx, f.l, &["Bin 1", "Bin 2", "Bin 3", "Bin 4"]).await;
    // no bin takes 100: the receipt is planned at the warehouse location all the same
    let (picking, mv) = f.ready_receipt(&mut tx, "100").await;
    let planned: Vec<(i64, i64, bool)> = tx
        .query(
            "SELECT id, location_dest_id, auto_putaway FROM stock_move_line WHERE move_id = $1",
            &[&mv],
        )
        .await
        .unwrap()
        .iter()
        .map(|row| (row.get(0), row.get(1), row.get(2)))
        .collect();
    assert_eq!(planned.len(), 1);
    assert_eq!((planned[0].1, planned[0].2), (f.l, true));
    let error = f.validate(&mut tx, picking).await.unwrap_err();
    user_error(&error, "Split the line over several bins");
    f.write_lines(
        &mut tx,
        &[planned[0].0],
        RawVals::new().set_cell("quantity", Cell::Decimal(dec("20"))),
    )
    .await
    .unwrap();
    // the open lines of one move differ by their bin; the emptied line does not hold Bin 3
    f.add_lines(
        &mut tx,
        vec![
            line(mv, "40").set_cell("location_dest_id", Cell::Id(bins[0])),
            line(mv, "40").set_cell("location_dest_id", Cell::Id(bins[1])),
            line(mv, "0").set_cell("location_dest_id", Cell::Id(bins[2])),
        ],
    )
    .await
    .unwrap();
    // the older automatic line takes what the bins chosen by hand leave
    f.validate(&mut tx, picking).await.unwrap();
    for (bin, quantity) in bins.iter().zip(["40", "40", "20", "0"]) {
        assert_eq!(on_hand(&mut tx, f.p, *bin, None).await, dec(quantity));
    }

    // its only room can be in a bin that a line of the same receipt already goes to
    let (picking, mv) = f.ready_receipt(&mut tx, "50").await;
    let waiting: i64 = tx
        .query("SELECT id FROM stock_move_line WHERE move_id = $1", &[&mv])
        .await
        .unwrap()[0]
        .get(0);
    f.write_lines(
        &mut tx,
        &[waiting],
        RawVals::new().set_cell("quantity", Cell::Decimal(dec("5"))),
    )
    .await
    .unwrap();
    f.add_lines(
        &mut tx,
        vec![
            line(mv, "15").set_cell("location_dest_id", Cell::Id(bins[2])),
            line(mv, "30").set_cell("location_dest_id", Cell::Id(bins[3])),
        ],
    )
    .await
    .unwrap();
    f.validate(&mut tx, picking).await.unwrap();
    for (bin, quantity) in bins.iter().zip(["40", "40", "40", "30"]) {
        assert_eq!(on_hand(&mut tx, f.p, *bin, None).await, dec(quantity));
    }
    assert_eq!(on_hand(&mut tx, f.p, f.l, None).await, Decimal::ZERO);
    let moved = move_row(&mut tx, mv).await;
    assert_eq!((moved.0, moved.2.as_str()), (dec("50"), "done"));
    let done: Vec<(Decimal, i64)> = tx
        .query(
            "SELECT quantity, location_dest_id FROM stock_move_line \
             WHERE move_id = $1 AND membership = 'done' ORDER BY id",
            &[&mv],
        )
        .await
        .unwrap()
        .iter()
        .map(|row| (row.get(0), row.get(1)))
        .collect();
    assert_eq!(done, vec![(dec("20"), bins[2]), (dec("30"), bins[3])]);
}

/// Return everything of the done transfer `picking`: the new transfer and its only move.
async fn returned(f: &Fixture, tx: &mut Transaction, picking: i64) -> (i64, i64) {
    let source = f
        .env(tx)
        .records("stock.picking")
        .unwrap()
        .browse([picking])
        .unwrap();
    source
        .call::<(), Value>(tx, "action_return", ())
        .await
        .unwrap();
    tx.flush().await.unwrap();
    let row = tx
        .query(
            "SELECT p.id, m.id FROM stock_picking p JOIN stock_move m ON m.picking_id = p.id \
             WHERE p.return_id = $1",
            &[&picking],
        )
        .await
        .unwrap()
        .remove(0);
    let back = row.get(0);
    f.call(tx, back, "action_return_all").await.unwrap();
    (back, row.get(1))
}

#[tokio::test]
async fn returning_an_internal_return_cannot_send_the_goods_back_to_their_source_bin() {
    let f = fixture().await;
    let mut tx = f.h.begin().await.unwrap();
    let bin = location(&mut tx, "Storage", "internal").await;
    let kind = create(
        &mut tx,
        "stock.picking.type",
        RawVals::new()
            .set_cell("name", text("Store"))
            .set_cell("code", text("internal"))
            .set_cell("sequence_code", text("INT"))
            .set_cell("company_id", Cell::Id(f.company))
            .set_cell("default_location_src_id", Cell::Id(f.l))
            .set_cell("default_location_dest_id", Cell::Id(bin)),
    )
    .await;
    f.stock(&mut tx, f.p, "2").await;
    let transfer = f.picking(&mut tx, kind, f.l, bin).await;
    f.move_in(&mut tx, Some(transfer), f.p, f.l, bin, "2").await;
    f.validate(&mut tx, transfer).await.unwrap();
    let (back, _) = returned(&f, &mut tx, transfer).await;
    f.validate(&mut tx, back).await.unwrap();
    let (again, _) = returned(&f, &mut tx, back).await;
    let error = f
        .write_as(
            &mut tx,
            "stock.picking",
            &[again],
            RawVals::new().set_cell("location_dest_id", Cell::Id(f.l)),
            false,
        )
        .await
        .unwrap_err();
    user_error(&error, "route");
    f.validate(&mut tx, again).await.unwrap();
    assert_eq!(on_hand(&mut tx, f.p, bin, None).await, dec("2"));
}

#[tokio::test]
async fn returned_goods_go_back_to_the_owner_they_left() {
    let f = fixture().await;
    let mut tx = f.h.begin().await.unwrap();
    f.write_as(
        &mut tx,
        "stock.picking.type",
        &[f.delivery_type],
        RawVals::new().set_cell("sequence_code", text("OUT")),
        false,
    )
    .await
    .unwrap();
    let mut owners = Vec::new();
    for name in ["Consignor X", "Consignor Y"] {
        owners.push(
            create(
                &mut tx,
                "res.partner",
                RawVals::new().set_cell("name", text(name)),
            )
            .await,
        );
    }
    let [x, y] = owners[..] else { unreachable!() };
    let stock = async |tx: &mut Transaction, product: i64, owner: i64, qty: &str| {
        let key = QuantKey::new(f.company, product, f.l).owner_id(Some(owner));
        apply_quant_changes(tx, &[QuantChange::new(key, dec(qty), Decimal::ZERO)])
            .await
            .unwrap();
    };

    // the delivery names no owner and takes consigned goods; a draft and a confirmed return
    stock(&mut tx, f.p, x, "10").await;
    for steps in [
        vec!["button_validate"],
        vec!["action_confirm", "action_assign", "button_validate"],
    ] {
        let (delivery, _) = f.ready_delivery(&mut tx, f.p, "4").await;
        f.validate(&mut tx, delivery).await.unwrap();
        assert_eq!(on_hand(&mut tx, f.p, f.l, Some(x)).await, dec("6"));
        let (back, _) = returned(&f, &mut tx, delivery).await;
        for step in steps {
            f.call(&mut tx, back, step).await.unwrap();
        }
        assert_eq!(on_hand(&mut tx, f.p, f.l, Some(x)).await, dec("10"));
        assert_eq!(on_hand(&mut tx, f.p, f.l, None).await, Decimal::ZERO);
    }

    tx.commit().await.unwrap();
    let mut tx = f.h.begin().await.unwrap();
    // goods of two owners: only a person knows whose pieces came back
    let mixed = product(&mut tx, f.company, "Mixed", true).await;
    stock(&mut tx, mixed, x, "2").await;
    stock(&mut tx, mixed, y, "2").await;
    let (delivery, _) = f.ready_delivery(&mut tx, mixed, "4").await;
    f.validate(&mut tx, delivery).await.unwrap();
    let (back, movement) = returned(&f, &mut tx, delivery).await;
    let error = f.validate(&mut tx, back).await.unwrap_err();
    assert!(
        error
            .message()
            .contains("The owners of the returned Mixed do not match the original transfer."),
        "{error}"
    );
    f.confirm_and_assign(&mut tx, back).await;
    let open = tx
        .query(
            "SELECT id FROM stock_move_line WHERE move_id = $1",
            &[&movement],
        )
        .await
        .unwrap()
        .iter()
        .map(|row| row.get(0))
        .collect::<Vec<i64>>();
    f.unlink_as(&mut tx, "stock.move.line", &open)
        .await
        .unwrap();
    f.add_lines(
        &mut tx,
        vec![
            line(movement, "2").set_cell("owner_id", Cell::Id(x)),
            line(movement, "2").set_cell("owner_id", Cell::Id(y)),
        ],
    )
    .await
    .unwrap();
    f.validate(&mut tx, back).await.unwrap();
    for (owner, quantity) in [(Some(x), "2"), (Some(y), "2"), (None, "0")] {
        assert_eq!(on_hand(&mut tx, mixed, f.l, owner).await, dec(quantity));
    }
    tx.rollback().await.unwrap();
}
