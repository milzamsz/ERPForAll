---
schema: 1
id: developer/addon-guide/purchase-orders
title: "Purchase orders: states, operations and extension steps"
description: "The purchase addon's order header: its five states, the operations that change them, the client-write refusals, the numbering, the lines, the screens, the company settings confirmation reads, and the methods another addon overrides."
audience: developer
kind: reference
module: purchase
version: next
lang: en
models: ["purchase.order", "purchase.order.line"]
rpc: []
spec_ids: []
---
<!-- SPDX-License-Identifier: MIT OR Apache-2.0 -->
# Purchase orders: states, operations and extension steps

The `purchase` addon (`depends = ["base", "account"]`, an application) owns `purchase.order`. The contract is ADR 0197
D5; the cases are `docs/specs/purchase/purchase-min.md` and `docs/specs/purchase/access.md`. Mail, print,
receipts and bills come with their own addons and slices.

<a id="states-and-operations"></a>
## States and operations

| Operation (RPC, `effect = write`) | Legal from | Result |
|---|---|---|
| `button_confirm` | `draft`, `sent` | `purchase` through the approval step when `_approval_allowed` says yes, else `to approve` |
| `button_approve` | `to approve` | the approval step; a caller the approval question refuses gets an access error naming `purchase.group_purchase_manager` |
| `button_cancel` | every state but `cancel`, not locked | the cancel step; orders already cancelled are left as they are |
| `button_draft` | `cancel` | `draft` |
| `button_lock` | `purchase` | locked; an order already locked is left as it is |
| `button_unlock` | locked | unlocked; purchase administrators only, checked first |

Every operation locks its rows in id order without waiting (a held lock is an immediate lock error) and refuses
the whole call when one order is not in a legal state, naming each such order and its state. Nothing is written
then. State changes go through the base writer (`Records::write_base`), so a `write` override of another addon
never sees them.

A client `write` never sets `state`, `locked`, `date_approve` or `name`; `create` refuses the first three (an
order is born a draft, unlocked, without approval date) and keeps a number it is given. `create` also refuses
these fields and the order amounts as `default_<field>` context keys, since the base create applies those after
the checks; the lines refuse their amounts, the received quantity, `state` and `date_approve` the same way, also
when they are created through the order's `order_line` commands. A confirmed order keeps
its vendor, currency, company, deadline and payment terms; a cancelled order keeps every field; a locked order
keeps the fields of `_protected_fields`, the vendor's reference among them. Each refusal is a validation error naming the field, and the order when there is one.
A `default_<field>` context key for a field `create` refuses (the three above and the amounts) is refused by
name too, also with sudo, so a create or a copy cannot go around the refusal. Only a cancelled order is deleted.

<a id="direct-receipt-bridge"></a>
## Direct receipt bridge

`purchase_stock` implements receipt generation as an `_approve` extension, so both the automatic
approval from confirmation and the separate approval button reach it. The addon uses the incoming
operation of the order's receiving warehouse (`warehouse_id`), or of the company's only active warehouse
when the order names none, with its configured source, destination and receiving steps. The vendor
can supply its company-specific supplier location. Quantities move in the purchase line's unit and
stock performs the conversion to the product unit. Service lines and zero quantities need no move.
Missing unit falls back through the stock move's product unit and a missing line schedule uses the
order date.

The hook creates the picking, moves and immutable order/line links in its approval savepoint,
then uses the standard stock confirmation method. Receipt and move identities have restrictive
foreign keys. Cancelling the still-open direct receipt uses stock's cancellation operation in
the same transaction as the order's cancel step. After returning all received goods to the vendor,
an order without billed quantities or pending exchanges can be cancelled. The receipt and return
stay on the order and the open backorders are cancelled. Posted bills still block cancellation.
Completing a linked incoming move sets the purchase line's `qty_received` in its purchase unit. The calculation excludes scrap and independent returns, and counts goods that replace returned ones. Attributing purchase credits is a separate contract.

A confirmed, unlocked order keeps its receipts in line with its lines. What is ordered, less what is
received (without returns) and what is on an open receipt, gets a receipt. A raised quantity extends the
open receipt of the line in every step of a staged warehouse; when the line has none, or a step of it is
finished, the save creates one further receipt for all lines it changed. A lower quantity reduces the open
receipts, the newest first. `purchase.order.action_create_receipt` (**Create Receipt**, shown while
`receipt_missing` is set) does the same for goods whose receipt was cancelled or closed short. A replacement
made with **Exchange** on a return is on an open receipt too, and `qty_received` counts it once it is done. Setting a
cancelled order back to draft detaches its lines from the cancelled receipt, and the next approval creates a
new one. Goods lines are still added on a new request for quotation, not on a confirmed order.

The bridge grants purchase users read, create and change access to incoming transfers and their
moves and operations. That access follows the actual transfer. A move uses its transfer's
operation type, and its details use that same transfer. Record changes must satisfy those
associations before and after the write. Cancelling a receipt can remove its open reservation
details. Approval first checks read access to every source line and its copied fields. An
inaccessible line or source reference refuses the entire order. Existing stock company rules still apply. Install or upgrade the linked
native `purchase_stock` addon to publish its security data before using the bridge.

<a id="numbering"></a>
## Numbering

An order created without a number, or with `New`, draws the next number of the `purchase.order` sequence for its
company through `erp_sdk::sequence::draw_by_code`, dated by the deadline in the user's time zone. The addon ships
one shared sequence (`purchase.seq_purchase_order`, prefix `PO`, padding 5). A company gets its own series when an
administrator adds a sequence with the same code and that company under Technical, Sequences. Without any
sequence for the code the create is refused, naming the code and the company.

<a id="lines"></a>
## Lines and amounts

Enable **Multiple measurement units** under **Settings → Purchase → Products**. On the product form,
choose the inventory unit and list the other convertible units in **Additional Units**. For example,
a product stocked in pieces can also be ordered in packs of six and cartons of 24. Define each ratio
in **Units of measure**. The inventory unit remains the default when a product is selected.

Purchase requests and purchase orders offer the inventory unit, enabled packaging units for the
template and variant, and applicable vendor units for that company. Sales orders exclude vendor-only
units. Both the line picker and the server reject unlisted, archived or incompatible alternatives.
Editing an unrelated field retains a historical line's existing unit.

`purchase.order.line` holds product, description, quantity, unit, planned date, unit price, discount and taxes.
What a create leaves out is filled from the product and the order:

- unit: the product's unit; description: its purchase description; taxes: its vendor taxes of the order company;
- unit price and discount: the positive net price of the product on the selected agreement, without a vendor discount.
  Otherwise use the vendor price for the order's vendor, quantity, unit and deadline date, through
  the product seller service (`_select_seller_exact` of `product.product`, run under the order's company), else
  the product cost; converted to the line unit and the order currency, then rounded once to the digits of
  Product Price;
- planned date: the deadline plus the vendor price's lead time (the deadline itself without a vendor price).

A given unit price counts as set by hand unless the values also carry `technical_price_unit` with the same
value: the line form sends both untouched (default 0), so a line saved from the form without a typed price is
priced, and its default discount 0 then takes the vendor's discount; next to the price the form already shows, a
discount of 0 is the user's. A price given without the technical price
(an import, a copy) is kept until the line is priced again. A price given without a discount is net: it takes
neither the vendor's discount nor its price row. The RFQs of an agreement or a purchase request send their price
with the technical price 0, so the agreed or approved price counts as set by hand. A vendor price always has a lead time (the field is required, one day by default; the
product upgrade fills older rows); a tax without a sequence and a product without a cost currency are refused by name
instead of being read as 0 or another currency.

A later change of quantity, unit or product prices the line again, unless someone set its price by hand; a new
product also takes the unit, vendor taxes and description of the new product. The discount follows the vendor price
row together with the price, unless the same write gives one. When neither a vendor price nor a cost proposes a
price, the line keeps its own; only a new product clears it. Once an order waits for approval or is confirmed, its
prices are agreed: a new quantity keeps price, discount and price row, and only a new product or unit prices the
line again.

The line form sends a price it proposes together with the same technical price; the server then prices the line
itself, or keeps the agreed price. The form leaves the unit price out when it equals the former one. A price that
differs from the technical price sent with it was typed. The technical price without a product, unit or quantity,
and the stored company and vendor of a line, are never written through the line.

A new agreement, vendor, currency or deadline on the order prices its lines again too, before the line changes of the same
write. The onchange of the form uses the same function, so a save stores what the form showed. A price set by hand
stays, its discount until the vendor changes. A price given in the same write as the new vendor, or as a deadline
that selects another vendor price, is net: it has no discount unless the write gives one. The price that an RFQ took
from its agreement uses the agreement currency. An approved request uses the company currency. Changing the
quotation currency converts these amounts at the deadline's date. A price typed over one stays as typed. A new vendor or deadline moves the planned date of a line when it is
the one the former vendor and deadline propose; any other date was set by hand and stays. A new
vendor also replaces the taxes of a line when they are a proposal: the product's vendor taxes, as they are or as a
fiscal position of the company maps them. Any other set was chosen by hand and stays.

Subtotal, tax
and total come from `erp_addon_account::tax::compute` and are written after every create, write and delete of a
line, with the order's untaxed amount, taxes, total, total in the company currency and earliest planned date. A
client never writes these amounts, the selected vendor price row or the received quantity (that one comes with
receipts), neither in the values nor as a `default_<field>` context key. For reports that add lines of several
orders, `price_subtotal_cc` is the subtotal in the company currency at the order's stored rate, and
`product_uom_qty`, `product_qty_received` and `product_qty_invoiced` are the ordered, received and billed
quantities in the product's own unit. A tax with a negative distribution
(reverse charge) is refused by name until the tax computation supports it. Confirming an order with a line without a product is refused. Lines of a locked or cancelled order
do not change, and lines of a confirmed order are added but not deleted. A change of the lines of an approved order
that takes its total in the company currency above the limit the caller may approve is refused naming the order;
managers, a lower total and a raise inside the limit pass, and the lines of an order waiting for approval stay
editable. A raise of either order also asks `_check_raise`: with the purchase approvals addon it is refused when a
review workflow applies to the new figures, and so is a new vendor or currency of a waiting order. A company change is refused on an order that has lines; the deadline is refused once the order is approved. The total in the company currency converts at the UTC calendar day of the deadline (a rate dated that day does not count yet), whoever saves the order; the user's time zone is not used for stored amounts. A line created without `tax_ids` takes the product's vendor taxes; a given set, the empty one included, is kept.

The read-only `price_inventory_tax` on an order line is the sum of the tax computation's rounded amounts
for taxes marked `capitalize_stock_tax`. It is already included in `price_tax`. Perpetual inventory receipts
take their share of `price_subtotal + price_inventory_tax` in the order currency and at the order's stored
exchange rate. Existing lines with an empty inventory tax amount retain their original subtotal as the basis.

To change how a line is priced, extend the seller service of `product` (ADR 0197 D6, worked example), not the
line.

<a id="screens"></a>
## Screens

`views/purchase_views.xml` holds the screens, in the view dialect the server admits (`views.md`):

- the Purchase app (`purchase.menu_purchase_root`, purchase users) with Orders > Requests for Quotation
  (`purchase.purchase_rfq`, every order) and Orders > Purchase Orders (`purchase.purchase_form_action`, state
  `purchase`), and Configuration > Settings (`purchase.purchase_settings_action`, purchase administrators), the
  shared Settings page opened on the Purchase app;
- one list, form and search of `purchase.order` for both actions. The form header offers the operations above,
  each shown only in its legal states (Approve and Unlock for purchase administrators); the lines are the
  one2many `order_line`, shown with the default list and form of `purchase.order.line`
  (`view_purchase_order_line_list`, `view_purchase_order_line_form`) and edited in a dialog;
- a new order form starts with the active company, its currency, the user as buyer and now as deadline
  (`default_get`); the number is drawn on save.

To add a column or a field, inherit `purchase.purchase_order_list`, `purchase.purchase_order_form` or the line
views from your addon (`views.md`, inheritance); a line form needs no inline sub-view.

<a id="settings"></a>
## Settings

Three company settings, on the Settings page under Purchase, block Orders; administrators
(`base.group_system`) write them, purchase users read them:

| Key | Values | Default |
|---|---|---|
| `purchase.po_double_validation` | `one_step`, `two_step` | `one_step` |
| `purchase.po_double_validation_amount` | 0 to 10^12, in the company currency | 5,000 |
| `purchase.po_lock` | `edit`, `lock` | `edit` |

With `two_step`, an order whose total in the company currency is not under the amount waits for a purchase
administrator; the approval question converts the order total at that moment, and a change of an order's company
converts the stored total into the new company's currency; with `lock`, the approval step locks the order. Each order of a call uses its own company's values.
Native code reads them with `erp_addon_purchase::settings::OrderPolicy::read`.

<a id="extending-the-order"></a>
## Extending the order from another addon

Declare `purchase` in your addon's `depends`, `#[extend(PurchaseOrder)]` in your crate, and override one of
these methods with `#[method(override)]`, calling `sup` exactly once (ADR 0197 D6). None is callable over RPC.

| Method | Called | Use it to |
|---|---|---|
| `_approval_allowed` → `Vec<bool>` (one answer per order, id order) | by confirm and approve | add an approval rule |
| `_check_raise` | after a raised total of a confirmed or waiting order, or a new vendor or currency of a waiting one | refuse figures that your approval did not see |
| `_approve` | for the orders that become purchase orders | create receipts, start follow-up work |
| `_action_cancel` | for the orders being cancelled, never twice for one order | cancel what the order started |
| `_mark_rfqs_as_sent` | after an RFQ is sent or printed | react to sending |
| `_protected_fields` → `Vec<String>` (what a confirmed order keeps, vendor reference, lines) | by `write` on a locked order | add your fields to what a locked order keeps |

Override the step, never the button: the buttons do the state checks and call the steps once per order.

The original direct receipt exposes its source through the computed field `stock.picking.purchase_order_id`. Both directions resolve the immutable transfer association and apply the caller’s read access to each endpoint.

<a id="vendor-bill-item-source"></a>
### Vendor bill item source

On a direct vendor bill item, `account.move.line.purchase_source_line_id` resolves the saved association for the current user. The comparison fields in the item form read the linked order and its terms through that source. Each field requires the Purchase user group. The association table stays private. A manual invoice line has no purchase source. The fields are computed, and install adds no accounting columns.

<a id="first-direct-vendor-bill"></a>
## First direct vendor bill

The mutating `purchase.order.action_create_vendor_bill` method takes one approved order. It returns a window result for the saved bill's `account.view_invoice_form` in a dialog. The caller needs accounting rights and read access to the order and its lines. Billing does not require permission to change the order. The action enters the normal Accounting create path with a vendor, company, currency, purchase reference and explicit invoice line commands. Line identity uses private, transaction-owned associations. Accessing or editing a bill continues to use the caller's Accounting rights.

The database-scoped System Parameter `purchase.max_direct_bill_source_rows` defaults to 10,000 and admits values from 1 through 100,000. It bounds the original purchase memberships and tax associations separately. Each probe reads at most the configured limit plus one witness, with access checked before revealing a size error. Subsequent calls on the same PO open the existing first bill.


The `purchase.order.action_bill_remaining` RPC uses the same native invoice creator and form. It subtracts active bill-line quantities in the original purchase unit from each purchase line's received quantity. A line billed above its bill control is left for its credit note while the other lines are billed; with nothing else to bill the call is refused and names the **Credit Note** button of the bill. The unique keys on `purchase.direct.bill.line` allow a source line once on each bill and an accounting item once globally. The bounded technical parameter also covers existing and proposed source associations. The first-bill action still opens the oldest existing bill for the order.

On a saved draft vendor bill, `account.move.action_add_purchase_order` opens the `purchase.bill.order` wizard. Its `action_apply` locks and checks one order and the bill, requires matching vendor, company, currency and effective payment terms and appends the remaining items with their purchase taxes and source associations. Repeating the action for a linked order reopens the draft. An open advance needs its own bill from the order. Cancelling a purchase order cannot discard a draft containing other items.

Install the optional native addon `purchase_three_way_match` to add the non-stored, caller-scoped `purchase_match_status` on `account.move` and `account.move.line`. On linked vendor bills, the service compares complete source quantities across active linked items, original units, currency, product, agreed price and discount. A service is compared with its ordered quantity, unless a delivery or an import recorded a received one. Purchase users and accounting users read the status. It uses `purchase.max_direct_bill_source_rows` for the bill and history probes. Expanding this configured bound applies to the matching read and the direct creation workflow. Purchase dispatches its private `_invalidate_purchase_bill_review` hook when source links or purchase terms change.

When a posting workflow or one of its steps uses `purchase_match_status`, Accounting Approvals asks `_purchase_match_for_approval` for a fresh comparison under the caller's rights. The condition accepts `matched`, `review`, `unavailable` and `not_applicable` with `=` or `!=`. A missing matching addon gives `unavailable` on vendor bills. Other document types give `not_applicable`. Existing workflows without this condition keep their original fingerprint and skip the comparison.

<a id="direct-buy-replenishment"></a>
### Direct Buy replenishment

Purchase Stock 1.3.0 registers the Buy action on stock rules and the shared route `purchase_stock.route_buy`. Module installation and upgrade provision receiving rules from each eligible warehouse's active incoming operation, supplier source and internal stock destination. New warehouse creation invokes the same provisioning after Inventory creates its topology. Stock stores the generated rule under the warehouse, addon and `buy_receipt` role. The lifecycle preserves administrator-modified, archived and existing rules. At shared destinations, a rule with the warehouse company or empty company prevents a duplicate. A company-specific Buy route provisions only warehouses of its owner. The manual action checks completeness against active rules in that same company or shared scope and reads the chosen rule as the caller.

On one existing active `stock.warehouse.orderpoint`, the write RPC `action_replenish_buy` opens the exact purchase order form. The rule's own `qty_to_order` supplies the quantity, so the quotation asks for what the screen shows: the forecast of the location and everything below it within `stock.horizon_days`, rounded up to the rule's multiple, or the manual quantity, which is cleared once ordered. The product's seller selection supplies the vendor. `action_replenish` does the same for a rule without a route. Order and order-line creation use caller rights. The private `purchase.stock.replenishment.link` has a unique source orderpoint. It starts empty and is created only with a real draft. A pending quotation is reused across workers. Once the quotation leaves its pending states, a later request reevaluates the forecast. While goods of the confirmed order are due after the horizon, the forecast does not count them, so the order still counts as pending unless the rule has a manual quantity.

The hourly job `stock.replenish_due` belongs to Inventory and runs as its service account, which joins every company with an active rule whose `trigger` is `auto`. It calls `stock.warehouse.orderpoint._replenish_due`, which Inventory alone leaves empty. Purchase Stock overrides it and drafts the quotation of each automatic Buy rule whose forecast is below its minimum, in a savepoint of its own, without a buyer. The product must be active, storable and purchasable. A rule is skipped up to and including `snoozed_until`. A refusal is kept in `replenish_error` and cleared by the next success or when the rule leaves the run; it does not stop the other rules.
