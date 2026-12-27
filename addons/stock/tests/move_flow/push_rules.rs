// SPDX-License-Identifier: MIT OR Apache-2.0
//! A push rule moves on the goods its route is meant for, and no others.
use super::*;

struct Site {
    f: Fixture,
    chairs: i64,
    cold: i64,
    internal: i64,
}

async fn site() -> Site {
    let f = fixture().await;
    let mut tx = f.h.begin().await.unwrap();
    feature_groups::enable(&mut tx, "group_adv_location").await;
    let chairs = product(&mut tx, f.company, "Chairs", true).await;
    let cold = location(&mut tx, "Cold room", "internal").await;
    let internal = create(
        &mut tx,
        "stock.picking.type",
        RawVals::new()
            .set_cell("name", text("Internal moves"))
            .set_cell("code", text("internal"))
            .set_cell("sequence_code", text("INT"))
            .set_cell("company_id", Cell::Id(f.company))
            .set_cell("default_location_src_id", Cell::Id(f.l))
            .set_cell("default_location_dest_id", Cell::Id(cold)),
    )
    .await;
    tx.commit().await.unwrap();
    Site {
        f,
        chairs,
        cold,
        internal,
    }
}

impl Site {
    /// A route with one push rule from `source` to the cold room.
    fn rule(&self, route: i64, source: i64) -> RawVals {
        RawVals::new()
            .set_cell("name", text("To the cold room"))
            .set_cell("action", text("push"))
            .set_cell("location_src_id", Cell::Id(source))
            .set_cell("location_dest_id", Cell::Id(self.cold))
            .set_cell("picking_type_id", Cell::Id(self.internal))
            .set_cell("route_id", Cell::Id(route))
            .set_cell("company_id", Cell::Id(self.f.company))
    }

    /// Receive 5 of P and 3 chairs at `place`; the products and dates of the transfers that follow.
    async fn receive(&self, tx: &mut Transaction, place: i64) -> Vec<(i64, i64, DateTime)> {
        let f = &self.f;
        let receipt = f.picking(tx, f.receipt_type, f.vendor, place).await;
        for (product, qty) in [(f.p, "5"), (self.chairs, "3")] {
            f.move_in(tx, Some(receipt), product, f.vendor, place, qty)
                .await;
        }
        f.confirm(tx, receipt).await;
        f.validate(tx, receipt).await.unwrap();
        tx.query(
            "SELECT next.product_id, next.location_dest_id, next.date FROM stock_move m \
             JOIN stock_move_move_rel r ON r.move_orig_id = m.id \
             JOIN stock_move next ON next.id = r.move_dest_id \
             JOIN stock_picking p ON p.id = next.picking_id AND p.scheduled_date = next.date \
             WHERE m.picking_id = $1 AND next.state = 'confirmed' ORDER BY next.product_id",
            &[&receipt],
        )
        .await
        .unwrap()
        .iter()
        .map(|row| (row.get(0), row.get(1), row.get(2)))
        .collect()
    }

    async fn assign(&self, tx: &mut Transaction, route: i64, field: &'static str, ids: Vec<i64>) {
        let ids = ids
            .into_iter()
            .map(|id| RecId::from_real(id).unwrap())
            .collect();
        self.f
            .env(tx)
            .records("stock.route")
            .unwrap()
            .browse([route])
            .unwrap()
            .write(
                tx,
                RawVals::new().set_commands(field, vec![Command::Set(ids)]),
            )
            .await
            .unwrap();
    }
}

async fn template(tx: &mut Transaction, product: i64) -> i64 {
    tx.query(
        "SELECT product_tmpl_id FROM product_product WHERE id = $1",
        &[&product],
    )
    .await
    .unwrap()[0]
        .get(0)
}

#[tokio::test]
async fn a_push_rule_follows_the_assignments_of_its_route() {
    let s = site().await;
    let mut tx = s.f.h.begin().await.unwrap();
    let route = create(
        &mut tx,
        "stock.route",
        RawVals::new().set_cell("name", text("Cold chain")),
    )
    .await;
    create(
        &mut tx,
        "stock.rule",
        s.rule(route, s.f.l).set_cell("delay", Cell::Int(2)),
    )
    .await;
    let products = |rows: &[(i64, i64, DateTime)]| rows.iter().map(|r| r.0).collect::<Vec<_>>();

    // assigned to nothing: every product
    let mut all = vec![s.f.p, s.chairs];
    all.sort_unstable();
    let rows = s.receive(&mut tx, s.f.l).await;
    assert_eq!(products(&rows), all);
    let days = (rows[0].2.micros() - DateTime::now().micros()) as f64 / 86_400_000_000.0;
    assert!((days - 2.0).abs() < 0.1, "due in {days} days");
    tx.commit().await.unwrap();
    drop(tx);

    // assigned to one product
    let mut tx = s.f.h.begin().await.unwrap();
    let milk = template(&mut tx, s.f.p).await;
    s.assign(&mut tx, route, "product_ids", vec![milk]).await;
    let rows = s.receive(&mut tx, s.f.l).await;
    assert_eq!(products(&rows), vec![s.f.p]);
    assert_eq!(rows[0].1, s.cold);
    tx.commit().await.unwrap();
    drop(tx);

    // assigned to the parent of a product's category
    let mut tx = s.f.h.begin().await.unwrap();
    s.assign(&mut tx, route, "product_ids", vec![]).await;
    let furniture = create(
        &mut tx,
        "product.category",
        RawVals::new().set_cell("name", text("Furniture")),
    )
    .await;
    let seats = create(
        &mut tx,
        "product.category",
        RawVals::new()
            .set_cell("name", text("Seats"))
            .set_cell("parent_id", Cell::Id(furniture)),
    )
    .await;
    let chairs = template(&mut tx, s.chairs).await;
    s.f.env(&tx)
        .records("product.template")
        .unwrap()
        .browse([chairs])
        .unwrap()
        .write(
            &mut tx,
            RawVals::new().set_cell("categ_id", Cell::Id(seats)),
        )
        .await
        .unwrap();
    s.assign(&mut tx, route, "categ_ids", vec![furniture]).await;
    assert_eq!(products(&s.receive(&mut tx, s.f.l).await), vec![s.chairs]);
}

#[tokio::test]
async fn a_warehouse_route_pushes_only_what_arrives_there() {
    let s = site().await;
    let mut tx = s.f.h.begin().await.unwrap();
    let root = location(&mut tx, "North", "view").await;
    let north = create(
        &mut tx,
        "stock.location",
        RawVals::new()
            .set_cell("name", text("North stock"))
            .set_cell("usage", text("internal"))
            .set_cell("company_id", Cell::Id(s.f.company))
            .set_cell("location_id", Cell::Id(root)),
    )
    .await;
    let warehouse = create(
        &mut tx,
        "stock.warehouse",
        RawVals::new()
            .set_cell("name", text("North"))
            .set_cell("code", text("NO"))
            .set_cell("company_id", Cell::Id(s.f.company))
            .set_cell("lot_stock_id", Cell::Id(north))
            .set_cell("view_location_id", Cell::Id(root))
            .set_cell("int_type_id", Cell::Id(s.internal)),
    )
    .await;
    let route = create(
        &mut tx,
        "stock.route",
        RawVals::new()
            .set_cell("name", text("North cooling"))
            .set_cell("company_id", Cell::Id(s.f.company)),
    )
    .await;
    s.assign(&mut tx, route, "warehouse_ids", vec![warehouse])
        .await;
    for source in [north, s.f.l] {
        create(&mut tx, "stock.rule", s.rule(route, source)).await;
    }
    assert_eq!(s.receive(&mut tx, north).await.len(), 2);
    tx.commit().await.unwrap();
    drop(tx);
    let mut tx = s.f.h.begin().await.unwrap();
    assert_eq!(s.receive(&mut tx, s.f.l).await, vec![]);

    // options no transfer reads are refused instead of ignored
    for (field, value, needle) in [
        (
            "push_domain",
            "[('product_id', '=', 1)]",
            "assign the route",
        ),
        ("auto", "transparent", "always creates a transfer"),
    ] {
        let rules = s.f.env(&tx).records("stock.rule").unwrap();
        let vals = s.rule(route, s.f.l).set_cell(field, text(value));
        let error = tx
            .savepoint(async |tx| rules.create(tx, vec![vals]).await)
            .await
            .unwrap_err();
        user_error(&error, needle);
    }
    tx.rollback().await.unwrap();
    drop(tx);

    // a rule that was saved with them earlier can still be duplicated, without them
    let mut tx = s.f.h.begin().await.unwrap();
    let old = create(&mut tx, "stock.rule", s.rule(route, s.f.l)).await;
    tx.flush().await.unwrap();
    tx.execute(
        "UPDATE stock_rule SET auto = 'transparent', push_domain = '[]' WHERE id = $1",
        &[&old],
    )
    .await
    .unwrap();
    tx.invalidate_model("stock.rule", None).await.unwrap();
    let copy =
        s.f.env(&tx)
            .records("stock.rule")
            .unwrap()
            .browse([old])
            .unwrap()
            .copy(&mut tx, None)
            .await
            .unwrap();
    assert_eq!(copy.cell(&mut tx, "auto").await.unwrap(), text("manual"));
    assert_eq!(copy.cell(&mut tx, "push_domain").await.unwrap(), Cell::Null);
}
