// SPDX-License-Identifier: MIT OR Apache-2.0
//! Business documents use the native approval receipt, stage signatures and inbox. Source
//! adapters validate their own transition before applying it in the review transaction.
use erp_sdk::{
    Operation, PrincipalKind, SUPERUSER_ID, ValueMap,
    prelude::*,
    serde_json::{Value as Json, json},
};

/// The reverse link uses the model discriminator and the receipt's viewer rule.
/// Source search filters therefore see only a caller's own approval scope.
#[model(
    name = "approval.document.mixin",
    description = "Document Approval History",
    kind = "abstract",
    addon = "approvals"
)]
pub struct DocumentMixin {
    #[field(
        one2many,
        comodel = "approval.request.view",
        inverse_name = "document_id",
        readonly,
        copy = false,
        groups = "base.group_user"
    )]
    pub approval_request_ids: Vec<RecId>,
}

pub struct Stage {
    name: String,
    reviewer: Reviewer,
}
enum Reviewer {
    User(i64),
    Group(String),
    Unassigned,
}
impl Stage {
    pub fn user(name: &str, id: i64) -> Self {
        Self {
            name: name.into(),
            reviewer: Reviewer::User(id),
        }
    }
    pub fn group(name: &str, xmlid: &str) -> Self {
        Self {
            name: name.into(),
            reviewer: Reviewer::Group(xmlid.into()),
        }
    }
    pub fn unassigned(name: &str) -> Self {
        Self {
            name: name.into(),
            reviewer: Reviewer::Unassigned,
        }
    }
}
fn db(e: impl std::fmt::Display) -> Error {
    Error::db(format!("Document approval: {e}"))
}
/// A source opts in with a private callback. The receipt never supplies a public method
/// name, and callers cannot use the inbox to invoke operations on arbitrary records.
fn source_model(tx: &Transaction, source: &Records) -> Result<&'static str> {
    use erp_sdk::rpc::Exposure;
    match tx.exposure().get(source.model_id(), "_approval_apply") {
        Some(Exposure::Internal | Exposure::Hidden { .. }) => Ok(source.model_name()),
        _ => Err(Error::validation(
            "This document does not implement a private approval workflow.",
        )),
    }
}
async fn stages_json(tx: &mut Transaction, stages: &[Stage]) -> Result<Vec<Json>> {
    if !(1..=16).contains(&stages.len()) {
        return Err(Error::validation(
            "Choose between one and sixteen approval stages.",
        ));
    }
    let mut list = Vec::new();
    for stage in stages {
        if stage.name.trim().is_empty() {
            return Err(Error::validation("Name each review stage."));
        }
        let mut info = json!({"name":stage.name});
        match &stage.reviewer {
            Reviewer::User(id) if *id > 0 => info["user"] = json!(id),
            Reviewer::User(_) => return Err(Error::validation("Choose a valid reviewer.")),
            Reviewer::Group(xid) => {
                let (module, name) = xid
                    .split_once('.')
                    .ok_or_else(|| Error::validation("Use an external id for the review group."))?;
                let row=tx.query("SELECT res_id FROM ir_model_data WHERE model='res.groups' AND module=$1 AND name=$2",&[&module,&name]).await?;
                info["group"] = json!(
                    row.first()
                        .ok_or_else(|| Error::validation(format!("Missing approval group {xid}.")))?
                        .try_get::<_, i64>(0)
                        .map_err(db)?
                );
            }
            Reviewer::Unassigned => {}
        }
        list.push(info);
    }
    Ok(list)
}
async fn user_identity(tx: &mut Transaction, id: i64) -> Result<Option<i64>> {
    if id <= 0 {
        return Ok(None);
    }
    let rows = tx
        .query("SELECT id FROM res_users WHERE id=$1", &[&id])
        .await?;
    if rows.is_empty() && id != 1 {
        return Err(Error::validation("The approval requester is unavailable."));
    }
    Ok(rows.first().map(|_| id))
}

/// Publish the source's current submitted cycle; callers authorize the submission on the source.
pub async fn submit(
    tx: &mut Transaction,
    source: &Records,
    company: i64,
    requester: i64,
    title: &str,
    stages: &[Stage],
) -> Result<i64> {
    let submitter =
        (source.env().principal().kind() != PrincipalKind::System).then(|| source.env().uid());
    publish(
        tx,
        source,
        company,
        Origin {
            requester,
            submitter,
        },
        title,
        stages,
        &[],
    )
    .await
}
/// Reconstruct a pending cycle and any historical signatures with known reviewers. Migration
/// code may use this entry only after selecting an actual submitted source document.
pub async fn restore(
    tx: &mut Transaction,
    source: &Records,
    company: i64,
    requester: i64,
    title: &str,
    stages: &[Stage],
    completed: &[(i64, i64)],
) -> Result<i64> {
    publish(
        tx,
        source,
        company,
        Origin {
            requester,
            submitter: None,
        },
        title,
        stages,
        completed,
    )
    .await
}

struct Origin {
    requester: i64,
    submitter: Option<i64>,
}

async fn publish(
    tx: &mut Transaction,
    source: &Records,
    company: i64,
    origin: Origin,
    title: &str,
    stages: &[Stage],
    completed: &[(i64, i64)],
) -> Result<i64> {
    let model = source_model(tx, source)?;
    let id = source.ensure_one()?.int()?;
    if company <= 0 || title.trim().is_empty() || completed.len() >= stages.len() {
        return Err(Error::validation("Invalid document approval metadata."));
    }
    source.check_access(tx, Operation::Read).await?;
    if source.related(tx, "company_id").await?.int()? != company {
        return Err(Error::validation(
            "The approval company must match the source document.",
        ));
    }
    let title = title.trim();
    tx.savepoint(async |tx| {
        source.lock_for_update(tx, true).await?;
        let pending = tx.query(
            "SELECT id FROM ir_approval_request
              WHERE target_model=$1 AND document_id=$2 AND state='pending' FOR UPDATE",
            &[&model, &id],
        ).await?;
        if let Some(row) = pending.first() {
            return row.try_get(0).map_err(db);
        }
        let owner = user_identity(tx, origin.requester).await?;
        let steps = Json::Array(stages_json(tx, stages).await?);
        let position = i32::try_from(completed.len() + 1).map_err(db)?;
        let inserted = tx.query(
            "WITH seed AS (SELECT gen_random_uuid()::text AS token)
             INSERT INTO ir_approval_request(
                requester_id,document_owner_id,document_id,document_company_id,document_title,
                document_stages,payload,target_model,target_method,companies,excluded,current_step,state,document_submitter_id)
             SELECT $1,$1,$2,$3,$4,$5,encode(sha256(convert_to(token,'UTF8')),'hex'),
                $6,'_approval_apply',jsonb_build_array($3::bigint),'[]',$7,'pending',$8
               FROM seed RETURNING id",
            &[&owner, &id, &company, &title, &steps, &model, &position, &origin.submitter],
        ).await?;
        let request: i64 = inserted[0].try_get(0).map_err(db)?;
        let mut signers = std::collections::BTreeSet::new();
        for (index, &(stage, signer)) in completed.iter().enumerate() {
            if stage != index as i64 + 1 || signer <= 0 || !signers.insert(signer) {
                return Err(Error::validation("Each historical stage must identify its own reviewer."));
            }
            tx.execute(
                "INSERT INTO ir_approval_decision(request_id,position,reviewer_id,approved,decided_at)
                 VALUES($1,$2,$3,true,NULL)",
                &[&request, &i32::try_from(stage).map_err(db)?, &signer],
            ).await?;
        }
        invalidate(tx).await?;
        Ok(request)
    }).await
}
/// Called by trusted employee relationship maintenance. Signed stages and the original
/// submitter stay intact, while the current owner and unsigned reviewers follow the source.
pub async fn refresh(
    tx: &mut Transaction,
    source: &Records,
    owner: Option<i64>,
    stages: &[Stage],
) -> Result<()> {
    let model = source_model(tx, source)?;
    let id = source.int()?;
    let rows=tx.query("SELECT id,current_step,document_stages FROM ir_approval_request WHERE target_model=$1 AND document_id=$2 AND state='pending' FOR UPDATE",&[&model,&id]).await?;
    if let Some(row) = rows.first() {
        let req: i64 = row.try_get(0).map_err(db)?;
        let pos: i32 = row.try_get(1).map_err(db)?;
        let old: Json = row.try_get(2).map_err(db)?;
        let mut next = stages_json(tx, stages).await?;
        let old = old
            .as_array()
            .ok_or_else(|| Error::invariant("Invalid recorded approval route."))?;
        if old.len() != next.len() {
            return Err(Error::validation(
                "The number of stages of a submitted approval is fixed.",
            ));
        }
        let signed = usize::try_from(pos - 1).map_err(db)?;
        if signed >= next.len() {
            return Err(Error::invariant("Invalid current approval stage."));
        }
        next[..signed].clone_from_slice(&old[..signed]);
        let owner = user_identity(tx, owner.unwrap_or_default()).await?;
        tx.execute(
            "UPDATE ir_approval_request SET document_stages=$2,document_owner_id=$3 WHERE id=$1",
            &[&req, &Json::Array(next), &owner],
        )
        .await?;
        invalidate(tx).await?;
    }
    Ok(())
}
pub(crate) async fn invalidate(tx: &mut Transaction) -> Result<()> {
    for model in [
        "approval.request.view",
        "approval.request.scope",
        "approval.request.stage",
    ] {
        tx.invalidate_model(model, None).await?;
    }
    Ok(())
}
async fn latest(tx: &mut Transaction, source: &Records) -> Result<i64> {
    let id = source.int()?;
    let model = source_model(tx, source)?;
    let rows=tx.query("SELECT id FROM ir_approval_request WHERE target_model=$1 AND document_id=$2 ORDER BY id DESC LIMIT 1",&[&model,&id]).await?;
    rows.first()
        .ok_or_else(|| Error::user("This document has no approval request."))?
        .try_get(0)
        .map_err(db)
}
/// Resolve navigation on a source form under its reader's actual receipt access. Only the
/// most recent submission for each source is linked, including after a return and resubmit.
pub async fn visible_sources(
    tx: &mut Transaction,
    sources: &Records,
) -> Result<std::collections::BTreeSet<i64>> {
    matching_sources(tx, sources, Domain::TRUE).await
}

/// The same current-stage eligibility predicate as the native To Review queue.
pub async fn reviewable_sources(
    tx: &mut Transaction,
    sources: &Records,
) -> Result<std::collections::BTreeSet<i64>> {
    matching_sources(tx, sources, Domain::field("to_review")?.eq(true)).await
}

async fn matching_sources(
    tx: &mut Transaction,
    sources: &Records,
    filter: Domain,
) -> Result<std::collections::BTreeSet<i64>> {
    let ids = sources.ids();
    if ids.is_empty() {
        return Ok(Default::default());
    }
    let model = source_model(tx, sources)?;
    sources.check_access(tx, Operation::Read).await?;
    let rows = tx
        .query(
            "SELECT max(id),document_id FROM ir_approval_request
          WHERE target_model=$1 AND document_id=ANY($2::bigint[]) GROUP BY document_id",
            &[&model, &ids],
        )
        .await?;
    let mut links = std::collections::BTreeMap::new();
    for row in rows {
        links.insert(
            row.try_get::<_, i64>(0).map_err(db)?,
            row.try_get::<_, i64>(1).map_err(db)?,
        );
    }
    if links.is_empty() {
        return Ok(Default::default());
    }
    let authorized = sources
        .env()
        .records("approval.request.view")?
        .search(
            tx,
            &(Domain::field("id")?.in_(erp_sdk::domain::Value::set(links.keys().copied()))
                & filter),
        )
        .await;
    match authorized {
        Ok(records) => Ok(records
            .ids()
            .iter()
            .filter_map(|id| links.get(id).copied())
            .collect()),
        Err(error) if error.kind() == erp_sdk::ErrorKind::Access => Ok(Default::default()),
        Err(error) => Err(error),
    }
}

pub async fn can_open(tx: &mut Transaction, source: &Records) -> Result<bool> {
    let id = source.ensure_one()?.int()?;
    Ok(visible_sources(tx, source).await?.contains(&id))
}

pub async fn open(tx: &mut Transaction, source: &Records) -> Result<Value> {
    source.check_access(tx, Operation::Read).await?;
    let id = latest(tx, source).await?;
    source
        .env()
        .records("approval.request.view")?
        .browse([id])?
        .check_access(tx, Operation::Read)
        .await?;
    Ok(Value::Map(Arc::new(ValueMap::from([
        ("type".into(), Value::str("ir.actions.act_window")),
        ("name".into(), Value::str("Approval request")),
        ("res_model".into(), Value::str("approval.request.view")),
        ("res_id".into(), Value::Int(id)),
        ("target".into(), Value::str("current")),
        (
            "views".into(),
            Value::list([Value::list([Value::False, Value::str("form")])]),
        ),
    ]))))
}
pub async fn cancel(tx: &mut Transaction, source: &Records, reason: &str) -> Result<()> {
    let model = source_model(tx, source)?;
    let id = source.ensure_one()?.int()?;
    source.check_access(tx, Operation::Read).await?;
    source.lock_for_update(tx, true).await?;
    let actor = user_identity(tx, source.env().uid()).await?;
    tx.execute("UPDATE ir_approval_request SET state='cancelled',decider_id=coalesce($3,requester_id),cancellation_reason=$4 WHERE target_model=$1 AND document_id=$2 AND state='pending'", &[&model,&id,&actor,&reason]).await?;
    invalidate(tx).await
}
pub async fn decide(
    tx: &mut Transaction,
    source: &Records,
    approve: bool,
    reason: &str,
) -> Result<()> {
    source.check_access(tx, Operation::Read).await?;
    source.lock_for_update(tx, true).await?;
    let id = latest(tx, source).await?;
    decide_request(tx, source, id, None, approve, reason).await
}
pub(crate) async fn decide_request(
    tx: &mut Transaction,
    source: &Records,
    id: i64,
    expected: Option<(i64, String)>,
    approve: bool,
    reason: &str,
) -> Result<()> {
    let env = source.env().clone();
    let actor = env.uid();
    let system = env.su() && env.principal().kind() == PrincipalKind::System;
    if !system
        && (env.principal().kind() != PrincipalKind::User
            || env.principal().actor().is_some()
            || env.principal().scope().is_some())
    {
        return Err(Error::access(
            "An individual reviewer must decide this request.",
        ));
    }
    let model = source_model(tx, source)?;
    let document = source.int()?;
    if reason.chars().count() > 2000 {
        return Err(Error::validation(
            "The review reason is limited to 2,000 characters.",
        ));
    }
    tx.savepoint(async |tx| {
        source.check_access(tx, Operation::Read).await?;
        source.lock_for_update(tx, true).await?;
        let rows = tx.query(
            "SELECT current_step,state,document_company_id,jsonb_array_length(document_stages),
                    payload,requester_id,document_owner_id,document_submitter_id,document_policy_id,skipped_steps
               FROM ir_approval_request WHERE id=$1 AND target_model=$2 AND document_id=$3 FOR UPDATE",
            &[&id, &model, &document],
        ).await?;
        let request = rows.first().ok_or_else(|| Error::access("This approval is unavailable."))?;
        let step: i32 = request.try_get(0).map_err(db)?;
        let state: String = request.try_get(1).map_err(db)?;
        let company: i64 = request.try_get(2).map_err(db)?;
        let stage_count: i32 = request.try_get(3).map_err(db)?;
        let digest: String = request.try_get(4).map_err(db)?;
        let requester: Option<i64> = request.try_get(5).map_err(db)?;
        let owner: Option<i64> = request.try_get(6).map_err(db)?;
        let submitter: Option<i64> = request.try_get(7).map_err(db)?;
        if !system && [requester, owner, submitter].contains(&Some(actor)) {
            return Err(Error::access("You cannot decide your own request."));
        }
        if !system && !tx.companies(&env).await?.iter().any(|c| c.get() == company) {
            return Err(Error::access("This request belongs to another company."));
        }
        let position = match &expected {
            Some((_, hash)) if *hash != digest => {
                return Err(Error::conflict("The displayed request changed. Reopen it."));
            }
            Some((shown, _)) => i32::try_from(*shown).map_err(db)?,
            None => step,
        };
        let previous = tx.query(
            "SELECT position,approved FROM ir_approval_decision WHERE request_id=$1 AND reviewer_id=$2",
            &[&id, &actor],
        ).await?;
        if let Some(signed) = previous.first() {
            let at: i32 = signed.try_get(0).map_err(db)?;
            let decision: bool = signed.try_get(1).map_err(db)?;
            if decision == approve && at == position {
                return Ok(());
            }
            return Err(Error::access("The next stage requires a different reviewer."));
        }
        if step != position || state != "pending" {
            return Err(Error::conflict("This approval has changed. Reopen the request."));
        }
        if !system {
            let eligible = tx.query(
                "SELECT 1 FROM approval_request_scope WHERE request_id=$1 AND viewer_id=$2 AND to_review",
                &[&id, &actor],
            ).await?;
            if eligible.is_empty() {
                return Err(Error::access("This stage belongs to another reviewer."));
            }
        }
        let revision:Option<i64>=request.try_get(8).map_err(db)?;
        let skipped:Option<Json>=request.try_get(9).map_err(db)?;
        if let Some(policy)=revision {
            if system || tx.query("SELECT 1 FROM ir_approval_policy WHERE id=$1 AND active AND company_id=$2 FOR SHARE",&[&policy,&company]).await?.is_empty(){
                return Err(Error::access("The document workflow is no longer available."));
            }
        }else{
            crate::native::ensure_no_overlap(tx,model,company).await?;
            source.call::<_, ()>(tx, "_approval_apply", (i64::from(step), approve, reason.to_owned())).await?;
        }
        if approve && revision.is_some() {
            keep_later_reviewers(tx, id, step, actor).await?;
        }
        let next=(step+1..=stage_count).find(|n|skipped.as_ref().and_then(|s|s.get(n.to_string())).is_none());
        let next_state = match (approve, next.is_none()) {
            (false, _) => "denied",
            (true, true) => "approved",
            (true, false) => "pending",
        };
        let next_step = if next_state == "pending" { next.unwrap_or(step) } else { step };
        let decider = (next_state != "pending").then_some(actor);
        tx.execute(
            "UPDATE ir_approval_request SET state=$2,current_step=$3,decider_id=$4 WHERE id=$1",
            &[&id, &next_state, &next_step, &decider],
        ).await?;
        tx.execute(
            "INSERT INTO ir_approval_decision(request_id,position,reviewer_id,approved,reason,decided_at)
             VALUES($1,$2,$3,$4,NULLIF($5,''),clock_timestamp())",
            &[&id, &step, &actor, &approve, &reason],
        ).await?;
        if revision.is_some() && next_state != "pending" {
            erp_addon_base::approval_request::automation::schedule(tx, id).await?;
        }
        invalidate(tx).await
    }).await
}

/// Refuse a signature when the later steps can only be completed with this reviewer. Nobody signs
/// twice, so the request would wait for a reviewer who does not exist. The candidates are those
/// the inbox will offer (`document_scopes.sql` in Base).
async fn keep_later_reviewers(tx: &mut Transaction, id: i64, step: i32, actor: i64) -> Result<()> {
    let rows = tx
        .query(
            "WITH RECURSIVE stages(n,stage) AS (
                SELECT e.n,e.stage FROM ir_approval_request r,
                     jsonb_array_elements(r.document_stages) WITH ORDINALITY e(stage,n)
                WHERE r.id=$1 AND e.n>$2::int AND r.skipped_steps->>(e.n::text) IS NULL
             ), roles(n,gid) AS (
                SELECT n,(stage->>'group')::bigint FROM stages WHERE stage->>'group' IS NOT NULL
                UNION SELECT n,jsonb_array_elements_text(stage->'group_ids')::bigint FROM stages
                UNION SELECT g.n,i.gid FROM roles g JOIN res_groups_implied_rel i ON i.hid=g.gid
             )
             SELECT ARRAY(SELECT u.id FROM res_users u
                    JOIN res_company_users_rel m ON m.user_id=u.id AND m.cid=r.document_company_id
                    WHERE u.active AND NOT u.share AND u.id<>$3 AND u.id IS DISTINCT FROM r.requester_id
                      AND u.id IS DISTINCT FROM r.document_owner_id AND u.id IS DISTINCT FROM r.document_submitter_id
                      AND NOT EXISTS(SELECT FROM ir_approval_decision d WHERE d.request_id=r.id AND d.reviewer_id=u.id)
                      AND (coalesce(s.stage->'user_ids' @> to_jsonb(u.id),false) OR EXISTS(
                          SELECT FROM roles g JOIN res_groups_users_rel rel ON rel.gid=g.gid
                          WHERE g.n=s.n AND rel.uid=u.id)))
             FROM stages s JOIN ir_approval_request r ON r.id=$1 ORDER BY s.n",
            &[&id, &step, &SUPERUSER_ID.get()],
        )
        .await?;
    let candidates = rows
        .iter()
        .map(|row| row.try_get::<_, Vec<i64>>(0).map_err(db))
        .collect::<Result<Vec<_>>>()?;
    let others = candidates
        .iter()
        .map(|users| {
            users
                .iter()
                .copied()
                .filter(|user| *user != actor)
                .collect()
        })
        .collect::<Vec<Vec<i64>>>();
    let complete = |steps: &[Vec<i64>]| {
        crate::routing::independent_reviewers(&steps.iter().map(Vec::as_slice).collect::<Vec<_>>())
    };
    if complete(&candidates) && !complete(&others) {
        return Err(Error::validation(
            "You are also needed for a later step of this request. Ask another reviewer to sign this step.",
        ));
    }
    Ok(())
}
