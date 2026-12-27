// SPDX-License-Identifier: MIT OR Apache-2.0
//! Controlling & Cost Center Accounting Hooks: GL links on analytic lines, product-based
//! default cost center derivation, and posting validation (mandatory policy, validity windows,
//! primary cost locks, direct revenue locks, and commitment locks).

use erp_addon_analytic::allocation::AccountCostAllocationRun;
use erp_addon_analytic::{
    AccountAnalyticDistributionModel, AccountAnalyticLine, is_center_valid_on,
};
use erp_sdk::prelude::*;

fn db(err: impl std::fmt::Display) -> Error {
    Error::db(format!("Controlling query failed: {err}"))
}

/// Extends `account.analytic.line` with links to GL journal items and GL accounts.
#[extend(AccountAnalyticLine, addon = "account")]
pub struct AccountAnalyticLineAccounting {
    /// Original journal item number retained after an authorized reset or deletion of its draft.
    #[field(
        bigint,
        readonly = true,
        copy = false,
        string = "Original Journal Item Number"
    )]
    pub source_journal_item_number: erp_sdk::BigInt,
    /// Originating posted journal item, when generated from a GL entry.
    #[field(
        many2one,
        comodel = "account.move.line",
        ondelete = "cascade",
        index = "btree_not_null",
        string = "Journal Item"
    )]
    pub move_line_id: Option<RecId>,
    /// General ledger account associated with this analytic line.
    #[field(
        many2one,
        comodel = "account.account",
        check_company = true,
        ondelete = "set null",
        index = "btree_not_null",
        string = "Financial Account"
    )]
    pub general_account_id: Option<RecId>,
}

/// Extends `account.analytic.distribution.model` with product matching for default cost center
/// derivation.
#[extend(AccountAnalyticDistributionModel, addon = "account", inherit = [crate::feature_gates::AccountingFeatureMixin])]
pub struct AccountAnalyticDistributionProduct {
    /// Optional product filter for default cost center assignment.
    #[field(
        many2one,
        comodel = "product.product",
        ondelete = "cascade",
        string = "Product"
    )]
    pub product_id: Option<RecId>,
}

// A foreign-currency expense may still carry a document amount after home-currency rounding.
const HAS_COST_AMOUNT: &str = "(l.balance<>0 OR (l.amount_currency<>0 AND l.display_type='product'
    AND a.internal_group='expense' AND EXISTS (
        SELECT 1 FROM account_move bill JOIN res_company co ON co.id=bill.company_id
        WHERE bill.id=l.move_id AND co.native_bill_dimensions AND bill.move_type IN ('in_invoice','in_refund','in_receipt')
    )))";

/// A default belongs to one company, even when a branch shares its chart of accounts.
/// A partner alone describes income and expenses. Coding a balance sheet account requires
/// an explicit prefix or a rule for the product on the line.
const DEFAULT_RULE: &str = "COALESCE(m.active, true) = true \
    AND m.company_id = l.company_id \
    AND (a.internal_group IN ('income', 'expense') OR m.product_id IS NOT NULL \
         OR COALESCE(m.account_prefix, '') <> '') \
    AND (m.partner_id IS NULL OR m.partner_id = l.partner_id \
         OR EXISTS (SELECT 1 FROM account_move doc JOIN res_partner contact ON contact.id = doc.partner_id \
                    WHERE doc.id = l.move_id AND contact.id = m.partner_id \
                      AND contact.commercial_partner_id = l.partner_id)) \
    AND (m.product_id IS NULL OR m.product_id = l.product_id) \
    AND (m.account_prefix IS NULL OR m.account_prefix = '' \
         OR starts_with(COALESCE(cm.code, ''), m.account_prefix))";

/// SQL: the code `cm` of the account of `l` in its company `comp`.
const ACCOUNT_CODE: &str = "LEFT JOIN account_account_code cm ON cm.account_id = l.account_id \
    AND cm.company_id = COALESCE(NULLIF(split_part(comp.parent_path, '/', 1), '')::int8, l.company_id)";

/// Applies default cost center assignment rules (`account.analytic.distribution.model`) to
/// accountable lines of `move_ids` that do not yet specify an analytic account.
///
/// Runs in a single set-based statement so batch posting stays O(1) in query count.
pub async fn apply_default_cost_centers(tx: &mut Transaction, move_ids: &[i64]) -> Result<()> {
    if move_ids.is_empty() {
        return Ok(());
    }
    let updated = tx
        .execute(
            &format!("WITH matched AS ( \
               SELECT DISTINCT ON (l.id) \
                 l.id AS line_id, \
                 m.analytic_account_id,m.analytic_distribution \
               FROM account_move_line l \
               JOIN account_account a ON a.id = l.account_id \
               JOIN res_company comp ON comp.id = l.company_id \
               {ACCOUNT_CODE} \
               JOIN account_analytic_distribution_model m ON {DEFAULT_RULE} \
               WHERE l.move_id = ANY($1::int8[]) \
                 AND l.bill_dimension_allocation IS NULL AND l.analytic_account_id IS NULL AND COALESCE(l.analytic_distribution,'{{}}'::jsonb)='{{}}'::jsonb AND l.analytic_reversal_line_id IS NULL \
                 AND l.account_id IS NOT NULL \
                 AND {HAS_COST_AMOUNT} \
                 AND COALESCE(a.cost_center_policy, 'optional') <> 'forbidden' \
               ORDER BY l.id, \
                 (CASE WHEN m.product_id IS NOT NULL THEN 4 ELSE 0 END \
                + CASE WHEN m.partner_id IS NOT NULL THEN 2 ELSE 0 END \
                + CASE WHEN m.account_prefix IS NOT NULL AND m.account_prefix <> '' THEN 1 ELSE 0 END) DESC, \
                 COALESCE(m.partner_id = l.partner_id, false), m.sequence ASC, m.id ASC \
             ) \
             UPDATE account_move_line l \
             SET analytic_account_id = matched.analytic_account_id, analytic_distribution=matched.analytic_distribution \
             FROM matched \
             WHERE l.id = matched.line_id"),
            &[&move_ids],
        )
        .await?;
    if updated > 0 {
        tx.invalidate_model(
            "account.move.line",
            Some(&["analytic_account_id", "analytic_distribution"]),
        )
        .await?;
    }
    Ok(())
}

/// A partial credit note or edited draft is a fresh posting under today's policy. An
/// exact opposite journal item reverses the immutable original facts.
pub(crate) const EXACT_REVERSAL_JOIN:&str="LEFT JOIN account_move_line original ON original.id=l.analytic_reversal_line_id AND original.parent_state='posted'
    AND original.account_id=l.account_id AND original.company_id=l.company_id AND original.balance=-l.balance
    AND (m.move_type NOT IN ('in_invoice','in_refund','in_receipt') OR
        (original.currency_id=l.currency_id AND original.amount_currency=-l.amount_currency AND
         (original.product_id,original.product_uom_id,COALESCE(original.quantity,0))
           IS NOT DISTINCT FROM (l.product_id,l.product_uom_id,COALESCE(l.quantity,0))))
    AND original.analytic_account_id IS NOT DISTINCT FROM l.analytic_account_id
    AND original.analytic_distribution IS NOT DISTINCT FROM l.analytic_distribution";

/// Validates cost center policy (`mandatory` / `forbidden`), validity windows (`valid_from..valid_to`),
/// and posting locks (`lock_primary_costs`, `lock_revenues`) for all lines of `move_dates`
/// (each `(move_id, resolved_accounting_date)`).
pub async fn validate_move_cost_centers(
    tx: &mut Transaction,
    env: &Env,
    move_dates: &[(i64, Date)],
) -> Result<()> {
    validate_unsplit_move_cost_centers(tx, env, move_dates, &[]).await
}

/// During preview the projected splits have already passed the native allocation checks.
/// Validate the remaining journal items just as posting does after replacing those sources.
pub(crate) async fn validate_unsplit_move_cost_centers(
    tx: &mut Transaction,
    env: &Env,
    move_dates: &[(i64, Date)],
    projected_sources: &[i64],
) -> Result<()> {
    use erp_addon_analytic::dimensions::{Usage, parse_distribution, validate_distribution};
    if move_dates.is_empty() {
        return Ok(());
    }
    let (moves, dates): (Vec<_>, Vec<_>) = move_dates.iter().copied().unzip();
    let rows=tx.query(&format!("SELECT l.company_id,d.date,l.analytic_distribution,l.analytic_account_id,
        COALESCE(a.internal_group,''),COALESCE(a.cost_center_policy,'optional'),COALESCE(l.name,m.name,'Journal Item'),
        EXISTS(SELECT 1 FROM account_analytic_plan p WHERE (p.company_id IS NULL OR p.company_id=l.company_id) AND p.default_applicability='mandatory')
        FROM unnest($1::int8[],$2::date[]) d(id,date) JOIN account_move m ON m.id=d.id
        JOIN account_move_line l ON l.move_id=m.id JOIN account_account a ON a.id=l.account_id
        {EXACT_REVERSAL_JOIN} WHERE {HAS_COST_AMOUNT} AND l.bill_source_line_id IS NULL AND original.id IS NULL
        AND NOT (l.id=ANY($3::int8[])) ORDER BY l.id"), &[&moves,&dates,&projected_sources]).await?;
    for row in rows {
        let company: i64 = row.try_get(0).map_err(db)?;
        let date: Date = row.try_get(1).map_err(db)?;
        let raw: Option<erp_sdk::serde_json::Value> = row.try_get(2).map_err(db)?;
        let legacy: Option<i64> = row.try_get(3).map_err(db)?;
        let group: String = row.try_get(4).map_err(db)?;
        let policy: String = row.try_get(5).map_err(db)?;
        let label: String = row.try_get(6).map_err(db)?;
        let required: bool = row.try_get(7).map_err(db)?;
        let shares = parse_distribution(raw.as_ref(), legacy)?;
        match policy.as_str() {
            "mandatory" if shares.is_empty() => {
                return Err(Error::user(format!(
                    "Line '{label}' requires a Cost Center / Analytic Account."
                )));
            }
            "forbidden" if !shares.is_empty() => {
                return Err(Error::user(format!(
                    "Line '{label}' does not allow a Cost Center / Analytic Account."
                )));
            }
            "optional" | "mandatory" | "forbidden" => (),
            _ => {
                return Err(Error::validation(
                    "Unknown general ledger analytic posting policy.",
                ));
            }
        }
        let usage = match group.as_str() {
            "expense" => Usage::Expense,
            "income" => Usage::Revenue,
            _ => Usage::Assignment,
        };
        if !shares.is_empty() || required && usage != Usage::Assignment && policy != "forbidden" {
            validate_distribution(tx, env, company, date, &shares, usage).await?;
        }
    }
    Ok(())
}

/// Refuses to start a schedule that was entered by hand when its journals could not be posted with
/// its cost center from `date`: nothing is posted at the start, and a running schedule cannot be
/// corrected. The later periods are checked again when they are posted.
pub(crate) async fn validate_schedule(
    tx: &mut Transaction,
    env: &Env,
    schedule: i64,
    date: Date,
) -> Result<()> {
    use erp_addon_analytic::dimensions::{Usage, parse_distribution, validate_distribution};
    let rows = tx
        .query(
            &format!(
                "SELECT l.company_id::int8, l.analytic_distribution, l.analytic_account_id::int8, \
                        COALESCE(a.internal_group, '')::text, \
                        COALESCE(a.cost_center_policy, 'optional')::text, COALESCE(cm.code, '')::text, \
                        EXISTS (SELECT 1 FROM account_analytic_distribution_model m \
                                WHERE {DEFAULT_RULE}), \
                        EXISTS (SELECT 1 FROM account_analytic_plan p \
                                WHERE (p.company_id IS NULL OR p.company_id = l.company_id) \
                                  AND p.default_applicability = 'mandatory') \
                 FROM (SELECT e.company_id, e.partner_id, NULL::int8 AS product_id, NULL::int8 AS move_id, \
                              e.analytic_distribution, e.analytic_account_id, side.account_id \
                       FROM account_recurring_entry e \
                       CROSS JOIN unnest(ARRAY[e.debit_account_id, e.credit_account_id]) \
                         AS side(account_id) WHERE e.id = $1) l \
                 JOIN account_account a ON a.id = l.account_id \
                 JOIN res_company comp ON comp.id = l.company_id {ACCOUNT_CODE} \
                 ORDER BY a.id"
            ),
            &[&schedule],
        )
        .await?;
    let Some(row) = rows.first() else {
        return Err(Error::missing("Recurring schedule not found."));
    };
    let raw: Option<erp_sdk::serde_json::Value> = row.try_get(1).map_err(db)?;
    let entered = parse_distribution(raw.as_ref(), row.try_get(2).map_err(db)?)?;
    if !entered.is_empty() {
        crate::require_feature(tx, crate::COST_CENTER_GROUP).await?;
    } else if !erp_addon_base::feature_gate::group_enabled(tx, crate::COST_CENTER_GROUP).await? {
        return Ok(());
    }
    let mut carried = false;
    for row in &rows {
        let usage = match row.try_get::<_, String>(3).map_err(db)?.as_str() {
            "expense" => Usage::Expense,
            "income" => Usage::Revenue,
            _ => Usage::Assignment,
        };
        let shares = if usage == Usage::Assignment {
            &[][..]
        } else {
            carried = true;
            entered.as_slice()
        };
        let policy: String = row.try_get(4).map_err(db)?;
        let code: String = row.try_get(5).map_err(db)?;
        let default: bool = row.try_get(6).map_err(db)?;
        match policy.as_str() {
            "mandatory" if shares.is_empty() && !default => {
                return Err(Error::user(if usage == Usage::Assignment {
                    format!(
                        "Account {code} requires a cost center, which a schedule gives only to its \
                         income or expense account. Add an analytic assignment rule for the account."
                    )
                } else {
                    format!(
                        "Account {code} requires a cost center. Enter it on the schedule before you \
                         start it."
                    )
                }));
            }
            "forbidden" if !shares.is_empty() => {
                return Err(Error::user(format!(
                    "Account {code} does not allow a cost center. Clear it on the schedule before \
                     you start it."
                )));
            }
            _ => (),
        }
        let required: bool = row.try_get(7).map_err(db)?;
        if !shares.is_empty()
            || (required && !default && usage != Usage::Assignment && policy != "forbidden")
        {
            let company: i64 = row.try_get(0).map_err(db)?;
            validate_distribution(tx, env, company, date, shares, usage).await?;
        }
    }
    if !entered.is_empty() && !carried {
        return Err(Error::user(
            "Neither account of this schedule is an income or expense account, so no entry would \
             carry its cost center. Clear the cost center or change an account.",
        ));
    }
    Ok(())
}

/// Validates that a cost center is open for new purchase order commitments on `date`.
pub async fn validate_center_for_commitment(
    tx: &mut Transaction,
    center_id: i64,
    date: Date,
) -> Result<()> {
    let rows = tx
        .query(
            "SELECT name::text, code::text, valid_from, valid_to, \
                    COALESCE(lock_commitment, false), COALESCE(active, true) \
             FROM account_analytic_account WHERE id = $1",
            &[&center_id],
        )
        .await?;
    let Some(row) = rows.first() else {
        return Err(Error::missing(format!(
            "Cost center {center_id} does not exist."
        )));
    };
    let name: String = row.try_get(0).map_err(db)?;
    let code: Option<String> = row.try_get(1).map_err(db)?;
    let valid_from: Option<Date> = row.try_get(2).map_err(db)?;
    let valid_to: Option<Date> = row.try_get(3).map_err(db)?;
    let lock_commitment: bool = row.try_get(4).map_err(db)?;
    let active: bool = row.try_get(5).map_err(db)?;
    let label = match code.as_deref() {
        Some(c) if !c.is_empty() => format!("[{c}] {name}"),
        _ => name,
    };
    if !active {
        return Err(Error::user(format!(
            "Cost Center {label} is archived and cannot accept new purchase commitments."
        )));
    }
    if lock_commitment {
        return Err(Error::user(format!(
            "Cost Center {label} is locked for commitments."
        )));
    }
    if !is_center_valid_on(valid_from, valid_to, date) {
        return Err(Error::user(format!(
            "Cost Center {label} is outside its validity period on {date}."
        )));
    }
    Ok(())
}

/// Extends `account.cost.allocation.run` so posting or reversing a secondary cost allocation run
/// immediately refreshes matching validated budget lines.
#[extend(AccountCostAllocationRun, addon = "account", inherit = [crate::feature_gates::AccountingFeatureMixin])]
pub struct CostAllocationRunBudgetHook {}

async fn check_allocation_period(
    tx: &mut Transaction,
    this: &RecordSet<AccountCostAllocationRun>,
) -> Result<()> {
    use crate::locking::{JournalClass, LockCheck, LockVerdict, TaxImpact, check_lock_dates};
    let run = this.ensure_one()?;
    run.as_records()
        .check_access(tx, erp_sdk::Operation::Write)
        .await?;
    let company = run
        .get(tx, AccountCostAllocationRun::COMPANY_ID)
        .await?
        .ok_or_else(|| Error::validation("Select an allocation company."))?
        .get();
    let date = run
        .get(tx, AccountCostAllocationRun::POSTING_DATE)
        .await?
        .ok_or_else(|| Error::validation("Select an allocation posting date."))?;
    let check = LockCheck::new(company, date, JournalClass::Other, TaxImpact::None)?;
    crate::fiscal::ensure::ensure_for_rows(tx, run.env(), &[(company, date)]).await?;
    for verdict in check_lock_dates(tx, &[check]).await? {
        if let LockVerdict::Refused(reason) = verdict {
            return Err(Error::user(format!(
                "Cannot change the cost allocation. {reason}"
            )));
        }
    }
    Ok(())
}

#[methods(AccountCostAllocationRun, addon = "account")]
impl CostAllocationRunBudgetHook {
    #[method(override)]
    async fn action_execute_allocation(
        this: &RecordSet<AccountCostAllocationRun>,
        tx: &mut Transaction,
        sup: Super,
    ) -> Result<()> {
        crate::require_feature(tx, crate::COST_CENTER_GROUP).await?;
        let run_ids = this.as_records().ids();
        tx.savepoint(async |tx| {
            check_allocation_period(tx, this).await?;
            sup.call(tx, this.as_records(), ()).await?;
            refresh_budgets_for_allocation_runs(tx, &run_ids, None).await
        })
        .await
    }

    #[method(override)]
    async fn action_reverse_allocation(
        this: &RecordSet<AccountCostAllocationRun>,
        tx: &mut Transaction,
        sup: Super,
    ) -> Result<()> {
        crate::require_feature(tx, crate::COST_CENTER_GROUP).await?;
        let run_ids = this.as_records().ids();
        tx.savepoint(async |tx| {
            check_allocation_period(tx, this).await?;
            let pre_targets = read_allocation_run_budget_targets(tx, &run_ids).await?;
            sup.call(tx, this.as_records(), ()).await?;
            refresh_budgets_for_allocation_runs(tx, &run_ids, Some(pre_targets)).await
        })
        .await
    }
}

async fn read_allocation_run_budget_targets(
    tx: &mut Transaction,
    run_ids: &[i64],
) -> Result<Vec<(i64, Date, Vec<i64>)>> {
    if run_ids.is_empty() {
        return Ok(Vec::new());
    }
    let rows = tx
        .query(
            "SELECT r.company_id::int8, r.posting_date, \
                    COALESCE(ARRAY_AGG(DISTINCT d.account_id::int8) FILTER (WHERE d.account_id IS NOT NULL), '{}') \
             FROM account_cost_allocation_run r \
             LEFT JOIN account_analytic_line l ON l.allocation_run_id = r.id LEFT JOIN account_analytic_line_dimension d ON d.line_id=l.id \
             WHERE r.id = ANY($1::int8[]) AND r.posting_date IS NOT NULL \
             GROUP BY r.id, r.company_id, r.posting_date",
            &[&run_ids],
        )
        .await?;
    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        let company_id: i64 = row.try_get(0).map_err(db)?;
        let posting_date: Date = row.try_get(1).map_err(db)?;
        let cc_ids: Vec<i64> = row.try_get(2).map_err(db)?;
        if !cc_ids.is_empty() {
            out.push((company_id, posting_date, cc_ids));
        }
    }
    Ok(out)
}

async fn refresh_budgets_for_allocation_runs(
    tx: &mut Transaction,
    run_ids: &[i64],
    pre_targets: Option<Vec<(i64, Date, Vec<i64>)>>,
) -> Result<()> {
    let targets = match pre_targets {
        Some(t) => t,
        None => read_allocation_run_budget_targets(tx, run_ids).await?,
    };
    for (company_id, posting_date, cc_ids) in targets {
        crate::budget::refresh_matching_budget_lines_for_analytic(
            tx,
            company_id,
            posting_date,
            &cc_ids,
        )
        .await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use erp_addon_analytic::split_proportional_exact;
    use erp_sdk::Decimal;
    use std::str::FromStr;

    #[test]
    fn skf_headcount_allocation_is_zero_sum_and_exact() {
        let it_pool = Decimal::from_str("2500.00").unwrap();
        let weights = vec![
            (10, Decimal::from_str("12").unwrap()),
            (20, Decimal::from_str("5").unwrap()),
            (30, Decimal::from_str("3").unwrap()),
        ];
        let shares = split_proportional_exact(it_pool, &weights, 2).unwrap();
        assert_eq!(shares[0].1, Decimal::from_str("1500.00").unwrap());
        assert_eq!(shares[1].1, Decimal::from_str("625.00").unwrap());
        assert_eq!(shares[2].1, Decimal::from_str("375.00").unwrap());
        let net_sender_plus_receivers = it_pool - shares.iter().map(|(_, s)| *s).sum::<Decimal>();
        assert_eq!(net_sender_plus_receivers, Decimal::ZERO);
    }
}

/// Give existing journal-origin analytic items the same immutable dimensional history as new postings.
#[erp_sdk::migration(addon="account",version="1.21",stage=post)]
async fn backfill_analytic_postings(
    tx: &mut Transaction,
    _from: &erp_sdk::migrations::SemverVersion,
) -> Result<()> {
    tx.execute("UPDATE account_analytic_line SET sealed=true,source_journal_item_number=move_line_id WHERE move_line_id IS NOT NULL AND (NOT COALESCE(sealed,false) OR source_journal_item_number IS NULL)",&[]).await?;
    tx.execute("INSERT INTO account_analytic_line_dimension(line_id,plan_id,account_id,company_id)
       SELECT f.id,a.plan_id,a.id,a.company_id FROM account_analytic_line f JOIN account_analytic_account a ON a.id=f.account_id WHERE f.move_line_id IS NOT NULL
       ON CONFLICT(line_id,plan_id) DO NOTHING",&[]).await?;
    tx.execute("UPDATE account_analytic_line f SET dimension_key=COALESCE((SELECT string_agg(d.plan_id::text||'='||d.account_id::text,',' ORDER BY d.plan_id) FROM account_analytic_line_dimension d WHERE d.line_id=f.id),'') WHERE f.move_line_id IS NOT NULL AND f.dimension_key IS NULL",&[]).await?;
    Ok(())
}
