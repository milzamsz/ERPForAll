/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
import { modelLabel } from "../surface-i18n.js";
import { icon, clientLanguage, languageTag } from "@erpforall/client";
import { renderBarChart, renderLineChart } from "../canvas/canvas-chart.js";
import { renderRichTable } from "../canvas/canvas-table.js";
import { chartDetails, dashboardLabel, dashboardMetrics } from "../canvas/dashboard-metrics.js";
import { chartSeries, display, object } from "../surface-data.js";
import type { SurfaceHost } from "../surface.js";
import type { Layout, SurfaceNode } from "./catalog.js";

export function element<K extends keyof HTMLElementTagNameMap>(tag: K, text?: string) {
  const node = document.createElement(tag);
  if (text !== undefined) node.textContent = text;
  return node;
}
export function button(label: string, click: () => void) {
  const control = element("button", label);
  control.type = "button"; control.className = "erp-button"; control.onclick = click;
  return control;
}

export type ChartMode = "bar" | "line" | "table";

/** Switch only the presentation of an existing ERP result, without another query. */
export function chartModes(panel: HTMLElement, active: ChartMode, hasTable: boolean, choose: (mode: ChartMode) => void, t: Layout["t"]) {
  const heading = panel.querySelector("h4")!;
  const header = panel.querySelector("header") ?? element("header"), choices = element("div");
  choices.className = "ai-chart-modes";
  choices.setAttribute("role", "group");
  choices.setAttribute("aria-label", heading.textContent!);
  const add = (mode: ChartMode, label: string, glyph: "chart-column" | "chart-line" | "list") => {
    const pick = button(label, () => { if (active !== mode) choose(mode); });
    pick.title = label;
    pick.setAttribute("aria-label", label);
    pick.setAttribute("aria-pressed", String(active === mode));
    pick.replaceChildren(icon(glyph));
    choices.append(pick);
  };
  add("bar", t("Bar chart"), "chart-column");
  add("line", t("Line chart"), "chart-line");
  if (!hasTable) add("table", t("View as table"), "list");
  if (!header.parentElement) {
    heading.replaceWith(header);
    header.append(heading);
  }
  header.append(choices);
}

/** Short lists fit below the heading. Keep search available without reserving a row for it. */
function compactTable(heading: HTMLElement, table: HTMLElement, t: Layout["t"]) {
  const toolbar = table.querySelector<HTMLElement>(".canvas-table-toolbar")!;
  const input = toolbar.querySelector("input")!;
  const header = element("header"), label = t("Search this table");
  const toggle = button(label, () => {
    toolbar.hidden = !toolbar.hidden;
    toggle.setAttribute("aria-expanded", String(!toolbar.hidden));
    if (!toolbar.hidden) { input.focus(); return; }
    if (input.value) {
      input.value = "";
      input.dispatchEvent(new Event("input"));
    }
    toggle.focus();
  });
  toggle.classList.add("ai-table-find");
  toggle.setAttribute("aria-label", label);
  toggle.title = label;
  toggle.setAttribute("aria-expanded", "false");
  toggle.replaceChildren(icon("search"));
  toolbar.hidden = true;
  input.onkeydown = event => {
    if (event.key !== "Escape") return;
    event.preventDefault(); event.stopPropagation();
    toggle.click();
  };
  heading.replaceWith(header);
  header.append(heading, toolbar.querySelector(".canvas-table-count")!, toggle);
}

// The ORM's month buckets are English labels, independent of the user's timezone.
// Only format typed buckets, never free text or the domain used for drill-down.
const months = "January February March April May June July August September October November December".split(" ");
function monthLabels(lang: string) {
  const locale = languageTag(lang);
  const full = new Intl.DateTimeFormat(locale, {month:"long", timeZone:"UTC"});
  const short = new Intl.DateTimeFormat(locale, {month:"short", timeZone:"UTC"});
  return (text: string) => {
    const match = /^([A-Za-z]+) (\d{4})$/.exec(text);
    if (!match) return;
    const index = months.indexOf(match[1]!);
    if (index < 0) return;
    const date = Date.UTC(2000, index, 1);
    return {label: full.format(date) + " " + match[2], short: short.format(date), year: match[2]!};
  };
}

/** Use the ERP query's exact values for metrics and detail. No totals are recomputed in the browser. */
export function renderPanel(node: SurfaceNode<"Table" | "Chart" | "Metric">, layout: Layout, host: SurfaceHost,
  selected: string | undefined, choose: (key: string) => void) {
  const {t} = layout, lang = layout.lang ?? clientLanguage();
  const spec = layout.surface.panels[node.panel]!;
  const data = layout.data()[node.panel]!;
  const labels: Record<string, unknown> = data["labels"] ? object(data["labels"]) : {};
  const fieldLabel = (key: string, measure?: unknown) =>
    dashboardLabel(key, [labels[key], measure, key === "id:count" || key === "__count" ? t("Count") : undefined], t);
  // Translate the server's default count caption only. Titles supplied by authors are verbatim.
  const fields = spec.groupby.map(key => key.replace(/_id$/, "").replaceAll("_", " ").replace(":", " · "));
  const count = !node.title && spec.aggregates[0] === "id:count" &&
    spec.title === (fields.length ? "Record count by " + fields.join(" / ") : "Record count");
  const title = count ? (spec.groupby.length
    ? t("Record count by {fields}", {fields:spec.groupby.map(key => fieldLabel(key)).join(" / ")})
    : t("Record count")) : node.title ?? spec.title;
  const records = (data["records"] as unknown[]).map(object);
  const month = spec.groupby.some(key => key.endsWith(":month")) ? monthLabels(lang) : undefined;
  const cell = (key: string, value: unknown) => {
    // A bucket's [UTC start, label] can begin in the previous UTC month.
    const text = Array.isArray(value) ? display(value, lang) : value;
    if (month && key.endsWith(":month") && typeof text === "string") return month(text)?.label ?? text;
    return text;
  };
  const group = element("section");
  group.className = "ai-surface-panel";
  const heading = element("h4", title);
  if (count) {
    heading.className = "ai-surface-heading-auto";
    group.setAttribute("aria-label", title);
  }
  group.append(heading);
  const source = element("div");
  source.className = "ai-surface-source";
  if (data["truncated"] === true) {
    const partial = element("span", t("Partial results"));
    partial.className = "ai-surface-partial";
    group.append(partial);
  }
  if (host.openSource) {
    const domain = data["source_domain"] as unknown[];
    const choices = element("select");
    choices.setAttribute("aria-label", t("Source group for {title}", {title}));
    if (spec.groupby.length && records.length && records.every(row => Array.isArray(row["__extra_domain"]))) {
      choices.append(element("option", t("All groups")));
      for (const row of records) choices.append(element("option", spec.groupby.map(key => display(cell(key, row[key]), lang)).join(" · ")));
      source.append(choices);
    }
    const open = button(t("Open source records"), () => {
      const extra = records[choices.selectedIndex - 1]?.["__extra_domain"];
      host.openSource!(title, spec.model, Array.isArray(extra) ? [...domain, ...extra] : domain);
    });
    open.className = "ai-workspace-reference";
    open.title = t("Open source records") + " · " + spec.model;
    open.append(icon("external-link"));
    source.append(open);
  } else {
    source.append(icon("database"), element("span", modelLabel(spec.model, t)));
  }
  if (!records.length) {
    group.append(element("p", t("No matching records.")));
  } else if (node.component === "Chart") {
    const formats = object(data["formats"] ?? {});
    const kind = (key: string) => Object.hasOwn(formats,key) ? object(formats[key])["kind"] : undefined;
    const keys = spec.aggregates.filter(key => kind(key) && records.some(row => row[key] != null && row[key] !== false));
    // A companion document count often precedes the amount in an ERP result.
    // Bind to the measure key, never to a generated title or a column position.
    const amounts = keys.filter(key => kind(key) === "monetary");
    const primary = amounts.length === 1 && keys.every(key => key.endsWith(":count") || key === amounts[0])
      ? amounts[0] : keys[0];
    const key = selected && keys.includes(selected) ? selected : primary ?? spec.aggregates[0]!;
    if (keys.length > 1) {
      if (key === "id:count") heading.textContent = spec.groupby.length
        ? t("Record count by {fields}", {fields:spec.groupby.map(field => fieldLabel(field)).join(" / ")})
        : t("Record count");
      const header = element("header");
      const picker = element("select");
      picker.setAttribute("aria-label", t("Chart measure"));
      for (const field of keys) {
        const option = element("option", fieldLabel(field));
        option.value = field;
        picker.append(option);
      }
      picker.value = key;
      picker.onchange = () => choose(picker.value);
      heading.replaceWith(header);
      header.append(heading, picker);
    }
    const raw = key === spec.aggregates[0] ? data["series"] : chartSeries(records, spec.groupby, key, true, lang);
    if (!Array.isArray(raw) || !raw.length) throw new Error(t("This chart needs a numeric measure."));
    const buckets = month && spec.groupby.length === 1 ? raw.map(item => month(String(object(item)["label"]))) : [];
    const sameYear = buckets.every(bucket => bucket?.year === buckets[0]?.year);
    const series = chartDetails(raw.map((item, i) => {
      const {label, value} = object(item);
      if (typeof label !== "string" || typeof value !== "number" || !Number.isFinite(value)) throw new Error(t("Invalid chart point."));
      const bucket = buckets[i];
      if (bucket) return {label: bucket.label, value, axisLabel: sameYear ? bucket.short : bucket.short + " " + bucket.year};
      return {label, value};
    }), data, lang, key);
    const chart = (node.variant ?? spec.visualization) === "line" ? renderLineChart : renderBarChart;
    const unit = key === spec.aggregates[0] && typeof data["unit"] === "string" && !key.endsWith(":count") ? data["unit"] : undefined;
    const plot = chart({title:heading.textContent ?? title, series, unit, lang, integer:kind(key) === "integer" || key.endsWith(":count")});
    group.append(plot);
    // Short, non-negative comparisons can use the full label and value on narrow surfaces.
    if (chart === renderBarChart && series.length <= 12 && series.every(point => point.value >= 0)) {
      const maximum = Math.max(...series.map(point => point.value)) || 1;
      const numbers = new Intl.NumberFormat(languageTag(lang), {maximumSignificantDigits: 17});
      const bars = element("dl");
      bars.className = "ai-surface-bars";
      for (const {label, value, detail} of series) {
        const item = element("div");
        const figure = element("dd", detail ?? (numbers.format(value) + (unit ? " " + unit : "")));
        if (value === maximum) item.className = "is-peak";
        item.style.setProperty("--bar-width", 100 * (value / maximum) + "%");
        item.append(element("dt", label), figure);
        bars.append(item);
      }
      group.append(bars);
    }
  } else if (node.component === "Metric") {
    const metrics = dashboardMetrics(data, fieldLabel, lang);
    if (!metrics) throw new Error(t("This metric needs an ungrouped result."));
    // A standalone count already has a report heading. Keep its type for screen readers.
    if (spec.aggregates.length === 1 && spec.aggregates[0] === "id:count") {
      const name = metrics.querySelector("dt");
      if (name?.textContent === t("Count")) name.classList.add("visually-hidden");
    }
    group.append(metrics);
  } else {
    const columns = [...spec.groupby, ...spec.aggregates];
    const rows = records.map(row => columns.map(key => {
      if (!Object.hasOwn(row, key)) throw new Error(t("A report column is missing."));
      return cell(key, row[key]);
    }));
    const measures = Array.isArray(data["measures"]) ? data["measures"] : [];
    const headers = columns.map(key => ({key, label: fieldLabel(key, measures.find(m => m?.key === key)?.label)}));
    const table = renderRichTable({title, columns: headers, rows, formats: data["formats"], allowExport: false, lang});
    table.querySelector("table")?.setAttribute("aria-label", title);
    if (rows.length <= 8) compactTable(heading, table, t);
    group.append(table);
  }
  group.append(source);
  return group;
}
