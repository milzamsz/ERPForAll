// SPDX-License-Identifier: MIT OR Apache-2.0
use super::*;

#[test]
fn named_portal_contacts_receive_only_their_ticket_capabilities() {
    common::run(|| async {
        let (db, installed) = common::installed(&["helpdesk"], false).await;
        let mut tx = erp_testkit::begin_audited_fixture(&installed, SUPERUSER_ID)
            .await
            .unwrap();
        let company = xid(&mut tx, "base", "main_company").await;
        common::ensure_admin(&mut tx, company).await;
        let team = xid(&mut tx, "helpdesk", "team_support").await;
        let portal = xid(&mut tx, "base", "group_portal").await;
        let agent_role = xid(&mut tx, "helpdesk", "group_helpdesk_agent").await;
        let currency = xid(&mut tx, "base", "USD").await;
        let second_company = create(
            &mut tx,
            "res.company",
            RawVals::new()
                .set_cell("name", Cell::Str("Second service company".into()))
                .set_cell("currency_id", Cell::Id(currency)),
        )
        .await;
        let manager = xid(&mut tx, "helpdesk", "group_helpdesk_manager").await;
        let org = create(
            &mut tx,
            "res.partner",
            RawVals::new().set_cell("name", Cell::Str("Customer".into())),
        )
        .await;
        let (owner, owner_contact) = user(&mut tx, "reporter", company, org, portal).await;
        let (teammate, teammate_contact) = user(&mut tx, "invited", company, org, portal).await;
        let (supervisor, supervisor_contact) =
            user(&mut tx, "supervisor", company, org, portal).await;
        let (admin, _) = user(&mut tx, "case-manager", company, org, manager).await;
        let (agent, _) = user(&mut tx, "queue-agent", company, org, agent_role).await;
        let (_, external_contact) = user(&mut tx, "external", second_company, org, portal).await;
        let base = RawVals::new()
            .set_cell("company_id", Cell::Id(company))
            .set_cell("team_id", Cell::Id(team))
            .set_cell("partner_id", Cell::Id(owner_contact));
        let hidden = create(
            &mut tx,
            "helpdesk.ticket",
            base.clone()
                .set_cell("name", Cell::Str("Restricted service".into()))
                .set_cell("portal_named_only", Cell::Bool(true)),
        )
        .await;
        let ordinary = create(
            &mut tx,
            "helpdesk.ticket",
            base.set_cell("name", Cell::Str("Ordinary service".into())),
        )
        .await;
        create(
            &mut tx,
            "helpdesk.portal.grant",
            RawVals::new()
                .set_cell("contact_id", Cell::Id(supervisor_contact))
                .set_cell("organization_id", Cell::Id(org))
                .set_cell("company_id", Cell::Id(company)),
        )
        .await;
        tx.commit().await.unwrap();
        drop(tx);
        let orm = common::policy_orm(&db, &installed).await;
        let mut tx = start(&orm, agent).await;
        let t = tx
            .env()
            .records("helpdesk.ticket")
            .unwrap()
            .browse([hidden])
            .unwrap();
        assert!(
            t.write(
                &mut tx,
                RawVals::new().set_cell("portal_named_only", Cell::Bool(false))
            )
            .await
            .is_err()
        );
        drop(tx);
        let mut tx = start(&orm, admin).await;
        let grants = tx.env().records("helpdesk.portal.ticket.grant").unwrap();
        assert!(
            grants
                .create(
                    &mut tx,
                    vec![
                        RawVals::new()
                            .set_cell("ticket_id", Cell::Id(hidden))
                            .set_cell("contact_id", Cell::Id(external_contact))
                    ]
                )
                .await
                .is_err()
        );
        drop(tx);
        let mut tx = start(&orm, admin).await;
        let grant = create(
            &mut tx,
            "helpdesk.portal.ticket.grant",
            RawVals::new()
                .set_cell("contact_id", Cell::Id(teammate_contact))
                .set_cell("ticket_id", Cell::Id(hidden))
                .set_cell("can_reply", Cell::Bool(true))
                .set_cell("can_rate", Cell::Bool(true)),
        )
        .await;
        tx.commit().await.unwrap();
        drop(tx);
        let hidden_id = ("ticket_id", Value::Int(hidden));
        let ordinary_id = ("ticket_id", Value::Int(ordinary));
        for user in [owner, supervisor] {
            let mut tx = start(&orm, user).await;
            assert!(
                call(&mut tx, "portal_detail", std::slice::from_ref(&ordinary_id))
                    .await
                    .is_ok()
            );
            assert_eq!(
                call(&mut tx, "portal_detail", std::slice::from_ref(&hidden_id))
                    .await
                    .unwrap_err()
                    .kind(),
                ErrorKind::Access
            );
        }
        let mut tx = start(&orm, teammate).await;
        let index = call(&mut tx, "portal_index", &[("before_id", 0.into())])
            .await
            .unwrap();
        assert!(index["tickets"].as_array().unwrap().is_empty());
        let detail = call(&mut tx, "portal_detail", std::slice::from_ref(&hidden_id))
            .await
            .unwrap();
        assert_eq!(detail["can_reply"], true);
        assert_eq!(detail["can_reopen"], false);
        assert_eq!(detail["can_rate"], true);
        let reply = call(
            &mut tx,
            "portal_reply",
            &[
                hidden_id.clone(),
                ("body", "Customer response".into()),
                ("filename", "file.txt".into()),
                ("content", "YWI=".into()),
            ],
        )
        .await
        .unwrap();
        let file = reply["events"]
            .as_array()
            .unwrap()
            .iter()
            .flat_map(|e| e["files"].as_array().unwrap())
            .next()
            .unwrap()["id"]
            .as_i64()
            .unwrap();
        assert_eq!(
            call(
                &mut tx,
                "portal_file",
                &[hidden_id.clone(), ("file_id", file.into())]
            )
            .await
            .unwrap(),
            "YWI="
        );
        tx.commit().await.unwrap();
        drop(tx);
        let mut tx = start(&orm, admin).await;
        let t = tx
            .env()
            .records("helpdesk.ticket")
            .unwrap()
            .browse([hidden])
            .unwrap();
        let staff_reply = call(
            &mut tx,
            "agent_reply",
            &[
                hidden_id.clone(),
                ("body", "Visible on the signed-in case".into()),
                ("filename", "".into()),
                ("content", "".into()),
            ],
        )
        .await
        .unwrap();
        let action = xid(&mut tx, "helpdesk", "portal_tickets_action").await;
        assert_eq!(
            staff_reply["portal_path"],
            format!("/erp/action-{action}?active_id={hidden}&cids={company}")
        );
        let messages:i64=tx.query("SELECT count(*) FROM mail_outgoing WHERE source_model='helpdesk.ticket' AND source_id=$1",&[&hidden]).await.unwrap()[0].get(0);
        assert_eq!(messages, 0);
        t.call::<(), ()>(&mut tx, "action_resolve", ())
            .await
            .unwrap();
        let r = tx
            .env()
            .records("helpdesk.portal.ticket.grant")
            .unwrap()
            .browse([grant])
            .unwrap();
        r.write(&mut tx, RawVals::new().set_cell("listed", Cell::Bool(true)))
            .await
            .unwrap();
        tx.commit().await.unwrap();
        drop(tx);
        let mut tx = start(&orm, teammate).await;
        assert_eq!(
            call(&mut tx, "portal_reopen", std::slice::from_ref(&hidden_id))
                .await
                .unwrap_err()
                .kind(),
            ErrorKind::Access
        );
        let rated = call(
            &mut tx,
            "portal_rate",
            &[hidden_id.clone(), ("stars", 5.into())],
        )
        .await
        .unwrap();
        assert_eq!(rated["rating"], 5);
        let visible = call(&mut tx, "portal_index", &[("before_id", 0.into())])
            .await
            .unwrap();
        assert_eq!(visible["tickets"][0]["id"], hidden);
        tx.commit().await.unwrap();
        drop(tx);
        let mut tx = start(&orm, admin).await;
        let r = tx
            .env()
            .records("helpdesk.portal.ticket.grant")
            .unwrap()
            .browse([grant])
            .unwrap();
        r.unlink(&mut tx).await.unwrap();
        tx.commit().await.unwrap();
        drop(tx);
        let mut tx = start(&orm, teammate).await;
        assert_eq!(
            call(
                &mut tx,
                "portal_file",
                &[hidden_id.clone(), ("file_id", file.into())]
            )
            .await
            .unwrap_err()
            .kind(),
            ErrorKind::Access
        );
        assert_eq!(
            call(
                &mut tx,
                "public_history",
                &[hidden_id, ("before_id", 10000.into())]
            )
            .await
            .unwrap_err()
            .kind(),
            ErrorKind::Access
        );
    });
}
