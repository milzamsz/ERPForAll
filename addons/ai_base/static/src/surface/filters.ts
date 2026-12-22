/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
import { fieldLabel, readable } from "../surface-i18n.js";
import { icon } from "@erpforall/client";
import { display, object } from "../surface-data.js";
import type { Layout, SurfaceNode } from "./catalog.js";
import { button, element } from "./panels.js";

type Selection = {choices?: string[]; from?: string; through?: string};
let nextFilter = 0;

// Display only unambiguous whole days. The report's original domain stays authoritative.
function reportPeriod(domain: unknown[], field: string) {
  if (domain.some(term => term !== "&" && (!Array.isArray(term) || term.length !== 3))) return;
  const bounds = domain.filter(term => Array.isArray(term) && term[0] === field);
  if (bounds.length !== 2) return;
  const day = (operator: string) => {
    const bound = bounds.find(term => Array.isArray(term) && term[1] === operator);
    const value: unknown = Array.isArray(bound) ? bound[2] : null;
    if (typeof value !== "string" || !/^\d{4}-\d{2}-\d{2}( 00:00:00)?$/.test(value)) return;
    const date = new Date(value.slice(0, 10) + "T00:00:00Z");
    return Number.isFinite(date.getTime()) && date.toISOString().startsWith(value.slice(0, 10)) ? date : undefined;
  };
  const start = day(">="), end = day("<");
  if (!start || !end || end <= start) return;
  end.setUTCDate(end.getUTCDate() - 1);
  return {from:start.toISOString().slice(0, 10), through:end.toISOString().slice(0, 10)};
}

/** A single report period above a total and its breakdown must narrow both.
 * Keep local controls, separate comparisons and explicitly named scopes intact. */
export function bindReportPeriod(layout: Layout, pairId: string) {
  const {nodes, surface} = layout;
  const root = nodes.get("root");
  if (surface.panels.length !== 2 || root?.component !== "Column" ||
      root.children.length !== 3 || root.children[2] !== pairId) return;
  const filter = nodes.get(root.children[0]!);
  if (filter?.component !== "Filter" || filter.kind !== "date" || filter.panels.length !== 1) return;
  const field = filter.field;
  const common = [field, field.replaceAll("_", " "), "date", "period", "tanggal", "periode"];
  if (field === "date_order") common.push("order date", "tanggal pesanan", "periode tanggal pesanan");
  if (!common.includes(filter.label.trim().toLowerCase())) return;

  let metric = nodes.get(root.children[1]!);
  if (metric?.component === "Card" && metric.children.length === 1) metric = nodes.get(metric.children[0]!);
  if (metric?.component !== "Metric") return;
  // The validated chart/table pair must reference the only other panel.
  const total = surface.panels[metric.panel]!, series = surface.panels[1 - metric.panel]!;
  if (total.model !== series.model || total.aggregates.length !== 1 || series.aggregates.length !== 1 ||
      total.aggregates[0] !== series.aggregates[0] || series.groupby.length !== 1 ||
      !["day", "week", "month", "quarter", "year"].some(unit => series.groupby[0] === field + ":" + unit) ||
      !reportPeriod(total.domain, field) || JSON.stringify(total.domain) !== JSON.stringify(series.domain)) return;

  // Only update this private layout. Refresh and Save insight use the same targets.
  const shared = {...filter, panels:[0, 1]};
  nodes.set(filter.id, shared);
  surface.components = surface.components.map(node => node.id === filter.id ? shared : node);
}

/** Keep the original options when a narrowed result comes back, including relation IDs. */
export class SurfaceFilter {
  value: Selection = {};
  private readonly period?: {from: string; through: string};
  private readonly translate: Layout["t"];
  private readonly label: string;
  private readonly choices = new Map<string, {value: unknown; label: string}>();

  constructor(readonly node: SurfaceNode<"Filter">, layout: Layout) {
    const {t} = layout;
    this.translate = t;
    this.label = fieldLabel(node.label, t);
    if (node.kind === "date") {
      // Saved dashboards can reuse "Document date" for independent order and invoice ranges.
      for (const other of layout.nodes.values()) {
        if (other.component === "Filter" && other.kind === "date" && other.field !== node.field &&
            fieldLabel(other.label, t) === this.label) {
          this.label = fieldLabel(readable(node.field), t);
          break;
        }
      }
      const ranges = node.panels.map(i => reportPeriod(layout.surface.panels[i]!.domain, node.field));
      const first = ranges[0];
      if (first && ranges.every(r => r?.from === first.from && r.through === first.through)) this.period = first;
      return;
    }
    const data = layout.data();
    for (const index of node.panels) {
      const records = data[index]!["records"] as unknown[];
      for (const row of records) {
        const cell = object(row)[node.field];
        const value = Array.isArray(cell) ? cell[0] : cell;
        if (value !== null && !["string", "boolean", "number"].includes(typeof value)) {
          throw new Error(t("Invalid filter value."));
        }
        this.choices.set(JSON.stringify(value), {value: value ?? false, label: display(cell, layout.lang) || "—"});
      }
    }
  }

  /** A revised report can keep a selection only if it still addresses the same field and models. */
  restore(old: SurfaceFilter, prior: Layout, current: Layout) {
    const {field, kind, panels} = this.node;
    if (old.node.field !== field || old.node.kind !== kind) return false;
    const models = new Set(old.node.panels.map(i => prior.surface.panels[i]!.model));
    if (!panels.every(i => models.has(current.surface.panels[i]!.model))) return false;
    const {choices, from, through} = old.value;
    this.value = {...old.value, choices: choices?.filter(key => this.choices.has(key))};
    return !!(this.value.choices?.length || from || through);
  }

  constraints(): unknown[] {
    const t = this.translate;
    const {choices, from, through} = this.value;
    const {field} = this.node;
    if (choices?.length) {
      const values = choices.map(key => {
        const option = this.choices.get(key);
        if (!option) throw new Error(t("Invalid filter value."));
        return option.value;
      });
      return [values.length === 1 ? [field, "=", values[0]] : [field, "in", values]];
    }
    if (from && through && through < from) throw new Error(t("The end date is before the start date."));
    const range: unknown[] = [];
    if (from) range.push([field, ">=", from]);
    if (through) {
      const next = new Date(through + "T00:00:00Z");
      next.setUTCDate(next.getUTCDate() + 1);
      if (next.getUTCFullYear() > 9999) throw new Error(t("Choose an earlier end date."));
      range.push([field, "<", next.toISOString().slice(0, 10)]);
    }
    return range;
  }

  control(onChange: () => void, sync: Set<() => void>, enabled: boolean) {
    const t = this.translate;
    const field = element("fieldset"); field.className = "ai-surface-filter";
    field.disabled = !enabled;
    const label = this.label;
    const legend = element("legend", label);
    legend.prepend(icon(this.node.kind === "choice" ? "sliders-horizontal" : "calendar-days"));
    field.append(legend);
    if (this.node.kind === "choice") {
      this.choiceControl(field, label, onChange, sync);
      return field;
    }
    const bind = (input: HTMLInputElement, key: "from" | "through", name: string) => {
      input.setAttribute("aria-label", name);
      if (this.period) {
        input.min = this.period.from;
        input.max = this.period.through;
      }
      input.onchange = () => {
        if (!input.reportValidity()) {
          input.value = this.value[key] ?? this.period?.[key] ?? "";
          return;
        }
        if (input.value && input.value !== this.period?.[key]) this.value[key] = input.value;
        else delete this.value[key];
        onChange();
      };
      sync.add(() => { input.value = this.value[key] ?? this.period?.[key] ?? ""; });
      field.append(input);
    };
    const from = element("input"), through = element("input");
    from.type = through.type = "date";
    bind(from, "from", t("{label} from", {label}));
    field.append(element("span", t("to")));
    bind(through, "through", t("{label} through", {label}));
    return field;
  }

  /** Keep a local draft until Apply. Only the committed values travel between chat and Canvas. */
  private choiceControl(field: HTMLFieldSetElement, label: string, onChange: () => void, sync: Set<() => void>) {
    const t = this.translate;
    const panel = element("div"), list = element("div"), actions = element("div");
    panel.id = "ai-filter-options-" + ++nextFilter;
    panel.className = "ai-filter-options";
    const caption = element("span"), extra = element("span");
    const toggle = button("", () => expand(!!panel.hidden));
    toggle.classList.add("ai-filter-toggle");
    toggle.disabled = !this.choices.size;
    toggle.setAttribute("aria-controls", panel.id);
    toggle.append(caption, extra, icon("chevron-down"));
    const boxes = [...this.choices].map(([key, choice]) => {
      const item = element("label", choice.label), box = element("input");
      box.type = "checkbox";
      item.prepend(box);
      list.append(item);
      return {key, box, item};
    });
    const search = element("input"), empty = element("span", t("No matching options."));
    search.type = "search";
    search.placeholder = t("Search options…");
    search.setAttribute("aria-label", search.placeholder);
    search.hidden = boxes.length <= 8;
    const find = () => {
      const term = search.value.trim().toLocaleLowerCase();
      for (const {item} of boxes) item.hidden = !item.textContent!.toLocaleLowerCase().includes(term);
      empty.hidden = boxes.some(({item}) => !item.hidden);
    };
    search.oninput = find;
    const expand = (open: boolean) => {
      panel.hidden = !open;
      toggle.setAttribute("aria-expanded", String(open));
      if (open) {
        search.value = ""; find();
        for (const {key, box} of boxes) box.checked = this.value.choices?.includes(key) ?? false;
      }
    };
    const clear = button(t("Clear selection"), () => {
      for (const {box} of boxes) box.checked = false;
      search.value = ""; find();
    });
    clear.classList.add("ai-filter-clear");
    const apply = button(t("Apply"), () => {
      const choices = boxes.filter(({box}) => box.checked).map(({key}) => key);
      expand(false); toggle.focus();
      const old = this.value.choices ?? [];
      if (old.length === choices.length && choices.every(key => old.includes(key))) return;
      this.value = {choices};
      onChange();
    });
    apply.classList.add("ai-filter-apply", "erp-button-primary");
    field.onkeydown = event => {
      if (event.key !== "Escape" || panel.hidden) return;
      event.preventDefault(); event.stopPropagation();
      expand(false); toggle.focus();
    };
    actions.append(clear, apply);
    panel.append(search, list, empty, actions);
    field.append(toggle, panel);
    let shown: Selection | undefined;
    sync.add(() => {
      if (shown === this.value) return;
      shown = this.value;
      expand(false);
      const labels = (shown.choices ?? []).map(key => this.choices.get(key)!.label);
      toggle.title = labels.join(", ") || t("All");
      toggle.setAttribute("aria-label", label + " · " + toggle.title);
      caption.textContent = labels.slice(0, 2).join(", ") || t("All");
      extra.textContent = labels.length > 2 ? "+" + (labels.length - 2) : "";
    });
  }
}

/** Always rebuild from the initial query, preserving its domain when filters change or reset. */
export function filteredDefinition(layout: Layout, filters: Map<string, SurfaceFilter>): string {
  const panels = layout.surface.panels.map(spec => ({...spec, domain: [...spec.domain]}));
  for (const filter of filters.values()) {
    const extra = filter.constraints();
    for (const index of filter.node.panels) panels[index]!.domain.push(...extra);
  }
  return JSON.stringify({surface: {...layout.surface, panels}});
}
