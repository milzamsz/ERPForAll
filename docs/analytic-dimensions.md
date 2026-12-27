# Multidimensional analytic accounting

Use analytic plans to describe independent dimensions of a transaction, such as cost center, project and region. Each analytic account belongs to one plan and represents one value of that dimension. A source amount can be assigned to several values together and split between combinations. By default, these allocations create analytic items. A company can also post vendor bill allocations directly to its expense ledger.

## Configure dimensions

In Accounting configuration, open **Analytic Dimensions**. Create a plan for each dimension your company tracks. Choose whether the plan is optional, mandatory or unavailable. A shared plan can be used across companies. Define the analytic accounts for the plan and their applicable companies. Use **Blocked Analytic Combinations** for company-specific pairs that must never be used together. Existing analytic accounts and their hierarchies continue to work.

## Allocate a transaction

Open **Dimensions** on the source line or claim. Add one allocation for each distinct combination. Choose up to one value in each dimension and enter its percentage. Shares must total exactly 100%, with up to six decimal places per share. Clear the allocations to use the source’s configured default. A document with an existing single cost center retains that assignment.

| Share | Cost center | Project | Region | Amount for a 100.01 expense |
| ---: | --- | --- | --- | ---: |
| 60% | Operations | Implementation | West | 60.01 |
| 40% | Operations | Support | East | 40.00 |

Both source portions belong to Operations. Reviewing all Operations costs returns 100.01. Filtering Operations to the Implementation project returns 60.01. Accounting rounds the individual portions to the currency’s increment and distributes the rounding remainder, so the posted portions add up to the source amount.

Purchase requests carry their coding to purchase orders and vendor bills. Sales lines carry it to invoices. A project can supply the coding for time entries and their billable sales lines. An expense can carry the coding through posting and rebilling. Expense and labour reports keep their source references. Reversing a posted journal reuses its original combinations, even if the configuration has since changed.

## Post vendor bill dimensions

**Post Vendor Bill Dimensions** in Company Accounting settings enables ledger posting for that company. The setting starts disabled. On an expense item in a draft vendor bill, select one assignment inline or open **Split Dimensions**. A bill created from a purchase order initially uses the purchase line’s assignment.

Choose percentages to follow changes to the bill subtotal, or enter exact amounts in the bill currency. Changing the subtotal leaves those amounts in place and shows the remainder. The editor shows how much each combination receives and how much of the item each plan covers. Save a partial allocation as a draft and complete it before posting. Use **Preview Journal** to review expense, taxes, payable, currency amounts and debit and credit totals.

For example, a Rp1,000,000 expense assigned 60% to Operations / Alpha and 40% to Sales / Beta creates two expense debits of Rp600,000 and Rp400,000. The bill retains one commercial item. In **Accounting → Journal Items**, group by a dimension or a posted combination, open the underlying entries, or export the selected records. Earlier entries with no recorded ledger dimension appear under **No ledger dimensions**. So do the entries of a [deferral schedule](feature-settings.md#deferrals): they carry the cost center of the bill as an analytic value.

For API clients, set `bill_dimension_allocation` on the draft expense item. For an amount split, use `{"mode":"amount","rows":[{"accounts":[11,22],"value":"600000"},{"accounts":[14,25],"value":"400000"}]}`. Each row identifies one combination. In percentage mode use `"mode":"percent"` and decimal strings such as `"60"` and `"40"`. Omitting this field uses the existing analytic distribution or single account. For a rollout, run the integration tests and compare [posting and report benchmarks](benchmarks/ledger-dimensions.md) before enabling the setting broadly.

## Match a bill on the bank statement

In **Bank Reconciliation**, open the statement line and choose **Find invoice or bill**. Search by document number, reference or partner. Selecting a candidate previews the outstanding document balance or unapplied statement amount when both are in the same currency. **Use selected document** stages the match. **Reconcile** applies it to the statement line. To match more documents with the same line, add them under **More Invoices/Bills**.

## Read the report

Open **Accounting → Reporting → Dimension analysis**. Choose a row dimension, an optional column dimension and a date range. Add value filters to analyse an intersection across additional dimensions. **Run analysis** shows net analytic amounts in the selected company’s currency. **Unassigned** includes items without a value for that axis. Click a figure to open the corresponding analytic items with the same period, company and dimension filters. The report reads the current items visible to the signed-in user. If a journal entry returns to draft, its previous analytic amounts and dimension assignments are retained for audit. Open **Analytic Items** and select **Superseded Journal Postings** to inspect those versions and their source journal items. Reposting creates current items for the new amounts.

**Cost Center Performance** rolls up parent cost centers within each plan and counts an underlying amount once in its grand total. **Primary Assignment Report** shows the primary analytic account for each item.

Budget controls can cover a whole cost center or a narrower combination of values. For example, a department-wide control includes all 100.01 and a project control can independently monitor 60.01 of the same transaction. Adding two overlapping budget envelopes measures their combined authorizations. Use the dimension analysis report for the distinct underlying actual amount.

For API integrations, `analytic_distribution` is an object keyed by comma-separated positive analytic account IDs with percentage values. Send keys in numeric ID order. For example, `{"11,22,33":60,"11,24,35":40}` describes two portions. A single ID key and the existing `analytic_account_id` field remain supported. Posting validates the selected dimensions and company before writing any analytic items.
