// SPDX-License-Identifier: MIT OR Apache-2.0
//! The transfer form submits all its detailed operations in a single write.
use super::serial_availability::receive_serials;
use super::*;

fn change(id: i64, lot: i64) -> Command {
    Command::Update(
        RecId::from_real(id).unwrap(),
        RawVals::new().set_cell("lot_id", Cell::Id(lot)),
    )
}

async fn save(f: &Fixture, tx: &mut Transaction, picking: i64, edits: Vec<Command>) -> Result<()> {
    f.write_as(
        tx,
        "stock.picking",
        &[picking],
        RawVals::new().set_commands("move_line_ids", edits),
        false,
    )
    .await
}

async fn check(tx: &mut Transaction, mv: i64, expected: &[i64]) {
    let rows = tx
        .query(
            "SELECT lot_id, lot_name FROM stock_move_line WHERE move_id=$1 ORDER BY id",
            &[&mv],
        )
        .await
        .unwrap();
    assert_eq!(
        rows.iter().map(|r| r.get::<_, i64>(0)).collect::<Vec<_>>(),
        expected
    );
    assert!(rows.iter().all(|r| r.get::<_, Option<String>>(1).is_none()));
    let rows = tx.query(
        "SELECT lot_id, reserved_quantity FROM stock_quant WHERE reserved_quantity <> 0 ORDER BY lot_id",
        &[],
    ).await.unwrap();
    let mut reserved = expected.to_vec();
    reserved.sort_unstable();
    assert_eq!(
        rows.iter().map(|r| r.get::<_, i64>(0)).collect::<Vec<_>>(),
        reserved
    );
    assert!(rows.iter().all(|r| r.get::<_, Decimal>(1) == Decimal::ONE));
    let (qty, _, state, _) = move_row(tx, mv).await;
    assert_eq!(qty, dec(&expected.len().to_string()));
    assert_eq!(state, "assigned");
}

#[tokio::test]
async fn one_save_reserves_two_or_three_serials_in_either_order() {
    for n in [2, 3] {
        let f = fixture().await;
        let lots = receive_serials(&f, &["S1", "S2", "S3", "S4", "S5", "S6"]).await;
        let mut tx = f.h.begin().await.unwrap();
        let (picking, mv) = f.ready_delivery(&mut tx, f.p, &n.to_string()).await;
        let ids = detailed_operations(&f, &mut tx, picking).await;
        assert_eq!(ids.len(), n);
        tx.commit().await.unwrap();
        for target in [
            lots[n..2 * n].to_vec(),
            lots[..n].iter().copied().rev().collect(),
        ] {
            let edits = ids
                .iter()
                .zip(&target)
                .map(|(&id, &lot)| change(id, lot))
                .collect();
            save(&f, &mut tx, picking, edits).await.unwrap();
            assert_eq!(engine_calls(&mut tx).await, 1);
            check(&mut tx, mv, &target).await;
            tx.commit().await.unwrap();
        }
    }
}

#[tokio::test]
async fn swaps_keep_the_line_ids_and_a_mixed_save_settles_only_the_final_rows() {
    let f = fixture().await;
    let lots = receive_serials(&f, &["S1", "S2", "S3", "S4"]).await;
    let mut tx = f.h.begin().await.unwrap();
    let (picking, mv) = f.ready_delivery(&mut tx, f.p, "2").await;
    let ids = detailed_operations(&f, &mut tx, picking).await;
    f.write_lines(&mut tx, &ids, RawVals::new().set_cell("lot_name", text("")))
        .await
        .unwrap();
    tx.commit().await.unwrap();
    save(
        &f,
        &mut tx,
        picking,
        vec![change(ids[0], lots[1]), change(ids[1], lots[0])],
    )
    .await
    .unwrap();
    assert_eq!(detailed_operations(&f, &mut tx, picking).await, ids);
    assert_eq!(engine_calls(&mut tx).await, 0);
    check(&mut tx, mv, &[lots[1], lots[0]]).await;
    tx.commit().await.unwrap();
    save(
        &f,
        &mut tx,
        picking,
        vec![
            change(ids[0], lots[3]),
            Command::Delete(RecId::from_real(ids[1]).unwrap()),
            Command::Create(line(mv, "1").set_cell("lot_id", Cell::Id(lots[2]))),
        ],
    )
    .await
    .unwrap();
    assert_eq!(engine_calls(&mut tx).await, 1);
    check(&mut tx, mv, &[lots[3], lots[2]]).await;
}

#[tokio::test]
async fn an_unavailable_serial_rolls_back_the_save_and_allows_retry() {
    let f = fixture().await;
    let lots = receive_serials(&f, &["S1", "S2", "S3"]).await;
    let mut tx = f.h.begin().await.unwrap();
    let (picking, mv) = f.ready_delivery(&mut tx, f.p, "2").await;
    let ids = detailed_operations(&f, &mut tx, picking).await;
    let empty = create(
        &mut tx,
        "stock.lot",
        RawVals::new()
            .set_cell("product_id", Cell::Id(f.p))
            .set_cell("company_id", Cell::Id(f.company))
            .set_cell("name", text("NO-STOCK")),
    )
    .await;
    tx.commit().await.unwrap();
    let error = save(
        &f,
        &mut tx,
        picking,
        vec![change(ids[0], lots[1]), change(ids[1], empty)],
    )
    .await
    .unwrap_err();
    user_error(&error, "NO-STOCK");
    check(&mut tx, mv, &lots[..2]).await;
    save(
        &f,
        &mut tx,
        picking,
        vec![change(ids[0], lots[1]), change(ids[1], lots[2])],
    )
    .await
    .unwrap();
    check(&mut tx, mv, &lots[1..]).await;
}
