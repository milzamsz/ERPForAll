// SPDX-License-Identifier: MIT OR Apache-2.0
use erp_sdk::money::{Increment, RoundingMode};
use erp_sdk::prelude::*;
use erp_sdk::serde_json::Value as J;
use std::collections::BTreeSet;

pub(crate) fn invalid(msg: impl Into<String>) -> Error {
    Error::validation(msg.into())
}
pub(crate) fn json(payload: &str) -> Result<J> {
    if payload.len() > 256 * 1024 {
        return Err(invalid("The POS request exceeds 256 KiB."));
    }
    erp_sdk::serde_json::from_str(payload).map_err(|e| invalid(format!("Invalid POS JSON: {e}")))
}
pub(crate) fn object(j: &J, allowed: &[&str]) -> Result<()> {
    let o = j
        .as_object()
        .ok_or_else(|| invalid("Expected a POS object."))?;
    if let Some(key) = o.keys().find(|k| !allowed.contains(&k.as_str())) {
        return Err(invalid(format!("Unknown POS field {key}.")));
    }
    Ok(())
}
pub(crate) fn key(j: &J) -> Result<&str> {
    j.as_str().filter(|s|!s.is_empty() && s.len()<=96 && s.bytes().all(|b|b.is_ascii_alphanumeric()||b"-_.".contains(&b))).ok_or_else(||invalid("Use a stable request or line key of 1–96 letters, digits, dots, underscores or hyphens."))
}
pub(crate) fn id(j: &J) -> Result<i64> {
    j.as_i64()
        .filter(|v| *v > 0)
        .ok_or_else(|| invalid("Expected a positive record ID."))
}
pub(crate) fn optional_id(j: &J) -> Result<Option<i64>> {
    if j.is_null() {
        Ok(None)
    } else {
        id(j).map(Some)
    }
}
pub(crate) fn decimal(j: &J) -> Result<Decimal> {
    j.as_str()
        .and_then(|s| Decimal::from_str_exact(s).ok())
        .ok_or_else(|| invalid("Use a decimal string for POS quantities and amounts."))
}
pub(crate) fn positive(j: &J) -> Result<Decimal> {
    let n = decimal(j)?;
    if n <= Decimal::ZERO || n > Decimal::from(1_000_000_000_000i64) || n.scale() > 12 {
        return Err(invalid(
            "Amount or quantity is outside the supported range.",
        ));
    }
    Ok(n)
}
pub(crate) fn array(j: &J, max: usize) -> Result<&[J]> {
    j.as_array()
        .filter(|v| v.len() <= max)
        .map(Vec::as_slice)
        .ok_or_else(|| invalid(format!("Expected at most {max} rows.")))
}
pub(crate) fn validate_tenders(rows: &J) -> Result<()> {
    let mut used = BTreeSet::new();
    for p in array(rows, 16)? {
        object(p, &["method_id", "amount", "voucher_id", "reservation"])?;
        id(&p["method_id"])?;
        positive(&p["amount"])?;
        if let Some(v) = optional_id(&p["voucher_id"])?
            && !used.insert(v)
        {
            return Err(invalid(
                "Consolidate each voucher into one tender per receipt.",
            ));
        }
        if let Some(reference) = p.get("reservation")
            && reference.as_str().is_none_or(str::is_empty)
        {
            return Err(invalid(
                "Provide the reference used to reserve the voucher.",
            ));
        }
    }
    Ok(())
}
pub(crate) async fn cash_amount(
    tx: &mut Transaction,
    currency: &Records,
    value: &str,
) -> Result<Decimal> {
    let n = Decimal::from_str_exact(value).map_err(|_| invalid("Enter a decimal cash amount."))?;
    let inc = Increment::new(amount(currency.cell(tx, "rounding").await?)?)?;
    if n.abs() > Decimal::from(1_000_000_000_000_000i64)
        || inc.quantize(n, RoundingMode::HalfAwayFromZero)? != n
    {
        return Err(invalid(
            "Use a cash amount within the supported range and rounded to the currency increment.",
        ));
    }
    Ok(n)
}
pub(crate) fn add(a: Decimal, b: Decimal) -> Result<Decimal> {
    a.checked_add(b)
        .ok_or_else(|| invalid("POS total exceeds the supported range."))
}
pub(crate) fn text(c: Cell) -> Result<String> {
    match c {
        Cell::Str(v) => Ok(v.to_string()),
        _ => Err(invalid(
            "A required POS reference or text value is missing.",
        )),
    }
}
pub(crate) fn relation(c: Cell) -> Result<i64> {
    match c {
        Cell::Id(v) => Ok(v),
        _ => Err(invalid(
            "Configure the required POS relation before continuing.",
        )),
    }
}
pub(crate) fn amount(c: Cell) -> Result<Decimal> {
    match c {
        Cell::Decimal(v) => Ok(v),
        _ => Err(invalid("A stored POS amount is missing.")),
    }
}
pub(crate) fn portion(
    value: Decimal,
    total: Decimal,
    prior: Decimal,
    qty: Decimal,
    inc: &Increment,
) -> Result<Decimal> {
    let end = add(prior, qty)?;
    if qty <= Decimal::ZERO || prior < Decimal::ZERO || end > total {
        return Err(invalid("Returned quantity exceeds the remaining quantity."));
    }
    let share = |n| -> Result<Decimal> {
        if n == total {
            return Ok(value);
        }
        let part = value
            .checked_mul(n)
            .and_then(|x| x.checked_div(total))
            .ok_or_else(|| invalid("Refund allocation overflow."))?;
        Ok(inc.quantize(part, RoundingMode::HalfAwayFromZero)?)
    };
    Ok(share(end)? - share(prior)?)
}
pub(crate) struct Cart(pub J);
impl Cart {
    pub(crate) fn parse(input: &str) -> Result<Self> {
        let j = json(input)?;
        Self::validate(&j)?;
        Ok(Self(j))
    }
    pub(crate) fn validate(j: &J) -> Result<()> {
        object(
            j,
            &[
                "key",
                "lines",
                "payments",
                "member_id",
                "partner_id",
                "code",
                "invoice",
                "catalog_id",
                "expected_total",
                "expected_cash_rounding",
            ],
        )?;
        key(&j["key"])?;
        let lines = array(&j["lines"], 256)?;
        if lines.is_empty() {
            return Err(invalid("Add a product to the receipt."));
        }
        let mut seen = BTreeSet::new();
        for l in lines {
            object(l, &["key", "product_id", "qty", "bundle", "lot_name"])?;
            if let Some(value) = l.get("lot_name") {
                let name = value
                    .as_str()
                    .ok_or_else(|| invalid("Scan or enter a lot/serial number."))?;
                if name.trim().is_empty()
                    || name.trim() != name
                    || name.chars().count() > 256
                    || name.chars().any(char::is_control)
                {
                    return Err(invalid(
                        "Enter a valid lot/serial number, up to 256 characters.",
                    ));
                }
            }
            if let Some(b) = l.get("bundle") {
                crate::bundles::selection(b)?;
            }
            if !seen.insert(key(&l["key"])?) {
                return Err(invalid("Line keys must be unique."));
            }
            id(&l["product_id"])?;
            positive(&l["qty"])?;
        }
        validate_tenders(&j["payments"])?;
        if let Some(v) = j.get("expected_total")
            && decimal(v)? < Decimal::ZERO
        {
            return Err(invalid("Expected total must be nonnegative."));
        }
        for f in ["partner_id", "member_id", "catalog_id"] {
            optional_id(&j[f])?;
        }
        if !j["code"].is_null() && !j["code"].as_str().is_some_and(|s| s.len() <= 96) {
            return Err(invalid("Invalid promotion code."));
        }
        if !j["invoice"].is_null() && !j["invoice"].is_boolean() {
            return Err(invalid("Invoice must be a boolean."));
        }
        Ok(())
    }
}
#[cfg(test)]
#[path = "wire_tests.rs"]
mod tests;
