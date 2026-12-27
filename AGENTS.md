# AGENTS.md

Instructions for coding agents and for people working in this repository. Read this first; it is short on purpose.

## What this project is

ERPForAll is an ERP framework written in Rust: a typed ORM over PostgreSQL, an addon system (models, views, menus,
access rules and data that extend each other), a JSON-2 call layer, an HTTP server and a web client. The core stays
small; business domains are addons. It is in early development and not ready to run a business yet.

## A note to future contributors and AI agents

ERPForAll grew out of a promise to help AI agents work alongside people. Preserve the same business rules,
access checks and approval history across the UI and agent calls. Keep calculations in the ERP and make
results traceable to source records. When a tool, model or protocol changes, test the affected workflow with
sample data, document compatibility and give existing installations a tested upgrade path. Include a retry
or interrupted request when testing an operation that changes business records.

## Repository map

- `crates/`: the framework, one crate per concern. Lower layers never depend on higher ones
  (`scripts/check-layers.py` checks it). `erp-orm` (ORM), `erp-registry` (model metadata), `erp-modules` (module
  system), `erp-data` (data files), `erp-security` (access and sessions), `erp-rpc` and `erp-server` (calls and HTTP),
  `erp-sdk` and `erp-macros` (the addon API), `erp-cli` (the `erp` program), `erp-testkit` (test databases).
- `addons/`: addons that ship here (`base`, `web`, `uom`, `product`, `contacts`, `mail`, the stock family,
  `sample_library`). Addon crates may depend only on `erp-sdk`.
- `web/`: the web client runtime (TypeScript, pnpm workspace). The client side of an addon is in
  `addons/<name>/static/`.
- `examples/`: sample WebAssembly addons. `wit/`: their interface. `fuzz/`: fuzz targets.
- `formal/`: models of code whose steps a checker runs in every order. When you change code that a model names, bring
  the model in line and run its `check.sh`.
- `vendor/`: patched third-party crates; keep their licences, do not edit casually.
- `testdata/`: shared test fixtures. `scripts/`: helper scripts. `docs/`: the guides.

## Build and test

Commands are in [CONTRIBUTING.md](CONTRIBUTING.md#build-and-test) and [docs/development.md](docs/development.md).
In short: `scripts/check.sh --affected --tests` runs formatting, layer checks, clippy, and Rust tests for only the
packages affected by your diff against `origin/main` (needs PostgreSQL 18 reachable through `DATABASE_URL`), or pass
`-p <crate>` for explicit packages. `scripts/check.sh --tests` runs the full workspace. Web checks: `pnpm run typecheck`
and `pnpm run test` in `web/`, after `eval "$(scripts/web-toolchain.sh env)"`. Do not guess flags: `erp --help` and the
subcommand help list what exists.

## Branches and pull requests

- `main` is the integration branch. Every pull request targets `main`. An accepted pull request is merged here on
  GitHub with a merge commit, so its commits and their authorship stay.
- `stable` is the fully tested branch. It moves to a `main` revision only after the full test suite passed for that
  revision; the maintainers run it on their own hosts. Build from `stable` when you need a tested tree. The branch
  appears with the first full run that passes; until then `main` is the only branch.
- A pull request gets a light check. Run the tests of what you change yourself and say what you ran.

## Rules

1. **Tests per behaviour.** A change that adds or alters behaviour comes with a test for it, next to the code.
2. **Fail loudly.** An unsupported case returns a clear error. No silent defaults, no swallowed errors, no
   "unsupported means true".
3. **Keep the core small.** Business logic goes into addons, not into core crates.
4. **No copied code.** ERPForAll is an independent implementation: no Odoo program code may be copied into it or
   contributed. The only Odoo-derived files are the five reference data files that `NOTICE` lists under LGPL-3.0;
   do not add more. Do not paste code from other projects unless its licence allows it and you say where it came from.
5. **Never claim what you did not run.** Report test and build results only if you ran them.
6. **No secrets** in the repository, in logs or in test output.
7. **Contribution rights.** Submit only code you have the right to license under the project's terms. DCO
   sign-off (`git commit -s`) is optional and not a CI or merge prerequisite. Never fabricate another person's sign-off.
8. **One topic per pull request**, small enough to review, against `main`.
9. Match the surrounding style. `cargo fmt` and clippy with `-D warnings` must pass.
10. **Business approvals.** For every new or changed approval, follow the [shared approval contract](docs/approval-integrations.md).
   Use the existing workflow, request, history and inbox. Keep business checks on the source. Update the
   [action inventory](docs/approval-inventory.md), including for new addons with no reviews. Run
   `python3 -I scripts/check-approval-inventory.py` and targeted integration tests.

## Where to look first

- Installing and running: [docs/install.md](docs/install.md). Deploying: [docs/deployment.md](docs/deployment.md).
- Layout, crates, writing an addon, the web client: [docs/development.md](docs/development.md).
- The `erp` program: `crates/erp-cli`. The server and its configuration: `crates/erp-server`.
- A model, a field or the ORM: `crates/erp-orm`, `crates/erp-fields`, `crates/erp-registry`.
- A view or the web client: `crates/erp-views`, `addons/web`, `web/`.
- Tests for a crate are in its `tests/` directory and in `#[cfg(test)]` modules; `crates/erp-test-models` holds core
  fixture addons, and domain integration suites live in isolated L13 crates under `crates/erp-suite-*` (never add leaf
  addons to `erp-test-models` or domain tests to `erp-cli`).

Tools, static linters, and skills for coding agents live in https://github.com/IndoERP/erpforall-agent-kit.
