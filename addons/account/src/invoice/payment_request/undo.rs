// SPDX-License-Identifier: MIT OR Apache-2.0
//! Undoing the advance of a payment that was booked on the wrong request or that the bank returned.
//! A credit note takes the advance back at its original values and leaves the money open on the
//! account of the partner. The bank, the payment and their matches stay as they are.

use super::*;

/// `account.payment.request.undo`: the day and reason of an undo.
#[model(
    name = "account.payment.request.undo",
    description = "Undo Advance Payment",
    kind = "transient",
    transient_max_age_seconds = 3600,
    company_access = direct(field = "company_id", branch = "exact", empty = "deny")
)]
pub struct UndoAdvancePayment {
    /// The advance.
    #[field(
        many2one,
        comodel = "account.move",
        required = true,
        ondelete = "cascade",
        string = "Advance"
    )]
    pub move_id: Option<RecId>,
    /// Its company.
    #[field(
        many2one,
        comodel = "res.company",
        related = "move_id.company_id",
        store = true,
        string = "Company"
    )]
    pub company_id: Option<RecId>,
    /// The accounting date of the credit note.
    #[field(date, required = true, string = "Date")]
    pub date: Option<Date>,
    /// Why, for the reference of the credit note.
    #[field(char, required = true, string = "Reason")]
    pub reason: Option<Arc<str>>,
}

#[methods(UndoAdvancePayment, addon = "account")]
impl UndoAdvancePayment {
    /// Posts the credit note and opens it.
    ///
    /// # Errors
    ///
    /// `UserError` when a part of the advance was used or refunded, or when its tax month is locked.
    #[method]
    #[rpc(effect = write)]
    pub async fn action_undo(
        this: &RecordSet<UndoAdvancePayment>,
        tx: &mut Transaction,
    ) -> Result<Value> {
        let wizard = this.ensure_one()?;
        wizard
            .as_records()
            .check_access(tx, Operation::Write)
            .await?;
        let date = wizard
            .get(tx, UndoAdvancePayment::DATE)
            .await?
            .ok_or_else(|| Error::user("Enter the date of the credit note."))?;
        let reason = wizard
            .get(tx, UndoAdvancePayment::REASON)
            .await?
            .filter(|reason| !reason.trim().is_empty())
            .ok_or_else(|| Error::user("Enter the reason."))?;
        let advance = of_dialog(tx, wizard.as_records(), "move_id").await?;
        let advance = advance.ensure_one()?;
        advance.check_access(tx, Operation::Write).await?;
        let credit = tx
            .savepoint(async |tx| {
                wizard.as_records().unlink(tx).await?;
                undo(tx, advance, date, &reason).await
            })
            .await?;
        open_document(tx, credit).await
    }
}

fn partly_used() -> Error {
    Error::user(
        "A part of this advance is already deducted, credited or refunded, also on a draft. Money that comes back later is booked as an open amount of the partner.",
    )
}

/// The draft of an undo can wait for approval while the advance is used or its tax month is closed.
pub(super) async fn check_again(tx: &mut Transaction, env: &Env, credit: i64) -> Result<()> {
    let rows = tx
        .query(
            "SELECT DISTINCT m.id, m.company_id, COALESCE(m.tax_date, m.invoice_date, m.date),
                    EXISTS (SELECT 1 FROM account_move_line t
                            JOIN account_move_line_account_tax_rel r ON r.account_move_line_id=t.id
                            WHERE t.move_id=m.id),
                    EXISTS (SELECT 1 FROM account_move_line l JOIN account_move u ON u.id=l.move_id
                            WHERE l.advance_move_id=m.id AND l.move_id<>$1
                              AND u.state IN ('draft','posted'))
             FROM account_move_line c JOIN account_move_line o ON o.id=c.analytic_reversal_line_id
             JOIN account_move m ON m.id=o.move_id
             WHERE c.move_id=$1",
            &[&credit],
        )
        .await?;
    for row in rows {
        if row.try_get(4).map_err(db)? {
            return Err(partly_used());
        }
        if row.try_get(3).map_err(db)? {
            open_tax_month(
                tx,
                env,
                row.try_get(1).map_err(db)?,
                row.try_get(2).map_err(db)?,
            )
            .await?;
        }
    }
    Ok(())
}

/// The money of an undone advance is used again for its first day, so the tax return of that day has
/// to be open.
async fn open_tax_month(
    tx: &mut Transaction,
    env: &Env,
    company: i64,
    tax_date: Date,
) -> Result<()> {
    crate::moves::post::refuse_locked_tax_dates(tx, env, &[(company, tax_date)])
        .await
        .map_err(|error| {
            Error::user(format!(
                "This advance counts on a tax return that is closed, so the money could not be used again for its first day. Ask your accountant to correct it. {error}"
            ))
        })
}

async fn undo(tx: &mut Transaction, advance: &Records, date: Date, reason: &str) -> Result<i64> {
    let id = advance.int()?;
    for request in of_moves(tx, &[id]).await? {
        let request = advance
            .env()
            .records("account.payment.request")?
            .browse([request])?;
        lock(tx, &request).await?;
    }
    let rows = tx
        .query(
            "SELECT m.payment_request_id, m.request_payment_date, m.company_id,
                    COALESCE(m.tax_date, m.invoice_date, m.date),
                    EXISTS (SELECT 1 FROM account_move_line l
                            JOIN account_move_line_account_tax_rel r ON r.account_move_line_id=l.id
                            WHERE l.move_id=m.id),
                    EXISTS (SELECT 1 FROM account_move_line l JOIN account_move u ON u.id=l.move_id
                            WHERE l.advance_move_id=m.id AND u.state IN ('draft','posted')),
                    EXISTS (SELECT 1 FROM account_move_line l
                            JOIN account_move_line o ON o.id=l.analytic_reversal_line_id
                            JOIN account_move u ON u.id=l.move_id
                            WHERE o.move_id=m.id AND u.state IN ('draft','posted')),
                    COALESCE(m.tax_date, m.invoice_date, m.date) > $2::date OR m.date > $2::date
             FROM account_move m
             WHERE m.id=$1 AND m.state='posted' AND m.request_payment_date IS NOT NULL
               AND m.request_undo_date IS NULL AND m.payment_request_id IS NOT NULL
             FOR UPDATE OF m",
            &[&id, &date],
        )
        .await?;
    let Some(row) = rows.first() else {
        return Err(Error::user(
            "Only a confirmed advance of a payment request can be undone.",
        ));
    };
    let request: i64 = row.try_get(0).map_err(db)?;
    let paid: Date = row.try_get(1).map_err(db)?;
    let company: i64 = row.try_get(2).map_err(db)?;
    let tax_date: Date = row.try_get(3).map_err(db)?;
    if row.try_get::<_, bool>(5).map_err(db)? || row.try_get::<_, bool>(6).map_err(db)? {
        return Err(partly_used());
    }
    if row.try_get::<_, bool>(7).map_err(db)? {
        return Err(Error::user(
            "Date the credit note on or after the accounting and tax date of the advance.",
        ));
    }
    if row.try_get::<_, bool>(4).map_err(db)? {
        open_tax_month(tx, advance.env(), company, tax_date).await?;
    }
    // dated as the payment, so that every amount takes its original rate; posting books it on `date`
    let credit =
        crate::moves::post::reverse_move_with_options(tx, advance, Some(paid), None, Some(reason))
            .await?;
    let draft = advance.env().records("account.move")?.browse([credit])?;
    draft
        .write(tx, RawVals::new().set_cell("tax_date", Cell::Date(date)))
        .await?;
    let vals = RawVals::new()
        .set_cell("payment_request_id", Cell::Id(request))
        .set_cell("request_payment_date", Cell::Date(paid))
        .set_cell("request_undo_date", Cell::Date(date));
    stamp(tx, &draft, vals).await?;
    draft.call::<_, ()>(tx, "action_post", ()).await?;
    refresh(tx, &[request]).await?;
    Ok(credit)
}

#[methods(AccountMove, addon = "account")]
impl AccountMove {
    /// Opens the dialog that undoes a confirmed advance.
    #[method]
    #[rpc(effect = read)]
    pub async fn action_open_undo_payment(
        this: &RecordSet<AccountMove>,
        tx: &mut Transaction,
    ) -> Result<Value> {
        let advance = this.as_records().ensure_one()?;
        advance.check_access(tx, Operation::Write).await?;
        let today = today(tx, advance).await?;
        Ok(Value::Json(Arc::new(json!({
            "type": "ir.actions.act_window",
            "name": "Undo Payment",
            "res_model": "account.payment.request.undo",
            "target": "new",
            "views": [[false, "form"]],
            "context": {
                "default_move_id": advance.int()?,
                "default_date": today.to_string(),
            },
        }))))
    }
}
