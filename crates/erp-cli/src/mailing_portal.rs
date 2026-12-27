// SPDX-License-Identifier: MIT OR Apache-2.0
//! The anonymous visitor supplies one opaque code; each native handler accepts one fixed operation.
use erp_fields::Result;
use erp_orm::{BeginOptions, BoxFuture, Isolation, Orm, SUPERUSER_ID};
use erp_server::web::{MailingEvent, MailingPortal};

pub(crate) struct CampaignLinks;
impl MailingPortal for CampaignLinks {
    fn apply<'a>(
        &'a self,
        orm: &'a Orm,
        event: MailingEvent,
        token: &'a str,
    ) -> BoxFuture<'a, Result<Option<String>>> {
        Box::pin(async move {
            // The token carries the sole authority. No anonymous or authenticated caller controls
            // the model, record, address, destination or company selected by these fixed statements.
            // Visitors share counter rows, so every statement reads the latest committed counts.
            let mut tx = orm
                .begin_opts(BeginOptions::new(SUPERUSER_ID).isolation(Isolation::ReadCommitted))
                .await?;
            let target = match event {
                MailingEvent::Link => erp_addon_link_tracker::follow(&mut tx, token).await?,
                MailingEvent::Click => {
                    erp_addon_mass_mailing::tracking::clicked(&mut tx, token).await?
                }
                MailingEvent::Open => {
                    erp_addon_mass_mailing::tracking::opened(&mut tx, token).await?;
                    None
                }
                MailingEvent::Unsubscribe => {
                    erp_addon_mass_mailing::tracking::unsubscribe(&mut tx, token).await?;
                    None
                }
            };
            tx.commit().await?;
            Ok(target)
        })
    }
}
