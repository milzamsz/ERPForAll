// SPDX-License-Identifier: MIT OR Apache-2.0
//! Plan parents first, then net all of each component's requirements in date order.
//! Stock and future receipts are consumed once, even when two parents share a component.
use erp_sdk::{
    money::{Increment, RoundingMode},
    prelude::*,
};
use std::collections::{BTreeMap, BTreeSet};

pub type Product = i64;
pub type Day = i32;

/// Dates count days from Thursday, 1970-01-01. MPS buckets begin on Mondays.
pub fn week_start(day: Day) -> Day {
    day - (day.rem_euclid(7) + 3).rem_euclid(7)
}

#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub struct Origin {
    pub model: &'static str,
    pub record: i64,
    pub path: String,
}
#[derive(Clone)]
pub struct Demand {
    pub day: Day,
    pub qty: Decimal,
    pub origin: Origin,
}
pub struct Rule {
    pub lead: i32,
    pub lot: Decimal,
    pub safety: Decimal,
    pub vendor: Option<i64>,
}
pub struct Revision {
    pub product: Product,
    pub batch: Decimal,
    pub from: Option<Day>,
    pub through: Option<Day>,
    pub lines: Vec<Ingredient>,
    pub secondary: Vec<Ingredient>,
}
pub struct Ingredient {
    pub product: Product,
    pub qty: Decimal,
    pub fixed: bool,
    pub phantom: Option<i64>,
}
#[derive(Default)]
pub struct Inputs {
    /// Nothing can be started, ordered or used before this day.
    pub today: Day,
    /// Decimals of a quantity that can be posted.
    pub digits: u32,
    pub rules: BTreeMap<Product, Rule>,
    pub revisions: BTreeMap<i64, Revision>,
    pub balances: BTreeMap<Product, Decimal>,
    pub receipts: BTreeMap<Product, Vec<(Day, Decimal)>>,
    pub needs: BTreeMap<Product, Vec<Demand>>,
}
#[derive(Debug, Eq, PartialEq)]
pub struct Proposal {
    pub product: Product,
    pub day: Day,
    pub start: Day,
    pub qty: Decimal,
    pub origin: Origin,
    pub bom: Option<i64>,
    pub vendor: Option<i64>,
}

fn precision() -> Error {
    Error::validation("Material planning exceeds decimal precision.")
}
pub fn forecast_remaining(forecast: Decimal, sold: Decimal) -> Result<Decimal> {
    Ok(forecast
        .checked_sub(sold)
        .ok_or_else(precision)?
        .max(Decimal::ZERO))
}
fn lot_size(required: Decimal, lot: Decimal) -> Result<Decimal> {
    if lot <= Decimal::ZERO {
        return Err(Error::validation("Planning lot size must be positive."));
    }
    required
        .checked_div(lot)
        .and_then(|v| v.ceil().checked_mul(lot))
        .ok_or_else(precision)
}
fn component_qty(line: &Ingredient, parent_qty: Decimal, batch: Decimal) -> Result<Decimal> {
    if batch <= Decimal::ZERO || parent_qty <= Decimal::ZERO || line.qty <= Decimal::ZERO {
        return Err(Error::validation(
            "Recipe yield and material quantities must be positive.",
        ));
    }
    if line.fixed {
        return Ok(line.qty);
    }
    line.qty
        .checked_mul(parent_qty)
        .and_then(|q| q.checked_div(batch))
        .ok_or_else(precision)
}

impl Inputs {
    /// The day on which work for a need has to start. Work that is late starts today.
    fn start(&self, need: Day, lead: i32) -> Result<Day> {
        Ok(need
            .checked_sub(lead)
            .ok_or_else(precision)?
            .max(self.today))
    }
    /// The quantity of a line in the precision with which a released order keeps it.
    fn planned_qty(&self, line: &Ingredient, units: Decimal, batch: Decimal) -> Result<Decimal> {
        let quantity = component_qty(line, units, batch)?;
        Ok(Increment::from_places(self.digits)?
            .quantize(quantity, RoundingMode::HalfAwayFromZero)?
            .max(Decimal::new(1, self.digits)))
    }
    fn effective_revision(&self, product: Product, day: Day) -> Result<Option<i64>> {
        let mut choices = self.revisions.iter().filter(|(_, r)| {
            r.product == product
                && r.from.is_none_or(|start| day >= start)
                && r.through.is_none_or(|end| day <= end)
        });
        let id = choices.next().map(|(&id, _)| id);
        if choices.next().is_some() {
            return Err(Error::validation(format!(
                "More than one revision is effective for product #{product} on {}.",
                Date::from_days(day)
            )));
        }
        Ok(id)
    }
    fn published(&self, product: Product, day: Day) -> Result<i64> {
        self.effective_revision(product, day)?.ok_or_else(|| {
            Error::validation(format!(
                "No published revision covers product #{product} on {}.",
                Date::from_days(day)
            ))
        })
    }

    pub fn ingredients(
        &self,
        id: i64,
        quantity: Decimal,
        day: Day,
    ) -> Result<Vec<(Product, Decimal)>> {
        // Each frame retains its ancestors to allow reuse of the same phantom in two branches.
        let mut pending = vec![(id, quantity, Vec::<i64>::new())];
        let mut amounts = BTreeMap::<Product, Decimal>::new();
        let mut expanded = 0usize;
        while let Some((id, units, mut path)) = pending.pop() {
            expanded += 1;
            if path.contains(&id) {
                return Err(Error::validation(
                    "Cyclic phantom recipe in manufacturing plan.",
                ));
            }
            if path.len() >= 64 || expanded > 100_000 {
                return Err(Error::validation(
                    "Recipe explosion exceeds the planning limit.",
                ));
            }
            let revision = self.revisions.get(&id).ok_or_else(|| {
                Error::validation("A phantom refers to an unpublished or missing recipe.")
            })?;
            if revision.from.is_some_and(|from| day < from)
                || revision.through.is_some_and(|until| day > until)
            {
                return Err(Error::validation(format!(
                    "Recipe #{id} is not effective on {}.",
                    Date::from_days(day)
                )));
            }
            path.push(id);
            for line in &revision.lines {
                if let Some(child) = line.phantom {
                    if self.revisions.get(&child).map(|r| r.product) != Some(line.product) {
                        return Err(Error::validation(
                            "The phantom revision does not match its component.",
                        ));
                    }
                    let qty = component_qty(line, units, revision.batch)?;
                    pending.push((child, qty, path.clone()));
                } else {
                    let qty = self.planned_qty(line, units, revision.batch)?;
                    let value = amounts.entry(line.product).or_default();
                    *value = value.checked_add(qty).ok_or_else(precision)?;
                }
            }
        }
        Ok(amounts.into_iter().collect())
    }
    pub fn secondary_outputs(&self, id: i64, units: Decimal) -> Result<Vec<(Product, Decimal)>> {
        let revision = self
            .revisions
            .get(&id)
            .ok_or_else(|| Error::invariant("Missing output revision."))?;
        revision
            .secondary
            .iter()
            .map(|line| Ok((line.product, self.planned_qty(line, units, revision.batch)?)))
            .collect()
    }
    fn product_order(&self) -> Result<Vec<Product>> {
        let mut edges = BTreeMap::<Product, BTreeSet<Product>>::new();
        let mut incoming = BTreeMap::<Product, usize>::new();
        // Only reachable revisions participate. An obsolete recipe must not introduce a
        // false dependency or cycle into an otherwise valid plan.
        let mut queue: Vec<_> = self
            .needs
            .iter()
            .flat_map(|(&p, needs)| needs.iter().map(move |n| (p, n.day, Vec::<Product>::new())))
            .collect();
        let mut seen = BTreeSet::new();
        while let Some((p, day, mut ancestors)) = queue.pop() {
            incoming.entry(p).or_default();
            if ancestors.contains(&p) || !seen.insert((p, day)) {
                continue;
            }
            if seen.len() > 100_000 || ancestors.len() >= 64 {
                return Err(Error::validation(
                    "Material dependency discovery exceeds the planning limit.",
                ));
            }
            let Some(rule) = self.rules.get(&p).filter(|r| r.vendor.is_none()) else {
                continue;
            };
            let start = self.start(day, rule.lead)?;
            // A product already covered by on-hand or scheduled supply needs no revision.
            // If its net demand is positive, proposals() reports the missing definition.
            let Some(id) = self.effective_revision(p, start)? else {
                continue;
            };
            let rev = &self.revisions[&id];
            ancestors.push(p);
            for (child, _) in self.ingredients(id, rev.batch, start)? {
                if edges.entry(p).or_default().insert(child) {
                    *incoming.entry(child).or_default() += 1;
                }
                queue.push((child, start, ancestors.clone()));
            }
            // Secondary output credits must be generated before their product is netted.
            // Credits alone do not create demand or trigger another recipe explosion.
            for (output, _) in self.secondary_outputs(id, rev.batch)? {
                if edges.entry(p).or_default().insert(output) {
                    *incoming.entry(output).or_default() += 1;
                }
            }
        }
        let mut ready: BTreeSet<_> = incoming
            .iter()
            .filter(|(_, n)| **n == 0)
            .map(|(&id, _)| id)
            .collect();
        let mut result = Vec::new();
        while let Some(id) = ready.pop_first() {
            result.push(id);
            for child in edges.get(&id).into_iter().flatten() {
                let count = incoming
                    .get_mut(child)
                    .ok_or_else(|| Error::invariant("Missing graph node."))?;
                *count -= 1;
                if *count == 0 {
                    ready.insert(*child);
                }
            }
        }
        if result.len() != incoming.len() {
            return Err(Error::validation(
                "A make rule creates a circular material requirement. Review the published bills of materials.",
            ));
        }
        Ok(result)
    }
    pub fn proposals(mut self) -> Result<Vec<Proposal>> {
        let mut planned = Vec::new();
        for product in self.product_order()? {
            let mut needs = self.needs.remove(&product).unwrap_or_default();
            needs.sort_by(|a, b| (a.day, &a.origin).cmp(&(b.day, &b.origin)));
            let mut receipts = self.receipts.remove(&product).unwrap_or_default();
            receipts.sort_by_key(|r| r.0);
            let mut receipts = receipts.into_iter().peekable();
            // shortcut: supply is proposed per need, so a product without demand in the plan is not
            // filled up to its safety stock. Give the buffer a need of its own if users ask for that.
            let safety = self.rules.get(&product).map_or(Decimal::ZERO, |r| r.safety);
            let mut balance = self
                .balances
                .remove(&product)
                .unwrap_or_default()
                .checked_sub(safety)
                .ok_or_else(precision)?;
            for need in needs {
                // An overdue need and an overdue receipt both count today.
                let day = need.day.max(self.today);
                while let Some((_, qty)) = receipts.next_if(|r| r.0 <= day) {
                    balance = balance.checked_add(qty).ok_or_else(precision)?;
                }
                balance = balance.checked_sub(need.qty).ok_or_else(precision)?;
                if balance >= Decimal::ZERO {
                    continue;
                }
                let r = self.rules.get(&product).ok_or_else(|| {
                    Error::validation(format!(
                        "Set a supply rule for product #{product} to cover its shortage on {}.",
                        Date::from_days(need.day)
                    ))
                })?;
                let quantity = lot_size(
                    Decimal::ZERO.checked_sub(balance).ok_or_else(precision)?,
                    r.lot,
                )?;
                let start = self.start(day, r.lead)?;
                let bom = if r.vendor.is_none() {
                    Some(self.published(product, start)?)
                } else {
                    None
                };
                balance = balance.checked_add(quantity).ok_or_else(precision)?;
                if let Some(id) = bom {
                    for (output, qty) in self.secondary_outputs(id, quantity)? {
                        self.receipts.entry(output).or_default().push((day, qty));
                    }
                    for (child, qty) in self.ingredients(id, quantity, start)? {
                        self.needs.entry(child).or_default().push(Demand {
                            day: start,
                            qty,
                            origin: Origin {
                                path: format!("{} → make #{product}", need.origin.path),
                                ..need.origin.clone()
                            },
                        });
                    }
                }
                planned.push(Proposal {
                    product,
                    qty: quantity,
                    day,
                    start,
                    origin: need.origin,
                    bom,
                    vendor: r.vendor,
                });
            }
        }
        Ok(planned)
    }
}
