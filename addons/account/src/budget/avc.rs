// SPDX-License-Identifier: MIT OR Apache-2.0
//! Real-Time Budget Availability Control (AVC) & Purchase Order Commitment Ledger
//! (`account.budget.commitment`) with concurrent row-locking (`FOR UPDATE`) and automatic
//! PO-to-Vendor-Bill commitment liquidation (zero double-counting).

use erp_sdk::prelude::*;

use super::{db, refresh_budget_lines};
mod allocation;
mod preview;
mod procurement;
pub use crate::product_accounts::expected_bill_accounts;
use allocation::Basis;
use erp_addon_analytic::dimensions::{Share, parse_distribution};
use erp_sdk::serde_json::{Value as Json, json};
pub use procurement::{
    ReservationRequest, record_procurement_exposure, sync_pre_po_reservations,
    sync_procurement_exposure,
};

/// Group allowed to bypass Hard-Stop AVC budget refusals for authorized overrides.
pub const BUDGET_OVERRIDE_GROUP: &str = "account.group_budget_override";

/// Result of evaluating a single spend delta against a budget line's AVC profile.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AvcVerdict {
    /// Within safe threshold.
    Ok,
    /// Exceeded warning threshold (allowed, flagged).
    Warning(String),
    /// Exceeded hard-stop blocking threshold (refused unless override group held).
    Blocked(String),
}

/// Pure exact-decimal Availability Control evaluation (default 2 decimal places).
#[allow(clippy::too_many_arguments)]
pub fn evaluate_avc(
    budget_label: &str,
    released: Decimal,
    committed: Decimal,
    actual: Decimal,
    delta: Decimal,
    avc_mode: &str,
    warning_pct: Decimal,
    blocking_pct: Decimal,
    tolerance: Decimal,
) -> AvcVerdict {
    evaluate_avc_with_scale(
        budget_label,
        released,
        committed,
        actual,
        delta,
        avc_mode,
        warning_pct,
        blocking_pct,
        tolerance,
        2,
    )
}

/// Pure exact-decimal Availability Control evaluation using the company currency's decimal scale.
#[allow(clippy::too_many_arguments)]
pub fn evaluate_avc_with_scale(
    budget_label: &str,
    released: Decimal,
    committed: Decimal,
    actual: Decimal,
    delta: Decimal,
    avc_mode: &str,
    warning_pct: Decimal,
    blocking_pct: Decimal,
    tolerance: Decimal,
    scale: u32,
) -> AvcVerdict {
    if delta <= Decimal::ZERO || avc_mode == "none" {
        return AvcVerdict::Ok;
    }
    let base = released.abs();
    let projected = committed + actual + delta;
    let warn_limit = (base * warning_pct / Decimal::from(100)).round_dp(scale);
    let block_limit = (base * blocking_pct / Decimal::from(100)).round_dp(scale) + tolerance;

    if avc_mode == "hard_stop" && projected > block_limit {
        let shortfall = (projected - block_limit).round_dp(scale);
        return AvcVerdict::Blocked(format!(
            "Budget Availability Control exceeded on '{budget_label}': Released {base}, Committed {committed}, Actual {actual}, Requested {delta}, Hard Limit {block_limit} (shortfall {shortfall}). Submit a Budget Supplement or Transfer to proceed."
        ));
    }
    if projected >= warn_limit {
        return AvcVerdict::Warning(format!(
            "Budget warning on '{budget_label}': projected spend {projected} reaches threshold {warn_limit} (Released {base})."
        ));
    }
    AvcVerdict::Ok
}

/// One spend commitment request (e.g. from a Purchase Order line on confirmation).
#[derive(Debug, Clone)]
pub struct CommitmentRequest {
    pub source_model: String,
    pub source_id: i64,
    pub source_ref: String,
    pub company_id: i64,
    /// Without one, the account that a vendor bill proposes for `product_id`.
    pub account_id: Option<i64>,
    pub product_id: Option<i64>,
    pub analytic_account_id: Option<i64>,
    pub analytic_distribution: Option<erp_sdk::serde_json::Value>,
    pub asset_id: Option<i64>,
    /// The purchase request line whose reservation this commitment replaces.
    pub request_line_id: Option<i64>,
    pub date: Date,
    pub amount: Decimal,
}

/// `account.budget.commitment`: durable encumbrance ledger tracking open Purchase Order
/// commitments and their liquidation as vendor bills are posted.
#[model(
    name = "account.budget.commitment",
    description = "Budget Commitment",
    order = "date desc, id desc",
    check_company_auto = true,
    company_access = direct(field = "company_id", branch = "exact", empty = "deny"),
    indexes = [
        ("_source_lookup", "(source_model, source_id)"),
        ("_budget_line_state", "(budget_line_id, state)"),
    ]
)]
pub struct AccountBudgetCommitment {
    /// Commitment reference (e.g. "PO00001 / Laptop").
    #[field(char, required = true, string = "Reference")]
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
    /// Budget line encumbered by this commitment.
    #[field(
        many2one,
        comodel = "account.budget.line",
        required = true,
        ondelete = "cascade",
        index = true,
        string = "Budget Line"
    )]
    pub budget_line_id: Option<RecId>,
    /// Original matching line retained after an approved year-end carryforward.
    #[field(
        many2one,
        comodel = "account.budget.line",
        ondelete = "restrict",
        string = "Original Budget Line"
    )]
    pub matched_budget_line_id: Option<RecId>,
    /// Source document model (e.g. "purchase.order.line").
    #[field(char, required = true, string = "Source Model")]
    pub source_model: Option<Arc<str>>,
    /// Source record id.
    #[field(bigint, required = true, string = "Source Record ID")]
    pub source_id: erp_sdk::BigInt,
    /// Human-readable source document number.
    #[field(char, string = "Source Document")]
    pub source_ref: Option<Arc<str>>,
    /// GL Account if applicable.
    #[field(
        many2one,
        comodel = "account.account",
        ondelete = "set null",
        string = "Account"
    )]
    pub account_id: Option<RecId>,
    /// Cost Center if applicable.
    #[field(
        many2one,
        comodel = "account.analytic.account",
        ondelete = "set null",
        string = "Cost Center"
    )]
    pub analytic_account_id: Option<RecId>,
    /// Exact share weights and matching portions for liquidation of partial bills and credits.
    #[field(json, readonly = true, copy = false)]
    pub allocation_basis: Option<Json>,
    /// Unsplit PO exposure. Reporting counts once per company, source model and source id.
    #[field(json, readonly = true, copy = false, string = "Source distribution")]
    pub source_distribution: Option<Json>,
    #[field(
        monetary,
        currency_field = "currency_id",
        readonly = true,
        copy = false,
        string = "Source ordered amount"
    )]
    pub source_ordered_amount: Decimal,
    #[field(
        monetary,
        currency_field = "currency_id",
        readonly = true,
        copy = false,
        string = "Source open amount"
    )]
    pub source_open_amount: Decimal,
    /// CIP Asset if applicable.
    #[field(
        many2one,
        comodel = "account.asset",
        ondelete = "set null",
        string = "CIP Project"
    )]
    pub asset_id: Option<RecId>,
    /// Commitment date.
    #[field(date, required = true, index = true, string = "Date")]
    pub date: Option<Date>,
    /// Original committed amount in company currency.
    #[field(monetary, currency_field = "currency_id", string = "Ordered Amount")]
    pub ordered_amount: Decimal,
    /// Portion already liquidated by posted vendor bills.
    #[field(
        monetary,
        currency_field = "currency_id",
        default = 0,
        string = "Liquidated (Billed)"
    )]
    pub liquidated_amount: Decimal,
    /// Open remaining commitment: `ordered_amount - liquidated_amount`, or nothing once the whole
    /// ordered quantity is billed.
    #[field(monetary, currency_field = "currency_id", string = "Open Commitment")]
    pub open_amount: Decimal,
    /// Lifecycle status.
    #[field(
        selection,
        selection = [
            ("open", "Open"),
            ("partially_billed", "Partially Liquidated"),
            ("closed", "Fully Liquidated"),
            ("cancelled", "Released / Cancelled"),
            ("superseded", "Superseded"),
        ],
        required = true,
        default = "open",
        index = true,
        string = "Status"
    )]
    pub state: Option<Arc<str>>,
}

#[methods(AccountBudgetCommitment, addon = "account")]
impl AccountBudgetCommitment {
    #[method(override)]
    async fn write(
        this: &RecordSet<AccountBudgetCommitment>,
        tx: &mut Transaction,
        vals: RawVals,
        sup: Super,
    ) -> Result<()> {
        if !this.env().su() {
            return Err(Error::user(
                "Budget commitments are managed automatically by Purchase Order confirmation and Vendor Bill posting and cannot be edited manually.",
            ));
        }
        sup.call(tx, this.as_records(), (vals,)).await
    }

    #[method(override)]
    async fn unlink(
        this: &RecordSet<AccountBudgetCommitment>,
        tx: &mut Transaction,
        sup: Super,
    ) -> Result<()> {
        if !this.env().su() {
            return Err(Error::user(
                "Budget commitments cannot be deleted manually; cancel the originating Purchase Order to release commitments.",
            ));
        }
        sup.call(tx, this.as_records(), ()).await
    }
}

struct MatchedBudgetLine {
    id: i64,
    check_commitments: bool,
    basis: Basis,
    rounding: Decimal,
}

async fn verdict_on_change(
    tx: &mut Transaction,
    line: i64,
    actual_delta: Decimal,
    procurement_delta: Decimal,
) -> Result<AvcVerdict> {
    let rows = tx.query(
        "SELECT (b.name || ' / ' || l.name)::text, COALESCE(l.released_amount,0),
                COALESCE(l.committed_amount,0)+COALESCE(l.reserved_amount,0), COALESCE(l.practical_amount,0),
                COALESCE(p.avc_mode,'none')::text, COALESCE(p.warning_threshold_pct,80),
                COALESCE(p.blocking_threshold_pct,100), COALESCE(p.tolerance_amount,0),
                c.decimal_places::int4, COALESCE(p.check_commitments,true)
         FROM account_budget_line l JOIN account_budget b ON b.id=l.budget_id
         JOIN res_currency c ON c.id=l.currency_id LEFT JOIN account_budget_profile p ON p.id=b.profile_id
         WHERE l.id=$1", &[&line]).await?;
    let r = rows
        .first()
        .ok_or_else(|| Error::missing("Budget line disappeared during availability control."))?;
    let label: String = r.try_get(0).map_err(db)?;
    let mode: String = r.try_get(4).map_err(db)?;
    let scale = u32::try_from(r.try_get::<_, i32>(8).map_err(db)?).map_err(db)?;
    let (exposure, delta) = if r.try_get(9).map_err(db)? {
        (r.try_get(2).map_err(db)?, actual_delta + procurement_delta)
    } else {
        (Decimal::ZERO, actual_delta)
    };
    Ok(evaluate_avc_with_scale(
        &label,
        r.try_get(1).map_err(db)?,
        exposure,
        r.try_get(3).map_err(db)?,
        delta,
        &mode,
        r.try_get(5).map_err(db)?,
        r.try_get(6).map_err(db)?,
        r.try_get(7).map_err(db)?,
        scale,
    ))
}

async fn matching_budget_lines(
    tx: &mut Transaction,
    company_id: i64,
    date: Date,
    account_id: Option<i64>,
    shares: &[Share],
    asset_id: Option<i64>,
    held: &[i64],
) -> Result<Vec<MatchedBudgetLine>> {
    // An uncoded source still matches GL-only and asset-only budgets.
    let slices = if shares.is_empty() {
        json!([[]])
    } else {
        json!(shares.iter().map(|s| &s.accounts).collect::<Vec<_>>())
    };
    let rows = tx
        .query(
            include_str!("avc/matching.sql"),
            &[&company_id, &date, &account_id, &slices, &asset_id, &held],
        )
        .await?;
    rows.iter()
        .map(|r| {
            Ok(MatchedBudgetLine {
                id: r.try_get(0).map_err(db)?,
                check_commitments: r.try_get(1).map_err(db)?,
                basis: Basis::new(shares, &r.try_get::<_, Vec<i32>>(2).map_err(db)?)?,
                rounding: r.try_get(3).map_err(db)?,
            })
        })
        .collect()
}

async fn has_override_right(tx: &mut Transaction, env: &Env) -> Result<bool> {
    if env.su() {
        return Ok(false);
    }
    tx.has_group(env, BUDGET_OVERRIDE_GROUP).await
}

/// Checks AVC and records durable Purchase Commitments for confirmed order lines.
/// Refuses loudly when any matched `hard_stop` budget line would be exceeded (unless the user
/// belongs to `account.group_budget_override`).
pub async fn check_and_record_commitments(
    tx: &mut Transaction,
    env: &Env,
    requests: &[CommitmentRequest],
) -> Result<()> {
    sync_procurement_exposure(tx, env, &[], requests).await
}

/// Releases open commitments when their source purchase order lines are cancelled.
pub async fn release_commitments_for_source(
    tx: &mut Transaction,
    source_model: &str,
    source_ids: &[i64],
) -> Result<()> {
    if source_ids.is_empty() {
        return Ok(());
    }
    let rows = tx
        .query(
            "UPDATE account_budget_commitment \
             SET state = 'cancelled', open_amount = 0, source_open_amount=0, write_date = now() AT TIME ZONE 'UTC' \
             WHERE source_model = $1 AND source_id = ANY($2::int8[]) \
               AND state IN ('open','partially_billed','closed') \
             RETURNING budget_line_id::int8",
            &[&source_model, &source_ids],
        )
        .await?;
    let mut touched = Vec::new();
    for r in rows {
        let bl_id: i64 = r.try_get(0).map_err(db)?;
        if !touched.contains(&bl_id) {
            touched.push(bl_id);
        }
    }
    if !touched.is_empty() {
        tx.invalidate_model(
            "account.budget.commitment",
            Some(&["source_open_amount", "open_amount", "state"]),
        )
        .await?;
        touched.sort_unstable();
        touched.dedup();
        refresh_budget_lines(tx, &touched).await?;
    }
    Ok(())
}

/// Compute the absolute liquidation from all linked bills minus credits. Each overlapping
/// budget sees the complete purchase line. The signed return value is the released commitment
/// for each budget, so posting tests only the increase in total assigned exposure.
async fn reconcile_linked_bills(
    tx: &mut Transaction,
    changed_moves: &[i64],
    posting_moves: &[i64],
    apply: bool,
) -> Result<std::collections::BTreeMap<i64, Decimal>> {
    let mut released = std::collections::BTreeMap::new();
    if changed_moves.is_empty() || tx.registry().model("purchase.direct.bill.line").is_none() {
        return Ok(released);
    }
    let rows=tx.query(
        "SELECT c.id::int8,c.source_id::int8,c.budget_line_id::int8,c.ordered_amount,c.open_amount,c.allocation_basis,cur.rounding,CASE WHEN c.allocation_basis IS NULL THEN c.ordered_amount ELSE c.source_ordered_amount END,c.source_open_amount,c.liquidated_amount
         FROM account_budget_commitment c JOIN res_currency cur ON cur.id=c.currency_id WHERE c.source_model='purchase.order.line'
         AND c.state IN ('open','partially_billed','closed') AND c.source_id IN (
           SELECT purchase_line_id FROM purchase_direct_bill_line WHERE bill_id=ANY($1::int8[]))
         ORDER BY c.source_id,c.id FOR UPDATE OF c", &[&changed_moves]).await?;
    let mut changed_source = false;
    let mut previous = None;
    let mut net = Decimal::ZERO;
    let mut complete = false;
    for row in rows {
        let id: i64 = row.try_get(0).map_err(db)?;
        let po: i64 = row.try_get(1).map_err(db)?;
        let budget: i64 = row.try_get(2).map_err(db)?;
        let ordered: Decimal = row.try_get(3).map_err(db)?;
        if ordered < Decimal::ZERO {
            return Err(Error::validation(format!(
                "Commitment {id} has a negative ordered amount."
            )));
        }
        let prior: Decimal = row.try_get(4).map_err(db)?;
        if previous != Some(po) {
            (net, complete) = procurement::posted_purchase(tx, po, posting_moves).await?;
            previous = Some(po);
        }
        let (billed, open, state) = procurement::commitment_balance(
            ordered,
            Basis::read(row.try_get::<_, Option<Json>>(5).map_err(db)?.as_ref())?
                .amount(net, row.try_get(6).map_err(db)?)?,
            complete,
        );
        let source_ordered: Decimal = row.try_get(7).map_err(db)?;
        let (_, source_open, _) = procurement::commitment_balance(source_ordered, net, complete);
        let previous_source: Option<Decimal> = row.try_get(8).map_err(db)?;
        let previous_billed: Option<Decimal> = row.try_get(9).map_err(db)?;
        if prior != open {
            *released.entry(budget).or_default() += prior - open;
        }
        if apply
            && (prior != open
                || previous_source != Some(source_open)
                || previous_billed != Some(billed))
        {
            changed_source = true;
            tx.execute(
                "UPDATE account_budget_commitment SET liquidated_amount=$2,open_amount=$3,state=$4,source_open_amount=$5,source_ordered_amount=$6,
                         write_date=now() AT TIME ZONE 'UTC' WHERE id=$1",
                &[&id, &billed, &open, &state,&source_open,&source_ordered],
            )
            .await?;
        }
    }
    if changed_source {
        tx.invalidate_model(
            "account.budget.commitment",
            Some(&[
                "liquidated_amount",
                "open_amount",
                "state",
                "source_ordered_amount",
                "source_open_amount",
            ]),
        )
        .await?;
    }
    Ok(released)
}

/// Reset is called after the move state is changed to draft. Recalculate the PO from the
/// other posted bills/credits, including any overbilling still outstanding. The caller also
/// refreshes budget lines matching the reset journal dimensions.
pub async fn restore_commitments_and_refresh_for_reset_moves(
    tx: &mut Transaction,
    move_ids: &[i64],
) -> Result<()> {
    if move_ids.is_empty() {
        return Ok(());
    }
    if !lock_budget_lines_for_moves(tx, move_ids).await? {
        return Ok(());
    }
    let changes = reconcile_linked_bills(tx, move_ids, &[], true).await?;
    refresh_budget_lines(tx, &changes.into_keys().collect::<Vec<_>>()).await
}

async fn lock_budget_lines_for_moves(tx: &mut Transaction, move_ids: &[i64]) -> Result<bool> {
    let rows = tx
        .query(
            "SELECT l.id FROM account_budget_line l JOIN account_budget b ON b.id=l.budget_id
              WHERE b.company_id IN (SELECT company_id FROM account_move WHERE id=ANY($1::int8[]))
              AND COALESCE(b.budget_type,'opex') IN ('opex','capex')
              AND (b.state='validate' OR EXISTS (
                SELECT 1 FROM account_budget_commitment c WHERE c.budget_line_id=l.id
                AND c.state IN ('open','partially_billed','closed')))
              ORDER BY l.id FOR UPDATE OF l",
            &[&move_ids],
        )
        .await?;
    Ok(!rows.is_empty())
}

/// Signed actuals per matched budget and the moves responsible for them.
/// The preview and posting must use the same date, dimensions and rounding.
async fn move_spend(
    tx: &mut Transaction,
    move_ids: &[i64],
    dates: &[Date],
) -> Result<std::collections::BTreeMap<i64, (Decimal, std::collections::BTreeSet<i64>)>> {
    let lines = tx
        .query(
            "WITH md AS (SELECT * FROM unnest($1::int8[], $2::date[]) AS t(move_id, eff_date)) \
             SELECT l.id::int8, l.company_id::int8, md.eff_date, l.account_id::int8, \
                    l.analytic_account_id::int8, l.asset_id::int8, COALESCE(l.balance, 0), \
                    COALESCE(a.internal_group, '')::text, l.move_id::int8, l.analytic_distribution \
             FROM md \
             JOIN account_move_line l ON l.move_id = md.move_id \
             JOIN account_account a ON a.id = l.account_id \
             WHERE l.account_id IS NOT NULL \
               AND COALESCE(l.balance, 0) <> 0 \
               AND (a.internal_group IN ('expense', 'asset') OR l.asset_id IS NOT NULL) \
             ORDER BY l.id",
            &[&move_ids, &dates],
        )
        .await?;
    let mut postings =
        std::collections::BTreeMap::<i64, (Decimal, std::collections::BTreeSet<i64>)>::new();
    for row in lines {
        let company_id: i64 = row.try_get(1).map_err(db)?;
        let date: Date = row.try_get(2).map_err(db)?;
        let account_id: i64 = row.try_get(3).map_err(db)?;
        let analytic_id: Option<i64> = row.try_get(4).map_err(db)?;
        let asset_id: Option<i64> = row.try_get(5).map_err(db)?;
        let spend: Decimal = row.try_get(6).map_err(db)?;
        let move_id: i64 = row.try_get(8).map_err(db)?;
        let raw: Option<Json> = row.try_get(9).map_err(db)?;
        let shares = parse_distribution(raw.as_ref(), analytic_id)?;
        for bl in matching_budget_lines(
            tx,
            company_id,
            date,
            Some(account_id),
            &shares,
            asset_id,
            &[],
        )
        .await?
        {
            let (sum, docs) = postings.entry(bl.id).or_default();
            *sum += bl.basis.amount(spend, bl.rounding)?;
            docs.insert(move_id);
        }
    }
    Ok(postings)
}

/// Evaluates real-time AVC on journal entries / vendor bills being posted (`post_moves`),
/// liquidating any linked PO commitments atomically (zero double-counting), and returns
/// the matched budget line IDs so the caller refreshes their utilization metrics right after
/// `set_state("posted")` and analytic line generation.
pub async fn check_and_apply_move_avc(
    tx: &mut Transaction,
    env: &Env,
    move_dates: &[(i64, Date)],
) -> Result<Vec<i64>> {
    let enabled = erp_addon_base::feature_gate::group_enabled(tx, crate::BUDGET_AVC_GROUP).await?;
    apply_move_avc(tx, env, move_dates, enabled).await
}

pub(crate) async fn apply_move_avc(
    tx: &mut Transaction,
    env: &Env,
    move_dates: &[(i64, Date)],
    enabled: bool,
) -> Result<Vec<i64>> {
    if move_dates.is_empty() {
        return Ok(Vec::new());
    }
    let (move_ids, dates): (Vec<i64>, Vec<Date>) = move_dates.iter().copied().unzip();
    if !lock_budget_lines_for_moves(tx, &move_ids).await? {
        return Ok(Vec::new());
    }
    // An invoice must liquidate an existing obligation even after AVC was switched off.
    let released = reconcile_linked_bills(tx, &move_ids, &move_ids, true).await?;
    if !enabled {
        return Ok(released.into_keys().collect());
    }
    let mut postings = move_spend(tx, &move_ids, &dates).await?;
    let mut touched_budget_lines: Vec<_> = released.keys().copied().collect();
    let can_override = has_override_right(tx, env).await?;
    // A linked credit can reopen a commitment in another fiscal period from the
    // posted actual. Include that line even if no journal item matches its period.
    for (&id, delta) in &released {
        if *delta < Decimal::ZERO {
            postings
                .entry(id)
                .or_insert_with(|| (Decimal::ZERO, move_ids.iter().copied().collect()));
        }
    }
    let mut warnings_by_move = std::collections::BTreeMap::<i64, Vec<String>>::new();
    let mut blocks = Vec::new();
    for (id, (spend, docs)) in postings {
        touched_budget_lines.push(id);
        let verdict = verdict_on_change(
            tx,
            id,
            spend,
            -released.get(&id).copied().unwrap_or_default(),
        )
        .await?;
        let warning = match verdict {
            AvcVerdict::Blocked(msg) if !can_override => {
                blocks.push(msg);
                continue;
            }
            AvcVerdict::Blocked(msg) => format!("[AVC Override] {msg}"),
            AvcVerdict::Warning(msg) => msg,
            AvcVerdict::Ok => continue,
        };
        for mid in docs {
            warnings_by_move
                .entry(mid)
                .or_default()
                .push(warning.clone());
        }
    }
    if !blocks.is_empty() {
        return Err(Error::user(blocks.join("\n")));
    }
    if !warnings_by_move.is_empty() && tx.registry().model("mail.message").is_some() {
        let escape_html = |text: &str| {
            text.replace('&', "&amp;")
                .replace('<', "&lt;")
                .replace('>', "&gt;")
        };
        let clean_env = crate::moves::post::strip_default_context(env).sudo(true);
        let msg_model = clean_env.records("mail.message")?;
        let mut msg_vals = Vec::with_capacity(warnings_by_move.len());
        for (mid, msgs) in warnings_by_move {
            let body_html = msgs
                .iter()
                .map(|m| format!("<p>{}</p>", escape_html(m)))
                .collect::<String>();
            let mut v = RawVals::new();
            v.insert("model".into(), Cell::Str("account.move".into()));
            v.insert("res_id".into(), Cell::Id(mid));
            v.insert("message_type".into(), Cell::Str("notification".into()));
            v.insert("body".into(), Cell::Str(body_html.into()));
            msg_vals.push(v);
        }
        msg_model.create(tx, msg_vals).await?;
    }
    touched_budget_lines.sort_unstable();
    touched_budget_lines.dedup();
    Ok(touched_budget_lines)
}

#[cfg(test)]
mod tests {
    use super::{AvcVerdict, evaluate_avc};
    use erp_sdk::Decimal;
    use std::str::FromStr;

    #[test]
    fn avc_blocks_when_committed_plus_actual_plus_new_exceeds_released_plus_tolerance() {
        let released = Decimal::from_str("10000.00").unwrap();
        let committed = Decimal::from_str("4000.00").unwrap();
        let actual = Decimal::from_str("5500.00").unwrap();
        let new_po = Decimal::from_str("600.00").unwrap(); // total 10100 > 10000
        let verdict = evaluate_avc(
            "FY26 IT / Cloud",
            released,
            committed,
            actual,
            new_po,
            "hard_stop",
            Decimal::from(80),
            Decimal::from(100),
            Decimal::ZERO,
        );
        assert!(matches!(verdict, AvcVerdict::Blocked(_)));

        // Within $200 tolerance grace buffer -> warning instead of block
        let with_tol = evaluate_avc(
            "FY26 IT / Cloud",
            released,
            committed,
            actual,
            new_po,
            "hard_stop",
            Decimal::from(80),
            Decimal::from(100),
            Decimal::from(200),
        );
        assert!(matches!(with_tol, AvcVerdict::Warning(_)));
    }
}
