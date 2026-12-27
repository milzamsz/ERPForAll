// SPDX-License-Identifier: MIT OR Apache-2.0
//! Openings, standard prices and closes that are posted before or after the movements of a product.
use super::*;
use erp_addon_stock::{QuantChange, QuantKey, apply_quant_changes};

impl Buyer {
    /// Count goods into the warehouse without a movement, as they were there before the book.
    async fn on_hand(&self, tx: &mut Transaction, quantity: i64) {
        let key = QuantKey::new(self.f.company, self.f.item, self.warehouse(tx).await.0);
        apply_quant_changes(tx, &[QuantChange::new(key, whole(quantity), Decimal::ZERO)])
            .await
            .unwrap();
    }

    /// The stock location and the delivery operation of the warehouse.
    async fn warehouse(&self, tx: &mut Transaction) -> (i64, i64) {
        let row = tx
            .query(
                "SELECT lot_stock_id,out_type_id FROM stock_warehouse WHERE company_id=$1 ORDER BY id LIMIT 1",
                &[&self.f.company],
            )
            .await
            .unwrap()
            .remove(0);
        (row.get(0), row.get(1))
    }

    async fn sell(&self, tx: &mut Transaction, quantity: i64) -> Records {
        let (bin, operation) = self.warehouse(tx).await;
        let customer = xid(tx, "stock", "stock_location_customers").await;
        let delivery = create(
            tx,
            "stock.picking",
            RawVals::new()
                .set_cell("company_id", Cell::Id(self.f.company))
                .set_cell("picking_type_id", Cell::Id(operation))
                .set_cell("location_id", Cell::Id(bin))
                .set_cell("location_dest_id", Cell::Id(customer))
                .set_commands(
                    "move_ids",
                    [Command::Create(
                        RawVals::new()
                            .set_cell("product_id", Cell::Id(self.f.item))
                            .set_cell("product_uom_qty", Cell::Decimal(whole(quantity))),
                    )],
                ),
        )
        .await;
        for step in ["action_assign", "button_validate"] {
            delivery.call::<_, ()>(tx, step, ()).await.unwrap();
        }
        self.hand_over(tx, self.operator).await;
        delivery
    }

    async fn purchase(&self, tx: &mut Transaction, quantity: i64, price: i64) {
        let (_, receipt) = self.f.buy(tx, quantity, price, RawVals::new()).await;
        receipt
            .call::<_, ()>(tx, "button_validate", ())
            .await
            .unwrap();
        self.hand_over(tx, self.operator).await;
    }

    /// Close the period of the product through this day with two people.
    async fn close(&self, tx: &mut Transaction, day: Date) -> Records {
        let close = self.draft(tx, "period_close", day, 0, 0).await;
        self.submit(tx, &close).await;
        self.approve(tx, &close).await;
        close
    }

    async fn draft(
        &self,
        tx: &mut Transaction,
        kind: &str,
        day: Date,
        quantity: i64,
        amount: i64,
    ) -> Records {
        create(
            tx,
            "stock.cost.adjustment",
            RawVals::new()
                .set_cell("name", text(kind))
                .set_cell("company_id", Cell::Id(self.f.company))
                .set_cell("product_id", Cell::Id(self.f.item))
                .set_cell("date", Cell::Date(day))
                .set_cell("kind", text(kind))
                .set_cell("quantity", Cell::Decimal(whole(quantity)))
                .set_cell("amount", Cell::Decimal(whole(amount)))
                .set_cell("reason", text("Approved price list and count sheet")),
        )
        .await
    }

    async fn submit(&self, tx: &mut Transaction, request: &Records) {
        request
            .call::<_, ()>(tx, "action_submit", ())
            .await
            .unwrap();
    }

    /// The reviewer tries to approve this request and reads why it is not possible.
    async fn denied(&self, tx: &mut Transaction, request: &Records) -> String {
        self.hand_over(tx, self.reviewer).await;
        let request = tx
            .env()
            .records("stock.cost.adjustment")
            .unwrap()
            .browse(request.ids())
            .unwrap();
        let reason = tx
            .savepoint(async |tx| request.call::<_, ()>(tx, "action_approve", ()).await)
            .await
            .unwrap_err()
            .to_string();
        self.hand_over(tx, self.operator).await;
        reason
    }

    /// Quantity, value and last posting date of the product.
    async fn pool(&self, tx: &mut Transaction) -> (Decimal, Decimal, Date) {
        let row = tx
            .query(
                "SELECT quantity,value,last_date FROM stock_cost_pool WHERE book_id=$1 AND product_id=$2",
                &[&self.f.book, &self.f.item],
            )
            .await
            .unwrap()
            .remove(0);
        (row.get(0), row.get(1), row.get(2))
    }
}

/// A company with this costing method that lives behind UTC, so that a test can reach the next day.
async fn costed(method: &str) -> (erp_testkit::TestDb, Buyer, Transaction) {
    let (db, mut b, mut tx) = Buyer::setup().await;
    let opening = account(&mut tx, b.f.company, "INV3000", "equity").await;
    tx.execute(
        "UPDATE stock_posting_book SET method=$3,opening_id=$2 WHERE id=$1",
        &[&b.f.book, &opening, &method],
    )
    .await
    .unwrap();
    tx.invalidate_all().await.unwrap();
    b.f.today = b.travel(&mut tx, "Pacific/Pago_Pago").await;
    (db, b, tx)
}

async fn item(tx: &mut Transaction) -> i64 {
    create(
        tx,
        "product.product",
        RawVals::new()
            .set_cell("name", text("Standard component"))
            .set_cell("type", text("consu"))
            .set_cell("is_storable", Cell::Bool(true)),
    )
    .await
    .int()
    .unwrap()
}

#[test]
fn the_opening_stock_is_entered_after_the_standard_price() {
    run(|| async {
        let (_db, mut b, mut tx) = costed("standard").await;
        let start = Date::from_days(b.f.today.days() - 2);
        let mut sold = 0;
        // The count agrees with the standard price, and then it does not.
        for amount in [500_000, 450_000] {
            b.f.item = item(&mut tx).await;
            b.on_hand(&mut tx, 10).await;
            let price = b
                .draft(&mut tx, "standard_revaluation", b.f.today, 0, 50_000)
                .await;
            b.submit(&mut tx, &price).await;
            b.approve(&mut tx, &price).await;
            assert_eq!(
                b.pool(&mut tx).await,
                (Decimal::ZERO, Decimal::ZERO, b.f.today)
            );

            let before = posted(&mut tx, b.variance).await;
            let opening = b.draft(&mut tx, "opening", start, 10, amount).await;
            b.submit(&mut tx, &opening).await;
            b.approve(&mut tx, &opening).await;
            assert_eq!(
                b.pool(&mut tx).await,
                (whole(10), whole(500_000), b.f.today)
            );
            assert_eq!(
                posted(&mut tx, b.variance).await - before,
                whole(amount - 500_000)
            );
            let again = b.draft(&mut tx, "opening", start, 10, amount).await;
            b.submit(&mut tx, &again).await;
            let reason = b.denied(&mut tx, &again).await;
            assert!(reason.contains("only once"), "{reason}");

            b.sell(&mut tx, 1).await;
            sold += 1;
            assert_eq!(b.pool(&mut tx).await, (whole(9), whole(450_000), b.f.today));
            assert_eq!(posted(&mut tx, b.cost).await, whole(sold * 50_000));
        }

        // Goods that came with a receipt are not opening stock.
        b.f.item = item(&mut tx).await;
        let price = b
            .draft(&mut tx, "standard_revaluation", start, 0, 50_000)
            .await;
        b.submit(&mut tx, &price).await;
        b.approve(&mut tx, &price).await;
        let (_, receipt) = b.order(&mut tx, 3).await;
        receipt
            .call::<_, ()>(&mut tx, "button_validate", ())
            .await
            .unwrap();
        let opening = b.draft(&mut tx, "opening", start, 3, 150_000).await;
        b.submit(&mut tx, &opening).await;
        let reason = b.denied(&mut tx, &opening).await;
        assert!(reason.contains("must precede movements"), "{reason}");
        assert_eq!(b.pool(&mut tx).await, (whole(3), whole(150_000), b.f.today));
    });
}

#[test]
fn correcting_an_opening_follows_both_stock_and_goods_already_sold() {
    run(|| async {
        for method in ["average", "fifo"] {
            let (_db, b, mut tx) = costed(method).await;
            b.on_hand(&mut tx, 100).await;
            let opening = b
                .draft(&mut tx, "opening", b.f.today, 100, 100_000_000)
                .await;
            b.submit(&mut tx, &opening).await;
            b.approve(&mut tx, &opening).await;
            let row = tx.query(
                "SELECT id,counterpart_account_id FROM stock_cost_distribution WHERE adjustment_id=$1 AND event='opening'",
                &[&opening.int().unwrap()],
            ).await.unwrap().remove(0);
            let source: i64 = row.get(0);
            let clearing: i64 = row.get(1);
            b.sell(&mut tx, 10).await;
            let correction = b
                .draft(&mut tx, "landed_cost", b.f.today, 0, -90_000_000)
                .await;
            correction
                .write(
                    &mut tx,
                    RawVals::new().set_cell("receipt_id", Cell::Id(source)),
                )
                .await
                .unwrap();
            b.submit(&mut tx, &correction).await;
            b.approve(&mut tx, &correction).await;
            b.approve(&mut tx, &correction).await;
            assert_eq!(
                b.pool(&mut tx).await,
                (whole(90), whole(9_000_000), b.f.today)
            );
            assert_eq!(posted(&mut tx, b.cost).await, whole(1_000_000));
            assert_eq!(posted(&mut tx, clearing).await, whole(-10_000_000));
            b.sell(&mut tx, 1).await;
            assert_eq!(
                b.pool(&mut tx).await,
                (whole(89), whole(8_900_000), b.f.today)
            );
            let excess = b
                .draft(&mut tx, "landed_cost", b.f.today, 0, -10_000_001)
                .await;
            excess
                .write(
                    &mut tx,
                    RawVals::new().set_cell("receipt_id", Cell::Id(source)),
                )
                .await
                .unwrap();
            b.submit(&mut tx, &excess).await;
            assert!(
                b.denied(&mut tx, &excess)
                    .await
                    .contains("exceeds the original")
            );
        }
    });
}

#[test]
fn an_adjustment_waits_for_its_date_and_the_goods_keep_moving() {
    run(|| async {
        let (_db, b, mut tx) = costed("standard").await;
        b.on_hand(&mut tx, 10).await;
        let opening = b.draft(&mut tx, "opening", b.f.today, 10, 500_000).await;
        b.submit(&mut tx, &opening).await;
        b.approve(&mut tx, &opening).await;

        let ahead = Date::from_days(b.f.today.days() + 1);
        let price = b
            .draft(&mut tx, "standard_revaluation", ahead, 0, 60_000)
            .await;
        let early = tx
            .savepoint(async |tx| price.call::<_, ()>(tx, "action_submit", ()).await)
            .await
            .unwrap_err()
            .to_string();
        assert!(
            early.contains("still ahead") && early.contains(&ahead.to_string()),
            "{early}"
        );
        // A request that was submitted before the rule waits as well.
        tx.execute(
            "UPDATE stock_cost_adjustment SET state='submitted',submitted_by=$2 WHERE id=$1",
            &[&price.int().unwrap(), &b.operator],
        )
        .await
        .unwrap();
        tx.invalidate_all().await.unwrap();
        let early = b.denied(&mut tx, &price).await;
        assert!(early.contains("still ahead"), "{early}");
        b.sell(&mut tx, 1).await;
        assert_eq!(b.pool(&mut tx).await, (whole(9), whole(450_000), b.f.today));

        let arrived = b.travel(&mut tx, "Pacific/Kiritimati").await;
        assert!(arrived >= ahead);
        b.approve(&mut tx, &price).await;
        assert_eq!(b.pool(&mut tx).await, (whole(9), whole(540_000), ahead));
        b.sell(&mut tx, 1).await;
        assert_eq!(b.pool(&mut tx).await, (whole(8), whole(480_000), arrived));
    });
}

/// Check the fiscal close of a period that ends on this day.
async fn fiscal_close(tx: &mut Transaction, company: i64, end: Date) -> erp_sdk::Result<()> {
    tx.savepoint(async |tx| {
        let period: i64 = tx
            .query(
                "UPDATE account_fiscal_period SET date_to=$2
                 WHERE company_id=$1 AND kind='regular' AND $2 BETWEEN date_from AND date_to RETURNING id",
                &[&company, &end],
            )
            .await
            .unwrap()[0]
            .get(0);
        tx.invalidate_all().await?;
        tx.env()
            .records("account.fiscal.period")?
            .browse([period])?
            .call(tx, "_check_subledger_close", ())
            .await
    })
    .await
}

#[test]
fn a_correction_and_the_part_that_followed_the_goods_share_one_date() {
    run(|| async {
        for method in ["fifo", "average"] {
            let (_db, b, mut tx) = costed(method).await;
            let transfers = account(&mut tx, b.f.company, "INV2150", "liability_current").await;
            tx.execute(
                "UPDATE stock_posting_book SET cost_scope='site',landed_cost_id=$2 WHERE id=$1",
                &[&b.f.book, &transfers],
            )
            .await
            .unwrap();
            tx.invalidate_all().await.unwrap();
            // Confirm the receipt at the main warehouse before opening the second one.
            let (order, receipt) = b.order(&mut tx, 10).await;
            let branch = create(
                &mut tx,
                "stock.warehouse",
                RawVals::new()
                    .set_cell("name", text("Branch"))
                    .set_cell("code", text("BR"))
                    .set_cell("company_id", Cell::Id(b.f.company)),
            )
            .await;
            receipt
                .call::<_, ()>(&mut tx, "button_validate", ())
                .await
                .unwrap();
            let stock = receipt.related(&mut tx, "location_dest_id").await.unwrap();
            let main = stock.related(&mut tx, "warehouse_id").await.unwrap();
            let internal = main.cell(&mut tx, "int_type_id").await.unwrap();
            let shop = branch.related(&mut tx, "lot_stock_id").await.unwrap();
            let shop = shop.int().unwrap();
            b.f.transfer(&mut tx, internal, stock.int().unwrap(), shop)
                .await;
            let bill = b.bill(&mut tx, &order, 110_000).await;
            let request = b.review(&mut tx, &bill).await;

            // Only the branch moves goods before the approval on the next day.
            let approval = b.travel(&mut tx, "Pacific/Kiritimati").await;
            assert!(approval > b.f.today);
            let out = branch.cell(&mut tx, "out_type_id").await.unwrap();
            let customer = xid(&mut tx, "stock", "stock_location_customers").await;
            b.f.transfer(&mut tx, out, shop, customer).await;
            b.approve(&mut tx, &request).await;
            let entries = tx
                .query(
                    "SELECT m.date FROM stock_cost_adjustment a JOIN account_move m ON m.id=a.account_move_id
                     WHERE a.product_id=$1 AND a.state='posted'",
                    &[&b.f.item],
                )
                .await
                .unwrap();
            let dates: Vec<Date> = entries.iter().map(|row| row.get(0)).collect();
            assert_eq!(dates, [approval; 2], "{method}");
            b.balances(
                &mut tx,
                [
                    ("stock", b.stock, 990_000),
                    ("goods received", b.clearing, 0),
                    ("cost of sales", b.cost, 110_000),
                    ("transfers", transfers, 0),
                ],
            )
            .await;
        }
    });
}

#[test]
fn a_period_is_closed_after_the_goods_moved_in_the_next_one() {
    run(|| async {
        let (_db, mut b, mut tx) = costed("periodic_average").await;
        let end = b.f.today;
        let kept = b.f.item;
        let (gone, idle) = (item(&mut tx).await, item(&mut tx).await);
        let mut sold = Vec::new();
        // Twenty units cost 130,000 on average, and ten left at 100,000 before the price rose.
        for product in [kept, gone] {
            b.f.item = product;
            b.purchase(&mut tx, 10, 100_000).await;
            sold.push(b.sell(&mut tx, 10).await);
            b.purchase(&mut tx, 10, 160_000).await;
            assert_eq!(b.pool(&mut tx).await, (whole(10), whole(1_600_000), end));
        }
        b.f.item = idle;
        b.purchase(&mut tx, 10, 100_000).await;

        let next = b.travel(&mut tx, "Pacific/Kiritimati").await;
        b.f.item = kept;
        b.sell(&mut tx, 1).await;
        b.give_back(&mut tx, &sold[0], 1).await;
        b.hand_over(&mut tx, b.operator).await;
        assert_eq!(b.pool(&mut tx).await, (whole(10), whole(1_540_000), next));
        // The correction covers the nine units that stayed with the customer.
        let settled = (whole(10), whole(1_270_000), next);
        let close = b.draft(&mut tx, "period_close", end, 0, 0).await;
        let Value::Json(notice) = action(&close, &mut tx, "action_preview_close").await else {
            unreachable!("The preview is a notification")
        };
        let notice = notice["params"]["message"].as_str().unwrap().to_owned();
        assert!(notice.contains("1330000"), "{notice}");
        b.submit(&mut tx, &close).await;
        b.approve(&mut tx, &close).await;
        assert_eq!(b.pool(&mut tx).await, settled);
        let entry: Date = tx
            .query(
                "SELECT m.date FROM stock_cost_adjustment a JOIN account_move m ON m.id=a.account_move_id
                 WHERE a.id=$1 AND a.state='posted'",
                &[&close.int().unwrap()],
            )
            .await
            .unwrap()[0]
            .get(0);
        assert_eq!(entry, end);
        // Nothing else was posted, so the close can be taken back and repeated.
        let undo = b.draft(&mut tx, "period_reopen", end, 0, 0).await;
        undo.write(
            &mut tx,
            RawVals::new().set_cell("reverses_id", Cell::Id(close.int().unwrap())),
        )
        .await
        .unwrap();
        b.submit(&mut tx, &undo).await;
        b.approve(&mut tx, &undo).await;
        assert_eq!(b.pool(&mut tx).await, (whole(10), whole(1_540_000), next));
        b.close(&mut tx, end).await;
        assert_eq!(b.pool(&mut tx).await, settled);

        // The second product is sold out before its close. The next close takes up the difference,
        // and the product can be bought and sold until then.
        b.f.item = gone;
        b.sell(&mut tx, 10).await;
        assert_eq!(b.pool(&mut tx).await, (Decimal::ZERO, Decimal::ZERO, next));
        b.close(&mut tx, end).await;
        assert_eq!(
            b.pool(&mut tx).await,
            (Decimal::ZERO, whole(-300_000), next)
        );
        b.purchase(&mut tx, 1, 100_000).await;
        b.sell(&mut tx, 1).await;
        b.close(&mut tx, next).await;
        assert_eq!(b.pool(&mut tx).await, (Decimal::ZERO, Decimal::ZERO, next));
        b.balances(
            &mut tx,
            [
                ("stock", b.stock, 1_270_000 + 1_000_000),
                ("cost of sales", b.cost, 1_330_000 + 2_700_000),
                ("variance", b.variance, 0),
                ("goods received", b.clearing, -6_300_000),
            ],
        )
        .await;

        // The third product has a movement in the old period and only a later close.
        let open = fiscal_close(&mut tx, b.f.company, end)
            .await
            .unwrap_err()
            .to_string();
        assert!(open.contains("periodic weighted average"), "{open}");
        b.f.item = idle;
        b.close(&mut tx, next).await;
        let late = b.draft(&mut tx, "period_close", end, 0, 0).await;
        b.submit(&mut tx, &late).await;
        let reason = b.denied(&mut tx, &late).await;
        assert!(reason.contains("closed or measured through"), "{reason}");
        late.call::<_, ()>(&mut tx, "action_withdraw", ())
            .await
            .unwrap();
        fiscal_close(&mut tx, b.f.company, end).await.unwrap();
    });
}

async fn selected(tx: &mut Transaction, action: &str, model: &str, ids: &[i64]) -> Value {
    let action = xid(tx, "valuation", action).await;
    tx.env()
        .records("ir.actions.server")
        .unwrap()
        .call(tx, "erp_run", (action, model.to_owned(), ids.to_vec()))
        .await
        .unwrap()
}

#[test]
fn opening_list_actions_keep_each_review_separate_when_a_count_is_wrong() {
    run(|| async {
        let (_db, mut b, mut tx) = costed("average").await;
        let mut ids = Vec::new();
        for qty in [10, 9, 10] {
            b.f.item = item(&mut tx).await;
            b.on_hand(&mut tx, 10).await;
            ids.push(
                b.draft(&mut tx, "opening", b.f.today, qty, qty * 50_000)
                    .await
                    .int()
                    .unwrap(),
            );
        }
        let model = "stock.cost.adjustment";
        selected(&mut tx, "action_submit_inventory", model, &ids).await;
        b.hand_over(&mut tx, b.reviewer).await;
        let Value::Json(result) = selected(&mut tx, "action_approve_inventory", model, &ids).await
        else {
            panic!("Expected an inventory review summary")
        };
        let message = result["params"]["message"].as_str().unwrap();
        assert!(
            message.contains("Processed 2. Failed 1.") && message.contains("Standard component"),
            "{message}"
        );
        let state = tx.query("SELECT state, submitted_by::bigint,approved_by::bigint FROM stock_cost_adjustment WHERE id=ANY($1) ORDER BY id", &[&ids]).await.unwrap();
        assert_eq!(state.len(), 3);
        for (r, expected) in state.iter().zip(["posted", "submitted", "posted"]) {
            assert_eq!(r.get::<_, String>(0), expected);
            assert_eq!(r.get::<_, i64>(1), b.operator);
            assert_eq!(
                r.get::<_, Option<i64>>(2),
                (expected == "posted").then_some(b.reviewer)
            );
        }
        selected(&mut tx, "action_approve_inventory", model, &ids).await;
        assert_eq!(posted(&mut tx, b.stock).await, whole(1_000_000));
    });
}

#[test]
fn prepare_period_closes_only_for_missing_periodic_pools() {
    run(|| async {
        let (_db, mut b, mut tx) = costed("periodic_average").await;
        let end = b.f.today;
        let mut products = Vec::new();
        for _ in 0..3 {
            b.f.item = item(&mut tx).await;
            products.push(b.f.item);
            b.purchase(&mut tx, 10, 100_000).await;
        }
        b.close(&mut tx, end).await;
        b.f.item = products[1];
        b.draft(&mut tx, "period_close", end, 0, 0).await;
        assert!(fiscal_close(&mut tx, b.f.company, end).await.is_err());
        // Simulate month-end for the preparation action only. Posting checks
        // the complete company calendar against its configured fiscal year.
        let row = tx
            .query(
                "SELECT id,date_to FROM account_fiscal_period
             WHERE company_id=$1 AND kind='regular' AND $2 BETWEEN date_from AND date_to",
                &[&b.f.company, &end],
            )
            .await
            .unwrap()
            .remove(0);
        let period: i64 = row.get(0);
        let month_end: Date = row.get(1);
        tx.execute(
            "UPDATE account_fiscal_period SET date_to=$2 WHERE id=$1",
            &[&period, &end],
        )
        .await
        .unwrap();
        tx.invalidate_all().await.unwrap();
        for _ in 0..2 {
            selected(
                &mut tx,
                "action_prepare_inventory_closes",
                "account.fiscal.period",
                &[period],
            )
            .await;
        }
        tx.execute(
            "UPDATE account_fiscal_period SET date_to=$2 WHERE id=$1",
            &[&period, &month_end],
        )
        .await
        .unwrap();
        tx.invalidate_all().await.unwrap();
        let drafts=tx.query("SELECT id,product_id FROM stock_cost_adjustment WHERE kind='period_close' AND date=$1 AND state='draft' ORDER BY product_id",&[&end]).await.unwrap();
        assert_eq!(drafts.len(), 2);
        assert_eq!(drafts[0].get::<_, i64>(1), products[0]);
        assert_eq!(drafts[1].get::<_, i64>(1), products[1]);
        let ids = [drafts[0].get(0), drafts[1].get(0)];
        for action in ["action_submit_inventory", "action_approve_inventory"] {
            if action == "action_approve_inventory" {
                b.hand_over(&mut tx, b.reviewer).await;
            }
            let Value::Json(result) =
                selected(&mut tx, action, "stock.cost.adjustment", &ids).await
            else {
                panic!("Expected an inventory review summary")
            };
            let message = result["params"]["message"].as_str().unwrap();
            assert!(
                message.contains("Processed 2. Failed 0."),
                "{action}: {message}"
            );
        }
        fiscal_close(&mut tx, b.f.company, end).await.unwrap();
    });
}

#[test]
fn a_bill_spanning_activation_clears_only_the_new_receipt_against_grni() {
    run(|| async {
        let (_db, b, mut tx) = costed("average").await;
        let start = b.travel(&mut tx, "Pacific/Kiritimati").await;
        let opening_account:i64=tx.query(
            "UPDATE stock_posting_book SET effective_from=$2 WHERE id=$1 RETURNING opening_id::bigint",
            &[&b.f.book,&start],
        ).await.unwrap()[0].get(0);
        tx.invalidate_all().await.unwrap();
        assert!(b.travel(&mut tx, "Pacific/Pago_Pago").await < start);
        let (order, receipt) = b.order(&mut tx, 100).await;
        let rest = b.receive(&mut tx, &receipt, 60).await;
        b.travel(&mut tx, "Pacific/Kiritimati").await;
        preserve_movement_day(&mut tx).await;
        let opening = b.draft(&mut tx, "opening", start, 60, 6_000_000).await;
        b.submit(&mut tx, &opening).await;
        b.approve(&mut tx, &opening).await;
        rest.call::<_, ()>(&mut tx, "button_validate", ())
            .await
            .unwrap();
        assert_eq!(posted(&mut tx, b.clearing).await, whole(-4_000_000));
        assert_eq!(posted(&mut tx, opening_account).await, whole(-6_000_000));
        let bill = b.bill(&mut tx, &order, UNIT_PRICE).await;
        let id = bill.int().unwrap();
        let rows = tx
            .query(
                "SELECT h.quantity,h.value,h.opening_quantity,h.opening_value,m.state
             FROM stock_cost_bill_clearing h JOIN account_move m ON m.id=h.opening_move_id
             WHERE h.bill_id=$1",
                &[&id],
            )
            .await
            .unwrap();
        assert_eq!(rows.len(), 1);
        for (i, expected) in [40, 4_000_000, 60, 6_000_000].into_iter().enumerate() {
            assert_eq!(rows[0].get::<_, Decimal>(i), whole(expected));
        }
        assert_eq!(rows[0].get::<_, String>(4), "posted");
        assert_eq!(posted(&mut tx, b.clearing).await, Decimal::ZERO);
        assert_eq!(posted(&mut tx, opening_account).await, Decimal::ZERO);
        b.settled(&mut tx, &bill).await;
        // The entire credit restores both accounts. Billing again consumes the same
        // pre-activation quantity just once.
        b.credit(&mut tx, &bill, 100, UNIT_PRICE).await;
        assert_eq!(posted(&mut tx, b.clearing).await, whole(-4_000_000));
        assert_eq!(posted(&mut tx, opening_account).await, whole(-6_000_000));
        let replacement = b.bill(&mut tx, &order, UNIT_PRICE).await;
        assert_eq!(posted(&mut tx, b.clearing).await, Decimal::ZERO);
        assert_eq!(posted(&mut tx, opening_account).await, Decimal::ZERO);
        b.settled(&mut tx, &replacement).await;
    });
}
