// SPDX-License-Identifier: MIT OR Apache-2.0
//! Consolidation Execution Monitor (`account.consolidation.run`), Top-Side Group Adjustments
//! (`account.consolidation.adjustment`), and Posting-Level Lines (`account.consolidation.line`):
//! 4-stage Multi-Rate Translation + CTA, IC Eliminations, Manual Adjustments, and NCI Carve-Out.

use std::collections::{BTreeMap, BTreeSet};

use erp_addon_base::money::{CURRENCY_ROUNDING_MODE, RateBook, RoundingTable};
use erp_sdk::money::{Increment, RateDateRule};
use erp_sdk::prelude::*;
use erp_sdk::{ErrorKind, Operation};

use super::acquisition;
use super::historical;
use super::{
    AccountConsolidationGroup, db, default_fs_code_for_account_type, ensure_group_company_access,
    strip_default_context,
};

fn quantize_inc(value: Decimal, inc: &Increment) -> Result<Decimal> {
    Ok(inc.quantize(value, CURRENCY_ROUNDING_MODE)?)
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

/// What the actions of a run fill in. Nobody else may, and a copy starts without them: the
/// figures would lose the companies they belong to.
const RUN_RESULTS: [&str; 16] = [
    "state",
    "historical_method",
    "compared_run_id",
    "compared_method",
    "rate_warnings",
    "member_company_ids",
    "members_to_confirm",
    "total_assets",
    "total_liabilities_equity",
    "balance_check_diff",
    "total_cta",
    "total_nci_equity",
    "total_nci_profit",
    "group_net_profit",
    "line_ids",
    "acquisition_ids",
];

/// Whether `vals` sets `name`, as a value or as commands on its records.
fn given(vals: &RawVals, name: &str) -> bool {
    vals.contains(name) || vals.commands(name).is_some()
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
    /// How historical balances of foreign companies were translated. The earlier method remains
    /// for the runs that used it and for a comparison.
    #[field(
        selection,
        selection = [
            ("entry", "Rate of each entry"),
            ("period_end", "One rate at the period end (earlier method)"),
        ],
        required = true,
        readonly = true,
        copy = false,
        default = "entry",
        string = "Historical Rates"
    )]
    pub historical_method: Option<Arc<str>>,
    /// What the last execution decided and an accountant has to check: spot rates that stood in
    /// for missing historical rates, and acquisitions with a difference.
    #[field(text, readonly = true, copy = false, string = "Warnings")]
    pub rate_warnings: Option<Arc<str>>,
    /// The run this one repeats with another method.
    #[field(
        many2one,
        comodel = "account.consolidation.run",
        ondelete = "cascade",
        readonly = true,
        copy = false,
        index = "btree_not_null",
        string = "Compared Run"
    )]
    pub compared_run_id: Option<RecId>,
    /// What this run does differently from the compared one.
    #[field(
        selection,
        selection = [
            ("period_end", "Earlier method"),
            ("founded", "Without acquisition dates"),
        ],
        readonly = true,
        copy = false,
        string = "Comparison"
    )]
    pub compared_method: Option<Arc<str>>,
    /// Companies whose figures the run holds, stored when it is executed. Reading it needs access
    /// to all of them and to every company now in the group.
    #[field(
        many2many,
        comodel = "res.company",
        relation = "account_consolidation_run_company_rel",
        column1 = "run_id",
        column2 = "company_id",
        copy = false,
        string = "Companies"
    )]
    pub member_company_ids: Vec<RecId>,
    /// The run is from before its companies were stored: an accounting administrator checks them.
    #[field(
        boolean,
        default = false,
        readonly = true,
        copy = false,
        string = "Companies to Confirm"
    )]
    pub members_to_confirm: bool,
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
    /// How the equity of each bought company was eliminated.
    #[field(
        one2many,
        comodel = "account.consolidation.acquisition",
        inverse_name = "run_id",
        readonly = true,
        string = "Acquisitions"
    )]
    pub acquisition_ids: Vec<RecId>,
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
            crate::moves::refuse_context_defaults(this.env(), &RUN_RESULTS)?;
            for vals in &vals_list {
                if let Some(Cell::Str(st)) = vals.get("state")
                    && st.as_ref() != "draft"
                {
                    return Err(Error::validation(
                        "Consolidation runs must start in Draft status.",
                    ));
                }
                if RUN_RESULTS[1..].iter().any(|name| given(vals, name)) {
                    return Err(Error::validation(
                        "The results of a consolidation run are set by its actions.",
                    ));
                }
                if let Some(Cell::Id(gid)) = vals.get("group_id") {
                    ensure_group_company_access(tx, this.env(), *gid).await?;
                }
            }
        }
        let created: Records = sup.call(tx, this.as_records(), (vals_list,)).await?;
        if !this.env().su() {
            // the group can also come from the context
            tx.flush().await?;
            for row in tx
                .query(
                    "SELECT DISTINCT group_id::int8 FROM account_consolidation_run \
                     WHERE id = ANY($1::int8[])",
                    &[&created.ids()],
                )
                .await?
            {
                ensure_group_company_access(tx, this.env(), row.try_get(0).map_err(db)?).await?;
            }
        }
        Ok(created)
    }

    #[method(override)]
    async fn write(
        this: &RecordSet<AccountConsolidationRun>,
        tx: &mut Transaction,
        vals: RawVals,
        sup: Super,
    ) -> Result<()> {
        if !this.env().su() {
            if vals.contains("state") {
                return Err(Error::validation(
                    "Consolidation run status must be changed through Execute or Lock actions.",
                ));
            }
            if RUN_RESULTS
                .iter()
                .any(|name| *name != "member_company_ids" && given(&vals, name))
            {
                return Err(Error::validation(
                    "The results of a consolidation run are set by its actions.",
                ));
            }
            if given(&vals, "member_company_ids") {
                if vals.len() != 1 {
                    return Err(Error::user(
                        "Save the companies of the run before any other change.",
                    ));
                }
                let runs = this.as_records();
                tx.flush().await?;
                super::members::check_confirmation(tx, runs).await?;
                let vals = vals.set_cell("members_to_confirm", Cell::Bool(false));
                let (): () = sup.call(tx, runs, (vals,)).await?;
                return super::members::check_named(tx, runs).await;
            }
            let ids: Vec<i64> = this.as_records().ids().to_vec();
            if !ids.is_empty() {
                tx.flush().await?;
                let rows = tx
                    .query(
                        "SELECT id::int8, group_id::int8, state::text, \
                                compared_run_id IS NOT NULL \
                         FROM account_consolidation_run WHERE id = ANY($1::int8[])",
                        &[&ids],
                    )
                    .await?;
                let mut gids = BTreeSet::new();
                for r in rows {
                    if r.try_get(3).map_err(db)?
                        && ["group_id", "date_from", "date_to"]
                            .iter()
                            .any(|name| vals.contains(name))
                    {
                        return Err(Error::user(
                            "The scope of a comparison is the one of the run it repeats.",
                        ));
                    }
                    let gid: i64 = r.try_get(1).map_err(db)?;
                    let st: String = r.try_get(2).map_err(db)?;
                    gids.insert(gid);
                    if st == "locked" {
                        return Err(Error::user(
                            "A locked consolidation run cannot be modified.",
                        ));
                    }
                }
                if let Some(Cell::Id(new_gid)) = vals.get("group_id") {
                    gids.insert(*new_gid);
                }
                for gid in gids {
                    ensure_group_company_access(tx, this.env(), gid).await?;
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

        // A comparison follows the scope of the run it repeats and is executed after it, so both
        // hold the same books and adjustments.
        // The source is locked first, as when it is compared.
        tx.query(
            "SELECT s.id FROM account_consolidation_run s WHERE s.id = ( \
                 SELECT compared_run_id FROM account_consolidation_run WHERE id = $1) FOR UPDATE",
            &[&run_id],
        )
        .await?;
        let source = tx
            .query(
                "UPDATE account_consolidation_run r SET group_id = s.group_id, \
                        date_from = s.date_from, date_to = s.date_to \
                 FROM account_consolidation_run s \
                 WHERE r.id = $1 AND s.id = r.compared_run_id \
                 RETURNING s.id::int8, s.state::text",
                &[&run_id],
            )
            .await?;
        if let Some(row) = source.first() {
            if row.try_get::<_, String>(1).map_err(db)? != "executed" {
                return Err(Error::user(
                    "Execute the run this one repeats, then compare it again before locking it.",
                ));
            }
            let source: i64 = row.try_get(0).map_err(db)?;
            tx.invalidate_records(run.as_records(), None).await?;
            Box::pin(run.as_records().browse([source])?.call::<(), ()>(
                tx,
                "action_execute_run",
                (),
            ))
            .await?;
        }

        // Lock run row FOR UPDATE to serialize concurrent executions / locks.
        let lock_rows = tx
            .query(
                "SELECT state::text, group_id::int8, date_from, date_to, \
                        compared_run_id::int8, \
                        COALESCE(compared_method, 'period_end') = 'founded' \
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
        let compared: Option<i64> = lock_row.try_get(4).map_err(db)?;
        // before each entry had its own rate there were no acquisition dates either
        let per_entry = compared.is_none() || lock_row.try_get(5).map_err(db)?;
        let with_acquisitions = compared.is_none();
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
            /// The first day of a company the group bought.
            bought: Option<Date>,
        }
        let unit_rows = tx
            .query(
                "SELECT u.company_id::int8, c.name::text, c.currency_id::int8, \
                        COALESCE(u.is_parent, false), u.consolidation_method::text, \
                        u.ownership_pct, u.investment_account_id::int8, u.acquisition_date, \
                        COALESCE(u.acquisition_kind, 'purchase') = 'common_control' \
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
        let mut units: Vec<UnitInfo> = Vec::with_capacity(unit_rows.len());
        let mut bought = historical::Bought::default();
        let mut purposes = BTreeMap::new();
        // the companies the group buys after the period, with the day
        let mut outside = BTreeMap::<i64, (String, Date)>::new();
        let mut group_company_ids = BTreeSet::new();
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
            let company_name: String = urow.try_get(1).map_err(db)?;
            let mut acquired: Option<Date> = urow.try_get(7).map_err(db)?;
            if let Some(day) = acquired {
                if !with_acquisitions {
                    purposes.insert(cid, historical::Purpose::Comparison);
                    acquired = None;
                } else if day > date_to {
                    // not in the group yet: the others deal with it as with a third party
                    purposes.insert(cid, historical::Purpose::Outside);
                    outside.insert(cid, (company_name, day));
                    continue;
                } else if urow.try_get(8).map_err(db)? {
                    return Err(Error::user(format!(
                        "{company_name} was bought under common control. The accounts for the \
                         difference between the price and the book value are not decided yet, so \
                         this group cannot be consolidated from {day} on."
                    )));
                } else {
                    purposes.insert(cid, historical::Purpose::Acquisition(day));
                    bought.companies.push(cid);
                    bought.days.push(day);
                }
            }
            group_company_ids.insert(cid);
            units.push(UnitInfo {
                company_id: cid,
                company_name,
                local_currency_id: urow.try_get(2).map_err(db)?,
                is_parent: urow.try_get(3).map_err(db)?,
                method,
                ownership_pct: urow.try_get(5).map_err(db)?,
                investment_account_id: urow.try_get(6).map_err(db)?,
                bought: acquired,
            });
        }
        if units.is_empty() {
            return Err(Error::user(format!(
                "Every company of the group was bought after {date_to}."
            )));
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
        tx.execute(
            "DELETE FROM account_consolidation_acquisition WHERE run_id = $1",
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
            detail: Option<String>,
        }
        let mut out_lines: Vec<OutLine> = Vec::new();

        // Per-unit accumulators for Stage 2 (Investment vs Equity) and Stage 4 (NCI).
        let mut unit_translated_pnl = BTreeMap::<i64, Decimal>::new(); // signed: credit negative => profit is -sum
        let mut unit_equity_components = BTreeMap::<i64, BTreeMap<i64, Decimal>>::new(); // company_id -> (eq_fs_id -> signed sum)
        // the equity of each bought company on the day before, by group item
        let mut acquired_equity = BTreeMap::<i64, BTreeMap<i64, Decimal>>::new();
        // share capital that came from its own reserves since then, by group item
        let mut capitalised_equity = BTreeMap::<i64, BTreeMap<i64, Decimal>>::new();
        let mut unit_share_capital_group = BTreeMap::<i64, (i64, Decimal)>::new(); // (fs_id, credit magnitude > 0)
        // Parent investments keyed by optional subsidiary company_id -> (inv_fs_id, amount)
        let mut parent_inv_by_sub = BTreeMap::<i64, (i64, Decimal)>::new();
        let mut parent_inv_untagged = Decimal::ZERO;
        let mut parent_investment_fs_id: Option<i64> = None;
        let mut parent_company_id: Option<i64> = None;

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

        // Load RateBooks once for closing, average, historical, and spot fallback.
        // Propagate real errors loudly; only tolerate Missing rate type when fallback_to_spot is enabled.
        let spot_book = RateBook::load(
            run.env(),
            tx,
            rate_co_rec,
            date_to,
            RateDateRule::OnOrBefore,
            &currency_vec,
        )
        .await?;
        let load_typed_opt = |res: Result<RateBook>| -> Result<Option<RateBook>> {
            match res {
                Ok(book) => Ok(Some(book)),
                Err(err) if fallback_to_spot && err.kind() == ErrorKind::Missing => Ok(None),
                Err(err) => Err(err),
            }
        };
        let closing_book = load_typed_opt(
            RateBook::load_typed(
                run.env(),
                tx,
                rate_co_rec,
                date_to,
                &closing_code,
                &currency_vec,
            )
            .await,
        )?;
        let average_book = load_typed_opt(
            RateBook::load_typed(
                run.env(),
                tx,
                rate_co_rec,
                date_to,
                &average_code,
                &currency_vec,
            )
            .await,
        )?;
        let historical_book = load_typed_opt(
            RateBook::load_typed(
                run.env(),
                tx,
                rate_co_rec,
                date_to,
                &historical_code,
                &currency_vec,
            )
            .await,
        )?;

        let translate_amount = |local_cur_id: i64,
                                amount: Decimal,
                                rate_method: &str|
         -> Result<(Decimal, Decimal)> {
            if local_cur_id == group_currency_id || amount.is_zero() {
                return Ok((quantize_inc(amount, group_inc)?, Decimal::ONE));
            }
            let from_cur = real_id(local_cur_id)?;
            let typed_book = match rate_method {
                "closing" => closing_book.as_ref(),
                "average" => average_book.as_ref(),
                "historical" => historical_book.as_ref(),
                "computed_cta" => {
                    return Err(Error::validation(
                        "Cannot directly translate a local GL balance using rate method 'computed_cta'.",
                    ));
                }
                other => {
                    return Err(Error::validation(format!(
                        "Unsupported translation rate method '{other}'."
                    )));
                }
            };
            let snap = if let Some(book) = typed_book {
                match book.snapshot(from_cur, group_cur_rec) {
                    Ok(s) => s,
                    Err(e)
                        if fallback_to_spot
                            && matches!(e.kind(), ErrorKind::Missing | ErrorKind::UserError) =>
                    {
                        spot_book.snapshot(from_cur, group_cur_rec)?
                    }
                    Err(e) => return Err(e),
                }
            } else if fallback_to_spot {
                spot_book.snapshot(from_cur, group_cur_rec)?
            } else {
                return Err(Error::user(format!(
                    "Missing '{rate_method}' currency rate for conversion on {date_to}."
                )));
            };
            let exact = snap.convert_exact(amount)?;
            let converted = exact.quantize(group_inc, CURRENCY_ROUNDING_MODE)?;
            let rate_inc = Increment::new(Decimal::new(1, 6))?;
            let unit_rate = snap
                .convert_exact(Decimal::ONE)?
                .quantize(&rate_inc, CURRENCY_ROUNDING_MODE)?;
            Ok((converted, unit_rate))
        };

        let fixed = if per_entry {
            historical::fixed_amounts(tx, group_id, date_from, date_to, &purposes).await?
        } else {
            BTreeMap::new()
        };
        let mut fixed_open: BTreeSet<(i64, Option<i64>)> = fixed.keys().copied().collect();
        fixed_open.retain(|(company, _)| {
            !matches!(purposes.get(company), Some(historical::Purpose::Comparison))
        });
        let mut rate_warnings = BTreeSet::new();
        let mut acquisition_rates = BTreeMap::<i64, RateBook>::new();

        // =====================================================================
        // STAGE 1 (Posting Level 00): Local Extraction, Multi-Rate Translation & CTA
        // =====================================================================
        for unit in &units {
            if unit.is_parent {
                parent_company_id = Some(unit.company_id);
            }
            if unit.method == "equity" {
                // Equity method associates do not consolidate line-by-line (handled via manual or investment).
                continue;
            }
            let scale_factor = if unit.method == "proportional" {
                unit.ownership_pct / Decimal::from(100)
            } else {
                Decimal::ONE
            };
            let local_inc = rounding_table
                .get(real_id(unit.local_currency_id)?)?
                .increment();
            // the result of a bought company from before the acquisition is part of its equity
            let unit_from = unit.bought.map_or(date_from, |day| day.max(date_from));

            // Read posted journal item balances for this unit:
            // - Exclude journal groups (e.g. tax-only/excluded journals) via j.journal_group_id IS NULL
            // - Use LATERAL LIMIT 1 on res_company.partner_id to prevent duplicate-row fan-out
            // - Balance sheet accounts (include_initial_balance = true): cumulative <= date_to
            // - P&L accounts (include_initial_balance = false): period [date_from, date_to]
            // - Prior-year P&L (date < date_from) rolls into Retained Earnings!
            let rows = tx
                .query(
                    &format!(
                        "SELECT l.account_id::int8, a.account_type::text, \
                                COALESCE(a.include_initial_balance, true), tp.company, \
                                SUM(CASE WHEN COALESCE(a.include_initial_balance, true) THEN l.balance \
                                         WHEN l.date >= $4 THEN l.balance ELSE 0 END), \
                                SUM(CASE WHEN NOT COALESCE(a.include_initial_balance, true) AND l.date < $4 \
                                         THEN l.balance ELSE 0 END) \
                         {} AND l.date <= $5 \
                         GROUP BY l.account_id, a.account_type, a.include_initial_balance, tp.company",
                        historical::SCOPE
                    ),
                    &[
                        &unit.company_id,
                        &bought.companies,
                        &bought.days,
                        &unit_from,
                        &date_to,
                    ],
                )
                .await?;

            let mut unit_translated_sum = Decimal::ZERO;
            let mut prior_retained_local = Decimal::ZERO;

            // Choose the Group FS Item of every balance first: the historical ones of a foreign
            // company are read again by entry date.
            struct Balance {
                account: i64,
                raw_tp: Option<i64>,
                tp_co: Option<i64>,
                fs_id: i64,
                local: Decimal,
            }
            let mut balances = Vec::with_capacity(rows.len());
            for row in rows {
                let acc_id: i64 = row.try_get(0).map_err(db)?;
                let atype: String = row.try_get(1).map_err(db)?;
                let _is_bs: bool = row.try_get(2).map_err(db)?;
                let raw_tp: Option<i64> = row.try_get(3).map_err(db)?;
                let main_local: Decimal = row.try_get(4).map_err(db)?;
                let prior_pl_local: Decimal = row.try_get(5).map_err(db)?;

                prior_retained_local += prior_pl_local;

                // Resolve Trading Partner only when it is another company inside this consolidation group.
                let tp_co =
                    raw_tp.filter(|tp| *tp != unit.company_id && group_company_ids.contains(tp));

                // Determine Group FS Item. Respect explicit IC/investment mappings; auto-route
                // standard third-party AR/AP/Rev/Exp accounts when tagged with an intercompany TP.
                let explicit_id = explicit_map.get(&(unit.company_id, acc_id)).copied();
                let base_fs_id = if Some(acc_id) == unit.investment_account_id {
                    fs_by_role
                        .get("investment_in_sub")
                        .copied()
                        .or_else(|| fs_by_code.get("1550").copied())
                } else if let Some(eid) = explicit_id {
                    Some(eid)
                } else {
                    let def_code = default_fs_code_for_account_type(&atype)?;
                    fs_by_code.get(def_code).copied()
                };
                let mut fs_id = base_fs_id.ok_or_else(|| {
                    Error::validation(format!(
                        "No Group FS Item mapping found for account {acc_id} (type '{atype}') in company '{}'.",
                        unit.company_name
                    ))
                })?;

                let explicit_has_role = explicit_id
                    .and_then(|id| fs_by_id.get(&id))
                    .is_some_and(|item| item.ic_role != "none");

                if tp_co.is_some()
                    && !explicit_has_role
                    && Some(acc_id) != unit.investment_account_id
                {
                    if atype == "asset_receivable"
                        && let Some(id) = ic_ar_fs_id
                    {
                        fs_id = id;
                    } else if atype == "liability_payable"
                        && let Some(id) = ic_ap_fs_id
                    {
                        fs_id = id;
                    } else if matches!(atype.as_str(), "income" | "income_other")
                        && let Some(id) = ic_rev_fs_id
                    {
                        fs_id = id;
                    } else if matches!(
                        atype.as_str(),
                        "expense" | "expense_direct_cost" | "expense_other"
                    ) && let Some(id) = ic_exp_fs_id
                    {
                        fs_id = id;
                    }
                }

                balances.push(Balance {
                    account: acc_id,
                    raw_tp,
                    tp_co,
                    fs_id,
                    local: main_local,
                });
            }

            let by_entry = per_entry && unit.local_currency_id != group_currency_id;
            let is_historical = |fs_id: i64| {
                fs_by_id
                    .get(&fs_id)
                    .is_some_and(|item| item.rate_method == "historical")
            };
            let scope = historical::Scope {
                env: run.env(),
                rates_of: rate_co_rec,
                company: unit.company_id,
                company_name: &unit.company_name,
                local: real_id(unit.local_currency_id)?,
                group: group_cur_rec,
                share: scale_factor,
                local_increment: local_inc,
                group_increment: group_inc,
            };
            let mut dated = BTreeMap::new();
            let mut earlier = None;
            let is_equity = |fs_id: i64| {
                fs_by_id.get(&fs_id).is_some_and(|item| {
                    matches!(
                        item.section.as_str(),
                        "equity_capital" | "equity_retained" | "equity_cta"
                    )
                })
            };
            if by_entry || unit.bought.is_some() {
                let holders: BTreeSet<historical::Holder> = balances
                    .iter()
                    .filter(|balance| {
                        (by_entry && is_historical(balance.fs_id))
                            || (unit.bought.is_some() && is_equity(balance.fs_id))
                    })
                    .map(|balance| (balance.account, balance.raw_tp))
                    .collect();
                let mut read =
                    historical::read(tx, unit.company_id, &bought, &holders, (unit_from, date_to))
                        .await?;
                let (amounts, results) = if let Some(day) = unit.bought {
                    historical::refuse_closing(
                        tx,
                        unit.company_id,
                        &unit.company_name,
                        day,
                        (date_from, date_to),
                    )
                    .await?;
                    let accounts_of = |wanted: &dyn Fn(i64) -> bool| -> Vec<i64> {
                        balances
                            .iter()
                            .filter(|balance| wanted(balance.fs_id))
                            .map(|balance| balance.account)
                            .collect::<BTreeSet<_>>()
                            .into_iter()
                            .collect()
                    };
                    let equity_accounts = accounts_of(&is_equity);
                    let capital_accounts = accounts_of(&|fs_id| {
                        fs_by_id
                            .get(&fs_id)
                            .is_some_and(|item| item.section == "equity_capital")
                    });
                    let rates = if by_entry {
                        // one rate at that day, so the translation difference starts at zero
                        if let Some(item) = balances
                            .iter()
                            .filter(|balance| is_equity(balance.fs_id))
                            .find(|balance| !is_historical(balance.fs_id))
                            .and_then(|balance| fs_by_id.get(&balance.fs_id))
                        {
                            return Err(Error::user(format!(
                                "{} was bought by the group, so its equity needs historical \
                                 rates. Set them on the group item {}.",
                                unit.company_name, item.code
                            )));
                        }
                        Some(
                            historical::rates_on(
                                tx,
                                &scope,
                                day,
                                (&historical_code, fallback_to_spot),
                                &mut rate_warnings,
                            )
                            .await?,
                        )
                    } else {
                        None
                    };
                    let last = crate::fiscal::calendar::previous_day(day);
                    let found = acquisition::equity(
                        &scope,
                        &mut read,
                        last,
                        rates.as_ref(),
                        &fixed,
                        |holder| equity_accounts.contains(&holder.0),
                    )?;
                    for account in found.entered {
                        fixed_open.remove(&(unit.company_id, account));
                    }
                    let of_unit = acquired_equity.entry(unit.company_id).or_default();
                    for balance in &balances {
                        if is_equity(balance.fs_id)
                            && let Some(part) =
                                found.accounts.get(&(balance.account, balance.raw_tp))
                        {
                            *of_unit.entry(balance.fs_id).or_insert(Decimal::ZERO) += part.amount;
                        }
                    }
                    if let Some(part) = found.results {
                        *of_unit.entry(retained_fs_id).or_insert(Decimal::ZERO) += part.amount;
                    }
                    let capitalised = historical::capitalised(
                        tx,
                        unit.company_id,
                        &bought,
                        (&capital_accounts, &equity_accounts),
                        (day, date_to),
                    )
                    .await?;
                    if !capitalised.is_empty() {
                        let values = if by_entry {
                            historical::by_entry(
                                tx,
                                &scope,
                                &capitalised,
                                &BTreeMap::new(),
                                (&historical_code, fallback_to_spot),
                                &mut rate_warnings,
                            )
                            .await?
                            .into_iter()
                            .map(|(holder, value)| (holder, value.group))
                            .collect::<BTreeMap<_, _>>()
                        } else {
                            capitalised
                                .into_iter()
                                .map(|(holder, entries)| {
                                    let sum: Decimal = entries.iter().map(|(_, v)| *v).sum();
                                    Ok((holder, quantize_inc(sum, group_inc)?))
                                })
                                .collect::<Result<_>>()?
                        };
                        let of_unit = capitalised_equity.entry(unit.company_id).or_default();
                        for balance in &balances {
                            if let Some(amount) = values.get(&(balance.account, balance.raw_tp)) {
                                *of_unit.entry(balance.fs_id).or_insert(Decimal::ZERO) += *amount;
                            }
                        }
                    }
                    if let Some(rates) = rates {
                        acquisition_rates.insert(unit.company_id, rates);
                    }
                    (found.accounts, found.results)
                } else {
                    let found = historical::holders_of_fixed(
                        unit.company_id,
                        &unit.company_name,
                        &read.accounts,
                        &fixed,
                    )?;
                    for (account, _) in found.keys() {
                        fixed_open.remove(&(unit.company_id, Some(*account)));
                    }
                    (found, fixed.get(&(unit.company_id, None)).copied())
                };
                if by_entry {
                    dated = historical::by_entry(
                        tx,
                        &scope,
                        &read.accounts,
                        &amounts,
                        (&historical_code, fallback_to_spot),
                        &mut rate_warnings,
                    )
                    .await?;
                }
                if by_entry && !read.earlier.is_empty() {
                    let (value, fixed_used) = historical::earlier_results(
                        tx,
                        &scope,
                        &read.earlier,
                        results,
                        &average_code,
                        unit_from,
                    )
                    .await?;
                    if fixed_used {
                        fixed_open.remove(&(unit.company_id, None));
                    }
                    earlier = Some(value);
                }
            }

            for balance in balances {
                let (tp_co, fs_id) = (balance.tp_co, balance.fs_id);
                let fs_item = fs_by_id
                    .get(&fs_id)
                    .ok_or_else(|| Error::invariant("Missing Group FS item in map"))?;
                let (scaled_local, grp_amt, eff_rate, detail) = if by_entry && is_historical(fs_id)
                {
                    // entries can cancel out in the local currency and not in the group's
                    match dated.get(&(balance.account, balance.raw_tp)) {
                        Some(value) => {
                            (value.local, value.group, value.rate(), Some(value.detail()))
                        }
                        None => continue,
                    }
                } else {
                    if balance.local.is_zero() {
                        continue;
                    }
                    let local = quantize_inc(balance.local * scale_factor, local_inc)?;
                    let (group, rate) =
                        translate_amount(unit.local_currency_id, local, &fs_item.rate_method)?;
                    (local, group, rate, None)
                };

                unit_translated_sum += grp_amt;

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
                }
                if fs_item.ic_role == "investment_in_sub" && unit.is_parent {
                    parent_investment_fs_id = Some(fs_id);
                    if let Some(tp) = tp_co {
                        let e = parent_inv_by_sub
                            .entry(tp)
                            .or_insert((fs_id, Decimal::ZERO));
                        e.1 += grp_amt;
                    } else if !balance.raw_tp.is_some_and(|tp| {
                        // paid for a company that is not in the group yet: it stays an asset
                        outside.contains_key(&tp)
                    }) {
                        parent_inv_untagged += grp_amt;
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
                    local_amount: scaled_local,
                    exchange_rate: eff_rate,
                    group_amount: grp_amt,
                    label: format!("{} ({})", unit.company_name, fs_item.code),
                    detail,
                });
            }

            // Prior-year P&L rolls into Retained Earnings, each year at its own average rate.
            let prior = match earlier {
                Some(value) => Some((value.local, value.group, value.rate(), Some(value.detail()))),
                None if !by_entry && !prior_retained_local.is_zero() => {
                    let local = quantize_inc(prior_retained_local * scale_factor, local_inc)?;
                    let (group, rate) =
                        translate_amount(unit.local_currency_id, local, "historical")?;
                    Some((local, group, rate, None))
                }
                None => None,
            };
            if let Some((scaled_prior, grp_amt, eff_rate, detail)) = prior {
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
                    detail,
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
                        detail: None,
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
                        detail: None,
                    });
                } else {
                    return Err(Error::invariant(format!(
                        "Same-currency unit '{}' translated trial balance is out of balance by {}.",
                        unit.company_name, unit_translated_sum
                    )));
                }
            }
        }

        if let Some((company, _)) = fixed_open.first() {
            let name = units
                .iter()
                .find(|unit| unit.company_id == *company)
                .map_or("A company outside the group", |unit| {
                    unit.company_name.as_str()
                });
            return Err(Error::user(format!(
                "{name} has a fixed group amount that applies to nothing. It needs entries on an \
                 account with historical rates, or results of earlier years, in a company with \
                 another currency than the group or with an acquisition date."
            )));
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
            if variance.abs() > ic_tolerance {
                return Err(Error::user(format!(
                    "Intercompany AR/AP variance between company {creditor_co} and company {debtor_co} ({variance}) exceeds IC Variance Tolerance ({ic_tolerance})."
                )));
            }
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
                    detail: None,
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
                    detail: None,
                });
            }
            if !variance.is_zero() {
                // Eliminate remaining within-tolerance IC balance to explicit IC Elimination Variance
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
                        detail: None,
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
                        detail: None,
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
                        detail: None,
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
                        detail: None,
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
            if variance.abs() > ic_tolerance {
                return Err(Error::user(format!(
                    "Intercompany Revenue/Expense variance between seller company {seller_co} and buyer company {buyer_co} ({variance}) exceeds IC Variance Tolerance ({ic_tolerance})."
                )));
            }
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
                    detail: None,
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
                    detail: None,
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
                        detail: None,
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
                        detail: None,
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
                        detail: None,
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
                        detail: None,
                    });
                }
            }
        }

        // 2c. Parent Investment in Subsidiary vs Subsidiary Equity Elimination + Goodwill
        // Eliminate per subsidiary so Goodwill of one entity never nets against Bargain Purchase of another
        // and Equity-method associates are never wiped out.
        // A company the group founded has only its share capital eliminated.
        let founded_capital = |unit: &UnitInfo| -> Result<Option<(i64, Decimal)>> {
            let Some(&(cap_fs, cap_mag)) = unit_share_capital_group.get(&unit.company_id) else {
                return Ok(None);
            };
            let portion =
                quantize_inc(cap_mag * unit.ownership_pct / Decimal::from(100), group_inc)?;
            Ok((cap_mag > Decimal::ZERO && portion > Decimal::ZERO).then_some((cap_fs, portion)))
        };
        let full_subs: Vec<&UnitInfo> = units
            .iter()
            .filter(|u| !u.is_parent && u.method == "full")
            .collect();
        // the investment in each subsidiary: its group item and amount
        let mut investments: Vec<(&UnitInfo, i64, Decimal)> = Vec::new();
        for unit in &full_subs {
            if let Some(&(inv_fs, amount)) = parent_inv_by_sub.get(&unit.company_id)
                && amount > Decimal::ZERO
                && (unit.bought.is_some() || founded_capital(unit)?.is_some())
            {
                investments.push((unit, inv_fs, amount));
            }
        }
        if parent_inv_untagged > Decimal::ZERO
            && let Some(inv_fs) = parent_investment_fs_id
        {
            let remaining_subs: Vec<&UnitInfo> = full_subs
                .iter()
                .copied()
                .filter(|u| {
                    !investments
                        .iter()
                        .any(|(known, ..)| known.company_id == u.company_id)
                        && (u.bought.is_some()
                            || unit_share_capital_group
                                .get(&u.company_id)
                                .is_some_and(|(_, m)| *m > Decimal::ZERO))
                })
                .collect();
            match remaining_subs[..] {
                [] => {}
                [unit] => {
                    if unit.bought.is_some() || founded_capital(unit)?.is_some() {
                        investments.push((unit, inv_fs, parent_inv_untagged));
                    }
                }
                _ => {
                    return Err(Error::user(
                        "Multiple full-consolidated subsidiaries have untagged Parent Investment balances; tag each Parent Investment journal line with the subsidiary's Trading Partner Company so Goodwill / Bargain Purchase is calculated per subsidiary.",
                    ));
                }
            }
        }
        if let Some((unit, day)) = full_subs
            .iter()
            .filter_map(|unit| unit.bought.map(|day| (unit, day)))
            .find(|(unit, _)| {
                !investments
                    .iter()
                    .any(|(known, ..)| known.company_id == unit.company_id)
            })
        {
            return Err(Error::user(format!(
                "{} was bought on {day}, but the parent has no investment in it. Post the \
                 investment on the account of the parent's unit, with the company as trading \
                 partner.",
                unit.company_name
            )));
        }
        let fixed_goodwill = if bought.companies.is_empty() {
            BTreeMap::new()
        } else {
            acquisition::locked_goodwill(tx, group_id).await?
        };
        let mut acquisitions = Vec::new();
        for (unit, inv_fs, investment) in investments {
            let name = &unit.company_name;
            // the eliminated part of each equity item, as a debit
            let mut portions = Vec::new();
            let mut later_capital = Decimal::ZERO;
            let of_unit = acquired_equity.get(&unit.company_id);
            if unit.bought.is_some() {
                let share = |amount: Decimal| {
                    quantize_inc(-amount * unit.ownership_pct / Decimal::from(100), group_inc)
                };
                for (&fs_id, &amount) in of_unit.into_iter().flatten() {
                    portions.push((
                        fs_id,
                        share(amount)?,
                        format!(
                            "Equity at Acquisition Elimination ({name}, {}%)",
                            unit.ownership_pct
                        ),
                    ));
                }
                for (&fs_id, &amount) in unit_equity_components
                    .get(&unit.company_id)
                    .into_iter()
                    .flatten()
                    .filter(|(fs_id, _)| {
                        fs_by_id
                            .get(fs_id)
                            .is_some_and(|item| item.section == "equity_capital")
                    })
                {
                    let part = |items: Option<&BTreeMap<i64, Decimal>>| {
                        items
                            .and_then(|items| items.get(&fs_id))
                            .copied()
                            .unwrap_or(Decimal::ZERO)
                    };
                    // reserves turned into share capital are no price paid: they stay reserves
                    let capitalised = part(capitalised_equity.get(&unit.company_id));
                    let moved = share(capitalised)?;
                    let label = format!("Capitalised Reserves ({name}, {}%)", unit.ownership_pct);
                    portions.push((fs_id, moved, label.clone()));
                    portions.push((retained_fs_id, -moved, label));
                    let later = amount - part(of_unit) - capitalised;
                    later_capital -= later;
                    portions.push((
                        fs_id,
                        share(later)?,
                        format!(
                            "Subsidiary Share Capital Elimination ({name}, {}%)",
                            unit.ownership_pct
                        ),
                    ));
                }
            } else if let Some((fs_id, portion)) = founded_capital(unit)? {
                portions.push((
                    fs_id,
                    portion,
                    format!(
                        "Subsidiary Share Capital Elimination ({name}, {}%)",
                        unit.ownership_pct
                    ),
                ));
            }
            let mut eliminate = |fs_id: i64, of_parent: bool, amount: Decimal, label: String| {
                if amount.is_zero() {
                    return;
                }
                let (company, partner) = if of_parent {
                    (parent_company_id, Some(unit.company_id))
                } else {
                    (Some(unit.company_id), parent_company_id)
                };
                out_lines.push(OutLine {
                    fs_id,
                    company_id: company,
                    trading_partner_company_id: partner,
                    posting_level: "20_ic_elimination",
                    local_currency_id: group_currency_id,
                    local_amount: amount,
                    exchange_rate: Decimal::ONE,
                    group_amount: amount,
                    label,
                    detail: None,
                });
            };
            let eliminated: Decimal = portions.iter().map(|(_, portion, _)| *portion).sum();
            for (fs_id, portion, label) in portions {
                eliminate(fs_id, false, portion, label);
            }
            eliminate(
                inv_fs,
                true,
                -investment,
                format!("Investment in Subsidiary Elimination ({name})"),
            );
            let excess = quantize_inc(investment - eliminated, group_inc)?;
            let reserve = format!("Bargain Purchase / Consolidation Reserve ({name})");
            let Some(day) = unit.bought else {
                if excess > Decimal::ZERO {
                    eliminate(
                        goodwill_fs_id,
                        true,
                        excess,
                        format!("Goodwill on Consolidation ({name})"),
                    );
                } else {
                    eliminate(retained_fs_id, true, excess, reserve);
                }
                continue;
            };

            // Goodwill is an asset of the bought company: it is kept in its currency and
            // translated at the closing rate. The first locked run fixes it.
            let (basis, goodwill) = match fixed_goodwill.get(&(unit.company_id, day)) {
                Some(known) => *known,
                None => {
                    let basis = match acquisition_rates.get(&unit.company_id) {
                        Some(rates) => rates
                            .snapshot(group_cur_rec, real_id(unit.local_currency_id)?)?
                            .convert_exact(excess)?
                            .quantize(
                                rounding_table
                                    .get(real_id(unit.local_currency_id)?)?
                                    .increment(),
                                CURRENCY_ROUNDING_MODE,
                            )?,
                        None => excess,
                    };
                    (basis, excess)
                }
            };
            let mut closing = goodwill;
            if goodwill > Decimal::ZERO {
                eliminate(
                    goodwill_fs_id,
                    true,
                    goodwill,
                    format!("Goodwill at Acquisition ({name})"),
                );
                if unit.local_currency_id != group_currency_id {
                    closing = translate_amount(unit.local_currency_id, basis, "closing")?.0;
                    let change = closing - goodwill;
                    eliminate(
                        goodwill_fs_id,
                        true,
                        change,
                        format!("Goodwill at Closing Rate ({name})"),
                    );
                    eliminate(
                        cta_fs_id,
                        true,
                        -change,
                        format!("Translation Reserve of Goodwill ({name})"),
                    );
                }
            } else if goodwill < Decimal::ZERO {
                eliminate(retained_fs_id, true, goodwill, reserve);
                rate_warnings.insert(format!(
                    "{name}: the price was {} below the share of the net assets on {day}. The run \
                     keeps it as a reserve; an accountant decides whether it is income.",
                    (-goodwill).normalize()
                ));
            }
            let later = excess - goodwill;
            if !later.is_zero() {
                eliminate(
                    retained_fs_id,
                    true,
                    later,
                    format!("Later Difference of the Investment ({name})"),
                );
                rate_warnings.insert(format!(
                    "{name}: the investment and the equity at acquisition differ by {} from \
                     the goodwill a locked run fixed. The run keeps the difference in retained \
                     earnings.",
                    later.normalize()
                ));
            }
            acquisitions.push(
                RawVals::new()
                    .set_cell("run_id", Cell::Id(run_id))
                    .set_cell("company_id", Cell::Id(unit.company_id))
                    .set_cell("local_currency_id", Cell::Id(unit.local_currency_id))
                    .set_cell("acquisition_date", Cell::Date(day))
                    .set_cell("ownership_pct", Cell::Decimal(unit.ownership_pct))
                    .set_cell("investment", Cell::Decimal(investment))
                    .set_cell(
                        "acquired_equity",
                        Cell::Decimal(
                            -of_unit
                                .into_iter()
                                .flatten()
                                .map(|(_, v)| *v)
                                .sum::<Decimal>(),
                        ),
                    )
                    .set_cell("later_capital", Cell::Decimal(later_capital))
                    .set_cell("goodwill_basis", Cell::Decimal(basis))
                    .set_cell("goodwill_acquired", Cell::Decimal(goodwill))
                    .set_cell("goodwill", Cell::Decimal(closing))
                    .set_cell("later_difference", Cell::Decimal(later)),
            );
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
                // a comparison repeats the adjustments of the run it is compared with
                &[&compared.unwrap_or(run_id)],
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
            if let Some((company, day)) = co_id.and_then(|company| outside.get(&company)) {
                return Err(Error::user(format!(
                    "The adjustment {} is about {company}, which the group bought on {day}, after \
                     this period. Use a run without it.",
                    arow.try_get::<_, String>(0).map_err(db)?
                )));
            }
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
                detail: None,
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
                    detail: None,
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
                    detail: None,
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
                        detail: None,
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
                        detail: None,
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
            if let Some(detail) = &ol.detail {
                v.insert("rate_detail".into(), Cell::Str(detail.as_str().into()));
            }
            vals_list.push(v);
        }

        if !vals_list.is_empty() {
            let sudo_env = strip_default_context(run.env()).sudo(true);
            sudo_env
                .records("account.consolidation.line")?
                .create(tx, vals_list)
                .await?;
        }
        if !acquisitions.is_empty() {
            strip_default_context(run.env())
                .sudo(true)
                .records("account.consolidation.acquisition")?
                .create(tx, acquisitions)
                .await?;
        }

        let total_liabilities_equity = quantize_inc(-total_liab_eq_signed, group_inc)?;
        let total_assets = quantize_inc(total_assets, group_inc)?;
        let balance_check_diff = quantize_inc(total_assets - total_liabilities_equity, group_inc)?;
        let total_cta = quantize_inc(-total_cta_signed, group_inc)?;
        let group_net_profit = quantize_inc(-total_pnl_signed, group_inc)?;
        let total_nci_equity = quantize_inc(total_nci_equity, group_inc)?;
        let total_nci_profit = quantize_inc(total_nci_profit, group_inc)?;
        let uid = run.env().uid();

        let rate_warnings = (!rate_warnings.is_empty())
            .then(|| rate_warnings.into_iter().collect::<Vec<_>>().join("\n"));
        let updated = tx
            .execute(
                "UPDATE account_consolidation_run \
                 SET state = 'executed', total_assets = $2, total_liabilities_equity = $3, \
                     balance_check_diff = $4, total_cta = $5, total_nci_equity = $6, \
                     total_nci_profit = $7, group_net_profit = $8, \
                     rate_warnings = $10, historical_method = $11, write_uid = $9, write_date = now() AT TIME ZONE 'UTC' \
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
                    &rate_warnings,
                    &(if per_entry { "entry" } else { "period_end" }),
                ],
            )
            .await?;
        if updated != 1 {
            return Err(Error::user(
                "Consolidation run was locked concurrently and cannot be re-executed.",
            ));
        }
        super::members::remember(tx, run.as_records()).await?;
        tx.invalidate_records(
            run.as_records(),
            Some(&[
                "state",
                "total_assets",
                "total_liabilities_equity",
                "balance_check_diff",
                "total_cta",
                "total_nci_equity",
                "total_nci_profit",
                "group_net_profit",
                "rate_warnings",
                "historical_method",
                "line_ids",
                "acquisition_ids",
            ]),
        )
        .await
    }

    /// Repeats this run with one historical rate at the period end, as before each entry had its
    /// own, and opens the equity, goodwill and translation difference of both side by side.
    #[method]
    #[rpc(effect = write)]
    pub async fn action_compare_historical_rates(
        this: &RecordSet<AccountConsolidationRun>,
        tx: &mut Transaction,
    ) -> Result<Value> {
        compare(this.ensure_one()?, tx, "period_end").await
    }

    /// Repeats this run as if the group had founded every company, and opens equity, goodwill and
    /// result of both side by side.
    #[method]
    #[rpc(effect = write)]
    pub async fn action_compare_acquisitions(
        this: &RecordSet<AccountConsolidationRun>,
        tx: &mut Transaction,
    ) -> Result<Value> {
        compare(this.ensure_one()?, tx, "founded").await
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
                "SELECT group_id::int8, state::text, COALESCE(balance_check_diff, 0), \
                        compared_run_id IS NOT NULL, \
                        COALESCE(historical_method, 'entry') = 'entry' \
                 FROM account_consolidation_run WHERE id = $1 FOR UPDATE",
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
        if row.try_get(3).map_err(db)? {
            return Err(Error::user(
                "This run repeats another one with another method. It is for a comparison and \
                 cannot be locked.",
            ));
        }
        if !row.try_get::<_, bool>(4).map_err(db)? {
            return Err(Error::user(
                "This run was executed with one historical rate at the period end. Execute it \
                 again before locking it.",
            ));
        }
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
        acquisition::check_lock(tx, id, group_id).await?;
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

/// Repeats `run` with another `method` in a run of its own that cannot be locked, and opens both
/// side by side.
async fn compare(
    run: &RecordSet<AccountConsolidationRun>,
    tx: &mut Transaction,
    method: &str,
) -> Result<Value> {
    let mut sections = vec![
        "equity_capital",
        "equity_retained",
        "equity_cta",
        "equity_nci",
        "goodwill",
    ];
    let (suffix, title) = if method == "founded" {
        // the result from before an acquisition moves to equity
        sections.extend(["income", "cogs", "expense", "nci_profit"]);
        (
            "without acquisition dates",
            "With and Without Acquisition Dates",
        )
    } else {
        ("earlier method", "Historical Rates: Both Methods")
    };
    crate::require_feature(tx, crate::CONSOLIDATION_GROUP).await?;
    run.as_records().check_access(tx, Operation::Write).await?;
    tx.flush().await?;
    let id = run.as_records().ids()[0];
    let rows = tx
        .query(
            "SELECT name::text, group_id::int8, date_from, date_to, state::text, \
                        COALESCE(historical_method, 'entry')::text, \
                        (SELECT max(o.id)::int8 FROM account_consolidation_run o \
                         WHERE o.compared_run_id = r.id \
                           AND COALESCE(o.compared_method, 'period_end') = $2), \
                        r.compared_run_id IS NOT NULL \
                 FROM account_consolidation_run r WHERE r.id = $1 FOR UPDATE",
            &[&id, &method],
        )
        .await?;
    let row = rows
        .first()
        .ok_or_else(|| Error::missing("Consolidation run does not exist."))?;
    if row.try_get::<_, String>(4).map_err(db)? != "executed"
        || row.try_get::<_, String>(5).map_err(db)? != "entry"
        || row.try_get::<_, bool>(7).map_err(db)?
    {
        return Err(Error::user(
            "Execute the consolidation run, then compare it before locking it.",
        ));
    }
    let group: i64 = row.try_get(1).map_err(db)?;
    ensure_group_company_access(tx, run.env(), group).await?;
    let from: Date = row.try_get(2).map_err(db)?;
    let to: Date = row.try_get(3).map_err(db)?;
    let known: Option<i64> = row.try_get(6).map_err(db)?;
    let runs = strip_default_context(run.env()).records("account.consolidation.run")?;
    let other = match known {
        Some(other) => runs.browse([other])?,
        None => {
            let name: String = row.try_get(0).map_err(db)?;
            let created = runs
                .create(
                    tx,
                    vec![
                        RawVals::new()
                            .set_cell("name", Cell::Str(format!("{name} ({suffix})").into()))
                            .set_cell("group_id", Cell::Id(group))
                            .set_cell("date_from", Cell::Date(from))
                            .set_cell("date_to", Cell::Date(to)),
                    ],
                )
                .await?;
            created
                .write_base(
                    tx,
                    RawVals::new()
                        .set_cell("compared_run_id", Cell::Id(id))
                        .set_cell("compared_method", Cell::Str(method.into())),
                )
                .await?;
            created
        }
    };
    if known.is_some() {
        // it follows the run it repeats; a write cannot move it to another group
        let held = tx
            .query(
                "SELECT group_id::int8 FROM account_consolidation_run WHERE id = $1 FOR UPDATE",
                &[&other.ids()[0]],
            )
            .await?;
        let held: i64 = held
            .first()
            .ok_or_else(|| Error::missing("Consolidation run does not exist."))?
            .try_get(0)
            .map_err(db)?;
        ensure_group_company_access(tx, run.env(), held).await?;
    }
    other.call::<(), ()>(tx, "action_execute_run", ()).await?;
    let rows = tx
        .query(
            "SELECT res_id::int8 FROM ir_model_data \
                 WHERE module = 'account' AND name = 'view_consolidation_line_comparison_list'",
            &[],
        )
        .await?;
    let view: Option<i64> = rows
        .first()
        .map(|row| row.try_get(0).map_err(db))
        .transpose()?;
    Ok(Value::Json(Arc::new(erp_sdk::serde_json::json!({
        "type": "ir.actions.act_window",
        "name": title,
        "res_model": "account.consolidation.line",
        "target": "current",
        "views": [[view, "list"], [false, "form"]],
        // the client groups in the order of the names: by run first, so no total adds up both runs
        "context": {"search_default_groupby_run": 1, "search_default_groupby_statement_item": 1},
        "domain": [
            ["run_id", "in", [id, other.ids()[0]]],
            ["consolidation_account_id.section", "in", sections],
        ],
    }))))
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
    /// A comparison repeats the adjustments of its run, so one of its own would be ignored.
    #[constrains("run_id")]
    async fn _check_comparison(
        this: &RecordSet<AccountConsolidationAdjustment>,
        tx: &mut Transaction,
    ) -> Result<()> {
        tx.flush().await?;
        let rows = tx
            .query(
                "SELECT 1 FROM account_consolidation_adjustment a \
                 JOIN account_consolidation_run r ON r.id = a.run_id \
                 WHERE a.id = ANY($1::int8[]) AND r.compared_run_id IS NOT NULL LIMIT 1",
                &[&this.as_records().ids()],
            )
            .await?;
        if rows.is_empty() {
            Ok(())
        } else {
            Err(Error::user(
                "A comparison repeats the adjustments of its run. Enter the adjustment there.",
            ))
        }
    }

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
            crate::moves::refuse_context_defaults(this.env(), &["state"])?;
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
        let created: Records = sup.call(tx, this.as_records(), (vals_list,)).await?;
        super::members::hold(tx, this.env(), &created.ids(), &[]).await?;
        Ok(created)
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
        let ids = this.as_records().ids();
        tx.flush().await?;
        let from = super::members::runs_of(tx, &ids).await?;
        let (): () = sup.call(tx, this.as_records(), (vals,)).await?;
        super::members::hold(tx, this.env(), &ids, &from).await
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
        // the result on record does not hold this adjustment: it is executed again before a lock
        let run: i64 = arow.try_get(1).map_err(db)?;
        tx.execute(
            "UPDATE account_consolidation_run SET state = 'draft' \
             WHERE id = $1 AND state = 'executed'",
            &[&run],
        )
        .await?;
        tx.invalidate_model("account.consolidation.run", Some(&["state"]))
            .await?;
        tx.invalidate_records(adj.as_records(), Some(&["state"]))
            .await
    }
}

/// `account.consolidation.adjustment.line`: one line of a top-side consolidation adjustment.
#[model(
    name = "account.consolidation.adjustment.line",
    inherit = [crate::feature_gates::AccountingFeatureMixin],
    description = "Consolidation Adjustment Line",
    order = "id",
    company_access = unrestricted(reason = "The access rows limit adjustment lines to the readers of their consolidation run.")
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

/// The adjustments of `lines`.
async fn adjustments_of(tx: &mut Transaction, lines: &[i64]) -> Result<Vec<i64>> {
    tx.flush().await?;
    tx.query(
        "SELECT DISTINCT adjustment_id::int8 FROM account_consolidation_adjustment_line \
         WHERE id = ANY($1::int8[])",
        &[&lines],
    )
    .await?
    .iter()
    .map(|row| row.try_get(0).map_err(db))
    .collect()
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
        let created: Records = sup.call(tx, this.as_records(), (vals_list,)).await?;
        let adjustments = adjustments_of(tx, &created.ids()).await?;
        super::members::hold(tx, this.env(), &adjustments, &[]).await?;
        Ok(created)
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
                            "Cannot edit lines of a posted adjustment or locked consolidation run.",
                        ));
                    }
                }
            }
        }
        let ids = this.as_records().ids();
        let sources = adjustments_of(tx, &ids).await?;
        super::members::hold(tx, this.env(), &sources, &[]).await?;
        let from = super::members::runs_of(tx, &sources).await?;
        let (): () = sup.call(tx, this.as_records(), (vals,)).await?;
        let adjustments = adjustments_of(tx, &ids).await?;
        super::members::hold(tx, this.env(), &adjustments, &from).await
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
        let sources = adjustments_of(tx, &this.as_records().ids()).await?;
        super::members::hold(tx, this.env(), &sources, &[]).await?;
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
    company_access = unrestricted(reason = "The access rows limit consolidation lines to the readers of their run."),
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
    /// The parts of a balance translated at several rates.
    #[field(text, string = "Rate Detail")]
    pub rate_detail: Option<Arc<str>>,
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
