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
   * **Price Rules**: Add rules by product, variant, or category with **Minimum Quantity** thresholds, **Validity Dates**, and pricing computation (**Fixed Price**, **Percentage Discount**, or **Formula / Surcharge**). The last two start from the sales price, the cost, or another pricelist, and can be rounded and kept between a **Minimum Margin** and a **Maximum Margin**. For cost plus 25%, choose **Formula / Surcharge**, based on **Cost**, with 25 as **Price Markup**.
     A rule with validity dates wins during its period over a permanent rule for the same products and quantity.
3. Assign a default pricelist on each customer contact or pick one per quotation.
4. For a size or colour that costs more, open the product and enter the amount under **Attributes & Variants → Extra Prices**. It is added to the sales price of the variants with that value. Values of an attribute that never creates variants are not listed, because no variant has them. The sales price of a single variant can only be typed while the product has one variant.

![Pricelists manage wholesale, VIP, reseller, and foreign-currency pricing tiers automatically on quotations.](../assets/user-manual/sales/pricelists.webp)

<a id="discounts-templates-teams"></a>
## Discounts & Loyalty, Quotation Templates, and Sales Teams

* **Discounts & Loyalty** (**Sales → Products → Discounts & Loyalty**): Define promotions that salespeople apply on a quotation with **Coupon**. A program works through a promo code on one of its rules, through coupons made with **Generate Coupon**, or through cards whose points a Sales Administrator enters. Nothing is applied by itself, and orders do not earn points.
  * **Minimum Quantity** counts the products on the order in their own unit: 2 dozens are 24 pieces. Services typed without a product and discount lines do not count. **Minimum Purchase** is compared with the untaxed amount before coupons.
  * A promo code, coupon, or card counts once on a quotation, and **Duplicate** leaves its discount out of the copy.
  * A coupon or card gets its points back when its discount leaves the order: delete all its discount lines (on a confirmed order, set their quantity to 0), or cancel or delete the order. A cancelled order that is set back to a quotation comes back without the coupon; apply the code again.
  * The discount is not recalculated when the quotation changes. Confirming is refused when the goods no longer reach the minimum, the coupon belongs to another customer, or the discount is larger than the goods or its percentage now allow. The minimum and the percentage are those of the promotion on that day; its dates are not checked again. After adding goods, delete the discount line and apply the code again so that a percentage covers them too.
  * A **Percent (%)** reward, like **Global Discount (%)** on a quotation, comes off the prices the customer sees and carries the taxes of the goods. With tax-included prices the amount taken off contains the tax too.
  * A **Fixed Amount on Order** and a **Minimum Purchase** are in the company currency and are converted at the order date when the quotation is in another currency. The fixed amount counts like the prices on the lines: tax included when they include it.
  * A discount or coupon is billed with the goods. When only part of the goods is delivered and invoiced, the invoice has the same part of the discount. Returned goods are credited at what the customer paid for them: their price less their part of the discount.
  * When a quotation moves to a pricelist in another currency, its products are priced again, and its discount lines, coupons, charges typed by hand, and optional products with a special price are converted at the order date.
  * When a quotation gets another fiscal position, by choice or with a new customer or delivery address, its lines take the taxes of that position. Lines without taxes stay without. Check taxes that you changed by hand.
* **Quotation Templates** (**Sales → Configuration → Quotation Templates**): Pre-configure standard product bundles, recurring service packages, validity periods, and optional cross-sell products (for example, *Office Starter Pack* or *Managed IT Support*) so reps assemble consistent quotes in seconds.
* **Sales Teams** (**Sales → Configuration → Sales Teams**): Group salespeople by region, channel, or segment and assign team leaders and monthly invoicing targets.
* **Sales Settings** (**Sales → Configuration → Settings**): Toggle discounts, pricelists, margins, quotation templates, and lock confirmed sales. The **Default Invoicing Policy** (ordered or delivered quantities) is on the company, under **Settings → Users & Companies → Companies**: new products start with it, and lines without a product follow it, except discounts and coupons.

<a id="sales-reporting"></a>
## Analyzing Revenue and Margins with Sales Reports

Open **Sales → Reporting** to review commercial performance from three perspectives:

1. **Sales Report**: Dynamic hierarchical report summarizing confirmed sales by customer and order with period filters, drill-down to individual orders, and PDF/XLSX export. Quotations and cancelled orders are left out. Foreign-currency orders convert at each order's stored exchange rate and round per order in the company currency so detail rows, customer subtotals, and the grand total always agree.
2. **Sales by Product**: Breaks down confirmed sales and open quotations per product—including **Qty**, **Untaxed**, **Margin**, and **`Margin %`**—with comparisons between periods, so merchandising and operations can track top sellers, profitability, and pipeline demand. It counts the same confirmed orders as **Sales Report**, on the same order date. Foreign-currency orders are rounded per line here and per order there, so the two totals can differ by a few cents.
3. **Sales Pivot & Graph (`Sales Analysis`)**: Interactive multidimensional **List**, **Pivot**, and **Graph** views (Bar, Line, and Pie charts with clean rotated X-axis labels) for slicing revenue, quantities, and margins by salesperson, sales team, customer, product, or month. Amounts are in the currency of the order's company; select one company when your companies use different currencies.

Every quantity is in the product's own unit: a carton of 24 counts as 24 pieces. Only the **List** view shows the quantity and the amount as they are on the order.

![The Sales Report summarizes total sales by customer with period filters, order drill-down, and export options.](../assets/user-manual/sales/sales-report.webp)

![Sales by Product displays per-product quantities, untaxed revenue, gross margin, and Margin % across Confirmed Sales and Open Quotations.](../assets/user-manual/sales/sales-by-product-margin.webp)

![Sales Pivot & Graph lets commercial leaders cross-tabulate revenue, quantities, and margins across products, teams, and periods.](../assets/user-manual/sales/sales-pivot.webp)

<a id="troubleshooting"></a>
## Troubleshooting Pricing and Sales Reports

* **Pricelist Rule Not Applying on Quotation**: Check the rule's **Minimum Quantity**, **Start/End Date**, and **Currency**, and make sure the product or category matches the line item.
* **Crowded X-Axis on Bar Chart**: When viewing dozens of products simultaneously in **Sales Pivot & Graph → Bar Chart**, switch to **Pivot** view or group by **Product Category** or **Sales Team** for a cleaner comparison.
