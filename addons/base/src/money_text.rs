// SPDX-License-Identifier: MIT OR Apache-2.0
//! An amount of a document as text for a letter or an email.

use erp_sdk::prelude::*;

/// The amount in `field` with the symbol of the record's `currency_id`, written as the printed
/// report writes it: in the number format of `language`, or of the caller's language without one.
/// The parts are joined by a no-break space.
///
/// # Errors
/// `Validation` when the language is not installed; the reading errors of the record.
pub async fn money_text(
    tx: &mut Transaction,
    record: &Records,
    field: &str,
    language: Option<&str>,
) -> Result<String> {
    let amount = match record.cell(tx, field).await? {
        Cell::Decimal(amount) => amount,
        Cell::Null => Decimal::ZERO,
        _ => return Err(Error::invariant(format!("{field} is not an amount."))),
    };
    let currency = match record.cell(tx, "currency_id").await? {
        Cell::Id(id) => Some(id),
        Cell::Null => None,
        _ => return Err(Error::invariant("Invalid document currency.")),
    };
    let language = language
        .or(record.env().lang())
        .filter(|code| !code.is_empty())
        .unwrap_or("en_US")
        .to_owned();
    tx.flush().await?;
    let rows = tx
        .query(
            "SELECT l.grouping::text,COALESCE(l.thousands_sep,'')::text,l.decimal_point::text,
                    COALESCE(c.decimal_places,2)::integer,c.symbol::text,c.position::text
               FROM res_lang l LEFT JOIN res_currency c ON c.id=$2::bigint WHERE l.code=$1::text",
            &[&language, &currency],
        )
        .await?;
    let row = rows
        .first()
        .ok_or_else(|| Error::validation(format!("The language {language} is not installed.")))?;
    let invalid = |_| Error::invariant("Invalid language or currency format.");
    let places: i32 = row.try_get(3).map_err(invalid)?;
    let number = crate::format_float(
        amount
            .to_string()
            .parse()
            .map_err(|_| Error::invariant("Invalid document amount."))?,
        usize::try_from(places).map_err(|_| Error::invariant("Invalid currency decimals."))?,
        row.try_get(0).map_err(invalid)?,
        row.try_get(1).map_err(invalid)?,
        row.try_get(2).map_err(invalid)?,
    )?;
    let symbol: Option<&str> = row.try_get(4).map_err(invalid)?;
    let position: Option<&str> = row.try_get(5).map_err(invalid)?;
    let text = match (symbol, position) {
        (Some(symbol), Some("before")) => format!("{symbol} {number}"),
        (Some(symbol), _) => format!("{number} {symbol}"),
        (None, _) => number,
    };
    Ok(text.replace(' ', "\u{a0}"))
}
