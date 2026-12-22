/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
import { afterEach, expect, test, vi } from "vitest";
import { assistantSession, readHistoryPolicy } from "../src/assistant-session.js";
import { createCanvasStage } from "../src/canvas/canvas-stage.js";
import { assistantViews } from "../src/surface-host.js";
import { disposeSurfaceTree, renderSurface } from "../src/surface.js";
import { isSurface, surfaceAnswer } from "../src/surface-wire.js";
import { clientLanguage } from "@erpforall/client";
import { clearProtectedTabState } from "../../../web/static/src/client/session-boundary.js";

const catalogId = "urn:erpforall:assistant:1";
const history = {turns:6, bytes:131072, message_bytes:4096, saved_sessions:true, ui_catalog:catalogId};
const ui = (surfaceId:string, text:string) => ({version:"1.0",createSurface:{
  surfaceId, catalogId, sendDataModel:false,
  components:[{id:"root",component:"Text",text}], dataModel:{title:"Overview",panels:[],data:[],prefill:{},artifacts:[]},
}});

afterEach(() => {
  disposeSurfaceTree(document.body);
  document.body.replaceChildren();
  clearProtectedTabState();
});

test.each([
  {header:"Order Date (month)", paired:false},
  {header:"Order date · Month", paired:true},
])("Indonesian and English dashboards localize $header without changing drill-down", ({header, paired}) => {
  const panel = {title:"Contoh", model:"sale.order", domain:[], groupby:["date_order:month"],
    aggregates:["id:count"], order:"", limit:12};
  const wire = (lang:string, year = 2026) => {
    const series = [{label:"July 2026",value:1350},{label:"October " + year,value:21}];
    const records = series.map(({label,value}, i) => {
      const start = i === 0 ? "2026-06-30 17:00:00" : year + "-09-30 17:00:00";
      const end = i === 0 ? "2026-07-31 17:00:00" : year + "-10-31 17:00:00";
      return {"date_order:month":paired ? [start,label] : label, "id:count":value,
        __extra_domain:[["date_order",">=",start],["date_order","<",end]]};
    });
    return {version:"1.0",createSurface:{catalogId, surfaceId:"one", sendDataModel:false, components:[
      {id:"root",component:"Column",children:["dates","pair"]},
      {id:"dates",component:"Filter",field:"date_order",label:"Order date",kind:"date",panels:[0]},
      {id:"pair",component:"Tabs",children:["chart","list"],labels:["Chart","Table"]},
      {id:"chart",component:"Chart",panel:0,variant:"line"}, {id:"list",component:"Table",panel:0},
    ],dataModel:{lang,title:"Contoh",panels:[panel],prefill:{},artifacts:[],data:[
      {source_model:panel.model, source_domain:[], records, series, labels:{"date_order:month":header}},
    ]}}};
  };
  expect(() => surfaceAnswer(wire("unknown"),"one")).toThrow("receipt");
  const answer = surfaceAnswer(wire("id_ID"), "one");
  const openSource = vi.fn(), host = {company:7,openSource,save:vi.fn(),rpc:{call:vi.fn()}};
  const chat = renderSurface(answer,host);
  const studio = createCanvasStage(undefined,undefined,undefined,undefined,
    (item, close) => renderSurface(item,{...host,close}));
  studio.renderArtifact(answer);
  const english = renderSurface(surfaceAnswer(wire("en_US",2027),"one"),host);
  const texts = (el:HTMLElement, sel:string) => [...el.querySelectorAll(sel)].map(node => node.textContent);
  expect(clientLanguage()).toBe("en_US");
  expect(english.querySelector('[aria-label="Save insight"]')).not.toBeNull();
  expect(texts(english, ".canvas-axis-label")).toEqual(["Jul 2026","Oct 2027"]);
  expect(texts(english, "td:first-child")).toEqual(["July 2026","October 2027"]);
  expect(studio.node.querySelector('[aria-label="Tutup hasil"]')).not.toBeNull();
  for (const root of [chat,studio.node]) {
    expect(root.querySelector('[aria-label="Simpan wawasan"]')).not.toBeNull();
    expect(root.querySelector('[aria-label="Atur ulang filter"]')).not.toBeNull();
    expect(root.querySelector(".ai-surface-filter legend")?.textContent).toBe("Tanggal pesanan");
    expect(texts(root, ".ai-surface-tablist button")).toEqual(["Grafik","Tabel"]);
    expect(texts(root, ".canvas-axis-label")).toEqual(["Jul","Okt"]);
    expect(root.querySelector(".canvas-line-point title")?.textContent).toBe("Juli 2026 · 1.350");
    expect(texts(root, "th > span:first-child")).toEqual(["Tanggal pesanan · Bulan","Jumlah"]);
    expect(texts(root, "td")).toEqual(["Juli 2026","1.350","Oktober 2026","21"]);
    expect(root.querySelector(".canvas-table-count")?.textContent).toBe("2 baris");
  }
  const choice = chat.querySelector<HTMLSelectElement>(".ai-surface-source select")!;
  expect([...choice.options].map(o=>o.textContent)).toEqual(["Semua grup","Juli 2026","Oktober 2026"]);
  choice.selectedIndex = 2;
  chat.querySelector<HTMLButtonElement>(".ai-workspace-reference")!.click();
  expect(openSource).toHaveBeenCalledWith("Contoh",panel.model,[
    ["date_order",">=","2026-09-30 17:00:00"], ["date_order","<","2026-10-31 17:00:00"],
  ]);
  expect(answer.data[0]!.records).toEqual(wire("id_ID").createSurface.dataModel.data[0]!.records);
  english.dispose(); chat.dispose(); studio.dispose();
});

test("a negotiated turn and revision share one live answer in chat and Canvas", async () => {
  let count = 0;
  const request = vi.fn<typeof fetch>().mockImplementation(async (_url, init) => {
    const {request_id} = JSON.parse(String(init!.body));
    count++;
    const result = ui(request_id, "Part " + count);
    result.createSurface.dataModel.title = "Overview " + count;
    return Response.json({session_id:17,text:"View ready",ui:result,ui_revise:count > 1});
  });
  const chat = assistantSession({}, 7, "test", {userId:51, request, history:readHistoryPolicy(history)});
  const views = assistantViews({},chat,7,"test");
  await chat.send("Give me a plan");
  const sent = JSON.parse(String(request.mock.calls[0]![1]!.body));
  expect(sent).toMatchObject({ui_catalog:catalogId,ui_components:[],company_id:7});
  const answer = chat.messages.at(-1)?.canvas;
  if (!isSurface(answer)) throw new Error("Missing negotiated surface");
  expect(answer.surfaceId).toBe(sent.request_id);
  const inline = views.inChat(answer), stage = createCanvasStage(undefined,undefined,undefined,undefined,views.mount);
  document.body.append(inline,stage.node);
  stage.renderArtifact(answer);
  expect(inline.textContent).toContain("Part 1");
  expect(stage.node.textContent).toContain("Part 1");
  await chat.send("Revise the plan");
  expect(chat.messages.at(-1)?.canvas).toBe(answer);
  expect(views.inChat(answer)).toBe(inline);
  expect(inline.textContent).toContain("Part 2");
  expect(stage.node.textContent).toContain("Part 2");
  expect(stage.node.querySelector(".studio-picker option")?.textContent).toContain("Overview 2");
  expect(stage.node.querySelector(".studio-tab")?.textContent).toContain("Overview 2");
  expect(stage.node.querySelectorAll(".ai-surface")).toHaveLength(1);
  expect(stage.node.querySelectorAll(".ai-surface-toolbar .canvas-card-btn-close")).toHaveLength(1);
  expect(inline.querySelector(".canvas-card-btn-close")).toBeNull();
  expect(isSurface(JSON.parse(JSON.stringify(answer)))).toBe(false);
  expect(stage.detectAndRender("```json\n"+ JSON.stringify(answer)+"\n```")).toBe(false);
  expect(window.sessionStorage.getItem("erp.session.ai.51.7.messages")).toBe("[]");
  stage.dispose();
  clearProtectedTabState();
  expect(chat.conversationId).toBeUndefined();
});

test("chat and Canvas save only the latest presentation, and surface a failed write", async () => {
  const request = crypto.randomUUID();
  const wire = {version:"1.0",createSurface:{catalogId,surfaceId:request,sendDataModel:false,components:[
    {id:"root",component:"Row",children:["plot","rows"]},
    {id:"plot",component:"Chart",variant:"line",panel:0},{id:"rows",component:"Table",panel:0},
  ],dataModel:{title:"Report",lang:"id_ID",artifacts:[],prefill:{},panels:[
    {title:"Contoh",model:"sale.order",domain:[],groupby:["state"],aggregates:["id:count"],limit:8,order:""},
  ],data:[{source_model:"sale.order",source_domain:[],records:[{state:"sale","id:count":3}],series:[{label:"sale",value:3}]}]}}};
  const answer = surfaceAnswer(wire,request);
  const call = vi.fn().mockResolvedValueOnce(true).mockRejectedValueOnce(new Error("Denied"));
  const host = {company:7,sessionId:17,rpc:{call}};
  const chat = renderSurface(answer,host), canvas = renderSurface(answer,host);
  chat.querySelector<HTMLButtonElement>(".ai-layout-switch")!.click();
  canvas.querySelector<HTMLButtonElement>(".ai-chart-modes button[aria-pressed=false]")!.click();
  chat.querySelectorAll<HTMLButtonElement>("[role=tab]")[1]!.click();
  await vi.waitFor(() => expect(call).toHaveBeenCalledTimes(1));
  const expected = {together:false,selected:[["root","rows"]],charts:[["plot","bar"]]};
  expect(call).toHaveBeenCalledWith("ai.session","set_dashboard_view",{
    request,view:JSON.stringify(expected),context:{allowed_company_ids:[7]},
  });
  expect(canvas.querySelector("[role=tab][aria-selected=true]")?.textContent).toBe("Tabel");
  canvas.querySelector<HTMLButtonElement>(".ai-layout-switch")!.click();
  await vi.waitFor(() => expect(chat.querySelector("[role=alert]")?.textContent).toContain("gagal disimpan"));
  expect(canvas.querySelector(".ai-surface-pair")).not.toBeNull();
  expect(() => surfaceAnswer(wire,request,undefined,{...expected,records:[]})).toThrow();
  chat.dispose(); canvas.dispose();
});

test.each([catalogId, "other"])("wrong request or unknown catalog %s preserves the safe answer only", async advertised => {
  const request = vi.fn<typeof fetch>().mockResolvedValue(Response.json({
    session_id:12,text:"Summary",ui:ui("wrong-request", "hidden"),ui_revise:false,
    operations:[{name:"Read",model:"sale.order",status:"completed",ids:[]}],
  }));
  const chat = assistantSession({}, 7, "test", {userId:51,request,
    history:readHistoryPolicy({...history,ui_catalog:advertised})});
  await chat.send("Report");
  const sent = JSON.parse(String(request.mock.calls[0]![1]!.body));
  expect(sent.ui_catalog).toBe(advertised === catalogId ? catalogId : undefined);
  const reply = chat.messages.at(-1)!;
  expect(reply.canvas).toBeUndefined();
  expect(reply.text).toContain("Summary");
  expect(reply.text).toContain("unavailable");
  expect(reply.operations?.[0]?.status).toBe("completed");
});

test("a document review returned by resume keeps its own ID, even when no review link is visible", async () => {
  const pending = {name:"Confirm",model:"sale.order",ids:[1],status:"awaiting_approval",approval_request_id:12};
  const after = {name:pending.name,model:pending.model,ids:[1],status:"document_pending"};
  const request = vi.fn<typeof fetch>()
    .mockResolvedValueOnce(Response.json({text:"Review",session_id:17,operations:[pending]}))
    .mockResolvedValueOnce(Response.json({...after,approval_request_id:31}))
    .mockResolvedValueOnce(Response.json(after));
  const chat = assistantSession({}, 7, "test", {userId:51,request,history:readHistoryPolicy(history)});
  await chat.send("Confirm");
  await chat.resumeOperation(12);
  expect(chat.messages.at(-1)?.operations?.[0]?.approval_request_id).toBe(31);
  expect((await chat.resumeOperation(12)).approval_request_id).toBeUndefined();
});
