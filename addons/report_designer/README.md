# Report Designer

[ERPForAll](https://erfora.org/) · [Report development](../../docs/development.md#printed-reports-for-native-clients)

Edit an installed print report, design a new browser layout for ERP records, or customise a
customer receipt. Each company has its own revisions. Changes to installed reports take effect on
the original **Print** entry. New layouts add a separate choice to the list and form.

## Enable the app

1. Use an ERPForAll binary that includes `report_designer`. The standard all-addon browser build
   includes the editor. For a selective browser build add `report_designer` to the existing list
   after `web`, keeping the other clients you use. See [source installation](../../docs/install.md#source-installation).
2. In the target database install **Report Designer** in Apps. Its dependencies are `base` and
   `web`. Install Sales, Purchase, Accounting or POS separately for the corresponding records.
3. In **Settings → Users**, give trusted authors the **Report Designer** group. System administrators
   already have author access. Switch to the company whose documents you want to design and reopen
   the web client. Select **Report Designer** in the app drawer.

Internal users can read published layouts and withdrawal markers for their company. Reading the
records and fields being printed still requires the user's own permissions. Layouts are shared
within the company, so put confidential values in protected ERP fields and keep them out of
static text, graphics and layout names.

## Find a report

Report Designer opens on **Reports** for the current company. Search by name, model or report ID.
**Installed** shows reports available on the Print menu. **Custom layouts** and **POS receipts**
show the latest revision of each saved layout, including drafts. Select a row to edit it, or
choose **New layout** or **Import JSON**. From the canvas, select **Reports** to return to the
same filters. Save a draft first to keep your edits.

## Edit a report already on the Print menu

1. Filter by **Installed** or choose **Edit existing** from the canvas. Enter a model such as
   `stock.picking`. Select **Delivery Slip**. The list follows the user's report bindings.
2. The **Layout** canvas opens directly in the editor. Double-click **Source Document** and type
   **Order reference**. Press Enter to apply or Escape to cancel. Keyboard users can focus a label
   and press F2. Select a heading or field to adjust the available type, colour and alignment options
   in **Properties**. Use the searchable outline for conditional text and shared components.
3. Drag an information block onto another in the same row, or use the arrows in **Information order**.
   Its label, value and visibility rule move together. Drag the right grip or set **Column width**
   to change how many of the twelve grid columns a supported block occupies. Use **Undo** or **Redo**
   to step through changes. On small screens, open **Outline** and **Properties** from the toolbar.
4. The canvas shows the structure, including conditional alternatives and field placeholders.
   For exact page breaks, values and company branding, select **Preview PDF** and choose a record
   of the active company. The proof updates as you edit in the side panels. Select **Layout** to
   return to the canvas. The server checks read access and renders in memory without creating an attachment.
5. Select **Save draft** to keep working or **Publish** to use the changes on the existing report.
   Reprint a transfer via **Print → Delivery Slip**. Other reports sharing a template keep their own
   settings. The print engine selects the revision by report action and document company.
6. Select a previous revision to review or republish it. **Restore original** withdraws the company's
   changes. The installed templates remain intact. An upgrade that changes those sources requires
   review before an old edit can be applied again.

The installed report editor resolves QWeb PDF and HTML templates with their inherited views and
called document parts. It offers selected literal text and field styles, and reorders independent
information items in supported sections. It preserves expressions, conditional chains, record
bindings and totals. For a free-position canvas use **New layout**. The two modes have separate
revision histories. Existing PDF attachments keep the version they were generated with.

## Design a quotation

1. Choose **New layout → Quotation**. Other starters cover purchase orders, invoices and contacts.
   **Blank report** accepts the technical name of a readable model. Select a blank area to choose
   A4, A5 or Letter, portrait or landscape.
2. Drag blocks from **Insert** or fields from **Data**. Drag a handle to resize, or enter position and
   size in millimetres. Select a block to edit its text, colour, alignment or data source. For a
   barcode or QR code choose a field or a fixed value. Use a PNG or JPEG for the logo.
3. Select the detail table. Choose a one-to-many relation, then set the columns, headings,
   formats, order and relative widths. A report supports one detail table with up to ten columns.
   Long descriptions wrap. New pages repeat the header and keep each detail row together.
   Use **Pages → Last only** for totals and **Show when filled** for optional content.
4. Select **Use record** to check a readable example, then **Preview**. Preview reads the current
   fields again. Make room for highlighted overflow before printing. **Print / Save PDF** opens
   the browser print dialog. Match the selected paper, use actual size and disable browser headers.
5. **Save draft** keeps the previous publication active. **Publish** makes a new revision available
   in the company's **Print** menu. Refresh an already open form or list to see new layouts.
   Select the order or orders and choose **Print →** the layout name.

Use **Layers** to select overlapping elements, hide or lock them and change their order. Shift-click
to select several blocks, then use **Align** to line up edges or distribute three or more blocks.
Arrow keys move by 1 mm, Shift+arrow by 5 mm. Ctrl or Command with Z undoes a change, Shift+Z
redoes it, D duplicates and S saves a draft. Use **Fit** to return to a full-page view.

## Design a POS receipt

Choose **New layout → POS receipt** and select 58 or 80 mm. Place branding, contact information,
store or cashier fields, a receipt number or codes above or below the protected transaction area.
Select that area to adjust header height. The editor uses a sample transaction. On a sale the
area grows with the number of items. The register supplies payments, totals and reprint notices.

Publish each width separately. Reopen the retail or restaurant web terminal for the register's
company. In retail, use **Devices → Test Print** with matching paper before taking payments.
A missing or unavailable layout falls back to the standard receipt. The web layout applies to
browser printing. Kitchen tickets, native desktop printing and device bridge payloads keep their
existing formats. See [tablet printing](../point_of_sale/README.md#set-up-thermal-printing).

## Revisions and limits

- **History** opens a saved revision. Save or publish it as a new revision to restore it.
  **Withdraw** removes a publication from new print sessions. Previous revisions remain in the
  library. Concurrent saves to the same revision are rejected. Reopen the latest version before retrying.
- Use **History → Save a copy** for an independent report. Thermal layouts have one series per
  company and width. Export and import the layout as JSON to move a design between databases.
  The file contains static content and embedded images. Preview record values stay out of it.
- A free-position layout holds 1–150 blocks and up to 512,000 bytes. Each browser print accepts up to 100 selected
  records, 3,000 detail rows and 100 pages. Split larger batches. Amount formatting uses two decimal
  places. Check currency precision and scan codes on the intended printer before rollout.
- JSON exchange covers free-position layouts. Native revisions store changes against a fingerprint
  of the installed templates. Interactive financial dashboards, report logic, and existing PDF files
  use separate tools.
