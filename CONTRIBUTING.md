# Contributing to ERPForAll

Thank you for helping. This page covers the licence of contributions, optional sign-off, and how to build and test.

## Licence of contributions

ERPForAll is licensed under `MIT OR Apache-2.0` at the user's option (see [`LICENSE-MIT`](LICENSE-MIT),
[`LICENSE-APACHE`](LICENSE-APACHE) and [`NOTICE`](NOTICE)). Unless you state otherwise, any contribution you
submit is licensed under the same terms, with no additional conditions ("inbound = outbound"). New source files
carry `SPDX-License-Identifier: MIT OR Apache-2.0`.

Do not contribute code you may not license this way: no code copied from other projects without a compatible
licence, and no dependency whose licence `deny.toml` does not allow (`cargo deny check` enforces it).

## Developer Certificate of Origin

A `Signed-off-by:` line is optional, not a CI or merge prerequisite. Contributors must still have the right to
submit their changes under the project licence. If you choose to attest under the
[Developer Certificate of Origin 1.1](https://developercertificate.org/), use:

```sh
git commit -s
```

adds a `Signed-off-by:` line with the name and e-mail address of your git identity.

## Business approvals

Use the [approval integration contract and review checklist](docs/approval-integrations.md) for every
business authorization, including payments, releases, refunds and closing actions. Keep the
[addon inventory](docs/approval-inventory.md) current. CI checks manifests and review entry points.

## Build and test

The layout of the repository and how a change flows are described in [docs/development.md](docs/development.md).

You need the Rust toolchain pinned in `rust-toolchain.toml` (rustup picks it up), PostgreSQL 18 for the database
tests, and for the web client the Node and pnpm versions pinned by `scripts/web-toolchain.sh`.

```sh
cargo build --workspace                          # build everything
cargo fmt --all --check                          # formatting
cargo clippy --locked --workspace --all-targets -- -D warnings
RUST_MIN_STACK=16777216 cargo nextest run --locked --workspace  # tests (deep tests need the larger stack; DATABASE_URL for database tests)
cargo deny --locked check                        # licences and advisories
scripts/web-toolchain.sh install                 # once: pinned Node and pnpm
eval "$(scripts/web-toolchain.sh env)"
pnpm --dir web install --frozen-lockfile
(cd web && pnpm run typecheck && pnpm run test)
```

`scripts/check.sh --affected --tests` runs formatting, layer checks, clippy, and tests for only the packages affected
by your diff against `origin/main`; pass `-p <crate>` to target specific packages, or `scripts/check.sh --tests` to run
the full workspace.

### What runs on a pull request

The check on a pull request is light, so it fits a GitHub-hosted runner: Rust formatting, layer and Cargo metadata
checks, shell regression checks, and web type checks and tests when affected. CI does not require commit sign-off.
Rust compilation, Clippy and database tests run on a dedicated, manually dispatched self-hosted runner. See
[Self-hosted CI](docs/self-hosted-ci.md). The maintainers run the full suite before `stable` moves to a `main` revision.
Run the tests of the packages you change yourself (`scripts/check.sh -p <crate> --tests`) and say in the pull request
what you ran.

Generate a test account password with `erp_testkit::fixtures::password()` and reuse it for sign-in within the test.
Keep it out of assertion messages and logs. CI checks new Rust test bindings and account setup calls for literal
passwords. Run `python3 -I scripts/check-test-credentials.py --base origin/main` to check committed changes locally.

## Issues and Discussions

Use Discussions for questions and proposals. When a discussion produces a reproducible defect or an agreed change,
link it to a single issue in both directions. Reuse an existing issue if it already covers the outcome.

During triage, the maintainer records the user impact, priority and reason, affected area, and a concrete acceptance
check on the issue. Record where the capability belongs and why. Shared platform primitives and invariants belong
in core. Cross-industry business capabilities belong in reusable addons. Workflows particular to one industry
belong in an industry addon. Apply the existing status label that describes the next step, such as
`status: needs reproduction`, `status: blocked`, or `status: ready`. A blocked issue links its dependency.

Link the implementation pull request to the issue and record the review there. When a maintainer integrates
directly, link the exact commit and record which review was performed. Close an issue once the acceptance checks
pass on the integrated revision. For partial delivery, link the commit and leave the outstanding checks in the
issue. In the closing update, include the tested revision, commands and results, and any disposable development
artifacts retired or deliberately retained. Keep branch protections in place throughout delivery.

For recurring checks, post an update when an issue needs action or the check itself fails. Successful routine
checks can remain in their run logs.

## Pull requests

- This project is built with AI agents alongside people. The submitter remains responsible for contribution rights, review and testing. Sign-off is optional; do not attest on someone else's behalf.
- One topic per pull request, with tests for the behaviour you change.
- Errors fail loudly: no swallowed errors, no silent defaults; an unsupported case returns a clear error.
- Keep the core small: business domains are addons, not core.
- Run the formatting, lint and test commands above before you push.
- Pull requests target `main`. An accepted pull request is reviewed by a maintainer and merged here on GitHub with a
  merge commit: your commits, authorship and any voluntary sign-offs stay, and the pull request shows as merged.
- `main` is the integration branch and `stable` is the fully tested branch. The full test suite runs on the
  maintainers' hosts for a `main` revision before `stable` moves to it, so a change reaches `stable` some time after
  its merge. `stable` appears with the first full run that passes.

## Names

The names "ERPForAll" and "Elang" are not covered by the licence. A modified version you distribute must use a
different name.
