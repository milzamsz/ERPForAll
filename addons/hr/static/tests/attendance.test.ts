/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
import { afterEach, expect, test, vi } from "vitest";
import { ClientError, type ClientActionEnvironment } from "@erpforall/client";
import { attendance } from "../src/attendance.js";

function setup(call: (...args: unknown[]) => Promise<unknown>, company = 7) {
  const host = document.createElement("main"), controls = document.createElement("div");
  document.body.append(host, controls);
  const pending: Promise<unknown>[] = [];
  const env = { host, controls, currentCompanyId: company, userId: 3, editorLocale: { lang: "en_US", tz: "UTC" },
    rpc: { call }, run(task: () => Promise<unknown>) { pending.push(task()); } } as unknown as ClientActionEnvironment;
  const action = (name: string) => [...host.querySelectorAll("button")].find(b => b.textContent === name)!;
  return { env, host, action, flush: () => Promise.all(pending.splice(0)) };
}

afterEach(() => { document.body.replaceChildren(); sessionStorage.clear(); });

test("an unlinked account can refresh after HR links it without requesting history or punching early", async () => {
  let linked = false;
  const call = vi.fn(async (...args: unknown[]) => {
    if (args[1] === "my_status") return { employee_id: linked ? 1 : null, checked_in: null };
    if (args[1] === "my_history") return { rows: [{ check_in: "2026-05-01 09:00:00", check_out: null }], next: "more" };
    throw new Error("Unexpected attendance command.");
  });
  const a = setup(call);
  const view = await attendance(a.env);
  const refresh = a.env.controls.querySelector("button")!;
  expect(a.host.textContent).toContain("Ask HR to link");
  expect(a.host.querySelector("[role=alert]")?.textContent).toBe("");
  expect(a.action("Check in").disabled).toBe(true);
  a.action("Check in").click(); await a.flush();
  expect(call).toHaveBeenCalledTimes(1);
  linked = true;
  refresh.click(); await a.flush();
  expect(a.action("Check in").disabled).toBe(false);
  expect(a.action("Next").disabled).toBe(false);
  expect(a.host.textContent).toContain("May 1");
  linked = false;
  refresh.click(); await a.flush();
  expect(a.host.textContent).not.toContain("May 1");
  expect(a.action("Next").disabled).toBe(true);
  expect(call.mock.calls.map(args => args[1])).toEqual(["my_status", "my_status", "my_history", "my_status"]);
  view.dispose();
});

test("an unlinked employee cannot retry an interrupted punch and keeps the receipt key", async () => {
  const storage = "erp.hr.attendance.3.7";
  const saved = JSON.stringify({ key: crypto.randomUUID(), direction: "out" });
  sessionStorage.setItem(storage, saved);
  const call = vi.fn(async () => ({ employee_id: null, checked_in: null }));
  const a = setup(call);
  const view = await attendance(a.env);
  expect(a.action("Retry check-out").disabled).toBe(true);
  a.action("Retry check-out").click(); await a.flush();
  expect(call).toHaveBeenCalledTimes(1);
  expect(sessionStorage.getItem(storage)).toBe(saved);
  view.dispose();
});

test("an invalid status is an error, not a missing employee", async () => {
  const a = setup(async () => ({ checked_in: null }));
  const view = await attendance(a.env);
  expect(a.host.querySelector("[role=alert]")?.textContent).toContain("Invalid attendance status");
  expect(a.action("Check in").disabled).toBe(true);
  view.dispose();
});

test("keeps the exact command across lost acknowledgement, remount and double-click", async () => {
  let sent = 0;
  const requests: unknown[][] = [];
  const call = async (...args: unknown[]) => {
    const [,method,p,o] = args;
    if (method === "my_status") return { employee_id: 1, checked_in: sent ? "2026-05-01 09:00:00" : null };
    if (method === "my_history") return { rows: [], next: "" };
    requests.push([p,o]); sent++;
    if (sent === 1) throw new ClientError("ambiguous", "Connection lost.");
    return { attendance_id: 8, direction: "in" };
  };
  const a = setup(call);
  const first = await attendance(a.env);
  const submit = a.action("Check in");
  submit.click(); submit.click(); await a.flush();
  expect(requests).toHaveLength(1);
  expect(a.action("Retry check-in")).toBeDefined();
  first.dispose();
  const b = setup(call);
  const second = await attendance(b.env);
  b.action("Retry check-in").click(); await b.flush();
  expect(requests).toHaveLength(2);
  expect(requests[0]).toEqual(requests[1]);
  expect(requests[0]![0]).toMatchObject({ direction: "in", context: { allowed_company_ids: [7] } });
  expect(requests[0]![1]).toMatchObject({ write: true, idempotencyKey: (requests[0]![0] as {request_key:string}).request_key });
  expect(b.action("Check out")).toBeDefined();
  expect(sessionStorage.length).toBe(0);
  second.dispose();
});

test("history only asks for one bounded page and previous recovers its cursor", async () => {
  const call = vi.fn(async (...args: unknown[]) => {
    const [,method,params] = args;
    if (method === "my_status") return { employee_id: 1, checked_in: null };
    const { after, limit } = params as {after:string;limit:number};
    expect(limit).toBe(20);
    return { rows: [{id: after ? 1 : 2, check_in: after ? "2026-05-01 09:00:00" : "2026-05-02 09:00:00", check_out: false }], next: after ? "" : "cursor" };
  });
  const a = setup(call);
  const view = await attendance(a.env);
  expect(a.action("Previous").disabled).toBe(true);
  a.action("Next").click(); await a.flush();
  expect(a.host.textContent).toContain("May 1");
  expect(a.action("Next").disabled).toBe(true);
  a.action("Previous").click(); await a.flush();
  expect(a.host.textContent).toContain("May 2");
  expect(call).toHaveBeenCalledTimes(4);
  view.dispose();
});
