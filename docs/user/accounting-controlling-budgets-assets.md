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
   * **Controlling** — *Cost Center & Profit Center Controlling* (unlocks Analytic Plans, Cost & Profit Centers, Default Cost Center Rules, Statistical Key Figures, Cost Allocation Cycles/Runs, and Cost Center Performance).
   * **Budgeting & AVC** — *Advanced Budgeting & Availability Control (AVC)* (unlocks Budget Control Profiles, Budgets, Budget Amendments, Budget Commitments, and Budget Availability Control report).
   * **Fixed Assets & CIP** — *Fixed Assets & Construction in Progress (CIP)* (unlocks Asset Classes, Assets & CIP, CIP Settlements, and Depreciation Runs).
   * **Group Consolidation** — *Group Financial Statement Consolidation* (covered in [Multi-Company Consolidation](accounting-consolidation.md)).
3. Click **Save** and reload the page so the corresponding menus appear under **Accounting → More**.

![Accounting Settings toggles activate Controlling, Budgeting & AVC, Fixed Assets & CIP, and Group Consolidation.](../assets/user-manual/accounting/accounting-settings.webp)

<a id="controlling-and-skf"></a>
## Cost & Profit Center Controlling and SKF Allocations

1. **Analytic Plans & Cost Centers**:
   * Configure dimensions under **Accounting → More → Configuration → Analytic Plans** (for example, *Departments* and *Projects*).
   * Create organizational units under **Configuration → Cost & Profit Centers** (specifying code, **Category** such as *Cost Center*, *Profit Center*, or *Service / Shared*, parent hierarchy, and analytic plan).
   * Set **Default Cost Center Rules** so postings to selected accounts or products automatically derive the right cost center.
2. **Statistical Key Figures (SKF) & Cost Allocation Cycles**:
   * Define allocation drivers (such as headcount, square meters, or server units) under **Configuration → Statistical Key Figures**.
   * Define overhead distribution rules under **Configuration → Cost Allocation Cycles** (sender cost center, receiver cost centers, SKF driver or fixed percentages).
   * Execute periodic overhead allocations under **Accounting → More → Accounting → Cost Allocation Runs** and post the allocation entries.
3. **Analytic & Cost Center Reporting**:
   * Open **Reporting → Analytic Report** or **Reporting → Cost Center Performance** to compare actual costs, revenues, and allocated overhead by cost center and plan.

![Cost & Profit Centers organize internal departments and profit units for management accounting.](../assets/user-manual/accounting/cost-centers.webp)

![The Analytic Report aggregates posted revenues and expenses across cost centers and analytic plans.](../assets/user-manual/accounting/analytic-report.webp)

<a id="budgets-and-avc"></a>
## Budgets and Real-Time Availability Control (AVC)

Budget Availability Control monitors commitments (Purchase Orders) and actuals (Vendor Bills / Journal Entries) against approved budgets in real time:

1. **Budget Control Profiles**: Open **Configuration → Budget Control Profiles** to define warning and hard-stop thresholds (for example, *Strict Hard Stop: 80% Warn / 100% Block*).
2. **Create and Activate a Budget**:
   * Open **Accounting → More → Accounting → Budgets** and click **New**.
   * Enter the budget name, fiscal period range, and **Budget Control Profile**.
   * Add budget lines specifying **Account**, **Cost Center**, and **Planned Amount**.
   * Click **Confirm** and then **Approve & Activate AVC**. Once active, ERPForAll displays **Released**, **Committed**, **Actual**, and **Available** balances on the budget form.
3. **Track Commitments, Amendments, and Utilization**:
   * Inspect active PO encumbrances under **Accounting → Budget Commitments**.
   * Request mid-year reallocations or top-ups cleanly under **Accounting → Budget Amendments** so original baseline vs. revised budget remains auditable.
   * Monitor company-wide utilization percentage under **Reporting → Budget Availability Control**.

![An active AVC Budget tracks Released, Committed, Actual, and Available amounts under your chosen Budget Control Profile.](../assets/user-manual/accounting/budget-avc.webp)

<a id="fixed-assets-and-cip"></a>
## Fixed Assets, CIP Settlements, and Depreciation

1. **Asset Classes**: Configure asset categories under **Configuration → Asset Classes** with default fixed asset, accumulated depreciation, and depreciation expense accounts plus method and useful life.
2. **Create a Fixed Asset or CIP Record**:
   * Open **Accounting → More → Accounting → Assets & CIP** and click **New**.
   * Enter the asset name, code, **Asset Class** (which automatically prefills default Fixed Asset, Accumulated Depreciation, and Depreciation Expense accounts as well as method and periods), **Asset Type** (*Fixed Asset* or *Construction in Progress*), acquisition date, and acquisition value.
   * Review or override the prefilled **Fixed Asset / CIP Account**, **Accumulated Depreciation Account**, and **Depreciation Expense Account** fields if needed.
3. **Compute Depreciation & Run Asset**:
   * Click **Compute Depreciation** to generate the period-by-period **Depreciation Board**.
   * Confirm/start the asset so its state moves to **Running**.
   * Post periodic depreciation individually via **Post Next Depreciation** on the asset form or in batch across all running assets under **Accounting → Depreciation Runs**.
4. **Capitalize Construction in Progress (CIP)**:
   * Accumulate capital project costs on a CIP asset while under construction.
   * When commissioned, open **Accounting → CIP Settlements** to settle accumulated CIP costs into one or more final depreciable Fixed Assets.

![The Asset Depreciation Board schedules every monthly depreciation entry across the asset's useful life.](../assets/user-manual/accounting/asset-depreciation-board.webp)

<a id="troubleshooting"></a>
## Troubleshooting Controlling, Budgets, and Assets

* **Menus Not Visible Under Accounting → More**: Verify the corresponding toggle is enabled in **Accounting Settings** (both Company and Global scopes if multi-company) and reload the browser tab.
* **Budget Utilization & Warning Alerts**: The **Util %** column on the Budget form matches **Reporting → Budget Availability Control** (`(Committed + Actual) / Released`), and threshold warnings (such as crossing 80%) are also logged in document chatter for audit visibility.
* **AVC Hard-Stop Rejection**: When a Purchase Order or Vendor Bill exceeds 100% of available budget under a Hard Stop profile, either reduce the spend, reallocate funds via a **Budget Amendment**, or have Finance review the Budget Control Profile.

For a live step-by-step walkthrough of AVC 80% warning, 100% hard-stop blocking, Budget Amendments, Period 1 & batch Depreciation Runs, and CIP Settlements, see [Budget Control (AVC), Controlling & Fixed Asset Depreciation Full-Cycle Example](accounting-budget-depreciation-full-cycle-example.md).
