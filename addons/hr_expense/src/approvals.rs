// SPDX-License-Identifier: MIT OR Apache-2.0
use erp_addon_approvals::documents::{self, Stage};
use erp_addon_hr::employee::{ReviewKind, reviewer_for};
use erp_sdk::{PrincipalKind, prelude::*};

fn db(e: impl std::fmt::Display) -> Error {
    Error::db(format!("Expense approval: {e}"))
}

enum RouteChange {
    Submit,
    Restore,
    Refresh,
}

async fn route(tx: &mut Transaction, source: &Records, change: RouteChange) -> Result<()> {
    let id = source.ensure_one()?.int()?;
    let row = tx
        .query(
            "SELECT r.company_id::bigint, e.user_id::bigint, e.id::bigint, r.create_uid::bigint
               FROM hr_expense r JOIN hr_employee e ON e.id=r.employee_id
              WHERE r.id=$1",
            &[&id],
        )
        .await?
        .into_iter()
        .next()
        .ok_or_else(|| Error::missing("Expense no longer exists."))?;
    let company = row.try_get(0).map_err(db)?;
    let owner: Option<i64> = row.try_get(1).map_err(db)?;
    let employee = row.try_get(2).map_err(db)?;
    let creator: Option<i64> = row.try_get(3).map_err(db)?;
    let stages = [
        match reviewer_for(tx, employee, company, ReviewKind::Expense).await? {
            Some(user) => Stage::user("Expense reviewer", user),
            None => Stage::unassigned("Expense reviewer"),
        },
    ];
    let title = format!("Expense #{id}");
    let requester = owner.or(creator).unwrap_or(0);
    match change {
        RouteChange::Submit => {
            erp_addon_approvals::native::ensure_no_overlap(tx, source.model_name(), company)
                .await?;
            let request =
                documents::submit(tx, source, company, requester, &title, &stages).await?;
            if source.env().principal().kind() != PrincipalKind::System {
                erp_addon_approvals::native::ensure_reviewer(tx, request, "expense reviewer")
                    .await?;
            }
        }
        RouteChange::Restore => {
            documents::restore(tx, source, company, requester, &title, &stages, &[]).await?;
        }
        RouteChange::Refresh => {
            documents::refresh(tx, source, owner, &stages).await?;
            tx.invalidate_records(source, Some(&["may_review", "approval_visible"]))
                .await?;
        }
    }
    Ok(())
}

pub(crate) async fn submit(tx: &mut Transaction, source: &Records) -> Result<()> {
    let employee = source.related(tx, "employee_id").await?.int()?;
    erp_addon_hr::employee::fence_review_contacts(tx, employee).await?;
    route(tx, source, RouteChange::Submit).await
}

async fn reroute_pending(
    tx: &mut Transaction,
    env: &Env,
    changed: Option<Vec<i64>>,
    team_only: bool,
) -> Result<()> {
    let mut after = 0_i64;
    loop {
        let rows = tx
            .query(
                "SELECT r.id::bigint,r.company_id::bigint FROM hr_expense r
                JOIN hr_employee e ON e.id=r.employee_id
                WHERE r.id>$1 AND r.state='submitted' AND
                  ($2::bigint[] IS NULL OR (NOT $3 AND e.id=ANY($2)) OR (e.expense_reviewer_id IS NULL AND e.parent_id=ANY($2)))
                  AND (NOT $3 OR e.company_id=r.company_id)
                ORDER BY r.id LIMIT 256",
                &[&after, &changed, &team_only],
            )
            .await?;
        if rows.is_empty() {
            return Ok(());
        }
        for row in rows {
            after = row.try_get(0).map_err(db)?;
            let company: i64 = row.try_get(1).map_err(db)?;
            let source = env
                .with_company(company)?
                .records("hr.expense")?
                .browse([after])?;
            route(
                tx,
                &source,
                if changed.is_some() {
                    RouteChange::Refresh
                } else {
                    RouteChange::Restore
                },
            )
            .await?;
        }
    }
}

#[erp_sdk::migration(addon = "hr_expense", version = "1.2", stage = post)]
async fn restore_pending_approvals(
    tx: &mut Transaction,
    _from: &erp_sdk::migrations::SemverVersion,
) -> Result<()> {
    tx.execute(
        "UPDATE hr_expense SET has_approval=true WHERE state='submitted'",
        &[],
    )
    .await?;
    reroute_pending(tx, &tx.env(), None, false).await
}

use crate::models::Expense;
#[methods(Expense, addon = "hr_expense")]
impl Expense {
    #[compute(depends=["has_approval","state","employee_id.user_id","employee_id.parent_id.user_id"],depends_context=["uid","allowed_company_ids"])]
    async fn _approval_visible(
        this: &RecordSet<Expense>,
        tx: &mut Transaction,
        out: &mut Assign<'_, Expense>,
    ) -> Result<()> {
        let ids = erp_addon_approvals::documents::visible_sources(tx, this.as_records()).await?;
        for (index, id) in this.as_records().rec_ids().iter().enumerate() {
            out.set(index, Expense::APPROVAL_VISIBLE, ids.contains(&id.get()))?;
        }
        Ok(())
    }
}

erp_sdk::model_ref!(Employee = "hr.employee");
#[extend(Employee, addon = "hr_expense")]
struct EmployeeReviewRoutes {}
#[methods(Employee, addon = "hr_expense")]
impl Employee {
    #[method(override)]
    async fn _refresh_document_reviewers(
        this: &RecordSet<Employee>,
        tx: &mut Transaction,
        team_only: bool,
        sup: Super,
    ) -> Result<()> {
        let _: () = sup.call(tx, this.as_records(), (team_only,)).await?;
        reroute_pending(
            tx,
            this.env(),
            Some(this.as_records().ids().to_vec()),
            team_only,
        )
        .await
    }
}
