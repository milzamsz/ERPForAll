// SPDX-License-Identifier: MIT OR Apache-2.0
//! Implementation guidance only. Business operations still run in their owning addon.

/// A master-data or process entry point and an observable acceptance criterion.
pub struct Scenario {
    pub title: &'static str,
    pub model: &'static str,
    pub setup: &'static str,
    pub acceptance: &'static str,
}

impl Scenario {
    /// Window action views supported by the scenario's entry model.
    pub fn data_views(&self) -> serde_json::Value {
        if self.model == "calendar.event" {
            serde_json::json!([[false, "calendar"]])
        } else {
            serde_json::json!([[false, "list"], [false, "form"]])
        }
    }
}

/// Unrecognised third-party addons become explicit fit-gap tasks.
pub enum Coverage {
    Scenario(Scenario),
    Platform,
    Unknown,
}

/// Describe a shipped domain or extension without requiring it as a dependency.
pub fn coverage(addon: &str) -> Coverage {
    let (title, model, setup, acceptance) = match addon {
        "base" => (
            "Company setup",
            "res.company",
            "Verify company details, base currency, language and permitted companies in Settings.",
            "Sign in as a test operator and verify the company, currency and permitted records.",
        ),
        "contacts" => (
            "Contacts",
            "res.partner",
            "Map and validate customer and supplier records, addresses, tax IDs and external identifiers.",
            "Re-import a test contact using the same external ID and verify that its address updates without a duplicate.",
        ),
        "product" => (
            "Product catalogue",
            "product.template",
            "Map categories, units, sales prices and purchase information before importing products.",
            "Open a test product and verify that a quotation and a request for quotation use its configured values.",
        ),
        "uom" => (
            "Units of measure",
            "uom.uom",
            "Configure stock and purchase units, conversion factors and rounding.",
            "Convert a test purchase quantity into stock units and reconcile the rounded result.",
        ),
        "barcodes" => (
            "Barcode identification",
            "barcode.nomenclature",
            "Configure the scan nomenclature and barcode rules used on product labels.",
            "Scan a test label and verify that it resolves to the intended product.",
        ),
        "barcodes_gs1_nomenclature" => (
            "GS1 identification",
            "barcode.nomenclature",
            "Select the GS1 nomenclature and map the identifiers printed by suppliers.",
            "Parse a test GS1 label and compare its product and lot identifiers with the printed values.",
        ),
        "sales_team" => (
            "Sales teams",
            "crm.team",
            "Assign sales teams, responsible users and the sales access groups.",
            "Sign in as a test salesperson and verify team assignment and opportunity visibility.",
        ),
        "hr_recruitment" => (
            "Recruitment",
            "hr.applicant",
            "Assign a recruiter and define the stages for an open position.",
            "Move a sample application to interview and confirm that only authorized recruiters can open the resume.",
        ),
        "utm" => (
            "Campaign attribution",
            "utm.campaign",
            "Agree on the sources, media and campaign names used by sales and marketing.",
            "Select a campaign in a test transaction and verify the campaign reference after reopening it.",
        ),
        "link_tracker" => (
            "Tracked links",
            "link.tracker",
            "Choose the destination and campaign parameters for a tracked link.",
            "Open a sample link and verify its destination and recorded click.",
        ),
        "mass_mailing" => (
            "Email campaigns",
            "mailing.mailing",
            "Prepare a test list with one opted-in recipient and one blocked address.",
            "Review the campaign audience and verify the blocked address is excluded before delivery.",
        ),
        "survey" => (
            "Survey responses",
            "survey.survey",
            "Create a test survey with a required question and choose one response per invitation.",
            "Submit one response, reopen the same link and verify that the survey still has exactly one response.",
        ),
        "crm" => (
            "CRM pipeline",
            "crm.pipeline",
            "Configure pipelines, stages, qualification criteria and forecast categories.",
            "Qualify a test lead and verify that its owner, stage and forecast appear in the pipeline.",
        ),
        "sale" => (
            "Quotation to order",
            "sale.order",
            "Define quotation terms, pricing and the sales confirmation process.",
            "Confirm a test quotation and reconcile its customer, tax, order lines and total.",
        ),
        "sale_approvals" => (
            "Quotation approvals",
            "sale.order",
            "Publish a quotation confirmation workflow with a discount threshold and an independent reviewer.",
            "Confirm a quotation at the threshold and verify that the order waits for the reviewer's approval.",
        ),
        "erx" => (
            "Quotation follow-ups",
            "sale.order",
            "Assign a sent quotation expiring today to a salesperson with access to the ERX follow-up queue.",
            "Schedule a follow-up, refresh the queue and match the single activity to its receipt in the follow-up log.",
        ),
        "sale_management" => (
            "Sales operations",
            "sale.order",
            "Set sales responsibilities and review the quotation workflow with sales operators.",
            "Open a test quotation from Sales and trace the confirmed order under the assigned salesperson.",
        ),
        "sale_crm" => (
            "Opportunity to quotation",
            "crm.lead",
            "Set the handoff from a qualified opportunity to a sales quotation.",
            "Create a test quotation from an opportunity, confirm it and reconcile its booked amount.",
        ),
        "purchase" => (
            "Request for quotation",
            "purchase.order",
            "Set up vendors, purchase units, vendor prices and purchase approval rules.",
            "Confirm a test vendor quotation and verify the agreed prices, quantities and vendor.",
        ),
        "purchase_approvals" => (
            "Purchase order approvals",
            "purchase.order",
            "Publish a purchase order confirmation workflow with separate purchasing and finance reviewers.",
            "Submit a test order and verify that the inbox and order history show the same two decisions in sequence.",
        ),
        "purchase_hr" => (
            "Requesting departments",
            "purchase.request",
            "Link a requester to one active employee and department in the purchasing company.",
            "Submit a test request, transfer the employee and verify that the request retains its original department.",
        ),
        "stock" => (
            "Warehouses and inventory",
            "stock.warehouse",
            "Configure warehouses, locations, routes, operation types and opening quantities.",
            "Receive and deliver a test product, then reconcile movements and closing quantities.",
        ),
        "purchase_stock" => (
            "Purchasing and receipts",
            "purchase.order",
            "Align warehouse destinations, receipt operations and vendor billable quantities.",
            "Trace a test purchase order through receipt and vendor bill and reconcile its quantities.",
        ),
        "sale_stock" => (
            "Sales fulfilment",
            "sale.order",
            "Set warehouse routes, delivery operations and the invoicing policy.",
            "Trace a confirmed test order through delivery and invoice, including a partial delivery.",
        ),
        "account" => (
            "Accounting setup",
            "account.journal",
            "Review the chart of accounts, journals, taxes, payment terms and opening balances.",
            "Post a test invoice, register its payment and reconcile the receivable with the general ledger.",
        ),
        "account_approvals" => (
            "Journal posting approvals",
            "account.move",
            "Publish a posting workflow for a test journal with an independent reviewer and manual posting.",
            "Request posting and verify the entry stays in draft until approval. Post it and match the decision to the entry.",
        ),
        "account_dividend" => (
            "Shareholder registers and dividends",
            "account.share.register",
            "Confirm a register with shares totalling 100% and prepare a dividend resolution for its effective date.",
            "Calculate a test distribution and verify that direct holders' net amounts plus withholding equal the declared dividend.",
        ),
        "account_reporting" => (
            "Financial reporting",
            "reporting.report",
            "Review financial statements, reporting periods and comparison settings.",
            "Reconcile a trial balance for a test period to journal entries and drill down to its source.",
        ),
        "analytic" => (
            "Analytic accounting",
            "account.analytic.account",
            "Define analytic plans, cost centres and their allocation structure.",
            "Post a test allocation and reconcile its analytic balance to the source transaction.",
        ),
        "quality_control" => (
            "Quality controls",
            "quality.point",
            "Configure quality teams, control points and inspection criteria for transfers.",
            "Receive a test item, record a failed inspection and trace the quality alert to the transfer.",
        ),
        "hr" => (
            "Employee directory",
            "hr.department",
            "Set up departments, jobs, reporting lines and employee access before import.",
            "Open a test employee as HR and verify that a regular employee sees only permitted details.",
        ),
        "calendar" => (
            "Meetings and invitations",
            "calendar.event",
            "Confirm the organizer and attendee accounts and their time zones.",
            "Invite a colleague to a test meeting, accept the invitation and verify the response in the Calendar view.",
        ),
        "hr_leave" => (
            "Leave balances and holidays",
            "hr.leave.type",
            "Assign working schedules, leave types, opening balances and company holidays.",
            "Approve a leave request that spans a holiday and reconcile the charged hours with the employee's schedule.",
        ),
        "calendar_leave" => (
            "Leave on the team calendar",
            "hr.leave.holiday",
            "Set the company and work location for a holiday and verify the employees assigned to it.",
            "Open the team calendar across the holiday and an approved absence and verify the busy periods for the affected employees.",
        ),
        "hr_timesheet" => (
            "Weekly time and approvals",
            "hr.timesheet.week",
            "Assign employees, managers and projects before entering time.",
            "Log time to a task, submit the week and compare the manager's approved total with the recorded minutes.",
        ),
        "hr_leave_timesheet" => (
            "Timesheet capacity",
            "hr.timesheet.week",
            "Assign the employee's working schedule and review approved absences and holidays for the week.",
            "Open a week containing a holiday and an approved absence and reconcile the remaining capacity to scheduled working minutes.",
        ),
        "helpdesk_timesheet" => (
            "Time on support tickets",
            "helpdesk.ticket",
            "Choose the ticket's project and identify the employee who will log support time.",
            "Log time from a test ticket and verify the same minutes and ticket reference in the employee's timesheet.",
        ),
        "sale_timesheet" => (
            "Billing approved service time",
            "sale.timesheet.contract",
            "Price an hourly service invoiced on delivery, confirm the project customer's order and link the project to that order line.",
            "Release approved billable test hours to the order and verify their quantity and price on a single invoice.",
        ),
        "hr_expense" => (
            "Employee expenses and reimbursement",
            "hr.expense.category",
            "Configure expense categories, posting accounts, journals and employee payment details.",
            "Approve and post an employee-paid test claim, reconcile its reimbursement and trace the posted cost to its journal entry.",
        ),
        "documents_expense" => (
            "Receipt capture",
            "hr.expense",
            "Configure the Documents worker and choose a sample receipt with a legible total and date.",
            "Attach the receipt to a draft claim and compare the recognized merchant, date and amount with the original.",
        ),
        "sale_expense" => (
            "Rebilling project expenses",
            "hr.expense",
            "Link a billable project expense to its customer and choose a service on the customer's confirmed order.",
            "Release a posted test expense and reconcile its invoice line to the charge. Repeat the release and verify the charge appears once.",
        ),
        "approvals" => (
            "Approval workflows",
            "approval.workflow",
            "Define reviewers, operation scope, levels and the approval expiry for each workflow.",
            "Submit a staged test request and verify that only the eligible reviewer can advance each level.",
        ),
        "mail" => (
            "Messaging and outbox",
            "mail.activity",
            "Set up notification preferences, outgoing mail and activity assignment.",
            "Assign a test activity and send a message to an approved test mailbox, checking the delivery receipt.",
        ),
        "reporting" => (
            "Business reports",
            "reporting.report",
            "Define report lines, measures, dates and the drill-down source.",
            "Run a report with a restricted test user and match a visible figure to its underlying records.",
        ),
        "account_mail" => (
            "Accounting collaboration",
            "account.move",
            "Review document followers and activities for invoices and vendor bills.",
            "Schedule an activity on a test invoice and verify its recipient sees the invoice activity.",
        ),
        "account_deferral_scheduler" => (
            "Automatic deferral posting",
            "account.recurring.entry",
            "Choose on the company accounting form which companies have their due recognition periods posted automatically.",
            "Start a test deferral schedule with a due period and verify that the hourly job posts it, or records its reason on the schedule.",
        ),
        "purchase_mail" => (
            "Purchase collaboration",
            "purchase.order",
            "Define purchase document followers and purchasing activities.",
            "Schedule an activity on a test purchase order and verify its assignment from the activity menu.",
        ),
        "product_mail" => (
            "Product collaboration",
            "product.template",
            "Define the audience for internal product notes and updates.",
            "Write a test product note and verify its visibility to an authorised follower.",
        ),
        "stock_mail" => (
            "Warehouse collaboration",
            "stock.picking",
            "Route transfer activities and chatter to warehouse users.",
            "Assign a test transfer activity and verify its link and recipient in the activity menu.",
        ),
        "delivery" => (
            "Delivery methods",
            "delivery.carrier",
            "Configure delivery methods, carriers and price rules.",
            "Rate a test shipment and compare the selected carrier and price with its configuration.",
        ),
        "product_expiry" => (
            "Tracked product expiry",
            "product.template",
            "Configure expiry and alert periods on lot-tracked products.",
            "Receive a dated test lot and verify its expiration and alert dates.",
        ),
        "purchase_three_way_match" => (
            "Three-way matching",
            "purchase.order",
            "Set receipt and vendor billing policies for goods bought on purchase orders.",
            "Compare a test vendor bill against its purchase and receipt and identify a quantity discrepancy.",
        ),
        "stock_account" => (
            "Inventory valuation",
            "product.category",
            "Configure product category valuation, costing and journal accounts.",
            "Reconcile the valuation of a test receipt to its posted accounting entry.",
        ),
        "valuation" => (
            "Valuation controls",
            "product.category",
            "Review receipting controls with the inventory accounting owner.",
            "Validate a test receipt and verify that its valuation entries satisfy the configured controls.",
        ),
        "stock_barcode" => (
            "Warehouse scanning",
            "stock.picking",
            "Configure operation types, product barcodes and scan responsibilities.",
            "Scan a test receipt and verify the resulting transfer moves and processed quantity.",
        ),
        "stock_delivery" => (
            "Carrier fulfilment",
            "delivery.carrier",
            "Associate delivery methods with the carrier dispatch process.",
            "Prepare a test transfer for its carrier and verify the shipment status in the transfer.",
        ),
        "stock_fleet" => (
            "Fleet dispatch",
            "fleet.vehicle",
            "Enter vehicles, capacities and dispatch responsibilities.",
            "Assign a test batch to a vehicle and verify its load against the vehicle capacity.",
        ),
        "stock_landed_costs" => (
            "Landed costs",
            "stock.landed.cost",
            "Configure landed cost products, allocation methods and clearing accounts.",
            "Allocate a test freight charge and reconcile the valuation adjustment with its journal entry.",
        ),
        "stock_sms" => (
            "Delivery notifications",
            "stock.picking",
            "Choose the channels for which each validated delivery logs a customer text. Nothing is sent.",
            "Validate a test delivery and check the logged text and address. Tell the customer another way.",
        ),
        "web_map" => (
            "Contact maps",
            "res.partner",
            "Map coordinates and verify contact address data before import.",
            "Open a test contact on the map and compare its marker with the saved location.",
        ),
        "sample_library" => (
            "Library pilot",
            "sample_library.book",
            "Define the sample catalogue, authors and loan responsibilities.",
            "Lend and return a test book and confirm its resulting availability.",
        ),
        "acceptance_notes" => (
            "Shared notes",
            "acceptance_notes.note",
            "Identify the owners and audience for shared acceptance notes.",
            "Save a test note and verify that the intended reviewer can read it.",
        ),
        "project" => (
            "Projects and tasks",
            "project.project",
            "Define projects, their stages and the people responsible for tasks.",
            "Move a test task between two project stages and verify its owner and stage on the task board.",
        ),
        "helpdesk" => (
            "Customer support",
            "helpdesk.team",
            "Set up support teams, stages, service commitments and customer portal grants.",
            "Open a test ticket, reply publicly and verify that the authorized customer can read the reply in the portal.",
        ),
        "helpdesk_account" => (
            "Support credit notes",
            "helpdesk.ticket",
            "Choose a customer ticket and its eligible customer invoice.",
            "Create a draft credit note from the test ticket and verify the invoice, customer and ticket references.",
        ),
        "helpdesk_project" => (
            "Support tasks",
            "helpdesk.ticket",
            "Choose a support project and a ticket requiring follow-up work.",
            "Create a task from the ticket and verify the project and linked task from the ticket.",
        ),
        "helpdesk_sale" => (
            "Support quotations",
            "helpdesk.ticket",
            "Assign the customer to a ticket that needs a billable follow-up.",
            "Create a quotation from the ticket and verify that the quotation references the same customer and ticket.",
        ),
        "helpdesk_stock" => (
            "Support returns and exchanges",
            "helpdesk.ticket",
            "Select a delivered test item for the customer requesting a return.",
            "Initiate a return from the ticket and trace its transfer to the original delivery.",
        ),
        "documents" => (
            "Document workspaces",
            "documents.folder",
            "Set up folders, access rights, tags and ownership for a pilot team.",
            "Upload a test document and a second version, then verify both versions and folder access with the intended reader.",
        ),
        "documents_business" => (
            "Business document links",
            "documents.document",
            "Install the document integration for a source model and grant the test operator access to its records.",
            "Link a test document to its business record and verify the same document appears on the source record.",
        ),
        "documents_account" => (
            "Accounting documents",
            "account.move",
            "Choose a test invoice and configure access to its supporting document folder.",
            "Link a supporting document to the invoice and verify the document reference on the invoice.",
        ),
        "documents_mail" => (
            "File request collaboration",
            "documents.request",
            "Give the pilot users the Documents user right and a contact for their notifications.",
            "Assign a test file request to a colleague and verify their to-do, then submit the file and verify that the to-do is gone.",
        ),
        "documents_hr" => (
            "Employee documents",
            "hr.employee",
            "Select an employee and configure authorized access to personnel documents.",
            "Link a test document to the employee and verify its reference as an authorized HR user.",
        ),
        "documents_project" => (
            "Project documents",
            "project.project",
            "Choose the project and the folder for its working documents.",
            "Link a pilot document to the project and verify its reference on the project form.",
        ),
        "documents_purchase" => (
            "Purchasing documents",
            "purchase.order",
            "Choose a purchase order and the folder for supplier documents.",
            "Link a test supplier document and verify it appears on the corresponding purchase order.",
        ),
        "documents_sale" => (
            "Sales documents",
            "sale.order",
            "Choose a customer order and a folder for the supporting sales documents.",
            "Link a test document to the order and open its reference from the sales order.",
        ),
        "documents_approvals" => (
            "Document version release",
            "documents.document",
            "Choose a specific document version and configure the required approval workflow.",
            "Complete the approval for a test version and verify that the approved version can be released.",
        ),
        "documents_sign" => (
            "Signing a managed document",
            "documents.document",
            "Choose the source document version and set up a test signer.",
            "Request a signature on the test version and trace the signed document back to its source version.",
        ),
        "membership" => (
            "Membership and rewards",
            "membership.type",
            "Configure a membership type and the rules for earning and redeeming points.",
            "Credit a test member, redeem an eligible reward and reconcile the resulting entries with the member balance.",
        ),
        "promotion" => (
            "Retail promotions",
            "promotion.campaign",
            "Set the campaign period, eligible products and rewards.",
            "Simulate one eligible basket and one ineligible basket and compare the discount with the campaign rules.",
        ),
        "point_of_sale" => (
            "Store checkout",
            "pos.config",
            "Assign the store, stock location, payment methods and accounts to a point of sale.",
            "Complete a test sale and reconcile the session payments and stock movement with the items sold.",
        ),
        "pos_restaurant" => (
            "Restaurant service",
            "pos.restaurant.floor",
            "Set up a floor, tables and preparation stations before opening service.",
            "Send a test table order to preparation, split its bill and reconcile the payments to the original check.",
        ),
        "sign" => (
            "Signature requests",
            "sign.template",
            "Configure a test template, its recipient roles and required signing fields.",
            "Complete a signature request and verify that the signed document and its completion evidence are available.",
        ),
        "hr_payroll" => (
            "Payroll computation",
            "hr.payroll.structure",
            "Configure salary structures, rule categories and salary rules, and assign the payroll roles to the people who prepare and approve pay.",
            "Compute a test payslip run, reconcile each payslip line to its salary rule and approve the run as a payroll manager.",
        ),
        "hr_payroll_account" => (
            "Payroll posting",
            "hr.payroll.account.map",
            "Choose the payroll journal and map each salary rule to its debit and credit accounts for every company.",
            "Post an approved test payroll run and reconcile the journal entry to the totals of its salary rules.",
        ),
        "hr_payroll_history" => (
            "Payroll history",
            "hr.payroll.history.slip",
            "Map the source payslips, their details, journal references and opening tax contributions before the import.",
            "Import a test employee's historical payslips and reconcile their amounts and journal links to the source system.",
        ),
        "l10n_id_hr_payroll" => (
            "Indonesian statutory payroll",
            "hr.payroll.structure",
            "Enter each employee's tax status and BPJS terms and review the PPh 21, BPJS, THR and overtime rules of the structure.",
            "Compute a test payslip and reconcile its PPh 21 and BPJS lines to a manual calculation for the same employee.",
        ),
        "l10n_id_hr_payroll_bank" => (
            "Payroll bank files",
            "hr.employee",
            "Record each employee's beneficiary bank, account and payment channel and the company's debit account.",
            "Prepare the bank file of an approved test payroll run and reconcile its recipients and total to the run.",
        ),
        "manufacturing" => (
            "Manufacturing suite",
            "mrp.production",
            "Assign the operator, planner and manager roles and confirm that the warehouses and products of the plant are ready.",
            "Plan, release and complete a test manufacturing order and trace its materials, inspection and cost to the finished lot.",
        ),
        "mrp" => (
            "Production definitions and orders",
            "mrp.bom",
            "Set up work centers and publish a bill of materials or recipe revision with its operations, components and outputs.",
            "Release a test manufacturing order, record consumption and output on the shop floor and reconcile the inventory postings.",
        ),
        "mrp_barcode" => (
            "Production scanning",
            "mrp.production",
            "Label materials, lots and manufacturing orders with the barcodes operators scan.",
            "Scan the consumption of a test material on a manufacturing order and verify the posted quantity and lot.",
        ),
        "mrp_planning" => (
            "Production planning",
            "mrp.plan",
            "Create a warehouse plan with its date range, add supply rules for the planned products and enter work center capacity.",
            "Enter a test forecast, calculate requirements and reconcile a supply proposal to the projected balance of its week.",
        ),
        "mrp_quality" => (
            "Production inspection",
            "quality.point",
            "Configure control points for manufacturing operations and orders, with their measurement units and lot scope.",
            "Fail an inspection on a test manufacturing order, request a retest and trace both checks to the order.",
        ),
        "mrp_reporting" => (
            "Production reports",
            "mrp.bom",
            "Decide who reads the BoM Overview and the lot traceability reports, and review their inventory access.",
            "Open the BoM Overview of a test revision and follow an input lot downstream to the deliveries it affects.",
        ),
        "mrp_subcontracting" => (
            "Outside processing",
            "mrp.workorder",
            "Mark the operations a vendor performs and set their vendor, purchased service and custody locations.",
            "Send a test operation to its vendor and reconcile the service purchase order and the vendor movements.",
        ),
        "mrp_valuation" => (
            "Production costing",
            "mrp.production",
            "Choose the cost elements of production charges and confirm the costing of the consumed and produced products.",
            "Allocate a test production charge to the receipts of an order and reconcile the cost adjustment to the charge.",
        ),
        "purchase_payment_status" => (
            "Purchase payment status",
            "purchase.order",
            "Confirm that vendor bills and credit notes are linked to their purchase orders and review the payment terms in use.",
            "Pay part of a test vendor bill and verify the payment status and amount due shown on its purchase order.",
        ),
        "sale_payment_status" => (
            "Sales payment status",
            "sale.order",
            "Confirm that customer invoices and credit notes are linked to their sales orders and review the payment terms in use.",
            "Register a partial payment on a test invoice and verify the payment status and amount due shown on its sales order.",
        ),
        "stock_card" => (
            "Stock card",
            "product.product",
            "Decide which warehouses and locations the stock card covers and who may read it.",
            "Open the stock card of a test product for a period and reconcile its opening balance, moves and closing balance.",
        ),
        "stock_card_account" => (
            "Valued stock card",
            "product.product",
            "Confirm that the products on the stock card are valued and that their cost ledger is complete for the period.",
            "Open the stock card of a test product and reconcile its value balance to the inventory valuation of the same date.",
        ),
        "trade_history_migration" => (
            "Historical orders",
            "sale.order",
            "Agree which confirmed sales and purchase orders are restored at cutover and import their invoices and receipts first.",
            "Restore a test historical order and reconcile its import receipt, confirmed state and original invoice link to the source.",
        ),
        // Monthly reporting projections have no independent business records or setup view.
        "account_htap" => return Coverage::Platform,
        // It only marks transfers from a vendor to a customer; there is nothing to set up or to test.
        "stock_dropshipping" => return Coverage::Platform,
        // Shared design tools and additional view types have no independent business workflow.
        "web" | "web_gantt" | "web_grid" | "theme_office_blue" | "report_fonts" | "ai_base"
        | "account_map" | "crm_grid" | "mass_mailing_grid" | "report_designer" | "view_editor" => {
            return Coverage::Platform;
        }
        _ => return Coverage::Unknown,
    };
    Coverage::Scenario(Scenario {
        title,
        model,
        setup,
        acceptance,
    })
}
