# OCloud ERPForAll development plan — 2026-12-12

Status: proposed, not an approval to deploy. Target: milzamsz/ERPForAll:develop. Upstream: IndoERP/ERPForAll:main. Baseline SHA 953bb916a1ec655ea41b7f12eea956105969cdf4 (2026-12-12 07:40 WIB). Fork main and develop equal upstream main at inspection. Stable ref bff4131b852ef14a0a888009537de71556e3fa59; release/v1.0-rc ref 9fb200c73546ec94d32e86e6faf7fe4fc63a6e1b; public release v1.0.0-rc.1 (2026-12-09, prerelease). No runtime tests were executed during this planning audit. Upstream AGENTS explicitly states early development, not ready to run a business.

## Product and engineering decisions
- Aim: reliable, implementable Indonesian ERP, not menu parity with Odoo. Odoo remains the current production option until pilot sign-off. Standard > configuration > upstream extension > external addon > integration. No Odoo/OCA code copying; functional references only.
- Keep fork main a clean upstream mirror, develop the reviewed integration branch. Universal changes branch from clean main and target upstream main (one topic per PR); integrate accepted commits via reviewed sync. No force push, auto merge/deploy, or unrelated core edits. Inspect prior stock-card and Docker branches before reusing any change.
- Keep OCloud-specific addons in separate private repository (planned ocloudpro/ocloud-erpforall-addons); data-only first, WASM after compatibility proof, native Rust only where justified. Core addon dependencies only erp-sdk; respect layer checks. No private customer data in public fork.
- Workspace under /home/milzam/workspace/erpforall; existing upstream repos, separate checkouts and private addons. Pin all source revisions; do not reclone or reinstall unnecessarily.
- Keep existing portal frontend (static Next.js + Svelte tickets), same-origin ERP session, no browser API keys. Do not introduce SvelteKit/Astro rewrite or generic CMS before demand.
- Migration uses upstream CLI/MCP, native JSON-2 workflows, private frozen evidence; no direct writes to financial tables. Agent Kit pinned and checked against source. PostgreSQL 18 baseline; PG19 compatibility optional, not a dependency.
- P0 = release/pilot blocker; P1 = high-value after gates; P2 = later enterprise/industry; P3 = demand-led. No calendar promise: estimate after baseline tests and capacity assessment. Dependencies are minimum gates, not permission to bypass milestone sign-off.

## Evidence / upstream delta
| Repository | Observed head | Decision |
|---|---|---|
| [ERPForAll](https://github.com/IndoERP/ERPForAll) | 953bb916a1ec655ea41b7f12eea956105969cdf4 | Core + 100 addons per README; current main not a tested release |
| [erpforall-portal](https://github.com/IndoERP/erpforall-portal) | 9f320d4e43db (Dec 11) | Extend helpdesk/careers, same-origin gateway, no-store |
| [migration-tools](https://github.com/IndoERP/migration-tools) | 9ea3aae757e4 (Dec 11) | Reuse CLI/MCP and staged evidence; recent native identity/partner-kind fixes |
| [erpforall-agent-kit](https://github.com/IndoERP/erpforall-agent-kit) | bc516afbe4c4 (Dec 4) | External build, lint, graph, test and deployment skills |
| [.github](https://github.com/IndoERP/.github) | 11fe65444625 (Nov 17) | Community governance |

- [#261](https://github.com/IndoERP/ERPForAll/issues/261), [#262](https://github.com/IndoERP/ERPForAll/issues/262), [#263](https://github.com/IndoERP/ERPForAll/issues/263) closed Dec 11. Manual deferral runs, as-of balances, service period propagation: validate, not recreate.
- [#288](https://github.com/IndoERP/ERPForAll/issues/288) open at inspection: create-only POS shift form read-only on RC. Reproduce current SHA before fix.
- [Valuation coverage](https://github.com/IndoERP/ERPForAll/blob/953bb916a1ec655ea41b7f12eea956105969cdf4/docs/valuation-journal-coverage.md): previous projection withdrawn; cost distribution ledger authoritative. New projection, if needed, requires separate storage, coverage and evidence; never block financial posting because reporting projection failed.
- [PR 246–251 integration review](https://github.com/IndoERP/ERPForAll/blob/953bb916a1ec655ea41b7f12eea956105969cdf4/docs/review-pr-246-251.md) and [release preparation](https://github.com/IndoERP/ERPForAll/blob/953bb916a1ec655ea41b7f12eea956105969cdf4/docs/release-v1.md): exact allocation, historical backfill, costing and GL reconciliation remain acceptance concerns. Old CI failures are historical, not proof of current failure.
- [Feature settings](https://github.com/IndoERP/ERPForAll/blob/953bb916a1ec655ea41b7f12eea956105969cdf4/docs/feature-settings.md): seven stored accounting preferences pending processing and cash rounding not fully applied. Analytic dimensions, purchase budget reservations, deferral scheduler, dynamic reports already exist.
- [WASM completeness](https://github.com/IndoERP/ERPForAll/blob/953bb916a1ec655ea41b7f12eea956105969cdf4/docs/wasm-addon-completeness.md): ABI1 scope and gaps; no speculative parity.
- [Portal API](https://github.com/IndoERP/erpforall-portal/blob/main/docs/api.md), [migration toolkit](https://github.com/IndoERP/migration-tools), [agent kit](https://github.com/IndoERP/erpforall-agent-kit), [AGENTS](https://github.com/IndoERP/ERPForAll/blob/953bb916a1ec655ea41b7f12eea956105969cdf4/AGENTS.md).
- Shared ChatGPT link inaccessible directly; prior roadmap context recovered from earlier conversation summaries; treat as working context, not a complete transcript.

## Milestones and gates
| Milestone | Output | Exit gate |
|---|---|---|
| M0 Foundation | Repeatable baseline, verified toolchain, CI and POS ACL triage | Exact-SHA test receipts; no unreviewed changes |
| M1 Reliable ERP | Golden transaction suites, payment and valuation reconciliation | Accounting reviewer signs balanced, attributable, company-scoped evidence; no critical unresolved defects |
| M2 Indonesia-ready | Fiscal localization, bank import/match and closing | Signed localization rule matrix, golden journals and successful close; statutory export separately verified |
| M3 Deployable ERP | Migration, package lifecycle, deployment, UAT | Dry run and reconciled cutover, restore and upgrade drill, human pilot decision |
| M4 Enterprise productivity | Approvals, OCR, reports, Studio Lite | Permissions, draft-only OCR, report and upgrade evidence |
| M5 Connected ERP | Portal expansion, SDK and payments | Portal cross-company negatives, native workflows, retry and settlement tests |
| M6 Industry solutions | Distribution/retail, manufacturing, nonprofit/education | Industry-specific UAT and finance reconciliation |
| M7 Commerce & AI | Headless website, checkout, bounded agents | Verified demand, no duplicate financial effects, explicit approval of sensitive actions |

Critical path M0 → M1 → M2 → M3. M3-01 may start after M2-05 if fiscal export is not a statutory pilot blocker; M2-06 must pass when needed for pilot. M4 and M5 can overlap after M3, subject to explicit task prerequisites. M6/M7 are product gates, not calendar dates. Scope a single task per reviewable PR; sub-slice large RFCs.

## Reading order
1. [Sequential task specs](TASKS.md)
2. [Functional contracts and validation](SPEC.md)
3. [Agent execution protocol](AGENT_EXECUTION.md)

## Decisions still required
Accounting owner approves attribution/costing and fiscal rule matrices; product owner approves pilot vertical and exact scope; infra owner approves runner and recovery targets; maintainer reviews universal RFCs; security owner approves portal access model and payment providers. No statutory rate, government API, performance SLA or production readiness is asserted here. No client data or secrets in this public repository.
