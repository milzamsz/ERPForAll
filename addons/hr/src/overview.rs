// SPDX-License-Identifier: MIT OR Apache-2.0
//! The Employees landing page. All aggregates run as the signed-in user in one company.
use crate::{attendance, employee::HrEmployee};
use erp_sdk::{
    Load, PrincipalKind,
    client_actions::ClientActionDecl,
    prelude::*,
    serde_json::{Value as Json, json},
};
use std::collections::BTreeMap;

const DEPARTMENTS: u64 = 5;

fn actions() -> Result<Vec<ClientActionDecl>> {
    Ok(vec![ClientActionDecl::new(
        "hr.workforce_overview",
        "Employees Dashboard",
        |env, tx, params| {
            Box::pin(async move {
                if !params.is_empty() {
                    return Err(Error::validation(
                        "Employees Dashboard takes no action parameters.",
                    ));
                }
                ensure_internal(env, tx).await?;
                Ok(Default::default())
            })
        },
    )?])
}
erp_sdk::client_action_declarations!(actions);

pub(super) async fn ensure_internal(env: &Env, tx: &mut Transaction) -> Result<()> {
    let principal = env.principal();
    if principal.kind() != PrincipalKind::User
        || principal.actor().is_some()
        || principal.scope().is_some()
        || !tx.has_group(env, "base.group_user").await?
    {
        return Err(Error::access("Employees requires an internal user."));
    }
    Ok(())
}

async fn metric(records: &Records, tx: &mut Transaction, domain: Json) -> Result<Json> {
    let count = records
        .search_count(tx, &Domain::from_json(&domain)?, None)
        .await?;
    // Drill-down uses the same concrete domain and date boundaries as the count.
    Ok(json!({"count":count,"domain":domain}))
}

async fn largest_departments(env: &Env, tx: &mut Transaction, company: i64) -> Result<Vec<Json>> {
    let groups = env
        .records("hr.employee")?
        ._read_group(
            tx,
            ReadGroup::new(Domain::from_json(&json!([
                ["company_id", "=", company],
                ["active", "=", true],
                ["department_id.active", "=", true]
            ]))?)
            .groupby(["department_id"])
            .aggregates(["__count"])
            .order("__count desc, department_id asc")
            .limit(DEPARTMENTS),
        )
        .await?;
    let mut ranked = Vec::with_capacity(groups.len());
    for i in 0..groups.len() {
        let id = groups.column(0)[i]
            .record_id()
            .ok_or_else(|| Error::invariant("Missing department for workforce aggregate."))?
            .get();
        let GroupValue::Int(count) = groups.column(1)[i] else {
            return Err(Error::invariant("Invalid workforce aggregate."));
        };
        ranked.push((id, count));
    }
    if ranked.is_empty() {
        return Ok(vec![]);
    }
    let ids = ranked.iter().map(|&(id, _)| id).collect::<Vec<_>>();
    let visible = env
        .records("hr.department")?
        .search_with(
            tx,
            &Domain::field("id")?.in_(ids),
            &SearchOptions::new().limit(DEPARTMENTS),
        )
        .await?;
    let rows = visible.read_rows(tx, &["id", "name"], Load::Raw).await?;
    let mut labels = BTreeMap::new();
    for row in rows.iter() {
        let (Value::Int(id), Value::Str(name)) = (row.get("id")?, row.get("name")?) else {
            return Err(Error::invariant("Invalid department."));
        };
        labels.insert(id, name);
    }
    let visible_departments = ranked.into_iter().filter_map(|(id, count)| {
        let name = labels.get(&id)?;
        Some(json!({
            "name": name.as_ref(),
            "count": count,
            "domain": [["company_id", "=", company], ["active", "=", true], ["department_id", "=", id]]
        }))
    });
    Ok(visible_departments.collect())
}

async fn workforce(env: &Env, tx: &mut Transaction, company: i64) -> Result<Json> {
    let employees = env.records("hr.employee")?;
    let clock = env.records("hr.attendance")?;
    let today = Date::context_today_at(env.tz(), tx.now().unwrap_or_else(DateTime::now))?;
    let until = Date::from_days(
        today
            .days()
            .checked_add(29)
            .ok_or_else(|| Error::invariant("Invalid contract review period."))?,
    );
    let headcount = metric(
        &employees,
        tx,
        json!([["company_id", "=", company], ["active", "=", true]]),
    )
    .await?;
    let checked_in = metric(
        &clock,
        tx,
        json!([["company_id", "=", company], ["check_out", "=", false]]),
    )
    .await?;
    let unassigned = metric(
        &employees,
        tx,
        json!([
            ["company_id", "=", company],
            ["active", "=", true],
            ["department_id", "=", false]
        ]),
    )
    .await?;
    // Contract History decides when there is a contract in it; a renewal that is already there
    // needs no attention.
    let counts = json!(["state", "in", ["running", "expired"]]);
    let contracts = metric(
        &employees,
        tx,
        json!([
            ["company_id", "=", company],
            ["active", "=", true],
            "|",
            "&",
            "&",
            ["version_ids", "not any", [counts]],
            ["contract_date_end", ">=", today.to_string()],
            ["contract_date_end", "<=", until.to_string()],
            "&",
            [
                "version_ids",
                "any",
                [
                    counts,
                    ["date_end", ">=", today.to_string()],
                    ["date_end", "<=", until.to_string()]
                ]
            ],
            [
                "version_ids",
                "not any",
                [
                    counts,
                    "|",
                    ["date_end", "=", false],
                    ["date_end", ">", until.to_string()]
                ]
            ]
        ]),
    )
    .await?;
    let departments = largest_departments(env, tx, company).await?;
    Ok(json!({
        "headcount": headcount,
        "checked_in": checked_in,
        "unassigned": unassigned,
        "contracts": contracts,
        "departments": departments
    }))
}

#[methods(HrEmployee, addon = "hr")]
impl HrEmployee {
    #[method]
    #[rpc(effect = read, model)]
    async fn workforce_overview(
        this: &RecordSet<HrEmployee>,
        tx: &mut Transaction,
    ) -> Result<Value> {
        let env = this.env();
        ensure_internal(env, tx).await?;
        let company = attendance::company(env, tx).await?;
        let person = attendance::linked_employee(env, tx, company).await?;
        let own = if person.is_empty() {
            Json::Null
        } else {
            let employee_id = person.int()?;
            let checked_in = attendance::checked_in_at(env, tx, employee_id).await?;
            json!({"employee_id": employee_id, "checked_in": checked_in})
        };
        let hr = if tx.has_group(env, "hr.group_hr_user").await? {
            workforce(env, tx, company).await?
        } else {
            Json::Null
        };
        Ok(attendance::result(
            json!({"company_id":company,"employee":own,"workforce":hr}),
        ))
    }
}
