// SPDX-License-Identifier: MIT OR Apache-2.0
//! Native integrations identify manufacturing sources before the stock posting is committed.
use erp_sdk::prelude::*;
erp_sdk::model_ref!(Move = "stock.move");
erp_sdk::model_ref!(Distribution = "stock.cost.distribution");

#[extend(Move, addon = "valuation")]
struct ProductionCost {}
#[methods(Move, addon = "valuation")]
impl ProductionCost {
    #[method]
    async fn _production_output_value(
        _this: &RecordSet<Move>,
        _tx: &mut Transaction,
        _book: i64,
        _wip: i64,
        _quantity: Decimal,
        _increment: Decimal,
    ) -> Result<Option<Decimal>> {
        Ok(None)
    }
}

#[extend(Distribution, addon = "valuation")]
struct ProductionSource {}
#[methods(Distribution, addon = "valuation")]
impl ProductionSource {
    #[method]
    async fn _production_uses_order_settlement(
        _this: &RecordSet<Distribution>,
        _tx: &mut Transaction,
    ) -> Result<bool> {
        Ok(false)
    }
    #[method]
    async fn _production_settlement_amount(
        _this: &RecordSet<Distribution>,
        _tx: &mut Transaction,
        _increment: Decimal,
    ) -> Result<Option<Decimal>> {
        Ok(None)
    }
    /// The part of a correction of this receipt that would leave again through these issues.
    #[method]
    async fn _production_returned_cost(
        this: &RecordSet<Distribution>,
        tx: &mut Transaction,
        issues: Vec<i64>,
        amount: Decimal,
        increment: Decimal,
    ) -> Result<Decimal> {
        let receipt = this.ensure_one()?.as_records().int()?;
        crate::adjustment::attribution::returned(tx, receipt, &issues, amount, increment).await
    }
    #[method]
    async fn _production_conversion_source(
        this: &RecordSet<Distribution>,
        tx: &mut Transaction,
    ) -> Result<bool> {
        let found=tx.query("SELECT 1 FROM stock_cost_distribution d JOIN stock_move m ON m.id=d.move_id JOIN stock_bundle_order b ON b.picking_id=m.picking_id AND b.company_id=d.company_id WHERE d.id=$1 AND b.state='done' AND d.event='production_receipt'",&[&this.ensure_one()?.as_records().int()?]).await?;
        Ok(!found.is_empty())
    }
}
