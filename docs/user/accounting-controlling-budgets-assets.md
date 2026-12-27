---
schema: 1
id: user/accounting-controlling-budgets-assets
title: "Controlling, Budgets (AVC), and Fixed Assets & CIP"
description: "Enable enterprise finance toggles in Accounting Settings, manage Cost Centers and SKF cost allocations, enforce real-time Budget Availability Control (AVC), and track Fixed Assets and CIP depreciation."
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

# Controlling, Budgets (AVC), and Fixed Assets & CIP

ERPForAll includes built-in management accounting and asset lifecycle modules directly inside **Accounting**. Enable the enterprise features you need from **Accounting Settings** to unlock Cost & Profit Center Controlling, Real-Time Budget Availability Control (AVC), and Fixed Assets with Construction in Progress (CIP).

<a id="enable-enterprise-finance"></a>
## Enabling Enterprise Finance Features

1. Open **Accounting → More → Configuration → Settings** (check both **Current company** and **Global settings** scopes as needed).
2. Enable the modules your organization uses:
   * **Controlling** — *Cost Center & Profit Center Controlling* (unlocks Analytic Dimensions, Cost & Profit Centers, Analytic Assignment Rules, Statistical Key Figures, Cost Allocation Cycles/Runs, and Cost Center Performance).
   * **Budgeting & AVC** — *Advanced Budgeting & Availability Control (AVC)* (unlocks Budget Control Profiles, Budgets, Budget Amendments, Budget Commitments, and Budget Availability Control report).
   * **Fixed Assets & CIP** — *Fixed Assets & Construction in Progress (CIP)* (unlocks Asset Classes, Assets & CIP, CIP Settlements, and Depreciation Runs).
   * **Group Consolidation** — *Group Financial Statement Consolidation* (covered in [Multi-Company Consolidation](accounting-consolidation.md)).
3. Click **Save** and reload the page so the corresponding menus appear under **Accounting → More**.

![Accounting Settings toggles activate Controlling, Budgeting & AVC, Fixed Assets & CIP, and Group Consolidation.](../assets/user-manual/accounting/accounting-settings.webp)

<a id="controlling-and-skf"></a>
## Cost & Profit Center Controlling and SKF Allocations

1. **Analytic Dimensions & Cost Centers**:
   * Configure dimensions under **Accounting → More → Configuration → Analytic Dimensions** (for example, *Departments* and *Projects*).
   * Create organizational units under **Configuration → Cost & Profit Centers** (specifying code, **Category** such as *Cost Center*, *Profit Center*, or *Service / Shared*, parent hierarchy, and analytic plan).
   * Set **Analytic Assignment Rules** in each company or branch. A partner rule without a product or account prefix applies to income and expense accounts. Use an account prefix to include a balance sheet account. After upgrading, check existing analytic items for unintended assignments on receivables, payables, bank and tax accounts. Earlier postings keep their original values.
   * Only the first matching rule applies. Use **Analytic Distribution** on that rule to split the full amount across centers. Review older rules that specified an **Allocation %** below 100. Earlier versions ignored that field and assigned the entire amount. New rules and edits to the percentage accept only 100.
2. **Statistical Key Figures (SKF) & Cost Allocation Cycles**:
   * Define allocation drivers (such as headcount, square meters, or server units) under **Configuration → Statistical Key Figures**.
   * Define overhead distribution rules under **Configuration → Cost Allocation Cycles** (sender cost center, receiver cost centers, SKF driver or fixed percentages). Fixed receiver percentages must total 100% per rule. To transfer part of a balance, set **Sender Share %**. All rules for the same sender divide its balance at the first step for that sender, including credits. Their shares together cannot exceed 100%.
   * An allocation keeps the other dimensions of each original item, even after a project ends or a new dimension becomes mandatory. The sender and receivers must still be available and open for secondary postings on the posting date.
   * Execute periodic overhead allocations under **Accounting → More → Accounting → Cost Allocation Runs** and post the allocation entries. **Posting Date** defaults to **Period End**. Keep it within the selected period so the allocation leaves the following month’s costs unchanged. Both execution and reversal use that posting date. When the date is locked or the accounting period is closed, both operations are refused.
3. **Analytic & Cost Center Reporting**:
   * Open **Reporting → Primary Assignment Report** or **Reporting → Cost Center Performance** to compare actual costs, revenues, and allocated overhead by cost center and plan.

![Cost & Profit Centers organize internal departments and profit units for management accounting.](../assets/user-manual/accounting/cost-centers.webp)

![The Primary Assignment Report aggregates posted revenues and expenses across cost centers and analytic plans.](../assets/user-manual/accounting/analytic-report.webp)

<a id="budgets-and-avc"></a>
## Budgets and Real-Time Availability Control (AVC)

Budget Availability Control monitors commitments (Purchase Orders) and actuals (Vendor Bills / Journal Entries) against approved budgets in real time:

1. **Budget Control Profiles**: Open **Configuration → Budget Control Profiles** to define warning and hard-stop thresholds (for example, *Strict Hard Stop: 80% Warn / 100% Block*).
2. **Create and Activate a Budget**:
   * Open **Accounting → More → Accounting → Budgets** and click **New**.
   * Enter the budget name, fiscal period range, and **Budget Control Profile**.
   * Add lines with **Account**, **Cost Center**, and **Current Budget**. Each line starts with the budget dates. You can shorten its period within those dates. Editing **Current Budget** updates **Original Budget** after deducting revisions. **Release %** sets the amount available for spending.
   * Click **Confirm** and then **Approve & Activate AVC**. Once active, ERPForAll displays **Released**, **Committed**, **Actual**, and **Available** balances on the budget form.
   * Approval counts the confirmed orders, approved requests and posted bills that already exist in the period. If they exceed a line, the budget is still approved and the line shows **Exceeded**. **Refresh Availability** repeats the count.
   * A line with only a **Cost Center** counts expenses in an operating budget, and expenses and assets in a capital budget.
3. **Track Commitments, Amendments, and Utilization**:
   * Inspect active PO encumbrances under **Accounting → Budget Commitments**.
   * Request mid-year reallocations or top-ups cleanly under **Accounting → Budget Amendments** so original baseline vs. revised budget remains auditable.
   * **Reporting → Budget Availability Control** totals spending budgets and revenue targets separately. Budgets awaiting approval appear in the list and stay out of both totals.
4. **Close the year**
   * Release open purchase reservations and commitments or transfer them through **Budget Amendments → Year-End Carryforward**. Select a later budget of the same type and company. A matching line for the entire target period receives the funds as a revision. If there is no matching line, the amendment creates one.
   * Only an Accounting Manager can close, cancel or reset an approved budget. Use **Reopen** to restore a closed budget, for example to clear commitments left open before an upgrade.

![An active AVC Budget tracks Released, Committed, Actual, and Available amounts under your chosen Budget Control Profile.](../assets/user-manual/accounting/budget-avc.webp)

<a id="fixed-assets-and-cip"></a>
## Fixed Assets, CIP Settlements, and Depreciation

1. **Asset Classes**: Configure asset categories under **Configuration → Asset Classes** with default fixed asset, accumulated depreciation, and depreciation expense accounts plus method and useful life.
2. **Create a Fixed Asset or CIP Record**:
   * Open **Accounting → More → Accounting → Assets & CIP** and click **New**.
   * Enter the asset name, code, **Asset Class** (which automatically prefills default Fixed Asset, Accumulated Depreciation, and Depreciation Expense accounts as well as method and periods), **Asset Type** (*Fixed Asset* or *Construction in Progress*), acquisition date, and acquisition value.
   * Review or override the prefilled **Fixed Asset / CIP Account**, **Accumulated Depreciation Account**, and **Depreciation Expense Account** fields if needed.
   * For land and other assets that keep their cost, choose **No Depreciation** on the asset or class, leave the salvage value at zero and click **Confirm**. No depreciation accounts or schedule are needed.
   * For an asset already in use, enter the original cost, acquisition date and full useful life. Enter the amount already booked in **Opening Accumulated Depreciation** and set **First Remaining Depreciation Date**. The board skips earlier installments and spreads the remaining depreciable value over the rest. For example, after 24 monthly installments of 5 on an asset costing 480 with a 96-month life, enter 120. The remaining 72 installments are 5 each. The opening journal must already contain the 120. Confirming the asset does not post it again.
3. **Compute Depreciation & Run Asset**:
   * Click **Compute Depreciation** to generate the period-by-period **Depreciation Board**.
   * With **Pro-Rata Temporis**, the first installment covers the acquisition date to the end of its period, with 30 days to a month, and one more installment takes the rest at the end. Periods of several months follow the fiscal year: with yearly installments, an asset bought on 16 October in a calendar year starts with 2.5 of 12 months.
   * Click **Confirm** so its state moves to **Running**. Confirm builds the board again from the values on the form. From then on the class, value, dates, method, journal and accounts are fixed; the name, the analytic assignment and the **Disposal Gain/Loss Account** can still change.
   * Post periodic depreciation individually via **Post Next Depreciation** on the asset form or in batch across all running assets under **Accounting → Depreciation Runs**. A run posts up to 500 entries at a time. If more are due it stays a draft; click **Post Remaining Depreciations** until its state is **Posted**.
4. **Capitalize Construction in Progress (CIP)**:
   * Accumulate capital project costs on a CIP asset while under construction. Choose the project in **Asset / CIP** on the lines of its purchase orders, bills and journal entries; the line then takes the account of the project. Tax on a bill that has no tax account of its own, because nobody gives it back, is cost of the project too.
   * When commissioned, open **Accounting → CIP Settlements** to settle accumulated CIP costs into one or more fixed assets. A settlement takes the costs up to its **Settlement Date**. Later costs stay under construction for the next settlement.
   * The settlement rules divide the cost by **Share %**, 100 in total, or by **Fixed Amount** when the share of every rule is 0. A mix of both is refused.
   * A bill or a credit that is posted after the project was settled opens it again. Change the settlement rules to **Existing Fixed Asset (Post-Capitalization)** with the asset that took the first cost, then settle again. A credit lowers the value of that asset and is settled with **Full Final Settlement**.
   * **Reverse Settlement** takes a settlement back. If a later settlement added cost to the asset that an earlier one created, reverse the later one first.
   * In the **Asset & CIP History Sheet**, use the closing date to check what had been settled, reversed, depreciated or disposed of by that day.
5. **Sell, Scrap or Close an Asset**:
   * Post the depreciation that is due up to the day of the disposal.
   * On the running or closed asset, enter the **Disposal Date** (leave it empty for today) and the **Disposal Gain/Loss Account**, then click **Dispose / Scrap**. The entry removes the cost and the accumulated depreciation and posts the remaining book value to that account.
   * **Close Asset** only stops the depreciation. The book value stays in the ledger until you click **Dispose / Scrap**. **Reopen Asset** continues the depreciation.
6. **Correct a Mistake**: Take the entries of an asset back on the asset, not with **Reverse Entry** on the journal entry, so that the asset and the ledger stay equal.
   * **Undo Last Depreciation** reverses the entry of the last posted installment and schedules the installment again. Repeat it for earlier installments.
   * **Undo Disposal** reverses the disposal entry and puts the asset back on the books.
   * The reversal carries the date of the original entry. If that month is locked, it moves to the first open month.

![The Asset Depreciation Board schedules every monthly depreciation entry across the asset's useful life.](../assets/user-manual/accounting/asset-depreciation-board.webp)

<a id="troubleshooting"></a>
## Troubleshooting Controlling, Budgets, and Assets

* **Menus Not Visible Under Accounting → More**: Verify the corresponding toggle is enabled in **Accounting Settings** (both Company and Global scopes if multi-company) and reload the browser tab.
* **Budget Utilization & Warning Alerts**: The **Util %** column on the Budget form matches **Reporting → Budget Availability Control** (`(Committed + Actual) / Released`), and threshold warnings (such as crossing 80%) are also logged in document chatter for audit visibility.
* **AVC Hard-Stop Rejection**: When a Purchase Order or Vendor Bill exceeds 100% of available budget under a Hard Stop profile, either reduce the spend, reallocate funds via a **Budget Amendment**, or have Finance review the Budget Control Profile.

For a live step-by-step walkthrough of AVC 80% warning, 100% hard-stop blocking, Budget Amendments, Period 1 & batch Depreciation Runs, and CIP Settlements, see [Budget Control (AVC), Controlling & Fixed Asset Depreciation Full-Cycle Example](accounting-budget-depreciation-full-cycle-example.md).
