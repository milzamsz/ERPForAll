# Helpdesk

Install **Helpdesk** from Apps and give support staff the Helpdesk Agent or Manager role.
The Project, Sales, Inventory and Accounting connectors are separate installable modules
named helpdesk_project, helpdesk_sale, helpdesk_stock and helpdesk_account.
Each connector installs automatically when its business app and Helpdesk are both installed.
A user initiating an after-sales action also needs access to the source document in its own app.
On an existing deployment, [upgrade](deployment.md#upgrades) the installed `mail` and `helpdesk` addons with the matching server release and include `helpdesk` in the browser assets. Existing queued email keeps its relay reply address.

## Setting up the support queue

Under **Helpdesk → Configuration → Support teams**, choose the company's agents, time zone,
working days, opening hours, and targets for first response, resolution, and customer updates.
Use **Service holidays** for closures. For a Jakarta team that works weekdays, enter
`Asia/Jakarta` and `1,2,3,4,5`. A ticket opened after closing starts consuming working time
when the team next opens. The team can pause its resolution clock while waiting for a customer.
A paused ticket has no due date for a customer update until the customer answers.

On a saved team, use **Manage agents** to add or remove members by name. On a routing tag, use
**Manage specialists** to record who covers that specialty. Routing considers agents who cover all the
ticket's tags and selects the one with the fewest open tickets. The ticket records the reason for the
assignment. If no one qualifies, it appears in **Unassigned** for manual triage. Use **Assign agent**
on the ticket for a manual handoff, and **Move to another team** when a different team should handle
it. **Customer replied** counts the open tickets whose reporter wrote after the last public answer,
whatever their stage. The queue also has filters for approaching SLA deadlines and overdue customer
updates. **Reporting → Resolution history** preserves previous resolution cycles when a customer
reopens a ticket.

### Keep a team's tickets private

Every Helpdesk agent of a company can read and answer the tickets of all its teams. For an HR desk or
another team that handles private matters, turn on **Only members see the tickets** on the team. Its
tickets are then open to the team's agents, to the agent a ticket is assigned to and to the Helpdesk
managers. Other agents can still move a ticket to the team, and lose sight of it with that step.
Reporters keep their own tickets under **My Support Tickets**, also when they are agents of another
team.

### Let employees submit their own tickets

Turn on **Accept employee tickets** on a team, for example an IT or HR desk, and every internal user
of its company can submit tickets to it. They need no Helpdesk role: **Helpdesk → My Support Tickets**
appears in their menu while the company has such a team. **Accept portal tickets** stays a separate
choice, so customers and employees each see only the teams meant for them.

The employee is the ticket's **Reporter**. Employees see the tickets they report, with the public
conversation and its files. Internal notes, the agents' lists and other people's tickets stay closed
to them. An employee's reply carries their name, an agent's reads **Support**.

To let a colleague take part, an agent adds them under **Shared with** on the ticket. The colleague
finds it in **My Support Tickets** and can answer it. Reopening and rating stay with the reporter, who
alone gets the answers by email. The list offers the active internal users. Someone who left must be
removed before the list accepts another change. The ticket's history keeps every change of the list.
Following a ticket in the chatter gives no access to this screen. On a ticket with named portal
contacts, only those contacts have access, so list the reporter too.

Turning the option off stops new tickets and closes the team's shared tickets to the colleagues. The
reporters keep theirs. The menu entry goes away with the company's last such team: from then on,
send a reporter the **Customer ticket link** from the customer conversation.

## Customer communication

Selecting **Helpdesk** in [Advanced setup](install.md#guided-setup-and-database-manager) installs the ERP application. For the separate customer frontend, follow the [portal integration guide](../integrations/portal/README.md). Verify access with a portal user linked to a contact in the ticket company.

Use the ticket form's customer reply for updates the customer should see. Use the internal chatter
for agent collaboration. A portal reporter opens **My Support Tickets** to see progress, reply or
rate the outcome. A public reply can contain a file of up to 512 KiB. The same selected file is included when
an agent replies by email. Under **Helpdesk →
Configuration → Customer Supervisors**, a manager can grant a nominated contact read and
download access to the organization's tickets for one ERP company and revoke that mandate.

A ticket keeps the organization its reporter had when they were linked, also when the contact moves to
another company later. If the contact had no company yet, or a wrong one, correct the contact and let
a manager choose **Update organization** on the ticket. The after-sales lists then offer the documents
of that customer, its supervisors get access to the ticket, and those of the earlier organization lose
it. This is not possible once the ticket has a linked document; open a new ticket then.

## After-sales actions

The Project tab opens or creates a follow-up task in a project of the ticket's company, or in one
without a company, which all companies share. Sales links a customer order or prepares a quotation. In
Returns select the completed outbound transfer, then open the return or arrange a replacement. In
Accounting select a posted customer invoice and open its credit-note wizard. Reopening a follow-up
takes the agent to the existing document, or starts a new one when that document was deleted or
cancelled. The portal shows published progress and customer references. Install the Inventory and
Accounting connectors with demo data to inspect the damaged-delivery example.

A custom frontend can use the same portal account and permissions through the [same-origin portal gateway](../integrations/portal/README.md).

### Invite contacts to one ticket

A Helpdesk manager can open **Portal access** on a ticket and enable **Use named portal contacts**.
Each listed contact can open the direct customer link and download files published in the conversation.
Select **Show in ticket directory** to include it in the contact's list. Grant reply, reopen and
rating independently. The contact must sign in and select the ticket's company. An empty contact list
keeps the case internal. Removing a contact takes effect on its next request, including downloads.
A download link checks the contact's access in the ticket's own company, so a customer of two
companies can open the files of both. Removing the user from a company ends access to its files.

Agents can copy the **Customer ticket link** from the customer conversation. Named cases publish
updates in the authenticated portal. The mail connector sends incoming threaded replies for those
cases to the review queue. When restoring a completed case, set `portal_named_only` in its original
envelope to restrict access from the moment the ticket is created. Add verified contacts afterwards.

### Continue service on an original open ticket

Helpdesk managers can call `helpdesk.ticket.restore_open_history` with the original JSON envelope.
Use `restore_closed_history` for cases whose final resolution is known. Both methods accept the
original reference, identity, opening time, company, team, mapped stage and dated observations.
Repeat the same original identity and evidence to retrieve the existing ticket, even after its
current service state changes.

For an open case, include its original `response_due_at` and `resolution_due_at` and a
`service_clock` object with the following fields.

| Field | Original value to supply |
| --- | --- |
| `state` | `new`, `open` or `waiting`, matching the mapped stage |
| `sla_team_id` | Team whose service calendar applies to the continuing cycle |
| `cycle_started_at`, `response_started_at` | Beginning of the current resolution cycle and first response clock |
| `paused_seconds`, `paused_at` | Completed pause seconds and the start of any ongoing pause |
| `first_response_minutes` | Original working minutes if the header records `first_response_at` |
| `next_update_at`, `risk_at`, `next_action` | Any recorded customer commitment, warning time or promised action |

Supply timestamps in UTC as `YYYY-MM-DD HH:MM:SS`. A waiting case requires a calendar with
matching pause behavior. A current assignee must be eligible for the routing team. A case can
remain unassigned. The next actual reply or transition continues the recorded cycle under the
mapped service calendar. Importing the case keeps customer mail and service events quiet.

### Restore a customer conversation

After restoring the original ticket, a Helpdesk manager can call `restore_public_text` on it
with the previously public message IDs, authors, original UTC times and visible text. Supply only
content visible to the ticket audience. A visible reply to an internal note can stand alone.
`literal_links` identifies the UTF-16 ranges of full HTTPS addresses the author explicitly linked.

Use `restore_public_file_message` for a message with original attachments. Stage each nonempty
file using the authenticated attachment upload API, then pass its upload ID, original file ID,
filename, content type, byte length and SHA-256 digest. On an identical replay a fresh upload ID
is optional. The portal serves the file through the authenticated content route, checking access
to that ticket on each download. Historic messages keep their original dates and do not send mail
or run the ticket's reply workflow.

## Receiving email

Configure the company's SMTP relay and job runner as described in [deployment](deployment.md#company-smtp-relays).
Under **Helpdesk → Configuration → Mailboxes**, create a binding with the team's support
address, team, and a dedicated internal connector user. Give that user an RPC key in the mailbox
company. Each team has one reply address. Use a dedicated support inbox for each binding.
Turn off the mailbox before you archive its team.
The separate connector process polls IMAP over verified TLS and calls JSON-2 with its own key.

Install the connector on the machine that can access the inbox. Use Python 3.11+ on Linux or
macOS. Run these commands from the checkout in a virtual environment.

~~~sh
python3 -m pip install -r integrations/helpdesk/requirements.txt
python3 integrations/helpdesk/mailbox_worker.py test /private/support.toml
python3 integrations/helpdesk/mailbox_worker.py sync /private/support.toml
python3 integrations/helpdesk/mailbox_worker.py run /private/support.toml
~~~

Example connector configuration for password or app-password authentication:

~~~toml
origin = "https://erp.example.org"
database = "erp"
company_id = 1
mailbox_id = 2
api_key_file = "/private/erp-api-key"
provider = "password"
host = "mail.example.org"
user = "support@example.org"
password_file = "/private/imap-password"
cursor_file = "/private/support-cursor.json"
interval_seconds = 60
import_existing = false
# Set this only when the receiving MTA strips forged results and stamps its own header.
# trusted_authserv_id = "mx.example.org"
~~~

Set the IDs to the actual database records. The worker account must own its private directory
(mode 0700) and every credential file (0600). Use ca_file when the IMAP server uses your own CA.
On first sync the default starts at the current end of INBOX. Set import_existing to true before
first sync to import historical messages. The worker opens INBOX read-only. The cursor advances
after ERP commits the delivery. Keep the cursor, encryption key and encrypted token when moving
the connector to another host. Run one supervised process per configuration.

For Microsoft 365 set provider to microsoft and tenant to the tenant ID. For Gmail set
provider to google. Register the application with the provider and configure the loopback
redirect URI http://127.0.0.1:8765/mailbox/callback. A different callback_port requires the
corresponding registered URI. Add these keys and omit the IMAP host and password.

~~~toml
client_id = "your-registered-client-id"
client_secret_file = "/private/oauth-client-secret"
encryption_key_file = "/private/mailbox-key"
token_file = "/private/support-token.enc"
~~~

Create the encryption key once in that private directory. Run **connect** with a browser on the
connector host, grant mailbox access, then use **test** and **run**. Microsoft requires delegated
IMAP and offline access. Gmail IMAP uses its full-mail scope and external applications may
require Google verification. **connect** replaces a revoked or expired grant.
[Microsoft IMAP OAuth](https://learn.microsoft.com/en-us/exchange/client-developer/legacy-protocols/how-to-authenticate-an-imap-pop-smtp-application-by-using-oauth)
and [Gmail IMAP OAuth](https://developers.google.com/workspace/gmail/imap/xoauth2-protocol).

~~~sh
(umask 077; python3 -c 'import sys; from cryptography.fernet import Fernet; sys.stdout.buffer.write(Fernet.generate_key())' > /private/mailbox-key)
python3 integrations/helpdesk/mailbox_worker.py connect /private/support.toml
~~~

**Helpdesk → Incoming Mail** opens with the messages that wait for a manager, and the reason each one
needs review. Clear the filter to see all received messages and the ticket they created or updated. A
ticket from a new email shows its agent the unverified sender address under **Reporter** until a
contact is linked. Verify the reporter before linking a portal contact. Automatic routing of replies
checks the reference to an outgoing notification and its recipient against the current reporter, also
after the ticket moved to another team, and requires an aligned DMARC pass in the first
Authentication-Results header from the configured trusted receiving MTA. Leave trusted_authserv_id
unset when that boundary cannot be verified. Until it is set, every reply by email waits in **Incoming
Mail** and does not reach its ticket by itself. After checking an ambiguous message, use **Review and
Route** to publish it to a ticket, or to a new one made in the same dialog. The files that came with
the message are published with it; the reason names them. A message takes up to four files and 384 KiB
together. The reason also names every file that was left out; fetch those from the source mailbox.
Unsupported MIME, oversized messages and ambiguous replies are retained in the source mailbox for
review. A message that Helpdesk cannot turn into a ticket also waits there, with the cause as its
reason, and the import continues with the next one. The mailbox form shows connection status and last
successful sync. A neutralized database refuses imports.
