---
schema: 1
id: user/accounting-consolidation
title: "Multi-Company Group Consolidation"
description: "Configure consolidation groups, bootstrap the group financial statement chart, run period consolidations with FX translation (CTA), intercompany eliminations, and NCI, and inspect consolidated statements."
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

# Multi-Company Group Consolidation

When your organization operates a holding company and one or more subsidiaries—even across different currencies or local charts of accounts—use **Group Consolidation** inside **Accounting** to produce unified, balanced consolidated financial statements with full audit traceability.

<a id="before-starting"></a>
## Prerequisites

1. Ensure **Group Consolidation** is enabled under **Accounting → More → Configuration → Settings** (see [Controlling, Budgets & Fixed Assets](accounting-controlling-budgets-assets.md#enable-enterprise-finance)).
2. Verify that all participating subsidiaries are created under **Settings → Users & Companies → Companies** and that your user account has access to the holding and subsidiary companies.
3. Maintain up-to-date closing and average currency exchange rates under **Settings → Reference Data → Currencies** for any foreign-currency subsidiary.

<a id="configure-consolidation-group"></a>
## Configuring a Consolidation Group and Group FS Chart

1. Open **Accounting → More → Consolidation → Consolidation Groups** and click **New** (or inspect an existing group).
2. Define the group header:
   * **Group Name & Code**: Identify the reporting group (for example, `Holding Consolidated Group`).
   * **Reporting Currency**: The functional currency in which consolidated statements are presented.
3. On the **Entities** tab, add the parent and each subsidiary with:
   * **Consolidation Method**: *Full Consolidation* (controlled subsidiaries), *Proportional*, or *Equity Method*.
   * **Ownership Percentage**: Used automatically to calculate **Non-Controlling Interest (NCI)** when ownership is below 100%.
4. Click **Bootstrap Group FS Chart** to generate a standard group-level financial statement structure (Assets, Liabilities, Equity, Revenue, Expenses, CTA, and NCI lines) and map each entity's local accounts to the corresponding group FS lines.

<a id="run-consolidation"></a>
## Executing a Period Consolidation Run

1. Open **Accounting → More → Consolidation → Consolidation Runs** and click **New**.
2. Select the **Consolidation Group**, target **Period** (start and end dates), and run description (for example, `Holding consolidation Jan–Nov 2026`).
3. Run the consolidation calculation. ERPForAll executes:
   * **Currency Translation & CTA**: Translates foreign-subsidiary balance sheet items at closing rate, P&L items at average rate, and share capital and other historical items at the historical rate of each entry, posting the difference automatically to **Cumulative Translation Adjustment (CTA)**. The results of earlier years take the average rate of their own year.
   * **Intercompany (IC) Elimination**: Matches and eliminates intercompany receivables/payables, revenues/expenses, and internal balances across group members.
   * **Non-Controlling Interest (NCI)**: Separates minority share of subsidiary net income and equity based on ownership percentage.
   * **Automatic Balance Verification**: Confirms **Total Consolidated Assets = Total Consolidated Liabilities & Equity** (`Diff $0.00`).
4. Review the **Totals**, **Verification**, and **Consolidation Ledger** tabs, then confirm/lock the consolidation run once audited.

![A Consolidation Run summarizes group Assets, Liabilities & Equity, Net Profit, balance verification ($0.00 difference), and consolidation ledger entries.](../assets/user-manual/accounting/consolidation-run.webp)

<a id="historical-rates"></a>
### Historical rates and fixed amounts

* Enter a rate of the type **Historical** on or before the day of each capital entry, and an **Average** rate inside every earlier year with a result. A later rate is never used.
* If the group allows **Fallback to Spot Rate**, a missing historical rate takes the spot rate of that day, and **Warnings** on the run says so. A missing average rate of an earlier year stops the run.
* For equity from before the first known rate, add a line on the **Fixed Group Amounts** tab of the group: company, account, last day covered, and the amount in group currency. A credit such as share capital is negative. Leave the account empty for the results of earlier years.
* **Compare with Earlier Method** on an executed run repeats it with one historical rate for each whole balance and shows equity and goodwill side by side. The copy cannot be locked and does not use acquisition dates.
* Posting a manual adjustment returns the run to draft. Execute it again before you lock it.

<a id="acquisition-date"></a>
### Companies the group bought

A company the group founded needs no acquisition date: its share capital is eliminated against the investment. A company bought from others already had reserves and results. They are a part of the price and not of the group's retained earnings.

1. On the **Entities** tab, open the company and set **Acquisition Date** to its first day in the group. It needs *Full Consolidation*.
2. Post the investment in the parent on the investment account, with the company as trading partner. Later share capital belongs there too.
3. Execute the run and open its **Acquisitions** tab: investment, equity at acquisition, later share capital and goodwill.

Example: the parent pays 1,000 for 80% of a company with share capital of 500 and retained earnings of 400. The group's share of that equity is 720, so goodwill is 280.

* The result from before the acquisition date moves from the profit of the group to equity at acquisition. A sale to the company before that day counts as a sale to a third party. A period that ends before the date leaves the company out.
* For a company with another currency, equity at acquisition takes the **Historical** rate of the acquisition date, also for older entries. Goodwill is kept in the currency of the company and takes the closing rate of each period; the change goes to **CTA**.
* If the older books are not in ERPForAll, enter the equity on the **Fixed Group Amounts** tab, one line for each equity account, with the day before the acquisition as the last day covered. Entries on the current-year earnings account count as results, so leave the account empty for them.
* The first **locked** run fixes the goodwill. A later change of the investment that is not share capital goes to retained earnings, with a warning on the run.
* A price below the share of the net assets stays a reserve, with a warning. An accountant decides whether it is income.
* A purchase **Under Common Control** has no goodwill. A run refuses it until the accounts for the difference are decided.
* Do not post a year-end closing entry in the year of the acquisition: a run refuses it, because the entry mixes the result before and after the date. ERPForAll carries earlier results forward without one.
* Fair value adjustments, buying in steps, impairment and the sale of a company are not calculated. Enter them as manual adjustments. If you corrected the reserves of a bought company with a manual adjustment before, remove it when you set the date.
* **Compare without Acquisition Dates** repeats an executed run as if the group had founded every company, and shows equity, goodwill and result side by side. Use it to decide whether published figures need a correction. Locked runs never change.

<a id="who-reads-consolidation"></a>
### Who can read a consolidation

* A user finds a consolidation group, its runs, adjustments and statements only with access to **every** company of the group. The companies switched on at that moment do not matter for reading. Executing, adjusting and locking need all of them switched on.
* A run stores its **Companies** when it is executed. A company that leaves the group later does not open earlier runs to other users.
* After the upgrade to this version, earlier runs show **Companies to Confirm** and only an accounting administrator with access to all companies finds them. Open the run, remove the companies that were not part of the group at that time, and save. A company with figures in the run cannot be removed.

<a id="review-consolidated-statements"></a>
## Reviewing Consolidated Reports and the IC Matrix

Open **Accounting → More → Consolidation** to review group-level outputs:

* **Consolidated Balance Sheet**: Presents group financial position after FX translation, IC eliminations, and NCI allocation.
* **Consolidated Profit & Loss**: Presents group revenues, expenses, and net profit attributable to parent and non-controlling interests.
* **IC Reconciliation Matrix**: Compares paired intercompany balances between every pair of subsidiaries so finance teams can spot and resolve intercompany discrepancies before closing the group period.

![Consolidated Profit & Loss rolls up group revenues, expenses, and net profit across every consolidated entity.](../assets/user-manual/accounting/consolidated-pnl.webp)

<a id="troubleshooting"></a>
## Troubleshooting Consolidation Reports

* **Report Shows "No data for these filters"**: Check the **Period** filter at the top of **Consolidated Balance Sheet** or **IC Reconciliation Matrix**—if the default filter is set to **Today**, switch it to **This year** or the exact date range covered by your completed **Consolidation Run**.
* **Intercompany Imbalance in IC Matrix**: Open the **IC Reconciliation Matrix**, identify which two entities have an unmatched receivable/payable or revenue/expense pair, verify whether one subsidiary has an unposted draft invoice/bill, post it, and re-run consolidation.
* **Unmapped Local Account**: If a subsidiary posts to a newly added local account, map that account to its target **Group FS Chart** line inside the Consolidation Group before re-running the period consolidation.
