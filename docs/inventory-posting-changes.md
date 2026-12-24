# Inventory posting changes

## Upgrade and configuration

Upgrade Stock, Accounting and Inventory Accounting together on a database copy first. Keep invoice-date costs disabled until the purchase, sales, return and period-close suites and your opening reconciliation pass. An unset start date preserves immediate delivery expense recognition. Existing Vendor bill rules are retired and identified in the rule list. Review Supplier receipt rules because receipts and bills must clear the same GRNI account.

On an Inventory Loss location, **Use for inventory counts** selects the company’s count destination. Unset this on the old location first. If no destination is designated, the first count creates a dedicated location. Inventory loss rules apply on the outbound side for shortages and on the inbound side for gains. Scope priority is variant, template, closest category, class and general. Within the same product scope, location takes priority over warehouse, then operation. Omit the operation to use the same expense account for both directions. Use Preview Posting Accounts to check the winning rule.

## Published changes

Accounting managers can save new draft rules on a published book. Existing published rules keep their own checks. Enter a reason for edits to a published configuration. Enter an effective date for account changes. The date must be no earlier than today and after the book’s latest posting. An earlier date resolves the previous accounts from the first subsequent revision. The form displays the most recently entered configuration, including a scheduled change. Preview a specific accounting date to see the effective accounts.

A new book needs a **Cost variance** account under every costing method. A vendor return settles the purchase price while stock leaves at its current cost, and the difference goes there. A later revision can replace this account but not remove it. Books published before this rule keep posting. If the account is missing, **Optional accounts and operations** on the book says so. Add it there as a dated account change.

The first implementation deliberately checks open inventory, allowance and work in progress conservatively across the book or company. Reconcile these accounts before a change. Change a balance-bearing account on the company business date so a balance cannot accumulate between validation and a future switch. The immutable log shows the actor, UTC time, changed fields, effective date and reason. Unpublishing is available only while the configuration is unused. Resolve any outstanding clearing amounts and review future assignments before enabling a new posting policy.

## Invoice-date expenses

Install Sales integrated with Inventory. Assign **Stock Interim (Delivered)** as a separate current asset on a primary book. Set the recognition start date. A rule may override the account. Linked sales order deliveries use the interim account. POS and other unlinked deliveries retain direct cost recognition. Supplier-to-customer dropshipments have no owned inventory issue. Use a dedicated inventory loss location to expense samples and donations.

An invoice consumes eligible deliveries in order. Draft lot choices use one lot name and quantity per line separated by an equals sign. A pre-delivery estimate uses reservations or a pool unit cost. Actual delivery replaces the estimate and posts the difference. Posted allocations retain their source account and lot. A price-only adjustment skips stock clearing. Goods reversals check the returned quantities. The delivered reconciliation page on the book separates billed and unbilled amounts per sales order line and account. Its balance reflects the current ledger.

Before activation, test a delivery across month-end in both document orders, concurrent claims on one serial, partial invoices, returns and credit notes, reset and repost, delayed price adjustments, mixed lots and booked account changes. Compare the report to the general ledger by interim account and verify that invoice output never contains cost amounts.
