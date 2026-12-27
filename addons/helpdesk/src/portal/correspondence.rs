// SPDX-License-Identifier: MIT OR Apache-2.0
//! Restore original public messages without publishing a new reply or disclosing private thread metadata.
use super::{Ticket, bounded, models::PublicUpdate, public_env};
use crate::history::OriginalFields;
use erp_sdk::prelude::*;
use erp_sdk::{Operation, serde_json};
use std::collections::{BTreeMap, BTreeSet};

pub(super) const RESTORING: &str = "__helpdesk_public_history_restore";

#[derive(PartialEq)]
pub(super) struct Message {
    source_key: String,
    author: String,
    author_partner_id: Option<i64>,
    occurred_at: String,
    body: String,
    literal_links: Vec<[usize; 2]>,
}

impl Message {
    pub(super) fn parse(value: serde_json::Value) -> Result<Self> {
        let mut fields = OriginalFields::open(value)?;
        let result = Self {
            source_key: fields.take("source_key")?,
            author: fields.take("author")?,
            author_partner_id: fields.take("author_partner_id")?,
            occurred_at: fields.take("occurred_at")?,
            body: fields.take("body")?,
            literal_links: fields
                .take::<Option<_>>("literal_links")?
                .unwrap_or_default(),
        };
        fields.finish()?;
        Ok(result)
    }

    fn values(&self, ticket: i64, with_files: bool) -> Result<RawVals> {
        bounded(&self.source_key, 255, "an original public message ID")?;
        bounded(&self.author, 512, "an original public author")?;
        if !with_files || !self.body.is_empty() {
            bounded(&self.body, 512 * 1024, "original public text")?;
        }
        let time = DateTime::parse_odoo(&self.occurred_at)
            .filter(|v| v.to_string() == self.occurred_at)
            .ok_or_else(|| {
                Error::validation("Use a UTC timestamp in YYYY-MM-DD HH:MM:SS format.")
            })?;
        let mut values = RawVals::new()
            .set_cell("ticket_id", Cell::Id(ticket))
            .set_cell("kind", Cell::Str("correspondence".into()))
            .set_cell("source_key", Cell::Str(self.source_key.as_str().into()))
            .set_cell("public_author", Cell::Str(self.author.as_str().into()))
            .set_cell("occurred_at", Cell::DateTime(time))
            .set_cell("body", Cell::Str(self.body.as_str().into()));
        if !self.literal_links.is_empty() {
            validate_literal_links(&self.body, &self.literal_links)?;
            values.insert(
                "literal_links".into(),
                Cell::Json(Arc::new(serde_json::json!(self.literal_links))),
            );
        }
        if let Some(partner) = self.author_partner_id {
            if partner <= 0 {
                return Err(Error::validation("Choose a valid original author contact."));
            }
            values.insert("original_author_id".into(), Cell::Id(partner));
        }
        Ok(values)
    }
}

/// Walk the body once. JavaScript counts UTF-16 code units, while Rust slices use UTF-8 bytes.
fn validate_literal_links(body: &str, ranges: &[[usize; 2]]) -> Result<()> {
    if ranges.len() > 256 {
        return Err(Error::validation(
            "Declare at most 256 original links per message.",
        ));
    }
    let invalid_range =
        || Error::validation("Use ordered, non-overlapping character ranges for original links.");
    let mut chars = body.char_indices();
    let (mut units, mut byte) = (0, 0);
    let mut advance = |target| {
        while units < target {
            let (offset, ch) = chars.next().ok_or_else(invalid_range)?;
            units += ch.len_utf16();
            byte = offset + ch.len_utf8();
        }
        if units == target {
            Ok(byte)
        } else {
            Err(invalid_range())
        }
    };
    for &[start, end] in ranges {
        if end <= start {
            return Err(invalid_range());
        }
        let begin = advance(start)?;
        let address = &body[begin..advance(end)?];
        let valid = address.len() <= 4096
            && address.strip_prefix("https://").is_some_and(|rest| {
                let host = rest.split(['/', '?', '#']).next().unwrap_or_default();
                !host.is_empty() && !host.contains('@')
            })
            && !address
                .chars()
                .any(|ch| ch.is_whitespace() || ch.is_control() || ch == '\\')
            && erp_sdk::Url::parse(address).is_ok_and(|url| url.has_host());
        if !valid {
            return Err(Error::validation(
                "An original link must display its full HTTPS address without credentials.",
            ));
        }
    }
    Ok(())
}

#[methods(Ticket, addon = "helpdesk")]
impl Ticket {
    /// The caller supplies only previously public text. Source notes and recipients have no input field.
    #[method]
    #[rpc(effect=write)]
    async fn restore_public_text(
        this: &RecordSet<Ticket>,
        tx: &mut Transaction,
        original: String,
    ) -> Result<Vec<i64>> {
        if original.len() > 4 * 1024 * 1024 {
            return Err(Error::validation(
                "Send at most 4 MiB of original public text per call.",
            ));
        }
        let input: Vec<serde_json::Value> = serde_json::from_str(&original)
            .map_err(|_| Error::validation("Invalid original public text. Supply the ID, public author, UTC time and text of each message."))?;
        if input.is_empty() || input.len() > 250 {
            return Err(Error::validation(
                "Restore one to 250 original public messages per call.",
            ));
        }
        let messages = input
            .into_iter()
            .map(Message::parse)
            .collect::<Result<Vec<_>>>()?;
        restore_messages(this.as_records(), tx, messages, false).await
    }
}

pub(super) async fn restore_messages(
    ticket: &Records,
    tx: &mut Transaction,
    messages: Vec<Message>,
    with_files: bool,
) -> Result<Vec<i64>> {
    let id = ticket.ensure_one()?.int()?;
    if !tx
        .has_group(ticket.env(), "helpdesk.group_helpdesk_manager")
        .await?
    {
        return Err(Error::access(
            "Only a Helpdesk manager may restore original public messages.",
        ));
    }
    ticket.check_access(tx, Operation::Write).await?;
    if ticket.cell(tx, "original_source").await?.is_null() {
        return Err(Error::validation(
            "Restore the original ticket before importing its correspondence.",
        ));
    }
    let mut seen = BTreeSet::new();
    let mut vals = Vec::with_capacity(messages.len());
    for msg in &messages {
        if !seen.insert(&msg.source_key) {
            return Err(Error::validation(
                "Each original public message ID must be unique in the batch.",
            ));
        }
        vals.push(msg.values(id, with_files)?);
    }
    ticket.lock_for_update(tx, true).await?;
    let keys: Vec<&str> = messages.iter().map(|v| v.source_key.as_str()).collect();
    let company = ticket.related(tx, "company_id").await?.int()?;
    let authors: BTreeSet<i64> = messages
        .iter()
        .filter_map(|m| m.author_partner_id)
        .collect();
    if !authors.is_empty() {
        let authors: Vec<i64> = authors.into_iter().collect();
        ticket
            .env()
            .records("res.partner")?
            .browse(authors.iter().copied())?
            .check_access(tx, Operation::Read)
            .await?;
        let count:i64=tx.query("SELECT count(*) FROM res_partner WHERE id=ANY($1::bigint[]) AND (company_id IS NULL OR company_id=$2)",&[&authors,&company]).await?[0].get(0);
        if count != authors.len() as i64 {
            return Err(Error::validation(
                "Choose original authors available in the ticket company.",
            ));
        }
    }
    let mut stored = BTreeMap::new();
    let rows = tx
            .query(
                "SELECT id::bigint,source_key,public_author,original_author_id::bigint,
                    to_char(occurred_at,'YYYY-MM-DD HH24:MI:SS'),coalesce(body,''),
                    EXISTS(SELECT FROM helpdesk_public_file f WHERE f.update_id=helpdesk_update.id AND f.attachment_id IS NOT NULL),
                    coalesce(literal_links,'[]'::jsonb)
               FROM helpdesk_update WHERE ticket_id=$1 AND source_key=ANY($2::text[])",
                &[&id, &keys],
            )
            .await?;
    for row in rows {
        if row.get::<_, bool>(6) != with_files {
            return Err(Error::validation(
                "This original message has different file evidence.",
            ));
        }
        let msg = Message {
            source_key: row.get(1),
            author: row.get(2),
            author_partner_id: row.get(3),
            occurred_at: row.get(4),
            body: row.get(5),
            literal_links: serde_json::from_value(row.get(7))
                .map_err(|_| Error::validation("Invalid stored original message links."))?,
        };
        stored.insert(msg.source_key.clone(), (row.get::<_, i64>(0), msg));
    }
    let mut ids = vec![0; messages.len()];
    let mut new = Vec::new();
    let mut positions = Vec::new();
    for (i, (msg, values)) in messages.iter().zip(vals).enumerate() {
        if let Some((existing, previous)) = stored.get(&msg.source_key) {
            if previous != msg {
                return Err(Error::validation(
                    "The original public message ID is already bound to different evidence.",
                ));
            }
            ids[i] = *existing;
        } else {
            positions.push(i);
            new.push(values);
        }
    }
    if !new.is_empty() {
        let env = public_env(ticket.env(), company)?.with_context([(RESTORING, Value::Bool(true))]);
        let records = env.records("helpdesk.update")?.create(tx, new).await?;
        for (i, message) in positions.into_iter().zip(records.ids()) {
            ids[i] = message;
        }
    }
    Ok(ids)
}

#[methods(PublicUpdate, addon = "helpdesk")]
impl PublicUpdate {
    #[method(override)]
    async fn create(
        this: &RecordSet<PublicUpdate>,
        tx: &mut Transaction,
        vals_list: Vec<RawVals>,
        sup: Super,
    ) -> Result<Records> {
        let trusted = this.env().su();
        let restoring = trusted && this.env().context().get(RESTORING) == Some(Value::Bool(true));
        if vals_list.iter().any(|v| {
            let restored = v.contains("source_key")
                || v.contains("literal_links")
                || v.contains("original_author_id")
                || v.get("kind") == Some(&Cell::Str("correspondence".into()));
            (restored && !restoring) || (v.contains("public_author") && !trusted)
        }) {
            return Err(Error::validation(
                "Restore original public text through its ticket.",
            ));
        }
        sup.call(tx, this.as_records(), (vals_list,)).await
    }
    #[method(override)]
    async fn write(
        this: &RecordSet<PublicUpdate>,
        tx: &mut Transaction,
        vals: RawVals,
        sup: Super,
    ) -> Result<()> {
        if vals.contains("source_key")
            || vals.contains("literal_links")
            || vals.contains("public_author")
            || vals.contains("original_author_id")
            || vals.get("kind") == Some(&Cell::Str("correspondence".into()))
        {
            return Err(Error::validation(
                "Original public correspondence cannot be changed.",
            ));
        }
        immutable(tx, this.as_records()).await?;
        sup.call(tx, this.as_records(), (vals,)).await
    }
    #[method(override)]
    async fn unlink(
        this: &RecordSet<PublicUpdate>,
        tx: &mut Transaction,
        sup: Super,
    ) -> Result<()> {
        immutable(tx, this.as_records()).await?;
        sup.call(tx, this.as_records(), ()).await
    }
}

async fn immutable(tx: &mut Transaction, rows: &Records) -> Result<()> {
    if !tx.query("SELECT 1 FROM helpdesk_update WHERE id=ANY($1::bigint[]) AND source_key IS NOT NULL LIMIT 1",&[&rows.ids()]).await?.is_empty() {
        return Err(Error::validation("Original public correspondence cannot be changed."));
    }
    Ok(())
}
