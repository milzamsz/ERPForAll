// SPDX-License-Identifier: MIT OR Apache-2.0
//! Realised exchange differences. Items that share one foreign currency are matched on their
//! amounts in that currency. Each side gives up its own company-currency value for the matched
//! amount; when the two values differ, the difference is realised: one journal entry closes it on
//! the item that carried more, against the company's exchange gain or loss account.

use erp_addon_base::money::{CURRENCY_ROUNDING_MODE, RoundingTable};
use erp_sdk::money::Increment;

use super::*;
use crate::moves::post::{post_scheduled_moves, reverse_move_with_options, strip_default_context};

/// One match settled in the shared foreign currency.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Match {
    pub debit: i64,
    pub credit: i64,
    /// The company-currency amount both sides give up.
    pub amount: Decimal,
    /// The amount in the shared currency.
    pub currency_amount: Decimal,
    /// Company value of the debit side less that of the credit side: a loss when positive.
    pub difference: Decimal,
}

/// Whether `items` settle in one shared foreign currency. An item without an open amount in that
/// currency (a difference that was left open, an entry that clears it) keeps the match on
/// company-currency amounts, and so does a mix with company-currency items.
pub(super) fn shares_currency(items: &[&Item]) -> bool {
    let Some(first) = items.first() else {
        return false;
    };
    items.iter().all(|item| {
        item.currency != item.company_currency
            && item.currency == first.currency
            && item.company_currency == first.company_currency
            && !item.residual_currency().is_zero()
            && (item.residual().is_zero()
                || item.residual().is_sign_negative()
                    == item.residual_currency().is_sign_negative())
    })
}

/// The items of a mixed selection that settle in its foreign currency, when they hold both debits
/// and credits. They are matched first, so a company-currency item in the same selection does not
/// leave their exchange difference open.
pub(super) fn foreign_part(items: &[&Item]) -> Option<Vec<i64>> {
    let part: Vec<&Item> = items
        .iter()
        .copied()
        .filter(|item| shares_currency(&[*item]))
        .collect();
    let debits = part
        .iter()
        .any(|item| item.residual_currency() > Decimal::ZERO);
    let credits = part
        .iter()
        .any(|item| item.residual_currency() < Decimal::ZERO);
    (part.len() < items.len() && debits && credits)
        .then(|| part.iter().map(|item| item.id).collect())
}

/// Values the pairs, matched in the shared currency, at what each side carries. The match that
/// closes an item takes all of its remaining value, so nothing is left to rounding.
pub(super) fn value(
    pairs: &[Pair],
    items: &BTreeMap<i64, Item>,
    increment: &Increment,
) -> Result<Vec<Match>> {
    let mut open: BTreeMap<i64, (Decimal, Decimal)> = items
        .iter()
        .map(|(&id, item)| (id, (item.residual().abs(), item.residual_currency().abs())))
        .collect();
    let read = |open: &BTreeMap<i64, (Decimal, Decimal)>, id: i64| {
        open.get(&id)
            .copied()
            .ok_or_else(|| Error::invariant("A matched journal item was not read."))
    };
    let mut matches = Vec::with_capacity(pairs.len());
    for pair in pairs {
        let (debit_open, debit_currency) = read(&open, pair.debit)?;
        let (credit_open, credit_currency) = read(&open, pair.credit)?;
        // What the side gives up, and its exact share when it stays open. The share follows the rate
        // the item was booked at, not its remainder, which carries the rounding of earlier matches.
        let share = |id: i64, company: Decimal, currency: Decimal| {
            if pair.amount >= currency {
                return Ok((company, None));
            }
            let item = items
                .get(&id)
                .ok_or_else(|| Error::invariant("A matched journal item was not read."))?;
            let exact = item
                .balance
                .abs()
                .checked_mul(pair.amount)
                .and_then(|product| product.checked_div(item.amount_currency.abs()))
                .ok_or_else(|| {
                    Error::validation("A matched amount is outside the supported range.")
                })?;
            let value = increment
                .quantize(exact, CURRENCY_ROUNDING_MODE)?
                .min(company);
            Ok::<_, Error>((value, Some((exact, item.amount_currency.abs()))))
        };
        let (mut debit, debit_share) = share(pair.debit, debit_open, debit_currency)?;
        let (mut credit, credit_share) = share(pair.credit, credit_open, credit_currency)?;
        // Two amounts booked at one rate can differ by the rounding of each: half a unit for the
        // settling item and its part of half a unit for the open one. Within that the open item
        // takes the other's value and keeps the rounding for its last match. Anything beyond it is
        // a difference in rates, however small.
        let same_rate = |(exact, booked): (Decimal, Decimal), other: Decimal| {
            let half = increment.as_decimal() / Decimal::TWO;
            (exact - other).abs() <= half + half * pair.amount / booked
        };
        if debit_share.is_some_and(|share| same_rate(share, credit)) && credit <= debit_open {
            debit = credit;
        } else if credit_share.is_some_and(|share| same_rate(share, debit)) && debit <= credit_open
        {
            credit = debit;
        }
        open.insert(
            pair.debit,
            (debit_open - debit, debit_currency - pair.amount),
        );
        open.insert(
            pair.credit,
            (credit_open - credit, credit_currency - pair.amount),
        );
        matches.push(Match {
            debit: pair.debit,
            credit: pair.credit,
            amount: debit.min(credit),
            currency_amount: pair.amount,
            difference: compute_fx_difference(debit, credit),
        });
    }
    Ok(matches)
}

/// The rounding of the company currency shared by the items.
pub(super) async fn company_increment(tx: &mut Transaction, item: &Item) -> Result<Increment> {
    let currency = RecId::from_real(item.company_currency)
        .ok_or_else(|| Error::invariant("Invalid company currency."))?;
    let table = RoundingTable::load(&tx.env(), tx, &[currency]).await?;
    Ok(table.get(currency)?.increment().clone())
}

pub(super) async fn insert(tx: &mut Transaction, matches: &[Match]) -> Result<Vec<i64>> {
    let debits: Vec<i64> = matches.iter().map(|m| m.debit).collect();
    let credits: Vec<i64> = matches.iter().map(|m| m.credit).collect();
    let amounts: Vec<Decimal> = matches.iter().map(|m| m.amount).collect();
    let currency: Vec<Decimal> = matches.iter().map(|m| m.currency_amount).collect();
    insert_exact_matches(tx, &debits, &credits, &amounts, &currency, &currency).await
}

/// Posts and matches one exchange entry per realised difference; returns the matched items.
pub(super) async fn post(
    tx: &mut Transaction,
    env: &Env,
    matches: &[Match],
    items: &BTreeMap<i64, Item>,
) -> Result<Vec<i64>> {
    let mut endpoints = Vec::new();
    for m in matches.iter().filter(|m| !m.difference.is_zero()) {
        let read = |id: i64| {
            items
                .get(&id)
                .ok_or_else(|| Error::invariant("A matched journal item was not read."))
        };
        // the side that carried more keeps the difference open
        let (open, other) = if m.difference > Decimal::ZERO {
            (read(m.debit)?, read(m.credit)?)
        } else {
            (read(m.credit)?, read(m.debit)?)
        };
        let (journal, account) = settings(tx, env, open.company, m.difference).await?;
        let date = open.date.max(other.date);
        let label = format!("Exchange difference: {} / {}", open.entry(), other.entry());
        let clean = strip_default_context(env).with_company(open.company)?;
        let mut header = RawVals::new()
            .set_cell("move_type", Cell::Str("entry".into()))
            .set_cell("journal_id", Cell::Id(journal))
            .set_cell("company_id", Cell::Id(open.company))
            .set_cell("currency_id", Cell::Id(open.currency))
            .set_cell("date", Cell::Date(date))
            .set_cell("ref", Cell::Str(label.as_str().into()));
        if let Some(partner) = open.partner {
            header.insert("partner_id".into(), Cell::Id(partner));
        }
        let entry = crate::moves::unchecked(&clean.records("account.move")?)
            .create(tx, vec![header])
            .await?;
        let entry_id = entry.int()?;
        let line = |account: Option<i64>, balance: Decimal| {
            let mut vals = RawVals::new()
                .set_cell("move_id", Cell::Id(entry_id))
                .set_cell("account_id", account.map_or(Cell::Null, Cell::Id))
                .set_cell("name", Cell::Str(label.as_str().into()))
                .set_cell("currency_id", Cell::Id(open.currency))
                .set_cell("balance", Cell::Decimal(balance))
                .set_cell("amount_currency", Cell::Decimal(Decimal::ZERO));
            if let Some(partner) = open.partner {
                vals.insert("partner_id".into(), Cell::Id(partner));
            }
            vals
        };
        let lines = crate::moves::unchecked(&clean.records("account.move.line")?)
            .create(
                tx,
                vec![
                    line(open.account, -m.difference),
                    line(Some(account), m.difference),
                ],
            )
            .await?
            .ids();
        // nobody chose this date: a lock date moves the entry to the first open one
        Box::pin(post_scheduled_moves(
            tx,
            &clean.records("account.move")?.browse([entry_id])?,
        ))
        .await?;
        let linked = tx
            .execute(
                "UPDATE account_partial_reconcile SET exchange_move_id = $3 WHERE id = \
                 (SELECT max(id) FROM account_partial_reconcile \
                  WHERE debit_move_id = $1 AND credit_move_id = $2)",
                &[&m.debit, &m.credit, &entry_id],
            )
            .await?;
        if linked != 1 {
            return Err(Error::invariant(
                "The match of an exchange difference is missing.",
            ));
        }
        let closing = *lines
            .first()
            .ok_or_else(|| Error::invariant("An exchange entry was created without items."))?;
        let (debit, credit) = if m.difference > Decimal::ZERO {
            (open.id, closing)
        } else {
            (closing, open.id)
        };
        let zero = [Decimal::ZERO];
        endpoints.extend(
            insert_exact_matches(tx, &[debit], &[credit], &[m.difference.abs()], &zero, &zero)
                .await?,
        );
    }
    Ok(endpoints)
}

/// The exchange journal and the loss (`difference` positive) or gain account of `company`, each
/// from the company or its nearest parent that sets it.
async fn settings(
    tx: &mut Transaction,
    env: &Env,
    company: i64,
    difference: Decimal,
) -> Result<(i64, i64)> {
    let (column, label) = if difference > Decimal::ZERO {
        (
            "expense_currency_exchange_account_id",
            "exchange loss account",
        )
    } else {
        (
            "income_currency_exchange_account_id",
            "exchange gain account",
        )
    };
    let nearest = |column: &str| {
        format!(
            "(SELECT a.{column}::int8 FROM res_company a WHERE a.{column} IS NOT NULL \
              AND starts_with(c.parent_path, a.parent_path) ORDER BY length(a.parent_path) DESC LIMIT 1)"
        )
    };
    let rows = tx
        .query(
            &format!(
                "SELECT {}, {} FROM res_company c WHERE c.id = $1",
                nearest("currency_exchange_journal_id"),
                nearest(column)
            ),
            &[&company],
        )
        .await?;
    let row = rows
        .first()
        .ok_or_else(|| Error::missing("The company of a journal item no longer exists."))?;
    let journal: Option<i64> = row.try_get(0).map_err(db)?;
    let account: Option<i64> = row.try_get(1).map_err(db)?;
    match (journal, account) {
        (Some(journal), Some(account)) => Ok((journal, account)),
        (journal, _) => {
            let missing = if journal.is_none() {
                "exchange difference journal"
            } else {
                label
            };
            let name = display_names(tx, env, "res.company", &[company])
                .await?
                .remove(&company)
                .unwrap_or_default();
            Err(Error::user(format!(
                "These items carry different company-currency amounts for the same foreign amount. \
                 Set the {missing} of {name} in the accounting settings before matching them."
            )))
        }
    }
}

/// A match and the match that closes its exchange difference are removed together, whichever of
/// them the caller names. Returns all the matches and the exchange entries they leave without a
/// purpose.
pub(super) async fn with_differences(
    tx: &mut Transaction,
    ids: &[i64],
) -> Result<(Vec<i64>, Vec<i64>)> {
    let rows = tx
        .query(
            "SELECT DISTINCT o.id::int8, o.exchange_move_id::int8 FROM account_partial_reconcile o \
             WHERE o.exchange_move_id IS NOT NULL AND (o.id = ANY($1::int8[]) \
                OR o.exchange_move_id IN (SELECT l.move_id FROM account_partial_reconcile p \
                   JOIN account_move_line l ON l.id IN (p.debit_move_id, p.credit_move_id) \
                   WHERE p.id = ANY($1::int8[]))) ORDER BY 1",
            &[&ids],
        )
        .await?;
    let mut all = ids.to_vec();
    let mut entries = Vec::new();
    for row in &rows {
        all.push(row.try_get(0).map_err(db)?);
        entries.push(row.try_get(1).map_err(db)?);
    }
    if !entries.is_empty() {
        for row in tx
            .query(
                "SELECT p.id::int8 FROM account_partial_reconcile p \
                 JOIN account_move_line l ON l.id IN (p.debit_move_id, p.credit_move_id) \
                 WHERE l.move_id = ANY($1::int8[])",
                &[&entries],
            )
            .await?
        {
            all.push(row.try_get(0).map_err(db)?);
        }
    }
    Ok((sorted(all), sorted(entries)))
}

/// Reverses the exchange entries of removed matches and matches each with its reversal. The
/// reversal takes the entry's own date, or the first open one after a lock date.
pub(super) async fn reverse(tx: &mut Transaction, env: &Env, entries: &[i64]) -> Result<()> {
    let moves = env.records("account.move")?;
    for &entry in entries {
        let rows = tx
            .query(
                "SELECT m.date, l.id::int8 FROM account_move m JOIN account_move_line l ON l.move_id = m.id \
                 JOIN account_account a ON a.id = l.account_id \
                 WHERE m.id = $1 AND a.reconcile ORDER BY l.id",
                &[&entry],
            )
            .await?;
        let date: Date = rows
            .first()
            .ok_or_else(|| Error::invariant("An exchange entry has no item to match."))?
            .try_get(0)
            .map_err(db)?;
        let reversal = Box::pin(reverse_move_with_options(
            tx,
            &moves.browse([entry])?,
            Some(date),
            None,
            Some("the match was removed"),
        ))
        .await?;
        Box::pin(post_scheduled_moves(tx, &moves.browse([reversal])?)).await?;
        let pairs = tx
            .query(
                "SELECT o.id::int8, r.id::int8 FROM account_move_line o \
                 JOIN account_account a ON a.id = o.account_id AND a.reconcile \
                 JOIN account_move_line r ON r.move_id = $2 AND r.account_id = o.account_id \
                 WHERE o.move_id = $1 ORDER BY o.id",
                &[&entry, &reversal],
            )
            .await?;
        for pair in &pairs {
            let ids: [i64; 2] = [pair.try_get(0).map_err(db)?, pair.try_get(1).map_err(db)?];
            Box::pin(reconcile_lines(
                tx,
                &env.records("account.move.line")?.browse(ids)?,
            ))
            .await?;
        }
    }
    Ok(())
}
