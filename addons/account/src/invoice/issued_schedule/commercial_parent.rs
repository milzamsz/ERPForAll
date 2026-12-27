// SPDX-License-Identifier: MIT OR Apache-2.0
//! Verify a single identified commercial parent against every financial item on an issued draft.
use super::*;
use std::collections::BTreeSet;

pub(super) async fn verify(
    tx: &mut Transaction,
    doc: &Records,
    mid: i64,
    company: i64,
    [address, firm]: [i64; 2],
    party: &IssuedParty,
    draft: bool,
) -> Result<(i64, Json)> {
    let reference = &party.reference;
    let item_refs = &party.items;
    let qualified = |s: &str| {
        s.len() <= 512
            && s.split_once('.')
                .is_some_and(|(m, n)| !m.is_empty() && !n.is_empty())
    };
    if !qualified(reference)
        || !(1..=5000).contains(&item_refs.len())
        || item_refs.iter().any(|r| !qualified(r))
    {
        return Err(Error::validation(
            "Provide qualified external identities for the commercial parent and every financial item.",
        ));
    }
    let parent = if let Some((billing_ref, digest)) = &party.archive {
        if !qualified(billing_ref)
            || digest.len() != 64
            || !digest
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            return Err(Error::validation(
                "Supply the original billing identity and its lowercase SHA-256 evidence digest.",
            ));
        }
        let resolved=tx.query("SELECT p.id::int8 FROM ir_model_data x
          JOIN res_partner p ON p.id=x.res_id JOIN res_partner a ON a.id=$2
          JOIN ir_model_data b ON b.model='res.partner' AND b.res_id=a.id
            AND b.module=split_part($4,'.',1) AND b.name=substr($4,strpos($4,'.')+1)
          WHERE x.model='res.partner' AND x.module=split_part($1,'.',1) AND x.name=substr($1,strpos($1,'.')+1)
            AND p.id<>a.id AND (p.company_id IS NULL OR p.company_id=$3) AND (a.company_id IS NULL OR a.company_id=$3)
          FOR SHARE OF a,p,x,b",&[reference,&address,&company,billing_ref]).await?;
        if resolved.len() != 1 {
            return Err(Error::validation(
                "The original billing and ledger party identities must be distinct and available in this legal company.",
            ));
        }
        resolved[0].get::<_, i64>(0)
    } else {
        let parents = tx.query(
        "SELECT p.id::int8 FROM ir_model_data x JOIN res_partner p ON p.id=x.res_id
         JOIN res_partner a ON a.parent_id=p.id AND a.commercial_partner_id=p.id
         WHERE x.model='res.partner' AND x.module=split_part($1,'.',1) AND x.name=substr($1,strpos($1,'.')+1)
           AND a.id=$2 AND p.id<>a.id AND p.commercial_partner_id=p.id
           AND (p.company_id IS NULL OR p.company_id=$3) AND (a.company_id IS NULL OR a.company_id=$3)
         FOR SHARE OF a,p,x", &[&reference,&address,&company]).await?;
        parents.first().ok_or_else(|| Error::validation(
        "The original party must be the billing contact's direct commercial parent in this legal company."))?.get::<_,i64>(0)
    };
    doc.env()
        .records("res.partner")?
        .browse([address, parent])?
        .check_access(tx, Operation::Read)
        .await?;
    let all = tx.query("SELECT id::int8,display_type,company_id::int8,partner_id::int8 FROM account_move_line
                        WHERE move_id=$1 AND display_type NOT IN ('line_section','line_note') ORDER BY id FOR UPDATE", &[&mid]).await?;
    let mut ids = BTreeSet::new();
    let mut changed = Vec::new();
    for row in all {
        let id = row.get::<_, i64>(0);
        let party = row.get::<_, Option<i64>>(3);
        if row.get::<_, String>(1) == "tax_exchange" {
            return Err(Error::validation(crate::invoice::issued_tax::OWN_TAX_RATE));
        }
        if !matches!(
            row.get::<_, String>(1).as_str(),
            "product" | "tax" | "payment_term"
        ) || row.get::<_, Option<i64>>(2) != Some(company)
            || !(party == Some(parent)
                || (draft && (party == Some(address) || party == Some(firm))))
        {
            return Err(Error::validation(
                "Every original financial item must belong to this document's legal company and billing contact or its identified parent.",
            ));
        }
        ids.insert(id);
        if party != Some(parent) {
            changed.push(id);
        }
    }
    let aliases = tx
        .query(
            "SELECT e.alias,x.res_id::int8 FROM unnest($1::text[]) e(alias)
         JOIN ir_model_data x ON x.model='account.move.line' AND x.module=split_part(e.alias,'.',1)
           AND x.name=substr(e.alias,strpos(e.alias,'.')+1) ORDER BY x.id FOR SHARE OF x",
            &[&item_refs],
        )
        .await?;
    let identified: BTreeMap<String, i64> =
        aliases.into_iter().map(|r| (r.get(0), r.get(1))).collect();
    if ids.len() != item_refs.len()
        || identified.len() != ids.len()
        || identified.values().copied().collect::<BTreeSet<_>>() != ids
    {
        return Err(Error::validation(
            "The original identities must cover all financial items of this document exactly once.",
        ));
    }
    let lines = doc.env().records("account.move.line")?.browse(ids)?;
    lines.check_access(tx, Operation::Write).await?;
    if !changed.is_empty() {
        let n = tx.execute("UPDATE account_move_line SET partner_id=$1,write_uid=$2,write_date=now() AT TIME ZONE 'UTC'
                            WHERE id=ANY($3::int8[]) AND move_id=$4 AND partner_id=ANY($5)", &[&parent,&doc.env().uid(),&changed,&mid,&vec![address, firm]]).await?;
        if n != changed.len() as u64 {
            return Err(Error::validation(
                "An original financial item changed during commercial-parent adoption.",
            ));
        }
        tx.invalidate_records(&lines, Some(&["partner_id", "write_uid", "write_date"]))
            .await?;
    }
    let mut evidence = json!({"ref":reference,"id":parent,"items":identified});
    if let Some((address, digest)) = &party.archive {
        evidence["billing_ref"] = json!(address);
        evidence["source_sha256"] = json!(digest);
    }
    Ok((parent, evidence))
}

pub(super) async fn check_posted_header(tx: &mut Transaction, mid: i64) -> Result<()> {
    tx.flush().await?;
    let rows=tx.query("SELECT id FROM account_move WHERE id=$1 AND state='posted'
                 AND partner_id=(issued_installments#>>'{source,partner_id}')::bigint
                 AND partner_bank_id IS NOT DISTINCT FROM (issued_installments#>>'{source,beneficiary_id}')::bigint", &[&mid]).await?;
    if rows.is_empty() {
        return Err(Error::validation(
            "Posting would change the issued billing contact or its recipient bank.",
        ));
    }
    Ok(())
}
