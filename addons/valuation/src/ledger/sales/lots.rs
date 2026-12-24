// SPDX-License-Identifier: MIT OR Apache-2.0
//! Only identifiers, quantities and expiry dates may leave the costing ledger for printing.
use super::*;
use erp_addon_account::moves::AccountMoveLine;
use erp_sdk::Operation;

#[extend(AccountMoveLine, addon = "valuation")]
struct DeliveryLots {}

#[methods(AccountMoveLine, addon = "valuation")]
impl DeliveryLots {
    #[method]
    async fn _delivery_lot_summary(
        this: &RecordSet<AccountMoveLine>,
        tx: &mut Transaction,
    ) -> Result<erp_sdk::ValueMap> {
        let mut summaries = BTreeMap::<i64, Vec<String>>::new();
        if !installed(this.env()) {
            return Ok(Default::default());
        }
        let records = this.as_records();
        records.check_access(tx, Operation::Read).await?;
        let mut choices = BTreeMap::new();
        let mut remaining = BTreeMap::<i64, Decimal>::new();
        for row in tx
            .query(include_str!("lots.sql"), &[&records.ids()])
            .await?
        {
            let line: i64 = row.try_get(0).map_err(decode)?;
            let name: &str = row.try_get(1).map_err(decode)?;
            let expiry: Option<&str> = row.try_get(2).map_err(decode)?;
            let movement: Option<i64> = row.try_get(3).map_err(decode)?;
            let mut qty: Decimal = row.try_get(4).map_err(decode)?;
            let draft_qty: Option<Decimal> = row.try_get(5).map_err(decode)?;
            if let Some(total) = draft_qty {
                if let std::collections::btree_map::Entry::Vacant(slot) = choices.entry(line) {
                    let text = row.try_get::<_, Option<&str>>(6).map_err(decode)?;
                    let selection = match documents::Choices::parse(text.unwrap_or_default(), total)
                    {
                        Ok(value) => value,
                        Err(error) => {
                            // A saved draft must stay readable so its selection can be corrected.
                            // Posting independently validates the full selection.
                            summaries.insert(line, vec![error.message().to_owned()]);
                            remaining.insert(line, Decimal::ZERO);
                            None
                        }
                    };
                    slot.insert(selection);
                }
                let left = remaining.entry(line).or_insert(total);
                qty = qty.min(*left);
                if let Some(Some(selection)) = choices.get_mut(&line) {
                    if movement.is_none() {
                        continue;
                    }
                    qty = selection.take(Some(name), qty)?;
                }
                if qty <= Decimal::ZERO {
                    continue;
                }
                *left = left.checked_sub(qty).ok_or_else(arithmetic)?;
            }
            let origin = match movement {
                Some(id) => format!("delivery #{id}"),
                None => "reserved".to_owned(),
            };
            let expires = expiry
                .map(|day| format!(", expires {day}"))
                .unwrap_or_default();
            summaries
                .entry(line)
                .or_default()
                .push(format!("{name} × {} ({origin}{expires})", qty.normalize()));
        }
        Ok(summaries
            .into_iter()
            .map(|(id, parts)| (id.to_string(), Value::Str(parts.join("; ").into())))
            .collect())
    }
}
