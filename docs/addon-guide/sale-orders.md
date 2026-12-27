---
schema: 1
id: developer/addon-guide/sale-orders
title: "Sales orders: the order header and its operations"
description: "The sale addon: the sale.order header, its number, its states and lock, the client-write rules and the seams a satellite addon overrides."
audience: developer
kind: reference
module: sale
version: next
lang: en
models:
  - sale.order
  - sale.order.line
rpc: []
spec_ids:
  - SPEC-SALEMIN-001
  - SPEC-SALESET-011
---
# Sales orders: the order header and its operations

Addon `sale` (depends on `sales_team`, `product`, `mail` and `account`), crate `erp-addon-sale`.
It ships `sale.order` and its lines with prices, taxes and totals. The order is a thread model with
activities. ADR 0199 governs the addon.

<a id="fields"></a>
## Fields

| Field | Rule |
|---|---|
| `name` | The order number, drawn at creation (below). A name given at create is kept; after create no client write changes it. |
| `company_id`, `partner_id` | Required. The company defaults to the current one. |
| `state` | `draft`, `sent`, `sale`, `cancel`; changed only by the operations. |
| `locked` | Changed only by `action_lock` and `action_unlock`. |
| `date_order` | Creation time; set to the confirmation time by `action_confirm`. |
| `partner_invoice_id`, `partner_shipping_id` | Stored, editable; computed from the customer's invoice and delivery contacts (`res.partner.address_get`). |
| `user_id` | Salesperson, stored, editable: the customer's salesperson (`res.partner.user_id`), else the commercial partner's, else the current user when they are a salesperson. A saved order keeps its salesperson. |
| `team_id` | Stored, editable: `crm.team._get_default_team_id` for the salesperson in the order's company, the order's present team preferred. |
| `client_order_ref`, `origin`, `commitment_date`, `validity_date`, `tag_ids`, `note` | Plain editable fields. |

<a id="numbering"></a>
## Numbering

An order created without a name, or with the placeholder `New`, takes the next number of the
sequence record with code `sale.order` for its company: a record of that company wins over the
shared one. The addon ships the shared record `sale.seq_sale_order` (prefix `S`, padding 5, as fields
of the record, `noupdate`). The draw goes through `erp_sdk::sequence::draw_by_code`. Without a record
for the company, the create is refused with a user error naming the code and the company; an order
is never saved without a number.

<a id="operations"></a>
## Operations

Each operation is an RPC method with `effect = write` that acts on the whole record set. It locks
the rows in id order, reads the states, refuses the whole call when one order is not in a legal
source state (the error names the orders and their states), and writes through the base write.

| Operation | From | To |
|---|---|---|
| `action_quotation_sent` (**Mark as Sent**) | `draft` | `sent` |
| `action_confirm` | `draft`, `sent` | `sale`, then locked when the setting is on |
| `action_cancel` | `draft`, `sent`, `sale`, not locked | `cancel` |
| `action_draft` | `sent`, `cancel` | `draft`, clearing the signature and reopening invoicing. The earlier acceptance stays in the message history. |
| `action_lock` | `sale` | locked; Sales administrators only |
| `action_unlock` | locked | unlocked; Sales administrators only |
| delete | `draft`, `cancel` | removed |

Cancel, lock and unlock succeed without writing when the order is already in their end state.

`action_confirm` keeps the batched state and date writes, the confirmation hook and the
auto-lock step in one savepoint. A refusal rolls back their database changes and preserves
earlier work in the caller's transaction. Confirmation extensions should perform their
transactional work through the supplied transaction.

<a id="client-writes"></a>
## Client writes

`write` refuses `state`, `locked`, `invoicing_closed`, `invoice_status`, `delivery_status` and
`name` in every state, also with sudo (`create` refuses the same fields except `name`, and refuses
them as `default_<field>` context keys too), any field of a cancelled order, the customer of a
confirmed order, the company of a confirmed order and of a quotation that has lines (a quotation
without lines may change company), and the protected fields of a locked order (`order_line` among
them). All are validation errors that name the field or the order. A create without invoice or delivery address
takes the customer's (`address_get`) before the INSERT, since both fields are required.

<a id="seams"></a>
## Seams for satellite addons

Override these with `#[method(override)]` and call `sup` once (ADR 0199 D4):

| Method | Result |
|---|---|
| `_confirmation_error_message` | `Option<String>`: the first refusal of a confirmation; in `sale` the state, then the coupons |
| `_prepare_confirmation_values` | `Vals<SaleOrder>`: what a confirmation writes; add values through field handles |
| `_action_confirm` | `()`: the step where satellites act; empty in `sale` |
| `_should_be_locked` | `Records`: the orders a confirmation locks |
| `_action_cancel` | `()`: the cancel step; writes `state = cancel` in `sale` |
| `_get_protected_fields` | `ProtectedFields<SaleOrder>`: the header fields a locked order refuses |

```rust,ignore
#[method(override)]
async fn _get_protected_fields(
    this: &RecordSet<SaleOrder>,
    tx: &mut Transaction,
    sup: Super,
) -> Result<ProtectedFields<SaleOrder>> {
    let base: ProtectedFields<SaleOrder> = sup.call(tx, this.as_records(), ()).await?;
    Ok(base.with(SaleOrderCarrier::CARRIER_ID))
}
```

`ProtectedFields::with` takes a field handle of the order or of an extension of it, so a field that
does not exist cannot be named.

<a id="lines"></a>
## Order lines

`sale.order.line` (company rule by its company and through its order; the Sales administrator has full access).
A line is a product line (`display_type` empty) or a section, subsection or note line. Database
checks: a product line has a unit; a section or note line has no product, unit, price, quantity or
lead time (create clears them); the lead time is zero or more.

| Field | Rule |
|---|---|
| `product_id`, `name` | The description is the product's name unless written. |
| `product_uom_qty`, `product_uom_id` | Quantity (default 1) and unit (the product's unit unless written). |
| `allowed_uom_ids` | The product's units (`product.product._get_available_uoms`): its unit, plus its other units when several units are enabled. |
| `price_unit` | From the order's pricelist, else the product's sales price; editable (see below). |
| `discount`, `tax_ids` | Discount in percent; the taxes (see below). |
| `price_subtotal`, `price_tax`, `price_total` | Computed amounts in the order currency; never written by a client. |
| `price_subtotal_cc`, `margin_cc`, `product_qty` | The subtotal and the margin in the company currency at the order's stored rate, and the quantity in the product's own unit, for reports that add lines of several orders. |
| `qty_delivered_method`, `qty_delivered` | `manual` in `sale`: the delivered quantity is entered by hand. |
| `invoice_policy` | The product's `invoice_policy`, else the company's `sale_invoice_policy`; `order` on a discount line (no product and a negative unit price). |
| `qty_invoiced`, `qty_to_invoice` | Signed quantity from linked draft and posted customer invoices and credit notes; to invoice is the ordered or delivered quantity less the invoiced one, on a confirmed order only. |
| `invoice_status` | `no`, `to invoice`, `upselling` or `invoiced`. |
| `loyalty_program_id`, `loyalty_card_id`, `loyalty_code`, `loyalty_points` | The promotion, coupon, code and points behind a discount line; set only by `sale.loyalty.coupon.wizard`. |

The order carries `order_line`, `invoicing_closed` (**Close Invoicing** calls `action_close_invoicing` on confirmed orders,
**Reopen Invoicing** calls `action_reopen_order`), `invoice_status` and `delivery_status` (over goods lines: `pending`,
`partial`, `full`).

The derived line fields (`state`, `company_id`, `order_partner_id`, `salesman_id`, `is_downpayment`,
`loyalty_*`, `qty_delivered_method`, `qty_invoiced`, `qty_to_invoice`, `invoice_status`, `product_qty`,
`price_subtotal_cc`, `margin_cc`) are refused on create and write for every caller, also with sudo, through the order's `order_line` commands and as
`default_<field>` context keys. A line is not added to a cancelled or locked order, not changed on a
cancelled one, and not deleted from either. An addon that bills work agreed before the lock (released hours,
a rebilled expense) creates its line between two calls of `order_ops::swap_lock` and removes the quantity
with `order_ops::take_back`. A line never moves to another order: a write of `order_id` naming another
order, directly or through another order's `order_line` link or set commands, is refused with a user error
for every caller. A product line created without description or unit takes the product's display name and
unit before the INSERT, and a product created without `invoice_policy` gets the current company's policy as
its default.

Write guards, in order: the kind of a line does not change (a subsection may become a section); the
product does not change on a down payment, a cancelled order, or a confirmed order that is locked or
has delivered or invoiced quantities; a new quantity on a confirmed order calls
`_update_line_quantity`; a locked order refuses the fields of `_get_protected_fields` (product,
description, unit price, unit, quantity, discount, taxes, order), except a description change on down payments only.
A product line of a confirmed order is not deleted (`_check_line_unlink`).

Seams of the line (override, call `sup` once):

| Method | Result |
|---|---|
| `_get_consu_qty_delivered_method` | `BTreeMap<RecId, String>`: the method of each goods line |
| `_prepare_qty_delivered` | `BTreeMap<RecId, Decimal>`: the delivered quantity of the non-manual lines |
| `_prepare_qty_invoiced` | `BTreeMap<RecId, Decimal>`: the invoiced quantity of each line |
| `_can_be_invoiced_alone` | `Records`: the lines that may be invoiced without the others; discount lines are not |
| `_get_protected_fields` | `ProtectedFields<SaleOrderLine>` |
| `_update_line_quantity` | `()`, with the new quantity |
| `_check_line_unlink` | `Records`: the lines that may not be deleted |

The public write action `sale.order.action_create_draft_invoice()` accepts one confirmed
order. It requires Sales write rights on the order and its linked lines and ordinary invoice
creation rights in Accounting. The admitted company is applied to a new clean context before
creating a draft. The web action normalizer accepts a single-record form dialog (`target=new`) bound to
`account.view_invoice_form` and the created invoice ID.
The setting `sale.max_invoice_source_rows` bounds each source-line and tax-association scan
(default 10,000, range 1–100,000). A tax hidden by a record rule refuses the invoice. Select
**Technical → System Parameters** to change the bound. Quantity rounding uses Product Unit
precision, and Accounting resolves the journal, revenue account, receivable and tax entries.

Delivered-policy billing uses the existing sale line's rounded `qty_to_invoice`. For direct
shipments, the `sale_stock` completion hook refreshes `qty_delivered` in the line's sales unit
from its private `sale.stock.delivery.move.link`, completed direct returns and what replaced them. It sets the
source to `stock_move`, refuses manual edits on linked lines and notifies dependent stored
fields in the same transaction. Existing linked transfers are refreshed when upgrading
`sale_stock` to 1.1. A manual service line retains its normal delivery entry.

A discount line goes with the goods: each invoice and credit note brings its billed quantity to the
billed part of the goods with the same taxes, or of all goods when none has them, rounded down to the
precision of quantities. A tenth of the goods bills a tenth of the discount, and a return credits the
goods less their part of it. **Create Credit Note** on a return uses the same rule against the
original invoice. It leaves unrelated delivery charges out of the credit.
An order whose goods all wait for delivery has nothing to invoice. What
is left of a discount does not keep an order open when the rest of the goods was cancelled or returned.

A coupon line (`loyalty_code` is set) gives its points back to its card once: when the last line of that
coupon is deleted or set to quantity 0, or when its order is cancelled or deleted. Its quantity takes
no other value, it is not copied with its order, and `action_draft` deletes the lines of a card from a
cancelled order. `_confirmation_error_message` checks the minimum, the customer and the size of the
discount again, also against the goods with the same taxes. A customer who signs online is then only
told to contact the salesperson.

A customer invoice product line can supply `sale_line_id` when created or edited in draft.
Sales stores its source in `sale.invoice.item`, unique per invoice item. The link contributes
the invoice quantity or the negative of a credit quantity in the source unit. A cancelled
document contributes zero. The private link table has no end-user ACL. Changing a source
checks access to the invoice item and the affected order lines. The journal-item table and
the accounting posting actions retain their Accounting ownership.

The order's `delivery_status` and `invoice_status` are computes that `sale_stock` and the invoicing
addons override with `#[compute(override)]`.

<a id="prices-taxes-and-totals"></a>
## Prices, taxes and totals

On the order: `pricelist_id` (none: the products' sales prices; not changed once confirmed),
`currency_id` (the pricelist's, else the company's), `currency_rate` (company currency to order
currency on the order day, latest rate strictly before it, 12 decimals), `fiscal_position_id` (computed from the
customer and delivery address with `account.fiscal.position._get_fiscal_position` in the order's
company, editable), and `amount_untaxed`, `amount_tax`, `amount_total`.

- **Price.** A new product line without `price_unit`, or with a `price_unit` equal to the
  `technical_price_unit` sent with it (the line form sends its untouched default price 0 with the
  hidden technical price 0), takes the pricelist price (`ProductPricelist::get_product_price` at the
  order date), else the product's `lst_price`. A price in another currency is converted at the rate
  of the order date and rounded once, in the line's unit, to "Product Price", like the unit cost
  (`purchase_price`). The price the line was priced at is kept in `technical_price_unit`; a typed price keeps
  the technical price sent with it, so it counts as set by hand. A later change of product, unit or
  quantity prices the line again unless the same write gives a price, its price differs from
  `technical_price_unit` (set by hand), it has an invoiced quantity, or it is a down payment. On a
  quotation, a new pricelist or order date within one currency keeps hand-set prices and prices the
  other lines again; a new currency prices every product line again and converts the prices of lines
  without product. Optional products not yet added follow in the same way: a price that is not the one
  of the former pricelist and date counts as set by hand, and is converted to a new currency.
  `action_update_prices` gives product lines and these options the list price, whoever set theirs.
  A copy of an order keeps the prices, and hand-set ones stay hand-set; it has no down payments.
  The rule's minimum quantity is read in the product's unit, the line's quantity rounded at the Product Unit precision.
- **The form.** A new quotation starts with the active company (`default_get`) and a new line does
  not need a typed description: it takes the product's (an empty or null description counts as not
  typed). A new line created without `tax_ids` takes the product's taxes; a given set, the empty one
  too, is kept (copies and API calls included). After confirmation `date_order`, `validity_date` and
  `fiscal_position_id` are refused on write, and on a locked order `user_id` and `team_id`, as the
  form shows them read-only.
- **Taxes.** Not given: the product's `taxes_id` of the order company or a parent; for a line without
  product and display type, the company's `account_sale_tax_id`; then mapped with the order's fiscal
  position (`map_tax`). A new product takes its taxes again unless they are given. So does a new fiscal
  position of a quotation, chosen or found from a new customer or delivery address: its product lines
  take their taxes again, also taxes changed by hand; a line without product takes those of the
  products that were taxed like it (a discount on them), else the company's; a line without taxes
  stays without. A confirmed order keeps its taxes.
- **One save.** `write` applies the header first and the commands of `order_line` and
  `sale_order_option_ids` after it, so prices and taxes given with a new pricelist, date or fiscal
  position stay. The form shows the same prices and taxes before it is saved.
- **Amounts.** `erp_addon_account::tax::compute` on price, quantity, discount and taxes, rounded per
  line in the order currency; the order sums its lines. A group of taxes and a reverse-charge tax are
  refused by name, as on invoices; rounding on the order total is not available.
- **Derived fields.** `amount_*`, `currency_id` and `currency_rate` of the order, and
  `price_subtotal`, `price_tax`, `price_total`, `technical_price_unit` and `currency_id` of a line,
  are refused on `create` and `write`, also as `default_<field>` context keys and inside `order_line`
  commands; `technical_price_unit` is accepted with the fields a line form changes together
  (`price_unit`, product, unit, quantity), where it tells a price the form proposed from a typed one:
  a `price_unit` equal to it is replaced by the computed price, a different one is kept with it, so
  the line counts as priced by hand.

<a id="screens"></a>
## Screens, menus and the Sales application

`sale` ships the views in `views/sale_order_views.xml`: the search view `view_sales_order_filter`,
the lists `view_quotation_tree` and `view_order_tree`, the form `view_order_form`, and the default
list and form of `sale.order.line` (`sale_order_line_view_list`, `sale_order_line_view_form`), which
the form's `order_line` field shows; a line opens in its form as a dialog. The actions
`sale.action_quotations` and `sale.action_orders` have no domain and no context. The menus of
`views/sale_menus.xml`: `sale_menu_root` (Sales, salespeople) with `sale_order_menu` (Quotations,
Orders, Customers) and `menu_sale_config` (Sales administrators: Sales Teams).

The root menu ships inactive. The data-only addon `sale_management` (depends on `sale`, no crate)
is the Sales application: its data file sets `sale.sale_menu_root` active. Uninstalling it leaves
the menu active while `sale` stays installed: a data-only addon cannot undo its data, and an
uninstall hook would have to be linked into every binary that reads the addon folder. Extend a Sales screen with an inheriting
view of these ids; add a menu under `sale.sale_order_menu` or `sale.menu_sale_config`. What each
screen does and does not do yet: `docs/design/sale-orders-views-matrix.md`.

<a id="configuration"></a>
## Configuration

| Value | Home | Default |
|---|---|---|
| Order number prefix, padding, next number, step | fields of the `sale.order` sequence record; a record per company may be added | `S`, 5, 1, 1 |
| Default invoicing policy | field `sale_invoice_policy` of the company, on its form; per product `invoice_policy` | ordered quantities |
| Lock confirmed sales | declared setting `sale.lock_confirmed_sales`, global, read by internal users, written by the system administrator | off |

<a id="access"></a>
## Access

The rows of `security/ir.access.csv` (reference `odoo/addons/sale/security/ir.access.csv:32-41`):

| Group | `sale.order` | `sale.order.line` |
|---|---|---|
| `sales_team.group_sale_salesman` | `cru` on own and unassigned orders | `crud` on lines of own and unassigned orders |
| `sales_team.group_sale_salesman_all_leads` | `cru` on every order | `crud` on every line |
| `sales_team.group_sale_manager` | `crud` | `crud` |

"Own and unassigned" is the domain `['|', ('user_id', '=', user.id), ('user_id', '=', False)]` on
the order and the same over the stored `salesman_id` on the line. The company rule of each model is generated from its `company_access` declaration: an order by its
`company_id` (exact, no empty company), a line by its own stored `company_id` (the order's) and through its order. The Sales administrator also
creates and changes partners, and manages pricelists, pricelist rules and activity types.

The five feature groups (`sale.group_auto_done_setting`, `group_discount_per_so_line`,
`group_warning_sale`, `group_proforma_sales`, `group_services_and_material`) are light feature
groups (`res.groups._get_light_group_xmlids`, extended in `src/res_groups.rs`): no implied group, no
access row, held by nobody until a setting switches them on. The lock is the declared setting
`sale.lock_confirmed_sales`; the other four switches come with the Sales settings page. A satellite
addon that adds a Sales role declares its own order and line rows.

<a id="direct-stock-delivery"></a>
## Direct stock delivery

The native `sale_stock` addon is eligible for auto-install when the install operation sees Sales
and Stock Account. Ordinary upgrades of existing Sales and Stock Account installations keep an
absent bridge uninstalled. For those databases, upgrade the installed addons and then install
`sale_stock` with the accepted active candidate. It consumes
`sale.order._action_confirm` and keeps the resulting transfer and move origin links in
`sale.stock.delivery.link` and `sale.stock.delivery.move.link`. A client can save
`sale.order.warehouse_id` before calling the ordinary confirmation method. With an empty field
the bridge uses the company's sole active warehouse with an attached delivery route, if any.
An explicit warehouse choice always requires a supported route for goods. Stock Manager can
manage warehouse delivery topology through the existing Inventory access policy.

The branch accepts an active one-step warehouse with a single outgoing make-to-stock rule.
Record and field access to the complete source membership is checked as the caller. This includes
the full conversion ancestry and fields of both the sale and inventory units, before Stock
elevation. Stock creates and confirms only the admitted transfer and moves. The bridge uses the native
`Env::without_default_overrides` scope for these writes and their nested reservations. Stock's
declared defaults continue to apply. Ordinary Stock actions keep their configured defaults. The
base Sales confirmation
savepoint encompasses Stock writes, links, and later Sales hooks. Sales users retain their
ordinary Stock access. The system parameter `sale_stock.max_confirmation_source_rows` bounds
the number of orders and their source lines per confirmation call, including service and
display lines in admitted orders. Its default is 10,000 and its permitted range is 1–100,000.

The link rows record runtime origins. The reference has no shipped default sales orders or
moves to link. For deployment, upgrade Inventory and verify the configured warehouses before
enabling orders through the bridge. Inventory 1.13 supplies a missing route on existing active
one-step warehouses whose outgoing operation and locations match standard topology. It
preserves any attached route. Sales cancellation requires its linked transfer to be cancelled in
Inventory. `SPEC-SALEDEL` defines the acceptance cases.

A confirmed, unlocked order keeps its transfers in line with its lines. What is ordered, less what is
delivered (without returns) and what is on an open transfer, gets a transfer. A replacement made with
**Exchange** on a return is such a transfer: `qty_delivered` counts it once it is done. A changed
quantity never resizes it:

- A new goods line and a raised quantity extend the open transfer of the line, in every step of a
  staged warehouse. When the line has none, or a step of it is finished, the save creates one further
  transfer for all lines it changed. A lower quantity reduces the open transfers, the newest first.
- `sale.order.action_create_delivery` (**Create Delivery**, shown while `delivery_missing` is set) does
  the same for goods whose transfer was cancelled or closed short.
- Setting a cancelled order back to a quotation detaches its lines from the cancelled transfers, and
  the next confirmation creates a new transfer. The cancelled ones stay listed on the order.
- A later step of a staged warehouse reserves and moves at most what the step before it finished. The
  rest stays on a backorder in state `waiting` until more arrives. When the step before it is closed
  short, the open demand behind it is reduced to what arrived, or cancelled when nothing is left.
- A new delivery address or promised date is written to the open transfers of the order. An address
  with another customer location is refused while a transfer to the old location is open.

A follow-up transfer is a first-class delivery of the order: each has its own
`sale.stock.delivery.link` row, and its moves name the first move of the line as
`backorder_root_move_id`, so the delivered quantity counts them together. A line that already
moved one product does not send another one.

<a id="not-built-yet"></a>
## Not built yet

Chatter tracking of the salesperson and team (tracking of recomputed fields is not built). The
partner's own pricelist and fiscal position defaults beyond `_get_fiscal_position`, the discount
computed from a pricelist rule, currency conversion inside a pricelist; automatic cancellation of linked draft invoices when the order is cancelled; the signature fields; default search filters of the two actions.

The original direct delivery exposes its source through the computed field `stock.picking.sale_order_id`. Both directions resolve the immutable transfer association and apply the caller’s read access to each endpoint.
