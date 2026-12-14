---
schema: 1
id: user/accounting-bank-reconciliation
title: "Bank Statements and Bank Reconciliation"
description: "Record or import bank and cash statements, review unreconciled liquidity lines, match against open invoices or counterpart accounts, and post reconciled bank entries."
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

# Bank Statements and Bank Reconciliation

Bank reconciliation verifies that every deposit and withdrawal on your bank statement matches your accounting ledger. ERPForAll supports recording or importing bank statements, matching statement lines against open receivable/payable items or counterpart accounts, and posting the resulting bank journal entries cleanly.

<a id="before-starting"></a>
## Prerequisites

* **Bank or Cash Journal**: Configure each company bank account or petty cash box as a journal under **Accounting → More → Configuration → Journals** with its dedicated liquidity account (for example, `101100 Main Bank Account`).
* **Reconcilable Partner Accounts**: Receivable and payable accounts must have **Allow Reconciliation** enabled so bank lines can settle open invoices or bills directly.
* **Accounting Permissions**: Recording statements and reconciling lines requires Accounting user or Accountant permissions.

<a id="create-bank-statement"></a>
## Recording or Importing a Bank Statement

1. Open **Accounting → More → Accounting → Bank Statements** (or click directly from a Bank journal card on the **Accounting Dashboard**).
2. Click **New** to create a statement manually, or use the statement CSV import option when uploading bank downloads.
3. Fill the statement header:
   * **Reference**: A clear period or statement identifier (for example, `Main Bank Nov 2026`).
   * **Journal**: Select the matching Bank or Cash journal.
   * **Date**: Statement closing date.
   * **Starting Balance** and **Ending Balance**: Enter the opening and closing balances from your bank statement to check against **Computed Balance**.
4. Under **Transactions**, click **Add a line** for each bank movement:
   * Enter **Date**, **Label** (bank description), optional **Partner**, and **Amount** (positive for deposits/receipts, negative for withdrawals/payments).
   * Optionally assign a **Counterpart Account** (such as bank charges or interest income) or select an open invoice/bill to match.
5. Click **Save** and confirm that **Computed Balance** matches your bank's ending balance.

![A saved Bank Statement displays starting, computed, and ending balances alongside every imported or manually entered transaction line.](../assets/user-manual/accounting/bank-statement.webp)

<a id="reconcile-lines"></a>
## Reconciling Bank Statement Lines

1. Open **Accounting → More → Accounting → Bank Reconciliation** to view the **To Reconcile** queue of unmatched statement lines.
2. Select an unreconciled line to inspect its date, label, partner, and amount.
3. Choose how to reconcile the movement:
   * **Match Open Invoice / Vendor Bill**: Select an unpaid invoice or vendor bill that still has open receivable/payable items to settle it directly.
   * **Match Counterpart Account**: For bank fees, interest, internal transfers, or expenses without a vendor bill, choose the appropriate **Counterpart Account** (such as *Bank Charges* or an inter-bank suspense/liquidity account).
4. Click **Reconcile** (or **Reconcile All** on the statement header once every line has a valid target).
5. ERPForAll posts the balanced bank journal entry (for example, `BNK1/2026/00012`), marks the line **RECONCILED**, and updates the statement status automatically.

![A reconciled bank statement line displays the RECONCILED badge and links directly to the generated bank journal entry.](../assets/user-manual/accounting/bank-reconciled-line.webp)

<a id="verify-cash-position"></a>
## Verifying Cash Balances After Reconciliation

After completing reconciliation:

1. Return to the **Accounting Dashboard** to verify that the Bank journal card's ledger balance aligns with your latest reconciled statement balance.
2. Open **Accounting → More → Reporting → Cash Flow Statement** or **General Ledger** (filtering on your bank liquidity account) to audit every posted bank journal entry.

<a id="troubleshooting"></a>
## Troubleshooting Bank Reconciliation

* **"No open receivable/payable items left to reconcile"**: This occurs if a statement line points to an invoice or bill that was already paid and reconciled in full via **Register Payment**. Either clear **Match Invoice/Bill** and point the line to the outstanding payments/receipts clearing account (or counterpart liquidity account), or match only invoices with a positive open balance.
* **Ending Balance Mismatch**: Check whether any bank line has an inverted sign (withdrawals must be negative, deposits positive) or whether **Starting Balance** differs from the previous statement's closing balance.
* **Foreign Currency Bank Lines**: When a bank movement settles a foreign-currency invoice, ERPForAll automatically calculates any realized exchange gain or loss using the company's exchange difference accounts.
