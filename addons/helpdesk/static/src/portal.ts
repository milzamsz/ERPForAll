/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
import {
  button, ClientError, createDateTimeEditor, el, errorMessage, newRequestId, saveFile, t,
  type ClientActionEnvironment, type ClientActionHandle, type DateTimeEditorHandle,
} from "@erpforall/client";

type Data = Record<string, unknown>;
function row(value: unknown): Data {
  if (!value || typeof value !== "object" || Array.isArray(value)) throw new Error(t("Invalid ticket response."));
  return value as Data;
}
function list(value: unknown): Data[] {
  if (!Array.isArray(value)) throw new Error(t("Invalid ticket list."));
  return value.map(row);
}
function id(value: unknown): number {
  if (typeof value !== "number" || !Number.isSafeInteger(value) || value < 1) throw new Error(t("Invalid ticket identifier."));
  return value;
}
function string(value: unknown): string {
  return typeof value === "string" ? value : "";
}
function messageBody(entry: Data): HTMLElement {
  const body = string(entry["body"]);
  const ranges = entry["literal_links"];
  if (ranges === undefined) return el("p", body);
  const invalid = () => new Error(t("Invalid original message link."));
  if (!Array.isArray(ranges) || ranges.length > 256) throw invalid();
  const paragraph = el("p");
  let previous = 0;
  for (const range of ranges) {
    if (!Array.isArray(range) || range.length !== 2) throw invalid();
    const [start, end] = range;
    if (!Number.isSafeInteger(start) || !Number.isSafeInteger(end)
      || start < previous || end <= start || end > body.length) throw invalid();
    const text = body.slice(start, end);
    const authority = /^https:\/\/([^/?#]+)/.exec(text)?.[1];
    if (!authority || authority.includes("@") || /[\s\\\u0000-\u001f\u007f]/u.test(text) || !URL.canParse(text)) throw invalid();
    const link = el("a", text);
    link.href = text;
    link.target = "_blank";
    link.rel = "noopener noreferrer";
    paragraph.append(body.slice(previous, start), link);
    previous = end;
  }
  paragraph.append(body.slice(previous));
  return paragraph;
}
function stateLabel(value: unknown, employee: boolean): string {
  switch (value) {
    case "new": return t("Received");
    case "open": return t("In progress");
    case "waiting": return employee ? t("Waiting for reporter") : t("Waiting for customer");
    case "resolved": return t("Resolved");
    default: throw new Error(t("Unknown ticket status."));
  }
}
function field(caption: string, input: HTMLElement): HTMLLabelElement {
  const label = el("label", undefined, "helpdesk-field");
  label.append(el("span", caption), input);
  return label;
}
function fact(term: string, value: string): HTMLDivElement {
  const wrapper = el("div"); wrapper.append(el("dt", term), el("dd", value)); return wrapper;
}
function date(raw: unknown): Date | undefined {
  const text = string(raw);
  if (!text) return;
  const stamp = new Date(text.endsWith("Z") ? text : text.replace(" ", "T") + "Z");
  if (!Number.isFinite(stamp.getTime())) throw new Error(t("Invalid ticket timestamp."));
  return stamp;
}
async function encodeFile(file: File | undefined): Promise<string> {
  if (!file) return "";
  if (!file.size || file.size > 512 * 1024) throw new Error(t("Choose a file of 1 byte to 512 KiB."));
  const bytes = new Uint8Array(await file.arrayBuffer());
  let binary = "";
  for (let i = 0; i < bytes.length; i += 8192) binary += String.fromCharCode(...bytes.subarray(i, i + 8192));
  return btoa(binary);
}

export function tickets(env: ClientActionEnvironment): Promise<ClientActionHandle> { return screen(env, false); }
export function conversation(env: ClientActionEnvironment): Promise<ClientActionHandle> { return screen(env, true); }

async function screen(env: ClientActionEnvironment, agent: boolean): Promise<ClientActionHandle> {
  const abort = new AbortController();
  const root = el("main", undefined, "helpdesk-portal");
  const alert = el("p", undefined, "helpdesk-error"); alert.setAttribute("role", "alert"); alert.hidden = true;
  const page = el("section", undefined, "helpdesk-page");
  root.append(alert, page); env.host.append(root);
  const fmt = new Intl.DateTimeFormat(env.editorLocale.lang.replaceAll("_", "-"), {
    timeZone: env.editorLocale.tz, year: "numeric", month: "short", day: "numeric", hour: "numeric", minute: "2-digit", timeZoneName: "short",
  });
  const context = { lang: env.editorLocale.lang, tz: env.editorLocale.tz,
    ...(env.currentCompanyId === undefined ? {} : { allowed_company_ids: [env.currentCompanyId] }) };
  const employee = env.action.params["employee"] === true, reporter = employee ? t("Reporter") : t("Customer");
  let busy = false, disposed = false, selected = 0, ticketPage = 0;
  let teams: Data[] = [], items: Data[] = [], loaded: Data | null = null, editor: DateTimeEditorHandle | undefined;
  let draftForm: HTMLFormElement | null = null, dirty = false;
  const submissions = new WeakMap<HTMLFormElement, () => Promise<void>>();
  let pending: { method: string; fields: string; key: string } | undefined;
  function read(method: string, args: Data) {
    return env.rpc.call("helpdesk.ticket", method, { ...args, context }, { signal: abort.signal });
  }
  async function write(method: string, args: Data) {
    const fields = JSON.stringify(args);
    if (!pending || pending.method !== method || pending.fields !== fields) pending = { method, fields, key: newRequestId() };
    const answer = await env.rpc.call("helpdesk.ticket", method, { ...args, context },
      { write: true, idempotencyKey: pending.key, signal: abort.signal });
    pending = undefined; return answer;
  }
  async function attempt(task: () => Promise<void>) {
    if (busy || disposed) return;
    busy = true; root.setAttribute("aria-busy", "true"); page.inert = true; alert.hidden = true;
    try { await task(); }
    catch (err) {
      if (!disposed) {
        if (!agent && err instanceof ClientError && err.kind === "permission") {
          reset(); loaded = null; selected = 0;
          page.append(action(t("Back to tickets"), () => leaveDraft(() => listPage(0))));
        }
        alert.textContent = errorMessage(err); alert.hidden = false;
      }
    }
    finally { busy = false; page.inert = false; root.removeAttribute("aria-busy"); }
  }
  function action(label: string, task: () => Promise<void>, primary = false) {
    return button(label, () => env.run(() => attempt(task)), primary ? "erp-button primary" : "erp-button");
  }
  async function leaveDraft(change: () => Promise<void>) {
    if (dirty) {
      const choice = await env.messages.dialogs.confirm({
        title: t("Discard your draft?"), message: t("The changes on this ticket have not been sent."), confirmLabel: t("Discard"),
      }).result;
      if (choice !== "confirm") return;
    }
    await change();
  }
  function reset() {
    editor?.dispose(); editor = undefined; dirty = false; draftForm = null; page.replaceChildren();
  }
  function form(title: string, submit: string, run: () => Promise<void>) {
    const block = el("form", undefined, "helpdesk-card helpdesk-form");
    block.append(el("h3", title));
    submissions.set(block, run);
    const mark = () => {
      draftForm = block; dirty = true;
      for (const other of page.querySelectorAll("form")) other.inert = other !== block;
    };
    block.addEventListener("input", mark); block.addEventListener("change", mark);
    block.addEventListener("submit", event => { event.preventDefault(); env.run(() => attempt(run)); });
    const send = el("button", submit, "erp-button primary"); send.type = "submit";
    const buttons = el("div", undefined, "helpdesk-form-actions");
    buttons.append(send, button(t("Discard draft"), () => {
      if (loaded) renderDetail(loaded); else createForm();
    }, "erp-button"));
    return { block, send: buttons };
  }
  function heading(caption: string, title: string) {
    const head = el("header", undefined, "helpdesk-heading");
    if (caption) head.append(el("p", caption));
    head.append(el("h2", title)); page.append(head);
  }
  function createForm() {
    reset(); heading("", t("New support ticket"));
    const team = el("select"); team.required = true;
    for (const item of teams) { const option = el("option", string(item["name"])); option.value = String(id(item["id"])); team.append(option); }
    const title = el("input"); title.required = true; title.maxLength = 255;
    const body = el("textarea"); body.required = true; body.rows = 5; body.maxLength = 32768;
    const { block, send } = form(t("Describe the issue"), t("Submit ticket"), async () => {
      renderDetail(row(await write("portal_create", { team_id: Number(team.value), subject: title.value, body: body.value })));
    });
    block.append(field(t("Support team"), team), field(t("Subject"), title), field(t("Description"), body), send);
    page.append(block, action(t("Back to tickets"), () => leaveDraft(() => listPage(0))));
  }
  function addressTicket(ticket: number | null) {
    const address = new URL(window.location.href);
    if (agent || address.pathname !== `/erp/action-${env.action.id}`) return;
    const current = address.searchParams.get("active_id");
    const next = ticket === null ? null : String(ticket);
    if (current === next) return;
    if (next === null) address.searchParams.delete("active_id");
    else address.searchParams.set("active_id", next);
    window.history.replaceState(window.history.state, "", address);
  }

  async function listPage(cursor: number) {
    const response = row(await read("portal_index", { before_id: cursor }));
    if (disposed) return;
    selected = 0; addressTicket(null); loaded = null; teams = list(response["teams"]);
    const batch = list(response["tickets"]); items = cursor ? [...items, ...batch] : batch;
    ticketPage = Number(response["before_id"]); reset(); heading("", t("My support tickets"));
    if (teams.length) page.append(button(t("New ticket"), createForm, "erp-button primary"));
    if (!items.length) page.append(el("p", t("You have no support tickets.")));
    const ul = el("ul", undefined, "helpdesk-list");
    for (const item of items) {
      const li = el("li");
      const open = action("", () => loadDetail(id(item["id"])));
      open.append(el("span", string(item["reference"]), "helpdesk-ref"), el("strong", string(item["name"])), el("span", stateLabel(item["state"], employee), "helpdesk-status"));
      li.append(open); ul.append(li);
    }
    page.append(ul);
    if (ticketPage > 0) page.append(action(t("Load more tickets"), () => listPage(ticketPage)));
  }
  async function loadDetail(ticketId: number) {
    renderDetail(row(await read(agent ? "agent_detail" : "portal_detail", { ticket_id: ticketId })));
  }
  function replyForm() {
    const message = el("textarea"); message.rows = 4; message.maxLength = 32768; message.required = true;
    const file = el("input"); file.type = "file";
    const { block, send } = form(agent ? t("Reply to customer") : t("Reply to support"), t("Send reply"), async () => {
      const selectedFile = file.files?.[0];
      const detail = await write(agent ? "agent_reply" : "portal_reply", {
        ticket_id: selected, body: message.value, filename: selectedFile?.name ?? "", content: await encodeFile(selectedFile),
      });
      renderDetail(row(detail));
    });
    block.append(field(t("Message"), message), field(t("Attachment (up to 512 KiB)"), file), send); return block;
  }
  function promiseForm() {
    const more = el("details", undefined, "helpdesk-promise");
    more.append(el("summary", t("Change next update")));
    const next = el("input"); next.required = true; next.maxLength = 512;
    const reason = el("textarea"); reason.rows = 2; reason.required = true; reason.maxLength = 2048;
    let at = "";
    const { block, send } = form(t("Customer commitment"), t("Publish commitment"), async () => {
      if (!at) throw new Error(t("Choose a time for the next update."));
      renderDetail(row(await write("agent_promise", { ticket_id: selected, at, next_action: next.value, reason: reason.value })));
    });
    editor = createDateTimeEditor({ kind: "datetime", name: "promise_time", label: t("Next update time"), value: false,
      locale: env.editorLocale, popovers: env.messages.popovers, required: true,
      onApply: val => { at = typeof val === "string" ? val : ""; }, report: err => env.notice(errorMessage(err)) });
    block.append(editor.node, field(t("Next action"), next), field(t("Reason shown to the customer"), reason), send);
    more.append(block); return more;
  }
  async function download(item: Data) {
    const result = await read("portal_file", { ticket_id: selected, file_id: id(item["id"]) });
    if (disposed) return;
    if (typeof result !== "string") throw new Error(t("Invalid attachment response."));
    const bytes = Uint8Array.from(atob(result), char => char.charCodeAt(0));
    saveFile(new Blob([bytes], { type: "application/octet-stream" }), string(item["name"]));
  }
  function timeline(title: string, entries: Data[]) {
    const section = el("section", undefined, "helpdesk-card"); section.append(el("h3", title));
    const ol = el("ol", undefined, "helpdesk-timeline");
    for (const entry of entries) {
      const li = el("li"), at = date(entry["at"]);
      const author = typeof entry["author"] === "string" ? entry["author"] : entry["kind"] === "customer" ? reporter : entry["kind"] === "agent" ? t("Support") : "";
      if (author || at) li.append(el("small", [author, at ? fmt.format(at) : ""].filter(Boolean).join(" · ")));
      li.append(messageBody(entry));
      if (entry["reference"]) li.append(el("strong", string(entry["reference"]), "helpdesk-ref"));
      for (const file of list(entry["files"] ?? [])) {
        const name = string(file["name"]);
        if (file["attachment_id"] !== undefined) {
          const link = el("a", name);
          link.href = `/erp/content/${id(file["attachment_id"])}?download=true`;
          link.download = "";
          li.append(link);
        } else {
          li.append(action(name, () => download(file)));
        }
      }
      ol.append(li);
    }
    section.append(ol); return section;
  }
  function serviceStatement(data: Data): HTMLElement {
    const section = el("section", undefined, "helpdesk-card helpdesk-work");
    const table = el("table");
    table.append(el("caption", t("Published service statement")));
    const head = table.createTHead().insertRow();
    for (const title of [t("Date"), t("Performed by"), t("Description"), string(data["unit"])]) {
      const cell = el("th", title);
      cell.scope = "col";
      head.append(cell);
    }
    const body = table.createTBody();
    for (const original of list(data["rows"])) {
      const tr = body.insertRow();
      for (const field of ["date", "worker", "description", "display_quantity"]) {
        tr.insertCell().textContent = string(original[field]);
      }
    }
    if (data["display_total"] !== null) {
      const total = table.createTFoot().insertRow();
      const label = el("th", t("Total"));
      label.colSpan = 3;
      label.scope = "row";
      total.append(label);
      total.insertCell().textContent = string(data["display_total"]);
    }
    section.append(table);
    return section;
  }
  function renderDetail(item: Data) {
    if (disposed) return;
    reset(); loaded = item; selected = id(item["id"]); addressTicket(selected);
    if (!agent) page.append(action(t("Back to tickets"), () => leaveDraft(() => listPage(0))));
    heading(string(item["reference"]), string(item["name"]));
    if (agent && typeof item["portal_path"] === "string") {
      const customerLink = el("a", t("Customer ticket link"));
      customerLink.href = new URL(item["portal_path"], window.location.origin).href;
      customerLink.target = "_blank"; customerLink.rel = "noopener";
      page.append(customerLink);
    }
    const status = stateLabel(item["state"], employee), resolved = item["state"] === "resolved", at = date(item["next_update_at"]);
    const facts = el("dl", undefined, "helpdesk-facts");
    const actor = item["actor"] === "customer" ? reporter : item["actor"] === "done" ? t("Completed") : t("Support");
    facts.append(fact(t("Status"), status), fact(t("Handled by"), string(item["owner"])), fact(t("Next to act"), actor));
    if (!resolved && at) {
      const promised = fact(t("Next update"), fmt.format(at));
      if (at.getTime() < Date.now()) promised.append(el("strong", t("Overdue"), "helpdesk-overdue"));
      facts.append(promised);
    }
    page.append(facts);
    if (item["next_action"] && !resolved) page.append(el("p", string(item["next_action"]), "helpdesk-next-action"));
    if (item["description"]) { const summary = el("section", undefined, "helpdesk-card"); summary.append(el("h3", t("Original request")), el("p", string(item["description"]))); page.append(summary); }
    if (item["work_statement"]) page.append(serviceStatement(row(item["work_statement"])));
    const progress = list(item["milestones"]); if (progress.length) page.append(timeline(t("After-sales progress"), progress));
    const history = list(item["events"]); if (history.length) page.append(timeline(t("Ticket updates"), history));
    if (Number(item["before_event"]) > 0) page.append(action(t("Load earlier updates"), () => leaveDraft(async () => {
      const more = row(await read("public_history", { ticket_id: selected, before_id: item["before_event"] }));
      renderDetail({ ...item, events: [...history, ...list(more["events"])], before_event: more["before_event"] });
    })));
    if (!resolved && item["can_reply"]) page.append(replyForm());
    if (!resolved && agent && item["agent"]) {
      if (item["can_reply"]) page.append(promiseForm());
      else page.append(el("p", t("Verify and link the customer on the ticket before publishing updates.")));
    }
    if (resolved && item["can_rate"] && !agent) {
      const stars = el("select");
      for (let i = 1; i <= 5; i++) { const option=el("option", String(i)); option.value=String(i); stars.append(option); }
      const rating = Number(item["rating"]); stars.value = String(rating || 5);
      const { block, send } = form(t("Rate the resolution"), t("Save rating"), async () =>
        renderDetail(row(await write("portal_rate", { ticket_id: selected, stars: Number(stars.value) }))));
      block.append(field(t("Rating (1–5)"), stars), send);
      page.append(block);
    }
    if (resolved && item["can_reopen"] && !agent) {
      page.append(action(t("Reopen ticket"), async () => renderDetail(row(await write("portal_reopen", { ticket_id: selected })))));
    }
  }
  const location = new URL(window.location.href);
  const addressed = location.pathname === `/erp/action-${env.action.id}` ? location.searchParams.get("active_id") : null;
  // The employee client names the page in its address and keeps the linked ticket in its route.
  const selectedTicket = env.action.params["ticket_id"] ?? env.route?.active_id ?? addressed;
  await attempt(() => (agent || selectedTicket != null) ? loadDetail(id(Number(selectedTicket))) : listPage(0));
  return { dispose() { disposed = true; abort.abort(); editor?.dispose(); pending = undefined; root.remove(); },
    edits: { dirty: () => dirty, busy: () => busy,
      save: async () => {
        if (!draftForm) return;
        if (!draftForm.reportValidity()) throw new Error(t("Complete the required fields."));
        const submit = submissions.get(draftForm);
        if (submit) await attempt(submit);
        if (dirty) throw new Error(alert.textContent || t("The draft could not be saved."));
      },
      discard: () => { dirty = false; if (loaded) renderDetail(loaded); else if (draftForm) draftForm.reset(); },
    } };
}
