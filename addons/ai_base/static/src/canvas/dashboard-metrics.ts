/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
import { clientLanguage, t } from "@erpforall/client";
import { fieldLabel, readable, translator } from "../surface-i18n.js";
import type { ChartPoint } from "./canvas-chart.js";
import { numberFormatter } from "./numeric.js";

/** Resolve the unit only from a currency column in the same authorized ERP result. */
export function measureDisplay(formats: unknown, lang: string) {
  const numeric = numberFormatter(lang);
  return (row: Record<string, unknown>, key: string) => {
    const format = formats && typeof formats === "object" && Object.hasOwn(formats, key)
      ? (formats as Record<string, unknown>)[key] : undefined;
    const currency = format && typeof format === "object" && "currency_field" in format
      && typeof format.currency_field === "string" && Object.hasOwn(row, format.currency_field)
      ? row[format.currency_field] : undefined;
    return numeric(row[key], format, currency);
  };
}

/** Plot coordinates are approximate. Only bind exact ERP values to matching points in source order. */
export function chartDetails(series: ChartPoint[], data: Record<string, unknown>, lang = clientLanguage(), key?: string): ChartPoint[] {
  const { formats, records, measures } = data;
  const first = key ?? (Array.isArray(measures) ? measures[0]?.key : undefined);
  if (!formats || typeof first !== "string" || !Object.hasOwn(formats, first) || !Array.isArray(records)) return series;
  const rows = records.filter(row => row?.[first] != null && row[first] !== false);
  if (rows.length !== series.length) return series;
  const display = measureDisplay(formats, lang);
  return series.map((point, i) => Number(rows[i][first]) === point.value
    ? {...point, detail: display(rows[i], first)} : point);
}

/** ERP may repeat a query key in the label slot when no display name is available. */
export function dashboardLabel(key: string, labels: unknown[], t = translator()): string {
  for (const label of labels) {
    if (typeof label !== "string" || !label.trim() || label === key) continue;
    // Saved reports supply ERP labels such as "Amount (sum)". Keep custom captions intact.
    if (key === "id:count" && /^id \(count\)$/i.test(label)) return t("Count");
    const canonical = label.replace(/ · ([a-z]+)$/i, " ($1)");
    const match = /^(.+) \((sum|avg|min|max|count|hour|day|week|month|quarter|year)\)$/i.exec(canonical);
    if (match && key.endsWith(":" + match[2]!.toLowerCase())) {
      if (key === "amount_total:sum" && /^(total|amount total)$/i.test(match[1]!)) return t("Total amount");
      return fieldLabel(match[1]!, t) + " · " + fieldLabel(readable(match[2]!), t);
    }
    return fieldLabel(label, t);
  }
  if (key === "amount_total:sum") return t("Total amount");
  return key.split(":").map(part => part === "id" ? "ID" : fieldLabel(readable(part), t)).join(" · ");
}

export function dashboardMetrics(data: Record<string, unknown>,
  label = (key: string, measure: unknown) => dashboardLabel(key, [measure]), lang = clientLanguage()): HTMLElement | null {
  const { dimensions, records, measures } = data;
  if (!Array.isArray(dimensions) || dimensions.length || !Array.isArray(records) || records.length !== 1
    || !Array.isArray(measures) || !measures.length) return null;
  const row: unknown = records[0];
  if (!row || typeof row !== "object") throw new Error(t("A dashboard needs one aggregate result."));
  const metrics = document.createElement("dl");
  const display = measureDisplay(data["formats"], lang);
  metrics.className = "studio-metrics";
  for (const measure of measures) {
    if (!measure || typeof measure.key !== "string" || !Object.hasOwn(row, measure.key)) {
      throw new Error(t("The ERP result is missing a dashboard measure."));
    }
    const value = (row as Record<string, unknown>)[measure.key];
    if (value !== null && typeof value !== "number" && typeof value !== "string" && value !== false) {
      throw new Error(t("The ERP result contains an invalid dashboard value."));
    }
    const name = document.createElement("dt"), amount = document.createElement("dd");
    name.textContent = label(measure.key, measure.label);
    amount.textContent = display(row as Record<string, unknown>, measure.key);
    const metric = document.createElement("div");
    metric.append(name,amount); metrics.append(metric);
  }
  return metrics;
}
