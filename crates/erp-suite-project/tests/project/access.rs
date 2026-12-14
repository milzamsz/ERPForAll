// SPDX-License-Identifier: MIT OR Apache-2.0
//! Access as real users on an installed `project`: a project user creates and edits tasks and
//! creates tags, but neither creates projects or stages nor deletes tasks; a project manager does
//! all three; a project of one company, its tasks and its stages are hidden from a project user of
//! another company, while the shared project and the template stages stay visible. A manager who
//! moves a project to another company moves every task of it, also those hidden from them. A role
//! that creates projects and tasks but edits neither adds a project's first task inline, and a
//! create grant whose domain reads `task_ids` is decided with the project's first tasks in place.

use erp_fields::{Cell, ErrorKind, Value};
use erp_orm::{Command, Orm, RawVals, SUPERUSER_ID, Transaction, UserId};
use erp_sdk::{BeginOptions, Domain, OperationIdentity, Operator};

use crate::support::{
    cell, cloned_installed, create, ids, kickoff_context, load_args, loaded_id, named,
    other_company, policy_orm, projects_named, real, records, rpc_on, run, tasks_with_stage, user,
    xid,
};

/// The seeded rows and users.
struct Seed {
    /// A project of the main company and one without a company.
    own_project: i64,
    shared_project: i64,
    /// One task in each.
    own_task: i64,
    shared_task: i64,
    project_user: i64,
    manager: i64,
    /// A project user of the other company only.
    foreign_user: i64,
}

async fn seed(client: &tokio_postgres::Client, orm: &Orm) -> Seed {
    let company = xid(client, "base", "main_company").await;
    let group_system = xid(client, "base", "group_system").await;
    let group_user = xid(client, "base", "group_user").await;
    let group_project_user = xid(client, "project", "group_project_user").await;
    let group_project_manager = xid(client, "project", "group_project_manager").await;
    let mut tx = erp_testkit::begin_audited_fixture(orm, SUPERUSER_ID)
        .await
        .unwrap();
    let foreign_company = other_company(&mut tx, company, "Other Company").await;
    let own_project = create(
        &mut tx,
        "project.project",
        named("Own Project").set_cell("company_id", Cell::Id(company)),
    )
    .await;
    let shared_project = create(&mut tx, "project.project", named("Shared Project")).await;
    let task = |name: &str, project: i64| named(name).set_cell("project_id", Cell::Id(project));
    let own_task = create(&mut tx, "project.task", task("Own Task", own_project)).await;
    let shared_task = create(&mut tx, "project.task", task("Shared Task", shared_project)).await;
    // The base addon refuses a user table without an administrator, so one comes first.
    let users = tx
        .env()
        .records("res.users")
        .unwrap()
        .create(
            &mut tx,
            vec![
                user("project-admin", company, &[group_system, group_user]),
                user("project-user", company, &[group_user, group_project_user]),
                user(
                    "project-manager",
                    company,
                    &[group_user, group_project_manager],
                ),
                user(
                    "project-foreign-user",
                    foreign_company,
                    &[group_user, group_project_user],
                ),
            ],
        )
        .await
        .unwrap()
        .ids();
    tx.commit().await.unwrap();
    Seed {
        own_project,
        shared_project,
        own_task,
        shared_task,
        project_user: users[1],
        manager: users[2],
        foreign_user: users[3],
    }
}

/// A transaction of `uid` with an operation identity, as a served call has one: deleting a
/// record with a chatter is an eventful mutation.
async fn begin(orm: &Orm, uid: i64) -> Transaction {
    orm.begin_opts(
        BeginOptions::new(UserId::new(uid).unwrap())
            .operation_identity(OperationIdentity::generate().unwrap()),
    )
    .await
    .unwrap()
}

/// `outcome` is an access refusal; `what` names the attempt.
fn refused<T: std::fmt::Debug>(outcome: erp_fields::Result<T>, what: &str) {
    match outcome {
        Err(err) => assert_eq!(err.kind(), ErrorKind::Access, "{what}: {err}"),
        Ok(value) => panic!("{what} was allowed: {value:?}"),
    }
}

async fn search(tx: &mut Transaction, model: &str, among: &[i64]) -> Vec<i64> {
    let mut found = tx
        .env()
        .records(model)
        .unwrap()
        .search(
            tx,
            &Domain::condition("id", Operator::In, among.to_vec()).unwrap(),
        )
        .await
        .unwrap_or_else(|e| panic!("searching {model}: {e}"))
        .ids();
    found.sort_unstable();
    found
}

/// The stages of `project`, or the templates for `None`.
async fn stage_ids(client: &tokio_postgres::Client, project: Option<i64>) -> Vec<i64> {
    client
        .query(
            "SELECT id::int8 FROM project_task_type WHERE project_id IS NOT DISTINCT FROM $1::int8 \
             ORDER BY id",
            &[&project],
        )
        .await
        .unwrap()
        .iter()
        .map(|row| row.get(0))
        .collect()
}

#[test]
fn follower_projects_follow_the_current_partner_without_opening_other_threads() {
    run(|| async {
        let (db, installed) = cloned_installed().await;
        let client = db.client().await.unwrap();
        let seed = seed(&client, &installed).await;
        let mut setup = installed.begin(SUPERUSER_ID).await.unwrap();
        let project = seed.own_project;
        let task = seed.own_task;
        let member = create(&mut setup, "res.partner", named("Invited worker")).await;
        let foreign = create(&mut setup, "res.partner", named("Other employer's worker")).await;
        for (uid, partner) in [(seed.project_user, member), (seed.foreign_user, foreign)] {
            records(&setup, "res.users", uid)
                .write(
                    &mut setup,
                    RawVals::new().set_cell("partner_id", Cell::Id(partner)),
                )
                .await
                .unwrap();
        }
        records(&setup, "project.project", project)
            .write(
                &mut setup,
                RawVals::new().set_cell("privacy_visibility", Cell::Str("followers".into())),
            )
            .await
            .unwrap();
        let milestone = create(
            &mut setup,
            "project.milestone",
            named("Private milestone").set_cell("project_id", Cell::Id(project)),
        )
        .await;
        let update = create(
            &mut setup,
            "project.update",
            named("Private update").set_cell("project_id", Cell::Id(project)),
        )
        .await;
        let follower = |model: &str, record, partner| {
            RawVals::new()
                .set_cell("res_model", Cell::Str(model.into()))
                .set_cell("res_id", Cell::Id(record))
                .set_cell("partner_id", Cell::Id(partner))
        };
        // A different thread can have the very same numeric id.
        create(
            &mut setup,
            "mail.followers",
            follower("res.partner", project, member),
        )
        .await;
        create(
            &mut setup,
            "mail.followers",
            follower("project.project", project, foreign),
        )
        .await;
        setup.commit().await.unwrap();
        drop(setup);
        let stages = stage_ids(&client, Some(project)).await;
        drop(client);
        assert!(!stages.is_empty());
        let children = [
            ("project.project", project),
            ("project.task", task),
            ("project.task.type", stages[0]),
            ("project.milestone", milestone),
            ("project.update", update),
        ];
        let orm = policy_orm(&db, &installed).await;
        for (uid, allowed) in [
            (seed.project_user, false),
            (seed.foreign_user, false),
            (seed.manager, true),
        ] {
            let mut tx = begin(&orm, uid).await;
            for (model, id) in children {
                assert_eq!(
                    search(&mut tx, model, &[id]).await.contains(&id),
                    allowed,
                    "{model}"
                );
                let read = records(&tx, model, id).read(&mut tx, &["name"]).await;
                if allowed {
                    read.unwrap();
                } else {
                    refused(read, model);
                }
            }
        }
        let mut setup = installed.begin(SUPERUSER_ID).await.unwrap();
        let tf = create(
            &mut setup,
            "mail.followers",
            follower("project.task", task, member),
        )
        .await;
        setup.commit().await.unwrap();
        drop(setup);
        let mut tx = begin(&orm, seed.project_user).await;
        assert_eq!(search(&mut tx, "project.task", &[task]).await, [task]);
        assert!(
            search(&mut tx, "project.project", &[project])
                .await
                .is_empty()
        );
        tx.rollback().await.unwrap();
        drop(tx);
        let mut setup = installed.begin(SUPERUSER_ID).await.unwrap();
        records(&setup, "mail.followers", tf)
            .unlink(&mut setup)
            .await
            .unwrap();
        records(&setup, "project.task", task)
            .write(
                &mut setup,
                RawVals::new().set_commands("user_ids", [Command::link(real(seed.project_user))]),
            )
            .await
            .unwrap();
        setup.commit().await.unwrap();
        drop(setup);
        let mut tx = begin(&orm, seed.project_user).await;
        assert_eq!(search(&mut tx, "project.task", &[task]).await, [task]);
        assert!(
            search(&mut tx, "project.project", &[project])
                .await
                .is_empty()
        );
        tx.rollback().await.unwrap();
        drop(tx);
        let mut setup = installed.begin(SUPERUSER_ID).await.unwrap();
        let pf = create(
            &mut setup,
            "mail.followers",
            follower("project.project", project, member),
        )
        .await;
        setup.commit().await.unwrap();
        drop(setup);
        let mut tx = begin(&orm, seed.project_user).await;
        for (model, id) in children {
            assert_eq!(search(&mut tx, model, &[id]).await, [id], "{model}");
        }
        refused(
            records(&tx, "project.project", project)
                .write(
                    &mut tx,
                    RawVals::new().set_cell("privacy_visibility", Cell::Str("company".into())),
                )
                .await,
            "changing project visibility",
        );
        tx.rollback().await.unwrap();
        drop(tx);
        let mut setup = installed.begin(SUPERUSER_ID).await.unwrap();
        records(&setup, "mail.followers", pf)
            .unlink(&mut setup)
            .await
            .unwrap();
        setup.commit().await.unwrap();
        drop(setup);
        let mut tx = begin(&orm, seed.project_user).await;
        assert!(
            search(&mut tx, "project.milestone", &[milestone])
                .await
                .is_empty()
        );
        assert_eq!(search(&mut tx, "project.task", &[task]).await, [task]);
    });
}

#[test]
fn a_project_user_works_on_tasks_and_a_manager_configures_projects() {
    run(|| async {
        let (db, installed) = cloned_installed().await;
        let client = db.client().await.unwrap();
        let seed = seed(&client, &installed).await;
        let orm = policy_orm(&db, &installed).await;

        // The project user creates and edits a task, creates a tag and edits a project.
        let mut tx = begin(&orm, seed.project_user).await;
        let task = create(
            &mut tx,
            "project.task",
            named("Written by a user").set_cell("project_id", Cell::Id(seed.own_project)),
        )
        .await;
        records(&tx, "project.task", task)
            .write(&mut tx, named("Renamed by a user"))
            .await
            .unwrap();
        records(&tx, "project.task", seed.shared_task)
            .write(
                &mut tx,
                RawVals::new().set_cell("priority", Cell::Str("1".into())),
            )
            .await
            .unwrap();
        create(&mut tx, "project.tags", named("Created by a user")).await;
        records(&tx, "project.project", seed.own_project)
            .write(&mut tx, named("Own Project (renamed)"))
            .await
            .unwrap();
        tx.commit().await.unwrap();
        drop(tx);

        // ... but creates no project and no stage, and deletes no task.
        let mut tx = begin(&orm, seed.project_user).await;
        let outcome = tx
            .env()
            .records("project.project")
            .unwrap()
            .create(&mut tx, vec![named("Refused Project")])
            .await;
        refused(outcome, "a project user creating a project");
        tx.rollback().await.unwrap();
        drop(tx);
        let mut tx = begin(&orm, seed.project_user).await;
        let outcome = tx
            .env()
            .records("project.task.type")
            .unwrap()
            .create(
                &mut tx,
                vec![named("Refused Stage").set_cell("project_id", Cell::Id(seed.own_project))],
            )
            .await;
        refused(outcome, "a project user creating a stage");
        tx.rollback().await.unwrap();
        drop(tx);
        let mut tx = begin(&orm, seed.project_user).await;
        let outcome = records(&tx, "project.task", task).unlink(&mut tx).await;
        refused(outcome, "a project user deleting a task");
        tx.rollback().await.unwrap();
        drop(tx);

        // The manager does all three; the new project gets its own four stages.
        let mut tx = begin(&orm, seed.manager).await;
        let project = create(&mut tx, "project.project", named("Manager Project")).await;
        let stages = ids(&cell(&mut tx, "project.project", project, "type_ids").await);
        assert_eq!(stages.len(), 4, "a manager's new project has four stages");
        create(
            &mut tx,
            "project.task.type",
            named("Review").set_cell("project_id", Cell::Id(seed.own_project)),
        )
        .await;
        records(&tx, "project.task", task)
            .unlink(&mut tx)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        drop(tx);
        let left: i64 = client
            .query_one(
                "SELECT count(*) FROM project_task WHERE id = $1::int8",
                &[&task],
            )
            .await
            .unwrap()
            .get(0);
        assert_eq!(left, 0, "the manager deleted the task");

        drop(orm);
        drop(installed);
        drop(client);
        db.cleanup().await.unwrap();
    });
}

#[test]
fn a_user_of_another_company_does_not_reach_the_project_its_tasks_or_stages() {
    run(|| async {
        let (db, installed) = cloned_installed().await;
        let client = db.client().await.unwrap();
        let seed = seed(&client, &installed).await;
        let orm = policy_orm(&db, &installed).await;
        let templates = stage_ids(&client, None).await;
        let own_stages = stage_ids(&client, Some(seed.own_project)).await;
        let shared_stages = stage_ids(&client, Some(seed.shared_project)).await;
        assert_eq!(templates.len(), 4);
        assert_eq!(own_stages.len(), 4);
        assert_eq!(shared_stages.len(), 4);
        let all_stages: Vec<i64> = templates
            .iter()
            .chain(&own_stages)
            .chain(&shared_stages)
            .copied()
            .collect();

        // The user of the main company reaches both projects, both tasks and every stage.
        let mut tx = begin(&orm, seed.project_user).await;
        let projects = [seed.own_project, seed.shared_project];
        let tasks = [seed.own_task, seed.shared_task];
        let mut every_project = projects.to_vec();
        every_project.sort_unstable();
        let mut every_task = tasks.to_vec();
        every_task.sort_unstable();
        let mut every_stage = all_stages.clone();
        every_stage.sort_unstable();
        assert_eq!(
            search(&mut tx, "project.project", &projects).await,
            every_project
        );
        assert_eq!(search(&mut tx, "project.task", &tasks).await, every_task);
        assert_eq!(
            search(&mut tx, "project.task.type", &all_stages).await,
            every_stage
        );
        tx.rollback().await.unwrap();
        drop(tx);

        // The user of the other company reaches the shared project, its task, its stages and the
        // templates only.
        let mut tx = begin(&orm, seed.foreign_user).await;
        assert_eq!(
            search(&mut tx, "project.project", &projects).await,
            [seed.shared_project]
        );
        assert_eq!(
            search(&mut tx, "project.task", &tasks).await,
            [seed.shared_task]
        );
        let mut visible: Vec<i64> = templates.iter().chain(&shared_stages).copied().collect();
        visible.sort_unstable();
        assert_eq!(
            search(&mut tx, "project.task.type", &all_stages).await,
            visible,
            "the stages of a hidden project are hidden too"
        );
        tx.rollback().await.unwrap();
        drop(tx);

        // Reading the hidden project or its task by id is refused, not answered empty.
        for (model, id) in [
            ("project.project", seed.own_project),
            ("project.task", seed.own_task),
        ] {
            let mut tx = begin(&orm, seed.foreign_user).await;
            let outcome = records(&tx, model, id).read(&mut tx, &["name"]).await;
            refused(
                outcome,
                &format!("a user of another company reading {model} {id}"),
            );
            tx.rollback().await.unwrap();
        }

        drop(orm);
        drop(installed);
        drop(client);
        db.cleanup().await.unwrap();
    });
}

/// Try `work` as `uid` in its own transaction, rolled back; returns the outcome.
async fn attempt<T, F>(orm: &Orm, uid: i64, work: F) -> erp_fields::Result<T>
where
    F: AsyncFnOnce(&mut Transaction) -> erp_fields::Result<T>,
{
    let mut tx = begin(orm, uid).await;
    let outcome = match work(&mut tx).await {
        Ok(value) => tx.flush().await.map(|()| value),
        Err(err) => Err(err),
    };
    tx.rollback().await.unwrap();
    outcome
}

#[test]
fn a_project_user_configures_nothing_through_another_door() {
    run(|| async {
        let (db, installed) = cloned_installed().await;
        let client = db.client().await.unwrap();
        let seed = seed(&client, &installed).await;
        let stages = stage_ids(&client, Some(seed.own_project)).await;
        let foreign_company: i64 = client
            .query_one(
                "SELECT id::int8 FROM res_company WHERE name = 'Other Company'",
                &[],
            )
            .await
            .unwrap()
            .get(0);
        let mut tx = installed.begin(SUPERUSER_ID).await.unwrap();
        let tag = create(&mut tx, "project.tags", named("Managed Tag")).await;
        tx.commit().await.unwrap();
        drop(tx);
        let orm = policy_orm(&db, &installed).await;
        let user = seed.project_user;
        let project = seed.own_project;

        // stages through the project's Stages page: create, update, delete
        let stage = erp_fields::RecId::from_real(stages[0]).unwrap();
        for (what, command) in [
            (
                "creating a stage through type_ids",
                Command::create(named("Sneaky Stage")),
            ),
            (
                "renaming a stage through type_ids",
                Command::Update(stage, named("Renamed Stage")),
            ),
            ("deleting a stage through type_ids", Command::Delete(stage)),
        ] {
            let outcome = attempt(&orm, user, async |tx: &mut Transaction| {
                records(tx, "project.project", project)
                    .write(tx, RawVals::new().set_commands("type_ids", [command]))
                    .await
            })
            .await;
            refused(outcome, what);
        }
        // stages directly
        let outcome = attempt(&orm, user, async |tx: &mut Transaction| {
            records(tx, "project.task.type", stages[0])
                .write(tx, named("Renamed Stage"))
                .await
        })
        .await;
        refused(outcome, "a project user renaming a stage");
        let outcome = attempt(&orm, user, async |tx: &mut Transaction| {
            records(tx, "project.task.type", stages[3]).unlink(tx).await
        })
        .await;
        refused(outcome, "a project user deleting a stage");
        // tags: created, never changed
        let outcome = attempt(&orm, user, async |tx: &mut Transaction| {
            records(tx, "project.tags", tag)
                .write(tx, named("Renamed Tag"))
                .await
        })
        .await;
        refused(outcome, "a project user renaming a tag");
        // projects: updated, never deleted nor moved to a company the user is not in
        let outcome = attempt(&orm, user, async |tx: &mut Transaction| {
            records(tx, "project.project", seed.shared_project)
                .unlink(tx)
                .await
        })
        .await;
        refused(outcome, "a project user deleting a project");
        let outcome = attempt(&orm, user, async |tx: &mut Transaction| {
            records(tx, "project.project", project)
                .write(
                    tx,
                    RawVals::new().set_cell("company_id", Cell::Id(foreign_company)),
                )
                .await
        })
        .await;
        assert!(
            outcome.is_err(),
            "a project user moving a project to a company outside theirs was allowed"
        );

        // nothing changed
        assert_eq!(stage_ids(&client, Some(project)).await, stages);
        let names: Vec<String> = client
            .query(
                "SELECT name::text FROM project_task_type WHERE id = ANY($1::int8[]) ORDER BY id",
                &[&stages],
            )
            .await
            .unwrap()
            .iter()
            .map(|row| row.get(0))
            .collect();
        assert!(
            !names.iter().any(|name| name.contains("Renamed")),
            "{names:?}"
        );
        let company: Option<i64> = client
            .query_one(
                "SELECT company_id::int8 FROM project_project WHERE id = $1::int8",
                &[&project],
            )
            .await
            .unwrap()
            .get(0);
        assert_ne!(company, Some(foreign_company));

        drop(orm);
        drop(installed);
        drop(client);
        db.cleanup().await.unwrap();
    });
}

#[test]
fn tasks_stay_in_their_company() {
    run(|| async {
        let (db, installed) = cloned_installed().await;
        let client = db.client().await.unwrap();
        let seed = seed(&client, &installed).await;
        let company = xid(&client, "base", "main_company").await;
        let own_stages = stage_ids(&client, Some(seed.own_project)).await;
        let orm = policy_orm(&db, &installed).await;

        // a task without a project, created in the main company, belongs to it
        let mut tx = begin(&orm, seed.project_user).await;
        let loose = create(&mut tx, "project.task", named("Loose Task")).await;
        assert_eq!(
            cell(&mut tx, "project.task", loose, "company_id").await,
            Cell::Id(company)
        );
        tx.commit().await.unwrap();
        drop(tx);

        // ... and is hidden from the user of the other company
        let mut tx = begin(&orm, seed.foreign_user).await;
        assert!(
            search(&mut tx, "project.task", &[loose]).await.is_empty(),
            "a project-less task of the main company is hidden from the other company"
        );
        tx.rollback().await.unwrap();
        drop(tx);
        let outcome = attempt(&orm, seed.foreign_user, async |tx: &mut Transaction| {
            records(tx, "project.task", loose)
                .write(tx, named("Taken over"))
                .await
        })
        .await;
        refused(
            outcome,
            "a user of another company writing a project-less task",
        );

        // the other company's user creates no task in a hidden project
        let outcome = attempt(&orm, seed.foreign_user, async |tx: &mut Transaction| {
            tx.env()
                .records("project.task")?
                .create(
                    tx,
                    vec![named("Smuggled").set_cell("project_id", Cell::Id(seed.own_project))],
                )
                .await
        })
        .await;
        assert!(
            outcome.is_err(),
            "a task in a hidden project was created: {outcome:?}"
        );
        // ... and moves no task into a hidden project or its stage
        for vals in [
            RawVals::new().set_cell("stage_id", Cell::Id(own_stages[1])),
            RawVals::new()
                .set_cell("project_id", Cell::Id(seed.own_project))
                .set_cell("stage_id", Cell::Id(own_stages[1])),
            RawVals::new().set_cell("project_id", Cell::Id(seed.own_project)),
        ] {
            let outcome = attempt(&orm, seed.foreign_user, async |tx: &mut Transaction| {
                records(tx, "project.task", seed.shared_task)
                    .write(tx, vals.clone())
                    .await
            })
            .await;
            assert!(
                outcome.is_err(),
                "the shared task moved into a hidden project with {vals:?}"
            );
        }
        let row = client
            .query_one(
                "SELECT project_id::int8, stage_id::int8 FROM project_task WHERE id = $1::int8",
                &[&seed.shared_task],
            )
            .await
            .unwrap();
        assert_eq!(row.get::<_, Option<i64>>(0), Some(seed.shared_project));
        assert!(
            !own_stages.contains(&row.get::<_, i64>(1)),
            "the shared task stays in its own stages"
        );

        drop(orm);
        drop(installed);
        drop(client);
        db.cleanup().await.unwrap();
    });
}

#[test]
fn the_tasks_of_an_archived_project_keep_their_stage() {
    run(|| async {
        let (db, installed) = cloned_installed().await;
        let client = db.client().await.unwrap();
        let seed = seed(&client, &installed).await;
        let own_stages = stage_ids(&client, Some(seed.own_project)).await;
        let orm = policy_orm(&db, &installed).await;

        let mut tx = begin(&orm, seed.manager).await;
        records(&tx, "project.project", seed.own_project)
            .write(
                &mut tx,
                RawVals::new().set_cell("active", Cell::Bool(false)),
            )
            .await
            .unwrap();
        tx.commit().await.unwrap();
        drop(tx);

        let mut tx = begin(&orm, seed.project_user).await;
        let task = records(&tx, "project.task", seed.own_task);
        let stage = task.related(&mut tx, "stage_id").await.unwrap();
        assert_eq!(stage.ids(), [own_stages[0]]);
        assert_eq!(
            stage.cell(&mut tx, "name").await.unwrap(),
            Cell::Str("New".into()),
            "the stage of an archived project's task is readable"
        );
        assert_eq!(
            search(&mut tx, "project.task.type", &own_stages).await,
            own_stages,
            "the stages of an archived project stay readable"
        );
        // and the task still moves between them
        task.write(
            &mut tx,
            RawVals::new().set_cell("stage_id", Cell::Id(own_stages[1])),
        )
        .await
        .unwrap();
        tx.rollback().await.unwrap();
        drop(tx);

        drop(orm);
        drop(installed);
        drop(client);
        db.cleanup().await.unwrap();
    });
}

/// A manager moves a project to another company: every task of the project follows it, also the
/// tasks a record rule hides from that manager and the archived ones.
#[test]
fn a_project_move_takes_the_tasks_its_manager_cannot_see() {
    run(|| async {
        let (db, installed) = cloned_installed().await;
        let client = db.client().await.unwrap();
        let seed = seed(&client, &installed).await;
        let company = xid(&client, "base", "main_company").await;
        let foreign_company: i64 = client
            .query_one(
                "SELECT id::int8 FROM res_company WHERE name = 'Other Company'",
                &[],
            )
            .await
            .unwrap()
            .get(0);
        let task_model = xid(&client, "project", "model_project_task").await;

        // As the superuser: the manager works in both companies; the project of the main
        // company gets a plain, a hidden, an archived and a hidden archived task; a restriction
        // row hides the two hidden ones from everyone but the superuser.
        let mut tx = erp_testkit::begin_audited_fixture(&installed, SUPERUSER_ID)
            .await
            .unwrap();
        records(&tx, "res.users", seed.manager)
            .write(
                &mut tx,
                RawVals::new().set_commands(
                    "company_ids",
                    [Command::Set(vec![real(company), real(foreign_company)])],
                ),
            )
            .await
            .unwrap();
        let task = |name: &str| named(name).set_cell("project_id", Cell::Id(seed.own_project));
        let plain = create(&mut tx, "project.task", task("Plain Task")).await;
        let hidden = create(&mut tx, "project.task", task("Hidden Task")).await;
        let archived = create(&mut tx, "project.task", task("Archived Task")).await;
        let hidden_archived = create(&mut tx, "project.task", task("Hidden Archived Task")).await;
        tx.env()
            .records("project.task")
            .unwrap()
            .browse([archived, hidden_archived])
            .unwrap()
            .write(
                &mut tx,
                RawVals::new().set_cell("active", Cell::Bool(false)),
            )
            .await
            .unwrap();
        tx.env()
            .records("ir.access")
            .unwrap()
            .create(
                &mut tx,
                vec![
                    RawVals::new()
                        .set_cell("name", Cell::Str("Hide two project tasks".into()))
                        .set_cell("model_id", Cell::Id(task_model))
                        .set_cell("operation", Cell::Str("r".into()))
                        .set_cell(
                            "domain",
                            Cell::Str(
                                format!("[('id', 'not in', [{hidden}, {hidden_archived}])]").into(),
                            ),
                        ),
                ],
            )
            .await
            .unwrap();
        tx.commit().await.unwrap();
        drop(tx);
        let orm = policy_orm(&db, &installed).await;
        let tasks = [seed.own_task, plain, hidden, archived, hidden_archived];
        let both = Value::list([Value::Int(company), Value::Int(foreign_company)]);

        // The manager sees the plain and archived tasks, not the hidden ones.
        let mut tx = begin(&orm, seed.manager).await;
        let mut found = tx
            .env()
            .with_context([
                ("allowed_company_ids", both.clone()),
                ("active_test", Value::Bool(false)),
            ])
            .records("project.task")
            .unwrap()
            .search(
                &mut tx,
                &Domain::condition("id", Operator::In, tasks.to_vec()).unwrap(),
            )
            .await
            .unwrap()
            .ids();
        found.sort_unstable();
        let mut visible = vec![seed.own_task, plain, archived];
        visible.sort_unstable();
        assert_eq!(found, visible, "the manager misses the hidden tasks");
        tx.rollback().await.unwrap();
        drop(tx);

        // The manager moves the project to the other company.
        let mut tx = begin(&orm, seed.manager).await;
        tx.env()
            .with_context([("allowed_company_ids", both)])
            .records("project.project")
            .unwrap()
            .browse([seed.own_project])
            .unwrap()
            .write(
                &mut tx,
                RawVals::new().set_cell("company_id", Cell::Id(foreign_company)),
            )
            .await
            .unwrap_or_else(|e| panic!("the manager moving the project: {e}"));
        tx.commit().await.unwrap();
        drop(tx);

        // Every task of the project, hidden or archived, is in the new company.
        let companies: Vec<(String, Option<i64>)> = client
            .query(
                "SELECT name::text, company_id::int8 FROM project_task \
                 WHERE id = ANY($1::int8[]) ORDER BY id",
                &[&tasks.to_vec()],
            )
            .await
            .unwrap()
            .iter()
            .map(|row| (row.get(0), row.get(1)))
            .collect();
        assert_eq!(companies.len(), tasks.len());
        assert!(
            companies
                .iter()
                .all(|(_, task_company)| *task_company == Some(foreign_company)),
            "every task follows its project to the other company: {companies:?}"
        );
        let project_company: Option<i64> = client
            .query_one(
                "SELECT company_id::int8 FROM project_project WHERE id = $1::int8",
                &[&seed.own_project],
            )
            .await
            .unwrap()
            .get(0);
        assert_eq!(project_company, Some(foreign_company));

        drop(orm);
        drop(installed);
        drop(client);
        db.cleanup().await.unwrap();
    });
}

/// A role with read and create rights on projects, stages and tasks, and no update right: it
/// creates a project and then a task in it, and the same first task given inline, imported or
/// from a `default_task_ids` context needs no update right on the new project. Linking an
/// existing task needs the update right on that task, and only that: a role that may update
/// tasks but not projects links one inline.
#[test]
fn a_role_that_creates_projects_but_cannot_edit_them_adds_the_first_task_inline() {
    run(|| async {
        let (db, installed) = cloned_installed().await;
        let client = db.client().await.unwrap();
        let seed = seed(&client, &installed).await;
        let company = xid(&client, "base", "main_company").await;
        let group_user = xid(&client, "base", "group_user").await;
        let mut tx = erp_testkit::begin_audited_fixture(&installed, SUPERUSER_ID)
            .await
            .unwrap();
        let creators = create(&mut tx, "res.groups", named("Project Creators")).await;
        // a second role that also updates tasks, never projects
        let linkers = create(&mut tx, "res.groups", named("Project Linkers")).await;
        let mut rows = Vec::new();
        for (group, label, model, operation) in [
            (creators, "creators", "model_project_project", "cr"),
            (creators, "creators", "model_project_task_type", "cr"),
            (creators, "creators", "model_project_task", "cr"),
            (linkers, "linkers", "model_project_project", "cr"),
            (linkers, "linkers", "model_project_task_type", "cr"),
            (linkers, "linkers", "model_project_task", "cru"),
        ] {
            rows.push(
                RawVals::new()
                    .set_cell("name", Cell::Str(format!("Project {label} {model}").into()))
                    .set_cell("model_id", Cell::Id(xid(&client, "project", model).await))
                    .set_cell("group_id", Cell::Id(group))
                    .set_cell("operation", Cell::Str(operation.into())),
            );
        }
        tx.env()
            .records("ir.access")
            .unwrap()
            .create(&mut tx, rows)
            .await
            .unwrap();
        let creator = create(
            &mut tx,
            "res.users",
            user("project-creator", company, &[group_user, creators]),
        )
        .await;
        let linker = create(
            &mut tx,
            "res.users",
            user("project-linker", company, &[group_user, linkers]),
        )
        .await;
        let linkable = create(
            &mut tx,
            "project.task",
            named("Linkable").set_cell("project_id", Cell::Id(seed.shared_project)),
        )
        .await;
        tx.commit().await.unwrap();
        drop(tx);
        let orm = policy_orm(&db, &installed).await;
        let in_new = |name: &str, project: i64| {
            vec![(name.to_owned(), Some("New".to_owned()), Some(project), true)]
        };

        // control: the role creates a project, then a task in it
        let mut tx = begin(&orm, creator).await;
        let separate = create(&mut tx, "project.project", named("Separate")).await;
        create(
            &mut tx,
            "project.task",
            named("Separate Task").set_cell("project_id", Cell::Id(separate)),
        )
        .await;
        tx.commit().await.unwrap();
        drop(tx);
        assert_eq!(
            tasks_with_stage(&client, separate).await,
            in_new("Separate Task", separate)
        );

        // control: ... and may not edit the project afterwards
        let mut tx = begin(&orm, creator).await;
        let outcome = records(&tx, "project.project", separate)
            .write(&mut tx, named("Separate (renamed)"))
            .await;
        refused(outcome, "a project creator renaming a project");
        tx.rollback().await.unwrap();
        drop(tx);
        assert_eq!(projects_named(&client, "Separate").await, [separate]);

        // the first task given with the project
        let mut tx = begin(&orm, creator).await;
        let inline = tx
            .env()
            .records("project.project")
            .unwrap()
            .create(
                &mut tx,
                vec![
                    named("Inline")
                        .set_commands("task_ids", [Command::create(named("Inline First"))]),
                ],
            )
            .await
            .unwrap_or_else(|e| panic!("a project creator adding the first task inline: {e}"))
            .ids()[0];
        tx.commit().await.unwrap();
        drop(tx);
        assert_eq!(
            tasks_with_stage(&client, inline).await,
            in_new("Inline First", inline)
        );

        // the same, imported
        let mut tx = begin(&orm, creator).await;
        let set = tx.env().records("project.project").unwrap();
        let answer = rpc_on(
            &mut tx,
            set,
            "load",
            load_args(
                &["name", "task_ids/name"],
                &[&["Imported", "Imported First"]],
            ),
        )
        .await
        .unwrap_or_else(|e| panic!("a project creator importing a project and its task: {e}"));
        let imported = loaded_id(&answer);
        tx.commit().await.unwrap();
        drop(tx);
        assert_eq!(
            tasks_with_stage(&client, imported).await,
            in_new("Imported First", imported)
        );

        // the same, from a default_task_ids context
        let mut tx = begin(&orm, creator).await;
        let defaulted = tx
            .env()
            .records("project.project")
            .unwrap()
            .with_context([kickoff_context()])
            .create(&mut tx, vec![named("Defaulted")])
            .await
            .unwrap_or_else(|e| panic!("a project creator with a default first task: {e}"))
            .ids()[0];
        tx.commit().await.unwrap();
        drop(tx);
        assert_eq!(
            tasks_with_stage(&client, defaulted).await,
            in_new("Kickoff", defaulted)
        );

        // linking an existing task writes that task: refused without the update right on tasks,
        // and the project is not created
        let mut tx = begin(&orm, creator).await;
        let outcome = tx
            .env()
            .records("project.project")
            .unwrap()
            .create(
                &mut tx,
                vec![
                    named("Linking")
                        .set_commands("task_ids", [Command::link(real(seed.shared_task))]),
                ],
            )
            .await;
        // the refusal is the task's update right, not the project's
        let error = outcome.expect_err("a project creator linking an existing task was allowed");
        assert_eq!(error.kind(), ErrorKind::Access, "{error}");
        assert!(
            error.message().contains("(project.task)") && error.message().contains("modify"),
            "the refusal names the update of project.task: {error}"
        );
        tx.rollback().await.unwrap();
        drop(tx);
        assert_eq!(projects_named(&client, "Linking").await, Vec::<i64>::new());
        let owner: Option<i64> = client
            .query_one(
                "SELECT project_id::int8 FROM project_task WHERE id = $1::int8",
                &[&seed.shared_task],
            )
            .await
            .unwrap()
            .get(0);
        assert_eq!(
            owner,
            Some(seed.shared_project),
            "the task keeps its project"
        );

        // a role that updates tasks but not projects links an existing task inline
        let mut tx = begin(&orm, linker).await;
        let outcome = records(&tx, "project.project", seed.shared_project)
            .write(&mut tx, named("Shared Project (renamed)"))
            .await;
        refused(outcome, "a project linker renaming a project");
        tx.rollback().await.unwrap();
        drop(tx);
        let mut tx = begin(&orm, linker).await;
        let linked = tx
            .env()
            .records("project.project")
            .unwrap()
            .create(
                &mut tx,
                vec![named("Linked").set_commands("task_ids", [Command::link(real(linkable))])],
            )
            .await
            .unwrap_or_else(|e| panic!("a project linker linking an existing task inline: {e}"))
            .ids()[0];
        tx.commit().await.unwrap();
        drop(tx);
        assert_eq!(
            tasks_with_stage(&client, linked).await,
            in_new("Linkable", linked)
        );
        assert_eq!(
            projects_named(&client, "Shared Project").await,
            [seed.shared_project]
        );

        drop(orm);
        drop(installed);
        drop(client);
        db.cleanup().await.unwrap();
    });
}

/// Create projects from `vals_list` as `uid`, under `context` when given: committed on success,
/// rolled back after a refusal.
async fn create_projects(
    orm: &Orm,
    uid: i64,
    context: Option<(&'static str, Value)>,
    vals_list: Vec<RawVals>,
) -> erp_fields::Result<Vec<i64>> {
    let mut tx = begin(orm, uid).await;
    let mut set = tx.env().records("project.project").unwrap();
    if let Some(context) = context {
        set = set.with_context([context]);
    }
    let outcome = match set.create(&mut tx, vals_list).await {
        Ok(created) => tx.flush().await.map(|()| created.ids()),
        Err(err) => Err(err),
    };
    match outcome {
        Ok(ids) => {
            tx.commit().await.unwrap();
            Ok(ids)
        }
        Err(err) => {
            tx.rollback().await.unwrap();
            Err(err)
        }
    }
}

/// A create refusal of `project.project` (not of a stage or a task); `what` names the attempt.
fn project_create_refused(outcome: erp_fields::Result<Vec<i64>>, what: &str) {
    let error = outcome.expect_err(what);
    assert_eq!(error.kind(), ErrorKind::Access, "{what}: {error}");
    assert!(
        error.message().contains("(project.project)"),
        "{what}: the refusal names project.project: {error}"
    );
}

#[test]
fn a_create_grant_that_needs_a_kickoff_task_is_decided_with_the_first_tasks() {
    run(|| async {
        let (db, installed) = cloned_installed().await;
        let client = db.client().await.unwrap();
        seed(&client, &installed).await;
        let company = xid(&client, "base", "main_company").await;
        let group_user = xid(&client, "base", "group_user").await;
        let mut tx = erp_testkit::begin_audited_fixture(&installed, SUPERUSER_ID)
            .await
            .unwrap();
        let group = create(&mut tx, "res.groups", named("Kickoff Creators")).await;
        let mut rows = Vec::new();
        for (label, model, operation, domain) in [
            ("read", "model_project_project", "r", None),
            (
                "create",
                "model_project_project",
                "c",
                Some("[('task_ids.name', '=', 'Kickoff')]"),
            ),
            ("stages", "model_project_task_type", "cr", None),
            ("tasks", "model_project_task", "cr", None),
        ] {
            let mut row = RawVals::new()
                .set_cell("name", Cell::Str(format!("Kickoff {label}").into()))
                .set_cell("model_id", Cell::Id(xid(&client, "project", model).await))
                .set_cell("group_id", Cell::Id(group))
                .set_cell("operation", Cell::Str(operation.into()));
            if let Some(domain) = domain {
                row.insert("domain".into(), Cell::Str(domain.into()));
            }
            rows.push(row);
        }
        tx.env()
            .records("ir.access")
            .unwrap()
            .create(&mut tx, rows)
            .await
            .unwrap();
        let creator = create(
            &mut tx,
            "res.users",
            user("kickoff-creator", company, &[group_user, group]),
        )
        .await;
        tx.commit().await.unwrap();
        drop(tx);
        let orm = policy_orm(&db, &installed).await;
        let in_new = |name: &str, project: i64| {
            vec![(name.to_owned(), Some("New".to_owned()), Some(project), true)]
        };
        let with_task = |project: &str, task: &str| {
            named(project).set_commands("task_ids", [Command::create(named(task))])
        };

        // a project created with its Kickoff task qualifies
        let qualifying = create_projects(
            &orm,
            creator,
            None,
            vec![with_task("Qualifying", "Kickoff")],
        )
        .await
        .unwrap_or_else(|e| panic!("a project created with its Kickoff task: {e}"))[0];
        assert_eq!(
            tasks_with_stage(&client, qualifying).await,
            in_new("Kickoff", qualifying)
        );

        // ... and the grant is for creating only
        let mut tx = begin(&orm, creator).await;
        let outcome = records(&tx, "project.project", qualifying)
            .write(&mut tx, named("Qualifying (renamed)"))
            .await;
        refused(outcome, "a kickoff creator renaming a project");
        tx.rollback().await.unwrap();
        drop(tx);
        assert_eq!(projects_named(&client, "Qualifying").await, [qualifying]);

        // a project whose first task is not a Kickoff does not qualify: nothing is created
        let outcome = create_projects(
            &orm,
            creator,
            None,
            vec![with_task("Nonqualifying", "Planning")],
        )
        .await;
        project_create_refused(outcome, "a project created without a Kickoff task");
        assert_eq!(
            projects_named(&client, "Nonqualifying").await,
            Vec::<i64>::new()
        );
        let planning: i64 = client
            .query_one(
                "SELECT count(*)::int8 FROM project_task WHERE name = 'Planning'",
                &[],
            )
            .await
            .unwrap()
            .get(0);
        assert_eq!(planning, 0, "the refused project's task is not created");

        // nor does a project without tasks
        let outcome = create_projects(&orm, creator, None, vec![named("Bare")]).await;
        project_create_refused(outcome, "a project created without tasks");
        assert_eq!(projects_named(&client, "Bare").await, Vec::<i64>::new());

        // the Kickoff task from a default_task_ids context qualifies
        let defaulted = create_projects(
            &orm,
            creator,
            Some(kickoff_context()),
            vec![named("Defaulted")],
        )
        .await
        .unwrap_or_else(|e| panic!("a project with a default Kickoff task: {e}"))[0];
        assert_eq!(
            tasks_with_stage(&client, defaulted).await,
            in_new("Kickoff", defaulted)
        );

        // so does an imported Kickoff task
        let mut tx = begin(&orm, creator).await;
        let set = tx.env().records("project.project").unwrap();
        let answer = rpc_on(
            &mut tx,
            set,
            "load",
            load_args(&["name", "task_ids/name"], &[&["Imported", "Kickoff"]]),
        )
        .await
        .unwrap_or_else(|e| panic!("a kickoff creator importing a project and its task: {e}"));
        let imported = loaded_id(&answer);
        tx.commit().await.unwrap();
        drop(tx);
        assert_eq!(
            tasks_with_stage(&client, imported).await,
            in_new("Kickoff", imported)
        );

        // a batch with one project that does not qualify creates neither
        let outcome = create_projects(
            &orm,
            creator,
            None,
            vec![
                with_task("Qualifying 2", "Kickoff"),
                with_task("Nonqualifying 2", "Planning"),
            ],
        )
        .await;
        project_create_refused(outcome, "a batch with a project without a Kickoff task");
        for name in ["Qualifying 2", "Nonqualifying 2"] {
            assert_eq!(
                projects_named(&client, name).await,
                Vec::<i64>::new(),
                "{name}"
            );
        }

        drop(orm);
        drop(installed);
        drop(client);
        db.cleanup().await.unwrap();
    });
}
