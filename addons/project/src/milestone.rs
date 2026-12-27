// SPDX-License-Identifier: MIT OR Apache-2.0
//! `project.milestone`: measurable target dates inside a project, linked to tasks.

use erp_sdk::ValueMap;
use erp_sdk::prelude::*;

use crate::counts::{as_field, count_by};

/// A milestone of a project. Its `company_id` always follows its `project_id`.
#[model(
    name = "project.milestone",
    description = "Project Milestone",
    order = "deadline, id",
    company_access = direct(field = "company_id", branch = "exact", empty = "allow")
)]
pub struct ProjectMilestone {
    /// Milestone name.
    #[field(char, required = true, index = true, string = "Name")]
    pub name: Option<Arc<str>>,
    /// The project this milestone belongs to.
    #[field(
        many2one,
        comodel = "project.project",
        required = true,
        ondelete = "cascade",
        index = true,
        string = "Project"
    )]
    pub project_id: Option<RecId>,
    /// Target completion date.
    #[field(date, index = true, string = "Deadline")]
    pub deadline: Option<Date>,
    /// Whether this milestone has been reached.
    #[field(boolean, default = false, string = "Reached")]
    pub is_reached: bool,
    /// Automatically recorded when `is_reached` is checked; cleared when unchecked.
    #[field(date, readonly = true, copy = false, string = "Reached Date")]
    pub reached_date: Option<Date>,
    /// Percentage of the project scope represented by this milestone (0 to 100).
    #[field(float, digits = (5, 2), default = 0.0, string = "Quantity (%)")]
    pub quantity_percentage: Decimal,
    /// Mirrors `project_id.company_id`.
    #[field(
        many2one,
        comodel = "res.company",
        index = true,
        readonly = true,
        string = "Company"
    )]
    pub company_id: Option<RecId>,
    /// Tasks linked to this milestone.
    #[field(
        one2many,
        comodel = "project.task",
        inverse_name = "milestone_id",
        string = "Tasks"
    )]
    pub task_ids: Vec<RecId>,
    /// Number of active tasks linked to this milestone.
    #[field(integer, compute = "_compute_task_count", string = "Tasks")]
    pub task_count: i32,
}

async fn project_company_cell(env: &Env, tx: &mut Transaction, project_id: i64) -> Result<Cell> {
    let project = env
        .sudo(true)
        .records("project.project")?
        .browse([project_id])?;
    match project.cell(tx, "company_id").await? {
        Cell::Id(id) => Ok(Cell::Id(id)),
        Cell::Null | Cell::Bool(false) => Ok(Cell::Null),
        other => Err(Error::internal(format!(
            "project.project.company_id returned unexpected cell {other:?}"
        ))),
    }
}

fn as_id(cell: &Cell, field: &str) -> Result<Option<i64>> {
    match cell {
        Cell::Id(id) => Ok(Some(*id)),
        Cell::Null | Cell::Bool(false) => Ok(None),
        other => Err(Error::validation(format!(
            "{field} must be a record id or empty, not {other:?}."
        ))
        .with_fields([field])),
    }
}

fn check_percentage(vals: &RawVals) -> Result<()> {
    let Some(cell) = vals.get("quantity_percentage") else {
        return Ok(());
    };
    let value = match cell {
        Cell::Float(v) => *v,
        Cell::Int(v) => *v as f64,
        Cell::Decimal(d) => d.to_string().parse::<f64>().unwrap_or(-1.0),
        Cell::Null => return Ok(()),
        other => {
            return Err(Error::validation(format!(
                "Quantity (%) must be a number between 0 and 100, not {other:?}."
            ))
            .with_fields(["quantity_percentage"]));
        }
    };
    if !value.is_finite() || !(0.0..=100.0).contains(&value) {
        return Err(Error::validation("Quantity (%) must be between 0 and 100.")
            .with_fields(["quantity_percentage"]));
    }
    Ok(())
}

#[methods(ProjectMilestone, addon = "project")]
impl ProjectMilestone {
    #[method(override)]
    async fn create(
        this: &RecordSet<ProjectMilestone>,
        tx: &mut Transaction,
        mut vals_list: Vec<RawVals>,
        sup: Super,
    ) -> Result<Records> {
        let env = this.env();
        let today = Date::context_today_at(env.tz(), DateTime::now())
            .map_err(|e| Error::internal(e.message().to_owned()))?;
        for vals in &mut vals_list {
            check_percentage(vals)?;
            if let Some(pid) = vals
                .get("project_id")
                .and_then(|c| as_id(c, "project_id").ok().flatten())
            {
                let company = project_company_cell(env, tx, pid).await?;
                vals.insert("company_id".into(), company);
            }
            if matches!(vals.get("is_reached"), Some(Cell::Bool(true)))
                && !vals.contains("reached_date")
            {
                vals.insert("reached_date".into(), Cell::Date(today));
            }
        }
        let created: Records = sup.call(tx, this.as_records(), (vals_list,)).await?;
        Ok(created)
    }

    #[method(override)]
    async fn write(
        this: &RecordSet<ProjectMilestone>,
        tx: &mut Transaction,
        mut vals: RawVals,
        sup: Super,
    ) -> Result<()> {
        check_percentage(&vals)?;
        let env = this.env();
        if let Some(cell) = vals.get("project_id")
            && let Some(pid) = as_id(cell, "project_id")?
        {
            let company = project_company_cell(env, tx, pid).await?;
            vals.insert("company_id".into(), company);
        }
        if let Some(Cell::Bool(reached)) = vals.get("is_reached").cloned() {
            if reached {
                let today = Date::context_today_at(env.tz(), DateTime::now())
                    .map_err(|e| Error::internal(e.message().to_owned()))?;
                vals.insert("reached_date".into(), Cell::Date(today));
            } else {
                vals.insert("reached_date".into(), Cell::Null);
            }
        }
        sup.call(tx, this.as_records(), (vals,)).await
    }

    /// The tasks of a milestone are tasks of its project, archived ones included. A save of the
    /// milestone's form may move both together.
    #[constrains("project_id", "task_ids")]
    async fn _check_task_project(
        this: &RecordSet<ProjectMilestone>,
        tx: &mut Transaction,
    ) -> Result<()> {
        let milestones = this.as_records();
        let linked = this
            .env()
            .records("project.task")?
            .with_context([("active_test", Value::Bool(false))])
            .search(tx, &Domain::field("milestone_id")?.in_(milestones.ids()))
            .await?;
        let mut elsewhere = 0;
        for task in linked.iter() {
            let milestone = task.related(tx, "milestone_id").await?;
            if task.cell(tx, "project_id").await? != milestone.cell(tx, "project_id").await? {
                elsewhere += 1;
            }
        }
        if elsewhere > 0 {
            return Err(Error::validation(format!(
                "{elsewhere} task(s) of this milestone, archived ones included, belong to \
                 another project. Move them to the milestone's project or clear their milestone \
                 first."
            ))
            .with_fields(["project_id"]));
        }
        Ok(())
    }

    #[compute(
        depends = ["task_ids", "task_ids.active"],
        depends_context = ["uid", "allowed_company_ids"]
    )]
    async fn _compute_task_count(
        this: &RecordSet<ProjectMilestone>,
        tx: &mut Transaction,
        out: &mut Assign<'_, ProjectMilestone>,
    ) -> Result<()> {
        let ids: Vec<i64> = this
            .as_records()
            .rec_ids()
            .iter()
            .map(|id| id.get())
            .collect();
        let counts = count_by(tx, this.env(), "project.task", "milestone_id", &ids, None).await?;
        for (index, id) in ids.iter().enumerate() {
            out.set(
                index,
                ProjectMilestone::TASK_COUNT,
                as_field(counts.get(id).copied().unwrap_or(0), "milestone task")?,
            )?;
        }
        Ok(())
    }

    /// Open tasks belonging to this milestone.
    #[method]
    #[rpc(effect = read)]
    async fn action_view_tasks(
        this: &RecordSet<ProjectMilestone>,
        tx: &mut Transaction,
    ) -> Result<Value> {
        let id = this.as_records().ensure_one()?.int()?;
        let name = match this.as_records().cell(tx, "name").await? {
            Cell::Str(s) => format!("{s} — Tasks"),
            _ => "Milestone Tasks".to_owned(),
        };
        let project_id = as_id(
            &this.as_records().cell(tx, "project_id").await?,
            "project_id",
        )?;
        let mut ctx = ValueMap::from([("default_milestone_id".into(), Value::Int(id))]);
        if let Some(pid) = project_id {
            ctx.insert("default_project_id".into(), Value::Int(pid));
        }
        Ok(Value::Map(Arc::new(ValueMap::from([
            ("type".into(), Value::str("ir.actions.act_window")),
            ("target".into(), Value::str("current")),
            ("name".into(), Value::str(name)),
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
                    Value::str("milestone_id"),
                    Value::str("="),
                    Value::Int(id),
                ])]),
            ),
            ("context".into(), Value::Map(Arc::new(ctx))),
        ]))))
    }
}
