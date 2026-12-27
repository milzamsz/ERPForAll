// SPDX-License-Identifier: MIT OR Apache-2.0
//! Administrators are told in the application about a scheduled action that keeps failing.
//! The extension lives here; `base` is not edited.

use erp_addon_base::group_graph::{GROUP_SYSTEM, Graph, group_by_xmlid};
use erp_addon_base::ir_cron::IrCron;
use erp_sdk::prelude::*;

/// `ir.cron` whose warnings become personal notifications.
#[extend(IrCron, addon = "mail")]
pub struct CronNotices {}

#[methods(IrCron, addon = "mail")]
impl CronNotices {
    /// Notify every active administrator, who opens the action from the notification. The message
    /// has no author: the action runs as one of them, and an author is not notified. The caller
    /// passes the action in superuser mode; an ordinary user cannot call this.
    #[method(override, sealed)]
    async fn _notify_admin(
        this: &RecordSet<IrCron>,
        tx: &mut Transaction,
        message: String,
        sup: Super,
    ) -> Result<()> {
        sup.call(tx, this.as_records(), (message.clone(),)).await?;
        let Some(group) = group_by_xmlid(tx, GROUP_SYSTEM).await? else {
            return Ok(());
        };
        let groups: Vec<i64> = Graph::load(tx).await?.down([group]).into_iter().collect();
        let text = |error| Error::db(format!("administrators of a scheduled action: {error}"));
        let mut contacts = Vec::new();
        for row in tx
            .query(
                "SELECT DISTINCT p.id::int8 FROM res_groups_users_rel r \
                 JOIN res_users u ON u.id = r.uid AND u.active \
                 JOIN res_partner p ON p.id = u.partner_id AND p.active \
                 WHERE r.gid = ANY($1) ORDER BY 1",
                &[&groups],
            )
            .await?
        {
            contacts.push(row.try_get::<_, i64>(0).map_err(text)?);
        }
        if contacts.is_empty() {
            return Ok(());
        }
        let cron = this.as_records().int()?;
        let rows = tx
            .query(
                "SELECT gen_random_uuid()::text, current_database()::text",
                &[],
            )
            .await?;
        let row = rows
            .first()
            .ok_or_else(|| Error::invariant("a message key query returned no row"))?;
        let uuid: String = row.try_get(0).map_err(text)?;
        let database: String = row.try_get(1).map_err(text)?;
        let key = crate::post::message_id(&uuid, cron, "ir.cron", &database);
        let mut body = String::new();
        crate::post::escape_into(&mut body, &message);
        let vals = RawVals::new()
            .set_cell("model", Cell::Str("ir.cron".into()))
            .set_cell("res_id", Cell::Id(cron))
            .set_cell("message_type", Cell::Str("user_notification".into()))
            .set_cell("message_id", Cell::Str(key.into()))
            .set_cell("subject", Cell::Str(message.into()))
            .set_cell("body", Cell::Str(body.into()))
            .set_commands(
                "notified_partner_ids",
                [Command::set(crate::post::rec_ids(&contacts, "partner")?)],
            );
        let sent = this
            .env()
            .records("mail.message")?
            .create(tx, vec![vals])
            .await?;
        crate::notification::posted(tx, sent.int()?)
    }
}
