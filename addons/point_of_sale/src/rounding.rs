// SPDX-License-Identifier: MIT OR Apache-2.0
//! Cash rounding changes settlement only. Keep the rule with the issued catalog and
//! paid receipt so subsequent edits cannot reprice offline sales, refunds or closings.
use crate::{operations::check_account, wire::*};
use erp_sdk::{
    money::{Increment, RoundingMode},
    prelude::*,
    serde_json::{Value as J, json},
};

pub(crate) async fn rule(cfg: &Records, tx: &mut Transaction) -> Result<Option<J>> {
    let cfg = cfg.sudo(true);
    if cfg.cell(tx, "cash_rounding_id").await?.is_null() {
        return Ok(None);
    }
    let company = cfg.related(tx, "company_id").await?;
    let rule = cfg.related(tx, "cash_rounding_id").await?;
    if company.cell(tx, "account_cash_rounding_enabled").await? != Cell::Bool(true) {
        return Err(invalid(
            "Enable cash rounding in the register company first.",
        ));
    }
    if matches!(rule.cell(tx, "company_id").await?, Cell::Id(id) if id != company.int()?) {
        return Err(invalid(
            "Use a cash rounding rule for the register company.",
        ));
    }
    if rule.cell(tx, "strategy").await? != Cell::Str("add_invoice_line".into()) {
        return Err(invalid(
            "Choose a separate rounding line. POS cannot modify taxes for cash payments.",
        ));
    }
    let currency = company.related(tx, "currency_id").await?;
    let grid = Increment::new(amount(currency.cell(tx, "rounding").await?)?)?;
    let step = amount(rule.cell(tx, "rounding").await?)?.normalize();
    if step <= Decimal::ZERO
        || step > Decimal::from(1_000_000_000_000i64)
        || step.scale() > 12
        || grid.quantize(step, RoundingMode::HalfAwayFromZero)? != step
    {
        return Err(invalid(
            "Use a multiple of the currency increment within the supported POS tender range.",
        ));
    }
    let method = text(rule.cell(tx, "rounding_method").await?)?;
    let mut snapshot = json!({"step":step.to_string(),"method":method});
    for (field, kind) in [
        ("profit_account_id", "income"),
        ("loss_account_id", "expense"),
    ] {
        let account = rule.related(tx, field).await?;
        if account.is_empty()
            || account.cell(tx, "active").await? != Cell::Bool(true)
            || !text(account.cell(tx, "account_type").await?)?.starts_with(kind)
        {
            return Err(invalid(
                "Set active income and expense accounts on the cash rounding rule.",
            ));
        }
        check_account(&account, tx, company.int()?).await?;
        snapshot[field] = json!(account.int()?);
    }
    Ok(Some(snapshot))
}

pub(crate) fn public_rule(rule: &J) -> J {
    json!({"step":rule["step"],"method":rule["method"]})
}

fn rounded(rule: &J, total: Decimal) -> Result<Decimal> {
    let mode = match rule["method"].as_str() {
        Some("HALF-UP") => RoundingMode::HalfAwayFromZero,
        Some("UP") => RoundingMode::AwayFromZero,
        Some("DOWN") => RoundingMode::TowardZero,
        _ => return Err(invalid("Unknown cash rounding method.")),
    };
    Ok(Increment::new(decimal(&rule["step"])?)?.quantize(total, mode)?)
}

/// Round cumulative returns so that the last one reverses the remaining paid amount.
pub(crate) fn adjustment(
    rule: &J,
    total: Decimal,
    previously_returned: Option<Decimal>,
) -> Result<Decimal> {
    let due = match previously_returned {
        Some(prior) => rounded(rule, add(prior, total)?)? - rounded(rule, prior)?,
        None => rounded(rule, total)?,
    };
    // Earlier partial refunds may already have returned all cash for the sale.
    if previously_returned.is_none() && total > Decimal::ZERO && due <= Decimal::ZERO {
        return Err(invalid(
            "The rounded cash amount is zero. Combine items or choose a different tender.",
        ));
    }
    Ok(due - total)
}

pub(crate) fn payable(q: &J) -> Result<Decimal> {
    let total = decimal(&q["total"])?;
    match q.get("cash_rounding") {
        Some(n) => add(total, decimal(n)?),
        None => Ok(total),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cash_steps_round_once_across_partial_returns() -> Result<()> {
        for (method, expected) in [("HALF-UP", 300), ("UP", 300), ("DOWN", 200)] {
            let rule = json!({"step":"100","method":method});
            let part = Decimal::from(125);
            let total = part + part;
            let first = adjustment(&rule, part, Some(Decimal::ZERO))?;
            let last = adjustment(&rule, part, Some(part))?;
            assert_eq!(total + first + last, Decimal::from(expected));
            assert_eq!(first + last, adjustment(&rule, total, None)?);
        }
        assert!(adjustment(&json!({"step":"100","method":"DOWN"}), Decimal::ONE, None).is_err());
        Ok(())
    }
}
