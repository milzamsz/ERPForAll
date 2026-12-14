// SPDX-License-Identifier: MIT OR Apache-2.0
//! The connector calls the same installed mailbox methods as JSON-2.
#![allow(clippy::unwrap_used, reason = "disposable database fixture")]
mod common;
use erp_fields::{Cell, RecId, Value};
use erp_orm::{BeginOptions, Command, Context, OperationIdentity, RawVals, SUPERUSER_ID, UserId};
use serde_json::json;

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
        mail["references"] = json!([outgoing[0].get::<_, String>(0)]);
        mail["attachments"] = json!([]);
        mail["message_id"] = "reply@example.org".into();
        mail["delivery_key"] = "4/7".into();
        mailbox
            .call::<_, ()>(&mut tx, "receive_v1", (mail.to_string(),))
            .await
            .unwrap();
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
        let mut tx = orm
            .begin_opts(
                BeginOptions::new(UserId::new(admin).unwrap())
                    .context(ctx.clone())
                    .operation_identity(OperationIdentity::generate().unwrap()),
            )
            .await
            .unwrap();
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
        review
            .call::<_, Value>(&mut tx, "action_publish", ())
            .await
            .unwrap();
        assert_eq!(tx.query(
            "SELECT FROM helpdesk_incoming WHERE id=$1 AND disposition='reviewed' AND ticket_id=$2",
            &[&pending, &ticket_id],
        ).await.unwrap().len(), 1);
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
