// SPDX-License-Identifier: MIT OR Apache-2.0
//! The other events of the matrix against PostgreSQL: counts, scrap, vendor return, landed cost,
//! transfers between warehouses, the no-book case and the refusal cells.

use super::*;

fn sorted(mut lines: Vec<(i64, Decimal)>) -> Vec<(i64, Decimal)> {
    lines.sort_by_key(|line| line.0);
    lines
}

async fn quant_id(tx: &mut Transaction, product: i64, location: i64) -> i64 {
    tx.query(
        "SELECT id FROM stock_quant WHERE product_id=$1 AND location_id=$2",
        &[&product, &location],
    )
    .await
    .unwrap()[0]
        .get(0)
}

/// Count the quant of `product` at `location` as `counted` and apply it.
async fn count(tx: &mut Transaction, w: &W, product: i64, location: i64, counted: &str) {
    let quant = quant_id(tx, product, location).await;
    let record = tx
        .env()
        .with_company(w.company)
        .unwrap()
        .records("stock.quant")
        .unwrap()
        .browse([quant])
        .unwrap();
    record
        .write(
            tx,
            RawVals::new()
                .set_cell("inventory_quantity", Cell::Decimal(dec(counted)))
                .set_cell("inventory_quantity_set", Cell::Bool(true)),
        )
        .await
        .unwrap();
    record
        .call::<(), ()>(tx, "action_apply_inventory", ())
        .await
        .unwrap();
}

/// M06 and M07: a count that finds fewer units books a loss at the cost that leaves; a count
/// that finds more books a gain at the current average cost.
#[test]
fn count_loss_and_gain_post_at_the_average_cost() {
    run(|| async {
        let w = setup(Opts::STANDARD).await;
        let mut tx = su(&w).await;
        let stock = stock_location(&mut tx, &w).await;
        receive(&mut tx, &w, w.p.avg, "10", "100000").await;

        count(&mut tx, &w, w.p.avg, stock, "8").await;
        assert_eq!(
            sorted(entry_of(&mut tx, w.p.avg, "inventory_loss").await),
            sorted(vec![(w.asset, dec("-200000")), (w.adj, dec("200000"))])
        );
        assert_eq!(pool(&mut tx, w.p.avg).await, (dec("8"), dec("800000")));

        count(&mut tx, &w, w.p.avg, stock, "9").await;
        assert_eq!(
            sorted(entry_of(&mut tx, w.p.avg, "inventory_gain").await),
            sorted(vec![(w.asset, dec("100000")), (w.adj, dec("-100000"))])
        );
        assert_eq!(pool(&mut tx, w.p.avg).await, (dec("9"), dec("900000")));
        assert_eq!(gl(&mut tx, w.asset).await, dec("900000"));
        assert_eq!(on_hand(&mut tx, w.p.avg, stock).await, dec("9"));
        assert_eq!(unbalanced_entries(&mut tx).await, 0);
        tx.commit().await.unwrap();
        drop(tx);
        w.db.cleanup().await.unwrap();
    });
}

/// M06: a scrap order writes the units off at their cost.
#[test]
fn scrap_writes_off_units_at_cost() {
    run(|| async {
        let w = setup(Opts::STANDARD).await;
        let mut tx = su(&w).await;
        let stock = stock_location(&mut tx, &w).await;
        receive(&mut tx, &w, w.p.fifo, "10", "100000").await;
        let scrap_location: i64 = tx
            .query(
                "SELECT id FROM stock_location WHERE usage='inventory' AND name='Scrap' ORDER BY id LIMIT 1",
                &[],
            )
            .await
            .unwrap()[0]
            .get(0);
        let scrap = tx
            .env()
            .with_company(w.company)
            .unwrap()
            .records("stock.scrap")
            .unwrap()
            .create(
                &mut tx,
                vec![
                    RawVals::new()
                        .set_cell("company_id", Cell::Id(w.company))
                        .set_cell("product_id", Cell::Id(w.p.fifo))
                        .set_cell("scrap_qty", Cell::Decimal(dec("2")))
                        .set_cell("product_uom_id", Cell::Id(w.unit))
                        .set_cell("location_id", Cell::Id(stock))
                        .set_cell("scrap_location_id", Cell::Id(scrap_location)),
                ],
            )
            .await
            .unwrap();
        scrap
            .call::<(), ()>(&mut tx, "action_validate", ())
            .await
            .unwrap();
        assert_eq!(
            sorted(entry_of(&mut tx, w.p.fifo, "inventory_loss").await),
            sorted(vec![(w.asset, dec("-200000")), (w.adj, dec("200000"))])
        );
        assert_eq!(pool(&mut tx, w.p.fifo).await, (dec("8"), dec("800000")));
        assert_eq!(unbalanced_entries(&mut tx).await, 0);
        tx.commit().await.unwrap();
        drop(tx);
        w.db.cleanup().await.unwrap();
    });
}

/// M10: a vendor return releases the purchase accrual it settles; with no price change there is
/// no variance.
#[test]
fn vendor_return_releases_the_accrual_at_the_purchase_cost() {
    run(|| async {
        let w = setup(Opts::STANDARD).await;
        let mut tx = su(&w).await;
        let (_, receipt) = receive(&mut tx, &w, w.p.avg, "10", "100000").await;
        return_some(&mut tx, receipt, "2").await;
        assert_eq!(
            sorted(entry_of(&mut tx, w.p.avg, "vendor_return").await),
            sorted(vec![(w.asset, dec("-200000")), (w.grni, dec("200000"))])
        );
        assert_eq!(pool(&mut tx, w.p.avg).await, (dec("8"), dec("800000")));
        assert_eq!(gl(&mut tx, w.grni).await, dec("-800000"));
        assert_eq!(unbalanced_entries(&mut tx).await, 0);
        tx.commit().await.unwrap();
        drop(tx);
        w.db.cleanup().await.unwrap();
    });
}

/// A landed cost document of `amount` on the receipt `picking`, validated by manager A and its
/// requests approved by manager B. Returns the document id.
async fn landed_cost(w: &W, picking_id: i64, amount: &str) -> i64 {
    let mut tx = w.orm.begin(w.a).await.unwrap();
    let env = tx.env().with_company(w.company).unwrap();
    let document = env
        .records("stock.landed.cost")
        .unwrap()
        .create(
            &mut tx,
            vec![
                RawVals::new()
                    .set_cell("company_id", Cell::Id(w.company))
                    .set_cell("account_journal_id", Cell::Id(w.journal))
                    .set_commands(
                        "picking_ids",
                        [Command::Set(vec![RecId::from_real(picking_id).unwrap()])],
                    )
                    .set_commands(
                        "cost_lines",
                        [Command::Create(
                            RawVals::new()
                                .set_cell("product_id", Cell::Id(w.p.service))
                                .set_cell("account_id", Cell::Id(w.expense))
                                .set_cell("split_method", text("equal"))
                                .set_cell("price_unit", Cell::Decimal(dec(amount))),
                        )],
                    ),
            ],
        )
        .await
        .unwrap();
    document
        .call::<(), ()>(&mut tx, "compute_landed_cost", ())
        .await
        .unwrap();
    document
        .call::<(), ()>(&mut tx, "button_validate", ())
        .await
        .unwrap();
    tx.commit().await.unwrap();
    drop(tx);
    let id = document.ids()[0];
    let mut read = su(&w).await;
    let requests: Vec<i64> = read
        .query(
            "SELECT id FROM stock_cost_adjustment WHERE landed_document_id=$1 ORDER BY id",
            &[&id],
        )
        .await
        .unwrap()
        .iter()
        .map(|row| row.get(0))
        .collect();
    read.rollback().await.unwrap();
    drop(read);
    assert!(!requests.is_empty(), "the document raised cost requests");
    for request in requests {
        approve_adjustment(w, w.b, request).await.unwrap();
    }
    id
}

async fn landed_state(tx: &mut Transaction, id: i64) -> String {
    tx.query("SELECT state FROM stock_landed_cost WHERE id=$1", &[&id])
        .await
        .unwrap()[0]
        .get(0)
}

/// M13: freight allocated to a received lot raises the inventory value against the clearing
/// account of the cost line.
#[test]
fn landed_cost_on_a_receipt_raises_inventory_value() {
    run(|| async {
        let w = setup(Opts::STANDARD).await;
        let mut tx = su(&w).await;
        let (_, receipt) = receive(&mut tx, &w, w.p.avg, "10", "100000").await;
        tx.commit().await.unwrap();
        drop(tx);
        let document = landed_cost(&w, receipt, "100000").await;
        let mut tx = su(&w).await;
        assert_eq!(landed_state(&mut tx, document).await, "done");
        assert_eq!(pool(&mut tx, w.p.avg).await, (dec("10"), dec("1100000")));
        assert_eq!(gl(&mut tx, w.asset).await, dec("1100000"));
        assert_eq!(gl(&mut tx, w.expense).await, dec("-100000"));
        assert_eq!(unbalanced_entries(&mut tx).await, 0);
        tx.commit().await.unwrap();
        drop(tx);
        w.db.cleanup().await.unwrap();
    });
}

/// M13: freight that arrives after 4 of the 10 units were sold is shared between the units still
/// on hand and the cost of goods sold; the total is conserved.
#[test]
fn landed_cost_after_a_partial_sale_is_shared_with_cost_of_goods_sold() {
    run(|| async {
        let w = setup(Opts::STANDARD).await;
        let mut tx = su(&w).await;
        let (_, receipt) = receive(&mut tx, &w, w.p.avg, "10", "100000").await;
        ship(&mut tx, &w, w.p.avg, "4").await;
        tx.commit().await.unwrap();
        drop(tx);
        let document = landed_cost(&w, receipt, "100000").await;
        let mut tx = su(&w).await;
        assert_eq!(landed_state(&mut tx, document).await, "done");
        let asset = gl(&mut tx, w.asset).await;
        let cogs = gl(&mut tx, w.cogs).await;
        assert_eq!(asset + cogs, dec("1100000"), "the freight is conserved");
        assert_eq!(gl(&mut tx, w.expense).await, dec("-100000"));
        assert_eq!(pool(&mut tx, w.p.avg).await, (dec("6"), asset));
        // 6 of the 10 units remain: 6/10 of the freight stays in inventory, 4/10 reaches the
        // cost of sales
        assert_eq!(asset, dec("660000"));
        assert_eq!(cogs, dec("440000"));
        assert_eq!(unbalanced_entries(&mut tx).await, 0);
        tx.commit().await.unwrap();
        drop(tx);
        w.db.cleanup().await.unwrap();
    });
}

/// M12: a transfer between two warehouses of a book that values stock per warehouse moves the
/// value with the units; the total value and the control account do not change.
#[test]
fn transfer_between_warehouses_keeps_total_value_and_moves_it_per_site() {
    run(|| async {
        let w = setup(Opts {
            site: true,
            standard: false,
            ..Opts::STANDARD
        })
        .await;
        let mut tx = su(&w).await;
        let jakarta = stock_location(&mut tx, &w).await;
        receive(&mut tx, &w, w.p.avg, "10", "100000").await;
        let jakarta_site: i64 = tx
            .query(
                "SELECT id FROM stock_warehouse WHERE company_id=$1 ORDER BY id LIMIT 1",
                &[&w.company],
            )
            .await
            .unwrap()[0]
            .get(0);
        let surabaya_site = tx
            .env()
            .with_company(w.company)
            .unwrap()
            .records("stock.warehouse")
            .unwrap()
            .create(
                &mut tx,
                vec![
                    RawVals::new()
                        .set_cell("name", text("Surabaya"))
                        .set_cell("code", text("SBY"))
                        .set_cell("company_id", Cell::Id(w.company)),
                ],
            )
            .await
            .unwrap()
            .ids()[0];
        let surabaya: i64 = tx
            .query(
                "SELECT lot_stock_id FROM stock_warehouse WHERE id=$1",
                &[&surabaya_site],
            )
            .await
            .unwrap()[0]
            .get(0);
        let entries_before = inventory_entries(&mut tx, &w).await;
        let id = transfer(
            &mut tx,
            &w,
            "internal",
            w.p.avg,
            "4",
            Some((jakarta, surabaya)),
        )
        .await;
        validate(&mut tx, id).await.unwrap();
        let sites: Vec<(Option<i64>, Decimal, Decimal)> = tx
            .query(
                "SELECT cost_site_id, quantity, value FROM stock_cost_pool WHERE product_id=$1 ORDER BY cost_site_id",
                &[&w.p.avg],
            )
            .await
            .unwrap()
            .iter()
            .map(|row| (row.get(0), row.get(1), row.get(2)))
            .collect();
        assert_eq!(
            sites,
            vec![
                (Some(jakarta_site), dec("6"), dec("600000")),
                (Some(surabaya_site), dec("4"), dec("400000")),
            ]
        );
        assert_eq!(pool(&mut tx, w.p.avg).await, (dec("10"), dec("1000000")));
        assert_eq!(gl(&mut tx, w.asset).await, dec("1000000"));
        assert_eq!(
            inventory_entries(&mut tx, &w).await,
            entries_before,
            "a transfer between sites of one control account posts no net entry"
        );
        assert_eq!(on_hand(&mut tx, w.p.avg, surabaya).await, dec("4"));
        assert_eq!(unbalanced_entries(&mut tx).await, 0);
        tx.commit().await.unwrap();
        drop(tx);
        w.db.cleanup().await.unwrap();
    });
}

/// M11/M12: a transfer between two warehouses of a book that values stock per company changes
/// nothing in the cost pool and posts nothing.
#[test]
fn transfer_between_warehouses_of_one_pool_posts_nothing() {
    run(|| async {
        let w = setup(Opts::STANDARD).await;
        let mut tx = su(&w).await;
        let jakarta = stock_location(&mut tx, &w).await;
        receive(&mut tx, &w, w.p.avg, "10", "100000").await;
        let surabaya_site = tx
            .env()
            .with_company(w.company)
            .unwrap()
            .records("stock.warehouse")
            .unwrap()
            .create(
                &mut tx,
                vec![
                    RawVals::new()
                        .set_cell("name", text("Surabaya"))
                        .set_cell("code", text("SBY"))
                        .set_cell("company_id", Cell::Id(w.company)),
                ],
            )
            .await
            .unwrap()
            .ids()[0];
        let surabaya: i64 = tx
            .query(
                "SELECT lot_stock_id FROM stock_warehouse WHERE id=$1",
                &[&surabaya_site],
            )
            .await
            .unwrap()[0]
            .get(0);
        let entries = inventory_entries(&mut tx, &w).await;
        let rows = distributions(&mut tx, w.p.avg, "receipt").await;
        let id = transfer(&mut tx, &w, "internal", w.p.avg, "3", Some((jakarta, surabaya))).await;
        validate(&mut tx, id).await.unwrap();
        assert_eq!(pool(&mut tx, w.p.avg).await, (dec("10"), dec("1000000")));
        assert_eq!(inventory_entries(&mut tx, &w).await, entries);
        assert_eq!(distributions(&mut tx, w.p.avg, "receipt").await, rows);
        assert_eq!(on_hand(&mut tx, w.p.avg, surabaya).await, dec("3"));
        tx.commit().await.unwrap();
        drop(tx);
        w.db.cleanup().await.unwrap();
    });
}

/// M23: with no published primary book a receipt and a delivery are accepted and nothing is
/// posted: no distribution, no pool and no journal entry.
#[test]
fn without_a_published_book_stock_moves_post_nothing() {
    run(|| async {
        let w = setup(Opts {
            book: false,
            ..Opts::STANDARD
        })
        .await;
        let mut tx = su(&w).await;
        let stock = stock_location(&mut tx, &w).await;
        receive(&mut tx, &w, w.p.avg, "10", "100000").await;
        ship(&mut tx, &w, w.p.avg, "4").await;
        assert_eq!(on_hand(&mut tx, w.p.avg, stock).await, dec("6"));
        let rows: i64 = tx
            .query("SELECT count(*) FROM stock_cost_distribution", &[])
            .await
            .unwrap()[0]
            .get(0);
        assert_eq!(rows, 0);
        assert_eq!(pool(&mut tx, w.p.avg).await, (dec("0"), dec("0")));
        assert_eq!(inventory_entries(&mut tx, &w).await, 0);
        tx.commit().await.unwrap();
        drop(tx);
        w.db.cleanup().await.unwrap();
    });
}

/// M13 without a book: the landed cost document completes without any journal
/// entry and raises the product cost instead.
#[test]
fn landed_cost_without_a_book_completes_with_no_journal_entry() {
    run(|| async {
        let w = setup(Opts {
            book: false,
            ..Opts::STANDARD
        })
        .await;
        let mut tx = su(&w).await;
        let (_, receipt) = receive(&mut tx, &w, w.p.avg, "10", "100000").await;
        tx.commit().await.unwrap();
        drop(tx);
        let mut tx = w.orm.begin(w.admin).await.unwrap();
        let env = tx.env().with_company(w.company).unwrap();
        let document = env
            .records("stock.landed.cost")
            .unwrap()
            .create(
                &mut tx,
                vec![
                    RawVals::new()
                        .set_cell("company_id", Cell::Id(w.company))
                        .set_cell("account_journal_id", Cell::Id(w.journal))
                        .set_commands(
                            "picking_ids",
                            [Command::Set(vec![RecId::from_real(receipt).unwrap()])],
                        )
                        .set_commands(
                            "cost_lines",
                            [Command::Create(
                                RawVals::new()
                                    .set_cell("product_id", Cell::Id(w.p.service))
                                    .set_cell("account_id", Cell::Id(w.expense))
                                    .set_cell("split_method", text("equal"))
                                    .set_cell("price_unit", Cell::Decimal(dec("100000"))),
                            )],
                        ),
                ],
            )
            .await
            .unwrap();
        document
            .call::<(), ()>(&mut tx, "compute_landed_cost", ())
            .await
            .unwrap();
        document
            .call::<(), ()>(&mut tx, "button_validate", ())
            .await
            .unwrap();
        assert_eq!(landed_state(&mut tx, document.ids()[0]).await, "done");
        assert_eq!(inventory_entries(&mut tx, &w).await, 0);
        let moves: i64 = tx
            .query(
                "SELECT count(*) FROM account_move WHERE state='posted' AND journal_id=$1",
                &[&w.journal],
            )
            .await
            .unwrap()[0]
            .get(0);
        assert_eq!(moves, 0);
        tx.commit().await.unwrap();
        drop(tx);
        w.db.cleanup().await.unwrap();
    });
}

/// M04: a receipt that is not linked to a confirmed priced purchase line is refused and leaves
/// no trace.
#[test]
fn receipt_without_a_priced_purchase_line_is_refused() {
    run(|| async {
        let w = setup(Opts::STANDARD).await;
        let mut tx = su(&w).await;
        let id = transfer(&mut tx, &w, "incoming", w.p.avg, "1", None).await;
        refused(
            validate(&mut tx, id).await,
            "Link this supplier receipt to exactly one confirmed purchase line",
        );
        assert_eq!(distributions(&mut tx, w.p.avg, "receipt").await, 0);
        assert_eq!(pool(&mut tx, w.p.avg).await, (dec("0"), dec("0")));
        assert_eq!(inventory_entries(&mut tx, &w).await, 0);
        tx.rollback().await.unwrap();
        drop(tx);
        w.db.cleanup().await.unwrap();
    });
}

/// M09: a customer return that does not come from a valued delivery is refused.
#[test]
fn customer_return_without_an_original_document_is_refused() {
    run(|| async {
        let w = setup(Opts::STANDARD).await;
        let mut tx = su(&w).await;
        receive(&mut tx, &w, w.p.avg, "10", "100000").await;
        let stock = stock_location(&mut tx, &w).await;
        let customers: i64 = tx
            .query(
                "SELECT id FROM stock_location WHERE usage='customer' ORDER BY id LIMIT 1",
                &[],
            )
            .await
            .unwrap()[0]
            .get(0);
        let id = transfer(
            &mut tx,
            &w,
            "incoming",
            w.p.avg,
            "1",
            Some((customers, stock)),
        )
        .await;
        refused(
            validate(&mut tx, id).await,
            "Create the stock return from its original valued document",
        );
        assert_eq!(pool(&mut tx, w.p.avg).await, (dec("10"), dec("1000000")));
        tx.rollback().await.unwrap();
        drop(tx);
        w.db.cleanup().await.unwrap();
    });
}

/// M15: a new standard cost is only accepted for the standard method.
#[test]
fn standard_revaluation_is_refused_for_every_other_method() {
    run(|| async {
        let w = setup(Opts::STANDARD).await;
        for product in [w.p.avg, w.p.fifo, w.p.spec, w.p.per] {
            let id = prepare_adjustment(
                &w,
                w.a,
                product,
                "standard_revaluation",
                "5",
                w.today,
                None,
            )
            .await;
            let error = approve_adjustment(&w, w.b, id).await;
            refused(error, "requires the Standard costing method");
        }
        w.db.cleanup().await.unwrap();
    });
}

/// M22 through the API: a cost adjustment dated before a later receipt of the same valuation unit
/// is refused, so history is never rewritten.
#[test]
fn cost_adjustment_dated_before_a_later_receipt_is_refused() {
    run(|| async {
        let w = setup(Opts::STANDARD).await;
        let mut tx = su(&w).await;
        receive(&mut tx, &w, w.p.std, "2", "100000").await;
        let before = pool(&mut tx, w.p.std).await;
        tx.commit().await.unwrap();
        drop(tx);
        let id = prepare_adjustment(
            &w,
            w.a,
            w.p.std,
            "standard_revaluation",
            "110000",
            day(w.today, -1),
            None,
        )
        .await;
        let error = approve_adjustment(&w, w.b, id).await;
        refused(error, "Later inventory postings exist");
        let mut tx = su(&w).await;
        assert_eq!(pool(&mut tx, w.p.std).await, before);
        assert_eq!(unbalanced_entries(&mut tx).await, 0);
        tx.rollback().await.unwrap();
        drop(tx);
        w.db.cleanup().await.unwrap();
    });
}

/// STD without an approved standard cost: the receipt is refused.
#[test]
fn standard_receipt_without_an_approved_standard_is_refused() {
    run(|| async {
        let w = setup(Opts {
            standard: false,
            ..Opts::STANDARD
        })
        .await;
        let mut tx = su(&w).await;
        let (_, receipt) = purchase(&mut tx, &w, w.p.std, "1", "100000").await;
        refused(
            validate(&mut tx, receipt).await,
            "Standard costing requires an approved unit cost",
        );
        assert_eq!(distributions(&mut tx, w.p.std, "receipt").await, 0);
        tx.rollback().await.unwrap();
        drop(tx);
        w.db.cleanup().await.unwrap();
    });
}

/// Selling before receiving: the delivery of units that are not on hand is refused natively and
/// posts nothing.
#[test]
fn delivery_of_units_never_received_is_refused() {
    run(|| async {
        let w = setup(Opts::STANDARD).await;
        let mut tx = su(&w).await;
        let id = transfer(&mut tx, &w, "outgoing", w.p.avg, "1", None).await;
        let error = validate(&mut tx, id).await.unwrap_err();
        eprintln!("sell before receipt is refused with: {error:?}");
        assert_eq!(distributions(&mut tx, w.p.avg, "delivery").await, 0);
        assert_eq!(pool(&mut tx, w.p.avg).await, (dec("0"), dec("0")));
        assert_eq!(inventory_entries(&mut tx, &w).await, 0);
        tx.rollback().await.unwrap();
        drop(tx);
        w.db.cleanup().await.unwrap();
    });
}

/// M22 (observation only): a receipt whose `done_at` is set to yesterday before validation, under
/// the average method. The native outcome is printed; the asserted invariants are that the cost
/// pool agrees with physical stock and that every entry balances.
// NOT COVERED (M22): the SQL write of done_at before validation is not a native way to backdate.
// Observed in run r6: receipt done, internal stock 15, cost pool (10, 1,000,000), so stock and pool
// disagree. Not confirmed as a product defect because the setup bypasses the API.
#[ignore = "NOT COVERED M22: receipt backdated by a raw SQL write of done_at shows pool 10 vs stock 15; unconfirmed, the column is engine-owned"]
#[test]
fn backdated_receipt_under_the_average_method_keeps_stock_and_pool_in_step() {
    run(|| async {
        let w = setup(Opts::STANDARD).await;
        let mut tx = su(&w).await;
        receive(&mut tx, &w, w.p.avg, "10", "100000").await;
        let (_, receipt) = purchase(&mut tx, &w, w.p.avg, "5", "120000").await;
        let yesterday = day(w.today, -1);
        tx.execute(
            "UPDATE stock_move_line SET done_at = $2::date::timestamp \
             WHERE move_id IN (SELECT id FROM stock_move WHERE picking_id=$1)",
            &[&receipt, &yesterday],
        )
        .await
        .unwrap();
        let lines: i64 = tx
            .query(
                "SELECT count(*) FROM stock_move_line WHERE move_id IN (SELECT id FROM stock_move WHERE picking_id=$1)",
                &[&receipt],
            )
            .await
            .unwrap()[0]
            .get(0);
        let result = validate(&mut tx, receipt).await;
        let state: String = tx
            .query("SELECT state FROM stock_picking WHERE id=$1", &[&receipt])
            .await
            .unwrap()[0]
            .get(0);
        let done_at: String = tx
            .query(
                "SELECT COALESCE(string_agg(done_at::text, ','), 'none') FROM stock_move_line WHERE move_id IN (SELECT id FROM stock_move WHERE picking_id=$1)",
                &[&receipt],
            )
            .await
            .unwrap()[0]
            .get(0);
        let stock: Decimal = tx
            .query(
                "SELECT COALESCE(SUM(q.quantity),0) FROM stock_quant q JOIN stock_location l ON l.id=q.location_id WHERE q.product_id=$1 AND l.usage='internal'",
                &[&w.p.avg],
            )
            .await
            .unwrap()[0]
            .get(0);
        let facts = format!(
            "result {result:?}; picking state {state}; move lines before {lines}; done_at {done_at}; \
             internal stock {stock}; pool {:?}",
            pool(&mut tx, w.p.avg).await
        );
        eprintln!("M22 observation: {facts}");
        // whatever the outcome, stock and the cost pool must agree and the entry must balance
        assert_eq!(pool(&mut tx, w.p.avg).await.0, stock, "{facts}");
        assert_eq!(unbalanced_entries(&mut tx).await, 0, "{facts}");
        tx.rollback().await.unwrap();
        drop(tx);
        w.db.cleanup().await.unwrap();
    });
}
