/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
import type { ClientActionEnvironment, ClientActionHandle } from "@erpforall/client";
import { arr, bool, num, obj, str } from "./report-data.js";
import { field, PRESETS, select } from "./report-filters.js";

function make<K extends keyof HTMLElementTagNameMap>(tag: K, text?: string): HTMLElementTagNameMap[K] {
  const element = document.createElement(tag);
  if (text !== undefined) element.textContent = text;
  return element;
}

function strings(value: unknown, field: string): string[] {
  return arr(value, field).map(item => str(item, field));
}

function describe(article: HTMLElement, data: unknown, refresh: unknown): void {
  if (data === null) {
    article.append(make("p", "No report guide, source or refresh information supplied."));
    return;
  }
  const guide = obj(data, "report guide");
  const text = (key: string) => str(guide[key], key);
  const list = (key: string) => strings(guide[key], key).join(", ");
  const details = make("details");
  const metrics = make("dl");
  for (const item of arr(guide["metrics"], "metrics")) {
    const metric = obj(item, "metric");
    const value = (key: string) => str(metric[key], key);
    metrics.append(make("dt", value("name") + " · " + value("unit")),
      make("dd", value("definition") + " Drill down to " + value("drill") + "."));
  }
  const timestamp = refresh === null ? "Unknown" : str(refresh, "refresh time");
  details.append(make("summary", "Metrics and sources"), metrics, make("p", "Source · " + text("source")),
    make("p", text("freshness") + " Last refresh · " + timestamp));
  article.append(make("small", text("area") + " · " + list("roles")),
    make("p", text("description")), make("p", text("dates")),
    make("p", strings(guide["questions"], "questions").join(" ")),
    make("small", "Group by · " + list("dimensions")), details);
}

function result(env: ClientActionEnvironment, company: number, value: unknown): HTMLElement {
  const row = obj(value, "report");
  const report = num(row["id"], "report ID"), name = str(row["name"], "report title");
  const article = make("article");
  const heading = make("header");
  heading.append(make("h2", name));
  if (bool(row["current_only"], "current balances")) heading.append(make("strong", "Current balances only"));
  article.append(heading);
  describe(article, row["guide"], row["last_refresh"]);
  const periods = strings(row["periods"], "periods");
  const period = select("period", PRESETS.filter(([key]) => periods.includes(key)), str(row["default_period"], "period"));
  if (!period.value) throw new Error("The default period is unavailable for this report.");
  const open = make("button", "Open report");
  open.type = "button"; open.className = "erp-button report-button";
  open.addEventListener("click", () => env.run(async () => {
    const options = { report, companies: [company], date: { preset: period.value } };
    await env.open({ type: "ir.actions.client", tag: "reporting.report", name, params: { report, options } });
  }));
  const actions = make("footer");
  actions.append(field("Period", period), open);
  article.append(actions);
  return article;
}

export async function reportCenter(env: ClientActionEnvironment): Promise<ClientActionHandle> {
  const root = make("section"), form = make("form"), status = make("p"), results = make("div");
  root.className = "report-center report-sheet";
  status.setAttribute("role", "status");
  const query = make("input"), area = make("select"), find = make("button", "Search");
  query.type = "search"; query.maxLength = 256;
  find.className = "erp-button report-button";
  const saved = env.restored ? obj(env.restored, "saved search") : {};
  query.value = str(saved["query"] ?? "", "query");
  form.append(field("Question, report or metric", query), field("Business area", area), find);
  root.append(make("h1", "Report Center"), form, status, results);
  let generation = 0;
  async function search(filter: string): Promise<void> {
    const request = ++generation;
    results.replaceChildren();
    status.textContent = "Searching…";
    const context = { allowed_company_ids: env.activeCompanyIds, lang: env.editorLocale.lang, tz: env.editorLocale.tz };
    try {
      const answer = obj(await env.rpc.call("reporting.report", "discover_reports", { query: query.value, area: filter, context }), "Report Center");
      if (request !== generation) return;
      const company = num(answer["company_id"], "company");
      area.replaceChildren(new Option("All areas", ""), ...strings(answer["areas"], "areas").map(name => new Option(name, name)));
      area.value = filter;
      const reports = arr(answer["reports"], "reports");
      const companyName = env.companies.find(entry => entry.id === company)?.name ?? String(company);
      status.textContent = companyName + " · " + (reports.length ? String(reports.length) + " reports" : "No matching reports");
      results.replaceChildren(...reports.map(row => result(env, company, row)));
    } catch (error) {
      if (request === generation) {
        status.textContent = "Could not load reports. Try searching again.";
        throw error;
      }
    }
  }
  form.addEventListener("submit", event => { event.preventDefault(); env.run(() => search(area.value)); });
  area.addEventListener("change", () => env.run(() => search(area.value)));
  await search(str(saved["area"] ?? "", "area"));
  env.host.append(root);
  return { captureState: () => ({ query: query.value, area: area.value }), dispose: () => { ++generation; root.remove(); } };
}
