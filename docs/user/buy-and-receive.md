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
* **Accounting User** can use **Create Bill**, **Bill Remaining** and **Register Deposit** on confirmed orders they can read, set the **Bill Date**, post bills and register vendor payments. These actions do not grant permission to edit an order.

<a id="request-quotation"></a>
## Creating a Request for Quotation (RFQ)

1. Clicking **Purchase** in the sidebar opens **Purchase Overview** (or open **Purchase → Orders → Requests for Quotation**). The top dashboard strip displays live icon counters for **RFQs**, **To Approve**, **Purchase Orders**, and **Waiting Bills** with an inline period selector—click any card to filter immediately. Click **+ New** to create an RFQ.
2. Select the **Vendor** (to browse your supplier directory directly, open **Purchase → Orders → Vendors**, which activates the **Vendors** filter chip by default) and check **Order Deadline**, **Expected Arrival**, **Currency**, and **Buyer**.
3. Under the **Products** tab, click **Add a line** and choose the product, **Quantity**, **Unit**, **Unit Price** (auto-filled when a Vendor Pricelist matches), and **Taxes**.
4. Click **Save**. ERPForAll assigns a purchase sequence number (for example, `PO00023`) and computes untaxed, tax, and grand totals.
5. Click **Send by Email** to send the request to the vendor with its PDF. Check the address and the text first. A confirmed order can be sent the same way.

<a id="confirm-and-approve"></a>
## Confirming and Approving the Purchase Order

1. Review vendor pricing and quantities on the RFQ and click **Confirm Order**.
2. If the order total is below the company approval threshold, it immediately becomes a **Purchase Order** and creates the incoming warehouse receipt (accessible from the **Receipt** smart button).
3. If the order reaches or exceeds your company's second-approval minimum (configured in **Purchase → Configuration → Settings**), the status moves to **To Approve** until a Purchase Administrator clicks **Approve Order**.

![A confirmed Purchase Order locks vendor and currency, displays its Purchase Order status, and links directly to the warehouse Receipt smart button.](../assets/user-manual/purchasing/confirmed-po.webp)

<a id="receive-goods"></a>
## Receiving Goods and Handling Partial Backorders

To have the vendor reminded, tick **Ask Confirmation** under **Other Info** on the order and set **Days Before Receipt**. Once the order is confirmed, ERPForAll emails the vendor once when that day comes, unless the goods are already in. **Reminder** sends it at once. The vendor needs an email address.

When the vendor agrees on another day, change **Expected Arrival** on the order line. The open receipt moves with it, and the vendor's **On-Time Delivery** rate counts against the new day.

When goods arrive at the receiving dock:

1. Click the **Receipt** smart button on the confirmed Purchase Order (or open **Inventory → Operations → Receipts** and match **Source Document** to your PO number).
2. Under **Detailed Operations**, update the **Quantity / Done** count to match the physical delivery (for example, entering `6` when `10` units were ordered).
3. Click **Validate**.
4. When received quantity is less than planned demand, the **Remaining demand** dialog prompts you to:
   * **Create Backorder**: Generates a linked open receipt for the remaining `4` units (`Back Order of Main/IN/...`).
   * **Close Remaining Demand / No Backorder**: Closes the receipt at `6` units without expecting further delivery.

   When your warehouse receives in two or three steps, you can put the `6` units away at once. The transfer to stock keeps the other `4` open until they arrive.
5. Return to the Purchase Order: **Received Qty** reflects `6`, and once the backorder receipt is validated for the remaining `4` units, **Received Qty** updates to `10` and the billing status becomes **Waiting Bills**.

![When receiving fewer items than ordered, the Remaining demand dialog lets you create a linked backorder receipt for the balance.](../assets/user-manual/purchasing/backorder-dialog.webp)

<a id="vendor-billing"></a>
## Creating and Verifying the Vendor Bill (3-Way Match)

1. On the confirmed Purchase Order with received quantities, click **Create Bill**.
2. ERPForAll opens a draft Vendor Bill populated with the received quantities, agreed PO prices, purchase taxes, an automatic default **Bill Date**, and **Purchase Match** status (showing **Matched** when ordered, received, and billed quantities align under 3-Way Matching).
3. Enter the **Vendor Invoice Number** and the **Bill Date** printed on the vendor's invoice, review line amounts against the physical supplier invoice, and click **Confirm** to post the bill (`BILL/...`).
4. Click **Register Payment** to settle the bill and move its status to **PAID**. Back on the PO, **Billed Qty** updates and status becomes **Fully Billed**.

![A Vendor Bill drafted from a Purchase Order verifies ordered, received, and billed quantities with Purchase Match: Matched.](../assets/user-manual/purchasing/vendor-bill-3way-match.webp)

<a id="purchase-returns"></a>
## Returning Goods to a Vendor

If received goods are damaged or rejected after validation:

1. Open the completed **Receipt** (`Done`) from the Purchase Order's **Receipt** smart button and click **Return**.
2. ERPForAll creates a reverse outgoing transfer (`Return of Main/IN/...` from `Main/Stock` to `Vendors`).
3. Click **Return All** to fill all received quantities at once, or enter a partial return **Demand** quantity on the move line (for example, `1` unit), then click **Confirm** and **Validate** to ship the returned items out of stock.
4. If the vendor bill was already posted, open it, click **Credit Note** and choose **Partial Refund**. Keep only the returned units and click **Confirm**. A refund typed under **Vendors → Refunds** is not linked to the order, so the order stays at **Waiting Bills**.

<a id="handle-failure"></a>
## Troubleshooting Purchasing & Receipts

* **Adjusting Vendor Invoice Date**: Although **Create Bill** pre-populates **Bill Date** automatically, always adjust it to match the vendor's physical invoice date before clicking **Confirm** so aging and tax periods stay accurate.
* **Warehouse Configuration Error on PO Confirmation**: Ensure the company has an active warehouse with a valid incoming operation type configured under **Inventory → Configuration → Warehouses** and **Operation Types**.
* **Changing the Quantity of a Confirmed Order**: Change the quantity on the order line and save. The open **Receipt** follows; if it is already done, ERPForAll creates another one for the extra units. Order other products on a new request for quotation.
* **Receipt Cancelled by Mistake**: Click **Create Receipt** on the confirmed order to receive the goods that are neither received nor on an open receipt. After **Cancel** and **Set to Draft**, confirming the order again creates a new receipt.
* **Vendor's Order Number**: You can still update **Vendor Reference** after confirmation while the order is unlocked. Choose payment terms before confirmation.
* **One Line Billed Too High**: The other lines can still be billed with **Bill Remaining**. Correct the draft bill, or use **Credit Note** on the posted one, for the units above the receipt.
* **One Vendor Invoice for Several Orders**. Save a draft vendor bill with the vendor and the original invoice number. Before posting, click **Add Purchase Order Lines**, choose a confirmed order with quantities left to bill and click **Add Lines**. Repeat for each order with the same vendor, company, currency and payment terms. Each item keeps its order link and taxes. Adding the same linked order again leaves the bill unchanged. Manual items stay on the bill, so enter only extra charges by hand. For an order with an open advance, create a separate bill from the order to deduct it.
* **Short-Receipt Billing**: When **Received Quantities** control is enabled, ERPForAll bills only the quantities actually validated on warehouse receipts. Validate pending backorders before billing the remainder.

For a complete worked walkthrough from Blanket Agreement and Alternative RFQs through backorders, 3-way billing, payment, and returns, see [Purchasing Full-Cycle Example: Procure-to-Pay End-to-End](purchasing-full-cycle-example.md).
