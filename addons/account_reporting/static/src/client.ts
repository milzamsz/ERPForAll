/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
import {
  el,
  registerClientAction,
  t,
  type ClientActionEnvironment,
} from "@erpforall/client";

type Plan = { id: number; name: string };
type Account = Plan & { code?: string; plan_id: number | [number, string] };
type Selection = {
  company: number;
  row: number;
  column: number;
  from: string;
  to: string;
  filters: [number, number][];
};
type Cell = { row: number; column: number; items: number; amount: string };
interface Summary {
  company_id: number;
  currency: string;
  currency_digits: number;
  labels: Record<string, string>;
  cells: Cell[];
  total: string;
  domain: unknown[];
}

export function drillDomain(
  summary: Summary,
  rowPlan: number,
  columnPlan: number,
  cell: Cell,
) {
  const domain = [...summary.domain];
  for (const [plan, account] of [
    [rowPlan, cell.row],
    [columnPlan, cell.column],
  ] as const) {
    if (plan > 0)
      domain.push(
        account
          ? [
              "dimension_ids",
              "any",
              [
                ["plan_id", "=", plan],
                ["account_id", "=", account],
              ],
            ]
          : ["dimension_ids", "not any", [["plan_id", "=", plan]]],
      );
  }
  return domain;
}
export function numberText(decimal: string, lang: string, digits: number) {
  const parts = /^(-?)(\d+)(?:\.(\d+))?$/.exec(decimal);
  if (!parts) throw new Error(t("Invalid monetary amount."));
  const locale = lang.replaceAll("_", "-");
  const fmt = new Intl.NumberFormat(locale);
  const fraction = (parts[3] ?? "").replace(/0+$/, "").padEnd(digits, "0");
  const separator =
    fmt.formatToParts(0.1).find((part) => part.type === "decimal")?.value ??
    ".";
  return (
    parts[1] +
    fmt.format(BigInt(parts[2]!)) +
    (fraction ? separator + fraction : "")
  );
}
function control<K extends keyof HTMLElementTagNameMap>(
  name: K,
  label: string,
) {
  const node = document.createElement(name);
  const wrapper = el("label", label);
  node.setAttribute("aria-label", label);
  wrapper.append(node);
  return { node, wrapper };
}
function button(label: string, click: () => void) {
  const node = el("button", label, "erp-button") as HTMLButtonElement;
  node.type = "button";
  node.addEventListener("click", click);
  return node;
}
function option(value: number, name: string) {
  const element = document.createElement("option");
  element.value = String(value);
  element.textContent = name;
  return element;
}
async function create(env: ClientActionEnvironment) {
  const company = env.currentCompanyId,
    open = env.openAction;
  if (!company || !open || !env.companies.some((item) => item.id === company) ||
      (env.activeCompanyIds && env.activeCompanyIds[0] !== company))
    throw new Error(t("Select a company to open dimension analysis."));
  const abort = new AbortController();
  const context = {
    allowed_company_ids: [company],
    lang: env.editorLocale.lang,
    tz: env.editorLocale.tz,
  };
  const host = el("section", undefined, "dimension-analysis");
  const title = el("h1", t("Dimension analysis"));
  const form = el("form", undefined, "dimension-analysis-controls");
  const row = control("select", t("Rows")),
    column = control("select", t("Columns"));
  const start = control("input", t("From")),
    end = control("input", t("Through"));
  start.node.type = end.node.type = "date";
  start.node.required = end.node.required = true;
  const today = new Intl.DateTimeFormat("en-CA", {
    timeZone: env.editorLocale.tz,
    year: "numeric",
    month: "2-digit",
    day: "2-digit",
  }).formatToParts(new Date());
  const part = (k: string) => today.find((x) => x.type === k)?.value ?? "";
  start.node.value = part("year") + "-" + part("month") + "-01";
  end.node.value = part("year") + "-" + part("month") + "-" + part("day");
  const filters = el("div", undefined, "dimension-analysis-filters");
  const filterList = new Map<number, { value: number; node: HTMLElement }>();
  const output = el("div", undefined, "dimension-analysis-output");
  const status = el("p", t("Loading dimensions…"));
  status.setAttribute("role", "status");
  let revision = 0;
  let displayed: Selection | undefined;
  const buttonApply = el(
    "button",
    t("Run analysis"),
    "erp-button erp-button-primary",
  ) as HTMLButtonElement;
  buttonApply.type = "submit";
  function stale() {
    ++revision;
    displayed = undefined;
    output.replaceChildren();
    status.textContent = t("Run analysis to show the selected dimensions.");
  }
  form.addEventListener("change", stale);
  form.addEventListener("submit", (e) => {
    e.preventDefault();
    env.run(run);
  });
  const filterMode = control("select", t("Filter dimension"));
  filterMode.node.append(option(0, t("Choose a dimension")));
  function removeFilter(id: number) {
    filterList.get(id)?.node.remove();
    filterList.delete(id);
    stale();
  }
  function addFilter(saved?: Account) {
    const plan = Number(filterMode.node.value);
    const desc = filterMode.node.selectedOptions[0]?.textContent ?? "";
    if (!plan || filterList.has(plan)) return;
    const block = el("div", undefined, "dimension-analysis-filter");
    const term = control("input", t("Find value") + " · " + desc);
    term.node.type = "search";
    const sel = control("select", desc);
    const item = { value: saved?.id ?? 0, node: block };
    filterList.set(plan, item);
    let gen = 0;
    const search = async () => {
      const version = ++gen;
      const text = term.node.value.trim();
      const domain: unknown[] = [
        ["plan_id", "=", plan],
        "|",
        ["company_id", "=", false],
        ["company_id", "=", company],
      ];
      if (text)
        domain.push("|", ["name", "ilike", text], ["code", "ilike", text]);
      const rows = (await env.rpc.call(
        "account.analytic.account",
        "search_read",
        {
          domain,
          fields: ["id", "code", "name"],
          order: "name, id",
          limit: 51,
          context: { ...context, active_test: false },
        },
        { signal: abort.signal },
      )) as { id: number; code?: string; name: string }[];
      if (version !== gen || abort.signal.aborted || !block.isConnected) return;
      const prior = sel.node.selectedOptions[0]?.textContent;
      sel.node.replaceChildren(option(0, t("Choose a value")));
      for (const r of rows.slice(0, 50))
        sel.node.append(option(r.id, (r.code ? r.code + " · " : "") + r.name));
      if (item.value && !rows.slice(0, 50).some((r) => r.id === item.value))
        sel.node.append(option(item.value, prior ?? String(item.value)));
      sel.node.value = String(item.value);
      hint.textContent =
        rows.length > 50 ? t("Refine your search to see more values.") : "";
    };
    const hint = el("small", "");
    const find = button(t("Search"), () => env.run(search));
    term.node.addEventListener("keydown", (event) => {
      if (event.key === "Enter") {
        event.preventDefault();
        env.run(search);
      }
    });
    sel.node.addEventListener("change", () => {
      item.value = Number(sel.node.value);
      stale();
    });
    block.append(
      term.wrapper,
      find,
      sel.wrapper,
      button(t("Remove filter"), () => removeFilter(plan)),
      hint,
    );
    filters.append(block);
    stale();
    if (saved) {
      sel.node.append(option(saved.id, (saved.code ? saved.code + " · " : "") + saved.name));
    } else {
      env.run(search);
    }
  }
  const bar = el("div", undefined, "dimension-analysis-filterbar");
  bar.append(filterMode.wrapper, button(t("Add filter"), () => addFilter()));
  form.append(
    row.wrapper,
    column.wrapper,
    start.wrapper,
    end.wrapper,
    buttonApply,
  );
  const controls = el("div", undefined, "dimension-analysis-parameters");
  controls.append(form, bar, filters);
  host.append(title, controls, status, output);
  env.host.replaceChildren(host);
  const plans: Plan[] = [];
  async function run() {
    const version = ++revision;
    displayed = undefined;
    output.replaceChildren();
    const r = Number(row.node.value),
      c = Number(column.node.value);
    if (!r || r === c) {
      status.textContent = t(
        "Choose different dimensions for rows and columns.",
      );
      return;
    }
    if (!form.reportValidity() || start.node.value > end.node.value) {
      status.textContent = t("Choose a valid date range.");
      return;
    }
    const chosen = [...filterList.values()].map((v) => v.value);
    if (chosen.includes(0)) {
      status.textContent = t("Choose a value for each filter.");
      return;
    }
    status.textContent = t("Calculating…");
    try {
      const data = (await env.rpc.call(
        "account.analytic.line",
        "analyse_dimensions",
        {
          row_plan: r,
          column_plan: c,
          filter_accounts: chosen,
          date_from: start.node.value,
          date_to: end.node.value,
          context,
        },
        { signal: abort.signal },
      )) as Summary;
      if (abort.signal.aborted || version !== revision) return;
      if (
        data.company_id !== company ||
        !Array.isArray(data.cells) ||
        !Array.isArray(data.domain)
      )
        throw new Error(t("Invalid dimension analysis response."));
      displayed = {
        company: data.company_id, row: r, column: c,
        from: start.node.value, to: end.node.value,
        filters: [...filterList].map(([plan, item]) => [plan, item.value]),
      };
      const money = (n: string) => numberText(n, env.editorLocale.lang, data.currency_digits);
      const name = (id: number) =>
        id ? (data.labels[String(id)] ?? String(id)) : t("Unassigned");
      const cellButton = (ce: Cell) => {
        const drill = button(money(ce.amount), () =>
          env.run(() =>
            open!({
              xmlId: "account.action_analytic_line",
              viewMode: "list",
              domain: drillDomain(data, r, c, ce),
              context: {},
            }),
          ),
        );
        drill.title = String(ce.items) + " " + t("analytic items");
        drill.setAttribute(
          "aria-label",
          [
            name(ce.row),
            ...(c ? [name(ce.column)] : []),
            money(ce.amount),
            drill.title,
          ].join(" · "),
        );
        drill.className = "dimension-analysis-drill";
        return drill;
      };
      status.textContent = data.cells.length
        ? ""
        : t("No analytic items match this period and these filters.");
      output.append(
        el(
          "p",
          t("Net amount") + " · " + money(data.total) + " " + data.currency,
          "dimension-analysis-total",
        ),
      );
      if (!data.cells.length) return;
      const sort = (a: number, b: number) =>
        name(a).localeCompare(
          name(b),
          env.editorLocale.lang.replaceAll("_", "-"),
        );
      const rows = [...new Set(data.cells.map((x) => x.row))].sort(sort),
        cols = [...new Set(data.cells.map((x) => x.column))].sort(sort);
      const table = el("table", undefined, "dimension-analysis-table");
      const head = table.createTHead().insertRow();
      function th(
        tr: HTMLTableRowElement,
        label: string,
        scope: "row" | "col",
      ) {
        const node = el("th", label);
        node.scope = scope;
        tr.append(node);
      }
      const rn = plans.find((p) => p.id === r)!.name,
        cn = plans.find((p) => p.id === c)?.name;
      th(head, rn, "col");
      if (rows.length * cols.length > 600 && c) {
        th(head, cn!, "col");
        th(head, data.currency, "col");
        for (const item of [...data.cells].sort(
          (a, b) => sort(a.row, b.row) || sort(a.column, b.column),
        )) {
          const tr = table.insertRow();
          th(tr, name(item.row), "row");
          tr.insertCell().textContent = name(item.column);
          tr.insertCell().append(cellButton(item));
        }
      } else {
        for (const col of cols) th(head, c ? name(col) : data.currency, "col");
        const map = new Map(data.cells.map((v) => [v.row + "," + v.column, v]));
        const body = table.createTBody();
        for (const row of rows) {
          const tr = body.insertRow();
          th(tr, name(row), "row");
          for (const col of cols) {
            const td = tr.insertCell(),
              v = map.get(row + "," + col);
            if (v) td.append(cellButton(v));
            else td.textContent = "—";
          }
        }
      }
      output.append(table);
    } catch (error) {
      if (!abort.signal.aborted && version === revision) {
        status.textContent = t("Could not calculate dimension analysis.");
        throw error;
      }
    }
  }
  async function restore(input: unknown) {
    const unavailable = () => new Error(t("The saved dimensions or filters are no longer available for this company."));
    const saved = input as Selection;
    const known = (id: number) => plans.some((plan) => plan.id === id);
    if (!saved || saved.company !== company || !known(saved.row) ||
        (saved.column !== 0 && !known(saved.column)) || saved.column === saved.row ||
        typeof saved.from !== "string" || typeof saved.to !== "string" ||
        !Array.isArray(saved.filters) || saved.filters.length > 64) throw unavailable();
    row.node.value = String(saved.row);
    column.node.value = String(saved.column);
    start.node.value = saved.from;
    end.node.value = saved.to;
    if (!start.node.value || !end.node.value || start.node.value > end.node.value) throw unavailable();
    if (!saved.filters.length) return;
    const selected = new Map<number, number>();
    for (const pair of saved.filters) {
      if (!Array.isArray(pair) || pair.length !== 2 || !known(pair[0]) || selected.has(pair[0]) ||
          !Number.isSafeInteger(pair[1]) || pair[1] < 1) throw unavailable();
      selected.set(pair[0], pair[1]);
    }
    // Resolve labels and membership again, even for accounts outside the first
    // page of the value picker. A missing filter must never widen the report.
    const accounts = await env.rpc.call("account.analytic.account", "search_read", {
      domain: [["id", "in", [...selected.values()]], "|", ["company_id", "=", false], ["company_id", "=", company]],
      fields: ["id", "code", "name", "plan_id"], limit: selected.size,
      context: { ...context, active_test: false },
    }, { signal: abort.signal }) as Account[];
    for (const [plan, id] of selected) {
      const account = accounts.find((item) => item.id === id);
      if (!account || (Array.isArray(account.plan_id) ? account.plan_id[0] : account.plan_id) !== plan) throw unavailable();
      filterMode.node.value = String(plan);
      addFilter(account);
    }
    filterMode.node.value = "0";
  }
  try {
    for (let offset = 0; ; offset += 100) {
      const rows = (await env.rpc.call(
        "account.analytic.plan",
        "search_read",
        {
          domain: [
            "|",
            ["company_id", "=", false],
            ["company_id", "=", company],
          ],
          fields: ["id", "name"],
          order: "name, id",
          offset,
          limit: 100,
          context,
        },
        { signal: abort.signal },
      )) as Plan[];
      plans.push(...rows);
      if (rows.length < 100) break;
    }
    column.node.append(option(0, t("No column dimension")));
    for (const p of plans) {
      row.node.append(option(p.id, p.name));
      column.node.append(option(p.id, p.name));
      filterMode.node.append(option(p.id, p.name));
    }
    if (env.restored != null) await restore(env.restored);
    else if (plans[1]) column.node.value = String(plans[1].id);
    if (plans.length) await run();
    else {
      status.textContent = t(
        "Create an analytic dimension in Accounting settings to run this report.",
      );
      buttonApply.disabled = true;
    }
  } catch (error) {
    abort.abort();
    throw error;
  }
  return {
    captureState: () => displayed,
    dispose() {
      abort.abort();
      host.remove();
    },
  };
}
registerClientAction("account_reporting.dimension_analysis", { create });
