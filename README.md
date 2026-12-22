<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset=".github/assets/logo-dark.svg">
    <img src=".github/assets/logo.svg" alt="ERPForAll" width="360">
  </picture>
</p>

<h3 align="center">Open-source ERP for sales, operations and finance</h3>

<p align="center">Manage finance, inventory, production and customer service across companies. Set access and approval rules for each team. Run ERPForAll on your own infrastructure with Rust and PostgreSQL.</p>

<p align="center"><strong><a href="https://erfora.org/">Official website</a> · <a href="https://erfora.org/id/">Bahasa Indonesia</a> · <a href="https://erfora.org/#tour">Product tour</a> · <a href="#get-started">Try it locally</a> · <a href="https://indoerp.github.io/ERPForAll/en/">Documentation</a></strong></p>
<p align="center"><a href="#ai-assistant-and-canvas-studio">AI Assistant</a> · <a href="#what-works-today">Applications</a> · <a href="#screenshot-gallery">Screenshots</a> · <a href="docs/README.md">Guide index</a> · <a href="https://github.com/IndoERP/ERPForAll/releases">Releases</a> · <a href="https://github.com/IndoERP/ERPForAll/discussions">Discussions</a></p>

[![ERPForAll chat and Canvas Studio showing three drafts and seven confirmed orders](https://erfora.org/assets/assistant-chart-1280.png)](https://erfora.org/en/ai-assistant/)

**What should the warehouse plan for?** In this demo, three of ten orders are still quotations. Filter on the seven confirmed orders, then open their order lines to check the quantities to ship. [Try this example](https://erfora.org/en/ai-assistant/).

**ERPForAll is in early development.** Use sample records for evaluation. The project is available under your choice of the MIT or Apache 2.0 license.

## Enterprise Resource Execution (ERX)

Open **ERX → My work** to find work that needs attention across your installed apps. For example, check overdue transfers, review orders ready to invoice and open the original documents. Filter by area or urgency, then check your assigned activities and approval inbox. Each queue respects your access to records in the active company.

Which quotations need attention this week? The Sales workflow lists your sent quotations due to expire within seven calendar days. Review the proposed follow-up, confirm it and open the resulting activity on the quotation. ERPForAll checks access and the current quotation again before it schedules the task. A retry returns the existing receipt.

Salespeople with the optional automatic follow-up role can have ERPForAll schedule the internal activity when the review window opens. You decide when to contact the customer.

An external agent can also ask which work is due, hand a group back for review and check the latest count. [Connect Codex or an A2A client](integrations/erx-agent/README.md) using a separate read-only connection for each user and company.

[Try the interactive example](https://erfora.org/en/erx/) · [Install, test and troubleshoot ERX](docs/enterprise-resource-execution.md)

## AI Assistant and Canvas Studio

> Did orders keep growing after March? Count confirmed sales orders by month from January through June. Put the total above a line chart and a table, with one date filter for all three.

Explore the answer in chat, then open **Canvas Studio** to compare the chart and table side by side. Switch to bars, narrow the period and open the source records behind a monthly count.

New interactive dashboards keep their title, layout and chart choices in conversation history. Reopening a dashboard checks your current access and reads the data again. Use **Saved Insights** to share a report with a group. Each reader sees results under their own permissions.

[Try the assistant demo](https://erfora.org/#assistant) · [Configure a provider and budget](docs/deployment.md#ai-assistant-and-implementation-projects) · [Follow the walkthrough](docs/workspace.md#use-an-interactive-report)

## Evaluate a workflow

What happens when a supplier bills for 100 units and the warehouse has received 80? Try the **Distribution** preset with Purchase, Inventory and Accounting, then check that Purchase Stock and Purchase Bill Matching are installed.

| Team | What to check in the demo |
| --- | --- |
| Purchasing | Confirm a [purchase order](docs/operating-procedures.md#purchasing) for 100 units and open its receipt. |
| Warehouse | [Record a partial transfer](docs/operating-procedures.md#validate-a-partial-transfer) of 80 units. Check the remaining quantity. |
| Finance | Review a linked vendor bill for 100 units. [Purchase Bill Matching](addons/purchase_three_way_match/) flags the quantity difference for review. |

For a wider [evaluation](https://erfora.org/#evaluate), compare the available [addons](addons/README.md), [approval workflows](docs/user/approvals-workflows-and-inbox.md) and [deployment options](docs/deployment.md) with your operating requirements. Check [release notes](docs/release-v1.md) and [published packages and checksums](https://github.com/IndoERP/ERPForAll/releases) for the version you plan to test.

## Get started

Set up a clean company or explore a demo. The default local workspace opens at **<http://127.0.0.1:8069/erp>**. [Find your initial password](#first-sign-in).

| Install with | Choose this when | What you need |
| --- | --- | --- |
| [Guided setup](#guided-setup) | Choose applications in the browser, start a company and manage separate local workspaces. | Checkout of `main`, Python 3.10+, Bash, curl and Docker Compose v2 with `linux/amd64` support |
| [Native binary](#native-binary) | You want to run the published release on the host. The bundle includes the ERP server, addons and web client. | Linux or macOS on x86_64 or ARM64, Bash, Python 3, curl, and PostgreSQL 18+ or Docker |
| [Docker](#docker) | You want the application and its database in containers. The public image is ready to pull. | Bash, curl and Docker with Compose v2 and `linux/amd64` support |
| [Source](#source) | You want to change an addon, work on the framework or build a specific commit. | Linux x86_64 or Apple Silicon macOS, Rust via rustup, a C toolchain, and PostgreSQL 18+ or Docker |

PostgreSQL 18 is the default for a new managed database. Choose PostgreSQL 19 in Advanced setup or pass `--pg-version 19` on the command line. When connecting the native installer to an existing server, it detects the installed major. Each installation retains its database version on restart.

### Guided setup

On Linux or macOS, start Docker and run the following commands. If you already have a current checkout of `main`, run the last command from its root.

```sh
git clone --depth 1 --branch main https://github.com/IndoERP/ERPForAll.git
cd ERPForAll
scripts/install.sh --setup
```

Choose **Simple** for services, retail, distribution, manufacturing, food and beverage, or a minimal workspace. **Advanced** lets you pick from 25 applications and choose PostgreSQL 18 or 19. Review the company name, time zone and local port. Leave **Include sample data** off for a clean start.

Select **Install workspace**. The wizard starts the public Docker image, installs the apps and verifies the company details. No local compilation is required. Reopen the wizard to manage the databases it created, including backups and restoring a separate copy.

[Setup and database manager guide](docs/install.md#guided-setup-and-database-manager) · [Preview the wizard](docs/showcase/current/guided-setup.png)

### Native binary

Download the two installer files into an empty directory and run them as your own user. The installer selects a release for Linux AMD64 or macOS ARM64, prefers stable versions, verifies the archive checksum and initializes the demo. No Rust or Node.js toolchain is required.

```sh
mkdir -p erpforall-install && cd erpforall-install
scripts_url=https://raw.githubusercontent.com/IndoERP/ERPForAll/main/scripts
curl -fsSLO "$scripts_url/install.sh" && curl -fsSLO "$scripts_url/fetch-release.py" &&
  bash install.sh --binary
```

To install a particular version, add `--tag TAG` using a tag from [GitHub Releases](https://github.com/IndoERP/ERPForAll/releases). With an existing PostgreSQL 18+ instance, pass `--pg-user USER` and its connection settings. [Binary installation and database options](docs/install.md#native-binary)

### Docker

On a fresh install, the installer pulls ERPForAll 1.1.0 from GHCR and starts it alongside your selected PostgreSQL version (18 by default). The default demo includes Contacts. For a fresh company, use [`--modules` and `--without-demo`](docs/docker-image.md#choose-the-initial-apps). The database and configuration persist across restarts.

```sh
curl -fsSLO https://raw.githubusercontent.com/IndoERP/ERPForAll/main/scripts/install-docker.sh &&
  bash install-docker.sh
```

Run the same command again to reuse the installation. [Docker setup, version pinning and operations](docs/docker-image.md)

### Source

```sh
git clone https://github.com/IndoERP/ERPForAll.git
cd ERPForAll
scripts/install.sh --source
```

The installer builds the CLI and browser assets. It uses the Rust version pinned in the checkout and installs the project's Node.js and pnpm toolchain. [Source prerequisites and build profiles](docs/install.md#source-installation)

### First sign-in

Use **Open ERP** in the wizard or open the local URL printed by your installer. Sign in as `admin` using the initial password in the corresponding private file.

| Installation | Default password file |
| --- | --- |
| Guided setup | `~/.erpforall/manager/databases/<id>/instance/private/admin-password` |
| Native binary | `~/.erpforall/binary/private/admin-password` |
| Docker script | `~/.erpforall/docker/private/admin-password` |
| Source | `~/.erpforall/local/private/admin-password` |

Change the initial password. For a shared deployment, configure HTTPS, separate database roles and backups using the [deployment guide](docs/deployment.md).

## What works today

The [addon catalog](addons/README.md) lists business applications, integrations and developer examples in this checkout. Each database has its own selection. Open **Apps** to see which modules are installed. The examples below depend on the relevant addons and permissions.

### Sales, marketing and customer service

| Workflow | What a team can do |
| --- | --- |
| CRM and Sales | Qualify a lead, move the opportunity through its stages and create a quotation. Follow the confirmed order through delivery, invoicing and payment with the Sales connectors. [CRM](addons/crm/) · [Sales and CRM](addons/sale_crm/) |
| Email marketing | Collect opt-ins, choose an audience and schedule a mailing through the company's SMTP relay. Compare daily sends, opens, tracked clicks and unsubscribes by campaign in Period Grid. [Email marketing guide](docs/email-marketing.md) |
| Surveys | Collect responses through a public link or issue one invitation per respondent. Review answers by company and optionally score a questionnaire. [Survey setup](addons/survey/README.md) |
| Helpdesk and customer portal | Route tickets by team and specialty, track service deadlines and keep internal notes private. Customers can open a ticket, send attachments and read replies in the separately deployed portal. [Portal walkthrough](https://erfora.org/en/portal/) · [Helpdesk guide](docs/helpdesk.md) · [Portal integration](integrations/portal/README.md) |
| Point of Sale | Open a shift, apply a promotion or membership reward, issue the receipt and reconcile counted cash at closing. The Restaurant addon adds table orders, kitchen preparation and split bills. [Shift selection and checkout](addons/point_of_sale/README.md#choose-a-shift) · [Restaurant](addons/pos_restaurant/) |

### Supply, manufacturing and finance

| Workflow | What a team can do |
| --- | --- |
| Purchasing | Approve a purchase request to reserve budget, compare supplier quotations and confirm an order. Match billed quantities against the order and receipts, then check the vendor bill's payment status from the order. [Budget reservations](docs/purchase-budget-reservations.md) · [Three-Way Match](addons/purchase_three_way_match/) · [Payment status](docs/purchase-payment-status.md) |
| Inventory | Receive, transfer and deliver stock. Use Stock Barcode to scan receipts or count inventory, and Stock Card to trace a product's opening balance, movements and closing quantity for a warehouse. [Stock Barcode](addons/stock_barcode/) · [Stock Card](addons/stock_card/) |
| Inventory accounting | Configure a posting book for each company with effective dates, a costing method and posting accounts. Preview the accounts before publishing, then trace a stock movement to its journal entry. [Posting book walkthrough](https://erfora.org/en/posting-book/) · [Inventory Accounting](addons/valuation/) · [Posting book setup in Indonesian](docs/rencana-jurnal-persediaan.md#menggunakan-inventory-accounting) |
| Manufacturing | Choose an effective bill of materials or recipe, release the order and record component consumption and finished output. The Manufacturing Suite adds capacity planning, shop-floor barcode entry, inspection, subcontracting and lot traceability. [Manufacturing guide](docs/manufacturing.md) |
| Accounting and reporting | Allocate a vendor bill across cost centers and projects, post it, and match its payment on a bank statement. Review aged receivables and the trial balance. At period close, post due deferrals in a batch and reconcile remaining balances to journal entries as of a chosen date. [Deferrals](docs/feature-settings.md#deferrals) · [Analytic dimensions](docs/analytic-dimensions.md) · [Financial reports](docs/workspace.md#check-a-financial-report) |
| [Shareholders and dividends](addons/account_dividend/README.md) | Record dated ownership, check group and outside interests, and post an approved cash dividend by legal shareholder. Trace the gross split through a holding company without creating duplicate payables. |

### People, projects and shared records

| Workflow | What a team can do |
| --- | --- |
| Recruitment and onboarding | Publish a position on the careers portal, accept a CV, move the applicant to interview and record the hire. Assign onboarding tasks with owners and due dates. [Recruitment and onboarding](docs/workforce.md#recruitment-and-onboarding) · [Careers portal](https://github.com/IndoERP/erpforall-portal) |
| Employees, attendance and leave | Find an employee in the org chart and plan their shifts. Employees check in and out, including overnight shifts. HR can correct an interval with a reason and review its history. Leave requests go to the approver. [Attendance](docs/hr-attendance.md) · [Workforce guide](docs/workforce.md) |
| Payroll | Assign a salary structure to employment contracts, calculate a batch, review payslips and approve pay. Payroll Accounting posts the approved batch to a journal. Indonesian payroll rules and bank exports are separate addons. [Payroll guide](docs/payroll.md) |
| Projects, timesheets and expenses | Plan project tasks, submit a weekly timesheet and review it as the employee's manager. With Billable Timesheets, approved service time can be billed. Employees can submit expense claims with receipts for approval and reimbursement. [Timesheets](docs/timesheets.md) · [Expenses](docs/expenses.md) |
| Documents, signatures and approvals | Organize files in workspaces and link them to business records. Assign PDF fields to signers and retain the completed document and evidence. Route business changes for approval and use Chatter for conversations on the record. [Documents and Sign](docs/documents-and-sign.md) · [Approvals](docs/user/approvals-workflows-and-inbox.md) |

### Explore records and work with AI

| Task | Where to start |
| --- | --- |
| Find partners on a map | Mark verified coordinates on a contact. Switch to Map in Contacts, Customers or Vendors. [Map instructions](docs/workspace.md#locate-customers-and-vendors) |
| Compare periods | Check monthly sales targets by salesperson and currency or daily campaign metrics. Planners can edit weekly forecasts in Manufacturing. [Period Grid](docs/workspace.md#compare-periods) |
| Customize a dashboard | Drag cards, move them by keyboard or give a chart a full row. Save a layout for your company selection on this device. [Dashboard controls](docs/workspace.md#arrange-a-dashboard) |
| Find a screen action | Press `/` in an empty assistant composer to find a local action. Review a suggested screen change before applying it. [Assistant controls](docs/workspace.md#work-with-the-assistant) |

## Screenshot gallery

The setup wizard previews a new company. The staff screens use dark mode and demo records. The public support center is the separate Next.js and Svelte portal. Open the [app launcher](docs/showcase/current/workspace-dark.jpg) or select an image to view it at full resolution.

### Setup preview

Preview the initial app selection while choosing an industry. Review the setup before creating a database.

[![Guided setup with a professional services preset and six initial applications](docs/showcase/current/guided-setup.png)](docs/showcase/current/guided-setup.png)

### Sales pipeline

Follow demo opportunities across CRM stages, then open a card to inspect the deal.

[![Opportunity cards grouped by sales stage in the dark CRM workspace](docs/showcase/current/pipeline-dark.jpg)](docs/showcase/current/pipeline-dark.jpg)

### Purchasing

Review product quantities and unit prices on a request for quotation before confirming the purchase order.

[![A demo request for quotation with two product lines in dark mode](docs/showcase/current/purchase-dark.jpg)](docs/showcase/current/purchase-dark.jpg)

### Customer support portal

Customers can search the public support guide before signing in to open a ticket or follow its replies. The portal repository includes instructions for connecting Helpdesk sessions, recruitment and the same-origin gateway. [Portal integration guide](https://github.com/IndoERP/erpforall-portal/blob/main/docs/integrasi.md)

[![The public support center with ticket links, guide search and an expanded customer question](docs/showcase/current/customer-portal.jpg)](docs/showcase/current/customer-portal.jpg)

[Browse all screenshots, including the shift calendar, organization chart and financial reports](docs/showcase/README.md)

## How an addon looks

An addon declares dependencies in `manifest.toml` and contributes models, views, actions, access rules or demo data. A data-only addon can declare models in TOML and compose views in XML. Native Rust addons extend typed records through the SDK. The repository includes a small data-only library, a native product extension for Chatter and sandboxed WebAssembly examples.

[Data-only addon](addons/sample_library/) · [Rust extension](addons/product_mail/src/lib.rs) · [WebAssembly examples](examples/) · [Developer guide](docs/development.md)

## Framework and operations

| Area | Implementation |
| --- | --- |
| Data and access | Typed ORM over PostgreSQL 18+, decimal quantities and money, relational fields, SQL domains, record rules and multi-company access. |
| Application platform | Addon dependency resolution, versioned migrations, XML and CSV data, a TypeScript web client, JSON-2 model calls and the `erp` CLI. |
| [Report Designer](addons/report_designer/README.md) | Edit installed reports on the page, move and resize information blocks, or design new layouts and 58 mm or 80 mm receipts. Preview a record and publish per company. |
| [View Editor](addons/view_editor/README.md) | Arrange existing forms, lists and wizards. Change widgets, resize columns, preview layouts and publish revisions per company. |
| Reporting and background work | Interactive financial reports with drill-down, PDF and spreadsheet exports, and durable jobs for work that can be processed asynchronously. |

[Core crates](crates/) · [Business addons](addons/) · [Web client](web/) · [Deployment](docs/deployment.md) · [Benchmark reports and methodology](docs/benchmarks/)

## Contributing

ERPForAll grew out of a promise made years ago to help AI agents work alongside people. Whether you
are using a screen or calling an API, you should be able to trace a decision to its source, check
who authorized it and see what changed. Help us keep that possible as tools and models change.

If you maintain an integration, share a reproducible example with sample data when a new version
breaks a workflow. If you are a coding agent, start with the [project guide](AGENTS.md).

Include tests for behavior changes and contribute only material you have the right to license. Commit sign-off is optional. Report security concerns through the private channel in the security policy.

[Contribution guide](CONTRIBUTING.md) · [Security policy](SECURITY.md) · [Discussions](https://github.com/IndoERP/ERPForAll/discussions) · [Agent toolkit](https://github.com/IndoERP/erpforall-agent-kit)

## License

Dual-licensed under either of **[Apache License, Version 2.0](LICENSE-APACHE)** or **[MIT License](LICENSE-MIT)** at your option. See [`NOTICE`](NOTICE) and `vendor/` for third-party notices. Five reference data files derived from Odoo Community are the exception: they remain under [LGPL-3.0](LICENSES/LGPL-3.0-only.txt), as `NOTICE` lists.

<sub>Odoo is a trademark of Odoo S.A. ERPForAll is an independent open-source project, not affiliated with, sponsored by or endorsed by Odoo S.A.</sub>
