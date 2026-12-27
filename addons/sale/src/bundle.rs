// SPDX-License-Identifier: MIT OR Apache-2.0
//! The accepted commercial composition of a quoted SKU. Catalog changes never rewrite a sale.

use std::collections::{BTreeMap, BTreeSet};

use erp_addon_base::money::CURRENCY_ROUNDING_MODE;
use erp_addon_product::pricelist::{CONVERTED_PLACES, convert_price};
use erp_sdk::money::{ExactRatio, Increment};
use erp_sdk::prelude::*;
use erp_sdk::serde_json;
use serde::{Deserialize, Serialize};

use crate::amounts::{self, Head};

mod configure;

#[derive(Deserialize)]
struct Definition {
    version: u32,
    mode: String,
    pricing: String,
    returns: String,
    slots: Vec<Slot>,
}

#[derive(Deserialize)]
struct Slot {
    id: i64,
    name: String,
    qty: Decimal,
    uom_id: i64,
    default_product_id: i64,
    options: Vec<OptionPrice>,
}

#[derive(Deserialize)]
struct OptionPrice {
    product_id: i64,
    extra: Decimal,
    weight: Decimal,
}

/// One chosen component at quotation time, including the commercial allocation basis.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Part {
    /// Identity of the original slot; repeated occurrences of one SKU remain distinguishable.
    pub slot: i64,
    /// Position label as printed on this quotation.
    pub slot_name: String,
    /// Standalone unit price and option surcharge in the order currency at quote time.
    pub standalone_unit_price: Decimal,
    /// Additional price for one selected component unit.
    pub extra: Decimal,
    /// Selected variant and stock unit.
    pub product: i64,
    /// Stock unit of the selected variant.
    pub unit: i64,
    /// Units per one package.
    pub qty: Decimal,
    /// Historical description for documents.
    pub name: String,
    /// Relative sales value of this slot, including quantity.
    pub weight: Decimal,
    /// Fiscal-position-mapped taxes at acceptance.
    pub taxes: Vec<i64>,
}

/// Persisted on the commercial line; consumed by Sales, billing and its stock bridge.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Snapshot {
    /// Version of this sales snapshot.
    pub version: u32,
    /// Pick components, or ship an assembled SKU.
    pub mode: String,
    /// Whether the quote used a parent price or summed its selected component prices.
    pub pricing: String,
    /// Whole-package or component returns.
    pub returns: String,
    /// Order currency increment used when allocating the accepted commercial price.
    pub rounding: Decimal,
    /// Actual component choices in catalog sequence.
    pub parts: Vec<Part>,
}

fn invalid(err: impl std::fmt::Display) -> Error {
    Error::validation(format!("Invalid sales bundle configuration: {err}"))
}

fn overflow() -> Error {
    Error::validation("The bundle price or quantity exceeds the supported range.")
}

pub(crate) fn mul(a: Decimal, b: Decimal) -> Result<Decimal> {
    a.checked_mul(b).ok_or_else(overflow)
}
fn add(a: Decimal, b: Decimal) -> Result<Decimal> {
    a.checked_add(b).ok_or_else(overflow)
}
pub(crate) fn relation(field: &Cell, name: &str) -> Result<i64> {
    amounts::id_of(field, name)?
        .ok_or_else(|| Error::validation(format!("Choose the bundle's {name}.")))
}

/// Decode a server-created snapshot. An absent snapshot is an ordinary order line.
pub fn snapshot(cell: &Cell) -> Result<Option<Snapshot>> {
    match cell {
        Cell::Null => Ok(None),
        Cell::Json(v) => serde_json::from_value((**v).clone())
            .map(Some)
            .map_err(invalid),
        _ => Err(invalid("invalid snapshot storage")),
    }
}

async fn definition(tx: &mut Transaction, product: &Records) -> Result<Option<Definition>> {
    let raw: String = product.call(tx, "_bundle_definition_v1", ()).await?;
    serde_json::from_str(&raw).map_err(invalid)
}

fn choices(cell: &Cell) -> Result<BTreeMap<i64, i64>> {
    match cell {
        Cell::Null => Ok(BTreeMap::new()),
        Cell::Json(v) => serde_json::from_value((**v).clone()).map_err(invalid),
        _ => Err(invalid("expected a map from slot IDs to product IDs")),
    }
}

async fn quote(
    tx: &mut Transaction,
    line: &Records,
    head: &Head,
    def: Definition,
    picks: &BTreeMap<i64, i64>,
) -> Result<(Snapshot, Decimal)> {
    if def.version != 1 || def.slots.is_empty() {
        return Err(invalid("empty or unsupported recipe"));
    }
    let env = line.env().with_company(head.company)?;
    let parent = line.related(tx, "product_id").await?.with_env(env.clone());
    let parent_unit = relation(&parent.cell(tx, "uom_id").await?, "unit")?;
    if line.cell(tx, "product_uom_id").await? != Cell::Id(parent_unit) {
        return Err(invalid("use the package's sales unit"));
    }
    let count = amounts::number(&line.cell(tx, "product_uom_qty").await?, "quantity")?;
    if count <= Decimal::ZERO || !count.fract().is_zero() {
        return Err(invalid("sell a positive whole number of packages"));
    }
    let product = parent.int()?;
    let currency = relation(&parent.cell(tx, "currency_id").await?, "currency")?;
    let mut price = if def.pricing == "parent" {
        amounts::exact_price_of(tx, &env, head, product, count, parent_unit).await?
    } else {
        ExactRatio::zero()
    };
    let precision = amounts::price_increment(tx, &env).await?;
    let mut parts = Vec::new();
    let mut seen = BTreeSet::new();
    for slot in def.slots {
        seen.insert(slot.id);
        let pid = *picks.get(&slot.id).unwrap_or(&slot.default_product_id);
        let opt = slot
            .options
            .iter()
            .find(|o| o.product_id == pid)
            .ok_or_else(|| invalid(format!("choose an available option for {}", slot.name)))?;
        let item = env.records("product.product")?.browse([pid])?;
        // Only the package price is rounded: a price rounded per piece would multiply its error by
        // the pieces of the slot.
        let unit_price =
            amounts::exact_price_of(tx, &env, head, pid, mul(slot.qty, count)?, slot.uom_id)
                .await?;
        let day = amounts::order_day(&env, head.date_order)?;
        let exchange = async |tx: &mut Transaction, amount: Decimal| {
            convert_price(&env, tx, amount, currency, head.currency, head.company, day).await
        };
        let extra = exchange(tx, opt.extra).await?;
        let weight = if opt.weight > Decimal::ZERO {
            exchange(tx, opt.weight).await?
        } else {
            let places = Increment::from_places(CONVERTED_PLACES)?;
            unit_price
                .quantize(&places, CURRENCY_ROUNDING_MODE)?
                .normalize()
        };
        let mut component = ExactRatio::from_decimal(extra)?;
        if def.pricing == "components" {
            component = component.checked_add(&unit_price)?;
        }
        let component = component.checked_mul(&ExactRatio::from_decimal(slot.qty)?)?;
        price = price.checked_add(&component)?;
        let name = match item.cell(tx, "display_name").await? {
            Cell::Str(name) => name.to_string(),
            _ => return Err(invalid("missing component name")),
        };
        let taxes = amounts::taxes_of(tx, &env, head, Some(pid))
            .await?
            .into_iter()
            .map(RecId::get)
            .collect();
        parts.push(Part {
            slot: slot.id,
            slot_name: slot.name,
            standalone_unit_price: unit_price.quantize(&precision, CURRENCY_ROUNDING_MODE)?,
            extra: precision.quantize(extra, CURRENCY_ROUNDING_MODE)?,
            product: pid,
            unit: slot.uom_id,
            qty: slot.qty,
            name,
            weight: mul(slot.qty, weight)?,
            taxes,
        });
    }
    if picks.keys().any(|id| !seen.contains(id)) {
        return Err(invalid("the selected slot is outside this package"));
    }
    Ok((
        Snapshot {
            version: 1,
            mode: def.mode,
            pricing: def.pricing,
            returns: def.returns,
            rounding: amounts::number(
                &env.records("res.currency")?
                    .browse([head.currency])?
                    .cell(tx, "rounding")
                    .await?,
                "currency rounding",
            )?,
            parts,
        },
        price.quantize(&precision, CURRENCY_ROUNDING_MODE)?,
    ))
}

/// Mark only packages on the confirming orders. Older quotations without a recipe snapshot
/// require an explicit recalculation by the seller before acceptance.
pub(crate) async fn seal(tx: &mut Transaction, orders: &Records) -> Result<()> {
    let rows=tx.query("SELECT l.id, l.bundle_snapshot IS NOT NULL FROM sale_order_line l
        JOIN product_product p ON p.id=l.product_id JOIN product_template t ON t.id=p.product_tmpl_id
        WHERE l.order_id=ANY($1) AND (l.bundle_snapshot IS NOT NULL OR t.type='combo' OR t.is_prepacked_bundle)
        ORDER BY l.id FOR UPDATE OF l", &[&orders.ids()]).await?;
    let mut ids = Vec::new();
    for row in rows {
        if !row.try_get::<_, bool>(1).map_err(invalid)? {
            return Err(Error::user(
                "Use Update Prices on the quotation to review its package contents before confirming.",
            ));
        }
        ids.push(row.try_get::<_, i64>(0).map_err(invalid)?);
    }
    if !ids.is_empty() {
        let lines = orders.env().records("sale.order.line")?.browse(ids)?;
        lines.check_access(tx, erp_sdk::Operation::Write).await?;
        lines
            .write_base(
                tx,
                RawVals::new().set_cell("bundle_confirmed", Cell::Bool(true)),
            )
            .await?;
    }
    Ok(())
}

/// Batch the ordinary product case so importing many lines performs no recipe calls for them.
pub(crate) async fn update(tx: &mut Transaction, lines: &Records) -> Result<()> {
    if lines
        .cells(tx, "bundle_confirmed")
        .await?
        .contains(&Cell::Bool(true))
    {
        return Err(Error::user(
            "A confirmed package cannot be reconfigured. Create a new quotation for revised terms.",
        ));
    }
    let products = lines.related(tx, "product_id").await?;
    let kinds = products.cells(tx, "type").await?;
    let stocks = products.cells(tx, "is_prepacked_bundle").await?;
    let bundles: BTreeSet<i64> = products
        .ids()
        .into_iter()
        .zip(kinds)
        .zip(stocks)
        .filter_map(|((id, kind), stock)| {
            (matches!(kind,Cell::Str(s) if s.as_ref()=="combo") || stock == Cell::Bool(true))
                .then_some(id)
        })
        .collect();
    let skus = lines.cells(tx, "product_id").await?;
    let saved = lines.cells(tx, "bundle_snapshot").await?;
    let selections = lines.cells(tx, "bundle_choices").await?;
    for (((line, sku), past), selection) in lines.iter().zip(skus).zip(saved).zip(selections) {
        let picks = choices(&selection)?;
        if !matches!(sku, Cell::Id(id) if bundles.contains(&id)) {
            if !picks.is_empty() {
                return Err(invalid("choose a bundle before selecting components"));
            }
            if past != Cell::Null {
                clear(tx, &line).await?;
            }
            continue;
        }
        let order = line.related(tx, "order_id").await?;
        if !matches!(order.cell(tx,"state").await?,Cell::Str(s) if matches!(s.as_ref(),"draft"|"sent"))
        {
            return Err(Error::user("Configure packages on an open quotation."));
        }
        let head = amounts::head_for_onchange(tx, line.env(), &order)
            .await?
            .ok_or_else(|| invalid("choose a company first"))?;
        configure(tx, &line, &head, &picks).await?;
    }
    Ok(())
}

async fn clear(tx: &mut Transaction, line: &Records) -> Result<()> {
    line.write_base(
        tx,
        RawVals::new()
            .set_cell("bundle_configurable", Cell::Bool(false))
            .set_cell("bundle_component_taxes", Cell::Bool(false))
            .set_cell("bundle_snapshot", Cell::Null)
            .set_cell("bundle_contents", Cell::Null),
    )
    .await
}

pub(crate) async fn preview(
    tx: &mut Transaction,
    line: &Records,
    head: &Head,
    reset_choices: bool,
) -> Result<()> {
    let picks = if reset_choices {
        line.write_base(tx, RawVals::new().set_cell("bundle_choices", Cell::Null))
            .await?;
        BTreeMap::new()
    } else {
        choices(&line.cell(tx, "bundle_choices").await?)?
    };
    configure(tx, line, head, &picks).await
}

async fn configure(
    tx: &mut Transaction,
    line: &Records,
    head: &Head,
    picks: &BTreeMap<i64, i64>,
) -> Result<()> {
    let product = line
        .related(tx, "product_id")
        .await?
        .with_env(line.env().with_company(head.company)?);
    if product.is_empty()
        || (product.cell(tx, "type").await? != Cell::Str("combo".into())
            && product.cell(tx, "is_prepacked_bundle").await? != Cell::Bool(true))
    {
        if line.cell(tx, "bundle_snapshot").await? != Cell::Null {
            clear(tx, line).await?;
        }
        return Ok(());
    }
    let def = definition(tx, &product)
        .await?
        .ok_or_else(|| invalid("choose a bundle"))?;
    let configurable = def.slots.iter().any(|slot| slot.options.len() > 1);
    let (snapshot, price) = quote(tx, line, head, def, picks).await?;
    let summary = snapshot
        .parts
        .iter()
        .map(|p| format!("{} · {} × {}", p.slot_name, p.qty.normalize(), p.name))
        .collect::<Vec<_>>()
        .join("\n");
    let pick = snapshot.mode == "pick";
    let mut values = RawVals::new()
        .set_cell("bundle_configurable", Cell::Bool(configurable))
        .set_cell("bundle_component_taxes", Cell::Bool(pick))
        .set_cell("bundle_contents", Cell::Str(summary.into()))
        .set_cell("price_unit", Cell::Decimal(price))
        .set_cell("technical_price_unit", Cell::Decimal(price));
    if pick {
        let taxes: BTreeSet<_> = snapshot
            .parts
            .iter()
            .flat_map(|p| p.taxes.iter().copied())
            .collect();
        let records = line.env().records("account.tax")?.browse(taxes)?;
        values = values.set_commands("tax_ids", [Command::set(records.rec_ids().iter().copied())]);
    }
    values.insert(
        "bundle_snapshot".into(),
        Cell::Json(Arc::new(serde_json::to_value(snapshot).map_err(invalid)?)),
    );
    line.write_base(tx, values).await
}

/// `net`, the price of a package line less its discount, over the components.
pub(crate) fn part_amounts(
    data: &Snapshot,
    net: Decimal,
    rounding: Decimal,
) -> Result<Vec<Decimal>> {
    let weights: Vec<_> = data.parts.iter().map(|part| part.weight).collect();
    let rounded = erp_sdk::money::Increment::new(rounding)?
        .quantize(net, erp_sdk::money::RoundingMode::HalfAwayFromZero)?;
    erp_addon_product::bundle::allocate(rounded, &weights, rounding)
}

/// Allocated component prices, expressed per component unit before component-specific taxes.
pub(crate) fn unit_prices(
    data: &Snapshot,
    price: Decimal,
    discount: Decimal,
    count: Decimal,
    rounding: Decimal,
) -> Result<Vec<Decimal>> {
    if count <= Decimal::ZERO {
        return Err(invalid("package quantity must be positive"));
    }
    let net = mul(
        mul(price, count)?,
        Decimal::ONE - discount / Decimal::from(100),
    )?;
    part_amounts(data, net, rounding)?
        .into_iter()
        .zip(&data.parts)
        .map(|(amount, part)| {
            amount
                .checked_div(mul(part.qty, count)?)
                .ok_or_else(overflow)
        })
        .collect()
}

pub(crate) async fn amounts_for(
    tx: &mut Transaction,
    env: &Env,
    head: &Head,
    data: &Snapshot,
    price: Decimal,
    count: Decimal,
    discount: Decimal,
) -> Result<(Decimal, Decimal, Decimal)> {
    let prices = unit_prices(data, price, discount, count, data.rounding)?;
    let mut totals = (Decimal::ZERO, Decimal::ZERO, Decimal::ZERO);
    for (part, p) in data.parts.iter().zip(prices) {
        let (sub, tax, total) = amounts::line_amounts(
            tx,
            env,
            head.currency,
            p,
            mul(count, part.qty)?,
            Decimal::ZERO,
            &part.taxes,
        )
        .await?;
        totals = (
            add(totals.0, sub)?,
            add(totals.1, tax)?,
            add(totals.2, total)?,
        );
    }
    Ok(totals)
}

/// Return gross shipped and returned component quantities. Sales alone supports manual delivery;
/// the stock bridge overrides this method for direct deliveries.
use crate::SaleOrderLine;
#[methods(SaleOrderLine, addon = "sale")]
impl SaleOrderLine {
    #[method]
    async fn _bundle_shipping(
        this: &RecordSet<SaleOrderLine>,
        tx: &mut Transaction,
    ) -> Result<BTreeMap<i64, (Decimal, Decimal)>> {
        let line = this.ensure_one()?.as_records();
        let Some(snap) = snapshot(&line.cell(tx, "bundle_snapshot").await?)? else {
            return Ok(BTreeMap::new());
        };
        let packs = amounts::number(&line.cell(tx, "qty_delivered").await?, "delivered")?;
        snap.parts
            .iter()
            .map(|p| Ok((p.slot, (mul(packs, p.qty)?, Decimal::ZERO))))
            .collect()
    }

    #[method]
    #[rpc(effect=read)]
    async fn action_configure_bundle(
        this: &RecordSet<SaleOrderLine>,
        tx: &mut Transaction,
    ) -> Result<Value> {
        let line = this.ensure_one()?.as_records();
        line.check_access(tx, erp_sdk::Operation::Write).await?;
        if line.cell(tx, "bundle_confirmed").await? == Cell::Bool(true)
            || !matches!(line.related(tx,"order_id").await?.cell(tx,"state").await?,Cell::Str(s) if matches!(s.as_ref(),"draft"|"sent"))
        {
            return Err(Error::user("Choose components on an open quotation."));
        }
        let sku = line.related(tx, "product_id").await?;
        let def = definition(tx, &sku)
            .await?
            .ok_or_else(|| invalid("choose a package"))?;
        let slot = def
            .slots
            .iter()
            .find(|s| s.options.len() > 1)
            .ok_or_else(|| Error::user("This package has a fixed composition."))?;
        let picks = choices(&line.cell(tx, "bundle_choices").await?)?;
        let pid = picks.get(&slot.id).unwrap_or(&slot.default_product_id);
        Ok(Value::Json(Arc::new(
            serde_json::json!({"type":"ir.actions.act_window","name":"Configure package",
            "res_model":"sale.bundle.configure","target":"new","views":[[false,"form"]],
            "context":{"default_order_id":line.related(tx,"order_id").await?.int()?,"default_line_id":line.int()?,"default_slot_id":slot.id,"default_product_id":pid}}),
        )))
    }
}

fn remaining(
    policy: &str,
    ordered: Decimal,
    data: &Snapshot,
    stock: &BTreeMap<i64, (Decimal, Decimal)>,
    billed: &BTreeMap<i64, Decimal>,
) -> Result<Vec<Decimal>> {
    let mut packs = if policy == "delivery" {
        Decimal::MAX
    } else {
        ordered
    };
    let whole = data.returns == "whole";
    let mut returned_sets = Decimal::MAX;
    for p in &data.parts {
        let (sent, returned) = stock.get(&p.slot).copied().unwrap_or_default();
        let sets = |units: Decimal| {
            units
                .checked_div(p.qty)
                .map(|q| q.floor())
                .ok_or_else(overflow)
        };
        if policy == "delivery" {
            packs = packs.min(sets(sent)?);
        }
        if whole {
            returned_sets = returned_sets.min(sets(returned)?);
        }
    }
    // A whole-package return may span several shipments. Credit only complete sets.
    if whole {
        packs = packs.checked_sub(returned_sets).ok_or_else(overflow)?;
    }
    data.parts
        .iter()
        .map(|p| {
            let returned = if whole {
                Decimal::ZERO
            } else {
                stock.get(&p.slot).map_or(Decimal::ZERO, |q| q.1)
            };
            let target = (mul(packs, p.qty)? - returned).max(Decimal::ZERO);
            target
                .checked_sub(billed.get(&p.slot).copied().unwrap_or_default())
                .ok_or_else(overflow)
        })
        .collect()
}

/// Package-equivalent quantity for the billing indicator. Uneven returns remain visible until
/// their individual components have been credited.
pub(crate) fn pending_packages(data: &Snapshot, quantities: &[Decimal]) -> Result<Decimal> {
    let mut positive = Decimal::ZERO;
    let mut negative = Decimal::ZERO;
    for (part, qty) in data.parts.iter().zip(quantities) {
        let share = qty.checked_div(part.qty).ok_or_else(overflow)?;
        positive = positive.max(share);
        negative = negative.min(share);
    }
    Ok(if positive > Decimal::ZERO {
        positive
    } else {
        negative
    })
}

/// Billable commercial quantity per component, before deducting invoices or refunds.
pub(crate) async fn earned_quantities(
    tx: &mut Transaction,
    line: &Records,
    policy: &str,
    ordered: Decimal,
    data: &Snapshot,
) -> Result<Vec<Decimal>> {
    let stock: BTreeMap<i64, (Decimal, Decimal)> = line.call(tx, "_bundle_shipping", ()).await?;
    remaining(policy, ordered, data, &stock, &BTreeMap::new())
}

pub(crate) struct Balance {
    pub outstanding: Vec<Decimal>,
    pub billed: BTreeMap<i64, Decimal>,
    pub billed_amount: BTreeMap<i64, Decimal>,
}

pub(crate) async fn invoice_balance(
    tx: &mut Transaction,
    line: &Records,
    policy: &str,
    data: &Snapshot,
) -> Result<Balance> {
    let ordered = amounts::number(&line.cell(tx, "product_uom_qty").await?, "ordered")?;
    let key = line.ensure_one()?.rec_ids()[0];
    let Some(real) = key.as_real().or(key.origin()) else {
        return Ok(Balance {
            outstanding: remaining(policy, ordered, data, &BTreeMap::new(), &BTreeMap::new())?,
            billed: BTreeMap::new(),
            billed_amount: BTreeMap::new(),
        });
    };
    let persisted = line.browse([real.get()])?;
    let stock: BTreeMap<i64, (Decimal, Decimal)> =
        persisted.call(tx, "_bundle_shipping", ()).await?;
    let balances =
        crate::invoice_lineage::component_balances(tx, real.get(), data.rounding).await?;
    let mut billed = BTreeMap::new();
    let mut billed_amount = BTreeMap::new();
    for (slot, (qty, amount)) in balances {
        billed.insert(slot, qty);
        billed_amount.insert(slot, amount);
    }
    Ok(Balance {
        outstanding: remaining(policy, ordered, data, &stock, &billed)?,
        billed,
        billed_amount,
    })
}

/// The value of the next `delta` units: what all of them cost less what is billed already. Earlier
/// drafts can be cancelled out of order, including the draft that originally absorbed the
/// rounding cent.
pub(crate) fn installment_amount(
    price: Decimal,
    billed: Decimal,
    billed_amount: Decimal,
    delta: Decimal,
    rounding: Decimal,
) -> Result<Decimal> {
    let increment = erp_sdk::money::Increment::new(rounding)?;
    let cumulative = mul(add(billed, delta)?, price)?;
    increment
        .quantize(cumulative, erp_sdk::money::RoundingMode::HalfAwayFromZero)?
        .checked_sub(billed_amount)
        .ok_or_else(overflow)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn kit() -> Snapshot {
        let part = |slot, qty, weight| Part {
            slot,
            slot_name: format!("Slot {slot}"),
            standalone_unit_price: Decimal::from(weight),
            extra: Decimal::ZERO,
            qty: Decimal::from(qty),
            unit: 1,
            product: slot,
            name: format!("Part {slot}"),
            weight: Decimal::from(weight),
            taxes: vec![],
        };
        Snapshot {
            version: 1,
            mode: "pick".into(),
            pricing: "parent".into(),
            returns: "component".into(),
            rounding: Decimal::ONE,
            parts: vec![part(1, 1, 3), part(2, 2, 1)],
        }
    }
    #[test]
    fn only_complete_sets_ship_and_partial_returns_credit_the_original_slot() {
        let d = Decimal::from;
        let demo = kit();
        let mut stock = BTreeMap::from([(1, (d(2), d(0))), (2, (d(3), d(0)))]);
        assert_eq!(
            remaining("delivery", d(2), &demo, &stock, &BTreeMap::new()).unwrap(),
            [d(1), d(2)]
        );
        stock.insert(2, (d(4), d(1)));
        assert_eq!(
            remaining(
                "delivery",
                d(2),
                &demo,
                &stock,
                &BTreeMap::from([(1, d(2)), (2, d(4))])
            )
            .unwrap(),
            [d(0), d(-1)]
        );
    }
    #[test]
    fn a_split_package_is_credited_only_after_its_last_component_comes_back() {
        let d = Decimal::from;
        let mut demo = kit();
        demo.returns = "whole".into();
        let billed = BTreeMap::from([(1, d(1)), (2, d(2))]);
        for policy in ["order", "delivery"] {
            let mut stock = BTreeMap::from([(1, (d(1), d(1))), (2, (d(2), d(1)))]);
            assert_eq!(
                remaining(policy, d(1), &demo, &stock, &billed).unwrap(),
                [d(0), d(0)]
            );
            stock.insert(2, (d(2), d(2)));
            assert_eq!(
                remaining(policy, d(1), &demo, &stock, &billed).unwrap(),
                [d(-1), d(-2)]
            );
        }
    }
    #[test]
    fn installments_and_refunds_preserve_the_last_cent() {
        let cent = Decimal::new(1, 2);
        let unit = Decimal::ONE / Decimal::from(3);
        let first =
            installment_amount(unit, Decimal::ZERO, Decimal::ZERO, Decimal::ONE, cent).unwrap();
        let second = installment_amount(unit, Decimal::ONE, first, Decimal::ONE, cent).unwrap();
        let last =
            installment_amount(unit, Decimal::from(2), first + second, Decimal::ONE, cent).unwrap();
        assert_eq!(
            [first, second, last],
            [
                Decimal::new(33, 2),
                Decimal::new(34, 2),
                Decimal::new(33, 2)
            ]
        );
        assert_eq!(
            installment_amount(unit, Decimal::from(3), Decimal::ONE, -Decimal::ONE, cent).unwrap(),
            -last
        );
        // Cancel the middle draft that had absorbed the rounding cent; the next
        // installment must reproduce the accepted total with the two surviving drafts.
        assert_eq!(
            installment_amount(unit, Decimal::from(2), first + last, Decimal::ONE, cent).unwrap(),
            second
        );
    }

    #[test]
    fn bundle_discount_is_allocated_exactly_once_across_component_quantities() {
        let data = kit();
        let prices = unit_prices(
            &data,
            Decimal::from(100),
            Decimal::from(20),
            Decimal::ONE,
            Decimal::ONE,
        )
        .unwrap();
        assert_eq!(prices, [Decimal::from(60), Decimal::from(10)]);
    }
}
