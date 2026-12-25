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
4. When you post an entry dated in a locked month, ERPForAll moves it to the first open month. The **Hard Lock Date** refuses it instead, until you choose a later date. Entries that ERPForAll dates itself (schedules, payroll, expenses, bank transactions and point of sale) still move to the first open month.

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

<a id="tax-exchange-rate"></a>
## Taxes With Their Own Exchange Rate

Some laws convert a tax at an official rate and not at the rate of the books. In Indonesia, VAT on an invoice in foreign currency takes the rate of the Minister of Finance on the day the tax invoice should have been made.

Set it up once:

1. Open **Accounting → More → Configuration → Taxes** and the tax. Set **Exchange Rate** to **Tax rate**. Leave the other taxes on **Rate of the document**.
2. If the law taxes a part of the price at a higher rate, such as 12% on 11/12 of it, keep the amount at 11% and enter 12 as **Rate on Tax Invoice (%)**. The document then shows the reduced tax base.
3. Check the **exchange gain** and **exchange loss** accounts of the company.

Enter the official rate each week under **Settings → Reference Data → Currencies**: open the currency, add a rate with **Rate Type** *Tax*, its first day, and the amount as **Company Currency per Unit** (16,300 for one dollar). A tax rate is valid for 7 days. Fill **Valid Until** only when the decree names another last day.

On an invoice or bill in foreign currency:

* **Tax Date** gives the rate. Leave it empty for the invoice date. Change it when the tax invoice had to be made on another day.
* The tab **Taxes in Company Currency** shows the rate, the converted price, the tax base and the tax.
* The receivable or payable and the revenue or cost keep the rate of the books. The difference is an item **Tax exchange difference** on the exchange gain or loss account.
* Without a valid rate, the draft says what is missing under **Tax Rate Missing**, and it cannot be posted. No other rate stands in for it.
* On a vendor bill, tick **Tax Invoice Received** when it is here and enter its tax under **Tax on Tax Invoice**. Posting stops when it differs. Correct the tax date, or click **Confirm Tax Difference**. The confirmation holds for that difference only.
* A credit note gives back the tax at the rate of its original document, and belongs to the tax return of its own tax date.
* A tax date in a period that is locked for tax is refused.
* Issued invoices from another system keep their own tax items. Leave the tax at the rate of the document while you import them.

**Accounting → More → Accounting → Taxes by Tax Date** lists these taxes per month, also for documents in company currency. Use it to prepare the tax return. The **Tax Report** follows the accounting date.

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
