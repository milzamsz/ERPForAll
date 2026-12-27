// SPDX-License-Identifier: MIT OR Apache-2.0
//! Admission and execution for one logical file. The receipt lives longer than the job.
//! Its result commits in the same transaction as the business rows and the job checkpoint.
use super::*;
use erp_addon_web::import_batch::{authorize, file_status};
use erp_fields::ErrorKind;
use erp_orm::jobs::{
    ChunkResult, EnqueueRequest, HandlerRef, JobContext, JobError, JobHandler, JobKindDecl,
    JobKindRequirement, RunOutcome,
};
use serde::Deserialize;
use sha2::{Digest, Sha256};

const KIND: &str = "web.import_batch";

struct Import;
erp_sdk::jobs::register_job_kind!(
    IMPORT,
    JobKindDecl::new("web", KIND, HandlerRef::Native(&Import)).max_attempts(3)
);
const REQUIRED: [JobKindRequirement; 1] = [JobKindRequirement::new(KIND, "erp-cli")];

pub(crate) fn job_kinds() -> &'static [JobKindRequirement] {
    std::hint::black_box(&IMPORT);
    &REQUIRED
}

/// Upload and pickup adapters use the same identity and admission path. The profile is
/// immutable. A new checksum may replace only a rejected file, with an explicit retry.
pub(super) async fn enqueue(
    tx: &mut Transaction,
    mode: ImportMode,
    options: ExchangeUpload,
    bytes: Bytes,
) -> Result<Json> {
    let env = tx.env();
    if mode != ImportMode::Import
        || options.fields.is_some()
        || options.sheet.is_some()
        || options.separator.is_some()
        || options.decimal.is_some()
        || env.context().contains(STEP_KEY)
        || env.context().contains("_import_limit")
    {
        return Err(Error::validation(
            "Use a saved profile for a complete batch import. Implementation steps require single-file import.",
        ));
    }
    ImportFileType::parse(&options.format)?;
    let batch = options
        .batch
        .ok_or_else(|| Error::programming("Missing batch options."))?;
    let (source, profile, name) = (&batch.source, &batch.profile, &batch.name);
    if source.is_empty()
        || source.len() > 128
        || !source
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
        || name.trim().is_empty()
        || name.len() > 255
        || name.contains(['/', '\\'])
        || name.chars().any(char::is_control)
    {
        return Err(Error::validation(
            "Use a source identifier and a file name without a path.",
        ));
    }
    let model = &options.model;
    let uid = env.uid();
    let company = authorize(tx, &env, model).await?;
    check_transfer_policy(tx, &env.records(model)?, "load").await?;
    let saved = tx
        .query(
            "SELECT settings->'fields' FROM web_import_batch WHERE company_id=$1::bigint
         AND user_id=$2::bigint AND model_name=$3 AND source='' AND profile=$4",
            &[&company, &uid, model, profile],
        )
        .await?;
    let saved = saved
        .first()
        .ok_or_else(|| Error::validation("Choose a saved profile in the active company."))?;
    let fields: Json = saved.get(0);
    let fields: Vec<_> = fields
        .as_array()
        .ok_or_else(|| Error::invariant("Missing mapping."))?
        .iter()
        .filter_map(Json::as_str)
        .collect();
    impex::validate_import_columns(&env.records(model)?, tx, &fields).await?;

    let checksum: String = Sha256::digest(&bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    let existing = tx
        .query(
            "SELECT b.id::bigint,b.state,b.checksum,b.attempts,j.state FROM web_import_batch b
         LEFT JOIN erp_job j ON j.id=b.job_id
         WHERE b.company_id=$1::bigint AND b.user_id=$2::bigint AND b.model_name=$3
           AND b.source=$4 AND b.profile=$5 AND b.name=$6 FOR UPDATE OF b",
            &[&company, &uid, model, source, profile, name],
        )
        .await?;
    let (id, attempts) = if let Some(row) = existing.first() {
        let mut attempts = row.get::<_, Json>(3);
        let state = file_status(row.get(1), row.get(4), &mut attempts)?;
        if !batch.retry && row.get::<_, &str>(2) == checksum {
            return Ok(json!({"state":state}));
        }
        if !batch.retry || state != "failed" {
            return Err(Error::validation(
                "Only a failed file can be replaced. Use Retry failed files or choose a new logical file name.",
            ));
        }
        (row.get::<_, i64>(0), attempts)
    } else {
        if batch.retry {
            return Err(Error::validation(
                "There is no failed file with this identity in the active company.",
            ));
        }
        let inserted = tx.query(
            "INSERT INTO web_import_batch (company_id,user_id,model_name,source,profile,name,state,row_count)
             VALUES ($1::bigint,$2::bigint,$3,$4,$5,$6,'queued',0)
             ON CONFLICT (company_id,model_name,source,profile,name) DO NOTHING RETURNING id::bigint",
            &[&company,&uid,model,source,profile,name],
        ).await?;
        let row = inserted
            .first()
            .ok_or_else(|| Error::validation("File already submitted. Refresh the monitor."))?;
        (row.get::<_, i64>(0), json!([]))
    };

    // Limit processing to the active company even if several are selected in the UI.
    let scoped = env.with_context([("allowed_company_ids", Value::list([Value::Int(company)]))]);
    scoped.companies()?;
    let job = tx
        .enqueue(
            &scoped,
            EnqueueRequest::new(KIND).payload(&json!({"id":id}))?,
        )
        .await?
        .job();
    tx.execute(
        r#"UPDATE web_import_batch SET state='queued',job_id=$2,checksum=$3::text,format=$4,payload=$5,
             attempts=$6::jsonb || jsonb_build_object('state','queued','checksum',$3::text,
               'started_at',to_char(clock_timestamp() AT TIME ZONE 'UTC','YYYY-MM-DD"T"HH24:MI:SS.MS"Z"'),
               'finished_at',NULL,'row',NULL,'field',NULL,'error',NULL)
           WHERE id=$1::bigint"#,
        &[&id,&job.id(),&checksum,&options.format,&bytes.as_ref(),&attempts],
    ).await?;
    Ok(json!({"state":"queued"}))
}

#[derive(Deserialize)]
struct FileRef {
    id: i64,
}

impl JobHandler for Import {
    fn run<'a>(
        &'a self,
        ctx: &'a mut JobContext<'_>,
    ) -> BoxFuture<'a, std::result::Result<RunOutcome, JobError>> {
        Box::pin(async move {
            let FileRef { id } = ctx.payload()?;
            let job = ctx.job().id();
            ctx.chunk(move |tx| {
                Box::pin(async move {
                    process(tx, id, job).await?;
                    Ok(ChunkResult::done(true, 1))
                })
            })
            .await?;
            Ok(RunOutcome::Done)
        })
    }
}

const REJECTED: &str =
    "Check required values, types and references. Test the corrected file before retrying.";
/// Profiles saved before the option existed; a profile cannot be changed.
const REJECTED_WITHOUT_DECIMAL: &str = "Check required values, types and references. This mapping has no decimal separator: if the file writes numbers such as 1.500, save a new mapping that has one. Test the corrected file before retrying.";

/// Only the loader's physical row and a mapped technical field can enter the receipt.
/// Free-form messages and even their optional details can contain customer data.
fn diagnosis(message: Option<&Json>, fields: &[Option<String>], text: &str) -> Json {
    let row = message.and_then(|m| m["file_rows"]["from"].as_u64());
    // a column `partner_id/id` is reported by its field `partner_id`
    let field = message.and_then(|m| m["field"].as_str()).filter(|f| {
        let mut mapped = fields.iter().flatten();
        mapped.any(|v| v.split('/').next() == Some(*f))
    });
    json!({"error":text,"row":row,"field":field})
}

fn messages<'a>(reply: &'a Json, kind: &'a str) -> impl Iterator<Item = &'a Json> {
    let all = reply["messages"].as_array().into_iter().flatten();
    all.filter(move |m| m["type"] == kind)
}

/// The only warning of an import that succeeds: a name that several records have.
fn repeated_names(reply: &Json, fields: &[Option<String>]) -> Option<Json> {
    let rows: HashSet<_> = messages(reply, "warning")
        .map(|m| m["file_rows"]["from"].as_u64())
        .collect();
    let text = match rows.len() {
        0 => return None,
        1 => "1 record refers to a name that several records have. The first match was used. Check it.".to_owned(),
        n => format!("{n} records refer to a name that several records have. The first match was used. Check them."),
    };
    Some(diagnosis(messages(reply, "warning").next(), fields, &text))
}

async fn process(tx: &mut Transaction, id: i64, job: i64) -> Result<()> {
    let env = tx.env();
    let company = env
        .company_id()?
        .ok_or_else(|| Error::access("Missing import company."))?;
    let rows = tx
        .query(
            "SELECT b.model_name,b.format,b.payload,p.settings FROM web_import_batch b
         JOIN web_import_batch p ON p.company_id=b.company_id AND p.user_id=b.user_id
           AND p.model_name=b.model_name AND p.profile=b.profile AND p.source=''
         WHERE b.id=$1::bigint AND b.job_id=$2 AND b.state='queued'
           AND b.company_id=$3::bigint AND b.user_id=$4::bigint FOR UPDATE OF b",
            &[&id, &job, &company, &env.uid()],
        )
        .await?;
    let Some(row) = rows.first() else {
        // Completed before a worker interruption, or superseded by an explicit retry.
        return Ok(());
    };
    let model: &str = row.get(0);
    let format: &str = row.get(1);
    let settings: Json = row.get(3);
    let header: Vec<String> = serde_json::from_value(settings["header"].clone())
        .map_err(|_| Error::invariant("Invalid saved import header."))?;
    let options: ExchangeUpload = serde_json::from_value(json!({
        "model":model, "format":format, "fields":settings["fields"],
        "separator":if format=="csv" { &settings["separator"] } else { &Json::Null },
        "decimal":if format=="csv" { &settings["decimal"] } else { &Json::Null },
        "sheet":if format=="xlsx" { &settings["sheet"] } else { &Json::Null }
    }))
    .map_err(|_| Error::invariant("Invalid saved import mapping."))?;
    let rejected = if format == "csv" && options.decimal.is_none() {
        REJECTED_WITHOUT_DECIMAL
    } else {
        REJECTED
    };
    let fields = options
        .fields
        .clone()
        .ok_or_else(|| Error::invariant("Missing saved import mapping."))?;
    let mut failure = None;
    let mut notice = None;
    let result = tx
        .savepoint(async |tx| {
            authorize(tx, &env, model).await?;
            let data = Bytes::from(row.get::<_, Vec<u8>>(2));
            let reply = upload(tx, ImportMode::Import, options, data, Some(&header)).await?;
            let Some(ids) = reply["ids"].as_array() else {
                failure = Some(diagnosis(
                    messages(&reply, "error").next(),
                    &fields,
                    rejected,
                ));
                return Err(Error::validation("Import rejected."));
            };
            notice = repeated_names(&reply, &fields);
            i32::try_from(ids.len()).map_err(|_| Error::invariant("Import count overflow."))
        })
        .await;
    let (state, count, detail) = match result {
        Ok(count) => ("successful", count, notice.unwrap_or_else(|| json!({}))),
        Err(error) => {
            let hint = match error.kind() {
                ErrorKind::Access | ErrorKind::AccessDenied => {
                    "Check import access in the active company before retrying."
                }
                ErrorKind::Validation | ErrorKind::UserError => {
                    "Check file limits, header order, worksheet and mapping against the saved profile."
                }
                ErrorKind::Concurrency | ErrorKind::Lock => return Err(error),
                _ => "Import interrupted. Check the worker and test the file before retrying.",
            };
            (
                "failed",
                0,
                failure.unwrap_or_else(|| json!({"error":hint})),
            )
        }
    };
    let affected = tx.execute(
        r#"UPDATE web_import_batch SET state=$2::text,row_count=$3::integer,payload=NULL,
             attempts=jsonb_set(attempts,'{-1}', (attempts->-1) || $4::jsonb || jsonb_build_object(
               'state',$2::text,'count',$3::integer,
               'finished_at',to_char(clock_timestamp() AT TIME ZONE 'UTC','YYYY-MM-DD"T"HH24:MI:SS.MS"Z"')))
           WHERE id=$1::bigint AND job_id=$5 AND state='queued'"#,
        &[&id,&state,&count,&detail,&job],
    ).await?;
    if affected != 1 {
        return Err(Error::invariant("Unable to finalize import receipt."));
    }
    Ok(())
}
