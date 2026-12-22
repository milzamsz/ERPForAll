// SPDX-License-Identifier: MIT OR Apache-2.0
//! A bearer link is displayed once, or queued for a single validated recipient.
use crate::{Invite, Survey, model::lock_survey};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use erp_addon_mail::outgoing::{OutgoingRequest, enqueue, single_address};
use erp_addon_mail::{Body, PostRequest, PostSubtype, PostType, Posted};
use erp_sdk::prelude::*;
use erp_sdk::{Context, Operation, PublicOrigin, Url, serde_json::json};
use sha2::{Digest, Sha256};

pub(crate) fn new_token() -> Result<String> {
    let mut bytes = [0_u8; 32];
    getrandom::fill(&mut bytes)
        .map_err(|_| Error::internal("Unable to generate a secure survey reference."))?;
    Ok(URL_SAFE_NO_PAD.encode(bytes))
}

pub(crate) fn token_hash(token: &str) -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(token.as_bytes()))
}

// The copy dialog uses default_url on an unsaved form. No persistent copy
// of a bearer link may be made through the wizard, including via direct RPC.
#[model(
    name = "survey.link",
    description = "Copy Survey Link",
    kind = "transient"
)]
pub struct Link {
    #[field(char, secret = true, copy = false, string = "Survey link")]
    pub url: Option<Arc<str>>,
}

#[methods(Link, addon = "survey")]
impl Link {
    #[method(override)]
    async fn create(
        _this: &RecordSet<Link>,
        _tx: &mut Transaction,
        _rows: Vec<RawVals>,
        _sup: Super,
    ) -> Result<Records> {
        Err(Error::access(
            "Copy the link before closing the dialog. Links cannot be saved.",
        ))
    }
}

fn origin(env: &Env) -> Result<String> {
    let invalid = || Error::user("Configure a public HTTPS origin before sharing a survey.");
    let base = env
        .optional_generation_attachment::<PublicOrigin>()?
        .ok_or_else(invalid)?;
    let url = Url::parse(&base.0).map_err(|_| invalid())?;
    let local = matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"));
    if !(url.scheme() == "https" || (local && url.scheme() == "http"))
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.path() != "/"
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err(invalid());
    }
    Ok(url.origin().ascii_serialization())
}

async fn check_issuer(tx: &mut Transaction, env: &Env) -> Result<()> {
    let principal = env.principal();
    if env.su()
        || principal.kind() != erp_sdk::PrincipalKind::User
        || principal.actor().is_some()
        || principal.scope().is_some()
        || !tx.has_group(env, "survey.group_survey_manager").await?
    {
        return Err(Error::access(
            "Sign in as a survey manager to manage invitations.",
        ));
    }
    Ok(())
}

async fn issue(tx: &mut Transaction, survey: &Records, recipient: Option<&str>) -> Result<String> {
    let env = survey.env();
    check_issuer(tx, env).await?;
    let id = survey.int()?;
    lock_survey(tx, survey).await?;
    let Cell::Id(company) = survey.cell(tx, "company_id").await? else {
        return Err(Error::validation("Select a survey company."));
    };
    if env.company_id()? != Some(company) {
        return Err(Error::access(
            "Switch to the survey company to issue an invitation.",
        ));
    }
    if survey.cell(tx, "active").await? != Cell::Bool(true) {
        return Err(Error::user(
            "Unarchive this survey before issuing invitations.",
        ));
    }
    let Cell::Str(mode) = survey.cell(tx, "access_mode").await? else {
        return Err(Error::validation(
            "Choose how respondents can access this survey.",
        ));
    };
    let scoring = survey.cell(tx, "scoring").await? == Cell::Bool(true);
    if !matches!(mode.as_ref(), "public" | "invite")
        || !matches!(survey.cell(tx, "title").await?, Cell::Str(title) if !title.trim().is_empty())
        || !matches!(survey.cell(tx, "pass_mark").await?, Cell::Int(0..=100))
        || (!scoring && survey.cell(tx, "certification").await? == Cell::Bool(true))
    {
        return Err(Error::validation(
            "Check the survey title, access mode and scoring settings.",
        ));
    }
    crate::public::validate_survey(tx, id, scoring).await?;
    let base = origin(env)?;
    let token = new_token()?;
    let mut values = RawVals::new()
        .set_cell("survey_id", Cell::Id(id))
        .set_cell("issuer_id", Cell::Id(env.uid()))
        .set_cell("access_mode", Cell::Str(mode))
        .set_cell("token_hash", Cell::Str(token_hash(&token).into()));
    if let Some(email) = recipient {
        values.insert("email".into(), Cell::Str(email.into()));
    }
    // Managers can read invitations. Only this operation creates one, after
    // authorizing the survey and validating the complete questionnaire.
    env.with_context_replaced(Context::new())
        .sudo(true)
        .with_company(company)?
        .records("survey.invite")?
        .create(tx, vec![values])
        .await?;
    Ok(format!("{base}/erp/survey#{token}"))
}

#[methods(Survey, addon = "survey")]
impl Survey {
    #[method]
    #[rpc(effect = write)]
    async fn action_issue_link(this: &RecordSet<Survey>, tx: &mut Transaction) -> Result<Value> {
        let survey = this.ensure_one()?.as_records();
        let url = issue(tx, survey, None).await?;
        Ok(Value::Json(Arc::new(json!({
            "type":"ir.actions.act_window", "name":"Copy this link before closing",
            "res_model":"survey.link", "target":"new", "views":[[false,"form"]],
            "context":{"default_url":url}
        }))))
    }

    #[method]
    #[rpc(effect = write)]
    async fn action_send_invitation(
        this: &RecordSet<Survey>,
        tx: &mut Transaction,
        prompt_value: String,
    ) -> Result<Value> {
        let survey = this.ensure_one()?.as_records();
        let email = single_address(prompt_value.trim())?;
        tx.savepoint(async |tx| {
            let url = issue(tx, survey, Some(&email)).await?;
            // Do not publish the bearer token to the thread or to followers.
            // Only the protected outgoing delivery carries the link.
            let subject = "Survey invitation";
            let mut receipt = PostRequest::new(Body::Text("Survey invitation queued.".to_owned()));
            receipt.subject = Some(subject.to_owned());
            receipt.message_type = PostType::EmailOutgoing;
            receipt.subtype = PostSubtype::Comment;
            receipt.silent = true;
            let posted: Posted = survey.call(tx, "message_post", (receipt,)).await?;
            let company_id = survey
                .env()
                .company_id()?
                .ok_or_else(|| Error::access("Select a company."))?;
            enqueue(
                tx,
                OutgoingRequest {
                    message_id: posted.message_id,
                    company_id,
                    recipients: std::slice::from_ref(&email),
                    subject,
                    body: &format!("Please complete the survey using this link:\n\n{url}"),
                    attachments: &[],
                },
            )
            .await?;
            Ok(Value::Json(Arc::new(
                json!({"type":"ir.actions.act_window_close"}),
            )))
        })
        .await
    }
}

#[methods(Invite, addon = "survey")]
impl Invite {
    #[method]
    #[rpc(effect = write)]
    async fn action_revoke(this: &RecordSet<Invite>, tx: &mut Transaction) -> Result<()> {
        let invite = this.ensure_one()?.as_records();
        check_issuer(tx, invite.env()).await?;
        invite.check_access(tx, Operation::Read).await?;
        let survey = invite.related(tx, "survey_id").await?;
        lock_survey(tx, &survey).await?;
        invite.lock_for_update(tx, true).await?;
        if invite.cell(tx, "used").await? == Cell::Bool(true)
            || invite.cell(tx, "revoked").await? == Cell::Bool(true)
        {
            return Err(Error::user("This invitation is no longer available."));
        }
        // Revoke only this authorized survey's invitation. Managers cannot edit its other fields.
        invite
            .sudo(true)
            .write(tx, RawVals::new().set_cell("revoked", Cell::Bool(true)))
            .await
    }
}
