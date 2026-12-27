// SPDX-License-Identifier: MIT OR Apache-2.0
use super::*;

/// Use the same metadata method and model/view pairs as the web client.
pub(super) async fn ui_views(tx: &mut Transaction, model: &str, kinds: &[&str]) {
    let requested: Vec<_> = kinds
        .iter()
        .map(|k| Value::list([Value::False, Value::str(*k)]))
        .collect();
    let info: Value = tx
        .env()
        .records(model)
        .unwrap()
        .call(
            tx,
            "get_views",
            (requested, 1_u64, None::<erp_fields::ValueMap>),
        )
        .await
        .unwrap_or_else(|e| panic!("get_views for {model}, {kinds:?}: {e}"));
    let Value::Json(description) = info else {
        panic!("Expected view metadata for {model}");
    };
    if model == "hr.leave.request" {
        let form = description["views"]
            .as_array()
            .unwrap()
            .iter()
            .find(|view| view["type"] == "form")
            .unwrap();
        let nodes = form["nodes"].as_array().unwrap();
        let history = nodes
            .iter()
            .find(|node| node["field"]["name"] == "audit")
            .unwrap();
        assert_eq!(history["modifiers"]["invisible"]["schema"], 1);
        assert!(nodes.iter().any(|node| node["name"] == "action_submit"));
    }
}

async fn approval_receipt(tx: &mut Transaction, source: i64) -> (i64, Records) {
    let Value::Map(action) = call(tx, "hr.leave.request", source, "action_approval_history")
        .await
        .unwrap()
    else {
        panic!("expected approval form action")
    };
    assert_eq!(
        action.get("res_model"),
        Some(&Value::str("approval.request.view"))
    );
    let Some(Value::Int(id)) = action.get("res_id") else {
        panic!("missing approval request id")
    };
    let receipt = records(tx, "approval.request.view", *id);
    let Cell::Int(step) = receipt.cell(tx, "current_step").await.unwrap() else {
        panic!("missing approval stage")
    };
    let Cell::Str(digest) = receipt.cell(tx, "payload_sha256").await.unwrap() else {
        panic!("missing approval digest")
    };
    (
        *id,
        receipt.with_env(receipt.env().with_context([
            ("approval_step", Value::Int(i64::from(step))),
            ("approval_digest", Value::Str(digest)),
        ])),
    )
}

#[test]
fn manager_in_another_company_leaves_review_to_hr_on_form_and_inbox() {
    run(|| async {
        let (db, orm) = installed("erp-suite-hr:hr_leave:v1", "hr_leave").await;
        let (company, worker, officer, other, person) = attendance::people(&db, &orm).await;
        let schedule = xid(&db, "hr_leave", "office_schedule").await;
        let mut tx = erp_testkit::begin_audited_fixture(&orm, SUPERUSER_ID)
            .await
            .unwrap();
        let currency = cell(&mut tx, "res.company", company, "currency_id").await;
        let second = create(
            &mut tx,
            "res.company",
            named("Second company").set_cell("currency_id", currency),
        )
        .await;
        // The user has an employee in both companies, but only the second is the manager.
        records(&tx, "res.users", other)
            .write(
                &mut tx,
                RawVals::new().set_commands(
                    "company_ids",
                    [Command::Link(RecId::from_real(second).unwrap())],
                ),
            )
            .await
            .unwrap();
        let manager = create(
            &mut tx,
            "hr.employee",
            employee("Manager", second, None).set_cell("user_id", Cell::Id(other)),
        )
        .await;
        records(&tx, "hr.employee", person)
            .write(
                &mut tx,
                RawVals::new().set_cell("work_schedule_id", Cell::Id(schedule)),
            )
            .await
            .unwrap();
        let kind = create(
            &mut tx,
            "hr.leave.type",
            named("Single review")
                .set_cell("company_id", Cell::Id(company))
                .set_cell("needs_balance", Cell::Bool(false)),
        )
        .await;
        tx.commit().await.unwrap();

        // Emulate a pre-existing reporting line. New ORM writes reject this link.
        db.client()
            .await
            .unwrap()
            .execute(
                "UPDATE hr_employee SET parent_id=$1 WHERE id=$2",
                &[&manager, &person],
            )
            .await
            .unwrap();

        let mut tx = orm
            .begin(erp_sdk::UserId::new(worker).unwrap())
            .await
            .unwrap();
        let request = |day| {
            named("Leave")
                .set_cell("employee_id", Cell::Id(person))
                .set_cell("type_id", Cell::Id(kind))
                .set_cell("start_on", Cell::Date(date(2026, 12, day)))
                .set_cell("end_on", Cell::Date(date(2026, 12, day)))
        };
        let form = create(&mut tx, "hr.leave.request", request(14)).await;
        let inbox = create(&mut tx, "hr.leave.request", request(15)).await;
        for id in [form, inbox] {
            call(&mut tx, "hr.leave.request", id, "action_submit")
                .await
                .unwrap();
        }
        tx.commit().await.unwrap();

        let mut tx = orm
            .begin(erp_sdk::UserId::new(other).unwrap())
            .await
            .unwrap();
        assert_eq!(
            call(&mut tx, "hr.leave.request", form, "action_approve")
                .await
                .unwrap_err()
                .kind(),
            ErrorKind::Access
        );
        tx.rollback().await.unwrap();

        let mut tx = orm
            .begin(erp_sdk::UserId::new(officer).unwrap())
            .await
            .unwrap();
        assert_eq!(
            cell(&mut tx, "hr.leave.request", form, "may_review").await,
            Cell::Bool(true)
        );
        assert_eq!(
            cell(&mut tx, "hr.leave.request", form, "approval_visible").await,
            Cell::Bool(true)
        );
        call(&mut tx, "hr.leave.request", form, "action_approve")
            .await
            .unwrap();
        let (_, receipt) = approval_receipt(&mut tx, inbox).await;
        receipt
            .call::<_, ()>(&mut tx, "action_deny_document", ("Reschedule".to_owned(),))
            .await
            .unwrap();
        assert_eq!(
            cell(&mut tx, "hr.leave.request", form, "state").await,
            Cell::Str("approved".into())
        );
        assert_eq!(
            cell(&mut tx, "hr.leave.request", inbox, "state").await,
            Cell::Str("declined".into())
        );
        tx.commit().await.unwrap();
    });
}

#[test]
fn leave_of_a_team_goes_to_hr_when_the_manager_or_their_user_leaves() {
    run(|| async {
        let (db, orm) = installed("erp-suite-hr:hr_leave:v1", "hr_leave").await;
        let (company, worker, officer, other, person) = attendance::people(&db, &orm).await;
        let schedule = xid(&db, "hr_leave", "office_schedule").await;
        let model = "hr.leave.request";
        let begin = async |uid| orm.begin(erp_sdk::UserId::new(uid).unwrap()).await.unwrap();
        let mut tx = erp_testkit::begin_audited_fixture(&orm, SUPERUSER_ID)
            .await
            .unwrap();
        let row = tx
            .query(
                "SELECT e.id::bigint, u.id::bigint FROM hr_employee e, res_users u
                  WHERE e.user_id=$1 AND u.login='att-admin'",
                &[&other],
            )
            .await
            .unwrap();
        let (manager, admin): (i64, i64) = (row[0].get(0), row[0].get(1));
        records(&tx, "hr.employee", person)
            .write(
                &mut tx,
                RawVals::new()
                    .set_cell("work_schedule_id", Cell::Id(schedule))
                    .set_cell("parent_id", Cell::Id(manager)),
            )
            .await
            .unwrap();
        let kind = create(
            &mut tx,
            "hr.leave.type",
            named("Family leave")
                .set_cell("company_id", Cell::Id(company))
                .set_cell("needs_balance", Cell::Bool(false)),
        )
        .await;
        let currency = cell(&mut tx, "res.company", company, "currency_id").await;
        let second_company = create(
            &mut tx,
            "res.company",
            named("Second company").set_cell("currency_id", currency),
        )
        .await;
        // An unavailable reviewer on the manager's own request must not block
        // closing the account or transferring the team's reviews.
        let internal = xid(&db, "base", "group_user").await;
        let reviewer = create(
            &mut tx,
            "res.users",
            named("Leave reviewer")
                .set_cell("login", Cell::Str("reviewer".into()))
                .set_cell("company_id", Cell::Id(company))
                .set_commands(
                    "company_ids",
                    [Command::Set(vec![RecId::from_real(company).unwrap()])],
                )
                .set_commands(
                    "group_ids",
                    [Command::Set(vec![RecId::from_real(internal).unwrap()])],
                ),
        )
        .await;
        records(&tx, "hr.employee", manager)
            .write(
                &mut tx,
                RawVals::new()
                    .set_cell("work_schedule_id", Cell::Id(schedule))
                    .set_cell("leave_reviewer_id", Cell::Id(reviewer)),
            )
            .await
            .unwrap();
        tx.commit().await.unwrap();
        let request = async |uid, employee, day| {
            let mut tx = begin(uid).await;
            let values = named("Family leave")
                .set_cell("employee_id", Cell::Id(employee))
                .set_cell("type_id", Cell::Id(kind))
                .set_cell("start_on", Cell::Date(date(2037, 1, day)))
                .set_cell("end_on", Cell::Date(date(2037, 1, day)));
            let id = create(&mut tx, model, values).await;
            call(&mut tx, model, id, "action_submit").await.unwrap();
            tx.commit().await.unwrap();
            id
        };
        // HR approves when it is their turn: the answer.
        let hr_approves = async |id| {
            let mut tx = begin(officer).await;
            let turn = cell(&mut tx, model, id, "may_review").await == Cell::Bool(true);
            if turn {
                call(&mut tx, model, id, "action_approve").await.unwrap();
                assert_eq!(
                    cell(&mut tx, model, id, "state").await,
                    Cell::Str("approved".into())
                );
                tx.commit().await.unwrap();
            }
            turn
        };
        let account = async |active| {
            let mut tx = begin(admin).await;
            records(&tx, "res.users", other)
                .write(
                    &mut tx,
                    RawVals::new().set_cell("active", Cell::Bool(active)),
                )
                .await
                .unwrap();
            tx.commit().await.unwrap();
        };

        let own = request(other, manager, 5).await;
        let mut tx = begin(admin).await;
        records(&tx, "res.users", reviewer)
            .write(
                &mut tx,
                RawVals::new().set_cell("active", Cell::Bool(false)),
            )
            .await
            .unwrap();
        tx.commit().await.unwrap();
        drop(tx);
        let submit = async |day| request(worker, person, day).await;
        let change_company = async |cid| {
            let mut tx = erp_testkit::begin_audited_fixture(&orm, SUPERUSER_ID)
                .await
                .unwrap();
            records(&tx, "res.users", other)
                .write(
                    &mut tx,
                    RawVals::new()
                        .set_cell("company_id", Cell::Id(cid))
                        .set_commands(
                            "company_ids",
                            [Command::Set(vec![RecId::from_real(cid).unwrap()])],
                        ),
                )
                .await
                .unwrap();
            tx.commit().await.unwrap();
        };
        let moved = submit(9).await;
        assert!(!hr_approves(moved).await);
        change_company(second_company).await;
        assert!(hr_approves(moved).await);
        change_company(company).await;
        let first = submit(5).await;
        let second = submit(6).await;
        assert!(!hr_approves(first).await, "the manager decides");
        account(false).await;
        assert!(hr_approves(first).await);
        let while_archived = submit(7).await;
        assert!(hr_approves(while_archived).await);
        account(true).await;
        assert!(!hr_approves(second).await, "the manager is back");

        let dialog = departure::wizard(&db, &orm, admin, manager, &[]).await;
        assert_eq!(
            departure::confirm(&orm, admin, dialog).await.unwrap(),
            "The employee is archived. The linked user is archived. One employee still has this person as the manager. Choose a new manager."
        );
        assert!(hr_approves(second).await);
        let mut tx = begin(officer).await;
        assert_eq!(
            cell(&mut tx, model, own, "state").await,
            Cell::Str("submitted".into())
        );
        drop(tx);
        let after = submit(8).await;
        assert!(hr_approves(after).await);
    });
}

#[test]
fn assigned_leave_reviewer_follows_pending_requests_without_balance_access() {
    run(|| async {
        let (db, orm) = installed("erp-suite-hr:hr_leave:v1", "hr_leave").await;
        let (company, worker, officer, manager, person) = attendance::people(&db, &orm).await;
        let schedule = xid(&db, "hr_leave", "office_schedule").await;
        let internal = xid(&db, "base", "group_user").await;
        let model = "hr.leave.request";
        let mut tx = erp_testkit::begin_audited_fixture(&orm, SUPERUSER_ID)
            .await
            .unwrap();
        let reviewer = create(
            &mut tx,
            "res.users",
            named("Leave reviewer")
                .set_cell("login", Cell::Str("leave-reviewer".into()))
                .set_cell("company_id", Cell::Id(company))
                .set_commands(
                    "company_ids",
                    [Command::Set(vec![RecId::from_real(company).unwrap()])],
                )
                .set_commands(
                    "group_ids",
                    [Command::Set(vec![RecId::from_real(internal).unwrap()])],
                ),
        )
        .await;
        let parent: i64 = tx
            .query(
                "SELECT id::bigint FROM hr_employee WHERE user_id=$1 AND company_id=$2",
                &[&manager, &company],
            )
            .await
            .unwrap()[0]
            .get(0);
        records(&tx, "hr.employee", person)
            .write(
                &mut tx,
                RawVals::new()
                    .set_cell("work_schedule_id", Cell::Id(schedule))
                    .set_cell("parent_id", Cell::Id(parent))
                    .set_cell("leave_reviewer_id", Cell::Id(reviewer)),
            )
            .await
            .unwrap();
        let kind = create(
            &mut tx,
            "hr.leave.type",
            named("Two reviews")
                .set_cell("company_id", Cell::Id(company))
                .set_cell("needs_balance", Cell::Bool(true))
                .set_cell("needs_hr", Cell::Bool(true)),
        )
        .await;
        let direct_hr = create(
            &mut tx,
            "hr.leave.type",
            named("HR checks first")
                .set_cell("company_id", Cell::Id(company))
                .set_cell("needs_balance", Cell::Bool(false))
                .set_cell("hr_first", Cell::Bool(true)),
        )
        .await;
        let allocation = create(
            &mut tx,
            "hr.leave.allocation",
            named("Annual credit")
                .set_cell("employee_id", Cell::Id(person))
                .set_cell("company_id", Cell::Id(company))
                .set_cell("type_id", Cell::Id(kind))
                .set_cell("minutes", Cell::Int(2400))
                .set_cell("start_on", Cell::Date(date(2026, 10, 1))),
        )
        .await;
        tx.commit().await.unwrap();
        drop(tx);

        let mut tx = orm
            .begin(erp_sdk::UserId::new(worker).unwrap())
            .await
            .unwrap();
        let request = |day, ty| {
            named("Annual leave")
                .set_cell("employee_id", Cell::Id(person))
                .set_cell("type_id", Cell::Id(ty))
                .set_cell("start_on", Cell::Date(date(2026, 12, day)))
                .set_cell("end_on", Cell::Date(date(2026, 12, day)))
        };
        let form = create(&mut tx, model, request(14, kind)).await;
        let inbox = create(&mut tx, model, request(15, kind)).await;
        let reassigned = create(&mut tx, model, request(16, kind)).await;
        let hr_only = create(&mut tx, model, request(17, direct_hr)).await;
        let draft = create(&mut tx, model, request(18, kind)).await;
        for id in [form, inbox, reassigned, hr_only] {
            call(&mut tx, model, id, "action_submit").await.unwrap();
        }
        let summary = cell(&mut tx, model, reassigned, "summary").await;
        assert!(matches!(&summary,Cell::Str(text) if text.contains("Balance after request")));
        assert!(call(&mut tx, model, form, "action_approve").await.is_err());
        tx.commit().await.unwrap();
        drop(tx);

        let mut tx = orm
            .begin(erp_sdk::UserId::new(manager).unwrap())
            .await
            .unwrap();
        assert!(call(&mut tx, model, form, "action_approve").await.is_err());
        tx.rollback().await.unwrap();
        drop(tx);

        let mut tx = orm
            .begin(erp_sdk::UserId::new(reviewer).unwrap())
            .await
            .unwrap();
        assert_eq!(
            cell(&mut tx, model, form, "may_review").await,
            Cell::Bool(true)
        );
        assert_eq!(cell(&mut tx, model, form, "summary").await, Cell::Null);
        assert!(
            records(&tx, model, form)
                .read(&mut tx, &["private_summary"])
                .await
                .is_err()
        );
        assert!(
            records(&tx, "hr.leave.allocation", allocation)
                .read(&mut tx, &["minutes"])
                .await
                .is_err()
        );
        for id in [draft, hr_only] {
            assert!(
                records(&tx, model, id)
                    .read(&mut tx, &["reason"])
                    .await
                    .is_err()
            );
        }
        let requests = tx.env().records(model).unwrap();
        assert!(
            requests
                .call::<_, Value>(
                    &mut tx,
                    "capacity",
                    (person, "2026-12-14".to_owned(), "2026-12-18".to_owned())
                )
                .await
                .is_err()
        );
        let (signed, _) = approval_receipt(&mut tx, form).await;
        let Value::Map(action) = call(&mut tx, model, form, "action_approve").await.unwrap() else {
            panic!("expected the signed receipt after losing source access");
        };
        assert_eq!(action.get("res_id"), Some(&Value::Int(signed)));
        assert_eq!(
            cell(&mut tx, "approval.request.view", signed, "current_step").await,
            Cell::Int(2)
        );
        assert!(
            records(&tx, model, form)
                .read(&mut tx, &["reason"])
                .await
                .is_err()
        );
        let (_, receipt) = approval_receipt(&mut tx, inbox).await;
        receipt
            .call::<_, ()>(&mut tx, "action_deny_document", ("Reschedule".to_owned(),))
            .await
            .unwrap();
        let (receipt_id, _) = approval_receipt(&mut tx, reassigned).await;
        tx.commit().await.unwrap();
        drop(tx);

        let mut tx = erp_testkit::begin_audited_fixture(&orm, SUPERUSER_ID)
            .await
            .unwrap();
        records(&tx, "hr.employee", person)
            .write(
                &mut tx,
                RawVals::new().set_cell("leave_reviewer_id", Cell::Null),
            )
            .await
            .unwrap();
        tx.commit().await.unwrap();
        drop(tx);
        let mut tx = orm
            .begin(erp_sdk::UserId::new(reviewer).unwrap())
            .await
            .unwrap();
        assert!(
            call(&mut tx, model, reassigned, "action_approve")
                .await
                .is_err()
        );
        tx.rollback().await.unwrap();
        drop(tx);
        let mut tx = orm
            .begin(erp_sdk::UserId::new(manager).unwrap())
            .await
            .unwrap();
        assert_eq!(cell(&mut tx, model, reassigned, "summary").await, summary);
        let (same, receipt) = approval_receipt(&mut tx, reassigned).await;
        assert_eq!(same, receipt_id);
        receipt
            .call::<_, ()>(&mut tx, "action_approve", ())
            .await
            .unwrap();
        tx.commit().await.unwrap();
        drop(tx);

        let mut tx = orm
            .begin(erp_sdk::UserId::new(officer).unwrap())
            .await
            .unwrap();
        assert_eq!(
            cell(&mut tx, model, form, "first_approver_id").await,
            Cell::Id(reviewer)
        );
        assert_eq!(
            cell(&mut tx, model, inbox, "state").await,
            Cell::Str("declined".into())
        );
        for id in [form, reassigned, hr_only] {
            assert_eq!(
                cell(&mut tx, model, id, "may_review").await,
                Cell::Bool(true)
            );
            call(&mut tx, model, id, "action_approve").await.unwrap();
            assert_eq!(
                cell(&mut tx, model, id, "state").await,
                Cell::Str("approved".into())
            );
        }
        tx.commit().await.unwrap();
        drop(tx);
    });
}

#[test]
fn approved_leave_respects_holidays_balances_calendar_privacy_and_cancellation() {
    run(|| async {
        let db = TestDb::create().await.unwrap();
        let system = system_for_pool(db.pool().clone());
        let init = Box::pin(system.initialize(InitOptions::new().with_skip_auto_install(true)))
            .await
            .unwrap();
        let env = init.orm.env(SUPERUSER_ID, Context::new());
        let outcome = Box::pin(
            system.button_immediate_install(&env, &[ModuleName::new("hr_leave").unwrap()]),
        )
        .await
        .unwrap();
        assert!(
            outcome.data_notices.is_empty(),
            "{:?}",
            outcome.data_notices
        );
        let orm = policy_orm(&db).await;
        let (company, worker, officer, other, person) = attendance::people(&db, &orm).await;
        let ty = xid(&db, "hr_leave", "type_annual").await;
        let schedule = xid(&db, "hr_leave", "office_schedule").await;
        let mut tx = orm.begin(SUPERUSER_ID).await.unwrap();
        records(&tx, "hr.employee", person)
            .write(
                &mut tx,
                RawVals::new().set_cell("work_schedule_id", Cell::Id(schedule)),
            )
            .await
            .unwrap();
        // Approved leave can be withdrawn by its employee only before it starts.
        create(
            &mut tx,
            "hr.leave.allocation",
            named("Q4")
                .set_cell("employee_id", Cell::Id(person))
                .set_cell("company_id", Cell::Id(company))
                .set_cell("type_id", Cell::Id(ty))
                .set_cell("minutes", Cell::Int(1440))
                .set_cell("start_on", Cell::Date(date(2037, 10, 1)))
                .set_cell("end_on", Cell::Date(date(2037, 12, 31))),
        )
        .await;
        create(
            &mut tx,
            "hr.leave.holiday",
            named("Public closure")
                .set_cell("company_id", Cell::Id(company))
                .set_cell("day", Cell::Date(date(2037, 12, 15))),
        )
        .await;
        tx.commit().await.unwrap();
        drop(tx);

        let mut tx = orm
            .begin(erp_sdk::UserId::new(worker).unwrap())
            .await
            .unwrap();
        ui_views(&mut tx, "hr.leave.request", &["list", "form", "search"]).await;
        let req = create(
            &mut tx,
            "hr.leave.request",
            named("Family")
                .set_cell("reason", Cell::Str("PRIVATE REASON".into()))
                .set_cell("employee_id", Cell::Id(person))
                .set_cell("type_id", Cell::Id(ty))
                .set_cell("start_on", Cell::Date(date(2037, 12, 14)))
                .set_cell("end_on", Cell::Date(date(2037, 12, 16))),
        )
        .await;
        call(&mut tx, "hr.leave.request", req, "action_preview")
            .await
            .unwrap();
        assert_eq!(
            cell(&mut tx, "hr.leave.request", req, "minutes").await,
            Cell::Int(960)
        );
        call(&mut tx, "hr.leave.request", req, "action_submit")
            .await
            .unwrap();
        assert!(
            call(&mut tx, "hr.leave.request", req, "action_approve")
                .await
                .is_err()
        );
        tx.commit().await.unwrap();
        drop(tx);

        let mut tx = orm
            .begin(erp_sdk::UserId::new(officer).unwrap())
            .await
            .unwrap();
        call(&mut tx, "hr.leave.request", req, "action_approve")
            .await
            .unwrap();
        tx.commit().await.unwrap();
        drop(tx);

        let mut tx = orm
            .begin(erp_sdk::UserId::new(other).unwrap())
            .await
            .unwrap();
        let rec = records(&tx, "hr.leave.request", req);
        assert!(rec.read(&mut tx, &["reason"]).await.is_err());
        let feed: Value = tx
            .env()
            .records("hr.leave.request")
            .unwrap()
            .call(
                &mut tx,
                "calendar_blocks",
                ("2037-12-14".to_owned(), "2037-12-16".to_owned()),
            )
            .await
            .unwrap();
        let Value::Json(feed) = feed else {
            panic!("missing feed")
        };
        assert!(feed.to_string().contains("Unavailable"));
        assert!(!feed.to_string().contains("PRIVATE REASON"));
        tx.rollback().await.unwrap();
        drop(tx);

        let mut tx = orm
            .begin(erp_sdk::UserId::new(worker).unwrap())
            .await
            .unwrap();
        let args = (person, "2037-12-14".to_owned(), "2037-12-16".to_owned());
        let model = tx.env().records("hr.leave.request").unwrap();
        let Value::Json(booked) = model
            .call::<_, Value>(&mut tx, "capacity", args.clone())
            .await
            .unwrap()
        else {
            panic!("missing capacity")
        };
        assert_eq!(booked[0]["leave_minutes"], 480);
        assert_eq!(booked[1]["holiday_minutes"], 480);
        assert_eq!(booked[2]["available_minutes"], 0);
        call(&mut tx, "hr.leave.request", req, "action_cancel")
            .await
            .unwrap();
        let Value::Json(restored) = model
            .call::<_, Value>(&mut tx, "capacity", args)
            .await
            .unwrap()
        else {
            panic!("missing capacity")
        };
        assert_eq!(restored[0]["available_minutes"], 480);
        assert_eq!(restored[1]["holiday_minutes"], 480);
        tx.commit().await.unwrap();
        drop(tx);

        // Shift coverage takes precedence over the usual eight-hour pattern.
        let mut tx = orm.begin(SUPERUSER_ID).await.unwrap();
        create(
            &mut tx,
            "hr.employee.shift",
            named("Short shift")
                .set_cell("employee_id", Cell::Id(person))
                .set_cell(
                    "start_at",
                    Cell::DateTime(erp_sdk::DateTime::parse_odoo("2037-12-14 02:00:00").unwrap()),
                )
                .set_cell(
                    "end_at",
                    Cell::DateTime(erp_sdk::DateTime::parse_odoo("2037-12-14 05:00:00").unwrap()),
                ),
        )
        .await;
        tx.commit().await.unwrap();
        drop(tx);
        let mut tx = orm
            .begin(erp_sdk::UserId::new(worker).unwrap())
            .await
            .unwrap();
        let Value::Json(changed) = tx
            .env()
            .records("hr.leave.request")
            .unwrap()
            .call::<_, Value>(
                &mut tx,
                "capacity",
                (person, "2037-12-14".to_owned(), "2037-12-14".to_owned()),
            )
            .await
            .unwrap()
        else {
            panic!("missing capacity");
        };
        assert_eq!(changed[0]["scheduled_minutes"], 180);
        tx.rollback().await.unwrap();
        drop(tx);

        // An HR officer can file on behalf of a colleague. A different reviewer must decide.
        let mut delegated = orm
            .begin(erp_sdk::UserId::new(officer).unwrap())
            .await
            .unwrap();
        let on_behalf = create(
            &mut delegated,
            "hr.leave.request",
            named("Filed by HR")
                .set_cell("type_id", Cell::Id(ty))
                .set_cell("employee_id", Cell::Id(person))
                .set_cell("start_on", Cell::Date(date(2037, 12, 21)))
                .set_cell("end_on", Cell::Date(date(2037, 12, 21))),
        )
        .await;
        call(
            &mut delegated,
            "hr.leave.request",
            on_behalf,
            "action_submit",
        )
        .await
        .unwrap();
        assert!(
            call(
                &mut delegated,
                "hr.leave.request",
                on_behalf,
                "action_approve"
            )
            .await
            .is_err()
        );
        assert_eq!(
            cell(&mut delegated, "hr.leave.request", on_behalf, "may_review").await,
            Cell::Bool(false)
        );
        let (_, receipt) = approval_receipt(&mut delegated, on_behalf).await;
        assert!(
            receipt
                .call::<_, ()>(&mut delegated, "action_approve", ())
                .await
                .is_err()
        );
        delegated.commit().await.unwrap();
        drop(delegated);
        let mut worker_tx = orm
            .begin(erp_sdk::UserId::new(worker).unwrap())
            .await
            .unwrap();
        call(
            &mut worker_tx,
            "hr.leave.request",
            on_behalf,
            "action_cancel",
        )
        .await
        .unwrap();
        let (_, withdrawn) = approval_receipt(&mut worker_tx, on_behalf).await;
        assert_eq!(
            withdrawn.cell(&mut worker_tx, "state").await.unwrap(),
            Cell::Str("cancelled".into())
        );
        worker_tx.commit().await.unwrap();
        drop(worker_tx);
        let admin: i64 = db
            .client()
            .await
            .unwrap()
            .query_one(
                "SELECT id::bigint FROM res_users WHERE login='att-admin'",
                &[],
            )
            .await
            .unwrap()
            .get(0);
        let mut tx = orm
            .begin(erp_sdk::UserId::new(admin).unwrap())
            .await
            .unwrap();
        for model in [
            "hr.leave.type",
            "hr.leave.holiday",
            "hr.leave.allocation",
            "hr.leave.interval",
        ] {
            ui_views(&mut tx, model, &["list", "form"]).await;
        }
        ui_views(&mut tx, "hr.leave.import", &["form"]).await;
        let wizard = create(
            &mut tx,
            "hr.leave.import",
            named("2027 HR Calendar")
                .set_cell("company_id", Cell::Id(company))
                .set_cell("source", Cell::Str("id27".into()))
                .set_cell("policy", Cell::Str("paid".into())),
        )
        .await;
        assert!(
            call(&mut tx, "hr.leave.import", wizard, "action_import")
                .await
                .is_err()
        );
        call(&mut tx, "hr.leave.import", wizard, "action_preview")
            .await
            .unwrap();
        call(&mut tx, "hr.leave.import", wizard, "action_import")
            .await
            .unwrap();
        call(&mut tx, "hr.leave.import", wizard, "action_import")
            .await
            .unwrap();
        let rows=tx.query("SELECT count(*)::integer FROM hr_leave_holiday WHERE company_id=$1 AND day BETWEEN DATE '2027-01-01' AND DATE '2027-12-31'", &[&company]).await.unwrap();
        assert_eq!(rows[0].get::<_, i32>(0), 26);
        let location = create(
            &mut tx,
            "hr.work.location",
            named("Bandung").set_cell("company_id", Cell::Id(company)),
        )
        .await;
        records(&tx, "hr.employee", person)
            .write(
                &mut tx,
                RawVals::new().set_cell("work_location_id", Cell::Id(location)),
            )
            .await
            .unwrap();
        create(
            &mut tx,
            "hr.leave.holiday",
            named("Bandung closure")
                .set_cell("company_id", Cell::Id(company))
                .set_cell("location_id", Cell::Id(location))
                .set_cell("day", Cell::Date(date(2027, 1, 6))),
        )
        .await;
        let manager = tx
            .query(
                "SELECT id::bigint FROM hr_employee WHERE user_id=$1 AND company_id=$2",
                &[&other, &company],
            )
            .await
            .unwrap()[0]
            .get::<_, i64>(0);
        records(&tx, "hr.employee", person)
            .write(
                &mut tx,
                RawVals::new().set_cell("parent_id", Cell::Id(manager)),
            )
            .await
            .unwrap();
        let sick = create(
            &mut tx,
            "hr.leave.type",
            named("Accrued leave")
                .set_cell("company_id", Cell::Id(company))
                .set_cell("needs_hr", Cell::Bool(true)),
        )
        .await;
        create(
            &mut tx,
            "hr.leave.allocation",
            named("Monthly policy")
                .set_cell("employee_id", Cell::Id(person))
                .set_cell("company_id", Cell::Id(company))
                .set_cell("type_id", Cell::Id(sick))
                .set_cell("start_on", Cell::Date(date(2026, 11, 1)))
                .set_cell("end_on", Cell::Date(date(2027, 4, 30)))
                .set_cell("frequency", Cell::Str("monthly".into()))
                .set_cell("minutes", Cell::Int(480))
                .set_cell("carry_minutes", Cell::Int(240)),
        )
        .await;
        tx.commit().await.unwrap();
        drop(tx);

        let mut tx = orm
            .begin(erp_sdk::UserId::new(worker).unwrap())
            .await
            .unwrap();
        let req = create(
            &mut tx,
            "hr.leave.request",
            named("January")
                .set_cell("type_id", Cell::Id(sick))
                .set_cell("employee_id", Cell::Id(person))
                .set_cell("start_on", Cell::Date(date(2027, 1, 4)))
                .set_cell("end_on", Cell::Date(date(2027, 1, 4))),
        )
        .await;
        call(&mut tx, "hr.leave.request", req, "action_preview")
            .await
            .unwrap();
        let Cell::Str(description) = cell(&mut tx, "hr.leave.request", req, "summary").await else {
            panic!("missing preview")
        };
        assert!(description.contains("4 h 00 min."), "{description}");
        let Value::Json(blocks) = tx
            .env()
            .records("hr.leave.request")
            .unwrap()
            .call::<_, Value>(
                &mut tx,
                "calendar_blocks",
                ("2027-01-06".to_owned(), "2027-01-06".to_owned()),
            )
            .await
            .unwrap()
        else {
            panic!("missing scope")
        };
        assert_eq!(blocks[0]["affected_user_ids"], serde_json::json!([worker]));
        assert_eq!(blocks[0]["location_id"], location);
        call(&mut tx, "hr.leave.request", req, "action_submit")
            .await
            .unwrap();
        tx.commit().await.unwrap();
        drop(tx);

        // The inbox follows a real HR manager reassignment, including a newly linked manager user.
        let mut hr = orm
            .begin(erp_sdk::UserId::new(admin).unwrap())
            .await
            .unwrap();
        let replacement = create(
            &mut hr,
            "hr.employee",
            employee("Temporary manager", company, None),
        )
        .await;
        let request = records(&hr, "hr.employee", person);
        request
            .write(
                &mut hr,
                RawVals::new().set_cell("parent_id", Cell::Id(replacement)),
            )
            .await
            .unwrap();
        records(&hr, "hr.employee", replacement)
            .write(
                &mut hr,
                RawVals::new().set_cell("user_id", Cell::Id(officer)),
            )
            .await
            .unwrap();
        let eligible=hr.query("SELECT s.viewer_id FROM approval_request_scope s JOIN ir_approval_request r ON r.id=s.request_id WHERE r.target_model='hr.leave.request' AND r.document_id=$1 AND s.to_review ORDER BY s.viewer_id", &[&req]).await.unwrap();
        assert_eq!(
            eligible
                .iter()
                .map(|r| r.get::<_, i64>(0))
                .collect::<Vec<_>>(),
            vec![officer]
        );
        records(&hr, "hr.employee", replacement)
            .unlink(&mut hr)
            .await
            .unwrap();
        let fallback=hr.query("SELECT document_stages->0->>'group' FROM ir_approval_request WHERE target_model='hr.leave.request' AND document_id=$1 AND state='pending'",&[&req]).await.unwrap();
        assert!(fallback[0].get::<_, Option<String>>(0).is_some());
        request
            .write(
                &mut hr,
                RawVals::new().set_cell("parent_id", Cell::Id(manager)),
            )
            .await
            .unwrap();
        hr.commit().await.unwrap();
        drop(hr);
        // HR cannot bypass the direct manager when there is one.
        let mut tx = orm
            .begin(erp_sdk::UserId::new(officer).unwrap())
            .await
            .unwrap();
        assert_eq!(
            call(&mut tx, "hr.leave.request", req, "action_approve")
                .await
                .unwrap_err()
                .kind(),
            ErrorKind::Access
        );
        tx.rollback().await.unwrap();
        drop(tx);
        let mut tx = orm
            .begin(erp_sdk::UserId::new(other).unwrap())
            .await
            .unwrap();
        let (receipt_id, receipt) = approval_receipt(&mut tx, req).await;
        let mut competing = orm
            .begin(erp_sdk::UserId::new(other).unwrap())
            .await
            .unwrap();
        records(&competing, "hr.leave.request", req)
            .lock_for_update(&mut competing, true)
            .await
            .unwrap();
        assert_eq!(
            receipt
                .call::<_, ()>(&mut tx, "action_approve", ())
                .await
                .unwrap_err()
                .kind(),
            ErrorKind::Lock
        );
        competing.rollback().await.unwrap();
        drop(competing);
        let stale = receipt.with_env(
            receipt
                .env()
                .with_context([("approval_digest", Value::str("a-stale-receipt"))]),
        );
        assert!(
            stale
                .call::<_, ()>(&mut tx, "action_approve", ())
                .await
                .is_err()
        );
        assert_eq!(
            cell(&mut tx, "hr.leave.request", req, "state").await,
            Cell::Str("submitted".into())
        );
        let before = tx
            .query(
                "SELECT count(*) FROM ir_approval_decision WHERE request_id=$1",
                &[&receipt_id],
            )
            .await
            .unwrap();
        assert_eq!(before[0].get::<_, i64>(0), 0);
        receipt
            .call::<_, ()>(&mut tx, "action_approve", ())
            .await
            .unwrap();
        receipt
            .call::<_, ()>(&mut tx, "action_approve", ())
            .await
            .unwrap();
        let decisions = tx
            .query(
                "SELECT count(*) FROM ir_approval_decision WHERE request_id=$1",
                &[&receipt_id],
            )
            .await
            .unwrap();
        assert_eq!(decisions[0].get::<_, i64>(0), 1);
        assert_eq!(
            cell(&mut tx, "hr.leave.request", req, "state").await,
            Cell::Str("hr".into())
        );
        assert!(
            call(&mut tx, "hr.leave.request", req, "action_approve")
                .await
                .is_err()
        );
        tx.commit().await.unwrap();
        drop(tx);
        // A 1.0 database can already be waiting for its second signature. Run the module upgrade with only the original source data.
        let mut legacy = orm.begin(SUPERUSER_ID).await.unwrap();
        let preview = cell(&mut legacy, "hr.leave.request", req, "summary").await;
        assert!(matches!(&preview, Cell::Str(text) if !text.is_empty()));
        legacy
            .execute(
                "DELETE FROM ir_approval_decision WHERE request_id=$1",
                &[&receipt_id],
            )
            .await
            .unwrap();
        legacy
            .execute(
                "DELETE FROM ir_approval_request WHERE id=$1",
                &[&receipt_id],
            )
            .await
            .unwrap();
        legacy
            .execute(
                "UPDATE hr_leave_request SET has_approval=false,additional_hr=false WHERE id=$1",
                &[&req],
            )
            .await
            .unwrap();
        legacy
            .execute(
                "UPDATE ir_module_module SET latest_version='1.0.0' WHERE name='hr_leave'",
                &[],
            )
            .await
            .unwrap();
        legacy
            .batch(
                "ALTER TABLE hr_leave_request RENAME COLUMN private_summary TO summary; \
                 ALTER TABLE hr_leave_type DROP COLUMN unpaid",
            )
            .await
            .unwrap();
        legacy.commit().await.unwrap();
        drop(legacy);
        let system = system_for_pool(db.pool().clone());
        let module = [ModuleName::new("hr_leave").unwrap()];
        let outcome =
            Box::pin(system.button_immediate_upgrade(&system.system_env(Context::new()), &module))
                .await
                .unwrap();
        assert!(outcome.post_commit.is_clean(), "{:?}", outcome.post_commit);
        let orm = policy_orm(&db).await;
        let mut legacy = orm.begin(SUPERUSER_ID).await.unwrap();
        assert_eq!(
            cell(&mut legacy, "hr.leave.request", req, "summary").await,
            preview
        );
        let unpaid = legacy
            .query(
                "SELECT string_agg(d.name, ',') FROM hr_leave_type t JOIN ir_model_data d \
                 ON d.model='hr.leave.type' AND d.res_id=t.id WHERE t.unpaid",
                &[],
            )
            .await
            .unwrap();
        assert_eq!(
            unpaid[0].get::<_, Option<String>>(0).as_deref(),
            Some("type_unpaid")
        );
        let signed=legacy.query("SELECT r.current_step,d.reviewer_id FROM ir_approval_request r JOIN ir_approval_decision d ON r.id=d.request_id WHERE r.target_model='hr.leave.request' AND r.document_id=$1",&[&req]).await.unwrap();
        assert_eq!(signed.len(), 1);
        assert_eq!(
            (signed[0].get::<_, i32>(0), signed[0].get::<_, i64>(1)),
            (2, other)
        );
        legacy.commit().await.unwrap();
        drop(legacy);
        let mut tx = orm
            .begin(erp_sdk::UserId::new(officer).unwrap())
            .await
            .unwrap();
        call(&mut tx, "hr.leave.request", req, "action_approve")
            .await
            .unwrap();
        assert_eq!(
            cell(&mut tx, "hr.leave.request", req, "state").await,
            Cell::Str("approved".into())
        );
        tx.commit().await.unwrap();
        drop(tx);
        let mut tx = orm
            .begin(erp_sdk::UserId::new(worker).unwrap())
            .await
            .unwrap();
        let again = create(
            &mut tx,
            "hr.leave.request",
            named("Overlapping")
                .set_cell("employee_id", Cell::Id(person))
                .set_cell("type_id", Cell::Id(sick))
                .set_cell("start_on", Cell::Date(date(2027, 1, 4)))
                .set_cell("end_on", Cell::Date(date(2027, 1, 4))),
        )
        .await;
        let conflict = call(&mut tx, "hr.leave.request", again, "action_submit")
            .await
            .unwrap_err();
        assert!(
            conflict.message().contains("already has approved leave"),
            "{conflict}"
        );
        tx.rollback().await.unwrap();
    });
}
