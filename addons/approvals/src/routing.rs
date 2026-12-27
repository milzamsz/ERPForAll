// SPDX-License-Identifier: MIT OR Apache-2.0
//! Bind a workflow to a locked document. The source owns authorization, authoritative
//! amounts, material version and business effects. Review never runs a requester's RPC.
use crate::{conditions, documents};
use erp_addon_base::ir_approval_policy::{PolicyRevisionId, eligible_stage_users, skipped_steps};
use erp_sdk::{
    CompanyId, Operation, PrincipalKind, Row, SUPERUSER_ID,
    prelude::*,
    serde_json::{Value as Json, json},
};

pub struct Review<'a> {
    pub method: &'a str,
    pub company: i64,
    pub title: &'a str,
    pub facts: &'a Json,
    pub fingerprint: &'a str,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    Native,
    Pending,
    Workflow(i64),
    Additional(i64),
}

pub(crate) fn db(e: impl std::fmt::Display) -> Error {
    Error::db(format!("Workflow review: {e}"))
}
fn changed() -> Error {
    Error::validation(
        "The document, workflow or reviewer authority changed. Withdraw the request and submit the current version.",
    )
}
fn other_requester() -> Error {
    Error::validation(
        "Another user submitted this review. That user confirms the document after the last signature. If they are away, a manager can withdraw the review, and you can then submit it again.",
    )
}
fn route(model: &str, method: &str) -> Result<&'static str> {
    match (model, method) {
        ("account.move", "action_post") => Ok("account_approvals"),
        ("purchase.order", "button_confirm") => Ok("purchase_approvals"),
        ("sale.order", "action_confirm") => Ok("sale_approvals"),
        _ => Err(Error::validation(
            "Select a business action supported by a document approval integration.",
        )),
    }
}

pub(crate) async fn validate_policies(tx: &mut Transaction, records: &Records) -> Result<()> {
    tx.flush_model(records.model_id()).await?;
    let rows=tx.query("SELECT p.id,p.active,p.review_mode,p.model,p.method,p.company_id,p.applies_when,p.review_steps,
        p.principal_kind='user' AND p.effect='write' AND p.outcome='approve'
        FROM ir_approval_policy p WHERE p.id=ANY($1::bigint[])",&[&records.ids()]).await?;
    for row in rows {
        let id: i64 = row.try_get(0).map_err(db)?;
        let active: bool = row.try_get(1).map_err(db)?;
        let mode = row
            .try_get::<_, Option<&str>>(2)
            .map_err(db)?
            .unwrap_or("native");
        let model = row.try_get::<_, Option<&str>>(3).map_err(db)?.unwrap_or("");
        let method = row.try_get::<_, Option<&str>>(4).map_err(db)?.unwrap_or("");
        let company: Option<i64> = row.try_get(5).map_err(db)?;
        let when = row.try_get::<_, Option<&str>>(6).map_err(db)?.unwrap_or("");
        if mode == "native" {
            if active {
                crate::native::check_operation_policy(tx, records.env(), id).await?;
            }
            if !when.is_empty() {
                return Err(Error::validation("Conditions require a document workflow."));
            }
        } else {
            let addon = route(model, method)?;
            if !records
                .env()
                .registry()
                .addons()
                .iter()
                .any(|a| a.name == addon)
            {
                return Err(Error::validation(format!(
                    "Enable {addon} in the business settings first."
                )));
            }
            if company.is_none() || !row.try_get::<_, bool>(8).map_err(db)? {
                return Err(Error::validation(
                    "Choose a company and a user write operation for document review.",
                ));
            }
            conditions::matches(model, &conditions::parse(when)?, None)?;
            let steps: Option<Json> = row.try_get(7).map_err(db)?;
            let steps = steps
                .as_ref()
                .and_then(Json::as_array)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    Error::validation("Configure at least one document review stage.")
                })?;
            for step in steps {
                if let Some(expr) = step.get("include_when") {
                    conditions::matches(model, expr, None)?;
                }
            }
        }
        if active && !tx.query(
            "SELECT 1 FROM ir_approval_policy p JOIN ir_approval_policy other ON other.id<>p.id
             WHERE p.id=$1 AND other.active AND p.principal_kind=other.principal_kind AND p.effect=other.effect
             AND (other.company_id IS NULL OR p.company_id IS NULL OR other.company_id=p.company_id)
             AND (other.model IS NULL OR p.model IS NULL OR p.model=other.model)
             AND (other.method IS NULL OR p.method IS NULL OR p.method=other.method)
             AND (coalesce(other.review_mode,'native')='native')<>(coalesce(p.review_mode,'native')='native') LIMIT 1",
            &[&id]).await?.is_empty(){
            return Err(Error::validation("An operation policy overlaps a document workflow. Narrow the operation selector or replace the existing revision."));
        }
    }
    Ok(())
}

/// Close the open document reviews of workflows that are being archived or replaced. Their
/// documents stay drafts and can be submitted again; signatures stay in the history. The caller
/// locks the requests before the policy, the order in which a confirmation takes them.
pub(crate) async fn close_reviews(tx: &mut Transaction, policies: &Records) -> Result<()> {
    policies.check_access(tx, Operation::Write).await?;
    tx.execute(
        "UPDATE ir_approval_request SET state='cancelled',automatic_action=NULL,decider_id=$2,
           cancellation_reason='Workflow replaced or archived'
         WHERE document_policy_id=ANY($1::bigint[]) AND state IN ('pending','approved')",
        &[&policies.ids(), &policies.env().uid()],
    )
    .await?;
    documents::invalidate(tx).await
}

pub async fn enabled(
    tx: &mut Transaction,
    source: &Records,
    method: &str,
    company: i64,
) -> Result<bool> {
    Ok(!tx.query("SELECT FROM ir_approval_policy WHERE active AND model=$1 AND method=$2 AND company_id=$3
        AND EXISTS(SELECT FROM res_company WHERE id=$3 AND active)
        AND review_mode IN ('workflow','additional')
        UNION ALL SELECT FROM ir_approval_request WHERE target_model=$1 AND target_method=$2 AND document_id=ANY($4::bigint[])
        AND document_policy_id IS NOT NULL AND state IN ('pending','approved') LIMIT 1",
        &[&source.model_name(),&method,&company,&source.ids()]).await?.is_empty())
}

/// Whether a workflow or one of its steps uses an optional, expensive document fact.
///
/// # Errors
/// A database error, or an invalid condition of a workflow.
pub async fn uses_fact(
    tx: &mut Transaction,
    source: &Records,
    method: &str,
    company: i64,
    field: &str,
) -> Result<bool> {
    let rows = tx
        .query(
            "SELECT applies_when,review_steps FROM ir_approval_policy
         WHERE active AND model=$1 AND method=$2 AND company_id=$3
           AND review_mode IN ('workflow','additional') FOR SHARE",
            &[&source.model_name(), &method, &company],
        )
        .await?;
    let mentions = |domain: &Json| {
        domain.as_array().is_some_and(|terms| {
            terms
                .iter()
                .any(|term| term.get(0).and_then(Json::as_str) == Some(field))
        })
    };
    for row in rows {
        let domain =
            conditions::parse(row.try_get::<_, Option<&str>>(0).map_err(db)?.unwrap_or(""))?;
        let steps: Json = row.try_get(1).map_err(db)?;
        if mentions(&domain)
            || steps.as_array().is_some_and(|items| {
                items
                    .iter()
                    .any(|step| step.get("include_when").is_some_and(mentions))
            })
        {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Whether an active workflow of the company would review a document with these facts now.
///
/// # Errors
/// A database error, or an invalid condition of a workflow.
pub async fn reviews(
    tx: &mut Transaction,
    source: &Records,
    method: &str,
    company: i64,
    facts: &Json,
) -> Result<bool> {
    let model = source.model_name();
    let rows = tx
        .query(
            "SELECT applies_when FROM ir_approval_policy
             WHERE active AND model=$1 AND method=$2 AND company_id=$3
               AND EXISTS(SELECT FROM res_company WHERE id=$3 AND active)
               AND review_mode IN ('workflow','additional')",
            &[&model, &method, &company],
        )
        .await?;
    for row in rows {
        let domain =
            conditions::parse(row.try_get::<_, Option<&str>>(0).map_err(db)?.unwrap_or(""))?;
        if conditions::matches(model, &domain, Some(facts))? {
            return Ok(true);
        }
    }
    Ok(false)
}

// Report exclusion categories, without disclosing membership or identities.
async fn no_reviewer(
    tx: &mut Transaction,
    step: &Json,
    stage: usize,
    requester: i64,
    company: i64,
) -> Result<Error> {
    let rows = tx
        .query(
            "WITH RECURSIVE roles(gid) AS (
            SELECT jsonb_array_elements_text($1::jsonb->'group_ids')::bigint
            UNION SELECT rel.gid FROM roles g JOIN res_groups_implied_rel rel ON rel.hid=g.gid
         ), candidates(uid) AS (
            SELECT jsonb_array_elements_text($1::jsonb->'user_ids')::bigint
            UNION SELECT m.uid FROM roles g JOIN res_groups_users_rel m USING(gid)
         ) SELECT DISTINCT CASE WHEN u.id=$2 THEN 'requester' WHEN u.id=$3 THEN 'system account'
            WHEN NOT u.active THEN 'inactive account' WHEN u.share THEN 'external account'
            WHEN m.cid IS NULL THEN 'no access to this company' ELSE 'not eligible' END
         FROM candidates c JOIN res_users u ON u.id=c.uid
         LEFT JOIN res_company_users_rel m ON m.user_id=c.uid AND m.cid=$4 ORDER BY 1",
            &[step, &requester, &SUPERUSER_ID.get(), &company],
        )
        .await?;
    let categories = rows
        .iter()
        .map(|r| r.try_get::<_, &str>(0).map_err(db))
        .collect::<Result<Vec<_>>>()?;
    let reason = if categories.is_empty() {
        "no users in the configured groups".to_owned()
    } else {
        categories.join(", ")
    };
    Ok(Error::validation(format!(
        "No eligible independent reviewer for stage {stage}. Excluded candidates: {reason}."
    )))
}

struct Plan {
    revision: i64,
    additional: bool,
    stages: Vec<Json>,
    skipped: Json,
    candidates: Vec<Vec<i64>>,
}

fn index(i: usize) -> Result<i32> {
    i32::try_from(i).map_err(db)
}
impl Plan {
    async fn resolve(
        tx: &mut Transaction,
        source: &Records,
        review: &Review<'_>,
        policy: &Row,
        user: i64,
    ) -> Result<Option<Self>> {
        let revision: i64 = policy.try_get(0).map_err(db)?;
        let mode: &str = policy.try_get(1).map_err(db)?;
        let domain = conditions::parse(
            policy
                .try_get::<_, Option<&str>>(2)
                .map_err(db)?
                .unwrap_or(""),
        )?;
        let model = source.model_name();
        if !conditions::matches(model, &domain, Some(review.facts))? {
            return Ok(None);
        }
        let definition: Json = policy.try_get(3).map_err(db)?;
        let steps = definition.as_array().ok_or_else(changed)?;
        let applies = steps
            .iter()
            .map(|step| match step.get("include_when") {
                None => Ok(true),
                Some(expr) => conditions::matches(model, expr, Some(review.facts)),
            })
            .collect::<Result<Vec<_>>>()?;
        if !applies.contains(&true) {
            return Err(Error::validation(
                "The workflow matches but no review step applies. Add an unconditional first step.",
            ));
        }
        let actor = source.env().principal();
        let direct = actor.kind() == PrincipalKind::User
            && actor.actor().is_none()
            && actor.scope().is_none();
        if (!direct || source.env().su()) && policy.try_get::<_, bool>(5).map_err(db)? {
            return Err(Error::access(
                "Submit this document as an individual user, because its workflow runs automatically. If another operation created the document, ask an administrator to exclude it in the workflow's conditions.",
            ));
        }
        let authority = policy
            .try_get::<_, Option<&str>>(4)
            .map_err(db)?
            .unwrap_or("independent");
        let eligible = eligible_stage_users(
            tx,
            PolicyRevisionId::new(revision)?,
            &[],
            &[CompanyId::new(review.company)?],
        )
        .await?;
        let qualifies = eligible
            .iter()
            .map(|ids| direct && ids.contains(&user))
            .collect::<Vec<_>>();
        let covered = skipped_steps(authority, steps, &qualifies, &applies)?;
        let mut plan = Self {
            revision,
            additional: mode == "additional",
            stages: Vec::new(),
            skipped: json!({}),
            candidates: Vec::new(),
        };
        for (i, (step, mut users)) in steps.iter().zip(eligible).enumerate() {
            if !applies[i] {
                continue;
            }
            users.retain(|&id| id != user);
            let mut stage = step.clone();
            stage["position"] = json!(i + 1);
            if let Some(reason) = covered.get(&index(i + 1)?) {
                plan.skipped[(plan.stages.len() + 1).to_string()] = json!(reason);
            } else if users.is_empty() {
                return Err(no_reviewer(tx, step, i + 1, user, review.company).await?);
            }
            plan.stages.push(stage);
            plan.candidates.push(users);
        }
        if let Some(group) = review
            .facts
            .get("native_reviewer_group")
            .and_then(Json::as_str)
        {
            plan.require_group(tx, group, review.company, user).await?;
        }
        // Distinct signatures are mandatory. Detect configurations in which every
        // stage has a candidate but no complete assignment exists.
        let required = plan
            .candidates
            .iter()
            .enumerate()
            .filter(|(i, _)| plan.skipped.get((i + 1).to_string()).is_none())
            .map(|(_, c)| c.as_slice())
            .collect::<Vec<_>>();
        if !independent_reviewers(&required) {
            return Err(Error::validation(
                "Assign enough distinct reviewers for every required step, including the additional review.",
            ));
        }
        Ok(Some(plan))
    }

    async fn require_group(
        &mut self,
        tx: &mut Transaction,
        xmlid: &str,
        company: i64,
        user: i64,
    ) -> Result<()> {
        let (module, name) = xmlid.split_once('.').ok_or_else(changed)?;
        let rows=tx.query("WITH RECURSIVE required AS (SELECT res_id FROM ir_model_data WHERE model='res.groups' AND module=$1 AND name=$2),
           roles(gid) AS (SELECT res_id FROM required UNION SELECT r.gid FROM roles h JOIN res_groups_implied_rel r ON r.hid=h.gid)
           SELECT DISTINCT g.res_id,u.id FROM required g,roles h JOIN res_groups_users_rel m ON m.gid=h.gid
           JOIN res_users u ON u.id=m.uid AND u.active AND NOT u.share
           JOIN res_company_users_rel c ON c.user_id=u.id AND c.cid=$3 WHERE u.id<>$4 AND u.id<>$5",
           &[&module,&name,&company,&user,&SUPERUSER_ID.get()]).await?;
        let group: i64 = rows
            .first()
            .ok_or_else(|| {
                Error::validation(
                    "No independent manager is available for the required business review.",
                )
            })?
            .try_get(0)
            .map_err(db)?;
        let users = rows
            .iter()
            .map(|r| r.try_get::<_, i64>(1).map_err(db))
            .collect::<Result<Vec<_>>>()?;
        if self.additional {
            if self.stages.len() >= 16 {
                return Err(Error::validation(
                    "Reserve a step for the additional mandatory manager review.",
                ));
            }
            self.stages
                .push(json!({"name":"Additional manager review","group":group}));
            self.candidates.push(users);
        } else if !self.candidates.iter().enumerate().any(|(i, list)| {
            self.skipped.get((i + 1).to_string()).is_none()
                && list.iter().all(|id| users.contains(id))
        }) {
            return Err(Error::validation(
                "Require a stage restricted to qualified managers, or select Additional review.",
            ));
        }
        Ok(())
    }

    async fn verify(&self, tx: &mut Transaction, id: i64, denial: Option<i32>) -> Result<()> {
        let rows=tx.query("SELECT position,reviewer_id,approved FROM ir_approval_decision WHERE request_id=$1 ORDER BY position",&[&id]).await?;
        let mut signatures = rows.iter();
        let mut declined = false;
        for (i, users) in self.candidates.iter().enumerate() {
            if self.skipped.get((i + 1).to_string()).is_some() {
                continue;
            }
            let row = signatures.next().ok_or_else(changed)?;
            let position = index(i + 1)?;
            if row.try_get::<_, i32>(0).map_err(db)? != position
                || row.try_get::<_, bool>(2).map_err(db)? != (denial != Some(position))
                || !users.contains(&row.try_get(1).map_err(db)?)
            {
                return Err(changed());
            }
            if denial == Some(position) {
                declined = true;
                break;
            }
        }
        if signatures.next().is_some() || declined != denial.is_some() {
            return Err(changed());
        }
        Ok(())
    }
}

/// Before cancelling, regenerate the original facts under the source lock and
/// check all signatures through the negative decision. A rejection is never spent
/// against a later edit, even when the source still has a draft state.
///
/// # Errors
/// Returns a validation error for a changed receipt, route, authority or document.
pub async fn verify_denial(
    tx: &mut Transaction,
    source: &Records,
    review: Review<'_>,
    id: i64,
) -> Result<()> {
    let uid = source.env().uid();
    let rows=tx.query("SELECT p.id,p.review_mode,p.applies_when,p.review_steps,p.requester_authority,true,
            r.document_stages,r.skipped_steps,r.current_step
        FROM ir_approval_request r JOIN ir_approval_policy p ON p.id=r.document_policy_id
        WHERE r.id=$1 AND r.state='denied' AND r.requester_id=$2 AND r.target_model=$3
           AND r.document_id=$4 AND r.target_method=$5 AND r.document_company_id=$6
           AND r.payload=encode(sha256(convert_to($7::text,'UTF8')),'hex')
           AND p.active AND p.auto_cancel AND r.automatic_action='Queued' FOR UPDATE OF r FOR SHARE OF p",
        &[&id,&uid,&source.model_name(),&source.int()?,&review.method,&review.company,&review.fingerprint]).await?;
    let row = rows.first().ok_or_else(changed)?;
    let plan = Plan::resolve(tx, source, &review, row, uid)
        .await?
        .ok_or_else(changed)?;
    if row.try_get::<_, Json>(6).map_err(db)?.as_array() != Some(&plan.stages)
        || row.try_get::<_, Json>(7).map_err(db)? != plan.skipped
    {
        return Err(changed());
    }
    plan.verify(tx, id, Some(row.try_get(8).map_err(db)?)).await
}

pub async fn check(tx: &mut Transaction, source: &Records, review: Review<'_>) -> Result<Outcome> {
    check_locked(tx, source, review, None).await
}

/// A portal contact can finish an already approved, unchanged quotation only.
/// Sales validates the addressed customer and the original seller's current permissions.
/// The contact never becomes the requester and cannot open an internal review.
pub async fn finish_quotation_review(
    tx: &mut Transaction,
    source: &Records,
    review: Review<'_>,
    seller: Option<i64>,
) -> Result<Outcome> {
    let actor = source.env().principal();
    if source.model_name() != "sale.order"
        || review.method != "action_confirm"
        || !source.env().su()
        || actor.kind() != PrincipalKind::User
        || actor.actor().is_some()
        || actor.scope().is_some()
        || !tx.has_group(source.env(), "base.group_portal").await?
    {
        return Err(Error::access("This quotation cannot be signed here."));
    }
    let unavailable = || {
        Error::user(
            "This quotation needs internal review. Contact your salesperson before signing.",
        )
    };
    // With no seller, a non-matching policy still leaves the ordinary portal action available.
    let result = check_locked(tx, source, review, Some(seller.unwrap_or_default())).await;
    match result {
        Ok(Outcome::Pending) => Err(unavailable()),
        Err(e)
            if matches!(
                e.kind(),
                erp_sdk::ErrorKind::Access | erp_sdk::ErrorKind::Validation
            ) =>
        {
            Err(unavailable())
        }
        other => other,
    }
}

async fn check_locked(
    tx: &mut Transaction,
    source: &Records,
    review: Review<'_>,
    portal_seller: Option<i64>,
) -> Result<Outcome> {
    let document = source.ensure_one()?.int()?;
    let model = source.model_name();
    let user = portal_seller.unwrap_or_else(|| source.env().principal().subject().get());
    source.check_access(tx, Operation::Read).await?;
    source.lock_for_update(tx, true).await?;
    if source.related(tx, "company_id").await?.int()? != review.company
        || review.fingerprint.is_empty()
        || review.title.trim().is_empty()
    {
        return Err(changed());
    }
    let rows = tx
        .query(
            "SELECT id,document_policy_id,state,requester_id,document_stages,skipped_steps,
            payload=encode(sha256(convert_to($4::text,'UTF8')),'hex')
            FROM ir_approval_request WHERE target_model=$1 AND document_id=$2 AND target_method=$3
            AND document_policy_id IS NOT NULL AND state IN ('pending','approved')
            ORDER BY id DESC LIMIT 1 FOR UPDATE",
            &[&model, &document, &review.method, &review.fingerprint],
        )
        .await?;
    if let Some(row) = rows.first()
        && row.try_get::<_, i64>(3).map_err(db)? != user
    {
        return Err(other_requester());
    }
    let policy=tx.query("SELECT id,review_mode,applies_when,review_steps,requester_authority,coalesce(auto_execute OR auto_cancel,false) FROM ir_approval_policy
        WHERE active AND company_id=$1 AND EXISTS(SELECT FROM res_company WHERE id=$1 AND active)
           AND model=$2 AND method=$3 AND review_mode IN ('workflow','additional') FOR SHARE",
        &[&review.company,&model,&review.method]).await?;
    let plan = match policy.first() {
        None => None,
        Some(row) => Plan::resolve(tx, source, &review, row, user).await?,
    };
    let Some(plan) = plan else {
        return if rows.is_empty() {
            Ok(Outcome::Native)
        } else {
            Err(changed())
        };
    };
    if portal_seller.is_some() && (user <= 0 || rows.is_empty()) {
        return Err(changed());
    }
    let stages = Json::Array(plan.stages.clone());
    let id = if let Some(row) = rows.first() {
        if row.try_get::<_, i64>(1).map_err(db)? != plan.revision
            || row.try_get::<_, Json>(4).map_err(db)? != stages
            || row.try_get::<_, Json>(5).map_err(db)? != plan.skipped
            || !row.try_get::<_, bool>(6).map_err(db)?
        {
            return Err(changed());
        }
        if row.try_get::<_, &str>(2).map_err(db)? == "pending" {
            return Ok(Outcome::Pending);
        }
        let id = row.try_get(0).map_err(db)?;
        plan.verify(tx, id, None).await?;
        id
    } else {
        let current = (1..=plan.stages.len()).find(|i| plan.skipped.get(i.to_string()).is_none());
        let position = index(current.unwrap_or(plan.stages.len()))?;
        let state = if current.is_none() {
            "approved"
        } else {
            "pending"
        };
        // A second submission supersedes any queued cancellation even when
        // the draft is identical. Updating the old receipt fences a concurrent
        // worker whose repeatable-read snapshot predates this submission.
        tx.execute(
            "UPDATE ir_approval_request SET automatic_action='Superseded'
             WHERE target_model=$1 AND document_id=$2 AND target_method=$3
               AND state='denied' AND automatic_action='Queued'",
            &[&model, &document, &review.method],
        )
        .await?;
        // The receipt names its submitter. Show the reviewer who else created the document.
        let title = match source.cell(tx, "create_uid").await? {
            Cell::Id(author) if author != user && author != SUPERUSER_ID.get() => {
                let names = tx
                    .query("SELECT name FROM res_users WHERE id=$1", &[&author])
                    .await?;
                let name: Option<&str> = match names.first() {
                    Some(row) => row.try_get(0).map_err(db)?,
                    None => None,
                };
                format!(
                    "{} · created by {}",
                    review.title,
                    name.unwrap_or("another user")
                )
            }
            _ => review.title.to_owned(),
        };
        let created=tx.query("INSERT INTO ir_approval_request(requester_id,document_owner_id,document_submitter_id,document_id,document_company_id,
            document_title,document_stages,payload,target_model,target_method,companies,excluded,current_step,state,document_policy_id,skipped_steps,skipped_at)
            VALUES($1,$1,$1,$2,$3,$4,$5,encode(sha256(convert_to($6::text,'UTF8')),'hex'),$7,$8,jsonb_build_array($3::bigint),
             jsonb_build_array($1::bigint),$9,$10,$11,$12,CASE WHEN $12::jsonb<>'{}' THEN clock_timestamp() END) RETURNING id",
            &[&user,&document,&review.company,&title,&stages,&review.fingerprint,&model,&review.method,&position,&state,&plan.revision,&plan.skipped]).await?;
        documents::invalidate(tx).await?;
        if current.is_some() {
            return Ok(Outcome::Pending);
        }
        created[0].try_get(0).map_err(db)?
    };
    let operation = source
        .env()
        .operation_identity()
        .map(|op| op.operation().as_str().to_owned());
    if tx.execute("UPDATE ir_approval_request SET state='executed',operation=coalesce($2,gen_random_uuid()::text),
       automatic_action=CASE WHEN automatic_action IS NOT NULL THEN 'Completed' END WHERE id=$1 AND state='approved'",&[&id,&operation]).await?!=1{return Err(changed());}
    documents::invalidate(tx).await?;
    Ok(if plan.additional {
        Outcome::Additional(id)
    } else {
        Outcome::Workflow(id)
    })
}

/// Return an open review to the draft. A member of `manager_group` can do it for a requester who
/// is away: only the requester can use the signatures. The history then names that manager.
pub async fn withdraw(tx: &mut Transaction, source: &Records, manager_group: &str) -> Result<()> {
    let id = source.ensure_one()?.int()?;
    source.check_access(tx, Operation::Write).await?;
    source.lock_for_update(tx, true).await?;
    let user = source.env().principal().subject().get();
    let manager = tx.has_group(source.env(), manager_group).await?;
    if tx.execute("UPDATE ir_approval_request SET state='cancelled',automatic_action=NULL,
           decider_id=CASE WHEN requester_id=$3 THEN decider_id ELSE $3 END,
           cancellation_reason=CASE WHEN requester_id=$3 THEN 'Withdrawn by requester' ELSE 'Withdrawn by a manager' END
        WHERE target_model=$1 AND document_id=$2 AND document_policy_id IS NOT NULL
        AND (requester_id=$3 OR $4) AND state IN ('pending','approved')",&[&source.model_name(),&id,&user,&manager]).await?!=1{
        return Err(Error::access("Only the requester or a manager may withdraw an open document review."));
    }
    documents::invalidate(tx).await
}

/// The documents whose open review this reader may [`withdraw`].
pub async fn withdrawable(
    tx: &mut Transaction,
    sources: &Records,
    manager_group: &str,
) -> Result<std::collections::BTreeSet<i64>> {
    let ids = sources.ids();
    if ids.is_empty() {
        return Ok(Default::default());
    }
    sources.check_access(tx, Operation::Read).await?;
    let user = sources.env().principal().subject().get();
    let manager = tx.has_group(sources.env(), manager_group).await?;
    tx.query(
        "SELECT document_id FROM ir_approval_request WHERE target_model=$1
           AND document_id=ANY($2::bigint[]) AND document_policy_id IS NOT NULL
           AND (requester_id=$3 OR $4) AND state IN ('pending','approved')",
        &[&sources.model_name(), &ids, &user, &manager],
    )
    .await?
    .iter()
    .map(|row| row.try_get(0).map_err(db))
    .collect()
}

// At most 16 stages. Find an assignment without imposing an arbitrary order on groups.
pub(crate) fn independent_reviewers(groups: &[&[i64]]) -> bool {
    use std::collections::{BTreeMap, BTreeSet};
    fn assign(
        stage: usize,
        groups: &[&[i64]],
        owners: &mut BTreeMap<i64, usize>,
        seen: &mut BTreeSet<i64>,
    ) -> bool {
        for &candidate in groups[stage] {
            if !seen.insert(candidate) {
                continue;
            }
            if let Some(&other) = owners.get(&candidate)
                && !assign(other, groups, owners, seen)
            {
                continue;
            }
            owners.insert(candidate, stage);
            return true;
        }
        false
    }
    let mut owners = BTreeMap::new();
    (0..groups.len()).all(|i| assign(i, groups, &mut owners, &mut BTreeSet::new()))
}

#[test]
fn approval_requires_distinct_signers_even_for_overlapping_groups() {
    assert!(independent_reviewers(&[]));
    assert!(independent_reviewers(&[&[2, 3], &[2]]));
    assert!(!independent_reviewers(&[&[2], &[2], &[3, 4]]));
}
