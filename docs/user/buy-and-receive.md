---
schema: 1
id: user/buy-and-receive
title: "Purchasing, Receiving Goods, and Vendor Billing"
description: "Create requests for quotation, confirm and approve purchase orders, receive partial shipments with backorders, create 3-way matched vendor bills, and handle purchase returns."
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

# Purchasing, Receiving Goods, and Vendor Billing

This chapter covers the end-to-end **Procure-to-Pay** workflow in ERPForAll—from raising a Request for Quotation (RFQ) and confirming a Purchase Order to receiving partial warehouse deliveries with backorders, generating a 3-way matched Vendor Bill, and processing vendor returns.

<a id="before-starting"></a>
## Prerequisites and Roles

* **Purchase User**: Creates RFQs, manages product lines, and confirms orders within the company approval threshold.
* **Purchase Administrator**: Approves orders exceeding the double-approval threshold (**Approve Order**), locks/unlocks confirmed orders, and configures Purchase Settings.
* **Inventory User**: Validates incoming receipts and backorders under **Inventory → Operations → Receipts**.
* **Accounting User**: Creates draft vendor bills from confirmed purchase orders, sets the **Bill Date**, posts bills to the Purchase journal, and registers vendor payments.

<a id="request-quotation"></a>
## Creating a Request for Quotation (RFQ)

1. Clicking **Purchase** in the sidebar opens **Purchase Overview** (or open **Purchase → Orders → Requests for Quotation**). The top dashboard strip displays live icon counters for **RFQs**, **To Approve**, **Purchase Orders**, and **Waiting Bills** with an inline period selector—click any card to filter immediately. Click **+ New** to create an RFQ.
2. Select the **Vendor** (to browse your supplier directory directly, open **Purchase → Orders → Vendors**, which activates the **Vendors** filter chip by default) and check **Order Deadline**, **Expected Arrival**, **Currency**, and **Buyer**.
3. Under the **Products** tab, click **Add a line** and choose the product, **Quantity**, **Unit**, **Unit Price** (auto-filled when a Vendor Pricelist matches), and **Taxes**.
4. Click **Save**. ERPForAll assigns a purchase sequence number (for example, `PO00023`) and computes untaxed, tax, and grand totals.

<a id="confirm-and-approve"></a>
## Confirming and Approving the Purchase Order

1. Review vendor pricing and quantities on the RFQ and click **Confirm Order**.
2. If the order total is below the company approval threshold, it immediately becomes a **Purchase Order** and creates the incoming warehouse receipt (accessible from the **Receipt** smart button).
3. If the order reaches or exceeds your company's second-approval minimum (configured in **Purchase → Configuration → Settings**), the status moves to **To Approve** until a Purchase Administrator clicks **Approve Order**.

![A confirmed Purchase Order locks vendor and currency, displays its Purchase Order status, and links directly to the warehouse Receipt smart button.](../assets/user-manual/purchasing/confirmed-po.webp)

<a id="receive-goods"></a>
## Receiving Goods and Handling Partial Backorders

When goods arrive at the receiving dock:

1. Click the **Receipt** smart button on the confirmed Purchase Order (or open **Inventory → Operations → Receipts** and match **Source Document** to your PO number).
2. Under **Detailed Operations**, update the **Quantity / Done** count to match the physical delivery (for example, entering `6` when `10` units were ordered).
3. Click **Validate**.
4. When received quantity is less than planned demand, the **Remaining demand** dialog prompts you to:
   * **Create Backorder**: Generates a linked open receipt for the remaining `4` units (`Back Order of Main/IN/...`).
   * **Close Remaining Demand / No Backorder**: Closes the receipt at `6` units without expecting further delivery.
5. Return to the Purchase Order: **Received Qty** reflects `6`, and once the backorder receipt is validated for the remaining `4` units, **Received Qty** updates to `10` and the billing status becomes **Waiting Bills**.

![When receiving fewer items than ordered, the Remaining demand dialog lets you create a linked backorder receipt for the balance.](../assets/user-manual/purchasing/backorder-dialog.webp)

<a id="vendor-billing"></a>
## Creating and Verifying the Vendor Bill (3-Way Match)

1. On the confirmed Purchase Order with received quantities, click **Create Bill** (requires both Purchase and Accounting access rights).
2. ERPForAll opens a draft Vendor Bill populated with the received quantities, agreed PO prices, purchase taxes, an automatic default **Bill Date**, and **Purchase Match** status (showing **Matched** when ordered, received, and billed quantities align under 3-Way Matching).
3. Verify the vendor's **Bill Date** and invoice reference number, review line amounts against the physical supplier invoice, and click **Confirm** to post the bill (`BILL/...`).
4. Click **Register Payment** to settle the bill and move its status to **PAID**. Back on the PO, **Billed Qty** updates and status becomes **Fully Billed**.

![A Vendor Bill drafted from a Purchase Order verifies ordered, received, and billed quantities with Purchase Match: Matched.](../assets/user-manual/purchasing/vendor-bill-3way-match.webp)

<a id="purchase-returns"></a>
## Returning Goods to a Vendor

If received goods are damaged or rejected after validation:

1. Open the completed **Receipt** (`Done`) from the Purchase Order's **Receipt** smart button and click **Return**.
2. ERPForAll creates a reverse outgoing transfer (`Return of Main/IN/...` from `Main/Stock` to `Vendors`).
3. Click **Return All** to fill all received quantities at once, or enter a partial return **Demand** quantity on the move line (for example, `1` unit), then click **Confirm** and **Validate** to ship the returned items out of stock.
4. Record a matching **Vendor Refund / Credit Note** in Accounting if the vendor bill was already posted.

<a id="handle-failure"></a>
## Troubleshooting Purchasing & Receipts

* **Adjusting Vendor Invoice Date**: Although **Create Bill** pre-populates **Bill Date** automatically, always adjust it to match the vendor's physical invoice date before clicking **Confirm** so aging and tax periods stay accurate.
* **Warehouse Configuration Error on PO Confirmation**: Ensure the company has an active warehouse with a valid incoming operation type configured under **Inventory → Configuration → Warehouses** and **Operation Types**.
* **Short-Receipt Billing**: When **Received Quantities** control is enabled, ERPForAll bills only the quantities actually validated on warehouse receipts. Validate pending backorders before billing the remainder.

For a complete worked walkthrough from Blanket Agreement and Alternative RFQs through backorders, 3-way billing, payment, and returns, see [Purchasing Full-Cycle Example: Procure-to-Pay End-to-End](purchasing-full-cycle-example.md).
