// SPDX-License-Identifier: MIT OR Apache-2.0
//! What happens to the transfers of a sales order that changes after its confirmation: each
//! ordered unit is delivered or on exactly one open transfer.
use erp_addon_stock::quant_engine::{QuantChange, QuantKey, apply_quant_changes};

use super::*;

/// A confirmed order of three units, placed by a salesperson without Inventory rights.
struct Sale {
    db: TestDb,
    installed: Orm,
    orm: Orm,
    company: i64,
    warehouse: i64,
    customer: i64,
    salesperson: UserId,
    goods: i64,
    order: i64,
    line: i64,
}

impl Sale {
    async fn confirmed(delivery_steps: &str) -> Self {
        let (db, installed) = cloned_sales_with_pool(8, true).await;
        let mut tx = erp_testkit::begin_audited_fixture(&installed, SUPERUSER_ID)
            .await
            .unwrap();
        admin(&mut tx).await;
        let world = world(&mut tx).await;
        let env = tx.env().with_company(world.company).unwrap();
        let warehouse: i64 = tx
            .query(
                "SELECT id FROM stock_warehouse WHERE company_id=$1",
                &[&world.company],
            )
            .await
            .unwrap()[0]
            .get(0);
        if delivery_steps != "ship_only" {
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
                .browse([warehouse])
                .unwrap()
                .write(
                    &mut tx,
                    RawVals::new().set_cell("delivery_steps", Cell::Str(delivery_steps.into())),
                )
                .await
                .unwrap();
        }
        let types: Vec<i64> = tx
            .query(
                "SELECT id FROM stock_picking_type WHERE warehouse_id=$1",
                &[&warehouse],
            )
            .await
            .unwrap()
            .iter()
            .map(|row| row.get(0))
            .collect();
        env.records("stock.picking.type")
            .unwrap()
            .browse(types)
            .unwrap()
            .write(
                &mut tx,
                RawVals::new().set_cell("create_backorder", Cell::Str("always".into())),
            )
            .await
            .unwrap();
        let salesperson = user(&mut tx, "changing-sales", "group_sale_salesman").await;
        let goods = product(&mut tx, "Changed goods", "consu").await;
        let (order, line, _) =
            order_with_product(&mut tx, &world, salesperson, goods, RawVals::new()).await;
        tx.commit().await.unwrap();
        drop(tx);
        let orm = policy_orm(&db, &installed).await;
        let sale = Self {
            db,
            installed,
            orm,
            company: world.company,
            warehouse,
            customer: world.customer,
            salesperson: UserId::new(salesperson).unwrap(),
            goods,
            order,
            line,
        };
        let mut tx = sale.sales().await;
        let order = sale.record(&tx, "sale.order", order);
        act(&mut tx, &order, "action_confirm").await.unwrap();
        tx.commit().await.unwrap();
        sale
    }

    /// A request of the salesperson.
    async fn sales(&self) -> Transaction {
        self.orm.begin(self.salesperson).await.unwrap()
    }

    /// A request of the warehouse.
    async fn inventory(&self) -> Transaction {
        self.orm
            .begin_with(SUPERUSER_ID, Context::new().with_company_id(self.company))
            .await
            .unwrap()
    }

    fn record(&self, tx: &Transaction, model: &str, record: i64) -> Records {
        tx.env().records(model).unwrap().browse([record]).unwrap()
    }

    /// The salesperson orders another quantity on a line.
    async fn order_quantity(&self, line: i64, quantity: i64) -> erp_fields::Result<()> {
        let mut tx = self.sales().await;
        let line = self.record(&tx, "sale.order.line", line);
        let written = write(
            &mut tx,
            &line,
            RawVals::new().set_cell("product_uom_qty", Cell::Decimal(quantity.into())),
        )
        .await;
        if written.is_ok() {
            tx.commit().await.unwrap();
        }
        written
    }

    async fn stock(&self, product: i64, quantity: i64) {
        self.stock_in("lot_stock_id", product, quantity).await;
    }

    /// Goods at a place of the warehouse.
    async fn stock_in(&self, place: &str, product: i64, quantity: i64) {
        let mut tx = self.installed.begin(SUPERUSER_ID).await.unwrap();
        let location: i64 = tx
            .query(
                &format!("SELECT {place} FROM stock_warehouse WHERE id=$1"),
                &[&self.warehouse],
            )
            .await
            .unwrap()[0]
            .get(0);
        apply_quant_changes(
            &mut tx,
            &[QuantChange::new(
                QuantKey::new(self.company, product, location),
                quantity.into(),
                Decimal::ZERO,
            )],
        )
        .await
        .unwrap();
        tx.commit().await.unwrap();
    }

    /// The warehouse checks the availability of a transfer and validates what is reserved.
    async fn ship(&self, picking: i64) {
        for step in ["action_assign", "button_validate"] {
            self.press(picking, step).await.unwrap();
        }
    }

    /// The warehouse uses a button of a transfer, as a request of its own.
    async fn press(&self, picking: i64, button: &'static str) -> erp_fields::Result<()> {
        let mut tx = self.inventory().await;
        let picking = self.record(&tx, "stock.picking", picking);
        let done = act(&mut tx, &picking, button).await;
        if done.is_ok() {
            tx.commit().await.unwrap();
        }
        done
    }

    /// Transfer, state and demand of each move of a warehouse operation, by step and age.
    async fn steps(&self, root: i64) -> Vec<(i64, String, Decimal)> {
        let mut tx = self.inventory().await;
        tx.query(
            "SELECT s.picking_id,m.state,m.product_uom_qty FROM stock_warehouse_transfer_stage s
             JOIN stock_move m ON m.picking_id=s.picking_id WHERE s.root_id=$1 ORDER BY s.step,m.id",
            &[&root],
        )
        .await
        .unwrap()
        .iter()
        .map(|row| (row.get(0), row.get(1), row.get(2)))
        .collect()
    }

    /// The transfer that Return or Exchange opens on a transfer.
    async fn reverse(&self, picking: i64, action: &'static str) -> i64 {
        let mut tx = self.inventory().await;
        let picking = self.record(&tx, "stock.picking", picking);
        let opened: Value = picking.call(&mut tx, action, ()).await.unwrap();
        tx.commit().await.unwrap();
        let Value::Map(opened) = opened else {
            panic!("{action} opens a transfer");
        };
        let Value::Int(id) = opened["res_id"] else {
            panic!("{action} opens a saved transfer");
        };
        id
    }

    /// The customer sends `quantity` units of a finished transfer back.
    async fn take_back(&self, picking: i64, quantity: i64) -> i64 {
        let returned = self.reverse(picking, "action_return").await;
        let mut tx = self.inventory().await;
        let moves = self
            .record(&tx, "stock.picking", returned)
            .related(&mut tx, "move_ids")
            .await
            .unwrap();
        write(
            &mut tx,
            &moves,
            RawVals::new().set_cell("product_uom_qty", units(quantity)),
        )
        .await
        .unwrap();
        tx.commit().await.unwrap();
        drop(tx);
        self.ship(returned).await;
        returned
    }

    /// Whether the order offers Create Delivery, read in a request of its own.
    async fn missing(&self) -> bool {
        let mut tx = self.sales().await;
        let order = self.record(&tx, "sale.order", self.order);
        flag(&mut tx, &order, "delivery_missing").await
    }

    /// State and demand of each move that ships a line, oldest first.
    async fn moves(&self, line: i64) -> Vec<(String, Decimal)> {
        let mut tx = self.inventory().await;
        tx.query(
            "SELECT m.state,m.product_uom_qty FROM sale_stock_delivery_move_link l
             JOIN stock_move m ON m.id=l.move_id OR m.backorder_root_move_id=l.move_id
             WHERE l.sale_line_id=$1 ORDER BY m.id",
            &[&line],
        )
        .await
        .unwrap()
        .iter()
        .map(|row| (row.get(0), row.get(1)))
        .collect()
    }

    /// The transfers created for the order, oldest first; backorders are not among them.
    async fn deliveries(&self) -> Vec<i64> {
        let mut tx = self.inventory().await;
        tx.query(
            "SELECT picking_id FROM sale_stock_delivery_link WHERE order_id=$1 ORDER BY picking_id",
            &[&self.order],
        )
        .await
        .unwrap()
        .iter()
        .map(|row| row.get(0))
        .collect()
    }

    async fn delivered(&self, line: i64) -> Cell {
        let mut tx = self.sales().await;
        let line = self.record(&tx, "sale.order.line", line);
        line.cell(&mut tx, "qty_delivered").await.unwrap()
    }

    async fn finish(self) {
        drop(self.orm);
        drop(self.installed);
        self.db.cleanup().await.unwrap();
    }
}

fn units(quantity: i64) -> Cell {
    Cell::Decimal(quantity.into())
}

/// The demand of the moves that are neither done nor cancelled.
fn open(moves: &[(String, Decimal)]) -> Vec<Decimal> {
    moves
        .iter()
        .filter(|(state, _)| state != "done" && state != "cancel")
        .map(|(_, quantity)| *quantity)
        .collect()
}

#[test]
fn goods_added_to_a_confirmed_sale_get_a_delivery_of_their_own() {
    run(async {
        let sale = Sale::confirmed("ship_only").await;
        let mut tx = sale.inventory().await;
        let table = product(&mut tx, "Added table", "consu").await;
        let lamp = product(&mut tx, "Added lamp", "consu").await;
        let assembly = product(&mut tx, "Added assembly", "service").await;
        tx.commit().await.unwrap();
        drop(tx);
        let first = sale.deliveries().await;
        assert_eq!(first.len(), 1);

        // One save of the order form: a raised line, two new goods lines, a service and a note.
        let add = |product: i64, quantity: i64| {
            Command::create(
                RawVals::new()
                    .set_cell("product_id", Cell::Id(product))
                    .set_cell("product_uom_qty", units(quantity)),
            )
        };
        let mut tx = sale.sales().await;
        let order = sale.record(&tx, "sale.order", sale.order);
        write(
            &mut tx,
            &order,
            RawVals::new().set_commands(
                "order_line",
                [
                    Command::update(
                        id(sale.line),
                        RawVals::new().set_cell("product_uom_qty", units(5)),
                    ),
                    add(table, 2),
                    add(lamp, 4),
                    add(assembly, 1),
                    Command::create(
                        RawVals::new()
                            .set_cell("display_type", Cell::Str("line_note".into()))
                            .set_cell("name", Cell::Str("Deliver to the back door".into())),
                    ),
                ],
            ),
        )
        .await
        .unwrap();
        assert!(!flag(&mut tx, &order, "delivery_missing").await);
        tx.commit().await.unwrap();
        drop(tx);

        let deliveries = sale.deliveries().await;
        assert_eq!(deliveries.len(), 2, "one save makes one more transfer");
        assert_eq!(open(&sale.moves(sale.line).await), [Decimal::from(5)]);
        let mut tx = sale.inventory().await;
        let added = tx
            .query(
                "SELECT m.product_id,m.product_uom_qty,m.sale_line_id IS NULL,p.origin,p.partner_id,
                        p.scheduled_date >= now() AT TIME ZONE 'UTC' - interval '1 minute'
                 FROM (SELECT m.*,l.sale_line_id FROM stock_move m
                       LEFT JOIN sale_stock_delivery_move_link l ON l.move_id=m.id) m
                 JOIN stock_picking p ON p.id=m.picking_id WHERE p.id=$1 ORDER BY m.id",
                &[&deliveries[1]],
            )
            .await
            .unwrap();
        let order = sale.record(&tx, "sale.order", sale.order);
        let reference = text(&mut tx, &order, "name").await;
        assert_eq!(
            order.cell(&mut tx, "delivery_count").await.unwrap(),
            Cell::Int(2)
        );
        assert_eq!(added.len(), 2, "the service and the note are not shipped");
        for (row, (product, quantity)) in added.iter().zip([(table, 2), (lamp, 4)]) {
            assert_eq!(row.get::<_, i64>(0), product);
            assert_eq!(row.get::<_, Decimal>(1), Decimal::from(quantity));
            assert!(!row.get::<_, bool>(2), "the move belongs to its line");
            assert_eq!(row.get::<_, String>(3), reference);
            assert_eq!(row.get::<_, i64>(4), sale.customer);
            assert!(row.get::<_, bool>(5), "nothing is planned in the past");
        }
        drop(tx);

        // The warehouse ships the added goods, and the order knows it.
        sale.stock(table, 2).await;
        sale.stock(lamp, 4).await;
        sale.ship(deliveries[1]).await;
        let mut tx = sale.sales().await;
        let lines: Vec<i64> = tx
            .query(
                "SELECT id FROM sale_order_line WHERE order_id=$1 AND product_id=ANY($2) ORDER BY id",
                &[&sale.order, &vec![table, lamp]],
            )
            .await
            .unwrap()
            .iter()
            .map(|row| row.get(0))
            .collect();
        drop(tx);
        assert_eq!(sale.delivered(lines[0]).await, units(2));
        assert_eq!(sale.delivered(lines[1]).await, units(4));

        // A line created on its own, as an integration does, is shipped too.
        let mut tx = sale.sales().await;
        let line = tx
            .env()
            .records("sale.order.line")
            .unwrap()
            .create(
                &mut tx,
                vec![
                    RawVals::new()
                        .set_cell("order_id", Cell::Id(sale.order))
                        .set_cell("product_id", Cell::Id(table))
                        .set_cell("product_uom_qty", units(1)),
                ],
            )
            .await
            .unwrap()
            .ids()[0];
        tx.commit().await.unwrap();
        drop(tx);
        assert_eq!(open(&sale.moves(line).await), [Decimal::from(1)]);
        assert_eq!(sale.deliveries().await.len(), 3);
        sale.finish().await;
    });
}

#[test]
fn raising_a_finished_delivery_sends_only_the_missing_units() {
    run(async {
        let sale = Sale::confirmed("ship_only").await;
        let first = sale.deliveries().await[0];
        sale.stock(sale.goods, 3).await;
        sale.ship(first).await;
        assert_eq!(sale.delivered(sale.line).await, units(3));

        sale.order_quantity(sale.line, 5).await.unwrap();
        assert_eq!(
            sale.moves(sale.line).await,
            [
                ("done".to_owned(), Decimal::from(3)),
                ("confirmed".to_owned(), Decimal::from(2)),
            ]
        );
        let deliveries = sale.deliveries().await;
        assert_eq!(deliveries.len(), 2);
        assert_eq!(sale.delivered(sale.line).await, units(3));

        // The same save again changes nothing; the next raise extends the open transfer.
        sale.order_quantity(sale.line, 5).await.unwrap();
        sale.order_quantity(sale.line, 6).await.unwrap();
        assert_eq!(open(&sale.moves(sale.line).await), [Decimal::from(3)]);
        assert_eq!(sale.deliveries().await, deliveries);

        // A typing error: down to the delivered quantity and up again.
        sale.order_quantity(sale.line, 3).await.unwrap();
        assert!(open(&sale.moves(sale.line).await).is_empty());
        assert!(sale.order_quantity(sale.line, 2).await.is_err());
        sale.order_quantity(sale.line, 7).await.unwrap();
        assert_eq!(open(&sale.moves(sale.line).await), [Decimal::from(4)]);
        let deliveries = sale.deliveries().await;
        assert_eq!(deliveries.len(), 3);

        sale.stock(sale.goods, 4).await;
        sale.ship(deliveries[2]).await;
        assert_eq!(sale.delivered(sale.line).await, units(7));
        // The salesperson has no Inventory rights: the transfer is shown to the warehouse.
        let mut tx = sale.inventory().await;
        let order = sale.record(&tx, "sale.order", sale.order);
        assert_eq!(
            many2one(&mut tx, &order, "direct_delivery_id").await,
            Some(deliveries[2])
        );
        assert!(!flag(&mut tx, &order, "delivery_missing").await);
        drop(tx);
        sale.finish().await;
    });
}

/// The customer has the replacement of the goods that came back: the order sends them once only.
#[test]
fn a_replaced_return_is_not_sent_a_second_time() {
    run(async {
        let sale = Sale::confirmed("ship_only").await;
        sale.order_quantity(sale.line, 10).await.unwrap();
        let first = sale.deliveries().await[0];
        sale.stock(sale.goods, 6).await;
        sale.ship(first).await;
        assert_eq!(open(&sale.moves(sale.line).await), [Decimal::from(4)]);
        sale.stock(sale.goods, 20).await;

        // Two of the six units come back while four wait on the backorder.
        let returned = sale.take_back(first, 2).await;
        assert!(sale.missing().await, "nobody plans to send the two again");
        assert_eq!(sale.delivered(sale.line).await, units(4));
        let replacement = sale.reverse(returned, "action_exchange").await;
        let mut tx = sale.inventory().await;
        let reversal = sale.record(&tx, "stock.picking", returned);
        assert!(!flag(&mut tx, &reversal, "can_exchange").await);
        let retry = reversal
            .call::<(), Value>(&mut tx, "action_exchange", ())
            .await
            .unwrap_err();
        assert_eq!(retry.kind(), ErrorKind::Validation);
        assert!(retry.message().contains("already replaced"), "{retry}");
        assert_eq!(
            reversal.related(&mut tx, "return_ids").await.unwrap().ids(),
            [replacement]
        );
        // The replacement goes to a different customer location. Its reserved lines follow it.
        let dock = tx
            .env()
            .records("stock.location")
            .unwrap()
            .create(
                &mut tx,
                vec![
                    RawVals::new()
                        .set_cell("name", Cell::Str("Customer receiving dock".into()))
                        .set_cell("usage", Cell::Str("customer".into()))
                        .set_cell("company_id", Cell::Null),
                ],
            )
            .await
            .unwrap()
            .ids()[0];
        let shipment = sale.record(&tx, "stock.picking", replacement);
        write(
            &mut tx,
            &shipment,
            RawVals::new().set_cell("location_dest_id", Cell::Id(dock)),
        )
        .await
        .unwrap();
        let details = shipment.related(&mut tx, "move_line_ids").await.unwrap();
        assert_eq!(
            many2one(&mut tx, &details, "location_dest_id").await,
            Some(dock)
        );
        tx.commit().await.unwrap();
        drop(tx);
        assert!(!sale.missing().await, "the open replacement sends them");
        sale.ship(replacement).await;
        assert!(!sale.missing().await);
        assert_eq!(sale.delivered(sale.line).await, units(6));

        // Before the upgrade an exchange only named its return, and the order still showed four.
        let mut tx = erp_testkit::begin_audited_fixture(&sale.installed, SUPERUSER_ID)
            .await
            .unwrap();
        tx.execute(
            "UPDATE stock_move SET backorder_root_move_id=NULL WHERE picking_id=$1",
            &[&replacement],
        )
        .await
        .unwrap();
        tx.execute(
            "UPDATE sale_order_line SET qty_delivered=4 WHERE id=$1",
            &[&sale.line],
        )
        .await
        .unwrap();
        for _ in 0..2 {
            for (addon, name, version) in [
                ("stock", "link_replacements_to_demand", "1.21"),
                ("sale_stock", "count_replacements", "1.4"),
            ] {
                let from =
                    erp_modules::migrations::parse_migration_folder_version(version).unwrap();
                let step = erp_modules::MIGRATIONS
                    .iter()
                    .find(|step| step.addon() == addon && step.name() == name)
                    .unwrap();
                (step.run())(&mut tx, &from).await.unwrap();
            }
        }
        tx.commit().await.unwrap();
        drop(tx);
        assert_eq!(sale.delivered(sale.line).await, units(6));
        sale.order_quantity(sale.line, 11).await.unwrap();
        assert_eq!(
            open(&sale.moves(sale.line).await),
            [Decimal::from(5)],
            "one more unit, not the two that were replaced"
        );

        // The same once everything is delivered.
        let mut tx = sale.inventory().await;
        let backorder: i64 = tx
            .query(
                "SELECT id FROM stock_picking WHERE backorder_id=$1",
                &[&first],
            )
            .await
            .unwrap()[0]
            .get(0);
        drop(tx);
        sale.ship(backorder).await;
        assert!(!sale.missing().await);
        sale.order_quantity(sale.line, 12).await.unwrap();
        assert_eq!(open(&sale.moves(sale.line).await), [Decimal::from(1)]);
        assert_eq!(sale.deliveries().await.len(), 2);

        // The replacement comes back too. Its own replacement counts until it is cancelled.
        let returned = sale.take_back(replacement, 2).await;
        assert_eq!(sale.delivered(sale.line).await, units(9));
        assert!(sale.missing().await);
        let replacement = sale.reverse(returned, "action_exchange").await;
        assert!(!sale.missing().await);
        let mut tx = sale.inventory().await;
        let replacement = sale.record(&tx, "stock.picking", replacement);
        act(&mut tx, &replacement, "action_cancel").await.unwrap();
        tx.commit().await.unwrap();
        drop(tx);
        assert!(sale.missing().await);
        let mut tx = sale.sales().await;
        let order = sale.record(&tx, "sale.order", sale.order);
        act(&mut tx, &order, "action_create_delivery")
            .await
            .unwrap();
        tx.commit().await.unwrap();
        drop(tx);
        assert_eq!(
            open(&sale.moves(sale.line).await),
            [Decimal::from(1), Decimal::from(2)]
        );
        assert!(!sale.missing().await);
        sale.finish().await;
    });
}

/// Stock balances lock in product order. A save that reserves a later product first leaves the
/// earlier one unreserved until the next Check Availability, and it is not refused.
#[test]
fn one_save_reserves_what_it_can_and_keeps_the_demand_of_the_rest() {
    run(async {
        let sale = Sale::confirmed("ship_only").await;
        let mut tx = sale.inventory().await;
        let table = product(&mut tx, "Later table", "consu").await;
        tx.commit().await.unwrap();
        drop(tx);
        assert!(table > sale.goods);
        let mut tx = sale.sales().await;
        let line = tx
            .env()
            .records("sale.order.line")
            .unwrap()
            .create(
                &mut tx,
                vec![
                    RawVals::new()
                        .set_cell("order_id", Cell::Id(sale.order))
                        .set_cell("product_id", Cell::Id(table))
                        .set_cell("product_uom_qty", units(2)),
                ],
            )
            .await
            .unwrap()
            .ids()[0];
        tx.commit().await.unwrap();
        drop(tx);
        sale.stock(sale.goods, 10).await;
        sale.stock(table, 10).await;
        sale.ship(sale.deliveries().await[0]).await;

        // The table's open transfer grows and reserves; then the goods get a transfer.
        let mut tx = sale.sales().await;
        let order = sale.record(&tx, "sale.order", sale.order);
        let raise = |line: i64, quantity: i64| {
            Command::update(
                id(line),
                RawVals::new().set_cell("product_uom_qty", units(quantity)),
            )
        };
        write(
            &mut tx,
            &order,
            RawVals::new().set_commands("order_line", [raise(sale.line, 5), raise(line, 4)]),
        )
        .await
        .unwrap();
        tx.commit().await.unwrap();
        drop(tx);
        let deliveries = sale.deliveries().await;
        assert_eq!(deliveries.len(), 3);
        assert_eq!(open(&sale.moves(sale.line).await), [Decimal::from(2)]);
        assert_eq!(open(&sale.moves(line).await), [Decimal::from(4)]);
        let mut tx = sale.inventory().await;
        let reserved: Vec<Decimal> = tx
            .query(
                "SELECT quantity FROM stock_move WHERE picking_id=ANY($1) ORDER BY picking_id",
                &[&vec![deliveries[1], deliveries[2]]],
            )
            .await
            .unwrap()
            .iter()
            .map(|row| row.get(0))
            .collect();
        assert_eq!(reserved, [Decimal::from(4), Decimal::ZERO]);
        drop(tx);
        sale.ship(deliveries[2]).await;
        assert_eq!(sale.delivered(sale.line).await, units(5));
        sale.finish().await;
    });
}

#[test]
fn a_cancelled_delivery_is_replaced_from_the_order() {
    run(async {
        let sale = Sale::confirmed("ship_only").await;
        let cancel = async |picking: i64| {
            let mut tx = sale.inventory().await;
            let picking = sale.record(&tx, "stock.picking", picking);
            act(&mut tx, &picking, "action_cancel").await.unwrap();
            tx.commit().await.unwrap();
        };
        let first = sale.deliveries().await[0];
        cancel(first).await;

        // The customer postpones, comes back and wants two units.
        let mut tx = sale.sales().await;
        let order = sale.record(&tx, "sale.order", sale.order);
        assert!(flag(&mut tx, &order, "delivery_missing").await);
        act(&mut tx, &order, "action_cancel").await.unwrap();
        act(&mut tx, &order, "action_draft").await.unwrap();
        assert!(!flag(&mut tx, &order, "delivery_missing").await);
        tx.commit().await.unwrap();
        drop(tx);
        sale.order_quantity(sale.line, 2).await.unwrap();
        let mut tx = sale.sales().await;
        let order = sale.record(&tx, "sale.order", sale.order);
        act(&mut tx, &order, "action_confirm").await.unwrap();
        tx.commit().await.unwrap();
        drop(tx);
        let deliveries = sale.deliveries().await;
        assert_eq!(deliveries.len(), 2);
        assert_eq!(
            sale.moves(sale.line).await,
            [("confirmed".to_owned(), Decimal::from(2))]
        );
        let mut tx = sale.inventory().await;
        let old = sale.record(&tx, "stock.picking", first);
        assert_eq!(text(&mut tx, &old, "state").await, "cancel");
        assert_eq!(
            many2one(&mut tx, &old, "sale_order_id").await,
            Some(sale.order),
            "the cancelled transfer still names its order"
        );
        drop(tx);

        // The warehouse cancels the new transfer by mistake: the order stays confirmed and sends
        // the goods again, once.
        cancel(deliveries[1]).await;
        let mut second_user = sale.sales().await;
        let same_order = sale.record(&second_user, "sale.order", sale.order);
        assert!(flag(&mut second_user, &same_order, "delivery_missing").await);
        let mut tx = sale.sales().await;
        let order = sale.record(&tx, "sale.order", sale.order);
        act(&mut tx, &order, "action_create_delivery")
            .await
            .unwrap();
        assert!(!flag(&mut tx, &order, "delivery_missing").await);
        assert_eq!(text(&mut tx, &order, "state").await, "sale");
        refused_exact(
            act(&mut tx, &order, "action_create_delivery").await,
            ErrorKind::UserError,
            "All goods of this order are delivered or on an open transfer. Raise a quantity or add a line to send more.",
        );
        tx.commit().await.unwrap();
        drop(tx);
        assert!(
            act(&mut second_user, &same_order, "action_create_delivery")
                .await
                .is_err(),
            "a request that did not see the new transfer does not make a second one"
        );
        drop(second_user);
        let deliveries = sale.deliveries().await;
        assert_eq!(deliveries.len(), 3);
        assert_eq!(open(&sale.moves(sale.line).await), [Decimal::from(2)]);
        sale.stock(sale.goods, 2).await;
        sale.ship(deliveries[2]).await;
        assert_eq!(sale.delivered(sale.line).await, units(2));
        sale.finish().await;
    });
}

/// An order that was set back to draft before the upgrade keeps the link to its cancelled
/// transfer; the upgrade releases it.
#[test]
fn an_order_reset_before_the_upgrade_can_be_confirmed_again() {
    run(async {
        let sale = Sale::confirmed("ship_only").await;
        let first = sale.deliveries().await[0];
        let mut tx = sale.inventory().await;
        let picking = sale.record(&tx, "stock.picking", first);
        act(&mut tx, &picking, "action_cancel").await.unwrap();
        tx.execute(
            "UPDATE sale_order SET state='draft' WHERE id=$1",
            &[&sale.order],
        )
        .await
        .unwrap();
        tx.commit().await.unwrap();
        drop(tx);
        let mut tx = sale.inventory().await;
        tx.batch(
            "ALTER TABLE sale_stock_delivery_link
             ADD CONSTRAINT sale_stock_delivery_link_order UNIQUE (order_id)",
        )
        .await
        .unwrap();
        tx.batch(include_str!(
            "../../../../addons/sale_stock/migrations/1.5/post-follow-up-deliveries.sql"
        ))
        .await
        .unwrap();
        tx.commit().await.unwrap();
        drop(tx);
        assert!(sale.moves(sale.line).await.is_empty());

        let mut tx = sale.sales().await;
        let order = sale.record(&tx, "sale.order", sale.order);
        act(&mut tx, &order, "action_confirm").await.unwrap();
        tx.commit().await.unwrap();
        drop(tx);
        assert_eq!(sale.deliveries().await.len(), 2);
        assert_eq!(open(&sale.moves(sale.line).await), [Decimal::from(3)]);
        sale.finish().await;
    });
}

#[test]
fn a_changed_quantity_reaches_every_step_of_a_staged_delivery() {
    run(async {
        let sale = Sale::confirmed("pick_ship").await;
        let demand = |steps: &[(i64, String, Decimal)]| -> Vec<Decimal> {
            steps.iter().map(|(_, _, quantity)| *quantity).collect()
        };
        let first = sale.deliveries().await[0];
        for quantity in [5, 2] {
            sale.order_quantity(sale.line, quantity).await.unwrap();
            assert_eq!(
                demand(&sale.steps(first).await),
                [Decimal::from(quantity), Decimal::from(quantity)],
                "picking and shipping change together"
            );
        }

        // Once the goods are picked, more of them need a pick of their own.
        sale.stock(sale.goods, 6).await;
        let pick = sale.steps(first).await[0].0;
        sale.ship(pick).await;
        sale.order_quantity(sale.line, 6).await.unwrap();
        let deliveries = sale.deliveries().await;
        assert_eq!(deliveries.len(), 2);
        assert_eq!(
            demand(&sale.steps(first).await),
            [Decimal::from(2), Decimal::from(2)]
        );
        assert_eq!(
            demand(&sale.steps(deliveries[1]).await),
            [Decimal::from(4), Decimal::from(4)]
        );
        sale.order_quantity(sale.line, 5).await.unwrap();
        let second = sale.steps(deliveries[1]).await;
        assert_eq!(demand(&second), [Decimal::from(3), Decimal::from(3)]);

        for picking in [first, second[0].0, deliveries[1]] {
            sale.ship(picking).await;
        }
        assert_eq!(sale.delivered(sale.line).await, units(5));
        let mut tx = sale.sales().await;
        let order = sale.record(&tx, "sale.order", sale.order);
        assert!(!flag(&mut tx, &order, "delivery_missing").await);
        drop(tx);
        sale.finish().await;
    });
}

/// Each step of the warehouse works with what the step before it finished; only the rest waits.
#[test]
fn picked_goods_ship_while_the_rest_is_still_to_be_picked() {
    run(async {
        let sale = Sale::confirmed("pick_ship").await;
        let states = |steps: &[(i64, String, Decimal)]| -> Vec<(String, Decimal)> {
            steps
                .iter()
                .map(|(_, state, demand)| (state.clone(), *demand))
                .collect()
        };
        let is = |expected: &[(&str, i64)]| -> Vec<(String, Decimal)> {
            expected
                .iter()
                .map(|(state, demand)| ((*state).to_owned(), (*demand).into()))
                .collect()
        };
        sale.order_quantity(sale.line, 10).await.unwrap();
        let first = sale.deliveries().await[0];
        let pick = sale.steps(first).await[0].0;
        refused(
            sale.press(first, "button_validate").await,
            ErrorKind::UserError,
            "Complete the preceding warehouse transfer first",
        );

        // Six of the ten are there: they are picked, and can go out at once.
        sale.stock(sale.goods, 6).await;
        sale.ship(pick).await;
        let steps = sale.steps(first).await;
        assert_eq!(
            states(&steps),
            is(&[("done", 6), ("confirmed", 4), ("confirmed", 10)])
        );
        // A seventh unit at the gate belongs to another customer.
        sale.stock_in("wh_output_stock_loc_id", sale.goods, 1).await;
        sale.press(first, "action_assign").await.unwrap();
        let mut tx = sale.inventory().await;
        let reserved = tx
            .query(
                "SELECT id,quantity FROM stock_move_line WHERE picking_id=$1",
                &[&first],
            )
            .await
            .unwrap();
        assert_eq!(reserved.len(), 1);
        assert_eq!(reserved[0].get::<_, Decimal>(1), Decimal::from(6));
        let line = sale.record(&tx, "stock.move.line", reserved[0].get(0));
        write(
            &mut tx,
            &line,
            RawVals::new().set_cell("quantity", units(7)),
        )
        .await
        .unwrap();
        let transfer = sale.record(&tx, "stock.picking", first);
        refused(
            act(&mut tx, &transfer, "button_validate").await,
            ErrorKind::UserError,
            "was not supplied by the preceding warehouse step",
        );
        tx.rollback().await.unwrap();
        drop(tx);
        sale.ship(first).await;
        assert_eq!(sale.delivered(sale.line).await, units(6));
        assert!(!sale.missing().await);
        let steps = sale.steps(first).await;
        assert_eq!(
            states(&steps),
            is(&[("done", 6), ("confirmed", 4), ("done", 6), ("waiting", 4)])
        );
        let rest = steps[3].0;
        refused(
            sale.press(rest, "button_validate").await,
            ErrorKind::UserError,
            "Complete the preceding warehouse transfer first",
        );
        sale.stock(sale.goods, 4).await;
        for picking in [steps[1].0, rest] {
            sale.ship(picking).await;
        }
        assert_eq!(sale.delivered(sale.line).await, units(10));
        assert!(open(&sale.moves(sale.line).await).is_empty());

        // Two of five more are picked and the rest is given up, once after the two went out and
        // once before: no transfer stays open for units that never come.
        for (ordered, delivered, shipped_first) in [(15, 12, true), (17, 14, false)] {
            sale.order_quantity(sale.line, ordered).await.unwrap();
            let root = *sale.deliveries().await.last().unwrap();
            sale.stock(sale.goods, 2).await;
            sale.ship(sale.steps(root).await[0].0).await;
            if shipped_first {
                sale.ship(root).await;
            } else {
                sale.press(root, "action_assign").await.unwrap();
            }
            let given_up = sale.steps(root).await[1].0;
            sale.press(given_up, "action_cancel").await.unwrap();
            if !shipped_first {
                sale.ship(root).await;
            }
            assert_eq!(sale.delivered(sale.line).await, units(delivered));
            let steps = states(&sale.steps(root).await);
            assert!(open(&steps).is_empty(), "{steps:?}");
            assert!(sale.missing().await, "the order offers another delivery");
        }
        sale.finish().await;
    });
}

#[test]
fn a_new_address_and_date_reach_the_open_transfers_only() {
    run(async {
        let sale = Sale::confirmed("ship_only").await;
        let mut tx = sale.inventory().await;
        let address = async |tx: &mut Transaction, name: &str, place: Option<i64>| {
            let mut vals = RawVals::new()
                .set_cell("name", Cell::Str(name.into()))
                .set_cell("parent_id", Cell::Id(sale.customer))
                .set_cell("type", Cell::Str("delivery".into()));
            if let Some(place) = place {
                vals = vals.set_cell("property_stock_customer", Cell::Id(place));
            }
            partner(tx, vals).await
        };
        let north = address(&mut tx, "North depot", None).await;
        let south = address(&mut tx, "South depot", None).await;
        let bay = tx
            .env()
            .records("stock.location")
            .unwrap()
            .create(
                &mut tx,
                vec![
                    RawVals::new()
                        .set_cell("name", Cell::Str("Separate customer stock".into()))
                        .set_cell("usage", Cell::Str("customer".into()))
                        .set_cell("company_id", Cell::Id(sale.company)),
                ],
            )
            .await
            .unwrap()
            .ids()[0];
        let elsewhere = address(&mut tx, "Consignment depot", Some(bay)).await;
        tx.commit().await.unwrap();
        drop(tx);

        let redirect = async |shipping: i64, promised: &str| {
            let mut tx = sale.sales().await;
            let order = sale.record(&tx, "sale.order", sale.order);
            let written = write(
                &mut tx,
                &order,
                RawVals::new()
                    .set_cell("partner_shipping_id", Cell::Id(shipping))
                    .set_cell(
                        "commitment_date",
                        Cell::DateTime(DateTime::parse_odoo(promised).unwrap()),
                    ),
            )
            .await;
            if written.is_ok() {
                tx.commit().await.unwrap();
            }
            written
        };
        // Address and date of each transfer and of its moves, oldest first.
        let sent = async || -> Vec<(String, i64, DateTime, i64, DateTime)> {
            let mut tx = sale.inventory().await;
            tx.query(
                "SELECT p.state,p.partner_id,p.scheduled_date,m.partner_id,m.date
                 FROM sale_stock_delivery_move_link l
                 JOIN stock_move m ON m.id=l.move_id OR m.backorder_root_move_id=l.move_id
                 JOIN stock_picking p ON p.id=m.picking_id WHERE l.sale_line_id=$1 ORDER BY m.id",
                &[&sale.line],
            )
            .await
            .unwrap()
            .iter()
            .map(|row| (row.get(0), row.get(1), row.get(2), row.get(3), row.get(4)))
            .collect()
        };

        redirect(north, "2030-01-10 08:00:00").await.unwrap();
        let january = DateTime::parse_odoo("2030-01-10 08:00:00").unwrap();
        let moves = sent().await;
        assert_eq!(moves.len(), 1);
        assert_eq!(
            (moves[0].1, moves[0].2, moves[0].3, moves[0].4),
            (north, january, north, january)
        );

        // One unit leaves for the first address; the backorder follows the next change alone.
        let first = sale.deliveries().await[0];
        sale.stock(sale.goods, 1).await;
        sale.ship(first).await;
        redirect(south, "2030-02-20 08:00:00").await.unwrap();
        let february = DateTime::parse_odoo("2030-02-20 08:00:00").unwrap();
        let moves = sent().await;
        assert_eq!(moves.len(), 2);
        assert_eq!((moves[0].0.as_str(), moves[0].1), ("done", north));
        assert_eq!(
            (moves[1].1, moves[1].2, moves[1].3, moves[1].4),
            (south, february, south, february)
        );

        // Another customer location needs a transfer of its own; the order keeps its address.
        refused(
            redirect(elsewhere, "2030-02-20 08:00:00").await,
            ErrorKind::UserError,
            "Cancel that transfer in Inventory, change the address, then use Create Delivery.",
        );
        let mut tx = sale.sales().await;
        let order = sale.record(&tx, "sale.order", sale.order);
        assert_eq!(
            many2one(&mut tx, &order, "partner_shipping_id").await,
            Some(south)
        );
        drop(tx);
        sale.finish().await;
    });
}

/// The confirmation admits the delivery contact, and so does a later change of the address: the
/// warehouse never gets a contact of another company or an archived one.
#[test]
fn a_changed_address_is_admitted_like_the_first_one() {
    run(async {
        let sale = Sale::confirmed("ship_only").await;
        let mut tx = erp_testkit::begin_audited_fixture(&sale.installed, SUPERUSER_ID)
            .await
            .unwrap();
        let currency: i64 = tx
            .query(
                "SELECT currency_id FROM res_company WHERE id=$1",
                &[&sale.company],
            )
            .await
            .unwrap()[0]
            .get(0);
        let other = tx
            .env()
            .records("res.company")
            .unwrap()
            .create(
                &mut tx,
                vec![
                    RawVals::new()
                        .set_cell("name", Cell::Str("Other company".into()))
                        .set_cell("currency_id", Cell::Id(currency)),
                ],
            )
            .await
            .unwrap()
            .ids()[0];
        let seller = sale.record(&tx, "res.users", sale.salesperson.get());
        write(
            &mut tx,
            &seller,
            RawVals::new().set_commands("company_ids", [Command::link(id(other))]),
        )
        .await
        .unwrap();
        let foreign = partner(
            &mut tx,
            RawVals::new()
                .set_cell("name", Cell::Str("Depot of the other company".into()))
                .set_cell("company_id", Cell::Id(other)),
        )
        .await;
        let archived = partner(
            &mut tx,
            RawVals::new()
                .set_cell("name", Cell::Str("Closed depot".into()))
                .set_cell("active", Cell::Bool(false)),
        )
        .await;
        let open_depot = partner(
            &mut tx,
            RawVals::new().set_cell("name", Cell::Str("Open depot".into())),
        )
        .await;
        tx.commit().await.unwrap();
        drop(tx);

        // The salesperson works in both companies and may read both contacts.
        let mut both = Context::new();
        both.set(
            "allowed_company_ids",
            Value::list([Value::Int(sale.company), Value::Int(other)]),
        );
        let addresses = async || -> (i64, i64, i64) {
            let mut tx = sale.inventory().await;
            let row = &tx
                .query(
                    "SELECT o.partner_shipping_id,p.partner_id,m.partner_id FROM sale_order o
                     JOIN sale_stock_delivery_link l ON l.order_id=o.id
                     JOIN stock_picking p ON p.id=l.picking_id JOIN stock_move m ON m.picking_id=p.id
                     WHERE o.id=$1",
                    &[&sale.order],
                )
                .await
                .unwrap()[0];
            (row.get(0), row.get(1), row.get(2))
        };
        let before = addresses().await;
        for (contact, admitted) in [(foreign, false), (archived, false), (open_depot, true)] {
            let mut tx = sale
                .orm
                .begin_with(sale.salesperson, both.clone())
                .await
                .unwrap();
            let order = sale.record(&tx, "sale.order", sale.order);
            let written = write(
                &mut tx,
                &order,
                RawVals::new().set_cell("partner_shipping_id", Cell::Id(contact)),
            )
            .await;
            if admitted {
                written.unwrap();
                tx.commit().await.unwrap();
                assert_eq!(addresses().await, (contact, contact, contact));
            } else {
                refused(
                    written,
                    ErrorKind::Access,
                    "The source records for this sales delivery are not accessible.",
                );
                drop(tx);
                assert_eq!(addresses().await, before);
            }
        }
        sale.finish().await;
    });
}

/// Services are confirmed without a warehouse. Goods added later leave from the only one, and a
/// company with several cannot know which: they are refused instead of billed without a delivery.
#[test]
fn goods_added_to_a_service_order_need_a_known_warehouse() {
    run(async {
        let sale = Sale::confirmed("ship_only").await;
        let mut tx = erp_testkit::begin_audited_fixture(&sale.installed, SUPERUSER_ID)
            .await
            .unwrap();
        let world = World {
            company: sale.company,
            customer: sale.customer,
        };
        let advice = product(&mut tx, "Advice", "service").await;
        let mut orders = Vec::new();
        for _ in 0..2 {
            let (order, _, _) = order_with_product(
                &mut tx,
                &world,
                sale.salesperson.get(),
                advice,
                RawVals::new(),
            )
            .await;
            orders.push(order);
        }
        tx.commit().await.unwrap();
        drop(tx);
        let mut tx = sale.sales().await;
        for order in &orders {
            let order = sale.record(&tx, "sale.order", *order);
            act(&mut tx, &order, "action_confirm").await.unwrap();
        }
        tx.commit().await.unwrap();
        drop(tx);
        let add = async |order: i64| -> erp_fields::Result<()> {
            let mut tx = sale.sales().await;
            let order = sale.record(&tx, "sale.order", order);
            write(
                &mut tx,
                &order,
                RawVals::new().set_commands(
                    "order_line",
                    [Command::create(
                        RawVals::new()
                            .set_cell("product_id", Cell::Id(sale.goods))
                            .set_cell("product_uom_qty", units(2)),
                    )],
                ),
            )
            .await?;
            tx.commit().await.unwrap();
            Ok(())
        };
        // Demand on the order's own transfers, and its lines.
        let sent = async |order: i64| -> (Vec<Decimal>, i64) {
            let mut tx = sale.inventory().await;
            let demand = tx
                .query(
                    "SELECT m.product_uom_qty FROM sale_stock_delivery_link l
                     JOIN stock_move m ON m.picking_id=l.picking_id WHERE l.order_id=$1",
                    &[&order],
                )
                .await
                .unwrap()
                .iter()
                .map(|row| row.get(0))
                .collect();
            let lines = tx
                .query(
                    "SELECT count(*) FROM sale_order_line WHERE order_id=$1",
                    &[&order],
                )
                .await
                .unwrap()[0]
                .get(0);
            (demand, lines)
        };
        add(orders[0]).await.unwrap();
        assert_eq!(sent(orders[0]).await, (vec![Decimal::from(2)], 2));

        let mut tx = erp_testkit::begin_audited_fixture(&sale.installed, SUPERUSER_ID)
            .await
            .unwrap();
        tx.env()
            .with_company(sale.company)
            .unwrap()
            .records("stock.warehouse")
            .unwrap()
            .create(
                &mut tx,
                vec![
                    RawVals::new()
                        .set_cell("name", Cell::Str("Second warehouse".into()))
                        .set_cell("code", Cell::Str("WH2".into()))
                        .set_cell("company_id", Cell::Id(sale.company)),
                ],
            )
            .await
            .unwrap();
        tx.commit().await.unwrap();
        drop(tx);
        refused(
            add(orders[1]).await,
            ErrorKind::UserError,
            "Create a new quotation for these goods and choose its warehouse.",
        );
        assert_eq!(sent(orders[1]).await, (vec![], 1));
        // The first order goes on from the warehouse that already delivers it.
        add(orders[0]).await.unwrap();
        assert_eq!(sent(orders[0]).await, (vec![Decimal::from(2); 2], 3));
        sale.finish().await;
    });
}

#[test]
fn a_discount_goes_with_the_goods_that_were_sent_and_kept() {
    use crate::discounts::{amount, bill, nothing_to_bill};
    run(async {
        let sale = Sale::confirmed("ship_only").await;
        let mut tx = erp_testkit::begin_audited_fixture(&sale.installed, SUPERUSER_ID)
            .await
            .unwrap();
        let env = tx.env().with_company(sale.company).unwrap();
        crate::lines::invoice_chart(&mut tx, &env, sale.company).await;
        let accounting = xmlid(&mut tx, "account", "group_account_user").await;
        let user = sale.record(&tx, "res.users", sale.salesperson.get());
        let role = RawVals::new().set_commands("group_ids", [Command::link(id(accounting))]);
        write(&mut tx, &user, role).await.unwrap();
        let unit = xmlid(&mut tx, "uom", "product_uom_unit").await;
        let goods = sale.record(&tx, "product.product", sale.goods);
        let policy = RawVals::new().set_cell("invoice_policy", Cell::Str("delivery".into()));
        write(&mut tx, &goods, policy).await.unwrap();
        tx.commit().await.unwrap();
        drop(tx);

        let mut tx = sale.sales().await;
        let order = sale.record(&tx, "sale.order", sale.order);
        let priced = |quantity: i64, price: i64| {
            RawVals::new()
                .set_cell("product_uom_qty", units(quantity))
                .set_cell("price_unit", units(price))
                .set_commands("tax_ids", [Command::clear()])
        };
        let vals = RawVals::new().set_commands(
            "order_line",
            [
                Command::update(id(sale.line), priced(4, 100)),
                Command::create(
                    priced(1, -40)
                        .set_cell("name", Cell::Str("Rebate".into()))
                        .set_cell("product_uom_id", Cell::Id(unit)),
                ),
            ],
        );
        write(&mut tx, &order, vals).await.unwrap();
        tx.commit().await.unwrap();
        drop(tx);

        // Three of four pieces go out and the customer does not wait for the last one.
        sale.stock(sale.goods, 3).await;
        let sent = sale.deliveries().await[0];
        sale.ship(sent).await;
        let mut tx = sale.inventory().await;
        let rest: i64 = tx
            .query(
                "SELECT id FROM stock_picking WHERE backorder_id=$1",
                &[&sent],
            )
            .await
            .unwrap()[0]
            .get(0);
        let rest = sale.record(&tx, "stock.picking", rest);
        act(&mut tx, &rest, "action_cancel").await.unwrap();
        tx.commit().await.unwrap();
        drop(tx);

        for (returned, kind, untaxed) in [(0, "out_invoice", 270), (2, "out_refund", 180)] {
            if returned > 0 {
                sale.take_back(sent, returned).await;
            }
            let mut tx = sale.sales().await;
            let order = sale.record(&tx, "sale.order", sale.order);
            assert_eq!(text(&mut tx, &order, "invoice_status").await, "to invoice");
            let document = bill(&mut tx, &order).await;
            assert_eq!(text(&mut tx, &document, "move_type").await, kind);
            assert_eq!(
                amount(&mut tx, &document, "amount_untaxed").await,
                Decimal::from(untaxed)
            );
            // the part of the pieces that did not go out, or came back, stays off for good
            assert_eq!(text(&mut tx, &order, "invoice_status").await, "invoiced");
            nothing_to_bill(&mut tx, &order).await;
            tx.commit().await.unwrap();
            drop(tx);

            if returned == 0 {
                // A replacement leaves both the invoiced goods and their discount unchanged.
                let back = sale.take_back(sent, 1).await;
                let replacement = sale.reverse(back, "action_exchange").await;
                sale.ship(replacement).await;
                let mut tx = sale.sales().await;
                let order = sale.record(&tx, "sale.order", sale.order);
                assert_eq!(text(&mut tx, &order, "invoice_status").await, "invoiced");
                nothing_to_bill(&mut tx, &order).await;
            }
        }
        sale.finish().await;
    });
}

#[test]
fn credited_ordered_goods_stay_off_the_next_invoice_until_replaced() {
    use crate::discounts::{bill, nothing_to_bill};
    run(async {
        let sale = Sale::confirmed("ship_only").await;
        let mut tx = erp_testkit::begin_audited_fixture(&sale.installed, SUPERUSER_ID)
            .await
            .unwrap();
        let env = tx.env().with_company(sale.company).unwrap();
        crate::lines::invoice_chart(&mut tx, &env, sale.company).await;
        let line = env
            .records("sale.order.line")
            .unwrap()
            .browse([sale.line])
            .unwrap();
        write(
            &mut tx,
            &line,
            RawVals::new()
                .set_cell("price_unit", units(100))
                .set_commands("tax_ids", [Command::clear()]),
        )
        .await
        .unwrap();
        tx.commit().await.unwrap();
        drop(tx);
        sale.stock(sale.goods, 3).await;
        let sent = sale.deliveries().await[0];
        sale.ship(sent).await;

        let mut tx = sale.installed.begin(SUPERUSER_ID).await.unwrap();
        let env = tx.env().with_company(sale.company).unwrap();
        let order = env
            .records("sale.order")
            .unwrap()
            .browse([sale.order])
            .unwrap();
        let invoice = bill(&mut tx, &order).await;
        act(&mut tx, &invoice, "action_post").await.unwrap();
        tx.commit().await.unwrap();
        drop(tx);

        let back = sale.take_back(sent, 1).await;
        let mut tx = sale.installed.begin(SUPERUSER_ID).await.unwrap();
        let env = tx.env().with_company(sale.company).unwrap();
        let order = env
            .records("sale.order")
            .unwrap()
            .browse([sale.order])
            .unwrap();
        let line = env
            .records("sale.order.line")
            .unwrap()
            .browse([sale.line])
            .unwrap();
        assert_eq!(line.cell(&mut tx, "qty_delivered").await.unwrap(), units(2));
        assert_eq!(line.cell(&mut tx, "qty_invoiced").await.unwrap(), units(3));
        nothing_to_bill(&mut tx, &order).await;
        let wizard = env
            .records("account.move.reversal")
            .unwrap()
            .create(
                &mut tx,
                vec![
                    RawVals::new()
                        .set_cell("move_id", Cell::Id(invoice.ids()[0]))
                        .set_cell("refund_method", Cell::Str("refund".into()))
                        .set_cell("reason", Cell::Str("Returned one".into())),
                ],
            )
            .await
            .unwrap();
        let Value::Json(action) = wizard
            .call::<(), Value>(&mut tx, "reverse_moves", ())
            .await
            .unwrap()
        else {
            panic!("credit action")
        };
        let credit = env
            .records("account.move")
            .unwrap()
            .browse([action["res_id"].as_i64().unwrap()])
            .unwrap();
        let item = credit.related(&mut tx, "invoice_line_ids").await.unwrap();
        write(
            &mut tx,
            &item,
            RawVals::new().set_cell("quantity", units(1)),
        )
        .await
        .unwrap();
        for posted in [false, true] {
            if posted {
                act(&mut tx, &credit, "action_post").await.unwrap();
            }
            assert_eq!(line.cell(&mut tx, "qty_invoiced").await.unwrap(), units(2));
            assert_eq!(
                line.cell(&mut tx, "qty_to_invoice").await.unwrap(),
                units(0)
            );
            assert_eq!(text(&mut tx, &order, "invoice_status").await, "invoiced");
            nothing_to_bill(&mut tx, &order).await;
        }
        tx.commit().await.unwrap();
        drop(tx);

        let replacement = sale.reverse(back, "action_exchange").await;
        sale.ship(replacement).await;
        let mut tx = sale.sales().await;
        let line = sale.record(&tx, "sale.order.line", sale.line);
        assert_eq!(
            line.cell(&mut tx, "qty_to_invoice").await.unwrap(),
            units(1)
        );
        drop(tx);
        sale.finish().await;
    });
}
