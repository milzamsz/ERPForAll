// SPDX-License-Identifier: MIT OR Apache-2.0
//! Installed meetings, invitations, free/busy privacy and recurring meetings.
#![allow(clippy::unwrap_used, reason = "disposable database fixtures")]

mod common;
use erp_fields::{Cell, RecId, Value, ValueMap};
use erp_orm::{
    BeginOptions, Command, OperationIdentity, Orm, RawVals, SUPERUSER_ID, Transaction, UserId,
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
    let model = tx.env().records("calendar.event")?;
    let Some(Exposure::Exposed(exposed)) = tx.exposure().get(model.model_id(), method).cloned()
    else {
        return Err(erp_fields::Error::invariant(format!(
            "Missing RPC {method}"
        )));
    };
    let vals = ValueMap::from_iter(args.iter().map(|(k, v)| ((*k).to_owned(), v.clone())));
    let out = match exposed.call(tx, model, RpcArgs::new(vals)).await {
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
fn recurring_private_meeting_survives_dst_and_protects_invitations() {
    common::run(|| async {
        let (db, orm) = common::installed(&["calendar"], false).await;
        let mut setup = erp_testkit::begin_audited_fixture(&orm, SUPERUSER_ID)
            .await
            .unwrap();
        let c = xid(&mut setup, "base", "main_company").await;
        common::ensure_admin(&mut setup, c).await;
        let group = xid(&mut setup, "base", "group_user").await;
        let org = create(
            &mut setup,
            "res.partner",
            RawVals::new().set_cell("name", Cell::Str("Calendar fixture".into())),
        )
        .await;
        let (owner, _) = user(&mut setup, "calendar-organizer", c, org, group).await;
        let (guest, _) = user(&mut setup, "calendar-guest", c, org, group).await;
        let (outsider, _) = user(&mut setup, "calendar-colleague", c, org, group).await;
        setup.commit().await.unwrap();
        drop(setup);
        let orm = common::policy_orm(&db, &orm).await;
        let mut tx = start(&orm, owner).await;
        let event = tx.env().records("calendar.event").unwrap();
        let requested = vec![
            Value::list([Value::False, Value::str("calendar")]),
            Value::list([Value::False, Value::str("search")]),
        ];
        let description: Value = event
            .call(&mut tx, "get_views", (requested, 1_u64, None::<ValueMap>))
            .await
            .unwrap();
        let Value::Json(description) = description else {
            panic!("Expected native calendar metadata");
        };
        let calendar = &description["views"][0];
        assert_eq!(calendar["type"], "calendar");
        let root = &calendar["nodes"][calendar["root"].as_u64().unwrap() as usize];
        assert_eq!(root["mode"], "week", "{root}");
        assert_eq!(root["scales"], serde_json::json!(["day", "week", "month"]));
        let action: Value = tx
            .env()
            .records("ir.actions.act_window")
            .unwrap()
            .call(
                &mut tx,
                "erp_load_web_action_ref",
                ("calendar.action_meeting_calendar".to_owned(),),
            )
            .await
            .unwrap();
        let Value::Json(action) = action else {
            panic!("Expected native window action");
        };
        assert_eq!(action["model"], "calendar.event", "{action}");
        assert_eq!(action["views"][0]["type"], "calendar");
        let draft=serde_json::json!({"name":"Private interview","key":"dst-series-1","location":"Room 2","description":"Confidential","start":"2026-10-26 13:00:00","end":"2026-10-26 14:00:00","zone":"America/New_York","frequency":"weekly","count":2,"all_day":false,"private":true,"reminder":15,"attendees":[guest],"guests":[],"destination":"internal"}).to_string();
        let saved = call(
            &mut tx,
            "save_meeting",
            &[
                ("payload", draft.into()),
                ("event_id", 0.into()),
                ("revision", 0.into()),
            ],
        )
        .await
        .unwrap();
        let id = saved["id"].as_i64().unwrap();
        assert_eq!(saved["occurrences"], 2);
        tx.commit().await.unwrap();
        drop(tx);
        let range = [
            ("start", "2026-10-25 00:00:00".into()),
            ("end", "2026-11-05 00:00:00".into()),
            ("team", true.into()),
        ];
        let mut tx = start(&orm, outsider).await;
        let team = call(&mut tx, "agenda", &range).await.unwrap();
        let meetings = team["meetings"].as_array().unwrap();
        assert_eq!(meetings.len(), 2);
        assert_eq!(meetings[1]["start"], "2026-11-02 14:00:00");
        assert_eq!(meetings[0]["name"], "Busy");
        assert!(meetings[0]["id"].is_null());
        assert!(meetings[0].get("description").is_none());
        assert!(
            call(
                &mut tx,
                "respond",
                &[("event_id", id.into()), ("response", "accepted".into())]
            )
            .await
            .is_err()
        );
        drop(tx);
        let mut tx = start(&orm, guest).await;
        call(
            &mut tx,
            "respond",
            &[("event_id", id.into()), ("response", "accepted".into())],
        )
        .await
        .unwrap();
        let agenda = call(&mut tx, "agenda", &range).await.unwrap();
        assert_eq!(agenda["meetings"][0]["rsvp"], "accepted");
        tx.commit().await.unwrap();
        drop(tx);
        let mut tx = start(&orm, owner).await;
        call(
            &mut tx,
            "cancel_meeting",
            &[
                ("event_id", id.into()),
                ("revision", 2.into()),
                ("following", false.into()),
            ],
        )
        .await
        .unwrap();
        let agenda = call(&mut tx, "agenda", &range).await.unwrap();
        assert_eq!(agenda["meetings"].as_array().unwrap().len(), 1);
        assert!(
            call(
                &mut tx,
                "cancel_meeting",
                &[
                    ("event_id", id.into()),
                    ("revision", 1.into()),
                    ("following", true.into())
                ]
            )
            .await
            .is_err()
        );
        tx.commit().await.unwrap();
        drop(tx);

        let mut tx = start(&orm, owner).await;
        let now = erp_fields::DateTime::now().micros() / 1_000_000 * 1_000_000;
        let mut current = serde_json::json!({"name":"Live calendar alert","key":"calendar-live-alert","location":"Room 2","description":"Private","start":erp_fields::DateTime::from_micros(now+180_000_000).to_string(),"end":erp_fields::DateTime::from_micros(now+3_600_000_000).to_string(),"zone":"UTC","frequency":"once","count":1,"all_day":false,"private":true,"reminder":15,"attendees":[guest],"guests":[],"destination":"internal"});
        let live = call(
            &mut tx,
            "save_meeting",
            &[
                ("payload", current.to_string().into()),
                ("event_id", 0.into()),
                ("revision", 0.into()),
            ],
        )
        .await
        .unwrap()["id"]
            .as_i64()
            .unwrap();
        tx.commit().await.unwrap();
        drop(tx);
        let mut tx = start(&orm, guest).await;
        let alerts = call(&mut tx, "my_alerts", &[]).await.unwrap();
        assert_eq!(alerts["reminders"][0]["id"], live);
        assert_eq!(alerts["invitations"][0]["id"], live);
        call(
            &mut tx,
            "respond",
            &[("event_id", live.into()), ("response", "declined".into())],
        )
        .await
        .unwrap();
        let cleared = call(&mut tx, "my_alerts", &[]).await.unwrap();
        assert_eq!(cleared["reminders"].as_array().unwrap().len(), 0);
        assert_eq!(cleared["invitations"].as_array().unwrap().len(), 0);
        tx.commit().await.unwrap();
        drop(tx);
        let mut tx = start(&orm, outsider).await;
        assert_eq!(
            call(&mut tx, "my_alerts", &[]).await.unwrap()["reminders"]
                .as_array()
                .unwrap()
                .len(),
            0
        );
        tx.rollback().await.unwrap();
        drop(tx);

        // Received provider invitations never re-invite colleagues as the account owner.
        let mut tx = start(&orm, owner).await;
        current["key"] = serde_json::json!("calendar-cloud-received");
        current["destination"] = serde_json::json!("google");
        current["external_invitation"] = serde_json::json!(true);
        let imported = call(
            &mut tx,
            "save_meeting",
            &[
                ("payload", current.to_string().into()),
                ("event_id", 0.into()),
                ("revision", 0.into()),
            ],
        )
        .await
        .unwrap()["id"]
            .as_i64()
            .unwrap();
        let page = call(
            &mut tx,
            "sync_page",
            &[("provider", "google".into()), ("after_id", 0.into())],
        )
        .await
        .unwrap();
        assert_eq!(page[0]["external_invitation"], true);
        assert_eq!(page[0]["attendees"].as_array().unwrap().len(), 0);
        call(
            &mut tx,
            "cancel_meeting",
            &[
                ("event_id", imported.into()),
                ("revision", 1.into()),
                ("following", false.into()),
            ],
        )
        .await
        .unwrap();
        assert!(
            call(
                &mut tx,
                "save_meeting",
                &[
                    ("payload", current.to_string().into()),
                    ("event_id", imported.into()),
                    ("revision", 2.into())
                ]
            )
            .await
            .is_err()
        );
        current["restore"] = serde_json::json!(true);
        assert!(
            call(
                &mut tx,
                "save_meeting",
                &[
                    ("payload", current.to_string().into()),
                    ("event_id", imported.into()),
                    ("revision", 1.into())
                ]
            )
            .await
            .is_err()
        );
        let restored = call(
            &mut tx,
            "save_meeting",
            &[
                ("payload", current.to_string().into()),
                ("event_id", imported.into()),
                ("revision", 2.into()),
            ],
        )
        .await
        .unwrap();
        assert_eq!(restored["revision"], 3);
        let page = call(
            &mut tx,
            "sync_page",
            &[("provider", "google".into()), ("after_id", 0.into())],
        )
        .await
        .unwrap();
        assert_eq!(page[0]["cancelled"], false);
        tx.commit().await.unwrap();
        drop(tx);
        let mut tx = start(&orm, outsider).await;
        assert!(
            call(
                &mut tx,
                "save_meeting",
                &[
                    ("payload", current.to_string().into()),
                    ("event_id", imported.into()),
                    ("revision", 3.into())
                ]
            )
            .await
            .is_err()
        );
        assert_eq!(
            call(
                &mut tx,
                "sync_page",
                &[("provider", "google".into()), ("after_id", 0.into())]
            )
            .await
            .unwrap()
            .as_array()
            .unwrap()
            .len(),
            0
        );
        tx.rollback().await.unwrap();
    });
}

#[test]
fn calendar_leave_masks_site_closures_for_personal_agendas_and_free_time() {
    common::run(|| async {
        let (db, orm) = common::installed(&["calendar_leave"], false).await;
        let mut tx = erp_testkit::begin_audited_fixture(&orm, SUPERUSER_ID)
            .await
            .unwrap();
        let company = xid(&mut tx, "base", "main_company").await;
        common::ensure_admin(&mut tx, company).await;
        let staff = xid(&mut tx, "base", "group_user").await;
        let org = create(
            &mut tx,
            "res.partner",
            RawVals::new().set_cell("name", Cell::Str("Regional offices".into())),
        )
        .await;
        let (bandung, _) = user(&mut tx, "bandung.staff", company, org, staff).await;
        let (other, _) = user(&mut tx, "other.staff", company, org, staff).await;
        let scope = RawVals::new().set_cell("company_id", Cell::Id(company));
        let location = create(
            &mut tx,
            "hr.work.location",
            scope.clone().set_cell("name", Cell::Str("Bandung".into())),
        )
        .await;
        create(
            &mut tx,
            "hr.employee",
            scope
                .clone()
                .set_cell("name", Cell::Str("Site employee".into()))
                .set_cell("user_id", Cell::Id(bandung))
                .set_cell("work_location_id", Cell::Id(location)),
        )
        .await;
        create(
            &mut tx,
            "hr.leave.holiday",
            scope
                .clone()
                .set_cell("name", Cell::Str("Office closed".into()))
                .set_cell(
                    "day",
                    Cell::Date(erp_fields::Date::from_ymd(2027, 1, 6).unwrap()),
                )
                .set_cell("location_id", Cell::Id(location)),
        )
        .await;
        create(
            &mut tx,
            "hr.leave.holiday",
            scope
                .set_cell("name", Cell::Str("Tomorrow".into()))
                .set_cell(
                    "day",
                    Cell::Date(erp_fields::Date::from_ymd(2027, 1, 7).unwrap()),
                ),
        )
        .await;
        tx.commit().await.unwrap();
        drop(tx);
        let orm = common::policy_orm(&db, &orm).await;
        let period = [
            ("start", "2027-01-06 06:00:00".into()),
            ("end", "2027-01-06 07:00:00".into()),
        ];
        let window = |team: bool| [period[0].clone(), period[1].clone(), ("team", team.into())];
        let mut tx = start(&orm, other).await;
        let mine = call(&mut tx, "agenda", &window(false)).await.unwrap();
        assert!(mine["absences"].as_array().unwrap().is_empty());
        let team = call(&mut tx, "agenda", &window(true)).await.unwrap();
        assert_eq!(team["absences"].as_array().unwrap().len(), 1);
        for (uid, count) in [(other, 0), (bandung, 1)] {
            let busy = call(
                &mut tx,
                "availability",
                &[
                    period[0].clone(),
                    period[1].clone(),
                    ("users", Value::list([Value::Int(uid)])),
                ],
            )
            .await
            .unwrap();
            assert_eq!(busy.as_array().unwrap().len(), count);
            if count == 1 {
                assert!(busy[0].get("name").is_none());
            }
        }
        tx.rollback().await.unwrap();
    });
}
