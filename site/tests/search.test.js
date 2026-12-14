import { describe, it } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';

import {
  damerauLevenshtein,
  tokenizeQuery,
  escapeSnippet,
  ShardLRUCache,
  TwoTierSearchEngine,
  MAX_QUERY_CHARS,
  MAX_QUERY_TOKENS,
  MAX_RESIDENT_SHARDS,
  MEMORY_CEILING_BYTES,
} from '../src/scripts/search-engine.js';
import * as engineMod from '../src/scripts/search-engine.js';
import { DocSearchClient } from '../src/scripts/search-client.js';

describe('Damerau-Levenshtein typo calculation (ADR 0043 §4)', () => {
  it('computes exact match with distance 0', () => {
    assert.equal(damerauLevenshtein('recordsets', 'recordsets'), 0);
    assert.equal(damerauLevenshtein('partner', 'partner'), 0);
  });

  it('computes single deletion, insertion, substitution, transposition with distance 1', () => {
    assert.equal(damerauLevenshtein('recordsts', 'recordsets'), 1); // deletion
    assert.equal(damerauLevenshtein('recordsetss', 'recordsets'), 1); // insertion
    assert.equal(damerauLevenshtein('recorsets', 'recordsets'), 1); // substitution
    assert.equal(damerauLevenshtein('recodrsets', 'recordsets'), 1); // transposition
  });

  it('returns distance > 1 for multi-edit variants', () => {
    assert.ok(damerauLevenshtein('recrdss', 'recordsets') > 1);
  });
});

describe('Query parsing and constraint enforcement', () => {
  it('extracts tokens and quoted exact identifiers', () => {
    const { tokens, quotedIdentifiers } = tokenizeQuery('browse recordsets "res.partner"');
    assert.deepEqual(tokens, ['browse', 'recordsets']);
    assert.deepEqual(quotedIdentifiers, ['res.partner']);
  });

  it('fails loudly when query exceeds 256 characters', () => {
    const longQuery = 'x'.repeat(MAX_QUERY_CHARS + 1);
    assert.throws(
      () => tokenizeQuery(longQuery),
      /ERR_QUERY_LIMIT: query length \d+ exceeds maximum of 256 characters/
    );
  });

  it('fails loudly when query exceeds 16 tokens', () => {
    const tokens = Array.from({ length: MAX_QUERY_TOKENS + 2 }, (_, i) => `t${i}`).join(' ');
    assert.throws(
      () => tokenizeQuery(tokens),
      /ERR_QUERY_LIMIT: query has \d+ tokens, exceeding maximum of 16/
    );
  });
});

describe('Snippet escaping and XSS safety', () => {
  it('escapes HTML markup in snippets', () => {
    const raw = "<script>alert('xss')</script> & <b>bold</b> \"quote\"";
    const escaped = escapeSnippet(raw);
    assert.ok(!escaped.includes('<script>'));
    assert.ok(!escaped.includes('<b>'));
    assert.ok(escaped.includes('&lt;script&gt;'));
    assert.ok(escaped.includes('&amp;'));
    assert.ok(escaped.includes('&quot;quote&quot;'));
  });
});

describe('ShardLRUCache residency bounds', () => {
  it('maintains at most 2 body shards resident concurrently', () => {
    const cache = new ShardLRUCache(2);
    cache.put('shard_1', { data: 'shard1' });
    cache.put('shard_2', { data: 'shard2' });
    assert.deepEqual(cache.residentShards(), ['shard_1', 'shard_2']);

    // Access shard_1 to make shard_2 least recently used
    cache.get('shard_1');
    assert.deepEqual(cache.residentShards(), ['shard_2', 'shard_1']);

    // Insert shard_3 -> evicts shard_2
    const evicted = cache.put('shard_3', { data: 'shard3' });
    assert.equal(evicted, 'shard_2');
    assert.deepEqual(cache.residentShards(), ['shard_1', 'shard_3']);
    assert.equal(cache.get('shard_2'), null);
  });
});

describe('TwoTierSearchEngine ranking and memory fallback', () => {
  const primaryData = {
    lang: 'en',
    version: 'next',
    docs: [
      {
        id: 'developer/orm/recordsets',
        title: 'Recordsets',
        description: 'Read and update records through the ORM.',
        headings: [{ id: 'searching-records', text: 'Searching Records' }],
        models: ['res.partner'],
        rpc: ['res.partner.search'],
        spec_ids: ['SPEC-ORM-001'],
        audience: 'developer',
        module: 'core',
      },
      {
        id: 'user/sales/quotations',
        title: 'Sales Quotations',
        description: 'Managing customer quotations and orders.',
        headings: [{ id: 'create-quote', text: 'Creating Quotations' }],
        models: ['sale.order'],
        rpc: [],
        spec_ids: [],
        audience: 'functional',
        module: 'sale',
      },
    ],
  };

  const shardsData = {
    shard_core: {
      shard_id: 'shard_core',
      modules: ['core'],
      docs: [
        {
          page_id: 'developer/orm/recordsets',
          sections: [
            {
              anchor: 'searching-records',
              text: 'Use env[res.partner].search(domain) to execute domain queries.',
            },
          ],
        },
      ],
    },
    shard_sale: {
      shard_id: 'shard_sale',
      modules: ['sale'],
      docs: [
        {
          page_id: 'user/sales/quotations',
          sections: [
            {
              anchor: 'create-quote',
              text: 'Sales orders can be converted from validated quotations.',
            },
          ],
        },
      ],
    },
  };

  it('fails loudly when body shard is not found (no silent empty results)', () => {
    const engine = new TwoTierSearchEngine(primaryData, shardsData);
    assert.throws(
      () => engine.searchShardBody('missing_shard', ['test'], []),
      /ERR_SHARD_NOT_FOUND: body shard "missing_shard" is not available/
    );
  });

  it('fails loudly when body shard docs are corrupted', () => {
    const corruptShards = {
      shard_corrupt: {
        shard_id: 'shard_corrupt',
        modules: ['corrupt'],
        // missing docs array
      },
    };
    const engine = new TwoTierSearchEngine(primaryData, corruptShards);
    assert.throws(
      () => engine.searchShardBody('shard_corrupt', ['test'], []),
      /ERR_SHARD_CORRUPT: body shard "shard_corrupt" has invalid or missing docs array/
    );
  });

  it('fails loudly when query is not a string', () => {
    assert.throws(
      () => tokenizeQuery(null),
      /ERR_INVALID_QUERY/
    );
    assert.throws(
      () => tokenizeQuery(42),
      /ERR_INVALID_QUERY/
    );
  });

  it('fails loudly when primary data is invalid', () => {
    assert.throws(
      () => new TwoTierSearchEngine(null),
      /ERR_INVALID_PRIMARY_DATA/
    );
  });

  it('fails loudly when putting invalid shard in LRU cache', () => {
    const cache = new ShardLRUCache(2);
    assert.throws(
      () => cache.put('', null),
      /ERR_INVALID_SHARD/
    );
  });

  it('elevates technical identifiers with 5x weight', () => {
    const engine = new TwoTierSearchEngine(primaryData, shardsData);
    const res = engine.searchProgressive('"res.partner"');
    assert.ok(res.finalResults.length > 0);
    assert.equal(res.finalResults[0].page_id, 'developer/orm/recordsets');
  });

  it('enforces strict filter isolation across modules', () => {
    const engine = new TwoTierSearchEngine(primaryData, shardsData);
    const res = engine.searchProgressive('orders', { module: 'core' });
    // Core module doc should not match 'orders'
    const saleDocs = res.finalResults.filter((r) => r.module === 'sale');
    assert.equal(saleDocs.length, 0);
  });

  it('handles 64 MiB memory ceiling fallback to primary tier', () => {
    const engine = new TwoTierSearchEngine(primaryData, shardsData);
    const res = engine.searchProgressive('recordsets', null, true); // simulate overflow
    assert.ok(res.warning);
    assert.equal(res.warning.code, 'MEMORY_CEILING_FALLBACK');
    assert.equal(res.residentShards.length, 0);
    assert.ok(res.finalResults.length > 0);
    assert.equal(res.finalResults[0].page_id, 'developer/orm/recordsets');
  });

  it('matches 1-edit typo variant for terms of length >= 4', () => {
    const engine = new TwoTierSearchEngine(primaryData, shardsData);
    const res = engine.searchProgressive('recorsets');
    assert.ok(res.finalResults.length > 0);
    assert.equal(res.finalResults[0].page_id, 'developer/orm/recordsets');
  });
});

// Review fixes (gemini3 findings, DOC.SITE.SEARCH review record).

const fixPrimary = {
  lang: 'en',
  version: 'next',
  docs: ['a', 'b', 'c'].map((m) => ({
    id: `page/${m}`,
    title: `Page ${m}`,
    description: '',
    headings: [],
    models: [],
    rpc: [],
    spec_ids: [],
    audience: 'developer',
    module: `mod_${m}`,
  })),
};

function fixShard(m) {
  return {
    shard_id: `shard_${m}`,
    modules: [`mod_${m}`],
    docs: [{ page_id: `page/${m}`, sections: [{ anchor: 'top', text: `domain filters for ${m}` }] }],
  };
}

const fixManifest = {
  shards: ['a', 'b', 'c'].map((m) => ({ shard_id: `shard_${m}`, modules: [`mod_${m}`] })),
};

// True when `root` (walked through objects, arrays and Maps) still references `target`.
function holdsReference(root, target, seen = new Set()) {
  if (root === target) return true;
  if (!root || typeof root !== 'object' || seen.has(root)) return false;
  seen.add(root);
  const children = root instanceof Map ? [...root.keys(), ...root.values()] : Object.values(root);
  return children.some((child) => holdsReference(child, target, seen));
}

describe('Finding 1: body shards live only in the bounded LRU', () => {
  it('drops every reference to an evicted shard and reports it as not resident', () => {
    const engine = new TwoTierSearchEngine(fixPrimary, {}, fixManifest);
    const shardA = fixShard('a');
    engine.registerShard('shard_a', shardA);
    engine.registerShard('shard_b', fixShard('b'));
    const evicted = engine.registerShard('shard_c', fixShard('c'));
    assert.equal(evicted, 'shard_a');
    assert.equal(engine.hasShard('shard_a'), false);
    assert.deepEqual(engine.lruCache.residentShards(), ['shard_b', 'shard_c']);
    assert.equal(holdsReference(engine, shardA), false);
  });

  it('raises ERR_SHARD_NOT_FOUND when an evicted shard is searched without reloading', () => {
    const engine = new TwoTierSearchEngine(fixPrimary, {}, fixManifest);
    engine.registerShard('shard_a', fixShard('a'));
    engine.registerShard('shard_b', fixShard('b'));
    engine.registerShard('shard_c', fixShard('c'));
    assert.throws(
      () => engine.searchShardBody('shard_a', ['domain'], []),
      (err) => err.code === 'ERR_SHARD_NOT_FOUND' && /ERR_SHARD_NOT_FOUND: body shard "shard_a" is not available/.test(err.message)
    );
    // The synchronous whole-corpus search must not silently skip the evicted shard.
    assert.throws(() => engine.searchProgressive('domain'), (err) => err.code === 'ERR_SHARD_NOT_FOUND');
  });

  it('rejects more initial shards than the resident bound', () => {
    const initial = { shard_a: fixShard('a'), shard_b: fixShard('b'), shard_c: fixShard('c') };
    assert.throws(
      () => new TwoTierSearchEngine(fixPrimary, initial),
      (err) => err.code === 'ERR_SHARD_LIMIT' && err.message.includes(String(MAX_RESIDENT_SHARDS))
    );
  });

  it('streams every shard, re-loading evicted ones, while at most MAX_RESIDENT_SHARDS stay resident', async () => {
    const engine = new TwoTierSearchEngine(fixPrimary, {}, fixManifest);
    const loads = [];
    const returned = [];
    const loadShard = async (id) => {
      loads.push(id);
      const shard = fixShard(id.replace('shard_', ''));
      returned.push(shard);
      return shard;
    };
    const first = await engine.searchProgressiveStreaming('domain', null, { loadShard });
    assert.deepEqual(loads, ['shard_a', 'shard_b', 'shard_c']);
    assert.deepEqual(first.finalResults.map((r) => r.page_id).sort(), ['page/a', 'page/b', 'page/c']);
    assert.equal(first.shardsEvaluated, 3);
    // The first loaded shard was evicted by the third; the engine must hold no reference to it.
    assert.equal(holdsReference(engine, returned[0]), false);

    const second = await engine.searchProgressiveStreaming('domain', null, { loadShard });
    // shard_a was evicted by shard_c, so the second search loads it again.
    assert.equal(loads.filter((id) => id === 'shard_a').length, 2);
    assert.deepEqual(second.finalResults.map((r) => r.page_id).sort(), ['page/a', 'page/b', 'page/c']);
    assert.equal(engine.lruCache.residentShards().length, MAX_RESIDENT_SHARDS);
  });

  it('ensureShardLoaded fails loudly without an engine and re-fetches an evicted shard', async () => {
    await assert.rejects(
      engineMod.ensureShardLoaded(null, 'shard_a', async () => fixShard('a')),
      (err) => err.code === 'ERR_NOT_INITIALIZED' && err.message.includes('shard_a')
    );
    const engine = new TwoTierSearchEngine(fixPrimary, {}, fixManifest);
    let calls = 0;
    const loader = async (id) => {
      calls++;
      return fixShard(id.replace('shard_', ''));
    };
    const first = await engineMod.ensureShardLoaded(engine, 'shard_a', loader);
    assert.equal(first.loaded, true);
    assert.equal(first.shard.shard_id, 'shard_a');
    const again = await engineMod.ensureShardLoaded(engine, 'shard_a', loader);
    assert.equal(again.loaded, false);
    assert.equal(again.shard, first.shard);
    engine.registerShard('shard_b', fixShard('b'));
    engine.registerShard('shard_c', fixShard('c'));
    assert.equal((await engineMod.ensureShardLoaded(engine, 'shard_a', loader)).loaded, true);
    assert.equal(calls, 2);
  });
});

describe('Finding 2: client and engine count query tokens the same way', () => {
  class FakeWorker {
    constructor() {
      this.posted = [];
    }
    postMessage(msg) {
      this.posted.push(msg);
    }
    terminate() {}
  }

  function makeClient() {
    const errors = [];
    const saved = globalThis.Worker;
    globalThis.Worker = FakeWorker;
    try {
      const client = new DocSearchClient({ workerUrl: 'w.js', onResults: () => {}, onError: (e) => errors.push(e) });
      return { client, errors };
    } finally {
      globalThis.Worker = saved;
    }
  }

  it('accepts a multi-word quoted phrase that the engine accepts', () => {
    const words = Array.from({ length: MAX_QUERY_TOKENS + 1 }, (_, i) => `w${i}`).join(' ');
    const query = `"${words}"`;
    const parsed = tokenizeQuery(query);
    assert.equal(parsed.quotedIdentifiers.length + parsed.tokens.length, 1);

    const { client, errors } = makeClient();
    client.search(query);
    assert.deepEqual(errors, []);
    const sent = client.worker.posted.filter((m) => m.type === 'search');
    assert.equal(sent.length, 1);
    assert.equal(sent[0].query, query);
  });

  it('rejects an over-limit query with the same ERR_QUERY_LIMIT error as the engine', () => {
    const query = Array.from({ length: MAX_QUERY_TOKENS + 1 }, (_, i) => `w${i}`).join(' ');
    let engineErr = null;
    try {
      tokenizeQuery(query);
    } catch (err) {
      engineErr = err;
    }
    assert.ok(engineErr);
    assert.equal(engineErr.code, 'ERR_QUERY_LIMIT');

    const { client, errors } = makeClient();
    client.search(query);
    assert.equal(errors.length, 1);
    assert.equal(errors[0].code, 'ERR_QUERY_LIMIT');
    assert.equal(errors[0].message, engineErr.message);
    assert.equal(client.worker.posted.filter((m) => m.type === 'search').length, 0);
  });
});

describe('Finding 3: shard id validation and shard fetch errors', () => {
  it('rejects shard ids outside [A-Za-z0-9_-] naming the id', () => {
    for (const bad of ['../secret', 'a/b', 'shard.json', '', 'x y']) {
      assert.throws(
        () => engineMod.validateShardId(bad, null),
        (err) => err.code === 'ERR_INVALID_SHARD_ID' && err.message.includes(JSON.stringify(bad))
      );
    }
    assert.equal(engineMod.validateShardId('shard_developer-core_1', null), 'shard_developer-core_1');
  });

  it('rejects a well-formed shard id that is not in the loaded manifest', () => {
    assert.throws(
      () => engineMod.validateShardId('shard_zzz', fixManifest),
      (err) => err.code === 'ERR_INVALID_SHARD_ID' && err.message.includes('"shard_zzz"') && err.message.includes('manifest')
    );
    assert.equal(engineMod.validateShardId('shard_b', fixManifest), 'shard_b');
  });

  it('never fetches an invalid shard id', async () => {
    let fetched = 0;
    const fetchImpl = async () => {
      fetched++;
      return { ok: true, status: 200, json: async () => fixShard('a') };
    };
    await assert.rejects(
      engineMod.fetchShard('../../etc/passwd', { baseUrl: '/search/en/next', manifest: fixManifest, fetchImpl }),
      (err) => err.code === 'ERR_INVALID_SHARD_ID'
    );
    assert.equal(fetched, 0);
  });

  it('surfaces ERR_SHARD_CORRUPT when the shard body is not JSON', async () => {
    const fetchImpl = async () => ({
      ok: true,
      status: 200,
      json: async () => {
        throw new SyntaxError('Unexpected token < in JSON');
      },
    });
    await assert.rejects(
      engineMod.fetchShard('shard_a', { baseUrl: '/search/en/next', manifest: fixManifest, fetchImpl }),
      (err) => err.code === 'ERR_SHARD_CORRUPT' && err.message.includes('"shard_a"') && err.message.includes('Unexpected token')
    );
  });

  it('surfaces ERR_SHARD_LOAD_FAILED with the HTTP status and URL', async () => {
    let requested = null;
    const fetchImpl = async (url) => {
      requested = url;
      return { ok: false, status: 404, json: async () => ({}) };
    };
    await assert.rejects(
      engineMod.fetchShard('shard_a', { baseUrl: '/search/en/next', manifest: fixManifest, fetchImpl }),
      (err) => err.code === 'ERR_SHARD_LOAD_FAILED' && err.message.includes('HTTP 404') && err.message.includes(requested)
    );
    assert.equal(requested, '/search/en/next/shards/shard_a.json');
  });
});

describe('Finding 4: Unicode-aware tokenization agrees between index and query', () => {
  const cases = JSON.parse(
    readFileSync(new URL('./fixtures/search_unicode_tokens.json', import.meta.url), 'utf8')
  );

  it('tokenizes non-ASCII words whole on the query path', () => {
    for (const { text, tokens } of cases) {
      assert.deepEqual(tokenizeQuery(text).tokens, tokens, text);
    }
  });

  it('indexes non-ASCII words whole and finds them with the same query term', () => {
    const primary = {
      lang: 'id',
      version: 'next',
      docs: [
        { id: 'user/settings/akun', title: 'Pengaturan Akun café', description: '', headings: [], module: 'base', audience: 'functional' },
        { id: 'user/other/cafe', title: 'Caf terrace', description: '', headings: [], module: 'base', audience: 'functional' },
      ],
    };
    const engine = new TwoTierSearchEngine(primary, {});
    const queryTokens = tokenizeQuery('café').tokens;
    assert.ok(engine.primaryIndex.has(queryTokens[0]));
    assert.equal(engine.primaryIndex.has('caf'), true); // from the second page only
    const scores = engine.searchPrimary(queryTokens, []);
    assert.ok(scores.get('user/settings/akun') > 0);
    // "café" is a distinct whole term; it must not collapse to the ASCII prefix "caf".
    assert.deepEqual(engine.primaryIndex.get('caf').map((e) => engine.primaryDocs[e.docIdx].id), ['user/other/cafe']);
  });
});

describe('DocSearchClient.init wiring (baseUrl, failed worker start)', () => {
  class FakeWorker {
    constructor() {
      this.posted = [];
    }
    postMessage(msg) {
      this.posted.push(msg);
    }
    terminate() {}
  }

  function withWorker(WorkerImpl, fn) {
    const saved = globalThis.Worker;
    globalThis.Worker = WorkerImpl;
    try {
      return fn();
    } finally {
      globalThis.Worker = saved;
    }
  }

  const primary = { lang: 'en', version: 'next', docs: [] };
  const manifest = { shards: [] };

  it('sends baseUrl to the worker in the init message', () => {
    const client = withWorker(FakeWorker, () => new DocSearchClient({ workerUrl: 'w.js', onResults: () => {} }));
    client.init({ primaryData: primary, shardsManifest: manifest, baseUrl: '/search/en/next' });
    const init = client.worker.posted.filter((m) => m.type === 'init');
    assert.equal(init.length, 1);
    assert.equal(init[0].baseUrl, '/search/en/next');
    assert.deepEqual(init[0].initialShards, {});
  });

  it('rejects init without a baseUrl and posts nothing', () => {
    const client = withWorker(FakeWorker, () => new DocSearchClient({ workerUrl: 'w.js', onResults: () => {} }));
    for (const baseUrl of [undefined, '', 42]) {
      assert.throws(
        () => client.init({ primaryData: primary, shardsManifest: manifest, baseUrl }),
        (err) =>
          err instanceof TypeError &&
          err.code === 'ERR_MISSING_BASE_URL' &&
          err.message.startsWith('ERR_MISSING_BASE_URL: ') &&
          err.message.includes('baseUrl')
      );
    }
    assert.equal(client.worker.posted.length, 0);
  });

  it('throws ERR_WORKER_UNAVAILABLE on every init when the worker failed to start', () => {
    class BrokenWorker {
      constructor() {
        throw new Error('module workers are disabled');
      }
    }
    const errors = [];
    const client = withWorker(BrokenWorker, () =>
      new DocSearchClient({ workerUrl: 'w.js', onResults: () => {}, onError: (e) => errors.push(e) })
    );
    assert.equal(errors.length, 1);
    assert.equal(errors[0].code, 'ERR_WORKER_SPAWN');
    for (let i = 0; i < 2; i++) {
      assert.throws(
        () => client.init({ primaryData: primary, shardsManifest: manifest, baseUrl: '/search/en/next' }),
        (err) =>
          err instanceof Error &&
          !(err instanceof TypeError) &&
          err.code === 'ERR_WORKER_UNAVAILABLE' &&
          err.message.startsWith('ERR_WORKER_UNAVAILABLE: ') &&
          err.message.includes('module workers are disabled')
      );
    }
  });
});

// Delta review r1 (docs/design/doc-site-search-delta-review-r1.md), D1-D13.

function deltaShard(m, modules = [`mod_${m}`]) {
  return {
    shard_id: `shard_${m}`,
    modules,
    docs: [{ page_id: `page/${m}`, sections: [{ anchor: 'top', text: `domain filters for ${m}` }] }],
  };
}

class DeltaFakeWorker {
  constructor() {
    this.posted = [];
  }
  postMessage(msg) {
    this.posted.push(msg);
  }
  terminate() {}
}

function deltaClient(WorkerImpl = DeltaFakeWorker) {
  const errors = [];
  const saved = globalThis.Worker;
  globalThis.Worker = WorkerImpl;
  try {
    const client = new DocSearchClient({ workerUrl: 'w.js', onResults: () => {}, onError: (e) => errors.push(e) });
    return { client, errors };
  } finally {
    globalThis.Worker = saved;
  }
}

class DeltaBrokenWorker {
  constructor() {
    throw new Error('module workers are disabled');
  }
}

describe('D1: worker errors without a queryId reach onError', () => {
  it('forwards an init error that carries no queryId', () => {
    const { client, errors } = deltaClient();
    client.handleWorkerMessage({ type: 'error', code: 'ERR_MISSING_BASE_URL', message: 'ERR_MISSING_BASE_URL: no baseUrl' });
    assert.equal(errors.length, 1);
    assert.equal(errors[0].type, 'error');
    assert.equal(errors[0].code, 'ERR_MISSING_BASE_URL');
    assert.equal(errors[0].message, 'ERR_MISSING_BASE_URL: no baseUrl');
  });

  it('still drops errors of a stale query', () => {
    const { client, errors } = deltaClient();
    client.search('first');
    client.search('second');
    client.handleWorkerMessage({ type: 'error', queryId: 1, code: 'ERR_QUERY_EXECUTION', message: 'old' });
    assert.equal(errors.length, 0);
    client.handleWorkerMessage({ type: 'error', queryId: 2, code: 'ERR_QUERY_EXECUTION', message: 'current' });
    assert.equal(errors.length, 1);
    assert.equal(errors[0].message, 'current');
  });

  it('workerErrorMessage keeps the original code and falls back to the stage code', () => {
    const coded = engineMod.searchError('ERR_SHARD_LIMIT', 'too many');
    assert.deepEqual(engineMod.workerErrorMessage(coded, 'ERR_INIT_FAILED'), {
      type: 'error',
      code: 'ERR_SHARD_LIMIT',
      message: 'ERR_SHARD_LIMIT: too many',
    });
    assert.deepEqual(engineMod.workerErrorMessage(new Error('boom'), 'ERR_INIT_FAILED', 7), {
      type: 'error',
      queryId: 7,
      code: 'ERR_INIT_FAILED',
      message: 'boom',
    });
  });
});

describe('D2: streaming search is safe against concurrent eviction and cancellation', () => {
  it('searches the loaded shard even when it is evicted before the search runs', async () => {
    const engine = new TwoTierSearchEngine(fixPrimary, {}, fixManifest);
    const realRegister = engine.registerShard.bind(engine);
    engine.registerShard = (id, data) => {
      const evicted = realRegister(id, data);
      if (id === 'shard_a') {
        // Another (stale) query fills the LRU right after shard_a was registered.
        realRegister('shard_b', deltaShard('b'));
        realRegister('shard_c', deltaShard('c'));
      }
      return evicted;
    };
    const res = await engine.searchProgressiveStreaming('domain', { module: 'mod_a' }, {
      loadShard: async (id) => deltaShard(id.replace('shard_', '')),
    });
    assert.equal(engine.hasShard('shard_a'), false);
    assert.deepEqual(res.finalResults.map((r) => r.page_id), ['page/a']);
  });

  it('does not register a shard whose load finished after the query was cancelled', async () => {
    const engine = new TwoTierSearchEngine(fixPrimary, {}, fixManifest);
    let cancelled = false;
    const res = await engine.searchProgressiveStreaming('domain', null, {
      loadShard: async (id) => {
        cancelled = true;
        return deltaShard(id.replace('shard_', ''));
      },
      isCancelled: () => cancelled,
    });
    assert.deepEqual(res, { cancelled: true });
    assert.deepEqual(engine.lruCache.residentShards(), []);
  });

  it('fetchShard passes the abort signal to fetch', async () => {
    const controller = new AbortController();
    let seen = null;
    await engineMod.fetchShard('shard_a', {
      baseUrl: '/s',
      manifest: fixManifest,
      signal: controller.signal,
      fetchImpl: async (url, init) => {
        seen = init && init.signal;
        return { ok: true, status: 200, json: async () => deltaShard('a') };
      },
    });
    assert.equal(seen, controller.signal);
  });
});

describe('D3: resident shards are searched before non-resident ones', () => {
  it('re-fetches only the shards that are not resident', async () => {
    const engine = new TwoTierSearchEngine(fixPrimary, {}, fixManifest);
    const loads = [];
    const loadShard = async (id) => {
      loads.push(id);
      return deltaShard(id.replace('shard_', ''));
    };
    await engine.searchProgressiveStreaming('domain', null, { loadShard });
    loads.length = 0;
    const res = await engine.searchProgressiveStreaming('domain', null, { loadShard });
    assert.deepEqual(loads, ['shard_a']);
    assert.deepEqual(res.finalResults.map((r) => r.page_id).sort(), ['page/a', 'page/b', 'page/c']);
  });
});

describe('D4: a missing or malformed shards manifest fails loudly', () => {
  it('engine rejects a manifest without a shards array', () => {
    for (const bad of [{}, { shards: 'x' }, 'manifest']) {
      assert.throws(
        () => new TwoTierSearchEngine(fixPrimary, {}, bad),
        (err) => err instanceof TypeError && err.code === 'ERR_MANIFEST_INVALID' && err.message.includes('shards')
      );
    }
  });

  it('validateShardId rejects a manifest without a shards array', () => {
    assert.throws(
      () => engineMod.validateShardId('shard_a', {}),
      (err) => err instanceof TypeError && err.code === 'ERR_MANIFEST_INVALID'
    );
  });

  it('client init rejects a missing manifest and posts nothing', () => {
    const { client } = deltaClient();
    for (const shardsManifest of [undefined, null, {}]) {
      assert.throws(
        () => client.init({ primaryData: fixPrimary, shardsManifest, baseUrl: '/s' }),
        (err) => err instanceof TypeError && err.code === 'ERR_MANIFEST_INVALID' && err.message.includes('shards')
      );
    }
    assert.equal(client.worker.posted.length, 0);
  });

  it('createWorkerSession requires baseUrl and a manifest', () => {
    assert.throws(
      () => engineMod.createWorkerSession({ primaryData: fixPrimary, shardsManifest: fixManifest }),
      (err) => err instanceof TypeError && err.code === 'ERR_MISSING_BASE_URL' && err.message.includes('baseUrl')
    );
    assert.throws(
      () => engineMod.createWorkerSession({ primaryData: fixPrimary, baseUrl: '/s' }),
      (err) => err instanceof TypeError && err.code === 'ERR_MANIFEST_INVALID'
    );
  });
});

describe('D5: remaining streaming error paths', () => {
  it('rejects a missing loader with ERR_INVALID_LOADER', async () => {
    const engine = new TwoTierSearchEngine(fixPrimary, {}, fixManifest);
    await assert.rejects(
      engine.searchProgressiveStreaming('domain', null, {}),
      (err) => err instanceof TypeError && err.code === 'ERR_INVALID_LOADER' && err.message.includes('loadShard')
    );
  });

  it('falls back to the primary tier when the memory ceiling is already exceeded', async () => {
    const engine = new TwoTierSearchEngine(fixPrimary, {}, fixManifest);
    engine.lruCache.simulatedMemoryBytes = MEMORY_CEILING_BYTES + 1;
    const loads = [];
    const res = await engine.searchProgressiveStreaming('page', null, {
      loadShard: async (id) => {
        loads.push(id);
        return deltaShard(id.replace('shard_', ''));
      },
    });
    assert.equal(res.warning.code, 'MEMORY_CEILING_FALLBACK');
    assert.deepEqual(loads, []);
    assert.equal(res.shardsEvaluated, 0);
    assert.deepEqual(res.residentShards, []);
  });
});

describe('D6: the memory ceiling is checked after every shard load', () => {
  it('stops loading and falls back once a load crosses the ceiling', async () => {
    const engine = new TwoTierSearchEngine(fixPrimary, {}, fixManifest);
    const loads = [];
    const res = await engine.searchProgressiveStreaming('page', null, {
      loadShard: async (id) => {
        loads.push(id);
        engine.lruCache.simulatedMemoryBytes = MEMORY_CEILING_BYTES; // the put of this shard crosses it
        return deltaShard(id.replace('shard_', ''));
      },
    });
    assert.deepEqual(loads, ['shard_a']);
    assert.equal(res.warning.code, 'MEMORY_CEILING_FALLBACK');
    assert.deepEqual(res.residentShards, []);
  });
});

describe('D7: a worker session captures its own baseUrl and manifest', () => {
  it('loads shards from the session it was created with', async () => {
    const urls = [];
    const fetchImpl = async (url) => {
      urls.push(url);
      return { ok: true, status: 200, json: async () => deltaShard('a') };
    };
    const one = engineMod.createWorkerSession({ primaryData: fixPrimary, shardsManifest: fixManifest, baseUrl: '/one' }, fetchImpl);
    const two = engineMod.createWorkerSession(
      { primaryData: fixPrimary, shardsManifest: { shards: [{ shard_id: 'shard_x', modules: ['mod_x'] }] }, baseUrl: '/two' },
      fetchImpl
    );
    await one.loadShard('shard_a');
    await assert.rejects(two.loadShard('shard_a'), (err) => err.code === 'ERR_INVALID_SHARD_ID');
    assert.deepEqual(urls, ['/one/shards/shard_a.json']);
    assert.ok(one.engine instanceof TwoTierSearchEngine);
    assert.notEqual(one.engine, two.engine);
  });
});

describe('D8: malformed modules and duplicate shard ids fail loudly', () => {
  it('rejects manifest entries whose modules are not a list of strings', () => {
    for (const modules of [undefined, 'core', [1], null]) {
      assert.throws(
        () => new TwoTierSearchEngine(fixPrimary, {}, { shards: [{ shard_id: 'shard_a', modules }] }),
        (err) => err.code === 'ERR_MANIFEST_CORRUPT' && err.message.includes('"shard_a"') && err.message.includes('modules')
      );
    }
  });

  it('rejects duplicate shard ids in the manifest', () => {
    const shards = [{ shard_id: 'shard_a', modules: ['m'] }, { shard_id: 'shard_a', modules: ['n'] }];
    assert.throws(
      () => new TwoTierSearchEngine(fixPrimary, {}, { shards }),
      (err) => err.code === 'ERR_MANIFEST_CORRUPT' && err.message.includes('duplicate') && err.message.includes('"shard_a"')
    );
  });

  it('rejects a registered shard whose modules are not a list of strings', () => {
    const engine = new TwoTierSearchEngine(fixPrimary, {});
    assert.throws(
      () => engine.registerShard('shard_q', deltaShard('q', 'core')),
      (err) => err.code === 'ERR_SHARD_CORRUPT' && err.message.includes('"shard_q"') && err.message.includes('modules')
    );
  });
});

describe('D9: search() reports an unavailable worker', () => {
  it('calls onError with ERR_WORKER_UNAVAILABLE on every search', () => {
    const { client, errors } = deltaClient(DeltaBrokenWorker);
    assert.equal(errors[0].code, 'ERR_WORKER_SPAWN');
    client.search('domain');
    client.search('domain');
    const unavailable = errors.filter((e) => e.code === 'ERR_WORKER_UNAVAILABLE');
    assert.equal(unavailable.length, 2);
    assert.ok(unavailable[0].message.startsWith('ERR_WORKER_UNAVAILABLE: '));
    assert.ok(unavailable[0].message.includes('module workers are disabled'));
  });
});

describe('D11: invalid shard registration carries an error code', () => {
  it('registerShard and ShardLRUCache.put throw TypeError with code ERR_INVALID_SHARD', () => {
    const engine = new TwoTierSearchEngine(fixPrimary, {});
    assert.throws(
      () => engine.registerShard('', null),
      (err) => err instanceof TypeError && err.code === 'ERR_INVALID_SHARD' && err.message.startsWith('ERR_INVALID_SHARD: ')
    );
    assert.throws(
      () => new ShardLRUCache(2).put('', null),
      (err) => err instanceof TypeError && err.code === 'ERR_INVALID_SHARD'
    );
  });
});

describe('D13: Unicode NFC normalisation on index and query paths', () => {
  it('a decomposed query matches a composed index term and vice versa', () => {
    const composed = 'caf\u00e9';
    const decomposed = 'cafe\u0301';
    assert.deepEqual(tokenizeQuery(decomposed).tokens, [composed]);
    const engine = new TwoTierSearchEngine(
      { lang: 'id', version: 'next', docs: [{ id: 'p', title: `Menu ${decomposed}`, description: '', headings: [] }] },
      {}
    );
    assert.ok(engine.primaryIndex.has(composed));
    assert.ok(engine.searchPrimary(tokenizeQuery(composed).tokens, []).get('p') > 0);
  });

  it('body search scores a decomposed section exactly like the composed one', () => {
    const engine = new TwoTierSearchEngine(fixPrimary, {
      shard_n: {
        shard_id: 'shard_n',
        modules: ['m'],
        docs: [
          { page_id: 'page/composed', sections: [{ anchor: 't', text: 'Le caf\u00e9 ouvert' }] },
          { page_id: 'page/decomposed', sections: [{ anchor: 't', text: 'Le cafe\u0301 ouvert' }] },
        ],
      },
    });
    const hits = engine.searchShardBody('shard_n', tokenizeQuery('caf\u00e9').tokens, []);
    // Without NFC the decomposed text only matches through the typo path (0.7 instead of an exact hit).
    assert.equal(hits.get('page/decomposed').score, hits.get('page/composed').score);
  });
});

// Delta review r2 (docs/design/doc-site-search-delta-review-r2.md), E1-E5.

describe('E1: client init starts a new query generation', () => {
  it('bumps currentQueryId and clears isReady so results of the cancelled query are dropped', () => {
    const results = [];
    const saved = globalThis.Worker;
    globalThis.Worker = DeltaFakeWorker;
    let client;
    try {
      client = new DocSearchClient({ workerUrl: 'w.js', onResults: (r) => results.push(r) });
    } finally {
      globalThis.Worker = saved;
    }
    client.handleWorkerMessage({ type: 'ready' });
    client.search('domain');
    const before = client.currentQueryId;
    client.init({ primaryData: fixPrimary, shardsManifest: fixManifest, baseUrl: '/s' });
    assert.equal(client.currentQueryId, before + 1);
    assert.equal(client.isReady, false);
    client.handleWorkerMessage({ type: 'final_results', queryId: before, results: [] });
    assert.equal(results.length, 0);
  });
});

describe('E2: aborted shard fetches report ERR_CANCELLED', () => {
  it('maps an abort during fetch to ERR_CANCELLED', async () => {
    const controller = new AbortController();
    controller.abort();
    await assert.rejects(
      engineMod.fetchShard('shard_a', {
        baseUrl: '/s',
        manifest: fixManifest,
        signal: controller.signal,
        fetchImpl: async () => {
          throw new DOMException('The operation was aborted.', 'AbortError');
        },
      }),
      (err) => err.code === 'ERR_CANCELLED' && err.message.includes('"shard_a"')
    );
  });

  it('maps an abort while reading the body to ERR_CANCELLED, not ERR_SHARD_CORRUPT', async () => {
    const controller = new AbortController();
    await assert.rejects(
      engineMod.fetchShard('shard_a', {
        baseUrl: '/s',
        manifest: fixManifest,
        signal: controller.signal,
        fetchImpl: async () => ({
          ok: true,
          status: 200,
          json: async () => {
            controller.abort();
            throw new DOMException('The operation was aborted.', 'AbortError');
          },
        }),
      }),
      (err) => err.code === 'ERR_CANCELLED' && err.message.includes('"shard_a"')
    );
  });
});

describe('E3: a cancelled load reports loaded: false', () => {
  it('returns { shard: null, loaded: false, cancelled: true }', async () => {
    const engine = new TwoTierSearchEngine(fixPrimary, {}, fixManifest);
    const res = await engineMod.ensureShardLoaded(engine, 'shard_a', async () => deltaShard('a'), () => true);
    assert.deepEqual(res, { shard: null, loaded: false, cancelled: true });
    assert.equal(engine.hasShard('shard_a'), false);
  });
});

describe('E5: worker message loop (fake self harness)', () => {
  const tick = () => new Promise((r) => setTimeout(r, 0));

  async function loadWorker(tag) {
    const posted = [];
    const signals = [];
    const urls = [];
    globalThis.self = { postMessage: (m) => posted.push(m) };
    globalThis.fetch = (url, init) => {
      const signal = init && init.signal;
      signals.push(signal);
      urls.push(url);
      return new Promise((resolve, reject) => {
        signal.addEventListener('abort', () => reject(new DOMException('The operation was aborted.', 'AbortError')));
      });
    };
    await import(`../src/scripts/search-worker.js?harness=${tag}`);
    const send = (data) => globalThis.self.onmessage({ data });
    return { posted, signals, urls, send };
  }

  const initMsg = { type: 'init', primaryData: fixPrimary, shardsManifest: fixManifest, baseUrl: '/s' };
  const savedSelf = globalThis.self;
  const savedFetch = globalThis.fetch;
  const restore = () => {
    globalThis.self = savedSelf;
    globalThis.fetch = savedFetch;
  };

  it('aborts the previous query fetch on a new search, and on cancel', async () => {
    try {
      const { posted, signals, send } = await loadWorker('search');
      await send(initMsg);
      assert.equal(posted.at(-1).type, 'ready');
      send({ type: 'search', queryId: 1, query: 'domain' });
      await tick();
      assert.equal(signals.length, 1);
      assert.equal(signals[0].aborted, false);
      send({ type: 'search', queryId: 2, query: 'domain' });
      await tick();
      assert.equal(signals[0].aborted, true);
      assert.equal(signals[1].aborted, false);
      send({ type: 'cancel', queryId: 2 });
      await tick();
      assert.equal(signals[1].aborted, true);
      // Neither stale query posts an error or final results.
      assert.equal(posted.filter((m) => m.type === 'error' || m.type === 'final_results').length, 0);
    } finally {
      restore();
    }
  });

  it('a successful re-init aborts the in-flight query, which posts nothing, and later searches use the new baseUrl', async () => {
    try {
      const { posted, signals, urls, send } = await loadWorker('reinit-ok');
      await send(initMsg);
      send({ type: 'search', queryId: 1, query: 'domain' });
      await tick();
      assert.deepEqual(urls, ['/s/shards/shard_a.json']);
      const mark = posted.length;
      await send({ ...initMsg, baseUrl: '/two' });
      await tick();
      assert.equal(signals[0].aborted, true);
      // After the re-init only the new 'ready' is posted; the aborted query 1 posts nothing.
      assert.deepEqual(posted.slice(mark).map((m) => m.type), ['ready']);
      send({ type: 'search', queryId: 2, query: 'domain' });
      await tick();
      assert.deepEqual(urls, ['/s/shards/shard_a.json', '/two/shards/shard_a.json']);
      assert.equal(signals[1].aborted, false);
    } finally {
      restore();
    }
  });

  it('aborts the in-flight query on re-init and clears the session after a failed init', async () => {
    try {
      const { posted, signals, send } = await loadWorker('init');
      await send(initMsg);
      send({ type: 'search', queryId: 1, query: 'domain' });
      await tick();
      await send({ type: 'init', primaryData: fixPrimary, shardsManifest: fixManifest });
      await tick();
      assert.equal(signals[0].aborted, true);
      const initErr = posted.find((m) => m.type === 'error');
      assert.equal(initErr.code, 'ERR_MISSING_BASE_URL');
      assert.equal(initErr.queryId, undefined);
      await send({ type: 'search', queryId: 2, query: 'domain' });
      const notInit = posted.filter((m) => m.type === 'error').at(-1);
      assert.equal(notInit.code, 'ERR_NOT_INITIALIZED');
      assert.equal(notInit.queryId, 2);
      assert.equal(signals.length, 1);
    } finally {
      restore();
    }
  });
});
