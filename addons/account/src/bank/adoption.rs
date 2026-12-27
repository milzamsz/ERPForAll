// SPDX-License-Identifier: MIT OR Apache-2.0
//! Adopt an imported, already posted bank entry without creating or reconciling any journal item.

use super::{AccountBankStatementLine, db, refresh_statement_totals};
use erp_sdk::Operation;
use erp_sdk::prelude::*;
use std::collections::BTreeSet;

#[methods(AccountBankStatementLine, addon = "account")]
impl AccountBankStatementLine {
    /// Attaches imported statement lines to existing journal entries by their stable external IDs.
    /// Payment settlement and posting the completed statement are separate workflows.
    #[method]
    #[rpc(effect = write)]
    pub async fn action_adopt_posted_moves(
        this: &RecordSet<AccountBankStatementLine>,
        tx: &mut Transaction,
        line_refs: Vec<String>,
        move_refs: Vec<String>,
    ) -> Result<()> {
        adopt(tx, this.as_records(), &line_refs, &move_refs, None).await
    }

    /// Use the identified liquidity item as evidence of the bank party. A named original
    /// suspense item keeps the transaction open until that item's ledger balance is cleared.
    #[method]
    #[rpc(effect = write)]
    pub async fn action_adopt_issued_bank_items(
        this: &RecordSet<AccountBankStatementLine>,
        tx: &mut Transaction,
        line_refs: Vec<String>,
        move_refs: Vec<String>,
        liquidity_refs: Vec<String>,
        suspense_refs: Vec<String>,
    ) -> Result<()> {
        adopt(
            tx,
            this.as_records(),
            &line_refs,
            &move_refs,
            Some((&liquidity_refs, &suspense_refs)),
        )
        .await
    }
}

async fn adopt(
    tx: &mut Transaction,
    lines: &Records,
    line_refs: &[String],
    move_refs: &[String],
    items: Option<(&[String], &[String])>,
) -> Result<()> {
    let env = lines.env();
    if !env.su() && !tx.has_group(env, "account.group_account_manager").await? {
        return Err(Error::access(
            "Only Accounting Managers can adopt historical bank entries.",
        ));
    }
    lines.check_access(tx, Operation::Write).await?;
    tx.flush().await?;
    tx.savepoint(async |tx| adopt_selected(tx, lines, line_refs, move_refs, items).await)
        .await
}

async fn adopt_selected(
    tx: &mut Transaction,
    lines: &Records,
    line_refs: &[String],
    move_refs: &[String],
    items: Option<(&[String], &[String])>,
) -> Result<()> {
    let env = lines.env();
    let count = lines.ids().len();
    let (lids, mids) = crate::history_entry::resolve_and_lock(
        tx,
        lines,
        "account.bank.statement.line",
        line_refs,
        move_refs,
    )
    .await?;
    tx.query(
        "SELECT id FROM account_bank_statement_line WHERE id=ANY($1) ORDER BY id FOR UPDATE",
        &[&lids],
    )
    .await?;
    let mut liquidity = vec![None; count];
    let mut suspense = vec![None; count];
    if let Some((liquidity_refs, suspense_refs)) = items {
        if liquidity_refs.len() != count || suspense_refs.len() != count {
            return Err(Error::validation(
                "Supply one liquidity item and one suspense reference or empty string per bank line.",
            ));
        }
        let aliases: Vec<_> = liquidity_refs
            .iter()
            .chain(suspense_refs.iter().filter(|s| !s.is_empty()))
            .cloned()
            .collect();
        if aliases.iter().any(|s| {
            s.len() > 512
                || !s
                    .split_once('.')
                    .is_some_and(|(m, n)| !m.is_empty() && !n.is_empty())
        }) || aliases.iter().collect::<BTreeSet<_>>().len() != aliases.len()
        {
            return Err(Error::validation(
                "Supply distinct qualified journal item aliases.",
            ));
        }
        let records = tx
            .query(
                "SELECT x.res_id::int8 FROM unnest($1::text[]) e(ref) JOIN ir_model_data x
             ON x.module=split_part(e.ref,'.',1) AND x.name=substr(e.ref,strpos(e.ref,'.')+1)
             AND x.model='account.move.line' ORDER BY x.id FOR SHARE OF x",
                &[&aliases],
            )
            .await?;
        let ids = records
            .into_iter()
            .map(|r| r.try_get::<_, i64>(0).map_err(db))
            .collect::<Result<BTreeSet<_>>>()?;
        if ids.len() != aliases.len() {
            return Err(Error::validation(
                "Every issued journal item must resolve uniquely.",
            ));
        }
        env.records("account.move.line")?
            .browse(ids)?
            .check_access(tx, Operation::Read)
            .await?;
        liquidity = liquidity_refs.iter().cloned().map(Some).collect();
        suspense = suspense_refs
            .iter()
            .map(|s| (!s.is_empty()).then(|| s.clone()))
            .collect();
    }
    let checked = tx.query(
                "SELECT l.id::int8, l.statement_id::int8, \
                    (l.move_id=m.id AND (l.is_reconciled OR e.sr IS NOT NULL) AND l.history_adoption->>'line_ref'=e.lr
                     AND l.history_adoption->>'move_ref'=e.mr AND l.history_adoption->>'liquidity_ref' IS NOT DISTINCT FROM e.qr
                     AND l.history_adoption->>'suspense_ref' IS NOT DISTINCT FROM e.sr
                     AND (e.qr IS NULL OR (l.history_adoption->>'liquidity_item')::int8=qi.res_id)
                     AND (e.sr IS NULL OR (l.history_adoption->>'suspense_item')::int8=si.res_id)) IS TRUE AS replay, \
                    (l.move_id IS NULL AND NOT COALESCE(l.is_reconciled,false) AND l.history_adoption IS NULL \
                     AND COALESCE(s.state,'open')='open' AND l.matched_move_id IS NULL AND l.counterpart_account_id IS NULL AND COALESCE(l.analytic_distribution,'{}'::jsonb)='{}'::jsonb \
                     AND l.matched_batch_id IS NULL AND l.matched_payment_id IS NULL \
                     AND m.state='posted' AND m.move_type='entry' AND m.origin_payment_id IS NULL \
                     AND m.company_id=l.company_id AND m.journal_id=l.journal_id AND m.date=l.date \
                     AND m.currency_id=l.currency_id AND (
                         (e.qr IS NULL AND m.partner_id IS NOT DISTINCT FROM l.partner_id) OR
                         (e.qr IS NOT NULL AND qi.res_id=x.liquid_id AND x.bank_partner IS NOT DISTINCT FROM l.partner_id))
                     AND (e.sr IS NULL OR (sp.id IS NOT NULL AND sp.move_id=m.id AND sp.company_id=l.company_id
                          AND sp.account_id=j.suspense_account_id AND sp.account_id<>j.default_account_id
                          AND sp.currency_id=l.currency_id AND sp.amount_currency=-l.amount AND sp.balance=-x.liquid_balance
                          AND x.item_count=2 AND sp.full_reconcile_id IS NULL AND NOT EXISTS (
                            SELECT 1 FROM account_partial_reconcile p WHERE p.debit_move_id=sp.id OR p.credit_move_id=sp.id))) \
                     AND j.type IN ('bank','cash','credit') AND j.default_account_id IS NOT NULL AND l.amount<>0 \
                     AND x.total=0 AND x.liquid_count=1 AND x.liquid_currency=l.currency_id AND x.liquid_amount=l.amount \
                     AND (l.currency_id<>c.currency_id OR x.liquid_balance=l.amount) \
                     AND NOT EXISTS(SELECT 1 FROM account_bank_statement_line other WHERE other.move_id=m.id)) IS TRUE AS fits, m.id::int8, qi.res_id::int8, si.res_id::int8 \
                 FROM unnest($1::int8[],$2::int8[],$3::text[],$4::text[],$5::text[],$6::text[]) e(lid,mid,lr,mr,qr,sr) \
                 JOIN account_bank_statement_line l ON l.id=e.lid JOIN account_move m ON m.id=e.mid \
                 JOIN account_journal j ON j.id=l.journal_id JOIN res_company c ON c.id=l.company_id \
                 LEFT JOIN account_bank_statement s ON s.id=l.statement_id
                 LEFT JOIN ir_model_data qi ON qi.model='account.move.line' AND qi.module=split_part(e.qr,'.',1) AND qi.name=substr(e.qr,strpos(e.qr,'.')+1)
                 LEFT JOIN ir_model_data si ON si.model='account.move.line' AND si.module=split_part(e.sr,'.',1) AND si.name=substr(e.sr,strpos(e.sr,'.')+1)
                 LEFT JOIN account_move_line sp ON sp.id=si.res_id \
                 CROSS JOIN LATERAL (SELECT sum(t.balance) AS total, count(*) AS item_count,
                      max(t.id) FILTER(WHERE t.account_id=j.default_account_id) AS liquid_id,
                      max(t.partner_id) FILTER(WHERE t.account_id=j.default_account_id) AS bank_partner, count(*) FILTER(WHERE t.account_id=j.default_account_id) AS liquid_count, \
                      max(t.currency_id) FILTER(WHERE t.account_id=j.default_account_id) AS liquid_currency, \
                      sum(t.amount_currency) FILTER(WHERE t.account_id=j.default_account_id) AS liquid_amount, \
                      sum(t.balance) FILTER(WHERE t.account_id=j.default_account_id) AS liquid_balance \
                      FROM account_move_line t WHERE t.move_id=m.id) x",
                &[&lids,&mids,&line_refs,&move_refs,&liquidity,&suspense],
            ).await?;
    if checked.len() != count {
        return Err(Error::missing(
            "An adoption record or its journal disappeared.",
        ));
    }
    let mut changed = Vec::new();
    let mut claimed_moves = Vec::new();
    let mut statements = BTreeSet::new();
    let mut item_ids = std::collections::BTreeMap::new();
    for r in checked {
        if r.try_get::<_, bool>(2).map_err(db)? {
            continue;
        }
        if !r.try_get::<_, bool>(3).map_err(db)? {
            return Err(Error::validation(
                "Historical bank entry ownership, journal, date, partner, currency, or signed liquidity amount does not match.",
            ));
        }
        let id = r.try_get::<_, i64>(0).map_err(db)?;
        changed.push(id);
        item_ids.insert(
            id,
            (
                r.try_get::<_, Option<i64>>(5).map_err(db)?,
                r.try_get::<_, Option<i64>>(6).map_err(db)?,
            ),
        );
        claimed_moves.push(r.try_get::<_, i64>(4).map_err(db)?);
        if let Some(sid) = r.try_get::<_, Option<i64>>(1).map_err(db)? {
            statements.insert(sid);
        }
    }
    if changed.is_empty() {
        return Ok(());
    }
    // A payment importer with an older repeatable-read snapshot must observe a conflict
    // even when it targets a different subledger row. Both adopters update the same header.
    tx.execute("UPDATE account_move SET origin_payment_id = NULL WHERE id = ANY($1) AND origin_payment_id IS NULL", &[&claimed_moves]).await?;
    // Statement balance refreshes must also serialize when different batches share a parent.
    let statements: Vec<_> = statements.into_iter().collect();
    tx.query(
        "SELECT id FROM account_bank_statement WHERE id=ANY($1) ORDER BY id FOR UPDATE",
        &[&statements],
    )
    .await?;
    let qids: Vec<_> = lids
        .iter()
        .map(|i| item_ids.get(i).and_then(|v| v.0))
        .collect();
    let sids: Vec<_> = lids
        .iter()
        .map(|i| item_ids.get(i).and_then(|v| v.1))
        .collect();
    tx.execute(
                "UPDATE account_bank_statement_line l SET move_id=e.mid, is_reconciled=(e.sr IS NULL), write_uid=$6, write_date=now() AT TIME ZONE 'UTC', \
                 history_adoption=jsonb_strip_nulls(jsonb_build_object('line_ref',e.lr,'move_ref',e.mr,'user_id',$6::int8,'adopted_at',now(),
                                       'liquidity_ref',e.qr,'suspense_ref',e.sr,'liquidity_item',e.qid,'suspense_item',e.sid)) \
                 FROM unnest($1::int8[],$2::int8[],$3::text[],$4::text[],$7::text[],$8::text[],$9::int8[],$10::int8[]) e(lid,mid,lr,mr,qr,sr,qid,sid) WHERE l.id=e.lid AND l.id=ANY($5)",
                &[&lids,&mids,&line_refs,&move_refs,&changed,&env.uid(),&liquidity,&suspense,&qids,&sids],
            ).await?;
    tx.invalidate_records(
        lines,
        Some(&[
            "move_id",
            "is_reconciled",
            "history_adoption",
            "write_uid",
            "write_date",
        ]),
    )
    .await?;
    for sid in &statements {
        refresh_statement_totals(tx, *sid).await?;
    }
    let parents = env.records("account.bank.statement")?.browse(statements)?;
    tx.invalidate_records(
        &parents,
        Some(&["is_complete", "balance_end", "unreconciled_count"]),
    )
    .await?;
    crate::reconcile::refresh_matched(tx, &claimed_moves).await
}

/// The existing bank posting owns the cash movement. A separate ledger settlement of its
/// original suspense item provides evidence for acknowledging that movement as cleared.
pub(super) async fn acknowledge_cleared_suspense(
    tx: &mut Transaction,
    line: &Records,
    move_id: i64,
    suspense: i64,
) -> Result<()> {
    let env = line.env();
    env.records("account.move.line")?
        .browse([suspense])?
        .check_access(tx, Operation::Read)
        .await?;
    // Taking a write lock on the move also conflicts with concurrent unmatching at repeatable read.
    let rows=tx.query(
        "SELECT (m.state='posted' AND (l.full_reconcile_id IS NOT NULL OR
            (o.amount_residual=0 AND o.amount_residual_currency=0 AND EXISTS(
              SELECT 1 FROM account_partial_reconcile p WHERE p.debit_move_id=l.id OR p.credit_move_id=l.id)))) IS TRUE
         FROM account_move_line l JOIN account_move m ON m.id=l.move_id
         LEFT JOIN account_open_item o ON o.line_id=l.id WHERE l.id=$1 AND m.id=$2 FOR UPDATE OF m,l",
         &[&suspense,&move_id]).await?;
    if rows.len() != 1 || !rows[0].try_get::<_, bool>(0).map_err(db)? {
        return Err(Error::user(
            "Clear the original suspense journal item before acknowledging this bank transaction.",
        ));
    }
    tx.execute("UPDATE account_bank_statement_line SET is_reconciled=true,write_uid=$2,write_date=now() AT TIME ZONE 'UTC' WHERE id=$1", &[&line.ids()[0],&env.uid()]).await?;
    tx.invalidate_records(line, Some(&["is_reconciled", "write_uid", "write_date"]))
        .await
}

/// Reopening an original suspense item makes its bank transaction outstanding again.
pub(crate) async fn reopen_suspense(tx: &mut Transaction, lines: &[i64]) -> Result<()> {
    super::batch::reopen(tx, lines).await?;
    let rows = tx
        .query(
            "SELECT b.id::int8, b.statement_id::int8, coalesce(s.state,'open')='posted'
         FROM account_move_line l JOIN account_bank_statement_line b ON b.move_id=l.move_id
         LEFT JOIN account_bank_statement s ON s.id=b.statement_id
         LEFT JOIN account_open_item o ON o.line_id=l.id
         WHERE l.id=ANY($1::int8[]) AND b.is_reconciled
           AND b.history_adoption IS NOT NULL AND (b.history_adoption->>'suspense_item')::int8=l.id
           AND l.full_reconcile_id IS NULL AND (coalesce(o.amount_residual,l.balance)<>0 OR
                coalesce(o.amount_residual_currency,l.amount_currency)<>0)
         ORDER BY b.id FOR UPDATE OF b",
            &[&lines],
        )
        .await?;
    if rows.is_empty() {
        return Ok(());
    }
    let mut banks = Vec::new();
    let mut statements = BTreeSet::new();
    for row in rows {
        if row.try_get::<_, bool>(2).map_err(db)? {
            return Err(Error::user(
                "Reopen the bank statement before removing the settlement of its original suspense item.",
            ));
        }
        banks.push(row.try_get::<_, i64>(0).map_err(db)?);
        if let Some(id) = row.try_get::<_, Option<i64>>(1).map_err(db)? {
            statements.insert(id);
        }
    }
    let env = tx.env();
    tx.execute("UPDATE account_bank_statement_line SET is_reconciled=false, write_uid=$2, write_date=now() AT TIME ZONE 'UTC' WHERE id=ANY($1)",
                &[&banks,&env.uid()]).await?;
    tx.invalidate_records(
        &env.records("account.bank.statement.line")?.browse(banks)?,
        Some(&["is_reconciled", "write_uid", "write_date"]),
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
