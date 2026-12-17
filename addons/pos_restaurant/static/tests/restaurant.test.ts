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
    if (path.endsWith("/pos.session/search_read")) {
      return ok([{
        id: takeaway ? 32 : 31, name: takeaway ? "Takeaway morning" : "JKT-01 Shift Pagi", config_id: takeaway ? [8, "Takeaway Sudirman"] : [7, "Gerai Jakarta"],
        company_id: [10, "PT Nusantara Kopi"], cashier_id: takeaway ? [6, "Dewi"] : [5, "Rina Wijaya"],
        currency_id: [12, currency], state: "open",
        starts_at: "2026-11-29 08:00:00", ends_at: "2026-11-29 17:00:00",
        opening_cash: "200000", counted_cash: "0", expected_cash: "0",
        cash_difference: "0", sales: "0", refunds: "0", closing_note: "", move_id: null,
      }]);
    }
    if (path.endsWith("/res.currency/read")) return ok([{ symbol: currency === "USD" ? "$" : "Rp", position: "before" }]);
    if (path.endsWith("/pos.session/catalog_v1")) return ok(JAKARTA_CATALOG_FIXTURE);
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
      if (filters?.some(f => f[0] === "session_id" && f[2] === 32)) return ok([]);
      return ok(lines.length > 0 || checkRev > 1 ? [checkRow()] : []);
    }
    if (path.endsWith("/pos.restaurant.check/read")) return ok([checkRow()]);
    if (path.endsWith("/pos.session/open_check_v1")) {
      checkRev = 1;
      return ok({ check_id: 40, revision: 1 });
    }
    if (path.endsWith("/pos.restaurant.line/search_read")) return ok(lines);
    if (path.endsWith("/pos.restaurant.line/read")) return ok([{ id: 41, check_id: [40, "Meja 01"] }]);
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
  findBtn("Back to dashboard").click();
  await flush();
  expect(openMenuAction).toHaveBeenCalledExactlyOnceWith("point_of_sale.config_board_window");
  handle.dispose();
  expect(host.children.length).toBe(0);
});
