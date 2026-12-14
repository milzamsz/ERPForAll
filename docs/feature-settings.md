# How Settings affects business workflows

[Guided setup](install.md#guided-setup-and-database-manager) installs applications for a new workspace. To diagnose a missing function, check the [installed modules and connectors](../addons/README.md), then the company setting and the user's role. For example, a monthly quota grid requires CRM and Period Grid, plus permission to open Sales Quotas.

An administrator can start with ordinary sales, purchasing, receipts and invoicing, then enable individual capabilities as operations grow. Existing installations keep their stored settings. Enabling a capability makes it available to users who already have the required access. It does not grant a new accounting, warehouse or purchasing role.

| Area | What the setting controls |
| --- | --- |
| Sales | Quotation templates, sales pricelists, manual discounts, margin display and online quotation requirements. Automatic invoicing and locking govern what happens on confirmation. An existing order keeps its agreed commercial amounts. Other applications can use a shared product pricelist independently of Sales. |
| Purchase | Purchase warnings require activation. Approval thresholds, order locking, billing control and receipt reminders govern their respective steps. Three-way matching and dropshipping follow the installed addons. |
| Inventory | Locations and routes, lots, packages, consignment, batch transfers, delivery signatures, labels and delivery-slip detail have separate purposes. Standard warehouse receipts and deliveries still use internal locations. Expiry detail on a delivery document also depends on the document company's policy. |
| Accounting | Controlling, fixed assets and construction in progress, budget availability control and consolidation have separate activation controls. Menus, reports and financial operations check the applicable feature. The active company controls cash-rounding configuration and vendor bill dimensions. Dimension master data is shared when either controlling or native bill dimensions is enabled. Each company chooses whether its invoice and bill lines with a service period are deferred. With the Deferral Scheduler addon installed, a company can also have its due recognition periods posted automatically. |
| Notes | Shared Notes controls the notes action and changes to notes. Administrators can turn it on again from Settings. |
| Project | Automatic stage copying and the default deadline affect new records. Users can still work with existing projects, tasks and stages. |
| AI | The settings entries link to providers, company routes, budgets and usage. Access follows the corresponding menu and role. |
| Framework and Reporting | Settings for job admission, approvals, attachments, printed reports, report limits and view sizing govern the corresponding operation or resource limit. Changing a limit does not remove the application from navigation. |

## Accounting settings that store preferences

The company accounting form identifies seven stored preferences whose processing is pending. These cover Anglo-Saxon accounting, cash-basis taxes, credit-limit enforcement, invoice totals in words, invoice QR codes, quick entry and automatic posting of vendor bills. Their saved values are visible read-only. Enabling cash-rounding configuration allows the maintenance of rounding rules. Applying these rules to the final invoice total needs a separate implementation.

## Deferrals

Recurring and deferred schedules (Accounting, Recurring & Deferred) need no switch. Each company sets its own deferral policy on the company accounting form, in the group Deferrals:

- **Defer Lines with a Service Period** shows Service Start and Service End on sales order, purchase order, invoice and bill lines. Enter the dates on the order line to carry them into each invoice or vendor bill created from it. When such a document is posted, a line whose service period ends after the fiscal period of the document gets a deferral schedule: the amount moves to the company's deferred revenue or deferred expense account and is recognised period by period. The company chooses whether the schedule starts with the document or waits as a draft, and whether it allocates by days or in equal monthly installments. The server follows the policy of the document's company; the two date columns follow the selected company. A company that opts in needs its deferred revenue account, deferred expense account and automatic entry journal; posting names the missing one.
- **Post Due Periods Automatically** appears when the addon Deferral Scheduler (`account_deferral_scheduler`) is installed. An hourly job then posts the due periods of the company's running schedules, by the company's own business date. It needs a server that runs jobs (`jobs_run_in_app = true`, see [Deployment](deployment.md#dedicating-a-server-job-runner)); a server that lists `jobs_in_app_kinds` must name `account_deferral_scheduler.post_due`. The job runs as the Deferral Scheduler user that the addon ships, with ordinary accounting rights; opting in makes the company one of that user's companies. A schedule whose period is refused keeps the reason on its form and is listed by the filter Automatic Posting Failed; the next run tries it again. The parameter `account_deferral_scheduler.post_batch` bounds the periods posted in one step. The addon ships a user, so it installs only into a database that already has its administrator, which `erp db init` creates.

Turning a policy off leaves existing schedules as they are; they can still be posted by hand. Deferral Analysis (Accounting, Deferral Analysis) shows the planned and posted periods of the deferral schedules by month. With Accounting Reports installed, open **Accounting → Reporting → Deferral Balances** and choose a company and an as-of date. Expand a type to see each schedule, then expand a schedule to see its installments. Recognition follows the accounting date of the posted journal entry. If a lock moves an installment into the next month, that month is the first to include it. The schedule menu opens the source schedule or its journal entries. The report can be printed or exported.

For a manual close, open **Accounting → Deferral Runs**, choose a company and cutoff date, and review **Periods Due**. **Post Due Periods** posts the eligible deferred revenue and expense periods. The completed run names each refused period and its reason. Correct the schedule or accounting setup and start a new run to retry the outstanding periods.

## Adding a switch

Declare the source of activation in the addon that owns the workflow. Use a global boolean for a database-wide policy, a company boolean for a company-specific policy, or a Settings feature group for an internal feature. An addon installation switch follows the existing module lifecycle.

- Register menu, action and report external IDs with `erp_sdk::feature_gates!`. Gate an app-specific menu when other apps legitimately use the same action. Gate the action itself when a bookmark must also stop working.
- Apply `feature_setting`, `feature_group` or `feature_company_field` to the affected view elements. Keep role checks in `groups` and model access rules. A role and a feature are independent prerequisites.
- Check activation at the business operation that changes state. Cover direct RPC, imports and automated hooks where they enter that workflow. History, totals and already-posted documents need an explicit policy when activation changes.
- For a shared master, list its alternative prerequisites with `Feature::Any`. Check the company of a business document when processing it. Navigation uses the selected company.
- Exercise both switch positions, an old bookmark, an ordinary user, a manager, and a company change. Check that switching a feature off leaves the basic workflow usable and switching it on restores access under the original roles.
