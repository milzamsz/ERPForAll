// SPDX-License-Identifier: MIT OR Apache-2.0
//! A vendor advance on stocked goods: the bill carries its rate, and the review of the price
//! difference brings it to the stock and to the units already sold.

use super::*;

/// 100 dollars of goods ordered at 16,200, 30 paid in advance at 16,000, billed at 16,500.
struct Import {
    world: World,
    team: Team,
    order: Records,
    line: i64,
    prepaid: i64,
    receipt: i64,
    movement: i64,
}

/// A company in rupiah that buys in dollars: at 16,200 for 60 days, 16,000 for 40 and 16,500 for 10.
/// Returns its prepayment account and the dollar too.
pub(super) async fn importer(tx: &mut Transaction, method: &str) -> (World, i64, i64) {
    let world = world_with(tx, method).await;
    let su = tx.env().with_company(world.company).unwrap();
    let idr = xmlid(tx, "base", "IDR").await;
    let usd = xmlid(tx, "base", "USD").await;
    rec(&su, "res.currency", idr)
        .write(tx, RawVals::new().set_cell("active", Cell::Bool(true)))
        .await
        .unwrap();
    let prepaid = create(
        tx,
        &su,
        "account.account",
        RawVals::new()
            .set_cell("code", text("PT1400"))
            .set_cell("name", text("PT1400"))
            .set_cell("account_type", text("asset_prepayments")),
    )
    .await
    .ids()[0];
    rec(&su, "res.company", world.company)
        .write(tx, RawVals::new().set_cell("currency_id", Cell::Id(idr)))
        .await
        .unwrap();
    rec(&su, "res.company", world.company)
        .write(
            tx,
            RawVals::new().set_cell("vendor_advance_account_id", Cell::Id(prepaid)),
        )
        .await
        .unwrap();
    let spot = xmlid(tx, "base", "rate_type_spot").await;
    for (days, rate) in [(60, "16200"), (40, "16000"), (10, "16500")] {
        for (currency, value) in [(idr, rate), (usd, "1")] {
            create(
                tx,
                &su,
                "res.currency.rate",
                RawVals::new()
                    .set_cell("name", Cell::Date(ago(&world, days)))
                    .set_cell("rate", Cell::Decimal(dec(value)))
                    .set_cell("currency_id", Cell::Id(currency))
                    .set_cell("rate_type_id", Cell::Id(spot))
                    .set_cell("company_id", Cell::Id(world.company)),
            )
            .await;
        }
    }
    (world, prepaid, usd)
}

async fn import(
    tx: &mut Transaction,
    method: &str,
    lines: impl FnOnce(&World) -> Vec<(i64, &'static str, &'static str)>,
) -> Import {
    import_with(tx, method, "30", lines).await
}

async fn import_with(
    tx: &mut Transaction,
    method: &str,
    percentage: &str,
    lines: impl FnOnce(&World) -> Vec<(i64, &'static str, &'static str)>,
) -> Import {
    let (world, prepaid, usd) = importer(tx, method).await;
    let su = tx.env().with_company(world.company).unwrap();
    let team = team(tx, world.company).await;
    let lines = lines(&world);
    let stocked = lines.iter().any(|(product, ..)| *product == world.goods);
    let items = lines.into_iter().map(|(product, quantity, price)| {
        Command::create(
            RawVals::new()
                .set_cell("product_id", Cell::Id(product))
                .set_cell("product_qty", Cell::Decimal(dec(quantity)))
                .set_cell("price_unit", Cell::Decimal(dec(price))),
        )
    });
    let buyer = env_for(tx, team.buyer, world.company);
    let order = create(
        tx,
        &buyer,
        "purchase.order",
        RawVals::new()
            .set_cell("partner_id", Cell::Id(world.vendor))
            .set_cell("company_id", Cell::Id(world.company))
            .set_cell("currency_id", Cell::Id(usd))
            .set_cell("date_order", Cell::DateTime(ago(&world, 55).at_midnight()))
            .set_commands("order_line", items.collect::<Vec<_>>()),
    )
    .await;
    order
        .call::<(), ()>(tx, "button_confirm", ())
        .await
        .unwrap();

    let wizard = create(
        tx,
        &su,
        "purchase.deposit",
        RawVals::new()
            .set_cell("order_id", Cell::Id(order.ids()[0]))
            .set_cell("method", text("percentage"))
            .set_cell("amount", Cell::Decimal(dec(percentage))),
    )
    .await;
    let paid = document(tx, &wizard, "action_create_bill", "account.move").await;
    paid.write(
        tx,
        RawVals::new()
            .set_cell("invoice_date", Cell::Date(ago(&world, 35)))
            .set_cell("date", Cell::Date(ago(&world, 35))),
    )
    .await
    .unwrap();
    paid.call::<(), ()>(tx, "action_post", ()).await.unwrap();
    assert_eq!(
        balance(tx, world.company, prepaid).await,
        dec(percentage) * dec("16000")
    );

    if !stocked {
        return Import {
            world,
            team,
            order,
            line: 0,
            prepaid,
            receipt: 0,
            movement: 0,
        };
    }
    let line = po_line_of(tx, order.ids()[0], world.goods).await;
    let (receipt, movement) = receipt_of(tx, line).await;
    // what does not arrive now stays on a receipt of its own
    let kind: i64 = scalar(
        tx,
        "SELECT picking_type_id FROM stock_picking WHERE id=$1",
        &[&receipt],
    )
    .await;
    rec(&su, "stock.picking.type", kind)
        .write(
            tx,
            RawVals::new().set_cell("create_backorder", text("always")),
        )
        .await
        .unwrap();
    Import {
        world,
        team,
        order,
        line,
        prepaid,
        receipt,
        movement,
    }
}

/// Everything arrives in one receipt.
async fn arrived(tx: &mut Transaction, i: &Import) {
    let stocker = env_for(tx, i.team.stocker, i.world.company);
    receive(tx, &stocker, i.movement, "10").await;
}

pub(super) fn ago(world: &World, days: i32) -> Date {
    Date::from_days(world.today.days() - days)
}

/// The posted bill of the order at today's rate, and its inventory clearing.
async fn billed(tx: &mut Transaction, i: &Import) -> (Records, i64) {
    let clerk = env_for(tx, i.team.clerk, i.world.company);
    let bill = document(
        tx,
        &i.order.with_env(clerk),
        "action_create_vendor_bill",
        "account.move",
    )
    .await;
    bill.write(
        tx,
        RawVals::new().set_cell("invoice_date", Cell::Date(i.world.today)),
    )
    .await
    .unwrap();
    bill.call::<(), ()>(tx, "action_post", ()).await.unwrap();
    assert_eq!(
        balance(tx, i.world.company, i.prepaid).await,
        Decimal::ZERO,
        "the bill released the advance"
    );
    let item = bill_item(tx, i.line, bill.ids()[0]).await;
    let clearing = scalar(
        tx,
        "SELECT id FROM stock_cost_bill_clearing WHERE bill_line_id=$1",
        &[&item],
    )
    .await;
    (bill, clearing)
}

/// One manager reviews the price difference and another approves it.
async fn settle(tx: &mut Transaction, i: &Import, clearing: i64, managers: [&str; 2]) {
    let mut envs = Vec::new();
    for login in managers {
        let id = user(
            tx,
            i.world.company,
            login,
            &[("account", "group_account_manager")],
        )
        .await;
        envs.push(env_for(tx, id, i.world.company));
    }
    rec(&envs[0], "stock.cost.bill.clearing", clearing)
        .call::<(), Value>(tx, "action_review_difference", ())
        .await
        .unwrap();
    let adjustments: Vec<i64> = tx
        .query(
            "SELECT a.id FROM stock_cost_adjustment a
             JOIN stock_cost_bill_variance v ON v.adjustment_id=a.id
             WHERE v.purchase_line_id=$1 AND a.state='draft' ORDER BY a.id",
            &[&i.line],
        )
        .await
        .unwrap()
        .iter()
        .map(|row| row.get(0))
        .collect();
    assert!(!adjustments.is_empty());
    for adjustment in adjustments {
        rec(&envs[0], "stock.cost.adjustment", adjustment)
            .call::<(), ()>(tx, "action_submit", ())
            .await
            .unwrap();
        rec(&envs[1], "stock.cost.adjustment", adjustment)
            .call::<(), ()>(tx, "action_approve", ())
            .await
            .unwrap();
    }
    assert_eq!(
        balance(tx, i.world.company, i.world.books.grni).await,
        Decimal::ZERO
    );
    entries_balance(tx, i.world.company).await;
}

/// A full credit note of the bill, posted today.
async fn credited(tx: &mut Transaction, i: &Import, bill: &Records) {
    let su = tx.env().with_company(i.world.company).unwrap();
    let wizard = create(
        tx,
        &su,
        "account.move.reversal",
        RawVals::new()
            .set_cell("move_id", Cell::Id(bill.ids()[0]))
            .set_cell("refund_method", text("cancel"))
            .set_cell("date", Cell::Date(i.world.today)),
    )
    .await;
    let _: Value = wizard.call(tx, "reverse_moves", ()).await.unwrap();
}

/// Delivers `quantity` of the goods to a customer.
async fn sell(tx: &mut Transaction, i: &Import, quantity: &str) {
    let su = tx.env().with_company(i.world.company).unwrap();
    let kind: i64 = scalar(
        tx,
        "SELECT t.id FROM stock_picking_type t JOIN stock_warehouse w ON w.id=t.warehouse_id
         WHERE w.company_id=$1 AND t.code='outgoing' ORDER BY t.id LIMIT 1",
        &[&i.world.company],
    )
    .await;
    let from: i64 = scalar(
        tx,
        "SELECT location_dest_id FROM stock_picking WHERE id=$1",
        &[&i.receipt],
    )
    .await;
    let to: i64 = scalar(
        tx,
        "SELECT id FROM stock_location WHERE usage='customer' ORDER BY id LIMIT 1",
        &[],
    )
    .await;
    let place = |vals: RawVals| {
        vals.set_cell("company_id", Cell::Id(i.world.company))
            .set_cell("location_id", Cell::Id(from))
            .set_cell("location_dest_id", Cell::Id(to))
    };
    let picking = create(
        tx,
        &su,
        "stock.picking",
        place(RawVals::new().set_cell("picking_type_id", Cell::Id(kind))),
    )
    .await;
    let movement = create(
        tx,
        &su,
        "stock.move",
        place(
            RawVals::new()
                .set_cell("picking_id", Cell::Id(picking.ids()[0]))
                .set_cell("product_id", Cell::Id(i.world.goods))
                .set_cell("product_uom_qty", Cell::Decimal(dec(quantity))),
        ),
    )
    .await;
    picking
        .call::<(), ()>(tx, "action_confirm", ())
        .await
        .unwrap();
    receive(tx, &su, movement.ids()[0], quantity).await;
}

fn goods(world: &World) -> Vec<(i64, &'static str, &'static str)> {
    vec![(world.goods, "10", "10")]
}

/// The table of the RFC, with 4 of 10 units sold before the review.
#[test]
fn an_advance_reaches_the_stock_and_the_units_already_sold() {
    run(async {
        for method in ["fifo", "average"] {
            let (db, orm) = installed().await;
            let mut tx = begin(&orm).await;
            let i = import(&mut tx, method, goods).await;
            arrived(&mut tx, &i).await;
            let (company, books) = (i.world.company, &i.world.books);
            assert_eq!(
                balance(&mut tx, company, books.inventory).await,
                dec("1620000"),
                "{method}: the rate of the order"
            );
            sell(&mut tx, &i, "4").await;
            let (_, clearing) = billed(&mut tx, &i).await;
            assert_eq!(balance(&mut tx, company, books.grni).await, dec("15000"));
            settle(&mut tx, &i, clearing, ["adv-one", "adv-two"]).await;
            assert_eq!(
                balance(&mut tx, company, books.inventory).await,
                dec("981000"),
                "{method}: 6 of 10 at 1,635,000"
            );
            assert_eq!(balance(&mut tx, company, books.cogs).await, dec("654000"));
            assert_eq!(
                book_value(&mut tx, company, books.book, i.world.goods).await,
                dec("981000"),
                "{method}: the stock ledger agrees"
            );
            drop(tx);
            drop(orm);
            db.cleanup().await.unwrap();
        }
    });
}

/// Everything goes back after the review: no unit is left to take the difference.
#[test]
fn a_full_return_after_the_review_clears_the_difference() {
    run(async {
        for method in ["fifo", "average"] {
            let (db, orm) = installed().await;
            let mut tx = begin(&orm).await;
            let i = import(&mut tx, method, goods).await;
            arrived(&mut tx, &i).await;
            let (company, books) = (i.world.company, &i.world.books);
            let (bill, clearing) = billed(&mut tx, &i).await;
            settle(&mut tx, &i, clearing, ["adv-one", "adv-two"]).await;
            assert_eq!(
                balance(&mut tx, company, books.inventory).await,
                dec("1635000")
            );
            let su = tx.env().with_company(company).unwrap();
            return_received(&mut tx, &su, i.receipt, "10").await;
            credited(&mut tx, &i, &bill).await;
            assert_eq!(
                balance(&mut tx, company, i.prepaid).await,
                dec("480000"),
                "the advance is back at its own value"
            );
            assert_eq!(balance(&mut tx, company, books.grni).await, dec("-15000"));
            settle(&mut tx, &i, clearing, ["adv-three", "adv-four"]).await;
            for account in [books.inventory, books.variance, books.cogs] {
                assert_eq!(
                    balance(&mut tx, company, account).await,
                    Decimal::ZERO,
                    "{method}"
                );
            }
            assert_eq!(
                book_value(&mut tx, company, books.book, i.world.goods).await,
                Decimal::ZERO
            );
            drop(tx);
            drop(orm);
            db.cleanup().await.unwrap();
        }
    });
}

/// An advance on goods and a service is spread by amount.
#[test]
fn a_mixed_order_spreads_its_advance_over_goods_and_services() {
    run(async {
        let (db, orm) = installed().await;
        let mut tx = begin(&orm).await;
        let i = import(&mut tx, "fifo", |world| {
            vec![(world.goods, "10", "6"), (world.service, "1", "40")]
        })
        .await;
        arrived(&mut tx, &i).await;
        let (company, books) = (i.world.company, &i.world.books);
        let (_, clearing) = billed(&mut tx, &i).await;
        // 60 and 40 at 16,500, less 15,000 for the advance by amount
        assert_eq!(
            balance(&mut tx, company, books.expense).await,
            dec("654000")
        );
        assert_eq!(balance(&mut tx, company, books.grni).await, dec("9000"));
        settle(&mut tx, &i, clearing, ["adv-one", "adv-two"]).await;
        assert_eq!(
            balance(&mut tx, company, books.inventory).await,
            dec("981000")
        );
        drop(tx);
        drop(orm);
        db.cleanup().await.unwrap();
    });
}

/// Everything goes back before the review: the documents agree and nothing is left to settle.
#[test]
fn a_full_return_before_the_review_leaves_nothing_to_settle() {
    run(async {
        let (db, orm) = installed().await;
        let mut tx = begin(&orm).await;
        let i = import(&mut tx, "fifo", goods).await;
        arrived(&mut tx, &i).await;
        let (company, books) = (i.world.company, &i.world.books);
        let (bill, _) = billed(&mut tx, &i).await;
        let su = tx.env().with_company(company).unwrap();
        return_received(&mut tx, &su, i.receipt, "10").await;
        credited(&mut tx, &i, &bill).await;
        for account in [books.grni, books.inventory, books.variance] {
            assert_eq!(balance(&mut tx, company, account).await, Decimal::ZERO);
        }
        assert_eq!(balance(&mut tx, company, i.prepaid).await, dec("480000"));
        drop(tx);
        drop(orm);
        db.cleanup().await.unwrap();
    });
}

/// Two receipts of 9 and 1 units go back after the review: each gives back its own correction.
#[test]
fn a_full_return_of_two_receipts_gives_back_each_correction() {
    run(async {
        let (db, orm) = installed().await;
        let mut tx = begin(&orm).await;
        let i = import(&mut tx, "fifo", goods).await;
        let (company, books) = (i.world.company, &i.world.books);
        let stocker = env_for(&tx, i.team.stocker, company);
        receive(&mut tx, &stocker, i.movement, "9").await;
        let rest: i64 = scalar(
            &mut tx,
            "SELECT id FROM stock_move WHERE state NOT IN ('done','cancel') ORDER BY id DESC LIMIT 1",
            &[],
        )
        .await;
        let second: i64 = scalar(
            &mut tx,
            "SELECT picking_id FROM stock_move WHERE id=$1",
            &[&rest],
        )
        .await;
        receive(&mut tx, &stocker, rest, "1").await;
        let (bill, clearing) = billed(&mut tx, &i).await;
        settle(&mut tx, &i, clearing, ["adv-one", "adv-two"]).await;
        let su = tx.env().with_company(company).unwrap();
        return_received(&mut tx, &su, i.receipt, "9").await;
        return_received(&mut tx, &su, second, "1").await;
        credited(&mut tx, &i, &bill).await;
        assert_eq!(balance(&mut tx, company, books.grni).await, dec("-15000"));
        settle(&mut tx, &i, clearing, ["adv-three", "adv-four"]).await;
        let last: Vec<Decimal> = tx
            .query(
                "SELECT v.amount FROM stock_cost_bill_variance v ORDER BY v.id",
                &[],
            )
            .await
            .unwrap()
            .iter()
            .map(|row| row.get::<_, Decimal>(0).normalize())
            .collect();
        assert_eq!(last, ["13500", "1500", "-13500", "-1500"].map(dec));
        for account in [books.inventory, books.variance, books.cogs] {
            assert_eq!(balance(&mut tx, company, account).await, Decimal::ZERO);
        }
        drop(tx);
        drop(orm);
        db.cleanup().await.unwrap();
    });
}

/// 4 of 10 units go back after the review; the credit note names 4 units.
#[test]
fn a_part_that_goes_back_leaves_the_rest_at_its_cost() {
    run(async {
        let (db, orm) = installed().await;
        let mut tx = begin(&orm).await;
        let i = import(&mut tx, "fifo", goods).await;
        arrived(&mut tx, &i).await;
        let (company, books) = (i.world.company, &i.world.books);
        let (_, clearing) = billed(&mut tx, &i).await;
        settle(&mut tx, &i, clearing, ["adv-one", "adv-two"]).await;
        let su = tx.env().with_company(company).unwrap();
        return_received(&mut tx, &su, i.receipt, "4").await;
        assert_eq!(
            balance(&mut tx, company, books.inventory).await,
            dec("981000"),
            "6 of 10 at 1,635,000"
        );
        // 4 of 10 at the rate of the order leave the clearing account; the rest is the variance
        assert_eq!(balance(&mut tx, company, books.grni).await, dec("648000"));
        assert_eq!(balance(&mut tx, company, books.variance).await, dec("6000"));
        assert_eq!(
            book_value(&mut tx, company, books.book, i.world.goods).await,
            dec("981000")
        );
        drop(tx);
        drop(orm);
        db.cleanup().await.unwrap();
    });
}

/// Bills follow the receipts: each takes its share of the advance, at the value of the advance.
#[test]
fn two_bills_share_the_advance_at_its_own_value() {
    run(async {
        let (db, orm) = installed().await;
        let mut tx = begin(&orm).await;
        let i = import(&mut tx, "fifo", goods).await;
        let (company, books) = (i.world.company, &i.world.books);
        let stocker = env_for(&tx, i.team.stocker, company);
        let clerk = env_for(&tx, i.team.clerk, company);
        let mut movement = i.movement;
        let mut clearing = 0;
        for (units, left) in [("2", "384000"), ("8", "0")] {
            receive(&mut tx, &stocker, movement, units).await;
            let bill = document(
                &mut tx,
                &i.order.with_env(clerk.clone()),
                "action_bill_remaining",
                "account.move",
            )
            .await;
            bill.write(
                &mut tx,
                RawVals::new().set_cell("invoice_date", Cell::Date(i.world.today)),
            )
            .await
            .unwrap();
            bill.call::<(), ()>(&mut tx, "action_post", ())
                .await
                .unwrap();
            assert_eq!(balance(&mut tx, company, i.prepaid).await, dec(left));
            let item = bill_item(&mut tx, i.line, bill.ids()[0]).await;
            clearing = scalar(
                &mut tx,
                "SELECT id FROM stock_cost_bill_clearing WHERE bill_line_id=$1",
                &[&item],
            )
            .await;
            movement = scalar(
                &mut tx,
                "SELECT coalesce(max(id),0) FROM stock_move WHERE state NOT IN ('done','cancel')",
                &[],
            )
            .await;
        }
        settle(&mut tx, &i, clearing, ["adv-one", "adv-two"]).await;
        assert_eq!(
            balance(&mut tx, company, books.inventory).await,
            dec("1635000"),
            "30 at 16,000 and 70 at 16,500"
        );
        drop(tx);
        drop(orm);
        db.cleanup().await.unwrap();
    });
}

/// With standard cost the stock keeps its standard and the difference is a purchase variance.
#[test]
fn standard_cost_takes_the_difference_as_a_variance() {
    run(async {
        let (db, orm) = installed().await;
        let mut tx = begin(&orm).await;
        let i = import(&mut tx, "standard", goods).await;
        let (company, books) = (i.world.company, &i.world.books);
        let mut managers = Vec::new();
        for login in ["std-one", "std-two"] {
            let id = user(
                &mut tx,
                company,
                login,
                &[("account", "group_account_manager")],
            )
            .await;
            managers.push(env_for(&tx, id, company));
        }
        let price = create(
            &mut tx,
            &managers[0],
            "stock.cost.adjustment",
            RawVals::new()
                .set_cell("name", text("Standard"))
                .set_cell("company_id", Cell::Id(company))
                .set_cell("product_id", Cell::Id(i.world.goods))
                .set_cell("date", Cell::Date(i.world.today))
                .set_cell("kind", text("standard_revaluation"))
                .set_cell("amount", Cell::Decimal(dec("160000")))
                .set_cell("reason", text("First standard")),
        )
        .await
        .ids()[0];
        for (env, action) in managers.iter().zip(["action_submit", "action_approve"]) {
            rec(env, "stock.cost.adjustment", price)
                .call::<(), ()>(&mut tx, action, ())
                .await
                .unwrap();
        }
        arrived(&mut tx, &i).await;
        assert_eq!(
            balance(&mut tx, company, books.variance).await,
            dec("20000"),
            "the order at 16,200 against the standard"
        );
        let (_, clearing) = billed(&mut tx, &i).await;
        settle(&mut tx, &i, clearing, ["adv-one", "adv-two"]).await;
        assert_eq!(
            balance(&mut tx, company, books.inventory).await,
            dec("1600000")
        );
        assert_eq!(
            balance(&mut tx, company, books.variance).await,
            dec("35000")
        );
        drop(tx);
        drop(orm);
        db.cleanup().await.unwrap();
    });
}

/// Other stock in the pool takes its share of a sale, so less of the difference is sold.
#[test]
fn a_moving_average_with_other_stock_dilutes_the_difference() {
    run(async {
        let (db, orm) = installed().await;
        let mut tx = begin(&orm).await;
        let i = import(&mut tx, "average", goods).await;
        let (company, books) = (i.world.company, &i.world.books);
        let buyer = env_for(&tx, i.team.buyer, company);
        let stocker = env_for(&tx, i.team.stocker, company);
        let clerk = env_for(&tx, i.team.clerk, company);
        let (other, line) =
            confirmed_order(&mut tx, &buyer, &i.world, i.world.goods, "10", "100000").await;
        let (_, movement) = receipt_of(&mut tx, line).await;
        receive(&mut tx, &stocker, movement, "10").await;
        let bill = document(
            &mut tx,
            &other.with_env(clerk),
            "action_create_vendor_bill",
            "account.move",
        )
        .await;
        bill.write(
            &mut tx,
            RawVals::new().set_cell("invoice_date", Cell::Date(i.world.today)),
        )
        .await
        .unwrap();
        bill.call::<(), ()>(&mut tx, "action_post", ())
            .await
            .unwrap();
        arrived(&mut tx, &i).await;
        sell(&mut tx, &i, "4").await;
        assert_eq!(balance(&mut tx, company, books.cogs).await, dec("524000"));
        let (_, clearing) = billed(&mut tx, &i).await;
        settle(&mut tx, &i, clearing, ["adv-one", "adv-two"]).await;
        assert_eq!(
            balance(&mut tx, company, books.cogs).await,
            dec("527000"),
            "4 of 20 units took 3,000 of 15,000"
        );
        assert_eq!(
            balance(&mut tx, company, books.inventory).await,
            dec("2108000")
        );
        assert_eq!(
            book_value(&mut tx, company, books.book, i.world.goods).await,
            dec("2108000")
        );
        drop(tx);
        drop(orm);
        db.cleanup().await.unwrap();
    });
}

/// Billed on ordered quantities: the bill clears before the goods arrive.
#[test]
fn a_bill_before_the_receipt_settles_after_it() {
    run(async {
        let (db, orm) = installed().await;
        let mut tx = begin(&orm).await;
        let i = import(&mut tx, "fifo", goods).await;
        let (company, books) = (i.world.company, &i.world.books);
        let su = tx.env().with_company(company).unwrap();
        rec(&su, "product.product", i.world.goods)
            .write(
                &mut tx,
                RawVals::new().set_cell("purchase_method", text("purchase")),
            )
            .await
            .unwrap();
        let (_, clearing) = billed(&mut tx, &i).await;
        assert_eq!(balance(&mut tx, company, books.grni).await, dec("1635000"));
        arrived(&mut tx, &i).await;
        assert_eq!(balance(&mut tx, company, books.grni).await, dec("15000"));
        settle(&mut tx, &i, clearing, ["adv-one", "adv-two"]).await;
        assert_eq!(
            balance(&mut tx, company, books.inventory).await,
            dec("1635000")
        );
        drop(tx);
        drop(orm);
        db.cleanup().await.unwrap();
    });
}

/// The bill of the order 5 days ago, its service on a cost center, posted with native dimensions.
async fn with_center(tx: &mut Transaction, i: &Import) -> Records {
    let company = i.world.company;
    let su = tx.env().with_company(company).unwrap();
    rec(&su, "res.company", company)
        .write(
            tx,
            RawVals::new().set_cell("native_bill_dimensions", Cell::Bool(true)),
        )
        .await
        .unwrap();
    let plan = create(
        tx,
        &su,
        "account.analytic.plan",
        RawVals::new().set_cell("name", text("Departments")),
    )
    .await;
    let center = create(
        tx,
        &su,
        "account.analytic.account",
        RawVals::new()
            .set_cell("name", text("Workshop"))
            .set_cell("code", text("ADVC"))
            .set_cell("plan_id", Cell::Id(plan.ids()[0]))
            .set_cell("company_id", Cell::Id(company)),
    )
    .await;
    let bill = document(
        tx,
        &i.order.with_env(su.clone()),
        "action_create_vendor_bill",
        "account.move",
    )
    .await;
    bill.write(
        tx,
        RawVals::new()
            .set_cell("invoice_date", Cell::Date(ago(&i.world, 5)))
            .set_cell("date", Cell::Date(ago(&i.world, 5))),
    )
    .await
    .unwrap();
    let item: i64 = scalar(
        tx,
        "SELECT id FROM account_move_line WHERE move_id=$1 AND product_id=$2",
        &[&bill.ids()[0], &i.world.service],
    )
    .await;
    rec(&su, "account.move.line", item)
        .write(
            tx,
            RawVals::new().set_cell("analytic_account_id", Cell::Id(center.ids()[0])),
        )
        .await
        .unwrap();
    bill.call::<(), ()>(tx, "action_post", ()).await.unwrap();
    bill
}

/// A new rate before the credit note of today.
async fn rate_of_17000(tx: &mut Transaction, i: &Import) {
    let company = i.world.company;
    let su = tx.env().with_company(company).unwrap();
    for (code, rate) in [("IDR", "17000"), ("USD", "1")] {
        let currency = xmlid(tx, "base", code).await;
        let spot = xmlid(tx, "base", "rate_type_spot").await;
        create(
            tx,
            &su,
            "res.currency.rate",
            RawVals::new()
                .set_cell("name", Cell::Date(ago(&i.world, 2)))
                .set_cell("rate", Cell::Decimal(dec(rate)))
                .set_cell("currency_id", Cell::Id(currency))
                .set_cell("rate_type_id", Cell::Id(spot))
                .set_cell("company_id", Cell::Id(company)),
        )
        .await;
    }
}

/// With native dimensions a credit note keeps the original value of the cost. The advance returns
/// at its own value too, and the payable takes what is left.
#[test]
fn an_unedited_credit_note_with_dimensions_restores_both_original_values() {
    dimensions("30", ["1635000", "480000", "1155000"]);
}

/// The advance covers the whole bill: the credit note owes nothing, in no currency.
#[test]
fn a_credit_note_of_a_fully_covered_bill_leaves_no_payable() {
    dimensions("100", ["1600000", "1600000", "0"]);
}

fn dimensions(percentage: &'static str, [cost, advance, owed]: [&'static str; 3]) {
    run(async move {
        let (db, orm) = installed().await;
        let mut tx = begin(&orm).await;
        set_finance_features(&mut tx, true).await;
        let i = import_with(&mut tx, "fifo", percentage, |world| {
            vec![(world.service, "1", "100")]
        })
        .await;
        let (company, books) = (i.world.company, &i.world.books);
        let bill = with_center(&mut tx, &i).await;
        assert_eq!(balance(&mut tx, company, books.expense).await, dec(cost));
        assert_eq!(balance(&mut tx, company, i.prepaid).await, Decimal::ZERO);
        rate_of_17000(&mut tx, &i).await;
        credited(&mut tx, &i, &bill).await;
        assert_eq!(
            balance(&mut tx, company, books.expense).await,
            Decimal::ZERO
        );
        assert_eq!(balance(&mut tx, company, i.prepaid).await, dec(advance));
        let payable: Decimal = scalar(
            &mut tx,
            "SELECT COALESCE(SUM(l.balance),0) FROM account_move_line l JOIN account_move m ON m.id=l.move_id
             WHERE m.company_id=$1 AND m.move_type='in_refund' AND l.display_type='payment_term'",
            &[&company],
        )
        .await;
        assert_eq!(payable, dec(owed), "the original payable");
        let exchange: i64 = scalar(
            &mut tx,
            "SELECT count(*) FROM account_move_line WHERE company_id=$1 AND display_type='advance_exchange'",
            &[&company],
        )
        .await;
        assert_eq!(exchange, 0);
        entries_balance(&mut tx, company).await;
        drop(tx);
        drop(orm);
        db.cleanup().await.unwrap();
    });
}

/// Half of the bill keeps its original value and half does not. Each takes its own share of the
/// difference: the payable for the first, the line itself for the second.
#[test]
fn a_mixed_credit_note_shares_the_difference() {
    run(async {
        let (db, orm) = installed().await;
        let mut tx = begin(&orm).await;
        set_finance_features(&mut tx, true).await;
        let i = import(&mut tx, "fifo", |world| {
            vec![(world.goods, "10", "5"), (world.service, "1", "50")]
        })
        .await;
        arrived(&mut tx, &i).await;
        let (company, books) = (i.world.company, &i.world.books);
        let bill = with_center(&mut tx, &i).await;
        assert_eq!(
            balance(&mut tx, company, books.expense).await,
            dec("817500")
        );
        let before = balance(&mut tx, company, books.grni).await;
        rate_of_17000(&mut tx, &i).await;
        // the rest of the payable is settled at another rate, which is realised as usual
        let su = tx.env().with_company(company).unwrap();
        let mut accounts = Vec::new();
        for (code, kind) in [("PT7100", "income_other"), ("PT7200", "expense")] {
            let account = create(
                &mut tx,
                &su,
                "account.account",
                RawVals::new()
                    .set_cell("code", text(code))
                    .set_cell("name", text(code))
                    .set_cell("account_type", text(kind)),
            )
            .await;
            accounts.push(account.ids()[0]);
        }
        let exchange = create(
            &mut tx,
            &su,
            "account.journal",
            RawVals::new()
                .set_cell("name", text("Exchange"))
                .set_cell("code", text("PTX"))
                .set_cell("type", text("general"))
                .set_cell("company_id", Cell::Id(company)),
        )
        .await;
        rec(&su, "res.company", company)
            .write(
                &mut tx,
                RawVals::new()
                    .set_cell("currency_exchange_journal_id", Cell::Id(exchange.ids()[0]))
                    .set_cell("income_currency_exchange_account_id", Cell::Id(accounts[0]))
                    .set_cell(
                        "expense_currency_exchange_account_id",
                        Cell::Id(accounts[1]),
                    ),
            )
            .await
            .unwrap();
        credited(&mut tx, &i, &bill).await;
        assert_eq!(
            balance(&mut tx, company, books.expense).await,
            Decimal::ZERO
        );
        assert_eq!(balance(&mut tx, company, i.prepaid).await, dec("480000"));
        assert_eq!(
            before - balance(&mut tx, company, books.grni).await,
            dec("835000"),
            "15 at 16,000 and 35 at 17,000"
        );
        entries_balance(&mut tx, company).await;
        drop(tx);
        drop(orm);
        db.cleanup().await.unwrap();
    });
}

/// Two vendor advances of 30 dollars, at 16,000 and at 16,500. A bill deducts the oldest first, one
/// line per advance, unless the accountant names the other one. The cost takes their rates.
#[test]
fn a_vendor_bill_uses_the_oldest_advance_or_the_chosen_one() {
    run(async {
        let (db, orm) = installed().await;
        for (deduct, chosen, left, cost) in [
            ("45", false, "247500", "1635000"),
            ("30", true, "480000", "1650000"),
        ] {
            let mut tx = begin(&orm).await;
            let i = import(&mut tx, "fifo", |world| vec![(world.service, "1", "100")]).await;
            let company = i.world.company;
            let su = tx.env().with_company(company).unwrap();
            let request = async |tx: &mut Transaction, vals: RawVals| -> Records {
                let vals = vals.set_cell("order_id", Cell::Id(i.order.ids()[0]));
                let wizard = create(tx, &su, "purchase.deposit", vals).await;
                document(tx, &wizard, "action_create_bill", "account.move").await
            };
            let second = RawVals::new()
                .set_cell("method", text("percentage"))
                .set_cell("amount", Cell::Decimal(dec("30")));
            let second = request(&mut tx, second).await;
            let paid = Cell::Date(ago(&i.world, 8));
            second
                .write(
                    &mut tx,
                    RawVals::new()
                        .set_cell("invoice_date", paid.clone())
                        .set_cell("date", paid),
                )
                .await
                .unwrap();
            second
                .call::<(), ()>(&mut tx, "action_post", ())
                .await
                .unwrap();
            assert_eq!(balance(&mut tx, company, i.prepaid).await, dec("975000"));
            let bill = RawVals::new()
                .set_cell("method", text("regular"))
                .set_cell("override_deduction", Cell::Bool(true))
                .set_cell("deduction", Cell::Decimal(dec(deduct)));
            let bill = request(&mut tx, bill).await;
            let items: Vec<i64> = tx
                .query(
                    "SELECT id FROM account_move_line \
                     WHERE move_id=$1 AND advance_move_id IS NOT NULL ORDER BY id",
                    &[&bill.ids()[0]],
                )
                .await
                .unwrap()
                .iter()
                .map(|row| row.get(0))
                .collect();
            assert_eq!(items.len(), if chosen { 1 } else { 2 });
            let line = rec(&su, "account.move.line", items[0]);
            let name = |id: i64| RawVals::new().set_cell("advance_move_id", Cell::Id(id));
            let refused = tx
                .savepoint(async |tx| line.write(tx, name(bill.ids()[0])).await)
                .await
                .unwrap_err();
            assert!(refused.message().contains("same taxes"), "{refused}");
            if chosen {
                line.write(&mut tx, name(second.ids()[0])).await.unwrap();
            }
            bill.write(
                &mut tx,
                RawVals::new().set_cell("invoice_date", Cell::Date(i.world.today)),
            )
            .await
            .unwrap();
            bill.call::<(), ()>(&mut tx, "action_post", ())
                .await
                .unwrap();
            assert_eq!(balance(&mut tx, company, i.prepaid).await, dec(left));
            assert_eq!(
                balance(&mut tx, company, i.world.books.expense).await,
                dec(cost)
            );
            tx.rollback().await.unwrap();
        }
        drop(orm);
        db.cleanup().await.unwrap();
    });
}
