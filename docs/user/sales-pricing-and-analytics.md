---
schema: 1
id: user/sales-pricing-and-analytics
title: "Pricelists, Discounts, Sales Teams, Margins, and Sales Analytics"
description: "Configure multi-currency pricelists, discounts and loyalty programs, quotation templates, and sales teams, and analyze revenue and margins with Sales Reports, Pivot, and Graph views."
audience: "functional"
kind: "task"
module: "sale"
version: "next"
lang: "en"
models: []
rpc: []
spec_ids: []
---
<!-- SPDX-License-Identifier: MIT OR Apache-2.0 -->

# Pricelists, Discounts, Sales Teams, Margins, and Sales Analytics

Commercial teams use **Pricelists**, **Discounts & Loyalty**, **Quotation Templates**, **Sales Teams**, and **Sales Reporting** to standardize pricing across customer segments, protect gross margins, and track revenue performance.

<a id="pricelists"></a>
## Configuring Multi-Currency Pricelists

1. Open **Sales → Products → Pricelists** to inspect existing customer pricing tiers (for example, *Harga Grosir*, *Harga Pelanggan VIP*, *Reseller*, and *Harga Rupiah*).
2. Click **New** (or open a pricelist) to define:
   * **Currency**: Sell in local or foreign currency (using exchange rates from **Settings → Reference Data → Currencies**).
   * **Price Rules**: Add rules by product, variant, or category with **Minimum Quantity** thresholds, **Validity Dates**, and pricing computation (**Fixed Price**, **Percentage Discount**, or **Formula** based on public price or cost + markup).
3. Assign a default pricelist on each customer contact or pick one per quotation.

![Pricelists manage wholesale, VIP, reseller, and foreign-currency pricing tiers automatically on quotations.](../assets/user-manual/sales/pricelists.webp)

<a id="discounts-templates-teams"></a>
## Discounts & Loyalty, Quotation Templates, and Sales Teams

* **Discounts & Loyalty** (**Sales → Products → Discounts & Loyalty**): Define promotional discounts, coupon codes, and loyalty rules that salespeople apply on quotations.
* **Quotation Templates** (**Sales → Configuration → Quotation Templates**): Pre-configure standard product bundles, recurring service packages, validity periods, and optional cross-sell products (for example, *Office Starter Pack* or *Managed IT Support*) so reps assemble consistent quotes in seconds.
* **Sales Teams** (**Sales → Configuration → Sales Teams**): Group salespeople by region, channel, or segment and assign team leaders and monthly invoicing targets.
* **Sales Settings** (**Sales → Configuration → Settings**): Toggle discounts, pricelists, margins, quotation templates, lock confirmed sales, and default invoicing policy (ordered vs. delivered quantities).

<a id="sales-reporting"></a>
## Analyzing Revenue and Margins with Sales Reports

Open **Sales → Reporting** to review commercial performance from three perspectives:

1. **Sales Report**: Dynamic hierarchical report summarizing confirmed sales by customer and order with period filters, comparisons, drill-down to individual orders, and PDF/XLSX export. Foreign-currency orders convert at each order's stored exchange rate and round per order in the company currency so detail rows, customer subtotals, and the grand total always agree.
2. **Sales by Product**: Breaks down confirmed sales and open quotations per product—including **Qty**, **Untaxed**, **Margin**, and **`Margin %`** reconciled directly with **Sales Report**—so merchandising and operations can track top sellers, profitability, and pipeline demand.
3. **Sales Pivot & Graph (`Sales Analysis`)**: Interactive multidimensional **List**, **Pivot**, and **Graph** views (Bar, Line, and Pie charts with clean rotated X-axis labels) for slicing revenue, quantities, and margins by salesperson, sales team, customer, product, or month.

![The Sales Report summarizes total sales by customer with period filters, order drill-down, and export options.](../assets/user-manual/sales/sales-report.webp)

![Sales by Product displays per-product quantities, untaxed revenue, gross margin, and Margin % across Confirmed Sales and Open Quotations.](../assets/user-manual/sales/sales-by-product-margin.webp)

![Sales Pivot & Graph lets commercial leaders cross-tabulate revenue, quantities, and margins across products, teams, and periods.](../assets/user-manual/sales/sales-pivot.webp)

<a id="troubleshooting"></a>
## Troubleshooting Pricing and Sales Reports

* **Pricelist Rule Not Applying on Quotation**: Check the rule's **Minimum Quantity**, **Start/End Date**, and **Currency**, and make sure the product or category matches the line item.
* **Crowded X-Axis on Bar Chart**: When viewing dozens of products simultaneously in **Sales Pivot & Graph → Bar Chart**, switch to **Pivot** view or group by **Product Category** or **Sales Team** for a cleaner comparison.
