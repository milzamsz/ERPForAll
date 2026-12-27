// SPDX-License-Identifier: MIT OR Apache-2.0
use super::*;

const APP: &str = "hr.applicant";
const JOB: &str = "hr.job";
const TASK: &str = "hr.onboarding.task";

async fn recruitment_user(tx: &mut Transaction, login: &str, company: i64, group: i64) -> i64 {
    create(
        tx,
        "res.users",
        named(login)
            .set_cell("login", Cell::Str(login.into()))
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
    .await
}

async fn stage(tx: &mut Transaction, id: i64, action: &'static str) -> erp_fields::Result<()> {
    records(tx, APP, id).call(tx, action, ()).await
}

#[test]
fn position_applicant_subviews_load_with_role_scoped_cv_download() {
    use erp_views::wire::ViewNode;
    run(|| async {
        let (db, orm) = installed("erp-suite-hr:recruitment:v3", "hr_recruitment").await;
        let company = xid(&db, "base", "main_company").await;
        let mut setup = erp_testkit::begin_audited_fixture(&orm, SUPERUSER_ID)
            .await
            .unwrap();
        let admin = xid(&db, "base", "group_system").await;
        recruitment_user(&mut setup, "Recruitment administrator", company, admin).await;
        let hr = xid(&db, "hr", "group_hr_user").await;
        let interview = xid(&db, "hr_recruitment", "group_interviewer").await;
        let officer = recruitment_user(&mut setup, "Hiring officer", company, hr).await;
        let interviewer = recruitment_user(&mut setup, "Interviewer", company, interview).await;
        setup.commit().await.unwrap();

        for (user, can_download) in [(officer, true), (interviewer, false)] {
            let mut tx = orm
                .begin(erp_orm::UserId::new(user).unwrap())
                .await
                .unwrap();
            // The position's application_ids loads both views together using these field-context refs.
            let env = tx.env().with_context([
                ("list_view_ref", Value::str("hr_recruitment.applicant_list")),
                ("form_view_ref", Value::str("hr_recruitment.applicant_form")),
            ]);
            let request =
                ["list", "form"].map(|kind| Value::list([Value::False, Value::str(kind)]));
            let described = erp_addon_web::metadata_test_support::test_get_views(
                &env,
                &mut tx,
                APP,
                Vec::from(request),
                1024 * 1024,
            )
            .await
            .unwrap();
            assert_eq!(described.views.len(), 2);
            let has_cv = described.views.iter().flat_map(|view| &view.nodes).any(|node|
                matches!(node, ViewNode::Button { name, .. } if name == "action_download_cv")
            );
            assert_eq!(has_cv, can_download);
            tx.rollback().await.unwrap();
        }
    });
}

#[test]
fn hiring_consumes_one_opening_and_creates_one_employee_and_checklist() {
    run(|| async {
        let (db, orm) = installed("erp-suite-hr:recruitment:v3", "hr_recruitment").await;
        let company = xid(&db, "base", "main_company").await;
        let mut tx = erp_testkit::begin_audited_fixture(&orm, SUPERUSER_ID)
            .await
            .unwrap();
        let currency = cell(&mut tx, "res.company", company, "currency_id").await;
        let foreign = create(
            &mut tx,
            "res.company",
            named("Second recruitment company").set_cell("currency_id", currency),
        )
        .await;
        let admin = xid(&db, "base", "group_system").await;
        recruitment_user(&mut tx, "Recruitment administrator", company, admin).await;
        let group = xid(&db, "hr", "group_hr_user").await;
        let officer = recruitment_user(&mut tx, "Hiring officer", company, group).await;
        let outside = recruitment_user(&mut tx, "Second company officer", foreign, group).await;
        let manager = create(
            &mut tx,
            "hr.employee",
            employee("Warehouse manager", company, None),
        )
        .await;
        let department = create(
            &mut tx,
            "hr.department",
            named("Warehouse").set_cell("manager_id", Cell::Id(manager)),
        )
        .await;
        let seasonal = create(&mut tx, "hr.employee.type", named("Seasonal")).await;
        let id = create(
            &mut tx,
            JOB,
            named("Warehouse planner")
                .set_cell("company_id", Cell::Id(company))
                .set_cell("department_id", Cell::Id(department))
                .set_cell("employee_type_id", Cell::Id(seasonal)),
        )
        .await;
        let job = records(&tx, JOB, id);
        job.call::<(), ()>(&mut tx, "action_open_recruitment", ())
            .await
            .unwrap();
        assert_eq!(
            job.cell(&mut tx, "is_published").await.unwrap(),
            Cell::Bool(false)
        );
        let vals = |name: &str| named(name).set_cell("job_id", Cell::Id(id));
        let app = tx.env().records(APP).unwrap();
        assert!(
            tx.savepoint(async |tx| app
                .create(
                    tx,
                    vec![vals("Wrong company").set_cell("company_id", Cell::Id(foreign))]
                )
                .await)
                .await
                .is_err()
        );
        let first = create(
            &mut tx,
            APP,
            vals("First candidate")
                .set_cell("email", Cell::Str("first@erpforall.example.id".into()))
                .set_cell("phone", Cell::Str("+62 811 0000 0001".into())),
        )
        .await;
        let second = create(&mut tx, APP, vals("Second candidate")).await;
        assert!(
            tx.savepoint(async |tx| stage(tx, first, "action_hire").await)
                .await
                .is_err()
        );
        assert!(
            tx.savepoint(async |tx| records(tx, APP, first)
                .write(
                    tx,
                    RawVals::new().set_cell("state", Cell::Str("hired".into()))
                )
                .await)
                .await
                .is_err()
        );
        for candidate in [first, second] {
            for action in ["action_screen", "action_interview", "action_offer"] {
                stage(&mut tx, candidate, action).await.unwrap();
            }
        }
        tx.commit().await.unwrap();
        drop(tx);
        let mut tx = orm
            .begin(erp_orm::UserId::new(officer).unwrap())
            .await
            .unwrap();
        let search = xid(&db, "hr_recruitment", "task_search").await;
        let described = erp_addon_web::metadata_test_support::test_get_views(
            &tx.env(),
            &mut tx,
            TASK,
            vec![Value::list([Value::Int(search), Value::str("search")])],
            1024 * 1024,
        )
        .await
        .unwrap();
        assert!(described.views.iter().flat_map(|view| &view.nodes).any(
            |node| matches!(node, erp_views::wire::ViewNode::SearchFilter { name, .. } if name == "by_employee")
        ));
        stage(&mut tx, first, "action_hire").await.unwrap();
        let mut competing = orm.begin(SUPERUSER_ID).await.unwrap();
        assert_eq!(
            stage(&mut competing, second, "action_hire")
                .await
                .unwrap_err()
                .kind(),
            ErrorKind::Lock
        );
        competing.rollback().await.unwrap();
        drop(competing);
        tx.commit().await.unwrap();
        drop(tx);
        let mut tx = orm
            .begin(erp_orm::UserId::new(officer).unwrap())
            .await
            .unwrap();
        stage(&mut tx, first, "action_hire").await.unwrap();
        assert!(
            tx.savepoint(async |tx| stage(tx, second, "action_hire").await)
                .await
                .is_err()
        );
        assert_eq!(
            cell(&mut tx, APP, second, "state").await,
            Cell::Str("offer".into())
        );
        assert_eq!(
            cell(&mut tx, JOB, id, "no_of_recruitment").await,
            Cell::Int(0)
        );
        assert_eq!(
            cell(&mut tx, JOB, id, "recruitment_open").await,
            Cell::Bool(false)
        );
        let first = records(&tx, APP, first);
        let employee = first.related(&mut tx, "employee_id").await.unwrap();
        let checklist = first.related(&mut tx, "onboarding_task_ids").await.unwrap();
        assert_eq!(checklist.len(), 1);
        assert_eq!(
            checklist.cell(&mut tx, "company_id").await.unwrap(),
            Cell::Id(company)
        );
        assert_eq!(
            employee.int().unwrap(),
            checklist
                .related(&mut tx, "employee_id")
                .await
                .unwrap()
                .int()
                .unwrap()
        );
        for (field, expected) in [
            ("company_id", Cell::Id(company)),
            ("department_id", Cell::Id(department)),
            ("parent_id", Cell::Id(manager)),
            ("employee_type_id", Cell::Id(seasonal)),
            ("job_title", Cell::Str("Warehouse planner".into())),
            (
                "private_email",
                Cell::Str("first@erpforall.example.id".into()),
            ),
            ("private_phone", Cell::Str("+62 811 0000 0001".into())),
        ] {
            assert_eq!(
                employee.cell(&mut tx, field).await.unwrap(),
                expected,
                "{field}"
            );
        }
        checklist
            .call::<(), ()>(&mut tx, "action_done", ())
            .await
            .unwrap();
        assert_eq!(
            checklist.cell(&mut tx, "state").await.unwrap(),
            Cell::Str("done".into())
        );
        let task = || {
            named("Issue work equipment").set_cell("applicant_id", Cell::Id(first.int().unwrap()))
        };
        let manual = create(&mut tx, TASK, task()).await;
        assert_eq!(
            cell(&mut tx, TASK, manual, "company_id").await,
            Cell::Id(company)
        );
        tx.commit().await.unwrap();
        drop(tx);

        let mut tx = orm
            .begin(erp_orm::UserId::new(outside).unwrap())
            .await
            .unwrap();
        let tasks = tx.env().records(TASK).unwrap();
        assert!(
            tasks
                .search(&mut tx, &erp_sdk::prelude::Domain::TRUE)
                .await
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            records(&tx, TASK, manual)
                .read(&mut tx, &["name"])
                .await
                .unwrap_err()
                .kind(),
            ErrorKind::Access
        );
        assert_eq!(
            records(&tx, TASK, manual)
                .call::<(), ()>(&mut tx, "action_done", ())
                .await
                .unwrap_err()
                .kind(),
            ErrorKind::Access
        );
        assert_eq!(
            tasks
                .create(&mut tx, vec![task()])
                .await
                .unwrap_err()
                .kind(),
            ErrorKind::Access
        );
    });
}

async fn offered(tx: &mut Transaction, vals: RawVals) -> i64 {
    let id = create(tx, APP, vals).await;
    for action in ["action_screen", "action_interview", "action_offer"] {
        stage(tx, id, action).await.unwrap();
    }
    id
}

/// Hiring somebody who has a record gives that record the new position. A person who left comes
/// back active and keeps the end of the old contract.
#[test]
fn hiring_a_known_person_updates_the_existing_employee() {
    run(|| async {
        let (db, orm) = installed("erp-suite-hr:recruitment:v3", "hr_recruitment").await;
        let company = xid(&db, "base", "main_company").await;
        let mut tx = erp_testkit::begin_audited_fixture(&orm, SUPERUSER_ID)
            .await
            .unwrap();
        let admin = xid(&db, "base", "group_system").await;
        recruitment_user(&mut tx, "Recruitment administrator", company, admin).await;
        let group = xid(&db, "hr", "group_hr_user").await;
        let officer = recruitment_user(&mut tx, "Hiring officer", company, group).await;
        let currency = cell(&mut tx, "res.company", company, "currency_id").await;
        let foreign = create(
            &mut tx,
            "res.company",
            named("Second recruitment company").set_cell("currency_id", currency),
        )
        .await;
        let outsider = create(&mut tx, "hr.employee", employee("Outsider", foreign, None)).await;
        let person = create(
            &mut tx,
            "hr.employee",
            employee("Returning person", company, None).set_cell(
                "private_email",
                Cell::Str("own@erpforall.example.id".into()),
            ),
        )
        .await;
        let contract = create(
            &mut tx,
            "hr.employee.version",
            named("First employment")
                .set_cell("employee_id", Cell::Id(person))
                .set_cell("date_start", Cell::Date(date(2025, 1, 1))),
        )
        .await;
        let reason = xid(&db, "hr", "hr_departure_reason_resigned").await;
        let dialog = create(
            &mut tx,
            "hr.departure.wizard",
            RawVals::new()
                .set_cell("employee_id", Cell::Id(person))
                .set_cell("departure_reason_id", Cell::Id(reason))
                .set_cell("departure_date", Cell::Date(date(2026, 6, 30))),
        )
        .await;
        call(
            &mut tx,
            "hr.departure.wizard",
            dialog,
            "action_register_departure",
        )
        .await
        .unwrap();
        assert_eq!(
            cell(&mut tx, "hr.employee", person, "active").await,
            Cell::Bool(false)
        );
        let job = create(
            &mut tx,
            JOB,
            named("Planner")
                .set_cell("company_id", Cell::Id(company))
                .set_cell("no_of_recruitment", Cell::Int(3)),
        )
        .await;
        records(&tx, JOB, job)
            .call::<(), ()>(&mut tx, "action_open_recruitment", ())
            .await
            .unwrap();
        tx.commit().await.unwrap();
        drop(tx);

        let mut tx = orm
            .begin(erp_orm::UserId::new(officer).unwrap())
            .await
            .unwrap();
        let vals = || {
            named("Returning person")
                .set_cell("job_id", Cell::Id(job))
                .set_cell("email", Cell::Str("new@erpforall.example.id".into()))
                .set_cell("phone", Cell::Str("+62 811 0000 0002".into()))
        };
        let back = offered(&mut tx, vals()).await;
        let application = records(&tx, APP, back);
        let people = |tx: &Transaction| {
            tx.env()
                .with_context([("active_test", Value::Bool(false))])
                .records("hr.employee")
                .unwrap()
        };
        let all = erp_sdk::prelude::Domain::TRUE;
        let before = people(&tx).search(&mut tx, &all).await.unwrap().ids();
        assert!(
            tx.savepoint(async |tx| {
                application
                    .write(
                        tx,
                        RawVals::new().set_cell("existing_employee_id", Cell::Id(outsider)),
                    )
                    .await?;
                stage(tx, back, "action_hire").await
            })
            .await
            .is_err()
        );
        application
            .write(
                &mut tx,
                RawVals::new().set_cell("existing_employee_id", Cell::Id(person)),
            )
            .await
            .unwrap();
        stage(&mut tx, back, "action_hire").await.unwrap();
        assert_eq!(
            people(&tx).search(&mut tx, &all).await.unwrap().ids(),
            before
        );
        assert_eq!(
            application.cell(&mut tx, "employee_id").await.unwrap(),
            Cell::Id(person)
        );
        for (field, expected) in [
            ("active", Cell::Bool(true)),
            ("departure_date", Cell::Null),
            ("departure_reason_id", Cell::Null),
            ("job_id", Cell::Id(job)),
            ("job_title", Cell::Str("Planner".into())),
            (
                "private_email",
                Cell::Str("own@erpforall.example.id".into()),
            ),
            ("private_phone", Cell::Str("+62 811 0000 0002".into())),
        ] {
            assert_eq!(
                cell(&mut tx, "hr.employee", person, field).await,
                expected,
                "{field}"
            );
        }
        assert_eq!(
            terms(&mut tx, contract).await,
            (Cell::Date(date(2026, 6, 30)), Cell::Str("running".into()))
        );
        assert_eq!(
            cell(&mut tx, JOB, job, "no_of_recruitment").await,
            Cell::Int(2)
        );
        // A later application can hire the same person again.
        let promoted = offered(
            &mut tx,
            vals().set_cell("existing_employee_id", Cell::Id(person)),
        )
        .await;
        stage(&mut tx, promoted, "action_hire").await.unwrap();
        assert_eq!(
            cell(&mut tx, APP, promoted, "employee_id").await,
            Cell::Id(person)
        );
        tx.rollback().await.unwrap();
    });
}

/// Version 1.0 allowed one application per employee.
#[test]
fn an_upgrade_lets_a_second_application_name_the_same_employee() {
    run(|| async {
        let (db, orm) = installed("erp-suite-hr:recruitment:v3", "hr_recruitment").await;
        drop(orm);
        let client = db.client().await.unwrap();
        client
            .batch_execute(
                "ALTER TABLE hr_applicant ADD CONSTRAINT hr_applicant_hired_employee UNIQUE (employee_id); \
                 UPDATE ir_module_module SET latest_version = '1.0.0' WHERE name = 'hr_recruitment'",
            )
            .await
            .unwrap();
        let system = system_for_pool(db.pool().clone());
        let module = [ModuleName::new("hr_recruitment").unwrap()];
        let outcome =
            Box::pin(system.button_immediate_upgrade(&system.system_env(Context::new()), &module))
                .await
                .unwrap();
        assert!(outcome.post_commit.is_clean(), "{:?}", outcome.post_commit);
        let left: i64 = client
            .query_one(
                "SELECT count(*) FROM pg_constraint WHERE conname = 'hr_applicant_hired_employee'",
                &[],
            )
            .await
            .unwrap()
            .get(0);
        assert_eq!(left, 0);
    });
}

/// A rejection by mistake is undone on the same application, with its CV and history.
#[test]
fn a_rejected_application_can_be_reopened() {
    run(|| async {
        let (db, orm) = installed("erp-suite-hr:recruitment:v3", "hr_recruitment").await;
        let orm = with_cv_store(&orm).await;
        let company = xid(&db, "base", "main_company").await;
        let mut tx = erp_testkit::begin_audited_fixture(&orm, SUPERUSER_ID)
            .await
            .unwrap();
        let admin = xid(&db, "base", "group_system").await;
        recruitment_user(&mut tx, "Recruitment administrator", company, admin).await;
        let group = xid(&db, "hr", "group_hr_user").await;
        let officer = recruitment_user(&mut tx, "Hiring officer", company, group).await;
        let group = xid(&db, "hr_recruitment", "group_interviewer").await;
        let interviewer = recruitment_user(&mut tx, "Interviewer", company, group).await;
        let job = create(
            &mut tx,
            JOB,
            named("Planner")
                .set_cell("company_id", Cell::Id(company))
                .set_cell("recruitment_open", Cell::Bool(true)),
        )
        .await;
        tx.commit().await.unwrap();
        drop(tx);
        let mut tx = orm
            .begin(erp_orm::UserId::new(officer).unwrap())
            .await
            .unwrap();
        let cv = erp_sdk::prelude::Blob::from(b"%PDF-1.4\nSynthetic CV\n%%EOF\n".to_vec());
        let id = create(
            &mut tx,
            APP,
            named("Candidate")
                .set_cell("job_id", Cell::Id(job))
                .set_cell("cv", Cell::Bytes(cv))
                .set_cell("interviewer_id", Cell::Id(interviewer)),
        )
        .await;
        let file = cell(&mut tx, APP, id, "cv_attachment_id").await;
        assert_ne!(file, Cell::Null);
        for action in ["action_screen", "action_interview", "action_reject"] {
            stage(&mut tx, id, action).await.unwrap();
        }
        assert!(
            tx.savepoint(async |tx| stage(tx, id, "action_offer").await)
                .await
                .is_err()
        );
        tx.commit().await.unwrap();
        drop(tx);
        let mut tx = orm
            .begin(erp_orm::UserId::new(interviewer).unwrap())
            .await
            .unwrap();
        assert!(stage(&mut tx, id, "action_screen").await.is_err());
        tx.rollback().await.unwrap();
        drop(tx);
        let mut tx = orm
            .begin(erp_orm::UserId::new(officer).unwrap())
            .await
            .unwrap();
        stage(&mut tx, id, "action_screen").await.unwrap();
        assert_eq!(
            cell(&mut tx, APP, id, "state").await,
            Cell::Str("screening".into())
        );
        assert_eq!(cell(&mut tx, APP, id, "cv_attachment_id").await, file);
        for action in ["action_interview", "action_offer", "action_hire"] {
            stage(&mut tx, id, action).await.unwrap();
        }
        assert!(stage(&mut tx, id, "action_screen").await.is_err());
        tx.rollback().await.unwrap();
    });
}

/// The form fills the company and the recruiter from the position, and a copied position starts
/// closed.
#[test]
fn a_position_fills_the_application_and_its_copy_starts_closed() {
    run(|| async {
        let (db, orm) = installed("erp-suite-hr:recruitment:v3", "hr_recruitment").await;
        let company = xid(&db, "base", "main_company").await;
        let mut tx = erp_testkit::begin_audited_fixture(&orm, SUPERUSER_ID)
            .await
            .unwrap();
        let group = xid(&db, "base", "group_system").await;
        let admin = recruitment_user(&mut tx, "Recruitment administrator", company, group).await;
        let group = xid(&db, "hr", "group_hr_user").await;
        let recruiter = recruitment_user(&mut tx, "Recruiter", company, group).await;
        let job = create(
            &mut tx,
            JOB,
            named("Planner")
                .set_cell("company_id", Cell::Id(company))
                .set_cell("recruiter_id", Cell::Id(recruiter))
                .set_cell("recruitment_open", Cell::Bool(true)),
        )
        .await;
        let published = records(&tx, JOB, job);
        published
            .call::<(), ()>(&mut tx, "action_publish", ())
            .await
            .unwrap();
        let copy = published.copy(&mut tx, None).await.unwrap();
        for (field, original) in [("recruitment_open", true), ("is_published", true)] {
            assert_eq!(
                copy.cell(&mut tx, field).await.unwrap(),
                Cell::Bool(false),
                "{field}"
            );
            assert_eq!(
                published.cell(&mut tx, field).await.unwrap(),
                Cell::Bool(original),
                "{field}"
            );
        }
        tx.commit().await.unwrap();
        drop(tx);
        let mut tx = orm
            .begin(erp_orm::UserId::new(admin).unwrap())
            .await
            .unwrap();
        let spec = erp_orm::Spec::new()
            .field("job_id")
            .field("company_id")
            .field("recruiter_id");
        let values = erp_sdk::ValueMap::from([
            ("job_id".into(), Value::Int(job)),
            ("company_id".into(), Value::False),
            ("recruiter_id".into(), Value::Int(admin)),
        ]);
        let changed = tx
            .env()
            .records(APP)
            .unwrap()
            .onchange(&mut tx, values, vec!["job_id".into()], spec)
            .await
            .unwrap();
        let value = key(&changed, "value");
        assert_eq!(int(key(value, "company_id")), company);
        assert_eq!(int(key(value, "recruiter_id")), recruiter);
        tx.rollback().await.unwrap();
    });
}

/// The person who gets an onboarding task sees it and completes it, and nothing else of it.
#[test]
fn an_assignee_completes_the_own_onboarding_task() {
    run(|| async {
        let (db, orm) = installed("erp-suite-hr:recruitment:v3", "hr_recruitment").await;
        let company = xid(&db, "base", "main_company").await;
        let mut tx = erp_testkit::begin_audited_fixture(&orm, SUPERUSER_ID)
            .await
            .unwrap();
        let group = xid(&db, "base", "group_system").await;
        recruitment_user(&mut tx, "Recruitment administrator", company, group).await;
        let group = xid(&db, "hr", "group_hr_user").await;
        let officer = recruitment_user(&mut tx, "Hiring officer", company, group).await;
        let group = xid(&db, "base", "group_user").await;
        let colleague = recruitment_user(&mut tx, "Colleague", company, group).await;
        let currency = cell(&mut tx, "res.company", company, "currency_id").await;
        let foreign = create(
            &mut tx,
            "res.company",
            named("Another employer").set_cell("currency_id", currency),
        )
        .await;
        let hr = xid(&db, "hr", "group_hr_user").await;
        let outside = recruitment_user(&mut tx, "Other employer", foreign, hr).await;
        let archived = recruitment_user(&mut tx, "Former colleague", company, hr).await;
        records(&tx, "res.users", archived)
            .write(
                &mut tx,
                RawVals::new().set_cell("active", Cell::Bool(false)),
            )
            .await
            .unwrap();
        let job = create(
            &mut tx,
            JOB,
            named("Planner")
                .set_cell("company_id", Cell::Id(company))
                .set_cell("recruitment_open", Cell::Bool(true)),
        )
        .await;
        tx.commit().await.unwrap();
        drop(tx);

        let mut tx = orm
            .begin(erp_orm::UserId::new(officer).unwrap())
            .await
            .unwrap();
        let app = offered(
            &mut tx,
            named("Candidate").set_cell("job_id", Cell::Id(job)),
        )
        .await;
        // Without the role the colleague could not open the application.
        let refused = tx
            .savepoint(async |tx| {
                records(tx, APP, app)
                    .write(
                        tx,
                        RawVals::new().set_cell("interviewer_id", Cell::Id(colleague)),
                    )
                    .await
            })
            .await
            .unwrap_err();
        assert!(refused.message().contains("Interviewer role"), "{refused}");
        stage(&mut tx, app, "action_hire").await.unwrap();
        let task = |name: &str, assignee: i64| {
            named(name)
                .set_cell("applicant_id", Cell::Id(app))
                .set_cell("assignee_id", Cell::Id(assignee))
        };
        let own = create(&mut tx, TASK, task("Prepare a laptop", colleague)).await;
        let other = create(&mut tx, TASK, task("Plan the first week", officer)).await;
        for user in [outside, archived] {
            for (model, record, field) in [(APP, app, "interviewer_id"), (TASK, own, "assignee_id")]
            {
                let refused = tx
                    .savepoint(async |tx| {
                        records(tx, model, record)
                            .write(tx, RawVals::new().set_cell(field, Cell::Id(user)))
                            .await
                    })
                    .await
                    .unwrap_err();
                assert!(
                    refused.kind() == ErrorKind::Access
                        || refused.message().contains("application's company"),
                    "{refused}"
                );
            }
        }
        tx.commit().await.unwrap();
        drop(tx);

        let mut tx = orm
            .begin(erp_orm::UserId::new(colleague).unwrap())
            .await
            .unwrap();
        let visible = tx
            .env()
            .records(TASK)
            .unwrap()
            .search(&mut tx, &erp_sdk::prelude::Domain::TRUE)
            .await
            .unwrap();
        assert_eq!(visible.ids(), vec![own]);
        let mut views = Vec::new();
        for (name, kind) in [
            ("task_list", "list"),
            ("my_task_form", "form"),
            ("task_search", "search"),
        ] {
            let id = xid(&db, "hr_recruitment", name).await;
            views.push(Value::list([Value::Int(id), Value::str(kind)]));
        }
        let described = erp_addon_web::metadata_test_support::test_get_views(
            &tx.env(),
            &mut tx,
            TASK,
            views,
            1024 * 1024,
        )
        .await
        .unwrap();
        assert_eq!(described.views.len(), 3);
        for (id, vals) in [
            (own, named("Something else")),
            (
                own,
                RawVals::new()
                    .set_cell("state", Cell::Str("done".into()))
                    .set_cell("due_date", Cell::Date(date(2027, 1, 1))),
            ),
            (
                other,
                RawVals::new().set_cell("state", Cell::Str("done".into())),
            ),
        ] {
            let error = tx
                .savepoint(async |tx| records(tx, TASK, id).write(tx, vals).await)
                .await
                .unwrap_err();
            assert_eq!(error.kind(), ErrorKind::Access);
        }
        assert!(
            tx.savepoint(async |tx| records(tx, APP, app).read(tx, &["name"]).await)
                .await
                .is_err()
        );
        for _ in 0..2 {
            records(&tx, TASK, own)
                .call::<(), ()>(&mut tx, "action_done", ())
                .await
                .unwrap();
        }
        assert_eq!(
            cell(&mut tx, TASK, own, "state").await,
            Cell::Str("done".into())
        );
        tx.rollback().await.unwrap();
    });
}

pub(super) async fn with_cv_store(orm: &Orm) -> Orm {
    use erp_addon_base::attachments::{StageRequest, Uploader};
    use erp_sdk::blob::{AttachmentLimits, AttachmentRuntime, MemoryStore};
    let registry = orm.registry().clone();
    let store = Arc::new(AttachmentRuntime::single(
        "main",
        Arc::new(MemoryStore::new()),
        AttachmentLimits::default(),
    ));
    let builder = || {
        orm.rebuild(registry.clone())
            .generation_attachment(erp_orm::GenerationAttachment::new(
                registry.clone(),
                orm.env(SUPERUSER_ID, Context::new())
                    .generation_attachment::<erp_views::PublishedViewTypes>()
                    .unwrap(),
            ))
            .generation_attachment(erp_orm::GenerationAttachment::new(
                registry.clone(),
                store.clone(),
            ))
    };
    let upload_orm = builder().build().unwrap();
    let uploader = Arc::new(Uploader::new(&upload_orm));
    let result = builder()
        .generation_attachment(erp_orm::GenerationAttachment::new(
            registry.clone(),
            uploader.clone(),
        ))
        .build()
        .unwrap();
    uploader
        .stage(
            &result.env(SUPERUSER_ID, Context::new()),
            &mut std::io::Cursor::new(b"fixture"),
            StageRequest::named("fixture.txt"),
        )
        .await
        .unwrap();
    result
}

#[test]
fn form_intake_and_assigned_interview_have_distinct_access() {
    run(|| async {
        let (db, orm) = installed("erp-suite-hr:recruitment:v3", "hr_recruitment").await;
        let orm = with_cv_store(&orm).await;
        let company = xid(&db, "base", "main_company").await;
        let mut tx = erp_testkit::begin_audited_fixture(&orm, SUPERUSER_ID)
            .await
            .unwrap();
        let mut users = Vec::new();
        for (login, module, group) in [
            ("Recruitment admin", "base", "group_system"),
            ("Form intake", "hr_recruitment", "group_intake"),
            ("Interviewer", "hr_recruitment", "group_interviewer"),
            ("Hiring officer", "hr", "group_hr_user"),
        ] {
            let group = xid(&db, module, group).await;
            users.push(recruitment_user(&mut tx, login, company, group).await);
        }
        // An interviewer is an ordinary employee, who reads the messages of readable records.
        let employee_group = xid(&db, "base", "group_user").await;
        records(&tx, "res.users", users[2])
            .write(
                &mut tx,
                RawVals::new().set_commands(
                    "group_ids",
                    [Command::Link(RecId::from_real(employee_group).unwrap())],
                ),
            )
            .await
            .unwrap();
        let partner = cell(&mut tx, "res.users", users[2], "partner_id").await;
        let Cell::Id(partner) = partner else {
            panic!("the interviewer has no contact: {partner:?}")
        };
        // Settings administrators inherit the HR manager role. An interviewer
        // must have only the assignment role to exercise its record and field rules.
        let job = create(
            &mut tx,
            JOB,
            named("Intake vacancy")
                .set_cell("company_id", Cell::Id(company))
                .set_cell("recruitment_open", Cell::Bool(true)),
        )
        .await;
        let intake = erp_sdk::UserId::new(users[1]).unwrap();
        let interview = erp_sdk::UserId::new(users[2]).unwrap();
        let officer = erp_sdk::UserId::new(users[3]).unwrap();
        tx.commit().await.unwrap();
        drop(tx);
        let vals = || named("Public candidate").set_cell("job_id", Cell::Id(job));
        let mut tx = orm.begin(intake).await.unwrap();
        assert!(
            tx.env()
                .records(APP)
                .unwrap()
                .create(&mut tx, vec![vals()])
                .await
                .is_err()
        );
        tx.rollback().await.unwrap();
        drop(tx);
        let mut tx = orm.begin(SUPERUSER_ID).await.unwrap();
        records(&tx, JOB, job)
            .call::<(), ()>(&mut tx, "action_publish", ())
            .await
            .unwrap();
        let cv = b"%PDF-1.4\nSynthetic CV\n%%EOF\n";
        let upload = || Cell::Bytes(erp_sdk::prelude::Blob::from(cv.to_vec()));
        let internal = create(
            &mut tx,
            APP,
            vals()
                .set_cell("cv", upload())
                .set_cell("interviewer_id", Cell::Id(users[2])),
        )
        .await;
        let file = records(&tx, APP, internal)
            .related(&mut tx, "cv_attachment_id")
            .await
            .unwrap()
            .int()
            .unwrap();
        assert_eq!(
            erp_sdk::attachments::read(&mut tx, file, 1024)
                .await
                .unwrap(),
            cv
        );
        tx.commit().await.unwrap();
        drop(tx);
        let mut tx = orm.begin(intake).await.unwrap();
        let app = tx.env().records(APP).unwrap();
        assert!(
            app.create(
                &mut tx,
                vec![vals().set_cell("interviewer_id", Cell::Id(users[2]))]
            )
            .await
            .is_err()
        );
        assert!(
            app.create(
                &mut tx,
                vec![vals().set_cell("cv_attachment_id", Cell::Id(file))]
            )
            .await
            .is_err()
        );
        let submitted = create(&mut tx, APP, vals().set_cell("cv", upload())).await;
        assert!(
            records(&tx, APP, submitted)
                .read(&mut tx, &["name"])
                .await
                .is_err()
        );
        tx.commit().await.unwrap();
        drop(tx);
        let mut tx = orm.begin(interview).await.unwrap();
        let assigned = tx
            .env()
            .records(APP)
            .unwrap()
            .search(&mut tx, &erp_sdk::prelude::Domain::TRUE)
            .await
            .unwrap();
        assert_eq!(assigned.ids(), vec![internal]);
        assert!(assigned.read(&mut tx, &["email"]).await.is_err());
        assert!(assigned.read(&mut tx, &["cv_attachment_id"]).await.is_err());
        assert!(
            erp_sdk::attachments::read(&mut tx, file, 1024)
                .await
                .is_err()
        );
        assert!(
            records(&tx, APP, submitted)
                .read(&mut tx, &["name"])
                .await
                .is_err()
        );
        assert!(
            tx.savepoint(async |tx| stage(tx, internal, "action_screen").await)
                .await
                .is_err()
        );
        tx.rollback().await.unwrap();
        drop(tx);

        // What HR writes, plans and attaches on the application is not for the interviewer,
        // except a message addressed to that person.
        let mut tx = orm.begin(officer).await.unwrap();
        let note = post(&mut tx, internal, "Asks for a higher salary.", vec![]).await;
        let invitation = post(&mut tx, internal, "Interview on Monday.", vec![partner]).await;
        let terms = erp_sdk::attachments::store(
            &mut tx,
            APP,
            internal,
            "terms.txt",
            b"Salary offer".to_vec(),
        )
        .await
        .unwrap()
        .id;
        let mut call_back = erp_addon_mail::ScheduleRequest::new();
        call_back.summary = Some("Discuss the salary".into());
        call_back.user_id = Some(users[3]);
        let planned: Option<Records> = records(&tx, APP, internal)
            .call(&mut tx, "activity_schedule", (call_back,))
            .await
            .unwrap();
        let planned = planned.unwrap().int().unwrap();
        assert!(
            on_application(&mut tx, "mail.message", "model", internal)
                .await
                .contains(&note)
        );
        assert!(thread(&mut tx, internal).await.contains("terms.txt"));
        assert_eq!(
            erp_sdk::attachments::read(&mut tx, terms, 1024)
                .await
                .unwrap(),
            b"Salary offer"
        );
        tx.commit().await.unwrap();
        drop(tx);
        let mut tx = orm.begin(interview).await.unwrap();
        assert_eq!(
            on_application(&mut tx, "mail.message", "model", internal).await,
            vec![invitation]
        );
        assert!(
            !on_application(&mut tx, "mail.activity", "res_model", internal)
                .await
                .contains(&planned)
        );
        assert!(
            tx.savepoint(async |tx| erp_sdk::attachments::read(tx, terms, 1024).await)
                .await
                .is_err()
        );
        let shown = thread(&mut tx, internal).await;
        assert!(shown.contains("Interview on Monday."), "{shown}");
        assert!(!shown.contains("terms.txt"), "{shown}");
        assert!(!shown.contains("higher salary"), "{shown}");
        assert!(!shown.contains("Discuss the salary"), "{shown}");
        tx.rollback().await.unwrap();
    });
}

async fn post(tx: &mut Transaction, application: i64, text: &str, to: Vec<i64>) -> i64 {
    let mut request = erp_addon_mail::PostRequest::new(erp_addon_mail::Body::Text(text.into()));
    request.partner_ids = to;
    let posted: erp_addon_mail::Posted = records(tx, APP, application)
        .call(tx, "message_post", (request,))
        .await
        .unwrap();
    posted.message_id
}

/// The records of `model` on the application that the user may read.
async fn on_application(
    tx: &mut Transaction,
    model: &str,
    parent: &str,
    application: i64,
) -> Vec<i64> {
    use erp_sdk::prelude::Domain;
    let domain =
        Domain::field(parent).unwrap().eq(APP) & Domain::field("res_id").unwrap().eq(application);
    let found = tx.env().records(model).unwrap();
    found.search(tx, &domain).await.unwrap().ids()
}

/// What the chatter of the application receives.
async fn thread(tx: &mut Transaction, application: i64) -> String {
    let map = |items: Vec<(&str, Value)>| {
        let items = items.into_iter().map(|(name, value)| (name.into(), value));
        Value::Map(Arc::new(erp_sdk::ValueMap::from_iter(items)))
    };
    let params = map(vec![
        ("model", Value::str(APP)),
        ("id", Value::Int(application)),
        ("attachments", Value::Bool(true)),
    ]);
    let topic = map(vec![("name", Value::str("thread")), ("params", params)]);
    let answer: Value = tx
        .env()
        .records("mail.store")
        .unwrap()
        .call(tx, "store_fetch", (1_u64, Value::list([topic])))
        .await
        .unwrap();
    format!("{answer:?}")
}
