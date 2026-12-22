/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
import { expect, test } from "vitest";
import { clientActions } from "../../../web/static/src/client/registry.js";
import "../src/client.js";
import { rig, settle } from "./support.js";

test("Report Center uses the permitted discovery response and opens its ID, current company and selected period", async () => {
  const guide = {
    area: "Budgeting", roles: ["Budget controller"], description: "Budget availability",
    dates: "Whole overlapping lines", questions: ["How much is available?"], dimensions: ["Budget"],
    metrics: [{ name: "Available", label: "available", definition: "After commitments.", unit: "Company currency", drill: "Budget line" }],
    source: "Budget lines", freshness: "Stored balances"
  };
  const row = { id: 17, name: "Budget Availability Control", current_only: false, default_period: "this_year",
    periods: ["this_year", "last_year"], last_refresh: null, guide };
  const r = rig({ discover_reports: args => ({ company_id: 2, areas: ["Budgeting"], reports: args["area"] ? [row] : [row,
    { ...row, id: 19, name: "Custom", guide: null, current_only: true, periods: ["today"], default_period: "today" }] }) }, {});
  const handle = await clientActions.get("reporting.center").create(r.env);
  const host = r.env.host;
  expect(host.textContent).toContain("After commitments.");
  expect(host.textContent).toContain("Last refresh · Unknown");
  expect(host.textContent).toContain("No report guide");
  expect(host.querySelectorAll("article:last-child option")).toHaveLength(1);
  host.querySelector("input")!.value = "available";
  const area = host.querySelector("form select") as HTMLSelectElement;
  area.value = "Budgeting";
  area.dispatchEvent(new Event("change"));
  await settle();
  expect(r.calls.at(-1)?.args).toMatchObject({ area: "Budgeting", query: "available" });
  expect(host.textContent).not.toContain("Custom");
  (host.querySelector("article select") as HTMLSelectElement).value = "last_year";
  host.querySelector("article button")!.dispatchEvent(new Event("click"));
  await settle();
  expect(r.open).toHaveBeenCalledWith(expect.objectContaining({ tag: "reporting.report",
    params: { report: 17, options: { report: 17, companies: [2], date: { preset: "last_year" } } } }));
  expect(r.errors).toEqual([]);
  handle.dispose();
  r.dispose();
});
