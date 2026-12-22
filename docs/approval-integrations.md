<!-- SPDX-License-Identifier: MIT OR Apache-2.0 -->
# Approval integration contract

Every business addon that asks a second person to authorize a transition uses the shared review service. This includes bridges, localizations, scheduled actions and wizards. See the [action inventory](approval-inventory.md) and [administrator guide](user/approvals-workflows-and-inbox.md).

## Choose the boundary

| Requirement | Implementation |
| --- | --- |
| Only a qualified operator can run an action | Enforce the source ACL, company, role and state checks. Record a **Control** row. |
| A person must authorize a particular submitted document | Use [document decisions](../addons/approvals/src/documents.rs) and the source's private callback. |
| An administrator configures conditional steps | Bind the document through [workflow routing](../addons/approvals/src/routing.rs). A policy revision and the exact document version travel together. |
| A technical call must be replayed with identical inputs | Use the [operation policy](../addons/base/src/ir_approval_policy.rs). Keep the original caller, payload and idempotency key. |

An accepted customer signature, validation of a quantity, delivery of an approved document or an imported historical decision has its own evidence. Add a review only for a real authorization decision. A claim and a payment can have different protected actions. Multiple entry points for the same decision share one request.

## Integrate an action

1. Identify the method that performs the business change. Include direct calls, imports, portal links, internal jobs, batches and alternate wizards. Make the underlying transition enforce the same checks. Gate a full reversal at posting and a landed cost at each underlying adjustment.
2. Keep an optional integration in a bridge depending on the business app and the shared service, or use the private [fixed-stage adapter](../addons/approvals/src/native.rs) when the source can run independently. Expose installation in Settings. Keep company activation separate. Starting with reviews off must preserve existing behavior and mandatory checks. Addons whose process already requires the service may declare it as a dependency.
3. For a document callback, contribute one `DocumentActions` entry per model to `erp_addon_approvals::native::DOCUMENT_ACTIONS` in the owning addon. Include submission and decision methods and the company setting key. Leave the key empty for mandatory review. See the [expense and reimbursement declarations](../addons/hr_expense/src/lib.rs). Check for overlap on Settings changes, policy publication and submission. Explain any conflict. Additional control needs explicit acknowledgement and a separate eligible person. Never create a second queue or write request and decision tables from a business module.
4. Read the authorized document, lock it and validate the state, company, actor and role. Include the state change and request in the same savepoint. Bind the source model, ID, company, requester, actual submitter and cycle. Use a short title without confidential details. Resolve company-specific eligibility on the server. Exclude the beneficiary, preparer and prior signers as appropriate. Mandatory separation of duties wins over optional requester authority.
5. For a fixed route call `documents::submit` and check reviewer availability. Use `documents::decide` for form decisions, `documents::open` for history and `documents::cancel` for withdrawal or supersession. Expose `_approval_visible` and implement internal `_approval_apply`. Recheck the stage, state, access and qualifications inside the callback. Apply the authorized effect in the signing transaction. Use `documents::restore` only to reconstruct verified historical signatures. Use `documents::refresh` to update future assignments without rewriting past decisions.
6. For configurable routes register the supported action, condition fields and operators. Derive typed facts from authoritative records, including final currency, date, lines, taxes and totals where relevant. Pass a stable material fingerprint to `routing::check` under the source lock. On `Pending`, leave the financial or physical action undone. On resumption, recompute the facts and permissions. Consume the receipt and perform the source action atomically. An internal caller requiring a posted entry must use `_post_required` or verify actual posting before advancing its parent.
7. For a searchable source, inherit `erp_addon_approvals::documents::DocumentMixin` in its bridge. Use `approval_request_ids.to_review = True` for **To Approve** and `approval_request_ids.state = 'pending'` for **Waiting Approval**. Keep filter names unique in the merged search view. Purchase orders use **To Review** (`to_review`) for assignments because the dashboard uses `to_approve` for the native approval state. Put `groups="base.group_user"` on each filter to match the field. The polymorphic inverse and receipt rules scope both filters. A source that supports automatic cancellation must recompute its facts through `_verify_declined_document` and `routing::verify_denial`. Keep the ordinary source methods as the only entry points for execution.
8. Handle retries from both the document and **My approvals**. Denial, withdrawal, material edits, role changes and recalculation must prevent stale execution. Keep the original decisions. Allow a new submission cycle on corrected input. Deactivation affects new work only. Never delete history to switch company policy.

## Review before merge

- [ ] Update the [inventory](approval-inventory.md) with a row for each action, source, status, tracking issue and test evidence. Mark addons without decisions explicitly.
- [ ] Verify an installation with the optional bridge absent, then install it from the business app. Test disabled, enabled, pending and disabled-again behavior in two companies. Preserve old policy revisions, submitted native documents, receipts and bookmarks.
- [ ] Test the form and activity inbox with a requester, eligible reviewer, unauthorized user and administrator. Include missing reviewers, changed groups, withdrawal, denial, resubmission and late duplicate clicks. Verify exact effects such as receipt, ledger, settlement and residual counts.
- [ ] Test applicable thresholds at both sides and equality. Include foreign currency, missing facts, edits, direct calls and alternate source actions. Prove that a stale approval cannot be spent.
- [ ] Run `python3 -I scripts/check-approval-inventory.py` and the targeted tests. The inventory check verifies source references and common hooks. It also rejects direct SQL writes to shared requests and decisions outside the owning services. Reviewers also inspect differently named transitions and business semantics.

Use the [purchase order example](../crates/erp-suite-sale/tests/sale_order/purchase_approvals.rs) for configurable review, the [accounting scenarios](../crates/erp-suite-account/tests/posting_review.rs) for posting and the [expense suite](../crates/erp-suite-expense/tests/expenses.rs) for linked decisions.

## Upgrade and rollout

Upgrade the core schema and installed business addons together, including the shared service and rebuilt web assets. Retain old menu and action identities. Leave existing technical policies in place while finishing their pending calls. Enable one business integration at a time, review overlapping operations, then publish the intended company workflow. Check the second company and unrelated apps before enabling more routes. Keep fixed legacy submissions on their original path. If a switch needs to be reversed, stop new submissions to that route and finish or withdraw pending work through its existing controls.
