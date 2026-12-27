// SPDX-License-Identifier: MIT OR Apache-2.0
//! Documents mail bridge: the user who has to send a requested file gets a to-do with the deadline
//! of the request. It moves with the deadline and the assignee, and goes away when the request is
//! received or cancelled. A bridge, so that `documents` stays installable without messaging.
use erp_addon_documents::FileRequest;
use erp_addon_mail::{MailActivityMixin, MailThread, ScheduleRequest};
use erp_sdk::prelude::*;
use erp_sdk::{Load, UserId};

erp_sdk::addon!(
    name = "documents_mail",
    depends = ["base", "documents", "mail"]
);

const TODO: &str = "mail.mail_activity_data_todo";

#[extend(FileRequest, addon = "documents_mail", inherit = [MailThread, MailActivityMixin])]
struct FileRequestThread {}

async fn close_todos(tx: &mut Transaction, requests: &Records) -> Result<()> {
    let todo = (vec![TODO.to_owned()], None::<i64>, true);
    requests
        .call::<_, bool>(tx, "activity_unlink", todo)
        .await?;
    Ok(())
}

/// The to-do made `user` a follower. The assignment was their only way to read the request, unless
/// they manage requests.
async fn forget(tx: &mut Transaction, request: &Records, user: i64) -> Result<()> {
    let manager = "documents.group_documents_manager";
    if tx
        .user_has_group(request.env(), UserId::new(user)?, manager)
        .await?
    {
        return Ok(());
    }
    let rows = tx
        .query("SELECT partner_id FROM res_users WHERE id=$1", &[&user])
        .await?;
    let contact: Option<i64> = match rows.first() {
        Some(row) => row
            .try_get(0)
            .map_err(|error| Error::db("Invalid user contact.").with_source(error))?,
        None => None,
    };
    if let Some(contact) = contact {
        request
            .call::<_, ()>(tx, "unfollow", (vec![contact],))
            .await?;
    }
    Ok(())
}

#[methods(FileRequest, addon = "documents_mail")]
impl FileRequestThread {
    #[method(override)]
    async fn erp_assign_user(
        this: &RecordSet<FileRequest>,
        tx: &mut Transaction,
        login: String,
        sup: Super,
    ) -> Result<bool> {
        let request = this.as_records();
        let before = request
            .read_with(tx, &["assignee_id", "create_uid"], Load::Raw)
            .await?;
        let assigned = sup.call(tx, request, (login,)).await?;
        close_todos(tx, request).await?;
        let rows = request
            .read_with(tx, &["name", "assignee_id", "deadline"], Load::Raw)
            .await?;
        let row = rows
            .first()
            .ok_or_else(|| Error::missing("The file request no longer exists."))?;
        let Some(Value::Int(assignee)) = row.get("assignee_id") else {
            return Err(Error::invariant("The file request has no assignee."));
        };
        if let Some(row) = before.first()
            && let Some(Value::Int(former)) = row.get("assignee_id")
            && former != assignee
            && row.get("create_uid") != Some(&Value::Int(*former))
        {
            forget(tx, request, *former).await?;
        }
        if *assignee == this.env().uid() {
            return Ok(assigned);
        }
        let mut todo = ScheduleRequest::new();
        todo.act_type_xmlid = Some(TODO.to_owned());
        todo.user_id = Some(*assignee);
        if let Some(Value::Date(deadline)) = row.get("deadline") {
            todo.date_deadline = Some(*deadline);
        }
        if let Some(Value::Str(name)) = row.get("name") {
            todo.summary = Some(format!("Submit the requested file: {name}"));
        }
        request
            .call::<_, Option<Records>>(tx, "activity_schedule", (todo,))
            .await?;
        Ok(assigned)
    }

    #[method(override)]
    async fn write(
        this: &RecordSet<FileRequest>,
        tx: &mut Transaction,
        vals: RawVals,
        sup: Super,
    ) -> Result<()> {
        let requests = this.as_records();
        // Only a request that is received or cancelled gets a new status.
        let closed = vals.contains("state");
        let deadline = match vals.get("deadline") {
            Some(Cell::Date(date)) => Some(*date),
            // Without a deadline the to-do is due today, as on a request that never had one.
            Some(_) => Some(this.env().context_today()?),
            None => None,
        };
        sup.call(tx, requests, (vals,)).await?;
        if closed {
            close_todos(tx, requests).await?;
        } else if deadline.is_some() {
            let todo = (
                vec![TODO.to_owned()],
                None::<i64>,
                deadline,
                None::<i64>,
                true,
            );
            requests
                .call::<_, Option<Records>>(tx, "activity_reschedule", todo)
                .await?;
        }
        Ok(())
    }
}
