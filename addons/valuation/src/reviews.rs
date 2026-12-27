// SPDX-License-Identifier: MIT OR Apache-2.0
//! The optional inbox records the same manager decision as the source form.
use erp_sdk::prelude::*;

/// The system can withdraw its own submissions. It has no user groups and cannot
/// act as an accounting manager on someone else's behalf.
pub(super) async fn can_withdraw_others(tx: &mut Transaction, env: &Env) -> Result<bool> {
    if env.principal().kind() == erp_sdk::PrincipalKind::System {
        return Ok(false);
    }
    tx.has_group(env, "account.group_account_manager").await
}

fn inbox(source: &Records) -> Result<Option<Records>> {
    let env = source.env();
    env.registry()
        .model("approval.workflow")
        .map(|_| env.records("approval.request.view"))
        .transpose()
}

pub(super) async fn submit(tx: &mut Transaction, source: &Records) -> Result<()> {
    let Some(reviews) = inbox(source)? else {
        return Ok(());
    };
    let id = source.int()?;
    let sql=match source.model_name(){
        "stock.cost.adjustment"=>"SELECT concat(a.name,' · Product #',a.product_id,' · ',a.amount,' ',c.name)
             FROM stock_cost_adjustment a JOIN res_company co ON co.id=a.company_id JOIN res_currency c ON c.id=co.currency_id
             WHERE a.id=$1 AND a.state='submitted'",
        "stock.posting.transition"=>"SELECT concat(name,' · Product #',product_id,' · ',old_method,' → ',new_method)
             FROM stock_posting_transition WHERE id=$1 AND state='submitted'",
        _=>return Err(Error::invariant("Unknown valuation review source.")),
    };
    let rows = tx.query(sql, &[&id]).await?;
    let title: String = rows
        .first()
        .ok_or_else(|| Error::validation("Submit the inventory document before review."))?
        .try_get(0)
        .map_err(|e| Error::db(e.to_string()))?;
    reviews
        .call::<_, bool>(
            tx,
            "_native_submit",
            (
                source.model_name().to_owned(),
                id,
                title,
                "account.group_account_manager".to_owned(),
                0_i64,
            ),
        )
        .await?;
    Ok(())
}

pub(super) async fn decide(tx: &mut Transaction, source: &Records) -> Result<bool> {
    let Some(reviews) = inbox(source)? else {
        return Ok(false);
    };
    reviews
        .call(
            tx,
            "_native_decide",
            (
                source.model_name().to_owned(),
                source.int()?,
                true,
                String::new(),
            ),
        )
        .await
}

pub(super) async fn cancel(tx: &mut Transaction, source: &Records) -> Result<()> {
    cancel_for(tx, source, "Withdrawn before posting").await
}

pub(super) async fn cancel_for(tx: &mut Transaction, source: &Records, reason: &str) -> Result<()> {
    if let Some(reviews) = inbox(source)? {
        reviews
            .call::<_, bool>(
                tx,
                "_native_cancel",
                (
                    source.model_name().to_owned(),
                    source.int()?,
                    reason.to_owned(),
                ),
            )
            .await?;
    }
    Ok(())
}

pub(super) async fn visible(tx: &mut Transaction, source: &Records) -> Result<Vec<i64>> {
    let Some(reviews) = inbox(source)? else {
        return Ok(Vec::new());
    };
    reviews
        .call(
            tx,
            "_native_visible",
            (source.model_name().to_owned(), source.ids()),
        )
        .await
}

pub(super) async fn open(tx: &mut Transaction, source: &Records) -> Result<Value> {
    inbox(source)?
        .ok_or_else(|| Error::validation("Enable document approvals first."))?
        .call(
            tx,
            "_native_open",
            (source.model_name().to_owned(), source.int()?),
        )
        .await
}
