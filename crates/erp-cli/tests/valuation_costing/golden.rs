// SPDX-License-Identifier: MIT OR Apache-2.0
//! The worked example of the inventory journal plan (receive 10 for 1,000,000, bill 8, ship 4,
//! return 1) once per supported costing method: matrix cells M03 (receipt), M05 (delivery) and
//! M08 (customer return). With one purchase price every method gives the same figures; the
//! method that is exercised is the one the posting rule resolves for the product.

use super::*;

fn sorted(mut lines: Vec<(i64, Decimal)>) -> Vec<(i64, Decimal)> {
    lines.sort_by_key(|line| line.0);
    lines
}

async fn example(product: fn(&Prods) -> i64, label: &str) {
    let w = setup(Opts::STANDARD).await;
    let item = product(&w.p);
    let mut tx = su(&w).await;

    // receive 10 for 1,000,000: inventory against goods received not invoiced
    let (order, _) = receive(&mut tx, &w, item, "10", "100000").await;
    assert_eq!(
        sorted(entry_of(&mut tx, item, "receipt").await),
        sorted(vec![(w.asset, dec("1000000")), (w.grni, dec("-1000000"))]),
        "{label}: receipt journal"
    );
    assert_eq!(
        pool(&mut tx, item).await,
        (dec("10"), dec("1000000")),
        "{label}"
    );
    assert_eq!(gl(&mut tx, w.asset).await, dec("1000000"), "{label}");

    // bill 8 of the 10: the clearing account keeps the 2 unbilled units as an open item
    bill(&mut tx, &w, order, "8").await;
    assert_eq!(
        gl(&mut tx, w.grni).await,
        dec("-200000"),
        "{label}: GRNI after the bill"
    );

    // ship 4: cost of goods sold at the cost of the units that leave
    ship(&mut tx, &w, item, "4").await;
    assert_eq!(
        sorted(entry_of(&mut tx, item, "delivery").await),
        sorted(vec![(w.asset, dec("-400000")), (w.cogs, dec("400000"))]),
        "{label}: delivery journal"
    );
    assert_eq!(
        gl(&mut tx, w.asset).await,
        dec("600000"),
        "{label}: asset after shipping"
    );
    assert_eq!(
        pool(&mut tx, item).await,
        (dec("6"), dec("600000")),
        "{label}"
    );

    // the customer sends one unit back: it re-enters at the cost it left with
    let deliveries = tx
        .query(
            "SELECT p.id FROM stock_picking p JOIN stock_picking_type t ON t.id=p.picking_type_id \
             WHERE t.code='outgoing' AND p.state='done' ORDER BY p.id DESC LIMIT 1",
            &[],
        )
        .await
        .unwrap();
    let delivery: i64 = deliveries[0].get(0);
    return_some(&mut tx, delivery, "1").await;
    assert_eq!(
        sorted(entry_of(&mut tx, item, "customer_return").await),
        sorted(vec![(w.asset, dec("100000")), (w.cogs, dec("-100000"))]),
        "{label}: return journal"
    );
    assert_eq!(
        gl(&mut tx, w.asset).await,
        dec("700000"),
        "{label}: asset after the return"
    );
    assert_eq!(
        gl(&mut tx, w.cogs).await,
        dec("300000"),
        "{label}: cost of goods sold"
    );
    assert_eq!(
        gl(&mut tx, w.grni).await,
        dec("-200000"),
        "{label}: open GRNI is unchanged"
    );
    assert_eq!(
        pool(&mut tx, item).await,
        (dec("7"), dec("700000")),
        "{label}"
    );
    assert_eq!(
        unbalanced_entries(&mut tx).await,
        0,
        "{label}: every entry balances"
    );
    tx.commit().await.unwrap();
    drop(tx);
    w.db.cleanup().await.unwrap();
}

#[test]
fn moving_average_worked_example() {
    run(|| example(|p| p.avg, "average"));
}

#[test]
fn fifo_worked_example() {
    run(|| example(|p| p.fifo, "fifo"));
}

#[test]
fn standard_cost_worked_example() {
    run(|| example(|p| p.std, "standard"));
}

#[test]
fn periodic_average_worked_example_before_close() {
    run(|| example(|p| p.per, "periodic_average"));
}
