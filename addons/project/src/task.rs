// SPDX-License-Identifier: MIT OR Apache-2.0
//! `project.task`: one piece of work in a project, assigned to people and moved through the
//! project's stages.
//!
//! The create and write overrides are the authority for what a task takes from its parent and
//! project and for what a stage move changes, so forms, the board, imports and JSON-2 calls behave
//! the same; the onchanges only suggest values in the form.

use std::collections::{BTreeMap, BTreeSet};

use erp_sdk::prelude::*;
use erp_sdk::{Operation, ValueMap};

use crate::project::{fence, publish_row_versions};
use crate::stage::first_stage;
use crate::{CLOSED_STATES, MailActivityMixin, MailThread};

/// Fields only the server writes.
const MANAGED: &[&str] = &["date_last_stage_update"];

/// Private context key: true while a task `write` changes `parent_id`, so the hierarchy
/// constraint fences the ancestors it walked. A `create` or `write` through the model always
/// sets it (false on create), overriding any caller value. Paths that skip these overrides (a
/// batch upsert runs the constraints in the caller's environment) pass the caller's context
/// through: there the key is absent unless the caller set it, and then only fences more rows.
const HIERARCHY_FENCE: &str = "__project_task_hierarchy_fence";

/// The ordered lock-and-update statement of [`crate::project::fence`], on `project_task`.
const TASK_FENCE: &str = "WITH locked AS (SELECT id FROM project_task \
     WHERE id = ANY($1::int8[]) ORDER BY id FOR NO KEY UPDATE) \
     UPDATE project_task t SET write_date = t.write_date FROM locked l WHERE t.id = l.id";

/// A task. A task of a project has its project's company; a task without a project has a company
/// of its own, by default the creating user's current one. A task without a company is shared by
/// every company.
#[model(
    name = "project.task",
    description = "Task",
    inherit = [MailThread, MailActivityMixin],
    order = "priority desc, sequence, id desc",
    company_access = direct(field = "company_id", branch = "exact", empty = "allow")
)]
pub struct ProjectTask {
    /// Task title.
    #[field(char, required = true, index = true, string = "Title")]
    pub name: Option<Arc<str>>,
    /// What has to be done.
    #[field(html, string = "Description")]
    pub description: Option<Arc<str>>,
    /// Archived tasks leave the default lists and boards.
    #[field(boolean, default = true, string = "Active")]
    pub active: bool,
    /// Order inside a stage.
    #[field(integer, default = 10, string = "Sequence")]
    pub sequence: i32,
    /// Colour of the task card: an index into the client's palette, 0 is no colour.
    #[field(integer, default = 0, string = "Color")]
    pub color: i32,
    /// A project that still holds tasks cannot be deleted: archive it, or move or delete its
    /// tasks first.
    #[field(
        many2one,
        comodel = "project.project",
        ondelete = "restrict",
        index = true,
        tracking = true,
        string = "Project"
    )]
    pub project_id: Option<RecId>,
    /// One of the project's stages, so every task of a project is on the project's board; empty
    /// for a task without a project. A project without stages takes no tasks: add a stage first.
    /// A stage that tasks still use cannot be deleted.
    #[field(
        many2one,
        comodel = "project.task.type",
        ondelete = "restrict",
        index = true,
        tracking = true,
        string = "Stage"
    )]
    pub stage_id: Option<RecId>,
    /// The people working on the task. Whoever reads the task sees their names, although only
    /// administrators read user accounts.
    #[field(
        many2many,
        comodel = "res.users",
        relation = "project_task_user_rel",
        column1 = "task_id",
        column2 = "user_id",
        bypass_search_access,
        tracking = true,
        string = "Assignees"
    )]
    pub user_ids: Vec<RecId>,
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
    /// Labels.
    #[field(many2many, comodel = "project.tags", string = "Tags")]
    pub tag_ids: Vec<RecId>,
    /// Important tasks come first.
    #[field(
        selection,
        selection = [("0", "Normal"), ("1", "Important")],
        default = "0",
        required = true,
        index = true,
        tracking = true,
        string = "Priority"
    )]
    pub priority: Option<Arc<str>>,
    /// Where the work stands. A stage move puts an open task back to In Progress.
    #[field(
        selection,
        selection = [
            ("in_progress", "In Progress"),
            ("changes_requested", "Changes Requested"),
            ("approved", "Approved"),
            ("waiting", "Waiting"),
            ("done", "Done"),
            ("cancelled", "Cancelled")
        ],
        default = "in_progress",
        required = true,
        index = true,
        tracking = true,
        string = "Status"
    )]
    pub state: Option<Arc<str>>,
    /// Planned start date (paired with `date_deadline` for Gantt / Planning timelines).
    #[field(date, index = true, tracking = true, string = "Start Date")]
    pub planned_date_begin: Option<Date>,
    /// Due date.
    #[field(date, index = true, tracking = true, string = "Deadline")]
    pub date_deadline: Option<Date>,
    /// Estimated effort in hours for planning and workload tracking.
    #[field(float, digits = (8, 2), default = 0.0, string = "Allocated Time (h)")]
    pub allocated_hours: Decimal,
    /// Optional milestone of the task's project.
    #[field(
        many2one,
        comodel = "project.milestone",
        ondelete = "set null",
        index = true,
        tracking = true,
        string = "Milestone"
    )]
    pub milestone_id: Option<RecId>,
    /// Predecessor tasks that must finish before this task can proceed.
    #[field(
        many2many,
        comodel = "project.task",
        relation = "project_task_dependency_rel",
        column1 = "task_id",
        column2 = "depends_on_id",
        string = "Blocked By"
    )]
    pub depend_on_ids: Vec<RecId>,
    /// `blocked` while the task and one of its active predecessors are open, whether or not the
    /// user may read that predecessor. It informs; the task can still move and finish.
    #[field(
        selection,
        selection = [("blocked", "Blocked")],
        compute = "_compute_dependency_state",
        compute_sudo,
        string = "Dependencies"
    )]
    pub dependency_state: Option<Arc<str>>,
    /// The task this one is a subtask of. Deleting the parent keeps its subtasks as tasks of
    /// their own.
    #[field(
        many2one,
        comodel = "project.task",
        ondelete = "set null",
        index = true,
        string = "Parent Task"
    )]
    pub parent_id: Option<RecId>,
    /// Subtasks.
    #[field(
        one2many,
        comodel = "project.task",
        inverse_name = "parent_id",
        string = "Subtasks"
    )]
    pub child_ids: Vec<RecId>,
    /// The company that sees the task. A task of a project always has its project's company (set
    /// on create, when the task moves to another project and when the project changes company);
    /// a task without a project gets the creating user's current company. Empty: the task is
    /// shared by every company.
    #[field(many2one, comodel = "res.company", index = true, string = "Company")]
    pub company_id: Option<RecId>,
    /// When the task entered its current stage. Set by the server on create and on every stage
    /// move.
    #[field(datetime, readonly = true, copy = false, string = "Last Stage Update")]
    pub date_last_stage_update: Option<DateTime>,
}

/// Refuse values for the fields only the server writes: in `vals`, and on create also as a
/// `default_<field>` context key.
fn refuse_managed(env: &Env, vals: &RawVals, creating: bool) -> Result<()> {
    for field in MANAGED {
        if vals.contains(field)
            || (creating && env.context().get(&format!("default_{field}")).is_some())
        {
            return Err(Error::validation(format!(
                "Projects maintain {field} themselves: it is set when a task enters a stage."
            ))
            .with_fields([*field]));
        }
    }
    Ok(())
}

/// A many2one cell as an optional id: `false` and NULL are both empty.
fn optional_id(cell: &Cell, field: &str) -> Result<Option<i64>> {
    match cell {
        Cell::Id(id) => Ok(Some(*id)),
        Cell::Null | Cell::Bool(false) => Ok(None),
        other => Err(Error::validation(format!(
            "{field} must be a record id or empty, not {other:?}."
        ))
        .with_fields([field])),
    }
}

/// The id a `default_<field>` context key holds, if any (`false` holds none).
fn context_id(env: &Env, field: &str) -> Result<Option<i64>> {
    match env.context().get(&format!("default_{field}")) {
        None | Some(Value::False | Value::Bool(false)) => Ok(None),
        Some(Value::Int(id)) => Ok(Some(id)),
        Some(other) => Err(Error::validation(format!(
            "The context key default_{field} must be a record id, not {other:?}."
        ))),
    }
}

/// Whether the context carries a `default_<field>` key (even an empty one).
fn has_default(env: &Env, field: &str) -> bool {
    env.context().get(&format!("default_{field}")).is_some()
}

/// Whether a task state is one of [`CLOSED_STATES`].
fn is_closed(state: &Cell) -> bool {
    matches!(state, Cell::Str(s) if CLOSED_STATES.contains(&s.as_ref()))
}

/// The id held by the many2one `field` of one record, if any.
async fn field_id(tx: &mut Transaction, record: &Records, field: &str) -> Result<Option<i64>> {
    optional_id(&record.cell(tx, field).await?, field)
}

/// Whether `task`, moving to `project`, has a milestone that is not one of that project.
async fn leaves_milestone(
    tx: &mut Transaction,
    task: &Records,
    project: Option<i64>,
) -> Result<bool> {
    let Some(milestone) = field_id(tx, task, "milestone_id").await? else {
        return Ok(false);
    };
    let Some(project) = project else {
        return Ok(true);
    };
    let own = Domain::field("id")?.eq(milestone) & Domain::field("project_id")?.eq(project);
    let milestones = task.env().records("project.milestone")?;
    Ok(milestones.search_count(tx, &own, None).await? == 0)
}

/// The company of `project` (empty for a shared project).
async fn project_company(env: &Env, tx: &mut Transaction, project: i64) -> Result<Option<i64>> {
    field_id(
        tx,
        &env.records("project.project")?.browse([project])?,
        "company_id",
    )
    .await
}

/// What a new task takes from its project, read once per project in one `create` call.
#[derive(Clone, Copy)]
struct ProjectFacts {
    first_stage: Option<i64>,
    customer: Option<i64>,
    company: Option<i64>,
}

/// The projects already read during one task `create` call.
#[derive(Default)]
struct ProjectCache {
    facts: BTreeMap<i64, ProjectFacts>,
    saved_project: Option<Option<i64>>,
}

impl ProjectCache {
    /// Resolve the same saved default that base create uses, once per batch.
    async fn saved_project(&mut self, env: &Env, tx: &mut Transaction) -> Result<Option<i64>> {
        if let Some(project) = self.saved_project {
            return Ok(project);
        }
        let defaults = env
            .records("project.task")?
            .default_get(tx, &["project_id"])
            .await?;
        let project = match defaults.get("project_id") {
            None | Some(Value::False | Value::Bool(false)) => None,
            Some(Value::Int(id)) => Some(*id),
            Some(_) => {
                return Err(Error::validation(
                    "The default project must be a record id.",
                ));
            }
        };
        self.saved_project = Some(project);
        Ok(project)
    }

    /// The facts of `project`, read on the first request.
    async fn get(&mut self, env: &Env, tx: &mut Transaction, project: i64) -> Result<ProjectFacts> {
        if let Some(facts) = self.facts.get(&project) {
            return Ok(*facts);
        }
        let record = env.records("project.project")?.browse([project])?;
        let facts = ProjectFacts {
            first_stage: first_stage(env, tx, project).await?,
            customer: field_id(tx, &record, "partner_id").await?,
            company: field_id(tx, &record, "company_id").await?,
        };
        self.facts.insert(project, facts);
        Ok(facts)
    }
}

/// The fields a new task may take from its parent or project. An empty value given for one of
/// them (as a form sends for a field the user left empty) counts as not given.
const INHERITED: [&str; 3] = ["project_id", "partner_id", "stage_id"];

/// Fill what a new task takes from its parent and project: project (explicit value, else the
/// `default_project_id` context, even an empty one, else the parent's), customer (explicit or
/// context value, else the parent's, else the project's), stage (explicit or context value, else
/// the project's first unfolded stage) and company (the project's; without a project an explicit
/// or context value, else the user's current company).
async fn complete_new_task(
    env: &Env,
    tx: &mut Transaction,
    vals: &mut RawVals,
    cache: &mut ProjectCache,
) -> Result<()> {
    let project_given = vals.contains("project_id");
    for field in INHERITED {
        if let Some(cell) = vals.get(field)
            && optional_id(cell, field)?.is_none()
        {
            vals.remove(field);
        }
    }
    let parent = match vals.get("parent_id") {
        Some(cell) => optional_id(cell, "parent_id")?,
        None => context_id(env, "parent_id")?,
    };
    let parent = match parent {
        Some(id) => Some(env.records("project.task")?.browse([id])?),
        None => None,
    };
    let project = match vals.get("project_id") {
        Some(cell) => optional_id(cell, "project_id")?,
        // an explicitly empty context project keeps the task out of the parent's project
        None if has_default(env, "project_id") => context_id(env, "project_id")?,
        None => match &parent {
            Some(parent) => field_id(tx, parent, "project_id").await?,
            None if !project_given => cache.saved_project(env, tx).await?,
            None => None,
        },
    };
    let facts = match project {
        Some(id) => Some(cache.get(env, tx, id).await?),
        None => None,
    };
    // Pin the decision, including a deliberately empty project, before base defaults run.
    vals.insert("project_id".into(), project.map_or(Cell::Null, Cell::Id));
    if !vals.contains("partner_id") && !has_default(env, "partner_id") {
        let mut customer = match &parent {
            Some(parent) => field_id(tx, parent, "partner_id").await?,
            None => None,
        };
        if customer.is_none() {
            customer = facts.and_then(|facts| facts.customer);
        }
        if let Some(id) = customer {
            vals.insert("partner_id".into(), Cell::Id(id));
        }
    }
    if !vals.contains("stage_id")
        && !has_default(env, "stage_id")
        && let Some(stage) = facts.and_then(|facts| facts.first_stage)
    {
        vals.insert("stage_id".into(), Cell::Id(stage));
    }
    match facts {
        // an explicit other company is refused by `_check_company_project`
        Some(facts) => {
            let given = match vals.get("company_id") {
                Some(cell) => optional_id(cell, "company_id")?,
                None => None,
            };
            if given.is_none() {
                vals.insert(
                    "company_id".into(),
                    facts.company.map_or(Cell::Null, Cell::Id),
                );
            }
        }
        None => {
            if !vals.contains("company_id")
                && !has_default(env, "company_id")
                && let Some(company) = env.company_id()?
            {
                vals.insert("company_id".into(), Cell::Id(company));
            }
        }
    }
    Ok(())
}

#[methods(ProjectTask, addon = "project")]
impl ProjectTask {
    #[compute(depends = [
        "state",
        "depend_on_ids",
        "depend_on_ids.state",
        "depend_on_ids.active"
    ])]
    fn _compute_dependency_state(batch: &mut Batch<'_, ProjectTask>) -> Result<()> {
        let open = |state: &Option<Arc<str>>| {
            !state
                .as_deref()
                .is_some_and(|state| CLOSED_STATES.contains(&state))
        };
        for i in batch.indices() {
            let predecessors = batch.get(i, ProjectTask::DEPEND_ON_IDS)?;
            let blocked = open(&batch.get(i, ProjectTask::STATE)?)
                && batch
                    .values_of(ProjectTask::STATE, &predecessors)?
                    .iter()
                    .zip(batch.values_of(ProjectTask::ACTIVE, &predecessors)?)
                    .any(|(state, active)| active && open(state));
            batch.set(
                i,
                ProjectTask::DEPENDENCY_STATE,
                blocked.then(|| Arc::from("blocked")),
            )?;
        }
        Ok(())
    }

    /// A new task's company in the form: the `default_project_id` project's company, else the
    /// user's current company; plus an optional default deadline offset from Project settings.
    #[method(override)]
    async fn default_get(
        this: &RecordSet<ProjectTask>,
        tx: &mut Transaction,
        fields: Vec<String>,
        sup: Super,
    ) -> Result<ValueMap> {
        let mut vals: ValueMap = sup.call(tx, this.as_records(), (fields.clone(),)).await?;
        let env = this.env();
        if fields.iter().any(|field| field == "company_id") && !vals.contains_key("company_id") {
            let company = match context_id(env, "project_id")? {
                Some(project) => project_company(env, tx, project).await?,
                None => env.company_id()?,
            };
            vals.insert(
                "company_id".into(),
                company.map_or(Value::False, Value::Int),
            );
        }
        if fields.iter().any(|field| field == "date_deadline")
            && !vals.contains_key("date_deadline")
        {
            let days = crate::settings::default_deadline_days(tx).await?;
            if days > 0 {
                let today = Date::context_today_at(env.tz(), DateTime::now())
                    .map_err(|e| Error::internal(e.message().to_owned()))?;
                vals.insert(
                    "date_deadline".into(),
                    Value::Date(Date::from_days(today.days() + days)),
                );
            }
        }
        Ok(vals)
    }

    /// Create the tasks after filling what each takes from its parent and project (see
    /// [`complete_new_task`]), and stamp when each entered its stage. The projects are read once
    /// per call, however many tasks share them, and fenced once the tasks exist (see
    /// [`fence`]): a concurrent company change of one of them makes one of the two retry.
    #[method(override)]
    async fn create(
        this: &RecordSet<ProjectTask>,
        tx: &mut Transaction,
        mut vals_list: Vec<RawVals>,
        sup: Super,
    ) -> Result<Records> {
        let env = this.env();
        let now = DateTime::now();
        let mut cache = ProjectCache::default();
        for vals in &mut vals_list {
            refuse_managed(env, vals, true)?;
            complete_new_task(env, tx, vals, &mut cache).await?;
            vals.insert("date_last_stage_update".into(), Cell::DateTime(now));
        }
        // a new task is nobody's ancestor yet: creating one never fences the hierarchy
        let operation = this.with_context([(HIERARCHY_FENCE, Value::Bool(false))]);
        let created: Records = sup.call(tx, operation.as_records(), (vals_list,)).await?;
        let projects: Vec<i64> = cache.facts.keys().copied().collect();
        fence(tx, &projects).await?;
        // the private key stays inside this call
        Ok(created.with_env(env.clone()))
    }

    /// Write the tasks. A move to another project without a stage, or with an empty one (as on
    /// create), puts the task in that project's first unfolded stage (none without a project);
    /// clearing the stage without a project move is refused by
    /// [`ProjectTask::_check_stage_project`]. A move also gives the task the project's
    /// company, and clears a milestone of another project unless the write names one; a real
    /// stage change stamps the stage time and puts an open task back to In Progress unless the
    /// same write sets the state. Several tasks moving at once are written
    /// one by one inside one savepoint: all or none. A task entering a project fences the project
    /// (see [`fence`]); a new parent fences the parent's ancestors (see
    /// [`ProjectTask::_check_parent_recursion`]).
    #[method(override)]
    async fn write(
        this: &RecordSet<ProjectTask>,
        tx: &mut Transaction,
        mut vals: RawVals,
        sup: Super,
    ) -> Result<()> {
        refuse_managed(this.env(), &vals, false)?;
        let operation =
            this.with_context([(HIERARCHY_FENCE, Value::Bool(vals.contains("parent_id")))]);
        let tasks = operation.as_records();
        if tasks.is_empty() || !(vals.contains("stage_id") || vals.contains("project_id")) {
            return sup.call(tx, tasks, (vals,)).await;
        }
        let env = operation.env();
        tx.savepoint(async move |tx| {
            if tasks.len() > 1 {
                // each task has its own project and stage: move them one by one, all or none
                for task in tasks.iter() {
                    task.write(tx, vals.clone()).await?;
                }
                return Ok(());
            }
            let mut entered = None;
            if let Some(cell) = vals.get("project_id") {
                let project = optional_id(cell, "project_id")?;
                if project != field_id(tx, tasks, "project_id").await? {
                    entered = project;
                    let stage_given = match vals.get("stage_id") {
                        Some(cell) => optional_id(cell, "stage_id")?.is_some(),
                        None => false,
                    };
                    if !stage_given {
                        let stage = match project {
                            Some(id) => first_stage(env, tx, id).await?,
                            None => None,
                        };
                        vals.insert("stage_id".into(), stage.map_or(Cell::Null, Cell::Id));
                    }
                    if !vals.contains("milestone_id")
                        && leaves_milestone(tx, tasks, project).await?
                    {
                        vals.insert("milestone_id".into(), Cell::Null);
                    }
                    let given = match vals.get("company_id") {
                        Some(cell) => optional_id(cell, "company_id")?,
                        None => None,
                    };
                    // an explicit other company is refused by `_check_company_project`; a task
                    // leaving every project keeps its company
                    if given.is_none()
                        && let Some(id) = project
                    {
                        let company = project_company(env, tx, id).await?;
                        vals.insert("company_id".into(), company.map_or(Cell::Null, Cell::Id));
                    }
                }
            }
            if let Some(cell) = vals.get("stage_id") {
                let stage = optional_id(cell, "stage_id")?;
                if stage != field_id(tx, tasks, "stage_id").await? {
                    vals.insert(
                        "date_last_stage_update".into(),
                        Cell::DateTime(DateTime::now()),
                    );
                    if !vals.contains("state") && !is_closed(&tasks.cell(tx, "state").await?) {
                        vals.insert("state".into(), Cell::Str("in_progress".into()));
                    }
                }
            }
            sup.call(tx, tasks, (vals,)).await?;
            if let Some(project) = entered {
                fence(tx, &[project]).await?;
            }
            Ok(())
        })
        .await
    }

    /// A task of a project uses one of that project's stages, so it is on the project's board; a
    /// task without a project has none.
    #[constrains("stage_id", "project_id")]
    async fn _check_stage_project(
        this: &RecordSet<ProjectTask>,
        tx: &mut Transaction,
    ) -> Result<()> {
        let stages = this.env().records("project.task.type")?;
        for task in this.as_records().iter() {
            let Some(stage) = field_id(tx, &task, "stage_id").await? else {
                if field_id(tx, &task, "project_id").await?.is_some() {
                    return Err(Error::validation(
                        "A task of a project needs one of the project's stages (stage_id): \
                         choose a stage, or add a stage to the project first.",
                    )
                    .with_fields(["stage_id"]));
                }
                continue;
            };
            let Some(project) = field_id(tx, &task, "project_id").await? else {
                return Err(Error::validation(
                    "A task without a project has no stage, because every stage belongs to one \
                     project: set the project first or clear the stage (stage_id).",
                )
                .with_fields(["stage_id"]));
            };
            let owner = field_id(tx, &stages.browse([stage])?, "project_id").await?;
            if owner != Some(project) {
                return Err(Error::validation(
                    "The stage (stage_id) of a task must be one of its project's own stages.",
                )
                .with_fields(["stage_id"]));
            }
        }
        Ok(())
    }

    /// A task of a project has the project's company.
    #[constrains("company_id", "project_id")]
    async fn _check_company_project(
        this: &RecordSet<ProjectTask>,
        tx: &mut Transaction,
    ) -> Result<()> {
        let env = this.env();
        let mut companies: BTreeMap<i64, Option<i64>> = BTreeMap::new();
        for task in this.as_records().iter() {
            let Some(project) = field_id(tx, &task, "project_id").await? else {
                continue;
            };
            let expected = match companies.get(&project) {
                Some(company) => *company,
                None => {
                    let company = project_company(env, tx, project).await?;
                    companies.insert(project, company);
                    company
                }
            };
            if field_id(tx, &task, "company_id").await? != expected {
                return Err(Error::validation(
                    "A task of a project has the project's company (company_id): change the \
                     project's company, or move the task out of the project first.",
                )
                .with_fields(["company_id"]));
            }
        }
        Ok(())
    }

    /// A task is never its own subtask, directly or through other subtasks.
    ///
    /// During a `write` of `parent_id` the ancestors walked get a new row version (see
    /// [`HIERARCHY_FENCE`]): two concurrent re-parentings that close a cycle together each write
    /// the task the other walked through, so one of them fails with a serialization failure or a
    /// deadlock (when both are still in flight), both retried, and its retry sees the cycle.
    #[constrains("parent_id")]
    async fn _check_parent_recursion(
        this: &RecordSet<ProjectTask>,
        tx: &mut Transaction,
    ) -> Result<()> {
        let fenced = match this.env().context().get(HIERARCHY_FENCE) {
            Some(Value::Bool(fenced)) => fenced,
            // a create, or a direct check: nothing below a new task to protect
            None => false,
            Some(other) => {
                return Err(Error::programming(format!(
                    "the context key {HIERARCHY_FENCE} must be a boolean, not {other:?}"
                )));
            }
        };
        let tasks = this.env().records("project.task")?;
        let mut ancestors = BTreeSet::new();
        for id in this.as_records().rec_ids() {
            let start = id.get();
            let mut seen = BTreeSet::from([start]);
            let mut cursor = start;
            while let Some(parent) = field_id(tx, &tasks.browse([cursor])?, "parent_id").await? {
                if !seen.insert(parent) {
                    return Err(Error::validation(
                        "A task cannot be its own subtask, directly or through other subtasks.",
                    )
                    .with_fields(["parent_id"]));
                }
                ancestors.insert(parent);
                cursor = parent;
            }
        }
        if fenced && !ancestors.is_empty() {
            let ancestors: Vec<i64> = ancestors.into_iter().collect();
            publish_row_versions(tx, TASK_FENCE, &ancestors, "task").await?;
        }
        Ok(())
    }

    /// Planned start date cannot be after deadline, and allocated hours cannot be negative.
    #[constrains("planned_date_begin", "date_deadline", "allocated_hours")]
    async fn _check_planning_bounds(
        this: &RecordSet<ProjectTask>,
        tx: &mut Transaction,
    ) -> Result<()> {
        for task in this.as_records().iter() {
            if let (Cell::Date(start), Cell::Date(end)) = (
                task.cell(tx, "planned_date_begin").await?,
                task.cell(tx, "date_deadline").await?,
            ) && start > end
            {
                return Err(Error::validation(
                    "Start Date (planned_date_begin) cannot be after Deadline (date_deadline).",
                )
                .with_fields(["planned_date_begin", "date_deadline"]));
            }
            let hours = match task.cell(tx, "allocated_hours").await? {
                Cell::Float(v) => v,
                Cell::Decimal(d) => d.to_string().parse::<f64>().unwrap_or(0.0),
                Cell::Int(v) => v as f64,
                _ => 0.0,
            };
            if hours < 0.0 {
                return Err(Error::validation("Allocated Time (h) cannot be negative.")
                    .with_fields(["allocated_hours"]));
            }
        }
        Ok(())
    }

    /// A task's milestone must belong to the task's project.
    #[constrains("milestone_id", "project_id")]
    async fn _check_milestone_project(
        this: &RecordSet<ProjectTask>,
        tx: &mut Transaction,
    ) -> Result<()> {
        let milestones = this.env().records("project.milestone")?;
        for task in this.as_records().iter() {
            let Some(milestone) = field_id(tx, &task, "milestone_id").await? else {
                continue;
            };
            let Some(project) = field_id(tx, &task, "project_id").await? else {
                return Err(Error::validation(
                    "A task without a project cannot belong to a milestone.",
                )
                .with_fields(["milestone_id"]));
            };
            let owner = field_id(tx, &milestones.browse([milestone])?, "project_id").await?;
            if owner != Some(project) {
                return Err(Error::validation(
                    "The milestone (milestone_id) of a task must belong to the task's project.",
                )
                .with_fields(["milestone_id"]));
            }
        }
        Ok(())
    }

    /// A task cannot block itself directly or transitively.
    #[constrains("depend_on_ids")]
    async fn _check_dependency_recursion(
        this: &RecordSet<ProjectTask>,
        tx: &mut Transaction,
    ) -> Result<()> {
        let tasks = this.env().records("project.task")?;
        for id in this.as_records().rec_ids() {
            let start = id.get();
            let mut visited = BTreeSet::new();
            let mut stack = vec![start];
            while let Some(cur) = stack.pop() {
                let deps = tasks.browse([cur])?.related(tx, "depend_on_ids").await?;
                for dep in deps.rec_ids() {
                    let dep_id = dep.get();
                    if dep_id == start {
                        return Err(Error::validation(
                            "A task cannot depend on itself, directly or through another task.",
                        )
                        .with_fields(["depend_on_ids"]));
                    }
                    if visited.insert(dep_id) {
                        stack.push(dep_id);
                    }
                }
            }
        }
        Ok(())
    }

    /// Choosing a project suggests its first stage (when the current stage is not one of the
    /// project's), its company, and, when the task has no customer, the parent's or else the
    /// project's. Clearing the project clears the stage. A milestone of another project is cleared.
    #[onchange("project_id")]
    async fn _onchange_project(
        this: &RecordSet<ProjectTask>,
        tx: &mut Transaction,
    ) -> Result<OnchangeResult> {
        let task = this.as_records();
        let env = this.env();
        let stage = task.related(tx, "stage_id").await?;
        let project = field_id(tx, task, "project_id").await?;
        let mut result = OnchangeResult::none();
        if leaves_milestone(tx, task, project).await? {
            result = result.value("milestone_id", Value::False);
        }
        let Some(project) = project else {
            if !stage.is_empty() {
                result = result.value("stage_id", Value::False);
            }
            return Ok(result);
        };
        if stage.is_empty() || field_id(tx, &stage, "project_id").await? != Some(project) {
            let first = first_stage(env, tx, project).await?;
            result = result.value("stage_id", first.map_or(Value::False, Value::Int));
        }
        let record = env.records("project.project")?.browse([project])?;
        let company = field_id(tx, &record, "company_id").await?;
        result = result.value("company_id", company.map_or(Value::False, Value::Int));
        if field_id(tx, task, "partner_id").await?.is_none() {
            // a new line sends its project before its parent; an assignee may not see the parent
            let parent = task.related(tx, "parent_id").await?;
            let parent = parent.filtered_access(tx, Operation::Read).await?;
            let mut customer = field_id(tx, &parent, "partner_id").await?;
            if customer.is_none() {
                customer = field_id(tx, &record, "partner_id").await?;
            }
            if let Some(id) = customer {
                result = result.value("partner_id", Value::Int(id));
            }
        }
        Ok(result)
    }

    /// Choosing a parent suggests its project (with that project's first stage and company) when
    /// the task has none and the context does not hold an explicitly empty default project, and
    /// its customer, else the project's, when the task has none.
    #[onchange("parent_id")]
    async fn _onchange_parent(
        this: &RecordSet<ProjectTask>,
        tx: &mut Transaction,
    ) -> Result<OnchangeResult> {
        let task = this.as_records();
        let env = this.env();
        let parent = task.related(tx, "parent_id").await?;
        if parent.is_empty() {
            return Ok(OnchangeResult::none());
        }
        let mut result = OnchangeResult::none();
        let mut project = field_id(tx, task, "project_id").await?;
        // only an explicitly empty context project keeps the parent's project out
        let kept_out = has_default(env, "project_id") && context_id(env, "project_id")?.is_none();
        if project.is_none()
            && !kept_out
            && let Some(id) = field_id(tx, &parent, "project_id").await?
        {
            project = Some(id);
            result = result.value("project_id", Value::Int(id));
            let first = first_stage(env, tx, id).await?;
            result = result.value("stage_id", first.map_or(Value::False, Value::Int));
            let company = project_company(env, tx, id).await?;
            result = result.value("company_id", company.map_or(Value::False, Value::Int));
        }
        if field_id(tx, task, "partner_id").await?.is_none() {
            let mut customer = field_id(tx, &parent, "partner_id").await?;
            if customer.is_none()
                && let Some(id) = project
            {
                let record = env.records("project.project")?.browse([id])?;
                customer = field_id(tx, &record, "partner_id").await?;
            }
            if let Some(id) = customer {
                result = result.value("partner_id", Value::Int(id));
            }
        }
        Ok(result)
    }
}
