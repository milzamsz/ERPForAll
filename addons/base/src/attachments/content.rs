// SPDX-License-Identifier: MIT OR Apache-2.0
//! The checked read behind the authenticated content route `GET|HEAD /erp/content/<id>`
//! ("Download").
//!
//! Internal users pass the usual parent record and field checks. For signed-in portal users, and
//! for employees who fail those checks, an installed parent model may authorize an individual
//! stored attachment for the current customer. Each request checks the grant before opening the
//! store. Missing and unreadable records both resolve to [`ContentLookup::NotFound`].
//!
//! [`RouteContent`] owns no transaction. The route releases its database connection before
//! streaming bytes, and each stream holds a bounded admission permit until it is dropped.

use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};

use erp_sdk::blob::{AttachmentRuntime, BlobError, BlobReader, ByteRange, StreamPermit};
use erp_sdk::prelude::*;
use erp_sdk::{ErrorKind, Operation, PrincipalKind, attachments::PORTAL_ATTACHMENT_READ};
use tokio::io::{AsyncRead, ReadBuf};

use super::access;
use super::runtime::{blob_error, col_error, runtime};
use super::service::handle_for_blob;
use super::types::BlobHandle;

/// What [`lookup_content`] found for one attachment id.
#[derive(Debug)]
#[non_exhaustive]
pub enum ContentLookup {
    /// The attachment links to a URL. Only the HTTP composition may authorize a redirect.
    Url(String),
    /// The caller may read it and it has stored content.
    Found(RouteContent),
    /// No such attachment, a refused read, a URL attachment or one without stored content: one
    /// answer for all of them (the route's single `404`).
    NotFound,
    /// The caller may read it, but its blob row is gone or has no bytes anywhere
    /// (`500 AttachmentContentMissing`, never empty content).
    Missing {
        /// The attachment, for the operator log only.
        attachment: i64,
        /// Its SHA-1 hex digest (`checksum`), for the operator log only.
        digest: String,
    },
}

/// The content of one readable attachment, resolved inside the caller's transaction and usable
/// after it ended.
pub struct RouteContent {
    name: String,
    handle: BlobHandle,
    runtime: Arc<AttachmentRuntime>,
    portal: bool,
}

impl std::fmt::Debug for RouteContent {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RouteContent")
            .field("handle", &self.handle)
            .finish_non_exhaustive()
    }
}

/// Why [`RouteContent::open`] did not return bytes.
#[derive(Debug)]
#[non_exhaustive]
pub enum ContentOpenError {
    /// Every stream permit of this node is held (`attachments.stream_permits_per_node`): the
    /// route answers `503` with `Retry-After`, it never queues.
    Busy {
        /// The configured per-node bound.
        permits: u32,
    },
    /// The store has no object at the attachment's content key.
    Missing,
    /// Any other store failure.
    Failed(Error),
}

/// A byte stream of attachment content that holds this node's stream admission until dropped.
pub type ContentStream = Pin<Box<dyn AsyncRead + Send>>;

impl RouteContent {
    /// Prepare the optional store handoff for this already authorized immutable object.
    pub async fn download_handoff(
        &self,
        media_type: &str,
        attachment_disposition: &str,
        allow_presign: bool,
    ) -> std::result::Result<Option<erp_sdk::blob::DownloadHandoff>, ContentOpenError> {
        if self.portal {
            // Keep renewed requests behind the business grant, including on object stores
            // configured to hand internal users a reusable presigned download URL.
            return Ok(None);
        }
        self.handle
            .download_handoff(media_type, attachment_disposition, allow_presign)
            .await
            .map_err(|error| match error {
                BlobError::NotFound { .. } => ContentOpenError::Missing,
                other => ContentOpenError::Failed(blob_error(other)),
            })
    }

    /// The attachment's id.
    pub fn attachment_id(&self) -> i64 {
        self.handle.attachment_id()
    }

    /// The stored file name (untrusted text: the route encodes it per RFC 6266).
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The stored, detected media type.
    pub fn mimetype(&self) -> &str {
        self.handle.mimetype()
    }

    /// The content size in bytes, from the blob row (no byte is fetched).
    pub fn size(&self) -> u64 {
        self.handle.size()
    }

    /// SHA-256 of the representation served by this handle.
    pub fn sha256(&self) -> &[u8; 32] {
        self.handle.sha256()
    }

    pub fn digest(&self) -> &str {
        self.handle.checksum()
    }

    /// Admit one stream on this node, then open the bytes (`range`: one byte range inside the
    /// content, already validated by the caller).
    ///
    /// # Errors
    ///
    /// [`ContentOpenError::Busy`] when no permit is free (checked before the store is called),
    /// [`ContentOpenError::Missing`] when the store has no object, [`ContentOpenError::Failed`]
    /// for any other store failure.
    pub async fn open(
        &self,
        range: Option<ByteRange>,
    ) -> std::result::Result<ContentStream, ContentOpenError> {
        let permit = self
            .runtime
            .try_stream_permit()
            .map_err(|error| match error {
                BlobError::Busy { permits } => ContentOpenError::Busy { permits },
                other => ContentOpenError::Failed(blob_error(other)),
            })?;
        // Enforcement point for the content scan's `block` mode on this
        // route: when scanning lands, content that is not `clean` must be refused here, before the
        // store is read. Today a scan mode other than `off` refuses startup
        // (`crates/erp-blob/src/config.rs`), so nothing unscanned can be served unnoticed.
        match self.handle.open_blob(range).await {
            Ok(read) => Ok(Box::pin(Admitted {
                reader: read.reader,
                _permit: permit,
            })),
            Err(BlobError::NotFound { .. }) => Err(ContentOpenError::Missing),
            Err(other) => Err(ContentOpenError::Failed(blob_error(other))),
        }
    }
}

/// The store's reader together with the stream permit it was admitted under.
struct Admitted {
    reader: BlobReader,
    _permit: StreamPermit,
}

impl AsyncRead for Admitted {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        self.get_mut().reader.as_mut().poll_read(cx, buf)
    }
}

/// Whether this principal may address binary fields of a model through the content route.
/// Record and field checks are performed by the subsequent bounded ORM read.
pub async fn field_model_allowed(tx: &mut Transaction, model: &str) -> Result<bool> {
    if access::DENIED_PARENT_MODELS.contains(&model) {
        return Ok(false);
    }
    let env = tx.env();
    if env.su() {
        return Ok(true);
    }
    tx.has_group(&env, "base.group_user").await
}

/// Resolve attachment `id` for the content route under the caller's principal (`tx`'s
/// environment): the read check first, then the content columns, then the store row.
///
/// # Errors
///
/// Database errors, an unconfigured attachment store, or a store row that no longer matches its
/// store (fingerprint); never an access error (a refused read is [`ContentLookup::NotFound`]).
pub async fn lookup_content(tx: &mut Transaction, id: i64) -> Result<ContentLookup> {
    match lookup_route(tx, id).await? {
        ContentLookup::Url(_) => Ok(ContentLookup::NotFound),
        content => Ok(content),
    }
}

/// Resolve a stored blob or URL using the read policy for the current principal.
/// # Errors
/// Propagates the database and storage failures of [`lookup_content`].
pub async fn lookup_route(tx: &mut Transaction, id: i64) -> Result<ContentLookup> {
    if id <= 0 {
        return Ok(ContentLookup::NotFound);
    }
    let env = tx.env();
    let internal = env.su() || tx.has_group(&env, "base.group_user").await?;
    if !internal && !tx.has_group(&env, "base.group_portal").await? {
        return Ok(ContentLookup::NotFound);
    }
    let targets = access::load_targets(tx, &[id]).await?;
    let [target] = targets.as_slice() else {
        return Ok(ContentLookup::NotFound);
    };
    let portal = !internal || access::allowed(tx, &env, &targets, Operation::Read).await? != [true];
    if portal && !portal_attachment_allowed(tx, &env, target, id).await? {
        return Ok(ContentLookup::NotFound);
    }
    let rows = tx
        .query(
            "SELECT type, blob_id, name, mimetype, checksum, url FROM ir_attachment WHERE id = $1",
            &[&id],
        )
        .await?;
    // a row deleted after the check (possible under a weaker isolation) gives the same single
    // "nothing to serve"
    let Some(row) = rows.first() else {
        return Ok(ContentLookup::NotFound);
    };
    let read = |e: &dyn std::fmt::Display| col_error("attachment content", e);
    let kind: Option<String> = row.try_get(0).map_err(|e| read(&e))?;
    let blob: Option<i64> = row.try_get(1).map_err(|e| read(&e))?;
    let name: Option<String> = row.try_get(2).map_err(|e| read(&e))?;
    let mimetype: Option<String> = row.try_get(3).map_err(|e| read(&e))?;
    let checksum: Option<String> = row.try_get(4).map_err(|e| read(&e))?;
    if kind.as_deref() == Some("url") {
        if portal {
            return Ok(ContentLookup::NotFound);
        }
        let url: Option<String> = row.try_get(5).map_err(|e| read(&e))?;
        return Ok(url.map_or(ContentLookup::NotFound, ContentLookup::Url));
    }
    let Some(blob) = blob else {
        return Ok(ContentLookup::NotFound);
    };
    let checksum = checksum.unwrap_or_default();
    let mimetype = mimetype.unwrap_or_else(|| "application/octet-stream".to_owned());
    let Some(handle) = handle_for_blob(tx, &env, id, blob, mimetype, checksum.clone()).await?
    else {
        return Ok(ContentLookup::Missing {
            attachment: id,
            digest: checksum,
        });
    };
    Ok(ContentLookup::Found(RouteContent {
        name: name.unwrap_or_default(),
        handle,
        runtime: runtime(&env)?,
        portal,
    }))
}

/// A business addon explicitly opts one parent model into signed customer downloads.
/// A private record method receives the calling principal and the exact attachment ID.
/// It is asked only for a person in their own session.
async fn portal_attachment_allowed(
    tx: &mut Transaction,
    env: &Env,
    target: &access::Target,
    file: i64,
) -> Result<bool> {
    let principal = env.principal();
    if env.su()
        || principal.kind() != PrincipalKind::User
        || principal.actor().is_some()
        || principal.scope().is_some()
    {
        return Ok(false);
    }
    let Some((model, parent)) = target.parent() else {
        return Ok(false);
    };
    if target.res_field.is_some() || access::DENIED_PARENT_MODELS.contains(&model) {
        return Ok(false);
    }
    let Some(spec) = tx.registry().model(model) else {
        return Ok(false);
    };
    if !tx.has_method(spec.id, PORTAL_ATTACHMENT_READ) {
        return Ok(false);
    }
    let row = env.records(model)?.browse([parent])?;
    match row.call(tx, PORTAL_ATTACHMENT_READ, (file,)).await {
        Err(e)
            if matches!(
                e.kind(),
                ErrorKind::Access | ErrorKind::AccessDenied | ErrorKind::Missing
            ) =>
        {
            Ok(false)
        }
        result => result,
    }
}
