// SPDX-License-Identifier: MIT OR Apache-2.0
//! Credit Note / Entry Reversal wizard (`account.move.reversal`).

use erp_sdk::prelude::*;
use erp_sdk::serde_json::json;
use erp_sdk::{Operation, ValueMap};

use std::collections::BTreeMap;

use crate::moves::{AccountMove, credit, post};
use crate::reconcile::reconcile_lines;

/// Transient dialog for creating a credit note or reversing a posted journal entry.
#[model(
    name = "account.move.reversal",
    description = "Credit Note / Entry Reversal",
    kind = "transient",
    transient_max_age_seconds = 3600,
    company_access = direct(field = "company_id", branch = "exact", empty = "deny")
)]
pub struct AccountMoveReversal {
    /// Posted entry or invoice being reversed.
    #[field(
        many2one,
        comodel = "account.move",
        required = true,
        ondelete = "cascade",
        string = "Journal Entry"
    )]
    pub move_id: Option<RecId>,
    /// Company of the source entry.
    #[field(
        many2one,
        comodel = "res.company",
        related = "move_id.company_id",
        store = true,
        string = "Company"
    )]
    pub company_id: Option<RecId>,
    /// Type of the source; a journal entry is always reversed in full.
    #[field(
        selection,
        selection = [
            ("entry", "Journal Entry"),
            ("out_invoice", "Customer Invoice"),
            ("out_refund", "Customer Credit Note"),
            ("in_invoice", "Vendor Bill"),
            ("in_refund", "Vendor Credit Note"),
            ("out_receipt", "Sales Receipt"),
            ("in_receipt", "Purchase Receipt"),
        ],
        related = "move_id.move_type",
        readonly = true,
        string = "Type"
    )]
    pub move_type: Option<Arc<str>>,
    /// Refund mode: draft credit note (partial) or post & reconcile immediately (full).
    #[field(
        selection,
        selection = [
            ("refund", "Partial Refund (Draft Credit Note)"),
            ("price", "Price Correction (No Returned Units)"),
            ("cancel", "Full Refund (Post and Reconcile)"),
        ],
        required = true,
        default = "refund",
        string = "Credit Method"
    )]
    pub refund_method: Option<Arc<str>>,
    /// Reason printed on the credit note reference.
    #[field(char, string = "Reason")]
    pub reason: Option<Arc<str>>,
    /// Reversal / credit note date.
    #[field(date, required = true, string = "Reversal Date")]
    pub date: Option<Date>,
    /// Specific journal for the reversal; defaults to the source entry's journal.
    #[field(
        many2one,
        comodel = "account.journal",
        check_company = true,
        string = "Use Specific Journal"
    )]
    pub journal_id: Option<RecId>,
}

#[methods(AccountMoveReversal, addon = "account")]
impl AccountMoveReversal {
    #[method(override)]
    async fn default_get(
        this: &RecordSet<AccountMoveReversal>,
        tx: &mut Transaction,
        names: Vec<String>,
        sup: Super,
    ) -> Result<ValueMap> {
        let mut values: ValueMap = sup.call(tx, this.as_records(), (names.clone(),)).await?;
        let move_id = match this.env().context().get("default_move_id") {
            Some(Value::Int(id)) => Some(id),
            _ => None,
        };
        let mut company_id = this.env().company_id()?;
        if let Some(mid) = move_id {
            let m = this.env().records("account.move")?.browse([mid])?;
            if let Cell::Id(cid) = m.cell(tx, "company_id").await? {
                company_id = Some(cid);
            }
            if names.iter().any(|n| n == "journal_id")
                && !values.contains_key("journal_id")
                && let Cell::Id(jid) = m.cell(tx, "journal_id").await?
            {
                values.insert("journal_id".to_owned(), Value::Int(jid));
            }
        }
        if names.iter().any(|n| n == "date") && !values.contains_key("date") {
            let date = if let Some(cid) = company_id {
                erp_addon_base::company_calendar::business_date(tx, cid).await?
            } else {
                this.env().context_today()?
            };
            values.insert("date".to_owned(), Value::Date(date));
        }
        Ok(values)
    }

    /// A full reversal requests posting and reconciles only when that posting succeeds.
    #[method]
    #[rpc(effect = write)]
    pub async fn reverse_moves(
        this: &RecordSet<AccountMoveReversal>,
        tx: &mut Transaction,
    ) -> Result<Value> {
        let wizard = this.ensure_one()?;
        wizard
            .as_records()
            .check_access(tx, Operation::Write)
            .await?;
        let move_id = wizard
            .get(tx, AccountMoveReversal::MOVE_ID)
            .await?
            .ok_or_else(|| Error::validation("Choose a posted entry or invoice to reverse."))?
            .get();
        let date = wizard.get(tx, AccountMoveReversal::DATE).await?;
        let journal_id = wizard
            .get(tx, AccountMoveReversal::JOURNAL_ID)
            .await?
            .map(|id| id.get());
        let reason = wizard.get(tx, AccountMoveReversal::REASON).await?;
        let method = wizard
            .get(tx, AccountMoveReversal::REFUND_METHOD)
            .await?
            .unwrap_or_else(|| Arc::from("refund"));

        // Strip wizard `default_*` context keys (such as `default_move_id`) while preserving
        // caller `allowed_company_ids`, `tz`, and `lang`.
        let env = post::strip_default_context(wizard.env());
        let source = env.records("account.move")?.browse([move_id])?;
        let rev_id = tx.savepoint(async |tx| {
            let full = method.as_ref() == "cancel";
            if full {
                source.check_access(tx, Operation::Write).await?;
                source.lock_for_update(tx, true).await?;
                // reverse_with_method checks a journal entry, whatever the method
                if !tx.query(
                    "SELECT 1 FROM account_move WHERE full_reversal_of_id=$1 AND move_type <> 'entry' AND state <> 'cancel' LIMIT 1",
                    &[&move_id],
                ).await?.is_empty() {
                    return Err(Error::user("A full reversal already exists for this entry."));
                }
            }
            let id = post::reverse_with_method(tx, &source, date, journal_id, reason.as_deref(), post::Reversal::Manual(&method)).await?;
            if full {
                let reversal = env.records("account.move")?.browse([id])?;
                reversal.write_base(
                    tx,
                    RawVals::new().set_cell("full_reversal_of_id", Cell::Id(move_id)),
                ).await?;
                // Preserve posting checks installed by Sales and Purchase.
                reversal.call::<_, ()>(tx, "action_post", ()).await?;
            }
            wizard.as_records().unlink(tx).await?;
            Ok(id)
        }).await?;

        // Decide whether to open the invoice form or the generic entry form.
        let rev_type = env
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
        let mut action_json = json!({
            "type": "ir.actions.act_window",
            "name": if is_invoice { "Credit Note" } else { "Reversal Entry" },
            "res_model": "account.move",
            "res_id": rev_id,
            "target": "current",
            "views": [[false, "form"]],
        });
        if is_invoice {
            let vrows = tx
                .query(
                    "SELECT res_id::int8 FROM ir_model_data \
                     WHERE module = 'account' AND name = 'view_invoice_form' LIMIT 1",
                    &[],
                )
                .await?;
            if let Some(view_id) = vrows.first().and_then(|r| r.try_get::<_, i64>(0).ok())
                && let Some(obj) = action_json.as_object_mut()
            {
                obj.insert("views".to_owned(), json!([[view_id, "form"]]));
            }
        }
        Ok(Value::Json(Arc::new(action_json)))
    }
}

#[methods(AccountMove, addon = "account")]
impl AccountMove {
    /// The entry that reverses each journal entry, unless it was cancelled. The links of the items
    /// are written by SQL; `post::reverse_with_method` drops this value with them.
    #[compute(depends = ["move_type", "state"])]
    async fn _compute_reversal_id(
        this: &RecordSet<AccountMove>,
        tx: &mut Transaction,
        out: &mut Assign<'_, AccountMove>,
    ) -> Result<()> {
        let kinds = this.mapped(tx, AccountMove::MOVE_TYPE).await?;
        let sources: Vec<Option<i64>> = this
            .as_records()
            .rec_ids()
            .iter()
            .zip(kinds)
            .map(|(id, kind)| {
                let row = id.as_real().or(id.origin()).map(|row| row.get());
                row.filter(|_| kind.as_deref() == Some("entry"))
            })
            .collect();
        let known: Vec<i64> = sources.iter().copied().flatten().collect();
        let found = reversals(tx, &known).await?;
        for (index, source) in sources.iter().enumerate() {
            let reversal = source.and_then(|id| found.get(&id)).map(|r| r.id);
            out.set(
                index,
                AccountMove::REVERSAL_ID,
                reversal.and_then(RecId::from_real),
            )?;
        }
        Ok(())
    }

    /// Opens the Credit Note / Entry Reversal wizard for a posted invoice, bill, or entry. An
    /// entry is reversed in full: the wizard posts the reversal and matches the open items.
    #[method]
    #[rpc(effect = read)]
    pub async fn action_open_reversal_wizard(
        this: &RecordSet<AccountMove>,
        tx: &mut Transaction,
    ) -> Result<Value> {
        let rec = this.ensure_one()?;
        let state = rec.get(tx, AccountMove::STATE).await?;
        if state.as_deref() != Some("posted") {
            return Err(Error::user(
                "Only posted entries or invoices can be reversed.",
            ));
        }
        let move_id = rec.as_records().ids()[0];
        let journal_id = rec.get(tx, AccountMove::JOURNAL_ID).await?.map(|j| j.get());
        let mut ctx = erp_sdk::serde_json::Map::new();
        ctx.insert("default_move_id".to_owned(), json!(move_id));
        if let Some(jid) = journal_id {
            ctx.insert("default_journal_id".to_owned(), json!(jid));
        }
        let entry = rec.get(tx, AccountMove::MOVE_TYPE).await?.as_deref() == Some("entry");
        if entry {
            ctx.insert("default_refund_method".to_owned(), json!("cancel"));
        }
        Ok(Value::Json(Arc::new(json!({
            "type": "ir.actions.act_window",
            "name": if entry { "Reverse Entry" } else { "Credit Note" },
            "res_model": "account.move.reversal",
            "target": "new",
            "views": [[false, "form"]],
            "context": ctx,
        }))))
    }
}

pub(super) struct Reversal {
    id: i64,
    name: Option<String>,
    draft: bool,
}

/// The first reversal of each entry of `sources` that is not cancelled, linked by the wizard or by
/// the items it copied.
pub(super) async fn reversals(
    tx: &mut Transaction,
    sources: &[i64],
) -> Result<BTreeMap<i64, Reversal>> {
    if sources.is_empty() {
        return Ok(BTreeMap::new());
    }
    let unreadable = |e| Error::db(format!("The reversal of an entry could not be read: {e}"));
    tx.query(
        "SELECT DISTINCT ON (x.source) x.source::int8, r.id::int8, r.name::text, r.state = 'draft' \
         FROM (SELECT full_reversal_of_id AS source, id FROM account_move \
               WHERE full_reversal_of_id = ANY($1::int8[]) \
               UNION ALL \
               SELECT o.move_id, l.move_id FROM account_move_line o \
               JOIN account_move_line l ON l.analytic_reversal_line_id = o.id \
               WHERE o.move_id = ANY($1::int8[])) x \
         JOIN account_move r ON r.id = x.id WHERE r.state <> 'cancel' ORDER BY x.source, r.id",
        &[&sources],
    )
    .await?
    .iter()
    .map(|row| {
        let reversal = Reversal {
            id: row.try_get(1).map_err(unreadable)?,
            name: row.try_get(2).map_err(unreadable)?,
            draft: row.try_get(3).map_err(unreadable)?,
        };
        Ok((row.try_get(0).map_err(unreadable)?, reversal))
    })
    .collect()
}

/// Refuses to reverse the posted entry `source` a second time and names its reversal.
pub(super) async fn refuse_second(tx: &mut Transaction, source: i64) -> Result<()> {
    // of two reversals at once, the second has to start again and then sees the first
    credit::hold(tx, &[source]).await?;
    let Some(found) = reversals(tx, &[source]).await?.remove(&source) else {
        return Ok(());
    };
    let label = found.name.unwrap_or_else(|| found.id.to_string());
    Err(Error::user(if found.draft {
        format!(
            "The draft entry {label} already reverses this entry. Post that draft, or cancel it \
             before you reverse this entry again."
        )
    } else {
        format!(
            "{label} already reverses this entry. If the entry is needed again, reverse {label} \
             instead. Enter a further correction as a new journal entry."
        )
    }))
}

fn db(error: impl std::fmt::Display) -> Error {
    Error::db(format!("A journal entry could not be read: {error}"))
}

/// Refuses to reverse one of `moves` by itself while it belongs to a payment or to a bank
/// transaction: the ledger would change, and the invoice would stay paid.
pub(super) async fn refuse_owned_entries(tx: &mut Transaction, moves: &[i64]) -> Result<()> {
    let rows = tx
        .query(
            "SELECT found.kind, found.name FROM account_move m CROSS JOIN LATERAL ( \
                 SELECT CASE WHEN p.state = 'canceled' THEN 2 ELSE 1 END AS kind, \
                        COALESCE(p.name, p.id::text) AS name FROM account_payment p \
                 WHERE p.move_id IN (m.id, m.full_reversal_of_id) \
                    OR p.writeoff_move_id IN (m.id, m.full_reversal_of_id) \
                 UNION ALL SELECT 3, l.payment_ref::text FROM account_bank_statement_line l \
                 WHERE l.move_id = m.id AND l.history_adoption IS NULL) found \
             WHERE m.id = ANY($1::int8[]) ORDER BY m.id LIMIT 1",
            &[&moves],
        )
        .await?;
    let Some(row) = rows.first() else {
        return Ok(());
    };
    let name: String = row.try_get(1).map_err(db)?;
    Err(Error::user(match row.try_get::<_, i32>(0).map_err(db)? {
        1 => format!(
            "This entry books payment {name}. Use Undo Payment on the payment, so that its \
             invoices become due again."
        ),
        2 => format!(
            "This entry belongs to payment {name}, which was undone. Register a new payment \
             instead."
        ),
        _ => format!(
            "This entry books the bank transaction \"{name}\". Use Undo Reconciliation on the \
             bank transaction, so that it can be matched again."
        ),
    }))
}

/// Takes the posted `entry` back for the payment or bank transaction it belongs to: its matches
/// go, and its full reversal is posted on `date` (the first open day when that is locked), which
/// settles what the two leave open. An entry that a release without [`refuse_owned_entries`] let
/// somebody reverse by hand is paired with that reversal and not reversed twice.
pub(crate) async fn take_back(
    tx: &mut Transaction,
    env: &Env,
    entry: i64,
    date: Date,
    reason: &str,
) -> Result<()> {
    let env = post::strip_default_context(env);
    let source = env.records("account.move")?.browse([entry])?;
    source.check_access(tx, Operation::Write).await?;
    source.lock_for_update(tx, true).await?;
    let company = super::id_cell(Some(&source.cell(tx, "company_id").await?), "company_id")?
        .ok_or_else(|| Error::invariant("A posted entry has no company."))?;
    let env = env.with_company(company)?;
    let source = env.records("account.move")?.browse([entry])?;
    tx.flush().await?;
    if let Some(found) = reversals(tx, &[entry]).await?.remove(&entry)
        && found.draft
    {
        return Err(Error::user(format!(
            "The draft entry {} already reverses the journal entry. Cancel that draft first, or \
             the entry would be reversed twice.",
            found.name.unwrap_or_else(|| found.id.to_string())
        )));
    }
    let matched = tx
        .query(
            "SELECT l.id::int8 FROM account_move_line l WHERE l.move_id = $1 \
             AND EXISTS (SELECT 1 FROM account_partial_reconcile p \
                         WHERE p.debit_move_id = l.id OR p.credit_move_id = l.id) ORDER BY l.id",
            &[&entry],
        )
        .await?
        .iter()
        .map(|row| row.try_get(0).map_err(db))
        .collect::<Result<Vec<i64>>>()?;
    let (reversal, _) = crate::asset::undo::standing_reversal(tx, entry).await?;
    if !matched.is_empty() {
        env.records("account.move.line")?
            .browse(matched)?
            .call::<_, ()>(tx, "remove_move_reconcile", ())
            .await?;
    }
    if let Some(reversal) = reversal {
        tx.execute(
            "UPDATE account_move SET full_reversal_of_id = $2 WHERE id = $1",
            &[&reversal, &entry],
        )
        .await?;
        tx.invalidate_model("account.move", Some(&["full_reversal_of_id"]))
            .await?;
        return reconcile_full(tx, &env, entry, reversal).await;
    }
    let reversal = post::reverse_with_method(
        tx,
        &source,
        Some(date),
        None,
        Some(reason),
        post::Reversal::TakeBack,
    )
    .await?;
    let reversal = source.browse([reversal])?;
    reversal
        .write_base(
            tx,
            RawVals::new().set_cell("full_reversal_of_id", Cell::Id(entry)),
        )
        .await?;
    reversal.call::<_, ()>(tx, "_post_generated", ()).await
}

/// Invoked only after the reversal actually posts, in the same transaction.
pub(super) async fn reconcile_full(
    tx: &mut Transaction,
    env: &Env,
    move_id: i64,
    rev_id: i64,
) -> Result<()> {
    let original = env.records("account.move")?.browse([move_id])?;
    original.check_access(tx, Operation::Write).await?;
    original.lock_for_update(tx, true).await?;
    if tx
        .query(
            "SELECT 1 FROM account_move m JOIN account_move r ON r.full_reversal_of_id=m.id
         WHERE m.id=$1 AND r.id=$2 AND m.state='posted' AND m.company_id=r.company_id
           AND m.partner_id IS NOT DISTINCT FROM r.partner_id AND m.currency_id=r.currency_id",
            &[&move_id, &rev_id],
        )
        .await?
        .is_empty()
    {
        return Err(Error::user(
            "The original journal entry no longer matches this full reversal.",
        ));
    }
    // Reconcile open receivable/payable items shared between source and credit note.
    let rows = tx
        .query(
            "SELECT l.id::int8, l.account_id::int8, l.partner_id::int8, l.currency_id::int8 \
                     FROM account_move_line l \
                     JOIN account_account a ON a.id = l.account_id \
                     LEFT JOIN account_open_item o ON o.line_id = l.id \
                     WHERE l.move_id = ANY($1::int8[]) \
                       AND a.reconcile = true \
                       AND l.full_reconcile_id IS NULL \
                       AND (COALESCE(o.amount_residual, l.balance) <> 0 \
                            OR COALESCE(o.amount_residual_currency, l.amount_currency) <> 0) \
                     ORDER BY l.account_id, l.id",
            &[&vec![move_id, rev_id]],
        )
        .await?;
    // The items of a journal entry can name several partners and currencies on one account.
    let mut groups = BTreeMap::<(i64, Option<i64>, i64), Vec<i64>>::new();
    for row in rows {
        let unreadable = |e| Error::db(format!("A reversal item could not be read: {e}"));
        let key = (
            row.try_get(1).map_err(unreadable)?,
            row.try_get(2).map_err(unreadable)?,
            row.try_get(3).map_err(unreadable)?,
        );
        let line = row.try_get(0).map_err(unreadable)?;
        groups.entry(key).or_default().push(line);
    }
    let lines_model = env.records("account.move.line")?;
    for ids in groups.into_values() {
        if ids.len() >= 2 {
            reconcile_lines(tx, &lines_model.browse(ids)?).await?;
        }
    }
    Ok(())
}
