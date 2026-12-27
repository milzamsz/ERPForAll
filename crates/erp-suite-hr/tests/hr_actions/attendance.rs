// SPDX-License-Identifier: MIT OR Apache-2.0
use super::*;

async fn punch(
    orm: &Orm,
    uid: i64,
    direction: &str,
    key: &str,
) -> erp_fields::Result<serde_json::Value> {
    orm.run(erp_sdk::UserId::new(uid)?, Context::new(), async |tx| {
        let rec = tx.env().records("hr.attendance")?;
        match rec
            .call::<_, Value>(tx, "punch", (direction.to_owned(), key.to_owned()))
            .await?
        {
            Value::Json(v) => Ok((*v).clone()),
            _ => Err(erp_fields::Error::invariant("Expected a punch receipt.")),
        }
    })
    .await
}

pub(super) async fn people(db: &TestDb, orm: &Orm) -> (i64, i64, i64, i64, i64) {
    let company = xid(db, "base", "main_company").await;
    let groups = [
        xid(db, "base", "group_system").await,
        xid(db, "base", "group_user").await,
        xid(db, "hr", "group_hr_user").await,
        xid(db, "base", "group_user").await,
    ];
    let mut tx = erp_testkit::begin_audited_fixture(orm, SUPERUSER_ID)
        .await
        .unwrap();
    let vals = ["att-admin", "att-worker", "att-officer", "att-other"]
        .into_iter()
        .zip(groups)
        .map(|(name, group)| {
            named(name)
                .set_cell("login", Cell::Str(name.into()))
                .set_cell("company_id", Cell::Id(company))
                .set_commands(
                    "company_ids",
                    [Command::Set(vec![RecId::from_real(company).unwrap()])],
                )
                .set_commands(
                    "group_ids",
                    [Command::Set(vec![RecId::from_real(group).unwrap()])],
                )
        })
        .collect();
    let users = tx
        .env()
        .records("res.users")
        .unwrap()
        .create(&mut tx, vals)
        .await
        .unwrap();
    let [_, worker, officer, other] = users.ids()[..] else {
        panic!("four users")
    };
    let person = create(
        &mut tx,
        "hr.employee",
        employee("Worker", company, None).set_cell("user_id", Cell::Id(worker)),
    )
    .await;
    create(
        &mut tx,
        "hr.employee",
        employee("Other", company, None).set_cell("user_id", Cell::Id(other)),
    )
    .await;
    tx.commit().await.unwrap();
    (company, worker, officer, other, person)
}

const IN: &str = "b0fa3001-bd94-4413-ae7e-03e6fa03f743";
const OUT: &str = "ff20519c-df3b-4d02-8689-a2f334d15361";
const OTHER: &str = "bd3b86a9-c195-4286-826e-2994c6945f84";

#[test]
fn unlinked_officers_can_check_status_but_cannot_punch_or_read_personal_history() {
    run(|| async {
        let (db, orm) = cloned_installed().await;
        let (_, worker, officer, _, person) = people(&db, &orm).await;
        let receipt = punch(&orm, worker, "in", IN).await.unwrap();
        for (uid, expected) in [
            (
                officer,
                serde_json::json!({"employee_id":null,"checked_in":null}),
            ),
            (
                worker,
                serde_json::json!({"employee_id":person,"checked_in":receipt["at"]}),
            ),
        ] {
            let mut tx = orm.begin(erp_sdk::UserId::new(uid).unwrap()).await.unwrap();
            let attendance = tx.env().records("hr.attendance").unwrap();
            let Value::Json(status) = attendance
                .call::<(), Value>(&mut tx, "my_status", ())
                .await
                .unwrap()
            else {
                panic!("expected personal attendance status");
            };
            assert_eq!(*status, expected);
            if uid == officer {
                let error = attendance
                    .call::<_, Value>(&mut tx, "my_history", (String::new(), 1_i64))
                    .await
                    .unwrap_err();
                assert_eq!(error.kind(), ErrorKind::Validation);
            }
            tx.rollback().await.unwrap();
        }
        assert_eq!(
            punch(&orm, officer, "in", OTHER).await.unwrap_err().kind(),
            ErrorKind::Validation
        );
    });
}

#[test]
fn concurrent_check_in_and_check_out_replay_the_original_committed_receipts() {
    run(|| async {
        let (db, orm) = cloned_installed().await;
        let (_, user, _, other, _) = people(&db, &orm).await;
        let (left, right) = tokio::join!(punch(&orm, user, "in", IN), punch(&orm, user, "in", IN));
        let first = left.unwrap();
        assert_eq!(first, right.unwrap());
        assert_eq!(
            punch(&orm, user, "in", OTHER).await.unwrap_err().kind(),
            ErrorKind::Validation
        );
        assert_eq!(
            punch(&orm, user, "out", IN).await.unwrap_err().kind(),
            ErrorKind::Conflict
        );
        let (left, right) =
            tokio::join!(punch(&orm, user, "out", OUT), punch(&orm, user, "out", OUT));
        let closed = left.unwrap();
        assert_eq!(closed, right.unwrap());
        assert_eq!(closed["attendance_id"], first["attendance_id"]);
        assert!(closed["at_us"].as_i64() > first["at_us"].as_i64());
        assert_eq!(first, punch(&orm, user, "in", IN).await.unwrap());
        let foreign = punch(&orm, other, "in", IN).await.unwrap();
        assert_ne!(first["attendance_id"], foreign["attendance_id"]);
        let mut tx = orm
            .begin(erp_sdk::UserId::new(user).unwrap())
            .await
            .unwrap();
        let rec = records(
            &tx,
            "hr.attendance",
            foreign["attendance_id"].as_i64().unwrap(),
        );
        assert_eq!(
            rec.read(&mut tx, &["check_in"]).await.unwrap_err().kind(),
            ErrorKind::Access
        );
        let mine = records(
            &tx,
            "hr.attendance",
            first["attendance_id"].as_i64().unwrap(),
        );
        assert_eq!(
            mine.write(&mut tx, RawVals::new().set_cell("check_out", Cell::Null))
                .await
                .unwrap_err()
                .kind(),
            ErrorKind::Access
        );
        let history = tx
            .env()
            .records("hr.attendance")
            .unwrap()
            .call::<_, Value>(&mut tx, "my_history", ("".to_owned(), 1_i64))
            .await
            .unwrap();
        assert_eq!(list(key(&history, "rows")).len(), 1);
        tx.rollback().await.unwrap();
    });
}

#[test]
fn corrections_preserve_receipts_and_audit_and_enforce_intervals() {
    run(|| async {
        let (db, orm) = cloned_installed().await;
        let (_, user, officer, _, person) = people(&db, &orm).await;
        let entered = punch(&orm, user, "in", IN).await.unwrap();
        let left = punch(&orm, user, "out", OUT).await.unwrap();
        let id = left["attendance_id"].as_i64().unwrap();
        let dt = erp_sdk::DateTime::from_micros(entered["at_us"].as_i64().unwrap());
        let mut tx = orm
            .begin(erp_sdk::UserId::new(officer).unwrap())
            .await
            .unwrap();
        let vals = || {
            RawVals::new()
                .set_cell("attendance_id", Cell::Id(id))
                .set_cell("employee_id", Cell::Id(person))
                .set_cell("check_in", Cell::DateTime(dt))
                .set_cell("expected_revision", Cell::Int(2))
                .set_cell("reason", Cell::Str("Accidental early clock-out".into()))
        };
        let wizard = create(&mut tx, "hr.attendance.correction", vals()).await;
        let stale = create(&mut tx, "hr.attendance.correction", vals()).await;
        call(&mut tx, "hr.attendance.correction", wizard, "action_apply")
            .await
            .unwrap();
        assert_eq!(
            call(&mut tx, "hr.attendance.correction", stale, "action_apply")
                .await
                .unwrap_err()
                .kind(),
            ErrorKind::Conflict
        );
        let add = RawVals::new()
            .set_cell("employee_id", Cell::Id(person))
            .set_cell("check_in", Cell::DateTime(dt))
            .set_cell("reason", Cell::Str("Missing arrival".into()));
        let overlap = create(&mut tx, "hr.attendance.correction", add).await;
        assert!(
            call(&mut tx, "hr.attendance.correction", overlap, "action_apply")
                .await
                .is_err()
        );
        let audit = tx
            .env()
            .records("hr.attendance.change")
            .unwrap()
            .search(&mut tx, &erp_sdk::Domain::TRUE)
            .await
            .unwrap();
        assert_eq!(audit.len(), 1);
        assert_eq!(
            audit.cell(&mut tx, "actor_id").await.unwrap(),
            Cell::Id(officer)
        );
        assert_eq!(
            audit.cell(&mut tx, "previous_out").await.unwrap(),
            Cell::DateTime(erp_sdk::DateTime::from_micros(
                left["at_us"].as_i64().unwrap()
            ))
        );
        assert_eq!(
            audit.cell(&mut tx, "corrected_out").await.unwrap(),
            Cell::Null
        );
        tx.commit().await.unwrap();
        let next = punch(&orm, user, "out", OTHER).await.unwrap();
        assert_ne!(left, next);
        assert_eq!(left, punch(&orm, user, "out", OUT).await.unwrap());
    });
}

#[test]
fn a_voided_interval_counts_nowhere_until_it_is_corrected() {
    run(|| async {
        const WIZARD: &str = "hr.attendance.correction";
        let (db, orm) = cloned_installed().await;
        let (_, user, officer, _, person) = people(&db, &orm).await;
        let entered = punch(&orm, user, "in", IN).await.unwrap();
        let id = entered["attendance_id"].as_i64().unwrap();
        let at = entered["at_us"].as_i64().unwrap();
        let time =
            |hours: i64| Cell::DateTime(erp_sdk::DateTime::from_micros(at + hours * 3_600_000_000));
        let begin = async |uid| orm.begin(erp_sdk::UserId::new(uid).unwrap()).await.unwrap();
        // What the employee sees: whether a shift is open, and the number of intervals.
        let seen = async || {
            let mut tx = begin(user).await;
            let clock = tx.env().records("hr.attendance").unwrap();
            let Value::Json(status) = clock
                .call::<(), Value>(&mut tx, "my_status", ())
                .await
                .unwrap()
            else {
                panic!("expected a status")
            };
            let Value::Map(page) = clock
                .call::<_, Value>(&mut tx, "my_history", (String::new(), 10_i64))
                .await
                .unwrap()
            else {
                panic!("expected a page")
            };
            let Some(Value::List(rows)) = page.get("rows") else {
                panic!("expected rows")
            };
            (!status["checked_in"].is_null(), rows.len())
        };
        assert_eq!(seen().await, (true, 1));

        let dialog = |revision| {
            RawVals::new()
                .set_cell("attendance_id", Cell::Id(id))
                .set_cell("employee_id", Cell::Id(person))
                .set_cell("check_in", time(0))
                .set_cell("expected_revision", Cell::Int(revision))
                .set_cell("reason", Cell::Str("Wrong day".into()))
        };
        let mut tx = begin(officer).await;
        for model in ["hr.attendance", WIZARD] {
            leave::ui_views(&mut tx, model, &["form"]).await;
        }
        leave::ui_views(&mut tx, "hr.attendance", &["list", "search"]).await;
        leave::ui_views(&mut tx, "hr.attendance.change", &["list"]).await;
        let mut open = Vec::new();
        for revision in [1, 1, 2] {
            open.push(create(&mut tx, WIZARD, dialog(revision)).await);
        }
        call(&mut tx, WIZARD, open[0], "action_void").await.unwrap();
        for (wizard, kind) in [
            (open[1], ErrorKind::Conflict),
            (open[2], ErrorKind::Validation),
        ] {
            let error = call(&mut tx, WIZARD, wizard, "action_void")
                .await
                .unwrap_err();
            assert_eq!(error.kind(), kind);
        }
        assert_eq!(
            cell(&mut tx, "hr.attendance", id, "voided").await,
            Cell::Bool(true)
        );
        let closed = cell(&mut tx, "hr.attendance", id, "check_out").await;
        assert_ne!(closed, Cell::Null);
        let audit = tx
            .env()
            .records("hr.attendance.change")
            .unwrap()
            .search(&mut tx, &erp_sdk::Domain::TRUE)
            .await
            .unwrap();
        assert_eq!(audit.len(), 1);
        for (field, expected) in [
            ("voided", Cell::Bool(true)),
            ("actor_id", Cell::Id(officer)),
            ("previous_in", time(0)),
            ("previous_out", Cell::Null),
            ("corrected_in", time(0)),
        ] {
            assert_eq!(audit.cell(&mut tx, field).await.unwrap(), expected);
        }
        tx.commit().await.unwrap();

        // The employee checks in again; the acknowledged request keeps its answer.
        assert_eq!(seen().await, (false, 0));
        assert_eq!(punch(&orm, user, "in", IN).await.unwrap(), entered);
        punch(&orm, user, "in", OTHER).await.unwrap();
        assert_eq!(seen().await, (true, 1));

        let mut tx = begin(officer).await;
        let add = RawVals::new()
            .set_cell("employee_id", Cell::Id(person))
            .set_cell("check_in", time(-1))
            .set_cell("check_out", closed)
            .set_cell("reason", Cell::Str("Missing".into()));
        let add = create(&mut tx, WIZARD, add).await;
        let error = call(&mut tx, WIZARD, add, "action_apply")
            .await
            .unwrap_err();
        assert!(error.to_string().contains("correct it instead"), "{error}");
        let restored = dialog(2)
            .set_cell("check_in", time(-2))
            .set_cell("check_out", time(-1));
        let restored = create(&mut tx, WIZARD, restored).await;
        call(&mut tx, WIZARD, restored, "action_apply")
            .await
            .unwrap();
        tx.commit().await.unwrap();
        assert_eq!(seen().await, (true, 2));
    });
}

#[test]
fn distinct_simultaneous_requests_create_one_shift_and_other_staff_cannot_correct_it() {
    run(|| async {
        let (db, orm) = cloned_installed().await;
        let (_, user, _, other, person) = people(&db, &orm).await;
        let (a, b) = tokio::join!(punch(&orm, user, "in", IN), punch(&orm, user, "in", OTHER));
        let errors = [&a, &b]
            .into_iter()
            .filter_map(|s| s.as_ref().err())
            .collect::<Vec<_>>();
        assert_eq!(errors.len(), 1);
        assert_eq!(errors[0].kind(), ErrorKind::Validation);
        let mut tx = orm
            .begin(erp_sdk::UserId::new(other).unwrap())
            .await
            .unwrap();
        let unauthorized = tx
            .env()
            .records("hr.attendance.correction")
            .unwrap()
            .create(
                &mut tx,
                vec![
                    RawVals::new()
                        .set_cell("employee_id", Cell::Id(person))
                        .set_cell("check_in", Cell::DateTime(erp_sdk::DateTime::now()))
                        .set_cell("reason", Cell::Str("Not my shift".into())),
                ],
            )
            .await
            .unwrap_err();
        assert_eq!(unauthorized.kind(), ErrorKind::Access);
        tx.rollback().await.unwrap();
        let mut tx = orm.begin(SUPERUSER_ID).await.unwrap();
        let domain =
            erp_sdk::Domain::condition("employee_id", erp_sdk::Operator::Eq, person).unwrap();
        assert_eq!(
            tx.env()
                .records("hr.attendance")
                .unwrap()
                .search(&mut tx, &domain)
                .await
                .unwrap()
                .len(),
            1
        );
        tx.rollback().await.unwrap();
    });
}

async fn overview(orm: &Orm, uid: i64) -> serde_json::Value {
    let mut tx = orm.begin(erp_sdk::UserId::new(uid).unwrap()).await.unwrap();
    let Value::Json(value) = tx
        .env()
        .records("hr.employee")
        .unwrap()
        .call::<(), Value>(&mut tx, "workforce_overview", ())
        .await
        .unwrap()
    else {
        panic!("expected workforce dashboard");
    };
    tx.rollback().await.unwrap();
    (*value).clone()
}

#[test]
fn dashboard_separates_personal_status_and_current_company_officer_metrics() {
    run(|| async {
        let (db, orm) = cloned_installed().await;
        let (company, worker, officer, _, person) = people(&db, &orm).await;
        let mut tx = orm.begin(SUPERUSER_ID).await.unwrap();
        let currency = cell(&mut tx, "res.company", company, "currency_id").await;
        let abroad = create(
            &mut tx,
            "res.company",
            named("Foreign company").set_cell("currency_id", currency),
        )
        .await;
        create(
            &mut tx,
            "hr.employee",
            employee("Foreign employee", abroad, None),
        )
        .await;
        let dept = create(
            &mut tx,
            "hr.department",
            named("Support").set_cell("company_id", Cell::Id(company)),
        )
        .await;
        let end = erp_sdk::Date::from_days(erp_sdk::Date::today().days() + 5);
        records(&tx, "hr.employee", person)
            .write(
                &mut tx,
                RawVals::new()
                    .set_cell("department_id", Cell::Id(dept))
                    .set_cell("contract_date_end", Cell::Date(end)),
            )
            .await
            .unwrap();
        tx.commit().await.unwrap();

        punch(&orm, worker, "in", IN).await.unwrap();
        let own = overview(&orm, worker).await;
        assert_eq!(own["company_id"], company);
        assert_eq!(own["employee"]["employee_id"], person);
        assert!(own["employee"]["checked_in"].is_string());
        assert!(own["workforce"].is_null());
        let staff = overview(&orm, officer).await;
        assert!(staff["employee"].is_null());
        let stats = &staff["workforce"];
        assert_eq!(stats["headcount"]["count"], 2);
        assert_eq!(stats["checked_in"]["count"], 1);
        assert_eq!(stats["unassigned"]["count"], 1);
        assert_eq!(stats["contracts"]["count"], 1);
        assert_eq!(stats["departments"][0]["name"], "Support");
        assert_eq!(stats["departments"][0]["count"], 1);
        let mut tx = orm
            .begin(erp_sdk::UserId::new(officer).unwrap())
            .await
            .unwrap();
        for (key, model) in [
            ("headcount", "hr.employee"),
            ("checked_in", "hr.attendance"),
            ("unassigned", "hr.employee"),
            ("contracts", "hr.employee"),
        ] {
            let domain = erp_sdk::Domain::from_json(&stats[key]["domain"]).unwrap();
            let count = tx
                .env()
                .records(model)
                .unwrap()
                .search_count(&mut tx, &domain, None)
                .await
                .unwrap();
            assert_eq!(stats[key]["count"], count);
        }
        tx.rollback().await.unwrap();

        // with a contract its own end date counts, and not once the renewal is there
        for (name, from, to, ending) in [("Now", -30, Some(20), 1), ("Renewal", 21, None, 0)] {
            let day = |offset| {
                Cell::Date(erp_sdk::Date::from_days(
                    erp_sdk::Date::today().days() + offset,
                ))
            };
            let mut tx = orm.begin(SUPERUSER_ID).await.unwrap();
            create(
                &mut tx,
                "hr.employee.version",
                named(name)
                    .set_cell("employee_id", Cell::Id(person))
                    .set_cell("date_start", day(from))
                    .set_cell("date_end", to.map_or(Cell::Null, day)),
            )
            .await;
            tx.commit().await.unwrap();
            let staff = overview(&orm, officer).await;
            assert_eq!(staff["workforce"]["contracts"]["count"], ending, "{name}");
        }
    });
}
