// SPDX-License-Identifier: MIT OR Apache-2.0
use super::{Invoice, Line, TaxGroups, direction_sign};
use erp_sdk::prelude::*;
use erp_sdk::serde_json::Value as Json;
use std::collections::BTreeMap;

fn differs() -> Error {
    Error::validation(
        "The computed tax and original tax item must match in identity, tax distribution, currency, signed amount and analytic allocation.",
    )
}

/// Substitute only the issued posting account. Every computed group must still map
/// bijectively to an original tax item. An ambiguous split cannot be reconstructed.
pub(super) fn verify_original_keys<'a>(
    invoice: &Invoice,
    proof: &Json,
    lines: &[&Line],
    taxes: &BTreeMap<i64, i64>,
    computed: &mut TaxGroups<'a>,
) -> Result<()> {
    let mut original = BTreeMap::new();
    let tax_lines: BTreeMap<_, _> = lines
        .iter()
        .filter(|l| l.kind.as_ref() == "tax")
        .map(|l| (l.id, *l))
        .collect();
    let evidence = proof["items"].as_array().ok_or_else(differs)?;
    if evidence.len() != tax_lines.len()
        || proof["company_id"].as_i64() != Some(invoice.company)
        || proof["currency_id"].as_i64() != Some(invoice.currency)
        || proof["move_type"].as_str() != Some(invoice.move_type.as_ref())
    {
        return Err(differs());
    }
    for fact in evidence {
        let id = fact["line_id"].as_i64().ok_or_else(differs)?;
        let line = tax_lines.get(&id).ok_or_else(differs)?;
        let rep = line.repartition.ok_or_else(differs)?;
        let account = line.account.ok_or_else(differs)?;
        let signed = |key: &str| {
            fact[key]
                .as_str()
                .and_then(|s| Decimal::from_str_exact(s).ok())
        };
        if taxes.get(&rep).copied() != fact["tax_id"].as_i64()
            || Some(rep) != fact["repartition_id"].as_i64()
            || Some(account) != fact["account_id"].as_i64()
            || line.currency != Some(invoice.currency)
            || line.currency != fact["currency_id"].as_i64()
            || signed("balance") != Some(line.balance)
            || signed("amount_currency") != Some(line.amount_currency)
            || line.analytic != fact["analytic"].as_i64()
            || line.distribution.as_deref().unwrap_or(&Json::Null) != &fact["distribution"]
        {
            return Err(differs());
        }
        let siblings = original
            .entry((rep, line.allocation()?))
            .or_insert_with(BTreeMap::new);
        if siblings
            .insert(account, (line.amount_currency, line.asset))
            .is_some()
        {
            return Err(differs());
        }
    }
    let mut generated = BTreeMap::new();
    for ((rep, account, allocation, _, _), group) in std::mem::take(computed) {
        if !group.0.is_zero() {
            generated
                .entry((rep, allocation))
                .or_insert_with(Vec::new)
                .push((account, group));
        }
    }
    for ((rep, allocation), groups) in generated {
        let mut archived = original
            .remove(&(rep, allocation.clone()))
            .ok_or_else(differs)?;
        if archived.len() != groups.len() {
            return Err(differs());
        }
        let single = (groups.len() == 1)
            .then(|| archived.first_key_value().map(|(&id, _)| id))
            .flatten();
        for (current, group) in groups {
            let account = single.unwrap_or(current);
            let (amount, asset) = archived.remove(&account).ok_or_else(differs)?;
            if amount != direction_sign(&invoice.move_type) * group.0 {
                return Err(differs());
            }
            computed.insert((rep, account, allocation.clone(), asset, None), group);
        }
    }
    if !original.is_empty() {
        return Err(differs());
    }
    Ok(())
}
