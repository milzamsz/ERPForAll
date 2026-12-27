# Manufacturing

Install the **Manufacturing Suite** (`manufacturing`) for planning, production, barcode entry, inspection, subcontracting, cost accounting and lot traceability. Assign operators to Manufacturing Operator, staff who publish definitions and plan supply to Manufacturing Planner, and staff who close orders to Manufacturing Manager. Purchasing, quality and accounting actions also use the permissions of their respective applications.

## Prepare a definition and release an order

1. In **Manufacturing → Configuration → Work Centers**, enter each center's company and capacity. Use **Planning → Shifts and Downtime** to define when the center can be scheduled.
2. Under **Bills of Materials and Recipes**, create a revision for the finished product. Choose discrete assembly or process manufacturing, enter its effective dates and base output, and add ordered operations. Enter components and outputs in each product's stock unit. Include one primary output matching the product and the base quantity. Enter the expected minutes of each operation for one base output. The planned time of an order grows with its quantity: 10 minutes for a base output of 1 become 400 minutes for an order of 40. Set **Time basis** to **Fixed per order** when the time does not depend on the quantity, for example for an oven or a set-up. An operation done by a vendor needs the vendor, the purchased service, the item that comes back and an internal bin for the goods at the vendor. That bin must lie in the warehouse of the order.
3. Publish the revision. To change a published definition, use **New Revision**, end the old revision and publish the new one. A quality control point that is linked to an operation also applies to its copy in the new revision. An operation that you delete and enter again needs a control point of its own. **BoM Overview** shows material requirements and current material costs through subassemblies. The date selects the applicable revisions. Fixed inputs retain their quantity when the batch size changes. Inspect a component row to see its unit and product.
4. Under **Operations → Manufacturing Orders**, select the revision, warehouse, locations, quantity and scheduled date. Release the order to generate its operations and material requirements. Each released order retains the requirements of its revision. Planned quantities have as many decimals as the **Product Unit** precision allows, so that they can be posted in full.
5. On **Shop Floor**, start the assigned operation, record material consumption and output, and finish each operation. Specify the lot or serial for tracked materials. Post a correction against its original transaction to retain the audit trail. The manufacturing order links to the resulting inventory and cost records.

## Correct, finish or cancel an order

Correct a posting on the order itself: an **Unbuild** or **Rework** transaction names the original one and takes its quantity back. The stock transfer of a posting cannot be returned, because the order would keep the old quantity.

When a batch yields more than the order quantity, a Manufacturing Manager posts the extra output as a production transaction with a reason. It takes no more material than the plan, and the settlement divides the cost of the order over everything that was received. When it yields less, the manager selects **Accept Actual Yield**.

When a vendor returns fewer good pieces for good, a Manufacturing Manager selects **Accept Vendor Shortage** on the operation after the last receipt and enters the reason. The operation and the order can then be finished. The service purchase order may stay as it is or be lowered to the quantity that came back.

An output that failed its inspection waits until a retest passes or its hold is released. An Inventory Administrator who is also a Manufacturing Quality Inspector writes the reason on the inspection and selects **Release Quality Hold**. The inspection stays failed in the history, and the output can be received.

A Manufacturing Manager stops an order that will not be made with **Cancel Order** and enters the reason. First take back everything that is posted, the outputs before the components, and pause a running operation. The open operations then leave the shop floor and the schedule, and the next plan proposes the demand again. If an outside operation has a service purchase order, cancel that first. If a batch gave no usable output, take its components back with **Unbuild**, record them as **Scrap** and cancel the order. Delete an order that is still a draft.

## Cost an order

These steps need inventory accounting with a **Work in progress** account on the posting book.

While an order is open, each receipt takes the cost of its own units: the material cost at the planned quantity, divided over the planned output. It does not matter whether the material was issued at once or together with each batch. A receipt never takes more than the order still has in work in progress. Units that come back after rework or unbuild return at the cost with which they left.

### Wages, machine time and late bills

First post the wages, overhead or vendor bill as a debit on the work in progress account. When production is finished, select **Add conversion charge** on the order and choose that debit. **Allocate to receipts** divides the charge over the finished goods. **Submit allocations** sends all of them for approval, and another Accounting Manager uses **Approve and post allocations**. If one allocation cannot be posted, none of them is. One debit can serve several orders until its amount is used.

If only a part of a charge is posted and the rest must change, withdraw the submitted allocations and reset the drafts. The posted part stays. Correct the date or the amount and allocate again: only the open part is divided, over the receipts that have none of it yet. A bill that arrives after the order was closed is charged in the same way, and the order stays closed. If output of that order was reworked or unbuilt, a part of the bill comes back to work in progress. Use **Prepare settlement** once more, then submit and approve it, to move that part to the finished goods.

### Settle and close

The settlement moves the remaining difference between the cost of the order and the value of its receipts, for example after a short close or extra material. An accountant uses **Prepare settlement** and **Submit settlement**, and another Accounting Manager uses **Approve and post settlement**. The **Cost settlement** tab lists the adjustments. One round is enough, also for an order with rework. If the cost of the order changes in the meantime, select **Withdraw settlement** and prepare it again. The order can then be closed. Closing also requires that every recorded charge is posted in full.

The finished goods can move on before a charge or a settlement is approved. It is then posted on the day of approval, and the part that belongs to goods already gone goes to their cost of sales.

### Open orders at go-live

A posting book has no cost for material that was issued before its first day. An order that was open on that day still receives output and closes, but its earlier material is not in the value of the output. Post the opening work in progress as a debit on the work in progress account. When the order is produced, add it to the order with **Add conversion charge**. The book cannot give back the cost of an earlier issue: add the unused units to stock with a physical count instead of an unbuild.

## Plan supply

Set the warehouse and date range in **Planning → Warehouse Plans**. Open **Forecast Products** and add supply rules for the products to plan. **Prepare Forecast Grid** creates missing weekly forecast cells. Running it again preserves values that planners have already entered. **Calculate Requirements** produces proposals for review. The forecast of a week that is over no longer counts as demand. Supply that is already late is proposed to start today, with the recipe that is effective today. Set a **Safety stock** on a supply rule to keep a buffer: when demand would take the stock below it, the proposal also fills the buffer. Use **Approve Supply** to create a manufacturing order or a request for quotation for the warehouse of the plan, and **Open Supply** to inspect it. To withdraw a manufacturing order that is still a draft, delete it and calculate the requirements again.

**Schedule Operations** uses the available shifts, capacity and downtime. An operation that is longer than a shift goes on in the next shift. Time stays free for the rest of a paused operation. An operation that runs longer than expected keeps its place at the work center until it is paused or finished. If some operations find no free slot, a message names them, their planned dates are emptied and all other operations are scheduled. Review the result under **Work Center Schedule**.

In **Master Production Schedule**, each product has a block of weekly quantities in its stock unit. Edit **Forecast** to change expected demand. The opening stock carries forward from the previous projected balance. Effective demand includes actual requirements and the forecast still outstanding after sales are accounted for. Firm replenishment contributes to projected closing stock. Suggested replenishment shows the supply proposals awaiting review. Weeks before the current week retain their recorded forecasts and show a dash for unavailable inventory projections.

## Try the demo definitions

When demo data is enabled the suite creates three editable revisions in Main Company. Publish the desired revision and receive the required components into the warehouse before posting consumption.

| Definition | Workflow to try | Evidence to check |
| --- | --- | --- |
| Display rack assembly | Fit a frame and two fastener kits, then inspect and pack one rack. When outsourcing an operation, configure its vendor and purchased service and use the vendor movement form for supply and receipts. | Operation timer history, component postings, the service purchase order and its transfer. |
| Cocoa drink mix · 20 kg | Blend 8 kg of cocoa powder with 12 kg of sugar, identify the input lots and finished lot, and complete the packaging operation. | Open an input lot and select **Downstream lots** to see the output. Once the lot is delivered, **Potentially affected deliveries** opens the customer transfers. |
| Water-based sample paint · 10 L | Mix base and colorant, then fill the primary output and a separate 0.2 L reference sample. Use a production transaction linked to the original posting when reworking a quantity. | Posted lots, quantities, by-product cost allocation and residual WIP in **Cost distributions**. |

Under **Performance**, inspect operation-time variance, output and scrap, or work-center effectiveness. The effectiveness review uses shift capacity, recorded operating time and posted production evidence for the selected period. Scrapped and reworked units count as made but not as good. An unbuild takes back the output of its original posting.
