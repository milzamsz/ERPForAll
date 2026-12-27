// SPDX-License-Identifier: MIT OR Apache-2.0
//! The Value column of the dynamic Stock Report (`stock.report_stock_position`): a registered
//! report function.
//!
//! A quant is worth its share of the inventory cost pool of its company, product, lot and
//! location, counted only in a valued location (one with a company, internal or transit) and not
//! for consigned stock (an owner other than the company's own partner). The pools come from
//! `_inventory_cost_pools`, which the addon that keeps inventory costs overrides; without one a
//! quant has no cost and the report says so.
//!
//! The quants are read as the caller (record rules apply), only after the caller proved to be a
//! stock manager and only for the companies the report options selected.
use std::collections::{BTreeMap, BTreeSet};

use erp_addon_reporting::functions::{NativeRequest, NativeValues};
use erp_addon_reporting::options::Options;
use erp_addon_reporting::provider::ReportCx;
use erp_addon_reporting::settings::EXPORT_MAX_ROWS;
use erp_sdk::money::{ExactRatio, Increment, RoundingMode};
use erp_sdk::prelude::*;
use erp_sdk::serde_json::json;
use erp_sdk::{BoxFuture, Load};

const MANAGERS: &str = "stock.group_stock_manager";

erp_addon_reporting::expression_function_declarations!(
    QUANT_VALUE,
    "stock_account.quant_value",
    quant_value,
    quant_domain
);

fn quant_value<'a>(
    cx: &'a mut ReportCx<'_>,
    options: &'a Options,
    request: NativeRequest<'a>,
) -> BoxFuture<'a, Result<NativeValues>> {
    Box::pin(value(cx, options, request))
}

fn id_of(value: &GroupValue) -> Result<Option<i64>> {
    match value {
        GroupValue::Records(_) => Ok(value.record_id().map(|r| r.get())),
        GroupValue::False | GroupValue::Null => Ok(None),
        other => Err(Error::internal(format!(
            "stock_account: a quant group key reads as {other:?}"
        ))),
    }
}

fn number(row: &BTreeMap<String, Value>, key: &str) -> Result<Decimal> {
    match row.get(key) {
        Some(Value::Decimal(d)) => Ok(*d),
        Some(Value::Int(n)) => Ok(Decimal::from(*n)),
        Some(Value::Float(f)) => Decimal::try_from(*f)
            .map_err(|_| Error::internal(format!("stock_account: {key} is not finite"))),
        other => Err(Error::internal(format!(
            "stock_account: {key} reads as {other:?}"
        ))),
    }
}

fn id(row: &BTreeMap<String, Value>, key: &str) -> Result<Option<i64>> {
    match row.get(key) {
        Some(Value::Int(n)) => Ok(Some(*n)),
        Some(Value::False) => Ok(None),
        other => Err(Error::internal(format!(
            "stock_account: {key} reads as {other:?}"
        ))),
    }
}

fn quant_domain<'a>(
    env: &'a Env,
    tx: &'a mut Transaction,
    options: &'a Options,
    model: &'a str,
) -> BoxFuture<'a, Result<Domain>> {
    Box::pin(async move { Ok(eligible(env, tx, options, model).await?.0) })
}

async fn eligible(
    env: &Env,
    tx: &mut Transaction,
    options: &Options,
    model: &str,
) -> Result<(Domain, Option<i64>)> {
    if !tx.has_group(env, MANAGERS).await? {
        return Err(Error::access(
            "The value of the stock is for stock managers.",
        ));
    }
    if model != "stock.quant" {
        return Err(Error::validation(
            "Stock valuation requires the stock.quant model.",
        ));
    }
    let companies = &options.companies;
    let rows = env
        .records("res.company")?
        .browse(companies.iter().copied())?
        .read_with(tx, &["partner_id", "currency_id"], Load::Raw)
        .await?;
    let mut company_domains = Vec::with_capacity(rows.len());
    let mut currency = None;
    for row in &rows {
        let company = id(row, "id")?.ok_or_else(|| Error::internal("Company id is missing."))?;
        let partner = id(row, "partner_id")?;
        let expected = id(row, "currency_id")?.ok_or_else(|| {
            Error::validation("Set the company's currency before opening Stock Value.")
        })?;
        if currency
            .replace(expected)
            .is_some_and(|previous| previous != expected)
        {
            return Err(Error::validation(
                "Choose companies with the same currency to show Stock Value.",
            ));
        }
        let mut owned = Domain::from_json(&json!([["owner_id", "=", false]]))?;
        if let Some(partner) = partner {
            owned = owned | Domain::from_json(&json!([["owner_id", "=", partner]]))?;
        }
        company_domains.push(
            owned
                & Domain::from_json(&json!([
                    ["company_id", "=", company],
                    ["location_id.company_id", "=", company]
                ]))?,
        );
    }
    let valued = Domain::or(company_domains)
        & Domain::from_json(&json!([[
            "location_id.usage",
            "in",
            ["internal", "transit"]
        ]]))?;
    Ok((valued, currency))
}

async fn value(
    cx: &mut ReportCx<'_>,
    options: &Options,
    request: NativeRequest<'_>,
) -> Result<NativeValues> {
    let env = cx.env().clone();
    let max_rows = cx.bounds().export_max_rows;
    let limit = u64::try_from(max_rows + 1)
        .map_err(|_| Error::internal("The stock valuation row limit does not fit u64."))?;
    let (valued, currency) = eligible(&env, cx.tx(), options, request.model).await?;
    let mut by: Vec<&str> = request.group.into_iter().collect();
    let financial = env.registry().model("stock.cost.pool").is_some();
    if financial && !by.contains(&"location_id") {
        by.push("location_id");
    }
    for field in ["product_id", "lot_id", "company_id"] {
        if !by.contains(&field) {
            by.push(field);
        }
    }
    let args = ReadGroup::new(request.domain & valued)
        .groupby(by.iter().map(|f| (*f).to_owned()))
        .aggregates(["quantity:sum"])
        .limit(limit);
    let groups = env
        .records(request.model)?
        ._read_group(cx.tx(), args)
        .await?;
    if groups.len() > max_rows {
        return Err(Error::validation(format!(
            "The value of the stock needs more than {max_rows} product, lot and company groups (setting {EXPORT_MAX_ROWS})."
        )));
    }
    let at = |name: &str| by.iter().position(|f| *f == name);
    let (product_at, lot_at, company_at) = (
        at("product_id").ok_or_else(|| Error::internal("stock_account: no product key"))?,
        at("lot_id").ok_or_else(|| Error::internal("stock_account: no lot key"))?,
        at("company_id").ok_or_else(|| Error::internal("stock_account: no company key"))?,
    );
    let mut quants = Vec::new();
    for row in groups.rows() {
        let key = |i: usize| -> Result<Option<i64>> {
            id_of(
                row.get(i)
                    .ok_or_else(|| Error::internal("stock_account: a group row lacks its key"))?,
            )
        };
        let quantity = match row.get(by.len()) {
            Some(GroupValue::Decimal(d)) => *d,
            Some(GroupValue::Int(n)) => Decimal::from(*n),
            Some(GroupValue::Float(f)) => Decimal::try_from(*f)
                .map_err(|_| Error::validation("A stock quantity is not a finite number."))?,
            Some(GroupValue::Null | GroupValue::False) => Decimal::ZERO,
            None => {
                return Err(Error::internal(
                    "Stock valuation aggregate row lacks its quantity.",
                ));
            }
            Some(other) => {
                return Err(Error::internal(format!(
                    "stock_account: a quantity sum reads as {other:?}"
                )));
            }
        };
        let group = request.group.map(|_| key(0)).transpose()?.flatten();
        quants.push((
            group,
            key(company_at)?,
            key(product_at)?,
            key(lot_at)?,
            quantity,
            at("location_id").map(key).transpose()?.flatten(),
        ));
    }
    let mut products: Vec<i64> = quants.iter().filter_map(|q| q.2).collect();
    products.sort_unstable();
    products.dedup();
    if products.is_empty() {
        return Ok(if request.group.is_none() {
            vec![(None, Decimal::ZERO)]
        } else {
            Vec::new()
        });
    }

    let mut financial_pools = BTreeMap::new();
    if financial {
        let keys: Vec<_> = quants
            .iter()
            .filter(|q| !q.4.is_zero())
            .map(|q| json!({"co":q.1,"product":q.2,"lot":q.3,"location":q.5}))
            .collect();
        let pools: Value = env
            .records("stock.quant")?
            .call(
                cx.tx(),
                "_inventory_cost_pools",
                (Value::Json(Arc::new(json!(keys))),),
            )
            .await?;
        let Value::Json(values) = pools else {
            return Err(Error::invariant("Invalid inventory pool response."));
        };
        for row in values
            .as_array()
            .ok_or_else(|| Error::invariant("Invalid inventory pool response."))?
        {
            let decimal = |i: usize| {
                row[i]
                    .as_str()
                    .and_then(|s| s.parse::<Decimal>().ok())
                    .ok_or_else(|| Error::invariant("Invalid inventory pool balance."))
            };
            financial_pools.insert(
                (
                    row[0].as_i64(),
                    row[1].as_i64(),
                    row[2].as_i64(),
                    row[3].as_i64(),
                ),
                (decimal(4)?, decimal(5)?),
            );
        }
    }
    let id_currency =
        currency.ok_or_else(|| Error::validation("Select a company currency for Stock Value."))?;
    let currencies = env
        .records("res.currency")?
        .browse([id_currency])?
        .read_with(cx.tx(), &["rounding"], Load::Raw)
        .await?;
    let selected = currencies
        .first()
        .ok_or_else(|| Error::validation("Stock Value could not read the company currency."))?;
    let increment = Increment::new(number(selected, "rounding")?)?;
    let mut sums: BTreeMap<Option<i64>, ExactRatio> = BTreeMap::new();
    let mut missing = BTreeSet::new();
    for (group, company, product, lot, quantity, location) in quants {
        if quantity.is_zero() {
            continue;
        }
        let Some((units, cost)) = financial_pools.get(&(company, product, lot, location)) else {
            let prod_hint = product
                .map(|id| format!(" (product id {id})"))
                .unwrap_or_default();
            return Err(Error::validation(format!(
                "A stock line{prod_hint} has no inventory cost. Publish an inventory posting book in Inventory Accounting before requesting Stock Value."
            )));
        };
        if units.is_zero() {
            missing
                .insert(product.ok_or_else(|| Error::invariant("A stock line has no product."))?);
            continue;
        }
        // Multiply the exact share, then round once per displayed group.
        let worth = ExactRatio::quotient(quantity, *units)?
            .checked_mul(&ExactRatio::from_decimal(*cost)?)?;
        let sum = sums.entry(group).or_insert_with(ExactRatio::zero);
        *sum = sum.checked_add(&worth)?;
    }
    if !missing.is_empty() {
        let visible = env
            .records("product.product")?
            .browse(missing.iter().copied().take(5))?
            .filtered_access(cx.tx(), erp_sdk::Operation::Read)
            .await?;
        let names = visible.cells(cx.tx(), "display_name").await?;
        let labels: BTreeMap<_, _> = visible.ids().into_iter().zip(names).collect();
        return Err(missing_openings(&missing, &labels));
    }
    if request.group.is_none() && sums.is_empty() {
        return Ok(vec![(None, Decimal::ZERO)]);
    }
    sums.into_iter()
        .map(|(group, worth)| {
            Ok((
                group,
                worth.quantize(&increment, RoundingMode::HalfAwayFromZero)?,
            ))
        })
        .collect()
}

fn missing_openings(products: &BTreeSet<i64>, labels: &BTreeMap<i64, Cell>) -> Error {
    let examples = products
        .iter()
        .take(5)
        .map(|id| match labels.get(id) {
            Some(Cell::Str(name)) => format!("{name} (product id {id})"),
            _ => format!("product id {id}"),
        })
        .collect::<Vec<_>>()
        .join(", ");
    Error::validation(format!(
        "Products with physical stock but no financial balance in the active inventory book ({}) include {examples}. Review their approved opening inventory.",
        products.len(),
    ))
}

erp_sdk::model_ref!(Quant = "stock.quant");
#[extend(Quant, addon = "stock_account")]
struct ValuedQuant {}
#[methods(Quant, addon = "stock_account")]
impl ValuedQuant {
    #[method]
    async fn _inventory_cost_pools(
        _this: &RecordSet<Quant>,
        _tx: &mut Transaction,
        _groups: Value,
    ) -> Result<Value> {
        Ok(Value::Json(Arc::new(json!([]))))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_openings_name_up_to_five_distinct_products_and_count_all() {
        let products = BTreeSet::from([12, 12, 13, 14, 15, 16, 17]);
        let names = BTreeMap::from([(12, Cell::Str("Scanner".into()))]);
        let error = missing_openings(&products, &names);
        assert!(error.message().contains("(6)"));
        assert!(error.message().contains("Scanner (product id 12)"));
        assert!(error.message().contains("product id 16"));
        assert!(!error.message().contains("product id 17"));
    }
}
