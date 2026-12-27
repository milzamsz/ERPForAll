// SPDX-License-Identifier: MIT OR Apache-2.0
//! The same non-recoverable tax from purchase order to inventory clearing and credit.
use super::*;

async fn purchase_tax(tx: &mut Transaction, b: &Buyer, capitalize: bool) -> Records {
    let country = xid(tx, "base", "id").await;
    let group = create(
        tx,
        "account.tax.group",
        RawVals::new()
            .set_cell("name", text("Purchase tax"))
            .set_cell("country_id", Cell::Id(country))
            .set_cell("company_id", Cell::Id(b.f.company)),
    )
    .await;
    let mut vals = RawVals::new()
        .set_cell("name", text("Purchase 11%"))
        .set_cell("amount_type", text("percent"))
        .set_cell("amount", Cell::Decimal(11.into()))
        .set_cell("type_tax_use", text("purchase"))
        .set_cell("country_id", Cell::Id(country))
        .set_cell("tax_group_id", Cell::Id(group.int().unwrap()))
        .set_cell("company_id", Cell::Id(b.f.company));
    if capitalize {
        vals = vals.set_cell("capitalize_stock_tax", Cell::Bool(true));
    }
    let tax = create(tx, "account.tax", vals).await;
    tx.env()
        .records("product.product")
        .unwrap()
        .browse([b.f.item])
        .unwrap()
        .write(
            tx,
            RawVals::new().set_commands(
                "supplier_taxes_id",
                [Command::Set(vec![
                    RecId::from_real(tax.int().unwrap()).unwrap(),
                ])],
            ),
        )
        .await
        .unwrap();
    tax
}

async fn tax_accounts(tx: &mut Transaction, tax: &Records, account: i64) {
    for line in tax
        .related(tx, "repartition_line_ids")
        .await
        .unwrap()
        .iter()
    {
        if line.cell(tx, "repartition_type").await.unwrap() == text("tax") {
            line.write(tx, RawVals::new().set_cell("account_id", Cell::Id(account)))
                .await
                .unwrap();
        }
    }
}

#[test]
fn non_recoverable_tax_follows_goods_to_stock_and_back_but_leaves_services_in_expense() {
    run(|| async {
        let (_db, b, mut tx) = Buyer::setup().await;
        let tax = purchase_tax(&mut tx, &b, true).await;
        let (order, receipt) = b.order(&mut tx, 8).await;
        receipt
            .call::<_, ()>(&mut tx, "button_validate", ())
            .await
            .unwrap();
        assert_eq!(posted(&mut tx, b.stock).await, whole(888_000));
        assert_eq!(posted(&mut tx, b.clearing).await, whole(-888_000));
        // A pending bill must use the setting that the receipt used.
        let err = tx
            .savepoint(async |tx| {
                tax.write(
                    tx,
                    RawVals::new().set_cell("capitalize_stock_tax", Cell::Bool(false)),
                )
                .await
            })
            .await
            .unwrap_err()
            .to_string();
        assert!(err.contains("tax in use"), "{err}");

        let service = create(
            &mut tx,
            "product.product",
            RawVals::new()
                .set_cell("name", text("Handling"))
                .set_cell("type", text("service"))
                .set_cell("purchase_method", text("purchase")),
        )
        .await;
        // The order line and service share both tax and expense account.
        let bill = b
            .bill_with_service(
                &mut tx,
                &order,
                service.int().unwrap(),
                b.expense,
                tax.int().unwrap(),
                false,
            )
            .await;
        // Retrying after a lost reply must not clear the same tax twice.
        let retry = tx
            .savepoint(async |tx| bill.call::<_, ()>(tx, "action_post", ()).await)
            .await;
        assert!(retry.is_err());
        b.balances(
            &mut tx,
            [
                ("stock", b.stock, 888_000),
                ("goods received", b.clearing, 0),
                ("only the service and its tax", b.expense, 111_000),
                ("cost of sales", b.cost, 0),
            ],
        )
        .await;
        let hint = b.settled(&mut tx, &bill).await;
        assert!(!hint.contains("landed cost"), "{hint}");

        b.give_back(&mut tx, &receipt, 4).await;
        b.credit_only(&mut tx, &bill, &[(b.f.item, 4)]).await;
        b.balances(
            &mut tx,
            [
                ("stock", b.stock, 444_000),
                ("goods received", b.clearing, 0),
                ("only the service and its tax", b.expense, 111_000),
                ("cost of sales", b.cost, 0),
            ],
        )
        .await;
        b.deliver(&mut tx, &receipt).await;
        assert_eq!(posted(&mut tx, b.stock).await, whole(333_000));
        assert_eq!(posted(&mut tx, b.cost).await, whole(111_000));
    });
}

#[test]
fn a_price_correction_includes_the_difference_in_inventory_tax_exactly_once() {
    run(|| async {
        let (_db, b, mut tx) = Buyer::setup().await;
        let tax = purchase_tax(&mut tx, &b, true).await;
        tax_accounts(&mut tx, &tax, b.expense).await;
        let (order, receipt) = b.order(&mut tx, 2).await;
        receipt
            .call::<_, ()>(&mut tx, "button_validate", ())
            .await
            .unwrap();
        let bill = b.bill(&mut tx, &order, 110_000).await;
        b.balances(
            &mut tx,
            [
                ("receipt", b.stock, 222_000),
                ("price and tax difference", b.clearing, 22_200),
                ("tax expense", b.expense, 0),
                ("cost of sales", b.cost, 0),
            ],
        )
        .await;
        let request = b.review(&mut tx, &bill).await;
        b.approve(&mut tx, &request).await;
        b.balances(
            &mut tx,
            [
                ("stock", b.stock, 244_200),
                ("goods received", b.clearing, 0),
                ("tax expense", b.expense, 0),
                ("cost of sales", b.cost, 0),
            ],
        )
        .await;
        let hint = b.settled(&mut tx, &bill).await;
        assert!(!hint.contains("landed cost"), "{hint}");
    });
}

#[test]
fn recoverable_tax_keeps_its_own_account_and_cannot_enter_inventory() {
    run(|| async {
        let (_db, b, mut tx) = Buyer::setup().await;
        let tax = purchase_tax(&mut tx, &b, false).await;
        let input = account(&mut tx, b.f.company, "130009", "asset_current").await;
        tax_accounts(&mut tx, &tax, input).await;
        let err = tx
            .savepoint(async |tx| {
                tax.write(
                    tx,
                    RawVals::new().set_cell("capitalize_stock_tax", Cell::Bool(true)),
                )
                .await
            })
            .await
            .unwrap_err()
            .to_string();
        assert!(err.contains("fully non-recoverable"), "{err}");
        let (order, receipt) = b.order(&mut tx, 8).await;
        receipt
            .call::<_, ()>(&mut tx, "button_validate", ())
            .await
            .unwrap();
        b.bill(&mut tx, &order, UNIT_PRICE).await;
        b.balances(
            &mut tx,
            [
                ("stock", b.stock, 800_000),
                ("goods received", b.clearing, 0),
                ("recoverable tax", input, 88_000),
                ("tax expense", b.expense, 0),
            ],
        )
        .await;
    });
}

#[test]
fn an_included_tax_and_a_recoverable_tax_keep_separate_bases_through_partial_returns() {
    run(|| async {
        let (_db, b, mut tx) = Buyer::setup().await;
        let included = purchase_tax(&mut tx, &b, true).await;
        included
            .write(
                &mut tx,
                RawVals::new()
                    .set_cell("price_include_override", text("tax_included"))
                    .set_cell("include_base_amount", Cell::Bool(true)),
            )
            .await
            .unwrap();
        // The price includes the 11% inventory tax. The second tax is 5% of
        // the same net price, with a separate input tax account.
        let group = included.cell(&mut tx, "tax_group_id").await.unwrap();
        let country = included.cell(&mut tx, "country_id").await.unwrap();
        let recoverable = create(
            &mut tx,
            "account.tax",
            RawVals::new()
                .set_cell("name", text("Recoverable 5%"))
                .set_cell("type_tax_use", text("purchase"))
                .set_cell("amount", Cell::Decimal(5.into()))
                .set_cell("sequence", Cell::Int(2))
                .set_cell("price_include_override", text("tax_excluded"))
                .set_cell("is_base_affected", Cell::Bool(false))
                .set_cell("country_id", country)
                .set_cell("tax_group_id", group)
                .set_cell("company_id", Cell::Id(b.f.company)),
        )
        .await;
        let input = account(&mut tx, b.f.company, "130009", "asset_current").await;
        tax_accounts(&mut tx, &recoverable, input).await;
        tx.env()
            .records("product.product")
            .unwrap()
            .browse([b.f.item])
            .unwrap()
            .write(
                &mut tx,
                RawVals::new().set_commands(
                    "supplier_taxes_id",
                    [Command::link(
                        RecId::from_real(recoverable.int().unwrap()).unwrap(),
                    )],
                ),
            )
            .await
            .unwrap();

        let (order, receipt) = b.f.buy(&mut tx, 8, 111_000, RawVals::new()).await;
        let line = order.related(&mut tx, "order_line").await.unwrap();
        for (name, expected) in [
            ("price_subtotal", 800_000),
            ("price_tax", 128_000),
            ("price_inventory_tax", 88_000),
            ("price_total", 928_000),
        ] {
            assert_eq!(
                line.cell(&mut tx, name).await.unwrap(),
                Cell::Decimal(whole(expected)),
                "{name}"
            );
        }
        refused(
            &mut tx,
            &line,
            RawVals::new().set_cell("price_inventory_tax", Cell::Decimal(whole(128_000))),
        )
        .await;
        let rest = b.receive(&mut tx, &receipt, 3).await;
        assert_eq!(b.last_receipt(&mut tx).await, whole(333_000));
        rest.call::<_, ()>(&mut tx, "button_validate", ())
            .await
            .unwrap();
        assert_eq!(b.last_receipt(&mut tx).await, whole(555_000));
        let bill = b.bill(&mut tx, &order, 111_000).await;
        b.balances(
            &mut tx,
            [
                ("stock", b.stock, 888_000),
                ("goods received", b.clearing, 0),
                ("recoverable tax", input, 40_000),
                ("tax expense", b.expense, 0),
            ],
        )
        .await;
        b.give_back(&mut tx, &receipt, 2).await;
        b.credit(&mut tx, &bill, 2, 111_000).await;
        b.balances(
            &mut tx,
            [
                ("stock", b.stock, 666_000),
                ("goods received", b.clearing, 0),
                ("recoverable tax", input, 30_000),
                ("tax expense", b.expense, 0),
            ],
        )
        .await;
        // Both the company accrual and the purchase-currency evidence
        // retain the tax assigned to the stock, including its return sign.
        let row = &tx
            .query(
                "SELECT source_value, transaction_amount FROM stock_cost_distribution
             WHERE company_id=$1 AND book_id=$2 AND purchase_line_id=$3 AND event='vendor_return'",
                &[&b.f.company, &b.f.book, &line.int().unwrap()],
            )
            .await
            .unwrap()[0];
        assert_eq!(row.get::<_, Decimal>(0), whole(-222_000));
        assert_eq!(row.get::<_, Decimal>(1), whole(-222_000));
        b.settled(&mut tx, &bill).await;
    });
}

#[test]
fn upgrading_an_open_order_keeps_its_unmarked_tax_in_expense() {
    run(|| async {
        let (_db, b, mut tx) = Buyer::setup().await;
        let tax = purchase_tax(&mut tx, &b, false).await;
        let (order, receipt) = b.order(&mut tx, 8).await;
        let line = order.related(&mut tx, "order_line").await.unwrap();
        // On an existing database the two optional columns start out NULL.
        tx.flush().await.unwrap();
        tx.execute(
            "UPDATE account_tax SET capitalize_stock_tax=NULL WHERE id=$1",
            &[&tax.int().unwrap()],
        )
        .await
        .unwrap();
        tx.execute(
            "UPDATE purchase_order_line SET price_inventory_tax=NULL WHERE id=$1",
            &[&line.int().unwrap()],
        )
        .await
        .unwrap();
        tx.invalidate_model("account.tax", Some(&["capitalize_stock_tax"]))
            .await
            .unwrap();
        tx.invalidate_model("purchase.order.line", Some(&["price_inventory_tax"]))
            .await
            .unwrap();
        refused(
            &mut tx,
            &tax,
            RawVals::new().set_cell("capitalize_stock_tax", Cell::Bool(true)),
        )
        .await;
        receipt
            .call::<_, ()>(&mut tx, "button_validate", ())
            .await
            .unwrap();
        let bill = b.bill(&mut tx, &order, UNIT_PRICE).await;
        b.balances(
            &mut tx,
            [
                ("stock", b.stock, 800_000),
                ("goods received", b.clearing, 0),
                ("tax expense", b.expense, 88_000),
                ("cost of sales", b.cost, 0),
            ],
        )
        .await;
        let hint = b.settled(&mut tx, &bill).await;
        assert!(hint.contains("landed cost"), "{hint}");
    });
}
