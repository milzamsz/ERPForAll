// SPDX-License-Identifier: MIT OR Apache-2.0
//! The sender's note about an email that did not arrive, and the deliveries whose job stopped.

use super::invalid_row;
use crate::activity::ScheduleRequest;
use erp_sdk::prelude::*;
use erp_sdk::{ErrorKind, Operation};

/// A stopped or revoked job never enters its handler again. A submission whose result was not
/// stored must stay visible for human review, and its sender is told. Call it as the superuser in
/// a transaction of its own on the ORM that serves the documents; it locks a bounded window across
/// serving nodes.
///
/// # Errors
/// The database's, and those of the notes that the caller must retry with its transaction.
pub async fn recover_stopped(tx: &mut Transaction) -> Result<()> {
    let stopped = tx
        .query(
            "WITH stopped AS (
             SELECT m.id,m.job_uuid,m.state FROM mail_outgoing m
             WHERE m.state IN ('pending','sending') AND m.job_uuid IS NOT NULL
               AND NOT EXISTS (SELECT FROM erp_job j WHERE j.job_uuid=m.job_uuid::uuid
                               AND j.state IN ('running','ready','held'))
             ORDER BY m.id LIMIT 64 FOR UPDATE OF m SKIP LOCKED
         ), changed AS (
             UPDATE mail_outgoing m SET
                  state=CASE WHEN s.state='sending' THEN 'uncertain' ELSE 'failed' END,
                  last_error=CASE WHEN s.state='sending' THEN 'Job stopped before recording the relay response.'
                                  ELSE 'Job stopped before relay submission.' END
             FROM stopped s WHERE m.id=s.id RETURNING m.id,m.job_uuid,m.state,m.last_error
         ), attempts AS (
             UPDATE mail_outgoing_attempt a SET outcome=c.state,detail=c.last_error
               FROM changed c WHERE a.outgoing_id=c.id AND a.job_uuid=c.job_uuid AND a.outcome='sending'
         )
         SELECT id::bigint FROM changed ORDER BY id",
            &[],
        )
        .await?;
    for row in &stopped {
        tell_sender(tx, row.try_get(0).map_err(|_| invalid_row())?).await?;
    }
    Ok(())
}

/// Leave the sender one open activity on the document when an email failed for good or may not
/// have arrived, and take it back once the relay accepted it after all. Call it after the state
/// was stored. Each address has its own activity, because its delivery ends in its own job.
///
/// # Errors
/// Only what the caller must retry with its transaction. The stored state stands without the
/// note: an email that the relay accepted must never go back to a state that sends it again.
pub(super) async fn tell_sender(tx: &mut Transaction, id: i64) -> Result<()> {
    match tx.savepoint(async |tx| note(tx, id).await).await {
        Err(e) if e.retries_transaction() || e.kind() == ErrorKind::Database => Err(e),
        Err(e)
            if !matches!(
                e.kind(),
                ErrorKind::Access
                    | ErrorKind::Missing
                    | ErrorKind::UserError
                    | ErrorKind::Validation
            ) =>
        {
            tracing::error!(target: "erp::mail::outgoing", delivery = id, kind = ?e.kind(), error = %e, "the sender was not told what became of an email");
            Ok(())
        }
        _ => Ok(()),
    }
}

async fn note(tx: &mut Transaction, id: i64) -> Result<()> {
    let rows = tx
        .query(
            "SELECT o.source_model::text,o.source_id::bigint,o.recipient::text,o.subject::text,
                    o.state::text,COALESCE(o.last_error,'')::text,u.id::bigint
               FROM mail_outgoing o JOIN mail_message m ON m.id=o.message_id
               JOIN res_users u ON u.id=m.create_uid
              WHERE o.id=$1::bigint AND u.active AND NOT COALESCE(u.share,false) AND u.id<>$2::bigint",
            &[&id, &erp_sdk::SUPERUSER_ID.get()],
        )
        .await?;
    let Some(row) = rows.first() else {
        return Ok(());
    };
    let text = |i: usize| row.try_get::<_, String>(i).map_err(|_| invalid_row());
    let (model, address, subject, reason) = (text(0)?, text(2)?, text(3)?, text(5)?);
    let record: i64 = row.try_get(1).map_err(|_| invalid_row())?;
    let sender: i64 = row.try_get(6).map_err(|_| invalid_row())?;
    let env = tx.env();
    let source = env.records(&model)?.browse([record])?;
    if !tx.has_method(source.model_id(), "activity_schedule") {
        return Ok(());
    }
    let failed = format!("Email \"{subject}\" to {address} was not delivered");
    let uncertain = format!("Email \"{subject}\" to {address} may not have arrived");
    let (summary, next) = match text(4)?.as_str() {
        "accepted" => (None, ""),
        "failed" => (
            Some(&failed),
            "Check the address and send the document again. If the address is right, ask your administrator to check the mail relay.",
        ),
        "uncertain" => (
            Some(&uncertain),
            "The mail server did not confirm it. Ask the recipient or your administrator before you send it again, so that it does not arrive twice.",
        ),
        _ => return Ok(()),
    };
    let open = env
        .records("mail.activity")?
        .search(
            tx,
            &(Domain::condition("res_model", Operator::Eq, model.as_str())?
                & Domain::condition("res_id", Operator::Eq, record)?
                & Domain::condition("user_id", Operator::Eq, sender)?
                & Domain::condition(
                    "summary",
                    Operator::In,
                    vec![failed.as_str(), uncertain.as_str()],
                )?),
        )
        .await?;
    for activity in open.iter() {
        if let Some(wanted) = summary
            && activity.cell(tx, "summary").await? == Cell::Str(wanted.as_str().into())
        {
            return Ok(());
        }
    }
    open.unlink(tx).await?;
    let Some(summary) = summary else {
        return Ok(());
    };
    // The caller is the superuser or whoever sent the email again, so the rights of the sender in
    // all own companies decide whether the document may still be named.
    let own = env
        .with_user(sender)
        .with_context([("allowed_company_ids", Value::list([]))]);
    if source.with_env(own).has_access(tx, Operation::Read).await? {
        let mut request = ScheduleRequest::new();
        request.summary = Some(summary.clone());
        request.note = Some(format!("{reason}\n{next}").trim_start().to_owned());
        request.user_id = Some(sender);
        source
            .call::<_, Option<Records>>(tx, "activity_schedule", (request,))
            .await?;
    }
    Ok(())
}
