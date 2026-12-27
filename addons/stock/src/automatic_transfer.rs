// SPDX-License-Identifier: MIT OR Apache-2.0
//! Transfers that another document creates and completes in one call: a register sale, a production
//! posting, a bundle. Nobody can work on such a transfer before it is done, so an addon that asks
//! for work on a transfer first leaves it out. The mark lives in the transaction and not in the
//! context, because a caller of the server can send a context.

use erp_sdk::prelude::*;

use crate::picking::StockPicking;

#[derive(Default)]
struct Automatic(Option<i64>);

/// Whether `picking` is being completed by the document that has just created it.
pub fn is_automatic(tx: &mut Transaction, picking: i64) -> bool {
    tx.extension::<Automatic>().0 == Some(picking)
}

#[methods(StockPicking, addon = "stock")]
impl StockPicking {
    /// Validate the transfer that the calling document has just created.
    #[method]
    async fn _validate_automatic_transfer(
        this: &RecordSet<StockPicking>,
        tx: &mut Transaction,
    ) -> Result<()> {
        let records = this.as_records();
        let id = records.ensure_one()?.int()?;
        let previous = tx.extension::<Automatic>().0.replace(id);
        let result = records.call::<(), ()>(tx, "button_validate", ()).await;
        tx.extension::<Automatic>().0 = previous;
        result
    }
}
