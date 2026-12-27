// SPDX-License-Identifier: MIT OR Apache-2.0
//! An active budget also counts the orders and requests that were approved before it.

use crate::order::PurchaseOrder;
use erp_addon_account::budget::AccountBudget;
use erp_sdk::migrations::SemverVersion;
use erp_sdk::prelude::*;
use erp_sdk::{Notice, NoticeKind};

fn db(error: impl std::fmt::Display) -> Error {
    Error::db(format!(
        "The purchases of a budget could not be read: {error}"
    ))
}

#[extend(AccountBudget, addon = "purchase")]
struct EarlierPurchases {}

#[methods(AccountBudget, addon = "purchase")]
impl EarlierPurchases {
    #[method(override)]
    async fn _record_earlier_purchases(
        this: &RecordSet<AccountBudget>,
        tx: &mut Transaction,
        sup: Super,
    ) -> Result<()> {
        let (): () = sup.call(tx, this.as_records(), ()).await?;
        tx.flush().await?;
        // Orders dated in the period of a line (one day more on both sides: an order is dated in
        // UTC, its budget in the company's zone), from a request of that period, or carried into
        // this budget from an earlier year.
        let budgets = tx
            .query(
                "SELECT b.company_id::int8,
                    ARRAY(SELECT o.id::int8 FROM purchase_order o
                          WHERE o.company_id=b.company_id AND o.state='purchase' AND o.id IN (
                              SELECT d.id FROM purchase_order d
                              JOIN (SELECT DISTINCT date_from,date_to FROM account_budget_line WHERE budget_id=b.id) p
                                ON d.date_order::date BETWEEN p.date_from-1 AND p.date_to+1
                              WHERE d.company_id=b.company_id AND d.state='purchase'
                              UNION
                              SELECT l.order_id FROM purchase_request q
                              JOIN (SELECT DISTINCT date_from,date_to FROM account_budget_line WHERE budget_id=b.id) p
                                ON q.date BETWEEN p.date_from AND p.date_to
                              JOIN purchase_request_line s ON s.request_id=q.id
                              JOIN purchase_order_line l ON l.request_line_id=s.id
                              WHERE q.company_id=b.company_id
                              UNION
                              SELECT l.order_id FROM account_budget_line p
                              JOIN account_budget_commitment c ON c.budget_line_id=p.id
                                AND c.source_model='purchase.order.line' AND c.state IN ('open','partially_billed')
                              JOIN purchase_order_line l ON l.id=c.source_id
                              WHERE p.budget_id=b.id)
                          ORDER BY o.id),
                    ARRAY(SELECT s.id::int8 FROM purchase_request_line s
                          JOIN purchase_request q ON q.id=s.request_id
                          WHERE q.company_id=b.company_id AND q.state='approved' AND EXISTS (
                              SELECT 1 FROM account_budget_line p
                              WHERE p.budget_id=b.id AND q.date BETWEEN p.date_from AND p.date_to)
                          ORDER BY s.id)
                 FROM account_budget b WHERE b.id=ANY($1::int8[]) AND b.state='validate'
                   AND COALESCE(b.budget_type,'opex') IN ('opex','capex') ORDER BY b.id",
                &[&this.ids()],
            )
            .await?;
        for row in budgets {
            let company: i64 = row.try_get(0).map_err(db)?;
            let orders: Vec<i64> = row.try_get(1).map_err(db)?;
            let requests: Vec<i64> = row.try_get(2).map_err(db)?;
            // Accounting may not read purchases. Only the amounts reach the budget.
            let env = this.env().with_company(company)?.sudo(true);
            crate::order::record_earlier_exposure(tx, &env, &orders, &requests).await?;
        }
        Ok(())
    }
}

#[methods(PurchaseOrder, addon = "purchase")]
impl PurchaseOrder {
    /// Counts orders that another system confirmed. They exist already, so a strict budget
    /// reports them instead of refusing them.
    #[method]
    async fn _record_restored_commitment(
        this: &RecordSet<PurchaseOrder>,
        tx: &mut Transaction,
    ) -> Result<()> {
        let orders = this.ids();
        crate::order::record_earlier_exposure(tx, this.env(), &orders, &[]).await?;
        let exceeded = tx
            .query(
                "SELECT DISTINCT o.name::text, b.name::text, l.name::text
                 FROM purchase_order_line s
                 JOIN purchase_order o ON o.id=s.order_id
                 JOIN account_budget_commitment c ON c.source_model='purchase.order.line'
                   AND c.source_id=s.id AND c.state IN ('open','partially_billed')
                 JOIN account_budget_line l ON l.id=c.budget_line_id AND l.avc_status='exceeded'
                 JOIN account_budget b ON b.id=l.budget_id
                 WHERE s.order_id=ANY($1::int8[]) ORDER BY 1,2,3",
                &[&orders],
            )
            .await?;
        for row in exceeded {
            let [order, budget, line]: [String; 3] = [
                row.try_get(0).map_err(db)?,
                row.try_get(1).map_err(db)?,
                row.try_get(2).map_err(db)?,
            ];
            tx.post_notice(Notice::new(
                NoticeKind::Other,
                "account.budget",
                format!(
                    "Order {order} is recorded, but budget line {budget} / {line} is now exceeded. Raise the budget or cancel an order that is no longer needed."
                ),
            ));
        }
        Ok(())
    }
}

/// Budgets approved before 1.23 missed earlier orders and requests, and those without a selected
/// budget line. At the end, because reading products needs the columns that other addons add.
#[erp_sdk::migration(addon = "purchase", version = "1.23", stage = end)]
async fn count_missed_purchases(tx: &mut Transaction, _from: &SemverVersion) -> Result<()> {
    if !erp_addon_base::feature_gate::group_enabled(tx, erp_addon_account::BUDGET_AVC_GROUP).await?
    {
        return Ok(());
    }
    let budgets = tx
        .env()
        .records("account.budget")?
        .search(tx, &Domain::condition("state", Operator::Eq, "validate")?)
        .await?;
    for id in budgets.ids() {
        let budget = budgets.browse([id])?;
        let refreshed = tx
            .savepoint(async |tx| {
                budget
                    .call::<_, ()>(tx, "action_refresh_practical", ())
                    .await
            })
            .await;
        if let Err(error) = refreshed {
            tracing::warn!(
                target: "erp::migration",
                budget = id,
                "purchase 1.23: this budget keeps its old figures; choose Refresh Availability on it after correcting: {error}"
            );
        }
    }
    Ok(())
}
