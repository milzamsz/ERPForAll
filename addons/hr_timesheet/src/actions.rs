// SPDX-License-Identifier: MIT OR Apache-2.0
use crate::{models::Week, week::result};
use erp_sdk::prelude::*;
use erp_sdk::{Operation, client_actions::ClientActionDecl, serde_json::json};
use std::collections::BTreeMap;

fn declarations() -> Result<Vec<ClientActionDecl>> {
    Ok(vec![ClientActionDecl::new(
        "hr_timesheet.weekly",
        "Weekly timesheet",
        |env, tx, params| {
            Box::pin(async move {
                crate::week::company(env, tx).await?;
                let mut output = params.clone();
                match params.len() {
                    0 => {}
                    1 if params
                        .get("week_id")
                        .and_then(|v| v.as_i64())
                        .is_some_and(|id| id > 0) =>
                    {
                        let id = params["week_id"]
                            .as_i64()
                            .ok_or_else(crate::week::invalid)?;
                        env.records("hr.timesheet.week")?
                            .browse([id])?
                            .check_access(tx, Operation::Read)
                            .await?;
                    }
                    2 => {
                        let source = params
                            .get("source")
                            .and_then(|v| v.as_str())
                            .ok_or_else(|| Error::validation("Choose a time source."))?;
                        let id = params
                            .get("source_id")
                            .and_then(|v| v.as_i64())
                            .ok_or_else(|| Error::validation("Choose a time source."))?;
                        env.records("hr.timesheet.entry")?
                            .call::<_, RawVals>(tx, "_timesheet_source", (source.to_owned(), id))
                            .await?;
                        let source_record = env.records(source)?.browse([id])?;
                        if let Cell::Str(name) = source_record.cell(tx, "name").await? {
                            output.insert("source_name".into(), name.to_string().into());
                        }
                    }
                    _ => return Err(Error::validation("Invalid timesheet action parameters.")),
                }
                Ok(output)
            })
        },
    )?])
}
erp_sdk::client_action_declarations!(declarations);

erp_sdk::model_ref!(Project = "project.project");
erp_sdk::model_ref!(Task = "project.task");

async fn open(tx: &mut Transaction, row: &Records) -> Result<Value> {
    row.ensure_one()?.check_access(tx, Operation::Read).await?;
    Ok(result(
        json!({"type":"ir.actions.client","tag":"hr_timesheet.weekly","name":"Log project time",
        "params":{"source":row.model_name(),"source_id":row.int()?}}),
    ))
}
#[extend(Project, addon = "hr_timesheet")]
pub struct ProjectTime {
    #[field(
        json,
        string = "Timesheet analytic distribution",
        groups = "project.group_project_manager"
    )]
    pub analytic_distribution: Option<erp_sdk::serde_json::Value>,
    /// All recorded time, open weeks included, so that an overrun shows before the approval.
    #[field(
        float,
        digits = (16, 2),
        compute = "_logged_hours",
        compute_sudo = false,
        groups = "project.group_project_user",
        string = "Logged Time (h)"
    )]
    pub logged_hours: Decimal,
}

/// The hours recorded on each work item in the selected companies, without names or costs:
/// whoever reads the work may read its total.
async fn logged(tx: &mut Transaction, work: &Records, column: &str) -> Result<Vec<Decimal>> {
    let companies: Vec<i64> = tx
        .companies(work.env())
        .await?
        .iter()
        .map(|c| c.get())
        .collect();
    tx.flush().await?;
    let rows = tx
        .query(
            &format!(
                "SELECT {column}::bigint, SUM(minutes)::bigint FROM hr_timesheet_entry
                 WHERE {column}=ANY($1::bigint[]) AND company_id=ANY($2::bigint[]) GROUP BY {column}"
            ),
            &[&work.ids(), &companies],
        )
        .await?;
    let mut hours = BTreeMap::new();
    for row in rows {
        let id: i64 = row.try_get(0).map_err(|_| crate::week::invalid())?;
        let minutes: i64 = row.try_get(1).map_err(|_| crate::week::invalid())?;
        hours.insert(id, (Decimal::from(minutes) / Decimal::from(60)).round_dp(2));
    }
    Ok(work
        .rec_ids()
        .iter()
        .map(|id| {
            // An open form computes on a new record that stands for the stored one.
            id.as_real()
                .or(id.origin())
                .and_then(|id| hours.get(&id.get()).copied())
                .unwrap_or_default()
        })
        .collect())
}
#[methods(Project, addon = "hr_timesheet")]
impl ProjectTime {
    #[compute(depends = ["company_id"], depends_context = ["allowed_company_ids"])]
    async fn _logged_hours(
        this: &RecordSet<Project>,
        tx: &mut Transaction,
        out: &mut Assign<'_, Project>,
    ) -> Result<()> {
        let hours = logged(tx, this.as_records(), "project_id").await?;
        for (index, hours) in hours.into_iter().enumerate() {
            out.set(index, ProjectTime::LOGGED_HOURS, hours)?;
        }
        Ok(())
    }

    /// Time is approved, costed and released to sales in the company of its entry, which needs a
    /// project of that company or one that all companies share.
    #[constrains("company_id")]
    async fn _check_timesheet_company(
        this: &RecordSet<Project>,
        tx: &mut Transaction,
    ) -> Result<()> {
        for project in this.as_records().iter() {
            let Cell::Id(company) = project.cell(tx, "company_id").await? else {
                continue;
            };
            let elsewhere = Domain::field("project_id")?.eq(project.int()?)
                & Domain::field("company_id")?.ne(company);
            let entries = project.env().records("hr.timesheet.entry")?;
            if entries.search_count(tx, &elsewhere, Some(1)).await? > 0 {
                return Err(Error::validation(
                    "This project has time entries of another company. Leave the company empty to \
                     share the project, or start a new project in that company.",
                )
                .with_fields(["company_id"]));
            }
        }
        Ok(())
    }

    #[constrains("analytic_distribution", "company_id")]
    async fn _check_timesheet_analytics(
        this: &RecordSet<Project>,
        tx: &mut Transaction,
    ) -> Result<()> {
        for project in this.as_records().iter() {
            // Managers set this field. A normal project update may also trigger the company constraint.
            let distribution = project
                .with_env(project.env().sudo(true))
                .cell(tx, "analytic_distribution")
                .await?;
            if let Cell::Json(raw) = distribution {
                let Cell::Id(company) = project.cell(tx, "company_id").await? else {
                    return Err(Error::validation(
                        "Select a company on this project before assigning analytic accounts.",
                    ));
                };
                let shares =
                    erp_addon_analytic::dimensions::parse_distribution(Some(raw.as_ref()), None)?;
                erp_addon_analytic::dimensions::validate_distribution(
                    tx,
                    project.env(),
                    company,
                    project.env().context_today()?,
                    &shares,
                    erp_addon_analytic::dimensions::Usage::Assignment,
                )
                .await?;
            }
        }
        Ok(())
    }
    #[method]
    #[rpc(effect=read)]
    async fn action_log_time(this: &RecordSet<Project>, tx: &mut Transaction) -> Result<Value> {
        open(tx, this.as_records()).await
    }
}
#[extend(Task, addon = "hr_timesheet")]
pub struct TaskTime {
    /// All recorded time, open weeks included, to compare with the allocated time.
    #[field(
        float,
        digits = (16, 2),
        compute = "_logged_hours",
        compute_sudo = false,
        groups = "project.group_project_user",
        string = "Logged Time (h)"
    )]
    pub logged_hours: Decimal,
}
#[methods(Task, addon = "hr_timesheet")]
impl TaskTime {
    #[compute(depends = ["project_id"], depends_context = ["allowed_company_ids"])]
    async fn _logged_hours(
        this: &RecordSet<Task>,
        tx: &mut Transaction,
        out: &mut Assign<'_, Task>,
    ) -> Result<()> {
        let hours = logged(tx, this.as_records(), "task_id").await?;
        for (index, hours) in hours.into_iter().enumerate() {
            out.set(index, TaskTime::LOGGED_HOURS, hours)?;
        }
        Ok(())
    }
    #[method]
    #[rpc(effect=read)]
    async fn action_log_time(this: &RecordSet<Task>, tx: &mut Transaction) -> Result<Value> {
        open(tx, this.as_records()).await
    }
}
#[methods(Week, addon = "hr_timesheet")]
impl Week {
    #[method]
    #[rpc(effect=read)]
    async fn action_review(this: &RecordSet<Week>, tx: &mut Transaction) -> Result<Value> {
        this.ensure_one()?
            .as_records()
            .check_access(tx, Operation::Read)
            .await?;
        Ok(result(
            json!({"type":"ir.actions.client","tag":"hr_timesheet.weekly","name":"Review timesheet","params":{"week_id":this.as_records().int()?}}),
        ))
    }
}
