// SPDX-License-Identifier: MIT OR Apache-2.0
//! Keep the remaining estimate of an approved requisition and the contractual value
//! of its purchase orders in separate ledgers, checked together against each budget.

use std::collections::{BTreeMap, BTreeSet};

use super::*;
use erp_sdk::{Notice, NoticeKind};

/// Absolute open estimate of one approved purchase request line in company currency.
#[derive(Debug, Clone)]
pub struct ReservationRequest {
    pub source_id: i64,
    pub source_ref: String,
    pub company_id: i64,
    /// Without one, the account that a vendor bill proposes for `product_id`.
    pub account_id: Option<i64>,
    pub product_id: Option<i64>,
    pub analytic_account_id: Option<i64>,
    pub analytic_distribution: Option<erp_sdk::serde_json::Value>,
    pub asset_id: Option<i64>,
    pub date: Date,
    pub amount: Decimal,
}

/// The outstanding portion of one approved request assigned to one matching budget line.
#[model(
    name = "account.budget.reservation",
    description = "Purchase Request Reservation",
    order = "date desc, id desc",
    check_company_auto = true,
    company_access = direct(field = "company_id", branch = "exact", empty = "deny"),
    constraints = [("_source_budget", "UNIQUE (source_id, budget_line_id)", "A request line has one reservation per budget line.")],
    indexes = [("_budget", "(budget_line_id)")]
)]
pub struct AccountBudgetReservation {
    #[field(char, required = true, string = "Reference")]
    pub name: Option<Arc<str>>,
    #[field(many2one, comodel = "res.company", required = true, string = "Company")]
    pub company_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "res.currency",
        related = "company_id.currency_id",
        store = true,
        string = "Currency"
    )]
    pub currency_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "account.budget.line",
        required = true,
        ondelete = "cascade",
        string = "Budget Line"
    )]
    pub budget_line_id: Option<RecId>,
    /// The line matched by the source dimensions, retained when year-end moves the funds.
    #[field(
        many2one,
        comodel = "account.budget.line",
        ondelete = "restrict",
        string = "Original Budget Line"
    )]
    pub matched_budget_line_id: Option<RecId>,
    #[field(bigint, required = true, string = "Purchase Request Line ID")]
    pub source_id: BigInt,
    #[field(char, required = true, string = "Purchase Request")]
    pub source_ref: Option<Arc<str>>,
    #[field(date, required = true, string = "Request Date")]
    pub date: Option<Date>,
    #[field(
        monetary,
        currency_field = "currency_id",
        default = 0,
        string = "Open Reservation"
    )]
    pub open_amount: Decimal,
}

#[methods(AccountBudgetReservation, addon = "account")]
impl AccountBudgetReservation {
    #[method(override)]
    async fn create(
        this: &RecordSet<AccountBudgetReservation>,
        tx: &mut Transaction,
        vals_list: Vec<RawVals>,
        sup: Super,
    ) -> Result<Records> {
        if !this.env().su() {
            return Err(Error::access(
                "Reservations are managed by the approved purchase request.",
            ));
        }
        sup.call(tx, this.as_records(), (vals_list,)).await
    }
    #[method(override)]
    async fn write(
        this: &RecordSet<AccountBudgetReservation>,
        tx: &mut Transaction,
        vals: RawVals,
        sup: Super,
    ) -> Result<()> {
        if !this.env().su() {
            return Err(Error::access(
                "To change a reservation, change its purchase request or linked order.",
            ));
        }
        sup.call(tx, this.as_records(), (vals,)).await
    }
    #[method(override)]
    async fn unlink(
        this: &RecordSet<AccountBudgetReservation>,
        tx: &mut Transaction,
        sup: Super,
    ) -> Result<()> {
        if !this.env().su() {
            return Err(Error::access(
                "Release a reservation through its purchase request.",
            ));
        }
        sup.call(tx, this.as_records(), ()).await
    }
}

/// Net source balance after all linked posted bills, credits, and reset-to-draft documents.
/// The amount ordered is the maximum that can be liquidated, including overbilling. Nothing stays
/// open once the whole quantity is billed, also at a lower price or exchange rate.
pub(super) fn commitment_balance(
    ordered: Decimal,
    net_billed: Decimal,
    complete: bool,
) -> (Decimal, Decimal, &'static str) {
    let billed = net_billed.clamp(Decimal::ZERO, ordered);
    let open = if complete {
        Decimal::ZERO
    } else {
        ordered - billed
    };
    let state = if open.is_zero() {
        "closed"
    } else if billed.is_zero() {
        "open"
    } else {
        "partially_billed"
    };
    (billed, open, state)
}

/// The net amount of the linked posted bills, and whether they cover the ordered quantity.
pub(super) async fn posted_purchase(
    tx: &mut Transaction,
    po_line: i64,
    posting_moves: &[i64],
) -> Result<(Decimal, bool)> {
    if tx.registry().model("purchase.direct.bill.line").is_none() {
        return Ok((Decimal::ZERO, false));
    }
    let rows = tx.query(
        "SELECT COALESCE(SUM(CASE WHEN l.bill_commercial_only THEN
            (SELECT SUM(part.balance) FROM account_move_line part WHERE part.bill_source_line_id=l.id)
            ELSE l.balance END), 0),
            COALESCE(SUM(CASE WHEN m.move_type='in_refund' THEN -l.quantity ELSE l.quantity END)
                     FILTER (WHERE l.display_type='product')
                     >= (SELECT p.product_qty FROM purchase_order_line p WHERE p.id=$1), false)
         FROM purchase_direct_bill_line s
         JOIN account_move_line l ON l.id=s.bill_line_id AND l.move_id=s.bill_id AND l.company_id=s.company_id
         JOIN account_move m ON m.id=l.move_id AND m.company_id=s.company_id
         WHERE s.purchase_line_id=$1 AND (m.state='posted' OR m.id=ANY($2::int8[]))",
        &[&po_line, &posting_moves],
    )
    .await?;
    Ok((
        rows[0].try_get(0).map_err(db)?,
        rows[0].try_get(1).map_err(db)?,
    ))
}

#[derive(Clone, Copy)]
enum Stage {
    Request,
    Order,
}
impl Stage {
    fn model(self) -> &'static str {
        match self {
            Self::Request => "account.budget.reservation",
            Self::Order => "account.budget.commitment",
        }
    }
}

struct Change {
    stage: Stage,
    existing_id: Option<i64>,
    matched_id: i64,
    budget_id: i64,
    source: CommitmentRequest,
    // Retiring a commitment is distinct from fully billing it. A credit must only reopen the latter.
    retire: bool,
    billed: Decimal,
    complete: bool,
    ordered: Decimal,
    source_open: Decimal,
    basis: Option<Json>,
    open: Decimal,
}
impl Change {
    fn values(&self, suffix: &str) -> RawVals {
        let src = &self.source;
        let mut v = RawVals::new()
            .set_cell(
                "name",
                Cell::Str(format!("{}{suffix}", src.source_ref).into()),
            )
            .set_cell("company_id", Cell::Id(src.company_id))
            .set_cell("source_ref", Cell::Str(src.source_ref.as_str().into()))
            .set_cell("source_id", Cell::BigInt(BigInt::from_i64(src.source_id)))
            .set_cell("budget_line_id", Cell::Id(self.budget_id))
            .set_cell("matched_budget_line_id", Cell::Id(self.matched_id))
            .set_cell("date", Cell::Date(src.date))
            .set_cell("open_amount", Cell::Decimal(self.open));
        if matches!(self.stage, Stage::Order) {
            if self.retire {
                return RawVals::new()
                    .set_cell("state", Cell::Str("cancelled".into()))
                    .set_cell("source_open_amount", Cell::Decimal(Decimal::ZERO))
                    .set_cell("open_amount", Cell::Decimal(Decimal::ZERO));
            }
            let (billed, _, state) = commitment_balance(self.ordered, self.billed, self.complete);
            v = v
                .set_cell("source_model", Cell::Str(src.source_model.as_str().into()))
                .set_cell(
                    "allocation_basis",
                    self.basis
                        .clone()
                        .map_or(Cell::Null, |v| Cell::Json(Arc::new(v))),
                )
                .set_cell(
                    "source_distribution",
                    src.analytic_distribution
                        .clone()
                        .map_or(Cell::Null, |v| Cell::Json(Arc::new(v))),
                )
                .set_cell("source_ordered_amount", Cell::Decimal(src.amount))
                .set_cell("source_open_amount", Cell::Decimal(self.source_open))
                .set_cell("ordered_amount", Cell::Decimal(self.ordered))
                .set_cell("state", Cell::Str(state.into()))
                .set_cell("liquidated_amount", Cell::Decimal(billed));
            for (key, id) in [
                ("account_id", src.account_id),
                ("analytic_account_id", src.analytic_account_id),
                ("asset_id", src.asset_id),
            ] {
                v = v.set_cell(key, id.map_or(Cell::Null, Cell::Id));
            }
        }
        v
    }
}

struct Existing {
    row: i64,
    budget_id: i64,
    open: Decimal,
    /// The budget still takes this document: active, closed, or the next one that a year-end
    /// carryforward prepared. Not once it was cancelled or reset to draft.
    holds: bool,
}

async fn active_rows(
    tx: &mut Transaction,
    stage: Stage,
    src: &CommitmentRequest,
) -> Result<BTreeMap<i64, Existing>> {
    let rows=match stage {
        Stage::Order => tx.query(
            "SELECT c.id::int8,c.budget_line_id::int8,COALESCE(c.matched_budget_line_id,c.budget_line_id)::int8,c.open_amount,
                (b.state IN ('validate','done') OR (b.state<>'cancel' AND c.matched_budget_line_id<>c.budget_line_id)) IS TRUE
             FROM account_budget_commitment c JOIN account_budget_line l ON l.id=c.budget_line_id JOIN account_budget b ON b.id=l.budget_id
             WHERE c.company_id=$1 AND c.source_model=$2 AND c.source_id=$3 AND c.state IN ('open','partially_billed','closed')
             ORDER BY c.id FOR UPDATE OF c", &[&src.company_id,&src.source_model,&src.source_id]).await?,
        Stage::Request => tx.query(
            "SELECT r.id::int8,r.budget_line_id::int8,COALESCE(r.matched_budget_line_id,r.budget_line_id)::int8,r.open_amount,
                (b.state IN ('validate','done') OR (b.state<>'cancel' AND r.matched_budget_line_id<>r.budget_line_id)) IS TRUE
             FROM account_budget_reservation r JOIN account_budget_line l ON l.id=r.budget_line_id JOIN account_budget b ON b.id=l.budget_id
             WHERE r.company_id=$1 AND r.source_id=$2 ORDER BY r.id FOR UPDATE OF r",
             &[&src.company_id,&src.source_id]).await?,
    };
    let mut existing = BTreeMap::new();
    for r in rows {
        let key = r.try_get(2).map_err(db)?;
        if existing
            .insert(
                key,
                Existing {
                    row: r.try_get(0).map_err(db)?,
                    budget_id: r.try_get(1).map_err(db)?,
                    open: r.try_get(3).map_err(db)?,
                    holds: r.try_get(4).map_err(db)?,
                },
            )
            .is_some()
        {
            return Err(Error::validation(format!(
                "Duplicate active budget allocation for {} on line {key}.",
                src.source_ref
            )));
        }
    }
    Ok(existing)
}

/// The budget lines of a request line's reservations that a year-end carryforward moved, by the
/// line they matched first. A converted reservation keeps its row.
async fn moved_reservations(
    tx: &mut Transaction,
    company: i64,
    request_line: i64,
) -> Result<BTreeMap<i64, i64>> {
    tx.query(
        "SELECT r.matched_budget_line_id::int8,r.budget_line_id::int8 FROM account_budget_reservation r
         JOIN account_budget_line l ON l.id=r.budget_line_id JOIN account_budget b ON b.id=l.budget_id
         WHERE r.company_id=$1 AND r.source_id=$2 AND r.matched_budget_line_id<>r.budget_line_id AND b.state<>'cancel'",
        &[&company, &request_line],
    )
    .await?
    .iter()
    .map(|r| Ok((r.try_get(0).map_err(db)?, r.try_get(1).map_err(db)?)))
    .collect()
}

/// Give each source without an account the one of its future vendor bill.
async fn fill_accounts(
    tx: &mut Transaction,
    env: &Env,
    sources: &mut [(Stage, CommitmentRequest)],
) -> Result<()> {
    let open = |src: &CommitmentRequest| {
        src.amount > Decimal::ZERO && src.account_id.is_none() && src.asset_id.is_none()
    };
    let mut wanted = BTreeMap::<(i64, Date), BTreeSet<i64>>::new();
    for (_, src) in sources.iter().filter(|(_, src)| open(src)) {
        if let Some(product) = src.product_id {
            wanted
                .entry((src.company_id, src.date))
                .or_default()
                .insert(product);
        }
    }
    let mut found = BTreeMap::new();
    for ((company, date), products) in wanted {
        let accounts = expected_bill_accounts(tx, env, company, date, &products).await?;
        found.insert((company, date), accounts);
    }
    for (_, src) in sources.iter_mut().filter(|(_, src)| open(src)) {
        src.account_id = src.product_id.and_then(|product| {
            found
                .get(&(src.company_id, src.date))?
                .get(&product)
                .copied()
        });
    }
    Ok(())
}

/// Synchronize approved request estimates without changing any purchase orders.
pub async fn sync_pre_po_reservations(
    tx: &mut Transaction,
    env: &Env,
    reservations: &[ReservationRequest],
) -> Result<()> {
    sync_procurement_exposure(tx, env, reservations, &[]).await
}

/// Apply all absolute source amounts in the caller's transaction. Evaluate the net
/// increase per locked budget line before either ledger is written. A zero releases
/// prior exposure, including allocations on dimensions removed from the source.
pub async fn sync_procurement_exposure(
    tx: &mut Transaction,
    env: &Env,
    reservations: &[ReservationRequest],
    commitments: &[CommitmentRequest],
) -> Result<()> {
    apply_exposure(tx, env, reservations, commitments, true).await
}

/// Record orders and requests that were approved before their budget. They are obligations
/// already, so a line that they exceed shows its status and nothing is refused.
pub async fn record_procurement_exposure(
    tx: &mut Transaction,
    env: &Env,
    reservations: &[ReservationRequest],
    commitments: &[CommitmentRequest],
) -> Result<()> {
    apply_exposure(tx, env, reservations, commitments, false).await
}

async fn apply_exposure(
    tx: &mut Transaction,
    env: &Env,
    reservations: &[ReservationRequest],
    commitments: &[CommitmentRequest],
    enforce: bool,
) -> Result<()> {
    if reservations.is_empty() && commitments.is_empty() {
        return Ok(());
    }
    let mut sources = Vec::with_capacity(reservations.len() + commitments.len());
    for src in reservations {
        sources.push((
            Stage::Request,
            CommitmentRequest {
                source_model: "purchase.request.line".into(),
                source_id: src.source_id,
                source_ref: src.source_ref.clone(),
                company_id: src.company_id,
                account_id: src.account_id,
                product_id: src.product_id,
                analytic_account_id: src.analytic_account_id,
                analytic_distribution: src.analytic_distribution.clone(),
                asset_id: src.asset_id,
                request_line_id: None,
                date: src.date,
                amount: src.amount,
            },
        ));
    }
    sources.extend(commitments.iter().cloned().map(|src| (Stage::Order, src)));
    let mut keys = BTreeSet::new();
    let mut companies = BTreeSet::new();
    for (stage, src) in &sources {
        if src.amount < Decimal::ZERO
            || src.source_id <= 0
            || src.company_id <= 0
            || src.source_ref.trim().is_empty()
            || src.source_model.trim().is_empty()
            || !keys.insert((stage.model(), src.source_model.as_str(), src.source_id))
        {
            return Err(Error::validation(
                "Each procurement allocation requires a unique source, company and nonnegative amount.",
            ));
        }
        companies.insert(src.company_id);
    }
    let companies: Vec<_> = companies.into_iter().collect();
    let allowed = tx.companies(env).await?;
    if companies
        .iter()
        .any(|id| !allowed.iter().any(|c| c.get() == *id))
    {
        return Err(Error::access(
            "The procurement document must belong to a selected company.",
        ));
    }
    tx.flush().await?;
    if enforce {
        // A budget that is approved at this moment counts the documents it can see. This write
        // makes one of the two calls start again, so that the budget cannot miss this document.
        let dates: Vec<Date> = sources.iter().map(|(_, src)| src.date).collect();
        tx.execute(
            "UPDATE account_budget b SET write_date=b.write_date
             WHERE b.company_id=ANY($1::int8[]) AND b.state IN ('draft','confirm')
               AND COALESCE(b.budget_type,'opex') IN ('opex','capex') AND EXISTS (
                   SELECT 1 FROM account_budget_line l JOIN unnest($2::date[]) AS d(day)
                   ON d.day BETWEEN l.date_from AND l.date_to WHERE l.budget_id=b.id)",
            &[&companies, &dates],
        )
        .await?;
    }
    let locked = tx.query("SELECT l.id::int8 FROM account_budget_line l JOIN account_budget b ON b.id=l.budget_id
              WHERE b.company_id=ANY($1::int8[]) AND COALESCE(b.budget_type,'opex') IN ('opex','capex')
              AND (b.state='validate'
                   OR EXISTS (SELECT 1 FROM account_budget_commitment c WHERE c.budget_line_id=l.id AND c.state IN ('open','partially_billed','closed'))
                   OR EXISTS (SELECT 1 FROM account_budget_reservation r WHERE r.budget_line_id=l.id AND r.open_amount>0))
              ORDER BY l.id FOR UPDATE OF l",&[&companies]).await?;
    if locked.is_empty() {
        return Ok(());
    }
    let enabled = erp_addon_base::feature_gate::group_enabled(tx, crate::BUDGET_AVC_GROUP).await?;
    if enabled {
        fill_accounts(tx, env, &mut sources).await?;
    }
    let mut changes = Vec::new();
    let mut deltas = BTreeMap::<i64, Decimal>::new();
    for (stage, src) in sources {
        let mut old = active_rows(tx, stage, &src).await?;
        if enabled && src.amount > Decimal::ZERO {
            let moved = match src.request_line_id {
                Some(line) => moved_reservations(tx, src.company_id, line).await?,
                None => BTreeMap::new(),
            };
            // A document keeps the lines it holds, also after their budget was closed.
            let mut held: Vec<_> = old
                .iter()
                .filter(|(orig, prev)| {
                    prev.holds
                        && (matches!(stage, Stage::Order)
                            || !prev.open.is_zero()
                            || prev.budget_id != **orig)
                })
                .map(|(&orig, _)| orig)
                .collect();
            held.extend(moved.keys());
            let shares =
                parse_distribution(src.analytic_distribution.as_ref(), src.analytic_account_id)?;
            let matches = matching_budget_lines(
                tx,
                src.company_id,
                src.date,
                src.account_id,
                &shares,
                src.asset_id,
                &held,
            )
            .await?;
            let (billed, complete) = if matches!(stage, Stage::Order)
                && src.source_model == "purchase.order.line"
                && !matches.is_empty()
            {
                posted_purchase(tx, src.source_id, &[]).await?
            } else {
                (Decimal::ZERO, false)
            };
            let (_, source_open, _) = commitment_balance(src.amount, billed, complete);
            for m in matches.into_iter().filter(|m| m.check_commitments) {
                let ordered = m.basis.amount(src.amount, m.rounding)?;
                let billed = m.basis.amount(billed, m.rounding)?;
                let (_, open, _) = commitment_balance(ordered, billed, complete);
                let prior = old.remove(&m.id);
                let budget_id = prior
                    .as_ref()
                    .filter(|p| p.holds)
                    .map(|p| p.budget_id)
                    .or_else(|| moved.get(&m.id).copied())
                    .unwrap_or(m.id);
                if let Some(p) = &prior {
                    *deltas.entry(p.budget_id).or_default() -= p.open;
                }
                *deltas.entry(budget_id).or_default() += open;
                changes.push(Change {
                    stage,
                    existing_id: prior.map(|p| p.row),
                    matched_id: m.id,
                    budget_id,
                    source: src.clone(),
                    retire: false,
                    basis: Some(m.basis.snapshot()),
                    ordered,
                    source_open,
                    billed,
                    complete,
                    open,
                });
            }
        }
        for (matched_id, prior) in old {
            if matches!(stage, Stage::Request) && prior.open.is_zero() {
                continue;
            }
            *deltas.entry(prior.budget_id).or_default() -= prior.open;
            changes.push(Change {
                stage,
                existing_id: Some(prior.row),
                matched_id,
                budget_id: prior.budget_id,
                source: src.clone(),
                retire: true,
                basis: None,
                ordered: Decimal::ZERO,
                source_open: Decimal::ZERO,
                billed: Decimal::ZERO,
                complete: false,
                open: Decimal::ZERO,
            });
        }
    }
    if changes.is_empty() {
        return Ok(());
    }
    let enforce = enforce && enabled;
    let can_override = enforce && has_override_right(tx, env).await?;
    let mut suffixes = BTreeMap::new();
    for (&line, &delta) in deltas
        .iter()
        .filter(|(_, delta)| enforce && **delta > Decimal::ZERO)
    {
        let verdict = verdict_on_change(tx, line, Decimal::ZERO, delta).await?;
        let (suffix, warning) = match verdict {
            AvcVerdict::Blocked(reason) if !can_override => return Err(Error::user(reason)),
            AvcVerdict::Blocked(reason) => (" [AVC Override]", reason),
            AvcVerdict::Warning(reason) => (" [AVC Warning]", reason),
            AvcVerdict::Ok => continue,
        };
        suffixes.insert(line, suffix);
        tx.post_notice(Notice::new(NoticeKind::Other, "account.budget", warning));
    }
    // Both ledger models are read-only to business users. The authorised source transition
    // and above checks determine all record IDs, dimensions and amounts.
    let ledger_env = crate::moves::post::strip_default_context(env).sudo(true);
    for change in changes {
        let model = ledger_env.records(change.stage.model())?;
        let suffix = suffixes.get(&change.budget_id).copied().unwrap_or("");
        let mut vals = change.values(suffix);
        if let Some(id) = change.existing_id {
            if suffix.is_empty() {
                vals.remove("name");
            }
            model.browse([id])?.write(tx, vals).await?;
        } else {
            model.create(tx, vec![vals]).await?;
        }
    }
    refresh_budget_lines(tx, &deltas.into_keys().collect::<Vec<_>>()).await
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn invoices_and_credits_consume_only_the_remaining_order_amount() {
        let order = Decimal::from(48000);
        for (posted, billed, open, state) in [
            (0, 0, 48000, "open"),
            (24000, 24000, 24000, "partially_billed"),
            (60000, 48000, 0, "closed"),
            (55000, 48000, 0, "closed"),
            (36000, 36000, 12000, "partially_billed"),
            (-1, 0, 48000, "open"),
        ] {
            assert_eq!(
                commitment_balance(order, Decimal::from(posted), false),
                (Decimal::from(billed), Decimal::from(open), state)
            );
        }
        // the whole quantity at a lower price leaves nothing to bill
        assert_eq!(
            commitment_balance(order, Decimal::from(45600), true),
            (Decimal::from(45600), Decimal::ZERO, "closed")
        );
    }
}
