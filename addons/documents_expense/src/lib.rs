// SPDX-License-Identifier: MIT OR Apache-2.0
//! Review OCR suggestions from Documents.
erp_sdk::addon!(
    name = "documents_expense",
    depends = ["base", "hr_expense", "documents"]
);
use erp_sdk::{Operation, ValueMap, documents_worker, prelude::*};

erp_sdk::model_ref!(Expense = "hr.expense");

#[extend(Expense, addon = "documents_expense")]
pub struct ReceiptOcr {}

#[model(
    name = "hr.expense.receipt.review",
    description = "Review recognized receipt",
    kind = "transient",
    company_access = parent(edge = "expense_id"),
    transient_max_age_seconds = 900
)]
pub struct Review {
    #[field(
        many2one,
        comodel = "hr.expense",
        required,
        ondelete = "cascade",
        readonly
    )]
    pub expense_id: Option<RecId>,
    #[field(datetime, readonly, required)]
    pub source_stamp: Option<DateTime>,
    #[field(char, string = "Merchant")]
    pub merchant: Option<Arc<str>>,
    #[field(date, string = "Receipt date")]
    pub date: Option<Date>,
    #[field(
        many2one,
        comodel = "res.currency",
        required,
        ondelete = "restrict",
        string = "Currency"
    )]
    pub currency_id: Option<RecId>,
    #[field(monetary, currency_field = "currency_id", string = "Receipt total")]
    pub total: Decimal,
    #[field(text, readonly, string = "Receipt text")]
    pub text: Option<Arc<str>>,
}
fn classify(bytes: &[u8]) -> Result<&'static str> {
    if bytes.starts_with(b"%PDF-") {
        Ok("application/pdf")
    } else if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        Ok("image/png")
    } else if bytes.starts_with(&[255, 216, 255]) {
        Ok("image/jpeg")
    } else {
        Err(Error::validation(
            "Receipt recognition accepts a PDF, PNG or JPEG file.",
        ))
    }
}
fn receipt_amount(token: &str) -> Option<Decimal> {
    let token = token.trim_matches(|c: char| !c.is_ascii_digit());
    if token.is_empty()
        || !token
            .bytes()
            .all(|b| b.is_ascii_digit() || b == b',' || b == b'.')
    {
        return None;
    }
    let parts: Vec<_> = token.split([',', '.']).collect();
    let (whole, cents) = match parts.split_last()? {
        (last, rest) if last.len() <= 2 && !rest.is_empty() => (rest, Some(*last)),
        _ => (parts.as_slice(), None),
    };
    if whole.first()?.is_empty() || whole.iter().skip(1).any(|s| s.len() != 3) {
        return None;
    }
    let mut value = whole.concat();
    if let Some(fraction) = cents {
        value.push('.');
        value.push_str(fraction);
    }
    value.parse().ok()
}
fn receipt_date(token: &str) -> Option<Date> {
    let tokens = token
        .trim_matches(|c: char| !c.is_ascii_digit())
        .split(['-', '/'])
        .collect::<Vec<_>>();
    match tokens.as_slice() {
        [y, m, d] if y.len() == 4 => {
            Date::from_ymd(y.parse().ok()?, m.parse().ok()?, d.parse().ok()?)
        }
        [d, m, y] if y.len() == 4 => {
            Date::from_ymd(y.parse().ok()?, m.parse().ok()?, d.parse().ok()?)
        }
        _ => None,
    }
}
#[derive(Default)]
struct Suggestions {
    merchant: Option<String>,
    currency: Option<&'static str>,
    total: Option<Decimal>,
    date: Option<Date>,
}
/// "Rp" as a word of its own or directly before the amount, unlike the end of "CORP".
fn rupiah(line: &str) -> bool {
    line.match_indices("RP").any(|(at, mark)| {
        !line[..at].ends_with(char::is_alphanumeric)
            && !line[at + mark.len()..].starts_with(char::is_alphabetic)
    })
}
/// The line totals the receipt, not a part of it, a tax or the number of items.
fn grand_total(line: &str) -> bool {
    line.split(|c: char| c.is_whitespace() || c == ':')
        .any(|word| word == "TOTAL")
        && !["SUB", "TAX", "PAJAK", "ITEM", "QTY", "DISKON", "DISCOUNT"]
            .iter()
            .any(|part| line.contains(part))
        && (!line.contains("PPN") || line.contains("TERMASUK") || line.contains("INCL"))
}
fn suggest(text: &str) -> Suggestions {
    let mut result = Suggestions::default();
    for raw in text.lines().map(str::trim).filter(|s| !s.is_empty()) {
        let line = raw.to_uppercase();
        if result.merchant.is_none()
            && raw.len() <= 160
            && raw.chars().any(char::is_alphabetic)
            && !["RECEIPT", "STRUK", "INVOICE", "BUKTI PEMBAYARAN"].contains(&line.as_str())
        {
            result.merchant = Some(raw.to_owned());
        }
        result.date = result
            .date
            .or_else(|| raw.split_whitespace().find_map(receipt_date));
        // "US$" also contains "S$".
        let marks = line.replace("US$", "USD");
        for (code, found) in [
            ("IDR", marks.contains("IDR") || rupiah(&marks)),
            ("USD", marks.contains("USD")),
            ("EUR", marks.contains("EUR") || marks.contains('€')),
            ("SGD", marks.contains("SGD") || marks.contains("S$")),
        ] {
            if found {
                result.currency = Some(code);
            }
        }
        if grand_total(&line)
            && let Some(amount) = raw.split_whitespace().rev().find_map(receipt_amount)
        {
            result.total = Some(amount);
        }
    }
    result
}
#[methods(Expense, addon = "documents_expense")]
impl ReceiptOcr {
    #[method]
    #[rpc(effect=write)]
    async fn action_review_receipt(
        this: &RecordSet<Expense>,
        tx: &mut Transaction,
    ) -> Result<Value> {
        let claim = this.as_records().ensure_one()?;
        claim.check_access(tx, Operation::Write).await?;
        let employee = claim.related(tx, "employee_id").await?;
        if !this.env().su() && employee.cell(tx, "user_id").await? != Cell::Id(this.env().uid()) {
            return Err(Error::access(
                "Only the claimant can recognize this receipt.",
            ));
        }
        if claim.cell(tx, "state").await? != Cell::Str("draft".into()) {
            return Err(Error::user(
                "Return the expense to Draft before changing its receipt.",
            ));
        }
        let Cell::Bytes(data) = claim.cell(tx, "receipt").await? else {
            return Err(Error::user("Attach the receipt first."));
        };
        if data.as_bytes().len() > 16 * 1024 * 1024 {
            return Err(Error::validation(
                "Use a receipt no larger than 16 MiB for recognition.",
            ));
        }
        let service=this.env().generation_attachment::<documents_worker::Service>().map_err(|_|Error::user("Receipt recognition is unavailable. You can enter the receipt details manually."))?;
        let operation = documents_worker::Operation::Extract {
            bytes: data.as_bytes().to_vec(),
            mimetype: classify(data.as_bytes())?.to_owned(),
            structured: false,
        };
        let documents_worker::Output::Text { text, .. } = service.0.execute(operation).await?
        else {
            return Err(Error::invariant(
                "Documents returned a non-text receipt result.",
            ));
        };
        if text.trim().is_empty() {
            return Err(Error::user(
                "No readable text was found. Enter the details manually or upload a clearer receipt.",
            ));
        }
        let mut text: String = text.chars().take(16000).collect();
        let hints = suggest(&text);
        let model = this
            .env()
            .without_default_overrides()
            .records("hr.expense.receipt.review")?;
        let mut vals = RawVals::new()
            .set_cell("expense_id", Cell::Id(claim.int()?))
            .set_cell("source_stamp", claim.cell(tx, "write_date").await?)
            .set_cell("currency_id", claim.cell(tx, "currency_id").await?)
            .set_cell("date", claim.cell(tx, "date").await?)
            .set_cell("merchant", claim.cell(tx, "merchant").await?)
            .set_cell("total", claim.cell(tx, "amount_total").await?);
        if let Some(merchant) = hints.merchant {
            vals.insert("merchant".into(), Cell::Str(merchant.into()));
        }
        if let Some(date) = hints.date {
            vals.insert("date".into(), Cell::Date(date));
        }
        if let Some(total) = hints.total {
            vals.insert("total".into(), Cell::Decimal(total));
        }
        if let Some(code) = hints.currency {
            let curr = this
                .env()
                .records("res.currency")?
                .search_with(
                    tx,
                    &Domain::field("name")?.eq(code),
                    &SearchOptions::default().limit(1),
                )
                .await?;
            if curr.is_empty() {
                text.insert_str(
                    0,
                    &format!(
                        "The receipt shows {code}, but this currency is not active. Ask Finance to activate it, or enter the amount in another currency.\n\n"
                    ),
                );
            } else {
                vals.insert("currency_id".into(), Cell::Id(curr.int()?));
            }
        }
        vals.insert("text".into(), Cell::Str(text.into()));
        let review = model.create(tx, vec![vals]).await?;
        Ok(Value::Map(
            ValueMap::from([
                ("type".into(), Value::str("ir.actions.act_window")),
                ("name".into(), Value::str("Review receipt details")),
                ("res_model".into(), Value::str("hr.expense.receipt.review")),
                ("res_id".into(), Value::Int(review.int()?)),
                (
                    "views".into(),
                    Value::list([Value::list([Value::False, Value::str("form")])]),
                ),
                ("target".into(), Value::str("new")),
            ])
            .into(),
        ))
    }
}
#[methods(Review, addon = "documents_expense")]
impl Review {
    #[method]
    #[rpc(effect=write)]
    async fn action_apply(this: &RecordSet<Review>, tx: &mut Transaction) -> Result<Value> {
        let review = this.as_records().ensure_one()?;
        review.check_access(tx, Operation::Write).await?;
        let claim = review.related(tx, "expense_id").await?;
        claim.check_access(tx, Operation::Write).await?;
        claim.lock_for_update(tx, true).await?;
        if claim.cell(tx, "write_date").await? != review.cell(tx, "source_stamp").await? {
            return Err(Error::user(
                "The expense changed. Reopen receipt recognition before applying suggestions.",
            ));
        }
        let mut vals = RawVals::new();
        for (to, from) in [
            ("merchant", "merchant"),
            ("date", "date"),
            ("amount_total", "total"),
            ("currency_id", "currency_id"),
        ] {
            vals.insert(to.into(), review.cell(tx, from).await?);
        }
        claim.write(tx, vals).await?;
        review.unlink(tx).await?;
        Ok(Value::Map(
            ValueMap::from([("type".into(), Value::str("ir.actions.act_window_close"))]).into(),
        ))
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn extracts_the_receipt_fields_returned_by_the_local_optical_worker() {
        let suggestion = suggest("TOKO JAKARTA\n30/11/2026\nRECEIPT 1842\nTOTAL IDR 800.000\n");
        assert_eq!(suggestion.merchant.as_deref(), Some("TOKO JAKARTA"));
        assert_eq!(suggestion.date, Date::from_ymd(2026, 11, 30));
        assert_eq!(suggestion.currency, Some("IDR"));
        assert_eq!(suggestion.total, Some(Decimal::from(800000)));
    }
    #[test]
    fn indonesian_receipt_discriminates_subtotal_grouping_and_grand_total() {
        let s =
            suggest("STRUK\nToko Angkasa\n30/11/2026\nSUB TOTAL Rp 800.000\nTOTAL Rp 888.000,50");
        assert_eq!(s.merchant.as_deref(), Some("Toko Angkasa"));
        assert_eq!(s.currency, Some("IDR"));
        assert_eq!(s.total, Some(Decimal::new(88800050, 2)));
        assert_eq!(s.date, Date::from_ymd(2026, 11, 30));
    }
    #[test]
    fn retains_absence_instead_of_guessing_tax_totals_or_unknown_currency() {
        let s = suggest("Coffee Shop\nTax Total 10.00\nSubtotal 20.00");
        assert_eq!(s.total, None);
        assert_eq!(s.currency, None);
        assert_eq!(receipt_amount("1,234.50"), Some(Decimal::new(123450, 2)));
        assert_eq!(receipt_amount("1,2,3"), None);
        assert!(classify(b"not a receipt").is_err());
    }
    #[test]
    fn dollar_signs_and_item_counts_do_not_replace_the_currency_or_the_total() {
        let read = |text| {
            let s = suggest(text);
            (s.currency, s.total)
        };
        for (text, currency, total) in [
            ("TOTAL US$ 50.00", "USD", Decimal::from(50)),
            ("TOTAL S$ 12.00", "SGD", Decimal::from(12)),
            (
                "TOTAL Rp87.500\nTUNAI Rp100.000\nTOTAL ITEM 3\nTOTAL QTY: 5",
                "IDR",
                Decimal::from(87500),
            ),
            (
                "TOTAL TERMASUK PPN: Rp 97.125\nTOTAL PPN 9.625\nTOTAL DISKON 1.000",
                "IDR",
                Decimal::from(97125),
            ),
        ] {
            assert_eq!(read(text), (Some(currency), Some(total)), "{text}");
        }
        assert_eq!(suggest("PT MAJU CORP 12").currency, None);
    }
}
