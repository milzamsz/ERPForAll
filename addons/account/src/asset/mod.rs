// SPDX-License-Identifier: MIT OR Apache-2.0
//! Fixed Assets, Asset Classes, Construction in Progress (CIP), Multi-Receiver Settlement,
//! Periodic Depreciation Runs, and Asset Disposal.

pub mod cip;
pub(crate) mod history;
pub mod settlement;
pub(crate) mod undo;

use erp_sdk::Operation;
use erp_sdk::prelude::*;

use crate::fiscal::calendar::{FiscalYearEnd, add_months};
use crate::fiscal::settings::FiscalCalendar;
use crate::moves::post_moves;

/// What the board and the entries of an asset are built from: fixed once it is confirmed.
const TERMS: [&str; 17] = [
    "account_asset_id",
    "account_depreciation_expense_id",
    "account_depreciation_id",
    "acquisition_date",
    "first_depreciation_date",
    "opening_depreciation",
    "asset_type",
    "category_id",
    "company_id",
    "journal_id",
    "method",
    "method_number",
    "method_period",
    "method_progress_factor",
    "original_value",
    "prorata_temporis",
    "salvage_value",
];

/// Installments that one click on a depreciation run posts, so that its transaction stays bounded.
const MAX_LINES_PER_RUN: i64 = 500;

/// One row of a computed depreciation schedule.
#[derive(Debug, Clone, PartialEq, Eq)]
struct DepreciationRow {
    date: Date,
    amount: Decimal,
    cumulative: Decimal,
    remaining: Decimal,
}

/// The share of its first period in which an asset bought on `start` is in use, with 30 days to a
/// month. Periods of several months follow the fiscal year.
fn first_period_share(year_end: FiscalYearEnd, start: Date, months: i32) -> Result<Decimal> {
    let months = months.max(1);
    let period = year_end.period_of(start)?;
    let days = (30 - (start.days() - period.date_from.days())).clamp(1, 30);
    let whole = months - 1 - (period.number as i32 - 1) % months; // a period number is 1..=12
    Ok(Decimal::from(days + 30 * whole) / Decimal::from(30 * months))
}

/// The installments still to post after `posted` ones, straight line or declining balance.
/// `depreciable` is the amount left and `first` the share of the first period in use: below 1 that
/// installment is smaller and one more follows at the end. The amounts add up to `depreciable`.
#[allow(clippy::too_many_arguments)]
fn build_depreciation_schedule(
    depreciable: Decimal,
    start_date: Date,
    periods: i32,
    months_per_period: i32,
    degressive: bool,
    factor: Decimal,
    first: Decimal,
    posted: i32,
    scale: u32,
) -> Result<Vec<DepreciationRow>> {
    if depreciable <= Decimal::ZERO {
        return Err(Error::user(
            "Depreciable value (Original Value minus Salvage Value) must be greater than zero.",
        ));
    }
    if periods <= 0 || periods > 600 {
        return Err(Error::user(
            "Number of depreciations must be between 1 and 600.",
        ));
    }
    if months_per_period <= 0 || months_per_period > 120 {
        return Err(Error::user("Months per period must be between 1 and 120."));
    }
    let prorated = first < Decimal::ONE;
    let last = (periods + i32::from(prorated)).max(posted + 1);
    // whole periods that the amount left has to cover
    let left = Decimal::from(periods - posted)
        + if prorated && posted > 0 {
            Decimal::ONE - first
        } else {
            Decimal::ZERO
        };
    let mut rows = Vec::new();
    let mut remaining = depreciable.round_dp(scale);
    let mut cumulative = Decimal::ZERO;
    let linear = if left > Decimal::ZERO {
        remaining / left
    } else {
        remaining
    };

    for i in posted + 1..=last {
        let amount = if i == last {
            remaining
        } else {
            let whole = if degressive {
                (remaining * factor).max(remaining / Decimal::from(last - i + 1))
            } else {
                linear
            };
            let share = if i == 1 { first } else { Decimal::ONE };
            (whole * share).round_dp(scale).min(remaining)
        };
        cumulative += amount;
        remaining -= amount;
        rows.push(DepreciationRow {
            // counted from the start, so a board from the 31st does not stay on the 28th
            date: add_months(start_date, (i - 1) * months_per_period)?,
            amount,
            cumulative,
            remaining,
        });
    }
    Ok(rows)
}

/// Refuses, for a caller, a new record that is not a draft or that carries one of the `engine`
/// fields; the defaults a form sends back (nothing, zero) pass.
fn refuse_engine_values(
    env: &Env,
    vals_list: &[RawVals],
    engine: &[&str],
    message: &str,
) -> Result<()> {
    if env.su() {
        return Ok(());
    }
    crate::moves::refuse_context_defaults(env, &["state"])?;
    crate::moves::refuse_context_defaults(env, engine)?;
    let draft = Cell::Str("draft".into());
    for vals in vals_list {
        if vals.get("state").is_some_and(|state| *state != draft)
            || engine.iter().filter_map(|f| vals.get(f)).any(|value| {
                !matches!(value, Cell::Null | Cell::Bool(false) | Cell::Int(0))
                    && *value != Cell::Decimal(Decimal::ZERO)
            })
        {
            return Err(Error::user(message));
        }
    }
    Ok(())
}

pub(crate) fn db(err: impl std::fmt::Display) -> Error {
    Error::db(format!("Asset query failed: {err}"))
}

async fn currency_scale(tx: &mut Transaction, currency_id: i64) -> Result<u32> {
    let rows = tx
        .query(
            "SELECT decimal_places::int4 FROM res_currency WHERE id = $1",
            &[&currency_id],
        )
        .await?;
    let scale_i32: i32 = rows
        .first()
        .ok_or_else(|| Error::missing(format!("Currency {currency_id} not found.")))?
        .try_get(0)
        .map_err(db)?;
    u32::try_from(scale_i32)
        .map_err(|_| Error::validation(format!("Invalid currency decimal_places {scale_i32}.")))
}

/// What an asset has lost in value so far: the depreciation before its board and what is posted.
async fn depreciated(tx: &mut Transaction, asset: i64) -> Result<Decimal> {
    let rows = tx
        .query(
            "SELECT COALESCE(a.opening_depreciation, 0) \
                    + COALESCE((SELECT SUM(l.amount) FROM account_asset_depreciation_line l \
                                WHERE l.asset_id = a.id AND l.state = 'posted'), 0) \
             FROM account_asset a WHERE a.id = $1",
            &[&asset],
        )
        .await?;
    rows.first()
        .ok_or_else(|| Error::missing("Fixed asset no longer exists."))?
        .try_get(0)
        .map_err(db)
}

/// Rebuilds the draft installments after the cost of an asset changed; none are left when the
/// depreciation so far covers the cost.
async fn rebuild_board(tx: &mut Transaction, asset: &RecordSet<AccountAsset>) -> Result<()> {
    let id = asset.as_records().ids()[0];
    let taken = depreciated(tx, id).await?;
    let left: Decimal = tx
        .query(
            "SELECT original_value - COALESCE(salvage_value, 0) FROM account_asset WHERE id = $1",
            &[&id],
        )
        .await?[0]
        .try_get(0)
        .map_err(db)?;
    if left > taken
        && !matches!(asset.as_records().cell(tx, "method").await?, Cell::Str(v) if v.as_ref() == "none")
    {
        return AccountAsset::action_compute_depreciation_board(asset, tx).await;
    }
    tx.execute(
        "DELETE FROM account_asset_depreciation_line WHERE asset_id = $1 AND state = 'draft'",
        &[&id],
    )
    .await?;
    tx.invalidate_records(
        asset.as_records(),
        Some(&["depreciation_line_ids", "value_residual"]),
    )
    .await
}

/// `account.asset.category`: reusable Asset Class defining accounts, CIP vs depreciable behavior,
/// and default depreciation parameters.
#[model(
    name = "account.asset.category",
    inherit = [crate::feature_gates::AccountingFeatureMixin],
    description = "Asset Class",
    order = "code, name, id",
    check_company_auto = true,
    company_access = direct(field = "company_id", branch = "exact", empty = "deny"),
    keys = [key(
        name = "_unique_company_code",
        fields = ["company_id", "code"],
        message = "Asset Class code must be unique per company."
    )]
)]
pub struct AccountAssetCategory {
    /// Asset class name (e.g. "Machinery & Equipment", "Construction in Progress").
    #[field(char, required = true, string = "Asset Class Name")]
    pub name: Option<Arc<str>>,
    /// Short class code (e.g. "CLS-MACH", "CLS-CIP").
    #[field(char, required = true, index = true, string = "Code")]
    pub code: Option<Arc<str>>,
    /// Owning company.
    #[field(many2one, comodel = "res.company", required = true, string = "Company")]
    pub company_id: Option<RecId>,
    /// Depreciable fixed asset class vs Construction in Progress (zero depreciation).
    #[field(
        selection,
        selection = [
            ("normal", "Depreciable Fixed Asset"),
            ("cip", "Construction in Progress (CIP)"),
        ],
        required = true,
        default = "normal",
        string = "Class Type"
    )]
    pub asset_type: Option<Arc<str>>,
    /// Default journal for asset entries.
    #[field(
        many2one,
        comodel = "account.journal",
        required = true,
        check_company = true,
        ondelete = "restrict",
        string = "Journal"
    )]
    pub journal_id: Option<RecId>,
    /// Fixed Asset or CIP Balance Sheet GL account.
    #[field(
        many2one,
        comodel = "account.account",
        required = true,
        check_company = true,
        ondelete = "restrict",
        string = "Asset / CIP Account"
    )]
    pub account_asset_id: Option<RecId>,
    /// Accumulated Depreciation account (required for depreciable classes).
    #[field(
        many2one,
        comodel = "account.account",
        check_company = true,
        ondelete = "restrict",
        string = "Accumulated Depreciation Account"
    )]
    pub account_depreciation_id: Option<RecId>,
    /// Depreciation Expense account (required for depreciable classes).
    #[field(
        many2one,
        comodel = "account.account",
        check_company = true,
        ondelete = "restrict",
        string = "Depreciation Expense Account"
    )]
    pub account_depreciation_expense_id: Option<RecId>,
    /// Gain / Loss on Disposal account.
    #[field(
        many2one,
        comodel = "account.account",
        check_company = true,
        ondelete = "restrict",
        string = "Disposal Gain/Loss Account"
    )]
    pub account_disposal_gain_loss_id: Option<RecId>,
    /// Default depreciation method.
    #[field(
        selection,
        selection = [
            ("linear", "Straight Line"),
            ("degressive", "Declining Balance"),
            ("none", "No Depreciation"),
        ],
        required = true,
        default = "linear",
        string = "Method"
    )]
    pub method: Option<Arc<str>>,
    /// Default number of depreciation periods.
    #[field(
        integer,
        required = true,
        default = 60,
        string = "Number of Depreciations"
    )]
    pub method_number: i32,
    /// Months per depreciation period.
    #[field(integer, required = true, default = 1, string = "Months per Period")]
    pub method_period: i32,
    /// Declining balance factor.
    #[field(float, digits = (16, 4), default = 0.30, string = "Declining Factor")]
    pub method_progress_factor: Decimal,
    /// Pro-rata temporis first-period proration.
    #[field(boolean, default = false, string = "Pro-Rata Temporis")]
    pub prorata_temporis: bool,
    /// Active flag.
    #[field(boolean, default = true, string = "Active")]
    pub active: bool,
}

#[methods(AccountAssetCategory, addon = "account")]
impl AccountAssetCategory {
    #[method(override)]
    async fn default_get(
        this: &RecordSet<AccountAssetCategory>,
        tx: &mut Transaction,
        names: Vec<String>,
        sup: Super,
    ) -> Result<erp_sdk::ValueMap> {
        let mut values: erp_sdk::ValueMap =
            sup.call(tx, this.as_records(), (names.clone(),)).await?;
        if let Some(cid) = this.env().company_id()? {
            if names.iter().any(|n| n == "company_id") && !values.contains_key("company_id") {
                values.insert("company_id".to_owned(), Value::Int(cid));
            }
            if names.iter().any(|n| n == "journal_id") && !values.contains_key("journal_id") {
                let rows = tx
                    .query(
                        "SELECT id::int8 FROM account_journal \
                         WHERE company_id = $1 AND type = 'general' AND active = true \
                         ORDER BY sequence, id LIMIT 1",
                        &[&cid],
                    )
                    .await?;
                if let Some(jid) = rows.first().and_then(|r| r.try_get::<_, i64>(0).ok()) {
                    values.insert("journal_id".to_owned(), Value::Int(jid));
                }
            }
        }
        Ok(values)
    }
}

/// `account.asset`: fixed asset or Construction in Progress (CIP) asset with depreciation
/// schedules, CIP cost accumulation, multi-receiver capitalization, and disposal.
#[model(
    name = "account.asset",
    inherit = [crate::feature_gates::AccountingFeatureMixin],
    description = "Fixed Asset",
    order = "acquisition_date desc, id desc",
    check_company_auto = true,
    company_access = direct(field = "company_id", branch = "exact", empty = "deny")
)]
pub struct AccountAsset {
    /// Asset name (e.g. "Delivery Van #1", "Factory Line B — CIP").
    #[field(char, required = true, string = "Asset Name")]
    pub name: Option<Arc<str>>,
    /// Optional asset number / tag (e.g. "AST-2026-001", "CIP-2026-001").
    #[field(char, index = true, string = "Asset Number")]
    pub code: Option<Arc<str>>,
    /// Asset class template.
    #[field(
        many2one,
        comodel = "account.asset.category",
        check_company = true,
        ondelete = "restrict",
        string = "Asset Class"
    )]
    pub category_id: Option<RecId>,
    /// Depreciable fixed asset vs Construction in Progress (never depreciates until settled).
    #[field(
        selection,
        selection = [
            ("normal", "Fixed Asset"),
            ("cip", "Construction in Progress (CIP)"),
        ],
        required = true,
        default = "normal",
        index = true,
        string = "Asset Type"
    )]
    pub asset_type: Option<Arc<str>>,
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
    /// Cost Center charged when posting depreciation entries for this asset.
    #[field(
        many2one,
        comodel = "account.analytic.account",
        check_company = true,
        ondelete = "set null",
        string = "Cost Center"
    )]
    pub analytic_account_id: Option<RecId>,
    #[field(json, string = "Analytic distribution")]
    pub analytic_distribution: Option<erp_sdk::serde_json::Value>,
    /// Originating CIP asset when this fixed asset was capitalized via CIP settlement.
    #[field(
        many2one,
        comodel = "account.asset",
        check_company = true,
        readonly = true,
        ondelete = "set null",
        string = "Source CIP Project"
    )]
    pub source_cip_id: Option<RecId>,
    /// Lifecycle status.
    #[field(
        selection,
        selection = [
            ("draft", "Draft"),
            ("cip", "Under Construction"),
            ("open", "Running"),
            ("settled", "Settled"),
            ("disposed", "Disposed"),
            ("close", "Closed"),
        ],
        required = true,
        readonly = true,
        copy = false,
        default = "draft",
        string = "Status"
    )]
    pub state: Option<Arc<str>>,
    /// Acquisition / capitalization / depreciation start date.
    #[field(date, required = true, string = "Acquisition Date")]
    pub acquisition_date: Option<Date>,
    /// Purchase / original cost of the asset.
    #[field(monetary, currency_field = "currency_id", string = "Original Value")]
    pub original_value: Decimal,
    /// Salvage / non-depreciable residual value.
    #[field(
        monetary,
        currency_field = "currency_id",
        string = "Not Depreciable Value"
    )]
    pub salvage_value: Decimal,
    /// Booked depreciation brought forward before the first retained issued installment.
    #[field(
        monetary,
        currency_field = "currency_id",
        copy = false,
        string = "Opening Accumulated Depreciation",
        help = "Already booked in the opening journal. Enter this with the first remaining depreciation date. No entry is posted for this amount."
    )]
    pub opening_depreciation: Decimal,
    /// Opening cutover for a manually entered asset. Issued boards carry their own dates.
    #[field(
        date,
        copy = false,
        string = "First Remaining Depreciation Date",
        help = "Skip installments before this date. Keep the original acquisition date and the full number of periods."
    )]
    pub first_depreciation_date: Option<Date>,
    /// Remaining book value after opening and posted depreciation; for CIP, unsettled balance.
    #[field(
        monetary,
        currency_field = "currency_id",
        compute = "_compute_residual",
        string = "Book Value"
    )]
    pub value_residual: Decimal,
    /// Straight-line or declining-balance method.
    #[field(
        selection,
        selection = [
            ("linear", "Straight Line"),
            ("degressive", "Declining Balance"),
            ("none", "No Depreciation"),
        ],
        required = true,
        default = "linear",
        string = "Method"
    )]
    pub method: Option<Arc<str>>,
    /// Number of depreciation entries.
    #[field(
        integer,
        required = true,
        default = 5,
        string = "Number of Depreciations"
    )]
    pub method_number: i32,
    /// Duration of one period in months (1 = monthly, 12 = yearly).
    #[field(integer, required = true, default = 12, string = "Months per Period")]
    pub method_period: i32,
    /// Declining balance factor (e.g. 0.30 = 30%).
    #[field(float, digits = (16, 4), default = 0.30, string = "Declining Factor")]
    pub method_progress_factor: Decimal,
    /// Prorate the first depreciation period from the acquisition date to the end of the period.
    #[field(
        boolean,
        default = false,
        string = "Pro-Rata Temporis",
        help = "The first installment covers the acquisition date to the end of its period, with 30 days to a month, and one more installment takes the rest at the end. Periods of several months follow the fiscal year."
    )]
    pub prorata_temporis: bool,
    /// Journal used to post depreciation, settlement, and disposal entries.
    #[field(
        many2one,
        comodel = "account.journal",
        required = true,
        check_company = true,
        ondelete = "restrict",
        string = "Journal"
    )]
    pub journal_id: Option<RecId>,
    /// Fixed Asset or CIP balance sheet account.
    #[field(
        many2one,
        comodel = "account.account",
        required = true,
        check_company = true,
        ondelete = "restrict",
        string = "Fixed Asset / CIP Account"
    )]
    pub account_asset_id: Option<RecId>,
    /// Accumulated Depreciation account (credited on each depreciation entry; optional for CIP).
    #[field(
        many2one,
        comodel = "account.account",
        check_company = true,
        ondelete = "restrict",
        string = "Depreciation Account"
    )]
    pub account_depreciation_id: Option<RecId>,
    /// Depreciation Expense account (debited on each depreciation entry; optional for CIP).
    #[field(
        many2one,
        comodel = "account.account",
        check_company = true,
        ondelete = "restrict",
        string = "Expense Account"
    )]
    pub account_depreciation_expense_id: Option<RecId>,
    /// Gain / Loss on Disposal account.
    #[field(
        many2one,
        comodel = "account.account",
        check_company = true,
        ondelete = "restrict",
        string = "Disposal Gain/Loss Account"
    )]
    pub account_disposal_gain_loss_id: Option<RecId>,
    /// Disposal date when scrapped or sold; chosen before the disposal, else the day of it.
    #[field(
        date,
        copy = false,
        string = "Disposal Date",
        help = "The accounting date for Dispose / Scrap. Leave it empty to dispose of the asset today."
    )]
    pub disposal_date: Option<Date>,
    /// Disposal journal entry.
    #[field(
        many2one,
        comodel = "account.move",
        readonly = true,
        copy = false,
        ondelete = "set null",
        string = "Disposal Entry"
    )]
    pub disposal_move_id: Option<RecId>,
    /// Capital acquisition items associated with a historical asset. A shared item
    /// can document multiple purchased units without assigning its value twice.
    #[field(
        many2many,
        comodel = "account.move.line",
        relation = "account_asset_acquisition_item",
        column1 = "asset_id",
        column2 = "line_id",
        check_company = true,
        readonly = true,
        copy = false,
        ondelete = "restrict",
        string = "Original Acquisition Items"
    )]
    pub acquisition_line_ids: Vec<RecId>,
    /// Issued schedule and its original external identities, recorded by the adoption action.
    #[field(
        json,
        readonly = true,
        copy = false,
        string = "Original Depreciation Board"
    )]
    pub history_board: Option<erp_sdk::serde_json::Value>,
    /// Computed depreciation board lines.
    #[field(
        one2many,
        comodel = "account.asset.depreciation.line",
        inverse_name = "asset_id",
        string = "Depreciation Board"
    )]
    pub depreciation_line_ids: Vec<RecId>,
    /// Accumulated construction cost lines (for CIP assets).
    #[field(
        one2many,
        comodel = "account.asset.cip.line",
        inverse_name = "asset_id",
        readonly = true,
        string = "CIP Cost Accumulation"
    )]
    pub cip_line_ids: Vec<RecId>,
    /// Capitalization distribution rules configured for this CIP asset.
    #[field(
        one2many,
        comodel = "account.asset.settlement.rule",
        inverse_name = "asset_id",
        string = "CIP Settlement Rules"
    )]
    pub settlement_rule_ids: Vec<RecId>,
    /// Settlement documents executed from this CIP asset.
    #[field(
        one2many,
        comodel = "account.asset.settlement",
        inverse_name = "cip_asset_id",
        readonly = true,
        string = "CIP Settlements"
    )]
    pub settlement_ids: Vec<RecId>,
    /// Total accumulated CIP costs from posted vendor bills and journal entries.
    #[field(
        monetary,
        currency_field = "currency_id",
        compute = "_compute_cip_totals",
        string = "CIP Accumulated"
    )]
    pub cip_accumulated_amount: Decimal,
    /// Total CIP costs already settled / capitalized to fixed assets or cost centers.
    #[field(
        monetary,
        currency_field = "currency_id",
        compute = "_compute_cip_totals",
        string = "CIP Settled"
    )]
    pub cip_settled_amount: Decimal,
    /// Remaining unsettled CIP balance awaiting capitalization.
    #[field(
        monetary,
        currency_field = "currency_id",
        compute = "_compute_cip_totals",
        string = "CIP Unsettled"
    )]
    pub cip_unsettled_amount: Decimal,
}

async fn check_asset_assignment(
    tx: &mut Transaction,
    row: &Records,
    value: &erp_sdk::serde_json::Value,
    date: Date,
) -> Result<()> {
    let company = row.related(tx, "company_id").await?.int()?;
    let scalar = row
        .related(tx, "analytic_account_id")
        .await?
        .ids()
        .first()
        .copied();
    let shares = erp_addon_analytic::dimensions::parse_distribution(Some(value), scalar)?;
    erp_addon_analytic::dimensions::validate_distribution(
        tx,
        row.env(),
        company,
        date,
        &shares,
        erp_addon_analytic::dimensions::Usage::Assignment,
    )
    .await
}

#[methods(AccountAsset, addon = "account")]
impl AccountAsset {
    #[constrains(
        "opening_depreciation",
        "first_depreciation_date",
        "acquisition_date",
        "original_value",
        "salvage_value",
        "asset_type",
        "method"
    )]
    async fn _check_opening(this: &RecordSet<AccountAsset>, tx: &mut Transaction) -> Result<()> {
        tx.flush_model(this.as_records().model_id()).await?;
        let invalid = tx.query(
            "SELECT 1 FROM account_asset a WHERE a.id=ANY($1::bigint[]) AND a.history_board IS NULL
             AND (COALESCE(a.opening_depreciation,0)<>0 OR a.first_depreciation_date IS NOT NULL)
             AND (a.asset_type <> 'normal' OR a.method='none'
                 OR COALESCE(a.opening_depreciation,0)<=0
                 OR a.opening_depreciation > COALESCE(a.original_value,0) - COALESCE(a.salvage_value,0)
                 OR a.first_depreciation_date IS NULL OR a.first_depreciation_date <= a.acquisition_date)
             LIMIT 1",
            &[&this.ids()],
        ).await?;
        if !invalid.is_empty() {
            return Err(Error::validation(
                "For a depreciating fixed asset, enter opening depreciation above zero and at most cost less salvage, with a first remaining date after acquisition.",
            ));
        }
        Ok(())
    }

    #[constrains(
        "analytic_distribution",
        "analytic_account_id",
        "company_id",
        "acquisition_date"
    )]
    async fn _check_asset_dimensions(
        this: &RecordSet<AccountAsset>,
        tx: &mut Transaction,
    ) -> Result<()> {
        for asset in this.as_records().iter() {
            if let Cell::Json(value) = asset.cell(tx, "analytic_distribution").await? {
                let date = match asset.cell(tx, "acquisition_date").await? {
                    Cell::Date(date) => date,
                    _ => {
                        return Err(Error::validation(
                            "An acquisition date is required for analytic coding.",
                        ));
                    }
                };
                check_asset_assignment(tx, &asset, &value, date).await?;
            }
        }
        Ok(())
    }

    #[method(override)]
    async fn default_get(
        this: &RecordSet<AccountAsset>,
        tx: &mut Transaction,
        names: Vec<String>,
        sup: Super,
    ) -> Result<erp_sdk::ValueMap> {
        let mut values: erp_sdk::ValueMap =
            sup.call(tx, this.as_records(), (names.clone(),)).await?;
        let cid = this.env().company_id()?;
        if let Some(cid) = cid {
            if names.iter().any(|n| n == "company_id") && !values.contains_key("company_id") {
                values.insert("company_id".to_owned(), Value::Int(cid));
            }
            if names.iter().any(|n| n == "journal_id") && !values.contains_key("journal_id") {
                let rows = tx
                    .query(
                        "SELECT id::int8 FROM account_journal \
                         WHERE company_id = $1 AND type = 'general' AND active = true \
                         ORDER BY sequence, id LIMIT 1",
                        &[&cid],
                    )
                    .await?;
                if let Some(row) = rows.first() {
                    let jid: i64 = row.try_get(0).map_err(db)?;
                    values.insert("journal_id".to_owned(), Value::Int(jid));
                }
            }
        }
        if names.iter().any(|n| n == "acquisition_date") && !values.contains_key("acquisition_date")
        {
            let today = if let Some(cid) = cid {
                erp_addon_base::company_calendar::business_date(tx, cid).await?
            } else {
                this.env().context_today()?
            };
            values.insert("acquisition_date".to_owned(), Value::Date(today));
        }
        Ok(values)
    }

    /// Live `onchange` when selecting an Asset Class (`category_id`): copies its accounts,
    /// class type, journal, and depreciation parameters onto the draft asset immediately.
    #[onchange("category_id")]
    async fn _onchange_category_id(
        this: &RecordSet<AccountAsset>,
        tx: &mut Transaction,
    ) -> Result<OnchangeResult> {
        let entry = this.as_records();
        if let Cell::Str(state) = entry.cell(tx, "state").await?
            && state.as_ref() != "draft"
        {
            return Ok(OnchangeResult::none());
        }
        let cat_id = match entry.cell(tx, "category_id").await? {
            Cell::Null | Cell::Bool(false) => return Ok(OnchangeResult::none()),
            Cell::Id(id) => id,
            Cell::Int(id) => i64::from(id),
            other => {
                return Err(Error::validation(format!(
                    "category_id takes a record id, not {other:?}."
                )));
            }
        };
        let cat = this
            .env()
            .records("account.asset.category")?
            .browse([cat_id])?;
        let mut vals = RawVals::new();
        for field in [
            "asset_type",
            "journal_id",
            "account_asset_id",
            "method",
            "method_number",
            "method_period",
            "method_progress_factor",
            "prorata_temporis",
        ] {
            let cell = cat.cell(tx, field).await?;
            if !matches!(cell, Cell::Null) {
                vals.insert(field.into(), cell);
            }
        }
        // Nullable depreciation/disposal accounts must also clear stale values when switching
        // from a depreciable Asset Class to a CIP class.
        for field in [
            "account_depreciation_id",
            "account_depreciation_expense_id",
            "account_disposal_gain_loss_id",
        ] {
            let cell = cat.cell(tx, field).await?;
            vals.insert(field.into(), cell);
        }
        if !vals.is_empty() {
            entry.write_base(tx, vals).await?;
        }
        Ok(OnchangeResult::none())
    }

    #[method(override)]
    async fn create(
        this: &RecordSet<AccountAsset>,
        tx: &mut Transaction,
        mut vals_list: Vec<RawVals>,
        sup: Super,
    ) -> Result<Records> {
        crate::moves::refuse_context_defaults(
            this.env(),
            &[
                "history_board",
                "acquisition_line_ids",
                "opening_depreciation",
                "first_depreciation_date",
            ],
        )?;
        refuse_engine_values(
            this.env(),
            &vals_list,
            &["disposal_date", "disposal_move_id"],
            "A new asset is a draft that is not disposed of. Use Confirm and Dispose / Scrap to change that.",
        )?;
        for vals in &mut vals_list {
            if vals.contains("history_board")
                || vals.contains("acquisition_line_ids")
                || vals.commands("acquisition_line_ids").is_some()
            {
                return Err(Error::user(
                    "Only the adoption action records an original depreciation board.",
                ));
            }
            vals.insert("history_board".into(), Cell::Null);
            if !vals.contains("opening_depreciation") {
                vals.insert("opening_depreciation".into(), Cell::Decimal(Decimal::ZERO));
            }
        }
        sup.call(tx, this.as_records(), (vals_list,)).await
    }

    #[method(override)]
    async fn write(
        this: &RecordSet<AccountAsset>,
        tx: &mut Transaction,
        vals: RawVals,
        sup: Super,
    ) -> Result<()> {
        if vals.contains("history_board")
            || vals.contains("acquisition_line_ids")
            || vals.commands("acquisition_line_ids").is_some()
        {
            return Err(Error::user("The original depreciation board is permanent."));
        }
        if vals.contains("opening_depreciation") || vals.contains("first_depreciation_date") {
            for state in this.mapped(tx, AccountAsset::STATE).await? {
                if state.as_deref() != Some("draft") {
                    return Err(Error::user(
                        "Opening depreciation is fixed when the asset is confirmed.",
                    ));
                }
            }
        }
        let terms = TERMS.iter().any(|f| vals.contains(f));
        if terms
            || ["depreciation_line_ids", "currency_id", "state"]
                .iter()
                .any(|f| vals.contains(f))
        {
            history::protect_assets(tx, &this.ids()).await?;
        }
        if !this.as_records().is_empty() && !this.env().su() {
            if vals.contains("state") || vals.contains("disposal_move_id") {
                return Err(Error::user(
                    "Asset status and disposal entry cannot be modified directly; use asset workflow actions.",
                ));
            }
            let dated = matches!(vals.get("disposal_date"), Some(Cell::Date(_)));
            // a closed asset can still be disposed of
            let disposal_only = crate::moves::post::closed_fields(
                &vals,
                &["account_disposal_gain_loss_id", "disposal_date"],
            )
            .is_empty();
            for state in this.mapped(tx, AccountAsset::STATE).await? {
                let state = state.as_deref().unwrap_or("draft");
                if matches!(state, "settled" | "disposed") || (state == "close" && !disposal_only) {
                    return Err(Error::user(
                        "Settled, disposed, or closed assets cannot be modified.",
                    ));
                }
                if terms && state != "draft" {
                    return Err(Error::user(
                        "The type, class, value, dates, method, journal and accounts of an asset are fixed once it is confirmed. Its name, analytic assignment and disposal account can still change.",
                    ));
                }
                if dated && !matches!(state, "open" | "close") {
                    return Err(Error::user(
                        "Choose a disposal date once the asset is running or closed.",
                    ));
                }
            }
        }
        sup.call(tx, this.as_records(), (vals,)).await
    }

    #[method(override)]
    async fn unlink(
        this: &RecordSet<AccountAsset>,
        tx: &mut Transaction,
        sup: Super,
    ) -> Result<()> {
        history::protect_assets(tx, &this.ids()).await?;
        if !this.as_records().is_empty() && !this.env().su() {
            for state in this.mapped(tx, AccountAsset::STATE).await? {
                if state.as_deref() != Some("draft") {
                    return Err(Error::user(
                        "Only draft assets can be deleted; dispose or close active assets instead.",
                    ));
                }
            }
        }
        sup.call(tx, this.as_records(), ()).await
    }

    #[compute(depends = [
        "asset_type",
        "original_value",
        "opening_depreciation",
        "state",
        "depreciation_line_ids",
        "depreciation_line_ids.amount",
        "depreciation_line_ids.state",
        "cip_line_ids",
        "cip_line_ids.amount",
        "cip_line_ids.settled_amount",
    ])]
    async fn _compute_residual(
        this: &RecordSet<AccountAsset>,
        tx: &mut Transaction,
        out: &mut Assign<'_, AccountAsset>,
    ) -> Result<()> {
        let originals = this.mapped(tx, AccountAsset::ORIGINAL_VALUE).await?;
        let openings = this.mapped(tx, AccountAsset::OPENING_DEPRECIATION).await?;
        let types = this.mapped(tx, AccountAsset::ASSET_TYPE).await?;
        let states = this.mapped(tx, AccountAsset::STATE).await?;
        let rec_ids = this.as_records().rec_ids();
        let real_ids: Vec<i64> = rec_ids
            .iter()
            .filter_map(|r| r.as_real())
            .map(|r| r.get())
            .collect();
        let mut cip_unsettled = std::collections::HashMap::<i64, Decimal>::new();
        let mut posted_dep = std::collections::HashMap::<i64, Decimal>::new();
        if !real_ids.is_empty() {
            tx.flush().await?;
            for row in tx
                .query(
                    "SELECT asset_id::int8, COALESCE(SUM(amount - settled_amount), 0) \
                     FROM account_asset_cip_line \
                     WHERE asset_id = ANY($1::int8[]) GROUP BY asset_id",
                    &[&real_ids],
                )
                .await?
            {
                cip_unsettled.insert(row.try_get(0).map_err(db)?, row.try_get(1).map_err(db)?);
            }
            for row in tx
                .query(
                    "SELECT asset_id::int8, COALESCE(SUM(amount), 0) \
                     FROM account_asset_depreciation_line \
                     WHERE asset_id = ANY($1::int8[]) AND state = 'posted' GROUP BY asset_id",
                    &[&real_ids],
                )
                .await?
            {
                posted_dep.insert(row.try_get(0).map_err(db)?, row.try_get(1).map_err(db)?);
            }
        }
        for (i, ((rid, orig), (atype, state))) in rec_ids
            .iter()
            .zip(originals)
            .zip(types.into_iter().zip(states))
            .enumerate()
        {
            if state.as_deref() == Some("disposed") {
                out.set(i, AccountAsset::VALUE_RESIDUAL, Decimal::ZERO)?;
                continue;
            }
            if atype.as_deref() == Some("cip") {
                let unsettled = rid
                    .as_real()
                    .and_then(|r| cip_unsettled.get(&r.get()).copied())
                    .unwrap_or(Decimal::ZERO);
                // a credit after the settlement is below zero, as on the account of the project
                out.set(i, AccountAsset::VALUE_RESIDUAL, unsettled)?;
                continue;
            }
            let posted = rid
                .as_real()
                .and_then(|r| posted_dep.get(&r.get()).copied())
                .unwrap_or(Decimal::ZERO);
            out.set(
                i,
                AccountAsset::VALUE_RESIDUAL,
                (orig - openings[i] - posted).max(Decimal::ZERO),
            )?;
        }
        Ok(())
    }

    #[compute(depends = ["cip_line_ids", "cip_line_ids.amount", "cip_line_ids.settled_amount"])]
    async fn _compute_cip_totals(
        this: &RecordSet<AccountAsset>,
        tx: &mut Transaction,
        out: &mut Assign<'_, AccountAsset>,
    ) -> Result<()> {
        let rec_ids = this.as_records().rec_ids();
        let real_ids: Vec<i64> = rec_ids
            .iter()
            .filter_map(|r| r.as_real())
            .map(|r| r.get())
            .collect();
        let mut by_asset = std::collections::HashMap::<i64, (Decimal, Decimal)>::new();
        if !real_ids.is_empty() {
            tx.flush().await?;
            for row in tx
                .query(
                    "SELECT asset_id::int8, COALESCE(SUM(amount), 0), COALESCE(SUM(settled_amount), 0) \
                     FROM account_asset_cip_line \
                     WHERE asset_id = ANY($1::int8[]) GROUP BY asset_id",
                    &[&real_ids],
                )
                .await?
            {
                by_asset.insert(
                    row.try_get(0).map_err(db)?,
                    (row.try_get(1).map_err(db)?, row.try_get(2).map_err(db)?),
                );
            }
        }
        for (i, rid) in rec_ids.iter().enumerate() {
            let (acc, settled) = rid
                .as_real()
                .and_then(|r| by_asset.get(&r.get()).copied())
                .unwrap_or((Decimal::ZERO, Decimal::ZERO));
            out.set(i, AccountAsset::CIP_ACCUMULATED_AMOUNT, acc)?;
            out.set(i, AccountAsset::CIP_SETTLED_AMOUNT, settled)?;
            out.set(i, AccountAsset::CIP_UNSETTLED_AMOUNT, acc - settled)?;
        }
        Ok(())
    }

    /// Generates (or regenerates) the draft depreciation schedule lines for a fixed asset.
    /// Construction in Progress (CIP) assets are strictly refused from depreciating.
    #[method]
    #[rpc(effect = write)]
    pub async fn action_compute_depreciation_board(
        this: &RecordSet<AccountAsset>,
        tx: &mut Transaction,
    ) -> Result<()> {
        crate::require_feature(tx, crate::ASSET_CIP_GROUP).await?;
        let asset = this.ensure_one()?;
        asset
            .as_records()
            .check_access(tx, Operation::Write)
            .await?;
        tx.flush().await?;
        let aid = asset.as_records().ids()[0];
        history::protect_assets(tx, &[aid]).await?;
        let a_rows = tx
            .query(
                "SELECT COALESCE(asset_type, 'normal')::text, COALESCE(state, 'draft')::text, \
                        COALESCE(original_value, 0), COALESCE(salvage_value, 0), acquisition_date, method_number, \
                        method_period, method::text, COALESCE(method_progress_factor, 0.30), \
                        COALESCE(prorata_temporis, false), currency_id::int8, company_id::int8, \
                        COALESCE(opening_depreciation,0), first_depreciation_date \
                 FROM account_asset WHERE id = $1 FOR UPDATE",
                &[&aid],
            )
            .await?;
        let Some(arow) = a_rows.first() else {
            return Err(Error::missing("Fixed asset no longer exists."));
        };
        // A lock alone lets a waiting call go on from its older snapshot and add a second board.
        tx.execute(
            "UPDATE account_asset SET write_date = write_date WHERE id = $1",
            &[&aid],
        )
        .await?;
        let asset_type: String = arow.try_get(0).map_err(db)?;
        if asset_type == "cip" {
            return Err(Error::user(
                "Construction in Progress (CIP) assets cannot be depreciated until settled to a Fixed Asset.",
            ));
        }
        let state: String = arow.try_get(1).map_err(db)?;
        if matches!(state.as_str(), "close" | "disposed" | "settled") {
            return Err(Error::user(
                "Cannot recompute a closed, settled, or disposed asset.",
            ));
        }
        let orig: Decimal = arow.try_get(2).map_err(db)?;
        let salvage: Decimal = arow.try_get(3).map_err(db)?;
        let start: Date = arow
            .try_get::<_, Option<Date>>(4)
            .map_err(db)?
            .ok_or_else(|| Error::validation("Asset Acquisition Date is required."))?;
        let periods: i32 = arow.try_get(5).map_err(db)?;
        let months: i32 = arow.try_get(6).map_err(db)?;
        let method: String = arow
            .try_get::<_, Option<String>>(7)
            .map_err(db)?
            .ok_or_else(|| Error::validation("Asset depreciation method is required."))?;
        let factor: Decimal = arow.try_get(8).map_err(db)?;
        let prorata: bool = arow.try_get(9).map_err(db)?;
        let currency_id: i64 = arow.try_get(10).map_err(db)?;
        let scale = currency_scale(tx, currency_id).await?;

        // Account for already posted depreciation lines when recomputing (e.g. after post-capitalization).
        let posted_rows = tx
            .query(
                "SELECT count(*)::int4, COALESCE(SUM(amount), 0), MAX(sequence)::int4 \
                 FROM account_asset_depreciation_line WHERE asset_id = $1 AND state = 'posted'",
                &[&aid],
            )
            .await?;
        let prow = posted_rows
            .first()
            .ok_or_else(|| Error::invariant("Posted depreciation aggregate returned no row."))?;
        let posted_count: i32 = prow.try_get(0).map_err(db)?;
        let posted_sum: Decimal = prow.try_get(1).map_err(db)?;
        let max_seq: Option<i32> = prow.try_get(2).map_err(db)?;

        let degressive = match method.as_str() {
            "linear" => false,
            "degressive" => true,
            "none" => {
                return Err(Error::user(
                    "This asset uses No Depreciation and has no depreciation board.",
                ));
            }
            other => {
                return Err(Error::validation(format!(
                    "Unknown depreciation method '{other}'."
                )));
            }
        };
        let first = if prorata {
            let company: i64 = arow.try_get(11).map_err(db)?;
            let (root, _) = crate::fiscal::ensure::company_tree(tx, company).await?;
            let year_end = FiscalCalendar::read(tx, root).await?.year_end();
            first_period_share(year_end, start, months)?
        } else {
            Decimal::ONE
        };
        let opening: Decimal = arow.try_get(12).map_err(db)?;
        let cutoff: Option<Date> = arow.try_get(13).map_err(db)?;
        let mut skipped = 0;
        if !opening.is_zero() {
            let cutoff = cutoff.ok_or_else(|| {
                Error::validation(
                    "Enter the first remaining depreciation date for the opening balance.",
                )
            })?;
            if !(1..=600).contains(&periods) || !(1..=120).contains(&months) {
                return Err(Error::validation(
                    "Choose 1 to 600 periods of 1 to 120 months each.",
                ));
            }
            let count = periods + i32::from(first < Decimal::ONE);
            while skipped < count && add_months(start, skipped * months)? < cutoff {
                skipped += 1;
            }
            if skipped == count && opening < orig - salvage {
                return Err(Error::validation(
                    "The opening balance leaves cost to depreciate. Choose a date within the asset's useful life.",
                ));
            }
        }
        let schedule = if opening > Decimal::ZERO && opening == orig - salvage && posted_count == 0
        {
            Vec::new()
        } else {
            build_depreciation_schedule(
                orig - salvage - opening - posted_sum,
                start,
                periods,
                months,
                degressive,
                factor,
                first,
                posted_count + skipped,
                scale,
            )?
        };

        tx.execute(
            "DELETE FROM account_asset_depreciation_line WHERE asset_id = $1 AND state = 'draft'",
            &[&aid],
        )
        .await?;
        let mut vals_list = Vec::with_capacity(schedule.len());
        for (sequence, row) in (max_seq.unwrap_or(0) + 1..).zip(schedule) {
            let mut v = RawVals::new();
            v.insert("asset_id".into(), Cell::Id(aid));
            v.insert("sequence".into(), Cell::Int(sequence));
            v.insert("depreciation_date".into(), Cell::Date(row.date));
            v.insert("amount".into(), Cell::Decimal(row.amount));
            v.insert(
                "depreciated_value".into(),
                Cell::Decimal(opening + posted_sum + row.cumulative),
            );
            v.insert("remaining_value".into(), Cell::Decimal(row.remaining));
            vals_list.push(v);
        }
        // the caller's right to change the asset was checked above; nobody writes its board directly
        if !vals_list.is_empty() {
            crate::moves::post::strip_default_context(asset.env())
                .sudo(true)
                .records("account.asset.depreciation.line")?
                .create(tx, vals_list)
                .await?;
        }
        tx.invalidate_records(
            asset.as_records(),
            Some(&["depreciation_line_ids", "value_residual"]),
        )
        .await
    }

    /// Confirms the asset: CIP assets enter `cip` (Under Construction) with zero depreciation;
    /// normal fixed assets validate depreciation accounts, compute the schedule from their present
    /// values and enter `open`.
    #[method]
    #[rpc(effect = write)]
    pub async fn action_validate(
        this: &RecordSet<AccountAsset>,
        tx: &mut Transaction,
    ) -> Result<()> {
        crate::require_feature(tx, crate::ASSET_CIP_GROUP).await?;
        let asset = this.ensure_one()?;
        asset
            .as_records()
            .check_access(tx, Operation::Write)
            .await?;
        tx.flush().await?;
        let aid = asset.as_records().ids()[0];
        let a_rows = tx
            .query(
                "SELECT COALESCE(asset_type, 'normal')::text, COALESCE(state, 'draft')::text, \
                        account_depreciation_id::int8, account_depreciation_expense_id::int8, \
                        method::text, COALESCE(original_value,0), COALESCE(salvage_value,0) \
                 FROM account_asset WHERE id = $1 FOR UPDATE",
                &[&aid],
            )
            .await?;
        let Some(arow) = a_rows.first() else {
            return Err(Error::missing("Asset no longer exists."));
        };
        let asset_type: String = arow.try_get(0).map_err(db)?;
        let state: String = arow.try_get(1).map_err(db)?;
        let dep_acc: Option<i64> = arow.try_get(2).map_err(db)?;
        let exp_acc: Option<i64> = arow.try_get(3).map_err(db)?;
        if state != "draft" {
            return Err(Error::user(format!(
                "Only a draft asset can be confirmed (current status: '{state}')."
            )));
        }
        let uid = asset.env().uid();
        if asset_type == "cip" {
            tx.execute(
                "UPDATE account_asset SET state = 'cip', write_uid = $2, \
                        write_date = now() AT TIME ZONE 'UTC' \
                 WHERE id = $1 AND state = 'draft'",
                &[&aid, &uid],
            )
            .await?;
            return tx
                .invalidate_records(asset.as_records(), Some(&["state"]))
                .await;
        }
        if arow.try_get::<_, String>(4).map_err(db)? == "none" {
            if arow.try_get::<_, Decimal>(5).map_err(db)? <= Decimal::ZERO
                || !arow.try_get::<_, Decimal>(6).map_err(db)?.is_zero()
                || !depreciated(tx, aid).await?.is_zero()
            {
                return Err(Error::validation(
                    "An asset with No Depreciation needs a positive cost and no salvage value or prior depreciation.",
                ));
            }
            // Discard an earlier draft schedule if the method changed after Compute.
            rebuild_board(tx, asset).await?;
        } else {
            if dep_acc.is_none() || exp_acc.is_none() {
                return Err(Error::validation(
                    "Depreciable fixed assets require both an Accumulated Depreciation Account and a Depreciation Expense Account.",
                ));
            }
            Self::action_compute_depreciation_board(asset, tx).await?;
        }
        tx.execute(
            "UPDATE account_asset SET state = CASE WHEN opening_depreciation > 0 \
                    AND opening_depreciation = original_value - COALESCE(salvage_value,0) \
                    THEN 'close' ELSE 'open' END, write_uid = $2, \
                    write_date = now() AT TIME ZONE 'UTC' \
             WHERE id = $1 AND state = 'draft'",
            &[&aid, &uid],
        )
        .await?;
        tx.invalidate_records(asset.as_records(), Some(&["state"]))
            .await
    }

    /// Posts the next unposted depreciation entry to the General Ledger (Debit Expense with
    /// the asset's Cost Center, Credit Accumulated Depreciation) and closes the asset once complete.
    #[method]
    #[rpc(effect = write)]
    pub async fn action_post_next_depreciation(
        this: &RecordSet<AccountAsset>,
        tx: &mut Transaction,
    ) -> Result<()> {
        crate::require_feature(tx, crate::ASSET_CIP_GROUP).await?;
        let asset = this.ensure_one()?;
        asset
            .as_records()
            .check_access(tx, Operation::Write)
            .await?;
        tx.flush().await?;
        let aid = asset.as_records().ids()[0];
        post_asset_depreciation(tx, asset, aid, None).await
    }

    /// Scraps / disposes a running or closed fixed asset on its disposal date (else today) by
    /// derecognizing original cost & accumulated depreciation and posting the remaining net book
    /// value to Disposal Gain/Loss.
    #[method]
    #[rpc(effect = write)]
    pub async fn action_dispose_asset(
        this: &RecordSet<AccountAsset>,
        tx: &mut Transaction,
    ) -> Result<()> {
        crate::require_feature(tx, crate::ASSET_CIP_GROUP).await?;
        let asset = this.ensure_one()?;
        asset
            .as_records()
            .check_access(tx, Operation::Write)
            .await?;
        tx.flush().await?;
        let aid = asset.as_records().ids()[0];
        history::require_no_scheduled_original(tx, aid).await?;
        let a_rows = tx
            .query(
                "SELECT name::text, company_id::int8, currency_id::int8, journal_id::int8, \
                        account_asset_id::int8, account_depreciation_id::int8, \
                        account_disposal_gain_loss_id::int8, analytic_account_id::int8, \
                        original_value, COALESCE(asset_type, 'normal')::text, \
                        COALESCE(state, 'draft')::text, COALESCE(opening_depreciation,0), \
                        disposal_date, acquisition_date \
                 FROM account_asset WHERE id = $1 FOR UPDATE",
                &[&aid],
            )
            .await?;
        let Some(arow) = a_rows.first() else {
            return Err(Error::missing("Asset no longer exists."));
        };
        let name: String = arow.try_get(0).map_err(db)?;
        let company_id: i64 = arow.try_get(1).map_err(db)?;
        let currency_id: i64 = arow.try_get(2).map_err(db)?;
        let journal_id: i64 = arow.try_get(3).map_err(db)?;
        let asset_acc: i64 = arow.try_get(4).map_err(db)?;
        let dep_acc: Option<i64> = arow.try_get(5).map_err(db)?;
        let gain_loss_acc: Option<i64> = arow.try_get(6).map_err(db)?;
        let cost_center_id: Option<i64> = arow.try_get(7).map_err(db)?;
        let original: Decimal = arow.try_get(8).map_err(db)?;
        let asset_type: String = arow.try_get(9).map_err(db)?;
        let state: String = arow.try_get(10).map_err(db)?;

        if asset_type == "cip" {
            return Err(Error::user(
                "Use CIP Settlement (to a Cost Center or Fixed Asset) instead of Asset Disposal for a CIP asset.",
            ));
        }
        if !matches!(state.as_str(), "open" | "close") {
            return Err(Error::user(
                "Only a running or closed fixed asset can be disposed.",
            ));
        }
        if original <= Decimal::ZERO {
            return Err(Error::validation(
                "Asset Original Value must be greater than zero to dispose.",
            ));
        }
        let dep_agg = tx
            .query(
                "SELECT COALESCE(SUM(amount), 0), MAX(depreciation_date) \
                 FROM account_asset_depreciation_line \
                 WHERE asset_id = $1 AND state = 'posted'",
                &[&aid],
            )
            .await?;
        let accum_dep = arow.try_get::<_, Decimal>(11).map_err(db)?
            + dep_agg[0].try_get::<_, Decimal>(0).map_err(db)?;
        let last_posted_date: Option<Date> = dep_agg[0].try_get(1).map_err(db)?;
        if accum_dep > original {
            return Err(Error::invariant(format!(
                "Asset '{name}' has accumulated depreciation ({accum_dep}) exceeding original cost ({original})."
            )));
        }
        let nbv = original - accum_dep;
        if !nbv.is_zero() && gain_loss_acc.is_none() {
            return Err(Error::validation(
                "Set an explicit Disposal Gain/Loss Account on the asset before disposing a non-zero Net Book Value.",
            ));
        }
        let today = erp_addon_base::company_calendar::business_date(tx, company_id).await?;
        let chosen: Option<Date> = arow.try_get(12).map_err(db)?;
        let acquired: Option<Date> = arow.try_get(13).map_err(db)?;
        let disposal_date = chosen.unwrap_or(today);
        if disposal_date > today {
            return Err(Error::user(format!(
                "The disposal date {disposal_date} is in the future. Choose {today} or an earlier day."
            )));
        }
        if let Some(acquired) = acquired
            && disposal_date < acquired
        {
            return Err(Error::user(format!(
                "The disposal date {disposal_date} is before the acquisition date {acquired}. Choose a later day."
            )));
        }
        if let Some(last_dt) = last_posted_date
            && disposal_date < last_dt
        {
            return Err(Error::user(format!(
                "Depreciation is posted up to {last_dt}, after the disposal date {disposal_date}. Choose a later disposal date, or use Undo Last Depreciation first."
            )));
        }
        // a closed asset posts no more depreciation
        if state == "open" {
            let due: i64 = tx
                .query(
                    "SELECT count(*) FROM account_asset_depreciation_line \
                     WHERE asset_id = $1 AND state = 'draft' AND depreciation_date <= $2",
                    &[&aid, &disposal_date],
                )
                .await?[0]
                .try_get(0)
                .map_err(db)?;
            if due > 0 {
                return Err(Error::user(format!(
                    "{due} depreciation entries up to the disposal date {disposal_date} are not posted yet. Use Post Next Depreciation for them first, or choose an earlier disposal date."
                )));
            }
        }

        let env = crate::moves::post::strip_default_context(asset.env());
        let label = format!("Asset Disposal: {name}");
        let mut mvals = RawVals::new();
        mvals.insert("move_type".into(), Cell::Str("entry".into()));
        mvals.insert("journal_id".into(), Cell::Id(journal_id));
        mvals.insert("company_id".into(), Cell::Id(company_id));
        mvals.insert("currency_id".into(), Cell::Id(currency_id));
        mvals.insert("date".into(), Cell::Date(disposal_date));
        mvals.insert("ref".into(), Cell::Str(label.as_str().into()));

        let unchecked_moves = crate::moves::unchecked(&env.records("account.move")?);
        let move_id = unchecked_moves.create(tx, vec![mvals]).await?.ids()[0];

        let mut lines = Vec::new();
        // Cr Fixed Asset original cost
        let mut cr_asset = RawVals::new();
        cr_asset.insert("move_id".into(), Cell::Id(move_id));
        cr_asset.insert("account_id".into(), Cell::Id(asset_acc));
        cr_asset.insert("name".into(), Cell::Str(label.as_str().into()));
        cr_asset.insert("currency_id".into(), Cell::Id(currency_id));
        cr_asset.insert("balance".into(), Cell::Decimal(-original));
        cr_asset.insert("amount_currency".into(), Cell::Decimal(-original));
        lines.push(cr_asset);

        // Dr Accumulated Depreciation (if any)
        if !accum_dep.is_zero() {
            let dep_acc = dep_acc.ok_or_else(|| {
                Error::validation("Asset has no Accumulated Depreciation account.")
            })?;
            let mut dr_dep = RawVals::new();
            dr_dep.insert("move_id".into(), Cell::Id(move_id));
            dr_dep.insert("account_id".into(), Cell::Id(dep_acc));
            dr_dep.insert("name".into(), Cell::Str(label.as_str().into()));
            dr_dep.insert("currency_id".into(), Cell::Id(currency_id));
            dr_dep.insert("balance".into(), Cell::Decimal(accum_dep));
            dr_dep.insert("amount_currency".into(), Cell::Decimal(accum_dep));
            lines.push(dr_dep);
        }

        // Dr Loss on Disposal for remaining NBV (if any)
        if !nbv.is_zero()
            && let Some(gl_acc) = gain_loss_acc
        {
            let mut dr_loss = RawVals::new();
            dr_loss.insert("move_id".into(), Cell::Id(move_id));
            dr_loss.insert("account_id".into(), Cell::Id(gl_acc));
            dr_loss.insert("name".into(), Cell::Str(label.as_str().into()));
            dr_loss.insert("currency_id".into(), Cell::Id(currency_id));
            dr_loss.insert("balance".into(), Cell::Decimal(nbv));
            dr_loss.insert("amount_currency".into(), Cell::Decimal(nbv));
            if let Some(cc) = cost_center_id {
                dr_loss.insert("analytic_account_id".into(), Cell::Id(cc));
            }
            dr_loss.insert(
                "analytic_distribution".into(),
                asset.as_records().cell(tx, "analytic_distribution").await?,
            );
            lines.push(dr_loss);
        }

        let unchecked_lines = crate::moves::unchecked(&env.records("account.move.line")?);
        unchecked_lines.create(tx, lines).await?;
        post_moves(tx, &env.records("account.move")?.browse([move_id])?).await?;

        // Remove unposted future depreciation lines.
        tx.execute(
            "DELETE FROM account_asset_depreciation_line WHERE asset_id = $1 AND state = 'draft'",
            &[&aid],
        )
        .await?;
        let uid = asset.env().uid();
        tx.execute(
            "UPDATE account_asset \
             SET state = 'disposed', disposal_date = $2, disposal_move_id = $3, \
                 write_uid = $4, write_date = now() AT TIME ZONE 'UTC' \
             WHERE id = $1 AND state IN ('open', 'close')",
            &[&aid, &disposal_date, &move_id, &uid],
        )
        .await?;
        tx.invalidate_records(
            asset.as_records(),
            Some(&[
                "state",
                "disposal_date",
                "disposal_move_id",
                "value_residual",
                "depreciation_line_ids",
            ]),
        )
        .await
    }

    /// Stops the depreciation of a running asset; `action_reopen` continues it (refuses
    /// draft/settled/disposed or CIP with unsettled balance).
    #[method]
    #[rpc(effect = write)]
    pub async fn action_close(this: &RecordSet<AccountAsset>, tx: &mut Transaction) -> Result<()> {
        crate::require_feature(tx, crate::ASSET_CIP_GROUP).await?;
        let asset = this.ensure_one()?;
        asset
            .as_records()
            .check_access(tx, Operation::Write)
            .await?;
        tx.flush().await?;
        let aid = asset.as_records().ids()[0];
        history::require_no_scheduled_original(tx, aid).await?;
        let rows = tx
            .query(
                "SELECT COALESCE(state, 'draft')::text, COALESCE(asset_type, 'normal')::text \
                 FROM account_asset WHERE id = $1 FOR UPDATE",
                &[&aid],
            )
            .await?;
        let Some(row) = rows.first() else {
            return Err(Error::missing("Asset no longer exists."));
        };
        let state: String = row.try_get(0).map_err(db)?;
        let atype: String = row.try_get(1).map_err(db)?;
        if state != "open" {
            return Err(Error::user(format!(
                "Only a running asset can be closed (current status: '{state}')."
            )));
        }
        if atype == "cip" {
            let unsettled: Decimal = tx
                .query(
                    "SELECT COALESCE(SUM(amount - settled_amount), 0) \
                     FROM account_asset_cip_line WHERE asset_id = $1",
                    &[&aid],
                )
                .await?[0]
                .try_get(0)
                .map_err(db)?;
            if !unsettled.is_zero() {
                return Err(Error::user(format!(
                    "Cannot close a CIP asset with unsettled balance ({unsettled}). Settle it first."
                )));
            }
        }
        let uid = asset.env().uid();
        tx.execute(
            "UPDATE account_asset SET state = 'close', write_uid = $2, \
                    write_date = now() AT TIME ZONE 'UTC' \
             WHERE id = $1 AND state = 'open'",
            &[&aid, &uid],
        )
        .await?;
        tx.invalidate_records(asset.as_records(), Some(&["state"]))
            .await
    }
}

async fn post_asset_depreciation(
    tx: &mut Transaction,
    asset: &RecordSet<AccountAsset>,
    aid: i64,
    specific_line_id: Option<i64>,
) -> Result<()> {
    let a_rows = tx
        .query(
            "SELECT name::text, company_id::int8, currency_id::int8, journal_id::int8, \
                    account_depreciation_id::int8, account_depreciation_expense_id::int8, \
                    analytic_account_id::int8, COALESCE(asset_type, 'normal')::text, \
                    COALESCE(state, 'draft')::text \
             FROM account_asset WHERE id = $1 FOR UPDATE",
            &[&aid],
        )
        .await?;
    let Some(arow) = a_rows.first() else {
        return Err(Error::missing("Asset no longer exists."));
    };
    let name: String = arow.try_get(0).map_err(db)?;
    let company_id: i64 = arow.try_get(1).map_err(db)?;
    let currency_id: i64 = arow.try_get(2).map_err(db)?;
    let journal_id: i64 = arow.try_get(3).map_err(db)?;
    let dep_acc: Option<i64> = arow.try_get(4).map_err(db)?;
    let exp_acc: Option<i64> = arow.try_get(5).map_err(db)?;
    let cost_center_id: Option<i64> = arow.try_get(6).map_err(db)?;
    let asset_type: String = arow.try_get(7).map_err(db)?;
    let state: String = arow.try_get(8).map_err(db)?;

    if asset_type == "cip" {
        return Err(Error::user(
            "Construction in Progress (CIP) assets cannot post depreciation.",
        ));
    }
    if state != "open" {
        return Err(Error::user(
            "Confirm the asset before posting depreciation entries.",
        ));
    }
    let dep_acc = dep_acc.ok_or_else(|| Error::validation("Asset has no depreciation account."))?;
    let exp_acc =
        exp_acc.ok_or_else(|| Error::validation("Asset has no depreciation expense account."))?;

    let next_rows = if let Some(target_lid) = specific_line_id {
        tx.query(
            "SELECT id::int8, sequence, depreciation_date, COALESCE(amount, 0), move_id::bigint \
             FROM account_asset_depreciation_line \
             WHERE id = $1 AND asset_id = $2 AND state = 'draft' FOR UPDATE",
            &[&target_lid, &aid],
        )
        .await?
    } else {
        tx.query(
            "SELECT id::int8, sequence, depreciation_date, COALESCE(amount, 0), move_id::bigint \
             FROM account_asset_depreciation_line \
             WHERE asset_id = $1 AND state = 'draft' \
             ORDER BY sequence, id LIMIT 1 FOR UPDATE",
            &[&aid],
        )
        .await?
    };
    let Some(nrow) = next_rows.first() else {
        return Err(Error::user(
            "All depreciation entries for this asset have already been posted.",
        ));
    };
    let line_id: i64 = nrow.try_get(0).map_err(db)?;
    let seq: i32 = nrow.try_get(1).map_err(db)?;
    let dep_date: Date = nrow.try_get(2).map_err(db)?;
    let amount: Decimal = nrow.try_get(3).map_err(db)?;
    if let Some(original) = nrow.try_get::<_, Option<i64>>(4).map_err(db)? {
        // The original draft carries this installment's own ledger items and dimensions.
        let entry = asset.env().records("account.move")?.browse([original])?;
        return Box::pin(entry.call::<_, ()>(tx, "_post_generated", ())).await;
    }

    let env = crate::moves::post::strip_default_context(asset.env());
    let label = format!("Depreciation {seq}: {name}");
    let mut mvals = RawVals::new();
    mvals.insert("move_type".into(), Cell::Str("entry".into()));
    mvals.insert("journal_id".into(), Cell::Id(journal_id));
    mvals.insert("company_id".into(), Cell::Id(company_id));
    mvals.insert("currency_id".into(), Cell::Id(currency_id));
    mvals.insert("date".into(), Cell::Date(dep_date));
    mvals.insert("ref".into(), Cell::Str(label.as_str().into()));

    let unchecked_moves = crate::moves::unchecked(&env.records("account.move")?);
    let created_move = unchecked_moves.create(tx, vec![mvals]).await?;
    let move_id = created_move.ids()[0];

    let mut debit_line = RawVals::new();
    debit_line.insert("move_id".into(), Cell::Id(move_id));
    debit_line.insert("account_id".into(), Cell::Id(exp_acc));
    debit_line.insert("name".into(), Cell::Str(label.as_str().into()));
    debit_line.insert("currency_id".into(), Cell::Id(currency_id));
    debit_line.insert("balance".into(), Cell::Decimal(amount));
    debit_line.insert("amount_currency".into(), Cell::Decimal(amount));
    if let Some(cc) = cost_center_id {
        debit_line.insert("analytic_account_id".into(), Cell::Id(cc));
    }

    debit_line.insert(
        "analytic_distribution".into(),
        asset.as_records().cell(tx, "analytic_distribution").await?,
    );
    let mut credit_line = RawVals::new();
    credit_line.insert("move_id".into(), Cell::Id(move_id));
    credit_line.insert("account_id".into(), Cell::Id(dep_acc));
    credit_line.insert("name".into(), Cell::Str(label.as_str().into()));
    credit_line.insert("currency_id".into(), Cell::Id(currency_id));
    credit_line.insert("balance".into(), Cell::Decimal(-amount));
    credit_line.insert("amount_currency".into(), Cell::Decimal(-amount));

    let unchecked_lines = crate::moves::unchecked(&env.records("account.move.line")?);
    unchecked_lines
        .create(tx, vec![debit_line, credit_line])
        .await?;
    crate::moves::post::post_generated_moves(tx, &env.records("account.move")?.browse([move_id])?)
        .await?;

    let uid = asset.env().uid();
    tx.execute(
        "UPDATE account_asset_depreciation_line \
         SET state = 'posted', move_id = $2, write_uid = $3, write_date = now() AT TIME ZONE 'UTC' \
         WHERE id = $1 AND state = 'draft'",
        &[&line_id, &move_id, &uid],
    )
    .await?;
    let remaining: i64 = tx
        .query(
            "SELECT count(*)::int8 FROM account_asset_depreciation_line \
             WHERE asset_id = $1 AND state = 'draft'",
            &[&aid],
        )
        .await?[0]
        .try_get(0)
        .map_err(db)?;
    if remaining == 0 {
        tx.execute(
            "UPDATE account_asset SET state = 'close', write_uid = $2, \
                    write_date = now() AT TIME ZONE 'UTC' \
             WHERE id = $1 AND state = 'open'",
            &[&aid, &uid],
        )
        .await?;
    }
    tx.invalidate_records(
        asset.as_records(),
        Some(&["state", "value_residual", "depreciation_line_ids"]),
    )
    .await?;
    tx.invalidate_model(
        "account.asset.depreciation.line",
        Some(&["state", "move_id"]),
    )
    .await
}

/// `account.asset.depreciation.line`: one scheduled depreciation installment of an asset.
#[model(
    name = "account.asset.depreciation.line",
    inherit = [crate::feature_gates::AccountingFeatureMixin],
    description = "Asset Depreciation Line",
    order = "sequence, id",
    check_company_auto = true,
    company_access = direct(field = "company_id", branch = "exact", empty = "deny"),
    indexes = [
        ("_asset_state", "(asset_id, state)"),
        ("_draft_date", "(depreciation_date) WHERE state = 'draft'"),
        ("_manual_draft", "(asset_id, sequence) WHERE state = 'draft' AND manual_posting"),
    ],
    unique_indexes = [
        ("_historical_ref", "(history_ref) WHERE history_ref IS NOT NULL", "Each original depreciation installment can be adopted only once."),
        ("_historical_move", "(move_id) WHERE history_ref IS NOT NULL AND move_id IS NOT NULL", "An original depreciation entry belongs to one installment."),
    ],
)]
pub struct AccountAssetDepreciationLine {
    /// Parent asset.
    #[field(
        many2one,
        comodel = "account.asset",
        required = true,
        ondelete = "cascade",
        string = "Asset"
    )]
    pub asset_id: Option<RecId>,
    /// Owning company.
    #[field(
        many2one,
        comodel = "res.company",
        related = "asset_id.company_id",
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
    /// Original installment identifier for an adopted board.
    #[field(char, readonly = true, copy = false, string = "Original Installment")]
    pub history_ref: Option<Arc<str>>,
    /// This issued installment requires explicit posting before later periods are due.
    #[field(boolean, readonly = true, copy = false, string = "Manual Posting")]
    pub manual_posting: bool,
    /// Installment number.
    #[field(integer, default = 1, string = "Period")]
    pub sequence: i32,
    /// Scheduled depreciation date.
    #[field(date, required = true, string = "Depreciation Date")]
    pub depreciation_date: Option<Date>,
    /// Depreciation amount for this period.
    #[field(monetary, currency_field = "currency_id", string = "Depreciation")]
    pub amount: Decimal,
    /// Cumulative depreciation after this period.
    #[field(
        monetary,
        currency_field = "currency_id",
        readonly = true,
        string = "Cumulative"
    )]
    pub depreciated_value: Decimal,
    /// Remaining depreciable balance after this period.
    #[field(
        monetary,
        currency_field = "currency_id",
        readonly = true,
        string = "Remaining"
    )]
    pub remaining_value: Decimal,
    /// Posted journal entry when booked.
    #[field(
        many2one,
        comodel = "account.move",
        readonly = true,
        ondelete = "set null",
        string = "Journal Entry"
    )]
    pub move_id: Option<RecId>,
    /// Draft until posted.
    #[field(
        selection,
        selection = [("draft", "Scheduled"), ("posted", "Posted")],
        required = true,
        readonly = true,
        default = "draft",
        string = "Status"
    )]
    pub state: Option<Arc<str>>,
}

#[methods(AccountAssetDepreciationLine, addon = "account")]
impl AccountAssetDepreciationLine {}

/// `account.asset.depreciation.run`: periodic batch depreciation execution posting all scheduled
/// installments up to `cutoff_date` for a company.
#[model(
    name = "account.asset.depreciation.run",
    inherit = [crate::feature_gates::AccountingFeatureMixin],
    description = "Periodic Depreciation Run",
    order = "cutoff_date desc, id desc",
    check_company_auto = true,
    company_access = direct(field = "company_id", branch = "exact", empty = "deny")
)]
pub struct AccountAssetDepreciationRun {
    /// Run label (e.g. "Nov 2026 Depreciation Run").
    #[field(char, required = true, string = "Run Name")]
    pub name: Option<Arc<str>>,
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
    /// Post all scheduled depreciation lines with date <= cutoff_date.
    #[field(date, required = true, string = "Cutoff Date")]
    pub cutoff_date: Option<Date>,
    /// Run status.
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
    /// Count of depreciation journal entries posted by this run.
    #[field(
        integer,
        readonly = true,
        copy = false,
        default = 0,
        string = "Entries Posted",
        help = "A run posts up to 500 entries at a time. It stays a draft while more are due; click Post Remaining Depreciations until it is posted."
    )]
    pub entries_posted: i32,
    /// Total depreciation posted by this run.
    #[field(
        monetary,
        currency_field = "currency_id",
        readonly = true,
        copy = false,
        string = "Total Posted"
    )]
    pub total_depreciation: Decimal,
}

#[methods(AccountAssetDepreciationRun, addon = "account")]
impl AccountAssetDepreciationRun {
    #[method(override)]
    async fn default_get(
        this: &RecordSet<AccountAssetDepreciationRun>,
        tx: &mut Transaction,
        names: Vec<String>,
        sup: Super,
    ) -> Result<erp_sdk::ValueMap> {
        let mut values: erp_sdk::ValueMap =
            sup.call(tx, this.as_records(), (names.clone(),)).await?;
        let cid = this.env().company_id()?;
        if names.iter().any(|n| n == "company_id")
            && !values.contains_key("company_id")
            && let Some(cid) = cid
        {
            values.insert("company_id".to_owned(), Value::Int(cid));
        }
        if names.iter().any(|n| n == "cutoff_date") && !values.contains_key("cutoff_date") {
            let today = if let Some(cid) = cid {
                erp_addon_base::company_calendar::business_date(tx, cid).await?
            } else {
                this.env().context_today()?
            };
            values.insert("cutoff_date".to_owned(), Value::Date(today));
        }
        Ok(values)
    }

    #[method(override)]
    async fn create(
        this: &RecordSet<AccountAssetDepreciationRun>,
        tx: &mut Transaction,
        vals_list: Vec<RawVals>,
        sup: Super,
    ) -> Result<Records> {
        refuse_engine_values(
            this.env(),
            &vals_list,
            &["entries_posted", "total_depreciation"],
            "A new depreciation run is a draft without entries. Use Post Due Depreciations to post it.",
        )?;
        sup.call(tx, this.as_records(), (vals_list,)).await
    }

    #[method(override)]
    async fn write(
        this: &RecordSet<AccountAssetDepreciationRun>,
        tx: &mut Transaction,
        vals: RawVals,
        sup: Super,
    ) -> Result<()> {
        if !this.as_records().is_empty() && !this.env().su() {
            if vals.contains("state")
                || vals.contains("entries_posted")
                || vals.contains("total_depreciation")
            {
                return Err(Error::user(
                    "Depreciation run status and totals cannot be edited directly.",
                ));
            }
            if started(this, tx).await? {
                return Err(Error::user(
                    "A depreciation run that posted entries cannot be modified.",
                ));
            }
        }
        sup.call(tx, this.as_records(), (vals,)).await
    }

    #[method(override)]
    async fn unlink(
        this: &RecordSet<AccountAssetDepreciationRun>,
        tx: &mut Transaction,
        sup: Super,
    ) -> Result<()> {
        if !this.env().su() && started(this, tx).await? {
            return Err(Error::user(
                "A depreciation run that posted entries cannot be deleted.",
            ));
        }
        sup.call(tx, this.as_records(), ()).await
    }

    /// Posts the scheduled depreciation lines dated on or before `cutoff_date` for open depreciable
    /// fixed assets in the company, at most [`MAX_LINES_PER_RUN`] in one call.
    #[method]
    #[rpc(effect = write)]
    pub async fn action_post_due_depreciations(
        this: &RecordSet<AccountAssetDepreciationRun>,
        tx: &mut Transaction,
    ) -> Result<()> {
        post_due_depreciations(this, tx, MAX_LINES_PER_RUN).await
    }
}

/// Whether one of `runs` posted entries, all of its due ones or a first part.
async fn started(
    runs: &RecordSet<AccountAssetDepreciationRun>,
    tx: &mut Transaction,
) -> Result<bool> {
    let states = runs.mapped(tx, AccountAssetDepreciationRun::STATE).await?;
    let entries = runs
        .mapped(tx, AccountAssetDepreciationRun::ENTRIES_POSTED)
        .await?;
    Ok(states.iter().any(|state| state.as_deref() != Some("draft"))
        || entries.iter().any(|count| *count != 0))
}

/// Before 1.51 a duplicated run kept the totals of its source, and only a posted run had entries.
/// Since then a draft with entries is a run whose first part is posted.
#[erp_sdk::migration(addon = "account", version = "1.51", stage = post)]
pub async fn clear_copied_run_totals(
    tx: &mut Transaction,
    _from: &erp_sdk::migrations::SemverVersion,
) -> Result<()> {
    tx.execute(
        "UPDATE account_asset_depreciation_run SET entries_posted = 0, total_depreciation = 0 \
         WHERE state = 'draft' AND (entries_posted <> 0 OR total_depreciation <> 0)",
        &[],
    )
    .await?;
    Ok(())
}

/// Posts at most `limit` of the installments that a run covers and adds them to its totals. The run
/// stays a draft while more are due, so the next call goes on; an installment already posted is no
/// longer selected.
///
/// # Errors
///
/// `UserError` for a run that is posted or has nothing due; whatever posting an entry refuses.
pub async fn post_due_depreciations(
    this: &RecordSet<AccountAssetDepreciationRun>,
    tx: &mut Transaction,
    limit: i64,
) -> Result<()> {
    crate::require_feature(tx, crate::ASSET_CIP_GROUP).await?;
    let run = this.ensure_one()?;
    run.as_records().check_access(tx, Operation::Write).await?;
    tx.flush().await?;
    let run_id = run.as_records().ids()[0];
    let run_rows = tx
        .query(
            "SELECT state::text, company_id::int8, cutoff_date, COALESCE(entries_posted, 0) \
             FROM account_asset_depreciation_run WHERE id = $1 FOR UPDATE",
            &[&run_id],
        )
        .await?;
    let Some(rrow) = run_rows.first() else {
        return Err(Error::missing("Depreciation run no longer exists."));
    };
    let state: String = rrow.try_get(0).map_err(db)?;
    if state != "draft" {
        return Err(Error::user(
            "This depreciation run has already been posted.",
        ));
    }
    let company_id: i64 = rrow.try_get(1).map_err(db)?;
    let cutoff: Date = rrow
        .try_get::<_, Option<Date>>(2)
        .map_err(db)?
        .ok_or_else(|| Error::validation("Cutoff Date is required."))?;
    let before: i32 = rrow.try_get(3).map_err(db)?;

    let mut due_rows = tx
        .query(
            "SELECT l.id::int8, l.asset_id::int8, COALESCE(l.amount, 0) \
             FROM account_asset_depreciation_line l \
             JOIN account_asset a ON a.id = l.asset_id \
             WHERE a.company_id = $1 AND a.state = 'open' \
               AND COALESCE(a.asset_type, 'normal') = 'normal' \
               AND l.state = 'draft' AND l.depreciation_date <= $2 \
               AND NOT EXISTS (SELECT 1 FROM account_asset_depreciation_line hold \
                               WHERE hold.asset_id=l.asset_id AND hold.state='draft' \
                                 AND hold.manual_posting AND hold.sequence<=l.sequence) \
             ORDER BY l.asset_id, l.depreciation_date, l.sequence, l.id \
             LIMIT $3",
            &[&company_id, &cutoff, &(limit + 1)],
        )
        .await?;
    if due_rows.is_empty() && before == 0 {
        return Err(Error::user(format!(
            "No scheduled depreciation entries are due on or before {cutoff}."
        )));
    }
    let more = due_rows.len() as i64 > limit;
    if more {
        due_rows.pop();
    }

    let mut posted_count: i32 = 0;
    let mut total = Decimal::ZERO;
    let env = run.env().clone();
    for row in due_rows {
        let line_id: i64 = row.try_get(0).map_err(db)?;
        let aid: i64 = row.try_get(1).map_err(db)?;
        let amt: Decimal = row.try_get(2).map_err(db)?;
        let rec: RecordSet<AccountAsset> =
            env.records("account.asset")?.browse([aid])?.try_into()?;
        post_asset_depreciation(tx, &rec, aid, Some(line_id)).await?;
        posted_count += 1;
        total += amt;
    }

    let uid = run.env().uid();
    let state = if more { "draft" } else { "posted" };
    let updated = tx
        .execute(
            "UPDATE account_asset_depreciation_run \
             SET state = $2, entries_posted = COALESCE(entries_posted, 0) + $3, \
                 total_depreciation = COALESCE(total_depreciation, 0) + $4, \
                 write_uid = $5, write_date = now() AT TIME ZONE 'UTC' \
             WHERE id = $1 AND state = 'draft'",
            &[&run_id, &state, &posted_count, &total, &uid],
        )
        .await?;
    if updated != 1 {
        return Err(Error::conflict(
            "Depreciation run state changed concurrently; retry.",
        ));
    }
    tx.invalidate_records(
        run.as_records(),
        Some(&["state", "entries_posted", "total_depreciation"]),
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::{DepreciationRow, build_depreciation_schedule, first_period_share};
    use crate::fiscal::calendar::FiscalYearEnd;
    use erp_sdk::{Date, Decimal};
    use std::str::FromStr;

    fn dec(value: &str) -> Decimal {
        Decimal::from_str(value).unwrap()
    }

    fn day(y: i32, m: u32, d: u32) -> Date {
        Date::from_ymd(y, m, d).unwrap()
    }

    /// What is left to post of a straight-line board that starts `first` into its first period.
    fn linear(
        left: &str,
        start: Date,
        periods: i32,
        months: i32,
        first: Decimal,
        posted: i32,
    ) -> Vec<DepreciationRow> {
        let rows = build_depreciation_schedule(
            dec(left),
            start,
            periods,
            months,
            false,
            Decimal::ZERO,
            first,
            posted,
            2,
        )
        .unwrap();
        assert_eq!(rows.iter().map(|r| r.amount).sum::<Decimal>(), dec(left));
        assert_eq!(rows.last().unwrap().remaining, Decimal::ZERO);
        rows
    }

    #[test]
    fn linear_and_degressive_schedules_conserve_exact_total() {
        let rows = linear("1000.00", day(2026, 1, 1), 3, 12, Decimal::ONE, 0);
        assert_eq!(rows.len(), 3);
        let degressive = build_depreciation_schedule(
            dec("1000.00"),
            day(2026, 1, 1),
            4,
            12,
            true,
            dec("0.40"),
            Decimal::ONE,
            0,
            2,
        )
        .unwrap();
        assert_eq!(degressive.len(), 4);
        assert_eq!(degressive[0].amount, dec("400.00"));
        assert_eq!(
            degressive.iter().map(|r| r.amount).sum::<Decimal>(),
            dec("1000.00")
        );
    }

    #[test]
    fn the_first_period_runs_to_the_end_of_the_month_quarter_or_year() {
        let december = FiscalYearEnd::new(31, 12).unwrap();
        let share = |start, months| first_period_share(december, start, months).unwrap();
        assert_eq!(share(day(2026, 1, 16), 1), dec("0.5"));
        assert_eq!(share(day(2026, 1, 1), 1), Decimal::ONE);
        assert_eq!(share(day(2026, 1, 31), 1), dec("1") / dec("30"));
        // 2.5 of 12 months, 1.5 of 3 months and one month of a year
        assert_eq!(share(day(2026, 10, 16), 12), dec("2.5") / dec("12"));
        assert_eq!(share(day(2026, 5, 16), 3), dec("0.5"));
        assert_eq!(share(day(2026, 12, 1), 12), dec("1") / dec("12"));
        // a fiscal year from April, and one whose months start on the 16th
        let march = FiscalYearEnd::new(31, 3).unwrap();
        assert_eq!(
            first_period_share(march, day(2026, 4, 1), 12).unwrap(),
            Decimal::ONE
        );
        let june = FiscalYearEnd::new(15, 6).unwrap();
        assert_eq!(
            first_period_share(june, day(2026, 6, 16), 12).unwrap(),
            Decimal::ONE
        );
    }

    #[test]
    fn a_prorated_board_takes_the_rest_at_the_end() {
        let rows = linear("1200.00", day(2026, 1, 16), 4, 1, dec("0.5"), 0);
        assert_eq!(rows.len(), 5);
        assert_eq!(rows[0].amount, dec("150.00"));
        assert_eq!(rows[4].amount, dec("150.00"));

        let share =
            first_period_share(FiscalYearEnd::new(31, 12).unwrap(), day(2026, 10, 16), 12).unwrap();
        let rows = linear("240000000.00", day(2026, 10, 16), 5, 12, share, 0);
        let amounts: Vec<Decimal> = rows.iter().map(|r| r.amount).collect();
        let year = dec("48000000.00");
        assert_eq!(
            amounts,
            [
                dec("10000000.00"),
                year,
                year,
                year,
                year,
                dec("38000000.00")
            ]
        );
    }

    #[test]
    fn a_board_rebuilt_after_postings_keeps_its_dates_and_amounts() {
        for (total, start, share) in [
            ("12000.00", day(2026, 1, 16), dec("0.5")),
            ("12000.00", day(2026, 1, 31), Decimal::ONE),
        ] {
            let board = linear(total, start, 12, 1, share, 0);
            for posted in 1..board.len() {
                let left = board[posted - 1].remaining.to_string();
                let rebuilt = linear(&left, start, 12, 1, share, posted as i32);
                let facts = |rows: &[DepreciationRow]| -> Vec<(Date, Decimal)> {
                    rows.iter().map(|r| (r.date, r.amount)).collect()
                };
                assert_eq!(facts(&rebuilt), facts(&board[posted..]));
            }
        }
        let february_and_march = linear("300.00", day(2026, 1, 31), 3, 1, Decimal::ONE, 1);
        assert_eq!(february_and_march[0].date, day(2026, 2, 28));
        assert_eq!(february_and_march[1].date, day(2026, 3, 31));
        // more postings than planned leave one last installment
        assert_eq!(
            linear("10.00", day(2026, 1, 1), 2, 1, Decimal::ONE, 5).len(),
            1
        );
    }
}
