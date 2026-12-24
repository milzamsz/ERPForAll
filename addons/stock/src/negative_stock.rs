// SPDX-License-Identifier: MIT OR Apache-2.0
//! Review the actual physical result inside the validation savepoint. No preview writes
//! survive a warning. Continuing repeats validation, including the quant locks and hard limits.
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt;

use erp_sdk::prelude::*;

use crate::{QuantBalance, QuantChange, StockPicking};

#[derive(Default)]
pub(super) struct Interactive(pub Option<i64>);

#[derive(Default)]
struct Accepted(Option<(i64, Arc<str>)>);

#[derive(Debug)]
pub(super) struct Warning(pub String);

impl fmt::Display for Warning {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for Warning {}

async fn names(
    tx: &mut Transaction,
    env: &Env,
    model: &str,
    field: &str,
    ids: BTreeSet<i64>,
) -> Result<BTreeMap<i64, String>> {
    let rows = env.records(model)?.browse(ids)?;
    let mut labels = BTreeMap::new();
    for (id, value) in rows.ids().into_iter().zip(rows.values(tx, field).await?) {
        let label = match value {
            Value::Str(name) => format!("{name} (#{id})"),
            _ => format!("#{id}"),
        };
        labels.insert(id, label);
    }
    Ok(labels)
}

pub(super) async fn check(
    records: &Records,
    tx: &mut Transaction,
    changes: &[QuantChange],
    balances: &[QuantBalance],
) -> Result<()> {
    let Some(id) = tx.extension::<Interactive>().0 else {
        return Ok(());
    };
    if records.ids() != [id] {
        return Ok(());
    }
    let takes: HashMap<_, _> = changes
        .iter()
        .filter(|c| c.quantity < Decimal::ZERO)
        .map(|c| (c.key, c.quantity))
        .collect();
    // The quant engine returns physical balances only, never the vendor side of a receipt.
    // Each change is already netted across lines, by company, location, lot, package and owner.
    let deficits: Vec<_> = balances
        .iter()
        .filter(|b| b.quantity < Decimal::ZERO && takes.contains_key(&b.key))
        .collect();
    if deficits.is_empty() {
        return Ok(());
    }
    let env = records.env();
    env.records("stock.quant")?
        .browse(deficits.iter().filter_map(|b| b.id))?
        .check_access(tx, erp_sdk::Operation::Read)
        .await?;
    let products = names(
        tx,
        env,
        "product.product",
        "display_name",
        deficits.iter().map(|b| b.key.product_id).collect(),
    )
    .await?;
    let locations = names(
        tx,
        env,
        "stock.location",
        "complete_name",
        deficits.iter().map(|b| b.key.location_id).collect(),
    )
    .await?;
    let lots = names(
        tx,
        env,
        "stock.lot",
        "name",
        deficits.iter().filter_map(|b| b.key.lot_id).collect(),
    )
    .await?;
    let mut lines = Vec::new();
    for balance in deficits {
        let key = balance.key;
        let delta = takes
            .get(&key)
            .ok_or_else(|| Error::invariant("Missing stock change."))?;
        let before = balance.quantity - *delta;
        let product = products
            .get(&key.product_id)
            .ok_or_else(|| Error::invariant("Missing product."))?;
        let location = locations
            .get(&key.location_id)
            .ok_or_else(|| Error::invariant("Missing location."))?;
        let mut item = format!("{product} at {location}");
        if let Some(id) = key.lot_id {
            let name = lots
                .get(&id)
                .ok_or_else(|| Error::invariant("Missing lot."))?;
            item.push_str(&format!(" · Lot {name}"));
        }
        if let Some(id) = key.package_id {
            item.push_str(&format!(" · Package #{id}"));
        }
        if let Some(id) = key.owner_id {
            item.push_str(&format!(" · Owner #{id}"));
        }
        lines.push(format!(
            "{item} · On hand {} · After {}",
            before.normalize(),
            balance.quantity.normalize()
        ));
    }
    lines.sort();
    let text = lines.join("\n");
    if tx
        .extension::<Accepted>()
        .0
        .as_ref()
        .is_some_and(|(picking, previous)| id == *picking && previous.as_ref() == text)
    {
        return Ok(());
    }
    Err(Error::user("Review negative stock before validating.").with_source(Warning(text)))
}

#[methods(StockPicking, addon = "stock")]
impl StockPicking {
    #[compute(depends_context = ["default_negative_stock_warning", "default_negative_stock_choice"])]
    async fn _compute_negative_stock_warning(
        this: &RecordSet<StockPicking>,
        _tx: &mut Transaction,
        out: &mut Assign<'_, StockPicking>,
    ) -> Result<()> {
        let message = match this.env().context().get("default_negative_stock_warning") {
            Some(Value::Str(text)) => Some(text.clone()),
            _ => None,
        };
        let choice = match this.env().context().get("default_negative_stock_choice") {
            Some(Value::Int(1)) => 1,
            Some(Value::Int(2)) => 2,
            _ => 0,
        };
        for index in 0..this.len() {
            out.set(index, StockPicking::NEGATIVE_STOCK_WARNING, message.clone())?;
            out.set(index, StockPicking::NEGATIVE_STOCK_CHOICE, choice)?;
        }
        Ok(())
    }

    /// Repeat the original action and all installed overrides. A change in any affected
    /// quantity, product or location requires a fresh decision. Context never supplies stock.
    #[method]
    #[rpc(effect = write)]
    async fn action_continue_negative_stock(
        this: &RecordSet<StockPicking>,
        tx: &mut Transaction,
    ) -> Result<Value> {
        let records = this.as_records();
        let id = records.ensure_one()?.int()?;
        let context = this.env().context();
        let Some(Value::Str(text)) = context.get("default_negative_stock_warning") else {
            return Err(Error::user(
                "Reopen the transfer to review its current stock.",
            ));
        };
        let method = match context.get("default_negative_stock_choice") {
            Some(Value::Int(1)) => "action_keep_backorder",
            Some(Value::Int(2)) => "action_close_remainder",
            Some(Value::Int(0)) => "action_validate_transfer",
            _ => {
                return Err(Error::user(
                    "Reopen the transfer to review its current stock.",
                ));
            }
        };
        let previous = tx.extension::<Accepted>().0.replace((id, text.clone()));
        let result = records.call::<(), Value>(tx, method, ()).await;
        tx.extension::<Accepted>().0 = previous;
        result
    }
}
