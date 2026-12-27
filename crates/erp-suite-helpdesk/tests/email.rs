// SPDX-License-Identifier: MIT OR Apache-2.0
//! The connector calls the same installed mailbox methods as JSON-2.
#![allow(clippy::unwrap_used, reason = "disposable database fixture")]
mod common;
use erp_fields::{Cell, RecId, Value};
use erp_orm::{
    BeginOptions, Command, Context, OperationIdentity, RawVals, SUPERUSER_ID, Transaction, UserId,
};
use erp_sdk::prelude::Domain;
use serde_json::json;

async fn create(tx: &mut Transaction, model: &str, vals: RawVals) -> i64 {
    let model = tx.env().records(model).unwrap();
    let made = model.create(tx, vec![vals]).await.unwrap();
    made.int().unwrap()
}

/// The mail that the caller finds under "To review", oldest first.
async fn waiting(tx: &mut Transaction) -> Vec<String> {
    let held = Domain::from_json(&json!([["disposition", "=", "review"]])).unwrap();
    let mail = tx.env().records("helpdesk.incoming").unwrap();
    let mut ids = mail.search(tx, &held).await.unwrap().ids();
    ids.sort_unstable();
    let mut keys = Vec::new();
    for id in ids {
        let row = mail.browse([id]).unwrap();
        match row.cell(tx, "delivery_key").await.unwrap() {
            Cell::Str(key) => keys.push(key.to_string()),
            other => unreachable!("{other:?}"),
        }
    }
    keys
}

#[test]
fn incoming_mail_is_scoped_deduplicated_and_threaded_to_its_recipient() {
    common::run(|| async {
        let (db, orm) = common::installed(&["helpdesk"], false).await;
        let mut tx = erp_testkit::begin_audited_fixture(&orm, SUPERUSER_ID)
            .await
            .unwrap();
        let row = tx
            .query(
                "SELECT t.id::bigint,t.company_id::bigint FROM helpdesk_team t ORDER BY id LIMIT 1",
                &[],
            )
            .await
            .unwrap()
            .remove(0);
        let team: i64 = row.get(0);
        let company: i64 = row.get(1);
        let admin = common::ensure_admin(&mut tx, company).await;
        let agent_group: i64 = tx.query(
            "SELECT res_id::bigint FROM ir_model_data WHERE module='helpdesk' AND name='group_helpdesk_agent'",
            &[],
        ).await.unwrap()[0].get(0);
        let identity = tx
            .env()
            .records("res.partner")
            .unwrap()
            .create(
                &mut tx,
                vec![RawVals::new().set_cell("name", Cell::Str("Support Agent".into()))],
            )
            .await
            .unwrap()
            .int()
            .unwrap();
        let agent = tx
            .env()
            .records("res.users")
            .unwrap()
            .create(
                &mut tx,
                vec![
                    RawVals::new()
                        .set_cell("login", Cell::Str("support-integration".into()))
                        .set_cell("partner_id", Cell::Id(identity))
                        .set_cell("name", Cell::Str("Support Integration".into()))
                        .set_cell("company_id", Cell::Id(company))
                        .set_commands(
                            "company_ids",
                            [Command::link(RecId::from_real(company).unwrap())],
                        )
                        .set_commands(
                            "group_ids",
                            [Command::link(RecId::from_real(agent_group).unwrap())],
                        ),
                ],
            )
            .await
            .unwrap()
            .int()
            .unwrap();
        let mut ctx = Context::new();
        ctx.set(
            "allowed_company_ids",
            Value::List(vec![Value::Int(company)].into()),
        );
        let mailbox = tx
            .env()
            .records("helpdesk.mailbox")
            .unwrap()
            .create(
                &mut tx,
                vec![
                    RawVals::new()
                        .set_cell("name", Cell::Str("support@example.org".into()))
                        .set_cell("team_id", Cell::Id(team))
                        .set_cell("user_id", Cell::Id(agent)),
                ],
            )
            .await
            .unwrap();
        let mailbox_id = mailbox.int().unwrap();
        // A second team without a mailbox, and a ticket in another company of the manager.
        let named = |name: &str| RawVals::new().set_cell("name", Cell::Str(name.into()));
        let field_team = named("Field service").set_cell("company_id", Cell::Id(company));
        let field_team = create(&mut tx, "helpdesk.team", field_team).await;
        let currency: i64 = tx
            .query(
                "SELECT currency_id::bigint FROM res_company WHERE id=$1",
                &[&company],
            )
            .await
            .unwrap()[0]
            .get(0);
        let branch = named("Branch").set_cell("currency_id", Cell::Id(currency));
        let branch = create(&mut tx, "res.company", branch).await;
        let branch_team = named("Branch support").set_cell("company_id", Cell::Id(branch));
        let branch_team = create(&mut tx, "helpdesk.team", branch_team).await;
        let foreign = named("Branch printer")
            .set_cell("description", Cell::Str("Out of paper.".into()))
            .set_cell("team_id", Cell::Id(branch_team));
        let foreign = create(&mut tx, "helpdesk.ticket", foreign).await;
        let companies = [Command::link(RecId::from_real(branch).unwrap())];
        let manager = tx
            .env()
            .records("res.users")
            .unwrap()
            .browse([admin])
            .unwrap();
        manager
            .write(
                &mut tx,
                RawVals::new().set_commands("company_ids", companies),
            )
            .await
            .unwrap();
        tx.commit().await.unwrap();
        drop(tx);
        let orm = common::policy_orm(&db, &orm).await;
        let mut tx = orm
            .begin_opts(
                BeginOptions::new(UserId::new(agent).unwrap())
                    .context(ctx.clone())
                    .operation_identity(OperationIdentity::generate().unwrap()),
            )
            .await
            .unwrap();
        let mailbox = tx
            .env()
            .records("helpdesk.mailbox")
            .unwrap()
            .browse([mailbox_id])
            .unwrap();
        let mut mail = json!({"subject":"Scanner unavailable","sender":"reporter@example.org",
            "message_id":"report@example.org","delivery_key":"3/1","references":[],"review":false,"sender_verified":true,
            "reason":"","body":"Please help.","attachments":[{"filename":"diagnostic.txt","content":"bG9n"}]});
        for key in ["3/1", "3/1", "4/6"] {
            mail["delivery_key"] = key.into();
            mailbox
                .call::<_, ()>(&mut tx, "receive_v1", (mail.to_string(),))
                .await
                .unwrap();
        }
        let rows=tx.query("SELECT i.ticket_id::bigint, t.partner_id::bigint FROM helpdesk_incoming i JOIN helpdesk_ticket t ON t.id=i.ticket_id",&[]).await.unwrap();
        assert_eq!(rows.len(), 1);
        let ticket_id: i64 = rows[0].get(0);
        assert_eq!(rows[0].get::<_, Option<i64>>(1), None);
        assert_eq!(
            tx.query("SELECT count(*)::bigint FROM helpdesk_public_file", &[])
                .await
                .unwrap()[0]
                .get::<_, i64>(0),
            1
        );
        let partner = tx
            .env()
            .sudo(true)
            .records("res.partner")
            .unwrap()
            .create(
                &mut tx,
                vec![
                    RawVals::new()
                        .set_cell("name", Cell::Str("Verified reporter".into()))
                        .set_cell("email", Cell::Str("reporter@example.org".into())),
                ],
            )
            .await
            .unwrap()
            .int()
            .unwrap();
        let record = tx
            .env()
            .records("helpdesk.ticket")
            .unwrap()
            .browse([ticket_id])
            .unwrap();
        // The agent who must verify the sender sees the address, and nobody can change it.
        let sender = Cell::Str("reporter@example.org".into());
        assert_eq!(record.cell(&mut tx, "email_from").await.unwrap(), sender);
        assert_eq!(
            record.cell(&mut tx, "customer_replied").await.unwrap(),
            Cell::Bool(false)
        );
        let forged = RawVals::new().set_cell("email_from", Cell::Str("a@example.org".into()));
        let refused = tx
            .savepoint(async |tx| record.write(tx, forged).await)
            .await
            .unwrap_err();
        assert!(refused.message().contains("email_from"), "{refused}");
        record
            .write(
                &mut tx,
                RawVals::new().set_cell("partner_id", Cell::Id(partner)),
            )
            .await
            .unwrap();
        record
            .call::<_, Value>(
                &mut tx,
                "agent_reply",
                (
                    ticket_id,
                    "Work started".to_owned(),
                    "instructions.txt".to_owned(),
                    "ZmlsZQ==".to_owned(),
                ),
            )
            .await
            .unwrap();
        let files = tx
            .query(
                "SELECT a.filename::text, a.content FROM mail_outgoing_attachment a
             JOIN mail_outgoing m ON m.id=a.outgoing_id
             WHERE m.source_model='helpdesk.ticket' AND m.source_id=$1",
                &[&ticket_id],
            )
            .await
            .unwrap();
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].get::<_, String>(0), "instructions.txt");
        assert_eq!(files[0].get::<_, Vec<u8>>(1), b"file");
        let outgoing=tx.query("SELECT smtp_message_id::text,reply_to::text FROM mail_outgoing WHERE source_model='helpdesk.ticket' AND source_id=$1",&[&ticket_id]).await.unwrap();
        assert_eq!(outgoing[0].get::<_, String>(1), "support@example.org");
        tx.execute("UPDATE mail_outgoing SET state='accepted' WHERE source_model='helpdesk.ticket' AND source_id=$1",&[&ticket_id]).await.unwrap();
        // Another team takes the ticket over. The customer still answers the message they have.
        let handover = RawVals::new().set_cell("team_id", Cell::Id(field_team));
        record.write(&mut tx, handover).await.unwrap();
        mail["references"] = json!([outgoing[0].get::<_, String>(0)]);
        mail["attachments"] = json!([]);
        mail["message_id"] = "reply@example.org".into();
        mail["delivery_key"] = "4/7".into();
        mailbox
            .call::<_, ()>(&mut tx, "receive_v1", (mail.to_string(),))
            .await
            .unwrap();
        assert_eq!(
            record.cell(&mut tx, "customer_replied").await.unwrap(),
            Cell::Bool(true)
        );
        mail["sender"] = "different@example.org".into();
        mail["delivery_key"] = "4/8".into();
        mailbox
            .call::<_, ()>(&mut tx, "receive_v1", (mail.to_string(),))
            .await
            .unwrap();
        mail["sender"] = "reporter@example.org".into();
        mail["sender_verified"] = false.into();
        mail["message_id"] = "unverified@example.org".into();
        mail["delivery_key"] = "4/9".into();
        mail["attachments"] = json!([{"filename":"photo.jpg","content":"cGhvdG8="}]);
        mailbox
            .call::<_, ()>(&mut tx, "receive_v1", (mail.to_string(),))
            .await
            .unwrap();
        let receipts = tx
            .query(
                "SELECT disposition::text,ticket_id::bigint FROM helpdesk_incoming ORDER BY id",
                &[],
            )
            .await
            .unwrap();
        assert_eq!(receipts.len(), 4);
        assert_eq!(receipts[1].get::<_, String>(0), "reply");
        assert_eq!(receipts[1].get::<_, i64>(1), ticket_id);
        assert_eq!(receipts[2].get::<_, String>(0), "review");
        assert!(receipts[2].get::<_, Option<i64>>(1).is_none());
        assert_eq!(receipts[3].get::<_, String>(0), "review");
        assert!(receipts[3].get::<_, Option<i64>>(1).is_none());
        let reason: String = tx
            .query(
                "SELECT reason::text FROM helpdesk_incoming WHERE delivery_key='4/9'",
                &[],
            )
            .await
            .unwrap()[0]
            .get(0);
        assert!(reason.contains("photo.jpg"), "{reason}");
        mail["attachments"] = json!([]);
        // Mail that the team can no longer take waits for review. It does not stop the mailbox.
        tx.execute(
            "UPDATE helpdesk_team SET active=false WHERE id=$1",
            &[&team],
        )
        .await
        .unwrap();
        tx.invalidate_all().await.unwrap();
        mail["references"] = json!([]);
        mail["message_id"] = "closed-team@example.org".into();
        mail["delivery_key"] = "4/11".into();
        mailbox
            .call::<_, ()>(&mut tx, "receive_v1", (mail.to_string(),))
            .await
            .unwrap();
        let held = tx
            .query(
                "SELECT disposition::text,ticket_id::bigint,reason::text FROM helpdesk_incoming
                 WHERE delivery_key='4/11'",
                &[],
            )
            .await
            .unwrap();
        assert_eq!(held[0].get::<_, String>(0), "review");
        assert!(held[0].get::<_, Option<i64>>(1).is_none());
        let reason: String = held[0].get(2);
        assert!(reason.contains("Choose an active support team"), "{reason}");
        mail["references"] = json!([outgoing[0].get::<_, String>(0)]);
        mail["sender_verified"] = true.into();
        mail["message_id"] = "later-reply@example.org".into();
        mail["delivery_key"] = "4/12".into();
        mailbox
            .call::<_, ()>(&mut tx, "receive_v1", (mail.to_string(),))
            .await
            .unwrap();
        assert_eq!(
            tx.query(
                "SELECT ticket_id::bigint FROM helpdesk_incoming
                 WHERE delivery_key='4/12' AND disposition='reply'",
                &[],
            )
            .await
            .unwrap()[0]
                .get::<_, i64>(0),
            ticket_id
        );
        tx.execute("UPDATE helpdesk_team SET active=true WHERE id=$1", &[&team])
            .await
            .unwrap();
        tx.invalidate_all().await.unwrap();
        mailbox
            .call::<_, ()>(&mut tx, "connection_v1", ("synced".to_owned(),))
            .await
            .unwrap();
        assert!(
            tx.query("SELECT last_sync IS NOT NULL FROM helpdesk_mailbox", &[])
                .await
                .unwrap()[0]
                .get::<_, bool>(0)
        );
        let pending: i64 = tx
            .query(
                "SELECT id::bigint FROM helpdesk_incoming WHERE delivery_key='4/9'",
                &[],
            )
            .await
            .unwrap()[0]
            .get(0);
        tx.commit().await.unwrap();
        drop(tx);
        let mut both = Context::new();
        both.set(
            "allowed_company_ids",
            Value::List(vec![Value::Int(company), Value::Int(branch)].into()),
        );
        let mut tx = orm
            .begin_opts(
                BeginOptions::new(UserId::new(admin).unwrap())
                    .context(both)
                    .operation_identity(OperationIdentity::generate().unwrap()),
            )
            .await
            .unwrap();
        let desk = tx
            .env()
            .records("helpdesk.team")
            .unwrap()
            .browse([team])
            .unwrap();
        let refused = tx
            .savepoint(async |tx| desk.action_archive(tx).await)
            .await
            .unwrap_err();
        assert!(
            refused.message().contains("support@example.org"),
            "{refused}"
        );
        let review = tx
            .env()
            .records("helpdesk.incoming.review")
            .unwrap()
            .create(
                &mut tx,
                vec![
                    RawVals::new()
                        .set_cell("incoming_id", Cell::Id(pending))
                        .set_cell("ticket_id", Cell::Id(ticket_id))
                        .set_cell("body", Cell::Str("Confirmed by telephone.".into())),
                ],
            )
            .await
            .unwrap();
        // The menu opens with the mail that waits, and a published message leaves it.
        let screen = tx
            .query(
                "SELECT a.context::text,v.arch_db::text FROM ir_model_data d
                 JOIN ir_act_window a ON a.id=d.res_id JOIN ir_ui_view v ON v.id=a.search_view_id
                 WHERE d.module='helpdesk' AND d.name='incoming_mail'",
                &[],
            )
            .await
            .unwrap();
        assert!(
            screen[0]
                .get::<_, String>(0)
                .contains("search_default_to_review")
        );
        assert!(
            screen[0]
                .get::<_, String>(1)
                .contains("('disposition','=','review')")
        );
        assert_eq!(waiting(&mut tx).await, ["4/8", "4/9", "4/11"]);
        // Mail stays in the company that received it, also for a manager of both.
        let choose = |ticket: i64| RawVals::new().set_cell("ticket_id", Cell::Id(ticket));
        review.write(&mut tx, choose(foreign)).await.unwrap();
        let refused = tx
            .savepoint(async |tx| review.call::<_, Value>(tx, "action_publish", ()).await)
            .await
            .unwrap_err();
        assert!(refused.message().contains("mailbox's company"), "{refused}");
        review.write(&mut tx, choose(ticket_id)).await.unwrap();
        review
            .call::<_, Value>(&mut tx, "action_publish", ())
            .await
            .unwrap();
        assert_eq!(tx.query(
            "SELECT FROM helpdesk_incoming WHERE id=$1 AND disposition='reviewed' AND ticket_id=$2",
            &[&pending, &ticket_id],
        ).await.unwrap().len(), 1);
        assert_eq!(waiting(&mut tx).await, ["4/8", "4/11"]);
        // The file that waited with the message belongs to the published message now.
        let published = tx
            .query(
                "SELECT f.filename::text,f.content,i.files IS NULL FROM helpdesk_public_file f
                 JOIN helpdesk_update u ON u.id=f.update_id, helpdesk_incoming i
                 WHERE u.ticket_id=$1 AND u.kind='customer' AND u.body='Confirmed by telephone.'
                   AND i.id=$2",
                &[&ticket_id, &pending],
            )
            .await
            .unwrap();
        assert_eq!(published.len(), 1);
        assert_eq!(published[0].get::<_, String>(0), "photo.jpg");
        assert_eq!(published[0].get::<_, Vec<u8>>(1), b"photo");
        assert!(published[0].get::<_, bool>(2));

        // A ticket made for reviewed mail starts with a request, even when there is no agent
        // answer before the next customer message. The upgrade gives the same answers.
        let opened = create(
            &mut tx,
            "helpdesk.ticket",
            named("Printer offline").set_cell("team_id", Cell::Id(team)),
        )
        .await;
        let fresh = tx
            .env()
            .records("helpdesk.ticket")
            .unwrap()
            .browse([opened])
            .unwrap();
        for (key, replied) in [("4/8", false), ("4/11", true)] {
            let incoming: i64 = tx
                .query(
                    "SELECT id::bigint FROM helpdesk_incoming WHERE delivery_key=$1",
                    &[&key],
                )
                .await
                .unwrap()[0]
                .get(0);
            review
                .write(
                    &mut tx,
                    choose(opened).set_cell("incoming_id", Cell::Id(incoming)),
                )
                .await
                .unwrap();
            review
                .call::<_, Value>(&mut tx, "action_publish", ())
                .await
                .unwrap();
            assert_eq!(
                fresh.cell(&mut tx, "customer_replied").await.unwrap(),
                Cell::Bool(replied)
            );
            let refused = tx
                .savepoint(async |tx| review.call::<_, Value>(tx, "action_publish", ()).await)
                .await
                .unwrap_err();
            assert!(refused.message().contains("already been processed"));
            tx.flush().await.unwrap();
            tx.execute(
                "UPDATE helpdesk_ticket SET customer_replied=false WHERE id=$1",
                &[&opened],
            )
            .await
            .unwrap();
            let migration =
                include_str!("../../../addons/helpdesk/migrations/1.10/post-tickets.sql");
            for step in migration.split_inclusive(";\n") {
                tx.execute(step, &[]).await.unwrap();
            }
            tx.invalidate_all().await.unwrap();
            assert_eq!(
                fresh.cell(&mut tx, "customer_replied").await.unwrap(),
                Cell::Bool(replied)
            );
        }
        assert!(waiting(&mut tx).await.is_empty());
        let ticket = tx
            .env()
            .records("helpdesk.ticket")
            .unwrap()
            .browse([ticket_id])
            .unwrap();
        assert!(
            tx.savepoint(async |tx| ticket.action_archive(tx).await)
                .await
                .is_err()
        );
        ticket
            .call::<_, ()>(&mut tx, "action_resolve", ())
            .await
            .unwrap();
        ticket.action_archive(&mut tx).await.unwrap();
        tx.commit().await.unwrap();
        drop(tx);
        let mut tx = orm
            .begin_opts(
                BeginOptions::new(UserId::new(agent).unwrap())
                    .context(ctx)
                    .operation_identity(OperationIdentity::generate().unwrap()),
            )
            .await
            .unwrap();
        let ticket = tx
            .env()
            .records("helpdesk.ticket")
            .unwrap()
            .browse([ticket_id])
            .unwrap();
        mail["sender_verified"] = true.into();
        mail["message_id"] = "archived-case-reply@example.org".into();
        mail["delivery_key"] = "4/10".into();
        let mailbox = tx
            .env()
            .records("helpdesk.mailbox")
            .unwrap()
            .browse([mailbox_id])
            .unwrap();
        mailbox
            .call::<_, ()>(&mut tx, "receive_v1", (mail.to_string(),))
            .await
            .unwrap();
        let receipt = tx.query("SELECT disposition::text,ticket_id::bigint FROM helpdesk_incoming WHERE delivery_key='4/10'",&[]).await.unwrap();
        assert_eq!(receipt[0].get::<_, String>(0), "review");
        assert!(receipt[0].get::<_, Option<i64>>(1).is_none());
        assert_eq!(
            ticket.cell(&mut tx, "state").await.unwrap(),
            Cell::Str("resolved".into())
        );
        tx.commit().await.unwrap();
    });
}
