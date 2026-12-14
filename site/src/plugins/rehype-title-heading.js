/**
 * Starlight renders the page title from front matter. Authored pages also open with `# Title`, which would show the
 * title twice. Drop that leading H1 only when its plain text equals the front-matter title; any other H1 stays, so a
 * title that drifted from the heading is still visible instead of silently disappearing.
 */
const text = node => node.type === 'text' ? node.value : (node.children ?? []).map(text).join('');
const normalize = value => value.replace(/\s+/g, ' ').trim();
export function rehypeTitleHeading() {
  return function transform(tree, file) {
    const title = file.data?.astro?.frontmatter?.title;
    if (typeof title !== 'string') return;
    const index = tree.children.findIndex(node => node.type === 'element');
    const first = tree.children[index];
    if (first?.tagName === 'h1' && normalize(text(first)) === normalize(title)) tree.children.splice(index, 1);
  };
}
export default rehypeTitleHeading;
