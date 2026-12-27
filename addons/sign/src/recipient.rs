// SPDX-License-Identifier: MIT OR Apache-2.0
//! Public signing commands. Every command is bound to a specific invited recipient.
use crate::workflow::{self, Request, inconsistent, unavailable};
use crate::{FieldKind, MAX_DOCUMENT_BYTES, Mark, SignRuntime};
use base64::{Engine, engine::general_purpose::STANDARD, engine::general_purpose::URL_SAFE_NO_PAD};
use erp_sdk::prelude::*;
use erp_sdk::serde_json::{Value as Json, json};
use hmac::{Hmac, KeyInit, Mac};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use subtle::ConstantTimeEq;

const OTP_TTL: i64 = 600;
const OTP_COOLDOWN: i64 = 60;
const MAX_ATTEMPTS: i32 = 5;
const MAX_CHALLENGES: i32 = 20;
const SESSION_TTL: i64 = 3600;
pub(crate) const DOWNLOAD_TTL: i64 = 90 * 86400;
const MAX_VALUE_BYTES: usize = 2 * 1024 * 1024;
const MAX_DOCUMENT_MARK_BYTES: usize = 3 * 1024 * 1024;

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum PublicAction {
    Preview,
    RequestCode,
    VerifyCode {
        code: String,
    },
    Detail,
    Source {
        document_id: i64,
    },
    Submit {
        consent: bool,
        values: BTreeMap<String, String>,
    },
    Decline {
        reason: String,
    },
    Download {
        document_id: i64,
    },
}

pub enum PublicReply {
    Json(Json),
    Pdf { name: String, bytes: Vec<u8> },
}

pub(crate) struct Recipient {
    pub id: i64,
    pub request: i64,
    pub name: String,
    pub email: String,
    pub role: String,
    pub state: String,
    pub invite: String,
    pub challenge: Option<String>,
    pub challenge_expires: Option<i64>,
    pub attempts: i32,
    pub challenges: i32,
    pub session: Option<String>,
    pub session_expires: Option<i64>,
}

pub(crate) async fn load(tx: &mut Transaction, id: i64, lock: bool) -> Result<Recipient> {
    let sql = if lock {
        "SELECT request_id::bigint,name,email,role,state,invitation_nonce,challenge_nonce,challenge_expires,challenge_attempts,challenge_count,session_hash,session_expires FROM sign_recipient WHERE id=$1 FOR UPDATE"
    } else {
        "SELECT request_id::bigint,name,email,role,state,invitation_nonce,challenge_nonce,challenge_expires,challenge_attempts,challenge_count,session_hash,session_expires FROM sign_recipient WHERE id=$1"
    };
    let rows = tx.query(sql, &[&id]).await?;
    let row = rows.first().ok_or_else(unavailable)?;
    Ok(Recipient {
        id,
        request: row.try_get(0).map_err(|_| inconsistent())?,
        name: row.try_get(1).map_err(|_| inconsistent())?,
        email: row.try_get(2).map_err(|_| inconsistent())?,
        role: row.try_get(3).map_err(|_| inconsistent())?,
        state: row.try_get(4).map_err(|_| inconsistent())?,
        invite: row.try_get(5).map_err(|_| inconsistent())?,
        challenge: row.try_get(6).map_err(|_| inconsistent())?,
        challenge_expires: row.try_get(7).map_err(|_| inconsistent())?,
        attempts: row.try_get(8).map_err(|_| inconsistent())?,
        challenges: row.try_get(9).map_err(|_| inconsistent())?,
        session: row.try_get(10).map_err(|_| inconsistent())?,
        session_expires: row.try_get(11).map_err(|_| inconsistent())?,
    })
}

pub(crate) fn random_nonce() -> Result<String> {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).map_err(|_| Error::internal("Sign entropy is unavailable."))?;
    Ok(URL_SAFE_NO_PAD.encode(bytes))
}

fn mac(key: &[u8; 32], scope: &[u8], id: i64, nonce: &str) -> [u8; 32] {
    let mut padded = zeroize::Zeroizing::new([0u8; 64]);
    padded[..32].copy_from_slice(key);
    let mut mac = Hmac::<Sha256>::new((&*padded).into());
    mac.update(b"ERPForAll.Sign.v1\0");
    mac.update(scope);
    mac.update(&id.to_be_bytes());
    mac.update(nonce.as_bytes());
    mac.finalize().into_bytes().into()
}

pub(crate) fn link(runtime: &SignRuntime, person: &Recipient) -> String {
    format!(
        "{}/erp/sign#{}.{}",
        runtime.origin,
        person.id,
        invite_secret(runtime, person)
    )
}

fn invite_secret(runtime: &SignRuntime, person: &Recipient) -> String {
    URL_SAFE_NO_PAD.encode(mac(&runtime.key, b"invite", person.id, &person.invite))
}

pub(crate) fn code(runtime: &SignRuntime, person: &Recipient, challenge: &str) -> String {
    let bytes = mac(&runtime.key, b"otp", person.id, challenge);
    let value = u64::from_be_bytes(std::array::from_fn(|index| bytes[index]));
    format!("{:06}", value % 1_000_000)
}

fn token_parts(token: &str) -> Result<(i64, &str)> {
    let (id, secret) = token.split_once('.').ok_or_else(unavailable)?;
    if id.len() > 19
        || secret.len() != 43
        || !secret
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
    {
        return Err(unavailable());
    }
    let id = id
        .parse::<i64>()
        .ok()
        .filter(|id| *id > 0)
        .ok_or_else(unavailable)?;
    Ok((id, secret))
}

pub(crate) fn fingerprint(bytes: &[u8]) -> String {
    let hash = Sha256::digest(bytes);
    hex::encode(hash)
}

fn token_matches(left: &str, right: &str) -> bool {
    bool::from(left.as_bytes().ct_eq(right.as_bytes()))
}

pub(crate) fn live(req: &Request, person: &Recipient, at: i64) -> bool {
    let Some(expiry) = req.expires else {
        return false;
    };
    match person.state.as_str() {
        "invited" => req.state == "sent" && at < expiry,
        "signed" => {
            matches!(req.state.as_str(), "sent" | "sealing" | "completed")
                && at < expiry + DOWNLOAD_TTL
        }
        _ => false,
    }
}

pub(crate) fn pending(req: &Request, person: &Recipient, at: i64) -> bool {
    req.state == "sent" && person.state == "invited" && live(req, person, at)
}

fn status(value: &'static str) -> PublicReply {
    PublicReply::Json(json!({"status":value}))
}

fn invitation_action(action: &PublicAction) -> bool {
    matches!(
        action,
        PublicAction::Preview | PublicAction::RequestCode | PublicAction::VerifyCode { .. }
    )
}

fn authorized(
    runtime: &SignRuntime,
    req: &Request,
    person: &Recipient,
    at: i64,
    secret: &str,
    action: &PublicAction,
) -> bool {
    live(req, person, at)
        && if invitation_action(action) {
            token_matches(secret, &invite_secret(runtime, person))
        } else {
            person.session_expires.is_some_and(|expiry| at < expiry)
                && person
                    .session
                    .as_ref()
                    .is_some_and(|hash| token_matches(&fingerprint(secret.as_bytes()), hash))
        }
}

/// Identify the sender actor and company after verifying a recipient credential.
/// The caller must open a separate transaction under that actor and use `execute`,
/// which verifies time and scope again in the new transaction.
pub async fn issuer(
    tx: &mut Transaction,
    token: &str,
    action: &PublicAction,
) -> Result<(i64, i64)> {
    let (id, secret) = token_parts(token)?;
    let runtime = tx.env().generation_attachment::<SignRuntime>()?;
    let person = load(tx, id, false).await?;
    let req = workflow::request(tx, person.request, false).await?;
    let at = workflow::now(tx).await?;
    if !authorized(&runtime, &req, &person, at, secret, action) {
        return Err(unavailable());
    }
    Ok((req.sender, req.company))
}

pub async fn execute(
    tx: &mut Transaction,
    token: &str,
    action: PublicAction,
) -> Result<PublicReply> {
    let (id, secret) = token_parts(token)?;
    let runtime = tx.env().generation_attachment::<SignRuntime>()?;
    let index = load(tx, id, false).await?;
    let mutating = matches!(
        action,
        PublicAction::RequestCode
            | PublicAction::VerifyCode { .. }
            | PublicAction::Submit { .. }
            | PublicAction::Decline { .. }
    );
    let req = workflow::request(tx, index.request, mutating).await?;
    let person = if mutating {
        load(tx, id, true).await?
    } else {
        index
    };
    let at = workflow::now(tx).await?;
    if !authorized(&runtime, &req, &person, at, secret, &action) {
        return Err(unavailable());
    }
    let env = tx.env();
    if env.uid() != req.sender || env.company_id()? != Some(req.company) {
        return Err(unavailable());
    }
    let record = env.records("sign.request")?.browse([req.id])?;
    let operation = if mutating {
        erp_sdk::Operation::Write
    } else {
        erp_sdk::Operation::Read
    };
    record.check_access(tx, operation).await?;

    match action {
        PublicAction::Preview | PublicAction::RequestCode | PublicAction::VerifyCode { .. } => {
            match action {
                PublicAction::Preview => Ok(status("verification_required")),
                PublicAction::RequestCode => send_code(tx, &req, &person, at).await,
                PublicAction::VerifyCode { code } => {
                    verify_code(tx, &runtime, &req, &person, at, &code).await
                }
                _ => unreachable!(),
            }
        }
        action => match action {
            PublicAction::Detail => detail(tx, &req, &person).await,
            PublicAction::Source { document_id } if pending(&req, &person, at) => {
                pdf(tx, &req, document_id, false).await
            }
            PublicAction::Submit { .. } if person.state == "signed" => Ok(status("signed")),
            PublicAction::Submit { consent, values } if pending(&req, &person, at) => {
                submit(tx, &runtime, &req, &person, consent, values).await
            }
            PublicAction::Decline { reason } if pending(&req, &person, at) => {
                decline(tx, &req, &person, &reason).await
            }
            PublicAction::Download { document_id }
                if req.state == "completed" && person.state == "signed" =>
            {
                pdf(tx, &req, document_id, true).await
            }
            _ => Err(unavailable()),
        },
    }
}

async fn detail(tx: &mut Transaction, req: &Request, person: &Recipient) -> Result<PublicReply> {
    let files = workflow::documents(tx, req.id, false).await?;
    let documents: Vec<_> = files
        .into_iter()
        .map(|mut doc| {
            doc.fields.retain(|field| field.role == person.role);
            doc
        })
        .collect();
    Ok(PublicReply::Json(json!({
        "status": if person.state == "signed" { if req.state == "completed" { "completed" } else { "signed" } } else { "ready" },
        "request": req.name,
        "recipient": person.name,
        "documents": documents,
    })))
}

async fn send_code(
    tx: &mut Transaction,
    req: &Request,
    person: &Recipient,
    at: i64,
) -> Result<PublicReply> {
    if person
        .challenge_expires
        .is_some_and(|expires| expires - OTP_TTL + OTP_COOLDOWN > at)
    {
        return Ok(status("code_requested"));
    }
    if person.challenges >= MAX_CHALLENGES {
        return Ok(status("code_unavailable"));
    }
    let nonce = random_nonce()?;
    let expires = at + OTP_TTL;
    tx.execute(
        "UPDATE sign_recipient SET challenge_nonce=$2,challenge_expires=$3,challenge_attempts=0,challenge_count=challenge_count+1 WHERE id=$1",
        &[&person.id,&nonce,&expires],
    ).await?;
    crate::jobs::queue_otp(tx, req, person.id, &nonce).await?;
    workflow::evidence(tx, req, Some(person.id), "code_requested", json!({})).await?;
    Ok(status("code_requested"))
}

async fn verify_code(
    tx: &mut Transaction,
    runtime: &SignRuntime,
    req: &Request,
    person: &Recipient,
    at: i64,
    supplied: &str,
) -> Result<PublicReply> {
    if person.challenge_expires.is_none_or(|end| end <= at) || person.attempts >= MAX_ATTEMPTS {
        return Ok(status("code_expired"));
    }
    let challenge = person.challenge.as_ref().ok_or_else(unavailable)?;
    if supplied.len() != 6
        || !supplied.bytes().all(|b| b.is_ascii_digit())
        || !token_matches(supplied, &code(runtime, person, challenge))
    {
        tx.execute(
            "UPDATE sign_recipient SET challenge_attempts=challenge_attempts+1 WHERE id=$1",
            &[&person.id],
        )
        .await?;
        return Ok(status("invalid_code"));
    }
    let secret = random_nonce()?;
    let hash = fingerprint(secret.as_bytes());
    let expiry = at + SESSION_TTL;
    // Keep the challenge expiry as a rate-limit timestamp. Its nonce is consumed.
    tx.execute("UPDATE sign_recipient SET challenge_nonce=NULL,challenge_attempts=$4,session_hash=$2,session_expires=$3 WHERE id=$1",
        &[&person.id,&hash,&expiry,&MAX_ATTEMPTS]).await?;
    workflow::evidence(
        tx,
        req,
        Some(person.id),
        "recipient_verified",
        json!({"method":"email_otp"}),
    )
    .await?;
    Ok(PublicReply::Json(
        json!({"status":"verified","session":format!("{}.{secret}",person.id)}),
    ))
}

async fn pdf(
    tx: &mut Transaction,
    req: &Request,
    document_id: i64,
    completed: bool,
) -> Result<PublicReply> {
    let document = workflow::documents(tx, req.id, false)
        .await?
        .into_iter()
        .find(|file| file.id == document_id)
        .ok_or_else(unavailable)?;
    let attachment = if completed {
        document.sealed_id.ok_or_else(unavailable)?
    } else {
        document.attachment_id
    };
    let bytes = erp_sdk::attachments::read(
        tx,
        attachment,
        if completed {
            MAX_DOCUMENT_BYTES * 2
        } else {
            MAX_DOCUMENT_BYTES
        },
    )
    .await?;
    let expected = if completed {
        document.sealed_sha256.as_deref().ok_or_else(inconsistent)?
    } else {
        &document.source_sha256
    };
    if fingerprint(&bytes) != expected {
        return Err(inconsistent());
    }
    Ok(PublicReply::Pdf {
        name: document.name,
        bytes,
    })
}

fn png_value(value: &str) -> bool {
    let Some(encoded) = value.strip_prefix("data:image/png;base64,") else {
        return false;
    };
    let Ok(bytes) = STANDARD.decode(encoded) else {
        return false;
    };
    let mut decoder = png::Decoder::new_with_limits(
        std::io::Cursor::new(bytes),
        png::Limits {
            bytes: 20 * 1024 * 1024,
        },
    );
    decoder.set_transformations(png::Transformations::normalize_to_color8());
    let Ok(mut reader) = decoder.read_info() else {
        return false;
    };
    let info = reader.info();
    if info.width > 4096
        || info.height > 4096
        || u64::from(info.width) * u64::from(info.height) > 4_000_000
    {
        return false;
    }
    let Some(size) = reader
        .output_buffer_size()
        .filter(|size| *size <= 20 * 1024 * 1024)
    else {
        return false;
    };
    let mut buffer = vec![0; size];
    let Ok(frame) = reader.next_frame(&mut buffer) else {
        return false;
    };
    let bytes = &buffer[..frame.buffer_size()];
    match frame.color_type {
        png::ColorType::Rgba => bytes.as_chunks::<4>().0.iter().any(|p| p[3] != 0),
        png::ColorType::GrayscaleAlpha => bytes.as_chunks::<2>().0.iter().any(|p| p[1] != 0),
        png::ColorType::Indexed => false,
        _ => !bytes.is_empty(),
    }
}

fn valid_value(field: &crate::Placement, value: &str) -> bool {
    match field.kind {
        FieldKind::Signature | FieldKind::Initials | FieldKind::Stamp => png_value(value),
        FieldKind::Text => {
            value.len() <= 4096
                && !value.trim().is_empty()
                && !value.chars().any(|c| c.is_control() && c != '\n')
                && !encoding_rs::WINDOWS_1252.encode(value).2
        }
        FieldKind::Date => Date::parse_odoo(value).is_some(),
        FieldKind::Checkbox => value == "true" || (!field.required && value == "false"),
        FieldKind::Selection | FieldKind::Radio => {
            !encoding_rs::WINDOWS_1252.encode(value).2
                && field.options.iter().any(|option| option == value)
        }
    }
}

async fn submit(
    tx: &mut Transaction,
    runtime: &SignRuntime,
    req: &Request,
    person: &Recipient,
    consent: bool,
    values: BTreeMap<String, String>,
) -> Result<PublicReply> {
    if !consent {
        return Err(Error::validation(
            "Consent to signing the frozen documents before continuing.",
        ));
    }
    if values.values().map(|s| s.len()).sum::<usize>() > MAX_VALUE_BYTES {
        return Err(Error::validation(
            "The signing values exceed the 2 MiB limit.",
        ));
    }
    let documents = workflow::documents(tx, req.id, false).await?;
    let fields: BTreeMap<_, _> = documents
        .iter()
        .flat_map(|doc| &doc.fields)
        .filter(|field| field.role == person.role)
        .map(|field| (field.key.as_str(), field))
        .collect();
    let required: BTreeSet<_> = fields
        .values()
        .filter(|field| field.required)
        .map(|f| f.key.as_str())
        .collect();
    let supplied = values.keys().map(String::as_str).collect::<BTreeSet<_>>();
    if !required.is_subset(&supplied)
        || values.iter().any(|(key, value)| {
            fields
                .get(key.as_str())
                .is_none_or(|field| !valid_value(field, value))
        })
    {
        return Err(Error::validation(
            "Complete the required fields using the values allowed for your signer role.",
        ));
    }
    let prior = tx
        .query(
            "SELECT field_values FROM sign_recipient WHERE request_id=$1 AND state='signed'",
            &[&req.id],
        )
        .await?;
    let mut sizes: BTreeMap<String, usize> = values
        .iter()
        .map(|(key, value)| (key.clone(), value.len()))
        .collect();
    for row in prior {
        let signed: BTreeMap<String, String> =
            erp_sdk::serde_json::from_value(row.try_get(0).map_err(|_| inconsistent())?)
                .map_err(|_| inconsistent())?;
        for (key, value) in signed {
            if sizes.insert(key, value.len()).is_some() {
                return Err(inconsistent());
            }
        }
    }
    for document in &documents {
        let bytes = document
            .fields
            .iter()
            .filter_map(|field| sizes.get(&field.key))
            .copied()
            .sum::<usize>();
        if bytes > MAX_DOCUMENT_MARK_BYTES {
            return Err(Error::validation(
                "This PDF's signing values exceed the 3 MiB limit. Use smaller signature images.",
            ));
        }
    }
    // After the last signature nobody can correct a value, so the PDF has to take it now.
    for document in &documents {
        let entered = marks(document.fields.clone(), &values);
        if entered.is_empty() {
            continue;
        }
        let source =
            erp_sdk::attachments::read(tx, document.attachment_id, MAX_DOCUMENT_BYTES).await?;
        match runtime.sealer.validate(source, Vec::new(), entered).await {
            Err(error) if error.kind() == erp_sdk::ErrorKind::Validation => {
                return Ok(status("value_refused"));
            }
            checked => checked?,
        }
    }
    let values = crate::serialize(&values)?;
    let digest = fingerprint(&erp_sdk::serde_json::to_vec(&values).map_err(|_| inconsistent())?);
    tx.execute(
        "UPDATE sign_recipient SET state='signed',field_values=$2 WHERE id=$1",
        &[&person.id, &values],
    )
    .await?;
    workflow::evidence(
        tx,
        req,
        Some(person.id),
        "signed",
        json!({
            "consent":"electronic_signing_v1",
            "values_sha256":digest,
            "source_sha256":documents.iter().map(|doc| &doc.source_sha256).collect::<Vec<_>>()
        }),
    )
    .await?;
    let outstanding = tx
        .query(
            "SELECT EXISTS(SELECT 1 FROM sign_recipient WHERE request_id=$1 AND state<>'signed')",
            &[&req.id],
        )
        .await?;
    let outstanding: bool = outstanding
        .first()
        .ok_or_else(inconsistent)?
        .try_get(0)
        .map_err(|_| inconsistent())?;
    if outstanding {
        crate::jobs::invite_next(tx, req, false).await?;
    } else {
        workflow::transition(tx, req, "sealing").await?;
        crate::jobs::queue_finalization(tx, req).await?;
    }
    Ok(status("signed"))
}

async fn decline(
    tx: &mut Transaction,
    req: &Request,
    person: &Recipient,
    reason: &str,
) -> Result<PublicReply> {
    let reason = reason.trim();
    if reason.is_empty() || reason.len() > 1000 || reason.chars().any(char::is_control) {
        return Err(Error::validation(
            "Enter a decline reason of up to 1,000 bytes.",
        ));
    }
    tx.execute(
        "UPDATE sign_recipient SET state='declined',session_hash=NULL WHERE id=$1",
        &[&person.id],
    )
    .await?;
    tx.execute(
        "UPDATE sign_request SET decline_reason=$2 WHERE id=$1",
        &[&req.id, &reason],
    )
    .await?;
    workflow::transition(tx, req, "declined").await?;
    workflow::evidence(
        tx,
        req,
        Some(person.id),
        "declined",
        json!({"reason":reason}),
    )
    .await?;
    Ok(status("declined"))
}

pub(crate) fn marks(fields: Vec<crate::Placement>, values: &BTreeMap<String, String>) -> Vec<Mark> {
    fields
        .into_iter()
        .filter_map(|placement| {
            values.get(&placement.key).map(|value| Mark {
                placement,
                value: value.clone(),
            })
        })
        .collect()
}
