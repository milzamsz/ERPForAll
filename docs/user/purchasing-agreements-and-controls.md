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
* **Three-Way Bill Matching**: Cross-check **Ordered**, **Received**, and **Billed** quantities on Vendor Bills so Accounts Payable sees at a glance whether a bill is **Matched** or requires exception review before payment. Services without a recorded receipt are compared with the ordered quantity. Use a [posting workflow for exceptions](approvals-workflows-and-inbox.md#vendor-bill-match) to require approval before posting. Matching alone does not stop payment. Click **Block Payment** on the bill until the review is done (see [Hold a Disputed Document Back from Payment](record-and-settle-invoices.md#block-payment)).
* **Days to Purchase**: Extra days added to the vendor's delivery lead time when a line's expected arrival is proposed.

![Purchase Settings centralizes approval thresholds, order locking, 3-way bill matching, and procurement lead times.](../assets/user-manual/purchasing/purchase-settings.webp)

<a id="vendor-pricelists"></a>
## Maintaining Vendor Pricelists

1. Open **Purchase → Products → Vendor Pricelists** to view all negotiated supplier prices across products.
2. Click **New** to define a vendor price rule:
   * **Vendor** and **Product** (plus optional vendor product name/code).
   * **Minimum Quantity**: Volume tier threshold (for example, `1` unit vs. `50` units bulk pricing).
   * **Unit Price**, **Currency**, **Delivery Lead Time (days)**, and optional **Validity** dates.
3. Whenever a buyer selects that product on a new RFQ—or when a reordering rule in Inventory drafts one—ERPForAll selects the best matching vendor and unit price automatically.

![Vendor Pricelists store volume tiers, currencies, negotiated unit prices, and supplier delivery lead times.](../assets/user-manual/purchasing/vendor-pricelists.webp)

<a id="purchase-agreements"></a>
## Negotiating Purchase Agreements (Blanket Orders)

Use **Purchase Agreements** to lock in framework pricing and target quantities with a vendor over a contract period:

1. Open **Purchase → Orders → Purchase Agreements** and click **New**.
2. Choose the **Agreement Type**. A *Blanket Order* needs a **Vendor** before confirmation. For a *Call for Tenders*, you can change the vendor between quotations. Choose the contract currency (initially the company currency), enter the dates and list each product once with its quantity and unit price.
3. Click **Save** and **Confirm** (assigning a sequence such as `PA00001`).
4. During the agreement period, choose **New Quotation**. A blanket order proposes only the quantity left after other active quotations and orders. Reduce it to the amount needed for this delivery. A call for tenders proposes the same quantities for each vendor.
5. You can also select the confirmed **Purchase Agreement** on an RFQ. A blanket order must match the vendor. The agreed price is converted to the line unit and quotation currency without the vendor's pricelist discount. A product without a positive agreed price follows ordinary pricing.
6. Confirm or cancel open quotations before closing or cancelling the agreement. A quotation issued in time can still be confirmed after the deadline.

If an older agreement lists a product twice, combine those lines before using it for another quotation. The upgrade keeps the original lines.

![A confirmed Blanket Purchase Agreement tracks contracted vendor products, target quantities, and agreed unit prices.](../assets/user-manual/purchasing/purchase-agreement.webp)

<a id="alternative-rfqs"></a>
## Comparing Alternative RFQs Side by Side

To solicit competitive bids from multiple suppliers for the same requirement:

1. Open a draft RFQ (for example, `PO00023`) and click **Alternative** (or **Create Alternative**).
2. Choose the **Alternative Vendor** and click **Create Alternative**. With **Copy Products** selected, the new RFQ covers the same purchase request and retains its cost allocation and asset. A blanket order for a different vendor stays on the original RFQ only.
3. Enter each vendor's quoted unit prices and lead times on their respective RFQs.
4. Click **Alternatives** to compare current quotations by status, unit price, quantity, currency and expected arrival. Open the line, then click **Open Order** on its form to review and confirm the winning RFQ.
5. Once the order is confirmed, click **Cancel Alternatives** to cancel the other draft and sent quotations in that group. Quotations awaiting approval and confirmed orders keep their status. Cancelled quotations disappear from the comparison.

![Alternative RFQ comparison displays competing vendor quotes side by side so buyers can select the best offer before confirming.](../assets/user-manual/purchasing/compare-alternatives.webp)

<a id="purchase-analytics"></a>
## Analyzing Spend with Purchase Reports

Open **Purchase → Reporting** to monitor procurement performance across three built-in views:

* **Purchase Report**: Dynamic hierarchical report summarizing total spend by vendor and purchase order with period filters, drill-down, and PDF/XLSX export. Foreign-currency purchase orders convert at each order's stored exchange rate and round per order in the company currency so detail rows, vendor subtotals, and the grand total match accurately.
* **Purchases by Product**: Tracks **Ordered**, **Received**, **Billed**, and **Untaxed** totals per product, with comparisons between periods, to highlight open receiving or billing backlogs. Foreign-currency orders are rounded per line here and per order in **Purchase Report**, so the two totals can differ by a few cents.
* **Purchase Pivot & Graph**: Interactive **List**, **Pivot**, and **Graph** analysis for slicing spend by vendor, product, order, or company. Select one company when your companies use different currencies.

All three count confirmed purchase orders only. Requests for quotation, orders waiting for a manager's approval, and cancelled orders are left out. Amounts are in the company currency and quantities in the product's own unit: a carton of 24 counts as 24 pieces. Only the **List** view shows both as they are on the order.

![The Purchase Report rolls up total procurement spend by vendor and order with interactive filtering and export.](../assets/user-manual/purchasing/purchase-report.webp)

<a id="troubleshooting"></a>
## Troubleshooting Agreements & Alternative RFQs

* **Alternative Vendor Scope**: The **Alternative Vendor** picker is automatically scoped to contacts belonging to the active company (or shared company-agnostic contacts) to prevent cross-company posting errors.
* **Filtering the Vendor Directory**: **Purchase → Orders → Vendors** applies the **Vendors** filter chip automatically (matching contacts with purchase orders or vendor pricelists). Click `×` on the chip if you need to view every contact in the database.
