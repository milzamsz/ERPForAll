// SPDX-License-Identifier: MIT OR Apache-2.0
//! What a warehouse with bins does to the receipt of a confirmed purchase order.

use super::{
    act, catalog, dec, installed, line_vals, lines_of, num, order, purchase_policy_orm, run, state,
    text, user, write, xmlid,
};
use erp_orm::{Command, SUPERUSER_ID};
use erp_sdk::prelude::*;

#[test]
fn an_order_larger_than_every_bin_is_confirmed_with_a_ready_receipt() {
    run(async {
        let (db, orm) = installed(&["purchase_stock"]).await;
        let mut tx = erp_testkit::begin_audited_fixture(&orm, SUPERUSER_ID)
            .await
            .unwrap();
        let company = xmlid(&mut tx, "base", "main_company").await;
        let catalog = catalog(&mut tx, company).await;
        let admin_group = xmlid(&mut tx, "base", "group_system").await;
        user(&mut tx, "bins-admin", &[admin_group], &[company]).await;
        let buyer_group = xmlid(&mut tx, "purchase", "group_purchase_user").await;
        let buyer = user(&mut tx, "bins-buyer", &[buyer_group], &[company]).await;
        // the warehouse works with several locations
        let everyone = xmlid(&mut tx, "base", "group_user").await;
        let several = xmlid(&mut tx, "stock", "group_stock_multi_locations").await;
        tx.env()
            .records("res.groups")
            .unwrap()
            .browse([everyone])
            .unwrap()
            .write(
                &mut tx,
                RawVals::new().set_commands(
                    "implied_ids",
                    [Command::link(RecId::from_real(several).unwrap())],
                ),
            )
            .await
            .unwrap();
        let stock: i64 = tx
            .query(
                "SELECT lot_stock_id FROM stock_warehouse WHERE company_id = $1 ORDER BY id LIMIT 1",
                &[&company],
            )
            .await
            .unwrap()[0]
            .get(0);
        let create = async |tx: &mut Transaction, model: &str, vals: RawVals| -> i64 {
            tx.env()
                .records(model)
                .unwrap()
                .create(tx, vec![vals])
                .await
                .unwrap()
                .ids()[0]
        };
        let category = create(
            &mut tx,
            "stock.storage.category",
            RawVals::new()
                .set_cell("name", text("Small bins"))
                .set_cell("company_id", Cell::Id(company))
                .set_cell("allow_new_product", text("mixed")),
        )
        .await;
        create(
            &mut tx,
            "stock.storage.category.capacity",
            RawVals::new()
                .set_cell("storage_category_id", Cell::Id(category))
                .set_cell("product_id", Cell::Id(catalog.bolt))
                .set_cell("quantity", Cell::Decimal(dec("40"))),
        )
        .await;
        create(
            &mut tx,
            "stock.location",
            RawVals::new()
                .set_cell("name", text("Bin 1"))
                .set_cell("usage", text("internal"))
                .set_cell("company_id", Cell::Id(company))
                .set_cell("location_id", Cell::Id(stock))
                .set_cell("storage_category_id", Cell::Id(category)),
        )
        .await;
        create(
            &mut tx,
            "stock.putaway.rule",
            RawVals::new()
                .set_cell("company_id", Cell::Id(company))
                .set_cell("product_id", Cell::Id(catalog.bolt))
                .set_cell("location_in_id", Cell::Id(stock))
                .set_cell("location_out_id", Cell::Id(stock))
                .set_cell("storage_category_id", Cell::Id(category))
                .set_cell("sublocation", text("closest_location")),
        )
        .await;
        tx.commit().await.unwrap();
        drop(tx);

        let mut tx = orm.begin(buyer).await.unwrap();
        let purchase = order(
            &mut tx,
            &[company],
            RawVals::new()
                .set_cell("partner_id", Cell::Id(catalog.vendor))
                .set_commands(
                    "order_line",
                    [Command::Create(
                        line_vals(catalog.bolt).set_cell("product_qty", Cell::Decimal(dec("100"))),
                    )],
                ),
        )
        .await;
        act(&mut tx, &purchase, "button_confirm").await.unwrap();
        assert_eq!(state(&mut tx, &purchase).await, "purchase");
        let row = &tx
            .query(
                "SELECT p.state, l.quantity, l.location_dest_id \
                 FROM purchase_stock_receipt_link link JOIN stock_picking p ON p.id = link.picking_id \
                 JOIN stock_move_line l ON l.picking_id = p.id WHERE link.order_id = $1",
                &[&purchase.ids()[0]],
            )
            .await
            .unwrap()[0];
        assert_eq!(row.get::<_, String>(0), "assigned");
        assert_eq!(row.get::<_, Decimal>(1), dec("100"));
        assert_eq!(row.get::<_, i64>(2), stock);
        tx.rollback().await.unwrap();
        drop(tx);
        db.cleanup().await.unwrap();
    });
}

fn at(when: &str) -> Cell {
    Cell::DateTime(DateTime::parse_odoo(when).unwrap())
}

/// Scheduled date and state of the transfers of `order`, each with the dates of its moves, by age.
async fn due(tx: &mut Transaction, order: &erp_orm::Records) -> Vec<(String, String, String)> {
    tx.flush().await.unwrap();
    tx.query(
        "SELECT p.state, to_char(p.scheduled_date,'MM-DD HH24'),
                string_agg(to_char(m.date,'MM-DD HH24'), ',' ORDER BY m.product_id)
         FROM stock_picking p JOIN stock_move m ON m.picking_id=p.id
         WHERE p.origin=(SELECT name FROM purchase_order WHERE id=$1)
         GROUP BY p.id ORDER BY p.id",
        &[&order.ids()[0]],
    )
    .await
    .unwrap()
    .iter()
    .map(|row| (row.get(0), row.get(1), row.get(2)))
    .collect()
}

#[test]
fn a_new_expected_arrival_moves_the_open_receipt_and_counts_by_the_local_day() {
    run(async {
        let (db, orm) = installed(&["purchase_stock"]).await;
        let mut tx = erp_testkit::begin_audited_fixture(&orm, SUPERUSER_ID)
            .await
            .unwrap();
        let company = xmlid(&mut tx, "base", "main_company").await;
        let k = catalog(&mut tx, company).await;
        let admin_group = xmlid(&mut tx, "base", "group_system").await;
        user(&mut tx, "arrival-admin", &[admin_group], &[company]).await;
        let buyer_group = xmlid(&mut tx, "purchase", "group_purchase_user").await;
        let buyer = user(&mut tx, "arrival-buyer", &[buyer_group], &[company]).await;
        tx.env()
            .records("res.company")
            .unwrap()
            .browse([company])
            .unwrap()
            .write(&mut tx, RawVals::new().set_cell("tz", text("Asia/Jakarta")))
            .await
            .unwrap();
        tx.commit().await.unwrap();
        drop(tx);

        let confirmed = async |tx: &mut Transaction| {
            let product = |id: i64| {
                line_vals(id)
                    .set_cell("product_qty", Cell::Decimal(dec("10")))
                    // 09:00 in the company
                    .set_cell("date_planned", at("2026-12-27 02:00:00"))
            };
            let purchase = order(
                tx,
                &[company],
                RawVals::new()
                    .set_cell("partner_id", Cell::Id(k.vendor))
                    .set_commands(
                        "order_line",
                        [
                            Command::Create(product(k.bolt)),
                            Command::Create(product(k.nut)),
                        ],
                    ),
            )
            .await;
            act(tx, &purchase, "button_confirm").await.unwrap();
            purchase
        };
        let promise = async |tx: &mut Transaction, line: &erp_orm::Records, when: &str| {
            write(tx, line, RawVals::new().set_cell("date_planned", at(when)))
                .await
                .unwrap();
        };
        let row = |state: &str, transfer: &str, moves: &str| {
            (state.to_owned(), transfer.to_owned(), moves.to_owned())
        };

        // The receipt is due with its earliest line; each line keeps its own day.
        let mut tx = orm.begin(buyer).await.unwrap();
        let purchase = confirmed(&mut tx).await;
        let lines = lines_of(&mut tx, &[company], &purchase).await;
        assert_eq!(
            due(&mut tx, &purchase).await,
            [row("assigned", "12-27 02", "12-27 02,12-27 02")]
        );
        promise(&mut tx, &lines[0], "2027-01-05 02:00:00").await;
        assert_eq!(
            due(&mut tx, &purchase).await,
            [row("assigned", "12-27 02", "01-05 02,12-27 02")]
        );
        promise(&mut tx, &lines[1], "2026-12-20 02:00:00").await;
        assert_eq!(
            due(&mut tx, &purchase).await,
            [row("assigned", "12-20 02", "01-05 02,12-20 02")]
        );
        promise(&mut tx, &lines[0], "2026-12-27 02:00:00").await;
        promise(&mut tx, &lines[1], "2026-12-27 02:00:00").await;
        tx.commit().await.unwrap();
        drop(tx);

        // Received on the promised day at any hour is on time; after midnight it is late.
        let mut tx = orm.begin(SUPERUSER_ID).await.unwrap();
        let env = tx.env().with_company(company).unwrap();
        let picking: i64 = tx
            .query(
                "SELECT picking_id FROM purchase_stock_receipt_link WHERE order_id=$1",
                &[&purchase.ids()[0]],
            )
            .await
            .unwrap()[0]
            .get(0);
        env.records("stock.picking")
            .unwrap()
            .browse([picking])
            .unwrap()
            .call::<(), ()>(&mut tx, "button_validate", ())
            .await
            .unwrap();
        let vendor = env
            .records("res.partner")
            .unwrap()
            .browse([k.vendor])
            .unwrap();
        for (done, rate) in [
            ("2026-12-27 07:00:00", "100"),
            ("2026-12-27 16:59:00", "100"),
            ("2026-12-27 18:00:00", "0"),
        ] {
            tx.flush().await.unwrap();
            tx.execute(
                "UPDATE stock_picking SET date_done=$2 WHERE id=$1",
                &[&picking, &DateTime::parse_odoo(done).unwrap()],
            )
            .await
            .unwrap();
            tx.invalidate_records(&vendor, None).await.unwrap();
            assert_eq!(
                num(&mut tx, &vendor, "on_time_rate").await,
                dec(rate),
                "received {done} UTC"
            );
        }
        // Goods that were received keep the day they were promised for.
        let lines = lines_of(&mut tx, &[company], &purchase).await;
        promise(&mut tx, &lines[0], "2027-01-05 02:00:00").await;
        assert_eq!(due(&mut tx, &purchase).await[0].1, "12-27 02");
        tx.commit().await.unwrap();
        drop(tx);

        // Bolts that the vendor sends later are due on their own day, also as a backorder.
        let mut tx = orm.begin(buyer).await.unwrap();
        let parts = confirmed(&mut tx).await;
        let lines = lines_of(&mut tx, &[company], &parts).await;
        promise(&mut tx, &lines[0], "2027-01-05 02:00:00").await;
        tx.commit().await.unwrap();
        drop(tx);
        let mut tx = erp_testkit::begin_audited_fixture(&orm, SUPERUSER_ID)
            .await
            .unwrap();
        let env = tx.env().with_company(company).unwrap();
        env.records("stock.picking.type")
            .unwrap()
            .search(
                &mut tx,
                &Domain::condition("company_id", Operator::Eq, company).unwrap(),
            )
            .await
            .unwrap()
            .write(
                &mut tx,
                RawVals::new().set_cell("create_backorder", text("always")),
            )
            .await
            .unwrap();
        let row_ids = &tx
            .query(
                "SELECT m.picking_id, ml.id FROM purchase_stock_receipt_link l
                 JOIN stock_move m ON m.picking_id=l.picking_id
                 JOIN stock_move_line ml ON ml.move_id=m.id
                 WHERE l.order_id=$1 AND m.product_id=$2",
                &[&parts.ids()[0], &k.bolt],
            )
            .await
            .unwrap()[0];
        let (nuts, bolts): (i64, i64) = (row_ids.get(0), row_ids.get(1));
        env.records("stock.move.line")
            .unwrap()
            .browse([bolts])
            .unwrap()
            .write(
                &mut tx,
                RawVals::new().set_cell("quantity", Cell::Decimal(dec("0"))),
            )
            .await
            .unwrap();
        super::returns::validate(&mut tx, nuts).await.unwrap();
        tx.commit().await.unwrap();
        drop(tx);
        let mut tx = orm.begin(SUPERUSER_ID).await.unwrap();
        assert_eq!(
            due(&mut tx, &parts).await[1..],
            [row("assigned", "01-05 02", "01-05 02")]
        );
        let rest: i64 = tx
            .query(
                "SELECT id FROM stock_picking WHERE backorder_id=$1",
                &[&nuts],
            )
            .await
            .unwrap()[0]
            .get(0);
        super::returns::validate(&mut tx, rest).await.unwrap();
        tx.flush().await.unwrap();
        for (receipt, done) in [
            (picking, "2026-12-27 07:00:00"),
            (nuts, "2026-12-27 07:00:00"),
            (rest, "2027-01-05 07:00:00"),
        ] {
            tx.execute(
                "UPDATE stock_picking SET date_done=$2 WHERE id=$1",
                &[&receipt, &DateTime::parse_odoo(done).unwrap()],
            )
            .await
            .unwrap();
        }
        let env = tx.env().with_company(company).unwrap();
        let vendor = env
            .records("res.partner")
            .unwrap()
            .browse([k.vendor])
            .unwrap();
        assert_eq!(
            num(&mut tx, &vendor, "purchase_receipt_done_count").await,
            dec("3")
        );
        assert_eq!(num(&mut tx, &vendor, "on_time_rate").await, dec("100"));

        // In a warehouse with receiving steps the goods reach stock later as well.
        for group in [
            "stock.group_stock_multi_locations",
            "stock.group_stock_adv_location",
        ] {
            erp_addon_base::ir_config_setting::toggle_group(&env, &mut tx, group, true)
                .await
                .unwrap();
        }
        env.records("stock.warehouse")
            .unwrap()
            .search(
                &mut tx,
                &Domain::condition("company_id", Operator::Eq, company).unwrap(),
            )
            .await
            .unwrap()
            .write(
                &mut tx,
                RawVals::new().set_cell("reception_steps", text("two_steps")),
            )
            .await
            .unwrap();
        tx.commit().await.unwrap();
        drop(tx);
        let orm = purchase_policy_orm(&db, &orm, &[]).await;
        let mut tx = orm.begin(buyer).await.unwrap();
        let purchase = confirmed(&mut tx).await;
        for line in lines_of(&mut tx, &[company], &purchase).await {
            promise(&mut tx, &line, "2027-01-05 02:00:00").await;
        }
        assert_eq!(
            due(&mut tx, &purchase).await,
            [
                row("assigned", "01-05 02", "01-05 02,01-05 02"),
                row("waiting", "01-05 02", "01-05 02,01-05 02"),
            ]
        );
        tx.rollback().await.unwrap();
        drop(tx);
        db.cleanup().await.unwrap();
    });
}
