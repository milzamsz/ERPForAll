// SPDX-License-Identifier: MIT OR Apache-2.0
//! Whole-definition validation, using checked decimal arithmetic and stable row ordering.
use super::settings;
use erp_sdk::prelude::*;

struct Line {
    kind: String,
    document: String,
    percent: Decimal,
    closing: bool,
}
async fn lines(tax: &Records, tx: &mut Transaction) -> Result<Vec<Line>> {
    let lines = tax
        .related(tx, "repartition_line_ids")
        .await?
        .sorted(tx, Some("sequence, id"), false)
        .await?;
    let mut result = Vec::with_capacity(lines.len());
    for line in lines.iter() {
        let text = |cell: Cell| match cell {
            Cell::Str(s) => Ok(s.to_string()),
            other => Err(Error::programming(format!(
                "Invalid tax line selection: {other:?}"
            ))),
        };
        let percent = match line.cell(tx, "factor_percent").await? {
            Cell::Decimal(d) => d,
            other => return Err(Error::programming(format!("Invalid tax factor: {other:?}"))),
        };
        let closing = match line.cell(tx, "use_in_tax_closing").await? {
            Cell::Bool(b) => b,
            other => {
                return Err(Error::programming(format!(
                    "Invalid tax closing flag: {other:?}"
                )));
            }
        };
        result.push(Line {
            kind: text(line.cell(tx, "repartition_type").await?)?,
            document: text(line.cell(tx, "document_type").await?)?,
            percent,
            closing,
        });
    }
    Ok(result)
}
fn add(sum: Decimal, value: Decimal) -> Result<Decimal> {
    sum.checked_add(value)
        .ok_or_else(|| Error::validation("Tax repartition decimal overflow."))
}
fn ratio(percent: Decimal) -> Result<Decimal> {
    percent
        .checked_div(Decimal::from(100))
        .ok_or_else(|| Error::validation("Tax repartition decimal overflow."))
}
fn rounded(value: Decimal) -> Result<Decimal> {
    erp_sdk::money::Increment::from_places(2)
        .and_then(|step| step.quantize(value, erp_sdk::money::RoundingMode::HalfAwayFromZero))
        .map_err(|error| Error::validation(format!("Tax repartition rounding: {error}")))
}

/// A purchase tax can outlive a change of chart. Check both the distribution
/// and later edits to its accounts, including an expense shared from a parent.
pub(crate) async fn check_inventory_accounts(
    tx: &mut Transaction,
    taxes: &[i64],
    accounts: &[i64],
) -> Result<()> {
    if taxes.is_empty() && accounts.is_empty() {
        return Ok(());
    }
    tx.flush().await?;
    if !tx
        .query(
            "SELECT 1 FROM account_tax_repartition_line r
         JOIN account_tax t ON t.id=r.tax_id AND t.capitalize_stock_tax
         JOIN account_account a ON a.id=r.account_id
         JOIN res_company c ON c.id=t.company_id
         WHERE (r.tax_id=ANY($1::bigint[]) OR r.account_id=ANY($2::bigint[]))
           AND r.repartition_type='tax'
           AND (a.internal_group IS DISTINCT FROM 'expense' OR NOT EXISTS (
             SELECT 1 FROM account_account_res_company_rel l
             JOIN res_company owner ON owner.id=l.res_company_id
             WHERE l.account_account_id=a.id AND c.parent_path LIKE owner.parent_path || '%'))
         LIMIT 1",
            &[&taxes, &accounts],
        )
        .await?
        .is_empty()
    {
        return Err(Error::validation(
            "A fully non-recoverable tax included in inventory cost needs a blank account or an expense account available to the tax company on both distributions.",
        ));
    }
    Ok(())
}

pub(crate) async fn validate(taxes: &Records, tx: &mut Transaction) -> Result<()> {
    let limit = settings::limit(tx).await?;
    let mut inventory = Vec::new();
    for tax in taxes.iter() {
        let rows = lines(&tax, tx).await?;
        if matches!(
            tax.cell(tx, "capitalize_stock_tax").await?,
            Cell::Bool(true)
        ) {
            inventory.push(tax.int()?);
            if !matches!(tax.cell(tx, "type_tax_use").await?, Cell::Str(kind) if kind.as_ref() == "purchase")
                || !matches!(tax.cell(tx, "amount").await?, Cell::Decimal(rate) if rate >= Decimal::ZERO)
                || rows.iter().any(|line| {
                    line.kind == "tax" && (line.closing || line.percent < Decimal::ZERO)
                })
            {
                return Err(Error::validation(
                    "Only a fully non-recoverable purchase tax can enter inventory cost. Use a non-negative rate, no reverse charge and only blank or expense accounts outside tax closing on both distributions.",
                ));
            }
        }
        let invoice: Vec<_> = rows.iter().filter(|l| l.document == "invoice").collect();
        let refund: Vec<_> = rows.iter().filter(|l| l.document == "refund").collect();
        for side in [&invoice, &refund] {
            if side.len() > limit {
                return Err(Error::validation(format!(
                    "Tax distribution exceeds {limit} lines per document kind (setting {}).",
                    settings::REPARTITION_LINES_MAX
                )));
            }
            if side.iter().filter(|l| l.kind == "base").count() != 1 {
                return Err(Error::validation(
                    "Each distribution, for invoices and for credit notes, needs exactly one base line.",
                ));
            }
        }
        if invoice.len() != refund.len() {
            return Err(Error::validation(
                "The credit note distribution must have as many lines as the invoice distribution.",
            ));
        }
        if !invoice.iter().any(|l| l.kind == "tax") || !refund.iter().any(|l| l.kind == "tax") {
            return Err(Error::validation(
                "Each distribution, for invoices and for credit notes, needs at least one tax line.",
            ));
        }
        if invoice
            .iter()
            .zip(&refund)
            .any(|(a, b)| a.kind != b.kind || a.percent != b.percent)
        {
            return Err(Error::validation(
                "The credit note distribution must repeat the invoice distribution line by line: the same line types and percentages, in the same order.",
            ));
        }
        let mut positive = Decimal::ZERO;
        let mut negative = Decimal::ZERO;
        for line in invoice.iter().filter(|l| l.kind == "tax") {
            let factor = ratio(line.percent)?;
            if factor > Decimal::ZERO {
                positive = add(positive, factor)?;
            } else if factor < Decimal::ZERO {
                negative = add(negative, factor)?;
            }
        }
        if rounded(positive)? != Decimal::ONE {
            return Err(Error::validation(
                "The positive tax lines of each distribution must add up to 100%.",
            ));
        }
        if !negative.is_zero() && rounded(negative)? != -Decimal::ONE {
            return Err(Error::validation(
                "The negative tax lines of each distribution must add up to -100%, or there must be none.",
            ));
        }
    }
    check_inventory_accounts(tx, &inventory, &[]).await
}
pub(crate) async fn derived(tax: &Records, tx: &mut Transaction) -> Result<(bool, Decimal)> {
    let mut negative = false;
    let mut share = Decimal::ZERO;
    for line in lines(tax, tx)
        .await?
        .iter()
        .filter(|l| l.document == "invoice" && l.kind == "tax")
    {
        negative |= line.percent < Decimal::ZERO;
        if !line.closing {
            share = add(share, ratio(line.percent)?)?;
        }
    }
    Ok((negative, share))
}
