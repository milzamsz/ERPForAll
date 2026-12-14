import { existsSync, readFileSync } from 'node:fs';
import { defineConfig } from 'astro/config';
import { unified } from '@astrojs/markdown-remark';
import starlight from '@astrojs/starlight';
import rehypeRaw from 'rehype-raw';
import rehypeHeadingAnchors from './src/plugins/rehype-heading-anchors.js';
import rehypeTitleHeading from './src/plugins/rehype-title-heading.js';
import rehypeBaseLinks, { normalizeBase } from './src/plugins/rehype-base-links.js';
import { runtimeLicenseAudit } from './src/plugins/runtime-licenses.js';

// Deployment target. The deploy sets DOC_SITE_BASE=/ERPForAll and DOC_SITE_URL=https://indoerp.github.io
// (scripts/build-doc-site.sh validates both). The default is a site served from the root.
const base = process.env.DOC_SITE_BASE ?? '/';
normalizeBase(base);
const siteUrl = process.env.DOC_SITE_URL ?? 'https://docs.erpforall.org';
// scripts/build-doc-site.sh assembles the published pages and releases.json here (gitignored).
const generated = process.env.DOC_SITE_GENERATED === '1';
// Enable locale chrome only where the assembly exported pages. PublishedDocs limits the
// static paths to those exported entries (ADR 0043 §2).
const localeLabels = { en: { label: 'English', lang: 'en' }, id: { label: 'Bahasa Indonesia', lang: 'id' } };
const locales = Object.fromEntries(Object.entries(localeLabels).filter(([code]) =>
  !generated || existsSync(new URL(`./.generated/content/docs/${code}/`, import.meta.url))));
// Topical sidebar from docs/site-navigation.json. scripts/doc_site_assemble.py has already checked that every
// published page is in exactly one group; Starlight refuses a slug that does not exist. Slugs omit the locale.
function navigationSidebar() {
  const nav = JSON.parse(readFileSync(new URL('./.generated/navigation.json', import.meta.url), 'utf8'));
  const version = 'next';
  return [
    { label: 'Overview', slug: 'index' },
    ...nav.groups.map(group => ({
      label: group.label,
      items: group.items.map(item => ({ label: item.label, slug: `${version}/${item.page}` })),
    })),
  ];
}

// Keep Starlight's renderer and 404, and replace its fallback-generating static paths.
function publishedDocsOnly(integration) {
  if (!generated) return integration;
  const setup = integration.hooks['astro:config:setup'];
  return {
    ...integration,
    hooks: {
      ...integration.hooks,
      async 'astro:config:setup'(options) {
        let replaced = false;
        await setup({
          ...options,
          injectRoute(route) {
            if (route.entrypoint === '@astrojs/starlight/routes/static/index.astro') {
              replaced = true;
              options.injectRoute({ ...route, entrypoint: './src/PublishedDocs.astro' });
              return;
            }
            options.injectRoute(route);
          },
        });
        if (!replaced) throw new Error('Unable to find the Starlight static docs route');
      },
    },
  };
}

export default defineConfig({
  // The search worker imports the search engine as an ES module.
  vite: { plugins: [runtimeLicenseAudit()], worker: { format: 'es' } },
  site: siteUrl,
  base,
  // The site has no root locale: send the bare base path to the English landing page.
  redirects: { '/': `${base === '/' ? '' : base}/en/` },
  ...(generated ? { publicDir: './.generated/public' } : {}),
  markdown: {
    processor: unified({ rehypePlugins: [rehypeRaw, rehypeTitleHeading, rehypeHeadingAnchors, [rehypeBaseLinks, { base }]] }),
  },
  integrations: [
    publishedDocsOnly(starlight({
      title: 'ERPForAll Docs',
      description: 'Install ERPForAll, run daily operations, and build addons.',
      logo: { src: './src/assets/logo.svg' },
      defaultLocale: 'en',
      locales,
      // Search is our own index and worker (ADR 0043 §4), mounted by the Search override below.
      pagefind: false,
      ...(generated ? {
        sidebar: navigationSidebar(),
        routeMiddleware: './src/published-navigation.ts',
      } : {}),
      lastUpdated: false,
      customCss: [
        './src/styles/custom.css',
      ],
      components: {
        PageFrame: './src/components/ReleasePageFrame.astro',
        Search: './src/components/DocSearch.astro',
        SiteTitle: './src/components/SiteTitle.astro',
        PageTitle: './src/components/ReleasePageTitle.astro',
        ...(generated ? { LanguageSelect: './src/components/PublishedLanguageSelect.astro' } : {}),
      },
      tableOfContents: {
        minHeadingLevel: 2,
        maxHeadingLevel: 3,
      },
    })),
  ],
});
