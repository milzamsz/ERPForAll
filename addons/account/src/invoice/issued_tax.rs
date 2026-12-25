// SPDX-License-Identifier: MIT OR Apache-2.0
//! Authenticate a complete issued tax ledger before ordinary draft synchronization.
use std::collections::BTreeSet;

use erp_sdk::serde_json::{Value as Json, json};
use erp_sdk::{Operation, prelude::*};

use crate::moves::AccountMove;

fn item(value: &Value) -> Result<Json> {
    let Value::Map(map) = value else {
        return Err(Error::validation(
            "Supply each original tax item as an object.",
        ));
    };
    let reference = match map.get("line_ref") {
        Some(Value::Str(s))
            if s.len() <= 512
                && s.split_once('.')
                    .is_some_and(|(m, n)| !m.is_empty() && !n.is_empty()) =>
        {
            s.as_ref()
        }
        _ => {
            return Err(Error::validation(
                "Supply the external identity of each original tax item.",
            ));
        }
    };
    let id = |field: &str| match map.get(field) {
        Some(Value::Int(n)) if *n > 0 => Ok(*n),
        _ => Err(Error::validation(format!("Supply the original {field}."))),
    };
    let amount = |field: &str| match map.get(field) {
        Some(Value::Str(s)) => Decimal::from_str_exact(s)
            .map(|n| n.normalize().to_string())
            .map_err(|_| Error::validation(format!("Supply an exact signed decimal for {field}."))),
        _ => Err(Error::validation(format!(
            "Supply an exact signed decimal for {field}."
        ))),
    };
    Ok(
        json!({"line_ref":reference,"account_id":id("account_id")?,"tax_id":id("tax_id")?,
              "repartition_id":id("repartition_id")?,"currency_id":id("currency_id")?,
              "balance":amount("balance")?,"amount_currency":amount("amount_currency")?}),
    )
}

#[methods(AccountMove, addon = "account")]
impl AccountMove {
    /// Identify and validate every existing tax item against the issued bill or invoice.
    /// Later draft synchronization and normal posting retain the original tax accounts.
    #[method]
    #[rpc(effect = write)]
    pub async fn action_adopt_issued_tax_items(
        this: &RecordSet<AccountMove>,
        tx: &mut Transaction,
        document_ref: String,
        items: Vec<Value>,
    ) -> Result<()> {
        let doc = this.as_records();
        if !doc.env().su()
            && !tx
                .has_group(doc.env(), "account.group_account_manager")
                .await?
        {
            return Err(Error::access(
                "Only Accounting Managers can adopt issued tax items.",
            ));
        }
        doc.check_access(tx, Operation::Write).await?;
        if doc.ids().len() != 1 || !(1..=500).contains(&items.len()) {
            return Err(Error::validation(
                "Select one document and supply its 1 to 500 original tax items.",
            ));
        }
        let originals = items.iter().map(item).collect::<Result<Vec<_>>>()?;
        tx.flush().await?;
        tx.savepoint(async |tx| Box::pin(adopt(tx, doc, document_ref, originals)).await)
            .await
    }
}

async fn adopt(
    tx: &mut Transaction,
    doc: &Records,
    reference: String,
    originals: Vec<Json>,
) -> Result<()> {
    let refs = std::slice::from_ref(&reference);
    let (_, ids) =
        crate::history_entry::resolve_and_lock(tx, doc, "account.move", refs, refs).await?;
    let mid = ids[0];
    let header=tx.query("SELECT state,move_type,company_id::bigint,currency_id::bigint,issued_tax_items,
        (SELECT count(*) FROM account_move_line l WHERE l.move_id=m.id AND l.display_type='tax'),COALESCE(m.own_tax_rate,false) OR EXISTS (SELECT 1 FROM account_move_line p JOIN account_move_line_account_tax_rel r ON r.account_move_line_id=p.id JOIN account_tax t ON t.id=r.account_tax_id WHERE p.move_id=m.id AND p.display_type='product' AND t.exchange_rate='tax') FROM account_move m WHERE m.id=$1",&[&mid]).await?;
    let h = &header[0];
    let state = h.get::<_, String>(0);
    let kind = h.get::<_, String>(1);
    let previous = h.get::<_, Option<Json>>(4);
    if !super::is_invoice(&kind)
        || !matches!(state.as_str(), "draft" | "posted")
        || (previous.is_none() && state != "draft")
        || h.get::<_, i64>(5) != originals.len() as i64
    {
        return Err(Error::validation(
            "Supply every tax item on the original staged draft; a posted document only accepts its recorded evidence.",
        ));
    }
    if previous.is_none() && h.get::<_, bool>(6) {
        return Err(Error::validation(
            "A tax of this document has its own exchange rate, so the issued tax items cannot be adopted. Set the tax to the rate of the document while issued documents are imported.",
        ));
    }
    let payload = Json::Array(originals);
    let fiscal_kind = if super::is_refund(&kind) {
        "refund"
    } else {
        "invoice"
    };
    let rows = tx
        .query(
            include_str!("issued_tax.sql"),
            &[&mid, &payload, &fiscal_kind],
        )
        .await?;
    if rows.len() != h.get::<_, i64>(5) as usize {
        return Err(Error::validation(
            "The original tax identity, posting account, signed amounts, currency, repartition or legal company differs from the staged ledger.",
        ));
    }
    let mut unique = BTreeSet::new();
    let mut evidence = Vec::with_capacity(rows.len());
    for r in &rows {
        if !unique.insert(r.get::<_, i64>(0)) {
            return Err(Error::validation(
                "Every original tax item must be identified exactly once.",
            ));
        }
        evidence.push(r.get::<_, Json>(5));
    }
    for (model, column) in [
        ("account.move.line", 0),
        ("account.account", 1),
        ("account.tax", 2),
        ("account.tax.repartition.line", 3),
        ("res.currency", 4),
    ] {
        let ids = rows
            .iter()
            .map(|r| r.get::<_, i64>(column))
            .collect::<BTreeSet<_>>();
        doc.env()
            .records(model)?
            .browse(ids)?
            .check_access(tx, Operation::Read)
            .await?;
    }
    let proof = json!({"document_ref":reference,"company_id":h.get::<_,i64>(2),"currency_id":h.get::<_,i64>(3),"move_type":kind,"items":evidence});
    if let Some(old) = previous {
        if old != proof {
            return Err(Error::validation(
                "The supplied tax ledger differs from the original evidence already recorded.",
            ));
        }
    } else {
        tx.execute("UPDATE account_move SET issued_tax_items=$2,write_uid=$3,write_date=timezone('UTC',now()) WHERE id=$1",&[&mid,&proof,&doc.env().uid()]).await?;
        doc.modified_external(tx, &["issued_tax_items"]).await?;
    }
    if state == "draft" {
        Box::pin(super::sync::verify_issued_tax(tx, doc.env(), mid)).await?;
    }
    Ok(())
}

/// Protect identified draft items even when a caller requests a deferred balance check.
/// The invoice header is normally already prefetched by commercial synchronization.
pub(crate) async fn protect_items(
    tx: &mut Transaction,
    records: &Records,
    moves: &[i64],
) -> Result<()> {
    let headers = records
        .env()
        .records("account.move")?
        .browse(moves.iter().copied())?;
    for value in headers.cells(tx, "issued_tax_items").await? {
        if let Cell::Json(receipt) = value {
            let ids = records.ids().into_iter().collect::<BTreeSet<_>>();
            let facts = receipt["items"]
                .as_array()
                .ok_or_else(|| Error::invariant("Invalid original tax items."))?;
            if facts
                .iter()
                .any(|f| f["line_id"].as_i64().is_some_and(|id| ids.contains(&id)))
            {
                return Err(Error::user(
                    "Original tax items cannot be edited or removed.",
                ));
            }
        }
    }
    Ok(())
}
