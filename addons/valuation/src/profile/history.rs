// SPDX-License-Identifier: MIT OR Apache-2.0
//! Account changes are serialized with live postings. Reconstruct the historical
//! configuration from the first later before-image, without rewriting the ledger.
use super::{models::PostingBook, resolve::db};
use crate::accounting_evidence::EngineRow;
use erp_sdk::prelude::*;
use std::collections::BTreeMap;

#[model(name="stock.posting.revision",table="stock_posting_revision",description="Posting configuration history",inherit=[EngineRow],log_access=false,rec_name="action",order="id desc",
    company_access=direct(field="company_id",branch="exact",empty="deny"),
    indexes=[("_dated","(book_id,rule_id,effective_from,id) WHERE account_change")])]
struct Revision {
    #[field(
        many2one,
        comodel = "res.company",
        ondelete = "restrict",
        required = true
    )]
    company_id: Option<RecId>,
    #[field(many2one, comodel = "stock.posting.book", ondelete = "set null")]
    book_id: Option<RecId>,
    #[field(many2one, comodel = "stock.posting.rule", ondelete = "set null")]
    rule_id: Option<RecId>,
    #[field(char, string = "Change")]
    action: Option<Arc<str>>,
    #[field(
        many2one,
        comodel = "res.users",
        ondelete = "restrict",
        string = "Changed by"
    )]
    actor_id: Option<RecId>,
    #[field(char, string = "User at change")]
    actor_name: Option<Arc<str>>,
    #[field(datetime, string = "Changed at")]
    changed_at: Option<DateTime>,
    #[field(date, string = "Effective from")]
    effective_from: Option<Date>,
    #[field(boolean, default = false)]
    account_change: bool,
    #[field(text)]
    reason: Option<Arc<str>>,
    #[field(text, string = "Before")]
    before_values: Option<Arc<str>>,
    #[field(text, string = "After")]
    after_values: Option<Arc<str>>,
    #[field(text, string = "Changed fields (old → new)")]
    changes: Option<Arc<str>>,
}

pub(super) const ACCOUNTS: &[&str] = &[
    "journal_id",
    "asset_id",
    "grni_id",
    "cogs_id",
    "adjustment_id",
    "variance_id",
    "nrv_expense_id",
    "nrv_allowance_id",
    "opening_id",
    "wip_id",
    "landed_cost_id",
    "analytic_account_id",
    "delivered_interim_id",
    "delivered_interim_from",
];

pub(super) async fn snapshots(
    tx: &mut Transaction,
    table: &str,
    ids: &[i64],
) -> Result<BTreeMap<i64, String>> {
    let mut result = BTreeMap::new();
    let sql = format!(
        "SELECT v.id,(to_jsonb(v)-ARRAY['create_uid','write_uid','create_date','write_date','change_reason','change_from'])::text FROM {table} v WHERE id=ANY($1) ORDER BY v.id FOR UPDATE"
    );
    for r in tx.query(&sql, &[&ids]).await? {
        result.insert(r.try_get(0).map_err(db)?, r.try_get(1).map_err(db)?);
    }
    Ok(result)
}

pub(super) struct Change {
    pub date: Option<Date>,
    pub reason: String,
    pub accounts: bool,
}

pub(super) async fn prepare(
    tx: &mut Transaction,
    records: &Records,
    book: bool,
    vals: &RawVals,
) -> Result<Change> {
    let Some(Cell::Str(reason)) = vals.get("change_reason") else {
        return Err(Error::validation(
            "Enter the reason for changing a published configuration.",
        ));
    };
    if reason.trim().is_empty() {
        return Err(Error::validation(
            "A reason is required for published changes.",
        ));
    }
    let mut accounts = false;
    for (field, _) in vals.iter() {
        if ACCOUNTS.contains(&field) {
            accounts = true;
        } else if !matches!(
            field,
            "name" | "change_reason" | "change_from" | "effective_to" | "published"
        ) {
            return Err(Error::validation(
                "Unpublish an unused configuration before changing its scope or costing policy.",
            ));
        }
    }
    // Publication asked for this account, so a later revision may replace it but not remove it.
    if book && matches!(vals.get("variance_id"), Some(Cell::Null)) {
        return Err(Error::validation(
            "Choose another Cost variance account instead of removing it. A vendor return at another price than its stock cost needs it.",
        ));
    }
    let unpublish = matches!(vals.get("published"), Some(Cell::Bool(false)));
    if vals.contains("published") && !unpublish {
        return Err(Error::validation(
            "This version has already been published.",
        ));
    }
    if (unpublish || vals.contains("effective_to")) && accounts {
        return Err(Error::validation(
            "Save account revisions separately from retirement or unpublishing.",
        ));
    }
    let date = if accounts {
        let Some(Cell::Date(date)) = vals.get("change_from") else {
            return Err(Error::validation(
                "Enter the date from which the new accounts apply.",
            ));
        };
        Some(*date)
    } else {
        None
    };
    let sql = if book {
        "SELECT b.company_id,b.id,b.effective_from,b.effective_to,NULL::bigint FROM stock_posting_book b WHERE b.id=ANY($1)"
    } else {
        "SELECT r.company_id,r.book_id,r.effective_from,least(r.effective_to,b.effective_to),r.id FROM stock_posting_rule r JOIN stock_posting_book b ON b.id=r.book_id WHERE r.id=ANY($1)"
    };
    for row in tx.query(sql, &[&records.ids()]).await? {
        let company: i64 = row.try_get(0).map_err(db)?;
        let parent: i64 = row.try_get(1).map_err(db)?;
        let start: Date = row.try_get(2).map_err(db)?;
        let end: Option<Date> = row.try_get(3).map_err(db)?;
        let rule: Option<i64> = row.try_get(4).map_err(db)?;
        super::resolve::policy_lock(tx, company, true).await?;
        let calendar = tx.query("SELECT (CURRENT_TIMESTAMP AT TIME ZONE COALESCE(NULLIF(tz,''),'UTC'))::date FROM res_company WHERE id=$1", &[&company]).await?;
        let today: Date = calendar[0].try_get(0).map_err(db)?;
        if date.is_some_and(|d| d < today) {
            return Err(Error::validation("Account changes cannot be backdated."));
        }
        if end.is_some_and(|last| last < today || date.is_some_and(|d| d > last))
            || date.is_some_and(|d| d < start)
        {
            return Err(Error::validation(
                "The change must fall inside an active or future configuration.",
            ));
        }
        if unpublish {
            let used=tx.query("SELECT 1 WHERE EXISTS(SELECT FROM stock_cost_distribution WHERE book_id=$1)
                OR EXISTS(SELECT FROM stock_posting_revision WHERE book_id=$1 AND account_change)
                OR ($2 AND EXISTS(SELECT FROM stock_posting_rule WHERE book_id=$1 AND published))
                OR EXISTS(SELECT FROM stock_cost_adjustment a JOIN stock_posting_book b ON b.id=$1
                    WHERE a.state='submitted' AND (a.target_book_id=b.id OR
                        (a.target_book_id IS NULL AND b.purpose='primary' AND a.company_id=b.company_id
                         AND a.date <@ daterange(b.effective_from,b.effective_to,'[]'))))
                OR EXISTS(SELECT FROM stock_cost_sale_clearing WHERE book_id=$1 AND NOT retired)", &[&parent,&book]).await?;
            if !used.is_empty() {
                return Err(Error::validation(
                    "Only unused configurations can be unpublished. Check distributions, revisions, published rules and pending requests.",
                ));
            }
        }
        if let Some(from) = date {
            let conflicts=tx.query("SELECT 1 WHERE EXISTS(SELECT FROM stock_cost_distribution WHERE book_id=$1 AND recognition_date>=$2)
                OR EXISTS(SELECT FROM stock_cost_sale_clearing WHERE book_id=$1 AND NOT retired AND recognition_date>=$2)
                OR EXISTS(SELECT FROM stock_posting_revision WHERE book_id=$1 AND rule_id IS NOT DISTINCT FROM $3 AND account_change AND effective_from>$2)", &[&parent,&from,&rule]).await?;
            if !conflicts.is_empty() {
                return Err(Error::validation(
                    "Choose an effective date after existing postings and no earlier than the latest revision.",
                ));
            }
            // A future control account change checked today could strand intervening receipts.
            if from > today
                && ["asset_id", "nrv_allowance_id", "wip_id"]
                    .iter()
                    .any(|field| vals.contains(field))
            {
                return Err(Error::validation(
                    "Change balance-bearing accounts on the company business date after reconciling them.",
                ));
            }
            if vals.contains("asset_id") && !tx.query("SELECT 1 FROM stock_cost_pool WHERE book_id=$1 AND (quantity<>0 OR value<>0) LIMIT 1",&[&parent]).await?.is_empty() {
                return Err(Error::validation("Clear or reclassify open inventory before changing the inventory asset."));
            }
            if vals.contains("nrv_allowance_id") && !tx.query("SELECT 1 FROM stock_cost_allowance WHERE book_id=$1 GROUP BY product_id,cost_site_id,allowance_account_id HAVING sum(amount)<>0 LIMIT 1",&[&parent]).await?.is_empty() {
                return Err(Error::validation("Settle outstanding allowances before changing the allowance account."));
            }
            if vals.contains("wip_id")
                && !tx
                    .query(
                        "SELECT 1 FROM account_move_line l JOIN account_move m ON m.id=l.move_id
                WHERE m.company_id=$1 AND m.state='posted' AND l.account_id IN
                (SELECT coalesce(r.wip_id,b.wip_id) FROM stock_posting_book b
                      LEFT JOIN stock_posting_rule r ON r.id=$3 AND r.book_id=b.id WHERE b.id=$2)
                GROUP BY l.account_id HAVING sum(l.balance)<>0 LIMIT 1",
                        &[&company, &parent, &rule],
                    )
                    .await?
                    .is_empty()
            {
                return Err(Error::validation(
                    "Settle outstanding production costs before changing work in progress.",
                ));
            }
            if vals.contains("delivered_interim_from") {
                let Some(Cell::Date(cutover)) = vals.get("delivered_interim_from") else {
                    return Err(Error::validation(
                        "Keep the original interim start date once enabled.",
                    ));
                };
                if *cutover<from || !tx.query("SELECT FROM stock_posting_book WHERE id=$1 AND delivered_interim_from IS NOT NULL",&[&parent]).await?.is_empty() {
                    return Err(Error::validation("Choose a single prospective interim cutover date."));
                }
            }
        }
    }
    Ok(Change {
        date,
        reason: reason.trim().to_string(),
        accounts,
    })
}

pub(super) async fn record(
    tx: &mut Transaction,
    records: &Records,
    table: &str,
    old: BTreeMap<i64, String>,
    change: Option<Change>,
    deleting: bool,
) -> Result<()> {
    tx.flush().await?;
    let new = snapshots(tx, table, &records.ids()).await?;
    let date = change.as_ref().and_then(|c| c.date);
    let reason = change.as_ref().map(|c| c.reason.as_str());
    let accounts = change.as_ref().is_some_and(|c| c.accounts);
    let actor = records.env().uid();
    for (id, value) in new {
        let before = old.get(&id);
        let after = (!deleting).then_some(value.as_str());
        tx.execute(
            include_str!("record_revision.sql"),
            &[&before, &after, &date, &actor, &reason, &accounts],
        )
        .await?;
    }
    tx.invalidate_records(records, Some(&["revision_ids"]))
        .await
}

#[methods(PostingBook, addon = "valuation")]
impl PostingBook {
    #[compute(depends=["delivered_interim_from"],depends_context=["uid","allowed_company_ids"])]
    async fn _delivered_balance(
        this: &RecordSet<PostingBook>,
        tx: &mut Transaction,
        out: &mut Assign<'_, PostingBook>,
    ) -> Result<()> {
        for (i, id) in this.as_records().rec_ids().iter().enumerate() {
            let Some(real) = id.as_real() else {
                out.set(i, PostingBook::DELIVERED_BALANCE, None)?;
                continue;
            };
            let book = real.get();
            let scope = this.env().records("stock.posting.book")?.browse([book])?;
            scope.check_access(tx, erp_sdk::Operation::Read).await?;
            let mut lines = Vec::new();
            for row in tx
                .query(include_str!("delivered_balance.sql"), &[&book])
                .await?
            {
                let sale: Option<i64> = row.try_get(0).map_err(db)?;
                let product: Option<i64> = row.try_get(1).map_err(db)?;
                let account: Option<i64> = row.try_get(2).map_err(db)?;
                let debit: Decimal = row.try_get(3).map_err(db)?;
                let credit: Decimal = row.try_get(4).map_err(db)?;
                let key = match (sale, product, account) {
                    (Some(s), Some(p), Some(a)) => {
                        format!("SO line #{s} · Product #{p} · Account #{a}")
                    }
                    _ => "Total".to_string(),
                };
                lines.push(format!("{key} · Delivered, unbilled {debit} · Billed, undelivered {credit} · Balance {}",debit-credit));
            }
            out.set(
                i,
                PostingBook::DELIVERED_BALANCE,
                Some(lines.join("\n").into()),
            )?;
        }
        Ok(())
    }

    #[compute(depends=["published","variance_id","wip_id","landed_cost_id","nrv_expense_id","nrv_allowance_id"])]
    async fn _account_guidance(
        this: &RecordSet<PostingBook>,
        tx: &mut Transaction,
        out: &mut Assign<'_, PostingBook>,
    ) -> Result<()> {
        let published = this.as_records().cells(tx, "published").await?;
        let variance = this.as_records().cells(tx, "variance_id").await?;
        let wip = this.as_records().cells(tx, "wip_id").await?;
        let landed = this.as_records().cells(tx, "landed_cost_id").await?;
        let expense = this.as_records().cells(tx, "nrv_expense_id").await?;
        let allowance = this.as_records().cells(tx, "nrv_allowance_id").await?;
        for i in 0..wip.len() {
            let mut messages = Vec::new();
            // Only a book published before the account was required can lack it.
            if matches!(
                (&published[i], &variance[i]),
                (Cell::Bool(true), Cell::Null)
            ) {
                messages.push("Vendor returns need Cost variance.");
            }
            if matches!(&wip[i], Cell::Null) {
                messages.push("Manufacturing needs Work in progress.");
            }
            if matches!(&landed[i], Cell::Null) {
                messages
                    .push("Receipt corrections need Landed cost clearing or a document offset.");
            }
            if matches!(&expense[i], Cell::Null) {
                messages.push("Write-downs need Write-down expense.");
            }
            if matches!(&allowance[i], Cell::Null) {
                messages.push("Write-downs need Inventory valuation allowance.");
            }
            if !matches!(&landed[i], Cell::Null) {
                messages.push(
                    "Reconcile the previous landed cost clearing balance before changing accounts.",
                );
            }
            out.set(
                i,
                PostingBook::ACCOUNT_GUIDANCE,
                Some(messages.join(" ").into()),
            )?;
        }
        Ok(())
    }
}
