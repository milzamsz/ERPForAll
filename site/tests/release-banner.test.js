import test from 'node:test';
import assert from 'node:assert/strict';
import {readFileSync} from 'node:fs';
import {resolveSwitcher, getStatusBanner, parseRoute} from '../src/scripts/release-banner.js';
const fixture = JSON.parse(readFileSync(new URL('./fixtures/release-navigation.json', import.meta.url)));
test('shared target-version switch cases', () => {
  for (const c of fixture.switches) assert.deepEqual(resolveSwitcher(fixture.inventories, c.page, c.anchor, c.lang, c.version, '/docs/'), c.expected);
});
test('banner selects latest matching page and anchor', () => {
  for (const c of fixture.banners) assert.equal(getStatusBanner(fixture.releases, c.version, c.page, c.anchor, fixture.inventories, c.lang, '/docs/').latest_stable_url, c.expected_url);
});
test('unknown version fails', () => {
  assert.throws(() => resolveSwitcher(fixture.inventories, 'user/start', null, 'en', '9.0.0'), {message: 'Unknown version: 9.0.0'});
});
test('reject noncanonical and unsafe routes', () => {
  for (const path of ['/docs/en/1.0.0/user/start.html', '/docs/en/1.0.0/../secret/', '/docs/xx/1.0.0/user/start/']) assert.throws(() => parseRoute(path, '/docs/'));
});

import {initReleaseBanner, renderBanner, renderNavigationNotice, renderUnavailablePage, setupVersionSwitcher} from '../src/scripts/release-banner.js';
class Element {
  constructor() { this.children = []; this.attributes = {}; this.hidden = true; this.textContent = ''; }
  setAttribute(k, v) {this.attributes[k] = v;}
  replaceChildren() {this.children = []; this.textContent = '';}
  append(child) {this.children.push(child);}
  addEventListener(_, listener) {this.listener = listener;}
  set innerHTML(_) {throw new Error('Unsafe HTML sink');}
}
function dom() {
  const nodes = Object.fromEntries(['release-status-banner', 'release-navigation-error', 'release-navigation-notice', 'version-locale-switcher', 'unavailable-page'].map(id => [id, new Element()]));
  return {nodes, getElementById: id => nodes[id], createElement: () => new Element()};
}
test('static fallback remains visible on fetch or JSON failure', async () => {
  for (const fetch of [async () => {throw new Error('offline');}, async () => ({ok: true, text: async () => '{broken'})]) {
    const document = dom();
    await initReleaseBanner({document, location: {pathname: '/docs/en/1.0.0/user/start/', hash: '#old', search: ''}, base: '/docs/', releasesData: fixture.releases, inventories: fixture.inventories, fetch});
    assert.equal(document.nodes['release-status-banner'].hidden, false);
    assert.equal(document.nodes['release-status-banner'].children[0].href, '/docs/en/2.0.0/user/start/#new');
    assert.equal(document.nodes['release-navigation-error'].hidden, false);
    assert.equal(document.nodes['release-navigation-error'].attributes.role, 'alert');
  }
});
test('JSON banner notices are text, and notices survive target navigation', () => {
  const document = dom();
  const banner = getStatusBanner({...fixture.releases, releases: fixture.releases.releases.map(r => ({...r, banner_notice: '<img src=x onerror=evil()>'}))}, '1.0.0', 'user/start', 'old', fixture.inventories);
  renderBanner(document, banner);
  assert.equal(document.nodes['release-status-banner'].textContent, '<img src=x onerror=evil()>');
  assert.equal(document.nodes['release-status-banner'].attributes.role, 'status');
  renderNavigationNotice(document, {search: '?missing_anchor=old'});
  assert.equal(document.nodes['release-navigation-notice'].textContent, 'Section old is unavailable in this version. Showing the top of the page.');
  renderUnavailablePage(document, {pathname: '/en/2.0.0/unavailable/', search: '?page=user%2Fstart'});
  assert.equal(document.nodes['unavailable-page'].textContent, 'The page user/start is unavailable in this language or version.');
});
test('switcher uses explicit option metadata and reports malformed selection', () => {
  const document = dom(), location = {hash: '#old'};
  setupVersionSwitcher(fixture.inventories, 'en', '1.0.0', 'user/start', {document, location, base: '/docs/'});
  const listener = document.nodes['version-locale-switcher'].listener;
  listener({target: {selectedOptions: [{dataset: {lang: 'en', version: '2.0.0'}}]}});
  assert.equal(location.href, '/docs/en/2.0.0/user/start/#new');
  listener({target: {selectedOptions: [{dataset: {lang: 'en:bad', version: '2.0.0'}}]}});
  assert.equal(document.nodes['release-navigation-error'].textContent, 'Release navigation failed: Invalid language');
});
test('bounds, invalid metadata and unknown release fail visibly', async () => {
  for (const args of [['en', '1.0.0', 'x'.repeat(501)], ['en', '1.0.0', 'user/start', 'x'.repeat(201)], ['en', '1.0.0', 'user/start', null, '//']]) {
    const [lang, version, page, anchor = null, base = '/'] = args;
    assert.throws(() => resolveSwitcher(fixture.inventories, page, anchor, lang, version, base));
  }
  assert.throws(() => getStatusBanner(fixture.releases, '9.0.0'), {message: 'Unknown version: 9.0.0'});
  const document = dom();
  await initReleaseBanner({document, location: {pathname: '/docs/en/9.0.0/user/start/', hash: '', search: ''}, base: '/docs/', releasesData: fixture.releases, inventories: fixture.inventories, fetch: async () => {throw new Error('must not fetch');}});
  assert.equal(document.nodes['release-navigation-error'].textContent, 'Release navigation failed: Unknown version: 9.0.0');
});

test('shared invalid inventory types and aliases fail precisely', () => {
  for (const c of fixture.invalid_switches) assert.throws(() => resolveSwitcher(c.inventory, c.page, c.anchor, c.lang, c.version), {message: c.error});
});
test('unavailable screen lists available target inventories', () => {
  const document = dom();
  renderUnavailablePage(document, {pathname: '/docs/en/2.0.0/unavailable/', search: '?page=user%2Fstart'}, fixture.inventories, '/docs/');
  assert.deepEqual(document.nodes['unavailable-page'].children.map(link => link.href), ['/docs/en/1.0.0/user/start/', '/docs/en/2.0.0/user/start/', '/docs/en/3.0.0/user/start/', '/docs/en/4.0.0-rc.1/user/start/']);
});

test('schema-backed version contract accepts only exact SemVer or next', () => {
  for (const version of fixture.versions.valid) assert.deepEqual(parseRoute(`/en/${version}/user/start/`), {lang: 'en', version, page: 'user/start'});
  for (const version of fixture.versions.invalid) assert.throws(() => parseRoute(`/en/${version}/user/start/`), {message: 'Invalid version'});
});
test('latest stable metadata excludes prereleases and malformed versions', () => {
  for (const version of fixture.versions.stable_invalid) assert.throws(() => getStatusBanner({...fixture.releases, latest_stable: version}, '1.0.0'), {message: 'Invalid latest stable version'});
  for (const version of fixture.versions.stable_valid) {
    const data = {...fixture.releases, latest_stable: version, releases: [{version, status: 'supported'}]};
    assert.equal(getStatusBanner(data, version), null);
  }
});


test('unavailable locale follows canonical route after deployment base', () => {
  for (const base of ['/id/', '/en/docs/id/']) {
    const document = dom();
    renderUnavailablePage(document, {pathname: `${base}en/2.0.0/unavailable/`, search: '?page=user%2Fstart'}, fixture.inventories, base);
    assert.equal(document.nodes['unavailable-page'].textContent, 'The page user/start is unavailable in this language or version.');
    assert.ok(document.nodes['unavailable-page'].children.length > 0);
    assert.ok(document.nodes['unavailable-page'].children.every(link => link.href.startsWith(`${base}en/`)));
  }
});
test('unavailable malformed canonical route shows navigation error', () => {
  for (const pathname of [undefined, '/id/en/2.0.0/unavailable', '/wrong/en/2.0.0/unavailable/', '/id/xx/2.0.0/unavailable/']) {
    const document = dom();
    renderUnavailablePage(document, {pathname, search: '?page=user%2Fstart'}, fixture.inventories, '/id/');
    assert.equal(document.nodes['release-navigation-error'].hidden, false);
    assert.equal(document.nodes['release-navigation-error'].attributes.role, 'alert');
    assert.equal(document.nodes['unavailable-page'].hidden, true);
  }
});
test('a page without embedded release data fetches releases.json and shows its banner without an error', async () => {
  const document = dom();
  const releases = {schema: 1, latest_stable: null, releases: [{version: 'next', status: 'development', manifest_path: 'docs/manifest.json', release_date: null, banner_notice: 'Documentation reflects unreleased development.'}]};
  const urls = [];
  await initReleaseBanner({document, location: {pathname: '/documentation/en/next/developer/addon-guide/models/', hash: '', search: ''}, base: '/documentation/',
    fetch: async url => { urls.push(url); return {ok: true, text: async () => JSON.stringify(releases)}; }});
  assert.deepEqual(urls, ['/documentation/releases.json']);
  assert.equal(document.nodes['release-navigation-error'].hidden, true);
  assert.equal(document.nodes['release-status-banner'].hidden, false);
  assert.equal(document.nodes['release-status-banner'].textContent, 'Documentation reflects unreleased development.');
});
