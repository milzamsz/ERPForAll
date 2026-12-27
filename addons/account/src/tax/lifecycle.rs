// SPDX-License-Identifier: MIT OR Apache-2.0
//! Private, transaction-local coordination of parent and nested child mutations.
use erp_sdk::prelude::*;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex, PoisonError};

#[derive(Default)]
struct State {
    depth: usize,
    taxes: BTreeSet<i64>,
    deleting: BTreeSet<i64>,
    /// How each existing tax calculated before the outermost edit.
    before: BTreeMap<i64, String>,
}
#[derive(Default)]
struct Slot(Arc<Mutex<State>>);
pub(crate) struct Guard {
    state: Arc<Mutex<State>>,
    outer: bool,
}
impl Guard {
    pub(crate) async fn enter(tx: &mut Transaction, ids: &[i64]) -> Result<Self> {
        let state = Arc::clone(&tx.extension::<Slot>().0);
        let outer;
        {
            let mut s = state
                .lock()
                .map_err(|_| Error::internal("Tax edit scope is poisoned."))?;
            outer = s.depth == 0;
            s.depth = s
                .depth
                .checked_add(1)
                .ok_or_else(|| Error::validation("Tax edit scope overflow."))?;
            s.taxes.extend(ids);
        }
        let guard = Self { state, outer };
        if !ids.is_empty() {
            let before = calculations(tx, ids).await?;
            {
                let mut s = guard
                    .state
                    .lock()
                    .map_err(|_| Error::internal("Tax edit scope is poisoned."))?;
                for (id, calculation) in before {
                    s.before.entry(id).or_insert(calculation);
                }
            }
            // Lock in ID order, then UPDATE the parent version. A row lock alone cannot refresh
            // a repeatable-read snapshot of child rows; a stale writer must serialize/retry.
            // Nested moves can introduce another owner, so fence those owners too. Do not cache
            // a "fenced" flag in this slot: a caught savepoint rollback can undo that UPDATE.
            tx.query(
                "SELECT id FROM account_tax WHERE id=ANY($1::int8[]) ORDER BY id FOR UPDATE",
                &[&ids],
            )
            .await?;
            tx.execute("UPDATE account_tax SET repartition_serial=repartition_serial+1 WHERE id=ANY($1::int8[])", &[&ids]).await?;
            // the cache must not keep the serial read before the bump
            tx.invalidate_model("account.tax", Some(&["repartition_serial"]))
                .await?;
        }
        Ok(guard)
    }
    pub(crate) fn add(&self, ids: &[i64]) -> Result<()> {
        self.state
            .lock()
            .map_err(|_| Error::internal("Tax edit scope is poisoned."))?
            .taxes
            .extend(ids);
        Ok(())
    }
    pub(crate) fn deleting(&self, ids: &[i64]) -> Result<()> {
        self.state
            .lock()
            .map_err(|_| Error::internal("Tax edit scope is poisoned."))?
            .deleting
            .extend(ids);
        Ok(())
    }
    pub(crate) async fn validate(&self, tx: &mut Transaction, env: &Env) -> Result<()> {
        if !self.outer {
            return Ok(());
        }
        let (ids, before): (Vec<i64>, _) = {
            let s = self
                .state
                .lock()
                .map_err(|_| Error::internal("Tax edit scope is poisoned."))?;
            (
                s.taxes.difference(&s.deleting).copied().collect(),
                s.before.clone(),
            )
        };
        let changed: Vec<i64> = calculations(tx, &ids)
            .await?
            .into_iter()
            .filter(|(id, now)| before.get(id).is_some_and(|then| then != now))
            .map(|(id, _)| id)
            .collect();
        if let Some(name) = on_posted_entry(tx, "t.id=ANY($1::int8[])", &changed).await? {
            return Err(Error::validation(format!(
                "Posted entries use the tax {name}, so its calculation cannot change: their credit \
                 notes must repeat it. Duplicate the tax, change the copy and archive this one."
            )));
        }
        super::validation::validate(&env.records("account.tax")?.browse(ids)?, tx).await
    }
}

/// What decides the amounts of each existing tax among `ids`. The shares of the distribution count,
/// its accounts and tags do not. The sequence counts once a tax of the company tree raises the base
/// of later ones; without such a tax the order changes no amount.
async fn calculations(tx: &mut Transaction, ids: &[i64]) -> Result<Vec<(i64, String)>> {
    tx.flush().await?;
    let rows = tx
        .query(
            "SELECT t.id::int8, jsonb_build_array(t.amount_type, trim_scale(t.amount), \
                 COALESCE(NULLIF(t.price_include_override, ''), c.account_price_include), \
                 COALESCE(t.include_base_amount, false), \
                 COALESCE(t.is_base_affected, false), \
                 CASE WHEN EXISTS (SELECT 1 FROM account_tax b WHERE b.root_company_id=t.root_company_id \
                                   AND b.include_base_amount) THEN t.sequence END, \
                 (SELECT jsonb_agg(trim_scale(r.factor_percent) ORDER BY r.factor_percent) \
                  FROM account_tax_repartition_line r \
                  WHERE r.tax_id=t.id AND r.document_type='invoice' AND r.repartition_type='tax'))::text \
             FROM account_tax t JOIN res_company c ON c.id=t.company_id \
             WHERE t.id=ANY($1::int8[]) ORDER BY t.id",
            &[&ids],
        )
        .await?;
    rows.iter()
        .map(|row| Ok((row.try_get(0).map_err(db)?, row.try_get(1).map_err(db)?)))
        .collect()
}

/// The name of a tax that a posted entry carries, among the taxes `t` that `taxes` selects (SQL
/// with `ids` as `$1`).
pub(super) async fn on_posted_entry(
    tx: &mut Transaction,
    taxes: &str,
    ids: &[i64],
) -> Result<Option<String>> {
    if ids.is_empty() {
        return Ok(None);
    }
    tx.query(
        &format!(
            "SELECT t.name->>'en_US' FROM account_tax t WHERE {taxes} \
             AND EXISTS (SELECT 1 FROM account_move_line_account_tax_rel r \
                 JOIN account_move_line l ON l.id=r.account_move_line_id \
                 JOIN account_move m ON m.id=l.move_id \
                 WHERE r.account_tax_id=t.id AND m.state='posted') ORDER BY t.id LIMIT 1"
        ),
        &[&ids],
    )
    .await?
    .first()
    .map(|row| row.try_get(0).map_err(db))
    .transpose()
}

fn db(error: impl std::error::Error + Send + Sync + 'static) -> Error {
    Error::db("Reading the use of the taxes failed.").with_source(error)
}
impl Drop for Guard {
    fn drop(&mut self) {
        let mut s = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        s.depth -= 1;
        if self.outer {
            s.taxes.clear();
            s.deleting.clear();
            s.before.clear();
        }
    }
}
