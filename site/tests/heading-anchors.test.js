import test from 'node:test';
import assert from 'node:assert/strict';
import { unified } from 'unified';
import remarkParse from 'remark-parse';
import remarkRehype from 'remark-rehype';
import rehypeRaw from 'rehype-raw';
import { VFile } from 'vfile';
import { rehypeHeadingAnchors } from '../src/plugins/rehype-heading-anchors.js';

async function render(markdown) {
  const processor = unified().use(remarkParse).use(remarkRehype, { allowDangerousHtml: true }).use(rehypeRaw).use(rehypeHeadingAnchors);
  const file = new VFile({ path: 'fixture.md', value: markdown });
  const tree = await processor.run(processor.parse(file), file);
  return { tree, file };
}
function elements(tree, tag) {
  return (tree.children ?? []).flatMap(node => [...(node.tagName === tag ? [node] : []), ...elements(node, tag)]);
}

test('real CommonMark pipeline consumes paragraph-wrapped anchors and preserves inline heading content', async () => {
  const { tree, file } = await render('<a id="search-records"></a>\n\n## Mencari *rekod*\n\n<a id="write-records"></a>\n### Writing `records`\n');
  assert.deepEqual(elements(tree, 'h2').map(node => node.properties.id), ['search-records']);
  assert.deepEqual(elements(tree, 'h3').map(node => node.properties.id), ['write-records']);
  assert.equal(elements(tree, 'a').length, 0);
  assert.deepEqual(file.data.astro.headings, [
    { depth: 2, text: 'Mencari rekod', slug: 'search-records' },
    { depth: 3, text: 'Writing records', slug: 'write-records' },
  ]);
  assert.equal(Object.hasOwn(file.data, 'headings'), false);
});

for (const [name, source, reason, rule] of [
  ['missing', '## Heading', "Heading 'Heading' missing explicit '<a id=\"...\"></a>' anchor on preceding line", 'ERR_MISSING_HEADING_ANCHOR'],
  ['invalid', '<a id="Invalid_ID"></a>\n## Heading', "Invalid anchor ID 'Invalid_ID': must match '^[a-z0-9][a-z0-9-]*$'", 'ERR_INVALID_ANCHOR_ID'],
  ['duplicate', '<a id="same"></a>\n## First\n\n<a id="same"></a>\n### Second', "Duplicate anchor ID 'same' in document", 'ERR_DUPLICATE_ANCHOR_ID'],
  ['nonempty anchor', '<a id="bad">text</a>\n## Heading', "Heading 'Heading' missing explicit '<a id=\"...\"></a>' anchor on preceding line", 'ERR_MISSING_HEADING_ANCHOR'],
]) {
  test(`real pipeline reports ${name} through VFile`, async () => {
    await assert.rejects(render(source), error => {
      assert.equal(error.reason, reason);
      assert.equal(error.ruleId, rule);
      assert.equal(error.source, 'erpforall-heading-anchors');
      assert.equal(error.fatal, true);
      return true;
    });
  });
}

test('h1 and h4–h6 are outside section navigation and have no generated ids', async () => {
  const { tree, file } = await render('# Title\n\n#### Four\n\n##### Five\n\n###### Six');
  for (const tag of ['h1', 'h4', 'h5', 'h6']) assert.equal(elements(tree, tag)[0].properties.id, undefined);
  assert.deepEqual(file.data.astro.headings, []);
});


for (const [name, build, reason] of [
  ['bytes', () => ({ tree: { type: 'root', children: [] }, value: 'é'.repeat(524289) }), 'Markdown input exceeds 1048576 bytes'],
  ['depth', () => {
    const tree = { type: 'root', children: [] };
    let tail = tree;
    for (let i = 0; i < 257; i++) {
      const child = { type: 'element', tagName: 'blockquote', properties: {}, children: [] };
      tail.children.push(child);
      tail = child;
    }
    return { tree, value: '' };
  }, 'Markdown tree depth exceeds 256'],
  ['nodes', () => ({ tree: { type: 'root', children: Array.from({ length: 100000 }, () => ({ type: 'text', value: '' })) }, value: '' }), 'Markdown tree node count exceeds 100000'],
]) {
  test(`heading plugin bounds ${name} before recursive traversal`, () => {
    const { tree, value } = build();
    const file = new VFile({ path: 'bounded.md', value });
    assert.throws(() => rehypeHeadingAnchors()(tree, file), error => {
      assert.equal(error.reason, reason);
      assert.equal(error.ruleId, 'ERR_MARKDOWN_LIMIT');
      assert.equal(error.source, 'erpforall-heading-anchors');
      assert.equal(error.fatal, true);
      return true;
    });
  });
}
