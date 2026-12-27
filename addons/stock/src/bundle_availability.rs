// SPDX-License-Identifier: MIT OR Apache-2.0
//! How many complete bundles can be picked with free, company-owned stock?
use crate::quant::StockQuant;
use erp_addon_product::{ProductProduct, ProductTemplate};
use erp_sdk::Operation;
use erp_sdk::prelude::*;
use erp_sdk::serde_json::{Value as Json, json};
use std::collections::BTreeMap;

fn invalid() -> Error {
    Error::validation("Select a valid warehouse and a visible configuration for this bundle.")
}

// Use one group query for all selected variants. Custom quant rules remain effective; consigned
// balances belong to someone else. A register sells a component without a lot number, so POS
// requests only the balances without one.
async fn free(
    env: &Env,
    tx: &mut Transaction,
    company: i64,
    location: i64,
    ids: &[i64],
    lotless_only: bool,
) -> Result<BTreeMap<i64, Decimal>> {
    let root = env.records("stock.location")?.browse([location])?;
    root.check_access(tx, Operation::Read).await?;
    if !env.companies()?.iter().any(|c| c.get() == company)
        || matches!(root.cell(tx,"company_id").await?, Cell::Id(id) if id != company)
        || root.cell(tx, "usage").await? != Cell::Str("internal".into())
    {
        return Err(invalid());
    }
    env.records("product.product")?
        .browse(ids.to_vec())?
        .check_access(tx, Operation::Read)
        .await?;
    let mut domain = Domain::field("company_id")?.eq(company)
        & Domain::field("product_id")?.in_(ids.to_vec())
        & Domain::field("owner_id")?.eq(false)
        & Domain::field("location_id")?.child_of(vec![location])
        & Domain::field("location_id.usage")?.eq("internal");
    if lotless_only {
        domain = domain & Domain::field("lot_id")?.eq(false);
    }
    let groups = env
        .records("stock.quant")?
        ._read_group(
            tx,
            ReadGroup::new(domain)
                .groupby(["product_id"])
                .aggregates(["quantity:sum", "reserved_quantity:sum"]),
        )
        .await?;
    let mut result = BTreeMap::new();
    for row in groups.rows() {
        let [
            p,
            GroupValue::Decimal(on_hand),
            GroupValue::Decimal(reserved),
        ] = row.as_slice()
        else {
            return Err(Error::invariant("Invalid bundle availability aggregate."));
        };
        let id = p.record_id().ok_or_else(invalid)?.get();
        let available = on_hand.checked_sub(*reserved).ok_or_else(invalid)?;
        result.insert(id, available.max(Decimal::ZERO));
    }
    Ok(result)
}

#[methods(StockQuant, addon = "stock")]
impl StockQuant {
    #[method]
    async fn _bundle_free_qty_v1(
        this: &RecordSet<StockQuant>,
        tx: &mut Transaction,
        company: i64,
        product: i64,
        location: i64,
    ) -> Result<Decimal> {
        Ok(free(this.env(), tx, company, location, &[product], true)
            .await?
            .get(&product)
            .copied()
            .unwrap_or(Decimal::ZERO))
    }
}

fn requirements(
    def: &Json,
    product: i64,
    mut choices: BTreeMap<i64, i64>,
) -> Result<BTreeMap<i64, Decimal>> {
    if def["mode"] == "stock" && choices.is_empty() {
        return Ok(BTreeMap::from([(product, Decimal::ONE)]));
    }
    if def["mode"] != "pick" {
        return Err(invalid());
    }
    let mut demand = BTreeMap::<i64, Decimal>::new();
    for slot in def["slots"].as_array().ok_or_else(invalid)? {
        let slot_id = slot["id"].as_i64().ok_or_else(invalid)?;
        let id = choices
            .remove(&slot_id)
            .or_else(|| slot["default_product_id"].as_i64())
            .ok_or_else(invalid)?;
        if !slot["options"]
            .as_array()
            .ok_or_else(invalid)?
            .iter()
            .any(|opt| opt["product_id"].as_i64() == Some(id))
        {
            return Err(invalid());
        }
        let qty = Decimal::from_str_exact(slot["qty"].as_str().ok_or_else(invalid)?)
            .map_err(|_| invalid())?;
        if qty <= Decimal::ZERO {
            return Err(invalid());
        }
        let required = demand.entry(id).or_default();
        *required = required.checked_add(qty).ok_or_else(invalid)?;
    }
    if !choices.is_empty() || demand.is_empty() {
        return Err(invalid());
    }
    Ok(demand)
}

fn capacity(demand: &BTreeMap<i64, Decimal>, balances: &BTreeMap<i64, Decimal>) -> Result<Decimal> {
    demand
        .iter()
        .map(|(id, qty)| {
            let available = balances.get(id).copied().unwrap_or_default();
            let complete = erp_sdk::money::ExactRatio::quotient(available, *qty)?.quantize(
                &erp_sdk::money::Increment::unit(),
                erp_sdk::money::RoundingMode::Floor,
            )?;
            Ok(complete)
        })
        .collect::<Result<Vec<_>>>()?
        .into_iter()
        .min()
        .ok_or_else(invalid)
}

#[extend(ProductProduct, addon = "stock")]
struct AvailabilityVariant {}

#[methods(ProductProduct, addon = "stock")]
impl AvailabilityVariant {
    /// Live, read-only availability at the warehouse for an optional slot-to-variant selection.
    #[method]
    #[rpc(effect=read)]
    async fn bundle_availability_v1(
        this: &RecordSet<ProductProduct>,
        tx: &mut Transaction,
        warehouse: i64,
        selection: String,
    ) -> Result<String> {
        let choices: BTreeMap<i64, i64> =
            erp_sdk::serde_json::from_str(&selection).map_err(|_| invalid())?;
        let wh = this.env().records("stock.warehouse")?.browse([warehouse])?;
        wh.check_access(tx, Operation::Read).await?;
        let company = wh.related(tx, "company_id").await?.int()?;
        if matches!(this.as_records().cell(tx, "company_id").await?, Cell::Id(id) if id != company)
        {
            return Err(invalid());
        }
        let location = wh.related(tx, "lot_stock_id").await?.int()?;
        let raw: String = this
            .as_records()
            .call(tx, "_bundle_definition_v1", ())
            .await?;
        let def: Json = erp_sdk::serde_json::from_str(&raw).map_err(|_| invalid())?;
        let mut demand = requirements(&def, this.as_records().int()?, choices)?;
        let items = this
            .env()
            .records("product.product")?
            .browse(demand.keys().copied().collect::<Vec<_>>())?;
        for (id, tracked) in items
            .ids()
            .into_iter()
            .zip(items.cells(tx, "is_storable").await?)
        {
            if tracked != Cell::Bool(true) {
                demand.remove(&id);
            }
        }
        if demand.is_empty() {
            return Err(Error::user(
                "This bundle contains only goods without inventory tracking. There is no warehouse quantity to report.",
            ));
        }
        let balances = free(
            this.env(),
            tx,
            company,
            location,
            &demand.keys().copied().collect::<Vec<_>>(),
            false,
        )
        .await?;
        Ok(capacity(&demand, &balances)?.to_string())
    }
}

#[model(name="stock.bundle.availability",description="Bundle Availability",kind="transient",company_access=parent(edge="warehouse_id"))]
struct BundleAvailability {
    #[field(
        many2one,
        comodel = "product.template",
        required = true,
        string = "Product"
    )]
    product_tmpl_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "product.product",
        required = true,
        string = "Bundle"
    )]
    product_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "stock.warehouse",
        required = true,
        string = "Warehouse"
    )]
    warehouse_id: Option<RecId>,
}

#[methods(BundleAvailability, addon = "stock")]
impl BundleAvailability {
    #[method]
    #[rpc(effect=read)]
    async fn action_check(
        this: &RecordSet<BundleAvailability>,
        tx: &mut Transaction,
    ) -> Result<Value> {
        let row = this.as_records();
        row.check_access(tx, Operation::Read).await?;
        let warehouse = row.related(tx, "warehouse_id").await?.int()?;
        let p = row.related(tx, "product_id").await?;
        if p.cell(tx, "product_tmpl_id").await? != row.cell(tx, "product_tmpl_id").await? {
            return Err(invalid());
        }
        let n: String = p
            .call(tx, "bundle_availability_v1", (warehouse, "{}".to_owned()))
            .await?;
        Ok(Value::Json(Arc::new(
            json!({"type":"ir.actions.client","tag":"display_notification","params":{
            "title":"Bundle availability","message":format!("{} complete bundles available with the default contents.",n),"type":"info"}}),
        )))
    }
}

#[extend(ProductTemplate, addon = "stock")]
struct AvailabilityTemplate {}

#[methods(ProductTemplate, addon = "stock")]
impl AvailabilityTemplate {
    #[method]
    #[rpc(effect=read)]
    async fn action_bundle_availability(
        this: &RecordSet<ProductTemplate>,
        tx: &mut Transaction,
    ) -> Result<Value> {
        let row = this.as_records();
        row.check_access(tx, Operation::Read).await?;
        let product = row.related(tx, "product_variant_id").await?.int()?;
        Ok(Value::Json(Arc::new(
            json!({"type":"ir.actions.act_window","res_model":"stock.bundle.availability",
        "name":"Check Bundle Availability","target":"new","views":[[false,"form"]],"context":{"default_product_id":product,"default_product_tmpl_id":row.int()?}}),
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn shared_components_and_substitutes_limit_complete_kits() -> Result<()> {
        let def = json!({"mode":"pick","slots":[
            {"id":1,"default_product_id":10,"qty":"2","options":[{"product_id":10},{"product_id":11}]},
            {"id":2,"default_product_id":10,"qty":"1","options":[{"product_id":10}]}]});
        let on_hand = BTreeMap::from([(10, Decimal::from(5)), (11, Decimal::from(9))]);
        assert_eq!(
            capacity(&requirements(&def, 99, BTreeMap::new())?, &on_hand)?,
            Decimal::ONE
        );
        assert_eq!(
            capacity(
                &requirements(&def, 99, BTreeMap::from([(1, 11)]))?,
                &on_hand
            )?,
            Decimal::from(4)
        );
        assert!(requirements(&def, 99, BTreeMap::from([(2, 11)])).is_err());
        Ok(())
    }
}
