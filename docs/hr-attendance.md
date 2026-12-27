# Employee attendance

The Employees addon includes **Attendance → My Attendance**. Each internal user needs an active employee linked to their user in the selected company. Check in at the start of work and check out when finished. A shift may cross midnight. Times are stored in UTC and displayed in the user's selected time zone.

A punch becomes effective when the server transaction commits. If the connection drops after submission, use **Retry check-in** or **Retry check-out** in the same browser tab. Reloading the page keeps the outstanding request for that user and company. Ordinary staff see only their own records.

## HR workflow

HR officers and HR managers can open **Attendance Records** to review check-ins, filter checked-in employees, and open **Correct attendance** on an interval. Use **Add Missing Attendance** when an entire interval is missing. A check-in without a check-out represents an open shift. A correction requires a reason. Each employee may have one open shift, overlapping shifts are refused, and one shift may begin when the preceding one ends. Corrections for a shift changed since the dialog opened must be reopened.

An interval that never happened, for example one for the wrong employee or day, is voided: open **Correct attendance**, give the reason, and choose **Void attendance**. A voided interval stays in the records and in the history, but it counts neither as attendance nor in payroll, and employees do not see it in their own list. Voiding an open shift also closes it, so the employee can check in again. The records list hides voided intervals until you remove the **Without voided records** filter. To make a voided interval count again, or to record other times that overlap it, correct it.

**Correction History** shows who made each correction, when it was made, the reason, the previous and corrected times, and whether the interval was voided. Employee punch receipts keep the original acknowledgement after corrections.

## Integration and operating limits

- Call JSON-2 `hr.attendance/my_status` as the employee. The selected company determines the employee.
- Call `hr.attendance/punch` with direction `in` or `out` and a new UUID in `request_key`. Send the same UUID in the HTTP idempotency header, and reuse both identifiers and direction across retries until the request is resolved. A successful reply contains the interval ID, direction and original server timestamp. The persistent receipt is scoped to the authenticated user and bound to their employee and direction. Neither an employee ID nor a client timestamp is accepted.
- Call `hr.attendance/my_history` with `limit` from 1 through 100 and an empty `after` string for the first page. Pass the returned `next` unchanged to request older rows. An empty `next` ends the history. Each request rechecks the caller's access.
- Only competing writes for the same employee are serialized. Indexed queries locate the employee, their open shift, the request receipt, or the next history page. The database enforces one open shift and non-overlapping periods. On install or upgrade the database must support the framework's temporal exclusion constraint through PostgreSQL's `btree_gist` extension.
- Employee self-service uses an authenticated user session. A shared kiosk needs separate device enrollment, individual identification, and recovery rules when devices are disconnected. A future kiosk release can reuse the interval and audit rules after establishing those controls.
