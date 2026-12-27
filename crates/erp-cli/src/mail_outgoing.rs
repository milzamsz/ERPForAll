// SPDX-License-Identifier: MIT OR Apache-2.0
//! Connect the mail addon's transaction-free submission phase to the configured relay.
use crate::smtp;
use erp_addon_mail::outgoing::{self, Delivery, Envelope, PreparedSender, Transport};
use erp_fields::Result;
use erp_orm::{BeginOptions, BoxFuture, OperationIdentity, SUPERUSER_ID, Transaction};

pub(crate) struct SmtpAdapter;
impl Transport for SmtpAdapter {
    fn prepare<'a>(
        &'a self,
        tx: &'a mut Transaction,
        company: i64,
    ) -> BoxFuture<'a, Result<Box<dyn PreparedSender>>> {
        Box::pin(async move {
            let config = tx.env().generation_attachment::<smtp::RelayConfig>()?;
            let relay = smtp::resolve(tx, &config, company).await?;
            Ok(Box::new(relay) as Box<dyn PreparedSender>)
        })
    }
}
impl PreparedSender for smtp::Relay {
    fn send(self: Box<Self>, envelope: Envelope) -> BoxFuture<'static, Delivery> {
        Box::pin(async move {
            let message = smtp::Message {
                to: envelope.recipient,
                reply_to: envelope.reply_to,
                text: envelope.body,
                html: envelope.html,
                unsubscribe: envelope.unsubscribe,
                subject: envelope.subject,
                message_id: envelope.message_id,
                attachments: envelope
                    .attachments
                    .into_iter()
                    .map(|a| smtp::Attachment {
                        filename: a.filename,
                        content_type: a.mime_type,
                        bytes: a.bytes,
                    })
                    .collect(),
            };
            match smtp::send(&self, message).await {
                smtp::Delivery::Accepted => Delivery::Accepted,
                smtp::Delivery::Temporary(s) => Delivery::Temporary(s),
                smtp::Delivery::Permanent(s) => Delivery::Permanent(s),
                smtp::Delivery::Uncertain(s) => Delivery::Uncertain(s),
            }
        })
    }
}

/// Record the deliveries whose job stopped for good; see [`outgoing::recover_stopped`]. `served`
/// is the request ORM: the owner's maintenance ORM knows neither the documents nor activities.
pub(crate) async fn recover_stopped(served: &erp_orm::Orm) -> Result<()> {
    let mut tx = served
        .begin_opts(
            BeginOptions::new(SUPERUSER_ID).operation_identity(OperationIdentity::generate()?),
        )
        .await?;
    outgoing::recover_stopped(&mut tx).await?;
    tx.commit().await
}

#[cfg(test)]
mod tests;
