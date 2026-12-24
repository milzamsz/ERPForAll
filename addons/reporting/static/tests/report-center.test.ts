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
  expect(host.querySelector(".rc-company")?.textContent).toBe("Beta");
  expect(host.querySelectorAll("details")).toHaveLength(1);
  expect(host.querySelector("details")!.open).toBe(false);
  host.querySelector("summary")!.click();
  expect(host.querySelector("details")!.open).toBe(true);
  expect(host.querySelector("details")!.textContent).toContain("Stored balances");
  expect(host.textContent).not.toContain("Last refresh · Unknown");
  expect(host.querySelector<HTMLSelectElement>("article:last-child select")!.disabled).toBe(true);
  host.querySelector<HTMLButtonElement>('[data-scope="current"]')!.click();
  expect(host.querySelector('[role="status"]')!.textContent).toBe("1 report");
  expect(host.querySelector("article:not([hidden]) h2")!.textContent).toBe("Custom");
  host.querySelector<HTMLButtonElement>('[data-scope="guided"]')!.click();
  expect(host.querySelector("article:not([hidden]) h2")!.textContent).toContain(row.name);
  expect(r.calls).toHaveLength(1);
  expect(host.querySelectorAll("article:last-child option")).toHaveLength(1);
  host.querySelector("input")!.value = "available";
  const area = host.querySelector("form select") as HTMLSelectElement;
  area.value = "Budgeting";
  area.dispatchEvent(new Event("change"));
  await settle();
  expect(r.calls.at(-1)?.args).toMatchObject({ area: "Budgeting", query: "available" });
  expect(host.textContent).not.toContain("Custom");
  const period = host.querySelector<HTMLSelectElement>("article select")!;
  period.value = "last_year";
  period.dispatchEvent(new Event("change"));
  host.querySelector("article button")!.dispatchEvent(new Event("click"));
  await settle();
  expect(r.open).toHaveBeenCalledWith(expect.objectContaining({ tag: "reporting.report",
    params: { report: 17, options: { report: 17, companies: [2], date: { preset: "last_year" } } } }));
  const saved = handle.captureState!();
  handle.dispose();
  const back = await clientActions.get("reporting.center").create({ ...r.env, restored: saved });
  expect(r.calls.at(-1)?.args).toMatchObject({ area: "Budgeting", query: "available" });
  expect(host.querySelector<HTMLSelectElement>("article select")!.value).toBe("last_year");
  expect(host.querySelector('[aria-pressed="true"]')!.textContent).toBe("With guides");
  expect(r.errors).toEqual([]);
  back.dispose();
  r.dispose();
});

const balances = { id: 3, name: "Open balances", current_only: true, periods: ["today"], default_period: "today", guide: null, last_refresh: null };
const available = { company_id: 1, areas: [], reports: [balances] };

test("Report Center clears empty results and drops periods and areas no longer offered", async () => {
  const r = rig({ discover_reports: args => args["query"] || args["area"] ? { ...available, reports: [] } : available },
    {}, { query: "unused", area: "Old area", periods: { 3: "last_year" } });
  const handle = await clientActions.get("reporting.center").create(r.env);
  const host = r.env.host;
  expect(r.calls.at(-1)?.args).toMatchObject({ area: "", query: "unused" });
  expect(host.querySelector<HTMLElement>(".rc-empty")!.hidden).toBe(false);
  host.querySelector<HTMLButtonElement>(".rc-empty button")!.click();
  await settle();
  expect(r.calls.at(-1)?.args).toMatchObject({ query: "", area: "" });
  expect(host.querySelector<HTMLElement>(".rc-empty")!.hidden).toBe(true);
  expect(host.querySelector<HTMLSelectElement>("article select")!.value).toBe("today");
  expect(document.activeElement).toBe(host.querySelector("input"));
  expect(r.errors).toEqual([]);
  handle.dispose();
  r.dispose();
});

test("an older search response cannot replace newer Report Center results", async () => {
  let finish!: (response: unknown) => void;
  const waiting = new Promise(resolve => { finish = resolve; });
  const r = rig({ discover_reports: args => args["query"] === "old" ? waiting : available }, {});
  const handle = await clientActions.get("reporting.center").create(r.env);
  const host = r.env.host;
  for (const term of ["old", "open"]) {
    host.querySelector("input")!.value = term;
    host.querySelector("form")!.dispatchEvent(new Event("submit"));
  }
  await settle();
  finish({ ...available, reports: [] });
  await settle();
  expect(host.querySelector("article h2")?.textContent).toBe("Open balances");
  expect(host.querySelector('[aria-busy="true"]')).toBeNull();
  expect(r.errors).toEqual([]);
  handle.dispose();
  r.dispose();
});
