# Handoff prompt: implement `stock_card` v1 (quantity) and phase 2 (value)

Copy everything below the line into a new agent session started in the ERPForAll repository.

---

Implement the stock card in ERPForAll, following `SPEC-stock-card.md` at the repository root, in two stages:

- **Stage 1:** the new addon `stock_card`, quantities only (spec sections 3, 5, 7).
- **Stage 2:** the bridge addon `stock_card_account`, which adds values (spec section 4).

Finish Stage 1 completely (code, tests, checks green, committed) before starting Stage 2. If Stage 1 is blocked,
stop and report; do not start Stage 2 on a broken Stage 1. Read these first, in this order:

1. `AGENTS.md` (rules: test per behaviour, fail loudly, no copied code, never claim what you did not run).
2. `SPEC-stock-card.md` (the whole spec).
3. Agent kit skills in `/home/milzam/Workspace/reference/erpforall/erpforall-agent-kit/skills/`:
   `erpforall-create-addon`, `erpforall-dynamic-reports`, `erpforall-wizards-actions`, `erpforall-extend-addon`,
   `erpforall-security`, `erpforall-menus-actions`, `erpforall-addon-tests`, then `erpforall-review` before you finish.
4. Reference implementations in this repo: `addons/account_reporting/src/partner_ledger.rs` (native ledger
   provider with running balance, line-id `locate`, paging, drill), `addons/stock/data/stock_report_data.xml` and
   `addons/stock/data/current_position_report.xml` (stock report records), `addons/stock/src/stock_move_line.rs`
   (done lines: `membership`, `done_at`, corrections, serial children), `crates/erp-suite-sale/tests/report_providers.rs`
   (full-stack report tests).
5. For Stage 2 also: `addons/stock_account/src/report_value.rs` (how a report reads valuation data elevated,
   only after checking the caller's group), `addons/stock_account/src/valuation_01_source.rs` (sources:
   `origin_model`, `origin_id`, `effective_time`, `method`), `valuation_02_journal.rs` (journal:
   `quantity_delta`, `booked_delta`, `role` initial/adjustment, `cause_journal_id`, `lot_id`),
   `valuation_03_state.rs` (cost state per company/product/lot), and `addons/stock_account/data/stock_account_report_data.xml`
   (a Value column added to a stock report with `groups`).

The functional reference is the Odoo module `oc_stock_card`
(`/home/milzam/Workspace/odoo-dev/libraries/ocloud-odoo-modules/20.0/20.0/inventory/oc_stock_card`). It is
LGPL-3 Odoo code: you may read it to understand behaviour, but you must not copy any code, view XML or text from it.

## Decisions (use these; they are the spec's recommendations)

- D1: options dialog is a transient wizard `stock.card.wizard` that returns the `reporting.report` client action
  with `params.options.provider`. Do not change the `reporting` addon's client.
- D2: product rows carry an `opening` column (add it to the report columns).
- D3: row date is `stock.move.line.done_at`.
- D4: period bounds follow the timezone the reporting engine already uses for datetime filters; find it in
  `addons/reporting/src/options.rs` / `runtime.rs` and follow it. Say in your report what it is.
- D5: show done lines as they are now (corrections applied), dated at `done_at`.
- D6: one detail row per serial child for child-mode lines.
- D7: add the index `(company_id, product_id, done_at) WHERE membership = 'done' AND active` in the `stock`
  addon on `stock.move.line` (bump the `stock` version; add a migration only if index sync needs one).
- D11: put full-stack tests in a new suite crate `crates/erp-suite-stock` (copy the layout of an existing
  `erp-suite-*` crate; register it in the workspace).

- D8 (Stage 2): whole-company scope takes values straight from the valuation journal. Location or warehouse
  scope values each row as quantity × the company unit cost (of the product, or of the lot for lot-valued
  products) at the row date; transfers that cross the scope use the card's running unit cost.
- D9 (Stage 2): value columns are visible to `stock.group_stock_manager` only (column `groups`). Users without it
  get no value columns, no revaluation rows, and no valuation data read at all.
- D10 (Stage 2): values live in a bridge addon `stock_card_account`, depends `["stock_card", "stock_account"]`,
  auto-installed when both are present if the manifest supports that (check `erpforall-create-addon`).
  `stock_card` alone must keep working without accounting.

If something in the code contradicts the spec or a decision (for example a field does not exist, the engine
cannot do what the spec assumes), stop and report it instead of inventing a workaround.

## Deliverables

- `addons/stock_card/` per spec section 7: `Cargo.toml`, `manifest.toml` (depends `stock`, `reporting`; licence
  `MIT OR Apache-2.0`), provider `stock_card.stock_card`, scope resolution, wizard, report data, wizard view,
  product template + variant form button (narrow xpath on the existing forms), menu under Inventory › Reporting,
  `security/ir.access.csv` (`stock.group_stock_user`).
- Register the addon wherever the workspace lists addons (check how `addons/stock_mail` or another small native
  addon is wired: workspace `Cargo.toml`, any addon registry or feature list).
- Provider rules from the dynamic-reports skill: read only as the caller through the ORM (no raw SQL on stock
  tables), refuse unknown option keys and more than one company, validate every `LineId` before any query,
  respect `reporting.max_screen_lines`, keyset paging on `(done_at, id)` with the page's starting balance from one
  aggregate read (never load earlier pages), drill checks scope with `search_count` before opening a record.
- Tests from spec section 5: unit tests in the addon and the 10 full-stack scenarios in `erp-suite-stock`.

## Stage 2 deliverables (`stock_card_account`)

- Design the extension point in Stage 1 so Stage 2 adds values without editing `stock_card`'s logic: for
  example a provider hook or a second provider name the bridge registers and the report record switches to.
  Pick the smallest mechanism the `reporting` engine and the addon system already support; say which one.
- Report columns `unit_cost` (decimal), `value_in`, `value_out`, `balance_value` (monetary, company currency),
  each with `groups = stock.group_stock_manager`, added by the bridge's data file to `stock_card.report_stock_card`.
- Values per D8. In whole-company scope:
  - opening value = sum of `booked_delta` with `effective_time` before the period start;
  - a move row's value = the journal rows whose source is that move (find how a source points to a stock move:
    `origin_model` / `origin_id`; verify, do not guess);
  - `role = adjustment` rows (landed costs, revaluations, cost corrections) become their own dated
    **Revaluation** rows in the card, not a plug line;
  - closing value = sum of `booked_delta` up to the period end.
- Reconciliation invariant, asserted in tests for every product: opening + in − out ± revaluation = closing, for
  quantity and value. In location scope, if the invariant needs a balancing Revaluation row at the period end,
  add it and say so in the report.
- Security: the valuation models have no access rows. Read them elevated (`sudo(true)`) only after
  `check_access`/group check of the caller, only for the companies in the report options and only for the
  products the caller's own move-line read returned, exactly as `report_value.rs` does. Never read them for a
  user without the group.
- Money: `Decimal` and the money helpers of `erp_sdk::money`, rounded to the company currency; never floats.
- Tests in `crates/erp-suite-stock` (Stage 2 section):
  1. AVCO product: two receipts at different costs, one delivery → values match the journal; invariant holds.
  2. FIFO product: same flow → out value follows FIFO layers.
  3. Standard-cost product with a standard price change in the period → Revaluation row on the change date.
  4. Landed cost added after the receipt → Revaluation row, invariant holds.
  5. Lot-valued product → lot cost, not product cost.
  6. Location scope with an internal transfer crossing it → valued at running unit cost.
  7. Stock user (not manager) → no value columns, no revaluation rows, and no elevated valuation read happens.
  8. `stock_card` installed without `stock_account` → card works, no value columns.

## Checks to run and report

```
scripts/check.sh -p erp-addon-stock-card -p erp-addon-stock -p erp-suite-stock --tests
scripts/check.sh -p erp-addon-stock-card-account -p erp-suite-stock --tests
```

(Use the real package names from the `Cargo.toml` files; needs PostgreSQL 18 through `DATABASE_URL`.) Also run
`scripts/check-layers.py` via `check.sh` and, if you touched client code, `pnpm run typecheck` in `web/`. Report
exactly what you ran and the result; if a check could not run, say so.

## Git

Work on the current branch. Commit in small steps with conventional messages (`feat(stock_card): ...`,
`feat(stock): index done move lines by date`, `feat(stock_card_account): ...`). Keep Stage 1 and Stage 2 in
separate commits so they can go to two pull requests (AGENTS.md: one topic per PR). Do not sign off commits (the human does `-s`), do not push, do not
open a pull request. Keep `SPEC-stock-card.md` in sync if a decision changes during the work.

## Done means

The addon installs on a fresh database together with `stock`; the menu and the product button open the wizard;
the report shows opening, moves with running balance and closing per product, pages correctly, exports through
the engine. With `stock_card_account` installed, a stock manager also sees unit cost, value in/out, balance value
and dated Revaluation rows, and every product reconciles; a stock user sees quantities only. All listed checks
pass; a short report lists what was built per stage, what was run, and anything left open.
