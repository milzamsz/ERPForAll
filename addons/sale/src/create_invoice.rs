// SPDX-License-Identifier: MIT OR Apache-2.0
//! Create one ordinary draft customer invoice from one confirmed order.

use std::collections::BTreeMap;

use erp_addon_account::moves::DiscountBase as Goods;
use erp_sdk::BigInt;
use erp_sdk::money::{Increment, RoundingMode};
use erp_sdk::prelude::*;
use erp_sdk::settings::ParameterDecl;
use erp_sdk::{Command, Context, Operation, ValueMap};

use crate::SaleOrder;
use crate::invoice_lineage::readable_fields;

mod combined;

const LIMIT_KEY: &str = "sale.max_invoice_source_rows";

fn parameters() -> Result<Vec<ParameterDecl>> {
    Ok(vec![ParameterDecl::integer(
        LIMIT_KEY,
        "Source lines or tax links in one Sales invoice",
        10_000,
        (1, 100_000),
    )?])
}
erp_sdk::system_parameters!(parameters);

fn decode(error: impl std::error::Error + Send + Sync + 'static) -> Error {
    Error::db("Reading the sales invoice sources failed.").with_source(error)
}

fn too_many(limit: i64) -> Error {
    Error::user(format!(
        "Creating this invoice exceeds {LIMIT_KEY} ({limit})."
    ))
}

#[methods(SaleOrder, addon = "sale")]
impl SaleOrder {
    /// Create and open an unposted customer invoice for remaining order- or delivery-policy quantities.
    #[method]
    #[rpc(effect = write)]
    async fn action_create_draft_invoice(
        this: &RecordSet<SaleOrder>,
        tx: &mut Transaction,
    ) -> Result<Value> {
        let order = this.as_records();
        let order_id = order.ensure_one()?.int()?;
        authorize_billing(tx, order).await?;
        tx.savepoint(async |tx| create_draft(tx, order, order_id, None).await)
            .await
    }
}

/// Issuing an invoice requires accounting authority and access to the confirmed terms.
pub(super) async fn authorize_billing(tx: &mut Transaction, orders: &Records) -> Result<()> {
    orders.check_access(tx, Operation::Read).await?;
    if !orders.env().su()
        && !tx
            .has_group(orders.env(), "account.group_account_user")
            .await?
    {
        return Err(Error::access(
            "An Accounting User is required to invoice a sales order.",
        ));
    }
    Ok(())
}

/// Check the selected company on the original caller, including for an automatic draft.
pub(super) async fn admitted_company(tx: &mut Transaction, order: &Records) -> Result<i64> {
    let company = order.cell(tx, "company_id").await?;
    let Cell::Id(company_id) = company else {
        return Err(Error::invariant("The sales order requires a company."));
    };
    let caller = order.env();
    if !caller.su()
        && !tx
            .companies(caller)
            .await?
            .iter()
            .any(|company| company.get() == company_id)
    {
        return Err(Error::access(
            "Select the sales order's company before creating its invoice.",
        ));
    }
    Ok(company_id)
}

pub(super) async fn create_draft(
    tx: &mut Transaction,
    order: &Records,
    order_id: i64,
    requested: Option<Decimal>,
) -> Result<Value> {
    tx.flush().await?;
    order.lock_for_update(tx, true).await?;
    if order.cell(tx, "state").await? != Cell::Str("sale".into()) {
        return Err(Error::user(
            "Confirm the sales order before creating its invoice.",
        ));
    }
    if order.cell(tx, "invoicing_closed").await? == Cell::Bool(true) {
        return Err(Error::user("Reopen invoicing on the sales order first."));
    }
    let company_id = admitted_company(tx, order).await?;
    let caller = order.env();
    // Carry only the admitted company and principal into Accounting, so a caller cannot
    // inject defaults or internal accounting validation switches into the derived document.
    let env = caller.with_context_replaced(Context::new().with_company_id(company_id));
    let invoices = env.records("account.move")?;
    invoices.check_access(tx, Operation::Create).await?;
    for field in ["partner_invoice_id", "currency_id", "payment_term_id"] {
        order
            .related(tx, field)
            .await?
            .check_access(tx, Operation::Read)
            .await?;
    }
    let limit = erp_sdk::params::get_int(tx, &crate::ADDON, LIMIT_KEY).await?;
    let (move_type, items) = invoice_items(tx, &env, order_id, limit).await?;
    let is_refund = move_type == "out_refund";
    let name = order.cell(tx, "name").await?;
    let vals = invoice_values(tx, order, move_type, company_id, name, items).await?;
    let invoice = invoices.create(tx, vec![vals]).await?;
    invoice.check_access(tx, Operation::Read).await?;
    if !is_refund {
        crate::downpayment::POLICY
            .deduct(tx, order, &invoice, requested)
            .await?;
    }
    let views = tx.query(
        "SELECT res_id::int8 FROM ir_model_data WHERE module='account' AND name='view_invoice_form' AND model='ir.ui.view'",
        &[],
    ).await?;
    let [view] = views.as_slice() else {
        return Err(Error::invariant("The customer invoice form is missing."));
    };
    let view_id: i64 = view.try_get(0).map_err(decode)?;
    Ok(Value::Map(
        ValueMap::from([
            ("type".into(), Value::str("ir.actions.act_window")),
            (
                "name".into(),
                Value::str(if is_refund {
                    "Credit Note"
                } else {
                    "Customer Invoice"
                }),
            ),
            ("res_model".into(), Value::str("account.move")),
            ("res_id".into(), Value::Int(invoice.ensure_one()?.int()?)),
            (
                "views".into(),
                Value::list([Value::list([Value::Int(view_id), Value::str("form")])]),
            ),
            ("target".into(), Value::str("new")),
        ])
        .into(),
    ))
}

async fn invoice_values(
    tx: &mut Transaction,
    order: &Records,
    move_type: &str,
    company_id: i64,
    name: Cell,
    items: Vec<Command>,
) -> Result<RawVals> {
    let mut vals = RawVals::new()
        .set_cell("move_type", Cell::Str(move_type.into()))
        .set_cell("company_id", Cell::Id(company_id))
        .set_cell("ref", name.clone())
        .set_cell("invoice_origin", name)
        .set_cell("partner_id", order.cell(tx, "partner_invoice_id").await?)
        .set_cell("currency_id", order.cell(tx, "currency_id").await?)
        .set_commands("invoice_line_ids", items);
    if let term @ Cell::Id(_) = order.cell(tx, "payment_term_id").await? {
        vals.insert("invoice_payment_term_id".into(), term);
    }
    // without an order salesperson the invoice takes Accounting's default
    if let salesperson @ Cell::Id(_) = order.cell(tx, "user_id").await? {
        vals.insert("invoice_user_id".into(), salesperson);
    }
    Ok(vals)
}

async fn invoice_items(
    tx: &mut Transaction,
    env: &Env,
    order: i64,
    limit: i64,
) -> Result<(&'static str, Vec<Command>)> {
    let candidates = tx
        .query(
            "SELECT id::int8 FROM sale_order_line WHERE order_id=$1 ORDER BY sequence,id LIMIT $2",
            &[&order, &(limit + 1)],
        )
        .await?;
    let ids = candidates
        .iter()
        .map(|row| row.try_get::<_, i64>(0).map_err(decode))
        .collect::<Result<Vec<_>>>()?;
    let lines = env.records("sale.order.line")?.browse(ids)?;
    lines.check_access(tx, Operation::Read).await?;
    readable_fields(
        tx,
        &lines,
        &[
            "sequence",
            "product_id",
            "name",
            "discount",
            "price_unit",
            "product_uom_id",
            "tax_ids",
            "product_uom_qty",
            "qty_invoiced",
            "qty_to_invoice",
            "invoice_status",
            "bundle_snapshot",
            "invoice_policy",
            "is_downpayment",
            "display_type",
            "analytic_account_id",
            "analytic_distribution",
            "service_start_date",
            "service_end_date",
        ],
    )
    .await?;
    if lines.len() as i64 > limit {
        return Err(too_many(limit));
    }
    lines.lock_for_update(tx, true).await?;
    let policies = lines.cells(tx, "invoice_policy").await?;
    let quantities = lines.cells(tx, "qty_to_invoice").await?;
    let kinds = lines.cells(tx, "display_type").await?;
    let advances = lines.cells(tx, "is_downpayment").await?;
    let snapshots = lines.cells(tx, "bundle_snapshot").await?;
    let ordered = lines.cells(tx, "product_uom_qty").await?;
    let invoiced = lines.cells(tx, "qty_invoiced").await?;
    let prices = lines.cells(tx, "price_unit").await?;
    let rates = lines.cells(tx, "discount").await?;
    let discounts = crate::line::discount_lines(&RecordSet::try_from(lines.clone())?, tx).await?;
    let package_lines: Vec<_> = lines
        .ids()
        .into_iter()
        .zip(&snapshots)
        .filter_map(|(id, snapshot)| matches!(snapshot, Cell::Json(_)).then_some(id))
        .collect();
    // A partial component credit can leave the number of complete invoiced packages
    // unchanged. Publish an MVCC version so concurrent draft requests cannot claim it twice.
    if !package_lines.is_empty() {
        tx.execute(
            "UPDATE sale_order_line SET write_date=write_date WHERE id=ANY($1)",
            &[&package_lines],
        )
        .await?;
    }
    let digits = erp_addon_base::decimal_precision::precision_get(env, tx, "Product Unit").await?;
    let precision = Increment::from_places(digits).map_err(|e| Error::validation(e.to_string()))?;
    let candidates = lines.ids();
    let taxes = source_taxes(tx, env, &candidates, limit).await?;
    // A lower price does not lower a fixed tax per unit: a discount line never has one.
    let rates_of = |id: i64| -> Vec<i64> {
        let own = taxes.get(&id).into_iter().flatten();
        own.filter(|(_, fixed)| !fixed)
            .map(|(tax, _)| tax.get())
            .collect()
    };
    // What the goods cost by their taxes, on the order and on its invoices with this one.
    let mut goods: BTreeMap<Vec<i64>, Goods> = BTreeMap::new();
    let mut eligible = Vec::new();
    // The ordered quantity, the billed one and the price of the discount lines.
    let mut reductions = BTreeMap::new();
    for (index, id) in candidates.into_iter().enumerate() {
        if !matches!(kinds[index], Cell::Null) {
            continue;
        }
        if !matches!(&policies[index], Cell::Str(policy) if matches!(policy.as_ref(), "order" | "delivery"))
        {
            return Err(Error::validation(
                "Choose an invoicing policy for the sales line.",
            ));
        }
        let Cell::Decimal(qty) = quantities[index] else {
            return Err(Error::invariant("A sales line quantity must be numeric."));
        };
        let qty = precision
            .quantize(qty, RoundingMode::HalfAwayFromZero)
            .map_err(|e| Error::validation(e.to_string()))?;
        if advances[index] == Cell::Bool(true) {
            // A deposit is a monetary balance. A partial application does not
            // consume a whole tracking-line quantity.
            continue;
        }
        let count = crate::amounts::number(&ordered[index], "ordered")?;
        let before = crate::amounts::number(&invoiced[index], "invoiced")?;
        let price = crate::amounts::number(&prices[index], "price_unit")?;
        let rate = crate::amounts::number(&rates[index], "discount")?;
        if discounts[index] {
            reductions.insert(id, (count, before, line_value(Decimal::ONE, price, rate)?));
            eligible.push((id, qty));
            continue;
        }
        let package = crate::bundle::snapshot(&snapshots[index])?.is_some_and(|s| s.mode == "pick");
        if !package {
            let own = goods.entry(rates_of(id)).or_default();
            own.ordered = sum([own.ordered, line_value(count, price, rate)?])?;
            own.billed = sum([own.billed, line_value(sum([before, qty])?, price, rate)?])?;
            if qty.is_zero() {
                continue;
            }
        }
        eligible.push((id, qty));
    }
    if eligible.is_empty() {
        return Err(Error::user(
            "This order has no remaining quantities to invoice.",
        ));
    }
    let ids = eligible.iter().map(|(id, _)| *id).collect::<Vec<_>>();
    let source = lines.browse(ids)?;
    for field in ["product_id", "product_uom_id", "analytic_account_id"] {
        source
            .related(tx, field)
            .await?
            .check_access(tx, Operation::Read)
            .await?;
    }
    let products = source.cells(tx, "product_id").await?;
    let units = source.cells(tx, "product_uom_id").await?;
    let sequences = source.cells(tx, "sequence").await?;
    let descriptions = source.cells(tx, "name").await?;
    let prices = source.cells(tx, "price_unit").await?;
    let discounts = source.cells(tx, "discount").await?;
    let analytics = source.cells(tx, "analytic_account_id").await?;
    let distributions = source.cells(tx, "analytic_distribution").await?;
    let service_starts = source.cells(tx, "service_start_date").await?;
    let service_ends = source.cells(tx, "service_end_date").await?;
    let price_step = crate::amounts::price_increment(tx, env).await?;
    let mut rows = Vec::new();
    let mut headings = BTreeMap::new();
    for (index, (id, qty)) in eligible.into_iter().enumerate() {
        let line = source.browse([id])?;
        let base = RawVals::new()
            .set_cell("sale_line_id", Cell::Id(id))
            .set_cell("sequence", sequences[index].clone())
            .set_cell("analytic_account_id", analytics[index].clone())
            .set_cell("analytic_distribution", distributions[index].clone())
            .set_cell("service_start_date", service_starts[index].clone())
            .set_cell("service_end_date", service_ends[index].clone());
        let price = crate::amounts::number(&prices[index], "price_unit")?;
        let discount = crate::amounts::number(&discounts[index], "discount")?;
        let snap = crate::bundle::snapshot(&line.cell(tx, "bundle_snapshot").await?)?;
        if let Some(snap) = snap.as_ref()
            && snap.mode == "pick"
        {
            let rounding = snap.rounding;
            let order_qty =
                crate::amounts::number(&line.cell(tx, "product_uom_qty").await?, "quantity")?;
            let allocated = crate::bundle::unit_prices(snap, price, discount, order_qty, rounding)?;
            let Cell::Str(policy) = line.cell(tx, "invoice_policy").await? else {
                return Err(Error::validation(
                    "Choose an invoicing policy for the package.",
                ));
            };
            let balance = crate::bundle::invoice_balance(tx, &line, &policy, snap).await?;
            let amounts = crate::bundle::part_amounts(
                snap,
                line_value(order_qty, price, discount)?,
                rounding,
            )?;
            let own = rates_of(id);
            let Cell::Str(name) = &descriptions[index] else {
                return Err(Error::invariant("Missing sales package name."));
            };
            headings.insert(id, name.clone());
            for (((part, remaining), unit_price), amount) in snap
                .parts
                .iter()
                .zip(balance.outstanding)
                .zip(allocated)
                .zip(amounts)
            {
                let slot = |of: &BTreeMap<i64, Decimal>| of.get(&part.slot).copied();
                let billed_amount = slot(&balance.billed_amount).unwrap_or_default();
                let same_taxes = own.iter().copied().filter(|tax| part.taxes.contains(tax));
                let goods = goods.entry(same_taxes.collect()).or_default();
                goods.ordered = sum([goods.ordered, amount])?;
                goods.billed = sum([goods.billed, billed_amount])?;
                if remaining.is_zero() {
                    continue;
                }
                let amount = crate::bundle::installment_amount(
                    unit_price,
                    slot(&balance.billed).unwrap_or_default(),
                    billed_amount,
                    remaining,
                    rounding,
                )?;
                goods.billed = sum([goods.billed, amount])?;
                let tax_records = env
                    .records("account.tax")?
                    .browse(part.taxes.iter().copied())?;
                tax_records.check_access(tx, Operation::Read).await?;
                let vals = base
                    .clone()
                    .set_cell(
                        "sale_bundle_slot",
                        Cell::BigInt(BigInt::from_i64(part.slot)),
                    )
                    .set_cell("product_id", Cell::Id(part.product))
                    .set_cell("product_uom_id", Cell::Id(part.unit))
                    .set_cell("name", Cell::Str(format!("{name} · {}", part.name).into()))
                    .set_cell("discount", Cell::Decimal(Decimal::ZERO))
                    .set_commands(
                        "tax_ids",
                        [Command::set(tax_records.rec_ids().iter().copied())],
                    );
                // A price with too many decimals is billed on two lines that add up.
                for (quantity, unit_price) in erp_addon_product::bundle::split_price(
                    amount,
                    remaining,
                    price_step.as_decimal(),
                    rounding,
                )? {
                    rows.push((
                        vals.clone()
                            .set_cell("price_unit", Cell::Decimal(unit_price)),
                        quantity,
                        crate::bundle::mul(quantity, unit_price)?,
                    ));
                }
            }
        } else {
            let description = match (&descriptions[index], snap) {
                (Cell::Str(name), Some(data)) => Cell::Str(
                    std::iter::once(name.to_string())
                        .chain(
                            data.parts
                                .iter()
                                .map(|p| format!("{} × {}", p.qty.normalize(), p.name)),
                        )
                        .collect::<Vec<_>>()
                        .join("\n")
                        .into(),
                ),
                (value, _) => value.clone(),
            };
            let vals = base
                .set_cell("product_id", products[index].clone())
                .set_cell("product_uom_id", units[index].clone())
                .set_cell("name", description)
                .set_cell("price_unit", prices[index].clone())
                .set_cell("discount", discounts[index].clone())
                .set_commands(
                    "tax_ids",
                    [Command::set(
                        taxes.get(&id).into_iter().flatten().map(|(tax, _)| *tax),
                    )],
                );
            rows.push((vals, qty, line_value(qty, price, discount)?));
        }
        if rows.len() as i64 > limit {
            return Err(too_many(limit));
        }
    }
    // A discount goes with the goods: as much of it is billed as of the goods with its taxes, or
    // of all goods when none has them. So a return takes its part of the discount back.
    let every = goods.values().try_fold(Goods::default(), |every, own| {
        Ok::<_, Error>(Goods {
            ordered: sum([every.ordered, own.ordered])?,
            billed: sum([every.billed, own.billed])?,
        })
    })?;
    for (vals, qty, value) in &mut rows {
        let Some(Cell::Id(id)) = vals.get("sale_line_id") else {
            continue;
        };
        if let Some((count, before, price)) = reductions.get(id) {
            *qty = every.discount_units(goods.get(&rates_of(*id)), *count, &precision)? - before;
            *value = crate::bundle::mul(*qty, *price)?;
        }
    }
    rows.retain(|(_, qty, _)| !qty.is_zero());
    let net = sum(rows.iter().map(|(.., value)| *value))?;
    if rows.is_empty() {
        return Err(Error::user(
            "This order has no remaining quantities to invoice.",
        ));
    }
    let is_refund = net < Decimal::ZERO
        || (net.is_zero() && rows.iter().all(|(_, qty, _)| *qty < Decimal::ZERO));
    let move_type = if is_refund {
        "out_refund"
    } else {
        "out_invoice"
    };
    let mut commands = Vec::new();
    for (vals, qty, _) in rows {
        if let Some(Cell::Id(id)) = vals.get("sale_line_id")
            && let Some(title) = headings.remove(id)
        {
            commands.push(Command::create(
                RawVals::new()
                    .set_cell(
                        "sequence",
                        vals.get("sequence").cloned().unwrap_or(Cell::Int(10)),
                    )
                    .set_cell("display_type", Cell::Str("line_section".into()))
                    .set_cell("name", Cell::Str(title)),
            ));
        }
        commands.push(Command::create(vals.set_cell(
            "quantity",
            Cell::Decimal(if is_refund { -qty } else { qty }),
        )));
    }
    Ok((move_type, commands))
}

/// `quantity` at `price`, less the line discount in percent.
fn line_value(quantity: Decimal, price: Decimal, discount: Decimal) -> Result<Decimal> {
    crate::bundle::mul(
        crate::bundle::mul(quantity, price)?,
        Decimal::ONE - discount / Decimal::from(100),
    )
}

fn sum(values: impl IntoIterator<Item = Decimal>) -> Result<Decimal> {
    values
        .into_iter()
        .try_fold(Decimal::ZERO, |total, value| total.checked_add(value))
        .ok_or_else(|| Error::validation("Invoice amount exceeds the supported range."))
}

/// The taxes of each line, and whether each is a fixed amount per unit.
async fn source_taxes(
    tx: &mut Transaction,
    env: &Env,
    ids: &[i64],
    limit: i64,
) -> Result<BTreeMap<i64, Vec<(RecId, bool)>>> {
    // The regular many-to-many reader omits hidden taxes. Admit every association so
    // an invoice cannot silently lose a tax the caller lacks permission to read.
    let rows = tx
        .query(
            "SELECT r.sale_order_line_id::int8, r.account_tax_id::int8, t.amount_type='fixed'
        FROM account_tax_sale_order_line_rel r JOIN account_tax t ON t.id=r.account_tax_id
        WHERE r.sale_order_line_id=ANY($1) ORDER BY r.sale_order_line_id,r.account_tax_id LIMIT $2",
            &[&ids, &(limit + 1)],
        )
        .await?;
    let mut by_line: BTreeMap<i64, Vec<(RecId, bool)>> = BTreeMap::new();
    for row in &rows {
        let line: i64 = row.try_get(0).map_err(decode)?;
        let tax: i64 = row.try_get(1).map_err(decode)?;
        by_line.entry(line).or_default().push((
            RecId::from_real(tax).ok_or_else(|| Error::invariant("Invalid sales tax identity."))?,
            row.try_get(2).map_err(decode)?,
        ));
    }
    env.records("account.tax")?
        .browse_ids(by_line.values().flatten().map(|(tax, _)| *tax))
        .check_access(tx, Operation::Read)
        .await?;
    if rows.len() as i64 > limit {
        return Err(too_many(limit));
    }
    Ok(by_line)
}
