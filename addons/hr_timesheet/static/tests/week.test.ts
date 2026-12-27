/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
import { expect, test, vi } from "vitest";
import type { ClientActionEnvironment } from "@erpforall/client";
import { weekly, clockMinutes } from "../src/client.js";

const open = {
  week_id: 8,
  start: "2026-11-23",
  end: "2026-11-29",
  date: "2026-11-26",
  owner: true,
  manager: false,
  state: "draft",
  entries: [],
  running: null,
};
function mount(data: Record<string, unknown>, failCapacity = false) {
  const call = vi.fn(async (_model: string, method: string) => {
    if (method === "weekly") return data;
    if (method === "weekly_capacity") {
      if (failCapacity) throw Error("Complete the weekly schedule.");
      return [{ date: "2026-11-23", available_minutes: 210, leave_minutes: 120, holiday_minutes: 0 }];
    }
    return 11;
  });
  const env = {
    host: document.createElement("div"),
    editorLocale: { lang: "en_US", tz: "Asia/Jakarta" },
    currentCompanyId: 1,
    action: { params: {} },
    rpc: { call },
    run: (f: () => Promise<void>) => {
      void f();
    },
    messages: { dialogs: { confirm: () => ({ result: Promise.resolve("confirm") }) } },
  } as unknown as ClientActionEnvironment;
  return { env, call };
}
test("an unlinked account can refresh after setup without reading capacity or logging work early", async () => {
  const { env, call } = mount(open);
  call.mockResolvedValueOnce({ state: "employee_required", employee_id: null });
  const handle = await weekly(env);
  const setup = env.host.querySelector('[data-state="setup"]');
  expect(setup?.querySelector('[role="status"]')?.textContent).toContain("Ask HR");
  expect(env.host.querySelector(".ts-day, .ts-editor")).toBeNull();
  expect(call.mock.calls.map((c) => c[1])).toEqual(["weekly"]);
  const refresh = setup?.querySelector("button");
  expect(refresh?.textContent).toContain("Refresh");
  refresh!.click();
  await vi.waitFor(() => expect(env.host.querySelectorAll(".ts-day")).toHaveLength(7));
  expect(env.host.querySelector('[data-state="setup"]')).toBeNull();
  expect(call.mock.calls.map((c) => c[1])).toEqual(["weekly", "weekly", "weekly_capacity"]);
  handle.dispose();
});
test("an employee read error is not mistaken for an unlinked account", async () => {
  const { env, call } = mount(open);
  call.mockRejectedValueOnce(Error("Employee access denied."));
  const handle = await weekly(env);
  expect(env.host.querySelector('[data-state="setup"]')).toBeNull();
  const alert = env.host.querySelector('[data-state="unavailable"] [role="alert"]');
  expect(alert?.textContent).toContain("Employee access denied.");
  expect(call).toHaveBeenCalledTimes(1);
  handle.dispose();
});
test("the weekly grid separates leave, logged work and the remaining working capacity", async () => {
  const { env } = mount({
    ...open,
    entries: [{ id: 4, name: "Repair", date: "2026-11-23", minutes: 60, running: false, billable: true }],
  });
  const handle = await weekly(env);
  expect(env.host.querySelectorAll(".ts-day")).toHaveLength(7);
  expect(env.host.querySelector(".ts-week-summary")?.textContent).toContain("Logged time1h 00");
  expect(env.host.querySelector(".ts-week-summary")?.textContent).toContain("Available capacity—");
  expect(env.host.querySelector(".ts-day")?.textContent).toContain("Leave 2h 00");
  expect(env.host.querySelector(".ts-day")?.textContent).toContain("Remaining capacity 2h 30");
  expect(env.host.querySelector(".ts-entries")?.textContent).toContain("Repair");
  handle.dispose();
});
test("manager reviews a submitted week while missing capacity does not hide the entries", async () => {
  const { env, call } = mount(
    {
      ...open,
      owner: false,
      manager: true,
      state: "submitted",
      entries: [{ id: 4, name: "Ticket", date: "2026-11-23", minutes: 120, billable: true }],
    },
    true,
  );
  const handle = await weekly(env);
  expect(env.host.textContent).toContain("Complete the weekly schedule.");
  const action = [...env.host.querySelectorAll("button")].find((b) => b.textContent === "Approve week");
  expect(action).toBeDefined();
  action!.click();
  await vi.waitFor(() => expect(call.mock.calls.some((c) => c[1] === "decide")).toBe(true));
  await vi.waitFor(() => expect(env.host.textContent).toContain("Week approved"));
  expect(call.mock.calls.filter((c) => c[1] === "weekly")).toHaveLength(1);
  expect(env.host.textContent).not.toContain("Ticket");
  expect(env.host.querySelector(".ts-day button")).toBeNull();
  handle.dispose();
});
test("a reviewer reopens an approved week with a reason and cannot edit its entries", async () => {
  const { env, call } = mount({
    ...open,
    owner: false,
    manager: true,
    gone: false,
    state: "approved",
    entries: [{ id: 4, name: "Ticket", date: "2026-11-23", minutes: 120, billable: true }],
  });
  const handle = await weekly(env);
  const buttons = () => [...env.host.querySelectorAll("button")];
  expect(buttons().some((b) => ["Approve week", "Correct time", "Discard entry"].includes(b.textContent ?? ""))).toBe(false);
  env.host.querySelector("textarea")!.value = "Friday was forgotten";
  buttons().find((b) => b.textContent === "Reopen week")!.click();
  await vi.waitFor(() => expect(env.host.textContent).toContain("Week reopened"));
  const decision = call.mock.calls.find((c) => c[1] === "decide") as unknown as unknown[];
  expect(decision[2]).toMatchObject({ ids: [8], decision: "reopen", reason: "Friday was forgotten" });
  handle.dispose();
});
test("the reviewer approves the open week of an employee who left and discards the running timer", async () => {
  const entries = [
    { id: 4, name: "Ticket", date: "2026-11-23", minutes: 120, billable: true },
    { id: 5, name: "Handover", date: "2026-11-23", minutes: 0, running: true, billable: false },
  ];
  const { env, call } = mount({ ...open, owner: false, manager: true, gone: true, entries });
  const handle = await weekly(env);
  const buttons = (caption: string) => [...env.host.querySelectorAll("button")].filter((b) => b.textContent === caption);
  expect(buttons("Submit week")).toHaveLength(0);
  expect(buttons("Edit")).toHaveLength(0);
  expect(buttons("Discard entry")).toHaveLength(1);
  buttons("Approve week")[0]!.click();
  await vi.waitFor(() => expect(env.host.textContent).toContain("Week approved"));
  expect(call.mock.calls.map((c) => c[1])).toContain("decide");
  handle.dispose();
});
test("negative linked adjustments retain their sign below one hour", () => {
  expect(clockMinutes(-30)).toBe("−0h 30");
});
