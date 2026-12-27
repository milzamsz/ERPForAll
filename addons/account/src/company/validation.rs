// SPDX-License-Identifier: MIT OR Apache-2.0
//! Validate configuration before mutation; preserve base company ACLs and lock-policy overrides.
use crate::ledger::code::code_is_valid;
use erp_sdk::{ErrorKind, Operation, prelude::*};

const PREFIXES: [&str; 3] = [
    "bank_account_code_prefix",
    "cash_account_code_prefix",
    "transfer_account_code_prefix",
];
const ACCOUNT_FIELDS: [&str; 18] = [
    "customer_deposit_account_id",
    "vendor_advance_account_id",
    "transfer_account_id",
    "default_cash_difference_income_account_id",
    "default_cash_difference_expense_account_id",
    "account_journal_suspense_account_id",
    "account_journal_early_pay_discount_gain_account_id",
    "account_journal_early_pay_discount_loss_account_id",
    "income_currency_exchange_account_id",
    "expense_currency_exchange_account_id",
    "unrealised_exchange_gain_account_id",
    "unrealised_exchange_loss_account_id",
    "receivable_revaluation_account_id",
    "payable_revaluation_account_id",
    "bank_revaluation_account_id",
    "account_default_pos_receivable_account_id",
    "expense_accrual_account_id",
    "revenue_accrual_account_id",
];
const JOURNAL_FIELDS: [&str; 3] = [
    "currency_exchange_journal_id",
    "automatic_entry_default_journal_id",
    "tax_cash_basis_journal_id",
];
const OPTIONS: [&str; 20] = [
    "deferral_from_lines",
    "deferral_start",
    "deferral_method",
    "tax_calculation_rounding_method",
    "anglo_saxon_accounting",
    "expects_chart_of_accounts",
    "chart_template",
    "chart_template_selection",
    "account_storno",
    "allow_posted_reset",
    "native_bill_dimensions",
    "tax_exigibility",
    "account_cash_rounding_enabled",
    "account_use_credit_limit",
    "account_default_credit_limit",
    "display_invoice_amount_total_words",
    "qr_code",
    "quick_edit_mode",
    "autopost_bills",
    "invoice_terms",
];

fn touches_configuration(vals: &RawVals) -> bool {
    PREFIXES
        .into_iter()
        .chain(ACCOUNT_FIELDS)
        .chain(JOURNAL_FIELDS)
        .chain(OPTIONS)
        .any(|field| vals.contains(field))
}
fn empty(cell: &Cell) -> bool {
    matches!(cell, Cell::Null | Cell::Bool(false))
        || matches!(cell, Cell::Str(value) if value.is_empty())
}
fn validate_scalars(vals: &RawVals) -> Result<()> {
    for field in PREFIXES {
        if let Some(cell) = vals.get(field) {
            // Empty is explicitly unconfigured. The hard bound is the existing account-code
            // storage width, not an allocation/generation budget or a hidden business choice.
            let valid = empty(cell)
                || matches!(cell, Cell::Str(value) if value.len() <= 64 && code_is_valid(value));
            if !valid {
                return Err(Error::validation(format!(
                    "{field} must be empty or contain only ASCII letters, digits, dots and dashes, up to 64 characters."
                )));
            }
        }
    }
    if let Some(Cell::Str(template)) = vals.get("chart_template")
        && !template.is_empty()
    {
        crate::company::chart_activation::chart_template_accounts(template)?;
    }
    Ok(())
}
async fn authorize_company(records: &Records, tx: &mut Transaction) -> Result<()> {
    if records.env().su() {
        return Ok(());
    }
    let allowed = tx.companies(records.env()).await?;
    if records
        .ids()
        .iter()
        .any(|id| !allowed.iter().any(|company| company.get() == *id))
    {
        return Err(Error::access("Choose a company available to your account."));
    }
    Ok(())
}
async fn targets_readable(records: &Records, tx: &mut Transaction, vals: &RawVals) -> Result<()> {
    for (fields, model) in [
        (ACCOUNT_FIELDS.as_slice(), "account.account"),
        (JOURNAL_FIELDS.as_slice(), "account.journal"),
    ] {
        for field in fields {
            let id = match vals.get(field) {
                Some(Cell::Id(id)) => *id,
                Some(Cell::Int(id)) => i64::from(*id),
                // Absent/empty links need no target. Other malformed values are rejected by
                // the ORM field converter, without a lookup or a substituted value.
                _ => continue,
            };
            let target = records.env().records(model)?.browse([id])?;
            let readable = match target.check_access(tx, Operation::Read).await {
                Ok(()) => target.exists(tx).await?.len() == 1,
                Err(error) if error.kind() == ErrorKind::Access => false,
                Err(error) => return Err(error),
            };
            if !readable {
                return Err(Error::access(format!(
                    "The account or journal selected for {field} is unavailable."
                )));
            }
            if matches!(
                *field,
                "customer_deposit_account_id" | "vendor_advance_account_id"
            ) {
                crate::invoice::advance::validate_account(
                    tx,
                    &target,
                    *field == "customer_deposit_account_id",
                )
                .await?;
            }
        }
    }
    Ok(())
}
/// Called by account's existing company write override after its ACL/field checks.
pub(crate) async fn prepare_write(
    records: &Records,
    tx: &mut Transaction,
    vals: &RawVals,
) -> Result<bool> {
    if !touches_configuration(vals) {
        return Ok(false);
    }
    authorize_company(records, tx).await?;
    validate_scalars(vals)?;
    targets_readable(records, tx, vals).await?;
    Ok(true)
}
/// Recorded amounts are in the company currency and nothing converts them, so the first journal
/// item of a company or of one of its branches (they follow its currency) fixes the currency.
pub(crate) async fn check_currency(
    records: &Records,
    tx: &mut Transaction,
    vals: &RawVals,
) -> Result<()> {
    let Some(value) = vals.get("currency_id") else {
        return Ok(());
    };
    let wanted = match value {
        Cell::Id(id) => Some(*id),
        Cell::Int(id) => Some(i64::from(*id)),
        _ => None,
    };
    let current = records.cells(tx, "currency_id").await?;
    let changed: Vec<i64> = records
        .ids()
        .into_iter()
        .zip(&current)
        .filter(|(_, now)| !matches!(now, Cell::Id(id) if Some(*id) == wanted))
        .map(|(id, _)| id)
        .collect();
    if changed.is_empty() {
        return Ok(());
    }
    tx.flush().await?;
    let rows = tx
        .query(
            "SELECT c.name FROM res_company c WHERE c.id = ANY($1::int8[]) AND EXISTS ( \
                 SELECT 1 FROM res_company b JOIN account_move_line l ON l.company_id = b.id \
                 WHERE b.id = c.id OR b.parent_path LIKE c.parent_path || '%') \
             ORDER BY c.id LIMIT 1",
            &[&changed],
        )
        .await?;
    let Some(row) = rows.first() else {
        return Ok(());
    };
    let name: String = row.try_get(0).map_err(|e| Error::db(e.to_string()))?;
    Err(Error::validation(format!(
        "{name} already has journal entries, drafts included, and their amounts are in its \
         current currency, so the currency can no longer change. Record business in another \
         currency on the documents themselves; for books in another currency, create a new company."
    ))
    .with_fields(["currency_id"]))
}
/// Called by account's existing company create override before the first mutation.
pub(crate) async fn prepare_create(
    records: &Records,
    tx: &mut Transaction,
    vals: &RawVals,
) -> Result<()> {
    validate_scalars(vals)?;
    if touches_configuration(vals) {
        targets_readable(records, tx, vals).await?;
    }
    Ok(())
}

/// Reverse side of the company fields: membership edits cannot strand configured references.
pub(crate) async fn check_accounts(tx: &mut Transaction, ids: &[i64]) -> Result<()> {
    if ids.is_empty() {
        return Ok(());
    }
    tx.flush().await?;
    // Identifiers come only from this module's closed field list; record ids remain parameters.
    let columns = ACCOUNT_FIELDS
        .iter()
        .map(|field| format!("(c.{field})"))
        .collect::<Vec<_>>()
        .join(",");
    let rows=tx.query(&format!("SELECT 1 FROM res_company c CROSS JOIN LATERAL (VALUES {columns}) AS configured(target) \
        WHERE configured.target = ANY($1::int8[]) AND NOT EXISTS (SELECT 1 FROM account_account_res_company_rel r \
        JOIN res_company owner ON owner.id=r.res_company_id WHERE r.account_account_id=configured.target \
        AND c.parent_path LIKE owner.parent_path || '%') LIMIT 1"),&[&ids]).await?;
    if rows.is_empty() {
        Ok(())
    } else {
        Err(Error::validation(
            "An account used by company accounting configuration must remain available to that company.",
        ))
    }
}
/// Reverse side of the journal fields, with a generic refusal that discloses no hidden company.
pub(crate) async fn check_journals(tx: &mut Transaction, ids: &[i64]) -> Result<()> {
    if ids.is_empty() {
        return Ok(());
    }
    tx.flush().await?;
    let columns = JOURNAL_FIELDS
        .iter()
        .map(|field| format!("(c.{field})"))
        .collect::<Vec<_>>()
        .join(",");
    let rows=tx.query(&format!("SELECT 1 FROM res_company c CROSS JOIN LATERAL (VALUES {columns}) AS configured(target) \
        WHERE configured.target = ANY($1::int8[]) AND NOT EXISTS (SELECT 1 FROM account_journal j \
        JOIN res_company owner ON owner.id=j.company_id WHERE j.id=configured.target \
        AND c.parent_path LIKE owner.parent_path || '%') LIMIT 1"),&[&ids]).await?;
    if rows.is_empty() {
        Ok(())
    } else {
        Err(Error::validation(
            "A journal used by company accounting configuration must remain available to that company.",
        ))
    }
}
