// SPDX-License-Identifier: MIT OR Apache-2.0
//! Changes of a product that already has stock or transfers: inventory tracking and the main unit.
use super::*;

async fn write_template(
    f: &Fixture,
    tx: &mut Transaction,
    product: i64,
    field: &'static str,
    value: Cell,
) -> Result<()> {
    let template: i64 = tx
        .query(
            "SELECT product_tmpl_id::int8 FROM product_product WHERE id = $1",
            &[&product],
        )
        .await?[0]
        .get(0);
    f.write_as(
        tx,
        "product.template",
        &[template],
        RawVals::new().set_cell(field, value),
        false,
    )
    .await
}

#[tokio::test]
async fn inventory_tracking_changes_only_without_open_lines_and_stock() {
    let f = fixture().await;
    let mut tx = f.h.begin().await.unwrap();
    let storable = |on| ("is_storable", Cell::Bool(on));

    // a delivery that opened while the product was not tracked reserved nothing
    let (delivery, _) = f.ready_delivery(&mut tx, f.consumable, "5").await;
    assert_eq!(f.quant_rows(&mut tx, f.consumable).await, 0);
    let (field, value) = storable(true);
    let error = write_template(&f, &mut tx, f.consumable, field, value.clone())
        .await
        .unwrap_err();
    user_error(&error, "C is on open transfers that did not reserve stock");
    f.call(&mut tx, delivery, "do_unreserve").await.unwrap();
    write_template(&f, &mut tx, f.consumable, field, value)
        .await
        .unwrap();
    f.stock(&mut tx, f.consumable, "20").await;
    f.call(&mut tx, delivery, "action_assign").await.unwrap();
    assert_eq!(
        f.quant(&mut tx, f.consumable).await,
        Some((dec("20"), dec("5")))
    );
    f.validate(&mut tx, delivery).await.unwrap();
    assert_eq!(
        f.quant(&mut tx, f.consumable).await,
        Some((dec("15"), Decimal::ZERO))
    );

    tx.commit().await.unwrap();
    let mut tx = f.h.begin().await.unwrap();
    // the other way: neither the option nor the product type may leave the reservation behind
    f.stock(&mut tx, f.p, "10").await;
    f.ready_delivery(&mut tx, f.p, "4").await;
    for (field, value) in [storable(false), ("type", text("service"))] {
        let error = write_template(&f, &mut tx, f.p, field, value)
            .await
            .unwrap_err();
        user_error(&error, "P has stock on hand or reserved");
        assert_eq!(f.quant(&mut tx, f.p).await, Some((dec("10"), dec("4"))));
    }
    // a product without stock may change both ways
    let unused = product(&mut tx, f.company, "Unused", true).await;
    for on in [false, true] {
        let (field, value) = storable(on);
        write_template(&f, &mut tx, unused, field, value)
            .await
            .unwrap();
    }
    tx.rollback().await.unwrap();
}

#[tokio::test]
async fn the_main_unit_stays_once_quantities_are_kept_in_it() {
    let f = fixture().await;
    let mut tx = f.h.begin().await.unwrap();
    let dozen = || Cell::Id(f.dozen);
    let unit_of = async |tx: &mut Transaction, product: i64| {
        f.env(tx)
            .records("product.product")
            .unwrap()
            .browse([product])
            .unwrap()
            .cell(tx, "uom_id")
            .await
            .unwrap()
    };

    f.stock(&mut tx, f.p, "120").await;
    let open = product(&mut tx, f.company, "Open", true).await;
    let (delivery, _) = f.delivery(&mut tx, open, "24").await;
    let ruled = product(&mut tx, f.company, "Ruled", true).await;
    let view = location(&mut tx, "Shop", "view").await;
    let warehouse = create(
        &mut tx,
        "stock.warehouse",
        RawVals::new()
            .set_cell("name", text("Shop"))
            .set_cell("code", text("SHOP"))
            .set_cell("company_id", Cell::Id(f.company))
            .set_cell("view_location_id", Cell::Id(view))
            .set_cell("lot_stock_id", Cell::Id(f.l)),
    )
    .await;
    create(
        &mut tx,
        "stock.warehouse.orderpoint",
        RawVals::new()
            .set_cell("name", text("RULE-1"))
            .set_cell("company_id", Cell::Id(f.company))
            .set_cell("warehouse_id", Cell::Id(warehouse))
            .set_cell("location_id", Cell::Id(f.l))
            .set_cell("product_id", Cell::Id(ruled)),
    )
    .await;
    for (product, needle) in [
        (f.p, "P already has stock or stock movements"),
        (open, "Open already has stock or stock movements"),
        (ruled, "Ruled has reordering rules"),
    ] {
        let error = write_template(&f, &mut tx, product, "uom_id", dozen())
            .await
            .unwrap_err();
        user_error(&error, needle);
        assert_eq!(unit_of(&mut tx, product).await, Cell::Id(f.unit));
    }
    assert_eq!(
        f.quant(&mut tx, f.p).await,
        Some((dec("120"), Decimal::ZERO))
    );

    // delivered to the last piece, the history still counts in the old unit
    let (last, _) = f.ready_delivery(&mut tx, f.p, "120").await;
    f.validate(&mut tx, last).await.unwrap();
    assert_eq!(f.quant(&mut tx, f.p).await, None);
    assert!(
        write_template(&f, &mut tx, f.p, "uom_id", dozen())
            .await
            .is_err()
    );
    // another name for the same quantity changes no number
    let piece = create(
        &mut tx,
        "uom.uom",
        RawVals::new()
            .set_cell("name", text("Pieces"))
            .set_cell("relative_factor", Cell::Decimal(Decimal::ONE))
            .set_cell("relative_uom_id", Cell::Id(f.unit)),
    )
    .await;
    write_template(&f, &mut tx, f.p, "uom_id", Cell::Id(piece))
        .await
        .unwrap();
    // a cancelled transfer keeps nothing in the old unit
    f.call(&mut tx, delivery, "action_cancel").await.unwrap();
    write_template(&f, &mut tx, open, "uom_id", dozen())
        .await
        .unwrap();
    assert_eq!(unit_of(&mut tx, open).await, dozen());
    tx.rollback().await.unwrap();
}
