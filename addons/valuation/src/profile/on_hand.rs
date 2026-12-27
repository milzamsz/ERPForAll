// SPDX-License-Identifier: MIT OR Apache-2.0
//! Stock on hand keeps its control account and cost method until a posting moves it. A category or
//! rule that names others would stop every movement of the product, so refuse the change itself.
use super::{resolve::db, transition::supported_pair};
use erp_sdk::prelude::*;
use std::collections::BTreeSet;

/// A cost pool with the account and method that its product would get instead.
#[derive(PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Displaced {
    pool: (i64, i64, Option<i64>),
    held: (String, Option<i64>),
    now: (String, i64),
    name: String,
}

/// The displaced stock of these product templates, or of the books of these posting rules.
pub(super) async fn displaced(
    tx: &mut Transaction,
    templates: Option<Vec<i64>>,
    rules: Option<Vec<i64>>,
) -> Result<BTreeSet<Displaced>> {
    tx.flush().await?;
    let mut effective = include_str!("effective.sql").to_owned();
    for (binding, value) in [
        ("$1", "held.book_id"),
        ("$2", "held.product_id"),
        ("$3", "held.cost_site_id"),
        ("$4", "boundary.day"),
        ("$5", "'method_transition'"),
        ("$6", "NULL::bigint"),
    ] {
        effective = effective.replace(binding, value);
    }
    let sql = format!(include_str!("on_hand.sql"), effective = effective);
    tx.query(&sql, &[&templates, &rules])
        .await?
        .iter()
        .map(|row| {
            Ok(Displaced {
                pool: (
                    row.try_get(0).map_err(db)?,
                    row.try_get(1).map_err(db)?,
                    row.try_get(2).map_err(db)?,
                ),
                held: (row.try_get(3).map_err(db)?, row.try_get(4).map_err(db)?),
                now: (row.try_get(5).map_err(db)?, row.try_get(6).map_err(db)?),
                name: row.try_get(7).map_err(db)?,
            })
        })
        .collect()
}

/// Refuse the stock that this change displaces. Stock that was displaced before it does not count.
fn refuse(before: &BTreeSet<Displaced>, after: &BTreeSet<Displaced>) -> Result<()> {
    let names: BTreeSet<&str> = after
        .difference(before)
        .map(|stock| stock.name.as_str())
        .collect();
    if names.is_empty() {
        return Ok(());
    }
    let shown = names.iter().take(5).copied().collect::<Vec<_>>().join(", ");
    let more = match names.len().saturating_sub(5) {
        0 => String::new(),
        more => format!(" and {more} more products"),
    };
    Err(Error::validation(format!(
        "This change would give the stock on hand of {shown}{more} another stock account or cost method, and its receipts and deliveries would stop. Make the change when no stock is on hand, or once a posting rule for the product that keeps the present account and method is in effect."
    )))
}

/// A posting rule can start or end when the stock on hand keeps its account and method. An average
/// and a periodic average on the same account are carried over with a cost method transition.
pub(super) async fn check_rules(
    tx: &mut Transaction,
    rules: Vec<i64>,
    before: &BTreeSet<Displaced>,
) -> Result<()> {
    let mut after = displaced(tx, None, Some(rules)).await?;
    after.retain(|stock| {
        stock.held.1 != Some(stock.now.1) || !supported_pair(&stock.held.0, &stock.now.0)
    });
    refuse(before, &after)
}

erp_sdk::model_ref!(Template = "product.template");
#[extend(Template, addon = "valuation")]
struct StockedTemplate {}

#[methods(Template, addon = "valuation")]
impl StockedTemplate {
    #[method(override)]
    async fn write(
        this: &RecordSet<Template>,
        tx: &mut Transaction,
        vals: RawVals,
        sup: Super,
    ) -> Result<()> {
        let records = this.as_records();
        if !vals.contains("categ_id") {
            return sup.call(tx, records, (vals,)).await;
        }
        tx.savepoint(async move |tx| {
            let before = displaced(tx, Some(records.ids()), None).await?;
            let (): () = sup.call(tx, records, (vals,)).await?;
            refuse(&before, &displaced(tx, Some(records.ids()), None).await?)
        })
        .await
    }
}

erp_sdk::model_ref!(Category = "product.category");
#[extend(Category, addon = "valuation")]
struct StockedCategory {}

#[methods(Category, addon = "valuation")]
impl StockedCategory {
    #[method(override)]
    async fn write(
        this: &RecordSet<Category>,
        tx: &mut Transaction,
        vals: RawVals,
        sup: Super,
    ) -> Result<()> {
        let records = this.as_records();
        if !vals.contains("parent_id") {
            return sup.call(tx, records, (vals,)).await;
        }
        tx.savepoint(async move |tx| {
            tx.flush().await?;
            let templates = tx
                .query(
                    "SELECT DISTINCT t.id FROM product_template t
                       JOIN product_category c ON c.id=t.categ_id
                       JOIN product_category moved ON moved.id=ANY($1) AND starts_with(c.parent_path,moved.parent_path)",
                    &[&records.ids()],
                )
                .await?
                .iter()
                .map(|row| row.try_get(0).map_err(db))
                .collect::<Result<Vec<i64>>>()?;
            let before = displaced(tx, Some(templates.clone()), None).await?;
            let (): () = sup.call(tx, records, (vals,)).await?;
            refuse(&before, &displaced(tx, Some(templates), None).await?)
        })
        .await
    }
}
