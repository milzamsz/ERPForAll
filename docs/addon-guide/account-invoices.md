---
schema: 1
id: developer/addon-guide/account-invoices
title: "Invoices and bills: the invoice line sync and the tax computation"
description: "How the account addon turns the product lines of a draft customer invoice, vendor bill or credit note into tax lines, a receivable or payable line and header totals, the pure tax computation module, and the checks the posting service calls."
audience: developer
kind: reference
module: account
version: next
lang: en
models: ["account.move", "account.move.line", "account.tax"]
rpc: []
spec_ids: ["SPEC-ACCINV-002", "SPEC-ACCINV-045", "SPEC-ACCINV-055", "SPEC-ACCINV-059", "SPEC-ACCINV-083", "SPEC-ACCINV-154", "SPEC-ACCTAX-034", "SPEC-ACCTAX-041", "SPEC-ACCTAX-052"]
---
<!-- SPDX-License-Identifier: MIT OR Apache-2.0 -->
# Invoices and bills: the invoice line sync and the tax computation

An invoice is an `account.move` whose `move_type` is `out_invoice` (customer invoice), `out_refund` (customer credit
note), `in_invoice` (vendor bill) or `in_refund` (vendor credit note). Code: `erp_addon_account::invoice` and
`erp_addon_account::tax::compute`.

<a id="fields"></a>
## Fields

| Model | Field | Meaning |
|---|---|---|
| `account.move` | `invoice_date` | invoice or bill date |
| `account.move` | `invoice_date_due` | due date: the last instalment of the payment terms, else the date set by hand, else the invoice date (see [Payment terms](account-payment-terms.md)) |
| `account.move` | `invoice_line_ids` | the `line_ids` whose `display_type` is product, section, subsection or note (a one2many with a domain on the same inverse) |
| `account.move` | `amount_untaxed`, `amount_tax`, `amount_total` | totals in the document currency, positive on an ordinary invoice |
| `account.move` | `amount_residual`, `payment_state` | the total and `not_paid` until payments are available |
| `account.move.line` | `product_id`, `product_uom_id`, `quantity`, `price_unit`, `discount`, `tax_ids` | what the user edits on a product line |
| `account.move.line` | `tax_repartition_line_id`, `tax_line_id` | on a tax line: the repartition line it was made from, and its tax |
| `account.move.line` | `stock_tax_base_line_id` | source product line of a vendor tax included in inventory cost, set by the synchronizer |
| `account.move.line` | `price_subtotal`, `price_total` | the line amount without and with taxes |

`display_type` gained `tax` and `payment_term` (the receivable or payable line).

The totals, the amount due and the payment status (`moves::SYNC_OWNED_FIELDS`) are written by the line sync only. A
caller value for one of them is refused with a `UserError` that names the field, on create and on write, on a draft
as well as on a posted document, and so is the context key `default_<field>` for one of them: change the lines, the
totals follow. A write on the item model itself (`account.move.line`) does not run the sync; posting runs it once
more for every draft invoice before its checks, so a posted invoice always carries the figures of its lines.

<a id="the-invoice-line-sync"></a>
## The invoice line sync

`invoice::sync_lines(tx, env, move_ids)` runs after every create of an entry and after every write of a draft invoice
that changes its lines, partner, currency, type, journal, company or dates. For each draft invoice it:

1. computes the taxes of each product line (`tax::compute::compute`) and writes the line's `amount_currency`
   (subtotal times `invoice::direction_sign`: credit on a customer invoice, debit on a vendor bill, reversed on credit
   notes), `price_subtotal` and `price_total`;
2. splits each tax amount over the tax's `tax` repartition lines of the document kind (invoice or refund) and keeps one
   tax line per repartition line and account (the repartition line's account, else the product line's account; on a
   credit note made from a document, the account that this document used for the tax); a zero amount makes no line;
3. keeps the receivable (customer documents) or payable (vendor documents) lines that balance the entry in both
   currencies: one line, due at the due date, or one per instalment of the payment terms
   ([Payment terms](account-payment-terms.md)). Its account is chosen as described under
   [The receivable or payable account](#the-receivable-or-payable-account);
4. writes the header totals, the amount due and the payment state when one of them changed.

On vendor bills and credits, the sync keeps tax items of an opted-in `capitalize_stock_tax` tax separate
by source product line, even when goods and a service share an expense account. Inventory Accounting moves
only the items of a cleared stock line to its receipt clearing account. The signed balances of these items
enter the same clearing record as the product. Other lines keep their ordinary posting accounts.

The header keeps the contact that the document is addressed to. Every item carries the commercial partner of that
contact, as the items of a payment do, so the ledger shows one balance for a customer or vendor.

A new product line without an account takes the one of its product, of the nearest product category that has one, of
the company's defaults or of the journal, in this order; without any the save is refused. The fiscal position of the
customer or vendor then replaces it as its account mapping says; an account that is given stays. Another product on a
draft line brings its own account and taxes, on the form and on save, unless the write gives them. On the form another unit brings the product's price for that unit, except on a document that comes from an order. When creating a draft without a journal, the addon searches sale or purchase journals for the company and its parents in journal order. If the draft supplies a foreign `currency_id` (directly or through `default_currency_id`), a journal in that currency takes priority. Without a match it takes the first eligible journal and keeps the requested document currency.
A currency change moves every product, tax and receivable or payable line to the new currency: the amount in
currency is written with it, so the balance is converted at the new currency's rate on the accounting date (a
currency without a rate is refused naming it).

The balances of a draft invoice in another currency than its company's are converted at the entry's accounting date.
When that date changes on the draft, the write runs `invoice::sync_lines_redated(tx, env, move_ids)`, which converts
the product, tax and receivable or payable balances again at the new date; the amounts in currency do not change.
The re-dating at posting (an accounting date moved by a lock date) keeps the balances as they are.

What the sync costs: reads are one query per field for all the invoices together; new lines are created in one call
and stale lines deleted in one call; each changed line is written with its own write (a bulk-write API is a
follow-up) and the header once per invoice whose totals changed. Lines and headers that already match are not
written. A cell of an unexpected kind or a short column in one of these reads is refused naming the field; it is
never read as an empty value.

<a id="the-receivable-or-payable-account"></a>
## The receivable or payable account

The receivable line of a customer document takes an account of type `asset_receivable`, the payable line of a vendor
document one of type `liability_payable`:

1. a line that already has an account of the right type keeps it;
2. otherwise the candidates are the accounts of that type shared with the invoice's company or one of its parent
   companies (a branch uses the accounts of its parent);
3. no candidate: the save is refused naming what to create;
4. one candidate: it is used;
5. several candidates: the one whose code is entered in the company's Accounting settings, block "Invoices", is
   used. The settings are `account.invoice_receivable_account_code` ("Invoices: receivable account of customer
   invoices (account code)") and `account.invoice_payable_account_code` ("Invoices: payable account of vendor bills
   (account code)"), one value per company, empty by default, written by accounting managers. With an empty setting
   or a code that none of the candidates has, the save is refused listing the candidate codes and naming the
   setting. An account is never picked by its position among several.

<a id="the-tax-computation"></a>
## The tax computation

`tax::compute::compute(&BaseLine)` is pure (no database). It takes the unit price, quantity, discount, the line's
`TaxDef`s and the document currency increment, and returns the subtotal, the total and one `TaxAmount` (base and amount)
per evaluated tax. Supported: percent, fixed and division taxes, groups of taxes (their children are evaluated at the
group's place), price-included taxes, taxes that affect the base of later ones, ordering by sequence then id, and
rounding per line (half away from zero, ADR 0046). Python code taxes and reverse charge are refused with a message that they are not available yet. Groups are supported by the module but the database has no child taxes yet, so a group tax on a line
is refused with a message saying so. Rounding on the document total is not available; the company form shows its tax rounding read-only.

<a id="posting-checks"></a>
## Posting checks

The posting service calls `invoice::post::check_postable(tx, env, move_ids)` and
`invoice::post::before_post(tx, env, move_ids)`; both do nothing for plain journal entries.

- `check_postable` refuses, in one error listing every problem: an invoice without customer or vendor, without a
  product line, with a negative total, or a vendor document without its bill date. It also refuses a bill whose
  vendor's invoice number (`ref`) is on another posted bill or purchase receipt of the same company and commercial
  partner, compared without case and blanks. A cancelled bill or one that is credited in full does not count. The same
  check runs when `ref` is written on a posted bill.
- `before_post` gives customer documents without an invoice date today's date (in the user's timezone); vendor
  documents keep the date printed by the vendor.

<a id="not-yet"></a>
## Not yet

Receipts, early payment discount and cash rounding of payment terms, cash rounding, payments, the overdue search filter (the
client cannot compare with today's date in a domain yet).
