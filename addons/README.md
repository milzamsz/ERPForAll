# ERPForAll addon catalog

[Browse applications on the ERPForAll website](https://erfora.org/en/applications/) or use this catalog to plan an installation. Each technical ID links to its manifest. An installed database usually contains a subset of the addons in this checkout.

Choose applications in the [setup wizard](../docs/install.md#guided-setup-and-database-manager) or pass technical IDs to the [Docker installer](../docs/docker-image.md#choose-the-initial-apps).

- **Setup** lists the labels available in Advanced mode. Contacts is always included. A dash means there is no individual checkbox.
- **Auto** in the last column marks a manifest with `auto_install = true`. The module loader can add it when the dependencies are present. Other addons can also arrive as dependencies of selected apps.
- The dependency column lists direct manifest dependencies except `base`. The wizard can request extra connectors for selected combinations. Access still depends on company, role and [settings](../docs/feature-settings.md).

For example, choose **CRM** and **Period Grid** to compare sales quotas. With both installed, `crm_grid` adds the monthly view. Choose **Map** and **Accounting & Reports** for customer and vendor maps. See the [workspace guide](../docs/workspace.md).

## Sales and marketing

| Addon | Technical ID | Setup | Direct dependencies except `base` | Auto |
| --- | --- | --- | --- | --- |
| Sales Teams | [`sales_team`](sales_team/manifest.toml) | — | `mail` | — |
| CRM | [`crm`](crm/manifest.toml) | CRM | `web`, `contacts`, `mail`, `reporting`, `sales_team`, `utm` | — |
| Monthly Sales Quota Grid | [`crm_grid`](crm_grid/manifest.toml) | — | `crm`, `web_grid` | Yes |
| Sales | [`sale`](sale/manifest.toml) | — | `web`, `reporting`, `sales_team`, `product`, `mail`, `account` | — |
| Sales | [`sale_management`](sale_management/manifest.toml) | Sales | `sale` | — |
| CRM and Sales | [`sale_crm`](sale_crm/manifest.toml) | — | `crm`, `mail`, `reporting`, `sale`, `sales_team`, `web` | Yes |
| Sales Approvals | [`sale_approvals`](sale_approvals/manifest.toml) | — | `sale`, `approvals` | — |
| Sale Stock | [`sale_stock`](sale_stock/manifest.toml) | — | `sale`, `stock`, `stock_account` | Yes |
| Sales Payment Status | [`sale_payment_status`](sale_payment_status/manifest.toml) | — | `web`, `sale`, `account` | — |
| [ERX](../docs/enterprise-resource-execution.md) | [`erx`](erx/manifest.toml) | — | `web`, `mail`, `sale` | — |
| Expense Rebilling | [`sale_expense`](sale_expense/manifest.toml) | — | `hr_expense`, `sale` | Yes |
| Billable Timesheets | [`sale_timesheet`](sale_timesheet/manifest.toml) | — | `hr_timesheet`, `sale` | Yes |
| Email Marketing | [`mass_mailing`](mass_mailing/manifest.toml) | Email Marketing | `mail`, `link_tracker`, `sales_team`, `utm` | — |
| [Surveys](survey/README.md) | [`survey`](survey/manifest.toml) | — | `web`, `mail` | — |
| Daily Campaign Performance Grid | [`mass_mailing_grid`](mass_mailing_grid/manifest.toml) | — | `mass_mailing`, `web_grid` | Yes |
| Link Tracker | [`link_tracker`](link_tracker/manifest.toml) | — | `utm`, `web` | — |
| Campaign Attribution | [`utm`](utm/manifest.toml) | — | — | — |

## Retail and customer service

| Addon | Technical ID | Setup | Direct dependencies except `base` | Auto |
| --- | --- | --- | --- | --- |
| Point of Sale | [`point_of_sale`](point_of_sale/manifest.toml) | Point of Sale | `web`, `product`, `account`, `stock`, `hr`, `promotion`, `membership` | — |
| POS Restaurant | [`pos_restaurant`](pos_restaurant/manifest.toml) | Restaurant | `point_of_sale` | — |
| Membership | [`membership`](membership/manifest.toml) | — | `web`, `contacts`, `stock`, `account` | — |
| Promotion Manager | [`promotion`](promotion/manifest.toml) | — | `web`, `product` | — |
| Helpdesk | [`helpdesk`](helpdesk/manifest.toml) | Helpdesk | `web`, `mail` | — |
| Helpdesk and Accounting | [`helpdesk_account`](helpdesk_account/manifest.toml) | — | `helpdesk`, `account` | Yes |
| Helpdesk and Project | [`helpdesk_project`](helpdesk_project/manifest.toml) | — | `helpdesk`, `project` | Yes |
| Helpdesk and Sales | [`helpdesk_sale`](helpdesk_sale/manifest.toml) | — | `helpdesk`, `sale` | Yes |
| Helpdesk and Inventory | [`helpdesk_stock`](helpdesk_stock/manifest.toml) | — | `helpdesk`, `stock` | Yes |
| Helpdesk Timesheets | [`helpdesk_timesheet`](helpdesk_timesheet/manifest.toml) | — | `hr_timesheet`, `helpdesk_project` | Yes |

## Procurement and inventory

| Addon | Technical ID | Setup | Direct dependencies except `base` | Auto |
| --- | --- | --- | --- | --- |
| Purchase | [`purchase`](purchase/manifest.toml) | Purchase | `web`, `reporting`, `account` | — |
| Purchase Approvals | [`purchase_approvals`](purchase_approvals/manifest.toml) | — | `purchase`, `approvals` | — |
| Purchase Request Departments | [`purchase_hr`](purchase_hr/manifest.toml) | — | `purchase`, `hr` | Yes |
| Purchase Stock | [`purchase_stock`](purchase_stock/manifest.toml) | — | `stock`, `stock_account`, `purchase` | — |
| Purchase Bill Matching | [`purchase_three_way_match`](purchase_three_way_match/manifest.toml) | — | `purchase` | — |
| Purchase Payment Status | [`purchase_payment_status`](purchase_payment_status/manifest.toml) | — | `web`, `purchase`, `account` | — |
| Product | [`product`](product/manifest.toml) | — | `uom` | — |
| Units of Measure | [`uom`](uom/manifest.toml) | — | — | — |
| Product Expiry | [`product_expiry`](product_expiry/manifest.toml) | — | `stock` | — |
| Barcodes | [`barcodes`](barcodes/manifest.toml) | — | `web` | — |
| Barcode GS1 Nomenclature | [`barcodes_gs1_nomenclature`](barcodes_gs1_nomenclature/manifest.toml) | — | `barcodes` | — |
| Inventory | [`stock`](stock/manifest.toml) | Inventory | `product`, `barcodes_gs1_nomenclature`, `reporting` | — |
| Stock Barcode | [`stock_barcode`](stock_barcode/manifest.toml) | Barcodes | `product`, `barcodes_gs1_nomenclature`, `stock` | — |
| Stock Card | [`stock_card`](stock_card/manifest.toml) | — | `stock`, `reporting` | — |
| Stock Card Values | [`stock_card_account`](stock_card_account/manifest.toml) | — | `stock_card`, `valuation` | Yes |
| Stock Account | [`stock_account`](stock_account/manifest.toml) | — | `stock`, `account`, `reporting` | — |
| Stock Landed Costs | [`stock_landed_costs`](stock_landed_costs/manifest.toml) | — | `stock`, `stock_account`, `purchase_stock` | — |
| Stock Dropshipping (marks vendor-to-customer transfers only) | [`stock_dropshipping`](stock_dropshipping/manifest.toml) | — | `purchase_stock`, `sale_stock` | — |
| Delivery | [`delivery`](delivery/manifest.toml) | — | `product` | — |
| Stock Delivery | [`stock_delivery`](stock_delivery/manifest.toml) | — | `stock`, `sale`, `sale_stock`, `delivery` | — |
| Stock Fleet | [`stock_fleet`](stock_fleet/manifest.toml) | — | `stock` | — |
| Stock SMS | [`stock_sms`](stock_sms/manifest.toml) | — | `stock` | — |

## Manufacturing and quality

| Addon | Technical ID | Setup | Direct dependencies except `base` | Auto |
| --- | --- | --- | --- | --- |
| Manufacturing Suite | [`manufacturing`](manufacturing/manifest.toml) | — | `mrp`, `mrp_planning`, `mrp_quality`, `mrp_barcode`, `mrp_subcontracting`, `mrp_reporting`, `mrp_valuation`, `product_expiry` | — |
| Manufacturing | [`mrp`](mrp/manifest.toml) | — | `web`, `stock`, `web_gantt` | — |
| Manufacturing Planning | [`mrp_planning`](mrp_planning/manifest.toml) | Production Planning | `web`, `mrp`, `web_grid`, `web_gantt`, `purchase_stock`, `sale_stock` | — |
| Manufacturing Barcode | [`mrp_barcode`](mrp_barcode/manifest.toml) | — | `mrp`, `stock_barcode` | Yes |
| Manufacturing Quality | [`mrp_quality`](mrp_quality/manifest.toml) | — | `mrp`, `quality_control` | Yes |
| Manufacturing Subcontracting | [`mrp_subcontracting`](mrp_subcontracting/manifest.toml) | — | `mrp`, `purchase_stock` | Yes |
| Manufacturing Reports | [`mrp_reporting`](mrp_reporting/manifest.toml) | — | `mrp`, `reporting` | — |
| Manufacturing Cost Accounting | [`mrp_valuation`](mrp_valuation/manifest.toml) | — | `mrp`, `valuation` | Yes |
| Quality Control | [`quality_control`](quality_control/manifest.toml) | — | `product`, `stock` | — |

## Accounting and reporting

| Addon | Technical ID | Setup | Direct dependencies except `base` | Auto |
| --- | --- | --- | --- | --- |
| Accounting | [`account`](account/manifest.toml) | — | `web`, `product`, `analytic` | — |
| Accounting Approvals | [`account_approvals`](account_approvals/manifest.toml) | — | `account`, `approvals` | — |
| Accounting Reports | [`account_reporting`](account_reporting/manifest.toml) | Accounting & Reports | `account`, `analytic`, `reporting` | — |
| [Shareholders & Dividends](account_dividend/README.md) | [`account_dividend`](account_dividend/manifest.toml) | — | `account`, `reporting`, `web` | — |
| Deferral Scheduler | [`account_deferral_scheduler`](account_deferral_scheduler/manifest.toml) | — | `account` | — |
| Customer and Vendor Maps | [`account_map`](account_map/manifest.toml) | — | `account`, `web_map` | Yes |
| Analytic Accounting | [`analytic`](analytic/manifest.toml) | — | — | — |
| Inventory Accounting | [`valuation`](valuation/manifest.toml) | — | `account`, `stock_account`, `reporting` | — |
| Dynamic Reports | [`reporting`](reporting/manifest.toml) | — | `web` | — |
| Report Fonts | [`report_fonts`](report_fonts/manifest.toml) | — | — | — |
| Trade History Migration | [`trade_history_migration`](trade_history_migration/manifest.toml) | — | `sale`, `purchase` | — |

## People and projects

| Addon | Technical ID | Setup | Direct dependencies except `base` | Auto |
| --- | --- | --- | --- | --- |
| Employees | [`hr`](hr/manifest.toml) | Employees | `web`, `mail`, `web_gantt` | — |
| Recruitment | [`hr_recruitment`](hr_recruitment/manifest.toml) | Recruitment | `hr`, `mail`, `utm`, `web` | — |
| Leave | [`hr_leave`](hr_leave/manifest.toml) | Time Off | `approvals`, `web`, `hr`, `mail` | — |
| Timesheet Capacity | [`hr_leave_timesheet`](hr_leave_timesheet/manifest.toml) | — | `hr_timesheet`, `hr_leave` | Yes |
| Expenses | [`hr_expense`](hr_expense/manifest.toml) | Expenses | `approvals`, `web`, `hr`, `mail`, `account`, `project`, `reporting` | — |
| Timesheets | [`hr_timesheet`](hr_timesheet/manifest.toml) | Timesheets | `web`, `hr`, `project`, `analytic` | — |
| Project | [`project`](project/manifest.toml) | Projects | `web`, `mail`, `web_gantt` | — |
| Payroll | [`hr_payroll`](hr_payroll/manifest.toml) | — | `web`, `hr`, `hr_leave` | — |
| Payroll Accounting | [`hr_payroll_account`](hr_payroll_account/manifest.toml) | — | `account`, `hr_payroll` | — |
| Payroll History | [`hr_payroll_history`](hr_payroll_history/manifest.toml) | — | `web`, `hr_payroll`, `account` | — |
| Indonesian Payroll | [`l10n_id_hr_payroll`](l10n_id_hr_payroll/manifest.toml) | — | `hr_payroll` | — |
| Indonesia Payroll Bank Files | [`l10n_id_hr_payroll_bank`](l10n_id_hr_payroll_bank/manifest.toml) | — | `hr_payroll_account` | — |

## Documents and approvals

| Addon | Technical ID | Setup | Direct dependencies except `base` | Auto |
| --- | --- | --- | --- | --- |
| Approvals | [`approvals`](approvals/manifest.toml) | Approvals | `web` | — |
| Sign | [`sign`](sign/manifest.toml) | Sign | `web`, `mail` | — |
| Documents | [`documents`](documents/manifest.toml) | Documents | `web` | — |
| Documents and Sign | [`documents_sign`](documents_sign/manifest.toml) | — | `documents`, `sign` | Yes |
| Documents Approvals | [`documents_approvals`](documents_approvals/manifest.toml) | — | `documents`, `approvals` | — |
| Business Document Links | [`documents_business`](documents_business/manifest.toml) | — | `documents` | Yes |
| Documents for Account | [`documents_account`](documents_account/manifest.toml) | — | `documents_business`, `account` | Yes |
| Receipt Recognition | [`documents_expense`](documents_expense/manifest.toml) | — | `hr_expense`, `documents` | Yes |
| Documents for Hr | [`documents_hr`](documents_hr/manifest.toml) | — | `documents_business`, `hr` | Yes |
| Documents Mail Bridge | [`documents_mail`](documents_mail/manifest.toml) | — | `documents`, `mail` | Yes |
| Documents for Project | [`documents_project`](documents_project/manifest.toml) | — | `documents_business`, `project` | Yes |
| Documents for Purchase | [`documents_purchase`](documents_purchase/manifest.toml) | — | `documents_business`, `purchase` | Yes |
| Documents for Sale | [`documents_sale`](documents_sale/manifest.toml) | — | `documents_business`, `sale` | Yes |

## Communication and scheduling

| Addon | Technical ID | Setup | Direct dependencies except `base` | Auto |
| --- | --- | --- | --- | --- |
| Calendar | [`calendar`](calendar/manifest.toml) | Calendar | `web`, `mail` | — |
| Calendar and Time Off | [`calendar_leave`](calendar_leave/manifest.toml) | — | `calendar`, `hr_leave` | Yes |
| Discuss | [`mail`](mail/manifest.toml) | — | — | — |
| Product Mail Bridge | [`product_mail`](product_mail/manifest.toml) | — | `product`, `mail` | Yes |
| Accounting Mail Bridge | [`account_mail`](account_mail/manifest.toml) | — | `account`, `mail` | Yes |
| Purchase Mail Bridge | [`purchase_mail`](purchase_mail/manifest.toml) | — | `purchase`, `mail` | Yes |
| Inventory Mail Bridge | [`stock_mail`](stock_mail/manifest.toml) | — | `stock`, `mail` | Yes |
| Notes | [`acceptance_notes`](acceptance_notes/manifest.toml) | — | — | — |

## Platform and views

| Addon | Technical ID | Setup | Direct dependencies except `base` | Auto |
| --- | --- | --- | --- | --- |
| Base | [`base`](base/manifest.toml) | — | — | Yes |
| Web | [`web`](web/manifest.toml) | — | — | Yes |
| Report Designer | [`report_designer`](report_designer/manifest.toml) | — | `web` | — |
| View Editor | [`view_editor`](view_editor/manifest.toml) | — | `web` | — |
| Contacts | [`contacts`](contacts/manifest.toml) | Contacts | `web` | — |
| AI Assistant | [`ai_base`](ai_base/manifest.toml) | AI Assistant | — | — |
| Contact Map | [`web_map`](web_map/manifest.toml) | Map | `web`, `contacts` | — |
| Period Grids | [`web_grid`](web_grid/manifest.toml) | Period Grid | `web` | — |
| Gantt Views | [`web_gantt`](web_gantt/manifest.toml) | — | `web` | — |
| Office Blue Theme | [`theme_office_blue`](theme_office_blue/manifest.toml) | — | `web` | — |
| Sample Library | [`sample_library`](sample_library/manifest.toml) | — | `web` | — |
