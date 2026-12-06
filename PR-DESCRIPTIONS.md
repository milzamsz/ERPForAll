# Pull request plan: stock card

All four target `main`. Merge in this order, rebasing each next branch onto `main` after the previous merges
(`git rebase --signoff main`; identical cherry-picked commits drop out on their own).

| # | Branch | Base | Topic |
|---|--------|------|-------|
| 1 | `pr/stock-card` | main | Stock Card report of quantities (`stock_card`), done-line date index |
| 2 | `pr/valuation-journal` | main | Valuation journal written from primary-book postings |
| 3 | `pr/stock-correction` | pr/stock-card | Corrections to done move lines |
| 4 | `pr/stock-card-account` | pr/stock-correction + pr/valuation-journal commits | Value columns for the card (`stock_card_account`) |

## 1. feat(stock_card): stock card report of quantities
Adds the `stock_card` addon: opening, in, out and closing quantities of one product over a period, by company,
warehouse or location, with lot filter, paging, wizard and timezone-aware period edges (context `tz`, else UTC; the
Opening Balance row names it). Adds a partial index on done move lines by date in `stock`.
Tests: `crates/erp-suite-stock/tests/stock_card.rs` (9), `crates/erp-cli/tests/stock_card_install.rs`.
Checked: clippy `-D warnings` on stock, stock_card, erp-suite-stock, erp-cli; the 9 card tests pass.

## 2. feat(valuation): carry the valuation journal
Projects each primary-book cost distribution into `stk_value_journal` (standard, average, FIFO). A movement becomes a
source, an allocation and an `initial` row; a landed cost becomes an `adjustment` row. Products without a category get
no rows (journal requires one; marked `shortcut:`). Standard revaluation, period close/reopen, NRV, downstream and
conversion costs are not projected yet (marked `shortcut:`).
Tests: unit tests in `journal.rs`; the `erp-cli` stock_account fixture asserts the two journal rows of a real gain and
delivery and keeps the pre-publication refusal check.
Checked: clippy on valuation and erp-cli; the fixture passes.

## 3. feat(stock): corrections to done move lines
`correct_done_line` and a schema guard that accepts a change of quantity, locations or lot only together with the
line's next correction row; purchase, sale and valuation follow the corrected quantity.
Tests: `addons/stock/tests/move_flow/correction.rs`.
Checked: clippy on the touched addons; `move_flow` 72 of 72.

## 4. feat(stock_card_account): value columns for the stock card
Adds `unit_cost`, `value_in`, `value_out`, `balance_value` from the journal for the company card, and values warehouse
and location cards as quantity times the company unit cost at the row date. Corrected done lines show as they stand.
Tests: card suite 15 of 15; the `erp-cli` fixture reads the card after a real posting (value in 100, out 75, balance 25).

## Known and not fixed here
- `scripts/check.sh --tests` was not run (needs cargo-nextest); targeted suites above were.
- Seven `erp-addon-stock` tests fail the same way on `main`: batch 1, location_ownership 3, route_lifecycle 2,
  warehouse_company 1.
