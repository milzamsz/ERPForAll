// SPDX-License-Identifier: MIT OR Apache-2.0
//! FIFO admission before checkout for native writers that already know their
//! contention key. Database locks and whole-unit retries still protect other nodes.

use std::sync::{Arc, Mutex, PoisonError};

use rustc_hash::FxHashMap;
use tokio::sync::{Mutex as Queue, OwnedSemaphorePermit, Semaphore};

use erp_fields::{Error, ErrorKind};

pub(super) type Key = (&'static str, i64);

#[derive(Default)]
pub(super) struct Queues(Mutex<FxHashMap<Key, Writers>>);

#[derive(Default)]
struct Writers {
    queue: Arc<Queue<()>>,
    tickets: usize,
}

impl Queues {
    fn contended(&self) -> bool {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .values()
            .any(|writers| writers.tickets > 1)
    }

    pub(super) fn join(&self, key: Key) -> Ticket<'_> {
        let mut map = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let writers = map.entry(key).or_default();
        writers.tickets += 1;
        Ticket {
            queues: self,
            key,
            queue: Arc::clone(&writers.queue),
        }
    }
}

impl super::Transaction {
    /// Share capacity between independent full-history scans when native writers
    /// queue on the same key. Only read-only transactions on the primary wait.
    /// Hold the returned permit for one scan and never nest these waits.
    ///
    /// # Errors
    /// A wait past the transaction's lock timeout returns a lock error.
    pub async fn historical_scan_slot(
        &mut self,
    ) -> erp_fields::Result<Option<OwnedSemaphorePermit>> {
        if !self.intent().is_read()
            || self.route() != crate::route::Route::Primary
            || !self.shared.writers.contended()
        {
            return Ok(None);
        }
        let slots = self.shared.scan_slots.get_or_init(|| {
            // Leave a third of the CPU budget for writers and short queries.
            let cores = std::thread::available_parallelism().map_or(1, usize::from);
            Arc::new(Semaphore::new(cores - cores / 3))
        });
        wait_for_scan(slots, self.timeouts.lock()).await.map(Some)
    }
}

async fn wait_for_scan(
    slots: &Arc<Semaphore>,
    limit: std::time::Duration,
) -> erp_fields::Result<OwnedSemaphorePermit> {
    tokio::time::timeout(limit, Arc::clone(slots).acquire_owned())
        .await
        .map_err(|_| {
            Error::new(
                ErrorKind::Lock,
                "timed out waiting for a historical scan slot",
            )
        })?
        .map_err(|_| Error::internal("historical scan queue closed"))
}

pub(super) struct Ticket<'a> {
    queues: &'a Queues,
    key: Key,
    queue: Arc<Queue<()>>,
}

impl Ticket<'_> {
    pub(super) async fn wait(
        &self,
        limit: std::time::Duration,
    ) -> Result<tokio::sync::MutexGuard<'_, ()>, super::RunFailure> {
        tokio::time::timeout(limit, self.queue.lock())
            .await
            .map_err(|_| {
                let message = format!(
                    "timed out waiting for a writer on {} after {} ms",
                    self.key.0,
                    limit.as_millis()
                );
                super::RunFailure::new(
                    erp_fields::Error::new(erp_fields::ErrorKind::Lock, message),
                    0,
                    false,
                )
            })
    }
}

impl Drop for Ticket<'_> {
    fn drop(&mut self) {
        // Count tickets under the map lock. Concurrent drops still hold their
        // Arc fields until after Drop returns, so strong_count can overcount.
        let mut map = self.queues.0.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(writers) = map.get_mut(&self.key) {
            writers.tickets -= 1;
            if writers.tickets == 0 {
                map.remove(&self.key);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    #[allow(clippy::unwrap_used, reason = "test fixture")]
    async fn only_primary_reads_wait_for_contended_writers() {
        use crate::{BeginOptions, Orm, SUPERUSER_ID, route::Route};

        let registry = erp_registry::RegistryBuilder::new([&erp_registry::BASE_ADDON])
            .build()
            .unwrap();
        let config = std::env::var("DATABASE_URL").unwrap().parse().unwrap();
        let pool = crate::pool::create_pool(config, 2).unwrap();
        let orm = Orm::builder(Arc::new(registry), pool).build().unwrap();
        let mut tx = orm
            .begin_opts(BeginOptions::new(SUPERUSER_ID).read_only("test.read"))
            .await
            .unwrap();
        let _first = orm.shared.writers.join(("test", 1));
        assert!(tx.historical_scan_slot().await.unwrap().is_none());
        let second = orm.shared.writers.join(("test", 1));
        assert!(tx.historical_scan_slot().await.unwrap().is_some());
        tx.route = Route::ReadPool;
        assert!(tx.historical_scan_slot().await.unwrap().is_none());
        tx.route = Route::Primary;
        let mut write = orm.begin(SUPERUSER_ID).await.unwrap();
        assert!(write.historical_scan_slot().await.unwrap().is_none());
        drop(second);
        assert!(tx.historical_scan_slot().await.unwrap().is_none());
        write.rollback().await.unwrap();
        tx.rollback().await.unwrap();
    }

    #[tokio::test]
    async fn scan_slots_bound_waits_and_recover_after_cancellation() {
        let queues = Queues::default();
        let _first = queues.join(("test", 1));
        let _separate = queues.join(("test", 2));
        assert!(!queues.contended());
        let second = queues.join(("test", 1));
        assert!(queues.contended());
        let slots = Arc::new(Semaphore::new(1));
        let limit = std::time::Duration::from_millis(10);
        let lease = wait_for_scan(&slots, limit).await;
        assert!(lease.is_ok());
        assert!(
            matches!(wait_for_scan(&slots, limit).await, Err(e) if e.kind() == ErrorKind::Lock)
        );
        drop(lease);
        assert!(wait_for_scan(&slots, limit).await.is_ok());
        drop(second);
        assert!(!queues.contended());
    }

    #[test]
    fn concurrent_departures_retire_only_the_last_ticket() {
        let queues = Queues::default();
        let key = ("test", 1);
        let first = queues.join(key);
        let others: Vec<_> = (0..8).map(|_| queues.join(key)).collect();
        assert!(Arc::ptr_eq(&first.queue, &others[0].queue));
        drop(first);
        assert!(Arc::ptr_eq(&others[0].queue, &queues.join(key).queue));
        let barrier = std::sync::Barrier::new(others.len());
        std::thread::scope(|scope| {
            for other in others {
                let barrier = &barrier;
                scope.spawn(move || {
                    barrier.wait();
                    drop(other);
                });
            }
        });
        assert!(
            queues
                .0
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .is_empty()
        );
    }
}
