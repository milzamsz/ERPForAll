import test from 'node:test';
import assert from 'node:assert/strict';
import { rehypeTitleHeading } from '../src/plugins/rehype-title-heading.js';

const el = (tagName, children) => ({ type: 'element', tagName, properties: {}, children });
const txt = value => ({ type: 'text', value });
const run = (children, title) => {
  const tree = { type: 'root', children };
  rehypeTitleHeading()(tree, { data: { astro: { frontmatter: { title } } } });
  return tree.children.filter(node => node.type === 'element').map(node => node.tagName);
};

test('leading H1 equal to the front-matter title is dropped, code formatting ignored', () => {
  const h1 = el('h1', [txt('The '), el('code', [txt('.erpaddon')]), txt(' package')]);
  assert.deepEqual(run([txt('\n'), h1, el('p', [txt('Body')])], 'The .erpaddon package'), ['p']);
});

test('an H1 that differs from the title stays visible', () => {
  assert.deepEqual(run([el('h1', [txt('Something else')]), el('p', [])], 'Title'), ['h1', 'p']);
});

test('an H1 that is not the first element stays', () => {
  assert.deepEqual(run([el('p', []), el('h1', [txt('Title')])], 'Title'), ['p', 'h1']);
});

test('no front-matter title leaves the tree unchanged', () => {
  const tree = { type: 'root', children: [el('h1', [txt('Title')])] };
  rehypeTitleHeading()(tree, { data: {} });
  assert.equal(tree.children.length, 1);
});
