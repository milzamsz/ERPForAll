// SPDX-License-Identifier: MIT OR Apache-2.0
//! Both serial pickers search before applying the result limit.
use super::*;
use erp_sdk::web::{Spec, WebNameSearch};

async fn choices(
    f: &Fixture,
    tx: &mut Transaction,
    picking: i64,
    location: i64,
    limit: u64,
) -> Vec<i64> {
    f.env(tx)
        .with_context([
            ("default_company_id", Value::Int(f.company)),
            ("default_picking_id", Value::Int(picking)),
            ("lot_source_id", Value::Int(location)),
        ])
        .records("stock.lot")
        .unwrap()
        .web_name_search(
            tx,
            WebNameSearch {
                name: String::new(),
                specification: Spec::new().field("display_name"),
                domain: Domain::field("product_id").unwrap().eq(f.p),
                operator: Operator::ILike,
                limit: Some(limit),
            },
        )
        .await
        .unwrap()
        .iter()
        .map(|row| match row.dict().unwrap().get("id").unwrap() {
            Value::Int(id) => id,
            _ => panic!("missing lot id"),
        })
        .collect()
}

#[tokio::test]
async fn serial_picker_excludes_delivered_and_reserved_elsewhere_before_limiting_results() {
    let f = fixture().await;
    let serials = serial_availability::receive_serials(&f, &["SN-1", "SN-2", "SN-3"]).await;
    let mut tx = f.h.begin().await.unwrap();
    let (first, mv) = f.delivery(&mut tx, f.p, "1").await;
    f.add_lines(
        &mut tx,
        vec![line(mv, "1").set_cell("lot_id", Cell::Id(serials[0]))],
    )
    .await
    .unwrap();
    f.validate(&mut tx, first).await.unwrap();
    tx.commit().await.unwrap();

    let mut tx = f.h.begin().await.unwrap();
    let (second, mv) = f.delivery(&mut tx, f.p, "1").await;
    f.add_lines(
        &mut tx,
        vec![line(mv, "1").set_cell("lot_id", Cell::Id(serials[1]))],
    )
    .await
    .unwrap();
    let (third, _) = f.delivery(&mut tx, f.p, "1").await;
    assert_eq!(choices(&f, &mut tx, third, f.l, 1).await, [serials[2]]);
    assert_eq!(choices(&f, &mut tx, second, f.l, 80).await, serials[1..]);
    let empty_bin = location(&mut tx, "Empty bin", "internal").await;
    assert!(choices(&f, &mut tx, second, empty_bin, 80).await.is_empty());
    for external in [f.vendor, f.customer] {
        assert_eq!(choices(&f, &mut tx, third, external, 80).await, serials);
    }
}
