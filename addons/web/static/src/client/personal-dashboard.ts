/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
import { button, el, errorMessage, labelled } from "./dom.js";
import { ClientError } from "./transport.js";
import type { ClientActionEnvironment, ClientActionHandle } from "./registry.js";
import type { DialogService } from "./dialog-service.js";
import type { Route } from "./route.js";
import { bindFilters, choicesFor, DashboardStore, isDate, type Card, type FilterField, type GlobalFilter, type Mapping, type PersonalCard } from "./personal-data.js";
import type { PersonalChart } from "./personal-chart.js";
import { MetadataCache } from "./metadata-cache.js";
import { icon } from "./icons.js";
import { t } from "./translate.js";

export const DASHBOARD = "web.personal_dashboard";
export const reportCard = (tag: string): boolean => tag === "reporting.report" || tag === "account_reporting.dimension_analysis";

export interface CardScope {
  card: PersonalCard; filters: GlobalFilter[]; fields: FilterField[];
  metadata: MetadataCache;
  aggregate(model: string, args: Record<string, unknown>): Promise<unknown>;
  note(labels: string[]): void;
  changed(model: string): void;
  expire(): void;
}
export interface CardController {
  mount(): Promise<void>;
  dispose(): void;
  dirty(): boolean;
  busy(): boolean;
  save(): Promise<void>;
  discard(): void;
  chart(): Promise<PersonalChart | undefined>;
  snapshot(): Pick<PersonalCard, "route" | "state">;
  compare(): Promise<unknown>;
  capture(): void;
}
export type DashboardHost = {
  context: Record<string, unknown>;
  controller: (host: HTMLElement, scope: CardScope) => CardController;
  open: (route: Route) => Promise<void>;
  expire: () => void;
  resolveActions: () => Promise<{ action: string; model: string; title: string; view_type: string }[]>;
};

function input(value = "", type = "text"): HTMLInputElement {
  const field = el("input"); field.type = type; field.value = value; return field;
}
function select(choices: string[][], value?: string): HTMLSelectElement {
  const field = el("select");
  for (const [id, name] of choices) { const item = el("option", name); item.value = id!; field.append(item); }
  if (value !== undefined) field.value = value;
  return field;
}

function editor(dialogs: DialogService, title: string, body: HTMLElement, submit: string, save: () => Promise<void>): void {
  const footer = el("div", undefined, "personal-actions"), feedback = el("div");
  feedback.setAttribute("role", "alert"); body.append(feedback);
  let pending = false;
  const accept = button(submit, () => {
    if (pending) return;
    pending = accept.disabled = true;
    void save().then(() => handle.close(), error => {
      feedback.textContent = errorMessage(error); pending = accept.disabled = false;
    });
  }, "primary");
  footer.append(button(t("Cancel"), () => { if (!pending) handle.close(); }), accept);
  const handle = dialogs.open({ title, body, footer, size: "sm", dismiss: () => !pending });
}

export function pinButton(dialogs: DialogService, store: DashboardStore, capture: () => PersonalCard, notice: (message: string) => void): HTMLButtonElement {
  const pin = button("", () => {
    let card: PersonalCard;
    try { card = capture(); } catch (error) { notice(errorMessage(error)); return; }
    const body = el("div", undefined, "personal-fields"), name = input(card.title.slice(0, 128));
    name.maxLength = 128;
    body.append(labelled(t("Card title"), name), el("p", card.model + " · " + (card.route.view_type ?? t("Report"))),
      el("p", t("Saves this view and its filters. Unsaved business changes stay here.")));
    let submission: Promise<{ revision: number; cards: Card[] }> | undefined;
    editor(dialogs, t("Add to My Dashboard"), body, t("Add"), async () => {
      if (!name.value.trim()) throw new ClientError("validation", t("Enter a title."));
      submission ??= store.load().catch(error => { submission = undefined; throw error; });
      const { revision, cards } = await submission;
      try {
        await store.save({ revision, cards: [...cards, { ...card, title: name.value.trim() }] });
      } catch (error) {
        // A confirmed revision conflict can be rebased on the next click. An
        // uncertain write must retry the same revision and request identity.
        if (error instanceof ClientError && error.kind === "validation" && error.status === 409) submission = undefined;
        throw error;
      }
      notice(t("Added to My Dashboard."));
    });
  }, "personal-pin");
  pin.title = t("Add to My Dashboard"); pin.setAttribute("aria-label", pin.title);
  pin.append(icon("layout-grid"), el("span", t("Add to My Dashboard")));
  return pin;
}

interface Slot {
  article: HTMLElement; view: HTMLElement; status: HTMLElement; title: HTMLElement;
  scope: CardScope; controller?: CardController; token: number; pending: boolean; loaded: boolean;
  loadedAt?: string; loading?: Promise<void>; settled?: () => void;
  refresh(): void;
}
const available = (card: Card): card is PersonalCard => !("unavailable" in card);
// PostgreSQL JSON objects do not preserve insertion order. Key order must not discard a draft.
function same(a: unknown, b: unknown): boolean {
  if (a === b) return true;
  if (!a || !b || typeof a !== "object" || typeof b !== "object" || Array.isArray(a) !== Array.isArray(b)) return false;
  const keys = Object.keys(a);
  return keys.length === Object.keys(b).length && keys.every(key => Object.hasOwn(b, key) && same(Reflect.get(a, key), Reflect.get(b, key)));
}

export async function mountPersonalDashboard(env: ClientActionEnvironment, host: DashboardHost): Promise<ClientActionHandle> {
  const store = new DashboardStore(env.rpc, host.context);
  let board = await store.load(), cards = structuredClone(board.cards);
  const root = el("section", undefined, "personal-dashboard"), toolbar = el("div", undefined, "personal-toolbar");
  const grid = el("div", undefined, "personal-grid"), feedback = el("div", undefined, "personal-feedback");
  const chips = el("div", undefined, "personal-actions");
  feedback.setAttribute("role", "status");
  const slots = new Map<string, Slot>(), selected = new Set<string>();
  let editing = false, writing = false, disposed = false, dragged = "", running = 0, refreshNumber = 0;
  let filters: GlobalFilter[] = [], analysis = new AbortController();
  const metadata = new MetadataCache();
  const inflight = new Map<string, Promise<unknown>>();
  const aggregate = (model: string, args: Record<string, unknown>): Promise<unknown> => {
    const key = JSON.stringify([model, args]);
    const found = inflight.get(key);
    if (found) return found.then(value => structuredClone(value));
    const call = env.rpc.call(model, "formatted_read_grouping_sets", args).finally(() => {
      if (inflight.get(key) === call) inflight.delete(key);
    });
    inflight.set(key, call);
    return call;
  };
  const queue: (() => Promise<void>)[] = [];
  const invalidate = (): void => { inflight.clear(); analysis.abort(); analysis = new AbortController(); };
  const run = (job: () => Promise<void>): void => {
    feedback.textContent = "";
    void job().catch(error => { if (!disposed) feedback.textContent = errorMessage(error); });
  };
  const pump = (): void => {
    while (!disposed && running < 4 && queue.length) {
      running++; void queue.shift()!().finally(() => { running--; pump(); });
    }
  };
  const dirty = (s: Slot): boolean => !!s.controller?.dirty();
  const busy = (s: Slot): boolean => !!s.controller?.busy();
  const stop = (slot: Slot): void => {
    slot.settled?.(); slot.loading = slot.settled = undefined;
    slot.token++; slot.controller?.dispose(); slot.controller = undefined; slot.view.replaceChildren(); slot.loaded = false;
  };
  // Redact both the editing copy and Cancel's baseline. A layout conflict must
  // never bring a revoked title, query or assistant selection back into view.
  const redact = (ids: Set<string>): void => {
    if (!ids.size) return;
    invalidate(); metadata.clear();
    const hide = (card: Card): Card => ids.has(card.id) ? { id: card.id, unavailable: true } : card;
    board = { ...board, cards: board.cards.map(hide) };
    cards = cards.map(hide);
    render();
  };
  const changed = (source: Slot, model: string): void => {
    if (disposed) return;
    invalidate();
    for (const other of slots.values()) {
      if (other !== source && !deferred.has(other.article) && other.scope.card.model === model) load(other);
    }
  };
  const load = (slot: Slot): void => {
    if (disposed) return;
    if (dirty(slot) || busy(slot)) { slot.pending = true; slot.refresh(); return; }
    stop(slot);
    const token = slot.token, valid = (): boolean => !disposed && slot.token === token;
    slot.pending = false; slot.loadedAt = undefined;
    slot.status.textContent = t("Loading…");
    slot.loading = new Promise(resolve => { slot.settled = resolve; });
    queue.push(async () => {
      if (!valid()) return;
      try {
        slot.scope.filters = filters;
        if (slot.scope.card.model === "ir.actions.client") slot.scope.note(bindFilters(filters, [], undefined, env.editorLocale.tz).labels);
        const controller = host.controller(slot.view, slot.scope);
        slot.controller = controller;
        await controller.mount();
        if (!valid()) return;
        slot.loaded = true; slot.loadedAt = new Date().toLocaleTimeString(); slot.refresh();
      } catch (error) {
        if (!valid()) return;
        stop(slot);
        slot.status.textContent = t("Unable to load");
        const denied = error instanceof ClientError && (error.kind === "permission" || error.kind === "session");
        if (denied) { redact(new Set([slot.scope.card.id])); return; }
        slot.view.append(el("p", errorMessage(error)),
          button(t("Retry"), () => load(slot)));
      } finally {
        if (valid()) slot.settled?.();
      }
    });
    pump();
  };
  const deferred = new Map<Element, Slot>();
  const near = typeof IntersectionObserver === "function" ? new IntersectionObserver(entries => {
    for (const entry of entries) {
      const slot = deferred.get(entry.target);
      if (!entry.isIntersecting || !slot) continue;
      deferred.delete(slot.article); near?.unobserve(slot.article); load(slot);
    }
  }, { rootMargin: "320px" }) : undefined;
  const updateFilters = (next: GlobalFilter[]): void => {
    invalidate(); filters = next; chips.replaceChildren();
    for (const f of filters) chips.append(button((f.source?.label ?? t("Period")) + " · " + f.value + (f.end ? " – " + f.end : "") + " ×",
      () => updateFilters(filters.filter(x => x !== f)), "personal-chip"));
    for (const s of slots.values()) {
      if (deferred.has(s.article)) continue;
      const affects = (list: GlobalFilter[]) => bindFilters(list, s.scope.fields, s.scope.card.mapping, env.editorLocale.tz);
      const before = affects(s.scope.filters), after = affects(next);
      if (!s.loaded || !same(before.bound, after.bound)) load(s);
      else {
        s.scope.filters = next;
        if (!same(before.labels, after.labels)) s.scope.note(after.labels);
      }
    }
  };
  const addFilter = (): void => {
    const fields = new Map<string, FilterField>();
    for (const s of slots.values()) for (const f of s.scope.fields) if (!isDate(f)) fields.set(f.name, f);
    const body = el("div", undefined, "personal-fields");
    const key = select([["period", t("Period")], ...[...fields].map(([name, f]) => [name, f.label + " · " + name])]);
    const from = input("", "date"), to = input("", "date"), start = labelled(t("From"), from), end = labelled(t("Through"), to);
    key.onchange = () => {
      const f = fields.get(key.value);
      from.type = f ? "text" : "date"; from.value = ""; end.hidden = !!f;
      start.firstElementChild!.textContent = !f ? t("From") : f.kind === "many2one" ? t("Record ID") : t("Exact value");
    };
    body.append(labelled(t("Filter"), key), start, end);
    editor(env.messages.dialogs, t("Dashboard filter"), body, t("Apply"), async () => {
      const field = fields.get(key.value);
      if (!from.value.trim() || !field && (!to.value || to.value < from.value)) throw new ClientError("validation", t("Choose a value or a valid date range."));
      const next: GlobalFilter = { key: key.value, value: from.value.trim(), ...(field ? { source: field } : { end: to.value }) };
      if (field) bindFilters([next], [field], undefined, env.editorLocale.tz);
      updateFilters([...filters.filter(f => f.key !== next.key), next]);
    });
  };
  const save = async (next: Card[], preview = false): Promise<void> => {
    if (writing || disposed) throw new ClientError("validation", t("The dashboard is busy or has closed."));
    for (const [id, s] of slots) {
      const after = next.find(c => c.id === id);
      if ((!after || !available(after) || sourceChanged(s.scope.card, after)) && (dirty(s) || busy(s))) {
        throw new ClientError("validation", t("Save or discard the draft first.") + " " + s.scope.card.title);
      }
    }
    refreshNumber++; writing = true;
    try {
      const result = await store.save({ revision: board.revision, cards: next }, preview);
      if (preview || disposed) return;
      board = result; cards = structuredClone(board.cards); editing = false;
      invalidate(); render();
    } finally { writing = false; }
  };
  const sourceChanged = (a: PersonalCard, b: PersonalCard): boolean =>
    a.model !== b.model || !same(a.route, b.route) || !same(a.state, b.state) || !same(a.chart, b.chart) || !same(a.mapping, b.mapping);
  const update = (card: PersonalCard): Promise<void> => save(cards.map(previous => previous.id === card.id ? card : previous));
  const settings = (s: Slot): void => {
    const { card, fields } = s.scope;
    const body = el("div", undefined, "personal-fields"), title = input(card.title);
    title.maxLength = 128;
    body.append(labelled(t("Card title"), title));
    const rows: { key: string; field: HTMLSelectElement; mode: HTMLSelectElement }[] = [];
    const active = filters.some(f => f.key === "period") ? filters : [{ key: "period", value: "" }, ...filters];
    for (const f of active) {
      const saved = card.mapping?.[f.key], options = choicesFor(f, fields);
      const field = select([["", t("Automatic")], ...options.map(v => [v.name, v.label + " · " + v.name])], saved?.field);
      const mode = select([["replace", t("Temporarily replace")], ["and", t("Combine")], ["ignore", t("Ignore")]], saved?.mode);
      body.append(labelled(f.source?.label ?? t("Period"), field), labelled(t("When filters overlap"), mode));
      rows.push({ key: f.key, field, mode });
    }
    editor(env.messages.dialogs, t("Card settings"), body, t("Save"), async () => {
      const mapping: Record<string, Mapping> = { ...card.mapping };
      for (const { key, field, mode } of rows) {
        if (!field.value && mode.value === "replace") delete mapping[key];
        else {
          if (!field.value && mode.value === "and") throw new ClientError("validation", t("Choose a field to combine filters."));
          mapping[key] = { field: field.value, mode: mode.value as Mapping["mode"] };
        }
      }
      await update({ ...card, title: title.value.trim(), mapping });
    });
  };
  const assistant = (): boolean => !document.dispatchEvent(new Event("erp:dashboard-assistant-available", { cancelable: true }));
  const ask = (mode: "analyze" | "design", id?: string): void => {
    if (editing || writing) return;
    if (mode === "analyze" && env.activeCompanyIds?.length !== 1) {
      feedback.textContent = t("Select one company to compare dashboard figures.");
      return;
    }
    const signal = analysis.signal;
    const chosen = cards.filter(available).filter(c => mode === "design" || (id ? c.id === id : !selected.size || selected.has(c.id)));
    const submit = (proposal: PersonalCard[], preview: boolean): Promise<void> => {
      if (mode !== "design" || signal.aborted || editing) throw new ClientError("validation", t("Review the current dashboard before applying this design."));
      return save([...structuredClone(proposal), ...cards.filter(c => !available(c))], preview);
    };
    const detail = {
      company: env.currentCompanyId, mode, cards: structuredClone(chosen), signal,
      filters: [{ id: "period", title: t("Period") }, ...filters.filter(f => f.source).map(f => ({ id: f.key, title: f.source!.label, type: f.source!.kind, relation: f.source!.relation ?? undefined }))],
      resolveActions: host.resolveActions,
      open: async (key: string) => {
        const card = chosen.find(c => c.id === key);
        if (!card || signal.aborted) throw new ClientError("validation", t("The dashboard is busy or has closed."));
        await host.open(card.route);
      },
      details: async (model: string, domain: unknown[]) => {
        signal.throwIfAborted();
        if (!env.currentCompanyId) throw new ClientError("validation", t("The dashboard is busy or has closed."));
        await env.open({ type: "ir.actions.act_window", name: t("Open source"), res_model: model,
          domain, views: [[null, "list"], [null, "form"]], target: "current" }, { sourceCompanyId: env.currentCompanyId });
      },
      fields: async (model: string) => {
        const raw = await env.rpc.call(model, "fields_get", { attributes: ["type", "relation"], context: host.context }, { signal });
        return Object.entries(raw as Record<string, { type: string; relation?: string }>).map(([name, f]) => ({ name, type: f.type, relation: typeof f.relation === "string" ? f.relation : undefined }));
      },
      preview: (next: PersonalCard[]) => submit(next, true), apply: (next: PersonalCard[]) => submit(next, false),
      read: async (key: string) => {
        const slot = slots.get(key);
        signal.throwIfAborted();
        if (!chosen.some(c => c.id === key) || !slot) throw new ClientError("validation", t("This view is no longer available."));
        if (deferred.delete(slot.article)) { near?.unobserve(slot.article); load(slot); }
        await slot.loading;
        if (!slot.loaded || !slot.controller || signal.aborted || slot.pending)
          throw new ClientError("validation", t("Refresh the card to compare its saved figures."));
        return slot.controller.compare();
      },
    };
    if (document.dispatchEvent(new CustomEvent("erp:dashboard-assistant", { cancelable: true, detail }))) feedback.textContent = t("The assistant is unavailable.");
  };
  const move = (id: string, to: number): void => {
    const from = cards.findIndex(c => c.id === id);
    if (!editing || writing || from < 0 || to < 0 || to >= cards.length || to === from) return;
    const [card] = cards.splice(from, 1); cards.splice(to, 0, card!); render();
    slots.get(id)?.article.querySelector<HTMLElement>(".personal-grip")?.focus();
  };
  const create = (card: PersonalCard): Slot => {
    const article = el("article", undefined, "personal-card"), bar = el("header", undefined, "personal-bar");
    const title = el("h2", card.title), status = el("span", undefined, "personal-status");
    const note = el("small", undefined, "personal-filter-note"), view = el("div", undefined, "personal-view");
    const controls = el("div", undefined, "personal-actions"), layout = el("div", undefined, "personal-actions personal-layout");
    const check = input("", "checkbox");
    check.setAttribute("aria-label", t("Select for analysis"));
    check.onchange = () => { if (check.checked) selected.add(card.id); else selected.delete(card.id); };

    const s: Slot = {
      article, view, title, status, token: 0, pending: false, loaded: false,
      scope: {
        card, fields: [], filters, metadata, aggregate, note: labels => { note.textContent = labels.join(" · "); },
        changed: model => changed(s, model), expire: host.expire,
      },
      refresh: () => {
        if (disposed || !s.loaded) return;
        const draft = dirty(s);
        const message = [draft ? t("Unsaved changes") : "", s.pending ? t("Refresh pending") : "", s.loadedAt].filter(Boolean).join(" · ");
        if (status.textContent !== message) status.textContent = message;
        article.classList.toggle("has-draft", draft);
        if (s.pending && !draft && !busy(s)) { load(s); }
      },
    };
    const onEdit = (): void => queueMicrotask(s.refresh);
    view.addEventListener("input", onEdit); view.addEventListener("change", onEdit); view.addEventListener("click", onEdit);
    const grip = button("⠿", () => grip.focus(), "personal-grip");
    grip.draggable = true; grip.title = t("Move card"); grip.setAttribute("aria-label", grip.title);
    grip.ondragstart = e => { dragged = card.id; e.dataTransfer?.setData("text/plain", card.id); };
    grip.ondragend = () => { dragged = ""; };
    article.ondragover = e => { if (editing && dragged) e.preventDefault(); };
    article.ondrop = e => { if (editing && dragged) { e.preventDefault(); move(dragged, cards.findIndex(c => c.id === card.id)); dragged = ""; } };
    const shift = (delta: number): void => move(card.id, cards.findIndex(c => c.id === card.id) + delta);
    grip.onkeydown = e => {
      if (["ArrowUp", "ArrowLeft", "ArrowDown", "ArrowRight"].includes(e.key)) { e.preventDefault(); shift(["ArrowUp", "ArrowLeft"].includes(e.key) ? -1 : 1); }
    };
    const resize = (key: "width" | "height", delta: number): void => {
      if (writing) return;
      const current = s.scope.card;
      current[key] = Math.min(12, Math.max(1, current[key] + delta)); size(s);
    };
    layout.append(grip, button(t("Earlier"), () => shift(-1)), button(t("Later"), () => shift(1)),
      button(t("Narrower"), () => resize("width", -1)), button(t("Wider"), () => resize("width", 1)),
      button(t("Shorter"), () => resize("height", -1)), button(t("Taller"), () => resize("height", 1)),
      button(t("Remove"), () => {
        if (dirty(s) || busy(s)) { feedback.textContent = t("Save or discard the draft first."); return; }
        if (!writing) { cards = cards.filter(c => c.id !== card.id); render(); }
      }));
    const askCard = button(t("Ask AI"), () => ask("analyze", card.id), "personal-ai");
    const chart = button(t("Visualize"), () => run(async () => {
      if (!s.loaded || !s.controller || dirty(s) || busy(s)) throw new ClientError("validation", t("Finish editing before changing the visualization."));
      const base = s.scope.card.chart ? s.scope.card : { ...s.scope.card, ...s.controller.snapshot() };
      const spec = await s.controller.chart();
      if (spec && !disposed) await update({ ...base, chart: spec });
    }));
    const reset = button(t("Original view"), () => run(async () => {
      const original = { ...s.scope.card }; delete original.chart; await update(original);
    }), "personal-original");
    chart.hidden = !["list", "pivot", "graph"].includes(card.route.view_type ?? "");
    const keep = button(t("Keep view"), () => run(async () => {
      if (!s.loaded || !s.controller || dirty(s) || busy(s)) throw new ClientError("validation", t("Finish editing before saving this view."));
      await update({ ...s.scope.card, ...s.controller.snapshot() });
    }), "personal-keep");
    controls.append(button(t("Open source"), () => run(() => host.open(s.scope.card.route))),
      keep, chart, reset, button(t("Settings"), () => settings(s)), askCard);
    check.className = "personal-ai";
    bar.append(check, title, status, controls, layout);
    article.append(bar, note, view);
    return s;
  };
  const size = (s: Slot): void => {
    s.article.style.setProperty("--card-width", String(s.scope.card.width));
    s.article.style.setProperty("--card-height", String(s.scope.card.height));
  };
  const refresh = button(t("Refresh"), () => run(async () => {
    if (writing || editing) return;
    const current = ++refreshNumber;
    invalidate();
    metadata.clear();
    const fresh = await store.load();
    if (disposed || current !== refreshNumber) return;
    invalidate();
    if (fresh.revision !== board.revision && [...slots.values()].some(s => busy(s) || dirty(s))) {
      feedback.textContent = t("Layout changed elsewhere. Review your drafts before reloading.");
      redact(new Set(fresh.cards.filter(c => !available(c)).map(c => c.id)));
      return;
    }
    board = fresh; cards = structuredClone(fresh.cards); render(true);
  }));
  const arrange = button(t("Edit layout"), () => { if (!writing) { refreshNumber++; editing = true; invalidate(); render(); } });
  const cancel = button(t("Cancel"), () => { if (!writing) { cards = structuredClone(board.cards); editing = false; render(); } });
  const saveLayout = button(t("Save dashboard layout"), () => run(() => save(cards)), "primary");
  const query = button(t("Ask AI"), () => ask("analyze"), "personal-ai");
  const design = button(t("Design with AI"), () => ask("design"), "personal-ai");
  const add = button(t("Add filter"), addFilter);
  toolbar.append(add, chips, refresh, arrange, cancel, saveLayout, query, design);
  const ready = (): void => {
    const active = assistant();
    root.classList.toggle("has-assistant", active);
    if (active) for (const s of slots.values()) s.controller?.capture();
  };
  function render(reload = false): void {
    root.classList.toggle("is-arranging", editing);
    arrange.hidden = refresh.hidden = editing; cancel.hidden = saveLayout.hidden = !editing;
    query.disabled = design.disabled = editing;
    for (const [id, slot] of slots) {
      const card = cards.find(c => c.id === id);
      if (!card || !available(card)) { deferred.delete(slot.article); near?.unobserve(slot.article); stop(slot); slot.article.remove(); slots.delete(id); selected.delete(id); }
    }
    for (const item of grid.querySelectorAll(".personal-placeholder")) item.remove();
    if (!cards.length) grid.append(el("p", t("Open a view, choose Add to My Dashboard, then return here to arrange your cards."), "personal-placeholder"));
    for (const card of cards) {
      if (!available(card)) {
        const locked = el("article", undefined, "personal-placeholder");
        locked.append(el("p", t("This view is no longer available.")));
        if (editing) locked.append(button(t("Remove"), () => { if (!writing) { cards = cards.filter(c => c.id !== card.id); render(); } }));
        grid.append(locked); continue;
      }
      const old = slots.get(card.id), slot = old ?? create(card);
      const loadNow = !old || reload || sourceChanged(slot.scope.card, card);
      slots.set(card.id, slot);
      slot.scope.card = card; slot.title.textContent = card.title;
      slot.article.querySelector<HTMLElement>(".personal-original")!.hidden = !card.chart;
      slot.article.querySelector<HTMLElement>(".personal-keep")!.hidden = !!card.chart;
      size(slot); grid.append(slot.article);
      if (loadNow) {
        if (near && !slot.controller && slots.size > 4) {
          deferred.set(slot.article, slot); near.observe(slot.article);
        } else load(slot);
      }
    }
  }
  root.append(toolbar, feedback, grid); env.host.append(root);
  // Controllers need a connected popover host. Navigation first builds this action off screen.
  const firstFrame = requestAnimationFrame(() => {
    if (!disposed) { render(); ready(); }
  });
  document.addEventListener("erp:dashboard-assistant-ready", ready);
  // Some controls finish an asynchronous onchange without dispatching another DOM event.
  const changes = new MutationObserver(entries => {
    for (const s of slots.values()) if (entries.some(e => s.view.contains(e.target))) s.refresh();
  });
  changes.observe(grid, { childList: true, subtree: true, attributes: true, attributeFilter: ["class", "disabled"] });
  return {
    edits: {
      busy: () => writing || [...slots.values()].some(busy),
      dirty: () => editing && !same(cards, board.cards) || [...slots.values()].some(dirty),
      save: async () => {
        for (const s of slots.values()) if (dirty(s)) await s.controller!.save();
        if (editing) await save(cards);
      },
      discard: () => { for (const s of slots.values()) if (dirty(s)) s.controller!.discard(); },
    },
    dispose: () => {
      disposed = true; cancelAnimationFrame(firstFrame); analysis.abort(); changes.disconnect(); near?.disconnect(); deferred.clear(); inflight.clear(); queue.length = 0;
      document.removeEventListener("erp:dashboard-assistant-ready", ready);
      for (const s of slots.values()) stop(s);
      slots.clear(); root.remove();
    }
  };
}
