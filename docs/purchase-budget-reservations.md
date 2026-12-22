# Purchase Request reservations and Budget Availability Control

A department records its requirement in a Purchase Request. Its authorized approval reserves the estimated cost against the applicable expense or capital budget lines. Buyers can compare several supplier quotations for that requirement. A quotation draft, a quotation sent to a supplier and a blanket agreement consume no additional funds. An existing PO without a Purchase Request continues through the normal commitment workflow.

This default reflects the internal request and availability check in section 3.2 of the Indonesian procurement guide below. Oracle supports reserving on submission or approval. ERPForAll uses approval as the event that binds funds. [Pedoman Pengadaan PT PII, section 3.2](https://www.ptpii.co.id/cfind/source/files/pedoman-pengadaan-barang-dan-jasa-2021.pdf) · [Oracle requisition funds reservation](https://docs.oracle.com/en/cloud/saas/procurement/25c/oaprc/how-funds-are-reserved-for-requisitions.html)

## Example in rupiah

A department has a released budget of Rp120,000. Its approved request is for ten units estimated at Rp10,000 each. A buyer orders four at Rp12,000 each and the supplier bills two. Each row shows the ending balance after that event.

| Event | Reserved on request | Open PO commitment | Actual | Available |
| --- | ---: | ---: | ---: | ---: |
| Draft request | 0 | 0 | 0 | 120,000 |
| Approve request | 100,000 | 0 | 0 | 20,000 |
| Request quotations from three suppliers | 100,000 | 0 | 0 | 20,000 |
| Confirm PO for four units | 60,000 | 48,000 | 0 | 12,000 |
| Post a linked bill for two units charged to that budget | 60,000 | 24,000 | 24,000 | 12,000 |
| Reset that bill to draft | 60,000 | 48,000 | 0 | 12,000 |

Conversion releases the estimate for the converted quantity and records the accepted order value. At confirmation only the Rp8,000 price increase consumes additional availability. Cancelling an unbilled PO reopens the converted quantity on an eligible open request. Closing the request releases its unused estimate. Existing PO commitments and posted journal entries retain their source documents. Posting or reversing a linked bill changes the PO and actual stages according to the linked bill lines. A refund on its own does not create another purchase request.

## Preview budget impact

With Advanced Budgeting enabled, save a draft vendor bill or credit note and choose **Preview budget impact**. Each matching budget line shows the period, company currency, current balances, signed changes, projected balances and expected AVC decision. A linked credit may reopen a purchase commitment in an earlier period. That period appears separately. The profile can exclude commitments from its decision while the availability figures include all three stages.

The projection uses a temporary transaction snapshot for draft synchronization and dimension splits. It never reserves funds, submits a review or grants an override. Posting checks permissions, approvals and balances again. Switch to the document company and use an account with draft editing and budget read access. An access error means the preview is unavailable. An empty preview means no line applies. Upgrade the accounting addon and rebuild its web client to enable the action on existing installations.

## Controls and reconciliation

Released funds less open request reservations, open PO commitments and actuals gives the remaining availability. The control profile's procurement tracking setting applies to the first two stages. Informational mode records the balances. Warning mode flags a threshold breach. Hard-stop mode refuses additional exposure beyond the blocking threshold unless the operator holds the configured budget override. Calculations use the budget's company currency. An edit, retry or cancellation must leave each source portion counted once.

Open Budget Availability Control in Accounting Reporting and expand the budget. **Reserved (PR)** opens the request reservations behind a budget line. **Committed (PO)** opens its remaining PO commitments. **Actual** opens the journal items or analytic items used by the line's dimensions. The date selector chooses budgets and lines whose dates overlap the report window. Each line's actuals cover its own budget period. **Revisions** opens the approved amendment lines targeting that line. The original, released and available amounts open the budget line itself. Record and company permissions apply when opening these details.


## Budgets kept by account

A budget line with a financial account or account group counts a purchase as soon as the request is approved or the order confirmed. The purchase takes the account its vendor bill line will get: the CIP asset or the budget line chosen on the request, then the product's expense account, its category's, the company default and the purchase journal's. The account is recorded on approval or confirmation. Changing the product's accounts later does not move the funds. Another product on the order line does.

A stocked product is billed to goods received, so it counts in no budget kept by an expense account. Control it by cost center. When no account is found, the purchase is not counted and a warning names the document.

Purchases approved or confirmed before this rule stay uncounted. On an active budget, an accounting manager chooses **Count Open Purchases**, reads the effect on every budget line and the warnings, then applies it. Hard-stop budgets refuse a count that exceeds them.

## Budgets by department, project and region

On a budget line, choose a **Cost Center** and use **Additional dimensions** to select accounts from other analytic plans. A parent account includes its descendants. A budget with only a financial account covers the full posted amount. An intersection matches only the portion assigned to every selected dimension on the same analytic item.

For example, a purchase for 100 split between Sales / Build / Java (60%) and Service / Build / Bali (40%) reserves 100 against a Build budget, 60 against a Sales / Build / Java budget and zero against a Service / Java budget. Each ceiling tracks its own exposure, and the budget header adds the amounts on its lines. Use separate budgets for overlapping ceilings when each header should represent one view of the spend. Confirmation moves the assigned amounts from request reservations to order commitments. Linked bills liquidate commitments using the same currency rounding as the original order. Open **Actual** to inspect the matched analytic items, and follow their journal-item links to Finance.

For a capital project, set the receiving allocation on its settlement rules. The settlement credits the dimensions of the original CIP costs. Its **Source Costs** tab shows the journal items and the portion taken from each. Reversing a partial settlement restores its own portions, even if a later settlement has already posted. Settlements posted before source portions were recorded retain their historical last-in-first-out reversal behavior. A new fixed asset carries its rule's coding into depreciation expense and disposal losses.
