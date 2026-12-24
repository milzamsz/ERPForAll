# Purchase Payment Status (spec)

Status: implemented in `addons/purchase_payment_status`. Where the review amendment at the end differs from an
earlier section, the amendment is what the code does.

## Purpose

A buyer opens a purchase order and sees at once whether its vendor bills are unpaid, partly paid, paid, overdue,
blocked or reversed, and how much is still owed. This is the purchase side of the `sale_payment_status` addon
(sales order, customer invoices). Accounting stays the source of truth: the addon reads posted vendor bills and
vendor credit notes and writes nothing.

New addon `purchase_payment_status`, depends on `base`, `web`, `purchase`, `account`.

## Where it comes from

Behaviour reference: the OCloud module `oc_purchase_payment_status` (Odoo 20, LGPL-3). This spec restates
its observable rules in our own words. No code is copied (`AGENTS.md` rule 4); the implementation follows
`addons/sale_payment_status`.

## Which documents count

A posted vendor bill (`in_invoice`) or vendor credit note (`in_refund`) linked to the order through
`purchase.direct.bill.line` or `purchase.deposit.item` (`order_id`, `bill_id`). The **Vendor Bills** button uses both links
(`bill_buttons.rs`, `ORDER_BILLS`), so the status and the button never disagree.

- Draft and cancelled documents are ignored.
- Only documents the caller may read are counted, as `purchase::readable_links` already does. A user never sees
  amounts from a bill they cannot open.
- A linked bill must keep the order's currency (`direct_bill_integrity.rs` already refuses otherwise), so no currency
  conversion is needed. If a document in another currency is ever found, the compute fails loudly with a clear
  message, as the sale addon does.

## Fields on `purchase.order`

Computed, read-only, not stored in v1. Amounts are in the order currency.

| Field | Type | Meaning |
|---|---|---|
| `payment_status` | selection | One of the eight statuses below, or `unavailable` (review amendment). |
| `amount_billed` | monetary | Posted bills minus posted credit notes ("Net Billed"). |
| `amount_paid` | monetary | `amount_billed - amount_due`. Credit notes are not payments. |
| `amount_due` | monetary | Open balance of bills minus open balance of credit notes. Negative when the vendor owes us. |
| `has_overdue` | boolean | An open bill is past its due date. |
| `oldest_due_date` | date | Earliest due date among overdue open bills. |
| `days_overdue` | integer | Days from `oldest_due_date` to today; 0 when nothing is overdue. |

"Today" is the company's business date (`erp_addon_base::company_calendar::business_date`), not the server clock.

## Status rules

The first rule that matches wins.

1. **No Bill** (`no_invoice`): no posted bill or credit note.
2. **Over Paid** (`over_paid`): `amount_due < 0`.
3. **Reversed** (`reversed`): `amount_due == 0`, there is at least one bill, and every bill is in payment state
   `reversed`.
4. **Blocked** (`blocked`): any posted document is in payment state `blocked`.
5. **In Payment** (`in_payment`): `amount_due == 0` and a bill is in payment state `in_payment`.
6. **Paid** (`paid`): `amount_due == 0`.
7. **Partially Paid** (`partial`): `amount_paid > 0` and `amount_due > 0`.
8. **Not Paid** (`not_paid`): everything else.

A document in payment state `paid`, `in_payment` or `reversed` counts as settled (open balance 0) whatever its
residual. An open bill with a due date before today makes the order overdue. Settled bills are never overdue.

## Test vectors

Business date 2026-06-15. Amounts in one currency. A row is one order.

| Documents (total / residual / payment state / due) | Status | Billed | Paid | Due | Overdue |
|---|---|---:|---:|---:|---|
| none | No Bill | 0 | 0 | 0 | no |
| bill 100 / 100 / not_paid / 2026-05-01 | Not Paid | 100 | 0 | 100 | yes, 45 days |
| bill 100 / 60 / partial / 2026-07-01 | Partially Paid | 100 | 40 | 60 | no |
| bill 100 / 0 / paid | Paid | 100 | 100 | 0 | no |
| bill 100 / 0 / in_payment | In Payment | 100 | 100 | 0 | no |
| bill 100 / 0 / paid + credit note 30 / 30 / not_paid | Over Paid | 70 | 100 | -30 | no |
| bill 100 / 0 / reversed + credit note 100 / 0 / reversed | Reversed | 0 | 0 | 0 | no |
| bill 100 / 100 / blocked | Blocked | 100 | 0 | 100 | no |
| bills 100 open (due 2026-05-10), 50 open (due 2026-04-01), 200 paid (due 2026-04-01) | Partially Paid | 350 | 200 | 150 | yes, 75 days |
| bill 100 / 100 / paid / due 2026-01-01 | Paid | 100 | 100 | 0 | no |

These come from the unit tests of the sale addon (`addons/sale_payment_status/src/status.rs`), so the two addons stay
aligned.

## User interface (v1)

- Purchase order form: a **Payment** group with the status badge, `amount_billed`, `amount_paid`, `amount_due`,
  `has_overdue`, and (when overdue) `oldest_due_date` and `days_overdue`. It inherits `purchase.purchase_order_form`.
- Purchase orders list (`purchase.purchase_order_list`): `payment_status` shown, `amount_due` optional.

## Security

No new model and no new access rows. The fields follow the order's access. The values depend on the caller, because
only bills the caller may read are counted, so the compute declares `uid` and `allowed_company_ids` as context, as the
sale addon does.

## Decisions that differ from the reference

| Topic | Reference | This spec | Why |
|---|---|---|---|
| Visibility | Computed as superuser: anyone who opens the order sees every amount | Only bills the caller may read | Matches `sale_payment_status` and the Vendor Bills button; no leak of bill amounts. |
| Storage | Stored fields, daily job refreshes overdue values | Computed on read, no job | No stale overdue values and no scheduled job. Cost: no search or group by in v1. |
| Currency | Converts each bill to the order currency at the bill date | No conversion | Linked bills must share the order currency. Refuse loudly otherwise. |
| `invoicing_legacy` state | Treated as settled | Not applicable | The account addon has no such payment state. |
| Down payment bills | Counted | Counted | Count posted deposits and refunds once. A goods bill uses its net amount after deductions. See [order advances](order-advances.md). |

## Out of scope for v1

Search filters (Not Paid, Overdue, Due Soon) and group by status; Purchase Analysis report columns; vendor portal;
a **Bills Due** smart button; `amount_refund`, `payment_percentage` and open-bill counts. Each of these needs either
stored fields or a new view surface; add them once stored fields are agreed (decision 2 below).

## Tests

- Unit, next to the code in `status.rs` (pure, no database): every row of the vector table, plus the precedence
  between Over Paid, Reversed and Blocked.
- Registry test in `erp-suite-sale`, like `sale_payment_status.rs`: the fields exist on `purchase.order` with the
  declared types, and `purchase_payment_status` is in the addon closure. There is no `erp-suite-purchase` crate;
  `erp-suite-sale` already builds the purchase addons, so it is the nearest suite.
- Database test (needs PostgreSQL): post a bill and a credit note against an order, register a payment, and check
  the status and amounts after each step; a user without read access to the bill sees `No Bill`; a bill in another
  currency makes the compute fail with the documented message.

## Open decisions

1. **Visibility.** Keep access-filtered amounts (recommended), or show every user the full amounts like the reference?
2. **Stored or computed.** Computed in v1 (recommended) and no search by status, or stored fields plus a daily job
   to get search, grouping and the analysis report?
3. **Surface.** Form group and list column only (recommended for a first PR), or also the Bills Due button now?
4. **Shared logic.** Copy the small pure `status.rs` into this addon (recommended: addons may depend only on the SDK
   and their own closure, and a purchase addon must not depend on the sale one), accepting that the two copies share
   test vectors rather than code?
5. **Branch.** This addon follows `sale_payment_status`, which is not on `upstream/main` until PR #246 merges. Start
   the implementation branch now from `upstream/main` (independent crate, no code shared), or wait for #246?

## Review amendment: visible-document scope and unattributable amounts

Both order addons use the shared accounting summary. The status describes readable
posted documents only, not an assurance about all documents on the order.
`no_invoice` means no readable posted documents. No hidden-document count or amount
is exposed. If a readable document spans several orders or uses another currency,
`unavailable` is returned; amount fields are zero placeholders hidden in the form.
API callers must check the status. Do not sum these fields across orders. No allocation
or conversion policy is invented. The purchase list shows status but no due amount.
This supersedes earlier statements about failing the form on currency mismatch.
