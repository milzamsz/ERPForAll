# Enterprise Resource Execution (ERX)

The optional [ERX app](../addons/erx/manifest.toml) brings operational priorities, personal activities and approvals into one workspace. For example, a sales team can find quotations expiring today, schedule an internal follow-up and verify that it happened. The salesperson decides when to contact the customer or confirm an order.

[Try the public simulation in English](https://erfora.org/en/erx/) or [Bahasa Indonesia](https://erfora.org/id/erx/). The simulation uses fictional data and allows comparing several proposals. In the application each confirmation covers one quotation.

## My work across applications

Install ERX in a test database and give an internal user **ERX → My work** (`erx.group_work`). Open **ERX → My work** to see activity groups for the selected company context. A project task and a quotation appear in different groups when both have assigned activities and their source documents are visible. Open an overdue group to inspect the matching records. Resolve the work on the original documents and refresh the list.

The summary uses the Mail activity menu's bounded scan. A readable document with multiple activities is counted at its most urgent deadline. The due counter covers overdue and today's work. Upcoming work appears separately. The **My Activities** list is available for a full review. An activity without a readable document can appear under Other Activities without exposing the document.

When the Approvals menu is available, the review count opens the same approval inbox. Workflow stages, separation of duties and history remain with Approvals. The work role grants no additional source document access or business decision rights. It does not include the Sales follow-up role.

## Operational priorities

The top of **My work** shows groups of records that match [server-side rules](../addons/erx/src/work.rs), even if nobody assigned a reminder. Filter by business area or select work that is due or ready for review. The counts come directly from the ERP and require no AI provider.

ERP ranks visible, nonempty groups starting at 1. Due work comes first, then work ready for review. Each tier follows the order of the business rules. Filtering preserves the original rank. A single group may contain several documents, and a document can match several rules. Use each group's `document_count` and `priority_rank` in integrations. Adding group counts can double-count documents.

| Business area | Due | Ready for review or action |
| --- | --- | --- |
| Sales and CRM | My sent quotations expiring today, open opportunities at their expected closing date | Confirmed orders ready to invoice |
| Purchasing | | Purchase orders awaiting approval, submitted purchase requests |
| Inventory and valuation | Scheduled transfers still waiting or confirmed | Assigned transfers, submitted cost adjustments and posting changes, landed costs awaiting approval |
| Manufacturing and quality | Released production orders and proposed supply at their scheduled start | Produced orders and pending quality checks |
| Accounting | Posted customer invoices and vendor bills with outstanding balances, draft depreciation runs, recurring entries | |
| Projects and support | Unfinished tasks and tickets due for an update | Submitted timesheet weeks |
| People | Applicant follow-ups and my onboarding tasks | Leave requests, expense submissions and computed payroll runs |
| Sales channels and marketing | Open point-of-sale sessions past their end time, campaigns still scheduled at or after their send time, or queued without one | |
| Documents and signatures | My open file requests | Signature requests I sent that were declined |

Only nonempty groups from installed, readable models appear. Most groups cover all matching documents you can read in the active company. Personal groups are marked above. Dates use the local work day and timestamps use the current instant. Other apps can still contribute assigned activities and approval requests.

Opening a group rechecks access and eligibility. The list includes at most 200 matching records and retains the original conditions. If the last record has been handled since you opened the workspace, refresh the overview. A group count does not grant permission to approve, post or pay a document. Those operations run on the original record with its usual checks.

## Operations Inbox

Open **Operations Inbox** in **My work** to scan customer invoices due and confirmed orders ready for billing. The counts include cases in the selected company whose source documents you can read. Each scan records changes observed since the previous scan. It does not reconstruct events between scans. Partial payment keeps an invoice open. Settlement or completed billing closes the occurrence. A new match after resolution starts another occurrence.

Choose **Take case** to begin review, then **Schedule activity** to create one internal to-do for that occurrence. Open the source to investigate its history and any existing approvals. These operations never post, settle or approve a document. Refresh after an interrupted request. Upgrading ERX creates an empty case history. The first scan starts tracking current exceptions without requiring an AI provider.

## Delegate a review

The optional [Erfora agent](../integrations/erx-agent/README.md) accepts structured A2A tasks from another agent or from Codex through an MCP adapter. It calls `erx.work.agent_brief` using a named read-only ERP connection. Include `erx.work` and the intended source models in the model list and restrict the method to `agent_brief`. The user needs the separate **ERX delegation → Delegate operational reviews** role (`erx.group_delegate`) and ordinary access to the sources. This role includes My work. Existing ERX roles do not enable delegation. A connection with no readable source is refused. A valid review with no outstanding work returns an empty list.

The agent receives a date, group labels, counts, priorities and suggestions. Each request for data rechecks access. To inspect a document or act on a recommendation, go to **My work** in the ERP. A remote agent cannot open the quotation queue, schedule work, approve documents or read follow-up receipts through this channel.

## Evaluate quotation follow-ups

1. Use a [test installation](install.md) built from a revision containing `erx`. Include the `erx` client assets in the browser build. Install **ERX** explicitly in Apps. Its direct dependencies are Base, Web, Mail and Sales.
2. Grant an internal test salesperson the **Quotation follow-ups** role under ERX and the ordinary Sales user role. Their technical IDs are `erx.group_user` and `sales_team.group_sale_salesman`. The first role includes My work and does not grant Sales access. Use a normal user session in the relevant company.
3. In Sales, prepare a sample quotation assigned to that person. Give it an expiration date within the next seven calendar dates, including today. Mark it sent in the test environment. Keep outbound delivery disabled.
4. Open **ERX → Quotation follow-ups** or use the shortcut in Sales. Choose **Needs follow-up**. Check the quotation, select **Review**, then **Schedule activity**. The resulting To-Do belongs to you and is due today. You can cancel the review without creating anything.
5. Open **View receipt**. Check the quotation, salesperson, deadline and activity number. Find the activity on the quotation and complete it after the work is done. Refresh the queue to check the new status. A completed task does not establish a sale.
6. In **ERX → Follow-up log**, use the list and form to inspect a receipt. Pivot and graph views count recorded scheduling events. They cannot establish conversion, revenue or incremental impact.

## Automatic internal follow-ups

Enable the [ordinary job runner](installation/background-jobs.md) with `jobs_run_in_app = true`. If the server uses `jobs_in_app_kinds`, include `erx.quotation_followup`. Grant **ERX → Automatic internal quotation follow-ups** (`erx.group_proactive`) to an internal test salesperson with Sales access. This role includes the manual workflow. Granting it does not scan existing quotations.

When the owner marks their quotation sent or changes its expiry or assignment while it is sent and assigned to them, ERPForAll queues the check with that transaction. A manager editing another person's quotation does not queue it for them. With a future expiration date, the check becomes due at local midnight six days before expiry. Inside the seven-day window it becomes due immediately. Check the Follow-up log and quotation after the worker runs. No customer message, order confirmation or approval is issued.

The worker rechecks roles, company, ownership, current expiry, existing activities and access under the original salesperson. A later local opening can defer the check. An obsolete quotation or covered cycle produces no additional activity. Removing the automatic role prevents the worker from scheduling a new activity. Existing receipts survive reassignment. The next owner can see that a cycle was recorded without seeing the previous owner's private receipt.

## How ERP makes the decision

| Step | Behavior |
| --- | --- |
| Detect | On open or refresh, read the user's sent quotations in the active company from the local date through six days later. ERP sorts by expiration date, then quotation ID. Scheduling status never changes the rank. The optional worker checks a single quotation at its scheduled time. |
| Check coverage | Existing visible activities on the quotation count too. An open activity takes precedence. Otherwise a completion within the expiration window can cover the quotation. A receipt survives removal of the original activity. |
| Review | Manual review binds a source revision to company, salesperson, document, day, expiration and last write. The client sends the selected ID and revision back. The worker checks the scheduled cycle under its separate role. Neither a revision nor a job payload grants access. |
| Execute | Check roles and source read/write rights, lock the quotation, reread it and recheck eligibility. Create the internal task as the caller. Read back the activity, verify its fields and append the receipt in the same transaction. A failed check rolls it back. |
| Reconcile | A unique company, quotation and expiration date identifies each cycle. Replaying the same valid request returns the original receipt. A changed source requires a fresh review. A separate manual task created concurrently outside ERX is outside this guarantee. |

Only the salesperson's own receipts for readable quotations are visible. Ordinary users cannot create receipts directly, edit them or remove them. The server elevates only to append verified receipt values. This action neither submits a business approval nor changes quotation status. Existing [approval rules](approval-integrations.md) still apply at their source.

The queue runs without an AI provider. The model-level `erx.execution.preview` method is eligible for read-only assistant discovery subject to the company's assistant settings and caller access. `action_schedule` is available for explicit confirmation in the application and is excluded from assistant discovery. No AI output determines eligibility, quantities, recipients or dates.

## Troubleshooting

| Symptom | Check |
| --- | --- |
| Missing menu or access denied | Check installation, current browser bundle, both roles, company and source permissions. Use a normal interactive session. Elevated, impersonated and scoped principals cannot use this queue. |
| Empty list | Check ownership, Sent status, expiration, active company, user time zone and selected status. The full document count covers all eligible quotations. The status counters and filters cover the first 100, and the queue flags a partial result. |
| A quotation already has a task | Inspect its activities. **In the log** means a receipt exists without a matching active task or visible completion. Reconcile the original activity before any manual follow-up. |
| The source changed or a request timed out | Refresh and check the quotation and the log first. A new day, changed expiry, reassignment, cancellation or new task can invalidate a proposal. Avoid blind retries. |
| Too many activities to verify | The check stops above 2,000 related activities. Review activity volume and coverage before scheduling more work. |

For support, provide the app version, steps, visible status and a fictional reproduction in [Discussions](https://github.com/IndoERP/ERPForAll/discussions). Leave out customer details, screenshots of private records and credentials.

## Verify a change

Run the [development setup](development.md) first. The [installation and access test](../crates/erp-suite-sale/tests/sale_order/erx.rs) uses PostgreSQL. The browser tests cover [operational priorities and navigation](../addons/erx/static/tests/work.test.ts) and [quotation review, failures and retries](../addons/erx/static/tests/queue.test.ts).

```sh
cargo test --locked -p erp-addon-erx
cargo test --locked -p erp-suite-sale --test sale_order erx::
cargo test --locked -p erp-test-models --test access_entry_points
python3 -I scripts/check-approval-inventory.py
eval "$(scripts/web-toolchain.sh env)"
(cd web && pnpm exec vitest run addons/erx/static/tests/)
```

For another business workflow, start with the owning addon's records, scope, approval policy and evidence of success. Test changed records, denied access, duplicate requests and failed verification before allowing writes. This pilot does not install automatic purchasing, stock transfers, payments or a generic executor for arbitrary model calls.
