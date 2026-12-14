---
schema: 1
id: user/accounting-budget-depreciation-full-cycle-example
title: "Budget Control (AVC), Controlling & Fixed Asset Depreciation Full-Cycle Example"
description: "Walk through real-time Budget Availability Control (80% warning, 100% hard-stop block, and Budget Amendment), Fixed Asset single and batch Depreciation Runs, CIP Settlement, and SKF Cost Allocations end to end."
audience: "functional"
kind: "tutorial"
module: "account"
version: "next"
lang: "en"
models: []
rpc: []
spec_ids: []
---
<!-- SPDX-License-Identifier: MIT OR Apache-2.0 -->

# Budget Control (AVC), Controlling & Fixed Asset Depreciation Full-Cycle Example

This worked tutorial walks through three enterprise finance cycles inside ERPForAll **Accounting**:
1. **Budget Control (AVC)**: From activating a `$1,000.00` budget under a Strict Hard-Stop profile (`80% Warn / 100% Block`), crossing `85%` (`Warning`), hitting a live `>100%` **Hard-Stop Block**, approving a `+$500.00` **Budget Amendment**, and successfully posting the blocked bill.
2. **Fixed Asset Depreciation & CIP**: Posting Period 1 straight-line depreciation on a `$1,200.00` laptop (`$100/mo`), running a batch **Depreciation Run** (`12` entries, `$5,865.29`), and reviewing a `$42,500.00` **CIP Settlement**.
3. **Controlling & SKF Allocation**: Distributing `$5,250.00` of shared IT overhead across operating cost centers and auditing results in **Cost Center Performance**.

<a id="part-a-budget-avc"></a>
## Part A: Real-Time Budget Control (AVC) Full Cycle

<a id="avc-step-1-setup"></a>
### Step A1: Activate a Budget with Strict Hard-Stop AVC (`$1,000.00`)
1. Verify **Budgeting & AVC** and **Controlling** are enabled in **Accounting → More → Configuration → Settings**.
2. Open **Accounting → More → Accounting → Budgets** and click **New**:
   * **Name**: `FY AVC Cycle Budget`
   * **Budget Control Profile**: `Strict Hard Stop (80% Warn / 100% Block)`
   * **Budget Line**: Account `611000 Office Rent`, Cost Center `UM-QA-CC`, **Planned Amount**: **`$1,000.00`**
3. Click **Confirm**, then **Approve & Activate AVC**. The budget now shows **Released = `$1,000.00`**, **Actual = `$0.00`**, **Available = `$1,000.00`**.

<a id="avc-step-2-warning"></a>
### Step A2: Spend 85% and Trigger the Warning Band (`BILL/2026/11/0023`)
1. Open **Accounting → Vendors → Bills → New** for `Baja Sentosa Abadi`, set **Bill Date**, add a line on Account `611000 Office Rent` tagged to Cost Center `UM-QA-CC` for **`$850.00`**, click **Save**, and **Confirm** (`BILL/2026/11/0023`).
2. Reopen the Budget form:
   * **Actual** updates immediately to **`$850.00`**, **Available** drops to **`$150.00`**, and **AVC Status** switches to **`Warning`** (having crossed the 80% warning threshold).

![Active AVC Budget after posting $850.00 bill BILL/2026/11/0023 showing $150.00 Available and AVC Status: Warning.](../assets/user-manual/accounting/budget-85-warning.webp)

<a id="avc-step-3-hard-stop"></a>
### Step A3: Exceed 100% and Observe the Live AVC Hard-Stop Block
1. Draft a second Vendor Bill for **`$300.00`** on the same Account `611000 Office Rent` and Cost Center `UM-QA-CC` (cumulative spend would be `$850 + $300 = $1,150.00`, exceeding the `$1,000.00` hard limit by `$150.00`).
2. Click **Confirm**.
3. ERPForAll **blocks the posting immediately** with an AVC error dialog stating exact figures:
   * `Released 1000.00, Committed 0, Actual 850.00, Requested 300.00, Hard Limit 1000.00 (shortfall 150.00)`.
   * The bill stays safely in **Draft**—zero unauthorized expense hits the ledger.

![AVC Hard-Stop error modal blocking the $300.00 vendor bill due to a $150.00 budget shortfall.](../assets/user-manual/accounting/budget-avc-hard-stop.webp)

<a id="avc-step-4-amendment-and-post"></a>
### Step A4: Approve a Budget Amendment (`+$500.00`) and Post the Bill (`BILL/2026/11/0024`)
1. Open **Accounting → More → Accounting → Budget Amendments** and click **New**:
   * Select the target Budget, **Process Type**: `Supplement (Increase Budget)`, select the `611000 Office Rent` / `UM-QA-CC` line, and enter **Net Change**: **`+$500.00`**.
   * Click **Confirm** and **Approve & Apply** (`Approved & Applied`).
2. Return to the `$300.00` Draft Vendor Bill and click **Confirm** again. It now posts cleanly as **`BILL/2026/11/0024`**!
3. Audit the updated budget and report:
   * **Budget form**: Original `$1,000.00` + Revisions `$500.00` = **Released `$1,500.00`**, **Actual `$1,150.00`**, **Available `$350.00`**, **AVC Status = `Within Budget`**.
   * **Reporting → Budget Availability Control**: Shows exact utilization **`76.67%`** (`$1,150 / $1,500`) alongside company-wide budget totals.

![Approved & Applied Budget Amendment adding +$500.00 to the Office Rent budget line.](../assets/user-manual/accounting/budget-amendment-approved.webp)

![Updated AVC Budget after the +$500.00 supplement and $300.00 bill showing $1,500.00 Released, $1,150.00 Actual, $350.00 Available, and Within Budget.](../assets/user-manual/accounting/budget-after-amendment.webp)

![Budget Availability Control (AVC) report rolling up Original, Revisions, Released, Committed, Actual, Available, and Utilization % across every active budget.](../assets/user-manual/accounting/budget-avc-report.webp)

<a id="part-b-depreciation-and-cip"></a>
## Part B: Fixed Asset Depreciation, Batch Runs & CIP Settlement Full Cycle

<a id="depr-step-1-single-asset"></a>
### Step B1: Register an Asset and Post Period 1 Depreciation (`GEN/2026/11/0005`)
1. Open **Accounting → More → Accounting → Assets & CIP → New**:
   * Enter **Name**: `Laptop Asset`, **Acquisition Value**: **`$1,200.00`**, **Method**: `Straight Line`, **Duration**: `12` months (`$100.00/mo`), and assign **Fixed Asset Account** (`151000`), **Accumulated Depreciation** (`151900`), **Depreciation Expense** (`681000`), and Cost Center `UM-QA-CC`.
2. Click **Compute Depreciation** (generating 12 monthly schedule rows of `$100.00`) and confirm to **Running**.
3. Click **Post Next Depreciation** to post Period 1:
   * Period 1 switches to **`Posted`** and links to Journal Entry **`GEN/2026/11/0005`** (Dr `681000 Depreciation of Equipment` `$100.00` [Cost Center `UM-QA-CC`] / Cr `151900 Accumulated Depreciation` `$100.00`).
   * Asset summary updates automatically to **Cumulative Depreciation = `$100.00`** and **Net Book Value = `$1,100.00`**.

![Fixed Asset form after posting Period 1 depreciation showing Net Book Value $1,100.00, Cumulative Depreciation $100.00, and linked journal entry GEN/2026/11/0005.](../assets/user-manual/accounting/asset-posted-depreciation.webp)

<a id="depr-step-2-batch-run"></a>
### Step B2: Execute a Month-End Batch Depreciation Run
Instead of opening every company asset one by one at month-end:

1. Open **Accounting → More → Accounting → Depreciation Runs** and click **New**.
2. Enter the run name (for example, `Nov 2026 Depreciation Run`) and **Cutoff Date** (`11/26/2026`).
3. Execute and post the run. ERPForAll collects every due depreciation line across all running assets in one batch—posting **`12` entries totaling `$5,865.29`** and moving the run status to **`Posted`**.

![Posted Batch Depreciation Run summarizing 12 due depreciation entries totaling $5,865.29 posted up to the cutoff date.](../assets/user-manual/accounting/depreciation-run-posted.webp)

<a id="depr-step-3-cip-settlement"></a>
### Step B3: Capitalize Construction in Progress via CIP Settlement
When an ongoing capital build (CIP asset) reaches commissioning:

1. Open **Accounting → More → Accounting → CIP Settlements** (inspecting `Conveyor section commissioned` as a live benchmark).
2. Select the source **CIP Asset** (`Automated Packaging Line Expansion (CIP)`), **Settlement Date**, and **Mode** (*Partial Settlement* or *Full Settlement*).
3. Specify the receiver Fixed Asset (`Conveyor section into service`, Account `151000 Office Equipment`, Cost Center `Manufacturing Plant A`) and settlement amount (**`$42,500.00`**).
4. Post the settlement: ERPForAll generates Journal Entry **`GEN/2026/11/0002`** transferring `$42,500.00` from CIP into the depreciable Fixed Asset and marks the settlement **`Settled`**.

![CIP Settlement record in Settled status capitalizing $42,500.00 via journal entry GEN/2026/11/0002 into a commissioned Fixed Asset.](../assets/user-manual/accounting/cip-settlement-settled.webp)

<a id="part-c-audit-table"></a>
## Part C: Complete Financial, Budget & Controlling Impact Summary

| Cycle & Event | Document Ref | Ledger / Budget / Asset Impact |
| --- | --- | --- |
| **Budget Activated** | `AVC Cycle Budget` | Released `$1,000.00` (`Strict Hard Stop 80%/100%`) |
| **85% Spend** | `BILL/2026/11/0023` | Dr `611000` `$850` / Cr AP `$850` → Budget `$150` Available (`Warning`) |
| **>100% Attempt** | Draft Bill (`$300`) | **Blocked** by AVC Hard Stop (`shortfall $150.00`, zero GL posting) |
| **Budget Supplement** | Amendment `+$500` | Released `$1,000 → $1,500` (`Approved & Applied`) |
| **2nd Bill Posted** | `BILL/2026/11/0024` | Dr `611000` `$300` / Cr AP `$300` → Budget `$1,150` Actual / `$350` Available (`76.67%`) |
| **Period 1 Depreciation** | `GEN/2026/11/0005` | Dr `681000` `$100` / Cr `151900` `$100` → Laptop Book Value `$1,200 → $1,100` |
| **Batch Depreciation Run** | `Nov 2026 Run` | `12` due entries posted (`$5,865.29` total depreciation) |
| **CIP Settlement** | `GEN/2026/11/0002` | Dr `151000 Fixed Asset` `$42,500` / Cr `CIP Account` `$42,500` (`Settled`) |
| **SKF Cost Allocation** | `IT Overhead Nov 2026` | `$5,250.00` allocated from `IT Shared Services` → `Manufacturing Plant A` (`$3,150`) & `Commercial Sales` (`$2,100`) |

Confirm the combined Controlling + Budget outcome in **Accounting → More → Reporting → Cost Center Performance** (where `UM-QA-CC` reflects `$1,150.00` Office Rent + `$100.00` Depreciation = **`$1,250.00` Total Actual**) and in **Trial Balance** (`611000 Office Rent: $1,150.00`, `681000 Depreciation of Equipment: $12,678.63`).
