// SPDX-License-Identifier: MIT OR Apache-2.0
//! The receipt match of vendor bills beside a vendor credit. A draft or posted credit reversing a
//! bill of a purchase line subtracts its quantity from that line's bills, as the billed quantity
//! does. The bill that survives a credit still matches, a bill above the receipt is still flagged,
//! and a credit that leaves its line below zero flags review. A cancelled credit counts for
//! nothing, and a credit is never presented as a bill.

use super::vendor_returns::open;
use super::*;
use erp_orm::Records;

/// The purchase match on a database with the stock bridge and the match addon installed.
async fn with_purchase_match() -> (TestDb, Orm) {
    let (db, _) = installed().await;
    let system = system_for_pool(db.pool().clone());
    let added = system
        .button_immediate_install(
            &system.system_env(Context::new()),
            &[
                ModuleName::new("purchase_stock").unwrap(),
                ModuleName::new("purchase_three_way_match").unwrap(),
            ],
        )
        .await
        .unwrap();
    assert!(added.post_commit.is_clean());
    (db, added.orm)
}

/// A confirmed order of `quantity` bolts at 100, all of it received.
async fn received_order(tx: &mut Transaction, company: i64, vendor: i64, quantity: i32) -> Records {
    let unit = xmlid(tx, "uom", "product_uom_unit").await;
    let product = create(
        tx,
        company,
        "product.product",
        RawVals::new()
            .set_cell("name", text("Bolts"))
            .set_cell("is_storable", Cell::Bool(true))
            .set_cell("purchase_method", text("receive"))
            .set_cell("uom_id", Cell::Id(unit)),
    )
    .await;
    let id = create(
        tx,
        company,
        "purchase.order",
        RawVals::new()
            .set_cell("partner_id", Cell::Id(vendor))
            .set_cell("company_id", Cell::Id(company))
            .set_commands(
                "order_line",
                [Command::create(
                    RawVals::new()
                        .set_cell("product_id", Cell::Id(product))
                        .set_cell("name", text("Bolts"))
                        .set_cell("product_qty", Cell::Decimal(Decimal::from(quantity)))
                        .set_cell("price_unit", Cell::Decimal(Decimal::from(100))),
                )],
            ),
    )
    .await;
    let order = tx
        .env()
        .with_company(company)
        .unwrap()
        .records("purchase.order")
        .unwrap()
        .browse([id])
        .unwrap();
    order
        .call::<(), ()>(tx, "button_confirm", ())
        .await
        .unwrap();
    let receipt = order.related(tx, "direct_receipt_id").await.unwrap();
    receipt
        .call::<(), ()>(tx, "button_validate", ())
        .await
        .unwrap();
    let line = order.related(tx, "order_line").await.unwrap();
    assert_eq!(
        line.cell(tx, "qty_received").await.unwrap(),
        Cell::Decimal(Decimal::from(quantity))
    );
    order
}

async fn product_item(tx: &mut Transaction, bill: i64) -> i64 {
    tx.query(
        "SELECT id FROM account_move_line WHERE move_id=$1 AND display_type='product'",
        &[&bill],
    )
    .await
    .unwrap()[0]
        .get(0)
}

async fn set_quantity(tx: &mut Transaction, item: i64, quantity: i32) {
    tx.env()
        .records("account.move.line")
        .unwrap()
        .browse([item])
        .unwrap()
        .write(
            tx,
            RawVals::new().set_cell("quantity", Cell::Decimal(Decimal::from(quantity))),
        )
        .await
        .unwrap();
}

/// The first bill of the order, set to `quantity` and posted. Returns the bill and its item.
async fn posted_first_bill(tx: &mut Transaction, order: &Records, quantity: i32) -> (Records, i64) {
    let bill = open(tx, order, "action_create_vendor_bill", "account.move").await;
    let item = product_item(tx, bill.ids()[0]).await;
    set_quantity(tx, item, quantity).await;
    bill.call::<(), ()>(tx, "action_post", ()).await.unwrap();
    (bill, item)
}

async fn bill_status(tx: &mut Transaction, company: i64, bill: i64) -> Cell {
    tx.env()
        .with_company(company)
        .unwrap()
        .records("account.move")
        .unwrap()
        .browse([bill])
        .unwrap()
        .cell(tx, "purchase_match_status")
        .await
        .unwrap()
}

async fn item_status(tx: &mut Transaction, company: i64, item: i64) -> Cell {
    tx.env()
        .with_company(company)
        .unwrap()
        .records("account.move.line")
        .unwrap()
        .browse([item])
        .unwrap()
        .cell(tx, "purchase_match_status")
        .await
        .unwrap()
}

#[test]
fn a_linked_credit_subtracts_from_its_bill_and_an_overbilled_line_still_flags() {
    run(async {
        let (_db, orm) = with_purchase_match().await;
        let mut tx = erp_testkit::begin_audited_fixture(&orm, SUPERUSER_ID)
            .await
            .unwrap();
        let company = xmlid(&mut tx, "base", "main_company").await;
        books(&mut tx, company).await;
        let vendor = create(
            &mut tx,
            company,
            "res.partner",
            RawVals::new().set_cell("name", text("Credit match vendor")),
        )
        .await;
        let order = received_order(&mut tx, company, vendor, 8).await;

        // bills of 2 and 8 against 8 received: 10 billed, above the receipt until a credit
        let (first, a_item) = posted_first_bill(&mut tx, &order, 2).await;
        let a = first.ids()[0];
        let second = open(&mut tx, &order, "action_bill_remaining", "account.move").await;
        let b = second.ids()[0];
        let b_item = product_item(&mut tx, b).await;
        set_quantity(&mut tx, b_item, 8).await;
        assert_eq!(
            item_status(&mut tx, company, a_item).await,
            text("Billed above received quantity"),
            "before the credit"
        );
        assert_eq!(
            item_status(&mut tx, company, b_item).await,
            text("Billed above received quantity"),
            "before the credit"
        );

        // a draft credit of 2 reverses the posted bill: the net 2 + 8 - 2 = 8 matches the receipt
        let credit = open(&mut tx, &first, "action_reverse", "account.move").await;
        let c = credit.ids()[0];
        assert_eq!(
            item_status(&mut tx, company, a_item).await,
            text("Matched"),
            "the reversed bill, against a draft credit"
        );
        assert_eq!(
            item_status(&mut tx, company, b_item).await,
            text("Matched"),
            "the surviving bill, against a draft credit"
        );
        assert_eq!(bill_status(&mut tx, company, b).await, text("Matched"));

        // the posted credit subtracts the same way
        credit
            .call::<(), ()>(&mut tx, "action_post", ())
            .await
            .unwrap();
        assert_eq!(
            item_status(&mut tx, company, a_item).await,
            text("Matched"),
            "the reversed bill, against a posted credit"
        );
        assert_eq!(
            item_status(&mut tx, company, b_item).await,
            text("Matched"),
            "the surviving bill, against a posted credit"
        );
        assert_eq!(bill_status(&mut tx, company, a).await, text("Matched"));

        // the credit is not a bill: it carries no purchase match of its own
        assert_eq!(bill_status(&mut tx, company, c).await, Cell::Null);
        let c_item = product_item(&mut tx, c).await;
        assert_eq!(item_status(&mut tx, company, c_item).await, Cell::Null);

        // raising the surviving bill to 9 leaves the net 2 + 9 - 2 = 9 above the receipt of 8
        set_quantity(&mut tx, b_item, 9).await;
        assert_eq!(
            item_status(&mut tx, company, a_item).await,
            text("Billed above received quantity")
        );
        assert_eq!(
            item_status(&mut tx, company, b_item).await,
            text("Billed above received quantity")
        );
        assert_eq!(
            bill_status(&mut tx, company, b).await,
            text("Review purchase items")
        );
    });
}

#[test]
fn a_cancelled_credit_counts_for_nothing() {
    run(async {
        let (_db, orm) = with_purchase_match().await;
        let mut tx = erp_testkit::begin_audited_fixture(&orm, SUPERUSER_ID)
            .await
            .unwrap();
        let company = xmlid(&mut tx, "base", "main_company").await;
        books(&mut tx, company).await;
        let vendor = create(
            &mut tx,
            company,
            "res.partner",
            RawVals::new().set_cell("name", text("Credit match vendor")),
        )
        .await;
        let order = received_order(&mut tx, company, vendor, 8).await;

        let (first, a_item) = posted_first_bill(&mut tx, &order, 2).await;
        let second = open(&mut tx, &order, "action_bill_remaining", "account.move").await;
        let b_item = product_item(&mut tx, second.ids()[0]).await;
        set_quantity(&mut tx, b_item, 8).await;
        let credit = open(&mut tx, &first, "action_reverse", "account.move").await;
        // read every status the transitions below change, so a stale value would show
        assert_eq!(
            item_status(&mut tx, company, a_item).await,
            text("Matched"),
            "a draft credit subtracts first"
        );
        assert_eq!(
            item_status(&mut tx, company, b_item).await,
            text("Matched"),
            "a draft credit subtracts first"
        );
        assert_eq!(
            bill_status(&mut tx, company, second.ids()[0]).await,
            text("Matched"),
            "a draft credit subtracts first"
        );

        // cancelled, the credit no longer subtracts: the net 2 + 8 = 10 is above the receipt
        credit
            .call::<(), ()>(&mut tx, "button_cancel", ())
            .await
            .unwrap();
        assert_eq!(
            item_status(&mut tx, company, a_item).await,
            text("Billed above received quantity"),
            "a cancelled credit"
        );
        assert_eq!(
            item_status(&mut tx, company, b_item).await,
            text("Billed above received quantity"),
            "a cancelled credit"
        );
        assert_eq!(
            bill_status(&mut tx, company, second.ids()[0]).await,
            text("Review purchase items"),
            "a cancelled credit"
        );

        // reset to draft, the credit subtracts again
        credit
            .call::<(), ()>(&mut tx, "button_draft", ())
            .await
            .unwrap();
        assert_eq!(
            item_status(&mut tx, company, a_item).await,
            text("Matched"),
            "a credit reset to draft"
        );
        assert_eq!(
            item_status(&mut tx, company, b_item).await,
            text("Matched"),
            "a credit reset to draft"
        );
        assert_eq!(
            bill_status(&mut tx, company, second.ids()[0]).await,
            text("Matched"),
            "a credit reset to draft"
        );
    });
}

#[test]
fn a_credit_larger_than_its_bill_flags_review() {
    run(async {
        let (_db, orm) = with_purchase_match().await;
        let mut tx = erp_testkit::begin_audited_fixture(&orm, SUPERUSER_ID)
            .await
            .unwrap();
        let company = xmlid(&mut tx, "base", "main_company").await;
        books(&mut tx, company).await;
        let vendor = create(
            &mut tx,
            company,
            "res.partner",
            RawVals::new().set_cell("name", text("Credit match vendor")),
        )
        .await;
        let order = received_order(&mut tx, company, vendor, 8).await;

        let (bill, item) = posted_first_bill(&mut tx, &order, 2).await;
        let credit = open(&mut tx, &bill, "action_reverse", "account.move").await;
        credit
            .related(&mut tx, "invoice_line_ids")
            .await
            .unwrap()
            .write(
                &mut tx,
                RawVals::new().set_cell("quantity", Cell::Decimal(Decimal::from(3))),
            )
            .await
            .unwrap();

        // a credit of 3 against a bill of 2 nets the line to -1
        assert_eq!(
            item_status(&mut tx, company, item).await,
            text("Review credit or negative quantity")
        );
        assert_eq!(
            bill_status(&mut tx, company, bill.ids()[0]).await,
            text("Review purchase items")
        );
    });
}

#[test]
fn linked_credit_price_and_discount_require_review_only_while_active() {
    run(async {
        let (_db, orm) = with_purchase_match().await;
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
        let order = received_order(&mut tx, company, vendor, 8).await;
        let (first, first_item) = posted_first_bill(&mut tx, &order, 2).await;
        let second = open(&mut tx, &order, "action_bill_remaining", "account.move").await;
        let second_id = second.ids()[0];
        let second_item = product_item(&mut tx, second_id).await;
        let credit = open(&mut tx, &first, "action_reverse", "account.move").await;
        let items = credit.related(&mut tx, "invoice_line_ids").await.unwrap();
        // The two bills total eight units, so the quantity fits with or without the credit.
        assert_eq!(
            bill_status(&mut tx, company, second_id).await,
            text("Matched")
        );
        for (price, discount) in [(99, 0), (100, 5)] {
            items
                .write(
                    &mut tx,
                    RawVals::new()
                        .set_cell("price_unit", Cell::Decimal(Decimal::from(price)))
                        .set_cell("discount", Cell::Decimal(Decimal::from(discount))),
                )
                .await
                .unwrap();
            for item in [first_item, second_item] {
                assert_eq!(
                    item_status(&mut tx, company, item).await,
                    text("Review price or discount")
                );
            }
            assert_eq!(
                bill_status(&mut tx, company, second_id).await,
                text("Review purchase items")
            );
            assert_eq!(
                bill_status(&mut tx, company, credit.ids()[0]).await,
                Cell::Null
            );
        }
        credit
            .call::<(), ()>(&mut tx, "button_cancel", ())
            .await
            .unwrap();
        assert_eq!(
            bill_status(&mut tx, company, second_id).await,
            text("Matched")
        );
        credit
            .call::<(), ()>(&mut tx, "button_draft", ())
            .await
            .unwrap();
        assert_eq!(
            item_status(&mut tx, company, second_item).await,
            text("Review price or discount")
        );
        items
            .write(
                &mut tx,
                RawVals::new().set_cell("discount", Cell::Decimal(Decimal::ZERO)),
            )
            .await
            .unwrap();
        assert_eq!(
            bill_status(&mut tx, company, second_id).await,
            text("Matched")
        );
    });
}

#[test]
fn paid_deposit_is_counted_once_and_never_matched_as_goods() {
    run(async {
        let (_db, orm) = with_purchase_match().await;
        let mut tx = erp_testkit::begin_audited_fixture(&orm, SUPERUSER_ID)
            .await
            .unwrap();
        let company = xmlid(&mut tx, "base", "main_company").await;
        let env = tx.env().with_company(company).unwrap();
        books(&mut tx, company).await;
        let account = create(
            &mut tx,
            company,
            "account.account",
            RawVals::new()
                .set_cell("code", text("PPS131"))
                .set_cell("name", text("Vendor advances"))
                .set_cell("account_type", text("asset_prepayments")),
        )
        .await;
        env.records("res.company")
            .unwrap()
            .browse([company])
            .unwrap()
            .write(
                &mut tx,
                RawVals::new().set_cell("vendor_advance_account_id", Cell::Id(account)),
            )
            .await
            .unwrap();
        let vendor = create(
            &mut tx,
            company,
            "res.partner",
            RawVals::new().set_cell("name", text("Advance match vendor")),
        )
        .await;
        let order = received_order(&mut tx, company, vendor, 5).await;
        let wizard = env
            .records("purchase.deposit")
            .unwrap()
            .create(
                &mut tx,
                vec![
                    RawVals::new()
                        .set_cell("order_id", Cell::Id(order.ids()[0]))
                        .set_cell("method", text("percentage"))
                        .set_cell("amount", Cell::Decimal(Decimal::from(30))),
                ],
            )
            .await
            .unwrap();
        let deposit = open(&mut tx, &wizard, "action_create_bill", "account.move").await;
        assert_eq!(
            bill_status(&mut tx, company, deposit.ids()[0]).await,
            text("No bill items")
        );
        assert_eq!(
            order.cell(&mut tx, "payment_status").await.unwrap(),
            text("no_invoice")
        );
        deposit
            .call::<(), ()>(&mut tx, "action_post", ())
            .await
            .unwrap();
        assert_eq!(
            order.cell(&mut tx, "amount_billed").await.unwrap(),
            Cell::Decimal(Decimal::from(150))
        );
        let payment = env
            .records("account.payment.register")
            .unwrap()
            .create(
                &mut tx,
                vec![RawVals::new().set_commands(
                    "invoice_ids",
                    [Command::set([RecId::from_real(deposit.ids()[0]).unwrap()])],
                )],
            )
            .await
            .unwrap();
        payment
            .call::<(), Value>(&mut tx, "action_create_payments", ())
            .await
            .unwrap();
        assert_eq!(
            order.cell(&mut tx, "payment_status").await.unwrap(),
            text("paid")
        );
        for field in ["advance_paid", "amount_paid", "advance_open"] {
            assert_eq!(
                order.cell(&mut tx, field).await.unwrap(),
                Cell::Decimal(Decimal::from(150)),
                "{field}"
            );
        }
        let bill = open(&mut tx, &order, "action_create_vendor_bill", "account.move").await;
        assert_eq!(
            bill_status(&mut tx, company, bill.ids()[0]).await,
            text("Matched")
        );
        bill.call::<(), ()>(&mut tx, "action_post", ())
            .await
            .unwrap();
        for (field, expected) in [
            ("amount_billed", 500),
            ("amount_due", 350),
            ("advance_deducted", 150),
            ("advance_open", 0),
        ] {
            assert_eq!(
                order.cell(&mut tx, field).await.unwrap(),
                Cell::Decimal(Decimal::from(expected)),
                "{field}"
            );
        }
    });
}

#[test]
fn a_service_matches_its_order_without_any_receipt() {
    run(async {
        let (_db, orm) = with_purchase_match().await;
        let mut tx = erp_testkit::begin_audited_fixture(&orm, SUPERUSER_ID)
            .await
            .unwrap();
        let company = xmlid(&mut tx, "base", "main_company").await;
        books(&mut tx, company).await;
        let vendor = create(
            &mut tx,
            company,
            "res.partner",
            RawVals::new().set_cell("name", text("Installer")),
        )
        .await;
        let unit = xmlid(&mut tx, "uom", "product_uom_unit").await;
        let mut lines = Vec::new();
        for (name, kind) in [("Installation", "service"), ("Bolts", "consu")] {
            let product = create(
                &mut tx,
                company,
                "product.product",
                RawVals::new()
                    .set_cell("name", text(name))
                    .set_cell("type", text(kind))
                    .set_cell("uom_id", Cell::Id(unit)),
            )
            .await;
            lines.push(Command::create(
                RawVals::new()
                    .set_cell("product_id", Cell::Id(product))
                    .set_cell("name", text(name))
                    .set_cell("product_qty", Cell::Decimal(Decimal::ONE))
                    .set_cell("price_unit", Cell::Decimal(Decimal::from(5_000_000))),
            ));
        }
        let order = tx
            .env()
            .with_company(company)
            .unwrap()
            .records("purchase.order")
            .unwrap()
            .create(
                &mut tx,
                vec![
                    RawVals::new()
                        .set_cell("partner_id", Cell::Id(vendor))
                        .set_commands("order_line", lines),
                ],
            )
            .await
            .unwrap();
        order
            .call::<(), ()>(&mut tx, "button_confirm", ())
            .await
            .unwrap();
        // the goods are not in yet: the bill holds the service alone
        let bill = open(&mut tx, &order, "action_create_vendor_bill", "account.move").await;
        let id = bill.ids()[0];
        let item = product_item(&mut tx, id).await;
        assert_eq!(item_status(&mut tx, company, item).await, text("Matched"));
        assert_eq!(bill_status(&mut tx, company, id).await, text("Matched"));
        set_quantity(&mut tx, item, 2).await;
        assert_eq!(
            item_status(&mut tx, company, item).await,
            text("Billed above ordered quantity")
        );
        assert_eq!(
            bill_status(&mut tx, company, id).await,
            text("Review purchase items")
        );
    });
}
