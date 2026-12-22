//! Native API key issuance. No verification or HTTP dispatch.
//!
//! Call [`issue`] inside `Orm::run` to retry the entire transaction on contention.
//! A caller with an explicit transaction receives `Concurrency` unchanged and must
//! roll back. Never retry only the insert. Publish the returned secret only after
//! commit succeeds; failed attempts must not produce any external side effects.
use super::apikey::{ApiKeyHasher, GeneratedApiKey};
use erp_fields::{DateTime, Error, ErrorKind, Result};
use erp_orm::audit::{ApiKeyIssued, AuthEvent, KeyRouteScope};
use erp_orm::{ApiKeyId, PrincipalKind, Transaction, UserId};

/// Principal kind requested for a new key. MCP keys delegate a subject with no capabilities.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum KeyKind {
    /// Acts as the subject.
    User,
    /// Delegates for the subject on the MCP route.
    Agent,
    /// Dedicated service account; currently refused.
    Service,
}
impl KeyKind {
    /// Parse the closed kind vocabulary; unknown values are Validation errors.
    pub fn parse(value: &str) -> Result<Self> {
        match value {
            "user" => Ok(Self::User),
            "agent" => Ok(Self::Agent),
            "service" => Ok(Self::Service),
            _ => Err(Error::validation("kind must be user, agent or service")),
        }
    }
}
/// Route audience. MCP only admits agent keys.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum KeyScope {
    /// JSON-2 and RPC bearer routes.
    Rpc,
    /// MCP routes only; currently refused for user keys.
    Mcp,
}
impl KeyScope {
    /// Parse the closed route vocabulary; unknown values are Validation errors.
    pub fn parse(value: &str) -> Result<Self> {
        match value {
            "rpc" => Ok(Self::Rpc),
            "mcp" => Ok(Self::Mcp),
            _ => Err(Error::validation("scope must be rpc or mcp")),
        }
    }
}
/// Validated native issuance request; contains no caller-supplied privilege flags.
/// RPC user keys inherit their subject and can be further restricted to named models and methods.
#[non_exhaustive]
pub struct IssueRequest {
    scope: KeyScope,
    subject: UserId,
    name: Box<str>,
    expiry: Expiry,
    access: KeyAccess,
    intake: Option<erp_orm::IntakeAccess>,
}
/// Optional restrictions on a native connection. Absent allowlists permit every otherwise available
/// model or method. A supplied list must be nonempty and contain exact identifiers.
#[derive(Default)]
pub struct KeyAccess {
    read_only: bool,
    models: Option<Vec<String>>,
    methods: Option<Vec<String>>,
}

/// Existing name for access restrictions on an MCP connection.
pub type McpAccess = KeyAccess;

impl KeyAccess {
    /// Validate and canonicalize the caller's requested bounds.
    pub fn new(
        read_only: bool,
        models: Option<Vec<String>>,
        methods: Option<Vec<String>>,
    ) -> Result<Self> {
        fn names(mut values: Vec<String>, model: bool) -> Result<Vec<String>> {
            let valid = |part: &str| {
                part.as_bytes().first().is_some_and(u8::is_ascii_lowercase)
                    && part
                        .bytes()
                        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
            };
            if values.is_empty()
                || values.len() > 64
                || !values.iter().all(|v| {
                    v.len() <= 128
                        && if model {
                            v.split('.').all(valid)
                        } else {
                            valid(v)
                        }
                })
            {
                return Err(Error::validation(
                    "Allowlist requires 1 to 64 exact model or method names of at most 128 bytes.",
                ));
            }
            values.sort_unstable();
            if values.windows(2).any(|pair| pair[0] == pair[1]) {
                return Err(Error::validation("Allowlist entries must be distinct."));
            }
            Ok(values)
        }
        Ok(Self {
            read_only,
            models: models.map(|v| names(v, true)).transpose()?,
            methods: methods.map(|v| names(v, false)).transpose()?,
        })
    }
    pub(super) fn into_authority(
        self,
    ) -> Result<(erp_orm::ModelAllow, erp_orm::MethodAllow, bool)> {
        let invalid = |_| Error::db("Invalid stored API key authority");
        let models = self
            .models
            .map(erp_orm::ModelAllow::named)
            .transpose()
            .map_err(invalid)?
            .unwrap_or(erp_orm::ModelAllow::All);
        let methods = self
            .methods
            .map(erp_orm::MethodAllow::named)
            .transpose()
            .map_err(invalid)?
            .unwrap_or(erp_orm::MethodAllow::All);
        Ok((models, methods, self.read_only))
    }
}
/// Valid authority shapes for a user RPC key row named `k`. Only finite native credentials
/// may carry restrictions. Both lists must be admitted together: a truncated/replaced list is
/// never interpreted as an unrestricted scope. Contents are checked with [`KeyAccess::new`].
pub(super) const RPC_USER_AUTHORITY: &str =
    "k.kind='user' AND k.scope='rpc' AND k.capabilities='subject' AND k.read_only IS FALSE
    AND ((k.models IS NULL AND k.methods IS NULL)
        OR (k.digest IS NOT NULL AND k.legacy_hash IS NULL AND k.expiration_date IS NOT NULL
            AND octet_length(k.models::text) BETWEEN 1 AND 16384
            AND octet_length(k.methods::text) BETWEEN 1 AND 16384))";

/// When a requested key expires.
#[derive(Clone, Copy)]
enum Expiry {
    /// The caller's choice, checked against the policy by [`issue`].
    At(Option<DateTime>),
    /// The longest lifetime the subject's groups allow, computed by [`issue`].
    PolicyMaximum,
    /// Cut the policy lifetime to a caller-supplied deadline, e.g. the end of the operator shift.
    PolicyDeadline(DateTime),
}

impl Expiry {
    fn resolve(self, now: DateTime, maximum: Option<f64>) -> Result<Option<DateTime>> {
        Ok(match self {
            Self::At(expiry) => expiry,
            Self::PolicyMaximum => Some(policy_maximum(now, maximum)?),
            Self::PolicyDeadline(deadline) => Some(policy_maximum(now, maximum)?.min(deadline)),
        })
    }
}

impl IssueRequest {
    /// Validate name (nonempty after trimming, at most 128 bytes), kind and scope.
    /// Service and RPC agent keys return the AccessDenied gate. MCP user keys and
    /// invalid names return Validation. Expiry is checked against database policy
    /// by [`issue`], never against an application clock.
    pub fn new(
        subject: UserId,
        name: &str,
        kind: KeyKind,
        scope: KeyScope,
        expiry: Option<DateTime>,
    ) -> Result<Self> {
        Self::validated(subject, name, kind, scope, Expiry::At(expiry))
    }

    /// As [`IssueRequest::new`], expiring at the longest lifetime the subject's groups allow
    /// (the largest `api_key_duration` of its direct and implied groups; one day when none sets
    /// one), cut to a whole second. [`issue`] computes it from the database clock under the same
    /// subject lock and in the same snapshot as its other checks, so no policy change can slip in
    /// between reading the maximum and writing the key.
    pub fn at_policy_maximum(
        subject: UserId,
        name: &str,
        kind: KeyKind,
        scope: KeyScope,
    ) -> Result<Self> {
        Self::validated(subject, name, kind, scope, Expiry::PolicyMaximum)
    }

    /// Expire at the earlier of the subject's policy limit, any explicit expiry, and `deadline`.
    #[must_use]
    pub fn with_policy_deadline(mut self, deadline: DateTime) -> Self {
        let cutoff = match self.expiry {
            Expiry::At(Some(previous)) | Expiry::PolicyDeadline(previous) => deadline.min(previous),
            Expiry::At(None) | Expiry::PolicyMaximum => deadline,
        };
        self.expiry = Expiry::PolicyDeadline(cutoff);
        self
    }

    /// Apply restrictions to an MCP-only credential.
    pub fn with_mcp_access(mut self, access: McpAccess) -> Result<Self> {
        if self.scope != KeyScope::Mcp {
            return Err(Error::validation(
                "MCP restrictions require an MCP connection.",
            ));
        }
        self.access = access;
        Ok(self)
    }

    /// Restrict a finite-lifetime user RPC key to the intersection of these two nonempty
    /// allowlists. The subject's own access checks still apply inside each permitted method.
    pub fn with_rpc_allowlist(mut self, models: Vec<String>, methods: Vec<String>) -> Result<Self> {
        if self.scope != KeyScope::Rpc || matches!(self.expiry, Expiry::At(None)) {
            return Err(Error::validation(
                "Restricted RPC keys require the RPC audience and an expiry.",
            ));
        }
        if self.intake.is_some() {
            return Err(Error::validation(
                "Create-only authority cannot be widened.",
            ));
        }
        self.access = KeyAccess::new(false, Some(models), Some(methods))?;
        Ok(self)
    }

    /// Issue a create-only form integration using the subject’s own record access.
    pub fn with_intake(self, intake: erp_orm::IntakeAccess) -> Result<Self> {
        let models = intake.definition().fields.keys().cloned().collect();
        let mut request = self.with_rpc_allowlist(models, vec!["create".to_owned()])?;
        request.intake = Some(intake);
        Ok(request)
    }

    fn validated(
        subject: UserId,
        name: &str,
        kind: KeyKind,
        scope: KeyScope,
        expiry: Expiry,
    ) -> Result<Self> {
        if name.len() > 128 || name.trim().is_empty() {
            return Err(Error::validation(
                "name must be nonempty after trimming and at most 128 bytes",
            ));
        }
        let gated = match kind {
            KeyKind::User => None,
            KeyKind::Agent if scope == KeyScope::Mcp => None,
            KeyKind::Agent => Some("agent"),
            KeyKind::Service => Some("service"),
        };
        if let Some(kind) = gated {
            return Err(Error::new(
                ErrorKind::AccessDenied,
                format!("API keys of kind '{kind}' are not accepted until a later release"),
            ));
        }
        if scope == KeyScope::Mcp && kind != KeyKind::Agent {
            return Err(Error::validation(
                "scope mcp requires kind agent and capabilities none",
            ));
        }
        Ok(Self {
            scope,
            subject,
            name: name.into(),
            expiry,
            access: KeyAccess::default(),
            intake: None,
        })
    }
}
/// One-time result. Deliberately neither Debug, Display, Clone nor serializable.
/// Do not expose its secret before the caller's commit succeeds.
///
/// ```compile_fail
/// use erp_security::auth::apikey_store::IssuedApiKey;
/// fn cannot_print(key: IssuedApiKey) { println!("{key:?}"); }
/// ```
/// ```compile_fail
/// use erp_security::auth::apikey_store::IssuedApiKey;
/// fn cannot_clone(key: IssuedApiKey) { let _copy = key.clone(); }
/// ```
#[non_exhaustive]
pub struct IssuedApiKey {
    id: ApiKeyId,
    prefix: Box<str>,
    kid: i16,
    expiry: Option<DateTime>,
    secret: IssuedSecret,
}
impl IssuedApiKey {
    /// Persisted row id (only durable after commit).
    pub fn id(&self) -> ApiKeyId {
        self.id
    }
    /// Eight-character display fragment, never a credential.
    pub fn prefix(&self) -> &str {
        &self.prefix
    }
    /// Active digest key identifier.
    pub fn kid(&self) -> i16 {
        self.kid
    }
    /// Inclusive expiration in naive UTC; None is persistent.
    pub fn expiration_date(&self) -> Option<DateTime> {
        self.expiry
    }
    /// Consume this handle for the explicit one-time response after commit.
    /// The caller must protect and promptly drop the zeroizing returned secret.
    pub fn into_secret(self) -> IssuedSecret {
        self.secret
    }
}
/// Zeroizing credential returned only by consuming an issuance result. It has
/// no Debug, Display, Serialize or Clone implementation. Borrow explicitly for
/// the single response after commit, then drop; never log the returned text.
///
/// ```compile_fail
/// use erp_security::auth::apikey_store::IssuedSecret;
/// fn cannot_print(secret: IssuedSecret) { println!("{secret}"); }
/// ```
#[non_exhaustive]
pub struct IssuedSecret(GeneratedApiKey);
impl IssuedSecret {
    /// Borrow the credential for the committed one-time response.
    pub fn expose(&self) -> &str {
        self.0.expose()
    }
}

fn column<T: tokio_postgres::types::FromSqlOwned>(
    row: &tokio_postgres::Row,
    index: usize,
) -> Result<T> {
    row.try_get(index)
        .map_err(|e| Error::db(format!("a later release column {index}: {e}")).with_source(e))
}

/// Create a typed request inside a caller-owned transaction:
///
/// ```no_run
/// use erp_fields::DateTime;
/// use erp_orm::{Transaction, UserId};
/// use erp_security::auth::apikey::ApiKeyHasher;
/// use erp_security::auth::apikey_store::{issue, IssueRequest, IssuedApiKey, KeyKind, KeyScope};
/// async fn create(tx: &mut Transaction, hasher: &ApiKeyHasher, uid: UserId, expiry: DateTime)
///     -> erp_fields::Result<IssuedApiKey>
/// {
///     let request = IssueRequest::new(uid, "Integration", KeyKind::User, KeyScope::Rpc, Some(expiry))?;
///     issue(tx, hasher, &request).await
/// }
/// // Caller commits successfully before consuming/returning the secret.
/// ```
///
/// Issue a native user key in the caller's transaction. Pass the hasher belonging
/// to this tenant; rebuild it on database.secret rotation. All authoritative
/// state, limits and locks live in this tenant's PostgreSQL database.
///
/// The issuance is audited in the caller's transaction: `api_key.issued` is built from the
/// values the INSERT returned and written with the transaction's audit row, so it commits or
/// rolls back with the key. The transaction needs an `OperationIdentity` (RPC, the collector and
/// jobs attach one); without it the commit fails with an error and no key survives.
/// There is no unaudited issuance path.
///
/// # Errors
/// Validation for expiry/configuration, Access for inactive/missing subjects or
/// unauthorized delegation, Programming for a missing model, Database for missing
/// or incompatible private schema, and unchanged
/// database/Concurrency errors. Generate inside each retry attempt and release
/// the secret only after successful commit. No effects occur outside this tx.
pub async fn issue(
    tx: &mut Transaction,
    hasher: &ApiKeyHasher,
    request: &IssueRequest,
) -> Result<IssuedApiKey> {
    // A restricted key must never mint an unrestricted user credential, including
    // when a caller elevated its environment. Kind alone is not sufficient.
    let env = tx.env();
    if let Some(scope) = env.principal().scope()
        && (scope.read_only()
            || !matches!(scope.models(), erp_orm::ModelAllow::All)
            || !matches!(scope.methods(), erp_orm::MethodAllow::All))
    {
        return Err(Error::access(
            "Restricted principals cannot issue unrestricted API keys",
        ));
    }
    let caller = env.user_id();
    if !matches!(
        env.principal().kind(),
        PrincipalKind::System | PrincipalKind::User
    ) {
        return Err(Error::access(
            "API key issuance requires a user or core System principal",
        ));
    }
    // Flush caller-owned ORM changes before authoritative raw reads.
    tx.flush().await?;
    if tx.env().registry().model("res.users.apikeys").is_none() {
        return Err(Error::programming(
            "a later release requires res.users.apikeys model",
        ));
    }
    erp_orm::require_account_authority(tx, env.principal(), &[request.subject]).await?;
    // A real row version write is essential: a waiting RR transaction must fail
    // with 40001 rather than count keys through an older snapshot (D4 amendment).
    let fenced = tx
        .query(
            "UPDATE res_users SET id=id WHERE id=$1 AND active IS TRUE RETURNING id::int8",
            &[&request.subject.get()],
        )
        .await?;
    if fenced.is_empty() {
        return Err(Error::access("API key subject is missing or inactive"));
    }
    // Preserve subject -> key-table lock order during schema validation too.
    ensure_schema(tx).await?;
    let policy = tx
        .query(POLICY_SQL, &[&request.subject.get(), &caller.get()])
        .await?;
    let row = policy
        .first()
        .ok_or_else(|| Error::programming("a later release policy row missing"))?;
    let caller_active: bool = column(row, 0)?;
    let caller_system: bool = column(row, 1)?;
    let subject_system: bool = column(row, 2)?;
    if !caller_active {
        return Err(Error::access("API key creator is missing or inactive"));
    }
    if caller != request.subject && !caller_system {
        return Err(Error::access(
            "API key delegation requires base.group_system",
        ));
    }
    let maximum: Option<f64> = column(row, 3)?;
    let invalid: bool = column(row, 4)?;
    if invalid {
        return Err(Error::validation(
            "api_key_duration must be finite and nonnegative",
        ));
    }
    let now = DateTime::from_micros(column(row, 5)?);
    let count: i64 = column(row, 6)?;
    let limit: Option<String> = column(row, 7)?;
    let limit = programmatic_limit(limit.as_deref())?;
    let enabled: Option<String> = column(row, 8)?;
    let enabled = programmatic_enabled(enabled.as_deref())?;
    if !caller_system && !enabled {
        return Err(Error::user("Programmatic API keys are not enabled"));
    }
    if count >= i64::from(limit) {
        return Err(Error::user(format!(
            "Limit of {limit} API keys is reached for programmatic creation"
        )));
    }
    let expiry = request.expiry.resolve(now, maximum)?;
    // A named RPC credential always honors its subject's lifetime limit, including when
    // a system-group user operates the device. Existing personal and MCP policies still apply.
    let allow_custom_lifetime =
        subject_system && !(request.scope == KeyScope::Rpc && request.access.models.is_some());
    validate_expiry(expiry, now, allow_custom_lifetime, maximum)?;
    if let Some(intake) = &request.intake {
        for model in intake.definition().fields.keys() {
            let spec = tx
                .registry()
                .model(model)
                .ok_or_else(|| Error::validation("An intake model is unavailable."))?;
            if intake.fields_for(spec).is_none() {
                return Err(Error::validation(
                    "Intake fields must be writable scalar fields on the selected model.",
                ));
            }
        }
    }
    let secret = GeneratedApiKey::generate()?;
    let token = secret.token();
    let prefix: Box<str> = token.display_prefix().into();
    let digest = hasher.digest(&token);
    let expires = expiry;
    let rows = tx
        .query(
            INSERT_SQL,
            &[
                &request.name.as_ref(),
                &request.subject.get(),
                &caller.get(),
                &digest.bytes().as_slice(),
                &i32::from(digest.kid()),
                &prefix.as_ref(),
                &expires,
                &(request.scope == KeyScope::Mcp),
                &request.access.read_only,
                &request.access.models.as_ref().map(|v| serde_json::json!(v)),
                &request
                    .access
                    .methods
                    .as_ref()
                    .map(|v| serde_json::json!(v)),
                &request
                    .intake
                    .as_ref()
                    .map(|p| serde_json::json!(p.definition())),
            ],
        )
        .await?;
    let row = rows
        .first()
        .ok_or_else(|| Error::programming("a later release insert returned no row"))?;
    let id = ApiKeyId::new(column(row, 0)?).map_err(|error| {
        Error::programming("a later release insert returned an invalid key id").with_source(error)
    })?;
    if request.scope == KeyScope::Mcp && caller == request.subject {
        let companies = env
            .principal()
            .resolution()
            .all_companies()
            .iter()
            .map(|id| id.get())
            .collect::<Vec<_>>();
        tx.execute(
            "UPDATE res_users_apikeys SET mcp_companies=$2 WHERE id=$1",
            &[&id.get(), &companies],
        )
        .await?;
    }
    let owner = user_id(row, 1)?;
    let created_by = user_id(row, 2)?;
    let kind: String = column(row, 3)?;
    let route: String = column(row, 4)?;
    let read_only: bool = column(row, 5)?;
    let capabilities: String = column(row, 6)?;
    let stored_expiry: Option<DateTime> = column(row, 7)?;
    let count = |index| -> Result<Option<u16>> {
        column::<Option<i32>>(row, index)?
            .map(|v| u16::try_from(v).map_err(|_| Error::db("Invalid stored API key scope length")))
            .transpose()
    };
    // built from the stored row, never from the request.
    // Ids, closed enums, flags and the expiry only: no secret, digest, prefix or name.
    tx.audit_auth(AuthEvent::ApiKeyIssued(ApiKeyIssued::new(
        id,
        owner,
        created_by,
        match KeyKind::parse(&kind)? {
            KeyKind::User => erp_orm::KeyKind::User,
            KeyKind::Agent => erp_orm::KeyKind::Agent,
            KeyKind::Service => erp_orm::KeyKind::Service,
        },
        match KeyScope::parse(&route)? {
            KeyScope::Rpc => KeyRouteScope::Rpc,
            KeyScope::Mcp => KeyRouteScope::Mcp,
        },
        capabilities == "subject",
        read_only,
        stored_expiry.map(DateTime::micros),
        count(8)?,
        count(9)?,
    )))?;
    Ok(IssuedApiKey {
        id,
        prefix,
        kid: digest.kid(),
        expiry,
        secret: IssuedSecret(secret),
    })
}

fn user_id(row: &tokio_postgres::Row, i: usize) -> Result<UserId> {
    UserId::new(column(row, i)?).map_err(|error| {
        Error::programming("a later release insert returned an invalid user id").with_source(error)
    })
}

fn validate_expiry(
    expiry: Option<DateTime>,
    now: DateTime,
    system: bool,
    maximum: Option<f64>,
) -> Result<()> {
    let Some(expiry) = expiry else {
        return if system {
            Ok(())
        } else {
            Err(Error::validation(
                "The API key must have an expiration date",
            ))
        };
    };
    if expiry <= now {
        return Err(Error::validation(
            "You cannot set an expiration date in the past.",
        ));
    }
    if system {
        return Ok(());
    }
    let (days, limit) = expiry_limit(now, maximum)?;
    if expiry.micros() > limit {
        return Err(Error::validation(format!(
            "You cannot exceed {days:?} days."
        )));
    }
    Ok(())
}

/// The allowed lifetime in days (an absent or zero maximum is one day) and the latest allowed
/// expiry in microseconds.
fn expiry_limit(now: DateTime, maximum: Option<f64>) -> Result<(f64, i64)> {
    let days = match maximum {
        None | Some(0.0) => 1.0,
        Some(days) => days,
    };
    if !days.is_finite() || days < 0.0 {
        return Err(Error::validation(
            "api_key_duration must be finite and nonnegative",
        ));
    }
    let micros = days * MICROS_PER_DAY;
    if !micros.is_finite() || micros >= i64::MAX as f64 {
        return Err(Error::validation(
            "api_key_duration exceeds timestamp range",
        ));
    }
    let limit = now
        .micros()
        .checked_add(micros.round() as i64)
        .ok_or_else(|| Error::validation("api_key_duration exceeds timestamp range"))?;
    Ok((days, limit))
}

/// The latest allowed expiry, cut to a whole second.
pub(super) fn policy_maximum(now: DateTime, maximum: Option<f64>) -> Result<DateTime> {
    let (_, limit) = expiry_limit(now, maximum)?;
    Ok(DateTime::from_micros(
        limit - limit.rem_euclid(MICROS_PER_SECOND),
    ))
}

const MICROS_PER_DAY: f64 = 86_400_000_000.0;
const MICROS_PER_SECOND: i64 = 1_000_000;

const INSERT_SQL: &str = "INSERT INTO res_users_apikeys
(name,user_id,created_by,kind,scope,digest,digest_kid,prefix,models,methods,
 read_only,capabilities,expiration_date,create_date,intake_policy)
VALUES($1,$2,$3,CASE WHEN $8::bool THEN 'agent' ELSE 'user' END,
       CASE WHEN $8 THEN 'mcp' ELSE 'rpc' END,$4,$5,$6,$10::jsonb,$11::jsonb,$9::bool,
       CASE WHEN $8 THEN 'none' ELSE 'subject' END,
       $7::timestamp,now() AT TIME ZONE 'utc',$12::jsonb) RETURNING id::int8, user_id::int8, created_by::int8, kind, scope, read_only,
 capabilities, expiration_date, jsonb_array_length(models), jsonb_array_length(methods)";

pub(super) const POLICY_SQL: &str = r#"
WITH RECURSIVE effective(uid,gid) AS (
 SELECT uid,gid FROM res_groups_users_rel WHERE uid IN ($1,$2)
 UNION
 SELECT e.uid,r.hid FROM effective e JOIN res_groups_implied_rel r ON r.gid=e.gid
), system_group AS (
 SELECT res_id FROM ir_model_data WHERE module='base' AND name='group_system' AND model='res.groups'
), durations AS (SELECT g.api_key_duration FROM effective e JOIN res_groups g ON g.id=e.gid WHERE e.uid=$1)
SELECT EXISTS(SELECT FROM res_users WHERE id=$2 AND active IS TRUE),
 EXISTS(SELECT FROM effective WHERE uid=$2 AND gid IN (SELECT res_id FROM system_group)),
 EXISTS(SELECT FROM effective WHERE uid=$1 AND gid IN (SELECT res_id FROM system_group)),
 (SELECT max(api_key_duration) FROM durations),
 EXISTS(SELECT FROM durations WHERE api_key_duration<0 OR api_key_duration IN ('NaN'::float8,'Infinity'::float8,'-Infinity'::float8)),
 (extract(epoch FROM now())*1000000)::int8,
 (SELECT count(*) FROM res_users_apikeys WHERE user_id=$1 AND (expiration_date IS NULL OR expiration_date>=now() AT TIME ZONE 'utc')),
 -- An absent row, NULL or empty text is the declared default and returns SQL
 -- NULL. Oversized values use an unparseable sentinel so they fail loudly, with bounded
 -- client allocation.
 (SELECT CASE WHEN value IS NULL OR value='' THEN NULL WHEN octet_length(value)>64 THEN 'invalid' ELSE value END FROM ir_config_parameter WHERE key='base.programmatic_api_keys_limit'),
 (SELECT CASE WHEN value IS NULL OR value='' THEN NULL WHEN octet_length(value)>128 THEN 'invalid' ELSE value END FROM ir_config_parameter WHERE key='base.enable_programmatic_api_keys')
"#;

async fn ensure_schema(tx: &mut Transaction) -> Result<()> {
    tx.batch(super::schema::API_KEY_REQUIRE_SCHEMA_DDL).await?;
    Ok(())
}

/// The per-user cap, parsed as its declaration parses it (`base` `system_parameters.rs`: trimmed
/// whole number from 1 to `u32::MAX`, default 10), so a value the System Parameters form accepts
/// is never refused here (review cycle 16 Rust S3).
fn programmatic_limit(limit: Option<&str>) -> Result<u32> {
    let Some(limit) = limit.filter(|text| !text.is_empty()) else {
        return Ok(10);
    };
    limit
        .trim()
        .parse::<i64>()
        .ok()
        .and_then(|parsed| u32::try_from(parsed).ok())
        .filter(|parsed| *parsed > 0)
        .ok_or_else(|| {
            Error::validation("base.programmatic_api_keys_limit must be a positive 32-bit integer")
        })
}

/// The switch, parsed as its declaration parses it; absent or empty is the default (off).
pub(super) fn programmatic_enabled(enabled: Option<&str>) -> Result<bool> {
    let enabled = enabled.filter(|text| !text.is_empty());
    match enabled
        .map(str::trim)
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        None => Ok(false),
        Some("y" | "yes" | "1" | "true" | "t" | "on") => Ok(true),
        Some("n" | "no" | "0" | "false" | "f" | "off") => Ok(false),
        Some(_) => Err(Error::validation(
            "base.enable_programmatic_api_keys must be a boolean",
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn policy_parameters_parse_as_their_declarations() {
        assert_eq!(programmatic_limit(None).unwrap(), 10);
        assert_eq!(programmatic_limit(Some("")).unwrap(), 10);
        assert_eq!(programmatic_limit(Some(" +3 ")).unwrap(), 3);
        assert_eq!(programmatic_limit(Some("4294967295")).unwrap(), u32::MAX);
        for bad in ["0", "-1", "4294967296", "bad", " "] {
            assert!(programmatic_limit(Some(bad)).is_err(), "{bad:?}");
        }
        assert!(!programmatic_enabled(None).unwrap());
        assert!(!programmatic_enabled(Some("")).unwrap());
        assert!(programmatic_enabled(Some(" True ")).unwrap());
        assert!(programmatic_enabled(Some(" ")).is_err());
    }
    #[test]
    fn rpc_allowlists_require_finite_user_credentials_and_exact_names() -> Result<()> {
        let user = UserId::new(7)?;
        let bounded =
            || IssueRequest::at_policy_maximum(user, "register", KeyKind::User, KeyScope::Rpc);
        let models = || vec!["pos.session".to_owned()];
        let methods = || vec!["enqueue_replay_v1".to_owned()];
        let (allowed_models, allowed_methods, read_only) = bounded()?
            .with_rpc_allowlist(models(), methods())?
            .access
            .into_authority()?;
        assert!(
            allowed_models.allows("pos.session") && allowed_methods.allows("enqueue_replay_v1")
        );
        assert!(!allowed_models.allows("res.users") && !allowed_methods.allows("create"));
        assert!(!read_only);
        for (models, methods) in [
            (vec![], methods()),
            (models(), vec![]),
            (models(), vec!["*".to_owned()]),
            (vec!["pos.*".to_owned()], methods()),
        ] {
            assert!(bounded()?.with_rpc_allowlist(models, methods).is_err());
        }
        assert!(
            IssueRequest::new(user, "native", KeyKind::User, KeyScope::Rpc, None)?
                .with_rpc_allowlist(models(), methods())
                .is_err()
        );
        assert!(
            IssueRequest::at_policy_maximum(user, "mcp", KeyKind::Agent, KeyScope::Mcp)?
                .with_rpc_allowlist(models(), methods())
                .is_err()
        );
        Ok(())
    }

    #[test]
    fn policy_deadline_takes_the_earliest_bound() -> Result<()> {
        let user = UserId::new(7)?;
        let now = DateTime::from_micros(1_700_000_000_000_000);
        let soon = DateTime::from_micros(now.micros() + 3_600_000_000);
        let later = DateTime::from_micros(now.micros() + 2 * MICROS_PER_DAY as i64);
        let maximum = policy_maximum(now, None)?;
        let req = IssueRequest::at_policy_maximum(user, "register", KeyKind::User, KeyScope::Rpc)?;
        assert_eq!(
            req.with_policy_deadline(later).expiry.resolve(now, None)?,
            Some(maximum)
        );
        let req = IssueRequest::new(user, "register", KeyKind::User, KeyScope::Rpc, Some(soon))?;
        assert_eq!(
            req.with_policy_deadline(later).expiry.resolve(now, None)?,
            Some(soon)
        );
        let req = IssueRequest::at_policy_maximum(user, "register", KeyKind::User, KeyScope::Rpc)?;
        assert_eq!(
            req.with_policy_deadline(soon)
                .with_policy_deadline(later)
                .expiry
                .resolve(now, None)?,
            Some(soon)
        );
        Ok(())
    }

    #[test]
    fn expiry_arithmetic_never_overflows() {
        let e = validate_expiry(
            Some(DateTime::from_micros(i64::MAX)),
            DateTime::from_micros(i64::MAX - 1),
            false,
            Some(1.0),
        )
        .unwrap_err();
        assert_eq!(e.kind(), ErrorKind::Validation);
        assert_eq!(e.to_string(), "api_key_duration exceeds timestamp range");
    }
    #[test]
    fn policy_maximum_is_the_limit_cut_to_a_whole_second() {
        let now = DateTime::from_micros(1_700_000_000_123_456);
        for (maximum, days) in [(None, 1.0), (Some(0.0), 1.0), (Some(2.5), 2.5)] {
            let limit = now.micros() + (days * MICROS_PER_DAY) as i64;
            let expiry = policy_maximum(now, maximum).unwrap();
            assert_eq!(expiry.micros(), limit - limit.rem_euclid(1_000_000));
            validate_expiry(Some(expiry), now, false, maximum).unwrap();
        }
        let e = policy_maximum(DateTime::from_micros(i64::MAX - 1), Some(1.0)).unwrap_err();
        assert_eq!(e.to_string(), "api_key_duration exceeds timestamp range");
        let e = policy_maximum(now, Some(f64::NAN)).unwrap_err();
        assert_eq!(
            e.to_string(),
            "api_key_duration must be finite and nonnegative"
        );
    }
}
