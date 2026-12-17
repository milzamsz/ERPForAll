// SPDX-License-Identifier: MIT OR Apache-2.0
use super::*;
use erp_addon_base::money::CURRENCY_ROUNDING_MODE;
use erp_sdk::money::Increment;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug)]
pub(crate) struct Owner {
    pub partner: i64,
    pub company: Option<i64>,
    pub share: Decimal,
    pub withholding: Decimal,
}

pub(crate) struct Portion<'a> {
    pub owner: &'a Owner,
    pub gross: Decimal,
    pub tax: Decimal,
}

fn precision() -> Error {
    Error::validation("Dividend amount exceeds the supported precision.")
}

pub(crate) fn validate(owners: &[Owner]) -> Result<()> {
    let mut total = Decimal::ZERO;
    let mut partners = BTreeSet::new();
    let mut companies = BTreeSet::new();
    for owner in owners {
        if !partners.insert(owner.partner) || owner.company.is_some_and(|id| !companies.insert(id))
        {
            return Err(Error::validation(
                "A shareholder cannot occur twice in the same register.",
            ));
        }
        if owner.share <= Decimal::ZERO
            || owner.share > Decimal::from(100)
            || owner.withholding < Decimal::ZERO
            || owner.withholding > Decimal::from(100)
            || owner.share.normalize().scale() > 6
            || owner.withholding.normalize().scale() > 6
        {
            return Err(Error::validation(
                "Check ownership and withholding rates. Use up to six decimal places.",
            ));
        }
        total = total.checked_add(owner.share).ok_or_else(precision)?;
    }
    if total != Decimal::from(100) {
        return Err(Error::validation(format!(
            "Ownership must total exactly 100%. Current total is {total}%."
        )));
    }
    Ok(())
}

/// Largest remainder in whole currency increments. Partner IDs break ties independently
/// of insertion order. All integer conversions are exact before any remainder is awarded.
pub(crate) fn allocate<'a>(
    owners: &'a [Owner],
    amount: Decimal,
    inc: &Increment,
) -> Result<Vec<Portion<'a>>> {
    validate(owners)?;
    if amount < Decimal::ZERO || !inc.contains(amount)? {
        return Err(Error::validation(
            "The dividend must be a whole number of currency increments.",
        ));
    }
    let step = inc.as_decimal();
    let units =
        i128::try_from(amount.checked_div(step).ok_or_else(precision)?).map_err(|_| precision())?;
    let mut parts = Vec::with_capacity(owners.len());
    let mut left = units;
    for owner in owners {
        let weight =
            i128::try_from(owner.share * Decimal::from(1_000_000)).map_err(|_| precision())?;
        let product = units.checked_mul(weight).ok_or_else(precision)?;
        let count = product / 100_000_000;
        left -= count;
        parts.push((product % 100_000_000, owner, count));
    }
    parts.sort_unstable_by_key(|(remainder, owner, _)| {
        (std::cmp::Reverse(*remainder), owner.partner)
    });
    let extra = usize::try_from(left).map_err(|_| precision())?;
    parts
        .into_iter()
        .enumerate()
        .map(|(i, (_, owner, n))| {
            let count = Decimal::try_from_i128_with_scale(n + i128::from(i < extra), 0)
                .map_err(|_| precision())?;
            let gross = count.checked_mul(step).ok_or_else(precision)?;
            let tax = inc.quantize(
                gross
                    .checked_mul(owner.withholding / Decimal::from(100))
                    .ok_or_else(precision)?,
                CURRENCY_ROUNDING_MODE,
            )?;
            Ok(Portion { owner, gross, tax })
        })
        .collect()
}

pub(crate) type Network = BTreeMap<i64, Vec<Owner>>;

/// Resolve a possibly shared graph from the issuer upward. An intermediate owner is
/// expanded once, after all paths to it have contributed. This creates no payables.
pub(crate) fn interests(
    network: &Network,
    issuer: i64,
    amount: Decimal,
    inc: &Increment,
) -> Result<BTreeMap<i64, (Decimal, Decimal)>> {
    let mut incoming: BTreeMap<i64, usize> = network.keys().map(|&id| (id, 0)).collect();
    for owner in network.values().flatten() {
        if let Some(id) = owner.company {
            *incoming
                .get_mut(&id)
                .ok_or_else(|| Error::validation("A group company is missing its register."))? += 1;
        }
    }
    let mut pending = vec![issuer];
    let mut amounts = BTreeMap::from([(issuer, (Decimal::from(100), amount))]);
    let mut result = BTreeMap::<i64, (Decimal, Decimal)>::new();
    let mut processed = 0;
    while let Some(id) = pending.pop() {
        if incoming.get(&id) != Some(&0) {
            return Err(Error::validation(
                "Circular ownership requires a separate review.",
            ));
        }
        let (pct, gross) = amounts
            .remove(&id)
            .ok_or_else(|| Error::invariant("Missing company amount."))?;
        let owners = network
            .get(&id)
            .ok_or_else(|| Error::validation("Missing shareholder register."))?;
        processed += 1;
        for p in allocate(owners, gross, inc)? {
            let entry = if let Some(next) = p.owner.company {
                let n = incoming
                    .get_mut(&next)
                    .ok_or_else(|| Error::invariant("Missing ownership link."))?;
                *n -= 1;
                if *n == 0 {
                    pending.push(next);
                }
                amounts.entry(next).or_default()
            } else {
                result.entry(p.owner.partner).or_default()
            };
            entry.0 += pct * (p.owner.share / Decimal::from(100));
            entry.1 += p.gross;
        }
    }
    if processed != network.len() {
        return Err(Error::validation(
            "Circular ownership requires a separate review.",
        ));
    }
    Ok(result)
}

#[cfg(test)]
mod tests;
