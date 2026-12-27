---
schema: 1
id: user/project-management-and-tasks
title: "Project Management: Overview, Projects, Task Boards, Stages, and Subtasks"
description: "Monitor open and overdue work from Project Overview, organize projects with per-project workflow stages, manage tasks across Kanban, List, Form, and Calendar views, and track subtasks, tags, and chatter."
audience: "functional"
kind: "task"
module: "project"
version: "next"
lang: "en"
models: []
rpc: []
spec_ids: []
---
<!-- SPDX-License-Identifier: MIT OR Apache-2.0 -->

# Project Management: Overview, Projects, Task Boards, Stages, and Subtasks

The **Project** application (`project`) organizes customer deliveries and internal initiatives into structured projects, configurable per-project workflow stages, tasks, and subtasks with full chatter and multi-company visibility.

<a id="before-starting"></a>
## Prerequisites and Project Roles

* **Project / User (`project.group_project_user`)**: Opens **Project → Overview**, **Projects**, **Tasks**, and **My Tasks**; creates and updates tasks and subtasks; moves tasks across stages; updates task statuses and priorities; and creates tags.
* **Project / Manager (`project.group_project_manager`)**: Holds all user permissions plus creates and deletes projects, deletes tasks, and configures **Stages** and **Tags** under **Project → Configuration**. System Settings administrators automatically inherit **Project / Manager**.

<a id="project-overview"></a>
## Monitoring Work from Project Overview

Clicking **Project** in the app switcher opens **Project Overview** (`Project → Overview`), providing an immediate operational summary across active work:

1. Review the top KPI cards: **Open tasks**, **My open tasks**, **Overdue**, **Changes requested**, **Open and unassigned**, and **Important and open**, alongside the inline period selector.
2. Click any KPI card to filter the grouped task table immediately; click it again to clear the filter.
3. Expand any project group (for example, *Website Redesign* or *Warehouse Move*) to inspect task **Priority**, **Title**, **Project**, **Assignees**, **Customer**, **Deadline**, **Tags**, **Stage**, and **Status**, or click **+ New** to create a task directly.

Tasks of an archived project leave the Overview, **Tasks**, **My Tasks** and **Planning**. The **Tasks** button of the archived project still opens them.

![Project Overview combines open, overdue, unassigned, and priority KPI cards with a task table grouped by project.](../assets/user-manual/project/project-overview.webp)

<a id="projects-and-stages"></a>
## Creating Projects and Configuring Per-Project Stages

1. Open **Project → Projects** to browse active projects in **Kanban** or **List** view, each displaying its customer, planned start and end dates, tags, open task count, and total task count.
2. Click **+ New** (Project Managers only) to create a project:
   * Enter the project **Name**, optional **Customer**, **Project Manager**, **Start Date**, **End Date**, **Tags**, **Color**, **Company**, and rich-text **Description**.
   * When saved without custom stages, ERPForAll automatically copies the template stages (**New**, **In Progress**, **Done**, and **Cancelled**, with the last two marked folded) so every project owns its own stage sequence independently.
3. Open **Project → Configuration → Stages** to adjust template stages (stages without a project) or customize a specific project's stages and sort order. Open **Project → Configuration → Tags** to manage unique project and task tags (such as *Design*, *Operations*, or *Customer Review*).
4. On any project form, click the **Tasks** smart button to inspect all tasks belonging to that project.

<a id="task-board-and-subtasks"></a>
## Managing Tasks, Stages, Statuses, and Subtasks

1. Open **Project → Tasks** (or **Project → My Tasks** to focus on assignments linked to your account) and switch between **Kanban**, **List**, **Form**, and **Calendar** views.
2. In **Kanban** view, select a project filter to view its task board grouped by that project's stages. Each stage column shows live status counters (**In Progress**, **Changes Requested**, **Approved**, **Done**, **Cancelled**) and quick actions (**Open column**, **Archive column records**, **Add card**).
3. Move a task to another stage using **Move to...** or by editing its **Stage** field:
   * ERPForAll records **Last Stage Update** automatically.
   * Moving an open task to a new stage resets its status back to **In Progress**, while **Done** and **Cancelled** tasks preserve their terminal status.
   * Every task belonging to a project must stay in one of that project's own stages; clearing the stage or picking a stage from another project is refused.
   * Moving a task to another project puts it in that project's first unfolded stage and clears its milestone, because a milestone belongs to one project. A milestone moves to another project only when none of its tasks stay behind.

![The Project Tasks Kanban board groups tasks by each project's workflow stages with live status counters and card actions.](../assets/user-manual/project/project-tasks-kanban.webp)

4. Open any task form (for example, *Draw the page wireframes*) to edit full details and manage **Subtasks**:
   * Set **Priority** (star icon for important tasks), **Assignees**, **Customer**, **Deadline**, **Tags**, **Stage**, **Status**, and **Description**.
   * Open the **Blocked By** tab to list the tasks that must finish first. While one of them is open, the card, the list and the form show a red **Blocked** mark, and the **Blocked** filter finds the task. The mark only informs: you can still move or finish the task.
   * Open the **Subtasks** tab to add child tasks. A new subtask without an explicit project automatically inherits its parent task's project and company, starts in that project's first unfolded stage, and inherits its customer from the parent task or project. Circular parent-child chains are blocked automatically.

![A task form combines stage, status, assignees, deadline, tags, chatter, and a dedicated Subtasks tab for breaking down deliverables.](../assets/user-manual/project/project-task-form.webp)

<a id="views-chatter-and-multi-company"></a>
## Deadline Calendar, Chatter, and Multi-Company Rules

* **Deadline Calendar**: Switch to the **Calendar** view from **Project → Tasks** to review upcoming task deadlines across days, weeks, or months.
* **Chatter & Activities**: Both projects and tasks include a chatter pane for team messages, followers, scheduled follow-up activities, file attachments, and automatic field-change history (tracking changes to project, stage, assignees, customer, priority, status, and deadline).
* **Restricted Projects**: A project whose **Visibility** is **Invited followers** opens only for its followers and for Project Managers. Add the person named as **Project Manager**, and everybody who updates its tasks, as followers. An assignee who does not follow the project can read the assigned task and log time on it, but not change it.
* **Multi-Company Visibility**:
  * A project or task with no **Company** set is visible across all companies.
  * A project with a **Company** set—and every task belonging to that project—is visible only within that company. Changing a project's company keeps all of its tasks synchronized to the same company.

<a id="troubleshooting"></a>
## Troubleshooting Project Workflows

* **Cannot Create or Delete a Project**: Verify your user holds the **Project / Manager** role under **Settings → Users & Companies → Users**. Users with **Project / User** can manage tasks and subtasks but cannot create or delete projects.
* **Stage Rejected When Saving a Task**: A task linked to a project must use a stage owned by that same project, and a standalone task without a project cannot have a stage. Confirm the project has at least one stage configured under **Project → Configuration → Stages**.
* **Project Menu Missing**: Confirm the `project` addon is installed and that your account belongs to at least **Project / User**.
