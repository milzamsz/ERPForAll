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
2. Verify that all participating subsidiaries are created under **Settings → Users & Companies → Companies** and that your user account has access to the holding and subsidiary companies. Only a user who has every company of a group active in the company switcher sees its runs, adjustments and consolidated reports. A run that was executed also needs the companies it holds figures of, including one that has left the group since.
3. For any foreign-currency subsidiary, maintain these exchange rates under **Settings → Reference Data → Currencies**. A rate counts from its date until the next one, so a rate that you add later leaves earlier amounts as they were.
   * **Closing**: one rate at the end of each period.
   * **Monthly Average**: one rate per month, dated in that month.
   * **Historical**: one rate per capital payment, dated on the day of the payment.

<a id="configure-consolidation-group"></a>
## Configuring a Consolidation Group and Group FS Chart

1. Open **Accounting → More → Consolidation → Consolidation Groups** and click **New** (or inspect an existing group).
2. Define the group header:
   * **Group Name & Code**: Identify the reporting group (for example, `Holding Consolidated Group`).
   * **Reporting Currency**: The functional currency in which consolidated statements are presented.
   * **IC Variance Tolerance**: The largest difference between two companies with which a run can be locked. The default is 0.
3. On the **Entities** tab, add the parent and each subsidiary with:
   * **Consolidation Method**: *Full Consolidation* (controlled subsidiaries), *Proportional*, or *Equity Method*. With a proportional entity, only the group's share of mutual invoices is eliminated; the share of the other owners stays in receivables, payables, revenue and cost. Balances with an equity-method associate stay completely, as with an outside company.
   * **Parent Entity**: Tick it on the holding company. A group of several companies has exactly one; if the companies have no holding, tick the leading company.
   * **Investment in Subsidiary Account**: The account on which this entity carries what it paid for other companies of the group. Use the company that was bought as the partner of the investment entry, so its share capital is eliminated and the difference becomes goodwill. A subsidiary that the group owns completely can hold companies too; for a holder that the group owns only partly, post an adjustment.
   * **Ownership Percentage**: Used automatically to calculate **Non-Controlling Interest (NCI)** when ownership is below 100%.
   * **Branches**: The entries of the branches of an entity are included with it, so do not add them. Whoever executes a run needs access to the branches too. Invoices between a company and its own branch stay in the figures. When there are such invoices, add the branch as an entity of its own, with the method and percentage of its company, and they are eliminated.
4. Transactions between the companies are found by their partner. Entries with the own contact of a group company, or with a contact person or address below it, count as intercompany. For another contact that stands for a group company, set **Trading Partner Company** on the **Invoicing** tab of the contact.
5. Click **Bootstrap Group FS Chart** to generate a standard group-level financial statement structure (Assets, Liabilities, Equity, Revenue, Expenses, CTA, and NCI lines) and map each entity's local accounts to the corresponding group FS lines.

<a id="run-consolidation"></a>
## Executing a Period Consolidation Run

1. Open **Accounting → More → Consolidation → Consolidation Runs** and click **New**.
2. Select the **Consolidation Group**, target **Period** (start and end dates), and run description (for example, `Holding consolidation Jan–Nov 2026`).
3. Run the consolidation calculation. ERPForAll executes:
   * **Currency Translation & CTA**: Translates foreign-subsidiary balance sheet items at closing rate, P&L items at the average rate of their month, and historical equity at the historical rate of its posting date, posting the difference automatically to **Cumulative Translation Adjustment (CTA)**.
     Profits of earlier years keep the average rate of their month, so retained earnings start with the profit that the run of that year showed. A month without an average rate uses the nearest one, for an earlier year the historical rate, and **Check Before Locking** names such months of the period.
   * **Intercompany (IC) Elimination**: Matches and eliminates intercompany receivables/payables, revenues/expenses, and investments across group members. For loans between companies, dividends payable and advances see [Troubleshooting](#troubleshooting).
   * **Non-Controlling Interest (NCI)**: Separates minority share of subsidiary net income and equity based on ownership percentage.
   * **Automatic Balance Verification**: Confirms **Total Consolidated Assets = Total Consolidated Liabilities & Equity** (`Diff $0.00`).
4. Review the totals, the verification and the **Consolidation Ledger**.
5. Settle what **Check Before Locking** lists. It names investments and share capital that were not eliminated, which is right only for companies without a holding. When two companies booked the same deal differently, the run finishes and shows the difference, but it cannot be locked while the difference exceeds the **IC Variance Tolerance**:
   * An invoice or a bill is missing: post it and execute the run again.
   * The buyer put the goods in stock or booked a fixed asset, or a subsidiary paid a dividend to the holding: on the **Top-Side Manual Adjustments** tab, post an adjustment that debits **Intercompany Elimination Variance** with the internal price or the dividend, and execute the run again. Credit:
     * For goods that the buyer sold on, **Cost of Revenue** with the internal price.
     * For goods that the buyer still has, or uses as a fixed asset, **Cost of Revenue** with what they cost the seller, and the asset item only with the seller's profit. Goods that cost 80 and were sold inside the group for 100: debit 100, credit **Cost of Revenue** 80 and **Other Current Assets & Inventory** 20. The group then shows them in stock for 80.
     * For a dividend, **Retained Earnings & Reserves**.

   Figures that the run cannot work out need an adjustment too:
     * **An Equity Method associate**: its entries are not read. Debit **Investment in Subsidiaries** and credit **Other Income** with the group's share of its profit.
     * **A company that was bought during the year or with earlier profits**: the run counts the whole period and compares the investment with the share capital only. Debit **Retained Earnings & Reserves** with the profits of earlier years, debit the revenue and cost items with the net profit before the purchase, and credit **Goodwill on Consolidation**.
     * **A share that changed during the year**: the run uses the current percentage for the whole period. Move the difference between **Retained Earnings & Reserves** and **Non-Controlling Interest (Equity)**.

   These adjustments are needed in every later run. Click **Carry Forward Adjustments** on the new run: it copies the posted adjustments of the last locked run of the group as drafts. When that run ended before the new period starts, their profit and loss becomes **Retained Earnings & Reserves**. Check the drafts, delete the ones that no longer apply and post the others.

   A posted adjustment cannot be changed. Post the opposite entry to take it back. The adjustments must match the differences: the run cannot be locked while they leave more than the tolerance on **Intercompany Elimination Variance**.
6. Lock the run once it is audited. Its figures must match its input, so an executed run goes back to **Draft** and has to be executed again when you post an adjustment, change its group or period, or change the set-up of the group: its currency, rate types, entities, account mappings, or the role of a group item. A change of the set-up does this to every run of the group that is not locked, and the consolidated reports show such a run again after its next execution. Journal entries and exchange rates that change later do not set a run back: execute it again yourself.

   A locked run keeps its figures, its currency and its sections. The currency of a group with a locked run and the section and role of its items therefore cannot be changed. For another reporting currency create a new group; for another section create a new item and map the accounts to it.

![A Consolidation Run summarizes group Assets, Liabilities & Equity, Net Profit, balance verification ($0.00 difference), and consolidation ledger entries.](../assets/user-manual/accounting/consolidation-run.webp)

<a id="review-consolidated-statements"></a>
## Reviewing Consolidated Reports and the IC Matrix

Open **Accounting → More → Consolidation** to review group-level outputs. The first line of each report names the run that it shows, with its group, period and status. Of several runs that fit the chosen period, the report takes the one that ends last, then the longest, and a locked run before one in review. When two groups have exactly the same companies, their runs count together and only one of them is shown, on a tie the newest.

* **Consolidated Balance Sheet**: Presents group financial position after FX translation, IC eliminations, and NCI allocation.
* **Consolidated Profit & Loss**: Presents group revenues, expenses, and net profit attributable to parent and non-controlling interests.
* **IC Reconciliation Matrix**: Compares paired intercompany balances between every pair of subsidiaries so finance teams can spot and resolve intercompany discrepancies before closing the group period.

![Consolidated Profit & Loss rolls up group revenues, expenses, and net profit across every consolidated entity.](../assets/user-manual/accounting/consolidated-pnl.webp)

<a id="troubleshooting"></a>
## Troubleshooting Consolidation Reports

* **Report Shows "No data for these filters"**: No executed or locked run fits the filters. **Consolidated Profit & Loss** needs a run that lies completely inside the chosen **Period**. **Consolidated Balance Sheet** and **IC Reconciliation Matrix** need a run that ends in the chosen month, quarter or year; for a single date, a run that ends in the same calendar year up to that date. All companies of the group must be selected in the company filter.
* **Several Groups Have a Run for the Period**: The report shows one group. Select the companies of that group in the company filter.
* **Intercompany Imbalance in IC Matrix**: Open the **IC Reconciliation Matrix**, identify which two entities have an unmatched receivable/payable or revenue/expense pair, verify whether one subsidiary has an unposted draft invoice/bill, post it, and re-run consolidation. The matrix has every difference as soon as the run is executed; the tolerance is checked when you lock it.
* **A Loan or Dividend Between Companies Is Not Eliminated**: Only accounts of the types *Receivable*, *Payable*, income and expense are matched by themselves. **Check Before Locking** names debts to group companies on other liability accounts. Keep such balances on accounts of their own. On the **Entity Account Mappings** tab, map the account of the debtor to **Intercompany Payables** and the account of the creditor to **Intercompany Receivables**, and execute the run again. The matrix then shows the pair too.
* **Unmapped Local Account**: If a subsidiary posts to a newly added local account, map that account to its target **Group FS Chart** line inside the Consolidation Group before re-running the period consolidation.
* **A Subsidiary Has Several Equity Accounts**: Share capital is eliminated against the investment, retained earnings are not, and the account type *Equity* does not tell them apart. **Auto-Map Entity Accounts** leaves these accounts out and the run asks for them: on the **Entity Account Mappings** tab, map each one to **Share Capital** or to **Retained Earnings & Reserves**. Groups that were mapped with an earlier version may have all of them on **Share Capital**, which makes goodwill too low. **Check Before Locking** names the accounts that count as share capital, so correct the mapping there.
