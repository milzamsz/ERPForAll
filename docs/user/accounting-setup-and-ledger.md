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
* **Accountant / Administrator**: Configure Chart of Accounts, journals, taxes, fiscal positions, controlling, budgets, fixed assets, and group consolidation.

<a id="activate-the-chart"></a>
## Start the Books of a New Company

A user with the **Settings Administration** role who is also an Accounting administrator does this once for each company:

1. Open **Accounting → More → Configuration → Settings → Configure company accounting**. Check that the form shows the right company and set its **Fiscal country**.
2. Choose the **Chart of Accounts Package** and click **Activate Chart of Accounts**. ERPForAll creates the accounts, one journal each for sales, purchases, bank, cash and miscellaneous entries, and a first tax group. It also sets the default income and expense accounts, the exchange difference journal and the other default accounts that are still empty.
3. Create the taxes the company charges, such as PPN, under **Taxes**. Activation creates no taxes. Then choose the default sales and purchase tax on the same form.
4. If the fiscal year does not end on 31 December, set its last day and month under **Accounting → More → Configuration → Settings**. Then post the first invoice. ERPForAll creates the fiscal period of each entry when it is posted.

You can click the button again at any time: it only adds what is missing. To change the package, choose the other one and click the button again. The accounts take the codes and names of the new package, and journals, settings and drafts follow. This works until the first entry is posted. Accounts that you renamed, or that have another type than in the package, keep their code and name. If you chose the receivable or payable account of invoices by its code in the accounting settings, enter the new code there. A company that imported its own accounts keeps its receivable and payable account. Activation leaves archived accounts, and accounts of another type, as they are and does not use them as defaults. A branch uses the chart and the journals of its parent company.

If an invoice is refused because the company has several receivable or payable accounts, archive the ones you do not use in the Chart of Accounts.

<a id="chart-of-accounts"></a>
## Chart of Accounts and Account Tags

1. Open **Accounting → More → Configuration → Chart of Accounts**.
2. Review existing accounts by **Code**, **Account Name**, **Type** (Asset, Liability, Equity, Income, Expense, Off-Balance), and **Allow Reconciliation**.
3. Enable **Allow Reconciliation** on receivable, payable, and outstanding payment/receipt clearing accounts so payments and credit notes can be matched against open items.
4. Click **New** to add a custom account, assign its code, account type, currency (optional), and any **Account Tags** used for tax or cash-flow classification.

New charts include **Retained Earnings** (302000) or **Laba Ditahan** (321000). Existing companies can keep their own account or create a separate equity account for retained earnings. To add missing template accounts after an upgrade, activate the same template again at the company that owns the chart. Branches share these accounts. For consolidation, map share capital and retained earnings separately.

![The Chart of Accounts defines every statutory ledger account, type classification, and reconciliation capability.](../assets/user-manual/accounting/chart-of-accounts.webp)

<a id="journals-and-taxes"></a>
## Journals, Taxes, Fiscal Positions, and Payment Terms

Configure daily posting rules under **Accounting → More → Configuration**:

* **Journals**: Maintain separate journals for **Sales** (Customer Invoices), **Purchases** (Vendor Bills), **Bank**, **Cash**, and **Miscellaneous** (manual accruals, depreciation, closing entries). Each journal defines its default debit/credit accounts, sequence prefix, and optional dedicated credit-note sequence.
* **Taxes & Tax Groups**: Define sales and purchase taxes (percentage or fixed, price-included or price-excluded) together with tax repartition lines and tax accounts. When a rate changes, open the tax, choose **Duplicate**, give the copy its new name and **Amount**, and clear **Active** on the old tax. Orders, drafts and invoices that already have the old tax keep it, and their credit notes repeat it. ERPForAll refuses a new rate on a tax that posted entries use.
* **Fiscal Positions**: Map default domestic taxes and accounts to export, tax-exempt, or regional equivalents automatically based on the customer or vendor's fiscal position or country.
* **Payment Terms**: Configure due-date schedules such as *Immediate Payment*, *15 Days*, *30 Days*, *End of Following Month*, or split installments (for example, 30% upfront and 70% within 30 days).

<a id="review-tax-substitutions"></a>
### Review tax substitutions

On a fiscal position, open **Tax Mapping**. Choose a **Tax Source** and a **Tax Destination** from the same company and of the same use, either sales or purchases. Repeat the source on another row to apply a second tax. To remove a tax, leave its destination empty on a single row. Check **Tax Mapping Summary** before using the position. **Available Taxes** controls which taxes can be selected for the position.

Choose the customer or vendor before adding products. Purchase orders and invoices apply the partner's fiscal position when suggesting product taxes. Explicit tax choices, including a cleared selection, are preserved. If you change the partner later, review the taxes on existing lines.

<a id="fiscal-periods-and-locks"></a>
## Fiscal Periods and Lock Dates

1. Open **Accounting → More → Configuration → Fiscal Periods** to verify open accounting periods for the current fiscal year.
2. When month-end or year-end review finishes, open **Accounting → More → Configuration → Settings → Configure company accounting** and set the **Global Lock Date** to the last day of the finished month. ERPForAll closes the periods up to that date, so backdated postings cannot alter audited financial statements. The **Sales**, **Purchase** and **Tax Lock Date** lock only their own entries. After you save, two buttons at the top of the form count what is still open on or before that date in the company and its branches: **Drafts in Closed Months** and **Bank Lines in Closed Months**. Open them and finish the work first if it belongs in the finished month: set an earlier **Global Lock Date**, post or reconcile, then lock the month again.
3. Only a user with the **Settings Administration** role can change lock dates. Choose an earlier **Global Lock Date** to reopen the periods after it. The form shows the **Hard Lock Date** but does not change it, because that date is permanent. Accounts with posted items in closed periods keep their account type. To reclassify a balance, use a new account and post an entry in an open period.
4. When you post an entry dated in a locked month, ERPForAll moves it to the first open month. The **Hard Lock Date** refuses it instead, until you choose a later date. Entries that ERPForAll dates itself (schedules, payroll, expenses, bank transactions and point of sale) still move to the first open month. A payment keeps the day the money moved and shows the date of its entry as **Accounting Date**.

To transfer earnings before locking the year, an accounting manager can mark an untaxed **Miscellaneous** journal entry as **Closing Entry**. Use the fiscal year end date and a statutory journal. Offset the full year-to-date balance of each selected income or expense account against retained earnings. Post one closing entry at a time. **Profit and Loss** and **Executive Summary** keep the operating result. **Balance Sheet** shows the transfer to equity. Reversing a closing entry keeps the same classification and must offset its original items exactly.

Earlier entries keep their classification after upgrade. Review historical transfers and customized report filters before comparing years. The balance sheet separates unallocated earnings by fiscal year even without a transfer.

<a id="currency-revaluation"></a>
## Period-End Currency Revaluation

Open balances in a foreign currency are carried at the rate they were booked at. A currency revaluation restates them at the closing rate of a period end and reverses that entry on the first open day after it.

Before the first run, open **Settings → Users & Companies → Companies → Accounting** and set the **Exchange difference journal**, the **Unrealised exchange gain** and **loss** accounts, and the **Revaluation** accounts for receivables, payables, and banks.

1. Under **Settings → Reference Data → Currencies**, enter the closing rates under the rate type **Closing**, dated on or before the period end.
2. Open **Accounting → More → Accounting → Currency Revaluations**, click **New**, and choose the period end.
3. Click **Compute Balances**. The list shows the foreign balance, booked value, closing rate, and difference of each balance. Nothing is posted yet.
4. Review each **Unmatched Payment**. It may be an advance, which is not revalued, so it is left out. Turn on **Revalue** only when it settles goods or services already delivered.
5. Click **Post**. The entry is dated on the period end and its reversal on the first open day after it.

A run marked **Out of Date** no longer agrees with the books, for example after a back-dated payment. Click **Cancel Revaluation** and post a new run. Other accounts, such as a foreign loan, take part when you set a **Revaluation Account** on the account itself.

<a id="manual-journal-entries"></a>
## Posting and Reversing Manual Journal Entries

Use manual journal entries for payroll accruals, prepayments, adjustments, or inter-account reclassifications:

1. Open **Accounting → More → Accounting → Journal Entries** and click **New**.
2. Fill the header: **Accounting Date**, **Journal** (typically *Miscellaneous Operations*), **Company**, and a descriptive **Reference** (for example, monthly rent accrual or adjustment memo).
3. Under **Journal Items**, click **Add a line** for each debit and credit leg:
   * Choose the **Account**, optional **Partner**, **Label**, and **Debit** or **Credit** amount (plus **Analytic Distribution** if Controlling is active).
   * For an amount of VAT, such as import VAT paid at customs, choose the tax in **Tax Line** on that leg. The leg then counts in the **Tax Report**. No tax is calculated on a journal entry.
   * Confirm that total Debits equal total Credits so the entry is balanced.
4. Click **Save**, review the generated lines, and click **Post**. ERPForAll assigns the final sequence number (such as `GEN/2026/11/0003`) and locks the entry from direct editing.
5. **Reversing an Entry**: If a posted manual entry needs correction or an accrual must reverse in the next period, click **Reverse Entry**, enter the reversal date and reason, and click **Reverse**. ERPForAll posts a linked reversal entry (such as `GEN/2026/11/0004`) preserving a full audit trail, and matches the open receivable and payable items of both entries. The entry then shows its reversal under **Reversed By** and cannot be reversed a second time. To correct only a part of an entry, post a new journal entry with that part. Entries of a depreciation, an asset disposal or a CIP settlement are taken back on the [asset or settlement](accounting-controlling-budgets-assets.md#fixed-assets-and-cip) instead.

![A posted manual journal entry shows balanced debit and credit items, sequence number, and the Reverse Entry action.](../assets/user-manual/accounting/posted-journal-entry.webp)

<a id="troubleshooting"></a>
## Troubleshooting Common Setup Issues

* **Entry Will Not Post (Unbalanced)**: Verify that the sum of Debit lines equals the sum of Credit lines to the exact currency precision before clicking **Post**.
* **Missing Required Header Fields**: Ensure **Journal**, **Date**, and **Company** are selected before posting a new manual entry.
* **Period Locked Error**: If ERPForAll refuses posting on an earlier date, either move the **Accounting Date** to the current open period or ask a user with the **Settings Administration** role to review the lock dates.
