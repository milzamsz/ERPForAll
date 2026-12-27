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

A PO line releases its commitment by the amount billed. Once posted bills cover its whole ordered quantity, the commitment closes with nothing open, even when the supplier billed less than the order. A credit note, a reset bill or a higher ordered quantity opens it again.

## Which budget line a purchase uses

A request or PO line has no account of its own. The budget check uses the account that its vendor bill will use: the expense account of the product, of its category or a parent category, the default expense account of the company, then the default account of the purchase journal. The asset account of a CIP asset and the account of a selected budget line come first. Goods that a published stock posting book records in inventory have no expense account at purchase, so only budget lines without an account or account group can hold them.

A budget line with only a cost center or other dimensions counts expenses in an operating budget, and expenses and assets in a capital budget. Its availability check, preview and actual amount use the same rule. A fixed asset bought for that cost center does not consume the operating budget.

The date of the check is the order date in the time zone of the company, or the budget date of the request. A PO from a request that selected a budget line keeps the request's budget date. When the year ends in between, its commitment follows the reservation to the line it was carried forward to, or stays on the original line if nothing was carried forward. A commitment stays on its line when the budget is closed, but no further order can use that line. When a budget was cancelled or reset to draft, a later change of a billed PO counts on the budgets that are active then.

The selected budget line of a request is checked when the PO is confirmed. A confirmed PO can still be changed after Accounting gave the product another account. Its commitment then leaves a line that no longer counts that account.

## Preview budget impact

With Advanced Budgeting enabled, save a draft vendor bill or credit note and choose **Preview budget impact**. Each matching budget line shows the period, company currency, current balances, signed changes, projected balances and expected AVC decision. A linked credit may reopen a purchase commitment in an earlier period. That period appears separately. The profile can exclude commitments from its decision while the availability figures include all three stages.

The projection uses a temporary transaction snapshot for draft synchronization and dimension splits. It never reserves funds, submits a review or grants an override. Posting checks permissions, approvals and balances again. Switch to the document company and use an account with draft editing and budget read access. An access error means the preview is unavailable. An empty preview means no line applies. Upgrade the accounting addon and rebuild its web client to enable the action on existing installations.

## Controls and reconciliation

Released funds less open request reservations, open PO commitments and actuals gives the remaining availability. The control profile's procurement tracking setting applies to the first two stages. Informational mode records the balances. Warning mode flags a threshold breach. Hard-stop mode refuses additional exposure beyond the blocking threshold unless the operator holds the configured budget override. Calculations use the budget's company currency. An edit, retry or cancellation must leave each source portion counted once.

Approving a budget first counts the confirmed POs, approved requests and bills that already exist in its period. This works for an accountant without purchase rights. Approval succeeds even when they exceed the limit: the line then shows **Exceeded** and a negative available amount, and a hard stop refuses the next purchase. **Refresh Availability** repeats the count. The upgrade to this version runs it once for every active budget.

An open PO that is moved in from another system counts in the active budget of its order date as soon as it is restored. Because the order exists already, a hard stop does not refuse it: the budget line shows **Exceeded** and the next purchase is refused. Orders that were restored before this version are counted by **Refresh Availability**.

Open Budget Availability Control in Accounting Reporting and expand the budget. **Reserved (PR)** opens the request reservations behind a budget line. **Committed (PO)** opens its remaining PO commitments. **Actual** opens the journal items or analytic items used by the line's dimensions. The date selector chooses budgets and lines whose dates overlap the report window. Each line's actuals cover its own budget period. **Revisions** opens the approved amendment lines targeting that line. The original, released and available amounts open the budget line itself. Record and company permissions apply when opening these details.


## Budgets by department, project and region

On a budget line, choose a **Cost Center** and use **Additional dimensions** to select accounts from other analytic plans. A parent account includes its descendants. A budget with only a financial account covers the full posted amount. An intersection matches only the portion assigned to every selected dimension on the same analytic item.

For example, a purchase for 100 split between Sales / Build / Java (60%) and Service / Build / Bali (40%) reserves 100 against a Build budget, 60 against a Sales / Build / Java budget and zero against a Service / Java budget. Each ceiling tracks its own exposure, and the budget header adds the amounts on its lines. Use separate budgets for overlapping ceilings when each header should represent one view of the spend. Confirmation moves the assigned amounts from request reservations to order commitments. Linked bills liquidate commitments using the same currency rounding as the original order. Open **Actual** to inspect the matched analytic items, and follow their journal-item links to Finance.

For a capital project, set the receiving allocation on its settlement rules. The settlement credits the dimensions of the original CIP costs. Its **Source Costs** tab shows the journal items and the portion taken from each. Reversing a partial settlement restores its own portions, even if a later settlement has already posted. Settlements posted before source portions were recorded retain their historical last-in-first-out reversal behavior. A new fixed asset carries its rule's coding into depreciation expense and disposal losses.
