/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
import type { MessageServices } from "@erpforall/client";
import { t } from "./conversation-i18n.js";
import { choices, designTask, proposal, type Card, type Design } from "./dashboard-design.js";
import { analysis, select, verifiedProof, type Comparison } from "./dashboard-evidence.js";
import { actionError } from "./surface-i18n.js";
import { object } from "./surface-data.js";

interface Dashboard extends Design {
  company: number; signal: AbortSignal; mode: "analyze" | "design";
  read(id: string): Promise<Comparison>;
  open(id: string): Promise<void>;
  details(model: string, domain: unknown[]): Promise<void>;
}

function element<K extends keyof HTMLElementTagNameMap>(name: K, text = ""): HTMLElementTagNameMap[K] {
  const node = document.createElement(name);
  node.textContent = text;
  return node;
}

function preview(body: HTMLElement, cards: Card[], previous: Card[]) {
  const layout = element("ol");
  for (const card of cards) {
    const item = element("li");
    item.style.gridColumn = "span " + card.width;
    item.style.gridRow = "span " + card.height;
    const chart = card.chart;
    const settings = [card.model, card.route["view_type"], card.width + " × " + card.height];
    if (chart) settings.push(chart.mode, ...chart.groups, ...chart.series.map(s => s.measure + " · " + s.kind));
    for (const [filter, rule] of Object.entries(card.mapping ?? {})) settings.push([filter, rule.mode, rule.field].join(" "));
    if (!previous.some(c => c.id === card.id)) item.append(element("small", t("New card")));
    item.append(element("strong", card.title), element("span", settings.filter(Boolean).join(" · ")));
    layout.append(item);
  }
  body.append(element("h3", t("Layout preview")), layout);
}

/** A dashboard question is ephemeral. Do not put private aggregates in chat history or browser storage. */
export function dashboardAssistant(company: number, token: string, request: typeof fetch, messages: MessageServices, lifetime: AbortSignal) {
  async function post(payload: string, signal: AbortSignal) {
    if (new TextEncoder().encode(payload).length > 32768) throw new Error(t("Select fewer cards or shorten your request."));
    const response = await request("/erp/ai/assistant/ui", {
      method: "POST", credentials: "same-origin", redirect: "error", cache: "no-store", signal,
      headers: { "Content-Type": "application/json", "X-CSRF-Token": token }, body: payload,
    });
    if (!response.headers.get("content-type")?.includes("application/json")) throw new Error(t("The assistant could not complete this request."));
    const data = object(await response.json());
    signal.throwIfAborted();
    if (!response.ok) throw new Error(actionError(data["message"]));
    return data;
  }
  type Capture = Pick<Comparison, "request" | "shown"> & {
    company: number; signal: AbortSignal; card: Card; accept(proof: string): void;
  };
  // Serialize background reads per dashboard. A capture never starts a model turn.
  // Failure leaves the card without a baseline, explicitly shown as current-only on analysis.
  let pendingCapture = Promise.resolve();
  document.addEventListener("erp:dashboard-capture", event => {
    const detail = (event as CustomEvent<Capture>).detail;
    if (!detail || detail.company !== company || detail.signal.aborted || event.defaultPrevented) return;
    event.preventDefault();
    pendingCapture = pendingCapture.then(async () => {
      const signal = AbortSignal.any([lifetime, detail.signal]);
      signal.throwIfAborted();
      const selected = select(detail.card, { shown: detail.shown, latest: detail.shown, request: detail.request });
      const task = { mode: "capture", query: selected.query };
      const data = await post(JSON.stringify({ kind: "dashboard", company_id: company, task }), signal);
      detail.accept(verifiedProof(data, selected));
    }).catch(() => { /* No verified baseline. The next question can still use a fresh reading. */ });
  }, { signal: lifetime });
  const open = (host: Dashboard) => {
    const design = host.mode === "design";
    const local = new AbortController();
    const signal = local.signal;
    for (const scope of [lifetime, host.signal]) scope.addEventListener("abort", () => local.abort(), { once: true, signal });
    const title = design ? t("Design my dashboard") : t("Analyze dashboard figures");
    const body = element("div"), footer = element("div"), status = element("p"), result = element("div");
    body.className = "ai-dashboard-assistant";
    footer.className = "ai-dashboard-actions";
    const input = element("textarea");
    input.rows = 3;
    input.placeholder = design ? t("Which cards and charts would you like?") : t("Which patterns should I look for?");
    input.setAttribute("aria-label", title);
    input.autofocus = true;
    const cancel = element("button", t("Close")), send = element("button", design ? t("Preview") : t("Analyze"));
    const apply = element("button", t("Apply"));
    send.className = apply.className = "primary";
    send.disabled = apply.hidden = true;
    status.setAttribute("role", "status");
    body.append(element("p", host.cards.map(c => c.title).join(" · ")), input,
      element("small", design
        ? t("The AI receives card titles and menu choices. Review the proposed layout before applying it.")
        : t("The AI receives fresh grouped figures and filters for your active company. It can request other readable ERP aggregates.")),
      status, result);
    footer.append(cancel, send, apply);
    let pending = false, applying = false, proposed: Card[] | undefined;
    const dialog = messages.dialogs.open({ title, body, footer, size: "lg", signal, dismiss: () => !applying, onClose: () => local.abort() });
    cancel.onclick = () => { if (!applying) dialog.close(); };
    function reset() {
      result.replaceChildren();
      proposed = undefined;
      apply.hidden = true;
      send.disabled = pending || !input.value.trim();
      status.textContent = "";
    }
    input.oninput = reset;
    function run(save: boolean, job: () => Promise<void>) {
      if (pending || signal.aborted) return;
      pending = input.disabled = apply.disabled = send.disabled = true;
      applying = cancel.disabled = save;
      status.textContent = save ? t("Applying design…") : t("Preparing your answer…");
      void job().then(() => { status.textContent = ""; }, error => {
        if (!signal.aborted) status.textContent = error instanceof Error ? error.message : t("The assistant could not complete this request.");
      }).finally(() => {
        pending = applying = cancel.disabled = input.disabled = apply.disabled = false;
        send.disabled = !input.value.trim();
      });
    }
    send.onclick = () => {
      if (pending || !input.value.trim()) return;
      reset();
      run(false, async () => {
        const question = input.value.trim();
        const encode = (task: unknown) => JSON.stringify({ kind: "dashboard", company_id: company, question, task });
        const bytes = (text: string) => new TextEncoder().encode(text).length;
        const menu = design ? await host.resolveActions() : [];
        const actions = design ? choices(menu, question, 32768 - bytes(encode(designTask(host, [])))) : [];
        const selections: ReturnType<typeof select>[] = [];
        const skipped: string[] = [];
        if (!design) {
          for (const card of host.cards) {
            signal.throwIfAborted();
            try { selections.push(select(card, await host.read(card.id))); }
            catch { skipped.push(card.title); }
          }
          if (!selections.length) throw new Error(t("Refresh and select cards with saved grouped figures."));
        }
        signal.throwIfAborted();
        const task = design ? designTask(host, actions) : { mode: "analyze", queries: selections.map(item => ({ ...item.query, proof: item.proof })) };
        const payload = encode(task);
        const data = await post(payload, signal);
        if (typeof data["text"] !== "string") throw new Error(t("Invalid report response."));
        if (design) {
          proposed = await proposal(data["text"], host, actions, signal);
          signal.throwIfAborted();
          if (actions.length !== menu.length) result.append(element("p", t("The menu is large. The assistant received a selection based on your request.")));
          preview(result, proposed, host.cards);
          apply.hidden = false;
        } else {
          if (skipped.length) result.append(element("p", t("Excluded cards") + " · " + skipped.join(" · ")));
          const visit = (job: () => Promise<void>) => {
            if (signal.aborted) return;
            dialog.close();
            void job().catch(() => messages.notifications.add(t("The source is no longer available."), { level: "warning" }));
          };
          analysis(result, selections, data["sources"], data["text"], {
            open: id => visit(() => host.open(id)),
            details: (model, domain) => visit(() => host.details(model, domain)),
          });
        }
      });
    };
    apply.onclick = () => {
      const cards = proposed;
      if (!cards || apply.hidden) return;
      run(true, async () => { await host.apply(cards); dialog.close(); });
    };
  };

  document.addEventListener("erp:dashboard-assistant-available", event => event.preventDefault(), { signal: lifetime });
  document.addEventListener("erp:dashboard-assistant", event => {
    const host = (event as CustomEvent<Dashboard>).detail;
    if (!host || host.company !== company || host.signal.aborted || event.defaultPrevented ||
        (host.mode !== "analyze" && host.mode !== "design")) return;
    event.preventDefault();
    open(host);
  }, { signal: lifetime });
  document.dispatchEvent(new Event("erp:dashboard-assistant-ready"));
}
