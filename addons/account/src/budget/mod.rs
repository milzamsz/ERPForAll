// SPDX-License-Identifier: MIT OR Apache-2.0
//! Financial & Controlling Budgets (`account.budget.profile`, `account.budget`,
//! `account.budget.line`) with Real-Time Availability Control (AVC), Purchase Commitments,
//! Budget Release, and Budgeting Workbench Amendments.

pub(crate) mod account_group;
pub mod amendment;
pub mod avc;

use erp_sdk::Operation;
use erp_sdk::prelude::*;

/// Pure exact-decimal budget line calculation: returns `(theoretical_amount, achievement_pct)`.
/// Theoretical amount is linearly pro-rated over `[date_from, date_to]` as of `today`.
pub fn compute_budget_line_metrics(
    planned: Decimal,
    practical: Decimal,
    date_from: Date,
    date_to: Date,
    today: Date,
) -> (Decimal, Decimal) {
    compute_budget_line_metrics_with_scale(planned, practical, date_from, date_to, today, 2)
}

/// Currency-scale-aware budget line theoretical & achievement calculation.
pub fn compute_budget_line_metrics_with_scale(
    planned: Decimal,
    practical: Decimal,
    date_from: Date,
    date_to: Date,
    today: Date,
    scale: u32,
) -> (Decimal, Decimal) {
    let total_days = (date_to.days() - date_from.days() + 1).max(1);
    let theoretical = if today.days() < date_from.days() {
        Decimal::ZERO
    } else if today.days() >= date_to.days() {
        planned
    } else {
        let elapsed = today.days() - date_from.days() + 1;
        (planned * Decimal::from(elapsed) / Decimal::from(total_days)).round_dp(scale)
    };
    let pct = if !theoretical.is_zero() {
        (practical / theoretical * Decimal::from(100)).round_dp(2)
    } else if !planned.is_zero() {
        (practical / planned * Decimal::from(100)).round_dp(2)
    } else {
        Decimal::ZERO
    };
    (theoretical, pct)
}

pub(crate) fn db(err: impl std::fmt::Display) -> Error {
    Error::db(format!("Budget query failed: {err}"))
}

async fn resolve_default_year_bounds(
    tx: &mut Transaction,
    env: &Env,
    company_id: Option<i64>,
) -> Result<(Date, Date)> {
    let today = if let Some(cid) = company_id {
        erp_addon_base::company_calendar::business_date(tx, cid).await?
    } else {
        env.context_today()?
    };
    let (y, _, _) = today.ymd();
    let start = Date::from_ymd(y, 1, 1)
        .ok_or_else(|| Error::invariant(format!("Could not construct start of year {y}")))?;
    let end = Date::from_ymd(y, 12, 31)
        .ok_or_else(|| Error::invariant(format!("Could not construct end of year {y}")))?;
    Ok((start, end))
}

/// `account.budget.profile`: Availability Control (AVC) tolerance and enforcement profile.
#[model(
    name = "account.budget.profile",
    inherit = [crate::feature_gates::AccountingFeatureMixin],
    description = "Budget Control Profile",
    order = "code, name, id",
    check_company_auto = true,
    company_access = direct(field = "company_id", branch = "ancestor", empty = "deny"),
    keys = [key(
        name = "_unique_company_code",
        fields = ["company_id", "code"],
        message = "Budget control profile code must be unique per company."
    )]
)]
pub struct AccountBudgetProfile {
    /// Profile name (e.g. "Strict OPEX Hard-Stop 80/100").
    #[field(char, required = true, string = "Profile Name")]
    pub name: Option<Arc<str>>,
    /// Short code (e.g. "AVC-STRICT").
    #[field(char, required = true, index = true, string = "Code")]
    pub code: Option<Arc<str>>,
    /// Owning company.
    #[field(many2one, comodel = "res.company", required = true, string = "Company")]
    pub company_id: Option<RecId>,
    /// Company currency.
    #[field(
        many2one,
        comodel = "res.currency",
        related = "company_id.currency_id",
        store = true,
        string = "Currency"
    )]
    pub currency_id: Option<RecId>,
    /// Enforcement level when consumed budget exceeds thresholds.
    #[field(
        selection,
        selection = [
            ("none", "Passive / Informational Only"),
            ("warning", "Soft Warning Only"),
            ("hard_stop", "Hard Stop (Block Exceeding)"),
        ],
        required = true,
        default = "hard_stop",
        string = "Availability Control Mode"
    )]
    pub avc_mode: Option<Arc<str>>,
    /// Utilization percentage triggering Warning status (default 80%).
    #[field(
        float,
        digits = (16, 2),
        required = true,
        default = 80,
        string = "Warning Threshold (%)"
    )]
    pub warning_threshold_pct: Decimal,
    /// Utilization percentage triggering Hard Stop refusal (default 100%).
    #[field(
        float,
        digits = (16, 2),
        required = true,
        default = 100,
        string = "Blocking Threshold (%)"
    )]
    pub blocking_threshold_pct: Decimal,
    /// Optional absolute grace buffer in company currency above the percentage threshold.
    #[field(
        monetary,
        currency_field = "currency_id",
        default = 0,
        string = "Tolerance Amount"
    )]
    pub tolerance_amount: Decimal,
    /// Whether approved request reservations and open order commitments consume available budget.
    #[field(
        boolean,
        default = true,
        string = "Track Procurement Reservations and Commitments"
    )]
    pub check_commitments: bool,
    /// Active flag.
    #[field(boolean, default = true, string = "Active")]
    pub active: bool,
}

#[methods(AccountBudgetProfile, addon = "account")]
impl AccountBudgetProfile {
    #[method(override)]
    async fn default_get(
        this: &RecordSet<AccountBudgetProfile>,
        tx: &mut Transaction,
        names: Vec<String>,
        sup: Super,
    ) -> Result<erp_sdk::ValueMap> {
        let mut values: erp_sdk::ValueMap =
            sup.call(tx, this.as_records(), (names.clone(),)).await?;
        if names.iter().any(|n| n == "company_id")
            && !values.contains_key("company_id")
            && let Some(cid) = this.env().company_id()?
        {
            values.insert("company_id".to_owned(), Value::Int(cid));
        }
        Ok(values)
    }

    #[constrains("warning_threshold_pct", "blocking_threshold_pct", "tolerance_amount")]
    async fn _check_thresholds(
        this: &RecordSet<AccountBudgetProfile>,
        tx: &mut Transaction,
    ) -> Result<()> {
        let warns = this
            .mapped(tx, AccountBudgetProfile::WARNING_THRESHOLD_PCT)
            .await?;
        let blocks = this
            .mapped(tx, AccountBudgetProfile::BLOCKING_THRESHOLD_PCT)
            .await?;
        let tols = this
            .mapped(tx, AccountBudgetProfile::TOLERANCE_AMOUNT)
            .await?;
        for ((w, b), t) in warns.into_iter().zip(blocks).zip(tols) {
            if w <= Decimal::ZERO || b <= Decimal::ZERO {
                return Err(Error::validation(
                    "Warning and Blocking threshold percentages must be greater than zero.",
                ));
            }
            if b < w {
                return Err(Error::validation(
                    "Blocking threshold percentage cannot be lower than Warning threshold percentage.",
                ));
            }
            if t < Decimal::ZERO {
                return Err(Error::validation("Tolerance amount cannot be negative."));
            }
        }
        Ok(())
    }
}

/// `account.budget`: periodic financial & controlling budget with AVC profile, release control,
/// live PO commitments, and actual spend tracking.
#[model(
    name = "account.budget",
    inherit = [crate::feature_gates::AccountingFeatureMixin],
    description = "Budget",
    order = "date_from desc, id desc",
    check_company_auto = true,
    company_access = direct(field = "company_id", branch = "exact", empty = "deny")
)]
pub struct AccountBudget {
    /// Budget name.
    #[field(char, required = true, string = "Budget Name")]
    pub name: Option<Arc<str>>,
    /// Budget version tag (e.g. "V0", "REV-Q2").
    #[field(char, default = "V0", string = "Version")]
    pub version_code: Option<Arc<str>>,
    /// Budget classification driving sign and AVC enforcement.
    #[field(
        selection,
        selection = [
            ("opex", "Operating Expense (OPEX)"),
            ("capex", "Capital / CIP Investment (CAPEX)"),
            ("revenue", "Revenue Target"),
        ],
        required = true,
        default = "opex",
        string = "Budget Type"
    )]
    pub budget_type: Option<Arc<str>>,
    /// Availability Control tolerance profile applied when this budget is validated.
    #[field(
        many2one,
        comodel = "account.budget.profile",
        check_company = true,
        ondelete = "restrict",
        string = "AVC Control Profile"
    )]
    pub profile_id: Option<RecId>,
    /// Owning company.
    #[field(many2one, comodel = "res.company", required = true, string = "Company")]
    pub company_id: Option<RecId>,
    /// Company currency.
    #[field(
        many2one,
        comodel = "res.currency",
        related = "company_id.currency_id",
        store = true,
        string = "Currency"
    )]
    pub currency_id: Option<RecId>,
    /// Budget start date.
    #[field(date, required = true, string = "Start Date")]
    pub date_from: Option<Date>,
    /// Budget end date.
    #[field(date, required = true, string = "End Date")]
    pub date_to: Option<Date>,
    /// Workflow status.
    #[field(
        selection,
        selection = [
            ("draft", "Draft"),
            ("confirm", "Confirmed"),
            ("validate", "Approved (AVC Active)"),
            ("done", "Closed"),
            ("cancel", "Cancelled"),
        ],
        required = true,
        readonly = true,
        copy = false,
        default = "draft",
        string = "Status"
    )]
    pub state: Option<Arc<str>>,
    /// Budget lines.
    #[field(
        one2many,
        comodel = "account.budget.line",
        inverse_name = "budget_id",
        string = "Budget Lines"
    )]
    pub line_ids: Vec<RecId>,
    /// Total original baseline across lines.
    #[field(
        monetary,
        currency_field = "currency_id",
        compute = "_compute_totals",
        string = "Total Original"
    )]
    pub total_original: Decimal,
    /// Net revisions (supplements, returns, transfers, carryforwards).
    #[field(
        monetary,
        currency_field = "currency_id",
        compute = "_compute_totals",
        string = "Total Revisions"
    )]
    pub total_revision: Decimal,
    /// Total current budget (`original + revision`).
    #[field(
        monetary,
        currency_field = "currency_id",
        compute = "_compute_totals",
        string = "Total Current Budget"
    )]
    pub total_planned: Decimal,
    /// Total released spendable budget.
    #[field(
        monetary,
        currency_field = "currency_id",
        compute = "_compute_totals",
        string = "Total Released"
    )]
    pub total_released: Decimal,
    /// Approved request estimates still awaiting a confirmed purchase order.
    #[field(
        monetary,
        currency_field = "currency_id",
        compute = "_compute_totals",
        string = "Total Reserved"
    )]
    pub total_reserved: Decimal,
    /// Total open PO commitments.
    #[field(
        monetary,
        currency_field = "currency_id",
        compute = "_compute_totals",
        string = "Total Committed"
    )]
    pub total_committed: Decimal,
    /// Total actual posted spend/revenue.
    #[field(
        monetary,
        currency_field = "currency_id",
        compute = "_compute_totals",
        string = "Total Actual"
    )]
    pub total_practical: Decimal,
    /// Total remaining available budget (`released - reserved - committed - practical`).
    #[field(
        monetary,
        currency_field = "currency_id",
        compute = "_compute_totals",
        string = "Total Available"
    )]
    pub total_available: Decimal,
}

#[methods(AccountBudget, addon = "account")]
impl AccountBudget {
    #[constrains("company_id")]
    async fn _check_budget_group_company(
        this: &RecordSet<AccountBudget>,
        tx: &mut Transaction,
    ) -> Result<()> {
        tx.flush_model(this.as_records().model_id()).await?;
        let mismatch = tx
            .query(
                "SELECT 1 FROM account_budget b JOIN account_budget_line l ON l.budget_id = b.id
             JOIN account_budget_account_group g ON g.id = l.account_group_id
             WHERE b.id = ANY($1) AND b.company_id <> g.company_id LIMIT 1",
                &[&this.ids()],
            )
            .await?;
        if !mismatch.is_empty() {
            return Err(Error::validation(
                "The budget and all its G/L account groups must belong to the same company.",
            ));
        }
        Ok(())
    }
    #[method(override)]
    async fn default_get(
        this: &RecordSet<AccountBudget>,
        tx: &mut Transaction,
        names: Vec<String>,
        sup: Super,
    ) -> Result<erp_sdk::ValueMap> {
        let mut values: erp_sdk::ValueMap =
            sup.call(tx, this.as_records(), (names.clone(),)).await?;
        let cid = this.env().company_id()?;
        if names.iter().any(|n| n == "company_id")
            && !values.contains_key("company_id")
            && let Some(c) = cid
        {
            values.insert("company_id".to_owned(), Value::Int(c));
        }
        let need_from = names.iter().any(|n| n == "date_from") && !values.contains_key("date_from");
        let need_to = names.iter().any(|n| n == "date_to") && !values.contains_key("date_to");
        if need_from || need_to {
            let (start, end) = resolve_default_year_bounds(tx, this.env(), cid).await?;
            if need_from {
                values.insert("date_from".to_owned(), Value::Date(start));
            }
            if need_to {
                values.insert("date_to".to_owned(), Value::Date(end));
            }
        }
        Ok(values)
    }

    #[method(override)]
    async fn create(
        this: &RecordSet<AccountBudget>,
        tx: &mut Transaction,
        mut vals_list: Vec<RawVals>,
        sup: Super,
    ) -> Result<Records> {
        for vals in &mut vals_list {
            if let Some(state) = vals.get("state")
                && !matches!(state, Cell::Str(value) if value.as_ref() == "draft")
            {
                return Err(Error::user("Create a draft budget before confirming it."));
            }
            vals.insert("state".into(), Cell::Str("draft".into()));
        }
        sup.call(tx, this.as_records(), (vals_list,)).await
    }

    #[method(override)]
    async fn write(
        this: &RecordSet<AccountBudget>,
        tx: &mut Transaction,
        vals: RawVals,
        sup: Super,
    ) -> Result<()> {
        if !this.as_records().is_empty() && !this.env().su() {
            if vals.contains("state") {
                return Err(Error::user(
                    "Budget status cannot be edited directly; use Confirm, Approve, Close, or Cancel.",
                ));
            }
            for state in this.mapped(tx, AccountBudget::STATE).await? {
                if matches!(state.as_deref(), Some("validate" | "done")) {
                    return Err(Error::user(
                        "Approved or closed budgets cannot be edited directly; submit a Budget Amendment instead.",
                    ));
                }
            }
        }
        sup.call(tx, this.as_records(), (vals,)).await
    }

    #[method(override)]
    async fn unlink(
        this: &RecordSet<AccountBudget>,
        tx: &mut Transaction,
        sup: Super,
    ) -> Result<()> {
        if !this.as_records().is_empty() && !this.env().su() {
            for state in this.mapped(tx, AccountBudget::STATE).await? {
                if matches!(state.as_deref(), Some("validate" | "done")) {
                    return Err(Error::user("Approved or closed budgets cannot be deleted."));
                }
            }
        }
        this.as_records()
            .check_access(tx, Operation::Unlink)
            .await?;
        this.as_records().lock_for_update(tx, true).await?;
        check_budget_exposure(tx, &this.ids(), &[], true).await?;
        sup.call(tx, this.as_records(), ()).await
    }

    #[compute(depends = [
        "line_ids",
        "line_ids.original_amount",
        "line_ids.revision_amount",
        "line_ids.planned_amount",
        "line_ids.released_amount",
        "line_ids.reserved_amount",
        "line_ids.committed_amount",
        "line_ids.practical_amount",
    ])]
    async fn _compute_totals(
        this: &RecordSet<AccountBudget>,
        tx: &mut Transaction,
        out: &mut Assign<'_, AccountBudget>,
    ) -> Result<()> {
        let rec_ids = this.as_records().rec_ids();
        let real_ids: Vec<i64> = rec_ids
            .iter()
            .filter_map(|r| r.as_real())
            .map(|r| r.get())
            .collect();
        let mut by_budget = std::collections::HashMap::<
            i64,
            (
                Decimal,
                Decimal,
                Decimal,
                Decimal,
                Decimal,
                Decimal,
                Decimal,
            ),
        >::new();
        if !real_ids.is_empty() {
            tx.flush().await?;
            let rows = tx
                .query(
                    "SELECT budget_id::int8, \
                            COALESCE(SUM(original_amount), 0), \
                            COALESCE(SUM(revision_amount), 0), \
                            COALESCE(SUM(planned_amount), 0), \
                            COALESCE(SUM(released_amount), 0), \
                            COALESCE(SUM(committed_amount), 0), \
                            COALESCE(SUM(practical_amount), 0), COALESCE(SUM(reserved_amount), 0) \
                     FROM account_budget_line \
                     WHERE budget_id = ANY($1::int8[]) \
                     GROUP BY budget_id",
                    &[&real_ids],
                )
                .await?;
            for row in rows {
                let bid: i64 = row.try_get(0).map_err(db)?;
                by_budget.insert(
                    bid,
                    (
                        row.try_get(1).map_err(db)?,
                        row.try_get(2).map_err(db)?,
                        row.try_get(3).map_err(db)?,
                        row.try_get(4).map_err(db)?,
                        row.try_get(5).map_err(db)?,
                        row.try_get(6).map_err(db)?,
                        row.try_get(7).map_err(db)?,
                    ),
                );
            }
        }
        for (i, rid) in rec_ids.iter().enumerate() {
            let (orig, rev, planned, released, committed, practical, reserved) = rid
                .as_real()
                .and_then(|r| by_budget.get(&r.get()).copied())
                .unwrap_or((
                    Decimal::ZERO,
                    Decimal::ZERO,
                    Decimal::ZERO,
                    Decimal::ZERO,
                    Decimal::ZERO,
                    Decimal::ZERO,
                    Decimal::ZERO,
                ));
            out.set(i, AccountBudget::TOTAL_RESERVED, reserved)?;
            out.set(i, AccountBudget::TOTAL_ORIGINAL, orig)?;
            out.set(i, AccountBudget::TOTAL_REVISION, rev)?;
            out.set(i, AccountBudget::TOTAL_PLANNED, planned)?;
            out.set(i, AccountBudget::TOTAL_RELEASED, released)?;
            out.set(i, AccountBudget::TOTAL_COMMITTED, committed)?;
            out.set(i, AccountBudget::TOTAL_PRACTICAL, practical)?;
            out.set(
                i,
                AccountBudget::TOTAL_AVAILABLE,
                released - reserved - committed - practical,
            )?;
        }
        Ok(())
    }

    #[method]
    #[rpc(effect = write)]
    pub async fn action_budget_confirm(
        this: &RecordSet<AccountBudget>,
        tx: &mut Transaction,
    ) -> Result<()> {
        crate::require_feature(tx, crate::BUDGET_AVC_GROUP).await?;
        set_budget_state(this, tx, "confirm").await
    }

    #[method]
    #[rpc(effect = write)]
    pub async fn action_budget_validate(
        this: &RecordSet<AccountBudget>,
        tx: &mut Transaction,
    ) -> Result<()> {
        crate::require_feature(tx, crate::BUDGET_AVC_GROUP).await?;
        // Authorize and flush BEFORE running raw SQL normalization.
        this.as_records().check_access(tx, Operation::Write).await?;
        tx.flush().await?;
        let mut ids = this.as_records().ids();
        ids.sort_unstable();
        ids.dedup();
        if ids.is_empty() {
            return Ok(());
        }
        // Lock budget rows in sorted canonical ID order first.
        let b_rows = tx
            .query(
                "SELECT id::int8, state::text FROM account_budget \
                 WHERE id = ANY($1::int8[]) ORDER BY id FOR UPDATE",
                &[&ids],
            )
            .await?;
        for r in &b_rows {
            let st: String = r.try_get(1).map_err(db)?;
            if !matches!(st.as_str(), "draft" | "confirm") {
                return Err(Error::user(format!(
                    "Only a draft or confirmed budget can be validated (current status: '{st}')."
                )));
            }
        }
        // Lock lines in canonical ID order and normalize original/planned/released while
        // preserving deliberate 0% staged release (`release_pct = 0`).
        tx.query(
            "SELECT id::int8 FROM account_budget_line \
             WHERE budget_id = ANY($1::int8[]) ORDER BY id FOR UPDATE",
            &[&ids],
        )
        .await?;
        check_budget_periods(tx, &ids, &[]).await?;
        tx.execute(
            "UPDATE account_budget_line l \
             SET original_amount = CASE WHEN COALESCE(l.original_amount, 0) = 0 \
                                             AND COALESCE(l.revision_amount, 0) = 0 \
                                             AND COALESCE(l.planned_amount, 0) <> 0 \
                                        THEN l.planned_amount ELSE COALESCE(l.original_amount, 0) END, \
                 revision_amount = COALESCE(l.revision_amount, 0), \
                 planned_amount = CASE WHEN COALESCE(l.original_amount, 0) = 0 \
                                            AND COALESCE(l.revision_amount, 0) = 0 \
                                            AND COALESCE(l.planned_amount, 0) <> 0 \
                                       THEN l.planned_amount \
                                       ELSE COALESCE(l.original_amount, 0) + COALESCE(l.revision_amount, 0) END, \
                 release_pct = COALESCE(l.release_pct, 100) \
             WHERE l.budget_id = ANY($1::int8[])",
            &[&ids],
        )
        .await?;
        tx.execute(
            "UPDATE account_budget_line l \
             SET released_amount = CASE WHEN l.released_amount IS NULL \
                                             OR (l.released_amount = 0 AND l.release_pct > 0 AND l.planned_amount <> 0) \
                                        THEN ROUND(l.planned_amount * l.release_pct / 100.0, COALESCE(cur.decimal_places, 2)) \
                                        ELSE l.released_amount END \
             FROM res_currency cur \
             WHERE cur.id = l.currency_id AND l.budget_id = ANY($1::int8[])",
            &[&ids],
        )
        .await?;
        tx.invalidate_model(
            "account.budget.line",
            Some(&[
                "original_amount",
                "revision_amount",
                "planned_amount",
                "release_pct",
                "released_amount",
            ]),
        )
        .await?;
        set_budget_state(this, tx, "validate").await?;
        Self::action_refresh_practical(this, tx).await
    }

    #[method]
    #[rpc(effect = write)]
    pub async fn action_budget_done(
        this: &RecordSet<AccountBudget>,
        tx: &mut Transaction,
    ) -> Result<()> {
        crate::require_feature(tx, crate::BUDGET_AVC_GROUP).await?;
        Self::action_refresh_practical(this, tx).await?;
        set_budget_state(this, tx, "done").await
    }

    /// Restore a closed budget without changing the manager-approved amounts.
    #[method]
    #[rpc(effect = write)]
    pub async fn action_budget_reopen(
        this: &RecordSet<AccountBudget>,
        tx: &mut Transaction,
    ) -> Result<()> {
        crate::require_feature(tx, crate::BUDGET_AVC_GROUP).await?;
        set_budget_state(this, tx, "reopen").await?;
        Self::action_refresh_practical(this, tx).await
    }

    #[method]
    #[rpc(effect = write)]
    pub async fn action_budget_cancel(
        this: &RecordSet<AccountBudget>,
        tx: &mut Transaction,
    ) -> Result<()> {
        crate::require_feature(tx, crate::BUDGET_AVC_GROUP).await?;
        set_budget_state(this, tx, "cancel").await
    }

    #[method]
    #[rpc(effect = write)]
    pub async fn action_budget_draft(
        this: &RecordSet<AccountBudget>,
        tx: &mut Transaction,
    ) -> Result<()> {
        crate::require_feature(tx, crate::BUDGET_AVC_GROUP).await?;
        set_budget_state(this, tx, "draft").await
    }

    /// Records the purchases approved before these budgets were active, or missed since. Purchase
    /// extends it; an addon without purchases has none.
    #[method]
    async fn _record_earlier_purchases(
        _this: &RecordSet<AccountBudget>,
        _tx: &mut Transaction,
    ) -> Result<()> {
        Ok(())
    }

    /// Recomputes `committed_amount`, `practical_amount`, `theoretical_amount`, `percentage`,
    /// and `avc_status` on every line of this budget from requests, purchase orders and posted
    /// GL / analytic items (respecting Cost Center hierarchy subtrees).
    #[method]
    #[rpc(effect = write)]
    pub async fn action_refresh_practical(
        this: &RecordSet<AccountBudget>,
        tx: &mut Transaction,
    ) -> Result<()> {
        crate::require_feature(tx, crate::BUDGET_AVC_GROUP).await?;
        this.as_records().check_access(tx, Operation::Write).await?;
        this.as_records()
            .call::<_, ()>(tx, "_record_earlier_purchases", ())
            .await?;
        let bids = this.as_records().ids();
        let line_rows = tx
            .query(
                "SELECT id::int8 FROM account_budget_line WHERE budget_id = ANY($1::int8[]) ORDER BY id",
                &[&bids],
            )
            .await?;
        let line_ids: Vec<i64> = line_rows
            .iter()
            .map(|r| r.try_get(0).map_err(db))
            .collect::<Result<_>>()?;
        refresh_budget_lines(tx, &line_ids).await?;
        tx.invalidate_records(
            this.as_records(),
            Some(&[
                "line_ids",
                "total_original",
                "total_revision",
                "total_planned",
                "total_released",
                "total_reserved",
                "total_committed",
                "total_practical",
                "total_available",
            ]),
        )
        .await?;
        tx.invalidate_model(
            "account.budget.line",
            Some(&[
                "reserved_amount",
                "committed_amount",
                "practical_amount",
                "assigned_amount",
                "available_amount",
                "theoretical_amount",
                "percentage",
                "avc_status",
            ]),
        )
        .await
    }
}

/// Finds and refreshes all validated budget lines whose company, period, and dimensions
/// (`asset_id`, `account_id`, or `analytic_account_id` subtree) overlap any item in `move_ids`.
pub async fn refresh_matching_budget_lines_for_moves(
    tx: &mut Transaction,
    move_ids: &[i64],
) -> Result<()> {
    if move_ids.is_empty() {
        return Ok(());
    }
    let rows = tx
        .query(include_str!("move_candidates.sql"), &[&move_ids])
        .await?;
    let ids: Vec<i64> = rows
        .iter()
        .map(|r| r.try_get(0).map_err(db))
        .collect::<Result<_>>()?;
    if !ids.is_empty() {
        refresh_budget_lines(tx, &ids).await?;
    }
    Ok(())
}

/// Finds and refreshes all validated budget lines overlapping `(company_id, date)` and any cost
/// center in `cc_ids` (including ancestor rollup budget lines).
pub async fn refresh_matching_budget_lines_for_analytic(
    tx: &mut Transaction,
    company_id: i64,
    date: Date,
    cc_ids: &[i64],
) -> Result<()> {
    if cc_ids.is_empty() {
        return Ok(());
    }
    let rows = tx
        .query(
            "SELECT DISTINCT bl.id::int8 \
             FROM account_budget_line bl \
             JOIN account_budget b ON b.id = bl.budget_id \
             JOIN account_analytic_account cc ON cc.id = ANY($3::int8[]) \
             JOIN account_analytic_account p ON p.plan_id=cc.plan_id AND p.company_id=cc.company_id \
               AND (p.id=cc.id OR (p.parent_path IS NOT NULL AND starts_with(cc.parent_path,p.parent_path))) \
             WHERE b.state='validate' AND bl.company_id=$1 AND $2 BETWEEN bl.date_from AND bl.date_to \
               AND (bl.analytic_account_id=p.id OR EXISTS (SELECT 1 FROM account_budget_line_dimension d \
                    WHERE d.budget_line_id=bl.id AND d.account_id=p.id)) \
             ORDER BY bl.id",
            &[&company_id, &date, &cc_ids],
        )
        .await?;
    let ids: Vec<i64> = rows
        .iter()
        .map(|r| r.try_get(0).map_err(db))
        .collect::<Result<_>>()?;
    if !ids.is_empty() {
        refresh_budget_lines(tx, &ids).await?;
    }
    Ok(())
}

/// Refreshes stored `committed_amount`, `practical_amount`, `theoretical_amount`, `percentage`,
/// and `avc_status` for the given `account.budget.line` ids.
pub async fn refresh_budget_lines(tx: &mut Transaction, line_ids: &[i64]) -> Result<()> {
    if line_ids.is_empty() {
        return Ok(());
    }
    tx.flush().await?;
    let rows = tx
        .query(
            "SELECT l.id::int8, l.company_id::int8, COALESCE(b.budget_type, 'opex')::text, \
                    CASE WHEN l.account_id IS NOT NULL THEN ARRAY[l.account_id::bigint] \
                         WHEN l.account_group_id IS NOT NULL THEN ARRAY(SELECT gm.account_id::bigint FROM account_budget_group_member gm WHERE gm.group_id=l.account_group_id) END, \
                    l.analytic_account_id::int8, l.asset_id::int8, \
                    l.date_from, l.date_to, COALESCE(l.planned_amount, 0), \
                    COALESCE(l.released_amount, 0), \
                    COALESCE(p.warning_threshold_pct, 80), \
                    COALESCE(p.blocking_threshold_pct, 100), \
                    COALESCE(p.tolerance_amount, 0), \
                    COALESCE(cur.decimal_places, 2)::int4, \
                    ARRAY(SELECT d.account_id FROM account_budget_line_dimension d WHERE d.budget_line_id=l.id) \
             FROM account_budget_line l \
             JOIN account_budget b ON b.id = l.budget_id \
             JOIN res_currency cur ON cur.id = l.currency_id \
             LEFT JOIN account_budget_profile p ON p.id = b.profile_id \
             WHERE l.id = ANY($1::int8[]) ORDER BY l.id FOR UPDATE OF l",
            &[&line_ids],
        )
        .await?;

    for row in rows {
        let lid: i64 = row.try_get(0).map_err(db)?;
        let company_id: i64 = row.try_get(1).map_err(db)?;
        let budget_type: String = row.try_get(2).map_err(db)?;
        let accounts: Option<Vec<i64>> = row.try_get(3).map_err(db)?;
        let analytic_id: Option<i64> = row.try_get(4).map_err(db)?;
        let asset_id: Option<i64> = row.try_get(5).map_err(db)?;
        let d_from: Date = row.try_get(6).map_err(db)?;
        let d_to: Date = row.try_get(7).map_err(db)?;
        let planned: Decimal = row.try_get(8).map_err(db)?;
        let released: Decimal = row.try_get(9).map_err(db)?;
        let warn_pct: Decimal = row.try_get(10).map_err(db)?;
        let block_pct: Decimal = row.try_get(11).map_err(db)?;
        let tol_amt: Decimal = row.try_get(12).map_err(db)?;
        let scale_i32: i32 = row.try_get(13).map_err(db)?;
        let scale = u32::try_from(scale_i32)
            .map_err(|_| Error::validation(format!("Invalid currency scale {scale_i32}.")))?;

        let today = erp_addon_base::company_calendar::business_date(tx, company_id).await?;

        let c_rows = tx
            .query(
                "SELECT (SELECT COALESCE(SUM(open_amount),0) FROM account_budget_reservation WHERE budget_line_id=$1), COALESCE(SUM(open_amount), 0) FROM account_budget_commitment \
                 WHERE budget_line_id = $1 AND state IN ('open', 'partially_billed')",
                &[&lid],
            )
            .await?;
        let aggregate = c_rows
            .first()
            .ok_or_else(|| Error::invariant("Procurement aggregate returned no row."))?;
        let reserved: Decimal = aggregate.try_get(0).map_err(db)?;
        let committed: Decimal = aggregate.try_get(1).map_err(db)?;

        let is_revenue = budget_type == "revenue";
        let mut dimensions: Vec<i64> = row.try_get(14).map_err(db)?;
        dimensions.extend(analytic_id);
        let practical: Decimal = if !dimensions.is_empty() {
            tx.query(
                include_str!("fact_practical.sql"),
                &[
                    &company_id,
                    &d_from,
                    &d_to,
                    &dimensions,
                    &budget_type,
                    &accounts,
                    &asset_id,
                ],
            )
            .await?[0]
                .try_get(0)
                .map_err(db)?
        } else if let Some(aid) = asset_id {
            // CAPEX / CIP project budget: sum posted CIP/Asset debits on this asset in period.
            let p_rows = tx
                .query(
                    "SELECT COALESCE(SUM(balance), 0) FROM account_move_line \
                     WHERE asset_id = $1 AND company_id = $2 \
                       AND parent_state = 'posted' AND date >= $3 AND date <= $4 AND ($5::bigint[] IS NULL OR account_id=ANY($5))",
                    &[&aid, &company_id, &d_from, &d_to,&accounts],
                )
                .await?;
            p_rows
                .first()
                .ok_or_else(|| Error::invariant("Asset practical aggregate returned no row."))?
                .try_get(0)
                .map_err(db)?
        } else if let Some(accounts) = accounts {
            let sign_expr = if is_revenue { "-balance" } else { "balance" };
            let sql = format!(
                "SELECT COALESCE(SUM({sign_expr}), 0) FROM account_move_line \
                 WHERE account_id = ANY($1::bigint[]) AND company_id = $2 \
                   AND parent_state = 'posted' AND date >= $3 AND date <= $4"
            );
            let p_rows = tx
                .query(&sql, &[&accounts, &company_id, &d_from, &d_to])
                .await?;
            p_rows
                .first()
                .ok_or_else(|| Error::invariant("Account practical aggregate returned no row."))?
                .try_get(0)
                .map_err(db)?
        } else {
            Decimal::ZERO
        };

        let (theoretical, ytd_pct) =
            compute_budget_line_metrics_with_scale(planned, practical, d_from, d_to, today, scale);
        let assigned = reserved + committed + practical;
        let (pct, avc_status) = if is_revenue {
            (ytd_pct, "ok")
        } else {
            let base = released.abs();
            let util_pct = if !base.is_zero() {
                (assigned / base * Decimal::from(100)).round_dp(2)
            } else {
                Decimal::ZERO
            };
            let block_limit = (base * block_pct / Decimal::from(100)).round_dp(scale) + tol_amt;
            let warn_limit = (base * warn_pct / Decimal::from(100)).round_dp(scale);
            let status = if !base.is_zero() && assigned > block_limit {
                "exceeded"
            } else if !base.is_zero() && assigned >= warn_limit {
                "warning"
            } else {
                "ok"
            };
            (util_pct, status)
        };

        tx.execute(
            "UPDATE account_budget_line \
             SET reserved_amount = $7, committed_amount = $2, practical_amount = $3, theoretical_amount = $4, \
                 percentage = $5, avc_status = $6, write_date = now() AT TIME ZONE 'UTC' \
             WHERE id = $1",
            &[
                &lid,
                &committed,
                &practical,
                &theoretical,
                &pct,
                &avc_status,
                &reserved,
            ],
        )
        .await?;
    }
    tx.invalidate_model(
        "account.budget",
        Some(&[
            "total_reserved",
            "total_committed",
            "total_practical",
            "total_available",
        ]),
    )
    .await?;
    tx.invalidate_model(
        "account.budget.line",
        Some(&[
            "assigned_amount",
            "available_amount",
            "reserved_amount",
            "committed_amount",
            "practical_amount",
            "theoretical_amount",
            "percentage",
            "avc_status",
        ]),
    )
    .await?;
    Ok(())
}

async fn check_budget_exposure(
    tx: &mut Transaction,
    budgets: &[i64],
    lines: &[i64],
    deleting: bool,
) -> Result<()> {
    let blocked = tx
        .query(
            "WITH selected AS (
             SELECT id, revision_amount FROM account_budget_line WHERE budget_id=ANY($1::bigint[])
             UNION ALL
             SELECT id, revision_amount FROM account_budget_line WHERE id=ANY($2::bigint[])
         )
         SELECT 1 FROM selected l WHERE ($3 AND l.revision_amount <> 0)
             OR EXISTS (SELECT 1 FROM account_budget_reservation r
                        WHERE r.budget_line_id=l.id AND r.open_amount>0)
             OR EXISTS (SELECT 1 FROM account_budget_commitment c
                        WHERE c.budget_line_id=l.id AND c.state IN ('open','partially_billed'))
         LIMIT 1",
            &[&budgets, &lines, &deleting],
        )
        .await?;
    if !blocked.is_empty() {
        return Err(Error::user(if deleting {
            "Keep budgets and lines that have revisions, carried funds or open procurement commitments."
        } else {
            "Cannot close, reset or cancel a budget with open procurement reservations or Purchase Order commitments. Release or carry them forward first."
        }));
    }
    Ok(())
}

async fn set_budget_state(
    this: &RecordSet<AccountBudget>,
    tx: &mut Transaction,
    target: &str,
) -> Result<()> {
    this.as_records().check_access(tx, Operation::Write).await?;
    tx.flush().await?;
    let mut ids = this.as_records().ids();
    ids.sort_unstable();
    ids.dedup();
    if ids.is_empty() {
        return Ok(());
    }
    let locked = tx
        .query(
            "SELECT id::int8, state::text FROM account_budget \
             WHERE id = ANY($1::int8[]) ORDER BY id FOR UPDATE",
            &[&ids],
        )
        .await?;
    let mut requires_manager = false;
    for row in &locked {
        let bid: i64 = row.try_get(0).map_err(db)?;
        let cur: String = row.try_get(1).map_err(db)?;
        requires_manager |= matches!(cur.as_str(), "validate" | "done");
        let allowed = match target {
            "confirm" => cur == "draft",
            "validate" => matches!(cur.as_str(), "draft" | "confirm"),
            "done" => cur == "validate",
            "reopen" => cur == "done",
            "cancel" => matches!(cur.as_str(), "draft" | "confirm" | "validate"),
            "draft" => matches!(cur.as_str(), "confirm" | "cancel" | "validate"),
            _ => false,
        };
        if !allowed {
            return Err(Error::user(format!(
                "Cannot transition budget {bid} from '{cur}' to '{target}'."
            )));
        }
    }
    if requires_manager
        && !this.env().su()
        && !tx
            .has_group(this.env(), "account.group_account_manager")
            .await?
    {
        return Err(Error::access(
            "Only an Accounting Manager can close, reopen, reset or cancel an approved budget.",
        ));
    }
    let target = if target == "reopen" {
        "validate"
    } else {
        target
    };
    if matches!(target, "draft" | "cancel" | "done") {
        check_budget_exposure(tx, &ids, &[], false).await?;
    }
    let uid = this.env().uid();
    tx.execute(
        "UPDATE account_budget SET state = $2, write_uid = $3, write_date = now() AT TIME ZONE 'UTC' \
         WHERE id = ANY($1::int8[])",
        &[&ids, &target, &uid],
    )
    .await?;
    tx.invalidate_records(this.as_records(), Some(&["state"]))
        .await
}

/// `account.budget.line`: one budgetary control line keyed by GL account, Cost Center (or parent
/// Cost Center Group), and/or CIP Asset with original/revised/released/committed/actual columns.
#[model(
    name = "account.budget.line",
    inherit = [crate::feature_gates::AccountingFeatureMixin],
    description = "Budget Line",
    order = "date_from, id",
    check_company_auto = true,
    company_access = direct(field = "company_id", branch = "exact", empty = "deny"),
    constraints = [("_gl_scope", "CHECK (account_id IS NULL OR account_group_id IS NULL)", "Choose a single G/L account or a budget account group.")],
    indexes = [
        ("_company_period", "(company_id, date_from, date_to)"),
    ],
)]
pub struct AccountBudgetLine {
    /// Owning budget.
    #[field(
        many2one,
        comodel = "account.budget",
        required = true,
        ondelete = "cascade",
        string = "Budget"
    )]
    pub budget_id: Option<RecId>,
    /// Owning company.
    #[field(
        many2one,
        comodel = "res.company",
        related = "budget_id.company_id",
        store = true,
        string = "Company"
    )]
    pub company_id: Option<RecId>,
    /// Company currency.
    #[field(
        many2one,
        comodel = "res.currency",
        related = "company_id.currency_id",
        store = true,
        string = "Currency"
    )]
    pub currency_id: Option<RecId>,
    /// Budgetary position label.
    #[field(char, required = true, string = "Budgetary Position")]
    pub name: Option<Arc<str>>,
    /// General ledger account tracked.
    #[field(
        many2one,
        comodel = "account.account",
        check_company = true,
        ondelete = "restrict",
        string = "Account"
    )]
    pub account_id: Option<RecId>,
    /// Pool over the selected G/L accounts, with one shared allocation.
    #[field(
        many2one,
        comodel = "account.budget.account.group",
        check_company = true,
        ondelete = "restrict",
        index = "btree_not_null",
        string = "Budget Account Group"
    )]
    pub account_group_id: Option<RecId>,
    /// Cost Center (or Cost Center Group parent) tracked.
    #[field(
        many2one,
        comodel = "account.analytic.account",
        check_company = true,
        ondelete = "restrict",
        string = "Cost Center"
    )]
    pub analytic_account_id: Option<RecId>,
    /// Additional analytic plans restricting this line. All selected accounts must match the same fact.
    #[field(
        many2many,
        comodel = "account.analytic.account",
        relation = "account_budget_line_dimension",
        column1 = "budget_line_id",
        column2 = "account_id",
        ondelete = "restrict",
        check_company = true,
        string = "Additional dimensions"
    )]
    pub dimension_account_ids: Vec<RecId>,
    /// Optional CIP / Capital Project asset tracked (for CAPEX budgets).
    #[field(
        many2one,
        comodel = "account.asset",
        check_company = true,
        ondelete = "restrict",
        string = "CIP Project"
    )]
    pub asset_id: Option<RecId>,
    /// Line period start date.
    #[field(date, required = true, string = "Start Date")]
    pub date_from: Option<Date>,
    /// Line period end date.
    #[field(date, required = true, string = "End Date")]
    pub date_to: Option<Date>,
    /// Initial approved baseline budget.
    #[field(
        monetary,
        currency_field = "currency_id",
        default = 0,
        string = "Original Budget"
    )]
    pub original_amount: Decimal,
    /// Net cumulative approved amendments (supplements, returns, transfers, carryforwards).
    #[field(
        monetary,
        currency_field = "currency_id",
        readonly = true,
        default = 0,
        string = "Revisions"
    )]
    pub revision_amount: Decimal,
    /// Current total budget (`original_amount + revision_amount`).
    #[field(monetary, currency_field = "currency_id", string = "Current Budget")]
    pub planned_amount: Decimal,
    /// Percentage of Current Budget released for spending (default 100%).
    #[field(float, digits = (16, 2), default = 100, string = "Release %")]
    pub release_pct: Decimal,
    /// Spendable budget released for Availability Control checks.
    #[field(
        monetary,
        currency_field = "currency_id",
        default = 0,
        string = "Released Budget"
    )]
    pub released_amount: Decimal,
    /// Estimated demand on approved purchase requests still awaiting a confirmed order.
    #[field(
        monetary,
        currency_field = "currency_id",
        readonly = true,
        default = 0,
        string = "Reserved (Request)"
    )]
    pub reserved_amount: Decimal,
    /// Open unbilled Purchase Order commitments consuming this budget line.
    #[field(
        monetary,
        currency_field = "currency_id",
        readonly = true,
        default = 0,
        string = "Committed (PO)"
    )]
    pub committed_amount: Decimal,
    /// Actual posted spend/revenue achieved in period.
    #[field(
        monetary,
        currency_field = "currency_id",
        readonly = true,
        default = 0,
        string = "Actual (Posted)"
    )]
    pub practical_amount: Decimal,
    /// Total consumed budget (`reserved_amount + committed_amount + practical_amount`).
    #[field(
        monetary,
        currency_field = "currency_id",
        compute = "_compute_availability",
        string = "Assigned"
    )]
    pub assigned_amount: Decimal,
    /// Remaining spendable budget (`released_amount - committed_amount - practical_amount`).
    #[field(
        monetary,
        currency_field = "currency_id",
        compute = "_compute_availability",
        string = "Available"
    )]
    pub available_amount: Decimal,
    /// Pro-rata theoretical target as of today.
    #[field(
        monetary,
        currency_field = "currency_id",
        readonly = true,
        string = "Theoretical Amount"
    )]
    pub theoretical_amount: Decimal,
    /// Utilization / achievement percentage.
    #[field(float, digits = (16, 2), readonly = true, string = "Utilization %")]
    pub percentage: Decimal,
    /// Current AVC health status.
    #[field(
        selection,
        selection = [
            ("ok", "Within Budget"),
            ("warning", "Warning"),
            ("exceeded", "Exceeded"),
        ],
        required = true,
        readonly = true,
        default = "ok",
        string = "AVC Status"
    )]
    pub avc_status: Option<Arc<str>>,
}

async fn check_budget_periods(tx: &mut Transaction, budgets: &[i64], lines: &[i64]) -> Result<()> {
    let invalid = if budgets.is_empty() {
        tx.query(
            "SELECT 1 FROM account_budget_line l JOIN account_budget b ON b.id=l.budget_id
             WHERE l.id=ANY($1::bigint[]) AND (l.date_from > l.date_to
               OR l.date_from < b.date_from OR l.date_to > b.date_to) LIMIT 1",
            &[&lines],
        )
        .await?
    } else {
        tx.query(
            "SELECT 1 FROM account_budget b LEFT JOIN account_budget_line l ON l.budget_id=b.id
             WHERE b.id=ANY($1::bigint[]) AND (b.date_to < b.date_from OR l.date_from > l.date_to
               OR l.date_from < b.date_from OR l.date_to > b.date_to) LIMIT 1",
            &[&budgets],
        )
        .await?
    };
    if !invalid.is_empty() {
        return Err(Error::validation(
            "Choose a start date on or before the end date and keep each line inside its budget period.",
        ));
    }
    Ok(())
}

#[methods(AccountBudgetLine, addon = "account")]
impl AccountBudgetLine {
    #[constrains("budget_id", "date_from", "date_to")]
    async fn _check_period(
        this: &RecordSet<AccountBudgetLine>,
        tx: &mut Transaction,
    ) -> Result<()> {
        tx.flush_model(this.as_records().model_id()).await?;
        check_budget_periods(tx, &[], &this.ids()).await
    }

    #[constrains("account_group_id", "budget_id")]
    async fn _bind_account_group(
        this: &RecordSet<AccountBudgetLine>,
        tx: &mut Transaction,
    ) -> Result<()> {
        if this
            .mapped(tx, AccountBudgetLine::ACCOUNT_GROUP_ID)
            .await?
            .iter()
            .all(Option::is_none)
        {
            return Ok(());
        }
        tx.flush_model(this.as_records().model_id()).await?;
        account_group::bind(tx, &this.ids()).await
    }
    #[constrains("company_id", "analytic_account_id", "dimension_account_ids")]
    async fn _check_dimension_filters(
        this: &RecordSet<AccountBudgetLine>,
        tx: &mut Transaction,
    ) -> Result<()> {
        let invalid=tx.query("SELECT l.id FROM account_budget_line l WHERE l.id=ANY($1::bigint[])
            AND EXISTS (SELECT 1 FROM account_budget_line_dimension d WHERE d.budget_line_id=l.id)
            AND EXISTS (
                SELECT a.plan_id FROM (
                    SELECT d.account_id AS id FROM account_budget_line_dimension d WHERE d.budget_line_id=l.id
                    UNION ALL SELECT l.analytic_account_id WHERE l.analytic_account_id IS NOT NULL
                ) required JOIN account_analytic_account a ON a.id=required.id JOIN account_analytic_plan p ON p.id=a.plan_id
                GROUP BY a.plan_id HAVING count(*)>1 OR bool_or(a.company_id IS DISTINCT FROM l.company_id
                    OR p.company_id IS NOT NULL AND p.company_id<>l.company_id OR p.default_applicability='unavailable')
            ) LIMIT 1",&[&this.as_records().ids()]).await?;
        if !invalid.is_empty() {
            return Err(Error::validation(
                "Choose at most one account per available analytic dimension in the budget's company.",
            ));
        }
        Ok(())
    }

    #[method(override)]
    async fn default_get(
        this: &RecordSet<AccountBudgetLine>,
        tx: &mut Transaction,
        names: Vec<String>,
        sup: Super,
    ) -> Result<erp_sdk::ValueMap> {
        let mut values: erp_sdk::ValueMap =
            sup.call(tx, this.as_records(), (names.clone(),)).await?;
        let need_from = names.iter().any(|n| n == "date_from") && !values.contains_key("date_from");
        let need_to = names.iter().any(|n| n == "date_to") && !values.contains_key("date_to");
        if need_from || need_to {
            let cid = this.env().company_id()?;
            let (start, end) = resolve_default_year_bounds(tx, this.env(), cid).await?;
            if need_from {
                values.insert("date_from".to_owned(), Value::Date(start));
            }
            if need_to {
                values.insert("date_to".to_owned(), Value::Date(end));
            }
        }
        Ok(values)
    }

    #[method(override)]
    async fn create(
        this: &RecordSet<AccountBudgetLine>,
        tx: &mut Transaction,
        mut vals_list: Vec<RawVals>,
        sup: Super,
    ) -> Result<Records> {
        for vals in &mut vals_list {
            if !this.env().su() {
                if decimal_cell(vals.get("revision_amount")).is_some_and(|v| !v.is_zero()) {
                    return Err(Error::user(
                        "Only an approved amendment can revise the budget.",
                    ));
                }
                vals.insert("revision_amount".into(), Cell::Decimal(Decimal::ZERO));
            }
            normalize_budget_line_vals(vals);
            let budget_id = match vals.get("budget_id") {
                Some(Cell::Id(id)) => Some(*id),
                None => match this.env().context().get("default_budget_id") {
                    Some(Value::Int(id)) => Some(id),
                    _ => None,
                },
                _ => None,
            };
            if let Some(id) = budget_id {
                for (field, key) in [
                    ("date_from", "default_date_from"),
                    ("date_to", "default_date_to"),
                ] {
                    if !vals.contains(field) && !this.env().context().contains(key) {
                        let budget = this.env().records("account.budget")?.browse([id])?;
                        vals.insert(field.into(), budget.cell(tx, field).await?);
                    }
                }
            }
        }
        tx.savepoint(async move |tx| {
            let created: Records = sup.call(tx, this.as_records(), (vals_list,)).await?;
            // Include owners supplied by a nested command or a context default.
            require_editable_budget(tx, &created).await?;
            Ok(created)
        })
        .await
    }

    #[method(override)]
    async fn write(
        this: &RecordSet<AccountBudgetLine>,
        tx: &mut Transaction,
        vals: RawVals,
        sup: Super,
    ) -> Result<()> {
        // Reloading the same external ID may repeat the parent link. Only an actual
        // change would move a line and its commitments into a different budget.
        if let Some(parent) = vals.get("budget_id")
            && this
                .as_records()
                .cells(tx, "budget_id")
                .await?
                .iter()
                .any(|current| current != parent)
        {
            return Err(Error::user(
                "Budget lines cannot be transferred between budgets.",
            ));
        }
        if !this.env().su() && vals.contains("revision_amount") {
            return Err(Error::user(
                "Only an approved amendment can revise the budget.",
            ));
        }
        let lines = this.as_records();
        require_editable_budget(tx, lines).await?;
        let from_planned = vals.contains("planned_amount") && !vals.contains("original_amount");
        let from_original = vals.contains("original_amount") || vals.contains("revision_amount");
        let release = !vals.contains("released_amount");
        if lines.is_empty() || !(from_planned || from_original || vals.contains("release_pct")) {
            return sup.call(tx, lines, (vals,)).await;
        }
        let (): () = sup.call(tx, lines, (vals,)).await?;
        tx.flush_model(lines.model_id()).await?;
        // A multi-edit can span lines with different revisions, release rates and currencies.
        tx.execute(
            "UPDATE account_budget_line l SET
                 original_amount = CASE WHEN $2 THEN planned_amount - revision_amount ELSE original_amount END,
                 planned_amount = CASE WHEN $2 THEN planned_amount ELSE original_amount + revision_amount END,
                 released_amount = CASE WHEN $3 THEN ROUND(
                    (CASE WHEN $2 THEN planned_amount ELSE original_amount + revision_amount END)
                    * release_pct / 100.0, COALESCE(cur.decimal_places, 2)) ELSE released_amount END
             FROM res_currency cur WHERE cur.id=l.currency_id AND l.id=ANY($1::bigint[])",
            &[&lines.ids(), &from_planned, &release],
        ).await?;
        tx.invalidate_records(
            lines,
            Some(&[
                "original_amount",
                "planned_amount",
                "released_amount",
                "available_amount",
            ]),
        )
        .await?;
        let budgets = lines.related(tx, "budget_id").await?;
        tx.invalidate_records(
            &budgets,
            Some(&[
                "total_original",
                "total_planned",
                "total_released",
                "total_available",
            ]),
        )
        .await
    }

    #[method(override)]
    async fn unlink(
        this: &RecordSet<AccountBudgetLine>,
        tx: &mut Transaction,
        sup: Super,
    ) -> Result<()> {
        require_editable_budget(tx, this.as_records()).await?;
        this.as_records()
            .check_access(tx, Operation::Unlink)
            .await?;
        this.as_records().lock_for_update(tx, true).await?;
        check_budget_exposure(tx, &[], &this.ids(), true).await?;
        sup.call(tx, this.as_records(), ()).await
    }

    #[compute(depends = ["released_amount", "reserved_amount", "committed_amount", "practical_amount"])]
    fn _compute_availability(batch: &mut Batch<'_, AccountBudgetLine>) -> Result<()> {
        for i in batch.indices() {
            let released = batch.get(i, AccountBudgetLine::RELEASED_AMOUNT)?;
            let reserved = batch.get(i, AccountBudgetLine::RESERVED_AMOUNT)?;
            let committed = batch.get(i, AccountBudgetLine::COMMITTED_AMOUNT)?;
            let practical = batch.get(i, AccountBudgetLine::PRACTICAL_AMOUNT)?;
            let assigned = reserved + committed + practical;
            batch.set(i, AccountBudgetLine::ASSIGNED_AMOUNT, assigned)?;
            batch.set(i, AccountBudgetLine::AVAILABLE_AMOUNT, released - assigned)?;
        }
        Ok(())
    }
}

async fn require_editable_budget(tx: &mut Transaction, lines: &Records) -> Result<()> {
    if lines.env().su() || lines.is_empty() {
        return Ok(());
    }
    let budgets = lines.related(tx, "budget_id").await?;
    budgets.check_access(tx, Operation::Write).await?;
    budgets.lock_for_update(tx, true).await?;
    if budgets.cells(tx, "state").await?.iter().any(
        |state| matches!(state, Cell::Str(value) if matches!(value.as_ref(), "validate" | "done")),
    ) {
        return Err(Error::user(
            "Lines of an approved or closed budget cannot be changed directly. Submit a Budget Amendment.",
        ));
    }
    // An older approval snapshot must retry if it missed a new or removed line.
    tx.execute(
        "UPDATE account_budget SET write_date = write_date WHERE id = ANY($1::bigint[])",
        &[&budgets.ids()],
    )
    .await?;
    Ok(())
}

fn decimal_cell(cell: Option<&Cell>) -> Option<Decimal> {
    match cell {
        Some(Cell::Decimal(d)) => Some(*d),
        Some(Cell::Int(i)) => Some(Decimal::from(*i)),
        _ => None,
    }
}

fn normalize_budget_line_vals(vals: &mut RawVals) {
    let orig = decimal_cell(vals.get("original_amount"));
    let planned = decimal_cell(vals.get("planned_amount"));
    let rev = decimal_cell(vals.get("revision_amount")).unwrap_or(Decimal::ZERO);
    let release_pct = decimal_cell(vals.get("release_pct")).unwrap_or(Decimal::from(100));

    let (final_orig, final_planned) = match (orig, planned) {
        (Some(o), None) => (o, o + rev),
        (None, Some(p)) if rev.is_zero() => (p, p),
        (None, Some(p)) => (p - rev, p),
        (Some(o), Some(p)) if o.is_zero() && rev.is_zero() && !p.is_zero() => (p, p),
        (Some(o), Some(_)) => (o, o + rev),
        (None, None) => (Decimal::ZERO, rev),
    };
    vals.insert("original_amount".into(), Cell::Decimal(final_orig));
    vals.insert("planned_amount".into(), Cell::Decimal(final_planned));
    vals.insert("release_pct".into(), Cell::Decimal(release_pct));
    if decimal_cell(vals.get("released_amount")).is_none() {
        let released = (final_planned * release_pct / Decimal::from(100)).round_dp(2);
        vals.insert("released_amount".into(), Cell::Decimal(released));
    }
}

#[cfg(test)]
mod tests {
    use super::compute_budget_line_metrics;
    use erp_sdk::{Date, Decimal};
    use std::str::FromStr;

    #[test]
    fn budget_metrics_compute_exact_prorata_theoretical_and_percentage() {
        let d_from = Date::from_ymd(2026, 1, 1).unwrap();
        let d_to = Date::from_ymd(2026, 1, 10).unwrap(); // 10 days inclusive
        let today = Date::from_ymd(2026, 1, 5).unwrap(); // 5 days elapsed => 50%
        let planned = Decimal::from_str("1000.00").unwrap();
        let practical = Decimal::from_str("400.00").unwrap();
        let (theoretical, pct) =
            compute_budget_line_metrics(planned, practical, d_from, d_to, today);
        assert_eq!(theoretical, Decimal::from_str("500.00").unwrap());
        assert_eq!(pct, Decimal::from_str("80.00").unwrap());
    }
}
