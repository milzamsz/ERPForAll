// SPDX-License-Identifier: MIT OR Apache-2.0
//! The G/L account a purchase line counts against in the budget: the one its vendor bill line will
//! get. A commitment and the actual that replaces it then meet on the same budget line.
//!
//! The account is recorded when a request is approved or an order confirmed, with the product it
//! was found for. Later changes of the product's own accounts do not move funds; another product on
//! the line does. A line without a record was bought before this rule and stays uncounted until
//! someone counts it on purpose.

use std::collections::{BTreeMap, BTreeSet};

use super::*;
use erp_sdk::{Notice, NoticeKind};

/// The account recorded for one purchase line. Written only by [`purchase_accounts`].
#[model(
    name = "account.budget.source",
    description = "Budget Account of a Purchase Line",
    order = "id",
    company_access = direct(field = "company_id", branch = "exact", empty = "deny"),
    constraints = [("_line", "UNIQUE (source_model, source_id)", "A purchase line has one budget account.")]
)]
pub struct AccountBudgetSource {
    #[field(many2one, comodel = "res.company", required = true, string = "Company")]
    pub company_id: Option<RecId>,
    #[field(char, required = true, string = "Source Model")]
    pub source_model: Option<Arc<str>>,
    #[field(bigint, required = true, string = "Source Line")]
    pub source_id: BigInt,
    /// The product the account was found for.
    #[field(bigint, string = "Product")]
    pub product_id: Option<BigInt>,
    /// Empty for a stocked product and when no account was found.
    #[field(
        many2one,
        comodel = "account.account",
        ondelete = "set null",
        string = "Account"
    )]
    pub account_id: Option<RecId>,
}

/// When a line's account is looked up again.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Resolve {
    /// Only when the recorded product is no longer the line's product, or no account was found for
    /// a line that now counts.
    Recorded,
    /// Also when nothing or no account is recorded: the count of earlier purchases.
    Missing,
    /// Always: approval, confirmation and a line added to a confirmed order.
    Fresh,
}

/// A purchase line whose account is looked up or read back.
#[derive(Debug, Clone)]
pub struct PurchaseItem {
    pub source_model: &'static str,
    pub source_id: i64,
    pub source_ref: String,
    pub company_id: i64,
    pub product_id: Option<i64>,
    pub date: Date,
    pub resolve: Resolve,
    /// Whether the line now counts through this account. The account of a free line, or of one
    /// with an asset, is recorded for later edits and its absence is not announced.
    pub counts: bool,
}

/// The account of each item, by source id; an item without an entry counts in no budget kept by
/// account. All items share one source model. A line for which no account is found is announced.
///
/// # Errors
///
/// The refusals of the bill's own account rule: an archived account or one of another company.
pub async fn purchase_accounts(
    tx: &mut Transaction,
    env: &Env,
    items: &[PurchaseItem],
) -> Result<BTreeMap<i64, i64>> {
    let mut found = BTreeMap::new();
    let Some(first) = items.first() else {
        return Ok(found);
    };
    if !erp_addon_base::feature_gate::group_enabled(tx, crate::BUDGET_AVC_GROUP).await? {
        return Ok(found);
    }
    let ids: Vec<i64> = items.iter().map(|item| item.source_id).collect();
    let mut recorded = BTreeMap::new();
    for row in tx
        .query(
            "SELECT source_id::int8, product_id::int8, account_id::int8 FROM account_budget_source \
             WHERE source_model = $1 AND source_id = ANY($2::int8[])",
            &[&first.source_model, &ids],
        )
        .await?
    {
        recorded.insert(
            row.try_get::<_, i64>(0).map_err(db)?,
            (
                row.try_get::<_, Option<i64>>(1).map_err(db)?,
                row.try_get::<_, Option<i64>>(2).map_err(db)?,
            ),
        );
    }
    let mut open = Vec::new();
    for item in items {
        let record = recorded.get(&item.source_id);
        let same_product = record.filter(|(product, _)| *product == item.product_id);
        let look_up = match item.resolve {
            Resolve::Recorded => record.is_some_and(|(product, account)| {
                *product != item.product_id || (account.is_none() && item.counts)
            }),
            Resolve::Missing => same_product.is_none_or(|(_, account)| account.is_none()),
            Resolve::Fresh => true,
        };
        if look_up {
            open.push(item);
        } else if let Some((_, Some(account))) = same_product {
            found.insert(item.source_id, *account);
        }
    }
    // Without a budget kept by account nothing below can change a figure.
    let companies: Vec<i64> = open.iter().map(|item| item.company_id).collect();
    let by_account: BTreeSet<i64> = tx
        .query(
            "SELECT DISTINCT b.company_id::int8 FROM account_budget b \
             JOIN account_budget_line l ON l.budget_id = b.id \
             WHERE b.company_id = ANY($1::int8[]) AND b.state = 'validate' \
             AND (l.account_id IS NOT NULL OR l.account_group_id IS NOT NULL)",
            &[&companies],
        )
        .await?
        .iter()
        .map(|row| row.try_get(0).map_err(db))
        .collect::<Result<_>>()?;
    open.retain(|item| by_account.contains(&item.company_id));
    if open.is_empty() {
        return Ok(found);
    }
    let products: Vec<i64> = open.iter().filter_map(|item| item.product_id).collect();
    let stocked: BTreeSet<i64> = tx
        .query(
            "SELECT p.id::int8 FROM product_product p JOIN product_template t ON t.id = p.product_tmpl_id \
             WHERE p.id = ANY($1::int8[]) AND t.is_storable",
            &[&products],
        )
        .await?
        .iter()
        .map(|row| row.try_get(0).map_err(db))
        .collect::<Result<_>>()?;
    // A buyer need not read the chart of accounts; the account only decides which budget applies.
    let reader = env.sudo(true);
    let mut journals = BTreeMap::new();
    let mut resolved = BTreeMap::new();
    let mut without = BTreeSet::new();
    for item in open {
        let account = if item.product_id.is_some_and(|id| stocked.contains(&id)) {
            None
        } else {
            let key = (item.company_id, item.product_id, item.date);
            let account = match resolved.get(&key) {
                Some(account) => *account,
                None => {
                    let journal = match journals.get(&item.company_id) {
                        Some(journal) => *journal,
                        None => {
                            let journal = crate::moves::document_journal(
                                tx,
                                &reader,
                                item.company_id,
                                "purchase",
                            )
                            .await?;
                            journals.insert(item.company_id, journal);
                            journal
                        }
                    };
                    let account = crate::product_accounts::purchase_account(
                        tx,
                        &reader,
                        item.company_id,
                        journal,
                        item.date,
                        item.product_id,
                    )
                    .await?;
                    resolved.insert(key, account);
                    account
                }
            };
            if account.is_none() && item.counts {
                without.insert(item.source_ref.clone());
            }
            account
        };
        if let Some(account) = account {
            found.insert(item.source_id, account);
        }
        tx.execute(
            "INSERT INTO account_budget_source (company_id, source_model, source_id, product_id, \
             account_id, create_uid, create_date, write_uid, write_date) \
             VALUES ($1, $2, $3, $4, $5, $6, now() AT TIME ZONE 'UTC', $6, now() AT TIME ZONE 'UTC') \
             ON CONFLICT (source_model, source_id) DO UPDATE SET company_id = EXCLUDED.company_id, \
             product_id = EXCLUDED.product_id, account_id = EXCLUDED.account_id, \
             write_uid = EXCLUDED.write_uid, write_date = EXCLUDED.write_date",
            &[
                &item.company_id,
                &item.source_model,
                &item.source_id,
                &item.product_id,
                &account,
                &env.uid(),
            ],
        )
        .await?;
    }
    if !without.is_empty() {
        tx.post_notice(Notice::new(
            NoticeKind::Other,
            "account.budget",
            format!(
                "No expense account was found for some items of {}. Budgets by account do not count \
                 them. Set an expense account on the product or its category.",
                without.into_iter().collect::<Vec<_>>().join(", ")
            ),
        ));
    }
    Ok(found)
}
