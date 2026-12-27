// SPDX-License-Identifier: MIT OR Apache-2.0
//! Inventory costs in the book currency. Every ratio stays exact until the currency
//! boundary. A final depletion takes the remaining booked amount, including rounding.
use erp_sdk::money::{ExactRatio, Increment, RoundingMode};
use erp_sdk::prelude::{Decimal, Error, Result};
use std::collections::{BTreeMap, BTreeSet};

const ROUNDING: RoundingMode = RoundingMode::HalfAwayFromZero;

/// Financial depletion policy for the primary ledger.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Method {
    MovingAverage,
    Fifo,
    Specific,
    Standard,
    PeriodicAverage,
}

impl Method {
    /// Read the persisted primary method ID.
    pub fn parse(id: &str) -> Result<Self> {
        match id {
            "average" => Ok(Self::MovingAverage),
            "fifo" => Ok(Self::Fifo),
            "specific" => Ok(Self::Specific),
            "standard" => Ok(Self::Standard),
            "periodic_average" => Ok(Self::PeriodicAverage),
            _ => Err(Error::validation(format!(
                "Unsupported financial costing method: {id}."
            ))),
        }
    }
}

/// The caller supplies only remaining units and remaining booked value.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub struct Layer {
    pub source_id: i64,
    pub quantity: Decimal,
    pub value: Decimal,
}

/// Units physically identified for a specific-cost issue.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub struct Selection {
    pub source_id: i64,
    pub quantity: Decimal,
}

#[derive(Debug, Eq, PartialEq)]
pub struct Receipt {
    pub inventory_value: Decimal,
    /// Actual less inventory value. Positive is an unfavourable purchase variance.
    pub variance: Decimal,
}

/// Cost assigned to an issue, plus the consumed layers for receipt-traced policies.
#[derive(Debug, Eq, PartialEq)]
pub struct Issue {
    pub value: Decimal,
    pub allocations: Vec<Layer>,
}

#[derive(Debug, Eq, PartialEq)]
pub struct PeriodClose {
    pub issue_value: Decimal,
    pub closing_value: Decimal,
    /// Final issue cost less already posted provisional issues.
    pub issue_adjustment: Decimal,
}

#[derive(Debug, Eq, PartialEq)]
pub struct CostAdjustment {
    pub inventory_value: Decimal,
    pub consumed_value: Decimal,
}

fn positive(name: &str, value: Decimal) -> Result<()> {
    if value <= Decimal::ZERO {
        return Err(Error::validation(format!("{name} must be positive.")));
    }
    Ok(())
}

fn nonnegative(name: &str, value: Decimal) -> Result<()> {
    if value < Decimal::ZERO {
        return Err(Error::validation(format!("{name} cannot be negative.")));
    }
    Ok(())
}

fn increment_for(amount: Decimal) -> Result<Increment> {
    Ok(Increment::new(amount)?)
}

fn booked(amount: Decimal, increment: &Increment) -> Result<()> {
    if increment.quantize(amount, ROUNDING)? != amount {
        return Err(Error::validation(
            "A booked value must be a multiple of its currency increment.",
        ));
    }
    Ok(())
}

fn sum(left: Decimal, right: Decimal) -> Result<Decimal> {
    let result = left.checked_add(right).ok_or_else(|| {
        Error::validation("Inventory amount exceeds the supported decimal range.")
    })?;
    // Decimal may reduce scale to make a large coefficient fit. Quantities and already
    // booked amounts must add exactly, including in currencies with fractional increments.
    if ExactRatio::from_decimal(result)?
        != ExactRatio::from_decimal(left)?.checked_add(&ExactRatio::from_decimal(right)?)?
    {
        return Err(Error::validation(
            "Inventory amount exceeds the supported decimal precision.",
        ));
    }
    Ok(result)
}

/// The share of an already booked total. A complete allocation always takes its residual.
fn share(part: Decimal, whole: Decimal, value: Decimal, increment: &Increment) -> Result<Decimal> {
    positive("Source quantity", whole)?;
    nonnegative("Allocation quantity", part)?;
    if part > whole {
        return Err(Error::validation(
            "The allocation exceeds the source's remaining quantity.",
        ));
    }
    booked(value, increment)?;
    if part == whole {
        return Ok(value);
    }
    Ok(ExactRatio::quotient(part, whole)?
        .checked_mul(&ExactRatio::from_decimal(value)?)?
        .quantize(increment, ROUNDING)?)
}

/// Receive inventory at the purchase value or at the approved standard on the receipt date.
/// The purchase amount is the extended cost for all received units in the book currency.
pub fn receipt(
    method: Method,
    qty: Decimal,
    actual_value: Decimal,
    standard_unit_cost: Option<Decimal>,
    increment: Decimal,
) -> Result<Receipt> {
    positive("Received quantity", qty)?;
    nonnegative("Actual receipt cost", actual_value)?;
    let increment = increment_for(increment)?;
    let actual = increment.quantize(actual_value, ROUNDING)?;
    let inventory_value =
        if method == Method::Standard {
            let standard = standard_unit_cost.ok_or_else(|| Error::validation(
            "Standard costing requires an approved unit cost effective on the receipt date."))?;
            nonnegative("Standard unit cost", standard)?;
            ExactRatio::from_decimal(qty)?
                .checked_mul(&ExactRatio::from_decimal(standard)?)?
                .quantize(&increment, ROUNDING)?
        } else {
            actual
        };
    Ok(Receipt {
        inventory_value,
        variance: sum(actual, -inventory_value)?,
    })
}

/// Consume only the selected pool (company/book/product and any financial dimensions).
/// For FIFO provide layers in effective receipt order, breaking ties by identity. Specific
/// identification takes only the caller's selected origins. Pooled methods use the current
/// booked pool; a standard change must revalue it before any movement under the new version.
pub fn issue(
    method: Method,
    qty: Decimal,
    on_hand_qty: Decimal,
    on_hand_value: Decimal,
    layers: &[Layer],
    selected: &[Selection],
    increment: Decimal,
) -> Result<Issue> {
    positive("Issued quantity", qty)?;
    nonnegative("On-hand quantity", on_hand_qty)?;
    nonnegative("On-hand cost", on_hand_value)?;
    if qty > on_hand_qty {
        return Err(Error::validation(
            "The issue would make the financial stock quantity negative.",
        ));
    }
    let increment = increment_for(increment)?;
    booked(on_hand_value, &increment)?;
    if !selected.is_empty() && method != Method::Specific {
        return Err(Error::validation(
            "Only specific costing accepts explicit receipt selections.",
        ));
    }
    if !matches!(method, Method::Fifo | Method::Specific) {
        let value = share(qty, on_hand_qty, on_hand_value, &increment)?;
        return Ok(Issue {
            value,
            allocations: Vec::new(),
        });
    }

    let mut by_id = BTreeMap::new();
    for layer in layers {
        if layer.source_id <= 0 || by_id.insert(layer.source_id, layer).is_some() {
            return Err(Error::validation(
                "A receipt layer requires a unique positive source ID.",
            ));
        }
        positive("Remaining receipt quantity", layer.quantity)?;
        nonnegative("Remaining receipt cost", layer.value)?;
        booked(layer.value, &increment)?;
    }
    let mut allocations = Vec::new();
    if method == Method::Fifo {
        let mut remaining = qty;
        for layer in layers {
            if remaining.is_zero() {
                break;
            }
            let take = remaining.min(layer.quantity);
            allocations.push(allocate_layer(layer, take, &increment)?);
            remaining = sum(remaining, -take)?;
        }
        if !remaining.is_zero() {
            return Err(Error::validation(
                "The FIFO receipt layers do not cover the issue.",
            ));
        }
    } else {
        let mut seen = BTreeSet::new();
        let mut assigned = Decimal::ZERO;
        for choice in selected {
            positive("Selected quantity", choice.quantity)?;
            if !seen.insert(choice.source_id) {
                return Err(Error::validation("Select each receipt layer only once."));
            }
            let layer = by_id.get(&choice.source_id).ok_or_else(|| {
                Error::validation("The selected receipt is outside the available valuation pool.")
            })?;
            allocations.push(allocate_layer(layer, choice.quantity, &increment)?);
            assigned = sum(assigned, choice.quantity)?;
        }
        if assigned != qty {
            return Err(Error::validation(
                "The identified receipt quantities must match the entire issue.",
            ));
        }
    }

    let value = allocations
        .iter()
        .try_fold(Decimal::ZERO, |total, a| sum(total, a.value))?;
    if value > on_hand_value || (qty == on_hand_qty && value != on_hand_value) {
        return Err(Error::validation(
            "The cost of the receipt layers does not reconcile to the inventory pool.",
        ));
    }
    Ok(Issue { value, allocations })
}

fn allocate_layer(layer: &Layer, qty: Decimal, increment: &Increment) -> Result<Layer> {
    Ok(Layer {
        source_id: layer.source_id,
        quantity: qty,
        value: share(qty, layer.quantity, layer.value, increment)?,
    })
}

/// Reverse the unreturned portion of the original issue or original allocation. Current
/// purchase price, current moving average and new standard prices do not enter this calculation.
pub fn return_issue(
    qty: Decimal,
    remaining_issue_qty: Decimal,
    remaining_issue_value: Decimal,
    increment: Decimal,
) -> Result<Decimal> {
    positive("Return quantity", qty)?;
    nonnegative("Unreturned issue value", remaining_issue_value)?;
    share(
        qty,
        remaining_issue_qty,
        remaining_issue_value,
        &increment_for(increment)?,
    )
}

/// Settle the weighted average for an open period. 'Available' includes opening stock and
/// net receipts. Prior-period returns enter as receipts at the original cost. The caller
/// distributes the resulting adjustment to original issue accounts and dimensions.
pub fn period_close(
    available_qty: Decimal,
    available_value: Decimal,
    issued_qty: Decimal,
    provisional_issue_value: Decimal,
    increment: Decimal,
) -> Result<PeriodClose> {
    nonnegative("Available quantity", available_qty)?;
    nonnegative("Available cost", available_value)?;
    nonnegative("Issued quantity", issued_qty)?;
    nonnegative("Provisional issue cost", provisional_issue_value)?;
    let increment = increment_for(increment)?;
    booked(available_value, &increment)?;
    booked(provisional_issue_value, &increment)?;
    if issued_qty.is_zero() && !provisional_issue_value.is_zero() {
        return Err(Error::validation(
            "A period without issues cannot have a provisional issue cost.",
        ));
    }
    let issue_value =
        if available_qty.is_zero() && available_value.is_zero() && issued_qty.is_zero() {
            Decimal::ZERO
        } else {
            share(issued_qty, available_qty, available_value, &increment)?
        };
    Ok(PeriodClose {
        issue_value,
        closing_value: sum(available_value, -issue_value)?,
        issue_adjustment: sum(issue_value, -provisional_issue_value)?,
    })
}

/// Required allowance less the existing allowance. A negative result releases a prior
/// write-down; the resulting carrying amount never exceeds the gross historical cost.
/// Inputs are extended totals for the units still held at the measurement date.
pub fn nrv_adjustment(
    cost_basis: Decimal,
    previous_allowance: Decimal,
    net_realisable_value: Decimal,
    increment: Decimal,
) -> Result<Decimal> {
    let increment = increment_for(increment)?;
    nonnegative("Gross cost", cost_basis)?;
    nonnegative("Existing NRV allowance", previous_allowance)?;
    if previous_allowance > cost_basis {
        return Err(Error::validation(
            "The existing allowance exceeds the gross carrying cost.",
        ));
    }
    booked(cost_basis, &increment)?;
    booked(previous_allowance, &increment)?;
    let recoverable = increment.quantize(
        net_realisable_value.max(Decimal::ZERO).min(cost_basis),
        ROUNDING,
    )?;
    sum(sum(cost_basis, -recoverable)?, -previous_allowance)
}

/// Split a late signed cost change on a receipt between its remaining and consumed units.
/// The balancing share receives any rounding residual.
pub fn cost_adjustment(
    receipt_qty: Decimal,
    remaining_qty: Decimal,
    delta_value: Decimal,
    increment: Decimal,
) -> Result<CostAdjustment> {
    let increment = increment_for(increment)?;
    let delta = increment.quantize(delta_value, ROUNDING)?;
    let inventory_value = share(remaining_qty, receipt_qty, delta, &increment)?;
    Ok(CostAdjustment {
        inventory_value,
        consumed_value: sum(delta, -inventory_value)?,
    })
}

#[cfg(test)]
mod tests;
