// SPDX-License-Identifier: MIT OR Apache-2.0
//! The posting service (`action_post`) calls [`check_postable`] and
//! [`before_post`]; both do nothing for entries that are not invoices.

use std::collections::{BTreeMap, BTreeSet};

use erp_sdk::prelude::*;

use super::{is_invoice, is_sale};
use crate::moves::id_cell;

/// The cell of row `i` of a column read for a set of entries; a column shorter than the set is a
/// broken read, never an empty value.
fn nth<'a>(cells: &'a [Cell], i: usize, column: &str) -> Result<&'a Cell> {
    cells
        .get(i)
        .ok_or_else(|| Error::invariant(format!("the {column} column is short")))
}

fn text(cell: &Cell, field: &str) -> Result<Option<Arc<str>>> {
    match cell {
        Cell::Null | Cell::Bool(false) => Ok(None),
        Cell::Str(text) => Ok(Some(text.clone())),
        other => Err(Error::invariant(format!(
            "{field} holds {other:?} instead of a text"
        ))),
    }
}

/// True when the cell holds a date, false when it is empty.
fn dated(cell: &Cell, field: &str) -> Result<bool> {
    match cell {
        Cell::Null | Cell::Bool(false) => Ok(false),
        Cell::Date(_) => Ok(true),
        other => Err(Error::invariant(format!(
            "{field} holds {other:?} instead of a date"
        ))),
    }
}

/// A stored total; an invoice whose totals were never computed has none, which counts as zero.
fn decimal(cell: &Cell) -> Result<Decimal> {
    match cell {
        Cell::Null | Cell::Bool(false) => Ok(Decimal::ZERO),
        Cell::Decimal(value) => Ok(*value),
        other => Err(Error::invariant(format!(
            "an invoice total holds {other:?} instead of an amount"
        ))),
    }
}

/// Refuses the invoices among `moves` that cannot be confirmed, with one message per problem in
/// one error: no customer or vendor, no product line (partial:
/// invoices only), a negative total, a vendor document without its bill date and a vendor's invoice
/// number that another bill carries already. Entries that are not invoices pass.
///
/// # Errors
///
/// A user error listing every refused invoice and why.
pub async fn check_postable(tx: &mut Transaction, env: &Env, moves: &[i64]) -> Result<()> {
    validate_invoices(tx, env, moves).await.map(|_| ())
}

/// Persist the exact caller-visible payment instructions validated in the same posting transaction.
pub(crate) async fn check_and_snapshot(tx: &mut Transaction, env: &Env, ids: &[i64]) -> Result<()> {
    let snapshots = validate_invoices(tx, env, ids).await?;
    let instructions: Vec<Option<String>> =
        ids.iter().map(|id| snapshots.get(id).cloned()).collect();
    tx.execute(
        "UPDATE account_move m SET issued_bank_instructions = s.instructions
        FROM unnest($1::int8[], $2::text[]) AS s(id, instructions)
        WHERE m.id = s.id AND m.issued_bank_instructions IS DISTINCT FROM s.instructions",
        &[&ids, &instructions],
    )
    .await?;
    env.records("account.move")?
        .browse(ids.iter().copied())?
        .modified_external(tx, &["issued_bank_instructions"])
        .await
}

async fn validate_invoices(
    tx: &mut Transaction,
    env: &Env,
    moves: &[i64],
) -> Result<BTreeMap<i64, String>> {
    if moves.is_empty() {
        return Ok(BTreeMap::new());
    }
    let records = env.records("account.move")?.browse(moves.iter().copied())?;
    let types = records.cells(tx, "move_type").await?;
    let ids = records.ids();
    // the move type of each entry that is an invoice, by position
    let mut kinds: Vec<Option<Arc<str>>> = Vec::with_capacity(ids.len());
    for i in 0..ids.len() {
        kinds.push(text(nth(&types, i, "move_type")?, "move_type")?.filter(|t| is_invoice(t)));
    }
    let invoices: Vec<i64> = ids
        .iter()
        .zip(&kinds)
        .filter(|(_, kind)| kind.is_some())
        .map(|(id, _)| *id)
        .collect();
    if invoices.is_empty() {
        return Ok(BTreeMap::new());
    }
    let partners = records.cells(tx, "partner_id").await?;
    let totals = records.cells(tx, "amount_total").await?;
    let dates = records.cells(tx, "invoice_date").await?;
    let banks = records.cells(tx, "partner_bank_id").await?;
    let with_lines: BTreeSet<i64> = {
        let lines = env
            .records("account.move.line")?
            .search(
                tx,
                &Domain::and([
                    Domain::condition("move_id", Operator::In, invoices.clone())?,
                    Domain::condition("display_type", Operator::Eq, "product")?,
                ]),
            )
            .await?;
        let mut owners = BTreeSet::new();
        for cell in lines.cells(tx, "move_id").await? {
            if let Some(id) = id_cell(Some(&cell), "move_id")? {
                owners.insert(id);
            }
        }
        owners
    };
    let companies = records.cells(tx, "company_id").await?;
    let mut groups = BTreeMap::<(i64, bool, Option<i64>), Vec<(i64, i64)>>::new();
    for (i, id) in ids.iter().enumerate() {
        let Some(kind) = kinds[i].as_deref() else {
            continue;
        };
        let Some(bank) = id_cell(Some(nth(&banks, i, "partner_bank_id")?), "partner_bank_id")?
        else {
            continue;
        };
        let company = id_cell(Some(nth(&companies, i, "company_id")?), "company_id")?
            .ok_or_else(|| Error::invariant("an invoice has no company"))?;
        let inbound = super::bank::side(kind) == Some(super::bank::Side::Inbound);
        let partner = if inbound {
            None
        } else {
            id_cell(Some(nth(&partners, i, "partner_id")?), "partner_id")?
        };
        groups
            .entry((company, inbound, partner))
            .or_default()
            .push((*id, bank));
    }
    let mut eligible = BTreeSet::new();
    for ((company, inbound, partner), group) in groups {
        let kind = if inbound { "out_invoice" } else { "in_invoice" };
        if let Some(holder) = super::bank::bank_partner(tx, env, company, kind, partner).await? {
            let wanted: Vec<i64> = group.iter().map(|(_, bank)| *bank).collect();
            let banks: BTreeSet<_> = env
                .records("res.partner.bank")?
                .search(
                    tx,
                    &Domain::and([
                        super::bank::fitting(holder, company)?,
                        Domain::condition("active", Operator::Eq, true)?,
                        Domain::condition("id", Operator::In, wanted)?,
                    ]),
                )
                .await?
                .ids()
                .into_iter()
                .collect();
            eligible.extend(
                group
                    .into_iter()
                    .filter(|(_, bank)| banks.contains(bank))
                    .map(|(id, _)| id),
            );
        }
    }
    let mut bank_instructions = BTreeMap::<i64, String>::new();
    let mut snapshots = BTreeMap::new();
    let mut problems = repeated_vendor_numbers(tx, &invoices).await?;
    for (i, id) in ids.iter().enumerate() {
        let Some(kind) = kinds.get(i).and_then(Option::as_ref) else {
            continue;
        };
        let sale = is_sale(kind);
        let what = if sale { "Invoice" } else { "Bill" };
        if id_cell(Some(nth(&partners, i, "partner_id")?), "partner_id")?.is_none() {
            let who = if sale { "customer" } else { "vendor" };
            problems.push(format!("{what} {id}: choose the {who} before confirming."));
        }
        if !with_lines.contains(id) {
            problems.push(format!(
                "{what} {id}: add at least one product line before confirming."
            ));
        }
        let total = decimal(nth(&totals, i, "amount_total")?)?;
        if total < Decimal::ZERO {
            problems.push(if super::is_refund(kind) {
                format!(
                    "Credit note {id}: the credited lines are worth less than the deductions on it. Lower or delete the deduction lines, such as Advance applied."
                )
            } else {
                format!("{what} {id}: the total is negative; record a credit note instead.")
            });
        } else if !sale && total.is_zero() && with_lines.contains(id) {
            let covered: bool = records
                .browse([*id])?
                .call(tx, "_advance_covers_bill", ())
                .await?;
            if !covered {
                problems.push(format!(
                    "{what} {id}: the total is zero; enter a non-zero quantity and price before confirming."
                ));
            }
        }
        if !sale && !dated(nth(&dates, i, "invoice_date")?, "invoice_date")? {
            problems.push(format!(
                "{what} {id}: enter the bill date before confirming."
            ));
        }
        if let Some(bank) = id_cell(Some(nth(&banks, i, "partner_bank_id")?), "partner_bank_id")? {
            if !eligible.contains(id) {
                problems.push(format!("{what} {id}: the recipient bank account is archived or unavailable for this document; choose an active account before confirming."));
            } else if matches!(kind.as_ref(), "out_invoice" | "out_receipt") {
                let instructions = match bank_instructions.entry(bank) {
                    std::collections::btree_map::Entry::Occupied(entry) => entry.into_mut(),
                    std::collections::btree_map::Entry::Vacant(entry) => {
                        entry.insert(payment_instructions(tx, env, bank).await?)
                    }
                };
                snapshots.insert(*id, instructions.clone());
            }
        }
    }
    if problems.is_empty() {
        Ok(snapshots)
    } else {
        Err(Error::user(problems.join("\n")))
    }
}

/// One message for each of `bills` whose vendor's invoice number is on another posted bill of the
/// same company and commercial vendor, or on an earlier one of `bills`; case and blanks do not
/// count. A cancelled bill, and one that is credited in full, may be entered again. The reversal
/// of a credit note and an imported original carry no number that somebody entered.
///
/// Two postings of one vendor cannot miss each other: both update the vendor's rank, so the second
/// starts over with the first one in sight.
async fn repeated_vendor_numbers(tx: &mut Transaction, bills: &[i64]) -> Result<Vec<String>> {
    tx.flush().await?;
    let rows = tx
        .query(
            r"SELECT n.id::int8, btrim(n.ref), COALESCE(o.name, 'bill ' || o.id)
              FROM account_move n
              JOIN res_partner vendor ON vendor.id = n.partner_id
              CROSS JOIN LATERAL (
                  SELECT o.id, o.name
                  FROM account_move o JOIN res_partner p ON p.id = o.partner_id
                  WHERE o.company_id = n.company_id AND o.id <> n.id
                    AND o.move_type IN ('in_invoice', 'in_receipt') AND o.ref IS NOT NULL
                    AND lower(regexp_replace(o.ref, '\s', '', 'g'))
                        = lower(regexp_replace(n.ref, '\s', '', 'g'))
                    AND COALESCE(p.commercial_partner_id, p.id)
                        = COALESCE(vendor.commercial_partner_id, vendor.id)
                    AND (o.state = 'posted' AND o.payment_state IS DISTINCT FROM 'reversed'
                         AND NOT EXISTS (SELECT 1 FROM account_move r
                                         WHERE r.full_reversal_of_id = o.id AND r.state = 'posted')
                         OR o.state = 'draft' AND o.id < n.id AND o.id = ANY($1::int8[]))
                  ORDER BY o.id LIMIT 1) o
              WHERE n.id = ANY($1::int8[]) AND n.move_type IN ('in_invoice', 'in_receipt')
                AND n.ref ~ '\S' AND n.reversal_control_account_id IS NULL
                AND n.issued_installments IS NULL
              ORDER BY n.id",
            &[&bills],
        )
        .await?;
    rows.iter()
        .map(|row| {
            let read = |e| Error::db(format!("A repeated vendor number could not be read: {e}"));
            let id: i64 = row.try_get(0).map_err(read)?;
            let number: String = row.try_get(1).map_err(read)?;
            let other: String = row.try_get(2).map_err(read)?;
            Ok(format!(
                "Bill {id}: the vendor's invoice number {number} is already on {other}. Correct the number, or leave this bill out if it is the same invoice. To enter the invoice again, first credit {other} in full. If the vendor billed several orders on one invoice, add the order to the number."
            ))
        })
        .collect()
}

/// Refuses a vendor's invoice number that was added to a posted bill and is on another one.
pub(crate) async fn refuse_repeated_numbers(tx: &mut Transaction, moves: &Records) -> Result<()> {
    let states = moves.cells(tx, "state").await?;
    let posted: Vec<i64> = moves
        .ids()
        .into_iter()
        .zip(states)
        .filter(|(_, state)| matches!(state, Cell::Str(state) if state.as_ref() == "posted"))
        .map(|(id, _)| id)
        .collect();
    if posted.is_empty() {
        return Ok(());
    }
    let problems = repeated_vendor_numbers(tx, &posted).await?;
    if problems.is_empty() {
        Ok(())
    } else {
        Err(Error::user(problems.join("\n")))
    }
}

/// Use the same field and record permissions as the draft invoice report.
async fn payment_instructions(tx: &mut Transaction, env: &Env, bank: i64) -> Result<String> {
    let bank = env.records("res.partner.bank")?.browse([bank])?;
    let number = text(&bank.cell(tx, "account_number").await?, "account_number")?
        .ok_or_else(|| Error::invariant("a recipient bank account has no number"))?;
    let mut instructions = number.to_string();
    if let Some(name) = text(&bank.cell(tx, "bank_name").await?, "bank_name")? {
        instructions.push_str(&format!(" - {name}"));
    }
    if let Some(bic) = text(&bank.cell(tx, "bank_bic").await?, "bank_bic")? {
        instructions.push_str(&format!(" (BIC {bic})"));
    }
    let holder = match text(&bank.cell(tx, "holder_name").await?, "holder_name")? {
        Some(name) if !name.is_empty() => Some(name),
        _ => {
            let owner = id_cell(Some(&bank.cell(tx, "partner_id").await?), "partner_id")?
                .ok_or_else(|| Error::invariant("a bank account has no holder"))?;
            text(
                &env.records("res.partner")?
                    .browse([owner])?
                    .cell(tx, "name")
                    .await?,
                "name",
            )?
        }
    };
    if let Some(name) = holder {
        instructions.push_str(&format!(" · Account holder: {name}"));
    }
    Ok(instructions)
}

/// Gives the customer documents among `moves` that have no invoice date today's date in the
/// user's timezone (partial: the rate refresh comes with the currency slice);
/// the write runs the invoice line sync, so the accounting and due dates follow. Vendor documents
/// keep the date their vendor printed: [`check_postable`] asks for it.
///
/// # Errors
///
/// The errors of the write.
pub async fn before_post(tx: &mut Transaction, env: &Env, moves: &[i64]) -> Result<()> {
    if moves.is_empty() {
        return Ok(());
    }
    let records = env.records("account.move")?.browse(moves.iter().copied())?;
    let types = records.cells(tx, "move_type").await?;
    let dates = records.cells(tx, "invoice_date").await?;
    let mut undated = Vec::new();
    for (i, id) in records.ids().into_iter().enumerate() {
        let sale = text(nth(&types, i, "move_type")?, "move_type")?.is_some_and(|k| is_sale(&k));
        if sale && !dated(nth(&dates, i, "invoice_date")?, "invoice_date")? {
            undated.push(id);
        }
    }
    if undated.is_empty() {
        return Ok(());
    }
    let undated = records.browse(undated)?;
    let companies = undated.cells(tx, "company_id").await?;
    let mut groups = std::collections::BTreeMap::<i64, Vec<i64>>::new();
    for (id, company) in undated.ids().into_iter().zip(companies) {
        let company = crate::moves::id_cell(Some(&company), "company_id")?.ok_or_else(|| {
            Error::validation("An invoice needs a company before its date can be set.")
        })?;
        groups.entry(company).or_default().push(id);
    }
    let days = erp_addon_base::company_calendar::business_days(
        tx,
        env,
        &groups.keys().copied().collect::<Vec<_>>(),
    )
    .await?;
    for (company, ids) in groups {
        let day = days
            .get(&company)
            .ok_or_else(|| Error::missing(format!("Company {company} is unavailable.")))?;
        records
            .browse(ids)?
            .write(
                tx,
                RawVals::new().set_cell("invoice_date", Cell::Date(day.date)),
            )
            .await?;
    }
    Ok(())
}
