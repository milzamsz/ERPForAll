// SPDX-License-Identifier: MIT OR Apache-2.0
//! The payment service: defaults of a draft, posting (entry built and posted through the posting
//! service), cancel, reset to draft, validation by hand, and the one transition function of a
//! payment's status and flags ([`refresh_payments`]). Each action asks the caller's write right on
//! the payments before any statement reads or locks them, and takes the payment rows `FOR UPDATE`
//! in id order.

use std::collections::BTreeMap;

use erp_sdk::Operation;
use erp_sdk::prelude::*;

use crate::moves::{POSTER_GROUP, post_moves, take_back};

pub(super) fn db(error: impl std::fmt::Display) -> Error {
    Error::db(format!("A payment could not be read: {error}"))
}

fn sorted(records: &Records) -> Vec<i64> {
    let mut ids = records.ids();
    ids.sort_unstable();
    ids.dedup();
    ids
}

/// The currency of a payment on `journal`: the journal's, else its company's.
pub(super) async fn journal_currency(
    tx: &mut Transaction,
    env: &Env,
    journal: i64,
) -> Result<Option<i64>> {
    let journal = env.records("account.journal")?.browse([journal])?;
    let own = journal.cell(tx, "currency_id").await?;
    if let Some(currency) = crate::moves::id_cell(Some(&own), "currency_id")? {
        return Ok(Some(currency));
    }
    let company = journal.cell(tx, "company_id").await?;
    let Some(company) = crate::moves::id_cell(Some(&company), "company_id")? else {
        return Ok(None);
    };
    let currency = env
        .records("res.company")?
        .browse([company])?
        .cell(tx, "currency_id")
        .await?;
    crate::moves::id_cell(Some(&currency), "currency_id")
}

/// The method line of a payment on `journal`: `held` while it is one of the journal's lines of
/// the direction, else the first of them.
pub(super) async fn method_line(
    tx: &mut Transaction,
    env: &Env,
    journal: i64,
    direction: &str,
    held: Option<i64>,
) -> Result<Option<i64>> {
    let lines = env
        .records("account.payment.method.line")?
        .search(
            tx,
            &Domain::and([
                Domain::condition("journal_id", Operator::Eq, journal)?,
                Domain::condition("payment_type", Operator::Eq, direction)?,
            ]),
        )
        .await?
        .ids();
    Ok(held
        .filter(|line| lines.contains(line))
        .or_else(|| lines.first().copied()))
}

/// Fills a new draft's date (today), company (the journal's), currency (the journal's, else the
/// company's) and method line (the journal's first line of the direction).
pub(super) async fn fill_defaults(
    tx: &mut Transaction,
    env: &Env,
    vals: &mut RawVals,
) -> Result<()> {
    let journal = match vals.get("journal_id") {
        Some(Cell::Id(id)) => *id,
        Some(Cell::Int(id)) => i64::from(*id),
        _ => return Ok(()), // the required check names the missing journal
    };
    if !vals.contains("company_id") {
        let company = env
            .records("account.journal")?
            .browse([journal])?
            .cell(tx, "company_id")
            .await?;
        if let Some(company) = crate::moves::id_cell(Some(&company), "company_id")? {
            vals.insert("company_id".into(), Cell::Id(company));
        }
    }
    if !vals.contains("date") {
        let company =
            crate::moves::id_cell(vals.get("company_id"), "company_id")?.ok_or_else(|| {
                Error::validation("A payment needs a company before its date can be set.")
            })?;
        let days = erp_addon_base::company_calendar::business_days(tx, env, &[company]).await?;
        let day = days
            .get(&company)
            .ok_or_else(|| Error::missing(format!("Company {company} is unavailable.")))?;
        vals.insert("date".into(), Cell::Date(day.date));
    }
    if !vals.contains("currency_id")
        && let Some(currency) = journal_currency(tx, env, journal).await?
    {
        vals.insert("currency_id".into(), Cell::Id(currency));
    }
    if !vals.contains("payment_method_line_id") {
        let direction = match vals.get("payment_type") {
            Some(Cell::Str(kind)) => kind.to_string(),
            _ => "inbound".to_owned(),
        };
        if let Some(line) = method_line(tx, env, journal, &direction, None).await? {
            vals.insert("payment_method_line_id".into(), Cell::Id(line));
        }
    }
    Ok(())
}

/// Refuses `what` on the payments of `ids` that have a journal entry, naming the first.
pub(super) async fn refuse_posted(tx: &mut Transaction, ids: &[i64], what: &str) -> Result<()> {
    let rows = tx
        .query(
            "SELECT COALESCE(name, id::text), state = 'canceled' FROM account_payment \
             WHERE id = ANY($1::int8[]) AND move_id IS NOT NULL ORDER BY id LIMIT 1",
            &[&ids],
        )
        .await?;
    if let Some(row) = rows.first() {
        let name: String = row.try_get(0).map_err(db)?;
        return Err(Error::user(if row.try_get(1).map_err(db)? {
            format!(
                "Payment {name} was undone: {what} is not possible any more. Register a new \
                 payment instead."
            )
        } else {
            format!(
                "Payment {name} is confirmed: {what} is not possible any more. Use Undo Payment, \
                 which reverses its journal entry and makes its invoices due again, then register \
                 the right payment."
            )
        }));
    }
    Ok(())
}

/// Refuses a change of `what` on the cancelled or rejected payments of `ids`, naming the first:
/// such a payment is reset to draft before it is changed. The state itself moves only through
/// the payment's actions, so Reset to Draft is not refused here.
pub(super) async fn refuse_ended(tx: &mut Transaction, ids: &[i64], what: &str) -> Result<()> {
    tx.flush().await?;
    let rows = tx
        .query(
            "SELECT COALESCE(name, 'Draft Payment'), state::text FROM account_payment \
             WHERE id = ANY($1::int8[]) AND state IN ('canceled', 'rejected') ORDER BY id LIMIT 1",
            &[&ids],
        )
        .await?;
    if let Some(row) = rows.first() {
        let name: String = row.try_get(0).map_err(db)?;
        let state: String = row.try_get(1).map_err(db)?;
        let state = if state == "canceled" {
            "cancelled"
        } else {
            "rejected"
        };
        return Err(Error::user(format!(
            "Payment {name} is {state}: {what} cannot be changed. Reset it to draft first."
        )));
    }
    Ok(())
}

/// Changing membership must publish a parent tuple version. A concurrent sender at
/// repeatable read will then retry instead of overlooking the new or removed member.
pub(super) async fn require_draft_batches(
    tx: &mut Transaction,
    env: &Env,
    mut ids: Vec<i64>,
) -> Result<()> {
    if ids.is_empty() {
        return Ok(());
    }
    ids.sort_unstable();
    ids.dedup();
    let batches = env
        .records("account.batch.payment")?
        .browse(ids.iter().copied())?;
    batches.check_access(tx, Operation::Write).await?;
    batches.lock_for_update(tx, false).await?;
    let updated = tx.execute(
        "UPDATE account_batch_payment SET write_date=write_date WHERE id=ANY($1) AND state='draft'",
        &[&ids],
    ).await?;
    if updated != ids.len() as u64 {
        return Err(Error::user(
            "Payments can only be added to or removed from a draft batch.",
        ));
    }
    Ok(())
}

/// Refuses changing `batch_payment_id` on cancelled or rejected payments, on payments the bank
/// has carried out, and on members of a batch payment that has already been sent or reconciled.
/// A payment that only settled its invoices still waits for the bank and may join a batch.
pub(super) async fn refuse_batch_change(
    tx: &mut Transaction,
    env: &Env,
    ids: &[i64],
    new_batch: Option<&Cell>,
) -> Result<()> {
    tx.flush().await?;
    let rows = tx
        .query(
            "SELECT COALESCE(p.name, 'Draft Payment'), p.state::text, \
                    b.name::text, b.state::text, b.id::int8, \
                    COALESCE(p.is_matched, false), \
                    EXISTS (SELECT FROM account_bank_batch_item i WHERE i.payment_id = p.id) \
             FROM account_payment p \
             LEFT JOIN account_batch_payment b ON b.id = p.batch_payment_id \
             WHERE p.id = ANY($1::int8[]) \
             ORDER BY p.id",
            &[&ids],
        )
        .await?;
    let mut batch_ids = Vec::new();
    for row in &rows {
        let name: String = row.try_get(0).map_err(db)?;
        let state: String = row.try_get(1).map_err(db)?;
        let label = match state.as_str() {
            "canceled" => Some("cancelled"),
            "rejected" => Some("rejected"),
            "reconciled" if row.try_get(5).map_err(db)? => Some("matched with the bank already"),
            _ => None,
        };
        if let Some(label) = label {
            return Err(Error::user(format!(
                "Payment {name} is {label}: its batch payment cannot be changed."
            )));
        }
        if let Some(id) = row.try_get::<_, Option<i64>>(4).map_err(db)? {
            batch_ids.push(id);
        }
        let existing_batch_name: Option<String> = row.try_get(2).map_err(db)?;
        let existing_batch_state: Option<String> = row.try_get(3).map_err(db)?;
        if matches!(existing_batch_state.as_deref(), Some("sent" | "reconciled")) {
            let bname = existing_batch_name.as_deref().unwrap_or("Batch");
            return Err(Error::user(format!(
                "Payment {name} belongs to finalized batch payment {bname} and cannot be reassigned."
            )));
        }
        if row.try_get(6).map_err(db)? {
            return Err(Error::user(format!(
                "Payment {name} has its own bank transaction. Reconcile that transaction again instead of adding the payment to a batch."
            )));
        }
    }
    if let Some(Cell::Id(target_id)) = new_batch {
        batch_ids.push(*target_id);
    }
    require_draft_batches(tx, env, batch_ids).await
}

/// The memo of the posted payments of `ids` becomes their entries' reference (the entry write
/// keeps its own rights and rules).
pub(super) async fn memo_to_entries(tx: &mut Transaction, env: &Env, ids: &[i64]) -> Result<()> {
    tx.flush().await?;
    let rows = tx
        .query(
            "SELECT move_id::int8, memo::text FROM account_payment \
             WHERE id = ANY($1::int8[]) AND move_id IS NOT NULL ORDER BY id",
            &[&ids],
        )
        .await?;
    for row in &rows {
        let entry: i64 = row.try_get(0).map_err(db)?;
        let memo: Option<String> = row.try_get(1).map_err(db)?;
        let cell = memo.map_or(Cell::Null, |m| Cell::Str(m.into()));
        env.records("account.move")?
            .browse([entry])?
            .write(tx, RawVals::new().set_cell("ref", cell))
            .await?;
    }
    Ok(())
}

/// What posting reads of one payment, after its lock.
struct Draft {
    id: i64,
    date: Date,
    journal: i64,
    company: i64,
    root_transfer: Option<i64>,
    currency: i64,
    company_currency: i64,
    amount: Decimal,
    inbound: bool,
    customer: bool,
    partner: Option<i64>,
    memo: Option<String>,
    line: Option<i64>,
    line_journal: Option<i64>,
    line_type: Option<String>,
    line_name: Option<String>,
    line_account: Option<i64>,
    destination: Option<i64>,
    /// The number of the recipient bank account when it is archived.
    archived_bank: Option<String>,
}

async fn authorize(tx: &mut Transaction, payments: &Records) -> Result<()> {
    let env = payments.env().clone();
    if !env.su() && !tx.has_group(&env, POSTER_GROUP).await? {
        return Err(Error::access(format!(
            "Only accounting users may confirm, cancel or reset payments ({POSTER_GROUP})."
        )));
    }
    payments.check_access(tx, Operation::Write).await
}

/// Locks the payments of `ids` in id order and returns their states.
async fn lock(tx: &mut Transaction, ids: &[i64]) -> Result<Vec<(i64, String, String)>> {
    let rows = tx
        .query(
            "SELECT id::int8, state::text, COALESCE(name, 'Draft Payment') FROM account_payment \
             WHERE id = ANY($1::int8[]) ORDER BY id FOR UPDATE",
            &[&ids],
        )
        .await?;
    if rows.len() != ids.len() {
        return Err(Error::missing("Some of the payments no longer exist."));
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

async fn read_drafts(tx: &mut Transaction, ids: &[i64]) -> Result<Vec<Draft>> {
    let rows = tx
        .query(
            "SELECT p.id::int8, p.date, p.journal_id::int8, \
             p.company_id::int8, root.transfer_account_id::int8, p.currency_id::int8, \
             co.currency_id::int8, COALESCE(p.amount, 0), p.payment_type = 'inbound', \
             p.partner_type = 'customer', COALESCE(pa.commercial_partner_id, pa.id)::int8, \
             p.memo::text, p.payment_method_line_id::int8, ml.journal_id::int8, \
             pm.payment_type::text, ml.name::text, ml.payment_account_id::int8, \
             p.destination_account_id::int8, \
             (CASE WHEN bank.active IS NOT TRUE THEN bank.account_number END)::text \
             FROM account_payment p \
             JOIN account_journal j ON j.id = p.journal_id \
             JOIN res_company co ON co.id = p.company_id \
             JOIN res_company root ON root.id = \
                  COALESCE(NULLIF(split_part(co.parent_path, '/', 1), '')::int8, co.id) \
             LEFT JOIN res_partner pa ON pa.id = p.partner_id \
             LEFT JOIN account_payment_method_line ml ON ml.id = p.payment_method_line_id \
             LEFT JOIN account_payment_method pm ON pm.id = ml.payment_method_id \
             LEFT JOIN res_partner_bank bank ON bank.id = p.partner_bank_id \
             WHERE p.id = ANY($1::int8[]) ORDER BY p.id",
            &[&ids],
        )
        .await?;
    let mut drafts = Vec::with_capacity(rows.len());
    for row in &rows {
        drafts.push(Draft {
            id: row.try_get(0).map_err(db)?,
            date: row.try_get(1).map_err(db)?,
            journal: row.try_get(2).map_err(db)?,
            company: row.try_get(3).map_err(db)?,
            root_transfer: row.try_get(4).map_err(db)?,
            currency: row.try_get(5).map_err(db)?,
            company_currency: row.try_get(6).map_err(db)?,
            amount: row.try_get(7).map_err(db)?,
            inbound: row.try_get(8).map_err(db)?,
            customer: row.try_get(9).map_err(db)?,
            partner: row.try_get(10).map_err(db)?,
            memo: row.try_get(11).map_err(db)?,
            line: row.try_get(12).map_err(db)?,
            line_journal: row.try_get(13).map_err(db)?,
            line_type: row.try_get(14).map_err(db)?,
            line_name: row.try_get(15).map_err(db)?,
            line_account: row.try_get(16).map_err(db)?,
            destination: row.try_get(17).map_err(db)?,
            archived_bank: row.try_get(18).map_err(db)?,
        });
    }
    Ok(drafts)
}

/// Posts the draft payments of `payments` as one unit:
/// each gets an entry in its journal with a liquidity item on the outstanding account (the method
/// line's, else the root company's transfer account) and a counterpart item on the destination
/// account (given, else the company's receivable or payable account), labelled with the method
/// line and the memo; the entries are posted by [`post_moves`] in the journal's payment chain.
/// Payments already posted are left as they are; cancelled and rejected ones are refused, and so
/// is a draft that already has an entry.
///
/// # Errors
///
/// `Access` without [`POSTER_GROUP`] or write access; `UserError` naming the payment for a missing
/// or foreign method line, an archived recipient bank account, a missing outstanding or destination
/// account, a cancelled or rejected payment; the posting refusals.
pub async fn post_payments(tx: &mut Transaction, payments: &Records) -> Result<()> {
    if payments.is_empty() {
        return Ok(());
    }
    authorize(tx, payments).await?;
    let ids = sorted(payments);
    let env = payments.env().clone();
    tx.savepoint(async |tx| {
        tx.flush().await?;
        let states = lock(tx, &ids).await?;
        for (id, state, name) in &states {
            if matches!(state.as_str(), "canceled" | "rejected") {
                // Undo preserves the journal entry. Such a payment can never return to draft.
                refuse_posted(tx, &[*id], "confirming it again").await?;
                return Err(Error::user(format!(
                    "Payment {name} is cancelled or rejected; reset it to draft before confirming it."
                )));
            }
        }
        let todo: Vec<i64> = states
            .iter()
            .filter(|(_, state, _)| state == "draft")
            .map(|(id, _, _)| *id)
            .collect();
        if todo.is_empty() {
            return Ok(());
        }
        // a draft never has an entry: one that has is never booked a second time
        refuse_posted(tx, &todo, "confirming it again").await?;
        let drafts = read_drafts(tx, &todo).await?;
        let mut entries = Vec::with_capacity(drafts.len());
        let mut accounts = Vec::with_capacity(drafts.len());
        for draft in &drafts {
            let (vals, outstanding, destination) = entry_vals(tx, &env, draft).await?;
            entries.push(vals);
            accounts.push((outstanding, destination));
        }
        let created = env.records("account.move")?.create(tx, entries).await?;
        tx.flush().await?;
        let moves = created.ids();
        if moves.len() != drafts.len() {
            return Err(Error::invariant(
                "the payment entries created do not match the payments",
            ));
        }
        let pays: Vec<i64> = drafts.iter().map(|d| d.id).collect();
        tx.execute(
            "UPDATE account_move m SET origin_payment_id = v.payment \
             FROM unnest($1::int8[], $2::int8[]) AS v(id, payment) WHERE m.id = v.id",
            &[&moves, &pays],
        )
        .await?;
        tx.invalidate_model("account.move", Some(&["origin_payment_id"]))
            .await?;
        post_moves(tx, &created).await?;
        tx.flush().await?;
        let outstanding: Vec<i64> = accounts.iter().map(|a| a.0).collect();
        let destination: Vec<i64> = accounts.iter().map(|a| a.1).collect();
        tx.execute(
            "UPDATE account_payment p SET move_id = v.move, name = m.name, state = 'paid', \
             outstanding_account_id = v.outstanding, destination_account_id = v.destination \
             FROM unnest($1::int8[], $2::int8[], $3::int8[], $4::int8[]) \
                  AS v(id, move, outstanding, destination) \
             JOIN account_move m ON m.id = v.move WHERE p.id = v.id",
            &[&pays, &moves, &outstanding, &destination],
        )
        .await?;
        tx.track_external(
            payments,
            "state",
            pays.iter().map(|id| (*id, text("draft"), text("paid"))),
        )?;
        refresh_payments(tx, &moves).await?;
        invalidate(tx).await
    })
    .await
}

fn text(value: &str) -> Cell {
    Cell::Str(value.into())
}

/// The entry of one draft payment, with its outstanding and destination accounts.
async fn entry_vals(tx: &mut Transaction, env: &Env, d: &Draft) -> Result<(RawVals, i64, i64)> {
    // the journal's name as the caller reads it (language and fallback of the ORM)
    let journal = env
        .records("account.journal")?
        .browse([d.journal])?
        .cell(tx, "display_name")
        .await?;
    let journal = match journal {
        Cell::Str(name) => name.to_string(),
        _ => format!("journal {}", d.journal),
    };
    let label = format!("payment of {} on {journal}", d.date);
    let direction = if d.inbound { "inbound" } else { "outbound" };
    if d.line.is_none() {
        return Err(Error::user(format!(
            "The {label} has no payment method: choose one of the journal's {direction} methods."
        )));
    }
    if d.line_journal != Some(d.journal) || d.line_type.as_deref() != Some(direction) {
        return Err(Error::user(format!(
            "The payment method of the {label} is not one of the journal's {direction} methods; \
             choose the method again."
        )));
    }
    if let Some(number) = &d.archived_bank {
        return Err(Error::user(format!(
            "The recipient bank account {number} of the {label} is archived: choose an active one, \
             or leave it empty, before confirming the payment."
        )));
    }
    let Some(outstanding) = d.line_account.or(d.root_transfer) else {
        return Err(Error::user(format!(
            "No outstanding account could be found to make the {label}: set one on the journal's \
             payment method, or a transfer account on the company."
        )));
    };
    let destination = match d.destination {
        Some(account) => account,
        None => {
            let wanted = if d.customer {
                "asset_receivable"
            } else {
                "liability_payable"
            };
            let override_account = if let Some(partner) = d.partner {
                crate::partner_control::load(
                    tx,
                    &env.with_company(d.company)?,
                    &[partner].into_iter().collect(),
                    wanted,
                )
                .await?
                .get(&partner)
                .copied()
            } else {
                None
            };
            match override_account {
                Some(account) => account,
                None => crate::invoice::partner_account(tx, env, d.company, wanted).await?,
            }
        }
    };
    let name = match d.memo.as_deref().filter(|m| !m.is_empty()) {
        Some(memo) => format!("{}: {memo}", d.line_name.as_deref().unwrap_or_default()),
        None => d.line_name.clone().unwrap_or_default(),
    };
    let amount = if d.inbound { d.amount } else { -d.amount };
    let partner = d.partner.map_or(Cell::Null, Cell::Id);
    let item = |account: i64, amount: Decimal| {
        let mut vals = RawVals::new()
            .set_cell("name", Cell::Str(name.as_str().into()))
            .set_cell("account_id", Cell::Id(account))
            .set_cell("partner_id", partner.clone())
            .set_cell("currency_id", Cell::Id(d.currency))
            .set_cell("date_maturity", Cell::Date(d.date))
            .set_cell("amount_currency", Cell::Decimal(amount));
        if d.currency == d.company_currency {
            vals.insert("balance".into(), Cell::Decimal(amount));
        }
        Command::create(vals)
    };
    let vals = RawVals::new()
        .set_cell("move_type", text("entry"))
        .set_cell("journal_id", Cell::Id(d.journal))
        .set_cell("company_id", Cell::Id(d.company))
        .set_cell("currency_id", Cell::Id(d.currency))
        .set_cell("date", Cell::Date(d.date))
        .set_cell("partner_id", partner.clone())
        .set_cell(
            "ref",
            d.memo
                .as_deref()
                .map_or(Cell::Null, |m| Cell::Str(m.into())),
        )
        .set_commands(
            "line_ids",
            vec![item(outstanding, amount), item(destination, -amount)],
        );
    Ok((vals, outstanding, destination))
}

/// Cancels the payments of `payments` (partial): a draft, rejected or cancelled
/// payment becomes cancelled; a confirmed one is refused (its posted entry is undone by
/// a reversal, not by cancelling it). A draft leaves its draft batch first, so the batch neither
/// counts it nor is held up by it.
///
/// # Errors
///
/// As [`post_payments`]; `UserError` for a confirmed payment.
pub async fn cancel_payments(tx: &mut Transaction, payments: &Records) -> Result<()> {
    if payments.is_empty() {
        return Ok(());
    }
    authorize(tx, payments).await?;
    tx.savepoint(async |tx| {
        tx.flush().await?;
        let rows = tx
            .query(
                "SELECT p.id::int8 FROM account_payment p \
                 JOIN account_batch_payment b ON b.id = p.batch_payment_id \
                 WHERE p.id = ANY($1::int8[]) AND p.state = 'draft' AND b.state = 'draft' \
                 ORDER BY p.id",
                &[&payments.ids()],
            )
            .await?;
        let batched: Vec<i64> = rows
            .iter()
            .map(|row| row.try_get(0).map_err(db))
            .collect::<Result<_>>()?;
        if !batched.is_empty() {
            // locks the batch before the payments, as validating the batch does
            payments
                .browse(batched)?
                .write(tx, RawVals::new().set_cell("batch_payment_id", Cell::Null))
                .await?;
        }
        set_states(
            tx,
            payments,
            "canceled",
            &["draft", "rejected", "canceled"],
            "cancelling it",
        )
        .await
    })
    .await
}

/// Returns cancelled or rejected payments of `payments` to draft; a confirmed one is refused
/// (under the default reversal-only policy).
///
/// # Errors
///
/// As [`cancel_payments`].
pub async fn draft_payments(tx: &mut Transaction, payments: &Records) -> Result<()> {
    set_states(
        tx,
        payments,
        "draft",
        &["draft", "rejected", "canceled"],
        "resetting it to draft",
    )
    .await
}

async fn set_states(
    tx: &mut Transaction,
    payments: &Records,
    target: &str,
    from: &[&str],
    what: &str,
) -> Result<()> {
    if payments.is_empty() {
        return Ok(());
    }
    authorize(tx, payments).await?;
    let ids = sorted(payments);
    tx.savepoint(async |tx| {
        tx.flush().await?;
        let states = lock(tx, &ids).await?;
        refuse_posted(tx, &ids, what).await?;
        if let Some((_, state, name)) = states.iter().find(|(_, s, _)| !from.contains(&s.as_str()))
        {
            return Err(Error::user(format!(
                "Payment {name} is {state}: {what} is not possible."
            )));
        }
        let changed: Vec<(i64, String)> = states
            .iter()
            .filter(|(_, s, _)| s != target)
            .map(|(id, s, _)| (*id, s.clone()))
            .collect();
        let changed_ids: Vec<i64> = changed.iter().map(|(id, _)| *id).collect();
        tx.execute(
            "UPDATE account_payment SET state = $2 WHERE id = ANY($1::int8[])",
            &[&changed_ids, &target],
        )
        .await?;
        tx.track_external(
            payments,
            "state",
            changed.iter().map(|(id, s)| (*id, text(s), text(target))),
        )?;
        invalidate(tx).await
    })
    .await
}

/// Undoes the confirmed payments of `payments`: their matches go, so the invoices are due again,
/// their entry and the write-off registered with them are reversed, and they end Cancelled. The
/// reversal is dated today, or on the payment date when that is later.
///
/// # Errors
///
/// As [`post_payments`]; `UserError` naming the payment that is not confirmed, that the bank
/// carried out (its bank transaction is undone first) or whose batch was sent; the lock dates of
/// unmatching and the refusals of posting the reversal.
pub(super) async fn undo_payments(tx: &mut Transaction, payments: &Records) -> Result<()> {
    if payments.is_empty() {
        return Ok(());
    }
    authorize(tx, payments).await?;
    let ids = sorted(payments);
    let env = payments.env().clone();
    tx.savepoint(async |tx| {
        tx.flush().await?;
        // matching locks the entries before it writes their payments
        tx.execute(
            "SELECT m.id FROM account_move m JOIN account_payment p ON p.move_id = m.id \
             WHERE p.id = ANY($1::int8[]) ORDER BY m.id FOR UPDATE OF m",
            &[&ids],
        )
        .await?;
        let states = lock(tx, &ids).await?;
        if let Some((_, state, name)) = states
            .iter()
            .find(|(_, state, _)| !matches!(state.as_str(), "paid" | "reconciled"))
        {
            let state = if state == "canceled" {
                "cancelled"
            } else {
                state
            };
            return Err(Error::user(format!(
                "Payment {name} is {state}: only a confirmed payment can be undone."
            )));
        }
        let rows = tx
            .query(
                "SELECT COALESCE(p.name, p.id::text), p.move_id::int8, p.writeoff_move_id::int8, \
                        p.company_id::int8, p.date, p.id::int8, b.name::text, \
                        COALESCE(b.state, '')::text, \
                        (SELECT l.payment_ref::text FROM account_bank_batch_item i \
                         JOIN account_bank_statement_line l ON l.id = i.statement_line_id \
                         WHERE i.payment_id = p.id), \
                        EXISTS (SELECT 1 FROM account_move_line l JOIN account_partial_reconcile r \
                                ON l.id IN (r.debit_move_id, r.credit_move_id) \
                                WHERE l.move_id = p.move_id \
                                  AND l.account_id = p.outstanding_account_id) \
                 FROM account_payment p \
                 LEFT JOIN account_batch_payment b ON b.id = p.batch_payment_id \
                 WHERE p.id = ANY($1::int8[]) ORDER BY p.id",
                &[&ids],
            )
            .await?;
        let mut entries = Vec::with_capacity(rows.len());
        let mut batched = Vec::new();
        for row in &rows {
            let name: String = row.try_get(0).map_err(db)?;
            if let Some(transaction) = row.try_get::<_, Option<String>>(8).map_err(db)? {
                return Err(Error::user(format!(
                    "Payment {name} is matched with the bank transaction \"{transaction}\". Use \
                     Undo Reconciliation on that bank transaction first."
                )));
            }
            if row.try_get(9).map_err(db)? {
                return Err(Error::user(format!(
                    "The outstanding item of payment {name} is matched with other journal items. \
                     Unreconcile it in Journal Items first."
                )));
            }
            match row.try_get::<_, String>(7).map_err(db)?.as_str() {
                "sent" => {
                    let batch: String = row.try_get(6).map_err(db)?;
                    return Err(Error::user(format!(
                        "Payment {name} is part of batch payment {batch}, which was sent. Use \
                         Reset to Draft on the batch first."
                    )));
                }
                "draft" => batched.push(row.try_get::<_, i64>(5).map_err(db)?),
                _ => {}
            }
            let entry: i64 = row
                .try_get::<_, Option<i64>>(1)
                .map_err(db)?
                .ok_or_else(|| Error::invariant("a confirmed payment has no journal entry"))?;
            let company: i64 = row.try_get(3).map_err(db)?;
            let date: Date = row.try_get(4).map_err(db)?;
            let date =
                date.max(erp_addon_base::company_calendar::business_date(tx, company).await?);
            entries.push((entry, date));
            if let Some(writeoff) = row.try_get(2).map_err(db)? {
                entries.push((writeoff, date));
            }
        }
        // Detach through the same guarded write as cancellation. The ORM needs
        // the old batch relation to recompute its stored amount and count.
        if !batched.is_empty() {
            payments
                .browse(batched)?
                .write(tx, RawVals::new().set_cell("batch_payment_id", Cell::Null))
                .await?;
            tx.flush().await?;
        }
        // ended first: what the matches settle no longer moves the payment's status
        tx.execute(
            "UPDATE account_payment SET state = 'canceled', is_reconciled = false, \
             is_matched = false, write_uid = $2, write_date = now() AT TIME ZONE 'UTC' \
             WHERE id = ANY($1::int8[])",
            &[&ids, &env.uid()],
        )
        .await?;
        tx.track_external(
            payments,
            "state",
            states
                .iter()
                .map(|(id, state, _)| (*id, text(state), text("canceled"))),
        )?;
        invalidate(tx).await?;
        for (entry, date) in entries {
            take_back(tx, &env, entry, date, "payment undone").await?;
        }
        Ok(())
    })
    .await
}

/// Marks the paid payments of `payments` as reconciled by hand: refused
/// when the outstanding account is a bank or cash account, or the payment is not paid.
///
/// # Errors
///
/// As [`post_payments`]; `UserError` naming the payment.
pub(super) async fn validate_payments(tx: &mut Transaction, payments: &Records) -> Result<()> {
    if payments.is_empty() {
        return Ok(());
    }
    authorize(tx, payments).await?;
    let ids = sorted(payments);
    tx.savepoint(async |tx| {
        tx.flush().await?;
        lock(tx, &ids).await?;
        let rows = tx
            .query(
                "SELECT p.id::int8, COALESCE(p.name, 'Draft Payment'), p.state::text, \
                 COALESCE(a.account_type = 'asset_cash', false) \
                 FROM account_payment p LEFT JOIN account_account a ON a.id = p.outstanding_account_id \
                 WHERE p.id = ANY($1::int8[]) ORDER BY p.id",
                &[&ids],
            )
            .await?;
        for row in &rows {
            let name: String = row.try_get(1).map_err(db)?;
            let state: String = row.try_get(2).map_err(db)?;
            let cash: bool = row.try_get(3).map_err(db)?;
            if cash {
                return Err(Error::user(format!(
                    "Payment {name} books to a bank or cash account; such payments cannot be \
                     marked as reconciled."
                )));
            }
            if state != "paid" {
                return Err(Error::user(format!(
                    "Payment {name} must be paid to be marked as reconciled; it is {state}."
                )));
            }
        }
        tx.execute(
            "UPDATE account_payment SET state = 'reconciled' WHERE id = ANY($1::int8[])",
            &[&ids],
        )
        .await?;
        tx.track_external(
            payments,
            "state",
            ids.iter().map(|id| (*id, text("paid"), text("reconciled"))),
        )?;
        invalidate(tx).await
    })
    .await
}

/// The one transition function of the status and flags of the confirmed payments whose entries
/// are among `moves` or matched with their items (reference
/// `_compute_state`, `_compute_reconciliation_status`, observed): `is_matched` when the liquidity
/// item is settled or books on the journal's own account; `is_reconciled` when the counterpart
/// items on reconcilable accounts are settled; Reconciled when the liquidity item is settled, or
/// when the outstanding account is not a bank or cash account and every invoice (or every bill)
/// the payment is matched with is paid; else Paid. A zero payment has both flags. Runs in the unit
/// that matched, unmatched or posted, after the invoices' status.
///
/// # Errors
///
/// Database errors.
pub async fn refresh_payments(tx: &mut Transaction, moves: &[i64]) -> Result<()> {
    refresh_status(tx, moves, true).await
}

/// Initialize just the imported payments from current residuals and matches, without emitting
/// settlement events or changing any other payment in the same reconciliation graph.
pub(super) async fn refresh_adopted(tx: &mut Transaction, moves: &[i64]) -> Result<()> {
    refresh_status(tx, moves, false).await
}

async fn refresh_status(tx: &mut Transaction, moves: &[i64], track: bool) -> Result<()> {
    // per line: the residual in the payment currency when it is foreign, else the company's
    let rows = tx
        .query(
            "WITH touched AS ( \
                 SELECT unnest($1::int8[]) AS move_id \
                 UNION SELECT cl.move_id FROM account_partial_reconcile pr \
                 JOIN account_move_line src ON src.id IN (pr.debit_move_id, pr.credit_move_id) \
                 JOIN account_move_line cl ON cl.id IN (pr.debit_move_id, pr.credit_move_id) \
                 WHERE $2::bool AND src.move_id = ANY($1::int8[])), \
             pay AS ( \
                 SELECT p.id, p.move_id, p.state, p.amount, p.outstanding_account_id, \
                        p.destination_account_id, j.default_account_id, \
                        p.currency_id <> co.currency_id AS foreign_currency, \
                        COALESCE(oa.account_type = 'asset_cash', false) AS cash \
                 FROM account_payment p JOIN touched t ON t.move_id = p.move_id \
                 JOIN account_journal j ON j.id = p.journal_id \
                 JOIN res_company co ON co.id = p.company_id \
                 LEFT JOIN account_account oa ON oa.id = p.outstanding_account_id \
                 WHERE p.state IN ('paid', 'reconciled')) \
             SELECT pay.id::int8, pay.state::text, COALESCE(pay.amount, 0) = 0, \
                    pay.default_account_id IS NOT NULL \
                        AND pay.default_account_id = pay.outstanding_account_id, pay.cash, \
                    COALESCE(SUM(r.residual) FILTER (WHERE l.account_id = pay.outstanding_account_id), 0), \
                    COALESCE(SUM(r.residual) FILTER (WHERE l.account_id = pay.destination_account_id \
                                                     AND a.reconcile), 0) \
             FROM pay JOIN account_move_line l ON l.move_id = pay.move_id \
             JOIN account_account a ON a.id = l.account_id \
             LEFT JOIN account_open_item o ON o.line_id = l.id \
             CROSS JOIN LATERAL (SELECT CASE \
                 WHEN o.line_id IS NOT NULL THEN \
                      CASE WHEN pay.foreign_currency THEN o.amount_residual_currency ELSE o.amount_residual END \
                 WHEN l.full_reconcile_id IS NOT NULL THEN 0 \
                 WHEN pay.foreign_currency THEN l.amount_currency ELSE l.balance END AS residual) r \
             GROUP BY pay.id, pay.state, pay.amount, pay.default_account_id, \
                      pay.outstanding_account_id, pay.cash \
             ORDER BY pay.id",
            &[&moves, &track],
        )
        .await?;
    if rows.is_empty() {
        return Ok(());
    }
    let ids: Vec<i64> = rows
        .iter()
        .map(|r| r.try_get::<_, i64>(0).map_err(db))
        .collect::<Result<_>>()?;
    let documents = matched_documents(tx, &ids).await?;
    let mut states = Vec::with_capacity(rows.len());
    let mut reconciled = Vec::with_capacity(rows.len());
    let mut matched = Vec::with_capacity(rows.len());
    let mut changes = Vec::new();
    for row in &rows {
        let id: i64 = row.try_get(0).map_err(db)?;
        let before: String = row.try_get(1).map_err(db)?;
        let zero: bool = row.try_get(2).map_err(db)?;
        let on_journal_account: bool = row.try_get(3).map_err(db)?;
        let cash: bool = row.try_get(4).map_err(db)?;
        let liquidity: Decimal = row.try_get(5).map_err(db)?;
        let counterpart: Decimal = row.try_get(6).map_err(db)?;
        let docs = documents.get(&id);
        let state = payment_state(liquidity.is_zero(), cash, docs);
        reconciled.push(zero || counterpart.is_zero());
        matched.push(zero || on_journal_account || liquidity.is_zero());
        if before != state {
            changes.push((id, before, state));
        }
        states.push(state.to_owned());
    }
    tx.execute(
        "UPDATE account_payment p SET state = v.state, is_reconciled = v.reconciled, \
         is_matched = v.matched \
         FROM unnest($1::int8[], $2::text[], $3::bool[], $4::bool[]) \
              AS v(id, state, reconciled, matched) WHERE p.id = v.id",
        &[&ids, &states, &reconciled, &matched],
    )
    .await?;
    if track && !changes.is_empty() {
        let records = tx
            .env()
            .records("account.payment")?
            .browse(ids.iter().copied())?;
        tx.track_external(
            &records,
            "state",
            changes
                .iter()
                .map(|(id, before, after)| (*id, text(before), text(after))),
        )?;
    }
    invalidate(tx).await
}

/// Whether the invoices, and the bills, a payment is matched with are all paid.
#[derive(Debug, Default, Clone, Copy)]
struct Documents {
    invoices: (usize, usize),
    bills: (usize, usize),
}

fn payment_state(liquidity_settled: bool, cash: bool, docs: Option<&Documents>) -> &'static str {
    if liquidity_settled {
        return "reconciled";
    }
    let all_paid = |(count, paid): (usize, usize)| count > 0 && count == paid;
    match docs {
        Some(d) if !cash && (all_paid(d.invoices) || all_paid(d.bills)) => "reconciled",
        _ => "paid",
    }
}

/// The invoices and bills matched with the items of each payment of `ids` (reference
/// `_compute_stat_buttons_from_reconciliation`, observed: the counterpart items on receivable
/// and payable accounts, matched with items of sale or purchase documents).
async fn matched_documents(tx: &mut Transaction, ids: &[i64]) -> Result<BTreeMap<i64, Documents>> {
    let rows = tx
        .query(
            "SELECT DISTINCT p.id::int8, inv.id::int8, inv.move_type::text, \
                    inv.payment_state = 'paid' \
             FROM account_payment p \
             JOIN account_move_line src ON src.move_id = p.move_id \
             JOIN account_account a ON a.id = src.account_id \
                  AND a.account_type IN ('asset_receivable', 'liability_payable') \
             JOIN account_partial_reconcile pr ON src.id IN (pr.debit_move_id, pr.credit_move_id) \
             JOIN account_move_line cl ON cl.id = CASE WHEN src.id = pr.debit_move_id \
                  THEN pr.credit_move_id ELSE pr.debit_move_id END \
             JOIN account_move inv ON inv.id = cl.move_id \
             WHERE p.id = ANY($1::int8[]) \
               AND inv.move_type IN ('out_invoice', 'out_refund', 'in_invoice', 'in_refund', 'out_receipt', 'in_receipt')",
            &[&ids],
        )
        .await?;
    let mut found: BTreeMap<i64, Documents> = BTreeMap::new();
    for row in &rows {
        let payment: i64 = row.try_get(0).map_err(db)?;
        let kind: String = row.try_get(2).map_err(db)?;
        let paid: bool = row.try_get(3).map_err(db)?;
        let docs = found.entry(payment).or_default();
        let slot = if kind.starts_with("out_") {
            &mut docs.invoices
        } else {
            &mut docs.bills
        };
        slot.0 += 1;
        slot.1 += usize::from(paid);
    }
    Ok(found)
}

async fn invalidate(tx: &mut Transaction) -> Result<()> {
    tx.invalidate_model(
        "account.payment",
        Some(&[
            "state",
            "name",
            "move_id",
            "is_reconciled",
            "is_matched",
            "outstanding_account_id",
            "destination_account_id",
            "display_name",
        ]),
    )
    .await
}

#[cfg(test)]
#[path = "tests/service.rs"]
mod tests;
