// SPDX-License-Identifier: MIT OR Apache-2.0
//! The automatic receipt reminder. Confirming an order that asks for it, or asking for it on a
//! confirmed order, queues one job for that order, run as that user. It looks at the order once a
//! day, so a new arrival date needs no new job, and ends when the vendor was reminded, the goods
//! are in or the order was cancelled.
use std::time::Duration;

use erp_addon_purchase::order::PurchaseOrder;
use erp_sdk::jobs::{
    ChunkResult, EnqueueRequest, HandlerRef, JobContext, JobError, JobHandler, JobKey, JobKindDecl,
    JobKindRequirement, OnDuplicate, RunOutcome,
};
use erp_sdk::prelude::*;
use erp_sdk::{BoxFuture, Records};

const KIND: &str = "purchase_mail.receipt_reminder";
const DAY: Duration = Duration::from_secs(86_400);

struct Remind;
erp_sdk::jobs::register_job_kind!(
    REMIND,
    JobKindDecl::new("purchase_mail", KIND, HandlerRef::Native(&Remind)).max_attempts(5)
);

/// Keep the registration linked wherever the application runs jobs.
pub fn job_kinds() -> &'static [JobKindRequirement] {
    std::hint::black_box(&REMIND);
    const REQUIRED: [JobKindRequirement; 1] =
        [JobKindRequirement::new(KIND, "erp-addon-purchase-mail")];
    &REQUIRED
}

// A step that returns "more" is due again at once; only a native handler can wait a day.
impl JobHandler for Remind {
    fn run<'a>(
        &'a self,
        ctx: &'a mut JobContext<'_>,
    ) -> BoxFuture<'a, std::result::Result<RunOutcome, JobError>> {
        Box::pin(async move {
            let id: i64 = ctx.payload()?;
            let report = ctx
                .chunk(move |tx| {
                    Box::pin(async move {
                        let order = tx.env().records("purchase.order")?.browse([id])?;
                        let waits: bool = order.call(tx, "_remind_when_due", ()).await?;
                        Ok(if waits {
                            ChunkResult::more((), 0, None)
                        } else {
                            ChunkResult::done((), 1)
                        })
                    })
                })
                .await?;
            Ok(if report.finished {
                RunOutcome::Done
            } else {
                RunOutcome::RescheduleAfter(DAY)
            })
        })
    }
}

/// Queue the first look at the confirmed orders of `orders` that still ask for a reminder.
pub(crate) async fn watch(tx: &mut Transaction, orders: &Records) -> Result<()> {
    tx.flush().await?;
    let rows = tx
        .query(
            "SELECT id::int8 FROM purchase_order WHERE id=ANY($1) AND state='purchase'
               AND receipt_reminder_email AND NOT COALESCE(mail_reminder_confirmed,false)
             ORDER BY id",
            &[&orders.ids()],
        )
        .await?;
    let env = orders.env().without_default_overrides();
    for row in rows {
        let id: i64 = row.try_get(0).map_err(crate::db)?;
        let key = JobKey::new(&format!("order:{id}"))?;
        let job = EnqueueRequest::new(KIND)
            .payload(&id)?
            .dedup(key, OnDuplicate::Earliest);
        tx.enqueue(&env, job).await?;
    }
    Ok(())
}

/// Remind the vendor of one order when its expected arrival is near, by the date of its company.
/// Answers whether to look again tomorrow. A past arrival is not announced, but its date may
/// still move; a vendor without an address may still get one.
pub(crate) async fn remind_when_due(
    tx: &mut Transaction,
    order: &RecordSet<PurchaseOrder>,
) -> Result<bool> {
    let id = order.as_records().ids();
    tx.flush().await?;
    // services are not received: they neither keep a reminder open nor end it
    let rows = tx
        .query(
            "SELECT o.state='purchase' AND o.receipt_reminder_email
                    AND NOT COALESCE(o.mail_reminder_confirmed,false)
                    AND COALESCE((SELECT bool_or(COALESCE(l.qty_received,0)<l.product_qty)
                        FROM purchase_order_line l JOIN product_product v ON v.id=l.product_id
                        JOIN product_template t ON t.id=v.product_tmpl_id AND t.type<>'service'
                        WHERE l.order_id=o.id),true),
                    COALESCE((o.date_planned AT TIME ZONE 'UTC' AT TIME ZONE c.tz)::date
                        -(transaction_timestamp() AT TIME ZONE c.tz)::date
                        BETWEEN 0 AND o.reminder_date_before_receipt,false)
                    AND COALESCE(btrim(p.email),'')<>''
             FROM purchase_order o JOIN res_company c ON c.id=o.company_id
             JOIN res_partner p ON p.id=o.partner_id WHERE o.id=ANY($1)",
            &[&id],
        )
        .await?;
    let Some(row) = rows.first() else {
        return Ok(false);
    };
    let (open, due): (bool, bool) = (
        row.try_get(0).map_err(crate::db)?,
        row.try_get(1).map_err(crate::db)?,
    );
    if !open || !due {
        return Ok(open);
    }
    order
        .as_records()
        .call::<_, Value>(tx, "action_send_receipt_reminder", ())
        .await?;
    Ok(false)
}
