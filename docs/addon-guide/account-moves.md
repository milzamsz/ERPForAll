---
schema: 1
id: developer/addon-guide/account-moves
title: "Journal entries and journal items: drafts and posting"
description: "The account.move and account.move.line models of the account addon: stored fields, defaults, how debit and credit become the balance, the balance check of drafts, the line rules, posting, reset to draft and cancel."
audience: developer
kind: reference
module: account
version: next
lang: en
models: ["account.move", "account.move.line"]
rpc: [{"model": "account.move", "method": "action_post"}, {"model": "account.move", "method": "button_draft"}, {"model": "account.move", "method": "button_cancel"}]
spec_ids: ["SPEC-ACCMOVE-001", "SPEC-ACCMOVE-009", "SPEC-ACCMOVE-022", "SPEC-ACCMOVE-031", "SPEC-ACCMOVE-035", "SPEC-ACCMOVE-036", "SPEC-ACCMOVE-074", "SPEC-ACCMOVE-094", "SPEC-ACCMOVE-118", "SPEC-ACCMOVE-043", "SPEC-ACCMOVE-048", "SPEC-ACCMOVE-054", "SPEC-ACCMOVE-129"]
---
<!-- SPDX-License-Identifier: MIT OR Apache-2.0 -->
# Journal entries and journal items: drafts and posting

`erp_addon_account::moves` holds the journal entry header `account.move` ([`AccountMove`]) and its items
`account.move.line` ([`AccountMoveLine`]). An entry is created, edited, checked for balance and
deleted as a draft, then posted, cancelled or returned to draft through the posting service. Screens (form, list,
search) come with the accounting UI tasks; the three operations are RPC methods for now.

<a id="stored-fields"></a>
## Stored fields

| Model | Stored | Read through the entry or company |
|---|---|---|
| `account.move` | `name`, `ref`, `date`, `state`, `move_type`, `journal_id`, `company_id`, `currency_id`, `partner_id` | `company_currency_id` |
| `account.move.line` | `move_id`, `company_id`, `journal_id`, `date`, `parent_state` (stored related of the entry), `account_id`, `partner_id`, `name`, `sequence`, `display_type`, `currency_id`, `amount_currency`, `balance`, `is_storno`, `date_maturity` | `move_name`, `ref`, `company_currency_id` |

`debit` and `credit` are virtual generated columns over `balance` and `is_storno` (ADR 0048 D1); a storno line keeps
a negative amount on its own side. Both models declare `owner_only_stored_fields = []`: another addon that adds a
stored field to them fails the registry build (ADR 0048 D7) and keeps its data in a companion table instead.

Default order: entries by date, then number, then id, all descending; items by date descending, then entry descending,
then id (no copy of the entry number on the line).

<a id="defaults-of-a-new-draft"></a>
## Defaults of a new draft

- **Journal**: the first `general` journal (journal order) of the entry's company or one of its parents that the caller
  can read; one in the entry's currency first when a currency is given. None: a `UserError` asking for a journal.
- **Company**: the active company when the journal belongs to it or to one of its parents, else the journal's company.
- **Currency**: the journal's, else the company's. A line takes the entry's currency.
- **Date**: today in the caller's time zone. **Type**: `entry` (invoice types arrive with the invoicing tasks).
- **Number** (`name`): empty. Only posting gives a number; a value or a `default_name` context key is refused.

<a id="debit-credit-and-balance"></a>
## Debit, credit and balance

`debit` and `credit` are flagged `input_adapted = true`, so a create or write that names them reaches the line's
`_adapt_generated_input` before the generated-column guard (ADR 0215), on every path (typed and dynamic calls, nested
`line_ids` commands, imports):

- `debit = d` gives `balance = d`, `credit = c` gives `balance = -c`, both together give `d - c`.
- On a write, a side written as zero keeps the stored amount of the other side; a non-zero side replaces it.
- Both sides non-zero on one line, or a `balance` that contradicts the debit and credit given with it, is refused
  (`Validation`).

In the company currency `amount_currency` equals `balance`: the written one sets the other, and two different values
are refused. Monetary values are rounded on their currency's increment by the ORM (ADR 0087).

<a id="foreign-currency"></a>
## Lines in another currency

When a line's currency is not the company currency, the amount that is not given is converted through the exchange
rate (SPEC-ACCMOVE-014, 025, 032, 034):

| Call | Given | Result |
|---|---|---|
| create | `amount_currency` only | `balance` = `amount_currency` converted into the company currency |
| create | `balance` (or `debit`/`credit`) only | `amount_currency` = the balance converted into the line currency |
| create | both, or neither | kept as given (zero when neither); no rate is read and the two are not compared |
| write | `amount_currency` without `balance` | `balance` re-derived; with `currency_id` in the same write, in the new currency |
| write | `balance` without `amount_currency` | the stored `amount_currency` is kept |
| write | `currency_id` alone | both amounts are kept |

- The rate is the `spot` rate of the entry's company (its root company's rates, else shared ones) on the entry's
  `date`, under the base rule `RateDateRule::StrictlyBefore`: the latest rate strictly before that date; with none
  before it, the earliest later one (`erp_addon_base::money`, SPEC-BASE-061). Invoices, which convert at their invoice
  date, are not delivered yet.
- The rate is an exact ratio: no float is involved. The quotient is rounded once, on the increment of the currency it
  is converted into, half away from zero (`CURRENCY_ROUNDING_MODE`, ADR 0046 D2/D3).
- A currency without any rate is refused with base's `UserError`, which names the currency, the company and the date.
  No rate of one is assumed.
- Conversions are batched: one rate read per company and entry date (and per 255 currencies), never one per line.
- The rates are read as the caller: internal users read `res.currency.rate`, so no right is added and nothing is
  elevated.
- The total of a plain entry (`amount_total`) is in the entry's currency. In the company currency it is the sum of the
  debits. In another currency it is the sum of the amounts in currency of the debits, or of the credits when a debit
  has another currency; when both sides do, the debits are converted at the entry date.
- Rounding each line on its own can leave an entry that balances in the line currency unbalanced in the company
  currency (1, 1 and -2 EUR at a rate of 3 give 0.33, 0.33 and -0.67 USD). The balance check then refuses it like any
  other unbalanced entry.
- A change of the entry date re-derives nothing on the server. In the reference this is form behaviour (onchange),
  not delivered yet.

<a id="balance-check"></a>
## Balance check

After a create, write or delete of entries or lines, the touched entries must balance: one SQL aggregate over their
lines, compared with zero exactly (amounts are on the currency increment). An unbalanced entry is a `UserError` that
names the entry and the difference. Nested `line_ids` commands are checked once, after all of them ran. The context
key `check_move_validity = false` skips the check (a form saving an incomplete draft); any value other than a
boolean is a `Programming` error.

<a id="line-rules"></a>
## Line rules

- An accountable line (`display_type = product`) needs an account; a section, subsection or note line has no amount and
  no account (named CHECK constraints).
- `move_id` never changes: a write that moves a line to another entry, directly or through `line_ids` link commands,
  is refused. Delete the line and add a new one to the other entry.
- Account, journal and partner must suit the entry's company (`check_company`).
- Deleting an entry deletes its lines.
- `is_storno = true` is refused until the company's storno setting exists (not delivered yet).

<a id="posting"></a>
## Posting, reset to draft and cancel

The state of an entry changes only through three methods of `account.move` (module `moves::post`); a caller-written
`state` (or `parent_state` on a line) is refused, also as superuser. Each needs `account.group_account_user` (or
superuser mode) and write access to every entry, and is atomic: a refusal leaves every entry as it was.

- `action_post` ([`post_moves`]) posts draft entries. It collects every refusal of the batch and raises them together
  as one `UserError`, one line each: an entry not in draft, an entry without an accountable line, an archived journal, an inactive currency, an archived account, an account none of whose
  companies is the entry's company or one of its parents, an unbalanced entry. An entry dated on or
  before the fiscal-year, sales, purchase or tax lock date is re-dated to the day after the latest violated lock,
  adjusted to the journal's numbering reset (ADR 0147 D4, the reference's rule); the new date is checked again and a
  period that is not open refuses it. The hard lock date refuses the entry, unless nobody chose its date
  ([generated entries](accounting-fiscal-periods.md#generated-entries)). A missing fiscal period is refused naming
  `ensure_periods`. Then one statement sets the entries and their items to `posted` with the final date, and the
  entries take the next numbers of their journals (`numbering`, ADR 0048 D2.3 step 7): a credit note in the refund
  chain of a journal that keeps one (`R` before the code), everything else in the document chain. For plain entries
  the number of statements does not depend on the batch size.
  - The lock check holds the rows of the checked companies and their parents shared until the transaction ends:
    a lock date committed after the posting transaction began fails the posting with a serialization error
    (`40001`) and the unit of work is retried under the new date, and a lock-date change waits for postings in
    flight.
  - A draft that carries a number is refused with the collected checks where posted entries cannot be reset: such a
    number was written by hand under an earlier version, and it could repeat a posted number or take one the chain
    gives out later. Clear the number or change the journal to post the entry. Where posted entries can be reset, a
    draft keeps the number it was given, and a number that another entry of the journal has is refused.
  - The draft invoices of the batch are first rebuilt from their product lines (`invoice::sync_lines`), so a price,
    quantity, discount or tax written on an invoice line directly is in the tax line, the receivable or payable
    line and the totals before the invoice checks read them. This part writes each changed line and header on its
    own.
  - A re-dated entry keeps its company-currency balances; they are not converted again at the new date.
- `button_draft` ([`reset_moves`]) returns cancelled entries to draft. A posted entry is refused and corrected by a
  reversal, unless the company has **Allow Resetting Posted Entries** on (`allow_posted_reset`, off by default).
  - An entry that was posted before keeps its number. As a draft it can be changed within the journal, type and
    numbering period of that number; another journal, type or period, clearing the number and deleting the entry are
    refused. When a lock date would move it into another period, posting refuses it. Cancel such an entry and enter a
    new one: the cancelled entry keeps the number, so the journal has no gap.
- `button_cancel` ([`cancel_moves`]) cancels draft entries; a posted one is refused for the same reason.
- A posted plain entry is reversed once, in full. The form opens the dialog `account.move.reversal`, which posts the
  reversal and matches its open items with those of the original, per account, partner and currency.
  `action_reverse` prepares the same reversal as a draft for services. While a reversal is a draft or posted, the
  original shows it in `reversal_id`, a second one is refused by name, and the original stays posted. A cancelled
  reversal makes room for another one. The reversal keeps the taxes, tax items and due dates of the original's items.

The tax lock date binds an entry with a line that carries taxes, or with a tax line, at posting and re-dates it like
the other lock dates. The tax report counts tax lines only (`tax_line_id`). On an invoice the line sync makes them; on
a plain entry no tax is computed from `tax_ids`, so its form shows **Tax Line** (`tax_repartition_line_id`) instead: the
item counts as an amount of the tax of that line.

A posted or cancelled entry keeps everything but its reference (`moves::post::POSTED_MOVE_WRITABLE`), and its items
everything but their label and due date (`POSTED_LINE_WRITABLE`, both lists from ADR 0048 D3 R1b). Any other field
written on one, the invoice fields included (invoice and due dates, totals, payment state, invoice lines, quantity,
price, discount, product, subtotals) and `state`, is refused with a `UserError` that names the fields. The check runs
on the final values of the write, after the invoice date has set the accounting date. Items cannot be added to such an
entry or deleted from it, and it cannot be deleted.

Adding, changing or deleting an item takes its entry's header row in id order with a version update, the order
posting locks headers in. An item change and a posting of the same entry therefore never both commit: whichever
commits second fails with a serialization error (`40001`), and its retry sees the other's result.

These guards read and lock an entry by the id the caller gave, so they ask the caller's rights on that entry first:
write access for a change of the entry or of its items (adding and deleting an item included), unlink access for a
delete. A caller without them gets the access refusal, which never carries the state or the number of the entry, and
takes no lock.

Not delivered yet: the database guards on posted rows (the balance and line-state triggers of ADR 0048 D3 and the
posting batch row), the markers that record a re-dating (ADR 0147 D4), the outbox event per posting batch, hashing,
scheduled posting and invoice-specific checks.

Upgrading `account` to 1.2 drops the draft-only CHECK constraints of the earlier version
(`migrations/1.2/pre-drop-draft-only-checks.sql`).

<a id="access"></a>
## Access

`account.group_account_readonly` reads entries and items; `account.group_account_user` creates, writes and deletes them.
Each model has the generated company rule of its `company_id` (exact company). The reference's invoicing group is not
delivered yet.

<a id="rules-the-database-takes-over-with-posting"></a>
## Rules the database takes over with the posted-row guards

Checked by the ORM for now, by triggers once the posted-row guards are delivered (ADR 0048 D3): company of accounts and journals (R4c),
the line's entry never changing (R1a), amount in currency equal to the balance in the company currency (R4d), amounts on
the currency increment (R4e).
