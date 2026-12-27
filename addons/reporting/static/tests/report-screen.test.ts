/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
import { afterEach, expect, test, vi } from "vitest";
import { screenActions } from "../../../web/static/src/client/screen-actions.js";
import { ReportScreen } from "../src/report-screen.js";
import { auditComponent } from "../../../../web/testing/axe.js";
import { cell, groupId, lineId, linesAnswer, optionsAnswer, REPORT, rig, settle, wireFilters, wireLine, wireOptions, type Rig } from "./support.js";

const root = lineId("PARTNERS");
const belgium = groupId(root, "country_id", "res.country", 1), france = groupId(root, "country_id", "res.country", 2);
const top = (over: Record<string, unknown> = {}): Record<string, unknown> => wireLine(root, "Contacts", { unfoldable: true, caret: [], cells: [cell("9")], ...over });
const country = (id: string, name: string, count: string): Record<string, unknown> => wireLine(id, name, { kind: "detail", cells: [cell(count)], caret: ["open"] });

let current: Rig | undefined;
let screen: ReportScreen | undefined;
afterEach(() => { screen?.dispose(); current?.dispose(); screen = current = undefined; vi.restoreAllMocks(); });

function mount(handlers: Parameters<typeof rig>[0], params?: Record<string, unknown>, restored?: unknown): Rig {
  current = rig(handlers, params, restored);
  screen = new ReportScreen(current.env);
  return current;
}
const rows = (r: Rig): HTMLElement[] => [...r.env.host.querySelectorAll<HTMLElement>("tr.report-line")];
const names = (r: Rig): string[] => rows(r).map(row => row.querySelector(".report-label")?.textContent ?? row.textContent ?? "");
const standard = (extra: Parameters<typeof rig>[0] = {}): Parameters<typeof rig>[0] => ({
  erp_report_options: () => optionsAnswer(),
  erp_report_lines: () => linesAnswer([top()]),
  erp_report_expand: () => ({ lines: [country(belgium, "Belgium", "4"), country(france, "France", "5")], computed_at: "t" }),
  ...extra
});
const click = (node: Element | null | undefined): void => { if (!node) throw new Error("nothing to click"); node.dispatchEvent(new MouseEvent("click", { bubbles: true })); };

/// (partial: the screen asks for the options of its report first, with no previous options, then for the lines of what came back)
test("the first opening asks for options, then lines, and shows the table", async () => {
  const r = mount(standard());
  expect(r.env.host.querySelector(".report-skeleton")).not.toBeNull();
  await settle();
  expect(r.calls.map(c => c.method)).toEqual(["erp_report_options", "erp_report_lines"]);
  expect(r.calls[0]?.args).toEqual({ report: REPORT, previous: false });
  expect(r.calls[1]?.args).toEqual({ options: wireOptions() });
  expect(names(r)).toEqual(["Contacts"]);
  expect(rows(r)[0]?.querySelector(".report-cell")?.textContent).toBe("9");
  expect(r.env.host.querySelector("table")?.getAttribute("role")).toBe("treegrid");
  expect(r.env.host.querySelector(".report-status")?.textContent).toContain("Computed Nov 19, 2026");
  expect(r.env.host.querySelector(".report-note")?.getAttribute("title")).toBe("2026-11-19 10:00:00 UTC");
  expect(r.env.host.querySelector(".report-name-head")?.textContent).toBe("Contacts by Country");
});

test("saved companies must remain available both in the shell and when resolving report options", async () => {
  const saved = { options: wireOptions({ companies: [1, 2] }) };
  current = rig(standard(), { report: REPORT }, saved);
  screen = new ReportScreen({ ...current.env, activeCompanyIds: [1] });
  await settle();
  expect(current.calls).toHaveLength(0);
  expect(current.env.host.textContent).toContain("saved report companies");
  screen.dispose(); current.dispose();

  const changed = mount(standard({ erp_report_options: () => optionsAnswer(wireOptions({ companies: [1] })) }), { report: REPORT }, saved);
  await settle();
  expect(changed.calls.map(c => c.method)).toEqual(["erp_report_options"]);
  expect(changed.env.host.textContent).toContain("saved report companies");
});

test("report reads and company choices follow the shell selection", async () => {
  const options = wireOptions({ companies: [2] });
  current = rig(standard({ erp_report_options: () => optionsAnswer(options), erp_report_lines: () => linesAnswer([top()], options) }));
  screen = new ReportScreen({ ...current.env, activeCompanyIds: [2] });
  await settle();
  expect(current.calls.map(call => call.args["context"])).toEqual(Array(2).fill({ allowed_company_ids: [2], lang: "en_US", tz: "UTC" }));
  expect(current.env.host.querySelector(".report-company")?.textContent).toBe("Beta");
  expect(current.env.host.querySelector('[data-filter="companies"]')).toBeNull();
  current.postFile.mockRejectedValue(new Error("stop after inspecting the export request"));
  click(current.env.host.querySelector("[data-action=pdf]")); await settle();
  expect(current.postFile.mock.calls[0]?.[1]).toEqual({ report: REPORT, options, format: "pdf", context: { allowed_company_ids: [2], lang: "en_US", tz: "UTC" } });
});

test("a click on a line's name unfolds it and a second one folds it", async () => {
  const r = mount(standard());
  await settle();
  click(rows(r)[0]?.querySelector(".report-label"));
  await settle();
  expect(names(r)).toEqual(["Contacts", "Belgium", "France"]);
  click(rows(r)[0]?.querySelector(".report-name"));
  await settle();
  expect(names(r)).toEqual(["Contacts"]);
  expect(r.calls.filter(c => c.method === "erp_report_expand")).toHaveLength(1);
});

test("amounts show their currency once it is read, dates the user's format, and tone and sign are marked", async () => {
  const columns = [["Due date", "due", "date"], ["Debit", "debit", "monetary"], ["Balance", "balance", "monetary"]].map(([name, label, kind]) => ({ group: 0, name, label, kind, sortable: false }));
  const money = (value: string, currency: number): Record<string, unknown> => ({ ...cell(value, "monetary", 2), currency });
  const item = wireLine(root, "INV/0001", { cells: [{ ...cell("2026-11-05", "date"), tone: "danger" }, money("1250.00", 3), money("-40.50", 4)] });
  const asked: unknown[] = [];
  const r = mount(standard({
    erp_report_lines: () => linesAnswer([item], wireOptions({ columns })),
    "res.currency.web_read": args => { asked.push(args); return [{ id: 3, symbol: "$", position: "before" }, { id: 4, symbol: "kr", position: "after" }]; }
  }));
  await settle();
  const cells = [...rows(r)[0]!.querySelectorAll<HTMLElement>(".report-cell")];
  expect(cells.map(c => c.textContent)).toEqual(["11/05/2026", "$\u00a01,250.00", "-40.50\u00a0kr"]);
  expect(cells.map(c => c.classList.contains("report-tone-danger"))).toEqual([true, false, false]);
  expect(cells.map(c => c.classList.contains("report-negative"))).toEqual([false, false, true]);
  expect([...r.env.host.querySelectorAll(".report-col")].map(th => th.className)).toEqual(["report-col report-col-date", "report-col report-col-monetary", "report-col report-col-monetary"]);
  expect(asked).toEqual([{ ids: [3, 4], specification: { symbol: {}, position: {} } }]);
});

test("a refused currency read leaves the bare amounts and says so once", async () => {
  const columns = [{ group: 0, name: "Debit", label: "debit", kind: "monetary", sortable: false }];
  const r = mount(standard({
    erp_report_lines: () => linesAnswer([wireLine(root, "INV/0001", { cells: [{ ...cell("1250.00", "monetary", 2), currency: 3 }] })], wireOptions({ columns })),
    "res.currency.web_read": () => { throw new Error("No access to currencies."); }
  }));
  await settle();
  click(r.env.host.querySelector("[data-action=refresh]"));
  await settle();
  expect(rows(r)[0]?.querySelector(".report-cell")?.textContent).toBe("1,250.00");
  expect(r.notice.mock.calls).toEqual([["Currency symbols are not shown: No access to currencies."]]);
});

/// (partial: one period row above the column row when comparison gives several column groups, the main period sorts)
test("comparison column groups get a period row and only the main period sorts", async () => {
  const options = wireOptions({
    column_groups: [{ from: "2026-01-01", to: "2026-12-31" }, { from: "2025-01-01", to: "2025-12-31" }],
    columns: [{ group: 0, name: "Contacts", label: "count", kind: "integer", sortable: true }, { group: 1, name: "Contacts", label: "count", kind: "integer", sortable: true }]
  });
  const r = mount(standard({ erp_report_options: () => optionsAnswer(options), erp_report_lines: () => linesAnswer([top({ cells: [cell("9"), cell("7")] })], options) }));
  await settle();
  expect(r.env.host.querySelectorAll(".report-period")).toHaveLength(2);
  expect(r.env.host.querySelectorAll(".report-sort")).toHaveLength(1);
  expect(r.env.host.querySelectorAll("tbody .report-cell")).toHaveLength(2);
});

test("an empty answer says so and a failed one shows the server's message with Retry", async () => {
  let fail = true;
  const r = mount(standard({ erp_report_lines: () => { if (fail) throw new Error("Access denied to res.partner."); return linesAnswer([]); } }));
  await settle();
  expect(r.env.host.querySelectorAll("[role=alert]")).toHaveLength(1);
  expect(r.env.host.querySelector("[role=alert]")?.textContent).toBe("Access denied to res.partner.");
  expect([...r.env.host.querySelectorAll("button")].filter(b => b.textContent === "Retry")).toHaveLength(1);
  fail = false;
  click([...r.env.host.querySelectorAll("button")].find(b => b.textContent === "Retry"));
  await settle();
  expect(r.env.host.querySelector(".report-empty")?.textContent).toBe("No data for these filters");
});

test("Refresh retries a first load that failed", async () => {
  let fail = true;
  const r = mount(standard({ erp_report_lines: () => { if (fail) throw new Error("The server is busy."); return linesAnswer([top()]); } }));
  await settle();
  expect(r.env.host.querySelector("[role=alert]")?.textContent).toBe("The server is busy.");
  fail = false;
  click(r.env.host.querySelector("[data-action=refresh]"));
  await settle();
  expect(names(r)).toEqual(["Contacts"]);
});

test("a current stock position has no historical period picker", async () => {
  const r = mount(standard({ erp_report_options: () => optionsAnswer(wireOptions(), wireFilters({
    date_mode: "single", current_only: true, comparison: false
  })) }));
  await settle();
  expect(names(r)).toEqual(["Contacts"]);
  expect(r.env.host.querySelector("[data-filter=date]")).toBeNull();
  expect(r.env.host.querySelector("[data-filter=comparison]")).toBeNull();
});

test("refreshing current stock resolves Today again after the session date changes", async () => {
  const date = { mode: "single", preset: "today", from: null, to: "2026-11-19" };
  const options = wireOptions({ date });
  let today = "2026-11-20"; // midnight between options and the initial lines request
  const r = mount(standard({
    erp_report_options: () => optionsAnswer(options, wireFilters({ current_only: true, date_mode: "single" })),
    erp_report_lines: args => {
      const sent = (args["options"] as Record<string, unknown>)["date"] as typeof date;
      if (sent.to && sent.to !== today) throw new Error("Historical stock dates are not supported.");
      return linesAnswer([top()], wireOptions({ date: { ...date, to: today } }));
    },
  }));
  await settle();
  expect(screen!.captureState()).toMatchObject({ options: { date: { to: today } } });
  today = "2026-11-21";
  click(r.env.host.querySelector("[data-action=refresh]")); await settle();
  expect(screen!.captureState()).toMatchObject({ options: { date: { to: today } } });
  expect(r.env.host.querySelector(".report-error")).toBeNull();
});

/// (partial: a click unfolds through erp_report_expand at offset 0 and the children appear below the line)
test("unfolding loads the children once and ignores a second request while loading", async () => {
  let release: (() => void) | undefined;
  const r = mount(standard({ erp_report_expand: () => new Promise(resolve => { release = () => resolve({ lines: [country(belgium, "Belgium", "4")], computed_at: "t" }); }) }));
  await settle();
  click(rows(r)[0]?.querySelector(".report-toggle"));
  await settle();
  expect(rows(r)[0]?.getAttribute("aria-busy")).toBe("true");
  rows(r)[0]!.dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowRight", bubbles: true, cancelable: true }));
  await settle();
  expect(r.calls.filter(c => c.method === "erp_report_expand")).toHaveLength(1);
  release?.();
  await settle();
  expect(names(r)).toEqual(["Contacts", "Belgium"]);
  expect(r.calls.find(c => c.method === "erp_report_expand")?.args).toEqual({ options: wireOptions(), line_id: root, offset: 0 });
  expect(rows(r)[0]?.getAttribute("aria-expanded")).toBe("true");
  expect(rows(r)[1]?.getAttribute("aria-level")).toBe("2");
});

/// (partial: folding is local, no request)
/// (partial: unfolded lines travel in the options of the next request, folded ones do not)
test("folding is local; the next request carries only the lines still unfolded", async () => {
  const r = mount(standard({ erp_report_lines: args => {
    const options = args["options"] as Record<string, unknown>, open = (options["unfolded"] as string[]).includes(root);
    return linesAnswer(open ? [top({ unfolded: true }), country(belgium, "Belgium", "4")] : [top()], options);
  } }));
  await settle();
  click(rows(r)[0]?.querySelector(".report-toggle"));
  await settle();
  expect(names(r)).toEqual(["Contacts", "Belgium", "France"]);
  const before = r.calls.length;
  click(rows(r)[0]?.querySelector(".report-toggle"));
  expect(names(r)).toEqual(["Contacts"]);
  expect(r.calls).toHaveLength(before);
  click(r.env.host.querySelector("[data-action=refresh]"));
  await settle();
  expect(r.calls.at(-1)?.args).toEqual({ options: wireOptions({ unfolded: [] }) });
  click(rows(r)[0]?.querySelector(".report-toggle"));
  await settle();
  const search = r.env.host.querySelector<HTMLInputElement>("input[name=search]")!;
  search.value = "bel";
  search.form?.dispatchEvent(new Event("submit", { cancelable: true }));
  await settle();
  expect(screen!.captureState()).toMatchObject({ options: { unfolded: [root], search: "bel" } });
});

/// (partial: Show more fetches the parent's next page at the row's own offset)
test("load more asks for the next page of the parent at the offset the row names", async () => {
  const more = wireLine(`${root}|more~~`, "More", { kind: "more", remaining: 3, next_offset: 2 });
  const r = mount(standard({
    erp_report_lines: () => linesAnswer([top({ unfolded: true }), country(belgium, "Belgium", "4"), country(france, "France", "5"), more]),
    erp_report_expand: () => ({ lines: [country(groupId(root, "country_id", "res.country", 3), "Italy", "6")], computed_at: "t" })
  }));
  await settle();
  expect(r.env.host.querySelector(".report-more")?.textContent).toBe("Show more (3 remaining)");
  click(r.env.host.querySelector(".report-more"));
  await settle();
  expect(r.calls.find(c => c.method === "erp_report_expand")?.args).toEqual({ options: wireOptions(), line_id: root, offset: 2 });
  expect(names(r)).toEqual(["Contacts", "Belgium", "France", "Italy"]);
  const count = r.calls.length;
  const search = r.env.host.querySelector<HTMLInputElement>("input[name=search]")!;
  search.value = "ital"; search.form!.dispatchEvent(new Event("submit", { cancelable: true }));
  await settle();
  expect(names(r)).toEqual(["Contacts", "Italy"]);
  expect(r.calls).toHaveLength(count);
  expect(r.env.host.querySelector(".report-more")).toBeNull();
});

test("loaded pages travel to export and breadcrumbs, and folding drops them", async () => {
  const options = wireOptions({ unfolded: [root], loaded_pages: {} });
  const more = wireLine(`${root}|more~~`, "More", { kind: "more", remaining: 1, next_offset: 2 });
  const r = mount(standard({
    erp_report_options: () => optionsAnswer(options),
    erp_report_lines: args => {
      const requested = args["options"] as typeof options;
      const tail = (requested["loaded_pages"] as Record<string, number>)[root] ? country(france, "France", "5") : more;
      return linesAnswer([top({ unfolded: true }), country(belgium, "Belgium", "4"), tail], requested);
    },
  }));
  await settle();
  click(r.env.host.querySelector(".report-more")); await settle();
  expect(screen!.captureState()).toMatchObject({ options: { loaded_pages: { [root]: 1 } } });
  r.postFile.mockRejectedValue(new Error("stop after inspecting the export request"));
  click(r.env.host.querySelector("[data-action=xlsx]")); await settle();
  expect(r.postFile.mock.calls[0]?.[1]).toMatchObject({ format: "xlsx", options: { loaded_pages: { [root]: 1 } } });
  expect(r.env.host.querySelector<HTMLButtonElement>("[data-action=xlsx-all]")?.hidden).toBe(true);
  click(rows(r)[0]?.querySelector(".report-toggle"));
  expect((screen!.captureState() as { options: Record<string, unknown> }).options["loaded_pages"]).toEqual({});
});

test("a refused extra page keeps the last admitted tree and breadcrumb options", async () => {
  const other = lineId("OTHER");
  const accepted = wireOptions({ unfolded: [other, root], loaded_pages: { [other]: 1 } });
  const more = wireLine(`${root}|more~~`, "More", { kind: "more", remaining: 1, next_offset: 2 });
  const r = mount(standard({
    erp_report_options: () => optionsAnswer(accepted),
    erp_report_lines: args => {
      const requested = args["options"] as typeof accepted;
      if ((requested["loaded_pages"] as Record<string, number>)[root]) throw new Error("reporting.max_screen_lines exceeded");
      return linesAnswer([wireLine(other, "Other", { unfolded: true }), top({ unfolded: true }), more], requested);
    },
  }));
  await settle();
  const before = names(r);
  click(r.env.host.querySelector(".report-more")); await settle();
  expect(r.env.host.querySelector(".report-error")?.textContent).toContain("reporting.max_screen_lines");
  expect(names(r)).toEqual(before);
  expect(screen!.captureState()).toMatchObject({ options: { loaded_pages: { [other]: 1 } } });
  expect(r.calls.some(call => call.method === "erp_report_expand")).toBe(false);
});

/// (partial: a header click sends the order and the answer's order marks the header)
test("sorting sends the order and the header shows it", async () => {
  const r = mount(standard({ erp_report_lines: args => linesAnswer([top()], args["options"] as Record<string, unknown>) }));
  await settle();
  click(r.env.host.querySelector(".report-sort"));
  await settle();
  expect(r.calls.at(-1)?.args).toEqual({ options: wireOptions({ order: { column: "count", direction: "desc" } }) });
  expect(r.env.host.querySelector(".report-col")?.getAttribute("aria-sort")).toBe("descending");
  click(r.env.host.querySelector(".report-sort"));
  await settle();
  expect(r.env.host.querySelector(".report-col")?.getAttribute("aria-sort")).toBe("ascending");
});

/// (partial: a preset in the menu sends the preset and the report's date mode)
test("a date preset is sent with the report's date mode", async () => {
  const r = mount(standard());
  await settle();
  click(r.env.host.querySelector("[data-filter=date] .report-filter-button"));
  const picker = r.env.host.querySelector<HTMLSelectElement>("select[name=preset]")!;
  expect([...picker.options].map(o => o.value)).not.toContain("today");
  picker.value = "last_month";
  picker.dispatchEvent(new Event("change", { bubbles: true }));
  await settle();
  expect(r.calls.at(-1)?.args).toEqual({ options: wireOptions({ date: { mode: "range", preset: "last_month", from: null, to: null } }) });
});

/// (partial: historical open-item selection is scoped to providers that support it)
test("open-item selection at period end preserves provider scope when enabled and cleared", async () => {
  const defaults = wireOptions({ provider: { epoch: "scope-1", unreconciled: false } });
  const filters = wireFilters({ provider: "account_reporting.partner_ledger", unfold_all: false, hide_zero: "never" });
  const r = mount(standard({
    erp_report_options: args => optionsAnswer((args["previous"] || defaults) as Record<string, unknown>, filters),
    erp_report_lines: args => linesAnswer([top()], args["options"] as Record<string, unknown>),
  }));
  await settle();
  for (const enabled of [true, false]) {
    click(r.env.host.querySelector("[data-filter=options] .report-filter-button"));
    const input = r.env.host.querySelector<HTMLInputElement>('input[name="unreconciled"]');
    expect(input?.labels?.[0]?.textContent).toBe("Unreconciled at period end");
    expect(input?.checked).toBe(!enabled);
    input!.click();
    await settle();
    expect(r.calls.at(-1)).toMatchObject({ method: "erp_report_lines", args: { options: {
      provider: { epoch: "scope-1", unreconciled: enabled }
    } } });
    expect(screen!.captureState()).toMatchObject({ options: { provider: { unreconciled: enabled } } });
  }
});

test("reports without an open-item provider option omit the reconciliation control", async () => {
  const r = mount(standard());
  await settle();
  expect(r.env.host.querySelector('input[name="unreconciled"]')).toBeNull();
});

test.each(["open", true])("keeps another provider's reconciliation options private", async unreconciled => {
  const options = wireOptions({ provider: { unreconciled } });
  const filters = wireFilters({ provider: "thirdparty.other", unfold_all: false, hide_zero: "never" });
  const r = mount(standard({
    erp_report_options: () => optionsAnswer(options, filters),
    erp_report_lines: () => linesAnswer([top()], options)
  }));
  await settle();
  expect(r.env.host.querySelector(".report-table")).not.toBeNull();
  expect(r.env.host.querySelector("[data-filter=options]")).toBeNull();
});

test("invalid Partner Ledger line options show Retry and recover", async () => {
  let malformed = true;
  const options = wireOptions({ provider: { unreconciled: false } });
  const filters = wireFilters({ provider: "account_reporting.partner_ledger" });
  const r = mount(standard({
    erp_report_options: () => optionsAnswer(options, filters),
    erp_report_lines: () => linesAnswer([top()], malformed ? wireOptions({ provider: { unreconciled: "open" } }) : options)
  }));
  await settle();
  expect(r.env.host.querySelector("[role=alert]")?.textContent).toContain("unreconciled");
  malformed = false;
  click([...r.env.host.querySelectorAll("button")].find(b => b.textContent === "Retry"));
  await settle();
  expect(r.env.host.querySelector(".report-table")).not.toBeNull();
  expect(r.env.host.querySelector("[role=alert]")).toBeNull();
});

test("ledger date changes and Refresh renew scoped options before fetching lines", async () => {
  let epoch = 0;
  const r = mount(standard({
    erp_report_options: args => {
      const previous = args["previous"] || wireOptions();
      return optionsAnswer({ ...previous as Record<string, unknown>, provider: { epoch: String(++epoch) } });
    },
    erp_report_lines: args => {
      const options = args["options"] as Record<string, unknown>;
      if ((options["provider"] as Record<string, unknown>)["epoch"] !== String(epoch)) throw new Error("Ledger options expired");
      return linesAnswer([top()], options);
    }
  }));
  await settle();
  click(r.env.host.querySelector("[data-filter=date] .report-filter-button"));
  const picker = r.env.host.querySelector<HTMLSelectElement>("select[name=preset]")!;
  picker.value = "last_month"; picker.dispatchEvent(new Event("change", { bubbles: true }));
  await settle();
  expect(r.calls.slice(-2).map(c => c.method)).toEqual(["erp_report_options", "erp_report_lines"]);
  expect(screen!.captureState()).toMatchObject({ options: { provider: { epoch: "2" }, date: { preset: "last_month" } } });
  epoch++;
  click(r.env.host.querySelector("[data-action=refresh]")); await settle();
  expect(screen!.captureState()).toMatchObject({ options: { provider: { epoch: "4" } } });
  expect(r.env.host.querySelector(".report-error")).toBeNull();
});

test("Retry after the ledger changed renews its options and unfolds the account that was asked for", async () => {
  let epoch = 1;
  const r = mount(standard({
    erp_report_options: args => optionsAnswer({ ...(args["previous"] || wireOptions({ unfolded: [], loaded_pages: {} })) as Record<string, unknown>, provider: { epoch: String(epoch) } }),
    erp_report_lines: args => {
      const options = args["options"] as Record<string, unknown>;
      if ((options["provider"] as Record<string, unknown>)["epoch"] !== String(epoch)) throw new Error("The ledger source or access changed.");
      const open = (options["unfolded"] as string[]).includes(root);
      return linesAnswer(open ? [top({ unfolded: true }), country(belgium, "Belgium", "4")] : [top()], options);
    }
  }));
  await settle();
  epoch++;
  click(rows(r)[0]?.querySelector(".report-toggle")); await settle();
  expect(r.env.host.querySelector(".report-error")?.textContent).toContain("The ledger source or access changed.");
  click([...r.env.host.querySelectorAll(".report-status button")].find(node => node.textContent === "Retry")); await settle();
  expect(r.env.host.querySelector(".report-error")).toBeNull();
  expect(names(r)).toEqual(["Contacts", "Belgium"]);
  expect(r.calls.at(-1)).toMatchObject({ method: "erp_report_lines", args: { options: { provider: { epoch: "2" }, unfolded: [root] } } });
});

/// (partial: single-date reports offer Today)
test("a single-date report offers Today", async () => {
  const single = wireOptions({ date: { mode: "single", preset: "today", from: null, to: "2026-11-19" }, column_groups: [{ from: null, to: "2026-11-19" }] });
  const r = mount(standard({ erp_report_options: () => optionsAnswer(single, wireFilters({ date_mode: "single" })), erp_report_lines: () => linesAnswer([top()], single) }));
  await settle();
  click(r.env.host.querySelector("[data-filter=date] .report-filter-button"));
  const picker = r.env.host.querySelector<HTMLSelectElement>("select[name=preset]")!;
  expect([...picker.options].map(o => o.value)).toContain("today");
  expect(picker.value).toBe("today");
});

/// (partial: a custom range typed in the user's date format is sent as year-month-day with the custom preset)
test("a custom range is typed in the user's format and sent as ISO dates", async () => {
  const r = mount(standard());
  await settle();
  click(r.env.host.querySelector("[data-filter=date] .report-filter-button"));
  const picker = r.env.host.querySelector<HTMLSelectElement>("select[name=preset]")!;
  picker.value = "custom"; picker.dispatchEvent(new Event("change", { bubbles: true }));
  expect(r.env.host.querySelector<HTMLElement>("[data-filter=date] .report-custom")?.hidden).toBe(false);
  const [from, to] = [...r.env.host.querySelectorAll<HTMLInputElement>("[data-filter=date] .report-custom input[type=text], [data-filter=date] .report-custom input:not([type])")];
  from!.value = "01/05/2026"; from!.dispatchEvent(new Event("change", { bubbles: true }));
  to!.value = "01/20/2026"; to!.dispatchEvent(new Event("change", { bubbles: true }));
  await settle();
  expect(r.calls.at(-1)?.args).toEqual({ options: wireOptions({ date: { mode: "range", preset: "custom", from: "2026-01-05", to: "2026-01-20" } }) });
});

/// (partial: with the oldest period first the newest, last group is the one that sorts)
test("with the oldest period first, the last column group is the sortable main period", async () => {
  const options = wireOptions({
    comparison: { mode: "previous_period", periods: 1, order: "ascending", from: null, to: null },
    column_groups: [{ from: "2025-01-01", to: "2025-12-31" }, { from: "2026-01-01", to: "2026-12-31" }],
    columns: [{ group: 0, name: "Contacts", label: "count", kind: "integer", sortable: true }, { group: 1, name: "Contacts", label: "count", kind: "integer", sortable: true }]
  });
  const r = mount(standard({ erp_report_options: () => optionsAnswer(options), erp_report_lines: () => linesAnswer([top({ cells: [cell("7"), cell("9")] })], options) }));
  await settle();
  const heads = [...r.env.host.querySelectorAll("thead tr[data-names] th.report-col")];
  expect(heads.map(h => h.querySelector(".report-sort") !== null)).toEqual([false, true]);
  const actions = rows(r)[0]?.querySelector(".report-caret");
  expect(actions?.getAttribute("aria-label")).toMatch(/^Actions of .+/);
  expect(actions?.childElementCount).toBe(0);
  click(actions);
  click([...r.env.host.querySelectorAll("[role=menuitem]")].find(item => item.textContent === "Records behind Contacts"));
  await settle();
  expect(r.calls.at(-1)?.args["target"]).toEqual({ cell: 1 });
});

/// (partial: with totals below, an unfold reloads the tree so the server adds the total row)
test("with totals below, unfolding reloads the tree with the line unfolded", async () => {
  const r = mount(standard({ erp_report_options: () => optionsAnswer(wireOptions(), wireFilters({ totals_below: true })) }));
  await settle();
  click(rows(r)[0]?.querySelector(".report-toggle"));
  await settle();
  expect(r.calls.some(call => call.method === "erp_report_expand")).toBe(false);
  expect(r.calls.at(-1)).toEqual({ method: "erp_report_lines", args: { options: wireOptions({ unfolded: [root] }) } });
});

/// (partial: the comparison menu sends mode, periods and order)
test("a comparison is sent as mode, periods and order", async () => {
  const r = mount(standard());
  await settle();
  click(r.env.host.querySelector("[data-filter=comparison] .report-filter-button"));
  const mode = r.env.host.querySelector<HTMLSelectElement>("select[name=comparison_mode]")!;
  mode.value = "previous_period"; mode.dispatchEvent(new Event("change", { bubbles: true }));
  const periods = r.env.host.querySelector<HTMLInputElement>("input[name=comparison_periods]")!;
  periods.value = "2";
  click([...r.env.host.querySelectorAll("[data-filter=comparison] button")].find(b => b.textContent === "Apply"));
  await settle();
  expect(r.calls.at(-1)?.args).toEqual({ options: wireOptions({ comparison: { mode: "previous_period", periods: 2, order: "descending" } }) });
});

/// (partial: the companies menu sends the chosen ids and refuses an empty choice)
test("the companies menu sends the chosen ids and refuses none", async () => {
  const r = mount(standard());
  await settle();
  const apply = (): Element | undefined => [...r.env.host.querySelectorAll("[data-filter=companies] button")].find(b => b.textContent === "Apply");
  const boxes = [...r.env.host.querySelectorAll<HTMLInputElement>("[data-filter=companies] input")];
  expect(boxes.map(b => b.checked)).toEqual([true, false]);
  boxes[0]!.checked = false; click(apply());
  expect(r.notice).toHaveBeenCalledWith("Select at least one company.");
  boxes[1]!.checked = true; click(apply());
  await settle();
  expect(r.calls.at(-1)?.args).toEqual({ options: wireOptions({ companies: [2] }) });
});

/// (partial: the Options menu offers what the report offers and sends the flag)
test("the Options menu applies hide zero locally and offers only what the report allows", async () => {
  const r = mount(standard());
  await settle();
  const flags = (): HTMLInputElement[] => [...r.env.host.querySelectorAll<HTMLInputElement>("[data-filter=options] input")];
  expect(flags().map(f => f.name)).toEqual(["unfold_all", "hide_zero"]);
  const before = r.calls.length;
  flags()[1]!.checked = true; flags()[1]!.dispatchEvent(new Event("change", { bubbles: true }));
  await settle();
  expect(r.calls).toHaveLength(before);
  expect(screen!.captureState()).toMatchObject({ options: { hide_zero: true } });
  screen!.dispose(); r.dispose();
  const limited = mount(standard({ erp_report_options: () => optionsAnswer(wireOptions(), wireFilters({ unfold_all: false, hide_zero: "never", comparison: false, multi_company: false, search_bar: false })) }));
  await settle();
  expect(limited.env.host.querySelector("[data-filter=options]")).toBeNull();
  expect(limited.env.host.querySelector("[data-filter=comparison]")).toBeNull();
  expect(limited.env.host.querySelector("input[name=search]")).toBeNull();
});

test("hide zero keeps a partly loaded stock group and restores its zero products locally", async () => {
  const zero = wireLine(france, "Empty bin", { cells: [cell("0", "integer", 0, true)] });
  const empty = cell(null, "empty", 0, true);
  const closed = wireLine(lineId("MOVES"), "Moves", { unfoldable: true, cells: [empty] });
  const allZero = wireLine(lineId("EMPTY"), "Empty location", { cells: [empty], unfolded: true });
  const emptyChild = wireLine(groupId(lineId("EMPTY"), "product", "product.product", 4), "Unused", { cells: [empty] });
  const loaded = [top({ unfolded: true, cells: [empty] }), country(belgium, "Desk", "4"), zero, closed, allZero, emptyChild];
  const r = mount(standard({ erp_report_lines: () => linesAnswer(loaded, wireOptions({ hide_zero: true })) }));
  await settle();
  expect(names(r)).toEqual(["Contacts", "Desk", "Moves"]);
  const calls = r.calls.length;
  const flag = r.env.host.querySelector<HTMLInputElement>("input[name=hide_zero]")!;
  flag.checked = false; flag.dispatchEvent(new Event("change", { bubbles: true }));
  expect(names(r)).toEqual(["Contacts", "Desk", "Empty bin", "Moves", "Empty location", "Unused"]);
  expect(r.calls).toHaveLength(calls);
});

test("search matches the loaded names and retains their ancestors and descendants", async () => {
  const loaded = [top({ unfolded: true }), country(belgium, "Belgium", "4"), country(france, "France", "5")];
  const r = mount(standard({ erp_report_lines: args => linesAnswer(loaded, args["options"] as Record<string, unknown>) }));
  await settle();
  const search = async (term: string): Promise<void> => {
    const field = r.env.host.querySelector<HTMLInputElement>("input[name=search]")!;
    field.value = term; field.form!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
    await settle();
  };
  await search("BEL"); expect(names(r)).toEqual(["Contacts", "Belgium"]);
  await search("contacts"); expect(names(r)).toEqual(["Contacts", "Belgium", "France"]);
  await search("absent"); expect(names(r)).toEqual([]);
  await search(""); expect(names(r)).toEqual(["Contacts", "Belgium", "France"]);
});

/// (partial: Enter and the caret menu drill into the record and open the result through the page)
test("Enter and the caret menu drill into the record behind a line", async () => {
  const action = { type: "ir.actions.act_window", res_model: "res.country", res_id: 1 };
  const r = mount(standard({
    erp_report_lines: () => linesAnswer([top({ unfolded: true }), country(belgium, "Belgium", "4")]),
    erp_report_drill: () => action
  }));
  await settle();
  const row = rows(r)[1]!;
  row.focus();
  row.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true, cancelable: true }));
  await settle();
  expect(r.calls.at(-1)).toEqual({ method: "erp_report_drill", args: { options: wireOptions(), line_id: belgium, target: { item: "open" } } });
  expect(r.open).toHaveBeenCalledWith(action);
  click(row.querySelector("[data-action=caret]"));
  const items = [...r.env.host.querySelectorAll<HTMLElement>("[role=menuitem]")].map(i => i.textContent);
  expect(items).toEqual(["Open", "Records behind Contacts"]);
  click(r.env.host.querySelectorAll<HTMLElement>("[role=menuitem]")[1]);
  await settle();
  expect(r.calls.at(-1)?.args["target"]).toEqual({ cell: 0 });
});

test("a deferral schedule offers its own record and its journal entries", async () => {
  const item = top({ caret: ["schedule", "entries"], cells: [{ ...cell("100"), drillable: false }] });
  const r = mount(standard({
    erp_report_lines: () => linesAnswer([item]),
    erp_report_drill: () => ({ type: "ir.actions.act_window", res_model: "account.move" })
  }));
  await settle();
  click(rows(r)[0]?.querySelector(".report-caret"));
  const actions = r.env.host.querySelectorAll<HTMLElement>("[role=menuitem]");
  expect([...actions].map(action => action.textContent)).toEqual(["Open schedule", "View journal entries"]);
  click(actions[1]);
  await settle();
  expect(r.calls.at(-1)?.args["target"]).toEqual({ item: "entries" });
});

test("a report with rows left to load offers an XLSX of all rows", async () => {
  const more = wireLine(`${root}|more~~`, "More", { kind: "more", remaining: 30, next_offset: 2 });
  const r = mount(standard({ erp_report_lines: () => linesAnswer([top({ unfolded: true }), country(belgium, "Belgium", "4"), more]) }));
  r.postFile.mockRejectedValue(new Error("stop after inspecting the export request"));
  await settle();
  const all = r.env.host.querySelector<HTMLButtonElement>("[data-action=xlsx-all]")!;
  expect(all.hidden).toBe(false);
  click(all); await settle();
  expect(r.postFile.mock.calls[0]?.[1]).toEqual({ report: REPORT, options: wireOptions(), format: "xlsx", all_rows: true });
});

/// (partial: a click on a cell drills with the column's index)
test("clicking a number drills into the records behind that cell", async () => {
  const r = mount(standard({ erp_report_drill: () => ({ type: "ir.actions.act_window", res_model: "res.partner" }) }));
  await settle();
  click(rows(r)[0]?.querySelector("td[data-drill]"));
  await settle();
  expect(r.calls.at(-1)?.args).toEqual({ options: wireOptions(), line_id: root, target: { cell: 0 } });
  expect(r.open).toHaveBeenCalledTimes(1);
});

test("arrow keys move between lines, unfold with Right and fold or go to the parent with Left", async () => {
  const r = mount(standard());
  await settle();
  const press = (key: string): void => { (document.activeElement as HTMLElement).dispatchEvent(new KeyboardEvent("keydown", { key, bubbles: true, cancelable: true })); };
  rows(r)[0]!.focus();
  press("ArrowRight"); await settle();
  expect(names(r)).toEqual(["Contacts", "Belgium", "France"]);
  press("ArrowDown");
  expect((document.activeElement as HTMLElement).dataset["id"]).toBe(belgium);
  press("ArrowLeft");
  expect((document.activeElement as HTMLElement).dataset["id"]).toBe(root);
  press("ArrowLeft");
  expect(names(r)).toEqual(["Contacts"]);
  expect(document.activeElement).toBe(rows(r)[0]);
  press("End");
  expect(document.activeElement).toBe(rows(r)[0]);
});

/// (partial: the screen exports its options and scroll; a return hands them to the options call)
test("coming back restores the options and falls back to the defaults, saying so, when they no longer apply", async () => {
  const kept = wireOptions({ search: "bel", unfolded: [root] });
  const first = mount(standard({ erp_report_options: args => optionsAnswer(args["previous"] === false ? wireOptions() : kept), erp_report_lines: () => linesAnswer([top()], kept) }));
  await settle();
  const saved = screen!.captureState() as { options: Record<string, unknown>; scroll: number };
  expect(Object.keys(saved.options).sort()).toEqual(["companies", "comparison", "date", "hide_zero", "order", "provider", "search", "unfold_all", "unfolded"]);
  expect(JSON.stringify(saved).length).toBeLessThan(16384);
  screen!.dispose(); first.dispose();

  const back = mount(standard({ erp_report_options: () => optionsAnswer(kept) }), { report: REPORT }, saved);
  await settle();
  expect(back.calls[0]?.args).toEqual({ report: REPORT, previous: saved.options });
  screen!.dispose(); back.dispose();

  let strict = true;
  const stale = mount(standard({ erp_report_lines: () => { if (strict) { strict = false; throw new Error("options.search: this report has no search bar."); } return linesAnswer([top()]); } }), { report: REPORT }, saved);
  await settle();
  expect(stale.notice.mock.calls[0]?.[0]).toContain("options.search: this report has no search bar.");
  expect(names(stale)).toEqual(["Contacts"]);
  expect(stale.calls.filter(c => c.method === "erp_report_options").map(c => c.args["previous"])).toEqual([saved.options, false]);
});

/// (partial: PDF and XLSX post the report id, the current options and the format; the file is saved as received)
/// (partial: only options are posted, never rows)
test("the export buttons post the options and the format", async () => {
  const save = vi.fn();
  const urls = URL as unknown as { createObjectURL: unknown; revokeObjectURL: unknown };
  urls.createObjectURL = () => "blob:test"; urls.revokeObjectURL = () => undefined;
  const link = vi.spyOn(HTMLAnchorElement.prototype, "click").mockImplementation(save);
  const r = mount(standard());
  r.postFile.mockResolvedValueOnce({ blob: new Blob(["%PDF"], { type: "application/pdf" }), fileName: "report.pdf" });
  r.postFile.mockResolvedValueOnce({ blob: new Blob(["XLSX fixture"], { type: "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet" }), fileName: "report.xlsx" });
  await settle();
  const button = (action: string): HTMLButtonElement => r.env.host.querySelector<HTMLButtonElement>(`[data-action=${action}]`)!;
  click(button("pdf"));
  await settle();
  expect(r.postFile).toHaveBeenCalledWith("/erp/reporting/export", { report: REPORT, options: wireOptions(), format: "pdf" }, "application/pdf");
  click(button("xlsx"));
  await settle();
  expect(r.postFile.mock.calls[1]).toEqual(["/erp/reporting/export", { report: REPORT, options: wireOptions(), format: "xlsx" }, "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet"]);
  expect(link).toHaveBeenCalledTimes(2);
  expect(button("pdf").disabled).toBe(false);
});

test("Print reserves one viewer, falls back when blocked and closes a refused export", async () => {
  const r = mount(standard());
  await settle();
  const viewer = { opener: window, location: { replace: vi.fn() }, close: vi.fn() };
  const open = vi.spyOn(window, "open").mockReturnValue(viewer as unknown as Window);
  const download = vi.spyOn(HTMLAnchorElement.prototype, "click").mockImplementation(() => {});
  const prior = URL.createObjectURL;
  URL.createObjectURL = () => "blob:report";
  const file = { blob: new Blob(["pdf"]), fileName: "report.pdf" };
  let release!: (value: typeof file) => void;
  r.postFile.mockImplementationOnce(() => new Promise(resolve => { release = resolve; }));
  const print = () => click(r.env.host.querySelector("[data-action=print]"));
  print();
  expect(open).toHaveBeenCalledOnce();
  expect(viewer.opener).toBeNull();
  release(file);
  await settle();
  expect(viewer.location.replace).toHaveBeenCalledWith("blob:report");
  expect(download).not.toHaveBeenCalled();
  open.mockReturnValueOnce(null);
  r.postFile.mockResolvedValueOnce(file);
  print();
  await settle();
  expect(download).toHaveBeenCalledOnce();
  r.postFile.mockRejectedValueOnce(new Error("Export refused"));
  print();
  await settle();
  expect(viewer.close).toHaveBeenCalledOnce();
  expect(r.errors[0]).toEqual(new Error("Export refused"));
  URL.createObjectURL = prior;
});

test("a refused export is reported and the buttons come back", async () => {
  const r = mount(standard());
  r.postFile.mockRejectedValue(new Error("The export is over the row limit (reporting.export_max_rows)."));
  await settle();
  click(r.env.host.querySelector("[data-action=pdf]"));
  await settle();
  expect(r.errors).toHaveLength(1);
  expect((r.errors[0] as Error).message).toContain("reporting.export_max_rows");
  expect(r.env.host.querySelector<HTMLButtonElement>("[data-action=pdf]")?.disabled).toBe(false);
});

test("a screen without a report in its params refuses to open, and a disposed screen ignores late answers", async () => {
  current = rig(standard(), {});
  expect(() => new ReportScreen(current!.env)).toThrow("does not name its report");
  current.dispose();
  let release: (() => void) | undefined;
  const r = mount(standard({ erp_report_lines: () => new Promise(resolve => { release = () => resolve(linesAnswer([top()])); }) }));
  await settle();
  screen!.dispose(); screen!.dispose();
  release?.();
  await settle();
  expect(r.env.host.querySelector("table")).toBeNull();
  expect(r.env.host.children).toHaveLength(0);
});

/// DYNREP accessibility: labels, roles and names of the screen pass the structural axe audit (contrast is audited in the browser script)
test("the screen has no serious structural accessibility violation, open or with a menu out", async () => {
  const r = mount(standard({ erp_report_lines: () => linesAnswer([top({ unfolded: true }), country(belgium, "Belgium", "4")]) }));
  await settle();
  await auditComponent(r.env.host);
  click(r.env.host.querySelector("[data-filter=date] .report-filter-button"));
  click(rows(r)[1]?.querySelector("[data-action=caret]"));
  await auditComponent(r.env.host);
});

test("a formula amount without source records has no cell drill or empty actions menu", async () => {
  const r = mount(standard({ erp_report_lines: () => linesAnswer([top({ cells: [{ ...cell("9"), drillable: false }] })]) }));
  await settle();
  const row = rows(r)[0]!;
  expect(row.querySelector(".report-cell")?.textContent).toBe("9");
  expect(row.querySelector("[data-drill]")).toBeNull();
  expect(row.querySelector(".report-caret")).toBeNull();
});

test("a date has no records behind it unless the server says so", async () => {
  const columns = [["Date", "date", "date"], ["Due date", "due", "date"], ["Debit", "debit", "integer"]].map(([name, label, kind]) => ({ group: 0, name, label, kind, sortable: false }));
  const item = wireLine(root, "INV/0001", { cells: [cell("2026-11-05", "date"), { ...cell("2026-11-20", "date"), drillable: true }, cell("7")] });
  const r = mount(standard({ erp_report_lines: () => linesAnswer([item], wireOptions({ columns })) }));
  await settle();
  expect([...rows(r)[0]!.querySelectorAll<HTMLElement>(".report-cell")].map(td => td.dataset["drill"] === "true")).toEqual([false, true, true]);
  click(rows(r)[0]?.querySelector(".report-caret"));
  expect([...r.env.host.querySelectorAll(".report-menu-item")].map(node => node.textContent)).toEqual(["Records behind Due date", "Records behind Debit"]);
});

test("Stock Position can narrow and replace a refused initial product set", async () => {
  const filters = wireFilters({ provider: "example.sku_search", server_search: true, current_only: true });
  const r = mount(standard({
    erp_report_options: () => optionsAnswer(wireOptions(), filters),
    erp_report_lines: ({ options }) => {
      const requested = options as Record<string, unknown>;
      if (!requested["search"]) throw new Error("Narrow the search or category.");
      return linesAnswer([country(belgium, "Office desk", "3")], requested);
    }
  }));
  await settle();
  expect(r.env.host.querySelector("[role=alert]")?.textContent).toBe("Narrow the search or category.");
  expect(r.env.host.querySelector(".report-empty")).toBeNull();
  const search = () => r.env.host.querySelector<HTMLInputElement>("input[name=search]")!;
  expect(search()).not.toBeNull();
  for (const code of ["DESK1", "DESK2"]) {
    search().value = code;
    search().form!.dispatchEvent(new Event("submit", { cancelable: true }));
    await settle();
    expect(names(r)).toEqual(["Office desk"]);
    expect(search().value).toBe(code);
    expect(r.calls.filter(call => call.method === "erp_report_lines").at(-1)?.args).toMatchObject({ options: { search: code } });
  }
});

test("accounting reports show fiscal year labels for the server's annual presets", async () => {
  const r = mount(standard({
    erp_report_options: () => optionsAnswer(wireOptions(), wireFilters({ fiscal_year: true }))
  }));
  await settle();
  const date = r.env.host.querySelector("[data-filter=date]");
  expect(date?.querySelector("button")?.textContent).toContain("This fiscal year");
  expect(date?.querySelector('option[value="last_year"]')?.textContent).toBe("Last fiscal year");
});

test("adding and removing a parallel ledger resets its pages and preserves fiscal opening", async () => {
  const defaults = wireOptions({ provider: { epoch: "now", fiscal_opening: true } });
  const controls = wireFilters({ provider: "account_reporting.general_ledger", ledgers: [{ id: 12, name: "Management" }] });
  const r = mount(standard({
    erp_report_options: args => optionsAnswer((args["previous"] || defaults) as Record<string, unknown>, controls),
    erp_report_lines: args => linesAnswer([top()], args["options"] as Record<string, unknown>)
  }));
  await settle();
  for (const id of [12, null]) {
    click(r.env.host.querySelector("[data-filter=ledger] .report-filter-button"));
    const picker = r.env.host.querySelector<HTMLSelectElement>('select[name="ledger_id"]')!;
    expect(picker.value).toBe(id === null ? "12" : "");
    picker.value = id === null ? "" : String(id);
    picker.dispatchEvent(new Event("change", { bubbles: true }));
    await settle();
    expect(r.calls.at(-1)?.args["options"]).toMatchObject({
      provider: { epoch: "now", fiscal_opening: true, ledger_id: id }, unfolded: [], loaded_pages: {}
    });
    expect(r.env.host.querySelector("[data-filter=ledger] button")?.textContent).toBe(id === null ? "Statutory" : "Statutory + Management");
  }
});

test("General Ledger can switch fiscal opening and restores the raw opening", async () => {
  const defaults = wireOptions({ provider: { epoch: "current", fiscal_opening: false } });
  const filters = wireFilters({ provider: "account_reporting.general_ledger", unfold_all: false, hide_zero: "never" });
  const r = mount(standard({
    erp_report_options: args => optionsAnswer((args["previous"] || defaults) as Record<string, unknown>, filters),
    erp_report_lines: args => linesAnswer([top()], args["options"] as Record<string, unknown>)
  }));
  await settle();
  for (const enabled of [true, false]) {
    click(r.env.host.querySelector("[data-filter=options] .report-filter-button"));
    const box = r.env.host.querySelector<HTMLInputElement>('input[name="fiscal_opening"]');
    expect(box?.checked).toBe(!enabled);
    box!.click();
    await settle();
    expect(r.calls.at(-1)).toMatchObject({ method: "erp_report_lines", args: { options: {
      provider: { epoch: "current", fiscal_opening: enabled }, unfolded: [], loaded_pages: {}
    } } });
  }
});

test("only opt into indexed cells on capable servers and keep the preference out of saved filters", async () => {
  const r = mount(standard({
    erp_report_options: () => optionsAnswer(wireOptions(), wireFilters({ indexed_cells: true })),
    erp_report_lines: () => ({ ...linesAnswer([top({ cells: [0, "9"] })]), cell_formats: [cell(null)] }),
    erp_report_expand: () => ({ lines: [wireLine(belgium, "Belgium", { cells: [0, "4"] })], cell_formats: [cell(null)] })
  }));
  await settle();
  expect(r.calls[1]?.args["options"]).toMatchObject({ indexed_cells: true });
  click(rows(r)[0]?.querySelector(".report-toggle"));
  await settle();
  expect(r.calls.at(-1)?.args["options"]).toMatchObject({ indexed_cells: true });
  expect(rows(r)[1]?.querySelector(".report-cell")?.textContent).toBe("4");
  expect(JSON.stringify(screen?.captureState())).not.toContain("indexed_cells");
});

test("keyboard navigation touches only the two tab stops and detail rows have no toggle controls", async () => {
  const r = mount(standard({ erp_report_lines: () => linesAnswer([top(), country(belgium, "Belgium", "4"), country(france, "France", "5")]) }));
  await settle();
  const [first, middle, last] = rows(r);
  expect(middle!.querySelector(".report-toggle")).toBeNull();
  first!.focus();
  const observer = new MutationObserver(() => {});
  observer.observe(r.env.host, { subtree: true, attributes: true, attributeFilter: ["tabindex"] });
  first!.dispatchEvent(new KeyboardEvent("keydown", { key: "End", bubbles: true }));
  expect(document.activeElement).toBe(last);
  expect(observer.takeRecords().map(item => item.target)).toEqual([first, last]);
  observer.disconnect();
  last!.dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowUp", bubbles: true }));
  expect(document.activeElement).toBe(middle);
  middle!.dispatchEvent(new KeyboardEvent("keydown", { key: "Home", bubbles: true }));
  expect(rows(r).map(row => row.tabIndex)).toEqual([0, -1, -1]);
});

test("long monetary statements retain every row and navigate across layout bands", async () => {
  const options = wireOptions({ columns: [{ group: 0, name: "Balance", label: "balance", kind: "monetary", sortable: false }] });
  const cells = [cell("100.00", "monetary", 2)];
  const entries = Array.from({ length: 420 }, (_, i) =>
    wireLine(groupId(root, "country_id", "res.country", i + 1), "Item " + i, { kind: "detail", cells }));
  const r = mount(standard({
    erp_report_options: () => optionsAnswer(options),
    erp_report_lines: () => linesAnswer([top({ unfolded: true, cells }), ...entries], options),
  }));
  await settle();
  const all = rows(r);
  expect(all).toHaveLength(421);
  expect(all[79]?.parentElement).not.toBe(all[80]?.parentElement);
  const move = (from: number, key: string, to: number) => {
    all[from]!.focus();
    all[from]!.dispatchEvent(new KeyboardEvent("keydown", { key, bubbles: true }));
    expect(document.activeElement).toBe(all[to]);
  };
  move(79, "ArrowDown", 80);
  move(80, "ArrowUp", 79);
  move(79, "End", 420);
  move(420, "ArrowLeft", 0);
  move(420, "Home", 0);
});

test("assistant controls respect the report filters, use the normal patch path and expire on rerender", async () => {
  const r = mount(standard());
  const actions = () => screenActions(r.env.host, () => true);
  expect(actions()).toEqual([]);
  await settle();
  const hide = actions().find(item => item.id === "report_hide_zero")!;
  expect(hide.invoke()).toBe(true);
  expect(hide.invoke()).toBe(false);
  expect(actions().some(item => item.id === "report_show_zero")).toBe(true);
  expect(actions().find(item => item.id === "report_unfold")!.invoke()).toBe(true);
  expect(actions()).toEqual([]);
  await settle();
  expect(r.calls.at(-1)?.args["options"]).toMatchObject({unfold_all:true, hide_zero:true});
});
