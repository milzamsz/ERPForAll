# Everyday operating procedures

Use a demonstration company to practise. Each procedure ends with a result you can check. Menus depend on the installed addons, your company and your role.

For a new installation, start with [company and app selection](install.md#guided-setup-and-database-manager). For day-to-day navigation, see [dashboard layouts](workspace.md#arrange-a-dashboard), [contact maps](workspace.md#locate-customers-and-vendors) and [assistant controls](workspace.md#work-with-the-assistant).

## Administration and reporting

### Run a contextual action

In **Settings → Technical → Actions → Server Actions**, choose the target model and an action such as Update Record. Configure one field change, then select **Create Contextual Action**. As the intended operator, select one demo record in the target list and run the action from **Actions**. Reopen the record to check the value before using the action on a larger selection. See [server action configuration](server-action-configuration.md).

### Inspect a document sequence

Open **Settings → Technical → Sequences & Identifiers → Sequences**. Find the document sequence and check its company, prefix and next number against an issued document. The standard Settings role has read access to the general sequence model. For a warehouse operation, inspect its own operation-type numbering configuration before requesting a change.

### Start without demonstration transactions

In the setup wizard, leave **Include sample data** off. For a [scripted Docker installation](docker-image.md#choose-the-initial-apps), use `--without-demo`. For manual database initialization, run `erp db init --help` and supply `--without-demo` along with your database and configuration arguments. Install the required addons, inspect their configuration records and check the sales and purchase order lists. Import the customers and vendors you need. This option controls initial demo loading. Applying it to an existing database will not remove earlier transactions.

### Set up approval stages

In **Settings → Approval Workflows**, select the operation and company, arrange the stages, assign reviewers and publish the workflow. Exercise it with a demo requester and reviewer. For purchasing, configure the PO approval threshold and try quotations on either side of it in the same company. Check who can approve and which order waits for approval. Verify the operation-specific integration before relying on a workflow to block a sales confirmation or invoice posting.

### Identify the active view

Enable developer mode and open the list or form you are investigating. Open the technical inspector and record the model, view type, view ID and action ID. Inspect the available field names and types. Include the parent view when reporting a problem in a dialog. See the [technical inspector guide](developer-technical-inspector.md).

### Enter a weekly forecast in a grid

With warehouse planning and grid support installed, open **Warehouse Plans**, choose a warehouse and planning horizon, add a product and select **Prepare Forecast Grid**. Enter a forecast quantity for one week and reopen the grid to check the same product and week. For comparison, the [sales quota and campaign grids](workspace.md#compare-periods) show read-only measures.

### Reuse a custom search

In a list, open **Add Custom Filter**, select a field, operator and value, then apply it. Add a grouping with **Group By** and save the search as a favourite. Reopen it and check one matching record and one record you expect it to exclude.

## Sales

### Choose the shipping warehouse

Create a quotation with a product to deliver. If the warehouse is blank, confirm the quotation. When exactly one eligible shipping warehouse exists, the order can use it automatically. When several qualify, select the warehouse explicitly. Open the delivery and verify its source warehouse and operation type.

### Accept a customer quotation

1. Sales creates a quotation for the contact linked to the customer's portal account. Enable online signatures and **Require Signature**. Review the recipient, message and link in **Send by Email**, then send the quotation.
2. The customer opens the link, signs in, and reviews the quantities, prices, taxes, total and terms. They can also open **My Quotations** in their portal.
3. The customer checks **I accept the quotation and its terms** and selects **Sign and confirm**.
4. Sales reopens the order and checks its confirmed state, **Signed By** and **Signed On**. The customer can reopen the acceptance receipt. Repeating the submission preserves the first signing time.

If the offer changed during review, reopen it and read the revised terms before accepting. Expired, locked or payment-required offers need the salesperson's attention.

### Cancel a sales order

Open the order and inspect linked deliveries and invoices. Cancel an open delivery that will no longer ship. Handle goods already delivered through a return. A posted invoice prevents cancellation. Once eligible, cancel the sale and check the related draft invoices. Use **Set to Draft** if revising the order.

### Explore sales results

Open **Sales Analysis**, set the company and dates, then group by customer or product. Switch between Pivot, Graph and List to investigate the same order lines. Use **Sales Report** or **Sales by Product** for structured output. Align filters and measures before comparing totals.

## Purchasing

### Order additional goods

For more units of a product on the confirmed PO, raise the quantity on its line and save: the open receipt asks for them, or a further receipt is created. For other items, open the confirmed PO and check its receipt. Create a new RFQ for the additional items, reference the original PO where appropriate, and confirm the RFQ. Open the new receipt and verify the added demand. This keeps a supplier order behind each receipt.

### Select purchase taxes

Open a draft RFQ, add a product, then open **Taxes** on the line. Search for a purchase tax and a sales-only tax with similar names. The purchase tax should be available to select. Apply it and check the order total.

### Cancel a purchase order

Inspect the receipts and bills linked to the PO. Cancel an eligible order with an open direct receipt and check the receipt's resulting state. A completed receipt requires a return. Once the PO is cancelled, use **Set to Draft** if it needs revision.

## Inventory

### Validate a partial transfer

Open a transfer requesting ten units of a single product. Record six completed units in Operations or Detailed Operations and validate. Choose a backorder if the four remaining units are still expected. Check six units on the completed transfer and four on the backorder. Verify any over-receipt policy separately.

### Save a route and its first rule

Open **Routes → New** and enter the route name and company. Before saving the route, add a rule. Supply the rule name, action, operation type and locations required for that action. Edit the line inline or use **Open line form → Save & Close**. Save the parent route, reload it, open the rule and verify its parent and locations.

### Trace a stock move

Open **Inventory → Moves History**, filter by product and date and open one movement. Verify its source, destination and reference. For a stock balance, use **Stock Card** with the same product and date. Moves History provides list and form views.

### Apply a physical count

In **Physical Inventory**, select the product and location and request a count. Enter **Counted Quantity** only after counting. When the location was checked and found empty, leave the quantity at zero and tick **Counted**. An Inventory Administrator reviews the difference and location, clicks **Apply Count**, then reopens the stock position and checks the result. If goods moved in or out after the count was entered, Apply Count refuses it and shows both quantities. Click **Clear Count** and count the location again.

## Accounting

### Inspect a financial statement

Use the [financial report walkthrough](workspace.md#check-a-financial-report) to verify a balance, check an expanded line or trace a deferral installment. Match the company and cutoff date before comparing reports.

### Enter an exchange rate

An Accounting manager opens **Accounting → More → Configuration → Exchange Rates**, chooses **New**, selects the foreign currency and enters the value of one unit in company currency with the first day it is valid, for example 16,000 for USD with IDR as company currency. An administrator can also open the foreign currency under **Settings → Reference Data → Currencies** and add a dated rate there. That rate is foreign units per unit of company currency. For example, with IDR as company currency and 16,000 IDR per USD, enter 0.0000625 for USD. Save, reopen the rate and check a demo conversion for the same date.

### Map a tax with a fiscal position

Open **Fiscal Positions** and map the source tax to the destination tax in the test company. Apply the position to a transaction whose product carries the source tax. Check the tax on the resulting line and the document total.

### Check invoice instalments

Set the invoice date and choose a payment term with multiple instalments. Inspect the due dates and amounts on the receivable or payable lines. Their amounts should add up to the invoice total. The header shows the final due date.

### Reconcile a partial payment

Prepare an invoice for 100 and a payment for 60 for the same partner and company. Open the invoice, click **Items to Reconcile**, select both items and choose **Actions → Reconcile**. Reopen the invoice. Check that 40 remains outstanding. A payment covering another partner's invoice is a separate scenario.

### Match a bank deposit to a payment batch

Group two eligible incoming payments, submit the batch and open reconciliation for a single bank deposit equal to their sum. Select the batch and verify the clearing items of both payments. If it does not appear, check submission status, company, journal and currency.

### Correct a posted invoice

Inspect the invoice status, reconciliations and accounting lock dates. When the company's **Allow Resetting Posted Entries** setting and document state permit it, use **Reset to Draft**. The document keeps its number, so its journal and the month or year in the number cannot change, and it cannot be deleted. Cancel it when it was a mistake. When the issued document must remain on record, use the applicable reversal or credit note and check the reference and outstanding balance.

### Compare invoice reports

In **Accounting → Reporting**, use **Invoice Analysis** for the structured summary. Open **Invoice Pivot & Graph**, align the company, dates, posting status, document types and credit-note treatment, then switch to the list and trace one underlying invoice.
