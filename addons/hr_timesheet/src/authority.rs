// SPDX-License-Identifier: MIT OR Apache-2.0
//! Who acts on a week: its employee, the reviewer, and an HR administrator for an employee who can
//! no longer do it.
use crate::week::{company, invalid, serialize};
use erp_addon_hr::employee::{ReviewKind, reviewer_for};
use erp_sdk::prelude::*;
use erp_sdk::{ErrorKind, Operation};

/// The employee of a week, seen from the company of that week.
pub(crate) struct Owner {
    pub user: Option<i64>,
    /// Archived, without an active user, or moved to another company: nobody submits or corrects
    /// for them unless the reviewer does.
    pub gone: bool,
    employee: i64,
    company: i64,
    moved: bool,
}

impl Owner {
    /// Read without the caller's rights: the employee may work for a company they cannot select.
    pub(crate) async fn read(tx: &mut Transaction, employee: i64, company: i64) -> Result<Self> {
        tx.flush().await?;
        let rows = tx
            .query(
                "SELECT e.user_id::bigint, COALESCE(e.active,false) AND COALESCE(u.active,false),
                        e.company_id IS DISTINCT FROM $2::bigint
                 FROM hr_employee e LEFT JOIN res_users u ON u.id=e.user_id WHERE e.id=$1",
                &[&employee, &company],
            )
            .await?;
        let row = rows.first().ok_or_else(invalid)?;
        let active: bool = row.try_get(1).map_err(|_| invalid())?;
        let moved: bool = row.try_get(2).map_err(|_| invalid())?;
        Ok(Self {
            user: row.try_get(0).map_err(|_| invalid())?,
            gone: moved || !active,
            employee,
            company,
            moved,
        })
    }

    /// The assigned reviewer or the manager. Nobody reviews in the company an employee moved out
    /// of, and an unusable reviewer of somebody who is gone leaves the week to HR.
    pub(crate) async fn reviewer(&self, tx: &mut Transaction) -> Result<Option<i64>> {
        if self.moved {
            return Ok(None);
        }
        match reviewer_for(tx, self.employee, self.company, ReviewKind::Timesheet).await {
            Err(error) if self.gone && error.kind() == ErrorKind::Validation => Ok(None),
            reviewer => reviewer,
        }
    }

    /// Whether the caller decides on the weeks of this employee. Nobody decides on their own.
    pub(crate) async fn decided_by(&self, tx: &mut Transaction, env: &Env) -> Result<bool> {
        if self.user == Some(env.uid()) {
            return Ok(false);
        }
        Ok(self.reviewer(tx).await? == Some(env.uid())
            || (self.gone && tx.has_group(env, "hr.group_hr_manager").await?))
    }
}

/// An entry whose week is in the wanted state, admitted for its employee or for the person who
/// decides for an employee who is gone. The caller holds the lock of that employee.
pub(crate) struct Admitted {
    /// In the caller's environment.
    pub entry: Records,
    pub employee: i64,
    pub company: i64,
    pub own: bool,
    pub now: DateTime,
}

pub(crate) async fn admit(
    tx: &mut Transaction,
    env: &Env,
    id: i64,
    state: &str,
    refusal: &str,
) -> Result<Admitted> {
    let c = company(env, tx).await?;
    let entry = env.records("hr.timesheet.entry")?.browse([id])?;
    entry.check_access(tx, Operation::Read).await?;
    let employee = entry.related(tx, "employee_id").await?.int()?;
    let owner = Owner::read(tx, employee, c).await?;
    let own = owner.user == Some(env.uid());
    if entry.cell(tx, "company_id").await? != Cell::Id(c)
        || !(own || (owner.gone && owner.decided_by(tx, env).await?))
    {
        return Err(Error::access(refusal));
    }
    let now = serialize(tx, env.uid(), employee).await?;
    let week = entry.related(tx, "week_id").await?;
    if week.cell(tx, "state").await? != Cell::Str(state.into()) {
        return Err(Error::access(refusal));
    }
    Ok(Admitted {
        entry,
        employee,
        company: c,
        own,
        now,
    })
}
