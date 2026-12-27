// SPDX-License-Identifier: MIT OR Apache-2.0
//! Private saved mappings and durable file receipts. No generic model access is granted.
//! A profile reserves the empty source and its own name. Each other row is one logical
//! file, even after the queue and its run history have been pruned.
#![allow(clippy::too_many_arguments, reason = "named RPC parameters")]

use erp_sdk::Operation;
use erp_sdk::prelude::*;
use serde_json::{Value as Json, json};
use std::collections::HashSet;

#[model(
    name = "web.import.batch",
    description = "Import Batch",
    log_access = false,
    company_access = direct(field = "company_id", branch = "exact", empty = "deny"),
    constraints = [("_identity", "UNIQUE(company_id,model_name,source,profile,name)", "This import identity is already registered.")],
    indexes = [("_monitor", "(company_id, user_id, model_name, id DESC)")]
)]
pub struct ImportBatch {
    #[field(many2one, required, comodel = "res.company", ondelete = "restrict")]
    pub company_id: Option<RecId>,
    #[field(many2one, required, comodel = "res.users", ondelete = "restrict")]
    pub user_id: Option<RecId>,
    #[field(char, required)]
    pub model_name: Option<Arc<str>>,
    #[field(char, required)]
    pub source: Option<Arc<str>>,
    #[field(char, required)]
    pub profile: Option<Arc<str>>,
    #[field(char, required)]
    pub name: Option<Arc<str>>,
    #[field(char, required)]
    pub state: Option<Arc<str>>,
    #[field(json, groups = ".")]
    pub settings: Option<Json>,
    #[field(json, groups = ".")]
    pub attempts: Option<Json>,
    #[field(char, groups = ".")]
    pub checksum: Option<Arc<str>>,
    #[field(char)]
    pub format: Option<Arc<str>>,
    #[field(integer)]
    pub row_count: i32,
    #[field(bigint, groups = ".")]
    pub job_id: Option<BigInt>,
    #[field(binary, groups = ".")]
    pub payload: Option<Blob>,
}

/// A file, its saved profile and its history have the same caller and active company.
pub async fn authorize(tx: &mut Transaction, env: &Env, model: &str) -> Result<i64> {
    let company = env
        .company_id()?
        .ok_or_else(|| Error::access("Select an active company to import files."))?;
    if !tx.has_group(env, "base.group_user").await? {
        return Err(Error::access("Only internal users can import batches."));
    }
    let records = env.records(model)?;
    records.check_access(tx, Operation::Create).await?;
    records.check_access(tx, Operation::Write).await?;
    Ok(company)
}

// The browser picker offers direct fields and explicit IDs for relations. Project
// policy once per monitor read, including when a field was removed after saving.
async fn available_columns(
    tx: &mut Transaction,
    env: &Env,
    model: &str,
) -> Result<HashSet<String>> {
    let records = env.records(model)?;
    let mut columns = HashSet::new();
    for (name, access) in records.fields_get(tx, None, Some(&["readonly"])).await? {
        if name == "id" {
            columns.insert(name);
            continue;
        }
        let Some(field) = records.spec().field(&name) else {
            continue;
        };
        if access.get("readonly") != Some(&Value::Bool(false)) || field.secret || field.encrypted {
            continue;
        }
        if let Some(target) = field.ty.comodel() {
            if !env.records(target)?.has_access(tx, Operation::Read).await? {
                continue;
            }
            columns.insert(format!("{name}/id"));
            columns.insert(format!("{name}/.id"));
        }
        columns.insert(name);
    }
    Ok(columns)
}

/// A revoked principal, cancellation or an exhausted job may have stopped the worker
/// before it could record a rejection. Persist this diagnosis when the file is retried.
pub fn file_status(state: &str, job: Option<&str>, attempts: &mut Json) -> Result<&'static str> {
    let last = attempts
        .as_array_mut()
        .and_then(|a| a.last_mut())
        .ok_or_else(|| Error::invariant("Missing batch import attempt."))?;
    let current = match (state, job) {
        ("successful", _) => "successful",
        ("failed", _) => "failed",
        ("queued", Some("running")) => "running",
        ("queued", Some("ready" | "held")) => "queued",
        ("queued", None | Some("dead")) => {
            last["error"] = json!("Worker stopped. Check import permissions and retry this file.");
            "failed"
        }
        _ => return Err(Error::invariant("Invalid batch import state.")),
    };
    last["state"] = json!(current);
    Ok(current)
}

#[methods(ImportBatch)]
impl ImportBatch {
    #[method(override, sealed)]
    async fn create(
        _this: &RecordSet<ImportBatch>,
        _tx: &mut Transaction,
        _vals_list: Vec<RawVals>,
        _sup: Super,
    ) -> Result<Records> {
        Err(Error::access("Use the batch import service."))
    }

    #[method(override, sealed)]
    async fn write(
        _this: &RecordSet<ImportBatch>,
        _tx: &mut Transaction,
        _vals: RawVals,
        _sup: Super,
    ) -> Result<()> {
        Err(Error::access(
            "Import receipts are managed by the batch import service.",
        ))
    }

    #[method(override, sealed)]
    async fn unlink(
        _this: &RecordSet<ImportBatch>,
        _tx: &mut Transaction,
        _sup: Super,
    ) -> Result<()> {
        Err(Error::access("Import receipts cannot be deleted."))
    }

    /// Keep a mapping immutable: a changed mapping requires a new profile name.
    #[method]
    #[rpc(effect = write, model)]
    async fn save_profile(
        this: &RecordSet<ImportBatch>,
        tx: &mut Transaction,
        model: String,
        name: String,
        fields: Vec<Option<String>>,
        header: Vec<String>,
        separator: String,
        sheet: Option<String>,
        #[arg(default = None)] decimal: Option<String>,
    ) -> Result<Value> {
        let env = this.as_records().env();
        let company = authorize(tx, env, &model).await?;
        let name = name.trim();
        if name.is_empty() || name.len() > 128 || name.chars().any(char::is_control) {
            return Err(Error::validation("Enter a profile name of 1 to 128 bytes."));
        }
        if !matches!(separator.as_str(), "," | ";" | "\t")
            || !matches!(decimal.as_deref(), None | Some("," | "."))
            || fields.len() != header.len()
            || !fields.iter().any(Option::is_some)
            || fields.iter().flatten().any(|f| f.trim().is_empty())
        {
            return Err(Error::validation(
                "Check the separators and map at least one file column.",
            ));
        }
        let available = available_columns(tx, env, &model).await?;
        let mut seen = HashSet::new();
        if fields
            .iter()
            .flatten()
            .any(|field| !available.contains(field) || !seen.insert(field))
        {
            return Err(Error::validation("Map each available field only once."));
        }
        let mut settings = json!({"name":name,"fields":fields,"header":header,"separator":separator,"sheet":sheet});
        if let Some(decimal) = decimal {
            settings["decimal"] = json!(decimal);
        }
        if settings.to_string().len() > 256 * 1024 {
            return Err(Error::validation(
                "An import profile is limited to 256 KiB.",
            ));
        }
        let count = tx.execute(
            "INSERT INTO web_import_batch (company_id,user_id,model_name,source,profile,name,state,settings,row_count)
             VALUES ($1::bigint,$2::bigint,$3,'',$4,$4,'profile',$5,0)
             ON CONFLICT (company_id,model_name,source,profile,name) DO NOTHING",
            &[&company,&env.uid(),&model,&name,&settings],
        ).await?;
        if count == 0 && tx.query(
            "SELECT 1 FROM web_import_batch WHERE company_id=$1::bigint AND user_id=$2::bigint
             AND model_name=$3 AND source='' AND profile=$4 AND settings=$5",
            &[&company,&env.uid(),&model,&name,&settings],
        ).await?.is_empty() {
            return Err(Error::validation("This profile name is in use. Choose another name for a different mapping."));
        }
        Ok(Value::Bool(true))
    }

    /// Return only the operator's own metadata. Do not return file bytes or loader messages.
    #[method]
    #[rpc(effect = read, model)]
    async fn monitor(
        this: &RecordSet<ImportBatch>,
        tx: &mut Transaction,
        model: String,
    ) -> Result<Value> {
        let env = this.as_records().env();
        let company = authorize(tx, env, &model).await?;
        let available = available_columns(tx, env, &model).await?;
        let profiles: Vec<Json> = tx.query(
            "SELECT settings FROM web_import_batch WHERE company_id=$1::bigint AND user_id=$2::bigint
             AND model_name=$3 AND source='' ORDER BY id DESC LIMIT 200",
            &[&company,&env.uid(),&model],
        ).await?.iter().map(|row| row.get::<_,Json>(0)).filter(|p| {
            p["fields"].as_array().is_some_and(|fields| fields.iter().all(|f| {
                f.is_null() || f.as_str().is_some_and(|name| available.contains(name))
            }))
        }).collect();
        let visible: HashSet<_> = profiles.iter().filter_map(|p| p["name"].as_str()).collect();
        let rows = tx
            .query(
                "SELECT b.source,b.profile,b.name,b.state,b.row_count,b.attempts,j.state
             FROM web_import_batch b LEFT JOIN erp_job j ON b.job_id=j.id
             WHERE b.company_id=$1::bigint AND b.user_id=$2::bigint AND b.model_name=$3
               AND b.source<>'' ORDER BY b.id DESC LIMIT 200",
                &[&company, &env.uid(), &model],
            )
            .await?;
        let mut files = Vec::with_capacity(rows.len());
        for row in rows {
            if !visible.contains(row.get::<_, &str>(1)) {
                continue;
            }
            let mut attempts = row.get::<_, Json>(5);
            let state = file_status(row.get(3), row.get(6), &mut attempts)?;
            files.push(json!({"source":row.get::<_,&str>(0),"profile":row.get::<_,&str>(1),
                "name":row.get::<_,&str>(2),"state":state,"count":row.get::<_,i32>(4),"attempts":attempts}));
        }
        Ok(Value::Json(Arc::new(
            json!({"profiles":profiles,"files":files}),
        )))
    }
}
