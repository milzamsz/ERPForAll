// SPDX-License-Identifier: MIT OR Apache-2.0
//! Exact FIFO portions consumed by each CIP settlement, including signed refunds.
use super::db;
use erp_addon_analytic::dimensions::{parse_distribution, split_currency};
use erp_sdk::prelude::*;
use std::collections::BTreeMap;

/// Lower/upper offsets in the absolute value of an original cost item. Reversing an older
/// partial settlement frees its own interval, including the currency rounding at each end.
#[model(
    name = "account.asset.settlement.component",
    inherit = [crate::feature_gates::AccountingFeatureMixin],
    description = "CIP Settlement Source Portion",
    order = "id",
    company_access = direct(field = "company_id", branch = "exact", empty = "deny")
)]
pub struct SettlementComponent {
    #[field(
        many2one,
        comodel = "account.asset.settlement",
        required = true,
        index = true,
        ondelete = "cascade"
    )]
    pub settlement_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "account.asset.cip.line",
        index = true,
        ondelete = "set null"
    )]
    pub component_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "account.move.line",
        ondelete = "set null",
        string = "Source journal item"
    )]
    pub move_line_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "res.company",
        required = true,
        index = true,
        ondelete = "restrict"
    )]
    pub company_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "res.currency",
        required = true,
        ondelete = "restrict"
    )]
    pub currency_id: Option<RecId>,
    #[field(monetary, required = true, currency_field = "currency_id")]
    pub amount_from: Decimal,
    #[field(monetary, required = true, currency_field = "currency_id")]
    pub amount_to: Decimal,
}
#[methods(SettlementComponent, addon = "account")]
impl SettlementComponent {}

type Range = (Decimal, Decimal);
fn allocate_open_ranges(
    gross: Decimal,
    settled: Decimal,
    occupied: &[Range],
    requested: Decimal,
) -> Result<Vec<Range>> {
    let known: Decimal = occupied.iter().map(|&(a, b)| b - a).sum();
    // Pre-upgrade settlements consumed the original FIFO prefix and have no per-document records.
    let mut start = settled - known;
    if start < Decimal::ZERO || requested < Decimal::ZERO || settled + requested > gross {
        return Err(Error::invariant("Inconsistent CIP source balance."));
    }
    let mut taken = Vec::new();
    let mut remaining = requested;
    for &(lower, upper) in occupied.iter().chain(std::iter::once(&(gross, gross))) {
        if lower < start || upper < lower || upper > gross {
            return Err(Error::invariant("Overlapping CIP settlement portions."));
        }
        let amount = remaining.min(lower - start);
        if amount > Decimal::ZERO {
            taken.push((start, start + amount));
            remaining -= amount;
        }
        start = upper;
    }
    if !remaining.is_zero() {
        return Err(Error::invariant(
            "CIP component portions do not cover the amount to settle.",
        ));
    }
    Ok(taken)
}

pub(super) async fn consume(
    tx: &mut Transaction,
    cip: i64,
    settlement: i64,
    uid: i64,
    date: Date,
    total: Decimal,
    rounding: Decimal,
) -> Result<BTreeMap<Vec<i64>, Decimal>> {
    let mut occupied: BTreeMap<i64, Vec<Range>> = BTreeMap::new();
    let existing = tx
        .query(
            "SELECT p.component_id, p.amount_from, p.amount_to
         FROM account_asset_settlement_component p
         JOIN account_asset_settlement s ON s.id = p.settlement_id
         WHERE s.cip_asset_id = $1 AND s.state = 'posted'
         ORDER BY p.component_id, p.amount_from",
            &[&cip],
        )
        .await?;
    for row in existing {
        let id = row.try_get(0).map_err(db)?;
        let range = (row.try_get(1).map_err(db)?, row.try_get(2).map_err(db)?);
        occupied.entry(id).or_default().push(range);
    }
    let rows = tx
        .query(
            "SELECT c.id,c.amount,c.settled_amount,l.analytic_account_id,l.analytic_distribution
        FROM account_asset_cip_line c LEFT JOIN account_move_line l ON l.id=c.move_line_id
        WHERE c.asset_id=$1 AND c.amount<>c.settled_amount AND c.date<=$2
        ORDER BY (c.amount-c.settled_amount<0) DESC,c.date,c.id FOR UPDATE OF c",
            &[&cip, &date],
        )
        .await?;
    let mut credits = BTreeMap::new();
    let mut remainder = total;
    for row in rows {
        let id: i64 = row.try_get(0).map_err(db)?;
        let gross: Decimal = row.try_get(1).map_err(db)?;
        let settled: Decimal = row.try_get(2).map_err(db)?;
        let open = gross - settled;
        // Credits come first. Take each in full, even if later credits and costs net to zero.
        // Only a positive cost can be split at the limit of a partial settlement.
        let requested = if open < Decimal::ZERO {
            open
        } else if remainder <= Decimal::ZERO {
            break;
        } else {
            remainder.min(open)
        };
        let raw: Option<erp_sdk::serde_json::Value> = row.try_get(4).map_err(db)?;
        let shares = parse_distribution(raw.as_ref(), row.try_get(3).map_err(db)?)?;
        let ranges = allocate_open_ranges(
            gross.abs(),
            settled.abs(),
            occupied.get(&id).map_or(&[], Vec::as_slice),
            requested.abs(),
        )?;
        let sign = if gross < Decimal::ZERO {
            -Decimal::ONE
        } else {
            Decimal::ONE
        };
        for (lower, upper) in ranges {
            if shares.is_empty() {
                *credits.entry(Vec::new()).or_default() += sign * (upper - lower);
            } else {
                let from = split_currency(lower, &shares, rounding)?;
                let to = split_currency(upper, &shares, rounding)?;
                for ((share, a), b) in shares.iter().zip(from).zip(to) {
                    *credits.entry(share.accounts.clone()).or_default() += sign * (b - a);
                }
            }
            tx.execute(
                "INSERT INTO account_asset_settlement_component
                 (settlement_id, component_id, move_line_id, company_id, currency_id,
                  amount_from, amount_to, create_uid, write_uid, create_date, write_date)
                 SELECT $1, c.id, c.move_line_id, c.company_id, c.currency_id, $3, $4, $5, $5,
                        now() AT TIME ZONE 'utc', now() AT TIME ZONE 'utc'
                 FROM account_asset_cip_line c WHERE c.id = $2",
                &[&settlement, &id, &lower, &upper, &uid],
            )
            .await?;
        }
        tx.execute(
            "UPDATE account_asset_cip_line SET settled_amount = settled_amount + $2,
             write_uid = $3, write_date = now() AT TIME ZONE 'utc' WHERE id = $1",
            &[&id, &requested, &uid],
        )
        .await?;
        remainder -= requested;
    }
    if !remainder.is_zero() {
        return Err(Error::validation(
            "The open CIP components do not cover this settlement.",
        ));
    }
    tx.invalidate_model(
        "account.asset.cip.line",
        Some(&["settled_amount", "unsettled_amount"]),
    )
    .await?;
    Ok(credits)
}

pub(super) async fn restore(
    tx: &mut Transaction,
    cip: i64,
    settlement: i64,
    uid: i64,
    total: Decimal,
) -> Result<()> {
    let portions = tx
        .query(
            "SELECT c.id, sign(c.amount) * p.applied FROM account_asset_cip_line c
         JOIN (SELECT component_id, SUM(amount_to - amount_from) AS applied
               FROM account_asset_settlement_component WHERE settlement_id = $1
               GROUP BY component_id) p ON p.component_id = c.id
         WHERE c.asset_id = $2 ORDER BY c.id FOR UPDATE OF c",
            &[&settlement, &cip],
        )
        .await?;
    let legacy = portions.is_empty();
    let rows = if legacy {
        // Historical documents retain the former LIFO convention. Modern portions belong
        // to identifiable settlements and must remain available to their original reversal.
        tx.query(
            "SELECT c.id, c.settled_amount - sign(c.amount) * COALESCE(x.amount, 0)
             FROM account_asset_cip_line c LEFT JOIN LATERAL (
                SELECT SUM(p.amount_to - p.amount_from) AS amount
                FROM account_asset_settlement_component p
                JOIN account_asset_settlement s ON s.id = p.settlement_id
                WHERE p.component_id = c.id AND s.state = 'posted') x ON true
             WHERE c.asset_id = $1 AND c.settled_amount <> 0
             ORDER BY (c.amount < 0) DESC, c.date DESC, c.id DESC FOR UPDATE OF c",
            &[&cip],
        )
        .await?
    } else {
        portions
    };
    let mut remaining = total;
    for row in rows {
        let id: i64 = row.try_get(0).map_err(db)?;
        let portion: Decimal = row.try_get(1).map_err(db)?;
        let undo = if legacy {
            portion.min(remaining)
        } else {
            portion
        };
        if !undo.is_zero() {
            tx.execute(
                "UPDATE account_asset_cip_line SET settled_amount = settled_amount - $2,
                 write_uid = $3, write_date = now() AT TIME ZONE 'utc' WHERE id = $1",
                &[&id, &undo, &uid],
            )
            .await?;
            remaining -= undo;
        }
    }
    if !remaining.is_zero() {
        return Err(Error::invariant(
            "The settlement total differs from its original CIP components.",
        ));
    }
    tx.invalidate_model(
        "account.asset.cip.line",
        Some(&["settled_amount", "unsettled_amount"]),
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_reversed_partial_reuses_the_same_rounding_intervals() -> Result<()> {
        let d = Decimal::from;
        assert_eq!(
            allocate_open_ranges(d(10), d(3), &[(d(2), d(4)), (d(6), d(7))], d(5))?,
            [(d(0), d(2)), (d(4), d(6)), (d(7), d(8))]
        );
        // Two legacy units occupy the prefix before the identified settlement.
        assert_eq!(
            allocate_open_ranges(d(10), d(4), &[(d(4), d(6))], d(3))?,
            [(d(2), d(4)), (d(6), d(7))]
        );
        Ok(())
    }
}
