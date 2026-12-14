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
        let (db, orm) = installed("erp-suite-hr:recruitment:v2", "hr_recruitment").await;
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
        let (db, orm) = installed("erp-suite-hr:recruitment:v2", "hr_recruitment").await;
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
        let id = create(
            &mut tx,
            JOB,
            named("Warehouse planner").set_cell("company_id", Cell::Id(company)),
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
        let first = create(&mut tx, APP, vals("First candidate")).await;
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
        assert_eq!(
            employee.cell(&mut tx, "company_id").await.unwrap(),
            Cell::Id(company)
        );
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

async fn with_cv_store(orm: &Orm) -> Orm {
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
        let (db, orm) = installed("erp-suite-hr:recruitment:v2", "hr_recruitment").await;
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
        ] {
            let group = xid(&db, module, group).await;
            users.push(recruitment_user(&mut tx, login, company, group).await);
        }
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
        assert!(stage(&mut tx, internal, "action_screen").await.is_err());
    });
}
