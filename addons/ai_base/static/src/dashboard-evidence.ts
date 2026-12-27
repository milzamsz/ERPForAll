/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
import { compareNumeric } from "./canvas/numeric.js";
import { t } from "./conversation-i18n.js";
import { display, object } from "./surface-data.js";
import type { Card } from "./dashboard-design.js";

type Reading = { at: string; result: unknown; proof?: string };
export type Comparison = {
  shown: Reading; latest: Reading;
  request: { groupingSets: string[][]; aggregates: string[]; domain: unknown[] };
};
type Query = { model: string; groupby: string[]; aggregates: string[]; domain: unknown[] };
type Row = Record<string, unknown>;
type Selection = { card: Card; proof?: string; query: Query; measures: string[]; at: string; previous: Map<string, Row>; latest: Map<string, Row> };

function stale(): never { throw new Error(t("The figures or their scope changed. Refresh the dashboard and try again.")); }
function key(row: Row, groups: string[]): string {
  // A renamed relation is still the same group. Display only its freshly authorized label.
  return JSON.stringify(groups.map(field => {
    if (!Object.hasOwn(row, field)) stale();
    const value = row[field];
    return Array.isArray(value) ? [value[0]] : value;
  }));
}

function rows(value: unknown, groups: string[]): Map<string, Row> {
  if (!Array.isArray(value)) stale();
  const map = new Map<string, Row>();
  for (const item of value) {
    const row = object(item), id = key(row, groups);
    if (map.has(id)) stale();
    map.set(id, row);
  }
  return map;
}

export function select(card: Card, { shown, latest, request }: Comparison): Selection {
  const { groupingSets, aggregates, domain } = request;
  // Pivot subtotals must not be added to their own children. Compare the most detailed
  // grouping in the response, preserving the complete effective domain and currency axes.
  if (!groupingSets.length) stale();
  const groupby = groupingSets.reduce((left, right) => left.length >= right.length ? left : right);
  const index = groupingSets.indexOf(groupby);
  const level = (value: unknown) => {
    if (!Array.isArray(value) || value.length !== groupingSets.length) stale();
    return rows(value[index], groupby);
  };
  if (!aggregates.includes("__count") || !Number.isFinite(Date.parse(shown.at)) ||
      !Number.isFinite(Date.parse(latest.at)) || Date.parse(shown.at) > Date.parse(latest.at)) stale();
  const fields = aggregates.filter(field => field !== "__count");
  const query = { model: card.model, groupby, aggregates: fields.length ? fields : ["id:count"], domain: domain.filter(d => d !== "&") };
  return { card, query, proof: shown.proof, measures: aggregates, at: shown.at, previous: level(shown.result), latest: level(latest.result) };
}

function same(latest: unknown, current: unknown): boolean {
  if (current === undefined) return false;
  if (current === null || current === false) return latest === false || latest === null;
  return compareNumeric(latest, current) === 0;
}

const cell = (row: HTMLTableRowElement, text: string) => { row.insertCell().textContent = text; };
const valueOf = (value: unknown) => value === undefined || value === null || value === false ? "—" : String(value);

type Links = {
  open(id: string): void;
  details(model: string, domain: unknown[]): void;
};

function verifiedSource(raw: unknown, selection?: Selection) {
  const source = object(raw), query = object(source["query"]) as unknown as Query;
  if (typeof query.model !== "string" || !Array.isArray(query.domain) || !Array.isArray(query.groupby) ||
      !Array.isArray(query.aggregates) || typeof source["at"] !== "string") stale();
  if (selection && (["model", "domain", "groupby", "aggregates"] as const).some(name =>
    JSON.stringify(selection.query[name]) !== JSON.stringify(query[name]))) stale();
  const verified = rows(source["groups"], query.groupby);
  if (selection) {
    if (verified.size !== selection.latest.size) stale();
    for (const [id, row] of verified) {
      if (!selection.measures.every(measure => same(selection.latest.get(id)?.[measure], row[measure]))) stale();
    }
  }
  return { source, query, verified };
}

/** During initial render the server re-reads the query. Keep its handle only if every visible
 * group, measure and count matches. No browser-supplied amounts become evidence. */
export function verifiedProof(raw: unknown, selection: Selection): string {
  const response = object(raw);
  verifiedSource(response["source"], selection);
  if (typeof response["proof"] !== "string" || !response["proof"]) stale();
  return response["proof"];
}

function link(label: string, open: () => void) {
  const button = document.createElement("button");
  button.type = "button";
  button.textContent = label;
  button.onclick = open;
  return button;
}
function signed(value: unknown, suffix = ""): string {
  if (typeof value !== "string" || compareNumeric(value, 0) === undefined) return "—";
  return (compareNumeric(value, 0) === 1 ? "+" : "") + value + suffix;
}

function evidence(raw: unknown, selection: Selection | undefined, links: Links): HTMLDetailsElement {
  const { source, query, verified } = verifiedSource(raw, selection);
  const domains = source["domains"];
  const comparison = source["comparison"] === undefined ? undefined : object(source["comparison"]);
  const changes = comparison?.["rows"];
  if (comparison && (!selection?.proof || !Array.isArray(changes) || changes.length !== verified.size)) stale();
  const table = document.createElement("table");
  const measures = selection?.measures ?? query.aggregates;
  const head = table.createTHead().insertRow();
  const columns = [t("Group"), t("Measure"), ...(comparison ? [t("Displayed")] : []), t("Latest"), ...(comparison ? [t("Difference"), "%"] : [])];
  for (const column of columns) {
    const th = document.createElement("th"); th.scope = "col"; th.textContent = column; head.append(th);
  }
  const body = table.createTBody();
  let index = 0;
  for (const [id, row] of verified) {
    const label = query.groupby.map(field => display(row[field])).join(" · ") || t("Total");
    const extra = Array.isArray(domains) ? domains[index] : undefined;
    const previous = Array.isArray(changes) ? object(changes[index]) : undefined;
    for (const measure of measures) {
      const change = previous?.[measure] == null ? undefined : object(previous[measure]);
      const old = change?.["previous"];
      if (change && !same(selection?.previous.get(id)?.[measure], old)) stale();
      const tr = body.insertRow();
      if (Array.isArray(extra)) {
        tr.insertCell().append(link(label, () => links.details(query.model, [...query.domain, ...extra])));
      } else cell(tr, label);
      cell(tr, measure === "__count" ? t("Record count") : measure);
      if (comparison) cell(tr, valueOf(old));
      cell(tr, valueOf(row[measure]));
      if (comparison) {
        cell(tr, signed(change?.["delta"]));
        cell(tr, signed(change?.["percent"], "%"));
      }
    }
    index++;
  }
  const section = document.createElement("details"), summary = document.createElement("summary");
  summary.textContent = selection ? selection.card.title + " · " + query.model : query.model;
  const scope = document.createElement("p");
  scope.textContent = [selection && comparison && t("Displayed") + " " + new Date(selection.at).toLocaleString(),
    t("Latest") + " " + source["at"] + " UTC", ...query.groupby, query.domain.length ? JSON.stringify(query.domain) : ""].filter(Boolean).join(" · ");
  section.append(summary, scope);
  if (selection) section.append(link(t("Open source"), () => links.open(selection.card.id)));
  section.append(link(t("Matching records"), () => links.details(query.model, query.domain)));
  if (verified.size) section.append(table);
  else section.append(t("No matching records."));
  if (selection && !comparison) {
    const notice = document.createElement("p");
    notice.textContent = t("Only current figures are available. Refresh the card to establish a verified baseline.");
    section.append(notice);
  }
  if (comparison?.["omitted"]) {
    const notice = document.createElement("p");
    notice.textContent = t("Some earlier groups are no longer visible and were excluded.");
    section.append(notice);
  }
  return section;
}

export function analysis(body: HTMLElement, selections: Selection[], sources: unknown, text: string, links: Links) {
  if (!selections.length || !Array.isArray(sources) || sources.length < selections.length) stale();
  const sections = sources.map((source, index) => evidence(source, selections[index], links));
  const interpretation = document.createElement("p");
  interpretation.textContent = text || t("Consult the verified figures below. The assistant provided no separate interpretation.");
  const notice = document.createElement("p");
  notice.textContent = t("Changes compare verified readings. An empty comparison has no baseline. Change history and causes were not verified.");
  body.append(interpretation, notice, ...sections);
  sections[0]!.open = true;
}
