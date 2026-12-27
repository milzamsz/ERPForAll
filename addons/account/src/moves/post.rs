// SPDX-License-Identifier: MIT OR Apache-2.0
//! The state changes of journal entries: post, reset to draft and cancel (3;
//! reference `_post`, `button_draft`, `button_cancel` in,
//! 6920-6940, 7070-7082`).
//!
//! Posting a batch of plain entries is set-based: one read of the headers, one aggregate over their
//! lines, one lock check (two when entries are re-dated), one header lock, one statement that flips
//! the headers and their lines together, then the numbering step last (3 steps 2, 3, 5
//! and 7); for them the statement count does not grow with the batch. The draft invoices of a batch
//! are first rebuilt from their product lines by the invoice line sync, which writes each changed
//! line and each changed header on its own, and an undated customer invoice takes today's date
//! through the entry write: that part grows with the invoices that need it. The validations are
//! collected and refused together, as the reference does. Posting invoice documents adds one
//! batched update for the company-specific customer and vendor ranks of their partners
//! (`crate::partner_rank`).
//!
//! A posted entry is corrected by a reversal, unless the company allows resetting posted entries
//! (`allow_posted_reset`, off by default). A reset entry keeps its number, and with it its journal
//! and numbering period.

use std::collections::{BTreeMap, BTreeSet};

use erp_sdk::Operation;
use erp_sdk::prelude::*;
use erp_sdk::sequence::{FiscalYear, SequencePattern, SequenceReset, resolve_period_key};

use super::{AccountMove, TEXT_LINE_TYPES};
use crate::fiscal::PeriodVerdict;
use crate::fiscal::calendar::{add_months, next_day, previous_day};
use crate::fiscal::settings::FiscalCalendar;
use crate::journal::{AccountJournal, JournalSequence};
use crate::locking::{
    JournalClass, LockCheck, LockField, LockRefusal, LockVerdict, TaxImpact, check_lock_dates,
};
use crate::numbering::{LockWait, NumberRequest, assign_numbers};

/// Strips only `default_*` keys from `env`, preserving caller `allowed_company_ids`, `tz`, `lang`,
/// and `active_test`.
pub(crate) fn strip_default_context(env: &Env) -> Env {
    let mut ctx = env.context().clone();
    let keys: Vec<String> = ctx
        .default_field_names()
        .map(|k| format!("default_{k}"))
        .collect();
    for k in keys {
        ctx.remove(&k);
    }
    env.with_context_replaced(ctx)
}

/// The group whose members may post, reset and cancel entries (the reference asks for its
/// invoicing group, which this addon does not declare yet; the accounting users hold the rights
/// on entries, `security/ir.access.csv`).
pub const POSTER_GROUP: &str = "account.group_account_user";

/// What a caller may still change on a posted or cancelled entry: its reference. Every other
/// field is refused by name, the invoice fields included (due date, totals, payment state, invoice
/// lines, salesperson, source document). Observed: the reference refuses its posted readonly fields (lines, invoice lines,
/// dates, partner, currency, payment terms,
/// refused at `:4061-4071`) and leaves the rest to its views. Modified: a default-deny list in
/// the ORM (R1b; the payment fields of its list are written by the payment slice,
/// never by a caller, and `narration` does not exist yet).
pub const POSTED_MOVE_WRITABLE: [&str; 1] = ["ref"];

/// What a caller may still change on the items of a posted or cancelled entry: the label and the
/// due date (R1b). Observed: the reference protects the tax, fiscal and hash fields of
/// a posted item (
/// `:3829-3838`) and the invoice amounts through its views. Modified: everything else (quantity,
/// price, discount, product, subtotals, taxes, amounts, accounts) is refused by the ORM.
pub const POSTED_LINE_WRITABLE: [&str; 2] = ["name", "date_maturity"];

/// An operation that creates and posts an entry in one step leaves no draft that somebody could
/// submit for approval.
const REVIEWED_ENTRY: &str = "An approval workflow for journal entries also covers the entry that this operation creates and posts at once, so nobody can review it. Ask an administrator to limit the workflow by Document type or Journal in its conditions.";

#[methods(AccountMove, addon = "account")]
impl AccountMove {
    /// Posts the draft entries: every check is collected and refused together, an entry dated in
    /// a soft-locked period is re-dated and one on or before the hard lock date is refused, then
    /// the entries and their lines become posted in one
    /// statement and unnamed entries take the next numbers of their journals (
    /// -044, -048, -054).
    #[method]
    #[rpc(effect = write, assistant = offer)]
    pub async fn action_post(this: &RecordSet<AccountMove>, tx: &mut Transaction) -> Result<()> {
        post_or_submit(tx, this.as_records(), true).await
    }

    /// Subledgers must never record settlement or a posted source against a pending draft.
    /// Dispatch the entire posting chain so Sales and Purchase keep their integrity checks.
    #[method]
    async fn _post_required(this: &RecordSet<AccountMove>, tx: &mut Transaction) -> Result<()> {
        let moves = this.as_records();
        if tx
            .exposure()
            .get(moves.model_id(), "_review_posting")
            .is_none()
        {
            return moves.call(tx, "action_post", ()).await;
        }
        tx.savepoint(async |tx| {
            moves.call::<_, ()>(tx, "action_post", ()).await?;
            if moves
                .cells(tx, "state")
                .await?
                .iter()
                .any(|state| !matches!(state, Cell::Str(value) if value.as_ref() == "posted"))
            {
                return Err(Error::user(REVIEWED_ENTRY));
            }
            Ok(())
        })
        .await
    }

    /// [`_post_required`](Self::_post_required) for an entry that takes its date from a source
    /// document, so its user cannot choose another accounting date. A hard lock moves the entry into
    /// the first open month, as the other lock dates do, instead of refusing it.
    #[method]
    async fn _post_generated(this: &RecordSet<AccountMove>, tx: &mut Transaction) -> Result<()> {
        let moves = this.as_records();
        mark_generated(tx, moves);
        moves.call(tx, "_post_required", ()).await
    }

    /// Resolve posting accounts supplied by installed vendor-bill integrations. Receives only
    /// authorized, locked draft vendor documents sharing the final accounting date.
    #[method]
    pub async fn _prepare_vendor_posting(
        _this: &RecordSet<AccountMove>,
        _tx: &mut Transaction,
        _date: Date,
    ) -> Result<()> {
        Ok(())
    }

    /// Customer subledgers receive locked, authorized drafts on their final accounting date.
    #[method]
    pub async fn _prepare_customer_posting(
        _this: &RecordSet<AccountMove>,
        _tx: &mut Transaction,
        _date: Date,
    ) -> Result<()> {
        Ok(())
    }

    /// Retire the corresponding subledger postings only after all reset checks have passed.
    #[method]
    pub async fn _reset_customer_posting(
        _this: &RecordSet<AccountMove>,
        _tx: &mut Transaction,
    ) -> Result<()> {
        Ok(())
    }

    /// Let source subledgers protect posted vouchers that must be reversed at source.
    #[method]
    pub async fn _check_subledger_change(
        this: &RecordSet<AccountMove>,
        tx: &mut Transaction,
        reverse: bool,
    ) -> Result<()> {
        if !reverse {
            let () = this
                .as_records()
                .call(tx, "_prepare_order_advances", (true,))
                .await?;
        }
        crate::reconcile::refuse_exchange_entries(tx, &this.ids()).await?;
        crate::asset::history::protect_original_moves(tx, &this.ids()).await?;
        if reverse {
            crate::asset::undo::refuse_asset_entries(tx, &this.ids()).await?;
        }
        Ok(())
    }

    /// Returns cancelled entries (or, when allowed by company policy, unlocked un-reconciled
    /// posted entries) to draft.
    #[method]
    #[rpc(effect = write)]
    pub async fn button_draft(this: &RecordSet<AccountMove>, tx: &mut Transaction) -> Result<()> {
        reset_moves(tx, this.as_records()).await
    }

    /// Create and open a reversed draft entry or credit note for this posted entry.
    #[method]
    #[rpc(effect = write)]
    pub async fn action_reverse(
        this: &RecordSet<AccountMove>,
        tx: &mut Transaction,
    ) -> Result<Value> {
        let rev_id = reverse_move(tx, this.as_records()).await?;
        let rev_type = this
            .env()
            .records("account.move")?
            .browse([rev_id])?
            .cell(tx, "move_type")
            .await?;
        let is_invoice = matches!(
            rev_type,
            Cell::Str(ref s)
                if matches!(
                    s.as_ref(),
                    "out_invoice" | "out_refund" | "in_invoice" | "in_refund" | "out_receipt" | "in_receipt"
                )
        );
        let mut view_id = Value::False;
        if is_invoice {
            let vrows = tx
                .query(
                    "SELECT res_id::int8 FROM ir_model_data \
                     WHERE module = 'account' AND name = 'view_invoice_form' LIMIT 1",
                    &[],
                )
                .await?;
            if let Some(vid) = vrows.first().and_then(|r| r.try_get::<_, i64>(0).ok()) {
                view_id = Value::Int(vid);
            }
        }
        let mut action = erp_sdk::ValueMap::new();
        action.insert("type".into(), Value::str("ir.actions.act_window"));
        action.insert(
            "name".into(),
            Value::str(if is_invoice {
                "Credit Note"
            } else {
                "Reversal"
            }),
        );
        action.insert("res_model".into(), Value::str("account.move"));
        action.insert("res_id".into(), Value::Int(rev_id));
        action.insert(
            "views".into(),
            Value::list([Value::list([view_id, Value::str("form")])]),
        );
        action.insert("target".into(), Value::str("current"));
        Ok(Value::Map(action.into()))
    }

    /// Extension hook called after [`reverse_move_with_options`] creates a reversal entry/credit
    /// note and its lines. Downstream addons (`sale`, `purchase`) override this to propagate
    /// order-line links (`sale_line_id`, `purchase.direct.bill.line`) without layering cycles.
    #[method]
    pub async fn _after_reverse_move(
        _this: &RecordSet<AccountMove>,
        _tx: &mut Transaction,
        _source_move_id: i64,
        _line_pairs: Value,
    ) -> Result<()> {
        Ok(())
    }

    /// Whether Reset to Draft is refused ([`reset_moves`]): every entry that is neither cancelled
    /// nor a posted entry in a company with `allow_posted_reset = true`, plus any entry with
    /// blocking consequences (matched items, payment, posted allocation/depreciation/settlement/
    /// disposal/bank statement). The matches are written by SQL; the reconciliation service drops
    /// this value with them. An unsaved copy answers for the entry it was made from.
    #[compute(depends = [
        "state",
        "company_id",
        "company_id.allow_posted_reset",
        "origin_payment_id",
        "line_ids.full_reconcile_id"
    ])]
    async fn _compute_reset_blocked(
        this: &RecordSet<AccountMove>,
        tx: &mut Transaction,
        out: &mut Assign<'_, AccountMove>,
    ) -> Result<()> {
        let states = this.mapped(tx, AccountMove::STATE).await?;
        let companies = this.mapped(tx, AccountMove::COMPANY_ID).await?;
        let comp_ids: BTreeSet<i64> = companies
            .iter()
            .filter_map(|c| c.map(|id| id.get()))
            .collect();
        let mut allow_reset_by_company = BTreeMap::<i64, bool>::new();
        if !comp_ids.is_empty() {
            let ids_vec: Vec<i64> = comp_ids.into_iter().collect();
            let rows = tx
                .query(
                    "SELECT id::int8, COALESCE(allow_posted_reset, false) \
                     FROM res_company WHERE id = ANY($1::int8[])",
                    &[&ids_vec],
                )
                .await?;
            for row in rows {
                let cid: i64 = row.try_get(0).map_err(db)?;
                let allow: bool = row.try_get(1).map_err(db)?;
                allow_reset_by_company.insert(cid, allow);
            }
        }
        let candidates: Vec<i64> = this
            .as_records()
            .rec_ids()
            .iter()
            .zip(&states)
            .zip(&companies)
            .filter(|((_, state), cid)| {
                state.as_deref() == Some("cancel")
                    || (state.as_deref() == Some("posted")
                        && cid
                            .and_then(|c| allow_reset_by_company.get(&c.get()).copied())
                            .unwrap_or(false))
            })
            .filter_map(|((id, _), _)| id.as_real().or(id.origin()).map(|row| row.get()))
            .collect();
        let blocked = if candidates.is_empty() {
            BTreeMap::new()
        } else {
            consequences(tx, &candidates).await?
        };
        for (index, ((id, state), cid)) in this
            .as_records()
            .rec_ids()
            .iter()
            .zip(&states)
            .zip(&companies)
            .enumerate()
        {
            let eligible = state.as_deref() == Some("cancel")
                || (state.as_deref() == Some("posted")
                    && cid
                        .and_then(|c| allow_reset_by_company.get(&c.get()).copied())
                        .unwrap_or(false));
            let free = eligible
                && id
                    .as_real()
                    .or(id.origin())
                    .is_some_and(|row| !blocked.contains_key(&row.get()));
            out.set(index, AccountMove::RESET_BLOCKED, !free)?;
        }
        Ok(())
    }

    /// Cancels draft entries. A posted entry is refused: the company posting policy is
    /// reversal-only.
    #[method]
    #[rpc(effect = write)]
    pub async fn button_cancel(this: &RecordSet<AccountMove>, tx: &mut Transaction) -> Result<()> {
        cancel_moves(tx, this.as_records()).await
    }
}

/// What the posting reads of one entry before it decides.
struct Header {
    id: i64,
    state: String,
    name: Option<String>,
    date: Date,
    company: i64,
    root_company: i64,
    journal: i64,
    journal_company: i64,
    journal_code: String,
    journal_type: String,
    journal_active: bool,
    journal_reset: String,
    currency_active: bool,
    currency_name: String,
    reference: Option<String>,
    move_type: String,
    payment: bool,
    allow_posted_reset: bool,
    historical_depreciation: bool,
    issued_recognition: bool,
    full_reversal_of: Option<i64>,
    tax_rate_note: Option<String>,
    closing: bool,
}

impl Header {
    fn label(&self) -> String {
        match &self.name {
            Some(name) => format!("entry {name}"),
            None => format!("draft entry {}", self.id),
        }
    }

    fn journal_class(&self) -> JournalClass {
        match self.journal_type.as_str() {
            "sale" => JournalClass::Sale,
            "purchase" => JournalClass::Purchase,
            _ => JournalClass::Other,
        }
    }

    fn is_sale_document(&self) -> bool {
        matches!(
            self.move_type.as_str(),
            "out_invoice" | "out_refund" | "out_receipt"
        )
    }

    /// The numbering kind of the entry: a credit note asks for the refund chain and a payment's
    /// entry the payment chain, which the journal gives only when it keeps one (`R` or `P` before
    /// the code; else the document chain); everything else is a document (reference
    /// ).
    fn sequence_kind(&self) -> &'static str {
        if self.payment {
            "payment"
        } else if crate::invoice::is_refund(&self.move_type) {
            "refund"
        } else {
            "document"
        }
    }
}

/// What the posting reads of the lines of one entry.
#[derive(Default)]
struct LineFacts {
    native_allocations: bool,
    controlling_input: bool,
    asset_input: bool,
    consolidation_input: bool,
    accountable: i64,
    unbalanced: Option<String>,
    mixed_off_balance: bool,
    archived_accounts: Vec<i64>,
    foreign_accounts: Vec<i64>,
    /// A line carries taxes or is a tax line, so the entry reaches the tax report.
    taxed: bool,
}

// Do not silently drop a supplied accounting dimension when posting an existing draft or import.
// Native bill allocations, the journals of schedules ([`AllocatedEntry`]) and exact historical
// analytic / trading-partner reversals are exempt.
fn require_posting_features(
    lines: &LineFacts,
    controlling: bool,
    assets: bool,
    consolidation: bool,
) -> Result<()> {
    if lines.asset_input && !assets {
        return Err(Error::validation(
            "This entry references a fixed asset. Enable Fixed Assets & Construction in Progress before posting or reversing its costs.",
        ));
    }
    if lines.controlling_input && !controlling {
        return Err(Error::validation(
            "This entry has a cost-center allocation. Enable Cost Center & Profit Center Controlling before posting it.",
        ));
    }
    if lines.consolidation_input && !consolidation {
        return Err(Error::validation(
            "This entry names an intercompany trading partner. Enable Group Financial Statement Consolidation before posting it.",
        ));
    }
    Ok(())
}

/// Post the draft entries of `moves` (3). Atomic: a refusal leaves every entry as it
/// was.
///
/// # Errors
///
/// `Access` without [`POSTER_GROUP`] or write access to an entry; `UserError` with every collected
/// validation message; the lock and period refusals of [`check_lock_dates`]; numbering and
/// database errors.
pub async fn post_moves(tx: &mut Transaction, moves: &Records) -> Result<()> {
    post_or_submit(tx, moves, false).await
}

/// Marks an entry this transaction posts on a date that nobody chose for it: the schedules (deferral,
/// recurring entry, depreciation), and the entries of a source document such as a payroll batch, an
/// expense or a bank transaction. A hard lock moves it into the first open month like the other lock
/// dates ([`shifted_date`]), because nobody could give it another date; every other entry is refused.
struct GeneratedEntry;

fn mark_generated(tx: &mut Transaction, moves: &Records) {
    for id in moves.ids() {
        tx.mark_scoped_id::<GeneratedEntry>(id);
    }
}

/// Marks the entry of a schedule with analytic values. They come from a posted document, or were
/// checked when the schedule started, and nobody can take them off a running schedule. So the entry
/// posts them also when cost centers are turned off, like the vendor bill that posts its dimensions.
struct AllocatedEntry;

pub(crate) fn mark_allocated(tx: &mut Transaction, id: i64) {
    tx.mark_scoped_id::<AllocatedEntry>(id);
}

/// [`post_moves`] for generated entries: a hard lock re-dates them.
pub(crate) async fn post_generated_moves(tx: &mut Transaction, moves: &Records) -> Result<()> {
    mark_generated(tx, moves);
    post_moves(tx, moves).await
}

// Only interactive confirmation and the full-refund wizard can leave a durable draft.
// Services calling post_moves must never continue on the assumption that a pending entry posted.
async fn post_or_submit(tx: &mut Transaction, moves: &Records, allow_pending: bool) -> Result<()> {
    if moves.is_empty() {
        return Ok(());
    }
    authorize(tx, moves, "post").await?;
    let ids = sorted_ids(moves);
    tx.with_monthly_point_plans(
        &["account.move", "account.move.line"],
        ids.len(),
        async |tx| post_authorized(tx, moves, &ids, allow_pending).await,
    )
    .await
}

/// Only a verified year-end transfer (or its exact reversal) can leave the operating results.
async fn check_closing_entry(
    tx: &mut Transaction,
    env: &Env,
    entry: &Header,
    date: Date,
    taxed: bool,
) -> Result<()> {
    if !env.su() && !tx.has_group(env, "account.group_account_manager").await? {
        return Err(Error::access(
            "Only an accounting manager may post a closing entry.",
        ));
    }
    if entry.move_type != "entry" || entry.journal_type != "general" || entry.payment || taxed {
        return Err(Error::validation(
            "Use an untaxed miscellaneous journal entry to close earnings.",
        ));
    }
    let year = FiscalCalendar::read(tx, entry.root_company)
        .await?
        .year_end()
        .fiscal_year_of(date)?;
    // Concurrent closing attempts must retry against the newly posted balances.
    tx.execute(
        "UPDATE res_company SET write_date=write_date WHERE id=$1",
        &[&entry.company],
    )
    .await?;
    let result = tx
        .query(
            include_str!("closing_entry.sql"),
            &[&entry.id, &entry.company, &year.date_from(), &date],
        )
        .await?;
    let [row] = result.as_slice() else {
        return Err(Error::validation(
            "Closing entries require a statutory journal.",
        ));
    };
    let reversal: bool = row.try_get(0).map_err(db)?;
    let transfer: bool = row.try_get(1).map_err(db)?;
    if !reversal && (date != entry.date || date != year.date_to() || !transfer) {
        return Err(Error::validation(
            "On the fiscal year end date, transfer the full balance of each selected income or expense account to equity. A reversal must offset the original closing entry exactly.",
        ));
    }
    Ok(())
}

async fn post_authorized(
    tx: &mut Transaction,
    moves: &Records,
    ids: &[i64],
    allow_pending: bool,
) -> Result<()> {
    tx.savepoint(async |tx| {
        tx.flush().await?;
        // The draft invoices of the batch are rebuilt from their product lines first: a price,
        // quantity, discount or tax written on an invoice line directly did not run the sync, and
        // the checks below read the stored totals. Then the invoice checks and the invoice date
        // default: the date they write is part of what the header read below sees. Entries that
        // are not invoices pass all three.
        crate::invoice::sync_lines(tx, moves.env(), ids).await?;
        super::refresh_entry_totals(tx, ids).await?;
        tx.flush().await?;
        crate::invoice::post::check_and_snapshot(tx, moves.env(), ids).await?;
        crate::invoice::post::before_post(tx, moves.env(), ids).await?;
        tx.flush().await?;
        let headers = read_headers(tx, ids).await?;
        let facts = line_facts(tx, &headers).await?;
        let mut messages = Vec::new();
        let mut account_ids = BTreeSet::new();
        for header in &headers {
            if let Some(facts) = facts.get(&header.id) {
                account_ids.extend(facts.archived_accounts.iter().copied());
                account_ids.extend(facts.foreign_accounts.iter().copied());
            }
        }
        let account_names = account_names(tx, moves.env(), &account_ids).await?;
        let repeated = repeated_numbers(tx, &headers).await?;
        for header in &headers {
            let facts = facts.get(&header.id).ok_or_else(|| {
                Error::invariant(format!("entry {} has no line aggregate", header.id))
            })?;
            for message in validate(header, facts, &account_names, repeated.contains(&header.id)) {
                let message = if headers.len() > 1 {
                    format!("{}: {message}", header.label())
                } else {
                    message
                };
                if !messages.contains(&message) {
                    messages.push(message);
                }
            }
        }
        if !messages.is_empty() {
            return Err(Error::user(messages.join("\n")));
        }
        let taxed: BTreeSet<i64> = facts
            .iter()
            .filter(|(_, f)| f.taxed)
            .map(|(id, _)| *id)
            .collect();
        let dates = accounting_dates(tx, moves.env(), &headers, &taxed).await?;
        for (header, date) in headers.iter().zip(&dates) {
            if let Some(name) = &header.name
                && leaves_period(tx, header.root_company, &header.journal_reset, header.date, *date)
                    .await?
            {
                return Err(Error::user(format!(
                    "{name} is dated {} in a locked period and would move to {date}, but it keeps \
                     its number. Ask for that period to be reopened, or cancel this entry and enter \
                     a new one.",
                    header.date
                )));
            }
        }
        if let Some(header) = headers.iter().find(|h| h.closing) {
            if headers.len() != 1 {
                return Err(Error::validation("Post each closing entry separately."));
            }
            check_closing_entry(tx, moves.env(), header, dates[0], taxed.contains(&header.id)).await?;
        }
        let locked = lock_headers(tx, ids).await?;
        let unchanged = headers.len() == locked.len()
            && headers
                .iter()
                .zip(&locked)
                .all(|(h, (id, state, date))| h.id == *id && h.state == *state && h.date == *date);
        if !unchanged {
            return Err(Error::conflict(
                "A journal entry changed while it was being posted; post it again.",
            ));
        }
        let pairs: Vec<(i64, Date)> = headers
            .iter()
            .map(|h| h.id)
            .zip(dates.iter().copied())
            .collect();
        // Review the recomputed, locked document before numbering, budget consumption,
        // reconciliation or any other posting effects.
        if tx.exposure().get(moves.model_id(), "_review_posting").is_some() {
            let ready: bool = moves.call(tx, "_review_posting", ()).await?;
            if !ready {
                let generated = tx.scoped_ids::<GeneratedEntry>();
                // the original journals of an adopted schedule or asset have a draft to submit; the
                // draft of any other generated entry goes with the refused step
                if let Some(entry) = headers.iter().find(|h| {
                    !h.issued_recognition
                        && !h.historical_depreciation
                        && generated.binary_search(&h.id).is_ok()
                }) {
                    let named = entry.reference.as_deref().unwrap_or("this step");
                    return Err(Error::user(format!(
                        "The approval workflow for journal entries covers the entry that is generated for \
                         {named:?}. Ask an administrator to leave out journal {} in the conditions of the \
                         workflow, then try again.",
                        entry.journal_code
                    )));
                }
                if !allow_pending {
                    if headers.iter().any(|h| h.issued_recognition || h.historical_depreciation) {
                        return Err(Error::user(
                            "This original entry requires approval. Submit it separately from its draft before posting.",
                        ));
                    }
                    return Err(Error::user(REVIEWED_ENTRY));
                }
                if pairs.len() != 1 {
                    return Err(Error::user(
                        "At least one of these entries requires approval. Post the entries one at a time: Post on its form submits an entry for approval.",
                    ));
                }
                return Ok(());
            }
        }
        if headers.iter().any(|h| crate::invoice::is_invoice(&h.move_type)) {
            let () = moves.call(tx, "_prepare_order_advances", (false,)).await?;
            super::credit::check_posting(tx, moves, ids).await?;
        }
        let mut vendor_dates = BTreeMap::<Date, Vec<i64>>::new();
        let mut customer_dates = BTreeMap::<Date, Vec<i64>>::new();
        for (header, date) in headers.iter().zip(&dates) {
            if matches!(
                header.move_type.as_str(),
                "in_invoice" | "in_refund" | "in_receipt"
            ) {
                vendor_dates.entry(*date).or_default().push(header.id);
            } else if header.is_sale_document() {
                customer_dates.entry(*date).or_default().push(header.id);
            }
        }
        for (date, invoices) in customer_dates {
            let (): () = moves
                .browse(invoices)?
                .call(tx, "_prepare_customer_posting", (date,))
                .await?;
        }
        for (date, bills) in vendor_dates {
            let (): () = moves
                .browse(bills)?
                .call(tx, "_prepare_vendor_posting", (date,))
                .await?;
        }
        // Controlling: auto-assign default cost centers, enforce mandatory/locks/validity against
        // the resolved accounting dates, stamp intercompany trading partners, and check real-time
        // Budget AVC before posting.
        use erp_sdk::settings::Feature;
        let feature_groups = BTreeSet::from([
            Feature::Group(crate::COST_CENTER_GROUP),
            Feature::Group(crate::CONSOLIDATION_GROUP),
            Feature::Group(crate::ASSET_CIP_GROUP),
            Feature::Group(crate::BUDGET_AVC_GROUP),
        ]);
        let disabled =
            erp_addon_base::feature_gate::disabled_features(moves.env(), tx, &feature_groups)
                .await?;
        let controlling = !disabled.contains(&Feature::Group(crate::COST_CENTER_GROUP));
        let budgeting = !disabled.contains(&Feature::Group(crate::BUDGET_AVC_GROUP));
        let assets = !disabled.contains(&Feature::Group(crate::ASSET_CIP_GROUP));
        let consolidation = !disabled.contains(&Feature::Group(crate::CONSOLIDATION_GROUP));
        let allocated = tx.scoped_ids::<AllocatedEntry>();
        let carries = |id: &i64| controlling || allocated.binary_search(id).is_ok();
        for (id, lines) in &facts {
            require_posting_features(lines, carries(id), assets, consolidation)?;
        }
        if controlling {
            crate::controlling::apply_default_cost_centers(tx, ids).await?;
        }
        let dimensional: Vec<_> = pairs
            .iter()
            .copied()
            .filter(|(id, _)| facts.get(id).is_some_and(|f| f.native_allocations))
            .collect();
        if !dimensional.is_empty() {
            super::bill_ledger::materialize(tx, moves.env(), &dimensional).await?;
        }
        if controlling {
            crate::controlling::validate_move_cost_centers(tx, moves.env(), &pairs).await?;
        }
        if consolidation {
            stamp_trading_partners_for_moves(tx, ids).await?;
        }
        let avc_touched =
            crate::budget::avc::apply_move_avc(tx, moves.env(), &pairs, budgeting).await?;

        let inputs = set_state(tx, &pairs, "posted").await?;
        let recognition: Vec<i64> = headers
            .iter()
            .filter(|h| h.issued_recognition)
            .map(|h| h.id)
            .collect();
        if !recognition.is_empty() {
            crate::recurring::history::record_posted(tx, moves.env(), &recognition).await?;
        }
        let originals: Vec<i64> = headers
            .iter()
            .filter(|h| h.historical_depreciation)
            .map(|h| h.id)
            .collect();
        if !originals.is_empty() {
            if !assets {
                return Err(Error::user(
                    "Enable Fixed Assets before posting original depreciation entries.",
                ));
            }
            crate::asset::history::record_posted(tx, moves.env(), &originals).await?;
        }
        // the history of the entries (a no-op without a tracking addon such as the mail bridge)
        tx.track_external(
            moves,
            "state",
            headers
                .iter()
                .map(|h| (h.id, text_cell(&h.state), text_cell("posted"))),
        )?;
        tx.track_external(
            moves,
            "date",
            pairs
                .iter()
                .zip(&headers)
                .map(|((id, date), h)| (*id, Cell::Date(h.date), Cell::Date(*date))),
        )?;
        number(tx, moves, &headers, &dates).await?;
        if inputs.analytic {
            // schedules post their entries one by one
            create_analytic_lines_for_moves(tx, moves.env(), ids, ids.iter().all(carries)).await?;
        }
        if assets && inputs.asset {
            crate::asset::cip::record_cip_lines_for_moves(tx, moves.env(), ids).await?;
        }
        if !avc_touched.is_empty() {
            crate::budget::refresh_budget_lines(tx, &avc_touched).await?;
        }
        if budgeting {
            crate::budget::refresh_matching_budget_lines_for_moves(tx, ids).await?;
        }
        // customer and vendor ranks last, so the partner rows stay locked for the shortest time;
        // invoice documents only, so plain entries run no statement
        let documents: Vec<i64> = headers
            .iter()
            .filter(|h| crate::invoice::is_invoice(&h.move_type))
            .map(|h| h.id)
            .collect();
        crate::partner_rank::increase_ranks(tx, &documents).await?;
        crate::recurring::origin::generate_for_moves(tx, moves.env(), &documents).await?;
        invalidate(tx, moves).await?;
        if !documents.is_empty() {
            // A document without a total has nothing to match, so no settlement sets its status.
            let settled = tx
                .query(
                    "SELECT id::int8 FROM account_move \
                     WHERE id = ANY($1::int8[]) AND amount_total = 0 ORDER BY id",
                    &[&documents],
                )
                .await?
                .iter()
                .map(|row| row.try_get(0).map_err(db))
                .collect::<Result<Vec<i64>>>()?;
            if !settled.is_empty() {
                crate::reconcile::refresh_moves(tx, &settled).await?;
                tx.invalidate_model("account.move", Some(&["amount_residual", "payment_state"]))
                    .await?;
            }
        }
        for header in &headers {
            if let Some(original) = header.full_reversal_of {
                super::reversal::reconcile_full(tx, moves.env(), original, header.id).await?;
            }
        }
        Ok(())
    })
    .await
}

async fn stamp_trading_partners_for_moves(tx: &mut Transaction, move_ids: &[i64]) -> Result<()> {
    if move_ids.is_empty() {
        return Ok(());
    }
    let updated = tx
        .execute(
            &format!(
                "UPDATE account_move_line l SET trading_partner_company_id = t.company_id \
                 FROM (SELECT x.move_id, x.partner_id, {} AS company_id \
                       FROM (SELECT DISTINCT l.move_id, l.partner_id, {} AS contact_id \
                             FROM account_move_line l JOIN account_move m ON m.id = l.move_id \
                             LEFT JOIN res_partner h ON h.id = m.partner_id \
                             WHERE l.move_id = ANY($1::int8[]) AND l.partner_id IS NOT NULL) x) t \
                 WHERE l.move_id = t.move_id AND l.partner_id = t.partner_id \
                   AND l.trading_partner_company_id IS NULL AND t.company_id <> l.company_id",
                crate::consolidation::partner_company_sql("x.contact_id"),
                crate::consolidation::ITEM_CONTACT
            ),
            &[&move_ids],
        )
        .await?;
    if updated > 0 {
        tx.invalidate_model("account.move.line", Some(&["trading_partner_company_id"]))
            .await?;
    }
    Ok(())
}

async fn create_analytic_lines_for_moves(
    tx: &mut Transaction,
    env: &Env,
    move_ids: &[i64],
    controlling: bool,
) -> Result<()> {
    if move_ids.is_empty() {
        return Ok(());
    }
    use erp_addon_analytic::dimensions::{
        parse_distribution, snapshot, split_amount, split_currency,
    };
    let clean = strip_default_context(env);
    let rows=tx.query(&format!("SELECT l.id,l.account_id,COALESCE(l.name,m.name,'Journal Item'),l.date,l.partner_id,-l.balance,
       CASE WHEN m.move_type IN ('in_refund','out_refund') THEN -COALESCE(l.quantity,0) ELSE COALESCE(l.quantity,0) END,m.name,
       l.analytic_distribution,l.analytic_account_id,cur.rounding,original.id
       FROM account_move_line l JOIN account_move m ON m.id=l.move_id JOIN res_company c ON c.id=l.company_id JOIN res_currency cur ON cur.id=c.currency_id {exact}
       WHERE l.move_id=ANY($1::int8[])
         AND ($2::boolean OR original.id IS NOT NULL OR l.bill_source_line_id IS NOT NULL)
         AND (l.balance<>0 OR (l.bill_source_line_id IS NOT NULL AND l.amount_currency<>0))
         AND (l.analytic_account_id IS NOT NULL OR l.analytic_distribution IS NOT NULL OR l.analytic_reversal_line_id IS NOT NULL)
       ORDER BY l.id",exact=crate::controlling::EXACT_REVERSAL_JOIN),&[&move_ids, &controlling]).await?;
    let originals: Vec<i64> = rows
        .iter()
        .map(|r| r.try_get::<_, Option<i64>>(11))
        .collect::<std::result::Result<Vec<_>, _>>()
        .map_err(db)?
        .into_iter()
        .flatten()
        .collect();
    let mut history = BTreeMap::new();
    if !originals.is_empty() {
        let facts = tx.query("SELECT f.move_line_id,ARRAY(SELECT d.account_id FROM account_analytic_line_dimension d WHERE d.line_id=f.id ORDER BY d.account_id),-f.amount,-f.unit_amount,f.id
            FROM account_analytic_line f WHERE f.active AND f.move_line_id=ANY($1::bigint[]) ORDER BY f.move_line_id,f.id",&[&originals]).await?;
        for fact in facts {
            history
                .entry(fact.try_get::<_, i64>(0).map_err(db)?)
                .or_insert_with(Vec::new)
                .push((
                    fact.try_get::<_, Vec<i64>>(1).map_err(db)?,
                    fact.try_get::<_, Decimal>(2).map_err(db)?,
                    fact.try_get::<_, Decimal>(3).map_err(db)?,
                    Some(fact.try_get::<_, i64>(4).map_err(db)?),
                ));
        }
    }
    let mut values = Vec::new();
    let mut memberships = Vec::new();
    let mut origins = Vec::new();
    let mut reversed_facts: Vec<Option<i64>> = Vec::new();
    for row in rows {
        let id: i64 = row.try_get(0).map_err(db)?;
        let gl: i64 = row.try_get(1).map_err(db)?;
        let name: String = row.try_get(2).map_err(db)?;
        let date: Date = row.try_get(3).map_err(db)?;
        let partner: Option<i64> = row.try_get(4).map_err(db)?;
        let amount: Decimal = row.try_get(5).map_err(db)?;
        let qty: Decimal = row.try_get(6).map_err(db)?;
        let reference: Option<String> = row.try_get(7).map_err(db)?;
        let raw: Option<erp_sdk::serde_json::Value> = row.try_get(8).map_err(db)?;
        let legacy: Option<i64> = row.try_get(9).map_err(db)?;
        let rounding: Decimal = row.try_get(10).map_err(db)?;
        let original: Option<i64> = row.try_get(11).map_err(db)?;
        let splits = if let Some(original) = original {
            history.get(&original).cloned().unwrap_or_default()
        } else {
            let shares = parse_distribution(raw.as_ref(), legacy)?;
            if shares.is_empty() {
                continue;
            }
            let amounts = split_currency(amount, &shares, rounding)?;
            let quantities = split_amount(qty, &shares, 2)?;
            shares
                .into_iter()
                .zip(amounts)
                .zip(quantities)
                .map(|((s, a), q)| (s.accounts, a, q, None))
                .collect()
        };
        for (accounts, amount, quantity, reversed) in splits {
            let representative = *accounts.first().ok_or_else(|| {
                Error::invariant("A posted analytic item is missing dimension values.")
            })?;
            let mut value = RawVals::new()
                .set_cell("account_id", Cell::Id(representative))
                .set_cell("name", Cell::Str(name.clone().into()))
                .set_cell("date", Cell::Date(date))
                .set_cell("amount", Cell::Decimal(amount))
                .set_cell("unit_amount", Cell::Decimal(quantity))
                .set_cell("cost_kind", Cell::Str("primary".into()))
                .set_cell("general_account_id", Cell::Id(gl));
            if let Some(p) = partner {
                value.insert("partner_id".into(), Cell::Id(p));
            }
            if let Some(r) = &reference {
                value.insert("ref".into(), Cell::Str(r.clone().into()));
            }
            values.push(value);
            memberships.push(accounts);
            origins.push(id);
            reversed_facts.push(reversed);
        }
    }
    if values.is_empty() {
        return Ok(());
    }
    let facts = erp_addon_analytic::dimensions::create_generated(tx, &clean, values).await?;
    let ids = facts.ids();
    let mut lines = Vec::new();
    let mut accounts = Vec::new();
    for (id, members) in ids.iter().zip(memberships) {
        for member in members {
            lines.push(*id);
            accounts.push(member);
        }
    }
    snapshot(tx, &lines, &accounts).await?;
    tx.execute("UPDATE account_analytic_line f SET move_line_id=s.origin,source_journal_item_number=s.origin,sealed=true,reversal_of_id=s.reversed FROM unnest($1::int8[],$2::int8[],$3::int8[]) s(id,origin,reversed) WHERE f.id=s.id",&[&ids,&origins,&reversed_facts]).await?;
    tx.invalidate_records(&facts, None).await?;
    tx.invalidate_model("account.analytic.account", None).await
}

/// Return the cancelled entries of `moves` to draft; a posted entry is refused (
/// reversal-only), so no lock date or number is touched (the reference checks the lock dates
/// only when an entry leaves `posted`).
///
/// # Errors
///
/// `Access` as [`post_moves`]; `UserError` for a draft entry or a posted one.
pub async fn reset_moves(tx: &mut Transaction, moves: &Records) -> Result<()> {
    if moves.is_empty() {
        return Ok(());
    }
    authorize(tx, moves, "reset to draft").await?;
    let ids = sorted_ids(moves);
    tx.savepoint(async |tx| {
        tx.flush().await?;
        let states = lock_headers(tx, &ids).await?;
        let posted: Vec<i64> = states
            .iter()
            .filter(|(_, state, _)| state == "posted")
            .map(|(id, _, _)| *id)
            .collect();
        if !posted.is_empty() {
            let (): () = moves.browse(posted.iter().copied())?.call(tx, "_check_subledger_change", (false,)).await?;
            let policy = tx.query(
                "SELECT bool_or(m.issued_installments IS NOT NULL),
                        bool_or(COALESCE(c.allow_posted_reset,false) IS FALSE)
                   FROM account_move m JOIN res_company c ON c.id=m.company_id WHERE m.id=ANY($1)",
                &[&posted],
            ).await?;
            if policy[0].try_get::<_, bool>(0).map_err(db)? {
                return Err(Error::user("An issued original installment schedule is permanent. Reverse the posted document to correct it."));
            }
            if policy[0].try_get::<_, bool>(1).map_err(db)? {
                return Err(posted_refusal(tx, &posted, "reset to draft").await?);
            }
            let closed = read_closed(tx, &posted).await?;
            refuse_locked(tx, &closed, "reset to draft", LockScope::Tax, None).await?;
            refuse_consequences(tx, &posted, "reset to draft").await?;
            crate::asset::cip::remove_cip_lines_for_moves(tx, &posted).await?;
            crate::recurring::origin::remove_drafts_for_moves(tx, moves.env(), &posted).await?;
            // Retain the posted amount and dimension snapshot for audit. Releasing only the
            // current projection's link permits the draft item to be edited/deleted and reposted.
            let retired=tx.execute("UPDATE account_analytic_line f SET active=false,source_journal_item_number=f.move_line_id,move_line_id=NULL
                FROM account_move_line l WHERE l.id=f.move_line_id AND l.move_id=ANY($1::int8[])",&[&posted]).await?;
            if retired>0 {
                tx.invalidate_model("account.analytic.line",None).await?;
                tx.invalidate_model("account.analytic.account",None).await?;
            }
        }
        if states
            .iter()
            .any(|(_, state, _)| state != "cancel" && state != "posted")
        {
            return Err(Error::user(
                "Only a posted or cancelled entry can go back to draft; the selection holds a draft.",
            ));
        }
        if posted.len() < ids.len() {
            if !tx.query(
                "SELECT 1 FROM account_advance_request r JOIN account_move m ON m.id=r.move_id
                 WHERE m.id=ANY($1) AND m.state='cancel' LIMIT 1",
                &[&ids],
            ).await?.is_empty() {
                return Err(Error::user(
                    "A cancelled advance has released its order limit. Create a new advance from the order.",
                ));
            }
            super::credit::check_restore(tx, &ids).await?;
        }
        refuse_consequences(tx, &ids, "reset to draft").await?;
        let pairs: Vec<(i64, Date)> = states.iter().map(|(id, _, date)| (*id, *date)).collect();
        set_state(tx, &pairs, "draft").await?;
        if !posted.is_empty() {
            // Posting set a document without a total to paid; a draft is never paid.
            tx.execute(
                "UPDATE account_move SET payment_state = 'not_paid' \
                 WHERE id = ANY($1::int8[]) AND payment_state = 'paid'",
                &[&posted],
            )
            .await?;
            tx.invalidate_model("account.move", Some(&["payment_state"])).await?;
            crate::budget::avc::restore_commitments_and_refresh_for_reset_moves(tx, &posted)
                .await?;
            crate::budget::refresh_matching_budget_lines_for_moves(tx, &posted).await?;
            super::bill_ledger::reset(tx, &posted).await?;
            let (): () = moves
                .browse(posted.iter().copied())?
                .call(tx, "_reset_customer_posting", ())
                .await?;
        }
        tx.track_external(
            moves,
            "state",
            states
                .iter()
                .map(|(id, state, _)| (*id, text_cell(state), text_cell("draft"))),
        )?;
        invalidate(tx, moves).await
    })
    .await
}

/// Cancel the draft entries of `moves`; a posted entry is refused (reversal-only).
/// Reconciliation, payments and scheduled posting do not exist yet, so the reference's clean-up
/// of those has nothing to act on.
///
/// # Errors
///
/// `Access` as [`post_moves`]; `UserError` for an entry that is not a draft.
pub async fn cancel_moves(tx: &mut Transaction, moves: &Records) -> Result<()> {
    if moves.is_empty() {
        return Ok(());
    }
    authorize(tx, moves, "cancel").await?;
    let ids = sorted_ids(moves);
    tx.savepoint(async |tx| {
        tx.flush().await?;
        let states = lock_headers(tx, &ids).await?;
        let posted: Vec<i64> = states
            .iter()
            .filter(|(_, state, _)| state == "posted")
            .map(|(id, _, _)| *id)
            .collect();
        if !posted.is_empty() {
            return Err(posted_refusal(tx, &posted, "cancel").await?);
        }
        if states.iter().any(|(_, state, _)| state != "draft") {
            return Err(Error::user(
                "Cancelling applies to draft entries only; the selection holds an entry that is not a draft.",
            ));
        }
        if tx.exposure().get(moves.model_id(), "_check_cancel_review").is_some() {
            moves.call::<_, ()>(tx, "_check_cancel_review", ()).await?;
        }
        refuse_consequences(tx, &ids, "cancel").await?;
        let pairs: Vec<(i64, Date)> = states.iter().map(|(id, _, date)| (*id, *date)).collect();
        set_state(tx, &pairs, "cancel").await?;
        tx.invalidate_model("account.move", Some(&["reset_blocked", "reversal_id"])).await?;
        tx.track_external(
            moves,
            "state",
            states
                .iter()
                .map(|(id, state, _)| (*id, text_cell(state), text_cell("cancel"))),
        )?;
        invalidate(tx, moves).await
    })
    .await
}

/// Cancel the draft entries `drafts` that belong to a commercial document being cancelled (a
/// sales or purchase order), through [`cancel_moves`]. The whole entry is cancelled, also when it
/// carries items of another order or items linked to no order: those orders' invoiced quantities
/// recompute, and an accountant can reset the entry to draft. The order's own write right is the
/// caller's to check before; a caller without accounting rights is elevated for this one state
/// change only, so a user of the sales or purchase app can cancel an order whose only invoices
/// are drafts. Nothing is returned to the caller.
///
/// # Errors
///
/// The errors of [`cancel_moves`]: an entry that is no longer a draft is refused.
pub async fn cancel_document_drafts(tx: &mut Transaction, env: &Env, drafts: &[i64]) -> Result<()> {
    if drafts.is_empty() {
        return Ok(());
    }
    let env = if env.su() || tx.has_group(env, POSTER_GROUP).await? {
        env.clone()
    } else {
        env.sudo(true)
    };
    cancel_moves(
        tx,
        &env.records("account.move")?
            .browse(drafts.iter().copied())?,
    )
    .await
}

/// Asks the caller's `operation` right on the entries of `move_ids`. It runs before any statement
/// reads or locks an entry by a caller-supplied id: without it the refusal text would give the
/// state and number of an entry the caller may not read (another company's), and a caller without
/// rights could hold its header until its own transaction ends.
async fn authorize_entries(
    tx: &mut Transaction,
    env: &Env,
    move_ids: &[i64],
    operation: Operation,
) -> Result<()> {
    env.records("account.move")?
        .browse(move_ids.iter().copied())?
        .check_access(tx, operation)
        .await
}

/// Which lock dates a change of a posted entry asks before the posted-entry refusal, so the
/// refusal of a change in a locked period names the lock date. Observed: the reference checks the
/// fiscal dates on the entry and the tax date on its tax-report lines when a posted entry's date
/// or name changes, it is deleted or leaves `posted`, and when a line's protected fields change.
/// A cancelled or draft entry asks no lock date (a draft is re-dated when it is posted).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LockScope {
    /// The change touches no lock-protected field: only the posted-entry refusal applies.
    Unprotected,
    /// The fiscal-year, sale or purchase (by journal) and hard lock dates.
    Fiscal,
    /// [`Self::Fiscal`] and, for an entry with a line that reaches the tax report, the tax lock
    /// date (the scope of a date, a name, an amount, a tax, an added or a deleted line).
    Tax,
    /// Unmatching: the lock dates of [`Self::Tax`] that an administrator can lower again, not the
    /// hard lock (a match made into a hard-locked period must stay removable, so in such a period
    /// the fiscal-year date, which cannot be lowered across it, does not bind either), and a date
    /// without a fiscal period refuses.
    Unmatch,
}

/// The fields of a journal item whose change a lock date protects (the reference's fiscal list,
/// with this addon's `debit`, `credit` and tax distribution line, which set the balance and the
/// tax report). The first [`LINE_TAX_FIELDS`] also reach the tax report.
const LINE_LOCKED_FIELDS: [&str; 12] = [
    "balance",
    "debit",
    "credit",
    "tax_ids",
    "tax_line_id",
    "tax_repartition_line_id",
    "tax_tag_ids",
    "account_id",
    "journal_id",
    "amount_currency",
    "currency_id",
    "partner_id",
];
const LINE_TAX_FIELDS: usize = 7;

/// The lock scope of a change of `fields` on the items of a posted entry.
pub(crate) fn line_lock_scope(fields: &[&str]) -> LockScope {
    let protected = |range: &[&str]| fields.iter().any(|f| range.contains(f));
    if protected(&LINE_LOCKED_FIELDS[..LINE_TAX_FIELDS]) {
        LockScope::Tax
    } else if protected(&LINE_LOCKED_FIELDS) {
        LockScope::Fiscal
    } else {
        LockScope::Unprotected
    }
}

/// Refuses `what` on the entries of `move_ids` that are posted or cancelled (
/// -066, -069, -070), after the caller's `operation` right on those entries was checked. A posted
/// entry is first checked against the lock dates of `scope` at its date and, when the change
/// gives one, at `new_date`, so a change in a locked period names the lock date.
///
/// # Errors
///
/// `Access` when the caller lacks `operation` on one of the entries; `Validation` naming the
/// first posted entry in a locked period and its lock dates; `UserError` naming the first posted
/// or cancelled entry; database errors.
pub(crate) async fn refuse_closed_entries(
    tx: &mut Transaction,
    env: &Env,
    move_ids: &[i64],
    operation: Operation,
    what: &str,
    scope: LockScope,
    new_date: Option<Date>,
) -> Result<()> {
    if move_ids.is_empty() {
        return Ok(());
    }
    authorize_entries(tx, env, move_ids, operation).await?;
    closed_refusal(tx, move_ids, what, scope, new_date).await
}

/// What a refusal reads of one posted or cancelled entry.
struct ClosedEntry {
    id: i64,
    state: String,
    name: Option<String>,
    company: i64,
    date: Date,
    journal_type: String,
    taxed: bool,
}

impl ClosedEntry {
    fn label(&self) -> String {
        self.name.clone().unwrap_or_else(|| format!("{}", self.id))
    }

    fn journal_class(&self) -> JournalClass {
        match self.journal_type.as_str() {
            "sale" => JournalClass::Sale,
            "purchase" => JournalClass::Purchase,
            _ => JournalClass::Other,
        }
    }
}

// A historical depreciation or recurring schedule also protects its original draft.
const CLOSED_ENTRY: &str = "m.state <> 'draft' OR EXISTS (SELECT 1 FROM account_asset_depreciation_line dl \
    WHERE dl.move_id=m.id AND dl.history_ref IS NOT NULL) OR EXISTS (SELECT 1 FROM account_recurring_period rp WHERE rp.move_id=m.id)";

/// The posted and cancelled entries of `move_ids`, in id order, in one read (a batch of drafts
/// reads nothing more).
async fn read_closed(tx: &mut Transaction, move_ids: &[i64]) -> Result<Vec<ClosedEntry>> {
    let rows = tx
        .query(
            &format!(
                "SELECT m.id::int8, m.state::text, m.name::text, m.company_id::int8, m.date, \
             j.type::text, EXISTS (SELECT 1 FROM account_move_line l WHERE l.move_id = m.id \
               AND (l.tax_line_id IS NOT NULL OR l.tax_repartition_line_id IS NOT NULL \
                    OR EXISTS (SELECT 1 FROM account_move_line_account_tax_rel r \
                               WHERE r.account_move_line_id = l.id))) \
             FROM account_move m JOIN account_journal j ON j.id = m.journal_id \
             WHERE m.id = ANY($1::int8[]) AND ({CLOSED_ENTRY}) ORDER BY m.id"
            ),
            &[&move_ids],
        )
        .await?;
    rows.iter()
        .map(|row| {
            Ok(ClosedEntry {
                id: row.try_get(0).map_err(db)?,
                state: row.try_get(1).map_err(db)?,
                name: row.try_get(2).map_err(db)?,
                company: row.try_get(3).map_err(db)?,
                date: row.try_get(4).map_err(db)?,
                journal_type: row.try_get(5).map_err(db)?,
                taxed: row.try_get(6).map_err(db)?,
            })
        })
        .collect()
}

/// The SQL condition "an item of entry `m` is matched": a settled item carries its settlement, a
/// partly matched one its open-item row (both written only by the reconciliation service).
const MATCHED_ITEMS: &str = "EXISTS (SELECT 1 FROM account_move_line l WHERE l.move_id = m.id \
     AND (l.full_reconcile_id IS NOT NULL \
          OR EXISTS (SELECT 1 FROM account_open_item o WHERE o.line_id = l.id)))";

/// What else hangs on the entries of `move_ids`, by entry: matched items and the payment whose
/// entry it is. Entries with neither are left out.
async fn consequences(
    tx: &mut Transaction,
    move_ids: &[i64],
) -> Result<BTreeMap<i64, Vec<String>>> {
    let rows = tx
        .query(
            &format!(
                "SELECT m.id::int8, {MATCHED_ITEMS}, COALESCE(p.name, p.id::text), \
                        EXISTS (SELECT 1 FROM account_asset_depreciation_line dl WHERE dl.move_id = m.id AND (dl.state = 'posted' OR dl.history_ref IS NOT NULL)), \
                        EXISTS (SELECT 1 FROM account_asset_settlement s WHERE s.move_id = m.id AND s.state = 'posted'), \
                        EXISTS (SELECT 1 FROM account_asset a WHERE a.disposal_move_id = m.id), \
                        EXISTS (SELECT 1 FROM account_bank_statement_line bsl WHERE bsl.move_id = m.id), \
                        EXISTS (SELECT 1 FROM account_asset_cip_line c \
                                JOIN account_move_line ml ON ml.id = c.move_line_id \
                                WHERE ml.move_id = m.id AND COALESCE(c.settled_amount, 0) <> 0), \
                        EXISTS (SELECT 1 FROM account_analytic_line al \
                                JOIN account_move_line ml ON ml.id = al.move_line_id \
                                JOIN account_analytic_line_dimension dim ON dim.line_id=al.id JOIN account_cost_allocation_rule r ON r.sender_center_id=dim.account_id \
                                JOIN account_cost_allocation_run run \
                                  ON run.cycle_id = r.cycle_id AND run.state = 'posted' \
                                 AND al.date >= run.date_from AND al.date <= run.date_to \
                                WHERE ml.move_id = m.id), \
                        EXISTS (SELECT 1 FROM account_move_line l \
                                JOIN account_asset_acquisition_item acq ON acq.line_id=l.id WHERE l.move_id=m.id), \
                        EXISTS (SELECT 1 FROM account_recurring_period rp WHERE rp.move_id=m.id) OR EXISTS (SELECT 1 FROM account_recurring_origin_rel o JOIN account_move_line l ON l.id=o.line_id WHERE l.move_id=m.id) \
                          OR EXISTS (SELECT 1 FROM account_recurring_entry re WHERE re.deferral_move_id=m.id OR (re.origin_move_id=m.id AND re.state<>'draft')), \
                        EXISTS (SELECT 1 FROM account_move_line o \
                                JOIN account_move_line r ON r.analytic_reversal_line_id=o.id \
                                JOIN account_move c ON c.id=r.move_id \
                                WHERE o.move_id=m.id AND c.state IN ('posted','draft') \
                                  AND (m.move_type='entry' OR (o.display_type='product' AND r.display_type='product'))), \
                        m.state='posted' AND m.payment_state='blocked', m.undone_asset_id IS NOT NULL, \
                        EXISTS (SELECT 1 FROM account_currency_revaluation rv \
                                WHERE m.id IN (rv.move_id, rv.reversal_move_id, rv.cancel_move_id, rv.cancel_reversal_move_id)) \
                 FROM account_move m LEFT JOIN account_payment p ON p.id = m.origin_payment_id \
                 WHERE m.id = ANY($1::int8[]) \
                 ORDER BY m.id"
            ),
            &[&move_ids],
        )
        .await?;
    let mut found = BTreeMap::new();
    for row in &rows {
        let id: i64 = row.try_get(0).map_err(db)?;
        let matched: bool = row.try_get(1).map_err(db)?;
        let payment: Option<String> = row.try_get(2).map_err(db)?;
        let has_depreciation: bool = row.try_get(3).map_err(db)?;
        let has_settlement: bool = row.try_get(4).map_err(db)?;
        let has_disposal: bool = row.try_get(5).map_err(db)?;
        let has_bank_stmt: bool = row.try_get(6).map_err(db)?;
        let has_settled_cip: bool = row.try_get(7).map_err(db)?;
        let has_allocation: bool = row.try_get(8).map_err(db)?;
        let has_acquisition: bool = row.try_get(9).map_err(db)?;
        let has_recognition: bool = row.try_get(10).map_err(db)?;
        let mut reasons = Vec::new();
        if row.try_get::<_, bool>(11).map_err(db)? {
            reasons.push("it has a draft or posted credit or reversal".to_owned());
        }
        if row.try_get(12).map_err(db)? {
            reasons.push("it is blocked for payment (use Release Payment first)".to_owned());
        }
        if row.try_get::<_, bool>(13).map_err(db)? {
            reasons.push("it records an asset operation that was undone".to_owned());
        }
        if row.try_get::<_, bool>(14).map_err(db)? {
            reasons.push("it belongs to a currency revaluation".to_owned());
        }
        if has_recognition {
            reasons.push("it belongs to a recognition schedule".to_owned());
        }
        if matched {
            reasons.push(
                "an item of it is matched with other items (unmatch it with Unreconcile first)"
                    .to_owned(),
            );
        }
        if let Some(payment) = payment {
            reasons.push(format!(
                "it is the journal entry of payment {payment} (use Undo Payment on the payment)"
            ));
        }
        if has_depreciation {
            reasons.push(
                "it is linked to a posted asset depreciation line (use Undo Last Depreciation on the asset)"
                    .to_owned(),
            );
        }
        if has_settlement {
            reasons.push(
                "it is linked to a posted CIP settlement (reverse the settlement first)".to_owned(),
            );
        }
        if has_disposal {
            reasons.push(
                "it is the disposal entry of a fixed asset (use Undo Disposal on the asset)"
                    .to_owned(),
            );
        }
        if has_bank_stmt {
            reasons.push(
                "it is linked to a bank statement line (use Undo Reconciliation on the bank transaction)"
                    .to_owned(),
            );
        }
        if has_settled_cip {
            reasons.push(
                "its CIP cost lines have already been settled (reverse the settlement first)"
                    .to_owned(),
            );
        }
        if has_acquisition {
            reasons.push("its posted acquisition items document a fixed asset".to_owned());
        }
        if has_allocation {
            reasons.push(
                "its controlling cost center items have been allocated by a posted cost allocation run (reverse the allocation run first)".to_owned(),
            );
        }
        if !reasons.is_empty() {
            found.insert(id, reasons);
        }
    }
    Ok(found)
}

/// Refuses `what` on a draft or cancelled entry of `move_ids` that has a matched item or is a
/// payment's entry (neither happens through the services today: matching takes posted items only
/// and a payment's entry is posted when it is created), naming the entry and what blocks it.
///
/// # Errors
///
/// `UserError` naming the first such entry; database errors.
pub(crate) async fn refuse_consequences(
    tx: &mut Transaction,
    move_ids: &[i64],
    what: &str,
) -> Result<()> {
    match consequences(tx, move_ids).await?.into_iter().next() {
        None => Ok(()),
        Some((id, reasons)) => Err(Error::user(format!(
            "You cannot {what} the entry {id}: {}.",
            reasons.join("; ")
        ))),
    }
}

/// Whether an entry dated `old` belongs to another numbering period of its journal on `new`.
async fn leaves_period(
    tx: &mut Transaction,
    root_company: i64,
    reset: &str,
    old: Date,
    new: Date,
) -> Result<bool> {
    if old == new {
        return Ok(false);
    }
    let reset = SequenceReset::parse(reset)?;
    let year_end = FiscalCalendar::read(tx, root_company).await?.year_end();
    let key = |date: Date| resolve_period_key(reset, date, Some(&year_end.fiscal_year_of(date)?));
    Ok(key(old)? != key(new)?)
}

/// A draft with a number from its journal: it was posted and reset.
struct IssuedNumber {
    name: String,
    date: Date,
    journal: i64,
    reset: String,
    move_type: String,
    root_company: i64,
}

/// The drafts of `move_ids` that carry an issued number. Posted entries return to draft only where
/// the company allows it; a number on a draft of another company was written by hand under an
/// earlier version, and posting refuses it ([`validate`]).
async fn issued_numbers(tx: &mut Transaction, move_ids: &[i64]) -> Result<Vec<IssuedNumber>> {
    tx.query(
        "SELECT m.name::text, m.date, m.journal_id::int8, j.sequence_reset::text, \
                m.move_type::text, split_part(c.parent_path, '/', 1)::int8 \
         FROM account_move m JOIN account_journal j ON j.id = m.journal_id \
         JOIN res_company c ON c.id = m.company_id \
         WHERE m.id = ANY($1::int8[]) AND m.state = 'draft' AND m.name IS NOT NULL \
           AND COALESCE(c.allow_posted_reset, false) ORDER BY m.id",
        &[&move_ids],
    )
    .await?
    .iter()
    .map(|row| {
        Ok(IssuedNumber {
            name: row.try_get(0).map_err(db)?,
            date: row.try_get(1).map_err(db)?,
            journal: row.try_get(2).map_err(db)?,
            reset: row.try_get(3).map_err(db)?,
            move_type: row.try_get(4).map_err(db)?,
            root_company: row.try_get(5).map_err(db)?,
        })
    })
    .collect()
}

/// Refuses the change `vals` of a draft that keeps an issued number when the number would no
/// longer fit: another journal, type or numbering period, or no number at all. `renumbered` says
/// that only the journal in `vals` clears the number. Returns whether a draft keeps its number.
///
/// # Errors
///
/// `UserError` naming the first such entry; database errors.
pub(super) async fn keep_issued_numbers(
    tx: &mut Transaction,
    move_ids: &[i64],
    vals: &RawVals,
    renumbered: bool,
) -> Result<bool> {
    if !["name", "journal_id", "move_type", "date"]
        .iter()
        .any(|field| vals.contains(field))
    {
        return Ok(false);
    }
    let issued = issued_numbers(tx, move_ids).await?;
    let journal = super::id_cell(vals.get("journal_id"), "journal_id")?;
    for entry in &issued {
        let lost = if journal.is_some_and(|new| new != entry.journal) {
            "journal"
        } else if matches!(vals.get("move_type"), Some(Cell::Str(new)) if **new != *entry.move_type)
        {
            "type"
        } else if let Some(Cell::Date(new)) = vals.get("date")
            && leaves_period(tx, entry.root_company, &entry.reset, entry.date, *new).await?
        {
            "numbering period (the month or year in its number)"
        } else if vals.contains("name") && !renumbered {
            "number"
        } else {
            continue;
        };
        return Err(Error::user(format!(
            "{} was posted before and keeps its number, so its {lost} cannot change. Cancel this \
             entry and enter a new one, or post it again and reverse it.",
            entry.name
        )));
    }
    Ok(!issued.is_empty())
}

/// Refuses to delete a draft that keeps an issued number: the journal would miss that number.
///
/// # Errors
///
/// `UserError` naming the first such entry; database errors.
pub(super) async fn refuse_issued_numbers(tx: &mut Transaction, move_ids: &[i64]) -> Result<()> {
    match issued_numbers(tx, move_ids).await?.first() {
        None => Ok(()),
        Some(entry) => Err(Error::user(format!(
            "{} was posted before and its number stays in the journal, so it cannot be deleted. \
             Cancel it instead.",
            entry.name
        ))),
    }
}

/// The refusal of [`refuse_closed_entries`], for entries the caller was authorized on: a lock date
/// first (it names the lock), then the closed entry with what else hangs on it.
async fn closed_refusal(
    tx: &mut Transaction,
    move_ids: &[i64],
    what: &str,
    scope: LockScope,
    new_date: Option<Date>,
) -> Result<()> {
    let entries = read_closed(tx, move_ids).await?;
    let Some(first) = entries.first() else {
        return Ok(());
    };
    if entries.iter().any(|entry| entry.state == "draft") {
        return Err(Error::user(
            "The original journal belongs to an issued schedule and cannot be edited.",
        ));
    }
    refuse_locked(tx, &entries, what, scope, new_date).await?;
    let mut reasons = consequences(tx, &[first.id])
        .await?
        .remove(&first.id)
        .unwrap_or_default();
    reasons.push(
        "a posted entry is corrected by Reverse Entry (or Reset to Draft when enabled in company settings), \
         a cancelled one by resetting it to draft first"
            .to_owned(),
    );
    Err(Error::user(format!(
        "You cannot {what} the {} entry {}: {}.",
        first.state,
        first.label(),
        reasons.join("; ")
    )))
}

/// The first posted entry of `entries` dated, or re-dated to `new_date`, on or before a lock date
/// of `scope`, or in a fiscal period that is not open, with the refusal.
async fn first_locked<'a>(
    tx: &mut Transaction,
    entries: &'a [ClosedEntry],
    scope: LockScope,
    new_date: Option<Date>,
) -> Result<Option<(&'a ClosedEntry, LockRefusal)>> {
    if scope == LockScope::Unprotected {
        return Ok(None);
    }
    let mut checks = Vec::new();
    let mut owners = Vec::new();
    for entry in entries.iter().filter(|e| e.state == "posted") {
        let tax = if matches!(scope, LockScope::Tax | LockScope::Unmatch) && entry.taxed {
            TaxImpact::Report
        } else {
            TaxImpact::None
        };
        let moved = new_date.filter(|date| *date != entry.date);
        for date in std::iter::once(entry.date).chain(moved) {
            let check = LockCheck::new(entry.company, date, entry.journal_class(), tax)?;
            checks.push(if scope == LockScope::Unmatch {
                check.without_hard_lock()
            } else {
                check
            });
            owners.push(entry);
        }
    }
    for (entry, verdict) in owners.into_iter().zip(check_lock_dates(tx, &checks).await?) {
        match verdict {
            LockVerdict::Allowed => {}
            // posting creates the period of every posted date, so none is missing in practice; on
            // the write routes the refusal of the closed entry that follows still refuses the
            // change, while unmatching has no such refusal and fails closed
            LockVerdict::Refused(LockRefusal::Period(PeriodVerdict::NoPeriod { .. }))
                if scope != LockScope::Unmatch => {}
            LockVerdict::Refused(refusal) => return Ok(Some((entry, refusal))),
        }
    }
    Ok(None)
}

/// Refuses `what` when [`first_locked`] finds a posted entry in a locked period, naming the entry
/// and its lock dates.
async fn refuse_locked(
    tx: &mut Transaction,
    entries: &[ClosedEntry],
    what: &str,
    scope: LockScope,
    new_date: Option<Date>,
) -> Result<()> {
    match first_locked(tx, entries, scope, new_date).await? {
        None => Ok(()),
        Some((entry, refusal)) => Err(Error::validation(format!(
            "You cannot {what} the posted entry {}: {refusal}",
            entry.label()
        ))
        .with_source(refusal)),
    }
}

/// Refuses `what` on the journal items `line_ids` when the posted entry of one of them is dated on
/// or before a lock date an administrator can lower again (fiscal year, sale or purchase by
/// journal, and the tax lock date for an entry that reaches the tax report), in a fiscal period
/// closed by the fiscal-year lock, or on a date without a fiscal period. The hard lock does not
/// bind it, nor the fiscal-year date in a hard-locked period: matching into a hard-locked period
/// is allowed, so its undoing must stay possible.
/// Unmatching asks it for its whole match walk (every item of a settlement is in it): matches of
/// a locked period stay as they are until the lock is lowered (stricter than the reference, which
/// unmatches and dates the follow-up entries on the first open day). The refused entry is named
/// only when the caller (`env`, never elevated) may read it.
///
/// # Errors
///
/// `Validation` naming the entry and its lock dates (neither for an entry the caller cannot
/// read); database errors.
pub(crate) async fn refuse_locked_items(
    tx: &mut Transaction,
    env: &Env,
    line_ids: &[i64],
    what: &str,
) -> Result<()> {
    let rows = tx
        .query(
            "SELECT DISTINCT move_id::int8 FROM account_move_line WHERE id = ANY($1::int8[]) \
             ORDER BY 1",
            &[&line_ids],
        )
        .await?;
    let move_ids = rows
        .iter()
        .map(|row| row.try_get(0).map_err(db))
        .collect::<Result<Vec<i64>>>()?;
    let entries = read_closed(tx, &move_ids).await?;
    let Some((entry, refusal)) = first_locked(tx, &entries, LockScope::Unmatch, None).await? else {
        return Ok(());
    };
    let readable = !env
        .sudo(false)
        .records("account.move")?
        .browse([entry.id])?
        .filtered_access(tx, Operation::Read)
        .await?
        .is_empty();
    if !readable {
        // neither the entry's name nor its date (the refusal's text carries it)
        return Err(Error::validation(format!(
            "You cannot {what} a posted entry you cannot open: it is in a locked period."
        )));
    }
    Err(Error::validation(format!(
        "You cannot {what} the posted entry {}: {refusal}",
        entry.label()
    ))
    .with_source(refusal))
}

/// The refusal of Reset to Draft or Cancel (`what`) of posted entries: the first one is named with
/// everything that blocks it (its lock dates, matched items, its payment, the posting policy).
async fn posted_refusal(tx: &mut Transaction, posted: &[i64], what: &str) -> Result<Error> {
    let entries = read_closed(tx, posted).await?;
    let first = entries
        .first()
        .ok_or_else(|| Error::invariant("a posted entry was not read back"))?;
    let mut reasons = Vec::new();
    if let Some((_, refusal)) =
        first_locked(tx, std::slice::from_ref(first), LockScope::Tax, None).await?
    {
        reasons.push(refusal.to_string().trim_end_matches('.').to_owned());
    }
    reasons.extend(
        consequences(tx, &[first.id])
            .await?
            .remove(&first.id)
            .unwrap_or_default(),
    );
    reasons.push(REVERSAL_ONLY.to_owned());
    Ok(Error::user(format!(
        "You cannot {what} the posted entry {}: {}.",
        first.label(),
        reasons.join("; ")
    )))
}

/// The fields of `vals` (values and commands) that `writable` does not list, sorted.
pub(crate) fn closed_fields<'a>(vals: &'a RawVals, writable: &[&str]) -> Vec<&'a str> {
    let mut fields: Vec<&str> = vals
        .iter()
        .map(|(field, _)| field)
        .chain(vals.iter_commands().map(|(field, _)| field))
        .filter(|field| !writable.contains(field))
        .collect();
    fields.sort_unstable();
    fields.dedup();
    fields
}

/// Takes the headers of `move_ids` in id order, the order posting locks them in, with a version
/// update, then refuses when one of them is posted or cancelled. A lock alone would not do: a
/// poster whose snapshot is older than a committed item change then sees an unchanged header
/// and posts without the item. With the version update, whichever of the two commits second
/// fails with a serialization error at its header lock, and its retry sees the other's result.
/// The caller's `operation` right on the entries is checked first, before the lock is taken.
///
/// # Errors
///
/// As [`refuse_closed_entries`]; a serialization failure when a concurrent transaction changed one
/// of the headers since this one began.
pub(crate) async fn hold_draft_entries(
    tx: &mut Transaction,
    env: &Env,
    move_ids: &[i64],
    operation: Operation,
    what: &str,
    scope: LockScope,
) -> Result<()> {
    if move_ids.is_empty() {
        return Ok(());
    }
    authorize_entries(tx, env, move_ids, operation).await?;
    // A single header already has a unique lock order. Still write it to
    // serialize concurrent item changes at repeatable read.
    if let [id] = move_ids {
        let rows = tx.query(
            &format!("UPDATE account_move m SET write_date = m.write_date WHERE m.id = $1 RETURNING ({CLOSED_ENTRY})"),
            &[id],
        )
        .await?;
        if let [row] = rows.as_slice()
            && !row.try_get::<_, bool>(0).map_err(db)?
        {
            return Ok(());
        }
        return closed_refusal(tx, move_ids, what, scope, None).await;
    }
    // The locking CTE preserves ID order but hides its selectivity from the UPDATE.
    // Bind the target explicitly too, especially for reusable monthly plans.
    tx.execute(
        "WITH held AS (SELECT id FROM account_move WHERE id = ANY($1::int8[]) \
                       ORDER BY id FOR NO KEY UPDATE) \
         UPDATE account_move m SET write_date = m.write_date FROM held \
         WHERE m.id = held.id AND m.id = ANY($1::int8[])",
        &[&move_ids],
    )
    .await?;
    closed_refusal(tx, move_ids, what, scope, None).await
}

/// The database ids of `moves`, sorted and without repeats: every statement below reads and
/// writes in this order.
fn sorted_ids(moves: &Records) -> Vec<i64> {
    let mut ids = moves.ids();
    ids.sort_unstable();
    ids.dedup();
    ids
}

/// The posting-policy part of the refusal of Reset to Draft and Cancel on a posted entry.
const REVERSAL_ONLY: &str = "this company's posting policy only allows a reversal (use Reverse Entry, \
     or enable 'Allow Resetting Posted Entries' in Company Accounting settings)";

/// Create a reversed draft journal entry (or credit note) for a posted `account.move`.
/// Negates every line's `balance` and `amount_currency` and applies `is_storno` when enabled
/// on the company. Returns the created reversal entry id.
pub async fn reverse_move(tx: &mut Transaction, moves: &Records) -> Result<i64> {
    reverse_move_with_options(tx, moves, None, None, None).await
}

/// Create a reversed draft journal entry (or credit note) for a posted `account.move` with
/// optional override date, journal, and reason text. Copies product line taxes so credit notes
/// match the original invoice's tax breakdown.
pub async fn reverse_move_with_options(
    tx: &mut Transaction,
    moves: &Records,
    override_date: Option<Date>,
    override_journal: Option<i64>,
    reason: Option<&str>,
) -> Result<i64> {
    reverse_with_method(
        tx,
        moves,
        override_date,
        override_journal,
        reason,
        Reversal::Manual("refund"),
    )
    .await
}

/// Taking back a payment or bank transaction authorizes exactly one reversal.
/// A transaction-wide marker would also authorize a later manual reversal.
pub(super) enum Reversal<'a> {
    Manual(&'a str),
    TakeBack,
}

pub(super) async fn reverse_with_method(
    tx: &mut Transaction,
    moves: &Records,
    override_date: Option<Date>,
    override_journal: Option<i64>,
    reason: Option<&str>,
    reversal: Reversal<'_>,
) -> Result<i64> {
    authorize(tx, moves, "reverse").await?;
    let method = match reversal {
        Reversal::Manual(method) => {
            super::reversal::refuse_owned_entries(tx, &moves.ids()).await?;
            method
        }
        Reversal::TakeBack => "refund",
    };
    let (): () = moves.call(tx, "_check_subledger_change", (true,)).await?;
    let source_id = moves.ensure_one()?.int()?;
    if !tx
        .query(
            // while a run is being cancelled its reversals are not linked yet
            "SELECT 1 FROM account_currency_revaluation \
             WHERE (state = 'posted' OR cancel_move_id IS NOT NULL) \
               AND (move_id = $1 OR reversal_move_id = $1 \
                    OR cancel_move_id = $1 OR cancel_reversal_move_id = $1) LIMIT 1",
            &[&source_id],
        )
        .await?
        .is_empty()
    {
        return Err(Error::user(
            "This entry belongs to a currency revaluation. Cancel a posted revaluation to reverse \
             its entries.",
        ));
    }
    let env = moves.env().clone();
    let reason_owned = reason
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    tx.savepoint(async move |tx| {
        tx.flush().await?;
        let header_rows = tx
            .query(
                "SELECT m.state::text, m.name::text, m.move_type::text, m.journal_id::int8, \
                        m.company_id::int8, m.currency_id::int8, m.partner_id::int8, m.date, \
                        COALESCE(c.account_storno, false), m.invoice_user_id::int8, \
                        m.invoice_origin::text, m.price_only_credit, COALESCE(m.is_closing_entry, false) \
                 FROM account_move m \
                 JOIN res_company c ON c.id = m.company_id \
                 WHERE m.id = $1",
                &[&source_id],
            )
            .await?;
        let Some(hrow) = header_rows.first() else {
            return Err(Error::missing("Journal entry not found."));
        };
        let state: String = hrow.try_get(0).map_err(db)?;
        if state != "posted" {
            return Err(Error::user("Only posted journal entries can be reversed."));
        }
        let orig_name: Option<String> = hrow.try_get(1).map_err(db)?;
        let orig_type: String = hrow.try_get(2).map_err(db)?;
        let orig_journal_id: i64 = hrow.try_get(3).map_err(db)?;
        let company_id: i64 = hrow.try_get(4).map_err(db)?;
        let currency_id: i64 = hrow.try_get(5).map_err(db)?;
        let partner_id: Option<i64> = hrow.try_get(6).map_err(db)?;
        let _orig_date: Date = hrow.try_get(7).map_err(db)?;
        let storno: bool = hrow.try_get(8).map_err(db)?;
        let salesperson: Option<i64> = hrow.try_get(9).map_err(db)?;
        let origin: Option<String> = hrow.try_get(10).map_err(db)?;

        let journal_id = override_journal.unwrap_or(orig_journal_id);
        let rev_type = match orig_type.as_str() {
            "out_invoice" | "out_receipt" => "out_refund",
            "out_refund" => "out_invoice",
            "in_invoice" | "in_receipt" => "in_refund",
            "in_refund" => "in_invoice",
            _ => "entry",
        };
        if rev_type == "entry" && matches!(reversal, Reversal::Manual(_)) {
            super::reversal::refuse_second(tx, source_id).await?;
        }
        let correction = method == "price";
        if correction && !crate::invoice::is_refund(rev_type) {
            return Err(Error::user("A price-only credit requires an invoice, bill or receipt."));
        }
        let price_only = correction || hrow.try_get::<_, bool>(11).map_err(db)?;
        let digits =
            erp_addon_base::decimal_precision::precision_get(&env, tx, "Product Price").await?;
        let (mut remaining, advances) = if crate::invoice::is_invoice(rev_type) {
            let advances = super::credit::advances(tx, moves).await?;
            let lines = super::credit::remaining(tx, source_id, method, &advances, digits).await?;
            (lines, advances)
        } else {
            (BTreeMap::new(), BTreeMap::new())
        };
        let base_label = format!("Reversal of {}", orig_name.as_deref().unwrap_or("Entry"));
        let ref_label = match &reason_owned {
            Some(r) => format!("{base_label}: {r}"),
            None => base_label,
        };
        let rev_date = match override_date {
            Some(d) => d,
            None => erp_addon_base::company_calendar::business_date(tx, company_id).await?,
        };

        // Inventory may cap quantities to those returned from a billed delivery or still
        // awaiting dispatch. Price adjustments never return units. Check again at posting.
        let mut delivery_return = None;
        let mut discounts = BTreeMap::new();
        if rev_type == "out_refund" && !price_only
            && tx.exposure().get(moves.model_id(), "_creditable_sales_items").is_some()
        {
            let limits: erp_sdk::ValueMap = moves.call(tx, "_creditable_sales_items", (rev_date,)).await?;
            if let Some(Value::Int(id)) = limits.get("return") {
                delivery_return = Some(*id);
            }
            let mut partial = false;
            remaining.retain(|id, (qty, price)| {
                if advances.contains_key(id) {
                    true
                } else if let Some(Value::Decimal(ceiling)) = limits.get(id.to_string().as_str()) {
                    partial |= *ceiling < *qty;
                    *qty = (*qty).min(*ceiling);
                    *qty > Decimal::ZERO
                } else {
                    if delivery_return.is_some() && *price < Decimal::ZERO && *qty > Decimal::ZERO {
                        discounts.insert(*id, (*qty, *price));
                        return false;
                    }
                    partial |= delivery_return.is_some();
                    delivery_return.is_none()
                }
            });
            let settled = super::credit::settled(&remaining, &advances);
            if (settled || (method == "cancel" && partial))
                && let Some(Value::Int(root)) = limits.get("blocked_delivery")
            {
                return Err(Error::user(format!(
                    "Validate the return of sales delivery move #{root} and create the credit from that transfer. Use a price-only credit for a price adjustment."
                )));
            }
            if method == "cancel" && partial {
                return Err(Error::user("A full cancellation requires all billed goods to be returned."));
            }
            if settled {
                return Err(Error::user("No returned goods remain to credit on this document."));
            }
            super::credit::share_discounts(tx, &env, source_id, &advances, &discounts, &mut remaining)
                .await?;
            super::credit::share_deductions(tx, source_id, &advances, &mut remaining, digits)
                .await?;
        }
        let mut mvals = RawVals::new();
        mvals.insert("move_type".into(), Cell::Str(rev_type.into()));
        mvals.insert("is_closing_entry".into(), Cell::Bool(hrow.try_get(12).map_err(db)?));
        mvals.insert("journal_id".into(), Cell::Id(journal_id));
        mvals.insert("company_id".into(), Cell::Id(company_id));
        mvals.insert("currency_id".into(), Cell::Id(currency_id));
        mvals.insert("date".into(), Cell::Date(rev_date));
        if matches!(
            rev_type,
            "out_refund" | "in_refund" | "out_invoice" | "in_invoice" | "out_receipt" | "in_receipt"
        ) {
            mvals.insert("invoice_date".into(), Cell::Date(rev_date));
        }
        if let Some(pid) = partner_id {
            mvals.insert("partner_id".into(), Cell::Id(pid));
        }
        mvals.insert("ref".into(), Cell::Str(ref_label.into()));
        // a credit note keeps the salesperson (an empty one too, so no default stands in) and
        // the source document of the invoice it corrects
        if crate::invoice::is_sale(rev_type) {
            mvals.insert(
                "invoice_user_id".into(),
                salesperson.map_or(Cell::Null, Cell::Id),
            );
        }
        if crate::invoice::is_invoice(rev_type)
            && let Some(origin) = origin
        {
            mvals.insert("invoice_origin".into(), Cell::Str(origin.into()));
        }

        let unchecked_moves = super::unchecked(&env.records("account.move")?);
        let created = unchecked_moves.create(tx, vec![mvals]).await?;
        if price_only {
            created.write_base(tx, RawVals::new().set_cell("price_only_credit", Cell::Bool(true))).await?;
        }
        let rev_id = created
            .ids()
            .into_iter()
            .next()
            .ok_or_else(|| Error::invariant("Created reversal entry returned no id."))?;

        let line_rows = tx
            .query(
                "SELECT l.id::int8, l.account_id::int8, l.partner_id::int8, l.name, l.display_type::text, \
                        l.currency_id::int8, COALESCE(l.balance, 0), COALESCE(l.amount_currency, 0), \
                        l.product_id::int8, l.product_uom_id::int8, COALESCE(l.quantity, 0), \
                        COALESCE(l.price_unit, 0), COALESCE(l.discount, 0), \
                        COALESCE(ARRAY(SELECT r.account_tax_id::int8 FROM account_move_line_account_tax_rel r \
                                       WHERE r.account_move_line_id = l.id ORDER BY r.account_tax_id), '{}'), \
                        l.analytic_account_id::int8, l.trading_partner_company_id::int8, \
                        CASE WHEN a.asset_type = 'cip' THEN l.asset_id::int8 ELSE NULL END, l.analytic_distribution, l.bill_dimension_allocation, l.sequence, \
                        l.service_start_date, l.service_end_date, \
                        l.tax_repartition_line_id::int8, l.date_maturity \
                 FROM account_move_line l \
                 LEFT JOIN account_asset a ON a.id = l.asset_id \
                 WHERE l.move_id = $1 ORDER BY l.sequence, l.id",
                &[&source_id],
            )
            .await?;

        if crate::invoice::is_invoice(rev_type) {
            let mut control = None;
            for row in &line_rows {
                if row.try_get::<_, &str>(4).map_err(db)? == "payment_term" {
                    let account = row.try_get::<_, i64>(1).map_err(db)?;
                    if control.replace(account).is_some_and(|previous| previous != account) {
                        return Err(Error::validation("The original has multiple settlement accounts; a reversal requires a single account."));
                    }
                }
            }
            if let Some(account) = control {
                let expected = if crate::invoice::is_sale(rev_type) { "asset_receivable" } else { "liability_payable" };
                let kind = env.records("account.account")?.browse([account])?.cell(tx, "account_type").await?;
                if !matches!(kind, Cell::Str(ref kind) if kind.as_ref() == expected) {
                    return Err(Error::validation("The original settlement account has an incompatible account type."));
                }
                created.write_base(tx, RawVals::new().set_cell("reversal_control_account_id", Cell::Id(account))).await?;
            }
        }
        let unchecked_lines = super::unchecked(&env.records("account.move.line")?);
        let mut new_lines = Vec::new();
        let mut src_line_ids: Vec<i64> = Vec::new();
        for lrow in line_rows {
            let src_line_id: i64 = lrow.try_get(0).map_err(db)?;
            let display_type: String = lrow.try_get(4).map_err(db)?;
            if rev_type != "entry" && display_type != "product" && !TEXT_LINE_TYPES.contains(&display_type.as_str()) {
                continue;
            }
            let account_id: Option<i64> = lrow.try_get(1).map_err(db)?;
            let l_partner: Option<i64> = lrow.try_get(2).map_err(db)?;
            let name: Option<String> = lrow.try_get(3).map_err(db)?;
            let l_cur: i64 = lrow.try_get(5).map_err(db)?;
            let balance: Decimal = lrow.try_get(6).map_err(db)?;
            let amt_cur: Decimal = lrow.try_get(7).map_err(db)?;
            let product_id: Option<i64> = lrow.try_get(8).map_err(db)?;
            let uom_id: Option<i64> = lrow.try_get(9).map_err(db)?;
            let (qty, price_unit, discount) = if rev_type != "entry" && display_type == "product" {
                let Some(&(qty, price)) = remaining.get(&src_line_id) else {
                    continue;
                };
                let discount = if correction { Decimal::ZERO } else { lrow.try_get(12).map_err(db)? };
                (qty, price, discount)
            } else {
                (Decimal::ZERO, Decimal::ZERO, Decimal::ZERO)
            };
            let tax_ids: Vec<i64> = lrow.try_get(13).map_err(db)?;
            let analytic_id: Option<i64> = lrow.try_get(14).map_err(db)?;
            let trading_partner_id: Option<i64> = lrow.try_get(15).map_err(db)?;
            let active_cip_asset_id: Option<i64> = lrow.try_get(16).map_err(db)?;

            let mut lvals = RawVals::new();
            lvals.insert("move_id".into(), Cell::Id(rev_id));
            if let Some(transfer) = delivery_return
                && display_type == "product"
                && !advances.contains_key(&src_line_id)
                && !discounts.contains_key(&src_line_id)
            {
                lvals.insert("delivery_return_id".into(), Cell::BigInt(erp_sdk::BigInt::from_i64(transfer)));
            }
            if let Some(aid) = account_id {
                lvals.insert("account_id".into(), Cell::Id(aid));
            }
            if let Some(pid) = l_partner {
                lvals.insert("partner_id".into(), Cell::Id(pid));
            }
            if let Some(cc_id) = analytic_id {
                lvals.insert("analytic_account_id".into(), Cell::Id(cc_id));
            }
            if let Some(distribution)=lrow.try_get::<_,Option<erp_sdk::serde_json::Value>>(17).map_err(db)? {lvals.insert("analytic_distribution".into(),Cell::Json(Arc::new(distribution)));}
            if let Some(allocation)=lrow.try_get::<_,Option<erp_sdk::serde_json::Value>>(18).map_err(db)? { lvals.insert("bill_dimension_allocation".into(),Cell::Json(Arc::new(allocation))); }
            if let Some(tp_id) = trading_partner_id {
                lvals.insert("trading_partner_company_id".into(), Cell::Id(tp_id));
            }
            if let Some(cip_id) = active_cip_asset_id {
                lvals.insert("asset_id".into(), Cell::Id(cip_id));
            }
            if let Some(lbl) = name {
                lvals.insert("name".into(), Cell::Str(lbl.into()));
            }
            lvals.insert("display_type".into(), Cell::Str(display_type.into()));
            lvals.insert("sequence".into(), Cell::Int(lrow.try_get(19).map_err(db)?));
            lvals.insert("currency_id".into(), Cell::Id(l_cur));
            if rev_type == "entry" {
                lvals.insert("balance".into(), Cell::Decimal(-balance));
                lvals.insert("amount_currency".into(), Cell::Decimal(-amt_cur));
                if storno {
                    lvals.insert("is_storno".into(), Cell::Bool(true));
                }
                // no sync builds the tax and due items of an entry: keep what they report
                if let Some(share) = lrow.try_get::<_, Option<i64>>(22).map_err(db)? {
                    lvals.insert("tax_repartition_line_id".into(), Cell::Id(share));
                }
                if let Some(day) = lrow.try_get::<_, Option<Date>>(23).map_err(db)? {
                    lvals.insert("date_maturity".into(), Cell::Date(day));
                }
            } else {
                if let Some(pid) = product_id {
                    lvals.insert("product_id".into(), Cell::Id(pid));
                }
                if let Some(uid) = uom_id {
                    lvals.insert("product_uom_id".into(), Cell::Id(uid));
                }
                lvals.insert("quantity".into(), Cell::Decimal(qty));
                lvals.insert("price_unit".into(), Cell::Decimal(price_unit));
                lvals.insert("discount".into(), Cell::Decimal(discount));
                // the service period too, so the credit note's deferral offsets the original's
                for (field, column) in [("service_start_date", 20), ("service_end_date", 21)] {
                    if let Some(day) = lrow.try_get::<_, Option<Date>>(column).map_err(db)? {
                        lvals.insert(field.into(), Cell::Date(day));
                    }
                }
            }
            if !tax_ids.is_empty() {
                let rec_ids: Vec<RecId> =
                    tax_ids.into_iter().filter_map(RecId::from_real).collect();
                lvals.insert_commands("tax_ids".into(), vec![erp_sdk::Command::Set(rec_ids)]);
            }
            src_line_ids.push(src_line_id);
            new_lines.push(lvals);
        }
        let mut line_pairs: Vec<Value> = Vec::new();
        if !new_lines.is_empty() {
            let created_lines = unchecked_lines.create(tx, new_lines).await?;
            tx.flush().await?;
            tx.execute("UPDATE account_move_line l SET analytic_reversal_line_id=p.src FROM unnest($1::int8[],$2::int8[]) p(id,src) WHERE l.id=p.id",&[&created_lines.ids(),&src_line_ids]).await?;
            for (src_id, rev_line_id) in src_line_ids.into_iter().zip(created_lines.ids()) {
                line_pairs.push(Value::list([Value::Int(src_id), Value::Int(rev_line_id)]));
            }
        }
        if rev_type != "entry" {
            crate::invoice::sync_lines(tx, &env, &[rev_id]).await?;
            tx.invalidate_records(moves, Some(&["reset_blocked"])).await?;
        } else {
            super::refresh_entry_totals(tx, &[rev_id]).await?;
            super::check_balanced(tx, &[rev_id]).await?;
            tx.invalidate_records(moves, Some(&["reset_blocked", "reversal_id"])).await?;
        }
        let rev_move = env.records("account.move")?.browse([rev_id])?;
        let _: () = rev_move
            .call(tx, "_after_reverse_move", (source_id, Value::list(line_pairs)))
            .await?;
        Ok(rev_id)
    })
    .await
}

pub(super) async fn authorize(tx: &mut Transaction, moves: &Records, what: &str) -> Result<()> {
    let env = moves.env().clone();
    if !env.su() && !tx.has_group(&env, POSTER_GROUP).await? {
        return Err(Error::access(format!(
            "Only accounting users may {what} journal entries ({POSTER_GROUP})."
        )));
    }
    moves.check_access(tx, Operation::Write).await
}

pub(super) fn db(error: impl std::fmt::Display) -> Error {
    Error::db(format!(
        "A journal entry could not be read for posting: {error}"
    ))
}

async fn read_headers(tx: &mut Transaction, ids: &[i64]) -> Result<Vec<Header>> {
    let rows = tx
        .query(
            "SELECT m.id::int8, m.state::text, m.name::text, m.date, m.company_id::int8, \
             NULLIF(split_part(co.parent_path, '/', 1), '')::int8, \
             m.journal_id::int8, j.company_id::int8, j.code::text, j.type::text, j.active, \
             j.sequence_reset::text, \
             cur.active, cur.name::text, m.ref::text, m.move_type::text, \
             m.origin_payment_id IS NOT NULL, COALESCE(co.allow_posted_reset, false), \
             EXISTS (SELECT 1 FROM account_asset_depreciation_line dl WHERE dl.move_id=m.id AND dl.history_ref IS NOT NULL), \
             EXISTS (SELECT 1 FROM account_recurring_period rp WHERE rp.move_id=m.id), m.full_reversal_of_id::int8, \
             m.tax_rate_note::text, COALESCE(m.is_closing_entry, false) \
             FROM account_move m \
             JOIN res_company co ON co.id = m.company_id \
             JOIN account_journal j ON j.id = m.journal_id \
             JOIN res_currency cur ON cur.id = m.currency_id \
             WHERE m.id = ANY($1::int8[]) ORDER BY m.id",
            &[&ids],
        )
        .await?;
    if rows.len() != ids.len() {
        return Err(Error::missing(
            "Some of the journal entries to post no longer exist.",
        ));
    }
    let mut headers = Vec::with_capacity(rows.len());
    for row in &rows {
        let id: i64 = row.try_get(0).map_err(db)?;
        let root: Option<i64> = row.try_get(5).map_err(db)?;
        headers.push(Header {
            id,
            state: row.try_get(1).map_err(db)?,
            name: row.try_get(2).map_err(db)?,
            date: row.try_get(3).map_err(db)?,
            company: row.try_get(4).map_err(db)?,
            root_company: root.ok_or_else(|| {
                Error::internal(format!("The company of entry {id} has no company path."))
            })?,
            journal: row.try_get(6).map_err(db)?,
            journal_company: row.try_get(7).map_err(db)?,
            journal_code: row.try_get(8).map_err(db)?,
            journal_type: row.try_get(9).map_err(db)?,
            journal_active: row.try_get(10).map_err(db)?,
            journal_reset: row.try_get(11).map_err(db)?,
            currency_active: row.try_get(12).map_err(db)?,
            currency_name: row.try_get(13).map_err(db)?,
            reference: row.try_get(14).map_err(db)?,
            move_type: row.try_get(15).map_err(db)?,
            payment: row.try_get(16).map_err(db)?,
            allow_posted_reset: row.try_get(17).map_err(db)?,
            historical_depreciation: row.try_get(18).map_err(db)?,
            issued_recognition: row.try_get(19).map_err(db)?,
            full_reversal_of: row.try_get(20).map_err(db)?,
            tax_rate_note: row.try_get(21).map_err(db)?,
            closing: row.try_get(22).map_err(db)?,
        });
    }
    Ok(headers)
}

/// One aggregate over the lines of all the entries: accountable lines, the balance, archived
/// accounts, accounts none of whose companies is the entry's company or one of its parents
/// (reference), and whether a line has taxes or is a tax line (the
/// reference's tax-report impact; tax tags do not exist yet).
async fn line_facts(tx: &mut Transaction, headers: &[Header]) -> Result<BTreeMap<i64, LineFacts>> {
    // Reuse the just-read headers in this snapshot. Match every item by move
    // ID, including undated items or items still in a different partition.
    let ids: Vec<_> = headers.iter().map(|h| h.id).collect();
    let companies: Vec<_> = headers.iter().map(|h| h.company).collect();
    let kinds: Vec<_> = headers.iter().map(|h| h.move_type.as_str()).collect();
    let text_types: Vec<&str> = TEXT_LINE_TYPES.to_vec();
    let rows = tx
        .query(
            &format!("SELECT m.id::int8, \
             count(l.id) FILTER (WHERE l.display_type IS NULL \
                                 OR l.display_type <> ALL($2::text[]))::int8, \
             CASE WHEN COALESCE(sum(l.balance), 0) <> 0 THEN sum(l.balance)::text END, \
             COALESCE(array_agg(DISTINCT l.account_id::int8) \
                      FILTER (WHERE a.active IS FALSE), '{{}}'), \
             COALESCE(array_agg(DISTINCT l.account_id::int8) FILTER (WHERE l.account_id IS NOT NULL \
               AND NOT EXISTS (SELECT 1 FROM account_account_res_company_rel r \
                 WHERE r.account_account_id = l.account_id \
                   AND r.res_company_id = ANY (string_to_array(rtrim(co.parent_path, '/'), '/')::int8[]))), \
               '{{}}'), \
             COALESCE(bool_or(l.tax_line_id IS NOT NULL OR l.tax_repartition_line_id IS NOT NULL \
               OR EXISTS (SELECT 1 FROM account_move_line_account_tax_rel r \
                          WHERE r.account_move_line_id = l.id)), false), \
             COALESCE(bool_or(a.account_type = 'off_balance') \
                      AND bool_or(a.account_type <> 'off_balance'), false), \
             COALESCE(bool_or(l.bill_dimension_allocation IS NOT NULL OR (m.move_type IN ('in_invoice','in_refund','in_receipt') AND \
                 (l.analytic_reversal_line_id IS NOT NULL OR (co.native_bill_dimensions AND a.internal_group='expense')))), false), \
             COALESCE(bool_or(original.id IS NULL AND l.bill_source_line_id IS NULL AND \
                  (l.analytic_account_id IS NOT NULL OR coalesce(l.analytic_distribution,'{{}}'::jsonb) <> '{{}}'::jsonb) AND \
                  NOT (coalesce(co.native_bill_dimensions,false) AND m.move_type IN ('in_invoice','in_refund','in_receipt') AND \
                       l.display_type='product' AND coalesce(a.internal_group,'')='expense')),false), \
             COALESCE(bool_or(l.asset_id IS NOT NULL),false), \
             COALESCE(bool_or(l.trading_partner_company_id IS NOT NULL AND \
                  l.trading_partner_company_id IS DISTINCT FROM original.trading_partner_company_id),false) \
             FROM unnest($1::int8[], $3::int8[], $4::text[]) AS m(id, company_id, move_type) \
             JOIN res_company co ON co.id = m.company_id \
             LEFT JOIN account_move_line l ON l.move_id = m.id AND l.move_id = ANY($1::int8[]) \
             LEFT JOIN account_account a ON a.id = l.account_id \
             {exact} GROUP BY m.id ORDER BY m.id", exact=crate::controlling::EXACT_REVERSAL_JOIN),
            &[&ids, &text_types, &companies, &kinds],
        )
        .await?;
    let mut facts = BTreeMap::new();
    for row in &rows {
        let id: i64 = row.try_get(0).map_err(db)?;
        facts.insert(
            id,
            LineFacts {
                accountable: row.try_get(1).map_err(db)?,
                unbalanced: row.try_get(2).map_err(db)?,
                archived_accounts: row.try_get(3).map_err(db)?,
                foreign_accounts: row.try_get(4).map_err(db)?,
                taxed: row.try_get(5).map_err(db)?,
                mixed_off_balance: row.try_get(6).map_err(db)?,
                native_allocations: row.try_get(7).map_err(db)?,
                controlling_input: row.try_get(8).map_err(db)?,
                asset_input: row.try_get(9).map_err(db)?,
                consolidation_input: row.try_get(10).map_err(db)?,
            },
        );
    }
    Ok(facts)
}

/// The numbered drafts among `headers` whose number another entry of the journal has, posted or in
/// the same batch: a number that an earlier version let a caller write. Reads nothing for a batch
/// without a number.
async fn repeated_numbers(tx: &mut Transaction, headers: &[Header]) -> Result<BTreeSet<i64>> {
    let named: Vec<i64> = headers
        .iter()
        .filter(|h| h.name.is_some())
        .map(|h| h.id)
        .collect();
    if named.is_empty() {
        return Ok(BTreeSet::new());
    }
    tx.query(
        "SELECT m.id::int8 FROM account_move m WHERE m.id = ANY($1::int8[]) AND EXISTS \
         (SELECT FROM account_move o WHERE o.journal_id = m.journal_id AND o.name = m.name \
          AND o.id <> m.id AND (o.state <> 'draft' OR o.id = ANY($1::int8[])))",
        &[&named],
    )
    .await?
    .iter()
    .map(|row| row.try_get(0).map_err(db))
    .collect()
}

/// The names of the accounts a refusal lists, in one read.
pub(crate) async fn account_names(
    tx: &mut Transaction,
    env: &Env,
    ids: &BTreeSet<i64>,
) -> Result<BTreeMap<i64, String>> {
    if ids.is_empty() {
        return Ok(BTreeMap::new());
    }
    let accounts = env
        .records("account.account")?
        .sudo(true)
        .with_context([("active_test", Value::Bool(false))])
        .browse(ids.iter().copied())?;
    let names = accounts.cells(tx, "name").await?;
    Ok(accounts
        .ids()
        .into_iter()
        .zip(names)
        .map(|(id, name)| {
            let name = match name {
                Cell::Str(name) => name.to_string(),
                _ => format!("account {id}"),
            };
            (id, name)
        })
        .collect())
}

/// The collected refusals of one entry, in the reference's order.
fn validate(
    header: &Header,
    facts: &LineFacts,
    account_names: &BTreeMap<i64, String>,
    repeated: bool,
) -> Vec<String> {
    let mut messages = Vec::new();
    if header.state != "draft" {
        messages.push(format!(
            "The {} (id {}) is not a draft, so it cannot be posted again.",
            header.label(),
            header.id
        ));
    }
    if header.state == "draft"
        && !header.allow_posted_reset
        && let Some(name) = &header.name
    {
        // Where a posted entry never returns to draft, a draft with a number was named by hand
        // under an earlier version. Such a number is not posted: it could repeat a posted number
        // or take one the journal's chain gives out later.
        messages.push(format!(
            "The draft carries the number {name:?}, written by hand: clear it, an entry takes \
             its number from its journal when it is posted."
        ));
    } else if repeated && let Some(name) = &header.name {
        messages.push(format!(
            "Another entry of the journal {} has the number {name}. Cancel this draft and enter it \
             again; it takes a new number when it is posted.",
            header.journal_code
        ));
    }
    if facts.accountable == 0 {
        messages
            .push("There is nothing to post: the entry has no line with an account.".to_owned());
    }
    if !header.journal_active {
        messages.push(format!(
            "The journal {} is archived; entries are no longer posted in it.",
            header.journal_code
        ));
    }
    if !header.currency_active {
        messages.push(format!(
            "The currency {} is archived; activate it before posting.",
            header.currency_name
        ));
    }
    if !facts.archived_accounts.is_empty() {
        messages.push(format!(
            "A line of this entry uses an archived account ({}); you cannot post it.",
            names(&facts.archived_accounts, account_names)
        ));
    }
    if !facts.foreign_accounts.is_empty() {
        messages.push(format!(
            "These accounts belong to no company of the entry's company tree: {}.",
            names(&facts.foreign_accounts, account_names)
        ));
    }
    if facts.mixed_off_balance {
        messages.push(
            "Off-balance accounts cannot be mixed with ordinary accounts in one journal entry."
                .to_owned(),
        );
    }
    if let Some(difference) = &facts.unbalanced {
        messages.push(format!(
            "Debits and credits differ by {difference}; balance the entry before posting."
        ));
    }
    messages.extend(header.tax_rate_note.clone());
    messages
}

fn names(ids: &[i64], account_names: &BTreeMap<i64, String>) -> String {
    ids.iter()
        .map(|id| {
            account_names
                .get(id)
                .cloned()
                .unwrap_or_else(|| format!("account {id}"))
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// Resolve the same posting date for dimension applicability in the saved bill preview.
pub(crate) async fn preview_date(tx: &mut Transaction, env: &Env, id: i64) -> Result<Date> {
    let headers = read_headers(tx, &[id]).await?;
    let facts = line_facts(tx, &headers).await?;
    let taxed = facts
        .into_iter()
        .filter_map(|(id, f)| f.taxed.then_some(id))
        .collect();
    accounting_dates(tx, env, &headers, &taxed)
        .await?
        .into_iter()
        .next()
        .ok_or_else(|| Error::missing("Bill no longer exists."))
}

/// The accounting date of each entry: its own date, or the first open one when a lock date refuses
/// it. The hard lock date refuses the entry instead, unless its date was generated
/// ([`GeneratedEntry`]). The re-dated entries are checked again and a
/// refusal of the new date (a period that is not open) is final. The entries of `taxed` reach
/// the tax report, so the tax lock date binds them too.
///
/// A re-dated entry keeps its company-currency balances: they are not converted again at the new
/// date. Observed: the reference's balance of a plain entry is the amount entered
/// and an invoice converts at its
/// invoice date; neither follows the
/// accounting date. A draft invoice whose date is changed by hand is converted again by the
/// invoice line sync.
async fn accounting_dates(
    tx: &mut Transaction,
    env: &Env,
    headers: &[Header],
    taxed: &BTreeSet<i64>,
) -> Result<Vec<Date>> {
    let companies: Vec<_> = headers
        .iter()
        .map(|h| h.company)
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let days = erp_addon_base::company_calendar::business_days(tx, env, &companies).await?;
    let check = |header: &Header, date: Date| {
        let tax = if taxed.contains(&header.id) {
            TaxImpact::Report
        } else {
            TaxImpact::None
        };
        LockCheck::new(header.company, date, header.journal_class(), tax)
    };
    let checks: Vec<LockCheck> = headers
        .iter()
        .map(|h| check(h, h.date))
        .collect::<Result<_>>()?;
    ensure_periods_for(tx, env, &checks).await?;
    let verdicts = check_lock_dates(tx, &checks).await?;
    // Only redating uses journal history. Avoid probing every partition for
    // ordinary posts, and probe each affected journal once for a locked batch.
    let journals: BTreeSet<_> = headers
        .iter()
        .zip(&verdicts)
        .filter(|(_, verdict)| matches!(verdict, LockVerdict::Refused(LockRefusal::Dates { .. })))
        .map(|(header, _)| header.journal)
        .collect();
    let mut numbered = BTreeSet::new();
    if !journals.is_empty() {
        let ids: Vec<_> = journals.into_iter().collect();
        for row in tx
            .query(
                "SELECT j.id FROM unnest($1::int8[]) AS j(id) WHERE EXISTS \
                 (SELECT FROM account_move p WHERE p.journal_id = j.id AND p.state = 'posted')",
                &[&ids],
            )
            .await?
        {
            numbered.insert(row.try_get::<_, i64>(0).map_err(db)?);
        }
    }
    let generated = tx.scoped_ids::<GeneratedEntry>();
    let mut dates = Vec::with_capacity(headers.len());
    let mut moved = Vec::new();
    for (index, (header, verdict)) in headers.iter().zip(verdicts).enumerate() {
        match verdict {
            LockVerdict::Allowed => dates.push(header.date),
            LockVerdict::Refused(LockRefusal::Dates { violations, .. }) => {
                let generated = generated.binary_search(&header.id).is_ok();
                if !generated
                    && let Some(hard) = violations.iter().find(|v| v.field() == LockField::Hard)
                {
                    // the date of a sales document is its invoice date
                    let field = if header.is_sale_document() {
                        "invoice"
                    } else {
                        "accounting"
                    };
                    return Err(Error::validation(format!(
                        "The {} is dated {}, on or before the hard lock date {}. Choose a later \
                         {field} date.",
                        header.label(),
                        header.date,
                        hard.through()
                    )));
                }
                let latest = violations
                    .iter()
                    .map(|v| v.through())
                    .max()
                    .ok_or_else(|| Error::invariant("a lock refusal names no lock date"))?;
                let reset = SequenceReset::parse(&header.journal_reset)?;
                let start = next_day(latest);
                let date = shifted_date(
                    start,
                    days.get(&header.company)
                        .ok_or_else(|| {
                            Error::missing(format!("Company {} is unavailable.", header.company))
                        })?
                        .date,
                    reset,
                    numbered.contains(&header.journal),
                    header.is_sale_document(),
                )?;
                // A sales document is not dated past today. Nobody can post a generated one another
                // way, so a lock that includes today moves it past today.
                dates.push(if generated { date.max(start) } else { date });
                moved.push(index);
            }
            refused => {
                refused.into_result()?;
                return Err(Error::invariant(
                    "a refused lock verdict converted to success",
                ));
            }
        }
    }
    if moved.is_empty() {
        return Ok(dates);
    }
    let rechecks: Vec<LockCheck> = headers
        .iter()
        .zip(&dates)
        .enumerate()
        .filter(|(index, _)| moved.contains(index))
        .map(|(_, (header, date))| check(header, *date))
        .collect::<Result<_>>()?;
    ensure_periods_for(tx, env, &rechecks).await?;
    for verdict in check_lock_dates(tx, &rechecks).await? {
        verdict.into_result()?;
    }
    Ok(dates)
}

/// The last day a hard-locked period or a lock date binds an entry of `journal` in `company`.
async fn hard_locked_through(
    tx: &mut Transaction,
    company: i64,
    journal: JournalClass,
    taxed: bool,
) -> Result<Date> {
    tx.query(
        "SELECT GREATEST( \
           (SELECT max(p.date_to) FROM account_fiscal_period p WHERE p.company_id = c.id \
             AND p.status IN ('hard_locking', 'hard_locked')), \
           (SELECT max(GREATEST(a.fiscalyear_lock_date, a.hard_lock_date, \
              CASE WHEN $2 THEN a.sale_lock_date END, \
              CASE WHEN $3 THEN a.purchase_lock_date END, \
              CASE WHEN $4 THEN a.tax_lock_date END)) FROM res_company a \
             WHERE starts_with(c.parent_path, a.parent_path))) \
         FROM res_company c WHERE c.id = $1",
        &[
            &company,
            &(journal == JournalClass::Sale),
            &(journal == JournalClass::Purchase),
            &taxed,
        ],
    )
    .await?
    .first()
    .ok_or_else(|| Error::missing("The company of a journal entry no longer exists."))?
    .try_get::<_, Option<Date>>(0)
    .map_err(db)?
    .ok_or_else(|| Error::invariant("A hard-locked period has no last day."))
}

/// The first day from `date` on that takes an entry of a general journal of `company`.
///
/// # Errors
///
/// The refusal of a date that no later one can replace, such as one beyond the fiscal horizon.
pub(crate) async fn first_open_date(
    tx: &mut Transaction,
    env: &Env,
    company: i64,
    mut date: Date,
) -> Result<Date> {
    loop {
        let check = [LockCheck::new(
            company,
            date,
            JournalClass::Other,
            TaxImpact::None,
        )?];
        ensure_periods_for(tx, env, &check).await?;
        let verdict = check_lock_dates(tx, &check)
            .await?
            .into_iter()
            .next()
            .ok_or_else(|| Error::invariant("A lock check returned no verdict."))?;
        let through = match verdict {
            LockVerdict::Allowed => return Ok(date),
            LockVerdict::Refused(LockRefusal::Dates { ref violations, .. }) => {
                violations.iter().map(|v| v.through()).max()
            }
            LockVerdict::Refused(LockRefusal::Period(PeriodVerdict::HardLock { .. })) => {
                Some(hard_locked_through(tx, company, JournalClass::Other, false).await?)
            }
            LockVerdict::Refused(LockRefusal::Period(PeriodVerdict::FiscalLock {
                date_to,
                ..
            })) => Some(date_to),
            LockVerdict::Refused(_) => None,
        };
        match through {
            Some(through) if through >= date => date = next_day(through),
            _ => {
                verdict.into_result()?;
                return Err(Error::invariant("A lock date refuses a later day."));
            }
        }
    }
}

/// Posting creates the fiscal periods it needs (a system step, R2): the first entry of
/// a month must not be refused because nobody generated its period. Locks and a date beyond the
/// horizon setting still refuse.
async fn ensure_periods_for(tx: &mut Transaction, env: &Env, checks: &[LockCheck]) -> Result<()> {
    let rows: Vec<(i64, Date)> = checks.iter().map(|c| (c.company, c.date)).collect();
    crate::fiscal::ensure::ensure_for_rows(tx, env, &rows).await?;
    Ok(())
}

pub(crate) fn shifted_date(
    start: Date,
    today: Date,
    reset: SequenceReset,
    numbered_before: bool,
    sale: bool,
) -> Result<Date> {
    let (year, month, _) = start.ymd();
    let (today_year, today_month, _) = today.ymd();
    let month_end = previous_day(add_months(first_of_month(start)?, 1)?);
    let year_end = Date::from_ymd(year, 12, 31)
        .ok_or_else(|| Error::validation(format!("{year} has no 31 December")))?;
    let monthly = !numbered_before || matches!(reset, SequenceReset::Month);
    if sale {
        return Ok(if monthly {
            today.min(month_end)
        } else if reset == SequenceReset::Year {
            today.min(year_end)
        } else {
            start
        });
    }
    let monthly = monthly || reset == SequenceReset::YearRangeMonth;
    Ok(if monthly {
        if (today_year, today_month) > (year, month) {
            month_end
        } else {
            start.max(today)
        }
    } else if reset == SequenceReset::Year {
        if today_year > year {
            year_end
        } else {
            start.max(today)
        }
    } else {
        start
    })
}

fn first_of_month(date: Date) -> Result<Date> {
    let (year, month, _) = date.ymd();
    Date::from_ymd(year, month, 1)
        .ok_or_else(|| Error::validation(format!("{year}-{month:02} has no first day")))
}

/// Lock the headers in id order (1 step 2) and return their state and date. At
/// `REPEATABLE READ` a header another transaction changed and committed since this one began is
/// a serialization failure, retried by the unit of work.
async fn lock_headers(tx: &mut Transaction, ids: &[i64]) -> Result<Vec<(i64, String, Date)>> {
    let rows = tx
        .query(
            "SELECT id::int8, state::text, date FROM account_move \
             WHERE id = ANY($1::int8[]) ORDER BY id FOR NO KEY UPDATE",
            &[&ids],
        )
        .await?;
    if rows.len() != ids.len() {
        return Err(Error::missing(
            "Some of the journal entries no longer exist.",
        ));
    }
    rows.iter()
        .map(|row| {
            Ok((
                row.try_get(0).map_err(db)?,
                row.try_get(1).map_err(db)?,
                row.try_get(2).map_err(db)?,
            ))
        })
        .collect()
}

pub(super) fn text_cell(text: &str) -> Cell {
    Cell::Str(text.into())
}

struct PostedInputs {
    analytic: bool,
    asset: bool,
}

/// One statement flips the headers of `pairs` (entry, accounting date) and their lines to `state`
/// and writes the accounting date on both (3 step 5). Posting stores the tax date that was used, and
/// a reset empties it again when it was the invoice date, so that it follows a new one.
/// Check the actual items after default allocations and bill splits. This avoids
/// scanning the partitioned journal again under the number lock for empty inputs.
async fn set_state(
    tx: &mut Transaction,
    pairs: &[(i64, Date)],
    state: &str,
) -> Result<PostedInputs> {
    let (ids, dates): (Vec<i64>, Vec<Date>) = pairs.iter().copied().unzip();
    let uid = tx.env().uid();
    let rows = tx
        .query(
            "WITH v AS (SELECT * FROM unnest($1::int8[], $2::date[]) AS v(id, date)), \
             m AS (UPDATE account_move SET state = $3, date = v.date, write_uid = $4, \
                   tax_date = CASE WHEN $3::varchar = 'posted' AND own_tax_rate \
                                   THEN COALESCE(tax_date, invoice_date) \
                                   WHEN $3::varchar = 'draft' THEN NULLIF(tax_date, invoice_date) \
                                   ELSE tax_date END, \
                   write_date = (now() AT TIME ZONE 'UTC') \
                   FROM v WHERE account_move.id = v.id AND account_move.id = ANY($1::int8[]) RETURNING account_move.id), \
             l AS (UPDATE account_move_line SET parent_state = $3, date = v.date, write_uid = $4, \
                   write_date = (now() AT TIME ZONE 'UTC') \
                   FROM v WHERE account_move_line.move_id = v.id AND account_move_line.move_id = ANY($1::int8[]) \
                   RETURNING analytic_account_id IS NOT NULL OR analytic_distribution IS NOT NULL \
                             OR analytic_reversal_line_id IS NOT NULL AS analytic, asset_id IS NOT NULL AS asset) \
             SELECT (SELECT count(*) FROM m)::int8, COALESCE(bool_or(analytic),false), \
                    COALESCE(bool_or(asset),false) FROM l",
            &[&ids, &dates, &state, &uid],
        )
        .await?;
    let row = rows
        .first()
        .ok_or_else(|| Error::internal("The state change returned no row."))?;
    let changed: i64 = row.try_get(0).map_err(db)?;
    if usize::try_from(changed).ok() != Some(ids.len()) {
        return Err(Error::internal(format!(
            "The state change wrote {changed} of {} journal entries.",
            ids.len()
        )));
    }
    Ok(PostedInputs {
        analytic: row.try_get(1).map_err(db)?,
        asset: row.try_get(2).map_err(db)?,
    })
}

/// Number the entries, last in the posting (3 step 7): one declaration read per
/// journal, one calendar read per root company, one allocation for the batch and one statement
/// writing the names. An entry that was posted before and reset has a number and keeps it.
/// Credit notes are numbered in the refund chain of a journal that keeps one.
/// `dates` is in `headers` order.
async fn number(
    tx: &mut Transaction,
    moves: &Records,
    headers: &[Header],
    dates: &[Date],
) -> Result<()> {
    let env = moves.env();
    let unnamed: Vec<(&Header, Date)> = headers
        .iter()
        .zip(dates.iter().copied())
        .filter(|(h, _)| h.name.is_none())
        .collect();
    if unnamed.is_empty() {
        return Ok(());
    }
    let journal_ids: BTreeSet<i64> = unnamed.iter().map(|(h, _)| h.journal).collect();
    let journals = env
        .records("account.journal")?
        .sudo(true)
        .with_context([("active_test", Value::Bool(false))])
        .browse(journal_ids.iter().copied())?;
    let journals = RecordSet::<AccountJournal>::try_from(journals)?;
    let mut patterns: BTreeMap<(i64, &'static str), (&'static str, SequencePattern)> =
        BTreeMap::new();
    for journal in journals.iter() {
        let id = journal
            .as_records()
            .ids()
            .first()
            .copied()
            .ok_or_else(|| Error::invariant("a journal record has no id"))?;
        let declaration = JournalSequence::of(tx, &journal).await?;
        let kinds: BTreeSet<&'static str> = unnamed
            .iter()
            .filter(|(h, _)| h.journal == id)
            .map(|(h, _)| h.sequence_kind())
            .collect();
        for kind in kinds {
            patterns.insert((id, kind), declaration.pattern(kind)?);
        }
    }
    let mut calendars: BTreeMap<i64, FiscalCalendar> = BTreeMap::new();
    for (header, _) in &unnamed {
        if let std::collections::btree_map::Entry::Vacant(slot) =
            calendars.entry(header.root_company)
        {
            slot.insert(FiscalCalendar::read(tx, header.root_company).await?);
        }
    }
    let mut requests = Vec::with_capacity(unnamed.len());
    for (header, date) in &unnamed {
        let (kind, pattern) = patterns
            .get(&(header.journal, header.sequence_kind()))
            .ok_or_else(|| Error::invariant("a journal pattern was not read"))?;
        let calendar = calendars
            .get(&header.root_company)
            .ok_or_else(|| Error::invariant("a fiscal calendar was not read"))?;
        let fiscal_year: FiscalYear = calendar.year_end().fiscal_year_of(*date)?;
        requests.push(NumberRequest {
            document_id: header.id,
            company_id: header.journal_company,
            journal_id: header.journal,
            kind,
            pattern,
            date: *date,
            fiscal_year: Some(fiscal_year),
            reference: header.reference.as_deref(),
        });
    }
    let wait = LockWait::from_settings(tx).await?;
    let assigned = assign_numbers(tx, wait, &requests).await?;
    let written = if let ([number], [request]) = (assigned.as_slice(), requests.as_slice()) {
        // set_state already wrote the effective date, including any lock-date shift.
        tx.execute(
            "UPDATE account_move SET name = $1 WHERE id = $2 AND date = $3",
            &[&number.name, &number.document_id, &request.date],
        )
        .await?
    } else {
        let ids: Vec<i64> = assigned.iter().map(|a| a.document_id).collect();
        let names: Vec<&str> = assigned.iter().map(|a| a.name.as_str()).collect();
        tx.execute(
            "UPDATE account_move SET name = v.name \
             FROM unnest($1::int8[], $2::text[]) AS v(id, name) WHERE account_move.id = v.id \
             AND account_move.id = ANY($1::int8[])",
            &[&ids, &names],
        )
        .await?
    };
    if usize::try_from(written).ok() != Some(requests.len()) {
        return Err(Error::internal(format!(
            "Numbering wrote {written} of {} entry names.",
            requests.len()
        )));
    }
    // the number in the entry's history; only entries without one are numbered here
    tx.track_external(
        moves,
        "name",
        assigned
            .iter()
            .map(|a| (a.document_id, Cell::Null, text_cell(&a.name))),
    )
}

async fn invalidate(tx: &mut Transaction, moves: &Records) -> Result<()> {
    moves.modified_external(tx, &["state"]).await?;
    // the display name is computed from the state and the number, which change here by SQL
    tx.invalidate_records(
        moves,
        Some(&["state", "date", "name", "display_name", "tax_date"]),
    )
    .await?;
    tx.invalidate_model("account.move.line", Some(&["parent_state", "date"]))
        .await
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, reason = "tests")]
    use super::*;

    fn d(y: i32, m: u32, day: u32) -> Date {
        Date::from_ymd(y, m, day).unwrap()
    }

    #[test]
    fn redating_follows_the_journal_reset() {
        use SequenceReset::{Month, Never, Year};
        // a later month: the end of the start month
        assert_eq!(
            shifted_date(d(2024, 2, 1), d(2026, 11, 16), Month, true, false).unwrap(),
            d(2024, 2, 29)
        );
        // the same month: today, never before the start
        assert_eq!(
            shifted_date(d(2026, 11, 1), d(2026, 11, 16), Month, true, false).unwrap(),
            d(2026, 11, 16)
        );
        assert_eq!(
            shifted_date(d(2026, 11, 20), d(2026, 11, 16), Month, true, false).unwrap(),
            d(2026, 11, 20)
        );
        // a yearly journal: the year end when today is in a later year
        assert_eq!(
            shifted_date(d(2024, 2, 1), d(2026, 11, 16), Year, true, false).unwrap(),
            d(2024, 12, 31)
        );
        // a journal that never numbered an entry follows the monthly rule
        assert_eq!(
            shifted_date(d(2024, 2, 1), d(2026, 11, 16), Year, false, false).unwrap(),
            d(2024, 2, 29)
        );
        // no reset: the start date
        assert_eq!(
            shifted_date(d(2024, 2, 1), d(2026, 11, 16), Never, true, false).unwrap(),
            d(2024, 2, 1)
        );
        // sales documents never go past today
        assert_eq!(
            shifted_date(d(2026, 11, 1), d(2026, 11, 16), Month, true, true).unwrap(),
            d(2026, 11, 16)
        );
        assert_eq!(
            shifted_date(d(2024, 2, 1), d(2026, 11, 16), Month, true, true).unwrap(),
            d(2024, 2, 29)
        );
    }
}

#[cfg(test)]
mod feature_posting_tests {
    use super::*;

    #[test]
    fn ordinary_postings_work_with_every_switch_off_and_tagged_drafts_need_their_switch() {
        for (lines, required) in [
            (
                LineFacts {
                    asset_input: true,
                    ..Default::default()
                },
                (false, true, false),
            ),
            (
                LineFacts {
                    controlling_input: true,
                    ..Default::default()
                },
                (true, false, false),
            ),
            (
                LineFacts {
                    consolidation_input: true,
                    ..Default::default()
                },
                (false, false, true),
            ),
        ] {
            assert!(require_posting_features(&lines, false, false, false).is_err());
            assert!(require_posting_features(&lines, required.0, required.1, required.2).is_ok());
        }
        assert!(require_posting_features(&LineFacts::default(), false, false, false).is_ok());
    }
}
