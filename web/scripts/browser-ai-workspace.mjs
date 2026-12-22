/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
// Exercise the actual addon in Chrome with deterministic HTTP/RPC replies, without PostgreSQL.
import assert from "node:assert/strict";
import { createServer } from "node:http";
import { mkdir, readFile } from "node:fs/promises";
import { fileURLToPath } from "node:url";
import path from "node:path";
import { build } from "esbuild";
import { chromium } from "playwright";

const root = fileURLToPath(new URL("../../", import.meta.url));
const addon = path.join(root, "addons/ai_base/static/src");
const catalogId = "urn:erpforall:assistant:1";
const compiled = await build({
  stdin: { contents: `
    import {workspace} from "${addon}/workspace.ts";
    import {assistantChat} from "${addon}/assistant-chat.ts";
    import {setClientLanguage} from "${root}/addons/web/static/src/client/translate.ts";
    if (location.search === "?locale=id") setClientLanguage("id_ID");
    const rpc = {call:async (model, method, args) => {
      const r = await fetch("/rpc", {method:"POST", body:JSON.stringify({model,method,args})});
      if (!r.ok) throw new Error("RPC failed");
      return r.json();
    }};
    const limits = {turns:80,bytes:131072,message_bytes:4096,saved_sessions:true,workspace_action_id:23,ui_catalog:"${catalogId}"};
    let active;
    const run = job => job().catch(error => {throw error});
    async function openStudio() {
      if (active) return;
      sessionStorage.setItem("fixture.page","studio");
      active = await workspace({currentCompanyId:7,userId:19,csrfToken:"fixture",companies:[],rpc,host:document.querySelector("main"),
        run,openDraft:async (xmlId,defaults)=>{window.saved={xmlId,...defaults}},
        open: async (action, options) => {window.opened=action; window.sourceCompany=options?.sourceCompanyId},action:{params:{company_id:7,sources:[],limit:10,history:limits}}});
    }
    const dock = assistantChat({rpc,userId:19,csrfToken:"fixture",context:{allowed_company_ids:[7]},run,
      openAction:async request=>{window.draft=request},
      navigate:async route=>{ if(route.action === "23") await openStudio(); }
    },async (url,init)=> url === "/erp/ai/assistant/status" ? Response.json({available:true,history:limits}) : fetch(url,init));
    document.querySelector(".systray").append(dock.node);
    if (sessionStorage.getItem("fixture.page") === "studio") await openStudio();
    window.leaveStudio = () => {active.dispose(); active=undefined;sessionStorage.removeItem("fixture.page");};

  `, resolveDir: root, loader: "ts" },
  bundle: true, write: false, format: "esm", target: "es2023",
  alias: {
    "@erpforall/client": path.join(root, "addons/web/static/src/client/public.ts"),
    "@erpforall/elang/abi": path.join(root, "web/src/runtime/abi-impl.ts"),
    "@erpforall/elang": path.join(root, "web/src/index.ts"),
    "@erpforall/expr": path.join(root, "web/packages/expr/src/index.ts"),
    "@erpforall/human-templates": path.join(root, "web/tests/fixtures/client-landmark-templates.ts"),
  },
});
const css = (await Promise.all([
  "addons/web/static/src/client/client.css", "addons/theme_office_blue/static/src/theme.css",
  "addons/ai_base/static/src/assistant-chat.css", "addons/ai_base/static/src/workspace.css", "addons/ai_base/static/src/surface.css",
  "addons/ai_base/static/src/presentation.css", "addons/ai_base/static/src/canvas/canvas-studio.css",
].map(file => readFile(path.join(root,file),"utf8")))).join("\n");
const pending = {name:"crm.lead.action_create_quotation",model:"crm.lead",ids:[6],status:"awaiting_approval",approval_request_id:24};
const done = {...pending,status:"completed",result:{res_model:"sale.order",res_id:32}};
const brief = {canvas_type:"brief",title:"Purchasing rollout",description:"Pilot purchasing with the Jakarta team before opening the workflow to every branch.",data:{sections:[
  {kind:"heading",text:"Pilot scope"},{kind:"paragraph",text:"Start with one purchasing team. Verify supplier records, approval limits and the opening order before expanding to other branches."},
  {kind:"checklist",items:[{label:"Review supplier records",state:"completed"},{label:"Confirm purchase approval limits",state:"active"},{label:"Run the first order",state:"pending"}]},
]}};
const timeline = {canvas_type:"timeline",title:"Pilot milestones",description:"Release in three stages.",data:{items:[
  {label:"Validate master data",when:"Week 1",detail:"Purchasing reviews the supplier list."},{label:"Process pilot orders",when:"Week 2"},{label:"Review and expand",when:"Week 3"},
]}};
const chart = {canvas_type:"chart",title:"Purchase orders by stage",description:"ERP · purchase.order",
  data:{source_model:"purchase.order",source_domain:[],series:[{label:"Request",value:16},{label:"Approved",value:12},{label:"Ordered",value:22}],
    columns:["state","id:count"],records:[{state:"Request","id:count":16},{state:"Approved","id:count":12},{state:"Ordered","id:count":22}]}};
const salesQuestion = "Chart all sales by currency and include the records behind the trend";
const salesChart = {canvas_type:"chart",title:"Sales by currency", data:{
  source_model:"sale.order", source_domain:[["state","=","sale"]], series:[{label:"USD",value:53047.92}]}};
const salesRows = {canvas_type:"table",title:"Supporting records for confirmed sales · 2026-09-15 – 2026-11-30",data:{source_model:"sale.order",
  records:Array.from({length:17},(_,i)=>({id:i+1,name:"Order "+(i+1),currency:"USD",amount:i===16?"5047.92":"3000.00"}))}};
const manyMessages = Array.from({length:50},(_,i)=>[
  {role:"user",text:"Question "+i},{role:"assistant",text:"Earlier answer "+i},
]).flat();
const sourceTable = "<table><tr><th>Reference</th></tr><tr><td>" + "2026110123456789".repeat(6) + "</td></tr></table>";
const salesReply = [
  "**Monthly Sales by Currency**", "",
  "| Month | Currency | Confirmed Sales | Orders |", "| --- | --- | ---: | ---: |",
  "| November 2026 | USD | 53,047.92 | 17 |", "| **Total** | **USD** | **53,047.92** | **17** |", "",
  "1. Review sales", "   - Confirm the period", "",
  "```html", sourceTable, "```", "",
  '<p><em>End of report.</em><img src="/external-resource"><iframe src="/external-resource"></iframe></p>',
].join("\n");
const formQuestion = "Draft a quotation from my selected opportunity";
const dashboardQuestion = "Show order counts with a shared status filter";
const panel = {title:"Orders by status",model:"sale.order",domain:[["active","=",true]],
  groupby:["state"],aggregates:["id:count"],order:"",limit:10};
const dashboardRows = [{state:"draft","id:count":3},{state:"sale","id:count":7}];
const sideBySide = "Tampilkan grafik dan tabel berdampingan";
function dashboard(surfaceId, split) {
  const components = [
    {component:"Column", id:"root", children:["status","views"]},
    {component:"Filter", id:"status", kind:"choice", field:"state", label:"Order status", panels:[0]},
    split ? {component:"Row", id:"views", children:["plotCard","rowsCard"]}
      : {component:"Tabs", id:"views", labels:["Chart","Breakdown"], children:["plot","rows"]},
    {component:"Chart", id:"plot", panel:0, variant:"bar"},
    {component:"Table", id:"rows", panel:0},
  ];
  if (split) {
    components.push({component:"Card", id:"plotCard", children:["plot"]},
      {component:"Card", id:"rowsCard", children:["rows"]});
  }
  const data = [{source_model:panel.model, source_domain:panel.domain, dimensions:panel.groupby,
    measures:[{key:"id:count",label:"Orders"}], records:dashboardRows,
    series:dashboardRows.map(row => ({label:row.state,value:row["id:count"]}))}];
  return {version:"1.0", createSurface:{surfaceId,catalogId,components,sendDataModel:false,
    dataModel:{title:"Order dashboard",panels:[panel],data,artifacts:[],prefill:{}}}};
}
let received = [], approvals = 0, surfaceReads = [], interactions = [];
const server = createServer(async (req,res) => {
  if (req.url === "/fixture.js") {
    res.writeHead(200,{"Content-Type":"text/javascript"}).end(compiled.outputFiles[0].contents); return;
  }
  if (req.url === "/fixture.css") { res.writeHead(200,{"Content-Type":"text/css"}).end(css); return; }
  if (req.method === "POST") {
    const chunks = [];
    for await (const part of req) chunks.push(part);
    const value = JSON.parse(Buffer.concat(chunks).toString("utf8"));
    let reply;
    if (req.url === "/erp/ai/assistant/turn") {
      received.push(value);
      if ([dashboardQuestion,sideBySide].includes(value.message) && value.ui_catalog === catalogId && value.request_id) {
        reply = {session_id:18,text:"Orders by status",ui:dashboard(value.request_id, value.message === sideBySide),ui_revise:false};
      } else if (value.message === formQuestion && value.ui_catalog === catalogId && value.request_id) {
        reply = {session_id:18,text:"Review the quotation",ui_revise:false,
          ui:{version:"1.0",createSurface:{surfaceId:value.request_id,catalogId,sendDataModel:false,
            components:[{id:"root",component:"ActionForm",name:pending.name}],
            dataModel:{title:"Quotation",panels:[],data:[],artifacts:[],prefill:{root:{ids:pending.ids}}}}}};
      } else if (value.message === salesQuestion) reply = {session_id:18,text:salesReply,canvas:salesRows,canvases:[salesChart,salesRows]};
      else reply = value.message === "Prepare a rollout brief and timeline"
        ? {session_id:18,text:"The purchasing pilot has three milestones. Start with the supplier review.",canvases:[brief,chart,timeline],canvas:timeline}
        : {session_id:18,text:"Quotation approval requested.",operations:[pending]};
    } else if (req.url === "/erp/ai/assistant/ui" && value.company_id === 7 && value.session_id === 18
        && value.request_id === received.at(-1)?.request_id && req.headers["x-csrf-token"] === "fixture") {
      interactions.push(value);
      if (value.kind === "describe") reply = {name:pending.name,target:pending.name,readOnly:false,
        inputSchema:{type:"object",required:["ids"],properties:{ids:{type:"array",items:{type:"integer"}}}}};
      if (value.kind === "prepare") reply = {proposal_id:"fixture-preview",name:pending.name,arguments:value.arguments};
      if (value.kind === "confirm" && value.proposal_id === "fixture-preview") reply = {operation:pending};
    } else if (req.url === "/erp/ai/assistant/resume" && value.approval_request_id === 24 && value.company_id === 7) {
      approvals++; reply = done;
    } else if (req.url === "/rpc" && value.model === "ai.insight" && value.method === "erp_surface_queries") {
      const {surface} = JSON.parse(value.args.definition);
      surfaceReads.push(value);
      reply = {panels:surface.panels.map(spec => ({...spec,labels:{state:"Status","id:count":"Orders"},
        method:"web_read_group",args:{domain:spec.domain,groupby:spec.groupby,aggregates:spec.aggregates,
          limit:spec.limit,context:value.args.context}}))};
    } else if (req.url === "/rpc" && value.model === panel.model && value.method === "web_read_group") {
      surfaceReads.push(value);
      const status = value.args.domain.find(term => term[0] === "state")?.[2];
      const groups = dashboardRows.filter(row => !status || (Array.isArray(status) ? status.includes(row.state) : row.state === status))
        .map(row => ({...row,__extra_domain:[["state","=",row.state]]}));
      reply = {groups,length:groups.length};
    } else if (req.url === "/rpc" && value.model === "ai.session" && value.method === "set_dashboard_view"
        && value.args.request === received.at(-1)?.request_id && value.args.context.allowed_company_ids[0] === 7) {
      reply = true;
    } else if (req.url === "/rpc" && value.method === "search_sessions") {
      reply = Array.from({length:20}, (_, i) => ({
        id:18+i, title:i ? "Earlier conversation " + i : salesQuestion, state:"open",
        last_event_at:"2026-11-28T12:00:00Z", anchor:null,
      }));
    } else if (req.url === "/rpc" && value.method === "resume_session" && value.args.id === 18) {
      reply = {id:18, last_seq:2, anchor:null};
    } else if (req.url === "/rpc" && value.method === "conversation_history" && value.args.id === 18) {
      if (received.at(-1)?.message === salesQuestion) reply = {id:18,messages:[...manyMessages,
        {role:"user",text:salesQuestion},{role:"assistant",text:salesReply}
      ]};
      else reply = {id:18,messages:[{role:"user",text:"Create quotation"},{role:"assistant",text:"Quotation approval requested.",operations:[approvals ? done : pending]}]};
    } else { res.writeHead(400).end(); return; }
    res.writeHead(200,{"Content-Type":"application/json"}).end(JSON.stringify(reply)); return;
  }
  const theme = req.url?.split("?")[0] === "/blue" ? ' data-office-theme="office-blue"' : "";
  res.writeHead(200,{"Content-Type":"text/html"}).end(`<!doctype html><html lang="en"${theme}><head><title>AI workspace</title><meta name="viewport" content="width=device-width,initial-scale=1"><link rel="stylesheet" href="/fixture.css"></head><body><div class="erp-client"><header class="app-bar" data-client-header><div class="systray"></div></header><nav class="app-navigation" data-client-navigation></nav><div class="client-notice" data-client-notice></div><main id="erp-content" data-client-content><section class="control-panel"><h1>AI Assistant</h1></section></main></div><script src="/fixture.js" type="module"></script></body></html>`);
});
await new Promise(resolve => server.listen(0, "127.0.0.1", resolve));
async function checkEmbeddedTable(table) {
  const layout = await table.evaluate(async el => {
    // The dock scales in. Compare its final dimensions with unscaled clientWidth.
    await Promise.all((el.closest(".ai-chat-dock")?.getAnimations() ?? []).map(animation => animation.finished));
    const headings = Array.from(el.tHead.rows[0].cells, cell => cell.getBoundingClientRect());
    const first = el.tBodies[0].rows[0].getBoundingClientRect();
    return {
      headerBottom: Math.max(...headings.map(cell => cell.bottom)), firstTop: first.top,
      tableWidth: el.getBoundingClientRect().width, regionWidth: el.parentElement.clientWidth,
    };
  });
  assert.ok(layout.headerBottom <= layout.firstTop + 1, "embedded headings overlap report rows: " + JSON.stringify(layout));
  assert.ok(layout.tableWidth >= layout.regionWidth - 1, "report does not fill its scroll region: " + JSON.stringify(layout));
}
async function checkDashboard(page, input, width) {
  const warnings = [];
  const capture = async name => {
    if (!process.env.ERP_CANVAS_SCREENSHOTS) return;
    const theme = await page.evaluate(() => document.documentElement.dataset.officeTheme || "default");
    await page.screenshot({animations:"disabled", path:path.join(process.env.ERP_CANVAS_SCREENSHOTS,name+"-"+theme+"-"+width+".png")});
  };
  page.on("console", entry => {
    if (["warning","error"].includes(entry.type())) warnings.push(entry.text());
  });
  const before = received.length;
  surfaceReads = [];
  await page.evaluate(() => window.leaveStudio());
  await page.getByRole("button",{name:"AI Assistant",exact:true}).click();
  await page.getByRole("button",{name:"New chat",exact:true}).click();
  await input.fill(dashboardQuestion);
  await input.press("Enter");
  const dock = page.locator("#ai-assistant-dock .ai-surface");
  const status = scope => scope.getByRole("button", {name:/^Order status · /});
  const fits = scope => scope.evaluate(el => el.scrollWidth <= el.clientWidth + 1 &&
    el.getBoundingClientRect().right <= innerWidth + 1 && document.documentElement.scrollWidth <= innerWidth + 1);
  await status(dock).waitFor();
  assert.deepEqual(await dock.locator(".ai-surface-bars dd:visible").allTextContents(), ["3","7"]);
  assert.ok(await fits(dock), "The dock dashboard should fit the viewport");
  await status(dock).click();
  await dock.getByRole("checkbox",{name:"sale"}).check();
  await dock.getByRole("button",{name:"Apply",exact:true}).click();
  await dock.locator(".ai-surface-bars dd").first().waitFor();
  assert.deepEqual(await dock.locator(".ai-surface-bars dd:visible").allTextContents(), ["7"]);
  await dock.getByRole("tab", {name:"Breakdown"}).click();
  assert.deepEqual(await dock.getByRole("cell").allTextContents(), ["sale","7"]);
  await dock.getByRole("button",{name:"Save insight"}).click();
  const draft = await page.evaluate(() => window.draft);
  assert.equal(draft.xmlId,"ai_base.insight_action");
  const saved = JSON.parse(draft.context.default_definition);
  assert.deepEqual(saved.surface.panels,[panel]);
  assert.deepEqual(Object.keys(saved.surface).sort(),["catalogId","components","panels","version"]);
  await page.getByRole("button",{name:"Open Canvas Studio",exact:true}).click();
  await page.locator(".ai-workspace-shell").waitFor();
  if (width < 800) await page.getByRole("button",{name:"Canvas",exact:true}).click();
  const canvas = page.locator(".canvas-studio .ai-surface");
  await canvas.getByRole("table").waitFor();
  assert.equal(await status(canvas).textContent(), "sale");
  assert.equal(await canvas.getByRole("tab", {name:"Breakdown"}).getAttribute("aria-selected"), "true");
  assert.ok(await fits(canvas), "The Canvas dashboard should fit the viewport");
  await canvas.getByRole("button",{name:"Save insight"}).click();
  assert.deepEqual(await page.evaluate(() => window.saved),
    {xmlId:draft.xmlId,name:draft.context.default_name,definition:draft.context.default_definition});
  await canvas.getByRole("button", {name:"Open source records"}).click();
  assert.deepEqual(await page.evaluate(() => [window.opened.res_model,window.opened.domain,window.sourceCompany]),
    [panel.model, [...panel.domain,["state","=","sale"]], 7]);
  await canvas.getByRole("button",{name:"Reset filters"}).click();
  await canvas.getByRole("cell",{name:"draft"}).waitFor();
  assert.equal(await canvas.locator("tbody tr").count(),2);
  assert.equal(await status(canvas).textContent(),"All");
  assert.deepEqual(surfaceReads.map(r => r.method), ["erp_surface_queries","web_read_group","erp_surface_queries","web_read_group"]);
  assert.ok(surfaceReads.every(r => JSON.stringify(r.args.context.allowed_company_ids) === "[7]"));
  assert.equal(received.length, before + 1, "Filters and handoff must not invoke the provider again");
  await capture("dashboard");
  await status(canvas).click();
  await canvas.getByRole("checkbox",{name:"draft"}).check();
  await canvas.getByRole("checkbox",{name:"sale"}).check();
  assert.equal(surfaceReads.length, 4);
  await canvas.getByRole("button",{name:"Apply",exact:true}).click();
  await canvas.getByRole("cell",{name:"sale"}).waitFor();
  assert.deepEqual(surfaceReads.at(-1).args.domain,[...panel.domain,["state","in",["draft","sale"]]]);
  assert.equal(surfaceReads.length, 6);
  assert.equal(await status(canvas).textContent(),"draft, sale");
  await status(canvas).press("Enter");
  await canvas.getByRole("checkbox",{name:"draft"}).press("Escape");
  assert.equal(await status(canvas).getAttribute("aria-expanded"),"false");
  assert.equal(received.length, before + 1);
  await canvas.getByRole("tab", {name:"Chart"}).click();
  assert.equal(await canvas.locator(width < 800 ? ".ai-surface-bars dd:visible" : ".canvas-bar:visible").count(), 2);
  assert.equal(await canvas.getByRole("tab", {name:"Chart"}).getAttribute("aria-selected"), "true");
  assert.ok(await fits(canvas), "The chart and source controls should fit the viewport");
  await capture("chart");
  await canvas.getByRole("button", {name:"Line chart", exact:true}).press("Enter");
  const line = canvas.locator(".canvas-line-chart svg");
  assert.equal(await line.locator(".canvas-line-point").count(), 2);
  assert.ok(await fits(canvas), "Switching the chart must preserve narrow layouts");
  await line.press("End");
  assert.equal(await canvas.locator(".canvas-chart-detail").textContent(), "sale · 7");
  await line.press("Escape");
  assert.equal(await canvas.locator(".canvas-chart-detail").textContent(), "");
  const savedBar = page.waitForResponse(response => {
    if (!response.url().endsWith("/rpc")) return false;
    const call = response.request().postDataJSON();
    return call.method === "set_dashboard_view" && JSON.parse(call.args.view).charts[0]?.[1] === "bar";
  });
  await canvas.getByRole("button", {name:"Bar chart", exact:true}).click();
  const response = await savedBar;
  assert.equal(await response.json(), true);
  assert.deepEqual(JSON.parse(response.request().postDataJSON().args.view),
    {together:false,selected:[["views","plot"]],charts:[["plot","bar"]]});
  assert.equal(surfaceReads.length, 6);
  assert.equal(received.length, before + 1);
  interactions = [];
  if (width < 800) await page.getByRole("button",{name:"Chat",exact:true}).click();
  await input.fill(formQuestion);
  await input.press("Enter");
  const form = page.locator(".ai-workspace-message .ai-action-form");
  await form.getByRole("button",{name:"Review action"}).click();
  await form.getByText("Review before confirming").waitFor();
  assert.deepEqual(interactions.map(step => step.kind), ["describe","prepare"]);
  assert.deepEqual(interactions[1].arguments,{ids:pending.ids});
  if (width < 800) await page.getByRole("button",{name:"Canvas",exact:true}).click();
  const preview = page.locator(".canvas-studio .ai-action-form");
  await capture("review");
  await preview.getByRole("button",{name:"Confirm action"}).click();
  await preview.getByRole("button",{name:"View approval"}).click();
  assert.deepEqual(await page.evaluate(() => [window.opened.res_model,window.opened.res_id]),["approval.request.view",24]);
  await preview.getByRole("button",{name:"Check approval"}).click();
  await preview.getByRole("button",{name:"Open record"}).click();
  assert.deepEqual(await page.evaluate(() => [window.opened.res_model,window.opened.res_id]),["sale.order",32]);
  assert.deepEqual(interactions.map(step => step.kind), ["describe","prepare","confirm"]);
  assert.equal(interactions[2].arguments,undefined);
  assert.equal(await form.getByRole("button",{name:"Confirm action",includeHidden:true}).count(),0);
  assert.equal(received.length,before + 2);
  assert.deepEqual(warnings, []);
}
// Exercise the same panel widths in a dock and in a multi-source Canvas grid.
async function checkDashboardWidths(browser) {
  const page = await browser.newPage({viewport:{width:1550,height:950}});
  await page.setContent('<main class="ai-surface"></main>');
  await page.addStyleTag({content:css});
  const surface = page.locator(".ai-surface");
  const sources = ["Confirmed sales orders", "Confirmed purchase orders", "Posted customer invoices", "Vendor bills"];
  const card = `<div class="ai-surface-metric"><div class="ai-surface-panel">
    <dl class="studio-metrics"><div><dt>Amount</dt><dd>123.456.789,25</dd></div>
    <div><dt>Count</dt><dd>125</dd></div></dl></div></div>`;
  for (const [width, count] of [[580,2],[1100,3],[1400,4]]) {
    await surface.evaluate((root, {width, count, card, sources}) => {
      root.style.width = width + "px";
      root.innerHTML = `<div class="ai-surface-grid">${card.repeat(count)}</div>
        <div class="ai-surface-tabs"><div class="ai-surface-tablist">${sources.map(label =>
          `<button class="erp-button">${label} · IDR</button>`).join("")}</div>
        <div class="ai-surface-row"><div class="ai-surface-chart">Chart</div>
        <div class="ai-surface-table">Table</div></div></div>`;
    }, {width,count,card,sources});
    assert.ok(await surface.locator("dd").evaluateAll(nodes => nodes.length && nodes.every(el =>
      el.scrollWidth <= el.clientWidth + 1 && el.clientHeight <= parseFloat(getComputedStyle(el).lineHeight) + 1)),
    `Each amount and count should fit on one line at ${width}px`);
    assert.ok(await surface.locator(".ai-surface-tablist").evaluate(el => el.scrollWidth <= el.clientWidth + 1));
    const chart = await surface.locator(".ai-surface-chart").boundingBox();
    const table = await surface.locator(".ai-surface-table").boundingBox();
    assert.equal(table.y >= chart.y + chart.height - 1, width === 580);
  }
  await page.close();
}
let browser;
try {
  browser = await chromium.launch({headless:true,...(process.env.CHROME_BIN && {executablePath:process.env.CHROME_BIN})});
  await checkDashboardWidths(browser);
  for (const theme of ["default","blue"]) for (const width of [390,1280]) {
    received = []; approvals = 0;
    const page = await browser.newPage({viewport:{width,height:850}});
    const errors = [], embeddedRequests = [];
    page.on("request", request => {
      if (new URL(request.url()).pathname === "/external-resource") embeddedRequests.push(request.url());
    });
    page.on("pageerror", e => errors.push(e.message));
    await page.goto(`http://127.0.0.1:${server.address().port}/${theme}`);
    const input = page.getByRole("textbox", {name:"Message to AI Assistant"});
    await page.getByRole("button",{name:"AI Assistant",exact:true}).click();
    await input.fill("Create quotation");
    await page.getByRole("button",{name:"Open Canvas Studio"}).click();
    await page.locator("main textarea").waitFor();
    assert.equal(await input.count(),1);
    assert.equal(await input.inputValue(),"Create quotation");
    assert.equal(await page.locator("#ai-assistant-dock").count(),0);
    await input.press("Enter");
    await page.getByRole("button",{name:"View approval"}).click();
    assert.equal(await page.evaluate(() => window.opened.res_id),24);
    await page.reload();
    await page.getByRole("button",{name:"Check approval"}).click();
    await page.getByRole("button",{name:"Open record"}).click();
    assert.deepEqual(await page.evaluate(() => [window.opened.res_model,window.opened.res_id]),["sale.order",32]);
    await input.fill("Show its status");
    await input.press("Enter");
    await page.waitForFunction(() => document.querySelectorAll(".ai-operation").length === 2);
    assert.equal(received.length,2);
    assert.equal(received[1].session_id,18);
    assert.equal(received[1].history,undefined);
    assert.equal(approvals,1);
    await page.getByRole("button",{name:"New chat"}).click();
    const fresh = page.getByRole("log");
    assert.equal(await fresh.getByRole("article").count(),0);
    await fresh.getByRole("heading",{name:"Where should we start?"}).waitFor();
    assert.equal(await input.evaluate(el => document.activeElement === el),true);
    assert.equal(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth),true);
    await input.fill("Prepare a rollout brief and timeline");
    await input.press("Enter");
    await page.getByRole("button",{name:"Open Purchasing rollout",exact:true}).click();
    await page.getByRole("heading",{name:"Pilot scope"}).waitFor();
    const focus = page.getByRole("button",{name:"Enter focus mode"});
    await focus.click();
    await page.getByRole("dialog",{name:"Canvas Studio"}).waitFor();
    await page.keyboard.press("Escape");
    await focus.waitFor();
    if (process.env.ERP_CANVAS_SCREENSHOTS) {
      await mkdir(process.env.ERP_CANVAS_SCREENSHOTS,{recursive:true});
      await page.screenshot({path:path.join(process.env.ERP_CANVAS_SCREENSHOTS,theme+"-"+width+".png")});
    }
    if (width < 800) await page.getByRole("button",{name:"Chat",exact:true}).click();
    await page.getByRole("button",{name:"Open Purchase orders by stage",exact:true}).click();
    await page.getByRole("button",{name:"Open source records"}).click();
    assert.equal(await page.evaluate(()=>window.opened.res_model),"purchase.order");
    assert.equal(await page.evaluate(()=>Object.hasOwn(window.opened, "context")),false);
    assert.deepEqual(await page.evaluate(()=>window.opened.domain),[]);
    assert.equal(await page.evaluate(()=>window.sourceCompany),7);
    if (width < 800) await page.getByRole("button",{name:"Chat",exact:true}).click();
    await page.getByRole("button",{name:"Open Pilot milestones",exact:true}).click();
    await page.getByText("Validate master data",{exact:true}).waitFor();
    assert.equal(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth),true);
    await page.evaluate(()=>window.leaveStudio());
    assert.equal(await page.locator("#ai-assistant-dock").count(),0);
    await page.getByRole("button",{name:"AI Assistant",exact:true}).click();
    assert.equal(await input.count(),1);
    assert.equal(await page.locator("#ai-assistant-dock").count(),1);
    await input.fill(salesQuestion);
    await input.press("Enter");
    async function checkSalesReply() {
      const reply = page.getByRole("log").locator(".ai-reply-prose").filter({hasText:"Monthly Sales by Currency"});
      const table = reply.getByRole("table").first();
      await table.waitFor();
      await checkEmbeddedTable(table);
      assert.deepEqual(await table.getByRole("columnheader").allTextContents(),["Month","Currency","Confirmed Sales","Orders"]);
      assert.deepEqual(await table.getByRole("row").last().getByRole("cell").allTextContents(),["Total","USD","53,047.92","17"]);
      assert.equal(await table.locator("strong").first().evaluate(el => getComputedStyle(el).display),"inline");
      assert.equal(await reply.locator("ol ul li").innerText(),"Confirm the period");
      assert.equal(await reply.getByText("View source",{exact:true}).count(),1);
      assert.equal(await reply.locator("img,iframe").count(),0);
      if (width === 390) {
        const wide = reply.locator(".ai-reply-table").last();
        assert.ok(await wide.evaluate(el => el.scrollWidth > el.clientWidth));
        assert.ok(await reply.evaluate(el => el.closest('[role="log"]').scrollWidth <= el.closest('[role="log"]').clientWidth + 1));
      }
    }
    await checkSalesReply();
    const summary = page.getByText("View source",{exact:true});
    await summary.focus();
    await page.keyboard.press("Enter");
    assert.equal(await page.locator("details[open] code").innerText(),sourceTable);
    await page.keyboard.press("Enter");
    await page.getByRole("button",{name:"Open Canvas Studio"}).click();
    await checkSalesReply();
    const studio = page.locator(".canvas-studio");
    assert.equal(await page.locator(".ai-workspace-shell").getAttribute("data-pane"),"chat");
    if (width === 390) {
      const group = page.getByRole("group", {name:"Workspace view"});
      const [chatTab, canvasTab] = await Promise.all([
        group.getByRole("button", {name:"Chat", exact:true}).boundingBox(),
        group.getByRole("button", {name:"Canvas", exact:true}).boundingBox(),
      ]);
      assert.ok(chatTab && canvasTab);
      assert.ok(Math.abs(chatTab.y - canvasTab.y) <= 1 && Math.abs(chatTab.width - canvasTab.width) <= 1,
        "mobile workspace controls must share one evenly divided row");
      assert.ok(chatTab.x + chatTab.width <= canvasTab.x && chatTab.height >= 44 && canvasTab.height >= 44);
      await group.getByRole("button",{name:"Canvas",exact:true}).click();
    }
    await studio.getByRole("heading",{name:"Sales by currency"}).waitFor();
    assert.equal(await studio.getByRole("tabpanel").locator(".canvas-bar").count(),1);
    assert.match(await studio.getByRole("tabpanel").locator(".canvas-chart").textContent(),/USD/);
    if (width === 390) await page.getByRole("button",{name:"Chat",exact:true}).click();
    const openRecords = page.getByRole("button",{name:"Open " + salesRows.title,exact:true});
    assert.ok(await openRecords.evaluate(el => el.getBoundingClientRect().right <= el.parentElement.getBoundingClientRect().right + 1),
      "long Canvas titles must fit the conversation");
    await openRecords.click();
    assert.equal(await studio.getByRole("row").count(),18);
    await checkEmbeddedTable(studio.getByRole("tabpanel").getByRole("table"));
    if (width === 390) await page.getByRole("button",{name:"Chat",exact:true}).click();
    await page.reload();
    await checkSalesReply();
    assert.equal(await input.count(),1);
    await page.getByRole("button",{name:"New chat",exact:true}).click();
    await page.getByRole("button",{name:"History",exact:true}).click();
    const sessionList = page.getByRole("region",{name:"Session list"});
    await sessionList.getByRole("button",{name:"Resume Earlier conversation 19"}).waitFor({state:"attached"});
    await sessionList.focus();
    await page.keyboard.press("End");
    await page.waitForFunction(()=>document.querySelector(".ai-session-body").scrollTop > 0);
    assert.equal(await page.evaluate(()=>document.scrollingElement.scrollTop),0);
    await page.getByRole("button",{name:"Resume " + salesQuestion,exact:true}).click();
    await checkSalesReply();
    const thread = page.locator(".ai-workspace-thread");
    assert.equal(await thread.locator("article").count(),102);
    assert.ok(await thread.evaluate(el=>el.scrollHeight - el.scrollTop - el.clientHeight <= 8));
    async function insideViewport() {
      assert.ok(await page.evaluate(()=> document.scrollingElement.scrollHeight <= innerHeight + 1));
      const box = await input.boundingBox();
      assert.ok(box && box.y >= 0 && box.y + box.height <= 851);
    }
    await insideViewport();
    await page.locator(".erp-client").evaluate(el=>el.classList.add("office-sidebar-hidden"));
    await insideViewport();
    await thread.evaluate(el=>{el.scrollTop=120;});
    await input.fill(salesQuestion);
    await input.press("Enter");
    const jump = page.getByRole("button",{name:"Jump to latest message"});
    await jump.waitFor();
    assert.equal(await thread.evaluate(el=>el.scrollTop),120);
    await jump.click();
    assert.ok(await thread.evaluate(el=>el.scrollHeight - el.scrollTop - el.clientHeight <= 8));
    await openRecords.last().click();
    const canvasContent = studio.getByRole("region",{name:"Canvas content"});
    const initialChatScroll = await thread.evaluate(el=>el.scrollTop);
    await canvasContent.focus();
    await page.keyboard.press("End");
    await page.waitForFunction(()=>document.querySelector(".canvas-cards-grid").scrollTop > 0);
    assert.equal(await thread.evaluate(el=>el.scrollTop), initialChatScroll);
    assert.equal(await page.evaluate(()=>document.scrollingElement.scrollTop),0);
    await checkDashboard(page, input, width);
    await page.evaluate(() => sessionStorage.clear());
    await page.goto(`http://127.0.0.1:${server.address().port}/${theme}?locale=id`);
    await page.getByRole("button",{name:"Asisten AI",exact:true}).click();
    const prompt = page.getByRole("textbox",{name:"Pesan untuk Asisten AI"});
    await prompt.fill(sideBySide);
    await prompt.press("Enter");
    const localized = page.locator("#ai-assistant-dock .ai-surface");
    await localized.getByRole("button",{name:"Simpan wawasan"}).waitFor();
    await localized.getByRole("button",{name:"Status pesanan · Semua"}).click();
    await localized.getByRole("checkbox",{name:"sale"}).check();
    await localized.getByRole("button",{name:"Terapkan",exact:true}).click();
    const stacked = scope => scope.evaluate(el => {
      const plot = el.querySelector(".ai-surface-chart").getBoundingClientRect();
      const table = el.querySelector(".ai-surface-table").getBoundingClientRect();
      return table.top >= plot.bottom - 1;
    });
    await localized.getByRole("cell",{name:"sale"}).waitFor();
    assert.ok(await stacked(localized), "Chart and table should stack in the narrow dock");
    await page.getByRole("button",{name:"Buka Canvas Studio"}).click();
    if (width < 800) await page.getByRole("button",{name:"Canvas",exact:true}).click();
    const report = page.locator(".canvas-studio .ai-surface");
    const sources = report.getByRole("button",{name:"Buka data sumber"});
    await sources.nth(1).waitFor();
    assert.equal(await sources.count(),2);
    assert.deepEqual(await report.getByRole("cell").allTextContents(), ["sale","7"]);
    assert.equal(await stacked(report), width < 800);
    assert.ok(await report.evaluate(el => el.scrollWidth <= el.clientWidth + 1));
    await report.getByRole("button",{name:"Atur ulang filter"}).click();
    await report.getByRole("cell",{name:"draft"}).waitFor();
    assert.deepEqual(embeddedRequests,[]);
    assert.deepEqual(errors,[]);
    console.log(`${theme} ${width}px: conversation and Canvas scroll independently, composer stays in view, sales chart and 17 supporting records render. History, formatted replies, focus mode, approvals, dashboard filters, reusable definitions, dock handoff and reviewed form passed.`);
    await page.close();
  }
} finally {
  await browser?.close();
  await new Promise(resolve => server.close(resolve));
}
