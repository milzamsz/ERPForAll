---
schema: 1
id: user/sales-full-cycle-example
title: "Sales Full-Cycle Example: Order-to-Cash End-to-End"
description: "Follow one complete Sales transaction from wholesale Quotation through Sales Order confirmation, warehouse delivery, invoicing, payment settlement, customer return, and partial credit note."
audience: "functional"
kind: "tutorial"
module: "sale"
version: "next"
lang: "en"
models: []
rpc: []
spec_ids: []
---
<!-- SPDX-License-Identifier: MIT OR Apache-2.0 -->

# Sales Full-Cycle Example: Order-to-Cash End-to-End

This worked walkthrough follows a single real-world customer order across **Sales**, **Inventory**, and **Accounting** so your team can verify every status transition, stock deduction, invoice posting, payment settlement, and return credit note end to end.

<a id="scenario-overview"></a>
## Business Scenario and Starting Data

| Parameter | Worked Example Value |
| --- | --- |
| **Customer** | `PT Sumber Makmur Sejahtera` |
| **Pricelist** | `Harga Grosir` (Wholesale tier) |
| **Main Product** | `Meja Kerja (Kayu Jati)` — Storable Goods, Cost `$300.00`, List/Pricelist Price `$450.00` |
| **Quantity & Discount** | `3` Units with `5%` approved volume discount (`$427.50/unit`, Subtotal `$1,282.50`, Margin `$382.50 / 29.82%`) |
| **Optional Cross-Sell** | `Kursi Kantor Ergonomis` added on the **Optional Products** tab |
| **Return & Refund Case** | Customer later returns `1` unit (`$427.50`) after full payment, settled with a partial Credit Note |

<a id="step-1-quotation"></a>
## Step 1: Prepare the Draft Quotation (`S00021`)

1. Open **Sales → Orders → Quotations** and click **New**.
2. Select **Customer**: `PT Sumber Makmur Sejahtera`. Billing/shipping addresses, salesperson, and sales team populate automatically.
3. Choose **Pricelist**: `Harga Grosir`.
4. On the **Order Lines** tab, click **Add a line**, choose `Meja Kerja (Kayu Jati)`, enter **Quantity** `3`, verify **Unit Price** `$450.00`, and enter **Discount (%)** `5`.
   * Check the live totals at the bottom right: **Untaxed / Total = `$1,282.50`** and **Margin = `$382.50 (29.82%)`**.
5. Switch to the **Optional Products** tab and add `Kursi Kantor Ergonomis` so the customer can optionally include chairs.
6. Click **Save**. ERPForAll assigns reference **`S00021`** in **Quotation** status.

![Draft Quotation S00021 showing Harga Grosir pricelist, 3 units at 5% discount ($1,282.50), live margin ($382.50 / 29.82%), and Optional Products tab.](../assets/user-manual/sales/quotation-draft.webp)

<a id="step-2-confirm-order"></a>
## Step 2: Confirm the Quotation into a Sales Order

1. Once the customer approves the quote, click **Confirm** on `S00021`.
2. Verify the immediate outcomes:
   * Document status changes from **Quotation** to **Sales Order** (keeping number `S00021`).
   * Customer, company, and pricelist lock against accidental changes.
   * ERPForAll automatically creates outgoing Delivery Order **`Main/OUT/00023`** (`Main/Stock → Customers`, Demand `3`) and reveals the **`1 Delivery`** smart button and **`Create Invoice`** action.

![Confirmed Sales Order S00021 with the 1 Delivery smart button and Create Invoice action ready.](../assets/user-manual/sales/sales-order-confirmed.webp)

<a id="step-3-deliver-goods"></a>
## Step 3: Validate the Warehouse Delivery (`Main/OUT/00023`)

1. Click **`1 Delivery`** on `S00021` (or open **Inventory → Operations → Deliveries → `Main/OUT/00023`**).
2. Confirm that `3` units of `Meja Kerja (Kayu Jati)` are reserved in **Ready** status (`Main/Stock → Customers`).
3. Click **Validate**.
   * Delivery `Main/OUT/00023` transitions to **Done**.
   * Warehouse **On Hand** stock decreases by **`3` units**.
4. Return to `S00021` via the breadcrumb: the order line now shows **Delivered Qty = `3`**.

![Validated Delivery Order Main/OUT/00023 in Done status confirming 3 units shipped to the customer.](../assets/user-manual/sales/delivery-done.webp)

<a id="step-4-create-invoice"></a>
## Step 4: Invoice the Sales Order (`INV/2026/00026`)

1. On `S00021`, click **Create Invoice**.
2. In the **Create Invoice** wizard, review the billing modes:
   * **Regular Invoice** (selected for this example — bills all `3` delivered units for `$1,282.50`).
   * **Down Payment (percentage)** or **Down Payment (fixed amount)** (useful when collecting an upfront deposit before shipping).
3. Click **Create Draft Invoice**, review the generated lines and totals (`$1,282.50`), and click **Confirm** to post **`INV/2026/00026`**.
   * Accounting posts **Debit Accounts Receivable `$1,282.50`** / **Credit Sales Revenue `$1,282.50`**.

![Create Invoice wizard on S00021 offering Regular Invoice and percentage or fixed-amount Down Payment options.](../assets/user-manual/sales/create-invoice-wizard.webp)

<a id="step-5-register-payment"></a>
## Step 5: Register Customer Payment (`PBNK1/2026/00031`)

1. On posted invoice **`INV/2026/00026`**, click **Register Payment**.
2. Select **Journal**: `Main Bank`, verify **Amount**: `$1,282.50`, and click **Pay**.
3. Verify the settled invoice:
   * Status badge updates to **PAID** with **Amount Due = `$0.00`**.
   * Smart buttons link directly to **`1 Sales Orders`** (`S00021`) and **`1 Payments`** (`PBNK1/2026/00031`).
   * Accounting posts **Debit Outstanding Receipts `$1,282.50`** / **Credit Accounts Receivable `$1,282.50`**. The amount moves to `Main Bank` when you [match the payment with its bank statement line](accounting-bank-reconciliation.md).

![Settled Customer Invoice INV/2026/00026 displaying PAID status, $0.00 Amount Due, and smart buttons to S00021 and payment PBNK1/2026/00031.](../assets/user-manual/sales/invoice-paid-linked-so.webp)

<a id="step-6-return-and-credit-note"></a>
## Step 6: Handle a Customer Return and Partial Credit Note

Suppose the customer returns `1` table (`$427.50`) after delivery and payment:

1. **Physical Return (`Main/IN/00025`)**:
   * Open completed Delivery `Main/OUT/00023` and click **Return**.
   * ERPForAll opens Draft return receipt **`Main/IN/00025`** (`Customers → Main/Stock`).
   * Set the return move line **Demand** to **`1`**, click **Confirm**, and click **Validate** to return `1` unit into `Main/Stock`.
2. **Financial Refund (`RINV/2026/00004`)**:
   * Open posted invoice `INV/2026/00026` and click **Credit Note**.
   * Choose partial refund, enter the return reason, adjust the Credit Note quantity to **`1`** unit (`$427.50`), and click **Confirm** to post **`RINV/2026/00004`**.
   * Register the outgoing refund payment (or keep the credit open to offset the customer's next invoice).

<a id="full-cycle-audit-table"></a>
## End-to-End Document Chain and Financial/Stock Impact

| Stage | Document Ref | Module | Stock Delta (`Main/Stock`) | Accounting Impact |
| --- | --- | --- | --- | --- |
| 1. Quotation | `S00021` (Draft) | Sales | `0` | None |
| 2. Confirm Order | `S00021` (Sales Order) | Sales | `0` (`3` reserved) | None |
| 3. Delivery | `Main/OUT/00023` (Done) | Inventory | **`-3` units** | Inventory / COGS outflow |
| 4. Invoice | `INV/2026/00026` (Posted) | Accounting | `0` | Dr Receivable `$1,282.50` / Cr Revenue `$1,282.50` |
| 5. Payment | `PBNK1/2026/00031` (Paid) | Accounting | `0` | Dr Outstanding Receipts `$1,282.50` / Cr Receivable `$1,282.50` |
| 6a. Return Receipt | `Main/IN/00025` (Done) | Inventory | **`+1` unit** | Inventory / COGS reversal |
| 6b. Partial Credit Note | `RINV/2026/00004` (Posted) | Accounting | `0` | Dr Revenue `$427.50` / Cr Receivable `$427.50` |
| **Net Final Position** | — | **All** | **`-2` units sold** | **Net Revenue `$855.00`, `$427.50` credit/refund** |

The order stays **Fully Invoiced**. With billing on ordered quantities, a physical return alone
does not issue a credit. Once the returned unit is credited it is no longer due on a new invoice.
If a replacement is delivered, that unit becomes billable again.

Verify the final commercial results under **Sales → Reporting → Sales Report** and **Sales Pivot & Graph**, and confirm the posted ledger entries in **Accounting → More → Reporting → Profit and Loss** and **Partner Ledger**.

![Sales Report confirms S00021 revenue rolled up under PT Sumber Makmur Sejahtera with drill-down and export.](../assets/user-manual/sales/sales-report.webp)
