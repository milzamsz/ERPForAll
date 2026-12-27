// SPDX-License-Identifier: MIT OR Apache-2.0
//! The exchange difference of a match: two items settle the same foreign amount but were booked at
//! different rates, so one of them keeps an amount in the company currency that nobody owes. One
//! posted entry per match, in the exchange journal of the item's company, moves that amount to the
//! exchange gain or loss account. The entry is matched with the item that keeps the amount and
//! linked on the match, so that undoing the match reverses it.

use super::{BTreeMap, BTreeSet, Item, Pair, db, display_names};
use crate::moves::post::{reverse_move_with_options, strip_default_context};
use erp_sdk::Command;
use erp_sdk::prelude::*;

/// The posted exchange entry of one match.
pub(super) struct Booked {
    /// The index of the match in the pairs.
    pub pair: usize,
    pub entry: i64,
    /// The match of the entry with the item that keeps the difference.
    pub closing: Pair,
}

/// A pair whose items differ in the company currency.
struct Difference<'a> {
    pair: usize,
    /// Positive: a loss, open on the debit item.
    amount: Decimal,
    keeper: &'a Item,
    other: &'a Item,
}

/// Where a company books its exchange differences.
struct Settings {
    journal: Option<i64>,
    gain: Option<i64>,
    loss: Option<i64>,
}

/// Posts the exchange difference of every pair that has one. An entry is dated on the later of the
/// two items, in the first open month when that day is locked.
///
/// # Errors
///
/// `UserError` naming the exchange journal or account that a company lacks, before anything is
/// posted; the posting refusals.
pub(super) async fn book(
    tx: &mut Transaction,
    env: &Env,
    pairs: &[Pair],
    items: &BTreeMap<i64, Item>,
) -> Result<Vec<Booked>> {
    let mut by_company: BTreeMap<i64, Vec<Difference<'_>>> = BTreeMap::new();
    for (index, pair) in pairs.iter().enumerate() {
        if pair.exchange.is_zero() {
            continue;
        }
        let (Some(debit), Some(credit)) = (items.get(&pair.debit), items.get(&pair.credit)) else {
            return Err(Error::invariant("A match names an item that was not read."));
        };
        let (keeper, other) = if pair.exchange > Decimal::ZERO {
            (debit, credit)
        } else {
            (credit, debit)
        };
        by_company
            .entry(keeper.company)
            .or_default()
            .push(Difference {
                pair: index,
                amount: pair.exchange,
                keeper,
                other,
            });
    }
    if by_company.is_empty() {
        return Ok(Vec::new());
    }
    let settings = settings(tx, by_company.keys().copied().collect()).await?;
    let mut entries = Vec::with_capacity(by_company.len());
    for (&company, differences) in &by_company {
        let chosen = settings
            .get(&company)
            .ok_or_else(|| Error::missing("The company of a journal item no longer exists."))?;
        let mut lacks = BTreeSet::new();
        let mut vals = Vec::with_capacity(differences.len());
        for difference in differences {
            let (result, setting) = if difference.amount > Decimal::ZERO {
                (chosen.loss, "Exchange loss account")
            } else {
                (chosen.gain, "Exchange gain account")
            };
            if chosen.journal.is_none() {
                lacks.insert("Exchange difference journal");
            }
            match (chosen.journal, result) {
                (Some(journal), Some(result)) => vals.push(entry(difference, journal, result)),
                (_, None) => {
                    lacks.insert(setting);
                }
                (None, Some(_)) => {}
            }
        }
        if !lacks.is_empty() {
            let name = display_names(tx, env, "res.company", &[company])
                .await?
                .remove(&company)
                .unwrap_or_default();
            return Err(Error::user(format!(
                "These items were booked at different exchange rates, so matching them posts the \
                 difference. First set {} of {name} under Settings > Accounting > Company \
                 accounting.",
                lacks.into_iter().collect::<Vec<_>>().join(" and ")
            )));
        }
        entries.push((company, vals));
    }
    let clean = strip_default_context(env);
    let mut booked = Vec::new();
    for ((company, vals), differences) in entries.into_iter().zip(by_company.values()) {
        let moves = clean
            .with_company(company)?
            .records("account.move")?
            .create(tx, vals)
            .await?;
        moves.call::<_, ()>(tx, "_post_generated", ()).await?;
        for (difference, id) in differences.iter().zip(moves.ids()) {
            let control = tx
                .query(
                    "SELECT id::int8 FROM account_move_line \
                     WHERE move_id = $1 AND account_id = $2 AND balance = $3",
                    &[&id, &difference.keeper.account, &-difference.amount],
                )
                .await?;
            let [row] = control.as_slice() else {
                return Err(Error::invariant(
                    "An exchange entry has exactly one item on the account of its match.",
                ));
            };
            booked.push(Booked {
                pair: difference.pair,
                entry: id,
                closing: closing(difference, row.try_get(0).map_err(db)?),
            });
        }
    }
    Ok(booked)
}

/// The match of the exchange item `control` with the item that keeps the difference.
fn closing(difference: &Difference<'_>, control: i64) -> Pair {
    let keeper = difference.keeper;
    let amount = difference.amount.abs();
    // a foreign item owes nothing more in its own currency
    let own = if keeper.is_foreign() {
        Decimal::ZERO
    } else {
        amount
    };
    let (debit, credit, debit_currency, credit_currency) = if difference.amount > Decimal::ZERO {
        (keeper.id, control, own, amount)
    } else {
        (control, keeper.id, amount, own)
    };
    Pair {
        debit,
        credit,
        amount,
        debit_currency,
        credit_currency,
        exchange: Decimal::ZERO,
    }
}

async fn settings(tx: &mut Transaction, companies: Vec<i64>) -> Result<BTreeMap<i64, Settings>> {
    let rows = tx
        .query(
            "SELECT id::int8, currency_exchange_journal_id::int8, \
                    income_currency_exchange_account_id::int8, \
                    expense_currency_exchange_account_id::int8 \
             FROM res_company WHERE id = ANY($1::int8[])",
            &[&companies],
        )
        .await?;
    rows.iter()
        .map(|row| {
            Ok((
                row.try_get(0).map_err(db)?,
                Settings {
                    journal: row.try_get(1).map_err(db)?,
                    gain: row.try_get(2).map_err(db)?,
                    loss: row.try_get(3).map_err(db)?,
                },
            ))
        })
        .collect()
}

/// The values of the entry that takes the difference off the item that keeps it.
fn entry(difference: &Difference<'_>, journal: i64, result: i64) -> RawVals {
    let Difference {
        amount,
        keeper,
        other,
        ..
    } = difference;
    let label = Cell::Str(
        format!(
            "Exchange difference of {} and {}",
            keeper.entry(),
            other.entry()
        )
        .into(),
    );
    let partner = keeper.partner.map_or(Cell::Null, Cell::Id);
    let line = |account: Option<i64>, balance: Decimal| {
        Command::create(
            RawVals::new()
                .set_cell("name", label.clone())
                .set_cell("account_id", account.map_or(Cell::Null, Cell::Id))
                .set_cell("partner_id", partner.clone())
                .set_cell("currency_id", Cell::Id(keeper.company_currency))
                .set_cell("balance", Cell::Decimal(balance)),
        )
    };
    RawVals::new()
        .set_cell("move_type", Cell::Str("entry".into()))
        .set_cell("company_id", Cell::Id(keeper.company))
        .set_cell("journal_id", Cell::Id(journal))
        .set_cell("date", Cell::Date(keeper.date.max(other.date)))
        .set_cell("ref", label.clone())
        .set_cell("partner_id", partner.clone())
        .set_cell("currency_id", Cell::Id(keeper.company_currency))
        .set_commands(
            "line_ids",
            vec![line(keeper.account, -*amount), line(Some(result), *amount)],
        )
}

/// Reverses the exchange `entries` of removed matches, each on its own date: posting the full
/// reversal matches it with the entry.
pub(super) async fn reverse(tx: &mut Transaction, env: &Env, entries: BTreeSet<i64>) -> Result<()> {
    let clean = strip_default_context(env);
    for id in entries {
        let source = clean.records("account.move")?.browse([id])?;
        let (Cell::Id(company), Cell::Date(date)) = (
            source.cell(tx, "company_id").await?,
            source.cell(tx, "date").await?,
        ) else {
            return Err(Error::invariant(
                "An exchange entry has no company or no date.",
            ));
        };
        let source = clean
            .with_company(company)?
            .records("account.move")?
            .browse([id])?;
        let reversal =
            reverse_move_with_options(tx, &source, Some(date), None, Some("unmatched")).await?;
        let reversal = source.browse([reversal])?;
        reversal
            .write_base(
                tx,
                RawVals::new().set_cell("full_reversal_of_id", Cell::Id(id)),
            )
            .await?;
        reversal.call::<_, ()>(tx, "_post_generated", ()).await?;
    }
    Ok(())
}

/// Refuses to reverse one of the entries `moves` by itself while it books the exchange difference
/// of a match.
pub(crate) async fn refuse_exchange_entries(tx: &mut Transaction, moves: &[i64]) -> Result<()> {
    let rows = tx
        .query(
            "SELECT m.name::text FROM account_partial_reconcile p \
             JOIN account_move m ON m.id = p.exchange_move_id \
             WHERE p.exchange_move_id = ANY($1::int8[]) ORDER BY m.id LIMIT 1",
            &[&moves],
        )
        .await?;
    match rows.first() {
        None => Ok(()),
        Some(row) => {
            let name: Option<String> = row.try_get(0).map_err(db)?;
            Err(Error::user(format!(
                "{} books the exchange difference of matched journal items. Unmatch those items \
                 instead; that also reverses this entry.",
                name.unwrap_or_default()
            )))
        }
    }
}
