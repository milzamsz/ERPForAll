/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
import { expect, test, vi } from "vitest";
import type { SystrayEnvironment } from "@erpforall/client";
import { renderAlerts } from "../src/alerts.js";
import { systrayItems } from "../../../web/static/src/client/registry.js";
import { renderSystray } from "../../../web/static/src/client/systray.js";

test("a shared client bundle only polls when the current user has Calendar", async () => {
  const call = vi.fn().mockResolvedValue({ company_id: 1, reminders: [], invitations: [] });
  const host = document.createElement("div");
  let calendar = false;
  const env = {
    userId: 17, rpc: { call }, run: vi.fn(),
    hasApp: (module: string) => calendar && module === "calendar",
  } as unknown as SystrayEnvironment;
  const entries = [["calendar.alerts", systrayItems.get("calendar.alerts")]] as const;
  const ui = await renderSystray(host, entries, env);
  try {
    expect(host.childElementCount).toBe(0);
    expect(call).not.toHaveBeenCalled();
    calendar = true;
    await ui.update(entries);
    expect(host.querySelector(".calendar-alerts")).toBeTruthy();
    await vi.waitFor(() => expect(call).toHaveBeenCalledTimes(1));
  } finally {
    ui.dispose();
  }
});

test("the shell delivers reminders and can answer invitations outside the agenda", async () => {
  const invite = {
    id: 51,
    name: "Customer review",
    start: "2027-01-04 10:00:00",
  };
  let answered = false;
  const call = vi.fn(async (_model: string, method: string) => {
    if (method === "respond") {
      answered = true;
      return true;
    }
    return {
      company_id: 10,
      reminders: [invite],
      invitations: answered ? [] : [invite],
      truncated: false,
    };
  });
  const notify = vi.fn();
  const env = {
    userId: 17,
    context: { lang: "en_US", tz: "UTC", allowed_company_ids: [10] },
    rpc: { call },
    messages: { notifications: { add: notify } },
    run: (f: () => Promise<void>) => void f(),
  } as unknown as SystrayEnvironment;
  const ui = renderAlerts(env);
  try {
    ui.node.querySelector("button")!.click();
    await vi.waitFor(() => expect(notify).toHaveBeenCalledTimes(1));
    const answer = [...ui.node.querySelectorAll("button")].find((b) => b.textContent === "Accept");
    expect(answer).toBeTruthy();
    answer!.click();
    await vi.waitFor(() => expect(answered).toBe(true));
    expect(call).toHaveBeenCalledWith(
      "calendar.event",
      "respond",
      expect.objectContaining({
        event_id: 51,
        response: "accepted",
        context: env.context,
      }),
      expect.objectContaining({ write: true }),
    );
    expect(notify).toHaveBeenCalledTimes(1);
  } finally {
    ui.dispose();
  }
});
