// SPDX-License-Identifier: MIT OR Apache-2.0
//! The invoices and bills that one bank transaction settles, as counterparts of its entry.
use super::{db, display_name};
use erp_sdk::{Operation, prelude::*};
use std::collections::{BTreeMap, BTreeSet};

/// One counterpart of the bank item: its amount in the currency of the bank and the open items
/// it settles.
pub(super) struct Offset {
    pub account: i64,
    pub partner: Option<i64>,
    pub amount: Decimal,
    pub settles: Vec<i64>,
}

/// The transaction that settles the documents.
pub(super) struct Transfer {
    pub amount: Decimal,
    pub company: i64,
    pub currency: i64,
    pub company_currency: i64,
    pub partner: Option<i64>,
    pub difference_account: Option<i64>,
}

/// Without a difference account the documents of one partner take the whole amount: the rest of
/// a document stays open, or the rest of the payment stays open for the partner. Otherwise every
/// document is settled in full and the rest goes to the difference account.
pub(super) async fn offsets(
    tx: &mut Transaction,
    env: &Env,
    documents: &[i64],
    transfer: &Transfer,
) -> Result<Vec<Offset>> {
    let moves = env
        .records("account.move")?
        .browse(documents.iter().copied())?;
    moves.check_access(tx, Operation::Read).await?;
    tx.query(
        "SELECT id FROM account_move WHERE id = ANY($1::int8[]) ORDER BY id FOR UPDATE",
        &[&documents],
    )
    .await?;
    // an item can be open in its own currency only; just a transfer in that currency settles it
    let rows = tx
        .query(
            "SELECT l.id::int8, l.account_id::int8, l.partner_id::int8, \
                    m.state::text, m.company_id::int8, l.currency_id::int8, \
                    COALESCE(NULLIF(COALESCE(o.amount_residual, l.balance), 0), \
                             o.amount_residual_currency, l.amount_currency), \
                    COALESCE(o.amount_residual_currency, l.amount_currency), m.id::int8 \
             FROM account_move_line l \
             JOIN account_move m ON m.id = l.move_id \
             LEFT JOIN account_open_item o ON o.line_id = l.id \
             WHERE l.move_id = ANY($1::int8[]) AND l.display_type = 'payment_term' \
               AND l.full_reconcile_id IS NULL \
               AND (COALESCE(o.amount_residual, l.balance) <> 0 \
                    OR (l.currency_id = $2 \
                        AND COALESCE(o.amount_residual_currency, l.amount_currency) <> 0)) \
             ORDER BY l.id",
            &[&documents, &transfer.currency],
        )
        .await?;
    let mut open = BTreeSet::new();
    let mut opposed = false;
    let mut same_currency = true;
    let mut groups: BTreeMap<(i64, Option<i64>), (Decimal, Vec<i64>)> = BTreeMap::new();
    for row in &rows {
        if row.try_get::<_, String>(3).map_err(db)? != "posted" {
            return Err(Error::user(
                "Only posted invoices or bills can be matched on a bank statement line.",
            ));
        }
        if row.try_get::<_, i64>(4).map_err(db)? != transfer.company {
            return Err(Error::user(
                "The matched invoice or bill belongs to another company.",
            ));
        }
        let currency: i64 = row.try_get(5).map_err(db)?;
        if currency != transfer.currency {
            same_currency = false;
            if currency != transfer.company_currency
                && transfer.currency != transfer.company_currency
            {
                return Err(Error::user(
                    "The matched invoice/bill currency does not match this bank journal currency.",
                ));
            }
        }
        let residual: Decimal = row.try_get(6).map_err(db)?;
        opposed |= residual.is_sign_positive() == transfer.amount.is_sign_positive();
        open.insert(row.try_get::<_, i64>(8).map_err(db)?);
        let group = groups
            .entry((
                row.try_get(1).map_err(db)?,
                row.try_get::<_, Option<i64>>(2).map_err(db)?,
            ))
            .or_default();
        group.0 += row.try_get::<_, Decimal>(7).map_err(db)?;
        group.1.push(row.try_get(0).map_err(db)?);
    }
    if let Some(&settled) = documents.iter().find(|id| !open.contains(*id)) {
        let name = display_name(tx, &env.records("account.move")?.browse([settled])?).await?;
        return Err(Error::user(format!(
            "{name} has no open receivable or payable amount left. Remove it from this transaction."
        )));
    }

    if groups.len() == 1 && transfer.difference_account.is_none() {
        if !opposed {
            return Err(wrong_direction());
        }
        return Ok(groups
            .into_iter()
            .map(|((account, partner), (_, settles))| Offset {
                account,
                partner: transfer.partner.or(partner),
                amount: -transfer.amount,
                settles,
            })
            .collect());
    }

    if !same_currency {
        return Err(Error::user(
            "Documents of several partners, or with a Difference Account, must use the currency of the bank journal. Match a document in another currency on its own.",
        ));
    }
    let total: Decimal = groups.values().map(|(residual, _)| *residual).sum();
    if !total.is_zero() && total.is_sign_positive() != transfer.amount.is_sign_positive() {
        return Err(wrong_direction());
    }
    let rest = total - transfer.amount;
    let mut offsets = Vec::with_capacity(groups.len() + 1);
    for ((account, partner), (residual, settles)) in groups {
        if residual.is_zero() {
            return Err(Error::user(
                "The chosen documents of one partner offset each other completely. Match them with each other first and remove them from this transaction.",
            ));
        }
        offsets.push(Offset {
            account,
            partner,
            amount: -residual,
            settles,
        });
    }
    if !rest.is_zero() {
        let Some(account) = transfer.difference_account else {
            return Err(Error::user(format!(
                "The open amounts of the chosen documents add up to {}, but the transaction is {}. Choose a Difference Account for the rest, or change the documents.",
                total, transfer.amount
            )));
        };
        offsets.push(Offset {
            account,
            partner: transfer.partner,
            amount: rest,
            settles: Vec::new(),
        });
    }
    Ok(offsets)
}

fn wrong_direction() -> Error {
    Error::user(
        "The bank statement line sign does not oppose the matched invoice/bill balance (check inflow vs outflow).",
    )
}
