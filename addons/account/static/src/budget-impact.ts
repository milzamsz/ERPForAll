/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
import { registerClientAction, t, type ClientActionEnvironment } from "@erpforall/client";
import { tag } from "../../../analytic/static/src/dimension-controls.js";
import { relationId } from "../../../analytic/static/src/distribution.js";
import { decimalFormatter } from "./bill-dimensions.js";

function text(row: Record<string, unknown>, key: string): string {
  const value = row[key];
  if (typeof value !== "string") throw new Error(t("Invalid budget preview."));
  return value;
}

export async function budgetImpact(env: ClientActionEnvironment) {
  const id = relationId(env.action.params["move_id"]);
  if (!id) throw new Error(t("Select a saved bill or credit note."));
  const result = await env.rpc.call("account.move", "preview_budget_impact", { ids: [id] });
  if (!result || typeof result !== "object" || !("rows" in result) || !Array.isArray(result.rows))
    throw new Error(t("Invalid budget preview."));
  const format = decimalFormatter(env.editorLocale?.lang);
  const section = tag("section");
  section.className = "bill-journal-preview";
  const date = text(result, "accounting_date");
  section.append(tag("h2", t("Budget impact") + " · " + date));
  if (!result.rows.length) section.append(tag("p", t("No applicable budget for this draft.")));
  else section.append(tag("p", t("Posting checks current availability and permissions again.")));
  const decisions = new Map([
    ["pass", t("Pass")], ["warning", t("Warning")],
    ["blocked", t("Blocked")], ["override", t("Hard stop with override rights")],
  ]);
  for (const data of result.rows as unknown[]) {
    if (!data || typeof data !== "object") throw new Error(t("Invalid budget preview."));
    const row = data as Record<string, unknown>;
    const decision = decisions.get(text(row, "decision"));
    if (!decision) throw new Error(t("Invalid budget decision."));
    section.append(tag("h3", text(row, "label") + " · " + text(row, "from") + " – " + text(row, "to")));
    const scroll = tag("div");
    scroll.className = "bill-preview-scroll";
    scroll.tabIndex = 0;
    scroll.setAttribute("role", "region");
    scroll.setAttribute("aria-label", text(row, "label"));
    const table = tag("table");
    table.createCaption().textContent = text(row, "currency") + " · AVC · " + decision;
    const head = table.createTHead().insertRow();
    for (const label of ["Budget", "Current", "Change", "Projected"]) {
      const column = tag("th", t(label));
      column.scope = "col";
      head.append(column);
    }
    const body = table.createTBody();
    const amount = (key: string) => format(text(row, key));
    const line = (label: string, current: string, change: string, projected: string) => {
      const tr = body.insertRow();
      const heading = tag("th", t(label));
      heading.scope = "row";
      tr.append(heading);
      for (const value of [current, change, projected]) tr.insertCell().textContent = value;
    };
    line("Released", amount("released"), "—", amount("released"));
    line("Reserved", amount("reserved"), "—", amount("reserved"));
    line("PO commitments", amount("committed"), amount("commitment_change"), amount("projected_committed"));
    line("Actual spending", amount("actual"), amount("actual_change"), amount("projected_actual"));
    line("Utilization", amount("current_utilization"), amount("change"), amount("utilization"));
    line("Available", amount("current_available"), amount("availability_change"), amount("available"));
    scroll.append(table);
    section.append(scroll);
    if (row["check_commitments"] === false)
      section.append(tag("p", t("This profile checks actual spending only.")));
  }
  env.host.replaceChildren(section);
  return { dispose: () => section.remove() };
}

registerClientAction("account.budget_impact", { create: budgetImpact });
