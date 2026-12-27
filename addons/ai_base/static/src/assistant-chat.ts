/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
import { dashboardAssistant } from "./dashboard-assistant.js";
import { t } from "./conversation-i18n.js";
import { icon, type Command, type IconName, type SystrayEnvironment } from "@erpforall/client";

import { companySales, isCompanySales, orderDrill } from "./company-sales.js";
import { insertDraft, messageTools, signal, starter } from "./conversation-ui.js";
import { screenControls } from "./screen-controls.js";
import { suggestions } from "./suggestions.js";
import { renderChatReply } from "./presentation.js";
import { assistantSession, messageCanvases, readHistoryPolicy, type AssistantSession, type AssistantMessage } from "./assistant-session.js";
import { disposeSurfaceTree } from "./surface.js";
import { assistantViews } from "./surface-host.js";
import { isSurface } from "./surface-wire.js";
import { translator } from "./surface-i18n.js";
import { renderOperations } from "./operations.js";
import { sessionPanel, type SessionPanelHandle } from "./session-panel.js";

function control(label: string, glyph: IconName, style: string): HTMLButtonElement {
  const button = document.createElement("button");
  button.type = "button";
  button.className = style;
  button.setAttribute("aria-label", label);
  button.title = label;
  button.append(icon(glyph));
  return button;
}

function object(value: unknown): value is Record<string, unknown> {
  return value !== null && typeof value === "object" && !Array.isArray(value);
}

/** The command palette and toolbar open the same active company window. */
export function assistantCommands({ searchValue }: { searchValue: string }): Command[] {
  const button = document.querySelector<HTMLButtonElement>(".ai-chat-trigger:not([hidden]), .ai-chat-trigger[data-workspace-active=true]");
  const name = t("Open AI Assistant");
  if (!button || !name.toLowerCase().includes(searchValue.trim().toLowerCase())) return [];
  return [{ id: "ai_base.open_assistant", name, action() {
    if (!button.isConnected) return;
    if (button.dataset["workspaceActive"] === "true") { button.click(); return; }
    if (button.hidden) return;
    if (button.getAttribute("aria-expanded") === "true") {
      document.getElementById("ai-assistant-dock")?.querySelector("textarea")?.focus();
    } else {
      button.click();
    }
  } }];
}

/** Authorized dock for the active company, sharing turns with the full-page workspace. */
export function assistantChat(env: SystrayEnvironment, request: typeof fetch = (url, options) => globalThis.fetch(url, options)) {
  const companies = env.context?.["allowed_company_ids"];
  const company: unknown = Array.isArray(companies) ? companies[0] : undefined;
  const token = env.csrfToken;
  const trigger = control(t("AI Assistant"), "message-square", "icon-button ai-chat-trigger");
  trigger.hidden = true;
  trigger.setAttribute("aria-expanded", "false");
  const lifetime = new AbortController();
  let session: AssistantSession | undefined;
  let workspaceId: number | undefined;
  let screenEnabled = false;
  let unsubscribe: (() => void) | undefined;
  let unsubscribeDraft: (() => void) | undefined;
  const dock = document.createElement("section");
  dock.className = "ai-chat-dock";
  dock.id = "ai-assistant-dock";
  trigger.setAttribute("aria-controls", dock.id);
  dock.setAttribute("role", "region");
  dock.setAttribute("aria-label", t("AI Assistant"));
  dock.hidden = true;
  const header = document.createElement("header");
  const title = document.createElement("h2");
  title.textContent = t("AI Assistant");
  const sessionsButton = control(t("Sessions"), "book-open", "icon-button ai-chat-sessions-trigger");
  sessionsButton.hidden = true;
  sessionsButton.setAttribute("aria-expanded", "false");
  sessionsButton.setAttribute("aria-controls", "ai-session-panel");
  const fold = control(t("Minimize chat"), "chevron-down", "icon-button");
  const close = control(t("Close chat"), "x", "icon-button");
  const studio = control(t("Open Canvas Studio"), "panels-top-left", "icon-button");
  studio.hidden = true;
  studio.onclick = () => {
    if (workspaceId && env.navigate && env.run) env.run(() => env.navigate!({action:String(workspaceId)}));
  };
  const fresh = control(t("New chat"), "plus", "icon-button ai-new-chat");
  fresh.onclick = () => {
    if (!session || session.busy) return;
    const draft = input.value;
    session.startNew();
    session.updateDock({ draft });
    closePanel();
    expand();
  };
  header.append(signal(), title, fresh, sessionsButton, studio, fold, close);

  const thread = document.createElement("div");
  thread.className = "ai-chat-thread";
  thread.setAttribute("role", "log");
  thread.setAttribute("aria-label", t("Messages"));
  thread.setAttribute("aria-live", "polite");
  const form = document.createElement("form");
  const input = document.createElement("textarea");
  input.rows = 2;
  input.placeholder = t("Ask a question…");
  input.setAttribute("aria-label", t("Message to AI Assistant"));
  const hint = document.createElement("p");
  hint.className = "ai-chat-hint";
  hint.textContent = t("Conversations are scoped to your account and active company.");
  const send = control(t("Send message"), "send", "erp-button erp-button-primary");
  send.type = "submit";
  send.disabled = true;
  const compose = document.createElement("div");
  compose.className = "ai-chat-compose";
  const actions = screenControls(env, input, () => minimize(false));
  if (!actions.trigger.hidden) input.placeholder = t("Ask or type / for actions");
  compose.append(actions.trigger, input, send);
  const include = document.createElement("button");
  include.type = "button";
  include.className = "erp-button erp-button-secondary";
  include.setAttribute("aria-label", t("Include current record"));
  function currentRecord(selected = env.screenSelection?.()): string | undefined {
    const model = env.assistantContext?.["active_model"];
    const id = env.assistantContext?.["active_id"];
    if (typeof model === "string" && /^[a-z][a-z0-9_.]*$/.test(model) && typeof id === "number" && Number.isSafeInteger(id) && id > 0) return model + " #" + id;
    const list = env.screenModel?.();
    if (list && /^[a-z][a-z0-9_.]*$/.test(list) && selected?.length && selected.length <= 50
        && selected.every(value => Number.isSafeInteger(value) && value > 0)) {
      return list + " #" + selected.join(", #");
    }
    return undefined;
  }
  function updateRecord() {
    const selected = env.screenSelection?.();
    const reference = currentRecord(selected);
    const count = selected?.length ?? 0;
    include.hidden = !reference && !count;
    include.disabled = count > 50 || !reference;
    include.textContent = count > 50 ? t("Select up to 50 records") : count ? t("Include selection ({count})", {count})
      : reference ? t("Include {reference}", {reference}) : "";
    include.setAttribute("aria-label", count ? include.textContent : t("Include current record"));
  }
  include.onclick = () => {
    const reference = currentRecord();
    if (reference) session?.updateDock({ draft: [input.value.trimEnd(), reference].filter(Boolean).join(" ") + " " });
    updateRecord();
    input.focus();
  };
  form.addEventListener("focusin", updateRecord);
  document.addEventListener("erp:selection-changed", () => { if (!dock.hidden) updateRecord(); }, { signal: lifetime.signal });
  form.append(include, actions.panel, compose, hint);
  const latest = control(t("Jump to latest answer"), "chevron-down", "ai-jump-latest");
  latest.append(t("Latest answer"));
  latest.hidden = true;
  latest.onclick = () => { thread.scrollTop = thread.scrollHeight; latest.hidden = true; input.focus(); };
  dock.append(header, thread, latest, form);

  // The session panel replaces the thread and form while it is open; the fold hides both surfaces.
  let panel: SessionPanelHandle | undefined;
  let panelOpen = false;
  let minimized = false;
  const renderViews = () => {
    fold.title = minimized ? t("Expand chat") : t("Minimize chat");
    fold.setAttribute("aria-label", fold.title);
    fold.setAttribute("aria-expanded", String(!minimized));
    fold.dataset["minimized"] = String(minimized);
    thread.hidden = form.hidden = panelOpen || minimized;
    if (form.hidden) { actions.close(); latest.hidden = true; }
    if (panel) panel.node.hidden = !panelOpen || minimized;
    sessionsButton.setAttribute("aria-expanded", String(panelOpen && !minimized));
  };

  let views: ReturnType<typeof assistantViews> | undefined;
  const ready = async () => {
    if (typeof company !== "number" || !Number.isSafeInteger(company) || company <= 0 || !token) return;
    const response = await request("/erp/ai/assistant/status", {
      credentials: "same-origin", redirect: "error", cache: "no-store", signal: lifetime.signal,
    });
    if ([401, 403, 404].includes(response.status)) return;
    if (!response.ok) throw new Error(t("Unable to check whether AI Assistant is available."));
    if (!response.headers.get("content-type")?.includes("application/json")) return;
    const data: unknown = await response.json();
    if (!object(data) || typeof data["available"] !== "boolean") throw new Error(t("Invalid assistant availability response."));
    if (lifetime.signal.aborted || !data["available"]) return;
    screenEnabled = object(data["history"]) && data["history"]["screen_actions"] === true;
    if (env.messages && object(data["history"]) && data["history"]["dashboard"] === true) {
      dashboardAssistant(company, token, request, env.messages, lifetime.signal);
    }
    const action = object(data["history"]) ? data["history"]["workspace_action_id"] : undefined;
    if (typeof action === "number" && Number.isSafeInteger(action) && action > 0) workspaceId = action;
    session = assistantSession(env.rpc ?? request, company, token, { ...(env.userId !== undefined && { userId: env.userId }), request, history: readHistoryPolicy(data["history"]) });
    views = assistantViews(env, session, company, token);
    trigger.hidden = false;
    sessionsButton.hidden = !env.rpc;
    studio.hidden = !(workspaceId && env.run && env.navigate);
    unsubscribeDraft = session.subscribeDraft(text => {
      if (input.value !== text) input.value = text;
      hint.textContent = session?.persistenceWarning || t("Conversations are scoped to your account and active company.");
      update();
    });
    unsubscribe = session.subscribe(renderMessages);
    renderMessages();
    const saved = session.readDock();
    if (!session.workspaceActive && saved.mode !== "closed") {
      expand(false);
      if (saved.mode === "minimized") minimize(false);
      thread.scrollTop = saved.scroll;
    }
  };
  void ready().catch(() => {
    if (!lifetime.signal.aborted) {
      env.messages?.notifications.add("AI Assistant availability could not be checked.", { level: "warning" });
    }
  });

  const expand = (focus = true) => {
    if (session?.focusWorkspaceChat()) return;
    updateSuggestions();
    updateRecord();
    if (!dock.isConnected) document.body.append(dock);
    dock.hidden = false;
    minimized = false;
    trigger.setAttribute("aria-expanded", "true");
    renderViews();
    if (focus) {
      if (panelOpen) panel?.node.querySelector<HTMLInputElement>(".ai-session-search")?.focus();
      else input.focus();
      session?.updateDock({ mode: "expanded" });
    }
  };
  const minimize = (focus = true) => {
    minimized = true;
    trigger.setAttribute("aria-expanded", "false");
    renderViews();
    if (focus) fold.focus();
    session?.updateDock({ mode: "minimized" });
  };
  const closePanel = () => {
    if (!panelOpen) return;
    panelOpen = false;
    renderViews();
    input.focus();
  };
  const openPanel = () => {
    if (!env.rpc || !session) return;
    if (!panel) {
      panel = sessionPanel({
        rpc: env.rpc,
        context: env.assistantContext,
        onResume: async (_summary, resume) => { await session!.resume(resume.id); closePanel(); },
        onClose: () => closePanel(),
      });
    }
    if (!panel.node.isConnected) dock.insertBefore(panel.node, form);
    panelOpen = true;
    minimized = false;
    renderViews();
    trigger.setAttribute("aria-expanded", "true");
    panel.node.querySelector<HTMLInputElement>(".ai-session-search")?.focus();
    session.updateDock({ mode: "expanded" });
  };
  const onOtherSystrayOpen = (event: Event) => {
    if ((event as CustomEvent<string>).detail === "ai.chat" || dock.hidden) return;
    if (typeof matchMedia === "function" && matchMedia("(max-width: 768px)").matches) {
      panelOpen = false;
      dock.hidden = true;
      trigger.setAttribute("aria-expanded", "false");
    }
  };
  document.addEventListener("erp:systray-open", onOtherSystrayOpen);
  sessionsButton.onclick = () => { if (panelOpen) closePanel(); else openPanel(); };
  trigger.onclick = () => {
    if (dock.hidden || form.hidden) {
      document.dispatchEvent(new CustomEvent("erp:systray-open", { detail: "ai.chat" }));
      expand();
    } else {
      minimize();
    }
  };
  fold.onclick = () => { if (form.hidden && !panelOpen) expand(); else if (panelOpen && minimized) expand(); else minimize(); };
  close.onclick = () => {
    panelOpen = false;
    panel?.dispose();
    panel = undefined;
    session?.updateDock({ mode: "closed" });
    dock.hidden = true;
    trigger.setAttribute("aria-expanded", "false");
    trigger.focus();
  };
  dock.addEventListener("keydown", event => {
    if (event.key === "Escape") { event.preventDefault(); event.stopPropagation(); close.click(); }
  });
  const update = () => {
    send.disabled = !session || session.busy || !input.value.trim();
    sessionsButton.disabled = fresh.disabled = Boolean(session?.busy);
    fresh.hidden = !session?.messages.length;
    thread.setAttribute("aria-busy", String(Boolean(session?.busy)));
  };
  input.addEventListener("input", () => { session?.updateDock({ draft: input.value }); update(); });
  thread.addEventListener("scroll", () => {
    if (thread.scrollHeight - thread.scrollTop <= thread.clientHeight + 4) latest.hidden = true;
    if (!dock.hidden && !thread.hidden) session?.updateDock({ scroll: Math.max(0, thread.scrollTop) });
  });
  input.addEventListener("keydown", event => {
    if (event.key === "Enter" && !event.shiftKey && !event.isComposing) {
      event.preventDefault();
      if (!send.disabled) form.requestSubmit();
    }
  });
  const emptyPromptContainer = document.createElement("div");
  emptyPromptContainer.className = "ai-chat-empty-intro";
  const introP = document.createElement("p");
  introP.textContent = t("What would you like to explore?");
  const chipList = document.createElement("div");
  chipList.className = "ai-chat-chip-list";
  const topics = document.createElement("details");
  topics.className = "ai-chat-topics";
  const summary = document.createElement("summary");
  topics.append(summary, chipList);
  emptyPromptContainer.append(introP, topics);
  function updateSuggestions() {
    const model = env.assistantContext?.["active_model"];
    const topic = suggestions(env.screenModel?.() ?? (typeof model === "string" ? model : undefined));
    summary.textContent = topic.title;
    chipList.replaceChildren();
    for (const [index, [label, prompt]] of topic.items.entries()) {
      chipList.append(starter(index ? "list" : "chart-column", label, () => {
        insertDraft(input, prompt);
        if (session?.messages.length) topics.open = false;
      }));
    }
  }
  document.addEventListener("erp:screen-changed", () => {
    if (!dock.hidden) { updateRecord(); updateSuggestions(); actions.refresh(); }
  }, { signal: lifetime.signal });

  const rendered = new Map<AssistantMessage, HTMLElement>();
  function renderMessages() {
    if (!session) return;
    trigger.hidden = session.workspaceActive;
    trigger.dataset["workspaceActive"] = String(session.workspaceActive);
    if (session.workspaceActive) {
      panel?.dispose(); panel = undefined; panelOpen = false;
      dock.hidden = true;
      dock.remove();
      trigger.setAttribute("aria-expanded","false");
      return;
    }
    const atBottom = thread.scrollTop + thread.clientHeight >= thread.scrollHeight - 1;
    const visible = new Set(session.messages);
    const awaitingReply = [...rendered.keys()].some(message => message.state === "pending");
    for (const [item, part] of rendered) {
      if (!visible.has(item)) { disposeSurfaceTree(part); part.remove(); rendered.delete(item); }
    }
    if (visible.size === 0) {
      if (!emptyPromptContainer.isConnected) {
        updateSuggestions();
        topics.open = true;
        emptyPromptContainer.append(topics);
        thread.append(emptyPromptContainer);
      }
    } else {
      emptyPromptContainer.remove();
      if (topics.parentElement !== form) {
        updateSuggestions();
        topics.open = false;
        form.prepend(topics);
      }
    }
    let previous: HTMLElement | undefined;
    for (const item of visible) {
      const existing = rendered.get(item);
      if (existing) { previous = existing; continue; }
      const t = translator(isSurface(item.canvas) ? item.canvas.lang : undefined);
      const part = document.createElement("div");
      const author = document.createElement("strong");
      author.textContent = item.role === "user" ? t("You") : t("AI Assistant");
      part.className = "ai-chat-message " + (item.role === "user" ? "ai-chat-question" : "ai-chat-answer");
      const content = document.createElement("div");
      content.className = "ai-chat-content";
      content.classList.toggle("ai-chat-error", item.state === "error");
      if (item.role === "assistant" && item.state === "ready") {
        renderChatReply(content, item.text);
        if (item.proposal) content.append(actions.proposal(item.proposal));
        if (awaitingReply) part.classList.add("ai-message-arrival");
        renderOperations(content, item.operations, session, env.openRecord && env.run
          ? action => env.run!(() => env.openRecord!(action.res_model, action.res_id))
          : undefined);
        for (const c of messageCanvases(item)) {
          if (!object(c)) continue;
          const canvasCard = document.createElement("div");
          canvasCard.className = "ai-chat-canvas-card";
          const badge = document.createElement("div");
          badge.className = "ai-chat-canvas-badge";
          const iconEl = icon("panels-top-left");
          const titleSpan = document.createElement("strong");
          titleSpan.textContent = String(c["title"] || t("Canvas view"));
          badge.append(iconEl, titleSpan);

          const descP = document.createElement("p");
          descP.className = "ai-chat-canvas-desc";
          descP.textContent = String(c["description"] || t("Type: {type}", {type: String(c["canvas_type"] || "chart")}));

          const viewBtn = document.createElement("button");
          viewBtn.type = "button";
          viewBtn.className = "erp-button erp-button-secondary ai-chat-canvas-view-btn";
          viewBtn.textContent = t("View in Canvas Studio");
          viewBtn.addEventListener("click", () => {
            session?.showCanvas(c);
            if (!document.querySelector(".ai-workspace-canvas-stage") && workspaceId && env.navigate && env.run) {
              env.run(() => env.navigate!({action:String(workspaceId)}));
            }
          });
          if (isSurface(c)) {
            try { canvasCard.append(views!.inChat(c)); }
            catch {
              descP.textContent = t("Could not display this view. Ask for a fresh report.");
              canvasCard.append(descP);
            }
          } else if (isCompanySales(c)) canvasCard.append(companySales(c.data, orderDrill(env)));
          else canvasCard.append(badge, descP);
          if (workspaceId && env.navigate) canvasCard.append(viewBtn);
          content.append(canvasCard);
        }
      } else {
        content.textContent = item.text;
      }
      part.append(author, content);
      messageTools(part, item, input, t);
      thread.insertBefore(part, previous ? previous.nextSibling : thread.firstChild);
      previous = part;
      rendered.set(item, part);
    }
    hint.textContent = session.persistenceWarning || t("Conversations are scoped to your account and active company.");
    if (atBottom) { thread.scrollTop = thread.scrollHeight; latest.hidden = true; }
    else if (awaitingReply && !session.busy) latest.hidden = false;
    if (!visible.size || thread.hidden || thread.scrollHeight <= thread.clientHeight) latest.hidden = true;
    update();
  }
  form.addEventListener("submit", event => {
    event.preventDefault();
    const prompt = input.value.trim();
    if (!session || session.busy || !prompt) return;
    input.value = "";
    session.updateDock({ draft: "" });
    void session.send(prompt, undefined, screenEnabled ? actions.choices() : undefined);
    thread.scrollTop = thread.scrollHeight;
  });
  return { node: trigger, dispose() { lifetime.abort(); document.removeEventListener("erp:systray-open", onOtherSystrayOpen); panel?.dispose(); unsubscribe?.(); unsubscribeDraft?.(); disposeSurfaceTree(dock); dock.remove(); trigger.remove(); } };
}
