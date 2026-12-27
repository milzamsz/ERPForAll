// SPDX-License-Identifier: MIT OR Apache-2.0
//! Assistant controls use the same offered tools, user credentials and RPC policy as chat.
use super::{
    Auth, Context, Error, Json, Result, RpcService, SessionSecret, TextAssistant, json, ledger,
    routing,
};
use crate::assistant_business::{self, Action, Business, Slots, meter};
use erp_addon_ai_base::{
    capabilities,
    operation::{self, Control},
};
use erp_fields::{
    Uuid,
    json::{canonical, parse},
};
use erp_orm::{CompanyId, Transaction};
use erp_registry::{Effect, tool_schema};
use erp_rpc::Route;
use erp_sdk::ai::ContentPart;
use serde::Deserialize;
use std::sync::Arc;

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase", deny_unknown_fields)]
enum Input {
    Dashboard {
        company_id: i64,
        #[serde(default)]
        question: String,
        task: super::dashboard::Task,
    },
    Describe {
        company_id: i64,
        session_id: Option<i64>,
        request_id: Option<String>,
        name: String,
    },
    Prepare {
        company_id: i64,
        session_id: i64,
        request_id: String,
        name: String,
        arguments: serde_json::Map<String, Json>,
    },
    Confirm {
        company_id: i64,
        session_id: i64,
        request_id: String,
        proposal_id: String,
    },
}

fn invalid() -> Error {
    Error::validation("erp.ai.ui_invalid: Check the form and its current action.")
}

fn decode(body: &[u8]) -> Result<Input> {
    if body.len() > 32_768 {
        return Err(invalid());
    }
    // The same strict parser used for native RPC refuses duplicate keys at any depth.
    parse(body, 17).map_err(|_| invalid())?;
    serde_json::from_slice(body).map_err(|_| invalid())
}

fn identity(session: i64, request: &str) -> Result<Uuid> {
    let id = Uuid::parse(request).map_err(|_| invalid())?;
    if id.is_nil() || session < 1 {
        return Err(invalid());
    }
    Ok(id)
}

fn alias(control: &Control) -> Option<(&str, i32)> {
    control
        .version
        .map(|version| (control.name.as_str(), version))
}

async fn schema(
    business: &Business<'_>,
    tx: &mut Transaction,
    target: &str,
    alias: Option<(&str, i32)>,
    args: Option<&assistant_business::Arguments>,
) -> Result<(tool_schema::ToolSchema, bool)> {
    let (model, method) = target.rsplit_once('.').ok_or_else(invalid)?;
    let route = Route::parse_json2(&format!("/json/2/{model}/{method}")).map_err(|_| invalid())?;
    let ids = args.map_or(&[][..], |args| args.ids.as_slice());
    let (schema, effect) = business
        .service
        .assistant_action_schema(business.auth.orm(), tx, &route, ids)
        .await?;
    if !matches!(effect, Effect::Read | Effect::Write) {
        return Err(Error::access("This assistant action is disabled."));
    }
    capabilities::check_action(tx, target, alias, effect == Effect::Write).await?;
    operation::require_form(tx, alias.is_some()).await?;
    if let Some(args) = args {
        let body = parse(&args.bytes, 16).map_err(|_| invalid())?;
        tool_schema::validate(&schema, &body).map_err(|_| invalid())?;
    }
    Ok((schema, effect == Effect::Read))
}

pub(super) async fn handle(
    assistant: &TextAssistant,
    auth: &Arc<Auth>,
    secret: &SessionSecret,
    body: &[u8],
    service: &RpcService,
) -> Result<Json> {
    let input = decode(body)?;
    let company = CompanyId::new(match &input {
        Input::Dashboard { company_id, .. }
        | Input::Describe { company_id, .. }
        | Input::Prepare { company_id, .. }
        | Input::Confirm { company_id, .. } => *company_id,
    })?;
    let secret = Arc::new(
        SessionSecret::from_cookie(&secret.to_cookie())
            .ok_or_else(|| Error::internal("Invalid session secret."))?,
    );
    let mut business = Business {
        auth,
        secret: &secret,
        service,
        company,
        authority: None,
    };
    let begun = business.begin_session().await?;
    let session = begun.session.id();
    let mut tx = begun.tx;
    let env = tx.env();
    if env.company()? != Some(company) || !tx.has_group(&env, "base.group_user").await? {
        return Err(Error::access("An internal company session is required."));
    }
    let authority = meter::Authority::capture(&tx);
    business.authority = Some(&authority);
    match input {
        Input::Dashboard { question, task, .. } => {
            super::dashboard::answer(assistant, &business, tx, session, question, task).await
        }
        Input::Describe {
            name,
            session_id,
            request_id,
            ..
        } => {
            if name.is_empty() || name.len() > 128 || session_id.is_some_and(|id| id < 1) {
                return Err(invalid());
            }
            let control = if let Some(request) = request_id {
                let session = session_id.ok_or_else(invalid)?;
                Some(
                    operation::control(
                        &mut tx,
                        session,
                        identity(session, &request)?,
                        Some(&name),
                        None,
                    )
                    .await?,
                )
            } else {
                None
            };
            let target = control
                .as_ref()
                .map_or(name.as_str(), |c| c.target.as_str());
            let (schema, read_only) = schema(
                &business,
                &mut tx,
                target,
                control.as_ref().and_then(alias),
                None,
            )
            .await?;
            tx.rollback().await?;
            let input: Json =
                serde_json::from_slice(&canonical(&schema.to_json())).map_err(|_| invalid())?;
            Ok(json!({"name":name,"target":target,"inputSchema":input,"readOnly":read_only}))
        }
        Input::Prepare {
            session_id,
            request_id,
            name,
            arguments,
            ..
        } => {
            let request = identity(session_id, &request_id)?;
            let control =
                operation::control(&mut tx, session_id, request, Some(&name), None).await?;
            let args = assistant_business::arguments(&Json::Object(arguments).to_string())
                .map_err(|_| invalid())?;
            let (_, read_only) = schema(
                &business,
                &mut tx,
                &control.target,
                alias(&control),
                Some(&args),
            )
            .await?;
            if read_only {
                tx.rollback().await?;
                drop(tx);
                let receipt = business
                    .dispatch(&control.target, &args, None, alias(&control), true)
                    .await?;
                let result = receipt.get("result").ok_or_else(|| Error::validation(
                    "erp.ai.ui_result: The result is too large for this form. Narrow the selection."))?;
                return Ok(json!({"result":result}));
            }
            let plan = Action {
                name: control.target.clone(),
                args,
                read_only,
            };
            let proposal = prepare_write(
                assistant, &business, tx, &plan, &control, session_id, request,
            )
            .await?;
            let arguments: Json =
                serde_json::from_slice(&plan.args.bytes).map_err(|_| invalid())?;
            Ok(json!({"proposal_id":proposal, "name":control.target,"arguments":arguments}))
        }
        Input::Confirm {
            session_id,
            request_id,
            proposal_id,
            ..
        } => {
            let request = identity(session_id, &request_id)?;
            identity(session_id, &proposal_id)?;
            let control =
                operation::control(&mut tx, session_id, request, None, Some(&proposal_id)).await?;
            let key = Slots::form(request, &control.target)?;
            if let Some(receipt) =
                operation::receipt(&mut tx, session_id, request, key.as_str()).await?
            {
                capabilities::check_action(&mut tx, &control.target, alias(&control), true).await?;
                operation::require_form(&mut tx, control.version.is_some()).await?;
                tx.rollback().await?;
                return Ok(json!({"operation":receipt}));
            }
            let args =
                assistant_business::arguments(control.arguments.as_deref().ok_or_else(invalid)?)?;
            let (_, read_only) = schema(
                &business,
                &mut tx,
                &control.target,
                alias(&control),
                Some(&args),
            )
            .await?;
            if read_only {
                return Err(invalid());
            }
            operation::confirm(&mut tx, session_id, request, &control, key.as_str()).await?;
            tx.commit().await?;
            drop(tx);
            let receipt = business
                .dispatch(&control.target, &args, Some(key), alias(&control), true)
                .await?;
            Ok(json!({"operation":receipt}))
        }
    }
}

// Verify only the original human request and the exact edited payload. Neither a surface
// label nor the assistant's earlier answer can authorize this write.
async fn prepare_write(
    assistant: &TextAssistant,
    business: &Business<'_>,
    mut tx: Transaction,
    plan: &Action,
    control: &Control,
    session: i64,
    request: Uuid,
) -> Result<String> {
    let _slot = assistant
        .slots
        .try_acquire()
        .map_err(|_| Error::user("erp.ai.busy: The assistant is busy. Try again shortly."))?;
    let env = tx.env();
    let user = env.user_id();
    let route = routing::resolve(&env, &mut tx, &assistant.credentials).await?;
    let transport = route
        .transport(&assistant.credentials)
        .map_err(|_| Error::user("erp.ai.provider_unconfigured: The provider is unavailable."))?;
    let check = plan.intent_request(route.model(), &control.question)?;
    let input = meter::estimate(&transport, &check)?;
    let expiry = i32::try_from(
        assistant
            .credentials
            .exchange_timeout()
            .as_secs()
            .saturating_mul(2)
            .saturating_add(2),
    )
    .map_err(|_| Error::internal("Invalid assistant timeout."))?;
    let reservation = ledger::reserve(
        &mut tx,
        &format!("ai:{session}"),
        &route,
        input,
        check.max_tokens().ok_or_else(invalid)?,
        expiry,
    )
    .await?;
    tx.commit().await?;
    drop(tx);
    let verdict = transport.complete_turn(&check).await;
    let usage = verdict.as_ref().ok().map(|response| {
        (
            i64::from(response.usage().prompt_tokens),
            i64::from(response.usage().completion_tokens),
        )
    });
    let result = async {
        let verdict = verdict
            .map_err(|_| Error::user("erp.ai.ui_intent: Could not verify the requested action."))?;
        if !matches!(verdict.parts(), [ContentPart::AssistantText(text)] if text.trim()=="ALLOW") {
            return Err(Error::validation(
                "erp.ai.ui_intent: Clarify the action, target and recipient in your request.",
            ));
        }
        let mut tx = business.begin().await?;
        business.authority.ok_or_else(invalid)?.check(&tx)?;
        let (_, read_only) = schema(
            business,
            &mut tx,
            &plan.name,
            alias(control),
            Some(&plan.args),
        )
        .await?;
        if read_only {
            return Err(invalid());
        }
        let args = std::str::from_utf8(&plan.args.bytes).map_err(|_| invalid())?;
        let proposal = operation::preview(&mut tx, session, request, control, args).await?;
        // A later preview must not acquire this session's lease before the current one commits.
        reservation.settle_active(&mut tx, usage).await?;
        tx.commit().await?;
        Ok(proposal)
    }
    .await;
    if result.is_err() {
        business
            .auth
            .orm()
            .run(user, Context::new(), async move |tx| {
                reservation.settle(tx, usage).await
            })
            .await?;
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn controls_reject_replaced_arguments_and_duplicate_or_unknown_fields() {
        let example = json!({"kind":"confirm","company_id":1,"session_id":2,
            "request_id":"10000000-0000-4000-8000-000000000001",
            "proposal_id":"10000000-0000-4000-8000-000000000002"});
        assert!(decode(example.to_string().as_bytes()).is_ok());
        for field in ["name", "arguments", "context", "url"] {
            let mut forged = example.clone();
            forged[field] = json!({});
            assert!(decode(forged.to_string().as_bytes()).is_err());
        }
        assert!(decode(br#"{"kind":"prepare","company_id":1,"session_id":2,"request_id":"x","name":"x","arguments":{"ids":[1],"ids":[2]}}"#).is_err());
        assert!(identity(1, &Uuid::NIL.to_string()).is_err());
        assert!(identity(0, "10000000-0000-4000-8000-000000000001").is_err());
    }
}
