import test from 'node:test';
import assert from 'node:assert/strict';
import { mkdtempSync, mkdirSync, writeFileSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { auditRuntimeModules } from '../src/plugins/runtime-licenses.js';
function dependency(license, notices, run) {
  const root = mkdtempSync(join(tmpdir(), 'site-license-'));
  try {
    const dir = join(root, 'node_modules/example');
    mkdirSync(dir, { recursive: true });
    writeFileSync(join(dir, 'package.json'), JSON.stringify({ name: 'example', version: '1.0.0', license }));
    if (notices) writeFileSync(join(dir, 'LICENSE'), 'Copyright test authors\nPermission is granted for test purposes.');
    run(join(dir, 'index.js'));
  } finally { rmSync(root, { recursive: true, force: true }); }
}
test('browser module audit rejects build-only licences in emitted output', () => {
  dependency('CC-BY-4.0', true, id => assert.throws(() => auditRuntimeModules([id]), {
    message: 'runtime licence: example@1.0.0 licence "CC-BY-4.0" is not allowed in browser output',
  }));
});
test('browser module audit retains actual notices and refuses missing notices', () => {
  dependency('MIT', true, id => {
    const packages = auditRuntimeModules([id, id]);
    assert.equal(packages.length, 1);
    assert.equal(packages[0].notices[0].text, 'Copyright test authors\nPermission is granted for test purposes.');
  });
  dependency('MIT', false, id => assert.throws(() => auditRuntimeModules([id]), {
    message: 'runtime licence: example@1.0.0 ships no licence/notice file',
  }));
});
