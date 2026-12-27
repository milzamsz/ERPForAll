---
schema: 1
id: user/record-and-settle-invoices
title: "Customer Invoices, Vendor Bills, Payments, and Credit Notes"
description: "Create and post customer invoices and vendor bills, register partial and full payments, issue credit notes and refunds, and use batch payments and follow-up reports."
audience: "functional"
kind: "task"
module: "account"
version: "next"
lang: "en"
models: []
rpc: []
spec_ids: []
---
<!-- SPDX-License-Identifier: MIT OR Apache-2.0 -->

# Customer Invoices, Vendor Bills, Payments, and Credit Notes

Use the **Customers** and **Vendors** menus in **Accounting** to manage your entire Accounts Receivable (AR) and Accounts Payable (AP) lifecycle—from drafting and posting documents to partial settlements, full payments, credit notes, batch payments, and overdue follow-ups.

<a id="before-starting"></a>
## Before Starting

Verify the following before recording AR/AP documents:

* **Active Company & Journals**: Confirm the active company in the top-right header and ensure active Sales, Purchase, and Bank/Cash journals exist.
* **Partner Master Data**: Confirm that the customer or vendor has accurate billing address, tax ID, and default payment terms.
* **User Access**: Creating, posting, and paying invoices or bills requires Accounting user permissions.

<a id="customer-invoices"></a>
## Creating and Posting a Customer Invoice

1. Navigate to **Accounting → Customers → Invoices**. The top dashboard strip displays live icon cards for **Draft**, **Posted**, and **Unpaid** documents with an inline period selector—click any card to filter immediately. Click **+ New** to draft an invoice.
2. Select the **Customer**, confirm **Invoice Date**, **Payment Terms** (or explicit **Due Date**), **Journal**, and **Currency** (default journal, company, and date populate automatically). The customer can be a contact or an invoice address of a company. The invoice then goes to that contact, and its amounts belong to the company, together with the payments.
3. Under **Invoice Lines**, click **Add a line** to select the **Product** (or enter a description), **Quantity**, **Unit Price**, optional **Discount (%)**, and **Taxes** (for example, `VAT 11% (Sales)`). To invoice another unit, such as a carton, choose the unit first and then check the price: the unit brings the product's own price for it and replaces a price you typed.
4. Click **Save** and review **Untaxed Amount**, **Tax**, and **Total**.
5. Click **Confirm** (or **Post**). ERPForAll assigns the official invoice number (for example, `INV/2026/00025`), posts the receivable and revenue/tax journal items, and displays **Send by Email** (with **Preview PDF**), **Register Payment**, and **Credit Note**.

![A posted Customer Invoice shows the assigned number, tax breakdown, total due, and Register Payment and Credit Note actions.](../assets/user-manual/accounting/customer-invoice-posted.webp)

<a id="register-payments"></a>
## Registering Partial and Full Payments

You can settle an invoice or vendor bill in one payment or across multiple installments:

1. Open the posted invoice or vendor bill and click **Register Payment**.
2. Choose the **Journal** (such as *Main Bank* or *Petty Cash Box*), **Payment Method**, **Payment Date**, and **Amount**:
   * **Partial Payment**: Enter an amount lower than the open balance (for example, `$100.00` against `$333.00`). ERPForAll displays the **Payment Difference** (`$233.00`) and defaults to **Keep open** so the remaining balance stays collectible.
   * **Write-Off Difference**: If the difference is a bank fee, rounding, or agreed early-payment discount, choose **Mark as fully paid** and select the write-off account and label. With Controlling enabled, choose **Dimensions** to assign the difference to the relevant cost center or split it between centers.
3. Click **Pay**.
4. For a partial payment, the invoice displays its reduced **Amount Due** and links the payment in the **Payments** smart button. Repeat **Register Payment** for the remaining balance to reconcile the invoice to **PAID** with `$0.00` Amount Due.

**Documents in another currency** are settled in that currency. An invoice of USD 1,000 is **PAID** by a payment of USD 1,000, whatever the exchange rate of that day is. When the rate changed since the invoice, ERPForAll posts the difference in company currency to the **Exchange gain account** or the **Exchange loss account**, in the **Exchange difference journal**. An accounting manager sets all three once under **Settings → Accounting → Company accounting**. If you unmatch the payment, this entry is reversed.

![The Register Payment dialog calculates partial payment differences automatically and lets you keep the balance open or write it off.](../assets/user-manual/accounting/register-payment-partial.webp)

![Once settled in full, the invoice displays the PAID badge, zero Amount Due, and a Payments smart button linking every payment entry.](../assets/user-manual/accounting/customer-invoice-paid.webp)

<a id="block-payment"></a>
### Hold a Disputed Document Back from Payment

Click **Block Payment** on a posted invoice, bill or credit note that should not be paid yet, for example a bill for more units than were received. Its **Payment Status** becomes **Blocked**, and **Register Payment** refuses it. You can still issue a credit note: the **Amount Due** goes down and the rest stays blocked. An accounting manager clicks **Release Payment** when the document may be paid. To find these documents, use the filter **Blocked for Payment** in the list of invoices or bills.

The block does not stop a payment that you create under **Payments** without choosing the bill, nor one that already exists. Check the vendor's blocked bills before you match such a payment by hand.

<a id="open-credits"></a>
### Using an Open Credit or an Advance

A credit note or a payment that is not used yet can settle an invoice of the same customer. The same steps work for the bills of a vendor.

1. Open the posted invoice and click **Items to Reconcile**. The list shows the item of the invoice and the open items of this customer, with what is left of each under **Residual Amount**.
2. Select the item of the invoice and the credits to use, and choose **Actions → Reconcile**. The credits are used for as much as is due, the oldest first. A credit that is larger keeps its rest open.
3. To take a credit off again, open the same list, select the item of the credit and choose **Actions → Unreconcile**. All matches of that item go, and the invoice is due again.

You can also use credit notes while you pay. Click **Register Payment** on the invoice and add the credit notes under **Documents**: only the difference is paid. If nothing is left to pay, the amount is zero, and **Pay** settles the documents with each other without a payment.

<a id="undo-payment"></a>
### Undoing a Payment

If a payment was registered by mistake, with a wrong amount or on the wrong invoice, open it from the **Payments** button of the invoice and click **Undo Payment**. ERPForAll reverses the journal entry of the payment, and also the write-off if there was one. The invoice is due again and the payment ends as **Cancelled**. Then register the right payment.

The button tells you what to do first in these cases:

* **The payment is matched with a bank transaction**: open the transaction in **Bank Reconciliation** and click **Undo Reconciliation**.
* **The payment is part of a sent batch**: open the batch and click **Reset to Draft**.
* **The month of the invoice is closed**: ask an accounting manager to move the lock date.

**Reverse Entry** is not available on the journal entry of a payment, because the invoice would stay paid.

<a id="credit-notes"></a>
## Issuing Credit Notes and Refunds

Open the posted customer invoice or vendor bill and choose **Credit Note**. Enter the reason and reversal date, then choose the method that matches the correction.

- **Partial Refund** opens a draft with the remaining units and price. Keep the lines being returned, adjust their quantities, and confirm the credit. When the original deducted a down payment, lower the **Unit Price** of the **Advance applied** line in the same proportion, or delete that line to credit the goods in full. The last credit takes the exact rest of the original, including tax rounding.
- **Price Correction (No Returned Units)** leaves the billed units on the order unchanged. Enter the entire adjustment for each line in **Unit Price**. Keep **Quantity** and **Discount** at zero. A fixed tax per unit is incompatible with this method.
- **Full Refund** requests posting and reconciliation of the entire original. After a partial credit has posted, use **Partial Refund** for the balance.

Posting checks the remaining quantities and amounts again after approval, including other credits in the same batch. If another credit posted first, review the draft against the remaining balance. A draft or posted credit prevents resetting the original to draft. Cancel unused drafts before resetting the original.

On a posted customer credit note, choose **Send by Email**. Check the recipient and the credit note text, choose **Preview PDF**, then **Queue email**. This uses a separate message template from the invoice.

![A posted Credit Note reverses the targeted invoice lines and maintains a direct reference to the original invoice.](../assets/user-manual/accounting/credit-note-posted.webp)

<a id="vendor-bills"></a>
## Recording and Settling Vendor Bills

1. Navigate to **Accounting → Vendors → Bills** and click **New** (or create a draft bill directly from a confirmed Purchase Order—see [Purchasing and Receipts](buy-and-receive.md)).
2. Select the **Vendor**, enter the **Bill Date** and the **Vendor Invoice Number** printed on the vendor's document, and verify the **Journal** and **Accounting Date**.
3. Add expense or inventory lines under **Invoice Lines**, verify purchase taxes and total, click **Save**, and click **Confirm** to post (assigning a sequence such as `BILL/2026/11/0021`).
4. Click **Register Payment** when paying the vendor to post the outgoing payment and update the bill status to **PAID**. The payment goes to the **Recipient Bank** of the bill, which you can change in the dialog. Bills of one vendor that name different bank accounts get one payment per account.

![A posted Vendor Bill records the payable liability and exposes Register Payment and vendor refund actions.](../assets/user-manual/accounting/vendor-bill-posted.webp)

<a id="tax-at-the-tax-rate"></a>
## Taxes at the Tax Rate on Documents in Another Currency

Some tax authorities publish exchange rates of their own, often one a week. The tax is then due in company currency at that rate, while the rest of the document stays at the ordinary (spot) rate. ERPForAll books the tax at the tax rate and the difference as an exchange gain or loss, so the amount due does not change.

**Set it up once:**

1. Open **Accounting → More → Configuration → Taxes**, open the tax and set **Exchange Rate** to **Tax rate**. Every other tax keeps **Rate of the document**.
2. Check that the company has an **Exchange gain account** and an **Exchange loss account**.
3. If one of these accounts requires a cost center, add a rule for it under **Accounting → More → Configuration → Analytic Assignment Rules**. The exchange item cannot be edited on the document, so without a rule **Confirm** refuses.

**Enter each new rate:** an accountant does this. Open **Accounting → More → Configuration → Tax Exchange Rates** and click **New**. Choose the **Currency**, enter the published value in **Company Currency per Unit**, for example `16,300`, and enter the first day the rate is valid in **Valid From**. The rate is valid for seven days from its first day. If the authority extends it, enter it again with the new first day.

The rate belongs to the main company, and its branches use it too. Only administrators can enter a tax rate for all companies: they leave **Company** empty. A valid rate of the company itself is used before a rate for all companies. An Accounting manager enters the ordinary rates of the company under **Accounting → More → Configuration → Exchange Rates**. Ordinary rates for all companies stay with administrators, under **Settings → Reference Data → Currencies**.

An invoice of USD 1,000 with 11% tax, a spot rate of 16,500 and a tax rate of 16,300 is booked like this:

| Journal item | USD | Company currency |
| --- | ---: | ---: |
| Receivable, debit | 1,110.00 | 18,315,000 |
| Revenue, credit | 1,000.00 | 16,500,000 |
| Tax, credit (1,000 × 16,300 × 11%) | 110.00 | 1,793,000 |
| Exchange gain, credit | 0.00 | 22,000 |

A vendor bill mirrors these items. When the tax rate is above the spot rate, the difference is a loss. **Invoice Analysis** shows it as **Exchange Difference on Taxes** and includes it in the total.

After you save the draft, it shows the **Tax Date** and, below the lines, the rate with its first day, the tax base and the tax in company currency. The tax date chooses the tax rate and nothing else. Leave it empty to use the invoice date, or enter the day the tax became due. The exchange item follows the lines and the tax date, so you cannot edit it. To change such a draft to a journal entry, remove the tax first. If you reset a posted document to draft, an empty tax date is empty again and follows a new invoice date.

**When a rate is missing or expired**, the draft says under **Missing for the Tax** which currency and day need a rate and where an accountant adds it, and **Confirm** refuses with the same text. ERPForAll never uses the spot rate or an older tax rate instead. When the rate is there, confirm again. The same happens when the company has no exchange gain or loss account.

**Credit notes** of such a document use its rate, whatever the rate is today, and give back its tax in proportion. The credit note that completes the document gives back the exact rest. A credit note that you enter without an original uses its own tax date. An order advance and the final document each use the rate of their own tax date.

The tax in company currency is calculated and rounded for each line. Ask your tax adviser to confirm that this rounding is accepted. ERPForAll does not download the rates, print the tax rate on the invoice, compare the tax with a tax invoice you received, apply a reduced statutory tax base or check the tax date against the lock dates.

<a id="batch-followups-recurring"></a>
## Batch Payments, Follow-Ups, and Recurring Entries

* **Batch Payments** (**Customers → Batch Payments** / **Vendors → Batch Payments**): Group multiple individual payments from the same journal into one deposit slip or bank payment batch so a single bank statement line can reconcile multiple invoices or bills. Open each payment and choose the draft batch in **Batch Payment**. A payment made with **Register Payment** is **Reconciled** with its invoice at once and can still join a batch until it is matched with the bank. **Cancel** on a draft payment also takes it out of its draft batch. **Validate** the batch, then select it in **Match Payment Batch** on the bank transaction.
* In **Customers → Refresh Follow-ups**, select the company to update **Follow-up Reports** and add customers with a net overdue balance. **As of** shows the local business date of the refresh. Open payments and credits reduce the overdue balance first. The statement includes all the customer's contacts. **Overdue Documents** lists the underlying overdue items before credits.
* Choose **Refresh now and daily** to refresh once a day under your accounting access. Only one daily refresh can run per company. The default one-time refresh leaves it unchanged. To stop your schedule, choose **Refresh now and stop my daily refresh**. Refreshing sends no messages.
* Contact the customer, then choose **Log Reminder**. This records your reminder without sending email or SMS. **Refresh Overdue** updates one statement and preserves the log. The customer stays off the action list until **Next Reminder** (seven days by default) or an earlier move to a higher level under **Configuration → Follow-up Levels**.
* **Recurring & Deferred Entries** (**Accounting → More → Accounting → Recurring & Deferred**): Automate periodic revenue recognition, prepaid expense amortization, or recurring monthly journal schedules.

<a id="troubleshooting"></a>
## Troubleshooting AR/AP Posting

* **Missing Bill Date**: Vendor bills require an explicit **Bill Date** before posting (especially when generated from a Purchase Order). Fill **Bill Date** on the form header before clicking **Confirm**.
* **Vendor Invoice Number Already Booked**: **Confirm** refuses a bill whose **Vendor Invoice Number** is on another posted bill of the same vendor, and names that bill. Correct the number, or cancel the draft if the invoice was entered twice. To replace the posted bill, give it a **Full Refund** first. If one invoice covers several compatible orders, keep the original number and [add their lines to one draft vendor bill](buy-and-receive.md#vendor-billing). A bill without a number is not checked.
* **Bill From a Locked Month**: If the **Hard Lock Date** refuses a late bill, keep its **Bill Date**, move the **Accounting Date** to an open month and click **Confirm** again.
* **Reopening or Fixing a Posted Document**: Posted invoices and bills are immutable for audit integrity. Use **Credit Note** / **Refund** to reverse mistakes rather than deleting posted documents.
* **Invoice Still Open After Payment**: Open the invoice, click **Items to Reconcile**, select the item of the invoice and the item of the payment, and choose **Actions → Reconcile**. If the payment is not in the list, it was posted for another customer or on another account.
