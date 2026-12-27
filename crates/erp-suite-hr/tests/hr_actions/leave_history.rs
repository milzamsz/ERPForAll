// SPDX-License-Identifier: MIT OR Apache-2.0
use super::*;
use serde_json::json;

#[test]
fn historical_leave_line_views_render_for_an_hr_officer() {
    run(|| async {
        let (db, orm) = installed("erp-suite-hr:hr_leave:v1", "hr_leave").await;
        let (_, _, officer, _, _) = attendance::people(&db, &orm).await;
        let mut hr = orm
            .begin(erp_sdk::UserId::new(officer).unwrap())
            .await
            .unwrap();
        // Opening a history form requests both views for each line, even with no history.
        for model in [
            "hr.leave.history.request",
            "hr.leave.history.decision",
            "hr.leave.history.debit",
            "hr.leave.history.activation",
            "hr.leave.history.grant",
        ] {
            super::leave::ui_views(&mut hr, model, &["list", "form"]).await;
        }
        hr.rollback().await.unwrap();
    });
}

#[test]
fn original_leave_replays_signed_decisions_and_validates_entitlements_atomically() {
    run(|| async {
        let db = TestDb::create().await.unwrap();
        let system = system_for_pool(db.pool().clone());
        let init = Box::pin(system.initialize(InitOptions::new().with_skip_auto_install(true)))
            .await
            .unwrap();
        let env = init.orm.env(SUPERUSER_ID, Context::new());
        let installed = Box::pin(
            system.button_immediate_install(&env, &[ModuleName::new("hr_leave").unwrap()]),
        )
        .await
        .unwrap();
        assert!(installed.post_commit.is_clean());
        let orm = policy_orm(&db).await;
        let (company, worker, officer, other, employee) = attendance::people(&db, &orm).await;
        let kind = xid(&db, "hr_leave", "type_annual").await;
        let mut tx = orm
            .begin_with(SUPERUSER_ID, Context::new().with_company_id(company))
            .await
            .unwrap();
        let scope = json!({"company_id":company,"employee_id":employee,"type_id":kind});
        let grant = create(
            &mut tx,
            "hr.leave.allocation",
            named("Closed grant")
                .set_cell("employee_id", Cell::Id(employee))
                .set_cell("company_id", Cell::Id(company))
                .set_cell("type_id", Cell::Id(kind))
                .set_cell("start_on", Cell::Date(date(2026, 1, 1)))
                .set_cell("end_on", Cell::Date(date(2026, 2, 28)))
                .set_cell("minutes", Cell::Int(300)),
        )
        .await;
        let original = json!({"scope":scope,"source":"fixture","source_key":"A1","evidence":"Original partial-day request",
            "start_on":"2026-02-17","end_on":"2026-02-17","state":"approved","source_state":"validated","minutes":120,
            "decisions":[{"source_key":"T1","from_state":"pending","to_state":"accepted","source_actor":"reviewer-A","actor_id":officer,"decided_at":"2026-02-13 09:15:00"}]});
        let refused = json!({"scope":scope,"source":"fixture","source_key":"A2","evidence":"Original second-stage refusal",
            "start_on":"2026-02-17","end_on":"2026-02-17","state":"declined","source_state":"refused","minutes":240,
            "decisions":[{"source_key":"T2","from_state":"pending","to_state":"second review","source_actor":"reviewer-A","decided_at":"2026-02-10 07:54:00"},
                {"source_key":"T3","from_state":"second review","to_state":"refused","source_actor":"reviewer-B","decided_at":"2026-02-12 12:34:56"}]});
        // One hour on 27 February and one on 2 March, after the reconciliation date.
        let spanning = json!({"scope":scope,"source":"fixture","source_key":"A3","evidence":"Original request across the cut-over",
            "start_on":"2026-02-27","end_on":"2026-03-02","state":"approved","source_state":"validated","minutes":120,"decisions":[]});
        let histories = tx.env().records("hr.leave.history.request").unwrap();
        let payloads = vec![
            original.to_string(),
            refused.to_string(),
            spanning.to_string(),
        ];
        let counts =
            |r: &tokio_postgres::Row| (r.get::<_, i64>(0), r.get::<_, i64>(1), r.get::<_, i64>(2));
        let count_sql = "SELECT (SELECT count(*) FROM ir_approval_request),(SELECT count(*) FROM mail_message),(SELECT count(*) FROM hr_leave_slot)";
        let before = counts(&tx.query(count_sql, &[]).await.unwrap()[0]);
        let ids: Vec<i64> = histories
            .call(&mut tx, "restore_originals", (payloads.clone(),))
            .await
            .unwrap();
        assert_eq!(
            ids,
            histories
                .call::<_, Vec<i64>>(&mut tx, "restore_originals", (payloads,))
                .await
                .unwrap()
        );
        let second = histories.browse([ids[1]]).unwrap();
        let stamps = second
            .related(&mut tx, "decision_ids")
            .await
            .unwrap()
            .read(&mut tx, &["source_actor", "decided_at"])
            .await
            .unwrap();
        assert_eq!(stamps.len(), 2);
        assert!(
            stamps
                .iter()
                .any(|r| r.get("source_actor") == Some(&Value::str("reviewer-B"))
                    && r.get("decided_at")
                        == Some(&Value::DateTime(
                            erp_fields::DateTime::parse_odoo("2026-02-12 12:34:56").unwrap()
                        )))
        );
        let activations = tx.env().records("hr.leave.history.activation").unwrap();
        let balance = |date: &str| (company, employee, kind, date.to_string());
        assert_eq!(
            activations
                .call::<_, i64>(&mut tx, "balance_at", balance("2026-02-28"))
                .await
                .unwrap(),
            300
        );
        let receipt = json!({"scope":scope,"source":"fixture","source_key":"cutover","evidence":"Signed leave register",
            "as_of":"2026-02-28","remaining_minutes":600,
            "grants":[{"source_key":"G1","name":"Closed grant","evidence":"Grant A","start_on":"2026-01-01","end_on":"2026-02-28","minutes":300,"allocation_id":grant},
                {"source_key":"G2","name":"Open-ended grant","evidence":"Grant B","start_on":"2026-01-10","end_on":null,"minutes":480}],
            "requests":[{"request_id":ids[0],"days":[{"day":"2026-02-17","minutes":120,"evidence":"Signed two-hour absence"}]},
                {"request_id":ids[2],"days":[{"day":"2026-02-27","minutes":60,"evidence":"Signed hour before the cut-over"}]}]});
        let currency = records(&tx, "res.company", company)
            .cell(&mut tx, "currency_id")
            .await
            .unwrap();
        let foreign = create(
            &mut tx,
            "res.company",
            named("Second leave employer").set_cell("currency_id", currency),
        )
        .await;
        let mut mismatched = original.clone();
        mismatched["scope"]["company_id"] = json!(foreign);
        assert!(
            histories
                .call::<_, i64>(&mut tx, "restore_original", (mismatched.to_string(),))
                .await
                .is_err()
        );
        let mut wrong = receipt.clone();
        wrong["remaining_minutes"] = json!(601);
        let err = activations
            .call::<_, i64>(&mut tx, "reconcile_original", (wrong.to_string(),))
            .await
            .unwrap_err();
        assert!(err.to_string().contains("600 minutes"), "{err}");
        let mut later = receipt.clone();
        later["requests"][1]["days"].as_array_mut().unwrap().push(
            json!({"day":"2026-03-02","minutes":60,"evidence":"Signed hour after the cut-over"}),
        );
        let mut short = receipt.clone();
        short["requests"][0]["days"][0]["minutes"] = json!(60);
        for (charge, advice) in [
            (later, "enter the later days as a live leave request"),
            (short, "must add up to the archived approved duration"),
        ] {
            let err = activations
                .call::<_, i64>(&mut tx, "reconcile_original", (charge.to_string(),))
                .await
                .unwrap_err();
            assert!(err.to_string().contains(advice), "{err}");
        }
        let mut refused_charge = receipt.clone();
        refused_charge["requests"][0]["request_id"] = json!(ids[1]);
        assert!(
            activations
                .call::<_, i64>(&mut tx, "reconcile_original", (refused_charge.to_string(),))
                .await
                .is_err()
        );
        let bad=tx.query("SELECT (SELECT count(*) FROM hr_leave_history_debit),(SELECT count(*) FROM hr_leave_history_grant),(SELECT count(*) FROM hr_leave_history_activation)",&[]).await.unwrap();
        assert_eq!(counts(&bad[0]), (0, 0, 0));
        let id = activations
            .call::<_, i64>(&mut tx, "reconcile_original", (receipt.to_string(),))
            .await
            .unwrap();
        assert_eq!(
            id,
            activations
                .call::<_, i64>(&mut tx, "reconcile_original", (receipt.to_string(),))
                .await
                .unwrap()
        );
        assert_eq!(
            activations
                .call::<_, i64>(&mut tx, "balance_at", balance("2026-02-28"))
                .await
                .unwrap(),
            600
        );
        assert_eq!(
            activations
                .call::<_, i64>(&mut tx, "balance_at", balance("2026-03-01"))
                .await
                .unwrap(),
            480
        );
        let adopted = records(&tx, "hr.leave.allocation", grant);
        let vals = RawVals::new().set_cell("minutes", Cell::Int(600));
        assert_eq!(
            tx.savepoint(async |tx| adopted.write(tx, vals).await)
                .await
                .unwrap_err()
                .kind(),
            ErrorKind::Validation
        );
        assert_eq!(
            tx.savepoint(async |tx| adopted.unlink(tx).await)
                .await
                .unwrap_err()
                .kind(),
            ErrorKind::Validation
        );
        let mut duplicate = receipt.clone();
        duplicate["source_key"] = json!("different-cutoff");
        duplicate["grants"] = json!([]);
        let e = activations
            .call::<_, i64>(&mut tx, "reconcile_original", (duplicate.to_string(),))
            .await
            .unwrap_err();
        assert!(e.to_string().contains("already been charged"), "{e}");
        assert_eq!(counts(&tx.query(count_sql, &[]).await.unwrap()[0]), before);
        let changed = histories
            .call::<_, i64>(
                &mut tx,
                "restore_original",
                (original.to_string().replace("validated", "other"),),
            )
            .await
            .unwrap_err();
        assert!(changed.to_string().contains("different recorded evidence"));
        let hr_first = create(
            &mut tx,
            "hr.leave.type",
            named("HR decision")
                .set_cell("company_id", Cell::Id(company))
                .set_cell("hr_first", Cell::Bool(true))
                .set_cell("needs_balance", Cell::Bool(false)),
        )
        .await;
        let manager: i64 = tx
            .query(
                "SELECT id::bigint FROM hr_employee WHERE user_id=$1 AND company_id=$2",
                &[&other, &company],
            )
            .await
            .unwrap()[0]
            .get(0);
        let schedule = xid(&db, "hr_leave", "office_schedule").await;
        records(&tx, "hr.employee", employee)
            .write(
                &mut tx,
                RawVals::new()
                    .set_cell("parent_id", Cell::Id(manager))
                    .set_cell("work_schedule_id", Cell::Id(schedule)),
            )
            .await
            .unwrap();
        tx.commit().await.unwrap();
        drop(tx);
        let mut employee_tx = orm
            .begin_with(
                erp_orm::UserId::new(worker).unwrap(),
                Context::new().with_company_id(company),
            )
            .await
            .unwrap();
        assert!(
            employee_tx
                .env()
                .records("hr.leave.history.request")
                .unwrap()
                .call::<_, i64>(
                    &mut employee_tx,
                    "restore_original",
                    (original.to_string(),)
                )
                .await
                .is_err()
        );
        assert!(
            employee_tx
                .env()
                .records("hr.leave.history.activation")
                .unwrap()
                .call::<_, i64>(&mut employee_tx, "balance_at", balance("2026-03-01"))
                .await
                .is_err()
        );
        employee_tx.rollback().await.unwrap();
        drop(employee_tx);
        let mut requester = orm
            .begin(erp_sdk::UserId::new(worker).unwrap())
            .await
            .unwrap();
        let req = create(
            &mut requester,
            "hr.leave.request",
            named("HR-only review")
                .set_cell("employee_id", Cell::Id(employee))
                .set_cell("type_id", Cell::Id(hr_first))
                .set_cell("start_on", Cell::Date(date(2026, 2, 17)))
                .set_cell("end_on", Cell::Date(date(2026, 2, 17))),
        )
        .await;
        // Two of the eight hours are charged original leave: a full day no longer fits, half does.
        let overlap = call(&mut requester, "hr.leave.request", req, "action_submit")
            .await
            .unwrap_err();
        assert!(
            overlap.message().contains("already has approved leave"),
            "{overlap}"
        );
        records(&requester, "hr.leave.request", req)
            .write(
                &mut requester,
                RawVals::new().set_cell("unit", Cell::Str("am".into())),
            )
            .await
            .unwrap();
        call(&mut requester, "hr.leave.request", req, "action_submit")
            .await
            .unwrap();
        requester.commit().await.unwrap();
        drop(requester);
        let mut line_manager = orm
            .begin(erp_sdk::UserId::new(other).unwrap())
            .await
            .unwrap();
        assert!(
            call(&mut line_manager, "hr.leave.request", req, "action_approve")
                .await
                .is_err()
        );
        line_manager.rollback().await.unwrap();
        drop(line_manager);
        let mut hr = orm
            .begin(erp_sdk::UserId::new(officer).unwrap())
            .await
            .unwrap();
        for model in ["hr.leave.history.request", "hr.leave.history.activation"] {
            super::leave::ui_views(&mut hr, model, &["list", "form"]).await;
        }
        call(&mut hr, "hr.leave.request", req, "action_approve")
            .await
            .unwrap();
        assert_eq!(
            cell(&mut hr, "hr.leave.request", req, "state").await,
            Cell::Str("approved".into())
        );
        hr.commit().await.unwrap();
    });
}
