# ERPForAll 1.x

## Install 1.1.0

The native installer chooses the package for the operating system and processor that run the server.
People using ERPForAll in a browser do not need a local binary.

| Server | Package suffix |
| --- | --- |
| Linux on Intel or AMD x86-64 | `linux-amd64.tar.gz` |
| Linux on 64-bit Arm | `linux-arm64.tar.gz` |
| Mac with Apple silicon | `macos-arm64.tar.gz` |
| Intel Mac | `macos-amd64.tar.gz` |

Use the matching [GitHub release](https://github.com/IndoERP/ERPForAll/releases) and check
the published checksums before running a binary. Use a separate database and installation
directory when evaluating the release. Back up the database, filestore and configuration
together before upgrading.

| Package | Platform | Command from the release source |
| --- | --- | --- |
| Native server, addons and browser assets | All four targets above | `scripts/install.sh --binary --tag v1.1.0` |
| Container with the same addons and assets | Linux AMD64 | `scripts/install.sh --docker --tag 1.1.0` |
| Dockerfile | Linux AMD64 builder | `docker build --platform linux/amd64 -t erpforall:1.1.0 .` |

Run the Docker build from the extracted source root. The standalone Dockerfile needs
the complete build context. Each native archive contains `bin/erp`, `addons/`, `assets/`,
`licenses/`, `SOURCE_REVISION` and `RELEASE_VERSION`. Both macOS packages use ad hoc signatures without Developer ID or notarization. The installer
checks the platform and SHA-256 digest before extraction. Verify downloads in one directory
with `sha256sum -c SHA256SUMS` on Linux or `shasum -a 256 -c SHA256SUMS` on macOS.

## Candidate builds

The maintainer advances the trusted `release/v1.0-rc` branch to an explicitly
reviewed commit. Its push workflow automatically runs Agent Kit **normal**,
builds the optimized Linux amd64 distribution and publishes a GitHub
pre-release and GHCR image. Ordinary pull requests, pushes to main and
untrusted branches never publish RCs. No full workspace test runs in this
RC pipeline. The stable release process remains separate.

## Install RC.3

[GitHub prerelease v1.0.0-rc.3](https://github.com/IndoERP/ERPForAll/releases/tag/v1.0.0-rc.3) is built from [`808b0234`](https://github.com/IndoERP/ERPForAll/commit/808b0234232d13fddd12b33eab99a12326f7759f). It includes [Map, Period Grid, dashboard customization and AI screen suggestions](workspace.md).

| Goal | Command from a checkout of `main` |
| --- | --- |
| Install the native Linux bundle | `scripts/install.sh --binary --tag v1.0.0-rc.3` |
| Pin the Docker application image | `scripts/install.sh --docker --tag 1.0.0-rc.3` |
| Run the newer setup wizard | `scripts/install.sh --setup` |

Pick one path for a fresh installation. The two tags differ by the leading `v`. The archive names contain the build SHA. The six downloads comprise the native archive, source archive, two metadata files, validation receipt and checksums. The wizard and Docker module selection flags were added in [`5f247c06`](https://github.com/IndoERP/ERPForAll/commit/5f247c060304d653ee81b08c63610e7b36b84158) after RC.3. The wizard resolves the rolling `rc` image on first installation. Use the Docker command above when the exact version matters.

## Scope and gates

- The self-hosted test job always uses the exact package set in
  [rc-packages.txt](../scripts/rc-packages.txt), not an affected-plan fallback
  to the full workspace. PostgreSQL 18 uses a private native `initdb` cluster,
  not Docker or any existing service. Cleanup retires only the run's private cluster, including roles. Normal collects failures with bounded parallelism within the fixed package set. Normal must pass for
  the exact clean SHA. A basic, advanced/full or incomplete receipt is
  refused by the RC packaging and publication gates.
- The build uses `cargo build --release --locked` in Docker. This builds
  the release binaries and dependencies, not the full workspace test suite.
  It retains the 120 GiB disk guard and six release compile jobs. A
  network-disabled, read-only runtime smoke checks binary startup and assets;
  it does not claim database readiness. Test database/build output is removed
  immediately after tests; a disposable buildx builder and local image are
  removed after packaging. Run-owned files are deleted after upload.
- Candidate artifacts keep source-SHA names (`1.0.0-rc.g<sha>`). The Cargo
  workspace version remains 0.1.0. The publisher allocates the next unused
  numeric tag (`v1.0.0-rc.1`, `v1.0.0-rc.2`, etc.), verifies checksums,
  normal receipt, image ID, platform and revision, and publishes it as a
  **pre-release**, never latest/stable. No production deployment occurs.
- Publication runs in a separate fresh GitHub-hosted job with only
  `contents: write` and `packages: write`. No release token is passed
  to the self-hosted build. The publisher does not execute the built image.
  Publication serializes globally, refuses stale branch heads and refuses
  to reuse an existing RC tag for the same revision.

## Runner and branch setup

Use an isolated Linux x64 runner labeled `erpforall-rust`. Follow
[self-hosted CI](self-hosted-ci.md), including runner group restrictions.
Add `IndoERP/ERPForAll/.github/workflows/ci.yml@refs/heads/release/v1.0-rc`
to the trusted workflow refs in the runner group and allow the branch in
the `erpforall-rust-review` environment if restricted. Protect the release
branch against untrusted writes. Do not give an unrestricted runner to
public PRs or connect its Docker daemon to production services.

To start an RC, advance only the release branch to a reviewed revision;
normal checks, build and publication follow automatically. A manual rerun
can select the same release branch, `level=normal`, and
`release_candidate=true`. The package list is fixed for RCs regardless of
the package input. For compile/test-only work on other branches, leave
`release_candidate=false`.

GitHub organization/repository Actions policies must permit the publisher's
write-scoped GITHUB_TOKEN and GHCR package creation/update. The first GHCR
package may be private by default; an authorized maintainer can make it
public in its package settings if public pulls are desired. Never add a
long-lived registry PAT to the self-hosted runner.

## Published outputs

- GitHub Releases: `v1.0.0-rc.N` with pre-release status. Native Linux amd64
  binary, addons, assets, project licenses, matching source tarball,
  BUILD.json, validation-receipt.json, RELEASE.json and SHA256SUMS.
- GHCR: `ghcr.io/indoerp/erpforall:1.0.0-rc.N` and rolling
  `ghcr.io/indoerp/erpforall:rc`. RELEASE.json records the image digest.
  The publisher does not update `latest` or `1.0.0`.
- Actions artifact: the original SHA-named candidate archives, including
  the offline Docker tar.gz and original checksum manifest. It expires
  after 14 days. The offline Docker archive is not duplicated into the
  GitHub Release to avoid large-asset limits; pull from GHCR instead.

Verify the downloaded release files with `sha256sum -c SHA256SUMS`.
Pull the immutable version or use the digest in RELEASE.json. The
rolling rc alias advances only after the pre-release is published.
If publication fails after reserving a tag, the draft release or tag
may remain. Inspect the failed job and recover that incomplete release
explicitly; the pipeline never overwrites an existing RC on retry.
When the publisher stops before the versioned image reaches GHCR, correct the
package's Actions write permission if needed. In Actions, run **Recover draft RC**
from `main` with the failed CI run ID and its existing draft tag. The release
branch must still point to the tested commit and the candidate artifact must
still be available. Recovery checks the exact tag, the draft's four initial
assets, and the original build and validation evidence before publishing the
image and completing that draft. Existing versioned images are preserved.
If publication succeeds but rolling alias update fails, the versioned
release and image remain valid; inspect and repair the alias separately.
The image is built against Debian bookworm; check native runtime library
compatibility on other distributions. For evaluation, use an isolated PostgreSQL 18 or 19 database. See the [deployment guide](deployment.md).

## Stable v1.0.0 (separate)

Resolve accounting attribution, historical valuation/backfill, costing
events and GL reconciliation; pass full advanced validation on the exact
revision, test upgrades/rollback on a database copy, verify real
PostgreSQL-backed Docker readiness, native addon identity, UI flows and
redistribution obligations. Confirm API/migration/version policy, merge
reviewed changes and advance stable under AGENTS.md. RC automation does not
authorize a stable release.
