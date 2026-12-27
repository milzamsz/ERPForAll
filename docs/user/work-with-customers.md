---
schema: 1
id: user/work-with-customers
title: "Sales Quotations, Order Fulfillment, Invoicing, and Returns"
description: "Prepare quotations with pricelists, templates, and optional products, confirm sales orders, deliver goods with FIFO stock reservation, invoice via regular or down-payment flows, and handle returns."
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

# Sales Quotations, Order Fulfillment, Invoicing, and Returns

The **Sales** application manages the complete **Order-to-Cash** cycle: building accurate customer quotations with pricelists, discounts, margins, and optional products, confirming sales orders into warehouse deliveries, issuing regular or down-payment invoices, and handling customer returns and credit notes.

<a id="before-starting"></a>
## Prerequisites and User Roles

* **Sales User (Own Documents / All Documents)**: Prepares quotations, edits draft order lines, and confirms sales orders.
* **Sales Administrator**: Configures Sales Settings, Quotation Templates, Pricelists, Discounts & Loyalty, Sales Teams, and locks/unlocks confirmed orders.
* **Inventory User**: Validates outgoing Delivery Orders and customer return pickings.
* **Accounting User** can open confirmed orders under **Accounting → Customers → Sales Orders**, create invoices and down payments, post customer invoices, register payments and issue credit notes. Editing sales terms or reading restricted costs requires the corresponding Sales permissions.

<a id="create-quote"></a>
## Creating a Quotation with Pricelists, Templates, and Optional Products

1. Clicking **Sales** in the sidebar opens **Sales Overview** (sales teams and active pipeline snapshot). To manage quotes directly, navigate to **Sales → Orders → Quotations** (or click **New Quotation** from a CRM opportunity; see [CRM Leads, Pipeline & Forecasting](crm-leads-and-pipeline.md)). The top dashboard strip displays live icon cards for **Quotations**, **Sales Orders**, and **To Invoice** alongside the inline period selector (`Last 7 days`, `This month`, etc.)—click any card to filter the table instantly. Click **+ New** to start a new quote.
2. Select the **Customer**. ERPForAll fills **Invoice Address**, **Delivery Address**, **Salesperson**, and **Sales Team** automatically.
3. Choose a **Pricelist** (for example, *Harga Grosir* or *Harga Rupiah*) and optionally apply a **Quotation Template** (configured under **Sales → Configuration → Quotation Templates**) to pre-populate recurring bundles and optional add-ons.
4. Under **Order Lines**, click **Add a line** (always pick an existing product from the dropdown list):
   * Set **Quantity**, verify **Unit Price** from the pricelist, and apply **Discount (%)** if approved (for example, `5%`).
   * Review live **Subtotal**, **Tax**, **Total**, and **Margin** (`$382.50 / 29.82%`).
5. Optionally switch to the **Optional Products** tab to recommend cross-sell items alongside the quote.
6. Click **Save**. ERPForAll assigns a quotation number (for example, `S00021`). You can click **Send by Email** (with **Preview PDF**) to email the formatted quotation directly to the customer. If you already sent the quotation outside ERPForAll, choose **Mark as Sent**. This makes a quotation that requires a signature visible in the customer portal without sending another email.

![The Sales Quotations list features an interactive single-row dashboard strip with Quotations, Sales Orders, To Invoice cards, and an inline period selector.](../assets/user-manual/sales/quotations-dashboard-strip.webp)

![A Draft Quotation displays the customer, pricelist, discounted lines, live margin calculation, and Optional Products tab.](../assets/user-manual/sales/quotation-draft.webp)

<a id="confirm-order"></a>
## Confirming the Quotation into a Sales Order

1. Review totals, delivery warehouse, and payment terms on the quotation.
2. Click **Confirm**.
   * The document transitions from **Quotation** to **Sales Order** while keeping its number (`S00021`).
   * For physical goods, ERPForAll automatically creates a linked outgoing transfer accessible via the **Delivery** smart button (`1 Delivery`).
   * The **Create Invoice** button becomes active for invoicing eligible lines.

![A confirmed Sales Order shows Sales Order status, the linked Delivery smart button, and the Create Invoice action.](../assets/user-manual/sales/sales-order-confirmed.webp)

<a id="deliver-and-return"></a>
## Delivering Goods and Handling Customer Returns

<a id="validate-delivery"></a>
### Validating the Outgoing Delivery
1. Click the **Delivery** smart button on the confirmed Sales Order (for example, `Main/OUT/00023`).
2. Verify reserved stock (ERPForAll reserves lot/serial-tracked items following FIFO rules) and confirm the **Done / Quantity** column matches the shipped units.
3. Click **Validate**. The Delivery Order transitions to **Done**, and returning to the Sales Order confirms **Delivery Quantity** updated automatically.

![A validated Delivery Order confirms goods have shipped out of warehouse stock and updates delivered quantities on the Sales Order.](../assets/user-manual/sales/delivery-done.webp)

<a id="customer-returns"></a>
### Processing a Customer Return
1. Open the completed Delivery Order (`Done`) and click **Return**.
2. ERPForAll creates a reverse incoming transfer (`Main/IN/...`) from Customers back to warehouse stock.
3. Click **Return All** to prefill all originally delivered quantities in one click, or open the stock move line to enter a partial returned **Demand** quantity (for example, `1` unit), then click **Confirm** and **Validate** to return the items to inventory.

<a id="invoicing-and-credit-notes"></a>
## Invoicing (Regular vs. Down Payments) and Credit Notes

To invoice several orders together, select the confirmed orders in the list and choose **Actions → Create Combined Invoice**.
They must share the company, customer, invoice address, currency, payment terms and salesperson.
Each order must have billable items. Handle credit notes and orders with outstanding down payments separately.
The draft has a section per order. If one order is incompatible, the whole selection remains unchanged.

For a single sales order, follow these steps.

1. Open the confirmed Sales Order and click **Create Invoice** (requires Accounting access).
2. In the **Create Invoice** wizard, select your billing option (clicking either the radio circle or its label):
   * **Regular Invoice**: Invoices all unbilled ordered or delivered quantities (according to each product's Invoicing Policy).
   * **Down Payment (percentage)**: Bills a percentage deposit (for example, `30%`) ahead of delivery; later deducted automatically on the final regular invoice.
   * **Down Payment (fixed amount)**: Bills a fixed advance amount.
3. Click **Create Draft Invoice**, review the generated Customer Invoice (`INV/...`), click **Confirm** to post, optionally email it via **Send by Email** (with **Preview PDF**), and click **Register Payment** when funds arrive.
4. If the customer returned part of the shipment, open the posted invoice, click **Credit Note**, enter the return reason, adjust the refunded line quantity (for example, `1` returned unit), and post the partial Credit Note (`RINV/...`).

When you agree to leave part of a confirmed order unbilled, choose **Close Invoicing**. Existing invoices stay unchanged. Use **Reopen Invoicing** to bill again. Setting a cancelled order back to a quotation reopens invoicing and clears the earlier signature.

![The Create Invoice wizard supports Regular Invoices as well as percentage or fixed-amount Down Payments directly from the Sales Order.](../assets/user-manual/sales/create-invoice-wizard.webp)

<a id="handle-failure"></a>
## Troubleshooting Sales Orders

* **Inline Product Search Error (`Missing required field 'Name'`)**: When adding a line, always select a product from the dropdown suggestions rather than pressing **Enter** on blank text.
* **Changing a Confirmed Sales Order**: Raise a quantity or add a goods line on the order and save. The open **Delivery** takes the extra units; if it is already done, ERPForAll creates another one for what is missing. A new delivery address or promised date also reaches the open deliveries. A locked order must be unlocked first.
* **Cancelling a Confirmed Sales Order**: Cancel any open outgoing **Delivery** transfer first before cancelling the Sales Order. If the customer comes back, click **Set to Quotation** and **Confirm**: the order gets a new delivery.
* **Delivery Cancelled by Mistake**: Click **Create Delivery** on the confirmed order to send the goods that are neither delivered nor on an open delivery.

For a complete worked walkthrough with real document numbers, stock movements, and accounting entries, see [Sales Full-Cycle Example: Order-to-Cash End-to-End](sales-full-cycle-example.md).
