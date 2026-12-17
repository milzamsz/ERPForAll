/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
import { afterEach, expect, test, vi } from "vitest";
import { registerPrintLayouts, type ClientActionEnvironment } from "@erpforall/client";
import { RpcClient } from "../../../web/static/src/client/transport.js";
import { MockDeviceBridge } from "../src/devices.js";
import { MemoryPosStorage, partitionKey } from "../src/storage.js";
import { terminal } from "../src/terminal.js";
import {
  JAKARTA_CATALOG_FIXTURE,
  OFFICE_BUNDLE_FIXTURE,
  JAKARTA_QUOTE_FIXTURE,
  JAKARTA_RECEIPT_FIXTURE,
  JAKARTA_SUBMIT_FIXTURE,
} from "./fixtures.js";

afterEach(() => {
  document.body.replaceChildren();
});

const partition = partitionKey({ origin: location.origin, userId: 5, companyId: 10, configId: 7, sessionId: 31 });

// A print layout provider that only records the arguments the terminal hands it: the receipt decorator stays
// undefined, so every path in this file behaves exactly as without a provider (QA wiring check, not behaviour).
const receiptCalls: unknown[][] = [];
registerPrintLayouts({
  source: "qa-locale-probe",
  reports: async () => [],
  receipt: (...args: unknown[]) => { receiptCalls.push(args); return Promise.resolve(undefined); },
});

async function openTestShift(options: {
  submit?: () => Response;
  bundles?: boolean;
  cashMovement?: (key: string | null) => Response;
  storage?: MemoryPosStorage;
  alreadyOpen?: boolean;
  manager?: boolean;
  select?: boolean;
  journalReadable?: boolean;
  restoredSession?: number;
  otherCashier?: "open" | "scheduled";
  ownVisible?: boolean;
  longHistory?: boolean;
} = {}) {
  const host = document.createElement("main");
  const controls = document.createElement("div");
  document.body.append(controls, host);

  let sessionState: "scheduled" | "open" | "closed" = options.alreadyOpen ? "open" : "scheduled";
  let submitCalls = 0;
  let lastSubmitKey: string | null = null;
  let closeCalled = false;

  const sessionRow = () => ({
    id: 31,
    name: "JKT-01 Shift Pagi",
    config_id: [7, "Gerai Jakarta"],
    company_id: [10, "PT Nusantara Kopi"],
    cashier_id: [5, "Rina Wijaya"],
    currency_id: [12, "IDR"],
    state: sessionState,
    starts_at: "2026-11-29 08:00:00",
    ends_at: "2026-11-29 17:00:00",
    opening_cash: "200000",
    counted_cash: sessionState === "closed" ? "290000" : "0",
    expected_cash: sessionState === "closed" ? "290000" : "0",
    cash_difference: "0",
    sales: submitCalls > 0 ? "90000" : "0",
    refunds: "0",
    closing_note: "",
    closing_journal_id: sessionState === "closed" && options.journalReadable !== false ? [500, "GPOS/2026/0001"] : null,
  });

  const fetcher = vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
    const path = String(input);
    const body = JSON.parse(String(init?.body ?? "{}")) as Record<string, unknown>;
    const ok = (data: unknown) => new Response(JSON.stringify(data), { headers: { "Content-Type": "application/json" } });

    if (path.endsWith("/pos.config/search_read")) {
      return ok([{
        id: 7, name: "Gerai Jakarta", code: "JKT-01",
        company_id: [10, "PT Nusantara Kopi"], currency_id: [12, "IDR"],
        membership_program_id: [2, "Sahabat Kopi"], cash_tolerance: "1000",
        shift_status: options.otherCashier === "open" ? "Open" : "Scheduled",
        shift_cashier_id: options.otherCashier === "open" ? [6, "Dewi"] : [5, "Rina Wijaya"],
        shift_sales: "0", shift_refunds: "0", last_variance: "0",
      }]);
    }
    if (path.endsWith("/pos.session/search_read")) {
      if (options.longHistory && !JSON.stringify(body.domain).includes('"state"')) {
        return ok(Array.from({ length: 50 }, (_, index) => ({ ...sessionRow(), id: index + 100, state: "closed" })));
      }
      const other = options.otherCashier ? [{ ...sessionRow(), id: 89, cashier_id: [6, "Dewi"], state: options.otherCashier }] : [];
      // Include the foreign row even if the requested domain is narrow to exercise stale responses.
      return ok([...other, ...(options.ownVisible === false ? [] : [sessionRow()])]);
    }
    if (path.endsWith("/pos.session/read")) return ok([sessionRow()]);
    if (path.endsWith("/pos.session/action_open")) { sessionState = "open"; return ok(null); }
    if (path.endsWith("/res.currency/read")) return ok([{ id: 12, symbol: "Rp", position: "before" }]);
    if (path.endsWith("/membership.program/read")) return ok([{ id: 2, earn_step: "10000", point_value: "100" }]);
    if (path.endsWith("/pos.session/catalog_v2")) {
      return ok(options.bundles
        ? { ...JAKARTA_CATALOG_FIXTURE, version: 2, products: [OFFICE_BUNDLE_FIXTURE] }
        : JAKARTA_CATALOG_FIXTURE);
    }
    if (path.endsWith("/pos.session/quote_v1")) return ok(JAKARTA_QUOTE_FIXTURE);
    if (path.endsWith("/membership.card/search_read")) {
      return ok([{ id: 12, name: "SAHABAT-0001", phone: "08123456789", partner_id: [101, "Budi Santoso"], program_id: [2, "Sahabat Kopi"], balance: "10", active: true }]);
    }
    if (path.endsWith("/pos.session/submit_v1")) {
      submitCalls++;
      lastSubmitKey = new Headers(init?.headers).get("idempotency-key");
      return options.submit?.() ?? ok(JAKARTA_SUBMIT_FIXTURE);
    }
    if (path.endsWith("/pos.order/receipt_v1")) return ok(JAKARTA_RECEIPT_FIXTURE);
    if (path.endsWith("/pos.session/cash_movement_v1") && options.cashMovement) {
      return options.cashMovement(new Headers(init?.headers).get("idempotency-key"));
    }
    if (path.endsWith("/pos.cash.event/search_read")) return ok([]);
    if (path.endsWith("/pos.session/close_v1")) {
      expect(body["counted"]).toBe("290000");
      sessionState = "closed";
      closeCalled = true;
      return ok(null);
    }
    throw new Error(`Unhandled RPC ${path}`);
  });

  const rpc = new RpcClient(fetcher, () => {});
  const tasks: Promise<unknown>[] = [];
  const openMenuAction = vi.fn(async () => {});
  const env = {
    host,
    panel: document.createElement("div"),
    controls,
    rpc,
    companies: [{ id: 10, name: "PT Nusantara Kopi" }],
    userId: 5,
    currentCompanyId: 10,
    editorLocale: { lang: "en_US", tz: "Asia/Jakarta" },
    action: {
      id: 1,
      name: "POS Terminal",
      tag: "point_of_sale.terminal",
      params: { can_returns: true, can_manager: options.manager !== false, can_member_service: false, restaurant_installed: false },
    },
    restored: options.restoredSession ? { configId: 7, sessionId: options.restoredSession } : null,
    run: (job: () => Promise<void>) => { tasks.push(job()); },
    notice: vi.fn(),
    open: vi.fn(async () => {}),
    openAction: vi.fn(async () => {}),
    openMenuAction,
  } as unknown as ClientActionEnvironment;

  const storage = options.storage ?? new MemoryPosStorage(true);
  const bridge = new MockDeviceBridge();
  const handle = await terminal(env, { storage, bridge, initialOnline: true });

  const flush = async () => {
    await Promise.all(tasks.splice(0, tasks.length));
    await new Promise(r => setTimeout(r, 150));
    await Promise.all(tasks.splice(0, tasks.length));
  };
  const findBtn = (label: string) => {
    const b = [...host.querySelectorAll("button")].find(btn => btn.textContent?.includes(label));
    expect(b, `button "${label}"`).toBeDefined();
    return b!;
  };

  // 1. Open scheduled Jakarta shift
  expect(host.textContent).toContain("Gerai Jakarta");
  if (options.select !== false) {
    findBtn(options.alreadyOpen ? "Resume Shift" : "Open Shift").click();
    await flush();
    expect(sessionState).toBe("open");
  }

  return { host, findBtn, flush, bridge, handle, storage, openAction: env.openAction, openMenuAction, fetcher,
    get submitCalls() { return submitCalls; },
    get lastSubmitKey() { return lastSubmitKey; },
    get closeCalled() { return closeCalled; },
  };
}

async function tenderJakartaSale(shift: Awaited<ReturnType<typeof openTestShift>>) {
  const { host, findBtn, flush, bridge } = shift;
  // 2. Scan barcode 8990000000018 twice via bridge (2 × Kelas Seduh Kopi)
  bridge.emitScan({ device_id: "usb-1", scan_event_id: "s1", value: "8990000000018" });
  bridge.emitScan({ device_id: "usb-1", scan_event_id: "s1", value: "8990000000018" }); // duplicate frame ignored
  bridge.emitScan({ device_id: "usb-1", scan_event_id: "s2", value: "8990000000018" }); // 2nd physical scan
  await flush();
  expect(host.textContent).toContain("Kelas Seduh Kopi");
  expect(host.textContent).toContain("Rp90,000");

  expect(host.querySelector<HTMLInputElement>(".pos-latest-line .pos-qty-input")?.value).toBe("2");
  expect(host.querySelectorAll(".pos-cart-extras details[open]")).toHaveLength(0);
  host.querySelectorAll<HTMLElement>(".pos-cart-extras summary")[1]!.click();
  // 3. Apply promo code DEMO10 & attach member SAHABAT-0001
  const promoInput = host.querySelector<HTMLInputElement>('input[placeholder="Promo code"]')!;
  promoInput.value = "DEMO10";
  findBtn("Apply").click();
  await flush();

  host.querySelector<HTMLElement>(".pos-cart-extras summary")!.click();
  const memberInput = host.querySelector<HTMLInputElement>('input[placeholder*="member"]')!;
  memberInput.value = "SAHABAT-0001";
  findBtn("Member").click();
  await flush();
  expect(host.textContent).toContain("********0001");

  // 4. Proceed to Pay -> Add Tender -> Double-click Receive (submits exactly ONCE with Idempotency-Key)
  findBtn("Pay Rp90,000").click();
  await flush();
  findBtn("Add Tender").click();
  await flush();
}

test("Jakarta end-to-end shift flow: open shift, scan 2x, member + DEMO10, exact cash, double-click guard, print & close", async () => {
  const shift = await openTestShift();
  const { host, findBtn, flush, bridge, handle } = shift;
  // Wiring: entering the session hands the environment's application language (not the browser's) to the
  // custom-receipt provider, next to the company of the register. Fails if the locale forwarding is dropped.
  const receiptCall = receiptCalls.at(-1)!;
  expect(receiptCall[1]).toBe(10);
  expect(receiptCall[2]).toBe("en_US");
  await tenderJakartaSale(shift);
  const recv = findBtn("Receive Rp90,000");
  recv.click();
  recv.click(); // rapid double-click blocked
  await flush();
  expect(shift.submitCalls).toBe(1);
  expect(shift.lastSubmitKey).toMatch(/^[0-9a-f-]{36}$/);
  expect(host.textContent).toContain("POS/10/31/reg-jkt-6c425ac0");

  // A known pre-spool failure is retryable as the same original.
  bridge.setPrinterStatus("receipt-80", { paperStatus: "out" });
  findBtn("Print").click();
  await flush();
  expect((await shift.storage.getQueue(partition))[0]?.printedOnce).toBe(false);
  expect(bridge.executedJobs).toHaveLength(0);
  expect(findBtn("Reprint").disabled).toBe(true);
  bridge.setPrinterStatus("receipt-80", { paperStatus: "ok" });

  // 5. Print & Reprint (DUPLICATE)
  findBtn("Print").click();
  await flush();
  expect(findBtn("Print").disabled).toBe(true);
  findBtn("Reprint").click();
  await flush();
  expect((await shift.storage.getQueue(partition))[0]?.printedOnce).toBe(true);
  expect(bridge.executedJobs).toHaveLength(2);
  expect(bridge.executedJobs[0]!.copy_status).toBe("original");
  expect(bridge.executedJobs[1]!.copy_status).toBe("duplicate");
  expect(bridge.executedJobs[1]!.open_drawer).toBe(false);

  // 6. Close shift with Rp290.000
  findBtn("Cash & Close").click();
  await flush();
  const countedInput = host.querySelector<HTMLInputElement>('input[placeholder="Counted cash"]')!;
  countedInput.value = "290000";
  countedInput.dispatchEvent(new Event("input"));
  const closeBtns = [...host.querySelectorAll("button")].filter(b => b.textContent?.trim() === "Close Shift");
  closeBtns.at(-1)!.click();
  await flush();
  expect(shift.closeCalled).toBe(true);
  expect(host.textContent).toContain("View Closing Journal");

  // 7. captureState <= 16 KiB and dispose cleans DOM cleanly
  const snap = JSON.stringify(handle.captureState?.());
  expect(snap.length).toBeLessThan(16 * 1024);
  handle.dispose();
  expect(host.children.length).toBe(0);
});

test("a refused payment keeps the cart editable and never offers a successful receipt", async () => {
  const shift = await openTestShift({ submit: () => Response.json({ message: "Price changed" }, { status: 422 }) });
  try {
    await tenderJakartaSale(shift);
    shift.findBtn("Receive Rp90,000").click();
    await shift.flush();
    expect((await shift.storage.getQueue(partition))[0]?.status).toBe("rejected");
    expect(shift.host.querySelector(".pos-success-banner")).toBeNull();
    expect(shift.host.querySelector(".pos-receipt-paper")).toBeNull();
    expect(shift.host.textContent).toContain("Price changed");
    expect((await shift.storage.getDrafts(partition))[0]?.lines[0]?.qty).toBe("2");
  } finally {
    shift.handle.dispose();
  }
});

test("an unconfirmed online payment opens the sync queue without offering a receipt", async () => {
  const shift = await openTestShift({ submit: () => Response.json({}, { status: 503 }) });
  try {
    await tenderJakartaSale(shift);
    shift.findBtn("Receive Rp90,000").click();
    await shift.flush();
    expect((await shift.storage.getQueue(partition))[0]?.status).toBe("unknown");
    expect(shift.host.textContent).toContain("Awaiting server confirmation");
    expect(shift.host.querySelector(".pos-success-banner")).toBeNull();
    expect(shift.host.querySelector(".pos-receipt-paper")).toBeNull();
    expect((await shift.storage.getDrafts(partition))).toHaveLength(0);
  } finally {
    shift.handle.dispose();
  }
});

test("cash movement double click and retry after restart use one idempotency key", async () => {
  const keys: (string | null)[] = [];
  const storage = new MemoryPosStorage(true);
  const cashMovement = (key: string | null) => {
    keys.push(key);
    return keys.length === 1 ? Response.json({}, { status: 503 }) : Response.json(72);
  };
  let shift = await openTestShift({ cashMovement, storage });
  const cashTab = async () => {
    shift.findBtn("Cash & Close").click();
    await shift.flush();
  };
  const enter = (label: string, value: string) => {
    const input = shift.host.querySelector<HTMLInputElement>('input[placeholder="' + label + '"]')!;
    input.value = value;
    input.dispatchEvent(new Event("input"));
  };
  try {
    await cashTab();
    enter("Amount", "50000");
    enter("Reason", "Setoran");
    const record = shift.findBtn("Record Movement");
    record.click();
    record.click();
    await shift.flush();
    expect(keys).toHaveLength(1);
    shift.handle.dispose();
    shift = await openTestShift({ cashMovement, storage, alreadyOpen: true });
    await cashTab();
    expect(shift.host.querySelector<HTMLInputElement>('input[placeholder="Reason"]')?.value).toBe("Setoran");
    shift.findBtn("Retry Movement").click();
    await shift.flush();
    expect(keys[0]).toMatch(/^[0-9a-f-]{36}$/);
    expect(keys[1]).toBe(keys[0]);
    enter("Amount", "50000");
    enter("Reason", "Setoran");
    shift.findBtn("Record Movement").click();
    await shift.flush();
    expect(keys).toHaveLength(3);
    expect(keys[2]).not.toBe(keys[0]);
  } finally {
    shift.handle.dispose();
  }
});

test("cash retries outside RPC retention require reconciliation without another financial write", async () => {
  const storage = new MemoryPosStorage(true);
  await storage.putMeta(partition, "cash_movement", {
    key: "01950000-0000-7000-8000-000000000001", delta: "-50000", reason: "Setoran",
    startedAt: Date.now() - 3_600_001,
  });
  const cashMovement = vi.fn(() => Response.json(72));
  const shift = await openTestShift({ cashMovement, storage, alreadyOpen: true });
  try {
    shift.findBtn("Cash & Close").click();
    await shift.flush();
    const retry = shift.findBtn("Retry Movement");
    expect(retry.disabled).toBe(true);
    retry.click();
    shift.findBtn("I checked the cash events").click();
    await shift.flush();
    expect(cashMovement).not.toHaveBeenCalled();
    expect(await storage.getMeta(partition, "cash_movement")).toBeNull();
    expect(shift.findBtn("Record Movement").disabled).toBe(false);
  } finally {
    shift.handle.dispose();
  }
});

test("switching register restores the shift cart and leaving goes to the actual ERP overview", async () => {
  const shift = await openTestShift({ alreadyOpen: true });
  try {
    shift.bridge.emitScan({ device_id: "usb-1", scan_event_id: "switch", value: "8990000000018" });
    shift.findBtn("Switch register").click();
    await shift.flush();
    expect(shift.openMenuAction).not.toHaveBeenCalled();
    expect((await shift.storage.getDrafts(partition))[0]?.lines[0]?.qty).toBe("1");
    shift.findBtn("Resume Shift").click();
    await shift.flush();
    expect(shift.host.textContent).toContain("Cart (1)");
    shift.findBtn("Back to dashboard").click();
    await shift.flush();
    expect(shift.openMenuAction).toHaveBeenCalledExactlyOnceWith("point_of_sale.config_board_window");
  } finally {
    shift.handle.dispose();
  }
});

test("failed local persistence keeps the cashier and cart in the terminal", async () => {
  const shift = await openTestShift({ alreadyOpen: true });
  try {
    vi.spyOn(shift.storage, "putDraft").mockRejectedValue(new Error("Device storage is full"));
    shift.bridge.emitScan({ device_id: "usb-1", scan_event_id: "full", value: "8990000000018" });
    shift.findBtn("Back to dashboard").click();
    await shift.flush();
    expect(shift.host.querySelector('[role="alert"]')?.textContent).toContain("Device storage is full");
    expect(shift.openMenuAction).not.toHaveBeenCalled();
    expect(shift.host.textContent).toContain("Cart (1)");
  } finally {
    shift.handle.dispose();
  }
});

test.each([false, true])("register discovery scopes to the selected company; a failed read has its own state (failed=%s)", async failed => {
  const host = document.createElement("main");
  document.body.append(host);
  const fetcher = vi.fn(async (url: RequestInfo | URL, init?: RequestInit) => {
    expect(String(url)).toMatch(/\/pos.config\/search_read$/);
    const body = JSON.parse(String(init?.body));
    expect(body.domain).toEqual([["active", "=", true], ["company_id", "=", 11]]);
    expect(body.context.allowed_company_ids).toEqual([11]);
    return failed ? Response.json({ message: "Register read failed" }, { status: 422 }) : Response.json([]);
  });
  const handle = await terminal({
    host, controls: document.createElement("div"), rpc: new RpcClient(fetcher, () => {}),
    companies: [{ id: 10, name: "Retail" }, { id: 11, name: "Restaurant" }],
    currentCompanyId: 11, userId: 5, editorLocale: { lang: "en_US", tz: "Asia/Jakarta" },
    action: { id: 1, name: "POS Terminal", tag: "point_of_sale.terminal", params: {} },
    restored: null,
  } as unknown as ClientActionEnvironment, { storage: new MemoryPosStorage(true), bridge: new MockDeviceBridge() });
  try {
    expect(fetcher).toHaveBeenCalledTimes(1);
    if (failed) {
      expect(host.querySelector('[role="alert"]')?.textContent).toContain("Register read failed");
      expect(host.querySelector(".pos-empty-state")).toBeNull();
    } else {
      expect(host.querySelector(".pos-empty-state")?.textContent).toContain("No active registers in Restaurant.");
    }
  } finally {
    handle.dispose();
  }
});

test("managers can plan the next shift with the current register prefilled even during service", async () => {
  const shift = await openTestShift({ select: false, alreadyOpen: true });
  try {
    expect(shift.host.textContent).toContain("Resume Shift");
    const register = { domain: [["config_id", "=", 7]], context: { default_config_id: 7 } };
    shift.findBtn("Schedule Shift").click();
    expect(shift.openAction).toHaveBeenCalledWith({ xmlId: "point_of_sale.session_window", viewMode: "form", ...register });
    shift.findBtn("Manage Shifts").click();
    expect(shift.openAction).toHaveBeenCalledWith({ xmlId: "point_of_sale.session_board_window", viewMode: "list", ...register });
  } finally {
    shift.handle.dispose();
  }
});

test("multiple schedules require an explicit choice and one tap opens only that shift", async () => {
  const shift = await openTestShift({ select: false, otherCashier: "scheduled" });
  try {
    const open = shift.findBtn("Open Shift");
    expect(open.disabled).toBe(true);
    const picker = shift.host.querySelector<HTMLSelectElement>('select[aria-label="Choose a shift for Gerai Jakarta"]')!;
    expect(picker.options).toHaveLength(3);
    picker.value = "31";
    picker.dispatchEvent(new Event("change"));
    const details = shift.host.querySelector(".pos-card-meta")!;
    expect(details.textContent).toContain("JKT-01 Shift Pagi");
    expect(details.textContent).toContain("Rina Wijaya");
    // The end crosses midnight in the cashier's time zone.
    expect(details.textContent).toContain("Nov 30");
    expect(open.disabled).toBe(false);
    open.click();
    open.click();
    await shift.flush();
    const requests = shift.fetcher.mock.calls.filter(([url]) => String(url).endsWith("/pos.session/action_open"));
    expect(requests).toHaveLength(1);
    expect(JSON.parse(String(requests[0]![1]?.body)).ids).toEqual([31]);
  } finally {
    shift.handle.dispose();
  }
});

test("cashiers cannot schedule shifts and opening requires a connection", async () => {
  const shift = await openTestShift({ select: false, manager: false });
  try {
    expect(shift.host.textContent).not.toContain("Schedule Shift");
    window.dispatchEvent(new Event("offline"));
    expect(shift.findBtn("Open Shift").disabled).toBe(true);
    window.dispatchEvent(new Event("online"));
    expect(shift.findBtn("Open Shift").disabled).toBe(false);
  } finally {
    shift.handle.dispose();
  }
});

test("Returns can read another shift but cannot open or resume it, including restored navigation", async () => {
  for (const otherCashier of ["open", "scheduled"] as const) {
    const shift = await openTestShift({ manager: false, select: false, otherCashier, ownVisible: false, restoredSession: 89 });
    expect(shift.host.textContent).not.toMatch(/Resume Shift|Open Shift/);
    const search = shift.fetcher.mock.calls.find(([url]) => String(url).endsWith("/pos.session/search_read"))!;
    expect(JSON.parse(String(search[1]?.body)).domain).toContainEqual(["cashier_id", "=", 5]);
    expect(shift.fetcher.mock.calls.some(([url]) => String(url).endsWith("/pos.session/catalog_v2"))).toBe(false);
    shift.handle.dispose();
  }
  const busy = await openTestShift({ manager: false, select: false, otherCashier: "open" });
  expect(busy.host.textContent).toContain("Another cashier is operating this register.");
  expect(busy.host.textContent).not.toContain("Open Shift");
  busy.handle.dispose();
  const own = await openTestShift({ manager: false, otherCashier: "scheduled" });
  const opened = own.fetcher.mock.calls.find(([url]) => String(url).endsWith("/pos.session/action_open"))!;
  expect(JSON.parse(String(opened[1]?.body)).ids).toEqual([31]);
  own.handle.dispose();
  const manager = await openTestShift({ select: false, otherCashier: "open", ownVisible: false });
  expect(manager.host.textContent).toContain("Resume Shift");
  manager.handle.dispose();
});

test("closing a shift without access to its accounting entry does not offer the journal", async () => {
  const shift = await openTestShift({ alreadyOpen: true, journalReadable: false });
  shift.findBtn("Cash & Close").click();
  await shift.flush();
  const counted = shift.host.querySelector<HTMLInputElement>('input[placeholder="Counted cash"]')!;
  counted.value = "290000";
  counted.dispatchEvent(new Event("input"));
  shift.findBtn("Close Shift").click();
  await shift.flush();
  expect(shift.closeCalled).toBe(true);
  expect(shift.host.textContent).not.toContain("View Closing Journal");
  for (const [url, request] of shift.fetcher.mock.calls) {
    if (String(url).endsWith("/pos.session/read") || String(url).endsWith("/pos.session/search_read")) {
      const fields = JSON.parse(String(request?.body)).fields;
      expect(fields).not.toContain("move_id");
    }
  }
  shift.handle.dispose();
});


test("a full page of history still finds the cashier’s live shift", async () => {
  const shift = await openTestShift({ manager: false, alreadyOpen: true, longHistory: true });
  const requests = shift.fetcher.mock.calls
    .filter(([url]) => String(url).endsWith("/pos.session/search_read"))
    .map(([, options]) => JSON.parse(String(options?.body)));
  expect(requests).toHaveLength(2);
  expect(requests[1].domain).toEqual([["config_id", "=", 7], ["cashier_id", "=", 5], ["state", "in", ["open", "scheduled"]]]);
  expect(requests[1].order).toBe("state asc, starts_at asc, id asc");
  shift.handle.dispose();
});


test("scanning a configurable bundle preserves distinct selections in the draft", async () => {
  const shift = await openTestShift({ bundles: true, alreadyOpen: true });
  try {
    for (const [scan, option] of [["first", "52"], ["second", "50"]] as const) {
      shift.bridge.emitScan({ device_id: "usb-1", scan_event_id: scan, value: "8990000000148" });
      await shift.flush();
      const choices = shift.host.querySelectorAll<HTMLSelectElement>("[data-pos-bundle-choice]");
      expect(choices.length).toBe(2);
      choices[1]!.value = option;
      choices[1]!.dispatchEvent(new Event("change"));
      shift.findBtn("Add to cart").click();
      await shift.flush();
    }
    const [draft] = await shift.storage.getDrafts(partition);
    expect(draft!.lines.map(line => line.bundle?.slots[1]?.product_id)).toEqual([52, 50]);
    expect(draft!.lines.map(line => line.unitPrice)).toEqual(["310", "300"]);
  } finally {
    shift.handle.dispose();
  }
});

test("retail stepper keeps rapid taps and compact navigation exposes its state", async () => {
  const { host, handle, bridge, flush } = await openTestShift({ alreadyOpen: true });
  try {
    const menu = host.querySelector<HTMLButtonElement>(".pos-nav-toggle")!;
    menu.click();
    expect(menu.getAttribute("aria-expanded")).toBe("true");
    menu.click();
    expect(menu.getAttribute("aria-expanded")).toBe("false");
    bridge.emitScan({ device_id: "usb-1", scan_event_id: "tap1", value: "8990000000018" });
    await flush();
    const up = host.querySelector<HTMLButtonElement>(".pos-cart-row .pos-qty-group button:last-child")!;
    up.click();
    up.click();
    const pay = () => host.querySelector<HTMLButtonElement>(".pos-pay-now")!;
    expect(pay().disabled).toBe(true);
    expect(pay().textContent).toContain("Updating prices");
    await flush();
    expect(pay().disabled).toBe(false);
    expect(host.querySelector<HTMLInputElement>(".pos-qty-input")!.value).toBe("3");
    expect(host.querySelector(".pos-pane-cart h2")?.textContent).toBe("Cart (3)");
  } finally {
    handle.dispose();
  }
});
