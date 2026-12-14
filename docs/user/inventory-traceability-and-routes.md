---
schema: 1
id: user/inventory-traceability-and-routes
title: "Lots, Serials, Expiry Dates, Multi-Step Routes, and Landed Costs"
description: "Enable advanced warehouse settings, track lots, unique serial numbers, and expiration dates, configure storage locations, putaway rules, and routes, and allocate Landed Costs to stock valuation."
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

# Lots, Serials, Expiry Dates, Multi-Step Routes, and Landed Costs

Advanced warehouses require batch and serial traceability, shelf-life monitoring, multi-location putaway rules, and accurate landed-cost capitalization for freight and customs duties.

<a id="enable-inventory-features"></a>
## Enabling Traceability, Locations, Packages, and Routes

1. Open **Inventory → More → Configuration → Settings** (requires Inventory Administrator / Settings Administration access).
2. Enable the warehouse capabilities you need:
   * **Company-wide lot tracking** (Traceability): Unlocks **Products → Lots/Serial Numbers** and lot/serial entry on transfers.
   * **Packages**: Unlocks **Products → Packages** and **Configuration → Package Types** for pallet and carton handling.
   * **Multiple locations**: Unlocks **Configuration → Locations**, **Storage Categories**, and **Putaway Rules**.
   * **Advanced routes**: Unlocks **Configuration → Routes** and **Rules** for multi-step receiving, delivery, and Make-to-Order (MTO) flows.
3. Click **Save** and reload the page so the newly unlocked configuration menus appear under **Inventory → Products** and **Inventory → More → Configuration**.

![Inventory Settings toggles unlock Lot & Serial Traceability, Packages, Multiple Locations, Advanced Routes, and Valuation controls.](../assets/user-manual/inventory/inventory-settings.webp)

<a id="lots-serials-expiry"></a>
## Tracking Lots, Serial Numbers, and Expiration Dates

1. **Enable Tracking on a Product**: Open a storable product → **Inventory** tab → set **Traceability** to **By Lots** (batch quantity) or **By Unique Serial Number** (one unit per serial). For perishable or regulated goods, enable **Expiration Date** and set the shelf-life duration (for example, `365` days).
2. **Receive with Lot & Expiration**:
   * Open an incoming Receipt (**Inventory → Operations → Receipts**) and switch to the **Detailed Operations** tab.
   * Enter or select the **Lot/Serial Number** (for example, `LOT-UM-QA-01`), verify the auto-calculated **Expiration Date**, enter the received **Quantity**, and click **Validate**.
3. **Audit Lot Inventory**: Open **Inventory → Products → Lots/Serial Numbers** to view every active lot/serial, its current location, on-hand quantity, and expiration/alert dates. Outbound deliveries reserve tracked stock automatically using FIFO/removal strategies.

![Lots and Serial Numbers lists every tracked batch alongside its product, on-hand stock, and expiration dates.](../assets/user-manual/inventory/lots-serials.webp)

![Detailed Operations on a validated receipt captures the exact Lot/Serial Number and Expiration Date for every received line.](../assets/user-manual/inventory/receipt-lot-expiry.webp)

<a id="locations-routes-putaway"></a>
## Locations, Storage Categories, Putaway Rules, and Routes

Under **Inventory → More → Configuration**:

* **Locations**: Define physical storage zones (such as Receiving Dock, Cold Storage, Aisle A, Packing Zone) as child locations under your warehouse stock location.
* **Storage Categories & Putaway Rules**: Restrict maximum weight or package capacity per storage category and automatically direct incoming products to their optimal bin/aisle on arrival.
* **Routes & Rules**: Configure pull and push rules across locations (for example, *Buy*, *Replenish on Order (MTO)*, or multi-step *Input → Quality → Stock* and *Pick → Pack → Ship*).

![Routes define how products move between suppliers, warehouse zones, and customers.](../assets/user-manual/inventory/routes-config.webp)

<a id="landed-costs"></a>
## Allocating Landed Costs to Stock Valuation

When inbound freight, insurance, or customs duties must be capitalized into inventory cost rather than expensed immediately:

1. Ensure the incoming stock Receipt is validated (**Done**) and that you have a service product configured as a Landed Cost service (for example, *Inbound Freight & Customs*).
2. Open **Inventory → Operations → Landed Costs** and click **New**.
3. Fill the header (**Date**, **Account Journal**, and **Transfers** selecting one or more validated incoming receipts).
4. On the **Additional Costs** tab, add each cost line with **Product**, **Description**, **Account**, **Split Method** (*Equal*, *By Quantity*, *By Current Cost*, *By Weight*, or *By Volume*), and **Cost** amount (for example, `$100.00`).
5. Click **Compute** and switch to the **Valuation Adjustments** tab to verify each product's **Former Cost**, **Additional Landed Cost**, and **New Cost** (for example, `$500.00 + $100.00 = $600.00`).
6. Click **Validate**. The Landed Cost moves to **Posted** and adjusts inventory valuation accordingly.

![A posted Landed Cost shows the exact Former Cost, Additional Landed Cost, and New Cost breakdown under Valuation Adjustments.](../assets/user-manual/inventory/landed-cost-valuation.webp)

<a id="troubleshooting"></a>
## Troubleshooting Traceability, Routes, and Valuation

* **Lot/Serial Field Missing on Transfers**: Confirm **Company-wide lot tracking** is enabled in **Inventory Settings** and that the product's **Traceability** is set to *By Lots* or *By Unique Serial Number*.
* **Landed Cost Valuation Adjustments Empty**: Ensure the linked Transfer is in **Done** status and contains storable products before clicking **Compute**.
* **Stock Valuation Report Requires Published Cost State**: If **Reporting → Stock Valuation** reports an unpublished cost state on a stock line, ensure product standard/average costs are published and accounted for before re-opening the report.
