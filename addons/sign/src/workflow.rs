// SPDX-License-Identifier: MIT OR Apache-2.0
use crate::recipient::DOWNLOAD_TTL;
use crate::{
    FieldKind, MAX_DOCUMENT_BYTES, MAX_DOCUMENTS, MAX_FIELDS, MAX_RECIPIENTS, Placement,
    SignRequest, SignRuntime, SignTemplate, serialize,
};
use erp_sdk::prelude::*;
use erp_sdk::serde_json::{Value as Json, json};
use erp_sdk::{ErrorKind, Operation, attachments};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct RecipientInput {
    pub name: String,
    pub email: String,
    pub role: String,
    pub sequence: i32,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct BatchInput {
    pub name: String,
    pub validity_days: i32,
    pub recipients: Vec<RecipientInput>,
}

impl erp_sdk::rpc::FromRpc for BatchInput {
    const EXPECTED: &str = "a Sign batch request";
    const SHAPE: erp_sdk::rpc::ArgShape = erp_sdk::rpc::ArgShape::Open(Self::EXPECTED);

    fn from_rpc(value: Option<Value>) -> std::result::Result<Self, erp_sdk::rpc::ArgError> {
        rpc_record(value)
    }
}

fn rpc_shape(value: &Value, depth: u8) -> Result<Json> {
    if depth > 5 {
        return Err(Error::validation("Sign parameters are too deeply nested."));
    }
    match value {
        Value::Bool(value) => Ok(Json::Bool(*value)),
        Value::False => Ok(Json::Bool(false)),
        Value::Int(value) => Ok(Json::from(*value)),
        Value::Float(value) => Ok(Json::from(*value)),
        Value::Str(value) => Ok(Json::from(value.as_ref())),
        Value::List(items) if items.len() <= 128 => items
            .iter()
            .map(|v| rpc_shape(v, depth + 1))
            .collect::<Result<Vec<_>>>()
            .map(Json::Array),
        Value::Map(items) if items.len() <= 16 => items
            .iter()
            .map(|(k, v)| Ok((k.clone(), rpc_shape(v, depth + 1)?)))
            .collect::<Result<erp_sdk::serde_json::Map<_, _>>>()
            .map(Json::Object),
        _ => Err(Error::validation(
            "Enter valid Sign field or recipient parameters.",
        )),
    }
}

fn rpc_record<T: serde::de::DeserializeOwned>(
    value: Option<Value>,
) -> std::result::Result<T, erp_sdk::rpc::ArgError> {
    use erp_sdk::rpc::ArgError;
    let value = value.ok_or(ArgError::Missing)?;
    let json = rpc_shape(&value, 0).map_err(ArgError::Invalid)?;
    erp_sdk::serde_json::from_value(json).map_err(|_| {
        ArgError::Invalid(Error::validation(
            "Enter valid Sign field or recipient parameters.",
        ))
    })
}

impl erp_sdk::rpc::FromRpc for Placement {
    const EXPECTED: &str = "a signing field placement";
    const SHAPE: erp_sdk::rpc::ArgShape = erp_sdk::rpc::ArgShape::Open(Self::EXPECTED);

    fn from_rpc(value: Option<Value>) -> std::result::Result<Self, erp_sdk::rpc::ArgError> {
        rpc_record(value)
    }
}

impl erp_sdk::rpc::FromRpc for RecipientInput {
    const EXPECTED: &str = "a signing recipient";
    const SHAPE: erp_sdk::rpc::ArgShape = erp_sdk::rpc::ArgShape::Open(Self::EXPECTED);

    fn from_rpc(value: Option<Value>) -> std::result::Result<Self, erp_sdk::rpc::ArgError> {
        rpc_record(value)
    }
}

#[derive(Debug, Clone)]
pub(crate) struct Request {
    pub id: i64,
    pub company: i64,
    pub sender: i64,
    pub name: String,
    pub state: String,
    pub validity: i32,
    pub expires: Option<i64>,
    pub profile: Option<String>,
    pub seal_error: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct Document {
    pub id: i64,
    pub name: String,
    #[serde(skip)]
    pub attachment_id: i64,
    pub source_sha256: String,
    pub fields: Vec<Placement>,
    #[serde(skip)]
    pub sealed_id: Option<i64>,
    #[serde(skip)]
    pub sealed_sha256: Option<String>,
}

pub(crate) fn inconsistent() -> Error {
    Error::invariant("Stored Sign records are inconsistent.")
}

pub(crate) fn unavailable() -> Error {
    Error::access("This signing invitation is unavailable.")
}

pub(crate) async fn now(tx: &mut Transaction) -> Result<i64> {
    let rows = tx
        .query(
            "SELECT floor(extract(epoch FROM clock_timestamp()))::bigint",
            &[],
        )
        .await?;
    rows.first()
        .ok_or_else(inconsistent)?
        .try_get(0)
        .map_err(|_| inconsistent())
}

pub(crate) async fn request(tx: &mut Transaction, id: i64, lock: bool) -> Result<Request> {
    tx.flush().await?;
    let sql = if lock {
        "SELECT id::bigint,company_id::bigint,sender_id::bigint,name,state,validity_days,expires_epoch,seal_profile,seal_error FROM sign_request WHERE id=$1 FOR UPDATE"
    } else {
        "SELECT id::bigint,company_id::bigint,sender_id::bigint,name,state,validity_days,expires_epoch,seal_profile,seal_error FROM sign_request WHERE id=$1"
    };
    let rows = tx.query(sql, &[&id]).await?;
    let r = rows.first().ok_or_else(unavailable)?;
    Ok(Request {
        id: r.try_get(0).map_err(|_| inconsistent())?,
        company: r.try_get(1).map_err(|_| inconsistent())?,
        sender: r.try_get(2).map_err(|_| inconsistent())?,
        name: r.try_get(3).map_err(|_| inconsistent())?,
        state: r.try_get(4).map_err(|_| inconsistent())?,
        validity: r.try_get(5).map_err(|_| inconsistent())?,
        expires: r.try_get(6).map_err(|_| inconsistent())?,
        profile: r.try_get(7).map_err(|_| inconsistent())?,
        seal_error: r.try_get(8).map_err(|_| inconsistent())?,
    })
}

pub(crate) async fn lock_draft(tx: &mut Transaction, id: i64) -> Result<Request> {
    let req = request(tx, id, true).await?;
    if req.state != "draft" {
        return Err(Error::validation(
            "This Sign request has been sent and its contents are frozen.",
        ));
    }
    Ok(req)
}

pub(crate) async fn transition(tx: &mut Transaction, req: &Request, state: &str) -> Result<()> {
    let changed = tx.execute(
        "UPDATE sign_request SET state=$2,write_date=clock_timestamp() WHERE id=$1 AND state=$3",
        &[&req.id,&state,&req.state],
    ).await?;
    if changed != 1 {
        return Err(inconsistent());
    }
    if matches!(state, "completed" | "declined" | "expired") {
        crate::jobs::tell_sender(tx, req).await?;
    }
    Ok(())
}

pub(crate) async fn evidence(
    tx: &mut Transaction,
    req: &Request,
    recipient: Option<i64>,
    event: &str,
    details: Json,
) -> Result<()> {
    let at = now(tx).await?;
    tx.execute(
        "INSERT INTO sign_evidence (name,request_id,recipient_id,company_id,occurred_epoch,details) VALUES ($1,$2,$3,$4,$5,$6)",
        &[&event,&req.id,&recipient,&req.company,&at,&details],
    ).await?;
    Ok(())
}

pub(crate) async fn documents(
    tx: &mut Transaction,
    request: i64,
    template: bool,
) -> Result<Vec<Document>> {
    let column = if template {
        "template_id"
    } else {
        "request_id"
    };
    let rows = tx.query(&format!(
        "SELECT id::bigint,name,source_attachment_id::bigint,source_sha256,fields,sealed_attachment_id::bigint,sealed_sha256
         FROM sign_document WHERE {column}=$1 ORDER BY id LIMIT {}", MAX_DOCUMENTS+1
    ), &[&request]).await?;
    if rows.len() > MAX_DOCUMENTS {
        return Err(inconsistent());
    }
    rows.iter()
        .map(|r| {
            let fields: Json = r.try_get(4).map_err(|_| inconsistent())?;
            Ok(Document {
                id: r.try_get(0).map_err(|_| inconsistent())?,
                name: r.try_get(1).map_err(|_| inconsistent())?,
                attachment_id: r.try_get(2).map_err(|_| inconsistent())?,
                source_sha256: r.try_get(3).map_err(|_| inconsistent())?,
                fields: erp_sdk::serde_json::from_value(fields).map_err(|_| inconsistent())?,
                sealed_id: r.try_get(5).map_err(|_| inconsistent())?,
                sealed_sha256: r.try_get(6).map_err(|_| inconsistent())?,
            })
        })
        .collect()
}

pub(crate) fn validate_placements(fields: &[Placement]) -> Result<()> {
    if fields.len() > MAX_FIELDS {
        return Err(Error::validation(
            "A PDF supports up to 128 signing fields.",
        ));
    }
    let mut keys = BTreeSet::new();
    for field in fields {
        let choices = matches!(field.kind, FieldKind::Selection | FieldKind::Radio);
        if choices {
            let unique: BTreeSet<&str> = field.options.iter().map(String::as_str).collect();
            if !(2..=30).contains(&field.options.len())
                || unique.len() != field.options.len()
                || field.options.iter().any(|s| {
                    s.trim().is_empty() || s.len() > 180 || s.chars().any(char::is_control)
                })
            {
                return Err(Error::validation(
                    "Give each selection field 2 to 30 distinct choices.",
                ));
            }
        } else if !field.options.is_empty() {
            return Err(Error::validation(
                "Only selection or radio fields can define choices.",
            ));
        }
        if !identifier(&field.key) || !identifier(&field.role) || !keys.insert(&field.key) {
            return Err(Error::validation(
                "Signing fields need distinct identifiers and a role.",
            ));
        }
        if field.page == 0
            || field.page > 1000
            || ![field.x, field.y, field.width, field.height]
                .iter()
                .all(|n| n.is_finite() && (0.0..=1.0).contains(n))
            || field.width < 0.001
            || field.height < 0.001
            || field.x + field.width > 1.0 + f64::EPSILON
            || field.y + field.height > 1.0 + f64::EPSILON
        {
            return Err(Error::validation(
                "Place every signing field inside its PDF page.",
            ));
        }
    }
    Ok(())
}

fn identifier(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 48
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
}

fn pdf_name(name: &str) -> Result<&str> {
    let name = name.trim();
    if name.len() < 5
        || name.len() > 180
        || !name.to_ascii_lowercase().ends_with(".pdf")
        || name
            .chars()
            .any(|c| c.is_control() || matches!(c, '/' | '\\'))
    {
        return Err(Error::validation(
            "Enter a PDF filename with no paths or control characters.",
        ));
    }
    Ok(name)
}

fn validate_pdf(bytes: &[u8]) -> Result<()> {
    if bytes.len() as u64 > MAX_DOCUMENT_BYTES || !bytes.starts_with(b"%PDF-") {
        return Err(Error::validation("Supply a PDF of at most 16 MiB."));
    }
    Ok(())
}

/// A refusal of the signing worker, with the file it is about.
fn refused(name: &str, error: Error) -> Error {
    if error.kind() == ErrorKind::Validation {
        Error::validation(format!("{name}: {error}"))
    } else {
        error
    }
}

/// Refuse a PDF that can never be sealed while it is chosen, not after its fields are placed.
/// The only PDF needs a field to sign in; a further one may go along without any. Sending checks
/// again, so preparing a draft does not need the signing worker.
async fn check_new_pdf(tx: &mut Transaction, name: &str, bytes: Vec<u8>, only: bool) -> Result<()> {
    let Ok(runtime) = tx.env().generation_attachment::<SignRuntime>() else {
        return Ok(());
    };
    let sample = only.then(|| Placement {
        key: "sample".into(),
        role: "sample".into(),
        page: 1,
        x: 0.0,
        y: 0.0,
        width: 1.0,
        height: 1.0,
        kind: FieldKind::Checkbox,
        required: false,
        options: Vec::new(),
    });
    match runtime
        .sealer
        .validate(bytes, sample.into_iter().collect(), Vec::new())
        .await
    {
        Err(error) if error.kind() == ErrorKind::Validation => Err(refused(name, error)),
        _ => Ok(()),
    }
}

async fn insert_document(
    tx: &mut Transaction,
    owner: i64,
    template: bool,
    company: i64,
    name: &str,
) -> Result<i64> {
    let column = if template {
        "template_id"
    } else {
        "request_id"
    };
    let existing = documents(tx, owner, template).await?;
    if existing.len() >= MAX_DOCUMENTS {
        return Err(Error::validation(
            "A Sign request or template supports up to 12 PDFs.",
        ));
    }
    let rows = tx.query(&format!(
        "INSERT INTO sign_document ({column},company_id,name,fields) VALUES ($1,$2,$3,'[]'::jsonb) RETURNING id::bigint"
    ), &[&owner,&company,&name]).await?;
    rows.first()
        .ok_or_else(inconsistent)?
        .try_get(0)
        .map_err(|_| inconsistent())
}

async fn link_source(
    tx: &mut Transaction,
    document: i64,
    file: attachments::StoredFile,
) -> Result<()> {
    if file.mimetype != "application/pdf" || file.size < 5 || file.size as u64 > MAX_DOCUMENT_BYTES
    {
        return Err(Error::validation("Supply a PDF of at most 16 MiB."));
    }
    tx.execute(
        "UPDATE sign_document SET source_attachment_id=$2,source_sha256=$3 WHERE id=$1",
        &[&document, &file.id, &file.sha256],
    )
    .await?;
    Ok(())
}

async fn copy_source(
    tx: &mut Transaction,
    owner: i64,
    template: bool,
    company: i64,
    name: &str,
    attachment: i64,
    expected_sha256: &str,
) -> Result<i64> {
    let document = insert_document(tx, owner, template, company, pdf_name(name)?).await?;
    let copy = attachments::copy(tx, attachment, "sign.document", document).await?;
    if copy.sha256 != expected_sha256 {
        return Err(inconsistent());
    }
    link_source(tx, document, copy).await?;
    Ok(document)
}

/// Give a draft or a template its own originals of `files`, with their fields.
async fn copy_files(
    tx: &mut Transaction,
    files: Vec<Document>,
    owner: i64,
    template: bool,
    company: i64,
) -> Result<()> {
    for file in files {
        let document = copy_source(
            tx,
            owner,
            template,
            company,
            &file.name,
            file.attachment_id,
            &file.source_sha256,
        )
        .await?;
        replace_fields(tx, owner, template, document, file.fields).await?;
    }
    Ok(())
}

/// Start request `id` again as a draft of the caller: the same originals, fields and recipients,
/// with new secrets and without any history.
pub(crate) async fn duplicate(tx: &mut Transaction, env: &Env, id: i64) -> Result<i64> {
    let source = request(tx, id, false).await?;
    let requests = env.with_company(source.company)?.records("sign.request")?;
    let name = format!(
        "{} (copy)",
        source.name.chars().take(173).collect::<String>()
    );
    let copy = new_request(&requests, tx, &name, Some(source.validity)).await?;
    let draft = lock_draft(tx, copy).await?;
    tx.execute(
        "UPDATE sign_request SET template_id=(SELECT template_id FROM sign_request WHERE id=$2) WHERE id=$1",
        &[&copy, &id],
    )
    .await?;
    let files = documents(tx, id, false).await?;
    copy_files(tx, files, copy, false, source.company).await?;
    let people = tx
        .query(
            "SELECT name,email,role,sequence FROM sign_recipient WHERE request_id=$1 ORDER BY sequence,id",
            &[&id],
        )
        .await?
        .iter()
        .map(|row| {
            Ok(RecipientInput {
                name: row.try_get(0).map_err(|_| inconsistent())?,
                email: row.try_get(1).map_err(|_| inconsistent())?,
                role: row.try_get(2).map_err(|_| inconsistent())?,
                sequence: row.try_get(3).map_err(|_| inconsistent())?,
            })
        })
        .collect::<Result<Vec<_>>>()?;
    replace_recipients(tx, &draft, people).await?;
    Ok(copy)
}

/// The PDFs and fields of template `source`, for its new copy.
pub(crate) async fn copy_template_files(
    tx: &mut Transaction,
    source: i64,
    copy: i64,
) -> Result<()> {
    tx.flush().await?;
    let company = tx
        .query(
            "SELECT company_id::bigint FROM sign_template WHERE id=$1",
            &[&copy],
        )
        .await?
        .first()
        .ok_or_else(inconsistent)?
        .try_get(0)
        .map_err(|_| inconsistent())?;
    let files = documents(tx, source, true).await?;
    copy_files(tx, files, copy, true, company).await
}

async fn from_upload(
    tx: &mut Transaction,
    owner: i64,
    template: bool,
    company: i64,
    name: &str,
    upload_id: &str,
) -> Result<i64> {
    let name = pdf_name(name)?;
    let only = documents(tx, owner, template).await?.is_empty();
    let document = insert_document(tx, owner, template, company, name).await?;
    let file = attachments::bind_upload(tx, "sign.document", document, name, upload_id).await?;
    let bytes = attachments::read(tx, file.id, MAX_DOCUMENT_BYTES).await?;
    validate_pdf(&bytes)?;
    check_new_pdf(tx, name, bytes, only).await?;
    link_source(tx, document, file).await?;
    Ok(document)
}

async fn replace_fields(
    tx: &mut Transaction,
    owner: i64,
    template: bool,
    document: i64,
    fields: Vec<Placement>,
) -> Result<()> {
    validate_placements(&fields)?;
    let fields = serialize(&fields)?;
    let column = if template {
        "template_id"
    } else {
        "request_id"
    };
    let changed = tx
        .execute(
            &format!("UPDATE sign_document SET fields=$3 WHERE {column}=$1 AND id=$2"),
            &[&owner, &document, &fields],
        )
        .await?;
    if changed != 1 {
        return Err(Error::access("Choose a PDF in this Sign record."));
    }
    Ok(())
}

/// Take a PDF out of a draft or a template, with its file and its fields.
async fn remove_document(
    tx: &mut Transaction,
    owner: i64,
    template: bool,
    document: i64,
) -> Result<()> {
    let files = documents(tx, owner, template).await?;
    if !files.iter().any(|file| file.id == document) {
        return Err(Error::access("Choose a PDF in this Sign record."));
    }
    if files.len() == 1 {
        return Err(Error::validation(
            "This is the only PDF. Add the right one first, then remove this one.",
        ));
    }
    tx.env()
        .sudo(true)
        .records("sign.document")?
        .browse([document])?
        .unlink(tx)
        .await
}

fn form(id: i64) -> Value {
    Value::Json(Arc::new(json!({
        "type": "ir.actions.act_window",
        "name": "Signing Request",
        "res_model": "sign.request",
        "res_id": id,
        "views": [[false, "form"]],
        "target": "current"
    })))
}

fn request_editor(id: i64) -> Value {
    Value::Json(Arc::new(json!({
        "type": "ir.actions.client",
        "name": "Edit Signing Request",
        "tag": "sign.editor",
        "params": { "request": id },
        "target": "current"
    })))
}

async fn new_request(
    this: &Records,
    tx: &mut Transaction,
    name: &str,
    validity: Option<i32>,
) -> Result<i64> {
    let mut values = RawVals::new().set_cell("name", Cell::Str(name.into()));
    if let Some(validity) = validity {
        values = values.set_cell("validity_days", Cell::Int(validity));
    }
    this.create(tx, vec![values])
        .await?
        .ensure_one()?
        .id()?
        .map(RecId::get)
        .ok_or_else(inconsistent)
}

fn validate_recipients(recipients: &[RecipientInput]) -> Result<()> {
    if recipients.len() > MAX_RECIPIENTS {
        return Err(Error::validation(
            "A Sign request can have up to 32 recipients.",
        ));
    }
    let mut roles = BTreeSet::new();
    let mut addresses = BTreeSet::new();
    for person in recipients {
        let valid_email = person.email.split_once('@').is_some_and(|(local, host)| {
            !local.is_empty()
                && local.len() <= 64
                && host.contains('.')
                && !host.contains('@')
                && person
                    .email
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b".-_+@".contains(&b))
        });
        if person.name.trim().is_empty()
            || person.name.len() > 180
            || person.name.chars().any(char::is_control)
            || person.email.len() > 254
            || !valid_email
            || !identifier(&person.role)
            || !roles.insert(person.role.as_str())
            || !addresses.insert(person.email.to_ascii_lowercase())
            || !(1..=99).contains(&person.sequence)
        {
            return Err(Error::validation(
                "Enter each recipient's name, unique email and role, and a signing order from 1 through 99.",
            ));
        }
    }
    Ok(())
}

async fn replace_recipients(
    tx: &mut Transaction,
    req: &Request,
    recipients: Vec<RecipientInput>,
) -> Result<()> {
    tx.execute("DELETE FROM sign_recipient WHERE request_id=$1", &[&req.id])
        .await?;
    for person in recipients {
        let nonce = crate::recipient::random_nonce()?;
        tx.execute("INSERT INTO sign_recipient (name,email,role,sequence,request_id,company_id,state,invitation_nonce,challenge_attempts,challenge_count)
         VALUES ($1,$2,$3,$4,$5,$6,'pending',$7,0,0)", &[&person.name.trim(),&person.email,&person.role,&person.sequence,&req.id,&req.company,&nonce]).await?;
    }
    Ok(())
}

fn validate_ready(documents: &[Document], roles: &BTreeSet<String>) -> Result<()> {
    if roles.is_empty() || documents.is_empty() {
        return Err(Error::validation(
            "Add PDFs, signing fields and recipients before sending.",
        ));
    }
    let mut signing_roles = BTreeSet::new();
    let mut keys = BTreeSet::new();
    for document in documents {
        validate_placements(&document.fields)?;
        for field in &document.fields {
            if !keys.insert(field.key.as_str()) {
                return Err(Error::validation(
                    "Use distinct signing field identifiers across all PDFs.",
                ));
            }
            if !roles.contains(&field.role) {
                return Err(Error::validation(
                    "Assign every PDF field to a recipient role.",
                ));
            }
            if field.required && field.kind == FieldKind::Signature {
                signing_roles.insert(field.role.as_str());
            }
        }
    }
    if roles
        .iter()
        .any(|role| !signing_roles.contains(role.as_str()))
    {
        return Err(Error::validation(
            "Give every recipient at least one required signature field.",
        ));
    }
    Ok(())
}

async fn send_request(tx: &mut Transaction, req: &Request, actor: i64) -> Result<()> {
    if !(1..=90).contains(&req.validity) {
        return Err(Error::validation("Set validity between 1 and 90 days."));
    }
    let active = tx
        .query(
            "SELECT 1 FROM res_users WHERE id=$1 AND active",
            &[&req.sender],
        )
        .await?;
    if active.is_empty() {
        return Err(Error::validation(
            "The sender of this request is archived, so its links would not open. Select Change Sender first.",
        ));
    }
    let files = documents(tx, req.id, false).await?;
    let rows = tx
        .query(
            "SELECT role FROM sign_recipient WHERE request_id=$1",
            &[&req.id],
        )
        .await?;
    let roles: BTreeSet<String> = rows
        .iter()
        .map(|row| row.try_get(0).map_err(|_| inconsistent()))
        .collect::<Result<_>>()?;
    validate_ready(&files, &roles)?;
    let runtime = tx
        .env()
        .generation_attachment::<SignRuntime>()
        .map_err(|_| {
            Error::user(
                "Configure the organization certificate profile and invitation key before sending.",
            )
        })?;
    let profile = runtime.sealer.profile(req.company)?;
    let mut size = 0i64;
    for doc in &files {
        let file = attachments::describe(tx, doc.attachment_id).await?;
        if file.sha256 != doc.source_sha256 || file.mimetype != "application/pdf" {
            return Err(Error::validation(
                "An original attachment changed after it was added. Remove the PDF and add it again before sending.",
            ));
        }
        size = size.saturating_add(file.size);
        if size > 48 * 1024 * 1024 {
            return Err(Error::validation(
                "A signing envelope can contain up to 48 MiB of PDFs.",
            ));
        }
        let bytes = attachments::read(tx, doc.attachment_id, MAX_DOCUMENT_BYTES).await?;
        runtime
            .sealer
            .validate(bytes, doc.fields.clone(), Vec::new())
            .await
            .map_err(|error| refused(&doc.name, error))?;
    }
    let validity = i64::from(req.validity) * 86400;
    let expires = now(tx).await? + validity;
    tx.execute(
        "UPDATE sign_request SET expires_epoch=$2,seal_profile=$3 WHERE id=$1",
        &[&req.id, &expires, &profile],
    )
    .await?;
    transition(tx, req, "sent").await?;
    evidence(
        tx,
        req,
        None,
        "sent",
        json!({"actor": actor,"expires_epoch":expires,"seal_profile":profile}),
    )
    .await?;
    crate::jobs::invite_next(tx, req, false).await?;
    crate::jobs::enqueue_expiry(tx, req, validity).await
}

fn actions() -> Result<Vec<erp_sdk::client_actions::ClientActionDecl>> {
    Ok(vec![erp_sdk::client_actions::ClientActionDecl::new(
        "sign.editor",
        "Sign Editor",
        check_editor,
    )?])
}
erp_sdk::client_action_declarations!(actions);

fn check_editor<'a>(
    env: &'a Env,
    tx: &'a mut Transaction,
    params: &'a erp_sdk::serde_json::Map<String, Json>,
) -> erp_sdk::BoxFuture<'a, Result<erp_sdk::serde_json::Map<String, Json>>> {
    Box::pin(async move {
        if params.len() != 1 {
            return Err(Error::validation(
                "Open the editor for one Sign request or template.",
            ));
        }
        let (model, id) = [
            ("sign.request", params.get("request")),
            ("sign.template", params.get("template")),
        ]
        .into_iter()
        .find_map(|(model, id)| {
            id.and_then(Json::as_i64)
                .filter(|id| *id > 0)
                .map(|id| (model, id))
        })
        .ok_or_else(|| Error::validation("Open the editor for one Sign request or template."))?;
        env.records(model)?
            .browse([id])?
            .check_access(tx, Operation::Write)
            .await?;
        Ok(params.clone())
    })
}

#[methods(SignRequest)]
impl SignRequest {
    #[method]
    pub async fn _on_finalized(
        _this: &RecordSet<SignRequest>,
        _tx: &mut Transaction,
    ) -> Result<()> {
        Ok(())
    }

    #[method]
    #[rpc(effect = write, model)]
    pub async fn erp_from_attachment(
        this: &RecordSet<SignRequest>,
        tx: &mut Transaction,
        attachment_id: i64,
    ) -> Result<Value> {
        let source = attachments::describe(tx, attachment_id).await?;
        let name = source.name;
        pdf_name(&name)?;
        let id = new_request(this.as_records(), tx, &name, None).await?;
        let req = lock_draft(tx, id).await?;
        copy_source(
            tx,
            id,
            false,
            req.company,
            &name,
            attachment_id,
            &source.sha256,
        )
        .await?;
        let bytes = attachments::read(tx, attachment_id, MAX_DOCUMENT_BYTES).await?;
        check_new_pdf(tx, &name, bytes, true).await?;
        Ok(form(id))
    }

    #[method]
    #[rpc(effect = write, model)]
    pub async fn erp_create_from_upload(
        this: &RecordSet<SignRequest>,
        tx: &mut Transaction,
        name: String,
        upload_id: String,
    ) -> Result<Value> {
        let name = pdf_name(&name)?;
        let title = name[..name.len() - ".pdf".len()].trim();
        tx.savepoint(async |tx| {
            let request = new_request(this.as_records(), tx, title, None).await?;
            let draft = lock_draft(tx, request).await?;
            from_upload(tx, draft.id, false, draft.company, name, &upload_id).await?;
            Ok(request_editor(request))
        })
        .await
    }

    #[method]
    #[rpc(effect = read)]
    pub async fn action_edit(this: &RecordSet<SignRequest>, tx: &mut Transaction) -> Result<Value> {
        let id = this
            .ensure_one()?
            .as_records()
            .id()?
            .ok_or_else(inconsistent)?
            .get();
        this.as_records().check_access(tx, Operation::Read).await?;
        Ok(request_editor(id))
    }

    #[method]
    #[rpc(effect = write)]
    pub async fn erp_add_document(
        this: &RecordSet<SignRequest>,
        tx: &mut Transaction,
        name: String,
        upload_id: String,
    ) -> Result<i64> {
        let record = this.ensure_one()?;
        record
            .as_records()
            .check_access(tx, Operation::Write)
            .await?;
        let req = lock_draft(
            tx,
            record.as_records().id()?.ok_or_else(inconsistent)?.get(),
        )
        .await?;
        from_upload(tx, req.id, false, req.company, &name, &upload_id).await
    }

    #[method]
    #[rpc(effect = write)]
    pub async fn erp_set_fields(
        this: &RecordSet<SignRequest>,
        tx: &mut Transaction,
        document_id: i64,
        fields: Vec<Placement>,
    ) -> Result<()> {
        let record = this.ensure_one()?;
        record
            .as_records()
            .check_access(tx, Operation::Write)
            .await?;
        let req = lock_draft(
            tx,
            record.as_records().id()?.ok_or_else(inconsistent)?.get(),
        )
        .await?;
        replace_fields(tx, req.id, false, document_id, fields).await
    }

    #[method]
    #[rpc(effect = write)]
    pub async fn erp_remove_document(
        this: &RecordSet<SignRequest>,
        tx: &mut Transaction,
        document_id: i64,
    ) -> Result<()> {
        let record = this.ensure_one()?;
        record
            .as_records()
            .check_access(tx, Operation::Write)
            .await?;
        let req = lock_draft(
            tx,
            record.as_records().id()?.ok_or_else(inconsistent)?.get(),
        )
        .await?;
        remove_document(tx, req.id, false, document_id).await
    }

    #[method]
    #[rpc(effect = write)]
    pub async fn erp_set_recipients(
        this: &RecordSet<SignRequest>,
        tx: &mut Transaction,
        recipients: Vec<RecipientInput>,
    ) -> Result<()> {
        validate_recipients(&recipients)?;
        let record = this.ensure_one()?;
        record
            .as_records()
            .check_access(tx, Operation::Write)
            .await?;
        let req = lock_draft(
            tx,
            record.as_records().id()?.ok_or_else(inconsistent)?.get(),
        )
        .await?;
        replace_recipients(tx, &req, recipients).await
    }

    #[method]
    #[rpc(effect = write)]
    pub async fn action_send(this: &RecordSet<SignRequest>, tx: &mut Transaction) -> Result<()> {
        let record = this.ensure_one()?;
        record
            .as_records()
            .check_access(tx, Operation::Write)
            .await?;
        let req = lock_draft(
            tx,
            record.as_records().id()?.ok_or_else(inconsistent)?.get(),
        )
        .await?;
        send_request(tx, &req, record.env().uid()).await
    }

    #[method]
    #[rpc(effect = write)]
    pub async fn action_retry_seal(
        this: &RecordSet<SignRequest>,
        tx: &mut Transaction,
    ) -> Result<()> {
        let record = this.ensure_one()?;
        record
            .as_records()
            .check_access(tx, Operation::Write)
            .await?;
        let req = request(
            tx,
            record.as_records().id()?.ok_or_else(inconsistent)?.get(),
            true,
        )
        .await?;
        if req.state != "sealing" {
            return Err(Error::validation(
                "Only a request with the status Sealing can be sealed again.",
            ));
        }
        crate::jobs::queue_finalization(tx, &req).await
    }

    #[method]
    #[rpc(effect = write)]
    pub async fn action_cancel(this: &RecordSet<SignRequest>, tx: &mut Transaction) -> Result<()> {
        let record = this.ensure_one()?;
        record
            .as_records()
            .check_access(tx, Operation::Write)
            .await?;
        let req = request(
            tx,
            record.as_records().id()?.ok_or_else(inconsistent)?.get(),
            true,
        )
        .await?;
        if req.state != "sent" && (req.state != "sealing" || req.seal_error.is_none()) {
            return Err(Error::validation(
                "Only a request that waits for signatures, or whose sealing failed, can be cancelled.",
            ));
        }
        transition(tx, &req, "cancelled").await?;
        evidence(
            tx,
            &req,
            None,
            "cancelled",
            json!({"actor":record.env().uid()}),
        )
        .await
    }

    #[method]
    #[rpc(effect = read)]
    pub async fn action_change_sender(
        this: &RecordSet<SignRequest>,
        tx: &mut Transaction,
    ) -> Result<Value> {
        let record = this.ensure_one()?;
        record
            .as_records()
            .check_access(tx, Operation::Write)
            .await?;
        let id = record.as_records().id()?.ok_or_else(inconsistent)?.get();
        Ok(Value::Json(Arc::new(json!({
            "type": "ir.actions.act_window",
            "name": "Change Sender",
            "res_model": "sign.sender.change",
            "views": [[false, "form"]],
            "target": "new",
            "context": {"default_request_id": id}
        }))))
    }

    #[method]
    #[rpc(effect = write)]
    pub async fn action_remind(this: &RecordSet<SignRequest>, tx: &mut Transaction) -> Result<()> {
        let record = this.ensure_one()?;
        record
            .as_records()
            .check_access(tx, Operation::Write)
            .await?;
        let req = request(
            tx,
            record.as_records().id()?.ok_or_else(inconsistent)?.get(),
            true,
        )
        .await?;
        let completed = req.state == "completed";
        let open = if completed { DOWNLOAD_TTL } else { 0 };
        if !(completed || req.state == "sent")
            || req.expires.unwrap_or_default() + open <= now(tx).await?
        {
            return Err(Error::validation(
                "Only a request that waits for signatures, or a completed one whose links still open, can send reminders.",
            ));
        }
        if completed {
            crate::jobs::deliver_copies(tx, &req).await?;
        } else {
            crate::jobs::invite_next(tx, &req, true).await?;
        }
        evidence(
            tx,
            &req,
            None,
            "reminder_requested",
            json!({"actor":record.env().uid()}),
        )
        .await
    }
}

#[methods(SignTemplate)]
impl SignTemplate {
    #[method]
    #[rpc(effect = write)]
    pub async fn erp_add_document(
        this: &RecordSet<SignTemplate>,
        tx: &mut Transaction,
        name: String,
        upload_id: String,
    ) -> Result<i64> {
        let record = this.ensure_one()?;
        record
            .as_records()
            .check_access(tx, Operation::Write)
            .await?;
        record.as_records().lock_for_update(tx, true).await?;
        let id = record.as_records().id()?.ok_or_else(inconsistent)?.get();
        let company = record
            .get(tx, SignTemplate::COMPANY_ID)
            .await?
            .ok_or_else(inconsistent)?
            .get();
        from_upload(tx, id, true, company, &name, &upload_id).await
    }

    #[method]
    #[rpc(effect = write)]
    pub async fn erp_set_fields(
        this: &RecordSet<SignTemplate>,
        tx: &mut Transaction,
        document_id: i64,
        fields: Vec<Placement>,
    ) -> Result<()> {
        let record = this.ensure_one()?;
        record
            .as_records()
            .check_access(tx, Operation::Write)
            .await?;
        record.as_records().lock_for_update(tx, true).await?;
        replace_fields(
            tx,
            record.as_records().id()?.ok_or_else(inconsistent)?.get(),
            true,
            document_id,
            fields,
        )
        .await
    }

    #[method]
    #[rpc(effect = write)]
    pub async fn erp_remove_document(
        this: &RecordSet<SignTemplate>,
        tx: &mut Transaction,
        document_id: i64,
    ) -> Result<()> {
        let record = this.ensure_one()?;
        record
            .as_records()
            .check_access(tx, Operation::Write)
            .await?;
        record.as_records().lock_for_update(tx, true).await?;
        let id = record.as_records().id()?.ok_or_else(inconsistent)?.get();
        remove_document(tx, id, true, document_id).await
    }

    #[method]
    #[rpc(effect = read)]
    pub async fn action_edit(
        this: &RecordSet<SignTemplate>,
        tx: &mut Transaction,
    ) -> Result<Value> {
        let record = this.ensure_one()?;
        record
            .as_records()
            .check_access(tx, Operation::Write)
            .await?;
        let id = record.as_records().id()?.ok_or_else(inconsistent)?.get();
        Ok(Value::Json(Arc::new(
            json!({"type":"ir.actions.client","name":"Edit Signing Template","tag":"sign.editor","params":{"template":id},"target":"current"}),
        )))
    }

    #[method]
    #[rpc(effect = write)]
    pub async fn action_prepare(
        this: &RecordSet<SignTemplate>,
        tx: &mut Transaction,
    ) -> Result<Value> {
        let record = this.ensure_one()?;
        let id = prepare_request(record, tx, None).await?;
        Ok(form(id))
    }

    #[method]
    #[rpc(effect = write)]
    pub async fn erp_prepare_batch(
        this: &RecordSet<SignTemplate>,
        tx: &mut Transaction,
        requests: Vec<BatchInput>,
        send: bool,
    ) -> Result<Value> {
        if requests.is_empty() || requests.len() > 25 {
            return Err(Error::validation(
                "Choose between 1 and 25 independent signing requests.",
            ));
        }
        let template = this.ensure_one()?;
        template
            .as_records()
            .check_access(tx, Operation::Read)
            .await?;
        let mut outcomes = Vec::with_capacity(requests.len());
        for (index, input) in requests.into_iter().enumerate() {
            let outcome = tx
                .savepoint(async |tx| {
                    validate_recipients(&input.recipients)?;
                    let id =
                        prepare_request(template, tx, Some((&input.name, input.validity_days)))
                            .await?;
                    let draft = lock_draft(tx, id).await?;
                    replace_recipients(tx, &draft, input.recipients).await?;
                    if send {
                        send_request(tx, &draft, template.env().uid()).await?;
                    }
                    Ok(id)
                })
                .await;
            match outcome {
                Ok(id) => outcomes.push(
                    json!({"row":index+1,"request":id,"status":if send {"sent"} else {"draft"}}),
                ),
                Err(error)
                    if error.retries_transaction() || error.kind() == ErrorKind::Database =>
                {
                    return Err(error);
                }
                Err(error) => outcomes
                    .push(json!({"row":index+1,"status":"refused","message":error.to_string()})),
            }
        }
        Ok(Value::Json(Arc::new(json!(outcomes))))
    }
}

async fn prepare_request(
    record: &RecordSet<SignTemplate>,
    tx: &mut Transaction,
    options: Option<(&str, i32)>,
) -> Result<i64> {
    record
        .as_records()
        .check_access(tx, Operation::Read)
        .await?;
    let template = record.as_records().id()?.ok_or_else(inconsistent)?.get();
    let active = record.get(tx, SignTemplate::ACTIVE).await?;
    if !active {
        return Err(Error::validation(
            "Only active Sign templates can prepare requests.",
        ));
    }
    let template_name = record
        .get(tx, SignTemplate::NAME)
        .await?
        .ok_or_else(inconsistent)?;
    let (name, validity) = options.map_or((template_name.as_ref(), None), |(name, validity)| {
        (name, Some(validity))
    });
    if name.trim().is_empty() || name.len() > 180 {
        return Err(Error::validation(
            "Enter a signing request title of up to 180 bytes.",
        ));
    }
    let files = documents(tx, template, true).await?;
    if files.is_empty() {
        return Err(Error::validation("Add at least one PDF to the template."));
    }
    let requests = record.env().records("sign.request")?;
    let id = new_request(&requests, tx, name, validity).await?;
    let req = lock_draft(tx, id).await?;
    let company = record
        .get(tx, SignTemplate::COMPANY_ID)
        .await?
        .ok_or_else(inconsistent)?
        .get();
    if company != req.company {
        return Err(Error::access("Select the Sign template's company first."));
    }
    tx.execute(
        "UPDATE sign_request SET template_id=$2 WHERE id=$1",
        &[&id, &template],
    )
    .await?;
    copy_files(tx, files, id, false, company).await?;
    Ok(id)
}
