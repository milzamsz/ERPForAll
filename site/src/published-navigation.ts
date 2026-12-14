// SPDX-License-Identifier: MIT OR Apache-2.0
import { defineRouteMiddleware } from '@astrojs/starlight/route-data';
import { publishedDocSlugs, publishedSlug } from './published-docs';

export const onRequest = defineRouteMiddleware((context) => {
  const route = context.locals.starlightRoute;

  function publishedHref(href: string): string {
    if (!href.startsWith('/')) return href;
    const slug = publishedSlug(href);
    if (publishedDocSlugs.has(slug)) return href;
    const englishSlug = slug.replace(/^id(?=\/|$)/, 'en');
    if (!publishedDocSlugs.has(englishSlug)) return href;
    const base = import.meta.env.BASE_URL.replace(/\/$/, '');
    return `${base}/${englishSlug}/`;
  }

  // Starlight caches the original sidebar across pages in a locale.
  function resolveSidebar(entries: typeof route.sidebar): typeof route.sidebar {
    return entries.map((entry) => entry.type === 'group'
      ? { ...entry, entries: resolveSidebar(entry.entries) }
      : { ...entry, href: publishedHref(entry.href) });
  }

  if (route.locale === 'id') {
    route.sidebar = resolveSidebar(route.sidebar);
    const { prev, next } = route.pagination;
    route.pagination = {
      prev: prev && { ...prev, href: publishedHref(prev.href) },
      next: next && { ...next, href: publishedHref(next.href) },
    };
  }
  route.siteTitleHref = publishedHref(route.siteTitleHref);
  route.head = route.head.filter(({ tag, attrs }) =>
    tag !== 'link' || attrs?.rel !== 'alternate' || typeof attrs.hreflang !== 'string' ||
    typeof attrs.href !== 'string' || publishedDocSlugs.has(publishedSlug(new URL(attrs.href, context.url).pathname)),
  );
});
