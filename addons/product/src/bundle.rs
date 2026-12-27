// SPDX-License-Identifier: MIT OR Apache-2.0
//! The commercial bundle definition shared by quotations, warehouse operations and registers.

use crate::{ProductProduct, ProductTemplate};
use erp_sdk::Operation;
use erp_sdk::money::{ExactRatio, Increment, RoundingMode};
use erp_sdk::prelude::*;
use erp_sdk::serde_json::{Value as Json, json};
use std::collections::BTreeSet;

/// One required position in a recipe. Its default SKU alone defines a fixed position;
/// an optional catalog choice group supplies additional permitted variants.
#[model(
    name = "product.bundle.slot", description = "Bundle Component",
    order = "sequence, id", company_access = parent(edge = "product_tmpl_id"),
    constraints = [
        ("_qty_positive", "CHECK(quantity > 0)", "Bundle component quantity must be positive."),
        ("_weight_valid", "CHECK(allocation_weight >= 0)", "Allocation weight must be nonnegative.")
    ]
)]
pub struct BundleSlot {
    /// Bundle recipe owner.
    #[field(
        many2one,
        comodel = "product.template",
        required = true,
        index = true,
        ondelete = "cascade"
    )]
    pub product_tmpl_id: Option<RecId>,
    /// Label used in the Sales and POS selector.
    #[field(char, required = true, translate = true)]
    pub name: Option<Arc<str>>,
    /// Stable ordering within the transaction snapshot.
    #[field(integer, default = 10)]
    pub sequence: i32,
    /// Quantity needed for one complete bundle.
    #[field(float, digits = "Product Unit", default = 1, required = true)]
    pub quantity: Decimal,
    /// Product supplied when the customer accepts the default.
    #[field(
        many2one,
        comodel = "product.product",
        required = true,
        index = true,
        ondelete = "restrict",
        string = "Default Product"
    )]
    pub default_product_id: Option<RecId>,
    /// Components are picked in their common inventory unit.
    #[field(
        many2one,
        comodel = "uom.uom",
        related = "default_product_id.uom_id",
        string = "Unit"
    )]
    pub uom_id: Option<RecId>,
    /// Optional selectable substitutes.
    #[field(
        many2one,
        comodel = "product.combo",
        ondelete = "restrict",
        string = "Alternative Choices"
    )]
    pub combo_id: Option<RecId>,
    /// Relative unit price used when the default product has no suitable standalone price.
    #[field(float, digits = "Product Price", string = "Allocation Weight")]
    pub allocation_weight: Decimal,
}

/// Allocate a rounded transaction amount using cumulative exact proportions. This makes the
/// result deterministic, including for non-power-of-ten currency increments and zero weights.
///
/// # Errors
/// Rejects invalid rounding, negative weights, unrounded totals and an unallocatable amount.
pub fn allocate(total: Decimal, weights: &[Decimal], rounding: Decimal) -> Result<Vec<Decimal>> {
    let increment = Increment::new(rounding)?;
    let mode = RoundingMode::HalfAwayFromZero;
    if increment.quantize(total, mode)? != total {
        return Err(Error::validation(
            "Round the bundle total in the transaction currency before allocation.",
        ));
    }
    let mut sum = ExactRatio::zero();
    for weight in weights {
        if *weight < Decimal::ZERO {
            return Err(Error::validation(
                "Bundle allocation weights must be nonnegative.",
            ));
        }
        sum = sum.checked_add(&ExactRatio::from_decimal(*weight)?)?;
    }
    if sum.is_zero() {
        return if total.is_zero() {
            Ok(vec![Decimal::ZERO; weights.len()])
        } else {
            Err(Error::validation(
                "Set a component allocation weight when all standalone prices are zero.",
            ))
        };
    }
    let unit = ExactRatio::from_decimal(total)?.checked_div(&sum)?;
    let mut cumulative = ExactRatio::zero();
    let mut previous = Decimal::ZERO;
    let mut shares = Vec::with_capacity(weights.len());
    for weight in weights {
        cumulative = cumulative.checked_add(&ExactRatio::from_decimal(*weight)?)?;
        let end = unit.checked_mul(&cumulative)?.quantize(&increment, mode)?;
        shares.push(end - previous);
        previous = end;
    }
    Ok(shares)
}

/// The document lines (quantity, unit price) that bill `amount` for `quantity` units when a unit
/// price has the increment `price_step` and a line amount the increment `rounding`. One line when
/// a price gives the amount; otherwise the last unit takes the rest on its own line.
///
/// # Errors
/// Rejects invalid increments, a zero quantity and amounts outside the supported range.
pub fn split_price(
    amount: Decimal,
    quantity: Decimal,
    price_step: Decimal,
    rounding: Decimal,
) -> Result<Vec<(Decimal, Decimal)>> {
    let range = || Error::validation("Bundle amounts exceed the supported range.");
    let (step, money) = (Increment::new(price_step)?, Increment::new(rounding)?);
    let nearest = RoundingMode::HalfAwayFromZero;
    let units = quantity.abs();
    let total = if quantity < Decimal::ZERO {
        -amount
    } else {
        amount
    };
    let exact = total.checked_div(units).ok_or_else(range)?;
    let price = step.quantize(exact, nearest)?;
    let billed = |units: Decimal, price: Decimal| -> Result<Decimal> {
        Ok(money.quantize(units.checked_mul(price).ok_or_else(range)?, nearest)?)
    };
    if units <= Decimal::ONE || billed(units, price)? == total {
        return Ok(vec![(quantity, price)]);
    }
    // rounded down, so the last unit never costs less than the others
    let price = step.quantize(exact, RoundingMode::TowardZero)?;
    let others = units - Decimal::ONE;
    let last = total - billed(others, price)?;
    let sign = quantity / units;
    Ok(vec![(others * sign, price), (sign, last)])
}

pub(crate) async fn check_archive(env: &Env, tx: &mut Transaction, variants: &[i64]) -> Result<()> {
    if variants.is_empty() {
        return Ok(());
    }
    let env = env.sudo(true);
    for (model, field) in [
        ("product.combo.item", "product_id"),
        ("product.bundle.slot", "default_product_id"),
    ] {
        if env
            .records(model)?
            .search_count(tx, &Domain::field(field)?.in_(variants.to_vec()), Some(1))
            .await?
            > 0
        {
            return Err(Error::validation(
                "This product belongs to a combo, so it cannot be archived. Remove it from its combos first.",
            ));
        }
    }
    Ok(())
}

async fn number(rec: &Records, tx: &mut Transaction, field: &str) -> Result<Decimal> {
    match rec.cell(tx, field).await? {
        Cell::Decimal(d) => Ok(d),
        Cell::Null => Ok(Decimal::ZERO),
        _ => Err(Error::validation(format!(
            "Invalid bundle amount in {field}."
        ))),
    }
}

async fn text(rec: &Records, tx: &mut Transaction, field: &str) -> Result<String> {
    match rec.cell(tx, field).await? {
        Cell::Str(value) => Ok(value.to_string()),
        _ => Err(Error::validation(format!(
            "Configure {field} on the bundle."
        ))),
    }
}

// A rule hiding one component must never silently turn a complete recipe into a shorter one.
// Discover just the identities using the complete relation, then authorize them as the caller.
async fn complete_relation(rec: &Records, tx: &mut Transaction, field: &str) -> Result<Records> {
    let all = rec
        .with_env(rec.env().sudo(true))
        .with_context([("active_test", Value::Bool(false))]);
    let linked = all.related(tx, field).await?.with_env(rec.env().clone());
    linked.check_access(tx, Operation::Read).await?;
    Ok(linked)
}

async fn check_company(rec: &Records, tx: &mut Transaction, parent_company: &Cell) -> Result<()> {
    let company = rec.cell(tx, "company_id").await?;
    if company != Cell::Null && &company != parent_company {
        return Err(Error::validation(
            "Bundle components and choices must be shared or belong to the bundle company.",
        ));
    }
    Ok(())
}

async fn check_option(
    p: &Records,
    tx: &mut Transaction,
    company: &Cell,
    unit: &Cell,
    qty: Decimal,
) -> Result<()> {
    let template = p.related(tx, "product_tmpl_id").await?;
    check_company(&template, tx, company).await?;
    if p.cell(tx, "active").await? != Cell::Bool(true)
        || template.cell(tx, "active").await? != Cell::Bool(true)
        || template.cell(tx, "type").await? != Cell::Str("consu".into())
        || template.cell(tx, "is_prepacked_bundle").await? == Cell::Bool(true)
    {
        return Err(Error::validation(
            "Choose an active goods variant as a component. Nested bundles are unsupported.",
        ));
    }
    if template.cell(tx, "uom_id").await? != *unit {
        return Err(Error::validation(
            "Alternatives for the same bundle position must share their inventory unit.",
        ));
    }
    let uom = template.related(tx, "uom_id").await?;
    if qty <= Decimal::ZERO || uom.call::<_, Decimal>(tx, "round", (qty,)).await? != qty {
        return Err(Error::validation(
            "Use a positive component quantity representable in its inventory unit.",
        ));
    }
    Ok(())
}

async fn slot_definition(
    slot: &Records,
    tx: &mut Transaction,
    company: &Cell,
    prepacked: bool,
) -> Result<Json> {
    let base = complete_relation(slot, tx, "default_product_id").await?;
    let base_id = base.int()?;
    let unit = base.cell(tx, "uom_id").await?;
    let Cell::Id(unit_id) = unit else {
        return Err(Error::validation("Configure the component unit."));
    };
    let qty = number(slot, tx, "quantity").await?;
    check_option(&base, tx, company, &unit, qty).await?;
    if prepacked && base.cell(tx, "is_storable").await? != Cell::Bool(true) {
        return Err(Error::validation(
            "Enable inventory tracking on every prepacked component.",
        ));
    }
    let base_weight = number(slot, tx, "allocation_weight").await?;
    let mut options =
        vec![json!({"product_id":base_id,"extra":"0","weight":base_weight.to_string()})];
    let group = complete_relation(slot, tx, "combo_id").await?;
    if !group.is_empty() {
        if prepacked {
            return Err(Error::validation(
                "Use a separate prepacked SKU for each assembled configuration.",
            ));
        }
        check_company(&group, tx, company).await?;
        let mut seen = BTreeSet::new();
        for item in complete_relation(&group, tx, "combo_item_ids")
            .await?
            .iter()
        {
            let product = complete_relation(&item, tx, "product_id").await?;
            let id = product.int()?;
            if !seen.insert(id) {
                return Err(Error::validation(
                    "A bundle choice contains the same variant more than once.",
                ));
            }
            check_option(&product, tx, company, &unit, qty).await?;
            let extra = number(&item, tx, "extra_price").await?;
            let weight = number(&item, tx, "allocation_weight").await?;
            if extra < Decimal::ZERO || weight < Decimal::ZERO {
                return Err(Error::validation(
                    "Bundle surcharges and allocation weights must be nonnegative.",
                ));
            }
            if id == base_id {
                if !extra.is_zero() {
                    return Err(Error::validation(
                        "The default product cannot carry a substitution surcharge.",
                    ));
                }
                continue;
            }
            options.push(
                json!({"product_id":id,"extra":extra.to_string(),"weight":weight.to_string()}),
            );
        }
    }
    Ok(
        json!({"id":slot.int()?,"name":text(slot,tx,"name").await?,"qty":qty.to_string(),
        "uom_id":unit_id,"default_product_id":base_id,"options":options}),
    )
}

async fn definition(p: &Records, tx: &mut Transaction) -> Result<String> {
    p.ensure_one()?;
    p.check_access(tx, Operation::Read).await?;
    let template = p.related(tx, "product_tmpl_id").await?;
    let prepacked = template.cell(tx, "is_prepacked_bundle").await? == Cell::Bool(true);
    let kind = text(&template, tx, "type").await?;
    if !prepacked && kind != "combo" {
        return Ok("null".to_owned());
    }
    if prepacked && (kind != "consu" || template.cell(tx, "is_storable").await? != Cell::Bool(true))
    {
        return Err(Error::validation(
            "Enable inventory tracking on a prepacked goods SKU.",
        ));
    }
    let returns = text(&template, tx, "bundle_returns").await?;
    if prepacked && returns != "whole" {
        return Err(Error::validation(
            "Choose complete bundle returns for a prepacked SKU.",
        ));
    }
    let company = template.cell(tx, "company_id").await?;
    let mut slots = Vec::new();
    for slot in complete_relation(&template, tx, "bundle_slot_ids")
        .await?
        .iter()
    {
        slots.push(slot_definition(&slot, tx, &company, prepacked).await?);
    }
    if slots.is_empty() {
        return Err(Error::validation(
            "Configure at least one component before selling this bundle.",
        ));
    }
    Ok(
        json!({"version":1, "mode":if prepacked {"stock"} else {"pick"},
        "pricing":text(&template,tx,"bundle_pricing").await?, "returns":returns,"slots":slots})
        .to_string(),
    )
}

#[methods(ProductProduct, addon = "product")]
impl ProductProduct {
    /// Inventory and sales consumers validate and freeze the same definition.
    #[method]
    async fn _bundle_definition_v1(
        this: &RecordSet<ProductProduct>,
        tx: &mut Transaction,
    ) -> Result<String> {
        definition(this.as_records(), tx).await
    }

    /// Shared allocation for addons using model dispatch rather than a crate dependency.
    #[method]
    async fn _bundle_allocate_v1(
        _this: &RecordSet<ProductProduct>,
        _tx: &mut Transaction,
        total: Decimal,
        weights: Vec<Decimal>,
        rounding: Decimal,
    ) -> Result<Vec<Decimal>> {
        allocate(total, &weights, rounding)
    }

    /// Read a complete visible recipe to configure a quotation.
    #[method]
    #[rpc(effect = read)]
    async fn bundle_definition_v1(
        this: &RecordSet<ProductProduct>,
        tx: &mut Transaction,
    ) -> Result<String> {
        this.as_records()
            .call(tx, "_bundle_definition_v1", ())
            .await
    }
}

#[methods(BundleSlot, addon = "product")]
impl BundleSlot {
    #[constrains(
        "product_tmpl_id",
        "default_product_id",
        "quantity",
        "combo_id",
        "allocation_weight"
    )]
    async fn _check_bundle_slot(this: &RecordSet<BundleSlot>, tx: &mut Transaction) -> Result<()> {
        for slot in this.as_records().iter() {
            let owner = slot.related(tx, "product_tmpl_id").await?;
            let prepacked = owner.cell(tx, "is_prepacked_bundle").await? == Cell::Bool(true);
            if !prepacked && owner.cell(tx, "type").await? != Cell::Str("combo".into()) {
                return Err(Error::validation(
                    "Choose a combo or a prepacked SKU to define bundle contents.",
                ));
            }
            let company = owner.cell(tx, "company_id").await?;
            slot_definition(&slot, tx, &company, prepacked).await?;
        }
        Ok(())
    }
}

#[methods(ProductTemplate, addon = "product")]
impl ProductTemplate {
    #[constrains("type", "is_prepacked_bundle", "is_storable", "bundle_returns")]
    async fn _check_bundle_policy(
        this: &RecordSet<ProductTemplate>,
        tx: &mut Transaction,
    ) -> Result<()> {
        for template in this.as_records().iter() {
            if template.cell(tx, "is_prepacked_bundle").await? == Cell::Bool(true) {
                if template.cell(tx, "type").await? != Cell::Str("consu".into())
                    || template.cell(tx, "is_storable").await? != Cell::Bool(true)
                    || template.cell(tx, "bundle_returns").await? != Cell::Str("whole".into())
                {
                    return Err(Error::validation(
                        "A prepacked SKU must be tracked goods with complete bundle returns.",
                    ));
                }
            } else if template.cell(tx, "type").await? != Cell::Str("combo".into())
                && !template.related(tx, "bundle_slot_ids").await?.is_empty()
            {
                return Err(Error::validation(
                    "Remove bundle contents before switching to a regular product.",
                ));
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn allocations_conserve_currency_and_use_stable_order() -> Result<()> {
        let d = Decimal::from;
        assert_eq!(
            allocate(d(100), &[d(1), d(1), d(1), d(0)], d(1))?,
            vec![d(33), d(34), d(33), d(0)]
        );
        assert_eq!(
            allocate(Decimal::new(-15, 2), &[d(1), d(1)], Decimal::new(5, 2))?,
            vec![Decimal::new(-10, 2), Decimal::new(-5, 2)]
        );
        Ok(())
    }
    #[test]
    fn unit_prices_add_up_to_the_allocated_amount() -> Result<()> {
        let d = |value: &str| Decimal::from_str_exact(value).unwrap_or_default();
        let (cent, one) = (d("0.01"), Decimal::ONE);
        for (amount, quantity, rounding, lines) in [
            ("60", "3", cent, vec![("3", "20")]),
            (
                "200000",
                "3",
                cent,
                vec![("2", "66666.66"), ("1", "66666.68")],
            ),
            (
                "-200000",
                "-3",
                cent,
                vec![("-2", "66666.66"), ("-1", "66666.68")],
            ),
            // a currency without cents absorbs the rounding of the price
            ("200000", "3", one, vec![("3", "66666.67")]),
            ("10", "0.3", cent, vec![("0.3", "33.33")]),
            ("100", "2.5", cent, vec![("2.5", "40")]),
            ("100", "7.5", cent, vec![("6.5", "13.33"), ("1", "13.35")]),
            ("1.53", "300", cent, vec![("299", "0"), ("1", "1.53")]),
            ("0", "3", cent, vec![("3", "0")]),
        ] {
            let (amount, quantity) = (d(amount), d(quantity));
            let split = split_price(amount, quantity, cent, rounding)?;
            let expected: Vec<_> = lines.into_iter().map(|(q, p)| (d(q), d(p))).collect();
            assert_eq!(split, expected);
            let money = Increment::new(rounding)?;
            let mut billed = Decimal::ZERO;
            for (units, price) in &split {
                billed += money.quantize(units * price, RoundingMode::HalfAwayFromZero)?;
            }
            assert_eq!(billed, amount);
            assert_eq!(split.iter().map(|line| line.0).sum::<Decimal>(), quantity);
        }
        assert!(split_price(one, Decimal::ZERO, cent, cent).is_err());
        Ok(())
    }
    #[test]
    fn positive_price_needs_an_allocation_basis() {
        assert!(allocate(Decimal::ONE, &[Decimal::ZERO], Decimal::ONE).is_err());
        assert_eq!(
            allocate(Decimal::ZERO, &[Decimal::ZERO], Decimal::ONE).ok(),
            Some(vec![Decimal::ZERO])
        );
        assert!(allocate(Decimal::new(12, 1), &[Decimal::ONE], Decimal::ONE).is_err());
    }
}
