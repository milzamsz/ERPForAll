//! Explicit database fixtures for tests that install the `base` addon's schema.
//!
//! Currency fixtures insert a fresh row. Access fixtures open a transaction against a writable
//! audit store and record changes under its own operation identity.

use erp_fields::{Error, Result};
use erp_orm::audit::AuditStoreState;
use erp_orm::{BeginOptions, OperationIdentity, Orm, SUPERUSER_ID, Transaction, UserId};
use tokio_postgres::Client;

/// Generate a fresh password for a throwaway account. Keep it in the fixture and reuse it
/// for sign-in. Do not include it in assertion messages.
///
/// # Panics
/// Fails the test if the operating system cannot provide randomness.
#[allow(
    clippy::expect_used,
    reason = "fixtures cannot proceed without OS randomness"
)]
pub fn password() -> String {
    let mut bytes = [0_u8; 16];
    getrandom::fill(&mut bytes).expect("OS randomness for a test credential");
    format!("{:032x}", u128::from_ne_bytes(bytes))
}

const CURRENCY_SQL: &str = "INSERT INTO res_currency (name, symbol, rounding, active) \
    VALUES ('USD', '$', 0.01, true) RETURNING id::int8";

/// Insert the USD fixture with its sequence-generated id using a PostgreSQL client.
///
/// The caller must have installed the base currency schema and must use the returned id for
/// company foreign keys. Call once per fixture; an existing USD is an error.
///
/// # Errors
/// Returns the database error on insertion failure or the driver error on id decoding failure.
///
/// ```no_run
/// # async fn example(client: &tokio_postgres::Client) -> Result<(), tokio_postgres::Error> {
/// let currency_id = erp_testkit::fixtures::seed_currency(client).await?;
/// client.execute(
///     "INSERT INTO res_company (tz, name, currency_id) VALUES ('UTC', 'Test', $1)",
///     &[&currency_id],
/// ).await?;
/// # Ok(())
/// # }
/// ```
pub async fn seed_currency(client: &Client) -> std::result::Result<i64, tokio_postgres::Error> {
    client.query_one(CURRENCY_SQL, &[]).await?.try_get(0)
}

/// Insert the same fixture as [`seed_currency`] within an ORM transaction.
///
/// # Errors
/// Propagates the transaction's database error. Returns `Programming` if the insertion does
/// not return exactly one row, or `Database` with the driver source if the id cannot be decoded.
///
/// ```no_run
/// # async fn example(tx: &mut erp_orm::Transaction) -> erp_fields::Result<()> {
/// let currency_id = erp_testkit::fixtures::seed_currency_in(tx).await?;
/// tx.execute(
///     "INSERT INTO res_company (tz, name, currency_id) VALUES ('UTC', 'Test', $1)",
///     &[&currency_id],
/// ).await?;
/// # Ok(())
/// # }
/// ```
pub async fn seed_currency_in(tx: &mut Transaction) -> Result<i64> {
    let rows = tx.query(CURRENCY_SQL, &[]).await?;
    let [row] = rows.as_slice() else {
        return Err(Error::programming(
            "currency fixture insertion must return exactly one id",
        ));
    };
    row.try_get(0)
        .map_err(|source| Error::db("cannot decode currency fixture id").with_source(source))
}

/// Start a fixture transaction that creates or changes access rules or group membership.
/// Installed-addon suites use owner pools, like a freshly installed server after it publishes
/// its grants. The audit table is committed separately so a fixture rollback cannot remove it.
///
/// # Errors
/// Returns the schema, readiness, identity or transaction error.
pub async fn begin_audited_fixture(orm: &Orm, user: UserId) -> Result<Transaction> {
    begin_audited_fixture_with(orm, BeginOptions::new(user)).await
}

/// Open an audited fixture transaction with explicit company, context or other begin options.
///
/// # Errors
/// Returns the schema, readiness, identity or transaction error.
pub async fn begin_audited_fixture_with(orm: &Orm, options: BeginOptions) -> Result<Transaction> {
    if !orm.audit_store_state().allows_writes() {
        let mut state = orm.check_audit_store().await?;
        if state == AuditStoreState::NotInstalled {
            let mut setup = orm.begin(SUPERUSER_ID).await?;
            setup.install_audit_schema().await?;
            setup.commit().await?;
            drop(setup);
            state = orm.check_audit_store().await?;
        }
        if !state.allows_writes() {
            return Err(Error::programming(format!(
                "Access fixture needs a writable audit store: {}",
                state.describe()
            )));
        }
    }
    orm.begin_opts(options.operation_identity(OperationIdentity::generate()?))
        .await
}

#[test]
fn fixture_passwords_are_fresh_and_safe_for_password_files() {
    let first = password();
    assert!(first != password());
    assert!(first.len() == 32 && first.bytes().all(|b| b.is_ascii_hexdigit()));
}
