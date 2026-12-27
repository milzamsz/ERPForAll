# Leave

[ERPForAll](https://erfora.org/) · [Workforce guide](../../docs/workforce.md)

In [Advanced setup](../../docs/install.md#choose-your-starting-applications), select **Time Off** (`hr_leave`). For calendar availability and timesheet capacity, see [Workforce apps](../../docs/workforce.md).

An internal user opens **Leave → My leave** to check available hours or start a request. Link the user to an active employee in the selected company. HR officers can submit on an employee’s behalf. An HR manager can set a **Leave reviewer** on an employee. With no assignment, the employee’s manager in the same company reviews the request. HR handles requests when there is no manager, when the manager has no user, and when the manager or their user is archived. A type requiring HR approval needs a different person to confirm the second step. Employees cannot approve their own requests.

Changing the reviewer updates pending first steps in both the form and inbox. Completed decisions keep their original signers. A dedicated reviewer sees the pending request and its duration. The assignment gives no access to balances, allocations or the employee’s capacity. A leave type configured for HR first goes directly to HR.

## Configure working time and entitlements

1. In **Employees**, assign a working schedule to the employee. In **Leave → Weekly working intervals**, configure each working weekday, including gaps for unpaid breaks. The supplied Jakarta office schedule covers Monday–Friday from 08:00 to 12:00 and 13:00 to 17:00. Existing schedules with only average hours require an explicit pattern. An assigned shift overrides the weekly pattern for the local dates it covers, including overnight shifts.
2. Configure **Leave types** separately for each company. Annual leave, sick leave and unpaid leave are seeded in the main company. Select whether a type requires an allocation and an additional HR approver. Mark every type that is not paid as **Unpaid**, because payroll reads its approved hours apart from paid leave. The supplied unpaid leave is marked.
3. Under **Allocations and accruals**, enter the employee, type, inclusive validity dates, and number of minutes. A one-time grant vests on its start date. A monthly grant vests on the first day of each month. On January 1, unused monthly entitlement carries forward up to that grant’s configured cap before the January credit. The balance consumes the earliest-expiring grants first and excludes expired unused grants.

Collective leave that is deducted from an allocation applies to everybody, so it can fall before enough has accrued. The balance then goes below zero and the next grants repay it first. This debt also remains after January 1 and after the end of the grant that ran short. Personal leave always needs cover: a request on a day without enough balance is refused with the missing minutes.

Collective leave that has passed keeps the minutes of the working schedule and location that the employee had. A new schedule or location counts from the day of the change. When the weekly pattern of a team changes, create a new working schedule and assign it, because an edit of the intervals of a schedule also recalculates its past collective days.

An HR manager can open an allocation to correct its minutes, end a monthly grant with **Valid through**, or delete it. The change is refused when it would leave approved leave without cover. An allocation keeps its employee and leave type, so delete one that was made for the wrong person and add another. An allocation with an original receipt from a restored leave history does not change.

## Import holidays

An HR administrator opens **Leave → Import holidays**, chooses the company and optional work location, and selects an Indonesian government calendar or CSV source. Choose whether collective leave consumes an allocated leave type, **Preview rows**, then **Apply calendar**. Repeated imports skip identical entries. If an existing date has a different name, kind, or deduction policy, resolve the conflict before importing.

The 2026 and 2027 packages distinguish national holidays from collective leave and keep the decree reference on each imported record. [2026 decree](https://jdih.kemnaker.go.id/asset/data_puu/2025kb002.pdf) · [2027 decree](https://jdih.kemnaker.go.id/peraturan/detail/3089/keputusan-menteri-ketenagakerjaan-nomor-3-tahun-2026)

CSV accepts a header and up to 1,000 rows in this format:

```csv
date,kind,name
2027-04-09,local,"Office closure, Bandung"
```

## Request and review

Choose the date range, type, and unit. Full-day requests can span several dates. Half-day requests use half the scheduled working time, and hourly requests count only the intersection with working intervals. Select **Preview duration and balance** to see the minutes and excluded dates. **Submit request** checks the schedule and entitlement again. The reviewer opens **Leave → Approvals** or the **To review** queue in the Approvals app. Both open the same review. Use **Open document** to inspect the request, then approve or decline it with a reason. For a type with an additional HR review, the request stays pending until a different HR officer approves the second stage. The employee can use **Approval history** on the request to see the stages, reviewers and recorded decisions. Cancellation retains the history and releases the approved working intervals. An employee can cancel approved leave before its first day. From that day on only HR can cancel it, and an HR officer cannot cancel their own.

With Calendar installed, approved working intervals appear as **Unavailable** and holidays keep their names. The calendar feed omits the private reason and supporting document. With Timesheets installed, the week uses the same scheduled minutes, holidays, and approved absence when calculating remaining capacity.

## Restore original decisions and entitlements

An HR manager can import original requests through `hr.leave.history.request.restore_original` or send a batch through `restore_originals`. The first method accepts a JSON string named `evidence`. The batch method accepts a list of these strings named `receipts`. Leave → Historical leave displays the original status, documented decisions, reviewers and UTC decision times. Preserve the source actor reference when a reviewer has no current user. Supply an empty decision list when the source records a status without documenting its transition.

A request has a stable `source` and `source_key`, documentary `evidence`, and a `scope` containing `company_id`, `employee_id` and `type_id`. Provide its original civil date range (`start_on`, `end_on`), `source_state`, original `minutes`, and normalized `state` from `draft`, `pending`, `approved`, `declined` or `cancelled`. Each item in `decisions` records its own source key, `from_state`, `to_state`, `decided_at`, `source_actor` and optional native `actor_id`. Replaying identical evidence returns the receipt ID. Changed evidence under the same identity raises an error.

Call `hr.leave.history.activation.reconcile_original(evidence)` to put original entitlement into use. The reconciliation has the same scope and source identity, a signed `as_of` date and `remaining_minutes`, and the original entitlement evidence. Include the following groups:

- `grants` contains approved, one-time allocations. Each has its source key, name, evidence, start date, optional end date, and positive minutes. Use `allocation_id` to adopt a matching existing native grant. An open-ended entitlement has a null end date.
- `requests` identifies approved historical request IDs with `days` containing original civil dates, minutes and documentary evidence. Daily totals must match the originating approved duration. Days after `as_of` are refused: enter approved leave that is still to come as a live request, so that it reaches the calendar and payroll. For a request that spans `as_of`, charge the days up to that date and enter the rest as a live request.

The grants and debits take effect together when the native balance matches the source. A mismatch rolls back the entire reconciliation. Repeated submissions retain the original balance decision and receipt IDs. The native balance consumes the earliest-expiring grant first. Use `balance_at(company_id, employee_id, type_id, as_of)` on the same model for a subsequent read. Source restoration creates no live approval task or calendar interval. The charged minutes do count as approved leave when a new request for the same day is checked: together they must fit into the working time of that day.

For live requests, a leave type can send its first approval directly to HR, including when the employee has a line manager. **Additional HR approval** requires a different reviewer at the second stage.
