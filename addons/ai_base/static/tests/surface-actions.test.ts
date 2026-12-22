/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
import { afterEach, expect, test, vi } from "vitest";
import { setClientLanguage } from "../../../web/static/src/client/translate.js";
import type { AssistantSession } from "../src/assistant-session.js";
import { disposeSurfaceTree, renderSurface, type SurfaceArtifact, type SurfaceHost } from "../src/surface.js";

const identity = {company_id: 4, session_id: 7, request_id: "10000000-0000-4000-8000-000000000001"};
const proposal = "20000000-0000-4000-8000-000000000002";

afterEach(() => {
  disposeSurfaceTree(document.body);
  document.body.replaceChildren();
  vi.unstubAllGlobals();
  setClientLanguage("en_US");
});

function form(properties: Record<string, unknown>, readOnly = false, prefill = {},
  name = readOnly ? "sale.order.summary" : "sale.order.action_confirm") {
  const inputSchema = {type:"object", properties, required:Object.keys(properties)};
  const request = vi.fn<typeof fetch>().mockResolvedValueOnce(Response.json({name, target:name, readOnly, inputSchema}));
  vi.stubGlobal("fetch", request);
  const chat = {conversationId:identity.session_id, resumeOperation:vi.fn()};
  const call = vi.fn(), open = vi.fn(), save = vi.fn();
  const host: SurfaceHost = {
    company:identity.company_id, sessionId:identity.session_id, requestId:identity.request_id,
    token:"fixture", chat:chat as unknown as AssistantSession, rpc:{call}, open, save, run:job => void job(),
  };
  const artifact: SurfaceArtifact = {title:"Orders", data:[], prefill:{root:prefill}, definition:JSON.stringify({surface:{
    version:"1.0", catalogId:"urn:erpforall:assistant:1", panels:[],
    components:[{id:"root", component:"ActionForm", name}],
  }})};
  const root = renderSurface(artifact, host);
  document.body.append(root);
  const body = (i: number) => JSON.parse(String(request.mock.calls[i]![1]!.body));
  return {root, artifact, host, name, request, body, chat, call, open, save};
}

function button(root: HTMLElement, title: string) {
  const match = [...root.querySelectorAll("button")].find(item => item.textContent === title);
  if (!match) throw new Error("Missing button " + title);
  return match;
}

test("a read collects typed inputs and returns inert text without confirmation", async () => {
  const {root, name, request, body} = form({amount:{type:"number"}, active:{type:"boolean"}}, true);
  const run = await vi.waitFor(() => button(root, "Run report"));
  expect(request.mock.calls[0]?.[0]).toBe("/erp/ai/assistant/ui");
  expect(request.mock.calls[0]?.[1]).toMatchObject({method:"POST", credentials:"same-origin", cache:"no-store"});
  expect(body(0)).toEqual({...identity, kind:"describe", name});
  const amount = root.querySelector<HTMLInputElement>("input[type=number]")!;
  amount.value = "12.50"; amount.dispatchEvent(new Event("input"));
  root.querySelector<HTMLInputElement>("input[type=checkbox]")!.click();
  request.mockResolvedValueOnce(Response.json({result:"<b>summary</b>"}));
  run.click();
  await vi.waitFor(() => expect(root.querySelector("dd")?.textContent).toBe("<b>summary</b>"));
  expect(root.querySelector("b")).toBeNull();
  root.querySelector<HTMLInputElement>("input[type=number]")!.dispatchEvent(new Event("input"));
  expect(root.querySelector("dd")).toBeNull();
  expect(body(1)).toEqual({...identity, kind:"prepare", name, arguments:{amount:12.5,active:true}});
  expect(root.textContent).not.toContain("Confirm action");
  expect(request).toHaveBeenCalledTimes(2);
});

test("two mounts share edits and require one explicit confirmation for the latest preview", async () => {
  const {root, artifact, host, name, request, body, open, save} = form({note:{type:"string"}}, false, {note:"Draft"});
  const second = renderSurface(artifact, host);
  document.body.append(second);
  const review = await vi.waitFor(() => button(root, "Review action"));
  const input = root.querySelector("input")!;
  expect(input.value).toBe("Draft");
  input.value = "First"; input.dispatchEvent(new Event("input"));
  expect(second.querySelector("input")?.value).toBe("First");
  request.mockResolvedValueOnce(Response.json({name,proposal_id:proposal,arguments:{note:"First"}}));
  review.click(); review.click();
  (await vi.waitFor(() => button(second, "Edit"))).click();
  expect(body(1)).toEqual({...identity, kind:"prepare", name, arguments:{note:"First"}});
  expect(request).toHaveBeenCalledTimes(2);
  expect(root.textContent).not.toContain("Confirm action");
  const edited = second.querySelector("input")!;
  edited.value = "Final"; edited.dispatchEvent(new Event("input"));
  const latest = "30000000-0000-4000-8000-000000000003";
  request.mockResolvedValueOnce(Response.json({name,proposal_id:latest,arguments:{note:"Reviewed"}}));
  button(second, "Review action").click();
  const confirm = await vi.waitFor(() => button(root, "Confirm action"));
  expect(body(2)).toEqual({...identity, kind:"prepare", name, arguments:{note:"Final"}});
  expect(root.querySelector("dd")?.textContent).toBe("Reviewed");
  expect(root.textContent).toContain("Company #4");
  expect(request).toHaveBeenCalledTimes(3);
  button(second, "Save insight").click();
  expect(JSON.parse(save.mock.calls[0]![1])).toEqual(JSON.parse(artifact.definition));
  request.mockResolvedValueOnce(Response.json({operation:{name,model:"sale.order",ids:[24],status:"completed"}}));
  confirm.click(); confirm.click();
  (await vi.waitFor(() => button(second, "Open record"))).click();
  expect(body(3)).toEqual({...identity, kind:"confirm", proposal_id:latest});
  expect(request).toHaveBeenCalledTimes(4);
  expect(open).toHaveBeenCalledWith(expect.objectContaining({res_model:"sale.order",res_id:24}),{sourceCompanyId:4});
  expect(root.textContent).toContain("completed");
  expect(second.textContent).not.toContain("Confirm action");
});

test("the picker only submits a selected ID from a company-scoped search", async () => {
  const {root, name, request, call, body} = form({ids:{type:"array",items:{type:"integer"}}});
  (await vi.waitFor(() => button(root, "Review action"))).click();
  expect(root.querySelector("[role=alert]")?.textContent).toContain("Choose");
  expect(request).toHaveBeenCalledTimes(1);
  const input = root.querySelector<HTMLInputElement>("input[type=search]")!;
  input.value = " SO ";
  call.mockResolvedValueOnce([{id:23,display_name:"SO-023"}]);
  input.dispatchEvent(new KeyboardEvent("keydown",{key:"Enter"}));
  const choose = await vi.waitFor(() => button(root,"SO-023 · #23"));
  expect(call).toHaveBeenCalledWith("sale.order","web_name_search",expect.objectContaining({
    name:"SO",limit:10,context:{allowed_company_ids:[4]},
  }),expect.objectContaining({signal:expect.anything()}));
  expect(request).toHaveBeenCalledTimes(1);
  choose.click();
  request.mockResolvedValueOnce(Response.json({message:"Action is no longer available."},{status:403}));
  button(root,"Review action").click();
  await vi.waitFor(() => expect(root.querySelector("[role=alert]")?.textContent).toContain("no longer available"));
  expect(body(1)).toEqual({...identity,kind:"prepare",name,arguments:{ids:[23]}});
  expect(root.textContent).not.toContain("Confirm action");
  expect(request).toHaveBeenCalledTimes(2);
});

test("the action has a readable title and shows its exact server method before confirmation", async () => {
  const {root, name, request} = form({note:{type:"string"}}, false, {note:"Review this order"});
  const review = await vi.waitFor(() => button(root,"Review action"));
  expect(root.querySelector(".ai-action-heading h4")?.textContent).toBe("Confirm");
  expect(root.querySelector(".ai-action-heading small")?.textContent).toBe("Sale order · Company #4");
  expect(review.classList.contains("erp-button-primary")).toBe(true);
  request.mockResolvedValueOnce(Response.json({name,proposal_id:proposal,arguments:{note:"Reviewed"}}));
  review.click();
  const confirm = await vi.waitFor(() => button(root,"Confirm action"));
  expect(root.querySelector(".ai-action-review code")?.textContent).toBe(name);
  expect(root.querySelector(".ai-action-review dd")?.textContent).toBe("Reviewed");
  expect(confirm.classList.contains("erp-button-primary")).toBe(true);
  expect(button(root,"Edit").classList.contains("erp-button-primary")).toBe(false);
});

test("an approval receipt opens the native request and resumes without resubmitting", async () => {
  const {root, name, request, open, chat} = form({});
  request.mockResolvedValueOnce(Response.json({name,proposal_id:proposal,arguments:{}}))
    .mockResolvedValueOnce(Response.json({operation:{name,model:"sale.order",ids:[2],status:"awaiting_approval",approval_request_id:35}}));
  (await vi.waitFor(() => button(root, "Review action"))).click();
  (await vi.waitFor(() => button(root, "Confirm action"))).click();
  (await vi.waitFor(() => button(root, "View approval"))).click();
  expect(root.querySelector('[role=status][data-tone=warning]')?.textContent).toBe("Awaiting approval");
  expect(open).toHaveBeenCalledWith(expect.objectContaining({res_model:"approval.request.view",res_id:35}),{sourceCompanyId:4});
  chat.resumeOperation.mockResolvedValueOnce({name,model:"sale.order",ids:[2],status:"completed"});
  button(root, "Check approval").click();
  await vi.waitFor(() => expect(root.textContent).toContain("completed"));
  expect(root.querySelector('[role=status][data-tone=success]')?.textContent).toBe("Action completed");
  expect(chat.resumeOperation).toHaveBeenCalledWith(35);
  expect(request).toHaveBeenCalledTimes(3);
  expect(root.textContent).not.toContain("Check approval");
});

test("a preview from a different conversation cannot send a confirmation", async () => {
  const {root, name, request, chat} = form({});
  request.mockResolvedValueOnce(Response.json({name,proposal_id:proposal,arguments:{}}));
  (await vi.waitFor(() => button(root,"Review action"))).click();
  const confirm = await vi.waitFor(() => button(root,"Confirm action"));
  chat.conversationId++;
  confirm.click();
  await vi.waitFor(() => expect(root.querySelector("[role=alert]")?.textContent).toContain("original conversation"));
  expect(request).toHaveBeenCalledTimes(2);
});

test("unsupported fields fail visibly and never expose a submit button", async () => {
  const {root, request} = form({payload:{type:"object"}});
  await vi.waitFor(() => expect(root.textContent).toContain("Unsupported assistant form field"));
  expect(root.textContent).not.toContain("Review action");
  expect(request).toHaveBeenCalledTimes(1);
});

test("multi-step workflows request a schema only for an explicitly opened form", async () => {
  const {artifact, host, root, request, name} = form({});
  await vi.waitFor(() => button(root, "Review action"));
  root.dispose();
  request.mockClear();
  const spec = JSON.parse(artifact.definition);
  spec.surface.components = [
    {id:"root", component:"Stepper", children:["first","next"], labels:["Confirm","Invoice"]},
    {id:"first",component:"ActionForm",name},
    {id:"next",component:"ActionForm",name:"account.move.action_post"},
  ];
  const wizard = renderSurface({...artifact,definition:JSON.stringify(spec)},host);
  document.body.append(wizard);
  expect(request).not.toHaveBeenCalled();
  button(wizard,"Next").click();
  request.mockResolvedValueOnce(Response.json({name:"account.move.action_post",target:"account.move.action_post",
    readOnly:false,inputSchema:{type:"object",properties:{}}}));
  button(wizard.querySelector<HTMLElement>(".ai-surface-stepper > div:last-child")!,"Open form").click();
  await vi.waitFor(() => button(wizard,"Review action"));
  expect(request).toHaveBeenCalledOnce();
  expect(JSON.parse(String(request.mock.calls[0]![1]!.body)).name).toBe("account.move.action_post");
});

test("an Indonesian contact form orders labels without translating method names, values or argument keys", async () => {
  setClientLanguage("id_ID");
  const fields = {email:{type:"string"}, is_company:{type:"boolean"}, name:{type:"string"}, reference:{type:"string"}};
  const values = {name:"City", reference:"REF-001", email:"contoh@erpforall.example.id", is_company:false};
  const {root, name, request, body} = form(fields, false, values, "res.partner.create_setup_contact");
  expect(root.querySelector(".ai-action-form [role=status]")?.textContent).toBe("Memuat formulir…");
  const review = await vi.waitFor(() => button(root,"Tinjau tindakan"));
  expect(root.querySelector(".ai-action-heading h4")?.textContent).toBe("Buat kontak");
  expect(root.querySelector(".ai-action-heading small")?.textContent).toBe("Kontak · Perusahaan #4");
  const controls = [...root.querySelectorAll<HTMLInputElement>(".ai-action-fields input")];
  expect(controls.map(input => input.getAttribute("aria-label") ?? input.closest("label")?.textContent))
    .toEqual(["Nama *","Referensi *","Email *","Kontak ini adalah perusahaan"]);
  expect(controls.map(input => input.type)).toEqual(["text","text","email","checkbox"]);
  controls[3]!.click();
  const args = {...values,is_company:true};
  request.mockResolvedValueOnce(Response.json({name, proposal_id:proposal, arguments:args}));
  review.click();
  expect(root.querySelector(".ai-action-form [role=status]")?.textContent).toBe("Menyiapkan pratinjau…");
  await vi.waitFor(() => button(root,"Konfirmasi tindakan"));
  expect(body(1)).toEqual({...identity,kind:"prepare",name,arguments:args});
  expect(root.querySelector(".ai-action-review code")?.textContent).toBe(name);
  expect([...root.querySelectorAll("dd")].map(el => el.textContent)).toEqual([values.name,values.reference,values.email,"Ya"]);
  button(root,"Ubah").click();
  expect(root.querySelector<HTMLInputElement>("input[type=checkbox]")?.checked).toBe(true);
  expect(request).toHaveBeenCalledTimes(2);
});

test("required fields use the ERP caption in Indonesian validation and never submit invalid data", async () => {
  setClientLanguage("id");
  const {root, request} = form({name:{type:"string",title:"Nama penagihan {kode}"}});
  (await vi.waitFor(() => button(root,"Tinjau tindakan"))).click();
  expect(root.querySelector("[role=alert]")?.textContent).toBe("Periksa kolom Nama penagihan {kode}.");
  expect(request).toHaveBeenCalledTimes(1);
});

test("a stale server control remains blocked with a localized explanation", async () => {
  setClientLanguage("id_ID");
  const {root, request} = form({});
  request.mockResolvedValueOnce(Response.json({
    message:"erp.ai.ui_unavailable: This control is no longer available. Ask for a new form.",
  },{status:403}));
  (await vi.waitFor(() => button(root,"Tinjau tindakan"))).click();
  await vi.waitFor(() => expect(root.querySelector("[role=alert]")?.textContent).toContain("Minta formulir baru."));
  expect(root.textContent).not.toContain("Konfirmasi tindakan");
  expect(request).toHaveBeenCalledTimes(2);
});
