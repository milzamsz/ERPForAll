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
2. Check **Company** and **Budget Date**. **Requested By** identifies the creator. With the Purchase and HR integration, **Department** defaults from the creator’s employee record in that company. You can change the department in draft. A later employee transfer leaves earlier requests unchanged.
3. Choose **Procurement Type** for an asset, goods for resale or raw materials, or a service. Add the product, quantity and estimated unit cost to each item.
   * **Vendor** defaults to the supplier on the latest confirmed purchase of that product in the same company. You can change it or leave it empty.
   * With budget controls enabled, select a **Budget Line** to require a reservation against it. Check the budget period, cost center or analytic distribution and, for construction in progress, the CIP asset. Approval fails if the selected line receives no reservation, and the message names the account or the setting that does not fit. Other applicable budget controls still apply.
4. Submit the request for approval. While in **Draft**, no budget funds are consumed.
5. Once an authorized approver approves the request, ERPForAll automatically checks the matching budget line and creates a **Budget Reservation** for the approved estimated amount:
   * **Informational mode**: Records the reserved balance without blocking.
   * **Warning mode**: Flags threshold breaches while allowing continuation.
   * **Hard-stop mode**: Blocks approval beyond the configured ceiling unless the operator holds budget override authority.

![Purchase Requests lists departmental buying requests with budget dates, companies, and approval status.](../assets/user-manual/purchasing/purchase-requests.webp)

<a id="converting-to-orders-and-bills"></a>
## Converting Requests to Purchase Orders and Vendor Bills

1. On an approved request, click **Create RFQ**. Clear **Quote** on items to skip. Choose **Vendor** in the header to use one supplier for all selected items. Leave it empty to use the individual line vendors. Reduce **Qty to Quote** for a partial quote. Reopen **Create RFQ** to quote other items or quantities with another supplier.
2. Click **Create or Update RFQs**. For each vendor, ERPForAll adds the items to the newest draft or sent RFQ in the same company and currency, or creates a new RFQ. Include quantities already on that vendor’s RFQ when checking the remaining demand.
3. Open **RFQs / Purchase Orders** on the request to review the documents. Each item shows the linked RFQs and POs, **RFQ Qty**, **PO Qty**, and **Remaining Qty**. Competing quotes can cover the same demand. Only confirmed orders reduce remaining demand and convert the reservation to a commitment.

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
* **Budget Account**: Requests and orders use the account that the vendor bill will use: from the product, its category, the company's default expense account, then the purchase journal. Set the expense account on the product or category so that budget lines with an account or account group count the purchase.
* **Orders After Year End**: An order from a request that selected a budget line keeps the request's **Budget Date**. Its commitment goes to the line the reservation was carried forward to, or stays on the original line.
* **Billed Below the Order Price**: When posted bills cover the whole ordered quantity, the commitment closes and the unused difference is available again.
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
* **"The selected budget line did not reserve funds"**: Follow the reason in the message. Usually the product's expense account is not the account of the budget line or not in its account group.
* **"The order cannot use the budget line of its purchase request"**: The cost center or product account changed after the approval, or the budget was closed before the order was confirmed. Correct the item or ask Accounting to check the budget. Otherwise close the request and approve a new one on an active budget line.
* **Reserved Balance Still Appears After Procurement Finished**: Open the **Purchase Request** and close it to release any unconverted estimated quantity back to available budget.
* **Budget Line Does Not Match Request**: Confirm the request's **Budget Date** falls within the released budget's date window and that the line account/analytic dimensions match the budget configuration.
