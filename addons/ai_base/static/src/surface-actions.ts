/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
// The server selects the method, schema, and exact preview. A surface can only name an offer.
import { icon, t } from "@erpforall/client";
import { actionError, actionLabel, fieldLabel, modelLabel, operationStatus, readable } from "./surface-i18n.js";
import { operations, type Operation } from "./operations.js";
import type { SurfaceHost } from "./surface.js";
import { object } from "./surface-data.js";
import { button, element } from "./surface/panels.js";

type Values = Record<string, unknown>;
interface ActionState {
  values: Values;
  listeners: Set<() => void>;
  schema?: Values;
  target?: string;
  readOnly?: boolean;
  busy?: string;
  error?: string;
  preview?: {id: string; name: string; values: Values};
  receipt?: Operation;
  result?: unknown;
}
const shared = new WeakMap<object, ActionState>();

function caption(key: string, spec?: Values) {
  const title = spec?.["title"];
  if (typeof title === "string" && title.trim() && title !== key) return fieldLabel(title);
  return key === "ids" ? t("Record IDs") : fieldLabel(readable(key));
}

// Keep declaration order within each group. Never reorder the schema or change the payload keys.
function priority(key: string, type: unknown) {
  if (type === "boolean") return 3;
  if (key === "ids" || key === "name") return 0;
  return key === "reference" ? 1 : 2;
}

function heading(target: string, company: number) {
  const parts = target.split(".");
  const method = parts.pop()!;
  const header = element("header");
  header.className = "ai-action-heading";
  const model = parts.length ? modelLabel(parts.join(".")) + " · " : "";
  header.append(element("h4", actionLabel(method)), element("small", model + t("Company #{company}", {company})));
  return header;
}

function primary(title: string, click: () => void) {
  const action = button(title, click);
  action.classList.add("erp-button-primary");
  return action;
}

function receipt(status: string) {
  const done = status === "completed" || status === "document_approved";
  const waiting = status === "awaiting_approval" || status === "document_pending";
  const stopped = ["denied", "expired", "document_denied", "document_cancelled"].includes(status);
  const summary = element("p", operationStatus(status));
  summary.className = "ai-action-receipt";
  summary.setAttribute("role", "status");
  if (done || waiting || stopped) {
    summary.dataset["tone"] = done ? "success" : waiting ? "warning" : "danger";
    summary.prepend(icon(done ? "clipboard-check" : waiting ? "clock" : "x"));
  }
  return summary;
}

function recordIds(values: unknown): number[] {
  if (!Array.isArray(values) || values.some(id => !Number.isSafeInteger(id) || Number(id) < 1)) {
    throw new Error(t("Choose valid records."));
  }
  return values as number[];
}

function relation(field: string, target: string) {
  if (field === "ids") return target.slice(0, target.lastIndexOf("."));
  if (field === "partner_id") return "res.partner";
  if (field === "product_id") return "product.product";
  if (field === "attachment_ids") return "ir.attachment";
  return undefined;
}

/** Only an explicit choice from a fresh search sets an ID. */
function picker(model: string, many: boolean, value: unknown, host: SurfaceHost,
  update: (value: unknown) => void, signal: AbortSignal) {
  const box = element("div"), query = element("input"), list = element("div"), status = element("small");
  box.className = "ai-action-picker";
  const selected = element("div"), choices = new Map<number,string>();
  const ids = value == null ? [] : recordIds(many ? value : [value]);
  query.type = "search"; query.placeholder = t("Find a record");
  query.setAttribute("aria-label", t("Find {model}", {model:modelLabel(model)}));
  status.setAttribute("role", "status");
  const changed = () => {
    update(many ? [...ids] : ids[0]); query.value = ""; list.replaceChildren(); draw();
  };
  function draw() {
    selected.replaceChildren();
    for (const id of ids) {
      const remove = button((choices.get(id) ?? modelLabel(model)) + " · #" + id + " ×", () => {
        ids.splice(ids.indexOf(id),1); changed();
      });
      selected.append(remove);
    }
  }
  draw();
  const find = button(t("Search"), () => void search());
  query.onkeydown = event => {
    if (event.key === "Enter") { event.preventDefault(); find.click(); }
  };
  async function search() {
    if (find.disabled || !host.rpc) return;
    find.disabled = true; status.textContent = t("Searching…"); list.replaceChildren();
    try {
      const rows = await host.rpc.call(model, "web_name_search", {
        name:query.value.trim(),domain:[],specification:{display_name:{}},limit:10,context:{allowed_company_ids:[host.company]},
      }, {signal});
      if (signal.aborted) return;
      if (!Array.isArray(rows)) throw new Error(t("Invalid search result."));
      status.textContent = rows.length ? "" : t("No matching records.");
      for (const raw of rows) {
        const row = object(raw), id = recordIds([row["id"]])[0]!, title = row["display_name"];
        if (typeof title !== "string") throw new Error(t("Invalid record name."));
        choices.set(id,title);
        list.append(button(title + " · #" + id, () => {
          if (!many) ids.length = 0;
          if (!ids.includes(id)) ids.push(id);
          changed();
        }));
      }
    } catch (e) { if (!signal.aborted) status.textContent = e instanceof Error ? e.message : t("Search failed."); }
    finally { find.disabled = false; }
  }
  if (!host.rpc) find.disabled = true;
  box.append(selected,query,find,status,list);
  return box;
}

function inputs(state: ActionState, host: SurfaceHost, signal: AbortSignal, change: () => void) {
  const schema = state.schema!, fields = object(schema["properties"]);
  const required = new Set(Array.isArray(schema["required"]) ? schema["required"] : []);
  const controls = element("div");
  controls.className = "ai-action-fields";
  const readers: Array<() => void> = [];
  const entries = Object.entries(fields).map(([key, raw]) => {
    const spec = object(raw);
    const shape = Array.isArray(spec["anyOf"]) ? object(spec["anyOf"].find(v => object(v)["type"] !== "null")) : spec;
    return {key, spec, type:shape["type"]};
  });
  entries.sort((a,b) => priority(a.key,a.type) - priority(b.key,b.type));
  for (const {key, spec, type} of entries) {
    const value = state.values[key], model = relation(key,state.target!);
    const field = model && !spec["title"] ? (key === "ids" ? t("Records") : modelLabel(model)) : caption(key, spec);
    const row = element("div"), title = field + (type !== "boolean" && required.has(key) ? " *" : "");
    if (type !== "boolean") row.append(element("span",title));
    const update = (v: unknown) => { state.values[key] = v; change(); };
    let read: () => unknown;
    if (model && (type === "integer" || type === "array")) {
      row.append(picker(model,type === "array",value,host,update,signal));
      read = () => state.values[key] ?? (type === "array" ? [] : undefined);
    } else if (type === "boolean") {
      const input = element("input"); input.type = "checkbox"; input.checked = value === true;
      const check = element("label");
      check.className = "ai-action-check";
      input.onchange = () => update(input.checked);
      check.append(input, element("span", field));
      read = () => input.checked; row.append(check);
    } else if (type === "string" || type === "integer" || type === "number") {
      const input = element("input");
      input.type = type !== "string" ? "number" : key.endsWith("_date") ? "date" : key === "email" ? "email" : "text";
      if (type === "number") input.step = "any";
      if (key === "quantity" || key === "amount") input.inputMode = "decimal";
      input.value = value == null ? "" : String(value);
      input.required = required.has(key);
      input.setAttribute("aria-label",title);
      input.oninput = () => update(input.value);
      read = () => {
        if (!input.reportValidity()) throw new Error(t("Check {field}.", {field}));
        if (type === "string") return input.value || (required.has(key) ? "" : undefined);
        if (!input.value) return undefined;
        const n = input.valueAsNumber;
        if (!Number.isFinite(n) || (type === "integer" && !Number.isSafeInteger(n))) throw new Error(t("Check {field}.", {field}));
        return n;
      };
      row.append(input);
    } else { throw new Error(t("Unsupported assistant form field: {field}", {field:key})); }
    readers.push(() => {
      const v = read();
      if (required.has(key) && (v == null || (key === "ids" && Array.isArray(v) && !v.length))) {
        throw new Error(t("Choose {field}.", {field}));
      }
      if (v !== undefined) args[key] = v;
    });
    controls.append(row);
  }
  let args: Values;
  return {controls, collect: () => {args = {}; for (const read of readers) read(); return args;}};
}

function details(values: Values, schema?: Values) {
  const dl = element("dl");
  const fields: Values = schema ? object(schema["properties"]) : {};
  const entries = Object.entries(values).sort(([a,x],[b,y]) => priority(a,typeof x) - priority(b,typeof y));
  for (const [key,value] of entries) {
    const field = caption(key, Object.hasOwn(fields, key) ? object(fields[key]) : undefined);
    const text = typeof value === "boolean" ? (value ? t("Yes") : t("No"))
      : typeof value === "string" ? value : JSON.stringify(value);
    dl.append(element("dt",field), element("dd",text));
  }
  return dl;
}

export function renderActionForm(name:string, host:SurfaceHost, key:object, prefill?:Values, loadImmediately = true) {
  const root = element("section");
  root.className = "ai-action-form";
  if (!host.sessionId || !host.requestId || !host.token || !host.chat) {
    root.append(heading(name,host.company));
    if (host.startWorkflow) root.append(primary(t("Start in assistant"), () => host.startWorkflow!(name)));
    else root.append(element("p",t("Ask for this action in a new assistant message.")));
    return root;
  }
  const chat = host.chat;
  const state:ActionState = shared.get(key) ?? {values:{...prefill},listeners:new Set()};
  shared.set(key,state);
  const notify = () => { for (const listener of state.listeners) listener(); };
  let scope = new AbortController();
  function ensureActive() {
    if (chat.conversationId !== host.sessionId) throw new Error(t("Reopen the original conversation."));
  }
  async function request(kind:string, fields:Values) {
    ensureActive();
    const response = await fetch("/erp/ai/assistant/ui",{
      method:"POST",credentials:"same-origin",redirect:"error",cache:"no-store",
      headers:{"Content-Type":"application/json","X-CSRF-Token":host.token!},
      body:JSON.stringify({company_id:host.company,session_id:host.sessionId,request_id:host.requestId,kind,...fields})
    });
    if (!response.headers.get("content-type")?.includes("application/json")) throw new Error(t("Reopen the assistant to check this action."));
    const result = object(await response.json());
    ensureActive();
    if (!response.ok) throw new Error(actionError(result["message"]));
    return result;
  }
  async function run(message:string, job:()=>Promise<void>) {
    if (state.busy) return;
    state.busy = message; state.error = undefined; notify();
    try { await job(); }
    catch (e) { state.error = e instanceof Error ? e.message : t("Action failed."); }
    finally { state.busy = undefined; notify(); }
  }
  function load() {
    void run(t("Loading form…"), async () => {
      const raw = await request("describe",{name});
      if (raw["name"] !== name || typeof raw["readOnly"] !== "boolean" || typeof raw["target"] !== "string") throw new Error(t("Invalid action descriptor."));
      state.target = raw["target"]; state.readOnly = raw["readOnly"];
      state.schema = object(raw["inputSchema"]);
    });
  }
  function draw() {
    scope.abort(); scope = new AbortController();
    root.replaceChildren(heading(state.target ?? name,host.company));
    root.setAttribute("aria-busy", String(!!state.busy));
    if (state.error) {
      const error = element("p",state.error); error.setAttribute("role","alert"); root.append(error);
    }
    if (state.busy) {
      const progress = element("p",state.busy);
      progress.setAttribute("role","status");
      root.append(progress);
      return;
    }
    if (state.receipt) {
      const item=state.receipt;
      const links = element("div");
      links.className = "ai-action-buttons";
      root.append(receipt(item.status), links);
      const target=item.result ?? (item.ids.length===1 ? {res_model:item.model,res_id:item.ids[0]!} : undefined);
      const open = (title:string, model:string, id:number) => {
        if (host.open && host.run) links.append(button(title, () => host.run!(() => host.open!({
          type:"ir.actions.act_window",name:title,res_model:model,res_id:id,views:[[false,"form"]],target:"current",
        },{sourceCompanyId:host.company}))));
      };
      if (target) open(t("Open record"),target.res_model,target.res_id);
      if (item.approval_request_id) {
        const id = item.approval_request_id;
        open(t("View approval"),"approval.request.view",id);
        if (item.status === "awaiting_approval") links.append(primary(t("Check approval"), () => void run(t("Checking approval…"), async () => {
          ensureActive();
          state.receipt=await chat.resumeOperation(id);
        })));
      }
      return;
    }
    if (state.preview) {
      const preview = state.preview;
      const review = element("div"), actions = element("div");
      review.className = "ai-action-review";
      review.append(element("strong",t("Review before confirming")), element("code", preview.name), details(preview.values, state.schema));
      actions.className = "ai-action-buttons";
      const confirm = primary(t("Confirm action"), () => void run(t("Confirming action…"), async () => {
        const result = await request("confirm",{proposal_id:preview.id});
        state.receipt=operations([result["operation"]])[0]!;
        state.preview=undefined;
      }));
      confirm.prepend(icon("shield-check"));
      actions.append(button(t("Edit"), () => {state.preview = undefined; state.error = undefined; notify();}), confirm);
      root.append(review,actions);
      return;
    }
    if (!state.schema) {root.append(primary(t("Open form"),load));return;}
    try {
      const form=inputs(state,host,scope.signal,() => {
        state.result=undefined;
        root.querySelector("dl")?.remove();
        for (const other of state.listeners) if (other !== draw) other();
      });
      root.append(form.controls,primary(state.readOnly ? t("Run report") : t("Review action"), () => {
        let args:Values;
        try {args=form.collect();} catch(e) {state.error=e instanceof Error ? e.message : t("Check the form."); notify(); return;}
        void run(state.readOnly ? t("Running report…") : t("Preparing review…"), async () => {
          const response=await request("prepare",{name,arguments:args});
          if (state.readOnly) {
            if (!Object.hasOwn(response, "result")) throw new Error(t("Missing action result."));
            state.result=response["result"]; return;
          }
          if (response["name"]!==state.target || typeof response["proposal_id"]!=="string") throw new Error(t("Invalid action preview."));
          state.preview={id:response["proposal_id"],name:state.target!,values:object(response["arguments"])};
        });
      }));
      if (state.result !== undefined) root.append(details({result:state.result}));
    } catch(e) {root.append(element("p",e instanceof Error ? e.message : t("Form unavailable.")));}
  }
  state.listeners.add(draw);
  if (loadImmediately && !state.schema && !state.busy && !state.error) load(); else draw();
  return Object.assign(root,{dispose:()=>{scope.abort();state.listeners.delete(draw);}});
}
