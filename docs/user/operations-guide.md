---
schema: 1
id: user/operations-guide
title: "ERPForAll User Manual: Daily Operations Guide"
description: "Start here to navigate ERPForAll end to end across Accounting, Purchasing, Inventory, Sales, Point of Sale, Project Management, Human Resources, and Workspace administration."
audience: "functional"
kind: "task"
module: "base"
version: "next"
lang: "en"
models: []
rpc: []
spec_ids: []
---
<!-- SPDX-License-Identifier: MIT OR Apache-2.0 -->

# ERPForAll User Manual: Daily Operations Guide

Welcome to the ERPForAll User Manual. Every chapter in this manual reflects live end-to-end workflows verified across Accounting, Purchasing, Inventory, Sales, Point of Sale, Project Management, Human Resources, and Workspace administration. Before creating or posting transactions, always verify the active company in the top-right company switcher.

![The ERPForAll App Switcher gives one-click access to every installed business application.](../assets/user-manual/getting-started/app-switcher.webp)

<a id="working-in-a-list"></a>
## Working in a list

Tab to a record, then use the arrow keys to move between cells and across pages. Enter opens the record. Ctrl+Enter or Cmd+Enter opens a regular action record in a new tab. Back returns to the list. The page buttons remain available. Scrolling keeps the current page's selections. Changing pages or filtering clears them.

Select a column name to sort. Its search button adds a filter to the search bar. Date ranges include both days in your time zone. Use your usual number separators for amounts. Remove a filter with its × button.

Where the list shows **Edit**, choose it or press F2 on the cell. For example, change a draft quotation's expiration date or an RFQ's vendor reference. Save applies the normal record checks. Correct an invalid entry in place or cancel with Escape.

Drag a column title or focus it and press Ctrl+Shift+Left or Right to reorder columns. The record identifier stays in place. Under **Favorites**, save your search with **Include columns and sort** checked to keep the current layout, filters and grouping together. Remove the favorite chip to restore your usual layout. On user columns, the **Assigned to me (@me)** filter uses the person opening the favorite and their current company.

Open the arrow next to a row checkbox or press Shift+F10 on a cell. The Actions and Print groups apply to that record, or to the selection if the record is selected. Escape closes the menu.

<a id="choose-workflow"></a>
## Choose Your Workflow

| Business Area | What You Can Do | Manual Chapter |
| --- | --- | --- |
| **Accounting & Finance** | Configure Chart of Accounts, journals, taxes, fiscal periods, and post manual journal entries | [Accounting Setup & General Ledger](accounting-setup-and-ledger.md) |
| **Accounting & Finance** | Issue customer invoices, record vendor bills, register partial/full payments, credit notes, batch payments, and follow-ups | [Invoices, Bills, and Payments](record-and-settle-invoices.md) |
| **Accounting & Finance** | Import or record bank statements and reconcile liquidity lines against open entries | [Bank Statements & Reconciliation](accounting-bank-reconciliation.md) |
| **Accounting & Finance** | Run Balance Sheet, Profit & Loss, General Ledger, Cash Flow, Aged Receivable/Payable, drill down, and export PDF/XLSX | [Financial Statements & Reporting](read-financial-reports.md) |
| **Accounting & Finance** | Manage Cost Centers, SKF allocations, Budgets with real-time AVC, and Fixed Assets / CIP depreciation | [Controlling, Budgets & Fixed Assets](accounting-controlling-budgets-assets.md) |
| **Accounting & Finance** | Run multi-company group consolidation with FX CTA, intercompany eliminations, and NCI | [Multi-Company Consolidation](accounting-consolidation.md) |
| **Accounting & Finance** | Look up every Accounting menu, configuration screen, consolidation view, and all 17 statutory/management reports | [Complete Accounting Menus & Reports Reference](accounting-menus-and-reports-reference.md) |
| **Accounting & Finance** | Walk through one complete Record-to-Report example (manual JE, AR/AP, partial pay, credit note, bank recon, close) | [Accounting Full-Cycle Example](accounting-full-cycle-example.md) |
| **Accounting & Finance** | Walk through Budget AVC (80% warn, 100% hard-stop block, amendment), Asset Depreciation Runs, CIP & SKF allocation | [Budget Control & Depreciation Full-Cycle Example](accounting-budget-depreciation-full-cycle-example.md) |
| **Purchasing** | Submit and approve Purchase Requests, reserve budget funds, convert to POs, and drill down in Budget Availability Control | [Purchase Requests & Budget Reservations](purchase-requests-and-budget-reservations.md) |
| **Purchasing** | Create RFQs, confirm purchase orders, receive partial shipments with backorders, and bill received goods | [Purchasing and Receipts](buy-and-receive.md) |
| **Purchasing** | Manage blanket purchase agreements, alternative RFQ comparisons, 3-way bill matching, and purchase analytics | [Purchase Agreements & Controls](purchasing-agreements-and-controls.md) |
| **Purchasing** | Walk through one complete Procure-to-Pay example with partial receipt, backorder, 3-way bill, payment, and return | [Purchasing Full-Cycle Example](purchasing-full-cycle-example.md) |
| **Inventory & Warehouse** | Process receipts, deliveries, backorders, cycle counts, scrap, and replenishment reordering rules | [Warehouse and Replenishment](manage-warehouse.md) |
| **Inventory & Warehouse** | Track lots, serial numbers, expiration dates, multi-step routes, putaway rules, and landed cost valuation | [Traceability, Routes & Landed Costs](inventory-traceability-and-routes.md) |
| **Inventory & Warehouse** | Run quality checks and alerts, manage delivery carriers and fleet vehicles, and print report barcodes | [Quality Control, Fleet & Delivery](inventory-quality-and-delivery.md) |
| **Inventory & Warehouse** | Walk through one complete lot-tracked Receive-to-Ship example with landed cost, QC alert, cycle count, and scrap | [Inventory Full-Cycle Example](inventory-full-cycle-example.md) |
| **CRM & Sales** | Capture and score inbound leads from CRM Overview, manage pipelines and forecasts, and generate quotations | [CRM Leads, Pipeline & Forecasting](crm-leads-and-pipeline.md) |
| **CRM & Sales** | Prepare customer quotations with templates and optional products, deliver goods, invoice, and handle returns | [Sales Quotations & Order Fulfillment](work-with-customers.md) |
| **CRM & Sales** | Configure multi-currency pricelists, discounts and loyalty, sales teams, margins, and sales analytics | [Pricelists, Margins & Sales Analytics](sales-pricing-and-analytics.md) |
| **CRM & Sales** | Walk through one complete Order-to-Cash example from wholesale quote to delivery, payment, return, and credit note | [Sales Full-Cycle Example](sales-full-cycle-example.md) |
| **Point of Sale & Retail** | Run retail registers, shifts, web cashier terminal sales, returns, cash reconciliation, and offline receipt review | [Point of Sale: Registers & Terminal](pos-registers-and-terminals.md) |
| **Point of Sale & Retail** | Manage dining floors, table occupancy, takeaway checks, kitchen preparation tickets, and split bills | [POS Restaurant: Tables & Kitchen](pos-restaurant-tables-and-kitchen.md) |
| **Point of Sale & Retail** | Configure promotion campaigns, test baskets, manage member cards, point ledgers, vouchers, and network settlements | [Promotions, Member Cards & Vouchers](pos-promotions-and-membership.md) |
| **Project Management** | Track open and overdue work from Project Overview, organize per-project stages, Kanban task boards, subtasks, and deadline calendars | [Project Management & Task Boards](project-management-and-tasks.md) |
| **Human Resources** | Browse the employee directory, navigate the interactive org chart, and maintain departments and profiles | [Employee Directory & Org Chart](hr-employees-and-org-chart.md) |
| **Human Resources** | Track employment contract history, skills and certifications, resumes, and headcount reports | [Contracts, Skills & HR Analytics](hr-contracts-skills-and-analytics.md) |
| **Human Resources** | Check in/out with My Attendance, audit HR punch corrections, and plan team rosters in Calendar and Gantt views | [Attendance & Shift Scheduling](hr-attendance-and-shift-scheduling.md) |
| **Approvals & Governance** | Configure multistage approval workflows and review, approve, or deny pending requests in **My approvals** | [Multistage Approvals & Activity Inbox](approvals-workflows-and-inbox.md) |
| **Workspace & Master Data** | Configure settings, switch companies, use Discuss & outbound email, schedule activities, manage passwords/SSO, and work with AI Assistant | [Settings, Discuss, Email & AI Assistant](configure-your-workspace.md) |
| **Workspace & Master Data** | Maintain shared customers, vendors (List & Kanban), products (Sales/Purchase/Accounting/Inventory tabs), units of measure, and currencies | [Contacts & Product Master Data](master-data-contacts-products.md) |
| **Workspace & Master Data** | Bulk-import records with CSV/Excel templates and dry-run validation, or export filtered lists | [Guided Data Import & Export](data-import-and-export.md) |

<a id="follow-one-purchase"></a>
## End-to-End Business Cycles Across Teams

ERPForAll links operational documents directly to inventory movements and statutory accounting entries so every department sees the same truth:

1. **Procure-to-Pay (Purchase → Inventory → Accounting)**:
   - A buyer creates a Request for Quotation (or calls off from a Purchase Agreement), optionally compares an Alternative RFQ, and confirms the Purchase Order.
   - The warehouse receives the shipment (creating a backorder if the delivery is short, or running a Quality Check if configured) and optionally applies Landed Costs for freight or customs.
   - Once received quantities update on the Purchase Order, Accounting creates the draft Vendor Bill (verified by 3-Way Match), posts it, and settles it via payment and bank reconciliation.
2. **Order-to-Cash (Sales → Inventory → Accounting)**:
   - A salesperson builds a Quotation using a Pricelist or Quotation Template and confirms it into a Sales Order.
   - The warehouse reserves available stock (respecting FIFO and lot/serial rules) and validates the Delivery Order.
   - Accounting creates a regular or down-payment Customer Invoice from the Sales Order, posts it, registers partial or full payment, and matches the bank receipt.
3. **Record-to-Report (Accounting → Controlling → Consolidation)**:
   - Every posted invoice, bill, payment, depreciation entry, and landed cost flows automatically into the General Ledger, Profit & Loss, Balance Sheet, Cash Flow Statement, and Analytic Cost Center reports.
   - Groups with multiple subsidiaries run Consolidation to produce group financial statements with intercompany eliminations and currency translation adjustments.

<a id="navigation-tips"></a>
## Daily Navigation Tips

- **Sidebar Navigation & Operational Overviews**: The left sidebar displays declared semantic icons for every top-level app and submenu, ordered by daily workflow (**Discuss**, **AI Assistant**, **CRM**, **Sales**, **Purchase**, **Inventory**, **Accounting**, **Contacts**, **Catalog**, **Employees**, **Notes**, **Library**, with **Settings** at the bottom). Clicking a business application opens directly on its operational landing overview (**CRM Overview**, **Sales Overview**, **Purchase Overview**, **Contacts Overview**, **Approvals Overview**, **Accounting Dashboard**, or **Inventory Overview**).
- **Command Palette**: Press `Cmd+K` (macOS) or `Ctrl+K` (Windows/Linux)—or open **User Menu → Shortcuts**—to jump quickly to menus and commands.
- **Interactive List Dashboard Strip**: Operational list views (Quotations, Sales Orders, RFQs, Purchase Orders, Invoices, Transfers, Quality Checks) feature a single-row KPI bar with color-coded icon cards and an inline period selector (`Last 7 days`, `This month`, etc.). Click any counter card to filter the table immediately, and click it again to clear.
- **Top-Bar Discuss & Activities**: Click **Discuss** in the header to open your real-time team messaging workspace, or click the clock (**Activities**) icon to view pending and overdue tasks across all records. If Approvals is installed, choose **My approvals** from the same menu to review requests.
- **Company Context**: Check the active company name in the top-right header before creating documents. Multi-company users can select one or several companies at once.
- **Smart Buttons & Breadcrumbs**: Use the stat buttons at the top of any form (such as **Delivery**, **Receipt**, **Invoices**, **Payments**, **Alternatives**, or **History**) to jump directly to linked records, then click the breadcrumb trail to return without losing filters.
