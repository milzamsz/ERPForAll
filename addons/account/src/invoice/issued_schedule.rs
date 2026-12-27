// SPDX-License-Identifier: MIT OR Apache-2.0
//! Post an imported commercial document on its own existing settlement items.
#![allow(
    clippy::too_many_arguments,
    reason = "The generated RPC method has one array per typed archive column."
)]
use std::collections::{BTreeMap, BTreeSet};

use erp_sdk::Operation;
use erp_sdk::prelude::*;
use erp_sdk::serde_json::{Value as Json, json};

use crate::moves::AccountMove;

mod commercial_parent;

struct IssuedParty {
    reference: String,
    items: Vec<String>,
    archive: Option<(String, String)>,
}

pub(super) const LOOKUP_CONTEXT: &str = "lookup_issued_installments";

#[methods(AccountMove, addon = "account")]
impl AccountMove {
    /// Verify each staged installment by external identity and both signed currencies.
    /// The issued document date and each installment maturity are independent. The
    /// normal posting action still computes commercial lines, taxes and open items.
    #[method]
    #[rpc(effect = write)]
    pub async fn action_post_with_issued_installments(
        this: &RecordSet<AccountMove>,
        tx: &mut Transaction,
        document_ref: String,
        issued_due: String,
        line_refs: Vec<String>,
        maturities: Vec<String>,
        balances: Vec<String>,
        amounts_currency: Vec<String>,
    ) -> Result<()> {
        Box::pin(post_original(
            this,
            tx,
            document_ref,
            issued_due,
            line_refs,
            maturities,
            balances,
            amounts_currency,
            None,
        ))
        .await
    }

    /// Post an issued document retaining its billing address and its identified
    /// commercial parent's ledger items. Every financial item needs its original ID.
    #[method]
    #[rpc(effect = write)]
    pub async fn action_post_with_issued_commercial_parent(
        this: &RecordSet<AccountMove>,
        tx: &mut Transaction,
        document_ref: String,
        issued_due: String,
        line_refs: Vec<String>,
        maturities: Vec<String>,
        balances: Vec<String>,
        amounts_currency: Vec<String>,
        commercial_parent_ref: String,
        financial_line_refs: Vec<String>,
    ) -> Result<()> {
        Box::pin(post_original(
            this,
            tx,
            document_ref,
            issued_due,
            line_refs,
            maturities,
            balances,
            amounts_currency,
            Some(IssuedParty {
                reference: commercial_parent_ref,
                items: financial_line_refs,
                archive: None,
            }),
        ))
        .await
    }
    /// Restore the independently identified ledger counterparty on all original financial
    /// items. Retain both contact identities and the digest of the archived source.
    #[method]
    #[rpc(effect = write)]
    pub async fn action_post_with_issued_ledger_party(
        this: &RecordSet<AccountMove>,
        tx: &mut Transaction,
        document_ref: String,
        issued_due: String,
        line_refs: Vec<String>,
        maturities: Vec<String>,
        balances: Vec<String>,
        amounts_currency: Vec<String>,
        ledger_party_ref: String,
        financial_line_refs: Vec<String>,
        billing_contact_ref: String,
        source_sha256: String,
    ) -> Result<()> {
        Box::pin(post_original(
            this,
            tx,
            document_ref,
            issued_due,
            line_refs,
            maturities,
            balances,
            amounts_currency,
            Some(IssuedParty {
                reference: ledger_party_ref,
                items: financial_line_refs,
                archive: Some((billing_contact_ref, source_sha256)),
            }),
        ))
        .await
    }
}

async fn post_original(
    this: &RecordSet<AccountMove>,
    tx: &mut Transaction,
    document_ref: String,
    issued_due: String,
    line_refs: Vec<String>,
    maturities: Vec<String>,
    balances: Vec<String>,
    amounts_currency: Vec<String>,
    commercial_parent: Option<IssuedParty>,
) -> Result<()> {
    let env = this.env();
    if !env.su() && !tx.has_group(env, "account.group_account_manager").await? {
        return Err(Error::access(
            "Only Accounting Managers can post an original installment schedule.",
        ));
    }
    this.as_records().check_access(tx, Operation::Write).await?;
    let count = line_refs.len();
    if this.ids().len() != 1
        || !(1..=200).contains(&count)
        || maturities.len() != count
        || balances.len() != count
        || amounts_currency.len() != count
    {
        return Err(Error::validation(
            "Supply one commercial document and 1 to 200 complete installments.",
        ));
    }
    let date = |v: &str| {
        Date::parse_odoo(v)
            .filter(|d| d.to_string() == v)
            .ok_or_else(|| Error::validation("Supply a valid ISO date for each issued date."))
    };
    let amount = |v: &str| {
        Decimal::from_str_exact(v).map_err(|_| {
            Error::validation("Supply an exact decimal string for each installment amount.")
        })
    };
    let issued_due = date(&issued_due)?;
    let mut schedule = BTreeMap::new();
    for (((alias, due), balance), foreign) in line_refs
        .into_iter()
        .zip(maturities)
        .zip(balances)
        .zip(amounts_currency)
    {
        if alias.len() > 512
            || !alias
                .split_once('.')
                .is_some_and(|(m, n)| !m.is_empty() && !n.is_empty())
            || schedule
                .insert(alias, (date(&due)?, amount(&balance)?, amount(&foreign)?))
                .is_some()
        {
            return Err(Error::validation(
                "Each original installment needs a distinct qualified external ID.",
            ));
        }
    }
    tx.flush().await?;
    tx.savepoint(async |tx| {
        let doc = this.as_records();
        let Some((mid, original)) = Box::pin(prepare(
            tx,
            doc,
            &document_ref,
            issued_due,
            &schedule,
            commercial_parent.as_ref(),
        ))
        .await?
        else {
            return Ok(());
        };
        let adopting = doc.with_context([(LOOKUP_CONTEXT, Value::Int(mid))]);
        // Invoke the whole addon method chain. Confirmed purchase and sales orders
        // own posting checks which are outside Accounting's base implementation.
        Box::pin(adopting.call::<_, ()>(tx, "_post_required", ())).await?;
        if commercial_parent.is_some() {
            Box::pin(commercial_parent::check_posted_header(tx, mid)).await?;
        }
        if ledger_digest(tx, mid).await? != original {
            return Err(Error::validation(
                "Normal posting would replace or change an original journal item.",
            ));
        }
        Ok(())
    })
    .await
}

pub(super) async fn for_sync(tx: &mut Transaction, mid: i64) -> Result<Option<(i64, Option<i64>)>> {
    let rows = tx
        .query(
            "SELECT id,COALESCE(issued_installments#>>'{source,ledger_party,id}',
                                    issued_installments#>>'{source,commercial_parent,id}')::bigint
                        FROM account_move WHERE id=$1 AND issued_installments IS NOT NULL",
            &[&mid],
        )
        .await?;
    Ok(rows.first().map(|row| (row.get(0), row.get(1))))
}

/// A native post may regenerate dynamic items. Fail the owning transaction if it
/// replaces a staged journal item or changes its accounting substance.
async fn ledger_digest(tx: &mut Transaction, mid: i64) -> Result<String> {
    tx.flush().await?;
    let row = tx.query(include_str!("issued_ledger.sql"), &[&mid]).await?;
    row[0].try_get(0).map_err(|e| Error::db(e.to_string()))
}

async fn prepare(
    tx: &mut Transaction,
    doc: &Records,
    reference: &str,
    issued_due: Date,
    schedule: &BTreeMap<String, (Date, Decimal, Decimal)>,
    commercial_parent: Option<&IssuedParty>,
) -> Result<Option<(i64, String)>> {
    let refs = [reference.to_owned()];
    let (_, mids) =
        crate::history_entry::resolve_and_lock(tx, doc, "account.move", &refs, &refs).await?;
    let mid = mids[0];
    let header=tx.query("SELECT state,move_type,company_id::bigint,currency_id::bigint,partner_id::bigint,
                invoice_date_due::text,issued_installments,
                (SELECT count(*) FROM account_move_line l WHERE l.move_id=m.id AND l.display_type='payment_term'),
                partner_bank_id::bigint,
                (SELECT p.commercial_partner_id::bigint FROM res_partner p WHERE p.id=m.partner_id)
                FROM account_move m WHERE m.id=$1", &[&mid]).await?;
    let h = header
        .first()
        .ok_or_else(|| Error::validation("The imported document is unavailable."))?;
    let state = h.get::<_, String>(0);
    let kind = h.get::<_, String>(1);
    let company = h.get::<_, i64>(2);
    let currency = h.get::<_, i64>(3);
    let partner = h.get::<_, Option<i64>>(4).ok_or_else(|| {
        Error::validation("The issued document must name its commercial partner.")
    })?;
    let old = h.get::<_, Option<Json>>(6);
    if !super::is_invoice(&kind) || h.get::<_, i64>(7) != schedule.len() as i64 {
        return Err(Error::validation(
            "The issued schedule must cover every existing installment on a commercial document.",
        ));
    }
    if old.is_none() && state != "draft" {
        return Err(Error::user(
            "Only a staged draft can first adopt an issued schedule.",
        ));
    }
    // Documents issued before their items moved to the firm keep the contact on them.
    let firm = h.get::<_, Option<i64>>(9).unwrap_or(partner);
    let mut ledger_partners = vec![partner, firm];
    let mut parent_evidence = None;
    if let Some(party) = commercial_parent {
        Box::pin(super::bank::validate_recipient(tx, doc)).await?;
        let (id, evidence) = Box::pin(commercial_parent::verify(
            tx,
            doc,
            mid,
            company,
            [partner, firm],
            party,
            state == "draft" && old.is_none(),
        ))
        .await?;
        ledger_partners = vec![id];
        parent_evidence = Some((
            if party.archive.is_some() {
                "ledger_party"
            } else {
                "commercial_parent"
            },
            evidence,
        ));
    }
    let aliases: Vec<_> = schedule.keys().cloned().collect();
    let rows=tx.query(
        "SELECT e.alias, l.id::bigint, l.date_maturity::text, l.balance::text, l.amount_currency::text,
                l.account_id::bigint, a.account_type
           FROM unnest($1::text[]) e(alias)
           JOIN ir_model_data x ON x.model='account.move.line' AND x.module=split_part(e.alias,'.',1)
                                AND x.name=substr(e.alias,strpos(e.alias,'.')+1)
           JOIN account_move_line l ON l.id=x.res_id
           JOIN account_account a ON a.id=l.account_id
          WHERE l.move_id=$2 AND l.display_type='payment_term' AND l.company_id=$3
            AND l.currency_id=$4 AND l.partner_id=ANY($5) AND l.balance IS NOT NULL AND l.amount_currency IS NOT NULL
          ORDER BY l.id FOR UPDATE OF l FOR SHARE OF x", &[&aliases,&mid,&company,&currency,&ledger_partners]).await?;
    if rows.len() != schedule.len() {
        return Err(Error::validation(
            "An installment identity, party, currency or legal company differs from the issued document.",
        ));
    }
    let expected_type = if super::is_sale(&kind) {
        "asset_receivable"
    } else {
        "liability_payable"
    };
    // Credit notes and negative commercial totals may invert the usual direction. All
    // original fractions must agree. The commercial synchronizer proves the exact sum.
    let negative = schedule
        .values()
        .flat_map(|(_, b, f)| [*b, *f])
        .find(|value| !value.is_zero())
        .is_some_and(|value| value.is_sign_negative());
    let mut ids = BTreeSet::new();
    let mut accounts = BTreeSet::new();
    let mut changed_ids = Vec::new();
    let mut changed_dates = Vec::new();
    let mut evidence = BTreeMap::new();
    for row in rows {
        let alias = row.get::<_, String>(0);
        let id = row.get::<_, i64>(1);
        let (due, base, foreign) = schedule[&alias];
        let amount = |col| {
            row.get::<_, String>(col).parse::<Decimal>().map_err(|_| {
                Error::validation("An installment amount exceeds the supported range.")
            })
        };
        let account = row.get::<_, i64>(5);
        if !ids.insert(id)
            || row.get::<_, String>(6) != expected_type
            || amount(3)? != base
            || amount(4)? != foreign
            || (base.is_zero() && foreign.is_zero() && schedule.len() != 1)
            || (!base.is_zero() && base.is_sign_negative() != negative)
            || (!foreign.is_zero() && foreign.is_sign_negative() != negative)
        {
            return Err(Error::validation(
                "An original installment has an ambiguous identity, incompatible account or different signed amount.",
            ));
        }
        accounts.insert(account);
        if row.get::<_, Option<String>>(2).as_deref() != Some(&due.to_string()) {
            changed_ids.push(id);
            changed_dates.push(due.to_string());
        }
        evidence.insert(alias,json!({"id":id,"maturity":due.to_string(),"balance":base.normalize().to_string(),"amount_currency":foreign.normalize().to_string()}));
    }
    if accounts.len() != 1 {
        return Err(Error::validation(
            "An issued schedule must retain a single original settlement account.",
        ));
    }
    let lines = doc.env().records("account.move.line")?.browse(ids)?;
    lines.check_access(tx, Operation::Write).await?;
    let mut issued = json!({"document_ref":reference,"issued_due":issued_due.to_string(),"company_id":company,"currency_id":currency,"partner_id":partner,"account_id":accounts.first(),"installments":evidence});
    if let Some((key, evidence)) = parent_evidence {
        issued[key] = evidence;
        issued["beneficiary_id"] = json!(h.get::<_, Option<i64>>(8));
    }
    if let Some(old) = old {
        if state == "posted"
            && old.get("source") == Some(&issued)
            && old.get("ledger_digest").and_then(Json::as_str)
                == Some(ledger_digest(tx, mid).await?.as_str())
            && changed_ids.is_empty()
            && h.get::<_, Option<String>>(5).as_deref() == Some(&issued_due.to_string())
        {
            return Ok(None);
        }
        return Err(Error::validation(
            "The issued schedule or its original document has changed.",
        ));
    }
    // These are party-checked draft control rows, locked above. Change every maturity
    // together; no amount or settlement field participates in this write.
    if !changed_ids.is_empty() {
        let updated = tx
            .execute(
                "UPDATE account_move_line l SET date_maturity=e.due::date,
            write_uid=$3,write_date=now() AT TIME ZONE 'UTC'
            FROM unnest($1::int8[],$2::text[]) e(id,due) WHERE l.id=e.id AND l.move_id=$4",
                &[&changed_ids, &changed_dates, &doc.env().uid(), &mid],
            )
            .await?;
        if updated != changed_ids.len() as u64 {
            return Err(Error::validation(
                "The original installment membership changed during posting.",
            ));
        }
        tx.invalidate_records(&lines, Some(&["date_maturity", "write_uid", "write_date"]))
            .await?;
    }
    let original_ledger = ledger_digest(tx, mid).await?;
    let audit = json!({"source":issued,"ledger_digest":original_ledger,"user_id":doc.env().uid(),"adopted_at":DateTime::now().to_string()});
    let updated = tx
        .execute(
            "UPDATE account_move SET invoice_date_due=$2::text::date, issued_installments=$3,
        write_uid=$4,write_date=now() AT TIME ZONE 'UTC'
        WHERE id=$1 AND state='draft' AND issued_installments IS NULL",
            &[&mid, &issued_due.to_string(), &audit, &doc.env().uid()],
        )
        .await?;
    if updated != 1 {
        return Err(Error::validation(
            "The original commercial document changed during posting.",
        ));
    }
    tx.invalidate_records(
        doc,
        Some(&[
            "invoice_date_due",
            "issued_installments",
            "write_uid",
            "write_date",
        ]),
    )
    .await?;
    Ok(Some((mid, original_ledger)))
}
