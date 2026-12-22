//! Programmatic native-key lifecycle. Every operation belongs to
//! the caller's transaction; retry the complete transaction on concurrency errors.
use super::apikey::{ApiKeyHasher, NativeApiKey};
use super::apikey_store::{
    IssueRequest, IssuedApiKey, KeyAccess, KeyKind, KeyScope, RPC_USER_AUTHORITY, issue,
};
use super::secret::DatabaseSecret;
use erp_fields::{DateTime, Error, ErrorKind, Result};
use erp_orm::audit::{
    ApiKeyRevoked, ApiKeysCollected, AuditOrigin, AuthEvent, KeyRouteScope, MAX_COLLECTED_KEYS,
    RevokeCause,
};
use erp_orm::{
    Actor, ApiKeyId, KeyKind as ActorKeyKind, MethodAllow, ModelAllow, Principal, PrincipalKind,
    Transaction,
};
use zeroize::Zeroizing;

const GENERATE_INVALID: &str =
    "The provided API key is invalid or does not belong to the current user.";
const REVOKE_INVALID: &str = "The provided API key is invalid.";

/// Capture a direct user's key identity for a fixed-purpose deferred action. Current RPC user
/// keys inherit their subject's rights. A restricted or delegated key cannot be widened into
/// an unscoped job principal. A session has no key to recheck.
///
/// # Errors
/// Returns an access error for any other principal or scope.
pub fn background_user_key(principal: &Principal) -> Result<Option<ApiKeyId>> {
    capture_background_key(principal, None)
}

/// Capture an authenticated operator's key for deferred execution of one fixed RPC action.
/// The action is named by trusted addon code, never by a request or job payload.
pub fn background_user_key_for(
    principal: &Principal,
    model: &str,
    method: &str,
) -> Result<Option<ApiKeyId>> {
    capture_background_key(principal, Some((model, method)))
}

fn permits_action(
    models: &ModelAllow,
    methods: &MethodAllow,
    action: Option<(&str, &str)>,
) -> bool {
    match (models, methods, action) {
        (ModelAllow::All, MethodAllow::All, _) => true,
        (ModelAllow::Named(_), MethodAllow::Named(_), Some((model, method))) => {
            models.allows(model) && methods.allows(method)
        }
        _ => false,
    }
}

fn capture_background_key(
    principal: &Principal,
    action: Option<(&str, &str)>,
) -> Result<Option<ApiKeyId>> {
    match (principal.kind(), principal.actor(), principal.scope()) {
        (PrincipalKind::User, None, None) => Ok(None),
        (
            PrincipalKind::User,
            Some(Actor::ApiKey {
                id,
                kind: ActorKeyKind::User,
                ..
            }),
            Some(scope),
        ) if *id == scope.key()
            && scope.intake().is_none()
            && !scope.read_only()
            && permits_action(scope.models(), scope.methods(), action) =>
        {
            Ok(Some(*id))
        }
        _ => Err(Error::access(
            "A direct user session or writable user RPC key is required.",
        )),
    }
}

/// Revalidate the original key before a deferred write. The ID came from authenticated
/// admission, never from a client-supplied key number. No secret is stored in the job.
///
/// # Errors
/// Returns an access error when the credential or current user is ineligible,
/// and the database error if the credential could not be checked.
pub async fn require_background_user_key(tx: &mut Transaction, key: ApiKeyId) -> Result<()> {
    recheck_background_key(tx, key, None).await
}

/// Recheck owner, expiry, revocation and the persisted authority for one fixed action immediately
/// before its deferred work. The action and its identity must match the originally admitted work.
pub async fn require_background_user_key_for(
    tx: &mut Transaction,
    key: ApiKeyId,
    model: &str,
    method: &str,
) -> Result<()> {
    recheck_background_key(tx, key, Some((model, method))).await
}

async fn recheck_background_key(
    tx: &mut Transaction,
    key: ApiKeyId,
    action: Option<(&str, &str)>,
) -> Result<()> {
    let env = tx.env();
    if env.principal().kind() != PrincipalKind::User {
        return Err(Error::access(
            "A direct user is required for a deferred write.",
        ));
    }
    let refused = || Error::access("The original operator key was revoked, restricted or expired.");
    let rows = tx
        .query(
            &format!(
                "SELECT k.models, k.methods
        FROM res_users_apikeys k
        WHERE k.id=$1 AND k.user_id=$2 AND k.intake_policy IS NULL AND ({RPC_USER_AUTHORITY})
          AND (k.expiration_date IS NULL OR k.expiration_date >= now() AT TIME ZONE 'UTC')
          AND EXISTS (SELECT 1 FROM res_users u WHERE u.id=k.user_id AND u.active IS TRUE)
        FOR SHARE OF k"
            ),
            &[&key.get(), &env.uid()],
        )
        .await?;
    let row = rows.first().ok_or_else(refused)?;
    let names = |i| -> Result<Option<Vec<String>>> {
        column::<Option<serde_json::Value>>(row, i)?
            .map(serde_json::from_value)
            .transpose()
            .map_err(|_| refused())
    };
    let (models, methods, _) = KeyAccess::new(false, names(0)?, names(1)?)
        .map_err(|_| refused())?
        .into_authority()?;
    if permits_action(&models, &methods, action) {
        Ok(())
    } else {
        Err(refused())
    }
}

fn column<T: tokio_postgres::types::FromSqlOwned>(
    row: &tokio_postgres::Row,
    i: usize,
) -> Result<T> {
    row.try_get(i)
        .map_err(|e| Error::db(format!("a later release column {i}: {e}")).with_source(e))
}

/// The API key hasher of this tenant, derived from its `database.secret` read in `tx`, for
/// [`issue`] in the same transaction.
///
/// # Errors
/// Validation when `database.secret` is missing or invalid; the read's errors.
pub async fn hasher(tx: &mut Transaction) -> Result<ApiKeyHasher> {
    let rows = tx.query("SELECT CASE WHEN octet_length(value) BETWEEN 32 AND 512 THEN value END FROM ir_config_parameter WHERE key='database.secret'", &[]).await?;
    let text: Option<String> = match rows.first() {
        Some(row) => column(row, 0)?,
        None => None,
    };
    let text = Zeroizing::new(
        text.ok_or_else(|| Error::validation("database.secret is missing or invalid"))?,
    );
    let secret = DatabaseSecret::from_stored(&text)
        .map_err(|e| Error::validation(e.to_string()).with_source(e))?;
    ApiKeyHasher::derive(&secret).map_err(|e| Error::validation(e.to_string()).with_source(e))
}

async fn gate(tx: &mut Transaction) -> Result<()> {
    if !matches!(
        tx.env().principal().kind(),
        PrincipalKind::User | PrincipalKind::System
    ) {
        return Err(Error::access(
            "Programmatic API key management requires a user or core System principal",
        ));
    }
    tx.flush().await?;
    let uid = tx.env().user_id().get();
    // Match issuance's subject -> key lock order. A real version write makes
    // concurrent RR issuers retry rather than use an obsolete policy/count.
    if tx
        .query(
            "UPDATE res_users SET id=id WHERE id=$1 AND active IS TRUE RETURNING id",
            &[&uid],
        )
        .await?
        .is_empty()
    {
        return Err(Error::access("API key creator is missing or inactive"));
    }
    let rows = tx
        .query(super::apikey_store::POLICY_SQL, &[&uid, &uid])
        .await?;
    let row = rows
        .first()
        .ok_or_else(|| Error::programming("API key management policy row missing"))?;
    let system: bool = column(row, 1)?;
    let enabled: Option<String> = column(row, 8)?;
    if !super::apikey_store::programmatic_enabled(enabled.as_deref())? && !system {
        return Err(Error::user("Programmatic API keys are not enabled"));
    }
    if tx.env().principal().scope().is_some_and(|scope| {
        scope.read_only()
            || !matches!(scope.models(), erp_orm::ModelAllow::All)
            || !matches!(scope.methods(), erp_orm::MethodAllow::All)
    }) {
        return Err(Error::access(
            "Restricted principals cannot manage unrestricted API keys",
        ));
    }
    Ok(())
}

/// The API key a principal authenticated with, looking through an impersonation chain to the
/// original principal. `None` for a principal without an actor (session or core System).
///
/// # Errors
/// Programming for a link-token actor or an actor kind this code does not know: neither can
/// manage API keys, and neither may silently count as the owner.
fn key_actor(principal: &Principal) -> Result<Option<(ApiKeyId, ActorKeyKind)>> {
    match principal.actor() {
        None => Ok(None),
        Some(Actor::ApiKey { id, kind, .. }) => Ok(Some((*id, *kind))),
        Some(Actor::Impersonator(original)) => key_actor(original),
        Some(Actor::Link { .. }) => Err(Error::programming(
            "auth: a link token cannot manage API keys",
        )),
        Some(_) => Err(Error::programming(
            "auth: unknown actor kind reached API key management",
        )),
    }
}

/// The id of the active native user key `key` of the current user and `scope`, locked.
/// Every refused lookup (malformed, unknown, foreign, expired, wrong scope) answers
/// AccessDenied with the one `refusal` text of the calling operation, so the answer
/// never tells whether the key exists.
async fn key_id(
    tx: &mut Transaction,
    hasher: &ApiKeyHasher,
    key: &str,
    scope: Option<&str>,
    refusal: &'static str,
) -> Result<(i64, bool)> {
    let invalid = || Error::new(ErrorKind::AccessDenied, refusal);
    let token = NativeApiKey::parse(key).map_err(|_| invalid())?;
    let digest = hasher.digest(&token);
    let uid = tx.env().user_id().get();
    let rows = tx.query(&format!("SELECT k.id::int8, k.scope='mcp' FROM res_users_apikeys k
        WHERE k.digest=$1 AND digest_kid=$2 AND user_id=$3 AND ($4::text IS NULL OR scope=$4)
        AND ((({RPC_USER_AUTHORITY}) AND ($4::text IS NULL OR (k.models IS NULL AND k.methods IS NULL)))
             OR (kind='agent' AND scope='mcp' AND capabilities='none'))
        AND (expiration_date IS NULL OR expiration_date>=now() AT TIME ZONE 'utc') FOR UPDATE"),
        &[&digest.bytes().as_slice(), &i32::from(digest.kid()), &uid, &scope]).await?;
    let row = rows.first().ok_or_else(invalid)?;
    let id = column(row, 0)?;
    let mcp = column(row, 1)?;
    // Agent and service keys are refused completely, also behind an impersonation chain and
    // under elevated environments; they cannot manage keys, not even their own.
    if let Some((_, kind)) = key_actor(tx.env().principal())?
        && !matches!(kind, ActorKeyKind::User)
    {
        return Err(Error::access(
            "Agent and service keys cannot manage API keys",
        ));
    }
    Ok((id, mcp))
}

/// Renew a native user key by creating another key for the same current user
/// and route scope. The issuance is audited by [`issue`] (one `api_key.issued` event; the
/// transaction needs an `OperationIdentity`). Does not revoke the old key. Publish the returned secret
/// only after commit. Agent/service/legacy keys remain gated.
pub async fn generate(
    tx: &mut Transaction,
    key: &str,
    scope: &str,
    name: &str,
    expiry: Option<DateTime>,
) -> Result<IssuedApiKey> {
    gate(tx).await?;
    let hasher = hasher(tx).await?;
    if scope != "rpc" {
        return Err(Error::new(ErrorKind::AccessDenied, GENERATE_INVALID));
    }
    key_id(tx, &hasher, key, Some(scope), GENERATE_INVALID).await?;
    let request = IssueRequest::new(
        tx.env().user_id(),
        name,
        KeyKind::User,
        KeyScope::Rpc,
        expiry,
    )?;
    // `issue` records `api_key.issued` in this transaction; no second event.
    issue(tx, &hasher, &request).await
}

/// Delete an active native key owned by the current user. Self-revocation is
/// allowed; the next transaction on every replica observes the deletion.
pub async fn revoke(tx: &mut Transaction, key: &str) -> Result<bool> {
    gate(tx).await?;
    let hasher = hasher(tx).await?;
    let (id, mcp) = key_id(tx, &hasher, key, None, REVOKE_INVALID).await?;
    delete_audited(tx, id, mcp).await
}

/// Self-service operates only under a resolved, non-elevated interactive user session. Ownership
/// comes from that session even when the connection owner also administers the server.
pub fn require_connection_owner(tx: &Transaction) -> Result<()> {
    let env = tx.env();
    let caller = env.principal();
    if caller.kind() != PrincipalKind::User
        || !caller.resolution().is_resolved()
        || caller.scope().is_some()
        || caller.actor().is_some()
        || env.su()
    {
        return Err(Error::access(
            "Manage MCP connections from your signed-in user session.",
        ));
    }
    Ok(())
}

/// The latest expiry an owner will receive at the current policy maximum.
/// Issuance resolves policy again while holding its own subject lock.
pub async fn connection_expiry(tx: &mut Transaction) -> Result<DateTime> {
    require_connection_owner(tx)?;
    let uid = tx.env().user_id().get();
    let rows = tx
        .query(super::apikey_store::POLICY_SQL, &[&uid, &uid])
        .await?;
    let row = rows
        .first()
        .ok_or_else(|| Error::db("Missing MCP connection policy"))?;
    super::apikey_store::policy_maximum(DateTime::from_micros(column(row, 5)?), column(row, 3)?)
}

/// Revoke one owned MCP bearer, including expired credentials. A missing, foreign, legacy or
/// other-audience id yields the same refusal. Owners can still revoke after new issuance is disabled.
pub async fn revoke_mcp_connection(tx: &mut Transaction, id: i64) -> Result<bool> {
    require_connection_owner(tx)?;
    let actor = tx.env().user_id().get();
    let rows = tx.query("SELECT id FROM res_users_apikeys WHERE id=$1 AND user_id=$2 AND kind='agent' AND scope='mcp'
         AND capabilities='none' AND digest IS NOT NULL AND legacy_hash IS NULL FOR UPDATE", &[&id,&actor]).await?;
    if rows.is_empty() {
        return Err(Error::access("MCP connection is unavailable."));
    }
    delete_audited(tx, id, true).await
}

async fn delete_audited(tx: &mut Transaction, id: i64, mcp: bool) -> Result<bool> {
    let deleted = tx
        .execute("DELETE FROM res_users_apikeys WHERE id=$1", &[&id])
        .await?;
    if deleted == 1 {
        // Commit publishes cache:apikeys on signal-enabled nodes atomically
        // with deletion; native verification itself never caches acceptance.
        tx.invalidate_ormcache("apikeys");
        // The audit event commits with the deletion. The cause comes from the
        // transaction's own authenticated actor, never from caller input.
        let revoked = ApiKeyId::new(id).map_err(|error| {
            Error::programming("a later release revoked an invalid key id").with_source(error)
        })?;
        let cause = match key_actor(tx.env().principal())? {
            Some((actor, _)) if actor == revoked => RevokeCause::SelfRevoked,
            Some((actor, _)) => RevokeCause::Programmatic { by_key: actor },
            None => RevokeCause::Owner,
        };
        let owner = tx.env().user_id();
        tx.audit_auth(AuthEvent::ApiKeyRevoked(ApiKeyRevoked::new(
            revoked,
            owner,
            if mcp {
                erp_orm::KeyKind::Agent
            } else {
                erp_orm::KeyKind::User
            },
            if mcp {
                KeyRouteScope::Mcp
            } else {
                KeyRouteScope::Rpc
            },
            cause,
        )))?;
    }
    Ok(deleted == 1)
}

/// Delete at most `limit` expired keys in this transaction. Only core System
/// may collect; user elevation does not confer collection authority. Concurrent
/// collectors skip locked rows. Inclusive expiry matches bearer verification.
/// No process-local cursor or leader is required; rollback releases all work.
///
/// # Errors
/// Validation unless `limit` is in `1..=`[`MAX_COLLECTED_KEYS`] (1000); Access for non-System principals;
/// database/concurrency errors propagate for whole-transaction retry.
pub async fn collect_expired(tx: &mut Transaction, limit: u32) -> Result<u64> {
    if tx.env().principal().kind() != PrincipalKind::System
        || tx.env().principal().actor().is_some()
    {
        return Err(Error::access(
            "API key collection requires a core System principal",
        ));
    }
    if usize::try_from(limit).map_or(true, |l| l == 0 || l > MAX_COLLECTED_KEYS) {
        return Err(Error::validation(format!(
            "API key collection limit must be between 1 and {MAX_COLLECTED_KEYS}"
        )));
    }
    // Raw-only: scheduled collection intentionally uses READ COMMITTED.
    let rows = tx.query("WITH expired AS (SELECT id FROM res_users_apikeys WHERE expiration_date < now() AT TIME ZONE 'utc' ORDER BY expiration_date,id LIMIT $1 FOR UPDATE SKIP LOCKED) DELETE FROM res_users_apikeys k USING expired e WHERE k.id=e.id RETURNING k.id::int8", &[&i64::from(limit)]).await?;
    if rows.is_empty() {
        return Ok(0);
    }
    tx.invalidate_ormcache("apikeys");
    // One event names the collected chunk (at most 1000 ids, the same bound as `limit`);
    // it commits with the deletion, so a rolled back batch leaves no record.
    let mut ids = Vec::with_capacity(rows.len());
    for row in &rows {
        let id: i64 = column(row, 0)?;
        ids.push(ApiKeyId::new(id).map_err(|error| {
            Error::programming("a later release collected an invalid key id").with_source(error)
        })?);
    }
    tx.audit_origin(AuditOrigin::Auth)?;
    tx.audit_auth(AuthEvent::ApiKeysCollected(ApiKeysCollected::new(ids)?))?;
    Ok(rows.len() as u64)
}

#[cfg(test)]
mod deferred_key_tests {
    use super::*;
    use erp_orm::{MethodAllow, ModelAllow, PrincipalBuilder, Scope, UserId};

    #[test]
    fn bounded_user_key_can_defer_only_its_admitted_action() -> Result<()> {
        let user = UserId::new(9)?;
        let key = ApiKeyId::new(11)?;
        let named_scope = |read_only| {
            Scope::builder(key, "register")
                .models(ModelAllow::named(["pos.session"])?)
                .methods(MethodAllow::named(["enqueue_replay_v1"])?)
                .read_only(read_only)
                .build()
        };
        let principal = PrincipalBuilder::user(user)
            .scope(named_scope(false)?)
            .build()?;
        assert_eq!(
            background_user_key_for(&principal, "pos.session", "enqueue_replay_v1")?,
            Some(key)
        );
        assert!(background_user_key(&principal).is_err());
        assert!(background_user_key_for(&principal, "other.order", "enqueue_replay_v1").is_err());
        assert!(background_user_key_for(&principal, "pos.session", "create").is_err());
        let read_only = PrincipalBuilder::user(user)
            .scope(named_scope(true)?)
            .build()?;
        assert!(background_user_key_for(&read_only, "pos.session", "enqueue_replay_v1").is_err());
        let agent = PrincipalBuilder::agent(user, key)?
            .scope(named_scope(false)?)
            .build()?;
        assert!(background_user_key_for(&agent, "pos.session", "enqueue_replay_v1").is_err());
        Ok(())
    }

    #[test]
    fn only_direct_sessions_or_unrestricted_named_user_keys_may_defer_writes() -> Result<()> {
        let user = UserId::new(9)?;
        let key = ApiKeyId::new(11)?;
        let session = PrincipalBuilder::user(user).build()?;
        assert_eq!(background_user_key(&session)?, None);
        for (read_only, methods, eligible) in [
            (false, MethodAllow::All, true),
            (true, MethodAllow::All, false),
            (false, MethodAllow::named(["read"])?, false),
        ] {
            let scope = Scope::builder(key, "cashier")
                .models(ModelAllow::All)
                .methods(methods)
                .read_only(read_only)
                .build()?;
            let p = PrincipalBuilder::user(user).scope(scope).build()?;
            assert_eq!(background_user_key(&p).ok(), eligible.then_some(Some(key)));
        }
        Ok(())
    }
}
