// SPDX-License-Identifier: MIT OR Apache-2.0
use erp_sdk::attachments;
use erp_sdk::documents_worker::{self, Operation as WorkerOperation, Output};
use erp_sdk::jobs::{
    ChunkResult, EnqueueRequest, HandlerRef, JobContext, JobError, JobHandler, JobKey, JobKindDecl,
    OnDuplicate, RunOutcome,
};
use erp_sdk::prelude::*;
use erp_sdk::serde_json::{self, json};
use erp_sdk::{BoxFuture, Operation};
use std::sync::Mutex;

use crate::Version;
use crate::operations::{ArchiveSource, archive_copy, source_fields};
use crate::public::field_id;

const MAX_BYTES: u64 = 32 * 1024 * 1024;
const MAX_TEXT_BYTES: usize = 512 * 1024;
const MAX_OUTPUTS: usize = 200;
const MODEL: &str = "documents.extraction";
const VERSION: &str = "documents.version";
const KIND: &str = "documents.process";

/// A checked, version-specific extraction result.
#[model(
    name = "documents.extraction",
    description = "Document Text Extraction",
    order = "id desc",
    company_access = parent(edge = "version_id"),
    constraints = [("_mode_unique", "UNIQUE (version_id, structured)", "This version already has an extraction for this mode.")]
)]
pub struct Extraction {
    #[field(
        many2one,
        comodel = "documents.version",
        required,
        readonly,
        ondelete = "cascade",
        index
    )]
    pub version_id: Option<RecId>,
    #[field(boolean, readonly)]
    pub structured: bool,
    #[field(text, readonly, index = "trigram")]
    pub text: Option<Arc<str>>,
    #[field(json, readonly)]
    pub pages: Option<serde_json::Value>,
}

#[derive(Default)]
struct StoreExtraction(bool);

struct ProcessingJob;

erp_sdk::jobs::register_job_kind!(
    DOCUMENT_PROCESSING,
    JobKindDecl::new("documents", KIND, HandlerRef::Native(&ProcessingJob)).max_attempts(2)
);

const REQUIRED: [erp_sdk::jobs::JobKindRequirement; 1] = [erp_sdk::jobs::JobKindRequirement::new(
    KIND,
    "erp-addon-documents",
)];

/// Job kinds required when a node serves the Documents addon.
pub fn job_kinds() -> &'static [erp_sdk::jobs::JobKindRequirement] {
    std::hint::black_box(&DOCUMENT_PROCESSING);
    &REQUIRED
}

#[derive(Clone, serde::Serialize, serde::Deserialize)]
#[serde(tag = "operation", rename_all = "snake_case")]
enum Task {
    Extract {
        version_id: i64,
        structured: bool,
    },
    Merge {
        version_ids: Vec<i64>,
        name: String,
    },
    Split {
        version_id: i64,
        groups: Vec<Vec<u32>>,
    },
    Rotate {
        version_id: i64,
        pages: Vec<u32>,
        degrees: u16,
    },
}

async fn enqueue(tx: &mut Transaction, env: &Env, task: Task) -> Result<Value> {
    env.generation_attachment::<documents_worker::Service>()
        .map_err(|_| Error::validation("Document processing is not configured on this server."))?;
    let request = EnqueueRequest::new(KIND).payload(&task)?;
    let request = match task {
        Task::Extract {
            version_id,
            structured,
        } => request
            .singleton(JobKey::new(&format!("{version_id}:{structured}"))?)
            .dedup(
                JobKey::new(&format!("{version_id}:{structured}:{}", env.uid()))?,
                OnDuplicate::Keep,
            ),
        _ => request,
    };
    let job = tx.enqueue(env, request).await?.job();
    Ok(Value::Int(job.id()))
}

struct SourceFile {
    attachment: i64,
    mimetype: String,
    name: String,
    folder: i64,
    version: i64,
    archive: ArchiveSource,
}

async fn source(tx: &mut Transaction, env: &Env, id: i64) -> Result<SourceFile> {
    let version = env.records(VERSION)?.browse([id])?;
    version.check_access(tx, Operation::Read).await?;
    let data = crate::operations::one_row(
        tx,
        &version,
        &["attachment_id", "document_id", "name", "mimetype", "sealed"],
    )
    .await?;
    let (Some(Value::Str(name)), Some(Value::Str(mimetype)), Some(Value::Bool(true))) =
        (data.get("name"), data.get("mimetype"), data.get("sealed"))
    else {
        return Err(Error::validation("Choose a sealed file version."));
    };
    let document = env
        .records("documents.document")?
        .browse([field_id(&data, "document_id")?])?;
    document.check_access(tx, Operation::Write).await?;
    let mut fields = source_fields(env);
    fields.extend(["folder_id", "active"]);
    let row = crate::operations::one_row(tx, &document, &fields).await?;
    if !matches!(row.get("active"), Some(Value::Bool(true))) {
        return Err(Error::validation(
            "Restore the document before processing it.",
        ));
    }
    Ok(SourceFile {
        attachment: field_id(&data, "attachment_id")?,
        mimetype: mimetype.to_string(),
        name: name.to_string(),
        folder: field_id(&row, "folder_id")?,
        version: id,
        archive: ArchiveSource::from_row(env, id, &row),
    })
}

fn pdf(file: &SourceFile) -> Result<()> {
    if file.mimetype != "application/pdf" {
        return Err(Error::validation("This operation requires a PDF version."));
    }
    Ok(())
}

fn supported_ocr(mimetype: &str) -> bool {
    matches!(mimetype, "application/pdf" | "image/png" | "image/jpeg")
}

async fn save_extraction(
    tx: &mut Transaction,
    env: &Env,
    version_id: i64,
    structured: bool,
    text: &str,
    pages: &serde_json::Value,
) -> Result<ChunkResult<serde_json::Value>> {
    source(tx, env, version_id).await?;
    if text.len() > MAX_TEXT_BYTES
        || pages
            .as_array()
            .is_none_or(|pages| pages.len() > MAX_OUTPUTS)
    {
        return Err(Error::validation(
            "The extraction output exceeds the supported limit.",
        ));
    }
    let extractions = env.records(MODEL)?;
    let domain = Domain::and([
        Domain::condition("version_id", Operator::Eq, version_id)?,
        Domain::condition("structured", Operator::Eq, structured)?,
    ]);
    let existing = extractions.search(tx, &domain).await?;
    let vals = RawVals::new()
        .set_cell("text", Cell::Str(text.into()))
        .set_cell("pages", Cell::Json(Arc::new(pages.clone())));
    tx.extension::<StoreExtraction>().0 = true;
    let stored = if existing.is_empty() {
        extractions
            .create(
                tx,
                vec![
                    vals.set_cell("version_id", Cell::Id(version_id))
                        .set_cell("structured", Cell::Bool(structured)),
                ],
            )
            .await
            .map(|_| ())
    } else {
        existing.write(tx, vals).await
    };
    tx.extension::<StoreExtraction>().0 = false;
    stored?;
    Ok(ChunkResult::done(
        json!({"version_id":version_id,"structured":structured}),
        1,
    ))
}

async fn merge_sources(
    tx: &mut Transaction,
    env: &Env,
    version_ids: &[i64],
) -> Result<Vec<SourceFile>> {
    if !(2..=10).contains(&version_ids.len()) {
        return Err(Error::validation("Select between 2 and 10 PDFs to merge."));
    }
    let mut files = Vec::<SourceFile>::with_capacity(version_ids.len());
    for id in version_ids {
        let file = source(tx, env, *id).await?;
        pdf(&file)?;
        if let Some(origin) = files.first()
            && (file.folder != origin.folder || !file.archive.same_links(&origin.archive))
        {
            return Err(Error::validation(
                "Merge versions from the same folder and linked ERP record.",
            ));
        }
        files.push(file);
    }
    Ok(files)
}

async fn prepare(tx: &mut Transaction, task: Task) -> Result<WorkerOperation> {
    let env = tx.env();
    match task {
        Task::Extract {
            version_id,
            structured,
        } => {
            let input = source(tx, &env, version_id).await?;
            if !supported_ocr(&input.mimetype) {
                return Err(Error::validation(
                    "Text extraction supports PDF, PNG and JPEG files.",
                ));
            }
            let bytes = attachments::read(tx, input.attachment, MAX_BYTES).await?;
            Ok(WorkerOperation::Extract {
                bytes,
                mimetype: input.mimetype,
                structured,
            })
        }
        Task::Merge { version_ids, .. } => {
            let files = merge_sources(tx, &env, &version_ids).await?;
            let mut inputs = Vec::with_capacity(files.len());
            let mut remaining = MAX_BYTES;
            for file in files {
                let bytes = attachments::read(tx, file.attachment, remaining).await?;
                remaining -= bytes.len() as u64;
                inputs.push(bytes);
            }
            Ok(WorkerOperation::Merge { inputs })
        }
        Task::Split { version_id, groups } => {
            let file = source(tx, &env, version_id).await?;
            pdf(&file)?;
            let bytes = attachments::read(tx, file.attachment, MAX_BYTES).await?;
            Ok(WorkerOperation::Split { bytes, groups })
        }
        Task::Rotate {
            version_id,
            pages,
            degrees,
        } => {
            let file = source(tx, &env, version_id).await?;
            pdf(&file)?;
            let bytes = attachments::read(tx, file.attachment, MAX_BYTES).await?;
            Ok(WorkerOperation::Rotate {
                bytes,
                pages,
                degrees,
            })
        }
    }
}

async fn publish(
    tx: &mut Transaction,
    env: &Env,
    origin: SourceFile,
    title: &str,
    outputs: &[Vec<u8>],
) -> Result<ChunkResult<serde_json::Value>> {
    if outputs.is_empty() || outputs.len() > MAX_OUTPUTS {
        return Err(Error::validation(
            "The document worker returned an invalid number of PDF files.",
        ));
    }
    let stem = title.strip_suffix(".pdf").unwrap_or(title);
    let end = stem
        .char_indices()
        .map(|(offset, _)| offset)
        .find(|offset| *offset > 230)
        .unwrap_or(stem.len());
    let stem = &stem[..end];
    let mut documents = Vec::with_capacity(outputs.len());
    let numbered = outputs.len() > 1;
    for (index, bytes) in outputs.iter().enumerate() {
        let name = if numbered {
            format!("{stem} - {}.pdf", index + 1)
        } else {
            format!("{stem}.pdf")
        };
        let id = archive_copy(
            tx,
            env,
            origin.folder,
            &name,
            bytes.clone(),
            &origin.archive,
        )
        .await?;
        documents.push(id);
    }
    Ok(ChunkResult::done(
        json!({"document_ids":documents, "source_version_id":origin.version}),
        documents.len() as u64,
    ))
}

#[methods(Extraction, addon = "documents")]
impl Extraction {
    #[method(override)]
    async fn create(
        this: &RecordSet<Extraction>,
        tx: &mut Transaction,
        vals_list: Vec<RawVals>,
        sup: Super,
    ) -> Result<Records> {
        if !tx.extension::<StoreExtraction>().0 {
            return Err(Error::access(
                "Only the processing job may save extracted text.",
            ));
        }
        sup.call(tx, this.as_records(), (vals_list,)).await
    }

    #[method(override)]
    async fn write(
        this: &RecordSet<Extraction>,
        tx: &mut Transaction,
        vals: RawVals,
        sup: Super,
    ) -> Result<()> {
        if !tx.extension::<StoreExtraction>().0 {
            return Err(Error::access(
                "Only the processing job may save extracted text.",
            ));
        }
        sup.call(tx, this.as_records(), (vals,)).await
    }
}

type Handoff = (Arc<documents_worker::Service>, WorkerOperation);

impl JobHandler for ProcessingJob {
    fn run<'a>(
        &'a self,
        ctx: &'a mut JobContext<'_>,
    ) -> BoxFuture<'a, std::result::Result<RunOutcome, JobError>> {
        Box::pin(async move {
            let task: Task = ctx.payload()?;
            let handoff = Arc::new(Mutex::new(None::<Handoff>));
            let slot = Arc::clone(&handoff);
            let input_task = task.clone();
            ctx.chunk(move |tx| {
                let task = input_task.clone();
                let slot = Arc::clone(&slot);
                Box::pin(async move {
                    let worker = tx
                        .env()
                        .generation_attachment::<documents_worker::Service>()?;
                    let input = prepare(tx, task).await?;
                    *slot.lock().map_err(|_| handoff_failed())? = Some((worker, input));
                    Ok(ChunkResult::more(serde_json::Value::Null, 0, Some(1)))
                })
            })
            .await?;
            let (worker, input) = handoff
                .lock()
                .map_err(|_| handoff_failed())?
                .take()
                .ok_or_else(handoff_failed)?;
            let output = ctx
                .external(async move |cancel| {
                    if cancel.is_cancelled() {
                        return Err(JobError::transient(
                            "cancelled",
                            "Document processing was cancelled.",
                        ));
                    }
                    worker.0.execute(input).await.map_err(JobError::from)
                })
                .await?;
            let output = Arc::new(output);
            ctx.chunk(move |tx| {
                let task = task.clone();
                let output = Arc::clone(&output);
                Box::pin(async move { complete(tx, task, &output).await.map_err(JobError::from) })
            })
            .await?;
            Ok(RunOutcome::Done)
        })
    }
}

fn handoff_failed() -> JobError {
    JobError::permanent(
        "document_handoff",
        "Document processing did not prepare a worker input.",
    )
}

async fn complete(
    tx: &mut Transaction,
    task: Task,
    output: &Output,
) -> Result<ChunkResult<serde_json::Value>> {
    let env = tx.env();
    match (task, output) {
        (
            Task::Extract {
                version_id,
                structured,
            },
            Output::Text { text, pages },
        ) => save_extraction(tx, &env, version_id, structured, text, pages).await,
        (Task::Merge { version_ids, name }, Output::Files(outputs)) => {
            let origin = merge_sources(tx, &env, &version_ids)
                .await?
                .into_iter()
                .next()
                .ok_or_else(|| Error::invariant("No source PDFs were selected."))?;
            publish(tx, &env, origin, &name, outputs).await
        }
        (Task::Split { version_id, .. }, Output::Files(outputs)) => {
            let file = source(tx, &env, version_id).await?;
            let title = format!("{} - Split", file.name.trim_end_matches(".pdf"));
            publish(tx, &env, file, &title, outputs).await
        }
        (Task::Rotate { version_id, .. }, Output::Files(outputs)) => {
            let file = source(tx, &env, version_id).await?;
            let title = format!("{} - Rotated", file.name.trim_end_matches(".pdf"));
            publish(tx, &env, file, &title, outputs).await
        }
        _ => Err(Error::invariant(
            "The document worker returned the wrong output type.",
        )),
    }
}

#[methods(Version, addon = "documents")]
impl Version {
    #[method]
    #[rpc(effect = write)]
    async fn erp_extract_text(
        this: &RecordSet<Version>,
        tx: &mut Transaction,
        structured: bool,
    ) -> Result<Value> {
        let version_id = this.as_records().ensure_one()?.int()?;
        let file = source(tx, this.env(), version_id).await?;
        if !supported_ocr(&file.mimetype) {
            return Err(Error::validation(
                "Text extraction supports PDF, PNG and JPEG files.",
            ));
        }
        enqueue(
            tx,
            this.env(),
            Task::Extract {
                version_id,
                structured,
            },
        )
        .await
    }

    #[method]
    #[rpc(effect = write, model)]
    async fn erp_pdf_merge(
        this: &RecordSet<Version>,
        tx: &mut Transaction,
        version_ids: Vec<i64>,
        name: String,
    ) -> Result<Value> {
        if !(2..=10).contains(&version_ids.len()) || name.trim().is_empty() {
            return Err(Error::validation(
                "Select 2–10 PDFs and enter an output filename.",
            ));
        }
        merge_sources(tx, this.env(), &version_ids).await?;
        enqueue(tx, this.env(), Task::Merge { version_ids, name }).await
    }

    #[method]
    #[rpc(effect = write)]
    async fn erp_pdf_split(
        this: &RecordSet<Version>,
        tx: &mut Transaction,
        groups: Vec<Vec<i64>>,
    ) -> Result<Value> {
        let version_id = this.as_records().ensure_one()?.int()?;
        pdf(&source(tx, this.env(), version_id).await?)?;
        let groups = groups
            .into_iter()
            .map(page_selection)
            .collect::<Result<Vec<_>>>()?;
        if groups.iter().map(Vec::len).sum::<usize>() > MAX_OUTPUTS
            || groups.iter().any(Vec::is_empty)
        {
            return Err(Error::validation(
                "Supply at most 200 nonempty page groups.",
            ));
        }
        enqueue(tx, this.env(), Task::Split { version_id, groups }).await
    }

    #[method]
    #[rpc(effect = write)]
    async fn erp_pdf_rotate(
        this: &RecordSet<Version>,
        tx: &mut Transaction,
        pages: Vec<i64>,
        degrees: i64,
    ) -> Result<Value> {
        let version_id = this.as_records().ensure_one()?.int()?;
        pdf(&source(tx, this.env(), version_id).await?)?;
        let pages = page_selection(pages)?;
        let degrees = match degrees {
            90 => 90,
            180 => 180,
            270 => 270,
            _ => return Err(Error::validation("Rotate by 90, 180 or 270 degrees.")),
        };
        enqueue(
            tx,
            this.env(),
            Task::Rotate {
                version_id,
                pages,
                degrees,
            },
        )
        .await
    }
}

fn page_selection(pages: Vec<i64>) -> Result<Vec<u32>> {
    if pages.len() > MAX_OUTPUTS {
        return Err(Error::validation("Select at most 200 PDF pages."));
    }
    pages
        .into_iter()
        .map(|page| match u32::try_from(page) {
            Ok(page @ 1..) => Ok(page),
            _ => Err(Error::validation("PDF page numbers start at one.")),
        })
        .collect()
}

#[methods(crate::Document, addon = "documents")]
impl crate::Document {
    /// Search only the text of readable current versions. A result never carries an old version's
    /// contents or reveal documents hidden by folder, company or source-record rules.
    #[method]
    #[rpc(effect = read, model)]
    async fn erp_search_contents(
        this: &RecordSet<crate::Document>,
        tx: &mut Transaction,
        query: String,
        limit: i64,
    ) -> Result<Value> {
        let query = query.trim();
        if !(2..=200).contains(&query.len()) || !(1..=100).contains(&limit) {
            return Err(Error::validation(
                "Enter 2–200 characters and request at most 100 matches.",
            ));
        }
        let pattern = format!(
            "%{}%",
            query
                .replace('\\', "\\\\")
                .replace('%', "\\%")
                .replace('_', "\\_")
        );
        let documents = this
            .as_records()
            .search_with(
                tx,
                &Domain::condition(
                    "current_version_id.extraction_ids.text",
                    Operator::EqILike,
                    pattern,
                )?,
                &SearchOptions::new().limit(limit as u64),
            )
            .await?;
        Ok(Value::list(documents.ids().into_iter().map(Value::Int)))
    }
}
