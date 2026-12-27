// SPDX-License-Identifier: MIT OR Apache-2.0
//! Optional native bridge. The document owns its allocation lines. Financial adjustments
//! only derive from a locked, authorized source and require the normal second approval.
use super::db;
use crate::profile;
use erp_sdk::{Operation, prelude::*};

pub(super) async fn prepare(env: &Env, tx: &mut Transaction, id: i64) -> Result<bool> {
    let source = env.records("stock.landed.cost")?.browse([id])?;
    source.check_access(tx, Operation::Write).await?;
    let r=tx.query("SELECT lc.name,lc.company_id::bigint,lc.date,c.rounding,lc.currency_id=c.id FROM stock_landed_cost lc JOIN res_company co ON co.id=lc.company_id JOIN res_currency c ON c.id=co.currency_id WHERE lc.id=$1 AND lc.state='draft' FOR UPDATE OF lc",&[&id]).await?;
    let row = r
        .first()
        .ok_or_else(|| Error::validation("The landed cost document must be in draft."))?;
    let name: String = row.try_get(0).map_err(db)?;
    let company: i64 = row.try_get(1).map_err(db)?;
    let date: Date = row.try_get(2).map_err(db)?;
    if !profile::is_enabled(env, tx, company, date).await? {
        return Ok(false);
    }
    super::require_due(tx, company, date).await?;
    if !row.try_get::<_, bool>(4).map_err(db)? {
        return Err(Error::validation(
            "The landed cost currency must match the inventory book.",
        ));
    }
    let increment: Decimal = row.try_get(3).map_err(db)?;
    let moves=tx.query("SELECT move_id,product_id,quantity,additional_landed_cost,cost_line_id FROM stock_valuation_adjustment_lines WHERE cost_id=$1 ORDER BY product_id,move_id,cost_line_id",&[&id]).await?;
    let mut total = 0;
    for m in moves {
        let movement: i64 = m.try_get(0).map_err(db)?;
        let product: i64 = m.try_get(1).map_err(db)?;
        let line_qty: Decimal = m.try_get(2).map_err(db)?;
        let line_cost: Decimal = m.try_get(3).map_err(db)?;
        let line: i64 = m.try_get(4).map_err(db)?;
        if line_cost.is_zero() {
            continue;
        }
        crate::ledger::lock_product(tx, company, product).await?;
        let rows=tx.query("SELECT d.id,d.site_id,d.quantity,d.book_id,b.purpose='primary' FROM stock_cost_distribution d JOIN stock_posting_book b ON b.id=d.book_id
            WHERE d.company_id=$1 AND d.move_id=$2 AND d.product_id=$3 AND d.event='receipt' AND d.recognition_date<=$4
            AND b.effective_from<=$4 AND (b.effective_to IS NULL OR b.effective_to>=$4) AND b.published ORDER BY d.book_id,d.id",&[&company,&movement,&product,&date]).await?;
        let mut books = std::collections::BTreeMap::new();
        let mut primary = false;
        for row in rows {
            let origin: i64 = row.try_get(0).map_err(db)?;
            let site: Option<i64> = row.try_get(1).map_err(db)?;
            let n: Decimal = row.try_get(2).map_err(db)?;
            let book: i64 = row.try_get(3).map_err(db)?;
            primary |= row.try_get::<_, bool>(4).map_err(db)?;
            let (qty, value) = books.entry(book).or_insert((line_qty, line_cost));
            let part = crate::costing::cost_adjustment(*qty, n, *value, increment)?.inventory_value;
            *qty = super::posting::add(*qty, -n)?;
            *value = super::posting::add(*value, -part)?;
            if part.is_zero() {
                continue;
            }
            let rows=tx.query("INSERT INTO stock_cost_adjustment(name,company_id,product_id,site_id,date,kind,quantity,amount,receipt_id,landed_document_id,reason,state,submitted_by,create_uid,write_uid,create_date,write_date,value_change,target_book_id,landed_line_id)
                VALUES($1,$2,$3,$4,$5,'landed_cost',0,$6,$7,$8,$9,'submitted',$10,$10,$10,now() AT TIME ZONE 'UTC',now() AT TIME ZONE 'UTC',0,$11,$12) RETURNING id",
                &[&format!("{name} · #{origin}"),&company,&product,&site,&date,&part,&origin,&id,&format!("Landed cost {name}, cost line #{line}, stock move #{movement}"),&env.uid(),&book,&line]).await?;
            let request: i64 = rows[0].try_get(0).map_err(db)?;
            // Stock managers can validate the landed document without accessing the
            // ledger. Limit elevation to this generated row, retaining the submitter UID.
            crate::reviews::submit(
                tx,
                &env.sudo(true)
                    .records("stock.cost.adjustment")?
                    .browse([request])?,
            )
            .await?;
            total += 1;
        }
        if !primary
            || books
                .values()
                .any(|(qty, value)| !qty.is_zero() || !value.is_zero())
        {
            return Err(Error::validation(
                "All landed cost quantities must match owned, valued receipts in the active book. Check the selected transfers and cost date.",
            ));
        }
    }
    if total == 0 {
        return Err(Error::validation(
            "The landed cost has no nonzero financial allocations.",
        ));
    }
    Ok(true)
}

pub(super) async fn finish_source(tx: &mut Transaction, records: &Records) -> Result<()> {
    let row = tx
        .query(
            "SELECT landed_document_id FROM stock_cost_adjustment WHERE id=$1",
            &[&records.ids()[0]],
        )
        .await?;
    let Some(id) = row[0]
        .try_get::<_, Option<i64>>(0)
        .map_err(db)?
        .filter(|x| *x > 0)
    else {
        return Ok(());
    };
    let r = tx
        .query(
            "SELECT id FROM stock_landed_cost WHERE id=$1 AND state='awaiting_cost' FOR UPDATE",
            &[&id],
        )
        .await?;
    if r.is_empty() {
        return Err(Error::invariant(
            "The source landed cost is no longer awaiting financial approval.",
        ));
    }
    // Touch the source for every approval so concurrent approvals serialize even when neither was
    // the final request in its original snapshot.
    tx.execute(
        "UPDATE stock_landed_cost SET write_uid=$2,write_date=now() AT TIME ZONE 'UTC' WHERE id=$1",
        &[&id, &records.env().uid()],
    )
    .await?;
    if tx.execute("UPDATE stock_landed_cost SET state='done',account_move_id=(SELECT CASE WHEN COUNT(DISTINCT account_move_id)=1 THEN MIN(account_move_id) END FROM stock_cost_adjustment WHERE landed_document_id=$1),write_uid=$2,write_date=now() AT TIME ZONE 'UTC' WHERE id=$1 AND NOT EXISTS (SELECT 1 FROM stock_cost_adjustment WHERE landed_document_id=$1 AND state <> 'posted')",&[&id,&records.env().uid()]).await?!=0{
        let docs=records.env().records("stock.landed.cost")?.browse([id])?;
        tx.invalidate_records(&docs,Some(&["state","account_move_id"])).await?;
    }
    Ok(())
}

pub(super) async fn withdraw(env: &Env, tx: &mut Transaction, id: i64) -> Result<()> {
    env.records("stock.landed.cost")?
        .browse([id])?
        .check_access(tx, Operation::Write)
        .await?;
    let rows=tx.query("SELECT state,submitted_by,id FROM stock_cost_adjustment WHERE landed_document_id=$1 ORDER BY id FOR UPDATE",&[&id]).await?;
    let manager = crate::reviews::can_withdraw_others(tx, env).await?;
    let mut posted = false;
    let mut pending: Vec<i64> = Vec::new();
    for r in rows {
        match r.try_get::<_, &str>(0).map_err(db)? {
            "posted" => posted = true,
            "submitted" if manager || r.try_get::<_, i64>(1).map_err(db)? == env.uid() => {
                pending.push(r.try_get(2).map_err(db)?);
            }
            "submitted" => {
                return Err(Error::access(
                    "Only the preparer or an accounting manager can withdraw the unposted requests for this landed cost.",
                ));
            }
            _ => {}
        }
    }
    if pending.is_empty() {
        return Err(Error::validation("No pending cost requests to withdraw."));
    }
    for &request in &pending {
        crate::reviews::cancel(
            tx,
            &env.sudo(true)
                .records("stock.cost.adjustment")?
                .browse([request])?,
        )
        .await?;
    }
    if posted {
        // The posted shares stay. Keep the others with the document, ready to be submitted again.
        let requests = env
            .records("stock.cost.adjustment")?
            .browse(pending.clone())?;
        tx.execute("UPDATE stock_cost_adjustment SET state='draft',submitted_by=NULL,write_uid=$2,write_date=now() AT TIME ZONE 'UTC' WHERE id=ANY($1)",&[&pending,&env.uid()]).await?;
        return tx.invalidate_records(&requests, None).await;
    }
    if tx.execute("UPDATE stock_landed_cost SET state='draft',has_cost_requests=false,write_uid=$2,write_date=now() AT TIME ZONE 'UTC' WHERE id=$1 AND state='awaiting_cost'",&[&id,&env.uid()]).await?!=1{return Err(Error::validation("Only a landed cost awaiting approval can be withdrawn."));}
    tx.execute(
        "DELETE FROM stock_cost_adjustment WHERE landed_document_id=$1",
        &[&id],
    )
    .await?;
    Ok(())
}

/// Submit the requests that were withdrawn after a part of the landed cost was posted.
pub(super) async fn resubmit(env: &Env, tx: &mut Transaction, id: i64) -> Result<()> {
    env.records("stock.landed.cost")?
        .browse([id])?
        .check_access(tx, Operation::Write)
        .await?;
    let rows=tx.query("UPDATE stock_cost_adjustment SET state='submitted',submitted_by=$2,write_uid=$2,write_date=now() AT TIME ZONE 'UTC' WHERE landed_document_id=$1 AND state='draft' RETURNING id",&[&id,&env.uid()]).await?;
    if rows.is_empty() {
        return Err(Error::validation(
            "No withdrawn cost requests to submit for this landed cost.",
        ));
    }
    let mut requests = rows
        .iter()
        .map(|r| r.try_get(0).map_err(db))
        .collect::<Result<Vec<i64>>>()?;
    requests.sort_unstable();
    let ledger = env.sudo(true).records("stock.cost.adjustment")?;
    tx.invalidate_records(&ledger.browse(requests.clone())?, None)
        .await?;
    for request in requests {
        crate::reviews::submit(tx, &ledger.browse([request])?).await?;
    }
    Ok(())
}

/// Return the authoritative document journal and charge clearing account for this exact source
/// line. A manually created adjustment may be used without the optional landed-cost addon.
pub(super) async fn accounts(
    tx: &mut Transaction,
    doc: i64,
    line: Option<i64>,
    company: i64,
) -> Result<(Option<i64>, Option<i64>)> {
    let Some(line) = line.filter(|v| *v > 0) else {
        return Ok((None, None));
    };
    let r=tx.query("SELECT lc.account_journal_id::bigint,l.account_id::bigint,
        (j.id IS NULL OR (j.active AND j.type='general' AND j.company_id=c.id AND (j.currency_id IS NULL OR j.currency_id=c.currency_id))),
        (a.id IS NULL OR (a.active AND a.account_type IN ('liability_current','asset_current','expense','expense_direct_cost','expense_other')
         AND (a.currency_id IS NULL OR a.currency_id=c.currency_id) AND EXISTS (SELECT 1 FROM account_account_res_company_rel rel JOIN res_company co ON co.id=rel.res_company_id WHERE rel.account_account_id=a.id AND (co.id=c.id OR starts_with(c.parent_path,co.parent_path)))))
        FROM stock_landed_cost_lines l JOIN stock_landed_cost lc ON lc.id=l.cost_id JOIN res_company c ON c.id=lc.company_id JOIN stock_cost_adjustment req ON req.landed_document_id=lc.id AND req.landed_line_id=l.id
        LEFT JOIN account_journal j ON j.id=lc.account_journal_id LEFT JOIN account_account a ON a.id=l.account_id
        WHERE l.id=$1 AND c.id=$2 AND lc.state='awaiting_cost' AND req.id=$3",&[&line,&company,&doc]).await?;
    let r = r
        .first()
        .ok_or_else(|| Error::validation("Missing locked landed cost source."))?;
    if !r.try_get::<_, bool>(2).map_err(db)? || !r.try_get::<_, bool>(3).map_err(db)? {
        return Err(Error::validation(
            "The landed cost requires an active general journal and a company-currency charge clearing or expense account available to its company.",
        ));
    }
    Ok((r.try_get(0).map_err(db)?, r.try_get(1).map_err(db)?))
}
