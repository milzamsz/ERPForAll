# Expenses

## Set up Finance and employee access

In **Expenses → Configuration → Expense categories**, an Accounting manager chooses the company, posting journal, expense account, recoverable input tax account, employee payable account and company payment clearing account for each category. Enable **Receipt required** for categories that need supporting evidence. The employee payable account must support reconciliation. Demo installations include an Office supplies category.

To include recoverable tax in the Tax Report, select **Purchase tax for reporting**. Its invoice distribution must have one tax line for the category’s recoverable input tax account. Posting uses the amount on the receipt and links each cost share to the selected tax. Existing categories without this setting keep posting to the account alone. Changing the category leaves entries already posted unchanged.

Link each claimant's employee record to a user, link that user to its contact and set the employee's line manager. The claimant submits expenses, the direct manager reviews them and an Accounting user posts them. When the receipt currency differs from the company currency, posting needs an exchange rate that is valid on the receipt date. An Accounting manager enters it under **Accounting → More → Configuration → Exchange Rates**.

## Record and review a receipt

Open **Expenses → My expenses**, create a claim and enter the merchant, receipt date, category, currency and receipt total. The total includes recoverable tax. Select who paid, attach the receipt or choose **Take photo** on a mobile device. Save the draft. With Receipt Recognition installed, review the OCR suggestions and apply the fields after checking them against the original. This uses the local Documents worker and its configured model. Manual entry is available when recognition is unavailable.

**Possible duplicate** appears on a claim when another claim that you may read has the same date, merchant, currency and total. Compare the receipts before you approve or post it. A draft that was never submitted can be deleted. This also applies to draft advances and payments.

Assign a project for customer work. Employees without a Project role can choose the projects of customers that are visible to the company or that they follow. For management reporting, enter a percentage for each allocation and select one account per applicable dimension, such as cost center, project and region. The percentages across allocation rows must total 100. Select **Bill customer** before submission if Sales should recover the cost. Such a claim needs a project before it can be submitted.

Choose **Submit expense**. The line manager receives the claim in **Activity clock → My approvals → To review**. **Expenses → Team approvals** opens the same inbox filtered to expenses. Open the request to view its review stage, open the expense, approve it, or decline it with a reason. The claimant can inspect the decision under **Approval history** on the expense. A returned claim can be corrected and resubmitted for a new decision. Finance uses **Preview journal** to inspect the account, debit, credit and currency conversion before choosing **Post to Accounting**.

## Reimbursements and advances

For employee-paid expenses, posting debits the expense account and any recoverable tax, then credits the employee payable. **Finance → Reimbursements due** shows open claims. In **Payments and cash returns**, choose the expense, payment journal, bank or cash account, date and amount. **Post and reconcile** updates the claim's open amount. Multiple payments can settle a claim. Company-paid expenses credit the configured clearing account directly.

To require a second person before money leaves the company, open **Expenses → Settings → Payments**
and enable **Review employee reimbursements** for the company. The line manager still approves the
claim. Finance prepares the payment. An independent Accounting Manager then reviews the reimbursement
from the source or **My approvals**. Until that decision there is no payment posting or reconciliation.
Approval rechecks the outstanding balance. Withdraw or return a payment to correct it. Turning the
setting off leaves outstanding reviews in place. Cash returned against an employee advance follows
its existing process.

To issue an advance, open **Travel advances**, select the employee, a reconcilable employee advance asset, a bank or cash journal and the disbursement account. **Issue advance** records the transfer. The claimant selects the advance on an employee-paid expense. Posting uses the open advance first, and any excess becomes an employee payable. When earlier claims have used the whole advance, the full claim becomes payable.

For an advance of 1,000,000 and a receipt of 800,000, the advance shows 200,000 outstanding. Create a cash return against the advance for 200,000 and choose **Post and reconcile**. The remaining balance becomes zero. Advance age counts calendar days while a balance remains outstanding.

Finance can reverse posted payments and cash returns from their source. Reverse repayments before reversing the associated claim, and reverse applied claims and cash returns before reversing their advance. Each reversal keeps its original journal link and updates open items.

## Analyze costs and bill customers

**Reporting → Expense review and posted spend** compares manager and Finance backlogs at gross receipt values with posted net expense and its billable portion. Open a period, compare it to a prior period and unfold a line to inspect the source. The backlog uses the current approval state and the expense date. Posted amounts use the accounting date and the selected company's currency.

**Reporting → Expense analysis** opens the journal-backed pivot. Group posted costs by employee, department at posting, category, project or cost center. Open its underlying journal items to check an amount. Reversals offset the original cost. **Budget versus actual** opens Accounting budget lines, where authorized controllers review plan, actual and availability for the same cost centers.

With Sales installed, Finance opens a posted billable expense and chooses **Release to Sales**. Sales selects a service and a confirmed order for the project's customer. **Add to order** creates a single charge at posted net cost converted to the order currency. If the sales tax of the service is included in its price, the unit price is raised so that the amount before tax equals this cost. **Prepare or open invoice** uses ordinary Sales invoicing, so approved time and other eligible order items can appear on the same document. Repeating the action opens the existing invoice. **Withdraw charge** takes the cost off the order again, so that Finance can release it for another order or service, or reverse the claim. Cancel or delete a draft invoice first. For a posted invoice, post a credit note for the full charge first. The charge of a cancelled order can be withdrawn too.

For cost centers, projects and other dimensions on the same receipt, see [Multidimensional analytic accounting](analytic-dimensions.md).

## Read historical expense reports

Open **Expenses → Original reports** to inspect a claim from a previous system. The report keeps the claimant, payer, original status, transaction currencies, receipt dates, source approval time and supporting files. A claimant can read their own reports. Administrators can grant **Expense History Team Reviewer** to a reviewer of direct reports or **Expense History Auditor** to an authorized company reviewer. Existing accounting permissions control access to the underlying financial documents.

A migration operator with **Expense History Importer** calls `hr.expense.history.restore_original` with a serialized JSON document in the `original` argument. Group all items sharing a single source expense journal into one report. Supply `source_system`, `source_key`, `name`, `company_id`, `employee_id`, `company_currency_id`, the original `date`, `paid_by` (`employee` or `company`), `state`, `amount_company` as a decimal string and `items`. Each item supplies its own `key`, `name`, `date`, `currency_id`, `amount` and `amount_company`. Supply original `approved_at` and `approved_by_id` only when evidenced. Use `metadata` to preserve additional original events or values.

For booked reports, supply the existing posted `move_id` and each item's `cost_line_ids`. For a reimbursement, each entry in `settlements` identifies the existing partial reconciliation, the payable journal item, its counterpart, the reconciliation date and the amount. Fully paid claims require the full matching amount. A company-paid expense can also be evidenced by a direct cash or credit-card posting. For a reversal, provide the posted `reversal_id` that offsets the original accounts, partners and currencies. The operator needs ordinary read access to the original accounting records.

The `receipts` array supplies the original `key`, filename in `name`, `mimetype`, `size` in bytes and lowercase `sha256`, plus `item_key` for an item-specific receipt. Upload the original base64 bytes through `hr.expense.history.receipt.restore_content`. The file becomes verified when the size and digest match. Replaying an identical document returns the existing report. Changing its evidence under the same identity raises a validation error. Restoration and receipt verification leave the live approval, reimbursement and posting workflows idle.

For large receipts, stage the original file using **POST /erp/attachments/upload** in the importing user's session. Call `hr.expense.history.receipt.restore_upload` on the original receipt with the returned `upload_id`. The receipt verifies the staged size and SHA-256, binds one attachment to its parent, and enables **Download original receipt**. A rollback releases the staged file for another attempt. Replay the same successful upload as the same importer to recover the saved attachment ID. When resuming with a new session or upload, read the receipt's verified attachment first. Downloads use the requesting reader's rights on the expense receipt.
