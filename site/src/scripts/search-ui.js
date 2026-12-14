/**
 * Search dialog for the documentation header (ADR 0043 §4): loads this language/version's index on first open,
 * runs queries in the search worker through DocSearchClient and renders results as text only (no HTML sinks).
 *
 * Licence: MIT OR Apache-2.0
 */
const PAGE_ID_RE = /^[a-z0-9_-]+(?:\/[a-z0-9_-]+)*$/;
const ENTITIES = { '&amp;': '&', '&lt;': '<', '&gt;': '>', '&quot;': '"', '&#39;': "'" };

/** The engine escapes snippets for HTML; the dialog writes text nodes, so turn the five entities back into text. */
export function plainSnippet(snippet) {
  return typeof snippet === 'string' ? snippet.replace(/&(?:amp|lt|gt|quot|#39);/g, entity => ENTITIES[entity]) : '';
}

/** Canonical page URL for a search result; throws on a page id outside the published route shape. */
export function resultHref(base, lang, version, pageId) {
  if (pageId === 'index') return `${base}${lang}/`;
  if (typeof pageId !== 'string' || !PAGE_ID_RE.test(pageId)) throw new Error(`Invalid page id in search results: ${JSON.stringify(pageId)}`);
  return `${base}${lang}/${version}/${pageId}/`;
}

/** Language and version of the current page; the landing page (/<lang>/) searches the development version. */
export function routeScope(pathname, base) {
  const [lang, version] = pathname.slice(base.length).split('/');
  return { lang: lang === 'id' ? 'id' : 'en', version: version && version !== 'unavailable' ? version : 'next' };
}

async function fetchJson(url) {
  const response = await fetch(url);
  if (!response.ok) throw new Error(`HTTP ${response.status} for ${url}`);
  return response.json();
}

export function mountSearch(root, { base, workerUrl, createClient }) {
  const open = root.querySelector('[data-search-open]');
  const dialog = root.querySelector('dialog');
  const input = dialog.querySelector('input[type=search]');
  const list = dialog.querySelector('[data-search-results]');
  const status = dialog.querySelector('[data-search-status]');
  const { lang, version } = routeScope(location.pathname, base);
  let client = null, loading = null, timer = 0, lastQuery = '';

  const setStatus = message => { status.textContent = message; };
  const fail = error => setStatus(`Search is unavailable: ${error.message || error.code || String(error)}`);

  function render(results, final) {
    list.replaceChildren();
    for (const result of results) {
      let href;
      try { href = resultHref(base, lang, version, result.page_id); } catch (error) { fail(error); continue; }
      const item = document.createElement('li');
      const link = document.createElement('a');
      link.href = href;
      const title = document.createElement('span');
      title.className = 'doc-search-result-title';
      title.textContent = result.title;
      const snippet = document.createElement('span');
      snippet.className = 'doc-search-result-snippet';
      snippet.textContent = plainSnippet(result.snippet);
      link.append(title, snippet);
      item.append(link);
      list.append(item);
    }
    if (!lastQuery) setStatus('Type to search titles, headings and page text.');
    else if (!results.length) setStatus(final ? `No pages match "${lastQuery}".` : 'Searching…');
    else setStatus(`${results.length} ${results.length === 1 ? 'page' : 'pages'}${final ? '' : ', still searching page text…'}`);
  }

  function ensureClient() {
    if (loading) return loading;
    setStatus('Loading the search index…');
    loading = (async () => {
      const indexBase = `${base}search/${lang}/${version}`;
      const [primaryData, shardsManifest] = await Promise.all([fetchJson(`${indexBase}/primary.json`), fetchJson(`${indexBase}/shards_manifest.json`)]);
      client = createClient({ workerUrl, lang, version,
        onResults: ({ stage, results }) => render(results, stage === 'final_results'),
        onError: fail,
        onWarning: warning => setStatus(typeof warning === 'string' ? warning : warning?.message ?? 'Search results are partial.') });
      client.init({ primaryData, shardsManifest, baseUrl: indexBase });
      setStatus('Type to search titles, headings and page text.');
      if (input.value.trim()) query();
    })().catch(error => { loading = null; fail(error); });
    return loading;
  }

  function query() {
    lastQuery = input.value.trim();
    if (client) client.search(lastQuery);
  }

  function show() {
    if (!dialog.open) dialog.showModal();
    input.focus();
    input.select();
    ensureClient();
  }

  open.disabled = false;
  open.addEventListener('click', show);
  document.addEventListener('keydown', event => {
    if ((event.metaKey || event.ctrlKey) && event.key.toLowerCase() === 'k') { event.preventDefault(); show(); }
    else if (event.key === '/' && !dialog.open && !/^(?:INPUT|TEXTAREA|SELECT)$/.test(document.activeElement?.tagName ?? '')
      && !document.activeElement?.isContentEditable) { event.preventDefault(); show(); }
  });
  input.addEventListener('input', () => { clearTimeout(timer); timer = setTimeout(query, 120); });
  dialog.addEventListener('keydown', event => {
    const links = [...list.querySelectorAll('a')];
    if (!links.length || !['ArrowDown', 'ArrowUp', 'Enter'].includes(event.key)) return;
    const at = links.indexOf(document.activeElement);
    if (event.key === 'Enter') {
      if (at === -1) { event.preventDefault(); links[0].click(); }
      return;
    }
    event.preventDefault();
    const next = event.key === 'ArrowDown' ? Math.min(at + 1, links.length - 1) : at - 1;
    (next < 0 ? input : links[next]).focus();
  });
  dialog.addEventListener('click', event => { if (event.target === dialog) dialog.close(); });
  dialog.querySelector('[data-search-close]').addEventListener('click', () => dialog.close());
}
