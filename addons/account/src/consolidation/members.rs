// SPDX-License-Identifier: MIT OR Apache-2.0
//! The companies whose figures a consolidation run holds. A reader needs all of them, also those
//! that left the group after the run was executed.

use std::collections::BTreeSet;

use erp_sdk::prelude::*;

use super::{db, ensure_group_company_access};

/// Stores the companies of the run that is being executed: the units of its group, the companies
/// of its adjustments, and for a comparison those of the run it repeats. A run with adjustments
/// also keeps its earlier companies, because an adjustment without a company can be about any of
/// them, and so does a run whose companies wait for a confirmation.
pub(super) async fn remember(tx: &mut Transaction, run: &Records) -> Result<()> {
    let id = run.ids()[0];
    tx.execute(
        "WITH r AS (SELECT o.id, o.group_id, o.compared_run_id, COALESCE(o.members_to_confirm, false) \
                 OR EXISTS (SELECT 1 FROM account_consolidation_adjustment a \
                     WHERE a.run_id = o.id) AS kept \
             FROM account_consolidation_run o WHERE o.id = $1), \
         wanted AS ( \
             SELECT u.company_id FROM r JOIN account_consolidation_unit u ON u.group_id = r.group_id \
             UNION SELECT l.company_id FROM r \
             JOIN account_consolidation_adjustment a ON a.run_id = r.id \
             JOIN account_consolidation_adjustment_line l ON l.adjustment_id = a.id \
             WHERE l.company_id IS NOT NULL \
             UNION SELECT m.company_id FROM r JOIN account_consolidation_run_company_rel m \
                 ON m.run_id = r.compared_run_id OR (r.kept AND m.run_id = r.id)), \
         gone AS (DELETE FROM account_consolidation_run_company_rel m \
             WHERE m.run_id = $1 AND m.company_id NOT IN (SELECT company_id FROM wanted)) \
         INSERT INTO account_consolidation_run_company_rel (run_id, company_id) \
         SELECT $1, company_id FROM wanted \
         EXCEPT SELECT run_id, company_id FROM account_consolidation_run_company_rel \
             WHERE run_id = $1",
        &[&id],
    )
    .await?;
    tx.execute(
        "UPDATE account_consolidation_run r SET members_to_confirm = true \
         FROM account_consolidation_run s \
         WHERE r.id = $1 AND s.id = r.compared_run_id AND s.members_to_confirm",
        &[&id],
    )
    .await?;
    tx.invalidate_records(run, Some(&["member_company_ids", "members_to_confirm"]))
        .await
}

/// The runs of `adjustments`.
pub(super) async fn runs_of(tx: &mut Transaction, adjustments: &[i64]) -> Result<Vec<i64>> {
    tx.query(
        "SELECT DISTINCT run_id::int8 FROM account_consolidation_adjustment \
         WHERE id = ANY($1::int8[]) ORDER BY 1",
        &[&adjustments],
    )
    .await?
    .iter()
    .map(|row| row.try_get(0).map_err(db))
    .collect()
}

/// Adds the companies `adjustments` can be about to their runs, before any execution: those now
/// in the group, those their lines name, and when they came `from` other runs the companies of
/// these. The caller needs the group of each run; the adjustments must be drafts and the runs not
/// locked. Both get a new version, so a posting or a confirmation that read them earlier fails.
pub(super) async fn hold(
    tx: &mut Transaction,
    env: &Env,
    adjustments: &[i64],
    from: &[i64],
) -> Result<()> {
    tx.flush().await?;
    let posted = tx
        .query(
            "SELECT state <> 'draft' FROM account_consolidation_adjustment \
             WHERE id = ANY($1::int8[]) ORDER BY id FOR UPDATE",
            &[&adjustments],
        )
        .await?;
    for row in &posted {
        if !env.su() && row.try_get(0).map_err(db)? {
            return Err(Error::user(
                "A posted consolidation adjustment takes no other lines.",
            ));
        }
    }
    // a posting that read their lines earlier fails
    tx.execute(
        "UPDATE account_consolidation_adjustment SET write_date = write_date \
         WHERE id = ANY($1::int8[])",
        &[&adjustments],
    )
    .await?;
    let runs = runs_of(tx, adjustments).await?;
    let rows = tx
        .query(
            "SELECT group_id::int8, state = 'locked' FROM account_consolidation_run \
             WHERE id = ANY($1::int8[]) ORDER BY id FOR UPDATE",
            &[&runs],
        )
        .await?;
    if !env.su() {
        for row in &rows {
            ensure_group_company_access(tx, env, row.try_get(0).map_err(db)?).await?;
            if row.try_get(1).map_err(db)? {
                return Err(Error::user(
                    "A locked consolidation run takes no more adjustments.",
                ));
            }
        }
    }
    tx.execute(
        "WITH r AS (SELECT id, group_id FROM account_consolidation_run \
                    WHERE id = ANY($1::int8[])), \
         f AS (SELECT id, group_id FROM account_consolidation_run WHERE id = ANY($2::int8[])) \
         INSERT INTO account_consolidation_run_company_rel (run_id, company_id) \
         (SELECT r.id, u.company_id FROM r \
          JOIN account_consolidation_unit u ON u.group_id = r.group_id \
          UNION SELECT r.id, l.company_id FROM r \
          JOIN account_consolidation_adjustment a ON a.run_id = r.id \
          JOIN account_consolidation_adjustment_line l ON l.adjustment_id = a.id \
          WHERE l.company_id IS NOT NULL \
          UNION SELECT r.id, m.company_id FROM r CROSS JOIN f \
          JOIN account_consolidation_run_company_rel m ON m.run_id = f.id \
          UNION SELECT r.id, u.company_id FROM r CROSS JOIN f \
          JOIN account_consolidation_unit u ON u.group_id = f.group_id) \
         EXCEPT SELECT run_id, company_id FROM account_consolidation_run_company_rel \
             WHERE run_id = ANY($1::int8[])",
        &[&runs, &from],
    )
    .await?;
    tx.execute(
        "UPDATE account_consolidation_run SET members_to_confirm = \
             COALESCE(members_to_confirm, false) OR EXISTS ( \
                 SELECT 1 FROM account_consolidation_run f \
                 WHERE f.id = ANY($2::int8[]) AND f.members_to_confirm) \
         WHERE id = ANY($1::int8[])",
        &[&runs, &from],
    )
    .await?;
    tx.invalidate_model(
        "account.consolidation.run",
        Some(&["member_company_ids", "members_to_confirm"]),
    )
    .await
}

/// Checks that the accounting administrator may state the companies of `runs`: only of runs from
/// before the companies were stored.
pub(super) async fn check_confirmation(tx: &mut Transaction, runs: &Records) -> Result<()> {
    if !tx
        .has_group(runs.env(), "account.group_account_manager")
        .await?
    {
        return Err(Error::access(
            "Only an accounting administrator can confirm the companies of a consolidation run.",
        ));
    }
    let rows = tx
        .query(
            "SELECT group_id::int8, COALESCE(members_to_confirm, false) \
             FROM account_consolidation_run WHERE id = ANY($1::int8[]) ORDER BY id FOR UPDATE",
            &[&runs.ids()],
        )
        .await?;
    let mut groups = BTreeSet::new();
    for row in &rows {
        if !row.try_get::<_, bool>(1).map_err(db)? {
            return Err(Error::user(
                "The companies of a consolidation run are stored when it is executed.",
            ));
        }
        groups.insert(row.try_get::<_, i64>(0).map_err(db)?);
    }
    for group in groups {
        ensure_group_company_access(tx, runs.env(), group).await?;
    }
    Ok(())
}

/// Checks that the confirmed companies of `runs` include every company their lines and
/// adjustments name.
pub(super) async fn check_named(tx: &mut Transaction, runs: &Records) -> Result<()> {
    tx.flush().await?;
    let missing = tx
        .query(
            "SELECT c.name::text FROM ( \
                 SELECT run_id, company_id FROM account_consolidation_line \
                 WHERE run_id = ANY($1::int8[]) \
                 UNION SELECT run_id, trading_partner_company_id FROM account_consolidation_line \
                 WHERE run_id = ANY($1::int8[]) \
                 UNION SELECT a.run_id, l.company_id FROM account_consolidation_adjustment a \
                 JOIN account_consolidation_adjustment_line l ON l.adjustment_id = a.id \
                 WHERE a.run_id = ANY($1::int8[])) n \
             JOIN res_company c ON c.id = n.company_id \
             WHERE NOT EXISTS (SELECT 1 FROM account_consolidation_run_company_rel m \
                 WHERE m.run_id = n.run_id AND m.company_id = n.company_id) \
             ORDER BY 1 LIMIT 1",
            &[&runs.ids()],
        )
        .await?;
    match missing.first() {
        None => Ok(()),
        Some(row) => Err(Error::user(format!(
            "The run holds figures of {}. Keep it in the list of companies.",
            row.try_get::<_, String>(0).map_err(db)?
        ))),
    }
}
