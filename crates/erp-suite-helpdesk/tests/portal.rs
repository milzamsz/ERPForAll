// SPDX-License-Identifier: MIT OR Apache-2.0
//! The installed portal and its JSON-2 methods under real customer and agent policies.
#![allow(clippy::unwrap_used, reason = "disposable database fixtures")]

#[path = "portal/archived.rs"]
mod archived;
mod common;
#[path = "portal/company_routes.rs"]
mod company_routes;
#[path = "portal/correspondence.rs"]
mod correspondence;
#[path = "portal/employees.rs"]
mod employees;
#[path = "portal/handling.rs"]
mod handling;
#[path = "portal/open_history.rs"]
mod open_history;
#[path = "portal/original_files.rs"]
mod original_files;
#[path = "portal/work_statement.rs"]
mod work_statement;
use erp_fields::{Cell, ErrorKind, RecId, Value, ValueMap};
use erp_orm::{
    BeginOptions, Command, Env, Operation, OperationIdentity, Orm, RawVals, Records, SUPERUSER_ID,
    Transaction, UserId,
    rpc::{BindError, Exposure, RpcArgs},
};
use serde_json::Value as Json;

async fn create(tx: &mut Transaction, model: &str, values: RawVals) -> i64 {
    tx.env()
        .records(model)
        .unwrap()
        .create(tx, vec![values])
        .await
        .unwrap()
        .int()
        .unwrap()
}

async fn xid(tx: &mut Transaction, module: &str, name: &str) -> i64 {
    tx.query(
        "SELECT res_id::bigint FROM ir_model_data WHERE module=$1 AND name=$2",
        &[&module, &name],
    )
    .await
    .unwrap()[0]
        .get(0)
}

async fn user(tx: &mut Transaction, login: &str, company: i64, org: i64, group: i64) -> (i64, i64) {
    let contact = create(
        tx,
        "res.partner",
        RawVals::new()
            .set_cell("name", Cell::Str(login.into()))
            .set_cell("parent_id", Cell::Id(org))
            .set_cell("company_id", Cell::Id(company)),
    )
    .await;
    let uid = create(
        tx,
        "res.users",
        RawVals::new()
            .set_cell("login", Cell::Str(login.into()))
            .set_cell("partner_id", Cell::Id(contact))
            .set_cell("name", Cell::Str(login.into()))
            .set_cell("company_id", Cell::Id(company))
            .set_commands(
                "company_ids",
                [Command::Set(vec![RecId::from_real(company).unwrap()])],
            )
            .set_commands(
                "group_ids",
                [Command::Set(vec![RecId::from_real(group).unwrap()])],
            ),
    )
    .await;
    (uid, contact)
}

async fn call(
    tx: &mut Transaction,
    method: &str,
    args: &[(&str, Value)],
) -> erp_fields::Result<Json> {
    let tickets = tx.env().records("helpdesk.ticket")?;
    call_on(tx, tickets, method, args).await
}

async fn call_on(
    tx: &mut Transaction,
    records: Records,
    method: &str,
    args: &[(&str, Value)],
) -> erp_fields::Result<Json> {
    let Some(Exposure::Exposed(exposed)) = tx.exposure().get(records.model_id(), method).cloned()
    else {
        return Err(erp_fields::Error::invariant(format!(
            "Missing RPC {method}"
        )));
    };
    let vals = ValueMap::from_iter(args.iter().map(|(k, v)| ((*k).to_owned(), v.clone())));
    let out = match exposed.call(tx, records, RpcArgs::new(vals)).await {
        Ok(v) => v,
        Err(BindError::Call(err)) => return Err(err),
        Err(e) => {
            return Err(erp_fields::Error::invariant(format!(
                "{method} RPC arguments: {e}"
            )));
        }
    };
    match out {
        Value::Bytes(raw) => Ok(Json::String(erp_fields::base64::encode(&raw))),
        other => erp_fields::convert::value_to_json(&other),
    }
}

async fn start(orm: &Orm, uid: i64) -> Transaction {
    orm.begin_opts(
        BeginOptions::new(UserId::new(uid).unwrap())
            .operation_identity(OperationIdentity::generate().unwrap()),
    )
    .await
    .unwrap()
}

#[test]
fn reporter_can_reply_and_download_while_pic_can_monitor_until_revoked() {
    common::run(|| async {
        let (db, installed) = common::installed(&["helpdesk"], false).await;
        let mut tx = erp_testkit::begin_audited_fixture(&installed, SUPERUSER_ID)
            .await
            .unwrap();
        let company = xid(&mut tx, "base", "main_company").await;
        let team = xid(&mut tx, "helpdesk", "team_support").await;
        let group = xid(&mut tx, "base", "group_portal").await;
        let agent_group = xid(&mut tx, "helpdesk", "group_helpdesk_agent").await;
        let org = create(
            &mut tx,
            "res.partner",
            RawVals::new().set_cell("name", Cell::Str("Customer AC".into())),
        )
        .await;
        common::ensure_admin(&mut tx, company).await;
        let (reporter, reporter_contact) =
            user(&mut tx, "customer-reporter", company, org, group).await;
        let other_org = create(
            &mut tx,
            "res.partner",
            RawVals::new().set_cell("name", Cell::Str("Other customer organization".into())),
        )
        .await;
        let (other_pic, other_pic_contact) =
            user(&mut tx, "other-supervisor", company, other_org, group).await;
        create(
            &mut tx,
            "helpdesk.portal.grant",
            RawVals::new()
                .set_cell("contact_id", Cell::Id(other_pic_contact))
                .set_cell("organization_id", Cell::Id(other_org))
                .set_cell("company_id", Cell::Id(company)),
        )
        .await;
        let (pic, contact) = user(&mut tx, "customer-supervisor", company, org, group).await;
        let (other, _) = user(&mut tx, "customer-peer", company, org, group).await;
        let (agent, _) = user(&mut tx, "support-agent", company, org, agent_group).await;
        let grant = create(
            &mut tx,
            "helpdesk.portal.grant",
            RawVals::new()
                .set_cell("contact_id", Cell::Id(contact))
                .set_cell("organization_id", Cell::Id(org))
                .set_cell("company_id", Cell::Id(company)),
        )
        .await;
        tx.commit().await.unwrap();
        drop(tx);

        let orm = common::policy_orm(&db, &installed).await;
        let mut tx = start(&orm, reporter).await;
        let index = call(&mut tx, "portal_index", &[("before_id", 0.into())])
            .await
            .unwrap();
        assert!(
            index["teams"]
                .as_array()
                .unwrap()
                .iter()
                .any(|row| row["id"] == team)
        );
        let detail = call(
            &mut tx,
            "portal_create",
            &[
                ("team_id", team.into()),
                ("subject", "Damaged delivery".into()),
                ("body", "Broken latch".into()),
            ],
        )
        .await
        .unwrap();
        let ticket = detail["id"].as_i64().unwrap();
        assert_eq!(detail["owner"], "Customer Support");
        assert!(detail["next_update_at"].is_string());
        let ticket_arg = ("ticket_id", Value::Int(ticket));
        let reply = call(
            &mut tx,
            "portal_reply",
            &[
                ticket_arg.clone(),
                ("body", "See attached photo".into()),
                ("filename", "evidence.txt".into()),
                ("content", "AAH/".into()),
            ],
        )
        .await
        .unwrap();
        // A portal account answers as the customer, not under a name.
        assert!(reply["events"][0]["author"].is_null());
        let file = reply["events"][0]["files"][0]["id"].as_i64().unwrap();
        assert_eq!(
            call(
                &mut tx,
                "portal_file",
                &[ticket_arg.clone(), ("file_id", file.into())]
            )
            .await
            .unwrap(),
            "AAH/"
        );
        assert!(
            !tx.env()
                .records("helpdesk.ticket")
                .unwrap()
                .has_access(&mut tx, Operation::Read)
                .await
                .unwrap()
        );
        assert!(
            !tx.env()
                .records("helpdesk.public.file")
                .unwrap()
                .has_access(&mut tx, Operation::Read)
                .await
                .unwrap()
        );
        tx.commit().await.unwrap();
        drop(tx);

        let mut tx = start(&orm, agent).await;
        let hidden = "Private diagnosis for the service team.";
        let request = erp_addon_mail::PostRequest::new(erp_addon_mail::Body::Text(hidden.into()));
        let record = tx
            .env()
            .records("helpdesk.ticket")
            .unwrap()
            .browse([ticket])
            .unwrap();
        let _: erp_addon_mail::Posted = record
            .call(&mut tx, "message_post", (request,))
            .await
            .unwrap();
        let update = call(
            &mut tx,
            "agent_reply",
            &[
                ticket_arg.clone(),
                ("body", "Replacement requested".into()),
                ("filename", "".into()),
                ("content", "".into()),
            ],
        )
        .await
        .unwrap();
        assert_eq!(update["events"][0]["kind"], "agent");
        let promised = erp_fields::DateTime::from_micros(
            erp_fields::DateTime::now().micros() + 7 * 86_400_000_000,
        )
        .to_string();
        let promise = call(
            &mut tx,
            "agent_promise",
            &[
                ticket_arg.clone(),
                ("at", Value::str(&promised)),
                ("next_action", "Inspect the replacement".into()),
                ("reason", "New inspection appointment".into()),
            ],
        )
        .await
        .unwrap();
        assert_eq!(promise["next_action"], "Inspect the replacement");
        assert_eq!(promise["next_update_at"], promised);
        assert_eq!(promise["events"][0]["kind"], "promise");
        assert!(
            promise["events"][0]["body"]
                .as_str()
                .unwrap()
                .contains("New inspection appointment")
        );
        tx.commit().await.unwrap();
        drop(tx);

        let mut tx = start(&orm, pic).await;
        let detail = call(&mut tx, "portal_detail", std::slice::from_ref(&ticket_arg))
            .await
            .unwrap();
        assert_eq!(detail["can_reply"], false);
        assert!(!detail.to_string().contains(hidden));
        assert_eq!(
            call(
                &mut tx,
                "portal_file",
                &[ticket_arg.clone(), ("file_id", file.into())]
            )
            .await
            .unwrap(),
            "AAH/"
        );
        assert_eq!(
            call(
                &mut tx,
                "portal_reply",
                &[
                    ticket_arg.clone(),
                    ("body", "PIC".into()),
                    ("filename", "".into()),
                    ("content", "".into())
                ]
            )
            .await
            .unwrap_err()
            .kind(),
            ErrorKind::Access
        );
        tx.rollback().await.unwrap();
        drop(tx);

        let mut tx = start(&orm, other).await;
        assert_eq!(
            call(&mut tx, "portal_detail", std::slice::from_ref(&ticket_arg))
                .await
                .unwrap_err()
                .kind(),
            ErrorKind::Access
        );
        tx.rollback().await.unwrap();
        drop(tx);
        let mut tx = installed.begin(SUPERUSER_ID).await.unwrap();
        tx.env()
            .records("res.partner")
            .unwrap()
            .browse([reporter_contact])
            .unwrap()
            .write(
                &mut tx,
                RawVals::new().set_cell("parent_id", Cell::Id(other_org)),
            )
            .await
            .unwrap();
        tx.commit().await.unwrap();
        drop(tx);
        let mut tx = start(&orm, other_pic).await;
        assert_eq!(
            call(&mut tx, "portal_detail", std::slice::from_ref(&ticket_arg))
                .await
                .unwrap_err()
                .kind(),
            ErrorKind::Access
        );
        tx.rollback().await.unwrap();
        drop(tx);

        let mut tx = installed.begin(SUPERUSER_ID).await.unwrap();
        tx.env()
            .records("helpdesk.portal.grant")
            .unwrap()
            .browse([grant])
            .unwrap()
            .unlink(&mut tx)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        drop(tx);
        let mut tx = start(&orm, pic).await;
        assert_eq!(
            call(
                &mut tx,
                "portal_file",
                &[ticket_arg, ("file_id", file.into())]
            )
            .await
            .unwrap_err()
            .kind(),
            ErrorKind::Access
        );
    });
}

/// A historical closure must not emit the standard creation message, route an agent or start
/// another cycle. Dates and the original source observations survive a replay byte for byte.
#[test]
fn a_manager_restores_closed_evidence_without_live_service_effects() {
    common::run(|| async {
        let (db, installed) = common::installed(&["helpdesk"], false).await;
        let mut tx = erp_testkit::begin_audited_fixture(&installed, SUPERUSER_ID)
            .await
            .unwrap();
        let company = xid(&mut tx, "base", "main_company").await;
        common::ensure_admin(&mut tx, company).await;
        let team = xid(&mut tx, "helpdesk", "team_support").await;
        let resolved = xid(&mut tx, "helpdesk", "stage_resolved").await;
        let opened = xid(&mut tx, "helpdesk", "stage_open").await;
        let manager_group = xid(&mut tx, "helpdesk", "group_helpdesk_manager").await;
        let agent_group = xid(&mut tx, "helpdesk", "group_helpdesk_agent").await;
        let portal_group = xid(&mut tx, "base", "group_portal").await;
        let org = create(
            &mut tx,
            "res.partner",
            RawVals::new().set_cell("name", Cell::Str("Customer".into())),
        )
        .await;
        let (manager, _) = user(&mut tx, "history-manager", company, org, manager_group).await;
        let (agent, _) = user(&mut tx, "history-agent", company, org, agent_group).await;
        let (customer, contact) =
            user(&mut tx, "history-customer", company, org, portal_group).await;
        let (outsider, _) =
            user(&mut tx, "history-other-contact", company, org, portal_group).await;
        tx.commit().await.unwrap();
        drop(tx);
        let orm = common::policy_orm(&db, &installed).await;
        let source = serde_json::json!({"source":"prior service desk","key":"source-7","reference":"PRIOR-731",
            "name":"Resolved request","company_id":company,"team_id":team,"stage_id":resolved,
            "original_stage":"Archived resolution","priority":"1","partner_id":contact,"organization_id":org,
            "user_id":agent,"opened_at":"2021-06-01 10:00:00","first_response_at":"2021-06-01 10:15:00",
            "response_due_at":"2021-06-01 12:00:00","resolved_at":"2021-06-04 18:00:00",
            "events":[{"key":"e1","kind":"first resolution","at":"2021-06-02 17:30:00","actor_id":agent},
            {"key":"e2","kind":"reopened","at":"2021-06-03 08:00:00","actor_id":customer},
            {"key":"e3","kind":"team","at":"2021-06-06 12:00:00","author_partner_id":contact,"previous":"Field","value":"Office"},
            {"key":"e4","kind":"assignee","at":"2021-06-10 08:30:00","actor_id":agent,"previous":"Prior assignee"}]});
        let arg = |src: &Json| ("original", Value::Str(src.to_string().into()));
        let mut tx = start(&orm, agent).await;
        assert_eq!(
            call(&mut tx, "restore_closed_history", &[arg(&source)])
                .await
                .unwrap_err()
                .kind(),
            ErrorKind::Access
        );
        drop(tx);
        let mut tx = start(&orm, manager).await;
        let mut wrong = source.clone();
        wrong["stage_id"] = opened.into();
        assert!(
            call(&mut tx, "restore_closed_history", &[arg(&wrong)])
                .await
                .is_err()
        );
        let mut wrong = source.clone();
        wrong["company_id"] = 999_999.into();
        assert_eq!(
            call(&mut tx, "restore_closed_history", &[arg(&wrong)])
                .await
                .unwrap_err()
                .kind(),
            ErrorKind::Access
        );
        let mut wrong = source.clone();
        wrong["resolved_at"] = "2019-06-01 10:00:00".into();
        assert!(
            call(&mut tx, "restore_closed_history", &[arg(&wrong)])
                .await
                .is_err()
        );
        for (kind, at) in [
            ("stage", "2021-06-06 12:00:00"),
            ("closed", "2021-06-06 12:00:00"),
            ("assignee", "2021-05-31 12:00:00"),
        ] {
            let mut wrong = source.clone();
            wrong["events"][2]["kind"] = kind.into();
            wrong["events"][2]["at"] = at.into();
            assert!(
                call(&mut tx, "restore_closed_history", &[arg(&wrong)])
                    .await
                    .is_err()
            );
        }
        let ticket = call(&mut tx, "restore_closed_history", &[arg(&source)])
            .await
            .unwrap()
            .as_i64()
            .unwrap();
        assert_eq!(
            call(&mut tx, "restore_closed_history", &[arg(&source)])
                .await
                .unwrap(),
            ticket
        );
        let mut conflict = source.clone();
        conflict["name"] = "Changed".into();
        assert!(
            call(&mut tx, "restore_closed_history", &[arg(&conflict)])
                .await
                .is_err()
        );
        let row = tx
            .env()
            .records("helpdesk.ticket")
            .unwrap()
            .browse([ticket])
            .unwrap();
        assert_eq!(
            row.cell(&mut tx, "state").await.unwrap(),
            Cell::Str("resolved".into())
        );
        assert_eq!(
            row.cell(&mut tx, "reference").await.unwrap(),
            Cell::Str("PRIOR-731".into())
        );
        for field in [
            "opened_at",
            "resolved_at",
            "first_response_at",
            "response_due_at",
        ] {
            assert_eq!(
                row.cell(&mut tx, field).await.unwrap(),
                Cell::DateTime(
                    erp_fields::DateTime::parse_odoo(source[field].as_str().unwrap()).unwrap()
                )
            );
        }
        for field in [
            "next_update_at",
            "risk_at",
            "cycle_started_at",
            "resolution_due_at",
        ] {
            assert_eq!(row.cell(&mut tx, field).await.unwrap(), Cell::Null);
        }
        assert!(
            matches!(row.cell(&mut tx,"original_history").await.unwrap(),Cell::Json(received) if received.as_ref()==&source)
        );
        let count: i64=tx.query("SELECT (SELECT count(*) FROM mail_message WHERE model='helpdesk.ticket' AND res_id=$1) + (SELECT count(*) FROM helpdesk_update WHERE ticket_id=$1) + (SELECT count(*) FROM helpdesk_sla_cycle WHERE ticket_id=$1)",&[&ticket]).await.unwrap()[0].get(0);
        assert_eq!(count, 0);
        tx.commit().await.unwrap();
        drop(tx);
        correspondence::check(&orm, ticket, manager, agent, customer, outsider, contact).await;
        original_files::check(&orm, ticket, manager, customer, outsider, company).await;
        work_statement::check(&orm, &source, manager, customer, outsider, contact).await;
        let mut tx = start(&orm, manager).await;
        let row = tx
            .env()
            .records("helpdesk.ticket")
            .unwrap()
            .browse([ticket])
            .unwrap();
        assert!(
            row.write(
                &mut tx,
                RawVals::new().set_cell("original_key", Cell::Str("modified".into()))
            )
            .await
            .is_err()
        );
        drop(tx);
        let mut tx = start(&orm, customer).await;
        let detail = call(&mut tx, "portal_detail", &[("ticket_id", ticket.into())])
            .await
            .unwrap();
        assert!(!detail.to_string().contains("first resolution"));
        assert!(
            call(&mut tx, "restore_closed_history", &[arg(&source)])
                .await
                .is_err()
        );
        let reopened = call(&mut tx, "portal_reopen", &[("ticket_id", ticket.into())])
            .await
            .unwrap();
        assert_eq!(reopened["state"], "open");
        tx.commit().await.unwrap();
        drop(tx);
        let mut tx = start(&orm, manager).await;
        let row = tx
            .env()
            .records("helpdesk.ticket")
            .unwrap()
            .browse([ticket])
            .unwrap();
        assert!(matches!(
            row.cell(&mut tx, "resolution_due_at").await.unwrap(),
            Cell::DateTime(_)
        ));
        assert!(
            matches!(row.cell(&mut tx,"original_history").await.unwrap(),Cell::Json(received) if received.as_ref()==&source)
        );
        let mut unknown_response = source.clone();
        let header = unknown_response.as_object_mut().unwrap();
        header.remove("first_response_at");
        header.remove("response_due_at");
        header.insert("key".into(), "source-8".into());
        header.insert("reference".into(), "PRIOR-732".into());
        let second = call(&mut tx, "restore_closed_history", &[arg(&unknown_response)])
            .await
            .unwrap()
            .as_i64()
            .unwrap();
        tx.commit().await.unwrap();
        drop(tx);
        let mut tx = start(&orm, customer).await;
        call(&mut tx, "portal_reopen", &[("ticket_id", second.into())])
            .await
            .unwrap();
        tx.commit().await.unwrap();
        drop(tx);
        let mut tx = start(&orm, manager).await;
        let row = tx
            .env()
            .records("helpdesk.ticket")
            .unwrap()
            .browse([second])
            .unwrap();
        assert_eq!(
            row.cell(&mut tx, "response_started_at").await.unwrap(),
            row.cell(&mut tx, "cycle_started_at").await.unwrap()
        );
        assert!(matches!(
            row.cell(&mut tx, "response_due_at").await.unwrap(),
            Cell::DateTime(_)
        ));
    });
}

#[path = "portal/named.rs"]
mod named;
