# Report Center

Open Report Center and search by report title, a question such as “Which customers owe us money today?” or a metric such as “available funds”. Choose a business area to narrow the results. Each result opens the installed report for the current company and the selected period. Switch companies in the application header. The report screen still owns its filters, calculations, exports and drill-down actions.

- **Aged Receivable** groups balances outstanding at the selected date by customer and due date. Historical balances require complete, dated reconciliation evidence in company currency. Expand a customer to see the amount at that date. Opening a bucket lists its source journal items with their current balances.
- **Budget Availability Control** includes budgets and lines overlapping the period. It uses the amounts for each full line. Available funds equal released budget less open request reservations, outstanding order commitments and actual spending. Expand a budget and open its figures to review the source records.

The report's computation time and the source's last refresh are different. Both guides explain where the data comes from. Neither source supplies a reliable refresh timestamp, so the center shows it as unknown.

## Assistant and MCP

Find the read-only action `reporting.report.discover_reports` in the existing assistant action registry. The browser and the action call the same method. Pass strings for `query` and `area`, using an empty string to omit either filter. The response contains `company_id`, permitted `areas` and `reports`. Each result includes the installed report ID, supported period presets, a guide with metric definitions and units when available, and a nullable `last_refresh`. The response contains no amounts.

The viewer's report rules, feature switches, column groups and source access apply before search. A delegated read-only connection additionally needs the discovery model and method and the guide's source models. For receivables include `account.move.line` and `res.partner`. For budgets include `account.budget` and `account.budget.line`. A connection missing these sources cannot discover the corresponding guide. Opening and drilling check permissions again.

## Existing installations and providers

Upgrade `reporting` and, where installed, `account_reporting` and refresh the browser bundle. The new menu and provider guides require no edits to saved reports. An undocumented report keeps its original title, period and provider. The UI shows a missing guide explicitly (`guide: null` in the response). Delegated calls omit undocumented reports because their source scope cannot be verified.

Addon authors can attach a static `ReportGuide` with `ProviderSpec::guide`. Use installed column labels, declare the required source fields and describe time limits, units and drill targets. Registry initialization rejects incomplete guides, duplicate or malformed metric labels and unknown source fields. Discovery withholds a guide if any of its required metrics is hidden.
