// SPDX-License-Identifier: MIT OR Apache-2.0
//! Private execution envelopes. Only the authenticated assistant transport can prepare them.
//! The originating user and company are checked on every access including after approval.
use erp_sdk::prelude::*;
use serde_json::Value as Json;

/// There are deliberately no generic ACL grants for these original method arguments.
#[model(name = "ai.operation", description = "Assistant Operation",
    company_access = direct(field = "company_id", branch = "exact", empty = "deny"),
    constraints = [("_owner_key", "UNIQUE(owner_user_id,request_key)", "An operation key identifies one request per user.")])]
pub struct AiOperation {
    #[field(
        many2one,
        comodel = "ai.session",
        required = true,
        ondelete = "cascade",
        index = true
    )]
    pub session_id: Option<RecId>,
    #[field(many2one, comodel = "res.users", required = true, ondelete = "cascade")]
    pub owner_user_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "res.company",
        required = true,
        ondelete = "restrict"
    )]
    pub company_id: Option<RecId>,
    #[field(char, required = true, size = 36, index = true)]
    pub turn_request: Option<Arc<str>>,
    #[field(char, size = 128)]
    pub result_model: Option<Arc<str>>,
    #[field(bigint)]
    pub result_id: Option<erp_sdk::BigInt>,
    #[field(char, required = true, size = 36)]
    pub request_key: Option<Arc<str>>,
    #[field(char, required = true, size = 128)]
    pub tool: Option<Arc<str>>,
    #[field(char, size = 64)]
    pub tool_alias: Option<Arc<str>>,
    #[field(integer)]
    pub alias_version: Option<i32>,
    #[field(text, required = true)]
    pub arguments: Option<Arc<str>>,
    #[field(text)]
    pub draft_version: Option<Arc<str>>,
    /// The specific document review cycle started by this RPC, distinct from a policy gate.
    #[field(bigint)]
    pub document_review_id: Option<erp_sdk::BigInt>,
    #[field(boolean, default = false)]
    pub completed: bool,
}

fn actor(tx: &Transaction) -> Result<(i64, i64)> {
    let env = tx.env();
    let company = env
        .company_id()?
        .ok_or_else(|| Error::access("Select a company first."))?;
    if !crate::ordinary_user(&env) {
        return Err(Error::access("An interactive company session is required."));
    }
    Ok((env.user_id().get(), company))
}

fn stale_control() -> Error {
    Error::access("erp.ai.ui_unavailable: This control is no longer available. Ask for a new form.")
}

/// Check the live company controls both at preview time and in the dispatch transaction.
///
/// # Errors
/// Refuses a disabled presentation or discovery route.
pub async fn require_form(tx: &mut Transaction, aliased: bool) -> Result<()> {
    let disabled =
        crate::capabilities::disabled_actions(tx, &["compose_ui", "render_canvas", "find_actions"])
            .await?;
    if disabled.contains("compose_ui")
        || disabled.contains("render_canvas")
        || (!aliased && disabled.contains("find_actions"))
    {
        return Err(stale_control());
    }
    Ok(())
}

/// Check the surface policy at publication and persist the actions offered on this turn.
///
/// # Errors
/// Refuses unknown aliases or a changed, foreign or closed submission.
pub async fn bind_actions(
    tx: &mut Transaction,
    session: i64,
    request: erp_sdk::Uuid,
    actions: &[String],
    offered: &std::collections::BTreeMap<String, crate::capabilities::UploadedTool>,
) -> Result<()> {
    let mut required = vec!["compose_ui", "render_canvas"];
    if !actions.is_empty() {
        required.push("run_action");
    }
    if actions.iter().any(|name| name.contains('.')) {
        required.push("find_actions");
        required.extend(actions.iter().map(String::as_str));
    }
    if !crate::capabilities::disabled_actions(tx, &required)
        .await?
        .is_empty()
    {
        return Err(stale_control());
    }
    if actions.is_empty() {
        return Ok(());
    }
    let (uid, company) = actor(tx)?;
    let mut offers = serde_json::Map::new();
    let mut targets = std::collections::BTreeSet::new();
    let aliases = if actions.iter().any(|name| !name.contains('.')) {
        crate::capabilities::effective(tx).await?.tools
    } else {
        Vec::new()
    };
    for name in actions {
        let binding = if name.contains('.') {
            serde_json::json!({"target":name})
        } else {
            let tool = offered
                .get(name)
                .filter(|tool| tool.model.is_none() && aliases.contains(tool))
                .ok_or_else(stale_control)?;
            serde_json::json!({"target":tool.target,"version":tool.version})
        };
        if !targets.insert(
            binding["target"]
                .as_str()
                .ok_or_else(stale_control)?
                .to_owned(),
        ) {
            return Err(Error::validation(
                "Use each assistant action once per workflow.",
            ));
        }
        offers.insert(name.clone(), binding);
    }
    let rows = tx.query("UPDATE ai_submission a SET ui_actions=$5::jsonb FROM ai_session s
        WHERE a.session_id=$1 AND a.request_id=$2::text::uuid AND a.owner_user_id=$3 AND a.ui_actions IS NULL
        AND s.id=a.session_id AND s.owner_user_id=$3 AND s.company_id=$4 AND s.state='open' RETURNING a.id",
        &[&session, &request.to_string(), &uid, &company, &Json::Object(offers)]).await?;
    rows.first().ok_or_else(stale_control)?;
    Ok(())
}

/// A server-bound action and the user's original instruction for its intent check.
pub struct Control {
    /// Public name from the initial offer.
    pub name: String,
    /// Qualified method from the server catalog.
    pub target: String,
    /// Bound published alias revision, if any.
    pub version: Option<i32>,
    /// Original user message, never assistant-authored content.
    pub question: String,
    /// Canonical arguments from the preview, only present during confirmation.
    pub arguments: Option<String>,
    /// Record snapshot from the preview.
    revision: Option<String>,
    proposal: Option<String>,
}

/// Load a form by the offered name, or lock its exact preview by opaque identifier.
///
/// # Errors
/// Refuses forged, expired, superseded or cross-session controls.
pub async fn control(
    tx: &mut Transaction,
    session: i64,
    request: erp_sdk::Uuid,
    name: Option<&str>,
    proposal: Option<&str>,
) -> Result<Control> {
    let (uid, company) = actor(tx)?;
    let rows = tx.query(
        "SELECT e.user_text, a.ui_actions, (SELECT p.value FROM jsonb_each(a.ui_proposal) p
              WHERE p.value->>'id'=$5::text AND (p.value->>'expires')::timestamptz>clock_timestamp())
         FROM ai_submission a JOIN ai_session s ON s.id=a.session_id
         JOIN ai_session_event e ON e.session_id=s.id AND e.turn_id=a.request_id AND e.kind='user_message'
         WHERE a.session_id=$1 AND a.request_id=$2::text::uuid AND a.owner_user_id=$3
           AND s.owner_user_id=$3 AND s.company_id=$4 AND s.state='open' AND a.ui_actions IS NOT NULL
         FOR UPDATE OF a",
        &[&session, &request.to_string(), &uid, &company, &proposal]).await?;
    let row = rows.first().ok_or_else(stale_control)?;
    let offers: Json = row.try_get(1).map_err(shape)?;
    let draft = row
        .try_get::<_, Option<Json>>(2)
        .map_err(shape)?
        .unwrap_or_default();
    let name = match (name, proposal) {
        (Some(value), None) => value,
        (None, Some(_)) => draft["name"].as_str().ok_or_else(stale_control)?,
        _ => return Err(stale_control()),
    };
    let offer = &offers[name];
    Ok(Control {
        name: name.to_owned(),
        target: offer["target"]
            .as_str()
            .ok_or_else(stale_control)?
            .to_owned(),
        version: serde_json::from_value(offer["version"].clone()).map_err(shape)?,
        question: row.try_get(0).map_err(shape)?,
        arguments: proposal.and_then(|_| draft["arguments"].as_str().map(str::to_owned)),
        revision: proposal.and_then(|_| draft["revision"].as_str().map(str::to_owned)),
        proposal: proposal.map(str::to_owned),
    })
}

/// Replace this action's unconfirmed preview. Sibling steps keep their own bindings.
///
/// # Errors
/// Refuses changes to an already submitted step and stale record targets.
pub async fn preview(
    tx: &mut Transaction,
    session: i64,
    request: erp_sdk::Uuid,
    action: &Control,
    arguments: &str,
) -> Result<String> {
    let (uid, company) = actor(tx)?;
    let revision = record_version(tx, &action.target, arguments, false, true).await?;
    let rows = tx.query("UPDATE ai_submission a SET ui_proposal=coalesce(a.ui_proposal,'{}'::jsonb)
        || jsonb_build_object($5::text,jsonb_build_object(
        'id',gen_random_uuid()::text,'name',$5::text,'arguments',$6::text,'revision',$7::text,
        'expires',clock_timestamp()+interval '15 minutes'))
        FROM ai_session s WHERE a.session_id=$1 AND a.request_id=$2::text::uuid AND a.owner_user_id=$3
        AND s.id=a.session_id AND s.owner_user_id=$3 AND s.company_id=$4 AND s.state='open'
        AND a.ui_actions->$5->>'target'=$8 AND NOT EXISTS(SELECT FROM ai_operation o
            WHERE o.session_id=$1 AND o.turn_request=$2 AND o.tool=$8)
        RETURNING a.ui_proposal->$5->>'id'",
        &[&session, &request.to_string(), &uid, &company, &action.name, &arguments, &revision, &action.target]).await?;
    rows.first()
        .ok_or_else(stale_control)?
        .try_get(0)
        .map_err(shape)
}

/// Bind only the server-held preview to its ordinary, idempotent operation envelope.
///
/// # Errors
/// Refuses targets modified since review, including a changed transient composer.
pub async fn confirm(
    tx: &mut Transaction,
    session: i64,
    request: erp_sdk::Uuid,
    action: &Control,
    key: &str,
) -> Result<()> {
    let arguments = action.arguments.as_deref().ok_or_else(stale_control)?;
    if record_version(tx, &action.target, arguments, false, true).await? != action.revision {
        return Err(stale_control());
    }
    let (uid, company) = actor(tx)?;
    // The operation will own the sole copy of the reviewed arguments after this commit.
    // Retain the opaque reference so double clicks can recover their original receipt.
    let consumed = tx.execute("UPDATE ai_submission a SET ui_proposal=jsonb_set(a.ui_proposal,ARRAY[$5::text],
            (a.ui_proposal->$5)-'arguments'-'revision')
        FROM ai_session s WHERE a.session_id=$1 AND a.request_id=$2::text::uuid AND a.owner_user_id=$3
          AND s.id=a.session_id AND s.owner_user_id=$3 AND s.company_id=$4 AND s.state='open'
          AND a.ui_proposal->$5->>'id'=$6 AND a.ui_proposal->$5->>'arguments'=$7
          AND (a.ui_proposal->$5->>'expires')::timestamptz>clock_timestamp()",
        &[&session,&request.to_string(),&uid,&company,&action.name,&action.proposal,&arguments]).await?;
    if consumed != 1 {
        return Err(stale_control());
    }
    prepare_configured(
        tx,
        session,
        request,
        key,
        &action.target,
        arguments,
        action
            .version
            .map(|version| (action.name.as_str(), version)),
    )
    .await?;
    tx.execute("UPDATE ai_operation SET draft_version=$4 WHERE owner_user_id=$1 AND company_id=$2 AND request_key=$3",
        &[&uid,&company,&key,&action.revision]).await?;
    Ok(())
}

// Approval may outlive a transient composer. Bind its row versions to the private request,
// and lock them inside the final RPC transaction before it queues an external message.
async fn record_version(
    tx: &mut Transaction,
    tool: &str,
    args: &str,
    lock: bool,
    all_records: bool,
) -> Result<Option<String>> {
    let model = tool
        .rsplit_once('.')
        .ok_or_else(|| Error::validation("Invalid assistant action."))?
        .0;
    let records = tx.env().records(model)?;
    if !all_records && records.spec().transient_policy.is_none() {
        return Ok(None);
    }
    let args: serde_json::Value = serde_json::from_str(args).map_err(shape)?;
    let Some(ids) = args.get("ids") else {
        return Ok(None);
    };
    let ids: Vec<i64> = serde_json::from_value(ids.clone()).map_err(shape)?;
    let records = records.browse(ids.iter().copied())?;
    records.check_access(tx, erp_sdk::Operation::Read).await?;
    if lock {
        records.lock_for_update(tx, true).await?;
    }
    let sql = format!(
        "SELECT id,xmin::text FROM {} WHERE id=ANY($1::bigint[]) ORDER BY id",
        records.spec().sql_table()
    );
    let rows = tx.query(&sql, &[&ids]).await?;
    if rows.len() != ids.len() {
        return Err(Error::validation(
            "The draft changed or expired. Open a new draft.",
        ));
    }
    let versions: Vec<(i64, String)> = rows
        .iter()
        .map(|r| Ok((r.try_get(0).map_err(shape)?, r.try_get(1).map_err(shape)?)))
        .collect::<Result<_>>()?;
    serde_json::to_string(&versions).map(Some).map_err(shape)
}

/// Bind the exact canonical payload before RPC. A retry cannot replace an earlier step.
///
/// # Errors
/// Refuses a changed binding, inaccessible session or missing migration.
pub async fn prepare(
    tx: &mut Transaction,
    session: i64,
    request: erp_sdk::Uuid,
    key: &str,
    tool: &str,
    arguments: &str,
) -> Result<()> {
    prepare_configured(tx, session, request, key, tool, arguments, None).await
}

/// Bind the operator-published version to the original mutation and its idempotency receipt.
///
/// # Errors
/// Refuses replay under another alias, version or payload.
pub async fn prepare_configured(
    tx: &mut Transaction,
    session: i64,
    request: erp_sdk::Uuid,
    key: &str,
    tool: &str,
    arguments: &str,
    alias: Option<(&str, i32)>,
) -> Result<()> {
    let (alias_key, alias_version) = alias.unzip();
    let (uid, company) = actor(tx)?;
    let version = record_version(tx, tool, arguments, false, false).await?;
    let rows = tx.query("INSERT INTO ai_operation(session_id,owner_user_id,company_id,request_key,tool,arguments,completed,turn_request,draft_version,tool_alias,alias_version)
        SELECT id,$2,$3,$4,$5,$6,false,$7,$8,$9,$10 FROM ai_session WHERE id=$1 AND owner_user_id=$2 AND company_id=$3 AND state='open'
        ON CONFLICT (owner_user_id,request_key) DO UPDATE SET request_key=EXCLUDED.request_key
        WHERE ai_operation.session_id=EXCLUDED.session_id AND ai_operation.company_id=EXCLUDED.company_id
          AND ai_operation.turn_request=EXCLUDED.turn_request AND ai_operation.tool=EXCLUDED.tool AND ai_operation.arguments=EXCLUDED.arguments AND ai_operation.draft_version IS NOT DISTINCT FROM EXCLUDED.draft_version
          AND ai_operation.tool_alias IS NOT DISTINCT FROM EXCLUDED.tool_alias AND ai_operation.alias_version IS NOT DISTINCT FROM EXCLUDED.alias_version RETURNING id",
        &[&session,&uid,&company,&key,&tool,&arguments,&request.to_string(),&version,&alias_key,&alias_version]).await?;
    if rows.is_empty() {
        return Err(Error::validation(
            "erp.ai.operation_changed: the operation or its session changed; review the original request.",
        ));
    }
    Ok(())
}

/// Marks the operation in its business transaction. An expired idempotency key cannot repeat a committed effect.
///
/// # Errors
/// Refuses a missing or completed operation.
pub async fn claim(tx: &mut Transaction, key: &str) -> Result<()> {
    let (uid, company) = actor(tx)?;
    let rows=tx.query("SELECT op.id,op.tool::text,op.arguments,op.draft_version,op.tool_alias,op.alias_version,
        EXISTS(SELECT FROM ai_submission a WHERE a.session_id=op.session_id AND a.request_id=op.turn_request::uuid
            AND a.owner_user_id=op.owner_user_id AND a.ui_actions IS NOT NULL) FROM ai_operation op
        JOIN ai_session s ON s.id=op.session_id AND s.state='open'
        WHERE op.owner_user_id=$1 AND op.company_id=$2 AND op.request_key=$3 AND NOT op.completed FOR UPDATE OF op", &[&uid,&company,&key]).await?;
    let row = rows.first().ok_or_else(|| {
        Error::validation(
            "erp.ai.operation_consumed: this operation is already complete or its session closed.",
        )
    })?;
    let alias: Option<&str> = row.try_get(4).map_err(shape)?;
    let version: Option<i32> = row.try_get(5).map_err(shape)?;
    if row.try_get::<_, bool>(6).map_err(shape)? {
        require_form(tx, alias.is_some()).await?;
    }
    if let Some(alias) = alias_binding(alias, version)? {
        let tool: &str = row.try_get(1).map_err(shape)?;
        crate::capabilities::check_action(tx, tool, Some(alias), true).await?;
        let (model, method) = tool
            .rsplit_once('.')
            .ok_or_else(|| Error::invariant("Invalid bound action."))?;
        let env = tx.env();
        let attempt = env
            .operation_identity()
            .ok_or_else(|| Error::access("This action requires an approved RPC execution."))?;
        let operation = attempt.operation().as_str();
        // The native gate consumes its exact request immediately before the attempt hook.
        // Bind this consumption to the actor, action, key and operation in this transaction.
        if tx.query("SELECT id FROM ir_approval_request WHERE requester_id=$1 AND request_key=$2
            AND target_model=$3 AND target_method=$4 AND state='executed' AND operation=$5 AND revision_id IS NOT NULL",
            &[&uid,&key,&model,&method,&operation]).await?.is_empty() {
            return Err(Error::access("This tool requires an approved ERP request."));
        }
    }
    if let Some(saved) = row.try_get::<_, Option<&str>>(3).map_err(shape)? {
        let current = record_version(
            tx,
            row.try_get(1).map_err(shape)?,
            row.try_get(2).map_err(shape)?,
            true,
            true,
        )
        .await?;
        if current.as_deref() != Some(saved) {
            return Err(Error::validation(
                "The draft was modified after submission. Review it and submit a new request.",
            ));
        }
    }
    let id: i64 = row.try_get(0).map_err(shape)?;
    tx.execute("UPDATE ai_operation SET completed=true WHERE id=$1", &[&id])
        .await?;
    Ok(())
}

fn alias_binding<T>(key: Option<T>, version: Option<i32>) -> Result<Option<(T, i32)>> {
    match (key, version) {
        (Some(k), Some(v)) if v > 0 => Ok(Some((k, v))),
        (None, None) => Ok(None),
        _ => Err(Error::invariant("Invalid Assistant tool version binding.")),
    }
}

/// The current receipt of an approved workflow or the original arguments awaiting execution.
pub enum Resume {
    /// Completed, denied or expired, with currently readable record references only.
    Receipt(serde_json::Value),
    /// A pending or eligible operation must go through the full native policy gate again.
    Dispatch {
        key: String,
        name: String,
        args: String,
        alias: Option<(String, i32)>,
    },
}

/// Recover an enrolled RPC only by its approval receipt and authenticated owner.
///
/// # Errors
/// Conceals unknown or inaccessible operations.
pub async fn pending(tx: &mut Transaction, approval: i64) -> Result<Resume> {
    let (uid, company) = actor(tx)?;
    let rows = tx.query("SELECT op.request_key::text,op.tool::text,op.arguments,op.session_id,op.turn_request::text,op.tool_alias,op.alias_version FROM ai_operation op
        JOIN ai_session s ON s.id=op.session_id AND s.state='open'
        JOIN ir_approval_request r ON r.requester_id=op.owner_user_id AND r.request_key=op.request_key
        WHERE r.id=$1 AND op.owner_user_id=$2 AND op.company_id=$3",
        &[&approval,&uid,&company]).await?;
    let row = rows
        .first()
        .ok_or_else(|| Error::access("The original approval operation is unavailable."))?;
    let session = row.try_get(3).map_err(shape)?;
    let turn = erp_sdk::Uuid::parse(row.try_get(4).map_err(shape)?)?;
    let key: &str = row.try_get(0).map_err(shape)?;
    let receipt = visible_receipts(tx, session, turn, Some(key))
        .await?
        .into_iter()
        .next()
        .ok_or_else(|| Error::access("The original approval operation is unavailable."))?;
    if receipt["status"] != "awaiting_approval" {
        return Ok(Resume::Receipt(receipt));
    }
    Ok(Resume::Dispatch {
        key: key.to_owned(),
        name: row.try_get(1).map_err(shape)?,
        args: row.try_get(2).map_err(shape)?,
        alias: alias_binding(
            row.try_get(5).map_err(shape)?,
            row.try_get(6).map_err(shape)?,
        )?,
    })
}

fn shape(error: impl std::error::Error + Send + Sync + 'static) -> Error {
    Error::db("Invalid assistant operation receipt.").with_source(error)
}

/// Record a native action's destination in the transaction that created it.
/// Only model and record ID are retained, never rendered text or report values.
///
/// # Errors
/// Returns an error if a prepared operation or response is malformed.
pub async fn record_result(tx: &mut Transaction, key: &str, body: &[u8]) -> Result<()> {
    let (uid, company) = actor(tx)?;
    // A document may be submitted for review by an otherwise successful native RPC.
    // Record the exact cycle before the transaction releases its source lock.
    tx.execute(
        "UPDATE ai_operation o SET document_review_id=r.id FROM ir_approval_request r
        WHERE o.owner_user_id=$1 AND o.company_id=$2 AND o.request_key=$3 AND o.completed
          AND r.requester_id=$1 AND r.document_company_id=$2 AND r.document_policy_id IS NOT NULL
          AND r.state IN ('pending','approved') AND r.target_model=regexp_replace(o.tool,'[.][^.]+$','')
          AND r.document_id IS NOT NULL AND r.document_id=(o.arguments::jsonb->'ids'->>0)::bigint
          AND o.tool=r.target_model||'.'||r.target_method AND o.arguments::jsonb->'ids'=jsonb_build_array(r.document_id)",
        &[&uid, &company, &key],
    )
    .await?;
    if body.len() > 16384 {
        return Ok(());
    }
    let value: serde_json::Value = serde_json::from_slice(body).map_err(shape)?;
    if let Some((model, id)) = destination(&value) {
        if id <= 0 || model.len() > 128 || tx.registry().model(model).is_none() {
            return Err(Error::invariant("Invalid assistant result record."));
        }
        tx.execute("UPDATE ai_operation SET result_model=$4,result_id=$5 WHERE owner_user_id=$1 AND company_id=$2 AND request_key=$3 AND completed",
            &[&uid,&company,&key,&model,&id]).await?;
    }
    Ok(())
}

/// Return the record intended for navigation by a native action.
#[must_use]
pub fn destination(value: &serde_json::Value) -> Option<(&str, i64)> {
    let target = match value["type"].as_str()? {
        "ir.actions.act_window" => value,
        "ir.actions.client" if value["tag"] == "display_notification" => {
            value.get("source_record")?
        }
        _ => return None,
    };
    Some((target["res_model"].as_str()?, target["res_id"].as_i64()?))
}

async fn readable(tx: &mut Transaction, model: &str, ids: &[i64]) -> Result<bool> {
    if tx.registry().model(model).is_none() {
        return Ok(false);
    }
    let records = tx.env().records(model)?.browse(ids.iter().copied())?;
    if !records.has_access(tx, erp_sdk::Operation::Read).await? {
        return Ok(false);
    }
    Ok(ids.is_empty() || records.exists(tx).await?.ids().len() == ids.len())
}

/// Get the status of each saved mutation using the reader's current rights. Returning a
/// native reference requires read access to the referenced record at the time of retrieval.
///
/// # Errors
/// Refuses foreign sessions, changed companies and malformed private receipts.
pub async fn receipts(
    tx: &mut Transaction,
    session: i64,
    request: erp_sdk::Uuid,
) -> Result<Vec<serde_json::Value>> {
    visible_receipts(tx, session, request, None).await
}

/// Recover just this control's operation on a duplicate confirmation.
///
/// # Errors
/// Refuses malformed or inaccessible operation data.
pub async fn receipt(
    tx: &mut Transaction,
    session: i64,
    request: erp_sdk::Uuid,
    key: &str,
) -> Result<Option<Json>> {
    Ok(visible_receipts(tx, session, request, Some(key))
        .await?
        .pop())
}

/// Read the authoritative disposition of a successful RPC under the current principal.
///
/// # Errors
/// Refuses closed sessions and concealed or missing receipts.
pub async fn executed(tx: &mut Transaction, key: &str) -> Result<Json> {
    let (uid, company) = actor(tx)?;
    let rows = tx
        .query(
            "SELECT o.session_id,o.turn_request::text FROM ai_operation o
        JOIN ai_session s ON s.id=o.session_id AND s.state='open'
        WHERE o.owner_user_id=$1 AND o.company_id=$2 AND o.request_key=$3 AND o.completed",
            &[&uid, &company, &key],
        )
        .await?;
    let row = rows.first().ok_or_else(stale_control)?;
    let session = row.try_get(0).map_err(shape)?;
    let request = erp_sdk::Uuid::parse(row.try_get(1).map_err(shape)?)?;
    receipt(tx, session, request, key)
        .await?
        .ok_or_else(stale_control)
}

async fn visible_receipts(
    tx: &mut Transaction,
    session: i64,
    request: erp_sdk::Uuid,
    key: Option<&str>,
) -> Result<Vec<serde_json::Value>> {
    let (uid, company) = actor(tx)?;
    let rows=tx.query("SELECT o.tool::text,o.arguments,o.completed,r.id,o.result_model::text,o.result_id::bigint,
        CASE WHEN r.state IN ('pending','approved') AND (r.expires_at<=clock_timestamp() OR r.revision_archived_at IS DISTINCT FROM p.last_archived_at)
            THEN 'expired' ELSE r.state::text END, o.document_review_id::bigint,d.state::text
        FROM ai_operation o JOIN ai_session s ON s.id=o.session_id AND s.owner_user_id=o.owner_user_id AND s.company_id=o.company_id
        LEFT JOIN ir_approval_request r ON r.requester_id=o.owner_user_id AND r.request_key=o.request_key
        LEFT JOIN ir_approval_policy p ON p.id=r.revision_id
        LEFT JOIN ir_approval_request d ON d.id=o.document_review_id AND d.requester_id=o.owner_user_id
            AND d.document_company_id=o.company_id AND d.document_policy_id IS NOT NULL
        WHERE o.owner_user_id=$1 AND o.company_id=$2 AND o.session_id=$3 AND o.turn_request=$4 AND ($5::text IS NULL OR o.request_key=$5) ORDER BY o.id",
        &[&uid,&company,&session,&request.to_string(),&key]).await?;
    let mut receipts = Vec::new();
    for row in rows {
        let tool: String = row.try_get(0).map_err(shape)?;
        let model = tool
            .rsplit_once('.')
            .ok_or_else(|| Error::invariant("Invalid operation name."))?
            .0;
        let args: serde_json::Value =
            serde_json::from_str(row.try_get::<_, &str>(1).map_err(shape)?).map_err(shape)?;
        let ids: Vec<i64> = args
            .get("ids")
            .map(|ids| serde_json::from_value(ids.clone()))
            .transpose()
            .map_err(shape)?
            .unwrap_or_default();
        let source_visible = readable(tx, model, &ids).await?;
        let done: bool = row.try_get(2).map_err(shape)?;
        let mut approval: Option<i64> = row.try_get(3).map_err(shape)?;
        let state: Option<&str> = row.try_get(6).map_err(shape)?;
        let document: Option<i64> = row.try_get(7).map_err(shape)?;
        let status = if let Some(id) = document {
            approval = None;
            if source_visible && readable(tx, "approval.request.view", &[id]).await? {
                approval = Some(id);
                document_status(row.try_get(8).map_err(shape)?)
            } else {
                "unavailable"
            }
        } else if done && source_visible && tool == "purchase.order.button_confirm"
            && tx.env().records(model)?.browse(ids.iter().copied())?.read(tx, &["state"]).await?
               .iter().any(|record| matches!(record.get("state"), Some(Value::Str(value)) if value.as_ref() == "to approve")) {
            approval = None;
            "document_pending"
        } else if done {
            "completed"
        } else {
            match state {
                Some("pending" | "approved") => "awaiting_approval",
                Some("denied") => "denied",
                Some("expired") => "expired",
                Some(_) => "closed",
                None => "incomplete",
            }
        };
        if !source_visible && !readable(tx, model, &[]).await? {
            continue;
        }
        let status = match (source_visible, status) {
            (false, "awaiting_approval" | "incomplete") => "unavailable",
            _ => status,
        };
        let mut item = serde_json::json!({"name":tool,"model":model,"ids":if source_visible { ids } else { Vec::new() },"status":status});
        if source_visible && let Some(id) = approval {
            item["approval_request_id"] = serde_json::json!(id);
        }
        if let (Some(target), Some(id)) = (
            row.try_get::<_, Option<&str>>(4).map_err(shape)?,
            row.try_get::<_, Option<i64>>(5).map_err(shape)?,
        ) && readable(tx, target, &[id]).await?
        {
            item["result"] = serde_json::json!({"res_model":target,"res_id":id});
        }
        receipts.push(item);
    }
    Ok(receipts)
}

fn document_status(state: Option<&str>) -> &'static str {
    match state {
        Some("pending") => "document_pending",
        Some("approved") => "document_approved",
        Some("denied") => "document_denied",
        Some("cancelled") => "document_cancelled",
        Some("executed") => "completed",
        _ => "unavailable",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_accepted_rpc_does_not_complete_a_document_awaiting_review() {
        assert_eq!(document_status(Some("pending")), "document_pending");
        assert_eq!(document_status(Some("approved")), "document_approved");
        assert_eq!(document_status(Some("denied")), "document_denied");
        assert_eq!(document_status(Some("cancelled")), "document_cancelled");
        assert_eq!(document_status(Some("executed")), "completed");
        assert_eq!(document_status(None), "unavailable");
    }
}
