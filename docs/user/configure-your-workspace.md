---
schema: 1
id: user/configure-your-workspace
title: "Configure Your Workspace, Discuss, Outbound Email, and AI Assistant"
description: "Configure module settings, manage users, passwords, SSO, and companies, collaborate via Discuss, Chatter Activities, and outbound email, and use the AI Assistant safely."
audience: "functional"
kind: "task"
module: "base"
version: "next"
lang: "en"
models: []
rpc: []
spec_ids: []
---
<!-- SPDX-License-Identifier: MIT OR Apache-2.0 -->

# Configure Your Workspace, Discuss, Outbound Email, and AI Assistant

Use the company switcher to control which company records you view and edit. Open **Settings** to configure global and company-specific options, manage users, passwords, SSO, and access rights, collaborate with teammates through **Discuss**, **Chatter**, **Activities**, and **Outbound Email**, and interact with the built-in **AI Assistant**.

<a id="before-starting"></a>
## Prerequisites and Access Roles

Before adjusting settings or managing users, verify your assigned access rights:

* **Settings Administration**: Required to modify global and company-level module settings, manage users, companies, access groups, sequences, and technical parameters.
* **Internal User**: Can view records within assigned companies, switch active companies, adjust personal preferences (**My preferences**), post messages and log notes in chatter, and use the AI Assistant when a provider is configured.
* **Active Company Assignment**: Every user must belong to at least one active company before creating company-dependent documents.

<a id="find-module-settings"></a>
## Finding and Editing Module Settings

You can open configuration settings from the **Settings** app or directly via **Configuration → Settings** inside Accounting, Purchase, Sales, or Inventory:

1. Open **Settings** from the app switcher.
2. In the left sidebar, pick the application whose configuration you want to inspect (`Settings`, `Accounting`, `Purchase`, `Sales`, `Inventory`, `Reporting`, `Notes`, `Web`, and installed themes).
3. Use the **Search settings** bar at the top to filter options across all sections; clear the search input or press **Escape** to restore the full list.
4. Select the scope toggle:
   * **Current company**: Changes apply only to the company shown in the top-right header.
   * **Global settings**: Changes apply across the entire database.
5. Toggle checkboxes or adjust values, then click **Save** (`Alt+S`). Click **Discard** (`Alt+J`) to cancel unsaved changes.

![General Settings lets administrators toggle company-scoped or global options across every installed application.](../assets/user-manual/getting-started/general-settings.webp)

<a id="manage-users-and-companies"></a>
## Managing Users, Access Rights, and Companies

From the **Settings** top menu, open **Users & Companies**:

1. **Users** (**Settings → Users & Companies → Users**): Create internal users, assign allowed companies, set default company, and configure per-application access roles (for example, Accounting Read-Only vs Accountant, Purchase User vs Administrator, HR User vs Officer).
2. **Companies** (**Settings → Users & Companies → Companies**): Maintain legal name, currency, address, tax ID, logo, and parent/subsidiary hierarchy for multi-company setups.
3. **Groups** (**Settings → Users & Companies → Groups**): Review or audit feature-level permission groups (such as Lot and Serial Tracking, Budgeting & AVC, or Group Consolidation).
4. **Personal Preferences, Identity Confirmation & Password Changes**:
   * Click your profile name in the top-right corner and choose **My preferences** to change your interface language, light/dark/system theme, notification preference, or password.
   * Sensitive security actions prompt a dedicated **Confirm identity** dialog (with an inline show/hide eye button).
   * Administrators resetting accounts via **Users → Reset passwords** see each selected user in an individual labeled section; leaving a user's password blank keeps their current password unchanged.
5. **SSO Identity Providers & MCP Connections**: Settings administrators can configure **OpenID Connect (OIDC)** single sign-on providers (with built-in diagnostics), audit active user sessions, and review delegated **MCP Connections** under **Settings → Technical**.

![The Users list shows every active account, login identifier, and assigned company scope.](../assets/user-manual/getting-started/users-list.webp)

<a id="switch-active-company"></a>
## Switching Companies and Preserving Edits

In multi-company databases, switch or combine companies from the top-right company switcher:

1. Click the active company name in the top-right bar.
2. Click a company name directly to switch to that single company, or toggle checkboxes beside multiple companies to view records across subsidiaries simultaneously.
3. Click **Confirm** to reload the workspace with the chosen company scope.
4. **Unsaved-Edit Guard**: If you have unsaved edits on a form or settings page, switching companies prompts you to **Remain** (keep editing) or **Discard** (abandon edits and switch).

<a id="preserve-chat-and-chatter"></a>
## Collaborating in Chatter, Activities, Discuss, and Outbound Email

<a id="chatter-and-activities"></a>
### Record Chatter & Scheduled Activities
Every major business record (**Contacts**, Invoices, Purchase Orders, Sales Orders, Transfers, Employees) includes a **Chatter** timeline alongside or below the form:

* **Log note**: Record internal team notes visible only to internal users (for example, explaining a credit hold or warehouse delay).
* **Send message**: Post a message to record followers and attach supporting files via streaming HTTP uploads (up to 128 MiB per file by default, with in-flight cancel support and clear error feedback).
* **Activity**: Schedule follow-up tasks (calls, emails, meetings, to-dos, with or without a deadline) directly on any record—including Contacts—and monitor upcoming or overdue items from the top-bar clock (**Activities**) menu.
* **Audit & Tracking Trail**: Status transitions and tracked field changes (such as confirmation, posting, or manager reassignment) are logged chronologically in the chatter feed so you can audit who changed what and when.

![Record chatter preserves internal log notes, attachments, scheduled activities, and chronological field-change history directly on each document.](../assets/user-manual/getting-started/chatter-log-note.webp)

<a id="discuss-workspace"></a>
### Discuss Workspace & Quick Chat
Click **Discuss** in the top navigation bar (or open **Discuss** from the App Switcher) for internal messaging synchronized with the quick-chat popover for your current session and company:

* **Direct Messages & Group Channels**: Click **New message** and pick one colleague for a direct conversation, or select multiple colleagues and enter a group name.
* **Saved & Notifications**: Bookmark important messages under **Saved**, and open **Notifications** to jump straight to the conversation or linked business record under your current access rights.

![The Discuss workspace organizes direct conversations, group channels, unread messages, saved bookmarks, and record notifications in one view.](../assets/user-manual/getting-started/discuss-workspace.webp)

<a id="outbound-email"></a>
### Sending Documents & External Email
* **External Email from Chatter**: Users with write access to a record can click **Email…** in Chatter, pick recipient contacts or type email addresses, attach files from that record, and click **Queue email**.
* **Send Quotations & Invoices by Email**: Confirmed or draft **Quotations** and posted **Customer Invoices** offer **Send by Email**, attaching the document's formatted PDF automatically. Use **Preview PDF** to inspect the exact PDF bytes that will be queued (if you edit the document after previewing, discard and reopen the composer to regenerate the PDF).
* **Email Templates, SMTP Relays & Queue Health**: Administrators configure company SMTP relays, edit **Document Email Templates** (supporting `{document}` and `{total}` placeholders translated per recipient language), and monitor delivery attempts or retry queued messages under **Settings → Technical → Mail → Outgoing Email / Outgoing Mail Queue**.

<a id="ai-workspace-safe-drafts"></a>
## Using the AI Assistant, Canvas Studio, Saved Insights, and Implementation Projects

When an administrator configures an AI provider under **Settings → Technical → AI**, authorized users can open **AI Assistant** from the sidebar or top header dock:

1. **Conversation & Formatted Replies**: Open **AI Assistant → Open AI Assistant** (or the floating side dock) and enter a question in **Ask a question or describe a task…** (`Enter` to send, `Shift+Enter` for a newline). Assistant responses render with structured formatting (headings, lists, tables, and code blocks), stay scoped to your signed-in user and active company, and offer role-scoped ERP actions matching your exact permissions.
2. **Canvas Studio**: Work beside the conversation in **Canvas Studio** (with **Enter focus mode** for full-screen review) using built-in starter cards—**Analyze a trend**, **Draft a brief**, **Plan a rollout**, **Build a pivot**, **Prepare slides**, and **Map a workflow**—to create interactive reports, briefs, pivots, and visual summaries directly from live ERP data.
3. **Saved Insights** (**AI Assistant → Saved Insights**): Save Canvas reports and dashboards for reuse and optionally share them with a specific access group via **Share with group**.
4. **Implementation Projects & Steps** (**AI Assistant → Implementation Projects / Implementation Steps**): Plan and track structured rollout milestones and step owners across departments.
5. **Safe Read & Draft Policy**: The AI Assistant strictly enforces your ERP access rights and never posts accounting entries or confirms orders on its own. Any proposed draft document opens in a standard ERP form for your explicit review and confirmation.

![The full-page AI Assistant workspace combines formatted conversations, Canvas Studio starter cards, Saved Insights, and Implementation Projects under your active company context.](../assets/user-manual/getting-started/ai-assistant-canvas.webp)

<a id="failure-recovery"></a>
## Resolving Validation Failures and Save Errors

* **Required Field Highlights**: Clicking **Save** with missing required fields highlights the fields and moves focus to the first error (switching tabs automatically if needed). Complete the highlighted fields and click **Save** again.
* **Uncertain Network Writes**: If a connection drops during a save, reload the record view first to check whether the server committed the change before retrying, avoiding duplicate submissions.
* **Access Refusal**: If an action or menu reports insufficient permissions, check both your active company in the top-right switcher and your assigned role under **Settings → Users & Companies → Users**.
