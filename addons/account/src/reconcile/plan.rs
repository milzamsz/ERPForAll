// SPDX-License-Identifier: MIT OR Apache-2.0
//! The pure part of reconciliation: which debit is matched with which credit for how much, and the
//! payment status an invoice reads from its residual and its matches. No database access.
//!
//! Pairing as observed in the reference (`_optimize_reconciliation_plan`,
//! `_prepare_reconciliation_amls`, 3005-3040): the items are taken
//! in the order due date (else date), amount in currency, balance, then grouped by partner when
//! several partners take part; debits and credits are walked side by side and each step matches the
//! smaller of the two open amounts. Our own implementation, in exact decimals.
//!
//! Two items in one foreign currency offset each other in that currency. What they are worth in the
//! company currency differs when they were booked at different rates: that is the exchange
//! difference of the match ([`Pair::exchange`]).

use std::collections::{BTreeMap, BTreeSet};

use erp_addon_base::money::CURRENCY_ROUNDING_MODE;
use erp_sdk::money::Increment;
use erp_sdk::prelude::*;

/// An item as the pairing sees it: its open amount (positive on a debit, negative on a credit) and
/// its sort keys.
#[derive(Debug, Clone)]
pub(crate) struct Open {
    pub id: i64,
    pub residual: Decimal,
    /// What is open in the foreign currency of the item; `None` in the company currency.
    pub foreign: Option<Decimal>,
    pub date: Date,
    pub due: Date,
    pub amount_currency: Decimal,
    pub balance: Decimal,
    pub partner: Option<i64>,
}

/// One match to create.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Pair {
    pub debit: i64,
    pub credit: i64,
    /// In the company currency.
    pub amount: Decimal,
    /// In the currency of the debit item.
    pub debit_currency: Decimal,
    /// In the currency of the credit item.
    pub credit_currency: Decimal,
    /// What stays open in the company currency although the match settles it: positive on the debit
    /// item, negative on the credit item.
    pub exchange: Decimal,
}

/// What pairing foreign items needs to know besides the items.
#[derive(Debug)]
pub(crate) struct Rates {
    pub company: Increment,
    pub foreign: Increment,
    /// The open amount of a foreign item in the company currency on a later date.
    pub values: BTreeMap<(i64, Date), Decimal>,
}

impl Default for Rates {
    /// For items in the company currency, which nothing converts or rounds.
    fn default() -> Self {
        Self {
            company: Increment::unit(),
            foreign: Increment::unit(),
            values: BTreeMap::new(),
        }
    }
}

/// What is left of an item during the walk, or taken from it by one match; without sign.
#[derive(Debug, Clone, Copy)]
struct Amounts {
    company: Decimal,
    foreign: Option<Decimal>,
}

struct Side {
    id: i64,
    date: Date,
    whole: Amounts,
    left: Amounts,
}

impl Side {
    fn take(&mut self, taken: Amounts) {
        self.left.company -= taken.company;
        self.left.foreign = self
            .left
            .foreign
            .map(|left| left - taken.foreign.unwrap_or_default());
    }

    fn spent(&self) -> bool {
        self.left.company.is_zero() && self.left.foreign.unwrap_or_default().is_zero()
    }
}

/// The part of `of` that goes with `part` of `whole`: all of it once the whole is taken.
pub(crate) fn share(part: Decimal, whole: Decimal, of: Decimal, to: &Increment) -> Result<Decimal> {
    if part >= whole {
        return Ok(of);
    }
    let exact = of
        .checked_mul(part)
        .and_then(|product| product.checked_div(whole))
        .ok_or_else(|| Error::validation("The amounts of this match are too large."))?;
    Ok(to.quantize(exact, CURRENCY_ROUNDING_MODE)?.min(of))
}

/// Whether foreign items on one side and company-currency items on the other are worth the same in
/// the books, so that they close each other as booked.
fn offset_in_books(debits: &[Side], credits: &[Side]) -> bool {
    let all = |sides: &[Side], foreign: bool| {
        sides
            .iter()
            .all(|side| side.whole.foreign.is_some() == foreign)
    };
    let worth = |sides: &[Side]| -> Decimal { sides.iter().map(|side| side.whole.company).sum() };
    ((all(debits, true) && all(credits, false)) || (all(debits, false) && all(credits, true)))
        && worth(debits) == worth(credits)
}

/// What a match takes from `debit` and from `credit`; `None` when nothing of them offsets.
/// `booked`: the items close each other as booked ([`offset_in_books`]).
fn meet(
    debit: &Side,
    credit: &Side,
    rates: &Rates,
    booked: bool,
) -> Result<Option<(Amounts, Amounts)>> {
    let open = |side: &Side| side.left.foreign.filter(|left| !left.is_zero());
    if let (Some(d), Some(c)) = (open(debit), open(credit)) {
        let settled = d.min(c);
        let taken = |side: &Side, left: Decimal| -> Result<Amounts> {
            Ok(Amounts {
                company: share(settled, left, side.left.company, &rates.company)?,
                foreign: Some(settled),
            })
        };
        return Ok(Some((taken(debit, d)?, taken(credit, c)?)));
    }
    if !booked {
        if let Some(taken) = at_settlement(debit, credit, rates)? {
            return Ok(Some(taken));
        }
        if let Some((c, d)) = at_settlement(credit, debit, rates)? {
            return Ok(Some((d, c)));
        }
    }
    let amount = debit.left.company.min(credit.left.company);
    if amount.is_zero() {
        return Ok(None);
    }
    let taken = |left: Amounts| -> Result<Amounts> {
        Ok(Amounts {
            company: amount,
            foreign: left
                .foreign
                .map(|foreign| share(amount, left.company, foreign, &rates.foreign))
                .transpose()?,
        })
    };
    Ok(Some((taken(debit.left)?, taken(credit.left)?)))
}

/// What a match takes from the older item `foreign` and from the later item `home` in the company
/// currency: `home` pays the foreign amount it is worth on its own date. `None` when the two match
/// on what they are worth in the books: `home` is not the later one, or the amounts are equal.
fn at_settlement(foreign: &Side, home: &Side, rates: &Rates) -> Result<Option<(Amounts, Amounts)>> {
    let (Some(whole), Some(left), None) = (
        foreign.whole.foreign,
        foreign.left.foreign,
        home.left.foreign,
    ) else {
        return Ok(None);
    };
    let Some(worth) = rates.values.get(&(foreign.id, home.date)) else {
        return Ok(None);
    };
    let worth = share(left, whole, *worth, &rates.company)?;
    if worth.is_zero() || foreign.left.company == home.left.company {
        return Ok(None);
    }
    let settled = share(home.left.company, worth, left, &rates.foreign)?;
    if settled.is_zero() {
        return Ok(None);
    }
    Ok(Some((
        Amounts {
            company: share(settled, left, foreign.left.company, &rates.company)?,
            foreign: Some(settled),
        },
        Amounts {
            company: home.left.company.min(worth),
            foreign: None,
        },
    )))
}

/// The matches that settle `items` as far as they offset each other, in the reference's order.
pub(crate) fn pair(mut items: Vec<Open>, rates: &Rates) -> Result<Vec<Pair>> {
    items.sort_by(|a, b| {
        (a.due, a.amount_currency, a.balance, a.id).cmp(&(
            b.due,
            b.amount_currency,
            b.balance,
            b.id,
        ))
    });
    let partners: BTreeSet<Option<i64>> = items.iter().map(|i| i.partner).collect();
    if partners.len() > 1 {
        // stable: the order above holds inside each partner; no partner comes first
        items.sort_by_key(|i| i.partner);
    }
    let mut debits: Vec<Side> = Vec::new();
    let mut credits: Vec<Side> = Vec::new();
    for item in &items {
        let left = Amounts {
            company: item.residual.abs(),
            foreign: item.foreign.map(|foreign| foreign.abs()),
        };
        let side = Side {
            id: item.id,
            date: item.date,
            whole: left,
            left,
        };
        // an item can be open in its own currency only
        let sign = if item.residual.is_zero() {
            item.foreign.unwrap_or_default()
        } else {
            item.residual
        };
        if sign > Decimal::ZERO {
            debits.push(side);
        } else if sign < Decimal::ZERO {
            credits.push(side);
        }
    }
    let booked = offset_in_books(&debits, &credits);
    let mut pairs = Vec::new();
    let (mut d, mut c) = (0, 0);
    while let (Some(debit), Some(credit)) = (debits.get_mut(d), credits.get_mut(c)) {
        let Some((from_debit, from_credit)) = meet(debit, credit, rates, booked)? else {
            if debit.left.company.is_zero() {
                d += 1;
            } else {
                c += 1;
            }
            continue;
        };
        let amount = from_debit.company.min(from_credit.company);
        pairs.push(Pair {
            debit: debit.id,
            credit: credit.id,
            amount,
            debit_currency: from_debit.foreign.unwrap_or(amount),
            credit_currency: from_credit.foreign.unwrap_or(amount),
            exchange: from_debit.company - from_credit.company,
        });
        // each match exhausts the smaller side, possibly both
        debit.take(from_debit);
        credit.take(from_credit);
        if debit.spent() {
            d += 1;
        }
        if credit.spent() {
            c += 1;
        }
    }
    Ok(pairs)
}

/// What an invoice's matches say about it, for [`payment_state`].
#[derive(Debug, Default)]
pub(crate) struct Settlement {
    /// The kinds (`move_type`) of the other entries matched with its receivable or payable items.
    pub counterpart_types: BTreeSet<String>,
    /// Whether one of those entries belongs to a payment or a bank statement line.
    pub has_payment: bool,
}

/// The payment status of a posted invoice (reference `_compute_payment_state`,
/// observed): settled is paid, or reversed when only credit notes of
/// its kind (and plain entries) settled it; a residual with matches is partial; else not paid. The
/// "in payment" status of the reference resolves to paid here, as in the reference without its
/// accountant extension (plan decision L14).
pub(crate) fn payment_state(move_type: &str, settled: bool, matches: &Settlement) -> &'static str {
    let types = &matches.counterpart_types;
    if settled {
        if matches.has_payment || types.is_empty() {
            return "paid";
        }
        let only = |kinds: &[&str]| types.iter().all(|t| kinds.contains(&t.as_str()));
        let reversed = match move_type {
            "out_invoice" | "out_receipt" => {
                types.contains("out_refund") && only(&["out_refund", "entry"])
            }
            "in_invoice" | "in_receipt" => {
                types.contains("in_refund") && only(&["in_refund", "entry"])
            }
            "out_refund" | "in_refund" => only(&["entry"]),
            _ => false,
        };
        if reversed { "reversed" } else { "paid" }
    } else if types.is_empty() {
        "not_paid"
    } else {
        "partial"
    }
}

#[cfg(test)]
#[path = "tests/plan.rs"]
mod tests;
