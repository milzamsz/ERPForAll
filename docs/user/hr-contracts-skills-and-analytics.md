---
schema: 1
id: user/hr-contracts-skills-and-analytics
title: "Employment Contracts, Skills, Resumes, and HR Analytics"
description: "Track versioned employment contracts, record employee resumes, skills, and certifications, and analyze workforce metrics using Headcount Analysis, Contract History, and Skills Inventory."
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

# Employment Contracts, Skills, Resumes, and HR Analytics

HR teams use **Resume & Skills**, **Contract History**, and **HR Reporting** inside the **Employees** app to track employee qualifications, maintain versioned employment terms over time, and monitor company-wide headcount and contract statuses.

<a id="resume-and-skills"></a>
## Tracking Employee Resumes, Skills, and Certifications

1. Open an employee profile under **Employees → Management** and switch to the **Resume** tab:
   * **Resume**: Record chronological career milestones grouped by **Resume Sections** (configured under **Employees → More → Configuration → Resume Sections**, such as *Experience*, *Education*, or *Internal Milestones*), with start/end dates and descriptions.
   * **Skills & Certifications**: Assign structured skills grouped by **Skill Types** (**Configuration → Skill Types**, such as *Languages*, *Technical*, or *Certifications*) together with proficiency levels and validity dates.
2. To review or batch-maintain entries across the entire organization, open **Employees → More → Learning → Resume Entries** and **Employees → More → Learning → Skills & Certifications**.

![The Resume tab displays chronological career milestones alongside structured Skills & Certifications proficiency bars.](../assets/user-manual/hr/employee-resume-skills.webp)

![Skills & Certifications gives HR officers a company-wide register of employee competencies and certification levels.](../assets/user-manual/hr/skills-certifications.webp)

<a id="contracts-and-versions"></a>
## Managing Employment Contracts and Version History

ERPForAll tracks employment terms using versioned history records so promotions, department transfers, salary adjustments, and contract renewals remain fully auditable:

1. From any employee profile, click the **History** smart button (for example, `2 History`) to view every dated employment/contract version for that employee.
2. Open **Employees → More → Reporting → Contract History** to inspect contracts across all employees—including employee name, department, job position, effective start/end dates, working schedule, wage/terms, and contract status.
3. When an employee receives a promotion or renewal, create a new dated version rather than overwriting historical dates so prior periods remain accurate for HR and payroll audits.

**Contract History** decides the terms. The **Payroll** tab of an employee shows the **Current Contract**: the one in force today, else the next one, else the last one. Change the wage or the dates on the contract, or add a new contract from the day they change; payroll pays only these contracts. For an employee without a contract the tab has its own wage and dates, for example for terms agreed before the first day. They are not paid.

![Contract History provides a centralized view of versioned employment contracts, effective dates, departments, and statuses.](../assets/user-manual/hr/contract-history.webp)

<a id="hr-analytics"></a>
## Analyzing Workforce Data (Headcount & Skills Inventory)

Open **Employees → More → Reporting** to monitor workforce KPIs:

* **Headcount Analysis**: Interactive report breaking down active headcount across departments, job positions, work locations, managers, and employee types—updating immediately as new staff join or depart.
* **Contract History**: Monitors active, upcoming, and expiring contracts to prevent missed renewals.
* **Skills Inventory**: Helps managers and HR locate certified or specialized employees across departments for project staffing and compliance audits.

![Headcount Analysis tracks active employees across departments, managers, and organizational units in real time.](../assets/user-manual/hr/headcount-analysis.webp)

<a id="troubleshooting"></a>
## Troubleshooting HR Records & Reports

* **Missing Skill Types or Resume Sections**: Before recording skills or resume milestones on a fresh database, have an HR Administrator define entries under **Employees → More → Configuration → Skill Types** and **Resume Sections**.
* **New Employee Missing from Headcount**: Confirm that the employee record is saved under the active company shown in the top-right company switcher and is not archived.
