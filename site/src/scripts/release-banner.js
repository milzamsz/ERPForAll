/** Target-version release navigation shared with scripts/doc_adapter.py. */
import releaseSchema from '../../../docs/schema/releases.v1.schema.json' with { type: 'json' };
const VERSION = new RegExp(releaseSchema.properties.releases.items.properties.version.pattern);
const STABLE_VERSION = new RegExp(releaseSchema.properties.latest_stable.pattern);
const exactMatch = (pattern, value) => typeof value === 'string' && pattern.exec(value)?.[0] === value;
function validate(lang, version, page, anchor, base) {
  if (!['en', 'id'].includes(lang)) throw new Error('Invalid language');
  if (typeof version !== 'string' || version.length > 100 || !exactMatch(VERSION, version)) throw new Error('Invalid version');
  if (typeof page !== 'string' || page.length > 500 || !/^[a-z0-9_-]+(?:\/[a-z0-9_-]+)*$/.test(page)) throw new Error('Invalid page ID');
  if (anchor != null && (typeof anchor !== 'string' || anchor.length > 200 || !/^[a-z0-9][a-z0-9-]*$/.test(anchor))) throw new Error('Invalid anchor');
  if (typeof base !== 'string' || base.length > 200 || !/^\/(?:[a-zA-Z0-9_-]+\/)*$/.test(base)) throw new Error('Invalid base');
}
export function resolveSwitcher(inventories, page, anchor, lang, version, base = '/') {
  validate(lang, version, page, anchor, base);
  const versions = inventories?.versions ?? (inventories?.version === version ? {[version]: inventories} : {});
  if (!Object.hasOwn(versions, version)) throw new Error(`Unknown version: ${version}`);
  const target = versions[version];
  if (!target?.pages || typeof target.pages !== 'object' || Array.isArray(target.pages) || Object.keys(target.pages).length > 10000) throw new Error('Invalid target inventory');
  if (target.aliases != null && (typeof target.aliases !== 'object' || Array.isArray(target.aliases))) throw new Error('Invalid page aliases');
  const targetPage = Object.hasOwn(target.aliases ?? {}, page) ? target.aliases[page] : page;
  validate(lang, version, targetPage, anchor, base);
  const locales = Object.hasOwn(target.pages, targetPage) ? target.pages[targetPage] : {};
  if (!locales || typeof locales !== 'object' || Array.isArray(locales)) throw new Error('Invalid target page locales');
  const entry = Object.hasOwn(locales, lang) ? locales[lang] : null;
  const prefix = `${base}${lang}/${version}/`;
  if (entry === null || entry === undefined) return {status: 'page_missing', url: `${prefix}unavailable/?page=${encodeURIComponent(page)}`, notice_required: true};
  if (!entry || typeof entry !== 'object' || !Array.isArray(entry.anchors) || entry.anchors.length > 10000) throw new Error('Invalid target page');
  for (const declaredAnchor of entry.anchors) validate(lang, version, targetPage, declaredAnchor, base);
  const aliases = entry.anchor_aliases ?? {};
  if (!aliases || typeof aliases !== 'object' || Array.isArray(aliases) || Object.keys(aliases).length > 10000) throw new Error('Invalid anchor aliases');
  for (const [oldAnchor, newAnchor] of Object.entries(aliases)) {
    if (typeof newAnchor !== 'string') throw new Error('Invalid anchor aliases');
    validate(lang, version, targetPage, oldAnchor, base);
    validate(lang, version, targetPage, newAnchor, base);
    if (!entry.anchors.includes(newAnchor)) throw new Error('Invalid anchor alias target');
  }
  const targetAnchor = Object.hasOwn(aliases, anchor) ? aliases[anchor] : anchor;
  validate(lang, version, targetPage, targetAnchor, base);
  const url = `${prefix}${targetPage}/`;
  if (targetAnchor && !entry.anchors.includes(targetAnchor)) return {status: 'anchor_missing', url: `${url}?missing_anchor=${encodeURIComponent(anchor)}`, notice_required: true};
  return {status: 'match', url: url + (targetAnchor ? `#${targetAnchor}` : ''), notice_required: false};
}
export function getStatusBanner(data, version, page = null, anchor = null, inventories = null, lang = 'en', base = '/') {
  validate(lang, version, page ?? 'index', anchor, base);
  if (!data || !Array.isArray(data.releases) || data.releases.length > 1000) throw new Error('Invalid releases');
  if (Object.keys(data).some(k => !["schema", "latest_stable", "releases"].includes(k))) throw new Error("Unknown release data field");
  if (Object.hasOwn(data, "schema") && data.schema !== 1) throw new Error("Invalid release schema");
  const entries = new Map();
  for (const release of data.releases) {
    if (!release || typeof release !== 'object') throw new Error('Invalid release entry');
    if (Object.keys(release).some(k => !['version', 'status', 'manifest_path', 'release_date', 'banner_notice'].includes(k))) throw new Error('Unknown release entry field');
    validate(lang, release.version, 'index', null, base);
    if (entries.has(release.version) || !['supported', 'unsupported', 'development', 'lts'].includes(release.status)) throw new Error('Invalid release entry');
    if (release.banner_notice != null && (typeof release.banner_notice !== 'string' || release.banner_notice.length > 2000)) throw new Error('Invalid banner notice');
    entries.set(release.version, release);
  }
  if (!entries.has(version)) throw new Error(`Unknown version: ${version}`);
  if (data.latest_stable != null && !exactMatch(STABLE_VERSION, data.latest_stable)) throw new Error('Invalid latest stable version');
  if (data.latest_stable != null && !entries.has(data.latest_stable)) throw new Error(`Unknown version: ${data.latest_stable}`);
  if (version === data.latest_stable) return null;
  let selected = null, url = null;
  if (page && inventories) {
    const candidates = [...entries.keys()].filter(v => v !== 'next' && !v.split('+')[0].includes('-') && ['supported', 'lts'].includes(entries.get(v).status)).sort((a, b) => {
      const aa = a.split('+')[0].split('.').map(BigInt), bb = b.split('+')[0].split('.').map(BigInt);
      for (let i = 0; i < 3; i++) if (aa[i] !== bb[i]) return bb[i] > aa[i] ? 1 : -1;
      return 0;
    });
    for (const candidate of candidates) {
      const target = resolveSwitcher(inventories, page, anchor, lang, candidate, base);
      if (target.status === 'match') { selected = candidate; url = target.url; break; }
    }
  }
  const entry = entries.get(version);
  return {version, status: entry.status, message: entry.banner_notice || (version === 'next' ? 'Documentation reflects unreleased development.' : `Release ${version} is ${entry.status}. Please see the latest stable documentation.`), latest_stable: selected ?? data.latest_stable, latest_stable_url: url};
}
export function parseRoute(path, base = '/') {
  validate('en', 'next', 'index', null, base);
  if (typeof path !== 'string' || path.length > 1000 || !path.startsWith(base) || !path.endsWith('/')) throw new Error('Invalid canonical route');
  const parts = path.slice(base.length, -1).split('/');
  const [lang, version, ...rest] = parts;
  const page = rest.join('/');
  validate(lang, version, page, null, base);
  return {lang, version, page};
}
function show(document, id, message, role = 'status') {
  const node = document.getElementById(id);
  if (!node) throw new Error(`Missing release navigation mount: ${id}`);
  node.setAttribute('role', role);
  node.textContent = message;
  node.hidden = false;
  return node;
}
export function renderBanner(document, banner) {
  const node = document.getElementById('release-status-banner');
  if (!node) throw new Error('Missing release navigation mount: release-status-banner');
  node.replaceChildren();
  node.setAttribute('role', 'status');
  node.hidden = banner === null;
  if (!banner) return;
  node.textContent = banner.message;
  if (banner.latest_stable_url) {
    const link = document.createElement('a');
    link.href = banner.latest_stable_url;
    link.textContent = ` See release ${banner.latest_stable}.`;
    node.append(link);
  }
}
export function renderNavigationNotice(document, location) {
  const params = new URLSearchParams(location.search);
  const anchor = params.get('missing_anchor');
  if (anchor !== null) {
    validate('en', 'next', 'index', anchor, '/');
    show(document, 'release-navigation-notice', `Section ${anchor} is unavailable in this version. Showing the top of the page.`);
  }
}
export function renderUnavailablePage(document, location, inventories = null, base = "/") {
  try {
    const page = new URLSearchParams(location.search).get('page');
    const {lang, version} = parseRoute(location.pathname, base);
    validate(lang, version, page, null, base);
    show(document, 'unavailable-page', lang === 'id' ? `Halaman ${page} tidak tersedia dalam bahasa atau versi ini.` : `The page ${page} is unavailable in this language or version.`);
    if (inventories) {
      const node = document.getElementById('unavailable-page');
      for (const version of Object.keys(inventories.versions ?? {})) {
        const target = resolveSwitcher(inventories, page, null, lang, version, base);
        if (target.status === 'match') {
          const link = document.createElement('a');
          link.href = target.url;
          link.textContent = ` ${version}`;
          node.append(link);
        }
      }
    }
  } catch (error) {
    show(document, 'release-navigation-error', `Release navigation failed: ${error.message}`, 'alert');
  }
}
async function boundedResponseText(response) {
  if (!response.body?.getReader) {
    const text = await response.text();
    if (new TextEncoder().encode(text).byteLength > 1_000_000) throw new Error('Release data exceeds byte limit');
    return text;
  }
  const reader = response.body.getReader();
  const decoder = new TextDecoder('utf-8', {fatal: true});
  let bytes = 0, text = '';
  try {
    while (true) {
      const chunk = await reader.read();
      if (chunk.done) break;
      bytes += chunk.value.byteLength;
      if (bytes > 1_000_000) {
        await reader.cancel();
        throw new Error('Release data exceeds byte limit');
      }
      text += decoder.decode(chunk.value, {stream: true});
    }
    return text + decoder.decode();
  } finally { reader.releaseLock(); }
}
export async function initReleaseBanner(options = {}) {
  const document = options.document ?? globalThis.document;
  const location = options.location ?? globalThis.location;
  const base = options.base ?? '/';
  try {
    const route = parseRoute(options.currentPath ?? location.pathname, base);
    const anchor = decodeURIComponent((options.currentHash ?? location.hash).replace(/^#/, '')) || null;
    renderNavigationNotice(document, location);
    // Static metadata, when the page embeds it, is validated and displayed before requesting mutable status.
    // Pages without it go straight to releases.json; an absent snapshot is not invalid release data.
    if (options.releasesData !== undefined) {
      renderBanner(document, getStatusBanner(options.releasesData, route.version, route.page, anchor, options.inventories, route.lang, base));
    }
    const response = await (options.fetch ?? globalThis.fetch)(options.releasesUrl ?? `${base}releases.json`);
    if (!response.ok) throw new Error(`HTTP ${response.status}`);
    const body = await boundedResponseText(response);
    renderBanner(document, getStatusBanner(JSON.parse(body), route.version, route.page, anchor, options.inventories, route.lang, base));
  } catch (error) {
    show(document, 'release-navigation-error', `Release navigation failed: ${error.message}`, 'alert');
  }
}
export function setupVersionSwitcher(inventories, lang, version, page, options = {}) {
  const document = options.document ?? globalThis.document;
  const location = options.location ?? globalThis.location;
  const base = options.base ?? '/';
  validate(lang, version, page, null, base);
  const switcher = document.getElementById('version-locale-switcher');
  if (!switcher) throw new Error('Missing release navigation mount: version-locale-switcher');
  switcher.addEventListener('change', event => {
    try {
      const option = event.target.selectedOptions[0];
      if (!option) throw new Error('Missing switcher selection');
      const anchor = decodeURIComponent(location.hash.replace(/^#/, '')) || null;
      const target = resolveSwitcher(inventories, page, anchor, option.dataset.lang, option.dataset.version, base);
      location.href = target.url;
    } catch (error) { show(document, 'release-navigation-error', `Release navigation failed: ${error.message}`, 'alert'); }
  });
}
