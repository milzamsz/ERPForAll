// SPDX-License-Identifier: MIT OR Apache-2.0
//! Present the current financial carrying cost through the catalog cost hook.
use erp_sdk::prelude::*;
use std::collections::BTreeMap;

erp_sdk::model_ref!(Variant = "product.product");
#[extend(Variant, addon = "valuation")]
struct ProductCost {
    #[field(
        float,
        digits = "Product Price",
        compute = "_compute_inventory_cost",
        string = "Cost"
    )]
    inventory_cost: Decimal,
}

#[methods(Variant, addon = "valuation")]
impl ProductCost {
    /// Only the unit cost is a product attribute. Keep quantities, layer details and ledger
    /// values private. A warehouse-scoped book contributes a quantity-weighted company cost.
    #[method(override)]
    async fn _get_standard_price(
        this: &RecordSet<Variant>,
        tx: &mut Transaction,
        sup: Super,
    ) -> Result<Vec<Decimal>> {
        let mut costs: Vec<Decimal> = sup.call(tx, this.as_records(), ()).await?;
        if costs.len() != this.len() {
            return Err(Error::invariant("Expected one cost per product."));
        }
        let Some(company) = this.env().company_id()? else {
            return Ok(costs);
        };
        if this.is_empty() {
            return Ok(costs);
        }
        this.as_records()
            .check_access(tx, erp_sdk::Operation::Read)
            .await?;
        let ids = this.as_records().ids();
        let rows = tx
            .query(
                "SELECT p.product_id, SUM(GREATEST(p.value,0)), SUM(p.quantity)
             FROM stock_cost_pool p
             JOIN stock_posting_book b ON b.id=p.book_id AND b.company_id=p.company_id
             JOIN res_company c ON c.id=b.company_id
             WHERE p.company_id=$1 AND p.product_id=ANY($2) AND p.quantity>0
               AND b.published AND b.purpose='primary'
               AND (CURRENT_TIMESTAMP AT TIME ZONE COALESCE(NULLIF(c.tz,''),'UTC'))::date
                   <@ daterange(b.effective_from,b.effective_to,'[]')
             GROUP BY p.book_id,p.product_id",
                &[&company, &ids],
            )
            .await?;
        let mut valued = BTreeMap::new();
        for row in rows {
            let product: i64 = row.try_get(0).map_err(decode)?;
            let value: Decimal = row.try_get(1).map_err(decode)?;
            let qty: Decimal = row.try_get(2).map_err(decode)?;
            let unit = value.checked_div(qty).ok_or_else(|| {
                Error::validation("Inventory unit cost exceeds decimal precision.")
            })?;
            if valued.insert(product, unit).is_some() {
                return Err(Error::validation(
                    "Multiple primary inventory books cover this date.",
                ));
            }
        }
        for (id, cost) in ids.into_iter().zip(&mut costs) {
            if let Some(unit) = valued.get(&id) {
                *cost = *unit;
            }
        }
        Ok(costs)
    }

    #[compute(depends = ["standard_price"], depends_context = ["company"])]
    async fn _compute_inventory_cost(
        this: &RecordSet<Variant>,
        tx: &mut Transaction,
        out: &mut Assign<'_, Variant>,
    ) -> Result<()> {
        let costs: Vec<Decimal> = this
            .as_records()
            .call(tx, "_get_standard_price", ())
            .await?;
        for (index, cost) in costs.into_iter().enumerate() {
            out.set(index, ProductCost::INVENTORY_COST, cost)?;
        }
        Ok(())
    }
}

fn decode(e: impl std::fmt::Display) -> Error {
    Error::db(format!("Could not read product inventory cost: {e}"))
}
