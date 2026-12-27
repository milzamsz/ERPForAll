---
schema: 1
id: user/accounting-full-cycle-example
title: "Accounting Full-Cycle Example: Record-to-Report End-to-End"
description: "Follow one complete Accounting period cycle from manual journal entries and reversals through customer invoicing with partial/full payments, credit notes, vendor bills, bank reconciliation, and statutory financial statement verification."
audience: "functional"
kind: "tutorial"
module: "account"
version: "next"
lang: "en"
models: []
rpc: []
spec_ids: []
---
<!-- SPDX-License-Identifier: MIT OR Apache-2.0 -->

# Accounting Full-Cycle Example: Record-to-Report End-to-End

This worked walkthrough demonstrates a full **Record-to-Report** accounting cycle in ERPForAll—starting from a manual journal entry and reversal, continuing through Accounts Receivable (AR) invoicing, partial/full settlement, and credit notes, Accounts Payable (AP) vendor billing and payment, Bank Statement reconciliation, and final verification across the Trial Balance, Balance Sheet, Profit & Loss, General Ledger, Cash Flow, and Tax Report.

<a id="scenario-overview"></a>
## Period Scenario and Document Set

| Cycle Stage | Document Reference | Amount & Key Terms |
| --- | --- | --- |
| **1. Manual JE & Reversal** | `GEN/2026/11/0003` → Reversal `GEN/2026/11/0004` | `$100.00` (Dr `511000 Purchased Supplies` / Cr `101200 Petty Cash`, then reversed) |
| **2. Customer Invoice + Partial/Full Pay** | `INV/2026/00025` (`PT Sinar Abadi Elektronik`) | `2 × $150.00` + `VAT 11%` (`$33.00`) = `$333.00` → Partial `$100.00` (`PBNK1/2026/00028`) + Final `$233.00` (`PBNK1/2026/00029`) |
| **3. Customer Credit Note** | `RINV/2026/00003` | Full reversal `$333.00` referencing `INV/2026/00025` |
| **4. Vendor Bill & Payment** | `BILL/2026/11/0021` (`Baja Sentosa Abadi`) | `1 × $200.00` = `$200.00` → Paid in full (`PAID`, `$0.00` due) |
| **5. Bank Statement & Reconciliation** | Bank Statement (`Main Bank`, `$100.00`) → `BNK1/2026/00012` | Line matched with payment `PBNK1/2026/00028` (`RECONCILED`, statement auto-posted) |
| **6. Period-End Statements** | `Trial Balance`, `Balance Sheet`, `P&L`, `General Ledger`, `Cash Flow`, `Tax Report` | Verified balanced (`Debit = Credit`), drilled down, and exported to PDF & XLSX |

<a id="step-1-manual-je"></a>
## Step 1: Post and Reverse a Manual Journal Entry (`GEN/2026/11/0003`)

1. Open **Accounting → More → Accounting → Journal Entries** and click **New**.
2. Fill **Journal** (`Miscellaneous Operations`), **Date**, **Company**, and **Reference** (`Monthly Supplies Adjustment`).
3. Add balanced **Journal Items**:
   * Debit `511000 Purchased Supplies` **`$100.00`**
   * Credit `101200 Petty Cash` **`$100.00`**
4. Click **Save** and **Post** (`GEN/2026/11/0003`).
5. Click **Reverse Entry**, check the date and click **Reverse** to generate and post linked reversal **`GEN/2026/11/0004`** (Dr `101200 Petty Cash` `$100.00` / Cr `511000 Purchased Supplies` `$100.00`), leaving net impact `$0.00` with complete audit traceability.

![Posted manual journal entry GEN/2026/11/0003 with balanced debit/credit items and Reverse Entry action.](../assets/user-manual/accounting/posted-journal-entry.webp)

<a id="step-2-ar-invoice-partial-full"></a>
## Step 2: Issue Customer Invoice, Register Partial & Final Payments, and Credit Note

1. Open **Accounting → Customers → Invoices → New**, pick `PT Sinar Abadi Elektronik`, add `2` units @ `$150.00` with `VAT 11% (Sales)` (`$33.00` tax → **`$333.00`** total), click **Save**, and **Confirm** (`INV/2026/00025`).
2. **Partial Payment (`$100.00`)**: Click **Register Payment**, choose `Main Bank`, set **Amount** to **`$100.00`** (leaving Payment Difference **`$233.00`** set to **Keep open**), and click **Pay** (`PBNK1/2026/00028`). Verify **Amount Due = `$233.00`**.
3. **Final Payment (`$233.00`)**: Click **Register Payment** again, confirm **`$233.00`**, and click **Pay** (`PBNK1/2026/00029`). Invoice **`INV/2026/00025`** transitions to **PAID** (`Amount Due = $0.00`, `2 Payments`). Both payments wait on `101300 Outstanding Receipts` until the bank statement shows the money.
4. **Credit Note (`RINV/2026/00003`)**: Click **Credit Note**, enter the reversal reason, and confirm to post **`RINV/2026/00003`** (`$333.00`).

![Posted Customer Invoice INV/2026/00025 showing $300.00 untaxed, $33.00 VAT 11%, and $333.00 total.](../assets/user-manual/accounting/customer-invoice-posted.webp)

![Register Payment modal capturing $100.00 partial payment with $233.00 remaining open.](../assets/user-manual/accounting/register-payment-partial.webp)

![Settled invoice INV/2026/00025 showing PAID badge, $0.00 Amount Due, and 2 Payments smart button.](../assets/user-manual/accounting/customer-invoice-paid.webp)

<a id="step-3-ap-vendor-bill"></a>
## Step 3: Record and Settle a Vendor Bill (`BILL/2026/11/0021`)

1. Open **Accounting → Vendors → Bills → New**, select `Baja Sentosa Abadi`, enter **Bill Date** and **Vendor Invoice Number**, add `1` line @ `$200.00`, click **Save**, and **Confirm** (`BILL/2026/11/0021`).
2. Click **Register Payment**, pay `$200.00` from `Main Bank`, and confirm the bill updates to **PAID** with `$0.00` Amount Due. The payment waits on `101400 Outstanding Payments` until the bank carries it out.

![Posted Vendor Bill BILL/2026/11/0021 for Baja Sentosa Abadi ($200.00) ready for payment registration.](../assets/user-manual/accounting/vendor-bill-posted.webp)

<a id="step-4-bank-reconciliation"></a>
## Step 4: Reconcile a Bank Statement (`BNK1/2026/00012`)

1. Open **Accounting → More → Accounting → Bank Statements → New**, select `Main Bank`, add a `$100.00` transaction line, and click **Save** (confirming **Computed Balance = `$100.00`**).
2. Open **Accounting → More → Accounting → Bank Reconciliation**, select the unreconciled `$100.00` line, choose payment `PBNK1/2026/00028` in **Match Payment**, and click **Reconcile**.
3. Verify the line turns **RECONCILED** and links directly to posted bank entry **`BNK1/2026/00012`**, which moves `$100.00` from `101300 Outstanding Receipts` to `101100 Main Bank Account`.

![Reconciled bank statement line displaying the RECONCILED badge and generated journal entry BNK1/2026/00012.](../assets/user-manual/accounting/bank-reconciled-line.webp)

<a id="step-5-verify-financial-statements"></a>
## Step 5: Close, Audit, and Export Financial Statements

Open **Accounting → More → Reporting** to verify every posting rolled cleanly into your statutory statements:

1. **Trial Balance**: Confirm **Total Debit = Total Credit** (`$0.00` net imbalance across all accounts).
2. **Balance Sheet & Profit and Loss**: Enable **Previous period** comparison and **Unfold all lines**; verify Assets = Liabilities + Equity and Net Profit ties to Current Year Earnings.
3. **General Ledger**: Unfold `101100 Main Bank Account`. Of this example it shows only the `$100.00` that the bank statement confirmed. `101300 Outstanding Receipts` still holds the `$233.00` and `101400 Outstanding Payments` the `$200.00` that wait for the bank. Click **Records behind** on any figure to drill straight into the underlying posted Journal Items, then return via breadcrumb.
4. **Cash Flow Statement, Partner Ledger, Aged Receivable/Payable & Tax Report**: Reconcile closing liquidity, verify open customer/vendor balances, and confirm VAT output vs. input totals.
5. Click **PDF** and **XLSX** to archive period-end audit packages, then lock the period with the **Global Lock Date** in **Accounting → More → Configuration → Settings → Configure company accounting**.

![Unfolded General Ledger on 101100 Main Bank Account enabling one-click drill-down to supporting journal items.](../assets/user-manual/accounting/general-ledger.webp)

<a id="full-cycle-journal-table"></a>
## Double-Entry Summary Table

| Step | Document | Debit Account | Credit Account | Amount |
| --- | --- | --- | --- | ---: |
| 1a. Manual JE | `GEN/2026/11/0003` | `511000 Purchased Supplies` | `101200 Petty Cash` | `$100.00` |
| 1b. Reversal | `GEN/2026/11/0004` | `101200 Petty Cash` | `511000 Purchased Supplies` | `$100.00` |
| 2a. Customer Invoice | `INV/2026/00025` | `Accounts Receivable` (`$333.00`) | `Sales Revenue` (`$300.00`) + `VAT Output` (`$33.00`) | `$333.00` |
| 2b. Partial + Final Pay | `PBNK1/2026/00028` & `00029` | `101300 Outstanding Receipts` (`$100 + $233`) | `Accounts Receivable` (`$333.00`) | `$333.00` |
| 2c. Credit Note | `RINV/2026/00003` | `Sales Revenue` (`$300`) + `VAT Output` (`$33`) | `Accounts Receivable` (`$333.00`) | `$333.00` |
| 3a. Vendor Bill | `BILL/2026/11/0021` | `Expense / Inventory` | `Accounts Payable` | `$200.00` |
| 3b. Vendor Payment | Payment (`PAID`) | `Accounts Payable` | `101400 Outstanding Payments` | `$200.00` |
| 4. Bank Reconciliation | `BNK1/2026/00012` | `101100 Main Bank Account` | `101300 Outstanding Receipts` | `$100.00` |

Next, continue to [Budget Control (AVC), Controlling & Fixed Asset Depreciation Full-Cycle Example](accounting-budget-depreciation-full-cycle-example.md) for enterprise budget enforcement, depreciation runs, and CIP settlements.
