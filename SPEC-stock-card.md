# SPEC: `stock_card` addon (draft for discussion)

Status: **draft, not implemented**. Decisions marked **[D#]** need an answer before development starts.

## 1. Goal

A stock card per product: opening balance, every done movement in and out of a chosen scope with a running
balance, and the closing balance, for a period. Quantity first; value (cost) as a second phase.

Functional reference: the Odoo module `oc_stock_card` (OCloud, LGPL-3). This spec only re-states its
**behaviour**. No code, view or text of it may be copied (AGENTS.md rule 4); the implementation is written from
the ERPForAll framework.

## 2. Reuse / Extend / New (per `erpforall-development-patterns`)

| Candidate checked | Why it does not cover the task |
|---|---|
| `stock.report_stock_quantity` (Stock Report) | Position only, `current_only`: no past date, no movements. |
| `stock.report_moves_analysis` (Moves Analysis) | Totals of in/out per product for a period. No opening, no running balance, no per-move rows, scope fixed to "all internal/transit". |
| `stock.report_current_product_position` | Today only. |
| `valuation` ledger views | Cost engine rows, per company/product/lot, not per location; not a stock card. |

Decision: **New addon, built on the existing `reporting` engine** with a native `ReportProvider`
(the same pattern as `account_reporting.partner_ledger`, a ledger with running balance).

What the engine gives us for free, which the Odoo module built by hand: date range filter with presets, unfold per
product, load-more paging, totals, text search, drill-down to records, PDF and XLSX export. So we **drop**: the
transient `stock.card.line` table, the hand-written Excel writer, the two QWeb PDFs, the pivot view.

## 3. Scope of v1 (quantity)

### 3.1 Addon

- Name `stock_card`, path `addons/stock_card/`, native (Rust) addon, depends only on `erp-sdk` +
  `erp-addon-reporting` crates.
- `manifest.toml` depends: `["stock", "reporting"]`.
- Licence `MIT OR Apache-2.0`.

### 3.2 Entry points

1. Menu **Inventory › Reporting › Stock Card** → opens the options dialog (3.3).
2. Button **Stock Card** on the product template and product variant forms (inherited views, narrow xpath) →
   same dialog, products prefilled.

### 3.3 Options dialog

The report screen has **no generic UI for provider options**: it special-cases the Partner Ledger and General
Ledger by provider name (`addons/reporting/static/src/report-data.ts`). So v1 uses a small transient wizard
`stock.card.wizard` (skill `erpforall-wizards-actions`) whose single button returns the client action
`reporting.report` with `params = {report, options: {provider: {...}}}`.

Fields of the wizard (all mapped 1:1 to provider option keys):

| Field | Type | Default | Rule |
|---|---|---|---|
| `date_from`, `date_to` | date | first of month, today | `date_from <= date_to`, else validation error. Passed as engine `date` option (`preset: custom`). |
| `company_id` | many2one | current company | One company only. |
| `warehouse_id` | many2one | empty | Used when no location: all internal + transit locations under its view location. |
| `location_id` | many2one | empty | Internal or transit only. |
| `include_children` | bool | true | Only with `location_id`. |
| `product_ids` | many2many | empty | Storable products of the company. |
| `categ_ids` | many2many | empty | Includes sub-categories. |
| `lot_ids` | many2many | empty | Lots / serials. |
| `show_no_moves` | bool | false | Also list products with zero opening and no moves. |

No location and no warehouse → all internal + transit locations of the company. A scope that resolves to no
location → validation error ("No internal location matches the selected scope.").

**[D1]** Alternative: extend the `reporting` client with generic provider filters (many2one/many2many pickers)
and skip the wizard. Better UX, but it is a core change in another addon and its own PR. Recommendation: wizard
now, generic filters later.

### 3.4 Report record (data)

`data/stock_card_report.xml`, `noupdate="1"`:

- `reporting.report` `report_stock_card`: `provider = stock_card.stock_card`, `date_mode = range`,
  `date_default = this_month`, `comparison = False`, `multi_company = False`, `search_bar = True`,
  `hide_zero = optional`, `totals_below = False`.
- Columns (label → kind): `date` date, `reference` text, `origin` text, `partner` text, `lot` text,
  `from` text, `to` text, `qty_in` decimal, `qty_out` decimal, `balance` decimal, `uom` text.

### 3.5 Lines

```
Product A  [uom]                      opening  in   out   closing     (Group, unfoldable)
   Opening Balance                                          120
   2026-11-03  WH/IN/0012  PO0045  Vendor X  LOT1  Vendors → WH/Stock   50            170
   2026-11-05  WH/OUT/0031 SO0102  Cust Y          WH/Stock → Customers      30       140
   … load more (engine paging) …
   Closing Balance                                          140
Product B  …
```

- Product rows: `LineKind::Group`, sorted by category complete name, product display name, id. Cells
  `qty_in`, `qty_out` = period totals; `balance` column shows closing. Opening shown in its own column **[D2]**
  or only in the unfolded Opening row.
- Unfolded children: one `Section` row "Opening Balance", one `Detail` row per done move line in date order
  (`done_at, id`), one `Section` row "Closing Balance".
- Quantities in the **product unit** (`quantity_product_uom`). No total across products (different units).
- Caret on a detail row: `open` → the stock move form; `picking` → the transfer, if any. Drill checks the
  record is in scope with a `search_count` as the caller before opening it.

### 3.6 Data rules

- **Source rows:** `stock.move.line` with `membership = 'done'`, `active`, product in filter, and exactly one
  side in the scope: incoming = dest in scope and source not in scope; outgoing = source in scope and dest not in
  scope. Moves fully inside the scope are ignored.
- **Date of a row:** `done_at` of the move line (the move line stores no date; `done_at` is set once and never
  changed). **[D3]** or `stock.move.date`? Recommendation: `done_at`.
- **Period bounds [D4, decided]:** `date_from 00:00` to `date_to 24:00` in the engine's own timezone: the `tz` of the
  call's context, else UTC (`Env::tz`; the user's `res.users.tz` is not read by the engine yet). The card reads date-only
  bounds in that zone and says so on the report; full datetime filter text is read as UTC. The suite sets `tz` in the
  context to test the 23:30-local boundary.
- **Opening quantity per product** = current quants in scope − (incoming − outgoing) of done lines with
  `done_at >= period start`. Reads only recent rows, whatever the history size. Lot filter applies to quants and
  lines alike.
- **Running balance across load-more pages:** the first row of page *n* starts from opening + net of all rows
  before it. Use keyset paging on `(done_at, id)` and one aggregate read for the rows before the page; never load
  the earlier pages.
- **Corrections** (`stock.move.line.correction`, append-only changes to quantity, locations, lot, owner of a done
  line). **[D5]** Options:
  a. Show the line as it is now (corrections applied), dated at `done_at`. Simple, matches quants, but a closed
     period's card can change later.
  b. Show the original line at `done_at` and each correction as its own row at the correction time. Auditable,
     needs a timestamp on the correction (to verify: the model has `log_access = false`).
  Recommendation: (a) in v1, (b) only if auditors need it.
- **Serial children** (`stock.move.line.serial`): a child-mode line keeps no lot itself; its lots are on the
  children. Lot filter and the Lot column must read the children; one row per serial child **[D6]** or one row
  per line with a lot list.
- **Consigned stock** (owner set): counted in quantity, like quants.
- **Read as the caller through the ORM** (record rules, company rules apply). No raw SQL on stock tables.
- **Bounds:** respect `reporting.max_screen_lines`; refuse, never cut.
- **Unknown option keys** and a second company are refused with a validation error.

### 3.7 Security

- `stock.card.wizard`: `ir.access` row `crud` for `stock.group_stock_user`.
- The report itself: what a user sees is what their rights on `stock.move.line` / `stock.quant` allow.
- Menu and product button: `stock.group_stock_user`.

### 3.8 Performance

`stock.move.line` has no index on `done_at` (only `_reservation`). Period reads need one:
`(company_id, product_id, done_at) WHERE membership = 'done' AND active`. **[D7]** Add it in `stock` (its own
table, cleanest) or from `stock_card` (to verify that an `#[extend]` may declare indexes, and that uninstall
drops it).

## 4. Phase 2 (value) — bridge addon `stock_card_account`, built after v1

D8–D10 are settled as recommended (see `HANDOFF-stock-card.md`, Stage 2).

Valuation in ERPForAll is **per company / product / lot, not per location** (`stock.valuation.journal`:
`quantity_delta`, `booked_delta`, `effective_time`, `role` initial/adjustment; cost state in
`stock.valuation.state`). That is different from Odoo's `stock.move.value`.

- Extra columns `unit_cost`, `value_in`, `value_out`, `balance_value` (monetary) with `groups` set.
- Whole-company scope: values straight from the journal (sum of `booked_delta` up to a date). Adjustment rows
  become their own dated **Revaluation** rows instead of a plug line, so the card reconciles by construction.
- Location / warehouse scope: quantity × company unit cost at the row date (the journal has no location).
  **[D8]** Accept that, or show values only for the whole-company scope?
- Journal and cost-state models have no access rows; read them elevated only after checking the caller's group,
  only for the products the caller's own read returned (pattern: `addons/stock_account/src/report_value.rs`).
- **[D9]** Value group: reuse `stock.group_stock_manager` (as the Stock Report's Value column does) or add
  `stock_card.group_valuation`. Recommendation: reuse.
- **[D10]** Packaging: depend on `stock_account` in `stock_card`, or a bridge addon `stock_card_account` so the
  quantity card installs without accounting. Recommendation: bridge (keeps the card usable for stock-only users).

## 5. Tests (rule 1: a test per behaviour)

Unit (in `addons/stock_card/src`, `mod tests`): scope resolution, in/out classification, running balance,
keyset page start balance, option validation (unknown key, two companies, from > to).

Full stack (new suite crate `crates/erp-suite-stock` **[D11]**, since none exists; never in `erp-test-models` or
`erp-cli`), calling `erp_addon_reporting::runtime::report_lines` as a stock user:

1. Receipt 100, delivery 30 in the period → opening 0, in 100, out 30, closing 70.
2. Moves before the period → correct opening; closing = quants today when `date_to` = today.
3. Internal transfer inside the scope → not shown; across the scope (location scope) → shown.
4. Sub-locations on/off; warehouse scope; whole-company scope.
5. Category with sub-category; lot filter, including serial children.
6. Period boundary in the timezone (move at 23:30 local on the last day is in).
7. Corrected done line (per [D5]).
8. User of another company sees nothing of it; second company in options refused.
9. Paging: load-more page 2 starts with the right balance.
10. Wizard: from > to refused; product button prefills products.

Commands: `scripts/check.sh -p erp-addon-stock-card -p erp-suite-stock --tests`.

## 6. Out of scope

Pivot view, separate "summary" PDF (the folded report exported is the summary), Indonesian translation (follow
whatever i18n mechanism the stock addons use, later), comparison periods, multi-company in one card.

## 7. Files (expected, v1)

```
addons/stock_card/
  Cargo.toml  manifest.toml
  src/lib.rs            provider registration
  src/provider.rs       ReportProvider: init_options, lines, expand, drill
  src/scope.rs          options → locations / product domain
  src/wizard.rs         stock.card.wizard (transient) + action
  data/stock_card_report.xml
  views/stock_card_wizard_views.xml  views/product_views.xml  views/menus.xml
  security/ir.access.csv
crates/erp-suite-stock/  (tests)
```

## 8. Decisions to take

| # | Question | Recommendation |
|---|---|---|
| D1 | Wizard vs generic provider filters in `reporting` | Wizard now |
| D2 | Opening as a column on product rows? | Yes, a `opening` column |
| D3 | Row date: `done_at` or `stock.move.date` | `done_at` |
| D4 | Timezone of period bounds | Whatever the engine uses |
| D5 | Corrections: as-is now, or as separate rows | As-is now (v1) |
| D6 | Serial children: one row each or one per line | One row each |
| D7 | `done_at` index in `stock` or in `stock_card` | In `stock` |
| D8 | Value for location scope | Qty × company unit cost |
| D9 | Value group | `stock.group_stock_manager` |
| D10 | Value packaging | Bridge `stock_card_account` |
| D11 | Suite crate name | `erp-suite-stock` |

## Stage 2 status (built)

`stock_card_account` is built against D8. A whole-company card takes its values from the valuation journal.
A warehouse or location card values the quantity in the scope at the company unit cost (journal worth over
journal quantity) at each row's instant; a change of the unit cost shows as a revaluation row after the moves
of its instant, and every shown balance is a rounded worth, so a page adds up exactly. A lot filter on a
valued scope is refused. Limits: nothing outside tests writes `stk_value_journal` rows yet, so the tests seed
them and AVCO/FIFO/standard/landed-cost/lot-valued flows are not distinguishable; a journal row counts at its
`effective_time` read to the second, taken as the move's `done_at`; paging of a scoped card is built but only
the single-page case is tested.
