<!-- SPDX-License-Identifier: MIT OR Apache-2.0 -->
# Approval inventory

Use this checklist when changing a business action or adding an addon. The inventory covers the shipped manifests under `addons/`, including automatic bridges, localizations, data-only addons and examples. Each row follows a decision or a related operation to its owner. Rows for addons without a review identify the scope checked.

## How to read the checklist

- **Shared** uses the existing request, policy, inbox or decision service.
- **Optional** connects a business action to shared review when the company enables its integration or publishes a matching workflow. Retain the source controls for work that started under the previous route.
- **Linked** consumes another action’s decision or delegates to that action. Review the named upstream path when changing the link.
- **Control** preserves a permission check, business validation, recipient consent or recorded external evidence. These actions have no independent reviewer queue.
- **None** means the source review found no approval flow. Keep the addon free of approval dependencies.

The addon link opens the reviewed implementation or manifest. **Test** links identify regression coverage for the path or its shared integration. **Source** identifies a static check only. Record actual test results on the linked issue. The [umbrella issue][296] tracks acceptance across addons. The related changes cover [conditions][293], [requester authority][294] and [one decision per business step][295].

## Review before merging

1. Identify who submits, who can decide, which company owns the document and what can change before execution. Inspect confirmations, postings, releases, refunds, reversals and closing actions as well as explicit approval buttons.
2. Update the row for each action. Add a row when a bridge or localization changes a decision, consumes a decision or introduces a new business effect. Link the implementation issue and the regression test. Keep the [purchase scenarios](../crates/erp-suite-sale/tests/sale_order/purchase_approvals.rs) as a worked example.
3. Verify the original route with integration disabled, two companies, authorization on both screens, upgrades with pending work, retries, stale decisions and a single execution. Record the actual checks on the linked issue. Track unfinished work before closing the umbrella.
4. Run `python3 scripts/check-approval-inventory.py`. It reconciles manifests, evidence paths and conventional approval hooks. Changing a business decision inside a differently named method still requires a human review.

[300]: https://github.com/IndoERP/ERPForAll/issues/300
[293]: https://github.com/IndoERP/ERPForAll/issues/293
[294]: https://github.com/IndoERP/ERPForAll/issues/294
[295]: https://github.com/IndoERP/ERPForAll/issues/295
[296]: https://github.com/IndoERP/ERPForAll/issues/296
[299]: https://github.com/IndoERP/ERPForAll/issues/299
[305]: https://github.com/IndoERP/ERPForAll/issues/305
[331]: https://github.com/IndoERP/ERPForAll/issues/331
[337]: https://github.com/IndoERP/ERPForAll/issues/337

## Shared services and administration

| Addon | Business action or scope | Original mechanism | Current route | Status | Issue | Evidence |
|---|---|---|---|---|---|---|
| [base](../addons/base/src/mcp_connections.rs) | Preview agent policy before a grant | Connect AI | Show a verdict to the owner without authorizing a call or opening a request | Linked | [#331][331] | [Test](../crates/erp-test-models/tests/api_key_login_http.rs) |
| [base](../addons/base/src/ir_approval_policy.rs) | Operation admission | RPC policy and revision | Use the strictest matching policy across active companies and reject overlapping approval routes | Shared | [#300][300] | [Test](../crates/erp-cli/tests/approval_policy.rs) |
| [base](../addons/base/src/approval_request.rs) | Review, deny, cancel and resume | Operation receipt | Keep identity, stage signatures, exclusions and history | Shared | [#296][296] | [Test](../crates/erp-test-models/tests/approval_document_upgrade.rs) |
| [base](../addons/base/src/approval_request/surface.rs) | Read and decide from the request form | Scoped requests and queues | Limit actions to the eligible viewer and current step | Shared | [#296][296] | [Test](../crates/erp-cli/tests/approval_http.rs) |
| [base](../addons/base/src/server_action/reviewed.rs) | Dispatch a reviewed server action | Private job hook | Pass a run reference and selected IDs to the source for fresh authorization | Shared | [#337][337] | [Test](../crates/erp-suite-sale/tests/sale_order/automation.rs) |
| [base](../addons/base/src/approval_request/automation.rs) | Dispatch a signed document action | Final decision | Run the guarded action in a job with fresh requester authority and retain the decision on failure | Shared | [#300][300] | [Test](../crates/erp-suite-sale/tests/sale_order/purchase_approvals.rs) |
| [approvals](../addons/approvals/src/automation.rs) | Confirm, post or cancel after the final decision | Opt-in document workflows | Recheck the active policy, requester, source and signatures before running the ordinary source method | Optional | [#300][300] | [Test](../crates/erp-suite-sale/tests/sale_order/purchase_approvals.rs) |
| [base](../addons/base/src/approval_request/queue.rs) | Show assignments and outcomes | Activity menu | Use the visible stage and current company scope for the activity count and updates | Shared | [#300][300] | [Test](../crates/erp-cli/tests/approval_http.rs) |
| [approvals](../addons/approvals/src/request_views.rs) | Approve or decline a document from the inbox | Document actions | Bind each click to the displayed request, stage and digest | Shared | [#296][296] | [Test](../crates/erp-cli/tests/approval_http.rs) |
| [approvals](../addons/approvals/src/workflow.rs) | Publish a workflow | Operation editor | Company, action, mode and conditions belong to one revision | Shared | [#293][293] | [Test](../crates/erp-cli/tests/approval_configuration.rs) |
| [approvals](../addons/approvals/src/routing.rs) | Route and resume a document | Separate business and RPC checks | Bind decisions to the current version and eligible reviewers | Shared | [#295][295] | [Test](../crates/erp-suite-sale/tests/sale_order/purchase_approvals.rs) |
| [approvals](../addons/approvals/src/documents.rs) | Review from a document or My approvals | Document requests | Use one request and one decision sequence per submission | Shared | [#296][296] | [Test](../crates/erp-cli/tests/approval_http.rs) |
| [approvals](../addons/approvals/src/native.rs) | Connect fixed business roles | Module-specific buttons | Company switches select new submissions for the shared inbox | Shared | [#296][296] | [Test](../crates/erp-suite-account/tests/dividends.rs) |
| [web](../addons/web/static/src/client/activity-menu.ts) | Open My approvals | Application launcher | Notify reviewers and requesters and open the receipt from the activity menu | Shared | [#300][300] | [Test](../addons/web/static/tests/client-activity-menu.test.ts) |
| [ai_base](../addons/ai_base/src/capabilities/workflows.rs) | Publish an assistant capability | Administrator review wizard | Require an authorized operator and the current draft version | Control | [#296][296] | Source |
| [ai_base](../addons/ai_base/src/operation.rs) | Resume an assistant write | User-confirmed tool and RPC policy | Require the originating user's operation receipt where approval applies | Shared | [#296][296] | [Test](../crates/erp-cli/tests/approval_http.rs) |
| [ai_base](../addons/ai_base/src/operation.rs) | Confirm an assistant form | Exact preview and existing operation or document workflow | Bind each form to the originating user, company and turn. Keep document review separate from RPC resumption | Shared | [#296][296] | [Test](../crates/erp-cli/tests/ai_config_install/tool_http.rs) |
| [ai_base](../addons/ai_base/src/implementation/settings.rs) | Apply a suggested setting | Administrator confirmation | Send protected changes through their original operation | Control | [#296][296] | Source |
| [mail](../addons/mail/src/activity_menu.rs) | Activity menu | Activities and reminders | The web client opens the shared inbox | Linked | [#296][296] | [Test](../web/tests/approval.test.ts) |
| [mail](../addons/mail/src/external_preview.rs) | Send an external message | Sender previews attachments | Preserve the sender's choice and the prepared content | Control | [#296][296] | Source |
| [report_designer](../addons/report_designer/src/native.rs) | Publish a print layout | Template editor | Keep template permissions and publication checks | Control | [#296][296] | [Test](../crates/erp-suite-pos/tests/receipt_design.rs) |
| [view_editor](../addons/view_editor/src/layout.rs) | Publish view changes | View permissions | Preserve layout validation and group restrictions | Control | [#296][296] | [Test](../crates/erp-suite-pos/tests/view_editor.rs) |

## Accounting and financial control

| Addon | Business action or scope | Original mechanism | Current route | Status | Issue | Evidence |
|---|---|---|---|---|---|---|
| [account](../addons/account/src/moves/post.rs) | Post entries, invoices and bills (`account.move.action_post`) | Accountant and period controls | Check document review before posting and numbering | Optional | [#293][293] | [Test](../crates/erp-suite-account/tests/posting_review.rs) |
| [account](../addons/account/src/moves/reversal.rs) | Refund or reverse a posting | Reversal wizard | Apply the posting route and recheck remaining credit after approval, before numbering or reconciliation | Linked | [#293][293] | [Test](../crates/erp-suite-account/tests/posting_review.rs) |
| [account](../addons/account/src/budget/mod.rs) | Confirm and validate a budget | Budget workflow | Use the optional Accounting review for new confirmations | Optional | [#296][296] | [Test](../crates/erp-suite-account/tests/posting_review.rs) |
| [account](../addons/account/src/budget/amendment.rs) | Submit and approve an amendment | Budget manager decision | Route new amendments through the same budget setting | Optional | [#296][296] | [Test](../crates/erp-suite-account/tests/posting_review.rs) |
| [account](../addons/account/src/budget/avc.rs) | Allow a budget overrun | Override privilege | Check budget authority at the original commitment | Control | [#296][296] | Source |
| [account](../addons/account/src/payment/register.rs) | Register payments on source documents | Payment registration wizard | Validate eligible balances before creating payment records | Control | [#296][296] | Source |
| [account](../addons/account/src/payment/mod.rs) | Post payments | Payment and ledger checks | Require the valid payment state and posted entry | Control | [#296][296] | Source |
| [account](../addons/account/src/payment/mod.rs) | Validate paid payments | Manual reconciliation | Match an existing payment without creating another decision | Control | [#296][296] | Source |
| [account](../addons/account/src/payment/adoption.rs) | Adopt a posted payment | Existing ledger movement | Link the original entry without paying again | Control | [#296][296] | [Test](../crates/erp-suite-account/tests/payment_adoption.rs) |
| [account](../addons/account/src/bank/adoption.rs) | Adopt a posted bank transaction | Existing bank entry | Retain the original journal link | Control | [#296][296] | [Test](../crates/erp-suite-account/tests/bank_adoption.rs) |
| [account](../addons/account/src/payment/mod.rs) | Cancel a payment or reset a rejected payment | Payment state control | Prevent reuse of posted entries | Control | [#296][296] | Source |
| [account](../addons/account/src/bank/mod.rs) | Post a bank statement | Statement and reconciliation controls | Keep reconciliation with Accounting | Control | [#296][296] | [Test](../crates/erp-suite-account/tests/bank_batch.rs) |
| [account](../addons/account/src/asset/mod.rs) | Validate and close assets | Lifecycle checks | Keep asset eligibility and accounting locks | Control | [#296][296] | Source |
| [account](../addons/account/src/asset/mod.rs) | Post depreciation | Asset schedule | Require successful posting for each generated entry | Linked | [#296][296] | Source |
| [account](../addons/account/src/asset/settlement.rs) | Post or reverse asset settlement | Asset settlement service | Keep settlement tied to its ledger result | Linked | [#296][296] | Source |
| [account](../addons/account/src/recurring/mod.rs) | Post a recurring or deferred entry | Schedule and due date | Use the accounting posting boundary | Linked | [#296][296] | [Test](../crates/erp-suite-account/tests/deferral_scheduler.rs) |
| [account](../addons/account/src/recurring/run.rs) | Run recognition through a cutoff | Due schedules and accounting period | Apply schedule posting rules to each due entry | Linked | [#296][296] | [Test](../crates/erp-suite-account/tests/deferral_scheduler.rs) |
| [account](../addons/account/src/consolidation/engine.rs) | Post consolidation adjustment | Consolidation controls | Keep consolidation scope and period checks | Control | [#296][296] | Source |
| [account](../addons/account/src/invoice/issued_schedule.rs) | Post an issued invoice | Issued terms and party checks | Keep issued data validation on the posting path | Linked | [#296][296] | Source |
| [account_approvals](../addons/account_approvals/src/posting.rs) | Review a posting (`account.move.action_post`) | New bridge | Match the document and company before any accounting effect | Optional | [#293][293] | [Test](../crates/erp-suite-account/tests/posting_review.rs) |
| [account_approvals](../addons/account_approvals/src/budget.rs) | Review a budget (`account.budget.action_budget_validate`) | New bridge | An independent Accounting Manager validates a submitted budget | Optional | [#296][296] | [Test](../crates/erp-suite-account/tests/posting_review.rs) |
| [account_approvals](../addons/account_approvals/src/budget.rs) | Review an amendment (`account.budget.amendment.action_approve`) | New bridge | Use one manager decision from the source or inbox | Optional | [#296][296] | [Test](../crates/erp-suite-account/tests/posting_review.rs) |
| [account_deferral_scheduler](../addons/account_deferral_scheduler/src/lib.rs) | Run due deferrals | Scheduled recognition | Call the existing schedule posting action | Linked | [#296][296] | [Test](../crates/erp-suite-account/tests/deferral_scheduler.rs) |
| [account_dividend](../addons/account_dividend/src/register.rs) | Confirm ownership | Share register controls | Validate the ownership record at confirmation | Control | [#296][296] | [Test](../crates/erp-suite-account/tests/dividends.rs) |
| [account_dividend](../addons/account_dividend/src/resolution.rs) | Approve or return a resolution (`account.dividend.action_approve`) | Resolution review | Route the submitted resolution to an Accounting Manager | Optional | [#296][296] | [Test](../crates/erp-suite-account/tests/dividends.rs) |
| [account_dividend](../addons/account_dividend/src/posting.rs) | Post and reverse dividends | Approved distribution | Preserve the resolution decision and accounting checks | Linked | [#296][296] | [Test](../crates/erp-suite-account/tests/dividends.rs) |
| [account_mail](../addons/account_mail/src/send.rs) | Send invoices | Email and print preview | Keep delivery separate from posting | Control | [#296][296] | Source |
| [account_map](../addons/account_map/manifest.toml) | Customer and supplier maps | Map views | Display locations | None | [#296][296] | Source |
| [account_htap](../addons/account_htap/src/lib.rs) | Synchronize journal projections | Database triggers | Preserve source permissions in reports | None | [#296][296] | Source |
| [account_reporting](../addons/account_reporting/src/budget_avc_report.rs) | Report approved amendments | Financial reporting | Read authoritative balances and decision status | Linked | [#296][296] | Source |
| [analytic](../addons/analytic/src/allocation.rs) | Execute an allocation | Cost allocation service | Keep dimension, scope and execution checks | Control | [#296][296] | Source |

## Purchasing and sales

| Addon | Business action or scope | Original mechanism | Current route | Status | Issue | Evidence |
|---|---|---|---|---|---|---|
| [purchase](../addons/purchase/src/order.rs) | Confirm an RFQ (`purchase.order.button_confirm`) | Direct confirmation or manager threshold | Select native, workflow or additional review per company | Optional | [#295][295] | [Test](../crates/erp-suite-sale/tests/sale_order/purchase_approvals.rs) |
| [purchase](../addons/purchase/src/order.rs) | Approve a waiting PO (`purchase.order.button_approve`) | Purchase Manager threshold | Let in-flight native orders finish under the original check | Control | [#295][295] | [Test](../crates/erp-suite-sale/tests/sale_order/purchase_approvals.rs) |
| [purchase](../addons/purchase/src/line.rs) | Edit confirmed order lines | Amount and change controls | A workflow signature grants no ongoing edit privilege | Control | [#295][295] | [Test](../crates/erp-suite-sale/tests/sale_order/purchase_approvals.rs) |
| [purchase](../addons/purchase/src/request.rs) | Submit, approve or return a purchase request | Manager decision and budget reservation | Use the optional manager inbox for new submissions | Optional | [#296][296] | [Test](../crates/erp-suite-sale/tests/sale_order/purchase_approvals.rs) |
| [purchase](../addons/purchase/src/request.rs) | Close an approved request | Manager closes a completed request | Require the existing approval state before closure | Control | [#296][296] | Source |
| [purchase](../addons/purchase/src/requisition.rs) | Confirm an agreement | Requisition state checks | Retain agreement confirmation rules | Control | [#296][296] | Source |
| [purchase](../addons/purchase/src/direct_bill_integrity.rs) | Post a vendor bill | Purchase source checks | Validate linked orders on the Accounting posting path | Linked | [#296][296] | [Test](../crates/erp-suite-sale/tests/purchase_payment_status_orders.rs) |
| [purchase](../addons/purchase/src/bill_origins.rs) | Post issued purchase items | Original bill provenance | Validate issued item links on posting | Linked | [#296][296] | Source |
| [purchase_approvals](../addons/purchase_approvals/src/order.rs) | Review order confirmation (`purchase.order.button_confirm`) | New bridge | Bind amount, currency, lines and manager authority to one request | Optional | [#295][295] | [Test](../crates/erp-suite-sale/tests/sale_order/purchase_approvals.rs) |
| [purchase_approvals](../addons/purchase_approvals/src/request.rs) | Review purchase requests (`purchase.request.action_approve`) | New bridge | One Purchase Manager decision applies the native reservation | Optional | [#296][296] | [Test](../crates/erp-suite-sale/tests/sale_order/purchase_approvals.rs) |
| [purchase_stock](../addons/purchase_stock/src/receipt.rs) | Create a receipt on PO approval | Stock hook | Run once through the original order approval hook | Linked | [#295][295] | [Test](../crates/erp-suite-sale/tests/sale_order/purchase_approvals.rs) |
| [purchase_payment_status](../addons/purchase_payment_status/src/status.rs) | Reflect bill payments and refunds | Computed status | Derive payment status from the bills | Linked | [#296][296] | [Test](../crates/erp-suite-sale/tests/purchase_payment_status_orders.rs) |
| [purchase_three_way_match](../addons/purchase_three_way_match/src/review.rs) | Compare ordered, received and billed quantities | Match analysis | Expose discrepancies without a separate approval decision | Control | [#296][296] | Source |
| [purchase](../addons/purchase/src/request_rfq.rs) | Prepare or extend vendor quotations | Approved purchase request | Recheck open demand and document rights before quoting. Confirm through the order workflow | Control | [#299][299] | [Test](../crates/erp-suite-sale/tests/final_state_forms/purchase_request.rs) |
| [purchase_hr](../addons/purchase_hr/src/lib.rs) | Record requester department | Employee directory | Preserve the submitting company and original department | None | [#299][299] | [Test](../crates/erp-suite-sale/tests/final_state_forms/purchase_request.rs) |
| [purchase_mail](../addons/purchase_mail/src/lib.rs) | Notify buyers | Chatter | Follow purchase documents | None | [#296][296] | Source |
| [sale](../addons/sale/src/order_ops.rs) | Confirm a quotation (`sale.order.action_confirm`) | Sales confirmation checks | Review matching quotations before commitments and delivery | Optional | [#293][293] | [Test](../crates/erp-suite-sale/tests/sale_order/portal.rs) |
| [sale](../addons/sale/src/discount.rs) | Apply discounts | Discount wizard | Evaluate order and line discounts at confirmation | Linked | [#293][293] | [Test](../crates/erp-suite-sale/tests/sale_order/portal.rs) |
| [sale](../addons/sale/src/send.rs) | Sign and confirm internally | Sales signature wizard | Roll back the signature if confirmation still needs review | Linked | [#296][296] | [Test](../crates/erp-suite-sale/tests/sale_order/portal.rs) |
| [sale](../addons/sale/src/portal.rs) | Accept a quotation online (`sale.order.portal_accept_quotation`) | Customer consent on a sent offer | An eligible customer can finish an unchanged internally approved offer | Linked | [#296][296] | [Test](../crates/erp-suite-sale/tests/sale_order/portal.rs) |
| [sale](../addons/sale/src/order_status.rs) | Close invoicing | Invoicing state and quantity | Keep the billing controls | Control | [#296][296] | Source |
| [sale](../addons/sale/src/invoice_lineage.rs) | Post a sales invoice | Sales line integrity | Retain the Accounting posting checks | Linked | [#296][296] | [Test](../crates/erp-suite-sale/tests/sale_payment_status_orders.rs) |
| [sale_approvals](../addons/sale_approvals/src/automation/mod.rs) | Submit and approve a follow-up revision (`sale.quotation.automation.action_submit`, `action_approve`) | Independent sales manager | Freeze the script, execution account and company for one document decision | Optional | [#337][337] | [Test](../crates/erp-suite-sale/tests/sale_order/automation.rs) |
| [sale_approvals](../addons/sale_approvals/src/automation/run.rs) | Schedule an activity on a sent quotation | Reviewed manual or scheduled action | Recheck the authorization and the execution account before each attempt | Control | [#337][337] | [Test](../crates/erp-suite-sale/tests/sale_order/automation.rs) |
| [sale_approvals](../addons/sale_approvals/src/lib.rs) | Review quotations and discounts (`sale.order.action_confirm`) | New bridge | Recheck seller, document version and workflow at acceptance | Optional | [#293][293] | [Test](../crates/erp-suite-sale/tests/sale_order/portal.rs) |
| [sale_crm](../addons/sale_crm/src/order.rs) | Record a booking | Order confirmation hook | Follow the completed Sales action | Linked | [#296][296] | Source |
| [sale_stock](../addons/sale_stock/src/delivery.rs) | Release a delivery | Order confirmation hook | Run fulfillment only after confirmation | Linked | [#296][296] | [Test](../crates/erp-suite-sale/tests/sale_order/delivery.rs) |
| [sale_expense](../addons/sale_expense/src/lib.rs) | Release expenses to Sales | Approved expense required | Read the original expense decision before billing | Linked | [#296][296] | [Test](../crates/erp-suite-expense/tests/expenses.rs) |
| [sale_timesheet](../addons/sale_timesheet/src/lib.rs) | Release hours | Approved weekly time required | Read the same weekly approval before invoicing | Linked | [#296][296] | [Test](../crates/erp-suite-timesheet/tests/work_to_invoice.rs) |
| [sale_payment_status](../addons/sale_payment_status/src/status.rs) | Reflect invoice payments and credits | Computed status | Follow the posted invoices | Linked | [#296][296] | [Test](../crates/erp-suite-sale/tests/sale_payment_status_orders.rs) |
| [erx](../addons/erx/static/src/work.ts) | Open assigned reviews | Existing approval inbox | Navigate to the original requests under current access | Linked | [#296][296] | [Test](../addons/erx/static/tests/work.test.ts) |
| [erx](../addons/erx/src/work.rs) | Open operational priorities | Source document actions | Recheck company, access and eligibility before opening the original records | Linked | [#296][296] | [Test](../crates/erp-suite-sale/tests/sale_order/erx.rs) |
| [erx](../addons/erx/src/lib.rs) | Schedule an internal quotation follow-up | Assigned salesperson | Recheck the quotation and prevent a second task for the same cycle | None | [#296][296] | [Test](../crates/erp-suite-sale/tests/sale_order/erx.rs) |
| [erx](../addons/erx/src/proactive.rs) | Schedule an internal follow-up automatically | Assigned salesperson with automatic follow-ups | Verify access and the original cycle under the owner's current rights | None | [#296][296] | [Test](../crates/erp-suite-sale/tests/sale_order/erx.rs) |
| [erx](../addons/erx/src/work.rs) | Delegate an aggregate work review | Read-only connection | Check ERX membership, company and source scope before returning counts | None | [#296][296] | [Test](../crates/erp-suite-sale/tests/sale_order/agent.rs) |
| [sale_management](../addons/sale_management/manifest.toml) | Sales launcher | Menu wiring | Use the underlying Sales actions | None | [#296][296] | Source |
| [sales_team](../addons/sales_team/src/team.rs) | Assign sales roles | Team membership | Keep team access and assignment rules | Control | [#296][296] | Source |
| [trade_history_migration](../addons/trade_history_migration/src/lib.rs) | Restore an approved service purchase from an exported draft | Historical evidence | Reject ambiguous identities and prior local reviews. Preserve the original approval date and receipt without executing a new approval. | Control | [#296][296] | [Test](../crates/erp-suite-sale/tests/invoice_salesperson/trade_history.rs) |
| [trade_history_migration](../addons/trade_history_migration/src/acceptance.rs) | Restore historical acceptance | Historical evidence | Preserve recorded outcomes without a fresh confirmation | Control | [#296][296] | Source |
| [trade_history_migration](../addons/trade_history_migration/src/completed_receipt.rs) | Restore completed receipts | Historical stock evidence | Keep original receipt provenance | Control | [#296][296] | Source |
| [crm](../addons/crm/src/intake.rs) | Submit an inquiry | Lead intake | Validate and route the submission | Control | [#296][296] | Source |
| [crm](../addons/crm/src/lifecycle.rs) | Win, lose or reopen an opportunity | Pipeline transitions | Keep stage and loss-reason rules | Control | [#296][296] | Source |
| [crm_grid](../addons/crm_grid/manifest.toml) | Edit quotas | Grid view | Use CRM permissions | None | [#296][296] | Source |

## Inventory, quality and production

| Addon | Business action or scope | Original mechanism | Current route | Status | Issue | Evidence |
|---|---|---|---|---|---|---|
| [valuation](../addons/valuation/src/adjustment.rs) | Submit and approve a cost adjustment (`stock.cost.adjustment.action_approve`) | Independent manager posting | Require the actual Accounting Manager signature before posting | Optional | [#295][295] | [Test](../crates/erp-suite-manufacturing/tests/planning/reviews.rs) |
| [valuation](../addons/valuation/src/adjustment/landed.rs) | Post linked landed costs | One adjustment per cost allocation | Use the same adjustment route and wait for every posting | Linked | [#295][295] | [Test](../crates/erp-suite-manufacturing/tests/planning/landed_reviews.rs) |
| [valuation](../addons/valuation/src/billing/variance.rs) | Review a purchase price difference | Receipt and bill comparison | Send corrections through cost adjustments and retire superseded requests | Linked | [#295][295] | [Test](../crates/erp-suite-manufacturing/tests/planning/reviews.rs) |
| [valuation](../addons/valuation/src/profile/transition.rs) | Change a cost method (`stock.posting.transition.action_approve`) | Manager checks and cost pool cutover | Review each submitted transition with the original qualification rules | Optional | [#296][296] | [Test](../crates/erp-suite-manufacturing/tests/planning/landed_reviews.rs) |
| [valuation](../addons/valuation/src/profile/validation.rs) | Publish a posting profile | Configuration validation | Preserve account and effective date checks | Control | [#296][296] | Source |
| [valuation](../addons/valuation/src/receipt.rs) | Value a stock transfer | Transfer validation hook | Keep inventory evidence with the completed transfer | Linked | [#296][296] | Source |
| [valuation](../addons/valuation/src/adjustment.rs) | Preview an inventory close | Cost completeness checks | Report unresolved adjustments and their effect on close | Control | [#296][296] | Source |
| [valuation](../addons/valuation/src/fiscal.rs) | Close the inventory period | Subledger close checks | Keep the fiscal prerequisites | Control | [#296][296] | Source |
| [stock_landed_costs](../addons/stock_landed_costs/src/lib.rs) | Validate and withdraw landed costs | Linked cost corrections | Route linked adjustments through Valuation and wait for completion | Linked | [#295][295] | [Test](../crates/erp-suite-manufacturing/tests/planning/reviews.rs) |
| [stock](../addons/stock/src/confirm.rs) | Confirm a transfer | Stock reservation and routing | Keep stock availability checks | Control | [#296][296] | Source |
| [stock](../addons/stock/src/done.rs) | Validate a transfer | Quantity and tracking validation | Run stock and installed quality controls | Control | [#296][296] | Source |
| [stock](../addons/stock/src/returns.rs) | Return stock | Original move and quantities | Validate the return against its source | Control | [#296][296] | Source |
| [stock](../addons/stock/src/backorder_choice.rs) | Close the remaining quantity | Operator choice | Retain the backorder decision | Control | [#296][296] | Source |
| [stock](../addons/stock/src/batch.rs) | Confirm a batch | Grouped transfers | Preserve individual transfer rules | Control | [#296][296] | Source |
| [stock](../addons/stock/src/bundle.rs) | Post a bundle | Component inventory checks | Keep bundle stock accounting | Control | [#296][296] | Source |
| [stock](../addons/stock/src/inventory_count.rs) | Apply a count adjustment | Inventory count and stock checks | Validate and post the counted quantity against the source location | Control | [#296][296] | Source |
| [stock](../addons/stock/src/scrap.rs) | Validate scrap | Stock authorization | Check the quantity and scrap location | Control | [#296][296] | Source |
| [stock_account](../addons/stock_account/src/cost_policy.rs) | Choose product costing | Cost policy settings | Valuation owns submitted method changes | Linked | [#296][296] | Source |
| [stock_account](../addons/stock_account/src/bundle.rs) | Value bundles | Cost hook | Use the source bundle event | Linked | [#296][296] | Source |
| [stock_barcode](../addons/stock_barcode/src/transfer.rs) | Validate a scan session | Transfer session | Delegate final validation to Stock | Linked | [#296][296] | Source |
| [stock_barcode](../addons/stock_barcode/src/count.rs) | Apply counts | Count session | Retain inventory count and quantity checks | Control | [#296][296] | Source |
| [stock_delivery](../addons/stock_delivery/src/lib.rs) | Dispatch a shipment | Carrier contract | Use transfer and carrier checks | Control | [#296][296] | Source |
| [stock_dropshipping](../addons/stock_dropshipping/src/picking_type.rs) | Drop ship an order | Direct delivery route | Keep source purchase and sales decisions | Linked | [#296][296] | Source |
| [stock_fleet](../addons/stock_fleet/src/lib.rs) | Dispatch a batch | Vehicle capacity | Keep capacity and dispatch controls | Control | [#296][296] | Source |
| [stock_sms](../addons/stock_sms/src/lib.rs) | Notify on transfer validation | Delivery notification | Follow transfer validation | Linked | [#296][296] | Source |
| [stock_card](../addons/stock_card/src/provider.rs) | View stock movements | Stock card | Display movements | None | [#296][296] | [Test](../crates/erp-suite-stock/tests/stock_card.rs) |
| [stock_card_account](../addons/stock_card_account/src/lib.rs) | View stock value | Stock card extension | Read ledger costs | None | [#296][296] | [Test](../crates/erp-suite-stock/tests/stock_card.rs) |
| [stock_mail](../addons/stock_mail/src/lib.rs) | Follow transfers | Chatter | Notify subscribers | None | [#296][296] | Source |
| [delivery](../addons/delivery/src/lib.rs) | Calculate freight | Carrier rules | Select an eligible shipping rate | None | [#296][296] | Source |
| [quality_control](../addons/quality_control/src/lib.rs) | Pass or fail a quality check | Inspection and measurement | Keep the inspector's recorded result | Control | [#296][296] | Source |
| [quality_control](../addons/quality_control/src/lib.rs) | Release a hold | Quality disposition | Require the quality action before goods move | Control | [#296][296] | Source |
| [quality_control](../addons/quality_control/src/lib.rs) | Validate a transfer with checks | Pending inspection block | Require completion before final transfer validation | Control | [#296][296] | Source |
| [mrp](../addons/mrp/src/engineering.rs) | Publish a revision | Engineering validation | Retain revision and publication checks | Control | [#296][296] | [Test](../crates/erp-suite-manufacturing/tests/production.rs) |
| [mrp](../addons/mrp/src/orders.rs) | Release a production order | Production planning rules | Keep material and operation checks | Control | [#296][296] | [Test](../crates/erp-suite-manufacturing/tests/production.rs) |
| [mrp](../addons/mrp/src/execution.rs) | Post production | Execution event | Keep actual consumption and output controls | Control | [#296][296] | [Test](../crates/erp-suite-manufacturing/tests/production.rs) |
| [mrp](../addons/mrp/src/orders.rs) | Finish or close a production order | Production close checks | Respect outstanding quality, subcontract and valuation obligations | Control | [#296][296] | [Test](../crates/erp-suite-manufacturing/tests/production.rs) |
| [mrp_planning](../addons/mrp_planning/src/planning.rs) | Plan and approve a supply proposal (`mrp.supply.proposal.action_approve`) | Planner acceptance | Link one shared decision to creation of the supply document | Optional | [#296][296] | [Test](../crates/erp-suite-manufacturing/tests/planning.rs) |
| [mrp_valuation](../addons/mrp_valuation/src/charge.rs) | Allocate conversion costs | Production charges | Send adjustments through the inventory cost review | Linked | [#296][296] | [Test](../crates/erp-suite-manufacturing/tests/bridges.rs) |
| [mrp_valuation](../addons/mrp_valuation/src/lib.rs) | Settle and close production | Production settlement | Require posted cost corrections before closing | Linked | [#296][296] | [Test](../crates/erp-suite-manufacturing/tests/bridges.rs) |
| [mrp_quality](../addons/mrp_quality/src/lib.rs) | Release and finish with inspections | Quality hooks | Keep required production checks | Control | [#296][296] | [Test](../crates/erp-suite-manufacturing/tests/bridges.rs) |
| [mrp_subcontracting](../addons/mrp_subcontracting/src/lib.rs) | Post and finish subcontract work | Outside operation checks | Enforce subcontract prerequisites | Control | [#296][296] | [Test](../crates/erp-suite-manufacturing/tests/bridges.rs) |
| [mrp_barcode](../addons/mrp_barcode/src/lib.rs) | Scan production output | Barcode entry | Use manufacturing execution controls | Linked | [#296][296] | Source |
| [mrp_reporting](../addons/mrp_reporting/src/recall.rs) | Trace a product recall | Traceability report | Read production evidence | None | [#296][296] | Source |
| [manufacturing](../addons/manufacturing/manifest.toml) | Install the manufacturing suite | Dependency bundle | Leave each decision with its owning addon | None | [#296][296] | Source |

## People and payroll

| Addon | Business action or scope | Original mechanism | Current route | Status | Issue | Evidence |
|---|---|---|---|---|---|---|
| [hr](../addons/hr/src/employee.rs) | Update reporting relationships | Employee hierarchy | Refresh eligible document reviewers from the reporting line | Linked | [#296][296] | [Test](../crates/erp-suite-hr/tests/hr_actions/leave.rs) |
| [hr](../addons/hr/src/attendance_correction.rs) | Correct attendance | Authorized correction | Preserve the correction record and original precision | Control | [#296][296] | Source |
| [hr](../addons/hr/src/departure_wizard.rs) | Record employee departure | Restricted employee action | Keep departure authorization | Control | [#296][296] | [Test](../crates/erp-suite-hr/tests/hr_actions.rs) |
| [hr_recruitment](../addons/hr_recruitment/src/job.rs) | Publish or close a vacancy | Recruitment permissions | Keep the vacancy lifecycle | Control | [#296][296] | Source |
| [hr_recruitment](../addons/hr_recruitment/src/applicant.rs) | Offer, hire or reject | Applicant pipeline | Record the recruiter's outcome | Control | [#296][296] | Source |
| [hr_recruitment](../addons/hr_recruitment/src/onboarding.rs) | Complete onboarding tasks | Task assignment | Keep task completion with onboarding | Control | [#296][296] | Source |
| [hr_leave](../addons/hr_leave/src/approvals.rs) | Submit leave and restore existing requests | Leave reviewer and optional HR stage | Maintain the shared stages and pending history | Shared | [#296][296] | [Test](../crates/erp-suite-hr/tests/hr_actions/leave.rs) |
| [hr_leave](../addons/hr_leave/src/request.rs) | Approve, decline or cancel leave (`hr.leave.request.action_approve`) | Document and inbox actions | Resolve the same request from either screen. HR reviews when the manager belongs to another company. | Shared | [#296][296] | [Test](../crates/erp-suite-hr/tests/hr_actions/leave.rs) |
| [hr_leave_timesheet](../addons/hr_leave_timesheet/src/lib.rs) | Calculate weekly capacity | Leave and holiday data | Consume leave status from Time Off | Linked | [#296][296] | [Test](../crates/erp-suite-timesheet/tests/work_to_invoice.rs) |
| [calendar_leave](../addons/calendar_leave/src/lib.rs) | Display leave in the agenda | Leave projection | Use the time-off source | Linked | [#296][296] | Source |
| [hr_expense](../addons/hr_expense/src/approvals.rs) | Submit expenses and restore existing requests | Manager review | Keep one claim receipt and refresh the expense reviewer | Shared | [#296][296] | [Test](../crates/erp-suite-expense/tests/expenses.rs) |
| [hr_expense](../addons/hr_expense/src/workflow.rs) | Approve, return or withdraw an expense (`hr.expense.action_approve`) | Claim and inbox actions | Apply the decision to the same expense | Shared | [#296][296] | [Test](../crates/erp-suite-expense/tests/expenses.rs) |
| [hr_expense](../addons/hr_expense/src/accounting.rs) | Post an approved claim | Expense accounting | Prepare the expense move and employee payable from the approved claim | Linked | [#296][296] | [Test](../crates/erp-suite-expense/tests/expenses.rs) |
| [hr_expense](../addons/hr_expense/src/accounting.rs) | Reverse an expense | Accounting reversal | Resolve linked reimbursements before reversing the expense | Control | [#296][296] | [Test](../crates/erp-suite-expense/tests/expenses.rs) |
| [hr_expense](../addons/hr_expense/src/reimbursements.rs) | Submit a reimbursement payment (`hr.expense.settlement.action_post`) | Finance posts a settlement | Check the posted expense and its outstanding balance at submission | Optional | [#296][296] | [Test](../crates/erp-suite-expense/tests/expenses/reimbursement_review.rs) |
| [hr_expense](../addons/hr_expense/src/reimbursements.rs) | Approve or decline a reimbursement (`hr.expense.settlement.action_approve`) | Direct Finance posting | Require an Accounting Manager independent of submitter and beneficiary when enabled | Optional | [#296][296] | [Test](../crates/erp-suite-expense/tests/expenses/reimbursement_review.rs) |
| [hr_expense](../addons/hr_expense/src/reimbursements.rs) | Withdraw a reimbursement | Payment draft | Return the payment to draft and retain decision history | Optional | [#296][296] | [Test](../crates/erp-suite-expense/tests/expenses/reimbursement_review.rs) |
| [hr_expense](../addons/hr_expense/src/accounting.rs) | Pay and reconcile a reimbursement | Settlement posting | Post only against the available payable and match the payment line | Linked | [#296][296] | [Test](../crates/erp-suite-expense/tests/expenses.rs) |
| [hr_expense](../addons/hr_expense/src/accounting.rs) | Reverse a reimbursement | Finance reversal | Unmatch only the reversed payment and reopen its balance | Control | [#296][296] | [Test](../crates/erp-suite-expense/tests/expenses.rs) |
| [hr_expense](../addons/hr_expense/src/workflow.rs) | Issue an employee advance | Finance authorization | Keep the advance and its asset line together | Control | [#296][296] | [Test](../crates/erp-suite-expense/tests/expenses.rs) |
| [hr_expense](../addons/hr_expense/src/accounting.rs) | Receive an advance return | Cash return | Check the advance balance before posting and matching | Control | [#296][296] | [Test](../crates/erp-suite-expense/tests/expenses.rs) |
| [hr_expense](../addons/hr_expense/src/accounting.rs) | Reverse an advance or cash return | Finance reversal | Unwind applications before reversing a used advance | Control | [#296][296] | [Test](../crates/erp-suite-expense/tests/expenses.rs) |
| [hr_timesheet](../addons/hr_timesheet/src/week.rs) | Submit and decide weekly time (`hr.timesheet.week.decide`) | Timesheet reviewer sign-off | Use the employee’s timesheet reviewer or direct manager and preserve labor cost checks | Optional | [#296][296] | [Test](../crates/erp-suite-timesheet/tests/work_to_invoice.rs) |
| [hr_payroll](../addons/hr_payroll/src/workflow.rs) | Compute and approve a payslip run (`hr.payslip.run.action_approve`) | Payroll Manager and computed batch | Review the batch using its payroll revision and manager rights | Optional | [#296][296] | [Test](../crates/erp-suite-hr/tests/payroll_access.rs) |
| [hr_payroll_account](../addons/hr_payroll_account/src/posting.rs) | Post and reverse payroll | Approved batch required | Use the frozen payroll outcome for the journal | Linked | [#296][296] | [Test](../crates/erp-suite-hr/tests/payroll_access.rs) |
| [hr_payroll_history](../addons/hr_payroll_history/src/review.rs) | Record a historical tax basis | Signed external decision | Record its reference and correction chain against immutable history | Control | [#296][296] | [Test](../crates/erp-suite-hr/tests/payroll_indonesia/review_access.rs) |
| [l10n_id_hr_payroll](../addons/l10n_id_hr_payroll/src/history.rs) | Calculate the statutory basis | Prior approved payroll revisions | Consume the payroll decision and verified history | Linked | [#296][296] | [Test](../crates/erp-suite-hr/tests/payroll_indonesia.rs) |
| [l10n_id_hr_payroll](../addons/l10n_id_hr_payroll/src/declarations.rs) | Prepare a tax declaration | Approved batches and frozen inputs | Keep statutory calculation and filing checks | Linked | [#296][296] | [Test](../crates/erp-suite-hr/tests/payroll_indonesia.rs) |
| [l10n_id_hr_payroll_bank](../addons/l10n_id_hr_payroll_bank/src/beneficiary.rs) | Capture payment destinations | Payroll approval hook | Capture the beneficiary in the common batch approval path | Linked | [#296][296] | [Test](../crates/erp-suite-hr/tests/payroll_indonesia.rs) |
| [l10n_id_hr_payroll_bank](../addons/l10n_id_hr_payroll_bank/src/wizard.rs) | Confirm a missing beneficiary | Finance confirmation | Freeze the destination for an already approved batch | Control | [#296][296] | [Test](../crates/erp-suite-hr/tests/payroll_indonesia.rs) |
| [l10n_id_hr_payroll_bank](../addons/l10n_id_hr_payroll_bank/src/file.rs) | Prepare a payment file | Bank format and destination checks | Read the frozen batch and beneficiary | Linked | [#296][296] | [Test](../crates/erp-suite-hr/tests/payroll_indonesia.rs) |

## Retail, service and collaboration

| Addon | Business action or scope | Original mechanism | Current route | Status | Issue | Evidence |
|---|---|---|---|---|---|---|
| [point_of_sale](../addons/point_of_sale/src/reviews.rs) | Accept or decline a late receipt (`pos.order.accept_late_v1`) | Register manager exception | Send the receipt to a retail manager and settle it once | Optional | [#296][296] | [Test](../crates/erp-suite-pos/tests/retail.rs) |
| [point_of_sale](../addons/point_of_sale/src/wizards.rs) | Confirm a late receipt in the register | Supervisor dialog | Use the same receipt decision as My approvals | Linked | [#296][296] | [Test](../crates/erp-suite-pos/tests/retail.rs) |
| [point_of_sale](../addons/point_of_sale/src/wizards.rs) | Confirm a return | Return dialog | Use the original POS refund checks | Linked | [#296][296] | [Test](../crates/erp-suite-pos/tests/retail.rs) |
| [point_of_sale](../addons/point_of_sale/src/wizards.rs) | Record cash in or out | Cash movement dialog | Record a register event under shift permissions | Control | [#296][296] | [Test](../crates/erp-suite-pos/tests/retail.rs) |
| [point_of_sale](../addons/point_of_sale/src/checkout.rs) | Refund a receipt | Original quantities, tenders and access | Keep the refund authorization at checkout | Control | [#296][296] | [Test](../crates/erp-suite-pos/tests/retail.rs) |
| [point_of_sale](../addons/point_of_sale/src/finance.rs) | Close a shift with a cash difference | Supervisor and reason over tolerance | Enforce the variance check during close | Control | [#296][296] | [Test](../crates/erp-suite-pos/tests/retail.rs) |
| [point_of_sale](../addons/point_of_sale/src/finance.rs) | Create or verify an invoice | Receipt accounting | Require the posted entry before settlement | Linked | [#296][296] | [Test](../crates/erp-suite-pos/tests/retail.rs) |
| [pos_restaurant](../addons/pos_restaurant/src/checkout.rs) | Settle a table | Restaurant bill and kitchen checks | Use the POS receipt and tender controls | Linked | [#296][296] | [Test](../crates/erp-suite-pos/tests/restaurant.rs) |
| [pos_restaurant](../addons/pos_restaurant/src/service.rs) | Cancel a check | Table service rules | Keep order and kitchen state restrictions | Control | [#296][296] | [Test](../crates/erp-suite-pos/tests/restaurant.rs) |
| [membership](../addons/membership/src/settlement.rs) | Post network settlement | Settlement accounting | Keep posting tied to member allocations | Linked | [#296][296] | [Test](../crates/erp-suite-pos/tests/membership.rs) |
| [membership](../addons/membership/src/vouchers.rs) | Issue a refund voucher | POS refund hook | Tie the voucher to the original refund | Linked | [#296][296] | [Test](../crates/erp-suite-pos/tests/membership.rs) |
| [membership](../addons/membership/src/ledger.rs) | Restore a reward on refund | Receipt reversal | Use the source POS reversal | Linked | [#296][296] | [Test](../crates/erp-suite-pos/tests/membership.rs) |
| [promotion](../addons/promotion/src/service.rs) | Use a promotion | Campaign and quota checks | Keep pricing authorization at basket evaluation | Control | [#296][296] | Source |
| [helpdesk](../addons/helpdesk/src/inbound/review.rs) | Publish quarantined mail | Manager triage | Require a ticket belonging to the receiving team | Control | [#296][296] | Source |
| [helpdesk](../addons/helpdesk/src/workflow.rs) | Resolve and reopen tickets | Team and service rules | Retain the ticket lifecycle | Control | [#296][296] | Source |
| [helpdesk_account](../addons/helpdesk_account/src/lib.rs) | Prepare a customer credit note | Accounting follow-up | Accounting owns credit note posting and review | Linked | [#296][296] | [Test](../crates/erp-suite-account/tests/posting_review.rs) |
| [helpdesk_sale](../addons/helpdesk_sale/src/lib.rs) | Prepare a quotation | Sales follow-up | Sales owns confirmation | Linked | [#296][296] | [Test](../crates/erp-suite-sale/tests/sale_order/portal.rs) |
| [helpdesk_stock](../addons/helpdesk_stock/src/lib.rs) | Prepare returns and replacements | Stock follow-up | Stock owns transfer validation | Linked | [#296][296] | Source |
| [helpdesk_project](../addons/helpdesk_project/src/lib.rs) | Create a follow-up task | Project link | Project owns task status | Linked | [#296][296] | Source |
| [helpdesk_timesheet](../addons/helpdesk_timesheet/src/lib.rs) | Log support time | Timesheet link | Weekly approval stays with Timesheets | Linked | [#296][296] | [Test](../crates/erp-suite-timesheet/tests/work_to_invoice.rs) |
| [project](../addons/project/src/task.rs) | Change task status | Approved is a task status | Retain project permissions and workflow labels | Control | [#296][296] | Source |
| [documents](../addons/documents/src/requests.rs) | Submit a requested file | Collection and assignment | Track the requested file and its version | Control | [#296][296] | [Test](../crates/erp-suite-documents/tests/documents.rs) |
| [documents_approvals](../addons/documents_approvals/src/lib.rs) | Release a document version (`documents.version.erp_release_document`) | Version-specific operation | Use the shared operation policy and preserve sealed versions | Shared | [#296][296] | [Test](../crates/erp-suite-documents/tests/bridges.rs) |
| [documents_business](../addons/documents_business/src/lib.rs) | Attach business documents | Business record links | Preserve source access | None | [#296][296] | Source |
| [documents_account](../addons/documents_account/manifest.toml) | Link accounting files | Attachment rules | Keep accounting decisions on the source | None | [#296][296] | Source |
| [documents_hr](../addons/documents_hr/src/lib.rs) | Link employee files | Employee access | Preserve employee document restrictions | None | [#296][296] | Source |
| [documents_project](../addons/documents_project/manifest.toml) | Link project files | Attachment rules | Use project access | None | [#296][296] | Source |
| [documents_purchase](../addons/documents_purchase/manifest.toml) | Link purchase files | Attachment rules | Keep reviews on Purchase | None | [#296][296] | Source |
| [documents_sale](../addons/documents_sale/manifest.toml) | Link sales files | Attachment rules | Keep reviews on Sales | None | [#296][296] | Source |
| [documents_expense](../addons/documents_expense/src/lib.rs) | Review receipt extraction | OCR suggestions | Route the resulting claim through Expenses | Linked | [#296][296] | [Test](../crates/erp-suite-documents/tests/bridges.rs) |
| [documents_sign](../addons/documents_sign/src/lib.rs) | Request a signature | Document version link | Use the Sign recipient process | Linked | [#296][296] | [Test](../crates/erp-suite-documents/tests/bridges.rs) |
| [survey](../addons/survey/src/public.rs) | Complete a questionnaire | Respondent link and scoring rules | Save the response and notify extensions without approving another document | None | [#305][305] | [Test](../crates/erp-suite-survey/tests/responses.rs) |
| [sign](../addons/sign/src/recipient.rs) | Sign or decline a document | Recipient consent | Keep signature authentication and completion evidence | Control | [#296][296] | Source |
| [calendar](../addons/calendar/src/meetings.rs) | Respond to invitations | Attendee responses | Keep participant consent | Control | [#296][296] | Source |
| [mass_mailing](../addons/mass_mailing/src/campaign.rs) | Schedule or send a campaign | Audience and sender controls | Preserve consent and delivery restrictions | Control | [#296][296] | Source |
| [mass_mailing_grid](../addons/mass_mailing_grid/manifest.toml) | Read campaign performance | Reporting grid | Show campaign totals | None | [#296][296] | Source |
| [link_tracker](../addons/link_tracker/src/lib.rs) | Create a campaign link | Operator destination checks | Preserve destination controls | Control | [#296][296] | Source |
| [utm](../addons/utm/src/lib.rs) | Maintain attribution | Campaign metadata | Track channels, sources and campaigns | None | [#296][296] | Source |

## Catalog, views and examples

| Addon | Business action or scope | Original mechanism | Current route | Status | Issue | Evidence |
|---|---|---|---|---|---|---|
| [product](../addons/product/src/product.rs) | Maintain products and variants | Product catalog | Keep product integrity rules | None | [#296][296] | Source |
| [product_expiry](../addons/product_expiry/src/lib.rs) | Track expiration | Lot dates and alerts | Display expiry information | None | [#296][296] | Source |
| [product_mail](../addons/product_mail/src/lib.rs) | Follow products | Chatter | Notify subscribers | None | [#296][296] | Source |
| [uom](../addons/uom/src/conversion.rs) | Convert units | Measurement arithmetic | Keep conversion checks | None | [#296][296] | Source |
| [barcodes](../addons/barcodes/src/models.rs) | Parse scans | Barcode models | Decode symbols | None | [#296][296] | Source |
| [barcodes_gs1_nomenclature](../addons/barcodes_gs1_nomenclature/src/lib.rs) | Parse GS1 data | Nomenclature | Apply parsing rules | None | [#296][296] | Source |
| [contacts](../addons/contacts/manifest.toml) | Edit contacts | Directory views | Keep partner record permissions | None | [#296][296] | Source |
| [reporting](../addons/reporting/src/runtime.rs) | Run and unfold reports | Report engine | Read and aggregate data | None | [#296][296] | Source |
| [report_fonts](../addons/report_fonts/manifest.toml) | Render fonts | Font assets | Supply print resources | None | [#296][296] | Source |
| [web_gantt](../addons/web_gantt/src/lib.rs) | Display and schedule intervals | Timeline view | Use source model access | None | [#296][296] | Source |
| [web_grid](../addons/web_grid/src/lib.rs) | Edit grid values | Period grid | Use source model writes | None | [#296][296] | Source |
| [web_map](../addons/web_map/src/lib.rs) | Display a map | Map view | Plot stored locations | None | [#296][296] | Source |
| [theme_office_blue](../addons/theme_office_blue/src/lib.rs) | Apply a theme | Presentation | Apply visual settings | None | [#296][296] | Source |
| [acceptance_notes](../addons/acceptance_notes/src/models.rs) | Maintain shared notes | Acceptance fixture | Store example records | None | [#296][296] | Source |
| [sample_library](../addons/sample_library/manifest.toml) | Track books and loans | Data-only example | Use the sample models | None | [#296][296] | Source |
