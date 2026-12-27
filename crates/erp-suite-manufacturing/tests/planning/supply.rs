// SPDX-License-Identifier: MIT OR Apache-2.0
//! What a plan proposes over several weeks, and the documents that planners approve and withdraw.
use super::*;
use erp_fields::Decimal;
use erp_orm::Orm;

struct Shop {
    _db: erp_testkit::TestDb,
    orm: Orm,
    company: i64,
    admin: i64,
    /// Has the Manufacturing Planner group only.
    planner: i64,
    warehouse: i64,
    vendor: i64,
    bought: i64,
    made: i64,
    monday: Date,
}

async fn shop() -> Shop {
    let (db, initial) = installed(&["mrp_planning"], false).await;
    let mut tx = erp_testkit::begin_audited_fixture(&initial, SUPERUSER_ID)
        .await
        .unwrap();
    let company = xid(&mut tx, "base", "main_company").await;
    let admin = ensure_admin(&mut tx, company).await;
    let group = xid(&mut tx, "mrp", "group_mrp_planner").await;
    let planner = reviews::staff(&mut tx, company, group, "planner").await;
    let warehouse = tx
        .query(
            "SELECT id FROM stock_warehouse WHERE company_id=$1 AND active ORDER BY id LIMIT 1",
            &[&company],
        )
        .await
        .unwrap()[0]
        .get::<_, i64>(0);
    let mut products = vec![];
    for name in ["Board", "Table"] {
        products.push(
            create(
                &mut tx,
                "product.product",
                RawVals::new()
                    .set_cell("name", Cell::Str(name.into()))
                    .set_cell("type", Cell::Str("consu".into()))
                    .set_cell("is_storable", Cell::Bool(true)),
            )
            .await
            .int()
            .unwrap(),
        );
    }
    let vendor = create(
        &mut tx,
        "res.partner",
        RawVals::new().set_cell("name", Cell::Str("Timber vendor".into())),
    )
    .await
    .int()
    .unwrap();
    // The planned warehouse receives in two steps and is not the only one of the company.
    let env = tx.env().with_company(company).unwrap();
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
            RawVals::new().set_cell("reception_steps", Cell::Str("two_steps".into())),
        )
        .await
        .unwrap();
    create(
        &mut tx,
        "stock.warehouse",
        RawVals::new()
            .set_cell("name", Cell::Str("Surabaya".into()))
            .set_cell("code", Cell::Str("SUB".into()))
            .set_cell("company_id", Cell::Id(company)),
    )
    .await;
    let monday = tx
        .query(
            "SELECT date_trunc('week', CURRENT_TIMESTAMP AT TIME ZONE coalesce(nullif(tz,''),'UTC'))::date
             FROM res_company WHERE id=$1",
            &[&company],
        )
        .await
        .unwrap()[0]
        .get::<_, Date>(0);
    tx.commit().await.unwrap();
    let orm = policy_orm(&db, &initial).await;
    Shop {
        _db: db,
        orm,
        company,
        admin,
        planner,
        warehouse,
        vendor,
        bought: products[0],
        made: products[1],
        monday,
    }
}

impl Shop {
    async fn begin(&self, user: i64) -> Transaction {
        self.orm.begin(UserId::new(user).unwrap()).await.unwrap()
    }
    fn week(&self, offset: i32) -> Date {
        Date::from_days(self.monday.days() + 7 * offset)
    }
    /// A plan that started three weeks ago.
    async fn plan(&self, tx: &mut Transaction) -> Records {
        create(
            tx,
            "mrp.plan",
            RawVals::new()
                .set_cell("name", Cell::Str("Rolling plan".into()))
                .set_cell("warehouse_id", Cell::Id(self.warehouse))
                .set_cell("date_from", Cell::Date(self.week(-3)))
                .set_cell("date_to", Cell::Date(self.week(4))),
        )
        .await
    }
    async fn rule(&self, tx: &mut Transaction, product: i64, sourcing: &str, lot: i32) -> Records {
        create(
            tx,
            "mrp.supply.rule",
            RawVals::new()
                .set_cell("warehouse_id", Cell::Id(self.warehouse))
                .set_cell("product_id", Cell::Id(product))
                .set_cell("sourcing", Cell::Str(sourcing.into()))
                .set_cell(
                    "vendor_id",
                    if sourcing == "buy" {
                        Cell::Id(self.vendor)
                    } else {
                        Cell::Null
                    },
                )
                .set_cell("lot_multiple", Cell::Decimal(lot.into())),
        )
        .await
    }
    /// A published recipe for `base` tables that takes `boards` boards.
    async fn recipe(&self, tx: &mut Transaction, from: Date, base: i32, boards: i32) -> i64 {
        let bom = create(
            tx,
            "mrp.bom",
            RawVals::new()
                .set_cell("name", Cell::Str("Table".into()))
                .set_cell("company_id", Cell::Id(self.company))
                .set_cell("product_id", Cell::Id(self.made))
                .set_cell("revision", Cell::Str("1".into()))
                .set_cell("quantity", Cell::Decimal(base.into()))
                .set_cell("effective_from", Cell::Date(from)),
        )
        .await;
        let id = bom.int().unwrap();
        for (product, role, quantity) in [
            (self.bought, "component", boards),
            (self.made, "primary", base),
        ] {
            create(
                tx,
                "mrp.bom.line",
                RawVals::new()
                    .set_cell("bom_id", Cell::Id(id))
                    .set_cell("product_id", Cell::Id(product))
                    .set_cell("role", Cell::Str(role.into()))
                    .set_cell("quantity", Cell::Decimal(quantity.into())),
            )
            .await;
        }
        bom.call::<(), ()>(tx, "action_publish", ()).await.unwrap();
        id
    }
    async fn forecast(
        &self,
        tx: &mut Transaction,
        product: i64,
        week: i32,
        quantity: i32,
    ) -> Records {
        create(
            tx,
            "mrp.forecast",
            RawVals::new()
                .set_cell("warehouse_id", Cell::Id(self.warehouse))
                .set_cell("product_id", Cell::Id(product))
                .set_cell("period_start", Cell::Date(self.week(week)))
                .set_cell("quantity", Cell::Decimal(quantity.into())),
        )
        .await
    }
}

/// Calculate requirements and list the open proposals: id, product, quantity and demand source.
async fn requirements(tx: &mut Transaction, plan: &Records) -> Vec<(i64, i64, Decimal, i64)> {
    action(plan, tx, "action_plan").await;
    tx.query(
        "SELECT id,product_id,quantity,source_record FROM mrp_supply_proposal
         WHERE plan_id=$1 AND state='proposed' ORDER BY product_id,id",
        &[&plan.int().unwrap()],
    )
    .await
    .unwrap()
    .iter()
    .map(|r| (r.get(0), r.get(1), r.get(2), r.get(3)))
    .collect()
}

fn proposal(tx: &Transaction, id: i64) -> Records {
    tx.env()
        .records("mrp.supply.proposal")
        .unwrap()
        .browse([id])
        .unwrap()
}

#[test]
fn a_running_plan_buys_once_for_its_own_warehouse_and_only_for_open_weeks() {
    run(|| async {
        let shop = shop().await;
        let mut tx = shop.begin(shop.admin).await;
        let plan = shop.plan(&mut tx).await;
        let rule = shop.rule(&mut tx, shop.bought, "buy", 5).await;
        // Ten were expected three weeks ago and nothing was sold: no demand is left of that week.
        shop.forecast(&mut tx, shop.bought, -3, 10).await;
        assert_eq!(requirements(&mut tx, &plan).await, []);
        let current = shop.forecast(&mut tx, shop.bought, 0, 7).await;
        let source = current.int().unwrap();
        let open = requirements(&mut tx, &plan).await;
        assert_eq!(open.len(), 1, "{open:?}");
        assert_eq!(
            (open[0].1, open[0].2, open[0].3),
            (shop.bought, 10.into(), source)
        );

        let accepted = proposal(&tx, open[0].0);
        for _ in 0..2 {
            action(&accepted, &mut tx, "action_approve").await;
        }
        let orders = tx
            .query("SELECT id,warehouse_id FROM purchase_order", &[])
            .await
            .unwrap();
        assert_eq!(orders.len(), 1);
        assert_eq!(orders[0].get::<_, Option<i64>>(1), Some(shop.warehouse));
        let purchase = accepted.related(&mut tx, "purchase_id").await.unwrap();
        // Goods that the buyer sends to another warehouse are no supply for this plan.
        let other: i64 = tx
            .query(
                "SELECT id FROM stock_warehouse WHERE company_id=$1 AND active AND id<>$2",
                &[&shop.company, &shop.warehouse],
            )
            .await
            .unwrap()[0]
            .get(0);
        for (warehouse, missing) in [(other, 1), (shop.warehouse, 0)] {
            purchase
                .write(
                    &mut tx,
                    RawVals::new().set_cell("warehouse_id", Cell::Id(warehouse)),
                )
                .await
                .unwrap();
            assert_eq!(requirements(&mut tx, &plan).await.len(), missing);
        }
        tx.commit().await.unwrap();

        // A planner without purchase rights plans with the quotation but cannot open it.
        let mut tx = shop.begin(shop.planner).await;
        let plan = plan.with_env(tx.env());
        assert_eq!(requirements(&mut tx, &plan).await, []);
        let week = current.with_env(tx.env());
        for (field, expected) in [
            ("demand_qty", 7),
            ("replenishment_qty", 10),
            ("projected_qty", 3),
        ] {
            assert_eq!(
                week.cell(&mut tx, field).await.unwrap(),
                Cell::Decimal(expected.into()),
                "{field}"
            );
        }
        let hidden = purchase.with_env(tx.env());
        assert!(
            hidden
                .check_access(&mut tx, erp_sdk::Operation::Read)
                .await
                .is_err()
        );
        tx.rollback().await.unwrap();

        let mut tx = shop.begin(shop.admin).await;
        let plan = plan.with_env(tx.env());
        let purchase = purchase.with_env(tx.env());
        purchase
            .call::<(), ()>(&mut tx, "button_confirm", ())
            .await
            .unwrap();
        // The goods arrive in the input location and are stored from there: one receipt of ten.
        assert_eq!(requirements(&mut tx, &plan).await, []);
        // Ten cover the demand of seven, but not a buffer of five as well.
        let rule = rule.with_env(tx.env());
        for (safety, expected) in [(5, vec![Decimal::from(5)]), (3, vec![])] {
            rule.write(
                &mut tx,
                RawVals::new().set_cell("safety_stock", Cell::Decimal(safety.into())),
            )
            .await
            .unwrap();
            let open = requirements(&mut tx, &plan).await;
            let quantities: Vec<_> = open.iter().map(|p| p.2).collect();
            assert_eq!(quantities, expected, "safety stock {safety}");
        }
        rule.write(
            &mut tx,
            RawVals::new().set_cell("safety_stock", Cell::Decimal((-1).into())),
        )
        .await
        .unwrap();
        let refused = tx.flush().await.unwrap_err();
        assert!(refused.to_string().contains("safety stock"), "{refused}");
    });
}

#[test]
fn a_planner_withdraws_a_draft_order_and_the_plan_forgets_it() {
    run(|| async {
        let shop = shop().await;
        let mut tx = shop.begin(shop.planner).await;
        let plan = shop.plan(&mut tx).await;
        shop.rule(&mut tx, shop.made, "make", 1).await;
        shop.rule(&mut tx, shop.bought, "buy", 1).await;
        shop.recipe(&mut tx, shop.week(-4), 1, 4).await;
        let forecast = shop.forecast(&mut tx, shop.made, 1, 100).await;
        let source = forecast.int().unwrap();
        let expected = [
            (shop.bought, Decimal::from(400), source),
            (shop.made, Decimal::from(100), source),
        ];
        let shown = |open: &[(i64, i64, Decimal, i64)]| {
            open.iter().map(|p| (p.1, p.2, p.3)).collect::<Vec<_>>()
        };
        let open = requirements(&mut tx, &plan).await;
        assert_eq!(shown(&open), expected);
        let accepted = proposal(&tx, open[1].0);
        action(&accepted, &mut tx, "action_approve").await;
        let order = accepted.related(&mut tx, "production_id").await.unwrap();
        // The draft is supply, and its boards are still missing.
        assert_eq!(
            shown(&requirements(&mut tx, &plan).await),
            [(shop.bought, 400.into(), source)]
        );
        tx.commit().await.unwrap();

        let mut tx = shop.begin(shop.planner).await;
        let plan = plan.with_env(tx.env());
        let order = order.with_env(tx.env());
        order.unlink(&mut tx).await.unwrap();
        assert!(
            tx.query(
                "SELECT 1 FROM mrp_supply_proposal WHERE state='approved'",
                &[]
            )
            .await
            .unwrap()
            .is_empty()
        );
        // The same demand is planned again, once.
        assert_eq!(shown(&requirements(&mut tx, &plan).await), expected);
        // Without the demand nothing of the order is left, its boards included.
        forecast
            .with_env(tx.env())
            .write(
                &mut tx,
                RawVals::new().set_cell("quantity", Cell::Decimal(Decimal::ZERO)),
            )
            .await
            .unwrap();
        assert_eq!(requirements(&mut tx, &plan).await, []);
    });
}

#[test]
fn a_cancelled_order_is_no_supply_and_its_demand_is_planned_again() {
    run(|| async {
        let shop = shop().await;
        let mut tx = shop.begin(shop.admin).await;
        let plan = shop.plan(&mut tx).await;
        shop.rule(&mut tx, shop.made, "make", 1).await;
        shop.rule(&mut tx, shop.bought, "buy", 1).await;
        let bom = create(
            &mut tx,
            "mrp.bom",
            RawVals::new()
                .set_cell("name", Cell::Str("Table".into()))
                .set_cell("company_id", Cell::Id(shop.company))
                .set_cell("product_id", Cell::Id(shop.made))
                .set_cell("revision", Cell::Str("1".into()))
                .set_cell(
                    "effective_from",
                    Cell::Date(Date::from_ymd(2024, 1, 1).unwrap()),
                ),
        )
        .await;
        for (product, role, quantity) in [(shop.bought, "component", 4), (shop.made, "primary", 1)]
        {
            create(
                &mut tx,
                "mrp.bom.line",
                RawVals::new()
                    .set_cell("bom_id", Cell::Id(bom.int().unwrap()))
                    .set_cell("product_id", Cell::Id(product))
                    .set_cell("role", Cell::Str(role.into()))
                    .set_cell("quantity", Cell::Decimal(quantity.into())),
            )
            .await;
        }
        bom.call::<(), ()>(&mut tx, "action_publish", ())
            .await
            .unwrap();
        shop.forecast(&mut tx, shop.made, 1, 1000).await;
        let quantities =
            |open: &[(i64, i64, Decimal, i64)]| open.iter().map(|p| (p.1, p.2)).collect::<Vec<_>>();
        let expected = [
            (shop.bought, Decimal::from(4000)),
            (shop.made, Decimal::from(1000)),
        ];
        let open = requirements(&mut tx, &plan).await;
        assert_eq!(quantities(&open), expected);
        let accepted = proposal(&tx, open[1].0);
        action(&accepted, &mut tx, "action_approve").await;
        let order = accepted.related(&mut tx, "production_id").await.unwrap();
        order
            .call::<(), ()>(&mut tx, "action_release", ())
            .await
            .unwrap();
        assert_eq!(
            quantities(&requirements(&mut tx, &plan).await),
            [(shop.bought, 4000.into())]
        );
        order
            .call::<_, ()>(&mut tx, "action_cancel", ("Wrong week".to_owned(),))
            .await
            .unwrap();
        // Neither its output nor its boards count any more, and the demand comes back once.
        assert_eq!(quantities(&requirements(&mut tx, &plan).await), expected);
        assert_eq!(quantities(&requirements(&mut tx, &plan).await), expected);
    });
}

#[test]
fn a_late_order_starts_today_with_the_recipe_that_was_published_today() {
    run(|| async {
        let shop = shop().await;
        let mut tx = shop.begin(shop.planner).await;
        let today: Date = tx
            .query(
                "SELECT (CURRENT_TIMESTAMP AT TIME ZONE coalesce(nullif(tz,''),'UTC'))::date FROM res_company WHERE id=$1",
                &[&shop.company],
            )
            .await
            .unwrap()[0]
            .get(0);
        let plan = shop.plan(&mut tx).await;
        for (product, sourcing) in [(shop.made, "make"), (shop.bought, "buy")] {
            shop.rule(&mut tx, product, sourcing, 1)
                .await
                .write(&mut tx, RawVals::new().set_cell("lead_days", Cell::Int(30)))
                .await
                .unwrap();
        }
        shop.recipe(&mut tx, today, 1, 4).await;
        let source = shop
            .forecast(&mut tx, shop.made, 0, 10)
            .await
            .int()
            .unwrap();
        let open = requirements(&mut tx, &plan).await;
        assert_eq!(
            open.iter().map(|p| (p.1, p.2, p.3)).collect::<Vec<_>>(),
            [
                (shop.bought, 40.into(), source),
                (shop.made, 10.into(), source)
            ]
        );
        for (id, ..) in &open {
            let suggested = proposal(&tx, *id);
            for field in ["start_date", "need_date"] {
                assert_eq!(
                    suggested.cell(&mut tx, field).await.unwrap(),
                    Cell::Date(today),
                    "{field}"
                );
            }
        }

        // The planner approves on the day after the calculation: the order still starts today.
        tx.execute(
            "UPDATE mrp_supply_proposal SET need_date=need_date-1,start_date=start_date-1",
            &[],
        )
        .await
        .unwrap();
        tx.commit().await.unwrap();
        let mut tx = shop.begin(shop.planner).await;
        let plan = plan.with_env(tx.env());
        let accepted = proposal(&tx, open[1].0);
        action(&accepted, &mut tx, "action_approve").await;
        for field in ["start_date", "need_date"] {
            assert_eq!(
                accepted.cell(&mut tx, field).await.unwrap(),
                Cell::Date(today),
                "{field}"
            );
        }
        // The overdue demand is covered by the draft and by the released order, and never made twice.
        let order = accepted.related(&mut tx, "production_id").await.unwrap();
        for release in [false, true] {
            if release {
                order
                    .call::<(), ()>(&mut tx, "action_release", ())
                    .await
                    .unwrap();
            }
            let left = requirements(&mut tx, &plan).await;
            assert_eq!(
                left.iter().map(|p| (p.1, p.2)).collect::<Vec<_>>(),
                [(shop.bought, 40.into())],
                "released: {release}"
            );
        }
    });
}

#[test]
fn planning_needs_the_quantity_that_a_released_order_keeps() {
    run(|| async {
        let shop = shop().await;
        let mut tx = erp_testkit::begin_audited_fixture(&shop.orm, SUPERUSER_ID)
            .await
            .unwrap();
        let bin: i64 = tx
            .query(
                "SELECT lot_stock_id FROM stock_warehouse WHERE id=$1",
                &[&shop.warehouse],
            )
            .await
            .unwrap()[0]
            .get(0);
        // One board makes three tables, so ten tables take 3.33 boards.
        erp_addon_stock::apply_quant_changes(
            &mut tx,
            &[erp_addon_stock::QuantChange::new(
                erp_addon_stock::QuantKey::new(shop.company, shop.bought, bin),
                Decimal::new(333, 2),
                Decimal::ZERO,
            )],
        )
        .await
        .unwrap();
        tx.commit().await.unwrap();

        let mut tx = shop.begin(shop.planner).await;
        let plan = shop.plan(&mut tx).await;
        shop.rule(&mut tx, shop.made, "make", 1).await;
        shop.rule(&mut tx, shop.bought, "buy", 1000).await;
        shop.recipe(&mut tx, shop.week(-4), 3, 1).await;
        shop.forecast(&mut tx, shop.made, 1, 10).await;
        let open = requirements(&mut tx, &plan).await;
        assert_eq!(
            open.iter().map(|p| (p.1, p.2)).collect::<Vec<_>>(),
            [(shop.made, 10.into())]
        );
        let accepted = proposal(&tx, open[0].0);
        action(&accepted, &mut tx, "action_approve").await;
        assert_eq!(requirements(&mut tx, &plan).await, []);
        let order = accepted.related(&mut tx, "production_id").await.unwrap();
        order
            .call::<(), ()>(&mut tx, "action_release", ())
            .await
            .unwrap();
        assert_eq!(
            order.cell(&mut tx, "availability").await.unwrap(),
            Cell::Str("Available".into())
        );
        assert_eq!(requirements(&mut tx, &plan).await, []);
    });
}
