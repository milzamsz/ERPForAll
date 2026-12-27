// SPDX-License-Identifier: MIT OR Apache-2.0
//! Changing an unlocked, unrequested purchase order after its confirmation keeps the open incoming
//! demand equal to what is still ordered, and refuses what it cannot attribute.
use super::{create, installed, run};
use erp_orm::Records;
use erp_sdk::prelude::*;
use erp_sdk::{Context, SUPERUSER_ID};

/// (state, demand) of each move of a receipt and its backorders, oldest first.
async fn chain_demand(tx: &mut Transaction, picking: i64) -> Vec<(String, Decimal)> {
    tx.query(
        "SELECT m.state, m.product_uom_qty FROM stock_move m
         JOIN stock_picking p ON p.id=m.picking_id
         WHERE p.id=$1 OR p.backorder_id=$1 OR p.backorder_id IN
               (SELECT id FROM stock_picking WHERE backorder_id=$1)
         ORDER BY p.id",
        &[&picking],
    )
    .await
    .unwrap()
    .iter()
    .map(|row| (row.get(0), row.get(1)))
    .collect()
}

async fn set_ordered(tx: &mut Transaction, line: &Records, quantity: i64) -> Result<()> {
    line.write(
        tx,
        RawVals::new().set_cell("product_qty", Cell::Decimal(quantity.into())),
    )
    .await
}

/// Validate the open transfer with `done` units on its first move line, creating a backorder.
async fn receive(tx: &mut Transaction, picking: &Records, done: i64) {
    let _: () = picking.call(tx, "action_assign", ()).await.unwrap();
    let movement = picking.related(tx, "move_ids").await.unwrap().ids()[0];
    let detail: i64 = tx
        .query(
            "SELECT id FROM stock_move_line WHERE move_id=$1 ORDER BY id LIMIT 1",
            &[&movement],
        )
        .await
        .unwrap()[0]
        .get(0);
    picking
        .env()
        .records("stock.move.line")
        .unwrap()
        .browse([detail])
        .unwrap()
        .write(
            tx,
            RawVals::new().set_cell("quantity", Cell::Decimal(done.into())),
        )
        .await
        .unwrap();
    let _: () = picking.call(tx, "button_validate", ()).await.unwrap();
}

struct Fixture {
    company: i64,
    vendor: i64,
    bolt: i64,
}

async fn fixture(orm: &erp_orm::Orm) -> Fixture {
    let mut setup = orm.begin(SUPERUSER_ID).await.unwrap();
    let company: i64 = setup
        .query(
            "SELECT res_id FROM ir_model_data WHERE module='base' AND name='main_company'",
            &[],
        )
        .await
        .unwrap()[0]
        .get(0);
    let unit: i64 = setup
        .query(
            "SELECT res_id FROM ir_model_data WHERE module='uom' AND name='product_uom_unit'",
            &[],
        )
        .await
        .unwrap()[0]
        .get(0);
    let in_type: i64 = setup
        .query(
            "SELECT in_type_id FROM stock_warehouse WHERE company_id=$1 ORDER BY id LIMIT 1",
            &[&company],
        )
        .await
        .unwrap()[0]
        .get(0);
    let env = setup.env().with_company(company).unwrap();
    let vendor = create(
        &mut setup,
        &env,
        "res.partner",
        RawVals::new().set_cell("name", Cell::Str("Reduction supplier".into())),
    )
    .await;
    let bolt = create(
        &mut setup,
        &env,
        "product.product",
        RawVals::new()
            .set_cell("name", Cell::Str("Bolt".into()))
            .set_cell("type", Cell::Str("consu".into()))
            .set_cell("is_storable", Cell::Bool(true))
            .set_cell("uom_id", Cell::Id(unit)),
    )
    .await;
    env.records("stock.picking.type")
        .unwrap()
        .browse([in_type])
        .unwrap()
        .write(
            &mut setup,
            RawVals::new().set_cell("create_backorder", Cell::Str("always".into())),
        )
        .await
        .unwrap();
    setup.commit().await.unwrap();
    Fixture {
        company,
        vendor: vendor.ids()[0],
        bolt: bolt.ids()[0],
    }
}

async fn confirm_order(tx: &mut Transaction, fx: &Fixture, quantity: i64) -> (Records, Records) {
    let env = tx.env();
    let po = create(
        tx,
        &env,
        "purchase.order",
        RawVals::new()
            .set_cell("partner_id", Cell::Id(fx.vendor))
            .set_commands(
                "order_line",
                [Command::Create(
                    RawVals::new()
                        .set_cell("product_id", Cell::Id(fx.bolt))
                        .set_cell("price_unit", Cell::Decimal(1.into()))
                        .set_cell("product_qty", Cell::Decimal(quantity.into())),
                )],
            ),
    )
    .await;
    let _: () = po.call(tx, "button_confirm", ()).await.unwrap();
    let line = po.related(tx, "order_line").await.unwrap();
    let picking = po.related(tx, "direct_receipt_id").await.unwrap();
    (line, picking)
}

#[test]
fn an_open_receipt_keeps_its_product_and_effective_unit_before_receiving() {
    run(async {
        let (db, orm, buyer) = installed().await;
        let fx = fixture(&orm).await;
        let mut setup = orm.begin(SUPERUSER_ID).await.unwrap();
        let env = setup.env().with_company(fx.company).unwrap();
        let other = create(
            &mut setup,
            &env,
            "product.product",
            RawVals::new()
                .set_cell("name", Cell::Str("Nut".into()))
                .set_cell("type", Cell::Str("consu".into())),
        )
        .await
        .ids()[0];
        setup.commit().await.unwrap();
        drop(setup);
        let mut tx = orm
            .begin_with(buyer, Context::new().with_company_id(fx.company))
            .await
            .unwrap();
        let (line, picking) = confirm_order(&mut tx, &fx, 10).await;
        let picking_id = picking.ids()[0];
        let unit = line.cell(&mut tx, "uom_id").await.unwrap();
        let reduced = RawVals::new().set_cell("product_qty", Cell::Decimal(8.into()));
        let changed = reduced.clone().set_cell("product_id", Cell::Id(other));
        let error = tx
            .savepoint(async |tx| line.write(tx, changed).await)
            .await
            .unwrap_err();
        assert!(
            error.message().contains("must match the open receipt"),
            "{error}"
        );
        assert_eq!(
            line.cell(&mut tx, "product_id").await.unwrap(),
            Cell::Id(fx.bolt)
        );
        assert_eq!(
            line.cell(&mut tx, "product_qty").await.unwrap(),
            Cell::Decimal(10.into())
        );
        assert_eq!(
            chain_demand(&mut tx, picking_id).await[0].1,
            Decimal::from(10)
        );

        // A blank unit on this line denotes the same inventory unit as the receipt.
        line.write(&mut tx, reduced.set_cell("uom_id", Cell::Null))
            .await
            .unwrap();
        assert_eq!(
            chain_demand(&mut tx, picking_id).await[0].1,
            Decimal::from(8)
        );
        line.write(
            &mut tx,
            RawVals::new()
                .set_cell("product_id", Cell::Id(fx.bolt))
                .set_cell("uom_id", unit)
                .set_cell("product_qty", Cell::Decimal(6.into())),
        )
        .await
        .unwrap();
        assert_eq!(
            chain_demand(&mut tx, picking_id).await[0].1,
            Decimal::from(6)
        );
        tx.rollback().await.unwrap();
        drop(tx);
        drop(orm);
        db.cleanup().await.unwrap();
    });
}

#[test]
fn reducing_a_partly_received_order_reduces_the_open_incoming_demand() {
    run(async {
        let (db, orm, buyer) = installed().await;
        let fx = fixture(&orm).await;
        let mut tx = orm
            .begin_with(buyer, Context::new().with_company_id(fx.company))
            .await
            .unwrap();
        let (line, picking) = confirm_order(&mut tx, &fx, 10).await;
        let picking_id = picking.ids()[0];
        receive(&mut tx, &picking, 4).await;

        let before = chain_demand(&mut tx, picking_id).await;
        assert_eq!(before[0].0, "done");
        assert_eq!(before[1].1, Decimal::from(6));

        set_ordered(&mut tx, &line, 8).await.unwrap();
        let after = chain_demand(&mut tx, picking_id).await;
        assert_eq!(after[0].0, "done");
        assert_eq!(after[1].1, Decimal::from(4));
        assert_eq!(
            line.cell(&mut tx, "qty_received").await.unwrap(),
            Cell::Decimal(4.into())
        );
        tx.rollback().await.unwrap();
        drop(tx);
        drop(orm);
        db.cleanup().await.unwrap();
    });
}

#[test]
fn successive_partial_receipts_reduce_only_the_latest_open_backorder() {
    run(async {
        let (db, orm, buyer) = installed().await;
        let fx = fixture(&orm).await;
        let mut tx = orm
            .begin_with(buyer, Context::new().with_company_id(fx.company))
            .await
            .unwrap();
        let (line, picking) = confirm_order(&mut tx, &fx, 10).await;
        let first = picking.ids()[0];
        receive(&mut tx, &picking, 3).await;
        let second: i64 = tx
            .query(
                "SELECT id FROM stock_picking WHERE backorder_id=$1",
                &[&first],
            )
            .await
            .unwrap()[0]
            .get(0);
        let second = picking
            .env()
            .records("stock.picking")
            .unwrap()
            .browse([second])
            .unwrap();
        receive(&mut tx, &second, 2).await;

        set_ordered(&mut tx, &line, 8).await.unwrap();
        let chain = chain_demand(&mut tx, first).await;
        assert_eq!(chain[0].0, "done");
        assert_eq!(chain[1].0, "done");
        assert_eq!(chain[2].1, Decimal::from(3));
        assert_eq!(
            line.cell(&mut tx, "qty_received").await.unwrap(),
            Cell::Decimal(5.into())
        );
        tx.rollback().await.unwrap();
        drop(tx);
        drop(orm);
        db.cleanup().await.unwrap();
    });
}

#[test]
fn saving_the_same_quantity_again_leaves_the_open_demand_alone() {
    run(async {
        let (db, orm, buyer) = installed().await;
        let fx = fixture(&orm).await;
        let mut tx = orm
            .begin_with(buyer, Context::new().with_company_id(fx.company))
            .await
            .unwrap();
        let (line, picking) = confirm_order(&mut tx, &fx, 10).await;
        let picking_id = picking.ids()[0];
        receive(&mut tx, &picking, 4).await;

        set_ordered(&mut tx, &line, 10).await.unwrap();
        set_ordered(&mut tx, &line, 10).await.unwrap();
        let chain = chain_demand(&mut tx, picking_id).await;
        assert_eq!(chain[1].1, Decimal::from(6));
        tx.rollback().await.unwrap();
        drop(tx);
        drop(orm);
        db.cleanup().await.unwrap();
    });
}

#[test]
fn reducing_to_the_received_floor_cancels_the_open_backorder() {
    run(async {
        let (db, orm, buyer) = installed().await;
        let fx = fixture(&orm).await;
        let mut tx = orm
            .begin_with(buyer, Context::new().with_company_id(fx.company))
            .await
            .unwrap();
        let (line, picking) = confirm_order(&mut tx, &fx, 10).await;
        let picking_id = picking.ids()[0];
        receive(&mut tx, &picking, 4).await;

        set_ordered(&mut tx, &line, 4).await.unwrap();
        let chain = chain_demand(&mut tx, picking_id).await;
        assert_eq!(chain[0].0, "done");
        assert_eq!(chain[1].0, "cancel");
        tx.rollback().await.unwrap();
        drop(tx);
        drop(orm);
        db.cleanup().await.unwrap();
    });
}

#[test]
fn reducing_below_the_received_quantity_is_refused_and_changes_nothing() {
    run(async {
        let (db, orm, buyer) = installed().await;
        let fx = fixture(&orm).await;
        let mut tx = orm
            .begin_with(buyer, Context::new().with_company_id(fx.company))
            .await
            .unwrap();
        let (line, picking) = confirm_order(&mut tx, &fx, 10).await;
        let picking_id = picking.ids()[0];
        receive(&mut tx, &picking, 4).await;

        let refused = tx
            .savepoint(async |tx| set_ordered(tx, &line, 3).await)
            .await;
        assert!(refused.is_err());
        let chain = chain_demand(&mut tx, picking_id).await;
        assert_eq!(chain[1].1, Decimal::from(6));
        assert_eq!(
            line.cell(&mut tx, "product_qty").await.unwrap(),
            Cell::Decimal(10.into())
        );
        tx.rollback().await.unwrap();
        drop(tx);
        drop(orm);
        db.cleanup().await.unwrap();
    });
}

#[test]
fn a_single_open_backorder_is_the_only_reduction_target() {
    run(async {
        let (db, orm, buyer) = installed().await;
        let fx = fixture(&orm).await;
        let mut tx = orm
            .begin_with(buyer, Context::new().with_company_id(fx.company))
            .await
            .unwrap();
        let (line, picking) = confirm_order(&mut tx, &fx, 10).await;
        let picking_id = picking.ids()[0];
        receive(&mut tx, &picking, 4).await;
        let open: i64 = tx
            .query(
                "SELECT COUNT(*) FROM stock_move m JOIN stock_picking p ON p.id=m.picking_id
                 WHERE (p.id=$1 OR p.backorder_id=$1) AND m.state NOT IN ('done','cancel')",
                &[&picking_id],
            )
            .await
            .unwrap()[0]
            .get(0);
        assert_eq!(open, 1);
        set_ordered(&mut tx, &line, 9).await.unwrap();
        let chain = chain_demand(&mut tx, picking_id).await;
        assert_eq!(chain[1].1, Decimal::from(5));
        tx.rollback().await.unwrap();
        drop(tx);
        drop(orm);
        db.cleanup().await.unwrap();
    });
}

/// State and demand of each move that receives a line, oldest first.
async fn line_moves(tx: &mut Transaction, line: &Records) -> Vec<(String, Decimal)> {
    tx.query(
        "SELECT m.state,m.product_uom_qty FROM purchase_stock_receipt_move_link l
         JOIN stock_move m ON m.id=l.move_id OR m.backorder_root_move_id=l.move_id
         WHERE l.purchase_line_id=$1 ORDER BY m.id",
        &[&line.ids()[0]],
    )
    .await
    .unwrap()
    .iter()
    .map(|row| (row.get(0), row.get(1)))
    .collect()
}

/// The demand of the moves that are neither done nor cancelled.
fn open(moves: &[(String, Decimal)]) -> Vec<Decimal> {
    moves
        .iter()
        .filter(|(state, _)| state != "done" && state != "cancel")
        .map(|(_, quantity)| *quantity)
        .collect()
}

/// The receipts created for an order, oldest first; backorders are not among them.
async fn receipts(tx: &mut Transaction, order: &Records) -> Vec<Records> {
    let ids: Vec<i64> = tx
        .query(
            "SELECT picking_id FROM purchase_stock_receipt_link WHERE order_id=$1 ORDER BY picking_id",
            &[&order.ids()[0]],
        )
        .await
        .unwrap()
        .iter()
        .map(|row| row.get(0))
        .collect();
    let pickings = order.env().records("stock.picking").unwrap();
    ids.into_iter()
        .map(|id| pickings.browse([id]).unwrap())
        .collect()
}

async fn received(tx: &mut Transaction, line: &Records) -> Cell {
    line.cell(tx, "qty_received").await.unwrap()
}

#[test]
fn a_raised_order_quantity_is_received_on_the_open_receipt_or_on_a_new_one() {
    run(async {
        let (db, orm, buyer) = installed().await;
        let fx = fixture(&orm).await;
        let mut tx = orm
            .begin_with(buyer, Context::new().with_company_id(fx.company))
            .await
            .unwrap();
        let (line, picking) = confirm_order(&mut tx, &fx, 10).await;
        let po = line.related(&mut tx, "order_id").await.unwrap();

        // Before anything arrives, and again after a part of it did.
        set_ordered(&mut tx, &line, 15).await.unwrap();
        assert_eq!(open(&line_moves(&mut tx, &line).await), [Decimal::from(15)]);
        receive(&mut tx, &picking, 4).await;
        set_ordered(&mut tx, &line, 16).await.unwrap();
        assert_eq!(open(&line_moves(&mut tx, &line).await), [Decimal::from(12)]);
        assert_eq!(receipts(&mut tx, &po).await.len(), 1);
        let backorder = tx
            .query(
                "SELECT id FROM stock_picking WHERE backorder_id=$1",
                &[&picking.ids()[0]],
            )
            .await
            .unwrap()[0]
            .get::<_, i64>(0);
        let backorder = picking
            .env()
            .records("stock.picking")
            .unwrap()
            .browse([backorder])
            .unwrap();
        receive(&mut tx, &backorder, 12).await;
        assert_eq!(received(&mut tx, &line).await, Cell::Decimal(16.into()));

        // The receipt is done: the vendor agrees to four more units.
        set_ordered(&mut tx, &line, 20).await.unwrap();
        assert_eq!(open(&line_moves(&mut tx, &line).await), [Decimal::from(4)]);
        set_ordered(&mut tx, &line, 19).await.unwrap();
        assert_eq!(open(&line_moves(&mut tx, &line).await), [Decimal::from(3)]);
        assert_eq!(received(&mut tx, &line).await, Cell::Decimal(16.into()));
        let created = receipts(&mut tx, &po).await;
        assert_eq!(created.len(), 2);
        assert_eq!(
            po.related(&mut tx, "direct_receipt_id")
                .await
                .unwrap()
                .ids(),
            created[1].ids()
        );
        assert_eq!(
            created[1].cell(&mut tx, "origin").await.unwrap(),
            po.cell(&mut tx, "name").await.unwrap()
        );
        receive(&mut tx, &created[1], 3).await;
        assert_eq!(received(&mut tx, &line).await, Cell::Decimal(19.into()));
        assert_eq!(
            line.cell(&mut tx, "awaiting_receipt").await.unwrap(),
            Cell::Bool(false)
        );
        tx.rollback().await.unwrap();
        drop(tx);
        drop(orm);
        db.cleanup().await.unwrap();
    });
}

#[test]
fn one_save_of_a_received_order_makes_one_more_receipt() {
    run(async {
        let (db, orm, buyer) = installed().await;
        let fx = fixture(&orm).await;
        let mut tx = orm
            .begin_with(buyer, Context::new().with_company_id(fx.company))
            .await
            .unwrap();
        let env = tx.env();
        let add = |quantity: i64| {
            Command::Create(
                RawVals::new()
                    .set_cell("product_id", Cell::Id(fx.bolt))
                    .set_cell("price_unit", Cell::Decimal(1.into()))
                    .set_cell("product_qty", Cell::Decimal(quantity.into())),
            )
        };
        let po = create(
            &mut tx,
            &env,
            "purchase.order",
            RawVals::new()
                .set_cell("partner_id", Cell::Id(fx.vendor))
                .set_commands("order_line", [add(2), add(3), add(4)]),
        )
        .await;
        let _: () = po.call(&mut tx, "button_confirm", ()).await.unwrap();
        let first = po.related(&mut tx, "direct_receipt_id").await.unwrap();
        let _: () = first.call(&mut tx, "button_validate", ()).await.unwrap();
        let lines = po.related(&mut tx, "order_line").await.unwrap();
        let raise = |line: usize, quantity: i64| {
            Command::Update(
                lines.rec_ids()[line],
                RawVals::new().set_cell("product_qty", Cell::Decimal(quantity.into())),
            )
        };
        po.write(
            &mut tx,
            RawVals::new().set_commands("order_line", [raise(0, 5), raise(1, 4)]),
        )
        .await
        .unwrap();
        let created = receipts(&mut tx, &po).await;
        assert_eq!(created.len(), 2);
        let mut demand = Vec::new();
        for id in lines.ids() {
            let line = lines.browse([id]).unwrap();
            demand.push(open(&line_moves(&mut tx, &line).await));
        }
        assert_eq!(
            demand,
            [vec![Decimal::from(3)], vec![Decimal::from(1)], vec![]]
        );
        let _: () = created[1]
            .call(&mut tx, "button_validate", ())
            .await
            .unwrap();
        for (id, quantity) in lines.ids().into_iter().zip([5, 4, 4]) {
            let line = lines.browse([id]).unwrap();
            assert_eq!(
                received(&mut tx, &line).await,
                Cell::Decimal(quantity.into())
            );
        }
        tx.rollback().await.unwrap();
        drop(tx);
        drop(orm);
        db.cleanup().await.unwrap();
    });
}

#[test]
fn an_order_receives_its_goods_again_after_its_receipt_was_cancelled() {
    run(async {
        let (db, orm, buyer) = installed().await;
        let fx = fixture(&orm).await;
        let mut tx = orm
            .begin_with(buyer, Context::new().with_company_id(fx.company))
            .await
            .unwrap();
        let (line, first) = confirm_order(&mut tx, &fx, 10).await;
        let po = line.related(&mut tx, "order_id").await.unwrap();
        let state = Cell::Str("cancel".into());

        // Cancel, correct the draft, confirm again.
        let _: () = po.call(&mut tx, "button_cancel", ()).await.unwrap();
        let _: () = po.call(&mut tx, "button_draft", ()).await.unwrap();
        set_ordered(&mut tx, &line, 8).await.unwrap();
        let _: () = po.call(&mut tx, "button_confirm", ()).await.unwrap();
        let created = receipts(&mut tx, &po).await;
        assert_eq!(created.len(), 2);
        assert_eq!(first.cell(&mut tx, "state").await.unwrap(), state);
        assert_eq!(
            first
                .related(&mut tx, "purchase_order_id")
                .await
                .unwrap()
                .ids(),
            po.ids(),
            "the cancelled receipt still names its order"
        );
        assert_eq!(open(&line_moves(&mut tx, &line).await), [Decimal::from(8)]);
        assert_eq!(
            po.cell(&mut tx, "receipt_missing").await.unwrap(),
            Cell::Bool(false)
        );

        // The warehouse cancels the receipt by mistake; the order stays confirmed.
        let _: () = created[1].call(&mut tx, "action_cancel", ()).await.unwrap();
        // The next request reads the order anew.
        tx.invalidate_model("purchase.order", Some(&["receipt_missing"]))
            .await
            .unwrap();
        assert_eq!(
            po.cell(&mut tx, "receipt_missing").await.unwrap(),
            Cell::Bool(true)
        );
        let _: () = po.call(&mut tx, "action_create_receipt", ()).await.unwrap();
        assert_eq!(
            po.cell(&mut tx, "receipt_missing").await.unwrap(),
            Cell::Bool(false)
        );
        let error = tx
            .savepoint(async |tx| po.call::<(), ()>(tx, "action_create_receipt", ()).await)
            .await
            .unwrap_err();
        assert!(
            error.message().contains("received or on an open receipt"),
            "{error}"
        );
        let created = receipts(&mut tx, &po).await;
        assert_eq!(created.len(), 3);
        assert_eq!(open(&line_moves(&mut tx, &line).await), [Decimal::from(8)]);
        receive(&mut tx, &created[2], 8).await;
        assert_eq!(received(&mut tx, &line).await, Cell::Decimal(8.into()));
        assert_eq!(
            po.cell(&mut tx, "state").await.unwrap(),
            Cell::Str("purchase".into())
        );
        tx.rollback().await.unwrap();
        drop(tx);
        drop(orm);
        db.cleanup().await.unwrap();
    });
}

/// The transfer that Return or Exchange opens on `picking`, with its moves in the order of the
/// lines.
async fn reverse(
    tx: &mut Transaction,
    picking: &Records,
    action: &'static str,
) -> (Records, Vec<Records>) {
    let opened: Value = picking.call(tx, action, ()).await.unwrap();
    let Value::Map(opened) = opened else {
        panic!("{action} opens a transfer");
    };
    let Value::Int(id) = opened["res_id"] else {
        panic!("{action} opens a saved transfer");
    };
    let opened = picking.browse([id]).unwrap();
    let moves = opened.related(tx, "move_ids").await.unwrap();
    let mut ids = moves.ids();
    ids.sort_unstable();
    let moves = ids.into_iter().map(|id| moves.browse([id]).unwrap());
    (opened, moves.collect())
}

async fn set_demand(tx: &mut Transaction, movement: &Records, quantity: i64) {
    movement
        .write(
            tx,
            RawVals::new().set_cell("product_uom_qty", Cell::Decimal(quantity.into())),
        )
        .await
        .unwrap();
}

async fn finish(tx: &mut Transaction, picking: &Records) {
    for step in ["action_assign", "button_validate"] {
        let _: () = picking.call(tx, step, ()).await.unwrap();
    }
}

/// Whether the order offers Create Receipt, as the next request reads it.
async fn missing(tx: &mut Transaction, order: &Records) -> bool {
    tx.invalidate_model("purchase.order", Some(&["receipt_missing"]))
        .await
        .unwrap();
    order.cell(tx, "receipt_missing").await.unwrap() == Cell::Bool(true)
}

#[test]
fn a_vendor_replacement_can_arrive_at_another_bin_without_changing_its_demand() {
    run(async {
        let (db, orm, buyer) = installed().await;
        let fx = fixture(&orm).await;
        let mut setup = orm.begin(SUPERUSER_ID).await.unwrap();
        let env = setup.env().with_company(fx.company).unwrap();
        let bin = create(
            &mut setup,
            &env,
            "stock.location",
            RawVals::new()
                .set_cell("name", Cell::Str("Replacement shelf".into()))
                .set_cell("usage", Cell::Str("internal".into()))
                .set_cell("company_id", Cell::Id(fx.company)),
        )
        .await
        .ids()[0];
        setup.commit().await.unwrap();
        drop(setup);

        let mut tx = orm
            .begin_with(buyer, Context::new().with_company_id(fx.company))
            .await
            .unwrap();
        let (line, receipt) = confirm_order(&mut tx, &fx, 3).await;
        finish(&mut tx, &receipt).await;
        let (returned, moves) = reverse(&mut tx, &receipt, "action_return").await;
        set_demand(&mut tx, &moves[0], 2).await;
        finish(&mut tx, &returned).await;
        let (replacement, moves) = reverse(&mut tx, &returned, "action_exchange").await;
        let supplier = replacement.cell(&mut tx, "location_id").await.unwrap();
        let destination = RawVals::new().set_cell("location_dest_id", Cell::Id(bin));
        for (record, values) in [
            (
                &replacement,
                RawVals::new().set_cell("location_id", Cell::Id(bin)),
            ),
            (
                &replacement,
                RawVals::new().set_cell("location_dest_id", supplier),
            ),
            (
                &moves[0],
                RawVals::new().set_cell("is_scrap", Cell::Bool(true)),
            ),
            (&moves[0], destination.clone()),
        ] {
            let error = tx
                .savepoint(async |tx| record.write(tx, values).await)
                .await
                .unwrap_err();
            assert!(error.message().contains("route"), "{error}");
        }
        for _ in 0..2 {
            replacement
                .write(&mut tx, destination.clone())
                .await
                .unwrap();
        }
        let details = replacement.related(&mut tx, "move_line_ids").await.unwrap();
        assert_eq!(details.len(), 1);
        for record in [&replacement, &moves[0], &details] {
            assert_eq!(
                record.cell(&mut tx, "location_dest_id").await.unwrap(),
                Cell::Id(bin)
            );
        }
        finish(&mut tx, &replacement).await;
        assert_eq!(received(&mut tx, &line).await, Cell::Decimal(3.into()));
        assert_eq!(
            tx.query(
                "SELECT sum(quantity) FROM stock_quant WHERE product_id=$1 AND location_id=$2",
                &[&fx.bolt, &bin]
            )
            .await
            .unwrap()[0]
                .get::<_, Decimal>(0),
            Decimal::from(2)
        );
        tx.rollback().await.unwrap();
        drop(tx);
        drop(orm);
        db.cleanup().await.unwrap();
    });
}

/// The vendor replaced the goods that went back: the order receives them once only.
#[test]
fn a_replaced_vendor_return_is_not_received_a_second_time() {
    run(async {
        let (db, orm, buyer) = installed().await;
        let fx = fixture(&orm).await;
        let mut setup = orm.begin(SUPERUSER_ID).await.unwrap();
        let mut external = async |module: &str, name: &str| -> i64 {
            setup
                .query(
                    "SELECT res_id::int8 FROM ir_model_data WHERE module=$1 AND name=$2",
                    &[&module, &name],
                )
                .await
                .unwrap()[0]
                .get(0)
        };
        let dozen = external("uom", "product_uom_dozen").await;
        let internal = external("base", "group_user").await;
        let several_units = external("uom", "group_uom").await;
        let link = |id: i64| [Command::link(RecId::from_real(id).unwrap())];
        // The bolt is also bought by the dozen.
        for (model, id, vals) in [
            (
                "res.groups",
                internal,
                RawVals::new().set_commands("implied_ids", link(several_units)),
            ),
            (
                "uom.uom",
                dozen,
                RawVals::new().set_cell("active", Cell::Bool(true)),
            ),
            (
                "product.product",
                fx.bolt,
                RawVals::new().set_commands("extra_uom_ids", link(dozen)),
            ),
        ] {
            let record = setup.env().records(model).unwrap().browse([id]).unwrap();
            record.write(&mut setup, vals).await.unwrap();
        }
        setup.commit().await.unwrap();
        drop(setup);
        let mut tx = orm
            .begin_with(buyer, Context::new().with_company_id(fx.company))
            .await
            .unwrap();
        let env = tx.env();
        let add = |quantity: i64| {
            Command::Create(
                RawVals::new()
                    .set_cell("product_id", Cell::Id(fx.bolt))
                    .set_cell("price_unit", Cell::Decimal(1.into()))
                    .set_cell("product_qty", Cell::Decimal(quantity.into())),
            )
        };
        let po = create(
            &mut tx,
            &env,
            "purchase.order",
            RawVals::new()
                .set_cell("partner_id", Cell::Id(fx.vendor))
                .set_commands("order_line", [add(10), add(5)]),
        )
        .await;
        let _: () = po.call(&mut tx, "button_confirm", ()).await.unwrap();
        let receipt = po.related(&mut tx, "direct_receipt_id").await.unwrap();
        finish(&mut tx, &receipt).await;
        let mut lines = po.related(&mut tx, "order_line").await.unwrap().ids();
        lines.sort_unstable();
        let lines = lines.into_iter().map(|id| {
            env.records("purchase.order.line")
                .unwrap()
                .browse([id])
                .unwrap()
        });
        let [ten, five] = lines.collect::<Vec<_>>().try_into().unwrap();

        // Two units of the first line and one of the second go back.
        let (returned, moves) = reverse(&mut tx, &receipt, "action_return").await;
        for (movement, quantity) in moves.iter().zip([2, 1]) {
            set_demand(&mut tx, movement, quantity).await;
        }
        finish(&mut tx, &returned).await;
        assert_eq!(received(&mut tx, &ten).await, Cell::Decimal(8.into()));
        assert_eq!(received(&mut tx, &five).await, Cell::Decimal(4.into()));
        assert!(missing(&mut tx, &po).await, "nobody replaces them yet");
        let (replacement, moves) = reverse(&mut tx, &returned, "action_exchange").await;
        assert!(!missing(&mut tx, &po).await, "the open replacement does");

        // The vendor replaces only two of the three: one unit is still to be received.
        let _: () = replacement.call(&mut tx, "do_unreserve", ()).await.unwrap();
        set_demand(&mut tx, &moves[0], 1).await;
        finish(&mut tx, &replacement).await;
        assert_eq!(received(&mut tx, &ten).await, Cell::Decimal(9.into()));
        assert_eq!(received(&mut tx, &five).await, Cell::Decimal(5.into()));
        assert!(missing(&mut tx, &po).await);
        let _: () = po.call(&mut tx, "action_create_receipt", ()).await.unwrap();
        assert!(!missing(&mut tx, &po).await);
        assert_eq!(open(&line_moves(&mut tx, &ten).await), [Decimal::from(1)]);
        assert!(open(&line_moves(&mut tx, &five).await).is_empty());

        // The vendor agrees to two more units of the first line.
        set_ordered(&mut tx, &ten, 12).await.unwrap();
        assert_eq!(open(&line_moves(&mut tx, &ten).await), [Decimal::from(3)]);

        // Count the order in dozens while its replacement is on the way.
        let (line, receipt) = confirm_order(&mut tx, &fx, 12).await;
        finish(&mut tx, &receipt).await;
        let (returned, moves) = reverse(&mut tx, &receipt, "action_return").await;
        set_demand(&mut tx, &moves[0], 12).await;
        finish(&mut tx, &returned).await;
        let (replacement, _) = reverse(&mut tx, &returned, "action_exchange").await;
        line.write(
            &mut tx,
            RawVals::new()
                .set_cell("uom_id", Cell::Id(dozen))
                .set_cell("product_qty", Cell::Decimal(1.into())),
        )
        .await
        .unwrap();
        let po = line.related(&mut tx, "order_id").await.unwrap();
        assert!(!missing(&mut tx, &po).await);
        finish(&mut tx, &replacement).await;
        assert_eq!(received(&mut tx, &line).await, Cell::Decimal(1.into()));
        assert!(open(&line_moves(&mut tx, &line).await).is_empty());
        set_ordered(&mut tx, &line, 2).await.unwrap();
        assert_eq!(open(&line_moves(&mut tx, &line).await), [Decimal::from(1)]);
        tx.rollback().await.unwrap();
        drop(tx);
        drop(orm);
        db.cleanup().await.unwrap();
    });
}

/// An order that was set back to draft before the upgrade keeps the link to its cancelled
/// receipt; the upgrade releases it.
#[test]
fn an_order_reset_before_the_upgrade_can_be_confirmed_again() {
    run(async {
        let (db, orm, buyer) = installed().await;
        let fx = fixture(&orm).await;
        let scope = Context::new().with_company_id(fx.company);
        let mut tx = orm.begin_with(buyer, scope.clone()).await.unwrap();
        let (line, _) = confirm_order(&mut tx, &fx, 10).await;
        let po = line.related(&mut tx, "order_id").await.unwrap();
        let _: () = po.call(&mut tx, "button_cancel", ()).await.unwrap();
        let (order, line) = (po.ids()[0], line.ids()[0]);
        tx.execute(
            "UPDATE purchase_order SET state='draft' WHERE id=$1",
            &[&order],
        )
        .await
        .unwrap();
        tx.execute(
            "UPDATE purchase_order_line SET qty_received=4, product_qty_received=4 WHERE id=$1",
            &[&line],
        )
        .await
        .unwrap();
        tx.commit().await.unwrap();
        drop(tx);

        let mut tx = orm.begin(SUPERUSER_ID).await.unwrap();
        tx.batch(
            "ALTER TABLE purchase_stock_receipt_link
             ADD CONSTRAINT purchase_stock_receipt_link_order UNIQUE (order_id)",
        )
        .await
        .unwrap();
        for migration in [
            include_str!(
                "../../../../addons/purchase_stock/migrations/1.8/post-follow-up-receipts.sql"
            ),
            include_str!(
                "../../../../addons/purchase_stock/migrations/1.8/post-release-reset-orders.sql"
            ),
        ] {
            tx.batch(migration).await.unwrap();
        }
        tx.commit().await.unwrap();
        drop(tx);

        let mut tx = orm.begin_with(buyer, scope).await.unwrap();
        let env = tx.env();
        let po = env
            .records("purchase.order")
            .unwrap()
            .browse([order])
            .unwrap();
        let line = env
            .records("purchase.order.line")
            .unwrap()
            .browse([line])
            .unwrap();
        assert!(line_moves(&mut tx, &line).await.is_empty());
        for field in ["qty_received", "product_qty_received"] {
            let received = line.cell(&mut tx, field).await.unwrap();
            assert_eq!(received, Cell::Decimal(Decimal::ZERO), "{field}");
        }
        let _: () = po.call(&mut tx, "button_confirm", ()).await.unwrap();
        assert_eq!(open(&line_moves(&mut tx, &line).await), [Decimal::from(10)]);
        tx.rollback().await.unwrap();
        drop(tx);
        drop(orm);
        db.cleanup().await.unwrap();
    });
}

/// The warehouse of the company receives at its entrance and puts away in a second transfer.
async fn two_steps(orm: &erp_orm::Orm, fx: &Fixture) {
    let mut setup = orm.begin(SUPERUSER_ID).await.unwrap();
    let env = setup.env().with_company(fx.company).unwrap();
    for group in [
        "stock.group_stock_multi_locations",
        "stock.group_stock_adv_location",
    ] {
        erp_addon_base::ir_config_setting::toggle_group(&env, &mut setup, group, true)
            .await
            .unwrap();
    }
    let warehouse: i64 = setup
        .query(
            "SELECT id FROM stock_warehouse WHERE company_id=$1 ORDER BY id LIMIT 1",
            &[&fx.company],
        )
        .await
        .unwrap()[0]
        .get(0);
    env.records("stock.warehouse")
        .unwrap()
        .browse([warehouse])
        .unwrap()
        .write(
            &mut setup,
            RawVals::new().set_cell("reception_steps", Cell::Str("two_steps".into())),
        )
        .await
        .unwrap();
    setup.commit().await.unwrap();
}

#[test]
fn a_changed_quantity_reaches_every_step_of_a_staged_receipt() {
    run(async {
        let (db, orm, buyer) = installed().await;
        let fx = fixture(&orm).await;
        two_steps(&orm, &fx).await;

        let scope = Context::new().with_company_id(fx.company);
        let mut tx = orm.begin_with(buyer, scope.clone()).await.unwrap();
        let (line, picking) = confirm_order(&mut tx, &fx, 10).await;
        let po = line.related(&mut tx, "order_id").await.unwrap();
        let demand = async |tx: &mut Transaction, root: i64| -> Vec<Decimal> {
            tx.query(
                "SELECT m.product_uom_qty FROM stock_warehouse_transfer_stage s
                 JOIN stock_move m ON m.picking_id=s.picking_id WHERE s.root_id=$1 ORDER BY s.step,m.id",
                &[&root],
            )
            .await
            .unwrap()
            .iter()
            .map(|row| row.get(0))
            .collect()
        };
        for quantity in [12, 7] {
            set_ordered(&mut tx, &line, quantity).await.unwrap();
            assert_eq!(
                demand(&mut tx, picking.ids()[0]).await,
                [Decimal::from(quantity), Decimal::from(quantity)],
                "receiving and putting away change together"
            );
        }
        let (order, line, first) = (po.ids()[0], line.ids()[0], picking.ids()[0]);
        tx.commit().await.unwrap();
        drop(tx);

        // The goods wait at the entrance when the order grows.
        let mut tx = orm.begin_with(buyer, scope.clone()).await.unwrap();
        let picking = tx
            .env()
            .records("stock.picking")
            .unwrap()
            .browse([first])
            .unwrap();
        receive(&mut tx, &picking, 7).await;
        tx.commit().await.unwrap();
        drop(tx);
        let mut tx = orm.begin_with(buyer, scope).await.unwrap();
        let env = tx.env();
        let line = env
            .records("purchase.order.line")
            .unwrap()
            .browse([line])
            .unwrap();
        let po = env
            .records("purchase.order")
            .unwrap()
            .browse([order])
            .unwrap();
        set_ordered(&mut tx, &line, 9).await.unwrap();
        let created = receipts(&mut tx, &po).await;
        assert_eq!(created.len(), 2);
        assert_eq!(
            demand(&mut tx, first).await,
            [Decimal::from(7), Decimal::from(7)]
        );
        assert_eq!(
            demand(&mut tx, created[1].ids()[0]).await,
            [Decimal::from(2), Decimal::from(2)]
        );
        tx.rollback().await.unwrap();
        drop(tx);
        drop(orm);
        db.cleanup().await.unwrap();
    });
}

/// Each step of the warehouse works with what the step before it finished; only the rest waits.
#[test]
fn received_goods_are_put_away_while_the_vendor_owes_the_rest() {
    run(async {
        let (db, orm, buyer) = installed().await;
        let fx = fixture(&orm).await;
        two_steps(&orm, &fx).await;
        let scope = Context::new().with_company_id(fx.company);
        // Every click is a request of its own.
        let order = async |fx: &Fixture, quantity: i64| -> (i64, i64) {
            let mut tx = orm.begin_with(buyer, scope.clone()).await.unwrap();
            let (line, picking) = confirm_order(&mut tx, fx, quantity).await;
            tx.commit().await.unwrap();
            (line.ids()[0], picking.ids()[0])
        };
        let receive_some = async |picking: i64, quantity: i64| {
            let mut tx = orm.begin_with(buyer, scope.clone()).await.unwrap();
            let pickings = tx.env().records("stock.picking").unwrap();
            receive(&mut tx, &pickings.browse([picking]).unwrap(), quantity).await;
            tx.commit().await.unwrap();
        };
        let press = async |picking: i64, button: &'static str| {
            let mut tx = orm.begin_with(buyer, scope.clone()).await.unwrap();
            let pickings = tx.env().records("stock.picking").unwrap();
            let picking = pickings.browse([picking]).unwrap();
            let _: () = picking.call(&mut tx, button, ()).await.unwrap();
            tx.commit().await.unwrap();
        };
        let decide = async |picking: i64, button: &'static str| -> Result<Value> {
            let mut tx = orm.begin_with(buyer, scope.clone()).await.unwrap();
            let pickings = tx.env().records("stock.picking").unwrap();
            let picking = pickings.browse([picking]).unwrap();
            let decided = picking.call::<(), Value>(&mut tx, button, ()).await;
            if decided.is_ok() {
                tx.commit().await.unwrap();
            }
            decided
        };
        // Transfer, state and demand of each move of the operation, by step and age.
        let steps = async |root: i64| -> (Vec<i64>, Vec<(String, i64)>) {
            let mut tx = orm.begin_with(buyer, scope.clone()).await.unwrap();
            let rows = tx
                .query(
                    "SELECT s.picking_id,m.state,m.product_uom_qty::int8 FROM stock_warehouse_transfer_stage s
                     JOIN stock_move m ON m.picking_id=s.picking_id WHERE s.root_id=$1 ORDER BY s.step,m.id",
                    &[&root],
                )
                .await
                .unwrap();
            let moves = rows.iter().map(|row| (row.get(1), row.get(2))).collect();
            (rows.iter().map(|row| row.get(0)).collect(), moves)
        };
        let is = |expected: &[(&str, i64)]| -> Vec<(String, i64)> {
            expected
                .iter()
                .map(|(state, demand)| ((*state).to_owned(), *demand))
                .collect()
        };
        // On hand at the entrance and in the stock.
        let on_hand = async || -> (i64, i64) {
            let mut tx = orm.begin_with(buyer, scope.clone()).await.unwrap();
            let row = &tx
                .query(
                    "SELECT COALESCE(sum(q.quantity) FILTER (WHERE q.location_id=w.wh_input_stock_loc_id),0)::int8,
                            COALESCE(sum(q.quantity) FILTER (WHERE q.location_id=w.lot_stock_id),0)::int8
                     FROM stock_warehouse w JOIN stock_quant q ON q.company_id=w.company_id
                     WHERE w.company_id=$1 AND q.product_id=$2",
                    &[&fx.company, &fx.bolt],
                )
                .await
                .unwrap()[0];
            (row.get(0), row.get(1))
        };

        let (line, root) = order(&fx, 10).await;
        receive_some(root, 6).await;
        let (transfers, moves) = steps(root).await;
        assert_eq!(
            moves,
            is(&[("done", 6), ("assigned", 4), ("confirmed", 10)])
        );
        let (owed, put_away) = (transfers[1], transfers[2]);
        press(put_away, "action_assign").await;
        let closed = decide(put_away, "action_close_remainder").await;
        let closed = closed.expect_err("four units are still on their way");
        assert!(closed.message().contains("still brings goods"), "{closed}");
        decide(put_away, "action_keep_backorder").await.unwrap();
        assert_eq!(on_hand().await, (0, 6));
        let (transfers, moves) = steps(root).await;
        assert_eq!(
            moves,
            is(&[("done", 6), ("assigned", 4), ("done", 6), ("waiting", 4)])
        );
        let rest = transfers[3];
        let early = decide(rest, "action_validate_transfer").await;
        let early = early.expect_err("nothing arrived for it");
        assert!(
            early.message().contains("preceding warehouse transfer"),
            "{early}"
        );

        // The vendor names another day for the rest: receiving and putting away follow.
        let day = DateTime::parse_odoo("2030-02-20 08:00:00").unwrap();
        let mut tx = orm.begin_with(buyer, scope.clone()).await.unwrap();
        let lines = tx.env().records("purchase.order.line").unwrap();
        lines
            .browse([line])
            .unwrap()
            .write(
                &mut tx,
                RawVals::new().set_cell("date_planned", Cell::DateTime(day)),
            )
            .await
            .unwrap();
        let planned: Vec<DateTime> = tx
            .query(
                "SELECT date FROM stock_move WHERE picking_id=ANY($1) ORDER BY id",
                &[&vec![owed, rest]],
            )
            .await
            .unwrap()
            .iter()
            .map(|row| row.get(0))
            .collect();
        assert_eq!(planned, [day, day]);
        tx.commit().await.unwrap();
        drop(tx);

        receive_some(owed, 4).await;
        press(rest, "action_assign").await;
        decide(rest, "action_validate_transfer").await.unwrap();
        assert_eq!(on_hand().await, (0, 10));
        assert_eq!(
            steps(root).await.1,
            is(&[("done", 6), ("done", 4), ("done", 6), ("done", 4)])
        );

        // Goods without a stock balance follow the same rule, and a backorder that the vendor
        // never sends leaves nothing open behind it.
        let mut setup = orm.begin(SUPERUSER_ID).await.unwrap();
        let env = setup.env().with_company(fx.company).unwrap();
        let nut = RawVals::new()
            .set_cell("name", Cell::Str("Nut".into()))
            .set_cell("type", Cell::Str("consu".into()))
            .set_cell("is_storable", Cell::Bool(false));
        let nut = create(&mut setup, &env, "product.product", nut).await;
        setup.commit().await.unwrap();
        drop(setup);
        let nuts = Fixture {
            company: fx.company,
            vendor: fx.vendor,
            bolt: nut.ids()[0],
        };
        let (_, root) = order(&nuts, 5).await;
        receive_some(root, 2).await;
        let (transfers, _) = steps(root).await;
        press(transfers[2], "action_assign").await;
        decide(transfers[2], "action_keep_backorder").await.unwrap();
        assert_eq!(
            steps(root).await.1,
            is(&[("done", 2), ("assigned", 3), ("done", 2), ("waiting", 3)])
        );
        press(transfers[1], "action_cancel").await;
        assert_eq!(
            steps(root).await.1,
            is(&[("done", 2), ("cancel", 3), ("done", 2), ("cancel", 0)])
        );
        drop(orm);
        db.cleanup().await.unwrap();
    });
}

#[test]
fn cancelling_after_the_last_return_preserves_receipts_and_closes_open_backorders() {
    run(async {
        let (db, orm, buyer) = installed().await;
        let fx = fixture(&orm).await;
        let mut tx = orm
            .begin_with(buyer, Context::new().with_company_id(fx.company))
            .await
            .unwrap();
        let (line, receipt) = confirm_order(&mut tx, &fx, 10).await;
        let order = line.related(&mut tx, "order_id").await.unwrap();
        receive(&mut tx, &receipt, 6).await;
        let blocked = async |tx: &mut Transaction| {
            tx.invalidate_records(&order, Some(&["cancel_blocked"]))
                .await
                .unwrap();
            order.cell(tx, "cancel_blocked").await.unwrap()
        };
        let (first, moves) = reverse(&mut tx, &receipt, "action_return").await;
        set_demand(&mut tx, &moves[0], 5).await;
        finish(&mut tx, &first).await;
        assert_eq!(received(&mut tx, &line).await, Cell::Decimal(1.into()));
        assert_eq!(blocked(&mut tx).await, Cell::Bool(true));
        assert!(
            order
                .call::<_, ()>(&mut tx, "button_cancel", ())
                .await
                .is_err()
        );
        let (last, moves) = reverse(&mut tx, &receipt, "action_return").await;
        set_demand(&mut tx, &moves[0], 1).await;
        finish(&mut tx, &last).await;
        assert_eq!(received(&mut tx, &line).await, Cell::Decimal(0.into()));
        assert_eq!(blocked(&mut tx).await, Cell::Bool(false));
        for _ in 0..2 {
            order
                .call::<_, ()>(&mut tx, "button_cancel", ())
                .await
                .unwrap();
            assert_eq!(
                order.cell(&mut tx, "state").await.unwrap(),
                Cell::Str("cancel".into())
            );
            let demand = chain_demand(&mut tx, receipt.int().unwrap()).await;
            assert_eq!(demand.len(), 2);
            assert_eq!(demand[0].0, "done");
            assert_eq!(demand[1].0, "cancel");
        }
        assert!(
            last.call::<_, Value>(&mut tx, "action_exchange", ())
                .await
                .is_err()
        );
        tx.rollback().await.unwrap();
        drop(tx);
        drop(orm);
        db.cleanup().await.unwrap();
    });
}

#[test]
fn a_supplier_return_after_put_away_takes_stock_from_storage() {
    run(async {
        let (db, orm, buyer) = installed().await;
        let fx = fixture(&orm).await;
        two_steps(&orm, &fx).await;
        let scope = Context::new().with_company_id(fx.company);
        let mut tx = orm.begin_with(buyer, scope.clone()).await.unwrap();
        let (line, receipt) = confirm_order(&mut tx, &fx, 10).await;
        receive(&mut tx, &receipt, 10).await;
        let put_away: i64 = tx
            .query(
                "SELECT picking_id FROM stock_warehouse_transfer_stage WHERE root_id=$1 AND step=2",
                &[&receipt.int().unwrap()],
            )
            .await
            .unwrap()[0]
            .get(0);
        let receipt_id = receipt.int().unwrap();
        let line_id = line.int().unwrap();
        tx.commit().await.unwrap();
        drop(tx);

        // Each button is a request of its own. Assignment takes the entrance
        // balance lock; validation acquires both balances in their normal order.
        let press = async |id: i64, step: &'static str| {
            let mut tx = orm.begin_with(buyer, scope.clone()).await.unwrap();
            let picking = tx
                .env()
                .records("stock.picking")
                .unwrap()
                .browse([id])
                .unwrap();
            picking.call::<_, ()>(&mut tx, step, ()).await.unwrap();
            tx.commit().await.unwrap();
        };
        for step in ["action_assign", "button_validate"] {
            press(put_away, step).await;
        }
        let mut tx = orm.begin_with(buyer, scope.clone()).await.unwrap();
        let receipt = tx
            .env()
            .records("stock.picking")
            .unwrap()
            .browse([receipt_id])
            .unwrap();
        let stored = receipt.browse([put_away]).unwrap();
        let (returned, moves) = reverse(&mut tx, &receipt, "action_return").await;
        assert_eq!(
            returned.cell(&mut tx, "location_id").await.unwrap(),
            stored.cell(&mut tx, "location_dest_id").await.unwrap()
        );
        set_demand(&mut tx, &moves[0], 1).await;
        let returned_id = returned.int().unwrap();
        tx.commit().await.unwrap();
        drop(tx);
        for step in ["action_assign", "button_validate"] {
            press(returned_id, step).await;
        }
        let mut tx = orm.begin_with(buyer, scope).await.unwrap();
        let line = tx
            .env()
            .records("purchase.order.line")
            .unwrap()
            .browse([line_id])
            .unwrap();
        assert_eq!(received(&mut tx, &line).await, Cell::Decimal(9.into()));
        let stock = &tx.query(
            "SELECT COALESCE(sum(q.quantity) FILTER (WHERE q.location_id=w.wh_input_stock_loc_id),0)::int8,
                    COALESCE(sum(q.quantity) FILTER (WHERE q.location_id=w.lot_stock_id),0)::int8
             FROM stock_warehouse w JOIN stock_quant q ON q.company_id=w.company_id
             WHERE w.company_id=$1 AND q.product_id=$2",
            &[&fx.company, &fx.bolt],
        ).await.unwrap()[0];
        assert_eq!((stock.get::<_, i64>(0), stock.get::<_, i64>(1)), (0, 9));
        tx.rollback().await.unwrap();
        drop(tx);
        drop(orm);
        db.cleanup().await.unwrap();
    });
}
