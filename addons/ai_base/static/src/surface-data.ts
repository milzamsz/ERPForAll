/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
import { clientLanguage, languageTag, t, type ClientActionEnvironment } from "@erpforall/client";
import "./surface-i18n.js";
import type { ChartPoint } from "./canvas/canvas-chart.js";

type Rpc = Pick<ClientActionEnvironment["rpc"], "call">;

export function object(raw: unknown): Record<string, unknown> {
  if (!raw || typeof raw !== "object" || Array.isArray(raw)) throw new Error(t("Invalid report response."));
  return raw as Record<string, unknown>;
}
export function display(value: unknown, lang = clientLanguage()): string {
  if (Array.isArray(value) && value.length === 2 && typeof value[1] === "string") return value[1];
  if (Array.isArray(value) && value.length === 2 && value[1] === false) return "—";
  if (value === null) return "—";
  if (typeof value === "number" && Number.isFinite(value)) return value.toLocaleString(languageTag(lang), {maximumSignificantDigits:17});
  if (typeof value === "string" || typeof value === "boolean") return String(value);
  throw new Error(t("Invalid report cell."));
}
function list(raw: unknown, allowEmpty = false): string[] {
  if (!Array.isArray(raw) || (!allowEmpty && !raw.length) || !raw.every(value => typeof value === "string" && value.length)) {
    throw new Error(t("Invalid report fields."));
  }
  return raw as string[];
}

/** Chart coordinates only. Labels and exact amounts still come from the same original row. */
export function chartSeries(rows: Record<string, unknown>[], groups: readonly string[], key: string, strict: boolean, lang = clientLanguage()) {
  const series: ChartPoint[] = [];
  for (const row of rows) {
    const amount = row[key];
    const metric = typeof amount === "number" || (typeof amount === "string" && amount.trim()) ? Number(amount) : NaN;
    if (Number.isFinite(metric)) {
      series.push({label: groups.length ? groups.map(field => display(row[field], lang)).join(" · ") : t("All matching records"), value:metric});
    } else if (strict && amount !== false && amount !== null) {
      throw new Error(t("This measure has no numeric chart value."));
    }
  }
  return series;
}

export async function readPanel(rpc: Rpc, raw: unknown, company: number, signal: AbortSignal) {
  const spec = object(raw);
  const model = spec["model"], title = spec["title"];
  const args = object(spec["args"]);
  const domain = args["domain"];
  const groups = list(args["groupby"], true), measures = list(args["aggregates"]).filter(field => field !== "__count");
  const context = { allowed_company_ids: [company], json_exact_numbers: true };
  const active = object(args["context"])["allowed_company_ids"];
  if (!measures.length || typeof model !== "string" || typeof title !== "string" || !Array.isArray(domain) ||
      !Array.isArray(active) || active.length !== 1 || active[0] !== company) {
    throw new Error(t("Reopen this report in its current company."));
  }
  const flat = groups.length !== 1 || String(args["order"] ?? "").includes(":");
  const method = flat ? "formatted_read_group" : "web_read_group";
  const limit = spec["limit"];
  if (spec["method"] !== method || typeof limit !== "number" || !Number.isSafeInteger(limit) ||
      limit < 1 || args["limit"] !== limit + Number(flat)) throw new Error(t("Invalid report query."));
  signal.throwIfAborted();
  const answer = await rpc.call(model, method, { ...args, context }, { signal });
  const values = flat ? answer : object(answer)["groups"];
  if (!Array.isArray(values) || values.length > limit + Number(flat)) throw new Error(t("Invalid grouped report."));
  const rows = values.slice(0, limit).map(object);
  const length = flat ? values.length : object(answer)["length"];
  if (typeof length !== "number" || !Number.isSafeInteger(length) || length < rows.length) throw new Error(t("Invalid group count."));
  const labels = object(spec["labels"]);
  const visualization = spec["visualization"] ?? "table";
  const order = spec["order"] ?? "";
  if (typeof order !== "string" || !["table","bar","line"].includes(String(visualization))) throw new Error(t("Unsupported report visualization."));
  const columns = [...groups, ...measures];
  if (columns.some(key => typeof labels[key] !== "string")) throw new Error(t("Report column label is missing."));
  for (const row of rows) {
    if (!Array.isArray(row["__extra_domain"])) throw new Error(t("This result has no source domain."));
    if (columns.some(key => !Object.hasOwn(row, key))) throw new Error(t("Missing grouped report value."));
  }
  const series = chartSeries(rows, groups, measures[0]!, visualization !== "table");
  const truncated = rows.length < length;
  return {
    definition: {title, model, visualization, domain, groupby: groups, aggregates: measures, order, limit},
    source: typeof spec["source"] === "string" ? spec["source"] : model,
    labels,
    data: {title, labels, formats: spec["formats"], records: rows, columns, dimensions: groups, measures: measures.map(key => ({key, label: labels[key]})),
      series, source_model: model, source_domain: domain, total_groups: flat && truncated ? null : length, truncated},
  };
}

/** Ask the server to recheck the updated filters and fields under this viewer before every read. */
export async function loadSurfacePanels(rpc: Rpc, company: number, definition: string, signal: AbortSignal): Promise<Record<string,unknown>[]> {
  const args = {definition, context: {allowed_company_ids: [company]}};
  const result = object(await rpc.call("ai.insight", "erp_surface_queries", args, {signal}));
  const panels = result["panels"];
  if (!Array.isArray(panels) || panels.length > 8 || panels.length !== JSON.parse(definition).surface.panels.length) {
    throw new Error(t("Invalid assistant surface queries."));
  }
  return Promise.all(panels.map(async raw => (await readPanel(rpc, raw, company, signal)).data));
}
