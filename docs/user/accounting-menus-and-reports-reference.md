---
schema: 1
id: user/accounting-menus-and-reports-reference
title: "Complete Accounting Menus, Configuration, and Reports Reference"
description: "Complete reference directory covering every menu item, configuration screen, controlling tool, consolidation screen, and all 17 statutory and management reports in ERPForAll Accounting."
audience: "functional"
kind: "reference"
module: "account"
version: "next"
lang: "en"
models: []
rpc: []
spec_ids: []
---
<!-- SPDX-License-Identifier: MIT OR Apache-2.0 -->

# Complete Accounting Menus, Configuration, and Reports Reference

This reference catalogs **every menu, ledger tool, configuration table, and financial report** in the ERPForAll **Accounting** application so accountants, controllers, and administrators can locate any screen immediately.

<a id="dashboard-and-ar-ap"></a>
## Dashboard, Customers (AR), and Vendors (AP)

| Menu Path | Purpose | Typical Role |
| --- | --- | --- |
| **Accounting → Dashboard** | Journal cards summarizing open Customer Invoices, Vendor Bills, Bank, and Cash balances with quick actions | Accounting Read-Only+ |
| **Customers → Invoices** | Draft, post, print, and settle customer invoices (`INV/...`) | Billing / Accountant |
| **Customers → Payments** | Record standalone inbound customer receipts or inspect payments linked to invoices (`PBNK1/...`) | Billing / Accountant |
| **Customers → Batch Payments** | Group multiple customer receipts from one journal into a single deposit batch for bank reconciliation | Accountant |
| **Customers → Credit Notes** | Issue partial or full customer invoice reversals (`RINV/...`) | Billing / Accountant |
| **Customers → Follow-up Reports** | Track overdue customer accounts grouped by Follow-up Level for collections | Accountant |
| **Vendors → Bills** | Record, 3-way match, and post supplier bills (`BILL/...`) | Billing / Accountant |
| **Vendors → Payments** | Record outgoing supplier payments or inspect payments linked to vendor bills | Billing / Accountant |
| **Vendors → Batch Payments** | Combine multiple vendor payments into a single bank payment batch | Accountant |
| **Vendors → Refunds** | Record supplier credit notes and bill reversals (`RBILL/...`) | Billing / Accountant |

<a id="more-accounting-menu"></a>
## Accounting Operations (`Accounting → More → Accounting`)

| Menu Path | Feature Toggle / Scope | Purpose |
| --- | --- | --- |
| **Journal Entries** | Core Accounting | Create, post, and reverse manual or automated double-entry moves (`GEN/...`, `INV/...`, `BILL/...`, `BNK1/...`) |
| **Journal Items** | Core Accounting | Granular line-level ledger register (`account.move.line`) with filtering by account, partner, date, tax, and reconciliation |
| **Bank Statements** | Core Accounting | Import CSV or manually enter bank/cash statements with starting, computed, and ending balances |
| **Bank Reconciliation** | Core Accounting | Queue of unreconciled bank lines (`To Reconcile`) matched against open AR/AP items or counterpart accounts |
| **Analytic Items** | Controlling toggle | Individual cost/revenue postings tagged to Cost Centers, Profit Centers, or Projects |
| **Cost Allocation Runs** | Controlling toggle | Execute and post periodic SKF or percentage overhead assessments between sender and receiver cost centers |
| **Budgets** | Budgeting & AVC toggle | Maintain fiscal budgets, planned lines, approved revisions, and live AVC balances (`Released`, `Committed`, `Actual`, `Available`) |
| **Budget Amendments** | Budgeting & AVC toggle | Auditable workflow for mid-year budget supplements, returns, or transfers (`Draft → Approved & Applied`) |
| **Budget Commitments** | Budgeting & AVC toggle | View active encumbrances created by confirmed Purchase Orders consuming budget availability prior to billing |
| **Assets & CIP** | Fixed Assets & CIP toggle | Register depreciable Fixed Assets and Construction in Progress (CIP) projects, compute depreciation boards, and post entries |
| **CIP Settlements** | Fixed Assets & CIP toggle | Capitalize accumulated CIP costs (partial or full settlement) into commissioned Fixed Assets with automatic journal entries |
| **Depreciation Runs** | Fixed Assets & CIP toggle | Batch-post all due depreciation lines across running assets up to a chosen cutoff date in one run |
| **Recurring & Deferred** | Core Accounting | Manage recurring journal templates, prepaid expense amortization, and deferred revenue recognition schedules |

![A posted Cost Allocation Run distributes IT Shared Services overhead ($5,250.00) to Manufacturing Plant A and Commercial Sales based on SKF drivers.](../assets/user-manual/accounting/cost-allocation-run.webp)

<a id="all-17-reports"></a>
## All 17 Accounting Reports (`Accounting → More → Reporting`)

<a id="statutory-reports"></a>
### Statutory Financial Statements and Ledgers

| Report | What It Shows | Key Controls & Export |
| --- | --- | --- |
| **Executive Summary** | High-level snapshot of Cash/Bank, AR, AP, Period Revenue, Period Expenses, and Net Profit | Period, Comparison, PDF/XLSX |
| **Posted Journal Activity** | Chronological list of all posted journal items across journals for quick transaction auditing | Search, Group By, Filters |
| **Account Movements** | Detailed debit/credit movements grouped by statutory account | Period, Account Filter |
| **Trial Balance** | Opening balance, period Debit/Credit totals, and Closing balance for every active account (verifying Total Debit = Total Credit) | Period, Hide zero, PDF/XLSX |
| **Balance Sheet** | Cumulative Assets, Liabilities, and Equity as of a snapshot date | Snapshot Date, Compare, Unfold all, Drill-down, PDF/XLSX |
| **Profit and Loss** | Operating income, COGS, expenses, and net profit over a period | Period, Compare, Unfold all, Drill-down, PDF/XLSX |
| **General Ledger** | Full account-by-account transaction detail with running balances and one-click `Records behind` drill-down | Fiscal-year opening, Unfold, Show more, PDF/XLSX |
| **Cash Flow Statement** | Operating, Investing, and Financing cash movements reconciled from opening to closing Bank & Cash balances | Single-company scope, Period, PDF/XLSX |
| **Partner Ledger** | Receivable and payable movement and net balance grouped by Customer and Vendor | Period, Partner unfold, Drill-down, PDF/XLSX |
| **Aged Receivable** | Open customer invoices bucketed by overdue aging intervals (`At Date`, `1–30`, `31–60`, `61–90`, `91–120`, `Older` by default) | As-of Date, Drill-down, PDF/XLSX |
| **Aged Payable** | Open vendor bills bucketed by overdue aging intervals for AP payment scheduling | As-of Date, Drill-down, PDF/XLSX |
| **Tax Report** | Sales output taxes, purchase input taxes, and net tax payable/receivable grouped by tax code | Period, Tax grid breakdown, PDF/XLSX |
| **Invoice Analysis** | Interactive **List**, **Pivot**, and **Graph** views plus summary breakdown of Customer Invoices, Credit Notes, Vendor Bills, and Refunds (`Untaxed`, `Tax`, `Total`) | Pivot/Graph switcher, Period, Company scope, PDF/XLSX |

For **Aged Receivable** and **Aged Payable**, choose a past cutoff and expand a partner to see the open amount at that date, including payments already matched then. Opening the underlying journal items shows their current balances. Historical aging requires reliable dated matching records in company currency. The report refuses dates before recorded coverage, unsupported foreign currency items and ambiguous matches.

![Trial Balance confirms balanced total Debits and Credits across every statutory account.](../assets/user-manual/accounting/trial-balance.webp)

![Partner Ledger summarizes debit, credit, and net open balances per customer and vendor.](../assets/user-manual/accounting/partner-ledger.webp)

![Tax Report reconciles Sales Taxes, Purchase Taxes, and Net Tax Payable for period filing.](../assets/user-manual/accounting/tax-report.webp)

![Executive Summary condenses Cash/Bank, AR, AP, Revenue, Expenses, and Net Profit onto one management sheet.](../assets/user-manual/accounting/executive-summary.webp)

<a id="management-reports"></a>
### Controlling, Asset, and Budget Reports

| Report | Feature Toggle | What It Shows |
| --- | --- | --- |
| **Primary Assignment Report** | Controlling | Revenues and costs grouped by analytic dimension and Cost/Profit Center |
| **Cost Center Performance** | Controlling + Budgets | Compares actual costs and commitments with the full amount released for each overlapping budget period. Sales do not increase **Available**. Select the entire budget period to check the remaining balance. |
| **Asset & CIP History Sheet** | Fixed Assets & CIP | Rollforward schedule of acquisition cost, CIP additions/settlements, accumulated depreciation, and net book value with full unfold and export |
| **Budget Availability Control** | Budgeting & AVC | Live company-wide budget table showing **Original**, **Revisions**, **Released**, **Committed**, **Actual**, **Available**, and **Utilization %** |

![Cost Center Performance compares actual spend, commitments, released budgets, and remaining availability per organizational unit.](../assets/user-manual/accounting/cost-center-performance.webp)

<a id="consolidation-menus"></a>
## Multi-Company Consolidation (`Accounting → More → Consolidation`)

Available when **Group Consolidation** is enabled in Accounting Settings:

| Menu Path | Purpose |
| --- | --- |
| **Consolidation Groups** | Define parent/subsidiary scopes, ownership %, consolidation method (*Full*, *Proportional*, *Equity*), and bootstrap/map the **Group FS Chart** |
| **Consolidation Runs** | Execute period group consolidation with automatic FX translation (CTA), IC elimination, NCI separation, and `$0.00` balance check |
| **Consolidated Balance Sheet** | Group Balance Sheet after FX translation, IC eliminations, and NCI *(set Period to **This year** or run range)* |
| **Consolidated Profit & Loss** | Group Profit & Loss rolling up revenues, expenses, and net profit attributable to parent and NCI |
| **IC Reconciliation Matrix** | Cross-entity matrix comparing intercompany balances between every pair of group subsidiaries |

<a id="configuration-menus"></a>
## Complete Accounting Configuration (`Accounting → More → Configuration`)

| Menu Path | Purpose |
| --- | --- |
| **Settings** | Enable/disable enterprise toggles (*Controlling*, *Budgeting & AVC*, *Fixed Assets & CIP*, *Group Consolidation*), lock dates, default taxes, and currencies |
| **Chart of Accounts** | Define ledger account codes, account types, currencies, and reconciliation flags |
| **Account Tags** | Tag accounts for Cash Flow classification, tax grids, or custom dynamic report expressions |
| **Journals** | Configure Sales, Purchase, Bank, Cash, and Miscellaneous journals with default accounts and sequences |
| **Fiscal Periods** | Review the accounting periods of each fiscal year and whether the lock dates closed them |
| **Ledgers** | Configure statutory and parallel management reporting ledgers (for example, `Management Reporting`). Choose the ledger of a journal before its first entry: a journal with posted entries stays in its ledger |
| **Taxes** & **Tax groups** | Maintain percentage/fixed VAT, withholding, and sales/purchase tax rules and invoice display groupings |
| **Exchange Rates** | Enter the ordinary (spot) exchange rates of the company, for documents, payments and expenses in another currency. Only an Accounting manager sees this menu |
| **Tax Exchange Rates** | Enter the exchange rates that the tax authority publishes, for taxes calculated at the tax rate |
| **Fiscal Positions** | Map domestic taxes and accounts to export, tax-exempt, or regional equivalents |
| **Payment Terms** | Configure due-date rules and multi-installment schedules |
| **Follow-up Levels** | Configure overdue reminder stages (for example, `First Reminder` 15d, `Second Reminder` 30d, `Final Notice` 60d) |
| **Cash Roundings** | Define invoice/cash rounding precision, strategy, and rounding profit/loss accounts |
| **Incoterms** | Standard international trade delivery terms (`EXW`, `FCA`, `FOB`, `CIF`, `DDP`, etc.) shown on invoices and orders |
| **Asset Classes** | Define Fixed Asset / CIP categories with default asset, accumulated depreciation, and expense accounts plus depreciation method |
| **Analytic Dimensions** | Define multi-dimensional analytic axes (for example, `Departments`, `Projects`) |
| **Budget Control Profiles** | Define AVC warning and hard-stop percentage rules (for example, `80% Warn / 100% Block`) |
| **Cost & Profit Centers** | Maintain departmental cost centers and revenue-bearing profit centers |
| **Analytic Assignment Rules** | Automatically derive default analytic/cost center splits by account prefix, partner, or product |
| **Statistical Key Figures** | Maintain non-financial allocation drivers (for example, `Employee Headcount (FTE)` or floor area) |
| **Cost Allocation Cycles** | Define recurring overhead assessment/distribution cycles mapping sender cost centers to receivers via SKF or fixed shares |

See the worked examples in [Accounting Full-Cycle Example](accounting-full-cycle-example.md) and [Budget Control (AVC), Controlling & Depreciation Full-Cycle Example](accounting-budget-depreciation-full-cycle-example.md) to walk through these screens step by step.
