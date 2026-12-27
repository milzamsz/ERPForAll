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
   * **Starting Balance** and **Ending Balance**: Enter the opening and closing balances from your bank statement to check against **Computed Balance**. The starting balance is proposed from the ending balance of the previous statement of the same journal. If you enter another one, **Starting Balance Check** names the previous statement and both amounts. Such a statement is not posted automatically after its last line is reconciled. Click **Post Statement** when the difference is right.
4. Under **Transactions**, click **Add a line** for each bank movement:
   * Enter **Date**, **Label** (bank description), optional **Partner**, and **Amount** (positive for deposits/receipts, negative for withdrawals/payments).
   * Optionally assign a **Counterpart Account** (such as bank charges or interest income) or select an open invoice/bill to match.
5. Click **Save** and confirm that **Computed Balance** matches your bank's ending balance.

Every line of a statement uses the journal of the statement. If you change the journal of the statement, its lines follow. A statement with a reconciled line keeps its journal, and a posted statement takes no more lines until you reopen it.

To import rows, paste them under **CSV Import** and click **Import CSV Lines**. Rows with the same date, label, amount and reference as a line that the journal has already are refused, with the name of the statement that has them. If the bank really shows the same transaction again, tick **Import Repeated Rows** and import once more. Equal rows inside one import are accepted.

![A saved Bank Statement displays starting, computed, and ending balances alongside every imported or manually entered transaction line.](../assets/user-manual/accounting/bank-statement.webp)

<a id="reconcile-lines"></a>
## Reconciling Bank Statement Lines

1. Open **Accounting → More → Accounting → Bank Reconciliation** to view the **To Reconcile** queue of unmatched statement lines.
2. Select an unreconciled line to inspect its date, label, partner, and amount.
3. Choose how to reconcile the movement:
   * **Match Invoice/Bill**: Select an unpaid invoice or vendor bill that still has open receivable/payable items to settle it directly.
   * **More Invoices/Bills**: Add the other documents that the same transaction pays. Documents of one partner can be paid in part: the document that is due first is settled first, and the rest stays open.
   * **Difference Account**: Choose the account that takes what the documents and the transaction differ by, such as *Bank Charges* or a tax that the customer withheld. Every document is then settled in full. Documents of several partners are always settled in full, so they need this account when the amounts differ. All documents must use the currency of the bank journal.
   * **Match Payment**: Select a confirmed payment that this transaction carries out. The field offers payments of the same journal with the same amount and direction that are not matched yet.
   * **Match Payment Batch**: Select a sent batch of customer payments for a deposit, or of vendor payments for a withdrawal. The transaction must be exactly the sum of its payments.
   * **Match Counterpart Account**: For bank fees, interest, internal transfers, or expenses without a vendor bill, choose the appropriate **Counterpart Account** (such as *Bank Charges* or an inter-bank suspense/liquidity account). With Controlling enabled, choose **Dimensions** for this counterpart, or leave it empty to apply an **Analytic Assignment Rule**. When matching a payment or document, clear any dimensions first.
4. Click **Reconcile** (or **Reconcile All** on the statement header once every line has a valid target).
5. ERPForAll posts the balanced bank journal entry (for example, `BNK1/2026/00012`), marks the line **RECONCILED**, and updates the statement status automatically.

![A reconciled bank statement line displays the RECONCILED badge and links directly to the generated bank journal entry.](../assets/user-manual/accounting/bank-reconciled-line.webp)

<a id="undo-reconciliation"></a>
### Undoing a Reconciliation

If a transaction was matched with the wrong invoice, payment or account, open it in **Bank Reconciliation** (remove the **To Reconcile** filter to find it) and click **Undo Reconciliation**. ERPForAll reverses the bank journal entry on its own date. The invoice or bill is due again, a payment is open again and a batch returns to **Sent**. The transaction is back in the **To Reconcile** queue. Choose the right match and click **Reconcile** again.

If the statement is posted, an accounting manager clicks **Reopen** on the statement first. A transaction in a closed period cannot be undone until the lock date is moved.

<a id="verify-cash-position"></a>
## Verifying Cash Balances After Reconciliation

After completing reconciliation:

1. Return to the **Accounting Dashboard** to verify that the Bank journal card's ledger balance aligns with your latest reconciled statement balance.
2. Open **Accounting → More → Reporting → Cash Flow Statement** or **General Ledger** (filtering on your bank liquidity account) to audit every posted bank journal entry.

<a id="troubleshooting"></a>
## Troubleshooting Bank Reconciliation

* **"... has no open receivable or payable amount left"**: The invoice or bill was already paid, usually with **Register Payment**. Clear **Match Invoice/Bill** and select that payment in **Match Payment**, or its batch in **Match Payment Batch**.
* **A payment came back, for example a returned transfer or check**: Keep the first transaction as it is. Reconcile the transaction of the return with the receivable or payable account as its **Counterpart Account** and the customer or vendor as **Partner**. Then open **Journal Items**, choose the item of the invoice and click **Actions → Unreconcile**, choose the item of the payment and the item of the return and click **Actions → Reconcile**. The invoice is due again.
* **Ending Balance Mismatch**: Check whether any bank line has an inverted sign (withdrawals must be negative, deposits positive) or whether **Starting Balance** differs from the previous statement's closing balance.
* **A cash count shows a difference**: Add a line with the difference to the cash statement, negative for missing cash, and choose the account for cash differences as its **Counterpart Account**.
* **Entries on the wrong bank account**: Before version 1.51 of Accounting, a line typed on the statement of a second bank could be booked on the first bank. The update moves such lines to the bank of their statement if they are not reconciled. Booked entries are not changed. To find them, open **Bank Reconciliation**, remove the **To Reconcile** filter, group by **Statement** and then by **Journal**. Correct an entry with a journal entry between the two bank accounts.
* **Foreign Currency Bank Lines**: When a bank movement settles a foreign-currency invoice at another exchange rate, ERPForAll posts the realized gain or loss. The same happens when the bank books a payment or a batch at another rate than the payments. For this the company needs an **Exchange difference journal**, an **Exchange gain account** and an **Exchange loss account** under **Settings → Accounting → Company accounting**. If one is missing, the match is refused with a message that names it.
