// SPDX-License-Identifier: MIT OR Apache-2.0
//! Closed, typed predicates over facts supplied by a business adapter. Nothing here
//! evaluates code, expands paths or reads arbitrary fields in the reviewer's name.
use erp_sdk::{
    prelude::*,
    serde_json::{self, Value as Json},
};
use std::cmp::Ordering;

pub(crate) fn parse(text: &str) -> Result<Json> {
    if text.trim().is_empty() {
        return Ok(Json::Array(Vec::new()));
    }
    if text.len() > 4096 {
        return Err(Error::validation(
            "Keep the approval condition under 4096 bytes.",
        ));
    }
    serde_json::from_str(text).map_err(|_| {
        Error::validation("Use the condition editor to enter a valid approval domain.")
    })
}

fn amount(value: &Json) -> Result<Decimal> {
    match value {
        Json::String(s) => s.parse(),
        Json::Number(n) => n.to_string().parse(),
        _ => return Err(Error::validation("Enter a decimal amount.")),
    }
    .map_err(|_| Error::validation("Invalid decimal approval amount."))
}

fn compare(model: &str, term: &Json, facts: Option<&Json>) -> Result<bool> {
    let Some([Json::String(field), Json::String(op), value]) = term.as_array().map(Vec::as_slice)
    else {
        return Err(Error::validation(
            "Each approval condition needs a field, operator and value.",
        ));
    };
    let actual = match facts {
        Some(data) => data.get(field).ok_or_else(|| {
            Error::validation(format!("The document did not supply {field} for approval."))
        })?,
        None => value,
    };
    let order = match (model, field.as_str()) {
        ("account.move", "move_type") if matches!(op.as_str(), "=" | "!=") => {
            let Some(
                expected @ ("entry" | "out_invoice" | "out_refund" | "out_receipt" | "in_invoice"
                | "in_refund" | "in_receipt"),
            ) = value.as_str()
            else {
                return Err(Error::validation(
                    "Select a supported accounting document type.",
                ));
            };
            actual
                .as_str()
                .ok_or_else(|| Error::validation("Missing accounting document type."))?
                .cmp(expected)
        }
        ("account.move", "purchase_match_status") if matches!(op.as_str(), "=" | "!=") => {
            let status = |data: &Json| match data.as_str() {
                Some("matched") => Ok("matched"),
                Some("review") => Ok("review"),
                Some("unavailable") => Ok("unavailable"),
                Some("not_applicable") => Ok("not_applicable"),
                _ => Err(Error::validation(
                    "Select a supported purchase match status.",
                )),
            };
            status(actual)?.cmp(status(value)?)
        }
        ("sale.order", "discount" | "price_reduction" | "amount_total")
        | ("account.move" | "purchase.order", "amount_total" | "company_amount") => {
            let expected = amount(value)?;
            if expected < Decimal::ZERO {
                return Err(Error::validation(
                    "Use a positive magnitude for credit amounts.",
                ));
            }
            amount(actual)?.abs().cmp(&expected)
        }
        ("account.move" | "purchase.order" | "sale.order", "currency_id" | "partner_id")
        | ("account.move", "journal_id" | "company_currency_id")
            if matches!(op.as_str(), "=" | "!=") =>
        {
            let id = value
                .as_i64()
                .filter(|id| *id > 0)
                .ok_or_else(|| Error::validation("Select a valid record ID."))?;
            if !actual.is_null() && !actual.is_i64() {
                return Err(Error::validation("Invalid document identity."));
            }
            actual.as_i64().cmp(&Some(id))
        }
        _ => {
            return Err(Error::validation(format!(
                "Unsupported approval condition on {model}.{field}."
            )));
        }
    };
    Ok(match op.as_str() {
        "=" => order == Ordering::Equal,
        "!=" => order != Ordering::Equal,
        ">=" => order != Ordering::Less,
        "<=" => order != Ordering::Greater,
        ">" => order == Ordering::Greater,
        "<" => order == Ordering::Less,
        _ => return Err(Error::validation("Use a supported approval comparison.")),
    })
}

/// Prefix AND/OR, with implicit AND between adjacent expressions. Visit every branch
/// even if an earlier result would suffice, so invalid rules cannot be hidden.
pub(crate) fn matches(model: &str, domain: &Json, facts: Option<&Json>) -> Result<bool> {
    let terms = domain
        .as_array()
        .filter(|list| list.len() <= 64)
        .ok_or_else(|| Error::validation("Use an approval domain with at most 64 terms."))?;
    let mut stack = Vec::new();
    for term in terms.iter().rev() {
        let result = match term.as_str() {
            Some(op @ ("&" | "|")) => {
                let (Some(a), Some(b)) = (stack.pop(), stack.pop()) else {
                    return Err(Error::validation("Incomplete AND/OR condition."));
                };
                if op == "&" { a && b } else { a || b }
            }
            _ => compare(model, term, facts)?,
        };
        stack.push(result);
    }
    Ok(stack.into_iter().all(|b| b))
}

#[cfg(test)]
mod tests {
    use super::*;
    use erp_sdk::serde_json::json;
    #[test]
    fn conditional_credit_routes() -> Result<()> {
        let when = json!([["move_type", "=", "out_refund"]]);
        for (kind, amount, expected) in [
            ("out_invoice", 500_000_000, 0),
            ("out_refund", 9_999_999, 1),
            ("out_refund", 10_000_000, 2),
            ("out_refund", 49_999_999, 2),
            ("out_refund", 50_000_000, 3),
            ("in_refund", 100_000_000, 0),
            ("in_invoice", 100_000_000, 0),
            ("entry", 100_000_000, 0),
        ] {
            let facts = json!({"move_type":kind,"company_amount":(-amount).to_string(),"amount_total":"150.00"});
            let mut steps = 0;
            if matches("account.move", &when, Some(&facts))? {
                for threshold in [0, 10_000_000, 50_000_000] {
                    steps += i32::from(matches(
                        "account.move",
                        &json!([["company_amount", ">=", threshold]]),
                        Some(&facts),
                    )?);
                }
            }
            assert_eq!(steps, expected);
        }
        Ok(())
    }
    #[test]
    fn receipts_are_document_types_of_their_own() -> Result<()> {
        let rule = |kind: &str| {
            json!([
                ["move_type", "=", kind],
                ["company_amount", ">=", 50_000_000]
            ])
        };
        for (kind, other) in [("in_receipt", "in_invoice"), ("out_receipt", "out_invoice")] {
            let facts = json!({"move_type":kind,"company_amount":"50000000"});
            assert!(matches("account.move", &rule(kind), Some(&facts))?);
            assert!(!matches("account.move", &rule(other), Some(&facts))?);
        }
        assert!(matches("account.move", &rule("receipt"), None).is_err());
        Ok(())
    }
    #[test]
    fn purchase_exceptions_include_bills_that_cannot_be_compared() -> Result<()> {
        let when = json!([
            ["move_type", "=", "in_invoice"],
            ["purchase_match_status", "!=", "matched"]
        ]);
        matches("account.move", &when, None)?;
        for (kind, status, review) in [
            ("in_invoice", "matched", false),
            ("in_invoice", "review", true),
            ("in_invoice", "unavailable", true),
            ("out_invoice", "not_applicable", false),
        ] {
            let facts = json!({"move_type":kind,"purchase_match_status":status});
            assert_eq!(matches("account.move", &when, Some(&facts))?, review);
        }
        let missing = json!({"move_type":"in_invoice"});
        assert!(matches("account.move", &when, Some(&missing)).is_err());
        for (op, status) in [("=", "unknown"), (">", "matched")] {
            let invalid = json!([["purchase_match_status", op, status]]);
            assert!(matches("account.move", &invalid, None).is_err());
        }
        Ok(())
    }

    #[test]
    fn validate_all_branches_and_types() -> Result<()> {
        let fact = json!({"move_type":"out_refund","amount_total":"12.50","currency_id":3});
        let domain = json!([
            "&",
            ["currency_id", "=", 3],
            "|",
            ["move_type", "=", "out_invoice"],
            ["amount_total", ">=", "12.50"]
        ]);
        assert!(matches("account.move", &domain, Some(&fact))?);
        for invalid in [
            json!(["|", ["currency_id", "=", 3], ["secret", "=", 1]]),
            json!([["amount_total", "like", 3]]),
            json!(["&"]),
            json!([["company_amount", "=", 2]]),
        ] {
            assert!(matches("account.move", &invalid, Some(&fact)).is_err());
        }
        Ok(())
    }
}
