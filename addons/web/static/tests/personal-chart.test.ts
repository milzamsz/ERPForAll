/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { auditComponent } from "../../../../web/testing/axe.js";
import { decodePivotFields } from "../src/client/pivot.js";
import type { View } from "../src/client/metadata.js";
import { setClientLanguage, t } from "../src/client/translate.js";
import { editPersonalChart, mountPersonalChart, type PersonalChartSource } from "../src/client/personal-chart.js";
import { chartFromView, readChart, recommend } from "../src/client/personal-chart-data.js";
import { filterRecords, gated, recorder, records } from "./pivot-fixture.js";

const catalogue = decodePivotFields({
  state: { string: "State", type: "selection", groupable: true, selection: [["draft", "Draft"], ["done", "Done"]] },
  published: { string: "Published", type: "date", groupable: true },
  author_id: { string: "Author", type: "many2one", groupable: true },
  currency_id: { string: "Currency", type: "many2one", groupable: true },
  size: { string: "Size", type: "integer", aggregator: "sum", groupable: true },
  weight: { string: "Weight", type: "float", aggregator: "sum", groupable: false }
});
const make = (props: Partial<PersonalChartSource> = {}) => {
  const { requests, call } = recorder();
  const view: View = { type: "list", nodes: [], fields: [], mode: "record" };
  const source: PersonalChartSource = {
    catalogue, view, route: {}, context: {}, limits: { maxCells: 100, maxOpen: 10, maxGroups: 50 },
    domain: [], call, locale: { decimal_point: ".", thousands_sep: ",", grouping: [3, 0] }, ...props
  };
  return { source, requests };
};
const pivot: View = { type: "pivot", mode: "record", fields: [], nodes: [
  { kind: "pivot", displayQuantity: true, defaultOrder: null, disableLinking: false, children: [] }
] };
const graph: View = { type: "graph", mode: "record", fields: [], nodes: [
  { kind: "graph", mode: "bar", stacked: false, cumulated: false, order: null, disableLinking: true, children: [] }
] };
const host = () => document.body.appendChild(document.createElement("div"));
const control = (name: string): HTMLButtonElement => [...document.querySelectorAll("button")].find(b => b.textContent === name)!;
function set(name: string, value: string): void {
  const label = [...document.querySelectorAll("label")].find(l => l.firstElementChild?.textContent === name)!;
  const field = label.querySelector("select,input")!;
  (field as HTMLInputElement).value = value;
  field.dispatchEvent(new Event(field instanceof HTMLSelectElement ? "change" : "input"));
}
beforeEach(() => {
  Object.defineProperty(HTMLDialogElement.prototype, "showModal", { configurable: true, value(this: HTMLDialogElement) { this.open = true; } });
  Object.defineProperty(HTMLDialogElement.prototype, "close", { configurable: true, value(this: HTMLDialogElement) { this.open = false; } });
});
afterEach(() => { setClientLanguage("en_US"); document.body.replaceChildren(); vi.unstubAllGlobals(); vi.restoreAllMocks(); });

test("a filtered pivot becomes a two-axis combo from one leaf read, retaining detail dimensions and its complete source route", async () => {
  const route = { pivot_rows: "published:month,state", pivot_cols: "author_id", pivot_measures: "size,weight", pivot_open: '{"r":[],"c":[]}' };
  const original = { ...route };
  const domain = ["|", ["state", "=", "draft"], ["name", "=", "Beta"]];
  const { source, requests } = make({ view: pivot, route, domain, open: vi.fn() });
  const chart = chartFromView(source);
  expect(chart.groups).toEqual(["published:month", "state"]);
  expect(chart.details).toEqual(["author_id"]);
  expect(chart.series.map(s => [s.axis, s.kind])).toEqual([["left", "bar"], ["right", "line"]]);
  const root = host(), dispose = await mountPersonalChart(root, source, chart);
  expect(requests).toEqual([{ groupingSets: [chart.groups], aggregates: ["__count", "size:sum", "weight:sum"], domain }]);
  expect(root.querySelectorAll(".pc-area rect")).toHaveLength(4);
  expect(root.querySelectorAll(".pc-area circle")).toHaveLength(4);
  const point = root.querySelector(".pc-area circle")!;
  point.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter" }));
  const [query, labels, details] = vi.mocked(source.open!).mock.calls[0]!;
  expect(filterRecords(query, records).map(r => r.id)).toEqual([1]);
  expect(labels).toEqual(["Weight · Draft", "January 2026"]);
  expect(details).toEqual(["author_id"]);
  expect(route).toEqual(original);
  expect((await auditComponent(root)).violations.map(v => v.id)).toEqual([]);
  dispose();
  point.dispatchEvent(new MouseEvent("click"));
  expect(source.open).toHaveBeenCalledTimes(1);
  expect(root.childElementCount).toBe(0);
});

test("a list needs no graph arch, uses natural categories and time intervals, and recommends separate charts without dropping series", async () => {
  const { source } = make({ route: { search_groupby: '["state"]' } });
  expect(chartFromView(source).series[0]?.kind).toBe("bar");
  const temporal = chartFromView({ ...source, groupBy: ["published:quarter"] });
  expect(temporal.series[0]?.kind).toBe("line");
  const all = chartFromView({ ...source, route: {}, view: pivot, context: { pivot_measures: ["weight", "size", "__count"], pivot_row_groupby: ["published:month"] } });
  expect(all.mode).toBe("split");
  expect((await readChart(source, all)).map(p => p.title)).toEqual(["Weight", "Size", "Count"]);
  const totals = recommend(source, { ...all, groups: [] }).chart;
  expect(totals.mode).toBe("kpi");
  const root = host(), dispose = await mountPersonalChart(root, source, totals);
  expect([...root.querySelectorAll(".pc-totals strong")].map(node => node.textContent)).toEqual(["1,237.75", "1,525", "5"]);
  dispose();
});

test("graph mode and ordering survive, non-linkable charts never open records, and negative slices fail explicitly", async () => {
  const { source } = make({ view: graph, route: { graph_mode: "pie", graph_groupby: "state", graph_order: "desc", graph_measure: "size" }, open: vi.fn() });
  const chart = chartFromView(source);
  const root = host(), dispose = await mountPersonalChart(root, source, chart);
  expect(root.querySelector(".pc-pie path title")!.textContent).toContain("Done · 1,505");
  expect(root.querySelectorAll("[role=button],button")).toHaveLength(0);
  expect((await auditComponent(root)).violations.map(v => v.id)).toEqual([]);
  dispose();
  const { call } = recorder([{ ...records[0]!, size: -1 }]);
  await expect(readChart({ ...source, call }, chart)).rejects.toThrow(/negative/);
});

test("monetary totals are partitioned by currency ID, with missing or unknown currency refused", async () => {
  const currency = (id: number, name: string, value: number) => ({
    currency_id: [id, name], "weight:sum": value, __count: 1, __extra_domain: [["currency_id", "=", id]]
  });
  const call = vi.fn(async () => [[currency(1, "IDR", 12000), currency(2, "USD", 1)]]);
  const { source } = make({ call, view: pivot, route: { pivot_measures: "weight" }, units: new Map([["weight", "currency_id"]]) });
  const chart = chartFromView(source);
  const plots = await readChart(source, chart);
  expect(call).toHaveBeenCalledWith({ groupingSets: [["currency_id"]], aggregates: ["__count", "weight:sum"], domain: [] });
  expect(plots.map(p => [p.title, p.lines[0]?.points[0]?.display])).toEqual([["IDR", "12,000.00"], ["USD", "1.00"]]);
  await expect(readChart({ ...source, units: new Map([["weight", null]]) }, chart)).rejects.toThrow("without its unit field");
  await expect(readChart({ ...source, call: async () => [[{ ...currency(1, "IDR", 3), currency_id: false }]] }, chart)).rejects.toThrow("no Currency");
});

test("forged presentation, unavailable measures, excess cardinality and unsafe values cannot turn into a misleading chart", async () => {
  const { source, requests } = make({ view: pivot, route: { pivot_measures: "size", pivot_rows: "state" } });
  const chart = chartFromView(source), series = chart.series[0]!;
  for (const options of [{ color: "url(unsafe)" }, { measure: "secret" }, { digits: 8 }, { label: "x".repeat(81) }, { domain: [] }]) {
    await expect(readChart(source, { ...chart, series: [{ ...series, ...options }] })).rejects.toThrow();
  }
  expect(requests).toHaveLength(0);
  await expect(readChart({ ...source, limits: { ...source.limits, maxGroups: 1 } }, chart)).rejects.toThrow(/more than 1/);
  await expect(readChart({ ...source, limits: { ...source.limits, maxCells: 1 } }, chart)).rejects.toThrow("Too many chart values");
  for (const size of [Number.MAX_SAFE_INTEGER + 1, Infinity, 0.5]) {
    await expect(readChart({ ...source, call: recorder([{ ...records[0]!, size }]).call }, chart)).rejects.toThrow();
  }
});

test("resize reuses the current read and an empty selection never reuses old figures", async () => {
  let paint!: () => void;
  const disconnect = vi.fn();
  vi.stubGlobal("ResizeObserver", class {
    constructor(private readonly resize: (records: {target: HTMLElement}[]) => void) {}
    observe(target: HTMLElement) { paint = () => this.resize([{ target }]); }
    disconnect = disconnect;
  });
  const { source, requests } = make({ view: pivot, route: { pivot_rows: "published:month", pivot_measures: "weight,size" } });
  const root = host(), chart = chartFromView(source);
  const dispose = await mountPersonalChart(root, source, chart);
  const area = root.querySelector(".pc-area")!;
  for (const width of [700, 288, 218]) {
    Object.defineProperty(area, "clientWidth", { configurable: true, value: width });
    paint();
    expect(area.querySelector("svg")?.getAttribute("width")).toBe(String(width));
  }
  expect(requests).toHaveLength(1);
  dispose();
  expect(disconnect).toHaveBeenCalledTimes(1);
  const empty = await mountPersonalChart(root, { ...source, domain: [["name", "=", "Missing"]] }, chart);
  expect(root.textContent).toContain("No values");
  empty();
});

test("interactive preview reuses data for styles, blocks invalid dimensions and applies only a valid private draft", async () => {
  const { source, requests } = make({ groupBy: ["state"] });
  const original = chartFromView(source), pending = editPersonalChart(source, original);
  await vi.waitFor(() => expect(control("Apply chart").disabled).toBe(false));
  control("Preview").click();
  expect(document.activeElement).toBe(document.querySelector(".pc-pane"));
  set("Presentation", "kpi");
  await vi.waitFor(() => expect(document.querySelector("[role=alert]")?.textContent).toContain("Remove the grouping"));
  expect(control("Apply chart").disabled).toBe(true);
  set("Presentation", "plot");
  set("Color", "#abcdef"); set("Label", "Records"); set("Legend", "top");
  await vi.waitFor(() => expect(control("Apply chart").disabled).toBe(false));
  expect(document.querySelector(".pc-preview .pc-area rect")?.getAttribute("fill")).toBe("#abcdef");
  expect(requests).toHaveLength(1);
  control("Apply chart").click();
  const saved = await pending;
  expect(saved?.series[0]).toMatchObject({ label: "Records", color: "#abcdef" });
  expect(saved?.legend).toBe("top");
  expect(original).toEqual(chartFromView(source));
  const cancelled = editPersonalChart(source, saved);
  set("Label", "Never saved"); control("Cancel").click();
  await expect(cancelled).resolves.toBeUndefined();
  expect(saved?.series[0]?.label).toBe("Records");
});

test("adding and reordering measures keeps labels and colours when applying recommendations", async () => {
  const { source } = make({ groupBy: ["state"] });
  const pending = editPersonalChart(source);
  control("Add series").click();
  set("Label", "Documents"); set("Color", "#ad5342");
  control("Use recommendation").click();
  control("Move down").click();
  await vi.waitFor(() => expect(control("Apply chart").disabled).toBe(false));
  expect((await auditComponent(document.querySelector("dialog")!)).violations.map(v => v.id)).toEqual([]);
  control("Apply chart").click();
  const saved = await pending;
  expect(saved?.series).toMatchObject([
    { measure: "size", kind: "line", axis: "right" },
    { measure: "__count", label: "Documents", color: "#ad5342", kind: "bar", axis: "left" }
  ]);
});

test("the editor, dashboard commands and grouped values follow the user's language and numeric settings", async () => {
  setClientLanguage("id_ID");
  const { source } = make({ view: pivot, route: { pivot_measures: "weight" },
    locale: { decimal_point: ",", thousands_sep: ".", grouping: [3, 0] } });
  const pending = editPersonalChart(source);
  expect(t("Add to My Dashboard")).toBe("Tambahkan ke Dasbor Saya");
  expect(t("Save dashboard layout")).toBe("Simpan tata letak");
  await vi.waitFor(() => expect(control("Terapkan grafik").disabled).toBe(false));
  expect(document.querySelector(".pc-preview")!.textContent).toContain("1.237,75");
  expect(document.querySelector(".pc-hint")!.textContent).toContain("Tampilkan total tiap ukuran.");
  control("Batal").click();
  await expect(pending).resolves.toBeUndefined();
});

test("a failed preview retries and late reads after a dimension change or cancellation cannot replace the current preview", async () => {
  const server = gated(() => records);
  const { source } = make({ groupBy: ["state"], call: vi.fn(server.call).mockRejectedValueOnce(new Error("try again")) });
  const pending = editPersonalChart(source);
  await vi.waitFor(() => expect(document.querySelector("[role=alert]")?.textContent).toBe("try again"));
  control("Retry").click();
  set("Category", "author_id");
  server.release(1);
  await vi.waitFor(() => expect(document.querySelector(".pc-preview")?.textContent).toContain("Ada"));
  server.release(0);
  await new Promise(resolve => setTimeout(resolve, 0));
  expect(document.querySelector(".pc-preview")?.textContent).toContain("Ada");
  set("Category", "published:month");
  control("Cancel").click(); server.release(2);
  await expect(pending).resolves.toBeUndefined();
  expect(document.querySelector("dialog")).toBeNull();
});
