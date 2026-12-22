// SPDX-License-Identifier: MIT OR Apache-2.0
//! Admit a retry before its first snapshot. Waiting in the original transaction cannot
//! make a row committed by a competing writer visible at REPEATABLE READ.

use std::error::Error as StdError;
use std::sync::Arc;

use erp_fields::{Condition, Error, Result};

use super::{BeginOptions, CredentialOptions, Transaction};

#[derive(Clone, Debug)]
pub(super) struct RetryLocks {
    keys: Vec<i64>,
    wait_ms: i64,
    timeout: String,
}

#[derive(Debug)]
struct Conflict {
    locks: Arc<RetryLocks>,
    cause: Error,
}

impl std::fmt::Display for Conflict {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.cause.fmt(f)
    }
}

impl StdError for Conflict {
    fn source(&self) -> Option<&(dyn StdError + 'static)> {
        self.cause.source()
    }
}

impl BeginOptions {
    /// Carry the conflicting writer's locks into the next attempt of this same unit.
    /// Does not make the error retryable or change the retry budget.
    pub fn retry_after(mut self, error: &Error) -> Self {
        self.retry_locks = error
            .source()
            .and_then(|cause| cause.downcast_ref::<Conflict>())
            .map(|conflict| Arc::clone(&conflict.locks));
        self
    }
}

impl CredentialOptions {
    /// Apply the same retry admission before the credential resolver takes a snapshot.
    pub fn retry_after(self, error: &Error) -> Self {
        Self(self.0.retry_after(error))
    }
}

impl Transaction {
    /// True only for errors carrying a trusted retry queue. The runner can join
    /// that queue immediately instead of competing again after a random delay.
    pub fn has_retry_locks(error: &Error) -> bool {
        error.source().is_some_and(|cause| cause.is::<Conflict>())
    }

    /// Annotate a serialization failure with the bigint advisory
    /// locks protecting the conflicting rows. Every allocating writer must acquire
    /// these transaction locks in ascending order before touching the rows.
    /// The wait is bounded per lock. Zero would silently disable the server limit.
    /// Only the caller's ordinary whole-transaction retry can consume this hint.
    #[must_use]
    pub fn retry_with_locks(
        error: Error,
        mut keys: Vec<i64>,
        wait_ms: i64,
        timeout: String,
    ) -> Error {
        if error.sqlstate() != Some("40001") || keys.is_empty() {
            return error;
        }
        if !(1..=i64::from(i32::MAX)).contains(&wait_ms) {
            return Error::programming(
                "retry lock wait must be a positive PostgreSQL millisecond limit",
            );
        }
        keys.sort_unstable();
        keys.dedup();
        error.clone().with_source(Conflict {
            locks: Arc::new(RetryLocks {
                keys,
                wait_ms,
                timeout,
            }),
            cause: error,
        })
    }

    /// Acquire on this backend before BEGIN, then transfer ownership to the real
    /// transaction in its opening batch. Only integer literals enter the SQL.
    /// State::Beginning detaches the session on cancellation. A partial acquisition
    /// must also detach on error since rolling back cannot release session locks.
    pub(super) async fn admit_retry(&mut self, locks: &RetryLocks) -> Result<String> {
        let keys = locks
            .keys
            .iter()
            .map(i64::to_string)
            .collect::<Vec<_>>()
            .join(",");
        let rows = format!("FROM pg_catalog.unnest(ARRAY[{keys}]::bigint[]) AS q(k)");
        let sql = format!(
            "BEGIN; {}; SET LOCAL lock_timeout = {}; \
             SELECT pg_catalog.pg_advisory_lock(k) {rows}; COMMIT",
            self.timeouts.set_local_sql(),
            locks.wait_ms,
        );
        if let Err(e) = self.conn()?.batch_execute(&sql).await {
            let error = self.statement_failed(e);
            self.release();
            if error.condition() == Some(Condition::LockTimeout) {
                return Err(Error::database(
                    error.kind(),
                    error.sqlstate().map(str::to_owned),
                    locks.timeout.clone(),
                    error,
                )
                .with_condition(Condition::LockTimeout));
            }
            return Err(error);
        }
        Ok(format!(
            "SELECT pg_catalog.pg_advisory_xact_lock(k) {rows}; \
             SELECT pg_catalog.pg_advisory_unlock(k) {rows}; "
        ))
    }
}
