---
schema: 1
id: user/pos-restaurant-tables-and-kitchen
title: "POS Restaurant: Floor Plans, Table Service, Kitchen Orders, and Split Bills"
description: "Configure dining floors, tables, and kitchen preparation stations, manage dine-in and takeaway checks on the live floor plan, route kitchen tickets, and settle split bills."
audience: "functional"
kind: "task"
module: "pos_restaurant"
version: "next"
lang: "en"
models: []
rpc: []
spec_ids: []
---
<!-- SPDX-License-Identifier: MIT OR Apache-2.0 -->

# POS Restaurant: Floor Plans, Table Service, Kitchen Orders, and Split Bills

The **POS Restaurant** addon (`pos_restaurant`) extends **Point of Sale** with dining floor plans, table occupancy tracking, takeaway checks, kitchen preparation tickets, shared table checks, and split-bill settlement.

<a id="before-starting"></a>
## Prerequisites and Roles

* Install both `point_of_sale` and `pos_restaurant`, and ensure an open shift exists on the dining register in the active company.
* **Cashier (`point_of_sale.group_cashier`)**: Operates **Restaurant → Floor & Kitchen**, manages **Restaurant Checks** and monitors **Kitchen Tickets**. Every cashier serves tables and cooks on the open shift of the register, also when a colleague opened it. Only the cashier of that shift, or a Retail Manager, takes payments and hands checks over.
* **Retail Manager (`point_of_sale.group_manager`)**: Configures **Dining Floors**, **Dining Tables**, and **Preparation Stations** under **Point of Sale → More → Restaurant**.

<a id="floors-tables-and-stations"></a>
## Configuring Dining Floors, Tables, and Preparation Stations

Before opening service, a Retail Manager sets up the dining layout under **Point of Sale → More → Restaurant**:

1. **Dining Floors**: Create one or more floor areas (for example, *Main Dining Room*, *Terrace*, or *Coffee Corner*) linked to your restaurant register.
2. **Dining Tables**: Add tables under each floor with their table name/number and seating capacity (such as *Meja Kopi 01*, *Meja Kopi 02*, 2 seats).
3. **Preparation Stations**: Define kitchen or bar stations (for example, *Hot Kitchen*, *Bar / Espresso*) so order lines route to the right preparation queue.

<a id="arrange-tables"></a>
### Arrange tables

A manager can prepare the room before opening a shift. In **Floor & Kitchen**, select a floor and choose **Arrange tables**. Drag a table or select it and tap a free spot. **Snap to grid** helps line up a row. Use the corner handle to resize a table, or type its width and height. Round and square tables keep equal sides. For longer tables, choose a rectangle or oval.

Set **Seats** from 1 to 1,000. **Undo** reverses the last change. **Save layout** updates the layout and capacities together without moving open orders or changing guest counts. **Discard layout** cancels the edits. Cashiers see the new plan when they reopen the terminal.

On a phone, use **Order** and **Menu** to switch between the check and dishes. **POS menu** contains the other register actions.

<a id="floor-plan-and-table-service"></a>
## Operating the Live Floor Plan and Table Checks

1. Open **Point of Sale → More → Restaurant → Floor & Kitchen** (or click **Restaurant** directly from the POS Terminal header).
2. Switch between configured floors in the top floor bar and monitor live badges for **Available** and **Occupied** tables.
3. Each table card displays its seating capacity or active guest count, status (**Available** or **Occupied**), and elapsed seating duration (for example, `Occupied · 5h 12m`).
4. Click an **Available** table to open a new dine-in check, or click **New Takeaway** in the top-right bar to start a counter/takeaway order without assigning a table. Takeaway checks are numbered through the shift (*Takeaway #1*, *Takeaway #2*).
5. Click an **Occupied** table to add courses, adjust quantities, add preparation notes, or review the active check under **Point of Sale → More → Restaurant → Restaurant Checks**. A check that carries the name of its table takes the name of the new table when you move it. Use **Table Tools → Set guests** to correct the count before payment.
6. The menu leaves out products that need a lot or serial number and bundles with choices. Sell those in the **Retail Terminal**.

![The Restaurant & Kitchen floor plan displays dining floors, available versus occupied table status, guest counts, seating timers, and quick access to Kitchen Display and New Takeaway.](../assets/user-manual/pos/pos-restaurant-floor.webp)

<a id="hand-over-checks"></a>
### Hand open checks over to the next shift

A shift cannot close while it has open checks or paid checks that are not served yet. When guests stay beyond the end of a shift:

1. Schedule the next shift of the same register.
2. On the floor plan, choose **Hand over checks**, select the next shift and confirm with **Hand over**. The checks, their items and their kitchen tickets move. Receipts and cash stay in the shift that took them.
3. Close the shift and open the next one. The kitchen keeps its tickets in between. The next cashier takes the payments.

<a id="kitchen-display-and-tickets"></a>
## Kitchen Display and Preparation Tickets

1. When staff submit or update items on a table or takeaway check, ERPForAll generates structured **Kitchen Tickets** routed to the configured **Preparation Stations**.
2. Click **Kitchen Display** in the Restaurant & Kitchen header (with its live active-ticket counter badge) or open **Point of Sale → More → Restaurant → Kitchen Tickets** to view incoming orders. Each ticket names its table or takeaway check and shows the portions that are still wanted. With **Sound alerts** on, every new order rings, the first one of the day included.
3. Kitchen and bar teams track preparation progress per ticket and mark items ready so front-of-house staff know immediately when dishes or drinks can be served.
4. **Send Course** also prints one slip per station. A slip that does not come out stays on screen for this device: choose **Print again**, print it on another printer, or **Dismiss** it. **Print slip** on a ticket prints a copy marked as a duplicate.
5. Lower a quantity that was already sent, or cancel the check, and each station gets a slip marked **CANCELLED** with the portions it must not cook.

<a id="split-bills-and-settlement"></a>
## Splitting Bills and Settling at the Register

1. Open the check and choose **Split & Pay**. Keep **Single Bill**, or divide the check:
   * **Split by Item**: Set the number of bills, then enter how many of each item bills 2 and up pay for. Bill 1 keeps the rest.
   * **Split by Amount**: Enter the amounts separated by commas.
2. Use **Customer** or **Member** to select the customer for the whole check. Tick **Issue customer invoice** if needed. Choose **Preview Bills** to see what each guest pays. Preview again after every change, also after entering a **Promo code**.
3. **Print bills** prints one slip per bill on the receipt printer before anyone pays. These slips are marked as a bill and are not a proof of payment.
4. Add the tenders of all guests. For a voucher, enter its code and amount and choose **Reserve Voucher** online. **Release Voucher** or **Cancel payment** releases the reservation. Choose **Confirm Checkout**. The bills of one check are paid together and produce one receipt. **Print split bills** then prints each guest's part with the receipt number. **Point of Sale → More → Restaurant → Split Bills** lists the bills afterwards.
5. Once a table check is paid and all its tickets are served, the table automatically returns to **Available** on the floor plan, and all settled receipts flow into the active shift's sales and cash reconciliation totals (see [Point of Sale: Registers, Shifts, Cashier Terminal, and Cash Reconciliation](pos-registers-and-terminals.md)).

<a id="troubleshooting"></a>
## Troubleshooting POS Restaurant

* **No Floors or Tables Appear**: Confirm you are on a register that has at least one active **Dining Floor** and **Dining Table** configured under **Point of Sale → More → Restaurant**.
* **Table Stays Occupied After Checkout**: A paid check keeps its table until the kitchen tickets are marked served. Mark each served ticket in **Kitchen Display**, or open the check and choose **All served** once every dish has reached the guests. This also works with printed kitchen slips. An unpaid check stays open until payment.
* **Split & Pay Is Disabled**: The line below the button says why. Either another cashier runs the shift, or the check was handed over to a shift that is not open yet.
* **Restaurant Button Missing in POS Terminal**: Verify the `pos_restaurant` addon is installed and refresh the browser session.
