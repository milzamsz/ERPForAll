// SPDX-License-Identifier: MIT OR Apache-2.0
//! Work center schedules of real order quantities, held-up operations and effectiveness.
use super::*;
use erp_fields::Decimal;
use erp_orm::Orm;

const DAY: i64 = 1440;

struct Floor {
    _db: erp_testkit::TestDb,
    orm: Orm,
    company: i64,
    admin: i64,
    warehouse: i64,
    input: i64,
    outputs: Vec<i64>,
    /// Start of the first shift, on a day in the future.
    start: DateTime,
}

async fn floor() -> Floor {
    let (db, initial) = installed(&["mrp_planning"], false).await;
    let mut tx = erp_testkit::begin_audited_fixture(&initial, SUPERUSER_ID)
        .await
        .unwrap();
    let company = xid(&mut tx, "base", "main_company").await;
    let admin = ensure_admin(&mut tx, company).await;
    let ware = tx
        .query(
            "SELECT id,lot_stock_id FROM stock_warehouse WHERE company_id=$1 AND active ORDER BY id LIMIT 1",
            &[&company],
        )
        .await
        .unwrap();
    let mut products = vec![];
    for name in ["Fabric", "Shirt", "Jacket", "Trousers"] {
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
    let input = products.remove(0);
    erp_addon_stock::apply_quant_changes(
        &mut tx,
        &[erp_addon_stock::QuantChange::new(
            erp_addon_stock::QuantKey::new(company, input, ware[0].get(1)),
            1000.into(),
            Decimal::ZERO,
        )],
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    let orm = policy_orm(&db, &initial).await;
    Floor {
        _db: db,
        orm,
        company,
        admin,
        warehouse: ware[0].get(0),
        input,
        outputs: products,
        start: DateTime::from_micros(
            i64::from(Date::today().days() + 40) * 86_400_000_000 + 8 * 3_600_000_000,
        ),
    }
}

impl Floor {
    async fn begin(&self) -> Transaction {
        self.orm
            .begin(UserId::new(self.admin).unwrap())
            .await
            .unwrap()
    }
    fn at(&self, minutes: i64) -> DateTime {
        DateTime::from_micros(self.start.micros() + minutes * 60_000_000)
    }
    async fn plan(&self, tx: &mut Transaction) -> Records {
        let day = Date::today().days() + 40;
        create(
            tx,
            "mrp.plan",
            RawVals::new()
                .set_cell("name", Cell::Str("Shift planning".into()))
                .set_cell("warehouse_id", Cell::Id(self.warehouse))
                .set_cell("date_from", Cell::Date(Date::from_days(day)))
                .set_cell("date_to", Cell::Date(Date::from_days(day + 3))),
        )
        .await
    }
    async fn center(&self, tx: &mut Transaction, name: &str, shifts: &[(i64, i64)]) -> i64 {
        let center = create(
            tx,
            "mrp.workcenter",
            RawVals::new()
                .set_cell("name", Cell::Str(name.into()))
                .set_cell("company_id", Cell::Id(self.company)),
        )
        .await
        .int()
        .unwrap();
        for &(from, to) in shifts {
            self.window(tx, center, "shift", self.at(from), self.at(to))
                .await;
        }
        center
    }
    async fn window(
        &self,
        tx: &mut Transaction,
        center: i64,
        kind: &str,
        from: DateTime,
        to: DateTime,
    ) {
        create(
            tx,
            "mrp.capacity.window",
            RawVals::new()
                .set_cell("name", Cell::Str(kind.into()))
                .set_cell("workcenter_id", Cell::Id(center))
                .set_cell("kind", Cell::Str(kind.into()))
                .set_cell("start_at", Cell::DateTime(from))
                .set_cell("end_at", Cell::DateTime(to)),
        )
        .await;
    }
    /// A published definition whose last operation gives the output.
    async fn definition(
        &self,
        tx: &mut Transaction,
        output: usize,
        base: i32,
        operations: &[(&str, i64, i32, &str)],
    ) -> i64 {
        let bom = create(
            tx,
            "mrp.bom",
            RawVals::new()
                .set_cell("name", Cell::Str(format!("Definition {output}").into()))
                .set_cell("company_id", Cell::Id(self.company))
                .set_cell("product_id", Cell::Id(self.outputs[output]))
                .set_cell("revision", Cell::Str("1".into()))
                .set_cell("quantity", Cell::Decimal(base.into()))
                .set_cell("effective_from", Cell::Date(Date::today())),
        )
        .await;
        let id = bom.int().unwrap();
        let mut last = 0;
        for (index, (name, center, minutes, basis)) in operations.iter().enumerate() {
            last = create(
                tx,
                "mrp.routing.operation",
                RawVals::new()
                    .set_cell("name", Cell::Str((*name).into()))
                    .set_cell("bom_id", Cell::Id(id))
                    .set_cell(
                        "sequence",
                        Cell::Int(10 * (i32::try_from(index).unwrap() + 1)),
                    )
                    .set_cell("workcenter_id", Cell::Id(*center))
                    .set_cell("duration_minutes", Cell::Decimal((*minutes).into()))
                    .set_cell("basis", Cell::Str((*basis).into())),
            )
            .await
            .int()
            .unwrap();
        }
        for (product, role) in [(self.input, "component"), (self.outputs[output], "primary")] {
            create(
                tx,
                "mrp.bom.line",
                RawVals::new()
                    .set_cell("bom_id", Cell::Id(id))
                    .set_cell("operation_id", Cell::Id(last))
                    .set_cell("product_id", Cell::Id(product))
                    .set_cell("role", Cell::Str(role.into()))
                    .set_cell("issue_method", Cell::Str("backflush".into()))
                    .set_cell("quantity", Cell::Decimal(base.into())),
            )
            .await;
        }
        bom.call::<(), ()>(tx, "action_publish", ()).await.unwrap();
        id
    }
    /// Release an order and return its operations in sequence.
    async fn order(&self, tx: &mut Transaction, bom: i64, quantity: i32) -> Vec<i64> {
        let order = create(
            tx,
            "mrp.production",
            RawVals::new()
                .set_cell("bom_id", Cell::Id(bom))
                .set_cell("warehouse_id", Cell::Id(self.warehouse))
                .set_cell("quantity", Cell::Decimal(quantity.into()))
                .set_cell("scheduled_date", Cell::DateTime(self.start)),
        )
        .await;
        order
            .call::<(), ()>(tx, "action_release", ())
            .await
            .unwrap();
        tx.query(
            "SELECT id FROM mrp_workorder WHERE production_id=$1 ORDER BY sequence",
            &[&order.int().unwrap()],
        )
        .await
        .unwrap()
        .iter()
        .map(|r| r.get(0))
        .collect()
    }
    /// The slot of an operation in minutes after the first shift began.
    async fn slot(&self, tx: &mut Transaction, operation: i64) -> Option<(Decimal, Decimal)> {
        let row = &tx
            .query(
                "SELECT planned_start,planned_end FROM mrp_workorder WHERE id=$1",
                &[&operation],
            )
            .await
            .unwrap()[0];
        let minutes = |d: DateTime| {
            Decimal::from(d.micros() - self.start.micros()) / Decimal::from(60_000_000)
        };
        let start = row.get::<_, Option<DateTime>>(0)?;
        Some((
            minutes(start),
            minutes(row.get::<_, Option<DateTime>>(1).unwrap()),
        ))
    }
    async fn assert_slots(&self, tx: &mut Transaction, expected: &[(i64, Option<(i64, i64)>)]) {
        for (index, (operation, slot)) in expected.iter().enumerate() {
            assert_eq!(
                self.slot(tx, *operation).await,
                slot.map(|(from, to)| (from.into(), to.into())),
                "operation {index} of the list"
            );
        }
    }
    async fn reschedule(
        &self,
        tx: &mut Transaction,
        operation: i64,
        from: i64,
        to: i64,
    ) -> erp_sdk::Result<()> {
        work(tx, operation)
            .write(
                tx,
                RawVals::new()
                    .set_cell("planned_start", Cell::DateTime(self.at(from)))
                    .set_cell("planned_end", Cell::DateTime(self.at(to))),
            )
            .await
    }
}

fn work(tx: &Transaction, operation: i64) -> Records {
    tx.env()
        .records("mrp.workorder")
        .unwrap()
        .browse([operation])
        .unwrap()
}
async fn clock(tx: &mut Transaction, operation: i64, actions: &[&'static str]) {
    for name in actions {
        work(tx, operation)
            .call::<(), ()>(tx, name, ())
            .await
            .unwrap();
    }
}
async fn minutes(tx: &mut Transaction, operation: i64) -> Decimal {
    tx.query(
        "SELECT duration_minutes FROM mrp_workorder WHERE id=$1",
        &[&operation],
    )
    .await
    .unwrap()[0]
        .get(0)
}
/// The message about operations without a slot, or nothing when the schedule opens.
async fn schedule(tx: &mut Transaction, plan: &Records) -> Option<String> {
    let Value::Json(result) = action(plan, tx, "action_schedule").await else {
        unreachable!("the schedule returns an action")
    };
    (result["tag"] == "display_notification").then(|| {
        assert_eq!(result["params"]["type"], "warning");
        result["params"]["message"].as_str().unwrap().to_owned()
    })
}

#[test]
fn planned_time_follows_the_order_quantity_and_goes_on_in_the_next_shift() {
    run(|| async {
        let floor = floor().await;
        let mut tx = floor.begin().await;
        let plan = floor.plan(&mut tx).await;
        // Two shifts of four hours on two days, with a break of one hour.
        let shifts = [
            (0, 240),
            (300, 540),
            (DAY, DAY + 240),
            (DAY + 300, DAY + 540),
        ];
        let cut = floor.center(&mut tx, "Cutting", &shifts).await;
        let oven = floor.center(&mut tx, "Oven", &shifts).await;
        let sew = floor.center(&mut tx, "Sewing", &shifts).await;
        let pair = [("Cut", cut, 30, "variable"), ("Bake", oven, 45, "fixed")];
        let batch = floor.definition(&mut tx, 0, 2, &pair).await;
        let third = floor
            .definition(&mut tx, 1, 3, &[("Cut", cut, 10, "variable")])
            .await;
        let single = floor
            .definition(&mut tx, 2, 1, &[("Sew", sew, 30, "variable")])
            .await;
        let six = floor.order(&mut tx, batch, 6).await;
        assert_eq!(minutes(&mut tx, six[0]).await, 90.into());
        assert_eq!(minutes(&mut tx, six[1]).await, 45.into());
        let part = floor.order(&mut tx, third, 1).await;
        assert_eq!(
            minutes(&mut tx, part[0]).await,
            Decimal::new(333_333_333, 8)
        );
        let long = floor.order(&mut tx, single, 20).await[0];
        assert_eq!(minutes(&mut tx, long).await, 600.into());
        let short = floor.order(&mut tx, single, 1).await[0];
        assert_eq!(schedule(&mut tx, &plan).await, None);
        floor
            .assert_slots(
                &mut tx,
                &[
                    (six[0], Some((0, 90))),
                    (six[1], Some((90, 135))),
                    // 240 and 240 minutes on the first day, 120 on the second.
                    (long, Some((0, DAY + 120))),
                    // It does not slip into a break of the long operation.
                    (short, Some((DAY + 120, DAY + 150))),
                ],
            )
            .await;

        // By hand the long operation takes any window that holds its 600 working minutes.
        floor
            .reschedule(&mut tx, short, DAY + 300, DAY + 330)
            .await
            .unwrap();
        floor
            .reschedule(&mut tx, long, 60, DAY + 180)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        for (from, to) in [(60, DAY + 179), (240, DAY + 360), (0, DAY + 310)] {
            let mut tx = floor.begin().await;
            let refused = floor
                .reschedule(&mut tx, long, from, to)
                .await
                .unwrap_err()
                .to_string();
            assert!(refused.contains("Next slot"), "{from}-{to}: {refused}");
        }

        // More working time keeps every slot. Less than 600 minutes empties only the long one.
        let mut tx = floor.begin().await;
        floor
            .window(&mut tx, sew, "shift", floor.at(600), floor.at(660))
            .await;
        floor
            .assert_slots(&mut tx, &[(long, Some((60, DAY + 180)))])
            .await;
        floor
            .window(&mut tx, sew, "down", floor.at(DAY), floor.at(DAY + 120))
            .await;
        floor
            .assert_slots(
                &mut tx,
                &[
                    (six[0], Some((0, 90))),
                    (long, None),
                    (short, Some((DAY + 300, DAY + 330))),
                ],
            )
            .await;
    });
}

#[test]
fn a_held_up_operation_leaves_the_schedule_of_the_others_in_place() {
    run(|| async {
        let floor = floor().await;
        let mut tx = floor.begin().await;
        let plan = floor.plan(&mut tx).await;
        let shift = [(0, 480)];
        let cut = floor.center(&mut tx, "Cutting", &shift).await;
        let pack = floor.center(&mut tx, "Packing", &shift).await;
        let weld = floor.center(&mut tx, "Welding", &shift).await;
        let blocked = async |tx: &mut Transaction, value: bool| {
            tx.env()
                .records("mrp.workcenter")
                .unwrap()
                .browse([weld])
                .unwrap()
                .write(tx, RawVals::new().set_cell("blocked", Cell::Bool(value)))
                .await
                .unwrap();
        };
        let two = [("Cut", cut, 60, "variable"), ("Pack", pack, 30, "variable")];
        let two = floor.definition(&mut tx, 0, 1, &two).await;
        let one = floor
            .definition(&mut tx, 1, 1, &[("Cut", cut, 60, "variable")])
            .await;
        let welded = [
            ("Weld", weld, 30, "variable"),
            ("Pack", pack, 10, "variable"),
        ];
        let welded = floor.definition(&mut tx, 2, 1, &welded).await;
        let paused = floor.order(&mut tx, two, 1).await;
        let late = floor.order(&mut tx, one, 1).await[0];
        let stopped = floor.order(&mut tx, welded, 1).await;
        let early = floor.order(&mut tx, two, 1).await;
        let last = floor.order(&mut tx, one, 1).await[0];
        // The first cut was planned for yesterday and paused after 20 of its 60 minutes.
        clock(&mut tx, paused[0], &["action_start", "action_pause"]).await;
        let yesterday = DateTime::from_micros(DateTime::now().micros() - 86_400_000_000);
        tx.execute(
            "UPDATE mrp_workorder SET actual_minutes=20,planned_start=$2::timestamp-interval '1 hour',planned_end=$2 WHERE id=$1",
            &[&paused[0], &yesterday],
        )
        .await
        .unwrap();
        blocked(&mut tx, true).await;
        let message = schedule(&mut tx, &plan).await.unwrap();
        assert!(
            message.contains("· Weld") && message.matches("· Pack").count() == 1,
            "{message}"
        );
        // The other 40 minutes of the paused cut stay free, and its packing follows them.
        floor
            .assert_slots(
                &mut tx,
                &[
                    (paused[1], Some((40, 70))),
                    (late, Some((40, 100))),
                    (stopped[0], None),
                    (stopped[1], None),
                    (early[0], Some((100, 160))),
                    (early[1], Some((160, 190))),
                    (last, Some((160, 220))),
                ],
            )
            .await;
        blocked(&mut tx, false).await;
        assert_eq!(schedule(&mut tx, &plan).await, None);
        floor
            .assert_slots(
                &mut tx,
                &[
                    (stopped[0], Some((0, 30))),
                    (stopped[1], Some((30, 40))),
                    (paused[1], Some((40, 70))),
                ],
            )
            .await;

        // A cut that is done early no longer holds back its packing.
        clock(&mut tx, early[0], &["action_start", "action_finish"]).await;
        floor.reschedule(&mut tx, early[1], 70, 100).await.unwrap();
        assert_eq!(schedule(&mut tx, &plan).await, None);
        floor
            .assert_slots(
                &mut tx,
                &[
                    (early[1], Some((0, 30))),
                    (late, Some((40, 100))),
                    (last, Some((100, 160))),
                ],
            )
            .await;

        // The second cut has run for two hours instead of one.
        clock(&mut tx, late, &["action_start"]).await;
        tx.execute(
            "UPDATE mrp_workorder SET started_at=$2,planned_start=$2,planned_end=$2::timestamp+interval '1 hour' WHERE id=$1",
            &[&late, &DateTime::from_micros(DateTime::now().micros() - 7_200_000_000)],
        )
        .await
        .unwrap();
        for center in [pack, cut] {
            floor
                .window(&mut tx, center, "shift", floor.at(DAY), floor.at(DAY + 480))
                .await;
            floor
                .assert_slots(
                    &mut tx,
                    &[
                        (last, Some((100, 160))),
                        (paused[1], Some((40, 70))),
                        (stopped[1], Some((30, 40))),
                    ],
                )
                .await;
        }
        floor.reschedule(&mut tx, last, 200, 260).await.unwrap();
        // Nobody knows when it ends, so its work center takes nothing else. The rest is planned.
        let message = schedule(&mut tx, &plan).await.unwrap();
        assert!(
            message.matches("· Cut").count() == 1 && message.matches("· Pack").count() == 1,
            "{message}"
        );
        floor
            .assert_slots(
                &mut tx,
                &[
                    (last, None),
                    (paused[1], None),
                    (stopped[0], Some((0, 30))),
                    (stopped[1], Some((30, 40))),
                    (early[1], Some((0, 30))),
                ],
            )
            .await;

        // The plan is over, while orders that were due in it have operations dated after it.
        let ended = Date::today().days() - 2;
        plan.write(
            &mut tx,
            RawVals::new()
                .set_cell("date_from", Cell::Date(Date::from_days(ended - 3)))
                .set_cell("date_to", Cell::Date(Date::from_days(ended))),
        )
        .await
        .unwrap();
        tx.execute(
            "UPDATE mrp_production SET scheduled_date=$1",
            &[&DateTime::from_micros(i64::from(ended) * 86_400_000_000)],
        )
        .await
        .unwrap();
        let refused = plan
            .call::<(), Value>(&mut tx, "action_schedule", ())
            .await
            .unwrap_err();
        assert!(refused.to_string().contains("plan has ended"), "{refused}");
        floor
            .assert_slots(
                &mut tx,
                &[
                    (stopped[0], Some((0, 30))),
                    (stopped[1], Some((30, 40))),
                    (early[1], Some((0, 30))),
                ],
            )
            .await;
        tx.commit().await.unwrap();
    });
}

#[test]
fn effectiveness_counts_scrap_rework_and_reversals_once() {
    run(|| async {
        let floor = floor().await;
        let mut tx = floor.begin().await;
        let prepare = floor.center(&mut tx, "Preparation", &[]).await;
        let press = floor.center(&mut tx, "Press", &[]).await;
        let operations = [
            ("Prepare", prepare, 10, "variable"),
            ("Press", press, 10, "variable"),
        ];
        let bom = floor.definition(&mut tx, 0, 1, &operations).await;
        let steps = floor.order(&mut tx, bom, 10).await;
        let row = &tx
            .query(
                "SELECT production_id,id FROM mrp_material WHERE workorder_id=$1 AND role='primary'",
                &[&steps[1]],
            )
            .await
            .unwrap()[0];
        let (order, output): (i64, i64) = (row.get(0), row.get(1));
        let post =
            async |tx: &mut Transaction, kind: &str, quantity: i32, original: Option<i64>| {
                let event = create(
                    tx,
                    "mrp.event",
                    RawVals::new()
                        .set_cell("production_id", Cell::Id(order))
                        .set_cell("material_id", Cell::Id(output))
                        .set_cell("kind", Cell::Str(kind.into()))
                        .set_cell("quantity", Cell::Decimal(quantity.into()))
                        .set_cell("original_id", original.map_or(Cell::Null, Cell::Id))
                        .set_cell("reason", Cell::Str("Wrong size".into())),
                )
                .await;
                event.call::<(), ()>(tx, "action_post", ()).await.unwrap();
                event.int().unwrap()
            };
        clock(&mut tx, steps[0], &["action_start", "action_finish"]).await;
        clock(&mut tx, steps[1], &["action_start"]).await;
        let first = post(&mut tx, "produce", 10, None).await;
        post(&mut tx, "scrap", 2, None).await;
        clock(&mut tx, steps[1], &["action_pause"]).await;

        // One shift of 480 minutes yesterday, in which each center ran for 100 minutes.
        let base = DateTime::now().micros() - 86_400_000_000;
        let at = |minutes: i64| DateTime::from_micros(base + minutes * 60_000_000);
        tx.execute(
            "UPDATE mrp_operation_confirmation SET create_date=CASE WHEN action='start' THEN $1::timestamp ELSE $2::timestamp END",
            &[&at(10), &at(110)],
        )
        .await
        .unwrap();
        let mut reviews = vec![];
        for center in [press, prepare] {
            floor.window(&mut tx, center, "shift", at(0), at(480)).await;
            reviews.push(
                create(
                    &mut tx,
                    "mrp.performance.review",
                    RawVals::new()
                        .set_cell("workcenter_id", Cell::Id(center))
                        .set_cell("start_at", Cell::DateTime(at(0)))
                        .set_cell("end_at", Cell::DateTime(at(480))),
                )
                .await,
            );
        }
        let check = async |tx: &mut Transaction, review: &Records, expected: [&str; 4]| {
            tx.invalidate_model("mrp.performance.review", None)
                .await
                .unwrap();
            for (field, value) in ["availability", "performance", "quality", "oee"]
                .into_iter()
                .zip(expected)
            {
                assert_eq!(
                    review.cell(tx, field).await.unwrap(),
                    Cell::Str(value.into()),
                    "{field}"
                );
            }
        };
        let dated = async |tx: &mut Transaction| {
            tx.execute(
                "UPDATE mrp_event SET write_date=$1 WHERE kind IN ('produce','scrap')",
                &[&at(60)],
            )
            .await
            .unwrap();
        };
        dated(&mut tx).await;
        check(&mut tx, &reviews[0], ["20.83%", "100%", "80%", "16.67%"]).await;
        // Three units were booked by mistake. Taking them back and making them changes nothing,
        // although the reversal is posted a day later.
        post(&mut tx, "unbuild", 3, Some(first)).await;
        check(&mut tx, &reviews[0], ["20.83%", "70%", "71.43%", "10.42%"]).await;
        post(&mut tx, "produce", 3, None).await;
        dated(&mut tx).await;
        check(&mut tx, &reviews[0], ["20.83%", "100%", "80%", "16.67%"]).await;
        // A unit that goes back for rework was made, but not good.
        post(&mut tx, "rework", 1, Some(first)).await;
        check(&mut tx, &reviews[0], ["20.83%", "100%", "70%", "14.58%"]).await;
        let Value::Json(evidence) = action(&reviews[0], &mut tx, "action_output").await else {
            unreachable!("the evidence is a window")
        };
        assert_eq!(evidence["domain"][0][2].as_array().unwrap().len(), 5);
        // An operation without output of its own says nothing about speed.
        let none = "Insufficient data";
        check(&mut tx, &reviews[1], ["20.83%", none, none, none]).await;
    });
}
