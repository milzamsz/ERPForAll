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

<a id="terminal-sales-and-payments"></a>
## Selling on the Cashier Web Terminal

1. Open **Point of Sale → Terminal** (or launch the terminal directly from a register card on the dashboard) and confirm the active register and shift in the header bar.
2. Use the top mode tabs to switch between **Sell**, **Returns**, **Cash & Close**, **Sync Queue**, **Devices**, **Restaurant** (when `pos_restaurant` is installed), and **Fullscreen**:
   * **Add Items**: Scan a product barcode or search by name/code in the catalog search bar, or click product tiles directly. Switch between **Product**, **Card**, and **Voucher** lookup modes beside the search input.
   * **Attach Customer, Member, or Promo Code**: In the right-hand cart panel, link a **Customer** or **Member** card and enter any **Promo code** to calculate applicable campaign discounts before payment.
   * **Hold or Clear Drafts**: Click **Hold Draft** to park a cart temporarily while serving the next shopper, or **Clear Cart** to reset an unpaid basket.
3. Click **Pay** to choose one or more payment methods, verify tendered amounts and change due, and finalize the receipt. Once committed, ERPForAll records the receipt, updates stock and accounting queues, and prints or displays the receipt summary.

![The Point of Sale web terminal pairs barcode/product lookup and catalog tiles with cart controls, member lookup, promo codes, and one-click payment.](../assets/user-manual/pos/pos-terminal.webp)

<a id="shifts-cash-and-returns"></a>
## Managing Shifts, Cash Movements, Returns, and Closing

1. **Shifts** (**Point of Sale → Operations → Shifts**): Review all scheduled, open, and closed register shifts with cashier assignment, start time, **Sales**, **Refunds**, and **Cash Difference**.
2. **Cash Movements** (**Point of Sale → Operations → Cash Movements** or the terminal's **Cash & Close** tab): Record explicit cash-in (float top-up) and cash-out (petty drop or safe deposit) entries with a reason so expected drawer balances stay auditable.
3. **Receipts & Payments** (**Point of Sale → Operations → Receipts** and **Payments**): Inspect finalized receipts, line items, applied promotions, and tendered payment splits.
4. **Returns & Refunds** (requires **Customer Service Returns** or **Retail Manager**): Use the terminal's **Returns** tab to look up the original receipt, choose returned quantities, and settle the refund cleanly.
5. **Shift Closing**: In **Cash & Close**, enter the counted closing cash to calculate any **Cash Difference** against expected cash and post the shift's closing journal entry.

![Shift Overview tracks every register shift across Scheduled, Open, and Closed states with sales, refunds, and cash variance totals.](../assets/user-manual/pos/pos-shifts.webp)

<a id="offline-replay-and-branch-integration"></a>
## Late Receipts, Offline Cash Replay, and Branch Middleware

* **Offline Cash Replay & Late Receipts**: When a branch middleware submits offline cash receipts after a shift has already closed, ERPForAll flags them under **Point of Sale → Operations → Late Receipts** for Retail Manager review rather than silently mutating a closed shift. Accepting a late receipt settles it cleanly into an open shift.
* **Register Event Journal**: Each register emits ordered, committed business events (`shift.opened`, `shift.closed`, `cash.moved`, `receipt.review_required`, `receipt.paid`, `receipt.refunded`) for authorized **Register Event Reader** accounts configured on the register.
* **Bounded Cashier Credentials**: System administrators holding the **Retail Manager** role can provision time-bounded, shift-scoped API credentials for an assigned cashier's branch middleware without using administrator accounts on terminal hardware.

<a id="reporting-and-configuration"></a>
## Point of Sale Reporting

Retail Managers can monitor store performance under **Point of Sale → Reporting**:

* **Retail Sales**: Analyze net sales, volume, and average basket across registers, shifts, and products.
* **Supplier Sell-out**: Track product sell-through grouped by vendor for replenishment and rebate reviews.
* **Tender Analysis**: Compare payment mix across cash, card, voucher, and digital tender methods.
* **Cash Variances**: Audit shift-by-shift overages and shortages across cashiers and registers.
* **Returns and Refunds**: Review refund counts, amounts, and reasons.
* **Promotion Usage**: Measure discount impact and campaign redemption counts (see [Promotions, Member Cards, Rewards, and Vouchers](pos-promotions-and-membership.md)).

<a id="troubleshooting"></a>
## Troubleshooting Point of Sale

* **Terminal Cannot Submit a Sale**: Verify the register has an **Open** shift assigned to the current user in the active company and that the **Online** badge is green (or check **Sync Queue** if reconnecting after a network drop).
* **Returns Tab Unavailable**: Processing refunds requires at least the **Customer Service Returns** role (`point_of_sale.group_returns`) or **Retail Manager** (`point_of_sale.group_manager`).
* **Late Receipt Stuck in Review**: Open **Point of Sale → Operations → Late Receipts** as a **Retail Manager** and accept the receipt into an open shift for that register.
