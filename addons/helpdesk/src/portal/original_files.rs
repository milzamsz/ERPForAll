// SPDX-License-Identifier: MIT OR Apache-2.0
//! Restore a complete dated message and its staged files in a single transaction.
use super::{
    Customer, Ticket, bounded,
    correspondence::{Message, RESTORING, restore_messages},
    invalid_row,
    models::PublicFile,
    public_env,
};
use crate::history::OriginalFields;
use erp_sdk::{attachments, prelude::*, serde_json};
use std::collections::{BTreeMap, BTreeSet};

#[derive(PartialEq)]
struct Evidence {
    name: String,
    mimetype: String,
    size: i64,
    sha256: String,
}

struct Upload {
    source_key: String,
    proof: Evidence,
    upload_id: Option<String>,
}

impl Upload {
    fn parse(value: serde_json::Value) -> Result<Self> {
        let mut fields = OriginalFields::open(value)?;
        let source_key: String = fields.take("source_key")?;
        let proof = Evidence {
            name: fields.take("name")?,
            mimetype: fields.take("mimetype")?,
            size: fields.take("size")?,
            sha256: fields.take("sha256")?,
        };
        let upload_id = fields.take("upload_id")?;
        fields.finish()?;
        bounded(&source_key, 255, "an original file ID")?;
        bounded(&proof.name, 255, "an original filename")?;
        bounded(&proof.mimetype, 255, "an original media type")?;
        if proof.name.contains(['/', '\\'])
            || proof.name.chars().any(char::is_control)
            || proof.mimetype.chars().any(char::is_control)
            || proof.size < 0
            || proof.sha256.len() != 64
            || !proof
                .sha256
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            return Err(Error::validation(
                "Use an original filename, media type, byte count and lowercase SHA-256.",
            ));
        }
        Ok(Self {
            source_key,
            proof,
            upload_id,
        })
    }
}

#[methods(Ticket, addon = "helpdesk")]
impl Ticket {
    /// Restore previously public file evidence. Upload credentials may be omitted on an exact replay.
    #[method]
    #[rpc(effect=write)]
    async fn restore_public_file_message(
        this: &RecordSet<Ticket>,
        tx: &mut Transaction,
        original: String,
    ) -> Result<i64> {
        if original.len() > 4 * 1024 * 1024 {
            return Err(Error::validation(
                "Send at most 4 MiB of original message and file metadata.",
            ));
        }
        let mut payload = OriginalFields::open(serde_json::from_str(&original).map_err(|_| {
            Error::validation("Supply an original message with its file evidence.")
        })?)?;
        let message = Message::parse(payload.take("message")?)?;
        let input: Vec<serde_json::Value> = payload.take("files")?;
        payload.finish()?;
        if input.is_empty() || input.len() > 250 {
            return Err(Error::validation(
                "Supply one to 250 previously public files for this original message.",
            ));
        }
        let uploads = input
            .into_iter()
            .map(Upload::parse)
            .collect::<Result<Vec<_>>>()?;
        let keys: BTreeSet<_> = uploads.iter().map(|f| &f.source_key).collect();
        if keys.len() != uploads.len() {
            return Err(Error::validation(
                "Each file in the original message needs a unique source ID.",
            ));
        }
        let ticket = this.as_records();
        let id = ticket.ensure_one()?.int()?;
        tx.savepoint(async move |tx| {
            // restore_messages locks and authorizes the particular ticket before admitting its original.
            let ids = restore_messages(ticket, tx, vec![message], true).await?;
            let &[update] = ids.as_slice() else {
                return Err(Error::invariant("Expected one restored public message."));
            };
            let existing = tx.query(
                "SELECT f.source_key,f.filename,f.original_mimetype,b.size,encode(b.sha256,'hex')
                 FROM helpdesk_public_file f JOIN ir_attachment a ON a.id=f.attachment_id
                 JOIN ir_blob b ON b.id=a.blob_id WHERE f.update_id=$1",&[&update]
            ).await?;
            if !existing.is_empty() {
                let originals: BTreeMap<String, Evidence> = existing
                    .into_iter()
                    .map(|r| {
                        (
                            r.get(0),
                            Evidence {
                                name: r.get(1),
                                mimetype: r.get(2),
                                size: r.get(3),
                                sha256: r.get(4),
                            },
                        )
                    })
                    .collect();
                if originals.len() != uploads.len()
                    || uploads
                        .iter()
                        .any(|f| originals.get(&f.source_key) != Some(&f.proof))
                {
                    return Err(Error::validation(
                        "The original message was restored with different files.",
                    ));
                }
                return Ok(update);
            }
            let company = ticket.related(tx, "company_id").await?.int()?;
            let env =
                public_env(ticket.env(), company)?.with_context([(RESTORING, Value::Bool(true))]);
            let mut rows = Vec::with_capacity(uploads.len());
            for file in uploads {
                let stored = if let Some(token) = file.upload_id {
                    attachments::bind_upload(tx, "helpdesk.ticket", id, &file.proof.name, &token)
                        .await?
                } else if file.proof.size == 0 {
                    attachments::store(tx, "helpdesk.ticket", id, &file.proof.name, Vec::new())
                        .await?
                } else {
                    return Err(Error::validation(
                        "Stage every original file before restoring its message.",
                    ));
                };
                if stored.size != file.proof.size || stored.sha256 != file.proof.sha256 {
                    return Err(Error::validation(
                        "The staged file differs from the original size or SHA-256.",
                    ));
                }
                rows.push(
                    RawVals::new()
                        .set_cell("update_id", Cell::Id(update))
                        .set_cell("attachment_id", Cell::Id(stored.id))
                        .set_cell("source_key", Cell::Str(file.source_key.into()))
                        .set_cell("filename", Cell::Str(file.proof.name.into()))
                        .set_cell("original_mimetype", Cell::Str(file.proof.mimetype.into())),
                );
            }
            env.records("helpdesk.public.file")?
                .create(tx, rows)
                .await?;
            Ok(update)
        })
        .await
    }

    /// A download address names a file and no company, and the session then holds all companies of
    /// the customer. The ticket is checked in its own company, if the session holds that one.
    #[method]
    async fn _can_read_portal_attachment(
        this: &RecordSet<Ticket>,
        tx: &mut Transaction,
        attachment_id: i64,
    ) -> Result<bool> {
        let id = this.as_records().ensure_one()?.int()?;
        let rows = tx
            .query(
                "SELECT t.company_id::bigint FROM helpdesk_public_file f
              JOIN helpdesk_update u ON u.id=f.update_id JOIN helpdesk_ticket t ON t.id=u.ticket_id
              WHERE f.attachment_id=$1 AND t.id=$2 AND u.source_key IS NOT NULL",
                &[&attachment_id, &id],
            )
            .await?;
        let Some(row) = rows.first() else {
            return Ok(false);
        };
        let company: i64 = row.try_get(0).map_err(|_| invalid_row())?;
        let env = this.env();
        if !tx.companies(env).await?.iter().any(|c| c.get() == company) {
            return Ok(false);
        }
        let customer = Customer::identify(tx, &env.with_company(company)?).await?;
        customer.ticket(tx, id).await?;
        Ok(true)
    }
}

#[methods(PublicFile, addon = "helpdesk")]
impl PublicFile {
    #[method(override)]
    async fn create(
        this: &RecordSet<PublicFile>,
        tx: &mut Transaction,
        vals_list: Vec<RawVals>,
        sup: Super,
    ) -> Result<Records> {
        let privileged =
            this.env().su() && this.env().context().get(RESTORING) == Some(Value::Bool(true));
        if vals_list.iter().any(|v| {
            v.contains("source_key")
                || v.contains("attachment_id")
                || v.contains("original_mimetype")
        }) && !privileged
        {
            return Err(Error::validation(
                "Restore original files through the ticket.",
            ));
        }
        sup.call(tx, this.as_records(), (vals_list,)).await
    }
    #[method(override)]
    async fn write(
        this: &RecordSet<PublicFile>,
        tx: &mut Transaction,
        vals: RawVals,
        sup: Super,
    ) -> Result<()> {
        if vals.contains("source_key")
            || vals.contains("attachment_id")
            || vals.contains("original_mimetype")
        {
            return Err(Error::validation(
                "Original public file evidence cannot be changed.",
            ));
        }
        immutable(tx, this.as_records(), "id").await?;
        sup.call(tx, this.as_records(), (vals,)).await
    }
    #[method(override)]
    async fn unlink(this: &RecordSet<PublicFile>, tx: &mut Transaction, sup: Super) -> Result<()> {
        immutable(tx, this.as_records(), "id").await?;
        sup.call(tx, this.as_records(), ()).await
    }
}

async fn immutable(tx: &mut Transaction, rows: &Records, column: &'static str) -> Result<()> {
    let query = format!(
        "SELECT 1 FROM helpdesk_public_file WHERE {column}=ANY($1::bigint[]) AND attachment_id IS NOT NULL LIMIT 1"
    );
    if !tx.query(&query, &[&rows.ids()]).await?.is_empty() {
        return Err(Error::access(
            "This attachment is unavailable for modification.",
        ));
    }
    Ok(())
}

erp_sdk::model_ref!(Attachment = "ir.attachment");
#[extend(Attachment, addon = "helpdesk")]
pub struct OriginalAttachment {}

#[methods(Attachment, addon = "helpdesk")]
impl OriginalAttachment {
    #[method(override)]
    async fn erp_share_content(
        this: &RecordSet<Attachment>,
        tx: &mut Transaction,
        public_read: bool,
        lifetime_seconds: i64,
        sup: Super,
    ) -> Result<String> {
        immutable(tx, this.as_records(), "attachment_id").await?;
        sup.call(tx, this.as_records(), (public_read, lifetime_seconds))
            .await
    }
    #[method(override)]
    async fn write(
        this: &RecordSet<Attachment>,
        tx: &mut Transaction,
        vals: RawVals,
        sup: Super,
    ) -> Result<()> {
        immutable(tx, this.as_records(), "attachment_id").await?;
        sup.call(tx, this.as_records(), (vals,)).await
    }
    #[method(override)]
    async fn unlink(this: &RecordSet<Attachment>, tx: &mut Transaction, sup: Super) -> Result<()> {
        immutable(tx, this.as_records(), "attachment_id").await?;
        sup.call(tx, this.as_records(), ()).await
    }
}
