// SPDX-License-Identifier: MIT OR Apache-2.0
erp_sdk::addon!(name = "documents_business", depends = ["base", "documents"]);

use erp_sdk::Operation;
use erp_sdk::prelude::*;
erp_sdk::model_ref!(Document = "documents.document");
const SOURCES: [(&str, &str); 6] = [
    ("source_sale_order_id", "sale.order"),
    ("source_purchase_order_id", "purchase.order"),
    ("source_account_move_id", "account.move"),
    ("source_project_id", "project.project"),
    ("source_task_id", "project.task"),
    ("source_employee_id", "hr.employee"),
];

/// Linking a file to a business record takes write access to that record. A copy of a linked file
/// keeps the link, and whoever may read the record may file one.
fn link_right(tx: &mut Transaction) -> Operation {
    if tx.extension::<erp_addon_documents::FilingCopy>().0 {
        Operation::Read
    } else {
        Operation::Write
    }
}

/// A source link narrows visibility to the intersection of the folder and business record.
/// Reassigning or clearing an existing link would silently change that audience.
async fn check_links(records: &Records, tx: &mut Transaction, vals: &RawVals) -> Result<()> {
    let right = link_right(tx);
    for (field, model) in SOURCES {
        let Some(value) = vals.get(field) else {
            continue;
        };
        if records.spec().field(field).is_none() {
            continue;
        }
        let source = match value {
            Cell::Id(id) if *id > 0 => Some(*id),
            Cell::Null | Cell::Bool(false) => None,
            _ => return Err(Error::validation("Invalid business document source.")),
        };
        if let Some(id) = source {
            let record = records.env().records(model)?.browse([id])?;
            record.check_access(tx, right).await?;
            if record.exists(tx).await?.is_empty() {
                return Err(Error::access("Business record unavailable."));
            }
        }
        for record in records.iter() {
            if let Cell::Id(previous) = record.cell(tx, field).await?
                && Some(previous) != source
            {
                return Err(Error::validation(
                    "A document's business record cannot be changed after linking.",
                ));
            }
        }
    }
    Ok(())
}

/// Check `right` on every business record that the files are linked to.
async fn check_sources(documents: &Records, tx: &mut Transaction, right: Operation) -> Result<()> {
    for document in documents.iter() {
        for (field, model) in SOURCES {
            if document.spec().field(field).is_some()
                && let Cell::Id(id) = document.cell(tx, field).await?
            {
                document
                    .env()
                    .records(model)?
                    .browse([id])?
                    .check_access(tx, right)
                    .await?;
            }
        }
    }
    Ok(())
}

#[extend(Document, addon = "documents_business")]
pub struct LinkedDocument {}

struct DocumentLinks;
#[methods(Document, addon = "documents_business")]
impl DocumentLinks {
    #[method(override)]
    async fn write(
        this: &RecordSet<Document>,
        tx: &mut Transaction,
        vals: RawVals,
        sup: Super,
    ) -> Result<()> {
        if SOURCES.iter().any(|(field, _)| vals.get(field).is_some()) {
            this.as_records().check_access(tx, Operation::Write).await?;
            this.as_records().lock_for_update(tx, true).await?;
            check_links(this.as_records(), tx, &vals).await?;
        }
        sup.call(tx, this.as_records(), (vals,)).await
    }
    #[method(override)]
    async fn create(
        this: &RecordSet<Document>,
        tx: &mut Transaction,
        vals_list: Vec<RawVals>,
        sup: Super,
    ) -> Result<Records> {
        for vals in &vals_list {
            check_links(this.as_records(), tx, vals).await?;
        }
        let right = link_right(tx);
        let records: Records = sup.call(tx, this.as_records(), (vals_list,)).await?;
        // Defaults and nested one-to-many commands are materialized by super.
        check_sources(&records, tx, right).await?;
        Ok(records)
    }

    /// A linked file is evidence of its business record. Like an attachment of that record, it is
    /// deleted only by somebody who may change the record.
    #[method(override)]
    async fn unlink(this: &RecordSet<Document>, tx: &mut Transaction, sup: Super) -> Result<()> {
        let documents = this.as_records();
        documents.check_access(tx, Operation::Unlink).await?;
        check_sources(documents, tx, Operation::Write).await?;
        sup.call(tx, documents, ()).await
    }
}
