// SPDX-License-Identifier: MIT OR Apache-2.0
//! Install all four optional bridges and exercise the same workflow and public projection
//! as the ticket form. The return and credit demo use real stock and accounting actions.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "integration test assertions"
)]
mod common;
use erp_fields::serde_json::{self, Value as Json};
use erp_fields::{Cell, ErrorKind, RecId, Value};
use erp_orm::{Command, Context, Operation, RawVals, Records, SUPERUSER_ID, Transaction, UserId};

async fn xid(tx: &mut Transaction, module: &str, name: &str) -> i64 {
    tx.query(
        "SELECT res_id FROM ir_model_data WHERE module=$1 AND name=$2",
        &[&module, &name],
    )
    .await
    .unwrap()[0]
        .get(0)
}

async fn action(tx: &mut Transaction, ticket: &Records, method: &'static str) -> i64 {
    let result: Value = ticket.call(tx, method, ()).await.unwrap();
    match result {
        Value::Json(v) => v["res_id"].as_i64().unwrap(),
        _ => panic!("Expected a saved follow-up record"),
    }
}

async fn milestones(tx: &mut Transaction, ticket: &Records) -> Vec<Json> {
    let result: Value = ticket
        .call(tx, "_helpdesk_public_milestones", ())
        .await
        .unwrap();
    let Value::Json(v) = result else {
        panic!("Expected portal milestones")
    };
    v.as_array().unwrap().clone()
}

#[test]
fn customer_sees_only_their_own_released_followups_and_retries_reopen_the_same_document() {
    common::run(|| async {
        let (db, orm) = common::installed(
            &[
                "helpdesk_project",
                "helpdesk_sale",
                "helpdesk_stock",
                "helpdesk_account",
            ],
            true,
        )
        .await;
        let mut setup = erp_testkit::begin_audited_fixture(&orm, SUPERUSER_ID)
            .await
            .unwrap();
        let company = xid(&mut setup, "base", "main_company").await;
        let ticket_id = xid(&mut setup, "helpdesk", "ticket_damaged_delivery").await;
        common::ensure_admin(&mut setup, company).await;
        let group = xid(&mut setup, "helpdesk", "group_helpdesk_agent").await;
        let agent = setup
            .env()
            .records("res.users")
            .unwrap()
            .create(
                &mut setup,
                vec![
                    RawVals::new()
                        .set_cell("login", Cell::Str("helpdesk-only-agent".into()))
                        .set_cell("name", Cell::Str("Support only".into()))
                        .set_cell("company_id", Cell::Id(company))
                        .set_commands(
                            "company_ids",
                            [Command::link(RecId::from_real(company).unwrap())],
                        )
                        .set_commands(
                            "group_ids",
                            [Command::set([RecId::from_real(group).unwrap()])],
                        ),
                ],
            )
            .await
            .unwrap()
            .int()
            .unwrap();
        setup.commit().await.unwrap();
        drop(setup);

        let mut tx = orm
            .begin_with(SUPERUSER_ID, Context::new().with_company_id(company))
            .await
            .unwrap();
        let env = tx.env();
        let ticket = env
            .records("helpdesk.ticket")
            .unwrap()
            .browse([ticket_id])
            .unwrap();
        let demo = milestones(&mut tx, &ticket).await;
        for phase in ["Return received", "Credit note issued"] {
            let event = demo.iter().find(|row| row["body"] == phase).expect(phase);
            assert!(!event["reference"].as_str().unwrap().is_empty());
        }
        for method in [
            "action_helpdesk_return",
            "action_helpdesk_credit_note",
            "action_helpdesk_quotation",
        ] {
            let first = action(&mut tx, &ticket, method).await;
            assert_eq!(first, action(&mut tx, &ticket, method).await);
        }
        let credit_view = xid(&mut tx, "account", "view_invoice_form").await;
        let Value::Json(credit) = ticket
            .call::<(), Value>(&mut tx, "action_helpdesk_credit_note", ())
            .await
            .unwrap()
        else {
            panic!("Expected credit-note window");
        };
        assert_eq!(credit["views"][0][0], credit_view);
        assert!(
            milestones(&mut tx, &ticket)
                .await
                .iter()
                .all(|e| e["kind"] != "sale_order"),
            "draft quotation stays private"
        );

        let quotation = action(&mut tx, &ticket, "action_helpdesk_quotation").await;
        let order = env
            .records("sale.order")
            .unwrap()
            .browse([quotation])
            .unwrap();
        order
            .call::<(), ()>(&mut tx, "action_quotation_sent", ())
            .await
            .unwrap();
        let sent = milestones(&mut tx, &ticket).await;
        assert!(sent.iter().any(|event| event["body"] == "Quotation sent"
            && !event["reference"].as_str().unwrap().is_empty()));

        let exchange = action(&mut tx, &ticket, "action_helpdesk_exchange").await;
        assert_eq!(
            exchange,
            action(&mut tx, &ticket, "action_helpdesk_exchange").await
        );
        assert!(
            !milestones(&mut tx, &ticket)
                .await
                .iter()
                .any(|event| event["body"] == "Replacement shipped")
        );
        let replacement = env
            .records("stock.picking")
            .unwrap()
            .browse([exchange])
            .unwrap();
        replacement
            .call::<(), ()>(&mut tx, "button_validate", ())
            .await
            .unwrap();
        assert!(
            milestones(&mut tx, &ticket)
                .await
                .iter()
                .any(|event| event["body"] == "Replacement shipped")
        );

        let project = env
            .records("project.project")
            .unwrap()
            .create(
                &mut tx,
                vec![
                    RawVals::new()
                        .set_cell("name", Cell::Str("Repairs".into()))
                        .set_cell("company_id", Cell::Id(company)),
                ],
            )
            .await
            .unwrap();
        ticket
            .write(
                &mut tx,
                RawVals::new().set_cell("followup_project_id", Cell::Id(project.ids()[0])),
            )
            .await
            .unwrap();
        let task = action(&mut tx, &ticket, "action_helpdesk_task").await;
        assert_eq!(task, action(&mut tx, &ticket, "action_helpdesk_task").await);
        let task = env.records("project.task").unwrap().browse([task]).unwrap();
        task.write(
            &mut tx,
            RawVals::new()
                .set_cell("state", Cell::Str("done".into()))
                .set_cell("name", Cell::Str("Private engineering detail".into())),
        )
        .await
        .unwrap();
        let trail = milestones(&mut tx, &ticket).await;
        assert!(trail.iter().any(|row| row["body"] == "Work started"));
        assert!(trail.iter().any(|row| row["body"] == "Work completed"));
        assert!(
            !serde_json::to_string(&trail)
                .unwrap()
                .contains("Private engineering detail")
        );

        // Transferring a source to another customer must revoke its old public history.
        let other_customer = xid(&mut tx, "base", "partner_demo_toko_maju").await;
        task.write(
            &mut tx,
            RawVals::new().set_cell("partner_id", Cell::Id(other_customer)),
        )
        .await
        .unwrap();
        assert!(
            milestones(&mut tx, &ticket)
                .await
                .iter()
                .all(|row| row["kind"] != "project_task")
        );
        let foreign = xid(&mut tx, "sale", "sale_order_demo_1").await;
        ticket
            .write(
                &mut tx,
                RawVals::new().set_cell("followup_order_id", Cell::Id(foreign)),
            )
            .await
            .unwrap();
        let err = ticket
            .call::<(), Value>(&mut tx, "action_helpdesk_quotation", ())
            .await
            .unwrap_err();
        assert!(err.to_string().contains("customer organization"), "{err}");
        tx.rollback().await.unwrap();
        drop(tx);
        // Hold an older snapshot across another agent's creation. Retrying that same
        // operation opens the winner's quotation, even though it was missing in the snapshot.
        let context = Context::new().with_company_id(company);
        let mut stale = orm.begin_with(SUPERUSER_ID, context.clone()).await.unwrap();
        let stale_ticket = stale
            .env()
            .records("helpdesk.ticket")
            .unwrap()
            .browse([ticket_id])
            .unwrap();
        stale_ticket.cell(&mut stale, "name").await.unwrap();
        let mut winner = orm.begin_with(SUPERUSER_ID, context.clone()).await.unwrap();
        let winning_ticket = winner
            .env()
            .records("helpdesk.ticket")
            .unwrap()
            .browse([ticket_id])
            .unwrap();
        let created = action(&mut winner, &winning_ticket, "action_helpdesk_quotation").await;
        winner.commit().await.unwrap();
        drop(winner);
        let conflict = stale_ticket
            .call::<(), Value>(&mut stale, "action_helpdesk_quotation", ())
            .await
            .unwrap_err();
        assert_eq!(conflict.sqlstate(), Some("40001"), "{conflict}");
        stale.rollback().await.unwrap();
        drop(stale);
        let mut retry = orm.begin_with(SUPERUSER_ID, context).await.unwrap();
        let retry_ticket = retry
            .env()
            .records("helpdesk.ticket")
            .unwrap()
            .browse([ticket_id])
            .unwrap();
        assert_eq!(
            action(&mut retry, &retry_ticket, "action_helpdesk_quotation").await,
            created
        );
        retry.rollback().await.unwrap();
        drop(retry);
        // A ticket agent may work on this ticket, yet the linked source records keep their ACLs.
        let policy = common::policy_orm(&db, &orm).await;
        let mut limited = policy
            .begin_with(
                UserId::new(agent).unwrap(),
                Context::new().with_company_id(company),
            )
            .await
            .unwrap();
        let own_ticket = limited
            .env()
            .records("helpdesk.ticket")
            .unwrap()
            .browse([ticket_id])
            .unwrap();
        own_ticket
            .check_access(&mut limited, Operation::Write)
            .await
            .unwrap();
        for method in [
            "action_helpdesk_quotation",
            "action_helpdesk_credit_note",
            "action_helpdesk_return",
        ] {
            let denied = own_ticket
                .call::<(), Value>(&mut limited, method, ())
                .await
                .unwrap_err();
            assert_eq!(denied.kind(), ErrorKind::Access, "{method}: {denied}");
        }
        limited.rollback().await.unwrap();
        drop(limited);
        drop(policy);
        drop(orm);
        db.cleanup().await.unwrap();
    });
}
