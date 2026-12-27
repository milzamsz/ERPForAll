// SPDX-License-Identifier: MIT OR Apache-2.0
//! Prices, taxes and amounts of sales order lines and the totals of their orders (B3;
//! reference and
//! ).
//!
//! A new product line without a price takes it from the order's pricelist (the pricelist
//! machinery of `product`), else from the product's sales price converted to the order currency,
//! in the line's unit. Its taxes are the product's sales taxes of the order company, or the
//! company's default sales tax for a line without product, mapped by the order's fiscal position.
//! Subtotal, tax and total come from the tax computation of `account`
//! (`erp_addon_account::tax::compute`), rounded per line (the company's "round globally" choice
//! comes with [`ROUNDING_TASK`](erp_addon_account::tax::compute::ROUNDING_TASK)); a group of
//! taxes and a reverse-charge tax are refused by name, as on invoices. The derived amounts are
//! never written by a client.

use std::collections::{BTreeMap, BTreeSet};

use erp_addon_account::tax::compute::{self, AmountType, BaseLine, TaxDef, TaxKind};
use erp_addon_base::money::{CURRENCY_ROUNDING_MODE, RoundingTable, convert};
use erp_addon_product::ProductPricelist;
use erp_addon_product::pricelist::convert_price;
use erp_addon_uom::conversion::{Unit, price_exact, quantity_rounded};
use erp_addon_uom::models::load_unit;
use erp_sdk::Command;
use erp_sdk::money::{ExactRatio, Increment, RoundingMode};
use erp_sdk::prelude::*;

/// Fields of a line only this module writes; `currency_id` is the order's currency.
pub(crate) const LINE_DERIVED: [&str; 5] = [
    "price_subtotal",
    "price_tax",
    "price_total",
    "technical_price_unit",
    "currency_id",
];

/// [`LINE_DERIVED`] of a new line and of a change of [`LINE_PRICED`]: the line form sends
/// `technical_price_unit` with them, which tells its own price from a typed one ([`price_given`]).
pub(crate) const LINE_DERIVED_BUT_TECHNICAL: [&str; 4] =
    ["price_subtotal", "price_tax", "price_total", "currency_id"];

/// Fields of a line whose change may bring a new price with it.
pub(crate) const LINE_PRICED: [&str; 4] = [
    "price_unit",
    "product_id",
    "product_uom_id",
    "product_uom_qty",
];

/// Fields of an order only this module and its computes write.
pub(crate) const ORDER_DERIVED: [&str; 5] = [
    "amount_untaxed",
    "amount_tax",
    "amount_total",
    "currency_id",
    "currency_rate",
];

/// Refuses a client value of `fields` of `model`, given with the record or as a `default_<field>`
/// key of the context (which the base create applies after this check).
pub(crate) fn refuse_derived(
    tx: &Transaction,
    env: &Env,
    vals: &RawVals,
    model: &str,
    fields: &[&str],
) -> Result<()> {
    for field in fields {
        let given = vals.contains(field) || vals.commands(field).is_some();
        let defaulted = env.context().contains(&format!("default_{field}"));
        if given || defaulted {
            let label = crate::order::label_of(tx, model, field)?;
            let via = if given {
                String::new()
            } else {
                format!(" (context key default_{field})")
            };
            return Err(Error::validation(format!(
                "The field \"{label}\"{via} is computed from the order and its lines and cannot be written."
            )));
        }
    }
    Ok(())
}

pub(crate) fn id_of(cell: &Cell, field: &str) -> Result<Option<i64>> {
    match cell {
        Cell::Null | Cell::Bool(false) => Ok(None),
        Cell::Id(id) => Ok(RecId::from_raw(*id)
            .and_then(|rec| rec.as_real().or(rec.origin()))
            .map(|rec| rec.get())),
        Cell::Int(id) => Ok(Some(i64::from(*id))),
        other => Err(Error::validation(format!(
            "{field} takes a record id, not {other:?}."
        ))),
    }
}

pub(crate) fn number(cell: &Cell, field: &str) -> Result<Decimal> {
    match cell {
        Cell::Null | Cell::Bool(false) => Ok(Decimal::ZERO),
        Cell::Decimal(value) => Ok(*value),
        Cell::Int(value) => Ok(Decimal::from(*value)),
        Cell::Float(value) => Decimal::try_from(*value)
            .map_err(|e| Error::validation(format!("{field} {value} is not exact: {e}"))),
        other => Err(Error::validation(format!(
            "{field} takes a number, not {other:?}."
        ))),
    }
}

fn ids_of(cell: &Cell) -> Vec<i64> {
    match cell {
        Cell::Ids(ids) => ids
            .iter()
            .filter_map(|id| id.as_real().or(id.origin()).map(|id| id.get()))
            .collect(),
        _ => Vec::new(),
    }
}

fn rec(id: i64) -> Result<RecId> {
    RecId::from_real(id).ok_or_else(|| Error::invariant(format!("record id {id}")))
}

fn sum(left: Decimal, right: Decimal) -> Result<Decimal> {
    left.checked_add(right)
        .ok_or_else(|| Error::validation("A sales order amount is out of range."))
}

/// The day of `at` in the user's time zone: the one date every price and rate of an order uses.
pub fn order_day(env: &Env, at: DateTime) -> Result<Date> {
    Date::context_today_at(env.tz(), at).map_err(|e| Error::internal(e.message().to_owned()))
}

/// What a line reads of its order.
#[derive(Clone, Copy)]
pub(crate) struct Head {
    pub(crate) company: i64,
    pub(crate) currency: i64,
    pricelist: Option<i64>,
    fiscal_position: Option<i64>,
    pub(crate) date_order: DateTime,
}

impl Head {
    /// A unit price of the currency `from` in the order currency, at the rate of the order day and
    /// not rounded yet: [`price_increment`] rounds it, once and in the unit of its line.
    async fn unit_price(
        &self,
        tx: &mut Transaction,
        env: &Env,
        price: Decimal,
        from: i64,
    ) -> Result<Decimal> {
        convert_price(
            &env.with_company(self.company)?,
            tx,
            price,
            from,
            self.currency,
            self.company,
            order_day(env, self.date_order)?,
        )
        .await
    }

    async fn company_currency(&self, tx: &mut Transaction, env: &Env) -> Result<i64> {
        let company = env
            .with_company(self.company)?
            .records("res.company")?
            .browse([self.company])?;
        id_of(&company.cell(tx, "currency_id").await?, "currency_id")?
            .ok_or_else(|| Error::invariant(format!("company {} has no currency", self.company)))
    }

    /// `amount` of the company currency in the order currency, at the rate of the order day.
    pub(crate) async fn company_amount(
        &self,
        tx: &mut Transaction,
        env: &Env,
        amount: Decimal,
    ) -> Result<Decimal> {
        let from = self.company_currency(tx, env).await?;
        if from == self.currency || amount.is_zero() {
            return Ok(amount);
        }
        convert(
            &env.with_company(self.company)?,
            tx,
            amount,
            rec(from)?,
            rec(self.currency)?,
            rec(self.company)?,
            order_day(env, self.date_order)?,
        )
        .await
    }
}

/// The step unit prices are rounded to ("Product Price").
pub(crate) async fn price_increment(tx: &mut Transaction, env: &Env) -> Result<Increment> {
    let digits = erp_addon_base::decimal_precision::precision_get(env, tx, "Product Price").await?;
    Ok(Increment::from_places(digits)?)
}

/// The heads of `ids`, read as the caller (who reads the orders of the lines they change).
pub(crate) async fn heads(
    tx: &mut Transaction,
    env: &Env,
    ids: &BTreeSet<i64>,
) -> Result<BTreeMap<i64, Head>> {
    let orders = env.records("sale.order")?.browse(ids.iter().copied())?;
    let mut columns = BTreeMap::new();
    for field in [
        "company_id",
        "currency_id",
        "pricelist_id",
        "fiscal_position_id",
        "date_order",
    ] {
        columns.insert(field, orders.cells(tx, field).await?);
    }
    let has_pricelist = columns["pricelist_id"].iter().any(|value| !value.is_null());
    let use_pricelist =
        has_pricelist && crate::settings::read_bool(tx, crate::settings::GROUP_PRICELIST).await?;
    let mut out = BTreeMap::new();
    for (i, id) in orders.ids().into_iter().enumerate() {
        let cell = |field: &str| -> Result<&Cell> {
            columns
                .get(field)
                .and_then(|c| c.get(i))
                .ok_or_else(|| Error::invariant(format!("order column {field} is short")))
        };
        let required = |field: &str| -> Result<i64> {
            id_of(cell(field)?, field)?
                .ok_or_else(|| Error::invariant(format!("sales order {id} has no {field}")))
        };
        out.insert(
            id,
            Head {
                company: required("company_id")?,
                currency: required("currency_id")?,
                pricelist: if use_pricelist {
                    id_of(cell("pricelist_id")?, "pricelist_id")?
                } else {
                    None
                },
                fiscal_position: id_of(cell("fiscal_position_id")?, "fiscal_position_id")?,
                date_order: match cell("date_order")? {
                    Cell::DateTime(at) => *at,
                    other => {
                        return Err(Error::invariant(format!(
                            "sales order {id} order date is {other:?}"
                        )));
                    }
                },
            },
        );
    }
    Ok(out)
}

/// `quantity` of `unit` in the product's own unit, rounded at the Product Unit precision as a
/// quantity in another unit always is; with the product's unit and `unit`.
pub(crate) async fn product_quantity(
    tx: &mut Transaction,
    env: &Env,
    product: i64,
    quantity: Decimal,
    unit: i64,
) -> Result<(Decimal, Unit, Unit)> {
    let record = env.records("product.product")?.browse([product])?;
    let own = id_of(&record.cell(tx, "uom_id").await?, "uom_id")?
        .ok_or_else(|| Error::invariant(format!("product {product} has no unit")))?;
    let own = load_unit(env, tx, own).await?;
    let given = load_unit(env, tx, unit).await?;
    let digits = erp_addon_base::decimal_precision::precision_get(env, tx, "Product Unit").await?;
    let quantity = quantity_rounded(
        &given,
        &own,
        quantity,
        &Increment::from_places(digits)?,
        RoundingMode::AwayFromZero,
    )?;
    Ok((quantity, own, given))
}

/// The unit price of `product` in `unit` for `quantity` on an order with `head`: the pricelist's
/// price (converted to the pricelist currency using the company exchange rate on the order day
/// when needed), else the product's sales price converted from the company currency. It is rounded
/// once, in `unit`: a rounded price per piece would multiply its error by the pieces in a box.
pub(crate) async fn price_of(
    tx: &mut Transaction,
    env: &Env,
    head: &Head,
    product: i64,
    quantity: Decimal,
    unit: i64,
) -> Result<Decimal> {
    let price = exact_price_of(tx, env, head, product, quantity, unit).await?;
    let precision = price_increment(tx, &env.with_company(head.company)?).await?;
    Ok(price.quantize(&precision, CURRENCY_ROUNDING_MODE)?)
}

/// [`price_of`] before it is rounded, for a price that is multiplied and added up first.
pub(crate) async fn exact_price_of(
    tx: &mut Transaction,
    env: &Env,
    head: &Head,
    product: i64,
    quantity: Decimal,
    unit: i64,
) -> Result<ExactRatio> {
    let company_env = env.with_company(head.company)?;
    let record = company_env.records("product.product")?.browse([product])?;
    // a pricelist rule's minimum is in the product's unit: the line's quantity is converted first
    let (quantity, source, target) =
        product_quantity(tx, &company_env, product, quantity, unit).await?;
    let (price, currency) = match head.pricelist {
        Some(pricelist) => {
            let pl_rec = company_env
                .records("product.pricelist")?
                .browse([pricelist])?;
            let pl_currency = id_of(&pl_rec.cell(tx, "currency_id").await?, "currency_id")?;
            let set = RecordSet::<ProductPricelist>::try_from(pl_rec)?;
            let price = ProductPricelist::get_product_price(
                &set,
                tx,
                product,
                quantity,
                Some(head.date_order),
            )
            .await?;
            (price, pl_currency.unwrap_or(head.currency))
        }
        None => (
            number(&record.cell(tx, "lst_price").await?, "lst_price")?,
            head.company_currency(tx, env).await?,
        ),
    };
    let price = head.unit_price(tx, env, price, currency).await?;
    Ok(price_exact(&source, &target, price)?)
}

/// The taxes of a line: the product's sales taxes of the order company (or a parent), or for a
/// line without product and without display type the company's default sales tax; mapped by the
/// order's fiscal position.
pub(crate) async fn taxes_of(
    tx: &mut Transaction,
    env: &Env,
    head: &Head,
    product: Option<i64>,
) -> Result<Vec<RecId>> {
    let company_env = env.with_company(head.company)?;
    let mut taxes = if let Some(product) = product {
        let item = company_env.records("product.product")?.browse([product])?;
        erp_addon_account::fpos::product_taxes(tx, &item, true, None)
            .await?
            .into_iter()
            .map(RecId::get)
            .collect::<Vec<_>>()
    } else {
        let field = "effective_account_sale_tax_id";
        let company = company_env.records("res.company")?.browse([head.company])?;
        let Some(tax) = id_of(&company.cell(tx, field).await?, field)? else {
            return Ok(Vec::new());
        };
        company_env
            .records("account.tax")?
            .search(
                tx,
                &Domain::and([
                    Domain::condition("id", Operator::Eq, tax)?,
                    Domain::condition("company_id", Operator::ParentOf, head.company)?,
                    Domain::condition("active", Operator::Eq, true)?,
                ]),
            )
            .await?
            .ids()
    };
    if taxes.is_empty() {
        return Ok(Vec::new());
    }
    if let Some(position) = head.fiscal_position {
        taxes = company_env
            .records("account.fiscal.position")?
            .browse([position])?
            .call(tx, "map_tax", (taxes,))
            .await?;
    }
    taxes.into_iter().map(rec).collect()
}

/// Whether `vals` give a typed unit price. A line form sends the price it proposed together with an
/// equal technical price: the server works that price out itself. A price alone is the caller's.
pub(crate) fn price_given(vals: &RawVals) -> Result<bool> {
    Ok(
        match (vals.get("price_unit"), vals.get("technical_price_unit")) {
            (None, _) => false,
            (Some(price), Some(last)) => {
                number(price, "price_unit")? != number(last, "technical_price_unit")?
            }
            (Some(_), None) => true,
        },
    )
}

/// Price and taxes of a new line when not given; the given price counts as the last price the line
/// was priced at. A section or note line takes neither.
pub(crate) async fn fill_line(
    tx: &mut Transaction,
    env: &Env,
    head: &Head,
    vals: &mut RawVals,
) -> Result<()> {
    if matches!(vals.get("display_type"), Some(Cell::Str(_))) {
        return Ok(());
    }
    let product = crate::order::given_id(env, vals, "product_id")?.map(|id| id.get());
    // only an absent key takes the product's taxes: a given set, the empty one too, is kept
    if !vals.contains("tax_ids") && vals.commands("tax_ids").is_none() {
        let taxes = taxes_of(tx, env, head, product).await?;
        vals.insert_commands("tax_ids".into(), vec![Command::Set(taxes)]);
    }
    if let Some(product) = product
        && !price_given(vals)?
    {
        let unit = match vals.get("product_uom_id") {
            Some(cell) => id_of(cell, "product_uom_id")?,
            None => None,
        };
        let unit = match unit {
            Some(unit) => unit,
            None => {
                let unit = id_of(
                    &env.with_company(head.company)?
                        .records("product.product")?
                        .browse([product])?
                        .cell(tx, "uom_id")
                        .await?,
                    "uom_id",
                )?
                .ok_or_else(|| Error::invariant(format!("product {product} has no unit")))?;
                vals.insert("product_uom_id".into(), Cell::Id(unit));
                unit
            }
        };
        let quantity = match vals.get("product_uom_qty") {
            Some(cell) => number(cell, "product_uom_qty")?,
            None => Decimal::ONE,
        };
        let price = price_of(tx, env, head, product, quantity, unit).await?;
        vals.insert("price_unit".into(), Cell::Decimal(price));
        vals.insert("technical_price_unit".into(), Cell::Decimal(price));
    }
    // a typed price keeps the technical price it came with, so it stays a price set by hand
    if !vals.contains("technical_price_unit") {
        let price = vals
            .get("price_unit")
            .cloned()
            .unwrap_or(Cell::Decimal(Decimal::ZERO));
        vals.insert("technical_price_unit".into(), price);
    }
    Ok(())
}

/// Lines whose unit price was set by a person: it differs from the price they were last priced at.
pub(crate) async fn manual_prices(tx: &mut Transaction, lines: &Records) -> Result<BTreeSet<i64>> {
    let prices = lines.cells(tx, "price_unit").await?;
    let technical = lines.cells(tx, "technical_price_unit").await?;
    let mut manual = BTreeSet::new();
    for (i, id) in lines.ids().into_iter().enumerate() {
        let get = |cells: &[Cell]| cells.get(i).cloned().unwrap_or(Cell::Null);
        if number(&get(&prices), "price_unit")? != number(&get(&technical), "technical_price_unit")?
        {
            manual.insert(id);
        }
    }
    Ok(manual)
}

/// After a change of product, unit or quantity: when `price`, the price of each line again unless
/// it was set by hand; when `retax`, the taxes again after a new product unless they were given;
/// lines with an invoiced quantity or down payments keep their price.
pub(crate) async fn reprice(
    tx: &mut Transaction,
    env: &Env,
    lines: &Records,
    manual: &BTreeSet<i64>,
    price: bool,
    retax: bool,
) -> Result<()> {
    let mut columns = BTreeMap::new();
    for field in [
        "order_id",
        "product_id",
        "product_uom_id",
        "product_uom_qty",
        "qty_invoiced",
        "is_downpayment",
        "display_type",
    ] {
        columns.insert(field, lines.cells(tx, field).await?);
    }
    let get = |field: &str, i: usize| -> Cell {
        columns
            .get(field)
            .and_then(|c| c.get(i))
            .cloned()
            .unwrap_or(Cell::Null)
    };
    let ids = lines.ids();
    let mut orders = BTreeSet::new();
    for i in 0..ids.len() {
        if let Some(order) = id_of(&get("order_id", i), "order_id")? {
            orders.insert(order);
        }
    }
    let heads = heads(tx, env, &orders).await?;
    for (i, id) in ids.iter().enumerate() {
        if matches!(get("display_type", i), Cell::Str(_)) {
            continue;
        }
        let order = id_of(&get("order_id", i), "order_id")?
            .ok_or_else(|| Error::invariant(format!("sales order line {id} has no order")))?;
        let head = heads
            .get(&order)
            .ok_or_else(|| Error::invariant(format!("sales order {order} was not read")))?;
        let product = id_of(&get("product_id", i), "product_id")?;
        let mut vals = RawVals::new();
        if retax {
            vals.insert_commands(
                "tax_ids".into(),
                vec![Command::Set(taxes_of(tx, env, head, product).await?)],
            );
        }
        let invoiced = number(&get("qty_invoiced", i), "qty_invoiced")? > Decimal::ZERO;
        let keeps = !price
            || manual.contains(id)
            || invoiced
            || matches!(get("is_downpayment", i), Cell::Bool(true));
        if !keeps
            && let (Some(product), Some(unit)) =
                (product, id_of(&get("product_uom_id", i), "product_uom_id")?)
        {
            let quantity = number(&get("product_uom_qty", i), "product_uom_qty")?;
            let price = price_of(tx, env, head, product, quantity, unit).await?;
            vals.insert("price_unit".into(), Cell::Decimal(price));
            vals.insert("technical_price_unit".into(), Cell::Decimal(price));
        }
        if !vals.is_empty() {
            env.records("sale.order.line")?
                .browse([*id])?
                .write_base(tx, vals)
                .await?;
        }
    }
    Ok(())
}

/// Prices and taxes of the quotations whose pricelist, currency, date or fiscal position is another
/// one than in `former`, as the form shows them: prices from the list again, but prices set by hand
/// stay in their currency, and the amounts no list gives move to the new one.
pub(crate) async fn follow_heads(
    tx: &mut Transaction,
    env: &Env,
    former: &BTreeMap<i64, Head>,
) -> Result<()> {
    let ids: BTreeSet<i64> = former.keys().copied().collect();
    let heads = heads(tx, env, &ids).await?;
    let orders = env.records("sale.order")?.browse(ids.iter().copied())?;
    let mut changed = BTreeSet::new();
    for (order, (was, head)) in orders.iter().zip(former.values().zip(heads.values())) {
        let priced = head.pricelist != was.pricelist
            || head.currency != was.currency
            || head.date_order != was.date_order;
        let taxed = head.fiscal_position != was.fiscal_position;
        if !(priced || taxed) || !is_quotation(tx, &order).await? {
            continue;
        }
        changed.extend(order.ids());
        let lines = order.related(tx, "order_line").await?;
        if priced {
            let manual = if head.currency == was.currency {
                manual_prices(tx, &lines).await?
            } else {
                convert_unlisted(tx, &lines, was.currency, head).await?;
                BTreeSet::new()
            };
            reprice(tx, env, &lines, &manual, true, false).await?;
            reprice_options(tx, &order, Some(was), head).await?;
        }
        if taxed {
            retax(tx, &lines, head).await?;
        }
        crate::bundle::update(tx, &lines).await?;
    }
    resync_orders(tx, env, &changed).await
}

/// Whether prices and taxes of `order` still follow its header; a new form has no state yet.
async fn is_quotation(tx: &mut Transaction, order: &Records) -> Result<bool> {
    Ok(match order.cell(tx, "state").await? {
        Cell::Str(state) => matches!(state.as_ref(), "draft" | "sent"),
        Cell::Null | Cell::Bool(false) => true,
        _ => false,
    })
}

/// Converts the prices of the lines without product, such as discounts and coupons, from the
/// currency `from` to the one of `head`.
async fn convert_unlisted(
    tx: &mut Transaction,
    lines: &Records,
    from: i64,
    head: &Head,
) -> Result<()> {
    let precision = price_increment(tx, lines.env()).await?;
    for line in lines.iter() {
        if !line.cell(tx, "display_type").await?.is_null()
            || !line.cell(tx, "product_id").await?.is_null()
            || line.cell(tx, "is_downpayment").await? == Cell::Bool(true)
        {
            continue;
        }
        let price = number(&line.cell(tx, "price_unit").await?, "price_unit")?;
        let price = head.unit_price(tx, lines.env(), price, from).await?;
        let price = Cell::Decimal(precision.quantize(price, CURRENCY_ROUNDING_MODE)?);
        line.write_base(
            tx,
            RawVals::new()
                .set_cell("price_unit", price.clone())
                .set_cell("technical_price_unit", price),
        )
        .await?;
    }
    Ok(())
}

/// Prices the optional products of `order` that are not added yet. They do not record whether a
/// person set their price, so one that is not the price of the former header `was` counts as set by
/// hand: it stays, or moves to a new currency. Without `was` all of them take the list price.
pub(crate) async fn reprice_options(
    tx: &mut Transaction,
    order: &Records,
    was: Option<&Head>,
    head: &Head,
) -> Result<()> {
    let env = order.env().clone();
    let options = env
        .records("sale.order.option")?
        .search(
            tx,
            &Domain::and([
                Domain::condition("order_id", Operator::In, order.ids())?,
                Domain::condition("is_present", Operator::Eq, false)?,
            ]),
        )
        .await?;
    for option in options.iter() {
        let price = number(&option.cell(tx, "price_unit").await?, "price_unit")?;
        let quantity = number(&option.cell(tx, "quantity").await?, "quantity")?;
        let product = id_of(&option.cell(tx, "product_id").await?, "product_id")?;
        let unit = id_of(&option.cell(tx, "uom_id").await?, "uom_id")?;
        let listed = match (product.zip(unit), was) {
            (None, _) => None,
            (Some(sold), None) => Some(sold),
            (Some((product, unit)), Some(was)) => {
                let list = price_of(tx, &env, was, product, quantity, unit).await?;
                // the option rounded it to its currency
                let currency = rec(was.currency)?;
                let table = RoundingTable::load(&env, tx, &[currency]).await?;
                let increment = table.get(currency)?.increment();
                (increment.quantize(list, CURRENCY_ROUNDING_MODE)?
                    == increment.quantize(price, CURRENCY_ROUNDING_MODE)?)
                .then_some((product, unit))
            }
        };
        let price = match (listed, was) {
            (Some((product, unit)), _) => price_of(tx, &env, head, product, quantity, unit).await?,
            (None, Some(was)) if was.currency != head.currency => {
                let price = head.unit_price(tx, &env, price, was.currency).await?;
                price_increment(tx, &env)
                    .await?
                    .quantize(price, CURRENCY_ROUNDING_MODE)?
            }
            _ => continue,
        };
        option
            .write_base(
                tx,
                RawVals::new().set_cell("price_unit", Cell::Decimal(price)),
            )
            .await?;
    }
    Ok(())
}

/// Takes the taxes of stored or edited `lines` again for a new fiscal position, as new lines do. A
/// line without product takes those of the products that were taxed like it, such as a discount on
/// them, else the company's default; one without taxes stays without. The taxes of a picked package
/// come from its components.
async fn retax(tx: &mut Transaction, lines: &Records, head: &Head) -> Result<()> {
    let env = lines.env().clone();
    let mut moved: BTreeMap<BTreeSet<i64>, Vec<RecId>> = BTreeMap::new();
    let mut unlisted = Vec::new();
    for line in lines.iter() {
        if matches!(line.cell(tx, "display_type").await?, Cell::Str(_))
            || line.cell(tx, "is_downpayment").await? == Cell::Bool(true)
            || line.cell(tx, "bundle_component_taxes").await? == Cell::Bool(true)
            || number(&line.cell(tx, "qty_invoiced").await?, "qty_invoiced")? > Decimal::ZERO
        {
            continue;
        }
        let current: BTreeSet<i64> = ids_of(&line.cell(tx, "tax_ids").await?)
            .into_iter()
            .collect();
        match id_of(&line.cell(tx, "product_id").await?, "product_id")? {
            Some(product) => {
                let taxes = taxes_of(tx, &env, head, Some(product)).await?;
                set_taxes(tx, &line, &taxes).await?;
                moved.entry(current).or_insert(taxes);
            }
            None if current.is_empty() => {}
            None => unlisted.push((line, current)),
        }
    }
    if unlisted.is_empty() {
        return Ok(());
    }
    let unmapped = Head {
        fiscal_position: None,
        ..*head
    };
    // a company without a default tax proposes none, which says nothing about a tax chosen by hand
    let default = if taxes_of(tx, &env, &unmapped, None).await?.is_empty() {
        None
    } else {
        Some(taxes_of(tx, &env, head, None).await?)
    };
    for (line, current) in unlisted {
        if let Some(taxes) = moved.get(&current).or(default.as_ref()) {
            set_taxes(tx, &line, taxes).await?;
        }
    }
    Ok(())
}

async fn set_taxes(tx: &mut Transaction, line: &Records, taxes: &[RecId]) -> Result<()> {
    line.write_base(
        tx,
        RawVals::new().set_commands("tax_ids", [Command::Set(taxes.to_vec())]),
    )
    .await
}

/// Shows the stored price of a line without product in the currency chosen on the form, as
/// [`follow_heads`] saves it. A price typed on the form stays.
async fn preview_unlisted(tx: &mut Transaction, line: &Records, head: &Head) -> Result<()> {
    let stored = line.origin();
    if stored.is_empty() {
        return Ok(());
    }
    let price = number(&stored.cell(tx, "price_unit").await?, "price_unit")?;
    let shown = number(&line.cell(tx, "price_unit").await?, "price_unit")?;
    let technical = number(
        &line.cell(tx, "technical_price_unit").await?,
        "technical_price_unit",
    )?;
    // only an earlier preview changes the technical price on the form
    let previewed = technical == shown
        && technical
            != number(
                &stored.cell(tx, "technical_price_unit").await?,
                "technical_price_unit",
            )?;
    if shown != price && !previewed {
        return Ok(());
    }
    let order = stored.related(tx, "order_id").await?;
    let Some(from) = id_of(&order.cell(tx, "currency_id").await?, "currency_id")? else {
        return Ok(());
    };
    let price = head.unit_price(tx, line.env(), price, from).await?;
    let price = price_increment(tx, line.env())
        .await?
        .quantize(price, CURRENCY_ROUNDING_MODE)?;
    if price != shown {
        line.write_base(
            tx,
            RawVals::new()
                .set_cell("price_unit", Cell::Decimal(price))
                .set_cell("technical_price_unit", Cell::Decimal(price)),
        )
        .await?;
    }
    Ok(())
}

/// The taxes of `ids` as the tax computation takes them; a group of taxes and a reverse-charge tax
/// are refused by name.
pub(crate) async fn load_taxes(
    tx: &mut Transaction,
    env: &Env,
    ids: &BTreeSet<i64>,
) -> Result<BTreeMap<i64, TaxDef>> {
    if ids.is_empty() {
        return Ok(BTreeMap::new());
    }
    let taxes = env.records("account.tax")?.browse(ids.iter().copied())?;
    let mut columns = BTreeMap::new();
    for field in [
        "name",
        "amount_type",
        "amount",
        "sequence",
        "price_include",
        "include_base_amount",
        "is_base_affected",
        "has_negative_factor",
    ] {
        columns.insert(field, taxes.cells(tx, field).await?);
    }
    let mut defs = BTreeMap::new();
    for (i, id) in taxes.ids().into_iter().enumerate() {
        let cell = |field: &str| -> Result<Cell> {
            columns
                .get(field)
                .and_then(|c| c.get(i))
                .cloned()
                .ok_or_else(|| Error::invariant(format!("tax column {field} is short")))
        };
        let flag = |field: &str| -> Result<bool> { Ok(matches!(cell(field)?, Cell::Bool(true))) };
        let name = match cell("name")? {
            Cell::Str(name) => name.to_string(),
            _ => format!("#{id}"),
        };
        let kind = match cell("amount_type")? {
            Cell::Str(kind) if kind.as_ref() == "group" => {
                return Err(Error::user(format!(
                    "Tax {name} is a group of taxes: groups need their child taxes, which are not \
                     supported on sales order lines yet."
                )));
            }
            Cell::Str(kind) => AmountType::parse(&kind)?,
            other => return Err(Error::invariant(format!("tax {id} amount type {other:?}"))),
        };
        if flag("has_negative_factor")? {
            return Err(Error::user(format!(
                "Tax {name} has a negative distribution (reverse charge), which is not \
                 supported on sales order lines yet."
            )));
        }
        let sequence = match cell("sequence")? {
            Cell::Int(sequence) => sequence,
            other => return Err(Error::invariant(format!("tax {id} sequence is {other:?}"))),
        };
        defs.insert(
            id,
            TaxDef {
                id,
                sequence,
                kind: TaxKind::Simple(kind),
                amount: number(&cell("amount")?, "amount")?,
                price_include: flag("price_include")?,
                include_base_amount: flag("include_base_amount")?,
                is_base_affected: flag("is_base_affected")?,
            },
        );
    }
    Ok(defs)
}

/// Writes subtotal, tax and total of `lines`, then the totals of their orders.
/// Rounded per line; see
/// [`ROUNDING_TASK`](erp_addon_account::tax::compute::ROUNDING_TASK).
pub(crate) async fn sync_lines(tx: &mut Transaction, env: &Env, lines: &Records) -> Result<()> {
    if lines.is_empty() {
        return Ok(());
    }
    let lines = env.records("sale.order.line")?.browse(lines.ids())?;
    let mut columns = BTreeMap::new();
    for field in [
        "order_id",
        "price_unit",
        "product_uom_qty",
        "discount",
        "tax_ids",
        "bundle_snapshot",
    ] {
        columns.insert(field, lines.cells(tx, field).await?);
    }
    let get = |field: &str, i: usize| -> Cell {
        columns
            .get(field)
            .and_then(|c| c.get(i))
            .cloned()
            .unwrap_or(Cell::Null)
    };
    let ids = lines.ids();
    let mut tax_ids = BTreeSet::new();
    let mut orders = BTreeSet::new();
    for i in 0..ids.len() {
        tax_ids.extend(ids_of(&get("tax_ids", i)));
        if let Some(order) = id_of(&get("order_id", i), "order_id")? {
            orders.insert(order);
        }
    }
    let heads = heads(tx, env, &orders).await?;
    let defs = load_taxes(tx, env, &tax_ids).await?;
    let currencies: Vec<RecId> = heads
        .values()
        .map(|head| rec(head.currency))
        .collect::<Result<BTreeSet<_>>>()?
        .into_iter()
        .collect();
    let table = RoundingTable::load(env, tx, &currencies).await?;
    for (i, id) in ids.iter().enumerate() {
        let order = id_of(&get("order_id", i), "order_id")?
            .ok_or_else(|| Error::invariant(format!("sales order line {id} has no order")))?;
        let head = heads
            .get(&order)
            .ok_or_else(|| Error::invariant(format!("sales order {order} was not read")))?;
        let taxes: Vec<TaxDef> = ids_of(&get("tax_ids", i))
            .into_iter()
            .map(|t| {
                defs.get(&t).cloned().ok_or_else(|| {
                    Error::invariant(format!("tax {t} of sales order line {id} was not loaded"))
                })
            })
            .collect::<Result<_>>()?;
        let (net, tax, total) = if let Some(snapshot) =
            crate::bundle::snapshot(&get("bundle_snapshot", i))?
            && snapshot.mode == "pick"
        {
            crate::bundle::amounts_for(
                tx,
                env,
                head,
                &snapshot,
                number(&get("price_unit", i), "price_unit")?,
                number(&get("product_uom_qty", i), "product_uom_qty")?,
                number(&get("discount", i), "discount")?,
            )
            .await?
        } else {
            let result = compute::compute(&BaseLine {
                price_unit: number(&get("price_unit", i), "price_unit")?,
                quantity: number(&get("product_uom_qty", i), "product_uom_qty")?,
                discount: number(&get("discount", i), "discount")?,
                taxes: &taxes,
                increment: table.get(rec(head.currency)?)?.increment(),
            })?;
            let tax = result
                .total_included
                .checked_sub(result.total_excluded)
                .ok_or_else(|| Error::validation("A sales order line amount is out of range."))?;
            (result.total_excluded, tax, result.total_included)
        };
        env.records("sale.order.line")?
            .browse([*id])?
            .write_base(
                tx,
                RawVals::new()
                    .set_cell("price_subtotal", Cell::Decimal(net))
                    .set_cell("price_tax", Cell::Decimal(tax))
                    .set_cell("price_total", Cell::Decimal(total)),
            )
            .await?;
    }
    sync_orders(tx, env, &orders).await
}

/// Writes untaxed amount, taxes and total of `orders` from their lines;
/// section and note lines carry no amount.
pub(crate) async fn sync_orders(
    tx: &mut Transaction,
    env: &Env,
    orders: &BTreeSet<i64>,
) -> Result<()> {
    if orders.is_empty() {
        return Ok(());
    }
    let ids: Vec<i64> = orders.iter().copied().collect();
    let lines = env
        .records("sale.order.line")?
        .search(
            tx,
            &Domain::condition("order_id", Operator::In, ids.clone())?,
        )
        .await?;
    let owners = lines.cells(tx, "order_id").await?;
    let subtotals = lines.cells(tx, "price_subtotal").await?;
    let taxes = lines.cells(tx, "price_tax").await?;
    let mut sums: BTreeMap<i64, (Decimal, Decimal)> = ids
        .iter()
        .map(|id| (*id, (Decimal::ZERO, Decimal::ZERO)))
        .collect();
    for (i, owner) in owners.iter().enumerate() {
        let Some(order) = id_of(owner, "order_id")? else {
            continue;
        };
        let entry = sums
            .get_mut(&order)
            .ok_or_else(|| Error::invariant(format!("line of order {order} outside the set")))?;
        entry.0 = sum(
            entry.0,
            number(subtotals.get(i).unwrap_or(&Cell::Null), "price_subtotal")?,
        )?;
        entry.1 = sum(
            entry.1,
            number(taxes.get(i).unwrap_or(&Cell::Null), "price_tax")?,
        )?;
    }
    for (id, (untaxed, tax)) in sums {
        env.records("sale.order")?
            .browse([id])?
            .write_base(
                tx,
                RawVals::new()
                    .set_cell("amount_untaxed", Cell::Decimal(untaxed))
                    .set_cell("amount_tax", Cell::Decimal(tax))
                    .set_cell("amount_total", Cell::Decimal(sum(untaxed, tax)?)),
            )
            .await?;
    }
    Ok(())
}

/// The lines of `orders` computed again (after a change of their currency).
pub(crate) async fn resync_orders(
    tx: &mut Transaction,
    env: &Env,
    orders: &BTreeSet<i64>,
) -> Result<()> {
    let ids: Vec<i64> = orders.iter().copied().collect();
    let lines = env
        .records("sale.order.line")?
        .search(tx, &Domain::condition("order_id", Operator::In, ids)?)
        .await?;
    if lines.is_empty() {
        return sync_orders(tx, env, orders).await;
    }
    sync_lines(tx, env, &lines).await
}

/// Read the header context of an in-memory or persisted singleton `sale.order` record for live
/// `onchange` calculations. Falls back to the active company and its currency when the parent has
/// not yet populated them.
pub(crate) async fn head_for_onchange(
    tx: &mut Transaction,
    env: &Env,
    order: &Records,
) -> Result<Option<Head>> {
    let company = if order.is_empty() {
        env.company_id()?
    } else {
        match id_of(&order.cell(tx, "company_id").await?, "company_id")? {
            Some(c) => Some(c),
            None => env.company_id()?,
        }
    };
    let Some(company) = company else {
        return Ok(None);
    };
    let pricelist = if order.is_empty() {
        None
    } else {
        id_of(&order.cell(tx, "pricelist_id").await?, "pricelist_id")?
    };
    let pricelist = if pricelist.is_some()
        && !crate::settings::read_bool(tx, crate::settings::GROUP_PRICELIST).await?
    {
        None
    } else {
        pricelist
    };
    let fiscal_position = if order.is_empty() {
        None
    } else {
        id_of(
            &order.cell(tx, "fiscal_position_id").await?,
            "fiscal_position_id",
        )?
    };
    let date_order = if order.is_empty() {
        tx.now().unwrap_or_else(DateTime::now)
    } else {
        match order.cell(tx, "date_order").await? {
            Cell::DateTime(at) => at,
            _ => tx.now().unwrap_or_else(DateTime::now),
        }
    };
    let currency = if order.is_empty() {
        None
    } else {
        id_of(&order.cell(tx, "currency_id").await?, "currency_id")?
    };
    let currency = match currency {
        Some(c) => Some(c),
        None => id_of(
            &env.records("res.company")?
                .browse([company])?
                .cell(tx, "currency_id")
                .await?,
            "currency_id",
        )?,
    };
    let Some(currency) = currency else {
        return Ok(None);
    };
    Ok(Some(Head {
        company,
        currency,
        pricelist,
        fiscal_position,
        date_order,
    }))
}

/// Compute `(price_subtotal, price_tax, price_total)` of one line in memory (no DB write).
pub(crate) async fn line_amounts(
    tx: &mut Transaction,
    env: &Env,
    currency: i64,
    price_unit: Decimal,
    quantity: Decimal,
    discount: Decimal,
    tax_ids: &[i64],
) -> Result<(Decimal, Decimal, Decimal)> {
    let tax_set: BTreeSet<i64> = tax_ids.iter().copied().collect();
    let defs = load_taxes(tx, env, &tax_set).await?;
    let table = RoundingTable::load(env, tx, &[rec(currency)?]).await?;
    let taxes: Vec<TaxDef> = tax_ids
        .iter()
        .map(|t| {
            defs.get(t)
                .cloned()
                .ok_or_else(|| Error::invariant(format!("tax {t} was not loaded")))
        })
        .collect::<Result<_>>()?;
    let result = compute::compute(&BaseLine {
        price_unit,
        quantity,
        discount,
        taxes: &taxes,
        increment: table.get(rec(currency)?)?.increment(),
    })?;
    let tax = result
        .total_included
        .checked_sub(result.total_excluded)
        .ok_or_else(|| Error::validation("A sales order line amount is out of range."))?;
    Ok((result.total_excluded, tax, result.total_included))
}

/// Update `price_subtotal`, `price_tax`, `price_total` on an in-memory `sale.order.line` record.
pub(crate) async fn preview_line_amounts(
    tx: &mut Transaction,
    line: &Records,
    head: &Head,
) -> Result<(Decimal, Decimal, Decimal)> {
    if matches!(line.cell(tx, "display_type").await?, Cell::Str(_)) {
        line.write_base(
            tx,
            RawVals::new()
                .set_cell("price_subtotal", Cell::Decimal(Decimal::ZERO))
                .set_cell("price_tax", Cell::Decimal(Decimal::ZERO))
                .set_cell("price_total", Cell::Decimal(Decimal::ZERO)),
        )
        .await?;
        return Ok((Decimal::ZERO, Decimal::ZERO, Decimal::ZERO));
    }
    let price_unit = number(&line.cell(tx, "price_unit").await?, "price_unit")?;
    let quantity = number(&line.cell(tx, "product_uom_qty").await?, "product_uom_qty")?;
    let discount = number(&line.cell(tx, "discount").await?, "discount")?;
    let tax_ids = ids_of(&line.cell(tx, "tax_ids").await?);
    let company_env = line.env().with_company(head.company)?;
    let (subtotal, tax, total) = if let Some(snapshot) =
        crate::bundle::snapshot(&line.cell(tx, "bundle_snapshot").await?)?
        && snapshot.mode == "pick"
    {
        crate::bundle::amounts_for(
            tx,
            &company_env,
            head,
            &snapshot,
            price_unit,
            quantity,
            discount,
        )
        .await?
    } else {
        line_amounts(
            tx,
            &company_env,
            head.currency,
            price_unit,
            quantity,
            discount,
            &tax_ids,
        )
        .await?
    };
    line.write_base(
        tx,
        RawVals::new()
            .set_cell("price_subtotal", Cell::Decimal(subtotal))
            .set_cell("price_tax", Cell::Decimal(tax))
            .set_cell("price_total", Cell::Decimal(total)),
    )
    .await?;
    Ok((subtotal, tax, total))
}

/// Live `onchange` for a `sale.order.line` when its product changes: proposes taxes, product UoM
/// and pricelist unit price, then updates line amounts in memory.
pub(crate) async fn onchange_line_product(
    tx: &mut Transaction,
    line: &Records,
) -> Result<OnchangeResult> {
    let order = line.related(tx, "order_id").await?;
    let Some(head) = head_for_onchange(tx, line.env(), &order).await? else {
        return Ok(OnchangeResult::none());
    };
    if matches!(line.cell(tx, "display_type").await?, Cell::Str(_)) {
        preview_line_amounts(tx, line, &head).await?;
        return Ok(OnchangeResult::none());
    }
    let product = id_of(&line.cell(tx, "product_id").await?, "product_id")?;
    let taxes = taxes_of(tx, line.env(), &head, product).await?;
    let mut assign = RawVals::new();
    assign.insert_commands("tax_ids".into(), vec![Command::Set(taxes)]);
    if let Some(product) = product {
        let unit = id_of(
            &line
                .env()
                .with_company(head.company)?
                .records("product.product")?
                .browse([product])?
                .cell(tx, "uom_id")
                .await?,
            "uom_id",
        )?;
        if let Some(unit) = unit {
            assign.insert("product_uom_id".into(), Cell::Id(unit));
            let quantity = number(&line.cell(tx, "product_uom_qty").await?, "product_uom_qty")?;
            let price = price_of(tx, line.env(), &head, product, quantity, unit).await?;
            assign.insert("price_unit".into(), Cell::Decimal(price));
            assign.insert("technical_price_unit".into(), Cell::Decimal(price));
        }
    } else {
        assign.insert("price_unit".into(), Cell::Decimal(Decimal::ZERO));
        assign.insert("technical_price_unit".into(), Cell::Decimal(Decimal::ZERO));
    }
    line.write_base(tx, assign).await?;
    crate::bundle::preview(tx, line, &head, true).await?;
    preview_line_amounts(tx, line, &head).await?;
    Ok(OnchangeResult::none())
}

/// Live `onchange` for a `sale.order.line` when quantity or UoM changes: reprices when the price
/// was not set by hand, then updates line amounts in memory.
pub(crate) async fn onchange_line_qty_uom(
    tx: &mut Transaction,
    line: &Records,
) -> Result<OnchangeResult> {
    let order = line.related(tx, "order_id").await?;
    let Some(head) = head_for_onchange(tx, line.env(), &order).await? else {
        return Ok(OnchangeResult::none());
    };
    if matches!(line.cell(tx, "display_type").await?, Cell::Str(_)) {
        preview_line_amounts(tx, line, &head).await?;
        return Ok(OnchangeResult::none());
    }
    let price_unit = number(&line.cell(tx, "price_unit").await?, "price_unit")?;
    let technical = number(
        &line.cell(tx, "technical_price_unit").await?,
        "technical_price_unit",
    )?;
    let invoiced = number(&line.cell(tx, "qty_invoiced").await?, "qty_invoiced")? > Decimal::ZERO;
    let downpayment = matches!(line.cell(tx, "is_downpayment").await?, Cell::Bool(true));
    if price_unit == technical
        && !invoiced
        && !downpayment
        && let (Some(product), Some(unit)) = (
            id_of(&line.cell(tx, "product_id").await?, "product_id")?,
            id_of(&line.cell(tx, "product_uom_id").await?, "product_uom_id")?,
        )
    {
        let quantity = number(&line.cell(tx, "product_uom_qty").await?, "product_uom_qty")?;
        let price = price_of(tx, line.env(), &head, product, quantity, unit).await?;
        line.write_base(
            tx,
            RawVals::new()
                .set_cell("price_unit", Cell::Decimal(price))
                .set_cell("technical_price_unit", Cell::Decimal(price)),
        )
        .await?;
    }
    crate::bundle::preview(tx, line, &head, false).await?;
    preview_line_amounts(tx, line, &head).await?;
    Ok(OnchangeResult::none())
}

/// Live `onchange` for a `sale.order.line` when price, discount, taxes or display type changes.
pub(crate) async fn onchange_line_amounts(
    tx: &mut Transaction,
    line: &Records,
) -> Result<OnchangeResult> {
    let order = line.related(tx, "order_id").await?;
    let Some(head) = head_for_onchange(tx, line.env(), &order).await? else {
        return Ok(OnchangeResult::none());
    };
    preview_line_amounts(tx, line, &head).await?;
    Ok(OnchangeResult::none())
}

/// Live `onchange` for `sale.order`: recomputes in-memory line subtotals and header totals
/// (`amount_untaxed`, `amount_tax`, `amount_total`) before Save.
pub(crate) async fn onchange_order_totals(
    tx: &mut Transaction,
    order: &Records,
) -> Result<OnchangeResult> {
    let Some(head) = head_for_onchange(tx, order.env(), order).await? else {
        return Ok(OnchangeResult::none());
    };
    let lines = order.related(tx, "order_line").await?;
    let mut untaxed = Decimal::ZERO;
    let mut tax_total = Decimal::ZERO;
    for line in lines.iter() {
        let (sub, tax, _) = preview_line_amounts(tx, &line, &head).await?;
        untaxed = sum(untaxed, sub)?;
        tax_total = sum(tax_total, tax)?;
    }
    let total = sum(untaxed, tax_total)?;
    order
        .write_base(
            tx,
            RawVals::new()
                .set_cell("amount_untaxed", Cell::Decimal(untaxed))
                .set_cell("amount_tax", Cell::Decimal(tax_total))
                .set_cell("amount_total", Cell::Decimal(total)),
        )
        .await?;
    Ok(OnchangeResult::none())
}

/// Live `onchange` when pricelist, currency or order date changes on a quotation: prices the lines
/// as [`follow_heads`] saves them, and refreshes the order totals.
pub(crate) async fn onchange_order_pricing(
    tx: &mut Transaction,
    order: &Records,
) -> Result<OnchangeResult> {
    let Some(head) = head_for_onchange(tx, order.env(), order).await? else {
        return Ok(OnchangeResult::none());
    };
    if is_quotation(tx, order).await? {
        let saved = order.origin();
        let converted = !saved.is_empty()
            && id_of(&saved.cell(tx, "currency_id").await?, "currency_id")? != Some(head.currency);
        for line in order.related(tx, "order_line").await?.iter() {
            if matches!(line.cell(tx, "display_type").await?, Cell::Str(_))
                || number(&line.cell(tx, "qty_invoiced").await?, "qty_invoiced")? > Decimal::ZERO
                || line.cell(tx, "is_downpayment").await? == Cell::Bool(true)
            {
                continue;
            }
            let Some(product) = id_of(&line.cell(tx, "product_id").await?, "product_id")? else {
                preview_unlisted(tx, &line, &head).await?;
                continue;
            };
            let Some(unit) = id_of(&line.cell(tx, "product_uom_id").await?, "product_uom_id")?
            else {
                continue;
            };
            let shown = prices(tx, &line).await?;
            let by_hand = saved_by_hand(tx, &line, shown).await?;
            let price = match by_hand {
                Some(saved) if !converted => saved,
                None if shown.0 != shown.1 => continue,
                _ => {
                    let quantity =
                        number(&line.cell(tx, "product_uom_qty").await?, "product_uom_qty")?;
                    let price = price_of(tx, order.env(), &head, product, quantity, unit).await?;
                    (price, price)
                }
            };
            line.write_base(
                tx,
                RawVals::new()
                    .set_cell("price_unit", Cell::Decimal(price.0))
                    .set_cell("technical_price_unit", Cell::Decimal(price.1)),
            )
            .await?;
            crate::bundle::preview(tx, &line, &head, false).await?;
        }
    }
    onchange_order_totals(tx, order).await
}

/// Unit price and technical price of a line.
async fn prices(tx: &mut Transaction, line: &Records) -> Result<(Decimal, Decimal)> {
    Ok((
        number(&line.cell(tx, "price_unit").await?, "price_unit")?,
        number(
            &line.cell(tx, "technical_price_unit").await?,
            "technical_price_unit",
        )?,
    ))
}

/// The prices the edited `line` is stored with, when its unit price was set by hand before and the
/// form, which shows the prices `shown`, gives neither a new price nor a new product.
async fn saved_by_hand(
    tx: &mut Transaction,
    line: &Records,
    shown: (Decimal, Decimal),
) -> Result<Option<(Decimal, Decimal)>> {
    let stored = line.origin();
    if stored.is_empty() {
        return Ok(None);
    }
    let saved = prices(tx, &stored).await?;
    // equal prices on the form are an earlier preview
    let untouched = shown.0 == saved.0 || shown.0 == shown.1;
    let same_product = id_of(&stored.cell(tx, "product_id").await?, "product_id")?
        == id_of(&line.cell(tx, "product_id").await?, "product_id")?;
    Ok((saved.0 != saved.1 && untouched && same_product).then_some(saved))
}

/// Live `onchange` when the fiscal position of a quotation changes: takes the taxes of the lines
/// again as [`follow_heads`] saves them, and refreshes the order totals.
pub(crate) async fn onchange_order_taxes(
    tx: &mut Transaction,
    order: &Records,
) -> Result<OnchangeResult> {
    let Some(head) = head_for_onchange(tx, order.env(), order).await? else {
        return Ok(OnchangeResult::none());
    };
    if is_quotation(tx, order).await? {
        let lines = order.related(tx, "order_line").await?;
        retax(tx, &lines, &head).await?;
        for line in lines.iter() {
            if line.cell(tx, "bundle_component_taxes").await? == Cell::Bool(true) {
                crate::bundle::preview(tx, &line, &head, false).await?;
            }
        }
    }
    onchange_order_totals(tx, order).await
}
