/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
import { execFileSync } from 'node:child_process';
import { existsSync, readFileSync } from 'node:fs';
import { dirname, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { check } from '../licenses/spdx.mjs';
const site = resolve(dirname(fileURLToPath(import.meta.url)), '..');
const policy = JSON.parse(readFileSync(resolve(site, 'licenses/policy.json'), 'utf8'));
const denyPath = resolve(site, '../deny.toml');
if (existsSync(denyPath)) {
  const deny = readFileSync(denyPath, 'utf8');
  const section = deny.match(/\[licenses\][\s\S]*?allow\s*=\s*\[([\s\S]*?)\]/);
  if (!section) throw new Error('deny.toml has no license allowlist');
  const allowed = [...section[1].matchAll(/"([^"]+)"/g)].map(match => match[1]);
  if (JSON.stringify([...allowed].sort()) !== JSON.stringify([...policy.production].sort())) throw new Error('site/licenses/policy.json production differs from deny.toml');
}
const graph = JSON.parse(execFileSync('pnpm', ['licenses', 'list', '--json'], { cwd: site, encoding: 'utf8' }));
const allPackages = Object.entries(graph).flatMap(([licence, packages]) => packages.map(pkg => ({ licence, name: pkg.name, versions: pkg.versions })));
if (!allPackages.length) throw new Error('pnpm reported no site packages: run pnpm install');
const problems = check({ production: policy.production, devOnly: policy.dev_only, prodPackages: [], allPackages, vendored: [] });
if (problems.length) throw new Error(problems.join('\n'));
console.log(`site toolchain licenses: ${allPackages.length} packages allowed; emitted browser modules require runtimeLicenseAudit production-policy validation`);
