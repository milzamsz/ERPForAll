import test from 'node:test';
import assert from 'node:assert/strict';
import { unified } from 'unified';
import remarkParse from 'remark-parse';
import remarkRehype from 'remark-rehype';
import rehypeRaw from 'rehype-raw';
import { VFile } from 'vfile';
import { rehypeBaseLinks, normalizeBase, htmlRoute } from '../src/plugins/rehype-base-links.js';

async function links(markdown, base) {
  const processor = unified().use(remarkParse).use(remarkRehype, { allowDangerousHtml: true }).use(rehypeRaw).use(rehypeBaseLinks, { base });
  const file = new VFile({ path: 'page.md', value: markdown });
  const tree = await processor.run(processor.parse(file), file);
  const found = [];
  (function walk(node) {
    if (node.tagName === 'a' && node.properties?.href) found.push(node.properties.href);
    if (node.tagName === 'img' && node.properties?.src) found.push(node.properties.src);
    for (const child of node.children ?? []) walk(child);
  })(tree);
  return found;
}
const md = '[a](/en/next/developer/x/#s) [b](/en/next/developer/y.md#t) ![i](/img/a.png) [c](https://example.com/en/) [d](#local) [e](rel/page/) [f](//cdn.example/x) [g](/documentation/en/next/z/)';

test('root-absolute links gain the deployment base, once', async () => {
  assert.deepEqual(await links(md, '/documentation'), [
    '/documentation/en/next/developer/x/#s', '/documentation/en/next/developer/y/#t', '/documentation/img/a.png',
    'https://example.com/en/', '#local', 'rel/page/', '//cdn.example/x', '/documentation/en/next/z/']);
});

test('a root base keeps routes and still turns .md routes into HTML routes', async () => {
  assert.deepEqual(await links(md, '/'), [
    '/en/next/developer/x/#s', '/en/next/developer/y/#t', '/img/a.png',
    'https://example.com/en/', '#local', 'rel/page/', '//cdn.example/x', '/documentation/en/next/z/']);
});

test('base validation rejects malformed values', () => {
  for (const bad of ['', 'documentation', '/documentation/', '/a b', '//x', '/..', '/A/', '/A b', undefined, 42]) {
    assert.throws(() => normalizeBase(bad), /Invalid base path/, String(bad));
  }
  assert.equal(normalizeBase('/'), '');
  assert.equal(normalizeBase('/documentation'), '/documentation');
  // capitals are valid: the public repository's Pages site is served under /ERPForAll
  assert.equal(normalizeBase('/ERPForAll'), '/ERPForAll');
});

test('only canonical release routes are rewritten from .md', () => {
  assert.equal(htmlRoute('/en/next/a/b.md?x=1#c'), '/en/next/a/b/?x=1#c');
  assert.equal(htmlRoute('/img/readme.md'), '/img/readme.md');
});
