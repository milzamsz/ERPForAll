// SPDX-License-Identifier: MIT OR Apache-2.0
//! Advances of customers and to vendors. A down payment is held on an account of its own at the rate
//! of its own date, or of the payment when that came first. The invoice or bill that covers the
//! delivery releases it at that booked value, and the revenue or cost it covers takes the same
//! value, so nothing stays on the advance account and no exchange result arises from a balance that
//! is not settled in money. A down payment from before this rule is on
//! revenue (`revenue_advance`); its deduction names it too, but keeps the rate of its invoice.

use std::collections::{BTreeMap, BTreeSet};

use erp_addon_base::money::CURRENCY_ROUNDING_MODE;
use erp_sdk::money::Increment;
use erp_sdk::prelude::*;

fn db(error: impl std::fmt::Display) -> Error {
    Error::db(format!("A customer advance could not be read: {error}"))
}

fn range() -> Error {
    Error::validation("An advance is outside the range of amounts.")
}

/// The account that holds down payments of customers or to vendors: the company field, its type,
/// and what to tell a user who lacks it.
struct Holder {
    field: &'static str,
    kind: &'static str,
    missing: &'static str,
    wrong: &'static str,
}

const CUSTOMER: Holder = Holder {
    field: "customer_advance_account_id",
    kind: "liability_current",
    missing: "Set the customer advance account of the company in the accounting settings before \
              invoicing a down payment. A down payment is a liability until the delivery is \
              invoiced.",
    wrong: "The customer advance account must be a current liability account.",
};
const VENDOR: Holder = Holder {
    field: "vendor_advance_account_id",
    kind: "asset_prepayments",
    missing: "Set the vendor advance account of the company in the accounting settings before \
              recording a down payment to a vendor. A down payment is a prepayment until the final \
              bill.",
    wrong: "The vendor advance account must be a prepayments account.",
};

impl Holder {
    /// The account of `company`, from the company or its nearest parent that sets one.
    async fn account(&self, tx: &mut Transaction, company: i64) -> Result<i64> {
        tx.flush().await?;
        let field = self.field;
        let rows = tx
            .query(
                &format!(
                    "SELECT a.id::int8, a.account_type::text FROM res_company c \
                     JOIN LATERAL (SELECT p.{field} AS id FROM res_company p \
                         WHERE p.{field} IS NOT NULL \
                           AND starts_with(c.parent_path, p.parent_path) \
                         ORDER BY length(p.parent_path) DESC LIMIT 1) s ON true \
                     JOIN account_account a ON a.id = s.id WHERE c.id = $1"
                ),
                &[&company],
            )
            .await?;
        let Some(row) = rows.first() else {
            return Err(Error::user(self.missing));
        };
        if row.try_get::<_, String>(1).map_err(db)? != self.kind {
            return Err(Error::user(self.wrong));
        }
        row.try_get(0).map_err(db)
    }
}

/// The customer advance account of `company`, from the company or its nearest parent that sets
/// one.
///
/// # Errors
///
/// `UserError` when it is missing or is not a liability account that can hold an advance.
pub async fn customer_account(tx: &mut Transaction, company: i64) -> Result<i64> {
    CUSTOMER.account(tx, company).await
}

/// The vendor advance account of `company`, from the company or its nearest parent that sets one.
///
/// # Errors
///
/// `UserError` when it is missing or is not a prepayments account.
pub async fn vendor_account(tx: &mut Transaction, company: i64) -> Result<i64> {
    VENDOR.account(tx, company).await
}

/// Marks lines of draft invoices or bills as down payments and puts them on the customer or vendor
/// advance account. The caller has checked that they are down payments.
///
/// # Errors
///
/// As [`customer_account`] and [`vendor_account`].
pub async fn hold(tx: &mut Transaction, env: &Env, lines: &[i64]) -> Result<()> {
    tx.flush().await?;
    let rows = tx
        .query(
            "SELECT l.id::int8, l.move_id::int8, l.company_id::int8, m.move_type = 'in_invoice' \
             FROM account_move_line l JOIN account_move m ON m.id = l.move_id \
             WHERE l.id = ANY($1::int8[]) AND l.parent_state = 'draft' \
               AND l.display_type = 'product' ORDER BY l.id",
            &[&lines],
        )
        .await?;
    let mut moves = BTreeSet::new();
    for row in &rows {
        let company: i64 = row.try_get(2).map_err(db)?;
        let holder = if row.try_get(3).map_err(db)? {
            VENDOR
        } else {
            CUSTOMER
        };
        let account = holder.account(tx, company).await?;
        tx.execute(
            "UPDATE account_move_line SET is_advance = true, account_id = $2 WHERE id = $1",
            &[&row.try_get::<_, i64>(0).map_err(db)?, &account],
        )
        .await?;
        moves.insert(row.try_get::<_, i64>(1).map_err(db)?);
    }
    resync(tx, env, moves).await
}

/// States that the payment item `payment` was made before the draft down payment `line`: the
/// down payment takes its value, and posting matches the two.
///
/// # Errors
///
/// `UserError` when the item is not an open payment of the same partner, company and currency.
pub async fn paid_by(tx: &mut Transaction, env: &Env, line: i64, payment: i64) -> Result<()> {
    tx.flush().await?;
    let moves = tx
        .query(
            &format!(
                "UPDATE account_move_line l SET advance_payment_item_id = p.id \
                 FROM account_move_line p {OPEN_PAYMENT} \
                 WHERE l.id = $1 AND l.is_advance AND l.parent_state = 'draft' AND p.id = $2 \
                   AND {PAYS} RETURNING l.move_id::int8"
            ),
            &[&line, &payment],
        )
        .await?;
    let Some(row) = moves.first() else {
        return Err(not_open());
    };
    let own = row.try_get(0).map_err(db)?;
    check_covered(tx, &[own]).await?;
    resync(tx, env, BTreeSet::from([own])).await
}

/// What a payment item `p` needs to be open. An item that was never matched has no open-item row
/// and is open as a whole; one that is settled lost its row and names its settlement.
const OPEN_PAYMENT: &str = "\
    JOIN LATERAL (SELECT COALESCE(i.amount_residual_currency, p.amount_currency) \
                             AS amount_residual_currency, \
                         COALESCE(i.amount_residual, p.balance) AS amount_residual \
                  FROM (SELECT 1) AS one LEFT JOIN account_open_item i ON i.line_id = p.id) o \
      ON p.full_reconcile_id IS NULL AND o.amount_residual_currency <> 0 \
    JOIN account_account pa ON pa.id = p.account_id \
    JOIN account_move pm ON pm.id = p.move_id AND pm.origin_payment_id IS NOT NULL";
/// When a payment item `p` can pay the down payment `l`: money moved in its direction.
const PAYS: &str = "p.parent_state = 'posted' AND p.company_id = l.company_id \
    AND pa.account_type = CASE WHEN l.amount_currency > 0 THEN 'liability_payable' \
        ELSE 'asset_receivable' END \
    AND p.currency_id = l.currency_id \
    AND p.partner_id IS NOT DISTINCT FROM l.partner_id \
    AND sign(o.amount_residual_currency) = sign(l.amount_currency)";

fn not_open() -> Error {
    Error::user(
        "Choose an open payment of the same partner, company and currency for the down payment.",
    )
}

/// Matches the posted down payments of `moves` with the payments that were made before them. The
/// payment gave the down payment its value, so it must settle the whole document.
///
/// # Errors
///
/// `UserError` when the payment is later than the document, on another account, or no longer
/// covers it.
pub(crate) async fn match_payments(tx: &mut Transaction, env: &Env, moves: &[i64]) -> Result<()> {
    let rows = tx
        .query(
            "SELECT l.move_id::int8, p.id::int8, p.date > l.date, \
                    ARRAY(SELECT t.id::int8 FROM account_move_line t \
                        WHERE t.move_id = l.move_id AND t.display_type = 'payment_term' \
                        ORDER BY t.date_maturity, t.id) \
             FROM account_move_line l \
             JOIN account_move_line p ON p.id = l.advance_payment_item_id \
             WHERE l.move_id = ANY($1::int8[]) AND l.is_advance AND l.parent_state = 'posted' \
             ORDER BY l.id",
            &[&moves],
        )
        .await?;
    for row in &rows {
        if row.try_get(2).map_err(db)? {
            return Err(Error::user(
                "The payment is later than the down payment document. Remove the document and make \
                 it again without the payment.",
            ));
        }
        let mut items: Vec<i64> = row.try_get(3).map_err(db)?;
        items.push(row.try_get(1).map_err(db)?);
        let items = env.records("account.move.line")?.browse(items)?;
        crate::reconcile::reconcile_lines(tx, &items).await?;
        tx.flush().await?;
        let open = tx
            .query(
                "SELECT 1 FROM account_move_line t \
                 LEFT JOIN account_open_item o ON o.line_id = t.id \
                 WHERE t.move_id = $1 AND t.display_type = 'payment_term' \
                   AND t.full_reconcile_id IS NULL AND (o.line_id IS NULL OR o.amount_residual_currency <> 0 \
                     OR o.amount_residual <> 0) LIMIT 1",
                &[&row.try_get::<_, i64>(0).map_err(db)?],
            )
            .await?;
        if !open.is_empty() {
            return Err(Error::user(
                "The payment no longer covers the down payment. Remove the document and make it \
                 again for the amount that is still open on the payment.",
            ));
        }
    }
    // a document that its advances cover as a whole has nothing to pay and nothing to match
    let covered = tx
        .query(
            "SELECT m.id::int8 FROM account_move m WHERE m.id = ANY($1::int8[]) \
               AND m.amount_total = 0 AND EXISTS (SELECT 1 FROM account_move_line l \
                   WHERE l.move_id = m.id AND l.advance_item_id IS NOT NULL) ORDER BY m.id",
            &[&moves],
        )
        .await?
        .iter()
        .map(|row| row.try_get(0).map_err(db))
        .collect::<Result<Vec<i64>>>()?;
    if !covered.is_empty() {
        crate::reconcile::refresh_moves(tx, &covered).await?;
    }
    Ok(())
}

/// Marks draft invoice `lines` as down payments of an order that keeps them on revenue.
pub async fn keep_on_revenue(tx: &mut Transaction, lines: &[i64]) -> Result<()> {
    tx.flush().await?;
    tx.execute(
        "UPDATE account_move_line SET revenue_advance = true \
         WHERE id = ANY($1::int8[]) AND parent_state = 'draft' AND is_advance IS NOT TRUE",
        &[&lines],
    )
    .await?;
    tx.invalidate_model("account.move.line", Some(&["revenue_advance"]))
        .await
}

/// Links draft invoice lines to the down payment each deducts, `(line, down payment)`. The
/// deduction of a held down payment moves to its account; one on revenue keeps the account and
/// rate of its invoice.
pub async fn release(tx: &mut Transaction, env: &Env, links: &[(i64, i64)]) -> Result<()> {
    if links.is_empty() {
        return Ok(());
    }
    tx.flush().await?;
    let (lines, sources): (Vec<i64>, Vec<i64>) = links.iter().copied().unzip();
    let rows = tx
        .query(
            "UPDATE account_move_line l SET advance_item_id = s.id, \
                    account_id = CASE WHEN s.is_advance THEN s.account_id ELSE l.account_id END \
             FROM unnest($1::int8[], $2::int8[]) AS k(line, source) \
             JOIN account_move_line s ON s.id = k.source \
             WHERE l.id = k.line AND l.id = ANY($1::int8[]) AND l.parent_state = 'draft' \
             RETURNING l.move_id::int8",
            &[&lines, &sources],
        )
        .await?;
    let moves = rows
        .iter()
        .map(|row| row.try_get(0).map_err(db))
        .collect::<Result<BTreeSet<i64>>>()?;
    resync(tx, env, moves).await
}

async fn resync(tx: &mut Transaction, env: &Env, moves: BTreeSet<i64>) -> Result<()> {
    tx.invalidate_model("account.move.line", None).await?;
    let moves: Vec<i64> = moves.into_iter().collect();
    super::sync_lines(tx, env, &moves).await?;
    crate::moves::check_balanced(tx, &moves).await
}

/// The invoices of `moves` that release an advance or hold one that was paid before, and those that
/// did at their last sync: the second ones return to the invoice rate.
pub(super) async fn releasing(
    tx: &mut Transaction,
    moves: &[i64],
) -> Result<(BTreeSet<i64>, BTreeSet<i64>)> {
    let rows = tx
        .query(
            "SELECT m.id::int8, EXISTS (SELECT 1 FROM account_move_line l \
                 JOIN account_move_line s ON s.id = l.advance_item_id AND s.is_advance \
                 WHERE l.move_id = m.id AND l.display_type = 'product') \
                 OR EXISTS (SELECT 1 FROM account_move_line l WHERE l.move_id = m.id \
                     AND l.is_advance AND l.advance_payment_item_id IS NOT NULL), \
                 COALESCE(m.advance_valued, false) \
             FROM account_move m WHERE m.id = ANY($1::int8[])",
            &[&moves],
        )
        .await?;
    let (mut now, mut before) = (BTreeSet::new(), BTreeSet::new());
    for row in &rows {
        let id: i64 = row.try_get(0).map_err(db)?;
        if row.try_get(1).map_err(db)? {
            now.insert(id);
        }
        if row.try_get(2).map_err(db)? {
            before.insert(id);
        }
    }
    Ok((now, before))
}

/// Remembers which drafts leave the invoice rate, for the next sync.
pub(super) async fn remember(
    tx: &mut Transaction,
    now: &BTreeSet<i64>,
    before: &BTreeSet<i64>,
) -> Result<()> {
    for (ids, value) in [(now - before, true), (before - now, false)] {
        if ids.is_empty() {
            continue;
        }
        let ids: Vec<i64> = ids.into_iter().collect();
        tx.execute(
            "UPDATE account_move SET advance_valued = $2 WHERE id = ANY($1::int8[])",
            &[&ids, &value],
        )
        .await?;
    }
    Ok(())
}

/// What an advance was booked at and what posted invoices have left of it, signed as the advance.
#[derive(Debug, Clone, Copy)]
struct Open {
    booked: (Decimal, Decimal),
    left: (Decimal, Decimal),
}

impl Open {
    /// The company value of a release of `amount` in the document currency, which is opposite in
    /// sign to the advance. The release that closes the advance takes all that is left, and one
    /// that restores it in full gives back all that was taken, so rounding never stays behind.
    fn release(&mut self, amount: Decimal, increment: &Increment) -> Result<Decimal> {
        let left = self.left.0 + amount;
        let value = if left.is_zero() {
            -self.left.1
        } else if left == self.booked.0 {
            self.booked.1 - self.left.1
        } else {
            let exact = self
                .booked
                .1
                .checked_mul(amount)
                .and_then(|value| value.checked_div(self.booked.0))
                .ok_or_else(range)?;
            increment.quantize(exact, CURRENCY_ROUNDING_MODE)?
        };
        self.left = (left, self.left.1 + value);
        Ok(value)
    }
}

/// A product line of an invoice at the rate of the invoice.
struct Item {
    id: i64,
    amount: Decimal,
    balance: Decimal,
    advance: Option<i64>,
}

/// The new company values of the product lines of one invoice: releases at the value of their
/// advance, and the difference to the invoice rate on the lines they cover. An advance larger
/// than those lines is partly paid back; that part changes the receivable instead.
fn values(
    items: &[Item],
    open: &mut BTreeMap<i64, Open>,
    increment: &Increment,
) -> Result<Vec<(i64, Decimal, Decimal)>> {
    let mut out = Vec::new();
    let (mut released, mut shift) = (Decimal::ZERO, Decimal::ZERO);
    for item in items {
        let Some(advance) = item.advance else {
            continue;
        };
        let value = open
            .get_mut(&advance)
            .ok_or_else(|| Error::invariant("A released advance was not read."))?
            .release(item.amount, increment)?;
        released += item.amount;
        shift += value - item.balance;
        out.push((item.id, item.amount, value));
    }
    let covered: Vec<&Item> = items
        .iter()
        .filter(|item| item.advance.is_none() && !item.amount.is_zero())
        .collect();
    let total: Decimal = covered.iter().map(|item| item.amount).sum();
    if shift.is_zero()
        || released.is_zero()
        || total.is_zero()
        || total.is_sign_negative() == released.is_sign_negative()
    {
        return Ok(out);
    }
    let part = (total.abs() / released.abs()).min(Decimal::ONE);
    let round = |value: Decimal| -> Result<Decimal> {
        Ok(increment.quantize(value, CURRENCY_ROUNDING_MODE)?)
    };
    let spread = round(-shift.checked_mul(part).ok_or_else(range)?)?;
    let mut rest = spread;
    for (index, item) in covered.iter().enumerate() {
        let share = if index + 1 == covered.len() {
            rest
        } else {
            round(
                spread
                    .checked_mul(item.amount)
                    .and_then(|value| value.checked_div(total))
                    .ok_or_else(range)?,
            )?
        };
        rest -= share;
        if !share.is_zero() {
            out.push((item.id, item.amount, item.balance + share));
        }
    }
    Ok(out)
}

/// Refuses `moves` whose earlier payments do not cover them. Several documents of one payment count
/// together. A payment covers a whole document: with a part, the payable would mix two rates and
/// the match would post a difference that is not there.
async fn check_covered(tx: &mut Transaction, moves: &[i64]) -> Result<()> {
    let short = tx
        .query(
            &format!(
                "SELECT 1 FROM ( \
                     SELECT l.advance_payment_item_id AS payment, SUM(total.amount) AS amount \
                     FROM account_move_line l JOIN LATERAL (SELECT SUM(t.amount_currency) AS amount \
                         FROM account_move_line t WHERE t.move_id = l.move_id \
                           AND t.display_type IN ('product', 'tax')) total ON true \
                     WHERE l.move_id = ANY($1::int8[]) AND l.is_advance \
                       AND l.advance_payment_item_id IS NOT NULL \
                     GROUP BY l.advance_payment_item_id) need \
                 WHERE NOT EXISTS (SELECT 1 FROM account_move_line p {OPEN_PAYMENT} \
                     WHERE p.id = need.payment \
                       AND abs(need.amount) <= abs(o.amount_residual_currency)) LIMIT 1"
            ),
            &[&moves],
        )
        .await?;
    if short.is_empty() {
        Ok(())
    } else {
        Err(Error::user(
            "The payment is smaller than the down payment. Record one down payment for the paid \
             amount and another one for the rest.",
        ))
    }
}

/// The company value of a down payment of `amount` that an open payment item paid before.
fn prepaid(
    amount: Decimal,
    (paid, paid_value): (Decimal, Decimal),
    increment: &Increment,
) -> Result<Decimal> {
    let value = paid_value
        .checked_mul(amount)
        .and_then(|value| value.checked_div(paid))
        .ok_or_else(range)?;
    Ok(increment.quantize(value, CURRENCY_ROUNDING_MODE)?)
}

/// Gives the held down payments of `invoice` that were paid before it their company values.
async fn apply_payments(
    tx: &mut Transaction,
    items: &Records,
    invoice: i64,
    increment: &Increment,
) -> Result<()> {
    let rows = tx
        .query(
            &format!(
                "SELECT l.id::int8, l.amount_currency, paid.amount, paid.value \
                 FROM account_move_line l LEFT JOIN LATERAL ( \
                     SELECT o.amount_residual_currency AS amount, o.amount_residual AS value \
                     FROM account_move_line p {OPEN_PAYMENT} \
                     WHERE p.id = l.advance_payment_item_id AND {PAYS}) paid ON true \
                 WHERE l.move_id = $1 AND l.is_advance AND l.advance_payment_item_id IS NOT NULL"
            ),
            &[&invoice],
        )
        .await?;
    for row in &rows {
        let amount = |index: usize| row.try_get::<_, Decimal>(index).map_err(db);
        let Some(paid) = row.try_get::<_, Option<Decimal>>(2).map_err(db)? else {
            return Err(not_open());
        };
        let own = amount(1)?;
        let value = prepaid(own, (paid, amount(3)?), increment)?;
        items
            .browse([row.try_get::<_, i64>(0).map_err(db)?])?
            .write(
                tx,
                RawVals::new()
                    .set_cell("amount_currency", Cell::Decimal(own))
                    .set_cell("balance", Cell::Decimal(value)),
            )
            .await?;
    }
    Ok(())
}

/// Gives the product lines of the draft `invoices` that release an advance their company values.
/// The lines hold the values at the invoice rate when this runs, and the receivable line is
/// rebuilt after it. An invoice in the company currency has nothing to change.
pub(super) async fn apply(
    tx: &mut Transaction,
    items: &Records,
    invoices: &[(i64, Increment)],
) -> Result<()> {
    tx.flush().await?;
    for (invoice, increment) in invoices {
        apply_payments(tx, items, *invoice, increment).await?;
        let rows = tx
            .query(
                "SELECT l.id::int8, l.amount_currency, l.balance, \
                        CASE WHEN s.is_advance THEN s.id::int8 END, s.amount_currency, s.balance, \
                        COALESCE(done.amount, 0), COALESCE(done.balance, 0) \
                 FROM account_move_line l \
                 LEFT JOIN account_move_line s ON s.id = l.advance_item_id \
                 LEFT JOIN LATERAL ( \
                     SELECT SUM(r.amount_currency) AS amount, SUM(r.balance) AS balance \
                     FROM account_move_line r \
                     WHERE r.advance_item_id = s.id AND r.parent_state = 'posted' \
                       AND r.move_id <> l.move_id) done ON true \
                 WHERE l.move_id = $1 AND l.display_type = 'product' \
                 ORDER BY l.sequence, l.id",
                &[invoice],
            )
            .await?;
        let mut lines = Vec::with_capacity(rows.len());
        let mut open = BTreeMap::new();
        for row in &rows {
            let amount = |index: usize| row.try_get::<_, Decimal>(index).map_err(db);
            let advance: Option<i64> = row.try_get(3).map_err(db)?;
            if let Some(advance) = advance {
                let booked = (amount(4)?, amount(5)?);
                if booked.0.is_zero() {
                    return Err(Error::validation(
                        "An advance without an amount cannot be released.",
                    ));
                }
                open.entry(advance).or_insert(Open {
                    booked,
                    left: (booked.0 + amount(6)?, booked.1 + amount(7)?),
                });
            }
            lines.push(Item {
                id: row.try_get(0).map_err(db)?,
                amount: amount(1)?,
                balance: amount(2)?,
                advance,
            });
        }
        for (id, amount, balance) in values(&lines, &mut open, increment)? {
            items
                .browse([id])?
                .write(
                    tx,
                    RawVals::new()
                        .set_cell("amount_currency", Cell::Decimal(amount))
                        .set_cell("balance", Cell::Decimal(balance)),
                )
                .await?;
        }
    }
    Ok(())
}

/// Holds the entries of the advances that `moves` release or restore, and publishes a new version
/// of them: two transactions cannot count the same advance at once.
pub(crate) async fn hold_sources(tx: &mut Transaction, moves: &[i64]) -> Result<bool> {
    let rows = tx
        .query(
            "SELECT DISTINCT s.move_id::int8 FROM account_move_line l \
             JOIN account_move_line s ON s.id = l.advance_item_id AND s.is_advance \
             WHERE l.move_id = ANY($1::int8[]) ORDER BY 1",
            &[&moves],
        )
        .await?;
    if rows.is_empty() {
        return Ok(false);
    }
    let sources = rows
        .iter()
        .map(|row| row.try_get(0).map_err(db))
        .collect::<Result<Vec<i64>>>()?;
    tx.execute(
        "WITH held AS (SELECT id FROM account_move WHERE id = ANY($1::int8[]) \
                       ORDER BY id FOR NO KEY UPDATE) \
         UPDATE account_move m SET write_date = m.write_date FROM held \
         WHERE m.id = held.id AND m.id = ANY($1::int8[])",
        &[&sources],
    )
    .await?;
    Ok(true)
}

/// Checks, when `moves` are posted, that a down payment is on a liability account for a customer or
/// a prepayments account for a vendor, and that every release takes from a posted one of the same
/// partner, company and currency, on its account and at its price, and no more than is left of it.
///
/// # Errors
///
/// `UserError` naming what is wrong; a serialization failure for the later of two postings.
pub(crate) async fn check_releases(tx: &mut Transaction, moves: &[i64]) -> Result<()> {
    let loose = tx
        .query(
            "SELECT COALESCE(l.is_advance, false), m.move_type LIKE 'in%' \
             FROM account_move_line l \
             JOIN account_move m ON m.id = l.move_id \
             JOIN account_account a ON a.id = l.account_id \
             JOIN res_company c ON c.id = l.company_id \
             WHERE l.move_id = ANY($1::int8[]) AND l.display_type = 'product' \
               AND ((l.is_advance AND a.account_type <> CASE WHEN m.move_type LIKE 'in%' \
                        THEN 'asset_prepayments' ELSE 'liability_current' END) \
                 OR (l.is_advance IS NOT TRUE AND l.advance_item_id IS NULL \
                     AND l.analytic_reversal_line_id IS NULL \
                     AND ((l.amount_currency > 0 \
                           AND m.move_type IN ('out_invoice', 'out_refund', 'out_receipt') \
                           AND l.account_id = (SELECT p.customer_advance_account_id \
                             FROM res_company p WHERE p.customer_advance_account_id IS NOT NULL \
                               AND starts_with(c.parent_path, p.parent_path) \
                             ORDER BY length(p.parent_path) DESC LIMIT 1)) \
                       OR (l.amount_currency < 0 \
                           AND m.move_type IN ('in_invoice', 'in_refund', 'in_receipt') \
                           AND l.account_id = (SELECT p.vendor_advance_account_id \
                             FROM res_company p WHERE p.vendor_advance_account_id IS NOT NULL \
                               AND starts_with(c.parent_path, p.parent_path) \
                             ORDER BY length(p.parent_path) DESC LIMIT 1))))) LIMIT 1",
            &[&moves],
        )
        .await?;
    if let Some(row) = loose.first() {
        let held: bool = row.try_get(0).map_err(db)?;
        let vendor: bool = row.try_get(1).map_err(db)?;
        return Err(Error::user(match (held, vendor) {
            (true, false) => {
                "A down payment must stay on a current liability account until the delivery is \
                 invoiced."
            }
            (true, true) => {
                "A down payment to a vendor must stay on a prepayments account until the final bill."
            }
            (false, false) => {
                "This line takes from the customer advance account without naming a down payment. \
                 Create the invoice from the sales order to deduct it."
            }
            (false, true) => {
                "This line takes from the vendor advance account without naming a down payment. \
                 Create the bill from the purchase order to deduct it."
            }
        }));
    }
    check_covered(tx, moves).await?;
    if !hold_sources(tx, moves).await? {
        return check_tax_accounts(tx, moves).await;
    }
    let rows = tx
        .query(
            "SELECT s.parent_state = 'posted', \
                    bool_and(l.account_id = s.account_id AND l.company_id = s.company_id \
                             AND l.currency_id = s.currency_id \
                             AND l.partner_id IS NOT DISTINCT FROM s.partner_id), \
                    bool_and(l.amount_currency * s.quantity = s.amount_currency * l.quantity \
                             * CASE WHEN own.move_type IN ('out_refund', 'in_refund') THEN -1 ELSE 1 END), \
                    count(DISTINCT l.move_id)::int8, \
                    s.amount_currency, SUM(l.amount_currency) + COALESCE((SELECT \
                        SUM(r.amount_currency) FROM account_move_line r \
                        WHERE r.advance_item_id = s.id AND r.parent_state = 'posted' \
                          AND r.move_id <> ALL($1::int8[])), 0), \
                    COALESCE(m.name, m.id::text) \
             FROM account_move_line l \
             JOIN account_move_line s ON s.id = l.advance_item_id AND s.is_advance \
             JOIN account_move m ON m.id = s.move_id JOIN account_move own ON own.id = l.move_id \
             WHERE l.move_id = ANY($1::int8[]) \
             GROUP BY s.id, s.parent_state, s.amount_currency, m.name, m.id \
             ORDER BY s.id",
            &[&moves],
        )
        .await?;
    for row in &rows {
        let posted: bool = row.try_get(0).map_err(db)?;
        let fits: bool = row.try_get(1).map_err(db)?;
        let exact: bool = row.try_get(2).map_err(db)?;
        let invoices: i64 = row.try_get(3).map_err(db)?;
        let booked: Decimal = row.try_get(4).map_err(db)?;
        let released: Decimal = row.try_get(5).map_err(db)?;
        let name: String = row.try_get(6).map_err(db)?;
        if !posted {
            return Err(Error::user(format!(
                "Post the down payment invoice {name} before the invoice that deducts it."
            )));
        }
        if !fits {
            return Err(Error::user(format!(
                "The deduction of the down payment {name} must keep its partner, currency and \
                 advance account."
            )));
        }
        if !exact {
            // the order counts deductions by quantity: an amount that is not the same part of the
            // down payment, by another price or tax or by rounding, would strand the rest
            return Err(Error::user(format!(
                "The deduction of the down payment {name} must be an exact part of it. Keep its \
                 price and taxes, and choose a quantity that gives an amount without rounding."
            )));
        }
        if invoices > 1 {
            return Err(Error::user(format!(
                "Several of these invoices deduct the down payment {name}. Post them one by one."
            )));
        }
        // between nothing released and all of it
        let left = booked + released;
        if !left.is_zero() && left.is_sign_negative() != booked.is_sign_negative()
            || left.abs() > booked.abs()
        {
            return Err(Error::user(format!(
                "This invoice deducts more than is left of the down payment {name}."
            )));
        }
    }
    check_tax_accounts(tx, moves).await
}

/// Refuses a tax that shares the advance account in a foreign currency: its rate difference would
/// stay there.
async fn check_tax_accounts(tx: &mut Transaction, moves: &[i64]) -> Result<()> {
    let taxed = tx
        .query(
            "SELECT 1 FROM account_move_line x JOIN account_move m ON m.id = x.move_id \
             JOIN res_company c ON c.id = m.company_id \
             WHERE x.move_id = ANY($1::int8[]) AND x.display_type = 'tax' \
               AND m.currency_id <> c.currency_id AND EXISTS (SELECT 1 FROM account_move_line l \
                   WHERE l.move_id = x.move_id AND l.account_id = x.account_id \
                     AND (l.is_advance OR l.advance_item_id IS NOT NULL)) LIMIT 1",
            &[&moves],
        )
        .await?;
    if !taxed.is_empty() {
        return Err(Error::user(
            "A tax of this down payment has no account of its own, so a rate difference would stay \
             on the advance account. Set the account of the tax first.",
        ));
    }
    Ok(())
}

/// Recounts what is left of the down payments on revenue that `moves` hold or deduct.
pub(crate) async fn refresh_revenue(tx: &mut Transaction, moves: &[i64]) -> Result<()> {
    let changed = tx
        .execute(
            "WITH touched AS ( \
                 SELECT s.id FROM account_move_line s \
                 WHERE s.move_id = ANY($1::int8[]) AND s.revenue_advance \
                 UNION SELECT s.id FROM account_move_line l \
                 JOIN account_move_line s ON s.id = l.advance_item_id AND s.revenue_advance \
                 WHERE l.move_id = ANY($1::int8[]) \
             ) UPDATE account_move_line s SET revenue_advance_left = CASE \
                 WHEN s.parent_state = 'posted' THEN ABS(s.amount_currency + COALESCE(( \
                     SELECT SUM(r.amount_currency) FROM account_move_line r \
                     WHERE r.advance_item_id = s.id AND r.parent_state = 'posted'), 0)) \
                 ELSE 0 END \
             FROM touched WHERE s.id = touched.id",
            &[&moves],
        )
        .await?;
    if changed > 0 {
        tx.invalidate_model("account.move.line", Some(&["revenue_advance_left"]))
            .await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(value: &str) -> Decimal {
        value.parse().unwrap()
    }

    fn item(id: i64, amount: &str, balance: &str, advance: Option<i64>) -> Item {
        Item {
            id,
            amount: d(amount),
            balance: d(balance),
            advance,
        }
    }

    fn open(booked: (&str, &str), left: (&str, &str)) -> BTreeMap<i64, Open> {
        BTreeMap::from([(
            9,
            Open {
                booked: (d(booked.0), d(booked.1)),
                left: (d(left.0), d(left.1)),
            },
        )])
    }

    fn cents() -> Increment {
        Increment::from_places(2).unwrap()
    }

    #[test]
    fn covered_lines_take_the_value_of_the_advance() {
        let items = [
            item(1, "-60", "-990000", None),
            item(2, "-40", "-660000", None),
            item(3, "30", "495000", Some(9)),
        ];
        let mut advances = open(("-30", "-480000"), ("-30", "-480000"));
        let out = values(&items, &mut advances, &cents()).unwrap();
        assert_eq!(
            out,
            vec![
                (3, d("30"), d("480000")),
                (1, d("-60"), d("-981000")),
                (2, d("-40"), d("-654000")),
            ]
        );
    }

    #[test]
    fn an_advance_beyond_the_delivery_changes_only_the_part_it_covers() {
        // 20 delivered, 30 paid in advance: 10 goes back at the advance's own value
        let items = [
            item(1, "-20", "-330000", None),
            item(2, "30", "495000", Some(9)),
        ];
        let mut advances = open(("-30", "-480000"), ("-30", "-480000"));
        let out = values(&items, &mut advances, &cents()).unwrap();
        assert_eq!(
            out,
            vec![(2, d("30"), d("480000")), (1, d("-20"), d("-320000"))]
        );
    }

    #[test]
    fn a_bill_mirrors_an_invoice() {
        let items = [
            item(1, "100", "1650000", None),
            item(2, "-30", "-495000", Some(9)),
        ];
        let mut advances = open(("30", "480000"), ("30", "480000"));
        let out = values(&items, &mut advances, &cents()).unwrap();
        assert_eq!(
            out,
            vec![(2, d("-30"), d("-480000")), (1, d("100"), d("1635000"))]
        );
    }

    #[test]
    fn a_payment_made_before_the_document_gives_its_own_value() {
        let value = |amount: &str, paid: &str, value: &str| {
            prepaid(d(amount), (d(paid), d(value)), &cents()).unwrap()
        };
        assert_eq!(value("30", "30", "480000"), d("480000"));
        assert_eq!(value("30", "50", "800000"), d("480000"));
        assert_eq!(value("30", "33", "528000"), d("480000"));
        assert_eq!(value("-30", "-30", "-480000"), d("-480000"));
    }

    #[test]
    fn parts_never_leave_rounding_behind() {
        let mut advance = Open {
            booked: (d("-10"), d("-100.01")),
            left: (d("-10"), d("-100.01")),
        };
        let first = advance.release(d("3"), &cents()).unwrap();
        let second = advance.release(d("3"), &cents()).unwrap();
        let last = advance.release(d("4"), &cents()).unwrap();
        assert_eq!([first, second], [d("30.00"), d("30.00")]);
        assert_eq!(last, d("40.01"));
        assert!(advance.left.1.is_zero());
        assert_eq!(advance.release(d("-10"), &cents()).unwrap(), d("-100.01"));
        assert_eq!(advance.left, advance.booked);
    }
}
