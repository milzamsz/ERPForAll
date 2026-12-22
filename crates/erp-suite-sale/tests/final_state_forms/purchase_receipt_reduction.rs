// SPDX-License-Identifier: MIT OR Apache-2.0
//! Reducing an unlocked, unrequested purchase order after partial receipts keeps the open
//! incoming demand equal to what is still ordered, and refuses what it cannot attribute.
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
fn same_quantity_retry_and_increases_leave_the_open_demand_alone() {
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
