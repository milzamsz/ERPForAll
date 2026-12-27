---
schema: 1
id: developer/addon-guide/account-reconciliation
title: "Reconciliation of journal items"
description: "How the account addon matches receivable and payable journal items: matches, settlements, open items, residuals, matching numbers, the invoice amount due and payment status, exchange differences, unmatching, locks and what is refused."
audience: developer
kind: reference
module: account
version: next
lang: en
models: ["account.partial.reconcile", "account.full.reconcile", "account.open.item", "account.move.line"]
rpc: [{"model": "account.move.line", "method": "reconcile"}, {"model": "account.move.line", "method": "remove_move_reconcile"}, {"model": "account.move", "method": "action_items_to_reconcile"}, {"model": "account.payment", "method": "action_items_to_reconcile"}]
spec_ids: ["SPEC-ACCREC-001", "SPEC-ACCREC-015", "SPEC-ACCREC-016", "SPEC-ACCREC-017", "SPEC-ACCREC-040", "SPEC-ACCREC-109", "SPEC-ACCREC-113", "SPEC-ACCREC-130"]
---
<!-- SPDX-License-Identifier: MIT OR Apache-2.0 -->
# Reconciliation of journal items

`erp_addon_account::reconcile` matches the debit and credit items of one account with each other (ADR 0048 D4 with
amendment A7, ADR 0050 D4/D5). This release covers posted items on accounts that allow reconciliation
(`account.account.reconcile`, always on for receivable and payable accounts), in the company currency and in one
foreign currency.

<a id="models"></a>
## Models

| Model | What it holds | Written by |
|---|---|---|
| `account.partial.reconcile` | One match: debit item, credit item, amount (company currency and each item's currency), later date of the two, settlement, exchange difference entry | the service only; `unlink` unmatches |
| `account.full.reconcile` | The settlement of a component whose items are all settled; its id is their matching number | the service only; `unlink` alone is refused |
| `account.open.item` | What is still due on a matched item and its component label | the service only; users read it |

Database CHECKs keep a match positive and between two different items, and an open item's residual between zero and
the item's amount on the item's side, so an over-applied match fails whatever path writes it.

<a id="fields-on-journal-items"></a>
## Fields on journal items

`full_reconcile_id`, `matched_debit_ids` and `matched_credit_ids` are written by the service only: a caller value or
a `default_<field>` context key is refused by name. `amount_residual`, `amount_residual_currency`, `reconciled` and
`matching_number` are computed in one read per batch: from the open-item row when the item belongs to a component that
is not settled, zero when it is settled, else the item's own amounts. The number is the settlement id, else `P` with the
smallest match id of the component, else empty. These four fields are not searchable yet.

<a id="matching-and-unmatching"></a>
## Matching and unmatching

- `account.move.line.reconcile()` takes the items in the order due date (else date), amount in currency, balance,
  grouped by partner when several take part, and matches debits with credits for the smaller open amount at each step.
  A settled item whose component has an open item in the selection is left out; any other settled item is refused,
  naming the entries it is matched with that the caller may read and counting the others. An item without an amount
  is refused as having nothing to match.
- A matched journal item cannot be deleted, not even by SQL: the matches refer to their items with `ON DELETE
  RESTRICT`, and so does an item's open-item row.
- `account.move.line.remove_move_reconcile()` and `unlink` of a match remove matches; the residuals of the component are
  rebuilt from the matches that remain and the settlement goes.
- `unlink` of a settlement on its own is refused (the reference keeps the matches and shows `P` numbers again;
  that comes later).

The posted invoices among the entries get their amount due (what remains on their receivable or payable items) and
their payment status (not paid, partial, paid, reversed) in the same unit, from one function
(`reconcile::apply::refresh_moves`). A settled invoice or bill is Reversed when only its credit notes and plain entries
settle it, and a credit note when only plain entries do. Either is Paid as soon as a payment or the entry of a bank
transaction is among them. The migration
`pay_bank_settled_documents` (Accounting 1.51) gives refunds that the bank settled before that status. The "in payment"
status resolves to paid (plan decision L14). A changed status
is reported to the record history (`Transaction::track_external`), so the invoice thread shows it when the accounting
mail bridge is installed.

<a id="screens"></a>
## Matching from the screens

The Actions menu of the journal items has **Reconcile** (lists only) and **Unreconcile** for accounting users: two server
actions with the states `account_match` and `account_unmatch`. They run `reconcile()` and `remove_move_reconcile()` as
the caller and add one rule. An action that changes nothing is refused, because the caller would see no difference.

`action_items_to_reconcile()` of a posted document and of a confirmed payment opens a list of the journal items for it:
its own receivable or payable items, the items they are matched with, and the open posted items of the same account,
partner and company. It reads only, and the caller's access rows limit what the list shows.

<a id="exchange-differences"></a>
## Exchange differences

Two items in the same foreign currency are matched on what is open in that currency. An invoice of USD 1,000 at 16,000
and a payment of USD 1,000 at 15,500 settle each other in full, although they are booked at 16,000,000 and 15,500,000
in the company currency. The 500,000 that is left on one item is the exchange difference of the match:

- `reconcile_lines` posts one entry per match with a difference. It moves the rest from the account of the items to the
  **Exchange loss account** or the **Exchange gain account** of the company, in its **Exchange difference journal**
  (**Settings > Accounting > Company accounting**). A match that lacks one of them is refused with a message that names it.
- The entry is dated on the later date of the two items. If that day is locked, by any lock date, the entry goes to the
  first open month, because nobody can choose its date.
- The entry is matched with the item that keeps the rest, and the match of the two items points to it
  (`exchange_move_id`). Removing one of these matches removes both, and posts the reversal of the entry on its own date,
  or in the first open month when the hard lock covers that date. The entry cannot be reversed by itself.
- A partial settlement takes the same share of the company amount as of the foreign amount; the last one takes the
  exact rest.
- An item can stay open in its own currency only: Rp 50 of an invoice is less than half a cent in dollar books. A
  selection of open items must therefore look at both residuals. Only items in that currency can settle such a rest.

A foreign item can also meet an item in the company currency, such as a receipt in rupiah for an invoice in dollars. An
item in the company currency that is dated later pays the foreign amount it is worth on its own date. Amounts that are
equal in the company currency close each other without a difference.

Items in the company currency are matched as before and post nothing. Original matches that are imported with their
issued amounts keep those amounts and post nothing either.

Matches of foreign items made by versions before Accounting 1.51 stay as they are. If one left an invoice partly paid at
another rate, unmatch it and match the items again.

<a id="rights-and-locks"></a>
## Rights and locks

The caller needs `account.group_account_user` and write access to the items (read access to the matches when it
deletes them); the check runs before any statement reads or locks a caller-named record. One unit takes, in order:
the entry headers of every item reached through the matches (id order, with a version touch), their open items
(line-id order), then the matches and settlements (id order). A second unit racing for the same items fails with a
serialization error and applies nothing. One interactive call may reach at most 2,000 items and 4,000 matches.

<a id="refused-until-later-releases"></a>
## Refused until later releases

Items of draft or cancelled entries; items in two different foreign currencies; cash-basis taxes and early-payment
discounts. Open-item rows are created at an item's first match (the line
triggers of ADR 0048 D4 are not built), so open-item lookups by account and partner do not cover unmatched items yet.

<a id="dated-inputs-for-removed-matches"></a>
## Dated inputs for removed matches

When the reconciliation service removes a company-currency match, its existing transaction writes
two `account.reconcile.removal` rows, one per journal item. Each row preserves the original partial
ID, its own item ID, partner ID (including null), account, company and currency. The debit item's
`matched_delta` is negative and the credit item's is positive. Relative to the item's signed
balance, that delta applies for `matched_on <= cutoff < removed_on`. The company of each endpoint
supplies its own local removal date at transaction start, including matches across branches in the
same company tree. The stored later item date supplies `matched_on`.
An unmatch before a future-dated match becomes effective contributes at no cutoff.

Both normal unlink entry points share the write. Failure to identify every requested match with
dated company-currency endpoints rolls back the whole operation. The history model grants no
ordinary RPC access and refuses generic ORM mutation. PostgreSQL blocks updates, deletes and truncation of removal history. The module lifecycle refuses uninstall while removal facts exist. It has no seed data because it records actual
unmatching operations. Upgrading adds an empty table. Existing active partials supply dated inputs,
while rows removed before capture was installed cannot be reconstructed. Accounting Reports 1.8 consumes these facts. Accounting 1.7 establishes singleton accounting coverage on first initialization. An earlier writer attempting to remove matches without both signed endpoint records fails atomically.
