// SPDX-License-Identifier: MIT OR Apache-2.0
use erp_sdk::attachments::{self, StoredFile};
use erp_sdk::prelude::*;
use erp_sdk::{Load, Operation, PrincipalKind, UserId};

use crate::models::{Document, Folder, Tag, Version};

const DOCUMENT: &str = "documents.document";
const FOLDER: &str = "documents.folder";
const VERSION: &str = "documents.version";

/// The published version and its file metadata.
pub struct VersionReceipt {
    pub document_id: i64,
    pub version_id: i64,
    pub sequence: i32,
    pub file: StoredFile,
}

impl VersionReceipt {
    fn into_rpc(self) -> Value {
        Value::Map(Arc::new(
            [
                ("document_id", Value::Int(self.document_id)),
                ("version_id", Value::Int(self.version_id)),
                ("sequence", Value::Int(i64::from(self.sequence))),
                ("attachment_id", Value::Int(self.file.id)),
                ("name", Value::str(self.file.name)),
                ("mimetype", Value::str(self.file.mimetype)),
                ("file_size", Value::Int(self.file.size)),
                ("checksum", Value::str(self.file.sha256)),
            ]
            .into_iter()
            .map(|(key, value)| (key.to_owned(), value))
            .collect(),
        ))
    }
}

#[derive(Default, PartialEq, Eq)]
enum VersionMutation {
    #[default]
    Closed,
    Create,
    Seal(i64),
    SetCurrent(i64),
    SetSource(i64),
    Delete,
}

/// Set while a copy made from a document is filed. The copy keeps the business record of its
/// source, so filing it links nothing new.
#[derive(Default)]
pub struct FilingCopy(pub bool);

fn includes(vals: &RawVals, fields: &[&str]) -> bool {
    vals.iter().any(|(field, _)| fields.contains(&field))
        || vals
            .iter_commands()
            .any(|(field, _)| fields.contains(&field))
}

pub(crate) fn val_id(vals: &RawVals, field: &str) -> Result<Option<i64>> {
    match vals.get(field) {
        Some(Cell::Id(id)) if *id > 0 => Ok(Some(*id)),
        Some(Cell::Int(id)) if *id > 0 => Ok(Some(i64::from(*id))),
        None | Some(Cell::Bool(false) | Cell::Null) => Ok(None),
        _ => Err(Error::validation(format!(
            "{field} must be a valid record ID."
        ))),
    }
}

fn value_id(value: Option<&Value>) -> Option<i64> {
    match value {
        Some(Value::Int(id)) if *id > 0 => Some(*id),
        _ => None,
    }
}

fn set_id(vals: &mut RawVals, field: &'static str, id: i64) {
    *vals = std::mem::take(vals).set_cell(field, Cell::Id(id));
}

pub(crate) fn current_company(env: &Env) -> Result<i64> {
    env.company()?
        .map(|company| company.get())
        .ok_or_else(|| Error::validation("Select a company before continuing."))
}

pub(crate) async fn one_row(
    tx: &mut Transaction,
    records: &Records,
    fields: &[&str],
) -> Result<std::collections::BTreeMap<String, Value>> {
    records
        .read_with(tx, fields, Load::Raw)
        .await?
        .pop()
        .ok_or_else(|| Error::access("The record is unavailable."))
}

pub(crate) struct FolderScope {
    company: i64,
    owner: Option<i64>,
    pub(crate) confidential: bool,
    pub(crate) private: bool,
    pub(crate) active: bool,
}

pub(crate) async fn folder_scope(tx: &mut Transaction, env: &Env, id: i64) -> Result<FolderScope> {
    let folder = env.records(FOLDER)?.browse([id])?;
    let data = one_row(
        tx,
        &folder,
        &[
            "company_id",
            "owner_id",
            "confidential",
            "private",
            "active",
        ],
    )
    .await?;
    Ok(FolderScope {
        company: value_id(data.get("company_id"))
            .ok_or_else(|| Error::invariant("A Documents folder must belong to a company."))?,
        owner: value_id(data.get("owner_id")),
        confidential: matches!(data.get("confidential"), Some(Value::Bool(true))),
        private: matches!(data.get("private"), Some(Value::Bool(true))),
        active: matches!(data.get("active"), Some(Value::Bool(true))),
    })
}

pub(crate) async fn active_folder_company(
    tx: &mut Transaction,
    env: &Env,
    folder: i64,
) -> Result<i64> {
    let scope = folder_scope(tx, env, folder).await?;
    if !scope.active {
        return Err(Error::validation("Choose an active folder."));
    }
    Ok(scope.company)
}

pub(crate) async fn check_intake_folder(
    tx: &mut Transaction,
    env: &Env,
    folder: i64,
) -> Result<()> {
    let scope = folder_scope(tx, env, folder).await?;
    if !scope.active {
        return Err(Error::validation("Choose an active folder."));
    }
    if scope.private {
        env.records(FOLDER)?
            .browse([folder])?
            .check_access(tx, Operation::Write)
            .await?;
    }
    Ok(())
}

pub(crate) fn account_login(login: &str) -> Result<&str> {
    let login = login.trim();
    if login.is_empty() || login.len() > 254 || login.chars().any(char::is_control) {
        return Err(Error::validation("Enter a valid account login."));
    }
    Ok(login)
}

/// Resolve one eligible account without exposing the general user directory.
pub(crate) async fn eligible_folder_user(
    tx: &mut Transaction,
    env: &Env,
    folder_id: i64,
    login: &str,
    for_intake: bool,
) -> Result<i64> {
    let scope = folder_scope(tx, env, folder_id).await?;
    let rows = tx
        .query(
            "SELECT u.id FROM res_users u WHERE u.login=$1 AND u.active AND
         EXISTS (SELECT 1 FROM res_company_users_rel c WHERE c.user_id=u.id AND c.cid=$2)",
            &[&account_login(login)?, &scope.company],
        )
        .await?;
    let row = rows
        .first()
        .ok_or_else(|| Error::access("This account cannot access the target folder."))?;
    let user: i64 = row
        .try_get(0)
        .map_err(|error| Error::db("Invalid document account ID.").with_source(error))?;
    let group = if scope.confidential {
        "documents.group_documents_confidential"
    } else {
        "documents.group_documents_user"
    };
    if !scope.active || !tx.user_has_group(env, UserId::new(user)?, group).await? {
        return Err(Error::access(
            "This account cannot access the target folder.",
        ));
    }
    if for_intake
        && scope.private
        && scope.owner != Some(user)
        && !tx
            .user_has_group(env, UserId::new(user)?, "base.group_system")
            .await?
    {
        return Err(Error::access(
            "The assignee needs write access to this private destination folder.",
        ));
    }
    Ok(user)
}

fn check_folder_boundary(parent: &FolderScope, company: i64, confidential: bool) -> Result<()> {
    if parent.company != company || parent.confidential != confidential {
        return Err(Error::validation(
            "A folder move must stay within the same company and confidentiality level.",
        ));
    }
    if !parent.active {
        return Err(Error::validation("Choose an active parent folder."));
    }
    Ok(())
}

#[methods(Folder, addon = "documents")]
impl Folder {
    #[method(override)]
    async fn create(
        this: &RecordSet<Folder>,
        tx: &mut Transaction,
        mut vals_list: Vec<RawVals>,
        sup: Super,
    ) -> Result<Records> {
        let env = this.env();
        for vals in &mut vals_list {
            let company = match val_id(vals, "company_id")? {
                Some(company) => company,
                None => current_company(env)?,
            };
            let confidential = matches!(vals.get("confidential"), Some(Cell::Bool(true)));
            let private = matches!(vals.get("private"), Some(Cell::Bool(true)));
            let parent_id = val_id(vals, "parent_id")?;
            if let Some(parent_id) = parent_id {
                let parent = folder_scope(tx, env, parent_id).await?;
                if private || parent.private {
                    return Err(Error::validation("Private folders stay at the top level."));
                }
                check_folder_boundary(&parent, company, confidential)?;
            }
            if includes(vals, &["parent_path", "owner_id"]) {
                return Err(Error::validation(
                    "The folder owner and hierarchy path are assigned automatically.",
                ));
            }
            if includes(vals, &["reader_ids"]) {
                return Err(Error::validation(
                    "Use the folder's sharing action to select readers.",
                ));
            }
            set_id(vals, "company_id", company);
            // Prevent context defaults from overriding a value used in the boundary check.
            *vals = std::mem::take(vals)
                .set_cell("confidential", Cell::Bool(confidential))
                .set_cell("private", Cell::Bool(private))
                .set_cell("owner_id", Cell::Id(env.uid()))
                .set_cell("parent_id", parent_id.map_or(Cell::Null, Cell::Id))
                .set_commands("reader_ids", [Command::Set(Vec::new())]);
        }
        sup.call(tx, this.as_records(), (vals_list,)).await
    }

    #[method(override)]
    async fn write(
        this: &RecordSet<Folder>,
        tx: &mut Transaction,
        vals: RawVals,
        sup: Super,
    ) -> Result<()> {
        if includes(
            &vals,
            &[
                "company_id",
                "confidential",
                "private",
                "owner_id",
                "parent_path",
            ],
        ) {
            return Err(Error::validation(
                "A folder's company and confidentiality are fixed.",
            ));
        }
        let records = this.as_records();
        if includes(&vals, &["reader_ids"]) {
            return Err(Error::validation(
                "Use the folder's sharing action to select readers.",
            ));
        }
        if let Some(parent_id) = val_id(&vals, "parent_id")? {
            let parent = folder_scope(tx, this.env(), parent_id).await?;
            records.check_access(tx, Operation::Write).await?;
            for row in records
                .read_with(tx, &["company_id", "confidential", "private"], Load::Raw)
                .await?
            {
                let company = value_id(row.get("company_id"))
                    .ok_or_else(|| Error::invariant("A folder's company is missing."))?;
                let confidential = matches!(row.get("confidential"), Some(Value::Bool(true)));
                if parent.private || matches!(row.get("private"), Some(Value::Bool(true))) {
                    return Err(Error::validation("Private folders stay at the top level."));
                }
                check_folder_boundary(&parent, company, confidential)?;
            }
        }
        if matches!(vals.get("active"), Some(Cell::Bool(false))) {
            let filling = Domain::condition("destination_id", Operator::In, records.ids())?
                & Domain::condition("active", Operator::Eq, true)?;
            let rules = this
                .env()
                .records("documents.rule")?
                .search_with(tx, &filling, &SearchOptions::new().limit(1))
                .await?;
            if let Cell::Str(rule) = rules.cell(tx, "name").await? {
                return Err(Error::validation(format!(
                    "The upload rule {rule} still moves files to this folder. Give the rule \
                     another destination or switch it off, then archive the folder.",
                )));
            }
        }
        sup.call(tx, this.as_records(), (vals,)).await
    }

    /// Grant or remove read-only membership using an exact login. The regular user directory
    /// stays restricted, and only active users of the folder's company can be invited.
    #[method]
    #[rpc(effect = write)]
    async fn erp_share_reader(
        this: &RecordSet<Folder>,
        tx: &mut Transaction,
        login: String,
        enabled: bool,
    ) -> Result<bool> {
        let env = this.env();
        let principal = env.principal();
        if env.su()
            || principal.kind() != PrincipalKind::User
            || principal.scope().is_some()
            || principal.actor().is_some()
        {
            return Err(Error::access("Sign in to share a private document folder."));
        }
        let login = account_login(&login)?;
        let folder = this.as_records().ensure_one()?;
        let folder_id = folder.int()?;
        folder.check_access(tx, Operation::Write).await?;
        let scope = folder_scope(tx, env, folder_id).await?;
        if !scope.private {
            return Err(Error::validation(
                "Only private folders can be shared with specific users.",
            ));
        }
        if enabled {
            let target = eligible_folder_user(tx, env, folder_id, login, false).await?;
            tx.execute(
                "INSERT INTO documents_folder_reader_rel (folder_id,user_id) VALUES ($1,$2)
                 ON CONFLICT DO NOTHING",
                &[&folder_id, &target],
            )
            .await?;
        } else {
            // Revocation also works for users who were archived or removed from the company.
            tx.execute(
                "DELETE FROM documents_folder_reader_rel r USING res_users u
                 WHERE r.folder_id=$1 AND r.user_id=u.id AND u.login=$2",
                &[&folder_id, &login],
            )
            .await?;
        }
        tx.invalidate_records(folder, Some(&["reader_ids"])).await?;
        Ok(enabled)
    }
}

#[methods(Tag, addon = "documents")]
impl Tag {
    #[method(override)]
    async fn create(
        this: &RecordSet<Tag>,
        tx: &mut Transaction,
        mut vals_list: Vec<RawVals>,
        sup: Super,
    ) -> Result<Records> {
        for vals in &mut vals_list {
            if val_id(vals, "company_id")?.is_none() {
                set_id(vals, "company_id", current_company(this.env())?);
            }
        }
        sup.call(tx, this.as_records(), (vals_list,)).await
    }

    #[method(override)]
    async fn write(
        this: &RecordSet<Tag>,
        tx: &mut Transaction,
        vals: RawVals,
        sup: Super,
    ) -> Result<()> {
        if vals.contains("company_id") {
            return Err(Error::validation("A document tag's company is fixed."));
        }
        sup.call(tx, this.as_records(), (vals,)).await
    }
}

#[methods(Document, addon = "documents")]
impl Document {
    #[method(override)]
    async fn create(
        this: &RecordSet<Document>,
        tx: &mut Transaction,
        mut vals_list: Vec<RawVals>,
        sup: Super,
    ) -> Result<Records> {
        for vals in &mut vals_list {
            if includes(
                vals,
                &[
                    "company_id",
                    "current_version_id",
                    "version_ids",
                    "source_version_id",
                ],
            ) {
                return Err(Error::validation(
                    "The folder determines the company and versions are created by uploading files.",
                ));
            }
            let folder = val_id(vals, "folder_id")?
                .ok_or_else(|| Error::validation("Choose a folder for the document."))?;
            let company = active_folder_company(tx, this.env(), folder).await?;
            set_id(vals, "company_id", company);
            // Explicit null excludes any ORM context default for the current version.
            *vals = std::mem::take(vals)
                .set_cell("current_version_id", Cell::Null)
                .set_cell("source_version_id", Cell::Null);
        }
        sup.call(tx, this.as_records(), (vals_list,)).await
    }

    #[method(override)]
    async fn write(
        this: &RecordSet<Document>,
        tx: &mut Transaction,
        vals: RawVals,
        sup: Super,
    ) -> Result<()> {
        let records = this.as_records();
        if includes(&vals, &["company_id", "version_ids"]) {
            return Err(Error::validation(
                "A document's company and saved versions are fixed.",
            ));
        }
        if vals.contains("current_version_id")
            && (records.ids().as_slice().first().is_none_or(|id| {
                *tx.extension::<VersionMutation>() != VersionMutation::SetCurrent(*id)
            }) || records.ids().len() != 1)
        {
            return Err(Error::validation(
                "Append a file to set the current version.",
            ));
        }
        if vals.contains("source_version_id")
            && *tx.extension::<VersionMutation>()
                != VersionMutation::SetSource(records.ensure_one()?.int()?)
        {
            return Err(Error::validation(
                "A document's source version is assigned by the derivation operation.",
            ));
        }
        if vals.contains("folder_id") {
            let destination = val_id(&vals, "folder_id")?
                .ok_or_else(|| Error::validation("A document needs a folder."))?;
            let scope = folder_scope(tx, this.env(), destination).await?;
            records.check_access(tx, Operation::Write).await?;
            for row in records.read_with(tx, &["folder_id"], Load::Raw).await? {
                let origin = value_id(row.get("folder_id"))
                    .ok_or_else(|| Error::invariant("A document's folder is missing."))?;
                if origin != destination {
                    let origin = folder_scope(tx, this.env(), origin).await?;
                    if origin.private || scope.private {
                        return Err(Error::validation(
                            "Move private files within their existing access scope.",
                        ));
                    }
                    if scope.company != origin.company
                        || (origin.confidential && !scope.confidential)
                    {
                        return Err(Error::validation(
                            "A file moves within its company, and a confidential file stays in \
                             confidential folders. Choose another folder.",
                        ));
                    }
                    if !scope.active {
                        return Err(Error::validation("Choose an active folder."));
                    }
                }
            }
        }
        sup.call(tx, records, (vals,)).await
    }

    /// Delete files for good, with their versions, stored files, texts and links. A file that is
    /// evidence of a release or a signature stays, and no file goes while its release may be under
    /// review.
    #[method(override)]
    async fn unlink(this: &RecordSet<Document>, tx: &mut Transaction, sup: Super) -> Result<()> {
        let documents = this.as_records();
        documents.check_access(tx, Operation::Unlink).await?;
        // A release, a new version or a signing request that starts now waits for this one.
        documents.lock_for_update(tx, false).await?;
        check_deletable(tx, documents).await?;
        let versions = documents
            .env()
            .records(VERSION)?
            .search(
                tx,
                &Domain::condition("document_id", Operator::In, documents.ids())?,
            )
            .await?;
        // Only versions deleted as records take their stored files along; a cascade leaves them.
        *tx.extension::<VersionMutation>() = VersionMutation::Delete;
        let deleted = versions.unlink(tx).await;
        *tx.extension::<VersionMutation>() = VersionMutation::Closed;
        deleted?;
        sup.call(tx, documents, ()).await
    }

    #[method]
    async fn _archive_derived_attachment(
        this: &RecordSet<Document>,
        tx: &mut Transaction,
        name: String,
        attachment_id: i64,
        source_version_id: i64,
    ) -> Result<i64> {
        let source = this.as_records();
        let source_id = source.ensure_one()?.int()?;
        source.check_access(tx, Operation::Write).await?;
        let version = this.env().records(VERSION)?.browse([source_version_id])?;
        let version_row = one_row(tx, &version, &["document_id", "sealed"]).await?;
        if value_id(version_row.get("document_id")) != Some(source_id)
            || !matches!(version_row.get("sealed"), Some(Value::Bool(true)))
        {
            return Err(Error::validation(
                "Choose a sealed version of the source document.",
            ));
        }
        let mut fields = source_fields(this.env());
        fields.push("folder_id");
        let row = one_row(tx, source, &fields).await?;
        let folder = value_id(row.get("folder_id"))
            .ok_or_else(|| Error::invariant("A document's folder is missing."))?;
        let archive = ArchiveSource::from_row(this.env(), source_version_id, &row);
        archive_from(
            tx,
            this.env(),
            folder,
            &name,
            FileSource::Existing {
                attachment: attachment_id,
                restored_from_id: None,
            },
            &archive,
        )
        .await
    }

    #[method]
    #[rpc(effect = write, model)]
    async fn erp_create_file(
        this: &RecordSet<Document>,
        tx: &mut Transaction,
        folder_id: i64,
        name: String,
        upload_id: String,
    ) -> Result<Value> {
        create_file(tx, this.env(), folder_id, &name, &upload_id)
            .await
            .map(VersionReceipt::into_rpc)
    }

    #[method]
    #[rpc(effect = write)]
    async fn erp_add_version(
        this: &RecordSet<Document>,
        tx: &mut Transaction,
        name: String,
        upload_id: String,
        expected_version_id: Option<i64>,
    ) -> Result<Value> {
        let id = this.as_records().ensure_one()?.int()?;
        append_file(tx, this.env(), id, &name, &upload_id, expected_version_id)
            .await
            .map(VersionReceipt::into_rpc)
    }
}

#[methods(Version, addon = "documents")]
impl Version {
    #[method]
    #[rpc(effect = read)]
    async fn action_download(this: &RecordSet<Version>, tx: &mut Transaction) -> Result<Value> {
        let records = this.as_records();
        records.ensure_one()?;
        let row = one_row(tx, records, &["attachment_id", "sealed"]).await?;
        if !matches!(row.get("sealed"), Some(Value::Bool(true))) {
            return Err(Error::access("This version is unavailable."));
        }
        let id = value_id(row.get("attachment_id"))
            .ok_or_else(|| Error::invariant("A sealed version has no attachment."))?;
        Ok(Value::Map(Arc::new(
            [
                ("type".to_owned(), Value::str("ir.actions.act_url")),
                (
                    "url".to_owned(),
                    Value::str(format!("/erp/content/{id}?download=true")),
                ),
                ("target".to_owned(), Value::str("download")),
            ]
            .into_iter()
            .collect(),
        )))
    }

    /// Restore an older version as a new head, keeping both histories available.
    #[method]
    #[rpc(effect = write)]
    async fn erp_restore_version(
        this: &RecordSet<Version>,
        tx: &mut Transaction,
        expected_version_id: i64,
    ) -> Result<Value> {
        let version = this.as_records().ensure_one()?;
        let restored_from_id = version.int()?;
        if restored_from_id == expected_version_id {
            return Err(Error::validation("Select an earlier version to restore."));
        }
        let row = one_row(
            tx,
            version,
            &["document_id", "attachment_id", "name", "sealed"],
        )
        .await?;
        let (Some(document_id), Some(attachment), Some(Value::Str(name)), Some(Value::Bool(true))) = (
            value_id(row.get("document_id")),
            value_id(row.get("attachment_id")),
            row.get("name"),
            row.get("sealed"),
        ) else {
            return Err(Error::validation(
                "Only a sealed historical version can be restored.",
            ));
        };
        append(
            tx,
            this.env(),
            document_id,
            name,
            FileSource::Existing {
                attachment,
                restored_from_id: Some(restored_from_id),
            },
            Some(expected_version_id),
        )
        .await
        .map(VersionReceipt::into_rpc)
    }

    #[method(override)]
    async fn create(
        this: &RecordSet<Version>,
        tx: &mut Transaction,
        vals_list: Vec<RawVals>,
        sup: Super,
    ) -> Result<Records> {
        if *tx.extension::<VersionMutation>() != VersionMutation::Create {
            return Err(Error::access("Upload a file to add a document version."));
        }
        sup.call(tx, this.as_records(), (vals_list,)).await
    }

    #[method(override)]
    async fn write(
        this: &RecordSet<Version>,
        tx: &mut Transaction,
        vals: RawVals,
        sup: Super,
    ) -> Result<()> {
        let records = this.as_records();
        if *tx.extension::<VersionMutation>() != VersionMutation::Seal(records.ensure_one()?.int()?)
        {
            return Err(Error::access("A saved document version is immutable."));
        }
        sup.call(tx, records, (vals,)).await
    }
    #[method(override)]
    async fn unlink(this: &RecordSet<Version>, tx: &mut Transaction, sup: Super) -> Result<()> {
        if *tx.extension::<VersionMutation>() != VersionMutation::Delete {
            return Err(Error::access("A saved document version is immutable."));
        }
        sup.call(tx, this.as_records(), ()).await
    }
}

async fn check_deletable(tx: &mut Transaction, documents: &Records) -> Result<()> {
    let env = documents.env();
    let ids = documents.ids();
    // The addons that keep these records build on this one and may be absent.
    if env
        .registry()
        .model(DOCUMENT)
        .is_some_and(|model| model.field("released_version_id").is_some())
        && documents
            .cells(tx, "released_version_id")
            .await?
            .iter()
            .any(|version| matches!(version, Cell::Id(_)))
    {
        return Err(Error::validation(
            "A file with a released version cannot be deleted. Archive it instead.",
        ));
    }
    if env.registry().model("documents.sign.link").is_some() {
        // The signed copies and the evidence file name the version that was signed as their source.
        let signed = tx
            .query(
                "SELECT FROM documents_document d JOIN documents_sign_link l
                     ON l.document_id=d.id OR l.version_id=d.source_version_id
                 WHERE d.id=ANY($1::int8[]) LIMIT 1",
                &[&ids],
            )
            .await?;
        if !signed.is_empty() {
            return Err(Error::validation(
                "A file of a signing request cannot be deleted. Archive it instead.",
            ));
        }
    }
    // The review of a release keeps only a digest of the call, so it cannot name its file.
    let reviews = tx
        .query(
            "SELECT FROM ir_approval_request r JOIN documents_document d
                     ON r.companies @> to_jsonb(d.company_id)
             WHERE d.id=ANY($1::int8[]) AND r.target_model='documents.version'
               AND r.target_method='erp_release_document' AND r.state IN ('pending','approved')
               AND r.expires_at > clock_timestamp()
             LIMIT 1",
            &[&ids],
        )
        .await?;
    if !reviews.is_empty() {
        return Err(Error::validation(
            "A release is under review, and it may be the release of this file. Delete the file \
             after that review. A review ends within a day.",
        ));
    }
    let copies = env
        .records(DOCUMENT)?
        .search_with(
            tx,
            &Domain::condition("source_version_id.document_id", Operator::In, ids)?,
            &SearchOptions::new().limit(1).active_test(false),
        )
        .await?;
    if let Cell::Str(copy) = copies.cell(tx, "name").await? {
        return Err(Error::validation(format!(
            "The file {copy} was made from this one. Delete that copy first.",
        )));
    }
    Ok(())
}

/// Upload a staged file as the first version of a new document in an authorized folder.
pub async fn create_file(
    tx: &mut Transaction,
    env: &Env,
    folder_id: i64,
    name: &str,
    upload_id: &str,
) -> Result<VersionReceipt> {
    tx.savepoint(async |tx| {
        let documents = env.records(DOCUMENT)?;
        documents.check_access(tx, Operation::Create).await?;
        let document = documents
            .create(
                tx,
                vec![
                    RawVals::new()
                        .set_cell("name", Cell::Str(Arc::from(name)))
                        .set_cell("folder_id", Cell::Id(folder_id)),
                ],
            )
            .await?;
        append_file(
            tx,
            env,
            document.ensure_one()?.int()?,
            name,
            upload_id,
            None,
        )
        .await
    })
    .await
}

/// Publish an upload against the caller's expected current version. A stale head or failed
/// upload rolls back the version row; the caller may retry a still-usable staged upload.
pub async fn append_file(
    tx: &mut Transaction,
    env: &Env,
    document_id: i64,
    name: &str,
    upload_id: &str,
    expected_version_id: Option<i64>,
) -> Result<VersionReceipt> {
    append(
        tx,
        env,
        document_id,
        name,
        FileSource::Upload(upload_id),
        expected_version_id,
    )
    .await
}

enum FileSource<'a> {
    Upload(&'a str),
    Generated(Vec<u8>),
    Existing {
        attachment: i64,
        restored_from_id: Option<i64>,
    },
}

async fn append(
    tx: &mut Transaction,
    env: &Env,
    document_id: i64,
    name: &str,
    source: FileSource<'_>,
    expected_version_id: Option<i64>,
) -> Result<VersionReceipt> {
    tx.savepoint(async |tx| {
        let document = env.records(DOCUMENT)?.browse([document_id])?;
        document.check_access(tx, Operation::Write).await?;
        let row = one_row(
            tx,
            &document,
            &["folder_id", "current_version_id", "active"],
        )
        .await?;
        if !matches!(row.get("active"), Some(Value::Bool(true))) {
            return Err(Error::validation(
                "Restore the document before uploading a new version.",
            ));
        }
        let folder = value_id(row.get("folder_id"))
            .ok_or_else(|| Error::invariant("A document's folder is missing."))?;
        active_folder_company(tx, env, folder).await?;

        // Every append updates the same head. Lock after checking access so stale snapshots
        // serialize or retry at the transaction boundary, without locking inaccessible rows.
        tx.flush_model(document.model_id()).await?;
        tx.query(
            "SELECT id FROM documents_document WHERE id=$1 FOR UPDATE",
            &[&document_id],
        )
        .await?;
        let current = value_id(row.get("current_version_id"));
        if current != expected_version_id {
            return Err(Error::validation(
                "The document has a newer version. Refresh before uploading.",
            ));
        }
        let versions = env.records(VERSION)?;
        let sequence = if let Some(current) = current {
            let head = versions.browse([current])?;
            let row = one_row(tx, &head, &["sequence"]).await?;
            value_id(row.get("sequence"))
                .and_then(|number| i32::try_from(number).ok())
                .and_then(|number| number.checked_add(1))
                .ok_or_else(|| Error::validation("This document cannot have any more versions."))?
        } else {
            1
        };
        let restored_from = match &source {
            FileSource::Existing {
                restored_from_id, ..
            } => restored_from_id.map_or(Cell::Null, Cell::Id),
            _ => Cell::Null,
        };
        *tx.extension::<VersionMutation>() = VersionMutation::Create;
        let version = versions
            .create(
                tx,
                vec![
                    RawVals::new()
                        .set_cell("document_id", Cell::Id(document_id))
                        .set_cell("name", Cell::Str(Arc::from(name)))
                        .set_cell("sequence", Cell::Int(sequence))
                        .set_cell("sealed", Cell::Bool(false))
                        .set_cell("attachment_id", Cell::Null)
                        .set_cell("restored_from_id", restored_from)
                        .set_cell("checksum", Cell::Null)
                        .set_cell("mimetype", Cell::Null)
                        .set_cell("file_size", Cell::Int(0)),
                ],
            )
            .await;
        *tx.extension::<VersionMutation>() = VersionMutation::Closed;
        let version = version?;
        let version_id = version.ensure_one()?.int()?;
        let apply_rules = matches!(&source, FileSource::Upload(_));
        let file = match source {
            FileSource::Upload(upload_id) => {
                attachments::bind_upload(tx, VERSION, version_id, name, upload_id).await?
            }
            FileSource::Generated(bytes) => {
                attachments::store(tx, VERSION, version_id, name, bytes).await?
            }
            FileSource::Existing { attachment, .. } => {
                let mut file = attachments::copy(tx, attachment, VERSION, version_id).await?;
                if file.name != name {
                    env.records("ir.attachment")?
                        .browse([file.id])?
                        .write(
                            tx,
                            RawVals::new().set_cell("name", Cell::Str(Arc::from(name))),
                        )
                        .await?;
                    file.name = name.to_owned();
                }
                file
            }
        };
        let size = i32::try_from(file.size)
            .map_err(|_| Error::invariant("The uploaded file size is out of range."))?;
        *tx.extension::<VersionMutation>() = VersionMutation::Seal(version_id);
        let sealed = version
            .write(
                tx,
                RawVals::new()
                    .set_cell("attachment_id", Cell::Id(file.id))
                    .set_cell("checksum", Cell::Str(Arc::from(file.sha256.as_str())))
                    .set_cell("mimetype", Cell::Str(Arc::from(file.mimetype.as_str())))
                    .set_cell("file_size", Cell::Int(size))
                    .set_cell("sealed", Cell::Bool(true)),
            )
            .await;
        *tx.extension::<VersionMutation>() = VersionMutation::Closed;
        sealed?;
        *tx.extension::<VersionMutation>() = VersionMutation::SetCurrent(document_id);
        let current = document
            .write(
                tx,
                RawVals::new().set_cell("current_version_id", Cell::Id(version_id)),
            )
            .await;
        *tx.extension::<VersionMutation>() = VersionMutation::Closed;
        current?;
        if apply_rules {
            crate::rules::after_upload(tx, &document, folder, version_id, &file.mimetype).await?;
        }
        Ok(VersionReceipt {
            document_id,
            version_id,
            sequence,
            file,
        })
    })
    .await
}

pub(crate) fn upload_receipt(receipt: VersionReceipt) -> Value {
    receipt.into_rpc()
}

const BRIDGE_FIELDS: &[&str] = &[
    "source_sale_order_id",
    "source_purchase_order_id",
    "source_account_move_id",
    "source_project_id",
    "source_task_id",
    "source_employee_id",
];

pub(crate) fn source_fields(env: &Env) -> Vec<&'static str> {
    let Some(model) = env.registry().model(DOCUMENT) else {
        return Vec::new();
    };
    BRIDGE_FIELDS
        .iter()
        .copied()
        .filter(|field| model.field(field).is_some())
        .collect()
}

pub(crate) struct ArchiveSource {
    version: i64,
    links: Vec<(&'static str, i64)>,
}

impl ArchiveSource {
    pub(crate) fn from_row(
        env: &Env,
        version: i64,
        row: &std::collections::BTreeMap<String, Value>,
    ) -> Self {
        let links = source_fields(env)
            .into_iter()
            .filter_map(|field| value_id(row.get(field)).map(|id| (field, id)))
            .collect();
        Self { version, links }
    }

    pub(crate) fn same_links(&self, other: &Self) -> bool {
        self.links == other.links
    }
}

pub(crate) async fn archive_copy(
    tx: &mut Transaction,
    env: &Env,
    folder_id: i64,
    name: &str,
    bytes: Vec<u8>,
    source: &ArchiveSource,
) -> Result<i64> {
    archive_from(
        tx,
        env,
        folder_id,
        name,
        FileSource::Generated(bytes),
        source,
    )
    .await
}

async fn archive_from(
    tx: &mut Transaction,
    env: &Env,
    folder_id: i64,
    name: &str,
    file: FileSource<'_>,
    source: &ArchiveSource,
) -> Result<i64> {
    tx.savepoint(async |tx| {
        let mut vals = RawVals::new()
            .set_cell("name", Cell::Str(Arc::from(name)))
            .set_cell("folder_id", Cell::Id(folder_id));
        for (field, id) in &source.links {
            set_id(&mut vals, field, *id);
        }
        tx.extension::<FilingCopy>().0 = true;
        let created = env.records(DOCUMENT)?.create(tx, vec![vals]).await;
        tx.extension::<FilingCopy>().0 = false;
        let document = created?;
        let document_id = document.ensure_one()?.int()?;
        append(tx, env, document_id, name, file, None).await?;
        *tx.extension::<VersionMutation>() = VersionMutation::SetSource(document_id);
        let write = document
            .write(
                tx,
                RawVals::new().set_cell("source_version_id", Cell::Id(source.version)),
            )
            .await;
        *tx.extension::<VersionMutation>() = VersionMutation::Closed;
        write?;
        Ok(document_id)
    })
    .await
}
