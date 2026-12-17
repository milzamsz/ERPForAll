// SPDX-License-Identifier: MIT OR Apache-2.0
//! Employee-specific reviewers for the first stage of a business document.

use erp_sdk::{Context, Error, Result, SUPERUSER_ID, Transaction, UserId};

/// The submitting addon chooses its own routing field.
#[derive(Clone, Copy, Debug)]
pub enum ReviewKind {
    Expense,
    Leave,
    Timesheet,
}

/// Resolve one reviewer after the caller has authorized the source document.
/// Only an empty assignment falls back to the line manager in the same company.
/// A configured account that has lost access stops the action until HR corrects it.
pub async fn reviewer_for(
    tx: &mut Transaction,
    employee: i64,
    company: i64,
    kind: ReviewKind,
) -> Result<Option<i64>> {
    resolve(tx, &[employee], Some((company, kind))).await
}

/// An HR edit checks all explicit assignments, including when changing the employee's
/// linked login, work contact or company. An employee may have no login.
pub(super) async fn check_assignments(tx: &mut Transaction, employees: &[i64]) -> Result<()> {
    resolve(tx, employees, None).await?;
    Ok(())
}

async fn resolve(
    tx: &mut Transaction,
    employees: &[i64],
    request: Option<(i64, ReviewKind)>,
) -> Result<Option<i64>> {
    let company = request.map(|(id, _)| id);
    let kind = request.map(|(_, kind)| match kind {
        ReviewKind::Expense => "expense",
        ReviewKind::Leave => "leave",
        ReviewKind::Timesheet => "timesheet",
    });
    // Use only the authorized employee IDs. The source actor need not be able to
    // browse HR settings or the directory of other users to submit a document.
    let env = tx.env().with_context_replaced(Context::new());
    tx.flush_model(env.records("hr.employee")?.model_id())
        .await?;
    tx.flush_model(env.records("res.users")?.model_id()).await?;
    let rows = tx
        .query(
            "SELECT r.uid::bigint, m.user_id::bigint,
                    u.id IS NOT NULL AND u.active AND NOT u.share AND access.cid IS NOT NULL
                    AND u.id IS DISTINCT FROM e.user_id
                    AND (u.partner_id IS NULL OR (
                        u.partner_id IS DISTINCT FROM e.work_contact_id
                        AND u.partner_id IS DISTINCT FROM owner.partner_id)),
                    e.company_id::bigint
               FROM hr_employee e
               CROSS JOIN LATERAL (VALUES ('expense', e.expense_reviewer_id),
                                          ('leave', e.leave_reviewer_id),
                                          ('timesheet', e.timesheet_reviewer_id)) r(kind, uid)
               LEFT JOIN hr_employee m ON m.id=e.parent_id AND m.company_id=e.company_id
               LEFT JOIN res_users owner ON owner.id=e.user_id
               LEFT JOIN res_users u ON u.id=r.uid
               LEFT JOIN res_company_users_rel access ON access.user_id=u.id AND access.cid=e.company_id
              WHERE e.id=ANY($1::bigint[]) AND ($2::bigint IS NULL OR e.company_id=$2)
                AND CASE WHEN $3::text IS NULL THEN r.uid IS NOT NULL ELSE r.kind=$3 END",
            &[&employees, &company, &kind],
        )
        .await?;
    if request.is_some() && rows.len() != 1 {
        return Err(Error::validation(
            "Select an employee of the document company.",
        ));
    }
    let mut result = None;
    for row in rows {
        let db = |err| Error::db("Invalid employee reviewer data.").with_source(err);
        let reviewer: Option<i64> = row.try_get(0).map_err(db)?;
        if let Some(id) = reviewer {
            let eligible: bool = row.try_get(2).map_err(db)?;
            let user = UserId::new(id)?;
            // The caller may have several companies selected. Resolve the
            // reviewer's group in the employee's company alone.
            let company: i64 = row.try_get(3).map_err(db)?;
            let scope = env.with_context_replaced(Context::new().with_company_id(company));
            if !eligible
                || user == SUPERUSER_ID
                || !tx.user_has_group(&scope, user, "base.group_user").await?
            {
                return Err(Error::validation(
                    "Choose another active internal reviewer with access to the employee's company.",
                ));
            }
        }
        if request.is_some() {
            let manager: Option<i64> = row.try_get(1).map_err(db)?;
            result = reviewer.or(manager);
        }
    }
    Ok(result)
}
