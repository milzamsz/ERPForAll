/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
import "./personal-i18n.js";
import { t } from "./translate.js";
import { DateTime } from "luxon";
import { ClientError, newRequestId, type RpcClient } from "./transport.js";
import { routeUrl, type Route } from "./route.js";
import type { Field } from "./metadata.js";
import type { PersonalChart } from "./personal-chart.js";

export type Mapping = { field: string; mode: "ignore" | "replace" | "and" };
export interface PersonalCard {
  id: string; title: string; route: Route; model: string; width: number; height: number;
  mapping?: Record<string, Mapping>; chart?: PersonalChart; state?: Record<string, unknown>;
}
export type Card = PersonalCard | { id: string; unavailable: true };
export interface Board { revision: number; cards: Card[] }
export type FilterField = Pick<Field, "name" | "kind" | "label" | "relation">;
export type GlobalFilter = { key: string; value: string; end?: string; source?: FilterField };
export type BoundFilter = { field: string; mode: "replace" | "and"; terms: unknown[] };

const service = "web.personal.dashboard";
const invalid = (message: string): never => { throw new ClientError("validation", message); };
export function readBoard(value: unknown): Board {
  const board = value as Board;
  if (!Number.isSafeInteger(board?.revision) || board.revision < 0 || !Array.isArray(board.cards)) return invalid(t("Invalid personal dashboard response."));
  const ids = new Set<string>();
  for (const card of board.cards) {
    if (!card || typeof card.id !== "string" || ids.has(card.id)) return invalid(t("Invalid dashboard card."));
    ids.add(card.id);
    if ("unavailable" in card && card.unavailable === true) continue;
    if (!("route" in card) || typeof card.title !== "string" || !card.route?.action || card.route.method_action || card.route.cids ||
      !Number.isInteger(card.width) || card.width < 1 || card.width > 12 || !Number.isInteger(card.height) || card.height < 1 || card.height > 12) return invalid(t("Invalid dashboard card settings."));
    routeUrl(card.route);
  }
  return board;
}

/** Retain a write identity only for an exact retry of a submission with an uncertain outcome. */
export class DashboardStore {
  private retry?: { body: string; key: string };
  constructor(private readonly rpc: RpcClient, private readonly context: Record<string, unknown>) {}
  async load(): Promise<Board> {
    return readBoard(await this.rpc.call(service, "erp_load_personal_dashboard", { context: this.context }));
  }
  async save(board: Board, preview = false): Promise<Board> {
    readBoard(board);
    const args = { expected_revision: board.revision, cards: board.cards, context: this.context, ...(preview ? { dry_run: true } : {}) };
    const body = JSON.stringify(args);
    const key = this.retry?.body === body ? this.retry.key : newRequestId();
    this.retry = { body, key };
    const result = readBoard(await this.rpc.call(service, "erp_save_personal_dashboard", args, { write: true, idempotencyKey: key }));
    this.retry = undefined;
    return result;
  }
}

export const isDate = (field: FilterField): boolean => field.kind === "date" || field.kind === "datetime";
export function filterFields(fields: Iterable<FilterField>): FilterField[] {
  return [...fields].filter(field => isDate(field) || ["char", "integer", "selection", "many2one"].includes(field.kind));
}
export function choicesFor(filter: GlobalFilter, fields: FilterField[]): FilterField[] {
  const from = filter.source;
  if (!from) return fields.filter(isDate);
  return fields.filter(f => f.kind === from.kind && f.relation === from.relation);
}
export function bindFilters(filters: GlobalFilter[], fields: FilterField[], mapping: PersonalCard["mapping"], zone: string): { bound: BoundFilter[]; labels: string[] } {
  const bound: BoundFilter[] = [], labels: string[] = [];
  for (const filter of filters) {
    const saved = mapping?.[filter.key], possible = choicesFor(filter, fields);
    const label = filter.source?.label ?? t("Period");
    if (saved?.mode === "ignore") { labels.push(t("{label} ignored", { label })); continue; }
    const field = saved ? possible.find(f => f.name === saved.field)
      : filter.source ? possible.find(f => f.name === filter.source!.name) : possible.length === 1 ? possible[0] : undefined;
    if (!field || bound.some(item => item.field === field.name)) {
      labels.push(label + " · " + (possible.length ? t("choose a field") : t("not applicable"))); continue;
    }
    const terms: unknown[] = [];
    if (isDate(field)) {
      const start = DateTime.fromISO(filter.value, { zone }).startOf("day");
      const end = DateTime.fromISO(filter.end ?? filter.value, { zone }).startOf("day").plus({ days: 1 });
      if (!start.isValid || !end.isValid || end <= start) return invalid(t("Choose a valid date range."));
      const wire = (d: DateTime): string => field.kind === "date" ? d.toFormat("yyyy-MM-dd") : d.toUTC().toFormat("yyyy-MM-dd HH:mm:ss");
      terms.push([field.name, ">=", wire(start)], [field.name, "<", wire(end)]);
    } else {
      const numeric = field.kind === "integer" || field.kind === "many2one";
      if (numeric && (!/^-?\d+$/.test(filter.value) || !Number.isSafeInteger(Number(filter.value)) || field.kind === "many2one" && Number(filter.value) < 1)) return invalid(t("Enter a valid integer or record ID."));
      terms.push([field.name, "=", numeric ? Number(filter.value) : filter.value]);
    }
    const mode = saved?.mode ?? "replace";
    bound.push({ field: field.name, mode, terms });
    labels.push(field.label + " · " + filter.value + (filter.end ? " – " + filter.end : "") + (mode === "and" ? " (" + t("combined") + ")" : ""));
  }
  return { bound, labels };
}

/** Replace only complete user predicates. An OR or NOT spanning different fields is indivisible. */
export function effectiveDomain(local: unknown[], filters: BoundFilter[], conflict: (field: string) => void): unknown[] {
  let result = [...local];
  for (const filter of filters) {
    if (filter.mode === "replace") {
      let index = 0, mixed = false;
      const consume = (depth: number): { tokens: unknown[]; match: boolean; other: boolean } => {
        if (index >= result.length || depth > 128) return invalid(t("Cannot apply a filter to this expression."));
        const token = result[index++];
        if (token !== "|" && token !== "&" && token !== "!") {
          const match = Array.isArray(token) && token[0] === filter.field;
          return { tokens: match ? [] : [token], match, other: !match };
        }
        const a = consume(depth + 1), b = token === "!" ? undefined : consume(depth + 1);
        const match = a.match || !!b?.match, other = a.other || !!b?.other;
        if (token !== "&" && match && other) mixed = true;
        const tokens = b ? !a.tokens.length ? b.tokens : !b.tokens.length ? a.tokens : [token, ...a.tokens, ...b.tokens]
          : a.tokens.length ? [token, ...a.tokens] : [];
        return { tokens, match, other };
      };
      const kept: unknown[] = [];
      while (index < result.length) kept.push(...consume(0).tokens);
      if (mixed) { conflict(filter.field); continue; }
      result = kept;
    }
    result.push(...filter.terms);
  }
  return result;
}
