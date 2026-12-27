// SPDX-License-Identifier: MIT OR Apache-2.0
//! Expiring document capabilities. HTTP redemption runs with the issuer's current rights.

use erp_sdk::Operation;
use erp_sdk::attachments;
use erp_sdk::blob::{digests, to_hex};
use erp_sdk::prelude::*;

use crate::operations::{VersionReceipt, current_company, one_row};
use crate::requests::{external_submit, manages_request, request_target};

const MAX_LIFETIME: i64 = 7 * 24 * 60 * 60;
const MAX_PUBLIC_BYTES: u64 = 16 * 1024 * 1024;
const UNAVAILABLE: &str = "This file link is unavailable.";

#[model(
    name = "documents.public.grant",
    description = "External Document Capability",
    company_access = direct(field = "company_id", branch = "exact", empty = "deny"),
    constraints = [(
        "_one_target",
        "CHECK ((version_id IS NULL) <> (request_id IS NULL))",
        "A file link must identify exactly one target."
    ), (
        "_unique_digest",
        "UNIQUE (digest)",
        "The file link secret already exists."
    ), (
        "_issuer_target",
        "UNIQUE NULLS NOT DISTINCT (issuer_id, company_id, version_id, request_id)",
        "An issuer can have only one file link for a target."
    )],
    indexes = [("_expiry", "(expires_at)")]
)]
pub(crate) struct PublicGrant {
    #[field(char, required, size = 64, groups = ".", copy = false)]
    digest: Option<Arc<str>>,
    #[field(many2one, comodel = "res.users", required, ondelete = "cascade")]
    issuer_id: Option<RecId>,
    #[field(many2one, comodel = "res.company", required, ondelete = "cascade")]
    company_id: Option<RecId>,
    #[field(many2one, comodel = "documents.version", ondelete = "cascade", index)]
    version_id: Option<RecId>,
    #[field(many2one, comodel = "documents.request", ondelete = "cascade", index)]
    request_id: Option<RecId>,
    #[field(timestamptz, required)]
    expires_at: Option<TimestampTz>,
}

/// The operation attached to a link secret.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Purpose {
    Download,
    Upload,
}

/// An authorization candidate. The operation still rechecks it in the issuer transaction.
pub struct Grant {
    id: i64,
    issuer_id: i64,
    company_id: i64,
    target_id: i64,
    digest: String,
    purpose: Purpose,
}

impl Grant {
    pub fn issuer_id(&self) -> i64 {
        self.issuer_id
    }

    pub fn company_id(&self) -> i64 {
        self.company_id
    }
}

/// An authorized public download.
pub struct PublicFile {
    pub name: String,
    pub mimetype: String,
    pub bytes: Vec<u8>,
}

fn grant_target(purpose: Purpose, id: i64) -> (Option<i64>, Option<i64>) {
    match purpose {
        Purpose::Download => (Some(id), None),
        Purpose::Upload => (None, Some(id)),
    }
}

fn digest(token: &str) -> Option<String> {
    if token.len() != 64
        || !token
            .bytes()
            .all(|byte| byte.is_ascii_digit() || matches!(byte, b'a'..=b'f'))
    {
        return None;
    }
    Some(to_hex(&digests(token.as_bytes()).0))
}

/// Resolve a candidate without revealing the secret to PostgreSQL or logging it.
pub async fn resolve(tx: &mut Transaction, token: &str, purpose: Purpose) -> Result<Option<Grant>> {
    let Some(digest) = digest(token) else {
        return Ok(None);
    };
    let download = purpose == Purpose::Download;
    let row = tx
        .query(
            "SELECT g.id, g.issuer_id, g.company_id, coalesce(g.version_id, g.request_id)
         FROM documents_public_grant g JOIN res_users u ON u.id=g.issuer_id
         WHERE g.digest=$1 AND (g.version_id IS NOT NULL)=$2
         AND g.expires_at>clock_timestamp() AND u.active",
            &[&digest, &download],
        )
        .await?;
    row.first()
        .map(|row| {
            let col = |index| {
                row.try_get::<_, i64>(index).map_err(|error| {
                    Error::db("Invalid stored document capability.").with_source(error)
                })
            };
            Ok(Grant {
                id: col(0_usize)?,
                issuer_id: col(1_usize)?,
                company_id: col(2_usize)?,
                target_id: col(3_usize)?,
                digest,
                purpose,
            })
        })
        .transpose()
}

async fn recheck(tx: &mut Transaction, grant: &Grant, purpose: Purpose) -> Result<Env> {
    let env = tx.env();
    if env.su()
        || env.uid() != grant.issuer_id
        || current_company(&env)? != grant.company_id
        || purpose != grant.purpose
    {
        return Err(Error::access(UNAVAILABLE));
    }
    let (version, request) = grant_target(purpose, grant.target_id);
    // This database fence is held through content resolution or request completion. A concurrent
    // revoke waits or causes a serialization retry, just like an ordinary conflicting write.
    let rows = tx
        .query(
            "SELECT g.id
         FROM documents_public_grant g JOIN res_users u ON u.id=g.issuer_id
         WHERE g.id=$1 AND g.digest=$2 AND g.issuer_id=$3 AND g.company_id=$4
           AND g.version_id IS NOT DISTINCT FROM $5::bigint
           AND g.request_id IS NOT DISTINCT FROM $6::bigint
           AND g.expires_at>clock_timestamp() AND u.active
         FOR UPDATE OF g",
            &[
                &grant.id,
                &grant.digest,
                &grant.issuer_id,
                &grant.company_id,
                &version,
                &request,
            ],
        )
        .await?;
    if rows.is_empty() {
        return Err(Error::access(UNAVAILABLE));
    }
    Ok(env)
}

/// Recheck that the typed capability can currently be redeemed without loading file content.
pub async fn check(tx: &mut Transaction, grant: &Grant, purpose: Purpose) -> Result<()> {
    let env = recheck(tx, grant, purpose).await?;
    match purpose {
        Purpose::Download => {
            download_target(tx, &env, grant.target_id).await?;
        }
        Purpose::Upload => {
            let records = env
                .records("documents.request")?
                .browse([grant.target_id])?;
            request_target(tx, &records).await?;
        }
    }
    Ok(())
}

/// Download only the immutable version selected when the issuer created the link.
pub async fn download(tx: &mut Transaction, grant: &Grant) -> Result<PublicFile> {
    let env = recheck(tx, grant, Purpose::Download).await?;
    let (_, row) = download_target(tx, &env, grant.target_id).await?;
    let attachment = field_id(&row, "attachment_id")?;
    let bytes = attachments::read(tx, attachment, MAX_PUBLIC_BYTES).await?;
    let (Some(Value::Str(name)), Some(Value::Str(mimetype))) =
        (row.get("name"), row.get("mimetype"))
    else {
        return Err(Error::invariant("The shared version has no file metadata."));
    };
    Ok(PublicFile {
        name: name.to_string(),
        mimetype: mimetype.to_string(),
        bytes,
    })
}

/// Consume an open request once. The upload has already been staged as the issuer.
pub async fn submit(
    tx: &mut Transaction,
    grant: &Grant,
    name: &str,
    upload_id: &str,
) -> Result<VersionReceipt> {
    tx.savepoint(async |tx| {
        let env = recheck(tx, grant, Purpose::Upload).await?;
        let records = env
            .records("documents.request")?
            .browse([grant.target_id])?;
        request_target(tx, &records).await?;
        let receipt = external_submit(tx, &records, name, upload_id).await?;
        tx.execute(
            "DELETE FROM documents_public_grant WHERE id=$1",
            &[&grant.id],
        )
        .await?;
        Ok(receipt)
    })
    .await
}

pub(crate) async fn ensure_public_folder(
    tx: &mut Transaction,
    env: &Env,
    folder_id: i64,
) -> Result<i64> {
    let record = env.records("documents.folder")?.browse([folder_id])?;
    let row = one_row(
        tx,
        &record,
        &["company_id", "confidential", "private", "active"],
    )
    .await?;
    if !matches!(row.get("active"), Some(Value::Bool(true)))
        || !matches!(row.get("confidential"), Some(Value::Bool(false)))
        || !matches!(row.get("private"), Some(Value::Bool(false)))
    {
        return Err(Error::access(
            "External links require an active shared folder.",
        ));
    }
    let company = field_id(&row, "company_id")?;
    if company != current_company(env)? {
        return Err(Error::access(
            "Select the file's company to manage external links.",
        ));
    }
    Ok(company)
}

pub(crate) fn field_id(row: &std::collections::BTreeMap<String, Value>, key: &str) -> Result<i64> {
    match row.get(key) {
        Some(Value::Int(id)) if *id > 0 => Ok(*id),
        _ => Err(Error::invariant(format!(
            "The file link target has no {key}."
        ))),
    }
}

async fn download_target(
    tx: &mut Transaction,
    env: &Env,
    id: i64,
) -> Result<(i64, std::collections::BTreeMap<String, Value>)> {
    let version = env.records("documents.version")?.browse([id])?;
    let row = one_row(
        tx,
        &version,
        &[
            "document_id",
            "attachment_id",
            "sealed",
            "name",
            "mimetype",
            "file_size",
        ],
    )
    .await?;
    if !matches!(row.get("sealed"), Some(Value::Bool(true))) {
        return Err(Error::access(UNAVAILABLE));
    }
    let size = match row.get("file_size") {
        Some(Value::Int(size)) => {
            u64::try_from(*size).map_err(|_| Error::invariant("Invalid document size."))?
        }
        _ => return Err(Error::invariant("Missing document size.")),
    };
    if size > MAX_PUBLIC_BYTES {
        return Err(Error::validation(
            "External downloads may be at most 16 MiB.",
        ));
    }
    let document = env
        .records("documents.document")?
        .browse([field_id(&row, "document_id")?])?;
    document.check_access(tx, Operation::Write).await?;
    let mut fields = vec!["folder_id", "active"];
    if env
        .registry()
        .model("documents.document")
        .is_some_and(|model| model.field("source_employee_id").is_some())
    {
        fields.push("source_employee_id");
    }
    let source = one_row(tx, &document, &fields).await?;
    if !matches!(source.get("active"), Some(Value::Bool(true)))
        || matches!(source.get("source_employee_id"), Some(Value::Int(_)))
    {
        return Err(Error::access(UNAVAILABLE));
    }
    let company = ensure_public_folder(tx, env, field_id(&source, "folder_id")?).await?;
    Ok((company, row))
}

pub(crate) async fn issue(
    tx: &mut Transaction,
    env: &Env,
    purpose: Purpose,
    id: i64,
    company: i64,
    lifetime_seconds: i64,
) -> Result<String> {
    if !(1..=MAX_LIFETIME).contains(&lifetime_seconds) {
        return Err(Error::validation(
            "A file link lifetime must be between 1 second and 7 days.",
        ));
    }
    check_issuer(env)?;
    let random = || {
        erp_sdk::auth::random_uuid_text().map_err(|error| {
            Error::internal("Could not generate a secure file link.").with_source(error)
        })
    };
    let token = format!("{}{}", random()?, random()?).replace('-', "");
    let hashed = digest(&token)
        .ok_or_else(|| Error::invariant("The file link token has an invalid format."))?;
    let (version, request) = grant_target(purpose, id);
    // This private table has no ORM permissions. Only checked issuer methods add capability rows.
    tx.execute(
        "INSERT INTO documents_public_grant
         (digest, issuer_id, company_id, version_id, request_id, expires_at, create_uid, write_uid, create_date, write_date)
         VALUES ($1,$2,$3,$4,$5,clock_timestamp()+make_interval(secs=>$6::bigint::double precision),$2,$2,now() AT TIME ZONE 'UTC',now() AT TIME ZONE 'UTC')
         ON CONFLICT (issuer_id, company_id, version_id, request_id) DO UPDATE
         SET digest=excluded.digest, expires_at=excluded.expires_at, write_date=excluded.write_date",
        &[&hashed, &env.uid(), &company, &version, &request, &lifetime_seconds],
    ).await?;
    Ok(format!("/erp/shared-file#{token}"))
}

fn check_issuer(env: &Env) -> Result<()> {
    if env.su()
        || env.principal().kind() != erp_sdk::PrincipalKind::User
        || env.principal().actor().is_some()
        || env.principal().scope().is_some()
    {
        return Err(Error::access(
            "Sign in with an interactive account to manage external links.",
        ));
    }
    Ok(())
}

/// End the links of a target: those of every issuer for a caller who manages it, else their own.
async fn revoke(
    tx: &mut Transaction,
    env: &Env,
    purpose: Purpose,
    id: i64,
    manages: bool,
) -> Result<bool> {
    let (version, request) = grant_target(purpose, id);
    let count = tx
        .execute(
            "DELETE FROM documents_public_grant WHERE (issuer_id=$1 OR $2)
             AND version_id IS NOT DISTINCT FROM $3::bigint
             AND request_id IS NOT DISTINCT FROM $4::bigint",
            &[&env.uid(), &manages, &version, &request],
        )
        .await?;
    Ok(count > 0)
}

#[methods(crate::Version, addon = "documents")]
impl crate::Version {
    #[method]
    #[rpc(effect = write)]
    async fn erp_share_public(
        this: &RecordSet<crate::Version>,
        tx: &mut Transaction,
        lifetime_seconds: i64,
    ) -> Result<String> {
        let id = this.as_records().ensure_one()?.int()?;
        let (company, _) = download_target(tx, this.env(), id).await?;
        issue(
            tx,
            this.env(),
            Purpose::Download,
            id,
            company,
            lifetime_seconds,
        )
        .await
    }

    #[method]
    #[rpc(effect = write)]
    async fn erp_revoke_public(
        this: &RecordSet<crate::Version>,
        tx: &mut Transaction,
    ) -> Result<bool> {
        let id = this.as_records().ensure_one()?.int()?;
        // A link can still be revoked after the source has been archived.
        this.as_records().check_access(tx, Operation::Read).await?;
        check_issuer(this.env())?;
        let document = this.as_records().related(tx, "document_id").await?;
        let manages = document.has_access(tx, Operation::Write).await?;
        revoke(tx, this.env(), Purpose::Download, id, manages).await
    }
}

#[methods(crate::FileRequest, addon = "documents")]
impl crate::FileRequest {
    #[method]
    #[rpc(effect = write)]
    async fn erp_share_public(
        this: &RecordSet<crate::FileRequest>,
        tx: &mut Transaction,
        lifetime_seconds: i64,
    ) -> Result<String> {
        let records = this.as_records();
        let (id, company) = request_target(tx, records).await?;
        issue(
            tx,
            this.env(),
            Purpose::Upload,
            id,
            company,
            lifetime_seconds,
        )
        .await
    }

    #[method]
    #[rpc(effect = write)]
    async fn erp_revoke_public(
        this: &RecordSet<crate::FileRequest>,
        tx: &mut Transaction,
    ) -> Result<bool> {
        let id = this.as_records().ensure_one()?.int()?;
        this.as_records().check_access(tx, Operation::Read).await?;
        check_issuer(this.env())?;
        let manages = manages_request(tx, this.as_records()).await?;
        revoke(tx, this.env(), Purpose::Upload, id, manages).await
    }
}
