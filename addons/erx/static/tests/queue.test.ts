/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
import { expect, test, vi } from "vitest";
import type { ClientActionEnvironment } from "@erpforall/client";
import { queue } from "../src/client.js";

const today = "2026-05-04";
const first = {
  order_id: 11, name: "Q-11", status: "ready", priority: "today", priority_rank: 1,
  validity_date: today, date_deadline: today, activity_ref: null, source_revision: "draft-v1",
};
const pending = {
  from_date: today, through_date: "2026-05-10", total: 4, ready: 1, scheduled: 1, completed: 1, recorded: 1,
  document_count: 4, truncated: false,
  rows: [
    first,
    ...["scheduled", "completed", "recorded"].map((status, index) => ({
      ...first, order_id: 12 + index, name: "Q-" + (12 + index), status,
      priority: "upcoming", priority_rank: index + 2, validity_date: "2026-05-07", activity_ref: 80 + index,
    })),
  ],
};
const receipt = { execution_id: 17, order_id: 11, date_deadline: today, activity_ref: 83, replayed: false };
const scheduled = {
  ...pending, ready: 0, scheduled: 2,
  rows: [{ ...first, status: "scheduled", activity_ref: receipt.activity_ref }, ...pending.rows.slice(1)],
};
const context = { lang: "en_US", tz: "Asia/Jakarta", allowed_company_ids: [3] };

async function scene(initial: unknown = pending, lang = "en_US", restored: unknown = null) {
  const host = document.createElement("div");
  const call = vi.fn().mockResolvedValue(initial);
  const open = vi.fn(), openMenuAction = vi.fn();
  let job: Promise<void> | undefined;
  const handle = await queue({
    host, open, openMenuAction, restored, rpc: { call },
    companies: [{ id: 3, name: "Contoh" }], currentCompanyId: 3, activeCompanyIds: [3, 4],
    editorLocale: { lang, tz: context.tz }, run: (fn: () => Promise<void>) => { job = fn(); },
  } as unknown as ClientActionEnvironment);
  const find = (selector: string) => host.querySelector<HTMLButtonElement>(selector)!;
  return { host, call, open, openMenuAction, find, handle, settled: () => job };
}

test("preview and navigation stay in the active company and only eligible rows offer review", async () => {
  const { host, call, find, open, openMenuAction } = await scene();
  expect(call).toHaveBeenCalledWith("erx.execution", "preview", { context }, { signal: expect.any(AbortSignal) });
  expect(host.textContent).toContain("Contoh");
  expect(host.querySelectorAll(".erx-review")).toHaveLength(1);
  expect(find(".erx-rank").textContent).toBe("Priority 1");
  expect(find(".erx-filter strong").textContent).toBe("4");
  expect(find(".erx-columns").hidden).toBe(false);
  expect(find(".erx-columns").children).toHaveLength(5);
  expect(host.querySelector(".erx-limit")).toBeNull();
  expect(find(".erx-review").getAttribute("aria-label")).toBe("Review Q-11");
  expect(find(".erx-expiry").textContent).toContain("Expires today");
  expect(host.textContent).toContain("Activity due May 4, 2026");
  find(".erx-source .erx-link").click();
  expect(open).toHaveBeenCalledWith(expect.objectContaining({ res_model: "sale.order", res_id: 11 }), { sourceCompanyId: 3 });
  find("header button").click();
  expect(openMenuAction).toHaveBeenCalledWith("erx.action_executions");
  expect(call).toHaveBeenCalledTimes(1);
});

test("a reassigned quotation with a private receipt shows neither an activity reference nor a review", async () => {
  const rows = pending.rows.map(row => row.status === "recorded" ? { ...row, activity_ref: null } : row);
  const { host, find } = await scene({ ...pending, rows }, "en_US", "recorded");
  expect(find(".erx-status").textContent).toBe("In the log");
  expect(find(".erx-rank").textContent).toBe("Priority 4");
  expect(host.querySelector(".erx-ref, .erx-review")).toBeNull();
});

test("only a deliberate confirmation schedules a single activity and returns a verifiable receipt", async () => {
  const { find, host, call, open, settled } = await scene();
  const review = find(".erx-review");
  review.click();
  expect(find(".erx-preview").textContent).toContain("The customer will not receive a message");
  find(".erx-preview button").click();
  expect(host.querySelector(".erx-preview")).toBeNull();
  expect(call).toHaveBeenCalledTimes(1);
  review.click();
  call.mockResolvedValueOnce(receipt).mockResolvedValueOnce(scheduled);
  const confirm = find(".erp-button-primary");
  confirm.click();
  const result = settled();
  confirm.click();
  await result;
  expect(call).toHaveBeenNthCalledWith(2, "erx.execution", "action_schedule",
    { context, order_id: 11, source_revision: first.source_revision }, { write: true });
  expect(call).toHaveBeenCalledTimes(3);
  expect(host.querySelector(".erx-review")).toBeNull();
  expect(find("[role=status]").textContent).toContain("Activity scheduled");
  find(".erx-message button").click();
  expect(open).toHaveBeenCalledWith(expect.objectContaining({ res_model: "erx.execution", res_id: 17 }), { sourceCompanyId: 3 });
});

test("replayed operations are labeled and the server's latest status replaces the candidate", async () => {
  const { call, find, settled } = await scene();
  call.mockResolvedValueOnce({ ...receipt, replayed: true }).mockResolvedValueOnce(scheduled);
  find(".erx-review").click();
  find(".erp-button-primary").click();
  await settled();
  expect(find("[role=status]").textContent).toContain("Previously scheduled");
  expect(find(".erx-status").textContent).toBe("Scheduled");
});

test("stale quotations discard the review and require a fresh preview", async () => {
  const { call, host, find, settled } = await scene();
  call.mockRejectedValueOnce(new Error("Quotation changed"));
  find(".erx-review").click();
  find(".erp-button-primary").click();
  await settled();
  expect(find("[role=alert]").textContent).toContain("Quotation changed");
  expect(host.querySelector(".erx-review")).toBeNull();
  expect(call).toHaveBeenCalledTimes(2);
  find("header button:last-child").click();
  await settled();
  expect(call).toHaveBeenCalledTimes(3);
  expect(find(".erx-review").getAttribute("aria-expanded")).toBe("false");
});

test("an unrelated receipt never reports success", async () => {
  const { call, host, find, settled } = await scene();
  call.mockResolvedValueOnce({ ...receipt, order_id: 12 });
  find(".erx-review").click();
  find(".erp-button-primary").click();
  await settled();
  expect(find("[role=alert]").textContent).toContain("could not be verified");
  expect(host.querySelector(".erx-message button")).toBeNull();
});

test("status filters preserve ERP ranks and distinguish the full count from a partial Indonesian preview", async () => {
  const rows = [...pending.rows, ...Array.from({ length: 96 }, (_, index) => ({
    ...first, order_id: 15 + index, name: "Q-" + (15 + index), priority_rank: 5 + index,
    priority: "upcoming", validity_date: pending.through_date,
  }))];
  const partial = { ...pending, rows, ready: 97, total: 100, document_count: 103, truncated: true };
  const { handle, host, find, call } = await scene(partial, "id_ID", "scheduled");
  expect(call).toHaveBeenCalledWith("erx.execution", "preview", { context: { ...context, lang: "id_ID" } }, expect.anything());
  expect(find(".erx-filter strong").textContent).toBe("103");
  expect(find(".erx-filter:nth-child(2) strong").textContent).toBe("97");
  expect(find(".erx-limit").textContent).toContain("100 dari 103 penawaran");
  expect(host.querySelectorAll(".erx-row")).toHaveLength(1);
  expect(find(".erx-rank").textContent).toBe("Prioritas 2");
  expect(find(".erx-status").textContent).toBe("Terjadwal");
  find(".erx-filter:nth-child(2)").click();
  expect(find(".erx-row:last-child .erx-rank").textContent).toBe("Prioritas 100");
  find(".erx-review").click();
  expect(find(".erp-button-primary").textContent).toBe("Jadwalkan aktivitas");
  expect(handle.captureState?.()).toBe("ready");
  find(".erx-filter:last-child").click();
  expect(host.querySelector(".erx-preview")).toBeNull();
  expect(find(".erx-rank").textContent).toBe("Prioritas 4");
  expect(find(".erx-status").textContent).toBe("Tercatat");
  expect(call).toHaveBeenCalledTimes(1);
});

test("empty and invalid queues remain distinct", async () => {
  const empty = await scene({ ...pending, rows: [], ready: 0, total: 0, document_count: 0, completed: 0, recorded: 0, scheduled: 0 });
  expect(empty.find(".erx-empty").hidden).toBe(false);
  expect(empty.find(".erx-columns").hidden).toBe(true);
  for (const bad of [
    { ...pending, ready: 0 }, { ...pending, through_date: "invalid" },
    { ...pending, document_count: undefined }, { ...pending, document_count: 5 },
    { ...pending, truncated: true }, { ...pending, document_count: 105, truncated: true },
    { ...pending, rows: [{ ...first, priority_rank: 2 }, ...pending.rows.slice(1)] },
    { ...pending, rows: [{ ...first, priority: "upcoming" }, ...pending.rows.slice(1)] },
    { ...pending, rows: [{ ...first, priority: "upcoming", validity_date: pending.through_date }, ...pending.rows.slice(1)] },
    { ...pending, rows: [{ ...first, priority: "upcoming", validity_date: "2026-05-07", order_id: 15 }, ...pending.rows.slice(1)] },
    { ...pending, rows: [{ ...first, status: "unknown" }, ...pending.rows.slice(1)] },
    { ...pending, rows: pending.rows.map(row => row.status === "scheduled" ? { ...row, activity_ref: null } : row) },
    { ...pending, rows: pending.rows.map(row => row.status === "recorded" ? { ...row, activity_ref: 0 } : row) },
    { ...pending, rows: [{ ...first, activity_ref: 83 }, ...pending.rows.slice(1)] },
  ]) {
    const { find, host } = await scene(bad);
    expect(find("[role=alert]").textContent).toContain("Invalid quotation preview");
    expect(host.querySelector(".erx-review")).toBeNull();
  }
});

test("disposal ignores a late receipt and does not start a second read", async () => {
  const { handle, host, call, find, settled } = await scene();
  call.mockResolvedValueOnce(receipt);
  find(".erx-review").click();
  find(".erp-button-primary").click();
  handle.dispose();
  await settled();
  expect(call).toHaveBeenCalledTimes(2);
  expect(host.childElementCount).toBe(0);
});
