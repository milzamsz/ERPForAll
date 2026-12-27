// SPDX-License-Identifier: MIT OR Apache-2.0
erp_sdk::addon!(
    name = "documents_sign",
    depends = ["base", "documents", "sign"]
);

use erp_sdk::prelude::*;
use erp_sdk::{Operation, ValueMap};
erp_sdk::model_ref!(Version = "documents.version");
erp_sdk::model_ref!(Request = "sign.request");
erp_sdk::model_ref!(Document = "documents.document");

/// Created only by the request-from-version action. A standalone Sign installation has no link.
#[model(name="documents.sign.link", description="Document Signing Request", rec_name="request_id",
    company_access = parent(edge = "document_id"),
    constraints=[("_unique_request","UNIQUE(request_id)","A signing request already has a source.")])]
pub struct SigningLink {
    #[field(
        many2one,
        comodel = "documents.version",
        required,
        readonly,
        ondelete = "restrict"
    )]
    pub version_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "documents.document",
        required,
        readonly,
        ondelete = "restrict"
    )]
    pub document_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "sign.request",
        required,
        readonly,
        ondelete = "cascade"
    )]
    pub request_id: Option<RecId>,
}

#[extend(Document, addon = "documents_sign")]
pub struct DocumentSigning {
    #[field(
        one2many,
        comodel = "documents.sign.link",
        inverse_name = "document_id",
        readonly,
        copy = false
    )]
    pub signing_link_ids: Vec<RecId>,
}

fn relation(value: Cell) -> Result<i64> {
    match value {
        Cell::Id(id) => Ok(id),
        _ => Err(Error::validation("The linked document is unavailable.")),
    }
}

#[extend(Version, addon = "documents_sign")]
pub struct SigningSourceVersion {}
#[extend(Request, addon = "documents_sign")]
pub struct ArchivedSigningRequest {}

/// Keep the exact version that `request` signs, once the caller may write its document.
async fn link(
    tx: &mut Transaction,
    env: &Env,
    request: i64,
    version: i64,
    document: i64,
) -> Result<()> {
    env.sudo(true)
        .records("documents.sign.link")?
        .create(
            tx,
            vec![
                RawVals::new()
                    .set_cell("request_id", Cell::Id(request))
                    .set_cell("version_id", Cell::Id(version))
                    .set_cell("document_id", Cell::Id(document)),
            ],
        )
        .await?;
    Ok(())
}

struct SignedDocument;
#[methods(Document, addon = "documents_sign")]
impl SignedDocument {
    /// The signed copies are filed beside the document with the rights of the sender, who may have
    /// no access to a confidential folder.
    #[method(override)]
    async fn write(
        this: &RecordSet<Document>,
        tx: &mut Transaction,
        vals: RawVals,
        sup: Super,
    ) -> Result<()> {
        let documents = this.as_records();
        let folder = match vals.get("folder_id") {
            Some(Cell::Id(id)) => *id,
            Some(Cell::Int(id)) => i64::from(*id),
            _ => return sup.call(tx, documents, (vals,)).await,
        };
        documents.check_access(tx, Operation::Write).await?;
        // A caller without access to the destination must not learn its confidentiality
        // from a different validation error on documents awaiting a signature.
        let target = this.env().records("documents.folder")?.browse([folder])?;
        target.check_access(tx, Operation::Read).await?;
        if target.cell(tx, "confidential").await? != Cell::Bool(true) {
            return sup.call(tx, documents, (vals,)).await;
        }
        let open = tx
            .query(
                "SELECT FROM documents_sign_link l JOIN sign_request r ON r.id=l.request_id
                 JOIN documents_document d ON d.id=l.document_id
                 JOIN documents_folder origin ON origin.id=d.folder_id
                 WHERE d.id=ANY($1::int8[]) AND r.state IN ('draft','sent','sealing')
                   AND origin.confidential IS NOT TRUE LIMIT 1",
                &[&documents.ids()],
            )
            .await?;
        if !open.is_empty() {
            return Err(Error::validation(
                "A signing request of this file is not finished, and its sender may be unable to file the signed copies in a confidential folder. Finish, cancel or delete the request first, then move the file.",
            ));
        }
        sup.call(tx, documents, (vals,)).await
    }
}

struct VersionSign;
#[methods(Version, addon = "documents_sign")]
impl VersionSign {
    #[method]
    #[rpc(effect = write)]
    async fn action_request_signature(
        this: &RecordSet<Version>,
        tx: &mut Transaction,
    ) -> Result<Value> {
        let version = this.as_records();
        let version_id = version.ensure_one()?.int()?;
        version.check_access(tx, Operation::Read).await?;
        if version.cell(tx, "sealed").await? != Cell::Bool(true) {
            return Err(Error::validation("Choose a published document version."));
        }
        let document = relation(version.cell(tx, "document_id").await?)?;
        let source = this
            .env()
            .records("documents.document")?
            .browse([document])?;
        source.check_access(tx, Operation::Write).await?;
        let company = relation(source.cell(tx, "company_id").await?)?;
        let attachment = relation(version.cell(tx, "attachment_id").await?)?;
        // The company of the document signs, whichever company the user selected first.
        let action: Value = this
            .env()
            .with_company(company)?
            .records("sign.request")?
            .call(tx, "erp_from_attachment", (attachment,))
            .await?;
        let request = match &action {
            Value::Json(json) => json
                .get("res_id")
                .and_then(|id| id.as_i64())
                .filter(|id| *id > 0)
                .ok_or_else(|| Error::invariant("Sign returned an invalid request id."))?,
            Value::Map(map) => match map.get("res_id") {
                Some(Value::Int(id)) if *id > 0 => *id,
                _ => return Err(Error::invariant("Sign returned an invalid request id.")),
            },
            _ => return Err(Error::invariant("Sign returned an invalid action.")),
        };
        link(tx, this.env(), request, version_id, document).await?;
        Ok(action)
    }
}

struct ArchiveResult;
#[methods(Request, addon = "documents_sign")]
impl ArchiveResult {
    /// The copy signs the same version, and its result is archived beside the same document.
    #[method(override)]
    async fn copy(
        this: &RecordSet<Request>,
        tx: &mut Transaction,
        default: Option<ValueMap>,
        sup: Super,
    ) -> Result<Records> {
        let copies: Records = sup.call(tx, this.as_records(), (default,)).await?;
        for (source, copy) in this.as_records().ids().into_iter().zip(copies.ids()) {
            let links = tx
                .query(
                    "SELECT version_id, document_id FROM documents_sign_link WHERE request_id=$1",
                    &[&source],
                )
                .await?;
            let Some(row) = links.first() else {
                continue;
            };
            let id = |column| {
                row.try_get::<_, i64>(column)
                    .map_err(|_| Error::internal("Invalid signing source."))
            };
            let (version, document) = (id(0)?, id(1)?);
            this.env()
                .records("documents.document")?
                .browse([document])?
                .check_access(tx, Operation::Write)
                .await?;
            link(tx, this.env(), copy, version, document).await?;
        }
        Ok(copies)
    }

    /// The signed copies are archived as those of the linked version, so its PDF has to be signed.
    #[method(override)]
    async fn erp_remove_document(
        this: &RecordSet<Request>,
        tx: &mut Transaction,
        document_id: i64,
        sup: Super,
    ) -> Result<()> {
        let req = this.as_records();
        let request = req.ensure_one()?.int()?;
        req.check_access(tx, Operation::Write).await?;
        req.lock_for_update(tx, true).await?;
        // The same file added twice may lose one of the two.
        let source = tx
            .query(
                "SELECT 1 FROM documents_sign_link l
                 JOIN sign_request r ON r.id=l.request_id AND r.state='draft'
                 JOIN documents_version v ON v.id=l.version_id
                 JOIN sign_document d ON d.request_id=r.id AND d.source_sha256=v.checksum
                 WHERE r.id=$1 HAVING bool_and(d.id=$2)",
                &[&request, &document_id],
            )
            .await?;
        if !source.is_empty() {
            return Err(Error::validation(
                "This request was started from this PDF in Documents, and its signed copy is archived there. To sign another document instead, delete this draft and select Request signatures on the right document.",
            ));
        }
        sup.call(tx, req, (document_id,)).await
    }

    #[method(override)]
    async fn _on_finalized(
        this: &RecordSet<Request>,
        tx: &mut Transaction,
        sup: Super,
    ) -> Result<()> {
        let req = this.as_records();
        let request = req.ensure_one()?.int()?;
        let _: () = sup.call(tx, req, ()).await?;
        let links = tx
            .query(
                "SELECT l.document_id, l.version_id, r.evidence_attachment_id
                 FROM documents_sign_link l JOIN sign_request r ON r.id=l.request_id
                 WHERE l.request_id=$1 AND r.state='completed'",
                &[&request],
            )
            .await?;
        let Some(link) = links.first() else {
            return Ok(());
        };
        let document: i64 = link
            .try_get(0)
            .map_err(|_| Error::internal("Invalid signing source."))?;
        let version: i64 = link
            .try_get(1)
            .map_err(|_| Error::internal("Invalid signing version."))?;
        let origin = this
            .env()
            .records("documents.document")?
            .browse([document])?;
        let outputs = tx.query(
            "SELECT name, sealed_attachment_id FROM sign_document WHERE request_id=$1 ORDER BY id",
            &[&request],
        ).await?;
        for row in outputs {
            let name: String = row
                .try_get(0)
                .map_err(|_| Error::internal("Missing signing document name."))?;
            let id: i64 = row
                .try_get(1)
                .map_err(|_| Error::internal("Missing sealed attachment."))?;

            if erp_sdk::attachments::describe(tx, id).await?.mimetype != "application/pdf" {
                return Err(Error::validation(
                    "The sealed signing document must be a PDF.",
                ));
            }
            let name = format!(
                "{} - signed.pdf",
                name.strip_suffix(".pdf").unwrap_or(&name)
            );
            let _: i64 = origin
                .call(tx, "_archive_derived_attachment", (name, id, version))
                .await?;
        }
        let evidence: i64 = link
            .try_get(2)
            .map_err(|_| Error::invariant("A completed signing request requires evidence."))?;
        let evidence_file = erp_sdk::attachments::describe(tx, evidence).await?;

        let _: i64 = origin
            .call(
                tx,
                "_archive_derived_attachment",
                (evidence_file.name, evidence, version),
            )
            .await?;
        Ok(())
    }
}
