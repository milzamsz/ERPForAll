// SPDX-License-Identifier: MIT OR Apache-2.0
//! The installed service identity, its company scope and access under compiled policy.
use super::*;
use erp_sdk::jobs::{StepArgs, StepOutcome};

async fn allowed(tx: &mut Transaction, worker: i64) -> Vec<i64> {
    tx.flush().await.unwrap();
    tx.query(
        "SELECT cid FROM res_company_users_rel WHERE user_id=$1 ORDER BY cid",
        &[&worker],
    )
    .await
    .unwrap()
    .iter()
    .map(|r| r.get(0))
    .collect()
}

async fn policy(tx: &mut Transaction, company: i64, method: &str) {
    let operation: i64 = tx
        .query(
            "SELECT id FROM stock_picking_type WHERE company_id=$1 AND code='outgoing'
             AND active ORDER BY id LIMIT 1",
            &[&company],
        )
        .await
        .unwrap()[0]
        .get(0);
    tx.env()
        .with_company(company)
        .unwrap()
        .records("stock.picking.type")
        .unwrap()
        .browse([operation])
        .unwrap()
        .write(
            tx,
            RawVals::new().set_cell("reservation_method", text(method)),
        )
        .await
        .unwrap();
}

async fn draft_delivery(tx: &mut Transaction, company: i64) -> (i64, i64, i64, i64) {
    let rows = tx
        .query(
            "SELECT id, default_location_src_id, default_location_dest_id
             FROM stock_picking_type WHERE company_id=$1 AND reservation_method='by_date'
             ORDER BY id LIMIT 1",
            &[&company],
        )
        .await
        .unwrap();
    let (kind, source, destination) = (rows[0].get(0), rows[0].get(1), rows[0].get(2));
    let item = product(tx, company, "Reserve on arrival", None).await;
    let common = RawVals::new()
        .set_cell("company_id", Cell::Id(company))
        .set_cell("location_id", Cell::Id(source))
        .set_cell("location_dest_id", Cell::Id(destination));
    let delivery = create(
        tx,
        company,
        "stock.picking",
        common
            .clone()
            .set_cell("name", text("SCHEDULER-DELIVERY"))
            .set_cell("picking_type_id", Cell::Id(kind)),
    )
    .await;
    let movement = create(
        tx,
        company,
        "stock.move",
        common
            .set_cell("picking_id", Cell::Id(delivery))
            .set_cell("product_id", Cell::Id(item))
            .set_cell("product_uom_qty", Cell::Decimal(Decimal::ONE)),
    )
    .await;
    (delivery, movement, item, source)
}

#[test]
fn negative_stock_warning_is_a_valid_web_action() {
    run(async {
        let (_db, orm) = installed().await;
        let mut tx = erp_testkit::begin_audited_fixture(&orm, SUPERUSER_ID)
            .await
            .unwrap();
        let main = xmlid(&mut tx, "base", "main_company").await;
        ensure_admin(&mut tx, main).await;
        policy(&mut tx, main, "by_date").await;
        let (delivery, ..) = draft_delivery(&mut tx, main).await;
        let env = tx.env().with_company(main).unwrap();
        let action = env
            .records("stock.picking")
            .unwrap()
            .browse([delivery])
            .unwrap()
            .call(&mut tx, "action_validate_transfer", ())
            .await
            .unwrap();
        assert!(matches!(&action, erp_sdk::Value::Map(_)));
        erp_addon_web::metadata_test_support::test_normalize_action_result(&env, &mut tx, action)
            .await
            .unwrap();
        tx.rollback().await.unwrap();
    });
}

async fn due_delivery(tx: &mut Transaction, company: i64) -> i64 {
    use erp_addon_stock::{QuantChange, QuantKey, apply_quant_changes};

    let (delivery, movement, item, source) = draft_delivery(tx, company).await;
    call(tx, company, delivery, "action_confirm").await;
    let key = QuantKey::new(company, item, source);
    apply_quant_changes(tx, &[QuantChange::new(key, Decimal::ONE, Decimal::ZERO)])
        .await
        .unwrap();
    movement
}

#[test]
fn upgrading_open_transfers_restores_dates_and_keeps_one_reservation_job() {
    run(async {
        let (db, orm) = installed().await;
        let mut tx = erp_testkit::begin_audited_fixture(&orm, SUPERUSER_ID)
            .await
            .unwrap();
        let main = xmlid(&mut tx, "base", "main_company").await;
        ensure_admin(&mut tx, main).await;
        policy(&mut tx, main, "by_date").await;
        let movement = due_delivery(&mut tx, main).await;
        tx.flush().await.unwrap();
        tx.execute(
            "UPDATE stock_move SET reservation_date=NULL WHERE id=$1",
            &[&movement],
        )
        .await
        .unwrap();
        tx.execute(
            "UPDATE ir_module_module SET latest_version='1.20.11' WHERE name='stock'",
            &[],
        )
        .await
        .unwrap();
        tx.commit().await.unwrap();
        drop(tx);
        drop(orm);
        let system = system_for_pool(db.pool().clone());
        let upgraded = Box::pin(system.button_immediate_upgrade(
            &system.system_env(Context::new()),
            &[ModuleName::new("stock").unwrap()],
        ))
        .await
        .unwrap();
        assert!(upgraded.post_commit.is_clean());
        let mut tx = upgraded.orm.begin(SUPERUSER_ID).await.unwrap();
        let rows = tx
            .query(
                "SELECT 1 FROM stock_move m CROSS JOIN erp_job j
                 WHERE m.id=$1 AND m.reservation_date IS NOT NULL AND j.kind='stock.reserve_due'",
                &[&movement],
            )
            .await
            .unwrap();
        assert_eq!(rows.len(), 1);
    });
}

async fn invoke(tx: &mut Transaction) -> erp_sdk::Result<StepOutcome> {
    let args = StepArgs {
        payload: Json::Null,
        progress: None,
        attempt: 1,
    };
    tx.env()
        .records("stock.move")?
        .call(tx, "_reserve_due", (args,))
        .await
}

#[test]
fn service_account_follows_only_the_companies_using_date_reservations() {
    run(async {
        assert_eq!(erp_addon_stock::job_kinds().len(), 2);
        let (db, orm) = installed().await;
        let mut tx = erp_testkit::begin_audited_fixture(&orm, SUPERUSER_ID)
            .await
            .unwrap();
        let main = xmlid(&mut tx, "base", "main_company").await;
        ensure_admin(&mut tx, main).await;
        let worker = xmlid(&mut tx, "stock", "user_reservation").await;
        let clerk = user(&mut tx, main, &[main], "stock-clerk", "UTC").await;
        let scheduled = tx
            .query(
                "SELECT 1 FROM erp_job j JOIN res_users u ON u.id=j.run_as_user
                 WHERE j.kind IN ('stock.reserve_due','stock.replenish_due') AND u.id=$1 AND j.run_as_kind='user'
                   AND u.active AND NOT u.share AND u.password IS NULL",
                &[&worker],
            )
            .await
            .unwrap();
        assert_eq!(scheduled.len(), 2);
        let currency = tx
            .env()
            .records("res.company")
            .unwrap()
            .browse([main])
            .unwrap()
            .cell(&mut tx, "currency_id")
            .await
            .unwrap();
        let second = create(
            &mut tx,
            main,
            "res.company",
            RawVals::new()
                .set_cell("name", text("Scheduled warehouse"))
                .set_cell("currency_id", currency),
        )
        .await;
        assert_eq!(allowed(&mut tx, worker).await, [main]);
        policy(&mut tx, second, "by_date").await;
        assert_eq!(allowed(&mut tx, worker).await, [second]);
        policy(&mut tx, main, "by_date").await;
        assert_eq!(allowed(&mut tx, worker).await, [main, second]);
        policy(&mut tx, main, "manual").await;
        assert_eq!(allowed(&mut tx, worker).await, [second]);
        let movement = due_delivery(&mut tx, second).await;
        tx.commit().await.unwrap();

        let secure = policy_orm(&db, &orm).await;
        let mut tx = secure.begin(UserId::new(clerk).unwrap()).await.unwrap();
        let denial = invoke(&mut tx).await.unwrap_err();
        assert_eq!(denial.kind(), erp_sdk::ErrorKind::Access);
        tx.rollback().await.unwrap();
        let runner = erp_orm::jobs::JobRunner::builder(
            secure.clone(),
            erp_security::jobs::SecurityJobPrincipalResolver,
        )
        .only_caller_kinds(&["stock.reserve_due".to_owned()])
        .unwrap()
        .build()
        .unwrap();
        let job = runner.claim(1).await.unwrap().pop().unwrap();
        runner.run_claimed(job).await.unwrap();
        assert!(runner.claim(1).await.unwrap().is_empty());
        let mut tx = secure.begin(UserId::new(worker).unwrap()).await.unwrap();
        let env = tx.env();
        assert!(!env.su());
        assert_eq!(env.company_id().unwrap(), Some(second));
        assert!(tx.has_group(&env, "stock.group_stock_user").await.unwrap());
        assert!(
            !tx.has_group(&env, "stock.group_stock_manager")
                .await
                .unwrap()
        );
        assert_eq!(invoke(&mut tx).await.unwrap().processed, 0);
        let state = env
            .records("stock.move")
            .unwrap()
            .browse([movement])
            .unwrap()
            .cell(&mut tx, "state")
            .await
            .unwrap();
        assert_eq!(state, text("assigned"));
        tx.commit().await.unwrap();

        let mut tx = orm.begin(SUPERUSER_ID).await.unwrap();
        policy(&mut tx, second, "manual").await;
        assert_eq!(allowed(&mut tx, worker).await, [main]);

        // A replenishment rule that orders by itself needs the scheduler in its company too.
        let piece = xmlid(&mut tx, "uom", "product_uom_unit").await;
        let point = replenish::rule(&mut tx, second, piece, "1", "2").await;
        assert_eq!(allowed(&mut tx, worker).await, [second]);
        point
            .write(&mut tx, RawVals::new().set_cell("trigger", text("manual")))
            .await
            .unwrap();
        policy(&mut tx, main, "by_date").await;
        assert_eq!(allowed(&mut tx, worker).await, [main]);
    });
}
