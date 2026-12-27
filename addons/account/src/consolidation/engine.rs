// SPDX-License-Identifier: MIT OR Apache-2.0
//! Consolidation Execution Monitor (`account.consolidation.run`), Top-Side Group Adjustments
//! (`account.consolidation.adjustment`), and Posting-Level Lines (`account.consolidation.line`):
//! 4-stage Multi-Rate Translation + CTA, IC Eliminations, Manual Adjustments, and NCI Carve-Out.

use std::collections::btree_map::Entry;
use std::collections::{BTreeMap, BTreeSet};

use erp_addon_base::money::{CURRENCY_ROUNDING_MODE, RoundingTable};
use erp_sdk::Operation;
use erp_sdk::money::{FxSnapshot, Increment};
use erp_sdk::prelude::*;

use super::rates::{EARLIER_PROFIT, RunRates};
use super::{
    AccountConsolidationGroup, ITEM_CONTACT, db, default_fs_code_for_account_type,
    ensure_group_company_access, partner_company_sql, reopen_runs, strip_default_context,
};

fn quantize_inc(value: Decimal, inc: &Increment) -> Result<Decimal> {
    Ok(inc.quantize(value, CURRENCY_ROUNDING_MODE)?)
}

/// An amount in the group currency and the rate of one unit; without a rate it is in that currency.
fn translate(
    amount: Decimal,
    rate: Option<&FxSnapshot>,
    group_inc: &Increment,
) -> Result<(Decimal, Decimal)> {
    let Some(rate) = rate else {
        return Ok((quantize_inc(amount, group_inc)?, Decimal::ONE));
    };
    let converted = rate
        .convert_exact(amount)?
        .quantize(group_inc, CURRENCY_ROUNDING_MODE)?;
    let unit_rate = rate
        .convert_exact(Decimal::ONE)?
        .quantize(&Increment::new(Decimal::new(1, 6))?, CURRENCY_ROUNDING_MODE)?;
    Ok((converted, unit_rate))
}

async fn resolve_default_today(tx: &mut Transaction, env: &Env) -> Result<Date> {
    if let Some(cid) = env.company_id()? {
        erp_addon_base::company_calendar::business_date(tx, cid).await
    } else {
        env.context_today()
    }
}

/// Computes the exact Cumulative Translation Adjustment (CTA) balancing entry (in signed
/// debit-positive / credit-negative accounting convention) so that:
/// `sum(all translated BS balances + translated P&L net balance + CTA) == 0.00`.
pub fn compute_cta_plug(translated_signed_sum: Decimal) -> Decimal {
    (-translated_signed_sum).round_dp(2)
}

/// Computes the Non-Controlling Interest (Minority Interest) share for a `full`-consolidated
/// subsidiary with `ownership_pct` (e.g. 80% ownership -> 20% NCI).
pub fn compute_nci_share(subsidiary_amount: Decimal, ownership_pct: Decimal) -> Decimal {
    let nci_pct = (Decimal::from(100) - ownership_pct).max(Decimal::ZERO);
    (subsidiary_amount * nci_pct / Decimal::from(100)).round_dp(2)
}

/// Currency-increment-aware NCI share calculation.
pub fn compute_nci_share_inc(
    subsidiary_amount: Decimal,
    ownership_pct: Decimal,
    inc: &Increment,
) -> Result<Decimal> {
    let nci_pct = (Decimal::from(100) - ownership_pct).max(Decimal::ZERO);
    quantize_inc(subsidiary_amount * nci_pct / Decimal::from(100), inc)
}

/// Pairs an intercompany debit balance (`ar_or_exp > 0`) with an intercompany credit balance
/// (`ap_or_rev < 0` expressed as positive magnitude `credit_mag > 0`), returning
/// `(matched_eliminated, net_variance)` where `net_variance = debit_mag - credit_mag`.
pub fn pair_ic_balances(debit_mag: Decimal, credit_mag: Decimal) -> (Decimal, Decimal) {
    let matched = debit_mag.min(credit_mag).max(Decimal::ZERO).round_dp(2);
    let variance = (debit_mag - credit_mag).round_dp(2);
    (matched, variance)
}

/// Currency-increment-aware IC pairing supporting signed (including contra/credit-note) net balances.
pub fn pair_ic_balances_inc(
    debit_net: Decimal,
    credit_net: Decimal,
    inc: &Increment,
) -> Result<(Decimal, Decimal)> {
    let matched = if debit_net > Decimal::ZERO && credit_net > Decimal::ZERO {
        quantize_inc(debit_net.min(credit_net), inc)?
    } else if debit_net < Decimal::ZERO && credit_net < Decimal::ZERO {
        // Both sides hold contra/credit-note net balances -> match the shared contra magnitude.
        quantize_inc(debit_net.max(credit_net), inc)?
    } else {
        Decimal::ZERO
    };
    let variance = quantize_inc(debit_net - credit_net, inc)?;
    Ok((matched, variance))
}

/// The figures of a run that only an execution writes.
const RUN_RESULTS: [&str; 9] = [
    "member_company_ids",
    "total_assets",
    "total_liabilities_equity",
    "balance_check_diff",
    "total_cta",
    "total_nci_equity",
    "total_nci_profit",
    "group_net_profit",
    "review_notes",
];

/// Replaces the stored companies of an executed run: the units of its group, the active branches
/// whose entries it includes and the companies its adjustments name.
async fn store_member_companies(
    tx: &mut Transaction,
    run: i64,
    group: i64,
    branches: &[i64],
) -> Result<()> {
    tx.execute(
        "DELETE FROM account_consolidation_run_company_rel WHERE run_id = $1",
        &[&run],
    )
    .await?;
    tx.execute(
        "INSERT INTO account_consolidation_run_company_rel (run_id, company_id) \
         SELECT $1::int8, company_id FROM account_consolidation_unit WHERE group_id = $2::int8 \
         UNION SELECT $1::int8, l.company_id FROM account_consolidation_adjustment a \
         JOIN account_consolidation_adjustment_line l ON l.adjustment_id = a.id \
         WHERE a.run_id = $1::int8 AND l.company_id IS NOT NULL \
         UNION SELECT $1::int8, unnest($3::int8[])",
        &[&run, &group, &branches],
    )
    .await?;
    Ok(())
}

/// Adds the companies that adjustment lines name to the stored companies of their runs, so that
/// their figures are closed to others before and between executions as well.
async fn hold_line_companies(
    tx: &mut Transaction,
    lines: &[i64],
    adjustments: &[i64],
) -> Result<()> {
    tx.flush().await?;
    tx.execute(
        "INSERT INTO account_consolidation_run_company_rel (run_id, company_id) \
         SELECT a.run_id, l.company_id FROM account_consolidation_adjustment a \
         JOIN account_consolidation_adjustment_line l ON l.adjustment_id = a.id \
         WHERE (l.id = ANY($1::int8[]) OR a.id = ANY($2::int8[])) AND l.company_id IS NOT NULL \
         EXCEPT SELECT run_id, company_id FROM account_consolidation_run_company_rel",
        &[&lines, &adjustments],
    )
    .await?;
    tx.invalidate_model("account.consolidation.run", Some(&["member_company_ids"]))
        .await
}

fn ensure_no_results(vals: &RawVals) -> Result<()> {
    // x2many commands are kept apart from the plain values
    if RUN_RESULTS
        .iter()
        .any(|name| vals.contains(name) || vals.commands(name).is_some())
    {
        return Err(Error::validation(
            "The totals of a consolidation run are calculated by Execute Consolidation and cannot be entered.",
        ));
    }
    Ok(())
}

/// The accounts as `company` names them, separated by commas.
async fn account_names(
    env: &Env,
    tx: &mut Transaction,
    company: i64,
    accounts: impl IntoIterator<Item = i64>,
) -> Result<String> {
    let names = env
        .with_company(company)?
        .records("account.account")?
        .browse(accounts)?
        .cells(tx, "display_name")
        .await?;
    Ok(names
        .iter()
        .filter_map(|name| match name {
            Cell::Str(name) => Some(name.as_ref()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join(", "))
}

/// The debits and the credits of the posted adjustments of a run on the variance item. An
/// adjustment and its exact reversal explain nothing, so both are left out.
async fn variance_adjustments(tx: &mut Transaction, run_id: i64) -> Result<(Decimal, Decimal)> {
    let rows = tx
        .query(
            "SELECT a.id::int8, f.id::int8, COALESCE(l.amount, 0), f.ic_role = 'ic_variance' \
             FROM account_consolidation_adjustment_line l \
             JOIN account_consolidation_adjustment a ON a.id = l.adjustment_id \
             JOIN account_consolidation_account f ON f.id = l.consolidation_account_id \
             WHERE a.run_id = $1 AND a.state = 'posted'",
            &[&run_id],
        )
        .await?;
    let mut posted = BTreeMap::<i64, Vec<(i64, Decimal, bool)>>::new();
    for row in rows {
        let adjustment: i64 = row.try_get(0).map_err(db)?;
        posted.entry(adjustment).or_default().push((
            row.try_get(1).map_err(db)?,
            row.try_get(2).map_err(db)?,
            row.try_get(3).map_err(db)?,
        ));
    }
    let mut standing = Vec::<Vec<(i64, Decimal, bool)>>::new();
    for mut lines in posted.into_values() {
        let mut reversal: Vec<_> = lines
            .iter()
            .map(|&(f, amount, v)| (f, -amount, v))
            .collect();
        lines.sort_unstable();
        reversal.sort_unstable();
        // One adjustment with both sides on the variance item is an explanation, not a reversal.
        let reversed = standing.iter().position(|other| *other == reversal);
        match reversed.filter(|_| lines != reversal) {
            Some(index) => {
                standing.swap_remove(index);
            }
            None => standing.push(lines),
        }
    }
    let (mut debit, mut credit) = (Decimal::ZERO, Decimal::ZERO);
    for (_, amount, _) in standing.into_iter().flatten().filter(|(_, _, v)| *v) {
        debit += amount.max(Decimal::ZERO);
        credit += (-amount).max(Decimal::ZERO);
    }
    Ok((debit, credit))
}

/// The intercompany differences of an executed run that exceed the tolerance, unless its posted
/// adjustments against the variance item explain them. Each pair and kind counts by itself: a
/// missing bill leaves a receivable and a revenue that cancel out on the variance item. An
/// adjustment that is too large, or whose difference is gone, leaves an amount on that item.
async fn open_ic_differences(
    tx: &mut Transaction,
    run_id: i64,
    tolerance: Decimal,
) -> Result<Option<String>> {
    let pairs = tx
        .query(
            "SELECT a.name::text, b.name::text, p.kind, p.variance \
             FROM ( \
                 SELECT CASE WHEN f.ic_role IN ('ic_receivable', 'ic_payable') \
                             THEN 'receivables and payables' ELSE 'revenue and cost' END AS kind, \
                        CASE WHEN f.ic_role IN ('ic_receivable', 'ic_revenue') \
                             THEN l.company_id ELSE l.trading_partner_company_id END AS seller, \
                        CASE WHEN f.ic_role IN ('ic_receivable', 'ic_revenue') \
                             THEN l.trading_partner_company_id ELSE l.company_id END AS buyer, \
                        SUM(l.group_amount) AS variance \
                 FROM account_consolidation_line l \
                 JOIN account_consolidation_account f ON f.id = l.consolidation_account_id \
                 WHERE l.run_id = $1 AND l.posting_level = '00_translated' \
                   AND l.trading_partner_company_id IS NOT NULL \
                   AND f.ic_role IN ('ic_receivable', 'ic_payable', 'ic_revenue', 'ic_expense') \
                 GROUP BY 1, 2, 3 \
             ) p \
             JOIN res_company a ON a.id = p.seller \
             JOIN res_company b ON b.id = p.buyer \
             ORDER BY a.name, b.name, p.kind",
            &[&run_id],
        )
        .await?;
    let (mut debit, mut credit) = (Decimal::ZERO, Decimal::ZERO);
    let mut tolerated = Decimal::ZERO;
    let mut listed = Vec::new();
    for row in pairs {
        let (seller, buyer): (String, String) =
            (row.try_get(0).map_err(db)?, row.try_get(1).map_err(db)?);
        let kind: String = row.try_get(2).map_err(db)?;
        let variance: Decimal = row.try_get(3).map_err(db)?;
        if variance.abs() <= tolerance {
            tolerated += variance;
            continue;
        }
        if variance > Decimal::ZERO {
            debit += variance;
        } else {
            credit -= variance;
        }
        listed.push(format!(
            "{seller} and {buyer} differ by {} in {kind}",
            variance.abs().normalize()
        ));
    }
    let (adjusted_debit, adjusted_credit) = variance_adjustments(tx, run_id).await?;
    // Adjustments may settle the differences within the tolerance or leave them.
    let left = debit - credit + adjusted_debit - adjusted_credit;
    let left = left.abs().min((left + tolerated).abs());
    // A credit on the variance item clears a debit difference and the other way round.
    let debit = debit - adjusted_credit;
    let credit = credit - adjusted_debit;
    listed.push(if debit > tolerance || credit > tolerance {
        format!(
            "not explained by adjustments: {}",
            (debit.max(Decimal::ZERO) + credit.max(Decimal::ZERO)).normalize()
        )
    } else if left > tolerance {
        format!(
            "the adjustments leave {} on Intercompany Elimination Variance",
            left.normalize()
        )
    } else {
        return Ok(None);
    });
    Ok(Some(format!(
        "{}. Post the missing documents, or settle the amount with an adjustment against \
         Intercompany Elimination Variance. Then execute the run again.",
        listed.join("; ")
    )))
}

/// 1.51 calculates a run in another way: with the rates of each month and day, investments at every
/// level, and the adjustments that were posted after the execution. An executed run would be locked
/// with the figures of the old way, so it has to be executed again. Locked runs stay as they are.
#[erp_sdk::migration(addon = "account", version = "1.51", stage = post)]
pub async fn reopen_executed_runs(
    tx: &mut Transaction,
    _from: &erp_sdk::migrations::SemverVersion,
) -> Result<()> {
    tx.execute(
        "UPDATE account_consolidation_run SET state = 'draft' WHERE state = 'executed'",
        &[],
    )
    .await?;
    Ok(())
}

/// `account.consolidation.run`: persisted, auditable group financial consolidation run for a
/// Consolidation Group and reporting period.
#[model(
    name = "account.consolidation.run",
    inherit = [crate::feature_gates::AccountingFeatureMixin],
    description = "Consolidation Run",
    order = "date_to desc, id desc"
)]
pub struct AccountConsolidationRun {
    /// Run name (e.g. "FY2026 Consolidated Financial Statements").
    #[field(char, required = true, string = "Run Name")]
    pub name: Option<Arc<str>>,
    /// Consolidation Group.
    #[field(
        many2one,
        comodel = "account.consolidation.group",
        required = true,
        ondelete = "restrict",
        index = true,
        string = "Consolidation Group"
    )]
    pub group_id: Option<RecId>,
    /// Group presentation currency.
    #[field(
        many2one,
        comodel = "res.currency",
        related = "group_id.currency_id",
        store = true,
        string = "Group Currency"
    )]
    pub currency_id: Option<RecId>,
    /// P&L period start date (inclusive).
    #[field(date, required = true, string = "Period Start")]
    pub date_from: Option<Date>,
    /// Balance Sheet & P&L period end date (inclusive).
    #[field(date, required = true, string = "Period End")]
    pub date_to: Option<Date>,
    /// Run workflow status.
    #[field(
        selection,
        selection = [
            ("draft", "Draft"),
            ("executed", "Executed (Review)"),
            ("locked", "Locked (Final)"),
        ],
        required = true,
        readonly = true,
        copy = false,
        default = "draft",
        string = "Status"
    )]
    pub state: Option<Arc<str>>,
    /// Consolidated Total Assets (positive).
    #[field(
        monetary,
        currency_field = "currency_id",
        readonly = true,
        copy = false,
        string = "Consolidated Assets"
    )]
    pub total_assets: Decimal,
    /// Consolidated Total Liabilities + Equity + Retained/Net Profit + CTA + NCI (positive).
    #[field(
        monetary,
        currency_field = "currency_id",
        readonly = true,
        copy = false,
        string = "Consolidated Liabilities & Equity"
    )]
    pub total_liabilities_equity: Decimal,
    /// Accounting equation check (`total_assets - total_liabilities_equity`; must be 0.00 to lock).
    #[field(
        monetary,
        currency_field = "currency_id",
        readonly = true,
        copy = false,
        string = "Balance Check Diff"
    )]
    pub balance_check_diff: Decimal,
    /// Total Cumulative Translation Adjustment (CTA) across foreign subsidiaries.
    #[field(
        monetary,
        currency_field = "currency_id",
        readonly = true,
        copy = false,
        string = "Total CTA"
    )]
    pub total_cta: Decimal,
    /// Total Non-Controlling Interest carved out in Equity.
    #[field(
        monetary,
        currency_field = "currency_id",
        readonly = true,
        copy = false,
        string = "NCI (Equity)"
    )]
    pub total_nci_equity: Decimal,
    /// Non-Controlling Interest share of period Net Profit.
    #[field(
        monetary,
        currency_field = "currency_id",
        readonly = true,
        copy = false,
        string = "NCI (Net Profit)"
    )]
    pub total_nci_profit: Decimal,
    /// Consolidated Group Net Profit (before NCI split).
    #[field(
        monetary,
        currency_field = "currency_id",
        readonly = true,
        copy = false,
        string = "Group Net Profit"
    )]
    pub group_net_profit: Decimal,
    /// The companies whose figures the run holds, stored when it is executed. A reader needs all of
    /// them, also those that left the group afterwards.
    #[field(
        many2many,
        comodel = "res.company",
        relation = "account_consolidation_run_company_rel",
        column1 = "run_id",
        column2 = "company_id",
        readonly = true,
        copy = false,
        string = "Companies"
    )]
    pub member_company_ids: Vec<RecId>,
    /// What the last execution could not settle by itself, for the accountant to check.
    #[field(text, readonly = true, copy = false, string = "Check Before Locking")]
    pub review_notes: Option<Arc<str>>,
    /// Top-side manual consolidation journal adjustments attached to this run.
    #[field(
        one2many,
        comodel = "account.consolidation.adjustment",
        inverse_name = "run_id",
        string = "Manual Adjustments"
    )]
    pub adjustment_ids: Vec<RecId>,
    /// Generated consolidation ledger lines across Posting Levels 00, 10, 20, and 30.
    #[field(
        one2many,
        comodel = "account.consolidation.line",
        inverse_name = "run_id",
        readonly = true,
        string = "Consolidation Lines"
    )]
    pub line_ids: Vec<RecId>,
}

#[methods(AccountConsolidationRun, addon = "account")]
impl AccountConsolidationRun {
    #[method(override)]
    async fn default_get(
        this: &RecordSet<AccountConsolidationRun>,
        tx: &mut Transaction,
        names: Vec<String>,
        sup: Super,
    ) -> Result<erp_sdk::ValueMap> {
        let mut values: erp_sdk::ValueMap =
            sup.call(tx, this.as_records(), (names.clone(),)).await?;
        let need_from = names.iter().any(|n| n == "date_from") && !values.contains_key("date_from");
        let need_to = names.iter().any(|n| n == "date_to") && !values.contains_key("date_to");
        if need_from || need_to {
            let today = resolve_default_today(tx, this.env()).await?;
            if need_from {
                let (y, _, _) = today.ymd();
                let start = Date::from_ymd(y, 1, 1)
                    .ok_or_else(|| Error::invariant("Invalid year start date."))?;
                values.insert("date_from".to_owned(), Value::Date(start));
            }
            if need_to {
                values.insert("date_to".to_owned(), Value::Date(today));
            }
        }
        Ok(values)
    }

    #[method(override)]
    async fn create(
        this: &RecordSet<AccountConsolidationRun>,
        tx: &mut Transaction,
        vals_list: Vec<RawVals>,
        sup: Super,
    ) -> Result<Records> {
        if !this.env().su() {
            for vals in &vals_list {
                ensure_no_results(vals)?;
                if let Some(Cell::Str(st)) = vals.get("state")
                    && st.as_ref() != "draft"
                {
                    return Err(Error::validation(
                        "Consolidation runs must start in Draft status.",
                    ));
                }
                if let Some(Cell::Id(gid)) = vals.get("group_id") {
                    ensure_group_company_access(tx, this.env(), *gid).await?;
                }
            }
        }
        sup.call(tx, this.as_records(), (vals_list,)).await
    }

    #[method(override)]
    async fn write(
        this: &RecordSet<AccountConsolidationRun>,
        tx: &mut Transaction,
        mut vals: RawVals,
        sup: Super,
    ) -> Result<()> {
        if !this.env().su() {
            ensure_no_results(&vals)?;
            if vals.contains("state") {
                return Err(Error::validation(
                    "Consolidation run status must be changed through Execute or Lock actions.",
                ));
            }
            let ids: Vec<i64> = this.as_records().ids().to_vec();
            if !ids.is_empty() {
                tx.flush().await?;
                let rows = tx
                    .query(
                        "SELECT r.group_id::int8, r.state::text, \
                                EXISTS (SELECT 1 FROM account_consolidation_adjustment a \
                                        WHERE a.run_id = r.id) \
                         FROM account_consolidation_run r WHERE r.id = ANY($1::int8[]) \
                         ORDER BY r.id FOR UPDATE",
                        &[&ids],
                    )
                    .await?;
                let new_gid = match vals.get("group_id") {
                    Some(Cell::Id(id)) => Some(*id),
                    _ => None,
                };
                let mut gids = BTreeSet::new();
                for r in rows {
                    let gid: i64 = r.try_get(0).map_err(db)?;
                    let st: String = r.try_get(1).map_err(db)?;
                    let adjusted: bool = r.try_get(2).map_err(db)?;
                    gids.insert(gid);
                    if st == "locked" {
                        return Err(Error::user(
                            "A locked consolidation run cannot be modified.",
                        ));
                    }
                    if adjusted && new_gid.is_some_and(|new| new != gid) {
                        return Err(Error::user(
                            "This run has adjustments on the financial statement items of its group. Create a new run for the other group.",
                        ));
                    }
                }
                gids.extend(new_gid);
                for gid in gids {
                    ensure_group_company_access(tx, this.env(), gid).await?;
                }
                // The stored figures belong to the old scope: the run has to be executed again.
                if ["group_id", "date_from", "date_to"]
                    .iter()
                    .any(|name| vals.contains(name))
                {
                    vals.insert("state".into(), Cell::Str("draft".into()));
                }
            }
        }
        sup.call(tx, this.as_records(), (vals,)).await
    }

    #[method(override)]
    async fn unlink(
        this: &RecordSet<AccountConsolidationRun>,
        tx: &mut Transaction,
        sup: Super,
    ) -> Result<()> {
        if !this.env().su() {
            let ids: Vec<i64> = this.as_records().ids().to_vec();
            if !ids.is_empty() {
                tx.flush().await?;
                let rows = tx
                    .query(
                        "SELECT group_id::int8, state::text \
                         FROM account_consolidation_run WHERE id = ANY($1::int8[])",
                        &[&ids],
                    )
                    .await?;
                let mut gids = BTreeSet::new();
                for r in rows {
                    let gid: i64 = r.try_get(0).map_err(db)?;
                    let st: String = r.try_get(1).map_err(db)?;
                    gids.insert(gid);
                    if st == "locked" {
                        return Err(Error::user("A locked consolidation run cannot be deleted."));
                    }
                }
                for gid in gids {
                    ensure_group_company_access(tx, this.env(), gid).await?;
                }
            }
        }
        sup.call(tx, this.as_records(), ()).await
    }

    /// Executes the full 4-stage consolidation pipeline deterministically inside one transaction:
    /// - Level 00: Local balance extraction + multi-rate FX translation (Closing / Average / Historical) + exact CTA
    /// - Level 20: Automatic IC Eliminations (AR/AP, Revenue/Expense, Investment vs Share Capital + Goodwill)
    /// - Level 10: Posted Top-Side Manual Consolidation Adjustments
    /// - Level 30: Non-Controlling Interest (NCI) Profit & Equity Carve-Out
    #[method]
    #[rpc(effect = write)]
    pub async fn action_execute_run(
        this: &RecordSet<AccountConsolidationRun>,
        tx: &mut Transaction,
    ) -> Result<()> {
        crate::require_feature(tx, crate::CONSOLIDATION_GROUP).await?;
        let run = this.ensure_one()?;
        run.as_records().check_access(tx, Operation::Write).await?;
        tx.flush().await?;
        let run_id = run.as_records().ids()[0];

        // Lock run row FOR UPDATE to serialize concurrent executions / locks.
        let lock_rows = tx
            .query(
                "SELECT state::text, group_id::int8, date_from, date_to \
                 FROM account_consolidation_run WHERE id = $1 FOR UPDATE",
                &[&run_id],
            )
            .await?;
        let Some(lock_row) = lock_rows.first() else {
            return Err(Error::missing("Consolidation run does not exist."));
        };
        let state: String = lock_row.try_get(0).map_err(db)?;
        if state == "locked" {
            return Err(Error::user(
                "A locked consolidation run cannot be re-executed.",
            ));
        }
        let group_id: i64 = lock_row.try_get(1).map_err(db)?;
        let date_from: Date = lock_row.try_get(2).map_err(db)?;
        let date_to: Date = lock_row.try_get(3).map_err(db)?;
        if date_to.days() < date_from.days() {
            return Err(Error::validation(
                "Period End cannot be earlier than Period Start.",
            ));
        }

        // Read group config.
        let grp_rows = tx
            .query(
                "SELECT currency_id::int8, closing_rate_type_code::text, \
                        average_rate_type_code::text, historical_rate_type_code::text, \
                        COALESCE(fallback_to_spot, true), COALESCE(ic_tolerance, 0) \
                 FROM account_consolidation_group WHERE id = $1",
                &[&group_id],
            )
            .await?;
        let Some(grp_row) = grp_rows.first() else {
            return Err(Error::missing("Consolidation Group does not exist."));
        };
        let group_currency_id: i64 = grp_row.try_get(0).map_err(db)?;
        let closing_code: String = grp_row.try_get(1).map_err(db)?;
        let average_code: String = grp_row.try_get(2).map_err(db)?;
        let historical_code: String = grp_row.try_get(3).map_err(db)?;
        let fallback_to_spot: bool = grp_row.try_get(4).map_err(db)?;
        let ic_tolerance: Decimal = grp_row.try_get(5).map_err(db)?;
        if ic_tolerance < Decimal::ZERO {
            return Err(Error::validation(
                "IC Variance Tolerance cannot be negative.",
            ));
        }

        // Load units and authorize caller access to every member company first.
        struct UnitInfo {
            company_id: i64,
            company_name: String,
            local_currency_id: i64,
            is_parent: bool,
            method: String,
            ownership_pct: Decimal,
            investment_account_id: Option<i64>,
        }
        let unit_rows = tx
            .query(
                "SELECT u.company_id::int8, c.name::text, c.currency_id::int8, \
                        COALESCE(u.is_parent, false), u.consolidation_method::text, \
                        u.ownership_pct, u.investment_account_id::int8 \
                 FROM account_consolidation_unit u \
                 JOIN res_company c ON c.id = u.company_id \
                 WHERE u.group_id = $1 ORDER BY u.is_parent DESC, u.id",
                &[&group_id],
            )
            .await?;
        if unit_rows.is_empty() {
            return Err(Error::user(
                "Add at least one Consolidation Unit (Company) to this group before executing.",
            ));
        }

        let allowed_companies: BTreeSet<i64> = tx
            .companies(run.env())
            .await?
            .into_iter()
            .map(|c| c.get())
            .collect();
        let mut units = Vec::with_capacity(unit_rows.len());
        // The part of each company that is consolidated: nothing of an associate, the group's
        // share of a joint venture.
        let mut consolidated_share = BTreeMap::<i64, Decimal>::new();
        for urow in unit_rows {
            let cid: i64 = urow.try_get(0).map_err(db)?;
            if !run.env().su() && !allowed_companies.contains(&cid) {
                return Err(Error::access(format!(
                    "You do not have access to member company {cid} in this consolidation group."
                )));
            }
            let method: String = urow.try_get(4).map_err(db)?;
            if !matches!(method.as_str(), "full" | "proportional" | "equity") {
                return Err(Error::validation(format!(
                    "Unsupported consolidation method '{method}' for company {cid}."
                )));
            }
            let ownership_pct: Decimal = urow.try_get(5).map_err(db)?;
            consolidated_share.insert(
                cid,
                match method.as_str() {
                    "equity" => Decimal::ZERO,
                    "proportional" => ownership_pct / Decimal::from(100),
                    _ => Decimal::ONE,
                },
            );
            units.push(UnitInfo {
                company_id: cid,
                company_name: urow.try_get(1).map_err(db)?,
                local_currency_id: urow.try_get(2).map_err(db)?,
                is_parent: urow.try_get(3).map_err(db)?,
                method,
                ownership_pct,
                investment_account_id: urow.try_get(6).map_err(db)?,
            });
        }
        let company_name: BTreeMap<i64, &str> = units
            .iter()
            .map(|u| (u.company_id, u.company_name.as_str()))
            .collect();
        if units.len() > 1 && !units.iter().any(|u| u.is_parent) {
            return Err(Error::user(
                "Tick Parent Entity on the holding company in the units of the consolidation group. Investments in subsidiaries can only be eliminated when the holding is known. If the companies have no holding, tick the leading company.",
            ));
        }

        // The entity of each company whose entries are consolidated. A branch belongs to the nearest
        // company above it that is an entity.
        let mut entity_of: BTreeMap<i64, i64> =
            units.iter().map(|u| (u.company_id, u.company_id)).collect();
        let branches = tx
            .query(
                "SELECT c.id::int8, c.name::text, COALESCE(c.active, true), e.company_id::int8 \
                 FROM res_company c \
                 JOIN LATERAL ( \
                     SELECT u.company_id FROM account_consolidation_unit u \
                     JOIN res_company uc ON uc.id = u.company_id \
                     WHERE u.group_id = $1 AND c.parent_path LIKE uc.parent_path || '%' \
                     ORDER BY length(uc.parent_path) DESC LIMIT 1 \
                 ) e ON e.company_id <> c.id ORDER BY c.id",
                &[&group_id],
            )
            .await?;
        let mut included_branches = Vec::new();
        for row in branches {
            let branch: i64 = row.try_get(0).map_err(db)?;
            let active: bool = row.try_get(2).map_err(db)?;
            let entity: i64 = row.try_get(3).map_err(db)?;
            // Nobody can work in an archived branch, and its entries still belong to the entity.
            if active
                && !run.env().su()
                && !allowed_companies.contains(&branch)
                && units
                    .iter()
                    .any(|u| u.company_id == entity && u.method != "equity")
            {
                return Err(Error::access(format!(
                    "The run includes the entries of {}, a branch of {}. Select this branch in the company switcher too, or ask for access to it.",
                    row.try_get::<_, String>(1).map_err(db)?,
                    company_name[&entity]
                )));
            }
            entity_of.insert(branch, entity);
            if active
                && units
                    .iter()
                    .any(|u| u.company_id == entity && u.method != "equity")
            {
                included_branches.push(branch);
            }
        }

        // Ensure Group FS Chart exists.
        let grp_rec: RecordSet<AccountConsolidationGroup> = run
            .env()
            .records("account.consolidation.group")?
            .browse([group_id])?
            .try_into()?;
        let fs_count: i64 = tx
            .query(
                "SELECT count(*)::int8 FROM account_consolidation_account WHERE group_id = $1",
                &[&group_id],
            )
            .await?
            .first()
            .ok_or_else(|| Error::invariant("Missing count row for consolidation FS chart."))?
            .try_get(0)
            .map_err(db)?;
        if fs_count == 0 {
            AccountConsolidationGroup::action_bootstrap_default_chart(&grp_rec, tx).await?;
        }

        // Load Group FS items.
        #[derive(Clone)]
        struct FsItem {
            id: i64,
            code: String,
            section: String,
            rate_method: String,
            ic_role: String,
        }
        let fs_rows = tx
            .query(
                "SELECT id::int8, code::text, section::text, rate_method::text, ic_role::text \
                 FROM account_consolidation_account WHERE group_id = $1 ORDER BY sequence, code, id",
                &[&group_id],
            )
            .await?;
        let mut fs_by_id = BTreeMap::<i64, FsItem>::new();
        let mut fs_by_code = BTreeMap::<String, i64>::new();
        let mut fs_by_role = BTreeMap::<String, i64>::new();
        let mut fs_by_section = BTreeMap::<String, i64>::new();
        for r in fs_rows {
            let item = FsItem {
                id: r.try_get(0).map_err(db)?,
                code: r.try_get(1).map_err(db)?,
                section: r.try_get(2).map_err(db)?,
                rate_method: r.try_get(3).map_err(db)?,
                ic_role: r.try_get(4).map_err(db)?,
            };
            if !matches!(
                item.rate_method.as_str(),
                "closing" | "average" | "historical" | "computed_cta"
            ) {
                return Err(Error::validation(format!(
                    "Unsupported translation rate method '{}' on Group FS Item '{}'.",
                    item.rate_method, item.code
                )));
            }
            if !matches!(
                item.section.as_str(),
                "asset_current"
                    | "asset_non_current"
                    | "goodwill"
                    | "liability_current"
                    | "liability_non_current"
                    | "equity_capital"
                    | "equity_retained"
                    | "equity_cta"
                    | "equity_nci"
                    | "income"
                    | "cogs"
                    | "expense"
                    | "nci_profit"
            ) {
                return Err(Error::validation(format!(
                    "Unsupported FS section '{}' on Group FS Item '{}'.",
                    item.section, item.code
                )));
            }
            fs_by_code.insert(item.code.clone(), item.id);
            if item.ic_role != "none" {
                fs_by_role.entry(item.ic_role.clone()).or_insert(item.id);
            }
            fs_by_section.entry(item.section.clone()).or_insert(item.id);
            fs_by_id.insert(item.id, item);
        }

        let cta_fs_id = fs_by_section.get("equity_cta").copied().ok_or_else(|| {
            Error::validation("Group FS Chart requires an equity_cta (CTA) item.")
        })?;
        let nci_eq_fs_id = fs_by_section
            .get("equity_nci")
            .copied()
            .ok_or_else(|| Error::validation("Group FS Chart requires an equity_nci item."))?;
        let nci_pl_fs_id = fs_by_section
            .get("nci_profit")
            .copied()
            .ok_or_else(|| Error::validation("Group FS Chart requires an nci_profit item."))?;
        let goodwill_fs_id = fs_by_section
            .get("goodwill")
            .copied()
            .ok_or_else(|| Error::validation("Group FS Chart requires a goodwill item."))?;
        let retained_fs_id = fs_by_section
            .get("equity_retained")
            .copied()
            .ok_or_else(|| Error::validation("Group FS Chart requires an equity_retained item."))?;
        let ic_var_fs_id = fs_by_role.get("ic_variance").copied().ok_or_else(|| {
            Error::validation("Group FS Chart requires an ic_variance elimination item.")
        })?;
        let ic_ar_fs_id = fs_by_role.get("ic_receivable").copied();
        let ic_ap_fs_id = fs_by_role.get("ic_payable").copied();
        let ic_rev_fs_id = fs_by_role.get("ic_revenue").copied();
        let ic_exp_fs_id = fs_by_role.get("ic_expense").copied();

        // Load explicit entity account mappings.
        let explicit_map: BTreeMap<(i64, i64), i64> = tx
            .query(
                "SELECT company_id::int8, account_id::int8, consolidation_account_id::int8 \
                 FROM account_consolidation_account_map WHERE group_id = $1",
                &[&group_id],
            )
            .await?
            .into_iter()
            .map(|r| {
                Ok((
                    (r.try_get(0).map_err(db)?, r.try_get(1).map_err(db)?),
                    r.try_get(2).map_err(db)?,
                ))
            })
            .collect::<Result<_>>()?;

        // Clear any prior generated consolidation lines for this run (idempotent re-execution).
        tx.execute(
            "DELETE FROM account_consolidation_line WHERE run_id = $1",
            &[&run_id],
        )
        .await?;

        // Prepare currency rounding table for all unit currencies + group currency.
        let real_id = |id: i64| -> Result<RecId> {
            RecId::from_real(id).ok_or_else(|| Error::invariant(format!("Invalid record id {id}.")))
        };
        let mut all_currencies = BTreeSet::new();
        all_currencies.insert(real_id(group_currency_id)?);
        for u in &units {
            all_currencies.insert(real_id(u.local_currency_id)?);
        }
        let currency_vec: Vec<RecId> = all_currencies.into_iter().collect();
        let rounding_table = RoundingTable::load(run.env(), tx, &currency_vec).await?;
        let group_cur_rec = real_id(group_currency_id)?;
        let group_inc = rounding_table.get(group_cur_rec)?.increment();

        struct OutLine {
            fs_id: i64,
            company_id: Option<i64>,
            trading_partner_company_id: Option<i64>,
            posting_level: &'static str,
            local_currency_id: i64,
            local_amount: Decimal,
            exchange_rate: Decimal,
            group_amount: Decimal,
            label: String,
        }
        let mut out_lines: Vec<OutLine> = Vec::new();

        // Per-unit accumulators for Stage 2 (Investment vs Equity) and Stage 4 (NCI).
        let mut unit_translated_pnl = BTreeMap::<i64, Decimal>::new(); // signed: credit negative => profit is -sum
        let mut unit_equity_components = BTreeMap::<i64, BTreeMap<i64, Decimal>>::new(); // company_id -> (eq_fs_id -> signed sum)
        let mut unit_share_capital_group = BTreeMap::<i64, (i64, Decimal)>::new(); // (fs_id, credit magnitude > 0)
        let mut unit_capital_accounts = BTreeMap::<i64, BTreeSet<i64>>::new();
        let mut unmapped_equity: Vec<String> = Vec::new();
        // Tagged investments: (subsidiary, holder) -> (inv_fs_id, amount)
        let mut investments = BTreeMap::<(i64, i64), (i64, Decimal)>::new();
        // The parent's investment without a trading partner: (parent, inv_fs_id, amount)
        let mut parent_untagged: Option<(i64, i64, Decimal)> = None;

        // Intercompany pair buckets (signed net balances so credit notes / contra entries net cleanly).
        let mut ic_ar_by_pair = BTreeMap::<(i64, i64), (i64, Decimal)>::new(); // (holder_co, tp_co) -> (fs_id, debit_net)
        let mut ic_ap_by_pair = BTreeMap::<(i64, i64), (i64, Decimal)>::new(); // (holder_co, tp_co) -> (fs_id, credit_net)
        let mut ic_rev_by_pair = BTreeMap::<(i64, i64), (i64, Decimal)>::new(); // (seller_co, buyer_co) -> (fs_id, credit_net)
        let mut ic_exp_by_pair = BTreeMap::<(i64, i64), (i64, Decimal)>::new(); // (buyer_co, seller_co) -> (fs_id, debit_net)

        let rate_company_id = units
            .iter()
            .find(|u| u.is_parent)
            .map(|u| u.company_id)
            .unwrap_or(units[0].company_id);
        let rate_co_rec = real_id(rate_company_id)?;

        let mut rates = RunRates::load(
            run.env(),
            tx,
            rate_co_rec,
            group_cur_rec,
            currency_vec,
            date_to,
            [closing_code, average_code, historical_code],
            fallback_to_spot,
        )
        .await?;

        // The item of an account type in the default chart.
        let default_item = |atype: &str| -> Result<Option<i64>> {
            let code = default_fs_code_for_account_type(atype)?;
            Ok(fs_by_code.get(code).copied())
        };
        // The item of an account, and the item that its balances with group companies go to instead.
        // Mappings to an item with an elimination role and investments keep their item.
        let items_of = |unit: &UnitInfo, account: i64, atype: &str| -> Result<_> {
            if unit.investment_account_id == Some(account) {
                let item = fs_by_role
                    .get("investment_in_sub")
                    .or_else(|| fs_by_code.get("1550"));
                return Ok((item.copied(), None));
            }
            let explicit = explicit_map.get(&(unit.company_id, account)).copied();
            let item = match explicit {
                Some(item) => Some(item),
                None => default_item(atype)?,
            };
            let intercompany = match atype {
                _ if explicit
                    .and_then(|id| fs_by_id.get(&id))
                    .is_some_and(|item| item.ic_role != "none") =>
                {
                    None
                }
                "asset_receivable" => ic_ar_fs_id,
                "liability_payable" => ic_ap_fs_id,
                "income" | "income_other" => ic_rev_fs_id,
                "expense" | "expense_direct_cost" | "expense_other" => ic_exp_fs_id,
                _ => None,
            };
            Ok((item, intercompany))
        };
        // Profit and loss is read per month. Accounts that may go to an item with historical rates,
        // and balance sheet accounts that may go to one with average rates, are read per day.
        let mut accounts = Vec::<(i64, String, bool)>::new();
        if units
            .iter()
            .any(|u| u.local_currency_id != group_currency_id)
        {
            let rows = tx
                .query(
                    "SELECT id::int8, account_type::text, COALESCE(include_initial_balance, true) \
                     FROM account_account WHERE account_type <> 'off_balance'",
                    &[],
                )
                .await?;
            for row in rows {
                accounts.push((
                    row.try_get(0).map_err(db)?,
                    row.try_get(1).map_err(db)?,
                    row.try_get(2).map_err(db)?,
                ));
            }
        }

        // =====================================================================
        // STAGE 1 (Posting Level 00): Local Extraction, Multi-Rate Translation & CTA
        // =====================================================================
        let mut notes: Vec<String> = Vec::new();
        // Debts to group companies outside the intercompany items: (debtor, creditor, account)
        let mut other_debts = BTreeMap::<(i64, i64, i64), Decimal>::new();
        for unit in &units {
            if unit.method == "equity" {
                // Equity method associates do not consolidate line-by-line (handled via manual or investment).
                continue;
            }
            let scale_factor = consolidated_share[&unit.company_id];
            let local_inc = rounding_table
                .get(real_id(unit.local_currency_id)?)?
                .increment();

            // Read posted journal item balances for this unit and its branches:
            // - Exclude journal groups (e.g. tax-only/excluded journals) via j.journal_group_id IS NULL
            // - Balance sheet accounts (include_initial_balance = true): cumulative <= date_to
            // - P&L accounts (include_initial_balance = false): period [date_from, date_to]
            // - Prior-year P&L (date < date_from) rolls into Retained Earnings!
            // - A foreign entity: per month or day where the rate depends on it
            let foreign = unit.local_currency_id != group_currency_id;
            let mut daily = Vec::<i64>::new();
            for (account, atype, cumulative) in accounts.iter().filter(|_| foreign) {
                let (item, intercompany) = items_of(unit, *account, atype)?;
                let by_day = [item, intercompany, default_item(atype)?]
                    .into_iter()
                    .flatten()
                    .filter_map(|id| fs_by_id.get(&id))
                    .any(|item| match item.rate_method.as_str() {
                        "historical" => true,
                        "average" => *cumulative,
                        _ => false,
                    });
                if by_day {
                    daily.push(*account);
                }
            }
            let companies: Vec<i64> = entity_of
                .iter()
                .filter(|(_, entity)| **entity == unit.company_id)
                .map(|(company, _)| *company)
                .collect();
            let rows = tx
                .query(
                    &format!(
                        "SELECT t.account_id::int8, t.account_type::text, \
                                COALESCE(t.tagged, {})::int8, t.day, SUM(t.balance), SUM(t.earlier) \
                         FROM ( \
                             SELECT l.account_id, a.account_type, \
                                    l.trading_partner_company_id AS tagged, \
                                    {ITEM_CONTACT} AS contact_id, \
                                    CASE WHEN l.account_id = ANY($4::int8[]) THEN l.date \
                                         WHEN $5 AND NOT COALESCE(a.include_initial_balance, true) \
                                         THEN date_trunc('month', l.date)::date \
                                         ELSE $3 END AS day, \
                                    SUM(CASE WHEN COALESCE(a.include_initial_balance, true) \
                                                  OR l.date >= $2 THEN l.balance ELSE 0 END) AS balance, \
                                    SUM(CASE WHEN NOT COALESCE(a.include_initial_balance, true) \
                                                  AND l.date < $2 THEN l.balance ELSE 0 END) AS earlier \
                             FROM account_move_line l \
                             JOIN account_move m ON m.id = l.move_id \
                             LEFT JOIN res_partner h ON h.id = m.partner_id \
                             JOIN account_journal j ON j.id = m.journal_id \
                             JOIN account_account a ON a.id = l.account_id \
                             WHERE l.company_id = ANY($1::int8[]) AND l.parent_state = 'posted' \
                               AND j.journal_group_id IS NULL \
                               AND l.date <= $3 AND a.account_type <> 'off_balance' \
                             GROUP BY 1, 2, 3, 4, 5 \
                         ) t GROUP BY 1, 2, 3, 4",
                        partner_company_sql("t.contact_id")
                    ),
                    &[&companies, &date_from, &date_to, &daily, &foreign],
                )
                .await?;
            // Per account and trading partner: the balance of each day that has its own rate.
            let mut balances =
                BTreeMap::<(i64, Option<i64>), (String, BTreeMap<Date, Decimal>)>::new();
            let mut earlier_profit = BTreeMap::<Date, Decimal>::new();
            for row in rows {
                let partner: Option<i64> = row.try_get(2).map_err(db)?;
                // A branch as the partner stands for its entity.
                let partner = partner.map(|tp| entity_of.get(&tp).copied().unwrap_or(tp));
                let key = (row.try_get(0).map_err(db)?, partner);
                let atype: String = row.try_get(1).map_err(db)?;
                let day: Date = row.try_get(3).map_err(db)?;
                let (_, days) = balances
                    .entry(key)
                    .or_insert_with(|| (atype, BTreeMap::new()));
                *days.entry(day).or_default() += row.try_get::<_, Decimal>(4).map_err(db)?;
                *earlier_profit.entry(day).or_default() +=
                    row.try_get::<_, Decimal>(5).map_err(db)?;
            }

            let mut unit_translated_sum = Decimal::ZERO;
            let mut equity_accounts = BTreeSet::<i64>::new();
            let mut own_branch = false;

            for ((acc_id, raw_tp), (atype, days)) in balances {
                if days.values().all(Decimal::is_zero) {
                    continue;
                }
                // Resolve Trading Partner only when it is another company inside this consolidation group.
                let tp_co = raw_tp
                    .filter(|tp| *tp != unit.company_id && consolidated_share.contains_key(tp));

                // Determine Group FS Item. Respect explicit IC/investment mappings; auto-route
                // standard third-party AR/AP/Rev/Exp accounts when tagged with an intercompany TP.
                let no_item = || {
                    Error::validation(format!(
                        "No Group FS Item mapping found for account {acc_id} (type '{atype}') in company '{}'.",
                        unit.company_name
                    ))
                };
                let (item, ic_item) = items_of(unit, acc_id, &atype)?;
                let base_fs_id = item.ok_or_else(no_item)?;
                let fs_id = tp_co.and(ic_item).unwrap_or(base_fs_id);
                own_branch |=
                    companies.len() > 1 && raw_tp == Some(unit.company_id) && ic_item.is_some();

                // Both sides of a pair hold the part that both companies bring into the group. The
                // rest is owed by or to outside owners and stays on the ordinary item.
                let intercompany = fs_by_id.get(&fs_id).is_some_and(|item| {
                    matches!(
                        item.ic_role.as_str(),
                        "ic_receivable" | "ic_payable" | "ic_revenue" | "ic_expense"
                    )
                });
                let partner_share = tp_co
                    .filter(|_| intercompany)
                    .map_or(Decimal::ONE, |tp| consolidated_share[&tp]);
                let mut parts = vec![(fs_id, true)];
                if partner_share != Decimal::ONE {
                    let ordinary = if fs_id == base_fs_id {
                        default_item(&atype)?.ok_or_else(no_item)?
                    } else {
                        base_fs_id
                    };
                    parts.push((ordinary, false));
                }

                let mut lines = Vec::new();
                for (fs_id, inside) in parts {
                    let fs_item = fs_by_id
                        .get(&fs_id)
                        .ok_or_else(|| Error::invariant("Missing Group FS item in map"))?;
                    let method = fs_item.rate_method.as_str();
                    let per_rate = rates
                        .per_rate(tx, method, real_id(unit.local_currency_id)?, &days)
                        .await?;
                    for (rate, local) in per_rate {
                        let local = local * scale_factor;
                        let shared = quantize_inc(local * partner_share, local_inc)?;
                        let part_local = if inside {
                            shared
                        } else {
                            quantize_inc(local, local_inc)? - shared
                        };
                        if !part_local.is_zero() {
                            lines.push((fs_id, fs_item, part_local, rate));
                        }
                    }
                }
                if atype == "equity" && !unit.is_parent && !lines.is_empty() {
                    equity_accounts.insert(acc_id);
                }

                for (fs_id, fs_item, part_local, rate) in lines {
                    let (grp_amt, eff_rate) = translate(part_local, rate.as_ref(), group_inc)?;

                    unit_translated_sum += grp_amt;

                    if let Some(tp) = tp_co
                        && fs_item.section.starts_with("liability_")
                        && fs_item.ic_role == "none"
                        && partner_share == Decimal::ONE
                        && !consolidated_share[&tp].is_zero()
                    {
                        *other_debts
                            .entry((unit.company_id, tp, acc_id))
                            .or_default() -= grp_amt;
                    }

                    // Track P&L vs Equity components for NCI & Investment Elimination.
                    if matches!(fs_item.section.as_str(), "income" | "cogs" | "expense") {
                        *unit_translated_pnl
                            .entry(unit.company_id)
                            .or_insert(Decimal::ZERO) += grp_amt;
                    }
                    if matches!(
                        fs_item.section.as_str(),
                        "equity_capital" | "equity_retained" | "equity_cta"
                    ) {
                        *unit_equity_components
                            .entry(unit.company_id)
                            .or_default()
                            .entry(fs_id)
                            .or_insert(Decimal::ZERO) += grp_amt;
                    }
                    if fs_item.section == "equity_capital" && !unit.is_parent {
                        let entry = unit_share_capital_group
                            .entry(unit.company_id)
                            .or_insert((fs_id, Decimal::ZERO));
                        entry.1 += -grp_amt; // credit magnitude
                        unit_capital_accounts
                            .entry(unit.company_id)
                            .or_default()
                            .insert(acc_id);
                    }
                    if fs_item.ic_role == "investment_in_sub" {
                        match tp_co {
                            Some(sub) => {
                                let held = investments
                                    .entry((sub, unit.company_id))
                                    .or_insert((fs_id, Decimal::ZERO));
                                held.1 += grp_amt;
                            }
                            // An investment in a company outside the group stays.
                            None if unit.is_parent
                                && raw_tp.is_none_or(|tp| tp == unit.company_id) =>
                            {
                                parent_untagged
                                    .get_or_insert((unit.company_id, fs_id, Decimal::ZERO))
                                    .2 += grp_amt;
                            }
                            None => {}
                        }
                    }

                    // Collect Intercompany Elimination buckets (all non-zero balances including contra notes).
                    if let Some(tp) = tp_co {
                        match fs_item.ic_role.as_str() {
                            "ic_receivable" if !grp_amt.is_zero() => {
                                let e = ic_ar_by_pair
                                    .entry((unit.company_id, tp))
                                    .or_insert((fs_id, Decimal::ZERO));
                                e.1 += grp_amt;
                            }
                            "ic_payable" if !grp_amt.is_zero() => {
                                let e = ic_ap_by_pair
                                    .entry((unit.company_id, tp))
                                    .or_insert((fs_id, Decimal::ZERO));
                                e.1 += -grp_amt;
                            }
                            "ic_revenue" if !grp_amt.is_zero() => {
                                let e = ic_rev_by_pair
                                    .entry((unit.company_id, tp))
                                    .or_insert((fs_id, Decimal::ZERO));
                                e.1 += -grp_amt;
                            }
                            "ic_expense" if !grp_amt.is_zero() => {
                                let e = ic_exp_by_pair
                                    .entry((unit.company_id, tp))
                                    .or_insert((fs_id, Decimal::ZERO));
                                e.1 += grp_amt;
                            }
                            _ => {}
                        }
                    }

                    out_lines.push(OutLine {
                        fs_id,
                        company_id: Some(unit.company_id),
                        trading_partner_company_id: tp_co,
                        posting_level: "00_translated",
                        local_currency_id: unit.local_currency_id,
                        local_amount: part_local,
                        exchange_rate: eff_rate,
                        group_amount: grp_amt,
                        label: format!("{} ({})", unit.company_name, fs_item.code),
                    });
                }
            }

            if own_branch {
                notes.push(format!(
                    "Invoices between {} and its branches are not eliminated. To eliminate them, add the branch as an entity of its own with the same method and ownership. Then execute the run again.",
                    unit.company_name
                ));
            }
            // The account type does not tell share capital, which is eliminated, from earnings.
            if equity_accounts.len() > 1 {
                let unmapped: Vec<i64> = equity_accounts
                    .into_iter()
                    .filter(|account| !explicit_map.contains_key(&(unit.company_id, *account)))
                    .collect();
                if !unmapped.is_empty() {
                    unmapped_equity.push(format!(
                        "{} ({})",
                        account_names(run.env(), tx, unit.company_id, unmapped).await?,
                        unit.company_name
                    ));
                }
            }
            // Prior-year P&L rolls into Retained Earnings at the average rate of its month, as in the
            // run of its own year.
            let earlier_profit = rates
                .per_rate(
                    tx,
                    EARLIER_PROFIT,
                    real_id(unit.local_currency_id)?,
                    &earlier_profit,
                )
                .await?;
            for (rate, local) in earlier_profit {
                let scaled_prior = quantize_inc(local * scale_factor, local_inc)?;
                if scaled_prior.is_zero() {
                    continue;
                }
                let (grp_amt, eff_rate) = translate(scaled_prior, rate.as_ref(), group_inc)?;
                unit_translated_sum += grp_amt;
                *unit_equity_components
                    .entry(unit.company_id)
                    .or_default()
                    .entry(retained_fs_id)
                    .or_insert(Decimal::ZERO) += grp_amt;
                out_lines.push(OutLine {
                    fs_id: retained_fs_id,
                    company_id: Some(unit.company_id),
                    trading_partner_company_id: None,
                    posting_level: "00_translated",
                    local_currency_id: unit.local_currency_id,
                    local_amount: scaled_prior,
                    exchange_rate: eff_rate,
                    group_amount: grp_amt,
                    label: format!("{} Prior-Year Retained Earnings", unit.company_name),
                });
            }

            // Compute exact CTA balancing plug ONLY for foreign-currency subsidiaries.
            // Same-currency proportional JV rounding drift routes to Retained Earnings, never FX CTA.
            let plug = quantize_inc(-unit_translated_sum, group_inc)?;
            if !plug.is_zero() {
                if unit.local_currency_id != group_currency_id {
                    *unit_equity_components
                        .entry(unit.company_id)
                        .or_default()
                        .entry(cta_fs_id)
                        .or_insert(Decimal::ZERO) += plug;
                    out_lines.push(OutLine {
                        fs_id: cta_fs_id,
                        company_id: Some(unit.company_id),
                        trading_partner_company_id: None,
                        posting_level: "00_translated",
                        local_currency_id: unit.local_currency_id,
                        local_amount: Decimal::ZERO,
                        exchange_rate: Decimal::ONE,
                        group_amount: plug,
                        label: format!("{} Translation Reserve (CTA)", unit.company_name),
                    });
                } else if unit.method == "proportional" {
                    *unit_equity_components
                        .entry(unit.company_id)
                        .or_default()
                        .entry(retained_fs_id)
                        .or_insert(Decimal::ZERO) += plug;
                    out_lines.push(OutLine {
                        fs_id: retained_fs_id,
                        company_id: Some(unit.company_id),
                        trading_partner_company_id: None,
                        posting_level: "00_translated",
                        local_currency_id: unit.local_currency_id,
                        local_amount: Decimal::ZERO,
                        exchange_rate: Decimal::ONE,
                        group_amount: plug,
                        label: format!(
                            "{} Proportional Consolidation Rounding Adjustment",
                            unit.company_name
                        ),
                    });
                } else {
                    return Err(Error::invariant(format!(
                        "Same-currency unit '{}' translated trial balance is out of balance by {}.",
                        unit.company_name, unit_translated_sum
                    )));
                }
            }
        }

        if !unmapped_equity.is_empty() {
            return Err(Error::user(format!(
                "Share capital is eliminated against the investment and retained earnings are not, so companies with several equity accounts need a choice. On the Entity Account Mappings tab of the group, map each of these accounts to Share Capital or to Retained Earnings & Reserves: {}.",
                unmapped_equity.join("; ")
            )));
        }

        // Loans, dividends and advances can be on any account, so only the accountant can tell which
        // accounts are intercompany. The tax on an invoice names the customer, not the creditor.
        let accounts: Vec<i64> = other_debts.keys().map(|(_, _, account)| *account).collect();
        let tax_accounts = tx
            .query(
                "SELECT DISTINCT account_id::int8 FROM account_tax_repartition_line \
                 WHERE account_id = ANY($1::int8[])",
                &[&accounts],
            )
            .await?
            .iter()
            .map(|row| row.try_get(0).map_err(db))
            .collect::<Result<BTreeSet<i64>>>()?;
        let mut debts = BTreeMap::<(i64, i64), (Decimal, Vec<i64>)>::new();
        for ((debtor, creditor, account), amount) in other_debts {
            if amount > Decimal::ZERO && !tax_accounts.contains(&account) {
                let (total, accounts) = debts.entry((debtor, creditor)).or_default();
                *total += amount;
                accounts.push(account);
            }
        }
        for ((debtor, creditor), (amount, accounts)) in debts {
            notes.push(format!(
                "{0} owes {1} {2} on {3}, which is not eliminated. For a loan, a dividend or an advance, map this account of {0} to Intercompany Payables and the account of {1} to Intercompany Receivables on the Entity Account Mappings tab of the group. Then execute the run again.",
                company_name[&debtor],
                company_name[&creditor],
                amount.normalize(),
                account_names(run.env(), tx, debtor, accounts).await?
            ));
        }

        // =====================================================================
        // STAGE 2 (Posting Level 20): Automatic Intercompany & Investment Eliminations
        // =====================================================================
        // 2a. IC Receivable vs IC Payable Elimination
        let mut ar_ap_pairs = BTreeSet::new();
        for &(a, b) in ic_ar_by_pair.keys() {
            ar_ap_pairs.insert((a, b));
        }
        for &(b, a) in ic_ap_by_pair.keys() {
            ar_ap_pairs.insert((a, b));
        }
        for (creditor_co, debtor_co) in ar_ap_pairs {
            let (ar_fs, ar_net) = ic_ar_by_pair
                .get(&(creditor_co, debtor_co))
                .copied()
                .unwrap_or((ic_ar_fs_id.unwrap_or(ic_var_fs_id), Decimal::ZERO));
            let (ap_fs, ap_net) = ic_ap_by_pair
                .get(&(debtor_co, creditor_co))
                .copied()
                .unwrap_or((ic_ap_fs_id.unwrap_or(ic_var_fs_id), Decimal::ZERO));
            let (matched, variance) = pair_ic_balances_inc(ar_net, ap_net, group_inc)?;
            if !matched.is_zero() {
                // Eliminate AR (credit = -matched) & AP (debit = +matched)
                out_lines.push(OutLine {
                    fs_id: ar_fs,
                    company_id: Some(creditor_co),
                    trading_partner_company_id: Some(debtor_co),
                    posting_level: "20_ic_elimination",
                    local_currency_id: group_currency_id,
                    local_amount: -matched,
                    exchange_rate: Decimal::ONE,
                    group_amount: -matched,
                    label: format!("IC AR Elimination (Co {creditor_co} vs Co {debtor_co})"),
                });
                out_lines.push(OutLine {
                    fs_id: ap_fs,
                    company_id: Some(debtor_co),
                    trading_partner_company_id: Some(creditor_co),
                    posting_level: "20_ic_elimination",
                    local_currency_id: group_currency_id,
                    local_amount: matched,
                    exchange_rate: Decimal::ONE,
                    group_amount: matched,
                    label: format!("IC AP Elimination (Co {debtor_co} vs Co {creditor_co})"),
                });
            }
            if !variance.is_zero() {
                // Move the unmatched balance to IC Elimination Variance; locking checks its size.
                let ar_rem = quantize_inc(ar_net - matched, group_inc)?;
                let ap_rem = quantize_inc(ap_net - matched, group_inc)?;
                if !ar_rem.is_zero() {
                    out_lines.push(OutLine {
                        fs_id: ar_fs,
                        company_id: Some(creditor_co),
                        trading_partner_company_id: Some(debtor_co),
                        posting_level: "20_ic_elimination",
                        local_currency_id: group_currency_id,
                        local_amount: -ar_rem,
                        exchange_rate: Decimal::ONE,
                        group_amount: -ar_rem,
                        label: format!(
                            "IC AR Variance Clearing (Co {creditor_co} vs Co {debtor_co})"
                        ),
                    });
                    out_lines.push(OutLine {
                        fs_id: ic_var_fs_id,
                        company_id: Some(creditor_co),
                        trading_partner_company_id: Some(debtor_co),
                        posting_level: "20_ic_elimination",
                        local_currency_id: group_currency_id,
                        local_amount: ar_rem,
                        exchange_rate: Decimal::ONE,
                        group_amount: ar_rem,
                        label: format!(
                            "IC AR/AP Reconciliation Variance (Co {creditor_co} vs Co {debtor_co})"
                        ),
                    });
                }
                if !ap_rem.is_zero() {
                    out_lines.push(OutLine {
                        fs_id: ap_fs,
                        company_id: Some(debtor_co),
                        trading_partner_company_id: Some(creditor_co),
                        posting_level: "20_ic_elimination",
                        local_currency_id: group_currency_id,
                        local_amount: ap_rem,
                        exchange_rate: Decimal::ONE,
                        group_amount: ap_rem,
                        label: format!(
                            "IC AP Variance Clearing (Co {debtor_co} vs Co {creditor_co})"
                        ),
                    });
                    out_lines.push(OutLine {
                        fs_id: ic_var_fs_id,
                        company_id: Some(debtor_co),
                        trading_partner_company_id: Some(creditor_co),
                        posting_level: "20_ic_elimination",
                        local_currency_id: group_currency_id,
                        local_amount: -ap_rem,
                        exchange_rate: Decimal::ONE,
                        group_amount: -ap_rem,
                        label: format!(
                            "IC AR/AP Reconciliation Variance (Co {debtor_co} vs Co {creditor_co})"
                        ),
                    });
                }
            }
        }

        // 2b. IC Revenue vs IC Cost/Expense Elimination
        let mut rev_exp_pairs = BTreeSet::new();
        for &(seller, buyer) in ic_rev_by_pair.keys() {
            rev_exp_pairs.insert((seller, buyer));
        }
        for &(buyer, seller) in ic_exp_by_pair.keys() {
            rev_exp_pairs.insert((seller, buyer));
        }
        for (seller_co, buyer_co) in rev_exp_pairs {
            let (rev_fs, rev_net) = ic_rev_by_pair
                .get(&(seller_co, buyer_co))
                .copied()
                .unwrap_or((ic_rev_fs_id.unwrap_or(ic_var_fs_id), Decimal::ZERO));
            let (exp_fs, exp_net) = ic_exp_by_pair
                .get(&(buyer_co, seller_co))
                .copied()
                .unwrap_or((ic_exp_fs_id.unwrap_or(ic_var_fs_id), Decimal::ZERO));
            let (matched, variance) = pair_ic_balances_inc(exp_net, rev_net, group_inc)?;
            if !matched.is_zero() {
                // Eliminate IC Revenue (debit = +matched) & IC Expense (credit = -matched)
                out_lines.push(OutLine {
                    fs_id: rev_fs,
                    company_id: Some(seller_co),
                    trading_partner_company_id: Some(buyer_co),
                    posting_level: "20_ic_elimination",
                    local_currency_id: group_currency_id,
                    local_amount: matched,
                    exchange_rate: Decimal::ONE,
                    group_amount: matched,
                    label: format!("IC Revenue Elimination (Co {seller_co} -> Co {buyer_co})"),
                });
                out_lines.push(OutLine {
                    fs_id: exp_fs,
                    company_id: Some(buyer_co),
                    trading_partner_company_id: Some(seller_co),
                    posting_level: "20_ic_elimination",
                    local_currency_id: group_currency_id,
                    local_amount: -matched,
                    exchange_rate: Decimal::ONE,
                    group_amount: -matched,
                    label: format!("IC Expense Elimination (Co {buyer_co} <- Co {seller_co})"),
                });
            }
            if !variance.is_zero() {
                let exp_rem = quantize_inc(exp_net - matched, group_inc)?;
                let rev_rem = quantize_inc(rev_net - matched, group_inc)?;
                if !exp_rem.is_zero() {
                    out_lines.push(OutLine {
                        fs_id: exp_fs,
                        company_id: Some(buyer_co),
                        trading_partner_company_id: Some(seller_co),
                        posting_level: "20_ic_elimination",
                        local_currency_id: group_currency_id,
                        local_amount: -exp_rem,
                        exchange_rate: Decimal::ONE,
                        group_amount: -exp_rem,
                        label: format!(
                            "IC Expense Variance Clearing (Co {buyer_co} <- Co {seller_co})"
                        ),
                    });
                    out_lines.push(OutLine {
                        fs_id: ic_var_fs_id,
                        company_id: Some(buyer_co),
                        trading_partner_company_id: Some(seller_co),
                        posting_level: "20_ic_elimination",
                        local_currency_id: group_currency_id,
                        local_amount: exp_rem,
                        exchange_rate: Decimal::ONE,
                        group_amount: exp_rem,
                        label: format!(
                            "IC Rev/Exp Reconciliation Variance (Co {buyer_co} <- Co {seller_co})"
                        ),
                    });
                }
                if !rev_rem.is_zero() {
                    out_lines.push(OutLine {
                        fs_id: rev_fs,
                        company_id: Some(seller_co),
                        trading_partner_company_id: Some(buyer_co),
                        posting_level: "20_ic_elimination",
                        local_currency_id: group_currency_id,
                        local_amount: rev_rem,
                        exchange_rate: Decimal::ONE,
                        group_amount: rev_rem,
                        label: format!(
                            "IC Revenue Variance Clearing (Co {seller_co} -> Co {buyer_co})"
                        ),
                    });
                    out_lines.push(OutLine {
                        fs_id: ic_var_fs_id,
                        company_id: Some(seller_co),
                        trading_partner_company_id: Some(buyer_co),
                        posting_level: "20_ic_elimination",
                        local_currency_id: group_currency_id,
                        local_amount: -rev_rem,
                        exchange_rate: Decimal::ONE,
                        group_amount: -rev_rem,
                        label: format!(
                            "IC Rev/Exp Reconciliation Variance (Co {seller_co} -> Co {buyer_co})"
                        ),
                    });
                }
            }
        }

        // 2c. Investments vs subsidiary share capital + goodwill, per subsidiary so that goodwill of
        // one entity never nets against a bargain purchase of another. Associates are left alone.
        notes.extend(rates.note());
        for (company, accounts) in &unit_capital_accounts {
            if accounts.len() > 1 {
                notes.push(format!(
                    "Counted as share capital of {}: {}. Map accounts with earlier profits to Retained Earnings & Reserves on the Entity Account Mappings tab of the group. Then execute the run again.",
                    company_name[company],
                    account_names(run.env(), tx, *company, accounts.iter().copied()).await?
                ));
            }
        }
        // The capital that the group's own investment stands for. A joint venture brings in no more
        // than the group's share of its capital.
        let own_capital = |unit: &UnitInfo| -> Result<Option<(i64, Decimal)>> {
            let Some(&(cap_fs, capital)) = unit_share_capital_group.get(&unit.company_id) else {
                return Ok(None);
            };
            let own = if unit.method == "proportional" {
                capital
            } else {
                quantize_inc(capital * unit.ownership_pct / Decimal::from(100), group_inc)?
            };
            Ok((own > Decimal::ZERO).then_some((cap_fs, own)))
        };
        // Per subsidiary: its capital item and amount, and the (holder, inv_fs_id, amount) against it.
        let mut eliminations = Vec::<(&UnitInfo, (i64, Decimal), Vec<(i64, i64, Decimal)>)>::new();
        let mut uninvested = Vec::<(&UnitInfo, (i64, Decimal))>::new();
        for unit in units.iter().filter(|u| !u.is_parent) {
            let Some(capital) = own_capital(unit)? else {
                continue;
            };
            // The parent comes first. Outside owners of a holder would share its investment.
            let held: Vec<_> = units
                .iter()
                .filter(|h| {
                    h.is_parent || (h.method == "full" && h.ownership_pct >= Decimal::from(100))
                })
                .filter_map(|h| {
                    investments
                        .get(&(unit.company_id, h.company_id))
                        .map(|&(fs, amount)| (h.company_id, fs, amount))
                })
                .collect();
            if held.iter().map(|(_, _, amount)| *amount).sum::<Decimal>() > Decimal::ZERO {
                eliminations.push((unit, capital, held));
            } else if !investments
                .iter()
                .any(|((sub, _), (_, amount))| *sub == unit.company_id && !amount.is_zero())
            {
                uninvested.push((unit, capital));
            }
        }
        if let Some(untagged) = parent_untagged.filter(|(_, _, amount)| *amount > Decimal::ZERO) {
            let full = uninvested.iter().any(|(u, _)| u.method == "full");
            let candidates: Vec<usize> = (0..uninvested.len())
                .filter(|i| !full || uninvested[*i].0.method == "full")
                .collect();
            match candidates.as_slice() {
                [] => notes.push(format!(
                    "An investment of {} ({}) has no partner and is not eliminated, which is right only for a company outside the group. Otherwise use the company that was bought as the partner of the investment entry and execute the run again.",
                    company_name[&untagged.0],
                    untagged.2.normalize()
                )),
                [only] => {
                    let (unit, capital) = uninvested.remove(*only);
                    eliminations.push((unit, capital, vec![untagged]));
                }
                _ => {
                    return Err(Error::user(
                        "Several subsidiaries have untagged Parent Investment balances; tag each Parent Investment journal line with the subsidiary's Trading Partner Company so Goodwill / Bargain Purchase is calculated per subsidiary.",
                    ));
                }
            }
        }
        for (unit, _) in &uninvested {
            notes.push(format!(
                "The share capital of {0} is not eliminated, because no investment in it was found. Select the Investment in Subsidiary Account on the unit of the company that holds {0}, and use {0} as the partner of the investment entry. Then execute the run again.",
                unit.company_name
            ));
        }
        for (&(held, holder), &(_, amount)) in &investments {
            if amount.is_zero()
                || consolidated_share[&held].is_zero()
                || eliminations.iter().any(|(unit, _, holders)| {
                    unit.company_id == held && holders.iter().any(|(h, _, _)| *h == holder)
                })
            {
                continue;
            }
            notes.push(format!(
                "The investment of {} in {} ({}) is not eliminated. Only investments of the parent entity and of subsidiaries that it owns completely are eliminated, against the share capital of the company. Post an adjustment for this one.",
                company_name[&holder],
                company_name[&held],
                amount.normalize()
            ));
        }
        for (unit, (cap_fs, own_capital), holders) in eliminations {
            let first_holder = holders[0].0;
            out_lines.push(OutLine {
                fs_id: cap_fs,
                company_id: Some(unit.company_id),
                trading_partner_company_id: Some(first_holder),
                posting_level: "20_ic_elimination",
                local_currency_id: group_currency_id,
                local_amount: own_capital,
                exchange_rate: Decimal::ONE,
                group_amount: own_capital,
                label: format!(
                    "Subsidiary Share Capital Elimination ({}, {}%)",
                    unit.company_name, unit.ownership_pct
                ),
            });
            let mut goodwill = -own_capital;
            for (holder, inv_fs, amount) in holders {
                goodwill += amount;
                if amount.is_zero() {
                    continue;
                }
                out_lines.push(OutLine {
                    fs_id: inv_fs,
                    company_id: Some(holder),
                    trading_partner_company_id: Some(unit.company_id),
                    posting_level: "20_ic_elimination",
                    local_currency_id: group_currency_id,
                    local_amount: -amount,
                    exchange_rate: Decimal::ONE,
                    group_amount: -amount,
                    label: format!(
                        "Investment in Subsidiary Elimination ({})",
                        unit.company_name
                    ),
                });
            }
            let goodwill = quantize_inc(goodwill, group_inc)?;
            if !goodwill.is_zero() {
                let (fs_id, label) = if goodwill > Decimal::ZERO {
                    (goodwill_fs_id, "Goodwill on Consolidation")
                } else {
                    (retained_fs_id, "Bargain Purchase / Consolidation Reserve")
                };
                out_lines.push(OutLine {
                    fs_id,
                    company_id: Some(first_holder),
                    trading_partner_company_id: Some(unit.company_id),
                    posting_level: "20_ic_elimination",
                    local_currency_id: group_currency_id,
                    local_amount: goodwill,
                    exchange_rate: Decimal::ONE,
                    group_amount: goodwill,
                    label: format!("{label} ({})", unit.company_name),
                });
            }
        }

        // =====================================================================
        // STAGE 3 (Posting Level 10): Posted Manual / Top-Side Adjustments
        // =====================================================================
        let adj_rows = tx
            .query(
                "SELECT a.name::text, l.consolidation_account_id::int8, l.company_id::int8, \
                        COALESCE(l.amount, 0), COALESCE(l.name, a.name)::text \
                 FROM account_consolidation_adjustment_line l \
                 JOIN account_consolidation_adjustment a ON a.id = l.adjustment_id \
                 WHERE a.run_id = $1 AND a.state = 'posted' \
                 ORDER BY a.id, l.id",
                &[&run_id],
            )
            .await?;
        for arow in adj_rows {
            let fs_id: i64 = arow.try_get(1).map_err(db)?;
            let co_id: Option<i64> = arow.try_get(2).map_err(db)?;
            let amt = quantize_inc(arow.try_get(3).map_err(db)?, group_inc)?;
            let lbl: String = arow.try_get(4).map_err(db)?;
            if amt.is_zero() {
                continue;
            }
            let fs = fs_by_id.get(&fs_id).ok_or_else(|| {
                Error::validation(format!(
                    "Manual adjustment references Group FS Item {fs_id} which does not belong to this group."
                ))
            })?;
            // Reflect entity-attributed top-side adjustments in the subsidiary's NCI base.
            if let Some(cid) = co_id {
                if matches!(fs.section.as_str(), "income" | "cogs" | "expense") {
                    *unit_translated_pnl.entry(cid).or_insert(Decimal::ZERO) += amt;
                } else if matches!(
                    fs.section.as_str(),
                    "equity_capital" | "equity_retained" | "equity_cta"
                ) {
                    *unit_equity_components
                        .entry(cid)
                        .or_default()
                        .entry(fs_id)
                        .or_insert(Decimal::ZERO) += amt;
                }
            }
            out_lines.push(OutLine {
                fs_id,
                company_id: co_id,
                trading_partner_company_id: None,
                posting_level: "10_manual_adjustment",
                local_currency_id: group_currency_id,
                local_amount: amt,
                exchange_rate: Decimal::ONE,
                group_amount: amt,
                label: format!("Adjustment: {lbl}"),
            });
        }

        // =====================================================================
        // STAGE 4 (Posting Level 30): Non-Controlling Interest (NCI) Carve-Out
        // =====================================================================
        let mut total_nci_profit = Decimal::ZERO;
        let mut total_nci_equity = Decimal::ZERO;

        for unit in &units {
            if unit.is_parent || unit.method != "full" || unit.ownership_pct >= Decimal::from(100) {
                continue;
            }
            // Subsidiary translated profit (credit-negative in accounting -> flip sign for profit)
            let sub_pnl_signed = unit_translated_pnl
                .get(&unit.company_id)
                .copied()
                .unwrap_or(Decimal::ZERO);
            let sub_profit = -sub_pnl_signed;
            let nci_profit_share =
                compute_nci_share_inc(sub_profit, unit.ownership_pct, group_inc)?;
            if !nci_profit_share.is_zero() {
                total_nci_profit += nci_profit_share;
                out_lines.push(OutLine {
                    fs_id: nci_pl_fs_id,
                    company_id: Some(unit.company_id),
                    trading_partner_company_id: None,
                    posting_level: "30_nci",
                    local_currency_id: group_currency_id,
                    local_amount: nci_profit_share,
                    exchange_rate: Decimal::ONE,
                    group_amount: nci_profit_share,
                    label: format!(
                        "NCI Profit Carve-Out ({}, {}% NCI)",
                        unit.company_name,
                        Decimal::from(100) - unit.ownership_pct
                    ),
                });
                out_lines.push(OutLine {
                    fs_id: nci_eq_fs_id,
                    company_id: Some(unit.company_id),
                    trading_partner_company_id: None,
                    posting_level: "30_nci",
                    local_currency_id: group_currency_id,
                    local_amount: -nci_profit_share,
                    exchange_rate: Decimal::ONE,
                    group_amount: -nci_profit_share,
                    label: format!("NCI Current-Year Profit to Equity ({})", unit.company_name),
                });
                total_nci_equity += nci_profit_share;
            }

            // Carve NCI proportionally from EACH equity component (Share Capital, Retained Earnings, CTA)
            // so Share Capital is never over-debited for Retained Earnings or CTA reserves.
            if let Some(comp_map) = unit_equity_components.get(&unit.company_id) {
                for (&eq_fs_id, &eq_signed) in comp_map {
                    let eq_credit = -eq_signed;
                    let comp_nci = compute_nci_share_inc(eq_credit, unit.ownership_pct, group_inc)?;
                    if comp_nci.is_zero() {
                        continue;
                    }
                    total_nci_equity += comp_nci;
                    let fs_code = fs_by_id
                        .get(&eq_fs_id)
                        .map(|f| f.code.as_str())
                        .unwrap_or("");
                    out_lines.push(OutLine {
                        fs_id: eq_fs_id,
                        company_id: Some(unit.company_id),
                        trading_partner_company_id: None,
                        posting_level: "30_nci",
                        local_currency_id: group_currency_id,
                        local_amount: comp_nci,
                        exchange_rate: Decimal::ONE,
                        group_amount: comp_nci,
                        label: format!(
                            "NCI Equity Reclassification ({}, FS {fs_code})",
                            unit.company_name
                        ),
                    });
                    out_lines.push(OutLine {
                        fs_id: nci_eq_fs_id,
                        company_id: Some(unit.company_id),
                        trading_partner_company_id: None,
                        posting_level: "30_nci",
                        local_currency_id: group_currency_id,
                        local_amount: -comp_nci,
                        exchange_rate: Decimal::ONE,
                        group_amount: -comp_nci,
                        label: format!(
                            "Non-Controlling Interest in Equity ({}, FS {fs_code}, {}% NCI)",
                            unit.company_name,
                            Decimal::from(100) - unit.ownership_pct
                        ),
                    });
                }
            }
        }

        // Persist all consolidation lines and compute KPI summaries.
        let mut vals_list = Vec::with_capacity(out_lines.len());
        let mut total_assets = Decimal::ZERO;
        let mut total_liab_eq_signed = Decimal::ZERO; // credit-negative -> flip sign
        let mut total_cta_signed = Decimal::ZERO;
        let mut total_pnl_signed = Decimal::ZERO;

        for ol in &out_lines {
            let fs = fs_by_id
                .get(&ol.fs_id)
                .ok_or_else(|| Error::invariant("Missing FS item"))?;
            match fs.section.as_str() {
                "asset_current" | "asset_non_current" | "goodwill" => {
                    total_assets += ol.group_amount;
                }
                "liability_current"
                | "liability_non_current"
                | "equity_capital"
                | "equity_retained"
                | "equity_cta"
                | "equity_nci" => {
                    total_liab_eq_signed += ol.group_amount;
                    if fs.section == "equity_cta" {
                        total_cta_signed += ol.group_amount;
                    }
                }
                "income" | "cogs" | "expense" | "nci_profit" => {
                    total_liab_eq_signed += ol.group_amount;
                    if fs.section != "nci_profit" {
                        total_pnl_signed += ol.group_amount;
                    }
                }
                other => {
                    return Err(Error::invariant(format!(
                        "Unsupported FS section '{other}' during consolidation total computation."
                    )));
                }
            }

            let mut v = RawVals::new();
            v.insert("run_id".into(), Cell::Id(run_id));
            v.insert("consolidation_account_id".into(), Cell::Id(ol.fs_id));
            if let Some(cid) = ol.company_id {
                v.insert("company_id".into(), Cell::Id(cid));
            }
            if let Some(tp) = ol.trading_partner_company_id {
                v.insert("trading_partner_company_id".into(), Cell::Id(tp));
            }
            v.insert("posting_level".into(), Cell::Str(ol.posting_level.into()));
            v.insert("local_currency_id".into(), Cell::Id(ol.local_currency_id));
            v.insert("local_amount".into(), Cell::Decimal(ol.local_amount));
            v.insert("exchange_rate".into(), Cell::Decimal(ol.exchange_rate));
            v.insert("group_amount".into(), Cell::Decimal(ol.group_amount));
            v.insert("label".into(), Cell::Str(ol.label.as_str().into()));
            vals_list.push(v);
        }

        if !vals_list.is_empty() {
            let sudo_env = strip_default_context(run.env()).sudo(true);
            sudo_env
                .records("account.consolidation.line")?
                .create(tx, vals_list)
                .await?;
        }
        tx.flush().await?;
        store_member_companies(tx, run_id, group_id, &included_branches).await?;
        if let Some(open) = open_ic_differences(tx, run_id, ic_tolerance).await? {
            notes.insert(
                0,
                format!("Intercompany differences exceed the tolerance: {open}"),
            );
        }
        let review_notes = (!notes.is_empty()).then(|| notes.join("\n"));

        let total_liabilities_equity = quantize_inc(-total_liab_eq_signed, group_inc)?;
        let total_assets = quantize_inc(total_assets, group_inc)?;
        let balance_check_diff = quantize_inc(total_assets - total_liabilities_equity, group_inc)?;
        let total_cta = quantize_inc(-total_cta_signed, group_inc)?;
        let group_net_profit = quantize_inc(-total_pnl_signed, group_inc)?;
        let total_nci_equity = quantize_inc(total_nci_equity, group_inc)?;
        let total_nci_profit = quantize_inc(total_nci_profit, group_inc)?;
        let uid = run.env().uid();

        let updated = tx
            .execute(
                "UPDATE account_consolidation_run \
                 SET state = 'executed', total_assets = $2, total_liabilities_equity = $3, \
                     balance_check_diff = $4, total_cta = $5, total_nci_equity = $6, \
                     total_nci_profit = $7, group_net_profit = $8, review_notes = $10, \
                     write_uid = $9, write_date = now() AT TIME ZONE 'UTC' \
                 WHERE id = $1 AND state <> 'locked'",
                &[
                    &run_id,
                    &total_assets,
                    &total_liabilities_equity,
                    &balance_check_diff,
                    &total_cta,
                    &total_nci_equity,
                    &total_nci_profit,
                    &group_net_profit,
                    &uid,
                    &review_notes,
                ],
            )
            .await?;
        if updated != 1 {
            return Err(Error::user(
                "Consolidation run was locked concurrently and cannot be re-executed.",
            ));
        }
        tx.invalidate_records(
            run.as_records(),
            Some(&[&["state", "line_ids"], &RUN_RESULTS[..]].concat()),
        )
        .await
    }

    /// Copies the posted adjustments of the last locked run before this one as drafts, so that they
    /// are reviewed and posted here. The profit and loss of an earlier period is part of retained
    /// earnings by now. Adjustments that this run already has from there are left out.
    #[method]
    #[rpc(effect = write)]
    pub async fn action_carry_adjustments(
        this: &RecordSet<AccountConsolidationRun>,
        tx: &mut Transaction,
    ) -> Result<()> {
        crate::require_feature(tx, crate::CONSOLIDATION_GROUP).await?;
        let run = this.ensure_one()?;
        run.as_records().check_access(tx, Operation::Write).await?;
        tx.flush().await?;
        let id = run.as_records().ids()[0];
        // The lock keeps a second click from copying the same adjustments.
        let rows = tx
            .query(
                "SELECT group_id::int8, state::text, date_from, date_to \
                 FROM account_consolidation_run WHERE id = $1 FOR UPDATE",
                &[&id],
            )
            .await?;
        let Some(row) = rows.first() else {
            return Err(Error::missing("Consolidation run does not exist."));
        };
        let group_id: i64 = row.try_get(0).map_err(db)?;
        let state: String = row.try_get(1).map_err(db)?;
        let date_from: Date = row.try_get(2).map_err(db)?;
        let date_to: Date = row.try_get(3).map_err(db)?;
        ensure_group_company_access(tx, run.env(), group_id).await?;
        if state == "locked" {
            return Err(Error::user(
                "Cannot add consolidation adjustments to a locked run.",
            ));
        }
        // An earlier run that began before this period and ends in it mixes both periods.
        let rows = tx
            .query(
                "SELECT id::int8, name::text, date_to < $3 FROM account_consolidation_run \
                 WHERE group_id = $1 AND state = 'locked' AND id <> $2 AND date_to <= $4 \
                   AND (date_to < $3 OR date_from >= $3) \
                 ORDER BY date_to DESC, date_from, id DESC LIMIT 1",
                &[&group_id, &id, &date_from, &date_to],
            )
            .await?;
        let Some(row) = rows.first() else {
            return Err(Error::user(
                "This group has no locked run before this one. Lock the run of the earlier period first; its adjustments can then be carried forward.",
            ));
        };
        let source: i64 = row.try_get(0).map_err(db)?;
        let source_name: String = row.try_get(1).map_err(db)?;
        let earlier: bool = row.try_get(2).map_err(db)?;
        // its figures are copied, so the caller has to be able to read it
        run.env()
            .records("account.consolidation.run")?
            .browse([source])?
            .check_access(tx, Operation::Read)
            .await?;
        let rows = tx
            .query(
                "SELECT id::int8 FROM account_consolidation_account \
                 WHERE group_id = $1 AND section = 'equity_retained' \
                 ORDER BY sequence, code, id LIMIT 1",
                &[&group_id],
            )
            .await?;
        let retained: i64 = rows
            .first()
            .ok_or_else(|| Error::validation("Group FS Chart requires an equity_retained item."))?
            .try_get(0)
            .map_err(db)?;
        let rows = tx
            .query(
                "SELECT a.id::int8, a.name::text, a.memo::text, \
                        x.item::int8, x.company_id::int8, x.name::text, x.amount \
                 FROM account_consolidation_adjustment a \
                 JOIN LATERAL ( \
                     SELECT CASE WHEN $3 AND f.section IN ('income', 'cogs', 'expense', 'nci_profit') \
                                 THEN $4::int8 ELSE f.id END AS item, \
                            l.company_id, string_agg(DISTINCT l.name, ', ') AS name, \
                            SUM(l.amount) AS amount \
                     FROM account_consolidation_adjustment_line l \
                     JOIN account_consolidation_account f ON f.id = l.consolidation_account_id \
                     WHERE l.adjustment_id = a.id \
                     GROUP BY 1, 2 HAVING SUM(l.amount) <> 0 \
                 ) x ON TRUE \
                 WHERE a.run_id = $1 AND a.state = 'posted' AND NOT EXISTS ( \
                     SELECT 1 FROM account_consolidation_adjustment c \
                     WHERE c.run_id = $2 AND c.carried_from_id = a.id) \
                 ORDER BY a.id, x.item, x.company_id",
                &[&source, &id, &earlier, &retained],
            )
            .await?;
        let mut copies = BTreeMap::<i64, (RawVals, Vec<Command>)>::new();
        for row in rows {
            let adjustment: i64 = row.try_get(0).map_err(db)?;
            if let Entry::Vacant(entry) = copies.entry(adjustment) {
                let name: String = row.try_get(1).map_err(db)?;
                let memo: Option<String> = row.try_get(2).map_err(db)?;
                let mut copy = RawVals::new()
                    .set_cell("name", Cell::Str(name.into()))
                    .set_cell("run_id", Cell::Id(id))
                    .set_cell("date", Cell::Date(date_to))
                    .set_cell("carried_from_id", Cell::Id(adjustment));
                if let Some(memo) = memo {
                    copy.insert("memo".into(), Cell::Str(memo.into()));
                }
                entry.insert((copy, Vec::new()));
            }
            let company: Option<i64> = row.try_get(4).map_err(db)?;
            let name: Option<String> = row.try_get(5).map_err(db)?;
            let line = RawVals::new()
                .set_cell(
                    "consolidation_account_id",
                    Cell::Id(row.try_get(3).map_err(db)?),
                )
                .set_cell("company_id", company.map_or(Cell::Null, Cell::Id))
                .set_cell(
                    "name",
                    name.map_or(Cell::Null, |name| Cell::Str(name.into())),
                )
                .set_cell("amount", Cell::Decimal(row.try_get(6).map_err(db)?));
            if let Some((_, lines)) = copies.get_mut(&adjustment) {
                lines.push(Command::create(line));
            }
        }
        if copies.is_empty() {
            return Err(Error::user(format!(
                "{source_name} has no posted adjustments left to carry forward to this run."
            )));
        }
        let copies: Vec<RawVals> = copies
            .into_values()
            .map(|(copy, lines)| copy.set_commands("line_ids", lines))
            .collect();
        strip_default_context(run.env())
            .records("account.consolidation.adjustment")?
            .create(tx, copies)
            .await?;
        tx.invalidate_records(run.as_records(), Some(&["adjustment_ids"]))
            .await
    }

    /// Locks an executed consolidation run after verifying exact double-entry balance (`diff == 0.00`).
    #[method]
    #[rpc(effect = write)]
    pub async fn action_lock_run(
        this: &RecordSet<AccountConsolidationRun>,
        tx: &mut Transaction,
    ) -> Result<()> {
        crate::require_feature(tx, crate::CONSOLIDATION_GROUP).await?;
        let run = this.ensure_one()?;
        run.as_records().check_access(tx, Operation::Write).await?;
        tx.flush().await?;
        let id = run.as_records().ids()[0];
        let rows = tx
            .query(
                "SELECT r.group_id::int8, r.state::text, COALESCE(r.balance_check_diff, 0), \
                        COALESCE(g.ic_tolerance, 0) \
                 FROM account_consolidation_run r \
                 JOIN account_consolidation_group g ON g.id = r.group_id \
                 WHERE r.id = $1 FOR UPDATE OF r",
                &[&id],
            )
            .await?;
        let Some(row) = rows.first() else {
            return Err(Error::missing("Consolidation run does not exist."));
        };
        let group_id: i64 = row.try_get(0).map_err(db)?;
        let state: String = row.try_get(1).map_err(db)?;
        let diff: Decimal = row.try_get(2).map_err(db)?;
        ensure_group_company_access(tx, run.env(), group_id).await?;
        if state != "executed" {
            return Err(Error::user(
                "Execute the consolidation run before locking it.",
            ));
        }
        if !diff.is_zero() {
            return Err(Error::user(format!(
                "Cannot lock consolidation run: Consolidated Balance Sheet is out of balance by {diff}."
            )));
        }
        let tolerance: Decimal = row.try_get(3).map_err(db)?;
        if let Some(open) = open_ic_differences(tx, id, tolerance).await? {
            return Err(Error::user(format!(
                "Cannot lock consolidation run: intercompany differences exceed the tolerance of {}: {open}",
                tolerance.normalize()
            )));
        }
        let uid = run.env().uid();
        let updated = tx
            .execute(
                "UPDATE account_consolidation_run \
                 SET state = 'locked', write_uid = $2, write_date = now() AT TIME ZONE 'UTC' \
                 WHERE id = $1 AND state = 'executed'",
                &[&id, &uid],
            )
            .await?;
        if updated != 1 {
            return Err(Error::user(
                "Consolidation run state changed concurrently; reload and retry.",
            ));
        }
        tx.invalidate_records(run.as_records(), Some(&["state"]))
            .await
    }
}

/// `account.consolidation.adjustment`: top-side manual consolidation journal entry (e.g.
/// unrealized profit in inventory elimination, PPA amortization).
#[model(
    name = "account.consolidation.adjustment",
    inherit = [crate::feature_gates::AccountingFeatureMixin],
    description = "Consolidation Top-Side Adjustment",
    order = "date desc, id desc"
)]
pub struct AccountConsolidationAdjustment {
    /// Adjustment title.
    #[field(char, required = true, string = "Reference")]
    pub name: Option<Arc<str>>,
    /// Consolidation run.
    #[field(
        many2one,
        comodel = "account.consolidation.run",
        required = true,
        ondelete = "cascade",
        index = true,
        string = "Consolidation Run"
    )]
    pub run_id: Option<RecId>,
    /// Group currency.
    #[field(
        many2one,
        comodel = "res.currency",
        related = "run_id.currency_id",
        store = true,
        string = "Currency"
    )]
    pub currency_id: Option<RecId>,
    /// Adjustment date.
    #[field(date, required = true, string = "Date")]
    pub date: Option<Date>,
    /// Memo / audit note.
    #[field(text, string = "Memo")]
    pub memo: Option<Arc<str>>,
    /// State (`draft` -> `posted`).
    #[field(
        selection,
        selection = [("draft", "Draft"), ("posted", "Posted")],
        required = true,
        readonly = true,
        copy = false,
        default = "draft",
        string = "Status"
    )]
    pub state: Option<Arc<str>>,
    /// The adjustment of an earlier run that this one repeats.
    #[field(
        many2one,
        comodel = "account.consolidation.adjustment",
        readonly = true,
        copy = false,
        ondelete = "set null",
        index = "btree_not_null",
        string = "Carried Forward From"
    )]
    pub carried_from_id: Option<RecId>,
    /// Balanced adjustment lines.
    #[field(
        one2many,
        comodel = "account.consolidation.adjustment.line",
        inverse_name = "adjustment_id",
        string = "Adjustment Lines"
    )]
    pub line_ids: Vec<RecId>,
}

#[methods(AccountConsolidationAdjustment, addon = "account")]
impl AccountConsolidationAdjustment {
    #[method(override)]
    async fn default_get(
        this: &RecordSet<AccountConsolidationAdjustment>,
        tx: &mut Transaction,
        names: Vec<String>,
        sup: Super,
    ) -> Result<erp_sdk::ValueMap> {
        let mut values: erp_sdk::ValueMap =
            sup.call(tx, this.as_records(), (names.clone(),)).await?;
        if names.iter().any(|n| n == "date") && !values.contains_key("date") {
            let today = resolve_default_today(tx, this.env()).await?;
            values.insert("date".to_owned(), Value::Date(today));
        }
        Ok(values)
    }

    #[method(override)]
    async fn create(
        this: &RecordSet<AccountConsolidationAdjustment>,
        tx: &mut Transaction,
        vals_list: Vec<RawVals>,
        sup: Super,
    ) -> Result<Records> {
        if !this.env().su() {
            let mut run_ids = BTreeSet::new();
            for vals in &vals_list {
                if let Some(Cell::Str(st)) = vals.get("state")
                    && st.as_ref() != "draft"
                {
                    return Err(Error::validation(
                        "Consolidation adjustments must start in Draft status.",
                    ));
                }
                if let Some(Cell::Id(rid)) = vals.get("run_id") {
                    run_ids.insert(*rid);
                }
            }
            if !run_ids.is_empty() {
                let ids: Vec<i64> = run_ids.into_iter().collect();
                let rows = tx
                    .query(
                        "SELECT group_id::int8, state::text FROM account_consolidation_run WHERE id = ANY($1::int8[])",
                        &[&ids],
                    )
                    .await?;
                for r in rows {
                    let gid: i64 = r.try_get(0).map_err(db)?;
                    let st: String = r.try_get(1).map_err(db)?;
                    ensure_group_company_access(tx, this.env(), gid).await?;
                    if st == "locked" {
                        return Err(Error::user(
                            "Cannot add consolidation adjustments to a locked run.",
                        ));
                    }
                }
            }
        }
        sup.call(tx, this.as_records(), (vals_list,)).await
    }

    #[method(override)]
    async fn write(
        this: &RecordSet<AccountConsolidationAdjustment>,
        tx: &mut Transaction,
        vals: RawVals,
        sup: Super,
    ) -> Result<()> {
        if !this.env().su() {
            if vals.contains("state") {
                return Err(Error::validation(
                    "Consolidation adjustment status must be changed through the Post action.",
                ));
            }
            let ids: Vec<i64> = this.as_records().ids().to_vec();
            if !ids.is_empty() {
                tx.flush().await?;
                let target = match vals.get("run_id") {
                    Some(Cell::Id(run)) => Some(*run),
                    _ => None,
                };
                let rows = tx
                    .query(
                        "SELECT a.state::text, r.group_id::int8, r.state::text, \
                                COALESCE(t.state::text, ''), COALESCE(t.group_id <> r.group_id, false) \
                         FROM account_consolidation_adjustment a \
                         JOIN account_consolidation_run r ON r.id = a.run_id \
                         LEFT JOIN account_consolidation_run t ON t.id = $2 \
                         WHERE a.id = ANY($1::int8[])",
                        &[&ids, &target],
                    )
                    .await?;
                for r in rows {
                    let ast: String = r.try_get(0).map_err(db)?;
                    let gid: i64 = r.try_get(1).map_err(db)?;
                    let rst: String = r.try_get(2).map_err(db)?;
                    ensure_group_company_access(tx, this.env(), gid).await?;
                    if r.try_get(4).map_err(db)? {
                        return Err(Error::user(
                            "An adjustment can only move to another run of the same consolidation group.",
                        ));
                    }
                    if r.try_get::<_, String>(3).map_err(db)? == "locked" {
                        return Err(Error::user(
                            "Cannot add consolidation adjustments to a locked run.",
                        ));
                    }
                    if ast != "draft" {
                        return Err(Error::user(
                            "A posted consolidation adjustment cannot be modified.",
                        ));
                    }
                    if rst == "locked" {
                        return Err(Error::user(
                            "Cannot modify adjustments belonging to a locked consolidation run.",
                        ));
                    }
                }
            }
        }
        let (): () = sup.call(tx, this.as_records(), (vals,)).await?;
        hold_line_companies(tx, &[], &this.as_records().ids()).await
    }

    #[method(override)]
    async fn unlink(
        this: &RecordSet<AccountConsolidationAdjustment>,
        tx: &mut Transaction,
        sup: Super,
    ) -> Result<()> {
        if !this.env().su() {
            let ids: Vec<i64> = this.as_records().ids().to_vec();
            if !ids.is_empty() {
                tx.flush().await?;
                let rows = tx
                    .query(
                        "SELECT a.state::text, r.group_id::int8, r.state::text \
                         FROM account_consolidation_adjustment a \
                         JOIN account_consolidation_run r ON r.id = a.run_id \
                         WHERE a.id = ANY($1::int8[])",
                        &[&ids],
                    )
                    .await?;
                for r in rows {
                    let ast: String = r.try_get(0).map_err(db)?;
                    let gid: i64 = r.try_get(1).map_err(db)?;
                    let rst: String = r.try_get(2).map_err(db)?;
                    ensure_group_company_access(tx, this.env(), gid).await?;
                    if ast != "draft" {
                        return Err(Error::user(
                            "A posted consolidation adjustment cannot be deleted.",
                        ));
                    }
                    if rst == "locked" {
                        return Err(Error::user(
                            "Cannot delete adjustments belonging to a locked consolidation run.",
                        ));
                    }
                }
            }
        }
        sup.call(tx, this.as_records(), ()).await
    }

    /// Validates exact debit == credit balance (`sum(amount) == 0.00`) and posts the adjustment.
    #[method]
    #[rpc(effect = write)]
    pub async fn action_post_adjustment(
        this: &RecordSet<AccountConsolidationAdjustment>,
        tx: &mut Transaction,
    ) -> Result<()> {
        crate::require_feature(tx, crate::CONSOLIDATION_GROUP).await?;
        let adj = this.ensure_one()?;
        adj.as_records().check_access(tx, Operation::Write).await?;
        tx.flush().await?;
        let aid = adj.as_records().ids()[0];

        // Lock adjustment and parent run FOR UPDATE.
        let arows = tx
            .query(
                "SELECT a.state::text, a.run_id::int8, r.group_id::int8, r.state::text, r.currency_id::int8 \
                 FROM account_consolidation_adjustment a \
                 JOIN account_consolidation_run r ON r.id = a.run_id \
                 WHERE a.id = $1 FOR UPDATE OF a, r",
                &[&aid],
            )
            .await?;
        let Some(arow) = arows.first() else {
            return Err(Error::missing("Consolidation adjustment does not exist."));
        };
        let state: String = arow.try_get(0).map_err(db)?;
        let run_id: i64 = arow.try_get(1).map_err(db)?;
        let group_id: i64 = arow.try_get(2).map_err(db)?;
        let run_state: String = arow.try_get(3).map_err(db)?;
        let currency_id: i64 = arow.try_get(4).map_err(db)?;
        ensure_group_company_access(tx, adj.env(), group_id).await?;
        if run_state == "locked" {
            return Err(Error::user(
                "Cannot post a consolidation adjustment on a locked run.",
            ));
        }
        if state != "draft" {
            return Err(Error::user(
                "This consolidation adjustment is already posted.",
            ));
        }

        let cur_rec = RecId::from_real(currency_id)
            .ok_or_else(|| Error::invariant("Invalid group currency id."))?;
        let rtable = RoundingTable::load(adj.env(), tx, &[cur_rec]).await?;
        let inc = rtable.get(cur_rec)?.increment();

        let rows = tx
            .query(
                "SELECT count(*)::int8, COALESCE(SUM(amount), 0) \
                 FROM account_consolidation_adjustment_line WHERE adjustment_id = $1",
                &[&aid],
            )
            .await?;
        let row = rows
            .first()
            .ok_or_else(|| Error::invariant("Missing aggregation row for adjustment lines."))?;
        let count: i64 = row.try_get(0).map_err(db)?;
        let net: Decimal = row.try_get(1).map_err(db)?;
        if count < 2 {
            return Err(Error::user(
                "A consolidation adjustment requires at least two balancing lines.",
            ));
        }
        if !quantize_inc(net, inc)?.is_zero() {
            return Err(Error::user(format!(
                "Consolidation adjustment is unbalanced by {net} (debit positive, credit negative must sum to 0)."
            )));
        }
        let uid = adj.env().uid();
        let updated = tx
            .execute(
                "UPDATE account_consolidation_adjustment \
                 SET state = 'posted', write_uid = $2, write_date = now() AT TIME ZONE 'UTC' \
                 WHERE id = $1 AND state = 'draft'",
                &[&aid, &uid],
            )
            .await?;
        if updated != 1 {
            return Err(Error::user(
                "Consolidation adjustment state changed concurrently; reload and retry.",
            ));
        }
        tx.invalidate_records(adj.as_records(), Some(&["state"]))
            .await?;
        reopen_runs(tx, adj.env(), &[run_id], &[]).await
    }
}

/// `account.consolidation.adjustment.line`: one line of a top-side consolidation adjustment.
#[model(
    name = "account.consolidation.adjustment.line",
    inherit = [crate::feature_gates::AccountingFeatureMixin],
    description = "Consolidation Adjustment Line",
    order = "id",
    company_access = unrestricted(reason = "Access row consolidation_adjustment_line_scope limits lines to adjustments that the user may read.")
)]
pub struct AccountConsolidationAdjustmentLine {
    /// Parent adjustment.
    #[field(
        many2one,
        comodel = "account.consolidation.adjustment",
        required = true,
        ondelete = "cascade",
        index = true,
        string = "Adjustment"
    )]
    pub adjustment_id: Option<RecId>,
    /// Group currency.
    #[field(
        many2one,
        comodel = "res.currency",
        related = "adjustment_id.currency_id",
        store = true,
        string = "Currency"
    )]
    pub currency_id: Option<RecId>,
    /// Target Group FS Item.
    #[field(
        many2one,
        comodel = "account.consolidation.account",
        required = true,
        ondelete = "restrict",
        string = "Group FS Item"
    )]
    pub consolidation_account_id: Option<RecId>,
    /// Optional member entity attributed.
    #[field(
        many2one,
        comodel = "res.company",
        ondelete = "set null",
        string = "Entity"
    )]
    pub company_id: Option<RecId>,
    /// Line description.
    #[field(char, string = "Description")]
    pub name: Option<Arc<str>>,
    /// Signed amount in Group Currency (debit positive, credit negative).
    #[field(monetary, currency_field = "currency_id", string = "Signed Amount")]
    pub amount: Decimal,
}

#[methods(AccountConsolidationAdjustmentLine, addon = "account")]
impl AccountConsolidationAdjustmentLine {
    #[constrains("adjustment_id", "consolidation_account_id")]
    async fn _check_line_group(
        this: &RecordSet<AccountConsolidationAdjustmentLine>,
        tx: &mut Transaction,
    ) -> Result<()> {
        tx.flush().await?;
        let ids: Vec<i64> = this.as_records().ids().to_vec();
        if ids.is_empty() {
            return Ok(());
        }
        let bad = tx
            .query(
                "SELECT l.id::int8 \
                 FROM account_consolidation_adjustment_line l \
                 JOIN account_consolidation_adjustment a ON a.id = l.adjustment_id \
                 JOIN account_consolidation_run r ON r.id = a.run_id \
                 JOIN account_consolidation_account fs ON fs.id = l.consolidation_account_id \
                 WHERE l.id = ANY($1::int8[]) AND fs.group_id <> r.group_id \
                 LIMIT 1",
                &[&ids],
            )
            .await?;
        if !bad.is_empty() {
            return Err(Error::validation(
                "Adjustment line Group FS Item must belong to the run's Consolidation Group.",
            ));
        }
        Ok(())
    }

    #[method(override)]
    async fn create(
        this: &RecordSet<AccountConsolidationAdjustmentLine>,
        tx: &mut Transaction,
        vals_list: Vec<RawVals>,
        sup: Super,
    ) -> Result<Records> {
        if !this.env().su() {
            let mut adj_ids = BTreeSet::new();
            for vals in &vals_list {
                if let Some(Cell::Id(aid)) = vals.get("adjustment_id") {
                    adj_ids.insert(*aid);
                }
            }
            if !adj_ids.is_empty() {
                let ids: Vec<i64> = adj_ids.into_iter().collect();
                let rows = tx
                    .query(
                        "SELECT a.state::text, r.group_id::int8, r.state::text \
                         FROM account_consolidation_adjustment a \
                         JOIN account_consolidation_run r ON r.id = a.run_id \
                         WHERE a.id = ANY($1::int8[])",
                        &[&ids],
                    )
                    .await?;
                for r in rows {
                    let ast: String = r.try_get(0).map_err(db)?;
                    let gid: i64 = r.try_get(1).map_err(db)?;
                    let rst: String = r.try_get(2).map_err(db)?;
                    ensure_group_company_access(tx, this.env(), gid).await?;
                    if ast != "draft" || rst == "locked" {
                        return Err(Error::user(
                            "Cannot add lines to a posted adjustment or locked consolidation run.",
                        ));
                    }
                }
            }
        }
        let lines: Records = sup.call(tx, this.as_records(), (vals_list,)).await?;
        hold_line_companies(tx, &lines.ids(), &[]).await?;
        Ok(lines)
    }

    #[method(override)]
    async fn write(
        this: &RecordSet<AccountConsolidationAdjustmentLine>,
        tx: &mut Transaction,
        vals: RawVals,
        sup: Super,
    ) -> Result<()> {
        if !this.env().su() {
            let ids: Vec<i64> = this.as_records().ids().to_vec();
            if !ids.is_empty() {
                tx.flush().await?;
                let rows = tx
                    .query(
                        "SELECT a.state::text, r.group_id::int8, r.state::text, a.id::int8 \
                         FROM account_consolidation_adjustment_line l \
                         JOIN account_consolidation_adjustment a ON a.id = l.adjustment_id \
                         JOIN account_consolidation_run r ON r.id = a.run_id \
                         WHERE l.id = ANY($1::int8[])",
                        &[&ids],
                    )
                    .await?;
                for r in rows {
                    let ast: String = r.try_get(0).map_err(db)?;
                    let gid: i64 = r.try_get(1).map_err(db)?;
                    let rst: String = r.try_get(2).map_err(db)?;
                    ensure_group_company_access(tx, this.env(), gid).await?;
                    if let Some(Cell::Id(target)) = vals.get("adjustment_id")
                        && *target != r.try_get::<_, i64>(3).map_err(db)?
                    {
                        return Err(Error::user(
                            "A line cannot move to another adjustment. Delete it and add it there.",
                        ));
                    }
                    if ast != "draft" || rst == "locked" {
                        return Err(Error::user(
                            "Cannot edit lines of a posted adjustment or locked consolidation run.",
                        ));
                    }
                }
            }
        }
        let (): () = sup.call(tx, this.as_records(), (vals,)).await?;
        hold_line_companies(tx, &this.as_records().ids(), &[]).await
    }

    #[method(override)]
    async fn unlink(
        this: &RecordSet<AccountConsolidationAdjustmentLine>,
        tx: &mut Transaction,
        sup: Super,
    ) -> Result<()> {
        if !this.env().su() {
            let ids: Vec<i64> = this.as_records().ids().to_vec();
            if !ids.is_empty() {
                tx.flush().await?;
                let rows = tx
                    .query(
                        "SELECT a.state::text, r.group_id::int8, r.state::text \
                         FROM account_consolidation_adjustment_line l \
                         JOIN account_consolidation_adjustment a ON a.id = l.adjustment_id \
                         JOIN account_consolidation_run r ON r.id = a.run_id \
                         WHERE l.id = ANY($1::int8[])",
                        &[&ids],
                    )
                    .await?;
                for r in rows {
                    let ast: String = r.try_get(0).map_err(db)?;
                    let gid: i64 = r.try_get(1).map_err(db)?;
                    let rst: String = r.try_get(2).map_err(db)?;
                    ensure_group_company_access(tx, this.env(), gid).await?;
                    if ast != "draft" || rst == "locked" {
                        return Err(Error::user(
                            "Cannot delete lines of a posted adjustment or locked consolidation run.",
                        ));
                    }
                }
            }
        }
        sup.call(tx, this.as_records(), ()).await
    }
}

/// `account.consolidation.line`: one persisted line of a Consolidation Run tagged by Posting Level
/// (`00_translated`, `10_manual_adjustment`, `20_ic_elimination`, `30_nci`).
#[model(
    name = "account.consolidation.line",
    inherit = [crate::feature_gates::AccountingFeatureMixin],
    description = "Consolidation Ledger Line",
    order = "consolidation_account_id, posting_level, id",
    company_access = unrestricted(reason = "Access row consolidation_line_scope limits lines to runs that the user may read."),
    indexes = [
        ("_run_level", "(run_id, posting_level)"),
        ("_run_account", "(run_id, consolidation_account_id)"),
    ]
)]
pub struct AccountConsolidationLine {
    /// Parent consolidation run.
    #[field(
        many2one,
        comodel = "account.consolidation.run",
        required = true,
        ondelete = "cascade",
        index = true,
        string = "Consolidation Run"
    )]
    pub run_id: Option<RecId>,
    /// Consolidation group.
    #[field(
        many2one,
        comodel = "account.consolidation.group",
        related = "run_id.group_id",
        store = true,
        string = "Group"
    )]
    pub group_id: Option<RecId>,
    /// Group currency.
    #[field(
        many2one,
        comodel = "res.currency",
        related = "run_id.currency_id",
        store = true,
        string = "Group Currency"
    )]
    pub currency_id: Option<RecId>,
    /// Group FS Item.
    #[field(
        many2one,
        comodel = "account.consolidation.account",
        required = true,
        ondelete = "restrict",
        index = true,
        string = "Group FS Item"
    )]
    pub consolidation_account_id: Option<RecId>,
    /// Source legal entity.
    #[field(
        many2one,
        comodel = "res.company",
        ondelete = "set null",
        string = "Entity"
    )]
    pub company_id: Option<RecId>,
    /// Counterpart Trading Partner company (when intercompany).
    #[field(
        many2one,
        comodel = "res.company",
        ondelete = "set null",
        string = "Trading Partner"
    )]
    pub trading_partner_company_id: Option<RecId>,
    /// Consolidation posting level.
    #[field(
        selection,
        selection = [
            ("00_translated", "PL 00 — Translated Entity Data"),
            ("10_manual_adjustment", "PL 10 — Manual Top-Side Adjustment"),
            ("20_ic_elimination", "PL 20 — Intercompany Elimination"),
            ("30_nci", "PL 30 — Non-Controlling Interest (NCI)"),
        ],
        required = true,
        index = true,
        string = "Posting Level"
    )]
    pub posting_level: Option<Arc<str>>,
    /// Source local currency.
    #[field(
        many2one,
        comodel = "res.currency",
        ondelete = "restrict",
        string = "Local Currency"
    )]
    pub local_currency_id: Option<RecId>,
    /// Local currency balance before translation.
    #[field(
        monetary,
        currency_field = "local_currency_id",
        string = "Local Amount"
    )]
    pub local_amount: Decimal,
    /// Effective FX rate applied (`group / local`).
    #[field(float, digits = (16, 6), default = 1, string = "FX Rate")]
    pub exchange_rate: Decimal,
    /// Signed amount in Group Currency (debit positive, credit negative).
    #[field(monetary, currency_field = "currency_id", string = "Group Amount")]
    pub group_amount: Decimal,
    /// Audit label.
    #[field(char, string = "Label")]
    pub label: Option<Arc<str>>,
}

#[methods(AccountConsolidationLine, addon = "account")]
impl AccountConsolidationLine {
    #[method(override)]
    async fn create(
        this: &RecordSet<AccountConsolidationLine>,
        tx: &mut Transaction,
        vals_list: Vec<RawVals>,
        sup: Super,
    ) -> Result<Records> {
        if !this.env().su() {
            return Err(Error::access(
                "Consolidation ledger lines are generated by executing a Consolidation Run and cannot be created manually.",
            ));
        }
        sup.call(tx, this.as_records(), (vals_list,)).await
    }

    #[method(override)]
    async fn write(
        this: &RecordSet<AccountConsolidationLine>,
        tx: &mut Transaction,
        vals: RawVals,
        sup: Super,
    ) -> Result<()> {
        if !this.env().su() {
            return Err(Error::access(
                "Consolidation ledger lines are read-only outputs of a Consolidation Run.",
            ));
        }
        sup.call(tx, this.as_records(), (vals,)).await
    }

    #[method(override)]
    async fn unlink(
        this: &RecordSet<AccountConsolidationLine>,
        tx: &mut Transaction,
        sup: Super,
    ) -> Result<()> {
        if !this.env().su() {
            return Err(Error::access(
                "Consolidation ledger lines cannot be deleted manually; re-execute or delete the draft run.",
            ));
        }
        sup.call(tx, this.as_records(), ()).await
    }
}

#[cfg(test)]
mod tests {
    use super::{compute_cta_plug, compute_nci_share, pair_ic_balances};
    use erp_sdk::Decimal;
    use std::str::FromStr;

    #[test]
    fn multi_rate_translation_cta_restores_exact_balance_sheet_identity() {
        // Subsidiary IDR balances translated to USD:
        // Assets at Closing (1/15000): Cash 150,000,000 IDR => +10,000.00 USD
        // Share Capital at Historical (1/14000): -100,000,000 IDR => -7,142.86 USD
        // Net Profit at Average (1/14500): -50,000,000 IDR => -3,448.28 USD
        let assets = Decimal::from_str("10000.00").unwrap();
        let equity_cap = Decimal::from_str("-7142.86").unwrap();
        let pnl = Decimal::from_str("-3448.28").unwrap();
        let cta = compute_cta_plug(assets + equity_cap + pnl);
        assert_eq!(cta, Decimal::from_str("591.14").unwrap());
        assert_eq!(assets + equity_cap + pnl + cta, Decimal::ZERO);
    }

    #[test]
    fn nci_carves_out_exact_20_percent_on_80_percent_subsidiary() {
        let sub_profit = Decimal::from_str("5000.00").unwrap();
        let nci = compute_nci_share(sub_profit, Decimal::from_str("80.00").unwrap());
        assert_eq!(nci, Decimal::from_str("1000.00").unwrap());
        assert_eq!(sub_profit - nci, Decimal::from_str("4000.00").unwrap());
    }

    #[test]
    fn ic_pairing_eliminates_matched_and_isolates_fx_variance() {
        let (matched, variance) = pair_ic_balances(
            Decimal::from_str("1025.00").unwrap(),
            Decimal::from_str("1000.00").unwrap(),
        );
        assert_eq!(matched, Decimal::from_str("1000.00").unwrap());
        assert_eq!(variance, Decimal::from_str("25.00").unwrap());
    }
}
