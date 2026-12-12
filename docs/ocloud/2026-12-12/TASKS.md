# Sequential work packages

All tasks begin TODO except upstream capabilities explicitly identified for validation. No work has been executed. Each row is a proposed work package, not a GitHub issue. Dependencies are mandatory; when a task already exists upstream, close as REUSED with source and passing evidence rather than rewrite. If a dependency fails, BLOCKED; escalate product/accounting/security choices rather than guess. IDs are stable; split a large task into ordered child PRs. Lead planner owns scope and traceability; builder implements; reviewer validates independently; accountant reviews financial rules.

## M0-01 — Baseline and provenance

- Priority: P0
- Depends on: —
- Ownership surface: Core + all companion repos
- Status: TODO
- Scope: Record exact SHAs, upstream/fork refs, installed module versions, release digest, toolchain, existing issues and PRs; inspect old fork branches for unmerged work without blindly cherry-picking.
- Acceptance: Reproducible baseline manifest; no private data; classify each capability as implemented/unverified/gap; record unknowns.
- Deliverable: focused PR or RFC, test/verification receipt with exact SHA and fixture, documentation, compatibility and rollback note. If upstream already implements it, provide a reuse receipt instead.

## M0-02 — Local development and synthetic fixtures

- Priority: P0
- Depends on: M0-01
- Ownership surface: Workspace / core
- Status: TODO
- Scope: Reuse source installer, PG18 disposable database and pinned toolchains; create two-company fixtures, staff roles, stock, currencies, accounts and lifecycle scripts.
- Acceptance: Clean install and repeatable seed; no production credentials; successful startup and login; document commands actually run.
- Deliverable: focused PR or RFC, test/verification receipt with exact SHA and fixture, documentation, compatibility and rollback note. If upstream already implements it, provide a reuse receipt instead.

## M0-03 — CI and contribution controls

- Priority: P0
- Depends on: M0-02
- Ownership surface: Core / private validation infra
- Status: TODO
- Scope: Run Agent Kit lint/graph, layer checks, focused Rust and web tests; establish reviewed runner, per-SHA receipts, branch protection where available and review gates; inspect existing CI before modifying.
- Acceptance: Hosted static checks not mistaken for Rust compilation; isolated normal test receipt; no untrusted public PR on persistent runner; document failures.
- Deliverable: focused PR or RFC, test/verification receipt with exact SHA and fixture, documentation, compatibility and rollback note. If upstream already implements it, provide a reuse receipt instead.

## M0-04 — POS create-only form rights #288

- Priority: P0
- Depends on: M0-03
- Ownership surface: Core web + POS test
- Status: TODO
- Scope: Reproduce on exact baseline, separate create editability from write of existing records; avoid granting ACLs; inspect other forms/relational widgets.
- Acceptance: Create-only manager can create shift, cannot modify existing one; forbidden user cannot create; server authorization unchanged; browser and API negative tests; upstream PR if still needed.
- Deliverable: focused PR or RFC, test/verification receipt with exact SHA and fixture, documentation, compatibility and rollback note. If upstream already implements it, provide a reuse receipt instead.

## M1-01 — Golden order-to-cash

- Priority: P0
- Depends on: M0-04
- Ownership surface: sale/account/stock + suite tests
- Status: TODO
- Scope: Quote→confirm→partial deliveries→invoice→partial payments→reconcile→return/credit note; include service, currency and tax; trace source links.
- Acceptance: Balanced entries; AR agrees with open items; stock quantities and COGS agree with costing; no duplicate post on retry; cross-company denied.
- Deliverable: focused PR or RFC, test/verification receipt with exact SHA and fixture, documentation, compatibility and rollback note. If upstream already implements it, provide a reuse receipt instead.

## M1-02 — Golden procure-to-pay

- Priority: P0
- Depends on: M1-01
- Ownership surface: purchase/account/stock + suite tests
- Status: TODO
- Scope: PR→approval→RFQ→PO→partial receipt→bill/3-way match→payment→return/refund; include price variance and analytic allocations.
- Acceptance: AP agrees with open items; inventory/clearing/expense reconcile; quantity and budget exposure conserved; overbilling follows configured policy; reversals preserve evidence.
- Deliverable: focused PR or RFC, test/verification receipt with exact SHA and fixture, documentation, compatibility and rollback note. If upstream already implements it, provide a reuse receipt instead.

## M1-03 — Payment attribution correctness

- Priority: P0
- Depends on: M1-02
- Ownership surface: account, sale_payment_status, purchase_payment_status
- Status: TODO
- Scope: Map invoice/bill commercial line lineage to orders; design policy for shared/unlinked lines, taxes, rounding, credits, partial and FX payments; fail explicitly when attribution cannot be proven.
- Acceptance: One order and combined orders; unlinked charges; overpayment/credit/refund; foreign currency and cache invalidation; visible documents only; total allocation never exceeds attributable amount.
- Deliverable: focused PR or RFC, test/verification receipt with exact SHA and fixture, documentation, compatibility and rollback note. If upstream already implements it, provide a reuse receipt instead.

## M1-04 — Cost event coverage and historical evidence RFC

- Priority: P0
- Depends on: M1-03
- Ownership surface: valuation, stock, stock_card_account
- Status: TODO
- Scope: Inventory event/method matrix including supported opening, receipts/issues, returns, internal moves, landed costs, revaluation, manufacturing, close/reopen, NRV and downstream costs; distinguish supported/refused cases and historical evidence; no revival of removed projection.
- Acceptance: Signed-off costing/GL invariants and coverage manifest; independently reproducible fixture; explicit unsupported cases and no silent estimates; accounting reviewer approval.
- Deliverable: focused PR or RFC, test/verification receipt with exact SHA and fixture, documentation, compatibility and rollback note. If upstream already implements it, provide a reuse receipt instead.

## M1-05 — Stock valuation to GL reconciliation

- Priority: P0
- Depends on: M1-04
- Ownership surface: stock_card_account, valuation, account_reporting
- Status: TODO
- Scope: Read from authoritative cost distribution ledger; as-of company/book/product/category/location where meaningful; compare posting accounts; separate unposted, timing, unmapped and missing evidence; only introduce independent projection with approved RFC.
- Acceptance: Opening + movements = ending quantity/value; closing valuation ties to GL by approved mapping; missing coverage blocks certification; drill-down obeys ACL; re-run identical snapshot and test corrections.
- Deliverable: focused PR or RFC, test/verification receipt with exact SHA and fixture, documentation, compatibility and rollback note. If upstream already implements it, provide a reuse receipt instead.

## M1-06 — Deferral, assets and budget regression

- Priority: P0
- Depends on: M1-05
- Ownership surface: account, account_reporting, analytic, purchase
- Status: TODO
- Scope: Validate closed #261–263 rather than reimplement; manual cutoff, automatic job, lock dates, leap periods, service dates, asset depreciation/CIP, PR→PO→actual, dimensions, reversals.
- Acceptance: Schedule total equals recognized + remaining; booked-date report ties to GL; job retry no duplicate; budget concurrent approval/reversal conservation; asset register ties to GL.
- Deliverable: focused PR or RFC, test/verification receipt with exact SHA and fixture, documentation, compatibility and rollback note. If upstream already implements it, provide a reuse receipt instead.

## M1-07 — Finance controls and security regression

- Priority: P0
- Depends on: M1-06
- Ownership surface: account, base, security, web
- Status: TODO
- Scope: Posting/lock date, journal sequence, permissions, multi-company, attachment and report ACL, audit trail, transaction idempotency; investigate documented historical failures against current SHA.
- Acceptance: No unauthorized cross-company read/write/export; posted financial facts immutable except authorized native reversal/reset rules; exact receipt with known baseline failures and fixes; no assertions weakened.
- Deliverable: focused PR or RFC, test/verification receipt with exact SHA and fixture, documentation, compatibility and rollback note. If upstream already implements it, provide a reuse receipt instead.

## M2-01 — Indonesian fiscal localization RFC

- Priority: P0
- Depends on: M1-07
- Ownership surface: External localization + account
- Status: TODO
- Scope: Inventory existing native tax/COA/currency fields and Indonesian payroll localization; qualified accountant validates proposed chart, PPN/PPh, tax point, withholding, effective dates, rounding, invoice identity, FX and reporting. No hardcoded current rates or unverified legal claims.
- Acceptance: Approved versioned rule matrix with source/date and golden journals; separate statutory and management requirements; native reuse decision and licensing review.
- Deliverable: focused PR or RFC, test/verification receipt with exact SHA and fixture, documentation, compatibility and rollback note. If upstream already implements it, provide a reuse receipt instead.

## M2-02 — Indonesia COA and tax foundation

- Priority: P0
- Depends on: M2-01
- Ownership surface: External data-only first
- Status: TODO
- Scope: Versioned configurable COA template, journals, mappings and tax profiles using native records; implement only verified gaps; no destructive overwrite of client COA.
- Acceptance: Fresh install and upgrade; mapping for existing accounts; purchase/sale/refund/advance test cases; per-company rates effective by date; no cross-company config leak.
- Deliverable: focused PR or RFC, test/verification receipt with exact SHA and fixture, documentation, compatibility and rollback note. If upstream already implements it, provide a reuse receipt instead.

## M2-03 — Bank statement importer and dedup

- Priority: P0
- Depends on: M2-02
- Ownership surface: External bank addon/integration
- Status: TODO
- Scope: Inspect existing import paths; start with synthetic CSV/XLSX profiles, normalize dates, signed amount, currency, reference, bank account; immutable raw batch hash, deterministic identity, preview and review.
- Acceptance: Duplicate exact import creates zero lines; overlapping import flags ambiguity; malformed file rejected with row errors; totals/statement opening and closing tie; no auto-post.
- Deliverable: focused PR or RFC, test/verification receipt with exact SHA and fixture, documentation, compatibility and rollback note. If upstream already implements it, provide a reuse receipt instead.

## M2-04 — Bank matching and reconciliation extension

- Priority: P0
- Depends on: M2-03
- Ownership surface: account + external rules
- Status: TODO
- Scope: Reuse native one-document match; propose one-to-many, fees, partial, batch settlement, FX and split only where native contract permits; suggestions explain score and require approval.
- Acceptance: Partial and batch allocations conserve amount; fees/FX balanced; ambiguous matches unposted; repeated or concurrent request has one effect; undo via native reversal; ACL tests.
- Deliverable: focused PR or RFC, test/verification receipt with exact SHA and fixture, documentation, compatibility and rollback note. If upstream already implements it, provide a reuse receipt instead.

## M2-05 — Monthly closing center

- Priority: P0
- Depends on: M2-04
- Ownership surface: External close addon + account/reporting
- Status: TODO
- Scope: Company/period checklist orchestrates bank, AR/AP, stock-GL, accruals, deferrals, assets, tax, trial balance, financial statements, lock; use native actions, evidence and signoff; no parallel ledger.
- Acceptance: Open→review→approved→locked workflow with segregation; hard blockers prevent signoff; changes invalidate evidence; reopening authorized and audited; no automatic postings by checklist.
- Deliverable: focused PR or RFC, test/verification receipt with exact SHA and fixture, documentation, compatibility and rollback note. If upstream already implements it, provide a reuse receipt instead.

## M2-06 — Coretax data export and tax controls

- Priority: P1
- Depends on: M2-05
- Ownership surface: External Indonesia tax addon
- Status: TODO
- Scope: Use official published schema/version after validation; tax register by document/period, identifier checks, corrections and export, reconcile to GL; no live submission until official integration and authorization verified.
- Acceptance: Golden tax totals reconcile; deterministic export with version; rejected/missing IDs reported; no secrets or real NPWP/NIK in repo; expert review.
- Deliverable: focused PR or RFC, test/verification receipt with exact SHA and fixture, documentation, compatibility and rollback note. If upstream already implements it, provide a reuse receipt instead.

## M2-07 — Accounting preference completion RFCs

- Priority: P1
- Depends on: M2-06
- Ownership surface: Core account / external localization
- Status: TODO
- Scope: Separate cash rounding, credit limit, invoice words/QR, cash-basis tax, Anglo-Saxon, quick entry, auto bill posting into independent fit-gap and PRs; prioritize based on pilot; read-only preferences must not imply active behavior.
- Acceptance: Each approved capability has functional spec and disabled/default regression; risky posting modes independently signed off; no silent activation; defer unneeded scope.
- Deliverable: focused PR or RFC, test/verification receipt with exact SHA and fixture, documentation, compatibility and rollback note. If upstream already implements it, provide a reuse receipt instead.

## M3-01 — Migration readiness and cutover

- Priority: P0
- Depends on: M2-05
- Ownership surface: migration-tools + external mappings
- Status: TODO
- Scope: Reuse inventory/discover/map/plan/dry-run/apply/reconcile; Odoo synthetic frozen extracts, contacts/products/COA, opening GL, open AR/AP/SO/PO, inventory lots/costs, external IDs; no raw SQL financial writes.
- Acceptance: Dry-run no writes; rerun no duplicates; reject conflicting identities; reconcile source vs target at cutoff; document backup, resume, rollback and exceptions.
- Deliverable: focused PR or RFC, test/verification receipt with exact SHA and fixture, documentation, compatibility and rollback note. If upstream already implements it, provide a reuse receipt instead.

## M3-02 — Deployment and restore

- Priority: P0
- Depends on: M3-01
- Ownership surface: Core + OCloud infra
- Status: TODO
- Scope: Review upstream Docker/installer/deployment docs; immutable image and asset digest, PG18, HTTPS, backup db+attachment consistency, least privilege, logs/metrics, job runner, Dokploy staging, no prod access.
- Acceptance: Clean install, upgrade from previous tested revision, real DB readiness, recovery drill with documented RPO/RTO targets, rollback via restore for irreversible migrations; no deploy on merge.
- Deliverable: focused PR or RFC, test/verification receipt with exact SHA and fixture, documentation, compatibility and rollback note. If upstream already implements it, provide a reuse receipt instead.

## M3-03 — External addon lifecycle qualification

- Priority: P0
- Depends on: M3-02
- Ownership surface: Agent Kit + private addons
- Status: TODO
- Scope: Pin source and kit; test data-only and actual WASM package install/read/upgrade/uninstall, role scopes, version compatibility; use native build only for required unsupported capability.
- Acceptance: Reproducible package and hash; ABI and denial tests; no host SQL/ambient access; rejected unsupported capability; no core edits for private workflows.
- Deliverable: focused PR or RFC, test/verification receipt with exact SHA and fixture, documentation, compatibility and rollback note. If upstream already implements it, provide a reuse receipt instead.

## M3-04 — Implementation toolkit and pilot gate

- Priority: P0
- Depends on: M3-03
- Ownership surface: OCloud implementation artifacts
- Status: TODO
- Scope: Fit-gap, configuration, synthetic demo, data migration, role matrix, UAT, training, cutover checklist and handover; pilot distribution/services before complex industries.
- Acceptance: M1–M3 signed evidence; zero unresolved critical finance/security defects; two-company UAT; restore drill; human go/no-go; keep Odoo production until approved.
- Deliverable: focused PR or RFC, test/verification receipt with exact SHA and fixture, documentation, compatibility and rollback note. If upstream already implements it, provide a reuse receipt instead.

## M4-01 — Approval policy and activity extensions

- Priority: P1
- Depends on: M3-04
- Ownership surface: approvals/mail/external addon
- Status: TODO
- Scope: Reuse existing approvals, delegated actions, chatter and jobs; fit-gap policy by amount, company, document and role; escalation and delegation with no self-approval where required.
- Acceptance: Threshold boundary, concurrent decision, delegation expiry, audit, disabled policy and permission tests.
- Deliverable: focused PR or RFC, test/verification receipt with exact SHA and fixture, documentation, compatibility and rollback note. If upstream already implements it, provide a reuse receipt instead.

## M4-02 — Vendor bill OCR intake

- Priority: P1
- Depends on: M4-01
- Ownership surface: documents/account/purchase integrations
- Status: TODO
- Scope: Upload on PO and bill, safe private attachment, queued OCR provider, extract vendor/number/date/lines/tax, confidence and PO matching; draft proposal only; manual correction.
- Acceptance: Duplicate document detection, malformed files/timeout, no automatic posting, reviewer confirmation, attachment ACL, field provenance, retry no duplicate bill.
- Deliverable: focused PR or RFC, test/verification receipt with exact SHA and fixture, documentation, compatibility and rollback note. If upstream already implements it, provide a reuse receipt instead.

## M4-03 — Reporting and management dashboards

- Priority: P1
- Depends on: M4-02
- Ownership surface: reporting/account_reporting/analytic
- Status: TODO
- Scope: Use upstream dynamic report providers, typed pagination, pivots and drilldown; add receivable/payable, cash, margin, budget, stock and close dashboards only for gaps.
- Acceptance: Financial totals reconcile; company filters and exports enforced; benchmark against baseline with representative dataset and agreed threshold; no unbounded queries.
- Deliverable: focused PR or RFC, test/verification receipt with exact SHA and fixture, documentation, compatibility and rollback note. If upstream already implements it, provide a reuse receipt instead.

## M4-04 — Studio Lite RFC and MVP

- Priority: P2
- Depends on: M4-03
- Ownership surface: Core extension + data-only addons
- Status: TODO
- Scope: Scoped metadata for allowed custom fields, inherited views, filters and safe validation; draft→preview→publish, audit/version/export, rollback; no unrestricted code or schema edits.
- Acceptance: Admin-only; invalid relation/ACL rejected; preview/rollback, upgrade and uninstall; user roles unaffected; no core rewrite or general-purpose low-code clone.
- Deliverable: focused PR or RFC, test/verification receipt with exact SHA and fixture, documentation, compatibility and rollback note. If upstream already implements it, provide a reuse receipt instead.

## M5-01 — Portal integration baseline

- Priority: P1
- Depends on: M3-04
- Ownership surface: erpforall-portal + core integrations/portal
- Status: TODO
- Scope: Reuse upstream same-origin ERP session, static Next.js/Svelte frontend, ticket gateway and careers; check versioned contract, authorization, no-store and reverse proxy; do not rewrite stack.
- Acceptance: Deploy upstream portal against staging; ticket/customer/company isolation, attachment authorization, application disabled/enabled, idempotency, login redirect, cache test.
- Deliverable: focused PR or RFC, test/verification receipt with exact SHA and fixture, documentation, compatibility and rollback note. If upstream already implements it, provide a reuse receipt instead.

## M5-02 — Customer portal read-only

- Priority: P1
- Depends on: M5-01,M4-03
- Ownership surface: Portal + sale/account/stock bridge
- Status: TODO
- Scope: Add scoped quotations, orders, shipment status, invoices, outstanding balances and statements; explicit account/contact relationship, allowlisted operations, keyset pagination and safe file download.
- Acceptance: Customer A cannot access B or other company by guessed ID; anonymous denied; financial display ties to native posted records; no private cache; no browser API key.
- Deliverable: focused PR or RFC, test/verification receipt with exact SHA and fixture, documentation, compatibility and rollback note. If upstream already implements it, provide a reuse receipt instead.

## M5-03 — Quotation acceptance and customer actions

- Priority: P1
- Depends on: M5-02
- Ownership surface: Portal + native sale workflow
- Status: TODO
- Scope: Versioned acceptance intent referencing current quote revision, explicit identity, terms, timestamp, expiry and idempotency; native state transition only; approval if configured.
- Acceptance: Stale/expired quote refused; replay returns same outcome; no duplicate order; audit evidence and terms snapshot; unauthorized denied.
- Deliverable: focused PR or RFC, test/verification receipt with exact SHA and fixture, documentation, compatibility and rollback note. If upstream already implements it, provide a reuse receipt instead.

## M5-04 — Vendor portal

- Priority: P1
- Depends on: M5-03
- Ownership surface: Portal + purchase/documents bridge
- Status: TODO
- Scope: Supplier PO view, acknowledge, promised date, delivery notice and invoice upload to draft intake; supplier identity scoped to authorized commercial relationship.
- Acceptance: Cross-supplier access denied; change request not unilateral PO rewrite; duplicate invoice upload handled; no direct payment/posting; audit and safe downloads.
- Deliverable: focused PR or RFC, test/verification receipt with exact SHA and fixture, documentation, compatibility and rollback note. If upstream already implements it, provide a reuse receipt instead.

## M5-05 — Integration SDK and payments

- Priority: P2
- Depends on: M5-04,M4-02
- Ownership surface: Core API + external adapters
- Status: TODO
- Scope: Document JSON-2 and portal contracts; use scoped service identities, durable job/event/outbox if needed, replay protection and signed webhook validation; pilot payment provider only after verified API/terms.
- Acceptance: At-least-once delivery yields one business effect; retry/dead-letter and replay evidence; no secret in browser; settled amount reconciles with bank; sandbox before live.
- Deliverable: focused PR or RFC, test/verification receipt with exact SHA and fixture, documentation, compatibility and rollback note. If upstream already implements it, provide a reuse receipt instead.

## M6-01 — Distribution and retail profile

- Priority: P1
- Depends on: M3-04,M4-03
- Ownership surface: stock/POS/promotion + external addons
- Status: TODO
- Scope: Fit-gap barcode, price lists, promotions, stock transfer, shift, returns, replenishment, POS accounting; focus on proven gaps.
- Acceptance: End-to-end sale→shift→journal→inventory and reversal tie; concurrency and role tests; offline financial policy explicit; UAT on representative devices.
- Deliverable: focused PR or RFC, test/verification receipt with exact SHA and fixture, documentation, compatibility and rollback note. If upstream already implements it, provide a reuse receipt instead.

## M6-02 — Manufacturing profile

- Priority: P2
- Depends on: M6-01
- Ownership surface: mrp, valuation, quality, stock
- Status: TODO
- Scope: Reuse BoM, work order, planning, subcontracting, quality and lots; prove WIP/conversion/byproducts where supported; gap spec only after costing RFC.
- Acceptance: Material/yield trace, consumption and finished output balance, WIP/variance GL reconciliation, lot recall and return tests.
- Deliverable: focused PR or RFC, test/verification receipt with exact SHA and fixture, documentation, compatibility and rollback note. If upstream already implements it, provide a reuse receipt instead.

## M6-03 — Nonprofit and education profile

- Priority: P2
- Depends on: M6-02,M2-06
- Ownership surface: External analytic/budget/reporting addons
- Status: TODO
- Scope: Validate multi-year grant envelope vs native budget date windows; donor restriction/project/fund accounting and school fit-gap; Indonesian nonprofit statements with accountant approval.
- Acceptance: Grant opening, allocation, expense, restricted release, carryover and report tie; no double-count overlapping ceilings; signed reporting design; school functionality separate.
- Deliverable: focused PR or RFC, test/verification receipt with exact SHA and fixture, documentation, compatibility and rollback note. If upstream already implements it, provide a reuse receipt instead.

## M7-01 — Headless website and CMS RFC

- Priority: P3
- Depends on: M5-05,M6-03
- Ownership surface: Separate portal/website repo
- Status: TODO
- Scope: Start with static pages/catalog and block schema; public read API, draft/publish, sanitization, accessibility, SEO and branding; ERP is source of product/price truth.
- Acceptance: No unpublished data leak, XSS or privileged API key; versioned publish/rollback, page performance baseline; no full website builder until demand proven.
- Deliverable: focused PR or RFC, test/verification receipt with exact SHA and fixture, documentation, compatibility and rollback note. If upstream already implements it, provide a reuse receipt instead.

## M7-02 — Commerce

- Priority: P3
- Depends on: M7-01
- Ownership surface: Website + sale/stock/payment
- Status: TODO
- Scope: B2B catalog, customer price rules, cart/quote/order, payment and fulfillment; B2C only after validated requirements; no duplicate stock/accounting engine.
- Acceptance: Price/tax/availability revalidated server-side; idempotent checkout/payment; refund and failed payment flows; customer isolation.
- Deliverable: focused PR or RFC, test/verification receipt with exact SHA and fixture, documentation, compatibility and rollback note. If upstream already implements it, provide a reuse receipt instead.

## M7-03 — Agentic ERP

- Priority: P3
- Depends on: M7-02
- Ownership surface: ai_base + external agent adapters
- Status: TODO
- Scope: Use existing provider routes/budgets and scoped tools; read/analysis first, proposal→approval→native write; redact sensitive data, trace and cost caps.
- Acceptance: Unauthorized actions denied; no autonomous financial posting; human approval, audit, eval fixtures, budget limits, reversible operations.
- Deliverable: focused PR or RFC, test/verification receipt with exact SHA and fixture, documentation, compatibility and rollback note. If upstream already implements it, provide a reuse receipt instead.

