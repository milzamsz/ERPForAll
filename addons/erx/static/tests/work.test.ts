/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
import { expect, test, vi } from "vitest";
import type { ClientActionEnvironment } from "@erpforall/client";
import { work } from "../src/work.js";

const snapshot = {
  activity_counter: 3,
  groups: [
    { model: "project.task", name: "Tasks", addon: "project",
      overdue_count: 0, today_count: 0, planned_count: 1, total_count: 0, activity_ids: [73] },
    { model: "stock.picking", name: "Transfers", addon: "stock",
      overdue_count: 2, today_count: 1, planned_count: 0, total_count: 3, activity_ids: [41, 51, 61] },
  ],
};
const item = {
  key: "stock_ready", name: "Transfers ready", hint: "Review the reserved items.", domain: "Warehouse",
  model: "stock.picking", priority: "ready", priority_rank: 2, document_count: 210, count: 210, truncated: true,
};
const operations = { company_id: 3, today: "2026-05-11", groups: [
  { ...item, key: "project_due", name: "Tasks due", model: "project.task", hint: "Check the deadline.",
    domain: "Projects", count: 2, document_count: 2, priority_rank: 1, priority: "due", truncated: false },
  item,
] };
const reviews = { total: 7, items: [] };
const action = {
  type: "ir.actions.act_window", target: "current", name: "Transfers", res_model: "stock.picking",
  views: [[false, "list"], [false, "form"]], context: {}, domain: [["id", "in", [11, 12]]],
};
const context = { allowed_company_ids: [3], lang: "en_US", tz: "Asia/Jakarta" };

async function scene(initial: unknown = snapshot, approvals: unknown = reviews, restored: unknown = null, lang = context.lang, workData: unknown = operations) {
  const host = document.createElement("div");
  const open = vi.fn(), openApprovals = vi.fn(), openActivities = vi.fn();
  const call = vi.fn().mockResolvedValueOnce(initial);
  if (approvals !== null) call.mockResolvedValueOnce(approvals);
  call.mockResolvedValueOnce(workData);
  const pending: Promise<void>[] = [];
  const handle = await work({
    host, restored, open, openActivities, ...(approvals === null ? {} : { openApprovals }), rpc: { call },
    currentCompanyId: 3, activeCompanyIds: [3, 5], companies: [{ id: 3, name: "Contoh" }],
    editorLocale: { lang, tz: context.tz }, run: (job: () => Promise<void>) => { pending.push(job()); },
  } as unknown as ClientActionEnvironment);
  const find = (selector: string) => host.querySelector<HTMLButtonElement>(selector)!;
  return { host, handle, open, openApprovals, openActivities, call, find, settled: () => Promise.all(pending.splice(0)) };
}

test("reads independent native queues for the current company and keeps planned work separate", async () => {
  const { call, find, host, openActivities, openApprovals } = await scene();
  expect(call).toHaveBeenCalledWith("mail.activity", "erp_activity_groups", { context }, { signal: expect.any(AbortSignal) });
  expect(call).toHaveBeenCalledWith("ir.approval.request", "erp_queue",
    { scope: "activity", offset: 0, limit: 0, context }, { background: true });
  expect(Array.from(host.querySelectorAll(".erx-work-summary strong"), node => node.textContent)).toEqual(["3", "7"]);
  expect(find("li:first-child strong").textContent).toBe("Transfers");
  expect(find("li:first-child [data-state=planned]").tagName).toBe("SPAN");
  expect(find("li:last-child button").getAttribute("aria-label")).toBe("Tasks, Later, 1");
  expect(host.textContent).toContain("Recent open activities only");
  find(".erx-work-summary section:first-child button").click();
  find(".erx-work-summary section:last-child button").click();
  expect(openActivities).toHaveBeenCalledOnce();
  expect(openApprovals).toHaveBeenCalledOnce();
  expect(call).toHaveBeenCalledTimes(3);
});

test("only the server's validated list action opens and a double click starts one read", async () => {
  const { call, find, open, settled } = await scene(snapshot, null);
  call.mockResolvedValueOnce(action);
  const overdue = find("button[data-state=overdue]");
  overdue.click();
  overdue.click();
  await settled();
  expect(call).toHaveBeenCalledTimes(3);
  expect(call).toHaveBeenLastCalledWith("mail.activity", "erp_activity_group_action",
    { context, model: "stock.picking", state: "overdue" }, { signal: expect.any(AbortSignal) });
  expect(open).toHaveBeenCalledWith(action, { sourceCompanyId: 3 });
  call.mockResolvedValueOnce({ ...action, res_model: "project.task" });
  overdue.click();
  await settled();
  expect(open).toHaveBeenCalledOnce();
  expect(find("[role=alert]").textContent).toContain("stock.picking");
});

test("without Approvals, filters restore in Indonesian and never fetch sales or approvals", async () => {
  const { host, call, find, handle } = await scene(snapshot, null, "upcoming", "id_ID");
  expect(host.querySelectorAll(".erx-work-summary section")).toHaveLength(1);
  expect(find("h1").textContent).toBe("Pekerjaan saya");
  expect(find(".erx-operation .erx-rank").textContent).toBe("Prioritas 1");
  expect(find(".erx-operation-volume small").textContent).toBe("dokumen");
  expect(find(".erx-work-groups .erx-work-choice [aria-pressed=true]").textContent).toBe("Mendatang");
  expect(host.querySelectorAll("li")).toHaveLength(1);
  expect(find("li strong").textContent).toBe("Tasks");
  find(".erx-work-groups .erx-work-choice button:nth-child(2)").click();
  expect(find("li strong").textContent).toBe("Transfers");
  expect(handle.captureState?.()).toBe("due");
  expect(call).toHaveBeenCalledTimes(2);
});

test("a broken source never looks empty and the other source remains usable", async () => {
  const { host, call, find, settled } = await scene({ ...snapshot, activity_counter: 4 });
  expect(find("[role=alert]").textContent).toContain("Inconsistent activity counts");
  expect(find(".erx-work-summary section:last-child strong").textContent).toBe("7");
  expect(host.querySelector(".erx-work-empty")).toBeNull();
  call.mockResolvedValueOnce({ activity_counter: 0, groups: [] }).mockResolvedValueOnce({ total: -1, items: [] }).mockResolvedValueOnce(operations);
  find("header button").click();
  await settled();
  expect(find(".erx-work-empty").textContent).toContain("No open activities in this snapshot");
  expect(find("[role=alert]").textContent).toContain("Invalid approval queue count");
});

test("a group action arriving after disposal never navigates", async () => {
  const { call, handle, host, find, open, settled } = await scene();
  call.mockResolvedValueOnce(action);
  find("button[data-state=overdue]").click();
  handle.dispose();
  await settled();
  expect(host.childElementCount).toBe(0);
  expect(open).not.toHaveBeenCalled();
});

test("operational priorities filter without extra queries and open the server selection in the same company", async () => {
  const { host, call, find, settled, open } = await scene();
  expect(call).toHaveBeenCalledWith("erx.work", "erp_erx_work", { context }, { signal: expect.any(AbortSignal) });
  expect(host.querySelectorAll(".erx-operation")).toHaveLength(2);
  expect(find(".erx-operation .erx-rank").textContent).toBe("Priority 1");
  expect(find(".erx-operation-count").textContent).toBe("2");
  const area = host.querySelector("select")!;
  area.value = "Warehouse";
  area.dispatchEvent(new Event("change"));
  expect(host.querySelectorAll(".erx-operation")).toHaveLength(1);
  expect(find(".erx-operation .erx-rank").textContent).toBe("Priority 2");
  expect(find(".erx-operation").textContent).toContain("Opens the first 200 matches");
  expect(find(".erx-operation-count").textContent).toBe("210");
  expect(find(".erx-operation-volume small").textContent).toBe("documents");
  find(".erx-operations .erx-work-choice button:nth-child(2)").click();
  expect(find(".erx-operations").textContent).toContain("No matching priorities");
  find(".erx-operations .erx-work-choice button:last-child").click();
  expect(find(".erx-operation .erx-rank").textContent).toBe("Priority 2");
  expect(call).toHaveBeenCalledTimes(3);
  call.mockResolvedValueOnce(action);
  find(".erx-operation").click();
  find(".erx-operation").click();
  await settled();
  expect(call).toHaveBeenCalledTimes(4);
  expect(call).toHaveBeenLastCalledWith("erx.work", "erp_erx_work_action",
    { context, key: "stock_ready" }, { signal: expect.any(AbortSignal) });
  expect(open).toHaveBeenCalledWith(action, { sourceCompanyId: 3 });
});

test("returning from a source restores filters but reloads authorized counts and ranks", async () => {
  const { find, host, handle } = await scene();
  const area = host.querySelector("select")!;
  area.value = "Warehouse";
  area.dispatchEvent(new Event("change"));
  find(".erx-operations .erx-work-choice button:last-child").click();
  const saved = handle.captureState?.();
  expect(saved).toEqual({ activity: "groups", area: "Warehouse", priority: "ready" });
  const updated = { ...operations, groups: [{ ...item, priority_rank: 1, count: 8, document_count: 8, truncated: false }] };
  const back = await scene(snapshot, reviews, saved, "en_US", updated);
  expect(back.host.querySelector("select")!.value).toBe("Warehouse");
  expect(back.find(".erx-operations .erx-work-choice button:last-child").getAttribute("aria-pressed")).toBe("true");
  expect(back.find(".erx-rank").textContent).toBe("Priority 1");
  expect(back.find(".erx-operation-count").textContent).toBe("8");
  expect(back.find(".erx-personal .erx-work-summary strong").textContent).toBe("3");
});

test("a switched company, bad data or a mismatched action cannot open an operational record", async () => {
  const first = { ...item, priority_rank: 1 };
  for (const bad of [{ company_id: 4 }, { today: "2026-02-31" }, { groups: [first, item] },
    { groups: [item] }, { groups: [{ ...first, priority_rank: undefined }] },
    { groups: [first, { ...item, key: "project_due", priority: "due" }] },
    { groups: [{ ...first, document_count: undefined }] }, { groups: [{ ...first, document_count: 211 }] },
    { groups: [{ ...first, count: -1, document_count: -1, truncated: false }] },
    { groups: [{ ...first, truncated: false }] }]) {
    const { find, host } = await scene(snapshot, null, null, "en_US", { ...operations, ...bad });
    expect(find("[role=alert]").textContent).toContain("Invalid work snapshot");
    expect(host.querySelector(".erx-operation")).toBeNull();
    expect(find(".erx-work-summary strong").textContent).toBe("3");
  }
  const { call, find, open, settled } = await scene();
  call.mockResolvedValueOnce(action);
  find(".erx-operation").click();
  await settled();
  expect(open).not.toHaveBeenCalled();
  expect(find("[role=alert]").textContent).toContain("project.task");
});

test("a successful empty snapshot is distinct from an unavailable source", async () => {
  const { find, call, settled } = await scene(snapshot, null, null, "id_ID", { ...operations, groups: [] });
  expect(find(".erx-operations").textContent).toContain("Tidak ada pekerjaan");
  call.mockResolvedValueOnce(snapshot).mockRejectedValueOnce(new Error("Offline"));
  find("header button").click();
  await settled();
  expect(find(".erx-operations [role=alert]").textContent).toContain("Gagal memuat");
  expect(find(".erx-operations").textContent).not.toContain("Tidak ada pekerjaan");
});

test("Operations Inbox checks the company again and clears cases when access is revoked", async () => {
  const { host, call, open, find, settled } = await scene();
  const row = { id: 21, name: "INV-1", rule: "Customer invoices due", source: 7, model: "account.move",
    occurrence: 1, bucket: "attention", history: [{ status: "partial", state: "posted", currency: "IDR", amount: "12000", at: "2026-05-11 01:00:00" }] };
  call.mockResolvedValueOnce({ company_id: 3, cases: [row] });
  const area = host.querySelector<HTMLDetailsElement>(".erx-inbox")!;
  area.open = true; await vi.waitFor(() => expect(area.textContent).toContain("Needs attention (1)"));
  expect(area.textContent).toContain("IDR 12000");
  find(".erx-inbox .erx-link").click(); await settled();
  expect(open).toHaveBeenCalledWith(expect.anything(), { sourceCompanyId: 3 });
  call.mockResolvedValueOnce({ company_id: 3, cases: [{ ...row, mine: true, bucket: "review" }] });
  find(".erx-inbox .erp-button").click(); await settled();
  expect(area.textContent).toContain("For review (1)");
  call.mockRejectedValueOnce(new Error("Denied"));
  find(".erx-inbox .erp-button").click(); await settled();
  expect(area.textContent).not.toContain("INV-1");
  call.mockResolvedValueOnce({ company_id: 5, cases: [row] });
  find(".erx-inbox .erp-button").click(); await settled();
  expect(area.textContent).toContain("Invalid case data.");
  expect(area.textContent).not.toContain("12000");
});
