// SPDX-License-Identifier: MIT OR Apache-2.0
//! The reduction floor of a purchase line that linked vendor credits lower: the ordered quantity
//! may fall to what was received or to the net billed quantity (bills less credit notes), and the
//! product and unit stay fixed while a linked bill is active, a fully credited one included.

use super::vendor_returns::open;
use super::*;
use erp_fields::ErrorKind;
use erp_orm::Records;

/// A storable bolt bought by its ordered quantity, so its bill can come before any receipt.
async fn bolt(tx: &mut Transaction, company: i64, name: &str) -> i64 {
    let unit = xmlid(tx, "uom", "product_uom_unit").await;
    create(
        tx,
        company,
        "product.product",
        RawVals::new()
            .set_cell("name", text(name))
            .set_cell("is_storable", Cell::Bool(true))
            .set_cell("purchase_method", text("purchase"))
            .set_cell("uom_id", Cell::Id(unit)),
    )
    .await
}

/// Ten of `product` at 100 from `vendor`, confirmed, with its one vendor bill posted.
async fn posted_bill(
    tx: &mut Transaction,
    company: i64,
    vendor: i64,
    product: i64,
) -> (Records, Records) {
    let item = RawVals::new()
        .set_cell("product_id", Cell::Id(product))
        .set_cell("name", text("Bolts"))
        .set_cell("product_qty", Cell::Decimal(Decimal::TEN))
        .set_cell("price_unit", Cell::Decimal(Decimal::from(100)));
    let env = tx.env().with_company(company).unwrap();
    let order = env
        .records("purchase.order")
        .unwrap()
        .create(
            tx,
            vec![
                RawVals::new()
                    .set_cell("partner_id", Cell::Id(vendor))
                    .set_commands("order_line", [Command::create(item)]),
            ],
        )
        .await
        .unwrap();
    order
        .call::<(), ()>(tx, "button_confirm", ())
        .await
        .unwrap();
    let bill = open(tx, &order, "action_create_vendor_bill", "account.move").await;
    bill.call::<(), ()>(tx, "action_post", ()).await.unwrap();
    (order, bill)
}

/// Posts a vendor credit note reversing `bill` for `quantity` of its goods, or for all of them.
async fn credit(tx: &mut Transaction, bill: &Records, quantity: Option<i32>) {
    let note = open(tx, bill, "action_reverse", "account.move").await;
    if let Some(quantity) = quantity {
        note.related(tx, "invoice_line_ids")
            .await
            .unwrap()
            .write(
                tx,
                RawVals::new().set_cell("quantity", Cell::Decimal(Decimal::from(quantity))),
            )
            .await
            .unwrap();
    }
    note.call::<(), ()>(tx, "action_post", ()).await.unwrap();
}

fn quantity(value: i32) -> RawVals {
    RawVals::new().set_cell("product_qty", Cell::Decimal(Decimal::from(value)))
}

#[test]
fn a_vendor_credit_lowers_the_reduction_floor_to_the_net_billed_quantity() {
    run(async {
        let (db, orm) = installed().await;
        let mut tx = erp_testkit::begin_audited_fixture(&orm, SUPERUSER_ID)
            .await
            .unwrap();
        let company = xmlid(&mut tx, "base", "main_company").await;
        books(&mut tx, company).await;
        let vendor = create(
            &mut tx,
            company,
            "res.partner",
            RawVals::new().set_cell("name", text("Contoh")),
        )
        .await;
        let product = bolt(&mut tx, company, "Bolts").await;
        let (order, bill) = posted_bill(&mut tx, company, vendor, product).await;
        credit(&mut tx, &bill, Some(2)).await;
        let line = order.related(&mut tx, "order_line").await.unwrap();
        // ten billed, two credited, nothing received: the net billed quantity is eight
        assert_eq!(
            line.cell(&mut tx, "qty_invoiced").await.unwrap(),
            Cell::Decimal(Decimal::from(8))
        );
        // below the net billed quantity: refused, naming the quantities the floor came from
        let refused = line.write(&mut tx, quantity(7)).await.unwrap_err();
        assert_eq!(refused.kind(), ErrorKind::UserError, "{refused:?}");
        assert!(
            refused
                .message()
                .contains("(7 asked, 0 received, 8 billed)"),
            "{refused}"
        );
        // at the net billed quantity: accepted
        line.write(&mut tx, quantity(8)).await.unwrap();
        assert_eq!(
            line.cell(&mut tx, "product_qty").await.unwrap(),
            Cell::Decimal(Decimal::from(8))
        );
        tx.rollback().await.unwrap();
        db.cleanup().await.unwrap();
    })
}

#[test]
fn a_fully_credited_line_keeps_its_product_and_unit_while_a_linked_bill_is_active() {
    run(async {
        let (db, orm) = installed().await;
        let mut tx = erp_testkit::begin_audited_fixture(&orm, SUPERUSER_ID)
            .await
            .unwrap();
        let company = xmlid(&mut tx, "base", "main_company").await;
        books(&mut tx, company).await;
        let vendor = create(
            &mut tx,
            company,
            "res.partner",
            RawVals::new().set_cell("name", text("Contoh")),
        )
        .await;
        let product = bolt(&mut tx, company, "Bolts").await;
        let (order, bill) = posted_bill(&mut tx, company, vendor, product).await;
        // the full reversal: ten billed, ten credited, so the net billed quantity is zero
        credit(&mut tx, &bill, None).await;
        let line = order.related(&mut tx, "order_line").await.unwrap();
        assert_eq!(
            line.cell(&mut tx, "qty_invoiced").await.unwrap(),
            Cell::Decimal(Decimal::from(0))
        );
        // the bills still link the line, so its product and unit cannot change
        let other = bolt(&mut tx, company, "Nuts").await;
        let refused = line
            .write(
                &mut tx,
                RawVals::new().set_cell("product_id", Cell::Id(other)),
            )
            .await
            .unwrap_err();
        assert_eq!(refused.kind(), ErrorKind::UserError, "{refused:?}");
        assert!(
            refused
                .message()
                .contains("its product and unit can no longer change"),
            "{refused}"
        );
        let dozen = xmlid(&mut tx, "uom", "product_uom_dozen").await;
        let refused = line
            .write(&mut tx, RawVals::new().set_cell("uom_id", Cell::Id(dozen)))
            .await
            .unwrap_err();
        assert_eq!(refused.kind(), ErrorKind::UserError, "{refused:?}");
        assert!(
            refused
                .message()
                .contains("its product and unit can no longer change"),
            "{refused}"
        );
        // nothing is billed any more, so the quantity may fall below the bills' old total
        line.write(&mut tx, quantity(1)).await.unwrap();
        tx.rollback().await.unwrap();
        db.cleanup().await.unwrap();
    })
}
