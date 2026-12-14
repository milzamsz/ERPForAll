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

* **Inventory User**: Processes receipts, deliveries, stock counts, scrap orders, and views stock reports.
* **Inventory Administrator**: Configures Inventory Settings, Operation Types, Locations, Routes, Rules, Putaway Rules, Storage Categories, Package Types, Quality Control Points, and Landed Costs.
* **Replenishment (Buy Route)**: Generating draft RFQs from reordering rules requires the **Purchase Stock** addon and Purchase User access.

<a id="choose-transfer-and-track-lots"></a>
## Opening Transfers from the Inventory Overview

1. Open **Inventory** to view the **Overview** dashboard (each operation card also offers **Open Warehouse** to inspect warehouse settings directly, and administrators can manage warehouses under **Inventory → Configuration → Warehouses**).
2. Click **To Process** on any operation type card (such as **Receiving**, **Deliveries**, or **Internal Transfers**—note that enabling **Multiple locations** automatically activates **Internal Moves**), or open **Inventory → Operations → Receipts / Deliveries / All Transfers**. The transfer list displays a single-row KPI strip (**Ready**, **Waiting**, **Draft**, **Done**) with icons for one-click filtering.
3. Open a transfer in **Ready** status and review:
   * **Operations** tab: Planned products, initial demand, and units of measure.
   * **Detailed Operations** tab: Move lines showing source/destination locations, lot/serial numbers, expiration dates, and done quantities.
4. Click **Validate** once quantities are verified to transition the transfer to **Done** and update warehouse on-hand quants immediately. On completed transfers, clicking **Return** offers a one-click **Return All** action to prefill all original quantities.

<a id="receive-less-than-planned"></a>
## Receiving Less Than Planned and Handling Backorders

1. On an open receipt in **Ready** status, switch to **Detailed Operations** and enter the actual quantity physically received (for example, `8` units out of `10` demanded).
2. Click **Validate**.
3. Depending on the operation type's **Create Backorder** setting:
   * **Ask**: Choose **Create Backorder** to generate a linked open transfer for the remaining `2` units, or **Close Remaining Demand** if no balance will arrive.
   * **Always**: Automatically creates the backorder transfer without prompting.
   * **Never**: Closes the transfer at the received count with no backorder.

<a id="physical-inventory-and-scrap"></a>
## Physical Inventory Counts and Scrap Orders

<a id="physical-stock-count"></a>
### Recording a Physical Stock Count
1. Open **Inventory → Operations → Record Stock Count** (guided cycle-count wizard) to adjust stock quantities:
   * Select the **Location**, **Product**, optional **Lot/Serial Number**, and **Counted Quantity**.
   * Enter a descriptive **Adjustment Note** (for example, `Monthly Cycle Count`) and apply the count.
2. Alternatively, open **Inventory → Operations → Physical Inventory**, open any quant row, enter the **Counted Quantity** (updating **Difference** live), and click **Apply Count** directly. Inspect updated **On Hand**, **Reserved**, and **Available** quantities per location and lot.

![Physical Inventory displays live On Hand, Reserved, and Available quantities per product, warehouse location, and lot.](../assets/user-manual/inventory/physical-inventory.webp)

<a id="scrap-orders"></a>
### Recording Damaged or Obsolete Stock (Scrap)
1. Open **Inventory → Operations → Scrap** (with **Draft** and **Done** icon filter cards at the top) and click **+ New**.
2. Choose the **Product** (ERPForAll fills the default **Unit** of measure automatically), enter the **Quantity** to scrap, and select the **Lot/Serial Number** (for tracked products) and source/scrap locations.
3. Click **Validate** to assign the scrap reference (`SP/...`) and move the scrapped quantity out of sellable stock into the virtual Scrap location.

<a id="manual-replenishment-buy"></a>
## Replenishment with Reordering Rules (Buy Route)

1. Open **Inventory → Operations → Replenishment** (or **More → Configuration → Replenishment**).
2. Review or create a reordering rule specifying **Product**, **Location**, **Min Quantity**, **Max Quantity**, and the **Buy** route (make sure the product has an active Vendor Pricelist).
3. Click **Request Quotation** (or let scheduled replenishment evaluate forecasted stock):
   * When forecasted stock (on-hand + incoming − outgoing) drops below **Min Quantity**, ERPForAll drafts a Request for Quotation for the quantity required to restore stock to **Max Quantity**.
   * If forecasted stock is already at or above **Min Quantity**, ERPForAll avoids unnecessary duplicate RFQs unless you specify a manual override quantity.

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
