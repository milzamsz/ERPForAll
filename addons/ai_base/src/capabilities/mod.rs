// SPDX-License-Identifier: MIT OR Apache-2.0
//! Effective Assistant configuration and administrator-managed declarative tools and skills.
mod admin;
mod catalog_records;
mod definition;
mod models;
mod workflows;

use definition::{Definition, MAX_ENTRIES, native_model};
use erp_addon_base::ir_approval_policy::{self, ApprovalCall, PolicyOutcome};
use erp_sdk::{
    access::Operation,
    ai::{
        ToolSpec,
        skills::{AssistantSkill, SKILL_SLOT},
    },
    extensions,
    prelude::*,
    rpc::Effect,
};
use serde_json::{Value as Json, json};
use std::collections::{BTreeMap, BTreeSet};

const BUILTINS: &[(&str, &str)] = &[
    (
        "describe_model",
        "Inspect readable models, fields and relations.",
    ),
    ("read_relation", "Read visible related records."),
    ("find_models", "Find installed readable ERP models."),
    ("search_records", "Search records in the active company."),
    ("aggregate_records", "Group and total readable records."),
    (
        "compose_ui",
        "Compose an interactive dashboard or workflow.",
    ),
    ("render_canvas", "Render a report or chart."),
    (
        "suggest_screen_action",
        "Suggest an available screen control for the user to activate.",
    ),
    (
        "repeat_previous_read",
        "Refresh the previous authorized query.",
    ),
    ("find_actions", "Discover registered ERP operations."),
    ("run_action", "Run a discovered ERP operation."),
];
fn builtin_tools() -> Vec<&'static str> {
    BUILTINS.iter().map(|(k, _)| *k).collect()
}
fn shape(e: impl std::fmt::Display) -> Error {
    Error::invariant(e.to_string())
}
fn company(tx: &Transaction) -> Result<i64> {
    let env = tx.env();
    if !crate::ordinary_user(&env) {
        return Err(Error::access("An interactive Assistant user is required."));
    }
    env.company_id()?
        .ok_or_else(|| Error::access("Select a company."))
}
fn uploaded_error() -> Error {
    Error::validation("The target is not an installed Assistant operation.")
}
fn target_write(tx: &Transaction, d: &Definition) -> Result<bool> {
    let env = tx.env();
    if let Some(m) = &d.model {
        env.records(m)
            .map_err(|_| Error::validation("The declared model is not installed."))?;
        return Ok(false);
    }
    let (model, method) = d.target.rsplit_once('.').ok_or_else(uploaded_error)?;
    let id = env.records(model).map_err(|_| uploaded_error())?.model_id();
    let offer = tx
        .exposure()
        .assistant_offered(id, method)
        .map_err(|_| uploaded_error())?;
    match offer.effect() {
        Effect::Read => Ok(false),
        Effect::Write => Ok(true),
        _ => Err(uploaded_error()),
    }
}
/// Require an active approval revision with human approvers. The business dispatcher must
/// recheck the resolved call against its actual target records inside the execution transaction.
///
/// # Errors
/// Refuses allow, deny and missing policies.
pub async fn require_approval(tx: &mut Transaction, qualified: &str) -> Result<()> {
    if approval_applies(tx, qualified).await? {
        Ok(())
    } else {
        Err(Error::validation(
            "A matching ERP approval policy is required for this write tool.",
        ))
    }
}

async fn approval_applies(tx: &mut Transaction, qualified: &str) -> Result<bool> {
    let env = tx.env();
    let (model, method) = qualified.rsplit_once('.').ok_or_else(uploaded_error)?;
    let call = ApprovalCall::model_level(model, method)?;
    match ir_approval_policy::resolve(&env, tx, &call).await {
        Ok(outcome) => Ok(matches!(outcome, PolicyOutcome::Approve { .. })),
        Err(error)
            if matches!(
                error.kind(),
                erp_sdk::ErrorKind::Access | erp_sdk::ErrorKind::Validation
            ) =>
        {
            Ok(false)
        }
        Err(error) => Err(error),
    }
}

/// Qualified native actions disabled in the active company, for one catalog page.
///
/// # Errors
/// Refuses an unauthenticated company and propagates configuration read failures.
pub async fn disabled_actions(tx: &mut Transaction, names: &[&str]) -> Result<BTreeSet<String>> {
    if names.is_empty() {
        return Ok(BTreeSet::new());
    }
    let cid = company(tx)?;
    tx.query(
        "SELECT c.key FROM ai_capability c LEFT JOIN ai_capability_company o
           ON o.capability_id=c.id AND o.company_id=$1
          WHERE c.kind='tool' AND c.key=ANY($2::text[]) AND NOT COALESCE(o.enabled,c.default_enabled)",
        &[&cid,&names],
    ).await?.into_iter().map(|r| r.try_get(0).map_err(shape)).collect()
}

/// Revalidate operator policy inside the authenticated native RPC transaction. Configuration
/// writers take the matching exclusive lock for mutations. Reads validate the same metadata and
/// authorization against the native read transaction's repeatable-read snapshot.
///
/// # Errors
/// Refuses disabled actions, stale aliases, changed effects and unapproved mutation policies.
pub async fn check_action(
    tx: &mut Transaction,
    target: &str,
    alias: Option<(&str, i32)>,
    write: bool,
) -> Result<()> {
    let cid = company(tx)?;
    if write {
        tx.query(
            "SELECT pg_advisory_xact_lock_shared(hashtext('ai_base.capability.policy')::bigint)",
            &[],
        )
        .await?;
    }
    let unavailable = || Error::access("This Assistant action is unavailable in this company.");
    let mut keys = vec!["run_action", target];
    if let Some((key, _)) = alias {
        keys.push(key);
    }
    let rows = tx.query(
        "SELECT c.key,c.version,CASE WHEN c.source='builtin' THEN NULL ELSE c.definition END,COALESCE(o.enabled,c.default_enabled)
           FROM ai_capability c LEFT JOIN ai_capability_company o ON o.capability_id=c.id AND o.company_id=$1
          WHERE c.kind='tool' AND c.key=ANY($2::text[])",
        &[&cid,&keys],
    ).await?;
    let mut bound = false;
    for row in rows {
        if !row.try_get::<_, bool>(3).map_err(shape)? {
            return Err(unavailable());
        }
        let key: &str = row.try_get(0).map_err(shape)?;
        if let Some((alias_key, version)) = alias
            && key == alias_key
        {
            let raw: Option<Json> = row.try_get(2).map_err(shape)?;
            let definition: Definition =
                serde_json::from_value(raw.ok_or_else(unavailable)?).map_err(shape)?;
            if definition.target != target
                || definition.model.is_some()
                || definition.key != alias_key
                || row.try_get::<_, i32>(1).map_err(shape)? != version
                || target_write(tx, &definition)? != write
            {
                return Err(unavailable());
            }
            bound = true;
        }
    }
    if alias.is_some() && !bound {
        return Err(unavailable());
    }
    if alias.is_some() && write {
        require_approval(tx, target).await?;
    }
    Ok(())
}

fn native_skills(tx: &Transaction) -> Result<Vec<&'static AssistantSkill>> {
    let installed: BTreeSet<_> = tx.registry().addons().iter().map(|m| m.name).collect();
    Ok(extensions::items::<AssistantSkill>(SKILL_SLOT)?
        .into_iter()
        .filter(|(a, _)| installed.contains(a))
        .map(|(_, s)| s)
        .collect())
}
fn builtin_catalog(tx: &Transaction, kind: &str) -> Result<BTreeMap<String, Json>> {
    let mut rows = BTreeMap::new();
    let item = |key: &str, description: &str, target: &str, effect: &str| json!({"key":key,"name":key,"description":description,"target":target,"effect":effect,"source":"builtin","version":1,"draft_version":0,"default_enabled":true,"override_mode":"inherit","enabled":true,"state":"active"});
    match kind {
        "tool" => {
            for (k, desc) in BUILTINS {
                rows.insert(k.to_string(), item(k, desc, k, "tool"));
            }
            for a in tx.exposure().assistant_offers() {
                let k = format!("{}.{}", a.model(), a.method());
                rows.insert(
                    k.clone(),
                    item(&k, "Registered ERP operation", &k, a.effect().as_str()),
                );
            }
        }
        "skill" => {
            for s in native_skills(tx)? {
                let mut row = item(s.name, s.instruction, "", "guidance");
                row["read_models"] = json!(s.read_models);
                row["tools"] = json!(s.tools);
                row["phrases"] = json!(s.phrases);
                rows.insert(s.name.to_string(), row);
            }
        }
        _ => return Err(Error::validation("Expected tool or skill.")),
    }
    Ok(rows)
}

/// One active uploaded binding. The dispatcher must pin model and action server-side.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UploadedTool {
    /// Alias shown to the model.
    pub key: String,
    /// Administrator-supplied purpose text.
    pub description: String,
    /// Registered tool or qualified ERP method.
    pub target: String,
    /// Exact model for builtin search, schema, aggregate and relation bindings.
    pub model: Option<String>,
    /// Current published version.
    pub version: i32,
    /// True for every mutating target, derived from trusted RPC metadata.
    pub requires_approval: bool,
}
/// Snapshot for one authenticated user and company. Refresh before each dispatch.
#[derive(Default)]
pub struct Effective {
    disabled: BTreeSet<(String, String)>,
    /// Uploaded aliases whose target is enabled and whose model is accessible.
    pub tools: Vec<UploadedTool>,
    skills: Vec<Definition>,
}

impl Effective {
    /// Whether a builtin, active upload, or qualified ERP action is allowed by operator policy.
    pub fn enabled(&self, kind: &str, key: &str) -> bool {
        !self.disabled.contains(&(kind.to_owned(), key.to_owned()))
    }
    /// Returns administrator-authored Markdown as data, never a privileged system instruction.
    ///
    /// # Errors
    /// Propagates authorization failures from the owning transaction.
    pub async fn skill_hints(
        &self,
        tx: &mut Transaction,
        question: &str,
        offered: &[ToolSpec],
    ) -> Result<Vec<String>> {
        let env = tx.env();
        company(tx)?;
        let terms = normalize(question);
        let available: BTreeSet<_> = offered.iter().map(|t| t.name().as_str()).collect();
        let mut candidates = Vec::new();
        for s in &self.skills {
            if !s.tools.iter().all(|k| available.contains(k.as_str())) {
                continue;
            }
            let score = s
                .phrases
                .iter()
                .map(|p| normalize(p))
                .filter(|w| !w.is_empty() && terms.windows(w.len()).any(|a| a == w))
                .map(|w| w.len())
                .sum::<usize>();
            if score > 0 {
                candidates.push((std::cmp::Reverse(score), &s.key, s));
            }
        }
        candidates.sort_by(|a, b| (&a.0, a.1).cmp(&(&b.0, b.1)));
        let mut out = vec![];
        let mut bytes = 0;
        let mut model_access = BTreeMap::new();
        for (_, _, s) in candidates {
            if bytes + s.instruction.len() > 8192 {
                continue;
            }
            let mut readable = true;
            for m in &s.read_models {
                let allowed = if let Some(allowed) = model_access.get(m.as_str()) {
                    *allowed
                } else {
                    if model_access.len() >= crate::skills::MAX_PERMISSION_CHECKS {
                        return Ok(out);
                    }
                    let allowed = match env.records(m) {
                        Ok(rec) => rec.has_access(tx, Operation::Read).await?,
                        Err(_) => false,
                    };
                    model_access.insert(m.as_str(), allowed);
                    allowed
                };
                if !allowed {
                    readable = false;
                    break;
                }
            }
            if readable {
                bytes += s.instruction.len();
                out.push(s.instruction.clone());
            }
            if out.len() == 3 {
                break;
            }
        }
        Ok(out)
    }
}
fn normalize(text: &str) -> Vec<String> {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|s| !s.is_empty())
        .map(str::to_lowercase)
        .collect()
}

const POLICY_SELECT: &str = "SELECT c.kind,c.key,c.version,CASE WHEN c.source='builtin' THEN NULL ELSE c.definition END,COALESCE(o.enabled,c.default_enabled) FROM ai_capability c LEFT JOIN ai_capability_company o ON o.capability_id=c.id AND o.company_id=$1 WHERE c.definition IS NOT NULL OR NOT COALESCE(o.enabled,c.default_enabled) ORDER BY c.kind,c.key";

/// Read configuration in the active company; ordinary users receive metadata only for eligible uploads.
///
/// # Errors
/// Refuses non-interactive users and malformed stored definitions.
pub async fn effective(tx: &mut Transaction) -> Result<Effective> {
    let cid = company(tx)?;
    let rows = tx.query(POLICY_SELECT, &[&cid]).await?;
    let mut catalog = Effective::default();
    let mut defs = Vec::new();
    for r in rows {
        let kind: String = r.try_get(0).map_err(shape)?;
        let key: String = r.try_get(1).map_err(shape)?;
        let version = r.try_get(2).map_err(shape)?;
        let def: Option<Json> = r.try_get(3).map_err(shape)?;
        if !r.try_get::<_, bool>(4).map_err(shape)? {
            catalog.disabled.insert((kind, key));
            continue;
        }
        if let Some(raw) = def {
            let d: Definition = serde_json::from_value(raw).map_err(shape)?;
            defs.push((kind, version, d));
        }
    }
    let mut model_access = BTreeMap::new();
    let mut approvals = BTreeMap::new();
    for (kind, version, d) in defs {
        if kind == "skill" {
            catalog.skills.push(d);
            continue;
        }
        if !catalog.enabled("tool", &d.target) {
            continue;
        }
        let Some(model) = native_model(&d) else {
            continue;
        };
        let Ok(recs) = tx.env().records(model) else {
            continue;
        };
        let Ok(requires_approval) = target_write(tx, &d) else {
            continue;
        };
        let access_key = (recs.model_id(), requires_approval);
        let allowed = if let Some(allowed) = model_access.get(&access_key) {
            *allowed
        } else {
            let operation = if requires_approval {
                Operation::Write
            } else {
                Operation::Read
            };
            let allowed = recs.has_access(tx, operation).await?;
            model_access.insert(access_key, allowed);
            allowed
        };
        if !allowed {
            continue;
        }
        if requires_approval {
            let guarded = match approvals.entry(d.target.clone()) {
                std::collections::btree_map::Entry::Occupied(entry) => *entry.get(),
                std::collections::btree_map::Entry::Vacant(entry) => {
                    *entry.insert(approval_applies(tx, &d.target).await?)
                }
            };
            if !guarded {
                continue;
            }
        }
        catalog.tools.push(UploadedTool {
            key: d.key,
            description: d.description,
            target: d.target,
            model: d.model,
            version,
            requires_approval,
        });
    }
    Ok(catalog)
}
