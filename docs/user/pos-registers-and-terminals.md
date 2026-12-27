---
schema: 1
id: user/pos-registers-and-terminals
title: "Point of Sale: Registers, Shifts, Cashier Terminal, and Cash Reconciliation"
description: "Manage retail registers from Point of Sale Dashboard, run cashier shifts on the web terminal, process payments, returns, and cash movements, reconcile closing variances, and review late offline receipts."
audience: "functional"
kind: "task"
module: "point_of_sale"
version: "next"
lang: "en"
models: []
rpc: []
spec_ids: []
---
<!-- SPDX-License-Identifier: MIT OR Apache-2.0 -->

# Point of Sale: Registers, Shifts, Cashier Terminal, and Cash Reconciliation

The **Point of Sale** application (`point_of_sale`) supports retail store counters from register configuration and shift opening through barcode checkout, split tenders, customer returns, cash drawer movements, closing reconciliation, and branch middleware synchronization.

<a id="before-starting"></a>
## Prerequisites and Point of Sale Roles

* **Cashier (`point_of_sale.group_cashier`)**: Opens **Point of Sale → Dashboard**, launches **Terminal**, works inside assigned shifts, sells products, applies member cards and vouchers, records payments, and logs cash-in or cash-out movements.
* **Customer Service Returns (`point_of_sale.group_returns`)**: Extends **Cashier** with authority to process customer returns and refund receipts.
* **Retail Manager (`point_of_sale.group_manager`)**: Extends returns authority with full access to **Registers**, **Payment Methods**, **Late Receipts** review, **Promotions**, **Membership**, **Network Settlements**, and all **Point of Sale → Reporting** views.
* **Register Event Reader (`point_of_sale.group_event_reader`)**: Dedicated read-only integration role for branch middleware or relay consumers reading committed register events without POS command permissions.

<a id="dashboard-and-registers"></a>
## Starting from the Point of Sale Dashboard and Registers

Clicking **Point of Sale** opens **Point of Sale Dashboard** (`Point of Sale → Dashboard`), displaying one operational card per retail register in the active company:

1. Check each register's live status (**Open** or closed), active cashier, **Sales today**, **Refunds today**, and **Last closing variance**.
2. Open **Point of Sale → Configuration → Registers** (Retail Managers) to configure each register's store code, journal, warehouse/location, default customer, currency, allowed payment methods, and authorized **Middleware event readers**.
3. Open **Point of Sale → Configuration → Payment Methods** to define tender types (such as cash, debit/credit card, or QRIS/bank transfer) and link their settlement accounts.

![Point of Sale Dashboard summarizes active registers, open shift status, daily sales, daily refunds, and the latest closing variance.](../assets/user-manual/pos/pos-dashboard.webp)

<a id="cash-rounding"></a>
## Setting up cash rounding on a register

Cash rounding is off by default. Update the terminal client before enabling it.

1. Ask a system administrator to open **Accounting → More → Configuration → Settings → Configure company accounting** for the register's company, enable **Configure Cash Rounding Rules** and save.
2. As an **Accounting Administrator**, create a rule under **Accounting → Configuration → Cash Roundings**. Set **Rounding Precision** to a positive multiple of the currency increment. Choose **Add a rounding line** under **Rounding Strategy**. POS cannot use **Modify tax amount**. Pick a **Rounding Method** and select active accounts for the company under **Profit Account** (income) and **Loss Account** (expense).
3. Close the shift. As a **Retail Manager** with accounting read access, open **Point of Sale → Configuration → Registers**, select the rule in **Cash rounding** and save. Clear this field to turn rounding off for this register.

With a precision of **100** and **Half towards nearest**, a Rp12,350 sale costs Rp12,400 in cash. The customer receives Rp600 change from Rp13,000. The receipt shows Rp50 of rounding, which posts to the profit account at closing. Sales, tax and the invoice keep their original amounts.

Only fully cash payments round. Each cash amount entered must be a multiple of the step. If a sale would round to zero, combine items or choose another payment method. Card, voucher and mixed payments keep the original total. Restaurants round once on the final receipt. Offline sales use the downloaded catalog's rule.

Refund a rounded receipt in cash. Partial returns use the original rule on the combined value of all returns, less cash already refunded. The last return may have no cash left to pay out.

<a id="terminal-sales-and-payments"></a>
## Selling on the Cashier Web Terminal

1. Open **Point of Sale → Terminal** (or launch the terminal directly from a register card on the dashboard) and confirm the active register and shift in the header bar.
2. Use the top mode tabs to switch between **Sell**, **Returns**, **Cash & Close**, **Sync Queue**, **Devices**, **Restaurant** (when `pos_restaurant` is installed), and **Fullscreen**:
   * **Add Items**: Scan a product barcode or search by name/code in the catalog search bar, or click product tiles directly. Switch between **Product**, **Card**, and **Voucher** lookup modes beside the search input.
   * **Attach Customer, Member, or Promo Code**: In the right-hand cart panel, link a **Customer** or **Member** card and enter any **Promo code** to calculate applicable campaign discounts before payment.
   * **Hold or Clear Drafts**: Click **Hold Draft** to park a cart temporarily while serving the next shopper, or **Clear Cart** to reset an unpaid basket. **Resume** brings a held cart back and holds the one on screen. Finish a payment or remove its tenders before you change the cart.
   * **Quantities**: Enter at most as many decimals as **Product Unit** has under **Settings → Technical → Decimal Accuracy** (two unless you changed it).
3. Click **Pay** to choose one or more payment methods, verify tendered amounts and change due, and finalize the receipt. Once committed, ERPForAll records the receipt, updates stock and accounting queues, and prints or displays the receipt summary. The goods leave the register's stock location first and then the bins below it, so a shelf that a putaway rule fills needs no transfer before the sale.

![The Point of Sale web terminal pairs barcode/product lookup and catalog tiles with cart controls, member lookup, promo codes, and one-click payment.](../assets/user-manual/pos/pos-terminal.webp)

<a id="shifts-cash-and-returns"></a>
## Managing Shifts, Cash Movements, Returns, and Closing

1. **Shifts** (**Point of Sale → Operations → Shifts**): Review all scheduled, open, and closed register shifts with cashier assignment, start time, **Sales**, **Refunds**, and **Cash Difference**. A Retail Manager withdraws a shift scheduled by mistake with **Cancel shift**; a shift that was opened is closed instead. The cashier opens a shift with the cash counted in the drawer. When it differs from **Expected in drawer**, the last count of the register, ERP asks for the reason and shows it on the shift. This difference is not posted: record it with Accounting when money went to the bank without a cash movement.
2. **Cash Movements** (**Point of Sale → Operations → Cash Movements** or the terminal's **Cash & Close** tab): Record explicit cash-in (float top-up) and cash-out (petty drop or safe deposit) entries with a reason so expected drawer balances stay auditable.
3. **Receipts & Payments** (**Point of Sale → Operations → Receipts** and **Payments**): Inspect finalized receipts, line items, applied promotions, and tendered payment splits. When a customer asks for an invoice after paying, open the receipt and click **Create invoice**. This works while the shift of the receipt is open and nothing was returned; later, return the items and sell them again with an invoice.
4. **Returns & Refunds** (requires **Customer Service Returns** or **Retail Manager**): Use the terminal's **Returns** tab to look up the original receipt, choose returned quantities, and settle the refund. When the connection drops before the answer, the tab asks you to **Send Refund Again**: ERP records it only once.
5. **Shift Closing**: In **Cash & Close**, enter the counted closing cash to calculate any **Cash Difference** against expected cash and post the shift's closing journal entry. A Retail Manager sees the expected cash and the difference before closing. A cashier counts without them; above the tolerance, count again or ask a manager, who enters the reason and closes the shift. A shift that runs over midnight posts one entry for each business day, so that sales and tax stay in the month of their receipts. The expected drawer balance includes cash rounding. **Cash Tolerance** sets how much the count can differ from that balance before a manager must approve the closing. The terminal first sends the receipts that still wait on this device, and it does not close the shift while one of them has not arrived.

![Shift Overview tracks every register shift across Scheduled, Open, and Closed states with sales, refunds, and cash variance totals.](../assets/user-manual/pos/pos-shifts.webp)

<a id="offline-replay-and-branch-integration"></a>
## Late Receipts, Offline Cash Replay, and Branch Middleware

* **Offline Cash Replay & Late Receipts**: When a branch middleware submits offline cash receipts after a shift has already closed, ERPForAll flags them under **Point of Sale → Operations → Late Receipts** for Retail Manager review rather than silently mutating a closed shift. Accepting a late receipt settles it cleanly into an open shift. That shift counts it and lists it under **Receipts**; the shift that sold it shows it under **Late receipts** until then.
* **Working Without a Connection**: When ERP cannot be reached the badge shows **Offline** and the terminal accepts cash only. It looks for ERP again by itself, at the latest every minute, and then sends the receipts in **Sync Queue**. **Check Status** does the same at once.
* **Rejected Receipts**: When ERP refuses a receipt that the customer already paid, **Sync Queue** shows its items, payments and the reason. Click **Reopen as Cart**, correct the cart, compare the payment with the money received, and receive it again. A Retail Manager can instead write down why it will not be recorded and click **Close with Reason**. The terminal does not close the shift before one of the two is done. The list and these reasons stay on the device, so clear its browser storage only when nothing in it is open.
* **Register Event Journal**: Each register emits ordered, committed business events (`shift.opened`, `shift.closed`, `cash.moved`, `receipt.review_required`, `receipt.paid`, `receipt.refunded`) for authorized **Register Event Reader** accounts configured on the register.
* **Bounded Cashier Credentials**: System administrators holding the **Retail Manager** role can provision time-bounded, shift-scoped API credentials for an assigned cashier's branch middleware without using administrator accounts on terminal hardware.

<a id="reporting-and-configuration"></a>
## Point of Sale Reporting

Retail Managers can monitor store performance under **Point of Sale → Reporting**:

* **Retail Sales**: Analyze net sales, volume, and average basket across registers, shifts, and products.
* **Supplier Sell-out**: Track product sell-through grouped by vendor for replenishment and rebate reviews.
* **Tender Analysis**: Compare payment mix across cash, card, voucher, and digital tender methods. It adds up **Amount kept**, which is the **Amount** the customer handed over without the change given back.
* **Cash Variances**: Audit shift-by-shift overages and shortages across cashiers and registers. **Opening difference** shows cash that was missing or added between two shifts.
* **Returns and Refunds**: Review refund counts, amounts, and reasons.
* **Promotion Usage**: Measure discount impact and campaign redemption counts (see [Promotions, Member Cards, Rewards, and Vouchers](pos-promotions-and-membership.md)).

<a id="troubleshooting"></a>
## Troubleshooting Point of Sale

* **Terminal Cannot Submit a Sale**: Verify the register has an **Open** shift assigned to the current user in the active company and that the **Online** badge is green (or check **Sync Queue** if reconnecting after a network drop).
* **Returns Tab Unavailable**: Processing refunds requires at least the **Customer Service Returns** role (`point_of_sale.group_returns`) or **Retail Manager** (`point_of_sale.group_manager`).
* **Late Receipt Stuck in Review**: Open **Point of Sale → Operations → Late Receipts** as a **Retail Manager** and accept the receipt into an open shift for that register.
