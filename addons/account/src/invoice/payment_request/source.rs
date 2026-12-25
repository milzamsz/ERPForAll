// SPDX-License-Identifier: MIT OR Apache-2.0
//! Money that was booked before its advance: a payment, a bank transaction, or what an undo left on
//! the account of the partner. Its day is the day of the payment, also when a lock date moved the
//! entry.

use super::*;

/// An open item that can pay for an advance.
pub(super) struct Source {
    /// The day the money moved.
    pub date: Date,
    pub account: i64,
    /// What is still open, without sign, in the currency of the request.
    pub open: Decimal,
}

/// Reads `item` for `request`.
///
/// # Errors
///
/// `UserError` for an item that is not money from or to the partner of the request.
pub(super) async fn read(tx: &mut Transaction, request: &Records, item: i64) -> Result<Source> {
    let line = request.env().records("account.move.line")?.browse([item])?;
    line.check_access(tx, Operation::Write).await?;
    tx.flush().await?;
    let rows = tx
        .query(
            "SELECT COALESCE(pay.date, bank.date, CASE WHEN m.request_undo_date IS NOT NULL
                             THEN m.request_payment_date END),
                    l.account_id,
                    CASE WHEN l.currency_id=c.currency_id THEN COALESCE(o.amount_residual, l.balance)
                         ELSE COALESCE(o.amount_residual_currency, l.amount_currency) END
                        * CASE WHEN r.customer THEN -1 ELSE 1 END,
                    l.parent_state='posted' AND l.full_reconcile_id IS NULL
                        AND l.company_id=r.company_id AND l.currency_id=r.currency_id
                        AND a.account_type=CASE WHEN r.customer THEN 'asset_receivable'
                                                ELSE 'liability_payable' END
                        AND COALESCE(p.commercial_partner_id, p.id)
                            =COALESCE(q.commercial_partner_id, q.id)
             FROM account_payment_request r JOIN account_move_line l ON l.id=$2
             JOIN account_move m ON m.id=l.move_id
             JOIN account_account a ON a.id=l.account_id
             JOIN res_company c ON c.id=l.company_id
             JOIN res_partner q ON q.id=r.partner_id
             LEFT JOIN res_partner p ON p.id=l.partner_id
             LEFT JOIN account_open_item o ON o.line_id=l.id
             LEFT JOIN account_payment pay ON pay.move_id=m.id
             LEFT JOIN account_bank_statement_line bank ON bank.move_id=m.id
             WHERE r.id=$1",
            &[&request.int()?, &item],
        )
        .await?;
    let row = rows
        .first()
        .ok_or_else(|| Error::missing("The booked money no longer exists."))?;
    let open: Decimal = row.try_get(2).map_err(db)?;
    let fits: bool = row
        .try_get::<_, Option<bool>>(3)
        .map_err(db)?
        .unwrap_or_default();
    let (Some(date), true, true) = (
        row.try_get::<_, Option<Date>>(0).map_err(db)?,
        fits,
        open > Decimal::ZERO,
    ) else {
        return Err(Error::user(
            "Choose an open payment or bank transaction of the same partner, company and currency, on the receivable or payable account.",
        ));
    };
    Ok(Source {
        date,
        account: row.try_get(1).map_err(db)?,
        open,
    })
}
