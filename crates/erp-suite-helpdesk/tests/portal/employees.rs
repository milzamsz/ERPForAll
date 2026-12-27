// SPDX-License-Identifier: MIT OR Apache-2.0
//! Employees without a Helpdesk role use the reporter's screen in the teams that accept them.
use super::*;
use erp_addon_mail::{Body, PostRequest, PostSubtype, PostType, Posted};
use erp_orm::{ApiKeyId, MethodAllow, ModelAllow, PrincipalBuilder, Scope};
use erp_sdk::prelude::Domain;
use erp_testkit::TestDb;
use std::collections::BTreeSet;

const NOTE: &str = "Suspected misuse, do not tell the reporter.";

pub(super) struct World {
    _db: TestDb,
    pub(super) orm: Orm,
    /// Accepts employees only.
    pub(super) desk: i64,
    /// Accepts portal accounts only.
    support: i64,
    /// A company of the colleague without any team for employees.
    branch: i64,
    pub(super) writer: i64,
    colleague: (i64, i64),
    pub(super) agent: (i64, i64),
    customer: (i64, i64),
}

/// A user made as in Settings, and the contact they got.
pub(super) async fn employee(
    tx: &mut Transaction,
    login: &str,
    companies: &[i64],
    group: i64,
) -> (i64, i64) {
    let members = companies
        .iter()
        .map(|id| RecId::from_real(*id).unwrap())
        .collect();
    let user = create(
        tx,
        "res.users",
        RawVals::new()
            .set_cell("login", Cell::Str(login.into()))
            .set_cell("name", Cell::Str(login.into()))
            .set_cell("company_id", Cell::Id(companies[0]))
            .set_commands("company_ids", [Command::Set(members)])
            .set_commands(
                "group_ids",
                [Command::Set(vec![RecId::from_real(group).unwrap()])],
            ),
    )
    .await;
    tx.flush().await.unwrap();
    let contact = tx
        .query("SELECT partner_id FROM res_users WHERE id=$1", &[&user])
        .await
        .unwrap();
    (user, contact[0].get(0))
}

pub(super) async fn world() -> World {
    let (db, installed) = common::installed(&["helpdesk"], false).await;
    let mut tx = erp_testkit::begin_audited_fixture(&installed, SUPERUSER_ID)
        .await
        .unwrap();
    let company = xid(&mut tx, "base", "main_company").await;
    common::ensure_admin(&mut tx, company).await;
    let currency = xid(&mut tx, "base", "USD").await;
    let internal = xid(&mut tx, "base", "group_user").await;
    let portal = xid(&mut tx, "base", "group_portal").await;
    let agents = xid(&mut tx, "helpdesk", "group_helpdesk_agent").await;
    let support = xid(&mut tx, "helpdesk", "team_support").await;
    let desk = create(
        &mut tx,
        "helpdesk.team",
        RawVals::new()
            .set_cell("name", Cell::Str("IT desk".into()))
            .set_cell("company_id", Cell::Id(company))
            .set_cell("employee_enabled", Cell::Bool(true)),
    )
    .await;
    let branch = create(
        &mut tx,
        "res.company",
        RawVals::new()
            .set_cell("name", Cell::Str("Branch".into()))
            .set_cell("currency_id", Cell::Id(currency)),
    )
    .await;
    let (writer, _) = employee(&mut tx, "writer", &[company], internal).await;
    let colleague = employee(&mut tx, "colleague", &[company, branch], internal).await;
    let agent = employee(&mut tx, "agent", &[company], agents).await;
    let org = create(
        &mut tx,
        "res.partner",
        RawVals::new().set_cell("name", Cell::Str("Customer".into())),
    )
    .await;
    let customer = user(&mut tx, "customer", company, org, portal).await;
    tx.commit().await.unwrap();
    drop(tx);
    let orm = common::policy_orm(&db, &installed).await;
    World {
        _db: db,
        orm,
        desk,
        support,
        branch,
        writer,
        colleague,
        agent,
        customer,
    }
}

impl World {
    /// Submit one ticket to the employees' team as the writer.
    pub(super) async fn ticket(&self) -> i64 {
        let mut tx = start(&self.orm, self.writer).await;
        let created = submit(&mut tx, self.desk).await.unwrap();
        tx.commit().await.unwrap();
        created["id"].as_i64().unwrap()
    }

    /// Change one record as the superuser.
    pub(super) async fn set(&self, model: &str, id: i64, field: &'static str, value: Cell) {
        let mut tx = erp_testkit::begin_audited_fixture(&self.orm, SUPERUSER_ID)
            .await
            .unwrap();
        browse(&tx, model, id)
            .write(&mut tx, RawVals::new().set_cell(field, value))
            .await
            .unwrap();
        tx.commit().await.unwrap();
    }
}

/// To this user the ticket does not exist: not in their list and not by its address.
async fn unseen(orm: &Orm, uid: i64, ticket: i64) {
    let mut tx = start(orm, uid).await;
    assert!(listed(&mut tx, "tickets").await.is_empty());
    let refused = call(&mut tx, "portal_detail", &[("ticket_id", ticket.into())])
        .await
        .unwrap_err();
    assert_eq!(refused.kind(), ErrorKind::Access);
}

pub(super) fn browse(tx: &Transaction, model: &str, id: i64) -> Records {
    tx.env().records(model).unwrap().browse([id]).unwrap()
}

/// The ids under `key` ("tickets" or "teams") on the caller's own screen.
async fn listed(tx: &mut Transaction, key: &str) -> BTreeSet<i64> {
    let index = call(tx, "portal_index", &[("before_id", 0.into())])
        .await
        .unwrap();
    index[key]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["id"].as_i64().unwrap())
        .collect()
}

/// The update with this text, wherever it stands: updates of the same second have no fixed order.
fn update<'a>(detail: &'a Json, body: &str) -> &'a Json {
    let events = detail["events"].as_array().unwrap();
    events.iter().find(|event| event["body"] == body).unwrap()
}

async fn submit(tx: &mut Transaction, team: i64) -> erp_fields::Result<Json> {
    call(
        tx,
        "portal_create",
        &[
            ("team_id", team.into()),
            ("subject", "Broken laptop".into()),
            ("body", "The screen stays dark.".into()),
        ],
    )
    .await
}

pub(super) async fn reply(
    tx: &mut Transaction,
    method: &str,
    ticket: i64,
    body: &str,
) -> erp_fields::Result<Json> {
    call(
        tx,
        method,
        &[
            ("ticket_id", ticket.into()),
            ("body", body.into()),
            ("filename", "steps.txt".into()),
            ("content", "YWI=".into()),
        ],
    )
    .await
}

/// Share the ticket with exactly these contacts, as its form does.
async fn share(tx: &mut Transaction, ticket: i64, with: &[i64]) -> erp_fields::Result<()> {
    let with = with
        .iter()
        .map(|id| RecId::from_real(*id).unwrap())
        .collect();
    browse(tx, "helpdesk.ticket", ticket)
        .write(
            tx,
            RawVals::new().set_commands("shared_partner_ids", [Command::Set(with)]),
        )
        .await
}

#[test]
fn an_employee_submits_a_ticket_and_reaches_only_their_own() {
    common::run(|| async {
        let w = world().await;

        // Each audience is offered, and may use, only the teams that accept it.
        for (uid, open, closed) in [
            (w.writer, w.desk, w.support),
            (w.customer.0, w.support, w.desk),
        ] {
            let mut tx = start(&w.orm, uid).await;
            assert_eq!(listed(&mut tx, "teams").await, BTreeSet::from([open]));
            let refused = submit(&mut tx, closed).await.unwrap_err();
            assert_eq!(refused.kind(), ErrorKind::Validation);
        }
        // The writer's contact reports their tickets.
        let ticket = w.ticket().await;
        let own = BTreeSet::from([ticket, w.ticket().await]);
        let id = ("ticket_id", Value::Int(ticket));
        let mut tx = start(&w.orm, w.agent.0).await;
        let reporters = tx
            .query(
                "SELECT count(*),count(DISTINCT t.partner_id),min(p.name) FROM helpdesk_ticket t
                 JOIN res_users u ON u.partner_id=t.partner_id JOIN res_partner p ON p.id=t.partner_id
                 WHERE u.id=$1",
                &[&w.writer],
            )
            .await
            .unwrap();
        let reporters: (i64, i64, String) = (
            reporters[0].get(0),
            reporters[0].get(1),
            reporters[0].get(2),
        );
        assert_eq!(reporters, (2, 1, "writer".to_owned()));

        // The agent answers it, although the writer has no email address.
        let record = browse(&tx, "helpdesk.ticket", ticket);
        let note: Posted = record
            .call(
                &mut tx,
                "message_post",
                (PostRequest::new(Body::Text(NOTE.into())),),
            )
            .await
            .unwrap();
        let answer = reply(&mut tx, "agent_reply", ticket, "Bring it to the desk.")
            .await
            .unwrap();
        let file = update(&answer, "Bring it to the desk.")["files"][0]["id"]
            .as_i64()
            .unwrap();
        tx.commit().await.unwrap();
        drop(tx);

        // The reporter reads the public conversation and nothing else of Helpdesk.
        let mut tx = start(&w.orm, w.writer).await;
        assert_eq!(listed(&mut tx, "tickets").await, own);
        let detail = call(&mut tx, "portal_detail", std::slice::from_ref(&id))
            .await
            .unwrap()
            .to_string();
        assert!(detail.contains("Bring it to the desk."), "{detail}");
        assert!(!detail.contains(NOTE), "{detail}");
        assert_eq!(
            call(
                &mut tx,
                "portal_file",
                &[id.clone(), ("file_id", file.into())]
            )
            .await
            .unwrap(),
            "YWI="
        );
        for record in [
            browse(&tx, "mail.message", note.message_id),
            browse(&tx, "helpdesk.ticket", ticket),
            browse(&tx, "helpdesk.team", w.desk),
        ] {
            assert!(!record.has_access(&mut tx, Operation::Read).await.unwrap());
        }
        drop(tx);

        // To a colleague the ticket does not exist, in any call.
        let mut tx = start(&w.orm, w.colleague.0).await;
        assert!(listed(&mut tx, "tickets").await.is_empty());
        let followed = browse(&tx, "helpdesk.ticket", ticket)
            .call::<_, ()>(&mut tx, "follow", (vec![w.colleague.1], None::<Vec<i64>>))
            .await
            .unwrap_err();
        assert_eq!(followed.kind(), ErrorKind::Access);
        let text = [
            ("body", Value::from("Let me in.")),
            ("filename", "".into()),
            ("content", "".into()),
        ];
        for (method, more) in [
            ("portal_detail", vec![]),
            ("public_history", vec![("before_id", Value::Int(1))]),
            ("portal_file", vec![("file_id", file.into())]),
            ("portal_reply", text.to_vec()),
            ("portal_reopen", vec![]),
            ("portal_rate", vec![("stars", 5.into())]),
            ("agent_detail", vec![]),
            ("agent_reply", text.to_vec()),
        ] {
            let args = [vec![id.clone()], more].concat();
            let refused = call(&mut tx, method, &args).await.unwrap_err();
            assert_eq!(refused.kind(), ErrorKind::Access, "{method}: {refused}");
        }
        drop(tx);

        // A contact of another company cannot report here. The refusal names the remedy.
        w.set(
            "res.partner",
            w.colleague.1,
            "company_id",
            Cell::Id(w.branch),
        )
        .await;
        let mut tx = start(&w.orm, w.colleague.0).await;
        let refused = submit(&mut tx, w.desk).await.unwrap_err().to_string();
        assert!(refused.contains("clear the contact's company"), "{refused}");
        drop(tx);
        // Nor can a user from whom an administrator took the contact.
        w.set("res.users", w.colleague.0, "partner_id", Cell::Null)
            .await;
        let mut tx = start(&w.orm, w.colleague.0).await;
        let refused = submit(&mut tx, w.desk).await.unwrap_err();
        assert_eq!(refused.kind(), ErrorKind::UserError, "{refused}");
        assert!(refused.to_string().contains("no contact"), "{refused}");
        drop(tx);

        // Closing the team stops new tickets; the reporter keeps the one they have.
        w.set(
            "helpdesk.team",
            w.desk,
            "employee_enabled",
            Cell::Bool(false),
        )
        .await;
        let mut tx = start(&w.orm, w.writer).await;
        assert!(listed(&mut tx, "teams").await.is_empty());
        assert_eq!(listed(&mut tx, "tickets").await, own);
        assert_eq!(
            submit(&mut tx, w.desk).await.unwrap_err().kind(),
            ErrorKind::Validation
        );
        let replied = reply(&mut tx, "portal_reply", ticket, "It works again.")
            .await
            .unwrap();
        assert_eq!(update(&replied, "It works again.")["author"], "writer");
        drop(tx);

        // An answer would now reach nobody: the writer has no email address and no menu.
        let mut tx = start(&w.orm, w.agent.0).await;
        let refused = reply(&mut tx, "agent_reply", ticket, "Is it solved?")
            .await
            .unwrap_err();
        assert_eq!(refused.kind(), ErrorKind::UserError, "{refused}");
    });
}

#[test]
fn a_manager_opens_the_helpdesk_forms_and_sees_agents_without_reading_their_accounts() {
    use serde_json::json;

    common::run(|| async {
        let w = world().await;
        let mut tx = erp_testkit::begin_audited_fixture(&w.orm, SUPERUSER_ID)
            .await
            .unwrap();
        let company = xid(&mut tx, "base", "main_company").await;
        let agents = xid(&mut tx, "helpdesk", "group_helpdesk_agent").await;
        let managers = xid(&mut tx, "helpdesk", "group_helpdesk_manager").await;
        let (other, _) = employee(&mut tx, "other", &[company], agents).await;
        let (manager, _) = employee(&mut tx, "manager", &[company], managers).await;
        let members = [w.agent.0, other].map(|id| RecId::from_real(id).unwrap());
        browse(&tx, "helpdesk.team", w.desk)
            .write(
                &mut tx,
                RawVals::new().set_commands("member_ids", [Command::Set(members.into())]),
            )
            .await
            .unwrap();
        tx.commit().await.unwrap();
        drop(tx);

        let mut tx = start(&w.orm, manager).await;
        for model in [
            "helpdesk.team",
            "helpdesk.ticket",
            "helpdesk.mailbox",
            "helpdesk.incoming",
            "helpdesk.incoming.review",
            "helpdesk.handover",
            "helpdesk.staff.change",
        ] {
            let mut views = vec![Value::list([Value::False, Value::str("form")])];
            if model == "helpdesk.incoming" {
                views.extend(
                    ["list", "search"].map(|kind| Value::list([Value::False, Value::str(kind)])),
                );
            }
            erp_addon_web::metadata_test_support::test_get_views(
                &tx.env(),
                &mut tx,
                model,
                views,
                32 * 1024 * 1024,
            )
            .await
            .unwrap();
        }
        let args = erp_orm::ir_default::json_to_value(&json!({
            "specification": {"member_ids": {"fields": {"display_name": {}}}}
        }));
        let shown = browse(&tx, "helpdesk.team", w.desk)
            .web_call(&mut tx, "web_read", &args)
            .await
            .unwrap();
        let shown = erp_fields::convert::value_to_json(&shown).unwrap();
        let names = shown[0]["member_ids"].as_array().unwrap();
        assert_eq!(names.len(), 2);
        for (id, name) in [(w.agent.0, "agent"), (other, "other")] {
            assert!(names.contains(&json!({"id": id, "display_name": name})));
            assert!(
                !browse(&tx, "res.users", id)
                    .has_access(&mut tx, Operation::Read)
                    .await
                    .unwrap()
            );
        }
    });
}

#[test]
fn only_members_and_managers_read_the_tickets_of_a_private_team() {
    common::run(|| async {
        let w = world().await;
        let mut tx = erp_testkit::begin_audited_fixture(&w.orm, SUPERUSER_ID)
            .await
            .unwrap();
        let company = xid(&mut tx, "base", "main_company").await;
        let agents = xid(&mut tx, "helpdesk", "group_helpdesk_agent").await;
        let managers = xid(&mut tx, "helpdesk", "group_helpdesk_manager").await;
        let (member, _) = employee(&mut tx, "member", &[company], agents).await;
        let (manager, _) = employee(&mut tx, "manager", &[company], managers).await;
        browse(&tx, "helpdesk.team", w.desk)
            .write(
                &mut tx,
                RawVals::new()
                    .set_cell("members_only", Cell::Bool(true))
                    .set_commands(
                        "member_ids",
                        [Command::Set(vec![RecId::from_real(member).unwrap()])],
                    ),
            )
            .await
            .unwrap();
        tx.commit().await.unwrap();
        drop(tx);
        let ticket = w.ticket().await;
        let id = ("ticket_id", Value::Int(ticket));

        // Its members and the managers read and answer it.
        for uid in [member, manager] {
            let mut tx = start(&w.orm, uid).await;
            assert_eq!(found(&mut tx, "helpdesk.ticket").await, [ticket]);
            reply(&mut tx, "agent_reply", ticket, "We look into it.")
                .await
                .unwrap();
            tx.commit().await.unwrap();
        }
        let mut tx = start(&w.orm, member).await;
        browse(&tx, "helpdesk.ticket", ticket)
            .call::<_, ()>(&mut tx, "action_resolve", ())
            .await
            .unwrap();
        assert_eq!(found(&mut tx, "helpdesk.sla.cycle").await.len(), 1);
        tx.commit().await.unwrap();
        drop(tx);

        // To an agent of another team it does not exist, nor does its service history.
        let mut tx = start(&w.orm, w.agent.0).await;
        assert!(found(&mut tx, "helpdesk.ticket").await.is_empty());
        assert!(found(&mut tx, "helpdesk.sla.cycle").await.is_empty());
        for refused in [
            call(&mut tx, "agent_detail", std::slice::from_ref(&id)).await,
            call(&mut tx, "portal_detail", std::slice::from_ref(&id)).await,
            reply(&mut tx, "agent_reply", ticket, "Let me help.").await,
        ] {
            assert_eq!(refused.unwrap_err().kind(), ErrorKind::Access);
        }

        // A dialog must not disclose the title of an inaccessible ticket by its id.
        for model in ["helpdesk.handover", "helpdesk.staff.change"] {
            let dialogs = tx.env().records(model).unwrap();
            let values = RawVals::new()
                .set_cell("team_id", Cell::Id(w.support))
                .set_cell("ticket_id", Cell::Id(ticket));
            let error = tx
                .savepoint(async |tx| dialogs.create(tx, vec![values]).await)
                .await
                .unwrap_err();
            assert_eq!(error.kind(), ErrorKind::Access, "{model}: {error}");
            assert!(found(&mut tx, model).await.is_empty());
        }

        // That agent reports a ticket to the team and follows it as every reporter does.
        let own_id = submit(&mut tx, w.desk).await.unwrap()["id"]
            .as_i64()
            .unwrap();
        let own = ("ticket_id", Value::Int(own_id));
        let detail = reply(&mut tx, "portal_reply", own_id, "More about it.")
            .await
            .unwrap();
        let answer = update(&detail, "More about it.");
        for (method, more) in [
            ("portal_detail", vec![]),
            ("public_history", vec![("before_id", &answer["id"])]),
            ("portal_file", vec![("file_id", &answer["files"][0]["id"])]),
        ] {
            let mut args = vec![own.clone()];
            args.extend(more.iter().map(|(k, v)| (*k, v.as_i64().unwrap().into())));
            call(&mut tx, method, &args).await.unwrap();
        }
        let refused = call(&mut tx, "agent_detail", std::slice::from_ref(&own)).await;
        assert_eq!(refused.unwrap_err().kind(), ErrorKind::Access);

        // They hand a ticket over to the team and lose sight of it. The dialog ends on the list.
        let handed = create(
            &mut tx,
            "helpdesk.ticket",
            RawVals::new()
                .set_cell("team_id", Cell::Id(w.support))
                .set_cell("name", Cell::Str("Complaint".into())),
        )
        .await;
        comment(&mut tx, handed).await;
        let end = move_to(&mut tx, handed, w.desk).await;
        assert_eq!(end["res_model"], "helpdesk.ticket");
        assert!(found(&mut tx, "helpdesk.ticket").await.is_empty());
        assert!(found(&mut tx, "helpdesk.handover").await.is_empty());
        tx.commit().await.unwrap();
        drop(tx);

        let mut tx = start(&w.orm, member).await;
        let private = comment(&mut tx, handed).await;
        assert!(!private.notified_partner_ids.contains(&w.agent.1));
        tx.commit().await.unwrap();
        drop(tx);
        let mut tx = start(&w.orm, w.agent.0).await;
        assert!(
            !browse(&tx, "mail.message", private.message_id)
                .has_access(&mut tx, Operation::Read)
                .await
                .unwrap()
        );
        drop(tx);

        let mut tx = start(&w.orm, manager).await;
        let record = browse(&tx, "helpdesk.ticket", handed);
        assert_eq!(
            record.cell(&mut tx, "user_id").await.unwrap(),
            Cell::Id(member)
        );
        let end = move_to(&mut tx, handed, w.support).await;
        assert_eq!(end["type"], "ir.actions.act_window_close");
        assert_eq!(
            record.cell(&mut tx, "team_id").await.unwrap(),
            Cell::Id(w.support)
        );
    });
}

/// A chatter comment subscribes its author and notifies existing followers.
async fn comment(tx: &mut Transaction, ticket: i64) -> Posted {
    let mut post = PostRequest::new(Body::Text("Discuss within the team.".into()));
    post.subtype = PostSubtype::Comment;
    post.message_type = PostType::Comment;
    browse(tx, "helpdesk.ticket", ticket)
        .call(tx, "message_post", (post,))
        .await
        .unwrap()
}

#[test]
fn making_a_team_private_and_removing_a_member_stop_their_ticket_notifications() {
    common::run(|| async {
        let w = world().await;
        let ticket = w.ticket().await;
        let mut tx = erp_testkit::begin_audited_fixture(&w.orm, SUPERUSER_ID)
            .await
            .unwrap();
        let company = xid(&mut tx, "base", "main_company").await;
        let agents = xid(&mut tx, "helpdesk", "group_helpdesk_agent").await;
        let managers = xid(&mut tx, "helpdesk", "group_helpdesk_manager").await;
        let member = employee(&mut tx, "member", &[company], agents).await;
        let manager = employee(&mut tx, "manager", &[company], managers).await;
        tx.commit().await.unwrap();
        drop(tx);

        for uid in [w.agent.0, member.0, manager.0] {
            let mut tx = start(&w.orm, uid).await;
            let posted = comment(&mut tx, ticket).await;
            if uid == manager.0 {
                assert!(posted.notified_partner_ids.contains(&w.agent.1));
                assert!(posted.notified_partner_ids.contains(&member.1));
            }
            tx.commit().await.unwrap();
        }
        let mut tx = start(&w.orm, manager.0).await;
        let team = browse(&tx, "helpdesk.team", w.desk);
        let uid = RecId::from_real(member.0).unwrap();
        team.write(
            &mut tx,
            RawVals::new()
                .set_cell("members_only", Cell::Bool(true))
                .set_commands("member_ids", [Command::link(uid)]),
        )
        .await
        .unwrap();
        let private = comment(&mut tx, ticket).await;
        assert!(!private.notified_partner_ids.contains(&w.agent.1));
        assert!(private.notified_partner_ids.contains(&member.1));
        tx.commit().await.unwrap();
        drop(tx);

        let mut tx = start(&w.orm, member.0).await;
        assert!(
            comment(&mut tx, ticket)
                .await
                .notified_partner_ids
                .contains(&manager.1)
        );
        tx.commit().await.unwrap();
        drop(tx);

        let mut tx = start(&w.orm, manager.0).await;
        browse(&tx, "helpdesk.team", w.desk)
            .write(
                &mut tx,
                RawVals::new().set_commands("member_ids", [Command::unlink(uid)]),
            )
            .await
            .unwrap();
        let posted = comment(&mut tx, ticket).await;
        assert!(!posted.notified_partner_ids.contains(&member.1));
        assert!(!posted.notified_partner_ids.contains(&w.agent.1));
    });
}

/// The ids of every record of `model` that the caller's rules show.
pub(super) async fn found(tx: &mut Transaction, model: &str) -> Vec<i64> {
    let records = tx.env().records(model).unwrap();
    records.search(tx, &Domain::TRUE).await.unwrap().ids()
}

/// Move a ticket as its form does: the button opens the dialog, and the dialog applies it.
async fn move_to(tx: &mut Transaction, ticket: i64, team: i64) -> Json {
    let record = browse(tx, "helpdesk.ticket", ticket);
    let dialog = call_on(tx, record, "action_move", &[]).await.unwrap();
    assert_eq!(dialog["context"]["default_ticket_id"], ticket);
    let handover = create(
        tx,
        "helpdesk.handover",
        RawVals::new()
            .set_cell("ticket_id", Cell::Id(ticket))
            .set_cell("team_id", Cell::Id(team)),
    )
    .await;
    let handover = browse(tx, "helpdesk.handover", handover);
    call_on(tx, handover, "action_apply", &[]).await.unwrap()
}

#[test]
fn a_colleague_takes_part_in_a_ticket_an_agent_shares_with_them() {
    common::run(|| async {
        let w = world().await;
        let ticket = w.ticket().await;
        let id = ("ticket_id", Value::Int(ticket));

        // Agents follow the tickets they work on and keep doing so when they lose the role, so
        // following opens nothing.
        let mut tx = start(&w.orm, w.agent.0).await;
        browse(&tx, "helpdesk.ticket", ticket)
            .call::<_, ()>(
                &mut tx,
                "follow",
                (vec![w.agent.1, w.colleague.1], None::<Vec<i64>>),
            )
            .await
            .unwrap();
        tx.commit().await.unwrap();
        drop(tx);
        for uid in [w.agent.0, w.colleague.0] {
            unseen(&w.orm, uid, ticket).await;
        }

        // The share is for employees. The refusal names the contact, since it can also be a
        // colleague who left after the share. The ticket's history keeps who got it.
        let mut tx = start(&w.orm, w.agent.0).await;
        let refused = share(&mut tx, ticket, &[w.colleague.1, w.customer.1])
            .await
            .unwrap_err();
        assert_eq!(refused.kind(), ErrorKind::Validation, "{refused}");
        assert!(refused.to_string().contains("customer"), "{refused}");
        drop(tx);
        let mut tx = start(&w.orm, w.agent.0).await;
        share(&mut tx, ticket, &[w.colleague.1]).await.unwrap();
        tx.commit().await.unwrap();
        let logged = tx
            .query(
                "SELECT tracking::text FROM mail_message WHERE model='helpdesk.ticket' AND res_id=$1
                 AND tracking IS NOT NULL ORDER BY id DESC LIMIT 1",
                &[&ticket],
            )
            .await
            .unwrap();
        let logged: String = logged[0].get(0);
        assert!(logged.contains("colleague"), "{logged}");
        drop(tx);

        let mut tx = start(&w.orm, w.colleague.0).await;
        assert_eq!(listed(&mut tx, "tickets").await, BTreeSet::from([ticket]));
        let detail = call(&mut tx, "portal_detail", std::slice::from_ref(&id))
            .await
            .unwrap();
        assert_eq!(detail["can_reply"], true);
        assert_eq!(detail["can_reopen"], false);
        assert_eq!(detail["can_rate"], false);
        reply(&mut tx, "portal_reply", ticket, "Mine does the same.")
            .await
            .unwrap();
        for (method, more) in [
            ("portal_reopen", vec![]),
            ("portal_rate", vec![("stars", Value::Int(5))]),
        ] {
            let args = [vec![id.clone()], more].concat();
            let refused = call(&mut tx, method, &args).await.unwrap_err();
            assert_eq!(refused.kind(), ErrorKind::Access, "{method}: {refused}");
        }
        tx.commit().await.unwrap();
        drop(tx);

        // Nobody takes the colleague's words for the reporter's.
        for (uid, method) in [(w.writer, "portal_detail"), (w.agent.0, "agent_detail")] {
            let mut tx = start(&w.orm, uid).await;
            let detail = call(&mut tx, method, std::slice::from_ref(&id))
                .await
                .unwrap();
            assert_eq!(
                update(&detail, "Mine does the same.")["author"],
                "colleague"
            );
        }

        // The share opens nothing in a team closed to employees or on a ticket with named
        // contacts.
        for (model, id, field, closed) in [
            ("helpdesk.team", w.desk, "employee_enabled", false),
            ("helpdesk.ticket", ticket, "portal_named_only", true),
        ] {
            w.set(model, id, field, Cell::Bool(closed)).await;
            unseen(&w.orm, w.colleague.0, ticket).await;
            w.set(model, id, field, Cell::Bool(!closed)).await;
        }
        let mut tx = start(&w.orm, w.agent.0).await;
        share(&mut tx, ticket, &[]).await.unwrap();
        tx.commit().await.unwrap();
        drop(tx);
        unseen(&w.orm, w.colleague.0, ticket).await;

        // Nor does it open anything to a former employee who keeps a portal account.
        let mut tx = start(&w.orm, w.agent.0).await;
        share(&mut tx, ticket, &[w.colleague.1]).await.unwrap();
        tx.commit().await.unwrap();
        drop(tx);
        let mut tx = erp_testkit::begin_audited_fixture(&w.orm, SUPERUSER_ID)
            .await
            .unwrap();
        let portal = xid(&mut tx, "base", "group_portal").await;
        let portal = Command::Set(vec![RecId::from_real(portal).unwrap()]);
        browse(&tx, "res.users", w.colleague.0)
            .write(&mut tx, RawVals::new().set_commands("group_ids", [portal]))
            .await
            .unwrap();
        tx.commit().await.unwrap();
        drop(tx);
        unseen(&w.orm, w.colleague.0, ticket).await;
    });
}

/// The labels of the Helpdesk menus `env` may see.
async fn menus(tx: &mut Transaction, env: &Env) -> Vec<String> {
    let tree = call_on(
        tx,
        env.records("ir.ui.menu").unwrap(),
        "erp_load_web_menus",
        &[],
    )
    .await
    .unwrap();
    tree["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|node| node["module"] == "helpdesk")
        .map(|node| node["label"].as_str().unwrap().to_owned())
        .collect()
}

#[test]
fn the_screen_is_in_the_menu_where_a_team_accepts_employees() {
    common::run(|| async {
        let w = world().await;
        let mut tx = start(&w.orm, w.colleague.0).await;
        let env = tx.env();
        assert_eq!(
            menus(&mut tx, &env).await,
            ["Helpdesk", "My Support Tickets"]
        );
        let elsewhere = env.with_company(w.branch).unwrap();
        assert!(menus(&mut tx, &elsewhere).await.is_empty());

        // The agents' list stays closed, whatever address the employee types.
        let list = xid(&mut tx, "helpdesk", "action_tickets").await;
        let list = browse(&tx, "ir.actions.act_window", list);
        let version = [("wire_major", Value::Int(1))];
        let refused = call_on(&mut tx, list, "erp_load_web_action_views", &version)
            .await
            .unwrap_err();
        assert_eq!(refused.kind(), ErrorKind::Access, "{refused}");
        drop(tx);

        // The screen learns whom it serves, so it can call an employee the reporter.
        for (uid, params) in [
            (w.colleague.0, serde_json::json!({"employee": true})),
            (w.customer.0, serde_json::json!({})),
        ] {
            let mut tx = start(&w.orm, uid).await;
            let screen = xid(&mut tx, "helpdesk", "portal_tickets_action").await;
            let screen = browse(&tx, "ir.actions.client", screen);
            let opened = call_on(&mut tx, screen, "erp_load_web_client_action", &version)
                .await
                .unwrap();
            assert_eq!(opened["result"]["params"], params, "{opened}");
        }

        let mut tx = start(&w.orm, w.agent.0).await;
        let env = tx.env();
        assert_eq!(
            menus(&mut tx, &env).await,
            ["Helpdesk", "Tickets", "Board", "My Support Tickets"]
        );
        drop(tx);

        // The screen is for the person: a key that acts for them stays out.
        let tx = start(&w.orm, w.colleague.0).await;
        let person = tx.env().principal().clone();
        drop(tx);
        let everything = Scope::builder(ApiKeyId::new(7).unwrap(), "key")
            .models(ModelAllow::All)
            .methods(MethodAllow::All)
            .build()
            .unwrap();
        let key = PrincipalBuilder::user(UserId::new(w.colleague.0).unwrap())
            .companies(person.companies().allowed().to_vec())
            .resolution(person.resolution().as_ref().clone())
            .scope(everything)
            .build()
            .unwrap();
        let mut tx = w
            .orm
            .begin_opts(BeginOptions::for_principal(key))
            .await
            .unwrap();
        let refused = call(&mut tx, "portal_index", &[("before_id", 0.into())])
            .await
            .unwrap_err();
        assert!(refused.to_string().contains("Sign in"), "{refused}");
        drop(tx);

        w.set(
            "helpdesk.team",
            w.desk,
            "employee_enabled",
            Cell::Bool(false),
        )
        .await;
        for (uid, seen) in [
            (w.colleague.0, &[][..]),
            (w.agent.0, &["Helpdesk", "Tickets", "Board"][..]),
        ] {
            let mut tx = start(&w.orm, uid).await;
            let env = tx.env();
            assert_eq!(menus(&mut tx, &env).await, seen);
        }
    });
}
