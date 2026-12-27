// SPDX-License-Identifier: MIT OR Apache-2.0
//! A register administrator delegates a limited RPC credential to an assigned cashier.
use crate::{
    models::PosSession,
    operations::{check_employee_assignment, response, scope, state},
    wire::relation,
};
use erp_sdk::{
    CompanyId, PrincipalKind, UserId,
    auth::{IssueRequest, KeyKind, KeyScope, apikey_manage, issue},
    prelude::*,
    serde_json::json,
};

// JSON-2 intersects these lists with the cashier's current ACLs and record rules. Keep helper
// reads for pairing, receipt lookup and tenders; every state-changing entry is a POS operation.
const MODELS: &[&str] = &[
    "pos.order",
    "pos.payment.method",
    "pos.session",
    "res.currency",
    "res.partner",
    "res.users",
];
const METHODS: &[&str] = &[
    "action_open",
    "cash_movement_v1",
    "catalog_changes_v1",
    "catalog_v1",
    "close_v1",
    "context_get",
    "desktop_issued_voucher_v1",
    "desktop_member_v1",
    "desktop_receipt_v1",
    "desktop_redeem_points_v1",
    "desktop_release_v1",
    "desktop_reserve_v1",
    "enqueue_replay_v1",
    "has_group",
    "open_v1",
    "quote_v1",
    "read",
    "receipt_v1",
    "refund_v1",
    "replay_status_v1",
    "search_read",
    "submit_v1",
];

fn deadline(now: DateTime, ends_at: DateTime) -> Result<DateTime> {
    if ends_at <= now {
        return Err(Error::validation("The assigned POS shift has ended."));
    }
    let limit = now
        .micros()
        .checked_add(12 * 60 * 60 * 1_000_000)
        .ok_or_else(|| Error::validation("The POS credential expiry is out of range."))?;
    Ok(ends_at.min(DateTime::from_micros(limit)))
}

fn companies_in_scope(shift_company: i64, assigned: &[RecId], selected: &[CompanyId]) -> bool {
    assigned.iter().any(|id| id.get() == shift_company)
        && assigned
            .iter()
            .all(|id| selected.iter().any(|company| company.get() == id.get()))
}

async fn assigned_cashier(session: &Records, tx: &mut Transaction, company: i64) -> Result<UserId> {
    let env = session.env();
    let user = session.related(tx, "cashier_id").await?;
    let cashier = UserId::new(user.int()?)?;
    let selected = tx.companies(env).await?;
    let Cell::Ids(assigned) = user.cell(tx, "company_ids").await? else {
        return Err(Error::invariant("Missing cashier company assignments."));
    };
    if cashier == env.user_id()
        || user.cell(tx, "active").await? != Cell::Bool(true)
        || user.cell(tx, "share").await? != Cell::Bool(false)
        || !companies_in_scope(company, &assigned, &selected)
        || !tx
            .user_has_group(env, cashier, "point_of_sale.group_cashier")
            .await?
        || tx
            .user_has_group(env, cashier, "point_of_sale.group_manager")
            .await?
        || tx.user_has_group(env, cashier, "base.group_system").await?
    {
        return Err(Error::access(
            "Choose an active internal cashier whose companies you administer. The cashier must be a separate account without POS Manager or system administration rights.",
        ));
    }
    check_employee_assignment(session, tx, company, cashier.get()).await?;
    Ok(cashier)
}

#[methods(PosSession, addon = "point_of_sale")]
impl PosSession {
    /// Issue once, to the cashier named by the shift. A lost response must be revoked using
    /// its audited key ID before reissuing. No caller-supplied subject, allowlist or TTL.
    #[method(sealed)]
    #[rpc(effect=write)]
    async fn provision_cashier_key_v1(
        this: &RecordSet<PosSession>,
        tx: &mut Transaction,
    ) -> Result<Value> {
        let session = this.ensure_one()?.as_records();
        let env = session.env();
        let principal = env.principal();
        if principal.kind() != PrincipalKind::User
            || principal.actor().is_some()
            || principal.scope().is_some()
            || !env.request().is_some_and(|request| {
                request.permits_secret_result("pos.session", "provision_cashier_key_v1")
            })
            || !tx.has_group(env, "base.group_system").await?
            || !tx.has_group(env, "point_of_sale.group_manager").await?
        {
            return Err(Error::access(
                "Provision a cashier credential from a signed-in retail administrator session.",
            ));
        }
        scope(session, tx, true).await?;
        session.lock_for_update(tx, true).await?;
        if !matches!(state(session, tx).await?.as_str(), "scheduled" | "open") {
            return Err(Error::validation("Choose a scheduled or open POS shift."));
        }
        let company = relation(session.cell(tx, "company_id").await?)?;
        let register = session.related(tx, "config_id").await?;
        if register.cell(tx, "active").await? != Cell::Bool(true)
            || register.cell(tx, "company_id").await? != Cell::Id(company)
        {
            return Err(Error::validation(
                "The assigned register must be active in the shift company.",
            ));
        }
        let cashier = assigned_cashier(session, tx, company).await?;
        let end = match session.cell(tx, "ends_at").await? {
            Cell::DateTime(value) => value,
            _ => return Err(Error::validation("The POS shift needs an end time.")),
        };
        let session_id = session.int()?;
        let label = format!(
            "POS cashier · register {} · shift {session_id}",
            register.int()?
        );
        let row = tx.query(
            "SELECT (extract(epoch FROM now()) * 1000000)::int8,
                    EXISTS (SELECT FROM res_users_apikeys
                            WHERE user_id = $1 AND name = $2
                              AND (expiration_date IS NULL OR expiration_date >= now() AT TIME ZONE 'UTC'))",
            &[&cashier.get(), &label],
        ).await?;
        let row = row
            .first()
            .ok_or_else(|| Error::invariant("Missing POS credential clock."))?;
        let now = DateTime::from_micros(row.get(0));
        if row.get::<_, bool>(1) {
            return Err(Error::conflict(
                "This cashier already has an active credential for the shift. Revoke it before issuing a replacement.",
            ));
        }
        let request =
            IssueRequest::at_policy_maximum(cashier, &label, KeyKind::User, KeyScope::Rpc)?
                .with_policy_deadline(deadline(now, end)?)
                .with_rpc_allowlist(
                    MODELS.iter().map(|v| (*v).to_owned()).collect(),
                    METHODS.iter().map(|v| (*v).to_owned()).collect(),
                )?;
        let hasher = apikey_manage::hasher(tx).await?;
        let issued = issue(tx, &hasher, &request).await?;
        let expires = issued
            .expiration_date()
            .ok_or_else(|| Error::invariant("Missing POS credential expiration."))?;
        let key_id = issued.id().get();
        Ok(response(json!({
            "version": 1,
            "key_id": key_id,
            "session_id": session_id,
            "cashier_id": cashier.get(),
            "expires_at": expires.to_string(),
            "api_key": issued.into_secret().expose(),
        })))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_delegated_cashier_must_belong_to_the_shift_and_only_selected_companies() -> Result<()> {
        let company = CompanyId::new(10)?;
        let other = CompanyId::new(20)?;
        let first = RecId::from_real(10).ok_or_else(|| Error::invariant("test company"))?;
        let second = RecId::from_real(20).ok_or_else(|| Error::invariant("test company"))?;
        assert!(companies_in_scope(10, &[first], &[company]));
        assert!(companies_in_scope(10, &[first, second], &[company, other]));
        assert!(!companies_in_scope(10, &[first, second], &[company]));
        assert!(!companies_in_scope(10, &[second], &[company, other]));
        assert!(!companies_in_scope(10, &[], &[company]));
        Ok(())
    }
    #[test]
    fn credential_expiry_cannot_outlive_shift_or_twelve_hours() {
        let now = DateTime::from_micros(4_000_000);
        let soon = DateTime::from_micros(5_000_000);
        assert_eq!(deadline(now, soon).ok(), Some(soon));
        assert!(deadline(soon, now).is_err());
        assert!(deadline(now, now).is_err());
        assert_eq!(
            deadline(now, DateTime::from_micros(100_000_000_000)).ok(),
            Some(DateTime::from_micros(43_204_000_000))
        );
    }
    #[test]
    fn terminal_can_sync_receipts_but_cannot_issue_credentials_or_write_arbitrary_records() {
        assert!(MODELS.is_sorted() && METHODS.is_sorted());
        for method in [
            "enqueue_replay_v1",
            "replay_status_v1",
            "catalog_v1",
            "submit_v1",
            "context_get",
        ] {
            assert!(METHODS.contains(&method));
        }
        for method in [
            "generate",
            "provision_cashier_key_v1",
            "create",
            "write",
            "unlink",
            "upsert",
            "recover_replay_v1",
        ] {
            assert!(!METHODS.contains(&method));
        }
        assert!(!MODELS.contains(&"res.users.apikeys"));
    }
}
