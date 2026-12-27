# Inventory posting changes

## Upgrade and configuration

Upgrade Stock, Accounting, Purchase (if installed) and Inventory Accounting together on a database copy first. Keep invoice-date costs disabled until the purchase, sales, return and period-close suites and your opening reconciliation pass. An unset start date preserves immediate delivery expense recognition. Existing Vendor bill rules are retired and identified in the rule list. Review Supplier receipt rules because receipts and bills must clear the same GRNI account.

On an Inventory Loss location, **Use for inventory counts** selects the company’s count destination. Unset this on the old location first. If no destination is designated, the first count creates a dedicated location. Inventory loss rules apply on the outbound side for shortages and on the inbound side for gains. Scope priority is variant, template, closest category, class and general. Within the same product scope, location takes priority over warehouse, then operation. Omit the operation to use the same expense account for both directions. Use Preview Posting Accounts to check the winning rule.

## Published changes

Accounting managers can save new draft rules on a published book. Existing published rules keep their own checks. Enter a reason for edits to a published configuration. Enter an effective date for account changes. The date must be no earlier than today and after the book’s latest posting. An earlier date resolves the previous accounts from the first subsequent revision. The form displays the most recently entered configuration, including a scheduled change. Preview a specific accounting date to see the effective accounts.

A new book needs a **Cost variance** account under every costing method. A vendor return settles the purchase price while stock leaves at its current cost, and the difference goes there. A later revision can replace this account but not remove it. Books published before this rule keep posting. If the account is missing, **Optional accounts and operations** on the book says so. Add it there as a dated account change.

The first implementation deliberately checks open inventory, allowance and work in progress conservatively across the book or company. Reconcile these accounts before a change. Change a balance-bearing account on the company business date so a balance cannot accumulate between validation and a future switch. The immutable log shows the actor, UTC time, changed fields, effective date and reason. Unpublishing is available only while the configuration is unused. Resolve any outstanding clearing amounts and review future assignments before enabling a new posting policy.

## Stock account and cost method of goods on hand

Goods on hand stay on the stock account and cost method with which they were booked. A new category of a product, a new parent of a category, and the start or end of a posting rule are therefore refused while they would give goods on hand another stock account or cost method. The message names the products. Make the change when no stock is on hand, or first publish a posting rule for the product that keeps the present account and method. A rule can start on the day after the latest posting of the product. A change between average and periodic average on the same account is allowed, and **Cost Method Transitions** carries the balance over.

If an earlier version accepted such a change, every receipt and delivery of the product is refused with both accounts or methods in the message. Restore the category, or publish the posting rule for the product.

## Openings and dates of cost adjustments

On activation, keep the links between open purchase orders and their receipts. Set the **Opening Clearing** account before billing goods received before activation. If 60 units arrived before the book started and 40 afterwards, a bill for 100 at the same unit price clears 60 against opening clearing and 40 against receipts not invoiced. **Inventory Bill Clearing** shows both parts and the linked journal entry. The calculation includes non-recoverable tax charged to the item, deducts earlier bills and credits, and uses the company currency increment. A partial credit reduces the valued portion first. A reversal uses the opening account of the original entry.

Upgrade Inventory Accounting to 1.11 with Purchase Stock. Compare previously posted bills for pre-activation receipts to the opening and clearing accounts before entering further bills. The upgrade preserves prior entries and does not reclassify them retroactively.

To review several products, select the openings or period closes in **Inventory Cost Adjustments** and choose **Submit Openings and Closes** under **Actions**. A different Accounting Manager selects the submitted documents and chooses **Approve Openings and Closes**. A failed product is named in the result and stays at its previous step. Refresh the list before correcting and retrying those documents.

The opening stock of a product can be entered after its first standard price and still have the first day of the book as its date. The stock is valued at the standard price, and the difference to the opening amount goes to the cost variance account. An opening that is imported from the general ledger keeps the amount of the ledger: post **New standard cost** again to move its difference. A product with an opening or a movement in the book takes no further opening.

To correct a posted **Opening inventory** amount under moving average or FIFO, create a **Receipt cost correction** in the same book. Select the opening distribution as **Original Receipt**. Enter the signed difference in total cost and give the reason. A second manager approves it. The entry uses the original opening clearing account and divides the correction between stock still held and goods already issued. It leaves quantities unchanged. Imported opening debits require reconciliation with their original general ledger entries.

You can prepare a cost adjustment before its accounting date, but you can only submit and approve it from that day on. A posting on a later day would stop every movement of the product until then. If an earlier version posted such an adjustment, the product moves again on its date.

## Closing a month after the next one started

A **Period close** can be posted when the goods of the next month already moved, as long as the accounting period of its date is open. The close takes the quantity and value that the product had at the end of its date, and its entry has that date. Movements of later days keep their cost. **Preview Close** shows the closing stock of that day.

Select open regular periods in **Fiscal Periods** and choose **Prepare Inventory Closes**. This creates a draft per primary periodic-average pool with movements that still needs a close. It skips existing drafts and submitted or posted closes. Review the dates and amounts in **Inventory Cost Adjustments** before submission.

With the periodic weighted average, close the months in their order. Goods that left after the closing date did so at the cost before the close, so the stock can be left with a small difference, also when nothing is on hand. The next close puts that difference on the goods issued in its own month. Units that a customer brought back after the closing date keep the cost at which they came back.

The fiscal close accepts a product whose periodic average was closed on the last day of the month or on a later day, because a later close also settles the months before it.

## Differences between receipt and vendor bill

A receipt enters stock at the unit price that the purchase line has at that moment. A price changed between two receipts applies to the goods that still arrive. Earlier receipts keep their value. A replacement received through **Exchange** or by reversing a vendor return uses the same purchase line and receipt clearing account. A bill at another price leaves the difference in the receipt clearing account.

Open the bill in **Accounting → Accounting → Inventory Valuation → Inventory Bill Clearing**. **Review price difference** prepares a cost adjustment for each open receipt, and another Accounting Manager approves it. The goods can move on in the meantime. The adjustment is posted on its own date while the product's valuation has no later movement and the inventory period is open. After that it is posted on the day of approval. The part that belongs to goods already gone is posted to their cost of sales. The same dates apply to the requests of a landed cost.

A vendor return leaves the clearing account at the price that was billed, with the posted differences of the returned units. A vendor credit for the same quantity and price then settles it. If all units went back and a difference remains, no receipt can take it. Post a journal entry that moves it from the receipt clearing account to the cost variance account. This also applies to returns that an earlier version posted at the ordered price after an approved difference.

For a fully non-recoverable purchase tax, select **Include in Inventory Cost** before using it on an order. The tax needs a non-negative rate, no reverse charge and no share in tax closing. Leave the tax accounts blank or choose expense accounts on both distributions. A receipt takes its share of the order tax. The corresponding tax item of the vendor bill clears with the goods, including on a return and credit. **Review price difference** includes the difference in these taxes. Do not add them again as landed costs.

The option is off by default. The upgrade leaves existing orders and posted balances unchanged. Duplicate a tax already in use to change the setting for new purchases. If a bill expensed an unmarked tax, you can still add it to inventory through a landed cost on the receipt with the same expense account.

Goods that you received or delivered before the start date of the book have no entries in it. You can still return them. They leave or enter stock at the present unit cost. A vendor return is posted against the account of the original bill, or against the receipt clearing account if there is no bill. A customer return is posted against the cost of sales.

A customer can bring goods back to another warehouse than the one that sold them, also when each warehouse has its own cost pool. They enter that warehouse at the cost of the original delivery, on the stock account of that warehouse. A cost correction that is approved later does not follow them. Its share for the returned goods stays in the cost of sales. A vendor return leaves from the warehouse that received the goods.

## Invoice-date expenses

Install Sales integrated with Inventory. Assign **Stock Interim (Delivered)** as a separate current asset on a primary book. Set the recognition start date. A rule may override the account. Linked sales order deliveries use the interim account. POS and other unlinked deliveries retain direct cost recognition. Supplier-to-customer dropshipments have no owned inventory issue. Use a dedicated inventory loss location to expense samples and donations.

An invoice consumes eligible deliveries in order. Draft lot choices use one lot name and quantity per line separated by an equals sign. A pre-delivery estimate uses reservations or a pool unit cost. Actual delivery replaces the estimate and posts the difference. Posted allocations retain their source account and lot. A price-only adjustment skips stock clearing. Goods reversals check the returned quantities. The delivered reconciliation page on the book separates billed and unbilled amounts per sales order line and account. Its balance reflects the current ledger.

Before activation, test a delivery across month-end in both document orders, concurrent claims on one serial, partial invoices, returns and credit notes, reset and repost, delayed price adjustments, mixed lots and booked account changes. Compare the report to the general ledger by interim account and verify that invoice output never contains cost amounts.
