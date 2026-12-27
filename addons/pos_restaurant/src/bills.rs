// SPDX-License-Identifier: MIT OR Apache-2.0
//! Split conserved receipt amounts, never rerun a promotion per guest.
use erp_sdk::money::{ExactRatio, Increment, RoundingMode};
use erp_sdk::serde_json::{Map, Value as Json, json};
use erp_sdk::{Decimal, Error, Result};
use std::collections::BTreeSet;

pub(crate) fn dec(text: &str) -> Result<Decimal> {
    if text.len() > 40 {
        return Err(Error::validation("Decimal is too long."));
    }
    Decimal::from_str_exact(text).map_err(|_| Error::validation("Use an exact decimal string."))
}

fn field(line: &Json, key: &str) -> Result<Decimal> {
    dec(line[key]
        .as_str()
        .ok_or_else(|| Error::validation(format!("Missing receipt field {key}.")))?)
}

fn sum(a: Decimal, b: Decimal) -> Result<Decimal> {
    a.checked_add(b)
        .ok_or_else(|| Error::validation("Receipt allocation exceeds the currency range."))
}

#[derive(Default)]
struct Share {
    items: Map<String, Json>,
    /// The guest's part of every receipt line, so that a printed bill adds up to its total.
    lines: Map<String, Json>,
    total: Decimal,
    tax: Decimal,
    discount: Decimal,
}

impl Share {
    fn into_json(self) -> Json {
        json!({"items": self.items, "lines": self.lines, "total":self.total.normalize().to_string(), "tax":self.tax.normalize().to_string(),
            "net":(self.total-self.tax).normalize().to_string(), "discount":self.discount.normalize().to_string()})
    }
}

fn portions(
    amount: Decimal,
    weights: &[Decimal],
    whole: Decimal,
    increment: Decimal,
) -> Result<Vec<Decimal>> {
    let grid = Increment::new(increment)?;
    let mut allocated = Decimal::ZERO;
    let mut cumulative = Decimal::ZERO;
    let mut values = Vec::with_capacity(weights.len());
    for weight in weights {
        cumulative = sum(cumulative, *weight)?;
        let rounded = if cumulative == whole {
            amount
        } else {
            ExactRatio::quotient(cumulative, whole)?
                .checked_mul(&ExactRatio::from_decimal(amount)?)?
                .quantize(&grid, RoundingMode::HalfAwayFromZero)?
        };
        values.push(rounded - allocated);
        allocated = rounded;
    }
    Ok(values)
}

pub(crate) fn split(quote: &Json, plan: &Json, increment: Decimal) -> Result<Vec<Json>> {
    if increment <= Decimal::ZERO {
        return Err(Error::validation(
            "Configure a positive currency rounding increment.",
        ));
    }
    let lines = quote["lines"]
        .as_array()
        .ok_or_else(|| Error::validation("A priced receipt is required."))?;
    let kinds = plan
        .as_object()
        .ok_or_else(|| Error::validation("Specify items or amounts to split the bill."))?;
    if kinds.len() != 1 {
        return Err(Error::validation("Choose exactly one split method."));
    }
    let by_amount = kinds.contains_key("amounts");
    let shares = plan[if by_amount { "amounts" } else { "items" }]
        .as_array()
        .filter(|s| !s.is_empty() && s.len() <= 100)
        .ok_or_else(|| Error::validation("Specify between one and 100 bills."))?;
    let mut result: Vec<_> = (0..shares.len()).map(|_| Share::default()).collect();
    if by_amount {
        let weights: Vec<_> = shares
            .iter()
            .map(|s| {
                dec(s
                    .as_str()
                    .ok_or_else(|| Error::validation("Use decimal amounts."))?)
            })
            .collect::<Result<_>>()?;
        let total = field(quote, "total")?;
        if weights
            .iter()
            .any(|w| *w <= Decimal::ZERO || *w % increment != Decimal::ZERO)
            || weights.iter().try_fold(Decimal::ZERO, |s, w| sum(s, *w))? != total
        {
            return Err(Error::validation(
                "Positive rounded bill amounts must add up to the receipt total.",
            ));
        }
        let discount = lines
            .iter()
            .try_fold(Decimal::ZERO, |s, l| sum(s, field(l, "discount")?))?;
        let tax = lines
            .iter()
            .try_fold(Decimal::ZERO, |s, l| sum(s, field(l, "tax")?))?;
        let taxes = portions(tax, &weights, total, increment)?;
        let discounts = portions(discount, &weights, total, increment)?;
        for (i, share) in result.iter_mut().enumerate() {
            share.total = weights[i];
            share.tax = taxes[i];
            share.discount = discounts[i];
        }
    } else {
        let mut keys = BTreeSet::new();
        for line in lines {
            let key = line["key"]
                .as_str()
                .ok_or_else(|| Error::validation("Missing receipt line key."))?;
            if !keys.insert(key) {
                return Err(Error::validation("Receipt line keys must be unique."));
            }
            let quantity = field(line, "qty")?;
            let weights: Vec<_> = shares
                .iter()
                .map(|s| match s.get(key) {
                    None => Ok(Decimal::ZERO),
                    Some(v) => dec(v
                        .as_str()
                        .ok_or_else(|| Error::validation("Use decimal quantities."))?),
                })
                .collect::<Result<_>>()?;
            if quantity <= Decimal::ZERO
                || weights.iter().any(|w| w.is_sign_negative())
                || weights.iter().try_fold(Decimal::ZERO, |s, w| sum(s, *w))? != quantity
            {
                return Err(Error::validation(format!(
                    "Allocate exactly the receipt quantity for line {key}."
                )));
            }
            let totals = portions(field(line, "total")?, &weights, quantity, increment)?;
            let taxes = portions(field(line, "tax")?, &weights, quantity, increment)?;
            let discounts = portions(field(line, "discount")?, &weights, quantity, increment)?;
            for (i, r) in result.iter_mut().enumerate() {
                if weights[i] > Decimal::ZERO {
                    let quantity = json!(weights[i].normalize().to_string());
                    r.lines.insert(
                        key.to_owned(),
                        json!({"qty":quantity,"total":totals[i].normalize().to_string(),
                            "tax":taxes[i].normalize().to_string(),"discount":discounts[i].normalize().to_string()}),
                    );
                    r.items.insert(key.to_owned(), quantity);
                }
                r.total = sum(r.total, totals[i])?;
                r.tax = sum(r.tax, taxes[i])?;
                r.discount = sum(r.discount, discounts[i])?;
            }
        }
        if shares.iter().zip(&result).any(|(s, r)| {
            r.items.is_empty()
                || s.as_object()
                    .is_none_or(|m| m.keys().any(|k| !keys.contains(k.as_str())))
        }) {
            return Err(Error::validation(
                "Each bill must allocate existing receipt lines.",
            ));
        }
    }
    Ok(result.into_iter().map(Share::into_json).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use erp_sdk::serde_json::json;

    fn meal() -> Json {
        json!({"lines":[
            {"key":"meal","qty":"3","net":"100.00","discount":"12.50","tax":"10.00","total":"110.00","is_gift":false},
            {"key":"gift","qty":"1","net":"0","discount":"25","tax":"0","total":"0","is_gift":true}
        ],"total":"110.00"})
    }

    #[test]
    fn currency_increment_is_applied_once_at_each_cumulative_boundary() {
        let weights = [Decimal::ONE, Decimal::ONE];
        assert_eq!(
            portions(
                dec("1.01").unwrap(),
                &weights,
                Decimal::TWO,
                dec("0.01").unwrap()
            )
            .unwrap(),
            [dec("0.51").unwrap(), dec("0.50").unwrap()]
        );
        assert_eq!(
            portions(
                dec("1.05").unwrap(),
                &weights,
                Decimal::TWO,
                dec("0.05").unwrap()
            )
            .unwrap(),
            [dec("0.55").unwrap(), dec("0.50").unwrap()]
        );
    }

    #[test]
    fn uneven_items_preserve_every_cent_and_one_free_item() {
        let shares = json!({"items":[{"meal":"1","gift":"1"},{"meal":"2"}]});
        let result = split(&meal(), &shares, dec("0.01").unwrap()).unwrap();
        assert_eq!(result[0]["total"], "36.67");
        assert_eq!(result[1]["total"], "73.33");
        assert_eq!(result[1]["tax"], "6.67");
        assert_eq!(result[0]["discount"], "29.17");
        assert_eq!(result[0]["items"]["gift"], "1");
        assert!(result[1]["items"].get("gift").is_none());
        assert_eq!(
            result[1]["lines"],
            json!({"meal":{"qty":"2","total":"73.33","tax":"6.67","discount":"8.33"}})
        );
    }

    #[test]
    fn rejects_duplicate_gifts_and_unallocated_items() {
        for shares in [
            json!({"items":[{"meal":"3","gift":"1"},{"gift":"1"}]}),
            json!({"items":[{"meal":"2","gift":"1"}]}),
        ] {
            assert!(split(&meal(), &shares, dec("0.01").unwrap()).is_err());
        }
    }

    #[test]
    fn amount_shares_conserve_tax_and_discount() {
        let shares = json!({"amounts":["40","70"]});
        let result = split(&meal(), &shares, dec("0.01").unwrap()).unwrap();
        assert_eq!(result[0]["total"], "40");
        assert_eq!(result[1]["total"], "70");
        assert_eq!(result[0]["tax"], "3.64");
        assert_eq!(result[1]["tax"], "6.36");
        assert!(
            split(
                &meal(),
                &json!({"amounts":["40","71"]}),
                dec("0.01").unwrap()
            )
            .is_err()
        );
    }
}
