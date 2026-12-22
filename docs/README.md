# ERPForAll documentation

[Official website](https://erfora.org/) · [Search the documentation](https://indoerp.github.io/ERPForAll/en/) · [Panduan pengguna Bahasa Indonesia](https://indoerp.github.io/ERPForAll/id/next/user/operations-guide/)

These guides follow `main`. For a released version, check the instructions at its Git tag. If you are evaluating ERPForAll, start with the [product tour](https://erfora.org/#tour), choose a workflow and try it with sample data.

## Install and sign in

| Goal | Guide |
| --- | --- |
| Set up a company in the browser | [Guided setup and database manager](install.md#guided-setup-and-database-manager) on `main`. Choose an industry, apps and sample data. |
| Run a specific release | [Version 1.0](release-v1.md), [Native binary](install.md#native-binary) or [Docker](docker-image.md). |
| Build a checkout | [Source installation](install.md#source-installation) and [prerequisites](install.md#source-prerequisites). |
| Open an existing workspace | [First sign-in](../README.md#first-sign-in), [local backups and duplicates](install.md#local-backup-duplication-and-removal) and [troubleshooting](install.md#troubleshooting). |
| Choose the right modules | [Addon catalog](../addons/README.md), [feature settings](feature-settings.md) and [first company checks](install.md#check-the-new-company). |

## Work in ERPForAll

[Enterprise Resource Execution (ERX)](enterprise-resource-execution.md) walks through scheduling and verifying a follow-up on an expiring quotation.

[Everyday procedures](operating-procedures.md) give steps and checks for common tasks. The [workspace guide](workspace.md) explains dashboards, Map, Period Grid, report drill-down and AI controls. [Browse screenshots](showcase/README.md) to see the views.

| Team | Guides |
| --- | --- |
| Sales and marketing | [Quotations and orders](operating-procedures.md#sales) · [Quota grids](workspace.md#compare-periods) · [Email marketing](email-marketing.md) · [Surveys](../addons/survey/README.md) |
| Reporting and approvals | [Interactive reports in Canvas Studio](workspace.md#use-an-interactive-report) · [Financial reports](workspace.md#check-a-financial-report) · [Approval workflows and inbox](user/approvals-workflows-and-inbox.md) |
| Support and recruiting | [Helpdesk](helpdesk.md) · [Ticket gateway](../integrations/portal/README.md) · [Recruitment and onboarding](workforce.md#recruitment-and-onboarding) · [Customer and careers portal](https://github.com/IndoERP/erpforall-portal) |
| Retail | [Registers, shifts and returns](../addons/point_of_sale/README.md) · [Product bundles](product-bundles.md) |
| Purchasing | [Orders and taxes](operating-procedures.md#purchasing) · [Budget reservations](purchase-budget-reservations.md) · [Payment status](purchase-payment-status.md) |
| Inventory and production | [Transfers, routes and counts](operating-procedures.md#inventory) · [Manufacturing and supply planning](manufacturing.md) · [Valuation journal coverage](valuation-journal-coverage.md) |
| Accounting | [Accounting procedures](operating-procedures.md#accounting) · [Analytic dimensions](analytic-dimensions.md) · [Deferrals](feature-settings.md#deferrals) · [Financial reports](workspace.md#check-a-financial-report) |
| HR and project teams | [Workforce and calendars](workforce.md) · [Attendance](hr-attendance.md) · [Leave](../addons/hr_leave/README.md) · [Timesheets](timesheets.md) · [Expenses](expenses.md) |
| Payroll | [Structures, batches and posting](payroll.md) · [Indonesian payroll](../addons/l10n_id_hr_payroll/README.md) |
| Document operations | [Documents and Sign](documents-and-sign.md) · [Document worker](../integrations/documents-worker/README.md) · [Report fonts](../addons/report_fonts/README.md) · [Optional CJK fonts](../optional-assets/report_fonts_cjk/README.md) |

## Operate and extend the system

- [Deployment](deployment.md) covers roles, HTTPS, [OpenID Connect](deployment.md#openid-connect-sign-in), [AI providers and budgets](deployment.md#ai-assistant-and-implementation-projects), [upgrades](deployment.md#upgrades) and [backups](deployment.md#backups-and-rollback).
- [Development](development.md) covers the Rust crates, addons, browser client, [view declarations](development.md#maps-and-period-grids) and [assistant tools](development.md#extend-the-native-ai-assistant).
- [Technical inspector](developer-technical-inspector.md) and [automation](automation.md) explain how to inspect screens and configure actions.
- [Contributing](../CONTRIBUTING.md), [self-hosted CI](self-hosted-ci.md), [UX acceptance](ux-acceptance-testing.md), [release process](release-v1.md) and [security reporting](../SECURITY.md) describe review and verification.
- Benchmark reports cover [financial dimensions](benchmarks/ledger-dimensions.md), [field encryption](benchmarks/field-encryption.md), [Documents and Sign](benchmarks/documents-sign.md), [native MCP](benchmarks/native-mcp.md) and [payroll](../scripts/benchmarks/payroll/README.md).
