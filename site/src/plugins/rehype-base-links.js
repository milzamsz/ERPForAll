/**
 * HTML link normalization for a deployment under a sub-path and for exported Markdown routes.
 * Deployment under a sub-path (for example /documentation): authored and exported Markdown links are
 * root-absolute canonical routes (/en/next/<page-id>/#anchor, ADR 0043 §2), which Astro does not prefix
 * with `base`. Prefix every root-absolute href/src that does not already carry the base.
 * The Markdown export links pages as /<lang>/<version>/<page-id>.md (ADR 0043 §2); in HTML the same page is
 * /<lang>/<version>/<page-id>/, so those links are rewritten to the HTML route (anchor kept).
 * Run after rehype-raw. A base of "/" only applies the .md rewrite.
 */
const MD_ROUTE_RE = /^(\/(?:en|id)\/[^/]+\/[^?#]+)\.md((?:\?[^#]*)?(?:#.*)?)$/;
export function htmlRoute(url) {
  const m = MD_ROUTE_RE.exec(url);
  return m ? `${m[1]}/${m[2]}` : url;
}
const BASE_RE = /^\/(?:[A-Za-z0-9_-]+(?:\/[A-Za-z0-9_-]+)*)?$/;
const ATTRIBUTES = { a: 'href', img: 'src', source: 'src' };
export function normalizeBase(base) {
  if (typeof base !== 'string' || !BASE_RE.test(base)) throw new Error(`Invalid base path ${JSON.stringify(base)}`);
  return base === '/' ? '' : base;
}
export function rehypeBaseLinks(options = {}) {
  const prefix = normalizeBase(options.base ?? '/');
  return function transform(tree) {
    const pending = [tree];
    while (pending.length) {
      const node = pending.pop();
      const attribute = node.type === 'element' ? ATTRIBUTES[node.tagName] : undefined;
      const value = attribute ? node.properties?.[attribute] : undefined;
      if (typeof value === 'string' && value.startsWith('/') && !value.startsWith('//')) {
        // Idempotent: a value that already carries the base is normalized without its prefix and gets it back.
        const carries = prefix && (value === prefix || value.startsWith(`${prefix}/`));
        const route = carries ? value.slice(prefix.length) || '/' : value;
        const html = node.tagName === 'a' ? htmlRoute(route) : route;
        const result = prefix ? prefix + html : html;
        if (result !== value) node.properties[attribute] = result;
      }
      for (const child of node.children ?? []) pending.push(child);
    }
  };
}
export default rehypeBaseLinks;
