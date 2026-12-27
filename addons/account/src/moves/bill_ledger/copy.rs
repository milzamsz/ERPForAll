// SPDX-License-Identifier: MIT OR Apache-2.0
//! Duplicate the commercial assignment. Posting the new bill builds its own expense items, and the
//! invoice line sync the taxes with a rate of their own.
use crate::moves::AccountMove;
use erp_sdk::ValueMap;
use erp_sdk::prelude::*;

fn generated(command: &Value, own_tax_rate: bool) -> bool {
    matches!(command, Value::List(parts)
        if matches!(parts.as_ref(), [Value::Int(0), Value::Int(0), Value::Map(values)]
            if matches!(values.get("display_type"), Some(Value::Str(kind))
                if matches!(kind.as_ref(), "dimension_expense" | "tax_exchange")
                    || (own_tax_rate && kind.as_ref() == "tax"))))
}

/// `own_tax_rate`: the amounts of the tax items belong to a rate of the original.
fn skip_generated(values: &mut ValueMap, own_tax_rate: bool) {
    if let Some(Value::List(commands)) = values.get_mut("line_ids")
        && commands.iter().any(|c| generated(c, own_tax_rate))
    {
        *commands = commands
            .iter()
            .filter(|c| !generated(c, own_tax_rate))
            .cloned()
            .collect();
    }
}

#[methods(AccountMove, addon = "account")]
impl AccountMove {
    #[method(override)]
    async fn copy_data(
        this: &RecordSet<AccountMove>,
        tx: &mut Transaction,
        defaults: Option<ValueMap>,
        sup: Super,
    ) -> Result<Vec<Option<ValueMap>>> {
        // User-supplied commands go through line create/write unchanged, including its
        // rejection of forged posting fields. Only filter the ORM's deep copy.
        let supplied_lines = defaults
            .as_ref()
            .is_some_and(|v| v.contains_key("line_ids"));
        let mut copies: Vec<Option<ValueMap>> =
            sup.call(tx, this.as_records(), (defaults,)).await?;
        if !supplied_lines {
            let own = this.mapped(tx, AccountMove::OWN_TAX_RATE).await?;
            for (values, own) in copies.iter_mut().zip(own) {
                if let Some(values) = values {
                    skip_generated(values, own);
                }
            }
        }
        Ok(copies)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generated_expenses_are_not_inputs_to_the_duplicated_draft() {
        let command = |kind: &str| {
            let mut row = ValueMap::new();
            row.insert("display_type".into(), Value::str(kind));
            if kind == "product" {
                row.insert("bill_dimension_allocation".into(), Value::Json(Arc::new(
                    erp_sdk::serde_json::json!({"mode":"amount","rows":[{"accounts":[7],"value":"42.00"}]}),
                )));
            }
            Value::list([Value::Int(0), Value::Int(0), Value::Map(Arc::new(row))])
        };
        let kept = ["product", "line_note", "tax", "payment_term"].map(command);
        let mut input = ValueMap::new();
        input.insert(
            "line_ids".into(),
            Value::list(
                kept.iter()
                    .cloned()
                    .chain(["dimension_expense", "dimension_expense", "tax_exchange"].map(command)),
            ),
        );
        skip_generated(&mut input, false);
        assert_eq!(input["line_ids"], Value::list(kept.clone()));
        skip_generated(&mut input, true);
        let [product, note, _tax, term] = kept;
        assert_eq!(input["line_ids"], Value::list([product, note, term]));
    }
}
