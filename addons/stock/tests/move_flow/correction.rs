// SPDX-License-Identifier: MIT OR Apache-2.0
//! Correction of a done move line: quantity, locations and lot change in place with one append-only
//! correction row, the quants follow in one engine call, and nothing else may change a done line.
use super::*;

type Change = (Option<String>, Option<i64>, Option<i64>, Option<i64>);
const NONE: Change = (None, None, None, None);

impl Fixture {
    async fn correct(&self, tx: &mut Transaction, line: i64, change: Change) -> Result<i64> {
        let lines = self.env(tx).records("stock.move.line")?.browse([line])?;
        tx.savepoint(async move |tx| lines.call(tx, "correct_done_line", change).await)
            .await
    }

    /// A validated receipt of `qty` of P at L; the id of its move and of its one line.
    async fn done_receipt(&self, tx: &mut Transaction, qty: &str) -> (i64, i64) {
        let (picking, mv) = self.ready_receipt(tx, qty).await;
        self.validate(tx, picking).await.unwrap();
        let line = tx
            .query("SELECT id FROM stock_move_line WHERE move_id = $1", &[&mv])
            .await
            .unwrap()[0]
            .get(0);
        (mv, line)
    }
}

fn fixed(error: &Error) {
    assert_eq!(error.kind(), ErrorKind::Validation, "{error:?}");
    assert!(
        error.to_string().contains("cannot change what it moved"),
        "{error}"
    );
}

async fn on_hand_at(tx: &mut Transaction, product: i64, location: i64) -> Option<Decimal> {
    tx.query(
        "SELECT sum(quantity) FROM stock_quant WHERE product_id = $1 AND location_id = $2",
        &[&product, &location],
    )
    .await
    .unwrap()[0]
        .get(0)
}

#[tokio::test]
async fn a_quantity_correction_changes_the_line_the_quants_the_move_and_the_history() {
    let f = fixture().await;
    let mut tx = f.h.begin().await.unwrap();
    let (mv, line) = f.done_receipt(&mut tx, "5").await;
    let correction = f
        .correct(&mut tx, line, (Some("4".to_owned()), None, None, None))
        .await
        .unwrap();
    assert_eq!(f.quant(&mut tx, f.p).await, Some((dec("4"), Decimal::ZERO)));
    assert_eq!(move_row(&mut tx, mv).await.0, dec("4"));
    assert_eq!(move_row(&mut tx, mv).await.2, "done");
    let row = tx
        .query(
            "SELECT quantity, quantity_product_uom, correction_seq FROM stock_move_line WHERE id = $1",
            &[&line],
        )
        .await
        .unwrap();
    assert_eq!(row[0].get::<_, Decimal>(0), dec("4"));
    assert_eq!(row[0].get::<_, Decimal>(1), dec("4"));
    assert_eq!(row[0].get::<_, i32>(2), 1);
    let history = tx
        .query(
            "SELECT id::int8, seq, kind, old_quantity, new_quantity, quantity_delta_old_key, \
                    quantity_delta_new_key, old_location_dest_id::int8, new_location_dest_id::int8 \
             FROM stock_move_line_correction WHERE move_line_id = $1",
            &[&line],
        )
        .await
        .unwrap();
    assert_eq!(history.len(), 1);
    let h = &history[0];
    assert_eq!(h.get::<_, i64>(0), correction);
    assert_eq!(h.get::<_, i32>(1), 1);
    assert_eq!(h.get::<_, String>(2), "edit");
    assert_eq!(h.get::<_, Decimal>(3), dec("5"));
    assert_eq!(h.get::<_, Decimal>(4), dec("4"));
    assert_eq!(h.get::<_, Decimal>(5), dec("-5"));
    assert_eq!(h.get::<_, Decimal>(6), dec("4"));
    assert_eq!(h.get::<_, i64>(7), f.l);
    assert_eq!(h.get::<_, i64>(8), f.l);
}

#[tokio::test]
async fn a_location_correction_moves_the_stock_and_each_correction_takes_the_next_number() {
    let f = fixture().await;
    let mut tx = f.h.begin().await.unwrap();
    let other = location(&mut tx, "L2", "internal").await;
    let (_, line) = f.done_receipt(&mut tx, "5").await;
    f.correct(&mut tx, line, (None, None, Some(other), None))
        .await
        .unwrap();
    assert_eq!(on_hand_at(&mut tx, f.p, f.l).await, None);
    assert_eq!(on_hand_at(&mut tx, f.p, other).await, Some(dec("5")));
    f.correct(&mut tx, line, (Some("3".to_owned()), None, Some(f.l), None))
        .await
        .unwrap();
    assert_eq!(on_hand_at(&mut tx, f.p, f.l).await, Some(dec("3")));
    assert_eq!(on_hand_at(&mut tx, f.p, other).await, None);
    let seqs: Vec<i32> = tx
        .query(
            "SELECT seq FROM stock_move_line_correction WHERE move_line_id = $1 ORDER BY seq",
            &[&line],
        )
        .await
        .unwrap()
        .iter()
        .map(|r| r.get(0))
        .collect();
    assert_eq!(seqs, vec![1, 2]);
}

#[tokio::test]
async fn a_lot_correction_moves_the_stock_to_the_other_lot() {
    let f = fixture().await;
    let mut tx = f.h.begin().await.unwrap();
    let env = f.env(&tx);
    let tmpl = env
        .records("product.template")
        .unwrap()
        .create(
            &mut tx,
            vec![
                RawVals::new()
                    .set_cell("name", text("Lot product"))
                    .set_cell("is_storable", Cell::Bool(true))
                    .set_cell("tracking", text("lot")),
            ],
        )
        .await
        .unwrap()
        .ids()[0];
    let prod: i64 = tx
        .query(
            "SELECT id FROM product_product WHERE product_tmpl_id = $1",
            &[&tmpl],
        )
        .await
        .unwrap()[0]
        .get(0);
    let mut lots = Vec::new();
    for name in ["LOT-A", "LOT-B"] {
        lots.push(
            create(
                &mut tx,
                "stock.lot",
                RawVals::new()
                    .set_cell("name", text(name))
                    .set_cell("product_id", Cell::Id(prod))
                    .set_cell("company_id", Cell::Id(f.company)),
            )
            .await,
        );
    }
    let picking = f.picking(&mut tx, f.receipt_type, f.vendor, f.l).await;
    let mv = f
        .move_in(&mut tx, Some(picking), prod, f.vendor, f.l, "6")
        .await;
    f.confirm_and_assign(&mut tx, picking).await;
    tx.execute(
        "UPDATE stock_move_line SET lot_id = $2 WHERE move_id = $1",
        &[&mv, &lots[0]],
    )
    .await
    .unwrap();
    f.validate(&mut tx, picking).await.unwrap();
    let line: i64 = tx
        .query("SELECT id FROM stock_move_line WHERE move_id = $1", &[&mv])
        .await
        .unwrap()[0]
        .get(0);
    f.correct(&mut tx, line, (None, None, None, Some(lots[1])))
        .await
        .unwrap();
    let held: Vec<(Option<i64>, Decimal)> = tx
        .query(
            "SELECT lot_id::int8, quantity FROM stock_quant WHERE product_id = $1",
            &[&prod],
        )
        .await
        .unwrap()
        .iter()
        .map(|r| (r.get(0), r.get(1)))
        .collect();
    assert_eq!(held, vec![(Some(lots[1]), dec("6"))]);
}

#[tokio::test]
async fn a_correction_that_changes_nothing_or_is_not_valid_is_refused_and_writes_nothing() {
    let f = fixture().await;
    let mut tx = f.h.begin().await.unwrap();
    let (_, line) = f.done_receipt(&mut tx, "5").await;
    let open = {
        let (picking, mv) = f.ready_receipt(&mut tx, "2").await;
        let _ = picking;
        tx.query("SELECT id FROM stock_move_line WHERE move_id = $1", &[&mv])
            .await
            .unwrap()[0]
            .get::<_, i64>(0)
    };
    for (id, change, needle) in [
        (line, NONE, "changes nothing"),
        (
            line,
            (Some("5".to_owned()), Some(f.vendor), Some(f.l), None),
            "changes nothing",
        ),
        (line, (Some("0".to_owned()), None, None, None), "above zero"),
        (
            line,
            (Some("-1".to_owned()), None, None, None),
            "above zero",
        ),
        (line, (None, None, Some(f.vendor), None), "same"),
        (line, (None, None, None, Some(1)), "not tracked by lot"),
        (
            open,
            (Some("1".to_owned()), None, None, None),
            "done move line",
        ),
    ] {
        let error = f.correct(&mut tx, id, change).await.unwrap_err();
        user_error(&error, needle);
    }
    assert_eq!(f.quant(&mut tx, f.p).await, Some((dec("5"), dec("0"))));
    let (rows, seq): (i64, i32) = {
        let r = tx
            .query(
                "SELECT (SELECT count(*) FROM stock_move_line_correction), correction_seq \
                 FROM stock_move_line WHERE id = $1",
                &[&line],
            )
            .await
            .unwrap();
        (r[0].get(0), r[0].get(1))
    };
    assert_eq!((rows, seq), (0, 0));
}

#[tokio::test]
async fn a_correction_that_drives_stock_below_zero_is_refused_where_that_is_forbidden() {
    let f = fixture().await;
    let mut tx = f.h.begin().await.unwrap();
    let (_, line) = f.done_receipt(&mut tx, "5").await;
    let (delivery, _) = f.ready_delivery(&mut tx, f.p, "5").await;
    f.validate(&mut tx, delivery).await.unwrap();
    tx.execute(
        "UPDATE stock_location_policy SET forbid_negative = true WHERE location_id = $1",
        &[&f.l],
    )
    .await
    .unwrap();
    let error = f
        .correct(&mut tx, line, (Some("3".to_owned()), None, None, None))
        .await
        .unwrap_err();
    assert!(
        error.to_string().to_lowercase().contains("negative"),
        "{error}"
    );
    let seq: i32 = tx
        .query(
            "SELECT correction_seq FROM stock_move_line WHERE id = $1",
            &[&line],
        )
        .await
        .unwrap()[0]
        .get(0);
    assert_eq!(seq, 0);
}

#[tokio::test]
async fn a_move_that_was_returned_cannot_be_corrected() {
    let f = fixture().await;
    let mut tx = f.h.begin().await.unwrap();
    let (mv, line) = f.done_receipt(&mut tx, "5").await;
    let env = f.env(&tx);
    env.records("stock.move")
        .unwrap()
        .create(
            &mut tx,
            vec![
                RawVals::new()
                    .set_cell("company_id", Cell::Id(f.company))
                    .set_cell("product_id", Cell::Id(f.p))
                    .set_cell("location_id", Cell::Id(f.l))
                    .set_cell("location_dest_id", Cell::Id(f.vendor))
                    .set_cell("product_uom_qty", Cell::Decimal(dec("1")))
                    .set_cell("origin_returned_move_id", Cell::Id(mv)),
            ],
        )
        .await
        .unwrap();
    let error = f
        .correct(&mut tx, line, (Some("4".to_owned()), None, None, None))
        .await
        .unwrap_err();
    user_error(&error, "was returned");
}

#[tokio::test]
async fn only_a_correction_can_change_what_a_done_line_moved() {
    let f = fixture().await;
    let mut tx = f.h.begin().await.unwrap();
    let (mv, line) = f.done_receipt(&mut tx, "5").await;
    for (sql, id) in [
        (
            "UPDATE stock_move_line SET quantity = 4, quantity_product_uom = 4 WHERE id = $1",
            line,
        ),
        (
            "UPDATE stock_move_line SET location_dest_id = location_id WHERE id = $1",
            line,
        ),
        (
            "UPDATE stock_move SET quantity = 4, quantity_product_uom = 4 WHERE id = $1",
            mv,
        ),
        // the next correction number alone is not enough: the row must exist
        (
            "UPDATE stock_move_line SET quantity = 4, quantity_product_uom = 4, correction_seq = 1 WHERE id = $1",
            line,
        ),
    ] {
        let error = tx
            .savepoint(async |tx| tx.execute(sql, &[&id]).await)
            .await
            .unwrap_err();
        fixed(&error);
    }
}
