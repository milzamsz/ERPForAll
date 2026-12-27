/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
import { afterEach, expect, test, vi } from "vitest";
import { MessageServices } from "@erpforall/client";
import { assistantChat } from "../src/assistant-chat.js";
import { choices, proposal, type Card } from "../src/dashboard-design.js";
import { select, analysis } from "../src/dashboard-evidence.js";

const card: Card = {
  id: "20000000-0000-4000-8000-000000000001", title: "Orders", model: "sale.order",
  route: { action: "17", view_type: "pivot", search: "private filter" }, width: 8, height: 5,
};
const choice = { action: "22", title: "Delivery", model: "stock.picking", view_type: "graph" };
const query = { model: card.model, domain: [["state", "=", "sale"]], groupby: ["status"], aggregates: ["amount:sum"] };
const group = { status: "Open", "__count": 2, "amount:sum": 8.3 };
const source = { at: "2026-12-01 00:30:00", groups: [group], query };
const comparison = { rows: [{ "__count": { previous: "2", delta: "0", percent: "0" },
  "amount:sum": { previous: "8.2", delta: "0.1", percent: "1.22" } }] };
const confirmed = { ...source, comparison, domains: [[["status", "=", "Open"]]] };
const proof = "60000000-0000-4000-8000-000000000001";
const reading = {
  request: { domain: query.domain, groupingSets: [[], query.groupby], aggregates: ["__count", ...query.aggregates] },
  shown: { proof, at: "2026-12-01T00:00:00Z", result: [[], [{ ...group, "amount:sum": 8.2, __extra_domain: ["local"] }]] },
  latest: { at: "2026-12-01T00:30:00Z", result: [[], [group]] },
};
function json(value: unknown) {
  return new Response(JSON.stringify(value), { status: 200, headers: { "content-type": "application/json" } });
}
const available = () => !document.dispatchEvent(new Event("erp:dashboard-assistant-available", { cancelable: true }));
const dispatch = (detail: unknown) => !document.dispatchEvent(new CustomEvent("erp:dashboard-assistant", { cancelable: true, detail }));
const dispose: (() => void)[] = [];
afterEach(() => { while (dispose.length) dispose.pop()!(); document.body.replaceChildren(); });

function board() {
  return {
    open: vi.fn(async (_id: string) => {}), details: vi.fn(async (_model: string, _domain: unknown[]) => {}),
    company: 7, cards: [card], filters: [{ id: "period", title: "Period" }],
    resolveActions: vi.fn(async () => [choice]), read: vi.fn(async (_id: string) => reading),
    fields: vi.fn(async () => [{ name: "date", type: "date" }]),
    preview: vi.fn(async (_cards: Card[]) => {}), apply: vi.fn(async (_cards: Card[]) => {}),
  };
}
async function mount(mode: "analyze" | "design", answer: unknown) {
  for (const method of ["showModal", "close"] as const) {
    const proto = HTMLDialogElement.prototype;
    const original = Object.getOwnPropertyDescriptor(proto, method);
    Object.defineProperty(proto, method, { configurable: true, value(this: HTMLDialogElement) { this.open = method === "showModal"; } });
    dispose.push(() => { if (original) Object.defineProperty(proto, method, original); else Reflect.deleteProperty(proto, method); });
  }
  const request = vi.fn<typeof fetch>().mockResolvedValueOnce(json({ available: true, history: {
    turns: 4, bytes: 4096, message_bytes: 4096, dashboard: true,
  } })).mockResolvedValueOnce(json(answer));
  const messages = new MessageServices(document.body.appendChild(document.createElement("div")), error => { throw error; });
  const chat = assistantChat({ messages, csrfToken: "fixture", context: { allowed_company_ids: [7] } }, request);
  dispose.push(() => messages.dispose(), () => chat.dispose());
  await vi.waitFor(() => expect(available()).toBe(true));
  const scope = new AbortController();
  const host = { ...board(), signal: scope.signal, mode };
  expect(dispatch({ ...host, company: 8 })).toBe(false);
  expect(dispatch(host)).toBe(true);
  const input = document.querySelector<HTMLTextAreaElement>(".ai-dashboard-assistant textarea")!;
  const [close, send, apply] = document.querySelectorAll<HTMLButtonElement>(".ai-dashboard-actions button");
  input.value = "Review the dashboard";
  input.dispatchEvent(new Event("input"));
  expect(request).toHaveBeenCalledTimes(1);
  return { host, scope, request, send: send!, apply: apply!, close: close!, chat };
}

test("only current queries travel to the server and deltas use the matching displayed groups", async () => {
  const { host, request, send, apply, chat } = await mount("analyze", { text: "Review <img>.", sources: [confirmed, confirmed] });
  host.cards.push({ ...card, id: "20000000-0000-4000-8000-000000000002", title: "More" });
  send.click(); send.click();
  await vi.waitFor(() => expect(document.querySelectorAll(".ai-dashboard-assistant table")).toHaveLength(2));
  expect(document.querySelector(".ai-dashboard-assistant img")).toBeNull();
  expect(document.body.textContent).toContain("+0.1");
  expect(host.read).toHaveBeenCalledTimes(2);
  expect(host.resolveActions).not.toHaveBeenCalled();
  expect(apply.hidden).toBe(true);
  expect(request).toHaveBeenCalledTimes(2);
  const [url, options] = request.mock.calls[1]!;
  expect(url).toBe("/erp/ai/assistant/ui");
  expect(options?.headers).toMatchObject({ "X-CSRF-Token": "fixture" });
  expect(JSON.parse(String(options?.body))).toEqual({ kind: "dashboard", company_id: 7, question: "Review the dashboard",
    task: { mode: "analyze", queries: [{ ...query, proof }, { ...query, proof }] } });
  expect(document.body.textContent).toContain("+1.22%");
  document.querySelector<HTMLButtonElement>("tbody button")!.click();
  expect(host.details).toHaveBeenCalledWith(card.model, [...query.domain, ["status", "=", "Open"]]);
  expect(document.querySelector(".ai-dashboard-assistant")).toBeNull();
  chat.dispose();
  expect(available()).toBe(false);
  expect(document.querySelector(".ai-dashboard-assistant")).toBeNull();
});

test("the preview is server checked and the exact proposed layout is applied once by hand", async () => {
  const mapping = { period: { field: "date", mode: "replace" } };
  const chart = { mode: "plot", groups: ["date:month"], series: [{ measure: "__count", kind: "line" }] };
  const layout = [{ action: 0, chart, mapping }, { card: 0, title: "Original", width: 4 }];
  const { host, send, apply, request } = await mount("design", { text: JSON.stringify({ layout }) });
  send.click();
  await vi.waitFor(() => expect(apply.hidden).toBe(false));
  expect(host.preview).toHaveBeenCalledOnce();
  expect(host.apply).not.toHaveBeenCalled();
  expect(host.read).not.toHaveBeenCalled();
  const cards = host.preview.mock.calls[0]![0];
  expect(cards[0]).toMatchObject({ route: { action: "22", view_type: "graph" }, chart, mapping });
  expect(cards[1]).toEqual({ ...card, title: "Original", width: 4 });
  expect(String(request.mock.calls[1]![1]?.body)).not.toContain("private filter");
  apply.click(); apply.click();
  await vi.waitFor(() => expect(document.querySelector(".ai-dashboard-assistant")).toBeNull());
  expect(host.apply).toHaveBeenCalledOnce();
  expect(host.apply).toHaveBeenCalledWith(cards);
});

test("failed previews and invalidated dashboards cannot be applied", async () => {
  const { host, send, apply, scope } = await mount("design", { text: JSON.stringify({ layout: [{ card: 0 }] }) });
  host.preview.mockRejectedValueOnce(new Error("Access changed"));
  send.click();
  await vi.waitFor(() => expect(document.body.textContent).toContain("Access changed"));
  expect(apply.hidden).toBe(true);
  apply.click();
  scope.abort();
  expect(document.querySelector(".ai-dashboard-assistant")).toBeNull();
  expect(host.apply).not.toHaveBeenCalled();
});

test("unrecognized fields, injected navigation, invalid dimensions, duplicate and missing cards fail before preview", async () => {
  const host = board();
  for (const layout of [
    [{ card: 0, route: { action: "88" } }], [{ card: 0, width: 13 }], [{ card: 0 }, { card: 0 }],
    [{ action: 0 }], [{ card: 0 }, { action: -1 }], [{ card: 0, mapping: { period: { mode: "and", field: "secret" } } }],
    [{ card: 0, chart: { mode: "kpi", groups: [], series: [{ measure: "secret", kind: "line" }] } }],
  ]) await expect(proposal(JSON.stringify({ layout }), host, [choice], new AbortController().signal)).rejects.toThrow();
  expect(host.preview).not.toHaveBeenCalled();
});

test("a stale query is refused, missing groups are not zero, and unverified values are never compared", () => {
  const single = select(card, { ...reading, shown: { ...reading.shown, result: [[], [{ ...group, status: "No longer visible" }]] } });
  const result = document.createElement("div"), links = { open: vi.fn(), details: vi.fn() };
  expect(() => analysis(result, [single], [{ ...source, query: { ...query, domain: [] } }], "Untrusted.", links)).toThrow();
  expect(() => analysis(result, [single], [{ ...source, groups: [{ ...group, "__count": 9 }] }], "Untrusted.", links)).toThrow();
  expect(result.childElementCount).toBe(0);
  analysis(result, [single], [{ ...source, comparison: { omitted: true, rows: [{}] } }], "", links);
  expect(result.textContent).not.toContain("No longer visible");
  expect(result.querySelector("tbody tr td:last-child")?.textContent).toBe("—");
  result.replaceChildren();
  analysis(result, [single], [source], "", links);
  expect(result.textContent).toContain("Only current figures");
  expect(result.textContent).not.toContain("8.2");
});

test("background capture requires a matching read, sends no amounts and uses no conversational turn", async () => {
  const { request, scope, close } = await mount("analyze", { proof, source });
  close.click();
  const accept = vi.fn();
  const detail = { card, company: 7, signal: scope.signal, accept, request: reading.request, shown: reading.latest };
  const capture = () => !document.dispatchEvent(new CustomEvent("erp:dashboard-capture", { cancelable: true, detail }));
  expect(capture()).toBe(true);
  await vi.waitFor(() => expect(accept).toHaveBeenCalledWith(proof));
  expect(JSON.parse(String(request.mock.calls[1]![1]?.body))).toEqual({ kind: "dashboard", company_id: 7, task: { mode: "capture", query } });
  request.mockResolvedValueOnce(json({ proof, source: { ...source, groups: [{ ...group, "__count": 8 }] } }));
  expect(capture()).toBe(true);
  await vi.waitFor(() => expect(request).toHaveBeenCalledTimes(3));
  expect(accept).toHaveBeenCalledOnce();
});

test("large action catalogues keep the referenced menu inside the exact byte budget", () => {
  const actions = [...Array.from({ length: 600 }, (_, index) => ({ ...choice, title: "Orders " + index, model: "sale.order" })), choice];
  const menu = choices(actions, "Delivery", 8192);
  expect(menu[0]).toBe(choice);
  expect(new TextEncoder().encode(JSON.stringify(menu.map(({ model, title, view_type }) => ({ model, title, view_type })))).length).toBeLessThanOrEqual(8194);
});

test("period and relational filter mappings must match the active source types", async () => {
  const host = {
    ...board(),
    filters: [{ id: "period", title: "Period" }, { id: "partner", title: "Partner", type: "many2one", relation: "res.partner" }],
    fields: async () => [
      { name: "date", type: "date" }, { name: "customer", type: "many2one", relation: "res.partner" },
      { name: "currency", type: "many2one", relation: "res.currency" },
    ],
  };
  const change = (id: string, field: string) => proposal(JSON.stringify({ layout: [
    { card: 0, mapping: { [id]: { field, mode: "and" } } },
  ] }), host, [choice], new AbortController().signal);
  await expect(change("period", "currency")).rejects.toThrow();
  await expect(change("partner", "currency")).rejects.toThrow();
  await expect(change("partner", "customer")).resolves.toMatchObject([{ mapping: { partner: { field: "customer", mode: "and" } } }]);
  expect(host.preview).toHaveBeenCalledOnce();
});

test("expired evidence suppresses historical figures and still opens the source card", async () => {
  const { host, send } = await mount("analyze", { text: "Review the open items.", sources: [source] });
  send.click();
  await vi.waitFor(() => expect(document.body.textContent).toContain("Only current figures"));
  expect(document.body.textContent).not.toContain("8.2");
  document.querySelector<HTMLButtonElement>(".ai-dashboard-assistant details button")!.click();
  expect(host.open).toHaveBeenCalledWith(card.id);
  expect(document.querySelector(".ai-dashboard-assistant")).toBeNull();
});
