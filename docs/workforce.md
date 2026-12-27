# Workforce apps

Install Leave, Expenses, Calendar and Timesheets from Apps. A user needs an active employee linked to their login in the selected company to record leave, expenses and time. Configure their manager and working schedule in Employees. Calendar uses internal user accounts and also works independently of HR.

| Workflow | Addon | Connected workflow |
| --- | --- | --- |
| Leave requests, approvals and public holidays | `hr_leave` | `calendar_leave` publishes availability. `hr_leave_timesheet` supplies daily timesheet capacity. |
| Employee expenses and Finance | `hr_expense` | `documents_expense` connects receipt capture to Documents. `sale_expense` releases eligible expenses to a sales order. |
| Meetings and invitations | `calendar` | Google Calendar and Microsoft 365 use a per-user connector. |
| Time, cost and weekly approvals | `hr_timesheet` | `helpdesk_timesheet` adds ticket work. `sale_timesheet` releases approved service time to Sales. |

Leave and Expenses include the shared review service. Open **My approvals** from the activity clock. Their review menus open filtered views of the central inbox. Pending submissions from an earlier version are registered during upgrade. For leave already awaiting a second review, the recorded first decision is carried forward.

A full installation from a protected server configuration uses the following command. Publish grants after CLI module changes and use a web bundle containing `calendar`, `hr_leave`, `hr_expense`, `hr_timesheet` and the client addons of their installed dependencies.

```sh
erp module install --config server.toml -d "$DATABASE_NAME" \
    hr_leave hr_expense calendar hr_timesheet calendar_leave hr_leave_timesheet \
    documents_expense sale_expense helpdesk_timesheet sale_timesheet
erp db publish-grants --config server.toml
```

For employee and finance workflows, see the [Leave guide](../addons/hr_leave/README.md), [Expenses guide](expenses.md) and [Timesheets guide](timesheets.md).

## Recruitment and onboarding

Choose **Recruitment** in [Advanced setup](install.md#choose-your-starting-applications) or install `hr_recruitment`. HR staff manage vacancies and applications. Assigned interviewers use **Recruitment → My Interviews**.

1. In **Recruitment → Vacancies**, open a position and choose **Open Recruitment**. For applications through the [separately deployed careers portal](https://github.com/IndoERP/erpforall-portal/blob/main/docs/integrasi.md), also choose **Publish Vacancy**. Check that the intended position appears on the site.
2. Review the position's **Applications** tab or go to **Recruitment → Applications**. Open an application and choose **Start Screening**. Assign the interviewer and set a follow-up date, then follow the application through **Move to Interview** and **Make Offer** when appropriate. An interviewer needs the **Interviewer** role, which an administrator gives in **Settings → Users**. Interviewers see the application itself. The messages, activities and files on it are for HR staff; an interviewer reads only a message addressed to them. **Reopen** returns a rejected application to screening with its CV and history.
3. When the candidate accepts, select **Hire** and confirm. The new employee takes the job title, department, employee type and the department's manager from the position, and the private email and phone number from the application. For a person who works here or worked here before, choose the record in **Existing employee** first: Hire gives that employee the new position and reactivates an archived one. Contracts that ended with the departure stay ended, so add a new contract in **Contract History**. A user that was archived with the employee stays archived until an administrator restores it. Then check the employee link and the **Complete employee onboarding** task in the **Onboarding** tab. The initial task goes to the recruiter when one is assigned. Select active users with access to the hiring company for interviews and onboarding. An onboarding task requires an internal user.
4. In **Recruitment → Onboarding**, review assignees and due dates. Use Pivot or Graph to compare workloads. Assignees find their tasks in **Employees → My Onboarding Tasks** and choose **Mark Done** when a task is complete. Only HR staff can change anything else on a task.

Use **Unpublish Vacancy** to remove public visibility or **Close Recruitment** when the position is no longer open. Use synthetic applicants and files for practice.

## Meetings

Open Calendar to see your week in the standard ERP Calendar view. Switch between Day, Week and Month, use the side panel to filter by calendar owner, or select Team agenda to compare colleagues. Use **Find free time** to compare availability, then select a slot to prefill a meeting. The organizer can invite colleagues, set a reminder, mark a meeting private or repeat it in its original time zone. The ending date of an all-day meeting is exclusive. Each occurrence can be edited individually. When a meeting gets a new start or end, the replies of its attendees go back to pending and they are asked again. Cancellation can apply to one occurrence or that occurrence and all later ones, and the attendees see it in the bell. When the organizer can no longer sign in to the company, a Settings administrator can cancel the meetings from the Team agenda.

Invited colleagues can accept, decline or answer tentatively, for one meeting or for it and all following meetings of the series. My agenda, reminders and invitations cover every company you have selected; the Team agenda shows the current one. **Find free time** counts meetings in the companies you have selected and time off in the current one, so ask a colleague who also works in another company. The team view shows busy time for a colleague's private meeting. Approved absences and company or site holidays of the current company appear when the Leave bridge is installed. Set the meeting destination at creation to route it to the appropriate connected calendar. A person who receives an invitation from an external organizer manages it in their provider calendar.

## Connect one user's primary calendar

Run the connector under a dedicated OS account with a private directory for each combination of ERP database, company, user and provider. Provision an ERP API key with the RPC audience for that same internal user. The connector operates with the user’s company and model permissions. A provider connection can send invitations when its owner creates or changes a meeting with external guests.

Use Python 3.11 or later and install the dependencies in a virtual environment.

```sh
python3 -m venv .venv
.venv/bin/python -m pip install -r integrations/calendar_sync/requirements.txt
```

Register the redirect URI `http://127.0.0.1:8765/calendar/callback` for the OAuth client and configure delegated access to the user's calendar. Google requires the Calendar API with `calendar.events` and `calendar.calendars.readonly` scopes. Microsoft Graph uses delegated `Calendars.ReadWrite` with `offline_access`. Use a Google desktop OAuth client or a Microsoft public client supporting a loopback callback. For a Google client requiring a secret, point `client_secret_file` to a private file.

Create the private directory with mode 0700. Store the following TOML configuration, the ERP API key and any client secret with mode 0600. Generate the encryption key directly into its file under the connector account, for example with `(umask 077 && .venv/bin/python -c 'from cryptography.fernet import Fernet; import sys; sys.stdout.buffer.write(Fernet.generate_key())' > encryption.key)` inside a fresh connection directory. Preserve this key to decrypt the saved refresh token.

```toml
provider = "google"
origin = "https://erp.example.org"
database = "company"
company_id = 1
client_id = "registered-application-id"
callback_port = 8765
api_key_file = "/srv/calendar/user-1/google/erp.key"
encryption_key_file = "/srv/calendar/user-1/google/encryption.key"
token_file = "/srv/calendar/user-1/google/refresh.enc"
state_file = "/srv/calendar/user-1/google/state.sqlite"
poll_seconds = 120
```

For Microsoft, select `provider = "microsoft"`, add the organization's `tenant` ID and use separate state and credential paths. Open the consent browser on the connector host. Run a first synchronization, then run the polling command under the service supervisor.

```sh
.venv/bin/python integrations/calendar_sync/worker.py connect /srv/calendar/user-1/google/config.toml
.venv/bin/python integrations/calendar_sync/worker.py sync /srv/calendar/user-1/google/config.toml
.venv/bin/python integrations/calendar_sync/worker.py run /srv/calendar/user-1/google/config.toml
```

The connector initializes a window from 90 days ago through 366 days ahead, then follows the provider cursor. It refreshes the window monthly and rebuilds expired cursors. Recurring meetings synchronize as occurrences. After an interrupted write, the connector uses stable event identities to recover its mapping. Keep the SQLite state with the connection. The state binds to the ERP user, company and provider calendar.

If both sides edited the same occurrence, Calendar displays the two versions. Choose **Keep ERP version** or **Keep connected version** and allow another sync cycle. For an operator using the CLI, `conflicts` lists meeting IDs and `resolve --meeting ID --prefer local` (or `remote`) applies the selected revision. Concurrent changes to that revision require another decision. Use the `quarantine` command to list provider records with unsupported fields. Correct the event in its source calendar to retry it on the next change; other events continue syncing.

## Verify without provider accounts

```sh
.venv/bin/python -m unittest discover -s integrations/calendar_sync -v
```

The simulators exercise event creation and edits in both directions, deletion, stale cursors, concurrent writes and conflict resolution. Real provider consent, tenant policy, invitation delivery and provider-side quotas require provisioned test accounts.
