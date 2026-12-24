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
2. Select the **Customer**, confirm **Invoice Date**, **Payment Terms** (or explicit **Due Date**), **Journal**, and **Currency** (default journal, company, and date populate automatically).
3. Under **Invoice Lines**, click **Add a line** to select the **Product** (or enter a description), **Quantity**, **Unit Price**, optional **Discount (%)**, and **Taxes** (for example, `VAT 11% (Sales)`).
4. Click **Save** and review **Untaxed Amount**, **Tax**, and **Total**.
5. Click **Confirm** (or **Post**). ERPForAll assigns the official invoice number (for example, `INV/2026/00025`), posts the receivable and revenue/tax journal items, and displays **Send by Email** (with **Preview PDF**), **Register Payment**, and **Credit Note**.

![A posted Customer Invoice shows the assigned number, tax breakdown, total due, and Register Payment and Credit Note actions.](../assets/user-manual/accounting/customer-invoice-posted.webp)

<a id="register-payments"></a>
## Registering Partial and Full Payments

You can settle an invoice or vendor bill in one payment or across multiple installments:

1. Open the posted invoice or vendor bill and click **Register Payment**.
2. Choose the **Journal** (such as *Main Bank* or *Petty Cash Box*), **Payment Method**, **Payment Date**, and **Amount**:
   * **Partial Payment**: Enter an amount lower than the open balance (for example, `$100.00` against `$333.00`). ERPForAll displays the **Payment Difference** (`$233.00`) and defaults to **Keep open** so the remaining balance stays collectible.
   * **Write-Off Difference**: If the difference is a bank fee, rounding, or agreed early-payment discount, choose **Mark as fully paid** and select the write-off account and label.
3. Click **Create Payment**.
4. For a partial payment, the invoice displays its reduced **Amount Due** and links the payment in the **Payments** smart button. Repeat **Register Payment** for the remaining balance to reconcile the invoice to **PAID** with `$0.00` Amount Due.

![The Register Payment dialog calculates partial payment differences automatically and lets you keep the balance open or write it off.](../assets/user-manual/accounting/register-payment-partial.webp)

![Once settled in full, the invoice displays the PAID badge, zero Amount Due, and a Payments smart button linking every payment entry.](../assets/user-manual/accounting/customer-invoice-paid.webp)

<a id="credit-notes"></a>
## Issuing Credit Notes and Refunds

Open the posted customer invoice or vendor bill and choose **Credit Note**. Enter the reason and reversal date, then choose the method that matches the correction.

- **Partial Refund** opens a draft with the remaining units and price. Keep the lines being returned, adjust their quantities, and confirm the credit.
- **Price Correction (No Returned Units)** leaves the billed units on the order unchanged. Enter the entire adjustment for each line in **Unit Price**. Keep **Quantity** and **Discount** at zero. A fixed tax per unit is incompatible with this method.
- **Full Refund** requests posting and reconciliation of the entire original. After a partial credit has posted, use **Partial Refund** for the balance.

Posting checks the remaining quantities and amounts again after approval, including other credits in the same batch. If another credit posted first, review the draft against the remaining balance. A draft or posted credit prevents resetting the original to draft. Cancel unused drafts before resetting the original.

![A posted Credit Note reverses the targeted invoice lines and maintains a direct reference to the original invoice.](../assets/user-manual/accounting/credit-note-posted.webp)

<a id="vendor-bills"></a>
## Recording and Settling Vendor Bills

1. Navigate to **Accounting → Vendors → Bills** and click **New** (or create a draft bill directly from a confirmed Purchase Order—see [Purchasing and Receipts](buy-and-receive.md)).
2. Select the **Vendor**, enter the **Bill Date** and vendor invoice **Reference**, and verify the **Journal** and **Accounting Date**.
3. Add expense or inventory lines under **Invoice Lines**, verify purchase taxes and total, click **Save**, and click **Confirm** to post (assigning a sequence such as `BILL/2026/11/0021`).
4. Click **Register Payment** when paying the vendor to post the outgoing payment and update the bill status to **PAID**.

![A posted Vendor Bill records the payable liability and exposes Register Payment and vendor refund actions.](../assets/user-manual/accounting/vendor-bill-posted.webp)

<a id="batch-followups-recurring"></a>
## Batch Payments, Follow-Ups, and Recurring Entries

* **Batch Payments** (**Customers → Batch Payments** / **Vendors → Batch Payments**): Group multiple individual payments from the same journal into one deposit slip or bank payment batch so a single bank statement line can reconcile multiple invoices or bills.
* **Follow-up Reports** (**Customers → Follow-up Reports**): Review overdue customer receivables grouped by configured **Follow-up Levels** (**Configuration → Follow-up Levels**) so finance teams can track reminders and overdue balances systematically.
* **Recurring & Deferred Entries** (**Accounting → More → Accounting → Recurring & Deferred**): Automate periodic revenue recognition, prepaid expense amortization, or recurring monthly journal schedules.

<a id="troubleshooting"></a>
## Troubleshooting AR/AP Posting

* **Missing Bill Date**: Vendor bills require an explicit **Bill Date** before posting (especially when generated from a Purchase Order). Fill **Bill Date** on the form header before clicking **Confirm**.
* **Bill From a Locked Month**: If the **Hard Lock Date** refuses a late bill, keep its **Bill Date**, move the **Accounting Date** to an open month and click **Confirm** again.
* **Reopening or Fixing a Posted Document**: Posted invoices and bills are immutable for audit integrity. Use **Credit Note** / **Refund** to reverse mistakes rather than deleting posted documents.
* **Invoice Still Open After Payment**: Confirm that the payment was posted to a reconcilable receivable/payable partner account and open the **Payments** smart button to verify reconciliation.
