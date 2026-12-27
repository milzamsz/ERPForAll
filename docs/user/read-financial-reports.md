---
schema: 1
id: user/read-financial-reports
title: "Financial Reports: Statements, Drill-Down, and Export"
description: "Configure reporting periods and comparisons, read Balance Sheet, Profit and Loss, General Ledger, Cash Flow, and Aged reports, drill down to journal items, and export PDF or XLSX."
audience: "functional"
kind: "task"
module: "account_reporting"
version: "next"
lang: "en"
models: []
rpc: []
spec_ids: []
---
<!-- SPDX-License-Identifier: MIT OR Apache-2.0 -->

# Financial Reports: Statements, Drill-Down, and Export

Dynamic financial reports provide interactive, multi-level statements computed directly from posted statutory journal items. Finance teams can compare periods, expand account hierarchies, drill down into source transactions, and export formatted PDF or XLSX workbooks.

<a id="before-starting"></a>
## Before Starting

* **Permissions**: Opening financial reports requires at least `Accounting Read-Only` permissions. Reports respect your company and account access rules automatically.
* **Posted Entries Only**: Standard statutory statements aggregate **Posted** journal entries in company currency. Draft entries do not affect balances until posted.
* **One Company per Report**: Every accounting report covers one company at a time. Use [Multi-Company Consolidation](accounting-consolidation.md) for the statements of a group.

<a id="navigate-and-scope"></a>
## Available Reports and Filter Controls

Open **Accounting → More → Reporting** to access the complete statutory and operational reporting suite:

| Report | Purpose |
| --- | --- |
| **Balance Sheet** | Assets, liabilities and equity at the cutoff. **Current Year Earnings** starts on the first day of the company’s fiscal year. **Previous Years Unallocated Earnings** shows earlier results still on income and expense accounts. |
| **Profit and Loss** | Revenues, Cost of Goods Sold, Operating Expenses, and Net Profit over a period |
| **General Ledger** | Full debit, credit, and running balance history per account |
| **Trial Balance** | Opening, period debit/credit movement, and closing balances across every account |
| **Cash Flow Statement** | Operating, Investing, and Financing cash movements reconciled to Bank & Cash balances |
| **Partner Ledger** | Detailed receivable and payable ledger grouped by customer and vendor |
| **Aged Receivable / Aged Payable** | Open customer and vendor balances bucketed by overdue aging intervals |
| **Tax Report** | Expand **Sales Tax Base** or **Purchase Tax Base** for the posted base per tax, including zero rates. An item with two taxes appears under both, but counts once in the base total. **Net Tax by Group** separates VAT from other taxes. |
| **Executive Summary** | High-level KPIs (cash, profitability, balance sheet ratios) |
| **Invoice Analysis / Posted Journal Activity** | Pivot, graph, and list analysis of invoices and posted ledger activity |

Use the top filter bar to refine any report:

* **Companies**: Choose the company the report covers.
* **Period**: Choose presets (*This month*, *Last month*, *This quarter*, *This year*, *Today*) or enter a **Custom** date range. In the financial statements and ledgers, **This fiscal year** and **Last fiscal year** use the fiscal year end of the selected company’s root. Monthly and quarterly presets use calendar dates.
* **Compare**: Add prior-period or same-period-last-year comparison columns to track variances side by side.
* When parallel ledgers are available, General Ledger, Trial Balance, Balance Sheet and Profit and Loss open on **Statutory**. Choose **Statutory +** a ledger name to include that ledger in totals, journal item details and exports. On a journal, leave **Ledger** empty for statutory entries. Its ledger cannot change after posting.
* **Options**: Toggle **Unfold all lines** to expand every hierarchy level, **Hide lines at zero** to suppress zero-balance accounts, or **Use fiscal-year opening** in General Ledger.

![Balance Sheet expanded with Unfold all lines and Previous period comparison columns.](../assets/user-manual/accounting/balance-sheet.webp)

![Profit and Loss compares current-period revenues, expenses, and net profit against the previous period.](../assets/user-manual/accounting/profit-and-loss.webp)

<a id="read-and-drill"></a>
## Navigating Hierarchies and Drilling Down

1. **Expand / Collapse**: Click the chevron beside any section or account (or press **Right** / **Left** arrow keys) to unfold subordinate lines.
2. **Load Additional Rows**: In long accounts, click **Show more** to load additional pages; loaded rows stay intact when exporting or returning via breadcrumbs.
3. **Drill Down to Transactions**: Click a linked amount or choose **Records behind** to review its source journal items. Income and equity can appear with the opposite sign from their posted balances. For a total or ratio based on several lines, open the contributing amounts separately.
4. **Return Without Losing State**: Click the breadcrumb trail at the top left to return to the report with your active filters, comparisons, and unfolded sections preserved.

![Unfolding an account in General Ledger reveals every posted journal item and allows one-click drill-down.](../assets/user-manual/accounting/general-ledger.webp)

![Aged Receivable buckets open customer invoices by overdue interval for credit control.](../assets/user-manual/accounting/aged-receivable.webp)

<a id="cash-flow-classification"></a>
## Understanding the Cash Flow Statement

The **Cash Flow Statement** computes opening cash, operating/investing/financing flows, and closing cash directly from posted postings affecting Bank and Cash accounts:

* **Opening & Closing Cash**: Opening cash reflects Bank/Cash balances before the start date; closing cash equals opening cash plus net period cash movements.
* **Internal Transfers**: Transfers between two company Bank/Cash accounts net to zero without distorting operating cash flow.
* **Unclassified Movements**: If a counterpart line lacks a cash-flow tag or carries conflicting tags, ERPForAll surfaces the amount under **Unclassified cash movements** for review rather than silently dropping it.

![Cash Flow Statement reconciles opening liquidity, activity cash flows, and closing bank and cash balances.](../assets/user-manual/accounting/cash-flow.webp)

<a id="export-and-print"></a>
## Exporting to PDF and XLSX

1. Configure your period, comparison columns, and unfolded sections, then click **Refresh** if new entries were just posted.
2. Click **PDF** to download a print-ready statement, **Print** to open the PDF in a new browser tab, or **XLSX** to download a spreadsheet for audit workpapers.
3. Exported files mirror your active screen view, including expanded groups and rows loaded with **Show more**.
4. While a **Show more** row is on the screen, click **XLSX, all rows** to download every row of the expanded accounts, for example the whole General Ledger after **Unfold all**. A file over the export limit (50,000 rows by default) is refused; choose a shorter period or fold accounts.

<a id="failure-and-recovery"></a>
## Troubleshooting Reports

* **Clean Zero-Row Filtering**: Enabling **Hide lines at zero** on Balance Sheet and Profit and Loss automatically hides zero-balance rows and empty sections cleanly whether sections are folded or expanded.
* **Interactive Invoice Analysis**: Open **Invoice Analysis** and use the top-right view switcher to toggle between **List**, **Pivot**, and **Graph** views for customer, vendor, or period slicing.
* **Screen Row Limit Reached**: Fold wide sections to clear cached pages before expanding another section or exporting. Administrators can adjust report limits under **Settings → Technical → Reporting → Dynamic Reports**.
* **Missing Recent Transaction**: Verify that the underlying invoice, bill, or journal entry is **Posted** (not *Draft*) and falls within the selected date range and active company scope.
