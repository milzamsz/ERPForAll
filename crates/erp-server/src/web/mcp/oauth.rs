// SPDX-License-Identifier: MIT OR Apache-2.0
//! Opt-in public-client authorization code flow. One pending grant per signed-in session.
//! The token is a normal, non-renewable MCP key. No bearer is ever redirected or stored.
use super::*;
use crate::config::McpOAuth;
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use erp_orm::{BeginOptions, OperationIdentity, UserId, audit::AuditOrigin};
use erp_security::auth::{
    apikey_manage,
    apikey_store::{IssueRequest, KeyKind, McpAccess, issue},
};
use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

const SCOPE: &str = "mcp.read";

fn refusal(error: &'static str) -> Response {
    match json_response(StatusCode::BAD_REQUEST, &json!({"error":error})) {
        Ok(response) | Err(response) => response,
    }
}

fn resource(config: &ServerConfig) -> String {
    format!("{}{}", config.origin(), routes::MCP)
}

fn validate(
    config: &ServerConfig,
    client: &McpOAuth,
    fields: &BTreeMap<String, String>,
) -> HttpResult<()> {
    if required(fields, "client_id")? != client.client_id
        || required(fields, "redirect_uri")? != client.redirect_uri
        || required(fields, "resource")? != resource(config)
    {
        return Err(refusal("invalid_request"));
    }
    Ok(())
}

// Only the digest leaves the process. Binding all grant inputs also invalidates in-flight
// codes when the operator switches clients, public origin, or redirect target.
fn digest(client: &McpOAuth, config: &ServerConfig, code: &str, challenge: &str) -> [u8; 32] {
    let mut hash = Sha256::new();
    for field in [
        client.client_id.as_str(),
        &client.redirect_uri,
        &resource(config),
        SCOPE,
        code,
        challenge,
    ] {
        hash.update(field);
        hash.update([0]);
    }
    hash.finalize().into()
}

impl WebApp {
    pub(in crate::web) async fn mcp_oauth(
        &self,
        parts: &axum::http::request::Parts,
        body: Body,
        auth: &Auth,
    ) -> HttpResult<Response> {
        let config = &self.config;
        let client = config.mcp_oauth.as_ref().ok_or_else(|| {
            response(
                StatusCode::NOT_FOUND,
                "OAuth is disabled. Use an MCP bearer connection.",
            )
        })?;
        let origin = config.origin();
        match (&parts.method, parts.uri.path()) {
            (&Method::GET, routes::MCP_RESOURCE) => json_response(
                StatusCode::OK,
                &json!({
                    "resource":resource(config),"authorization_servers":[origin],"scopes_supported":[SCOPE],
                    "bearer_methods_supported":["header"]
                }),
            ),
            (&Method::GET, routes::MCP_ISSUER) => json_response(
                StatusCode::OK,
                &json!({
                    "issuer":origin, "authorization_endpoint":format!("{origin}{}",routes::MCP_AUTHORIZE),
                    "token_endpoint":format!("{origin}{}",routes::MCP_TOKEN),
                    "code_challenge_methods_supported":["S256"], "response_types_supported":["code"],
                    "grant_types_supported":["authorization_code"],"token_endpoint_auth_methods_supported":["none"],
                    "scopes_supported":[SCOPE]
                }),
            ),
            (&Method::POST, routes::MCP_TOKEN) if parts.uri.query().is_none() => {
                self.form_origin(&parts.headers)?;
                self.mcp_exchange(client, auth, &parts.headers, body).await
            }
            (&Method::GET | &Method::POST, routes::MCP_AUTHORIZE) => {
                self.mcp_consent(client, auth, parts, body).await
            }
            _ => Err(refusal("invalid_request")),
        }
    }

    async fn mcp_consent(
        &self,
        client: &McpOAuth,
        auth: &Auth,
        parts: &axum::http::request::Parts,
        body: Body,
    ) -> HttpResult<Response> {
        let query = parts.uri.query().unwrap_or_default();
        let fields = form(
            query,
            &[
                "client_id",
                "redirect_uri",
                "response_type",
                "scope",
                "resource",
                "state",
                "code_challenge",
                "code_challenge_method",
            ],
        )?;
        validate(&self.config, client, &fields)?;
        let challenge = required(&fields, "code_challenge")?;
        let state = required(&fields, "state")?;
        if required(&fields, "response_type")? != "code"
            || fields.get("scope").is_some_and(|s| s != SCOPE)
            || required(&fields, "code_challenge_method")? != "S256"
            || challenge.len() != 43
            || !URL_SAFE_NO_PAD
                .decode(challenge)
                .is_ok_and(|b| b.len() == 32)
            || state.is_empty()
            || state.len() > 512
            || state.chars().any(char::is_control)
        {
            return Err(refusal("invalid_request"));
        }
        let headers = &parts.headers;
        let mut destination = url::Url::parse(&client.redirect_uri).map_err(|_| internal())?;
        destination.query_pairs_mut().append_pair("state", state);
        let submitted = if parts.method == Method::POST {
            self.form_origin(headers)?;
            let input = read_form(headers, body, &["csrf_token", "account", "decision"]).await?;
            self.verify_csrf(headers, required(&input, "csrf_token")?)
                .await?;
            match required(&input, "decision")? {
                "allow" => Some(input),
                "cancel" => {
                    destination
                        .query_pairs_mut()
                        .append_pair("error", "access_denied");
                    return redirect(destination.as_str());
                }
                _ => return Err(refusal("invalid_request")),
            }
        } else {
            None
        };
        let Some(secret) = self.session(headers)? else {
            return consent_page(
                "<p>Sign in to ERPForAll in another tab, then reload this page to review access.</p><a href=\"/erp/login\" target=\"_blank\" rel=\"noopener\">Sign in</a>",
                client,
            );
        };
        let mut begun = auth
            .begin_session(&secret, CredentialOptions::new())
            .await
            .map_err(auth_error)?;
        apikey_manage::require_connection_owner(&begun.tx).map_err(auth_error)?;
        let env = begun.tx.env();
        let uid = env.user_id().get();
        let companies = env
            .principal()
            .resolution()
            .all_companies()
            .iter()
            .map(|c| c.get())
            .collect::<Vec<_>>();
        let account = format!("{uid}/{companies:?}");
        if let Some(input) = submitted {
            if required(&input, "account")? != account {
                return Err(bad("Account or companies changed. Review access again."));
            }
            let mut bytes = [0; 32];
            getrandom::fill(&mut bytes).map_err(|_| internal())?;
            let code = Zeroizing::new(URL_SAFE_NO_PAD.encode(bytes));
            let binding = digest(client, &self.config, &code, challenge);
            let changed = begun
                .tx
                .execute(
                    "UPDATE erp_session SET mcp_grant=$1,
                  mcp_deadline=now()+interval '90 seconds', mcp_companies=$2
                  WHERE id=$3::text::uuid AND user_id=$4 AND state='active' AND expires_at>now()",
                    &[
                        &binding.as_slice(),
                        &companies,
                        &begun.session.id().to_text(),
                        &uid,
                    ],
                )
                .await
                .map_err(auth_error)?;
            if changed != 1 {
                return Err(refusal("access_denied"));
            }
            begun.tx.commit().await.map_err(auth_error)?;
            destination.query_pairs_mut().append_pair("code", &code);
            return redirect(destination.as_str());
        }
        let row=begun.tx.query("SELECT login::text, (SELECT string_agg(name::text, ', ' ORDER BY id) FROM res_company WHERE id=ANY($2)) FROM res_users WHERE id=$1",
            &[&uid, &companies]).await.map_err(auth_error)?;
        let row = row.first().ok_or_else(internal)?;
        let login: String = row.try_get(0).map_err(|_| internal())?;
        let names: Option<String> = row.try_get(1).map_err(|_| internal())?;
        begun.tx.rollback().await.map_err(auth_error)?;
        let signer = auth.browser_tokens().await.map_err(auth_error)?;
        let cookies = values(headers, "cookie")?;
        let prefs = boundary::cookie(&cookies, "prefs")
            .ok()
            .flatten()
            .and_then(|cookie| signer.verify(cookie).ok())
            .ok_or_else(|| bad("Sign in again before connecting an AI client."))?;
        let csrf = signer.csrf(&prefs, now()?).map_err(|_| internal())?;
        let escape = page_brand::escape_html;
        consent_page(
            &format!(
                r#"<p><strong>{}</strong> requests access to {}. Return address: {}</p>
            <p>Companies: {}. Up to one hour, no renewal.</p>
            <p>Read only. All models and read methods available to your account through MCP. No changes, approvals or payments.</p>
            <form method="post"><input type="hidden" name="csrf_token" value="{}">
            <input type="hidden" name="account" value="{}">
            <button name="decision" value="cancel">Cancel</button>
            <button name="decision" value="allow">Allow read access</button></form>"#,
                escape(&client.client_id),
                escape(&login),
                escape(&client.redirect_uri),
                escape(names.as_deref().unwrap_or("None")),
                escape(&csrf),
                escape(&account)
            ),
            client,
        )
    }

    async fn mcp_exchange(
        &self,
        client: &McpOAuth,
        auth: &Auth,
        headers: &HeaderMap,
        body: Body,
    ) -> HttpResult<Response> {
        let mut fields = read_form(
            headers,
            body,
            &[
                "client_id",
                "redirect_uri",
                "code",
                "grant_type",
                "code_verifier",
                "resource",
            ],
        )
        .await
        .map_err(|_| refusal("invalid_request"))?;
        validate(&self.config, client, &fields).map_err(|_| refusal("invalid_request"))?;
        if fields.get("grant_type").map(String::as_str) != Some("authorization_code")
            || headers.contains_key(header::AUTHORIZATION)
        {
            return Err(refusal("unsupported_grant_type"));
        }
        let invalid = || refusal("invalid_grant");
        let code = Zeroizing::new(fields.remove("code").ok_or_else(invalid)?);
        let verifier = Zeroizing::new(fields.remove("code_verifier").ok_or_else(invalid)?);
        if code.len() != 43
            || !(43..=128).contains(&verifier.len())
            || !verifier
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-._~".contains(&b))
        {
            return Err(invalid());
        }
        let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
        let binding = digest(client, &self.config, &code, &challenge);
        // Resolve only the subject of this unpredictable digest. All subsequent work,
        // including the atomic claim, runs under that subject's current user policy.
        let mut lookup = auth
            .orm()
            .begin(erp_orm::SUPERUSER_ID)
            .await
            .map_err(auth_error)?;
        let rows = lookup
            .query(
                "SELECT user_id FROM erp_session WHERE mcp_grant=$1 AND mcp_deadline>now()",
                &[&binding.as_slice()],
            )
            .await
            .map_err(auth_error)?;
        lookup.rollback().await.map_err(auth_error)?;
        drop(lookup);
        let uid = UserId::new(
            rows.first()
                .ok_or_else(invalid)?
                .try_get(0)
                .map_err(|_| internal())?,
        )
        .map_err(|_| invalid())?;
        let opts = BeginOptions::caller(uid)
            .map_err(|_| invalid())?
            .operation_identity(OperationIdentity::generate().map_err(auth_error)?);
        let mut tx = auth.orm().begin_opts(opts).await.map_err(auth_error)?;
        apikey_manage::require_connection_owner(&tx).map_err(auth_error)?;
        tx.audit_origin(AuditOrigin::Auth).map_err(auth_error)?;
        let companies = tx
            .env()
            .principal()
            .resolution()
            .all_companies()
            .iter()
            .map(|c| c.get())
            .collect::<Vec<_>>();
        let rows = tx
            .query(
                "UPDATE erp_session SET mcp_grant=NULL,mcp_deadline=NULL,mcp_companies=NULL
            WHERE mcp_grant=$1 AND user_id=$2 AND mcp_companies=$3 AND state='active'
            AND expires_at>now() AND mcp_deadline>now()
            RETURNING (extract(epoch FROM now())*1000000)::bigint",
                &[&binding.as_slice(), &uid.get(), &companies],
            )
            .await
            .map_err(auth_error)?;
        let now: i64 = rows
            .first()
            .ok_or_else(invalid)?
            .try_get(0)
            .map_err(|_| internal())?;
        let deadline = erp_fields::DateTime::from_micros(now + 3_600_000_000);
        let request = IssueRequest::at_policy_maximum(
            uid,
            &format!("OAuth · {}", client.client_id),
            KeyKind::Agent,
            KeyScope::Mcp,
        )
        .and_then(|r| {
            r.with_policy_deadline(deadline)
                .with_mcp_access(McpAccess::new(true, None, None)?)
        })
        .map_err(auth_error)?;
        let hasher = apikey_manage::hasher(&mut tx).await.map_err(auth_error)?;
        let issued = issue(&mut tx, &hasher, &request)
            .await
            .map_err(|e| match e.kind() {
                erp_fields::ErrorKind::UserError
                | erp_fields::ErrorKind::Access
                | erp_fields::ErrorKind::Validation => refusal("access_denied"),
                _ => auth_error(e),
            })?;
        let expires_in =
            (issued.expiration_date().ok_or_else(internal)?.micros() - now) / 1_000_000;
        tx.commit().await.map_err(auth_error)?;
        #[derive(serde::Serialize)]
        struct Token<'a> {
            access_token: &'a str,
            token_type: &'a str,
            expires_in: i64,
            scope: &'a str,
        }
        let token = issued.into_secret();
        let mut answer = json_response(
            StatusCode::OK,
            &Token {
                access_token: token.expose(),
                token_type: "Bearer",
                expires_in,
                scope: SCOPE,
            },
        )?;
        answer
            .headers_mut()
            .insert(header::PRAGMA, HeaderValue::from_static("no-cache"));
        Ok(answer)
    }
}

fn consent_page(contents: &str, client: &McpOAuth) -> HttpResult<Response> {
    let mut page=axum::response::Html(format!(r#"<!doctype html><html lang="en"><meta name="viewport" content="width=device-width, initial-scale=1"><meta charset="utf-8"><title>Connect AI</title>
        <main><h1>Connect AI</h1>{contents}</main></html>"#)).into_response();
    let origin = url::Url::parse(&client.redirect_uri)
        .map_err(|_| internal())?
        .origin()
        .ascii_serialization();
    page.headers_mut().insert(header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_str(&format!("default-src 'none'; frame-ancestors 'none'; base-uri 'none'; form-action 'self' {origin}")).map_err(|_|internal())?);
    Ok(page)
}
