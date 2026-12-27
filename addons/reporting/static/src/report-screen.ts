/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
// The dynamic report screen (design REPORTING.CORE §12): options and filter bar, the line tree with unfold,
// load more, sort, caret menu and drill-down, exports, and the state kept across the breadcrumb.
import { bindScreenActions, icon } from "@erpforall/client";
import type { ClientActionEnvironment, ClientActionHandle } from "@erpforall/client";
import * as data from "./report-data.js";
import type { Cell, Line, Options } from "./report-data.js";
import { exportButtons, type Exports } from "./report-export.js";
import { buildFilters, disclosure, message, type Disclosure } from "./report-filters.js";

const MODEL = "reporting.report";
/** The options a returning user gets back: what the user chose, not what the server derived (columns, periods). */
const KEPT = ["companies", "date", "comparison", "unfold_all", "unfolded", "loaded_pages", "hide_zero", "search", "order", "provider"] as const;

/** What a line's menu calls each action the server offers; a name this client does not know is shown as sent. */
const CARET_LABELS: Readonly<Record<string, string>> = { open: "Open", journal_items: "Journal items", partner: "Open partner", entry: "View journal entry", schedule: "Open schedule", entries: "View journal entries" };

function canDrill(cell: Cell): boolean {
  // Unless the server says otherwise, only a number has records behind it: a date or a text names a line, it does not sum one.
  return cell.drillable ?? (cell.kind !== "empty" && cell.kind !== "text" && cell.kind !== "date");
}

interface Shown { name: string; filters: data.Filters; options: Options; lines: Line[]; computedAt: string; hidden: readonly string[] }

class CompanySelectionChanged extends Error {
  constructor() { super("The saved report companies are no longer selected or available. Review your company selection before reopening this report."); }
}

function make<K extends keyof HTMLElementTagNameMap>(tag: K, className?: string, text?: string): HTMLElementTagNameMap[K] {
  const node = document.createElement(tag);
  if (className) node.className = className;
  if (text !== undefined) node.textContent = text;
  return node;
}

export class ReportScreen implements ClientActionHandle {
  private readonly root = make("section", "report-screen");
  private readonly bar = make("div", "report-bar");
  private readonly actions = make("div", "report-actions");
  private readonly scope = make("header", "report-scope");
  private readonly status = make("div", "report-status");
  private readonly scroller = make("div", "report-scroll");
  private readonly menu = make("div", "report-menu");
  private readonly buttons = new Map<string, HTMLButtonElement>();
  private shown: Shown | undefined;
  private initialOptions: ReturnType<typeof data.decodeOptions> | undefined;
  private filtersBar: { dispose(): void } | undefined;
  private caret: { disclosure: Disclosure; trigger: HTMLElement } | undefined;
  private failure: { message: string; retry: () => void } | undefined;
  private phase: "loading" | "ready" | "refreshing" = "loading";
  private readonly busy = new Set<string>();
  private exports: Exports | undefined;
  private generation = 0;
  private disposed = false;
  private activeId: string | undefined;
  private readonly currencies = new Map<number, data.Currency>();
  /** Currency ids already asked for, so a refused read is reported once and not repeated on every render. */
  private readonly askedCurrencies = new Set<number>();
  private readonly report: number;
  private readonly rpcContext: { context?: Record<string, unknown> };
  private readonly lang: string;

  constructor(private readonly env: ClientActionEnvironment) {
    const id = env.action.params["report"];
    if (typeof id !== "number" || !Number.isInteger(id) || id < 1) throw new Error("This report action does not name its report.");
    this.report = id; this.lang = env.editorLocale.lang;
    this.rpcContext = env.activeCompanyIds ? { context: {
      allowed_company_ids: env.activeCompanyIds, lang: env.editorLocale.lang, tz: env.editorLocale.tz
    } } : {};
    this.root.setAttribute("aria-label", env.action.name);
    this.status.setAttribute("role", "status");
    this.menu.hidden = true;
    this.scroller.addEventListener("click", event => this.onClick(event));
    this.scroller.addEventListener("keydown", event => this.onKey(event));
    this.actions.setAttribute("role", "toolbar"); this.actions.setAttribute("aria-label", "Report actions");
    const toolbar = make("div", "report-toolbar"); toolbar.append(this.bar, this.actions);
    const sheet = make("div", "report-sheet");
    sheet.append(this.scope, this.scroller, this.status);
    this.root.append(toolbar, sheet, this.menu);
    env.host.append(this.root);
    this.buildControls();
    this.render();
    void this.start();
  }

  // ---- calls ----
  private call(method: string, args: Record<string, unknown>): Promise<unknown> { return this.env.rpc.call(MODEL, method, { ...args, ...this.rpcContext }); }
  private readLines(options: Options, filters: data.Filters, page?: { line_id: string; offset: number }): Promise<unknown> {
    const wire = filters.indexedCells ? { ...options, indexed_cells: true } : options;
    return this.call(page ? "erp_report_expand" : "erp_report_lines", { options: wire, ...page });
  }
  private async open(previous: Options | false, restoring = false): Promise<void> {
    const gen = ++this.generation;
    const selected = restoring && previous ? previous["companies"] : undefined;
    if (selected !== undefined) {
      const allowed = this.env.companies.filter(c => !this.env.activeCompanyIds || this.env.activeCompanyIds.includes(c.id));
      if (!Array.isArray(selected) || !selected.length || new Set(selected).size !== selected.length ||
          !selected.every(id => allowed.some(c => c.id === id))) throw new CompanySelectionChanged();
    }
    const resolved = data.decodeOptions(await this.call("erp_report_options", { report: this.report, previous }));
    if (gen !== this.generation || this.disposed) return;
    // A server may normalize previous options after membership or report settings
    // changed. Do not run a saved report over a different set of companies.
    const current = resolved.options["companies"];
    if (Array.isArray(selected) && (!Array.isArray(current) || current.length !== selected.length ||
        !selected.every(id => current.includes(id)))) throw new CompanySelectionChanged();
    this.initialOptions = resolved;
    const loaded = data.decodeLines(await this.readLines(this.requestOptions(resolved.options, resolved.filters.currentOnly), resolved.filters));
    if (gen !== this.generation || this.disposed) return;
    this.commit({ name: resolved.name, filters: resolved.filters, ...loaded });
  }
  private async start(): Promise<void> {
    this.phase = "loading"; this.initialOptions = undefined; this.failure = undefined; this.render();
    const restored = this.env.restored;
    const saved = restored && typeof restored === "object" ? (restored as Record<string, unknown>) : null;
    const paramOptions = this.env.action.params["options"];
    const initialFromParams = paramOptions && typeof paramOptions === "object" && !Array.isArray(paramOptions) ? paramOptions as Options : false;
    const previous = saved && typeof saved["options"] === "object" && saved["options"] !== null ? saved["options"] as Options : initialFromParams;
    try { await this.open(previous, saved !== null); }
    catch (error) {
      if (this.disposed) return;
      if (previous === false || error instanceof CompanySelectionChanged) { this.fail(error, () => void this.start()); return; }
      this.env.notice(`The previous options of this report could not be restored: ${message(error)} The defaults are shown.`);
      try { await this.open(false); } catch (second) { if (!this.disposed) this.fail(second, () => void this.start()); return; }
    }
    if (typeof saved?.["scroll"] === "number") this.scroller.scrollTop = saved["scroll"];
  }
  /** The report with `options`; the screen keeps its table (dimmed) until the answer arrives, and keeps it if the answer is an error. */
  private requestOptions(options: Options, currentOnly = (this.shown ?? this.initialOptions)?.filters.currentOnly): Options {
    // A current-position request delegates Today to the server, including after the user's midnight.
    return currentOnly ? { ...options, date: { mode: "single", preset: "today" } } : options;
  }

  private reload(options: Options, renewScope = false): void {
    const base = this.shown ?? this.initialOptions;
    if (!base) return;
    const gen = ++this.generation;
    this.phase = this.shown ? "refreshing" : "loading"; this.failure = undefined; this.closeCaret(false); this.renderStatus(); this.syncControls();
    this.scroller.dataset["dim"] = String(this.shown !== undefined);
    const load = async (): Promise<void> => {
      const provider = options["provider"];
      const scoped = provider && typeof provider === "object" && Object.keys(provider).length > 0;
      let requested = this.requestOptions(options);
      let resolved: ReturnType<typeof data.decodeOptions> | undefined;
      if (renewScope && scoped) {
        resolved = data.decodeOptions(await this.call("erp_report_options", { report: this.report, previous: requested }));
        if (gen !== this.generation || this.disposed) return;
        requested = this.requestOptions(resolved.options, resolved.filters.currentOnly);
      }
      const raw = await this.readLines(requested, (resolved ?? base).filters);
      if (gen !== this.generation || this.disposed) return;
      this.commit({ ...base, ...resolved, ...data.decodeLines(raw) });
    };
    void load().catch((error: unknown) => {
      if (gen === this.generation && !this.disposed) this.fail(error, () => this.reload(options, true));
    });
  }
  private commit(next: Shown): void {
    data.validateProviderOptions(next.options, next.filters);
    this.shown = next; this.initialOptions = undefined; this.failure = undefined; this.phase = "ready"; this.busy.clear();
    this.render();
  }
  /** Reads the symbol and position of the currencies the table shows; the amounts stay bare until the answer arrives. */
  private syncCurrencies(lines: readonly Line[]): void {
    const ids = data.missingCurrencies(lines, this.currencies).filter(id => !this.askedCurrencies.has(id));
    if (!ids.length) return;
    for (const id of ids) this.askedCurrencies.add(id);
    void this.env.rpc.call("res.currency", "web_read", { ids, specification: { symbol: {}, position: {} }, ...this.rpcContext }).then(raw => {
      if (this.disposed) return;
      for (const [id, currency] of data.decodeCurrencies(raw)) this.currencies.set(id, currency);
      this.renderTable();
    }).catch((error: unknown) => { if (!this.disposed) this.env.notice(`Currency symbols are not shown: ${message(error)}`); });
  }
  private fail(error: unknown, retry: () => void): void {
    this.failure = { message: message(error), retry }; this.phase = "ready"; this.render();
  }
  private patch(patch: Options): void {
    const base = this.shown ?? this.initialOptions;
    if (!base) return;
    const options = { ...base.options, ...patch };
    if (typeof patch["search"] === "string" && [...patch["search"]].length > base.filters.maxSearchChars) {
      this.env.notice(`Search is limited to ${base.filters.maxSearchChars} characters.`);
      return;
    }
    if (this.shown && ("hide_zero" in patch || ("search" in patch && !base.filters.serverSearch)) && this.phase === "ready" && !this.failure) {
      this.shown = { ...this.shown, options };
      this.render();
    } else {
      if ("loaded_pages" in options && !("hide_zero" in patch || "search" in patch)) options["loaded_pages"] = {};
      this.reload(options, true);
    }
  }

  // ---- state ----
  captureState(): unknown {
    if (!this.shown) return undefined;
    const options: Options = {};
    for (const key of KEPT) if (key in this.shown.options) options[key] = this.shown.options[key];
    return { options, scroll: this.scroller.scrollTop };
  }
  dispose(): void {
    if (this.disposed) return;
    this.disposed = true; this.generation++;
    this.filtersBar?.dispose(); this.caret?.disclosure.dispose();
    this.root.remove();
  }

  // ---- actions (right of the filter bar) ----
  private buildControls(): void {
    const add = (key: string, text: string, iconName: Parameters<typeof icon>[0] | null, run: () => void): void => {
      const node = make("button", "erp-button report-button"); node.type = "button"; node.dataset["action"] = key;
      if (iconName) node.append(icon(iconName));
      node.append(text); node.addEventListener("click", run); this.buttons.set(key, node); this.actions.append(node);
    };
    add("refresh", "Refresh", "refresh-cw", () => { if (this.shown) this.reload(this.shown.options, true); else this.failure?.retry(); });
    this.exports = exportButtons({ env: this.env, report: this.report, options: () => this.shown ? this.requestOptions(this.shown.options) : undefined, rpcContext: this.rpcContext, changed: () => this.syncControls() });
    for (const [key, node] of this.exports.buttons) { this.buttons.set(key, node); this.actions.append(node); }
    this.syncControls();
  }
  private syncControls(): void {
    const idle = this.shown !== undefined && this.phase === "ready" && !this.exports?.busy();
    for (const [key, node] of this.buttons) node.disabled = key === "refresh" ? this.phase !== "ready" || this.shown === undefined && !this.failure : !idle;
  }
  // ---- rendering ----
  private render(): void {
    this.scope.replaceChildren();
    delete this.root.dataset["reportPeriod"];
    if (this.shown) {
      const selected = this.shown.options["companies"];
      const names = this.env.companies.filter(company => Array.isArray(selected) && selected.includes(company.id)).map(company => company.name);
      if (names.length) this.scope.append(make("span", "report-company", names.join(", ")));
      const periods = data.periods(this.shown.options);
      const period = periods[data.mainGroup(this.shown.options)];
      if (period) {
        if (Array.isArray(selected) && selected.length === 1 && selected[0] === this.env.activeCompanyIds?.[0]) {
          this.root.dataset["reportPeriod"] = [period.from, period.to].filter(Boolean).join("/");
        }
        const end = data.formatDate(period.to, this.lang);
        const range = period.from ? data.formatDate(period.from, this.lang) + " – " + end : end;
        this.scope.append(make("span", "report-scope-period", range));
      }
    }
    this.renderBar(); this.renderStatus(); this.renderTable(); this.syncControls();
    const shown = this.shown;
    const enabled = () => !this.disposed && this.phase === "ready" && !this.failure && !this.busy.size && !this.exports?.busy();
    const expanded = shown?.options["unfold_all"] === true;
    const hideZero = shown?.options["hide_zero"] === true;
    bindScreenActions(this.root, [
      ...(shown?.filters.unfoldAll ? [{
        id: expanded ? "report_fold" as const : "report_unfold" as const,
        label: expanded ? "Fold all lines" : "Unfold all lines", enabled,
        run: () => this.patch({ unfold_all: !expanded, unfolded: [] }),
      }] : []),
      ...(shown && shown.filters.hideZero !== "never" ? [{
        id: hideZero ? "report_show_zero" as const : "report_hide_zero" as const,
        label: hideZero ? "Show lines at zero" : "Hide lines at zero", enabled,
        run: () => this.patch({ hide_zero: !hideZero }),
      }] : []),
    ]);
    if (this.root.isConnected) document.dispatchEvent(new Event("erp:screen-changed"));
  }
  private renderBar(): void {
    this.filtersBar?.dispose(); this.filtersBar = undefined; this.bar.replaceChildren();
    const s = this.shown ?? this.initialOptions;
    if (!s) return;
    const built = buildFilters({ env: this.env, options: s.options, filters: s.filters, apply: patch => this.patch(patch) });
    this.filtersBar = built; this.bar.append(built.node);
  }
  private renderStatus(): void {
    this.status.replaceChildren(); this.root.dataset["phase"] = this.failure ? "error" : this.phase;
    if (this.failure) {
      if (!this.shown) return;
      const retry = make("button", "erp-button report-button", "Retry"); retry.type = "button"; retry.addEventListener("click", this.failure.retry);
      const text = make("span", "report-error", this.failure.message); text.setAttribute("role", "alert");
      this.status.append(text, retry); return;
    }
    const s = this.shown;
    if (!s) { this.status.append(make("span", "report-note", "Loading report")); return; }
    if (this.phase === "refreshing") this.status.append(make("span", "report-note", "Refreshing"));
    else {
      const note = make("span", "report-note", `Computed ${data.formatStamp(s.computedAt, this.lang, this.env.editorLocale.tz)}`);
      note.title = `${s.computedAt} UTC`; this.status.append(note);
    }
    if (s.hidden.length) this.status.append(make("span", "report-note", `Not shown, no access: ${s.hidden.join(", ")}`));
  }
  private renderTable(): void {
    this.closeCaret(false);
    const focused = this.scroller.contains(document.activeElement) ? (document.activeElement as HTMLElement).closest<HTMLElement>("[data-id]")?.dataset["id"] : undefined;
    this.scroller.replaceChildren();
    const s = this.shown;
    // Without a "Show more" row the plain export already holds every row.
    this.buttons.get("xlsx-all")!.hidden = !s?.lines.some(line => line.kind === "more");
    if (!s) {
      if (this.failure) {
        const card = make("div", "view-empty-card report-empty-card");
        card.dataset["state"] = "unavailable";
        const glyph = make("div", "view-empty-icon");
        glyph.setAttribute("aria-hidden", "true");
        glyph.append(icon("file-text"));
        const title = make("h2", "view-empty-title", "Report unavailable");
        const detail = make("p", "view-empty-body", this.failure.message);
        detail.setAttribute("role", "alert");
        const actions = make("div", "view-empty-actions");
        const retry = make("button", "erp-button erp-button-primary view-empty-cta", "Retry");
        retry.type = "button";
        retry.prepend(icon("refresh-cw"));
        retry.addEventListener("click", this.failure.retry);
        actions.append(retry);
        card.append(glyph, title, detail, actions);
        this.scroller.append(card);
        return;
      }
      const skeleton = make("div", "report-skeleton"); skeleton.setAttribute("aria-hidden", "true");
      for (let i = 0; i < 6; i++) skeleton.append(make("div", "report-skeleton-row"));
      this.scroller.append(skeleton); return;
    }
    this.scroller.dataset["dim"] = String(this.phase === "refreshing");
    const visible = data.visibleLines(s.lines, s.options, s.filters.serverSearch);
    if (!visible.length) {
      const card = make("div", "view-empty-card report-empty-card");
      const glyph = make("div", "view-empty-icon");
      glyph.setAttribute("aria-hidden", "true");
      glyph.append(icon("file-text"));
      card.append(
        glyph,
        make("h2", "view-empty-title", "No report data"),
        make("p", "report-empty view-empty-body", "No data for these filters"),
      );
      this.scroller.append(card);
      return;
    }
    this.syncCurrencies(s.lines);
    const cols = data.columns(s.options), groups = data.periods(s.options);
    this.root.dataset["singleColumn"] = String(cols.length === 1);
    const perGroup = groups.length ? cols.length / groups.length : cols.length;
    const table = make("table", "report-table"); table.setAttribute("role", "treegrid"); table.setAttribute("aria-label", s.name);
    const head = make("thead");
    if (groups.length > 1) {
      const row = make("tr"); row.append(make("th", "report-corner"));
      for (const group of groups) {
        const th = make("th", "report-period", group.from ? `${data.formatDate(group.from, this.lang)} – ${data.formatDate(group.to, this.lang)}` : data.formatDate(group.to, this.lang));
        th.colSpan = perGroup; th.scope = "colgroup"; row.append(th);
      }
      head.append(row);
    }
    const names = make("tr"); names.dataset["names"] = "true"; // The page title already names the report: the head of the name column carries it for assistive technology only.
    const corner = make("th", "report-name-head"); corner.scope = "col"; corner.append(make("span", "visually-hidden", s.name)); names.append(corner);
    const main = data.mainGroup(s.options), ordered = s.options["order"];
    const order = typeof ordered === "object" && ordered !== null ? ordered as { column?: unknown; direction?: unknown } : null;
    for (const col of cols) {
      const th = make("th", `report-col report-col-${col.kind}`); th.scope = "col";
      const sortable = col.sortable && col.group === main;
      const active = sortable && order?.column === col.label;
      if (sortable) {
        th.setAttribute("aria-sort", active ? (order?.direction === "desc" ? "descending" : "ascending") : "none");
        const sort = make("button", "report-sort", col.name); sort.type = "button"; sort.dataset["sort"] = col.label;
        if (active) sort.append(icon("chevron-down"));
        th.append(sort);
      } else th.textContent = col.name;
      names.append(th);
    }
    head.append(names); table.append(head);
    const active = visible.some(l => l.id === this.activeId) ? this.activeId : visible[0]?.id;
    this.activeId = active;
    // Keep every cell searchable, printable and keyboard reachable. On long
    // statements Chrome can skip layout of offscreen row groups as a unit.
    const banded = visible.length > 400 && cols.length === 1 && cols[0]?.kind === "monetary";
    const size = banded ? 80 : visible.length;
    table.classList.toggle("report-banded", banded);
    for (let at = 0; at < visible.length; at += size) {
      const body = make("tbody");
      const end = Math.min(at + size, visible.length);
      if (banded) body.style.setProperty("--report-band-height", (end - at) * 33 + "px");
      for (let i = at; i < end; i++) {
        const line = visible[i]!;
        body.append(this.row(line, cols, main, line.id === active));
      }
      table.append(body);
    }
    this.scroller.append(table);
    if (focused) [...this.scroller.querySelectorAll<HTMLElement>("tr[data-id]")].find(r => r.dataset["id"] === focused)?.focus();
  }
  private row(line: Line, columns: readonly data.Column[], mainGroup: number, tab: boolean): HTMLTableRowElement {
    const tr = make("tr", `report-line report-line-${line.kind}`);
    tr.dataset["id"] = line.id; tr.tabIndex = tab ? 0 : -1; tr.setAttribute("role", "row");
    tr.setAttribute("aria-level", String(line.level + 1)); tr.style.setProperty("--level", String(line.level));
    if (line.kind === "more") {
      const td = make("td"); td.colSpan = columns.length + 1;
      const more = make("button", "report-more", `Show more (${line.remaining ?? 0} remaining)`); more.type = "button"; more.dataset["action"] = "more";
      more.disabled = this.busy.has(line.id); td.append(more); tr.append(td); return tr;
    }
    if (line.unfoldable) tr.setAttribute("aria-expanded", String(line.unfolded));
    const name = make("th", "report-name"); name.scope = "row"; name.setAttribute("role", "rowheader");
    const inner = make("div", "report-name-inner");
    if (line.unfoldable) {
      const toggle = make("button", "report-toggle"); toggle.type = "button"; toggle.tabIndex = -1; toggle.dataset["action"] = "toggle";
      toggle.append(icon(line.unfolded ? "chevron-down" : "chevron-right"));
      toggle.setAttribute("aria-label", `${line.unfolded ? "Fold" : "Unfold"} ${line.name}`);
      if (this.busy.has(line.id)) { toggle.disabled = true; tr.setAttribute("aria-busy", "true"); }
      inner.append(toggle);
    }
    inner.append(make("span", "report-label", line.name));
    const hasCellAction = line.cells.some((cell, index) => columns[index]?.group === mainGroup && canDrill(cell));
    if (line.kind !== "total" && (line.caret.length > 0 || hasCellAction)) {
      const caret = make("button", "report-caret"); caret.type = "button"; caret.tabIndex = -1; caret.dataset["action"] = "caret";
      caret.setAttribute("aria-label", `Actions of ${line.name}`); inner.append(caret);
    }
    name.append(inner); tr.append(name);
    line.cells.forEach((cell, index) => {
      const negative = !cell.zero && cell.kind !== "text" && cell.kind !== "date" && cell.value?.startsWith("-") === true;
      const td = make("td", `report-cell report-cell-${cell.kind}${cell.zero ? " report-zero" : ""}${negative ? " report-negative" : ""}${cell.tone ? ` report-tone-${cell.tone}` : ""}`, data.formatCell(cell, this.lang, this.currencies));
      td.dataset["col"] = String(index); td.setAttribute("role", "gridcell");
      if (line.kind !== "total" && canDrill(cell)) td.dataset["drill"] = "true";
      tr.append(td);
    });
    return tr;
  }

  // ---- interaction ----
  private line(id: string): Line | undefined { return this.shown?.lines.find(l => l.id === id); }
  private onClick(event: MouseEvent): void {
    const target = event.target;
    if (!(target instanceof Element)) return;
    const tr = target.closest<HTMLElement>("tr[data-id]"), id = tr?.dataset["id"];
    const sort = target.closest<HTMLElement>("[data-sort]");
    if (sort) { this.sortBy(sort.dataset["sort"] ?? ""); return; }
    if (!id) return;
    this.activeId = id;
    const action = target.closest<HTMLElement>("[data-action]")?.dataset["action"];
    const cell = target.closest<HTMLElement>("td[data-drill]");
    if (action === "toggle") this.toggle(id);
    else if (action === "more") this.loadMore(id);
    else if (action === "caret") this.openCaret(id, target.closest("button") as HTMLElement);
    else if (cell) this.drill(id, { cell: Number(cell.dataset["col"]) });
    // The whole name cell folds and unfolds, not only its chevron.
    else if (target.closest(".report-name") && this.line(id)?.unfoldable) this.toggle(id);
  }
  private onKey(event: KeyboardEvent): void {
    const tr = (event.target as Element).closest<HTMLElement>("tr[data-id]");
    if (!tr || event.target !== tr || event.altKey && event.key !== "ArrowDown" || event.ctrlKey || event.metaKey) return;
    const id = tr.dataset["id"] ?? "";
    // Cross row-group boundaries without entering the header or menu.
    const table = tr.closest("table");
    if (!table) return;
    const adjacent = (row: Element, forward: boolean) => forward
      ? row.nextElementSibling ?? row.parentElement?.nextElementSibling?.firstElementChild
      : row.previousElementSibling ?? row.parentElement?.previousElementSibling?.lastElementChild;
    const go = (row: Element | null | undefined): void => {
      if (!(row instanceof HTMLElement) || row === tr || !row.hasAttribute("data-id")) return;
      const previous = tr.tabIndex === 0 ? tr : table.querySelector<HTMLElement>('tr[tabindex="0"]');
      if (previous) previous.tabIndex = -1;
      this.activeId = row.dataset["id"];
      row.tabIndex = 0;
      row.focus();
    };
    const handled = ((): boolean => {
      switch (event.key) {
        case "ArrowDown": if (event.altKey) { this.openCaret(id, tr.querySelector<HTMLElement>(".report-caret")); return true; } go(adjacent(tr, true)); return true;
        case "ArrowUp": go(adjacent(tr, false)); return true;
        case "Home": go(table.tBodies[0]?.firstElementChild); return true;
        case "End": go(table.tBodies[table.tBodies.length - 1]?.lastElementChild); return true;
        case "ArrowRight":
          if (tr.getAttribute("aria-expanded") === "false") this.toggle(id);
          else if (tr.hasAttribute("aria-expanded")) go(adjacent(tr, true));
          return true;
        case "ArrowLeft": {
          if (tr.getAttribute("aria-expanded") === "true") { this.toggle(id); return true; }
          const parent = this.line(id)?.parent;
          if (parent) {
            let row = adjacent(tr, false);
            while (row && row.getAttribute("data-id") !== parent) row = adjacent(row, false);
            go(row);
          }
          return true;
        }
        case "Enter": {
          const line = this.line(id);
          if (!line) return false;
          if (line.kind === "more") this.loadMore(id);
          else if (line.caret[0]) this.drill(id, { item: line.caret[0] });
          else if (line.unfoldable) this.toggle(id);
          return true;
        }
        case "ContextMenu": this.openCaret(id, tr.querySelector<HTMLElement>(".report-caret")); return true;
        case "F10": if (!event.shiftKey) return false; this.openCaret(id, tr.querySelector<HTMLElement>(".report-caret")); return true;
        default: return false;
      }
    })();
    if (handled) event.preventDefault();
  }
  private sortBy(label: string): void {
    if (this.shown) this.patch({ order: data.nextOrder(this.shown.options, label) });
  }
  private toggle(id: string): void {
    const s = this.shown, line = this.line(id);
    if (!s || this.phase !== "ready" || !line || !line.unfoldable || this.busy.has(id)) return;
    if (line.unfolded) {
      // Folding while "unfold all" is on keeps what else is open as an explicit list, so a refresh does not reopen everything.
      const open = s.options["unfold_all"] === true ? s.lines.filter(l => l.unfolded).map(l => l.id) : data.unfolded(s.options);
      const folded = data.fold(s.lines, open, id);
      const options: Options = { ...s.options, unfold_all: false, unfolded: folded.unfolded };
      const pages = data.loadedPages(options);
      if (pages) {
        const retained = new Set(folded.unfolded);
        options["loaded_pages"] = Object.fromEntries(Object.entries(pages).filter(([parent]) => retained.has(parent)));
      }
      this.shown = { ...s, lines: folded.lines, options }; this.renderTable(); return;
    }
    // A subtotal needs the whole tree. Fetch it directly instead of reading the children twice.
    if (s.filters.totalsBelow || data.loadedPages(s.options)) {
      this.reload({ ...s.options, unfolded: [...new Set([...data.unfolded(s.options), id])] });
      return;
    }
    const gen = this.generation;
    this.env.run(async () => {
      this.busy.add(id); this.renderTable();
      try {
        const children = data.decodeExpand(await this.readLines(this.requestOptions(s.options), s.filters, { line_id: id, offset: 0 }));
        if (gen !== this.generation || this.disposed || !this.shown) return;
        this.busy.delete(id);
        const next = data.unfold(this.shown.lines, data.unfolded(this.shown.options), id, children);
        this.shown = { ...this.shown, lines: next.lines, options: { ...this.shown.options, unfolded: next.unfolded } };
        this.renderTable();
      } catch (error) {
        if (gen === this.generation && !this.disposed) { this.busy.delete(id); this.renderTable(); }
        throw error;
      }
    });
  }
  private loadMore(id: string): void {
    const s = this.shown, line = this.line(id);
    if (!s || this.phase !== "ready" || !line || line.kind !== "more" || line.parent === null || line.nextOffset === null || this.busy.has(id)) return;
    const parent = line.parent, offset = line.nextOffset;
    const pages = data.loadedPages(s.options);
    if (pages) {
      // The server admits the whole visible tree, including pages open under other parents.
      this.reload({ ...s.options, loaded_pages: { ...pages, [parent]: (pages[parent] ?? 0) + 1 } });
      return;
    }
    const gen = this.generation;
    this.env.run(async () => {
      this.busy.add(id); this.renderTable();
      try {
        const page = data.decodeExpand(await this.readLines(this.requestOptions(s.options), s.filters, { line_id: parent, offset }));
        if (gen !== this.generation || this.disposed || !this.shown) return;
        this.busy.delete(id);
        if (this.line(id) !== line) return; // folded or replaced while the page was in flight
        this.shown = { ...this.shown, lines: data.loadMore(this.shown.lines, id, page) }; this.renderTable();
      } catch (error) {
        if (gen === this.generation && !this.disposed) { this.busy.delete(id); this.renderTable(); }
        throw error;
      }
    });
  }
  private drill(id: string, target: { item: string } | { cell: number }): void {
    const s = this.shown;
    if (!s) return;
    this.closeCaret(false);
    this.env.run(async () => { await this.env.open(await this.call("erp_report_drill", { options: this.requestOptions(s.options), line_id: id, target })); });
  }

  // ---- caret menu ----
  private closeCaret(restore: boolean): void { this.caret?.disclosure.close(restore); }
  private openCaret(id: string, trigger: HTMLElement | null): void {
    const s = this.shown, line = this.line(id);
    if (!s || !line || !trigger) return;
    if (this.caret?.disclosure.isOpen() && this.caret.trigger === trigger) { this.closeCaret(true); return; }
    this.caret?.disclosure.dispose(); this.menu.replaceChildren();
    const items: { text: string; target: { item: string } | { cell: number } }[] = line.caret.map(item => ({ text: CARET_LABELS[item] ?? item, target: { item } }));
    const main = data.mainGroup(s.options);
    if (line.kind !== "total") data.columns(s.options).forEach((col, index) => {
      const cell = line.cells[index];
      if (col.group === main && cell && canDrill(cell)) {
        items.push({ text: `Records behind ${col.name}`, target: { cell: index } });
      }
    });
    if (!items.length) return;
    for (const item of items) {
      const node = make("button", "report-menu-item"); node.append(icon("item" in item.target ? "folder-open" : "list"), item.text); node.type = "button"; node.setAttribute("role", "menuitem"); node.tabIndex = -1;
      node.addEventListener("click", () => this.drill(id, item.target)); this.menu.append(node);
    }
    this.menu.setAttribute("aria-label", `Actions of ${line.name}`);
    const rect = trigger.getBoundingClientRect(), base = this.root.getBoundingClientRect();
    this.menu.style.top = `${rect.bottom - base.top}px`; this.menu.style.left = `${Math.max(0, rect.left - base.left)}px`;
    const owner = disclosure(trigger, this.menu, "menu", false);
    this.menu.addEventListener("keydown", this.menuKey);
    this.caret = { disclosure: owner, trigger }; owner.open();
    (this.menu.querySelector<HTMLElement>("[role=menuitem]"))?.focus();
  }
  private readonly menuKey = (event: KeyboardEvent): void => {
    const items = [...this.menu.querySelectorAll<HTMLElement>("[role=menuitem]")], at = items.indexOf(document.activeElement as HTMLElement);
    const move = (to: number): void => { event.preventDefault(); items[(to + items.length) % items.length]?.focus(); };
    if (event.key === "ArrowDown") move(at + 1); else if (event.key === "ArrowUp") move(at - 1);
    else if (event.key === "Home") move(0); else if (event.key === "End") move(items.length - 1);
  };
}
