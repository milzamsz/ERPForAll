// SPDX-License-Identifier: MIT OR Apache-2.0
//! Access, maker-checker, retry and concurrency of the costing events, and the probes of the
//! risks of the costing matrix.

use super::*;
use erp_orm::Operation;

/// Role classes: a warehouse clerk has no access to the books, a read-only accountant cannot
/// prepare adjustments, an accounting user prepares but cannot approve, and a manager cannot
/// approve what they prepared themselves.
#[test]
fn roles_are_held_to_their_access_on_books_and_adjustments() {
    run(|| async {
        let w = setup(Opts::STANDARD).await;

        // the clerk reads no ledger table and creates no book
        let mut tx = w.orm.begin(w.clerk).await.unwrap();
        let env = tx.env().with_company(w.company).unwrap();
        for model in [
            "stock.cost.distribution",
            "stock.cost.pool",
            "stock.posting.book",
        ] {
            let error = env
                .records(model)
                .unwrap()
                .check_access(&mut tx, Operation::Read)
                .await
                .unwrap_err();
            assert_eq!(error.kind(), ErrorKind::Access, "{model}: {error:?}");
        }
        let denied = env
            .records("stock.posting.book")
            .unwrap()
            .create(
                &mut tx,
                vec![
                    RawVals::new()
                        .set_cell("name", text("Clerk book"))
                        .set_cell("company_id", Cell::Id(w.company))
                        .set_cell("effective_from", Cell::Date(w.today)),
                ],
            )
            .await;
        refused_with(denied, ErrorKind::Access);
        tx.rollback().await.unwrap();
        drop(tx);

        // a read-only accountant reads the books but prepares nothing
        let mut tx = w.orm.begin(w.reader).await.unwrap();
        let env = tx.env().with_company(w.company).unwrap();
        env.records("stock.cost.pool")
            .unwrap()
            .check_access(&mut tx, Operation::Read)
            .await
            .unwrap();
        let denied = env
            .records("stock.cost.adjustment")
            .unwrap()
            .create(
                &mut tx,
                vec![
                    RawVals::new()
                        .set_cell("name", text("Reader adjustment"))
                        .set_cell("company_id", Cell::Id(w.company))
                        .set_cell("product_id", Cell::Id(w.p.std))
                        .set_cell("date", Cell::Date(w.today))
                        .set_cell("kind", text("standard_revaluation"))
                        .set_cell("amount", Cell::Decimal(dec("1")))
                        .set_cell("reason", text("evidence")),
                ],
            )
            .await;
        refused_with(denied, ErrorKind::Access);
        tx.rollback().await.unwrap();
        drop(tx);

        // an accounting user prepares and submits, but only a manager approves
        let by_user = prepare_adjustment(
            &w,
            w.preparer,
            w.p.std,
            "standard_revaluation",
            "110000",
            w.today,
            None,
        )
        .await;
        let error = approve_adjustment(&w, w.preparer, by_user).await;
        refused(error, "An Accounting Manager must approve");

        // a manager cannot approve their own preparation
        let own = prepare_adjustment(
            &w,
            w.a,
            w.p.std,
            "standard_revaluation",
            "120000",
            w.today,
            None,
        )
        .await;
        let error = approve_adjustment(&w, w.a, own).await;
        refused(error, "someone other than its preparer");
        // ... and the second manager can
        approve_adjustment(&w, w.b, own).await.unwrap();
        w.db.cleanup().await.unwrap();
    });
}

/// A published book is immutable: only its end date can change.
#[test]
fn a_published_book_cannot_be_edited() {
    run(|| async {
        let w = setup(Opts::STANDARD).await;
        let mut tx = w.orm.begin(w.a).await.unwrap();
        let book = tx
            .env()
            .with_company(w.company)
            .unwrap()
            .records("stock.posting.book")
            .unwrap()
            .browse([w.book.unwrap()])
            .unwrap();
        let result = tx
            .savepoint(async |tx| {
                book.write(
                    tx,
                    RawVals::new()
                        .set_cell("method", text("fifo"))
                        .set_cell("change_reason", text("Another method")),
                )
                .await
            })
            .await;
        refused(result, "before changing its scope or costing policy");
        tx.rollback().await.unwrap();
        drop(tx);
        w.db.cleanup().await.unwrap();
    });
}

/// Retry: validating a transfer again changes nothing: one distribution, one entry, one pool.
#[test]
fn validating_a_receipt_and_a_delivery_twice_has_one_effect() {
    run(|| async {
        let w = setup(Opts::STANDARD).await;
        let mut tx = su(&w).await;
        let (_, receipt) = receive(&mut tx, &w, w.p.avg, "10", "100000").await;
        let delivery = ship(&mut tx, &w, w.p.avg, "4").await;
        let before = (
            distributions(&mut tx, w.p.avg, "receipt").await,
            distributions(&mut tx, w.p.avg, "delivery").await,
            inventory_entries(&mut tx, &w).await,
            pool(&mut tx, w.p.avg).await,
            gl(&mut tx, w.asset).await,
        );
        for id in [receipt, delivery] {
            refused(validate(&mut tx, id).await, "validated earlier");
        }
        let after = (
            distributions(&mut tx, w.p.avg, "receipt").await,
            distributions(&mut tx, w.p.avg, "delivery").await,
            inventory_entries(&mut tx, &w).await,
            pool(&mut tx, w.p.avg).await,
            gl(&mut tx, w.asset).await,
        );
        assert_eq!(before, after);
        assert_eq!(before.0, 1);
        assert_eq!(before.1, 1);
        tx.commit().await.unwrap();
        drop(tx);
        w.db.cleanup().await.unwrap();
    });
}

/// Concurrency: two sessions validate the same receipt. The late session, whose snapshot predates
/// the first commit, is told to retry; the stock is valued once.
#[test]
fn two_sessions_validating_one_receipt_value_it_once() {
    run(|| async {
        let w = setup(Opts::STANDARD).await;
        let mut tx = su(&w).await;
        let (_, receipt) = purchase(&mut tx, &w, w.p.avg, "10", "100000").await;
        tx.commit().await.unwrap();
        drop(tx);

        let mut late = su(&w).await;
        late.query("SELECT 1", &[]).await.unwrap();
        let mut first = su(&w).await;
        validate(&mut first, receipt).await.unwrap();
        first.commit().await.unwrap();
        drop(first);
        let error = validate(&mut late, receipt).await.unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Concurrency, "{error:?}");
        assert_eq!(error.sqlstate(), Some("40001"));
        late.rollback().await.unwrap();
        drop(late);

        let mut tx = su(&w).await;
        refused(validate(&mut tx, receipt).await, "validated earlier");
        assert_eq!(distributions(&mut tx, w.p.avg, "receipt").await, 1);
        assert_eq!(pool(&mut tx, w.p.avg).await, (dec("10"), dec("1000000")));
        assert_eq!(gl(&mut tx, w.asset).await, dec("1000000"));
        assert_eq!(inventory_entries(&mut tx, &w).await, 1);
        tx.rollback().await.unwrap();
        drop(tx);
        w.db.cleanup().await.unwrap();
    });
}

/// Concurrency: two sessions each ship 4 of the 10 units on hand of one product. The session that
/// loses the race is told to retry; after its retry both deliveries are valued once and the
/// control account, the pool and the cost of goods sold agree.
#[test]
fn two_sessions_shipping_the_same_product_serialize_without_losing_value() {
    run(|| async {
        let w = setup(Opts::STANDARD).await;
        let mut tx = su(&w).await;
        receive(&mut tx, &w, w.p.avg, "10", "100000").await;
        let first = transfer(&mut tx, &w, "outgoing", w.p.avg, "4", None).await;
        let second = transfer(&mut tx, &w, "outgoing", w.p.avg, "4", None).await;
        tx.commit().await.unwrap();
        drop(tx);

        let mut late = su(&w).await;
        late.query("SELECT 1", &[]).await.unwrap();
        let mut early = su(&w).await;
        validate(&mut early, first).await.unwrap();
        early.commit().await.unwrap();
        drop(early);
        let result = validate(&mut late, second).await;
        match result {
            Ok(()) => late.commit().await.unwrap(),
            Err(error) => {
                assert_eq!(error.kind(), ErrorKind::Concurrency, "{error:?}");
                assert_eq!(error.sqlstate(), Some("40001"));
                late.rollback().await.unwrap();
                drop(late);
                let mut retry = su(&w).await;
                validate(&mut retry, second).await.unwrap();
                retry.commit().await.unwrap();
            }
        }

        let mut tx = su(&w).await;
        assert_eq!(distributions(&mut tx, w.p.avg, "delivery").await, 2);
        assert_eq!(pool(&mut tx, w.p.avg).await, (dec("2"), dec("200000")));
        assert_eq!(gl(&mut tx, w.asset).await, dec("200000"));
        assert_eq!(gl(&mut tx, w.cogs).await, dec("800000"));
        assert_eq!(unbalanced_entries(&mut tx).await, 0);
        tx.rollback().await.unwrap();
        drop(tx);
        w.db.cleanup().await.unwrap();
    });
}

/// R1 probe: under specific identification a receipt is not forced to carry a lot, while a later
/// delivery needs one. Whatever the rule, stock must not be received and then be impossible to
/// issue: either the receipt is refused or the delivery goes through.
// Tracking: P2-C7
#[ignore = "BUG P2-C7: a specific-method receipt without a lot is accepted and the stock cannot be shipped"]
#[test]
fn specific_receipt_never_strands_stock_that_cannot_be_issued() {
    run(|| async {
        let w = setup(Opts::STANDARD).await;
        let mut tx = su(&w).await;
        let (_, receipt) = purchase(&mut tx, &w, w.p.spec, "5", "100000").await;
        if validate(&mut tx, receipt).await.is_err() {
            tx.rollback().await.unwrap();
            drop(tx);
            w.db.cleanup().await.unwrap();
            return;
        }
        let id = transfer(&mut tx, &w, "outgoing", w.p.spec, "1", None).await;
        let delivered = validate(&mut tx, id).await;
        assert!(
            delivered.is_ok(),
            "stock received under the specific method without a lot cannot be shipped: {delivered:?}"
        );
        tx.rollback().await.unwrap();
        drop(tx);
        w.db.cleanup().await.unwrap();
    });
}

/// After a price change, a vendor return on a FIFO book: the oldest layer (100,000) leaves while the
/// purchase accrual being settled is 120,000. The difference needs the variance account, which a
/// book of any costing method must have before it is published (P2-R4).
// Tracking: P2-C8
#[test]
fn vendor_return_after_a_price_change_posts_the_difference_to_the_variance_account() {
    run(|| async {
        let w = setup(Opts {
            standard: false,
            ..Opts::STANDARD
        })
        .await;
        let mut tx = su(&w).await;
        receive(&mut tx, &w, w.p.fifo, "5", "100000").await;
        let (_, second) = receive(&mut tx, &w, w.p.fifo, "5", "120000").await;
        return_some(&mut tx, second, "1").await;
        assert_eq!(unbalanced_entries(&mut tx).await, 0);
        let variance: String = tx
            .query(
                "SELECT COALESCE(sum(balance), 0)::text FROM account_move_line WHERE account_id = $1",
                &[&w.var],
            )
            .await
            .unwrap()[0]
            .get(0);
        assert_eq!(
            variance.parse::<Decimal>().unwrap(),
            Decimal::from(-20_000),
            "the accrual settled is worth more than the stock that left"
        );
        tx.rollback().await.unwrap();
        drop(tx);
        w.db.cleanup().await.unwrap();
    });
}
