# Sales down payments and vendor deposits

## Setup and upgrade

Upgrade Accounting, Sales, Purchase and any installed Purchase Payment Status and Purchase Bill Matching addons together.
The upgrade adds two optional company accounts, internal order and invoice associations,
and a ledger role for exchange differences. Neither account is inferred from a journal.

In company accounting settings choose **Customer deposits** from current liabilities and
**Vendor advances** from current assets or prepayments. For foreign orders also configure
the company exchange gain and loss accounts. An archived or incompatible account blocks use.

Existing orders without advances keep their normal invoice and bill actions. Posted documents
are never rewritten. Before upgrading, finish or cancel existing down-payment drafts. After
upgrading, recreate any remaining old drafts from their orders. Before upgrading, check
open down payments against their journal items with Accounting. Reverse any outstanding
revenue-booked advances under the old policy before replacing them under the new one.
The new policy requires a deposit account and cannot reclassify the original revenue.

## Register, pay and deduct

Use **Create Invoice** on a confirmed sales order or **Register Deposit** on an approved
purchase order. Choose a percentage of the order total or a fixed amount. Both include tax.
Amounts are rounded in the order currency. A second advance uses the same process.
An explicit confirmation is required if total advances exceed the order value. Reusing a
consumed request cannot generate another document.

Each tax combination receives a share of the gross advance proportional to its order value.
For a 100,000,000 order plus 11% tax, 30% creates a 33,300,000 document comprising a
30,000,000 base and 3,300,000 tax. The ordinary final document applies those amounts and
leaves 77,700,000 due. Price-included taxes retain their native price convention. At a
rounding boundary a tax combination may need a second item to represent an exact gross
amount. Unsupported fixed-per-unit taxes and negative tax groups stop the wizard.

Post and settle through the existing invoice or bill workflow. Standard approval and payment
controls apply. The order shows invoiced or billed advances, settled amounts, deductions and
the open advance in order currency. Drafts reserve amounts immediately. Paid uses posted
documents only. Cancellation releases a draft reservation. A linked credit note decreases
the advance available. The optional payment status addon counts posted bills and credits,
including a deposit only once even when it has several items.

Regular documents automatically allocate the open balance against the gross value of goods
still to bill, for each tax combination on its own: an advance covers only goods with its own
taxes, up to their value. **Change proportional deduction** accepts a gross override, including
zero, up to the smaller of those goods and the open advance. On a purchase order select
**Bill goods with deduction** in **Register Deposit** to override the default. Post the advance
before posting a document that consumes it. A fully covered goods bill may have zero due.
Cancel an edited advance and recreate it from its order. Cancelled advances release
their order limit and cannot be reset to draft. When tax rounding leaves a residual
on final settlement, adjust the partial deductions before posting.
Order advances do not carry product or receipt quantities. Direct purchase line associations
remain exclusive to goods, so receipt valuation and matching use only those lines.

For a foreign order the deduction uses the order currency. An advance is not a balance in
money, so it keeps the rate of its own date (IFRIC 22). The final document releases it at the
value it was booked at, and the goods or services it covers take the same value, by untaxed
amount. Example: an order of 100 with an advance of 30 at 16,000 and a final bill at 16,500
costs 30 x 16,000 + 70 x 16,500 = 1,635,000, without an exchange result. A credit note on the
final document gives the advance back at the value it released.

Each advance keeps its own rate. A deduction uses the advance with the oldest accounting date
first, then the next one, with one line per advance. Example: advances of 30 at 16,000 and 30 at
17,000. A deduction of 45 releases 480,000 + 255,000 = 735,000. When a contract ties an advance to
certain goods, open the deduction line of the draft and choose it under **Advance Used**. It must be
an advance of the same order with the same taxes. A partial credit note credits the same share of
every deduction with the same taxes: reduce their quantity, not only their price. A refund takes
the advance it credits.

An order with a deduction posted before this rule keeps its advances as one balance at their
average, also those that are added later.

The accounting date of the advance document gives the rate, so it should be the day of the
payment. **Accounting → More → Accounting → Advances Paid on Another Day** lists the foreign
advances with a bank or cash entry on another day. The amounts are not changed: an accountant decides whether the
document was due before it was paid.

A receipt keeps the rate of its order. The review of the price difference brings the value of
the bill to the stock, as for every other bill. A refunded advance covers nothing: its
difference goes to the configured exchange gain or loss account. A foreign advance needs taxes
with an account of their own.

The period-end revaluation leaves advances out on every account type.

## Advances that take effect when they are paid

By default an advance is booked when its invoice or bill is posted, paid or not. Where the tax on an
advance is due at its payment, and where the customer can still cancel, that is too early: the rate
and the month are those of the document, not of the payment.

In company accounting settings choose **Advances Take Effect: On payment**. It holds for new advances
in every currency. Each advance keeps the way it was made, also when the setting changes. The setting
lists the taxes that use the rate of the document: set a tax that follows the rate of the tax
authority to **Tax rate** first. It is refused while an approval rule covers the entries of payments,
because the payment of an advance is booked in one step with its document.

1. **Payment request.** The wizards of the order now make a payment request with its own number. It
   books nothing and prints as a payment request, not as an invoice. It counts for the order limit.
   For a customer, enter the day until which you ask for the payment.
2. **Prepare Payment** on the request makes the draft invoice or bill. Its date is the day of the
   payment, which gives the exchange rate and, by default, the tax date. Approvals and the comparison
   with the vendor's tax invoice work on this draft.
   A part of the amount can be paid: each payment has a document of its own at its own rate, and the
   request stays open for the rest. For money that is already booked, choose it under **Booked Money**
   instead of a new payment: an open payment or bank transaction of the partner on the receivable or
   payable account, or what an undo left there. Its day is the payment day.
3. **Confirm** on the draft posts it, books the payment and matches both, or nothing at all. Cancelling
   the draft gives the amount back to the request.

Example: 30 dollars asked for on 30 January at 16,000 and paid on 5 February at 16,500 are an advance
of 495,000 in February. Nothing is booked in January and there is no exchange result.

The requests, drafts and open advances of an order can never exceed the goods that are still to bill
with the same taxes. A document that would leave too little cannot be posted: cancel the rest of the request
or deduct more of the paid advance.

**Undo Payment** on the advance corrects a payment on the wrong order, or one that the bank returned.
It posts a credit note at the original values and opens the request again. The money stays open on the
account of the partner, and the entries of the bank do not change. It needs the whole advance, and
its tax month must be open. After a deduction, book returned money as a new open amount of the
partner. The match of such an advance cannot be removed in another way.

**A claim without condition.** Nobody owes a payment request, so a later payment day needs an answer
when a customer's due date has passed: could the customer still cancel on that day? If not, mark the
claim as **Due without condition**, give the reason and choose **Post the Claim**. The advance then
exists from the due date and the payment settles it. A contract that cannot be cancelled is not enough
by itself; an accountant decides. It is not available with taxes or for a vendor.

**Accounting → More → Accounting** has two lists: **Open Payment Requests**, and **Advances without Tax
Invoice** for paid vendor advances. Choose **Tax Invoice Arrived** on the bill to take it off the list.

When the books of the payment day are closed, the entries move to the first open month and keep the
amounts of that day. A hard lock refuses the payment, and a tax lock refuses an advance with taxes.

Do not go back to an older version of Accounting once a company has used payment requests.

## Cancellation and correction

Where normal cancellation controls permit it, choose **Cancel and refund** to draft a credit
note for the open posted balance or **Cancel and keep advance** to retain that balance.
Pending drafts are cancelled in the same transaction. Posted goods documents and downstream
fulfilment can still prevent cancellation. Use a credit note to correct a posted advance.

## Upgrade verification

On a copy of an existing installation, compare posted document balances before and after
upgrading. Check that an unconfigured company cannot issue an advance. Configure both
accounts and issue two deposits. Retry a consumed wizard and verify only the original
documents exist. Settle one document and check the order totals. Bill in two parts, changing
the first deduction, and verify the final open balance is zero. Repeat with a refunded order
and with a different invoice exchange rate. Check the receipt and inventory value separately.
