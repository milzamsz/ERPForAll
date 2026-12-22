/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
import { expect, test, vi } from "vitest";
import { setClientLanguage } from "../../../web/static/src/client/translate.js";
import {
  disposeSurfaceTree, registerSurfaceComponent, renderSurface, surfaceComponentKeys,
  updateSurface, validateSurface, type SurfaceArtifact,
} from "../src/surface.js";

const spec = {title: "Orders", model: "sale.order", domain: [["active","=",true]],
  groupby: ["currency_id"], aggregates: ["amount_total:sum"], order: "", limit: 10};
const row = {currency_id: [2, "USD"], "amount_total:sum": "1234567890123456.90", __extra_domain: [["currency_id","=",2]]};
const grouped = {source_model: spec.model, source_domain: spec.domain, dimensions: spec.groupby,
  records: [row], series: [{label: "USD", value: 1234567890123456.9}], truncated: true};
const table = {id: "root", component: "Table", panel: 0};

function answer(components: unknown[], panels: unknown[] = [], data: SurfaceArtifact["data"] = []): SurfaceArtifact {
  return {title: "Analysis", data, definition: JSON.stringify({surface: {
    version: "1.0", catalogId: "urn:erpforall:assistant:1", components, panels,
  }})};
}

test("rejects unsupported versions, types, properties, broken trees, embedded code and unbound sources", () => {
  const good = answer([table], [spec], [grouped]);
  const invalid = [
    {...good, definition: good.definition.replace("1.0", "2.0")},
    {...good, definition: good.definition.replace("assistant:1", "external:1")},
    {...good, data: [{...grouped, source_model: "purchase.order"}]},
    answer([table]), answer([{id: "root", component: "Iframe"}]),
    answer([{id: "root", component: "Divider", "@metadata": {key: "extra"}}]),
    answer([{id: "root", component: "Divider"}, {id: "root", component: "Divider"}]),
    answer([{id: "root", component: "Text", text: "<b>unsafe</b>"}]),
    answer([{id: "root", component: "Text", text: {"@path": "/properties"}}]),
    answer([{id: "root", component: "ActionForm", name: "sale.confirm", args: {ids: [1]}}]),
    answer([{id: "root", component: "Column", children: ["absent"]}]),
    answer([{id: "root", component: "Row", children: ["root"]}]),
    answer([{id: "root", component: "Tabs", children: ["a"], labels: []}, {id: "a", component: "Divider"}]),
    answer([{id: "root", component: "Row", children: ["a", "a"]}, {id: "a", component: "Divider"}]),
    answer([{id: "root", component: "Badge", text: "ok"}, {id: "unused", component: "Divider"}]),
    answer([{id: "root", component: "Addon", key: "unknown.card"}]),
    answer([{id: "root", component: "Artifact", index: 0}]),
  ];
  for (const item of invalid) expect(() => validateSurface(item)).toThrow("Invalid or unsupported");
});

test("the 64-component limit counts the root and follows only child references", () => {
  const leaves = Array.from({length: 62}, (_, i) => ({id: "item" + i, component: "Divider"}));
  const children = ["group", ...leaves.map(leaf => leaf.id)];
  const root = {id: "root", component: "Tabs", children, labels: children.map(id => "Tab " + id)};
  expect(() => validateSurface(answer([root, {id: "group", component: "Divider"}, ...leaves]))).not.toThrow();
  const group = {id: "group", component: "Grid", children: ["extra"]};
  expect(() => validateSurface(answer([root, group, ...leaves, {id: "extra", component: "Divider"}])))
    .toThrow("Invalid or unsupported");
});

test("the eight-level layout budget includes the root", () => {
  const chain = (depth: number) => answer(Array.from({length: depth}, (_, index) => {
    const id = index === 0 ? "root" : "part" + index;
    return index + 1 === depth ? {id, component:"Divider"} :
      {id, component:"Column", children:["part" + (index + 1)]};
  }));
  expect(() => validateSurface(chain(8))).not.toThrow();
  expect(() => validateSurface(chain(9))).toThrow("Invalid or unsupported");
});

test("chat and Canvas share tabs, stepper and revision state but retain unique ARIA references", () => {
  const tree = [
    {id:"root", component:"Card", children:["step"]},
    {id:"step", component:"Stepper", children:["intro","details"], labels:["Scope","Details"]},
    {id:"intro", component:"Text", text:"Draft"},
    {id:"details", component:"Tabs", children:["warning","badge"], labels:["Caution","Stage"]},
    {id:"warning", component:"Alert", text:"Review"},
    {id:"badge", component:"Badge", text:"Open"},
  ];
  const artifact = {...answer(tree), revision: 1};
  const first = renderSurface(artifact, {company:1}), second = renderSurface(artifact, {company:1});
  expect(() => renderSurface(artifact, {company:2})).toThrow("company");
  const progress = second.querySelector<HTMLElement>(".ai-surface-progress")!;
  expect(progress.style.getPropertyValue("--step-progress")).toBe("50%");
  first.querySelector<HTMLButtonElement>(".ai-surface-progress button:last-child")!.click();
  expect(progress.style.getPropertyValue("--step-progress")).toBe("100%");
  expect(second.querySelector(".ai-surface-progress")!.textContent).toContain("Step 2 of 2");
  const tab = first.querySelector<HTMLElement>("[role=tab]")!;
  expect(tab.id).not.toEqual(second.querySelector("[role=tab]")!.id);
  tab.dispatchEvent(new KeyboardEvent("keydown", {key: "ArrowRight", bubbles: true}));
  expect(second.querySelector("[aria-selected=true]")!.textContent).toBe("Stage");
  const next = {...answer([...tree.slice(0, -1), {id:"badge", component:"Badge", text:"Closed"}]), revision: 2};
  updateSurface(artifact, next);
  for (const mount of [first, second]) {
    expect(mount.querySelector("[aria-selected=true]")!.textContent).toBe("Stage");
    expect(mount.querySelector(".ai-surface-badge")!.textContent).toBe("Closed");
  }
  expect(() => updateSurface(artifact, next)).toThrow("out of date");
  expect(() => updateSurface(artifact, answer([{id:"root",component:"ActionForm",name:"sale.confirm"}]))).toThrow("action form");
  first.dispose(); second.dispose();
});

test("a companion count cannot replace rupiah on the graph and integer axes have no fractions", () => {
  const key = "amount_total:sum", count = "id:count";
  const panel = {...spec, title:"Nilai (IDR)", groupby:["city"], aggregates:[count,key]};
  const data = {...grouped, dimensions:panel.groupby, truncated:false,
    formats:{[count]:{kind:"integer"},[key]:{kind:"monetary"}}, labels:{[key]:"Total (sum)"},
    records:[{city:"A",[count]:1,[key]:"18900000.12"}, {city:"B",[count]:1,[key]:"6300000"}],
    series:[{label:"A",value:1},{label:"B",value:1}]};
  const artifact = answer([{id:"root", component:"Chart", variant:"bar", panel:0}], [panel], [data]);
  artifact.lang = "id_ID";
  const call = vi.fn();
  const chat = renderSurface(artifact, {company:1,rpc:{call}}), canvas = renderSurface(artifact, {company:1});
  const picker = () => chat.querySelector<HTMLSelectElement>('header select[aria-label="Metrik grafik"]')!;
  expect(picker().value).toBe(key);
  expect(picker().selectedOptions[0]?.textContent).toBe("Total nominal");
  expect(canvas.querySelector("svg title")?.textContent).toBe("A · 18.900.000,12");
  expect(chat.querySelector(".ai-surface-bars dd")?.textContent).toBe("18.900.000,12");
  const select = picker();
  select.value = count;
  select.dispatchEvent(new Event("change"));
  expect(canvas.querySelector("svg title")?.textContent).toBe("A · 1");
  expect(canvas.querySelector("h4")?.textContent).not.toContain("IDR");
  const ticks = [...canvas.querySelectorAll(".canvas-axis-tick")].map(tick => tick.textContent);
  expect(ticks).toContain("1");
  expect(ticks).not.toContain("0,5");
  expect(chat.querySelector(".ai-surface-bars dd")?.textContent).toBe("1");
  expect(call).not.toHaveBeenCalled();
  expect(data.records[0]![key]).toBe("18900000.12");
  chat.dispose(); canvas.dispose();
});

test("metrics, charts and tables retain the exact ERP monetary amount across locales", () => {
  const formats = {"amount_total:sum": {kind:"monetary", currency_field:"currency_id"}};
  const artifact = answer([
    {id:"root", component:"Column", children:["total","trend","items"]},
    {id:"total", component:"Metric", panel:1},
    {id:"trend", component:"Chart", variant:"line", panel:0}, {...table, id:"items"},
  ], [spec, {...spec, groupby:[]}], [
    {...grouped, formats},
    {...grouped, formats, dimensions:[], measures:[{key:"amount_total:sum"}]},
  ]);
  artifact.lang = "id_ID";
  const root = renderSurface(artifact, {company:1});
  const amount = "USD\u00a01.234.567.890.123.456,90";
  expect(root.querySelector("dd")?.textContent).toBe(amount);
  expect(root.querySelector("td:last-child")?.textContent).toBe(amount);
  expect(root.querySelector(".ai-surface-chart svg title")?.textContent).toContain(amount);
  expect(row["amount_total:sum"]).toBe("1234567890123456.90");
});

test("displays server figures exactly, preserves group domains and keeps output data out of reusable templates", () => {
  const artifact = answer([
    {id:"root", component:"Column", children:["note","grid"]}, {id:"note", component:"Text", text:"Transient note"},
    {id:"grid", component:"Grid", children:["total","trend","items"]}, {id:"total", component:"Metric", panel:1},
    {id:"trend", component:"Chart", variant:"line", panel:0}, {...table, id:"items"},
  ], [spec, {...spec, groupby:[]}], [
    {...grouped, labels:{currency_id:"Currency", "amount_total:sum":"Total"}},
    {...grouped, dimensions:[], measures:[{key:"amount_total:sum"}]},
  ]);
  artifact.prefill = {form: {code: "ephemeral"}};
  const openSource = vi.fn(), save = vi.fn();
  const root = renderSurface(artifact, {company:1, openSource, save});
  expect(root.querySelector("dd")!.textContent).toBe(row["amount_total:sum"]);
  expect([...root.querySelectorAll("th > span:first-child")].map(el => el.textContent)).toEqual(["Currency","Total"]);
  expect(root.querySelector("tbody")!.textContent).toBe("USD" + row["amount_total:sum"]);
  expect(root.querySelector(".ai-surface-chart svg[role=img]")).not.toBeNull();
  expect(root.querySelector(".canvas-table-export")).toBeNull();
  expect(root.textContent).toContain("Partial results");
  const report = root.querySelector(".ai-surface-table .ai-surface-panel")!;
  expect(report.querySelector("h4")?.textContent).toBe("Orders");
  expect(report.lastElementChild?.className).toBe("ai-surface-source");
  expect(report.querySelector("button.ai-workspace-reference")?.getAttribute("title")).toContain(spec.model);
  const choice = root.querySelector<HTMLSelectElement>(".ai-surface-table select")!;
  choice.selectedIndex = 1;
  root.querySelector<HTMLButtonElement>(".ai-surface-table .ai-workspace-reference")!.click();
  expect(openSource).toHaveBeenCalledWith("Orders", spec.model, [...spec.domain,...row.__extra_domain]);
  root.querySelector<HTMLButtonElement>(".ai-surface-toolbar button")!.click();
  expect(save).toHaveBeenCalledOnce();
  const saved = save.mock.calls[0]![1];
  expect(saved).not.toMatch(/ephemeral|Transient note|123456789|USD/);
  expect(JSON.parse(saved).surface.panels[0]).toEqual(spec);
  root.dispose();
});

test("short tables reveal search on demand and Escape restores all rows", () => {
  const root = renderSurface(answer([table], [spec], [grouped]), {company:1});
  const find = root.querySelector<HTMLButtonElement>(".ai-table-find")!;
  const search = root.querySelector<HTMLInputElement>(".canvas-table-search")!;
  expect(search.parentElement!.hidden).toBe(true);
  find.click();
  expect(search.parentElement!.hidden).toBe(false);
  search.value = "unmatched";
  search.dispatchEvent(new Event("input"));
  expect(root.querySelector("header .canvas-table-count")?.textContent).toBe("0 rows");
  search.dispatchEvent(new KeyboardEvent("keydown",{key:"Escape"}));
  expect(find.getAttribute("aria-expanded")).toBe("false");
  expect(search.value).toBe("");
  expect(root.querySelector("tbody")?.textContent).toContain("USD");
  root.dispose();
  const long = renderSurface(answer([table], [spec], [{...grouped,records:Array(9).fill(row)}]), {company:1});
  expect(long.querySelector(".ai-table-find")).toBeNull();
  expect(long.querySelector<HTMLElement>(".canvas-table-toolbar")!.hidden).toBe(false);
  long.dispose();
});

test("tables and metrics use readable query keys only when a display label is unavailable", () => {
  const aggregates = ["id:count", "amount_total:sum", "amount_total:avg"];
  const records = [{city:"Contoh", "id:count":2, "amount_total:sum":"2300.0400", "amount_total:avg":"1150.0200"}];
  const measures = aggregates.map(key => ({key, label:key === "amount_total:avg" ? "Average order" : key}));
  const panel = {...spec, groupby:["city"], aggregates};
  const data = {...grouped, dimensions:panel.groupby, records, measures};
  const root = renderSurface(answer([
    {id:"root", component:"Column", children:["rows","totals"]},
    {...table, id:"rows"}, {id:"totals", component:"Metric", panel:1},
  ], [panel, {...panel, groupby:[]}], [data, {...data, dimensions:[]}]), {company:1});
  const texts = (selector: string) => [...root.querySelectorAll(selector)].map(el => el.textContent);
  expect(texts("th > span:first-child")).toEqual(["City","Count","Total amount","Average order"]);
  expect(texts("dt")).toEqual(["Count","Total amount","Average order"]);
  expect(texts("dd")).toEqual(["2","2300.0400","1150.0200"]);
  root.dispose();
});

test("only the generic name of a standalone count is visually redundant", () => {
  const panel = {...spec, groupby:[], aggregates:["id:count"]};
  for (const label of ["Count","Open orders"]) {
    const data = {...grouped, dimensions:[], measures:[{key:"id:count",label}], records:[{"id:count":0}]};
    const root = renderSurface(answer([{id:"root",component:"Metric",panel:0}],[panel],[data]),{company:1});
    expect(root.querySelector("dt")?.classList.contains("visually-hidden")).toBe(label === "Count");
    expect(root.querySelector("dd")?.textContent).toBe("0");
    root.dispose();
  }
});

test("compact comparisons keep full labels, preserve zero and leave signed scales to the chart", () => {
  function bars(value: number) {
    const series = [{label:"Full category name", value}];
    return renderSurface(answer([{id:"root", component:"Chart", variant:"bar", panel:0}],
      [spec], [{...grouped, series, unit:"items"}]), {company:1});
  }
  const zero = bars(0), negative = bars(-1);
  expect(zero.querySelector(".ai-surface-bars dt")?.textContent).toBe("Full category name");
  expect(zero.querySelector(".ai-surface-bars dd")?.textContent).toBe("0 items");
  expect(zero.querySelector<HTMLElement>(".ai-surface-bars div")?.style.getPropertyValue("--bar-width")).toBe("0%");
  expect(negative.querySelector(".ai-surface-bars")).toBeNull();
  expect(negative.querySelector("svg[role=img]")).not.toBeNull();
  zero.dispose(); negative.dispose();
});

function filtered() {
  return answer([
    {id:"root", component:"Column", children:["currency","dates","rows"]},
    {id:"currency", component:"Filter", panels:[0], kind:"choice", field:"currency_id", label:"Currency"},
    {id:"dates", component:"Filter", panels:[0], kind:"date", field:"date_order", label:"Period"},
    {...table, id:"rows"},
  ], [spec], [grouped]);
}

function choose(root: HTMLElement, ...indices: number[]) {
  root.querySelector<HTMLButtonElement>(".ai-filter-toggle")!.click();
  const boxes = root.querySelectorAll<HTMLInputElement>(".ai-surface-filter input[type=checkbox]");
  for (const index of indices) boxes[index]!.click();
  root.querySelector<HTMLButtonElement>(".ai-filter-apply")!.click();
}

test("a shared half-open date range shows inclusive days without rewriting either base query", () => {
  const domain = [["date_order",">=","2024-01-01 00:00:00"],["date_order","<","2024-03-01 00:00:00"]];
  const report = (second: unknown[]) => answer([
    {id:"root",component:"Column",children:["dates","a","b"]},
    {id:"dates",component:"Filter",panels:[0,1],kind:"date",field:"date_order",label:"Period"},
    {...table,id:"a"},{...table,id:"b",panel:1},
  ], [{...spec,domain},{...spec,domain:second}], [grouped,grouped]);
  const call = vi.fn().mockImplementation(() => new Promise(() => {}));
  const host = {company:4, rpc:{call}};
  const root = renderSurface(report(domain), host);
  const dates = (node: HTMLElement) => [...node.querySelectorAll<HTMLInputElement>("input[type=date]")];
  const [from, through] = dates(root);
  expect(from?.value).toBe("2024-01-01");
  expect(through?.value).toBe("2024-02-29");
  expect(from?.max).toBe(through?.value);
  expect(call).not.toHaveBeenCalled();
  from!.value = "2024-02-01";
  from!.dispatchEvent(new Event("change"));
  for (const panel of JSON.parse(call.mock.calls[0]![2].definition).surface.panels) {
    expect(panel.domain).toEqual([...domain,["date_order",">=","2024-02-01"]]);
  }
  root.querySelector<HTMLButtonElement>('[aria-label="Reset filters"]')!.click();
  expect(from?.value).toBe("2024-01-01");
  expect(JSON.parse(call.mock.calls[1]![2].definition).surface.panels[0].domain).toEqual(domain);
  root.dispose();
  for (const other of [["|",...domain], [domain[0],["date_order","<","2024-02-01"]], []]) {
    const mixed = renderSurface(report(other), host);
    expect(dates(mixed).map(input => input.value)).toEqual(["",""]);
    mixed.dispose();
  }
});

const orderPeriod = [["state","=","sale"], ["date_order",">=","2030-01-01"], ["date_order","<","2030-03-01"]];
const total = {...spec, domain:orderPeriod, groupby:[], aggregates:["id:count"]};
const timeline = {...total, groupby:["date_order:month"]};

test.each([
  ["en_US", "Document date", "Document date", "Order date", "Invoice date"],
  ["id_ID", "Tanggal dokumen", "Tanggal dokumen", "Tanggal pesanan", "Tanggal faktur"],
  ["id_ID", "Pesanan diterima", "Tagihan terbit", "Pesanan diterima", "Tagihan terbit"],
])("distinguishes independent date controls on reopen in %s (%s, %s)", (lang, a, b, orders, invoices) => {
  const panels = [timeline, {...timeline, model:"account.move", domain:[], groupby:["invoice_date:month"]}];
  const artifact = answer([
    {id:"root",component:"Column",children:["order","invoice","sales","bills"]},
    {id:"order",component:"Filter",panels:[0],kind:"date",field:"date_order",label:a},
    {id:"invoice",component:"Filter",panels:[1],kind:"date",field:"invoice_date",label:b},
    {...table,id:"sales"}, {...table,id:"bills",panel:1},
  ], panels, panels.map(p => ({source_model:p.model,source_domain:p.domain,records:[]})));
  artifact.lang = lang;
  const root = renderSurface(artifact, {company:4});
  expect([...root.querySelectorAll("legend")].map(el => el.textContent)).toEqual([orders, invoices]);
  const controls = [...root.querySelectorAll("input")].map(el => el.getAttribute("aria-label"));
  expect(controls).toHaveLength(4);
  expect(new Set(controls).size).toBe(4);
  root.dispose();
});

function orderReport(target: number, series = timeline, label = "Tanggal pesanan", local = false) {
  const artifact = answer([
    {id:"root",component:"Column",children:local ? ["card","pair"] : ["dates","card","pair"]},
    {id:"dates",component:"Filter",panels:[target],kind:"date",field:"date_order",label},
    {id:"card",component:"Card",children:local ? ["dates","total"] : ["total"]},
    {id:"total",component:"Metric",panel:0},
    {id:"pair",component:"Row",children:["plot","rows"]},
    {id:"plot",component:"Chart",panel:1,variant:"line"},
    {id:"rows",component:"Table",panel:1},
  ], [total,series], [total,series].map(panel => ({
    source_model:panel.model,source_domain:panel.domain,records:[],
  })));
  const call = vi.fn().mockImplementation(() => new Promise(() => {}));
  const save = vi.fn();
  // Reopening the chart/table pair as tabs must preserve the same date control.
  artifact.view = {together:false, selected:[["pair","rows"]], charts:[]};
  const root = renderSurface(artifact, {company:4,rpc:{call},save});
  const from = root.querySelector<HTMLInputElement>("input[type=date]")!;
  from.value = "2030-02-01";
  from.dispatchEvent(new Event("change"));
  const refreshed = JSON.parse(call.mock.calls[0]![2].definition).surface;
  root.querySelector<HTMLButtonElement>('[aria-label="Save insight"]')!.click();
  const saved = JSON.parse(save.mock.calls[0]![1]).surface;
  root.dispose();
  return {refreshed,saved,original:JSON.parse(artifact.definition).surface};
}

test.each([0,1])("a single report period narrows both total and timeline when only panel %i was bound", target => {
  const {refreshed,saved,original} = orderReport(target);
  for (const panel of refreshed.panels) {
    expect(panel.domain).toEqual([...orderPeriod,["date_order",">=","2030-02-01"]]);
  }
  expect(refreshed.components[1].panels).toEqual([0,1]);
  expect(saved.components.find((n:{id:string}) => n.id === "dates").panels).toEqual([0,1]);
  expect(saved.panels).toEqual(original.panels);
  expect(original.components[1].panels).toEqual([target]);
});

test("a local date filter or a different comparison stays bound only to its own panel", () => {
  for (const {refreshed} of [
    orderReport(0, timeline, "Period", true),
    orderReport(0, timeline, "Total only"),
    orderReport(0, {...timeline, model:"purchase.order"}),
    orderReport(0, {...timeline, aggregates:["amount_total:sum"]}),
    orderReport(0, {...timeline, groupby:["create_date:month"]}),
    orderReport(0, {...timeline, domain:[...orderPeriod,["active","=","true"]]}),
    orderReport(0, {...timeline, domain:[...orderPeriod.slice(0,2),["date_order","<","2030-04-01"]]}),
  ]) {
    expect(refreshed.components[1].panels).toEqual([0]);
    expect(refreshed.panels[1].domain).not.toContainEqual(["date_order",">=","2030-02-01"]);
  }
});

test("linked mounts run one refresh, preserve base filters and discard late or denied responses", async () => {
  const artifact = filtered();
  const call = vi.fn().mockImplementationOnce(() => new Promise(() => {}))
    .mockResolvedValueOnce({panels:[{...spec, method:"web_read_group",
      labels:{currency_id:"Currency", "amount_total:sum":"Total"},
      args:{...spec, context:{allowed_company_ids:[4]}}}]})
    .mockResolvedValueOnce({groups:[{...row,"amount_total:sum":"81.30"}], length:1})
    .mockRejectedValueOnce(new Error("Access denied"));
  const host = {company:4, rpc:{call}};
  const first = renderSurface(artifact, host), second = renderSurface(artifact, host);
  choose(first, 0);
  expect(call).toHaveBeenCalledTimes(1);
  expect(second.querySelector(".ai-filter-toggle")!.textContent).toBe("USD");
  const through = second.querySelector<HTMLInputElement>("[aria-label='Period through']")!;
  through.value = "2026-12-31"; through.dispatchEvent(new Event("change"));
  expect(call.mock.calls[0]![3].signal.aborted).toBe(true);
  const args = call.mock.calls[1]![2];
  expect(args.context).toEqual({allowed_company_ids:[4]});
  expect(JSON.parse(args.definition).surface.panels[0].domain).toEqual([
    ...spec.domain, ["currency_id","=",2], ["date_order","<","2027-01-01"],
  ]);
  await vi.waitFor(() => expect(first.querySelector("tbody")?.textContent).toContain("81.30"));
  expect(call.mock.calls[2]![2].context).toEqual({allowed_company_ids:[4], json_exact_numbers:true});
  expect(second.querySelector("tbody")?.textContent).toContain("81.30");
  second.querySelector<HTMLButtonElement>(".ai-surface-toolbar button")!.click();
  expect(JSON.parse(call.mock.calls[3]![2].definition).surface.panels[0].domain).toEqual(spec.domain);
  await vi.waitFor(() => expect(first.querySelector("[role=alert]")?.textContent).toContain("Access denied"));
  expect(second.querySelector("tbody")).toBeNull();
  first.dispose(); second.dispose();
});

test("draft choices apply once across mounts, retain typed IDs on revision and clear back to the original scope", () => {
  const next = () => {
    const artifact = filtered();
    artifact.data[0] = {...grouped, records:[row, {...row, currency_id:[8,"IDR"]}, row, {...row,currency_id:null}]};
    return artifact;
  };
  const artifact = next(), call = vi.fn().mockImplementation(() => new Promise(() => {}));
  const save = vi.fn(), host = {company:1, rpc:{call}, save};
  const first = renderSurface(artifact, host), second = renderSurface(artifact, host);
  const toggle = (root:HTMLElement) => root.querySelector<HTMLButtonElement>(".ai-filter-toggle")!;
  expect(toggle(first).getAttribute("aria-controls")).not.toBe(toggle(second).getAttribute("aria-controls"));
  toggle(first).click();
  const boxes = first.querySelectorAll<HTMLInputElement>(".ai-filter-options input[type=checkbox]");
  expect(boxes).toHaveLength(3);
  boxes[1]!.click();
  boxes[0]!.click();
  expect(call).not.toHaveBeenCalled();
  expect(toggle(second).textContent).toBe("All");
  first.querySelector<HTMLButtonElement>(".ai-filter-apply")!.click();
  expect(call).toHaveBeenCalledOnce();
  expect(toggle(second).textContent).toBe("USD, IDR");
  updateSurface(artifact, next());
  expect(toggle(first).textContent).toBe("USD, IDR");
  expect(call).toHaveBeenCalledTimes(2);
  const domain = (index:number) => JSON.parse(call.mock.calls[index]![2].definition).surface.panels[0].domain;
  expect(domain(0)).toEqual([...spec.domain, ["currency_id","in",[2,8]]]);
  expect(domain(1)).toEqual(domain(0));
  second.querySelector<HTMLButtonElement>('[aria-label="Save insight"]')!.click();
  expect(JSON.parse(save.mock.calls[0]![1]).surface.panels[0]).toEqual(spec);
  choose(second, 2);
  expect(domain(2)).toEqual([...spec.domain, ["currency_id","in",[2,8,false]]]);
  expect(toggle(first).title).toBe("USD, IDR, —");
  updateSurface(artifact, filtered());
  expect(domain(3)).toEqual([...spec.domain, ["currency_id","=",2]]);
  toggle(second).click();
  second.querySelector<HTMLButtonElement>(".ai-filter-clear")!.click();
  second.querySelector<HTMLButtonElement>(".ai-filter-apply")!.click();
  expect(domain(4)).toEqual(spec.domain);
  expect(toggle(first).textContent).toBe("All");
  first.dispose(); second.dispose();
});

test("filter search retains hidden checks and Escape discards a draft without closing the dock", () => {
  const artifact = filtered(), call = vi.fn().mockImplementation(() => new Promise(() => {}));
  artifact.data[0] = {...grouped,records:Array.from({length:12},(_,i) => ({...row,currency_id:[i+1,"Unit " + i]}))};
  const root = renderSurface(artifact, {company:1,rpc:{call}});
  const toggle = root.querySelector<HTMLButtonElement>(".ai-filter-toggle")!;
  const search = root.querySelector<HTMLInputElement>(".ai-filter-options input[type=search]")!;
  const boxes = root.querySelectorAll<HTMLInputElement>(".ai-filter-options input[type=checkbox]");
  toggle.click();
  expect(search.hidden).toBe(false);
  boxes[0]!.click();
  search.value = "unit 9"; search.dispatchEvent(new Event("input"));
  expect(boxes[0]!.parentElement!.hidden).toBe(true);
  expect(boxes[9]!.parentElement!.hidden).toBe(false);
  boxes[9]!.click();
  root.querySelector<HTMLButtonElement>(".ai-filter-apply")!.click();
  expect(toggle.textContent).toBe("Unit 0, Unit 9");
  toggle.click();
  expect(search.value).toBe("");
  boxes[1]!.click();
  const outer = vi.fn();
  root.addEventListener("keydown", outer);
  boxes[1]!.dispatchEvent(new KeyboardEvent("keydown",{key:"Escape",bubbles:true}));
  expect(outer).not.toHaveBeenCalled();
  expect(toggle.getAttribute("aria-expanded")).toBe("false");
  toggle.click();
  expect(boxes[1]!.checked).toBe(false);
  root.querySelector<HTMLButtonElement>(".ai-filter-apply")!.click();
  expect(call).toHaveBeenCalledOnce();
  root.dispose();
});

test("rejects inverted date ranges and aborts ongoing reads after the last mount is disposed", () => {
  const call = vi.fn().mockImplementation(() => new Promise(() => {}));
  const root = renderSurface(filtered(), {company:1, rpc:{call}});
  const [from, through] = root.querySelectorAll<HTMLInputElement>("input[type=date]");
  from!.value = "2026-03-01"; from!.dispatchEvent(new Event("change"));
  through!.value = "2026-02-01"; through!.dispatchEvent(new Event("change"));
  expect(root.querySelector("[role=alert]")?.textContent).toContain("end date");
  expect(call).toHaveBeenCalledTimes(1);
  through!.value = "2026-03-01"; through!.dispatchEvent(new Event("change"));
  const host = document.createElement("main"); host.append(root);
  disposeSurfaceTree(host);
  expect(call.mock.calls.at(-1)![3].signal.aborted).toBe(true);
  root.dispose();
});

test("a compatible revision re-applies filters once across mounts and cancels obsolete reads", () => {
  const call = vi.fn().mockImplementation(() => new Promise(() => {}));
  const artifact = filtered(), host = {company:1, rpc:{call}};
  const first = renderSurface(artifact, host), second = renderSurface(artifact, host);
  choose(first, 0);
  updateSurface(artifact, {...filtered(), title:"New report"});
  expect(call).toHaveBeenCalledTimes(2);
  expect(call.mock.calls[0]![3].signal.aborted).toBe(true);
  expect(JSON.parse(call.mock.calls[1]![2].definition).surface.panels[0].domain).toEqual([...spec.domain, ["currency_id","=",2]]);
  expect(second.querySelector(".ai-filter-toggle")!.textContent).toBe("USD");
  expect(first.querySelector("tbody")).toBeNull();
  first.dispose();
  expect(call.mock.calls[1]![3].signal.aborted).toBe(false);
  second.dispose();
  expect(call.mock.calls[1]![3].signal.aborted).toBe(true);
});

test("only a registered addon gets a panel copy and embedded artifacts stay transient", () => {
  const render = vi.fn().mockImplementation(() => document.createElement("output"));
  const renderArtifact = vi.fn(() => document.createElement("aside"));
  registerSurfaceComponent("example.amount", render);
  expect(surfaceComponentKeys()).toContain("example.amount");
  expect(() => registerSurfaceComponent("example.amount", render)).toThrow("Duplicate");
  expect(() => registerSurfaceComponent("https://example.org", render)).toThrow("qualified");
  const artifact = answer([
    {id:"root", component:"Row", children:["extension","doc"]},
    {id:"extension", component:"Addon", key:"example.amount", panel:0},
    {id:"doc", component:"Artifact", index:0},
  ], [spec], [grouped]);
  artifact.artifacts = [{canvas_type:"brief"}];
  const root = renderSurface(artifact, {company:1, save:vi.fn(), renderArtifact});
  expect(render).toHaveBeenCalledWith(grouped);
  expect(render.mock.calls[0]![0]).not.toBe(grouped);
  expect(renderArtifact).toHaveBeenCalledWith(artifact.artifacts[0]);
  expect(root.querySelector(".ai-surface-toolbar button")).toBeNull();
  root.dispose();
});

test("Indonesian controls translate known headings, preserve ERP labels, exact values and source filters", () => {
  const panel = {...spec,title:"Contoh {grup}",groupby:["city"],aggregates:["id:count","amount_total:sum"]};
  const extra = [["city","=","Count"]];
  const data = {...grouped,dimensions:panel.groupby,labels:{city:"City","id:count":"ID (count)","amount_total:sum":"Omzet {lokal}"},
    records:[{city:"Count","id:count":2314,"amount_total:sum":"12345.67890",__extra_domain:extra}]};
  const artifact = answer([
    {id:"root",component:"Column",children:["city","list"]},
    {id:"city",component:"Filter",kind:"choice",field:"city",label:"City",panels:[0]},
    {...table,id:"list"},
  ],[panel],[data]);
  const openSource = vi.fn(), save = vi.fn();
  try {
    setClientLanguage("id_ID");
    const root = renderSurface(artifact,{company:4,rpc:{call:vi.fn()},openSource,save});
    const texts = (selector:string) => [...root.querySelectorAll(selector)].map(el => el.textContent);
    expect(texts("th > span:first-child")).toEqual(["Kota","Jumlah","Omzet {lokal}"]);
    expect(texts("td")).toEqual(["Count","2.314","12345.67890"]);
    expect(texts(".ai-filter-toggle, .ai-filter-options label")).toEqual(["Semua","Count"]);
    expect(texts(".ai-filter-clear, .ai-filter-apply")).toEqual(["Hapus pilihan","Terapkan"]);
    expect(root.querySelector('[aria-label="Atur ulang filter"]')).not.toBeNull();
    expect(root.querySelector(".canvas-table-count")?.textContent).toBe("1 baris");
    expect(root.querySelector(".canvas-table-search")?.getAttribute("placeholder")).toBe("Cari di tabel…");
    const choices = root.querySelector<HTMLSelectElement>(".ai-surface-source select")!;
    expect(choices.getAttribute("aria-label")).toBe("Grup data sumber untuk Contoh {grup}");
    expect(choices.options[0]?.textContent).toBe("Semua grup");
    choices.selectedIndex = 1;
    const open = root.querySelector<HTMLButtonElement>(".ai-surface-source button")!;
    expect(open.textContent).toContain("Buka data sumber");
    open.click();
    expect(openSource).toHaveBeenCalledWith(panel.title,panel.model,[...panel.domain,...extra]);
    root.querySelector<HTMLButtonElement>('[aria-label="Simpan wawasan"]')!.click();
    expect(JSON.parse(save.mock.calls[0]![1]).surface.panels[0]).toEqual(panel);
    root.dispose();
    const counted = {...panel, title:"Record count by city"};
    const header = renderSurface(answer([table],[counted],[data]),{company:4});
    expect(header.querySelector(".ai-surface-heading-auto")?.textContent).toBe("Jumlah data per Kota");
    header.dispose();
    const custom = renderSurface(answer([{...table, title:"Count"}],[counted],[data]),{company:4});
    expect(custom.querySelector("h4")?.textContent).toBe("Count");
    custom.dispose();
    setClientLanguage("fr_FR");
    const fallback = renderSurface(artifact,{company:4, save});
    expect(fallback.querySelector('[aria-label="Save insight"]')).not.toBeNull();
    expect(fallback.querySelector("th")?.textContent).toBe("City");
    fallback.dispose();
  } finally { setClientLanguage("en_US"); }
});

test("chart display changes follow the answer, preserve exact table values and save only the chosen layout", () => {
  const chart = {id:"root", component:"Chart", panel:0, variant:"bar"};
  const artifact = answer([chart], [spec], [grouped]);
  const save = vi.fn(), call = vi.fn();
  const chat = renderSurface(artifact, {company:1, rpc:{call}});
  const canvas = renderSurface(artifact, {company:1, save});
  const pick = (view: HTMLElement, label: string) =>
    view.querySelector<HTMLButtonElement>(`.ai-chart-modes button[aria-label="${label}"]`)!;
  pick(chat,"Line chart").click();
  expect(pick(canvas,"Line chart").getAttribute("aria-pressed")).toBe("true");
  expect(canvas.querySelector(".canvas-line-chart")).not.toBeNull();
  pick(canvas,"View as table").click();
  expect(chat.querySelector("tbody")?.textContent).toBe("USD" + row["amount_total:sum"]);
  canvas.querySelector<HTMLButtonElement>(".ai-surface-toolbar .erp-button-primary")!.click();
  const definition = save.mock.calls[0]![1];
  expect(JSON.parse(definition).surface.components).toEqual([table]);
  expect(() => validateSurface({...artifact, definition})).not.toThrow();
  expect(definition).not.toContain("USD");
  expect(call).not.toHaveBeenCalled();
  updateSurface(artifact, answer([
    {id:"root", component:"Row", children:["plot","detail"]},
    {...chart,id:"plot"}, {...table,id:"detail"},
  ],[spec],[grouped]));
  expect(pick(canvas,"View as table")).toBeNull();
  expect(pick(chat,"Bar chart").getAttribute("aria-pressed")).toBe("true");
  chat.dispose(); canvas.dispose();
});

test("paired views switch without remounting, share the layout and save only the presentation", () => {
  const artifact = answer([
    {id:"root",component:"Row",children:["chart","table"]},
    {id:"chart",component:"Chart",panel:0}, {...table,id:"table"},
  ], [spec], [grouped]);
  const save = vi.fn(), call = vi.fn();
  const chat = renderSurface(artifact, {company:1, rpc:{call}});
  const canvas = renderSurface(artifact, {company:1, save});
  const original = canvas.querySelector("table");
  expect(original).not.toBeNull();
  expect(canvas.querySelectorAll(".ai-surface-pair [role=tabpanel]")).toHaveLength(0);
  chat.querySelector<HTMLButtonElement>('[aria-label="Show as tabs"]')!.click();
  expect(canvas.querySelectorAll('[role=tabpanel]:not([hidden])')).toHaveLength(1);
  canvas.querySelectorAll<HTMLButtonElement>('[role=tab]')[1]!.click();
  expect(chat.querySelector('[role=tabpanel]:not([hidden]) table')).not.toBeNull();
  canvas.querySelector<HTMLButtonElement>('[aria-label="Save insight"]')!.click();
  const definition = save.mock.calls[0]![1];
  expect(JSON.parse(definition).surface.components[0]).toEqual({
    component:"Tabs",id:"root",children:["chart","table"],labels:["Chart","Table"],
  });
  expect(definition).not.toContain("USD");
  canvas.querySelector<HTMLButtonElement>('[aria-label="Show chart and table together"]')!.click();
  expect(canvas.querySelector(".ai-surface-pair table")).toBe(original);
  expect(chat.querySelector(".ai-surface-pair")).not.toBeNull();
  expect(call).not.toHaveBeenCalled();
  chat.dispose(); canvas.dispose();
});

test("independent queries do not offer the paired report layout switch", () => {
  const artifact = answer([
    {id:"root",component:"Row",children:["chart","table"]},
    {id:"chart",component:"Chart",panel:0}, {...table,id:"table",panel:1},
  ], [spec,spec], [grouped,grouped]);
  const mount = renderSurface(artifact,{company:1});
  expect(mount.querySelector(".ai-layout-switch")).toBeNull();
  mount.dispose();
});

test("count bars stay scaled to the full result and keep the exact values when searching", () => {
  const panel = {...spec, groupby:["state"], aggregates:["id:count"]};
  const data = {...grouped, dimensions:["state"], records:[
    {state:"draft", "id:count":10, __extra_domain:[]}, {state:"sent","id:count":4, __extra_domain:[]},
  ]};
  const root = renderSurface(answer([table], [panel],[data]), {company:1});
  expect(root.querySelector(".ai-count.is-peak")?.textContent).toBe("10");
  const search = root.querySelector<HTMLInputElement>(".canvas-table-toolbar input")!;
  search.value = "sent";
  search.dispatchEvent(new Event("input"));
  const visible = root.querySelector<HTMLElement>(".ai-count")!;
  expect(visible.textContent).toBe("4");
  expect(visible.style.getPropertyValue("--count-width")).toBe("40%");
  root.dispose();
});
