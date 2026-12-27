---
schema: 1
id: user/approvals-workflows-and-inbox
title: "Multistage Approval Workflows and Activity Inbox"
description: "Configure multistage approval workflows with ordered review steps, publish immutable policy revisions, and review, approve, or deny pending requests in My approvals."
audience: "functional"
kind: "task"
module: "approvals"
version: "next"
lang: "en"
models: []
rpc: []
spec_ids: []
---
<!-- SPDX-License-Identifier: MIT OR Apache-2.0 -->

# Multistage Approval Workflows and Activity Inbox

Click the clock icon (**Activities**) and choose **My approvals**. Start on the document when you need its lines, attachments or accounting details. Both entry points use the same request. Administrators manage revisions in **Settings → Approval Workflows**.

<a id="roles-and-access"></a>
## Enable reviews where people work

A Settings administrator installs the relevant integration once per database. Select the company before enabling a control or publishing a document workflow. Installing the integration alone does not impose a new review on every company.

| Business area | How to enable it | What happens next |
| --- | --- | --- |
| Purchase | **Enable approvals** in Purchase Settings | Publish a purchase order workflow. For requisitions, separately enable **Review purchase requests in My approvals**. |
| Sales | **Enable approvals** in Sales Settings | Publish a quotation workflow, optionally limited by amount or discount. A portal signature cannot open an internal review for the customer. |
| Accounting | **Enable posting approvals** in Accounting Settings | Publish a posting workflow. **Review budgets and amendments in My approvals** is a separate company setting. |
| Inventory accounting | **Install My approvals** in Inventory accounting | Select cost adjustments or cost method changes in the company settings. Landed costs use the adjustment route. |
| Time off and employee expenses | The business addons include the shared review service | Submit on the request or claim. Team menus filter the same inbox. The company can require a separate decision before paying a reimbursement. |
| Other fixed reviews | Install the shared service with a business integration or install the `approvals` module | In General Settings, use **Send new submissions to My approvals** for the installed business actions. Choices include payroll batches, weekly timesheets, dividend resolutions, late register receipts and supply proposals. |

Internal users can see their own submissions and decisions. A pending stage appears for its eligible reviewers in the document company. A reviewer also needs access to the source and the business role needed to perform the decision. Settings access alone does not confer signing authority.

<a id="configure-workflows"></a>
## Choose how a decision protects the document

For a configurable route, open **Settings → Approval Workflows → New**. Choose the company, **User**, **Write**, the model and the method. Name the workflow, select the review mode and add 1 to 16 ordered steps. Give each step a name and assign users or groups. Check the application or privilege before the group name. The **Approvers** column shows the configured users and groups for each stage. Save the draft, check the steps, then **Publish**.

- **Native approval** keeps the business module's own rules. Leave document review off to use those rules alone. **Operation policy (keep native review)** protects the original RPC separately. Existing technical policies keep this behavior.
- **Document workflow** binds the decision to one version of one document. A qualified signature can satisfy the equivalent business requirement. Staff finish a reviewed confirmation or posting from the original document.
- **Workflow plus mandatory native review** adds the mandatory manager step when the order requires it. Acknowledge the extra review explicitly. Allow a separate reviewer for each signature and reserve one of the 16 steps for the additional control.

A technical operation on a shared record considers all active companies available to the caller. A denial takes precedence over approval. A single approval route protects the operation even if another company has no policy. Publishing overlapping technical approval routes for different companies is blocked. For different groups per company, publish company-specific document workflows.

<a id="choose-the-final-action"></a>
### Choose the final action

The default leaves confirmation or posting to the requester and keeps a declined document in its current state. Purchase orders, quotations and journal entries have two independent options on each document workflow revision.

- **Execute automatically on final approval** runs the ordinary confirmation or posting action.
- **Cancel the document on rejection** runs the ordinary cancellation action after a decline.

The job worker runs `base.approval_action` after the decision commits. Keep an ordinary worker enabled when using these options. A worker restricted to named caller jobs cannot dispatch this system job. The job checks the requester's current access, company, workflow, document version and signatures. Check **Automatic action** on the receipt for the result. If a business check fails, the decision remains in history and an approval can still be used manually if the document and authority match.

<a id="purchase-threshold"></a>
### Example with a purchase threshold

Suppose the company requires a Purchase Manager at IDR 50 million. For a buyer confirming an IDR 100 million RFQ, choose `purchase.order` and `button_confirm`, **Document workflow**, then Purchase Manager followed by Finance. Restrict the first step to qualified Purchase Managers. The buyer confirms, Purchasing signs once, Finance signs once and the buyer confirms the reviewed order. No third signature is due. The buyer retains their original rights. If a separate manager review is required, choose the additional mode and provide another qualified manager.

The review covers the figures it saw. When a confirmed purchase order, or one that is **To Approve**, is raised to a total that the workflow would review, the change is refused. Order the extra amount on a new request for quotation. An order that is still **To Approve** can also be cancelled, set to draft, changed and confirmed again. Lower totals need no new review.

For quotations use `sale.order` and `action_confirm`. The discount measure uses the greater of the highest line discount and the effective order discount. A matching quotation needs internal authorization before the customer can sign it. A lower unit price typed by hand does not count as a line discount.

To include manual price cuts, select **Highest reduction from the pricelist (%)** (`price_reduction`). For each product, the ERP compares the quoted unit price after its line discount with the current price for the order's quantity, unit, pricelist, date and currency. The highest percentage reduction applies. For example, a price of 98 with a 9% line discount is 10.82% below a list price of 100. A product without a positive reference price, a down payment or a section or note contributes nothing. The ERP rechecks this percentage at confirmation, including portal acceptance. A change in the percentage invalidates that review. Published discount conditions keep their original meaning.

After confirmation, if a higher total, discount or price reduction would require review, submit the change on a new quotation.

<a id="customer-credit-notes"></a>
### Example with customer credit notes

For an IDR company, choose `account.move`, `action_post` and **Document workflow**. Set **Applies when** to **Document type** equals **Customer Credit Note**. Edit the review steps as follows.

| Step | Include step when |
| --- | --- |
| Accounting Manager | Leave blank |
| Finance Manager | Amount in company currency is at least 10,000,000 |
| Director | Amount in company currency is at least 50,000,000 |

A credit of 9,999,999 requires Accounting. Both 10,000,000 and 49,999,999 require Accounting and Finance. At 50,000,000 all three sign. This rule leaves customer invoices, vendor bills, vendor credit notes and journal entries outside the workflow.

Accounting compares the positive magnitude using its conversion for the accounting date on the draft. If the month of that date is locked, posting moves the entry to an open date. The approval stays valid when that happens on a later day. For a journal entry it compares the total debit in company currency, whatever currencies the items use. A missing required rate stops submission. A direct credit, an edited partial refund and a full reversal all reach the posting control. A pending credit stays unposted. Finish the reviewed credit before expecting the full reversal to reconcile. Submit documents individually when a batch would mix review obligations.

Use AND and OR groups in the condition editor. Blank means always. For `account.move` this includes the entries that payments, bank statements, depreciation, closing entries and stock valuation create and post in one step. Nobody can review those entries, so a workflow that covers them stops the whole operation, and the message names the workflow. Limit a posting workflow by **Document type** or journal, also when it has an amount rule. Sales receipts and purchase receipts are document types of their own. A rule for **Vendor Bill** does not cover them. All three integrations support document amount, currency ID and partner ID. Purchase and Accounting also support company amount. Accounting adds document type, purchase match status, company currency ID and journal ID. Compare amounts using equality, inequality or ordering. Compare identifiers, document types and match statuses using equality or inequality. Enter a currency condition alongside any threshold expressed in document currency. Unsupported fields, invalid values or a match with no applicable steps block the operation.

<a id="vendor-bill-match"></a>
### Review exceptions on vendor bills

Enable **Three-Way Bill Matching** in Purchase Settings and **Enable posting approvals** in Accounting Settings. In the company's document workflow for `account.move` and `action_post`, combine **Document type = Vendor Bill** and **Purchase Match != Matched** with **AND**. Assign an independent reviewer and publish the workflow.

A bill for 12 units when only 10 were received stays in draft for review. A matched bill can post directly under this rule. The rule also sends bills with unlinked items or an unavailable comparison for review, including when the matching addon is missing. Other document types have the status **Not applicable**, so keep the document type condition. The system checks the match again at posting. If it has changed, withdraw the old request and submit again.

<a id="requester-authority"></a>
### Decide what the requester can cover

| Requester authority | What happens when Finance initiates a Purchasing → Finance → Director workflow |
| --- | --- |
| Require independent approval | Other people sign all three steps. This is the default. |
| Skip own approval steps | Finance is skipped if the requester qualifies for that step. Purchasing and Director still sign. |
| Skip through authorized level | To allow Finance to cover Purchasing too, enter `1` in **Covers earlier steps** on the second step. Leave it empty to keep Purchasing independent. |

Numbers refer to the ordered steps starting at 1, before conditions filter the route. Job titles and later positions never imply authority over earlier stages. Skipped steps record the requester, time, revision and reason. They carry no signature. If every required step is covered, the normal operation can finish with an audit record. Delegated actions require independent review. The requester cannot manually sign a remaining step.

<a id="workflow-lifecycle"></a>
## Change a rule without losing work

**Create revision** copies a workflow into a draft. The current version remains active until publication succeeds. Publishing a revision or archiving a workflow closes its open document reviews, also those with signatures. The documents stay as they are and their requesters submit them again. The closed reviews and signatures stay in the history. To avoid double work, let reviewers finish urgent documents first. Archiving an operation policy expires incomplete technical requests. Reactivation keeps past decisions in history.

Switching off an optional fixed route changes new submissions only. A pending native document keeps its original controls. Do not uninstall an addon to switch off a company setting. After upgrading, check overlapping technical policies before enabling a document route. A broad operation rule may already cover the method.

<a id="review-requests-inbox"></a>
## Submit, review and finish

1. Submit or confirm on the source. Look under **My requests** for the stage and history. Use **To review** for work assigned to you and **Reviewed** for your past decisions.
2. Open the source to check its company, amount and evidence. Approve or deny the current stage. Give a reason when returning a document. Refresh after another reviewer acts.
3. For a configurable document workflow, the requester repeats the protected action after the final signature unless automatic execution is enabled. For a technical operation, keep the original dialog open and use **Check approval**. Fixed routes apply the decision to the source directly.
4. Withdraw a stale submission and submit again after correcting the document. Sending an unchanged RFQ or quotation to the partner keeps its review. Changed amounts, lines, eligibility or approval authority can invalidate a decision. On vendor bills, purchase receipts and customer credit notes, so can a change of the recipient bank account: another account number, holder, bank or BIC. Old signatures remain attached to their original cycle.
5. If the requester is away, a colleague cannot use the signatures of that request. An administrator of the business app can withdraw it for them: **Withdraw review** on a journal entry (Accounting Administrator), **Withdraw Approval** on a purchase order (Purchase / Administrator) or quotation (Sales / Administrator). The history names that administrator. The colleague then submits the document as the new requester. When somebody else created the document, the request title names that user.

The activity clock counts stages you can decide. A stage drops off when another reviewer signs, the request is withdrawn or your access changes. The clock shows recent assignments and decisions. It notifies you of changes while the application is open. Click an entry to open its receipt.

On purchase orders, **To Review** shows your current assignments. **To Approve** shows orders in the native approval state and feeds the **Awaiting Approval** count on Purchase Overview. On purchase requests, sales orders and accounting entries, use **To Approve** for your current assignments. **Waiting Approval** shows pending submissions you can see. Clear other status filters first if they exclude drafts.

Inventory adjustments require an Accounting Manager other than the preparer. A landed cost completes after every associated adjustment posts. The preparer or an Accounting Manager can withdraw a pending or declined adjustment or cost method change. A new submission requires a fresh decision. On a landed cost, use **Withdraw Cost Requests** and **Submit Cost Requests** with write access to the document. Posted shares stay in place. Replanning cancels outstanding reviews of replaced supply proposals.

<a id="troubleshooting"></a>
## If a review cannot proceed

Check the active company, the business integration, reviewer membership, access to the source and the remaining steps. Each required signature needs a distinct eligible person. If you are the only reviewer left for a later step, you cannot sign an earlier one. Ask another reviewer of that step. If a policy overlaps another route, narrow its selector or replace it after finishing pending work. Check the source before retrying a payment or posting. A blocked automatic posting leaves its parent operation incomplete. For example, a bill with a service period posts its deferral entry at the same time: add a condition to a workflow for journal entries that leaves out the company's automatic entry journal.

See [employee expenses](https://github.com/IndoERP/ERPForAll/blob/main/docs/expenses.md) and the [integration checklist](https://github.com/IndoERP/ERPForAll/blob/main/docs/approval-integrations.md).
