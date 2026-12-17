// SPDX-License-Identifier: MIT OR Apache-2.0
//! Navigate back to immutable stock evidence from the posted journal or vendor bill.
mod movements;

use erp_addon_account::smart_buttons::{domain_window, leaf};
use erp_sdk::{Operation, prelude::*, serde_json::json};
use std::collections::BTreeMap;
erp_sdk::model_ref!(Voucher = "account.move");

#[extend(Voucher, addon = "valuation")]
struct StockEvidence {
    #[field(
        integer,
        compute = "_stock_evidence_counts",
        string = "Inventory costs"
    )]
    stock_distribution_count: i32,
    #[field(
        integer,
        compute = "_stock_evidence_counts",
        string = "Receipt matching"
    )]
    inventory_matching_count: i32,
    #[field(integer, compute = "_stock_evidence_counts", string = "NRV allowance")]
    stock_allowance_count: i32,
}
async fn counts(
    env: &Env,
    tx: &mut Transaction,
    model: &str,
    key: &str,
    ids: &[i64],
) -> Result<BTreeMap<i64, i32>> {
    let domain = Domain::from_json(&json!([[key, "in", ids]]))?;
    let rows = env
        .records(model)?
        ._read_group(
            tx,
            ReadGroup::new(domain)
                .groupby([key])
                .aggregates(["id:count"]),
        )
        .await?;
    let mut result = BTreeMap::new();
    for row in rows.rows() {
        let Some(id) = row.first().and_then(GroupValue::record_id) else {
            continue;
        };
        let Some(GroupValue::Int(n)) = row.get(1) else {
            return Err(Error::invariant("Missing stock evidence count."));
        };
        result.insert(
            id.get(),
            i32::try_from(*n).map_err(|_| Error::validation("Stock evidence count overflow."))?,
        );
    }
    Ok(result)
}
async fn open(
    this: &RecordSet<Voucher>,
    tx: &mut Transaction,
    model: &str,
    key: &str,
    title: &str,
) -> Result<Value> {
    let record = this.as_records();
    record.check_access(tx, Operation::Read).await?;
    if !tx
        .has_group(this.env(), "account.group_account_readonly")
        .await?
    {
        return Err(Error::access(
            "Accounting access is required for financial stock evidence.",
        ));
    }
    Ok(evidence_list(title, model, key, record.int()?))
}

fn evidence_list(title: &str, model: &str, key: &str, voucher: i64) -> Value {
    domain_window(
        title,
        model,
        vec![],
        vec![leaf(key, "=", Value::Int(voucher))],
    )
}
#[methods(Voucher, addon = "valuation")]
impl StockEvidence {
    #[compute(depends=["state"],depends_context=["allowed_company_ids","uid"])]
    async fn _stock_evidence_counts(
        this: &RecordSet<Voucher>,
        tx: &mut Transaction,
        out: &mut Assign<'_, Voucher>,
    ) -> Result<()> {
        let ids = this.as_records().ids();
        let visible = !ids.is_empty()
            && tx
                .has_group(this.env(), "account.group_account_readonly")
                .await?;
        for (model, key, field) in [
            (
                "stock.cost.distribution",
                "account_move_id",
                Self::STOCK_DISTRIBUTION_COUNT,
            ),
            (
                "stock.cost.bill.clearing",
                "bill_id",
                Self::INVENTORY_MATCHING_COUNT,
            ),
            (
                "stock.cost.allowance",
                "account_move_id",
                Self::STOCK_ALLOWANCE_COUNT,
            ),
        ] {
            let map = if visible {
                counts(this.env(), tx, model, key, &ids).await?
            } else {
                BTreeMap::new()
            };
            // ids() skips new rows without an origin. Assignment indices never skip a row.
            for (i, id) in this.as_records().rec_ids().iter().enumerate() {
                let count = id
                    .as_real()
                    .or(id.origin())
                    .and_then(|key| map.get(&key.get()));
                out.set(i, field, count.copied().unwrap_or_default())?;
            }
        }
        Ok(())
    }
    #[method]
    #[rpc(effect=read)]
    async fn action_stock_distributions(
        this: &RecordSet<Voucher>,
        tx: &mut Transaction,
    ) -> Result<Value> {
        open(
            this,
            tx,
            "stock.cost.distribution",
            "account_move_id",
            "Inventory cost distributions",
        )
        .await
    }
    #[method]
    #[rpc(effect=read)]
    async fn action_inventory_bill_matching(
        this: &RecordSet<Voucher>,
        tx: &mut Transaction,
    ) -> Result<Value> {
        open(
            this,
            tx,
            "stock.cost.bill.clearing",
            "bill_id",
            "Inventory bill clearing",
        )
        .await
    }
    #[method]
    #[rpc(effect=read)]
    async fn action_stock_allowance(
        this: &RecordSet<Voucher>,
        tx: &mut Transaction,
    ) -> Result<Value> {
        open(
            this,
            tx,
            "stock.cost.allowance",
            "account_move_id",
            "Inventory NRV allowance",
        )
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn receipt_matching_opens_the_current_list_filtered_to_the_bill() {
        let action = evidence_list(
            "Inventory bill clearing",
            "stock.cost.bill.clearing",
            "bill_id",
            47,
        );
        let Value::Map(action) = action else {
            panic!("expected a window action")
        };
        assert_eq!(action.get("target"), Some(&Value::str("current")));
        assert_eq!(
            action.get("res_model"),
            Some(&Value::str("stock.cost.bill.clearing"))
        );
        assert_eq!(
            action.get("domain"),
            Some(&Value::list([leaf("bill_id", "=", Value::Int(47))]))
        );
        assert_eq!(
            action.get("views"),
            Some(&Value::list([
                Value::list([Value::False, Value::str("list")]),
                Value::list([Value::False, Value::str("form")]),
            ]))
        );
    }
}
