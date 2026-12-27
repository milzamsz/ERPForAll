---
schema: 1
id: user/data-import-and-export
title: "Guided Data Import, Templates, and Configurable Exports"
description: "Download CSV or Excel import templates, map columns with dry-run validation before importing, and export filtered lists to CSV or Excel workbooks."
audience: "functional"
kind: "task"
module: "web"
version: "next"
lang: "en"
models: []
rpc: []
spec_ids: []
---
<!-- SPDX-License-Identifier: MIT OR Apache-2.0 -->

# Guided Data Import, Templates, and Configurable Exports

ERPForAll provides a built-in **Import / Export** menu on list views so teams can onboard master data (such as Contacts, Products, Chart of Accounts, or Opening Balances) from spreadsheets with pre-built templates and dry-run validation, or export filtered lists into configurable **CSV** and **Excel (`.xlsx`)** files.

<a id="download-templates"></a>
## Downloading Import Templates

1. Open the list view for the records you want to import (for example, **Contacts**, **Sales → Products → Products**, or **Accounting → Configuration → Chart of Accounts**).
2. Click **Import / Export** beside the **+ New** button and choose **Import records**.
3. Click **Download Excel (`.xlsx`) template** or **Download CSV (`.csv`) template** to get a ready-to-fill spreadsheet containing valid column headers (models such as **Contacts** also include a guided sample layout).
4. Populate your rows in Excel, LibreOffice Calc, or Google Sheets while keeping the header row intact.

![The guided Import records dialog provides one-click Excel and CSV templates together with a drag-and-drop file upload zone.](../assets/user-manual/getting-started/guided-import-dialog.webp)

<a id="guided-import"></a>
## Uploading, Mapping, Testing, and Importing Records

1. In the **Import records** dialog, drag and drop your `.csv` or `.xlsx` file (maximum **10 MB**) or click to browse from your computer.
2. **Select Worksheet (`.xlsx` only)**: If your Excel workbook contains multiple sheets, choose the sheet holding your data to preview its rows.
3. **Review Column Mapping**:
   * ERPForAll automatically matches exact technical field names first, followed by unambiguous field labels, and previews the first rows directly in the dialog.
   * Technical relation paths (such as `parent_id/name` or `category_id/.id`) are preserved and validated against the server.
   * For any unmatched column, choose the target ERP field from the column dropdown or leave it unmapped to skip that column.
   * **Decimal separator (`.csv` only)**: Choose the sign your file writes before the decimals. ERPForAll proposes the one of your language. With **Comma**, `750.000` is seven hundred and fifty thousand and `12,5` is twelve and a half; with **Point**, `750.000` is seven hundred and fifty. Files that ERPForAll exports use the point. Numbers that do not fit the chosen notation are refused with their row.
4. **Run Dry-Run Validation (`Test`)**:
   * Click **Test** before committing changes. ERPForAll validates every row—checking required fields, data types, company rules, and relational links—without writing to the database.
   * Fix any reported row-level errors in your file or column mapping and re-run **Test** until validation passes cleanly.
5. **Commit Records (`Import`)**:
   * Click **Import** to create or update the records in one validated batch. A row with the External ID (`id`) of an existing record updates it. Once complete, ERPForAll shows the imported count and refreshes the list view automatically.

<a id="records-with-lines"></a>
### Records with lines

Put an order and its lines in one file with columns such as `id`, `partner_id`, `order_line/id`, `order_line/product_id` and `order_line/price_unit`. The first row holds the order and its first line. On the rows of its other lines leave the order's own columns empty, also `id`.

Give every line its own External ID in `order_line/id`. Then you can correct the file and import it again: known lines are updated and new ones are added. For an order that exists already, lines without an External ID are refused, because they would be added a second time. To correct only the order itself, leave the line columns out or choose **Ignore column** for them.

<a id="batch-monitor"></a>
## Batch monitor

1. Map and test a sample file in **Import records**. Open **Batch monitor**, name the mapping and click **Save current mapping**. Choose a new name if the columns, delimiter, decimal separator or worksheet change. A mapping saved without a decimal separator refuses numbers such as `1.500`, which can be read in two ways; save a new mapping for such files.
2. Select the saved mapping and up to 200 CSV or Excel files (10 MiB each). Choose **Queue files**. Each file runs independently. Refresh to check progress after a connection interruption.
3. Expand **Attempts** to inspect the history. A successful file can carry a note there: when a name in a row belongs to several records, the import uses the first match, and the note gives the number of such records with the row and column of the first. Check them, or map the External ID instead of the name. Correct rejected files without renaming them, select them again and choose **Retry failed files only**. The monitor skips successful files even if you select them again. Use a new name only for genuinely new business data.

The monitor shows your 200 most recent files for the current model and company. A logical file is identified by company, model, source, mapping profile and file name. Successful content cannot be replaced in place. A failed attempt can be replaced explicitly and remains in the history.

If files stay queued, ask the administrator to check that a job runner processes `web.import_batch`. The runner can run separately or in the application with `jobs_run_in_app = true`.

<a id="configurable-export"></a>
## Exporting Filtered Lists to CSV or Excel

1. Open any list view and apply search filters, group-bys, or check specific rows if you want to export a subset.
2. Click **Import / Export → Export**.
3. Choose the **Export format**:
   * **CSV (`.csv`)**: Lightweight UTF-8 text file ideal for scripts and system integrations.
   * **Excel (`.xlsx`)**: Native spreadsheet workbook with formatted column headers ready for business analysis.
4. Select, add, remove, or reorder the fields you want included in the exported file.
5. Click **Export** to download the file immediately.

<a id="open-orders-at-the-cut-over"></a>
## Open orders at the cut-over

A migration administrator can restore an open sales order with one original completed direct
delivery and one or more original posted invoices. Every line must be a stock item without lot
or serial tracking, have matching positive delivered and invoiced quantities, and retain its
original invoicing policy. At least one line must still have goods to deliver. Returns, bundles,
credits, advances and prior local approvals are outside this route.

Use **Trade History Migration** with **Sales Inventory** installed. Send `restore_invoiced_sale`
the original identifiers and evidence, including `state` set to `sale`, `source_has_stock_moves`
set to true, the `transfers` and `invoices` lists, and `invoice_policy` (`order` or `delivery`)
on each line. A retry with unchanged evidence returns the same receipt. The restored order is
unlocked. No new reservation, shipment or invoice occurs during restoration. After review,
choose **Create Delivery** on the order to prepare the outstanding units. The usual invoicing
policy determines when the remaining units can be billed.

For example, if six of ten units were delivered and invoiced, restore all ten in the order and
link those six to the historical documents. Create Delivery will prepare four units.

If the evidence is incomplete or the order is outside this route, import just the balance:

1. Import a new quotation with only the quantity still to deliver. Enter the old order number as the **Customer Reference** and confirm the order. For a purchase order, enter the quantity still to receive and use the **Vendor Reference**.
2. Do not enter the quantity that was already delivered or received. The opening stock already reflects it, and the order would move and invoice it a second time.
3. Put goods that are invoiced but not delivered on a line of their own with a unit price of 0, so that the customer is not invoiced twice. Do the same for goods that are billed but not received.
4. Enter unpaid invoices and bills, the value of the goods in step 3, and customer or vendor advances through the opening balances.

An order without any delivery, receipt or invoice needs none of this: import it with its full quantity and confirm it.

A migration tool can also restore a partly received purchase order together with its original receipt, if the goods are not tracked in stock. An open order then keeps its received quantity and gets an open receipt for the goods that are still to come.

<a id="best-practices"></a>
## Import & Export Best Practices and Troubleshooting

* **Always Run `Test` First**: Dry-run validation catches missing required fields, bad dates, or unknown relational names before any record is saved.
* **Respect the 10 MB Upload Limit**: For very large migrations, split spreadsheets into smaller batches (for example, 2,000–5,000 rows per file) to keep validation fast and easy to audit.
* **Import Parent Records Before Children**: Import Companies before individual child Contacts, Product Categories before Products, and Products before Opening Stock or Orders so relational lookups resolve on the first pass.
* **Access Rights Apply**: Import and export respect your exact model, record, and company access permissions; you can only import records you are authorized to create or write.
