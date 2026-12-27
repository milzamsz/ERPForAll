// SPDX-License-Identifier: MIT OR Apache-2.0
//! `project.project`: a body of work for a customer, split into tasks that move through the
//! project's own stages.

use erp_sdk::prelude::*;
use erp_sdk::{Operation, SearchOptions, ValueMap};

use crate::counts::{as_field, count_all_by, count_by};
use crate::{CLOSED_STATES, MailActivityMixin, MailThread};

/// A project. A project with a company is seen only in that company; a project without one is
/// shared by every company.
#[model(
    name = "project.project",
    description = "Project",
    inherit = [MailThread, MailActivityMixin],
    order = "sequence, name, id",
    company_access = direct(field = "company_id", branch = "exact", empty = "allow")
)]
pub struct ProjectProject {
    /// Project name.
    #[field(char, required = true, index = true, string = "Name")]
    pub name: Option<Arc<str>>,
    /// What the project is about.
    #[field(html, string = "Description")]
    pub description: Option<Arc<str>>,
    /// Archived projects leave the default lists and boards.
    #[field(boolean, default = true, string = "Active")]
    pub active: bool,
    /// Project managers configure whether an internal user must follow this project to see it.
    #[field(
        selection,
        selection = [("company", "Company"), ("followers", "Invited followers")],
        default = "company",
        required,
        groups = "project.group_project_manager",
        tracking = true,
        string = "Visibility"
    )]
    pub privacy_visibility: Option<Arc<str>>,
    /// Display order.
    #[field(integer, default = 10, string = "Sequence")]
    pub sequence: i32,
    /// Colour of the project card: an index into the client's palette, 0 is no colour.
    #[field(integer, default = 0, string = "Color")]
    pub color: i32,
    /// The customer the work is for.
    #[field(
        many2one,
        comodel = "res.partner",
        ondelete = "set null",
        index = true,
        tracking = true,
        string = "Customer"
    )]
    pub partner_id: Option<RecId>,
    /// The person responsible for the project.
    #[field(
        many2one,
        comodel = "res.users",
        ondelete = "set null",
        index = true,
        tracking = true,
        string = "Project Manager"
    )]
    pub user_id: Option<RecId>,
    /// Labels.
    #[field(many2many, comodel = "project.tags", string = "Tags")]
    pub tag_ids: Vec<RecId>,
    /// Planned start.
    #[field(date, string = "Start Date")]
    pub date_start: Option<Date>,
    /// Planned end.
    #[field(date, string = "End Date")]
    pub date: Option<Date>,
    /// Empty: the project is shared by every company.
    #[field(many2one, comodel = "res.company", index = true, string = "Company")]
    pub company_id: Option<RecId>,
    /// The project's own stages, copied from the template stages when the project is created. A
    /// copy of the project gets copies of these stages. Declared before `task_ids`: the base
    /// create applies a new record's x2many values in field order, so a new project's stages
    /// exist before its first tasks, which start in the first unfolded one (see the registry
    /// test `the_stages_of_a_new_project_come_before_its_tasks`).
    #[field(
        one2many,
        comodel = "project.task.type",
        inverse_name = "project_id",
        copy = true,
        string = "Stages"
    )]
    pub type_ids: Vec<RecId>,
    /// The project's tasks.
    #[field(
        one2many,
        comodel = "project.task",
        inverse_name = "project_id",
        string = "Tasks"
    )]
    pub task_ids: Vec<RecId>,
    /// Active tasks of the project the user may read.
    #[field(integer, compute = "_compute_task_counts", string = "Task Count")]
    pub task_count: i32,
    /// Active tasks the user may read that are neither done nor cancelled.
    #[field(integer, compute = "_compute_task_counts", string = "Open Tasks")]
    pub open_task_count: i32,
    /// Health status mirrored from the latest project update (or set directly).
    #[field(
        selection,
        selection = [
            ("to_define", "Set Status"),
            ("on_track", "On Track"),
            ("at_risk", "At Risk"),
            ("off_track", "Off Track"),
            ("on_hold", "On Hold"),
            ("done", "Done")
        ],
        default = "to_define",
        required = true,
        copy = false,
        tracking = true,
        string = "Status"
    )]
    pub last_update_status: Option<Arc<str>>,
    /// Completion percentage mirrored from the latest project update (0 to 100).
    #[field(integer, default = 0, copy = false, string = "Progress (%)")]
    pub last_update_progress: i32,
    /// Project milestones.
    #[field(
        one2many,
        comodel = "project.milestone",
        inverse_name = "project_id",
        string = "Milestones"
    )]
    pub milestone_ids: Vec<RecId>,
    /// Number of milestones in this project.
    #[field(
        integer,
        compute = "_compute_milestone_and_update_counts",
        string = "Milestones"
    )]
    pub milestone_count: i32,
    /// Number of reached milestones in this project.
    #[field(
        integer,
        compute = "_compute_milestone_and_update_counts",
        string = "Reached Milestones"
    )]
    pub milestone_reached_count: i32,
    /// Periodic status updates on this project.
    #[field(
        one2many,
        comodel = "project.update",
        inverse_name = "project_id",
        string = "Project Updates"
    )]
    pub update_ids: Vec<RecId>,
    /// Number of status updates recorded for this project.
    #[field(
        integer,
        compute = "_compute_milestone_and_update_counts",
        string = "Updates"
    )]
    pub update_count: i32,
}

/// The fields a template stage passes to its copies.
const STAGE_COPY_FIELDS: [&str; 4] = ["name", "sequence", "fold", "description"];

/// Whether project values give stages of their own. No commands, an empty command list (what a
/// form sends for a project whose stage page was left alone) and commands that only clear the
/// list give none: the project then gets copies of the template stages. A plain list of stage
/// ids (typed values set the field to a `Vec<RecId>`) is a `SET`, as the base create reads it:
/// stages of its own when not empty; NULL is a `CLEAR`.
fn gives_stages(vals: &RawVals) -> bool {
    if let Some(Cell::Ids(ids)) = vals.get("type_ids") {
        return !ids.is_empty();
    }
    vals.commands("type_ids").is_some_and(|commands| {
        commands.iter().any(|command| match command {
            Command::Clear => false,
            Command::Set(ids) => !ids.is_empty(),
            _ => true,
        })
    })
}

/// One `CREATE` command per template stage, in board order, copying its name, sequence, fold
/// and description; empty without template stages. The base create sets the copies' project.
async fn template_stage_commands(env: &Env, tx: &mut Transaction) -> Result<Vec<Command>> {
    let templates = env
        .records("project.task.type")?
        .search_with(
            tx,
            &Domain::field("project_id")?.eq(false),
            &SearchOptions::new()
                .order("sequence, id")
                .fetch_fields(STAGE_COPY_FIELDS),
        )
        .await?;
    let mut commands = Vec::with_capacity(templates.len());
    for template in templates.iter() {
        let mut vals = RawVals::new();
        for field in STAGE_COPY_FIELDS {
            vals.insert(field.into(), template.cell(tx, field).await?);
        }
        commands.push(Command::create(vals));
    }
    Ok(commands)
}

/// Give every value set that carries no stages of its own (see [`gives_stages`]) copies of the
/// template stages as `type_ids` commands, replacing what it gave there (an empty list, a
/// `CLEAR`, an empty `SET`, NULL). Without template stages the values are left alone and the
/// projects start with no stage.
async fn give_template_stages(
    env: &Env,
    tx: &mut Transaction,
    vals_list: &mut [RawVals],
) -> Result<()> {
    if vals_list.iter().all(gives_stages) {
        return Ok(());
    }
    let commands = template_stage_commands(env, tx).await?;
    if commands.is_empty() {
        return Ok(());
    }
    for vals in vals_list.iter_mut().filter(|vals| !gives_stages(vals)) {
        vals.remove("type_ids");
        vals.remove_commands("type_ids");
        vals.insert_commands("type_ids".into(), commands.clone());
    }
    Ok(())
}

/// Whether `vals` give `field`: a cell, or a command list even when it is empty. A given field
/// gets no default, as in the base create.
fn is_given(vals: &RawVals, field: &str) -> bool {
    vals.contains(field) || vals.commands(field).is_some()
}

/// The commands of an x2many default `value` of the projects' `field`, as the base create turns
/// a default into commands: an empty `SET` adds nothing.
fn default_commands(
    projects: &Records,
    comodel: &str,
    field: &str,
    value: &Value,
) -> Result<Vec<Command>> {
    let comodel = projects.env().records(comodel)?;
    let mut commands = projects.commands_from_value(&comodel, field, value)?;
    commands.retain(|command| !matches!(command, Command::Set(ids) if ids.is_empty()));
    Ok(commands)
}

/// The defaults of the fields among `fields` that some value set does not give, in one
/// `default_get` per call; empty when every value set gives them all.
async fn defaults_of(
    projects: &Records,
    tx: &mut Transaction,
    vals_list: &[RawVals],
    fields: &[&str],
) -> Result<ValueMap> {
    let missing: Vec<&str> = fields
        .iter()
        .copied()
        .filter(|field| vals_list.iter().any(|vals| !is_given(vals, field)))
        .collect();
    if missing.is_empty() {
        return Ok(ValueMap::new());
    }
    projects.default_get(tx, &missing).await
}

/// Put the default of `field` in `defaults` (an action context's `default_<field>`, a saved
/// default) into the value sets that do not give `field`, as commands on `comodel`. The base
/// create looks up no default for an x2many field, so the override does; a value set that gives
/// the field, even an empty list or a `CLEAR`, keeps it. Default stages count as the project's
/// own and replace the template copies.
fn apply_default_commands(
    projects: &Records,
    defaults: &ValueMap,
    vals_list: &mut [RawVals],
    field: &'static str,
    comodel: &str,
) -> Result<()> {
    let Some(value) = defaults.get(field) else {
        return Ok(());
    };
    let commands = default_commands(projects, comodel, field, value)?;
    if commands.is_empty() {
        return Ok(());
    }
    for vals in vals_list.iter_mut().filter(|vals| !is_given(vals, field)) {
        vals.insert_commands(field.into(), commands.clone());
    }
    Ok(())
}

/// A saved task named by a `task_ids` command; an unsaved one is refused, whatever the command.
fn saved_task(id: RecId) -> Result<RecId> {
    if id.is_new() {
        return Err(Error::validation(format!(
            "The tasks of a new project (task_ids) can only name saved tasks, not the unsaved \
             task {id:?}: create it with the project instead."
        ))
        .with_fields(["task_ids"]));
    }
    Ok(id)
}

/// Refuse `task_ids` values of new projects that name an unsaved task, or link a task that does
/// not exist, with a message naming the field (the base would fail on them later, when it reads
/// the links). Runs before anything is written; the one2many rules themselves (a line must be
/// linked before it is updated, deleted or unlinked) are the base create's.
async fn check_first_task_ids(
    env: &Env,
    tx: &mut Transaction,
    vals_list: &[RawVals],
) -> Result<()> {
    let mut named: Vec<RecId> = Vec::new();
    for vals in vals_list {
        let set;
        let commands: &[Command] = if let Some(commands) = vals.commands("task_ids") {
            commands
        } else if let Some(Cell::Ids(ids)) = vals.get("task_ids") {
            set = [Command::Set(ids.to_vec())];
            &set
        } else {
            continue;
        };
        for command in commands {
            match command {
                Command::Link(id) => named.push(saved_task(*id)?),
                Command::Set(ids) => {
                    for id in ids {
                        named.push(saved_task(*id)?);
                    }
                }
                Command::Update(id, _) | Command::Delete(id) | Command::Unlink(id) => {
                    saved_task(*id)?;
                }
                Command::Create(_) | Command::Clear => {}
            }
        }
    }
    named.sort_unstable_by_key(|id| id.get());
    named.dedup();
    if named.is_empty() {
        return Ok(());
    }
    let found = env
        .records("project.task")?
        .browse_ids(named.iter().copied())
        .exists(tx)
        .await?;
    let found = found.rec_ids();
    let missing: Vec<i64> = named
        .iter()
        .filter(|id| !found.contains(id))
        .map(|id| id.get())
        .collect();
    if !missing.is_empty() {
        return Err(Error::missing(format!(
            "The tasks of a new project (task_ids) name tasks that do not exist or were deleted: \
             project.task {missing:?}."
        ))
        .with_fields(["task_ids"]));
    }
    Ok(())
}

/// Publish a new row version of each project in `projects` (a no-op update of `write_date`,
/// rows locked in id order).
///
/// A task created in a project, or moved into one, reads the project's company from its snapshot;
/// a company change of the project updates the tasks its own snapshot shows. Both call this, so
/// both write the project row: under repeatable read the later of two concurrent transactions
/// fails with a serialization error (40001) and its unit of work retries against the other's
/// result, instead of committing a task with another company than its project's. Concurrent task
/// creations in one project serialize the same way.
///
/// Lock order: the callers fence after `sup.call`, so a caller that is not authorized never locks
/// a row. A company change of several projects therefore updates the project rows in the ORM's
/// order before this sorted fence, while a batch task creation only fences, in id order; two such
/// transactions in flight together may deadlock, which is retried like a serialization failure.
pub(crate) async fn fence(tx: &mut Transaction, projects: &[i64]) -> Result<()> {
    publish_row_versions(tx, PROJECT_FENCE, projects, "project").await
}

/// [`fence`] for `project_project`.
const PROJECT_FENCE: &str = "WITH locked AS (SELECT id FROM project_project \
     WHERE id = ANY($1::int8[]) ORDER BY id FOR NO KEY UPDATE) \
     UPDATE project_project p SET write_date = p.write_date FROM locked l WHERE p.id = l.id";

/// Run `sql`, an ordered lock-and-update statement like [`PROJECT_FENCE`] taking the ids as `$1`,
/// for the sorted and deduplicated `ids`; a row that does not exist (`what` names the model in
/// the error) is an invariant error.
pub(crate) async fn publish_row_versions(
    tx: &mut Transaction,
    sql: &'static str,
    ids: &[i64],
    what: &str,
) -> Result<()> {
    let mut ids = ids.to_vec();
    ids.sort_unstable();
    ids.dedup();
    if ids.is_empty() {
        return Ok(());
    }
    let changed = tx.execute(sql, &[&ids]).await?;
    if usize::try_from(changed).ok() != Some(ids.len()) {
        return Err(Error::invariant(format!(
            "fencing {} {what} rows updated {changed}",
            ids.len()
        )));
    }
    Ok(())
}

#[methods(ProjectProject, addon = "project")]
impl ProjectProject {
    /// Create the projects with their stages and first tasks in one base create, so the
    /// project's constraints and its create access check see both.
    ///
    /// A project whose values carry no stages gets copies of the template stages, in board
    /// order, as `type_ids` commands (without template stages it starts with none). `type_ids`
    /// is declared before `task_ids`, and the base create applies x2many values in field order:
    /// it creates the stages, then the tasks, each in the project's first unfolded stage as a
    /// task created afterwards, then runs the constraints, the company check and the create
    /// access check on that state.
    ///
    /// The base create looks up no x2many default, so the defaults of `type_ids` and `task_ids`
    /// (an action context's `default_<field>`, a saved default) are put in here, for value sets
    /// that do not give the field; one that does, even with an empty list or a `CLEAR`, keeps it.
    /// Default stages are the project's own and replace the template copies. The tasks are added
    /// with the caller's rights on tasks and without the project's `default_*` context keys;
    /// nothing writes the new project afterwards, so creating a project with its first task
    /// needs the create right on projects and each task command's own right, not the update
    /// right on projects. Copying the template stages needs the create right on stages, as
    /// before.
    #[method(override)]
    async fn create(
        this: &RecordSet<ProjectProject>,
        tx: &mut Transaction,
        mut vals_list: Vec<RawVals>,
        sup: Super,
    ) -> Result<Records> {
        let projects = this.as_records();
        // nothing below runs for a caller who may not create projects (the model right only: an
        // empty set has no record to check)
        projects
            .browse_ids(Vec::<RecId>::new())
            .check_access(tx, Operation::Create)
            .await?;
        let env = this.env();
        let defaults = defaults_of(projects, tx, &vals_list, &["type_ids", "task_ids"]).await?;
        apply_default_commands(
            projects,
            &defaults,
            &mut vals_list,
            "type_ids",
            "project.task.type",
        )?;
        apply_default_commands(
            projects,
            &defaults,
            &mut vals_list,
            "task_ids",
            "project.task",
        )?;
        let skip_templates = match env.context().get("project_skip_default_stages") {
            Some(Value::Bool(true)) => true,
            None | Some(Value::False | Value::Bool(false)) => false,
            Some(_) => {
                return Err(Error::validation(
                    "project_skip_default_stages must be a boolean.",
                ));
            }
        };
        if !skip_templates && crate::settings::auto_copy_default_stages(tx).await? {
            give_template_stages(env, tx, &mut vals_list).await?;
        }
        check_first_task_ids(env, tx, &vals_list).await?;
        // a refused create leaves the caller's transaction usable
        tx.savepoint(async move |tx| {
            let created: Records = sup.call(tx, projects, (vals_list,)).await?;
            Ok(created)
        })
        .await
    }

    /// Write the projects; a new company is passed on to every task of the projects, archived
    /// ones and the ones the caller may not see included, so the tasks stay visible exactly where
    /// their project is. The project rows are fenced first (see [`fence`]), so a task created in
    /// or moved into one of the projects concurrently either is seen here or retries.
    #[method(override)]
    async fn write(
        this: &RecordSet<ProjectProject>,
        tx: &mut Transaction,
        vals: RawVals,
        sup: Super,
    ) -> Result<()> {
        let projects = this.as_records();
        let company = match vals.get("company_id") {
            Some(Cell::Id(id)) => Some(Cell::Id(*id)),
            Some(Cell::Null | Cell::Bool(false)) => Some(Cell::Null),
            Some(other) => {
                return Err(Error::validation(format!(
                    "company_id must be a company id or empty, not {other:?}."
                ))
                .with_fields(["company_id"]));
            }
            None => None,
        };
        let Some(company) = company else {
            return sup.call(tx, projects, (vals,)).await;
        };
        let env = this.env();
        tx.savepoint(async move |tx| {
            // authorizes the caller on the projects before anything below runs
            sup.call(tx, projects, (vals,)).await?;
            let ids: Vec<i64> = projects.rec_ids().iter().map(|id| id.get()).collect();
            if ids.is_empty() {
                return Ok(());
            }
            fence(tx, &ids).await?;
            // Integrity, not access: a task, milestone or update of a project has the project's
            // company, also records a record rule hides from the caller, who was authorized above.
            // The milestones come first: a task and its milestone have the same company.
            for child_model in ["project.milestone", "project.update"] {
                let children = env
                    .sudo(true)
                    .records(child_model)?
                    .search(tx, &Domain::field("project_id")?.in_(ids.clone()))
                    .await?;
                if !children.is_empty() {
                    children
                        .write(tx, RawVals::new().set_cell("company_id", company.clone()))
                        .await?;
                }
            }
            let tasks = env
                .sudo(true)
                .records("project.task")?
                .with_context([("active_test", Value::Bool(false))])
                .search(tx, &Domain::field("project_id")?.in_(ids.clone()))
                .await?;
            if !tasks.is_empty() {
                tasks
                    .write(tx, RawVals::new().set_cell("company_id", company))
                    .await?;
            }
            Ok(())
        })
        .await
    }

    #[compute(
        depends = ["task_ids", "task_ids.state", "task_ids.active"],
        depends_context = ["uid", "allowed_company_ids"]
    )]
    async fn _compute_task_counts(
        this: &RecordSet<ProjectProject>,
        tx: &mut Transaction,
        out: &mut Assign<'_, ProjectProject>,
    ) -> Result<()> {
        let ids: Vec<i64> = this
            .as_records()
            .rec_ids()
            .iter()
            .map(|id| id.get())
            .collect();
        let env = this.env();
        let all = count_by(tx, env, "project.task", "project_id", &ids, None).await?;
        let open = count_by(
            tx,
            env,
            "project.task",
            "project_id",
            &ids,
            Some(Domain::field("state")?.not_in(CLOSED_STATES.to_vec())),
        )
        .await?;
        for (index, id) in ids.iter().enumerate() {
            out.set(
                index,
                ProjectProject::TASK_COUNT,
                as_field(all.get(id).copied().unwrap_or(0), "task")?,
            )?;
            out.set(
                index,
                ProjectProject::OPEN_TASK_COUNT,
                as_field(open.get(id).copied().unwrap_or(0), "open task")?,
            )?;
        }
        Ok(())
    }

    #[compute(
        depends = ["milestone_ids", "milestone_ids.is_reached", "update_ids"],
        depends_context = ["uid", "allowed_company_ids"]
    )]
    async fn _compute_milestone_and_update_counts(
        this: &RecordSet<ProjectProject>,
        tx: &mut Transaction,
        out: &mut Assign<'_, ProjectProject>,
    ) -> Result<()> {
        let ids: Vec<i64> = this
            .as_records()
            .rec_ids()
            .iter()
            .map(|id| id.get())
            .collect();
        let env = this.env();
        let milestones =
            count_all_by(tx, env, "project.milestone", "project_id", &ids, None).await?;
        let reached = count_all_by(
            tx,
            env,
            "project.milestone",
            "project_id",
            &ids,
            Some(Domain::field("is_reached")?.eq(true)),
        )
        .await?;
        let updates = count_all_by(tx, env, "project.update", "project_id", &ids, None).await?;
        for (index, id) in ids.iter().enumerate() {
            out.set(
                index,
                ProjectProject::MILESTONE_COUNT,
                as_field(milestones.get(id).copied().unwrap_or(0), "milestone")?,
            )?;
            out.set(
                index,
                ProjectProject::MILESTONE_REACHED_COUNT,
                as_field(reached.get(id).copied().unwrap_or(0), "reached milestone")?,
            )?;
            out.set(
                index,
                ProjectProject::UPDATE_COUNT,
                as_field(updates.get(id).copied().unwrap_or(0), "update")?,
            )?;
        }
        Ok(())
    }

    /// Open the tasks of this project as a list (with its form), creating new ones in this project.
    #[method]
    #[rpc(effect = read)]
    async fn action_view_tasks(
        this: &RecordSet<ProjectProject>,
        tx: &mut Transaction,
    ) -> Result<Value> {
        let id = this.as_records().ensure_one()?.int()?;
        let label = match this.as_records().cell(tx, "name").await? {
            Cell::Str(name) => format!("{name} — Tasks"),
            _ => "Tasks".to_owned(),
        };
        Ok(Value::Map(Arc::new(ValueMap::from([
            ("type".into(), Value::str("ir.actions.act_window")),
            ("target".into(), Value::str("current")),
            ("name".into(), Value::str(label)),
            ("res_model".into(), Value::str("project.task")),
            (
                "views".into(),
                Value::list([
                    Value::list([Value::Bool(false), Value::str("list")]),
                    Value::list([Value::Bool(false), Value::str("form")]),
                ]),
            ),
            (
                "domain".into(),
                Value::list([Value::list([
                    Value::str("project_id"),
                    Value::str("="),
                    Value::Int(id),
                ])]),
            ),
            (
                "context".into(),
                Value::Map(Arc::new(ValueMap::from([(
                    "default_project_id".into(),
                    Value::Int(id),
                )]))),
            ),
        ]))))
    }

    /// Open the milestones of this project.
    #[method]
    #[rpc(effect = read)]
    async fn action_view_milestones(
        this: &RecordSet<ProjectProject>,
        tx: &mut Transaction,
    ) -> Result<Value> {
        let id = this.as_records().ensure_one()?.int()?;
        let label = match this.as_records().cell(tx, "name").await? {
            Cell::Str(name) => format!("{name} — Milestones"),
            _ => "Milestones".to_owned(),
        };
        Ok(Value::Map(Arc::new(ValueMap::from([
            ("type".into(), Value::str("ir.actions.act_window")),
            ("target".into(), Value::str("current")),
            ("name".into(), Value::str(label)),
            ("res_model".into(), Value::str("project.milestone")),
            (
                "views".into(),
                Value::list([
                    Value::list([Value::Bool(false), Value::str("list")]),
                    Value::list([Value::Bool(false), Value::str("form")]),
                ]),
            ),
            (
                "domain".into(),
                Value::list([Value::list([
                    Value::str("project_id"),
                    Value::str("="),
                    Value::Int(id),
                ])]),
            ),
            (
                "context".into(),
                Value::Map(Arc::new(ValueMap::from([(
                    "default_project_id".into(),
                    Value::Int(id),
                )]))),
            ),
        ]))))
    }

    /// Open the status updates of this project.
    #[method]
    #[rpc(effect = read)]
    async fn action_view_updates(
        this: &RecordSet<ProjectProject>,
        tx: &mut Transaction,
    ) -> Result<Value> {
        let id = this.as_records().ensure_one()?.int()?;
        let label = match this.as_records().cell(tx, "name").await? {
            Cell::Str(name) => format!("{name} — Updates"),
            _ => "Project Updates".to_owned(),
        };
        Ok(Value::Map(Arc::new(ValueMap::from([
            ("type".into(), Value::str("ir.actions.act_window")),
            ("target".into(), Value::str("current")),
            ("name".into(), Value::str(label)),
            ("res_model".into(), Value::str("project.update")),
            (
                "views".into(),
                Value::list([
                    Value::list([Value::Bool(false), Value::str("list")]),
                    Value::list([Value::Bool(false), Value::str("form")]),
                ]),
            ),
            (
                "domain".into(),
                Value::list([Value::list([
                    Value::str("project_id"),
                    Value::str("="),
                    Value::Int(id),
                ])]),
            ),
            (
                "context".into(),
                Value::Map(Arc::new(ValueMap::from([(
                    "default_project_id".into(),
                    Value::Int(id),
                )]))),
            ),
        ]))))
    }
}
