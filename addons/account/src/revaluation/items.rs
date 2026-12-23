// SPDX-License-Identifier: MIT OR Apache-2.0
//! What one company holds open in foreign currencies at a date, and its value at the closing rate.

use std::collections::{BTreeMap, BTreeSet};

use erp_addon_base::money::{CURRENCY_ROUNDING_MODE, RateBook, RoundingTable};
use erp_sdk::prelude::*;

use super::db;

/// The rate type of a period end. No other type and no later rate stands in for it.
const CLOSING_RATE_TYPE: &str = "closing";

/// Open items of `$1` at `$2`: an item counts with what the matches dated up to that day left
/// open, so a payment of the next period does not shrink it. An item without an open foreign
/// amount is settled; a difference it still carries is realised, not revalued.
///
/// Receivable, payable, bank and credit card accounts are always in scope, any other balance
/// sheet account only with a revaluation account of its own.
///
/// An item against the normal side of its control account that no invoice or credit note posted
/// may be an advance, which is not a monetary item: it stays apart (`payment`). Only receivable
/// and payable balances are split by partner.
const OPEN_ITEMS: &str = "\
WITH scope AS ( \
    SELECT c.id AS company, c.currency_id AS home FROM res_company c WHERE c.id = $1 \
), item AS ( \
    SELECT l.id, l.account_id, l.partner_id, l.currency_id, a.account_type, m.move_type, \
           l.balance, l.amount_currency \
    FROM scope s \
    JOIN account_move_line l ON l.company_id = s.company AND l.currency_id <> s.home \
    JOIN account_move m ON m.id = l.move_id AND m.state = 'posted' \
    JOIN account_account a ON a.id = l.account_id \
    WHERE l.date <= $2 AND m.date <= $2 \
      AND (a.account_type IN ('asset_receivable', 'liability_payable', 'asset_cash', \
                              'liability_credit_card') \
           OR (a.revaluation_account_id IS NOT NULL AND a.internal_group IN ('asset', 'liability'))) \
), matched AS ( \
    SELECT side.line, SUM(side.company) AS company, SUM(side.foreign_amount) AS foreign_amount \
    FROM account_partial_reconcile p \
    CROSS JOIN LATERAL (VALUES \
        (p.debit_move_id, p.amount, p.debit_amount_currency), \
        (p.credit_move_id, -p.amount, -p.credit_amount_currency) \
    ) AS side(line, company, foreign_amount) \
    WHERE p.company_id = $1 AND p.max_date <= $2 GROUP BY side.line \
), open AS ( \
    SELECT i.id, i.account_id, i.account_type, i.move_type, i.currency_id, \
           CASE WHEN i.account_type IN ('asset_receivable', 'liability_payable') \
                THEN i.partner_id END AS partner_id, \
           i.balance - COALESCE(x.company, 0) AS booked, \
           i.amount_currency - COALESCE(x.foreign_amount, 0) AS foreign_open \
    FROM item i LEFT JOIN matched x ON x.line = i.id \
), sorted AS ( \
    SELECT o.*, CASE WHEN o.move_type = 'entry' \
        AND ((o.account_type = 'asset_receivable' AND o.foreign_open < 0) \
             OR (o.account_type = 'liability_payable' AND o.foreign_open > 0)) \
        THEN o.id END AS payment \
    FROM open o \
    WHERE o.foreign_open <> 0 OR o.account_type NOT IN ('asset_receivable', 'liability_payable') \
) \
SELECT account_id::int8, partner_id::int8, currency_id::int8, payment::int8, \
       SUM(foreign_open), SUM(booked) \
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
    /// The day of the rate that was used.
    pub rate_date: Option<Date>,
}

/// Every foreign balance of `company` at `date`.
///
/// # Errors
///
/// `UserError` naming the currency without a closing rate on or before `date`.
pub(super) async fn read(
    tx: &mut Transaction,
    env: &Env,
    company: i64,
    date: Date,
) -> Result<BTreeMap<Key, Valued>> {
    tx.flush().await?;
    let mut open = Vec::new();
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
        let rate_date = snapshot.rates().and_then(|(from, _)| from.rate_date());
        // the type's own settings can allow a later rate; a period end never takes one
        if rate_date.is_some_and(|day| day > date) {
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
            },
        );
    }
    Ok(valued)
}

fn currency(id: i64) -> Result<RecId> {
    RecId::from_real(id).ok_or_else(|| Error::invariant("Invalid currency."))
}
