/**
 * Dedicated Search Web Worker (ADR 0043 §4).
 *
 * Runs search queries in a separate thread:
 * - Operates under a strict 64 MiB memory ceiling.
 * - Primary tier (titles, headings, identifiers) remains resident.
 * - Secondary body shards loaded on-demand with 2-shard LRU cache eviction.
 * - Unfiltered whole-corpus queries stream shards sequentially.
 * - Two-stage progressive evaluation: first results <=1s, progressive body completion <=1.5s / 2.5s.
 * - Automatic cancellation of stale queries when newer query arrives.
 *
 * Licence: MIT OR Apache-2.0
 */

import { createWorkerSession, workerErrorMessage } from './search-engine.js';

// One session per init: the engine plus a loader that captured that init's baseUrl and manifest
// (shard ids are validated against both by fetchShard before any URL is built).
let session = null;
let activeQueryId = 0;
let activeAbort = null;

function abortActive() {
  if (activeAbort) activeAbort.abort();
  activeAbort = null;
}

/**
 * Handle incoming messages from the main UI thread.
 */
self.onmessage = async function (e) {
  const msg = e.data;
  if (!msg || !msg.type) return;

  switch (msg.type) {
    case 'init': {
      // A re-init cancels any in-flight query of the previous session.
      activeQueryId = 0;
      abortActive();
      try {
        session = createWorkerSession(msg);
        self.postMessage({ type: 'ready', status: 'initialized' });
      } catch (err) {
        session = null;
        self.postMessage(workerErrorMessage(err, 'ERR_INIT_FAILED'));
      }
      break;
    }

    case 'search': {
      const { queryId, query, filters } = msg;
      abortActive();
      activeQueryId = queryId;

      if (!session) {
        self.postMessage({
          type: 'error',
          queryId,
          code: 'ERR_NOT_INITIALIZED',
          message: 'ERR_NOT_INITIALIZED: search engine is not initialized (no successful init)',
        });
        return;
      }

      const { engine, loadShard: sessionLoad } = session;
      const controller = new AbortController();
      activeAbort = controller;
      try {
        const isCancelled = () => activeQueryId !== queryId; // Stale query cancellation
        // Stage 1 is posted from the resident primary tier; stage 2 streams body shards one at a
        // time through the bounded LRU, loading evicted shards again.
        const result = await engine.searchProgressiveStreaming(query, filters, {
          loadShard: (shardId) => sessionLoad(shardId, controller.signal),
          isCancelled,
          onFirstResults: (first) => {
            self.postMessage({
              type: 'first_results',
              queryId,
              results: first.results,
              elapsedMs: first.elapsedMs,
              hasMore: first.pendingShards > 0,
            });
          },
        });
        if (result.cancelled || isCancelled()) return;

        if (result.warning) {
          self.postMessage({
            type: 'warning',
            queryId,
            warning: result.warning,
          });
          return;
        }

        self.postMessage({
          type: 'final_results',
          queryId,
          results: result.finalResults,
          totalElapsedMs: result.totalElapsedMs,
          residentShards: result.residentShards,
        });
      } catch (err) {
        if (activeQueryId === queryId) {
          self.postMessage(workerErrorMessage(err, 'ERR_QUERY_EXECUTION', queryId));
        }
      } finally {
        if (activeAbort === controller) activeAbort = null;
      }
      break;
    }

    case 'cancel': {
      if (msg.queryId === activeQueryId) {
        activeQueryId = 0;
        abortActive();
      }
      break;
    }

    default:
      self.postMessage({
        type: 'error',
        code: 'ERR_UNKNOWN_MESSAGE',
        message: `Unknown worker message type: "${msg.type}"`,
      });
      break;
  }
};
