// SPDX-License-Identifier: MIT OR Apache-2.0
//! What is still open on or before a lock date. A document confirmed after the close is dated in
//! the first open month, so the closed month stays incomplete without a trace: the company
//! accounting form shows both counts next to the Global Lock Date, and the Hard Lock Date, which
//! is final, refuses them.
use erp_addon_base::ResCompany;
use erp_sdk::prelude::*;

use crate::smart_buttons::{domain_window, journal_entry_views, leaf, row_of, the_one};

/// Draft entries and unreconciled bank transactions of the company and its branches, dated on or
/// before `date`, as stored. A bank transaction of zero books nothing and cannot be reconciled.
pub(super) async fn open_items(
    tx: &mut Transaction,
    company: i64,
    date: Date,
) -> Result<(i32, i32)> {
    let rows = tx
        .query(
            "WITH tree AS (SELECT c.id FROM res_company c JOIN res_company t ON t.id = $1 \
                 WHERE c.id = t.id OR c.parent_path LIKE t.parent_path || '%') \
             SELECT (SELECT count(*) FROM account_move m JOIN tree ON tree.id = m.company_id \
                     WHERE m.state = 'draft' AND m.date <= $2)::int4, \
                 (SELECT count(*) FROM account_bank_statement_line l \
                     JOIN tree ON tree.id = l.company_id \
                     WHERE l.is_reconciled IS NOT TRUE AND l.amount <> 0 AND l.date <= $2)::int4",
            &[&company, &date],
        )
        .await?;
    let row = rows
        .first()
        .ok_or_else(|| Error::invariant("The open documents of a period were not counted."))?;
    let count = |column: usize| -> Result<i32> {
        row.try_get(column).map_err(|e| Error::db(e.to_string()))
    };
    Ok((count(0)?, count(1)?))
}

/// The open documents a close leaves behind.
#[extend(ResCompany, addon = "account")]
struct ClosingNotice {
    /// Draft entries dated on or before the Global Lock Date, branches included.
    #[field(
        integer,
        compute = "_compute_open_at_lock",
        compute_sudo = false,
        groups = "account.group_account_manager",
        string = "Drafts in Closed Months",
        help = "Entries still in draft on or before the Global Lock Date. When they are posted, they take the first open day as their date."
    )]
    pub lock_draft_count: i32,
    /// Unreconciled bank transactions dated on or before the Global Lock Date, branches included.
    #[field(
        integer,
        compute = "_compute_open_at_lock",
        compute_sudo = false,
        groups = "account.group_account_manager",
        string = "Bank Lines in Closed Months",
        help = "Bank transactions not reconciled on or before the Global Lock Date. When they are reconciled, their entries take the first open day as their date."
    )]
    pub lock_bank_line_count: i32,
}

#[methods(ResCompany, addon = "account")]
impl ClosingNotice {
    #[compute(depends = ["fiscalyear_lock_date"])]
    async fn _compute_open_at_lock(
        this: &RecordSet<ResCompany>,
        tx: &mut Transaction,
        out: &mut Assign<'_, ResCompany>,
    ) -> Result<()> {
        let dates = this.as_records().cells(tx, "fiscalyear_lock_date").await?;
        for (i, (id, date)) in this.as_records().rec_ids().iter().zip(dates).enumerate() {
            let (drafts, lines) = match (row_of(id), date) {
                (Some(company), Cell::Date(date)) => open_items(tx, company, date).await?,
                _ => (0, 0),
            };
            out.set(i, ClosingNotice::LOCK_DRAFT_COUNT, drafts)?;
            out.set(i, ClosingNotice::LOCK_BANK_LINE_COUNT, lines)?;
        }
        Ok(())
    }

    /// The draft entries dated on or before the Global Lock Date.
    #[method]
    #[rpc(effect = read)]
    pub async fn action_open_lock_drafts(
        this: &RecordSet<ResCompany>,
        tx: &mut Transaction,
    ) -> Result<Value> {
        let mut domain = closed_domain(this.as_records(), tx).await?;
        domain.push(leaf("state", "=", Value::str("draft")));
        let views = journal_entry_views(tx).await?;
        Ok(domain_window(
            "Drafts in Closed Months",
            "account.move",
            views,
            domain,
        ))
    }

    /// The unreconciled bank transactions dated on or before the Global Lock Date.
    #[method]
    #[rpc(effect = read)]
    pub async fn action_open_lock_bank_lines(
        this: &RecordSet<ResCompany>,
        tx: &mut Transaction,
    ) -> Result<Value> {
        let mut domain = closed_domain(this.as_records(), tx).await?;
        domain.push(leaf("is_reconciled", "=", Value::False));
        domain.push(leaf("amount", "!=", Value::Int(0)));
        Ok(domain_window(
            "Bank Lines in Closed Months",
            "account.bank.statement.line",
            Vec::new(),
            domain,
        ))
    }
}

/// The documents of the company tree dated on or before its Global Lock Date.
async fn closed_domain(records: &Records, tx: &mut Transaction) -> Result<Vec<Value>> {
    let company = the_one(records, tx).await?;
    let Cell::Date(date) = records.cell(tx, "fiscalyear_lock_date").await? else {
        return Err(Error::user("Set and save the Global Lock Date first."));
    };
    Ok(vec![
        leaf("company_id", "child_of", Value::Int(company)),
        leaf("date", "<=", Value::Date(date)),
    ])
}
