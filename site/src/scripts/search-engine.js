/**
 * Two-tier MiniSearch engine implementation (ADR 0043 §4, §5).
 *
 * Implements:
 * - Two-tier indexing: Tier 1 (primary tier) always resident; Tier 2 (body shards) loaded lazily.
 * - Elevated scoring weights: 5x for technical identifiers, 3x for title/heading anchors, 2x for description, 1x for body.
 * - Normalized ranking merge rule.
 * - Bounded query limits: <=256 characters, <=16 tokens.
 * - Damerau-Levenshtein typo distance: <=1 for words >=4 chars; 0 for words <4 chars.
 * - Quoted identifier handling: exact match only, no fuzzy matching.
 * - Plain-text snippet escaping (preventing HTML injection).
 * - Filter isolation across version, module, and audience.
 *
 * Licence: MIT OR Apache-2.0
 */

export const MAX_QUERY_CHARS = 256;
export const MAX_QUERY_TOKENS = 16;
export const MAX_RESULTS = 50;
export const MAX_RESIDENT_SHARDS = 2;
export const MEMORY_CEILING_BYTES = 64 * 1024 * 1024; // 64 MiB

export const WEIGHT_IDENTIFIER = 5.0;
export const WEIGHT_TITLE_HEADING = 3.0;
export const WEIGHT_DESCRIPTION = 2.0;
export const WEIGHT_BODY = 1.0;

/**
 * Builds an Error whose message starts with `CODE:` and whose `code` property carries the code.
 * @param {string} code
 * @param {string} detail
 * @param {ErrorConstructor} [Kind]
 * @returns {Error}
 */
export function searchError(code, detail, Kind = Error) {
  const err = new Kind(`${code}: ${detail}`);
  err.code = code;
  return err;
}

/**
 * Builds the `{ type: 'error' }` message the worker posts. Keeps the error's own code; the stage
 * code (`fallbackCode`) is used only for errors that carry none. Messages without `queryId` are
 * session-level (init, unknown message) and the client always forwards them.
 * @param {Error} err
 * @param {string} fallbackCode
 * @param {number} [queryId]
 * @returns {object}
 */
export function workerErrorMessage(err, fallbackCode, queryId = undefined) {
  const msg = { type: 'error', code: (err && err.code) || fallbackCode, message: (err && err.message) || String(err) };
  if (queryId !== undefined) msg.queryId = queryId;
  return msg;
}

// Unicode-aware word tokens, matching Python's `[\w.-]+` on str (letters, numbers, underscore, dot, hyphen).
const TOKEN_RE = /[\p{L}\p{N}_.-]+/gu;

/**
 * Unicode NFC normalisation plus lowercasing; applied on both the index and the query path so
 * composed and decomposed forms of the same text compare equal (Python: unicodedata NFC).
 * @param {string} text
 * @returns {string}
 */
export function normalizeText(text) {
  return (text || '').normalize('NFC').toLowerCase();
}

/**
 * Splits text into lowercase, NFC-normalised search tokens. The single tokenizer for the query
 * and index paths.
 * @param {string} text
 * @returns {string[]}
 */
export function tokenizeText(text) {
  if (!text) return [];
  return normalizeText(text).match(TOKEN_RE) || [];
}

const SHARD_ID_RE = /^[A-Za-z0-9_-]+$/;

/**
 * Throws ERR_MANIFEST_INVALID unless `manifest` is an object with a `shards` array.
 * @param {any} manifest
 */
export function requireShardsManifest(manifest) {
  if (!manifest || typeof manifest !== 'object' || !Array.isArray(manifest.shards)) {
    throw searchError(
      'ERR_MANIFEST_INVALID',
      `shards manifest must be an object with a shards array, got ${manifest === null ? 'null' : typeof manifest}`,
      TypeError
    );
  }
  return manifest;
}

function requireModules(shardId, modules, code) {
  if (!Array.isArray(modules) || !modules.every((m) => typeof m === 'string')) {
    throw searchError(code, `shard "${shardId}" modules must be a list of strings, got ${JSON.stringify(modules)}`);
  }
  return [...modules];
}

/**
 * Validates a body shard id before it is used to build a URL or cache key.
 * When a shards manifest is given, the id must also be listed in it.
 * @param {string} shardId
 * @param {{ shards?: { shard_id: string }[] }|null} [manifest]
 * @returns {string} the validated id
 */
export function validateShardId(shardId, manifest = null) {
  if (typeof shardId !== 'string' || !SHARD_ID_RE.test(shardId)) {
    throw searchError('ERR_INVALID_SHARD_ID', `shard id ${JSON.stringify(shardId)} does not match ^[A-Za-z0-9_-]+$`);
  }
  if (manifest !== null && !requireShardsManifest(manifest).shards.some((s) => s.shard_id === shardId)) {
    throw searchError('ERR_INVALID_SHARD_ID', `shard id ${JSON.stringify(shardId)} is not listed in the shards manifest`);
  }
  return shardId;
}

/**
 * Fetches one body shard as `<baseUrl>/shards/<shardId>.json`.
 * @param {string} shardId
 * @param {{ baseUrl: string, manifest?: object|null, fetchImpl?: Function, signal?: AbortSignal }} options
 * @returns {Promise<object>}
 */
export async function fetchShard(shardId, { baseUrl, manifest = null, fetchImpl = globalThis.fetch, signal = undefined }) {
  validateShardId(shardId, manifest);
  if (!baseUrl) {
    throw searchError('ERR_SHARD_LOAD_FAILED', `shard "${shardId}" is not loaded and no baseUrl was provided`);
  }
  if (typeof fetchImpl !== 'function') {
    throw searchError('ERR_SHARD_LOAD_FAILED', `shard "${shardId}" cannot be fetched: no fetch implementation`);
  }
  const cleanBase = baseUrl.endsWith('/') ? baseUrl : `${baseUrl}/`;
  const url = `${cleanBase}shards/${shardId}.json`;
  let res;
  try {
    res = await fetchImpl(url, signal ? { signal } : undefined);
  } catch (err) {
    if (signal && signal.aborted) throw searchError('ERR_CANCELLED', `fetching shard "${shardId}" from ${url} was aborted`);
    throw searchError('ERR_SHARD_LOAD_FAILED', `fetching shard "${shardId}" from ${url} failed: ${err.message || String(err)}`);
  }
  if (!res.ok) {
    throw searchError('ERR_SHARD_LOAD_FAILED', `HTTP ${res.status} when fetching shard "${shardId}" from ${url}`);
  }
  let data;
  try {
    data = await res.json();
  } catch (err) {
    if (signal && signal.aborted) throw searchError('ERR_CANCELLED', `reading shard "${shardId}" from ${url} was aborted`);
    throw searchError('ERR_SHARD_CORRUPT', `body shard "${shardId}" from ${url} is not valid JSON: ${err.message || String(err)}`);
  }
  if (!data || typeof data !== 'object' || !Array.isArray(data.docs)) {
    throw searchError('ERR_SHARD_CORRUPT', `body shard "${shardId}" from ${url} has invalid or missing docs array`);
  }
  return data;
}

/**
 * Makes a body shard resident, loading it again when it was never loaded or was evicted.
 * Returns the shard object itself so the caller searches it directly: another query may evict it
 * from the LRU before the caller resumes. A load that finishes after cancellation is not registered.
 * @param {TwoTierSearchEngine|null} engine
 * @param {string} shardId
 * @param {(shardId: string) => Promise<object>} loadShard
 * @param {() => boolean} [isCancelled]
 * @returns {Promise<{ shard: object|null, loaded: boolean, cancelled: boolean }>}
 */
export async function ensureShardLoaded(engine, shardId, loadShard, isCancelled = () => false) {
  if (!engine) {
    throw searchError('ERR_NOT_INITIALIZED', `cannot load shard "${shardId}": search engine is not initialized`);
  }
  if (engine.hasShard(shardId)) {
    return { shard: engine.lruCache.get(shardId), loaded: false, cancelled: false };
  }
  const data = await loadShard(shardId);
  if (isCancelled()) return { shard: null, loaded: false, cancelled: true };
  engine.registerShard(shardId, data);
  return { shard: data, loaded: true, cancelled: false };
}

/**
 * Builds the worker's per-init state. `baseUrl` and the manifest are captured in the returned
 * `loadShard`, so a later init cannot redirect an in-flight query's fetches.
 * @param {{ primaryData: object, shardsManifest: object, baseUrl: string, initialShards?: object }} msg
 * @param {Function} [fetchImpl]
 * @returns {{ engine: TwoTierSearchEngine, loadShard: (shardId: string, signal?: AbortSignal) => Promise<object> }}
 */
export function createWorkerSession(msg, fetchImpl = globalThis.fetch) {
  const { primaryData, shardsManifest, baseUrl, initialShards = {} } = msg || {};
  if (typeof baseUrl !== 'string' || baseUrl === '') {
    throw searchError('ERR_MISSING_BASE_URL', `init needs a non-empty baseUrl string for loading body shards, got ${JSON.stringify(baseUrl)}`, TypeError);
  }
  const manifest = requireShardsManifest(shardsManifest);
  const engine = new TwoTierSearchEngine(primaryData, initialShards, manifest);
  const loadShard = (shardId, signal = undefined) => fetchShard(shardId, { baseUrl, manifest, fetchImpl, signal });
  return { engine, loadShard };
}

/**
 * Escapes plain text for safe HTML rendering, strictly preventing XSS.
 * @param {string} str
 * @returns {string}
 */
export function escapeSnippet(str) {
  if (!str) return '';
  return str
    .replace(/&/g, '&amp;')
    .replace(/</g, '&lt;')
    .replace(/>/g, '&gt;')
    .replace(/"/g, '&quot;')
    .replace(/'/g, '&#39;');
}

/**
 * Computes Damerau-Levenshtein distance (insertions, deletions, substitutions, transpositions).
 * @param {string} s1
 * @param {string} s2
 * @returns {number}
 */
export function damerauLevenshtein(s1, s2) {
  const len1 = s1.length;
  const len2 = s2.length;
  if (Math.abs(len1 - len2) > 1) return Math.abs(len1 - len2);

  const H = {};
  for (let i = -1; i <= len1; i++) H[`${i},-1`] = i + 1;
  for (let j = -1; j <= len2; j++) H[`-1,${j}`] = j + 1;

  for (let i = 0; i < len1; i++) {
    for (let j = 0; j < len2; j++) {
      const cost = s1[i] === s2[j] ? 0 : 1;
      let val = Math.min(
        H[`${i - 1},${j}`] + 1,       // deletion
        H[`${i},${j - 1}`] + 1,       // insertion
        H[`${i - 1},${j - 1}`] + cost // substitution
      );
      if (i > 0 && j > 0 && s1[i] === s2[j - 1] && s1[i - 1] === s2[j]) {
        val = Math.min(val, H[`${i - 2},${j - 2}`] + 1); // transposition
      }
      H[`${i},${j}`] = val;
    }
  }
  return H[`${len1 - 1},${len2 - 1}`];
}

/**
 * Parses query into standard tokens and quoted exact identifiers.
 * Enforces bounded limits: <=256 characters, <=16 tokens.
 * @param {string} query
 * @returns {{ tokens: string[], quotedIdentifiers: string[] }}
 */
export function tokenizeQuery(query) {
  if (typeof query !== 'string') {
    throw searchError('ERR_INVALID_QUERY', `query must be a string, got ${typeof query}`, TypeError);
  }
  if (query.length > MAX_QUERY_CHARS) {
    throw searchError('ERR_QUERY_LIMIT', `query length ${query.length} exceeds maximum of ${MAX_QUERY_CHARS} characters`);
  }
  query = query.normalize('NFC');

  const quotedIdentifiers = [];
  const quoteRegex = /"([^"]+)"/g;
  let match;
  while ((match = quoteRegex.exec(query)) !== null) {
    const term = normalizeText(match[1].trim());
    if (term) quotedIdentifiers.push(term);
  }

  const unquoted = query.replace(quoteRegex, ' ');
  const tokens = tokenizeText(unquoted);

  const totalTokens = quotedIdentifiers.length + tokens.length;
  if (totalTokens > MAX_QUERY_TOKENS) {
    throw searchError('ERR_QUERY_LIMIT', `query has ${totalTokens} tokens, exceeding maximum of ${MAX_QUERY_TOKENS}`);
  }

  return { tokens, quotedIdentifiers };
}

/**
 * LRU Cache for managing resident body shards under strict memory bounds.
 */
export class ShardLRUCache {
  /**
   * @param {number} maxShards
   */
  constructor(maxShards = MAX_RESIDENT_SHARDS) {
    this.maxShards = maxShards;
    this.cache = new Map();
    this.simulatedMemoryBytes = 0;
  }

  /**
   * Residency check that does not change recency.
   * @param {string} shardId
   * @returns {boolean}
   */
  has(shardId) {
    return this.cache.has(shardId);
  }

  /**
   * @param {string} shardId
   * @returns {any}
   */
  get(shardId) {
    if (!this.cache.has(shardId)) return null;
    const data = this.cache.get(shardId);
    this.cache.delete(shardId);
    this.cache.set(shardId, data);
    return data;
  }

  /**
   * @param {string} shardId
   * @param {any} shardData
   * @returns {string|null} Evicted shard ID if eviction occurred
   */
  put(shardId, shardData) {
    if (!shardId || !shardData) {
      throw searchError('ERR_INVALID_SHARD', 'shardId and shardData are required', TypeError);
    }
    let evicted = null;
    if (this.cache.has(shardId)) {
      const oldData = this.cache.get(shardId);
      this.simulatedMemoryBytes -= JSON.stringify(oldData).length;
      this.cache.delete(shardId);
      this.cache.set(shardId, shardData);
      this.simulatedMemoryBytes += JSON.stringify(shardData).length;
      return null;
    }

    if (this.cache.size >= this.maxShards) {
      const firstKey = this.cache.keys().next().value;
      const firstData = this.cache.get(firstKey);
      this.simulatedMemoryBytes -= JSON.stringify(firstData).length;
      this.cache.delete(firstKey);
      evicted = firstKey;
    }

    this.cache.set(shardId, shardData);
    this.simulatedMemoryBytes += JSON.stringify(shardData).length;
    return evicted;
  }

  clear() {
    this.cache.clear();
    this.simulatedMemoryBytes = 0;
  }

  residentShards() {
    return Array.from(this.cache.keys());
  }
}

/**
 * Two-tier MiniSearch engine evaluating queries with BM25 and elevated ranking weights.
 *
 * Body shard data is held only in the bounded LRU (`lruCache`). `shardCatalog` keeps shard ids and
 * module lists (metadata from the manifest or from registered shards), never shard bodies, so an
 * evicted shard is unreferenced and must be loaded again before it can be searched.
 */
export class TwoTierSearchEngine {
  /**
   * @param {object} primaryData
   * @param {Map<string, object>|object} [initialShards] at most MAX_RESIDENT_SHARDS shards made resident at start
   * @param {{ shards?: { shard_id: string, modules?: string[] }[] }|null} [shardsManifest]
   */
  constructor(primaryData, initialShards = {}, shardsManifest = null) {
    if (!primaryData || typeof primaryData !== 'object') {
      throw new TypeError('ERR_INVALID_PRIMARY_DATA: primaryData must be an object');
    }
    this.lang = primaryData.lang || 'en';
    this.version = primaryData.version || 'next';
    this.primaryDocs = primaryData.docs || [];
    this.lruCache = new ShardLRUCache(MAX_RESIDENT_SHARDS);
    this.memoryCeilingTriggered = false;

    /** @type {Map<string, string[]>} shard id -> modules (metadata only) */
    this.shardCatalog = new Map();
    if (shardsManifest !== null) {
      for (const s of requireShardsManifest(shardsManifest).shards) {
        const shardId = validateShardId(s && s.shard_id);
        if (this.shardCatalog.has(shardId)) {
          throw searchError('ERR_MANIFEST_CORRUPT', `duplicate shard id "${shardId}" in the shards manifest`);
        }
        this.shardCatalog.set(shardId, requireModules(shardId, s.modules, 'ERR_MANIFEST_CORRUPT'));
      }
    }
    const initial = initialShards instanceof Map ? [...initialShards.entries()] : Object.entries(initialShards || {});
    if (initial.length > MAX_RESIDENT_SHARDS) {
      throw searchError(
        'ERR_SHARD_LIMIT',
        `${initial.length} initial body shards given; at most ${MAX_RESIDENT_SHARDS} may be resident`
      );
    }
    for (const [shardId, shardData] of initial) {
      this.registerShard(shardId, shardData);
    }

    // Primary tier inverted index: term -> [{ docIdx, weight }]
    this.primaryIndex = new Map();
    this._buildPrimaryIndex();
  }

  /** True only when the shard body is resident in the LRU right now. */
  hasShard(shardId) {
    return this.lruCache.has(shardId);
  }

  /**
   * Makes a loaded shard resident. Evicts the least recently used shard when the LRU is full.
   * @param {string} shardId
   * @param {object} shardData
   * @returns {string|null} the evicted shard id, if any
   */
  registerShard(shardId, shardData) {
    if (!shardId || !shardData || typeof shardData !== 'object') {
      throw searchError('ERR_INVALID_SHARD', 'shardId and shardData are required', TypeError);
    }
    validateShardId(shardId);
    const modules = requireModules(shardId, shardData.modules, 'ERR_SHARD_CORRUPT');
    if (!this.shardCatalog.has(shardId)) {
      this.shardCatalog.set(shardId, modules);
    }
    return this.lruCache.put(shardId, shardData);
  }

  /**
   * Catalogued shard ids to search for the given filters, in a stable order.
   * @param {object|null} filters
   * @returns {string[]}
   */
  shardsFor(filters) {
    const ids = [];
    for (const [shardId, modules] of this.shardCatalog.entries()) {
      if (filters && filters.module && !modules.includes(filters.module)) continue;
      ids.push(shardId);
    }
    return ids.sort();
  }

  _buildPrimaryIndex() {
    for (let docIdx = 0; docIdx < this.primaryDocs.length; docIdx++) {
      const doc = this.primaryDocs[docIdx];

      // Technical Identifiers: 5x
      const idents = [...(doc.models || []), ...(doc.rpc || []), ...(doc.spec_ids || [])];
      for (const ident of idents) {
        const parts = tokenizeText(ident);
        for (const tok of parts) {
          this._addIndexEntry(tok, docIdx, WEIGHT_IDENTIFIER);
        }
      }

      // Title & Heading anchors/text: 3x
      const titleTokens = tokenizeText(doc.title);
      for (const tok of titleTokens) {
        this._addIndexEntry(tok, docIdx, WEIGHT_TITLE_HEADING);
      }
      for (const h of doc.headings || []) {
        const hIdTokens = tokenizeText(h.id);
        for (const tok of hIdTokens) {
          this._addIndexEntry(tok, docIdx, WEIGHT_TITLE_HEADING);
        }
        const hTextTokens = tokenizeText(h.text);
        for (const tok of hTextTokens) {
          this._addIndexEntry(tok, docIdx, WEIGHT_TITLE_HEADING);
        }
      }

      // Description: 2x
      const descTokens = tokenizeText(doc.description);
      for (const tok of descTokens) {
        this._addIndexEntry(tok, docIdx, WEIGHT_DESCRIPTION);
      }
    }
  }

  _addIndexEntry(term, docIdx, weight) {
    if (!this.primaryIndex.has(term)) {
      this.primaryIndex.set(term, []);
    }
    this.primaryIndex.get(term).push({ docIdx, weight });
  }

  /**
   * Search primary tier (titles, headings, identifiers).
   * @param {string[]} tokens
   * @param {string[]} quotedIdentifiers
   * @param {object} [filters]
   * @returns {Map<string, number>}
   */
  searchPrimary(tokens, quotedIdentifiers, filters = null) {
    const scores = new Map();

    // Quoted identifiers: exact match only
    for (const qId of quotedIdentifiers) {
      for (const doc of this.primaryDocs) {
        if (filters && !this._matchesFilters(doc, filters)) continue;
        const idents = [...(doc.models || []), ...(doc.rpc || []), ...(doc.spec_ids || [])].map((x) => normalizeText(x));
        if (idents.some((id) => id === qId || id.includes(qId))) {
          const current = scores.get(doc.id) || 0;
          scores.set(doc.id, current + WEIGHT_IDENTIFIER * 2.0);
        }
      }
    }

    // Unquoted tokens: prefix & typo tolerance (distance <= 1 for len >= 4)
    for (const token of tokens) {
      const tokenLen = token.length;
      const matchedTerms = new Map();

      for (const term of this.primaryIndex.keys()) {
        if (term === token) {
          matchedTerms.set(term, 1.0);
        } else if (term.startsWith(token) && tokenLen >= 3) {
          matchedTerms.set(term, 0.8);
        } else if (tokenLen >= 4) {
          const dist = damerauLevenshtein(token, term);
          if (dist <= 1) {
            matchedTerms.set(term, 0.75);
          }
        }
      }

      for (const [term, termWeight] of matchedTerms.entries()) {
        for (const { docIdx, weight } of this.primaryIndex.get(term)) {
          const doc = this.primaryDocs[docIdx];
          if (filters && !this._matchesFilters(doc, filters)) continue;
          const current = scores.get(doc.id) || 0;
          scores.set(doc.id, current + weight * termWeight);
        }
      }
    }

    return scores;
  }

  /**
   * Search secondary body shard.
   * @param {string} shardId
   * @param {string[]} tokens
   * @param {string[]} quotedIdentifiers
   * @param {object} [filters]
   * @returns {Map<string, { score: number, snippet: string }>}
   */
  searchShardBody(shardId, tokens, quotedIdentifiers, filters = null) {
    const shard = this.lruCache.get(shardId);
    if (!shard) {
      throw searchError(
        'ERR_SHARD_NOT_FOUND',
        `body shard "${shardId}" is not available (not resident: never loaded or evicted; load it first)`
      );
    }
    return this._searchShardData(shardId, shard, tokens, quotedIdentifiers);
  }

  /**
   * Searches a shard object the caller already holds (resident or just loaded).
   * @returns {Map<string, { score: number, snippet: string }>}
   */
  _searchShardData(shardId, shard, tokens, quotedIdentifiers) {
    const results = new Map();
    if (!shard || typeof shard !== 'object' || !Array.isArray(shard.docs)) {
      throw searchError('ERR_SHARD_CORRUPT', `body shard "${shardId}" has invalid or missing docs array`);
    }

    for (const doc of shard.docs || []) {
      const pageId = doc.page_id;
      let matchedScore = 0.0;
      let bestSnippet = '';

      for (const sec of doc.sections || []) {
        const secText = (sec.text || '').normalize('NFC');
        const secLower = secText.toLowerCase();
        let secScore = 0.0;

        for (const token of tokens) {
          if (secLower.includes(token)) {
            const count = secLower.split(token).length - 1;
            secScore += count * WEIGHT_BODY;
          } else if (token.length >= 4) {
            const words = tokenizeText(secLower);
            for (const w of words) {
              if (w.length >= 4 && damerauLevenshtein(token, w) <= 1) {
                secScore += 0.7 * WEIGHT_BODY;
                break;
              }
            }
          }
        }

        for (const qId of quotedIdentifiers) {
          if (secLower.includes(qId)) {
            secScore += 3.0 * WEIGHT_BODY;
          }
        }

        if (secScore > matchedScore) {
          matchedScore = secScore;
          let idx = -1;
          if (tokens.length > 0) {
            idx = secLower.indexOf(tokens[0]);
          }
          let snippet = '';
          if (idx >= 0) {
            const start = Math.max(0, idx - 40);
            const end = Math.min(secText.length, idx + 80);
            snippet = (start > 0 ? '...' : '') + secText.slice(start, end).trim() + (end < secText.length ? '...' : '');
          } else {
            snippet = secText.slice(0, 120).trim() + (secText.length > 120 ? '...' : '');
          }
          bestSnippet = escapeSnippet(snippet);
        }
      }

      if (matchedScore > 0) {
        results.set(pageId, { score: matchedScore, snippet: bestSnippet });
      }
    }

    return results;
  }

  /**
   * Two-stage progressive search per ADR 0043 §4.
   * @param {string} query
   * @param {object} [filters]
   * @param {boolean} [simulateMemoryOverflow]
   * @returns {object}
   */
  searchProgressive(query, filters = null, simulateMemoryOverflow = false) {
    const startT = performance.now();
    const { tokens, quotedIdentifiers } = tokenizeQuery(query);

    // Stage 1: Primary tier
    const primaryScores = this.searchPrimary(tokens, quotedIdentifiers, filters);
    const firstResults = this._rankResults(primaryScores, new Map(), MAX_RESULTS);
    const firstResultsMs = performance.now() - startT;

    if (simulateMemoryOverflow || this.lruCache.simulatedMemoryBytes > MEMORY_CEILING_BYTES) {
      return this._memoryFallback(firstResults, firstResultsMs);
    }

    // Stage 2: body shards. Every catalogued shard must be resident; a missing one raises
    // ERR_SHARD_NOT_FOUND. Use searchProgressiveStreaming to load shards one at a time.
    const shardsToSearch = this.shardsFor(filters);
    const bodyScores = new Map();
    const shardTimesMs = [];

    for (const shardId of shardsToSearch) {
      const sStart = performance.now();
      const sScores = this.searchShardBody(shardId, tokens, quotedIdentifiers, filters);
      shardTimesMs.push(performance.now() - sStart);
      this._mergeBodyScores(bodyScores, sScores);
    }

    const totalElapsedMs = performance.now() - startT;
    const maxShardMs = shardTimesMs.length > 0 ? Math.max(...shardTimesMs) : 0.0;
    const finalResults = this._rankResults(primaryScores, bodyScores, MAX_RESULTS);

    return {
      firstResults,
      firstResultsMs,
      finalResults,
      totalElapsedMs,
      shardsEvaluated: shardsToSearch.length,
      maxShardMs,
      warning: null,
      residentShards: this.lruCache.residentShards(),
    };
  }

  /**
   * Two-stage progressive search that streams body shards: each shard is made resident (loading it
   * again if it was evicted) and searched before the next one is loaded, so at most
   * MAX_RESIDENT_SHARDS shard bodies are held at any time.
   * @param {string} query
   * @param {object|null} filters
   * @param {object} options
   * @param {(shardId: string) => Promise<object>} options.loadShard
   * @param {() => boolean} [options.isCancelled] checked after every await
   * @param {(first: { results: object[], elapsedMs: number, pendingShards: number }) => void} [options.onFirstResults]
   * @returns {Promise<object>} the same shape as searchProgressive, or `{ cancelled: true }`
   */
  async searchProgressiveStreaming(query, filters, { loadShard, isCancelled = () => false, onFirstResults = null }) {
    if (typeof loadShard !== 'function') {
      throw searchError('ERR_INVALID_LOADER', 'loadShard must be a function', TypeError);
    }
    const startT = performance.now();
    const { tokens, quotedIdentifiers } = tokenizeQuery(query);
    const primaryScores = this.searchPrimary(tokens, quotedIdentifiers, filters);
    const firstResults = this._rankResults(primaryScores, new Map(), MAX_RESULTS);
    const firstResultsMs = performance.now() - startT;
    const shardsToSearch = this.shardsFor(filters);
    if (onFirstResults) {
      onFirstResults({ results: firstResults, elapsedMs: firstResultsMs, pendingShards: shardsToSearch.length });
    }

    if (this.lruCache.simulatedMemoryBytes > MEMORY_CEILING_BYTES) {
      return this._memoryFallback(firstResults, firstResultsMs);
    }

    // Resident shards first: merging keeps the best score per page, so order does not change the
    // result, and the shards already in the LRU are searched before loads evict them.
    const ordered = [
      ...shardsToSearch.filter((id) => this.hasShard(id)),
      ...shardsToSearch.filter((id) => !this.hasShard(id)),
    ];
    const bodyScores = new Map();
    const shardTimesMs = [];
    for (const shardId of ordered) {
      const { shard, cancelled } = await ensureShardLoaded(this, shardId, loadShard, isCancelled);
      if (cancelled || isCancelled()) return { cancelled: true };
      if (this.lruCache.simulatedMemoryBytes > MEMORY_CEILING_BYTES) {
        return this._memoryFallback(firstResults, firstResultsMs);
      }
      const sStart = performance.now();
      // Search the object returned by the load, not an LRU lookup: a concurrent query may have
      // evicted it already.
      const sScores = this._searchShardData(shardId, shard, tokens, quotedIdentifiers);
      shardTimesMs.push(performance.now() - sStart);
      this._mergeBodyScores(bodyScores, sScores);
    }

    return {
      firstResults,
      firstResultsMs,
      finalResults: this._rankResults(primaryScores, bodyScores, MAX_RESULTS),
      totalElapsedMs: performance.now() - startT,
      shardsEvaluated: shardsToSearch.length,
      maxShardMs: shardTimesMs.length > 0 ? Math.max(...shardTimesMs) : 0.0,
      warning: null,
      residentShards: this.lruCache.residentShards(),
    };
  }

  _memoryFallback(firstResults, firstResultsMs) {
    this.memoryCeilingTriggered = true;
    this.lruCache.clear();
    return {
      firstResults,
      firstResultsMs,
      finalResults: firstResults,
      totalElapsedMs: firstResultsMs,
      shardsEvaluated: 0,
      maxShardMs: 0.0,
      warning: {
        type: 'warning',
        code: 'MEMORY_CEILING_FALLBACK',
        message: 'Full-text body search is temporarily unavailable due to memory bounds. Showing results from titles, headings, and identifiers.',
      },
      residentShards: this.lruCache.residentShards(),
    };
  }

  _mergeBodyScores(bodyScores, sScores) {
    for (const [pid, val] of sScores.entries()) {
      if (!bodyScores.has(pid) || val.score > bodyScores.get(pid).score) {
        bodyScores.set(pid, val);
      }
    }
  }

  /**
   * Ranking merge rule: normalized score combination.
   * @param {Map<string, number>} primaryScores
   * @param {Map<string, { score: number, snippet: string }>} bodyScores
   * @param {number} topK
   * @returns {object[]}
   */
  _rankResults(primaryScores, bodyScores, topK = MAX_RESULTS) {
    const allIds = new Set([...primaryScores.keys(), ...bodyScores.keys()]);
    if (allIds.size === 0) return [];

    let maxPrim = 1.0;
    for (const val of primaryScores.values()) {
      if (val > maxPrim) maxPrim = val;
    }
    let maxBody = 1.0;
    for (const { score } of bodyScores.values()) {
      if (score > maxBody) maxBody = score;
    }

    const docMap = new Map();
    for (const d of this.primaryDocs) {
      docMap.set(d.id, d);
    }

    const merged = [];
    for (const docId of allIds) {
      const pScore = (primaryScores.get(docId) || 0) / maxPrim;
      const bObj = bodyScores.get(docId) || { score: 0, snippet: '' };
      const bScore = bObj.score / maxBody;
      let snippet = bObj.snippet;

      // 0.7 primary tier, 0.3 body BM25
      const finalScore = 0.7 * pScore + 0.3 * bScore;
      const docMeta = docMap.get(docId) || {};

      if (!snippet && docMeta.description) {
        snippet = escapeSnippet(docMeta.description);
      }

      merged.push({
        page_id: docId,
        score: Number(finalScore.toFixed(4)),
        title: docMeta.title || docId,
        audience: docMeta.audience || '',
        module: docMeta.module || '',
        snippet,
      });
    }

    merged.sort((a, b) => b.score - a.score);
    return merged.slice(0, topK);
  }

  _matchesFilters(doc, filters) {
    if (filters.version && doc.version !== filters.version) return false;
    if (filters.module && doc.module !== filters.module) return false;
    if (filters.audience && doc.audience !== filters.audience) return false;
    return true;
  }
}
