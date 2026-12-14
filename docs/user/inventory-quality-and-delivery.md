---
schema: 1
id: user/inventory-quality-and-delivery
title: "Quality Control, Fleet Vehicles, Delivery Carriers, and Barcodes"
description: "Configure Quality Control Points and Teams, manage Quality Checks and Quality Alerts, maintain Fleet Vehicles and delivery shipping options, and use barcodes in warehouse workflows."
audience: "functional"
kind: "task"
module: "quality_control"
version: "next"
lang: "en"
models: []
rpc: []
spec_ids: []
---
<!-- SPDX-License-Identifier: MIT OR Apache-2.0 -->

# Quality Control, Fleet Vehicles, Delivery Carriers, and Barcodes

ERPForAll integrates **Quality Control**, **Fleet Vehicle** management, **Delivery Carriers**, and **Barcode** nomenclature directly into **Inventory** so inspection, shipping, and scanning stay tightly coupled to stock operations.

<a id="quality-control-setup"></a>
## Setting Up Quality Teams and Control Points

1. **Quality Teams** (**Inventory → More → Configuration → Quality Teams**): Create responsible QA teams (for example, *Main Quality Team*) to own inspection checks and corrective alerts.
2. **Quality Control Points (QCP)** (**Inventory → More → Configuration → Quality Control Points**): Define automated inspection triggers by selecting:
   * **Products** or **Product Categories** to inspect.
   * **Operation Types** (for example, *Receiving* or *Deliveries*) where checks trigger automatically.
   * **Control Type**: *Pass - Fail*, *Instructions*, or *Measure* (with tolerance thresholds).
   * **Team** and inspection instructions.

<a id="quality-checks-and-alerts"></a>
## Running Quality Checks and Managing Quality Alerts

<a id="quality-checks"></a>
### Quality Checks
1. Open **Inventory → Operations → Quality Checks**. The top dashboard strip displays color-coded icon cards for **To Do**, **Passed**, and **Failed** inspections—click any card to filter immediately.
2. Open a check (for example, `QC-2026-0003`) to review the linked product, transfer/picking reference, lot, and inspection instructions, then click **Pass** or **Fail** to record the inspection outcome.

![Quality Checks lists every scheduled and completed warehouse inspection together with its product, team, and status.](../assets/user-manual/inventory/quality-checks.webp)

<a id="quality-alerts"></a>
### Quality Alerts
When a defect, supplier non-conformance, or packaging damage is discovered:

1. Open **Inventory → Operations → Quality Alerts** and click **New**.
2. Enter a clear title, select the affected **Product**, optional **Lot/Serial**, **Quality Team**, **Priority**, and root-cause / corrective-action notes.
3. Move the alert through its lifecycle: **New** → **Confirmed** → **Mark Solved** (**Solved**) once containment and corrective actions are verified.

![A Quality Alert tracks product defects, assigned QA team, priority, and resolution stages through to Solved.](../assets/user-manual/inventory/quality-alert.webp)

<a id="fleet-and-delivery"></a>
## Managing Fleet Vehicles and Delivery Carriers

* **Vehicle Categories & Fleet Vehicles** (**Inventory → More → Configuration → Vehicle Categories** and **Fleet Vehicles**): Maintain your internal delivery fleet (for example, *Delivery Van 01*), registration plate, driver assignment, capacity, and vehicle category for dispatch planning.
* **Delivery Carriers & Shipping Settings** (**Inventory → More → Configuration → Settings**): Enable shipping/carrier options to attach delivery methods and shipping cost calculations to sales orders and outgoing deliveries.

<a id="warehouse-barcodes"></a>
## Using Barcodes and GS1 Nomenclature

* Assign unique barcodes on each product under **Products → General Information → Barcode**.
* Configure barcode parsing rules (including GS1 application identifiers for GTIN, lot, and expiry) under **Settings → Reference Data → Barcode rules**.
* To include machine-readable barcodes on printed transfer slips, invoices, or custom documents, see [Barcodes in Printed Reports](report-barcodes.md).

<a id="troubleshooting"></a>
## Troubleshooting Quality & Delivery Operations

* **Quality Check Not Triggering on Receipt**: Verify the **Quality Control Point** is active and matches both the product/category and the exact **Operation Type** (e.g., *Receiving*) on the transfer.
* **Logging Defects After a Failed Check**: When a check is marked **Fail**, create a linked **Quality Alert** under **Inventory → Operations → Quality Alerts** to assign root-cause investigation and corrective follow-up to the responsible QA team.
