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
   * **Currency Translation & CTA**: Translates foreign-subsidiary balance sheet items at closing rate, P&L items at average rate, and historical equity at historical rate, posting the difference automatically to **Cumulative Translation Adjustment (CTA)**.
   * **Intercompany (IC) Elimination**: Matches and eliminates intercompany receivables/payables, revenues/expenses, and internal balances across group members.
   * **Non-Controlling Interest (NCI)**: Separates minority share of subsidiary net income and equity based on ownership percentage.
   * **Automatic Balance Verification**: Confirms **Total Consolidated Assets = Total Consolidated Liabilities & Equity** (`Diff $0.00`).
4. Review the **Totals**, **Verification**, and **Consolidation Ledger** tabs, then confirm/lock the consolidation run once audited.

![A Consolidation Run summarizes group Assets, Liabilities & Equity, Net Profit, balance verification ($0.00 difference), and consolidation ledger entries.](../assets/user-manual/accounting/consolidation-run.webp)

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
