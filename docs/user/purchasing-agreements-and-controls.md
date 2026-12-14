---
schema: 1
id: user/purchasing-agreements-and-controls
title: "Purchase Agreements, Alternative RFQs, Pricelists, and Analytics"
description: "Configure Purchase Settings, maintain Vendor Pricelists, negotiate Blanket Purchase Agreements, compare Alternative RFQs side by side, and analyze spend with Purchase Reports."
audience: "functional"
kind: "task"
module: "purchase"
version: "next"
lang: "en"
models: []
rpc: []
spec_ids: []
---
<!-- SPDX-License-Identifier: MIT OR Apache-2.0 -->

# Purchase Agreements, Alternative RFQs, Pricelists, and Analytics

Beyond single purchase orders, ERPForAll helps procurement teams standardize supplier pricing, run competitive tenders with Alternative RFQs, negotiate multi-period Blanket Agreements, enforce approval and 3-way match controls, and monitor spend through dynamic Purchase Reports.

<a id="purchase-settings"></a>
## Configuring Purchase Controls and Settings

Open **Purchase → Configuration → Settings** (requires Purchase Administrator / Settings Administration access) to configure company-wide procurement controls:

* **Order Approval**: Require a manager's second approval (**Approve Order**) whenever a Purchase Order exceeds a configured monetary threshold (for example, `$5,000`).
* **Lock Confirmed Orders**: Automatically lock confirmed POs against post-confirmation edits, or leave confirmed orders editable when buyers need flexibility.
* **Three-Way Bill Matching**: Cross-check **Ordered**, **Received**, and **Billed** quantities on Vendor Bills so Accounts Payable sees at a glance whether a bill is **Matched** or requires exception review before payment.
* **Days to Purchase**: Lead time buffer used by automated inventory replenishment to schedule RFQs ahead of stockouts.

![Purchase Settings centralizes approval thresholds, order locking, 3-way bill matching, and procurement lead times.](../assets/user-manual/purchasing/purchase-settings.webp)

<a id="vendor-pricelists"></a>
## Maintaining Vendor Pricelists

1. Open **Purchase → Products → Vendor Pricelists** to view all negotiated supplier prices across products.
2. Click **New** to define a vendor price rule:
   * **Vendor** and **Product** (plus optional vendor product name/code).
   * **Minimum Quantity**: Volume tier threshold (for example, `1` unit vs. `50` units bulk pricing).
   * **Unit Price**, **Currency**, **Delivery Lead Time (days)**, and optional **Validity** dates.
3. Whenever a buyer selects that product on a new RFQ—or when Inventory Replenishment auto-generates an RFQ—ERPForAll selects the best matching vendor and unit price automatically.

![Vendor Pricelists store volume tiers, currencies, negotiated unit prices, and supplier delivery lead times.](../assets/user-manual/purchasing/vendor-pricelists.webp)

<a id="purchase-agreements"></a>
## Negotiating Purchase Agreements (Blanket Orders)

Use **Purchase Agreements** to lock in framework pricing and target quantities with a vendor over a contract period:

1. Open **Purchase → Orders → Purchase Agreements** and click **New**.
2. Choose the **Agreement Type** (*Blanket Order* or *Purchase Template*), select the **Vendor**, set contract dates, and add product lines with contracted quantities and unit prices.
3. Click **Save** and **Confirm** (assigning a sequence such as `PA00001`).
4. When you need a delivery call-off, create an RFQ linked to the agreement so contracted prices copy cleanly and ordered quantities accumulate against the agreement target.

![A confirmed Blanket Purchase Agreement tracks contracted vendor products, target quantities, and agreed unit prices.](../assets/user-manual/purchasing/purchase-agreement.webp)

<a id="alternative-rfqs"></a>
## Comparing Alternative RFQs Side by Side

To solicit competitive bids from multiple suppliers for the same requirement:

1. Open a draft RFQ (for example, `PO00023`) and click **Alternative** (or **Create Alternative**).
2. Select an **Alternative Vendor** belonging to the active company (or a shared company-agnostic contact) and confirm to generate a linked alternative RFQ (for example, `PO00024`).
3. Enter each vendor's quoted unit prices and lead times on their respective RFQs.
4. Click **Compare Product Lines** (or open the **Alternatives** comparison view) to compare vendor quotes line by line—including unit price, quantity, currency, and expected arrival—and choose the winning line or RFQ to confirm.

![Alternative RFQ comparison displays competing vendor quotes side by side so buyers can select the best offer before confirming.](../assets/user-manual/purchasing/compare-alternatives.webp)

<a id="purchase-analytics"></a>
## Analyzing Spend with Purchase Reports

Open **Purchase → Reporting** to monitor procurement performance across three built-in views:

* **Purchase Report**: Dynamic hierarchical report summarizing total spend by vendor and purchase order with period filters, comparisons, drill-down, and PDF/XLSX export. Foreign-currency purchase orders convert at each order's stored exchange rate and round per order in the company currency so detail rows, vendor subtotals, and the grand total match accurately.
* **Purchases by Product**: Tracks **Ordered**, **Received**, **Billed**, and **Untaxed** totals per product to highlight open receiving or billing backlogs.
* **Purchase Pivot & Graph**: Interactive **List**, **Pivot**, and **Graph** analysis for slicing spend by vendor, buyer, product category, order date, or status.

![The Purchase Report rolls up total procurement spend by vendor and order with interactive filtering and export.](../assets/user-manual/purchasing/purchase-report.webp)

<a id="troubleshooting"></a>
## Troubleshooting Agreements & Alternative RFQs

* **Alternative Vendor Scope**: The **Alternative Vendor** picker is automatically scoped to contacts belonging to the active company (or shared company-agnostic contacts) to prevent cross-company posting errors.
* **Filtering the Vendor Directory**: **Purchase → Orders → Vendors** applies the **Vendors** filter chip automatically (matching contacts with purchase orders or vendor pricelists). Click `×` on the chip if you need to view every contact in the database.
