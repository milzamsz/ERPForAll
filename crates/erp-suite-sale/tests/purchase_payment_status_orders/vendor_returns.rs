// SPDX-License-Identifier: MIT OR Apache-2.0
//! A vendor credit and its physical return must not leave another bill outstanding.

use super::*;
use erp_orm::Records;

pub(super) async fn open(
    tx: &mut Transaction,
    document: &Records,
    method: &'static str,
    model: &str,
) -> Records {
    let id = match document.call::<(), Value>(tx, method, ()).await.unwrap() {
        Value::Json(action) => action["res_id"].as_i64().unwrap(),
        Value::Map(action) => match action["res_id"] {
            Value::Int(id) => id,
            _ => panic!("missing id in {method}"),
        },
        _ => panic!("expected a window action from {method}"),
    };
    document.env().records(model).unwrap().browse([id]).unwrap()
}

async fn quantities(tx: &mut Transaction, line: &Records, expected: [i32; 3]) {
    for (field, value) in ["qty_received", "qty_invoiced", "qty_to_invoice"]
        .into_iter()
        .zip(expected)
    {
        assert_eq!(
            line.cell(tx, field).await.unwrap(),
            Cell::Decimal(Decimal::from(value)),
            "{field}"
        );
    }
}

#[test]
fn completed_returns_reduce_receipts_before_billing_and_after_a_vendor_credit() {
    run(async {
        let (db, _) = installed().await;
        let system = system_for_pool(db.pool().clone());
        let installed = system
            .button_immediate_install(
                &system.system_env(Context::new()),
                &[ModuleName::new("purchase_stock").unwrap()],
            )
            .await
            .unwrap();
        assert!(installed.post_commit.is_clean());
        let mut tx = erp_testkit::begin_audited_fixture(&installed.orm, SUPERUSER_ID)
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
        let unit = xmlid(&mut tx, "uom", "product_uom_unit").await;
        let product = create(
            &mut tx,
            company,
            "product.product",
            RawVals::new()
                .set_cell("name", text("Bolts"))
                .set_cell("is_storable", Cell::Bool(true))
                .set_cell("purchase_method", text("receive"))
                .set_cell("uom_id", Cell::Id(unit)),
        )
        .await;
        let env = tx.env().with_company(company).unwrap();
        for billed in [false, true] {
            let item = RawVals::new()
                .set_cell("product_id", Cell::Id(product))
                .set_cell("name", text("Bolts"))
                .set_cell("product_qty", Cell::Decimal(Decimal::TEN))
                .set_cell("price_unit", Cell::Decimal(Decimal::from(100)));
            let order = env
                .records("purchase.order")
                .unwrap()
                .create(
                    &mut tx,
                    vec![
                        RawVals::new()
                            .set_cell("partner_id", Cell::Id(vendor))
                            .set_commands("order_line", [Command::create(item)]),
                    ],
                )
                .await
                .unwrap();
            order
                .call::<(), ()>(&mut tx, "button_confirm", ())
                .await
                .unwrap();
            let line = order.related(&mut tx, "order_line").await.unwrap();
            let receipt = order.related(&mut tx, "direct_receipt_id").await.unwrap();
            receipt
                .call::<(), ()>(&mut tx, "button_validate", ())
                .await
                .unwrap();
            quantities(&mut tx, &line, [10, 0, 10]).await;
            let bill = if billed {
                let bill = open(&mut tx, &order, "action_create_vendor_bill", "account.move").await;
                bill.call::<(), ()>(&mut tx, "action_post", ())
                    .await
                    .unwrap();
                Some(bill)
            } else {
                None
            };

            let returned = open(&mut tx, &receipt, "action_return", "stock.picking").await;
            let two = Cell::Decimal(Decimal::from(2));
            returned
                .related(&mut tx, "move_ids")
                .await
                .unwrap()
                .write(
                    &mut tx,
                    RawVals::new().set_cell("product_uom_qty", two.clone()),
                )
                .await
                .unwrap();
            returned
                .call::<(), ()>(&mut tx, "action_assign", ())
                .await
                .unwrap();
            quantities(
                &mut tx,
                &line,
                if billed { [10, 10, 0] } else { [10, 0, 10] },
            )
            .await;
            returned
                .call::<(), ()>(&mut tx, "button_validate", ())
                .await
                .unwrap();
            if let Some(bill) = bill {
                quantities(&mut tx, &line, [8, 10, -2]).await;
                let owed = order.clone();
                let refused = tx
                    .savepoint(async move |tx| {
                        owed.call::<(), Value>(tx, "action_bill_remaining", ())
                            .await
                    })
                    .await
                    .unwrap_err();
                assert!(
                    refused.message().contains("choose Credit Note"),
                    "{refused}"
                );
                let credit = open(&mut tx, &bill, "action_reverse", "account.move").await;
                credit
                    .related(&mut tx, "invoice_line_ids")
                    .await
                    .unwrap()
                    .write(&mut tx, RawVals::new().set_cell("quantity", two))
                    .await
                    .unwrap();
                credit
                    .call::<(), ()>(&mut tx, "action_post", ())
                    .await
                    .unwrap();
                quantities(&mut tx, &line, [8, 8, 0]).await;
                assert_eq!(
                    order.cell(&mut tx, "invoice_status").await.unwrap(),
                    text("invoiced")
                );
                let reopened =
                    open(&mut tx, &order, "action_create_vendor_bill", "account.move").await;
                assert_eq!(reopened.ids(), bill.ids());
            } else {
                quantities(&mut tx, &line, [8, 0, 8]).await;
                let bill = open(&mut tx, &order, "action_create_vendor_bill", "account.move").await;
                quantities(&mut tx, &line, [8, 8, 0]).await;
                assert_eq!(
                    bill.related(&mut tx, "invoice_line_ids")
                        .await
                        .unwrap()
                        .cell(&mut tx, "quantity")
                        .await
                        .unwrap(),
                    Cell::Decimal(Decimal::from(8))
                );
            }
        }
    });
}
