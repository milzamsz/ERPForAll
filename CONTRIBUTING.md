# Contributing to ERPForAll

Thank you for helping. This page covers the licence of contributions, the sign-off, and how to build and test.

## Licence of contributions

ERPForAll is licensed under `MIT OR Apache-2.0` at the user's option (see [`LICENSE-MIT`](LICENSE-MIT),
[`LICENSE-APACHE`](LICENSE-APACHE) and [`NOTICE`](NOTICE)). Unless you state otherwise, any contribution you
submit is licensed under the same terms, with no additional conditions ("inbound = outbound"). New source files
carry `SPDX-License-Identifier: MIT OR Apache-2.0`.

Do not contribute code you may not license this way: no code copied from other projects without a compatible
licence, and no dependency whose licence `deny.toml` does not allow (`cargo deny check` enforces it).

## Developer Certificate of Origin

Every commit carries a sign-off line saying you have the right to submit it under the project licence, as defined by
the [Developer Certificate of Origin 1.1](https://developercertificate.org/):

```sh
git commit -s
```

adds a `Signed-off-by:` line with the name and e-mail address of your git identity.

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

The check on a pull request is light, so it fits a GitHub-hosted runner: formatting, layer checks and clippy for the
packages your diff affects, the web type check and tests when web files changed, and a check that every commit carries
a `Signed-off-by:` line (`scripts/check-dco.py`). It does not run the Rust or database test suites. The maintainers run
the full suite on their own hosts before `stable` moves to a `main` revision; a weekly run of the full workspace tests also runs here.
Run the tests of the packages you change yourself (`scripts/check.sh -p <crate> --tests`) and say in the pull request
what you ran.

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

- This project is built with AI agents alongside people. Contributions made by agents follow the same rules as any other; the person who submits the change adds the DCO sign-off.
- One topic per pull request, with tests for the behaviour you change.
- Errors fail loudly: no swallowed errors, no silent defaults; an unsupported case returns a clear error.
- Keep the core small: business domains are addons, not core.
- Run the formatting, lint and test commands above before you push.
- Pull requests target `main`. An accepted pull request is reviewed by a maintainer and merged here on GitHub with a
  merge commit: your commits, your authorship and your DCO sign-off stay, and the pull request shows as merged.
- `main` is the integration branch and `stable` is the fully tested branch. The full test suite runs on the
  maintainers' hosts for a `main` revision before `stable` moves to it, so a change reaches `stable` some time after
  its merge. `stable` appears with the first full run that passes.

## Branches

- Only `main` and `stable` are long-lived in the project. Everything else is a short-lived topic branch. A fork may
  also keep one long-lived `develop` branch for its own work; it is not part of the project.
- Name a topic branch `<type>/<short-slug>`: lower-case words joined by hyphens, with a type of `feat`, `fix`,
  `docs`, `test`, `deps`, `chore` or `ci` (for example `feat/sale-payment-status` or
  `fix/product-default-variant-archive`). When there is a ticket, put its id first in the slug
  (`feat/m4-settings-module-toggle`). A name says what the branch changes, so tool-generated names such as
  `claude/adoring-faraday-6deyjp` are renamed before the first push.
- Start from the current `main`, not from another topic branch. One topic per branch, matching one pull request.
  A branch for a pull request to the upstream project starts from the upstream `main`, never from a fork's `develop`,
  so that no fork-only commit goes along.
- Before review, bring the branch up to date with `main` and run the checks above. Rebase a branch that is only
  yours; do not rewrite one that others have pulled.
- Delete the branch after its pull request is merged or closed. A fork should turn on "Automatically delete head
  branches" in its GitHub settings.
- In a fork, `main` follows the upstream `main`: bring it up to date by merging the upstream `main`, and do the
  fork's own work on topic branches and `develop`, not directly on `main`.
- Only maintainers move `stable`, and only after the full test suite passed for that `main` revision.

## Names

The names "ERPForAll" and "Elang" are not covered by the licence. A modified version you distribute must use a
different name.
