# Working with views and the AI Assistant

Use this walkthrough with a demo company. Start in the app whose records you want to see. The view switcher offers the views declared for that action. Two menus can use the same records with different filters and view choices.

## Set up the examples

From [Guided setup](install.md#guided-setup-and-database-manager), choose **Advanced → Distribution**. Keep Map and Accounting & Reports. Add CRM, Period Grid and Email Marketing. Select AI Assistant if you want to try the chat examples. On an existing installation, use the [addon catalog](../addons/README.md) to check the installed modules. Choose a company and a user who can already open the corresponding lists.

| Starting point | Switch to | What makes it available |
| --- | --- | --- |
| Contacts directory | Map | `web_map` |
| Accounting customers and vendors | Map | `account_map` connects `account` and `web_map` |
| CRM → Configuration → Sales Quotas | Period Grid | `crm_grid` connects `crm` and `web_grid` |
| Email Marketing → Performance | Period Grid | `mass_mailing_grid` connects `mass_mailing` and `web_grid` |
| Manufacturing → Planning → Master Production Schedule | Period Grid | `mrp_planning` includes `web_grid` |

The three connectors in the middle rows install automatically with their dependencies. In an existing deployment, use the matching binary, addons and browser assets and follow the [upgrade procedure](deployment.md#upgrades). Rebuilding assets alone cannot load a new menu or view into the database.

## Locate customers and vendors

1. In Contacts, open a demo partner. Under **Details → Map coordinates**, check **Has map coordinates**. Enter a latitude and longitude in decimal degrees, for example `-6.200000` and `106.816666`. Save the contact.
2. Return to the directory and choose **Map**. Find the partner by name. Zoom in if several pins share a cluster. Open **Contact Map** to start with located partners.
3. Compare the result with **Customers** or **Vendors** in Accounting. Each action keeps its own eligibility filters and company access. An ordinary contact can appear in the directory without appearing in either accounting list.

Entering an address does not calculate coordinates. An unmarked contact stays out of the map even if both coordinate fields have default values. A verified location at `0, 0` is valid. If the map shows only part of the result set, narrow the search before counting locations.

Map tiles come from an external provider. Opening directions shares the destination with OpenStreetMap. Use sample locations when evaluating the feature.

## Compare periods

| Question | What to do | How to check the result |
| --- | --- | --- |
| Did a salesperson's target change? | Open **Sales Quotas**, select **Period Grid** and compare two months in the same company and currency. | Compare one cell with the quota in List. Edit the original quota to change a target. |
| When did a campaign receive a response? | Open **Performance**, choose **Period Grid** and compare sends, opens, clicks and unsubscribes for a mailing. | Match the company and its calendar day in List. [How events are counted](email-marketing.md#compare-campaigns-by-day). |
| How much should we produce next week? | Prepare a [warehouse plan](manufacturing.md#plan-supply) and select **Prepare Forecast Grid**. | Edit a weekly **Forecast**, reopen the schedule and verify the product, warehouse, unit and week. |

Quotas and campaign performance are read-only grids. An empty cell can mean that there is no source record for that period. A recorded zero is a different result. Use **Pivot** or **Graph** where available to aggregate across records.

## Arrange a dashboard

On a dashboard with **Customize**, drag a card by its handle. For keyboard navigation, focus the handle and use the arrow keys. The earlier and later buttons also move a card. Choose **Full row** for a card that needs more room.

- **Save** keeps the order and widths in this browser for the current user, company selection, action and view.
- **Cancel** discards this edit. **Reset layout** followed by **Save** restores the default.
- A different device, browser profile or company selection can have a different layout. If browser storage is unavailable, the layout lasts for this view only.

Reordering cards leaves business records and other users' layouts unchanged.

## Check a financial report

1. Open **Accounting → Reporting** and choose **Balance Sheet**, **Cash Flow** or **Deferral Balances**. Set the company and relevant date or period. Check the currency and any comparison columns.
2. Expand a summary line. On reports that support it, use **Unfold all lines** to inspect the breakdown. Flat reports can omit this control.
3. Trace one amount back to its source. In [Deferral Balances](feature-settings.md#deferrals), expand the schedule and inspect its installments and posted entries. Check the accounting date against the report cutoff.
4. Collapse the breakdown and confirm the same summary for the same options. When comparing exports, first match dates, companies, posting filters and comparison periods.

## Work with the assistant

**Find a control locally.** In an empty assistant composer, press `/` or use **Screen actions and menus**. Type a control or menu name. Use the arrows and Enter to choose, or Escape to return to the draft. Opening and filtering this picker sends no chat message.

**Ask for a suggestion.** Set up the [provider, company route and budget](deployment.md#ai-assistant-and-implementation-projects) before sending a question. Start on the relevant list. Try one of these requests.

| Current screen | Example request | Expected check after selecting the suggested button |
| --- | --- | --- |
| Contacts | “Switch this directory to Map.” | Located contacts appear for the current search. |
| Customers or Vendors | “Show these partners on the map.” | The original customer or vendor filter remains in effect. |
| Sales Quotas | “Switch to Period Grid so I can compare monthly targets.” | The grid shows monthly quotas for the selected company. |
| Email Marketing → Performance | “Show the daily campaign figures in Period Grid.” | The grid shows the four daily measures. |

A model can suggest an available button. You decide whether to activate it. If you change screens first, reopen the actions on the new page. If the suggested view is missing, check the native switcher, installed connectors and access rights. Use the local picker if the provider answers with text alone.

**Control what you send.** On a list, **Include selection** adds up to 50 record IDs to your editable draft. Review the draft before sending. **Edit as draft** reuses an earlier question. **Canvas Studio** opens the conversation in the workspace for a larger result. Check returned figures against the underlying records. Changes to business data follow the normal authorization and approval flow.

### Use an interactive report

1. With Sales installed, open **AI Assistant → Assistant** and ask “Count sales orders by status. Show a bar chart and a table with a shared status filter.”
2. If the answer includes the filter, choose a status. The linked panels read the current company's records again. Use **Reset filters** to return to the original query. **Partial results** means some groups are missing from the display.
3. Choose **Open source records** and compare the count with the list. When a group selector is available, select a group first to inspect only its records. Use **Canvas Studio** for more room.
4. To reuse a report, choose **Save insight** when available. Review the name and **Query definition** in the draft before saving. Reopen it from **AI Assistant → Saved Insights → Open insight**. Each reader gets fresh results under their own access rights.

The saved definition keeps the layout and original queries. Current results, temporary filter choices and entered form values stay out of it. Review labels and original filter values for private information before using **Share with group**. Only ERP managers can share with an internal group. An answer that embeds another Canvas output cannot be saved as an interactive report.

For an action form, check the operation, records and values before requesting a preview. The configured AI provider checks proposed changes against your request. Confirm only the changes you intend. A required approval still goes through the usual approval inbox. **Start in assistant** on a saved workflow adds a request to your draft. Edit it to identify the intended records and send it yourself.

An answer can also arrive as text or a standard Canvas report. Administrators can check `compose_ui` and `render_canvas` for the company under **AI Assistant → Configuration → Tools**. See [how the assistant chooses an interactive view](development.md#compose-an-interactive-assistant-answer).

[Everyday procedures](operating-procedures.md) · [Feature settings](feature-settings.md) · [Developer guide to screen controls](development.md#let-the-assistant-offer-a-screen-control)
