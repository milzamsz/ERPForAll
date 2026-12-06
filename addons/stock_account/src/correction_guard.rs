// SPDX-License-Identifier: MIT OR Apache-2.0
//! A done line that the valuation already values is not corrected yet: its quantity, lot and
//! locations are the base of its source and allocation rows, which a correction cannot re-point
//! until the old and new allocation sides are written. Refused by name instead of leaving the
//! value journal behind the stock.

use erp_addon_stock::StockMoveLine;
use erp_sdk::prelude::*;

#[extend(StockMoveLine, addon = "stock_account")]
struct ValuedLine {}

#[methods(StockMoveLine, addon = "stock_account")]
impl ValuedLine {
    #[method(override)]
    async fn _check_done_line_correction(
        this: &RecordSet<StockMoveLine>,
        tx: &mut Transaction,
        sup: Super,
    ) -> Result<()> {
        let records = this.as_records();
        let () = sup.call(tx, records, ()).await?;
        let valued = tx
            .query(
                "SELECT 1 FROM stk_value_source_alloc WHERE move_line_id = ANY($1) LIMIT 1",
                &[&records.ids()],
            )
            .await?;
        if valued.is_empty() {
            return Ok(());
        }
        Err(Error::user(
            "A done line that is already valued cannot be corrected yet.",
        ))
    }
}
