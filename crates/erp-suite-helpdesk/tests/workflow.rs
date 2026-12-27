// SPDX-License-Identifier: MIT OR Apache-2.0
//! Exercise the real ticket create/write methods and the routing/SLA changes they own.
#![allow(
    clippy::unwrap_used,
    clippy::panic,
    reason = "installed database assertions"
)]
mod common;

use erp_fields::{Cell, RecId};
use erp_orm::{
    BeginOptions, Command, OperationIdentity, Orm, RawVals, Records, SUPERUSER_ID, Transaction,
    UserId,
};

async fn xid(tx: &mut Transaction, module: &str, name: &str) -> i64 {
    tx.query(
        "SELECT res_id::int8 FROM ir_model_data WHERE module=$1::text AND name=$2::text",
        &[&module, &name],
    )
    .await
    .unwrap()[0]
        .get(0)
}
async fn new_ticket(tx: &mut Transaction, team: i64, title: &str, tag: Option<i64>) -> Records {
    let mut row = RawVals::new()
        .set_cell("name", Cell::Str(title.into()))
        .set_cell("team_id", Cell::Id(team));
    if let Some(tag) = tag {
        row = row.set_commands("tag_ids", [Command::link(RecId::from_real(tag).unwrap())]);
    }
    tx.env()
        .records("helpdesk.ticket")
        .unwrap()
        .create(tx, vec![row])
        .await
        .unwrap()
}
fn links(ids: &[i64]) -> [Command; 1] {
    [Command::set(
        ids.iter().map(|n| RecId::from_real(*n).unwrap()),
    )]
}

async fn begin(orm: &Orm, uid: i64) -> Transaction {
    let options = BeginOptions::new(UserId::new(uid).unwrap())
        .operation_identity(OperationIdentity::generate().unwrap());
    orm.begin_opts(options).await.unwrap()
}

#[test]
fn routes_eligible_agents_and_retains_the_completed_cycle_on_reopen() {
    common::run(|| async {
        let (db, installed) = common::installed(&["helpdesk"], false).await;
        let mut tx = erp_testkit::begin_audited_fixture(&installed, SUPERUSER_ID)
            .await
            .unwrap();
        let team_id = xid(&mut tx, "helpdesk", "team_support").await;
        let team = tx
            .env()
            .records("helpdesk.team")
            .unwrap()
            .browse([team_id])
            .unwrap();
        let company = xid(&mut tx, "base", "main_company").await;
        let agent_group = xid(&mut tx, "helpdesk", "group_helpdesk_agent").await;
        let internal_group = xid(&mut tx, "base", "group_user").await;
        common::ensure_admin(&mut tx, company).await;
        let manager_group = xid(&mut tx, "helpdesk", "group_helpdesk_manager").await;
        let users = [
            ("Alex Support", agent_group),
            ("Charlie Support", agent_group),
            ("Staffing manager", manager_group),
        ]
        .into_iter()
        .map(|(name, role)| {
            RawVals::new()
                .set_cell("name", Cell::Str(name.into()))
                .set_cell("login", Cell::Str(name.into()))
                .set_cell("company_id", Cell::Id(company))
                .set_commands("company_ids", links(&[company]))
                .set_commands("group_ids", links(&[internal_group, role]))
        });
        let agents = tx
            .env()
            .records("res.users")
            .unwrap()
            .create(&mut tx, users.collect())
            .await
            .unwrap()
            .ids();
        team.write(
            &mut tx,
            RawVals::new().set_commands("member_ids", links(&agents[..2])),
        )
        .await
        .unwrap();
        let tags = tx.env().records("helpdesk.tag").unwrap();
        let no_match = tags
            .create(
                &mut tx,
                vec![
                    RawVals::new()
                        .set_cell("name", Cell::Str("Unstaffed specialty".into()))
                        .set_cell("team_id", Cell::Id(team_id)),
                ],
            )
            .await
            .unwrap()
            .int()
            .unwrap();
        let specialist = tags
            .create(
                &mut tx,
                vec![
                    RawVals::new()
                        .set_cell("name", Cell::Str("Warranty".into()))
                        .set_cell("team_id", Cell::Id(team_id))
                        .set_commands("agent_ids", links(&[agents[1]])),
                ],
            )
            .await
            .unwrap()
            .int()
            .unwrap();

        // a date in the ticket number is the day of the company, here one that is not the day in UTC
        tx.execute(
            "UPDATE ir_sequence SET prefix='%(year)s-%(month)s-%(day)s/' WHERE code='helpdesk.ticket'",
            &[],
        )
        .await
        .unwrap();
        tx.execute(
            "UPDATE res_company SET tz=CASE WHEN extract(hour FROM now() AT TIME ZONE 'UTC')>=10
                THEN 'Pacific/Kiritimati' ELSE 'Pacific/Pago_Pago' END WHERE id=$1",
            &[&company],
        )
        .await
        .unwrap();
        tx.commit().await.unwrap();
        drop(tx);
        let orm = common::policy_orm(&db, &installed).await;
        let mut tx = begin(&orm, agents[0]).await;
        let a = new_ticket(&mut tx, team_id, "Routine enquiry", None).await;
        let day: String = tx
            .query(
                "SELECT to_char(now() AT TIME ZONE tz,'YYYY-MM-DD/') FROM res_company WHERE id=$1",
                &[&company],
            )
            .await
            .unwrap()[0]
            .get(0);
        assert!(
            matches!(a.cell(&mut tx,"reference").await.unwrap(),Cell::Str(s) if s.starts_with(&day)),
            "the number starts with {day}"
        );
        let b = new_ticket(&mut tx, team_id, "Shipping enquiry", None).await;
        assert_eq!(
            a.cell(&mut tx, "user_id").await.unwrap(),
            Cell::Id(agents[0])
        );
        assert_eq!(
            b.cell(&mut tx, "user_id").await.unwrap(),
            Cell::Id(agents[1])
        );
        assert_ne!(
            a.cell(&mut tx, "reference").await.unwrap(),
            b.cell(&mut tx, "reference").await.unwrap()
        );
        let specific = new_ticket(&mut tx, team_id, "Warranty repair", Some(specialist)).await;
        assert_eq!(
            specific.cell(&mut tx, "user_id").await.unwrap(),
            Cell::Id(agents[1])
        );
        let unassigned = new_ticket(&mut tx, team_id, "New specialty", Some(no_match)).await;
        assert_eq!(
            unassigned.cell(&mut tx, "user_id").await.unwrap(),
            Cell::Null
        );
        assert!(
            matches!(unassigned.cell(&mut tx,"assignment_reason").await.unwrap(),Cell::Str(s) if s.contains("Triage"))
        );
        assert!(
            tx.savepoint(async |tx| a
                .write(tx, RawVals::new().set_cell("rating", Cell::Int(5)))
                .await)
                .await
                .is_err()
        );
        assert_eq!(
            a.cell(&mut tx, "first_response_at").await.unwrap(),
            Cell::Null
        );
        let ticket_id = a.int().unwrap();
        let unverified = tx
            .savepoint(async |tx| {
                tx.env()
                    .records("helpdesk.ticket")?
                    .call::<_, erp_fields::Value>(
                        tx,
                        "agent_reply",
                        (
                            ticket_id,
                            "A public response".to_owned(),
                            String::new(),
                            String::new(),
                        ),
                    )
                    .await
            })
            .await
            .unwrap_err();
        assert!(
            unverified.message().contains("reporting customer"),
            "{unverified:?}"
        );
        assert_eq!(
            a.cell(&mut tx, "first_response_at").await.unwrap(),
            Cell::Null
        );
        let waiting = xid(&mut tx, "helpdesk", "stage_waiting").await;
        a.write(
            &mut tx,
            RawVals::new().set_cell("stage_id", Cell::Id(waiting)),
        )
        .await
        .unwrap();
        assert!(matches!(
            a.cell(&mut tx, "paused_at").await.unwrap(),
            Cell::DateTime(_)
        ));
        a.call::<(), ()>(&mut tx, "action_resolve", ())
            .await
            .unwrap();
        assert!(
            matches!(a.cell(&mut tx,"state").await.unwrap(),Cell::Str(s) if s.as_ref()=="resolved")
        );
        assert_eq!(
            a.cell(&mut tx, "first_response_at").await.unwrap(),
            Cell::Null
        );
        assert_eq!(a.cell(&mut tx, "next_update_at").await.unwrap(), Cell::Null);
        let cycles = a.related(&mut tx, "cycle_ids").await.unwrap();
        assert_eq!(cycles.len(), 1);
        a.call::<(), ()>(&mut tx, "action_reopen", ())
            .await
            .unwrap();
        assert!(
            matches!(a.cell(&mut tx,"state").await.unwrap(),Cell::Str(s) if s.as_ref()=="open")
        );
        assert_eq!(
            a.related(&mut tx, "cycle_ids").await.unwrap().ids(),
            cycles.ids()
        );
        assert!(matches!(
            a.cell(&mut tx, "next_update_at").await.unwrap(),
            Cell::DateTime(_)
        ));
        assert_eq!(a.cell(&mut tx, "resolved_at").await.unwrap(), Cell::Null);
        let unassigned_id = unassigned.int().unwrap();
        tx.commit().await.unwrap();
        drop(tx);

        // Two agents click Take on the same unassigned row. The winner's commit happens
        // inside each future so the other call can resume after the row lock is released.
        let take = |uid| {
            let orm = orm.clone();
            async move {
                let mut tx = begin(&orm, uid).await;
                let row = tx
                    .env()
                    .records("helpdesk.ticket")
                    .unwrap()
                    .browse([unassigned_id])
                    .unwrap();
                let result = row.call::<(), ()>(&mut tx, "action_take", ()).await;
                if result.is_ok() {
                    tx.commit().await.unwrap();
                } else {
                    tx.rollback().await.unwrap();
                }
                result
            }
        };
        let (a, b) = tokio::join!(take(agents[0]), take(agents[1]));
        assert_ne!(
            a.is_ok(),
            b.is_ok(),
            "exactly one agent takes the ticket: {a:?}, {b:?}"
        );
        let mut tx = orm.begin(SUPERUSER_ID).await.unwrap();
        let winner = if a.is_ok() { agents[0] } else { agents[1] };
        let row = tx
            .env()
            .records("helpdesk.ticket")
            .unwrap()
            .browse([unassigned_id])
            .unwrap();
        assert_eq!(
            row.cell(&mut tx, "user_id").await.unwrap(),
            Cell::Id(winner)
        );
        tx.rollback().await.unwrap();
        drop(tx);
        let mut tx = begin(&orm, agents[2]).await;
        let tag = tx
            .env()
            .records("helpdesk.tag")
            .unwrap()
            .browse([no_match])
            .unwrap();
        let picker: erp_fields::Value = tag.call(&mut tx, "action_staff", ()).await.unwrap();
        tx.env()
            .records("helpdesk.staff.change")
            .unwrap()
            .call::<_, erp_fields::Value>(
                &mut tx,
                "erp_normalize_action_result",
                (1_u64, picker.clone()),
            )
            .await
            .unwrap();
        let erp_fields::Value::Json(doc) = picker else {
            panic!("expected the staff picker")
        };
        assert!(doc.get("context").is_none());
        let change = tx
            .env()
            .records("helpdesk.staff.change")
            .unwrap()
            .browse([doc["res_id"].as_i64().unwrap()])
            .unwrap();
        let Cell::Str(raw) = change.cell(&mut tx, "directory").await.unwrap() else {
            panic!("missing scoped directory")
        };
        let choices: erp_fields::serde_json::Value =
            erp_fields::serde_json::from_str(&raw).unwrap();
        assert!(
            choices
                .as_array()
                .unwrap()
                .iter()
                .any(
                    |pair| pair[0].as_str() == Some(agents[1].to_string().as_str())
                        && pair[1].as_str() == Some("Charlie Support")
                )
        );
        change
            .write(
                &mut tx,
                RawVals::new().set_cell("agent_key", Cell::Str(agents[1].to_string().into())),
            )
            .await
            .unwrap();
        change
            .call::<_, erp_fields::Value>(&mut tx, "action_apply", ())
            .await
            .unwrap();
        assert_eq!(
            tag.sudo(true)
                .related(&mut tx, "agent_ids")
                .await
                .unwrap()
                .ids(),
            vec![agents[1]]
        );
        change
            .write(&mut tx, RawVals::new().set_cell("remove", Cell::Bool(true)))
            .await
            .unwrap();
        change
            .call::<_, erp_fields::Value>(&mut tx, "action_apply", ())
            .await
            .unwrap();
        assert!(
            tag.sudo(true)
                .related(&mut tx, "agent_ids")
                .await
                .unwrap()
                .is_empty()
        );
        tx.commit().await.unwrap();
        drop(tx);
        let mut tx = begin(&orm, agents[0]).await;
        let ticket = tx
            .env()
            .records("helpdesk.ticket")
            .unwrap()
            .browse([unassigned_id])
            .unwrap();
        let picker: erp_fields::Value = ticket.call(&mut tx, "action_staff", ()).await.unwrap();
        tx.env()
            .records("helpdesk.staff.change")
            .unwrap()
            .call::<_, erp_fields::Value>(
                &mut tx,
                "erp_normalize_action_result",
                (1_u64, picker.clone()),
            )
            .await
            .unwrap();
        let erp_fields::Value::Json(doc) = picker else {
            panic!("expected the staff picker")
        };
        let change = tx
            .env()
            .records("helpdesk.staff.change")
            .unwrap()
            .browse([doc["res_id"].as_i64().unwrap()])
            .unwrap();
        assert_eq!(
            change.cell(&mut tx, "ticket_id").await.unwrap(),
            Cell::Id(unassigned_id)
        );
        change
            .write(
                &mut tx,
                RawVals::new().set_cell("agent_key", Cell::Str(agents[1].to_string().into())),
            )
            .await
            .unwrap();
        change
            .call::<_, erp_fields::Value>(&mut tx, "action_apply", ())
            .await
            .unwrap();
        assert_eq!(
            ticket.cell(&mut tx, "user_id").await.unwrap(),
            Cell::Id(agents[1])
        );
        let team = tx
            .env()
            .records("helpdesk.team")
            .unwrap()
            .browse([team_id])
            .unwrap();
        assert!(
            team.call::<_, erp_fields::Value>(&mut tx, "action_staff", ())
                .await
                .is_err()
        );
        tx.rollback().await.unwrap();
    });
}
