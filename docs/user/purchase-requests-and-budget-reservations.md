---
schema: 1
id: user/purchase-requests-and-budget-reservations
title: "Purchase Requests and Budget Reservations"
description: "Capture departmental procurement needs in Purchase Requests, reserve budget funds on approval, convert requests into Purchase Orders and Vendor Bills, and reconcile Reserved, Committed, and Actual balances."
audience: "functional"
kind: "task"
module: "purchase"
version: "next"
lang: "en"
models: []
rpc: []
spec_ids: []
---
<!-- SPDX-License-Identifier: MIT OR Apache-2.0 -->

# Purchase Requests and Budget Reservations

**Purchase Requests** (`purchase` integrated with `account` and `account_reporting`) let departments submit internal buying requirements and reserve estimated funds against released expense or capital budgets upon approval—before buyers request supplier quotes or issue Purchase Orders.

<a id="before-starting"></a>
## Prerequisites and Budget Setup

* **Purchase User (`purchase.group_purchase_user`)**: Creates draft **Purchase Requests**, submits requirements, and converts approved requests into **Requests for Quotation** and **Purchase Orders**.
* **Purchase Manager (`purchase.group_purchase_manager`) / Authorized Approver**: Reviews and approves **Purchase Requests** (triggering fund reservation) or closes unused requests to release remaining funds.
* **Budget Availability Control (AVC)**: Configure released budgets and procurement tracking profiles under **Accounting** (see [Controlling, Budgets, and Fixed Assets](accounting-controlling-budgets-assets.md)). Existing Purchase Orders created without a Purchase Request continue through the normal PO commitment workflow.

<a id="creating-and-approving-requests"></a>
## Creating and Approving Purchase Requests

1. Open **Purchase → Orders → Purchase Requests** and click **+ New**.
2. Fill the request header: **Request** reference, **Budget Date**, optional **Suggested Vendor**, and verify the active **Company**.
3. Add one or more request lines specifying the product or description, requested quantity, estimated unit cost, and applicable expense/capital account or analytic cost center.
4. Submit the request for approval. While in **Draft**, no budget funds are consumed.
5. Once an authorized approver approves the request, ERPForAll automatically checks the matching budget line and creates a **Budget Reservation** for the approved estimated amount:
   * **Informational mode**: Records the reserved balance without blocking.
   * **Warning mode**: Flags threshold breaches while allowing continuation.
   * **Hard-stop mode**: Blocks approval beyond the configured ceiling unless the operator holds budget override authority.

![Purchase Requests lists departmental buying requests with budget dates, suggested vendors, companies, and approval status.](../assets/user-manual/purchasing/purchase-requests.webp)

<a id="converting-to-orders-and-bills"></a>
## Converting Requests to Purchase Orders and Vendor Bills

After approval, buyers can request quotations from multiple suppliers or compare alternatives without consuming extra budget funds—draft RFQs, sent quotations, and blanket agreements do not double-count against the reservation.

When a buyer converts approved request quantities into a confirmed **Purchase Order** and later posts a linked **Vendor Bill**, budget balances transition stage by stage in the budget's company currency:

| Event | Reserved (PR) | Committed (PO) | Actual | Available (from 120,000 budget) |
| --- | ---: | ---: | ---: | ---: |
| Draft request (10 units × 10,000) | 0 | 0 | 0 | 120,000 |
| Approve request | 100,000 | 0 | 0 | 20,000 |
| Request quotes from three suppliers | 100,000 | 0 | 0 | 20,000 |
| Confirm PO for 4 units at 12,000 each | 60,000 | 48,000 | 0 | 12,000 |
| Post linked Vendor Bill for 2 units | 60,000 | 24,000 | 24,000 | 12,000 |
| Reset that Vendor Bill to draft | 60,000 | 48,000 | 0 | 12,000 |

* **Partial Conversion & Price Variance**: Confirming a PO releases only the original estimate for the converted quantity and records the accepted PO commitment. Only a net price increase consumes additional available budget.
* **Cancellations & Closing**: Cancelling an unbilled PO reopens the converted quantity on an eligible open request. Closing a Purchase Request releases any remaining unused reservation immediately while preserving existing PO commitments and posted bills.
* **Bill Posting & Reversals**: Posting or reversing a linked Vendor Bill shifts amounts cleanly between **Committed (PO)** and **Actual** without creating duplicate reservations.

<a id="budget-availability-and-drilldown"></a>
## Reconciling Budget Availability and Source Drilldowns

Remaining budget availability is always calculated as **Released Funds − Reserved (PR) − Committed (PO) − Actual**.

1. Open **Accounting → Reporting → Budget Availability Control** and expand the target budget.
2. Click any balance column on a budget line to drill directly into its live source records (respecting record and company permissions):
   * **Reserved (PR)**: Opens the exact `account.budget.reservation` records linked to approved Purchase Requests.
   * **Committed (PO)**: Opens the remaining `account.budget.commitment` records from confirmed Purchase Orders.
   * **Actual**: Opens the posted journal items or analytic items matching that budget line's dimensions and period.
   * **Revisions**: Opens approved budget amendment lines targeting that budget line.

<a id="troubleshooting"></a>
## Troubleshooting Purchase Requests

* **Approval Blocked by Budget Control**: Check **Accounting → Reporting → Budget Availability Control** for the request's **Budget Date** and cost center. Reduce the estimated amount, request a budget amendment, or involve an authorized budget override holder.
* **Reserved Balance Still Appears After Procurement Finished**: Open the **Purchase Request** and close it to release any unconverted estimated quantity back to available budget.
* **Budget Line Does Not Match Request**: Confirm the request's **Budget Date** falls within the released budget's date window and that the line account/analytic dimensions match the budget configuration.
