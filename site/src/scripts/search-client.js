/**
 * Search Client communicating with dedicated search Web Worker (ADR 0043 §4).
 *
 * Provides:
 * - Worker instantiation and message lifecycle management.
 * - Progressive search with initial primary-tier results followed by progressive body completion.
 * - Stale query cancellation on newer typing inputs.
 * - Debounce and client-side bounds check (256 chars, 16 tokens).
 * - Safe plain-text snippet rendering and memory fallback warning banner.
 *
 * Licence: MIT OR Apache-2.0
 */

import { requireShardsManifest, searchError, tokenizeQuery } from './search-engine.js';

export class DocSearchClient {
  /**
   * @param {object} options
   * @param {string} options.workerUrl
   * @param {string} options.lang
   * @param {string} options.version
   * @param {function} options.onResults
   * @param {function} [options.onWarning]
   * @param {function} [options.onError]
   */
  constructor(options) {
    this.workerUrl = options.workerUrl;
    this.lang = options.lang || 'en';
    this.version = options.version || 'next';
    this.onResults = options.onResults;
    this.onWarning = options.onWarning || (() => {});
    this.onError = options.onError || (() => {});

    this.worker = null;
    this.spawnError = null;
    this.currentQueryId = 0;
    this.isReady = false;
    this.initWorker();
  }

  initWorker() {
    try {
      this.worker = new Worker(this.workerUrl, { type: 'module' });
      this.worker.onmessage = (e) => this.handleWorkerMessage(e.data);
      this.worker.onerror = (err) => {
        this.onError({
          code: 'ERR_WORKER_CRASH',
          message: err.message || 'Search worker encountered an unhandled error',
        });
      };
    } catch (err) {
      this.spawnError = err.message || 'Failed to instantiate search Web Worker';
      this.onError({
        code: 'ERR_WORKER_SPAWN',
        message: this.spawnError,
      });
    }
  }

  /**
   * Initialize worker with primary tier and shards manifest.
   * Throws ERR_WORKER_UNAVAILABLE when the worker failed to start, and a TypeError
   * ERR_MISSING_BASE_URL when no baseUrl is given (the worker fetches `<baseUrl>/shards/<id>.json`).
   * @param {object} options
   * @param {object} options.primaryData
   * @param {object} options.shardsManifest
   * @param {string} options.baseUrl index directory for this lang/version, e.g. `/search/en/next`
   * @param {object} [options.initialShards]
   */
  init({ primaryData, shardsManifest, baseUrl, initialShards = {} }) {
    if (!this.worker) throw this._unavailableError();
    if (typeof baseUrl !== 'string' || baseUrl === '') {
      throw searchError(
        'ERR_MISSING_BASE_URL',
        `init requires a non-empty baseUrl string for loading body shards, got ${JSON.stringify(baseUrl)}`,
        TypeError
      );
    }
    requireShardsManifest(shardsManifest);
    // The worker cancels any in-flight query on init: start a new query generation so its
    // results are dropped, and wait for the next 'ready'.
    this.currentQueryId++;
    this.isReady = false;
    this.worker.postMessage({
      type: 'init',
      primaryData,
      shardsManifest,
      baseUrl,
      initialShards,
    });
  }

  _unavailableError() {
    return searchError(
      'ERR_WORKER_UNAVAILABLE',
      `search worker is not running (start failed: ${this.spawnError || 'worker was destroyed'})`
    );
  }

  /**
   * Handle messages received from the worker.
   * @param {object} msg
   */
  handleWorkerMessage(msg) {
    if (!msg || !msg.type) return;

    switch (msg.type) {
      case 'ready':
        this.isReady = true;
        break;

      case 'first_results':
        if (msg.queryId === this.currentQueryId) {
          this.onResults({
            stage: 'first_results',
            queryId: msg.queryId,
            results: msg.results,
            elapsedMs: msg.elapsedMs,
            hasMore: msg.hasMore,
          });
        }
        break;

      case 'final_results':
        if (msg.queryId === this.currentQueryId) {
          this.onResults({
            stage: 'final_results',
            queryId: msg.queryId,
            results: msg.results,
            totalElapsedMs: msg.totalElapsedMs,
            residentShards: msg.residentShards,
          });
        }
        break;

      case 'warning':
        if (msg.queryId === this.currentQueryId) {
          this.onWarning(msg.warning);
        }
        break;

      case 'error':
        // Errors without a queryId are session-level (init, unknown message): always forward them.
        if (msg.queryId === undefined || msg.queryId === this.currentQueryId) {
          this.onError(msg);
        }
        break;

      default:
        break;
    }
  }

  /**
   * Dispatches a search query to the worker.
   * Cancels prior query and enforces query length/token limits.
   * @param {string} query
   * @param {object} [filters]
   */
  search(query, filters = null) {
    if (!this.worker) {
      const err = this._unavailableError();
      this.onError({ code: err.code, message: err.message });
      return;
    }
    const trimmed = (query || '').trim();
    if (!trimmed) {
      this.currentQueryId++;
      this.onResults({
        stage: 'final_results',
        queryId: this.currentQueryId,
        results: [],
        totalElapsedMs: 0,
      });
      return;
    }

    // Same limits and tokenization as the worker's engine (one source of truth).
    try {
      tokenizeQuery(trimmed);
    } catch (err) {
      if (!err.code) throw err;
      this.onError({ code: err.code, message: err.message });
      return;
    }

    // Cancel prior search
    if (this.currentQueryId > 0 && this.worker) {
      this.worker.postMessage({
        type: 'cancel',
        queryId: this.currentQueryId,
      });
    }

    this.currentQueryId++;
    if (this.worker) {
      this.worker.postMessage({
        type: 'search',
        queryId: this.currentQueryId,
        query: trimmed,
        filters,
      });
    }
  }

  destroy() {
    if (this.worker) {
      this.worker.terminate();
      this.worker = null;
    }
  }
}
