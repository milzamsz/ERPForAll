---
schema: 1
id: user/hr-employees-and-org-chart
title: "Employee Directory, Profiles, Departments, and Org Chart"
description: "Browse the Employee Directory in Kanban and List views, maintain employee profiles and departments, navigate the interactive Organization Chart, and configure work locations and job positions."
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

# Employee Directory, Profiles, Departments, and Org Chart

The **Employees** application centralizes your company's workforce directory, organizational hierarchy, departments, job positions, and work locations while keeping sensitive HR and payroll data protected behind role-based permissions.

<a id="before-starting"></a>
## Prerequisites and HR Roles

* **Internal User**: Can browse **Employees → Directory** and **Departments** (public work contact details, job title, department, manager, and reporting hierarchy) without accessing private personal or contract details.
* **HR Officer (`HR User`)**: Opens **Employees → Management** to create and update employee records, manage resume entries, skills, contract versions, and view HR reports.
* **HR Administrator**: Configures employee types, work locations, working schedules, job positions, departure reasons, skill types, and resume sections.

<a id="employee-directory"></a>
## Browsing the Employee Directory (Kanban and List)

1. Open **Employees** from the app switcher and select **Directory** (or **Management** for HR officers).
2. Switch between **Kanban** view (visual cards with employee portraits, job titles, departments, work email, and tags) and **List** view (tabular directory for quick sorting and filtering).
3. Use the search bar to filter employees by name, department, job title, manager, or work location.

![The Employee Directory Kanban displays every team member's portrait, job title, department, and work contact details.](../assets/user-manual/hr/employee-directory-kanban.webp)

<a id="profiles-and-org-chart"></a>
## Maintaining Employee Profiles and the Interactive Org Chart

1. Click any employee card—or click **New** under **Employees → Management**—to open the Employee Profile form.
2. Fill core work information on the **Work** tab:
   * **Company**, **Department**, **Job Position / Job Title**, **Work Email**, **Work Phone**, and **Work Location**.
   * **Manager** and **Coach**: Choosing a **Department** automatically populates the department's manager as the employee's default manager and updates the organizational hierarchy immediately.
   * **Working Schedule** and **Employee Type** (Full-time, Part-time, Contractor, Intern).
3. Use the **Interactive Organization Chart** on the right side of the **Work** tab to inspect reporting lines (superior → current employee → direct reports with headcount badges) and click any colleague in the chart to jump straight to their profile.
4. Use the top smart buttons (**History** and **Team**) to inspect contract history or view the manager's direct reports.
5. HR Officers also manage private tabs—**Payroll**, **Personal** (home address, emergency contact, ID/passport), **End of Collaboration** (offboarding & departure reason), and **Settings** (linked ERP user account).

![An Employee Profile combines Work details, smart buttons for History and Team, and an Interactive Organization Chart showing managers and direct reports.](../assets/user-manual/hr/employee-org-chart.webp)

<a id="departments-and-configuration"></a>
## Configuring Departments, Job Positions, and Work Locations

* **Departments** (**Employees → Departments**): Build a multi-level department tree (for example, *Management → Engineering*, *Finance*, *Operations*) with an assigned department manager for each unit.
* **Configuration** (**Employees → More → Configuration**):
  * **Employee**: Maintain *Employee Types*, *Work Locations* (Head Office, Branch, Remote), *Departure Reasons*, and *Tags*.
  * **Time Management**: Define *Working Schedules* (standard weekly working hours).
  * **Recruitment**: Maintain standardized *Job Positions*.

<a id="troubleshooting"></a>
## Troubleshooting Employee Records

* **Private Tabs Not Visible**: Only users in the **HR Officer** or **HR Administrator** group can view **Personal**, **Payroll**, and **End of Collaboration** tabs; standard employees use **Directory** for public work information.
* **Manager Did Not Populate Automatically**: Check that the selected **Department** has a **Manager** assigned under **Employees → Departments**, or pick the **Manager** manually on the **Work** tab.
