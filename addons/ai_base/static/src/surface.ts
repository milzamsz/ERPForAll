/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
import "./surface-i18n.js";
import { icon, languageTag, t, type ClientActionEnvironment, type RpcClient } from "@erpforall/client";
import type { AssistantSession } from "./assistant-session.js";
import { renderActionForm } from "./surface-actions.js";
import { loadSurfacePanels } from "./surface-data.js";
import { addonRenderer, createLayout, type SurfaceNode } from "./surface/catalog.js";
import { bindReportPeriod, filteredDefinition, SurfaceFilter } from "./surface/filters.js";
import { pages } from "./surface/pages.js";
import { button, chartModes, element, renderPanel, type ChartMode } from "./surface/panels.js";

export { registerSurfaceComponent, surfaceComponentKeys } from "./surface/catalog.js";

export interface SurfaceArtifact {
  title: string;
  lang?: string;
  definition: string;
  data: Record<string, unknown>[];
  artifacts?: readonly unknown[];
  prefill?: Record<string, Record<string, unknown>>;
  surfaceId?: string;
  revision?: number;
  view?: {together?:boolean; selected:[string,string][]; charts:[string,ChartMode][]};
}
export interface SurfaceHost {
  company: number;
  rpc?: Pick<RpcClient, "call">;
  token?: string;
  sessionId?: number;
  requestId?: string;
  chat?: AssistantSession;
  run?: ClientActionEnvironment["run"];
  open?: ClientActionEnvironment["open"];
  close?: HTMLButtonElement;
  openSource?: (title: string, model: string, domain: unknown[]) => void;
  save?: (name: string, definition: string) => void;
  startWorkflow?: (name: string) => void;
  renderArtifact?: (artifact: unknown) => HTMLElement;
}
type SurfaceRoot = HTMLElement & {dispose(): void};
type Update = "layout" | "controls" | "data";

function prepare(artifact: SurfaceArtifact) {
  const layout = createLayout(artifact);
  const filters = new Map<string, SurfaceFilter>();
  const forms = new Map<string, object>();
  try {
    // Only offer a layout switch when it unambiguously controls two views of the same report.
    const pairs = [...layout.nodes.values()].filter((node): node is SurfaceNode<"Tabs" | "Row" | "Grid" | "Column"> => {
      if (node.component !== "Tabs" && node.component !== "Row" && node.component !== "Grid" && node.component !== "Column") return false;
      if (node.children.length !== 2) return false;
      const views = node.children.map(id => layout.nodes.get(id)!);
      const chart = views.find(v => v.component === "Chart");
      return !!chart && views.some(v => v.component === "Table" && v.panel === chart.panel);
    });
    const pair = pairs.length === 1 ? pairs[0] : undefined;
    if (pair) bindReportPeriod(layout, pair.id);
    for (const node of layout.nodes.values()) {
      if (node.component === "Filter") filters.set(node.id, new SurfaceFilter(node, layout));
      if (node.component === "ActionForm") forms.set(node.id, {});
    }
    return {layout, filters, forms, charts:new Map(artifact.view?.charts), chartMeasures:new Map<string,string>(), pair,
      together:artifact.view?.together ?? pair?.component !== "Tabs"};
  } catch (error) {
    layout.dispose();
    throw error;
  }
}

export function validateSurface(artifact: SurfaceArtifact): void {
  prepare(artifact).layout.dispose();
}

/** Only the mounts of the same authenticated answer share control state and a single refresh. */
const live = new WeakMap<SurfaceArtifact, SurfaceState>();
class SurfaceState {
  readonly mounts = new Map<(update: Update) => void, SurfaceHost>();
  readonly selected = new Map<string, string>();
  current: ReturnType<typeof prepare>;
  pending?: AbortController;
  error?: string;
  viewError?: string;
  private writes = Promise.resolve();

  constructor(readonly artifact: SurfaceArtifact, readonly company: number) {
    this.current = prepare(artifact);
    for (const [id, child] of artifact.view?.selected ?? []) this.selected.set(id, child);
  }

  notify(update: Update) { for (const mount of this.mounts.keys()) mount(update); }

  choose(host: SurfaceHost) {
    this.notify("controls");
    const {rpc} = host, {surfaceId: request, view} = this.artifact;
    if (!view || !request || !rpc || !host.sessionId) return;
    const {pair, together, charts, layout} = this.current;
    // Only presentation choices belong in history. Never send filters or ERP values.
    const next = {together:pair ? together : undefined, selected:[...this.selected], charts:[...charts]};
    this.artifact.view = next;
    this.writes = this.writes.then(async () => {
      if (this.artifact.view !== next) return;
      try {
        const saved = await rpc.call("ai.session", "set_dashboard_view", {
          request, view:JSON.stringify(next), context:{allowed_company_ids:[this.company]},
        });
        if (saved !== true) throw new Error("Unconfirmed dashboard preference.");
        if (this.artifact.view === next) this.viewError = undefined;
      } catch {
        if (this.artifact.view === next) this.viewError = layout.t("This view could not be saved to history.");
      }
      this.notify("controls");
    });
  }

  async refresh(host: SurfaceHost, update: Update = "data") {
    if (!host.rpc || !this.mounts.size) return;
    this.pending?.abort();
    const controller = new AbortController();
    this.pending = controller;
    this.error = undefined;
    this.notify(update);
    try {
      const {layout, filters} = this.current;
      const definition = filteredDefinition(layout, filters);
      const data = await loadSurfacePanels(host.rpc, this.company, definition, controller.signal);
      if (!controller.signal.aborted) layout.refresh(data);
    } catch (error) {
      if (!controller.signal.aborted) this.error = error instanceof Error ? error.message : t("Could not refresh this report.");
    } finally {
      if (!controller.signal.aborted) { this.pending = undefined; this.notify("data"); }
    }
  }

  replace(next: SurfaceArtifact) {
    const updated = prepare(next);
    if (this.current.forms.size || updated.forms.size) {
      updated.layout.dispose();
      throw new Error(t("A revision cannot replace an action form."));
    }
    let refresh = false;
    for (const [id, filter] of updated.filters) {
      const old = this.current.filters.get(id);
      if (old && filter.restore(old, this.current.layout, updated.layout)) refresh = true;
    }
    for (const [id, selected] of this.selected) {
      const page = updated.layout.nodes.get(id);
      if (!page || !("labels" in page) || !page.children.includes(selected)) this.selected.delete(id);
    }
    this.pending?.abort(); this.pending = undefined; this.error = undefined;
    this.viewError = undefined;
    this.current.layout.dispose();
    this.current = updated;
    Object.assign(this.artifact, next, {artifacts: next.artifacts, prefill: undefined});
    const host = [...this.mounts.values()].find(item => item.rpc);
    if (refresh && host) void this.refresh(host, "layout");
    else {
      if (refresh) this.error = t("Reopen this report to reload its filters.");
      this.notify("layout");
    }
  }
}

/** Keep the answer object stable for chat, Canvas and the artifact index. */
export function updateSurface(artifact: SurfaceArtifact, next: SurfaceArtifact): void {
  if (next.revision !== undefined && artifact.revision !== undefined && next.revision <= artifact.revision) {
    throw new Error(t("This assistant revision is out of date."));
  }
  const mounted = live.get(artifact);
  if (mounted) { mounted.replace(next); return; }
  const state = new SurfaceState(artifact, 0);
  try { state.replace(next); } finally { state.current.layout.dispose(); }
}

function mountContents(root: HTMLElement, state: SurfaceState, host: SurfaceHost) {
  const {layout, filters, forms, charts} = state.current;
  const sync = new Set<() => void>(), reports = new Set<() => void>();
  const cleanup = new Set<() => void>();
  const {artifact} = state;
  const {t} = layout;
  if (artifact.lang) root.lang = languageTag(artifact.lang);
  else root.removeAttribute("lang");
  const toolbar = element("div"), status = element("p");
  toolbar.className = "ai-surface-toolbar"; status.className = "ai-surface-status";
  root.setAttribute("aria-label", artifact.title);
  if (artifact.surfaceId) toolbar.append(element("h3", artifact.title));
  const {pair} = state.current;
  function asTabs(node: SurfaceNode<"Tabs" | "Row" | "Grid" | "Column">): SurfaceNode<"Tabs"> {
    if (node.component === "Tabs") return node;
    const labels = node.children.map(id => layout.nodes.get(id)?.component === "Chart" ? t("Chart") : t("Table"));
    return {component:"Tabs", id:node.id, children:node.children, labels};
  }
  if (pair) {
    const toggle = button("", () => {
      state.current.together = !state.current.together;
      state.choose(host);
    });
    toggle.classList.add("ai-layout-switch");
    sync.add(() => {
      const {together} = state.current;
      const label = together ? t("Show as tabs") : t("Show chart and table together");
      toggle.title = label;
      toggle.setAttribute("aria-label", label);
      toggle.replaceChildren(icon(together ? "panels-top-left" : "layout-grid"));
    });
    toolbar.append(toggle);
  }
  if (filters.size && host.rpc) {
    const label = t("Reset filters");
    const reset = button(label, () => {
      for (const filter of filters.values()) filter.value = {};
      void state.refresh(host);
    });
    reset.setAttribute("aria-label", label);
    reset.title = label;
    reset.replaceChildren(icon("rotate-ccw"));
    toolbar.append(reset);
  }
  if (host.save && (layout.surface.panels.length || forms.size) && !layout.surface.components.some(node => node.component === "Artifact")) {
    const label = t("Save insight");
    const save = button(label, () => {
      // Save only the reusable definition. Leave live answers, form inputs and filter values in memory.
      const components = [...layout.nodes.values()].map(node => {
        if (node === pair) return state.current.together
          ? {component:"Row", id:pair.id, children:pair.children} : asTabs(pair);
        if ("text" in node) return {...node, text: t("Report note")};
        return node.component === "Chart" ? presentation(node) : node;
      });
      host.save!(artifact.title, JSON.stringify({surface: {...layout.surface, components}}));
    });
    save.classList.add("erp-button-primary");
    save.setAttribute("aria-label", label);
    save.title = label;
    save.replaceChildren(icon("save"), element("span", label));
    toolbar.append(save);
  }
  if (host.close) {
    host.close.setAttribute("aria-label", t("Close artifact"));
    toolbar.append(host.close);
  }
  function presentation(node: SurfaceNode<"Chart">) {
    const variant = charts.get(node.id);
    if (!variant) return node;
    if (variant !== "table") return {...node, variant};
    const {id, panel, title} = node;
    return {id, panel, title, component: "Table" as const};
  }
  function child(id: string): HTMLElement {
    const node = layout.nodes.get(id)!;
    const result = render(node);
    if (node !== pair) result.classList.add("ai-surface-" + node.component.toLowerCase());
    const disposable = result as HTMLElement & {dispose?: () => void};
    if (disposable.dispose) cleanup.add(() => disposable.dispose!());
    return result;
  }
  function render(node: SurfaceNode): HTMLElement {
    if (node === pair) {
      return pages(asTabs(pair), pair.children.map(child), state.selected, sync,
        () => state.choose(host), t, () => state.current.together);
    }
    switch (node.component) {
      case "Column": case "Row": case "Card": case "Grid": {
        const group = element("div");
        group.append(...node.children.map(child));
        return group;
      }
      case "Stepper": case "Tabs":
        return pages(node, node.children.map(child), state.selected, sync, () => state.choose(host), t);
      case "Text": return element("p", node.text);
      case "Badge": return element("span", node.text);
      case "Alert": {
        const note = element("aside", node.text); note.setAttribute("role", "note"); return note;
      }
      case "Divider": return element("hr");
      case "Filter": return filters.get(node.id)!.control(() => void state.refresh(host), sync, !!host.rpc);
      case "ActionForm": return renderActionForm(node.name, host, forms.get(node.id)!, artifact.prefill?.[node.id], forms.size === 1);
      case "Artifact": {
        if (!host.renderArtifact) throw new Error(t("Open this answer in Canvas to view the attachment."));
        return host.renderArtifact(artifact.artifacts![node.index]);
      }
      case "Addon": case "Metric": case "Chart": case "Table": {
        const body = element("div");
        const mode = () => node.component === "Chart" &&
          (charts.get(node.id) ?? node.variant ?? (layout.surface.panels[node.panel]!.visualization === "line" ? "line" : "bar"));
        let shown = mode();
        const measures = state.current.chartMeasures;
        let measure = measures.get(node.id);
        const clear = () => {
          const old = body.firstElementChild as (HTMLElement & {dispose?: () => void}) | null;
          old?.dispose?.();
          body.replaceChildren();
        };
        cleanup.add(clear);
        const draw = () => {
          clear();
          if (state.pending || state.error) return;
          try {
            const view = node.component === "Chart" ? presentation(node) : node;
            const panel = view.component === "Addon"
              ? addonRenderer(view.key)(view.panel === undefined ? undefined : structuredClone(layout.data()[view.panel]))
              : renderPanel(view, layout, host, measure, key => {
                measures.set(node.id, key);
                state.notify("controls");
                body.querySelector<HTMLSelectElement>("header select")?.focus({preventScroll:true});
              });
            if (node.component === "Chart" && shown && panel.querySelector(".canvas-chart, .canvas-table-container")) {
              const hasTable = layout.surface.components.some(c => c.component === "Table" && c["panel"] === node.panel);
              chartModes(panel, shown, hasTable, variant => {
                charts.set(node.id, variant);
                state.choose(host);
                body.querySelector<HTMLButtonElement>('.ai-chart-modes [aria-pressed="true"]')?.focus({preventScroll:true});
              }, t);
            }
            body.append(panel);
          } catch (error) {
            const failure = element("p", error instanceof Error ? error.message : t("Unable to display this component."));
            failure.setAttribute("role", "alert"); body.append(failure);
          }
        };
        reports.add(draw);
        if (node.component === "Chart") sync.add(() => {
          if (shown !== mode() || measure !== measures.get(node.id)) {
            shown = mode(); measure = measures.get(node.id); draw();
          }
        });
        return body;
      }
    }
  }
  const dispose = () => { for (const release of cleanup) release(); };
  try {
    root.replaceChildren(toolbar, status, child("root"));
  } catch (error) {
    dispose(); throw error;
  }
  function update(data: boolean) {
    for (const apply of sync) apply();
    status.setAttribute("role", state.error || state.viewError ? "alert" : "status");
    status.textContent = state.error ?? (state.pending ? t("Updating report…") : state.viewError ?? "");
    if (!data) return;
    root.setAttribute("aria-busy", String(!!state.pending));
    for (const draw of reports) draw();
  }
  update(true);
  return {dispose, update};
}

export function renderSurface(artifact: SurfaceArtifact, host: SurfaceHost): SurfaceRoot {
  const state = live.get(artifact) ?? new SurfaceState(artifact, host.company);
  if (state.company !== host.company) throw new Error(t("Reopen this answer in its original company."));
  const root = element("section");
  root.className = "ai-surface";
  let contents: ReturnType<typeof mountContents>;
  try { contents = mountContents(root, state, host); }
  catch (error) {
    if (!state.mounts.size) state.current.layout.dispose();
    throw error;
  }
  const listen = (update: Update) => {
    if (update === "layout") {
      contents.dispose();
      contents = mountContents(root, state, host);
      root.dispatchEvent(new Event("erp:surface-revised", {bubbles:true}));
    } else contents.update(update === "data");
  };
  state.mounts.set(listen, host); live.set(artifact, state);
  const dispose = () => {
    if (!state.mounts.delete(listen)) return;
    contents.dispose();
    root.replaceChildren();
    if (!state.mounts.size) {
      state.pending?.abort();
      state.current.layout.dispose();
      live.delete(artifact);
    }
  };
  return Object.assign(root, {dispose});
}

export function disposeSurfaceTree(root: ParentNode): void {
  if (root instanceof HTMLElement && root.classList.contains("ai-surface")) (root as SurfaceRoot).dispose();
  for (const surface of root.querySelectorAll<SurfaceRoot>(".ai-surface")) surface.dispose();
}
