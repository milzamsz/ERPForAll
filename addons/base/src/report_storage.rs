// SPDX-License-Identifier: MIT OR Apache-2.0
//! Keep ORM domains, rule joins and provider SQL on the same analytical relations.
use erp_sdk::prelude::*;

/// Select the installed reporting schema for one read operation.
///
/// # Errors
/// Refuse missing, shadowed or inaccessible projections instead of scanning the ledger.
pub async fn read<T>(
    env: &Env,
    tx: &mut Transaction,
    operation: impl AsyncFnOnce(&mut Transaction) -> Result<T>,
) -> Result<T> {
    let mut tables = Vec::new();
    for (owner, sources) in erp_sdk::extensions::items::<&[&str]>("base.report_storage")? {
        if env.registry().addons().iter().any(|a| a.name == owner) {
            tables.extend_from_slice(sources);
        }
    }
    if tables.is_empty() {
        return operation(tx).await;
    }
    tx.with_reporting_schema(async |tx| {
        let missing = tx.query(
            "SELECT name FROM unnest($1::text[]) AS sources(name)
             WHERE to_regclass(format('%I',name)) IS DISTINCT FROM
                   to_regclass(format('erp_htap.%I',name))
                OR NOT EXISTS (
                    SELECT FROM pg_class c WHERE c.oid=to_regclass(format('public.%I',name))
                    AND NOT c.relrowsecurity AND has_table_privilege(c.oid,'SELECT'))
                OR NOT coalesce(has_table_privilege(to_regclass(format('erp_htap.%I',name)), 'SELECT'),false)",
            &[&tables],
        ).await?;
        if !missing.is_empty() {
            return Err(Error::access("Reporting projections are unavailable."));
        }
        operation(tx).await
    }).await
}
