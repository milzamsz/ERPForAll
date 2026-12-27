// SPDX-License-Identifier: MIT OR Apache-2.0
//! Provision the internal scheduler only under the installer's authority. A fresh database can
//! install Inventory before its first administrator. Base then refuses every service account,
//! so administrator bootstrap completes the same setup once it can do so.
use erp_sdk::jobs::{JobKey, RecurringSpec};
use erp_sdk::prelude::*;
use erp_sdk::{PrincipalKind, UserId};

use super::{KINDS, decode};

const LOGIN: &str = "stock.reservation@example.invalid";

/// Keep a stable identity even if the contact's display name changes. Never adopt an existing
/// login or grant memberships to a different account if the shipped external id is damaged.
pub(super) async fn identity(tx: &mut Transaction) -> Result<Option<i64>> {
    let rows = tx
        .query(
            "SELECT d.res_id, u.login=$1 AND u.password IS NULL AND u.active AND NOT u.share
                    AND u.partner_id=p.res_id
             FROM ir_model_data d
             LEFT JOIN res_users u ON u.id=d.res_id
             LEFT JOIN ir_model_data p ON p.module='stock' AND p.name='reservation_contact'
                                      AND p.model='res.partner'
             WHERE d.module='stock' AND d.name='user_reservation' AND d.model='res.users'",
            &[&LOGIN],
        )
        .await?;
    let Some(row) = rows.first() else {
        return Ok(None);
    };
    if row.try_get::<_, Option<bool>>(1).map_err(decode)? != Some(true) {
        return Err(Error::user(
            "Restore the active, passwordless Inventory reservation scheduler before continuing.",
        ));
    }
    row.try_get(0).map(Some).map_err(decode)
}

fn record(id: i64) -> Result<RecId> {
    RecId::from_real(id).ok_or_else(|| Error::invariant("Invalid scheduler relation."))
}

/// An active internal user must have exactly one default among its allowed companies. When
/// nothing opts in it retains only a required home and the job cannot select any moves.
async fn memberships(tx: &mut Transaction) -> Result<RawVals> {
    let rows = tx
        .query(
            "WITH enabled AS (
                SELECT DISTINCT c.id FROM res_company c JOIN stock_picking_type t ON t.company_id=c.id
                WHERE c.active AND t.active AND t.reservation_method='by_date'
                UNION SELECT c.id FROM res_company c
                JOIN stock_warehouse_orderpoint p ON p.company_id=c.id
                WHERE c.active AND p.active AND p.trigger='auto')
             SELECT id FROM enabled UNION ALL
             (SELECT id FROM res_company WHERE active AND NOT EXISTS (SELECT 1 FROM enabled)
              ORDER BY id LIMIT 1) ORDER BY id",
            &[],
        )
        .await?;
    let default = rows
        .first()
        .ok_or_else(|| Error::user("The reservation scheduler needs an active company."))?;
    let allowed = rows
        .iter()
        .map(|row| record(row.try_get(0).map_err(decode)?))
        .collect::<Result<Vec<_>>>()?;
    Ok(RawVals::new()
        .set_cell("company_id", Cell::Id(default.try_get(0).map_err(decode)?))
        .set_commands("company_ids", [Command::set(allowed)]))
}

/// Called after authorized type changes. Only the two company fields on the service user can
/// be written here, with ids computed exclusively from the saved policies. Updating its default
/// also serializes simultaneous opt-ins in different companies under repeatable read.
pub(crate) async fn sync(tx: &mut Transaction, env: &Env) -> Result<()> {
    tx.flush().await?;
    if env.registry().model("ir.model.data").is_none()
        || tx
            .query(
                "SELECT 1 FROM ir_model_data WHERE module='stock' AND name='reservation_contact'",
                &[],
            )
            .await?
            .is_empty()
    {
        return Ok(());
    }
    let Some(uid) = identity(tx).await? else {
        if tx.is_operation_managed()
            || tx
                .query(
                    "SELECT 1 FROM stock_picking_type
                     WHERE active AND reservation_method='by_date' LIMIT 1",
                    &[],
                )
                .await?
                .is_empty()
        {
            // The installer may be creating defaults before the first administrator exists.
            return Ok(());
        }
        return Err(Error::user(
            "Upgrade Inventory to restore the automatic reservation scheduler.",
        ));
    };
    let vals = memberships(tx).await?;
    env.sudo(true)
        .without_default_overrides()
        .records("res.users")?
        .browse([uid])?
        .write(tx, vals)
        .await
}

/// Rules that order by themselves make their company one of the scheduler's. The next
/// synchronization drops a company that no longer needs it.
pub(crate) async fn cover(tx: &mut Transaction, env: &Env, rules: &[i64]) -> Result<()> {
    tx.flush().await?;
    if env.registry().model("ir.model.data").is_none()
        || tx
            .query(
                "SELECT 1 FROM stock_warehouse_orderpoint p
                 JOIN ir_model_data d ON d.module='stock' AND d.name='user_reservation'
                                     AND d.model='res.users'
                 WHERE p.id=ANY($1) AND p.active AND p.trigger='auto' AND NOT EXISTS (
                     SELECT 1 FROM res_company_users_rel r
                     WHERE r.user_id=d.res_id AND r.cid=p.company_id) LIMIT 1",
                &[&rules],
            )
            .await?
            .is_empty()
    {
        return Ok(());
    }
    sync(tx, env).await
}

pub(crate) async fn provision(tx: &mut Transaction, env: &Env) -> Result<()> {
    if env.principal().kind() != PrincipalKind::System {
        return Err(Error::access(
            "Only the installer can provision reservation jobs.",
        ));
    }
    tx.flush().await?;
    let uid = if let Some(uid) = identity(tx).await? {
        sync(tx, env).await?;
        uid
    } else {
        let rows = tx
            .query(
                "SELECT p.res_id, g.res_id FROM ir_model_data p CROSS JOIN ir_model_data g
                 WHERE p.module='stock' AND p.name='reservation_contact' AND p.model='res.partner'
                   AND g.module='stock' AND g.name='group_stock_user' AND g.model='res.groups'
                   AND EXISTS (SELECT 1 FROM ir_model_data a
                       JOIN res_groups_users_rel r ON r.gid=a.res_id JOIN res_users u ON u.id=r.uid
                       WHERE a.module='base' AND a.name='group_system' AND a.model='res.groups'
                         AND u.active)",
                &[],
            )
            .await?;
        let Some(row) = rows.first() else {
            return Ok(());
        };
        let contact = row.try_get(0).map_err(decode)?;
        let group = record(row.try_get(1).map_err(decode)?)?;
        let vals = memberships(tx)
            .await?
            .set_cell("name", Cell::Str("Stock Reservation Scheduler".into()))
            .set_cell("login", Cell::Str(LOGIN.into()))
            .set_cell("partner_id", Cell::Id(contact))
            .set_commands("group_ids", [Command::set([group])]);
        let clean = env.without_default_overrides();
        let user = clean.records("res.users")?.create(tx, vec![vals]).await?;
        let uid = user.int()?;
        clean
            .records("ir.model.data")?
            .create(
                tx,
                vec![
                    RawVals::new()
                        .set_cell("module", Cell::Str("stock".into()))
                        .set_cell("name", Cell::Str("user_reservation".into()))
                        .set_cell("model", Cell::Str("res.users".into()))
                        .set_cell("res_id", Cell::Id(uid))
                        .set_cell("noupdate", Cell::Bool(true)),
                ],
            )
            .await?;
        uid
    };
    for kind in KINDS {
        let jobs = tx
            .query(
                "SELECT 1 FROM erp_job WHERE kind=$1 AND dedup_key=$1 AND run_as_user=$2
                 AND run_as_kind='user' AND state<>'dead'",
                &[&kind, &uid],
            )
            .await?;
        if jobs.is_empty() {
            let user = UserId::new(uid).map_err(|e| Error::validation(e.to_string()))?;
            let spec = RecurringSpec::new(kind, JobKey::new(kind)?).run_as(user);
            tx.job_upsert_recurring(env, spec).await?;
        }
    }
    Ok(())
}
