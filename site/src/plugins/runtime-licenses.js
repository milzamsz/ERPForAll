/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
// Audit the modules Vite actually emits into browser chunks, independently of
// the build-tool dependency graph. Keep third-party licence texts with output.
import { existsSync, readFileSync, readdirSync } from 'node:fs';
import { dirname, isAbsolute, join, parse, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { satisfies } from '../../licenses/spdx.mjs';
const root = resolve(dirname(fileURLToPath(import.meta.url)), '../../..');
const upstream = JSON.parse(readFileSync(join(root, 'site/licenses/upstream.json'), 'utf8'));
const policy = JSON.parse(readFileSync(join(root, 'site/licenses/policy.json'), 'utf8'));
export function auditRuntimeModules(ids) {
  const packages = new Map();
  for (const rawId of ids) {
    const id = rawId.split('?')[0];
    if (!id.includes('/node_modules/')) continue; // Repository and virtual modules use our project licence.
    if (!isAbsolute(id)) throw new Error(`runtime licence: nonabsolute dependency module ${id}`);
    let directory = dirname(id);
    while (!existsSync(join(directory, 'package.json'))) {
      const parent = dirname(directory);
      if (parent === directory || directory === parse(directory).root) throw new Error(`runtime licence: package.json missing for ${id}`);
      directory = parent;
    }
    const pkg = JSON.parse(readFileSync(join(directory, 'package.json'), 'utf8'));
    const key = `${pkg.name}@${pkg.version}`;
    if (packages.has(key)) continue;
    let allowed;
    try { allowed = satisfies(pkg.license, new Set(policy.production)); }
    catch (error) { throw new Error(`runtime licence: ${key}: ${error.message}`); }
    if (!allowed) throw new Error(`runtime licence: ${key} licence ${JSON.stringify(pkg.license)} is not allowed in browser output`);
    const notices = readdirSync(directory).filter(name => /^(?:licen[cs]e|copying|notice)(?:[.-]|$)/i.test(name)).map(name => ({ name, text: readFileSync(join(directory, name), 'utf8') }));
    if (!notices.length && Object.hasOwn(upstream, key)) {
      const notice = upstream[key];
      if (notice.license !== pkg.license) throw new Error(`runtime licence: ${key} upstream licence differs from package metadata`);
      notices.push({ name: notice.file, source: notice.source, text: readFileSync(join(root, 'site/licenses', notice.file), 'utf8') });
    }
    if (!notices.length) throw new Error(`runtime licence: ${key} ships no licence/notice file`);
    packages.set(key, { name: pkg.name, version: pkg.version, license: pkg.license, notices });
  }
  return [...packages.values()].sort((a, b) => `${a.name}@${a.version}`.localeCompare(`${b.name}@${b.version}`));
}
export function runtimeLicenseAudit() {
  return {
    name: 'erpforall-runtime-licenses',
    applyToEnvironment(environment) { return environment.name === 'client'; },
    generateBundle(_options, bundle) {
      if (!this.environment) throw new Error('runtime licence: Vite build environment is missing');
      if (this.environment.config.consumer === 'server') return;
      const ids = Object.values(bundle).filter(item => item.type === 'chunk').flatMap(chunk => Object.keys(chunk.modules));
      // CSS is emitted as assets rather than chunk.modules; include its client graph too.
      ids.push(...[...this.getModuleIds()].filter(id => /\.(?:css|scss|sass|less)(?:\?|$)/.test(id)));
      const packages = auditRuntimeModules(ids);
      this.emitFile({ type: 'asset', fileName: 'third-party-notices.json', source: `${JSON.stringify({ packages }, null, 2)}\n` });
    },
  };
}
