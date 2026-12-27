---
schema: 1
id: user/manage-warehouse
title: "Warehouse Operations, Cycle Counts, Scrap, and Replenishment"
description: "Navigate the Inventory Overview, process receipts, deliveries, and backorders, perform physical stock counts and scrap orders, trigger replenishment reordering rules, and audit stock reports."
audience: "functional"
kind: "task"
module: "stock"
version: "next"
lang: "en"
models: []
rpc: []
spec_ids: []
---
<!-- SPDX-License-Identifier: MIT OR Apache-2.0 -->

# Warehouse Operations, Cycle Counts, Scrap, and Replenishment

The **Inventory** application gives warehouse operators real-time visibility into incoming receipts, outgoing customer deliveries, stock counts, damaged-goods scrap, and automated replenishment.

![The Inventory Overview groups daily warehouse queues by operation type—Receiving, Deliveries, and custom operations—with live To Process, Waiting, Late, and Backorder counters.](../assets/user-manual/inventory/overview-dashboard.webp)

<a id="before-starting"></a>
## Prerequisites and Roles

* **Inventory User**: Processes receipts, deliveries, and scrap orders, enters counted quantities in Physical Inventory, and views stock reports.
* **Inventory Administrator**: Reviews and applies stock counts, records counts directly, and configures Inventory Settings, Operation Types, Locations, Routes, Rules, Putaway Rules, Storage Categories, Package Types, Quality Control Points, and Landed Costs.
* **Replenishment (Buy Route)**: Generating draft RFQs from reordering rules requires the **Purchase Stock** addon and Purchase User access. The hourly run needs no user.

<a id="choose-transfer-and-track-lots"></a>
## Opening Transfers from the Inventory Overview

1. Open **Inventory** to view the **Overview** dashboard (each operation card also offers **Open Warehouse** to inspect warehouse settings directly, and administrators can manage warehouses under **Inventory → Configuration → Warehouses**).
2. Click **To Process** on any operation type card (such as **Receiving**, **Deliveries**, or **Internal Transfers**—note that enabling **Multiple locations** automatically activates **Internal Moves**), or open **Inventory → Operations → Receipts / Deliveries / All Transfers**. The transfer list displays a single-row KPI strip (**Ready**, **Waiting**, **Draft**, **Done**) with icons for one-click filtering.
3. Open a transfer in **Ready** status and review:
   * **Operations** tab: Planned products, initial demand, and units of measure.
   * **Detailed Operations** tab: Move lines showing source/destination locations, lot/serial numbers, expiration dates, and done quantities.
4. To use another location, contact, operation type or date, change it at the top of the transfer and save. The open products follow: stock reserved at the old source is released and reserved at the new one, and goods arrive at the new destination. Lines of one product that were split over several bins are joined when they end up at the same place. If something was already picked from the old source, remove its lines in **Detailed Operations** first.
5. Click **Validate** once quantities are verified to transition the transfer to **Done** and update warehouse on-hand quants immediately. On completed transfers, clicking **Return** offers a one-click **Return All** action to prefill all original quantities.

<a id="receive-less-than-planned"></a>
## Receiving Less Than Planned and Handling Backorders

1. On an open receipt in **Ready** status, switch to **Detailed Operations** and enter the actual quantity physically received (for example, `8` units out of `10` demanded).
2. Click **Validate**.
3. Depending on the operation type's **Create Backorder** setting:
   * **Ask**: Choose **Create Backorder** to generate a linked open transfer for the remaining `2` units, or **Close Remaining Demand** if no balance will arrive.
   * **Always**: Automatically creates the backorder transfer without prompting. A return has no backorder: it asks you to close the remaining demand, and you can return the rest later with a new return.
   * **Never**: Closes the transfer at the received count with no backorder.

In a warehouse that receives or ships in two or three steps, the next transfer can work with what the step before it finished. With `6` of `10` units received or picked, use **Check Availability** on the next transfer, validate the `6` and create a backorder. That backorder waits for the other `4`. While they are still on their way, the next transfer cannot close its remaining demand: finish or cancel the transfer that brings them first. Cancelling it also closes what waits for it.

<a id="physical-inventory-and-scrap"></a>
## Physical Inventory Counts and Scrap Orders

<a id="physical-stock-count"></a>
### Recording a Physical Stock Count
One person counts and another posts the correction: an **Inventory User** enters the counted quantity, and only an **Inventory Administrator** can apply it.

1. An Inventory User opens **Inventory → Operations → Physical Inventory**, opens the row of the product and location, enters the **Counted Quantity** (updating **Difference** live), and saves. For a location that was found empty, leave the quantity at zero and tick **Counted**.
2. An Inventory Administrator opens the same list with the **Counted** filter, reviews the difference, and clicks **Apply Count** on the row. If goods moved in or out after the count was entered, Apply Count refuses it: click **Clear Count** and count again.
3. An Inventory Administrator can also record a count in one step with **Inventory → Operations → Record Stock Count**, for example for a product that has no row in the location yet:
   * Select the **Location**, **Product**, optional **Lot/Serial Number**, and **Counted Quantity**.
   * Enter a descriptive **Adjustment Note** (for example, `Monthly Cycle Count`) and apply the count.
   * With packages or consignment stock, a count covers one package and one owner. If the location holds other packed or consigned goods of the product, the count is refused. Select the package and owner that you counted, or tick **Count Only the Selected Package and Owner** when you left the other goods out.
4. Inspect the updated **On Hand**, **Reserved**, and **Available** quantities per location and lot in **Physical Inventory**.

![Physical Inventory displays live On Hand, Reserved, and Available quantities per product, warehouse location, and lot.](../assets/user-manual/inventory/physical-inventory.webp)

<a id="scrap-orders"></a>
### Recording Damaged or Obsolete Stock (Scrap)
1. Open **Inventory → Operations → Scrap** (with **Draft** and **Done** icon filter cards at the top) and click **+ New**.
2. Choose the **Product** (ERPForAll fills the default **Unit** of measure automatically), enter the **Quantity** to scrap, and select the **Lot/Serial Number** (for tracked products) and source/scrap locations.
3. Click **Validate** to assign the scrap reference (`SP/...`) and move the scrapped quantity out of sellable stock into the virtual Scrap location.

<a id="manual-replenishment-buy"></a>
## Replenishment with Reordering Rules (Buy Route)

1. Open **Inventory → Operations → Replenishment** (or **More → Configuration → Replenishment**).
2. Review or create a reordering rule specifying **Product**, **Location**, **Min Quantity** and **Max Quantity** (make sure the product has an active Vendor Pricelist). A rule without a route buys. **On Hand** and **Forecast** include the shelves and bins below the location.
3. Click **Request Quotation** or **Order Once**. ERPForAll drafts a Request for Quotation for the quantity shown in **To Order**, or opens the rule's pending one:
   * When forecasted stock (on-hand + incoming − outgoing) drops below **Min Quantity**, **To Order** is the quantity required to restore stock to **Max Quantity**, rounded up to whole units of the **Multiple**.
   * If forecasted stock is already at or above **Min Quantity**, nothing is ordered unless you enter a quantity in **To Order Manual**. That quantity is ordered once and then cleared.
   * **Forecast** looks as many days ahead as **Replenishment horizon (days)** in the Inventory settings. When the goods of the rule's last order are due after that, the button opens this order instead of a second quotation. Enter a quantity in **To Order Manual** to order more.
4. Leave **Trigger** on **Auto** to have the quotation drafted for you. An hourly run handles every active rule that buys when **Forecast** is below **Min Quantity**. It leaves out products that are archived, cannot be purchased or do not track inventory. A quantity in **To Order Manual** above the minimum waits for the button. A buyer still reviews and confirms each quotation. Choose **Manual** for a rule that you order yourself, or **Snooze 7 Days** to pause it.
5. When the hourly run cannot order a rule, for example because the product has no vendor price, the rule shows the reason under **Not Ordered**. The filter with the same name lists these rules.

Without the **Purchase Stock** addon, and for a rule whose route does not buy, **Order Once** creates a receipt instead. It follows the receiving steps of the warehouse. The hourly run leaves these rules alone.

<a id="verify-stock-records"></a>
## Auditing Stock Position and Moves History

Open **Inventory → More → Reporting** to audit inventory balances and movement history:

* **Stock**: Read-only quant list showing **On Hand**, **Reserved**, and **Available** per location and lot.
* **Stock Report / Product Stock Position**: Hierarchical stock view grouped by warehouse zone and product.
* **Moves History**: Complete audit log of every stock move line with date, reference, product, lot/serial, source/destination locations, quantity, and status.
* **Moves Analysis & Returns**: Operational pivot/graph analytics and dedicated return transfer tracking.

![Moves History logs every validated receipt, delivery, cycle count, and scrap movement with full location and lot traceability.](../assets/user-manual/inventory/moves-history.webp)

<a id="failure-and-recovery"></a>
## Troubleshooting Warehouse Operations

* **Negative Stock Refused on Validation**: If a storage location forbids negative stock and insufficient free stock exists, ERPForAll halts **Validate** without moving stock. Adjust done quantities to available free stock or validate pending incoming receipts first.
* **Internal Transfers Not Visible**: Enable **Multiple locations** under **Inventory → Configuration → Settings** and save; ERPForAll automatically activates the **Internal Moves** operation type for your warehouse.
* **Stock Valuation Cost State Guard**: If **Reporting → Stock Valuation** reports a move without a published valuation, publish its cost state first before requesting stock value totals.

For a complete worked walkthrough covering lot receipt, expiration date, Landed Cost valuation, Quality Alert, cycle count, scrap, and Moves History reconciliation, see [Inventory Full-Cycle Example: Receive-to-Ship with Lots, QC, Landed Cost, and Count](inventory-full-cycle-example.md).
