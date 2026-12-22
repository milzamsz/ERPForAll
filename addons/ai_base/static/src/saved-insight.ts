/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
import { clientLanguage, icon, type ClientActionEnvironment, type ClientActionHandle } from "@erpforall/client";
import { assistantSession, readHistoryPolicy } from "./assistant-session.js";
import { renderBarChart, renderLineChart } from "./canvas/canvas-chart.js";
import { chartDetails, measureDisplay } from "./canvas/dashboard-metrics.js";
import { disposeSurfaceTree, renderSurface } from "./surface.js";
import { display, object, readPanel } from "./surface-data.js";

function element<K extends keyof HTMLElementTagNameMap>(tag: K, text?: string): HTMLElementTagNameMap[K] {
  const node = document.createElement(tag);
  if (text !== undefined) node.textContent = text;
  return node;
}
function openSource(env: ClientActionEnvironment, company: number, signal: AbortSignal, title: string, model: string, domain: unknown[]) {
  if (signal.aborted) return;
  env.run(() => env.open({ type: "ir.actions.act_window", name: title, res_model: model, views: [[false, "list"], [false, "form"]],
    domain, target: "current" }, { sourceCompanyId: company }));
}

/** A reusable layout can suggest a new request but cannot replay the author's action. */
async function startSavedWorkflow(env: ClientActionEnvironment, name: string, signal: AbortSignal) {
  const {currentCompanyId: company, csrfToken: token, userId} = env;
  const unavailable = () => new Error("Reopen AI Assistant in your current company.");
  if (!company || !token || !userId || !env.navigate) throw unavailable();
  const response = await fetch("/erp/ai/assistant/status", {
    credentials: "same-origin", redirect: "error", cache: "no-store", signal,
  });
  if (!response.ok || !response.headers.get("content-type")?.includes("application/json")) throw unavailable();
  const status = object(await response.json());
  if (signal.aborted) return;
  if (status["available"] !== true) throw unavailable();
  const history = object(status["history"]);
  const action = history["workspace_action_id"];
  if (typeof action !== "number" || !Number.isSafeInteger(action) || action <= 0) throw unavailable();
  const chat = assistantSession(env.rpc, company, token, {userId, history: readHistoryPolicy(history)});
  if (chat.busy) throw new Error("Wait for the current assistant request to finish.");
  const request = `Prepare a form for ${name}. Ask me for the target and details before making changes.`;
  const draft = chat.readDock().draft.trimEnd();
  chat.updateDock({mode:"expanded", draft: draft.endsWith(request) ? draft : [draft, request].filter(Boolean).join("\n")});
  await env.navigate({action:String(action)});
}

function panel(env: ClientActionEnvironment, query: Awaited<ReturnType<typeof readPanel>>, company: number, signal: AbortSignal) {
  const {definition: {title, model, domain, groupby: groups, aggregates: measures, limit, visualization},
    data: {series, total_groups: total, records: rows, formats}, labels} = query;
  const section = element("section"); section.className = "ai-insight-panel";
  section.append(element("h2", title));
  const source = element("button", query.source);
  source.type = "button"; source.className = "ai-workspace-reference"; source.title = "Open source records";
  const drillDown = (extra: unknown[]) => openSource(env, company, signal, title, model, [...domain, ...extra]);
  source.onclick = () => drillDown([]);
  const provenance = element("div"); provenance.className = "ai-insight-source";
  provenance.append(source);
  if (domain.length) {
    const details = element("details");
    details.append(element("summary", "Filters"), element("code", JSON.stringify(domain)));
    provenance.append(details);
  }
  section.append(provenance);
  if (!rows.length) { section.append(element("p", "No matching records.")); return section; }
  const table = element("table"); table.setAttribute("aria-label", title);
  const head = table.createTHead().insertRow();
  const axis = groups[0];
  if (!axis) {
    const column = element("th", "Scope"); column.scope = "col"; head.append(column);
  }
  for (const key of [...groups, ...measures]) {
    const label = labels[key];
    if (typeof label !== "string") throw new Error("Report column label is missing.");
    const th = element("th", label); th.scope = "col"; head.append(th);
  }
  const body = table.createTBody();
  const lang = env.editorLocale?.lang ?? clientLanguage();
  const amount = measureDisplay(formats, lang);
  const cell = (row: Record<string, unknown>, key: string) => formats && Object.hasOwn(formats, key)
    ? amount(row, key) : display(row[key], lang);
  for (const row of rows) {
    const tr = body.insertRow();
    const extra = row["__extra_domain"];
    if (!Array.isArray(extra)) throw new Error("This result has no source domain.");
    const groupLabel = axis ? cell(row, axis) : "All matching records";
    const group = element("button", groupLabel); group.type = "button"; group.className = "ai-workspace-reference";
    group.onclick = () => drillDown(extra);
    const heading = element("th"); heading.scope = "row"; heading.append(group); tr.append(heading);
    for (const key of [...groups.slice(1), ...measures]) {
      tr.insertCell().textContent = cell(row, key);
    }
  }
  if (visualization !== "table" && series.length) {
    const chart = visualization === "line" ? renderLineChart : renderBarChart;
    section.append(chart({title: `${title} · ${String(labels[measures[0]!] ?? measures[0])}`,
      series: chartDetails(series, query.data, lang), lang}));
  }
  const region = element("div"); region.className = "ai-insight-table"; region.append(table); section.append(region);
  if (typeof total === "number" && rows.length < total) section.append(element("p", `Showing ${rows.length} of ${total} groups.`));
  if (total === null) section.append(element("p", `Showing the first ${limit} ${limit === 1 ? "group" : "groups"}.`));
  return section;
}

/** Open under the reader's authenticated session and revalidate every time the data is refreshed. */
export async function savedInsight(env: ClientActionEnvironment): Promise<ClientActionHandle> {
  const id = env.action.params["insight"], company = env.currentCompanyId;
  if (typeof id !== "number" || !Number.isSafeInteger(id) || id < 1 || !company) throw new Error("Select a saved insight in your current company.");
  const root = element("section"); root.className = "ai-insight";
  const head = element("header"); const title = element("h1", env.action.name);
  const refresh = element("button"); refresh.type = "button"; refresh.className = "erp-button";
  refresh.setAttribute("aria-label", "Refresh insight"); refresh.append(icon("refresh-cw"), document.createTextNode("Refresh"));
  head.append(title, refresh);
  const contents = element("div"); contents.className = "ai-insight-grid"; root.append(head, contents); env.host.append(root);
  let active: AbortController | undefined;
  async function load() {
    active?.abort();
    const controller = new AbortController(); active = controller; const { signal } = controller;
    disposeSurfaceTree(contents);
    refresh.disabled = true; contents.replaceChildren(); contents.setAttribute("aria-busy", "true");
    try {
      const def = object(await env.rpc.call("ai.insight", "erp_analysis_queries", { ids: [id], context: { allowed_company_ids: [company] } }, { signal }));
      if (signal.aborted) return;
      if (typeof def["name"] !== "string" || !Array.isArray(def["panels"]) || (!def["surface"] && !def["panels"].length) || def["panels"].length > 8) throw new Error("Invalid saved dashboard.");
      title.textContent = def["name"];
      const panels = await Promise.all(def["panels"].map(raw => readPanel(env.rpc, raw, company!, signal)));
      if (signal.aborted) return;
      if (def["surface"] !== undefined) {
        const surface = {...object(def["surface"]), panels: panels.map(p => p.definition)};
        contents.replaceChildren(renderSurface({title: def["name"], definition: JSON.stringify({surface}), data: panels.map(p => p.data)}, {
          rpc: env.rpc, company: company!, run: env.run, open: env.open, token: env.csrfToken,
          openSource: (title, model, domain) => openSource(env, company!, signal, title, model, domain),
          startWorkflow: name => env.run(() => startSavedWorkflow(env, name, signal)),
        }));
      } else {
        contents.replaceChildren(...panels.map(p => panel(env, p, company!, signal)));
      }
    } catch (error) {
      if (!signal.aborted) {
        const failure = element("p", error instanceof Error ? error.message : "Unable to load the report.");
        failure.setAttribute("role", "alert"); contents.replaceChildren(failure);
      }
    } finally {
      if (!signal.aborted) { refresh.disabled = false; contents.removeAttribute("aria-busy"); }
    }
  }
  refresh.onclick = () => { void load(); };
  await load();
  return { dispose() { active?.abort(); disposeSurfaceTree(contents); root.remove(); } };
}
