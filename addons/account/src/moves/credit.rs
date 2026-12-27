// SPDX-License-Identifier: MIT OR Apache-2.0
//! Credit limits follow the original commercial items, including credits made before
//! the limit was introduced. Matching, payment and ledger allocation do not return units.
use std::collections::{BTreeMap, BTreeSet};

use erp_sdk::money::{Increment, RoundingMode};
use erp_sdk::prelude::*;

use crate::invoice::advance::AdvanceItems;

fn decode(error: impl std::fmt::Display) -> Error {
    Error::db(format!("Could not read credit note limits: {error}"))
}

// Change the row version even under repeatable read. A second writer working from
// an older snapshot must retry instead of approving the same balance a second time.
pub(super) async fn hold(tx: &mut Transaction, sources: &[i64]) -> Result<()> {
    let held = tx.execute(
        "WITH locked AS (SELECT id FROM account_move WHERE id=ANY($1::bigint[]) AND state='posted'
                         ORDER BY id FOR NO KEY UPDATE)
         UPDATE account_move m SET write_date=m.write_date FROM locked
         WHERE m.id=locked.id AND m.id=ANY($1::bigint[])",
        &[&sources],
    ).await?;
    if held != sources.len() as u64 {
        return Err(Error::user(
            "A credit note or reversal requires a posted original document.",
        ));
    }
    Ok(())
}

/// A cancelled credit or reversal can be restored only while its original stays posted, and the
/// reversal of a journal entry only while no other one replaced it.
pub(super) async fn check_restore(tx: &mut Transaction, ids: &[i64]) -> Result<()> {
    let rows = tx
        .query(
            "SELECT DISTINCT o.move_id, m.id, m.move_type='entry' FROM account_move m
         JOIN account_move_line l ON l.move_id=m.id
         JOIN account_move_line o ON o.id=l.analytic_reversal_line_id
         WHERE m.id=ANY($1::bigint[]) AND m.state='cancel' AND (m.move_type='entry' OR l.display_type='product')",
            &[&ids],
        )
        .await?;
    if rows.is_empty() {
        return Ok(());
    }
    let (mut sources, mut entries, mut twice) = (BTreeSet::<i64>::new(), Vec::new(), false);
    for row in &rows {
        let source = row.try_get(0).map_err(decode)?;
        sources.insert(source);
        if row.try_get(2).map_err(decode)? {
            twice |= entries.contains(&source);
            entries.push(source);
        }
    }
    if sources.iter().any(|id| ids.binary_search(id).is_ok()) {
        return Err(Error::user(
            "A credit and its original cannot be reset together.",
        ));
    }
    hold(tx, &sources.into_iter().collect::<Vec<_>>()).await?;
    if twice || !super::reversal::reversals(tx, &entries).await?.is_empty() {
        return Err(Error::user(
            "Another entry already reverses the original of this cancelled reversal. Cancel or reverse that one first.",
        ));
    }
    tx.invalidate_model("account.move", Some(&["reset_blocked", "reversal_id"]))
        .await
}

/// The items of `moves` that register, use or give back an order advance. They have one
/// unit and are credited by value.
pub(crate) async fn advances(tx: &mut Transaction, moves: &Records) -> Result<AdvanceItems> {
    moves.call(tx, "_order_advance_items", ()).await
}

/// Nothing is left to credit when only deductions are: they give no money back on their own.
pub(super) fn settled(lines: &BTreeMap<i64, (Decimal, Decimal)>, advances: &AdvanceItems) -> bool {
    lines
        .iter()
        .all(|(id, (quantity, _))| quantity.is_sign_negative() && advances.contains_key(id))
}

/// `price` times `part` / `whole`.
fn portion(price: Decimal, part: Decimal, whole: Decimal) -> Result<Decimal> {
    price
        .checked_mul(part)
        .and_then(|value| value.checked_div(whole))
        .ok_or_else(|| Error::validation("The remaining credit exceeds the decimal range."))
}

/// Default a return to the uncredited units, reducing the price if a prior
/// adjustment already consumed some of their value. Never increase the price. An advance also
/// has only what the posted deductions left. `digits` are the decimals of a price.
pub(super) async fn remaining(
    tx: &mut Transaction,
    source: i64,
    method: &str,
    advances: &AdvanceItems,
    digits: u32,
) -> Result<BTreeMap<i64, (Decimal, Decimal)>> {
    hold(tx, &[source]).await?;
    let rows = tx
        .query(
            "SELECT o.id, COALESCE(o.quantity,0), COALESCE(o.price_unit,0), COALESCE(o.price_subtotal,0),
                COALESCE(sum(abs(r.quantity)),0), COALESCE(sum(abs(r.price_subtotal)),0),
                count(r.id), c.rounding, COALESCE(o.price_total,0)
         FROM account_move_line o
         JOIN account_move m ON m.id=o.move_id
         JOIN res_currency c ON c.id=m.currency_id
         LEFT JOIN account_move_line r ON r.analytic_reversal_line_id=o.id
             AND r.display_type='product' AND r.parent_state='posted'
         WHERE o.move_id=$1 AND o.display_type='product' GROUP BY o.id, o.quantity, o.price_unit, o.price_subtotal, o.price_total, c.rounding",
            &[&source],
        )
        .await?;
    let mut lines = BTreeMap::new();
    let mut goods = false;
    for row in rows {
        let id = row.try_get(0).map_err(decode)?;
        let open = advances.get(&id);
        let advance = open.is_some();
        goods |= !advance;
        let quantity: Decimal = row.try_get(1).map_err(decode)?;
        let price: Decimal = row.try_get(2).map_err(decode)?;
        let subtotal: Decimal = row.try_get(3).map_err(decode)?;
        let units: Decimal = row.try_get(4).map_err(decode)?;
        let used: Decimal = row.try_get(5).map_err(decode)?;
        let prior: i64 = row.try_get(6).map_err(decode)?;
        let rounding: Decimal = row.try_get(7).map_err(decode)?;
        if method == "cancel" && prior > 0 {
            return Err(Error::user(
                "This document already has a posted credit. Use a partial refund for the remaining balance.",
            ));
        }
        if method == "cancel"
            && let Some(open) = open
            && open.gross != row.try_get::<_, Decimal>(8).map_err(decode)?
        {
            return Err(Error::user(
                "A part of this advance is already used or given back. Use a partial refund for the remaining balance.",
            ));
        }
        let (mut value, mut prior) = (subtotal.abs() - used, prior);
        if let Some(open) = open {
            value = value.min(open.net.abs());
            prior = prior.max(i64::try_from(open.others.len()).map_err(decode)?);
        }
        if method == "price" {
            if value > Decimal::ZERO && !advance {
                lines.insert(id, (Decimal::ZERO, Decimal::ZERO));
            }
            continue;
        }
        if prior == 0 {
            lines.insert(id, (quantity, price));
            continue;
        }
        let left = if advance {
            quantity.abs()
        } else {
            quantity.abs() - units
        };
        if left <= Decimal::ZERO || (value <= Decimal::ZERO && !subtotal.is_zero()) {
            continue;
        }
        let mut next_price = price;
        // The sync takes the exact rest when only the rounding of each document is missing.
        let worth = portion(subtotal.abs(), left, quantity.abs())?;
        if !subtotal.is_zero() && worth - value > rounding * Decimal::from(prior + 1) {
            next_price = portion(price, value, worth)?.trunc_with_scale(digits);
        }
        lines.insert(
            id,
            (
                if quantity.is_sign_negative() {
                    -left
                } else {
                    left
                },
                next_price,
            ),
        );
    }
    if !goods && method == "price" {
        return Err(Error::user(
            "This document registers an order advance. Use a partial refund to give back a part of it.",
        ));
    }
    if settled(&lines, advances) {
        return Err(Error::user(
            "No eligible lines remain to credit on this document.",
        ));
    }
    Ok(lines)
}

/// Goods that carry the same percentage taxes. A discount follows their billed share.
#[derive(Default, Clone, Copy)]
pub struct DiscountBase {
    /// Original value of the goods.
    pub ordered: Decimal,
    /// Their value after the proposed invoice or credit.
    pub billed: Decimal,
}

impl DiscountBase {
    fn part(&self) -> Option<Decimal> {
        (self.ordered > Decimal::ZERO).then(|| {
            // The price of a package is divided over its components: three thirds are a whole.
            let part = self.billed.checked_div(self.ordered);
            part.map_or(Decimal::ONE, |part| {
                part.round_dp(9).clamp(Decimal::ZERO, Decimal::ONE)
            })
        })
    }

    /// Billed discount units after this document. Use all goods if none have the same taxes.
    pub fn discount_units(
        &self,
        matching: Option<&Self>,
        units: Decimal,
        precision: &Increment,
    ) -> Result<Decimal> {
        let part = matching
            .and_then(Self::part)
            .or_else(|| self.part())
            .unwrap_or(Decimal::ONE);
        let due = units
            .checked_mul(part)
            .ok_or_else(|| Error::validation("Discount exceeds the supported quantity."))?;
        Ok(precision.quantize(due, RoundingMode::TowardZero)?)
    }
}

/// A credit from a transfer only lists the goods physically returned. Bring back the part of the
/// original discount that belongs to those goods, up to the uncredited quantity of that item.
pub(super) async fn share_discounts(
    tx: &mut Transaction,
    env: &Env,
    source: i64,
    advances: &AdvanceItems,
    discounts: &BTreeMap<i64, (Decimal, Decimal)>,
    lines: &mut BTreeMap<i64, (Decimal, Decimal)>,
) -> Result<()> {
    if discounts.is_empty() {
        return Ok(());
    }
    let digits = erp_addon_base::decimal_precision::precision_get(env, tx, "Product Unit").await?;
    let precision = Increment::from_places(digits)?;
    let mut goods = BTreeMap::<Vec<i64>, DiscountBase>::new();
    let mut every = DiscountBase::default();
    let mut reductions = Vec::new();
    for row in tx.query(
        "SELECT o.id, ARRAY(SELECT r.account_tax_id::bigint FROM account_move_line_account_tax_rel r
                           JOIN account_tax t ON t.id=r.account_tax_id AND t.amount_type<>'fixed'
                           WHERE r.account_move_line_id=o.id ORDER BY 1),
                o.quantity, COALESCE(o.price_unit,0)*(1-COALESCE(o.discount,0)/100),
                COALESCE(sum(abs(c.quantity)),0)
         FROM account_move_line o
         LEFT JOIN account_move_line c ON c.analytic_reversal_line_id=o.id
            AND c.display_type='product' AND c.parent_state='posted'
         WHERE o.move_id=$1 AND o.display_type='product' AND o.quantity>0
         GROUP BY o.id, o.quantity, o.price_unit, o.discount",
        &[&source],
    ).await? {
        let id: i64 = row.try_get(0).map_err(decode)?;
        if advances.contains_key(&id) {
            continue;
        }
        let taxes: Vec<i64> = row.try_get(1).map_err(decode)?;
        let qty: Decimal = row.try_get(2).map_err(decode)?;
        let price: Decimal = row.try_get(3).map_err(decode)?;
        if let Some(&(open, unit)) = discounts.get(&id) {
            reductions.push((id, taxes, qty, open, unit));
        } else if price > Decimal::ZERO {
            let prior: Decimal = row.try_get(4).map_err(decode)?;
            let returned = lines.get(&id).map_or(Decimal::ZERO, |(q, _)| *q);
            let remaining = (qty - prior - returned).max(Decimal::ZERO);
            let overflow = || Error::validation("Invoice amount exceeds the supported range.");
            let ordered = price.checked_mul(qty).ok_or_else(overflow)?;
            let billed = price.checked_mul(remaining).ok_or_else(overflow)?;
            for base in [&mut every, goods.entry(taxes).or_default()] {
                base.ordered = base.ordered.checked_add(ordered).ok_or_else(overflow)?;
                base.billed = base.billed.checked_add(billed).ok_or_else(overflow)?;
            }
        }
    }
    for (id, taxes, qty, open, unit) in reductions {
        let kept = every.discount_units(goods.get(&taxes), qty, &precision)?;
        if kept < open {
            lines.insert(id, (open - kept, unit));
        }
    }
    Ok(())
}

/// When a credit takes only some of the uncredited goods, it gives back the part of each deduction
/// that belongs to them. The goods with the taxes of a deduction decide its part, or all goods when
/// none have them. The last goods take what is left of it, up to their own value: an earlier credit
/// may have left its deduction out.
// shortcut: goods of all orders on the document count together, and the user can change the price
// on the draft; read the order of each item when invoices of several orders with advances appear.
pub(super) async fn share_deductions(
    tx: &mut Transaction,
    source: i64,
    advances: &AdvanceItems,
    lines: &mut BTreeMap<i64, (Decimal, Decimal)>,
    digits: u32,
) -> Result<()> {
    if !lines.keys().any(|id| advances.contains_key(id)) {
        return Ok(());
    }
    let mut deductions = BTreeMap::<i64, (Vec<i64>, Decimal, Decimal)>::new();
    let mut goods = Vec::new();
    for row in tx
        .query(
            "SELECT o.id, ARRAY(SELECT t.account_tax_id FROM account_move_line_account_tax_rel t
                               WHERE t.account_move_line_id=o.id ORDER BY 1),
                abs(COALESCE(o.quantity,0))-COALESCE(sum(abs(r.quantity)),0),
                COALESCE(o.price_total,0)-COALESCE(sum(r.price_total),0),
                COALESCE(o.price_total,0), COALESCE(o.price_unit,0)
             FROM account_move_line o
             LEFT JOIN account_move_line r ON r.analytic_reversal_line_id=o.id
                 AND r.display_type='product' AND r.parent_state='posted'
             WHERE o.move_id=$1 AND o.display_type='product' GROUP BY o.id, o.quantity, o.price_total, o.price_unit",
            &[&source],
        )
        .await?
    {
        let id = row.try_get(0).map_err(decode)?;
        let own: Vec<i64> = row.try_get(1).map_err(decode)?;
        let units: Decimal = row.try_get(2).map_err(decode)?;
        let open: Decimal = row.try_get(3).map_err(decode)?;
        let total: Decimal = row.try_get(4).map_err(decode)?;
        if advances.contains_key(&id) {
            deductions.insert(id, (own, open.abs(), row.try_get(5).map_err(decode)?));
        } else if units > Decimal::ZERO {
            let credited = lines.get(&id).map_or(Decimal::ZERO, |(quantity, _)| quantity.abs());
            goods.push((own, total, open, portion(open, credited.min(units), units)?));
        } else {
            goods.push((own, total, Decimal::ZERO, Decimal::ZERO));
        }
    }
    for (id, (_, price)) in lines.iter_mut() {
        let Some((own, _, unit)) = deductions.get(id) else {
            continue;
        };
        let part = |same: bool| {
            goods
                .iter()
                .filter(|(taxes, ..)| !same || taxes == own)
                .fold([Decimal::ZERO; 3], |sum, good| {
                    [sum[0] + good.1, sum[1] + good.2, sum[2] + good.3]
                })
        };
        let same = part(true)[1] > Decimal::ZERO;
        let [whole, open, credited] = part(same);
        let deducted: Decimal = deductions
            .values()
            .filter(|(taxes, ..)| !same || taxes == own)
            .map(|(_, open, _)| *open)
            .sum();
        if whole > Decimal::ZERO && credited < open {
            *price = portion(*unit, credited, whole)?
                .round_dp(digits)
                .min(*price);
        } else if open >= Decimal::ZERO && deducted > open {
            *price = portion(*price, open, deducted)?.trunc_with_scale(digits);
        }
    }
    lines.retain(|id, (_, price)| !advances.contains_key(id) || !price.is_zero());
    Ok(())
}

/// Check the entire ready-to-post batch after approval and before assigning numbers.
/// Independent credit notes have no original and stay outside this check.
pub(super) async fn check_posting(
    tx: &mut Transaction,
    moves: &Records,
    ids: &[i64],
) -> Result<()> {
    let rows = tx
        .query(
            "SELECT DISTINCT m.id, o.move_id,
             (o.display_type='product' AND m.company_id=s.company_id AND m.currency_id=s.currency_id
              AND m.partner_id IS NOT DISTINCT FROM s.partner_id
              AND l.product_id IS NOT DISTINCT FROM o.product_id
              AND l.product_uom_id IS NOT DISTINCT FROM o.product_uom_id
              AND (m.full_reversal_of_id IS NULL OR m.full_reversal_of_id=s.id)
              AND ((m.move_type='out_refund' AND s.move_type IN ('out_invoice','out_receipt'))
                OR (m.move_type='in_refund' AND s.move_type IN ('in_invoice','in_receipt'))
                OR (m.move_type='out_invoice' AND s.move_type='out_refund')
                OR (m.move_type='in_invoice' AND s.move_type='in_refund'))
              AND (NOT m.price_only_credit OR m.amount_total<>0)) IS TRUE
         FROM account_move m
         LEFT JOIN account_move_line l ON l.move_id=m.id AND l.display_type='product'
         LEFT JOIN account_move_line o ON o.id=l.analytic_reversal_line_id
         LEFT JOIN account_move s ON s.id=o.move_id
         WHERE m.id=ANY($1::bigint[]) AND m.move_type<>'entry'
           AND (m.reversal_control_account_id IS NOT NULL OR m.price_only_credit
                OR m.full_reversal_of_id IS NOT NULL OR o.id IS NOT NULL)",
            &[&ids],
        )
        .await?;
    let mut originals = BTreeMap::<i64, i64>::new();
    for row in rows {
        if !row.try_get::<_, bool>(2).map_err(decode)? {
            return Err(Error::validation(
                "Check the original credit lines, product, unit, partner, currency and correction amount.",
            ));
        }
        let id = row.try_get(0).map_err(decode)?;
        let source = row.try_get(1).map_err(decode)?;
        if originals.insert(id, source).is_some() {
            return Err(Error::validation(
                "A linked credit must refer to one original document.",
            ));
        }
    }
    if originals.is_empty() {
        return Ok(());
    }
    let mut sources: Vec<_> = originals.into_values().collect();
    sources.sort_unstable();
    sources.dedup();
    hold(tx, &sources).await?;
    let advances: Vec<i64> = advances(tx, &moves.browse(sources.iter().copied())?)
        .await?
        .into_keys()
        .collect();
    // Price totals are in the document currency. Check both gross and net so a
    // tax change cannot hide an excess. Count each document once for discounts
    // and rounding that span several product lines. The document limit is the value of the
    // goods: a credit may give back less of a deduction than of the goods, or none of it.
    let exceeded = tx.query(
        "WITH credits AS MATERIALIZED (
             SELECT o.id AS original, o.move_id AS source, c.id AS credit,
                    l.quantity, l.price_subtotal, l.price_total
             FROM account_move_line o
             JOIN account_move_line l ON l.analytic_reversal_line_id=o.id AND l.display_type='product'
             JOIN account_move c ON c.id=l.move_id
             WHERE o.move_id=ANY($1::bigint[]) AND o.display_type='product'
               AND (c.state='posted' OR c.id=ANY($2::bigint[]))
         )
         SELECT 1 FROM credits r JOIN account_move_line o ON o.id=r.original
         GROUP BY o.id, o.quantity, o.price_subtotal, o.price_total
         HAVING (SUM(abs(r.quantity))>abs(COALESCE(o.quantity,0)) AND o.id<>ALL($3::bigint[])) OR SUM(abs(r.price_subtotal))>abs(COALESCE(o.price_subtotal,0))
             OR SUM(abs(r.price_total))>abs(COALESCE(o.price_total,0))
             OR bool_or(r.quantity*o.quantity<0 OR r.price_subtotal*o.price_subtotal<0 OR r.price_total*o.price_total<0)
         UNION ALL
         SELECT 1 FROM (SELECT source, credit, SUM(CASE WHEN original=ANY($3::bigint[])
                                                   THEN -LEAST(price_total,0) ELSE 0 END) AS deducted
                        FROM credits GROUP BY source, credit) r
         JOIN account_move s ON s.id=r.source JOIN account_move c ON c.id=r.credit
         CROSS JOIN LATERAL (SELECT COALESCE(SUM(-LEAST(l.price_total,0)),0) AS deducted
                             FROM account_move_line l
                             WHERE l.move_id=s.id AND l.id=ANY($3::bigint[])) a
         GROUP BY s.id, s.amount_total, a.deducted
         HAVING SUM(abs(c.amount_total)+r.deducted)>abs(s.amount_total)+a.deducted
            OR bool_or(c.full_reversal_of_id IS NOT NULL AND c.amount_total<>s.amount_total)
         LIMIT 1",
        &[&sources,&ids,&advances],
    ).await?;
    if !exceeded.is_empty() {
        return Err(Error::user(
            "The credit exceeds the original quantity or amount remaining after other credits. Review the linked lines and try again.",
        ));
    }
    Ok(())
}
