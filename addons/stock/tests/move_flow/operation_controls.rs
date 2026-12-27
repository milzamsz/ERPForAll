// SPDX-License-Identifier: MIT OR Apache-2.0
use super::*;
use erp_sdk::jobs::{StepArgs, StepOutcome};

fn picking(f: &Fixture, tx: &Transaction, id: i64) -> Records {
    f.env(tx)
        .records("stock.picking")
        .unwrap()
        .browse([id])
        .unwrap()
}

async fn can_check(f: &Fixture, tx: &mut Transaction, id: i64) -> bool {
    picking(f, tx, id)
        .cell(tx, "can_check_availability")
        .await
        .unwrap()
        == Cell::Bool(true)
}

#[tokio::test]
async fn check_availability_follows_demand_even_when_ready() {
    let f = fixture().await;
    let mut tx = f.h.begin().await.unwrap();
    let (id, mv) = f.draft_delivery(&mut tx, f.p, "3").await;
    assert!(!can_check(&f, &mut tx, id).await);
    f.confirm(&mut tx, id).await;
    assert!(can_check(&f, &mut tx, id).await);
    f.stock(&mut tx, f.p, "2").await;
    f.call(&mut tx, id, "action_assign").await.unwrap();
    assert_eq!(picking_state(&mut tx, id).await, "assigned");
    assert_eq!(move_row(&mut tx, mv).await.2, "partially_available");
    assert!(can_check(&f, &mut tx, id).await);
    f.stock(&mut tx, f.p, "1").await;
    f.call(&mut tx, id, "action_assign").await.unwrap();
    assert!(!can_check(&f, &mut tx, id).await);
    f.call(&mut tx, id, "do_unreserve").await.unwrap();
    assert!(can_check(&f, &mut tx, id).await);
    f.call(&mut tx, id, "action_assign").await.unwrap();
    assert!(!can_check(&f, &mut tx, id).await);
    f.write_as(
        &mut tx,
        "stock.move",
        &[mv],
        RawVals::new().set_cell("product_uom_qty", Cell::Decimal(dec("4"))),
        false,
    )
    .await
    .unwrap();
    assert!(can_check(&f, &mut tx, id).await);
    f.call(&mut tx, id, "action_cancel").await.unwrap();
    assert!(!can_check(&f, &mut tx, id).await);
    let (done, _) = f.ready_delivery(&mut tx, f.p, "1").await;
    f.validate(&mut tx, done).await.unwrap();
    assert!(!can_check(&f, &mut tx, done).await);
}

async fn run_reservation_job(f: &Fixture, tx: &mut Transaction) -> u64 {
    let args = StepArgs {
        payload: erp_sdk::serde_json::json!({}),
        progress: None,
        attempt: 1,
    };
    let result = f
        .env(tx)
        .records("stock.move")
        .unwrap()
        .call::<(StepArgs,), StepOutcome>(tx, "_reserve_due", (args,))
        .await
        .unwrap();
    assert!(result.finished);
    result.processed
}

#[tokio::test]
async fn due_date_uses_local_schedule_priority_and_updated_leads_and_retries_shortages() {
    let f = fixture().await;
    let mut tx = f.h.begin().await.unwrap();
    let env = f.env(&tx);
    env.records("res.company")
        .unwrap()
        .browse([f.company])
        .unwrap()
        .write(
            &mut tx,
            RawVals::new().set_cell("tz", text("Pacific/Kiritimati")),
        )
        .await
        .unwrap();
    let operation = env
        .records("stock.picking.type")
        .unwrap()
        .browse([f.delivery_type])
        .unwrap();
    operation
        .write(
            &mut tx,
            RawVals::new()
                .set_cell("reservation_method", text("by_date"))
                .set_cell("reservation_days_before", Cell::Int(1))
                .set_cell("reservation_days_before_priority", Cell::Int(3)),
        )
        .await
        .unwrap();
    tx.flush().await.unwrap();
    let days = erp_addon_base::company_calendar::business_days(&mut tx, &env, &[f.company])
        .await
        .unwrap();
    let today = days[&f.company];
    let date = |offset| Some(Date::from_days(today.date.days() + offset).to_string());
    let schedule = |offset: i64| {
        RawVals::new().set_cell(
            "scheduled_date",
            Cell::DateTime(DateTime::from_micros(
                today.start_utc.micros() + offset * 86_400_000_000,
            )),
        )
    };
    f.stock(&mut tx, f.p, "5").await;
    let (due, first) = f.draft_delivery(&mut tx, f.p, "2").await;
    picking(&f, &tx, due)
        .write(&mut tx, schedule(1))
        .await
        .unwrap();
    f.confirm(&mut tx, due).await;
    assert_eq!(reservation_date(&mut tx, first).await, date(0));
    assert_eq!(move_row(&mut tx, first).await.2, "assigned");

    let (later, second) = f.draft_delivery(&mut tx, f.p, "4").await;
    let transfer = picking(&f, &tx, later);
    transfer.write(&mut tx, schedule(5)).await.unwrap();
    f.confirm(&mut tx, later).await;
    assert_eq!(reservation_date(&mut tx, second).await, date(4));
    assert_eq!(run_reservation_job(&f, &mut tx).await, 0);
    transfer
        .write(&mut tx, RawVals::new().set_cell("priority", text("1")))
        .await
        .unwrap();
    tx.flush().await.unwrap();
    assert_eq!(reservation_date(&mut tx, second).await, date(2));
    transfer.write(&mut tx, schedule(4)).await.unwrap();
    tx.flush().await.unwrap();
    assert_eq!(reservation_date(&mut tx, second).await, date(1));
    assert_eq!(run_reservation_job(&f, &mut tx).await, 0);
    operation
        .write(
            &mut tx,
            RawVals::new().set_cell("reservation_days_before_priority", Cell::Int(4)),
        )
        .await
        .unwrap();
    tx.flush().await.unwrap();
    assert_eq!(reservation_date(&mut tx, second).await, date(0));
    for _ in 0..2 {
        assert_eq!(run_reservation_job(&f, &mut tx).await, 1);
        assert_eq!(lines_of(&mut tx, second).await, [(dec("3"), f.l)]);
        assert_eq!(move_row(&mut tx, second).await.2, "partially_available");
    }
    f.stock(&mut tx, f.p, "1").await;
    assert_eq!(run_reservation_job(&f, &mut tx).await, 1);
    assert_eq!(run_reservation_job(&f, &mut tx).await, 0);
    assert_eq!(lines_of(&mut tx, second).await, [(dec("4"), f.l)]);
    assert_eq!(move_row(&mut tx, second).await.2, "assigned");

    // Moving a fully assigned transfer out of the window must also affect a later retry.
    transfer.write(&mut tx, schedule(6)).await.unwrap();
    f.call(&mut tx, later, "do_unreserve").await.unwrap();
    assert_eq!(reservation_date(&mut tx, second).await, date(2));
    assert_eq!(run_reservation_job(&f, &mut tx).await, 0);
    assert!(lines_of(&mut tx, second).await.is_empty());
    transfer.write(&mut tx, schedule(4)).await.unwrap();
    assert_eq!(run_reservation_job(&f, &mut tx).await, 1);
    assert_eq!(run_reservation_job(&f, &mut tx).await, 0);
}

async fn warning_form(tx: &mut Transaction) {
    tx.execute(
        "INSERT INTO ir_model_data (module,name,model,res_id) VALUES
         ('stock','view_picking_negative_stock','ir.ui.view',987)",
        &[],
    )
    .await
    .unwrap();
}

fn review(transfer: &Records, action: Value) -> (Records, String) {
    let Value::Map(fields) = action else {
        panic!("missing confirmation")
    };
    assert_eq!(fields.get("target"), Some(&Value::str("new")));
    let Some(Value::Map(context)) = fields.get("context") else {
        panic!("missing review")
    };
    let Some(Value::Str(message)) = context.get("default_negative_stock_warning") else {
        panic!("missing warning")
    };
    let dialog = transfer.with_context([
        (
            "default_negative_stock_warning",
            Value::Str(message.clone()),
        ),
        (
            "default_negative_stock_choice",
            context
                .get("default_negative_stock_choice")
                .unwrap()
                .clone(),
        ),
    ]);
    (dialog, message.to_string())
}

#[tokio::test]
async fn negative_review_rolls_back_and_rechecks_the_locked_quantity_on_continue() {
    let f = fixture().await;
    let mut tx = f.h.begin().await.unwrap();
    warning_form(&mut tx).await;
    let (id, mv) = f.draft_delivery(&mut tx, f.p, "3").await;
    let transfer = picking(&f, &tx, id);
    let action: Value = transfer
        .call(&mut tx, "action_validate_transfer", ())
        .await
        .unwrap();
    let (dialog, message) = review(&transfer, action);
    assert!(
        message.contains("On hand 0") && message.contains("After -3"),
        "{message}"
    );
    assert_eq!(
        dialog
            .cell(&mut tx, "negative_stock_warning")
            .await
            .unwrap(),
        text(&message)
    );
    // Closing or going back is a client-only action. No reservation or draft edit survives.
    assert_eq!(picking_state(&mut tx, id).await, "draft");
    assert!(lines_of(&mut tx, mv).await.is_empty());
    assert!(f.quant(&mut tx, f.p).await.is_none());
    f.stock(&mut tx, f.p, "1").await;
    let action: Value = dialog
        .call(&mut tx, "action_continue_negative_stock", ())
        .await
        .unwrap();
    let (changed, message) = review(&transfer, action);
    assert!(
        message.contains("On hand 1") && message.contains("After -2"),
        "{message}"
    );
    assert_eq!(picking_state(&mut tx, id).await, "draft");
    let result: Value = changed
        .call(&mut tx, "action_continue_negative_stock", ())
        .await
        .unwrap();
    assert_eq!(result, Value::False);
    assert_eq!(picking_state(&mut tx, id).await, "done");
    assert_eq!(
        f.quant(&mut tx, f.p).await,
        Some((dec("-2"), Decimal::ZERO))
    );
}

#[tokio::test]
async fn an_empty_lot_needs_review_even_with_stock_in_another_lot() {
    let f = fixture().await;
    let mut tx = f.h.begin().await.unwrap();
    warning_form(&mut tx).await;
    let env = f.env(&tx);
    env.records("product.product")
        .unwrap()
        .browse([f.p])
        .unwrap()
        .related(&mut tx, "product_tmpl_id")
        .await
        .unwrap()
        .write(&mut tx, RawVals::new().set_cell("tracking", text("lot")))
        .await
        .unwrap();
    let mut lots = Vec::new();
    for name in ["Full lot", "Empty lot"] {
        lots.push(
            create(
                &mut tx,
                "stock.lot",
                RawVals::new()
                    .set_cell("name", text(name))
                    .set_cell("product_id", Cell::Id(f.p))
                    .set_cell("company_id", Cell::Id(f.company)),
            )
            .await,
        );
    }
    let key = QuantKey::new(f.company, f.p, f.l).lot_id(Some(lots[0]));
    apply_quant_changes(&mut tx, &[QuantChange::new(key, dec("10"), Decimal::ZERO)])
        .await
        .unwrap();
    let (id, mv) = f.delivery(&mut tx, f.p, "2").await;
    f.add_lines(
        &mut tx,
        vec![line(mv, "2").set_cell("lot_id", Cell::Id(lots[1]))],
    )
    .await
    .unwrap();
    let transfer = picking(&f, &tx, id);
    let action: Value = transfer
        .call(&mut tx, "action_validate_transfer", ())
        .await
        .unwrap();
    let (_, message) = review(&transfer, action);
    assert!(
        message.contains("Empty lot") && !message.contains("Full lot"),
        "{message}"
    );
    assert!(message.contains("After -2"), "{message}");
    assert_ne!(picking_state(&mut tx, id).await, "done");
}

#[tokio::test]
async fn the_location_form_writes_only_its_own_policy_and_keeps_hard_limits() {
    let policy = DomainPolicy::builder(Otherwise::Allow)
        .deny("stock.location.policy", erp_sdk::Operation::Write)
        .build()
        .unwrap();
    let f = fixture_with(Some(policy)).await;
    let mut tx = f.h.begin().await.unwrap();
    tx.execute(
        "INSERT INTO res_users (id, name, login, active, company_id)
         VALUES (7, 'Clerk', 'clerk', true, $1)",
        &[&f.company],
    )
    .await
    .unwrap();
    tx.execute(
        "INSERT INTO res_company_users_rel (user_id, cid) VALUES (7, $1)",
        &[&f.company],
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    let mut tx = f.h.begin_as(7).await.unwrap();
    let on = RawVals::new().set_cell("forbid_negative", Cell::Bool(true));
    let error = f
        .write_as(&mut tx, "stock.location", &[f.l], on.clone(), false)
        .await
        .unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Access);
    tx.rollback().await.unwrap();
    let mut tx = f.h.begin().await.unwrap();
    let child = create(
        &mut tx,
        "stock.location",
        RawVals::new()
            .set_cell("name", text("Bin"))
            .set_cell("usage", text("internal"))
            .set_cell("location_id", Cell::Id(f.l)),
    )
    .await;
    let locations = f
        .env(&tx)
        .records("stock.location")
        .unwrap()
        .browse([f.l, child])
        .unwrap();
    assert_eq!(
        locations.cells(&mut tx, "forbid_negative").await.unwrap(),
        [Cell::Bool(false), Cell::Bool(false)]
    );
    f.write_as(&mut tx, "stock.location", &[f.l], on, true)
        .await
        .unwrap();
    assert_eq!(
        locations.cells(&mut tx, "forbid_negative").await.unwrap(),
        [Cell::Bool(true), Cell::Bool(false)]
    );
    let (id, _) = f.draft_delivery(&mut tx, f.p, "2").await;
    let transfer = picking(&f, &tx, id);
    let error = transfer
        .call::<(), Value>(&mut tx, "action_validate_transfer", ())
        .await
        .unwrap_err();
    assert!(
        error.to_string().contains("does not allow negative stock"),
        "{error}"
    );
    assert_eq!(picking_state(&mut tx, id).await, "draft");
}

/// The form sends the switch with a new location, whose policy row comes from a trigger.
#[tokio::test]
async fn a_new_location_takes_its_negative_stock_switch() {
    let f = fixture().await;
    let mut tx = f.h.begin().await.unwrap();
    for enabled in [true, false] {
        let location = create(
            &mut tx,
            "stock.location",
            RawVals::new()
                .set_cell("name", text("Bin"))
                .set_cell("usage", text("internal"))
                .set_cell("location_id", Cell::Id(f.l))
                .set_cell("forbid_negative", Cell::Bool(enabled)),
        )
        .await;
        tx.flush().await.unwrap();
        let policy = tx
            .query(
                "SELECT forbid_negative FROM stock_location_policy WHERE location_id = $1",
                &[&location],
            )
            .await
            .unwrap();
        assert_eq!(policy.len(), 1);
        assert_eq!(policy[0].get::<_, bool>(0), enabled);
    }
}

#[tokio::test]
async fn receipts_and_automatic_validations_keep_their_normal_outcome() {
    let f = fixture().await;
    let mut tx = f.h.begin().await.unwrap();
    let (id, _) = f.draft_delivery(&mut tx, f.p, "2").await;
    f.validate(&mut tx, id).await.unwrap();
    assert_eq!(
        f.quant(&mut tx, f.p).await,
        Some((dec("-2"), Decimal::ZERO))
    );
    let error = f
        .write_as(
            &mut tx,
            "stock.location",
            &[f.l],
            RawVals::new().set_cell("forbid_negative", Cell::Bool(true)),
            true,
        )
        .await
        .unwrap_err();
    assert!(
        error
            .to_string()
            .contains("Review negative or over-reserved stock"),
        "{error}"
    );
    let (receipt, _) = f.ready_receipt(&mut tx, "1").await;
    let result: Value = picking(&f, &tx, receipt)
        .call(&mut tx, "action_validate_transfer", ())
        .await
        .unwrap();
    assert_eq!(result, Value::False);
    assert_eq!(
        f.quant(&mut tx, f.p).await,
        Some((dec("-1"), Decimal::ZERO))
    );
    let (scanned, mv) = f.delivery(&mut tx, f.p, "1").await;
    tx.extension::<ScanPicking>().0 = Some(scanned);
    f.add_lines(
        &mut tx,
        vec![line(mv, "1").set_cell("picked", Cell::Bool(true))],
    )
    .await
    .unwrap();
    let result: Value = picking(&f, &tx, scanned)
        .call(&mut tx, "action_validate_transfer", ())
        .await
        .unwrap();
    assert_eq!(result, Value::False);
    assert_eq!(
        f.quant(&mut tx, f.p).await,
        Some((dec("-2"), Decimal::ZERO))
    );
}
