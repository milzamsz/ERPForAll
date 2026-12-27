/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
import { afterEach, expect, test, vi } from "vitest";
import { registerPrintLayouts, type ClientActionEnvironment } from "@erpforall/client";
import { RpcClient } from "../../../web/static/src/client/transport.js";
import { MockDeviceBridge } from "../../../point_of_sale/static/src/devices.js";
import {
  JAKARTA_CATALOG_FIXTURE,
  JAKARTA_RECEIPT_FIXTURE,
  RESTAURANT_CHECKOUT_FIXTURE,
  RESTAURANT_QUOTE_BILLS_FIXTURE,
} from "../../../point_of_sale/static/tests/fixtures.js";
import { restaurantTerminal } from "../src/terminal.js";

afterEach(() => {
  document.body.replaceChildren();
});

// A print layout provider that only records the arguments the terminal hands it: the receipt decorator stays
// undefined, so every path in this file behaves exactly as without a provider (QA wiring check, not behaviour).
const receiptCalls: unknown[][] = [];
registerPrintLayouts({
  source: "qa-locale-probe",
  reports: async () => [],
  receipt: (...args: unknown[]) => { receiptCalls.push(args); return Promise.resolve(undefined); },
});

test.each(["IDR", "USD"])("Restaurant %s full lifecycle: table open, revision conflict recovery, send course, KDS ready/served, split bills & checkout", async (currency) => {
  const host = document.createElement("main");
  const controls = document.createElement("div");
  document.body.append(controls, host);

  let savedPlan = "";
  let boardOffline = false;
  let boardReads = 0;
  let checkRev = 1;
  let addAttempts = 0;
  let ticketState: "sent" | "ready" | "served" = "sent";
  const lines: Record<string, unknown>[] = [];
  let tickets: Record<string, unknown>[] = [];
  let checkState: "open" | "paid" | "closed" = "open";

  const checkRow = () => ({
    id: 40,
    name: "Meja 01",
    session_id: [31, "JKT-01 Shift Pagi"],
    config_id: [7, "Gerai Jakarta"],
    table_id: [10, "Meja 01"],
    service_mode: "dine_in",
    guests: 2,
    revision: checkRev,
    state: checkState,
    order_id: checkState === "open" ? null : [92, "POS/10/31/restaurant-40"],
    create_date: "2026-11-29 12:00:00",
  });

  const fetcher = vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
    const path = String(input);
    const body = JSON.parse(String(init?.body ?? "{}")) as Record<string, unknown>;
    const ok = (data: unknown) => new Response(JSON.stringify(data), { headers: { "Content-Type": "application/json" } });

    const filters = body["domain"] as unknown[][] | undefined;
    const takeaway = filters?.some(f => f[0] === "config_id" && f[2] === 8);
    if (path.endsWith("/pos.config/search_read")) {
      expect(body["context"]).toMatchObject({allowed_company_ids: [10]});
      expect(filters).toContainEqual(["active", "=", true]);
      expect(filters).toContainEqual(["company_id", "=", 10]);
      const dineIn = {
        id: 7, name: "Gerai Jakarta", code: "JKT-01",
        company_id: [10, "PT Nusantara Kopi"], currency_id: [12, currency],
        membership_program_id: null, cash_tolerance: "1000",
        shift_status: "Open", shift_cashier_id: [5, "Rina Wijaya"],
        shift_sales: "0", shift_refunds: "0", last_variance: "0",
      };
      return ok(currency === "IDR" ? [dineIn, { ...dineIn, id: 8, code: "TAKE", name: "Takeaway Sudirman" }] : [dineIn]);
    }
    if (path.endsWith("/pos.config/dining_shift_v1")) {
      const away = (body["ids"] as number[])[0] === 8;
      const id = away ? 32 : 31;
      return ok({
        session: { id, name: away ? "Takeaway morning" : "JKT-01 Shift Pagi", cashier_id: away ? [6, "Dewi"] : [5, "Rina Wijaya"], state: "open" },
        catalog: body["known_session_id"] === id ? null : JAKARTA_CATALOG_FIXTURE,
      });
    }
    if (path.endsWith("/res.currency/read")) return ok([{ symbol: currency === "USD" ? "$" : "Rp", position: "before" }]);
    if (path.endsWith("/pos.restaurant.floor/write")) {
      expect(body).toMatchObject({ ids: [1], context: {allowed_company_ids:[10]} });
      expect(body["vals"]).toMatchObject({table_ids: [[1,10,{seats:8}]]});
      savedPlan = String((body["vals"] as Record<string, unknown>)["table_layout"]);
      return ok(true);
    }
    if (path.endsWith("/pos.restaurant.floor/search_read")) {
      if (takeaway) return ok([]);
      return ok([{ id: 1, name: "Ruang Makan", config_id: [7, "Gerai Jakarta"], sequence: 10, table_layout: savedPlan }]);
    }
    if (path.endsWith("/pos.restaurant.table/search_read")) {
      return ok([
        { id: 10, name: "Meja 01", floor_id: [1, "Ruang Makan"], seats: 4 },
        { id: 11, name: "Meja 02", floor_id: [1, "Ruang Makan"], seats: 6 },
      ]);
    }
    if (path.endsWith("/pos.restaurant.station/search_read")) {
      if (takeaway) return ok([]);
      return ok([{ id: 1, name: "Dapur Utama", config_id: [7, "Gerai Jakarta"] }]);
    }
    if (path.endsWith("/pos.restaurant.check/search_read")) {
      boardReads++;
      if (boardOffline) throw new TypeError("Offline");
      if (takeaway) return ok([]);
      return ok(lines.length > 0 || checkRev > 1 ? [checkRow()] : []);
    }
    if (path.endsWith("/pos.restaurant.check/read")) return ok([checkRow()]);
    if (path.endsWith("/pos.session/open_check_v1")) {
      checkRev = 1;
      return ok({ check_id: 40, revision: 1 });
    }
    if (path.endsWith("/pos.restaurant.line/search_read")) return ok(lines);
    if (path.endsWith("/pos.restaurant.ticket/search_read")) return ok(tickets);

    if (path.endsWith("/pos.restaurant.check/add_item_v1")) {
      addAttempts++;
      if (addAttempts === 1) {
        // Simulate another waiter modifying the table first (revision bumped to 2)
        checkRev = 2;
        return new Response(
          JSON.stringify({ name: "Conflict", message: "The restaurant check was changed. Reload the check before retrying." }),
          { status: 409, headers: { "Content-Type": "application/json" } },
        );
      }
      expect(body["expected_revision"]).toBe(2);
      checkRev = 3;
      lines.push({
        id: 41,
        check_id: [40, "Meja 01"],
        product_id: [47, "Kelas Seduh Kopi"],
        station_id: [1, "Dapur Utama"],
        course: 1,
        qty: "2",
        note: "Less ice",
      });
      return ok({ line_id: 41, revision: 3 });
    }

    if (path.endsWith("/pos.restaurant.check/send_course_v1")) {
      checkRev = 4;
      tickets = [{
        id: 701,
        check_id: [40, "Meja 01"],
        line_id: [41, "Kelas Seduh Kopi"],
        station_id: [1, "Dapur Utama"],
        course: 1,
        qty: "2",
        cancelled_qty: "0",
        note: "Less ice",
        state: ticketState,
        create_date: "2026-11-29 12:05:00",
      }];
      return ok({ revision: 4, ticket_ids: [701] });
    }

    if (path.endsWith("/pos.restaurant.check/update_ticket_v1")) {
      checkRev++;
      ticketState = body["state"] as "ready" | "served";
      tickets[0]!["state"] = ticketState;
      return ok(checkRev);
    }

    if (path.endsWith("/pos.restaurant.check/quote_bills_v1")) {
      return ok({ ...RESTAURANT_QUOTE_BILLS_FIXTURE, revision: checkRev });
    }
    if (path.endsWith("/pos.restaurant.check/checkout_v1")) {
      checkState = "closed";
      checkRev++;
      return ok(RESTAURANT_CHECKOUT_FIXTURE);
    }
    if (path.endsWith("/pos.order/receipt_v1")) return ok(JAKARTA_RECEIPT_FIXTURE);

    throw new Error(`Unhandled Restaurant RPC ${path}`);
  });

  const rpc = new RpcClient(fetcher, () => {});
  const tasks: Promise<unknown>[] = [];
  const openMenuAction = vi.fn(async () => {});
  const open = vi.fn(async (_action: { params: Record<string, unknown> }) => {});
  const env = {
    host,
    panel: document.createElement("div"),
    controls,
    rpc,
    companies: [{ id: 10, name: "PT Nusantara Kopi" }],
    userId: 5,
    currentCompanyId: 10,
    editorLocale: { lang: "en_US", tz: "Asia/Jakarta" },
    action: { id: 2, name: "Restaurant & Kitchen", tag: "pos_restaurant.terminal", params: {} },
    restored: null,
    run: (job: () => Promise<void>) => { tasks.push(job()); },
    notice: vi.fn(),
    openMenuAction,
    open,
  } as unknown as ClientActionEnvironment;

  const bridge = new MockDeviceBridge();
  const mount = (params: Record<string, unknown>, restored: unknown = null) =>
    restaurantTerminal({...env, action: {...env.action, params}, restored}, { bridge, pollIntervalMs: 60_000 });
  let handle = await mount({});

  const flush = async () => {
    await Promise.all(tasks.splice(0, tasks.length));
    await new Promise(r => setTimeout(r, 20));
    await Promise.all(tasks.splice(0, tasks.length));
  };
  const findBtn = (label: string) => {
    const b = [...host.querySelectorAll("button")].find(btn => btn.textContent?.includes(label));
    expect(b, `button "${label}"`).toBeDefined();
    return b!;
  };

  if (currency === "IDR") {
    expect(host.textContent).toContain("Choose a restaurant register");
    findBtn("Gerai Jakarta").click(); await flush();
    const destination = open.mock.lastCall![0];
    expect(destination).toMatchObject({ tag: "pos_restaurant.terminal", params: { config_id: 7 } });
    handle.dispose(); handle = await mount(destination.params);
  }
  // Wiring: bootstrap() hands the environment's application language (not the browser's) to the custom-receipt
  // provider, next to the company of the register. Runs in both currencies; fails if forwarding is dropped.
  await flush();
  const receiptCall = receiptCalls.at(-1)!;
  expect(receiptCall[1]).toBe(10);
  expect(receiptCall[2]).toBe("en_US");
  // A failed refresh retains the last board and offers recovery without reloading the app.
  boardOffline = true;
  document.dispatchEvent(new Event("visibilitychange"));
  await flush();
  expect(host.textContent).toContain("Updates paused");
  expect(host.textContent).toContain("Meja 01");
  boardOffline = false;
  findBtn("Refresh").click();
  await flush();
  expect(host.textContent).not.toContain("Updates paused");

  expect(host.textContent).not.toContain("Arrange tables");
  if (currency === "IDR") {
    handle.dispose();
    handle = await mount({config_id: 7, can_manager: true});
    findBtn("Arrange tables").click();
    findBtn("Meja 01").click();
    findBtn("Meja 02").click();
    expect(host.querySelector(".pos-plan-title")?.textContent).toContain("Meja 02");
    findBtn("Discard layout").click();
    expect(savedPlan).toBe("");
    findBtn("Arrange tables").click();
    findBtn("Meja 01").dispatchEvent(new KeyboardEvent("keydown", {key:"ArrowDown", bubbles:true}));
    const capacity = host.querySelector<HTMLInputElement>('.pos-plan-editor input[max="1000"]')!;
    capacity.value = "8"; capacity.dispatchEvent(new Event("change"));
    findBtn("Save layout").click();
    await flush();
    expect(JSON.parse(savedPlan)).toEqual([[10,28,24,136,136,2],[11,204,16,168,136,0]]);
    handle.dispose();
    handle = await mount({config_id: 7});
    expect(host.querySelector('[data-shape="round"]')?.textContent).toContain("Meja 01");
    expect(host.textContent).not.toContain("Arrange tables");
  }
  // 1. Click Meja 01 to open check
  findBtn("Meja 01").click();
  await flush();
  expect(host.querySelector(".pos-check-pane h2")?.textContent).toBe("Meja 01");
  expect(host.querySelector(".pos-check-pane .pos-topbar-brand")?.getAttribute("title")).toBe("rev 1");
  const tabs = host.querySelectorAll<HTMLButtonElement>(".pos-mobile-tabs button");
  tabs[1]!.click();
  expect(host.querySelector(".pos-rest-order-layout")?.getAttribute("data-pane")).toBe("menu");
  host.querySelector<HTMLButtonElement>(".pos-mobile-tabs button")!.click();

  const search = host.querySelector<HTMLInputElement>('input[type="search"]')!;
  search.focus();
  const readsBeforeTyping = boardReads;
  document.dispatchEvent(new Event("visibilitychange"));
  await flush();
  expect(boardReads).toBe(readsBeforeTyping);
  expect(document.activeElement).toBe(search);
  search.blur();
  const symbol = currency === "USD" ? "$" : "Rp";
  expect(host.querySelector(".pos-product-price")?.textContent).toContain(symbol);

  // 2. Add item triggers simulated 409 revision conflict -> reloads rev 2 -> Confirm & Retry succeeds at rev 3!
  const note = host.querySelector<HTMLInputElement>('input[placeholder="Kitchen note (optional)"]')!;
  note.value = "Less ice"; note.dispatchEvent(new Event("input"));
  findBtn("Switch register").click();
  expect(host.textContent).toContain("Apply or clear the pending item change");
  findBtn("Back to dashboard").click();
  expect(openMenuAction).not.toHaveBeenCalled();
  expect(host.querySelector<HTMLInputElement>('input[placeholder="Kitchen note (optional)"]')?.value).toBe("Less ice");
  findBtn("Add Item").click();
  findBtn("Back to dashboard").click();
  expect(host.textContent).toContain("Finish the current operation");
  expect(openMenuAction).not.toHaveBeenCalled();
  await flush();
  expect(host.textContent).toContain("Check changed on another device");
  expect(host.textContent).toContain("latest rev #2");
  findBtn("Confirm & Retry").click();
  await flush();
  expect(host.textContent).toContain("Kelas Seduh Kopi");
  expect(host.querySelector(".pos-check-pane .pos-topbar-brand")?.getAttribute("title")).toBe("rev 3");

  if (currency === "IDR") {
    const saved = handle.captureState?.();
    findBtn("Switch register").click();
    expect(host.textContent).toContain("Choose a restaurant register");
    findBtn("Takeaway Sudirman").click(); await flush();
    let destination = open.mock.lastCall![0];
    expect(destination.params).toMatchObject({ config_id: 8 });
    handle.dispose(); handle = await mount(destination.params);
    expect(host.textContent).toContain("Takeaway morning");
    expect(host.textContent).not.toContain("Meja 01");
    findBtn("Retail Terminal").click(); await flush();
    expect(open.mock.lastCall![0]).toMatchObject({ tag: "point_of_sale.terminal", params: { config_id: 8 } });
    expect(open.mock.lastCall![0].params).not.toHaveProperty("session_id");
    findBtn("Switch register").click(); findBtn("Gerai Jakarta").click(); await flush();
    destination = open.mock.lastCall![0];
    handle.dispose(); handle = await mount(destination.params, saved);
    expect(host.querySelector(".pos-check-pane h2")?.textContent).toBe("Meja 01");
    expect(host.querySelector(".pos-check-pane .pos-topbar-brand")?.getAttribute("title")).toBe("rev 3");
    findBtn("Back to dashboard").click(); await flush();
    expect(openMenuAction).toHaveBeenCalledExactlyOnceWith("point_of_sale.config_board_window");
    openMenuAction.mockClear();
    handle.dispose(); handle = await mount({config_id: 7});
    findBtn("Meja 01").click(); await flush();
    expect(host.querySelector(".pos-check-pane h2")?.textContent).toBe("Meja 01");
    expect(host.querySelector(".pos-check-pane .pos-topbar-brand")?.getAttribute("title")).toBe("rev 3");
    expect(lines).toHaveLength(1);
    expect(addAttempts).toBe(2);
  }
  // 3. Send Course 1 dispatches kitchen print job
  findBtn("Send Course 1").click();
  await flush();
  expect(bridge.executedJobs).toHaveLength(1);
  expect(bridge.executedJobs[0]!.document_kind).toBe("kitchen_ticket");

  // 4. Switch to Kitchen Display -> Mark Ready -> Mark Served
  findBtn("Kitchen Display").click();
  await flush();
  findBtn("Mark Ready").click();
  await flush();
  expect(ticketState).toBe("ready");
  findBtn("Mark Served").click();
  await flush();
  expect(ticketState).toBe("served");

  // 5. Return to Floor -> reopen Meja 01 -> Split & Pay -> Confirm Checkout -> Receipt
  findBtn("Floor Plan").click();
  await flush();
  findBtn("Meja 01").click();
  await flush();
  findBtn("Split & Pay").click();
  await flush();
  findBtn("Add Tender").click();
  await flush();
  findBtn("Switch register").click();
  expect(host.textContent).toContain("Finish or cancel the payment before leaving the register.");
  findBtn("Back to dashboard").click();
  expect(openMenuAction).not.toHaveBeenCalled();
  findBtn("Confirm Checkout").click();
  await flush();
  expect(host.textContent).toContain("POS/10/31/reg-jkt-6c425ac0");

  expect(host.querySelector(".pos-receipt-paper")?.textContent).toContain(symbol);
  const submit = vi.spyOn(bridge, "submitPrint");
  findBtn("Print").click();
  await flush();
  expect(submit.mock.lastCall?.[0]).toMatchObject({copy_status:"original", printer_id:"receipt-80", open_drawer:false});
  findBtn("Reprint").click();
  await flush();
  expect(submit.mock.lastCall?.[0]).toMatchObject({copy_status:"duplicate", receipt:{duplicate:true}, open_drawer:false});
  const reprinted = Date.parse(submit.mock.lastCall![0].receipt!.duplicateAt!.replace(" ", "T") + "+07:00");
  expect(Math.abs(reprinted - Date.now())).toBeLessThan(60_000);
  findBtn("Back to dashboard").click();
  await flush();
  expect(openMenuAction).toHaveBeenCalledExactlyOnceWith("point_of_sale.config_board_window");
  handle.dispose();
  expect(host.children.length).toBe(0);
});

type Row = Record<string, unknown>;
type Answers = Record<string, (body: Row) => unknown>;

/** A dining room with two stations and a server in memory, seen by Rina (5), who runs the shift, or by a waiter. */
async function diningRoom(answers: Answers = {}, userId = 5) {
  const host = document.createElement("main");
  document.body.append(host);
  const checks: Row[] = [];
  const lines: Row[] = [];
  const tickets: Row[] = [];
  const calls: { path: string; body: Row }[] = [];
  const [course] = JAKARTA_CATALOG_FIXTURE.products;
  const catalog = { ...JAKARTA_CATALOG_FIXTURE, products: [
    ...JAKARTA_CATALOG_FIXTURE.products,
    { ...course, product_id: 61, name: "Mesin Espresso", barcode: "8990000000611", storable: true, tracking: "serial" },
    { ...course, product_id: 62, name: "Paket Kantor", barcode: "8990000000628", bundle_unavailable: "Choose the contents." },
  ] };
  let shift: Row | null = { id: 31, name: "Shift Pagi", cashier_id: [5, "Rina Wijaya"], state: "open" };
  const wanted = (body: Row, field: string) => (body["domain"] as unknown[][]).find(f => f[0] === field)?.[2];
  const known: Answers = {
    "pos.config/search_read": () => [{
      id: 7, name: "Gerai Jakarta", code: "JKT-01", company_id: [10, "PT Nusantara Kopi"], currency_id: [12, "IDR"],
      membership_program_id: [21, "Contoh"], cash_tolerance: "1000", shift_status: "Open", shift_cashier_id: [5, "Rina Wijaya"],
      shift_sales: "0", shift_refunds: "0", last_variance: "0",
    }],
    "res.currency/read": () => [{ symbol: "Rp", position: "before" }],
    "pos.config/dining_shift_v1": body => ({
      session: shift, catalog: shift && body["known_session_id"] !== shift["id"] ? catalog : null,
    }),
    "pos.restaurant.floor/search_read": () => [{ id: 1, name: "Ruang Makan", config_id: [7, "Gerai Jakarta"], sequence: 10, table_layout: "" }],
    "pos.restaurant.table/search_read": () => [
      { id: 10, name: "Meja 01", floor_id: [1, "Ruang Makan"], seats: 4 },
      { id: 11, name: "Meja 02", floor_id: [1, "Ruang Makan"], seats: 6 },
    ],
    "pos.restaurant.station/search_read": () => [
      { id: 1, name: "Dapur Utama", config_id: [7, "Gerai Jakarta"] },
      { id: 2, name: "Bar Minuman", config_id: [7, "Gerai Jakarta"] },
    ],
    "pos.restaurant.check/search_read": body => {
      expect(wanted(body, "config_id")).toBe(7);
      return checks.filter(c => c["state"] === "open" || c["state"] === "paid");
    },
    "pos.restaurant.check/read": body => checks.filter(c => c["id"] === (body["ids"] as number[])[0]),
    "pos.restaurant.line/search_read": body => lines.filter(l => (l["check_id"] as unknown[])[0] === wanted(body, "check_id")),
    "pos.restaurant.ticket/search_read": body => {
      const states = wanted(body, "state") as unknown[] | undefined;
      const after = Number(wanted(body, "id") ?? 0);
      const page = tickets.filter(tk => (wanted(body, "line_id.check_id") as unknown[]).includes((tk["check_id"] as unknown[])[0])
        && (!states || states.includes(tk["state"])) && Number(tk["id"]) > after);
      if (body["order"] === "id desc") page.reverse();
      return page.slice(0, Number(body["limit"]));
    },
    ...answers,
  };
  const fetcher = async (input: RequestInfo | URL, init?: RequestInit) => {
    const path = String(input).split("/").slice(-2).join("/");
    const body = JSON.parse(String(init?.body ?? "{}")) as Row;
    const answer = known[path];
    if (!answer) throw new Error(`Unhandled Restaurant RPC ${path}`);
    calls.push({ path, body });
    return new Response(JSON.stringify(answer(body)), { headers: { "Content-Type": "application/json" } });
  };
  const tasks: Promise<unknown>[] = [];
  const bridge = new MockDeviceBridge();
  const env = {
    host, panel: document.createElement("div"), controls: document.createElement("div"),
    rpc: new RpcClient(fetcher, () => {}), companies: [{ id: 10, name: "PT Nusantara Kopi" }], userId, currentCompanyId: 10,
    editorLocale: { lang: "en_US", tz: "Asia/Jakarta" },
    action: { id: 2, name: "Restaurant & Kitchen", tag: "pos_restaurant.terminal", params: {} },
    restored: null, run: (job: () => Promise<void>) => { tasks.push(job()); }, notice: vi.fn(), open: vi.fn(),
  } as unknown as ClientActionEnvironment;
  const flush = async () => {
    await Promise.all(tasks.splice(0));
    await new Promise(resolve => setTimeout(resolve, 20));
    await Promise.all(tasks.splice(0));
  };
  const room = {
    host, checks, lines, tickets, calls, bridge, flush,
    setShift(next: Row | null) { shift = next; },
    async start() {
      room.handle = await restaurantTerminal(env, { bridge, pollIntervalMs: 60_000 });
      await flush();
    },
    handle: undefined as Awaited<ReturnType<typeof restaurantTerminal>> | undefined,
    button(label: string, scope: ParentNode = host) {
      const found = [...scope.querySelectorAll("button")].find(b => b.textContent?.includes(label));
      expect(found, `button "${label}"`).toBeDefined();
      return found!;
    },
    async press(label: string, scope?: ParentNode) { room.button(label, scope).click(); await flush(); },
    async refresh() { document.dispatchEvent(new Event("visibilitychange")); await flush(); },
    check(id: number, name: string, table: [number, string] | null, more: Row = {}) {
      checks.push({
        id, name, session_id: [31, "Shift Pagi"], config_id: [7, "Gerai Jakarta"], table_id: table,
        service_mode: table ? "dine_in" : "takeaway", guests: 2, revision: 1, state: "open", order_id: null,
        create_date: "2026-11-29 12:00:00", ...more,
      });
    },
    line(id: number, check: [number, string], product: [number, string], station: [number, string], qty: string) {
      lines.push({ id, check_id: check, product_id: product, station_id: station, course: 1, qty, note: "" });
    },
    ticket(id: number, line: Row, more: Row = {}) {
      tickets.push({
        id, check_id: line["check_id"], line_id: [line["id"], (line["product_id"] as unknown[])[1]], station_id: line["station_id"],
        course: 1, qty: line["qty"], cancelled_qty: "0", note: "", state: "sent", create_date: "2026-11-29 12:05:00", ...more,
      });
    },
  };
  return room;
}

const kitchen: [number, string] = [1, "Dapur Utama"];
const bar: [number, string] = [2, "Bar Minuman"];
const rice: [number, string] = [47, "Nasi Goreng"];
const noodles: [number, string] = [48, "Mie Goreng"];

test("A takeaway register without a station explains how to enable ordering", async () => {
  const room = await diningRoom({ "pos.restaurant.station/search_read": () => [] });
  room.check(43, "Takeaway #1", null);
  await room.start();
  await room.press("Takeaway #1");
  await room.press("Add Item");
  expect(room.host.textContent).toContain("Ask a Retail Manager to add a Preparation Station for this register.");
  expect(room.calls.some(call => call.path.endsWith("add_item_v1"))).toBe(false);
  room.handle!.dispose();
});

test("The kitchen pages past a busy queue and limits only served history", async () => {
  const room = await diningRoom();
  room.check(40, "Meja 01", [10, "Meja 01"]);
  room.line(411, [40, "Meja 01"], rice, kitchen, "1");
  await room.start();
  for (let i = 1; i <= 501; i++) room.ticket(i, room.lines[0]!, { state: "served" });
  for (let i = 502; i <= 1002; i++) room.ticket(i, room.lines[0]!);
  await room.refresh();
  expect(room.host.querySelector('[aria-live="polite"]')!.textContent).toBe("New kitchen tickets: 501");
  const pages = room.calls.filter(call => call.path.endsWith("ticket/search_read")).map(call => call.body);
  expect(pages.find(body => body["order"] === "id desc")!["domain"]).toContainEqual(["state", "in", ["served"]]);
  expect(pages.at(-1)!["domain"]).toContainEqual(["id", ">", 1001]);
  room.handle!.dispose();
});

test("The kitchen sees the table and the remaining portions of every ticket, hears the first order and prints copies", async () => {
  const room = await diningRoom();
  room.check(40, "Meja 01", [10, "Meja 01"]);
  room.check(41, "Pak Budi", [11, "Meja 02"]);
  room.check(42, "Takeaway #3", null);
  await room.start();
  await room.press("Kitchen Display");
  const live = room.host.querySelector('[aria-live="polite"]')!;
  expect(live.textContent).toBe("");

  // The queue was empty until now, and still the first order is announced.
  room.line(411, [40, "Meja 01"], rice, kitchen, "3");
  room.line(412, [41, "Pak Budi"], noodles, kitchen, "1");
  room.line(413, [42, "Takeaway #3"], noodles, bar, "2");
  room.ticket(701, room.lines[0]!, { cancelled_qty: "1", note: "Pedas" });
  room.ticket(702, room.lines[1]!);
  room.ticket(703, room.lines[2]!);
  await room.refresh();
  expect(live.textContent).toBe("New kitchen tickets: 3");
  expect([...room.host.querySelectorAll(".pos-kds-banner-title")].map(e => e.textContent))
    .toEqual(["Meja 01", "Meja 02 · Pak Budi", "Takeaway #3"]);
  const [first] = room.host.querySelectorAll(".pos-kds-card");
  expect(first!.querySelector(".pos-kds-item")?.textContent).toBe("2 × Nasi Goreng");
  expect(first!.textContent).toContain("Cancelled: 1");

  await room.press("Print slip", first!);
  const slip = room.bridge.executedJobs[0]!;
  expect(slip).toMatchObject({
    printer_id: "kitchen-main", copy_status: "duplicate",
    kitchenTicket: { kind: "copy", tableLabel: "Meja 01", items: [{ name: "Nasi Goreng", qty: "2", note: "Pedas" }] },
  });
  const minutes = (clock: string) => Number(clock.slice(0, 2)) * 60 + Number(clock.slice(3, 5));
  const jakarta = new Date(Date.now() + 7 * 3_600_000).toISOString().slice(11);
  const late = Math.abs(minutes(jakarta) - minutes(slip.kitchenTicket!.timestamp));
  expect(Math.min(late, 1440 - late)).toBeLessThanOrEqual(1);
  room.handle!.dispose();
});

test("A failed kitchen slip can be printed again, and cancelled portions print too", async () => {
  const room = await diningRoom({
    "pos.restaurant.check/send_course_v1": () => {
      room.lines.forEach((line, i) => room.ticket(701 + i, line));
      room.checks[0]!["revision"] = 2;
      return { revision: 2, ticket_ids: [701, 702] };
    },
    "pos.restaurant.check/change_quantity_v1": body => {
      expect(body).toMatchObject({ line_id: 411, qty: "1" });
      room.lines[0]!["qty"] = "1";
      room.tickets[0]!["cancelled_qty"] = "1";
      room.checks[0]!["revision"] = 3;
      return 3;
    },
    "pos.restaurant.check/cancel_check_v1": () => {
      for (const ticket of room.tickets) Object.assign(ticket, { cancelled_qty: ticket["qty"], state: "cancelled" });
      Object.assign(room.checks[0]!, { state: "cancelled", revision: 4 });
      return 4;
    },
  });
  room.check(40, "Meja 01", [10, "Meja 01"]);
  room.line(411, [40, "Meja 01"], rice, kitchen, "2");
  room.line(412, [40, "Meja 01"], noodles, bar, "2");
  await room.start();
  await room.press("Meja 01");

  room.bridge.setPrinterStatus("kitchen-bar", { paperStatus: "out" });
  await room.press("Send Course 1");
  expect(room.bridge.executedJobs.map(job => job.printer_id)).toEqual(["kitchen-main"]);
  expect(room.host.textContent).toContain("Slip #702 for Bar Minuman did not print: Printer paper is out.");
  expect(room.handle!.edits!.dirty()).toBe(true);
  room.bridge.setPrinterStatus("kitchen-bar", { paperStatus: "ok" });
  await room.press("Print again");
  expect(room.bridge.executedJobs.at(-1)).toMatchObject({
    printer_id: "kitchen-bar", copy_status: "original", kitchenTicket: { items: [{ name: "Mie Goreng", qty: "2" }] },
  });
  expect(room.host.textContent).not.toContain("did not print");

  await room.press("−");
  expect(room.bridge.executedJobs).toHaveLength(3);
  expect(room.bridge.executedJobs[2]).toMatchObject({
    printer_id: "kitchen-main", kitchenTicket: { kind: "cancel", items: [{ name: "Nasi Goreng", qty: "1" }] },
  });

  await room.press("Table Tools");
  await room.press("Cancel Check");
  await room.press("Confirm Cancel?");
  expect(room.bridge.executedJobs.slice(3).map(job => job.kitchenTicket)).toMatchObject([
    { kind: "cancel", stationName: "Dapur Utama", items: [{ qty: "1" }] },
    { kind: "cancel", stationName: "Bar Minuman", items: [{ qty: "2" }] },
  ]);
  room.handle!.dispose();
});

test("The cashier says who had what, and every guest gets a bill before paying", async () => {
  const price: Record<string, number> = { "item-411": 40_000, "item-412": 35_000 };
  const splits: unknown[] = [];
  const room = await diningRoom({
    "pos.restaurant.check/quote_bills_v1": body => {
      const plan = body["split"] ? JSON.parse(String(body["split"])) as { items: Record<string, string>[] } : null;
      splits.push(plan);
      const bills = plan?.items ?? [{ "item-411": "1", "item-412": "1" }];
      const line = (key: string, name: string) => ({
        key, product_id: 47, name, uom_id: 1, qty: "1", unit_price: String(price[key]), discount: "0",
        net: String(price[key]), tax: "0", total: String(price[key]), is_gift: false,
      });
      return {
        revision: 1,
        quote: {
          version: 1, business_date: "2026-11-29", rounding: "1", partner_id: null,
          lines: [line("item-411", "Nasi Goreng"), line("item-412", "Mie Goreng")],
          total: "75000", tax: "0", discount: "0",
          promotion: { applications: [], rejected: [], total: "75000", discount: "0" },
        },
        bills: bills.map(items => {
          const total = String(Object.keys(items).reduce((sum, key) => sum + price[key]!, 0));
          const lines = Object.fromEntries(Object.entries(items).map(([key, qty]) =>
            [key, { qty, total: String(price[key]), tax: "0", discount: "0" }]));
          return { items, lines, total, net: total, tax: "0", discount: "0" };
        }),
      };
    },
  });
  room.check(40, "Meja 01", [10, "Meja 01"]);
  room.line(411, [40, "Meja 01"], rice, kitchen, "1");
  room.line(412, [40, "Meja 01"], noodles, kitchen, "1");
  await room.start();
  await room.press("Meja 01");
  await room.press("Split & Pay");
  await room.press("Print bills");
  expect(room.bridge.executedJobs[0]!.receipt).toMatchObject({ state: "bill", receiptNumber: "Meja 01", total: "75000", payments: [] });

  await room.press("Split by Item");
  await room.press("Preview Bills");
  expect(room.host.textContent).toContain("Bill 2 has no items.");
  const share = room.host.querySelector<HTMLInputElement>('input[aria-label="Quantity of Mie Goreng on bill 2"]')!;
  share.value = "2"; share.dispatchEvent(new Event("input"));
  await room.press("Preview Bills");
  expect(room.host.textContent).toContain("at most 1 × Mie Goreng");
  const again = room.host.querySelector<HTMLInputElement>('input[aria-label="Quantity of Mie Goreng on bill 2"]')!;
  again.value = "1"; again.dispatchEvent(new Event("input"));
  await room.press("Print bills");
  expect(room.host.textContent).toContain("Choose Preview Bills first");
  expect(room.bridge.executedJobs).toHaveLength(1);
  await room.press("Preview Bills");
  expect(splits.at(-1)).toEqual({ items: [{ "item-411": "1" }, { "item-412": "1" }] });
  await room.press("Print bills");
  expect(room.bridge.executedJobs.slice(1).map(job => job.receipt)).toMatchObject([
    { state: "bill", receiptNumber: "Meja 01 · 1/2", subtotal: "40000", total: "40000", lines: [{ name: "Nasi Goreng", qty: "1" }] },
    { state: "bill", receiptNumber: "Meja 01 · 2/2", subtotal: "35000", total: "35000", lines: [{ name: "Mie Goreng", qty: "1" }] },
  ]);
  expect(room.calls.some(call => call.path.endsWith("checkout_v1"))).toBe(false);
  room.handle!.dispose();
});

test("Cash checkout rounds once for the receipt and keeps the quoted food total", async () => {
  const quote = {
    ...RESTAURANT_QUOTE_BILLS_FIXTURE.quote, total: "13702.95", rounding: "0.01",
    cash_rule: { method: "HALF-UP", step: "100" },
  };
  const room = await diningRoom({
    "pos.restaurant.check/quote_bills_v1": () => ({
      revision: 1, quote, bills: [{ ...RESTAURANT_QUOTE_BILLS_FIXTURE.bills[0], total: quote.total }],
    }),
    "pos.restaurant.check/checkout_v1": () => RESTAURANT_CHECKOUT_FIXTURE,
    "pos.order/receipt_v1": () => ({ ...JAKARTA_RECEIPT_FIXTURE, ...quote, signed_total: quote.total, cash_rounding: "-2.95" }),
  });
  room.check(40, "Meja 01", [10, "Meja 01"]);
  room.line(411, [40, "Meja 01"], rice, kitchen, "1");
  await room.start();
  await room.press("Meja 01");
  await room.press("Split & Pay");
  const amount = () => room.host.querySelector<HTMLInputElement>(".pos-input-amount")!.value;
  expect(amount()).toBe("13700");
  await room.press("QRIS");
  expect(amount()).toBe("13702.95");
  await room.press("Tunai");
  await room.press("Add Tender");
  await room.press("Confirm Checkout");
  const checkout = room.calls.find(call => call.path.endsWith("checkout_v1"))!;
  expect(JSON.parse(String(checkout.body["options"]))).toMatchObject({
    expected_total: "13702.95", expected_cash_rounding: "-2.95", payments: [{ method_id: 8, amount: "13700" }],
  });
  room.handle!.dispose();
});

test("A restaurant checkout re-quotes for the selected customer, card and invoice", async () => {
  const quotes: Row[] = [];
  const room = await diningRoom({
    "res.partner/search_read": () => [{ id: 15, name: "Contoh Customer" }],
    "membership.card/search_read": body => {
      expect(body["domain"]).toContainEqual(["program_id", "=", 21]);
      return [{ id: 52, partner_id: [16, "Contoh Member"], program_id: [21, "Contoh"], balance: "0", active: true }];
    },
    "pos.restaurant.check/quote_bills_v1": body => {
      const options = JSON.parse(String(body["options"])) as Row;
      quotes.push(options);
      return { ...RESTAURANT_QUOTE_BILLS_FIXTURE, revision: 1 };
    },
    "pos.restaurant.check/checkout_v1": () => RESTAURANT_CHECKOUT_FIXTURE,
    "pos.order/receipt_v1": () => JAKARTA_RECEIPT_FIXTURE,
  });
  room.check(40, "Meja 01", [10, "Meja 01"]);
  room.line(411, [40, "Meja 01"], rice, kitchen, "1");
  await room.start();
  await room.press("Meja 01");
  await room.press("Split & Pay");
  await room.press("Customer");
  await room.press("Contoh Customer");
  expect(quotes.at(-1)).toMatchObject({ partner_id: 15, invoice: false });
  await room.press("Remove");
  expect(quotes.at(-1)).not.toHaveProperty("partner_id");
  await room.press("Member");
  await room.press("Contoh Member");
  expect(quotes.at(-1)).toMatchObject({ partner_id: 16, member_id: 52, invoice: false });
  room.host.querySelector<HTMLInputElement>('.pos-checkbox-row input')!.click();
  await room.flush();
  const expected = { partner_id: 16, member_id: 52, invoice: true };
  expect(quotes.at(-1)).toMatchObject(expected);
  await room.press("Add Tender");
  await room.press("Confirm Checkout");
  const checkout = room.calls.find(call => call.path.endsWith("checkout_v1"))!;
  expect(JSON.parse(String(checkout.body["options"]))).toMatchObject(expected);
  room.handle!.dispose();
});

test("A voucher reservation survives a lost reply, releases on cancellation and submits with its reference", async () => {
  const references: unknown[] = [];
  const releases: Row[] = [];
  const room = await diningRoom({
    "pos.restaurant.check/quote_bills_v1": () => ({ ...RESTAURANT_QUOTE_BILLS_FIXTURE, revision: 1 }),
    "membership.voucher/reserve_v1": body => {
      references.push(body["reference"]);
      if (references.length === 1) throw new TypeError("Reply lost");
      return 61;
    },
    "membership.voucher/release_v1": body => { releases.push(body); return null; },
    "pos.restaurant.check/checkout_v1": () => RESTAURANT_CHECKOUT_FIXTURE,
    "pos.order/receipt_v1": () => JAKARTA_RECEIPT_FIXTURE,
  });
  room.check(40, "Meja 01", [10, "Meja 01"]);
  room.line(411, [40, "Meja 01"], rice, kitchen, "1");
  await room.start();
  await room.press("Meja 01");
  const reserve = async () => {
    room.host.querySelector<HTMLInputElement>('input[placeholder="Voucher code"]')!.value = "CONT-OH";
    await room.press("Reserve Voucher");
  };
  await room.press("Split & Pay");
  await room.press("Voucher Sahabat");
  await reserve();
  await reserve();
  expect(references[1]).toEqual(references[0]);
  await room.press("Cancel payment");
  expect(releases).toMatchObject([{ ids: [61], reference: references[0] }]);
  await room.press("Split & Pay");
  await room.press("Voucher Sahabat");
  await reserve();
  expect(references[2]).not.toEqual(references[0]);
  await room.press("Confirm Checkout");
  const checkout = room.calls.find(call => call.path.endsWith("checkout_v1"))!;
  expect(JSON.parse(String(checkout.body["options"]))).toMatchObject({
    payments: [{ method_id: 10, voucher_id: 61, reservation: references[2] }],
  });
  expect(releases).toHaveLength(1);
  room.handle!.dispose();
});

test("An all-served confirmation frees a paid table from the check screen", async () => {
  const room = await diningRoom({
    "pos.restaurant.check/serve_all_v1": body => {
      expect(body).toMatchObject({ ids: [40], expected_revision: 3 });
      Object.assign(room.checks[0]!, { state: "closed", revision: 4 });
      return 4;
    },
  });
  room.check(40, "Meja 01", [10, "Meja 01"], { state: "paid", revision: 3 });
  room.line(411, [40, "Meja 01"], rice, kitchen, "1");
  room.ticket(701, room.lines[0]!);
  await room.start();
  await room.press("Meja 01");
  await room.press("All served");
  expect(room.button("Meja 01").textContent).toContain("Available");
  room.handle!.dispose();
});

test("Table Tools corrects the guest count on the current check", async () => {
  const room = await diningRoom({
    "pos.restaurant.check/set_guests_v1": body => {
      expect(body).toMatchObject({ ids: [40], expected_revision: 1, guests: 4 });
      Object.assign(room.checks[0]!, { guests: 4, revision: 2 });
      return 2;
    },
  });
  room.check(40, "Meja 01", [10, "Meja 01"]);
  await room.start();
  await room.press("Meja 01");
  await room.press("Table Tools");
  room.host.querySelector<HTMLInputElement>('input[aria-label="Number of guests"]')!.value = "4";
  await room.press("Set guests");
  expect(room.host.textContent).toContain("Guests: 4");
  room.handle!.dispose();
});

test("A waiter serves on a colleague's shift but leaves the payment to her", async () => {
  const room = await diningRoom({
    "pos.session/open_check_v1": body => {
      room.check(43, "Takeaway #1", null);
      expect(body).toMatchObject({ ids: [31], name: "", table_id: null });
      return { check_id: 43, revision: 1 };
    },
  }, 6);
  await room.start();
  expect(room.host.textContent).toContain("Rina Wijaya");
  await room.press("New Takeaway");
  expect(room.host.querySelector(".pos-check-pane h2")?.textContent).toBe("Takeaway #1");
  const menu = [...room.host.querySelectorAll(".pos-product-name")].map(name => name.textContent);
  expect(menu).toEqual(JAKARTA_CATALOG_FIXTURE.products.map(product => product.name));
  room.line(431, [43, "Takeaway #1"], rice, kitchen, "1");
  await room.refresh();
  expect(room.button("Split & Pay").disabled).toBe(true);
  expect(room.host.textContent).toContain("Only Rina Wijaya or a retail manager takes payments");
  await room.press("Floor Plan");
  expect(room.host.textContent).not.toContain("Hand over checks");
  room.handle!.dispose();
});

test("Open checks go to the next shift, and the kitchen keeps seeing them", async () => {
  const room = await diningRoom({
    "pos.session/handover_shifts_v1": () => [
      { id: 32, name: "Shift Sore", cashier: "Budi", starts_at: "2026-11-29 08:00:00" },
      { id: 33, name: "Shift Malam", cashier: "Sari", starts_at: "2026-11-29 14:00:00" },
    ],
    "pos.session/hand_over_checks_v1": body => {
      expect(body).toMatchObject({ ids: [31], target_session_id: 33 });
      room.checks[0]!["session_id"] = [33, "Shift Malam"];
      return 1;
    },
  });
  room.check(40, "Meja 01", [10, "Meja 01"]);
  room.line(411, [40, "Meja 01"], rice, kitchen, "1");
  room.ticket(701, room.lines[0]!);
  await room.start();
  await room.press("Hand over checks");
  expect(room.host.querySelector("option")?.textContent).toBe("Shift Sore · Budi · 2026-11-29 15:00");
  // The floor redraws itself every few seconds. The chosen shift must survive that.
  const nextShift = () => room.host.querySelector<HTMLSelectElement>('select[aria-label="Next shift"]')!;
  const chosen = nextShift();
  chosen.focus();
  chosen.value = "33"; chosen.dispatchEvent(new Event("change"));
  chosen.blur();
  await room.refresh();
  expect(nextShift()).not.toBe(chosen);
  expect(nextShift().value).toBe("33");
  room.button("Hand over", room.host.querySelector(".pos-alert")!).click();
  await room.flush();
  expect(room.host.textContent).toContain("Checks handed over: 1.");
  expect(room.host.textContent).not.toContain("Hand over checks");

  room.setShift(null);
  await room.refresh();
  expect(room.host.textContent).toContain("Open a POS shift first");
  await room.press("Kitchen Display");
  expect(room.host.querySelector(".pos-kds-item")?.textContent).toBe("1 × Nasi Goreng");
  room.handle!.dispose();
});
