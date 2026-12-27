/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
import { button, el, errorMessage } from "./dom.js";
import { registerFieldWidget, type WidgetEnvironment, type WidgetHandle } from "./registry.js";

interface Activity { at: string; tool: string; company: number | null; outcome: string; reference: string | null }
interface Connection {
  company_ids: number[] | null; activity: Activity[];
  id: number; name: string; read_only: boolean; models: string[] | null; methods: string[] | null;
  expires_at: string | null; last_used_at: string | null; expired: boolean;
}
interface Page {
  companies: { id: number; name: string }[]; expires_at: string;
  db: string; login: string; items: Connection[]; next: number | null }

function decode(value: unknown): Page {
  const p = value as Page;
  const names = (v: unknown) => v === null || (Array.isArray(v) && v.every(s => typeof s === "string"));
  if (!p || !Array.isArray(p.companies) || p.companies.some(c => !c || !Number.isSafeInteger(c.id) || typeof c.name !== "string") ||
    typeof p.expires_at !== "string" || !Number.isFinite(Date.parse(p.expires_at)) || typeof p.db !== "string" || typeof p.login !== "string" || !Array.isArray(p.items) || p.items.length > 50 ||
    !(p.next === null || Number.isSafeInteger(p.next)) || p.items.some(c => !c || !Number.isSafeInteger(c.id) || c.id < 1 ||
      typeof c.name !== "string" || typeof c.read_only !== "boolean" || typeof c.expired !== "boolean" ||
      !(c.company_ids === null || (Array.isArray(c.company_ids) && c.company_ids.every(Number.isSafeInteger))) ||
      !Array.isArray(c.activity) || c.activity.length > 20 || c.activity.some(a => !a || typeof a.at !== "string" ||
        typeof a.tool !== "string" || typeof a.outcome !== "string" || !(a.company === null || Number.isSafeInteger(a.company)) ||
        !(a.reference === null || typeof a.reference === "string")) ||
      !names(c.models) || !names(c.methods) || [c.last_used_at,c.expires_at].some(t => t !== null && typeof t !== "string"))) {
    throw new Error("Invalid MCP connection list.");
  }
  return p;
}
function labeled(caption: string, field: HTMLElement) {
  const label = el("label", caption); label.append(field); return label;
}
function input(type: string, placeholder?: string) {
  const field = el("input"); field.type = type; if (placeholder) field.placeholder = placeholder; return field;
}
function localDate(stamp: string | null, empty: string) {
  return stamp ? new Date(stamp).toLocaleString() : empty;
}

// The methods of the MCP server (`OPERATIONS` in erp-rpc), compared by a test. `name_search` is left out: a connection is checked for `search_read` instead.
const READING = ["search", "search_count", "search_read", "read", "formatted_read_group", "has_access"];
const STARTS: readonly (readonly [string, readonly string[]])[] = [["Read only", READING], ["Read, create and write", [...READING, "create", "write"]],
  ["All standard methods", [...READING, "default_get", "onchange", "create", "write", "copy", "unlink"]]];
let identity = 0;
/** The bearer is displayed in this widget exactly once. It never enters record state or a replayable RPC. */
export function mcpConnections(env: Pick<WidgetEnvironment, "rpc" | "context">): WidgetHandle {
  const root = el("section", undefined, "mcp-connections");
  root.setAttribute("aria-label", "MCP connections");
  const status = el("p", undefined, "mcp-status");
  status.setAttribute("role", "status");
  const panel = el("div", undefined, "mcp-panel");
  panel.hidden = true;
  const toggle = button("Manage MCP connections", () => {
    if (panel.hidden) { panel.hidden = false; toggle.setAttribute("aria-expanded", "true"); void load(null); }
    else { panel.hidden = true; toggle.setAttribute("aria-expanded", "false"); hideEditor(); clearSecret(); }
  });
  toggle.setAttribute("aria-expanded", "false");
  const list = el("ul", undefined, "mcp-list");
  const pagination = el("div", undefined, "mcp-actions");
  const editor = el("div", undefined, "mcp-editor"); editor.hidden = true;
  const receipt = el("div", undefined, "mcp-receipt"); receipt.hidden = true;
  const endpoint = new URL("/erp/mcp", location.origin).href;
  const example = el("details");
  example.append(el("summary", "Client configuration"), el("p", "Use the streamable HTTP transport and supply the bearer from your client’s secret store."));
  const config = JSON.stringify({ mcpServers: { erpforall: { url: endpoint, headers: { Authorization: "Bearer <MCP_TOKEN>" } } } }, null, 2);
  example.append(el("pre", config));
  const instructions = el("div");
  const copyValue = (value: string) => {
    if (!navigator.clipboard?.writeText) { status.textContent = "Clipboard unavailable. Select and copy the text manually."; return; }
    void navigator.clipboard.writeText(value).then(() => { status.textContent = "Copied."; })
      .catch(() => { status.textContent = "Clipboard unavailable. Select and copy the text manually."; });
  };
  const setup = el("div", undefined, "mcp-actions");
  setup.append(button("Copy server URL", () => copyValue(endpoint)), button("Copy configuration", () => copyValue(config)),
    button("Check OAuth availability", async () => {
      try {
        const result = await fetch("/.well-known/oauth-protected-resource/erp/mcp",
          { credentials: "omit", cache: "no-store", redirect: "error", signal: controller.signal });
        if (result.status === 404) { status.textContent = "OAuth is disabled. Choose New MCP connection to use a bearer token."; return; }
        if (!result.ok || (await result.json() as { resource?: unknown }).resource !== endpoint) throw new Error();
        status.textContent = "OAuth is available. Start in your registered client and review read-only access in this browser.";
      } catch { if (active) status.textContent = "Cannot verify OAuth. Check the server URL or use a bearer token."; }
    }));
  instructions.append(el("strong", "Connect AI"), el("p", "Add a Streamable HTTP server in your client. Use OAuth if registered, or create a bearer token below and save it in your client’s secret store."),
    el("code", endpoint), setup, example);
  const name = input("text", "e.g. Finance assistant"); name.maxLength = 128;
  const mode = el("select"); mode.append(new Option("Read only", "read"), new Option("Read and write", "write"));
  const permissionNote = el("small");
  const review = el("div"); review.setAttribute("aria-live", "polite");
  const summary = el("small");
  const split = (s: string) => s.split(",").map(part => part.trim());
  let reviewed = "";
  function scope() {
    return JSON.stringify([mode.value, name.value, models.value, methods.value, expiry.value, account?.companies]);
  }
  const step = el("p", undefined, "mcp-step"); step.setAttribute("role", "status");
  /** Write access takes two presses: the review, then the password. */
  function showStep(last: boolean) {
    const text = last ? "Step 2 of 2: confirm your ERP password and create the connection" : "Step 1 of 2: review access";
    // Unchanged text is not written again, or a screen reader would repeat it on every key.
    if (step.textContent !== text) step.textContent = text;
    issue.textContent = last ? "Create connection" : "Review access"; secret.hidden = !last;
  }
  function describe() {
    reviewed = ""; review.replaceChildren();
    const write = mode.value === "write";
    if (write) filter.open = true;
    showStep(!write); step.hidden = !write;
    for (const start of starts.slice(1)) start.hidden = !write;
    permissionNote.textContent = write
      ? "Write access is limited to the models and methods you list, so that a client cannot use an operation you did not choose. The server checks your current rights and policy on every call."
      : "Read only. No changes or approvals. The server checks your current rights on every call.";
    summary.textContent = account ? [
      "Companies: " + (account.companies.map(c => c.name).join(", ") || "None"),
      "Models: " + (models.value.trim() || "All accessible MCP models"),
      "Methods: " + (methods.value.trim() || (write ? "Specify methods" : "All permitted read methods")),
      "Expires " + (expiry.value ? new Date(expiry.value).toLocaleString() : localDate(account.expires_at, "")),
    ].join(" · ") : "";
  }
  const expiry = input("datetime-local"); expiry.step = "1";
  const models = input("text", "e.g. sale.order, res.partner");
  const methods = input("text", "e.g. search_read");
  const filter = el("details"); filter.append(el("summary", "Restrict models and methods"), el("p", "Enter exact names separated by commas. For read-only access, leave a list empty to allow all names within your ERP permissions."),
    labeled("Models", models), labeled("Methods", methods));
  const starts = STARTS.map(([caption, names]) => button(caption, () => {
    methods.value = names.join(", "); methods.dispatchEvent(new Event("input", { bubbles: true })); methods.focus();
  }));
  const startRow = el("div", undefined, "mcp-actions mcp-starts"); startRow.setAttribute("role", "group"); startRow.setAttribute("aria-label", "Fill in methods");
  startRow.append(el("small", "Fill in methods:"), ...starts); filter.append(startRow);
  const password = input("password"); password.autocomplete = "current-password";
  const secret = labeled("Confirm your ERP password", password);
  const issue = button("Create connection", () => void create(), "primary");
  const problem = el("p", undefined, "mcp-problem field-error"); problem.id = `mcp-problem-${++identity}`; problem.setAttribute("role", "status");
  /** Explain a refused press beside the button, mark the fields that caused it and focus the first one. */
  function refuse(message: string, ...causes: HTMLInputElement[]) {
    problem.textContent = message; issue.disabled = false;
    for (const field of causes) { field.setAttribute("aria-invalid", "true"); field.setAttribute("aria-describedby", problem.id); }
    if (causes.some(field => filter.contains(field))) filter.open = true;
    (causes[0] ?? issue).focus();
  }
  function unmark(...fields: Element[]) {
    for (const field of fields) { field.removeAttribute("aria-invalid"); field.removeAttribute("aria-describedby"); }
    if (!editor.querySelector("[aria-invalid]")) problem.textContent = "";
  }
  // An edit also ends the server's verdict on both lists; only a list that write access still needs stays marked.
  editor.addEventListener("input", event => unmark(event.target as Element, ...[models, methods].filter(field => mode.value === "read" || field.value.trim())));
  const controls = el("div", undefined, "mcp-actions");
  const cancelEdit = button("Cancel", () => { hideEditor(); add.focus(); });
  controls.append(issue, cancelEdit);
  editor.addEventListener("keydown", event => {
    if (event.key === "Enter" && !event.isComposing && event.target instanceof HTMLInputElement) {
      event.preventDefault(); event.stopPropagation(); void create();
    }
  });
  editor.append(labeled("Connection name", name), labeled("Access", mode), permissionNote, labeled("Expires at (local time)", expiry),
    el("small", "Leave blank to use the expiration shown below."), filter, summary, review, step, secret, controls, problem);
  for (const control of [name, mode, expiry, models, methods]) control.addEventListener("input", describe);
  const add = button("New MCP connection", () => {
    describe();
    clearSecret(); status.textContent = ""; editor.hidden = false; add.hidden = true; name.focus();
  });
  add.disabled = true;
  panel.append(instructions, add, editor, receipt, status, list, pagination);
  root.append(toggle, panel);
  let active = true, minting = false, sequence = 0, account: Page | undefined;
  let secretField: HTMLInputElement | undefined;
  const cursors: (number | null)[] = [null];
  const controller = new AbortController();
  const report = (e: unknown) => { if (active) status.textContent = e instanceof Error ? e.message : "MCP connections could not be loaded."; };
  function hideEditor() {
    editor.hidden = true; add.hidden = false; unmark(...editor.querySelectorAll("[aria-invalid]"));
    name.value = ""; expiry.value = ""; password.value = ""; models.value = ""; methods.value = ""; mode.value = "read"; filter.open = false;
  }
  function clearSecret() {
    if (secretField) secretField.value = "";
    secretField = undefined;
    receipt.replaceChildren(); receipt.hidden = true;
  }
  async function check(field: HTMLInputElement) {
    const current = () => active && secretField === field;
    try {
      const result = await fetch(endpoint, { method: "POST", credentials: "omit", redirect: "error", cache: "no-store",
        signal: controller.signal, headers: { Authorization: "Bearer " + field.value, "Content-Type": "application/json" },
        body: JSON.stringify({ jsonrpc: "2.0", method: "ping", id: 1 }) });
      if (!current()) return;
      if (result.status === 429) { status.textContent = "Too many requests. Wait for the server rate limit to reset, then retry."; return; }
      if (result.status === 401 || result.status === 403) { status.textContent = "Access denied. Check expiration, company changes and revocation."; return; }
      if (!result.ok) throw new Error();
      const json = await result.json() as { id?: unknown; result?: unknown };
      if (json.id !== 1 || !json.result) throw new Error();
      if (current()) { status.textContent = "Connection verified. No business records changed."; await load(null); }
    } catch { if (current()) status.textContent = "Connection check failed. Check the server URL and retry."; }
  }
  function reveal(secret: string, expiration: string) {
    clearSecret();
    const field = input("password"); field.readOnly = true; field.autocomplete = "off"; field.value = secret; secretField = field;
    const copy = button("Copy token", () => {
      if (!navigator.clipboard?.writeText) {
        field.type = "text"; field.focus(); field.select();
        status.textContent = "Token selected. Copy it now."; return;
      }
      void navigator.clipboard.writeText(field.value).then(() => {
        if (active && secretField === field) status.textContent = "Token copied.";
      }).catch(() => {
        if (active && secretField === field) { field.type = "text"; field.focus(); field.select(); status.textContent = "Clipboard access is unavailable. Copy the selected token."; }
      });
    });
    const done = button("Done", () => { clearSecret(); add.focus(); });
    receipt.append(el("strong", "Copy your token now"), el("p", `This is its only display. Expires ${localDate(expiration, "")}.`),
      labeled("One-time token", field), copy, button("Check connection", () => void check(field)), done);
    receipt.hidden = false; copy.focus();
  }
  async function load(before: number | null) {
    const current = ++sequence;
    try {
      const raw = await env.rpc.call("res.users", "erp_mcp_connections", { ...(before ? { before } : {}), context: env.context },
        { background: true, signal: controller.signal });
      if (!active || current !== sequence) return;
      const data = decode(raw); account = data; add.disabled = false;
      list.replaceChildren(); pagination.replaceChildren();
      for (const c of data.items) {
        const item = el("li");
        const desc = el("div"); desc.append(el("strong", c.name), el("span",
          [c.read_only ? "Read only" : "Read and write", c.expired ? "Expired" : `Expires ${localDate(c.expires_at, "never")}`,
            `Last used ${localDate(c.last_used_at, "—")}`].join(" · ")));
        if (c.models || c.methods) desc.append(el("small", [c.models && `Models: ${c.models.join(", ")}`, c.methods && `Methods: ${c.methods.join(", ")}`].filter(Boolean).join(" · ")));
        const company = (id: number | null) => data.companies.find(c => c.id === id)?.name ?? "Unavailable";
        const permitted = data.companies.filter(d => c.company_ids === null || c.company_ids.includes(d.id));
        desc.append(el("small", permitted.length !== data.companies.length
          ? "Company access expanded. Replace this connection after reviewing access."
          : "Companies: " + (permitted.map(d => d.name).join(", ") || "None") + (c.company_ids === null ? " (dynamic)" : "")));
        const history = el("details");
        history.append(el("summary", "Recent activity (" + c.activity.length + ")"));
        for (const entry of c.activity) history.append(el("p",
          [localDate(entry.at, ""), entry.tool, company(entry.company), entry.outcome, entry.reference].filter(Boolean).join(" · ")));
        desc.append(history);
        const revoke = button("Revoke", () => {
          revoke.hidden = true; confirm.hidden = false; cancel.hidden = false; confirm.focus();
        });
        revoke.setAttribute("aria-label", `Revoke ${c.name}`);
        const cancel = button("Cancel", () => { confirm.hidden = true; cancel.hidden = true; revoke.hidden = false; revoke.focus(); });
        const confirm = button("Confirm revocation", async () => {
          confirm.disabled = true; cancel.disabled = true;
          try {
            await env.rpc.call("res.users", "erp_revoke_mcp_connection", { connection_id: c.id, context: env.context }, { write: true });
            if (!active) return;
            clearSecret(); status.textContent = `Revoked ${c.name}.`; await load(before);
          } catch (e) { report(e); confirm.disabled = false; cancel.disabled = false; }
        });
        cancel.hidden = true; confirm.hidden = true;
        item.append(desc, revoke, confirm, cancel); list.append(item);
      }
      if (!data.items.length) list.append(el("li", "No MCP connections."));
      if (cursors.length > 1) pagination.append(button("Previous", () => { cursors.pop(); void load(cursors.at(-1)!); }));
      if (data.next !== null) pagination.append(button("Next", () => { cursors.push(data.next); void load(data.next); }));
    } catch (error) { if (current === sequence) report(error); }
  }
  async function create() {
    if (!account || minting) return;
    status.textContent = ""; unmark(...editor.querySelectorAll("[aria-invalid]"));
    const write = mode.value === "write", empty = write ? [models, methods].filter(field => !field.value.trim()) : [];
    if (empty.length) return refuse("Specify models and methods for write access.", ...empty);
    // Asked before the review, because a later change to either discards it.
    if (!name.value.trim()) return refuse("Enter a connection name.", name);
    if (!expiry.validity.valid) return refuse("Enter a valid expiration time.", expiry);
    if (write && reviewed !== scope()) {
      const proposed = scope(), outdated = () => !active || editor.hidden || scope() !== proposed;
      issue.disabled = true;
      try {
        const rows = await env.rpc.call("res.users", "erp_mcp_review",
          { models: split(models.value), methods: split(methods.value), context: env.context }, { signal: controller.signal });
        if (outdated()) return;
        if (!Array.isArray(rows) || !rows.length || rows.some(r => !r || typeof r.model !== "string" ||
          typeof r.method !== "string" || typeof r.policy !== "string")) throw new Error("Invalid access review.");
        review.replaceChildren(...rows.map(r => el("p", r.model + "." + r.method + " · " + r.policy, r.policy === "Unavailable" ? "field-error" : undefined)));
        const usable = rows.filter(r => r.policy !== "Unavailable");
        if (usable.length < rows.length) {
          // A model with nothing available may be the wrong name itself.
          return refuse("Remove unavailable operations before connecting.",
            ...(rows.every(r => usable.some(u => u.model === r.model)) ? [methods] : [models, methods]));
        }
        reviewed = proposed; showStep(true); password.focus();
      } catch (error) { if (!outdated()) refuse(errorMessage(error)); } finally { issue.disabled = false; }
      return;
    }
    if (!password.value) return refuse("Confirm your password.", password);
    minting = true; issue.disabled = true; cancelEdit.disabled = true; toggle.disabled = true;
    try {
      const body = JSON.stringify({ db: account.db, login: account.login, password: password.value, device_name: name.value.trim(), audience: "mcp",
        mcp_access: { read_only: mode.value === "read", company_ids: account.companies.map(c => c.id),
          ...(models.value.trim() ? { models: split(models.value) } : {}),
          ...(methods.value.trim() ? { methods: split(methods.value) } : {}),
          expires_at: expiry.value ? new Date(expiry.value).toISOString().replace(/\.\d{3}Z$/, "Z") : account.expires_at } });
      password.value = "";
      const response = await fetch("/erp/session/api-key", { method: "POST", credentials: "omit", redirect: "error", cache: "no-store",
        headers: { "Content-Type": "application/json", Accept: "application/json" }, body, signal: controller.signal });
      if (!active) return;
      if (!response.ok) {
        if (response.status === 429) throw new Error("Too many attempts. Wait for the server rate limit to reset, then retry.");
        const detail = await response.json().catch(() => null) as { error?: unknown } | null;
        const message = typeof detail?.error === "string" && response.status < 500 ? detail.error : "Unable to create the connection.";
        if (response.status === 401 && active) return refuse(message, password);
        throw new Error(message);
      }
      const data = await response.json() as { api_key?: unknown; expires_at?: unknown };
      if (!active) return;
      if (typeof data.api_key !== "string" || typeof data.expires_at !== "string") throw new Error("Invalid connection response. Check your connections before retrying.");
      hideEditor(); status.textContent = "Connection created.";
      if (!panel.hidden) reveal(data.api_key, data.expires_at);
      cursors.splice(0, cursors.length, null); await load(null);
    } catch (error) {
      if (!active) return;
      refuse(error instanceof TypeError ? "Connection result is unknown. Check your connection list before retrying." : errorMessage(error));
      if (error instanceof TypeError) await load(null);
    } finally { minting = false; issue.disabled = false; cancelEdit.disabled = false; toggle.disabled = false; }
  }
  return { node: root, dispose() { active = false; controller.abort(); password.value = ""; clearSecret(); root.remove(); } };
}
registerFieldWidget("web.mcp_connections", { kinds: ["char"], render: mcpConnections });
