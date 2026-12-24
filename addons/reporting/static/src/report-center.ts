/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
import { icon, type ClientActionEnvironment, type ClientActionHandle } from "@erpforall/client";
import { arr, bool, num, obj, str } from "./report-data.js";
import { PRESETS, select } from "./report-filters.js";

function make<K extends keyof HTMLElementTagNameMap>(tag: K, text?: string, className?: string): HTMLElementTagNameMap[K] {
  const element = document.createElement(tag);
  if (text !== undefined) element.textContent = text;
  if (className) element.className = className;
  return element;
}

function strings(value: unknown, field: string): string[] {
  return arr(value, field).map(item => str(item, field));
}

function guidePanel(guide: Record<string, unknown>, refresh: unknown): HTMLElement {
  const text = (key: string) => str(guide[key], key);
  const list = (key: string) => strings(guide[key], key).join(", ");
  const panel = make("div", "", "rc-guide");
  const notes = make("div"), questions = make("ul");
  for (const question of strings(guide["questions"], "questions")) questions.append(make("li", question));
  notes.append(make("h3", "Questions this report answers"), questions,
    make("h3", "Reporting period"), make("p", text("dates")),
    make("h3", "Source"), make("p", text("source")), make("p", text("freshness")));
  if (refresh !== null) notes.append(make("p", "Last refresh · " + str(refresh, "refresh time")));
  const definitions = make("div"), metrics = make("dl");
  for (const item of arr(guide["metrics"], "metrics")) {
    const metric = obj(item, "metric");
    const value = (key: string) => str(metric[key], key);
    const title = make("dt", value("name"));
    title.append(make("span", value("unit")));
    const detail = make("dd", value("definition"));
    detail.append(make("small", "Drill down to " + value("drill")));
    metrics.append(title, detail);
  }
  definitions.append(make("h3", "Metric definitions"), metrics);
  notes.append(make("h3", "Group by"), make("p", list("dimensions")), make("h3", "For"), make("p", list("roles")));
  panel.append(notes, definitions);
  return panel;
}

function result(env: ClientActionEnvironment, company: number, value: unknown, periods: Map<number, string>): HTMLElement {
  const row = obj(value, "report");
  const report = num(row["id"], "report ID"), name = str(row["name"], "report title");
  const current = bool(row["current_only"], "current balances");
  const guide = row["guide"] === null ? null : obj(row["guide"], "report guide");
  const article = make("article");
  article.dataset["current"] = String(current);
  article.dataset["guided"] = String(guide !== null);
  const heading = make("div", "", "rc-title");
  const mark = make("span", "", "rc-mark");
  mark.append(icon(guide ? "chart-pie" : current ? "clock" : "file-text"));
  const title = make("h2", name);
  if (guide) title.append(make("span", str(guide["area"], "area")));
  heading.append(title);
  if (guide) heading.append(make("p", str(guide["description"], "description")));
  if (current) heading.append(make("small", "Current balances only"));
  const choices = strings(row["periods"], "periods");
  const period = select("period", PRESETS.filter(([key]) => choices.includes(key)), str(row["default_period"], "period"));
  if (!period.value) throw new Error("The default period is unavailable for this report.");
  const saved = periods.get(report);
  if (saved && Array.from(period.options).some(option => option.value === saved)) period.value = saved;
  period.setAttribute("aria-label", "Period for " + name);
  period.disabled = period.options.length === 1;
  period.addEventListener("change", () => periods.set(report, period.value));
  const date = make("label", "", "rc-period");
  date.append(icon("calendar-days"), period);
  const open = make("button", "Open", "erp-button rc-open");
  open.type = "button";
  open.setAttribute("aria-label", "Open " + name);
  open.append(icon("chevron-right"));
  open.addEventListener("click", () => env.run(async () => {
    const options = { report, companies: [company], date: { preset: period.value } };
    await env.open({ type: "ir.actions.client", tag: "reporting.report", name, params: { report, options } });
  }));
  article.append(mark, heading, date, open);
  if (guide) {
    const details = make("details");
    const summary = make("summary", "Report guide");
    summary.setAttribute("aria-label", "Report guide for " + name);
    summary.prepend(icon("book-open"));
    summary.append(icon("chevron-down"));
    details.append(summary, guidePanel(guide, row["last_refresh"]));
    article.append(details);
  }
  return article;
}

export async function reportCenter(env: ClientActionEnvironment): Promise<ClientActionHandle> {
  const root = make("section", "", "report-center"), heading = make("header");
  const company = make("span", "", "rc-company"), status = make("p"), results = make("div", "", "rc-list");
  heading.append(make("h1", "Report library"), company);
  status.setAttribute("role", "status");
  const form = make("form"), searchBox = make("label", "", "rc-search");
  const query = make("input"), area = make("select"), find = make("button", "Search", "erp-button erp-button-primary");
  query.type = "search"; query.maxLength = 256;
  query.placeholder = "Search by report, question or metric";
  query.setAttribute("aria-label", "Question, report or metric");
  area.setAttribute("aria-label", "Business area");
  searchBox.append(icon("search"), query);
  const saved = env.restored ? obj(env.restored, "saved search") : {};
  query.value = str(saved["query"] ?? "", "query");
  const periods = new Map<number, string>();
  for (const [id, value] of Object.entries(obj(saved["periods"] ?? {}, "periods"))) {
    periods.set(Number(id), str(value, "period"));
  }
  form.append(searchBox, area, find);
  const sheet = make("div", "", "rc-sheet"), toolbar = make("div", "", "rc-toolbar");
  const filters = make("div", "", "rc-filters");
  filters.setAttribute("role", "group");
  filters.setAttribute("aria-label", "Report filters");
  const empty = make("div", "", "rc-empty");
  const reset = make("button", "Clear filters", "erp-button");
  reset.type = "button";
  const message = make("p");
  empty.append(icon("search"), make("h2", "No matching reports"), message, reset);
  const columns = make("div", "", "rc-columns");
  columns.setAttribute("aria-hidden", "true");
  columns.append(make("span", "Report"), make("span", "Period"));
  toolbar.append(filters, status);
  sheet.append(form, toolbar, columns, results, empty);
  root.append(heading, sheet);
  let generation = 0;
  const scopes = [["all", "All reports"], ["guided", "With guides"], ["current", "Current balances"]] as const;
  let scope = scopes.find(([key]) => saved["scope"] === key)?.[0] ?? "all";
  function filterRows(): void {
    let count = 0;
    for (const child of results.children) {
      const row = child as HTMLElement;
      row.hidden = scope !== "all" && row.dataset[scope] !== "true";
      if (!row.hidden) ++count;
    }
    for (const button of filters.querySelectorAll("button")) {
      button.setAttribute("aria-pressed", String(scope === button.dataset["scope"]));
    }
    const filtered = scope !== "all" || !!area.value || !!query.value;
    empty.hidden = count > 0;
    columns.hidden = count === 0;
    reset.hidden = !filtered;
    message.textContent = filtered ? "Try a different search or clear the filters." : "No reports are available for this company.";
    status.textContent = count + (count === 1 ? " report" : " reports");
  }
  for (const [key, label] of scopes) {
    const button = make("button", label);
    button.type = "button"; button.dataset["scope"] = key;
    button.addEventListener("click", () => { scope = key; filterRows(); });
    filters.append(button);
  }
  async function search(filter: string): Promise<void> {
    const request = ++generation;
    results.replaceChildren();
    empty.hidden = columns.hidden = filters.hidden = true;
    results.setAttribute("aria-busy", "true");
    status.textContent = "Searching…";
    const context = { allowed_company_ids: env.activeCompanyIds, lang: env.editorLocale.lang, tz: env.editorLocale.tz };
    try {
      const answer = obj(await env.rpc.call("reporting.report", "discover_reports", { query: query.value, area: filter, context }), "Report Center");
      if (request !== generation) return;
      const id = num(answer["company_id"], "company");
      const areas = strings(answer["areas"], "areas");
      // A bookmark can outlive access to the selected area. Re-query with the current permissions.
      if (filter && !areas.includes(filter)) return search("");
      area.replaceChildren(new Option("All business areas", ""), ...areas.map(name => new Option(name, name)));
      area.value = filter;
      const reports = arr(answer["reports"], "reports");
      const companyName = env.companies.find(entry => entry.id === id)?.name ?? String(id);
      company.replaceChildren(icon("building"), document.createTextNode(companyName));
      results.replaceChildren(...reports.map(row => result(env, id, row, periods)));
      filters.hidden = false;
      filterRows();
    } catch (error) {
      if (request === generation) {
        status.textContent = "Could not load reports. Try searching again.";
        throw error;
      }
    } finally {
      if (request === generation) results.removeAttribute("aria-busy");
    }
  }
  form.addEventListener("submit", event => { event.preventDefault(); env.run(() => search(area.value)); });
  area.addEventListener("change", () => env.run(() => search(area.value)));
  query.addEventListener("input", () => { if (!query.value) env.run(() => search(area.value)); });
  reset.addEventListener("click", () => {
    scope = "all"; query.value = ""; area.value = ""; query.focus();
    env.run(() => search(""));
  });
  await search(str(saved["area"] ?? "", "area"));
  env.host.append(root);
  return {
    captureState: () => ({ query: query.value, area: area.value, scope, periods: Object.fromEntries(periods) }),
    dispose: () => { ++generation; root.remove(); }
  };
}
