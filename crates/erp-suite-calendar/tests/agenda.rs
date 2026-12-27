// SPDX-License-Identifier: MIT OR Apache-2.0
//! Installed meetings, invitations, free/busy privacy and recurring meetings.
#![allow(clippy::unwrap_used, reason = "disposable database fixtures")]

mod common;
use erp_fields::{Cell, RecId, Value, ValueMap};
use erp_orm::{
    BeginOptions, Command, Env, OperationIdentity, Orm, RawVals, SUPERUSER_ID, Transaction, UserId,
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
    let env = tx.env();
    call_in(tx, &env, method, args).await
}

/// As [`call`], with the companies `env` selects.
async fn call_in(
    tx: &mut Transaction,
    env: &Env,
    method: &str,
    args: &[(&str, Value)],
) -> erp_fields::Result<Json> {
    let model = env.records("calendar.event")?;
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

async fn save(tx: &mut Transaction, draft: &Json, id: i64, revision: i64) -> Json {
    call(
        tx,
        "save_meeting",
        &[
            ("payload", draft.to_string().into()),
            ("event_id", id.into()),
            ("revision", revision.into()),
        ],
    )
    .await
    .unwrap()
}

async fn cancel(
    tx: &mut Transaction,
    id: i64,
    revision: i64,
    following: bool,
) -> erp_fields::Result<Json> {
    call(
        tx,
        "cancel_meeting",
        &[
            ("event_id", id.into()),
            ("revision", revision.into()),
            ("following", following.into()),
        ],
    )
    .await
}

async fn reply(
    tx: &mut Transaction,
    id: i64,
    response: &str,
    following: bool,
) -> erp_fields::Result<Json> {
    call(
        tx,
        "respond",
        &[
            ("event_id", id.into()),
            ("response", response.into()),
            ("following", following.into()),
        ],
    )
    .await
}

fn window(from: &str, to: &str, team: bool) -> [(&'static str, Value); 3] {
    [
        ("start", from.into()),
        ("end", to.into()),
        ("team", team.into()),
    ]
}

/// The id, reply and revision of each meeting of an agenda.
async fn listed(
    tx: &mut Transaction,
    range: &[(&'static str, Value); 3],
) -> Vec<(i64, String, i64)> {
    call(tx, "agenda", range).await.unwrap()["meetings"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| {
            (
                m["id"].as_i64().unwrap(),
                m["rsvp"].as_str().unwrap_or("").to_owned(),
                m["revision"].as_i64().unwrap(),
            )
        })
        .collect()
}

#[test]
fn a_monthly_meeting_keeps_its_length_at_month_end() {
    common::run(|| async {
        let (db, orm) = common::installed(&["calendar"], false).await;
        let mut setup = erp_testkit::begin_audited_fixture(&orm, SUPERUSER_ID)
            .await
            .unwrap();
        let company = xid(&mut setup, "base", "main_company").await;
        common::ensure_admin(&mut setup, company).await;
        let group = xid(&mut setup, "base", "group_user").await;
        let org = create(
            &mut setup,
            "res.partner",
            RawVals::new().set_cell("name", Cell::Str("Month end".into())),
        )
        .await;
        let (owner, _) = user(&mut setup, "month-end-organizer", company, org, group).await;
        setup.commit().await.unwrap();
        drop(setup);
        let orm = common::policy_orm(&db, &orm).await;
        let mut tx = start(&orm, owner).await;
        let mut draft = serde_json::json!({"name":"Month-end closing","key":"month-end-day","location":"","description":"","start":"2026-10-29 17:00:00","end":"2026-10-30 17:00:00","zone":"Asia/Jakarta","frequency":"monthly","count":4,"all_day":true,"private":false,"reminder":0,"attendees":[],"guests":[],"destination":"internal"});
        assert_eq!(save(&mut tx, &draft, 0, 0).await["occurrences"], 4);
        let range = window("2026-11-01 00:00:00", "2027-01-31 17:00:00", false);
        let days = call(&mut tx, "agenda", &range).await.unwrap();
        let days = days["meetings"].as_array().unwrap();
        assert_eq!(days.len(), 3);
        assert_eq!(days[0]["start"], "2026-11-29 17:00:00");
        assert_eq!(days[0]["end"], "2026-11-30 17:00:00");

        // 22:00 to 02:00 local time, across the last day of each month.
        draft["key"] = serde_json::json!("month-end-night");
        draft["name"] = serde_json::json!("Maintenance");
        draft["start"] = serde_json::json!("2026-10-30 15:00:00");
        draft["end"] = serde_json::json!("2026-10-30 19:00:00");
        draft["all_day"] = serde_json::json!(false);
        draft["count"] = serde_json::json!(5);
        assert_eq!(save(&mut tx, &draft, 0, 0).await["occurrences"], 5);
        let mut nights = Vec::new();
        for (from, to) in [
            ("2026-10-01 00:00:00", "2026-12-31 00:00:00"),
            ("2026-12-31 00:00:00", "2027-03-31 00:00:00"),
        ] {
            let page = call(&mut tx, "agenda", &window(from, to, false))
                .await
                .unwrap();
            for m in page["meetings"].as_array().unwrap() {
                if m["name"] == "Maintenance" {
                    nights.push((
                        m["start"].as_str().unwrap().to_owned(),
                        m["end"].as_str().unwrap().to_owned(),
                    ));
                }
            }
        }
        let expected = [
            ("2026-10-30 15:00:00", "2026-10-30 19:00:00"),
            ("2026-11-30 15:00:00", "2026-11-30 19:00:00"),
            ("2026-12-30 15:00:00", "2026-12-30 19:00:00"),
            ("2027-01-30 15:00:00", "2027-01-30 19:00:00"),
            ("2027-02-28 15:00:00", "2027-02-28 19:00:00"),
        ]
        .map(|(a, b)| (a.to_owned(), b.to_owned()));
        assert_eq!(nights, expected);
        tx.rollback().await.unwrap();
    });
}

#[test]
fn attendees_answer_a_series_and_hear_of_a_new_time_or_a_cancellation() {
    common::run(|| async {
        let (db, installed) = common::installed(&["calendar"], false).await;
        let mut setup = erp_testkit::begin_audited_fixture(&installed, SUPERUSER_ID)
            .await
            .unwrap();
        let company = xid(&mut setup, "base", "main_company").await;
        let admin = common::ensure_admin(&mut setup, company).await;
        let group = xid(&mut setup, "base", "group_user").await;
        let org = create(
            &mut setup,
            "res.partner",
            RawVals::new().set_cell("name", Cell::Str("Weekly team".into())),
        )
        .await;
        let (owner, _) = user(&mut setup, "series-organizer", company, org, group).await;
        let (guest, _) = user(&mut setup, "series-guest", company, org, group).await;
        let (colleague, _) = user(&mut setup, "series-colleague", company, org, group).await;
        setup.commit().await.unwrap();
        drop(setup);
        let orm = common::policy_orm(&db, &installed).await;

        let now = erp_fields::DateTime::now().micros() / 1_000_000 * 1_000_000;
        let at =
            |hours: i64| erp_fields::DateTime::from_micros(now + hours * 3_600_000_000).to_string();
        let mut draft = serde_json::json!({"name":"Weekly team","key":"weekly-team-1","location":"","description":"","start":at(48),"end":at(49),"zone":"Asia/Jakarta","frequency":"weekly","count":4,"all_day":false,"private":true,"reminder":15,"attendees":[guest],"guests":[],"destination":"internal"});
        let (from, to) = (at(0), at(24 * 60));
        let mine = window(&from, &to, false);
        let mut tx = start(&orm, owner).await;
        save(&mut tx, &draft, 0, 0).await;
        let ids: Vec<i64> = listed(&mut tx, &mine).await.iter().map(|m| m.0).collect();
        assert_eq!(ids.len(), 4);
        tx.commit().await.unwrap();
        drop(tx);

        // One entry for the series; a reply from the second occurrence on leaves the first open.
        let mut tx = start(&orm, guest).await;
        let alerts = call(&mut tx, "my_alerts", &[]).await.unwrap();
        assert_eq!(alerts["invitations"].as_array().unwrap().len(), 1);
        assert_eq!(alerts["invitations"][0]["id"], ids[0]);
        assert_eq!(alerts["invitations"][0]["meetings"], 4);
        tx.rollback().await.unwrap();
        drop(tx);
        let mut tx = start(&orm, owner).await;
        cancel(&mut tx, ids[3], 1, false).await.unwrap();
        tx.commit().await.unwrap();
        drop(tx);
        let mut tx = start(&orm, colleague).await;
        assert!(reply(&mut tx, ids[0], "accepted", true).await.is_err());
        tx.rollback().await.unwrap();
        drop(tx);
        let mut tx = start(&orm, guest).await;
        reply(&mut tx, ids[1], "accepted", true).await.unwrap();
        // A second click changes nothing, not even the revision.
        reply(&mut tx, ids[1], "accepted", true).await.unwrap();
        let agenda = listed(&mut tx, &mine).await;
        assert_eq!(
            agenda,
            [
                (ids[0], "pending".to_owned(), 1),
                (ids[1], "accepted".to_owned(), 2),
                (ids[2], "accepted".to_owned(), 2),
            ]
        );
        let untouched = tx
            .query(
                "SELECT i.response::text,e.revision::bigint FROM calendar_invitation i
                   JOIN calendar_event e ON e.id=i.event_id WHERE e.id=$1",
                &[&ids[3]],
            )
            .await
            .unwrap();
        assert_eq!(untouched[0].get::<_, String>(0), "pending");
        assert_eq!(untouched[0].get::<_, i64>(1), 2);
        tx.commit().await.unwrap();
        drop(tx);

        // A new time asks again; a new place does not.
        draft["frequency"] = serde_json::json!("once");
        draft["count"] = serde_json::json!(1);
        draft["start"] = serde_json::json!(at(48 + 24 * 7 + 4));
        draft["end"] = serde_json::json!(at(49 + 24 * 7 + 4));
        let mut tx = start(&orm, owner).await;
        save(&mut tx, &draft, ids[1], 2).await;
        tx.commit().await.unwrap();
        drop(tx);
        let mut tx = start(&orm, guest).await;
        assert_eq!(listed(&mut tx, &mine).await[1].1, "pending");
        let alerts = call(&mut tx, "my_alerts", &[]).await.unwrap();
        assert_eq!(alerts["invitations"][0]["meetings"], 2);
        reply(&mut tx, ids[1], "accepted", false).await.unwrap();
        tx.commit().await.unwrap();
        drop(tx);
        draft["location"] = serde_json::json!("Room 2");
        let mut tx = start(&orm, owner).await;
        save(&mut tx, &draft, ids[1], 4).await;
        tx.commit().await.unwrap();
        drop(tx);
        let mut tx = start(&orm, guest).await;
        assert_eq!(
            listed(&mut tx, &mine).await[1],
            (ids[1], "accepted".to_owned(), 5)
        );
        tx.rollback().await.unwrap();
        drop(tx);

        // The guest is told of cancelled meetings, a colleague who was not invited is not.
        let mut tx = start(&orm, owner).await;
        cancel(&mut tx, ids[1], 5, false).await.unwrap();
        tx.commit().await.unwrap();
        drop(tx);
        let mut tx = start(&orm, guest).await;
        let cancelled = call(&mut tx, "my_alerts", &[]).await.unwrap()["cancellations"].clone();
        assert_eq!(cancelled.as_array().unwrap().len(), 1);
        assert_eq!(cancelled[0]["id"], ids[1]);
        assert_eq!(cancelled[0]["meetings"], 2);
        tx.rollback().await.unwrap();
        drop(tx);
        let mut tx = start(&orm, colleague).await;
        let alerts = call(&mut tx, "my_alerts", &[]).await.unwrap();
        assert!(alerts["cancellations"].as_array().unwrap().is_empty());
        tx.rollback().await.unwrap();
        drop(tx);

        // An administrator can cancel only once the organizer cannot sign in any more.
        let mut tx = start(&orm, admin).await;
        assert!(cancel(&mut tx, ids[2], 2, true).await.is_err());
        tx.rollback().await.unwrap();
        drop(tx);
        let mut setup = erp_testkit::begin_audited_fixture(&installed, SUPERUSER_ID)
            .await
            .unwrap();
        setup
            .env()
            .records("res.users")
            .unwrap()
            .browse([owner])
            .unwrap()
            .write(
                &mut setup,
                RawVals::new().set_cell("active", Cell::Bool(false)),
            )
            .await
            .unwrap();
        setup.commit().await.unwrap();
        drop(setup);
        let mut tx = start(&orm, colleague).await;
        let team = call(&mut tx, "agenda", &window(&from, &to, true))
            .await
            .unwrap();
        assert_eq!(team["meetings"][0]["can_cancel"], false);
        assert!(team["meetings"][0]["id"].is_null());
        assert!(cancel(&mut tx, ids[2], 2, true).await.is_err());
        tx.rollback().await.unwrap();
        drop(tx);
        let mut tx = start(&orm, admin).await;
        let team = call(&mut tx, "agenda", &window(&from, &to, true))
            .await
            .unwrap();
        let last = &team["meetings"][1];
        assert_eq!(last["id"], ids[2]);
        assert_eq!(last["can_cancel"], true);
        assert_eq!(last["name"], "Busy");
        assert!(last.get("attendees").is_none());
        let revision = last["revision"].as_i64().unwrap();
        cancel(&mut tx, ids[2], revision, true).await.unwrap();
        tx.commit().await.unwrap();
        drop(tx);
        let mut tx = start(&orm, guest).await;
        let left: Vec<i64> = listed(&mut tx, &mine).await.iter().map(|m| m.0).collect();
        assert_eq!(left, [ids[0]]);
        tx.rollback().await.unwrap();
    });
}

#[test]
fn selected_companies_share_one_personal_agenda_without_leaking_a_name() {
    common::run(|| async {
        let (db, orm) = common::installed(&["calendar"], false).await;
        let mut setup = erp_testkit::begin_audited_fixture(&orm, SUPERUSER_ID)
            .await
            .unwrap();
        let first = xid(&mut setup, "base", "main_company").await;
        common::ensure_admin(&mut setup, first).await;
        let group = xid(&mut setup, "base", "group_user").await;
        let currency: i64 = setup
            .query(
                "SELECT currency_id::bigint FROM res_company WHERE id=$1",
                &[&first],
            )
            .await
            .unwrap()[0]
            .get(0);
        let second = create(
            &mut setup,
            "res.company",
            RawVals::new()
                .set_cell("name", Cell::Str("Second company".into()))
                .set_cell("currency_id", Cell::Id(currency)),
        )
        .await;
        let org = create(
            &mut setup,
            "res.partner",
            RawVals::new().set_cell("name", Cell::Str("Two companies".into())),
        )
        .await;
        let (dewi, _) = user(&mut setup, "both.dewi", first, org, group).await;
        let (colleague, _) = user(&mut setup, "first.only", first, org, group).await;
        let (boss, _) = user(&mut setup, "second.boss", second, org, group).await;
        setup
            .env()
            .records("res.users")
            .unwrap()
            .browse([dewi])
            .unwrap()
            .write(
                &mut setup,
                RawVals::new().set_commands(
                    "company_ids",
                    [Command::link(RecId::from_real(second).unwrap())],
                ),
            )
            .await
            .unwrap();
        setup.commit().await.unwrap();
        drop(setup);
        let orm = common::policy_orm(&db, &orm).await;

        let now = erp_fields::DateTime::now().micros() / 1_000_000 * 1_000_000;
        let at = |minutes: i64| {
            erp_fields::DateTime::from_micros(now + minutes * 60_000_000).to_string()
        };
        let draft = serde_json::json!({"name":"Second company plan","key":"second-company-1","location":"","description":"","start":at(10),"end":at(70),"zone":"UTC","frequency":"once","count":1,"all_day":false,"private":false,"reminder":15,"attendees":[dewi],"guests":[],"destination":"internal"});
        let mut tx = start(&orm, boss).await;
        let id = save(&mut tx, &draft, 0, 0).await["id"].as_i64().unwrap();
        tx.commit().await.unwrap();
        drop(tx);

        let (from, to) = (at(0), at(24 * 60));
        let busy = [
            ("start", Value::from(from.as_str())),
            ("end", Value::from(to.as_str())),
            ("users", Value::list([Value::Int(dewi)])),
        ];
        let mut tx = start(&orm, dewi).await;
        let both = tx.env().with_context([(
            "allowed_company_ids",
            Value::list([Value::Int(first), Value::Int(second)]),
        )]);
        let alerts = call_in(&mut tx, &both, "my_alerts", &[]).await.unwrap();
        assert_eq!(alerts["invitations"][0]["id"], id);
        assert_eq!(alerts["reminders"][0]["id"], id);
        call_in(
            &mut tx,
            &both,
            "respond",
            &[("event_id", id.into()), ("response", "accepted".into())],
        )
        .await
        .unwrap();
        let agenda = call_in(&mut tx, &both, "agenda", &window(&from, &to, false))
            .await
            .unwrap();
        assert_eq!(agenda["meetings"][0]["rsvp"], "accepted");
        assert_eq!(
            call_in(&mut tx, &both, "availability", &busy)
                .await
                .unwrap(),
            serde_json::json!([{"start":at(10),"end":at(70)}])
        );
        // With only the first company selected nothing of the second one shows.
        let one = tx
            .env()
            .with_context([("allowed_company_ids", Value::list([Value::Int(first)]))]);
        let agenda = call_in(&mut tx, &one, "agenda", &window(&from, &to, false))
            .await
            .unwrap();
        assert!(agenda["meetings"].as_array().unwrap().is_empty());
        tx.commit().await.unwrap();
        drop(tx);
        let mut tx = start(&orm, colleague).await;
        let agenda = call(&mut tx, "agenda", &window(&from, &to, true))
            .await
            .unwrap();
        assert!(!agenda.to_string().contains("Second company"));
        assert!(
            call(&mut tx, "availability", &busy)
                .await
                .unwrap()
                .as_array()
                .unwrap()
                .is_empty()
        );
        tx.rollback().await.unwrap();
    });
}
