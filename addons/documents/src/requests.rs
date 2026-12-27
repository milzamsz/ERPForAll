// SPDX-License-Identifier: MIT OR Apache-2.0
use erp_sdk::Operation;
use erp_sdk::prelude::*;

use crate::operations::{
    VersionReceipt, check_intake_folder, create_file, eligible_folder_user, one_row,
    upload_receipt, val_id,
};
use crate::public::{ensure_public_folder, field_id};

#[model(
    name = "documents.request",
    description = "Document File Request",
    order = "id desc",
    company_access = parent(edge = "folder_id")
)]
pub struct FileRequest {
    #[field(char, required, size = 255)]
    pub name: Option<Arc<str>>,
    #[field(
        many2one,
        comodel = "documents.folder",
        required,
        ondelete = "restrict"
    )]
    pub folder_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "res.users",
        required,
        readonly,
        ondelete = "restrict"
    )]
    pub assignee_id: Option<RecId>,
    #[field(text)]
    pub instructions: Option<Arc<str>>,
    #[field(date)]
    pub deadline: Option<Date>,
    #[field(selection, required, readonly, selection = [("open", "Open"), ("received", "Received"), ("cancelled", "Cancelled")], default = "open", copy = false)]
    pub state: Option<Arc<str>>,
    #[field(
        many2one,
        comodel = "documents.document",
        readonly,
        copy = false,
        ondelete = "set null"
    )]
    pub document_id: Option<RecId>,
}

#[derive(Default, PartialEq, Eq)]
struct ResolveRequest(Option<i64>);

fn status(row: &std::collections::BTreeMap<String, Value>) -> Option<&str> {
    match row.get("state") {
        Some(Value::Str(state)) => Some(state),
        _ => None,
    }
}

async fn check_open(tx: &mut Transaction, records: &Records) -> Result<()> {
    records.check_access(tx, Operation::Write).await?;
    tx.flush_model(records.model_id()).await?;
    let ids = records.ids();
    tx.query(
        "SELECT id FROM documents_request WHERE id=ANY($1::int8[]) ORDER BY id FOR UPDATE",
        &[&ids],
    )
    .await?;
    if records
        .read_with(tx, &["state"], erp_sdk::Load::Raw)
        .await?
        .iter()
        .any(|row| status(row) != Some("open"))
    {
        return Err(Error::validation("This file request is no longer open."));
    }
    Ok(())
}

#[methods(FileRequest, addon = "documents")]
impl FileRequest {
    #[method(override)]
    async fn create(
        this: &RecordSet<FileRequest>,
        tx: &mut Transaction,
        mut vals_list: Vec<RawVals>,
        sup: Super,
    ) -> Result<Records> {
        for vals in &mut vals_list {
            let folder = val_id(vals, "folder_id")?
                .ok_or_else(|| Error::validation("Choose a destination folder."))?;
            check_intake_folder(tx, this.env(), folder).await?;
            if vals.contains("state") || vals.contains("document_id") {
                return Err(Error::validation(
                    "Only intake actions can resolve a file request.",
                ));
            }
            let user = this.env().uid();
            if val_id(vals, "assignee_id")?.is_some_and(|assignee| assignee != user) {
                return Err(Error::access(
                    "Use the request assignment action to select another user.",
                ));
            }
            *vals = std::mem::take(vals)
                .set_cell("state", Cell::Str(Arc::from("open")))
                .set_cell("document_id", Cell::Null)
                .set_cell("assignee_id", Cell::Id(user));
        }
        sup.call(tx, this.as_records(), (vals_list,)).await
    }

    #[method(override)]
    async fn write(
        this: &RecordSet<FileRequest>,
        tx: &mut Transaction,
        vals: RawVals,
        sup: Super,
    ) -> Result<()> {
        let records = this.as_records();
        if vals.contains("state") || vals.contains("document_id") {
            if tx.extension::<ResolveRequest>().0 != Some(records.ensure_one()?.int()?) {
                return Err(Error::access(
                    "Only intake actions can resolve a file request.",
                ));
            }
        } else {
            if !this.env().su()
                && !tx
                    .has_group(this.env(), "documents.group_documents_manager")
                    .await?
            {
                return Err(Error::access(
                    "Only a Documents manager may modify a file request.",
                ));
            }
            if vals.contains("folder_id") {
                return Err(Error::validation(
                    "The destination of an existing file request is fixed.",
                ));
            }
            if vals.contains("assignee_id") {
                return Err(Error::access(
                    "Use the request assignment action to select the assignee.",
                ));
            }
            check_open(tx, records).await?;
        }
        sup.call(tx, records, (vals,)).await
    }

    /// Assign an open request by exact account login, without listing user records.
    #[method]
    #[rpc(effect = write)]
    async fn erp_assign_user(
        this: &RecordSet<FileRequest>,
        tx: &mut Transaction,
        login: String,
    ) -> Result<bool> {
        let records = this.as_records();
        let id = records.ensure_one()?.int()?;
        let env = records.env();
        check_open(tx, records).await?;
        if !manages_request(tx, records).await? {
            return Err(Error::access(
                "Only the request creator or a Documents manager may assign a file request.",
            ));
        }
        let row = one_row(tx, records, &["folder_id"]).await?;
        let folder = field_id(&row, "folder_id")?;
        let assignee = eligible_folder_user(tx, env, folder, &login, true).await?;
        // Keep the write scoped to the one authorized open request and one eligible recipient.
        tx.execute(
            "UPDATE documents_request SET assignee_id=$2, write_uid=$3,
                    write_date=now() AT TIME ZONE 'UTC' WHERE id=$1",
            &[&id, &assignee, &env.uid()],
        )
        .await?;
        tx.invalidate_records(records, Some(&["assignee_id", "write_uid", "write_date"]))
            .await?;
        Ok(true)
    }

    #[method]
    #[rpc(effect = write)]
    async fn action_cancel(this: &RecordSet<FileRequest>, tx: &mut Transaction) -> Result<bool> {
        let records = this.as_records();
        if !manages_request(tx, records).await? {
            return Err(Error::access(
                "Only the request creator or a Documents manager may cancel this request.",
            ));
        }
        check_open(tx, records).await?;
        resolve(tx, records, "cancelled", None).await?;
        Ok(true)
    }

    #[method]
    #[rpc(effect = write)]
    async fn erp_submit(
        this: &RecordSet<FileRequest>,
        tx: &mut Transaction,
        name: String,
        upload_id: String,
    ) -> Result<Value> {
        tx.savepoint(async |tx| {
            let request = this.as_records();
            check_open(tx, request).await?;
            check_deadline(tx, request.ensure_one()?.int()?).await?;
            let row = one_row(tx, request, &["assignee_id", "folder_id"]).await?;
            if !matches!(row.get("assignee_id"), Some(Value::Int(user)) if *user == this.env().uid())
            {
                return Err(Error::access("Only the assignee may submit a file for this request."));
            }
            let Some(Value::Int(folder)) = row.get("folder_id") else {
                return Err(Error::invariant("The file request has no destination folder."));
            };
            let receipt = create_file(tx, this.env(), *folder, &name, &upload_id).await?;
            resolve(tx, request, "received", Some(receipt.document_id)).await?;
            Ok(upload_receipt(receipt))
        })
        .await
    }
}

async fn resolve(
    tx: &mut Transaction,
    records: &Records,
    state: &str,
    document: Option<i64>,
) -> Result<()> {
    tx.extension::<ResolveRequest>().0 = Some(records.ensure_one()?.int()?);
    let result = records
        .write(
            tx,
            RawVals::new()
                .set_cell("state", Cell::Str(Arc::from(state)))
                .set_cell("document_id", document.map_or(Cell::Null, Cell::Id)),
        )
        .await;
    tx.extension::<ResolveRequest>().0 = None;
    result
}

/// The creator of a request and every Documents manager manage it.
pub(crate) async fn manages_request(tx: &mut Transaction, records: &Records) -> Result<bool> {
    let env = records.env();
    let row = one_row(tx, records, &["create_uid"]).await?;
    Ok(
        matches!(row.get("create_uid"), Some(Value::Int(user)) if *user == env.uid())
            || env.su()
            || tx
                .has_group(env, "documents.group_documents_manager")
                .await?,
    )
}

pub(crate) async fn request_target(tx: &mut Transaction, records: &Records) -> Result<(i64, i64)> {
    let id = records.ensure_one()?.int()?;
    check_open(tx, records).await?;
    if !manages_request(tx, records).await? {
        return Err(Error::access(
            "Only the request creator or a Documents manager may issue an external intake link.",
        ));
    }
    let row = one_row(tx, records, &["folder_id"]).await?;
    let company = ensure_public_folder(tx, records.env(), field_id(&row, "folder_id")?).await?;
    check_deadline(tx, id).await?;
    Ok((id, company))
}

async fn check_deadline(tx: &mut Transaction, id: i64) -> Result<()> {
    // The day ends in the time zone of the company, not in that of the database.
    let rows = tx
        .query(
            "SELECT r.id FROM documents_request r JOIN documents_folder f ON f.id=r.folder_id
                 JOIN res_company c ON c.id=f.company_id
             WHERE r.id=$1 AND (r.deadline IS NULL OR r.deadline >=
                 (transaction_timestamp() AT TIME ZONE COALESCE(NULLIF(c.tz,''),'UTC'))::date)",
            &[&id],
        )
        .await?;
    if rows.is_empty() {
        return Err(Error::validation("The file request deadline has passed."));
    }
    Ok(())
}

pub(crate) async fn external_submit(
    tx: &mut Transaction,
    records: &Records,
    name: &str,
    upload_id: &str,
) -> Result<VersionReceipt> {
    let row = one_row(tx, records, &["folder_id"]).await?;
    let receipt = create_file(
        tx,
        records.env(),
        field_id(&row, "folder_id")?,
        name,
        upload_id,
    )
    .await?;
    resolve(tx, records, "received", Some(receipt.document_id)).await?;
    Ok(receipt)
}
