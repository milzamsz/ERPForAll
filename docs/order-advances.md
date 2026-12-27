# Sales down payments and vendor deposits

## Setup and upgrade

Upgrade Accounting, Sales, Purchase and any installed Purchase Payment Status and Purchase Bill Matching addons together.
The upgrade adds two optional company accounts, internal order and invoice associations,
and a ledger role for exchange differences. Neither account is inferred from a journal.

In company accounting settings choose **Customer deposits** from current liabilities and
**Vendor advances** from current assets or prepayments. An archived or incompatible account
blocks use. For orders in a foreign currency also configure the company exchange gain and
loss accounts, which a returned advance uses, and give every tax its own account on its
invoice and refund lines. A new foreign advance with a tax that is booked on the advance
account itself is refused, because that account could then not be cleared at the booked value.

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
amount. A discount with other taxes than the goods lowers the share of every tax combination
alike. Unsupported fixed-per-unit taxes stop the wizard.

Post and settle through the existing invoice or bill workflow. Standard approval and payment
controls apply. The order shows invoiced or billed advances, settled amounts, deductions and
the open advance in order currency. Drafts reserve amounts immediately. Paid uses posted
documents only. Cancellation releases a draft reservation. A linked credit note decreases
the advance available. The optional payment status addon counts posted bills and credits,
including a deposit only once even when it has several items.

Regular documents deduct the open advance automatically. Each tax combination is deducted on
its own: the open advance with those taxes, in proportion to the gross goods with the same
taxes on this document and still to bill on the order, never more than those goods. Goods
count under the taxes of their order line. For an order of 30.00 with 10% tax and 30.00
without tax, paid 63.00 in advance, an invoice for only the goods without tax deducts 30.00
and shows no tax. The 33.00 with tax waits for the taxed goods.

When all goods with the taxes of an advance are billed and part of that advance is still
open, the next document first deducts what its own goods can take. It stops only if an amount
is still due after that, and names the open amount. Credit that advance, or enter the amount
to deduct. **Change proportional deduction** accepts a gross override, including zero. It uses
the advance with the same taxes as the goods first, then advances that have no goods left to
bill, up to the document total. An advance whose goods are still to be billed is not
available. The error names the largest possible amount. On a purchase order select
**Bill goods with deduction** in **Register Deposit** to override the default. Post the advance
before posting a document that consumes it. If the advance was deleted, cancelled or credited,
cancel that document and create it again. A fully covered goods document may have zero due; it
is paid when it is posted. Cancel an edited advance and recreate it from its order. Cancelled
advances release their order limit and cannot be reset to draft.

The tax is rounded on each document. The deduction that uses the rest of an advance takes
exactly its open gross and untaxed amounts, so the advance account ends at zero. To reach both
amounts it can have a few small extra **Advance applied** lines, such as 0.05.
Order advances do not carry product or receipt quantities. Direct purchase line associations
remain exclusive to goods, so receipt valuation and matching use only those lines.

## Orders in a foreign currency

Goods and services paid in advance keep the exchange rate of the advance (IFRIC 22, ISAK 122).
The accounting date of the advance document gives that rate. On posting, the deduction clears
the advance at its booked value, and the goods it pays for take the same value. Only the part
that is still due uses the rate of the new document. For an order of USD 100 with an advance
of USD 30 at 16,000 and a bill at 16,500:

| Journal item | USD | Company currency |
|---|---:|---:|
| Expense | 100 | 1,635,000 |
| Vendor advances | -30 | -480,000 |
| Payable | -70 | -1,155,000 |

There is no exchange gain or loss and no extra journal item. Foreign amounts, taxes and the
amount due do not change. A deferral schedule, an asset, a cost centre and a budget use the
value of the journal item.

A draft shows all goods at the rate of the document. Posting books the part that the advance
pays at the value of the advance. A reviewer of a draft therefore sees another value for that
part than the posted journal item has.

For stocked goods the receipt keeps the rate of the order. The part that the advance pays
differs from the value at the receipt. Settle it like any other difference between receipt and
bill: open **Inventory Bill Clearing** and choose **Review price difference** (see the
[inventory journal plan](rencana-jurnal-persediaan.md), in Indonesian).

- **Several advances:** each one keeps its own rate, and for goods with the same taxes the
  oldest is used first. Posted advances come first, by accounting date, then drafts by their
  date. This order also applies in the company currency. A document has one deduction per
  advance it uses. Advances of 30 at 16,000 and 30 at 17,000 give 480,000 for the first 30 and
  510,000 for the next.
- **Partial deductions** take a proportional share of the booked value. The last one takes the
  exact rest, so the advance account ends at zero.
- **Goods with the same taxes** as the advance take its value. If a document has too few of
  them, all its goods of that order share it. What the goods cannot take goes to the
  receivable or payable. Goods of another order keep their own rate.
- **A credit note for a bill or invoice** returns the deduction to the advance at the value it
  had there, and its goods take the same difference.
- **An advance that is given back**, by its own credit note or by **Cancel and refund**, has a
  real exchange result: the difference between its booked value and its value on the credit
  note goes to the exchange gain or loss account.
- **Documents posted before this rule** are not changed. Their exchange differences stay
  where they are, and a credit note for such a document follows the old rule.
- **Older orders with several advances** use the average rate of their advances until they are
  finished. This applies to a sales or purchase order that already has a deduction with an
  exchange difference. It also applies to a purchase order where the upgrade cannot tell which
  advance a deduction used.

You cannot choose another advance by hand, and a payment on another date than the advance
document does not change the rate.

## Cancellation and correction

Where normal cancellation controls permit it, choose **Cancel and refund** to draft a credit
note for the open posted balance or **Cancel and keep advance** to retain that balance.
Pending drafts are cancelled in the same transaction. Posted goods documents and downstream
fulfilment can still prevent cancellation. Use a credit note to correct a posted advance.

**Give back a part of an advance:** open the advance document, choose **Credit Note** and
**Partial Refund**, and lower **Unit Price** to the untaxed amount to give back. Repeat it for
the rest; each new draft proposes what is still open after the posted refunds and deductions, and
the last one takes the exact rest. **Full Refund** needs an advance of which nothing is used.

**Credit a document that deducted an advance:** the credit note also returns the deduction to
the advance.

- A credit note from a validated return transfer takes the part of the deduction that belongs to
  the returned goods. The last one takes the rest of the deduction, up to the value of its goods.
- **Partial Refund** proposes all remaining goods and the whole remaining deduction. When you
  lower the quantity of the goods, lower the unit price of the **Advance applied** line in the
  same proportion: for 1 of 10 units, a tenth of it. A credit note cannot have a negative total.
- Delete the **Advance applied** line to credit the goods in full to the partner. The advance
  then stays used.
- **Price Correction** changes only the goods. The advance stays fully used.

## Upgrade verification

On a copy of an existing installation, compare posted document balances before and after
upgrading. Check that an unconfigured company cannot issue an advance. Configure both
accounts and issue two deposits. Retry a consumed wizard and verify only the original
documents exist. Settle one document and check the order totals. Bill in two parts, changing
the first deduction, and verify the final open balance is zero. Repeat with a refunded order.
For a foreign order, bill at another exchange rate and check that the goods and the advance
account carry the booked value of the advance and that the bill has no exchange difference.
Check the receipt and inventory value separately.
