/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
import { t } from "./conversation-i18n.js";

type Suggestion = readonly [label: string, draft: string];
interface Topic { title: string; items: readonly Suggestion[] }

// Only allowlisted topics and an ISO period enter the draft. Never interpolate a
// record title, filter, table cell, or an arbitrary action label into a prompt.
const reports = new Map<string, () => readonly Suggestion[]>([
  ["Cash Flow Statement", () => [
    [t("Trace changes in cash"), t("Reconcile the opening cash balance, net cash flows and closing cash balance.")],
    [t("Check unclassified cash flows"), t("Find unclassified cash flows and explain how to check the offsetting accounts.")],
  ]],
  ["Balance Sheet", () => [
    [t("Check the balance sheet"), t("Compare assets with liabilities plus equity and investigate any difference.")],
    [t("Explain changes in working capital"), t("Compare current assets and current liabilities with the end of the previous period.")],
  ]],
  ["Deferral Balances", () => [
    [t("Review outstanding balances"), t("Reconcile the original amount, recognized amount and remaining balance for each type of deferral.")],
    [t("Find overdue schedules"), t("Find recognition periods that are past due and have not been posted.")],
  ]],
]);
const modules = new Map<string, () => Topic>([
  ["account", () => ({ title: t("Finance"), items: [
    [t("Overdue receivables"), t("Group open receivables by age and show how each amount was calculated.")],
    [t("Changes in expenses"), t("Compare expenses by account over the last two months and identify verifiable causes.")],
  ] })],
  ["crm", () => ({ title: "CRM", items: [
    [t("Opportunities without follow-up"), t("Find open opportunities with no next activity and suggest which to follow up first.")],
    [t("Conversion by stage"), t("Show conversion rates by stage this quarter and explain the denominators.")],
  ] })],
  ["sale", () => ({ title: t("Sales"), items: [
    [t("Monthly sales trends"), t("Chart confirmed sales by month for the current year.")],
    [t("Orders to invoice"), t("Group orders ready for invoicing by order age.")],
  ] })],
  ["stock", () => ({ title: t("Inventory"), items: [
    [t("Stockout risk"), t("Find products below minimum stock and check scheduled receipts.")],
    [t("Late deliveries"), t("Summarize overdue deliveries by warehouse.")],
  ] })],
  ["project", () => ({ title: t("Projects"), items: [
    [t("Upcoming deadlines"), t("Summarize open work due in the next seven days.")],
    [t("Blocked tasks"), t("Group blocked tasks by project and identify their dependencies.")],
  ] })],
  ["hr", () => ({ title: t("HR"), items: [
    [t("Recruitment progress"), t("Summarize active applications by stage without identifying applicants.")],
    [t("Onboarding progress"), t("Summarize overdue onboarding tasks by department without naming individuals.")],
  ] })],
  ["helpdesk", () => ({ title: "Helpdesk", items: [
    [t("Priority tickets"), t("Group open tickets by priority and age without including conversation content.")],
    [t("Team workload"), t("Compare incoming and resolved tickets by team this week.")],
  ] })],
]);

export function suggestions(model?: string): Topic {
  const screen = document.querySelector<HTMLElement>(".report-screen");
  const name = screen?.querySelector(".report-table")?.getAttribute("aria-label") ?? "";
  const items = reports.get(name)?.();
  const period = screen?.dataset["reportPeriod"];
  if (items && period && /^(?:\d{4}-\d{2}-\d{2}\/)?\d{4}-\d{2}-\d{2}$/.test(period)) {
    const title = name + " · " + period.replace("/", " – ");
    return { title, items: items.map(([label, draft]) =>
      [label, title + ". " + draft + " " + t("Link to sources I can open. If data is unavailable, explain the limitations.")]) };
  }
  if (screen) return { title: t("Reports"), items: [
    [t("Reconciliation steps"), t("Help me plan the reconciliation. Ask me first about company scope, reports and dates.")],
  ] };
  return modules.get(model?.split(".")[0] ?? "")?.() ?? { title: t("Start here"), items: [
    [t("Activity summary"), t("Summarize my activities due today and include the sources.")],
    [t("Create an analysis"), t("Help me choose metrics and charts. Ask about my goals and reporting period first.")],
  ] };
}
