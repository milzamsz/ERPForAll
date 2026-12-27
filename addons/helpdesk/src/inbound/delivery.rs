// SPDX-License-Identifier: MIT OR Apache-2.0
use super::*;

pub(super) struct Delivery {
    key: String,
    message_id: String,
    sender: String,
    subject: String,
    body: String,
    references: Vec<String>,
    attachments: Vec<(String, String)>,
    review: bool,
    sender_verified: bool,
    reason: String,
}

impl Delivery {
    pub(super) fn parse(payload: &str) -> Result<Self> {
        let invalid = || Error::validation("Invalid IMAP delivery.");
        if payload.len() > 800_000 {
            return Err(invalid());
        }
        let j: Json = erp_sdk::serde_json::from_str(payload).map_err(|_| invalid())?;
        let field = |name: &str, limit: usize| {
            j[name]
                .as_str()
                .filter(|s| s.len() <= limit && !s.contains('\0'))
                .map(str::to_owned)
                .ok_or_else(invalid)
        };
        let key = field("delivery_key", 32)?;
        let (epoch, uid) = key.split_once('/').ok_or_else(invalid)?;
        for n in [epoch, uid] {
            if !n.parse::<u32>().is_ok_and(|v| v > 0 && v.to_string() == n) {
                return Err(invalid());
            }
        }
        let refs = j["references"]
            .as_array()
            .filter(|r| r.len() <= 32)
            .ok_or_else(invalid)?;
        let references = refs
            .iter()
            .map(|r| {
                r.as_str()
                    .filter(|s| s.len() <= 500 && !s.chars().any(char::is_control))
                    .map(str::to_owned)
                    .ok_or_else(invalid)
            })
            .collect::<Result<_>>()?;
        let attachments = j["attachments"]
            .as_array()
            .filter(|a| a.len() <= 4)
            .ok_or_else(invalid)?
            .iter()
            .map(|a| {
                let name = a["filename"]
                    .as_str()
                    .filter(|n| {
                        !n.trim().is_empty()
                            && n.len() <= 200
                            && !n.contains(['/', '\\'])
                            && !n.chars().any(char::is_control)
                    })
                    .ok_or_else(invalid)?;
                let data = a["content"]
                    .as_str()
                    .filter(|s| !s.is_empty() && s.len() <= 512 * 1024)
                    .ok_or_else(invalid)?;
                Ok((name.to_owned(), data.to_owned()))
            })
            .collect::<Result<Vec<_>>>()?;
        if attachments
            .iter()
            .map(|(_, data)| data.len())
            .sum::<usize>()
            > 512 * 1024 + 8
        {
            return Err(invalid());
        }
        let subject = field("subject", 512)?;
        let sender = field("sender", 254)?;
        let message_id = field("message_id", 500)?;
        let body = field("body", 65536)?;
        let review = j["review"].as_bool().ok_or_else(invalid)?;
        if subject.is_empty()
            || [subject.as_str(), &sender, &message_id]
                .iter()
                .any(|s| s.chars().any(char::is_control))
            || (!review && (!sender.contains('@') || body.trim().is_empty()))
        {
            return Err(invalid());
        }
        Ok(Self {
            key,
            message_id,
            sender,
            subject,
            body,
            references,
            attachments,
            review,
            sender_verified: j["sender_verified"].as_bool().ok_or_else(invalid)?,
            reason: field("reason", 512)?,
        })
    }
}

pub(super) async fn receive(
    tx: &mut Transaction,
    mailbox: &Records,
    team: i64,
    company: i64,
    d: Delivery,
) -> Result<()> {
    let id = mailbox.ids()[0];
    // The mailbox row is locked in connector(). Dedup survives reconnect, UIDVALIDITY changes and
    // loss of the worker's acknowledgement after the ERP committed a delivery.
    if !tx.query("SELECT FROM helpdesk_incoming WHERE mailbox_id=$1 AND
        (delivery_key=$2::text OR ($3::text<>'' AND message_id=$3::text AND sender=$4::text)) LIMIT 1",
        &[&id,&d.key,&d.message_id,&d.sender]).await?.is_empty(){return Ok(());}
    let env = mailbox
        .env()
        .with_context_replaced(Context::new())
        .with_company(company)?
        .sudo(true);
    // The worker imports a mailbox in order. A message that cannot become a ticket, for example
    // because the team was archived, waits for review and does not hold back the mail behind it.
    // Any other error passes on, and the worker tries the message again.
    let routed = tx
        .savepoint(async |tx| route(tx, &env, team, company, &d).await)
        .await;
    let (disposition, ticket, reason) = match routed {
        Err(refused) if matches!(refused.kind(), ErrorKind::Validation | ErrorKind::UserError) => (
            "review",
            None,
            format!(
                "Helpdesk could not take this message. {}",
                refused.message()
            ),
        ),
        routed => routed?,
    };
    let mut reason = reason;
    let mut files = Cell::Null;
    if disposition == "review" && !d.attachments.is_empty() {
        let names: Vec<_> = d
            .attachments
            .iter()
            .map(|(name, _)| name.as_str())
            .collect();
        reason = format!("{reason} Files that go with it: {}.", names.join(", "));
        files = Cell::Json(Arc::new(d.attachments.iter().map(file).collect()));
    }
    let mut vals = RawVals::new()
        .set_cell("mailbox_id", Cell::Id(id))
        .set_cell("delivery_key", Cell::Str(d.key.into()))
        .set_cell(
            "message_id",
            if d.message_id.is_empty() {
                Cell::Null
            } else {
                Cell::Str(d.message_id.into())
            },
        )
        .set_cell("name", Cell::Str(d.subject.into()))
        .set_cell("sender", Cell::Str(d.sender.into()))
        .set_cell("body", Cell::Str(d.body.into()))
        .set_cell("reason", Cell::Str(reason.into()))
        .set_cell("files", files)
        .set_cell("disposition", Cell::Str(disposition.into()));
    if let Some(ticket) = ticket {
        vals = vals.set_cell("ticket_id", Cell::Id(ticket));
    }
    env.records("helpdesk.incoming")?
        .create(tx, vec![vals])
        .await?;
    Ok(())
}

fn file((name, content): &(String, String)) -> Json {
    erp_sdk::serde_json::json!({"filename": name, "content": content})
}

/// Bring a message to its ticket. Returns the disposition, the ticket and the reason to show.
async fn route(
    tx: &mut Transaction,
    env: &Env,
    team: i64,
    company: i64,
    d: &Delivery,
) -> Result<(&'static str, Option<i64>, String)> {
    let review = |reason: &str| Ok(("review", None, reason.to_owned()));
    if d.review {
        return review(&d.reason);
    }
    if d.references.is_empty() {
        // A From header is not proof of ownership of a contact. Agents associate a verified
        // reporter before any existing customer can see or receive updates about this ticket.
        let record = create_ticket(tx, env, team, &d.subject, &d.body, &d.sender).await?;
        publish(tx, &record, d).await?;
        let reason = "Verify the sender before assigning a customer.".to_owned();
        return Ok(("new", Some(record.int()?), reason));
    }
    if !d.sender_verified {
        return review(
            "The receiving mail server did not verify the sender. Review the message before routing.",
        );
    }
    // Accept replies only to a message we sent to this reporter, still on this ticket. The
    // ticket may have moved to another team since then.
    let rows = tx
        .query(
            "SELECT t.id::bigint FROM helpdesk_ticket t JOIN res_partner p ON p.id=t.partner_id
             WHERE t.company_id=$1 AND t.active AND NOT COALESCE(t.portal_named_only,false) AND lower(p.email)=lower($3::text)
             AND EXISTS (SELECT FROM mail_outgoing m WHERE m.source_model='helpdesk.ticket'
                 AND m.source_id=t.id AND m.company_id=$1 AND m.state='accepted'
                 AND m.smtp_message_id=ANY($2::text[]) AND lower(m.recipient)=lower($3::text))
             ORDER BY t.id LIMIT 2 FOR UPDATE OF t FOR SHARE OF p",
            &[&company, &d.references, &d.sender],
        )
        .await?;
    let [r] = &rows[..] else {
        return review("Email thread or sender could not be matched to one ticket.");
    };
    let tid: i64 = r.try_get(0).map_err(|_| bad())?;
    let record = env.records("helpdesk.ticket")?.browse([tid])?;
    if record.cell(tx, "state").await? == Cell::Str("resolved".into()) {
        record.call::<_, ()>(tx, "action_reopen", ()).await?;
    }
    publish(tx, &record, d).await?;
    crate::workflow::public_reply(tx, &record, false).await?;
    Ok(("reply", Some(tid), d.reason.clone()))
}

async fn publish(tx: &mut Transaction, ticket: &Records, d: &Delivery) -> Result<()> {
    let update = crate::portal::append_public(tx, ticket, "customer", &d.body, None).await?;
    for (name, content) in &d.attachments {
        crate::portal::attach_public(tx, ticket, update, name, content.clone()).await?;
    }
    Ok(())
}
