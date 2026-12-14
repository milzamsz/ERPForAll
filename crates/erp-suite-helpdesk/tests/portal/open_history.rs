// SPDX-License-Identifier: MIT OR Apache-2.0
use super::*;

async fn restore(tx: &mut Transaction, original: &Json) -> erp_fields::Result<Json> {
    call(
        tx,
        "restore_open_history",
        &[("original", Value::Str(original.to_string().into()))],
    )
    .await
}

#[test]
fn restored_open_cases_keep_their_original_clocks_until_a_real_service_action() {
    common::run(|| async {
        let (db, installed) = common::installed(&["helpdesk"], false).await;
        let mut tx = erp_testkit::begin_audited_fixture(&installed, SUPERUSER_ID)
            .await
            .unwrap();
        let company = xid(&mut tx, "base", "main_company").await;
        common::ensure_admin(&mut tx, company).await;
        let team = xid(&mut tx, "helpdesk", "team_support").await;
        let open = xid(&mut tx, "helpdesk", "stage_open").await;
        let waiting = xid(&mut tx, "helpdesk", "stage_waiting").await;
        let resolved = xid(&mut tx, "helpdesk", "stage_resolved").await;
        let manager_group = xid(&mut tx, "helpdesk", "group_helpdesk_manager").await;
        let agent_group = xid(&mut tx, "helpdesk", "group_helpdesk_agent").await;
        let portal = xid(&mut tx, "base", "group_portal").await;
        let org = create(
            &mut tx,
            "res.partner",
            RawVals::new().set_cell("name", Cell::Str("Support customer".into())),
        )
        .await;
        let (manager, _) = user(&mut tx, "restore-manager", company, org, manager_group).await;
        let (agent, _) = user(&mut tx, "restore-agent", company, org, agent_group).await;
        let (customer, contact) = user(&mut tx, "service-contact", company, org, portal).await;
        let (outsider, _) = user(&mut tx, "other-contact", company, org, portal).await;
        tx.commit().await.unwrap();
        let orm = common::policy_orm(&db, &installed).await;
        let input = serde_json::json!({
            "source": "prior desk", "key": "case-17", "reference": "SRC-17", "name": "Awaiting support",
            "company_id": company, "team_id": team, "stage_id": open, "original_stage": "Work started",
            "priority": "2", "partner_id": contact, "organization_id": org,
            "opened_at": "2024-03-04 09:00:00", "response_due_at": "2024-03-05 12:00:00",
            "resolution_due_at": "2024-03-08 16:00:00",
            "service_clock": {
                "state": "open", "sla_team_id": team, "response_started_at": "2024-03-04 09:00:00",
                "cycle_started_at": "2024-03-05 10:00:00", "paused_seconds": 0,
                "risk_at": "2024-03-05 11:45:00", "next_update_at": "2024-03-05 13:00:00",
                "next_action": "Confirm the replacement"
            },
            "events": [{"key": "evt-1", "kind": "reopened", "at": "2024-03-05 10:00:00", "actor_id": agent}]
        });
        for uid in [agent, customer] {
            let mut tx = start(&orm, uid).await;
            assert_eq!(
                restore(&mut tx, &input).await.unwrap_err().kind(),
                ErrorKind::Access
            );
        }
        let mut tx = start(&orm, manager).await;
        for (path, value) in [
            ("/resolution_due_at", Json::Null),
            ("/stage_id", resolved.into()),
            ("/service_clock/state", "new".into()),
            ("/service_clock/paused_seconds", (-1).into()),
            ("/service_clock/sla_team_id", 999999.into()),
            (
                "/service_clock/response_started_at",
                "2024-02-01 08:00:00".into(),
            ),
        ] {
            let mut invalid = input.clone();
            *invalid.pointer_mut(path).unwrap() = value;
            assert!(restore(&mut tx, &invalid).await.is_err(), "accepted {path}");
        }
        let mut wrong_company = input.clone();
        wrong_company["company_id"] = 999_999.into();
        assert_eq!(
            restore(&mut tx, &wrong_company).await.unwrap_err().kind(),
            ErrorKind::Access
        );
        let mut invalid = input.clone();
        invalid["user_id"] = customer.into();
        assert_eq!(
            restore(&mut tx, &invalid).await.unwrap_err().kind(),
            ErrorKind::Validation
        );
        let id = restore(&mut tx, &input).await.unwrap().as_i64().unwrap();
        assert_eq!(restore(&mut tx, &input).await.unwrap(), id);
        let row = tx
            .env()
            .records("helpdesk.ticket")
            .unwrap()
            .browse([id])
            .unwrap();
        for field in [
            "opened_at",
            "response_due_at",
            "resolution_due_at",
            "response_started_at",
            "cycle_started_at",
            "risk_at",
            "next_update_at",
        ] {
            let raw = input.get(field).unwrap_or(&input["service_clock"][field]);
            assert_eq!(
                row.cell(&mut tx, field).await.unwrap(),
                Cell::DateTime(erp_fields::DateTime::parse_odoo(raw.as_str().unwrap()).unwrap())
            );
        }
        assert_eq!(row.cell(&mut tx, "user_id").await.unwrap(), Cell::Null);
        let mut pending = input.clone();
        pending["key"] = "case-18".into();
        pending["reference"] = "SRC-18".into();
        pending["stage_id"] = waiting.into();
        pending["service_clock"]["state"] = "waiting".into();
        pending["first_response_at"] = "2024-03-04 09:09:00".into();
        pending["service_clock"]["first_response_minutes"] = 9.into();
        pending["service_clock"]["paused_at"] = "2024-03-05 10:03:00".into();
        pending["service_clock"]["paused_seconds"] = 120.into();
        let mut missing_pause = pending.clone();
        missing_pause["service_clock"]["paused_at"] = Json::Null;
        assert_eq!(
            restore(&mut tx, &missing_pause).await.unwrap_err().kind(),
            ErrorKind::Validation
        );
        let second = restore(&mut tx, &pending).await.unwrap().as_i64().unwrap();
        let live = tx
            .env()
            .records("helpdesk.ticket")
            .unwrap()
            .browse([second])
            .unwrap();
        assert_eq!(
            live.cell(&mut tx, "first_response_minutes").await.unwrap(),
            Cell::Int(9)
        );
        assert_eq!(
            live.cell(&mut tx, "response_met").await.unwrap(),
            Cell::Bool(true)
        );
        assert_eq!(
            live.cell(&mut tx, "paused_seconds").await.unwrap(),
            Cell::Int(120)
        );
        let ids = vec![id, second];
        let side_effects: i64 = tx.query(
            "SELECT (SELECT count(*) FROM mail_message WHERE model='helpdesk.ticket' AND res_id=ANY($1::bigint[]))
                  + (SELECT count(*) FROM helpdesk_update WHERE ticket_id=ANY($1::bigint[]))
                  + (SELECT count(*) FROM helpdesk_sla_cycle WHERE ticket_id=ANY($1::bigint[]))
                  + (SELECT count(*) FROM mail_outgoing WHERE source_model='helpdesk.ticket' AND source_id=ANY($1::bigint[]))",
            &[&ids],
        ).await.unwrap()[0].get(0);
        assert_eq!(side_effects, 0);
        tx.commit().await.unwrap();
        let mut tx = start(&orm, outsider).await;
        assert_eq!(
            call(&mut tx, "portal_detail", &[("ticket_id", id.into())])
                .await
                .unwrap_err()
                .kind(),
            ErrorKind::Access
        );
        drop(tx);
        let mut tx = start(&orm, customer).await;
        let detail = call(&mut tx, "portal_detail", &[("ticket_id", id.into())])
            .await
            .unwrap();
        assert_eq!(detail["state"], "open");
        assert!(!detail.to_string().contains("evt-1"));
        let reply = call(
            &mut tx,
            "portal_reply",
            &[
                ("ticket_id", second.into()),
                ("body", "Here is the requested information".into()),
                ("filename", "".into()),
                ("content", "".into()),
            ],
        )
        .await
        .unwrap();
        assert_eq!(reply["state"], "open");
        tx.commit().await.unwrap();
        let mut tx = start(&orm, manager).await;
        let row = tx
            .env()
            .records("helpdesk.ticket")
            .unwrap()
            .browse([id])
            .unwrap();
        let resumed = tx
            .env()
            .records("helpdesk.ticket")
            .unwrap()
            .browse([second])
            .unwrap();
        assert_eq!(
            resumed.cell(&mut tx, "paused_at").await.unwrap(),
            Cell::Null
        );
        assert_eq!(
            resumed
                .cell(&mut tx, "first_response_minutes")
                .await
                .unwrap(),
            Cell::Int(9)
        );
        assert!(
            matches!(resumed.cell(&mut tx,"paused_seconds").await.unwrap(), Cell::Int(seconds) if seconds > 120)
        );
        row.call::<(), ()>(&mut tx, "action_resolve", ())
            .await
            .unwrap();
        assert_eq!(
            row.cell(&mut tx, "state").await.unwrap(),
            Cell::Str("resolved".into())
        );
        let cycles = row.related(&mut tx, "cycle_ids").await.unwrap();
        assert_eq!(cycles.len(), 1);
        assert_eq!(
            cycles.cell(&mut tx, "started_at").await.unwrap(),
            row.cell(&mut tx, "cycle_started_at").await.unwrap()
        );
        assert_eq!(
            cycles.cell(&mut tx, "due_at").await.unwrap(),
            row.cell(&mut tx, "resolution_due_at").await.unwrap()
        );
        assert_eq!(restore(&mut tx, &input).await.unwrap(), id);
        assert_eq!(
            row.cell(&mut tx, "state").await.unwrap(),
            Cell::Str("resolved".into())
        );
        let mut conflict = input.clone();
        conflict["service_clock"]["next_action"] = "Different commitment".into();
        assert_eq!(
            restore(&mut tx, &conflict).await.unwrap_err().kind(),
            ErrorKind::Validation
        );
        assert!(
            matches!(row.cell(&mut tx,"original_history").await.unwrap(),Cell::Json(history) if *history==input)
        );
    });
}
