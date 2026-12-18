// SPDX-License-Identifier: MIT OR Apache-2.0
use super::*;
use erp_sdk::ErrorKind;
use std::collections::BTreeSet;

// Never store an upstream company's owner names on a downstream company's resolution.
// Re-evaluate the analysis with the reader's selected companies and current access rules.
pub(crate) async fn describe(
    env: &Env,
    tx: &mut Transaction,
    root: i64,
    day: Date,
    gross: Decimal,
) -> Result<String> {
    match trace(env,tx,root,day,gross).await {
        Ok(text)=>Ok(text),
        Err(e) if matches!(e.kind(),ErrorKind::Access|ErrorKind::AccessDenied|ErrorKind::Missing)=>{
            Ok("Select all companies in the ownership chain and check your access to their registers.".to_owned())
        }
        Err(e) if e.kind()==ErrorKind::Validation=>Ok(format!("Analysis unavailable. {}",e.message())),
        Err(e)=>Err(e),
    }
}

async fn trace(
    env: &Env,
    tx: &mut Transaction,
    root: i64,
    day: Date,
    gross: Decimal,
) -> Result<String> {
    let register = env.records("account.share.register")?.browse([root])?;
    register.check_access(tx, Operation::Read).await?;
    let issuer = register.related(tx, "company_id").await?;
    let currency = issuer.related(tx, "currency_id").await?.int()?;
    let step = resolution::increment(env, tx, currency).await?;
    let company = issuer.int()?;
    let allowed: BTreeSet<_> = tx
        .companies(env)
        .await?
        .into_iter()
        .map(|c| c.get())
        .collect();
    let mut graph = allocation::Network::new();
    let mut pending = BTreeSet::from([company]);
    while let Some(next) = pending.pop_first() {
        if graph.contains_key(&next) {
            continue;
        }
        if !env.su() && !allowed.contains(&next) {
            return Err(Error::access("Company not selected."));
        }
        let id = if next == company {
            root
        } else {
            register::effective(tx, env, next, day)
                .await?
                .ok_or_else(|| {
                    Error::validation(
                        "Confirm every group shareholder's register for the record date.",
                    )
                })?
        };
        let shares = register::owners(tx, env, id).await?;
        pending.extend(shares.iter().filter_map(|o| o.company));
        graph.insert(next, shares);
    }
    let amounts = allocation::interests(&graph, company, gross, &step)?;
    let recipients = env
        .records("res.partner")?
        .browse(amounts.keys().copied())?;
    recipients.check_access(tx, Operation::Read).await?;
    let mut report = Vec::with_capacity(amounts.len() + 1);
    report.push(format!("Economic interests on {day}. Amounts are in the issuer's currency. Only direct shareholders are payable."));
    for (partner, (percent, value)) in amounts {
        let Cell::Str(name) = recipients.browse([partner])?.cell(tx, "name").await? else {
            return Err(Error::validation("A shareholder name is missing."));
        };
        report.push(format!(
            "{name} · {}% · {}",
            percent.normalize(),
            value.normalize()
        ));
    }
    Ok(report.join("\n"))
}
