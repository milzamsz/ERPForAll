---
schema: 1
id: developer/addon-guide/account-payments
title: "Payments and payment methods"
description: "The account.payment, account.payment.method and account.payment.method.line models of the account addon: drafts without entry, posting, the outstanding account, status and flags, cancel and reset, the Register Payment dialog, rights and what is not built yet."
audience: developer
kind: reference
module: account
version: next
lang: en
models: ["account.payment", "account.payment.method", "account.payment.method.line", "account.payment.register"]
rpc: [{"model": "account.payment", "method": "action_post"}, {"model": "account.payment", "method": "action_cancel"}, {"model": "account.payment", "method": "action_draft"}, {"model": "account.payment", "method": "action_validate"}, {"model": "account.payment", "method": "action_undo"}, {"model": "account.payment.register", "method": "action_create_payments"}, {"model": "account.move", "method": "action_register_payment"}, {"model": "account.move", "method": "action_block_payment"}, {"model": "account.move", "method": "action_release_payment"}]
spec_ids: ["SPEC-ACCPAY-001", "SPEC-ACCPAY-002", "SPEC-ACCPAY-003", "SPEC-ACCPAY-006", "SPEC-ACCPAY-007", "SPEC-ACCPAY-015", "SPEC-ACCPAY-020", "SPEC-ACCPAY-021", "SPEC-ACCPAY-031", "SPEC-ACCPAY-046", "SPEC-ACCPAY-056", "SPEC-ACCPAY-058"]
---
<!-- SPDX-License-Identifier: MIT OR Apache-2.0 -->
# Payments and payment methods

`erp_addon_account::payment` holds the payment `account.payment` ([`AccountPayment`]), the payment method
`account.payment.method` and the method line `account.payment.method.line` (a method on one journal).

<a id="methods-and-method-lines"></a>
## Methods and method lines

The addon ships two methods, Manual Payment inbound and outbound (`data/account_payment_data.xml`). Every bank, cash
and credit-card journal created through the ORM, or changed into one, gets one line of each; journals that existed
before version 1.3 of the addon get them at the 1.4 upgrade step, and the demo bank and cash journals their demo
outstanding accounts there as on a fresh install (the step fails by name when the two methods did not load). A line's `payment_account_id` is the outstanding receipts (inbound) or payments
(outbound) account of its payments. Methods and lines are written by accounting managers.

<a id="a-payment-s-life"></a>
## A payment's life

| Status | How it gets there | Journal entry |
|---|---|---|
| Draft | created | none (ADR 0048, parity treatment A4 W10) |
| Paid | `action_post` | created and posted through `moves::post_moves`, numbered in the journal's payment chain (`P` before the code) |
| Reconciled | its liquidity item is settled, or it is matched with invoices (or bills) that are all paid and its outstanding account is not a bank or cash account; or `action_validate` | unchanged |
| Cancelled | `action_cancel` on a draft | none |
| Cancelled | `action_undo` on a paid or reconciled payment | stays posted, with its posted full reversal |

A new payment takes the currency of its journal (else its company's) and the journal's first method line of the
direction. The form does the same when the journal or the direction changes; another currency can still be chosen after
that. A payment added inside a batch starts with the bank and the direction of the batch.

`partner_bank_id` is the bank account the money of an outbound payment is sent to. It must belong to the payment's
customer or vendor (compared by commercial entity), a received payment has none, and an archived one is refused by
name at posting. The form proposes the partner's first active account; `create` does not fill it in. Payments confirmed
before version 1.51 have none.

A reconciled payment can join or leave a draft batch until `is_matched` is true, that is until the bank carried it out.

`state`, `name`, `move_id`, the reconciliation flags, the outstanding account and `is_sent` are written by these
actions only: a value given to `create` or `write`, or a `default_*` context key, is refused by name (a new payment may
say `state = "draft"`). `action_post` never books a payment that already has an entry. The reference resets a confirmed
payment and its entry to draft; under the reversal-only policy (ADR 0146) that is refused here. The entry of a payment
in a locked month is dated in the first open month, like any other entry. The payment keeps its own `date`, and
`accounting_date` shows the entry's.

`action_draft` returns a cancelled or rejected payment to draft, unless it has an entry. A confirmed payment cannot be
cancelled, reset or deleted, and its date, amount, partner, journal, method, accounts and recipient bank account
cannot change. The memo stays writable and becomes the entry's reference.

<a id="undoing-a-payment"></a>
## Undoing a payment

`action_undo` takes a confirmed payment back in one unit: it removes the matches of its receivable or payable item, so
the documents are due again, reverses its entry and the write-off entry that was registered with it
(`writeoff_move_id`), and leaves the payment Cancelled. A draft batch loses the payment.

- The reversal is dated on the company's business date, or on the payment date when that is later. If the day is locked,
  it goes to the first open month. A posting review that applies to the journal stops the undo.
- Matches with documents in a closed fiscal period cannot be removed, so such a payment is not undone until the lock
  date is moved.
- It is refused while a bank transaction carries out the payment (undo the reconciliation of the transaction first),
  while its outstanding item is matched with something else, and while its batch is sent (reset the batch first).
- The entry of a payment cannot be reversed by itself (`moves::reversal::refuse_owned_entries`). Versions before
  Accounting 1.51 allowed that. If somebody did it, the undo pairs the payment with that reversal and posts no second one.
- Write-off entries registered before Accounting 1.51 are not linked to their payment. Reverse them by hand.

<a id="the-entry"></a>
## The entry

Posting builds one entry per payment: a liquidity item on the outstanding account (the method line's, else the root
company's transfer account, else the payment is refused by name) and a counterpart item on the destination account (the
one given, else the company's receivable or payable account, chosen as for invoices). Both carry the commercial partner,
the payment date as due date and the label "method: memo". The entry's `origin_payment_id` links it to the payment and is
written by the service only.

<a id="status-and-flags"></a>
## Status and flags

`state`, `is_reconciled` and `is_matched` are written by `payment::refresh_payments`, which runs in the unit that posts,
matches or unmatches (`reconcile::apply::refresh_moves`, after the invoices' status). `is_matched` is also true when the
outstanding account is the journal's own account. Callers cannot write them, nor `name`, `move_id`,
`outstanding_account_id` and `is_sent`, given or as `default_<field>` context keys.

<a id="register-payment-dialog"></a>
## Register Payment dialog

`account.move.action_register_payment()` (the Register Payment button of a confirmed invoice, bill or credit note)
returns a dialog action on `account.payment.register` with `default_invoice_ids`. The transient model computes from
its documents the company, the commercial partner, the direction (from the sign of the netted amount due), the amount
due, the amount and the memo (the document numbers, sorted); the journal is the company's first bank journal, else
its first cash journal, and the method line the journal's first line of the direction. `partner_bank_id` is the active
recipient bank account of the documents when the only payment sends money. `journal_id` and `payment_method_line_id`
stay editable; `amount`, `communication` and `partner_bank_id` only while `single_payment` (the dialog makes one
payment). A row is its creator's only (the access row's `create_uid` predicate, as the base wizards have) and of
its documents' company.

The client opens the dialog as a new record: its first `onchange` sees the documents as in-memory records, so the
computes read their stored rows through the records' origin. The client then creates the dialog with one save that
carries the documents and what the user entered (amount, memo, journal, method line). The company and its currency
come from a read-only `#[compute(candidate, ...)]`: that only keeps such a create from being refused for an async
currency. The documents are linked after the INSERT, so the company and currency arrive with the recompute that
follows the link, and that recompute keeps what the row already holds: the entered amount and memo on the first
computation, the chosen journal, and the chosen method line while it is a line of that journal and direction. It cannot
tell a typed zero or an emptied bank account from no value, so `create` writes both again; Pay refuses the zero while something is due.

`action_create_payments()` asks the write right on the dialog row and locks it, reads the documents after the caller's
read check, refuses by name what cannot be paid together (not an invoice, bill or credit note; not confirmed; blocked;
nothing left to pay; documents in different currencies; an amount due on several receivable or payable accounts; several
companies; customer and vendor documents mixed; an amount of zero or less while something is due; an
amount due that changed since the dialog opened; a changed amount when several payments would be made; a journal of
neither the documents' company nor one of its parents; a payment method of the other direction), then creates the
payments in the documents' company, each with the chosen method line, through `account.payment.create` with the caller's
rights, posts them with `post_payments` and matches each payment's counterpart item with the documents' open items
through `reconcile_lines`. With `group_payment` (the default) there is one payment per commercial partner, account and,
when money is sent, recipient bank account of the documents. Documents without a bank account join the others when these
name only one account, else they get a payment of their own, and credit notes lower the highest payment. Without
`group_payment` there is one payment per document for its own amount due. When there is one payment it carries the
entered amount and bank account. When that is less than the amount due, **Mark as fully paid** posts the rest to the
chosen account, in the first miscellaneous journal of the documents' company or its nearest parent, and matches that
entry too. A group whose documents offset each other exactly gets no payment: its open items are matched with each
other, and a journal is not needed when every group does. The dialog row is deleted with the registration, so a second call finds it gone (`Missing`) and registers
nothing. The dialog closes with a notification naming the payments.

Documents in a foreign currency are paid in that currency. The payment and the write-off are converted at the rate that
is valid on the payment date, by the same rule as an invoice of that day. The matching posts the
[exchange difference](account-reconciliation.md#exchange-differences) with the document.

<a id="block-payment"></a>
## Block and release a payment

`account.move.action_block_payment()` sets `payment_state` to `blocked` on posted invoices, bills and credit notes that
are `not_paid` or `partial`; accounting users may call it. `action_release_payment()` is for
`account.group_account_manager` and computes the status again from what is due. Both leave the change in the history of
the document.

A blocked document is refused by Register Payment and offered neither in that dialog nor for a bank transaction, and it
cannot be reset to draft. The amount due stays current: a credit note or a manual match lowers it, and the document
stays blocked until nothing is due (`reconcile::refresh_moves`). A payment that is entered on its own and matched by hand
with the item of a blocked document is not refused.

<a id="rights"></a>
## Rights

Read-only accounting users read payments; accounting users create, post, cancel, reset and undo them (the posting and
reconciliation services ask `account.group_account_user`); records are isolated per company.

<a id="not-built-yet"></a>
## Not built yet

Duplicate detection, the receipt report, check printing, online providers, withholding lines and internal transfers come
with their slices. The Register Payment dialog does not yet split
installments, apply early-payment discounts or propose the partner's preferred method line.
