---
schema: 1
id: developer/addon-guide/component-testing
title: "Component tests with Elang"
description: "Mount real components with isolated services, typed RPC handlers and reversible runtime mutations."
audience: developer
kind: tutorial
module: core
version: next
lang: en
models: []
rpc: []
spec_ids: ["SPEC-UI-117", "SPEC-UI-118", "SPEC-UI-119", "SPEC-UI-120", "SPEC-UI-121", "SPEC-UI-122"]
---
# Component tests with Elang

Use `@erpforall/elang-test` from a workspace test to exercise the real component
runtime. Keep every test's work inside `withTestScope`; it tears down mounted
roots and restores registry and patch mutations even when the callback rejects.
The package is test infrastructure and must not be imported by a production
addon entry point.

```ts
import { withTestScope } from "@erpforall/elang-test";

const model = { label() { return "original"; } };
await withTestScope(async scope => {
  scope.patch(model, sup => ({
    label() { return `${sup.label.call(this)} patched`; },
  }));
  // Assert the component's behavior while this patch is installed.
});
// model.label() is restored here.
```

`scope.patch` and `scope.patchStatic` explicitly give the scope ownership of a
patch; teardown removes it. To own a synchronous addon registration or `PatchSet`
operation, wrap it in `scope.manage(() => { /* register here */ })`. The callback must be
synchronous; Promise-returning callbacks are rejected by the type boundary and
unexpected runtime thenables remain observed during cleanup. An outstanding
patch installed directly through the runtime without scope ownership is reported
as a leaked patch: the scope fails the test boundary, then attempts restoration.
Calling its returned unpatch function before teardown avoids the leak. This
catches accidental patches while allowing intentional scoped overrides.

`scope.mount(ComponentClass, options)` returns the real component instance and
an attached `root`. Supply the same props and compiled templates that the runtime
expects. Scope teardown unmounts the component and removes the root; a failed
mount also cleans its target. Use semantic DOM assertions across the entire
mounted app, including portals and overlays where the component creates them.
A small fixture establishes only the behavior it exercises.

Before mounting, call `scope.mockService(CanonicalServiceClass, mockInstance)` to
replace that service's instance while keeping its canonical class identity.
Register other required services on `scope.services`. Startup uses the real
container: dependency errors, cycles and startup failures still reject. Every
scope gets a fresh environment, service container and registry hub. Registry
mutations made during the scope are restored with their original sequence,
ordering and value identity. Rollback restores registrations, not arbitrary
in-place mutations to an entry's payload object.

Only one scope may own runtime mutation tracking in a test realm at a time.
Overlapping or nested scopes fail explicitly, including while another scope is
disposing. Do not use concurrent tests for shared patch/registry state. Disposal
keeps ownership until known service-startup and component lifecycle work settles;
when testing a deliberately deferred operation, begin disposal, release that
operation, and then await disposal. Arbitrary detached asynchronous callbacks are
not canceled by the harness: the test author must await or stop them before the
scope ends. `createTestScope()` is available when lifecycle
control is required; always await `scope.dispose()` in `finally` and preserve
both the test error and cleanup errors. `withTestScope` handles that combination. Do not call `scope.dispose()` from a component teardown callback; the harness
rejects that reentry instead of making cleanup await itself. While a returned
asynchronous teardown callback is pending, additional disposal calls are refused
even from outside that callback. Keep and await the first disposal promise.
Ordinary repeated disposal calls during pending service startup share that first
promise when no teardown callback is pending.

<a id="typed-contract-mock-rpc"></a>
## Typed contract mock RPC

`MockRpc<Contract>` accepts caller-owned operation types with `request` and
`response` members. Import response/request DTOs from their generated owner;
TypeScript checks handler arguments and results. Register each operation with
`on`, call it with `call`, and inspect `calls`. An operation without a handler
rejects rather than silently returning an empty value. Handler errors propagate.

The harness does not invent production view request types or a universal
model/method map. UIX supplies generation tooling and its test-only schema;
production view slices own their DTOs. The harness suite checks the generic
boundary against generated declarations, including the human client's generated
company DTO. Mock success establishes neither HTTP transport nor authorization
acceptance. Keep live server and browser tests for those boundaries.

<a id="running-and-diagnosing-tests"></a>
## Running and diagnosing tests

Place workspace harness suites under `web/packages/*/tests/*.test.ts` or addon
suites under `addons/<name>/static/tests/*.test.ts`; the shared Vitest configuration
discovers them. Use the pinned web toolchain and the normal TypeScript checks.
Builds and tests run on an approved build host through the documented sync path, never
on the editing laptop.

A leaked-patch error identifies remaining members. Restore manual patches or
move intentional registration into scope ownership. A cleanup error remains a
failure even when another cleanup succeeded; inspect all errors in an aggregate
before retrying. Do not turn these errors into ignored teardown warnings.

<a id="compiled-client-browser-fixture"></a>
## Compiled-client browser fixture

`web/scripts/browser-human-ui.mjs` exercises the compiled client in an isolated
Chrome profile against loopback HTTP protocol fixtures. It checks login rendering,
list and form interactions, search, Settings, Addons, confirmation, loading and
permission-dialog recovery at desktop and narrow widths. The fixture supplies its
own records and denied responses: it does not establish real authentication,
authorization grants, database persistence, multi-node behavior or deployment
acceptance.

No CI job runs this fixture: run it yourself, on the build host, when you change
the client's shell, views or styles. `web/tests/browser-human-ui-harness.test.ts`
and `web/tests/browser-readiness.test.ts` check only how the script starts Chrome
and waits for a page.

Use the pinned web toolchain. Chrome must already be installed; `CHROME_BIN` can
select its executable. The default is `/usr/bin/google-chrome`, and on macOS
`/Applications/Google Chrome.app/Contents/MacOS/Google Chrome`. A missing or
non-executable browser fails the check with its path. Report that prerequisite to
the operator rather than installing software or skipping the check.

Build the template compiler and the client assets from the revision you test. The
explicit addon list is required because the fixture exercises the acceptance-notes
title widget; the asset builder's default selects only `web`. The script copies the
revision into its result from a `REVISION` file at the root of the checkout, which
Git does not track:

```bash
set -eu
eval "$(scripts/web-toolchain.sh env)"
cargo build --locked -p erp-ui-compiler-cli --bin erp-ui-compile
target_dir="${CARGO_TARGET_DIR:-target}"
case "$target_dir" in
  /*) compiler="$target_dir/debug/erp-ui-compile" ;;
  *) compiler="$PWD/$target_dir/debug/erp-ui-compile" ;;
esac
ERP_UI_COMPILER="$compiler" node web/scripts/build-human-ui.mjs --addons web,acceptance_notes
git rev-parse HEAD > REVISION
mkdir -p logs
capture=$(mktemp -d "$PWD/logs/browser-human-ui.XXXXXX")
CLIENT_BROWSER_OUTPUT="$capture/evidence" node web/scripts/browser-human-ui.mjs
```

This is the complete check in the default light theme; it takes a few minutes. The
output directory must not exist yet, so an old result is never overwritten. It
receives the screenshots and `result.json`, or `failure.json` when a check fails. A
successful result records the source revision, asset hashes, browser version, host
and capture time. The other `CLIENT_BROWSER_*` settings select another theme or a
reduced or diagnostic scope; such a result does not replace the complete check.
Remove `REVISION` when you are done: other tools read it as the identity of a
release.

Preserve the complete failure log before diagnosing a stale assertion or client
defect. A missing browser, failed asset build or fixture setup error is not proof
of a product regression. The functional browser checks do not enable the deferred
product performance inventory.

<a id="testing-addon-extensions"></a>
## Testing addon extensions

Keep extension fixtures under an addon's test directory (or the test package's
`tests/fixtures/` directory); do not import them from production addon entry
points. The UI6 completion fixture in
`web/packages/elang-test/tests/fixtures/extension-test-addon.ts` is a small
copyable example. It adds one validated registry entry and patches one component
method. Define the typed category in the scope, register addons through the
normal loader, and keep registration inside `scope.manage` so the harness owns
the patch handles:

```ts
import { registerAddons } from "@erpforall/elang";
import { withTestScope } from "@erpforall/elang-test";
import { extensionTestAddon } from "./fixtures/extension-test-addon.js";

class Heading { label(): string { return "Base"; } }

await withTestScope(async scope => {
  scope.manage(() => {
    scope.registries.define("extensionTemplate", (value): value is string => typeof value === "string");
  });
  scope.manage(() => registerAddons([
    extensionTestAddon({ id: "first", label: "First", target: Heading.prototype }),
    extensionTestAddon({ id: "second", label: "Second", target: Heading.prototype }),
  ], { registry: scope.registries }));

  expect(new Heading().label()).toBe("Base / First / Second");
});
```

After the scope closes, check that the component returns its original value and
that the scope's registry hub no longer contains the test category. The fixture
proves this small composition and cleanup path; it does not replace addon
installation or browser end-to-end tests.

<a id="checking-a-view-against-odoo"></a>
## Checking a view against Odoo

The opt-in Contacts List test logs into the existing reference, switches the
real Contacts action to List mode, and asserts that the rendered table contains
at least one row. It reads the view only and writes a redacted JSON receipt
(row count and route, no record values) with mode `0600`:

```bash
set -a && . "$HOME/.config/erpforall/odoo-ui-ref.env" && set +a && eval "$(scripts/web-toolchain.sh env)" && node web/scripts/odoo-reference-view-test.mjs --origin http://127.0.0.1:18369 --output /tmp/ui6-odoo-list
```

The operator-managed file must be outside the checkout, mode `0600`, and export
`ODOO_UI_REF_PASSWORD`; never pass the value on the command line or save it in
the repository. HTTP is allowed only on loopback; use HTTPS for network hosts.
The output directory must not already exist; choose a fresh path for each run.
The Odoo demo must already be running. A missing credential,
unsafe origin, authentication error, HTTP failure or empty list fails the test
with a clear error. The receipt is an observation of this one list flow; it
does not establish backend authorization parity, form behavior or full view
parity. Keep the receipt with the slice evidence.

Playwright fixtures belong to the shell tests.

<a id="native-shell-url-regression"></a>
## Native shell URL regression

The focused runner (`run-focused.sh`) exercises the shared Rust/browser
URL corpus and mounted-app search integration. The native runner (`run-native.sh http`) runs the actual CLI server
HTTP boundary; `run-native.sh browser` additionally builds the compiler/client at the synced
revision and drives `web/scripts/browser-shell-url.mjs`. Run these only through the build gate
on an approved host, with a clean `scripts/sync.sh` revision and its protected `.env`.
Before invoking either runner, include `$HOME/.cargo/bin` in `PATH` and evaluate
`eval "$(scripts/web-toolchain.sh env)"` in that same remote shell. The SSH login shell's
default Node is not the pinned web toolchain and can fail driver syntax before any test runs.
Use an approved remote build host under its build gate. Historical receipts retain their original
host and source; new runs need their own exact-source receipts. Initialize the pinned toolchain in
the same gated invocation as the runner, before its syntax check or builds. The internal deployment
and development setup documents own host selection.

The browser mode reuses the installed-fixture private handoff in `support/wizard_browser.rs`,
starts the real native server/database, and checks source/asset revision plus manifest hashes.
It requires the operator-owned Playwright installation at `~/.local/share/erpforall-qa` and an
installed Chrome (`CHROME_BIN`, default `/usr/bin/google-chrome` for this Linux runner).
Credentials remain in a mode-600 temporary fixture contract and must never be copied to evidence.
Only credential-free result JSON, screenshots and command output belong in the branch.

The native HTTP assertions run with the ordinary `human_runtime` suite. Browser mode is explicit
installed acceptance for the shell; the broader browser-stage and retention work remains
open. Protocol fixtures alone do not prove native acceptance.
