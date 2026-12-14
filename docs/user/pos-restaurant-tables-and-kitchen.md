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
* **Cashier (`point_of_sale.group_cashier`)**: Operates **Restaurant → Floor & Kitchen**, manages **Restaurant Checks**, monitors **Kitchen Tickets**, and creates **Split Bills**.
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
4. Click an **Available** table to open a new dine-in check, or click **New Takeaway** in the top-right bar to start a counter/takeaway order without assigning a table.
5. Click an **Occupied** table to add courses, adjust quantities, add preparation notes, or review the active check under **Point of Sale → More → Restaurant → Restaurant Checks**.

![The Restaurant & Kitchen floor plan displays dining floors, available versus occupied table status, guest counts, seating timers, and quick access to Kitchen Display and New Takeaway.](../assets/user-manual/pos/pos-restaurant-floor.webp)

<a id="kitchen-display-and-tickets"></a>
## Kitchen Display and Preparation Tickets

1. When staff submit or update items on a table or takeaway check, ERPForAll generates structured **Kitchen Tickets** routed to the configured **Preparation Stations**.
2. Click **Kitchen Display** in the Restaurant & Kitchen header (with its live active-ticket counter badge) or open **Point of Sale → More → Restaurant → Kitchen Tickets** to view incoming orders.
3. Kitchen and bar teams track preparation progress per ticket and mark items ready so front-of-house staff know immediately when dishes or drinks can be served.

<a id="split-bills-and-settlement"></a>
## Splitting Bills and Settling at the Register

1. When guests at a shared table ask to pay separately, open the active check and create **Split Bills** (also accessible from **Point of Sale → More → Restaurant → Split Bills**) to divide items or portions across guests.
2. Each split bill settles in the register's configured currency through the **Retail Terminal** (click **Retail Terminal** in the Restaurant & Kitchen header at any time to switch back to checkout).
3. Once all bills on a table check are paid, the table automatically returns to **Available** on the floor plan, and all settled receipts flow into the active shift's sales and cash reconciliation totals (see [Point of Sale: Registers, Shifts, Cashier Terminal, and Cash Reconciliation](pos-registers-and-terminals.md)).

<a id="troubleshooting"></a>
## Troubleshooting POS Restaurant

* **No Floors or Tables Appear**: Confirm you are on a register that has at least one active **Dining Floor** and **Dining Table** configured under **Point of Sale → More → Restaurant**.
* **Table Stays Occupied After Checkout**: Open **Restaurant Checks** and verify whether an unpaid split bill or unclosed check remains linked to that table.
* **Restaurant Button Missing in POS Terminal**: Verify the `pos_restaurant` addon is installed and refresh the browser session.
