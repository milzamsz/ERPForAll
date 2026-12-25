// SPDX-License-Identifier: MIT OR Apache-2.0
//! Confirming the draft of a payment request: the document, its payment and their match are booked
//! together or not at all.

use super::*;

/// A document that this module posts in the running transaction.
struct Confirmed;

/// Refuses drafts of a payment request that are posted in another way than by [`confirm`].
pub(crate) async fn check_posting(tx: &mut Transaction, moves: &[i64]) -> Result<()> {
    let confirmed = tx.scoped_ids::<Confirmed>();
    let made: Vec<i64> = tx
        .query(
            "SELECT id FROM account_move
             WHERE id=ANY($1::bigint[]) AND payment_request_id IS NOT NULL",
            &[&moves],
        )
        .await?
        .iter()
        .map(|row| row.try_get(0).map_err(db))
        .collect::<Result<_>>()?;
    if made.iter().all(|id| confirmed.binary_search(id).is_ok()) {
        return Ok(());
    }
    Err(Error::user(
        "This document belongs to a payment request. Confirm it on its own, so that its payment is booked with it.",
    ))
}

/// The day on which the undo among `moves` is booked. Its draft has the day of the payment, which
/// gives the original values.
pub(crate) async fn undo_dates(tx: &mut Transaction, moves: &[i64]) -> Result<BTreeMap<i64, Date>> {
    tx.query(
        "SELECT id, request_undo_date FROM account_move
         WHERE id=ANY($1::bigint[]) AND request_undo_date IS NOT NULL",
        &[&moves],
    )
    .await?
    .iter()
    .map(|row| Ok((row.try_get(0).map_err(db)?, row.try_get(1).map_err(db)?)))
    .collect()
}

/// Gives the posted credit notes among `moves` the day of the undo, and checks that they reverse the
/// original values.
pub(crate) async fn undone(tx: &mut Transaction, moves: &[i64]) -> Result<()> {
    if moves.is_empty() {
        return Ok(());
    }
    tx.execute(
        "UPDATE account_move SET invoice_date=date WHERE id=ANY($1::bigint[])",
        &[&moves],
    )
    .await?;
    // the advance no longer waits for anything, such as the tax invoice of its vendor
    tx.execute(
        "UPDATE account_move m SET request_undone=true FROM account_move_line c
         JOIN account_move_line o ON o.id=c.analytic_reversal_line_id
         WHERE c.move_id=ANY($1::bigint[]) AND m.id=o.move_id",
        &[&moves],
    )
    .await?;
    tx.invalidate_model("account.move", Some(&["request_undone"]))
        .await?;
    // the difference between the rates of the taxes is a gain on one side and a loss on the other
    let changed = tx
        .query(
            "SELECT 1 FROM (
                SELECT DISTINCT c.move_id AS credit, o.move_id AS original FROM account_move_line c
                JOIN account_move_line o ON o.id=c.analytic_reversal_line_id
                WHERE c.move_id=ANY($1::bigint[])
             ) p JOIN account_move_line l ON l.move_id IN (p.credit, p.original)
             GROUP BY p.credit,
                 CASE WHEN l.display_type='tax_exchange' THEN 0 ELSE l.account_id END
             HAVING SUM(l.balance)<>0 OR SUM(l.amount_currency)<>0 LIMIT 1",
            &[&moves],
        )
        .await?;
    if changed.is_empty() {
        return Ok(());
    }
    Err(Error::user(
        "The rates or taxes of the day of the payment were changed since, so this advance cannot be undone at its original value. Ask your accountant to correct it.",
    ))
}

/// What [`confirm`] reads of the draft, under its lock.
struct Draft {
    company: i64,
    currency: i64,
    partner: Option<i64>,
    sale: bool,
    date: Date,
    invoice_date: Option<Date>,
    tax_date: Date,
    taxed: bool,
    total: Decimal,
    memo: String,
    paid: Option<Date>,
    journal: Option<i64>,
    method: Option<i64>,
    undo: Option<Date>,
    request: i64,
    item: Option<i64>,
}

async fn read(tx: &mut Transaction, id: i64) -> Result<Option<Draft>> {
    tx.flush().await?;
    let rows = tx
        .query(
            "SELECT m.company_id, m.currency_id, COALESCE(p.commercial_partner_id, p.id),
                    m.move_type='out_invoice', m.date, m.invoice_date,
                    COALESCE(m.tax_date, m.invoice_date, m.date),
                    EXISTS (SELECT 1 FROM account_move_line l
                            JOIN account_move_line_account_tax_rel r ON r.account_move_line_id=l.id
                            WHERE l.move_id=m.id),
                    m.amount_total, COALESCE(q.name, ''), m.request_payment_date,
                    m.request_journal_id, m.request_method_line_id, m.request_undo_date,
                    q.id, m.request_item_id
             FROM account_move m JOIN account_payment_request q ON q.id=m.payment_request_id
             LEFT JOIN res_partner p ON p.id=m.partner_id
             WHERE m.id=$1 AND m.state='draft' FOR UPDATE OF m",
            &[&id],
        )
        .await?;
    let Some(row) = rows.first() else {
        return Ok(None);
    };
    Ok(Some(Draft {
        company: row.try_get(0).map_err(db)?,
        currency: row.try_get(1).map_err(db)?,
        partner: row.try_get(2).map_err(db)?,
        sale: row.try_get(3).map_err(db)?,
        date: row.try_get(4).map_err(db)?,
        invoice_date: row.try_get(5).map_err(db)?,
        tax_date: row.try_get(6).map_err(db)?,
        taxed: row.try_get(7).map_err(db)?,
        total: row.try_get(8).map_err(db)?,
        memo: row.try_get(9).map_err(db)?,
        paid: row.try_get(10).map_err(db)?,
        journal: row.try_get(11).map_err(db)?,
        method: row.try_get(12).map_err(db)?,
        undo: row.try_get(13).map_err(db)?,
        request: row.try_get(14).map_err(db)?,
        item: row.try_get(15).map_err(db)?,
    }))
}

/// Posts the drafts of payment requests among `moves`, each with its payment. Returns whether they
/// were such drafts: the caller posts all others.
///
/// # Errors
///
/// `UserError` when a draft no longer fits its payment, and every refusal of the posting, the
/// payment and the match. Nothing is booked then.
pub(crate) async fn confirm(tx: &mut Transaction, moves: &Records) -> Result<bool> {
    tx.flush().await?;
    let made = tx
        .query(
            "SELECT 1 FROM account_move WHERE id=ANY($1::bigint[]) AND state='draft'
             AND payment_request_id IS NOT NULL LIMIT 1",
            &[&moves.ids()],
        )
        .await?;
    if made.is_empty() {
        return Ok(false);
    }
    if moves.len() != 1 {
        return Err(Error::user(
            "Confirm the documents of payment requests one at a time.",
        ));
    }
    moves.check_access(tx, Operation::Write).await?;
    let id = moves.int()?;
    tx.savepoint(async |tx| {
        let draft = read(tx, id).await?.ok_or_else(|| {
            Error::conflict("This document changed while it was confirmed. Open it again.")
        })?;
        if draft.undo.is_none() {
            check(tx, moves, &draft).await?;
        } else {
            undo::check_again(tx, moves.env(), id).await?;
        }
        tx.mark_scoped_id::<Confirmed>(id);
        crate::moves::post::submit(tx, moves, draft.item.is_some()).await?;
        tx.flush().await?;
        if moves.cell(tx, "state").await? != Cell::Str("posted".into()) {
            // the approval rules wait for a reviewer; confirming it again continues
            return Ok(());
        }
        if draft.undo.is_none() && draft.paid.is_some() {
            pay(tx, moves, &draft).await?;
        }
        refresh_moves(tx, &[id]).await
    })
    .await?;
    Ok(true)
}

/// The draft can be edited, for instance for the tax invoice of a vendor, and it can wait for
/// approval while its request changes. What decides about its rate, its month and its amounts has to
/// be that of the payment still.
async fn check(tx: &mut Transaction, moves: &Records, draft: &Draft) -> Result<()> {
    let request = moves
        .env()
        .records("account.payment.request")?
        .browse([draft.request])?;
    lock(tx, &request).await?;
    let kept = moves.cell(tx, "request_split").await?;
    let same = matches!(&kept, Cell::Json(kept) if **kept == split(tx, moves.int()?).await?);
    let due = match draft.paid {
        Some(paid) => {
            prepare::check_claim(tx, &request, paid).await?;
            None
        }
        None => Some(prepare::unconditional(tx, &request).await?),
    };
    if !same || due.is_some_and(|due| draft.date != due || draft.invoice_date != Some(due)) {
        return Err(Error::user(
            "The amounts or the date of this draft are no longer those that were prepared. Cancel it and prepare it again.",
        ));
    }
    if let Some(paid) = draft.paid {
        if draft.date != paid || (draft.sale && draft.invoice_date != Some(paid)) {
            return Err(Error::user(format!(
                "This advance is dated on its payment day {paid}. Cancel the draft and prepare the payment again for another day."
            )));
        }
        let today = erp_addon_base::company_calendar::business_date(tx, draft.company).await?;
        if paid > today {
            return Err(Error::user(format!(
                "The payment day {paid} has not come yet. Confirm the advance when the money has moved."
            )));
        }
    }
    if draft.taxed {
        crate::moves::post::refuse_locked_tax_dates(
            tx,
            moves.env(),
            &[(draft.company, draft.tax_date)],
        )
        .await?;
    }
    Ok(())
}

/// Books the payment of the posted document and matches both.
async fn pay(tx: &mut Transaction, document: &Records, draft: &Draft) -> Result<()> {
    let terms = tx
        .query(
            "SELECT id, account_id FROM account_move_line
             WHERE move_id=$1 AND display_type='payment_term' ORDER BY id",
            &[&document.int()?],
        )
        .await?;
    let mut items = Vec::new();
    let mut account = None;
    for row in &terms {
        items.push(row.try_get::<_, i64>(0).map_err(db)?);
        account = Some(row.try_get::<_, i64>(1).map_err(db)?);
    }
    let account =
        account.ok_or_else(|| Error::invariant("The advance has no receivable or payable."))?;
    let env = document.env().with_company(draft.company)?;
    let lines = env.records("account.move.line")?;
    if let Some(item) = draft.item {
        let request = env
            .records("account.payment.request")?
            .browse([draft.request])?;
        let source = source::read(tx, &request, item).await?;
        if source.account != account || source.open < draft.total || Some(source.date) != draft.paid
        {
            return Err(Error::user(
                "The booked money changed or is on another account than this advance. Cancel the draft and prepare the payment again.",
            ));
        }
        items.push(item);
        return crate::reconcile::reconcile_lines(tx, &lines.browse(items)?).await;
    }
    let (Some(date), Some(journal), Some(method)) = (draft.paid, draft.journal, draft.method)
    else {
        return Err(Error::user(
            "The payment journal or method of this draft was deleted. Cancel the draft and prepare the payment again.",
        ));
    };
    let mut vals = RawVals::new()
        .set_cell("date", Cell::Date(date))
        .set_cell("company_id", Cell::Id(draft.company))
        .set_cell("currency_id", Cell::Id(draft.currency))
        .set_cell("journal_id", Cell::Id(journal))
        .set_cell("payment_method_line_id", Cell::Id(method))
        .set_cell("amount", Cell::Decimal(draft.total))
        .set_cell(
            "payment_type",
            Cell::Str(if draft.sale { "inbound" } else { "outbound" }.into()),
        )
        .set_cell(
            "partner_type",
            Cell::Str(if draft.sale { "customer" } else { "supplier" }.into()),
        )
        .set_cell("destination_account_id", Cell::Id(account))
        .set_cell("memo", Cell::Str(draft.memo.as_str().into()));
    if let Some(partner) = draft.partner {
        vals.insert("partner_id".into(), Cell::Id(partner));
    }
    let payment = env
        .records("account.payment")?
        .create(tx, vec![vals])
        .await?;
    crate::payment::post_payments(tx, &payment).await?;
    for row in tx
        .query(
            "SELECT l.id FROM account_move_line l JOIN account_payment p ON p.move_id=l.move_id
             WHERE p.id=$1 AND l.account_id=$2",
            &[&payment.int()?, &account],
        )
        .await?
    {
        items.push(row.try_get(0).map_err(db)?);
    }
    crate::reconcile::reconcile_lines(tx, &lines.browse(items)?).await
}

/// Refuses to remove the match of a confirmed advance: it would leave an advance nobody paid.
pub(crate) async fn refuse_unmatching(tx: &mut Transaction, matches: &[i64]) -> Result<()> {
    let held = tx
        .query(
            "SELECT m.name FROM account_partial_reconcile p
             JOIN account_move_line l ON l.id IN (p.debit_move_id, p.credit_move_id)
             JOIN account_move m ON m.id=l.move_id
             WHERE p.id=ANY($1::bigint[]) AND m.payment_request_id IS NOT NULL
               AND m.request_payment_date IS NOT NULL AND m.request_undo_date IS NULL
             ORDER BY m.id LIMIT 1",
            &[&matches],
        )
        .await?;
    let Some(row) = held.first() else {
        return Ok(());
    };
    let name: Option<String> = row.try_get(0).map_err(db)?;
    Err(Error::user(format!(
        "The advance {} exists because of this payment. Use Undo Payment on it instead.",
        name.unwrap_or_default()
    )))
}

#[methods(AccountMove, addon = "account")]
impl AccountMove {
    /// Notes that the vendor's tax invoice of a paid advance has arrived. The amounts stay.
    ///
    /// # Errors
    ///
    /// `UserError` for another document than a confirmed advance to a vendor.
    #[method]
    #[rpc(effect = write)]
    pub async fn action_tax_invoice_arrived(
        this: &RecordSet<AccountMove>,
        tx: &mut Transaction,
    ) -> Result<()> {
        let bill = this.as_records().ensure_one()?;
        bill.check_access(tx, Operation::Write).await?;
        let fits = bill.cell(tx, "state").await? == Cell::Str("posted".into())
            && bill.cell(tx, "move_type").await? == Cell::Str("in_invoice".into())
            && bill.cell(tx, "request_payment_date").await? != Cell::Null;
        if !fits {
            return Err(Error::user(
                "Only a confirmed advance to a vendor waits for its tax invoice.",
            ));
        }
        bill.write_base(
            tx,
            RawVals::new().set_cell("tax_invoice_received", Cell::Bool(true)),
        )
        .await
    }
}
