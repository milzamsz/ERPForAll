/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
// A dashboard chart changes presentation only. Its source still owns the route, filters, company and permissions.
import "./personal-i18n.js";
import { t } from "./translate.js";
import type { DialogService } from "./dialog-service.js";
import { graphParamsState, readGraphView } from "./graph.js";
import { decodeListState } from "./list-group-state.js";
import { groupLabel } from "./list-groups.js";
import type { View } from "./metadata.js";
import { formatNumeric, type NumericLocale } from "./numeric-values.js";
import {
  applyContext, COUNT, decodePivotAnswer, groupingKey, paramsState, PIVOT_MAX_MEASURES, readPivotView, resolveSpec, specOf,
  type PivotCall, type PivotConfig, type PivotField, type PivotLimits, type PivotMeasure
} from "./pivot.js";
import type { Route } from "./route.js";
import { ClientError } from "./transport.js";

export interface PersonalSeries {
  measure: string; kind: "line" | "bar"; axis: "left" | "right";
  label: string; color: string; digits: number;
}
export interface PersonalChart {
  mode: "plot" | "kpi" | "pie" | "split";
  /** Category, then optional breakdown. Further dimensions remain available in the underlying records. */
  groups: string[]; details: string[];
  series: PersonalSeries[];
  legend: "top" | "bottom" | "none";
  order: "default" | "asc" | "desc";
}
export interface PersonalChartSource {
  view: View; route: Route; context: Record<string, unknown>;
  catalogue: Pick<PivotConfig, "groupable" | "measures">;
  limits: PivotLimits; domain: unknown[]; call: PivotCall; locale: NumericLocale;
  groupBy?: readonly string[];
  /** A measure with a declared unit must be read grouped by it, even for a single KPI. */
  units?: ReadonlyMap<string, string | null>;
  open?: (domain: unknown[], labels: string[], details: string[]) => void;
  dialogs?: DialogService; signal?: AbortSignal;
}

export const palette = ["#0a7377", "#c35328", "#6553ba", "#2e77b7", "#a63673", "#618338", "#ab740b", "#33778a"];
const refuse = (message: string): never => { throw new ClientError("validation", message); };
export function measuresOf(source: PersonalChartSource): Map<string, PivotMeasure> {
  return new Map([{ ...COUNT, label: t("Count") }, ...source.catalogue.measures].map(measure => [measure.id, measure]));
}

export function newSeries(measure: PivotMeasure, index: number): PersonalSeries {
  return { measure: measure.id, kind: "bar", axis: "left", label: "", color: palette[index % palette.length]!, digits: measure.kind === "integer" ? 0 : 2 };
}

function unitField(source: PersonalChartSource, id: string): string | null | undefined {
  if (source.units?.has(id)) return source.units.get(id);
  return source.view.fields.some(f => f.name === id && f.kind === "monetary") ? null : undefined;
}

/** Unknown units are kept separate when recommending an axis. The user can combine comparable numeric fields. */
export function recommend(source: PersonalChartSource, chart: PersonalChart): { chart: PersonalChart; reason: string } {
  const axis = new Set(chart.series.map(s => unitField(source, s.measure) ?? s.measure));
  const temporal = !!chart.groups.length && !!resolveSpec(chart.groups[0], source.catalogue.groupable).interval;
  const mode = !chart.groups.length ? "kpi" : axis.size > 2 ? "split" : "plot";
  const series = chart.series.map((s): PersonalSeries => {
    const right = mode === "plot" && (unitField(source, s.measure) ?? s.measure) !== axis.values().next().value;
    return { ...s, axis: right ? "right" : "left", kind: right || (temporal && (mode === "split" || axis.size === 1)) ? "line" : "bar" };
  });
  const reason = mode === "kpi" ? t("No groups selected. Show a total for each measure.") :
    mode === "split" ? t("More than two scales. Separate charts keep every measure legible.") :
    axis.size === 2 ? t("Compare two scales with bars on the left and a line on the right.") :
    temporal ? t("A line shows how the measure changes over time.") : t("Bars make categories easy to compare.");
  return { chart: { ...chart, series, mode }, reason };
}

/** Keep the complete source route untouched so switching back restores expanded groups and subtotals. */
export function chartFromView(source: PersonalChartSource): PersonalChart {
  const { view, context, route, catalogue } = source;
  let specs: readonly string[] = [], ids: readonly string[] = [COUNT.id], order: PersonalChart["order"] = "default";
  let graphMode: "bar" | "line" | "pie" | undefined;
  if (view.type === "pivot") {
    const state = paramsState(route, applyContext(readPivotView(view, catalogue), context));
    specs = [...state.rows, ...state.cols].map(specOf);
    ids = state.active;
    if (state.sort && !state.sort.path.length && state.sort.measure === ids[0]) order = state.sort.desc ? "desc" : "asc";
  } else if (view.type === "graph") {
    const state = graphParamsState(route, readGraphView(view, catalogue));
    graphMode = state.mode;
    specs = state.groupBy.map(specOf); ids = [state.measure]; order = state.order ?? "default";
  } else if (view.type === "list") {
    specs = source.groupBy ?? (route.search_groupby ? decodeListState(JSON.parse(route.search_groupby)).by : []);
  } else return refuse(t("Choose a list, pivot or graph to create a chart."));
  const all = [...new Set(specs.map(spec => groupingKey(resolveSpec(spec, catalogue.groupable))))];
  const measures = measuresOf(source);
  const series = ids.map((id, index) => newSeries(measures.get(id) ?? refuse(t("The measure {name} is unavailable.", { name: id })), index));
  const base: PersonalChart = { mode: "plot", groups: all.slice(0, 2), details: all.slice(2), series, legend: "bottom", order };
  if (graphMode) {
    if (graphMode === "pie" && all.length === 1) base.mode = "pie";
    if (graphMode === "line") series[0]!.kind = "line";
    return base;
  }
  return recommend(source, base).chart;
}

export interface Point {
  category: string; label: string; value: number; display: string; extraDomain: unknown[];
}
export interface Line {
  series: PersonalSeries; name: string; unit: string; color: string; points: Point[];
}
export interface Plot {
  title: string; categories: Map<string, string>; lines: Line[];
}

function exact(value: unknown, fields: string[]): boolean {
  return !!value && typeof value === "object" && !Array.isArray(value) && Object.keys(value).length === fields.length && fields.every(key => Object.hasOwn(value, key));
}

/** Validate the persisted descriptor against today's readable fields before making an aggregate request. */
function checked(source: PersonalChartSource, chart: PersonalChart) {
  if (source.view.mode !== "record" || !["list", "graph", "pivot"].includes(source.view.type)) refuse(t("Choose a list, pivot or graph to create a chart."));
  if (!exact(chart, ["mode", "groups", "details", "series", "legend", "order"]) ||
      !["plot", "split", "pie", "kpi"].includes(chart.mode) || !["top", "bottom", "none"].includes(chart.legend) ||
      !["default", "asc", "desc"].includes(chart.order) || !Array.isArray(chart.groups) || chart.groups.length > 2 ||
      !Array.isArray(chart.details) || chart.details.length > 12 || !Array.isArray(chart.series) || !chart.series.length ||
      chart.series.length > PIVOT_MAX_MEASURES) refuse(t("Invalid chart settings. Choose up to two dimensions and 1–16 measures."));
  if (chart.mode === "pie" && (chart.groups.length !== 1 || chart.series.length !== 1)) refuse(t("A pie needs one category, one measure and no series breakdown."));
  if (chart.mode === "kpi" && chart.groups.length) refuse(t("Remove the grouping to show a total, or choose a chart."));
  const { groupable } = source.catalogue;
  const groups = chart.groups.map(spec => resolveSpec(spec, groupable));
  const dimensions = [...groups, ...chart.details.map(spec => resolveSpec(spec, groupable))].map(groupingKey);
  if (new Set(dimensions).size !== dimensions.length) refuse(t("Choose each dimension only once."));
  const measures = measuresOf(source);
  const ids = new Set<string>(), units = new Map<string, PivotField>();
  const assigned = new Map<string, string>();
  const active = chart.series.map(series => {
    if (!exact(series, ["measure", "kind", "axis", "color", "label", "digits"]) ||
        !["bar", "line"].includes(series.kind) || !["left", "right"].includes(series.axis) ||
        typeof series.label !== "string" || [...series.label].length > 80 || (series.label.length > 0 && !series.label.trim()) || /[\x00-\x1f\x7f-\x9f]/.test(series.label) ||
        typeof series.color !== "string" || !/^#[0-9a-f]{6}$/i.test(series.color) ||
        !Number.isInteger(series.digits) || series.digits < 0 || series.digits > 6) refuse(t("Invalid chart series settings."));
    const measure = measures.get(series.measure) ?? refuse(t("The measure {name} is unavailable.", { name: series.measure }));
    if (ids.has(series.measure)) refuse(t("Choose {name} only once.", { name: measure.label }));
    ids.add(series.measure);
    if (measure.kind === "integer" && series.digits !== 0) refuse(t("{name} requires zero decimal places.", { name: measure.label }));
    const unit = unitField(source, series.measure);
    if (unit === null) return refuse(t("Cannot safely total {name} without its unit field.", { name: measure.label }));
    if (unit !== undefined) units.set(unit, resolveSpec(unit, groupable));
    if (chart.mode === "plot") {
      const key = unit ?? (measure.id === COUNT.id ? COUNT.id : "numeric");
      if (assigned.has(series.axis) && assigned.get(series.axis) !== key) refuse(t("Use a separate axis for each unit or select separate charts."));
      assigned.set(series.axis, key);
    }
    return { series, measure, unit };
  });
  return { groups, active, units: [...units.values()] };
}

// Use the typed group value as identity. Equal display labels can refer to different records.
const key = (value: unknown): string => JSON.stringify(Array.isArray(value) ? value[0] : value);
function label(field: PivotField, row: Record<string, unknown>): string {
  const value = row[specOf(field)];
  const text = groupLabel(field, value);
  if (field.kind === "boolean") return value ? t("Yes") : t("No");
  return value === false || (field.kind === "char" && value === "") ? t("None") : text;
}

/** One leaf read. A unit is always part of the grouping key. Never add subtotals, currencies or client-side averages. */
export async function readChart(source: PersonalChartSource, chart: PersonalChart): Promise<Plot[]> {
  const { groups, active, units } = checked(source, chart);
  const fields = [...groups, ...units.filter(unit => !groups.some(g => g.name === unit.name))];
  const aggregates = [...new Set([COUNT.spec, ...active.map(item => item.measure.spec)])];
  const raw = await source.call({ groupingSets: [fields.map(specOf)], aggregates, domain: source.domain });
  if (Array.isArray(raw) && Array.isArray(raw[0]) && raw[0].length > source.limits.maxGroups) {
    refuse(t("This chart has more than {limit} groups. Choose fewer dimensions or narrow the filters.", { limit: source.limits.maxGroups }));
  }
  decodePivotAnswer(raw, [{ r: fields.length, c: 0 }], [fields, []], aggregates, source.limits);
  const rows = (raw as [Record<string, unknown>[]])[0];
  if (rows.length * active.length > source.limits.maxCells) refuse(t("Too many chart values. Narrow the filters or choose fewer measures."));
  const plots = new Map<string, { plot: Plot; lines: Map<string, Line> }>();
  const [category, breakdown] = groups;
  for (const row of rows) {
    if (row[COUNT.spec] === 0) continue;
    const ids = units.map(f => key(row[f.name]));
    const unitLabels = units.map(f => {
      if (row[f.name] === false) refuse(t("A group has no {name}. Filter it out before charting amounts.", { name: f.label }));
      return label(f, row);
    });
    const x = category ? key(row[specOf(category)]) : "";
    const name = category ? label(category, row) : t("Total");
    const bucket = breakdown ? key(row[specOf(breakdown)]) : "";
    const sub = breakdown ? label(breakdown, row) : "";
    for (const { series, measure, unit } of active) {
      const value = row[measure.spec];
      if (value === null || value === false) continue;
      if (typeof value !== "number") throw new ClientError("server", t("Invalid chart value."));
      const display = formatNumeric(value, measure.kind, source.locale, series.digits);
      if (chart.mode === "pie" && value < 0) refuse(t("Pie charts cannot show negative values. Choose bars or lines."));
      const plotKey = JSON.stringify([ids, chart.mode === "split" ? measure.id : ""]);
      let panel = plots.get(plotKey);
      if (!panel) {
        const titles = [...unitLabels];
        if (chart.mode === "split") titles.unshift(series.label || measure.label);
        panel = { plot: { title: titles.join(" · "), categories: new Map(), lines: [] }, lines: new Map() };
        plots.set(plotKey, panel);
      }
      const { plot, lines } = panel;
      const lineKey = JSON.stringify([measure.id, bucket]);
      let line = lines.get(lineKey);
      if (!line) {
        const title = [series.label || measure.label, sub].filter(Boolean).join(" · ");
        const color = breakdown && lines.size >= active.length ? palette[lines.size % palette.length]! : series.color;
        line = { series, name: title, color, unit: unit ? label(units.find(f => f.name === unit)!, row) : measure.label, points: [] };
        lines.set(lineKey, line);
        plot.lines.push(line);
      }
      plot.categories.set(x, name);
      line.points.push({ category: x, label: name, value, display, extraDomain: row["__extra_domain"] as unknown[] });
    }
  }
  return [...plots.values()].map(({ plot }) => {
    if (plot.lines.length > 32) refuse(t("More than 32 series. Narrow the filters or remove the series breakdown."));
    const first = new Map(plot.lines[0]!.points.map(point => [point.category, point.value]));
    if (chart.order !== "default" || category?.interval) {
      plot.categories = new Map([...plot.categories].sort(([a], [b]) => {
        if (chart.order === "default") return a.localeCompare(b);
        const av = first.get(a), bv = first.get(b);
        return av === undefined ? bv === undefined ? 0 : 1 : bv === undefined ? -1 : (av - bv) * (chart.order === "desc" ? -1 : 1);
      }));
    }
    const order = new Map([...plot.categories.keys()].map((id, index) => [id, index]));
    for (const line of plot.lines) line.points.sort((a, b) => order.get(a.category)! - order.get(b.category)!);
    return plot;
  });
}
