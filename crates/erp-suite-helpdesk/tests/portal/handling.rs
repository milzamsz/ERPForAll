// SPDX-License-Identifier: MIT OR Apache-2.0
//! Who handles a ticket, and by when, after its reporter answers or reopens it.
use super::employees::{World, browse, employee, reply, world};
use super::*;
use erp_sdk::prelude::Domain;

/// Give the desk exactly these agents.
async fn staff(w: &World, members: &[i64]) {
    let mut tx = erp_testkit::begin_audited_fixture(&w.orm, SUPERUSER_ID)
        .await
        .unwrap();
    let members = members
        .iter()
        .map(|id| RecId::from_real(*id).unwrap())
        .collect();
    browse(&tx, "helpdesk.team", w.desk)
        .write(
            &mut tx,
            RawVals::new().set_commands("member_ids", [Command::Set(members)]),
        )
        .await
        .unwrap();
    tx.commit().await.unwrap();
}

/// Move the ticket to the stage with this XML ID as its agent.
async fn stage(w: &World, ticket: i64, stage: &str) {
    let mut tx = start(&w.orm, w.agent.0).await;
    let stage = xid(&mut tx, "helpdesk", stage).await;
    browse(&tx, "helpdesk.ticket", ticket)
        .write(
            &mut tx,
            RawVals::new().set_cell("stage_id", Cell::Id(stage)),
        )
        .await
        .unwrap();
    tx.commit().await.unwrap();
}

/// One public message of the reporter or, with "agent_reply", of the agent.
async fn say(w: &World, method: &str, ticket: i64) {
    let uid = if method == "agent_reply" {
        w.agent.0
    } else {
        w.writer
    };
    let mut tx = start(&w.orm, uid).await;
    reply(&mut tx, method, ticket, "It still fails.")
        .await
        .unwrap();
    tx.commit().await.unwrap();
}

async fn cell(w: &World, ticket: i64, field: &str) -> Cell {
    let mut tx = w.orm.begin(SUPERUSER_ID).await.unwrap();
    browse(&tx, "helpdesk.ticket", ticket)
        .cell(&mut tx, field)
        .await
        .unwrap()
}

#[test]
fn a_returning_ticket_leaves_an_agent_who_left_the_team() {
    common::run(|| async {
        let w = world().await;
        let mut tx = erp_testkit::begin_audited_fixture(&w.orm, SUPERUSER_ID)
            .await
            .unwrap();
        let company = xid(&mut tx, "base", "main_company").await;
        let agents = xid(&mut tx, "helpdesk", "group_helpdesk_agent").await;
        let (successor, _) = employee(&mut tx, "successor", &[company], agents).await;
        tx.commit().await.unwrap();
        drop(tx);
        staff(&w, &[w.agent.0]).await;
        let (closed, waiting) = (w.ticket().await, w.ticket().await);
        assert_eq!(cell(&w, closed, "user_id").await, Cell::Id(w.agent.0));

        // An owner who still belongs to the team keeps the ticket.
        stage(&w, closed, "stage_resolved").await;
        reopen(&w, closed).await;
        assert_eq!(cell(&w, closed, "user_id").await, Cell::Id(w.agent.0));

        stage(&w, closed, "stage_resolved").await;
        stage(&w, waiting, "stage_waiting").await;
        staff(&w, &[successor]).await;
        reopen(&w, closed).await;
        assert_eq!(cell(&w, closed, "user_id").await, Cell::Id(successor));

        // Without anybody to take it, it shows up in Unassigned.
        staff(&w, &[]).await;
        say(&w, "portal_reply", waiting).await;
        assert_eq!(cell(&w, waiting, "state").await, Cell::Str("open".into()));
        assert_eq!(cell(&w, waiting, "user_id").await, Cell::Null);
        let reason = cell(&w, waiting, "assignment_reason").await;
        assert!(
            matches!(&reason, Cell::Str(why) if why.starts_with("Triage required")),
            "{reason:?}"
        );
    });
}

async fn reopen(w: &World, ticket: i64) {
    let mut tx = start(&w.orm, w.writer).await;
    call(&mut tx, "portal_reopen", &[("ticket_id", ticket.into())])
        .await
        .unwrap();
    tx.commit().await.unwrap();
}

#[test]
fn the_queue_shows_a_ticket_until_the_reporter_is_answered() {
    common::run(|| async {
        let w = world().await;
        let (ticket, silent) = (w.ticket().await, w.ticket().await);
        assert!(replied(&w).await.is_empty());
        say(&w, "agent_reply", ticket).await;
        say(&w, "agent_reply", silent).await;
        assert!(replied(&w).await.is_empty());

        // The ticket stays in progress, so its stage says nothing about the answer.
        say(&w, "portal_reply", ticket).await;
        assert_eq!(cell(&w, ticket, "state").await, Cell::Str("open".into()));
        assert_eq!(replied(&w).await, [ticket]);

        // A second message may precede the first response from support.
        let unanswered = w.ticket().await;
        say(&w, "portal_reply", unanswered).await;
        assert_eq!(cell(&w, unanswered, "first_response_at").await, Cell::Null);
        assert!(replied(&w).await.contains(&unanswered));

        // An installation that had these conversations before the upgrade shows both.
        let mut tx = erp_testkit::begin_audited_fixture(&w.orm, SUPERUSER_ID)
            .await
            .unwrap();
        tx.execute("UPDATE helpdesk_ticket SET customer_replied=false", &[])
            .await
            .unwrap();
        upgrade(&mut tx).await;
        tx.commit().await.unwrap();
        drop(tx);
        let mut waiting = replied(&w).await;
        waiting.sort_unstable();
        assert_eq!(waiting, [ticket, unanswered]);
        say(&w, "agent_reply", unanswered).await;
        assert_eq!(replied(&w).await, [ticket]);

        say(&w, "agent_reply", ticket).await;
        assert!(replied(&w).await.is_empty());
        say(&w, "portal_reply", ticket).await;
        stage(&w, ticket, "stage_resolved").await;
        assert_eq!(
            cell(&w, ticket, "customer_replied").await,
            Cell::Bool(false)
        );
    });
}

/// What the upgrade does to the tickets that are already there.
async fn upgrade(tx: &mut Transaction) {
    let script = include_str!("../../../../addons/helpdesk/migrations/1.10/post-tickets.sql");
    for step in script.split_inclusive(";\n") {
        tx.execute(step, &[]).await.unwrap();
    }
}

/// The tickets that the "Customer replied" filter and count of the queue show an agent.
async fn replied(w: &World) -> Vec<i64> {
    let mut tx = start(&w.orm, w.agent.0).await;
    let view = tx.env().records("helpdesk.ticket").unwrap();
    let domain = serde_json::json!([["customer_replied", "=", true], ["state", "!=", "resolved"]]);
    view.search(&mut tx, &Domain::from_json(&domain).unwrap())
        .await
        .unwrap()
        .ids()
}

/// Pretend that support owed the update on this ticket since yesterday.
async fn overdue(w: &World, ticket: i64) {
    let mut tx = erp_testkit::begin_audited_fixture(&w.orm, SUPERUSER_ID)
        .await
        .unwrap();
    tx.execute(
        "UPDATE helpdesk_ticket SET next_update_at=timezone('UTC',now())-interval '1 day' WHERE id=$1",
        &[&ticket],
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
}

#[test]
fn support_owes_no_update_while_the_customer_has_to_answer() {
    common::run(|| async {
        let w = world().await;
        let ticket = w.ticket().await;
        let due = |cell: Cell| match cell {
            Cell::DateTime(at) => Some(at > erp_fields::DateTime::now()),
            _ => None,
        };
        say(&w, "agent_reply", ticket).await;
        assert_eq!(due(cell(&w, ticket, "next_update_at").await), Some(true));

        stage(&w, ticket, "stage_waiting").await;
        assert_eq!(cell(&w, ticket, "next_update_at").await, Cell::Null);
        say(&w, "agent_reply", ticket).await;
        assert_eq!(cell(&w, ticket, "next_update_at").await, Cell::Null);

        // The upgrade clears the reminder of a ticket that waits already. The answer starts a new
        // one, also on a restored ticket that still has an old date.
        overdue(&w, ticket).await;
        let mut tx = erp_testkit::begin_audited_fixture(&w.orm, SUPERUSER_ID)
            .await
            .unwrap();
        upgrade(&mut tx).await;
        let row = browse(&tx, "helpdesk.ticket", ticket);
        assert_eq!(
            row.cell(&mut tx, "next_update_at").await.unwrap(),
            Cell::Null
        );
        tx.rollback().await.unwrap();
        drop(tx);
        say(&w, "portal_reply", ticket).await;
        assert_eq!(cell(&w, ticket, "state").await, Cell::Str("open".into()));
        assert_eq!(due(cell(&w, ticket, "next_update_at").await), Some(true));

        // A date promised while waiting outlives the answer.
        stage(&w, ticket, "stage_waiting").await;
        let promised = erp_fields::DateTime::from_micros(
            erp_fields::DateTime::now().micros() + 30 * 86_400_000_000,
        )
        .to_string();
        let mut tx = start(&w.orm, w.agent.0).await;
        call(
            &mut tx,
            "agent_promise",
            &[
                ("ticket_id", ticket.into()),
                ("at", Value::str(&promised)),
                ("next_action", "Send a technician".into()),
                ("reason", "The part arrives then".into()),
            ],
        )
        .await
        .unwrap();
        tx.commit().await.unwrap();
        drop(tx);
        say(&w, "portal_reply", ticket).await;
        let kept = cell(&w, ticket, "next_update_at").await;
        assert!(
            matches!(kept, Cell::DateTime(at) if at.to_string() == promised),
            "{kept:?}"
        );

        // A team whose clock runs on keeps the reminder to chase the customer.
        w.set("helpdesk.team", w.desk, "pause_waiting", Cell::Bool(false))
            .await;
        overdue(&w, ticket).await;
        stage(&w, ticket, "stage_waiting").await;
        assert_eq!(due(cell(&w, ticket, "next_update_at").await), Some(false));
    });
}

#[test]
fn a_manager_takes_over_the_corrected_organization_of_a_reporter() {
    common::run(|| async {
        let w = world().await;
        let mut tx = erp_testkit::begin_audited_fixture(&w.orm, SUPERUSER_ID)
            .await
            .unwrap();
        let company = xid(&mut tx, "base", "main_company").await;
        let managers = xid(&mut tx, "helpdesk", "group_helpdesk_manager").await;
        let (manager, _) = employee(&mut tx, "manager", &[company], managers).await;
        let named = |name: &str| RawVals::new().set_cell("name", Cell::Str(name.into()));
        let customer = create(&mut tx, "res.partner", named("Late customer")).await;
        let contact = create(&mut tx, "res.partner", named("Late contact")).await;
        let vals = named("Missing part")
            .set_cell("team_id", Cell::Id(w.desk))
            .set_cell("partner_id", Cell::Id(contact));
        let ticket = create(&mut tx, "helpdesk.ticket", vals).await;
        // Sales files the contact under their company afterwards.
        browse(&tx, "res.partner", contact)
            .write(
                &mut tx,
                RawVals::new().set_cell("parent_id", Cell::Id(customer)),
            )
            .await
            .unwrap();
        tx.commit().await.unwrap();
        drop(tx);
        let organization = cell(&w, ticket, "organization_id").await;
        assert_eq!(organization, Cell::Id(contact));

        let mut tx = start(&w.orm, w.agent.0).await;
        let refused = browse(&tx, "helpdesk.ticket", ticket)
            .call::<_, ()>(&mut tx, "action_update_organization", ())
            .await
            .unwrap_err();
        assert_eq!(refused.kind(), ErrorKind::Access, "{refused}");
        // The refused action locked the ticket. Wait for PostgreSQL to release
        // that lock before the manager tries to take it with NOWAIT.
        tx.rollback().await.unwrap();
        drop(tx);
        let mut tx = start(&w.orm, manager).await;
        browse(&tx, "helpdesk.ticket", ticket)
            .call::<_, ()>(&mut tx, "action_update_organization", ())
            .await
            .unwrap();
        tx.commit().await.unwrap();
        drop(tx);
        let organization = cell(&w, ticket, "organization_id").await;
        assert_eq!(organization, Cell::Id(customer));

        // The history names both organizations, and a second click has nothing left to do.
        let mut tx = start(&w.orm, manager).await;
        let logged: String = tx
            .query(
                "SELECT tracking::text FROM mail_message WHERE model='helpdesk.ticket' AND res_id=$1
                 AND tracking IS NOT NULL ORDER BY id DESC LIMIT 1",
                &[&ticket],
            )
            .await
            .unwrap()[0]
            .get(0);
        for name in ["Late contact", "Late customer"] {
            assert!(logged.contains(name), "{logged}");
        }
        let refused = browse(&tx, "helpdesk.ticket", ticket)
            .call::<_, ()>(&mut tx, "action_update_organization", ())
            .await
            .unwrap_err();
        assert!(refused.message().contains("already has"), "{refused}");
    });
}
