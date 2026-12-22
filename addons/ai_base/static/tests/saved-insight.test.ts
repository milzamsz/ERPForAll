/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
import { readFileSync } from "node:fs";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { expect, it, vi } from "vitest";
import type { ClientActionEnvironment } from "@erpforall/client";
import { assistantSession } from "../src/assistant-session.js";
import { createCanvasStage } from "../src/canvas/canvas-stage.js";
import { savedInsight } from "../src/saved-insight.js";
import { loadSurfacePanels } from "../src/surface-data.js";

it("the Saved Insights menu opens the native collection with instructions and the owner's filter", () => {
  const path = resolve(dirname(fileURLToPath(import.meta.url)), "../../views/insights.xml");
  const doc = new DOMParser().parseFromString(readFileSync(path, "utf8"), "application/xml");
  const menu = doc.querySelector('menuitem[id="insights_menu"]')!;
  const action = doc.getElementById(menu.getAttribute("action")!)!;
  expect(menu.getAttribute("name")).toBe("Saved Insights");
  expect(action.querySelector('field[name="name"]')?.textContent).toBe("Saved Insights");
  expect(action.querySelector('field[name="view_mode"]')?.textContent).toBe("list,form");
  expect(action.querySelector('field[name="help"]')?.textContent).toMatch(/Save a report or dashboard from Canvas Studio/);
  expect(doc.querySelector('filter[name="mine"]')?.getAttribute("string")).toBe("My insights");
  expect(doc.querySelector('button[name="action_open"]')?.getAttribute("string")).toBe("Open insight");
});

function setup() {
  const query = {
    title: "Orders by stage", model: "sale.order", source: "Sales Order", method: "web_read_group", limit: 10, labels: {state:"Status","id:count":"Orders"},
    args: { domain: [["active", "=", true]], groupby: ["state"], aggregates: ["id:count"], limit: 10, context: { allowed_company_ids: [1] } },
  };
  const call = vi.fn().mockResolvedValueOnce({ name: "Sales", panels: [query] })
    .mockResolvedValueOnce({ groups: [{ state: "sale", "id:count": 2, __count: 2, __extra_domain: [["state", "=", "sale"]] }], length: 1 });
  const host = document.createElement("main");
  const open = vi.fn();
  const env = { host, rpc: { call }, run: (job: () => Promise<void>) => void job(), open,
    currentCompanyId: 1, action: { params: { insight: 7 } } } as unknown as ClientActionEnvironment;
  return { host, open, env, call, query };
}

it("loads the saved definition, reads live groups and opens contributing records", async () => {
  const { env, open, host, call, query } = setup();
  const handle = await savedInsight(env);
  expect(call.mock.calls.map(([model, method]) => [model, method])).toEqual([
    ["ai.insight", "erp_analysis_queries"], ["sale.order", "web_read_group"],
  ]);
  expect(call.mock.calls[1]?.[2]).toEqual({...query.args, context:{allowed_company_ids:[1], json_exact_numbers:true}});
  expect(host.querySelector("tbody")?.textContent).toContain("sale");
  expect(host.querySelector("svg[role=img]")).toBeNull();
  host.querySelector<HTMLButtonElement>("tbody button")!.click();
  expect(open).toHaveBeenCalledWith(expect.objectContaining({ res_model: "sale.order",
    domain: [["active", "=", true], ["state", "=", "sale"]] }), { sourceCompanyId: 1 });
  expect(open.mock.calls[0]![0]).not.toHaveProperty("context");
  handle.dispose();
  expect(host.childElementCount).toBe(0);
});

it("saved reports and static Canvas inspect the original decimal even after skipping a missing value", async () => {
  const {env, host, call, query} = setup();
  const key = "amount_total:sum", value = "12345678901234567.8900";
  const formats = {[key]: {kind:"monetary", currency_field:"currency_id", scale:2}};
  const records = [
    {code:"000001", currency_id:[1,"IDR"], [key]:null, __extra_domain:[]},
    {code:"000002", currency_id:[1,"IDR"], [key]:value, __extra_domain:[]},
  ];
  call.mockReset().mockResolvedValueOnce({name:"Sales", panels:[{...query, method:"formatted_read_group",
    visualization:"bar", formats, labels:{code:"Code", currency_id:"Currency", [key]:"Total"},
    args:{...query.args, groupby:["code", "currency_id"], aggregates:[key], limit:11}}]}).mockResolvedValueOnce(records);
  const handle = await savedInsight({...env, editorLocale:{...env.editorLocale, lang:"id_ID"}});
  const amount = "IDR\u00a012.345.678.901.234.567,8900";
  expect(host.querySelector("tbody tr:last-child button")?.textContent).toBe("000002");
  expect(host.querySelector("tbody tr:last-child td:last-child")?.textContent).toBe(amount);
  expect(host.querySelector(".canvas-chart svg title")?.textContent).toContain(amount);
  handle.dispose();

  const stage = createCanvasStage();
  stage.renderArtifact({canvas_type:"chart", title:"Sales", data:{source_model:"sale.order",
    measures:[{key}], formats, records, series:[{label:"000002", value:Number(value)}]}});
  expect(stage.node.querySelector(".canvas-chart svg title")?.textContent).toBe("000002 · IDR\u00a012,345,678,901,234,567.8900");
  stage.dispose();
});

it("shows a source access error and clears stale numbers when refreshing", async () => {
  const { env, host, call, query } = setup();
  await savedInsight(env);
  expect(host.querySelector("tbody")).not.toBeNull();
  call.mockResolvedValueOnce({ name: "Sales", panels: [query] }).mockRejectedValueOnce(new Error("Source access denied"));
  host.querySelector<HTMLButtonElement>("button[aria-label='Refresh insight']")!.click();
  await vi.waitFor(() => expect(host.querySelector("[role=alert]")?.textContent).toContain("Source access denied"));
  expect(host.querySelector("tbody")).toBeNull();
});

it("preserves both axes of flat groups and omits the lookahead row", async () => {
  const { env, host, call, query, open } = setup();
  call.mockReset();
  const axis = ["state","date_order:month"];
  call.mockResolvedValueOnce({name:"Sales", panels:[{ ...query, method:"formatted_read_group",limit:1,
    labels: { ...query.labels,"date_order:month":"Order month" },
    args:{...query.args,groupby:axis,limit:2,aggregates:["id:count","__count"]} }]});
  const drill = [["state","=","sale"],["date_order",">=","2026-01-01"]];
  call.mockResolvedValueOnce([{ state:"sale","date_order:month":["2026-01-01","January"], "id:count":3,__extra_domain:drill },
    {state:"draft","date_order:month":["2026-02-01","February"], "id:count":100,__extra_domain:[]}]);
  await savedInsight(env);
  expect(call.mock.calls[1]?.[1]).toBe("formatted_read_group");
  expect(host.querySelector("tbody")?.textContent).toBe("saleJanuary3");
  expect(host.textContent).toContain("Showing the first 1 group.");
  host.querySelector<HTMLButtonElement>("tbody button")!.click();
  expect(open).toHaveBeenCalledWith(expect.objectContaining({domain:[...query.args.domain,...drill]}), { sourceCompanyId: 1 });
});

it("renders a saved chart from the current viewer's results", async () => {
  const {env, host, call, query} = setup();
  call.mockReset();
  call.mockResolvedValueOnce({name:"Sales",panels:[{...query,visualization:"bar"}]})
    .mockResolvedValueOnce({groups:[{state:"Draft","id:count":6,__extra_domain:[]}],length:1});
  await savedInsight(env);
  expect(host.querySelector("svg[role=img]")?.getAttribute("aria-label")).toContain("Orders");
  expect(host.querySelector("rect title")?.textContent).toContain("6");
  expect(host.querySelector("tbody")?.textContent).toContain("Draft");
});

it("displays a whole-query KPI with its matching source", async () => {
  const {env, host, call, query} = setup();
  call.mockReset();
  call.mockResolvedValueOnce({name:"Sales",panels:[{...query,visualization:"table",method:"formatted_read_group",
    args:{...query.args, groupby:[], aggregates:["id:count","__count"],limit:11}}]})
    .mockResolvedValueOnce([{"id:count":42,"__count":42,__extra_domain:[]}]);
  await savedInsight(env);
  expect(host.querySelector("tbody")?.textContent).toBe("All matching records42");
});

it("refuses an analysis definition targeting another company before querying rows", async () => {
  const {env, host, call, query} = setup();
  call.mockReset().mockResolvedValueOnce({name:"Sales",panels:[{...query, args:{
    ...query.args, context:{allowed_company_ids:[2]} }}]});
  await savedInsight(env);
  expect(call).toHaveBeenCalledTimes(1);
  expect(host.querySelector("[role=alert]")?.textContent).toContain("current company");
});

const surface = {version: "1.0", catalogId: "urn:erpforall:assistant:1",
  components: [{id: "root", component: "Table", panel: 0}]};

it.each([
  {name:"No panels", panels:[]},
  {name:"Unknown catalog", panels:[], surface:{...surface, catalogId:"unsupported"}},
])("reports an unusable saved definition without invoking business methods ($name)", async result => {
  const {env, host, call} = setup();
  call.mockReset().mockResolvedValueOnce(result);
  const handle = await savedInsight(env);
  expect(host.querySelector("[role=alert]")).not.toBeNull();
  expect(call).toHaveBeenCalledTimes(1);
  handle.dispose();
});

it("starts a saved workflow as an editable draft without posting a turn or replaying an action", async () => {
  const {env, host, call} = setup();
  const navigate = vi.fn().mockResolvedValue(undefined);
  const name = "sale.order.action_confirm";
  const current = {...env, navigate, userId:97, csrfToken:"test"};
  const chat = assistantSession(env.rpc, 1, current.csrfToken, {
    userId:current.userId, history:{savedSessions:true, turns:4, bytes:4096, messageBytes:4096},
  });
  chat.updateDock({draft:"Keep my question."});
  call.mockReset().mockResolvedValueOnce({name:"Review", panels:[], surface:{...surface,
    components:[{id:"root", component:"ActionForm", name}]}});
  const request = vi.fn().mockResolvedValueOnce(Response.json({available:true,
    history:{turns:4, bytes:4096, message_bytes:4096, saved_sessions:true, workspace_action_id:11}}));
  vi.stubGlobal("fetch", request);
  try {
    const handle = await savedInsight(current);
    expect(request).not.toHaveBeenCalled();
    host.querySelector<HTMLButtonElement>(".ai-surface-actionform button")!.click();
    await vi.waitFor(() => expect(navigate).toHaveBeenCalledWith({action:"11"}));
    expect(request).toHaveBeenCalledTimes(1);
    expect(request.mock.calls[0]?.[0]).toBe("/erp/ai/assistant/status");
    expect(call).toHaveBeenCalledTimes(1);
    expect(chat.readDock().draft).toContain("Keep my question.\n");
    expect(chat.readDock().draft).toContain(name);
    expect(chat.messages).toHaveLength(0);
    handle.dispose();
  } finally {
    chat.updateDock({draft:"", mode:"closed"});
    vi.unstubAllGlobals();
  }
});

it("reopens a surface from live data, drills into its group and drops stale results if permissions change", async () => {
  const {env, host, call, query, open} = setup();
  const extra = [["state","=","draft"]];
  call.mockReset().mockResolvedValueOnce({name:"Sales", panels:[query], surface})
    .mockResolvedValueOnce({groups:[{state:"draft","id:count":17,__extra_domain:extra}],length:1});
  const handle = await savedInsight(env);
  expect(call).toHaveBeenCalledTimes(2);
  expect(host.querySelector("tbody")?.textContent).toContain("17");
  const choice = host.querySelector<HTMLSelectElement>("select[aria-label='Source group for Orders by stage']")!;
  choice.selectedIndex = 1;
  host.querySelector<HTMLButtonElement>(".ai-workspace-reference")!.click();
  expect(open).toHaveBeenCalledWith(expect.objectContaining({domain:[...query.args.domain,...extra]}), {sourceCompanyId:1});
  call.mockRejectedValueOnce(new Error("Source access denied"));
  host.querySelector<HTMLButtonElement>("button[aria-label='Refresh insight']")!.click();
  await vi.waitFor(() => expect(host.querySelector("[role=alert]")?.textContent).toContain("Source access denied"));
  expect(host.querySelector("tbody")).toBeNull();
  handle.dispose();
});

it("checks filters on the server and keeps exact live measures, relation IDs and coverage", async () => {
  const {env, call, query} = setup();
  const signal = new AbortController().signal;
  const panel = {title: "Totals", model: "sale.order", groupby: ["currency_id"], aggregates: ["amount_total:sum"],
    order: "amount_total:sum desc", domain: [["state","=","sale"]], limit:1};
  const definition = JSON.stringify({surface:{...surface,panels:[panel]}});
  const row = {currency_id:[1,"IDR"],"amount_total:sum":"123456789012345678.90",__extra_domain:[["currency_id","=",1]]};
  call.mockReset().mockResolvedValueOnce({panels:[{...query, title:panel.title, method:"formatted_read_group",limit:1,
    order:panel.order, labels:{currency_id:"Currency","amount_total:sum":"Total"},
    args:{...query.args,groupby:panel.groupby,aggregates:[...panel.aggregates,"__count"],domain:panel.domain,
      order:"amount_total:sum desc, currency_id asc",limit:2}}]})
    .mockResolvedValueOnce([row, {...row, currency_id:[2,"USD"]}]);
  const data = await loadSurfacePanels(env.rpc, 1, definition, signal);
  expect(call.mock.calls[0]).toEqual(["ai.insight","erp_surface_queries",{definition,context:{allowed_company_ids:[1]}},{signal}]);
  expect(call.mock.calls[1]?.[1]).toBe("formatted_read_group");
  expect(data).toEqual([expect.objectContaining({source_model:panel.model, source_domain:panel.domain, records:[row],
    dimensions:panel.groupby, columns:["currency_id","amount_total:sum"], truncated:true, total_groups:null})]);
  call.mockRejectedValueOnce(new Error("Access denied"));
  await expect(loadSurfacePanels(env.rpc, 1, definition, signal)).rejects.toThrow("Access denied");
  expect(call).toHaveBeenCalledTimes(3);
});
