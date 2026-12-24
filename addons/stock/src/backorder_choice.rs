// SPDX-License-Identifier: MIT OR Apache-2.0
//! Interactive backorder choices are scoped to one real transfer and one validation call.

use std::error::Error as _;

use erp_sdk::ValueMap;
use erp_sdk::prelude::*;

use crate::error::StockError;
use crate::picking::StockPicking;

#[derive(Default)]
pub(super) struct BackorderDecision(pub Option<(i64, bool)>);

fn needs_decision(error: &Error) -> bool {
    matches!(
        error
            .source()
            .and_then(|cause| cause.downcast_ref::<StockError>()),
        Some(StockError::BackorderNotAvailable { .. })
    )
}

async fn submit(records: &Records, tx: &mut Transaction, keep: Option<bool>) -> Result<Value> {
    use crate::negative_stock::{Interactive, Warning};

    let id = records.ensure_one()?.int()?;
    let previous = std::mem::replace(
        &mut tx.extension::<BackorderDecision>().0,
        keep.map(|choice| (id, choice)),
    );
    let interactive = tx.extension::<Interactive>().0.replace(id);
    // Roll back the entire dispatch on a decision, including writes by installed addons.
    let validated = tx
        .savepoint(async |tx| records.call::<(), ()>(tx, "button_validate", ()).await)
        .await;
    tx.extension::<Interactive>().0 = interactive;
    tx.extension::<BackorderDecision>().0 = previous;
    let mut context = ValueMap::new();
    let (form, title) = match validated {
        Ok(()) if keep.is_none() => return Ok(Value::False),
        Ok(()) => {
            return Ok(Value::Map(
                ValueMap::from([("type".into(), Value::str("ir.actions.act_window_close"))]).into(),
            ));
        }
        Err(error) if keep.is_none() && needs_decision(&error) => {
            ("view_picking_backorder_choice", "Remaining demand")
        }
        Err(error) => {
            let Some(warning) = error
                .source()
                .and_then(|cause| cause.downcast_ref::<Warning>())
            else {
                return Err(error);
            };
            let choice = match keep {
                None => 0,
                Some(true) => 1,
                Some(false) => 2,
            };
            context.insert(
                "default_negative_stock_warning".into(),
                Value::str(warning.0.as_str()),
            );
            context.insert("default_negative_stock_choice".into(), Value::Int(choice));
            ("view_picking_negative_stock", "Negative stock")
        }
    };
    let rows = tx.query(
        "SELECT res_id::bigint FROM ir_model_data WHERE model='ir.ui.view' AND module='stock' AND name=$1",
        &[&form],
    ).await?;
    let [row] = rows.as_slice() else {
        return Err(Error::invariant(format!(
            "The transfer decision form {form} is missing."
        )));
    };
    let view = row
        .try_get::<_, i64>(0)
        .map_err(|e| Error::db("Cannot read the transfer decision form.").with_source(e))?;
    Ok(Value::Map(
        ValueMap::from([
            ("type".into(), Value::str("ir.actions.act_window")),
            ("name".into(), Value::str(title)),
            ("res_model".into(), Value::str("stock.picking")),
            ("res_id".into(), Value::Int(id)),
            (
                "views".into(),
                Value::list([Value::list([Value::Int(view), Value::str("form")])]),
            ),
            ("context".into(), Value::Map(context.into())),
            ("target".into(), Value::str("new")),
        ])
        .into(),
    ))
}

#[methods(StockPicking, addon = "stock")]
impl StockPicking {
    /// Validate normally or open the required decision for this transfer.
    #[method]
    #[rpc(effect=write)]
    pub async fn action_validate_transfer(
        this: &RecordSet<StockPicking>,
        tx: &mut Transaction,
    ) -> Result<Value> {
        submit(this.as_records(), tx, None).await
    }

    /// Validate an incomplete Ask transfer and carry its remaining demand forward.
    #[method]
    #[rpc(effect=write)]
    pub async fn action_keep_backorder(
        this: &RecordSet<StockPicking>,
        tx: &mut Transaction,
    ) -> Result<Value> {
        submit(this.as_records(), tx, Some(true)).await
    }

    /// Validate an incomplete Ask transfer and close its remaining demand.
    #[method]
    #[rpc(effect=write)]
    pub async fn action_close_remainder(
        this: &RecordSet<StockPicking>,
        tx: &mut Transaction,
    ) -> Result<Value> {
        submit(this.as_records(), tx, Some(false)).await
    }
}
