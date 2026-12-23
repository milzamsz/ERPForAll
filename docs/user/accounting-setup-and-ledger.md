---
schema: 1
id: user/accounting-setup-and-ledger
title: "Accounting Setup, Chart of Accounts, and Manual Journal Entries"
description: "Navigate the Accounting dashboard, configure your Chart of Accounts, journals, taxes, fiscal positions, payment terms, and fiscal periods, and post or reverse manual journal entries."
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

# Accounting Setup, Chart of Accounts, and Manual Journal Entries

The **Accounting** application is organized around a journal-based double-entry ledger. Before issuing invoices or closing periods, verify your Chart of Accounts, journals, taxes, payment terms, and fiscal periods so every operational document posts cleanly to the right accounts.

![The Accounting Dashboard groups daily work by journal—Customer Invoices, Vendor Bills, Bank, and Cash—with quick action buttons.](../assets/user-manual/accounting/dashboard.webp)

<a id="before-starting"></a>
## Prerequisites and Accounting Roles

Assign accounting roles under **Settings → Users & Companies → Users**:

* **Read-only (`Accounting Read-Only`)**: View posted journal entries, invoices, bills, and financial reports without modifying accounting data.
* **Billing / Invoicing User**: Draft and post customer invoices, vendor bills, and payments.
* **Accountant / Administrator**: Configure Chart of Accounts, journals, taxes, fiscal positions, fiscal periods, lock dates, controlling, budgets, fixed assets, and group consolidation.

<a id="chart-of-accounts"></a>
## Chart of Accounts and Account Tags

1. Open **Accounting → More → Configuration → Chart of Accounts**.
2. Review existing accounts by **Code**, **Account Name**, **Type** (Asset, Liability, Equity, Income, Expense, Off-Balance), and **Allow Reconciliation**.
3. Enable **Allow Reconciliation** on receivable, payable, and outstanding payment/receipt clearing accounts so payments and credit notes can be matched against open items.
4. Click **New** to add a custom account, assign its code, account type, currency (optional), and any **Account Tags** used for tax or cash-flow classification.

![The Chart of Accounts defines every statutory ledger account, type classification, and reconciliation capability.](../assets/user-manual/accounting/chart-of-accounts.webp)

<a id="journals-and-taxes"></a>
## Journals, Taxes, Fiscal Positions, and Payment Terms

Configure daily posting rules under **Accounting → More → Configuration**:

* **Journals**: Maintain separate journals for **Sales** (Customer Invoices), **Purchases** (Vendor Bills), **Bank**, **Cash**, and **Miscellaneous** (manual accruals, depreciation, closing entries). Each journal defines its default debit/credit accounts, sequence prefix, and optional dedicated credit-note sequence.
* **Taxes & Tax Groups**: Define sales and purchase taxes (percentage or fixed, price-included or price-excluded) together with tax repartition lines and tax accounts.
* **Fiscal Positions**: Map default domestic taxes and accounts to export, tax-exempt, or regional equivalents automatically based on the customer or vendor's fiscal position or country.
* **Payment Terms**: Configure due-date schedules such as *Immediate Payment*, *15 Days*, *30 Days*, *End of Following Month*, or split installments (for example, 30% upfront and 70% within 30 days).

<a id="review-tax-substitutions"></a>
### Review tax substitutions

On a fiscal position, open **Tax Mapping**. Choose a **Tax Source** and a **Tax Destination** from the same company and of the same use, either sales or purchases. Repeat the source on another row to apply a second tax. To remove a tax, leave its destination empty on a single row. Check **Tax Mapping Summary** before using the position. **Available Taxes** controls which taxes can be selected for the position.

Choose the customer or vendor before adding products. Purchase orders and invoices apply the partner's fiscal position when suggesting product taxes. Explicit tax choices, including a cleared selection, are preserved. If you change the partner later, review the taxes on existing lines.

<a id="fiscal-periods-and-locks"></a>
## Fiscal Periods and Lock Dates

1. Open **Accounting → More → Configuration → Fiscal Periods** to verify open accounting periods for the current fiscal year.
2. When month-end or year-end review finishes, close or lock completed periods (or set lock dates in **Accounting → More → Configuration → Settings**) to prevent backdated postings from altering audited financial statements.
3. Only authorized Accounting Administrators can adjust lock dates or reopen a closed period if a statutory adjustment is required.

<a id="customer-down-payments"></a>
## Customer Down Payments

A down payment is a liability until the delivery is invoiced. Before the first one, set the **Customer advance account** under **Settings → Users & Companies → Companies → Accounting**. It must be a current liability account. Until it is set, creating a down payment invoice is refused.

* The down payment invoice posts to the advance account at the rate of its own date.
* The next invoice of the order deducts it at that same value, and the revenue it covers takes that value too.
* To deduct only a part, change the **Quantity** of the deduction, not its price. The rest stays open for the next invoice.
* A credit note on that invoice gives the down payment back.
* If the customer paid before the invoice, choose the open payment under **Already Paid With** when you create the down payment. The down payment then takes the exchange rate of the payment, and posting matches the two. The payment must cover the whole down payment invoice.

Give each sales tax its own account. In a foreign currency, a down payment or deduction with a tax that has none is refused, because its rate difference would stay on the advance account.

Orders whose down payment was already posted as revenue finish that way. **Accounting → More → Accounting → Down Payments on Revenue** lists what they have not deducted yet, so you can reclassify it at the period end.

<a id="vendor-down-payments"></a>
## Vendor Down Payments

A down payment to a vendor is a prepayment until the final bill. Before the first one, set the **Vendor advance account** under **Settings → Users & Companies → Companies → Accounting**. It must be a prepayments account.

1. Open the confirmed purchase order and choose **Down Payment**.
2. Enter a percentage or an amount, both before tax. It cannot be above the part of the order that is not billed yet.
3. If you paid the vendor before this document, choose the open payment under **Already Paid With**. The down payment then takes the exchange rate of the payment, and posting matches the two. The payment must cover the whole document; make a second down payment for the rest.
4. Check the draft bill against the document of the vendor and post it. The amount is the quantity, at a price of 1.

The next bill of the order deducts the down payment at the value it was booked at. A bill that is smaller takes a part, and the next bill takes the rest.

* The order total, its budget commitment and its billing status do not change.
* A taxed down payment in a foreign currency needs a tax with an account of its own. A tax included in the price cannot be used.
* For stocked products the goods come in at the rate of the order. After the final bill, an accounting manager reviews the price difference on the inventory clearing. It brings the rate of the down payment to the stock, and to the cost of the units already sold. With standard cost, or when all units went back to the vendor, the difference goes to the purchase price variance account. Check **goods received not invoiced** at the period end: a difference that waits for this review does not stop the closing.
* An order with an open down payment cannot be cancelled or lowered below it. Credit the down payment bill first.

<a id="currency-revaluation"></a>
## Period-End Currency Revaluation

Open balances in a foreign currency are carried at the rate they were booked at. A currency revaluation restates them at the closing rate of a period end and reverses that entry on the next day.

Before the first run, open **Settings → Users & Companies → Companies → Accounting** and set the **Exchange difference journal**, the **Unrealised exchange gain** and **loss** accounts, and the **Revaluation** accounts for receivables, payables, and banks.

1. Under **Settings → Reference Data → Currencies**, enter the closing rates under the rate type **Closing**, dated on or before the period end.
2. Open **Accounting → More → Accounting → Currency Revaluations**, click **New**, and choose the period end.
3. Click **Compute Balances**. The list shows the foreign balance, booked value, closing rate, and difference of each balance. Nothing is posted yet.
4. Review each **Unmatched Payment**. It may be an advance, which is not revalued, so it is left out. Turn on **Revalue** only when it settles goods or services already delivered.
5. Click **Post**. The entry is dated on the period end and its reversal on the next day.

A run marked **Out of Date** no longer agrees with the books, for example after a back-dated payment. Click **Cancel Revaluation** and post a new run. Other accounts, such as a foreign loan, take part when you set a **Revaluation Account** on the account itself.

<a id="manual-journal-entries"></a>
## Posting and Reversing Manual Journal Entries

Use manual journal entries for payroll accruals, prepayments, adjustments, or inter-account reclassifications:

1. Open **Accounting → More → Accounting → Journal Entries** and click **New**.
2. Fill the header: **Accounting Date**, **Journal** (typically *Miscellaneous Operations*), **Company**, and a descriptive **Reference** (for example, monthly rent accrual or adjustment memo).
3. Under **Journal Items**, click **Add a line** for each debit and credit leg:
   * Choose the **Account**, optional **Partner**, **Label**, and **Debit** or **Credit** amount (plus **Analytic Distribution** if Controlling is active).
   * Confirm that total Debits equal total Credits so the entry is balanced.
4. Click **Save**, review the generated lines, and click **Post**. ERPForAll assigns the final sequence number (such as `GEN/2026/11/0003`) and locks the entry from direct editing.
5. **Reversing an Entry**: If a posted manual entry needs correction or an accrual must reverse in the next period, click **Reverse Entry**, enter the reversal date and reason, and confirm. ERPForAll posts a linked reversal entry (such as `GEN/2026/11/0004`) preserving a full audit trail.

![A posted manual journal entry shows balanced debit and credit items, sequence number, and the Reverse Entry action.](../assets/user-manual/accounting/posted-journal-entry.webp)

<a id="troubleshooting"></a>
## Troubleshooting Common Setup Issues

* **Entry Will Not Post (Unbalanced)**: Verify that the sum of Debit lines equals the sum of Credit lines to the exact currency precision before clicking **Post**.
* **Missing Required Header Fields**: Ensure **Journal**, **Date**, and **Company** are selected before posting a new manual entry.
* **Period Locked Error**: If ERPForAll refuses posting on an earlier date, either move the **Accounting Date** to the current open period or ask an Accounting Administrator to review **Fiscal Periods** and lock dates.
