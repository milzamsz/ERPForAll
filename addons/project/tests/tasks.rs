// SPDX-License-Identifier: MIT OR Apache-2.0
//! Task behaviour: what a new task takes from its parent and project, stage moves inside a
//! project, the state reset, the last stage update, subtask cycles and the form onchanges.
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

/// A project with the template stages: (project, its stage ids in board order).
async fn board(tx: &mut Transaction, name: &str) -> (i64, Vec<i64>) {
    let id = project(tx, name).await;
    (id, stage_ids_of(tx, id).await)
}

async fn task_cell(tx: &mut Transaction, id: i64, field: &str) -> Cell {
    cell(tx, "project.task", id, field).await
}

async fn milestone(tx: &mut Transaction, name: &str, project: i64) -> i64 {
    let vals = RawVals::new()
        .set_cell("name", text(name))
        .set_cell("project_id", Cell::Id(project));
    create(tx, "project.milestone", vals).await.unwrap().ids()[0]
}

#[tokio::test]
async fn a_task_starts_in_the_first_open_stage_of_its_project() {
    let h = harness().await;
    let mut tx = begin(&h).await;
    templates(&mut tx).await;
    let (website, stages) = board(&mut tx, "Website").await;
    // a folded stage with the lowest sequence is not the start: folded stages come last
    let parked = stage(&mut tx, "Parked", 1, true, Some(website)).await;
    let before = DateTime::now();
    let id = task(
        &mut tx,
        task_vals("Draft copy").set_cell("project_id", Cell::Id(website)),
    )
    .await;
    assert_eq!(
        task_cell(&mut tx, id, "stage_id").await,
        Cell::Id(stages[0])
    );
    assert_ne!(stages[0], parked);
    assert_eq!(task_cell(&mut tx, id, "state").await, text("in_progress"));
    let Cell::DateTime(stamped) = task_cell(&mut tx, id, "date_last_stage_update").await else {
        panic!("a new task records when it entered its stage");
    };
    assert!(stamped >= before, "{stamped:?} < {before:?}");

    // a project whose stages are all folded still gives a stage
    let (archive, _) = board(&mut tx, "Archive").await;
    tx.flush().await.unwrap();
    tx.execute(
        "UPDATE project_task_type SET fold = true WHERE project_id = $1",
        &[&archive],
    )
    .await
    .unwrap();
    tx.invalidate_model("project.task.type", None)
        .await
        .unwrap();
    let archived = task(
        &mut tx,
        task_vals("Old").set_cell("project_id", Cell::Id(archive)),
    )
    .await;
    assert_eq!(
        task_cell(&mut tx, archived, "stage_id").await,
        Cell::Id(stage_ids_of(&mut tx, archive).await[0])
    );
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}

#[tokio::test]
async fn explicit_values_and_context_defaults_win() {
    let h = harness().await;
    let mut tx = begin(&h).await;
    templates(&mut tx).await;
    let (website, website_stages) = board(&mut tx, "Website").await;
    let project_customer = partner(&mut tx, "Globex").await;
    let mobile = project_for(&mut tx, "Mobile", project_customer).await;
    let mobile_stages = stage_ids_of(&mut tx, mobile).await;
    let customer = partner(&mut tx, "Acme").await;

    // an explicit stage of the project
    let id = task(
        &mut tx,
        task_vals("Review")
            .set_cell("project_id", Cell::Id(website))
            .set_cell("stage_id", Cell::Id(website_stages[2])),
    )
    .await;
    assert_eq!(
        task_cell(&mut tx, id, "stage_id").await,
        Cell::Id(website_stages[2])
    );

    // the board's quick create passes the column and the project as context defaults; the
    // context customer wins over the project's customer
    let quick = tasks(&tx).with_context([
        ("default_project_id", Value::Int(mobile)),
        ("default_stage_id", Value::Int(mobile_stages[1])),
        ("default_partner_id", Value::Int(customer)),
    ]);
    let id = quick
        .create(&mut tx, vec![task_vals("Store listing")])
        .await
        .unwrap()
        .ids()[0];
    assert_eq!(task_cell(&mut tx, id, "project_id").await, Cell::Id(mobile));
    assert_eq!(
        task_cell(&mut tx, id, "stage_id").await,
        Cell::Id(mobile_stages[1])
    );
    assert_eq!(
        task_cell(&mut tx, id, "partner_id").await,
        Cell::Id(customer)
    );

    // the context project wins over the parent's project
    let parent = task(
        &mut tx,
        task_vals("Parent").set_cell("project_id", Cell::Id(website)),
    )
    .await;
    let id = tasks(&tx)
        .with_context([("default_project_id", Value::Int(mobile))])
        .create(
            &mut tx,
            vec![task_vals("Child").set_cell("parent_id", Cell::Id(parent))],
        )
        .await
        .unwrap()
        .ids()[0];
    assert_eq!(task_cell(&mut tx, id, "project_id").await, Cell::Id(mobile));
    assert_eq!(
        task_cell(&mut tx, id, "stage_id").await,
        Cell::Id(mobile_stages[0])
    );
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}

#[tokio::test]
async fn a_subtask_takes_its_project_and_customer_from_its_parent() {
    let h = harness().await;
    let mut tx = begin(&h).await;
    templates(&mut tx).await;
    let acme = partner(&mut tx, "Acme").await;
    let globex = partner(&mut tx, "Globex").await;
    let website = project_for(&mut tx, "Website", acme).await;
    let stages = stage_ids_of(&mut tx, website).await;

    // a task without a parent takes the project's customer
    let parent = task(
        &mut tx,
        task_vals("Launch").set_cell("project_id", Cell::Id(website)),
    )
    .await;
    assert_eq!(
        task_cell(&mut tx, parent, "partner_id").await,
        Cell::Id(acme)
    );

    // the parent's customer comes before the project's
    tasks(&tx)
        .browse([parent])
        .unwrap()
        .write(
            &mut tx,
            RawVals::new().set_cell("partner_id", Cell::Id(globex)),
        )
        .await
        .unwrap();
    let child = task(
        &mut tx,
        task_vals("Write copy").set_cell("parent_id", Cell::Id(parent)),
    )
    .await;
    assert_eq!(
        task_cell(&mut tx, child, "project_id").await,
        Cell::Id(website)
    );
    assert_eq!(
        task_cell(&mut tx, child, "partner_id").await,
        Cell::Id(globex)
    );
    assert_eq!(
        task_cell(&mut tx, child, "stage_id").await,
        Cell::Id(stages[0])
    );

    // an explicit customer stays
    let other = task(
        &mut tx,
        task_vals("Photos")
            .set_cell("parent_id", Cell::Id(parent))
            .set_cell("partner_id", Cell::Id(acme)),
    )
    .await;
    assert_eq!(
        task_cell(&mut tx, other, "partner_id").await,
        Cell::Id(acme)
    );

    // a parent without a project gives none
    let loose = task(&mut tx, task_vals("Loose")).await;
    let sub = task(
        &mut tx,
        task_vals("Loose child").set_cell("parent_id", Cell::Id(loose)),
    )
    .await;
    assert_eq!(task_cell(&mut tx, sub, "project_id").await, Cell::Null);
    assert_eq!(task_cell(&mut tx, sub, "stage_id").await, Cell::Null);
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}

#[tokio::test]
async fn a_task_only_uses_stages_of_its_own_project() {
    let h = harness().await;
    let mut tx = begin(&h).await;
    let templates = templates(&mut tx).await;
    let (website, website_stages) = board(&mut tx, "Website").await;
    let (_, mobile_stages) = board(&mut tx, "Mobile").await;

    // another project's stage, and a template stage, are refused on create
    for stage in [mobile_stages[0], templates[0]] {
        let error = assert_refused(
            try_task(
                &mut tx,
                task_vals("Wrong")
                    .set_cell("project_id", Cell::Id(website))
                    .set_cell("stage_id", Cell::Id(stage)),
            )
            .await,
            "stage",
        );
        assert!(error.message().contains("project"), "{error:?}");
    }
    // a task without a project has no stage
    assert_refused(
        try_task(
            &mut tx,
            task_vals("Loose").set_cell("stage_id", Cell::Id(website_stages[0])),
        )
        .await,
        "stage",
    );
    let loose = task(&mut tx, task_vals("Loose")).await;
    assert_eq!(task_cell(&mut tx, loose, "stage_id").await, Cell::Null);

    // and on write
    let id = task(
        &mut tx,
        task_vals("Right").set_cell("project_id", Cell::Id(website)),
    )
    .await;
    assert_refused(
        try_write(
            &mut tx,
            "project.task",
            &[id],
            RawVals::new().set_cell("stage_id", Cell::Id(mobile_stages[1])),
        )
        .await,
        "stage",
    );
    assert_eq!(
        task_cell(&mut tx, id, "stage_id").await,
        Cell::Id(website_stages[0])
    );
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}

#[tokio::test]
async fn moving_a_task_to_another_project_moves_it_to_that_projects_first_stage() {
    let h = harness().await;
    let mut tx = begin(&h).await;
    templates(&mut tx).await;
    let (website, website_stages) = board(&mut tx, "Website").await;
    let (mobile, mobile_stages) = board(&mut tx, "Mobile").await;
    let launch = milestone(&mut tx, "Launch", website).await;
    let beta = milestone(&mut tx, "Beta", mobile).await;
    let first = task(
        &mut tx,
        task_vals("One")
            .set_cell("project_id", Cell::Id(website))
            .set_cell("milestone_id", Cell::Id(launch))
            .set_cell("stage_id", Cell::Id(website_stages[1])),
    )
    .await;
    let second = task(
        &mut tx,
        task_vals("Two")
            .set_cell("project_id", Cell::Id(website))
            .set_cell("milestone_id", Cell::Id(launch))
            .set_cell("stage_id", Cell::Id(website_stages[2])),
    )
    .await;
    // the project they are in already changes nothing
    try_write(
        &mut tx,
        "project.task",
        &[first],
        RawVals::new().set_cell("project_id", Cell::Id(website)),
    )
    .await
    .unwrap();
    assert_eq!(
        task_cell(&mut tx, first, "milestone_id").await,
        Cell::Id(launch)
    );
    // several tasks at once, without a stage
    try_write(
        &mut tx,
        "project.task",
        &[first, second],
        RawVals::new().set_cell("project_id", Cell::Id(mobile)),
    )
    .await
    .unwrap();
    for id in [first, second] {
        assert_eq!(task_cell(&mut tx, id, "project_id").await, Cell::Id(mobile));
        assert_eq!(
            task_cell(&mut tx, id, "stage_id").await,
            Cell::Id(mobile_stages[0])
        );
        // the milestone stays behind in its project
        assert_eq!(task_cell(&mut tx, id, "milestone_id").await, Cell::Null);
    }
    // a milestone of the old project is refused, one of the new project is kept
    let back = |milestone: i64| {
        RawVals::new()
            .set_cell("project_id", Cell::Id(website))
            .set_cell("milestone_id", Cell::Id(milestone))
    };
    assert_refused(
        try_write(&mut tx, "project.task", &[second], back(beta)).await,
        "milestone",
    );
    try_write(&mut tx, "project.task", &[second], back(launch))
        .await
        .unwrap();
    assert_eq!(
        task_cell(&mut tx, second, "milestone_id").await,
        Cell::Id(launch)
    );
    try_write(
        &mut tx,
        "project.task",
        &[second],
        RawVals::new().set_cell("project_id", Cell::Id(mobile)),
    )
    .await
    .unwrap();
    // with a stage of the new project, that stage is kept
    try_write(
        &mut tx,
        "project.task",
        &[first],
        RawVals::new()
            .set_cell("project_id", Cell::Id(website))
            .set_cell("stage_id", Cell::Id(website_stages[3])),
    )
    .await
    .unwrap();
    assert_eq!(
        task_cell(&mut tx, first, "stage_id").await,
        Cell::Id(website_stages[3])
    );
    // with a stage of the old project, the move is refused
    assert_refused(
        try_write(
            &mut tx,
            "project.task",
            &[second],
            RawVals::new()
                .set_cell("project_id", Cell::Id(website))
                .set_cell("stage_id", Cell::Id(mobile_stages[1])),
        )
        .await,
        "stage",
    );
    // leaving every project clears the stage and the milestone
    try_write(
        &mut tx,
        "project.task",
        &[second],
        RawVals::new().set_cell("milestone_id", Cell::Id(beta)),
    )
    .await
    .unwrap();
    try_write(
        &mut tx,
        "project.task",
        &[second],
        RawVals::new().set_cell("project_id", Cell::Null),
    )
    .await
    .unwrap();
    assert_eq!(task_cell(&mut tx, second, "stage_id").await, Cell::Null);
    assert_eq!(task_cell(&mut tx, second, "milestone_id").await, Cell::Null);
    // a several-record write where one task fails changes none of them
    let third = task(
        &mut tx,
        task_vals("Three").set_cell("project_id", Cell::Id(mobile)),
    )
    .await;
    assert_refused(
        try_write(
            &mut tx,
            "project.task",
            &[third, first],
            RawVals::new().set_cell("stage_id", Cell::Id(mobile_stages[2])),
        )
        .await,
        "stage",
    );
    assert_eq!(
        task_cell(&mut tx, third, "stage_id").await,
        Cell::Id(mobile_stages[0])
    );
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}

/// A task shows that it is blocked while it and one of its active predecessors are open, and the
/// Blocked filter of the views finds the same tasks. Nothing stops the task from finishing.
#[tokio::test]
async fn an_open_predecessor_shows_on_the_task_until_it_is_closed() {
    let h = harness().await;
    let mut tx = begin(&h).await;
    let views = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("views/project_task_views.xml"),
    )
    .unwrap();
    let filter = views
        .split("<filter name=\"blocked\" string=\"Blocked\" domain=\"")
        .nth(1)
        .and_then(|rest| rest.split('"').next())
        .expect("the Blocked filter");
    let filter = filter
        .replace('(', "[")
        .replace(')', "]")
        .replace('\'', "\"");
    let filter = Domain::from_json(&erp_sdk::serde_json::from_str(&filter).unwrap()).unwrap();
    let floor = task(&mut tx, task_vals("Cast the floor")).await;
    let walls = task(&mut tx, task_vals("Build the walls")).await;
    let tiles = task(
        &mut tx,
        task_vals("Lay the tiles").set_commands(
            "depend_on_ids",
            [floor, walls].map(|id| Command::link(RecId::from_real(id).unwrap())),
        ),
    )
    .await;
    let set = |field: &'static str, value: Cell| RawVals::new().set_cell(field, value);
    // each step changes one task; then: are the tiles blocked?
    for (id, vals, blocked) in [
        (walls, set("state", text("approved")), true),
        (walls, set("state", text("done")), true),
        (floor, set("state", text("cancelled")), false),
        (floor, set("state", text("waiting")), true),
        (floor, set("active", Cell::Bool(false)), false),
        (floor, set("active", Cell::Bool(true)), true),
        (tiles, set("state", text("done")), false),
    ] {
        let step = format!("{vals:?} on {id}");
        try_write(&mut tx, "project.task", &[id], vals)
            .await
            .unwrap();
        let expected = if blocked { text("blocked") } else { Cell::Null };
        assert_eq!(
            task_cell(&mut tx, tiles, "dependency_state").await,
            expected,
            "{step}"
        );
        for id in [floor, walls] {
            assert_eq!(
                task_cell(&mut tx, id, "dependency_state").await,
                Cell::Null,
                "a task without predecessors is not blocked"
            );
        }
        let found = tasks(&tx).search(&mut tx, &filter).await.unwrap().ids();
        assert_eq!(found, if blocked { vec![tiles] } else { vec![] }, "{step}");
    }
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}

/// A milestone with tasks does not go to another project without them.
#[tokio::test]
async fn a_milestone_moves_to_another_project_only_with_its_tasks() {
    let h = harness().await;
    let mut tx = begin(&h).await;
    templates(&mut tx).await;
    let (website, _) = board(&mut tx, "Website").await;
    let (mobile, _) = board(&mut tx, "Mobile").await;
    let launch = milestone(&mut tx, "Launch", website).await;
    let mut linked = vec![];
    for name in ["Active", "Archived"] {
        let vals = task_vals(name)
            .set_cell("project_id", Cell::Id(website))
            .set_cell("milestone_id", Cell::Id(launch));
        linked.push(task(&mut tx, vals).await);
    }
    try_write(
        &mut tx,
        "project.task",
        &linked[1..],
        RawVals::new().set_cell("active", Cell::Bool(false)),
    )
    .await
    .unwrap();
    let to = |project: i64| RawVals::new().set_cell("project_id", Cell::Id(project));
    // an ordinary change of the milestone is not affected
    try_write(
        &mut tx,
        "project.milestone",
        &[launch],
        to(website).set_cell("is_reached", Cell::Bool(true)),
    )
    .await
    .unwrap();
    assert_refused(
        try_write(&mut tx, "project.milestone", &[launch], to(mobile)).await,
        "2 task(s)",
    );
    // one of the two moved along is not enough
    let along = |ids: &[i64]| {
        let commands = ids
            .iter()
            .map(|id| Command::update(RecId::from_real(*id).unwrap(), to(mobile)))
            .collect::<Vec<_>>();
        to(mobile).set_commands("task_ids", commands)
    };
    assert_refused(
        try_write(&mut tx, "project.milestone", &[launch], along(&linked[..1])).await,
        "1 task(s)",
    );
    for id in &linked {
        let project = task_cell(&mut tx, *id, "project_id").await;
        assert_eq!(project, Cell::Id(website), "a refused move changes nothing");
    }
    try_write(&mut tx, "project.milestone", &[launch], along(&linked))
        .await
        .unwrap();
    for id in &linked {
        assert_eq!(
            task_cell(&mut tx, *id, "project_id").await,
            Cell::Id(mobile)
        );
        assert_eq!(
            task_cell(&mut tx, *id, "milestone_id").await,
            Cell::Id(launch)
        );
    }
    // without tasks it moves alone
    let cleared = RawVals::new().set_cell("milestone_id", Cell::Null);
    try_write(&mut tx, "project.task", &linked, cleared)
        .await
        .unwrap();
    try_write(&mut tx, "project.milestone", &[launch], to(website))
        .await
        .unwrap();
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}

#[tokio::test]
async fn a_stage_change_resets_the_state_unless_the_task_is_closed() {
    let h = harness().await;
    let mut tx = begin(&h).await;
    templates(&mut tx).await;
    let (website, stages) = board(&mut tx, "Website").await;
    let mk = async |tx: &mut Transaction, name: &str, state: &str| {
        task(
            tx,
            task_vals(name)
                .set_cell("project_id", Cell::Id(website))
                .set_cell("state", text(state)),
        )
        .await
    };
    let review = mk(&mut tx, "Review", "changes_requested").await;
    let approved = mk(&mut tx, "Approved", "approved").await;
    let done = mk(&mut tx, "Done", "done").await;
    let cancelled = mk(&mut tx, "Cancelled", "cancelled").await;
    let explicit = mk(&mut tx, "Explicit", "changes_requested").await;
    tx.flush().await.unwrap();
    tx.execute(
        "UPDATE project_task SET date_last_stage_update = '2020-01-01 00:00:00'",
        &[],
    )
    .await
    .unwrap();
    tx.invalidate_model("project.task", None).await.unwrap();
    let old = DateTime::parse_odoo("2020-01-01 00:00:00").unwrap();

    try_write(
        &mut tx,
        "project.task",
        &[review, approved, done, cancelled],
        RawVals::new().set_cell("stage_id", Cell::Id(stages[1])),
    )
    .await
    .unwrap();
    try_write(
        &mut tx,
        "project.task",
        &[explicit],
        RawVals::new()
            .set_cell("stage_id", Cell::Id(stages[1]))
            .set_cell("state", text("approved")),
    )
    .await
    .unwrap();
    for (id, state) in [
        (review, "in_progress"),
        (approved, "in_progress"),
        (done, "done"),
        (cancelled, "cancelled"),
        (explicit, "approved"),
    ] {
        assert_eq!(task_cell(&mut tx, id, "state").await, text(state), "{id}");
        let Cell::DateTime(stamped) = task_cell(&mut tx, id, "date_last_stage_update").await else {
            panic!("stage update missing on {id}");
        };
        assert!(stamped > old, "a stage move stamps the time ({id})");
    }

    // writing the same stage again is not a stage change
    try_write(
        &mut tx,
        "project.task",
        &[review],
        RawVals::new().set_cell("state", text("changes_requested")),
    )
    .await
    .unwrap();
    let before = task_cell(&mut tx, review, "date_last_stage_update").await;
    try_write(
        &mut tx,
        "project.task",
        &[review],
        RawVals::new().set_cell("stage_id", Cell::Id(stages[1])),
    )
    .await
    .unwrap();
    assert_eq!(
        task_cell(&mut tx, review, "state").await,
        text("changes_requested")
    );
    assert_eq!(
        task_cell(&mut tx, review, "date_last_stage_update").await,
        before
    );
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}

#[tokio::test]
async fn the_last_stage_update_is_server_managed() {
    let h = harness().await;
    let mut tx = begin(&h).await;
    templates(&mut tx).await;
    let (website, _) = board(&mut tx, "Website").await;
    let stamp = Cell::DateTime(DateTime::parse_odoo("2020-01-01 00:00:00").unwrap());
    assert_refused(
        try_task(
            &mut tx,
            task_vals("Backdated")
                .set_cell("project_id", Cell::Id(website))
                .set_cell("date_last_stage_update", stamp.clone()),
        )
        .await,
        "date_last_stage_update",
    );
    let id = task(
        &mut tx,
        task_vals("Fine").set_cell("project_id", Cell::Id(website)),
    )
    .await;
    assert_refused(
        try_write(
            &mut tx,
            "project.task",
            &[id],
            RawVals::new().set_cell("date_last_stage_update", stamp),
        )
        .await,
        "date_last_stage_update",
    );
    // a copy is stamped anew
    let copy: Records = tasks(&tx)
        .browse([id])
        .unwrap()
        .call(&mut tx, "copy", (None::<ValueMap>,))
        .await
        .unwrap();
    assert!(matches!(
        copy.cell(&mut tx, "date_last_stage_update").await.unwrap(),
        Cell::DateTime(_)
    ));
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}

#[tokio::test]
async fn a_task_cannot_be_its_own_ancestor() {
    let h = harness().await;
    let mut tx = begin(&h).await;
    let top = task(&mut tx, task_vals("Top")).await;
    let middle = task(
        &mut tx,
        task_vals("Middle").set_cell("parent_id", Cell::Id(top)),
    )
    .await;
    let bottom = task(
        &mut tx,
        task_vals("Bottom").set_cell("parent_id", Cell::Id(middle)),
    )
    .await;
    for (id, parent) in [(top, bottom), (top, top)] {
        assert_refused(
            try_write(
                &mut tx,
                "project.task",
                &[id],
                RawVals::new().set_cell("parent_id", Cell::Id(parent)),
            )
            .await,
            "subtask",
        );
    }
    assert_eq!(task_cell(&mut tx, top, "parent_id").await, Cell::Null);
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}

/// Linking an ancestor as a subtask goes through the subtask's `write` of `parent_id`, so the
/// cycle is refused as when the parent is set directly.
#[tokio::test]
async fn linking_an_ancestor_through_the_subtask_list_is_refused() {
    let h = harness().await;
    let mut tx = begin(&h).await;
    let top = task(&mut tx, task_vals("Top")).await;
    let middle = task(
        &mut tx,
        task_vals("Middle").set_cell("parent_id", Cell::Id(top)),
    )
    .await;
    let bottom = task(
        &mut tx,
        task_vals("Bottom").set_cell("parent_id", Cell::Id(middle)),
    )
    .await;
    for (owner, linked) in [(bottom, top), (middle, top), (top, top)] {
        assert_refused(
            try_write(
                &mut tx,
                "project.task",
                &[owner],
                RawVals::new().set_commands(
                    "child_ids",
                    [Command::link(RecId::from_real(linked).unwrap())],
                ),
            )
            .await,
            "subtask",
        );
    }
    assert_eq!(task_cell(&mut tx, top, "parent_id").await, Cell::Null);
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}

/// A task of a project always has one of its project's stages, so it is always on the project's
/// board: clearing the stage is refused, and a project without stages takes no task until it has
/// one.
#[tokio::test]
async fn a_task_of_a_project_always_has_one_of_its_stages() {
    let h = harness().await;
    let mut tx = begin(&h).await;
    templates(&mut tx).await;
    let (website, stages) = board(&mut tx, "Website").await;
    let bare = project(&mut tx, "Bare").await;
    tx.flush().await.unwrap();
    tx.execute(
        "DELETE FROM project_task_type WHERE project_id = $1",
        &[&bare],
    )
    .await
    .unwrap();
    tx.invalidate_model("project.task.type", None)
        .await
        .unwrap();
    let id = task(
        &mut tx,
        task_vals("On the board").set_cell("project_id", Cell::Id(website)),
    )
    .await;

    // clearing the stage is refused, and the stage stays
    let error = assert_refused(
        try_write(
            &mut tx,
            "project.task",
            &[id],
            RawVals::new().set_cell("stage_id", Cell::Null),
        )
        .await,
        "stage",
    );
    assert_eq!(error.fields(), ["stage_id"], "{error:?}");
    assert_eq!(
        task_cell(&mut tx, id, "stage_id").await,
        Cell::Id(stages[0])
    );
    // an explicitly empty context stage does not leave a new task off the board
    assert_refused(
        tx.savepoint(async |tx| {
            tasks(tx)
                .with_context([("default_stage_id", Value::False)])
                .create(
                    tx,
                    vec![task_vals("No column").set_cell("project_id", Cell::Id(website))],
                )
                .await?;
            tx.flush().await
        })
        .await,
        "stage_id",
    );

    // a project without stages takes no task, created there or moved there
    assert_refused(
        try_task(
            &mut tx,
            task_vals("Nowhere").set_cell("project_id", Cell::Id(bare)),
        )
        .await,
        "add a stage to the project",
    );
    assert_refused(
        try_write(
            &mut tx,
            "project.task",
            &[id],
            RawVals::new().set_cell("project_id", Cell::Id(bare)),
        )
        .await,
        "stage_id",
    );
    assert_eq!(
        task_cell(&mut tx, id, "project_id").await,
        Cell::Id(website)
    );

    // once the project has a stage, the same creation succeeds and starts in it
    let first = stage(&mut tx, "Backlog", 1, false, Some(bare)).await;
    let created = task(
        &mut tx,
        task_vals("Nowhere").set_cell("project_id", Cell::Id(bare)),
    )
    .await;
    assert_eq!(
        task_cell(&mut tx, created, "stage_id").await,
        Cell::Id(first)
    );
    // a task without a project still has no stage
    let loose = task(&mut tx, task_vals("Loose")).await;
    assert_eq!(task_cell(&mut tx, loose, "stage_id").await, Cell::Null);
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}

/// An explicitly empty `default_project_id` (a subtask list of a task outside any project, or a
/// caller that wants a loose subtask) keeps a new subtask out of its parent's project; without
/// the key the subtask takes the parent's project.
#[tokio::test]
async fn an_explicitly_empty_default_project_keeps_a_subtask_out_of_its_parents_project() {
    let h = harness().await;
    let mut tx = begin(&h).await;
    templates(&mut tx).await;
    let acme = partner(&mut tx, "Acme").await;
    let globex = partner(&mut tx, "Globex").await;
    let website = project_for(&mut tx, "Website", acme).await;
    let stages = stage_ids_of(&mut tx, website).await;
    let (mobile, mobile_stages) = board(&mut tx, "Mobile").await;
    let parent = task(
        &mut tx,
        task_vals("Parent")
            .set_cell("project_id", Cell::Id(website))
            .set_cell("partner_id", Cell::Id(globex)),
    )
    .await;
    let child = |name: &'static str| task_vals(name).set_cell("parent_id", Cell::Id(parent));

    // key absent: the parent's project and its first stage
    let id = task(&mut tx, child("Inherits")).await;
    assert_eq!(
        task_cell(&mut tx, id, "project_id").await,
        Cell::Id(website)
    );
    assert_eq!(
        task_cell(&mut tx, id, "stage_id").await,
        Cell::Id(stages[0])
    );

    // key false (both empty forms): no project, no stage, the user's company, the parent's
    // customer
    let expected_company = tx.env().company_id().unwrap().map_or(Cell::Null, Cell::Id);
    for empty in [Value::False, Value::Bool(false)] {
        let id = tasks(&tx)
            .with_context([("default_project_id", empty)])
            .create(&mut tx, vec![child("Loose")])
            .await
            .unwrap()
            .ids()[0];
        assert_eq!(task_cell(&mut tx, id, "project_id").await, Cell::Null);
        assert_eq!(task_cell(&mut tx, id, "stage_id").await, Cell::Null);
        assert_eq!(task_cell(&mut tx, id, "company_id").await, expected_company);
        assert_eq!(task_cell(&mut tx, id, "partner_id").await, Cell::Id(globex));
    }

    // an explicit project still wins over the empty key
    let id = tasks(&tx)
        .with_context([("default_project_id", Value::False)])
        .create(
            &mut tx,
            vec![child("Explicit").set_cell("project_id", Cell::Id(mobile))],
        )
        .await
        .unwrap()
        .ids()[0];
    assert_eq!(task_cell(&mut tx, id, "project_id").await, Cell::Id(mobile));
    assert_eq!(
        task_cell(&mut tx, id, "stage_id").await,
        Cell::Id(mobile_stages[0])
    );

    // the form proposes no project for the parent either, but still its customer
    let values = suggest_in(
        &mut tx,
        &[("default_project_id", Value::False)],
        vec![
            ("name", Value::str("Child")),
            ("parent_id", Value::Int(parent)),
        ],
        "parent_id",
    )
    .await;
    assert!(!values.contains_key("project_id"), "{values:?}");
    assert!(!values.contains_key("stage_id"), "{values:?}");
    assert_eq!(suggested_id(&values, "partner_id"), Some(globex));
    // a context project that is not empty does not keep the parent's project out of a form
    // whose project is empty (the form already holds a context project otherwise)
    for context in [vec![], vec![("default_project_id", Value::Int(mobile))]] {
        let values = suggest_in(
            &mut tx,
            &context,
            vec![
                ("name", Value::str("Child")),
                ("project_id", Value::False),
                ("parent_id", Value::Int(parent)),
            ],
            "parent_id",
        )
        .await;
        assert_eq!(
            suggested_id(&values, "project_id"),
            Some(website),
            "{context:?}"
        );
        assert_eq!(
            suggested_id(&values, "stage_id"),
            Some(stages[0]),
            "{context:?}"
        );
    }
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}

/// A move to another project with an empty stage takes that project's first unfolded stage, as a
/// create with an empty stage does; clearing the stage without a move stays refused.
#[tokio::test]
async fn a_project_move_with_an_empty_stage_takes_the_first_stage() {
    let h = harness().await;
    let mut tx = begin(&h).await;
    templates(&mut tx).await;
    let (website, website_stages) = board(&mut tx, "Website").await;
    let (mobile, mobile_stages) = board(&mut tx, "Mobile").await;
    let id = task(
        &mut tx,
        task_vals("Mover")
            .set_cell("project_id", Cell::Id(website))
            .set_cell("stage_id", Cell::Id(website_stages[1])),
    )
    .await;
    try_write(
        &mut tx,
        "project.task",
        &[id],
        RawVals::new()
            .set_cell("project_id", Cell::Id(mobile))
            .set_cell("stage_id", Cell::Null),
    )
    .await
    .unwrap();
    assert_eq!(task_cell(&mut tx, id, "project_id").await, Cell::Id(mobile));
    assert_eq!(
        task_cell(&mut tx, id, "stage_id").await,
        Cell::Id(mobile_stages[0])
    );
    // the same values from a form (JSON `false`)
    tasks(&tx)
        .browse([id])
        .unwrap()
        .web_call(
            &mut tx,
            "web_save",
            &web_save_vals(vec![
                ("project_id", Value::Int(website)),
                ("stage_id", Value::False),
            ]),
        )
        .await
        .unwrap();
    assert_eq!(
        task_cell(&mut tx, id, "stage_id").await,
        Cell::Id(website_stages[0])
    );
    // the same project again with an empty stage is no move: refused, the stage stays
    assert_refused(
        try_write(
            &mut tx,
            "project.task",
            &[id],
            RawVals::new()
                .set_cell("project_id", Cell::Id(website))
                .set_cell("stage_id", Cell::Null),
        )
        .await,
        "stage_id",
    );
    assert_eq!(
        task_cell(&mut tx, id, "stage_id").await,
        Cell::Id(website_stages[0])
    );
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}

fn obj(entries: impl IntoIterator<Item = (&'static str, Value)>) -> Value {
    let mut map = ValueMap::new();
    for (key, value) in entries {
        map.insert(key.to_owned(), value);
    }
    Value::Map(Arc::new(map))
}

/// The values an `onchange` call on a new task suggests after `changed` was set, or for the first
/// call of a form (no changed field) when it is empty.
async fn suggest(
    tx: &mut Transaction,
    values: Vec<(&'static str, Value)>,
    changed: &str,
) -> ValueMap {
    suggest_in(tx, &[], values, changed).await
}

/// [`suggest`] with the given context keys.
async fn suggest_in(
    tx: &mut Transaction,
    context: &[(&'static str, Value)],
    values: Vec<(&'static str, Value)>,
    changed: &str,
) -> ValueMap {
    let spec = obj([
        "name",
        "project_id",
        "stage_id",
        "milestone_id",
        "partner_id",
        "parent_id",
    ]
    .map(|field| (field, obj([]))));
    let result = tasks(tx)
        .with_context(context.iter().cloned())
        .web_call(
            tx,
            "onchange",
            &obj([
                ("values", obj(values)),
                (
                    "field_names",
                    Value::list((!changed.is_empty()).then(|| Value::str(changed))),
                ),
                ("fields_spec", spec),
            ]),
        )
        .await
        .unwrap();
    let value = result.dict().unwrap().get("value").unwrap();
    match value {
        Value::Map(map) => (*map).clone(),
        other => panic!("onchange value is not a map: {other:?}"),
    }
}

fn suggested_id(values: &ValueMap, field: &str) -> Option<i64> {
    match values.get(field) {
        Some(Value::Int(id)) => Some(*id),
        Some(Value::List(pair)) => match pair.first() {
            Some(Value::Int(id)) => Some(*id),
            _ => None,
        },
        Some(Value::Map(map)) => match map.get("id") {
            Some(Value::Int(id)) => Some(*id),
            _ => None,
        },
        _ => None,
    }
}

#[tokio::test]
async fn the_form_suggests_the_stage_project_and_customer() {
    let h = harness().await;
    let mut tx = begin(&h).await;
    templates(&mut tx).await;
    let acme = partner(&mut tx, "Acme").await;
    let website = project_for(&mut tx, "Website", acme).await;
    let website_stages = stage_ids_of(&mut tx, website).await;
    let (mobile, mobile_stages) = board(&mut tx, "Mobile").await;

    // choosing a project suggests its first stage and its customer
    let values = suggest(
        &mut tx,
        vec![
            ("name", Value::str("New")),
            ("project_id", Value::Int(website)),
        ],
        "project_id",
    )
    .await;
    assert_eq!(suggested_id(&values, "stage_id"), Some(website_stages[0]));
    assert_eq!(suggested_id(&values, "partner_id"), Some(acme));

    // switching project replaces a stage of the other project
    let values = suggest(
        &mut tx,
        vec![
            ("name", Value::str("New")),
            ("project_id", Value::Int(mobile)),
            ("stage_id", Value::Int(website_stages[1])),
        ],
        "project_id",
    )
    .await;
    assert_eq!(suggested_id(&values, "stage_id"), Some(mobile_stages[0]));

    // choosing a parent suggests its project and customer
    let parent = task(
        &mut tx,
        task_vals("Launch").set_cell("project_id", Cell::Id(website)),
    )
    .await;
    let values = suggest(
        &mut tx,
        vec![
            ("name", Value::str("Child")),
            ("parent_id", Value::Int(parent)),
        ],
        "parent_id",
    )
    .await;
    assert_eq!(suggested_id(&values, "project_id"), Some(website));
    assert_eq!(suggested_id(&values, "partner_id"), Some(acme));

    // the form of a new line on the Subtasks page starts with the project of the open task and
    // sends it before that task: the customer of the task goes before the project's
    let globex = partner(&mut tx, "Globex").await;
    for (customer, expected) in [(Value::Int(globex), globex), (Value::False, acme)] {
        let open_task = obj([
            ("id", Value::Bool(false)),
            ("project_id", Value::Int(website)),
            ("partner_id", customer),
        ]);
        let values = suggest_in(
            &mut tx,
            &[("default_project_id", Value::Int(website))],
            vec![
                ("project_id", Value::Int(website)),
                ("parent_id", open_task),
            ],
            "",
        )
        .await;
        assert_eq!(suggested_id(&values, "project_id"), Some(website));
        assert_eq!(suggested_id(&values, "stage_id"), Some(website_stages[0]));
        assert_eq!(suggested_id(&values, "partner_id"), Some(expected));
    }
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}

#[tokio::test]
async fn a_stage_move_writes_a_history_line() {
    let h = harness_with_history().await;
    let mut tx = begin(&h).await;
    templates(&mut tx).await;
    let (website, stages) = board(&mut tx, "Website").await;
    let id = task(
        &mut tx,
        task_vals("Tracked")
            .set_cell("project_id", Cell::Id(website))
            .set_cell("state", text("changes_requested")),
    )
    .await;
    tx.commit().await.unwrap();
    let mut tx = h.begin().await.unwrap();
    try_write(
        &mut tx,
        "project.task",
        &[id],
        RawVals::new().set_cell("stage_id", Cell::Id(stages[1])),
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    let mut tx = h.begin().await.unwrap();
    let lines: Vec<String> = tx
        .query(
            "SELECT tracking::text FROM mail_message WHERE model = 'project.task' \
             AND res_id = $1 AND message_type = 'tracking'",
            &[&id],
        )
        .await
        .unwrap()
        .iter()
        .map(|row| row.get(0))
        .collect();
    assert_eq!(lines.len(), 1, "{lines:?}");
    // the stage, the state reset and the stage time are written together, so one line tracks
    // the stage and the state (the stage time is not tracked)
    assert!(lines[0].contains("\"stage_id\""), "{}", lines[0]);
    assert!(lines[0].contains("\"state\""), "{}", lines[0]);
    assert!(!lines[0].contains("date_last_stage_update"), "{}", lines[0]);
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}

#[tokio::test]
async fn one_create_call_fills_each_task_on_its_own() {
    let h = harness().await;
    let mut tx = begin(&h).await;
    templates(&mut tx).await;
    let acme = partner(&mut tx, "Acme").await;
    let website = project_for(&mut tx, "Website", acme).await;
    let website_stages = stage_ids_of(&mut tx, website).await;
    let (mobile, mobile_stages) = board(&mut tx, "Mobile").await;
    let parent = task(
        &mut tx,
        task_vals("Parent").set_cell("project_id", Cell::Id(mobile)),
    )
    .await;
    let created = tasks(&tx)
        .create(
            &mut tx,
            vec![
                task_vals("Parent only").set_cell("parent_id", Cell::Id(parent)),
                task_vals("Project only").set_cell("project_id", Cell::Id(website)),
                task_vals("Explicit stage")
                    .set_cell("project_id", Cell::Id(website))
                    .set_cell("stage_id", Cell::Id(website_stages[2])),
                task_vals("Nothing"),
                task_vals("Project again").set_cell("project_id", Cell::Id(website)),
                task_vals("Other project").set_cell("project_id", Cell::Id(mobile)),
            ],
        )
        .await
        .unwrap();
    // the records come back in the caller's environment, without the private hierarchy key
    assert!(
        created
            .env()
            .context()
            .get("__project_task_hierarchy_fence")
            .is_none()
    );
    let created = created.ids();
    let expected = [
        (Cell::Id(mobile), Cell::Id(mobile_stages[0]), Cell::Null),
        (
            Cell::Id(website),
            Cell::Id(website_stages[0]),
            Cell::Id(acme),
        ),
        (
            Cell::Id(website),
            Cell::Id(website_stages[2]),
            Cell::Id(acme),
        ),
        (Cell::Null, Cell::Null, Cell::Null),
        (
            Cell::Id(website),
            Cell::Id(website_stages[0]),
            Cell::Id(acme),
        ),
        (Cell::Id(mobile), Cell::Id(mobile_stages[0]), Cell::Null),
    ];
    for (id, (project, stage, customer)) in created.iter().zip(expected) {
        assert_eq!(task_cell(&mut tx, *id, "project_id").await, project, "{id}");
        assert_eq!(task_cell(&mut tx, *id, "stage_id").await, stage, "{id}");
        assert_eq!(
            task_cell(&mut tx, *id, "partner_id").await,
            customer,
            "{id}"
        );
        assert!(matches!(
            task_cell(&mut tx, *id, "date_last_stage_update").await,
            Cell::DateTime(_)
        ));
    }
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}

#[tokio::test]
async fn a_context_parent_gives_its_project_and_customer() {
    let h = harness().await;
    let mut tx = begin(&h).await;
    templates(&mut tx).await;
    let acme = partner(&mut tx, "Acme").await;
    let website = project_for(&mut tx, "Website", acme).await;
    let stages = stage_ids_of(&mut tx, website).await;
    let parent = task(
        &mut tx,
        task_vals("Parent").set_cell("project_id", Cell::Id(website)),
    )
    .await;
    let id = tasks(&tx)
        .with_context([("default_parent_id", Value::Int(parent))])
        .create(&mut tx, vec![task_vals("From the subtask list")])
        .await
        .unwrap()
        .ids()[0];
    assert_eq!(task_cell(&mut tx, id, "parent_id").await, Cell::Id(parent));
    assert_eq!(
        task_cell(&mut tx, id, "project_id").await,
        Cell::Id(website)
    );
    assert_eq!(
        task_cell(&mut tx, id, "stage_id").await,
        Cell::Id(stages[0])
    );
    assert_eq!(task_cell(&mut tx, id, "partner_id").await, Cell::Id(acme));
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}

#[tokio::test]
async fn a_context_default_for_the_stage_time_is_refused() {
    let h = harness().await;
    let mut tx = begin(&h).await;
    let set = tasks(&tx).with_context([(
        "default_date_last_stage_update",
        Value::str("2020-01-01 00:00:00"),
    )]);
    let outcome = tx
        .savepoint(async move |tx| set.create(tx, vec![task_vals("Backdated")]).await)
        .await;
    assert_refused(outcome, "date_last_stage_update");
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}

#[tokio::test]
async fn a_project_move_alone_resets_the_state_and_stamps_the_time() {
    let h = harness().await;
    let mut tx = begin(&h).await;
    templates(&mut tx).await;
    let (website, _) = board(&mut tx, "Website").await;
    let (mobile, mobile_stages) = board(&mut tx, "Mobile").await;
    let bare = project(&mut tx, "Bare").await;
    tx.flush().await.unwrap();
    tx.execute(
        "DELETE FROM project_task_type WHERE project_id = $1",
        &[&bare],
    )
    .await
    .unwrap();
    tx.invalidate_model("project.task.type", None)
        .await
        .unwrap();
    let id = task(
        &mut tx,
        task_vals("Mover")
            .set_cell("project_id", Cell::Id(website))
            .set_cell("state", text("changes_requested")),
    )
    .await;
    tx.flush().await.unwrap();
    tx.execute(
        "UPDATE project_task SET date_last_stage_update = '2020-01-01 00:00:00' WHERE id = $1",
        &[&id],
    )
    .await
    .unwrap();
    tx.invalidate_model("project.task", None).await.unwrap();
    let old = DateTime::parse_odoo("2020-01-01 00:00:00").unwrap();
    try_write(
        &mut tx,
        "project.task",
        &[id],
        RawVals::new().set_cell("project_id", Cell::Id(mobile)),
    )
    .await
    .unwrap();
    assert_eq!(
        task_cell(&mut tx, id, "stage_id").await,
        Cell::Id(mobile_stages[0])
    );
    assert_eq!(task_cell(&mut tx, id, "state").await, text("in_progress"));
    let Cell::DateTime(stamped) = task_cell(&mut tx, id, "date_last_stage_update").await else {
        panic!("a project move stamps the stage time");
    };
    assert!(stamped > old, "{stamped:?}");

    // a project without stages takes no task: the move is refused and the task stays where it
    // was, and a new task there is refused too
    assert_refused(
        try_write(
            &mut tx,
            "project.task",
            &[id],
            RawVals::new().set_cell("project_id", Cell::Id(bare)),
        )
        .await,
        "stage_id",
    );
    assert_eq!(task_cell(&mut tx, id, "project_id").await, Cell::Id(mobile));
    assert_eq!(
        task_cell(&mut tx, id, "stage_id").await,
        Cell::Id(mobile_stages[0])
    );
    assert_refused(
        try_task(
            &mut tx,
            task_vals("Bare task").set_cell("project_id", Cell::Id(bare)),
        )
        .await,
        "stage_id",
    );
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}

#[tokio::test]
async fn the_form_clears_the_stage_and_keeps_a_chosen_project() {
    let h = harness().await;
    let mut tx = begin(&h).await;
    templates(&mut tx).await;
    let acme = partner(&mut tx, "Acme").await;
    let globex = partner(&mut tx, "Globex").await;
    let (website, website_stages) = board(&mut tx, "Website").await;
    let mobile = project_for(&mut tx, "Mobile", globex).await;
    let launch = milestone(&mut tx, "Launch", website).await;

    // clearing the project clears the stage and the milestone, also when there is no stage
    for stage in [Value::Int(website_stages[1]), Value::False] {
        let values = suggest(
            &mut tx,
            vec![
                ("name", Value::str("Loose")),
                ("project_id", Value::False),
                ("stage_id", stage.clone()),
                ("milestone_id", Value::Int(launch)),
            ],
            "project_id",
        )
        .await;
        assert_eq!(values.get("milestone_id"), Some(&Value::False));
        if stage != Value::False {
            assert_eq!(values.get("stage_id"), Some(&Value::False));
        }
    }
    // another project clears a milestone of the old one; the milestone's own project keeps it
    for (project, kept) in [(mobile, false), (website, true)] {
        let values = suggest(
            &mut tx,
            vec![
                ("name", Value::str("Moving")),
                ("project_id", Value::Int(project)),
                ("milestone_id", Value::Int(launch)),
            ],
            "project_id",
        )
        .await;
        assert_eq!(!values.contains_key("milestone_id"), kept, "{values:?}");
    }

    // a parent of another project does not replace the chosen project; its customer is proposed
    let parent = task(
        &mut tx,
        task_vals("Parent")
            .set_cell("project_id", Cell::Id(mobile))
            .set_cell("partner_id", Cell::Id(acme)),
    )
    .await;
    let values = suggest(
        &mut tx,
        vec![
            ("name", Value::str("Child")),
            ("project_id", Value::Int(website)),
            ("stage_id", Value::Int(website_stages[1])),
            ("parent_id", Value::Int(parent)),
        ],
        "parent_id",
    )
    .await;
    assert!(!values.contains_key("project_id"), "{values:?}");
    assert!(!values.contains_key("stage_id"), "{values:?}");
    assert_eq!(suggested_id(&values, "partner_id"), Some(acme));
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}

fn web_save_vals(entries: Vec<(&'static str, Value)>) -> Value {
    obj([("vals", obj(entries)), ("specification", obj([]))])
}

/// Forms and their one2many lines send every field they hold: an empty project, stage or
/// customer counts as not given, so the parent and project still fill them.
#[tokio::test]
async fn empty_values_from_a_form_count_as_not_given() {
    let h = harness().await;
    let mut tx = begin(&h).await;
    templates(&mut tx).await;
    let acme = partner(&mut tx, "Acme").await;
    let website = project_for(&mut tx, "Website", acme).await;
    let stages = stage_ids_of(&mut tx, website).await;
    let parent = task(
        &mut tx,
        task_vals("Parent").set_cell("project_id", Cell::Id(website)),
    )
    .await;
    let empties = || {
        vec![
            ("project_id", Value::False),
            ("stage_id", Value::False),
            ("partner_id", Value::False),
        ]
    };

    // a subtask form with a parent and empty fields
    let mut vals = empties();
    vals.push(("name", Value::str("Form subtask")));
    vals.push(("parent_id", Value::Int(parent)));
    let saved = tasks(&tx)
        .web_call(&mut tx, "web_save", &web_save_vals(vals))
        .await
        .unwrap();
    let Value::List(rows) = &saved else {
        panic!("web_save returns a list: {saved:?}");
    };
    let Ok(Value::Int(sub)) = rows[0].dict().unwrap().get("id") else {
        panic!("no id: {saved:?}");
    };
    for (field, expected) in [
        ("project_id", Cell::Id(website)),
        ("stage_id", Cell::Id(stages[0])),
        ("partner_id", Cell::Id(acme)),
    ] {
        assert_eq!(task_cell(&mut tx, sub, field).await, expected, "{field}");
    }

    // a project form value with an empty stage and customer, through the JSON-2 values path
    let mut values = std::collections::BTreeMap::from([
        ("name".to_owned(), Value::str("JSON task")),
        ("project_id".to_owned(), Value::Int(website)),
    ]);
    values.insert("stage_id".to_owned(), Value::False);
    values.insert("partner_id".to_owned(), Value::False);
    let id = tasks(&tx)
        .create_values(&mut tx, &[values])
        .await
        .unwrap()
        .ids()[0];
    assert_eq!(
        task_cell(&mut tx, id, "stage_id").await,
        Cell::Id(stages[0])
    );
    assert_eq!(task_cell(&mut tx, id, "partner_id").await, Cell::Id(acme));

    // subtasks added on the parent's Subtasks page: one2many create commands with empty fields
    let line = |name: &'static str| {
        let mut entries = empties();
        entries.push(("name", Value::str(name)));
        Value::list([Value::Int(0), Value::Int(0), obj(entries)])
    };
    tasks(&tx)
        .browse([parent])
        .unwrap()
        .web_call(
            &mut tx,
            "web_save",
            &web_save_vals(vec![("child_ids", Value::list([line("Line subtask")]))]),
        )
        .await
        .unwrap();
    // and on a new parent saved together with its subtask
    let saved = tasks(&tx)
        .web_call(
            &mut tx,
            "web_save",
            &web_save_vals(vec![
                ("name", Value::str("New parent")),
                ("project_id", Value::Int(website)),
                ("child_ids", Value::list([line("New line subtask")])),
            ]),
        )
        .await
        .unwrap();
    assert!(matches!(saved, Value::List(_)), "{saved:?}");
    tx.flush().await.unwrap();
    let rows = tx
        .query(
            "SELECT name, project_id::int8, stage_id::int8, partner_id::int8 FROM project_task \
             WHERE name IN ('Line subtask', 'New line subtask') ORDER BY name",
            &[],
        )
        .await
        .unwrap();
    assert_eq!(rows.len(), 2);
    for row in rows {
        let name: String = row.get(0);
        assert_eq!(row.get::<_, Option<i64>>(1), Some(website), "{name}");
        assert_eq!(row.get::<_, Option<i64>>(2), Some(stages[0]), "{name}");
        assert_eq!(row.get::<_, Option<i64>>(3), Some(acme), "{name}");
    }
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}
