// SPDX-License-Identifier: MIT OR Apache-2.0
//! Monthly transaction storage with a private, globally unique document key.
use crate::Transaction;
use erp_fields::{Cell, Error, FieldType, RealId, RecId, Result};
use erp_registry::{ModelSpec, Registry};
use std::collections::BTreeSet;

/// Native model owners declare the business time column and any integrity objects
/// whose scope spans multiple months.
pub struct MonthlyTable {
    /// Technical model name.
    pub model: &'static str,
    /// Stored date or timestamp column.
    pub key: &'static str,
    /// Additional columns required for cross-month constraints.
    pub columns: &'static [&'static str],
    /// Global unique or exclusion index names on the key table.
    pub globals: &'static [&'static str],
}

/// Transaction storage declarations from linked addons.
#[linkme::distributed_slice]
pub static MONTHLY_TABLES: [MonthlyTable];

pub(crate) fn declaration(spec: &ModelSpec) -> Option<&'static MonthlyTable> {
    MONTHLY_TABLES.iter().find(|entry| entry.model == spec.name)
}

impl Transaction {
    /// Reuse prepared plans for the repeated point lookups in a single document write.
    /// A new custom plan can cost more than the lookup on a parent with many leaves.
    /// Leave batches, read routes, ordinary tables and explicit DBA choices alone.
    ///
    /// # Errors
    /// Reject unknown models and undeclared storage. Propagate the operation and SQL errors.
    /// A cancelled scope needs rollback, just like a cancelled report schema switch.
    pub async fn with_monthly_point_plans<T>(
        &mut self,
        models: &[&str],
        documents: usize,
        work: impl AsyncFnOnce(&mut Self) -> Result<T>,
    ) -> Result<T> {
        if documents != 1 || self.intent().is_read() {
            return work(self).await;
        }
        let mut tables = Vec::with_capacity(models.len());
        for model in models {
            let spec = self
                .registry()
                .model(model)
                .filter(|spec| declaration(spec).is_some())
                .ok_or_else(|| Error::programming(format!("No monthly storage for {model}")))?;
            tables.push(spec.table.clone());
        }
        let guard = self.guard();
        let changed = self
            .query(
                "SELECT pg_catalog.set_config('plan_cache_mode','force_generic_plan',true)
             WHERE pg_catalog.current_setting('plan_cache_mode')='auto' AND EXISTS (
               SELECT FROM pg_catalog.pg_class c
               WHERE c.relnamespace='public'::regnamespace AND c.relkind='p'
                 AND c.relname=ANY($1::name[]))",
                &[&tables],
            )
            .await?;
        if changed.is_empty() {
            guard.disarm();
            return work(self).await;
        }
        let result = work(self).await;
        if !self.is_aborted_or_released() {
            self.query(
                "SELECT pg_catalog.set_config('plan_cache_mode','auto',true)",
                &[],
            )
            .await?;
        }
        guard.disarm();
        result
    }
}

/// A clean, common time key can narrow an ID fetch to one partition. This is only
/// a hint: callers must retry misses without the predicate, including after raw SQL
/// moved a row. Never read the private key table or infer dates from record IDs.
pub(crate) fn fetch_key(
    tx: &Transaction,
    spec: &ModelSpec,
    ids: &[RealId],
) -> Option<(&'static str, Cell)> {
    let field = spec.field(declaration(spec)?.key)?;
    let cache = tx.cache.model(spec.id)?;
    let clean = |id: &RealId| {
        let id = RecId::real(*id);
        if cache.is_dirty(field.id, id) {
            return None;
        }
        cache.get(field.id, id)
    };
    let (first, rest) = ids.split_first()?;
    let value = clean(first)?;
    if !field.store
        || !matches!(value, Cell::Date(_) | Cell::DateTime(_))
        || !rest.iter().all(|id| clean(id).as_ref() == Some(&value))
    {
        return None;
    }
    Some((field.name, value))
}

/// Produce one reviewable migration statement without changing the database.
/// Run it as the owner after loading the matching monthly SQL in an offline transaction.
///
/// # Errors
/// Reject absent or ambiguous declarations, non-stored time keys, missing integrity
/// columns and models already using the leaf partition retention policy.
pub fn monthly_migration_sql(registry: &Registry, model: &str) -> Result<String> {
    let spec = registry
        .model(model)
        .ok_or_else(|| Error::validation(format!("Unknown model {model}")))?;
    let mut entries = MONTHLY_TABLES.iter().filter(|entry| entry.model == model);
    let entry = entries
        .next()
        .ok_or_else(|| Error::validation(format!("No monthly storage declaration for {model}")))?;
    if entries.next().is_some() || spec.partition.is_some() {
        return Err(Error::validation(format!(
            "Conflicting partition declarations for {model}"
        )));
    }
    if !spec.field(entry.key).is_some_and(|field| {
        field.store && matches!(field.ty, FieldType::Date | FieldType::Datetime)
    }) || entry
        .columns
        .iter()
        .any(|column| !spec.field(column).is_some_and(|f| f.store))
    {
        return Err(Error::validation(format!(
            "Invalid monthly storage fields for {model}"
        )));
    }
    let array = |values: &[&str]| {
        let items = values
            .iter()
            .map(|v| erp_sql::literal(v))
            .collect::<Vec<_>>()
            .join(", ");
        format!("ARRAY[{items}]::text[]")
    };
    Ok(format!(
        "SELECT erp_keys.convert({}, {}, {}, {});",
        erp_sql::literal(&spec.table),
        erp_sql::literal(entry.key),
        array(entry.columns),
        array(entry.globals)
    ))
}

pub(crate) async fn existing(
    tx: &mut Transaction,
    registry: &Registry,
) -> Result<BTreeSet<String>> {
    let names: Vec<_> = registry
        .models()
        .iter()
        .filter(|m| declaration(m).is_some())
        .map(|m| m.table.as_str())
        .collect();
    if names.is_empty() {
        return Ok(BTreeSet::new());
    }
    let rows = tx
        .query(
            "SELECT c.relname::text, pg_get_partkeydef(c.oid),
                EXISTS (SELECT FROM pg_constraint k
                  WHERE k.conrelid=to_regclass(format('erp_keys.%I',c.relname))
                  AND k.contype='p' AND pg_get_constraintdef(k.oid)='PRIMARY KEY (id)') AND
                (SELECT count(*)=3 FROM pg_trigger WHERE tgrelid=c.oid AND tgenabled='O'
                  AND tgname IN ('erp_global_key','00_global_key','erp_clear_keys'))
         FROM pg_class c WHERE c.relnamespace='public'::regnamespace
         AND c.relkind='p' AND c.relname::text=ANY($1::text[])",
            &[&names],
        )
        .await?;
    let mut found = BTreeSet::new();
    for row in rows {
        let table: String = row.get(0);
        let entry = registry
            .models()
            .iter()
            .find(|m| m.table == table)
            .and_then(declaration)
            .ok_or_else(|| Error::programming("Unknown monthly table"))?;
        if !row.get::<_, bool>(2) || row.get::<_, String>(1) != format!("RANGE ({})", entry.key) {
            return Err(Error::programming(format!(
                "Invalid monthly storage for {table}"
            )));
        }
        for index in entry.globals {
            if tx.query("SELECT 1 FROM pg_index WHERE indrelid=to_regclass(format('erp_keys.%I',$1::text))
                AND indexrelid=to_regclass(format('erp_keys.%I',$2::text)) AND indisvalid
                AND (indisunique OR indisexclusion)", &[&table,index]).await?.is_empty() {
                return Err(Error::programming(format!("Missing global key {index}")));
            }
        }
        found.insert(table);
    }
    Ok(found)
}
