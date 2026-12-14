import test from 'node:test';
import assert from 'node:assert/strict';
import { plainSnippet, resultHref, routeScope } from '../src/scripts/search-ui.js';
import { escapeSnippet } from '../src/scripts/search-engine.js';

test('snippets escaped by the engine come back as the original text', () => {
  const original = `a < b && c > "d" 'e'`;
  assert.equal(plainSnippet(escapeSnippet(original)), original);
  assert.equal(plainSnippet(undefined), '');
});

test('result links follow the canonical routes under the base', () => {
  assert.equal(resultHref('/documentation/', 'en', 'next', 'developer/addon-guide/models'), '/documentation/en/next/developer/addon-guide/models/');
  assert.equal(resultHref('/documentation/', 'en', 'next', 'index'), '/documentation/en/');
  for (const bad of ['../x', 'a//b', 'javascript:alert(1)', '', null]) assert.throws(() => resultHref('/', 'en', 'next', bad), /Invalid page id/);
});

test('search scope comes from the page route, the landing page searches next', () => {
  assert.deepEqual(routeScope('/documentation/en/next/developer/addon-guide/models/', '/documentation/'), { lang: 'en', version: 'next' });
  assert.deepEqual(routeScope('/documentation/en/', '/documentation/'), { lang: 'en', version: 'next' });
  assert.deepEqual(routeScope('/en/next/unavailable/', '/'), { lang: 'en', version: 'next' });
});
