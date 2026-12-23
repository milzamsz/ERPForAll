// SPDX-License-Identifier: MIT OR Apache-2.0
//! The controls around procure to pay: who may act on each side, company isolation, the export
//! rule, and what a retried action or a second connection may do twice.
use super::*;
use erp_data::impex::{GroupExportRights, export_data};
use erp_testkit::begin_audited_fixture;

/// A first-attempt rendezvous between two concurrent units of work. Each unit records the backend
/// PID of its open transaction, then waits cooperatively for the peer before the competing action,
/// so the test proves two live transactions rather than two futures that happened to run in turn.
/// The wait is bounded and fails the waiting unit when the deadline passes: never proceed alone,
/// because a late peer could otherwise turn a serial pair into a passing concurrency test. A retry
/// skips the wait: `orm.run` retries a serialization conflict in a new transaction, and that retry
/// must not wait for a peer that already left.
pub(super) struct Overlap {
    grace: std::time::Duration,
    arrived: std::sync::atomic::AtomicUsize,
    pids: std::sync::Mutex<Vec<i32>>,
}

/// The peer did not arrive before the rendezvous deadline.
#[derive(Debug)]
pub(super) struct BarrierTimeout;

impl Default for Overlap {
    fn default() -> Self {
        Self {
            grace: std::time::Duration::from_secs(10),
            arrived: std::sync::atomic::AtomicUsize::new(0),
            pids: std::sync::Mutex::new(Vec::new()),
        }
    }
}

impl Overlap {
    /// A rendezvous with a shorter deadline, for the test that verifies a late peer fails.
    fn within(grace: std::time::Duration) -> Self {
        Self {
            grace,
            ..Self::default()
        }
    }

    pub(super) async fn meet(
        &self,
        tx: &mut Transaction,
        attempt: usize,
    ) -> Result<(), BarrierTimeout> {
        if attempt != 1 {
            return Ok(());
        }
        let pid: i32 = scalar(tx, "SELECT pg_backend_pid()::int4", &[]).await;
        self.pids.lock().unwrap().push(pid);
        self.arrived
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let deadline = std::time::Instant::now() + self.grace;
        while self.arrived.load(std::sync::atomic::Ordering::SeqCst) < 2 {
            if std::time::Instant::now() >= deadline {
                return Err(BarrierTimeout);
            }
            tokio::task::yield_now().await;
        }
        Ok(())
    }

    pub(super) fn assert_two(&self) {
        let pids = self.pids.lock().unwrap();
        assert_eq!(pids.len(), 2, "both first attempts recorded a backend");
        assert_ne!(
            pids[0], pids[1],
            "the competing transactions ran on two connections"
        );
    }
}

/// A unit whose peer misses the deadline must fail the rendezvous, not run the competing action
/// alone while a late second backend makes the pair look concurrent.
#[test]
fn a_rendezvous_with_a_late_peer_fails_instead_of_running_alone() {
    run(async {
        let (db, orm) = installed().await;
        let mut waiting = begin(&orm).await;
        let mut late = begin(&orm).await;
        let overlap = Overlap::within(std::time::Duration::from_millis(250));
        let early = overlap.meet(&mut waiting, 1);
        let delayed = async {
            tokio::time::sleep(std::time::Duration::from_millis(750)).await;
            overlap.meet(&mut late, 1).await
        };
        let (early, delayed) = tokio::join!(early, delayed);
        assert!(
            early.is_err(),
            "the waiting connection must not proceed without its peer"
        );
        assert!(
            delayed.is_ok(),
            "the late peer joins after the waiting unit already failed"
        );
        overlap.assert_two();
        drop(waiting);
        drop(late);
        drop(orm);
        db.cleanup().await.unwrap();
    });
}

/// Buying and accounting are separate roles: a purchase user may not approve a request, create a
/// vendor bill, or post one someone else prepared.
#[test]
fn a_purchase_user_cannot_approve_bill_or_post() {
    run(async {
        let (db, orm) = installed().await;
        let mut tx = begin(&orm).await;
        let world = world(&mut tx).await;
        let team = team(&mut tx, world.company).await;
        let buyer = env_for(&tx, team.buyer, world.company);
        let manager = env_for(&tx, team.manager, world.company);
        let clerk = env_for(&tx, team.clerk, world.company);

        let request = create(
            &mut tx,
            &buyer,
            "purchase.request",
            RawVals::new().set_cell("vendor_id", Cell::Id(world.vendor)),
        )
        .await;
        create(
            &mut tx,
            &buyer,
            "purchase.request.line",
            RawVals::new()
                .set_cell("request_id", Cell::Id(request.ids()[0]))
                .set_cell("product_id", Cell::Id(world.goods))
                .set_cell("price_unit", Cell::Decimal(dec("100")))
                .set_cell("product_qty", Cell::Decimal(dec("10"))),
        )
        .await;
        request
            .call::<(), ()>(&mut tx, "action_submit", ())
            .await
            .unwrap();
        let denied = tx
            .savepoint(async |tx| request.call::<(), Value>(tx, "action_approve", ()).await)
            .await
            .unwrap_err();
        assert_eq!(denied.kind(), ErrorKind::Access, "{denied}");
        let _: Value = request
            .with_env(manager)
            .call(&mut tx, "action_approve", ())
            .await
            .unwrap();

        let order = document(
            &mut tx,
            &request.with_env(buyer.clone()),
            "action_create_rfq",
            "purchase.order",
        )
        .await;
        let order = order.with_env(buyer.clone());
        order
            .call::<(), ()>(&mut tx, "button_confirm", ())
            .await
            .unwrap();
        let line = po_line_of(&mut tx, order.ids()[0], world.goods).await;
        let (_, movement) = receipt_of(&mut tx, line).await;
        let stocker = env_for(&tx, team.stocker, world.company);
        receive(&mut tx, &stocker, movement, "10").await;

        // Only accounting may turn a received order into a bill.
        let denied = tx
            .savepoint(async |tx| {
                order
                    .call::<(), Value>(tx, "action_create_vendor_bill", ())
                    .await
            })
            .await
            .unwrap_err();
        assert_eq!(denied.kind(), ErrorKind::Access, "{denied}");

        // The clerk prepares and posts the bill; the buyer may not post it again.
        let bill = document(
            &mut tx,
            &order.with_env(clerk.clone()),
            "action_create_vendor_bill",
            "account.move",
        )
        .await;
        bill.write(
            &mut tx,
            RawVals::new().set_cell("invoice_date", Cell::Date(world.today)),
        )
        .await
        .unwrap();
        let denied = tx
            .savepoint(async |tx| {
                bill.with_env(buyer.clone())
                    .call::<(), ()>(tx, "action_post", ())
                    .await
            })
            .await
            .unwrap_err();
        assert_eq!(denied.kind(), ErrorKind::Access, "{denied}");
        bill.call::<(), ()>(&mut tx, "action_post", ())
            .await
            .unwrap();
        assert_eq!(
            balance(&mut tx, world.company, world.books.grni).await,
            Decimal::ZERO
        );

        drop(tx);
        drop(orm);
        db.cleanup().await.unwrap();
    });
}

/// Accounting alone may not raise or confirm a purchase order, even though it may read one.
#[test]
fn an_accounting_user_alone_cannot_raise_or_confirm_a_purchase_order() {
    run(async {
        let (db, orm) = installed().await;
        let mut tx = begin(&orm).await;
        let world = world(&mut tx).await;
        let team = team(&mut tx, world.company).await;
        let buyer = env_for(&tx, team.buyer, world.company);
        let accountant = user(
            &mut tx,
            world.company,
            "p2p-accountant",
            &[("account", "group_account_user")],
        )
        .await;
        let accountant = env_for(&tx, accountant, world.company);

        let refused = tx
            .savepoint(async |tx| {
                accountant
                    .records("purchase.order")
                    .unwrap()
                    .create(
                        tx,
                        vec![RawVals::new().set_cell("partner_id", Cell::Id(world.vendor))],
                    )
                    .await
            })
            .await
            .unwrap_err();
        assert_eq!(refused.kind(), ErrorKind::Access, "{refused}");

        let (order, _) = draft_order(&mut tx, &buyer, &world).await;
        let refused = tx
            .savepoint(async |tx| {
                order
                    .with_env(accountant.clone())
                    .call::<(), ()>(tx, "button_confirm", ())
                    .await
            })
            .await
            .unwrap_err();
        assert_eq!(refused.kind(), ErrorKind::Access, "{refused}");

        drop(tx);
        drop(orm);
        db.cleanup().await.unwrap();
    });
}

/// A draft order for the role checks: no confirmation, so no receipt is created.
async fn draft_order(tx: &mut Transaction, env: &Env, world: &World) -> (Records, i64) {
    let order = create(
        tx,
        env,
        "purchase.order",
        RawVals::new()
            .set_cell("partner_id", Cell::Id(world.vendor))
            .set_cell("company_id", Cell::Id(world.company))
            .set_commands(
                "order_line",
                [Command::create(
                    RawVals::new()
                        .set_cell("product_id", Cell::Id(world.service))
                        .set_cell("product_qty", Cell::Decimal(dec("10")))
                        .set_cell("price_unit", Cell::Decimal(dec("100"))),
                )],
            ),
    )
    .await;
    let line = po_line_of(tx, order.ids()[0], world.service).await;
    (order, line)
}

/// The warehouse sees transfers, never the commercial order behind them.
#[test]
fn a_warehouse_user_cannot_read_purchase_documents() {
    run(async {
        let (db, orm) = installed().await;
        let mut tx = begin(&orm).await;
        let world = world(&mut tx).await;
        let team = team(&mut tx, world.company).await;
        let buyer = env_for(&tx, team.buyer, world.company);
        let (order, _) = confirmed_order(&mut tx, &buyer, &world, world.goods, "10", "100").await;
        let warehouse = user(
            &mut tx,
            world.company,
            "p2p-warehouse",
            &[("stock", "group_stock_user")],
        )
        .await;
        let warehouse = env_for(&tx, warehouse, world.company);

        let refused = rec(&warehouse, "purchase.order", order.ids()[0])
            .cell(&mut tx, "name")
            .await
            .unwrap_err();
        assert_eq!(refused.kind(), ErrorKind::Access, "{refused}");

        drop(tx);
        drop(orm);
        db.cleanup().await.unwrap();
    });
}

/// An auditor reads the purchase documents and every change is refused.
#[test]
fn an_auditor_reads_purchase_documents_but_may_not_change_them() {
    run(async {
        let (db, orm) = installed().await;
        let mut tx = begin(&orm).await;
        let world = world(&mut tx).await;
        let team = team(&mut tx, world.company).await;
        let buyer = env_for(&tx, team.buyer, world.company);
        let clerk = env_for(&tx, team.clerk, world.company);
        let (order, _) = confirmed_order(&mut tx, &buyer, &world, world.service, "10", "100").await;
        let bill = document(
            &mut tx,
            &order.with_env(clerk),
            "action_create_vendor_bill",
            "account.move",
        )
        .await;
        bill.write(
            &mut tx,
            RawVals::new().set_cell("invoice_date", Cell::Date(world.today)),
        )
        .await
        .unwrap();
        bill.call::<(), ()>(&mut tx, "action_post", ())
            .await
            .unwrap();

        let auditor = user(
            &mut tx,
            world.company,
            "p2p-auditor",
            &[
                ("base", "group_auditor"),
                ("account", "group_account_readonly"),
            ],
        )
        .await;
        let auditor = env_for(&tx, auditor, world.company);
        let name = text_of(
            &mut tx,
            &rec(&auditor, "purchase.order", order.ids()[0]),
            "name",
        )
        .await;
        assert!(name.starts_with('P'), "the order number reads: {name}");
        assert_eq!(
            decimal_of(
                &mut tx,
                &rec(&auditor, "account.move", bill.ids()[0]),
                "amount_total"
            )
            .await,
            dec("1000")
        );
        let refused = tx
            .savepoint(async |tx| {
                rec(&auditor, "purchase.order", order.ids()[0])
                    .write(tx, RawVals::new().set_cell("partner_ref", text("audited")))
                    .await
            })
            .await
            .unwrap_err();
        assert_eq!(refused.kind(), ErrorKind::Access, "{refused}");

        drop(tx);
        drop(orm);
        db.cleanup().await.unwrap();
    });
}

/// A reader of the purchase order may not take the data out of the system: export needs its own
/// right, which the buyer does not hold.
#[test]
fn a_purchase_reader_cannot_export_purchase_documents() {
    run(async {
        let (db, orm) = installed().await;
        let mut tx = begin(&orm).await;
        let world = world(&mut tx).await;
        let team = team(&mut tx, world.company).await;
        let buyer = env_for(&tx, team.buyer, world.company);
        let (order, _) = confirmed_order(&mut tx, &buyer, &world, world.service, "10", "100").await;
        // the buyer reads it
        let name = text_of(
            &mut tx,
            &rec(&buyer, "purchase.order", order.ids()[0]),
            "name",
        )
        .await;
        assert!(!name.is_empty());
        let refused = export_data(
            &rec(&buyer, "purchase.order", order.ids()[0]),
            &mut tx,
            &["name"],
            &GroupExportRights,
        )
        .await
        .unwrap_err();
        assert_eq!(refused.kind(), ErrorKind::UserError, "{refused}");
        assert!(
            refused.message().contains("rights to export data"),
            "{refused}"
        );

        // a control: the evaluator of the rule may export the very same record
        let su = tx.env().with_company(world.company).unwrap();
        let exported = export_data(
            &rec(&su, "purchase.order", order.ids()[0]),
            &mut tx,
            &["name"],
            &GroupExportRights,
        )
        .await
        .unwrap();
        assert_eq!(exported.datas.len(), 1);

        drop(tx);
        drop(orm);
        db.cleanup().await.unwrap();
    });
}

/// Another company neither reads, changes, nor exports the order, even with the export right.
#[test]
fn another_company_cannot_read_write_or_export_the_purchase_order() {
    run(async {
        let (db, orm) = installed().await;
        let mut tx = begin(&orm).await;
        let world = world(&mut tx).await;
        let team = team(&mut tx, world.company).await;
        let buyer = env_for(&tx, team.buyer, world.company);
        let su = tx.env().with_company(world.company).unwrap();
        let (order, _) = confirmed_order(&mut tx, &buyer, &world, world.service, "10", "100").await;
        let currency: i64 = scalar(
            &mut tx,
            "SELECT currency_id FROM res_company WHERE id=$1",
            &[&world.company],
        )
        .await;
        let other = create(
            &mut tx,
            &su,
            "res.company",
            RawVals::new()
                .set_cell("name", text("P2P other company"))
                .set_cell("currency_id", Cell::Id(currency)),
        )
        .await
        .ids()[0];
        let outsider = user(
            &mut tx,
            other,
            "p2p-outsider",
            &[
                ("purchase", "group_purchase_manager"),
                ("base", "group_allow_export"),
            ],
        )
        .await;
        let outsider = env_for(&tx, outsider, other);

        let refused = rec(&outsider, "purchase.order", order.ids()[0])
            .cell(&mut tx, "name")
            .await
            .unwrap_err();
        assert_eq!(refused.kind(), ErrorKind::Access, "{refused}");
        let refused = tx
            .savepoint(async |tx| {
                rec(&outsider, "purchase.order", order.ids()[0])
                    .write(tx, RawVals::new().set_cell("partner_ref", text("leak")))
                    .await
            })
            .await
            .unwrap_err();
        assert_eq!(refused.kind(), ErrorKind::Access, "{refused}");
        let refused = export_data(
            &rec(&outsider, "purchase.order", order.ids()[0]),
            &mut tx,
            &["name"],
            &GroupExportRights,
        )
        .await
        .unwrap_err();
        assert_eq!(refused.kind(), ErrorKind::Access, "{refused}");

        drop(tx);
        drop(orm);
        db.cleanup().await.unwrap();
    });
}

/// The purchase terms a bill item carries are purchase-domain evidence: a purchase user reads
/// them to review the bill, an accountant who may read and post the bill may not read them, and a
/// manual item stays unlinked.
#[test]
fn bill_items_show_their_purchase_terms_only_to_purchase_users() {
    run(async {
        let (db, orm) = installed().await;
        let mut tx = begin(&orm).await;
        let world = world(&mut tx).await;
        let team = team(&mut tx, world.company).await;
        let buyer = env_for(&tx, team.buyer, world.company);
        let clerk = env_for(&tx, team.clerk, world.company);
        let reviewer_id = user(
            &mut tx,
            world.company,
            "p2p-reviewer",
            &[
                ("purchase", "group_purchase_user"),
                ("account", "group_account_user"),
            ],
        )
        .await;
        let (order, line) = confirmed_order(&mut tx, &buyer, &world, world.goods, "2", "100").await;
        let (_, movement) = receipt_of(&mut tx, line).await;
        let stocker = env_for(&tx, team.stocker, world.company);
        receive(&mut tx, &stocker, movement, "2").await;
        let bill = document(
            &mut tx,
            &order.with_env(clerk.clone()),
            "action_create_vendor_bill",
            "account.move",
        )
        .await;
        let item = bill
            .related(&mut tx, "invoice_line_ids")
            .await
            .unwrap()
            .ids()[0];

        let reviewer = env_for(&tx, reviewer_id, world.company);
        let source = rec(&reviewer, "account.move.line", item);
        assert_eq!(
            decimal_of(&mut tx, &source, "purchase_agreed_price").await,
            dec("100"),
            "a purchase user sees the price the order agreed"
        );
        assert_eq!(
            decimal_of(&mut tx, &source, "purchase_received_qty").await,
            dec("2")
        );
        assert_eq!(
            rec(&reviewer, "account.move.line", item)
                .cell(&mut tx, "purchase_source_line_id")
                .await
                .unwrap(),
            Cell::Id(line)
        );
        // The same evidence is closed to a role without purchase rights.
        let accountant_id = user(
            &mut tx,
            world.company,
            "p2p-bookkeeper",
            &[("account", "group_account_user")],
        )
        .await;
        let accountant = env_for(&tx, accountant_id, world.company);
        let denied = rec(&accountant, "account.move.line", item)
            .cell(&mut tx, "purchase_agreed_price")
            .await
            .unwrap_err();
        assert_eq!(denied.kind(), ErrorKind::Access, "{denied}");

        // A manual item names no order: it has no purchase terms to compare.
        let manual = create(
            &mut tx,
            &clerk,
            "account.move",
            RawVals::new()
                .set_cell("move_type", text("in_invoice"))
                .set_cell("partner_id", Cell::Id(world.vendor))
                .set_commands(
                    "invoice_line_ids",
                    [Command::create(
                        RawVals::new()
                            .set_cell("name", text("Architect fee"))
                            .set_cell("account_id", Cell::Id(world.books.expense))
                            .set_cell("quantity", Cell::Decimal(dec("1")))
                            .set_cell("price_unit", Cell::Decimal(dec("50"))),
                    )],
                ),
        )
        .await;
        let manual_item = manual
            .related(&mut tx, "invoice_line_ids")
            .await
            .unwrap()
            .ids()[0];
        let manual_item = rec(&reviewer, "account.move.line", manual_item);
        assert_eq!(
            manual_item
                .cell(&mut tx, "purchase_source_line_id")
                .await
                .unwrap(),
            Cell::Null
        );
        assert_eq!(
            decimal_of(&mut tx, &manual_item, "purchase_agreed_price").await,
            Decimal::ZERO
        );

        drop(tx);
        drop(orm);
        db.cleanup().await.unwrap();
    });
}

/// Posting an already posted bill changes nothing and is refused.
#[test]
fn posting_a_bill_twice_keeps_one_effect() {
    run(async {
        let (db, orm) = installed().await;
        let mut tx = begin(&orm).await;
        let world = world(&mut tx).await;
        let team = team(&mut tx, world.company).await;
        let buyer = env_for(&tx, team.buyer, world.company);
        let clerk = env_for(&tx, team.clerk, world.company);
        let (order, _) = confirmed_order(&mut tx, &buyer, &world, world.service, "10", "100").await;
        let bill = document(
            &mut tx,
            &order.with_env(clerk),
            "action_create_vendor_bill",
            "account.move",
        )
        .await;
        bill.write(
            &mut tx,
            RawVals::new().set_cell("invoice_date", Cell::Date(world.today)),
        )
        .await
        .unwrap();
        bill.call::<(), ()>(&mut tx, "action_post", ())
            .await
            .unwrap();
        let lines = scalar::<i64>(
            &mut tx,
            "SELECT count(*) FROM account_move_line WHERE move_id=$1",
            &[&bill.ids()[0]],
        )
        .await;
        let before = balance(&mut tx, world.company, world.books.payable).await;

        let refused = tx
            .savepoint(async |tx| bill.call::<(), ()>(tx, "action_post", ()).await)
            .await
            .unwrap_err();
        assert!(
            refused.message().contains("cannot be posted again"),
            "{refused}"
        );
        assert_eq!(
            scalar::<i64>(
                &mut tx,
                "SELECT count(*) FROM account_move_line WHERE move_id=$1",
                &[&bill.ids()[0]],
            )
            .await,
            lines
        );
        assert_eq!(
            balance(&mut tx, world.company, world.books.payable).await,
            before
        );
        assert_eq!(
            scalar::<i64>(
                &mut tx,
                "SELECT count(*) FROM account_move WHERE state='posted' AND partner_id=$1",
                &[&world.vendor],
            )
            .await,
            1
        );

        drop(tx);
        drop(orm);
        db.cleanup().await.unwrap();
    });
}

/// Validating an already validated receipt changes neither stock nor the ledger.
#[test]
fn validating_a_receipt_twice_keeps_one_stock_and_ledger_effect() {
    run(async {
        let (db, orm) = installed().await;
        let mut tx = begin(&orm).await;
        let world = world(&mut tx).await;
        let team = team(&mut tx, world.company).await;
        let buyer = env_for(&tx, team.buyer, world.company);
        let (_, line) = confirmed_order(&mut tx, &buyer, &world, world.goods, "10", "100").await;
        let (receipt, movement) = receipt_of(&mut tx, line).await;
        let stocker = env_for(&tx, team.stocker, world.company);
        receive(&mut tx, &stocker, movement, "10").await;

        // A second validation is refused, so the stock and the ledger keep one effect.
        let again = rec(&stocker, "stock.picking", receipt)
            .call::<(), ()>(&mut tx, "button_validate", ())
            .await
            .unwrap_err();
        assert_eq!(again.kind(), ErrorKind::UserError, "{again}");
        assert!(again.message().contains("validated earlier"), "{again}");
        assert_eq!(
            on_hand(&mut tx, world.company, world.goods).await,
            dec("10")
        );
        assert_eq!(
            balance(&mut tx, world.company, world.books.inventory).await,
            dec("1000")
        );
        assert_eq!(
            balance(&mut tx, world.company, world.books.grni).await,
            dec("-1000")
        );
        assert_eq!(
            scalar::<i64>(
                &mut tx,
                "SELECT count(*) FROM stock_cost_distribution WHERE purchase_line_id=$1",
                &[&line],
            )
            .await,
            1,
            "one receipt distribution"
        );

        drop(tx);
        drop(orm);
        db.cleanup().await.unwrap();
    });
}

/// Asking twice for the same order's bill reopens the one document: the draft while it is a draft,
/// the posted bill once nothing is left to bill.
#[test]
fn billing_an_order_twice_creates_one_document_and_reopens_it() {
    run(async {
        let (db, orm) = installed().await;
        let mut tx = begin(&orm).await;
        let world = world(&mut tx).await;
        let team = team(&mut tx, world.company).await;
        let buyer = env_for(&tx, team.buyer, world.company);
        let clerk = env_for(&tx, team.clerk, world.company);
        let (order, line) =
            confirmed_order(&mut tx, &buyer, &world, world.service, "10", "100").await;
        let order = order.with_env(clerk);
        let first = document(&mut tx, &order, "action_create_vendor_bill", "account.move").await;
        let again = document(&mut tx, &order, "action_create_vendor_bill", "account.move").await;
        assert_eq!(first.ids(), again.ids(), "the draft bill is reopened");
        assert_eq!(
            scalar::<i64>(
                &mut tx,
                "SELECT count(DISTINCT bill_id) FROM purchase_direct_bill_line \
                 WHERE purchase_line_id=$1",
                &[&line],
            )
            .await,
            1
        );
        first
            .write(
                &mut tx,
                RawVals::new().set_cell("invoice_date", Cell::Date(world.today)),
            )
            .await
            .unwrap();
        first
            .call::<(), ()>(&mut tx, "action_post", ())
            .await
            .unwrap();
        // Nothing is left to bill: both buttons open the one document instead of a second one.
        for method in ["action_create_vendor_bill", "action_bill_remaining"] {
            let again = document(&mut tx, &order, method, "account.move").await;
            assert_eq!(again.ids(), first.ids(), "{method} reopens the posted bill");
        }
        assert_eq!(
            scalar::<i64>(
                &mut tx,
                "SELECT count(DISTINCT bill_id) FROM purchase_direct_bill_line \
                 WHERE purchase_line_id=$1",
                &[&line],
            )
            .await,
            1
        );

        drop(tx);
        drop(orm);
        db.cleanup().await.unwrap();
    });
}

/// A payment dialog registers once: a second call finds it gone.
#[test]
fn a_payment_dialog_registers_once() {
    run(async {
        let (db, orm) = installed().await;
        let mut tx = begin(&orm).await;
        let world = world(&mut tx).await;
        let team = team(&mut tx, world.company).await;
        let buyer = env_for(&tx, team.buyer, world.company);
        let clerk = env_for(&tx, team.clerk, world.company);
        let (order, _) = confirmed_order(&mut tx, &buyer, &world, world.service, "10", "100").await;
        let bill = document(
            &mut tx,
            &order.with_env(clerk.clone()),
            "action_create_vendor_bill",
            "account.move",
        )
        .await;
        bill.write(
            &mut tx,
            RawVals::new().set_cell("invoice_date", Cell::Date(world.today)),
        )
        .await
        .unwrap();
        bill.call::<(), ()>(&mut tx, "action_post", ())
            .await
            .unwrap();
        let dialog = create(
            &mut tx,
            &clerk,
            "account.payment.register",
            RawVals::new().set_commands(
                "invoice_ids",
                [Command::set([RecId::from_real(bill.ids()[0]).unwrap()])],
            ),
        )
        .await;
        dialog
            .call::<(), Value>(&mut tx, "action_create_payments", ())
            .await
            .unwrap();
        let refused = dialog
            .call::<(), Value>(&mut tx, "action_create_payments", ())
            .await
            .unwrap_err();
        assert_eq!(refused.kind(), ErrorKind::Missing, "{refused}");
        assert!(refused.message().contains("already used"), "{refused}");
        assert_eq!(
            scalar::<i64>(
                &mut tx,
                "SELECT count(*) FROM account_payment WHERE company_id=$1",
                &[&world.company],
            )
            .await,
            1
        );
        assert_eq!(
            balance(&mut tx, world.company, world.books.payable).await,
            Decimal::ZERO
        );

        drop(tx);
        drop(orm);
        db.cleanup().await.unwrap();
    });
}

/// Two connections register the same dialog at once: exactly one payment exists afterwards.
#[test]
fn two_connections_registering_one_dialog_pay_once() {
    run(async {
        let (db, orm) = installed().await;
        let mut setup = begin_audited_fixture(&orm, SUPERUSER_ID).await.unwrap();
        let world = world(&mut setup).await;
        let team = team(&mut setup, world.company).await;
        let buyer = env_for(&setup, team.buyer, world.company);
        let clerk = env_for(&setup, team.clerk, world.company);
        let (order, _) =
            confirmed_order(&mut setup, &buyer, &world, world.service, "10", "100").await;
        let bill = document(
            &mut setup,
            &order.with_env(clerk.clone()),
            "action_create_vendor_bill",
            "account.move",
        )
        .await;
        bill.write(
            &mut setup,
            RawVals::new().set_cell("invoice_date", Cell::Date(world.today)),
        )
        .await
        .unwrap();
        bill.call::<(), ()>(&mut setup, "action_post", ())
            .await
            .unwrap();
        let dialog = create(
            &mut setup,
            &clerk,
            "account.payment.register",
            RawVals::new().set_commands(
                "invoice_ids",
                [Command::set([RecId::from_real(bill.ids()[0]).unwrap()])],
            ),
        )
        .await
        .ids()[0];
        let bill_id = bill.ids()[0];
        let company = world.company;
        setup.commit().await.unwrap();
        drop(setup);

        let overlap = std::sync::Arc::new(Overlap::default());
        let first = {
            let overlap = std::sync::Arc::clone(&overlap);
            let mut attempt = 0usize;
            orm.run(SUPERUSER_ID, Context::new(), async move |tx| {
                attempt += 1;
                overlap
                    .meet(tx, attempt)
                    .await
                    .expect("both connections must reach the rendezvous before the payment");
                let env = tx.env().with_company(company)?;
                let dialog = env.records("account.payment.register")?.browse([dialog])?;
                let _: Value = dialog.call(tx, "action_create_payments", ()).await?;
                Ok::<(), erp_fields::Error>(())
            })
        };
        let second = {
            let overlap = std::sync::Arc::clone(&overlap);
            let mut attempt = 0usize;
            orm.run(SUPERUSER_ID, Context::new(), async move |tx| {
                attempt += 1;
                overlap
                    .meet(tx, attempt)
                    .await
                    .expect("both connections must reach the rendezvous before the payment");
                let env = tx.env().with_company(company)?;
                let dialog = env.records("account.payment.register")?.browse([dialog])?;
                let _: Value = dialog.call(tx, "action_create_payments", ()).await?;
                Ok::<(), erp_fields::Error>(())
            })
        };
        let (first, second) = tokio::join!(first, second);
        overlap.assert_two();
        let losers = usize::from(first.is_err()) + usize::from(second.is_err());
        assert_eq!(losers, 1, "exactly one connection registers the payment");
        let loser = first.err().or_else(|| second.err()).unwrap();
        assert!(
            matches!(
                loser.kind(),
                ErrorKind::Missing | ErrorKind::Concurrency | ErrorKind::Lock
            ),
            "the second connection must not create a second payment: {loser}"
        );

        let mut tx = begin(&orm).await;
        assert_eq!(
            scalar::<i64>(
                &mut tx,
                "SELECT count(*) FROM account_payment WHERE company_id=$1",
                &[&company],
            )
            .await,
            1
        );
        assert_eq!(
            balance(&mut tx, company, world.books.payable).await,
            Decimal::ZERO
        );
        let su = tx.env().with_company(company).unwrap();
        assert_eq!(
            text_of(&mut tx, &rec(&su, "account.move", bill_id), "payment_state").await,
            "paid"
        );
        drop(tx);
        drop(orm);
        db.cleanup().await.unwrap();
    });
}

/// Two orders created on two connections get two numbers, never the same one.
#[test]
fn two_connections_creating_orders_get_distinct_numbers() {
    run(async {
        let (db, orm) = installed().await;
        let mut setup = begin_audited_fixture(&orm, SUPERUSER_ID).await.unwrap();
        let world = world(&mut setup).await;
        let vendor = world.vendor;
        let company = world.company;
        setup.commit().await.unwrap();
        drop(setup);

        let overlap = std::sync::Arc::new(Overlap::default());
        let first = {
            let overlap = std::sync::Arc::clone(&overlap);
            let mut attempt = 0usize;
            orm.run(SUPERUSER_ID, Context::new(), async move |tx| {
                attempt += 1;
                overlap
                    .meet(tx, attempt)
                    .await
                    .expect("both connections must reach the rendezvous before the order");
                let env = tx.env().with_company(company)?;
                let order = env
                    .records("purchase.order")?
                    .create(
                        tx,
                        vec![RawVals::new().set_cell("partner_id", Cell::Id(vendor))],
                    )
                    .await?;
                Ok::<i64, erp_fields::Error>(order.ids()[0])
            })
        };
        let second = {
            let overlap = std::sync::Arc::clone(&overlap);
            let mut attempt = 0usize;
            orm.run(SUPERUSER_ID, Context::new(), async move |tx| {
                attempt += 1;
                overlap
                    .meet(tx, attempt)
                    .await
                    .expect("both connections must reach the rendezvous before the order");
                let env = tx.env().with_company(company)?;
                let order = env
                    .records("purchase.order")?
                    .create(
                        tx,
                        vec![RawVals::new().set_cell("partner_id", Cell::Id(vendor))],
                    )
                    .await?;
                Ok::<i64, erp_fields::Error>(order.ids()[0])
            })
        };
        let (first, second) = tokio::join!(first, second);
        overlap.assert_two();
        let first = first.unwrap();
        let second = second.unwrap();
        let mut tx = begin(&orm).await;
        let names: Vec<String> = tx
            .query(
                "SELECT name FROM purchase_order WHERE id = ANY($1) ORDER BY id",
                &[&vec![first, second]],
            )
            .await
            .unwrap()
            .iter()
            .map(|row| row.get(0))
            .collect();
        assert_eq!(names.len(), 2, "both orders exist");
        assert_ne!(names[0], names[1], "two orders cannot share a number");
        assert!(
            scalar::<i64>(
                &mut tx,
                "SELECT count(DISTINCT name) FROM purchase_order WHERE company_id=$1",
                &[&company],
            )
            .await
                == 2
        );
        drop(tx);
        drop(orm);
        db.cleanup().await.unwrap();
    });
}
