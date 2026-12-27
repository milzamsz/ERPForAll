/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
import { newRequestId } from "@erpforall/client";
import { t } from "./conversation-i18n.js";
import { object } from "./surface-data.js";

type Mapping = { field: string; mode: "replace" | "and" | "ignore" };
type Series = { measure: string; kind: "bar" | "line"; axis: string; label: string; color: string; digits: number };
type Chart = { mode: string; groups: string[]; series: Series[]; legend: string; order: string; details: string[] };
export interface Card {
  id: string; model: string; title: string; route: Record<string, string>; width: number; height: number;
  chart?: Chart; mapping?: Record<string, Mapping>;
}
export type Action = { action: string; model: string; title: string; view_type: string };
type Field = { name: string; type: string; relation?: string };
export interface Design {
  cards: Card[];
  filters: { id: string; title: string; type?: string; relation?: string }[];
  resolveActions(): Promise<Action[]>;
  fields(model: string): Promise<Field[]>;
  preview(cards: Card[]): Promise<void>;
  apply(cards: Card[]): Promise<void>;
}

function invalid(): never { throw new Error(t("The proposed layout is invalid. Try a more specific request.")); }
function checked(value: unknown, keys: string[]): Record<string, unknown> {
  const spec = object(value);
  if (Object.keys(spec).some(key => !keys.includes(key))) invalid();
  return spec;
}
function dimension(value: unknown): number {
  if (typeof value !== "number" || !Number.isInteger(value) || value < 1 || value > 12) invalid();
  return value;
}
function ref<T>(items: T[], index: unknown): T {
  if (typeof index !== "number" || !Number.isSafeInteger(index) || !items[index]) invalid();
  return items[index]!;
}

function chartOf(raw: unknown, fields: Map<string, Field>, existing?: Chart): Chart {
  const { mode, groups, series } = checked(raw, ["mode", "groups", "series"]);
  if ((mode !== "plot" && mode !== "pie" && mode !== "kpi" && mode !== "split") ||
    !Array.isArray(groups) || groups.length > 2 || new Set(groups).size !== groups.length ||
    !Array.isArray(series) || !series.length || series.length > 16 ||
    (mode === "pie" && (groups.length !== 1 || series.length !== 1)) || (mode === "kpi" && groups.length)) invalid();
  for (const group of groups) {
    if (typeof group !== "string") invalid();
    const [field, unit, ...rest] = group.split(":");
    const type = fields.get(field!)?.type;
    if (!type || rest.length || (["date", "datetime"].includes(type)
      ? !["day", "week", "month", "quarter", "year"].includes(unit ?? "") : unit !== undefined)) invalid();
  }
  const measures = new Set<string>();
  const lines = series.map((value, index): Series => {
    const { measure, kind } = checked(value, ["measure", "kind"]);
    if (typeof measure !== "string" || measures.has(measure) || (kind !== "bar" && kind !== "line") ||
      (measure !== "__count" && !["float", "monetary", "integer", "bigint"].includes(fields.get(measure)?.type ?? ""))) invalid();
    measures.add(measure);
    const current = existing?.series.find(s => s.measure === measure);
    if (current) return { ...current, kind };
    const colors = ["#0a7377", "#c35328", "#6553ba", "#2e77b7"];
    return { measure, kind, label: "", axis: "left", digits: measure === "__count" ? 0 : 2, color: colors[index % colors.length]! };
  });
  return { mode, groups, series: lines, details: existing?.details ?? [], legend: existing?.legend ?? "bottom", order: existing?.order ?? "default" };
}

// The provider receives no routes. Even a forged reply can only refer to the snapshot's own
// cards and menu choices. The host validates the entire result on the server before preview.
export async function proposal(raw: string, host: Design, actions: Action[], signal: AbortSignal): Promise<Card[]> {
  let decoded: unknown;
  try { decoded = JSON.parse(raw); } catch { invalid(); }
  const { layout } = checked(decoded, ["layout"]);
  if (!Array.isArray(layout) || !layout.length || layout.length > 64) invalid();
  const remaining = new Set(host.cards);
  const result: Card[] = [];
  const catalogue = new Map<string, Map<string, Field>>();
  for (const item of layout) {
    signal.throwIfAborted();
    const update = checked(item, ["card", "action", "title", "width", "height", "chart", "mapping"]);
    if (("card" in update) === ("action" in update)) invalid();
    let source: Card;
    if ("card" in update) {
      source = ref(host.cards, update["card"]);
      if (!remaining.delete(source)) invalid();
    } else {
      const action = ref(actions, update["action"]);
      const { title, model, view_type } = action;
      source = { id: newRequestId(), title, model, width: 6, height: 4, route: { action: action.action, view_type } };
    }
    const { title = source.title, width = source.width, height = source.height } = update;
    if (typeof title !== "string" || !title.trim() || [...title].length > 128 || /[\u0000-\u001f]/.test(title)) invalid();
    const next: Card = { ...source, title: title.trim(), width: dimension(width), height: dimension(height) };
    if ("chart" in update || "mapping" in update) {
      let fields = catalogue.get(source.model);
      if (!fields) {
        fields = new Map((await host.fields(source.model)).map(field => [field.name, field]));
        catalogue.set(source.model, fields);
      }
      if ("chart" in update) {
        if (!["list", "pivot", "graph"].includes(next.route["view_type"] ?? "")) invalid();
        next.chart = chartOf(update["chart"], fields, source.chart);
      }
      if ("mapping" in update) {
        next.mapping = { ...next.mapping };
        for (const [key, rule] of Object.entries(checked(update["mapping"], host.filters.map(f => f.id)))) {
          const { field, mode } = checked(rule, ["field", "mode"]);
          if (typeof field !== "string" || (mode !== "and" && mode !== "ignore" && mode !== "replace") || Object.hasOwn(Object.prototype, key)) invalid();
          if (!field && mode === "replace") { delete next.mapping[key]; continue; }
          if (field || mode !== "ignore") {
            const target = fields.get(field), filter = host.filters.find(f => f.id === key);
            if (!target || !filter || (key === "period" ? !["date", "datetime"].includes(target.type)
              : target.type !== filter.type || target.relation !== filter.relation)) invalid();
          }
          next.mapping[key] = { field, mode };
        }
      }
    }
    result.push(next);
  }
  if (remaining.size) invalid();
  signal.throwIfAborted();
  await host.preview(result);
  return result;
}

export function designTask(host: Design, actions: Action[]) {
  const cards = host.cards.map(({ title, model, route, width, height, chart, mapping }) => ({
    title, model, view_type: route["view_type"] ?? "", width, height,
    groups: chart?.groups ?? [], measures: chart?.series.map(s => s.measure) ?? [],
    mapping: Object.entries(mapping ?? {}).filter(([id]) => host.filters.some(f => f.id === id))
      .map(([id, { field, mode }]) => ({ id, field, mode })),
  }));
  return {
    mode: "design", cards, filters: host.filters,
    actions: actions.map(({ model, title, view_type }) => ({ model, title, view_type })),
  };
}

/** The assistant endpoint accepts 32 KiB. Keep whole choices and reindex the exact array sent.
 * Prefer names mentioned by the user on installations with a large menu tree. */
export function choices(actions: Action[], question: string, budget: number): Action[] {
  const encoder = new TextEncoder();
  const terms = new Set(question.toLowerCase().split(/[^\p{L}\p{N}]+/u).filter(s => s.length > 2));
  const ranked = actions.map(action => {
    const { title, model, view_type } = action;
    const bytes = encoder.encode(JSON.stringify({ model, title, view_type })).length + 1;
    const text = [title, model, view_type].join(" ").toLowerCase();
    let score = 0;
    for (const term of terms) if (text.includes(term)) score++;
    return { action, bytes, score };
  });
  if (ranked.reduce((total, item) => total + item.bytes, 0) <= budget) return actions;
  const selected: Action[] = [];
  for (const { action, bytes } of ranked.sort((a, b) => b.score - a.score)) {
    if (bytes <= budget) { selected.push(action); budget -= bytes; }
  }
  return selected;
}
