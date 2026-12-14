/**
 * ADR 0043: consume empty explicit anchors for H2/H3 section IDs. Run after
 * rehype-raw. CommonMark places standalone inline anchors inside paragraphs.
 * The sole metadata key is file.data.astro.headings (Astro's documented shape).
 * Astro's later collector preserves these IDs; H1/H4–H6 remain generator-owned.
 */
const ANCHOR_ID_RE = /^[a-z0-9][a-z0-9-]*$/;
const text = node => node.type === 'text' ? node.value : (node.children ?? []).map(text).join('');
const whitespace = node => node.type === 'text' && !node.value.trim();
function emptyAnchor(node) {
  if (node?.type === 'element' && node.tagName === 'p') {
    const meaningful = node.children.filter(child => !whitespace(child));
    if (meaningful.length !== 1) return null;
    node = meaningful[0];
  }
  if (node?.type !== 'element' || node.tagName !== 'a' || typeof node.properties?.id !== 'string' || node.children.length !== 0) return null;
  return node;
}
export function rehypeHeadingAnchors() {
  return function transform(tree, file) {
    const headings = [];
    const seen = new Set();
    function fail(reason, node, ruleId) {
      file.fail(reason, { place: node.position, source: 'erpforall-heading-anchors', ruleId });
    }
    const sourceBytes = typeof file.value === 'string' ? Buffer.byteLength(file.value, 'utf8') : file.value.byteLength;
    if (sourceBytes > 1024 * 1024) fail('Markdown input exceeds 1048576 bytes', tree, 'ERR_MARKDOWN_LIMIT');
    // Inspect iteratively before either recursive transform/text walk touches input.
    const pending = [{ node: tree, depth: 0 }];
    let count = 0;
    while (pending.length) {
      const { node, depth } = pending.pop();
      if (depth > 256) fail('Markdown tree depth exceeds 256', node, 'ERR_MARKDOWN_LIMIT');
      if (++count > 100000) fail('Markdown tree node count exceeds 100000', node, 'ERR_MARKDOWN_LIMIT');
      for (const child of node.children ?? []) pending.push({ node: child, depth: depth + 1 });
    }
    function walk(node) {
      if (!Array.isArray(node.children)) return;
      for (let index = 0; index < node.children.length; index++) {
        const heading = node.children[index];
        if (heading.type !== 'element' || !['h2', 'h3'].includes(heading.tagName)) {
          walk(heading);
          continue;
        }
        const label = text(heading).trim();
        let preceding = index - 1;
        while (preceding >= 0 && (whitespace(node.children[preceding]) || node.children[preceding].type === 'comment')) preceding--;
        const anchor = emptyAnchor(node.children[preceding]);
        if (!anchor) fail(`Heading '${label}' missing explicit '<a id="..."></a>' anchor on preceding line`, heading, 'ERR_MISSING_HEADING_ANCHOR');
        const id = anchor.properties.id;
        if (!ANCHOR_ID_RE.test(id)) fail(`Invalid anchor ID '${id}': must match '^[a-z0-9][a-z0-9-]*$'`, anchor, 'ERR_INVALID_ANCHOR_ID');
        if (seen.has(id)) fail(`Duplicate anchor ID '${id}' in document`, anchor, 'ERR_DUPLICATE_ANCHOR_ID');
        seen.add(id);
        heading.properties ??= {};
        heading.properties.id = id;
        node.children.splice(preceding, 1);
        index--;
        headings.push({ depth: Number(heading.tagName[1]), text: label, slug: id });
      }
    }
    walk(tree);
    file.data.astro ??= {};
    file.data.astro.headings = headings;
  };
}
export default rehypeHeadingAnchors;
