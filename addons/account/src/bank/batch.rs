// SPDX-License-Identifier: MIT OR Apache-2.0
//! Match each original payment clearing item against its own item on one bank transaction: the
//! payments of a sent batch, or one payment on its own.
use super::{Offset, db, display_name, reconcile_lines, refresh_statement_totals};
use erp_sdk::{Operation, prelude::*};
use std::collections::BTreeSet;

/// Posting owns these links. They survive unmatching so a retry can use exactly the same journal items.
#[model(name="account.bank.batch.item",description="Bank Deposit Payment Match",rec_name="payment_id",log_access=false,
    company_access=parent(edge="statement_line_id"),
    constraints=[
        ("_payment","UNIQUE(payment_id)","A payment already belongs to a posted batch deposit."),
        ("_debit","UNIQUE(payment_item_id)","A payment clearing item already has a deposit."),
        ("_credit","UNIQUE(deposit_item_id)","A deposit item already has a payment.")
    ])]
struct DepositItem {
    #[field(
        many2one,
        comodel = "account.bank.statement.line",
        required = true,
        ondelete = "restrict",
        index = true
    )]
    statement_line_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "account.payment",
        required = true,
        ondelete = "restrict"
    )]
    payment_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "account.move.line",
        required = true,
        ondelete = "restrict"
    )]
    payment_item_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "account.move.line",
        required = true,
        ondelete = "restrict"
    )]
    deposit_item_id: Option<RecId>,
}

struct ClearingItem {
    payment: i64,
    journal_item: i64,
    account: i64,
    partner: Option<i64>,
    amount: Decimal,
}

/// The registered payments that a bank transaction carries out.
#[derive(Clone, Copy)]
pub(super) enum Source {
    Batch(i64),
    Payment(i64),
}

/// The direction of the payments that a transaction of `amount` can carry out.
fn direction(amount: Decimal) -> &'static str {
    if amount.is_sign_negative() {
        "outbound"
    } else {
        "inbound"
    }
}

pub(super) struct Deposit {
    batch: Option<Records>,
    items: Vec<ClearingItem>,
}

async fn sent(
    tx: &mut Transaction,
    line: &Records,
    id: i64,
    direction: &'static str,
) -> Result<Records> {
    let batch = line.env().records("account.batch.payment")?.browse([id])?;
    batch.check_access(tx, Operation::Write).await?;
    batch.lock_for_update(tx, false).await?;
    if batch.cell(tx, "batch_type").await? != Cell::Str(direction.into())
        || batch.cell(tx, "state").await? != Cell::Str("sent".into())
        || batch.cell(tx, "company_id").await? != line.cell(tx, "company_id").await?
        || batch.cell(tx, "journal_id").await? != line.cell(tx, "journal_id").await?
    {
        return Err(Error::user(format!(
            "Choose a sent {direction} batch from this bank journal and company."
        )));
    }
    Ok(batch)
}

/// The batch and its payments. Check every actual member, including any that record rules exclude
/// from relation pickers.
async fn members(
    tx: &mut Transaction,
    line: &Records,
    source: Source,
    direction: &'static str,
) -> Result<(Option<Records>, Records)> {
    let env = line.env();
    if !env.su()
        && !tx
            .has_group(env, crate::reconcile::RECONCILER_GROUP)
            .await?
    {
        return Err(Error::access(
            "Only accounting users can match payments with the bank.",
        ));
    }
    let (batch, rows) = match source {
        Source::Batch(id) => (
            Some(sent(tx, line, id, direction).await?),
            tx.query(
                "SELECT id FROM account_payment WHERE batch_payment_id=$1 ORDER BY id FOR UPDATE",
                &[&id],
            )
            .await?,
        ),
        Source::Payment(id) => (
            None,
            tx.query(
                "SELECT id FROM account_payment WHERE id=$1 FOR UPDATE",
                &[&id],
            )
            .await?,
        ),
    };
    let ids = rows
        .iter()
        .map(|r| r.try_get::<_, i64>(0).map_err(db))
        .collect::<Result<Vec<_>>>()?;
    let payments = env.records("account.payment")?.browse(ids)?;
    payments.check_access(tx, Operation::Write).await?;
    if batch.is_none() {
        let group = payments.related(tx, "batch_payment_id").await?;
        if !group.is_empty() {
            return Err(Error::user(format!(
                "This payment is part of {}. Match the batch instead, or remove the payment from it first.",
                display_name(tx, &group).await?
            )));
        }
    }
    Ok((batch, payments))
}

pub(super) async fn prepare(
    tx: &mut Transaction,
    line: &Records,
    source: Source,
    amount: Decimal,
    bank_account: i64,
) -> Result<Deposit> {
    let direction = direction(amount);
    let (batch, payments) = members(tx, line, source, direction).await?;
    let rows = tx
        .query(
            include_str!("batch_clearing.sql"),
            &[&payments.ids(), &line.int()?, &bank_account, &direction],
        )
        .await?;
    let mut items = Vec::with_capacity(rows.len());
    let mut payment_ids = BTreeSet::new();
    let mut total = Decimal::ZERO;
    for row in rows {
        let item = ClearingItem {
            payment: row.try_get(0).map_err(db)?,
            journal_item: row.try_get(1).map_err(db)?,
            account: row.try_get(2).map_err(db)?,
            partner: row.try_get(3).map_err(db)?,
            amount: row.try_get(4).map_err(db)?,
        };
        if !payment_ids.insert(item.payment) {
            return Err(Error::user(
                "Each payment must have one original outstanding item.",
            ));
        }
        total = total
            .checked_add(item.amount)
            .ok_or_else(|| Error::validation("Deposit amount exceeds supported precision."))?;
        items.push(item);
    }
    if items.is_empty()
        || payments.ids().into_iter().collect::<BTreeSet<_>>() != payment_ids
        || amount != total
    {
        return Err(Error::user(match source {
            Source::Batch(_) => {
                "The bank transaction must be exactly the sum of the original open payments of the batch, in the currency of the bank journal."
            }
            Source::Payment(_) => {
                "Choose a confirmed payment of this bank journal that is still open and has exactly the amount and direction of the bank transaction. If the transaction names a partner, it must match the payment partner. Its outstanding account must differ from the bank account."
            }
        }));
    }
    line.env()
        .records("account.move.line")?
        .browse(items.iter().map(|i| i.journal_item))?
        .check_access(tx, Operation::Write)
        .await?;
    Ok(Deposit { batch, items })
}

impl Deposit {
    pub(super) fn offsets(&self) -> Vec<Offset> {
        self.items
            .iter()
            .map(|item| Offset {
                account: item.account,
                partner: item.partner,
                amount: -item.amount,
                settles: vec![item.journal_item],
            })
            .collect()
    }
    /// The bank converts at the rate of its own day: matching each pair posts what the rate
    /// changed since the payment.
    pub(super) async fn settle(
        self,
        tx: &mut Transaction,
        line: &Records,
        credits: &[i64],
    ) -> Result<()> {
        if self.items.len() != credits.len() {
            return Err(Error::invariant("The posted bank entry lost an item."));
        }
        let env = line.env();
        let ledger = env.records("account.move.line")?;
        let mut values = Vec::with_capacity(credits.len());
        for (item, &credit) in self.items.iter().zip(credits) {
            reconcile_lines(tx, &ledger.browse([item.journal_item, credit])?).await?;
            values.push(
                RawVals::new()
                    .set_cell("statement_line_id", Cell::Id(line.int()?))
                    .set_cell("payment_id", Cell::Id(item.payment))
                    .set_cell("payment_item_id", Cell::Id(item.journal_item))
                    .set_cell("deposit_item_id", Cell::Id(credit)),
            );
        }
        env.sudo(true)
            .records("account.bank.batch.item")?
            .create(tx, values)
            .await?;
        close(tx, self.batch).await
    }
}

async fn close(tx: &mut Transaction, batch: Option<Records>) -> Result<()> {
    match batch {
        Some(batch) => {
            batch
                .write_base(
                    tx,
                    RawVals::new().set_cell("state", Cell::Str("reconciled".into())),
                )
                .await
        }
        None => Ok(()),
    }
}

pub(super) async fn rematch(
    tx: &mut Transaction,
    line: &Records,
    source: Source,
    amount: Decimal,
    move_id: i64,
) -> Result<()> {
    let direction = direction(amount);
    let (batch, payments) = members(tx, line, source, direction).await?;
    let rows = tx
        .query(
            include_str!("batch_rematch.sql"),
            &[&line.int()?, &payments.ids(), &move_id, &direction],
        )
        .await?;
    let mut found = BTreeSet::new();
    let ledger = line.env().records("account.move.line")?;
    for r in rows {
        let payment: i64 = r.try_get(0).map_err(db)?;
        let debit: i64 = r.try_get(1).map_err(db)?;
        let credit: i64 = r.try_get(2).map_err(db)?;
        found.insert(payment);
        let pair = ledger.browse([debit, credit])?;
        pair.check_access(tx, Operation::Write).await?;
        if !r.try_get::<_, bool>(3).map_err(db)? {
            if !r.try_get::<_, bool>(4).map_err(db)? {
                return Err(Error::user(
                    "An original deposit or payment item has another settlement.",
                ));
            }
            reconcile_lines(tx, &pair).await?;
        }
    }
    if found.is_empty() || found != payments.ids().into_iter().collect() {
        return Err(Error::validation(
            "The posted bank entry no longer covers exactly these payments.",
        ));
    }
    close(tx, batch).await?;
    line.write_base(
        tx,
        RawVals::new().set_cell("is_reconciled", Cell::Bool(true)),
    )
    .await
}

pub(super) async fn reopen(tx: &mut Transaction, items: &[i64]) -> Result<()> {
    let rows = tx.query(
        "SELECT l.id,l.matched_batch_id,l.statement_id,coalesce(s.state,'open')='posted'
        FROM account_bank_statement_line l LEFT JOIN account_bank_statement s ON s.id=l.statement_id
        WHERE l.is_reconciled AND EXISTS (
            SELECT FROM account_bank_batch_item b WHERE b.statement_line_id=l.id AND (b.payment_item_id=ANY($1) OR b.deposit_item_id=ANY($1))
            AND NOT EXISTS (SELECT FROM account_partial_reconcile r
                WHERE r.debit_move_id IN (b.payment_item_id,b.deposit_item_id) AND r.credit_move_id IN (b.payment_item_id,b.deposit_item_id)))
        ORDER BY l.id FOR UPDATE OF l",
        &[&items],
    ).await?;
    if rows.is_empty() {
        return Ok(());
    }
    let mut lines = Vec::new();
    let mut batches = Vec::new();
    let mut statements = BTreeSet::new();
    for r in rows {
        if r.try_get::<_, bool>(3).map_err(db)? {
            return Err(Error::user(
                "Reopen the bank statement before removing the match of a payment.",
            ));
        }
        lines.push(r.try_get::<_, i64>(0).map_err(db)?);
        batches.extend(r.try_get::<_, Option<i64>>(1).map_err(db)?);
        if let Some(id) = r.try_get::<_, Option<i64>>(2).map_err(db)? {
            statements.insert(id);
        }
    }
    let env = tx.env().clone();
    let bank = env.records("account.bank.statement.line")?.browse(lines)?;
    let groups = env.records("account.batch.payment")?.browse(batches)?;
    bank.write_base(
        tx,
        RawVals::new().set_cell("is_reconciled", Cell::Bool(false)),
    )
    .await?;
    groups
        .write_base(
            tx,
            RawVals::new().set_cell("state", Cell::Str("sent".into())),
        )
        .await?;
    for &id in &statements {
        refresh_statement_totals(tx, id).await?;
    }
    tx.invalidate_records(
        &env.records("account.bank.statement")?.browse(statements)?,
        Some(&["is_complete", "unreconciled_count", "balance_end"]),
    )
    .await
}
