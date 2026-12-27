---
schema: 1
id: user/hr-attendance-and-shift-scheduling
title: "Employee Attendance, Punch Corrections, and Shift Scheduling (Calendar & Gantt)"
description: "Check in and out with My Attendance, review and correct missing punches with full audit history, and plan employee shifts using the Calendar and redesigned Gantt timeline views."
audience: "functional"
kind: "task"
module: "hr"
version: "next"
lang: "en"
models: []
rpc: []
spec_ids: []
---
<!-- SPDX-License-Identifier: MIT OR Apache-2.0 -->

# Employee Attendance, Punch Corrections, and Shift Scheduling (Calendar & Gantt)

The **Employees** application (`hr`, together with `web_gantt`) provides self-service employee time tracking, audited HR attendance corrections, and interactive shift scheduling across **Calendar**, **Gantt**, **List**, and **Form** views.

<a id="before-starting"></a>
## Prerequisites and Roles

* **Internal User (Employee)**: Each staff member needs an active employee record linked to their user account in the selected company to check in and out under **Employees → Attendance → My Attendance** and view their own history and **Shift Schedule**.
* **HR Officer (`hr.group_hr_user`)**: Opens **Employees → Attendance → Attendance Records**, **Add Missing Attendance**, and **Correction History**, and manages employee shifts under **Employees → Shift Schedule**.
* **HR Manager (`hr.group_hr_manager`)**: Holds full HR Officer rights plus configures **Working Schedules** and HR settings under **Employees → Configuration**.

<a id="my-attendance-self-service"></a>
## Checking In and Out with My Attendance

1. Open **Employees → More → Attendance → My Attendance** (or **Employees → Attendance → My Attendance**).
2. Review the **Attendance clock** card showing your current status (**Currently checked out** or checked in) and click **Check in** at the start of your shift or **Check out** when finished.
   * Shifts may cross midnight. All timestamps are stored in UTC and displayed in your selected time zone.
   * A punch takes effect only after the server commits the transaction. If your network connection drops mid-request, click **Retry check-in** or **Retry check-out** in the same tab (reloading preserves the pending idempotent request for your user and company) so duplicate punches are never created.
3. Scroll to **My recent attendance** and use **Previous** / **Next** to page through your own historical check-in and check-out intervals. Ordinary staff see only their own attendance records.

![My Attendance provides a self-service Check in and Check out clock alongside a paginated history of the employee's own attendance intervals.](../assets/user-manual/hr/hr-my-attendance.webp)

<a id="attendance-records-and-corrections"></a>
## Reviewing Attendance Records and Audited Corrections

HR Officers and HR Managers oversee workforce attendance under **Employees → Attendance**:

1. **Attendance Records**: Monitor all employee check-ins and check-outs with the live **Currently checked in** KPI card and period filter (`Last 7 days`, etc.). An interval without a check-out represents an open shift.
2. **Correcting an Existing Interval**: Open an attendance record and choose **Correct attendance** to fix an inaccurate timestamp or add a missed check-out.
3. **Add Missing Attendance** (**Employees → Attendance → Add Missing Attendance**): Record an entire missed work interval when an employee forgot both check-in and check-out.
4. **Voiding a Wrong Interval**: When an interval was recorded for the wrong employee or day, open it, choose **Correct attendance**, enter the reason and click **Void attendance**. It stays in the history and no longer counts, also not in payroll. **Attendance Records** hides voided intervals; remove the **Without voided records** filter to see them. A correction of a voided interval makes it count again.
5. **Validation & Audit Trail**:
   * Every correction requires a written **Reason**.
   * ERPForAll enforces at most one open shift per employee and refuses overlapping intervals (a new shift may start at the exact moment the previous one ends).
   * If a shift changes while a correction dialog is open, ERPForAll asks you to reopen it so stale edits cannot overwrite newer data.
   * Open **Employees → Attendance → Correction History** to audit who made each correction, when it occurred, the reason, and the before-and-after timestamps.

![Attendance Records gives HR officers a live Currently checked in KPI counter and a filterable table of employee check-in and check-out intervals.](../assets/user-manual/hr/hr-attendance-records.webp)

<a id="shift-schedule-calendar-and-gantt"></a>
## Planning Employee Shifts with Calendar and Gantt Views

Open **Employees → Shift Schedule** (also available under **Employees → More → Shift Schedule**) to view and manage team shift assignments across four synchronized views:

1. **Calendar View**: Browse shifts in **Day**, **Week**, or **Month** mode with a mini-calendar navigator and a right-hand **Employee** filter list so planners can isolate specific staff or view the entire team's weekly roster at a glance.

![Shift Schedule Calendar displays weekly employee shift blocks alongside a mini-calendar and an employee filter sidebar.](../assets/user-manual/hr/hr-shift-calendar.webp)

2. **Gantt Timeline View**: Switch to the **Gantt** icon in the view switcher to inspect multi-employee schedules horizontally across **Day**, **Week**, or **Month** scales:
   * **Color-Coded Employee Lanes**: Each employee row displays a distinct color palette, record count badge, and compact hour pills (such as `01–09`, `23–07`, `02–10`) sized to stay readable without clipping or overflowing the timeline.
   * **1:1 Expandable Sub-Rows**: Click any employee row chevron—or click **Expand all** / **Collapse all** in the toolbar—to reveal one aligned sub-row per shift record directly opposite its timeline bar.
   * **Quick Navigation & Search**: Use `<`, **Today**, `>`, the date picker, **Find Employee...**, weekend shading, and the highlighted **Today** column (or left-aligned 2-hour ticks in **Day** view) to inspect rosters accurately.
   * Click any shift pill to open its **Shift Form** directly, or switch to **List** view for bulk tabular review.

![Shift Schedule Gantt aligns each expanded employee's shift records 1:1 with color-coded compact hour pills, full-height weekend and today shading, and Expand all controls.](../assets/user-manual/hr/hr-shift-gantt.webp)

<a id="troubleshooting"></a>
## Troubleshooting Attendance and Shift Scheduling

* **My Attendance Refuses Check-In**: Confirm that your user account is linked to an active employee record in the currently selected company under **Employees → Management → Settings** tab.
* **Correction Refused Due to Overlap**: Check **Attendance Records** for an existing open shift or overlapping interval for that employee; close or adjust the conflicting interval first. A voided interval also keeps its time: correct that one instead of adding a new one.
* **Shift Times Differ from Local Clock**: Times are stored in UTC and rendered in the browser or user time zone (displayed beside the month title on the Gantt toolbar). Verify your profile time zone under **User Menu → Preferences**.
