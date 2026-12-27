// SPDX-License-Identifier: MIT OR Apache-2.0
//! What an order puts into stock and work in progress, and how its cost is settled.
use super::*;
use erp_addon_stock::{QuantChange, QuantKey, apply_quant_changes};
use erp_sdk::prelude::Result;

const MATERIAL_PRICE: i64 = 50_000;

struct Plant {
    f: Config,
    orm: erp_orm::Orm,
    wip: i64,
    warehouse: i64,
    preparer: i64,
    manager: i64,
}

struct Order {
    record: Records,
    product: i64,
    component: i64,
    output: i64,
}

/// A factory with moving average costs whose book started five days ago.
async fn plant() -> (erp_testkit::TestDb, Plant, Transaction) {
    let (db, p, mut tx) = plant_from(-5).await;
    p.assign_wip(&mut tx, p.f.today).await;
    (db, p, tx)
}

async fn plant_from(days: i32) -> (erp_testkit::TestDb, Plant, Transaction) {
    let (db, initial) = installed(&["mrp_valuation", "purchase_stock", "approvals"], false).await;
    let mut tx = erp_testkit::begin_audited_fixture(&initial, SUPERUSER_ID)
        .await
        .unwrap();
    let company = xid(&mut tx, "base", "main_company").await;
    // The company lives behind UTC, so that a test can move it into the next day.
    timezone(&mut tx, company, "Pacific/Pago_Pago").await;
    let f = Config::starting(&mut tx, days).await;
    let accounting = xid(&mut tx, "account", "group_account_manager").await;
    let preparer = staff(&mut tx, company, accounting, "cost-preparer").await;
    let manager = staff(&mut tx, company, accounting, "cost-manager").await;
    let mut tx = operate(&db, &initial, tx, company).await;
    let orm = policy_orm(&db, &initial).await;
    let wip = account(&mut tx, company, "INV1400", "asset_current").await;
    let warehouse = tx
        .query(
            "SELECT id FROM stock_warehouse WHERE company_id=$1 ORDER BY id LIMIT 1",
            &[&company],
        )
        .await
        .unwrap()[0]
        .get(0);
    let plant = Plant {
        f,
        orm,
        wip,
        warehouse,
        preparer,
        manager,
    };
    (db, plant, tx)
}

async fn timezone(tx: &mut Transaction, company: i64, zone: &str) -> Date {
    tx.env()
        .records("res.company")
        .unwrap()
        .browse([company])
        .unwrap()
        .write(tx, RawVals::new().set_cell("tz", text(zone)))
        .await
        .unwrap();
    tx.flush().await.unwrap();
    erp_addon_base::company_calendar::business_date(tx, company)
        .await
        .unwrap()
}

impl Plant {
    /// Save the work so far. A transfer cannot start after other stock work in one transaction.
    async fn save(&self, tx: Transaction) -> Transaction {
        let user = tx.env().uid();
        self.sign_in(tx, user).await
    }

    /// Save the work so far and go on as this user. The approval inbox accepts no stand-in.
    async fn sign_in(&self, mut tx: Transaction, user: i64) -> Transaction {
        tx.commit().await.unwrap();
        self.begin(user).await
    }

    async fn begin(&self, user: i64) -> Transaction {
        self.orm
            .begin_with(
                UserId::new(user).unwrap(),
                Context::new().with_company_id(self.f.company),
            )
            .await
            .unwrap()
    }

    async fn assign_wip(&self, tx: &mut Transaction, day: Date) {
        self.f
            .ledger(tx)
            .write(
                tx,
                RawVals::new()
                    .set_cell("wip_id", Cell::Id(self.wip))
                    .set_cell("change_from", Cell::Date(day))
                    .set_cell("change_reason", text("Start production accounting")),
            )
            .await
            .unwrap();
    }

    async fn material(&self, tx: &mut Transaction, quantity: i64) {
        let (_, receipt) = self
            .f
            .buy(tx, quantity, MATERIAL_PRICE, RawVals::new())
            .await;
        receipt
            .call::<_, ()>(tx, "button_validate", ())
            .await
            .unwrap();
    }

    /// Release an order for a new product that takes two units of material each.
    async fn order(&self, tx: &mut Transaction, issue: &str, quantity: i64) -> Order {
        let product = create(
            tx,
            "product.product",
            RawVals::new()
                .set_cell("name", text("Assembled pump"))
                .set_cell("type", text("consu"))
                .set_cell("is_storable", Cell::Bool(true)),
        )
        .await
        .int()
        .unwrap();
        let bom = create(
            tx,
            "mrp.bom",
            RawVals::new()
                .set_cell("name", text("Assembled pump"))
                .set_cell("company_id", Cell::Id(self.f.company))
                .set_cell("product_id", Cell::Id(product))
                .set_cell("revision", text("1"))
                .set_cell(
                    "effective_from",
                    Cell::Date(Date::from_ymd(2024, 1, 1).unwrap()),
                ),
        )
        .await;
        for (item, role, units, method) in [
            (self.f.item, "component", 2, issue),
            (product, "primary", 1, "manual"),
        ] {
            create(
                tx,
                "mrp.bom.line",
                RawVals::new()
                    .set_cell("bom_id", Cell::Id(bom.int().unwrap()))
                    .set_cell("product_id", Cell::Id(item))
                    .set_cell("role", text(role))
                    .set_cell("quantity", Cell::Decimal(units.into()))
                    .set_cell("issue_method", text(method)),
            )
            .await;
        }
        bom.call::<_, ()>(tx, "action_publish", ()).await.unwrap();
        let record = create(
            tx,
            "mrp.production",
            RawVals::new()
                .set_cell("bom_id", Cell::Id(bom.int().unwrap()))
                .set_cell("warehouse_id", Cell::Id(self.warehouse))
                .set_cell("quantity", Cell::Decimal(quantity.into())),
        )
        .await;
        record
            .call::<_, ()>(tx, "action_release", ())
            .await
            .unwrap();
        let rows = tx
            .query(
                "SELECT id FROM mrp_material WHERE production_id=$1 ORDER BY role='primary'",
                &[&record.int().unwrap()],
            )
            .await
            .unwrap();
        assert_eq!(rows.len(), 2);
        Order {
            record,
            product,
            component: rows[0].get(0),
            output: rows[1].get(0),
        }
    }

    /// Prepare, submit and approve the settlement with two people. Returns the posted amounts.
    async fn settle(&self, tx: &mut Transaction, order: &Order) -> Vec<Decimal> {
        let accountant = order
            .record
            .with_user(self.preparer)
            // The accountant's clock is a day behind the company's after a change of `timezone`.
            .with_context([("tz", Value::str("Pacific/Pago_Pago"))]);
        accountant
            .call::<_, Value>(tx, "action_mrp_settle", ())
            .await
            .unwrap();
        let documents = order.documents(tx, "production_settlement", "draft").await;
        accountant
            .call::<_, ()>(tx, "action_submit_settlement", ())
            .await
            .unwrap();
        order
            .record
            .with_user(self.manager)
            .call::<_, ()>(tx, "action_approve_settlement", ())
            .await
            .unwrap();
        for document in documents.iter() {
            assert_eq!(document.cell(tx, "state").await.unwrap(), text("posted"));
        }
        amounts(tx, &documents).await
    }

    async fn approve(&self, tx: &mut Transaction, documents: &Records) {
        for (user, step) in [
            (self.preparer, "action_submit"),
            (self.manager, "action_approve"),
        ] {
            for document in documents.iter() {
                document
                    .with_user(user)
                    .call::<_, ()>(tx, step, ())
                    .await
                    .unwrap();
            }
        }
        for document in documents.iter() {
            assert_eq!(document.cell(tx, "state").await.unwrap(), text("posted"));
        }
    }

    /// Post a debit on work in progress and return its journal item.
    async fn debit_wip(&self, tx: &mut Transaction, amount: i64, day: Date) -> i64 {
        let code = format!("INV5{amount}");
        let credit = account(tx, self.f.company, &code, "expense").await;
        let journal: i64 = tx
            .query(
                "SELECT id FROM account_journal WHERE company_id=$1 AND code='IVAL'",
                &[&self.f.company],
            )
            .await
            .unwrap()[0]
            .get(0);
        let line = |account, balance: i64| {
            Command::Create(
                RawVals::new()
                    .set_cell("name", text("Wages of the assembly line"))
                    .set_cell("account_id", Cell::Id(account))
                    .set_cell("balance", Cell::Decimal(balance.into())),
            )
        };
        let entry = create(
            tx,
            "account.move",
            RawVals::new()
                .set_cell("company_id", Cell::Id(self.f.company))
                .set_cell("move_type", text("entry"))
                .set_cell("journal_id", Cell::Id(journal))
                .set_cell("date", Cell::Date(day))
                .set_commands("line_ids", [line(self.wip, amount), line(credit, -amount)]),
        )
        .await;
        entry.call::<_, ()>(tx, "action_post", ()).await.unwrap();
        tx.flush().await.unwrap();
        tx.query(
            "SELECT id FROM account_move_line WHERE move_id=$1 AND account_id=$2",
            &[&entry.int().unwrap(), &self.wip],
        )
        .await
        .unwrap()[0]
            .get(0)
    }

    /// The accountant records a charge. The result can act as any user.
    async fn charge(
        &self,
        tx: &mut Transaction,
        order: &Order,
        line: i64,
        amount: i64,
        day: Date,
    ) -> Result<Records> {
        let charges = tx
            .env()
            .records("mrp.cost.charge")
            .unwrap()
            .with_user(self.preparer);
        let vals = RawVals::new()
            .set_cell("name", text("Assembly wages"))
            .set_cell("production_id", Cell::Id(order.record.int().unwrap()))
            .set_cell("book_id", Cell::Id(self.f.book))
            .set_cell("source_line_id", Cell::Id(line))
            .set_cell("date", Cell::Date(day))
            .set_cell("amount", Cell::Decimal(amount.into()));
        let id = charges.create(tx, vec![vals]).await?.int()?;
        tx.env().records("mrp.cost.charge")?.browse([id])
    }

    /// One of the finished goods breaks.
    async fn scrap(&self, tx: &mut Transaction, order: &Order) {
        let bin: i64 = tx
            .query(
                "SELECT lot_stock_id FROM stock_warehouse WHERE id=$1",
                &[&self.warehouse],
            )
            .await
            .unwrap()[0]
            .get(0);
        let broken = self.f.purpose(tx, "Broken goods").await;
        let scrap = create(
            tx,
            "stock.scrap",
            RawVals::new()
                .set_cell("company_id", Cell::Id(self.f.company))
                .set_cell("product_id", Cell::Id(order.product))
                .set_cell("location_id", Cell::Id(bin))
                .set_cell("scrap_location_id", Cell::Id(broken))
                .set_cell("scrap_qty", Cell::Decimal(Decimal::ONE)),
        )
        .await;
        scrap
            .call::<_, ()>(tx, "action_validate", ())
            .await
            .unwrap();
    }

    async fn wip_balance(&self, tx: &mut Transaction) -> Decimal {
        tx.flush().await.unwrap();
        tx.query(
            "SELECT COALESCE(SUM(l.balance),0) FROM account_move_line l
             JOIN account_move m ON m.id=l.move_id WHERE l.account_id=$1 AND m.state='posted'",
            &[&self.wip],
        )
        .await
        .unwrap()[0]
            .get(0)
    }
}

impl Order {
    async fn post(
        &self,
        tx: &mut Transaction,
        kind: &str,
        material: i64,
        quantity: i64,
        original: Option<i64>,
    ) -> i64 {
        self.attempt(tx, kind, material, quantity, original)
            .await
            .unwrap()
    }

    async fn attempt(
        &self,
        tx: &mut Transaction,
        kind: &str,
        material: i64,
        quantity: i64,
        original: Option<i64>,
    ) -> Result<i64> {
        let event = create(
            tx,
            "mrp.event",
            RawVals::new()
                .set_cell("production_id", Cell::Id(self.record.int().unwrap()))
                .set_cell("material_id", Cell::Id(material))
                .set_cell("kind", text(kind))
                .set_cell("quantity", Cell::Decimal(quantity.into()))
                .set_cell("original_id", original.map_or(Cell::Null, Cell::Id))
                .set_cell("reason", text("Recorded on the shop floor")),
        )
        .await;
        event.call::<_, ()>(tx, "action_post", ()).await?;
        event.int()
    }

    async fn consume(&self, tx: &mut Transaction, quantity: i64) -> i64 {
        self.post(tx, "consume", self.component, quantity, None)
            .await
    }

    async fn produce(&self, tx: &mut Transaction, quantity: i64) -> i64 {
        self.post(tx, "produce", self.output, quantity, None).await
    }

    /// What every receipt of the finished product was worth when it came in, oldest first.
    async fn receipts(&self, tx: &mut Transaction) -> Vec<Decimal> {
        tx.query(
            "SELECT source_value FROM stock_cost_distribution
             WHERE product_id=$1 AND event='production_receipt' ORDER BY id",
            &[&self.product],
        )
        .await
        .unwrap()
        .iter()
        .map(|row| row.get(0))
        .collect()
    }

    async fn stock_value(&self, tx: &mut Transaction) -> Decimal {
        tx.query(
            "SELECT value FROM stock_cost_pool WHERE product_id=$1",
            &[&self.product],
        )
        .await
        .unwrap()[0]
            .get(0)
    }

    async fn documents(&self, tx: &mut Transaction, kind: &str, state: &str) -> Records {
        tx.flush().await.unwrap();
        let ids: Vec<i64> = tx
            .query(
                "SELECT a.id FROM stock_cost_adjustment a
                 JOIN stock_cost_distribution d ON d.id=a.receipt_id
                 JOIN mrp_event e ON e.move_id=d.move_id
                 WHERE e.production_id=$1 AND a.kind=$2 AND a.state=$3 ORDER BY a.id",
                &[&self.record.int().unwrap(), &kind, &state],
            )
            .await
            .unwrap()
            .iter()
            .map(|row| row.get(0))
            .collect();
        tx.env()
            .records("stock.cost.adjustment")
            .unwrap()
            .browse(ids)
            .unwrap()
    }

    async fn close(&self, tx: &mut Transaction) {
        self.record
            .call::<_, ()>(tx, "action_close", ())
            .await
            .unwrap();
        assert_eq!(self.record.cell(tx, "state").await.unwrap(), text("closed"));
    }
}

#[test]
fn a_second_manager_settles_a_short_order_and_the_order_closes() {
    run(|| async {
        let (_db, p, mut tx) = plant().await;
        p.material(&mut tx, 20).await;
        timezone(&mut tx, p.f.company, "Pacific/Kiritimati").await;
        let order = p.order(&mut tx, "manual", 10).await;
        order.consume(&mut tx, 20).await;
        order.produce(&mut tx, 8).await;
        assert_eq!(order.receipts(&mut tx).await, [800_000.into()]);
        assert_eq!(p.wip_balance(&mut tx).await, 200_000.into());
        order
            .record
            .call::<_, ()>(
                &mut tx,
                "action_close_short",
                ("Two pumps failed the pressure test".to_owned(),),
            )
            .await
            .unwrap();
        assert_eq!(p.settle(&mut tx, &order).await, [200_000.into()]);
        assert_eq!(order.stock_value(&mut tx).await, 1_000_000.into());
        assert_eq!(p.wip_balance(&mut tx).await, Decimal::ZERO);
        order.close(&mut tx).await;
    });
}

#[test]
fn a_settlement_is_approved_after_the_finished_goods_moved_on() {
    run(|| async {
        let (_db, p, mut tx) = plant().await;
        p.material(&mut tx, 20).await;
        let order = p.order(&mut tx, "manual", 10).await;
        order.consume(&mut tx, 20).await;
        order.produce(&mut tx, 8).await;
        order
            .record
            .call::<_, ()>(
                &mut tx,
                "action_close_short",
                ("Two pumps failed the pressure test".to_owned(),),
            )
            .await
            .unwrap();
        let accountant = order.record.with_user(p.preparer);
        step(&mut tx, &accountant, "action_mrp_settle").await;
        step(&mut tx, &accountant, "action_submit_settlement").await;
        let day = timezone(&mut tx, p.f.company, "Pacific/Kiritimati").await;
        p.scrap(&mut tx, &order).await;
        step(
            &mut tx,
            &order.record.with_user(p.manager),
            "action_approve_settlement",
        )
        .await;
        let settled = order
            .documents(&mut tx, "production_settlement", "posted")
            .await;
        assert_eq!(
            settled.cell(&mut tx, "date").await.unwrap(),
            Cell::Date(day)
        );
        // Eight pumps cost 125,000 each, and one of them is gone.
        assert_eq!(order.stock_value(&mut tx).await, 875_000.into());
        assert_eq!(p.wip_balance(&mut tx).await, Decimal::ZERO);
        order.close(&mut tx).await;
    });
}

#[test]
fn every_batch_enters_stock_at_the_cost_of_its_units() {
    run(|| async {
        let (_db, p, mut tx) = plant().await;
        p.material(&mut tx, 40).await;
        // Each output takes its own material.
        let order = p.order(&mut tx, "backflush", 10).await;
        for batches in 1..=2 {
            order.produce(&mut tx, 5).await;
            assert_eq!(
                order.receipts(&mut tx).await,
                vec![Decimal::from(500_000); batches]
            );
            assert_eq!(p.wip_balance(&mut tx).await, Decimal::ZERO);
        }
        assert!(p.settle(&mut tx, &order).await.is_empty());
        order.close(&mut tx).await;

        // Material that is recorded late limits the first batch, and the settlement evens it out.
        let order = p.order(&mut tx, "manual", 10).await;
        order.consume(&mut tx, 4).await;
        order.produce(&mut tx, 5).await;
        assert_eq!(p.wip_balance(&mut tx).await, Decimal::ZERO);
        order.consume(&mut tx, 16).await;
        order.produce(&mut tx, 5).await;
        assert_eq!(
            order.receipts(&mut tx).await,
            [200_000.into(), 800_000.into()]
        );
        assert_eq!(
            p.settle(&mut tx, &order).await,
            [300_000.into(), (-300_000).into()]
        );
        assert_eq!(order.stock_value(&mut tx).await, 1_000_000.into());
        assert_eq!(p.wip_balance(&mut tx).await, Decimal::ZERO);
        order.close(&mut tx).await;
    });
}

#[test]
fn a_batch_without_yield_is_scrapped_and_its_order_cancelled() {
    run(|| async {
        let (_db, p, mut tx) = plant().await;
        p.material(&mut tx, 20).await;
        let order = p.order(&mut tx, "manual", 10).await;
        let issue = order.consume(&mut tx, 20).await;
        assert_eq!(p.wip_balance(&mut tx).await, 1_000_000.into());
        order
            .post(&mut tx, "unbuild", order.component, 20, Some(issue))
            .await;
        order
            .post(&mut tx, "scrap", order.component, 20, None)
            .await;
        assert_eq!(p.wip_balance(&mut tx).await, Decimal::ZERO);

        let wages = p.debit_wip(&mut tx, 300_000, p.f.today).await;
        let charge = p
            .charge(&mut tx, &order, wages, 300_000, p.f.today)
            .await
            .unwrap();
        for charged in [true, false] {
            let cancelled = tx
                .savepoint(async |tx| {
                    order
                        .record
                        .call::<_, ()>(tx, "action_cancel", ("The glue did not set".to_owned(),))
                        .await
                })
                .await;
            if charged {
                let refused = cancelled.unwrap_err().to_string();
                assert!(refused.contains("Conversion charges"), "{refused}");
                charge.unlink(&mut tx).await.unwrap();
            } else {
                cancelled.unwrap();
            }
        }
        assert_eq!(
            order.record.cell(&mut tx, "state").await.unwrap(),
            text("cancel")
        );
        let refused = p
            .charge(&mut tx, &order, wages, 300_000, p.f.today)
            .await
            .unwrap_err()
            .to_string();
        assert!(refused.contains("cancelled"), "{refused}");
    });
}

#[test]
fn output_above_the_order_quantity_shares_the_cost_of_the_order() {
    run(|| async {
        let (_db, p, mut tx) = plant().await;
        p.material(&mut tx, 24).await;
        let order = p.order(&mut tx, "manual", 10).await;
        order.consume(&mut tx, 24).await;
        order.produce(&mut tx, 10).await;
        order.produce(&mut tx, 2).await;
        assert_eq!(
            order.receipts(&mut tx).await,
            [1_200_000.into(), Decimal::ZERO]
        );
        assert_eq!(
            p.settle(&mut tx, &order).await,
            [(-200_000).into(), 200_000.into()]
        );
        assert_eq!(order.stock_value(&mut tx).await, 1_200_000.into());
        assert_eq!(p.wip_balance(&mut tx).await, Decimal::ZERO);
        order.close(&mut tx).await;
    });
}

#[test]
fn output_received_again_after_rework_or_unbuild_keeps_its_cost() {
    run(|| async {
        let (_db, p, mut tx) = plant().await;
        p.material(&mut tx, 60).await;
        let order = p.order(&mut tx, "manual", 10).await;
        order.consume(&mut tx, 20).await;
        let first = order.produce(&mut tx, 10).await;
        order
            .post(&mut tx, "rework", order.output, 2, Some(first))
            .await;
        assert_eq!(p.wip_balance(&mut tx).await, 200_000.into());
        order.produce(&mut tx, 2).await;
        assert_eq!(
            order.receipts(&mut tx).await,
            [1_000_000.into(), 200_000.into()]
        );
        assert_eq!(p.wip_balance(&mut tx).await, Decimal::ZERO);
        assert!(p.settle(&mut tx, &order).await.is_empty());

        // Material that is recorded late raises the cost of the ten pumps from 100,000 to 160,000.
        // The two repaired pumps take their part of the first correction back into the order.
        order.consume(&mut tx, 6).await;
        let accountant = order.record.with_user(p.preparer);
        // A second click that started before the first one was saved does not prepare it twice.
        let mut tx = p.save(tx).await;
        let mut late = p.begin(tx.env().uid()).await;
        late.query("SELECT 1", &[]).await.unwrap();
        step(&mut tx, &accountant, "action_mrp_settle").await;
        let mut tx = p.save(tx).await;
        let again = attempt(&mut late, &accountant, "action_mrp_settle")
            .await
            .unwrap_err();
        assert_eq!(again.kind(), erp_sdk::ErrorKind::Concurrency, "{again}");
        late.rollback().await.unwrap();
        step(&mut tx, &accountant, "action_mrp_settle").await;
        let drafts = order
            .documents(&mut tx, "production_settlement", "draft")
            .await;
        assert_eq!(drafts.len(), 2);
        step(&mut tx, &accountant, "action_submit_settlement").await;
        order.consume(&mut tx, 6).await;
        let changed = refusal(
            &mut tx,
            &order.record.with_user(p.manager),
            "action_approve_settlement",
        )
        .await;
        assert!(changed.contains("Production costs changed"), "{changed}");
        let submitted = refusal(&mut tx, &accountant, "action_mrp_settle").await;
        assert!(submitted.contains("Withdraw the settlement"), "{submitted}");
        step(&mut tx, &accountant, "action_withdraw_settlement").await;
        assert_eq!(
            p.settle(&mut tx, &order).await,
            [600_000.into(), 120_000.into()]
        );
        assert_eq!(p.wip_balance(&mut tx).await, Decimal::ZERO);
        assert_eq!(order.stock_value(&mut tx).await, 1_600_000.into());
        assert!(p.settle(&mut tx, &order).await.is_empty());
        order.close(&mut tx).await;

        // The repaired pumps take their part of a late bill back into the closed order, and one more
        // settlement moves it to the stock.
        let bill = p.debit_wip(&mut tx, 300_000, p.f.today).await;
        let charge = p
            .charge(&mut tx, &order, bill, 300_000, p.f.today)
            .await
            .unwrap();
        for (user, action) in [
            (p.preparer, "action_allocate"),
            (p.preparer, "action_submit_allocations"),
            (p.manager, "action_approve_allocations"),
        ] {
            step(&mut tx, &charge.with_user(user), action).await;
        }
        assert_eq!(p.wip_balance(&mut tx).await, 50_000.into());
        assert_eq!(
            p.settle(&mut tx, &order).await,
            [50_000.into(), 10_000.into()]
        );
        assert_eq!(p.wip_balance(&mut tx).await, Decimal::ZERO);
        assert_eq!(order.stock_value(&mut tx).await, 1_900_000.into());

        let order = p.order(&mut tx, "manual", 10).await;
        let issue = order.consume(&mut tx, 20).await;
        let first = order.produce(&mut tx, 10).await;
        order
            .post(&mut tx, "unbuild", order.output, 10, Some(first))
            .await;
        order
            .post(&mut tx, "unbuild", order.component, 20, Some(issue))
            .await;
        assert_eq!(p.wip_balance(&mut tx).await, Decimal::ZERO);
        order.consume(&mut tx, 20).await;
        order.produce(&mut tx, 10).await;
        assert_eq!(
            order.receipts(&mut tx).await,
            [1_000_000.into(), 1_000_000.into()]
        );
        assert_eq!(p.wip_balance(&mut tx).await, Decimal::ZERO);
        assert!(p.settle(&mut tx, &order).await.is_empty());
        order.close(&mut tx).await;
    });
}

#[test]
fn orders_open_at_the_start_of_the_book_receive_output_and_close() {
    run(|| async {
        let (_db, p, mut tx) = plant_from(1).await;
        let bin: i64 = tx
            .query(
                "SELECT lot_stock_id FROM stock_warehouse WHERE id=$1",
                &[&p.warehouse],
            )
            .await
            .unwrap()[0]
            .get(0);
        let key = QuantKey::new(p.f.company, p.f.item, bin);
        apply_quant_changes(&mut tx, &[QuantChange::new(key, 24.into(), Decimal::ZERO)])
            .await
            .unwrap();
        let issued = p.order(&mut tx, "manual", 10).await;
        issued.consume(&mut tx, 20).await;
        let split = p.order(&mut tx, "manual", 4).await;
        let early = split.consume(&mut tx, 4).await;
        tx.flush().await.unwrap();
        // The change of time zone below must not move these issues into the book's first day.
        tx.batch(
            "SET CONSTRAINTS ALL IMMEDIATE;
             ALTER TABLE stock_move_line DISABLE TRIGGER USER;
             UPDATE stock_move_line SET done_at=done_at-interval '2 days' WHERE done_at IS NOT NULL;
             ALTER TABLE stock_move_line ENABLE TRIGGER USER",
        )
        .await
        .unwrap();
        tx.invalidate_all().await.unwrap();
        let day = timezone(&mut tx, p.f.company, "Pacific/Kiritimati").await;
        p.assign_wip(&mut tx, day).await;

        // The opening work in progress reaches the order as a charge.
        issued.produce(&mut tx, 10).await;
        assert_eq!(issued.receipts(&mut tx).await, [Decimal::ZERO]);
        let opening = p.debit_wip(&mut tx, 1_000_000, day).await;
        let charge = p
            .charge(&mut tx, &issued, opening, 1_000_000, day)
            .await
            .unwrap();
        step(&mut tx, &charge.with_user(p.preparer), "action_allocate").await;
        let drafts = issued.documents(&mut tx, "conversion_cost", "draft").await;
        p.approve(&mut tx, &drafts).await;
        assert_eq!(issued.stock_value(&mut tx).await, 1_000_000.into());
        assert_eq!(p.wip_balance(&mut tx).await, Decimal::ZERO);
        issued.close(&mut tx).await;

        let returned = tx
            .savepoint(async |tx| {
                split
                    .attempt(tx, "unbuild", split.component, 4, Some(early))
                    .await
            })
            .await
            .unwrap_err();
        assert!(
            returned.to_string().contains("before the valuation book"),
            "{returned}"
        );
        let mut tx = p.save(tx).await;
        p.material(&mut tx, 4).await;
        split.consume(&mut tx, 4).await;
        split.produce(&mut tx, 4).await;
        assert_eq!(split.receipts(&mut tx).await, [200_000.into()]);
        assert_eq!(p.wip_balance(&mut tx).await, Decimal::ZERO);
        assert!(p.settle(&mut tx, &split).await.is_empty());
        split.close(&mut tx).await;
    });
}

#[test]
fn settlement_amounts_come_from_posted_costs_and_pass_in_any_order() {
    run(|| async {
        let (_db, p, mut tx) = plant().await;
        p.material(&mut tx, 8).await;
        // Two of three pumps go back for repair, and then the same two again.
        let order = p.order(&mut tx, "manual", 3).await;
        order.consume(&mut tx, 6).await;
        let mut source = order.produce(&mut tx, 3).await;
        for _ in 0..2 {
            order
                .post(&mut tx, "rework", order.output, 2, Some(source))
                .await;
            source = order.produce(&mut tx, 2).await;
        }
        let accountant = order.record.with_user(p.preparer);
        let cents = |amount| Decimal::new(amount, 2);
        for (round, expected) in [
            [cents(5_000_000), cents(3_333_333), cents(3_333_333)],
            [cents(5_000_000), cents(3_333_334), cents(3_333_333)],
        ]
        .into_iter()
        .enumerate()
        {
            order.consume(&mut tx, 1).await;
            step(&mut tx, &accountant, "action_mrp_settle").await;
            let drafts = order
                .documents(&mut tx, "production_settlement", "draft")
                .await;
            assert_eq!(amounts(&mut tx, &drafts).await, expected);
            let mut documents: Vec<_> = drafts.iter().collect();
            if round == 0 {
                // The second amount fits to the changed draft of the first receipt only.
                let second = documents[1].with_user(p.preparer);
                for (draft, amount) in [
                    (&documents[0], cents(1_000_000)),
                    (&second, cents(2_078_432)),
                ] {
                    draft
                        .write(
                            &mut tx,
                            RawVals::new().set_cell("amount", Cell::Decimal(amount)),
                        )
                        .await
                        .unwrap();
                }
                step(&mut tx, &second, "action_submit").await;
                let approver = documents[1].with_user(p.manager);
                let wrong = refusal(&mut tx, &approver, "action_approve").await;
                assert!(wrong.contains("Production costs changed"), "{wrong}");
                step(&mut tx, &second, "action_withdraw").await;
                step(&mut tx, &accountant, "action_mrp_settle").await;
                assert_eq!(amounts(&mut tx, &drafts).await, expected);

                let extra = documents[0].copy(&mut tx, None).await.unwrap();
                let double = refusal(&mut tx, &accountant, "action_mrp_settle").await;
                assert!(double.contains("more than one"), "{double}");
                extra.unlink(&mut tx).await.unwrap();
            } else {
                documents.reverse();
            }
            for document in &documents {
                step(&mut tx, &document.with_user(p.preparer), "action_submit").await;
            }
            for document in &documents {
                step(&mut tx, &document.with_user(p.manager), "action_approve").await;
            }
            assert_eq!(p.wip_balance(&mut tx).await, Decimal::ZERO);
            assert!(p.settle(&mut tx, &order).await.is_empty());
        }
        assert_eq!(order.stock_value(&mut tx).await, 400_000.into());
        order.close(&mut tx).await;
    });
}

async fn amounts(tx: &mut Transaction, documents: &Records) -> Vec<Decimal> {
    let mut amounts = Vec::new();
    for document in documents.iter() {
        let Cell::Decimal(amount) = document.cell(tx, "amount").await.unwrap() else {
            unreachable!("A settlement has an amount")
        };
        amounts.push(amount);
    }
    amounts
}

async fn attempt(tx: &mut Transaction, records: &Records, name: &'static str) -> Result<()> {
    tx.savepoint(async |tx| match name {
        "action_allocate" | "action_mrp_settle" => {
            records.call::<_, Value>(tx, name, ()).await.map(drop)
        }
        _ => records.call(tx, name, ()).await,
    })
    .await
}

async fn refusal(tx: &mut Transaction, records: &Records, name: &'static str) -> String {
    attempt(tx, records, name).await.unwrap_err().to_string()
}

async fn step(tx: &mut Transaction, records: &Records, name: &'static str) {
    attempt(tx, records, name).await.unwrap();
}

#[test]
fn a_partly_posted_charge_is_finished_later_and_a_closed_order_takes_a_late_one() {
    run(|| async {
        let (_db, p, mut tx) = plant().await;
        p.material(&mut tx, 20).await;
        let order = p.order(&mut tx, "manual", 10).await;
        order.consume(&mut tx, 20).await;
        order.produce(&mut tx, 5).await;
        order.produce(&mut tx, 5).await;
        let wages = p.debit_wip(&mut tx, 1_000_000, p.f.today).await;
        let charge = p
            .charge(&mut tx, &order, wages, 1_000_000, p.f.today)
            .await
            .unwrap();
        let approver = charge.with_user(p.manager);
        let charge = charge.with_user(p.preparer);
        step(&mut tx, &charge, "action_allocate").await;
        step(&mut tx, &charge, "action_submit_allocations").await;
        // The preparer cannot approve, and nothing is posted by trying.
        refusal(&mut tx, &charge, "action_approve_allocations").await;
        let waiting = order
            .documents(&mut tx, "conversion_cost", "submitted")
            .await;
        assert_eq!(waiting.len(), 2);
        step(
            &mut tx,
            &waiting.iter().next().unwrap().with_user(p.manager),
            "action_approve",
        )
        .await;

        // A pump breaks on the next day, and the second half needs another amount and date.
        let day = timezone(&mut tx, p.f.company, "Pacific/Kiritimati").await;
        p.scrap(&mut tx, &order).await;
        let early = refusal(&mut tx, &charge, "action_reset").await;
        assert!(early.contains("Withdraw"), "{early}");
        step(&mut tx, &charge, "action_withdraw_allocations").await;
        step(&mut tx, &charge, "action_reset").await;
        assert_eq!(
            charge.cell(&mut tx, "allocation_state").await.unwrap(),
            text("open")
        );
        for (field, value, reason) in [
            ("amount", Cell::Decimal(400_000.into()), "less than"),
            ("cost_element", text("machine"), "Part of this charge"),
        ] {
            let error = tx
                .savepoint(async |tx| {
                    charge
                        .write(tx, RawVals::new().set_cell(field, value))
                        .await
                })
                .await
                .unwrap_err();
            assert!(error.to_string().contains(reason), "{error}");
        }
        charge
            .write(&mut tx, RawVals::new().set_cell("date", Cell::Date(day)))
            .await
            .unwrap();
        let open = order
            .record
            .call::<_, ()>(&mut tx, "action_close", ())
            .await
            .unwrap_err();
        assert!(open.to_string().contains("full amount"), "{open}");
        step(&mut tx, &charge, "action_allocate").await;
        step(&mut tx, &charge, "action_submit_allocations").await;
        step(&mut tx, &approver, "action_approve_allocations").await;
        assert_eq!(
            charge.cell(&mut tx, "allocation_state").await.unwrap(),
            text("posted")
        );
        assert_eq!(p.wip_balance(&mut tx).await, Decimal::ZERO);
        // Ten pumps cost 200,000 each, and one of them is gone.
        assert_eq!(order.stock_value(&mut tx).await, 1_800_000.into());
        assert!(p.settle(&mut tx, &order).await.is_empty());
        order.close(&mut tx).await;

        // The bill belongs to the day before. The goods moved since, so its approval day counts.
        let bill = p.debit_wip(&mut tx, 300_000, p.f.today).await;
        let charge = p
            .charge(&mut tx, &order, bill, 300_000, p.f.today)
            .await
            .unwrap();
        for (user, action) in [
            (p.preparer, "action_allocate"),
            (p.preparer, "action_submit_allocations"),
            (p.manager, "action_approve_allocations"),
        ] {
            step(&mut tx, &charge.with_user(user), action).await;
        }
        let shares = tx
            .query(
                "SELECT DISTINCT a.date,m.date FROM stock_cost_adjustment a
                 JOIN account_move m ON m.id=a.account_move_id
                 WHERE a.mrp_charge_id=$1 AND a.state='posted'",
                &[&charge.int().unwrap()],
            )
            .await
            .unwrap();
        assert_eq!(shares.len(), 1);
        assert_eq!(shares[0].get::<_, Date>(0), day);
        assert_eq!(shares[0].get::<_, Date>(1), day);
        assert_eq!(p.wip_balance(&mut tx).await, Decimal::ZERO);
        assert_eq!(order.stock_value(&mut tx).await, 2_070_000.into());
        assert_eq!(
            order.record.cell(&mut tx, "state").await.unwrap(),
            text("closed")
        );
    });
}

#[test]
fn two_orders_share_a_debit_and_every_allocation_keeps_its_own_approval() {
    run(|| async {
        let (_db, p, mut tx) = plant().await;
        p.material(&mut tx, 20).await;
        let first = p.order(&mut tx, "backflush", 5).await;
        first.produce(&mut tx, 2).await;
        first.produce(&mut tx, 3).await;
        let second = p.order(&mut tx, "backflush", 5).await;
        second.produce(&mut tx, 5).await;
        enable(&mut tx, p.f.company, "approvals.cost_adjustments").await;
        let wages = p.debit_wip(&mut tx, 1_000_000, p.f.today).await;
        let charge = p
            .charge(&mut tx, &first, wages, 700_000, p.f.today)
            .await
            .unwrap();
        let other = p
            .charge(&mut tx, &second, wages, 700_000, p.f.today)
            .await
            .unwrap();
        step(&mut tx, &charge.with_user(p.preparer), "action_allocate").await;
        let accountant = other.with_user(p.preparer);
        let short = refusal(&mut tx, &accountant, "action_allocate").await;
        assert!(short.contains("has 300000.00 left"), "{short}");
        accountant
            .write(
                &mut tx,
                RawVals::new().set_cell("amount", Cell::Decimal(300_000.into())),
            )
            .await
            .unwrap();
        step(&mut tx, &accountant, "action_allocate").await;
        let system = tx.env().uid();
        let charges = [(charge.int().unwrap(), 2), (other.int().unwrap(), 1)];
        let mine = |tx: &Transaction, id| {
            let charges = tx.env().records("mrp.cost.charge").unwrap();
            charges.browse([id]).unwrap()
        };
        let mut tx = p.sign_in(tx, p.preparer).await;
        for (id, _) in charges {
            let charge = mine(&tx, id);
            step(&mut tx, &charge, "action_submit_allocations").await;
            refusal(&mut tx, &charge, "action_approve_allocations").await;
        }
        let mut tx = p.sign_in(tx, p.manager).await;
        for (id, documents) in charges {
            let charge = mine(&tx, id);
            step(&mut tx, &charge, "action_approve_allocations").await;
            let decisions = tx
                .query(
                    "SELECT 1 FROM stock_cost_adjustment a
                     JOIN ir_approval_request q ON q.target_model='stock.cost.adjustment' AND q.document_id=a.id
                     JOIN ir_approval_decision d ON d.request_id=q.id AND d.approved AND d.reviewer_id=$2
                     WHERE a.mrp_charge_id=$1 AND a.state='posted' AND a.approved_by=$2 AND a.submitted_by=$3",
                    &[&id, &p.manager, &p.preparer],
                )
                .await
                .unwrap();
            assert_eq!(decisions.len(), documents);
        }
        let mut tx = p.sign_in(tx, system).await;
        assert_eq!(p.wip_balance(&mut tx).await, Decimal::ZERO);
        assert_eq!(first.stock_value(&mut tx).await, 1_200_000.into());
        assert_eq!(second.stock_value(&mut tx).await, 800_000.into());
        first.close(&mut tx).await;
        second.close(&mut tx).await;
    });
}
