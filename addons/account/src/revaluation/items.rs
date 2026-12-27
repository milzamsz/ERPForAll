// SPDX-License-Identifier: MIT OR Apache-2.0
//! What one company holds open in foreign currencies at a date, and its value at the closing rate.

use std::collections::{BTreeMap, BTreeSet};

use erp_addon_base::money::{CURRENCY_ROUNDING_MODE, RateBook, RoundingTable};
use erp_sdk::prelude::*;
use erp_sdk::{ErrorKind, Operation};

use super::db;

/// The rate type of a period end. No other type and no later rate stands in for it.
const CLOSING_RATE_TYPE: &str = "closing";

/// Open items of `$1` at `$2`: an item counts with what the matches dated up to that day left
/// open, so a payment of the next period does not shrink it. A match that was removed counts as
/// never made, as its exchange difference is reversed on its own date. An item without an open
/// foreign amount is settled; a difference it still carries is realised, not revalued.
///
/// Receivable, payable, bank and credit card accounts are always in scope, other current and
/// non-current assets and liabilities only with a revaluation account of their own. Prepayments,
/// fixed assets and equity are not monetary and never in scope.
///
/// A payment that is open on a receivable or payable account, in or out, may be an advance or the
/// return of one, which is not a monetary item: it stays apart (`payment`). A payment is the entry of a payment or a bank
/// statement line, one that moves money itself, or the reversal of a payment. A payment and its
/// reversals are one balance under the first item, so that an undone payment nets to nothing and
/// one choice covers them. A bank or credit card has one balance per currency; every other balance
/// is split by partner.
const OPEN_ITEMS: &str = "\
WITH item AS ( \
    SELECT l.id, l.move_id, l.account_id, l.currency_id, a.account_type, m.move_type, \
           m.origin_payment_id, l.analytic_reversal_line_id, l.balance, l.amount_currency, \
           CASE WHEN a.account_type NOT IN ('asset_cash', 'liability_credit_card') \
                THEN l.partner_id END AS partner_id \
    FROM res_company c \
    JOIN account_move_line l ON l.company_id = c.id AND l.currency_id <> c.currency_id \
    JOIN account_move m ON m.id = l.move_id AND m.state = 'posted' \
    JOIN account_account a ON a.id = l.account_id \
    WHERE c.id = $1 AND l.date <= $2 AND m.date <= $2 \
      AND (a.account_type IN ('asset_receivable', 'liability_payable', 'asset_cash', \
                              'liability_credit_card') \
           OR (a.revaluation_account_id IS NOT NULL \
               AND a.account_type IN ('asset_current', 'asset_non_current', \
                                      'liability_current', 'liability_non_current'))) \
), matched AS ( \
    SELECT side.line, SUM(side.company) AS company, SUM(side.foreign_amount) AS foreign_amount \
    FROM ( \
        SELECT p.debit_move_id AS line, p.amount AS company, \
               p.debit_amount_currency AS foreign_amount \
        FROM item i JOIN account_partial_reconcile p ON p.debit_move_id = i.id \
        WHERE p.max_date <= $2 \
        UNION ALL \
        SELECT p.credit_move_id, -p.amount, -p.credit_amount_currency \
        FROM item i JOIN account_partial_reconcile p ON p.credit_move_id = i.id \
        WHERE p.max_date <= $2 \
    ) AS side GROUP BY side.line \
), open AS ( \
    SELECT i.*, i.balance - COALESCE(x.company, 0) AS booked, \
           i.amount_currency - COALESCE(x.foreign_amount, 0) AS foreign_open \
    FROM item i LEFT JOIN matched x ON x.line = i.id \
), sorted AS ( \
    SELECT o.*, CASE WHEN o.move_type = 'entry' \
        AND o.account_type IN ('asset_receivable', 'liability_payable') \
        AND (o.origin_payment_id IS NOT NULL \
             OR EXISTS (WITH RECURSIVE undone(line) AS ( \
                            SELECT o.analytic_reversal_line_id \
                            UNION SELECT u.analytic_reversal_line_id \
                            FROM undone JOIN account_move_line u ON u.id = undone.line) \
                        SELECT 1 FROM undone JOIN account_move_line u ON u.id = undone.line \
                        JOIN account_move s ON s.id = u.move_id \
                        WHERE s.origin_payment_id IS NOT NULL) \
             OR EXISTS (SELECT 1 FROM account_bank_statement_line b WHERE b.move_id = o.move_id) \
             OR EXISTS (SELECT 1 FROM account_move_line t JOIN account_account k ON k.id = t.account_id \
                        WHERE t.move_id = o.move_id \
                          AND k.account_type IN ('asset_cash', 'liability_credit_card'))) \
        THEN (WITH RECURSIVE chain(line) AS ( \
                  SELECT o.id::int8 \
                  UNION SELECT u.analytic_reversal_line_id::int8 \
                  FROM chain JOIN account_move_line u ON u.id = chain.line \
                  WHERE u.analytic_reversal_line_id IS NOT NULL) \
              SELECT min(line) FROM chain) END AS payment \
    FROM open o \
    WHERE o.foreign_open <> 0 OR o.account_type NOT IN ('asset_receivable', 'liability_payable') \
) \
SELECT account_id::int8, partner_id::int8, currency_id::int8, payment::int8, \
       SUM(foreign_open), SUM(booked), array_agg(id::int8) \
FROM sorted GROUP BY 1, 2, 3, 4 HAVING SUM(foreign_open) <> 0 OR SUM(booked) <> 0 \
ORDER BY 1, 3, 2 NULLS FIRST, 4 NULLS FIRST";

/// The account, partner, currency and, for a possible advance, the journal item of a balance.
pub(super) type Key = (i64, Option<i64>, i64, Option<i64>);

/// One foreign balance and its value at the closing rate.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Valued {
    pub foreign: Decimal,
    pub booked: Decimal,
    pub closing: Decimal,
    /// Company currency per unit of the foreign one, for display.
    pub rate: Decimal,
    /// The day of the rate that was used, the older one when two rates were needed.
    pub rate_date: Option<Date>,
    /// Days and unrounded values of the rates used, so that any change of either is seen.
    pub rate_source: String,
}

/// Refuses a caller whom a record rule keeps from some of the items: the run would show them, or
/// leave them out of the books.
async fn require_readable(tx: &mut Transaction, caller: &Env, items: &[i64]) -> Result<()> {
    if caller.su() || items.is_empty() {
        return Ok(());
    }
    let lines = caller
        .records("account.move.line")?
        .browse(items.iter().copied())?;
    match lines.check_access(tx, Operation::Read).await {
        Err(error) if error.kind() == ErrorKind::Access => Err(Error::access(
            "You cannot read every open foreign item of this company, so you cannot revalue it.",
        )),
        other => other,
    }
}

/// Every foreign balance of `company` at `date`. With `caller`, that user must be able to read
/// all the items behind them.
///
/// # Errors
///
/// `UserError` naming the currency without a closing rate on or before `date`.
pub(super) async fn read(
    tx: &mut Transaction,
    env: &Env,
    caller: Option<&Env>,
    company: i64,
    date: Date,
) -> Result<BTreeMap<Key, Valued>> {
    tx.flush().await?;
    let mut open = Vec::new();
    let mut read = Vec::new();
    for row in &tx.query(OPEN_ITEMS, &[&company, &date]).await? {
        let key: Key = (
            row.try_get(0).map_err(db)?,
            row.try_get(1).map_err(db)?,
            row.try_get(2).map_err(db)?,
            row.try_get(3).map_err(db)?,
        );
        let foreign: Decimal = row.try_get(4).map_err(db)?;
        let booked: Decimal = row.try_get(5).map_err(db)?;
        open.push((key, foreign, booked));
        read.extend(row.try_get::<_, Vec<i64>>(6).map_err(db)?);
    }
    if let Some(caller) = caller {
        require_readable(tx, caller, &read).await?;
    }
    if open.is_empty() {
        return Ok(BTreeMap::new());
    }
    let home: i64 = tx
        .query(
            "SELECT currency_id::int8 FROM res_company WHERE id = $1",
            &[&company],
        )
        .await?
        .first()
        .ok_or_else(|| Error::missing("The company of the revaluation no longer exists."))?
        .try_get(0)
        .map_err(db)?;
    let home = currency(home)?;
    let mut currencies = vec![home];
    for id in open.iter().map(|(key, ..)| key.2).collect::<BTreeSet<_>>() {
        currencies.push(currency(id)?);
    }
    let company = RecId::from_real(company)
        .ok_or_else(|| Error::validation("Choose the company to revalue."))?;
    let book = RateBook::load_typed(env, tx, company, date, CLOSING_RATE_TYPE, &currencies).await?;
    let table = RoundingTable::load(env, tx, &[home]).await?;
    let increment = table.get(home)?.increment().clone();
    let mut valued = BTreeMap::new();
    for (key, foreign, booked) in open {
        let snapshot = book.snapshot(currency(key.2)?, home)?;
        // the reference currency has a rate of one and no day
        let days = snapshot
            .rates()
            .map(|(from, to)| [from.rate_date(), to.rate_date()])
            .unwrap_or_default();
        let rate_date = days.into_iter().flatten().min();
        let rate_source = snapshot
            .rates()
            .map(|(from, to)| {
                [from, to]
                    .map(|rate| {
                        let day = rate.rate_date().map(|day| day.to_string());
                        format!("{}@{}", rate.rate().normalize(), day.unwrap_or_default())
                    })
                    .join("/")
            })
            .unwrap_or_default();
        // the type's own settings can allow a later rate; a period end never takes one
        if days.into_iter().flatten().any(|day| day > date) {
            return Err(Error::user(format!(
                "The first closing rate of {} is dated after {date}. Enter a closing rate on or \
                 before that day.",
                snapshot.from_currency()
            )));
        }
        let closing = snapshot
            .convert_exact(foreign)?
            .quantize(&increment, CURRENCY_ROUNDING_MODE)?;
        let unit = erp_sdk::money::Increment::from_places(6)?;
        let rate = snapshot.factor()?.quantize(&unit, CURRENCY_ROUNDING_MODE)?;
        valued.insert(
            key,
            Valued {
                foreign: foreign.normalize(),
                booked: booked.normalize(),
                closing: closing.normalize(),
                rate: rate.normalize(),
                rate_date,
                rate_source,
            },
        );
    }
    Ok(valued)
}

fn currency(id: i64) -> Result<RecId> {
    RecId::from_real(id).ok_or_else(|| Error::invariant("Invalid currency."))
}
