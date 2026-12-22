// SPDX-License-Identifier: MIT OR Apache-2.0
//! Count the open purchases of a budget that were recorded before budgets kept by account saw
//! them. Nothing changes until the manager has read the effect on each budget line and applies it.
use std::collections::BTreeMap;

use erp_addon_account::budget::AccountBudget;
use erp_addon_account::budget::avc::Resolve;
use erp_sdk::prelude::*;
use erp_sdk::{Operation, SavepointOutcome};

use crate::order::strip_default_context;

/// The account addon's budget, with the count of its open purchases.
#[extend(AccountBudget, addon = "purchase")]
struct BudgetPurchases {}

const MANAGER_GROUP: &str = "account.group_account_manager";

#[model(name = "purchase.budget.recount", description = "Count Open Purchases", kind = "transient", company_access = parent(edge = "budget_id"))]
pub struct BudgetRecount {
    #[field(
        many2one,
        comodel = "account.budget",
        required = true,
        readonly = true,
        ondelete = "cascade",
        string = "Budget"
    )]
    pub budget_id: Option<RecId>,
    #[field(integer, readonly = true, string = "Purchase Orders")]
    pub order_count: i32,
    #[field(integer, readonly = true, string = "Purchase Requests")]
    pub request_count: i32,
    /// Open reservations and commitments of each budget line that changes, before and after.
    #[field(text, readonly = true, string = "Effect")]
    pub effect: Option<Arc<str>>,
    /// The orders and request lines the effect was calculated from.
    #[field(text, readonly = true, string = "Counted Records")]
    pub sources: Option<Arc<str>>,
}

fn db(error: impl std::fmt::Display) -> Error {
    Error::db(format!(
        "The open purchases of a budget could not be read: {error}"
    ))
}

/// Confirmed orders and approved requests of the budget's company and dates with a line that no
/// account-keyed budget has counted. Stocked products are left out: they carry no account. So are
/// lines with an asset or a chosen budget account, which have always been counted by it.
async fn uncounted(tx: &mut Transaction, budget: i64) -> Result<(Vec<i64>, Vec<i64>)> {
    let orders = tx
        .query(
            "SELECT DISTINCT o.id::int8 FROM account_budget b \
             JOIN purchase_order o ON o.company_id = b.company_id AND o.state = 'purchase' \
              AND o.date_order::date BETWEEN b.date_from AND b.date_to \
             JOIN purchase_order_line l ON l.order_id = o.id AND l.display_type IS NULL \
              AND l.asset_id IS NULL AND l.price_subtotal > 0 \
             LEFT JOIN purchase_request_line q ON q.id = l.request_line_id \
             LEFT JOIN account_budget_line chosen ON chosen.id = q.budget_line_id \
             LEFT JOIN product_product p ON p.id = l.product_id \
             LEFT JOIN product_template t ON t.id = p.product_tmpl_id \
             WHERE b.id = $1 AND chosen.account_id IS NULL AND NOT COALESCE(t.is_storable, false) AND NOT EXISTS ( \
               SELECT 1 FROM account_budget_source s \
               WHERE s.source_model = 'purchase.order.line' AND s.source_id = l.id \
                 AND s.account_id IS NOT NULL) \
             ORDER BY 1",
            &[&budget],
        )
        .await?
        .iter()
        .map(|row| row.try_get(0).map_err(db))
        .collect::<Result<_>>()?;
    let requests = tx
        .query(
            "SELECT l.id::int8 FROM account_budget b \
             JOIN purchase_request r ON r.company_id = b.company_id AND r.state = 'approved' \
              AND r.date BETWEEN b.date_from AND b.date_to \
             JOIN purchase_request_line l ON l.request_id = r.id AND l.asset_id IS NULL \
             LEFT JOIN account_budget_line chosen ON chosen.id = l.budget_line_id \
             LEFT JOIN product_product p ON p.id = l.product_id \
             LEFT JOIN product_template t ON t.id = p.product_tmpl_id \
             WHERE b.id = $1 AND chosen.account_id IS NULL AND NOT COALESCE(t.is_storable, false) AND NOT EXISTS ( \
               SELECT 1 FROM account_budget_source s \
               WHERE s.source_model = 'purchase.request.line' AND s.source_id = l.id \
                 AND s.account_id IS NOT NULL) \
             ORDER BY 1",
            &[&budget],
        )
        .await?
        .iter()
        .map(|row| row.try_get(0).map_err(db))
        .collect::<Result<_>>()?;
    Ok((orders, requests))
}

/// Label and open amount (reserved and committed) of every line of the company's active budgets:
/// one order can count in several of them.
async fn open_amounts(
    tx: &mut Transaction,
    company: i64,
) -> Result<BTreeMap<i64, (String, Decimal)>> {
    tx.flush().await?;
    tx.query(
        "SELECT l.id::int8, concat_ws(' / ', b.name::text, l.name::text), \
                COALESCE(l.reserved_amount, 0) + COALESCE(l.committed_amount, 0) \
         FROM account_budget_line l JOIN account_budget b ON b.id = l.budget_id \
         WHERE b.company_id = $1 AND b.state = 'validate' ORDER BY l.id",
        &[&company],
    )
    .await?
    .iter()
    .map(|row| {
        Ok((
            row.try_get(0).map_err(db)?,
            (row.try_get(1).map_err(db)?, row.try_get(2).map_err(db)?),
        ))
    })
    .collect()
}

/// Count the orders and request lines under locks on their documents: one cancelled or closed
/// meanwhile is a serialization failure, never an open commitment nobody releases.
async fn count(tx: &mut Transaction, env: &Env, orders: &[i64], requests: &[i64]) -> Result<()> {
    tx.flush().await?;
    let held = tx
        .query(
            "SELECT id FROM purchase_order WHERE id = ANY($1::int8[]) AND state = 'purchase' \
             ORDER BY id FOR UPDATE",
            &[&orders],
        )
        .await?;
    let approved = tx
        .query(
            "SELECT id FROM purchase_request WHERE state = 'approved' AND id IN \
             (SELECT request_id FROM purchase_request_line WHERE id = ANY($1::int8[])) \
             ORDER BY id FOR UPDATE",
            &[&requests],
        )
        .await?;
    let expected: i64 = tx
        .query(
            "SELECT count(DISTINCT request_id) FROM purchase_request_line WHERE id = ANY($1::int8[])",
            &[&requests],
        )
        .await?
        .first()
        .ok_or_else(|| Error::invariant("Counting the requests returned no row."))?
        .try_get(0)
        .map_err(db)?;
    if held.len() != orders.len() || i64::try_from(approved.len()).ok() != Some(expected) {
        return Err(Error::conflict(
            "A purchase order or request changed while it was counted; try again.",
        ));
    }
    crate::order::recount_commitments(tx, env, orders).await?;
    let demand = crate::request_exposure::load_demand(
        tx,
        &env.sudo(true),
        requests,
        &[],
        &[],
        Resolve::Missing,
    )
    .await?
    .into_iter()
    .map(|d| d.reservation)
    .collect::<Vec<_>>();
    erp_addon_account::budget::avc::sync_pre_po_reservations(tx, env, &demand).await
}

/// The budget and an environment in its company, for a manager who may change it.
async fn authorize(tx: &mut Transaction, budget: &Records) -> Result<(i64, i64, Env)> {
    let env = budget.env();
    erp_addon_account::require_feature(tx, erp_addon_account::BUDGET_AVC_GROUP).await?;
    if !env.su() && !tx.has_group(env, MANAGER_GROUP).await? {
        return Err(Error::access(
            "Only an accounting manager may count open purchases against a budget.",
        ));
    }
    let id = budget.ensure_one()?.int()?;
    budget.check_access(tx, Operation::Write).await?;
    if !matches!(budget.cell(tx, "state").await?, Cell::Str(state) if state.as_ref() == "validate")
    {
        return Err(Error::user(
            "Approve the budget before counting open purchases.",
        ));
    }
    let company = budget.related(tx, "company_id").await?.int()?;
    Ok((
        id,
        company,
        strip_default_context(env).with_company(company)?,
    ))
}

/// What counting `orders` and `requests` changes, as the manager reads it: each budget line whose
/// open amount moves, then the warnings of the count.
async fn count_with_effect(
    tx: &mut Transaction,
    env: &Env,
    company: i64,
    orders: &[i64],
    requests: &[i64],
) -> Result<String> {
    let before = open_amounts(tx, company).await?;
    let earlier = tx.notices().len();
    count(tx, env, orders, requests).await?;
    let after = open_amounts(tx, company).await?;
    let mut lines: Vec<String> = before
        .iter()
        .filter_map(|(id, (name, open))| {
            let next = after.get(id).map_or(*open, |(_, amount)| *amount);
            (next != *open).then(|| format!("{name}: {open} → {next}"))
        })
        .collect();
    if lines.is_empty() {
        lines.push("No budget line changes.".to_owned());
    }
    lines.extend(
        tx.notices()
            .iter()
            .skip(earlier)
            .filter(|notice| notice.target() == "account.budget")
            .map(|notice| notice.message().to_owned()),
    );
    Ok(lines.join("\n"))
}

fn sources(orders: &[i64], requests: &[i64]) -> String {
    format!("orders {orders:?}, request lines {requests:?}")
}

async fn distinct_requests(tx: &mut Transaction, lines: &[i64]) -> Result<usize> {
    Ok(tx
        .query(
            "SELECT DISTINCT request_id FROM purchase_request_line WHERE id = ANY($1::int8[])",
            &[&lines],
        )
        .await?
        .len())
}

#[methods(AccountBudget, addon = "purchase")]
impl BudgetPurchases {
    /// Show what counting the open purchases would change, without keeping any of it.
    #[method]
    #[rpc(effect = write)]
    async fn action_count_open_purchases(
        this: &RecordSet<AccountBudget>,
        tx: &mut Transaction,
    ) -> Result<Value> {
        let (budget, company, env) = authorize(tx, this.as_records()).await?;
        let (orders, requests) = uncounted(tx, budget).await?;
        let mut preview = None;
        let outcome: SavepointOutcome<()> = tx
            .savepoint_outcome(async |tx| {
                preview = Some(count_with_effect(tx, &env, company, &orders, &requests).await?);
                Err(Error::invariant("Discard the purchase count preview."))
            })
            .await;
        let effect = match (outcome, preview) {
            (SavepointOutcome::RolledBack(_), Some(effect)) => effect,
            // a hard stop refuses the count: the manager reads why before deciding
            (SavepointOutcome::RolledBack(reason), None) => {
                format!("Cannot be applied: {}", reason.message())
            }
            (other, _) => {
                other.into_result()?;
                return Err(Error::invariant("The purchase count preview was kept."));
            }
        };
        let size = |n: usize| {
            i32::try_from(n)
                .map_err(|_| Error::validation("Too many open purchases to count at once."))
        };
        let request_count = size(distinct_requests(tx, &requests).await?)?;
        // Only this action creates the record: a caller may read and apply it, not write one.
        let wizard = env
            .sudo(true)
            .records("purchase.budget.recount")?
            .create(
                tx,
                vec![
                    RawVals::new()
                        .set_cell("budget_id", Cell::Id(budget))
                        .set_cell("order_count", Cell::Int(size(orders.len())?))
                        .set_cell("request_count", Cell::Int(request_count))
                        .set_cell("effect", Cell::Str(effect.into()))
                        .set_cell("sources", Cell::Str(sources(&orders, &requests).into())),
                ],
            )
            .await?;
        let mut action = crate::request::form_action(
            "purchase.budget.recount",
            wizard.int()?,
            "Count Open Purchases",
        );
        if let Value::Json(json) = &mut action {
            Arc::make_mut(json)["target"] = "new".into();
        }
        Ok(action)
    }
}

#[methods(BudgetRecount, addon = "purchase")]
impl BudgetRecount {
    /// Count the open purchases with exactly the effect that was shown. When a purchase or a
    /// budget changed since, nothing is kept and the manager reads the effect again.
    #[method]
    #[rpc(effect = write)]
    async fn action_apply(this: &RecordSet<BudgetRecount>, tx: &mut Transaction) -> Result<()> {
        let wizard = this.as_records();
        wizard.check_access(tx, Operation::Read).await?;
        let shown = wizard.cell(tx, "effect").await?;
        let counted = wizard.cell(tx, "sources").await?;
        let budget = wizard.related(tx, "budget_id").await?;
        let (id, company, env) = authorize(tx, &budget).await?;
        tx.savepoint(async |tx| {
            let (orders, requests) = uncounted(tx, id).await?;
            let effect = count_with_effect(tx, &env, company, &orders, &requests).await?;
            if !matches!(&shown, Cell::Str(shown) if shown.as_ref() == effect)
                || !matches!(&counted, Cell::Str(ids) if ids.as_ref() == sources(&orders, &requests))
            {
                return Err(Error::user(
                    "The open purchases or budgets changed since this effect was shown. Close this \
                     window and choose Count Open Purchases again.",
                ));
            }
            Ok(())
        })
        .await
    }
}
