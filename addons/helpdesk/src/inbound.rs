// SPDX-License-Identifier: MIT OR Apache-2.0
//! Durable receipts for IMAP deliveries and customer notifications through the company mail queue.
use erp_sdk::prelude::*;
use erp_sdk::serde_json::Value as Json;
use erp_sdk::{Context, ErrorKind, Operation, RawVals, Records, UserId};

mod delivery;
mod review;

#[model(name = "helpdesk.mailbox", description = "Support Mailbox",
    company_access = parent(edge = "team_id"),
    keys = [key(name = "_team", fields = ["team_id"], message = "A team has one reply mailbox.")])]
pub struct Mailbox {
    #[field(char, required = true, string = "Email address")]
    pub name: Option<Arc<str>>,
    #[field(
        many2one,
        comodel = "helpdesk.team",
        required = true,
        ondelete = "restrict"
    )]
    pub team_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "res.users",
        required = true,
        ondelete = "restrict",
        string = "Connector user"
    )]
    pub user_id: Option<RecId>,
    #[field(boolean, default = true)]
    pub active: bool,
    #[field(datetime, readonly = true)]
    pub last_sync: Option<DateTime>,
    #[field(char, readonly = true)]
    pub connection_status: Option<Arc<str>>,
}

#[model(name = "helpdesk.incoming", description = "Received Support Email",
    company_access = parent(edge = "mailbox_id"),
    keys = [key(name = "_receipt", fields = ["mailbox_id","delivery_key"], message = "This delivery has already been imported."),
        key(name="_message_sender", fields=["mailbox_id","message_id","sender"], message="This email has already been received.")],
    indexes = [("_message", "(mailbox_id,message_id)")])]
pub struct Incoming {
    #[field(char, required = true, readonly = true, string = "Subject")]
    pub name: Option<Arc<str>>,
    #[field(
        many2one,
        comodel = "helpdesk.mailbox",
        required = true,
        readonly = true,
        ondelete = "restrict"
    )]
    pub mailbox_id: Option<RecId>,
    #[field(char, required = true, readonly = true)]
    pub delivery_key: Option<Arc<str>>,
    #[field(char, readonly = true)]
    pub message_id: Option<Arc<str>>,
    #[field(char, readonly = true)]
    pub sender: Option<Arc<str>>,
    #[field(text, readonly = true)]
    pub body: Option<Arc<str>>,
    #[field(char, readonly = true)]
    pub disposition: Option<Arc<str>>,
    #[field(text, readonly = true)]
    pub reason: Option<Arc<str>>,
    /// The files of a message that waits for review, by name and base64 content, until they are
    /// published with it. Its reason names them; no user reads them here.
    #[field(json, readonly = true, copy = false, groups = ".")]
    pub files: Option<Json>,
    #[field(
        many2one,
        comodel = "helpdesk.ticket",
        readonly = true,
        ondelete = "set null"
    )]
    pub ticket_id: Option<RecId>,
}

pub(super) fn bad() -> Error {
    Error::invariant("Invalid support mailbox data.")
}

async fn connector(records: &Records, tx: &mut Transaction) -> Result<(i64, i64)> {
    records
        .ensure_one()?
        .check_access(tx, Operation::Read)
        .await?;
    let rows = tx.query("SELECT b.team_id::bigint,t.company_id::bigint FROM helpdesk_mailbox b
        JOIN helpdesk_team t ON t.id=b.team_id WHERE b.id=$1 AND b.user_id=$2 AND b.active
        AND NOT EXISTS (SELECT FROM ir_config_parameter WHERE key='database.neutralized' AND value='true')
        FOR UPDATE OF b",&[&records.ids()[0], &records.env().uid()]).await?;
    let r = rows.first().ok_or_else(|| {
        Error::access("Mailbox connection is disabled or belongs to another user.")
    })?;
    let company: i64 = r.try_get(1).map_err(|_| bad())?;
    if records.env().company_id()? != Some(company) {
        return Err(Error::access("Select the mailbox company."));
    }
    Ok((r.try_get(0).map_err(|_| bad())?, company))
}

#[methods(Mailbox, addon = "helpdesk")]
impl Mailbox {
    #[method(override)]
    async fn write(
        this: &RecordSet<Mailbox>,
        tx: &mut Transaction,
        vals: RawVals,
        sup: Super,
    ) -> Result<()> {
        let records = this.as_records();
        records.check_access(tx, Operation::Write).await?;
        if let Some(team) = vals.get("team_id") {
            for mailbox in records.iter() {
                if &mailbox.cell(tx, "team_id").await? != team {
                    return Err(Error::validation(
                        "A mailbox is bound to one team. Archive it and configure the other team separately.",
                    ));
                }
            }
        }
        sup.call(tx, records, (vals,)).await
    }

    #[method]
    #[rpc(effect=write)]
    async fn action_test_connection(this: &RecordSet<Mailbox>, tx: &mut Transaction) -> Result<()> {
        let mailbox = this.ensure_one()?.as_records();
        mailbox.check_access(tx, Operation::Write).await?;
        if mailbox.cell(tx, "active").await? != Cell::Bool(true) {
            return Err(Error::validation(
                "Enable this mailbox before testing its connection.",
            ));
        }
        tx.execute("UPDATE helpdesk_mailbox SET connection_status='Awaiting next connector poll' WHERE id=$1", &[&mailbox.int()?]).await?;
        Ok(())
    }

    #[method]
    #[rpc(effect=write)]
    async fn receive_v1(
        this: &RecordSet<Mailbox>,
        tx: &mut Transaction,
        payload: String,
    ) -> Result<()> {
        let records = this.as_records();
        let (team, company) = connector(records, tx).await?;
        let data = delivery::Delivery::parse(&payload)?;
        delivery::receive(tx, records, team, company, data).await
    }

    #[method]
    #[rpc(effect=write)]
    async fn connection_v1(
        this: &RecordSet<Mailbox>,
        tx: &mut Transaction,
        status: String,
    ) -> Result<()> {
        let b = this.as_records();
        connector(b, tx).await?;
        if ![
            "connected",
            "synced",
            "connection_failed",
            "reconnect_required",
        ]
        .contains(&status.as_str())
        {
            return Err(Error::validation("Unknown mailbox connection status."));
        }
        tx.execute("UPDATE helpdesk_mailbox SET connection_status=$2::text,
          last_sync=CASE WHEN $2::text='synced' THEN timezone('UTC',now()) ELSE last_sync END WHERE id=$1",
          &[&b.ids()[0], &status]).await?;
        Ok(())
    }
}

/// Queue the public reply and its selected file, using the team mailbox as Reply-To.
pub(crate) async fn notify_customer(
    tx: &mut Transaction,
    ticket: &Records,
    body: &str,
    upload: Option<i64>,
) -> Result<()> {
    ticket
        .ensure_one()?
        .check_access(tx, Operation::Write)
        .await?;
    // Named audiences use the authenticated portal. An old reporting address is not a recipient grant.
    if !tx
        .query(
            "SELECT 1 FROM helpdesk_ticket WHERE id=$1 AND portal_named_only",
            &[&ticket.int()?],
        )
        .await?
        .is_empty()
    {
        return Ok(());
    }
    let rows = tx.query(
        "SELECT nullif(trim(p.email),''),t.reference::text,b.name::text,p.id::bigint,t.company_id::bigint
         FROM helpdesk_ticket t JOIN res_partner p ON p.id=t.partner_id
         LEFT JOIN helpdesk_mailbox b ON b.team_id=t.team_id AND b.active WHERE t.id=$1",
        &[&ticket.int()?]).await?;
    let r = rows
        .first()
        .ok_or_else(|| Error::user("Verify and link the customer before publishing an update."))?;
    let address: Option<String> = r.try_get(0).map_err(|_| bad())?;
    let Some(recipient) = address else {
        let partner: i64 = r.try_get(3).map_err(|_| bad())?;
        let company: i64 = r.try_get(4).map_err(|_| bad())?;
        let users = tx
            .query(
                "SELECT u.id::bigint FROM res_users u JOIN res_company_users_rel c
           ON c.user_id=u.id AND c.cid=$2 WHERE u.active AND u.partner_id=$1",
                &[&partner, &company],
            )
            .await?;
        let env = ticket.env().sudo(true);
        // An employee finds the answer through the menu, which is there while a team accepts them.
        let menu = env.records("res.company")?.browse([company])?;
        let employees = menu.cell(tx, "helpdesk_employee_tickets").await? == Cell::Bool(true);
        for row in users {
            let uid = UserId::new(row.try_get(0).map_err(|_| bad())?)?;
            if tx.user_has_group(&env, uid, "base.group_portal").await?
                || (employees && tx.user_has_group(&env, uid, "base.group_user").await?)
            {
                return Ok(());
            }
        }
        return Err(Error::user(
            "Set a verified customer email address or enable a portal account before replying.",
        ));
    };
    let reference: String = r.try_get(1).map_err(|_| bad())?;
    let reply: Option<String> = r.try_get(2).map_err(|_| bad())?;
    let attachment: Option<(String, Vec<u8>)> = if let Some(update) = upload {
        let files = tx
            .query(
                "SELECT f.filename::text, f.content FROM helpdesk_public_file f
             JOIN helpdesk_update u ON u.id=f.update_id
             WHERE u.id=$1 AND u.ticket_id=$2 AND u.kind='agent'",
                &[&update, &ticket.int()?],
            )
            .await?;
        let [file] = &files[..] else {
            return Err(Error::invariant(
                "Expected one attachment on the public reply.",
            ));
        };
        Some((
            file.try_get(0).map_err(|_| bad())?,
            file.try_get(1).map_err(|_| bad())?,
        ))
    } else {
        None
    };
    ticket
        .call::<_, ()>(
            tx,
            "_send_customer_email",
            (
                recipient,
                format!("[{reference}] Support update"),
                body.to_owned(),
                reply.unwrap_or_default(),
                attachment,
            ),
        )
        .await
}

pub(super) async fn create_ticket(
    tx: &mut Transaction,
    env: &Env,
    team: i64,
    subject: &str,
    body: &str,
    sender: &str,
) -> Result<Records> {
    let ticket = env
        .records("helpdesk.ticket")?
        .create(
            tx,
            vec![
                RawVals::new()
                    .set_cell("team_id", Cell::Id(team))
                    .set_cell("name", Cell::Str(subject.into()))
                    .set_cell("description", Cell::Str(body.into())),
            ],
        )
        .await?;
    crate::workflow::managed_write(
        tx,
        &ticket,
        RawVals::new().set_cell("email_from", Cell::Str(sender.into())),
    )
    .await?;
    Ok(ticket)
}
