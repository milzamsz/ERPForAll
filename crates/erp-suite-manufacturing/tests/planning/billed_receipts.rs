// SPDX-License-Identifier: MIT OR Apache-2.0
//! Receipts, vendor bills, returns and credits of one product, followed to the ledger balances.
#[path = "cost_dates.rs"]
mod cost_dates;
use super::*;
use erp_sdk::jobs::{StepArgs, StepOutcome};

const UNIT_PRICE: i64 = 100_000;

/// A company that receives and bills one product, and a second manager who approves corrections.
struct Buyer {
    f: Config,
    orm: erp_orm::Orm,
    operator: i64,
    reviewer: i64,
    expense: i64,
    stock: i64,
    clearing: i64,
    cost: i64,
    variance: i64,
}

fn whole(amount: i64) -> Decimal {
    Decimal::from(amount)
}

impl Buyer {
    async fn setup() -> (erp_testkit::TestDb, Self, Transaction) {
        let (db, f, orm, [operator, reviewer]) = stock_users().await;
        let mut tx = session(&orm, operator, f.company).await;
        account(&mut tx, f.company, "211000", "liability_payable").await;
        let expense = account(&mut tx, f.company, "600000", "expense").await;
        create(
            &mut tx,
            "account.journal",
            RawVals::new()
                .set_cell("name", text("Supplier bills"))
                .set_cell("type", text("purchase"))
                .set_cell("company_id", Cell::Id(f.company))
                .set_cell("code", text("BILL"))
                .set_cell("default_account_id", Cell::Id(expense)),
        )
        .await;
        tx.env()
            .records("product.product")
            .unwrap()
            .browse([f.item])
            .unwrap()
            .write(
                &mut tx,
                RawVals::new().set_cell("purchase_method", text("receive")),
            )
            .await
            .unwrap();
        let row = tx
            .query(
                "SELECT asset_id::int8,grni_id::int8,cogs_id::int8,variance_id::int8
                 FROM stock_posting_book WHERE id=$1",
                &[&f.book],
            )
            .await
            .unwrap()
            .remove(0);
        let buyer = Self {
            f,
            orm,
            operator,
            reviewer,
            expense,
            stock: row.get(0),
            clearing: row.get(1),
            cost: row.get(2),
            variance: row.get(3),
        };
        (db, buyer, tx)
    }

    async fn order(&self, tx: &mut Transaction, quantity: i64) -> (Records, Records) {
        self.order_of(tx, &[self.f.item], quantity).await
    }

    async fn order_of(
        &self,
        tx: &mut Transaction,
        products: &[i64],
        quantity: i64,
    ) -> (Records, Records) {
        let supplier = create(
            tx,
            "res.partner",
            RawVals::new().set_cell("name", text("Stock vendor")),
        )
        .await;
        let order = create(
            tx,
            "purchase.order",
            RawVals::new()
                .set_cell("company_id", Cell::Id(self.f.company))
                .set_cell("partner_id", Cell::Id(supplier.int().unwrap()))
                .set_commands(
                    "order_line",
                    products.iter().map(|product| {
                        Command::Create(
                            RawVals::new()
                                .set_cell("product_id", Cell::Id(*product))
                                .set_cell("product_qty", Cell::Decimal(whole(quantity)))
                                .set_cell("price_unit", Cell::Decimal(whole(UNIT_PRICE))),
                        )
                    }),
                ),
        )
        .await;
        let order = order.with_env(tx.env().with_company(self.f.company).unwrap());
        order.call::<_, ()>(tx, "button_confirm", ()).await.unwrap();
        let receipt = order.related(tx, "direct_receipt_id").await.unwrap();
        (order, receipt)
    }

    async fn reprice(&self, tx: &mut Transaction, order: &Records, price: i64) {
        let line = order.related(tx, "order_line").await.unwrap();
        line.write(
            tx,
            RawVals::new().set_cell("price_unit", Cell::Decimal(whole(price))),
        )
        .await
        .unwrap();
    }

    /// Receive a part of a transfer and return the transfer of the rest.
    async fn receive(&self, tx: &mut Transaction, receipt: &Records, quantity: i64) -> Records {
        receipt
            .related(tx, "picking_type_id")
            .await
            .unwrap()
            .write(
                tx,
                RawVals::new().set_cell("create_backorder", text("always")),
            )
            .await
            .unwrap();
        receipt
            .related(tx, "move_line_ids")
            .await
            .unwrap()
            .write(
                tx,
                RawVals::new().set_cell("quantity", Cell::Decimal(whole(quantity))),
            )
            .await
            .unwrap();
        receipt
            .call::<_, ()>(tx, "button_validate", ())
            .await
            .unwrap();
        let rest = tx
            .query(
                "SELECT id FROM stock_picking WHERE backorder_id=$1",
                &[&receipt.int().unwrap()],
            )
            .await
            .unwrap()[0]
            .get::<_, i64>(0);
        receipt.browse([rest]).unwrap()
    }

    async fn bill(&self, tx: &mut Transaction, order: &Records, price: i64) -> Records {
        let bill = document(tx, order, "action_create_vendor_bill", "account.move").await;
        bill.related(tx, "invoice_line_ids")
            .await
            .unwrap()
            .write(
                tx,
                RawVals::new().set_cell("price_unit", Cell::Decimal(whole(price))),
            )
            .await
            .unwrap();
        // The clock of the user can already be a day ahead of the company.
        let day = erp_addon_base::company_calendar::business_date(tx, self.f.company)
            .await
            .unwrap();
        bill.write(
            tx,
            RawVals::new()
                .set_cell("date", Cell::Date(day))
                .set_cell("invoice_date", Cell::Date(day)),
        )
        .await
        .unwrap();
        bill.call::<_, ()>(tx, "action_post", ()).await.unwrap();
        bill
    }

    /// Bill an order together with one unit of a service that has this tax, as the goods can have.
    async fn bill_with_service(
        &self,
        tx: &mut Transaction,
        order: &Records,
        service: i64,
        account: i64,
        tax: i64,
        taxed_goods: bool,
    ) -> Records {
        let taxed = || Command::Set(vec![RecId::from_real(tax).unwrap()]);
        let bill = document(tx, order, "action_create_vendor_bill", "account.move").await;
        if taxed_goods {
            bill.related(tx, "invoice_line_ids")
                .await
                .unwrap()
                .write(tx, RawVals::new().set_commands("tax_ids", [taxed()]))
                .await
                .unwrap();
        }
        bill.write(
            tx,
            RawVals::new().set_commands(
                "invoice_line_ids",
                [Command::Create(
                    RawVals::new()
                        .set_cell("name", text("Handling"))
                        .set_cell("product_id", Cell::Id(service))
                        .set_cell("account_id", Cell::Id(account))
                        .set_cell("quantity", Cell::Decimal(Decimal::ONE))
                        .set_cell("price_unit", Cell::Decimal(whole(UNIT_PRICE)))
                        .set_commands("tax_ids", [taxed()]),
                )],
            ),
        )
        .await
        .unwrap();
        bill.call::<_, ()>(tx, "action_post", ()).await.unwrap();
        bill
    }

    async fn give_back(&self, tx: &mut Transaction, source: &Records, quantity: i64) -> Records {
        let back = document(tx, source, "action_return", "stock.picking").await;
        back.related(tx, "move_ids")
            .await
            .unwrap()
            .write(
                tx,
                RawVals::new().set_cell("product_uom_qty", Cell::Decimal(whole(quantity))),
            )
            .await
            .unwrap();
        back.call::<_, ()>(tx, "action_assign", ()).await.unwrap();
        back.call::<_, ()>(tx, "button_validate", ()).await.unwrap();
        back
    }

    async fn credit(&self, tx: &mut Transaction, bill: &Records, quantity: i64, price: i64) {
        let credit = document(tx, bill, "action_reverse", "account.move").await;
        credit
            .related(tx, "invoice_line_ids")
            .await
            .unwrap()
            .write(
                tx,
                RawVals::new()
                    .set_cell("quantity", Cell::Decimal(whole(quantity)))
                    .set_cell("price_unit", Cell::Decimal(whole(price))),
            )
            .await
            .unwrap();
        credit.call::<_, ()>(tx, "action_post", ()).await.unwrap();
    }

    /// Credit these units of the products and leave out the other lines of the bill.
    async fn credit_only(&self, tx: &mut Transaction, bill: &Records, units: &[(i64, i64)]) {
        let credit = document(tx, bill, "action_reverse", "account.move").await;
        let lines = credit.related(tx, "invoice_line_ids").await.unwrap();
        for id in lines.ids() {
            let line = lines.browse([id]).unwrap();
            let product = line.cell(tx, "product_id").await.unwrap();
            let change = match units.iter().find(|(item, _)| product == Cell::Id(*item)) {
                Some((_, quantity)) => Command::Update(
                    RecId::from_real(id).unwrap(),
                    RawVals::new().set_cell("quantity", Cell::Decimal(whole(*quantity))),
                ),
                None => Command::Delete(RecId::from_real(id).unwrap()),
            };
            credit
                .write(
                    tx,
                    RawVals::new().set_commands("invoice_line_ids", [change]),
                )
                .await
                .unwrap();
        }
        credit.call::<_, ()>(tx, "action_post", ()).await.unwrap();
    }

    async fn clearing_of(&self, tx: &mut Transaction, bill: &Records) -> Records {
        let id: i64 = tx
            .query(
                "SELECT id FROM stock_cost_bill_clearing WHERE bill_id=$1",
                &[&bill.int().unwrap()],
            )
            .await
            .unwrap()[0]
            .get(0);
        bill.env()
            .records("stock.cost.bill.clearing")
            .unwrap()
            .browse([id])
            .unwrap()
    }

    /// Prepare the price difference of a bill and submit it for approval.
    async fn review(&self, tx: &mut Transaction, bill: &Records) -> Records {
        self.clearing_of(tx, bill)
            .await
            .call::<_, Value>(tx, "action_review_difference", ())
            .await
            .unwrap();
        let request: i64 = tx
            .query(
                "SELECT max(id) FROM stock_cost_adjustment WHERE product_id=$1 AND state='draft'",
                &[&self.f.item],
            )
            .await
            .unwrap()[0]
            .get(0);
        let request = bill
            .env()
            .records("stock.cost.adjustment")
            .unwrap()
            .browse([request])
            .unwrap();
        request
            .call::<_, ()>(tx, "action_submit", ())
            .await
            .unwrap();
        request
    }

    /// Commit the work so far and go on as another user.
    async fn hand_over(&self, tx: &mut Transaction, user: i64) {
        let next = session(&self.orm, user, self.f.company).await;
        std::mem::replace(tx, next).commit().await.unwrap();
        *tx = session(&self.orm, user, self.f.company).await;
    }

    async fn approve(&self, tx: &mut Transaction, request: &Records) {
        self.hand_over(tx, self.reviewer).await;
        tx.env()
            .records("stock.cost.adjustment")
            .unwrap()
            .browse(request.ids())
            .unwrap()
            .call::<_, ()>(tx, "action_approve", ())
            .await
            .unwrap();
        self.hand_over(tx, self.operator).await;
    }

    /// The answer to a review that has nothing left to settle.
    async fn settled(&self, tx: &mut Transaction, bill: &Records) -> String {
        let clearing = self.clearing_of(tx, bill).await;
        let nothing = tx
            .savepoint(async |tx| {
                clearing
                    .call::<_, Value>(tx, "action_review_difference", ())
                    .await
            })
            .await
            .unwrap_err()
            .to_string();
        assert!(
            nothing.contains("no unsettled price difference"),
            "{nothing}"
        );
        nothing
    }

    async fn balances(&self, tx: &mut Transaction, expected: [(&str, i64, i64); 4]) {
        for (name, account, amount) in expected {
            assert_eq!(posted(tx, account).await, whole(amount), "{name}");
        }
    }

    async fn last_receipt(&self, tx: &mut Transaction) -> Decimal {
        tx.query(
            "SELECT value FROM stock_cost_distribution
             WHERE book_id=$1 AND product_id=$2 AND event='receipt' ORDER BY id DESC LIMIT 1",
            &[&self.f.book, &self.f.item],
        )
        .await
        .unwrap()[0]
            .get(0)
    }

    async fn deliver(&self, tx: &mut Transaction, receipt: &Records) -> Records {
        let stock = receipt.related(tx, "location_dest_id").await.unwrap();
        let out = stock
            .related(tx, "warehouse_id")
            .await
            .unwrap()
            .cell(tx, "out_type_id")
            .await
            .unwrap();
        let customer = xid(tx, "stock", "stock_location_customers").await;
        self.f
            .transfer(tx, out, stock.int().unwrap(), customer)
            .await
    }

    /// Move the company's business date without sleeping or backdating.
    async fn travel(&self, tx: &mut Transaction, zone: &str) -> Date {
        tx.env()
            .records("res.company")
            .unwrap()
            .browse([self.f.company])
            .unwrap()
            .write(tx, RawVals::new().set_cell("tz", text(zone)))
            .await
            .unwrap();
        tx.flush().await.unwrap();
        erp_addon_base::company_calendar::business_date(tx, self.f.company)
            .await
            .unwrap()
    }
}

async fn document(
    tx: &mut Transaction,
    source: &Records,
    method: &'static str,
    model: &str,
) -> Records {
    let id = match action(source, tx, method).await {
        Value::Json(action) => action["res_id"].as_i64().unwrap(),
        Value::Map(action) => match action.get("res_id") {
            Some(Value::Int(id)) => *id,
            _ => unreachable!("{method} opens one document"),
        },
        _ => unreachable!("{method} opens a document"),
    };
    source.env().records(model).unwrap().browse([id]).unwrap()
}

async fn posted(tx: &mut Transaction, account: i64) -> Decimal {
    tx.query(
        "SELECT COALESCE(sum(balance),0) FROM account_move_line
         WHERE account_id=$1 AND parent_state='posted'",
        &[&account],
    )
    .await
    .unwrap()[0]
        .get(0)
}

#[test]
fn both_ways_to_replace_a_vendor_return_restore_its_purchase_cost() {
    run(|| async {
        let (_db, b, mut tx) = Buyer::setup().await;
        let (order, receipt) = b.f.purchase(&mut tx, RawVals::new()).await;
        let line = order.related(&mut tx, "order_line").await.unwrap();
        receipt
            .call::<_, ()>(&mut tx, "button_validate", ())
            .await
            .unwrap();

        for exchange in [true, false] {
            let returned = b.give_back(&mut tx, &receipt, 2).await;
            assert_eq!(posted(&mut tx, b.stock).await, whole(90));
            let replacement = if exchange {
                let transfer =
                    document(&mut tx, &returned, "action_exchange", "stock.picking").await;
                transfer
                    .call::<_, ()>(&mut tx, "button_validate", ())
                    .await
                    .unwrap();
                transfer
            } else {
                b.give_back(&mut tx, &returned, 2).await
            };
            let costs = tx
                .query(
                    "SELECT d.purchase_line_id,d.value FROM stock_cost_distribution d
                 JOIN stock_move m ON m.id=d.move_id
                 WHERE m.picking_id=$1 AND d.book_id=$2 AND d.event='receipt'",
                    &[&replacement.int().unwrap(), &b.f.book],
                )
                .await
                .unwrap();
            assert_eq!(costs.len(), 1);
            assert_eq!(costs[0].get::<_, i64>(0), line.int().unwrap());
            assert_eq!(costs[0].get::<_, Decimal>(1), whole(30));
            assert_eq!(
                line.cell(&mut tx, "qty_received").await.unwrap(),
                Cell::Decimal(whole(8))
            );
            assert_eq!(posted(&mut tx, b.stock).await, whole(120));
            assert_eq!(posted(&mut tx, b.clearing).await, whole(-120));
        }
    });
}

#[test]
fn a_vendor_return_undoes_the_approved_price_difference_of_the_units_it_takes_back() {
    run(|| async {
        let (_db, b, mut tx) = Buyer::setup().await;
        // Everything goes back, then half of a second purchase.
        for (returned, kept) in [(10, 0), (5, 550_000)] {
            let (order, receipt) = b.order(&mut tx, 10).await;
            receipt
                .call::<_, ()>(&mut tx, "button_validate", ())
                .await
                .unwrap();
            let bill = b.bill(&mut tx, &order, 110_000).await;
            let request = b.review(&mut tx, &bill).await;
            b.approve(&mut tx, &request).await;
            b.balances(
                &mut tx,
                [
                    ("stock", b.stock, 1_100_000),
                    ("goods received", b.clearing, 0),
                    ("variance", b.variance, 0),
                    ("cost of sales", b.cost, 0),
                ],
            )
            .await;
            b.give_back(&mut tx, &receipt, returned).await;
            assert_eq!(
                posted(&mut tx, b.clearing).await,
                whole(returned * 110_000),
                "the vendor owes the price that was billed"
            );
            b.credit(&mut tx, &bill, returned, 110_000).await;
            b.balances(
                &mut tx,
                [
                    ("stock", b.stock, kept),
                    ("goods received", b.clearing, 0),
                    ("variance", b.variance, 0),
                    ("cost of sales", b.cost, 0),
                ],
            )
            .await;
            b.settled(&mut tx, &bill).await;
            // A return and a later receipt are requests of their own.
            b.hand_over(&mut tx, b.operator).await;
        }

        // Everything goes back and the vendor credits less than was billed.
        let (order, receipt) = b.order(&mut tx, 2).await;
        receipt
            .call::<_, ()>(&mut tx, "button_validate", ())
            .await
            .unwrap();
        let bill = b.bill(&mut tx, &order, 110_000).await;
        b.give_back(&mut tx, &receipt, 2).await;
        b.credit(&mut tx, &bill, 2, UNIT_PRICE).await;
        assert_eq!(posted(&mut tx, b.clearing).await, whole(20_000));
        let refused = b
            .clearing_of(&mut tx, &bill)
            .await
            .call::<_, Value>(&mut tx, "action_review_difference", ())
            .await
            .unwrap_err()
            .to_string();
        assert!(
            refused.contains("20000") && refused.contains("journal entry"),
            "{refused}"
        );
    });
}

#[test]
fn a_price_difference_waiting_for_approval_follows_the_goods_that_moved_on() {
    run(|| async {
        let (_db, b, mut tx) = Buyer::setup().await;
        let prepared = b.travel(&mut tx, "Pacific/Pago_Pago").await;
        let (order, receipt) = b.order(&mut tx, 10).await;
        receipt
            .call::<_, ()>(&mut tx, "button_validate", ())
            .await
            .unwrap();
        let bill = b.bill(&mut tx, &order, 110_000).await;
        let request = b.review(&mut tx, &bill).await;
        let approval = b.travel(&mut tx, "Pacific/Kiritimati").await;
        assert!(approval > prepared);
        b.deliver(&mut tx, &receipt).await;
        b.approve(&mut tx, &request).await;
        assert_eq!(
            request.cell(&mut tx, "date").await.unwrap(),
            Cell::Date(approval)
        );
        let entry: Date = tx
            .query(
                "SELECT m.date FROM stock_cost_adjustment a JOIN account_move m ON m.id=a.account_move_id
                 WHERE a.id=$1 AND a.state='posted'",
                &[&request.int().unwrap()],
            )
            .await
            .unwrap()[0]
            .get(0);
        assert_eq!(entry, approval);
        b.balances(
            &mut tx,
            [
                ("stock", b.stock, 990_000),
                ("goods received", b.clearing, 0),
                ("variance", b.variance, 0),
                ("cost of sales", b.cost, 110_000),
            ],
        )
        .await;

        // The month of the request was locked while it waited, and nothing moved after it.
        let (order, receipt) = b.order(&mut tx, 1).await;
        receipt
            .call::<_, ()>(&mut tx, "button_validate", ())
            .await
            .unwrap();
        let bill = b.bill(&mut tx, &order, 120_000).await;
        let request = b.review(&mut tx, &bill).await;
        let id = request.int().unwrap();
        let earlier = Date::from_days(approval.days() - 62);
        tx.env()
            .records("account.fiscal.period")
            .unwrap()
            .call::<_, ()>(&mut tx, "_admit_inventory_cost", (b.f.company, earlier))
            .await
            .unwrap();
        for (sql, key) in [
            (
                "UPDATE account_fiscal_period SET stock_lock_status='stock_locked'
                 WHERE company_id=$1 AND kind='regular' AND $2 BETWEEN date_from AND date_to",
                b.f.company,
            ),
            ("UPDATE stock_cost_adjustment SET date=$2 WHERE id=$1", id),
            (
                "UPDATE stock_cost_pool SET last_date=$2 WHERE product_id=$1",
                b.f.item,
            ),
        ] {
            assert_eq!(
                tx.execute(sql, &[&key, &earlier]).await.unwrap(),
                1,
                "{sql}"
            );
        }
        b.approve(&mut tx, &request).await;
        assert_eq!(
            request.cell(&mut tx, "date").await.unwrap(),
            Cell::Date(approval)
        );
        assert_eq!(posted(&mut tx, b.clearing).await, Decimal::ZERO);
        assert_eq!(posted(&mut tx, b.stock).await, whole(1_110_000));
    });
}

#[test]
fn a_second_price_difference_leaves_the_first_corrected_receipt_settled() {
    run(|| async {
        let (_db, b, mut tx) = Buyer::setup().await;
        let (order, receipt) = b.order(&mut tx, 10).await;
        let rest = b.receive(&mut tx, &receipt, 5).await;
        let first = b.bill(&mut tx, &order, 110_000).await;
        let request = b.review(&mut tx, &first).await;
        b.approve(&mut tx, &request).await;
        for _ in 0..5 {
            b.deliver(&mut tx, &receipt).await;
        }
        assert_eq!(posted(&mut tx, b.cost).await, whole(550_000));
        // Commit the deliveries before planning the next incoming stock locks.
        b.hand_over(&mut tx, b.operator).await;
        rest.call::<_, ()>(&mut tx, "button_validate", ())
            .await
            .unwrap();
        let second = b.bill(&mut tx, &order, 110_000).await;
        let request = b.review(&mut tx, &second).await;
        let changes = tx.query(
            "SELECT m.picking_id,v.amount FROM stock_cost_bill_variance v
             JOIN stock_cost_distribution d ON d.id=v.receipt_id
             JOIN stock_move m ON m.id=d.move_id
             WHERE v.bill_clearing_id IN (SELECT id FROM stock_cost_bill_clearing WHERE bill_id=$1)",
            &[&second.int().unwrap()],
        ).await.unwrap();
        assert_eq!(changes.len(), 1);
        assert_eq!(changes[0].get::<_, i64>(0), rest.int().unwrap());
        assert_eq!(changes[0].get::<_, Decimal>(1), whole(50_000));
        b.approve(&mut tx, &request).await;
        b.balances(
            &mut tx,
            [
                ("stock", b.stock, 550_000),
                ("goods received", b.clearing, 0),
                ("variance", b.variance, 0),
                ("cost of sales", b.cost, 550_000),
            ],
        )
        .await;
        b.settled(&mut tx, &second).await;
    });
}

#[test]
fn a_price_changed_between_two_receipts_applies_to_the_goods_that_still_arrive() {
    run(|| async {
        let (_db, b, mut tx) = Buyer::setup().await;
        for (first, price, second) in [(5, 120_000, 5), (6, 50_000, 4), (9, 80_000, 1)] {
            let (order, receipt) = b.order(&mut tx, first + second).await;
            let rest = b.receive(&mut tx, &receipt, first).await;
            assert_eq!(
                b.last_receipt(&mut tx).await,
                whole(first * UNIT_PRICE),
                "the first receipt at the ordered price"
            );
            b.bill(&mut tx, &order, UNIT_PRICE).await;
            b.reprice(&mut tx, &order, price).await;
            rest.call::<_, ()>(&mut tx, "button_validate", ())
                .await
                .unwrap();
            assert_eq!(b.last_receipt(&mut tx).await, whole(second * price));
            let bill = b.bill(&mut tx, &order, price).await;
            assert_eq!(posted(&mut tx, b.clearing).await, Decimal::ZERO);
            b.settled(&mut tx, &bill).await;
        }
        assert_eq!(posted(&mut tx, b.expense).await, Decimal::ZERO);
    });
}

#[test]
fn a_credit_note_returns_non_deductible_tax_to_the_expense_of_the_bill() {
    run(|| async {
        let (_db, b, mut tx) = Buyer::setup().await;
        let handling = account(&mut tx, b.f.company, "610000", "expense").await;
        let service = create(
            &mut tx,
            "product.product",
            RawVals::new()
                .set_cell("name", text("Handling"))
                .set_cell("type", text("service"))
                .set_cell("purchase_method", text("purchase")),
        )
        .await
        .int()
        .unwrap();
        let country = xid(&mut tx, "base", "id").await;
        let group = create(
            &mut tx,
            "account.tax.group",
            RawVals::new()
                .set_cell("name", text("Purchase tax"))
                .set_cell("country_id", Cell::Id(country))
                .set_cell("company_id", Cell::Id(b.f.company)),
        )
        .await
        .int()
        .unwrap();
        // The distribution lines of a new tax have no account.
        let tax = create(
            &mut tx,
            "account.tax",
            RawVals::new()
                .set_cell("name", text("Purchase 11%"))
                .set_cell("amount_type", text("percent"))
                .set_cell("amount", Cell::Decimal(11.into()))
                .set_cell("type_tax_use", text("purchase"))
                .set_cell("country_id", Cell::Id(country))
                .set_cell("tax_group_id", Cell::Id(group))
                .set_cell("company_id", Cell::Id(b.f.company)),
        )
        .await
        .int()
        .unwrap();
        let (order, receipt) = b.order(&mut tx, 10).await;
        receipt
            .call::<_, ()>(&mut tx, "button_validate", ())
            .await
            .unwrap();
        let bill = b
            .bill_with_service(&mut tx, &order, service, handling, tax, true)
            .await;
        b.balances(
            &mut tx,
            [
                ("stock", b.stock, 1_000_000),
                ("goods received", b.clearing, 0),
                ("tax on the goods", b.expense, 110_000),
                ("handling with its tax", handling, 111_000),
            ],
        )
        .await;

        let hint = b.settled(&mut tx, &bill).await;
        assert!(hint.contains("landed cost"), "{hint}");

        // Four units go back, then the rest with the service.
        for (units, credited, stock, goods_tax, service_cost) in [
            (4, vec![(b.f.item, 4)], 600_000, 66_000, 111_000),
            (6, vec![(b.f.item, 6), (service, 1)], 0, 0, 0),
        ] {
            b.give_back(&mut tx, &receipt, units).await;
            b.credit_only(&mut tx, &bill, &credited).await;
            b.balances(
                &mut tx,
                [
                    ("stock", b.stock, stock),
                    ("goods received", b.clearing, 0),
                    ("tax on the goods", b.expense, goods_tax),
                    ("handling with its tax", handling, service_cost),
                ],
            )
            .await;
        }

        // Two stocked products with their own expense accounts, and a service on one of these.
        let other = create(
            &mut tx,
            "product.product",
            RawVals::new()
                .set_cell("name", text("Second component"))
                .set_cell("type", text("consu"))
                .set_cell("is_storable", Cell::Bool(true))
                .set_cell("purchase_method", text("receive"))
                .set_cell("property_account_expense_id", Cell::Id(handling)),
        )
        .await
        .int()
        .unwrap();
        b.hand_over(&mut tx, b.operator).await;
        let (order, receipt) = b.order_of(&mut tx, &[b.f.item, other], 10).await;
        receipt
            .call::<_, ()>(&mut tx, "button_validate", ())
            .await
            .unwrap();
        let bill = b
            .bill_with_service(&mut tx, &order, service, b.expense, tax, true)
            .await;
        b.balances(
            &mut tx,
            [
                ("stock", b.stock, 2_000_000),
                ("goods received", b.clearing, 0),
                ("tax of the first product, service", b.expense, 221_000),
                ("tax of the second product", handling, 110_000),
            ],
        )
        .await;
        b.give_back(&mut tx, &receipt, 4).await;
        for (product, open, first, second) in [
            (b.f.item, 400_000, 177_000, 110_000),
            (other, 0, 177_000, 66_000),
        ] {
            b.credit_only(&mut tx, &bill, &[(product, 4)]).await;
            b.balances(
                &mut tx,
                [
                    ("stock", b.stock, 1_200_000),
                    ("goods received", b.clearing, open),
                    ("tax of the first product, service", b.expense, first),
                    ("tax of the second product", handling, second),
                ],
            )
            .await;
        }

        // Tax of the service on the same bill is no cost of the goods.
        let (order, receipt) = b.order(&mut tx, 1).await;
        receipt
            .call::<_, ()>(&mut tx, "button_validate", ())
            .await
            .unwrap();
        let bill = b
            .bill_with_service(&mut tx, &order, service, handling, tax, false)
            .await;
        let hint = b.settled(&mut tx, &bill).await;
        assert!(!hint.contains("landed cost"), "{hint}");
    });
}

#[test]
fn a_batch_validates_receipts_of_different_products() {
    run(|| async {
        let (db, initial) = installed(&["valuation", "purchase_stock"], false).await;
        let mut tx = erp_testkit::begin_audited_fixture(&initial, SUPERUSER_ID)
            .await
            .unwrap();
        let f = Config::setup(&mut tx).await;
        let system = xid(&mut tx, "base", "group_system").await;
        let operator = staff(&mut tx, f.company, system, "batch-operator").await;
        let internal = xid(&mut tx, "base", "group_user").await;
        let batches = xid(&mut tx, "stock", "group_stock_picking_batch").await;
        tx.env()
            .records("res.groups")
            .unwrap()
            .browse([internal])
            .unwrap()
            .write(
                &mut tx,
                RawVals::new().set_commands(
                    "implied_ids",
                    [Command::link(RecId::from_real(batches).unwrap())],
                ),
            )
            .await
            .unwrap();
        let other = create(
            &mut tx,
            "product.product",
            RawVals::new()
                .set_cell("name", text("Second component"))
                .set_cell("type", text("consu"))
                .set_cell("is_storable", Cell::Bool(true)),
        )
        .await
        .int()
        .unwrap();
        tx.commit().await.unwrap();
        drop(tx);
        let orm = policy_orm(&db, &initial).await;
        let begin = || session(&orm, operator, f.company);
        let mut tx = begin().await;
        let mut receipts = Vec::new();
        for item in [f.item, other] {
            let config = Config { item, ..f };
            let (_, receipt) = config.purchase(&mut tx, RawVals::new()).await;
            receipts.push(receipt.int().unwrap());
        }
        let batch = create(&mut tx, "stock.picking.batch", RawVals::new()).await;
        let id = batch.int().unwrap();
        create(
            &mut tx,
            "stock.picking.to.batch",
            RawVals::new()
                .set_cell("mode", text("existing"))
                .set_cell("batch_id", Cell::Id(id))
                .set_commands(
                    "picking_ids",
                    [Command::Set(
                        receipts
                            .iter()
                            .map(|&receipt| RecId::from_real(receipt).unwrap())
                            .collect(),
                    )],
                ),
        )
        .await
        .call::<_, Value>(&mut tx, "action_add_to_batch", ())
        .await
        .unwrap();
        for method in ["action_confirm", "action_done"] {
            batch.call::<_, ()>(&mut tx, method, ()).await.unwrap();
        }
        tx.commit().await.unwrap();
        drop(tx);

        // The worker commits after each step, with the default size of a chunk.
        for remaining in [Some(1), None] {
            let mut tx = begin().await;
            let step: StepOutcome = tx
                .env()
                .records("stock.picking.batch")
                .unwrap()
                .call(
                    &mut tx,
                    "run_validate_step",
                    (StepArgs {
                        payload: json!({ "id": id, "run": 1 }),
                        progress: None,
                        attempt: 1,
                    },),
                )
                .await
                .unwrap();
            assert_eq!(
                (step.finished, step.processed),
                (remaining.is_none(), 1),
                "one receipt per transaction"
            );
            if remaining.is_some() {
                assert_eq!(step.remaining, remaining);
            }
            tx.commit().await.unwrap();
        }
        let mut tx = begin().await;
        let rows = tx
            .query(
                "SELECT p.state,b.state,r.outcome,
                        (SELECT sum(d.quantity) FROM stock_cost_distribution d JOIN stock_move m ON m.id=d.move_id
                         WHERE m.picking_id=p.id AND d.event='receipt')
                 FROM stock_picking p JOIN stock_picking_batch b ON b.id=p.batch_id
                 JOIN stock_picking_batch_result r ON r.batch_id=b.id AND r.picking_id=p.id
                 WHERE p.id=ANY($1)",
                &[&receipts],
            )
            .await
            .unwrap();
        assert_eq!(rows.len(), 2);
        for row in rows {
            assert_eq!(row.get::<_, String>(0), "done");
            assert_eq!(row.get::<_, String>(1), "done");
            assert_eq!(row.get::<_, String>(2), "done");
            assert_eq!(row.get::<_, Decimal>(3), whole(8));
        }
    });
}

async fn preserve_movement_day(tx: &mut Transaction) {
    // The two zones are 25 hours apart: keep the local day of the movements.
    tx.flush().await.unwrap();
    tx.batch(
        "SET CONSTRAINTS ALL IMMEDIATE;
         ALTER TABLE stock_move_line DISABLE TRIGGER USER;
         UPDATE stock_move_line SET done_at=done_at-interval '25 hours' WHERE done_at IS NOT NULL;
         ALTER TABLE stock_move_line ENABLE TRIGGER USER",
    )
    .await
    .unwrap();
    tx.invalidate_all().await.unwrap();
}

#[test]
fn goods_moved_before_the_book_started_return_at_their_present_cost() {
    run(|| async {
        let (_db, mut b, mut tx) = Buyer::setup().await;
        // The book starts on the later of two local dates and keeps separate layers.
        let opening = account(&mut tx, b.f.company, "INV3000", "equity").await;
        b.f.today = b.travel(&mut tx, "Pacific/Kiritimati").await;
        tx.execute(
            "UPDATE stock_posting_book SET effective_from=$2,method='fifo',opening_id=$3 WHERE id=$1",
            &[&b.f.book, &b.f.today, &opening],
        )
        .await
        .unwrap();
        tx.invalidate_all().await.unwrap();
        let before = b.travel(&mut tx, "Pacific/Pago_Pago").await;
        assert!(before < b.f.today);
        let (order, billed) = b.order(&mut tx, 10).await;
        let (_, unbilled) = b.order(&mut tx, 4).await;
        for receipt in [&billed, &unbilled] {
            receipt
                .call::<_, ()>(&mut tx, "button_validate", ())
                .await
                .unwrap();
        }
        let sold = b.deliver(&mut tx, &billed).await;
        let bill = document(&mut tx, &order, "action_create_vendor_bill", "account.move").await;
        bill.write(
            &mut tx,
            RawVals::new()
                .set_cell("date", Cell::Date(before))
                .set_cell("invoice_date", Cell::Date(before)),
        )
        .await
        .unwrap();
        bill.call::<_, ()>(&mut tx, "action_post", ())
            .await
            .unwrap();
        assert_eq!(posted(&mut tx, b.expense).await, whole(1_000_000));
        assert_eq!(posted(&mut tx, b.stock).await, Decimal::ZERO);

        // Thirteen units are on hand when the book starts, at another cost than they were bought for.
        b.travel(&mut tx, "Pacific/Kiritimati").await;
        preserve_movement_day(&mut tx).await;
        let start = create(
            &mut tx,
            "stock.cost.adjustment",
            RawVals::new()
                .set_cell("name", text("Opening"))
                .set_cell("company_id", Cell::Id(b.f.company))
                .set_cell("product_id", Cell::Id(b.f.item))
                .set_cell("date", Cell::Date(b.f.today))
                .set_cell("kind", text("opening"))
                .set_cell("quantity", Cell::Decimal(whole(13)))
                .set_cell("amount", Cell::Decimal(whole(13 * 90_000)))
                .set_cell("reason", text("Counted on the first day")),
        )
        .await;
        start
            .call::<_, ()>(&mut tx, "action_submit", ())
            .await
            .unwrap();
        b.approve(&mut tx, &start).await;

        // Against the account of the old bill, which the vendor credit then reduces.
        b.give_back(&mut tx, &billed, 2).await;
        assert_eq!(posted(&mut tx, b.expense).await, whole(1_180_000));
        b.credit(&mut tx, &bill, 2, UNIT_PRICE).await;
        assert_eq!(posted(&mut tx, b.expense).await, whole(980_000));
        // Without a bill, against the account that the coming bill uses.
        b.give_back(&mut tx, &unbilled, 1).await;
        // From the customer, against the cost of sales.
        b.give_back(&mut tx, &sold, 1).await;
        b.balances(
            &mut tx,
            [
                ("stock", b.stock, 11 * 90_000),
                ("goods received", b.clearing, 90_000),
                ("cost of sales", b.cost, -90_000),
                ("variance", b.variance, 0),
            ],
        )
        .await;
        let left = tx
            .query(
                "SELECT p.quantity,p.value,(SELECT sum(l.quantity) FROM stock_cost_open_layer l
                                            WHERE l.book_id=p.book_id AND l.product_id=p.product_id)
                 FROM stock_cost_pool p WHERE p.book_id=$1 AND p.product_id=$2",
                &[&b.f.book, &b.f.item],
            )
            .await
            .unwrap()
            .remove(0);
        assert_eq!(left.get::<_, Decimal>(0), whole(11));
        assert_eq!(left.get::<_, Decimal>(1), whole(11 * 90_000));
        assert_eq!(left.get::<_, Decimal>(2), whole(11));
        // The returned unit can be sold again.
        b.deliver(&mut tx, &billed).await;
        assert_eq!(posted(&mut tx, b.cost).await, Decimal::ZERO);
        assert_eq!(posted(&mut tx, b.stock).await, whole(10 * 90_000));
    });
}

#[test]
fn goods_brought_back_to_another_warehouse_enter_it_at_their_original_cost() {
    run(|| async {
        let (_db, b, mut tx) = Buyer::setup().await;
        // One cost pool for each warehouse, and a stock account of its own for the second one.
        tx.execute(
            "UPDATE stock_posting_book SET cost_scope='site' WHERE id=$1",
            &[&b.f.book],
        )
        .await
        .unwrap();
        tx.invalidate_all().await.unwrap();
        // An order takes the only warehouse by itself, so it comes before the second one.
        let (order, receipt) = b.order(&mut tx, 10).await;
        let store = create(
            &mut tx,
            "stock.warehouse",
            RawVals::new()
                .set_cell("name", text("Second store"))
                .set_cell("code", text("WH2"))
                .set_cell("company_id", Cell::Id(b.f.company)),
        )
        .await;
        let second = account(&mut tx, b.f.company, "INV1503", "asset_current").await;
        b.f.publish(
            &mut tx,
            b.f.rule("Second store")
                .set_cell("site_id", Cell::Id(store.int().unwrap()))
                .set_cell("asset_id", Cell::Id(second)),
        )
        .await;
        receipt
            .call::<_, ()>(&mut tx, "button_validate", ())
            .await
            .unwrap();
        let sold = b.deliver(&mut tx, &receipt).await;
        let back = document(&mut tx, &sold, "action_return", "stock.picking").await;
        let shelf = store.cell(&mut tx, "lot_stock_id").await.unwrap();
        back.write(&mut tx, RawVals::new().set_cell("location_dest_id", shelf))
            .await
            .unwrap();
        back.call::<_, ()>(&mut tx, "action_return_all", ())
            .await
            .unwrap();
        back.call::<_, ()>(&mut tx, "action_assign", ())
            .await
            .unwrap();
        back.call::<_, ()>(&mut tx, "button_validate", ())
            .await
            .unwrap();
        b.balances(
            &mut tx,
            [
                ("first store", b.stock, 900_000),
                ("second store", second, 100_000),
                ("goods received", b.clearing, -1_000_000),
                ("cost of sales", b.cost, 0),
            ],
        )
        .await;
        let held = tx
            .query(
                "SELECT quantity,value FROM stock_cost_pool
                 WHERE book_id=$1 AND product_id=$2 AND cost_site_id=$3",
                &[&b.f.book, &b.f.item, &store.int().unwrap()],
            )
            .await
            .unwrap()
            .remove(0);
        assert_eq!(held.get::<_, Decimal>(0), whole(1));
        assert_eq!(held.get::<_, Decimal>(1), whole(100_000));

        // A lower bill still settles. Its share of the returned unit stays in the cost of sales.
        let bill = b.bill(&mut tx, &order, 90_000).await;
        let request = b.review(&mut tx, &bill).await;
        b.approve(&mut tx, &request).await;
        b.balances(
            &mut tx,
            [
                ("first store", b.stock, 810_000),
                ("second store", second, 100_000),
                ("goods received", b.clearing, 0),
                ("cost of sales", b.cost, -10_000),
            ],
        )
        .await;
    });
}

#[path = "inventory_tax.rs"]
mod inventory_tax;
