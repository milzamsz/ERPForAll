// SPDX-License-Identifier: MIT OR Apache-2.0
//! Per-project stages: new projects copy the template stages, a stage stays in its project, and
//! the project counts, the task action and the tag names.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "tests"
)]

mod support;

use std::sync::Arc;

use erp_sdk::prelude::*;
use erp_sdk::{Command, ValueMap};
use support::*;

fn template_rows() -> Vec<(String, i32, bool)> {
    vec![
        ("New".to_owned(), 10, false),
        ("In Progress".to_owned(), 20, false),
        ("Done".to_owned(), 30, true),
        ("Cancelled".to_owned(), 40, true),
    ]
}

#[tokio::test]
async fn a_new_project_gets_its_own_copies_of_the_template_stages() {
    let h = harness().await;
    let mut tx = begin(&h).await;
    let templates = templates(&mut tx).await;
    // a template with a description: the copy keeps it
    stages(&tx)
        .browse([templates[0]])
        .unwrap()
        .write(
            &mut tx,
            RawVals::new().set_cell("description", text("Work not started yet")),
        )
        .await
        .unwrap();
    let website = project(&mut tx, "Website").await;
    assert_eq!(stages_of(&mut tx, website).await, template_rows());
    let copies = stage_ids_of(&mut tx, website).await;
    assert!(
        copies.iter().all(|id| !templates.contains(id)),
        "the project must get copies, not the templates"
    );
    assert_eq!(
        cell(&mut tx, "project.task.type", copies[0], "description").await,
        text("Work not started yet")
    );
    // the templates stay templates
    tx.flush().await.unwrap();
    let left: i64 = tx
        .query(
            "SELECT count(*)::int8 FROM project_task_type WHERE project_id IS NULL",
            &[],
        )
        .await
        .unwrap()[0]
        .get(0);
    assert_eq!(left, 4);
    // the project's one2many shows its own stages
    assert_eq!(
        cell(&mut tx, "project.project", website, "type_ids").await,
        Cell::Ids(
            copies
                .iter()
                .map(|id| RecId::from_real(*id).unwrap())
                .collect()
        )
    );
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}

#[tokio::test]
async fn a_batch_of_projects_gives_each_project_its_own_stages() {
    let h = harness().await;
    let mut tx = begin(&h).await;
    templates(&mut tx).await;
    let created = projects(&tx)
        .create(
            &mut tx,
            ["Alpha", "Beta", "Gamma"]
                .into_iter()
                .map(|name| RawVals::new().set_cell("name", text(name)))
                .collect(),
        )
        .await
        .unwrap();
    let mut seen = Vec::new();
    for id in created.ids() {
        assert_eq!(
            stages_of(&mut tx, id).await,
            template_rows(),
            "project {id}"
        );
        let own = stage_ids_of(&mut tx, id).await;
        assert!(own.iter().all(|stage| !seen.contains(stage)));
        seen.extend(own);
    }
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}

#[tokio::test]
async fn explicit_stages_replace_the_templates_and_no_templates_means_no_stages() {
    let h = harness().await;
    let mut tx = begin(&h).await;
    // no templates yet: the project starts without stages, without an error
    let bare = project(&mut tx, "Bare").await;
    assert!(stages_of(&mut tx, bare).await.is_empty());

    templates(&mut tx).await;
    let custom = create(
        &mut tx,
        "project.project",
        RawVals::new()
            .set_cell("name", text("Custom"))
            .set_commands(
                "type_ids",
                [
                    Command::create(
                        RawVals::new()
                            .set_cell("name", text("Backlog"))
                            .set_cell("sequence", Cell::Int(1)),
                    ),
                    Command::create(
                        RawVals::new()
                            .set_cell("name", text("Shipped"))
                            .set_cell("sequence", Cell::Int(2))
                            .set_cell("fold", Cell::Bool(true)),
                    ),
                ],
            ),
    )
    .await
    .unwrap()
    .ids()[0];
    assert_eq!(
        stages_of(&mut tx, custom).await,
        [
            ("Backlog".to_owned(), 1, false),
            ("Shipped".to_owned(), 2, true)
        ]
    );
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}

#[tokio::test]
async fn a_stage_never_moves_to_another_project() {
    let h = harness().await;
    let mut tx = begin(&h).await;
    templates(&mut tx).await;
    let website = project(&mut tx, "Website").await;
    let mobile = project(&mut tx, "Mobile").await;
    let stage = stage_ids_of(&mut tx, website).await[0];
    let second = stage_ids_of(&mut tx, website).await[1];
    for target in [Cell::Id(mobile), Cell::Null] {
        let error = assert_refused(
            try_write(
                &mut tx,
                "project.task.type",
                &[stage],
                RawVals::new().set_cell("project_id", target.clone()),
            )
            .await,
            "project_id",
        );
        assert_eq!(error.kind(), erp_sdk::ErrorKind::Validation);
    }
    assert_eq!(
        cell(&mut tx, "project.task.type", stage, "project_id").await,
        Cell::Id(website)
    );
    // a template cannot be pulled into a project either
    let first_template = tx
        .query(
            "SELECT id::int8 FROM project_task_type WHERE project_id IS NULL ORDER BY id LIMIT 1",
            &[],
        )
        .await
        .unwrap()[0]
        .get::<_, i64>(0);
    assert_refused(
        try_write(
            &mut tx,
            "project.task.type",
            &[first_template],
            RawVals::new().set_cell("project_id", Cell::Id(mobile)),
        )
        .await,
        "project_id",
    );
    // writing the same project, and other fields, is fine
    try_write(
        &mut tx,
        "project.task.type",
        &[stage, second],
        RawVals::new()
            .set_cell("project_id", Cell::Id(website))
            .set_cell("fold", Cell::Bool(true)),
    )
    .await
    .unwrap();
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}

#[tokio::test]
async fn deleting_a_project_without_tasks_deletes_its_stages() {
    let h = harness().await;
    let mut tx = begin(&h).await;
    templates(&mut tx).await;
    let website = project(&mut tx, "Website").await;
    projects(&tx)
        .browse([website])
        .unwrap()
        .unlink(&mut tx)
        .await
        .unwrap();
    assert!(stages_of(&mut tx, website).await.is_empty());
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}

#[tokio::test]
async fn project_counts_report_all_and_open_tasks() {
    let h = harness().await;
    let mut tx = begin(&h).await;
    templates(&mut tx).await;
    let website = project(&mut tx, "Website").await;
    let mobile = project(&mut tx, "Mobile").await;
    let empty = project(&mut tx, "Empty").await;
    for (name, state) in [
        ("Draft copy", "in_progress"),
        ("Review copy", "changes_requested"),
        ("Approve logo", "approved"),
        ("Publish", "done"),
        ("Drop banner", "cancelled"),
    ] {
        task(
            &mut tx,
            task_vals(name)
                .set_cell("project_id", Cell::Id(website))
                .set_cell("state", text(state)),
        )
        .await;
    }
    task(
        &mut tx,
        task_vals("Store listing").set_cell("project_id", Cell::Id(mobile)),
    )
    .await;
    // an archived task is not counted
    task(
        &mut tx,
        task_vals("Old idea")
            .set_cell("project_id", Cell::Id(mobile))
            .set_cell("active", Cell::Bool(false)),
    )
    .await;
    tx.flush().await.unwrap();
    let set = projects(&tx).browse([website, mobile, empty]).unwrap();
    assert_eq!(
        set.cells(&mut tx, "task_count").await.unwrap(),
        [Cell::Int(5), Cell::Int(1), Cell::Int(0)]
    );
    assert_eq!(
        set.cells(&mut tx, "open_task_count").await.unwrap(),
        [Cell::Int(3), Cell::Int(1), Cell::Int(0)]
    );
    // a new task is counted on the next read in the same transaction
    task(
        &mut tx,
        task_vals("Analytics").set_cell("project_id", Cell::Id(empty)),
    )
    .await;
    assert_eq!(
        cell(&mut tx, "project.project", empty, "task_count").await,
        Cell::Int(1)
    );
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}

fn map(entries: impl IntoIterator<Item = (&'static str, Value)>) -> Value {
    let mut out = ValueMap::new();
    for (key, value) in entries {
        out.insert(key.to_owned(), value);
    }
    Value::Map(Arc::new(out))
}

#[tokio::test]
async fn the_task_button_opens_the_project_tasks_as_a_list() {
    let h = harness().await;
    let mut tx = begin(&h).await;
    let website = project(&mut tx, "Website").await;
    let action: Value = projects(&tx)
        .browse([website])
        .unwrap()
        .call(&mut tx, "action_view_tasks", ())
        .await
        .unwrap();
    assert_eq!(
        action,
        map([
            ("type", Value::str("ir.actions.act_window")),
            ("target", Value::str("current")),
            ("name", Value::str("Website — Tasks")),
            ("res_model", Value::str("project.task")),
            (
                "views",
                Value::list([
                    Value::list([Value::Bool(false), Value::str("list")]),
                    Value::list([Value::Bool(false), Value::str("form")]),
                ]),
            ),
            (
                "domain",
                Value::list([Value::list([
                    Value::str("project_id"),
                    Value::str("="),
                    Value::Int(website),
                ])]),
            ),
            (
                "context",
                map([("default_project_id", Value::Int(website))])
            ),
        ])
    );
    // the action is for one project
    let other = project(&mut tx, "Other").await;
    let several = projects(&tx).browse([website, other]).unwrap();
    let refused: Result<Value> = several.call(&mut tx, "action_view_tasks", ()).await;
    assert!(refused.is_err(), "{refused:?}");
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}

#[tokio::test]
async fn tag_names_are_unique() {
    let h = harness().await;
    let mut tx = begin(&h).await;
    create(
        &mut tx,
        "project.tags",
        RawVals::new().set_cell("name", text("Urgent")),
    )
    .await
    .unwrap();
    let duplicate = tx
        .savepoint(async |tx| {
            create(
                tx,
                "project.tags",
                RawVals::new().set_cell("name", text("Urgent")),
            )
            .await?;
            tx.flush().await
        })
        .await;
    assert_refused(duplicate, "A tag with this name already exists.");
    // the transaction stays usable and another name is fine
    create(
        &mut tx,
        "project.tags",
        RawVals::new()
            .set_cell("name", text("Blocked"))
            .set_cell("color", Cell::Int(3)),
    )
    .await
    .unwrap();
    tx.flush().await.unwrap();
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}

/// Projects created with `type_ids` values that give no stage of their own: no commands at all, an
/// empty list (what a form sends for a stage page left alone), or only clearing commands.
#[tokio::test]
async fn stage_values_without_stages_still_give_the_templates() {
    let h = harness().await;
    let mut tx = begin(&h).await;
    templates(&mut tx).await;
    let named = |name: &str| RawVals::new().set_cell("name", text(name));
    let created = projects(&tx)
        .create(
            &mut tx,
            vec![
                named("Empty list").set_commands("type_ids", []),
                named("Cleared").set_commands("type_ids", [Command::Clear]),
                named("Set empty").set_commands("type_ids", [Command::Set(vec![])]),
                named("Own stage").set_commands(
                    "type_ids",
                    [Command::create(
                        RawVals::new()
                            .set_cell("name", text("Only"))
                            .set_cell("sequence", Cell::Int(5)),
                    )],
                ),
                named("Nothing"),
            ],
        )
        .await
        .unwrap()
        .ids();
    for (index, id) in created.iter().enumerate() {
        let expected = if index == 3 {
            vec![("Only".to_owned(), 5, false)]
        } else {
            template_rows()
        };
        assert_eq!(stages_of(&mut tx, *id).await, expected, "project {index}");
    }
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}

/// The web form's save sends every field it holds, an untouched one2many as `[]`.
#[tokio::test]
async fn a_project_saved_from_the_form_gets_the_templates() {
    let h = harness().await;
    let mut tx = begin(&h).await;
    templates(&mut tx).await;
    let saved = projects(&tx)
        .web_call(
            &mut tx,
            "web_save",
            &map([
                (
                    "vals",
                    map([
                        ("name", Value::str("From the form")),
                        ("type_ids", Value::list([])),
                        ("tag_ids", Value::list([])),
                        ("partner_id", Value::False),
                        ("company_id", Value::False),
                    ]),
                ),
                ("specification", map([])),
            ]),
        )
        .await
        .unwrap();
    let Value::List(rows) = &saved else {
        panic!("web_save returns a list: {saved:?}");
    };
    let Ok(Value::Int(id)) = rows[0].dict().unwrap().get("id") else {
        panic!("web_save row without an id: {saved:?}");
    };
    assert_eq!(stages_of(&mut tx, id).await, template_rows());
    // the dynamic values path of JSON-2 calls and imports
    let set = projects(&tx);
    let values = std::collections::BTreeMap::from([
        ("name".to_owned(), Value::str("From JSON")),
        ("type_ids".to_owned(), Value::list([])),
    ]);
    let id = set.create_values(&mut tx, &[values]).await.unwrap().ids()[0];
    assert_eq!(stages_of(&mut tx, id).await, template_rows());
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}

#[tokio::test]
async fn a_copied_project_copies_its_own_stages() {
    let h = harness().await;
    let mut tx = begin(&h).await;
    templates(&mut tx).await;
    let website = project(&mut tx, "Website").await;
    let own = stage_ids_of(&mut tx, website).await;
    // the project's stages now differ from the templates
    try_write(
        &mut tx,
        "project.task.type",
        &[own[1]],
        RawVals::new()
            .set_cell("name", text("Building"))
            .set_cell("description", text("Work in progress")),
    )
    .await
    .unwrap();
    stage(&mut tx, "Review", 25, false, Some(website)).await;
    try_write(
        &mut tx,
        "project.project",
        &[website],
        RawVals::new()
            .set_cell("last_update_status", text("off_track"))
            .set_cell("last_update_progress", Cell::Int(80)),
    )
    .await
    .unwrap();
    let before = stages_of(&mut tx, website).await;
    let copy: Records = projects(&tx)
        .browse([website])
        .unwrap()
        .call(&mut tx, "copy", (None::<ValueMap>,))
        .await
        .unwrap();
    let copy = copy.ids()[0];
    assert_ne!(copy, website);
    assert_eq!(stages_of(&mut tx, copy).await, before);
    assert_eq!(
        stages_of(&mut tx, website).await,
        before,
        "the original keeps its stages"
    );
    // the health of the original comes from its updates, and the copy has none
    for (id, status, progress) in [(website, "off_track", 80), (copy, "to_define", 0)] {
        assert_eq!(
            cell(&mut tx, "project.project", id, "last_update_status").await,
            text(status)
        );
        assert_eq!(
            cell(&mut tx, "project.project", id, "last_update_progress").await,
            Cell::Int(progress)
        );
    }
    let copies = stage_ids_of(&mut tx, copy).await;
    assert!(
        copies.iter().all(|id| !own.contains(id)),
        "new stage records"
    );
    assert_eq!(
        cell(&mut tx, "project.task.type", copies[1], "description").await,
        text("Work in progress")
    );
    // the templates are untouched
    tx.flush().await.unwrap();
    let templates: i64 = tx
        .query(
            "SELECT count(*) FROM project_task_type WHERE project_id IS NULL",
            &[],
        )
        .await
        .unwrap()[0]
        .get(0);
    assert_eq!(templates, 4);
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}

#[tokio::test]
async fn a_project_with_tasks_and_a_stage_in_use_are_not_deleted() {
    let h = harness().await;
    let mut tx = begin(&h).await;
    templates(&mut tx).await;
    let website = project(&mut tx, "Website").await;
    let own = stage_ids_of(&mut tx, website).await;
    let id = task(
        &mut tx,
        task_vals("Keep me").set_cell("project_id", Cell::Id(website)),
    )
    .await;
    for (model, record) in [("project.project", website), ("project.task.type", own[0])] {
        let set = tx.env().records(model).unwrap().browse([record]).unwrap();
        let outcome = tx
            .savepoint(async move |tx| {
                set.unlink(tx).await?;
                tx.flush().await
            })
            .await;
        assert!(
            outcome.is_err(),
            "deleting {model} {record} must be refused"
        );
    }
    assert_eq!(
        cell(&mut tx, "project.task", id, "stage_id").await,
        Cell::Id(own[0])
    );
    // an unused stage goes
    stages(&tx)
        .browse([own[3]])
        .unwrap()
        .unlink(&mut tx)
        .await
        .unwrap();
    assert_eq!(stage_ids_of(&mut tx, website).await.len(), 3);
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}

#[tokio::test]
async fn counts_follow_a_task_to_another_project() {
    let h = harness().await;
    let mut tx = begin(&h).await;
    templates(&mut tx).await;
    let website = project(&mut tx, "Website").await;
    let mobile = project(&mut tx, "Mobile").await;
    let id = task(
        &mut tx,
        task_vals("Mover").set_cell("project_id", Cell::Id(website)),
    )
    .await;
    let set = projects(&tx).browse([website, mobile]).unwrap();
    assert_eq!(
        set.cells(&mut tx, "task_count").await.unwrap(),
        [Cell::Int(1), Cell::Int(0)]
    );
    try_write(
        &mut tx,
        "project.task",
        &[id],
        RawVals::new().set_cell("project_id", Cell::Id(mobile)),
    )
    .await
    .unwrap();
    assert_eq!(
        set.cells(&mut tx, "task_count").await.unwrap(),
        [Cell::Int(0), Cell::Int(1)]
    );
    assert_eq!(
        set.cells(&mut tx, "open_task_count").await.unwrap(),
        [Cell::Int(0), Cell::Int(1)]
    );
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}

/// Tasks given with their project are created after the project's stages, in the same base
/// create, so they start in its first unfolded stage like a task created afterwards: with copied
/// template stages, with the project's own stages, and for an existing task linked to the new
/// project.
#[tokio::test]
async fn a_project_created_with_its_first_task_starts_it_in_the_first_stage() {
    let h = harness().await;
    let mut tx = begin(&h).await;
    templates(&mut tx).await;
    let task_line = |name: &str| Command::create(task_vals(name));

    // template stages and a task create command
    let website = create(
        &mut tx,
        "project.project",
        RawVals::new()
            .set_cell("name", text("Website"))
            .set_commands("task_ids", [task_line("First"), task_line("Second")]),
    )
    .await
    .unwrap()
    .ids()[0];
    let later = task(
        &mut tx,
        task_vals("Later").set_cell("project_id", Cell::Id(website)),
    )
    .await;
    let first_stage = stage_ids_of(&mut tx, website).await[0];
    assert_eq!(
        cell(&mut tx, "project.task", later, "stage_id").await,
        Cell::Id(first_stage)
    );
    tx.flush().await.unwrap();
    let rows = tx
        .query(
            "SELECT name, stage_id::int8, date_last_stage_update IS NOT NULL \
             FROM project_task WHERE project_id = $1 ORDER BY name",
            &[&website],
        )
        .await
        .unwrap();
    assert_eq!(rows.len(), 3);
    for row in rows {
        let name: String = row.get(0);
        assert_eq!(row.get::<_, Option<i64>>(1), Some(first_stage), "{name}");
        assert!(row.get::<_, bool>(2), "{name} has no stage time");
    }

    // the project's own stages and a task create command: its first unfolded own stage
    let custom = create(
        &mut tx,
        "project.project",
        RawVals::new()
            .set_cell("name", text("Custom"))
            .set_commands(
                "type_ids",
                [
                    Command::create(
                        RawVals::new()
                            .set_cell("name", text("Parked"))
                            .set_cell("sequence", Cell::Int(1))
                            .set_cell("fold", Cell::Bool(true)),
                    ),
                    Command::create(
                        RawVals::new()
                            .set_cell("name", text("Backlog"))
                            .set_cell("sequence", Cell::Int(2)),
                    ),
                ],
            )
            .set_commands("task_ids", [task_line("Own stage")]),
    )
    .await
    .unwrap()
    .ids()[0];
    let backlog = stage_ids_of(&mut tx, custom).await[1];
    let own: Records = projects(&tx)
        .browse([custom])
        .unwrap()
        .related(&mut tx, "task_ids")
        .await
        .unwrap();
    assert_eq!(own.len(), 1);
    assert_eq!(
        own.cell(&mut tx, "stage_id").await.unwrap(),
        Cell::Id(backlog)
    );

    // an existing task linked to the new project moves into its first stage
    let loose = task(&mut tx, task_vals("Loose")).await;
    let linked = create(
        &mut tx,
        "project.project",
        RawVals::new()
            .set_cell("name", text("Linked"))
            .set_commands(
                "task_ids",
                [Command::link(RecId::from_real(loose).unwrap())],
            ),
    )
    .await
    .unwrap()
    .ids()[0];
    assert_eq!(
        cell(&mut tx, "project.task", loose, "project_id").await,
        Cell::Id(linked)
    );
    assert_eq!(
        cell(&mut tx, "project.task", loose, "stage_id").await,
        Cell::Id(stage_ids_of(&mut tx, linked).await[0])
    );

    // a plain list of task ids (what typed values give for the field) links the tasks the same
    // way; an empty list or NULL adds none
    let other = task(&mut tx, task_vals("Other loose")).await;
    let listed = create(
        &mut tx,
        "project.project",
        RawVals::new().set_cell("name", text("Listed")).set_cell(
            "task_ids",
            Cell::Ids([RecId::from_real(other).unwrap()].into()),
        ),
    )
    .await
    .unwrap()
    .ids()[0];
    assert_eq!(
        cell(&mut tx, "project.task", other, "project_id").await,
        Cell::Id(listed)
    );
    assert_eq!(
        cell(&mut tx, "project.task", other, "stage_id").await,
        Cell::Id(stage_ids_of(&mut tx, listed).await[0])
    );
    for (name, empty) in [("Empty list", Cell::Ids([].into())), ("Null", Cell::Null)] {
        let id = create(
            &mut tx,
            "project.project",
            RawVals::new()
                .set_cell("name", text(name))
                .set_cell("task_ids", empty),
        )
        .await
        .unwrap()
        .ids()[0];
        assert_eq!(
            cell(&mut tx, "project.project", id, "task_ids").await,
            Cell::Ids([].into()),
            "{name}"
        );
    }
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}

/// Values of a project with a name.
fn named(name: &str) -> RawVals {
    RawVals::new().set_cell("name", text(name))
}

/// The action context of the review's case: `default_task_ids = [[0, 0, {"name": "Kickoff"}]]`.
fn kickoff() -> (&'static str, Value) {
    (
        "default_task_ids",
        Value::list([Value::list([
            Value::Int(0),
            Value::Int(0),
            map([("name", Value::str("Kickoff"))]),
        ])]),
    )
}

/// The tasks of `project` as (name, stage, stage time set), by name.
async fn project_tasks(tx: &mut Transaction, project: i64) -> Vec<(String, Option<i64>, bool)> {
    tx.flush().await.unwrap();
    tx.query(
        "SELECT name, stage_id::int8, date_last_stage_update IS NOT NULL FROM project_task \
         WHERE project_id = $1 ORDER BY name, id",
        &[&project],
    )
    .await
    .unwrap()
    .iter()
    .map(|row| (row.get(0), row.get(1), row.get(2)))
    .collect()
}

/// One Kickoff task in the first stage of `project`, with its stage time.
async fn assert_kickoff_in(tx: &mut Transaction, project: i64, stage: i64) {
    assert_eq!(
        project_tasks(tx, project).await,
        [("Kickoff".to_owned(), Some(stage), true)],
        "project {project}"
    );
}

/// Create projects on `set` inside a savepoint (a refusal leaves the transaction usable).
async fn try_create(tx: &mut Transaction, set: &Records, vals: Vec<RawVals>) -> Result<Vec<i64>> {
    let set = set.clone();
    tx.savepoint(async move |tx| {
        let created = set.create(tx, vals).await?;
        tx.flush().await?;
        Ok(created.ids())
    })
    .await
}

/// The id of the one row a `web_save` answer holds.
fn saved_id(saved: &Value) -> i64 {
    let Value::List(rows) = saved else {
        panic!("web_save returns a list: {saved:?}");
    };
    let Ok(Value::Int(id)) = rows[0].dict().unwrap().get("id") else {
        panic!("web_save row without an id: {saved:?}");
    };
    id
}

/// How many projects are named `name`.
async fn count_projects_named(tx: &mut Transaction, name: &str) -> i64 {
    tx.flush().await.unwrap();
    tx.query(
        "SELECT count(*)::int8 FROM project_project WHERE name = $1",
        &[&name],
    )
    .await
    .unwrap()[0]
        .get(0)
}

/// A first task from a `default_task_ids` action context is created after the project's stages,
/// in the same base create, like an explicit one: it starts in the first stage of the project's copies of the template stages,
/// from the ORM, from the form's save, in a batch, and in the project's own first unfolded stage
/// when the values give stages.
#[tokio::test]
async fn a_default_first_task_from_the_context_starts_in_the_first_stage() {
    let h = harness().await;
    let mut tx = begin(&h).await;
    templates(&mut tx).await;
    let set = projects(&tx).with_context([kickoff()]);

    let website = try_create(&mut tx, &set, vec![named("Website")])
        .await
        .unwrap()[0];
    assert_eq!(stages_of(&mut tx, website).await, template_rows());
    let first = stage_ids_of(&mut tx, website).await[0];
    assert_kickoff_in(&mut tx, website, first).await;

    // the form sends the name and its untouched stage page
    let saved = set
        .web_call(
            &mut tx,
            "web_save",
            &map([
                (
                    "vals",
                    map([
                        ("name", Value::str("From the form")),
                        ("type_ids", Value::list([])),
                    ]),
                ),
                ("specification", map([])),
            ]),
        )
        .await
        .unwrap();
    let form = saved_id(&saved);
    assert_eq!(stages_of(&mut tx, form).await, template_rows());
    let first = stage_ids_of(&mut tx, form).await[0];
    assert_kickoff_in(&mut tx, form, first).await;

    // a batch: one Kickoff each
    let batch = try_create(&mut tx, &set, vec![named("Alpha"), named("Beta")])
        .await
        .unwrap();
    assert_eq!(batch.len(), 2);
    for id in batch {
        assert_eq!(stages_of(&mut tx, id).await, template_rows());
        let first = stage_ids_of(&mut tx, id).await[0];
        assert_kickoff_in(&mut tx, id, first).await;
    }

    // the project's own stages: the first unfolded one
    let custom = try_create(
        &mut tx,
        &set,
        vec![
            named("Custom").set_commands(
                "type_ids",
                [
                    Command::create(
                        RawVals::new()
                            .set_cell("name", text("Parked"))
                            .set_cell("sequence", Cell::Int(1))
                            .set_cell("fold", Cell::Bool(true)),
                    ),
                    Command::create(
                        RawVals::new()
                            .set_cell("name", text("Backlog"))
                            .set_cell("sequence", Cell::Int(2)),
                    ),
                ],
            ),
        ],
    )
    .await
    .unwrap()[0];
    let backlog = stage_ids_of(&mut tx, custom).await[1];
    assert_eq!(stages_of(&mut tx, custom).await.len(), 2);
    assert_kickoff_in(&mut tx, custom, backlog).await;
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}

/// Under a `default_task_ids` context, a task list the values give, even an empty one, is the
/// user's choice and the default does not apply: every empty form gives a project without tasks
/// (and with its stages), a given task replaces the default, and in a batch only the projects
/// without a task list get the default.
#[tokio::test]
async fn an_explicit_task_list_wins_over_the_default_first_task() {
    let h = harness().await;
    let mut tx = begin(&h).await;
    templates(&mut tx).await;
    let set = projects(&tx).with_context([kickoff()]);

    let mut empty = Vec::new();
    for vals in [
        named("Empty commands").set_commands("task_ids", []),
        named("Cleared").set_commands("task_ids", [Command::Clear]),
        named("Set empty").set_commands("task_ids", [Command::Set(vec![])]),
        named("Empty ids").set_cell("task_ids", Cell::Ids([].into())),
        named("Null").set_cell("task_ids", Cell::Null),
    ] {
        let what = format!("{vals:?}");
        let id = try_create(&mut tx, &set, vec![vals])
            .await
            .unwrap_or_else(|e| panic!("{what}: {e:?}"))[0];
        empty.push(id);
    }
    // the dynamic values path of JSON-2 calls: `[]` and `False`
    for (name, value) in [
        ("Dynamic empty", Value::list([])),
        ("Dynamic false", Value::False),
    ] {
        let values = std::collections::BTreeMap::from([
            ("name".to_owned(), Value::str(name)),
            ("task_ids".to_owned(), value),
        ]);
        let id = tx
            .savepoint(async |tx| set.create_values(tx, &[values]).await)
            .await
            .unwrap_or_else(|e| panic!("{name}: {e:?}"))
            .ids()[0];
        empty.push(id);
    }
    for id in empty {
        assert_eq!(project_tasks(&mut tx, id).await, [], "project {id}");
        assert_eq!(
            stages_of(&mut tx, id).await,
            template_rows(),
            "project {id}"
        );
    }

    // a given task replaces the default
    let mine = try_create(
        &mut tx,
        &set,
        vec![named("Mine").set_commands("task_ids", [Command::create(task_vals("Mine"))])],
    )
    .await
    .unwrap()[0];
    let first = stage_ids_of(&mut tx, mine).await[0];
    assert_eq!(
        project_tasks(&mut tx, mine).await,
        [("Mine".to_owned(), Some(first), true)]
    );

    // a batch: the project without a task list gets the default, the explicit empty one none
    let batch = try_create(
        &mut tx,
        &set,
        vec![
            named("Absent"),
            named("Explicit empty").set_commands("task_ids", []),
        ],
    )
    .await
    .unwrap();
    let first = stage_ids_of(&mut tx, batch[0]).await[0];
    assert_kickoff_in(&mut tx, batch[0], first).await;
    assert_eq!(project_tasks(&mut tx, batch[1]).await, []);
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}

/// The tasks given with a new project follow the rules the ORM applies to the one2many values
/// of a create: an existing task becomes a line once a `LINK` of the same list attaches it, and
/// only then can it be updated, deleted or unlinked; `CLEAR` does nothing and `SET` only links;
/// and the project's `default_*` context keys do not reach its tasks.
#[tokio::test]
async fn first_tasks_follow_the_one2many_rules_of_a_create() {
    let h = harness().await;
    let mut tx = begin(&h).await;
    templates(&mut tx).await;
    let set = projects(&tx);
    let rec = |id: i64| RecId::from_real(id).unwrap();

    // link, then update the linked line
    let loose = task(&mut tx, task_vals("Loose")).await;
    let linked = try_create(
        &mut tx,
        &set,
        vec![named("Linked").set_commands(
            "task_ids",
            [
                Command::link(rec(loose)),
                Command::update(rec(loose), task_vals("Renamed")),
            ],
        )],
    )
    .await
    .unwrap()[0];
    let first = stage_ids_of(&mut tx, linked).await[0];
    assert_eq!(
        project_tasks(&mut tx, linked).await,
        [("Renamed".to_owned(), Some(first), true)]
    );

    // a task that no LINK of the list attached is not a line of the new project
    let stranger = task(&mut tx, task_vals("Stranger")).await;
    for (name, command) in [
        (
            "Updating",
            Command::update(rec(stranger), task_vals("Taken over")),
        ),
        ("Deleting", Command::delete(rec(stranger))),
        ("Unlinking", Command::unlink(rec(stranger))),
    ] {
        let outcome = try_create(
            &mut tx,
            &set,
            vec![named(name).set_commands("task_ids", [command])],
        )
        .await;
        let error = assert_refused(outcome, "is not a line of");
        assert!(
            error.message().contains("task_ids"),
            "{name}: the refusal names task_ids: {error:?}"
        );
        assert_eq!(count_projects_named(&mut tx, name).await, 0, "{name}");
        assert_eq!(
            cell(&mut tx, "project.task", stranger, "name").await,
            text("Stranger"),
            "{name}"
        );
        assert_eq!(
            cell(&mut tx, "project.task", stranger, "project_id").await,
            Cell::Null,
            "{name}"
        );
    }

    // CLEAR does nothing, SET only links
    let other = task(&mut tx, task_vals("Other")).await;
    let cleared = try_create(
        &mut tx,
        &set,
        vec![
            named("Cleared then set")
                .set_commands("task_ids", [Command::Clear, Command::set([rec(other)])]),
        ],
    )
    .await
    .unwrap()[0];
    let first = stage_ids_of(&mut tx, cleared).await[0];
    assert_eq!(
        project_tasks(&mut tx, cleared).await,
        [("Other".to_owned(), Some(first), true)]
    );

    // the project's default colour is not its tasks'
    let coloured = try_create(
        &mut tx,
        &set.with_context([("default_color", Value::Int(5))]),
        vec![named("Coloured").set_commands("task_ids", [Command::create(task_vals("Plain"))])],
    )
    .await
    .unwrap()[0];
    assert_eq!(
        cell(&mut tx, "project.project", coloured, "color").await,
        Cell::Int(5)
    );
    let plain = project_tasks(&mut tx, coloured).await;
    assert_eq!(plain.len(), 1);
    tx.flush().await.unwrap();
    let colour: i32 = tx
        .query(
            "SELECT color FROM project_task WHERE project_id = $1",
            &[&coloured],
        )
        .await
        .unwrap()[0]
        .get(0);
    assert_eq!(colour, 0, "the task keeps its own default colour");
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}

/// Stages from a `default_type_ids` action context are the project's own stages: they replace
/// the template copies, an explicit empty stage list still gives the templates, and a default
/// first task starts in the default first stage.
#[tokio::test]
async fn default_stages_from_the_context_replace_the_templates() {
    let h = harness().await;
    let mut tx = begin(&h).await;
    templates(&mut tx).await;
    let only = (
        "default_type_ids",
        Value::list([Value::list([
            Value::Int(0),
            Value::Int(0),
            map([("name", Value::str("Only"))]),
        ])]),
    );
    let set = projects(&tx).with_context([only.clone()]);
    let names = async |tx: &mut Transaction, id: i64| -> Vec<String> {
        stages_of(tx, id)
            .await
            .into_iter()
            .map(|(name, ..)| name)
            .collect()
    };

    let defaulted = try_create(&mut tx, &set, vec![named("Defaulted")])
        .await
        .unwrap()[0];
    assert_eq!(names(&mut tx, defaulted).await, ["Only"]);

    let explicit = try_create(
        &mut tx,
        &set,
        vec![named("Explicit").set_commands("type_ids", [])],
    )
    .await
    .unwrap()[0];
    assert_eq!(stages_of(&mut tx, explicit).await, template_rows());

    let both = projects(&tx).with_context([only, kickoff()]);
    let kicked = try_create(&mut tx, &both, vec![named("Kicked off")])
        .await
        .unwrap()[0];
    assert_eq!(names(&mut tx, kicked).await, ["Only"]);
    let stage = stage_ids_of(&mut tx, kicked).await[0];
    assert_kickoff_in(&mut tx, kicked, stage).await;
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}

/// Save a default of the project field `field` as `ir.default` stores it (JSON text). The
/// `ir.default` setter refuses x2many values, so a saved one2many default only comes from a direct
/// write like this one; the harness loads no data, so the model and field rows are added the way
/// `ir.default` adds them when missing.
async fn save_project_default(tx: &mut Transaction, field: &str, json: &str) {
    tx.flush().await.unwrap();
    let found = tx
        .query(
            "SELECT id::int8 FROM ir_model_fields WHERE model = 'project.project' AND name = $1",
            &[&field],
        )
        .await
        .unwrap();
    let field_id: i64 = match found.first() {
        Some(row) => row.get(0),
        None => {
            let models = tx
                .query(
                    "SELECT id::int8 FROM ir_model WHERE model = 'project.project'",
                    &[],
                )
                .await
                .unwrap();
            let model: i64 = match models.first() {
                Some(row) => row.get(0),
                None => tx
                    .query(
                        "INSERT INTO ir_model (name, model, state, transient) \
                         VALUES ('Project', 'project.project', 'base', false) RETURNING id::int8",
                        &[],
                    )
                    .await
                    .unwrap()[0]
                    .get(0),
            };
            let relation = if field == "task_ids" {
                "project.task"
            } else {
                "project.task.type"
            };
            tx.query(
                "INSERT INTO ir_model_fields (name, model_id, model, field_description, ttype, \
                 relation, state, store, readonly, required, copied, selectable, translate) \
                 VALUES ($1, $2, 'project.project', $1, 'one2many', $3, 'base', true, false, \
                 false, true, true, false) RETURNING id::int8",
                &[&field, &model, &relation],
            )
            .await
            .unwrap()[0]
                .get(0)
        }
    };
    tx.execute(
        "INSERT INTO ir_default (field_id, json_value) VALUES ($1, $2)",
        &[&field_id, &json],
    )
    .await
    .unwrap();
}

/// Saved defaults (`ir.default`) of the first task and of the stages apply as context defaults
/// do: the saved stages are the project's own, the saved first task starts in the first of them,
/// and a value set that gives a task list or a stage list keeps it.
#[tokio::test]
async fn saved_defaults_of_the_first_task_and_the_stages_apply_on_create() {
    let h = harness().await;
    let mut tx = begin(&h).await;
    templates(&mut tx).await;
    save_project_default(
        &mut tx,
        "task_ids",
        r#"[[0, 0, {"name": "Saved kickoff"}]]"#,
    )
    .await;
    save_project_default(&mut tx, "type_ids", r#"[[0, 0, {"name": "Saved stage"}]]"#).await;
    let set = projects(&tx);

    let saved = try_create(&mut tx, &set, vec![named("Saved")])
        .await
        .unwrap()[0];
    let names: Vec<String> = stages_of(&mut tx, saved)
        .await
        .into_iter()
        .map(|(name, ..)| name)
        .collect();
    assert_eq!(names, ["Saved stage"]);
    let stage = stage_ids_of(&mut tx, saved).await[0];
    assert_eq!(
        project_tasks(&mut tx, saved).await,
        [("Saved kickoff".to_owned(), Some(stage), true)]
    );

    // explicit stages: the templates, and the saved first task in their first stage
    let templated = try_create(
        &mut tx,
        &set,
        vec![named("Templated").set_commands("type_ids", [])],
    )
    .await
    .unwrap()[0];
    assert_eq!(stages_of(&mut tx, templated).await, template_rows());
    let first = stage_ids_of(&mut tx, templated).await[0];
    assert_eq!(
        project_tasks(&mut tx, templated).await,
        [("Saved kickoff".to_owned(), Some(first), true)]
    );

    // an explicit empty task list: no task
    let bare = try_create(
        &mut tx,
        &set,
        vec![named("Bare").set_commands("task_ids", [])],
    )
    .await
    .unwrap()[0];
    assert_eq!(project_tasks(&mut tx, bare).await, []);
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}

/// A first task is a saved task or one created with the project: a command naming an unsaved
/// record, or a task that does not exist, is refused with a message naming `task_ids`, and the
/// project is not created.
#[tokio::test]
async fn first_tasks_name_saved_tasks_only() {
    let h = harness().await;
    let mut tx = begin(&h).await;
    templates(&mut tx).await;
    let set = projects(&tx);
    let unsaved = RecId::new_unique(1).unwrap();
    for (name, command) in [
        ("Linking unsaved", Command::link(unsaved)),
        ("Setting unsaved", Command::set([unsaved])),
        ("Updating unsaved", Command::update(unsaved, named("Ghost"))),
        ("Deleting unsaved", Command::delete(unsaved)),
        ("Unlinking unsaved", Command::unlink(unsaved)),
    ] {
        let outcome = try_create(
            &mut tx,
            &set,
            vec![named(name).set_commands("task_ids", [command])],
        )
        .await;
        let error = assert_refused(outcome, "unsaved task");
        assert!(error.message().contains("task_ids"), "{name}: {error:?}");
        assert_eq!(count_projects_named(&mut tx, name).await, 0, "{name}");
    }

    let missing = RecId::from_real(999_999).unwrap();
    for (name, command) in [
        ("Linking missing", Command::link(missing)),
        ("Setting missing", Command::set([missing])),
    ] {
        let outcome = try_create(
            &mut tx,
            &set,
            vec![named(name).set_commands("task_ids", [command])],
        )
        .await;
        let error = outcome.expect_err("a missing task must be refused");
        assert_eq!(
            error.kind(),
            erp_sdk::ErrorKind::Missing,
            "{name}: {error:?}"
        );
        assert!(
            error.message().contains("task_ids") && error.message().contains("999999"),
            "{name}: {error:?}"
        );
        assert_eq!(count_projects_named(&mut tx, name).await, 0, "{name}");
    }
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}

/// A task linked and then deleted or unlinked in the same list behaves as the ORM's create makes
/// any one2many line behave (the customer contacts of a partner, `res.partner.child_ids`, show
/// it): the deletion runs before the link, so linking the deleted task fails and nothing is
/// created; the unlink runs before the link too, so the task ends in the new project, in its
/// first stage.
#[tokio::test]
async fn a_task_linked_then_deleted_or_unlinked_acts_as_any_one2many_line_of_a_create() {
    let h = harness().await;
    let mut tx = begin(&h).await;
    templates(&mut tx).await;
    let rec = |id: i64| RecId::from_real(id).unwrap();
    let partners = tx.env().records("res.partner").unwrap();
    let project_set = projects(&tx);
    let parent_of = async |tx: &mut Transaction, model: &str, column: &str, id: i64| {
        tx.flush().await.unwrap();
        tx.query(
            &format!("SELECT {column}::int8 FROM {model} WHERE id = $1"),
            &[&id],
        )
        .await
        .unwrap()
        .first()
        .map(|row| row.get::<_, Option<i64>>(0))
    };

    // link then delete: refused as on a partner, the line is kept as it was
    let contact = partner(&mut tx, "Contact").await;
    let outcome = try_create(
        &mut tx,
        &partners,
        vec![named("Company").set_commands(
            "child_ids",
            [Command::link(rec(contact)), Command::delete(rec(contact))],
        )],
    )
    .await;
    let base = outcome.expect_err("the base refuses linking a deleted line");
    assert_eq!(base.kind(), erp_sdk::ErrorKind::Missing, "{base:?}");
    let doomed = task(&mut tx, task_vals("Doomed")).await;
    let outcome = try_create(
        &mut tx,
        &project_set,
        vec![named("Deleting").set_commands(
            "task_ids",
            [Command::link(rec(doomed)), Command::delete(rec(doomed))],
        )],
    )
    .await;
    let error = outcome.expect_err("linking a deleted task is refused");
    assert_eq!(error.kind(), base.kind(), "{error:?}");
    assert_eq!(count_projects_named(&mut tx, "Deleting").await, 0);
    assert_eq!(
        parent_of(&mut tx, "project_task", "project_id", doomed).await,
        Some(None),
        "the task still exists, without a project"
    );

    // link then unlink: linked, as on a partner
    let contact = partner(&mut tx, "Second contact").await;
    let company = try_create(
        &mut tx,
        &partners,
        vec![named("Second company").set_commands(
            "child_ids",
            [Command::link(rec(contact)), Command::unlink(rec(contact))],
        )],
    )
    .await
    .unwrap()[0];
    assert_eq!(
        parent_of(&mut tx, "res_partner", "parent_id", contact).await,
        Some(Some(company))
    );
    let kept = task(&mut tx, task_vals("Kept")).await;
    let unlinking = try_create(
        &mut tx,
        &project_set,
        vec![named("Unlinking").set_commands(
            "task_ids",
            [Command::link(rec(kept)), Command::unlink(rec(kept))],
        )],
    )
    .await
    .unwrap()[0];
    let first = stage_ids_of(&mut tx, unlinking).await[0];
    assert_eq!(
        project_tasks(&mut tx, unlinking).await,
        [("Kept".to_owned(), Some(first), true)]
    );
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}

/// Typed stage values: a list of stage ids counts as stages of the project's own, as a `SET`
/// does, and an empty list or NULL as none (the project gets the templates). An existing stage
/// never changes project, so a typed list naming one is refused and no project is created.
#[tokio::test]
async fn typed_stage_values_count_like_stage_commands() {
    let h = harness().await;
    let mut tx = begin(&h).await;
    let templates = templates(&mut tx).await;
    let set = projects(&tx);
    for (name, value) in [("Empty ids", Cell::Ids([].into())), ("Null", Cell::Null)] {
        let id = try_create(&mut tx, &set, vec![named(name).set_cell("type_ids", value)])
            .await
            .unwrap()[0];
        assert_eq!(stages_of(&mut tx, id).await, template_rows(), "{name}");
    }
    let outcome = try_create(
        &mut tx,
        &set,
        vec![named("Pulled template").set_cell(
            "type_ids",
            Cell::Ids([RecId::from_real(templates[0]).unwrap()].into()),
        )],
    )
    .await;
    assert_refused(outcome, "project_id");
    assert_eq!(count_projects_named(&mut tx, "Pulled template").await, 0);
    assert_eq!(
        cell(&mut tx, "project.task.type", templates[0], "project_id").await,
        Cell::Null
    );
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}

/// The counters count active tasks only, whatever `active_test` the read that fills them had:
/// that key is not part of their cache key.
#[tokio::test]
async fn the_counters_leave_archived_tasks_out_under_any_active_test() {
    let h = harness().await;
    let mut tx = begin(&h).await;
    templates(&mut tx).await;
    let website = project(&mut tx, "Website").await;
    task(
        &mut tx,
        task_vals("Active").set_cell("project_id", Cell::Id(website)),
    )
    .await;
    task(
        &mut tx,
        task_vals("Archived")
            .set_cell("project_id", Cell::Id(website))
            .set_cell("active", Cell::Bool(false)),
    )
    .await;
    let relaxed = projects(&tx)
        .with_context([("active_test", Value::Bool(false))])
        .browse([website])
        .unwrap();
    let plain = projects(&tx).browse([website]).unwrap();
    let counters = async |tx: &mut Transaction, set: &Records| {
        [
            set.cell(tx, "task_count").await.unwrap(),
            set.cell(tx, "open_task_count").await.unwrap(),
        ]
    };
    // the relaxed read fills the counters first
    assert_eq!(
        counters(&mut tx, &relaxed).await,
        [Cell::Int(1), Cell::Int(1)]
    );
    assert_eq!(
        counters(&mut tx, &plain).await,
        [Cell::Int(1), Cell::Int(1)]
    );
    task(
        &mut tx,
        task_vals("Second").set_cell("project_id", Cell::Id(website)),
    )
    .await;
    // and now the default read first
    assert_eq!(
        counters(&mut tx, &plain).await,
        [Cell::Int(2), Cell::Int(2)]
    );
    assert_eq!(
        counters(&mut tx, &relaxed).await,
        [Cell::Int(2), Cell::Int(2)]
    );
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}
