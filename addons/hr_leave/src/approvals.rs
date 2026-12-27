// SPDX-License-Identifier: MIT OR Apache-2.0
use crate::schedule::db;
use erp_addon_approvals::documents::{self, Stage};
use erp_addon_hr::employee::{ReviewKind, reviewer_for};
use erp_sdk::{PrincipalKind, prelude::*};

enum RouteChange {
    Submit,
    Restore,
    Refresh,
}

async fn route(tx: &mut Transaction, source: &Records, change: RouteChange) -> Result<()> {
    let id = source.ensure_one()?.int()?;
    tx.flush_model(source.model_id()).await?;
    let row = tx
        .query(
            "SELECT r.company_id::bigint, e.user_id::bigint, e.id::bigint,
                r.create_uid::bigint, r.additional_hr, r.state, r.first_approver_id::bigint, COALESCE(r.hr_first,false)
           FROM hr_leave_request r JOIN hr_employee e ON e.id=r.employee_id AND e.company_id=r.company_id
          WHERE r.id=$1",
            &[&id],
        )
        .await?
        .into_iter()
        .next()
        .ok_or_else(|| Error::missing("Leave request no longer exists."))?;
    let company = row.try_get(0).map_err(db)?;
    let owner: Option<i64> = row.try_get(1).map_err(db)?;
    let employee = row.try_get(2).map_err(db)?;
    let creator: Option<i64> = row.try_get(3).map_err(db)?;
    let second: Option<bool> = row.try_get(4).map_err(db)?;
    let state: String = row.try_get(5).map_err(db)?;
    let first_signed: Option<i64> = row.try_get(6).map_err(db)?;
    let hr_first: bool = row.try_get(7).map_err(db)?;
    let reviewer = if hr_first {
        None
    } else if state == "hr" {
        // A reassignment cannot alter the completed first step.
        first_signed
    } else {
        reviewer_for(tx, employee, company, ReviewKind::Leave).await?
    };
    let mut stages = vec![match reviewer {
        Some(user) => Stage::user("Leave reviewer", user),
        None => Stage::group("HR review", "hr.group_hr_user"),
    }];
    if second == Some(true) {
        stages.push(Stage::group("Additional HR approval", "hr.group_hr_user"));
    }
    let title = format!("Leave request #{id}");
    let requester = owner.or(creator).unwrap_or(0);
    match change {
        RouteChange::Submit => {
            erp_addon_approvals::native::ensure_no_overlap(tx, "hr.leave.request", company).await?;
            let request =
                documents::submit(tx, source, company, requester, &title, &stages).await?;
            if reviewer.is_some() && source.env().principal().kind() != PrincipalKind::System {
                erp_addon_approvals::native::ensure_reviewer(tx, request, "leave reviewer").await?;
            }
        }
        RouteChange::Restore => {
            let mut completed = Vec::new();
            if state == "hr" {
                let first = first_signed.ok_or_else(|| Error::invariant("A leave request awaiting its second approval must identify its first approver."))?;
                completed.push((1, first));
            }
            documents::restore(tx, source, company, requester, &title, &stages, &completed).await?;
        }
        RouteChange::Refresh => {
            documents::refresh(tx, source, owner, &stages).await?;
            // An employee's reviewer can change without a reporting line change.
            tx.invalidate_records(source, Some(&["may_review", "approval_visible", "summary"]))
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
                "SELECT r.id::bigint,r.company_id::bigint FROM hr_leave_request r
                JOIN hr_employee e ON e.id=r.employee_id
                WHERE r.id>$1 AND r.state IN ('submitted','hr') AND
                  ($2::bigint[] IS NULL OR (NOT $3 AND e.id=ANY($2)) OR (e.leave_reviewer_id IS NULL AND e.parent_id=ANY($2)))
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
                .records("hr.leave.request")?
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

#[erp_sdk::migration(addon = "hr_leave", version = "1.1", stage = post)]
async fn restore_pending_approvals(
    tx: &mut Transaction,
    _from: &erp_sdk::migrations::SemverVersion,
) -> Result<()> {
    tx.execute("UPDATE hr_leave_request r SET has_approval=true,additional_hr=(r.state='hr' OR t.needs_hr IS TRUE)
                FROM hr_leave_type t WHERE t.id=r.type_id AND r.state IN ('submitted','hr') AND r.has_approval IS NOT TRUE", &[]).await?;
    reroute_pending(tx, &tx.env(), None, false).await
}

use crate::models::Request;
#[methods(Request, addon = "hr_leave")]
impl Request {
    #[compute(depends=["has_approval","state","employee_id.user_id","employee_id.parent_id"],depends_context=["uid","allowed_company_ids"])]
    async fn _approval_visible(
        this: &RecordSet<Request>,
        tx: &mut Transaction,
        out: &mut Assign<'_, Request>,
    ) -> Result<()> {
        let ids = erp_addon_approvals::documents::visible_sources(tx, this.as_records()).await?;
        for (index, id) in this.as_records().rec_ids().iter().enumerate() {
            out.set(index, Request::APPROVAL_VISIBLE, ids.contains(&id.get()))?;
        }
        Ok(())
    }
}

erp_sdk::model_ref!(Employee = "hr.employee");
#[extend(Employee, addon = "hr_leave")]
struct EmployeeReviewRoutes {}
#[methods(Employee, addon = "hr_leave")]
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
