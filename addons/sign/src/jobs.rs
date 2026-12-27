// SPDX-License-Identifier: MIT OR Apache-2.0
//! Durable signing delivery and finalization. Payloads carry identifiers only.
use crate::recipient::{self, fingerprint};
use crate::workflow::{self, Document, Request, inconsistent};
use crate::{MAX_DOCUMENT_BYTES, Mark, SealedPdf, SignRuntime};
use erp_addon_mail::outgoing::{
    Delivery, Envelope, PreparedSender, TransportService, single_address,
};
use erp_sdk::jobs::{
    ChunkResult, EnqueueRequest, HandlerRef, JobContext, JobError, JobHandler, JobKey, JobKindDecl,
    OnDuplicate, RunAs, RunOutcome, When,
};
use erp_sdk::prelude::*;
use erp_sdk::serde_json::{Value as Json, json};
use erp_sdk::{BoxFuture, ErrorKind, Operation, PrincipalKind, UserId, attachments};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, sync::Mutex, time::Duration};

const MAIL: &str = "sign.deliver";
const EXPIRE: &str = "sign.expire";
const FINALIZE: &str = "sign.finalize";
const MAX_ENVELOPE_BYTES: usize = 48 * 1024 * 1024;
const MAIL_ATTEMPTS: u32 = 5;
const SEAL_ATTEMPTS: u32 = 8;
const SEAL_WAITING: &str = "The documents are not sealed yet. Sealing is tried again by itself for about half an hour. If this message stays, check the signing worker, its certificate profile and the timestamp service, then select Retry Seal.";

#[derive(Clone, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum Message {
    Invitation,
    Reminder,
    Otp { nonce_hash: String },
    Completed,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(untagged)]
enum DeliveryArgs {
    Recipient {
        recipient: i64,
        message: Message,
    },
    /// How a request ended, for its sender.
    Sender {
        request: i64,
    },
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct RequestArgs {
    request: i64,
}

/// Queue a job of `req`, or run the one that the caller has waiting already now. It works in the
/// company of the request, which need not be the first of the companies that the caller has
/// selected.
async fn enqueue(
    tx: &mut Transaction,
    req: &Request,
    kind: &'static str,
    key: String,
    payload: &impl Serialize,
    when: When,
) -> Result<()> {
    let env = tx.env().with_company(req.company)?;
    // A job keeps the rights of whoever queued it, so the job of another user cannot stand in.
    let key = format!("{key}:{}", env.uid());
    let mut job = EnqueueRequest::new(kind)
        .dedup(JobKey::new(&key)?, OnDuplicate::Earliest)
        .payload(payload)?
        .at(when);
    if env.principal().kind() == PrincipalKind::System {
        job = job.run_as(RunAs::User(UserId::new(req.sender)?));
    }
    tx.enqueue(&env, job).await?;
    Ok(())
}

async fn queue_message(
    tx: &mut Transaction,
    req: &Request,
    recipient: i64,
    message: Message,
    tag: &str,
) -> Result<()> {
    enqueue(
        tx,
        req,
        MAIL,
        format!("recipient:{recipient}:{tag}"),
        &DeliveryArgs::Recipient { recipient, message },
        When::Now,
    )
    .await
}

pub(crate) async fn tell_sender(tx: &mut Transaction, req: &Request) -> Result<()> {
    enqueue(
        tx,
        req,
        MAIL,
        format!("sender:{}", req.id),
        &DeliveryArgs::Sender { request: req.id },
        When::Now,
    )
    .await
}

pub(crate) async fn queue_otp(
    tx: &mut Transaction,
    req: &Request,
    recipient: i64,
    nonce: &str,
) -> Result<()> {
    let nonce_hash = fingerprint(nonce.as_bytes());
    queue_message(
        tx,
        req,
        recipient,
        Message::Otp {
            nonce_hash: nonce_hash.clone(),
        },
        &nonce_hash,
    )
    .await
}

pub(crate) async fn invite_next(tx: &mut Transaction, req: &Request, reminder: bool) -> Result<()> {
    let condition = if reminder { "invited" } else { "pending" };
    let rows = tx.query(
        "SELECT id::bigint FROM sign_recipient WHERE request_id=$1 AND state=$2 AND sequence=(
            SELECT min(sequence) FROM sign_recipient WHERE request_id=$1 AND state IN ('pending','invited')
         ) ORDER BY id",
        &[&req.id,&condition],
    ).await?;
    for row in rows {
        let recipient: i64 = row.try_get(0).map_err(|_| inconsistent())?;
        let (message, tag) = if reminder {
            (Message::Reminder, "remind")
        } else {
            tx.execute(
                "UPDATE sign_recipient SET state='invited' WHERE id=$1",
                &[&recipient],
            )
            .await?;
            workflow::evidence(tx, req, Some(recipient), "invited", json!({})).await?;
            (Message::Invitation, "invite")
        };
        queue_message(tx, req, recipient, message, tag).await?;
    }
    Ok(())
}

/// Mail everybody who signed `req` the link to the signed copies.
pub(crate) async fn deliver_copies(tx: &mut Transaction, req: &Request) -> Result<()> {
    let rows = tx
        .query(
            "SELECT id::bigint FROM sign_recipient WHERE request_id=$1 ORDER BY sequence,id",
            &[&req.id],
        )
        .await?;
    for row in rows {
        let recipient = row.try_get(0).map_err(|_| inconsistent())?;
        queue_message(tx, req, recipient, Message::Completed, "completed").await?;
    }
    Ok(())
}

/// Expire `req` in `seconds`.
pub(crate) async fn enqueue_expiry(
    tx: &mut Transaction,
    req: &Request,
    seconds: i64,
) -> Result<()> {
    enqueue(
        tx,
        req,
        EXPIRE,
        format!("request:{}", req.id),
        &RequestArgs { request: req.id },
        When::After(Duration::from_secs(seconds.try_into().unwrap_or(0))),
    )
    .await
}

pub(crate) async fn queue_finalization(tx: &mut Transaction, req: &Request) -> Result<()> {
    enqueue(
        tx,
        req,
        FINALIZE,
        format!("request:{}", req.id),
        &RequestArgs { request: req.id },
        When::Now,
    )
    .await
}

/// Which attempt this run is. The runner starts counting again after every committed chunk, so a
/// job that waits for an outside service keeps its own number in its progress.
fn attempt(ctx: &JobContext<'_>) -> std::result::Result<u32, JobError> {
    Ok(ctx.progress::<Option<u32>>()?.flatten().unwrap_or(0) + 1)
}

fn wait_after(attempt: u32) -> RunOutcome {
    RunOutcome::RescheduleAfter(Duration::from_secs(30 << (attempt - 1).min(4)))
}

struct Deliver;
struct Expire;
struct Finalize;

erp_sdk::jobs::register_job_kind!(
    MAIL_KIND,
    JobKindDecl::new("sign", MAIL, HandlerRef::Native(&Deliver)).max_attempts(5)
);
erp_sdk::jobs::register_job_kind!(
    EXPIRY_KIND,
    JobKindDecl::new("sign", EXPIRE, HandlerRef::Native(&Expire))
);
erp_sdk::jobs::register_job_kind!(
    FINAL_KIND,
    JobKindDecl::new("sign", FINALIZE, HandlerRef::Native(&Finalize)).max_attempts(8)
);

pub(crate) fn requirements() -> &'static [erp_sdk::jobs::JobKindRequirement] {
    use erp_sdk::jobs::JobKindRequirement;
    std::hint::black_box((&MAIL_KIND, &EXPIRY_KIND, &FINAL_KIND));
    const REQUIRED: [JobKindRequirement; 3] = [
        JobKindRequirement::new(MAIL, "erp-addon-sign"),
        JobKindRequirement::new(EXPIRE, "erp-addon-sign"),
        JobKindRequirement::new(FINALIZE, "erp-addon-sign"),
    ];
    &REQUIRED
}

type Handoff = (Box<dyn PreparedSender>, Envelope);

/// The request, when this job may still mail for it.
async fn mailed_request(tx: &mut Transaction, id: i64) -> Result<Request> {
    let req = workflow::request(tx, id, false).await?;
    let env = tx.env();
    if env.company_id()? != Some(req.company) {
        return Err(Error::access(
            "The Sign mail job has no current access to the request company.",
        ));
    }
    env.records("sign.request")?
        .browse([req.id])?
        .check_access(tx, Operation::Read)
        .await?;
    Ok(req)
}

/// The address, subject and text of the mail to the sender, if there is anything to say and an
/// address to say it to.
async fn sender_text(
    tx: &mut Transaction,
    request: i64,
) -> Result<Option<(String, &'static str, String)>> {
    let req = mailed_request(tx, request).await?;
    let rows = tx
        .query(
            "SELECT u.email,r.decline_reason,
                    (SELECT name FROM sign_recipient WHERE request_id=r.id AND state='declined' LIMIT 1)
             FROM sign_request r JOIN res_users u ON u.id=r.sender_id WHERE r.id=$1",
            &[&request],
        )
        .await?;
    let row = rows.first().ok_or_else(inconsistent)?;
    let text = |column| {
        row.try_get::<_, Option<String>>(column)
            .map(Option::unwrap_or_default)
            .map_err(|_| inconsistent())
    };
    let Ok(address) = single_address(text(0)?.trim()) else {
        return Ok(None);
    };
    let (subject, body) = match req.state.as_str() {
        "completed" => (
            "Your signing request is completed",
            format!(
                "Everybody has signed \"{}\". The sealed documents are on the signing request.",
                req.name
            ),
        ),
        "declined" => (
            "Your signing request was declined",
            format!(
                "{} declined to sign \"{}\".\n\nReason: {}",
                text(2)?,
                req.name,
                text(1)?
            ),
        ),
        "expired" => (
            "Your signing request has expired",
            format!(
                "\"{}\" expired before everybody had signed. To ask again, duplicate the signing request and send the copy.",
                req.name
            ),
        ),
        _ => return Ok(None),
    };
    Ok(Some((address, subject, body)))
}

/// The address, subject and text of a mail to a recipient, unless it is out of date.
async fn recipient_text(
    tx: &mut Transaction,
    recipient: i64,
    message: &Message,
) -> Result<Option<(String, &'static str, String)>> {
    let person = recipient::load(tx, recipient, false).await?;
    let req = mailed_request(tx, person.request).await?;
    let at = workflow::now(tx).await?;
    let runtime = tx.env().generation_attachment::<SignRuntime>()?;
    let (subject, body) = match message {
        Message::Otp { nonce_hash } => {
            let Some(nonce) = person
                .challenge
                .as_ref()
                .filter(|nonce| fingerprint(nonce.as_bytes()) == *nonce_hash)
            else {
                return Ok(None);
            };
            if person.challenge_expires.is_none_or(|expires| expires <= at)
                || !recipient::live(&req, &person, at)
            {
                return Ok(None);
            }
            (
                "Your document verification code",
                format!(
                    "Your Sign verification code is {}. This code expires ten minutes after you requested it.",
                    recipient::code(&runtime, &person, nonce)
                ),
            )
        }
        Message::Invitation | Message::Reminder if recipient::pending(&req, &person, at) => (
            "Document awaiting your signature",
            format!(
                "Review and sign your document at:\n\n{}",
                recipient::link(&runtime, &person)
            ),
        ),
        Message::Completed if req.state == "completed" && person.state == "signed" => (
            "Your signed documents are ready",
            format!(
                "Verify your email to download the signed documents at:\n\n{}",
                recipient::link(&runtime, &person)
            ),
        ),
        _ => return Ok(None),
    };
    Ok(Some((person.email, subject, body)))
}

async fn prepare_email(
    tx: &mut Transaction,
    args: &DeliveryArgs,
    job: &str,
) -> Result<Option<Handoff>> {
    let mail = match args {
        DeliveryArgs::Recipient { recipient, message } => {
            recipient_text(tx, *recipient, message).await?
        }
        DeliveryArgs::Sender { request } => sender_text(tx, *request).await?,
    };
    let Some((address, subject, body)) = mail else {
        return Ok(None);
    };
    let company = tx.env().company_id()?.ok_or_else(inconsistent)?;
    let transport = tx.env().generation_attachment::<TransportService>()?;
    let relay = transport.0.prepare(tx, company).await?;
    Ok(Some((
        relay,
        Envelope {
            html: None,
            unsubscribe: None,
            recipient: address,
            reply_to: None,
            subject: subject.to_owned(),
            body,
            message_id: format!("sign-{job}@erpforall.invalid"),
            attachments: Vec::new(),
        },
    )))
}

/// Show the sender on the request what became of a mail to a recipient.
async fn record(
    ctx: &mut JobContext<'_>,
    recipient: Option<i64>,
    event: &'static str,
    result: ChunkResult<u32>,
) -> std::result::Result<(), JobError> {
    ctx.chunk(move |tx| {
        let result = result.clone();
        Box::pin(async move {
            if let Some(recipient) = recipient {
                let person = recipient::load(tx, recipient, false).await?;
                let req = workflow::request(tx, person.request, false).await?;
                workflow::evidence(tx, &req, Some(recipient), event, json!({})).await?;
            }
            Ok(result)
        })
    })
    .await?;
    Ok(())
}

impl JobHandler for Deliver {
    fn run<'a>(
        &'a self,
        ctx: &'a mut JobContext<'_>,
    ) -> BoxFuture<'a, std::result::Result<RunOutcome, JobError>> {
        Box::pin(async move {
            let args: DeliveryArgs = ctx.payload()?;
            let recipient = match args {
                DeliveryArgs::Recipient { recipient, .. } => Some(recipient),
                DeliveryArgs::Sender { .. } => None,
            };
            let job = ctx.job().uuid().to_string();
            let attempt = attempt(ctx)?;
            let handoff = Arc::new(Mutex::new(None));
            let slot = Arc::clone(&handoff);
            let prepared = ctx
                .chunk(move |tx| {
                    let slot = Arc::clone(&slot);
                    let args = args.clone();
                    let job = job.clone();
                    Box::pin(async move {
                        let Some(prepared) = prepare_email(tx, &args, &job).await? else {
                            return Ok(ChunkResult::done(attempt, 0));
                        };
                        *slot.lock().map_err(|_| inconsistent())? = Some(prepared);
                        Ok(ChunkResult::more(attempt, 0, Some(1)))
                    })
                })
                .await;
            match prepared {
                Ok(report) if report.finished => return Ok(RunOutcome::Done),
                Ok(_) => {}
                // Without a mail server, for example, nothing leaves and nothing tries again.
                Err(error @ JobError::Permanent { .. }) => {
                    let failed = ChunkResult::more(attempt, 0, Some(1));
                    record(ctx, recipient, "email_failed", failed).await?;
                    return Err(error);
                }
                Err(error) => return Err(error),
            }
            let (relay, mail) = handoff
                .lock()
                .map_err(|_| inconsistent())?
                .take()
                .ok_or_else(inconsistent)?;
            let result = ctx
                .external(async move |token| {
                    if token.is_cancelled() {
                        return Err(JobError::transient(
                            "sign_mail_cancelled",
                            "Sign mail delivery was cancelled.",
                        ));
                    }
                    Ok(relay.send(mail).await)
                })
                .await?;
            let event = match result {
                Delivery::Accepted => "email_accepted",
                Delivery::Uncertain(_) => "email_uncertain",
                Delivery::Temporary(_) if attempt < MAIL_ATTEMPTS => {
                    return Ok(wait_after(attempt));
                }
                Delivery::Permanent(_) | Delivery::Temporary(_) if recipient.is_some() => {
                    "email_failed"
                }
                Delivery::Permanent(_) | Delivery::Temporary(_) => {
                    return Err(JobError::permanent(
                        "sign_mail_refused",
                        "The mail server refused the message to the sender of a signing request.",
                    ));
                }
            };
            record(ctx, recipient, event, ChunkResult::done(attempt, 1)).await?;
            Ok(RunOutcome::Done)
        })
    }
}

impl JobHandler for Expire {
    fn run<'a>(
        &'a self,
        ctx: &'a mut JobContext<'_>,
    ) -> BoxFuture<'a, std::result::Result<RunOutcome, JobError>> {
        Box::pin(async move {
            let args: RequestArgs = ctx.payload()?;
            ctx.chunk(move |tx| {
                Box::pin(async move {
                    let req = workflow::request(tx, args.request, true).await?;
                    if req.state == "sent"
                        && req.expires.is_some_and(|expiry| expiry > 0)
                        && workflow::now(tx).await? >= req.expires.unwrap_or_default()
                    {
                        workflow::transition(tx, &req, "expired").await?;
                        workflow::evidence(tx, &req, None, "expired", json!({})).await?;
                    }
                    Ok(ChunkResult::done((), 1))
                })
            })
            .await?;
            Ok(RunOutcome::Done)
        })
    }
}

struct PendingSeal {
    request: Request,
    runtime: Arc<SignRuntime>,
    documents: Vec<(Document, Vec<u8>, Vec<Mark>)>,
}

async fn seal_input(tx: &mut Transaction, id: i64) -> Result<Option<PendingSeal>> {
    let env = tx.env();
    env.records("sign.request")?
        .browse([id])?
        .check_access(tx, Operation::Write)
        .await?;
    let req = workflow::request(tx, id, false).await?;
    if req.state != "sealing" {
        return Ok(None);
    }
    let runtime = env.generation_attachment::<SignRuntime>()?;
    let rows = tx.query("SELECT field_values FROM sign_recipient WHERE request_id=$1 AND state='signed' ORDER BY id",&[&id]).await?;
    let mut values = BTreeMap::new();
    for row in rows {
        let value: Json = row.try_get(0).map_err(|_| inconsistent())?;
        let fields: BTreeMap<String, String> =
            erp_sdk::serde_json::from_value(value).map_err(|_| inconsistent())?;
        for (key, val) in fields {
            if values.insert(key, val).is_some() {
                return Err(inconsistent());
            }
        }
    }
    let mut documents = Vec::new();
    let mut size = 0usize;
    for mut doc in workflow::documents(tx, id, false).await? {
        let bytes = attachments::read(tx, doc.attachment_id, MAX_DOCUMENT_BYTES).await?;
        if fingerprint(&bytes) != doc.source_sha256 {
            return Err(inconsistent());
        }
        size = size.saturating_add(bytes.len());
        if size > MAX_ENVELOPE_BYTES {
            return Err(Error::validation(
                "A signing envelope can contain up to 48 MiB of PDFs.",
            ));
        }
        let marks = recipient::marks(std::mem::take(&mut doc.fields), &values);
        documents.push((doc, bytes, marks));
    }
    Ok(Some(PendingSeal {
        request: req,
        runtime,
        documents,
    }))
}

async fn publish(
    tx: &mut Transaction,
    request: i64,
    sealed: &[(Document, SealedPdf)],
) -> Result<()> {
    let req = workflow::request(tx, request, true).await?;
    // Another run completed the request, or somebody cancelled it after an earlier failure.
    if req.state != "sealing" {
        return Ok(());
    }
    if sealed.is_empty() {
        return Err(inconsistent());
    }
    let records = tx.env().records("sign.request")?.browse([request])?;
    records.check_access(tx, Operation::Write).await?;
    let mut manifest = Vec::with_capacity(sealed.len());
    for (doc, pdf) in sealed {
        if pdf.bytes.len() as u64 > MAX_DOCUMENT_BYTES * 2
            || !pdf.bytes.starts_with(b"%PDF-")
            || pdf.certificate_sha256.len() != 64
            || !pdf
                .certificate_sha256
                .bytes()
                .all(|byte| byte.is_ascii_hexdigit())
        {
            return Err(inconsistent());
        }
        let digest = fingerprint(&pdf.bytes);
        let file =
            attachments::store(tx, "sign.document", doc.id, &doc.name, pdf.bytes.clone()).await?;
        if file.sha256 != digest || file.mimetype != "application/pdf" {
            return Err(inconsistent());
        }
        let count = tx.execute("UPDATE sign_document SET sealed_attachment_id=$2,sealed_sha256=$3,certificate_sha256=$4 WHERE id=$1 AND request_id=$5 AND sealed_attachment_id IS NULL",
            &[&doc.id,&file.id,&digest,&pdf.certificate_sha256,&request]).await?;
        if count != 1 {
            return Err(inconsistent());
        }
        manifest.push(json!({"id":doc.id,"name":doc.name,"source_sha256":doc.source_sha256,"sealed_sha256":digest,"certificate_sha256":pdf.certificate_sha256}));
    }
    workflow::evidence(tx, &req, None, "completed", json!({"documents":manifest})).await?;
    let events = tx.query("SELECT name,recipient_id::bigint,occurred_epoch,details FROM sign_evidence WHERE request_id=$1 ORDER BY id LIMIT 10001",&[&request]).await?;
    if events.len() > 10000 {
        return Err(inconsistent());
    }
    let events = events
        .iter()
        .map(|row| {
            let event: String = row.try_get(0).map_err(|_| inconsistent())?;
            let recipient: Option<i64> = row.try_get(1).map_err(|_| inconsistent())?;
            let time: i64 = row.try_get(2).map_err(|_| inconsistent())?;
            let details: Json = row.try_get(3).map_err(|_| inconsistent())?;
            Ok(json!({"event":event,"recipient":recipient,"occurred_epoch":time,"details":details}))
        })
        .collect::<Result<Vec<_>>>()?;
    let rows = tx.query("SELECT id::bigint,name,email,role,sequence FROM sign_recipient WHERE request_id=$1 ORDER BY sequence,id",&[&request]).await?;
    let recipients = rows
        .iter()
        .map(|row| {
            let id: i64 = row.try_get(0).map_err(|_| inconsistent())?;
            let name: String = row.try_get(1).map_err(|_| inconsistent())?;
            let email: String = row.try_get(2).map_err(|_| inconsistent())?;
            let role: String = row.try_get(3).map_err(|_| inconsistent())?;
            let sequence: i32 = row.try_get(4).map_err(|_| inconsistent())?;
            Ok(json!({"id":id,"name":name,"email":email,"role":role,"sequence":sequence}))
        })
        .collect::<Result<Vec<_>>>()?;
    let receipt = erp_sdk::serde_json::to_vec_pretty(&json!({
        "format":"erpforall-sign-evidence-v1","name":req.name,"request":request,"company":req.company,
        "organization_seal_profile":req.profile,"documents":manifest,"recipients":recipients,"events":events
    })).map_err(|_| inconsistent())?;
    let attachment = attachments::store(
        tx,
        "sign.request",
        request,
        "Signing evidence.json",
        receipt,
    )
    .await?;
    tx.execute(
        "UPDATE sign_request SET evidence_attachment_id=$2,seal_error=NULL WHERE id=$1",
        &[&request, &attachment.id],
    )
    .await?;
    workflow::transition(tx, &req, "completed").await?;
    records.call::<(), ()>(tx, "_on_finalized", ()).await?;
    deliver_copies(tx, &req).await
}

async fn seal(
    ctx: &mut JobContext<'_>,
    id: i64,
    attempt: u32,
) -> std::result::Result<(), JobError> {
    let handoff = Arc::new(Mutex::new(None));
    let slot = Arc::clone(&handoff);
    let input = ctx
        .chunk(move |tx| {
            let slot = Arc::clone(&slot);
            Box::pin(async move {
                let Some(input) = seal_input(tx, id).await? else {
                    return Ok(ChunkResult::done(attempt, 0));
                };
                *slot.lock().map_err(|_| inconsistent())? = Some(input);
                Ok(ChunkResult::more(attempt, 0, Some(1)))
            })
        })
        .await?;
    if input.finished {
        return Ok(());
    }
    let input = handoff
        .lock()
        .map_err(|_| inconsistent())?
        .take()
        .ok_or_else(inconsistent)?;
    let results = ctx
        .external(async move |token| {
            let Some(profile) = input.request.profile else {
                return Err(JobError::permanent(
                    "sign_profile",
                    "The signing profile was not frozen.",
                ));
            };
            let mut output = Vec::with_capacity(input.documents.len());
            let mut bytes_written = 0usize;
            for (doc, bytes, marks) in input.documents {
                if token.is_cancelled() {
                    return Err(JobError::transient(
                        "sign_cancelled",
                        "Organization sealing was cancelled.",
                    ));
                }
                let sealed = input
                    .runtime
                    .sealer
                    .seal(input.request.company, &profile, bytes, marks)
                    .await
                    .map_err(|error| {
                        if error.kind() == ErrorKind::Validation {
                            JobError::permanent(
                                "sign_refused",
                                format!(
                                    "{}: {error} Cancel this request and send a corrected one.",
                                    doc.name
                                ),
                            )
                        } else {
                            JobError::transient("sign_sealing", error.to_string())
                        }
                    })?;
                bytes_written = bytes_written.saturating_add(sealed.bytes.len());
                if bytes_written > MAX_ENVELOPE_BYTES * 2 {
                    return Err(JobError::permanent(
                        "sign_size",
                        "Sealed PDFs exceed the envelope limit.",
                    ));
                }
                output.push((doc, sealed));
            }
            Ok(output)
        })
        .await?;
    let results = Arc::new(results);
    ctx.chunk(move |tx| {
        let results = Arc::clone(&results);
        Box::pin(async move {
            publish(tx, id, &results).await?;
            Ok(ChunkResult::done(attempt, 1))
        })
    })
    .await?;
    Ok(())
}

impl JobHandler for Finalize {
    fn run<'a>(
        &'a self,
        ctx: &'a mut JobContext<'_>,
    ) -> BoxFuture<'a, std::result::Result<RunOutcome, JobError>> {
        Box::pin(async move {
            let args: RequestArgs = ctx.payload()?;
            let id = args.request;
            let attempt = attempt(ctx)?;
            let Err(error) = seal(ctx, id, attempt).await else {
                return Ok(RunOutcome::Done);
            };
            let (message, waits) = match &error {
                JobError::Transient { .. } => (SEAL_WAITING.to_owned(), attempt < SEAL_ATTEMPTS),
                JobError::Permanent { message, .. } => (message.to_string(), false),
                // The job was cancelled, or lost its lease or its user: it may not write any more.
                _ => return Err(error),
            };
            ctx.chunk(move |tx| {
                let message = message.clone();
                Box::pin(async move {
                    tx.execute(
                        "UPDATE sign_request SET seal_error=$2 WHERE id=$1 AND state='sealing'",
                        &[&id, &message],
                    )
                    .await?;
                    Ok(ChunkResult::more(attempt, 0, Some(1)))
                })
            })
            .await?;
            match error {
                JobError::Transient { .. } if waits => Ok(wait_after(attempt)),
                JobError::Transient {
                    code,
                    message,
                    source,
                } => Err(JobError::Permanent {
                    code,
                    message,
                    source,
                }),
                error => Err(error),
            }
        })
    }
}
